//! Instance shells and consoles over the link, against a fake Incus.

use std::time::Duration;

use protocol::{AgentMsg, RpcError, STREAM_CHUNK, STREAM_WINDOW};
use serde_json::{Value, json};

mod common;
use common::{FakeIncus, Frame, HubEnd, OpEnd, OpHandle, OpSeen, ctx, fixture_root, start_session};

fn exits(code: i32) -> OpEnd {
    OpEnd {
        code: Some(code),
        err: "",
    }
}

/// 126 and 127 make a failed operation that still has its exit code.
fn not_found() -> OpEnd {
    OpEnd {
        code: Some(127),
        err: "Command not found",
    }
}

fn opened(stream_id: u32) -> Frame {
    Frame::Msg(AgentMsg::StreamOpened { stream_id })
}

fn exit(stream_id: u32, code: i32) -> Frame {
    Frame::Msg(AgentMsg::StreamClose {
        stream_id,
        code: Some(code),
        error: None,
    })
}

fn failed(stream_id: u32, code: &str, message: &str) -> Frame {
    Frame::Msg(AgentMsg::StreamClose {
        stream_id,
        code: None,
        error: Some(RpcError {
            code: code.into(),
            message: message.into(),
        }),
    })
}

fn exec_open(stream_id: u32) -> Value {
    json!({"type": "stream_open", "stream_id": stream_id, "kind": "incus.exec",
        "args": {"instance": "web-1", "command": ["sh", "-l"], "cols": 100, "rows": 30}})
}

fn console_open(stream_id: u32, force: bool) -> Value {
    json!({"type": "stream_open", "stream_id": stream_id, "kind": "incus.console",
        "args": {"instance": "web-1", "cols": 100, "rows": 30, "force": force}})
}

fn close(stream_id: u32) -> Value {
    json!({"type": "stream_close", "stream_id": stream_id})
}

async fn start() -> (FakeIncus, HubEnd) {
    let incus = FakeIncus::start(vec![]).await;
    let hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    (incus, hub)
}

/// Open an exec that ends as `end`, up to its `stream_opened`.
async fn exec(incus: &FakeIncus, hub: &mut HubEnd, id: u32, end: OpEnd) -> OpHandle {
    let op = incus.op(end);
    hub.send(exec_open(id)).await;
    assert_eq!(hub.next_stream().await, opened(id));
    op
}

/// `len` bytes in which every part differs.
fn pattern(len: usize) -> Vec<u8> {
    (0..len as u32 / 4 + 1)
        .flat_map(u32::to_be_bytes)
        .take(len)
        .collect()
}

#[tokio::test]
async fn exec_relays_both_ways() {
    let (incus, mut hub) = start().await;
    let mut op = incus.op(exits(0));
    // Before the shell says anything, and not UTF-8.
    op.output(b"\xff\xfe\x00$ ");
    hub.send(exec_open(7)).await;
    // Typed ahead of `stream_opened`.
    hub.input(7, b"\x03\xc3").await;
    assert_eq!(hub.next_stream().await, opened(7));
    assert_eq!(
        hub.next_stream().await,
        Frame::Data(7, b"\xff\xfe\x00$ ".to_vec())
    );
    assert_eq!(op.seen().await, OpSeen::Data(b"\x03\xc3".to_vec()));
    hub.input(7, b"ls\r").await;
    assert_eq!(op.seen().await, OpSeen::Data(b"ls\r".to_vec()));

    let seen = incus.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].path, "/1.0/instances/web-1/exec");
    assert_eq!(
        serde_json::from_str::<Value>(&seen[0].body).unwrap(),
        json!({
            "command": ["sh", "-l"],
            "wait-for-websocket": true,
            "interactive": true,
            "width": 100,
            "height": 30,
            "environment": {"TERM": "xterm-256color"},
        })
    );
}

#[tokio::test]
async fn resize_goes_to_the_control_socket() {
    let (incus, mut hub) = start().await;
    let mut op = exec(&incus, &mut hub, 1, exits(0)).await;
    hub.send(json!({"type": "stream_resize", "stream_id": 1, "cols": 77, "rows": 22}))
        .await;
    let OpSeen::Control(text) = op.seen().await else {
        panic!("not on the control socket")
    };
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"command": "window-resize", "args": {"width": "77", "height": "22"}})
    );
}

#[tokio::test]
async fn resize_passes_input_that_waits() {
    let (incus, mut hub) = start().await;
    let mut op = exec(&incus, &mut hub, 1, exits(0)).await;
    op.reads(false);
    for _ in 0..40 {
        hub.input(1, &[b'x'; STREAM_CHUNK]).await;
    }
    hub.send(json!({"type": "stream_resize", "stream_id": 1, "cols": 77, "rows": 22}))
        .await;
    // The fake may still take a frame it was already waiting for.
    let mut left = 40 * STREAM_CHUNK;
    loop {
        match op.seen().await {
            OpSeen::Data(data) => left -= data.len(),
            OpSeen::Control(_) => break,
            other => panic!("{other:?}"),
        }
    }
    // The input is still whole.
    op.reads(true);
    while left > 0 {
        match op.seen().await {
            OpSeen::Data(data) => left -= data.len(),
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn exit_code_comes_after_the_last_output() {
    let (incus, mut hub) = start().await;
    // By the end mark, and by the close of socket 0.
    for (id, mark) in [(1, true), (2, false)] {
        let mut op = exec(&incus, &mut hub, id, exits(3)).await;
        let sent = pattern(100_000);
        op.output(&sent);
        if mark {
            op.end_mark();
        } else {
            op.close_data();
        }
        let mut got = Vec::new();
        let end = loop {
            match hub.next_stream().await {
                Frame::Data(i, data) if i == id => got.extend(data),
                other => break other,
            }
        };
        assert!(got == sent, "{} bytes", got.len());
        assert_eq!(end, exit(id, 3));
        // Socket 0 first: closing control kills what still runs.
        assert_eq!(op.seen().await, OpSeen::DataClosed);
        assert_eq!(op.seen().await, OpSeen::ControlClosed);
    }
}

#[tokio::test]
async fn a_command_not_found_at_the_end_is_an_exit_code() {
    let (incus, mut hub) = start().await;
    let op = exec(&incus, &mut hub, 1, not_found()).await;
    op.output(b"sh: nope: not found\r\n");
    op.end_mark();
    assert!(matches!(hub.next_stream().await, Frame::Data(1, _)));
    assert_eq!(hub.next_stream().await, exit(1, 127));
}

#[tokio::test]
async fn no_shell_is_its_own_error() {
    let (incus, mut hub) = start().await;
    let op = exec(&incus, &mut hub, 1, not_found()).await;
    op.end_mark();
    assert_eq!(
        hub.next_stream().await,
        failed(1, "no_shell", "there is no shell in this instance")
    );
}

#[tokio::test]
async fn every_refusal_has_its_code() {
    let (incus, mut hub) = start().await;
    let mut id = 0;
    for (status, text, code) in [
        (400, "Instance is not running", "not_running"),
        (400, "Instance is frozen", "not_running"),
        (400, "Bad request", "incus_error"),
        (404, "Instance not found", "not_found"),
        (
            500,
            "This console is already connected. Force is required to take it over.",
            "console_busy",
        ),
        (500, "Something broke", "incus_error"),
    ] {
        for open in [exec_open(id + 1), console_open(id + 2, false)] {
            incus.refuse(status, text);
            id = open["stream_id"].as_u64().unwrap() as u32;
            hub.send(open).await;
            // Incus's text for this one tells of an option of its API.
            let text = match code {
                "console_busy" => {
                    "The console is open elsewhere; in a VM that can also be its screen. \
                     Taking over closes it there."
                }
                _ => text,
            };
            assert_eq!(hub.next_stream().await, failed(id, code, text));
        }
    }
    // An exec that can't start: Incus gives -1 as its exit code, and the reason.
    for (err, code) in [
        ("VM agent isn't currently running", "agent_unavailable"),
        ("Failed to connect to the agent", "agent_unavailable"),
        ("Something broke", "incus_error"),
    ] {
        id += 1;
        let op = exec(
            &incus,
            &mut hub,
            id,
            OpEnd {
                code: Some(-1),
                err,
            },
        )
        .await;
        op.close_data();
        assert_eq!(hub.next_stream().await, failed(id, code, err));
    }

    let error_code = |frame| match frame {
        Frame::Msg(AgentMsg::StreamClose {
            code: None,
            error: Some(e),
            ..
        }) => e.code,
        other => panic!("{other:?}"),
    };
    let open = |kind: &str, args: Value| json!({"type": "stream_open", "stream_id": 99, "kind": kind, "args": args});
    for (open, code) in [
        (open("incus.nope", json!({})), "unknown_kind"),
        (open("incus.exec", json!({"instance": "web-1"})), "bad_args"),
        (
            open(
                "incus.console",
                json!({"instance": "../x", "cols": 80, "rows": 24, "force": false}),
            ),
            "bad_args",
        ),
    ] {
        hub.send(open).await;
        assert_eq!(error_code(hub.next_stream().await), code);
    }

    let root = fixture_root();
    let mut hub = start_session(ctx(&root.join("missing.socket"), &root)).await;
    hub.send(exec_open(1)).await;
    assert_eq!(error_code(hub.next_stream().await), "incus_unavailable");
}

#[tokio::test]
async fn console_can_be_forced() {
    let (incus, mut hub) = start().await;
    let mut op = incus.op(OpEnd::default());
    hub.send(console_open(1, true)).await;
    assert_eq!(hub.next_stream().await, opened(1));
    let seen = incus.seen();
    assert_eq!(seen[0].path, "/1.0/instances/web-1/console");
    assert_eq!(
        serde_json::from_str::<Value>(&seen[0].body).unwrap(),
        json!({"type": "console", "force": true, "width": 100, "height": 30})
    );
    op.output(b"login: ");
    assert_eq!(hub.next_stream().await, Frame::Data(1, b"login: ".to_vec()));
    hub.input(1, b"root\r").await;
    assert_eq!(op.seen().await, OpSeen::Data(b"root\r".to_vec()));
    // The end of a console has no exit code.
    op.end_mark();
    assert_eq!(
        hub.next_stream().await,
        Frame::Msg(AgentMsg::StreamClose {
            stream_id: 1,
            code: None,
            error: None
        })
    );
}

/// Three execs: idle, waiting for acks, and with input its program doesn't read.
async fn three_states(incus: &FakeIncus, hub: &mut HubEnd) -> [OpHandle; 3] {
    let idle = exec(incus, hub, 1, exits(137)).await;
    let stuck_input = exec(incus, hub, 2, exits(137)).await;
    stuck_input.reads(false);
    for _ in 0..40 {
        hub.input(2, &[b'x'; STREAM_CHUNK]).await;
    }
    let stuck_output = exec(incus, hub, 3, exits(137)).await;
    stuck_output.output(&vec![0; STREAM_WINDOW * 2]);
    let mut got = 0;
    while got < STREAM_WINDOW {
        match hub.next_stream().await {
            Frame::Data(3, data) => got += data.len(),
            other => panic!("{other:?}"),
        }
    }
    [idle, stuck_input, stuck_output]
}

#[tokio::test]
async fn hub_close_closes_both_sockets() {
    let (incus, mut hub) = start().await;
    let ops = three_states(&incus, &mut hub).await;
    for id in 1..=3 {
        hub.send(close(id)).await;
    }
    for mut op in ops {
        op.reads(true);
        op.both_closed().await;
    }
    // Late messages for a closed stream are ignored, and it isn't answered.
    hub.input(1, b"x").await;
    hub.send(json!({"type": "stream_ack", "stream_id": 1, "bytes": 5}))
        .await;
    hub.send(close(1)).await;
    let mut op = exec(&incus, &mut hub, 4, exits(0)).await;
    hub.input(4, b"x").await;
    assert_eq!(op.seen().await, OpSeen::Data(b"x".to_vec()));
}

#[tokio::test]
async fn link_loss_closes_both_sockets() {
    for abort in [false, true] {
        let (incus, mut hub) = start().await;
        let ops = three_states(&incus, &mut hub).await;
        if abort {
            hub.done.abort();
        } else {
            drop(hub.ws);
        }
        for mut op in ops {
            op.reads(true);
            op.both_closed().await;
        }
    }
}

#[tokio::test]
async fn output_waits_for_acks() {
    let (incus, mut hub) = start().await;
    let op = exec(&incus, &mut hub, 1, exits(0)).await;
    let sent = pattern(1 << 20);
    // Frames that don't divide the window evenly.
    for part in sent.chunks(30_000) {
        op.output(part);
    }
    op.end_mark();
    let mut got = Vec::new();
    while got.len() < STREAM_WINDOW {
        match hub.next_stream().await {
            Frame::Data(1, data) => got.extend(data),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(got.len(), STREAM_WINDOW);
    let quiet = tokio::time::timeout(Duration::from_millis(300), hub.next_stream()).await;
    assert!(quiet.is_err(), "sent over the window: {quiet:?}");

    // The rest of the link goes on.
    hub.send(json!({"type": "req", "id": 5, "op": "host.info", "args": {}}))
        .await;
    assert!(matches!(
        hub.next_stream().await,
        Frame::Msg(AgentMsg::Res {
            id: 5,
            ok: true,
            ..
        })
    ));
    let other = exec(&incus, &mut hub, 2, exits(0)).await;
    other.output(b"hi");
    assert_eq!(hub.next_stream().await, Frame::Data(2, b"hi".to_vec()));

    // An ack over what was sent doesn't widen the window.
    hub.send(json!({"type": "stream_ack", "stream_id": 1, "bytes": u32::MAX}))
        .await;
    let mut unacked = 0;
    let end = loop {
        match hub.next_stream().await {
            Frame::Data(1, data) => {
                unacked += data.len();
                got.extend(data);
            }
            other => break other,
        }
        assert!(unacked <= STREAM_WINDOW);
        if unacked == STREAM_WINDOW || got.len() == sent.len() {
            hub.send(json!({"type": "stream_ack", "stream_id": 1, "bytes": unacked}))
                .await;
            unacked = 0;
        }
    };
    assert_eq!(end, exit(1, 0));
    assert!(got == sent, "{} bytes", got.len());
}

#[tokio::test]
async fn unread_input_ends_only_that_stream() {
    let (incus, mut hub) = start().await;
    let mut other = exec(&incus, &mut hub, 1, exits(0)).await;
    let mut op = exec(&incus, &mut hub, 2, exits(0)).await;
    op.reads(false);
    // 1 MiB may wait, and the sockets take some more.
    for _ in 0..256 {
        hub.input(2, &[b'x'; STREAM_CHUNK]).await;
    }
    assert_eq!(
        hub.next_stream().await,
        failed(2, "input_overflow", "the program isn't reading its input")
    );
    op.reads(true);
    op.both_closed().await;
    hub.input(1, b"x").await;
    assert_eq!(other.seen().await, OpSeen::Data(b"x".to_vec()));
}

#[tokio::test]
async fn the_17th_stream_is_busy() {
    let (incus, mut hub) = start().await;
    let mut ops = Vec::new();
    for id in 1..=16 {
        ops.push(exec(&incus, &mut hub, id, exits(0)).await);
    }
    hub.send(exec_open(17)).await;
    match hub.next_stream().await {
        Frame::Msg(AgentMsg::StreamClose {
            stream_id: 17,
            code: None,
            error: Some(e),
        }) => assert_eq!(e.code, "busy"),
        other => panic!("{other:?}"),
    }
    // One that ended, and one the hub closed, make room at once.
    ops[0].end_mark();
    assert_eq!(hub.next_stream().await, exit(1, 0));
    ops.push(exec(&incus, &mut hub, 18, exits(0)).await);
    hub.send(close(2)).await;
    ops.push(exec(&incus, &mut hub, 19, exits(0)).await);
}

#[tokio::test]
async fn busy_streams_leave_room_for_the_others() {
    let (incus, mut hub) = start().await;
    let loud = exec(&incus, &mut hub, 1, exits(0)).await;
    let quiet = exec(&incus, &mut hub, 2, exits(0)).await;
    loud.output(&vec![b'x'; 8 << 20]);
    let mut taken = 0;
    let mut answered = false;
    let mut heard = false;
    while !(answered && heard) {
        match hub.next_stream().await {
            Frame::Data(1, data) => {
                if taken == 0 {
                    quiet.output(b"hi");
                    hub.send(json!({"type": "req", "id": 1, "op": "host.info", "args": {}}))
                        .await;
                }
                taken += data.len();
                hub.send(json!({"type": "stream_ack", "stream_id": 1, "bytes": data.len()}))
                    .await;
            }
            Frame::Data(2, data) => heard = data == b"hi",
            Frame::Msg(AgentMsg::Res { id: 1, .. }) => answered = true,
            other => panic!("{other:?}"),
        }
    }
    assert!(
        taken < 4 << 20,
        "waited for {taken} bytes of another stream"
    );
}

/// Both directions full: the agent must go on reading while a send waits.
#[tokio::test]
async fn the_agent_reads_while_its_sends_wait() {
    let (incus, mut hub) = start().await;
    let mut ops = Vec::new();
    for id in 1..=4 {
        ops.push(exec(&incus, &mut hub, id, exits(0)).await);
    }
    for op in &ops {
        op.output(&vec![b'x'; STREAM_WINDOW]);
    }
    // More than the link buffers, while nothing is read here.
    let write = async {
        for _ in 0..32 {
            hub.input(1, &[b'y'; STREAM_CHUNK]).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), write)
        .await
        .expect("the agent stopped reading");
}

#[tokio::test]
async fn shells_open_in_the_project_that_is_asked_for() {
    let (incus, mut hub) = start().await;
    for (id, mut open) in [(1, exec_open(1)), (2, console_open(2, false))] {
        open["args"]["project"] = "my media".into();
        incus.refuse(404, "Instance not found");
        hub.send(open).await;
        let end = hub.next_stream().await;
        assert_eq!(end, failed(id, "not_found", "Instance not found"));
    }
    let paths: Vec<_> = incus.seen().into_iter().map(|s| s.path).collect();
    assert_eq!(
        paths,
        [
            "/1.0/instances/web-1/exec?project=my%20media",
            "/1.0/instances/web-1/console?project=my%20media",
        ]
    );
}

#[tokio::test]
async fn a_bad_project_reaches_no_incus() {
    let (incus, mut hub) = start().await;
    for (id, project) in [(1, "a/b"), (2, ""), (3, "a\nb")] {
        let mut open = exec_open(id);
        open["args"]["project"] = project.into();
        hub.send(open).await;
        let end = hub.next_stream().await;
        assert_eq!(end, failed(id, "bad_args", "bad project name"));
    }
    assert_eq!(incus.seen(), vec![]);
}
