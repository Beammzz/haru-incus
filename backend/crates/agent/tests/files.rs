//! The file explorer over the link, against OpenSSH's `sftp-server`: for the
//! host as the agent starts it, for an instance behind a fake Incus.
//!
//! The server works on the real files of this machine, so every test stays in
//! a temporary folder of its own. What must be refused elsewhere (deleting
//! `/`) is tested in `files.rs`, without a server.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use agent::link::Ctx;
use protocol::{AgentMsg, HubMsg};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

mod common;
use common::{Frame, HubEnd, ctx, fixture_root, sftp_server, start_session, temp_dir, until};

struct Setup {
    hub: HubEnd,
    dir: PathBuf,
}

async fn setup() -> Setup {
    let mut ctx = ctx(Path::new("/nonexistent"), &fixture_root());
    Arc::<Ctx>::get_mut(&mut ctx).unwrap().sftp_server = Some(sftp_server());
    Setup {
        hub: start_session(ctx).await,
        dir: temp_dir("files"),
    }
}

impl Setup {
    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_owned()
    }

    /// Run an op: its data, or its error's code.
    async fn op(&mut self, op: &str, args: Value) -> Result<Value, String> {
        op_on(&mut self.hub, op, args).await
    }

    /// Open a stream that must start.
    async fn open(&mut self, id: u32, kind: &str, args: Value) {
        self.hub.send(open(id, kind, args)).await;
        assert_eq!(
            self.hub.next_stream().await,
            Frame::Msg(AgentMsg::StreamOpened { stream_id: id })
        );
    }

    /// Open one that must not start: its error's code.
    async fn refused(&mut self, id: u32, kind: &str, args: Value) -> String {
        self.hub.send(open(id, kind, args)).await;
        end(self.hub.next_stream().await).expect("not refused")
    }

    /// Names in the folder, hidden ones too.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

async fn op_on(hub: &mut HubEnd, op: &str, args: Value) -> Result<Value, String> {
    hub.send(json!({"type": "req", "id": 1, "op": op, "args": args}))
        .await;
    let is_res = |m: &AgentMsg| matches!(m, AgentMsg::Res { .. });
    match until(hub, is_res).await {
        AgentMsg::Res { ok: true, data, .. } => Ok(data.unwrap_or_default()),
        AgentMsg::Res { error, .. } => Err(error.unwrap().code),
        other => panic!("expected a res, got {other:?}"),
    }
}

fn open(stream_id: u32, kind: &str, args: Value) -> Value {
    json!({"type": "stream_open", "stream_id": stream_id, "kind": kind, "args": args})
}

/// The error code of a `stream_close`.
fn end(frame: Frame) -> Option<String> {
    match frame {
        Frame::Msg(AgentMsg::StreamClose { error, .. }) => error.map(|e| e.code),
        other => panic!("expected the end, got {other:?}"),
    }
}

/// All data of a stream until its end, acknowledged as it comes.
async fn read_all(hub: &mut HubEnd) -> (Vec<u8>, Option<String>) {
    let mut all = Vec::new();
    loop {
        match hub.next_stream().await {
            Frame::Data(stream_id, bytes) => {
                all.extend_from_slice(&bytes);
                let bytes = bytes.len() as u32;
                let ack = HubMsg::StreamAck { stream_id, bytes };
                hub.send(serde_json::to_value(ack).unwrap()).await;
            }
            other => return (all, end(other)),
        }
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len as u32 / 4 + 1)
        .flat_map(u32::to_be_bytes)
        .take(len)
        .collect()
}

#[tokio::test]
async fn a_folder_lists_its_entries() {
    let mut s = setup().await;
    fs::write(s.dir.join("a file"), b"hello").unwrap();
    fs::set_permissions(s.dir.join("a file"), fs::Permissions::from_mode(0o640)).unwrap();
    fs::create_dir(s.dir.join("sub")).unwrap();
    symlink("sub", s.dir.join("to-sub")).unwrap();
    symlink("gone", s.dir.join("broken")).unwrap();

    let list = s.op("files.list", json!({"path": s.path("")})).await;
    let list = list.unwrap();
    assert_eq!(list["truncated"], false);
    let find = |name: &str| {
        let entries = list["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 4);
        entries.iter().find(|e| e["name"] == name).unwrap().clone()
    };
    let file = find("a file");
    let meta = fs::metadata(s.dir.join("a file")).unwrap();
    assert_eq!(
        file,
        json!({"name": "a file", "kind": "file", "size": 5, "mode": 0o640,
            "uid": meta.uid(), "gid": meta.gid(), "modified": meta.mtime()})
    );
    assert_eq!(find("sub")["kind"], "folder");
    let link = find("to-sub");
    assert_eq!(
        (&link["kind"], &link["target"], &link["target_kind"]),
        (&json!("link"), &json!("sub"), &json!("folder"))
    );
    assert_eq!(find("broken")["target"], "gone");
    assert_eq!(find("broken")["target_kind"], Value::Null);
}

#[tokio::test]
async fn a_long_folder_is_cut() {
    let mut s = setup().await;
    for i in 0..5001 {
        fs::write(s.dir.join(i.to_string()), b"").unwrap();
    }
    let list = s.op("files.list", json!({"path": s.path("")})).await;
    let list = list.unwrap();
    assert_eq!(list["entries"].as_array().unwrap().len(), 5000);
    assert_eq!(list["truncated"], true);
}

#[tokio::test]
async fn refusals_have_codes() {
    let mut s = setup().await;
    fs::write(s.dir.join("file"), b"x").unwrap();
    fs::create_dir_all(s.dir.join("full/sub")).unwrap();
    let (file, full, gone) = (s.path("file"), s.path("full"), s.path("gone"));
    for (op, args, code) in [
        ("files.list", json!({"path": gone}), "not_found"),
        ("files.list", json!({"path": file}), "not_a_folder"),
        ("files.list", json!({"path": "relative"}), "bad_args"),
        ("files.list", json!({"path": "/a/../b"}), "bad_args"),
        ("files.list", json!({}), "bad_args"),
        ("files.mkdir", json!({"path": file}), "exists"),
        (
            "files.mkdir",
            json!({"path": format!("{gone}/x")}),
            "not_found",
        ),
        ("files.move", json!({"path": file, "to": full}), "exists"),
        (
            "files.move",
            json!({"path": gone, "to": s.path("new")}),
            "not_found",
        ),
        (
            "files.move",
            json!({"path": full, "to": format!("{full}/sub/x")}),
            "bad_args",
        ),
        ("files.remove", json!({"path": full}), "not_empty"),
        ("files.remove", json!({"path": gone}), "not_found"),
        ("files.chown", json!({"path": file}), "unknown_op"),
    ] {
        let got = s.op(op, args.clone()).await;
        assert_eq!(got, Err(code.to_owned()), "{op} {args}");
    }
    assert_eq!(s.names(), ["file", "full"]);
}

#[tokio::test]
async fn folders_are_made_moved_and_deleted() {
    let mut s = setup().await;
    let (a, b) = (s.path("a"), s.path("b"));
    s.op("files.mkdir", json!({"path": a})).await.unwrap();
    s.op("files.move", json!({"path": a, "to": b}))
        .await
        .unwrap();
    assert_eq!(s.names(), ["b"]);
    s.op("files.remove", json!({"path": b})).await.unwrap();
    assert!(s.names().is_empty());
}

#[tokio::test]
async fn deleting_a_folder_does_not_follow_links() {
    let mut s = setup().await;
    fs::create_dir_all(s.dir.join("keep/deep")).unwrap();
    fs::write(s.dir.join("keep/deep/file"), b"x").unwrap();
    fs::create_dir_all(s.dir.join("gone/1/2/3")).unwrap();
    fs::write(s.dir.join("gone/1/2/file"), b"x").unwrap();
    symlink(s.dir.join("keep"), s.dir.join("gone/1/link")).unwrap();
    let args = json!({"path": s.path("gone"), "recursive": true});
    s.op("files.remove", args).await.unwrap();
    assert_eq!(s.names(), ["keep"]);
    assert!(s.dir.join("keep/deep/file").exists());

    symlink(s.dir.join("keep"), s.dir.join("link")).unwrap();
    let args = json!({"path": s.path("link"), "recursive": true});
    s.op("files.remove", args).await.unwrap();
    assert_eq!(s.names(), ["keep"]);
    assert!(s.dir.join("keep/deep/file").exists());
}

#[tokio::test]
async fn a_file_is_read_whole() {
    let mut s = setup().await;
    for len in [0, 5, 1 << 20] {
        let content = pattern(len);
        fs::write(s.dir.join("f"), &content).unwrap();
        let path = s.path("f");
        s.open(len as u32 + 1, "files.read", json!({"path": path}))
            .await;
        let (got, error) = read_all(&mut s.hub).await;
        let head = format!("{{\"size\":{len}}}\n");
        assert_eq!(&got[..head.len()], head.as_bytes());
        assert!(got[head.len()..] == content, "{len} bytes differ");
        assert_eq!(error, None);
    }
}

#[tokio::test]
async fn only_regular_files_are_read() {
    let mut s = setup().await;
    let pipe = std::ffi::CString::new(s.path("pipe")).unwrap();
    // SAFETY: a valid C string.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let paths = [
        (s.path(""), "not_a_file"),
        (s.path("pipe"), "not_a_file"),
        ("/dev/zero".to_owned(), "not_a_file"),
        (s.path("gone"), "not_found"),
    ];
    for (id, (path, code)) in (1..).zip(paths) {
        let got = s.refused(id, "files.read", json!({"path": path})).await;
        assert_eq!(got, code, "{path}");
    }
}

/// Send `content` in pieces, waiting for the answer to each.
async fn upload(s: &mut Setup, id: u32, name: &str, content: &[u8], overwrite: bool) {
    let args = json!({"path": s.path(name), "size": content.len(), "overwrite": overwrite});
    s.open(id, "files.write", args).await;
    for piece in content.chunks(100_000) {
        s.hub.input(id, piece).await;
        let mut taken = Vec::new();
        while taken.len() < 4 {
            match s.hub.next_stream().await {
                Frame::Data(_, bytes) => taken.extend(bytes),
                other => panic!("expected an answer, got {other:?}"),
            }
        }
        assert_eq!(taken, (piece.len() as u32).to_be_bytes());
    }
    assert_eq!(end(s.hub.next_stream().await), None);
}

#[tokio::test]
async fn a_new_file_is_written() {
    let mut s = setup().await;
    let content = pattern(1_234_567);
    upload(&mut s, 1, "new", &content, false).await;
    upload(&mut s, 2, "empty", b"", false).await;
    assert_eq!(s.names(), ["empty", "new"]);
    assert!(fs::read(s.dir.join("new")).unwrap() == content);
    let mode = fs::metadata(s.dir.join("new")).unwrap().mode();
    assert_eq!(mode & 0o7777, 0o644);
}

#[tokio::test]
async fn a_replaced_file_keeps_its_mode_and_the_link_to_it() {
    let mut s = setup().await;
    fs::create_dir(s.dir.join("sub")).unwrap();
    let real = s.dir.join("sub/real");
    fs::write(&real, b"old").unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o750)).unwrap();
    symlink("sub/real", s.dir.join("link")).unwrap();

    let args = json!({"path": s.path("link"), "size": 3, "overwrite": false});
    assert_eq!(s.refused(1, "files.write", args).await, "exists");
    assert_eq!(fs::read(&real).unwrap(), b"old");

    upload(&mut s, 2, "link", b"new content", true).await;
    let link = fs::symlink_metadata(s.dir.join("link")).unwrap();
    assert!(link.is_symlink());
    assert_eq!(fs::read(&real).unwrap(), b"new content");
    assert_eq!(fs::metadata(&real).unwrap().mode() & 0o7777, 0o750);

    let args = json!({"path": s.path("sub"), "size": 1, "overwrite": true});
    assert_eq!(s.refused(3, "files.write", args).await, "not_a_file");
}

/// Links are resolved by the agent: Incus's server gives their own path back.
#[tokio::test]
async fn links_to_links_are_followed_to_the_file() {
    let mut s = setup().await;
    fs::create_dir_all(s.dir.join("real/deep")).unwrap();
    fs::create_dir(s.dir.join("links")).unwrap();
    fs::write(s.dir.join("real/file"), b"old").unwrap();
    // `..` is that of `real/deep`, not of `links`.
    symlink("../real/deep", s.dir.join("links/deep")).unwrap();
    symlink("../file", s.dir.join("real/deep/up")).unwrap();
    symlink(s.dir.join("links/deep/up"), s.dir.join("start")).unwrap();
    upload(&mut s, 1, "start", b"new", true).await;
    assert_eq!(fs::read(s.dir.join("real/file")).unwrap(), b"new");
    for link in ["start", "links/deep", "real/deep/up"] {
        let meta = fs::symlink_metadata(s.dir.join(link)).unwrap();
        assert!(meta.is_symlink(), "{link}");
    }
    assert_eq!(s.names(), ["links", "real", "start"]);

    symlink("round", s.dir.join("round")).unwrap();
    symlink("gone", s.dir.join("broken")).unwrap();
    for (id, name, code) in [(2, "round", "files_failed"), (3, "broken", "not_found")] {
        let args = json!({"path": s.path(name), "size": 1, "overwrite": true});
        assert_eq!(s.refused(id, "files.write", args).await, code, "{name}");
    }
}

#[tokio::test]
async fn a_file_without_a_length_is_refused() {
    let mut s = setup().await;
    let args = json!({"path": "/proc/self/status"});
    assert_eq!(s.refused(1, "files.read", args).await, "files_failed");
}

/// What a folder's owner puts in the place of an upload isn't given to them.
#[tokio::test]
async fn an_upload_changes_no_file_but_its_own() {
    let mut s = setup().await;
    // SAFETY: always succeeds.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let secret = s.dir.join("secret");
    fs::write(&secret, b"secret").unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
    let home = s.dir.join("home");
    fs::create_dir(&home).unwrap();
    std::os::unix::fs::chown(&home, Some(12345), Some(12345)).unwrap();

    let args = json!({"path": s.path("home/new"), "size": 3, "overwrite": false});
    s.open(1, "files.write", args).await;
    let part = fs::read_dir(&home).unwrap().next().unwrap().unwrap().path();
    fs::rename(&part, home.join("moved")).unwrap();
    symlink(&secret, &part).unwrap();
    s.hub.input(1, b"new").await;
    while matches!(s.hub.next_stream().await, Frame::Data(..)) {}
    let meta = fs::metadata(&secret).unwrap();
    assert_eq!((meta.uid(), meta.mode() & 0o7777), (0, 0o600));

    let folder = s.path("home/folder");
    s.op("files.mkdir", json!({"path": folder})).await.unwrap();
    assert_eq!(fs::metadata(&folder).unwrap().uid(), 12345);
}

#[tokio::test]
async fn an_upload_that_is_cut_off_leaves_nothing() {
    let mut s = setup().await;
    fs::write(s.dir.join("file"), b"old").unwrap();
    let args = json!({"path": s.path("file"), "size": 1000, "overwrite": true});
    s.open(1, "files.write", args.clone()).await;
    s.hub.input(1, &[b'x'; 500]).await;
    // Its answer: the temporary file is there.
    s.hub.next_stream().await;
    assert_eq!(s.names().len(), 2);
    s.hub
        .send(json!({"type": "stream_close", "stream_id": 1}))
        .await;
    let gone = async {
        while s.names().len() > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), gone)
        .await
        .expect("the temporary file is still there");
    assert_eq!(fs::read(s.dir.join("file")).unwrap(), b"old");

    s.open(2, "files.write", args).await;
    s.hub.input(2, &[b'x'; 1001]).await;
    assert_eq!(end(s.hub.next_stream().await).as_deref(), Some("bad_args"));
    assert_eq!(s.names(), ["file"]);
}

/// The temporary file can't be deleted over the connection that broke.
#[tokio::test]
async fn an_upload_whose_server_dies_leaves_nothing() {
    let dir = temp_dir("dies");
    let (script, pid) = (dir.join("server"), dir.join("pid"));
    let text = format!(
        "#!/bin/sh\n[ -e {0} ] || echo $$ > {0}\nexec {1} \"$@\"\n",
        pid.display(),
        sftp_server().display()
    );
    fs::write(&script, text).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let mut ctx = ctx(Path::new("/nonexistent"), &fixture_root());
    Arc::<Ctx>::get_mut(&mut ctx).unwrap().sftp_server = Some(script);
    let mut s = Setup {
        hub: start_session(ctx).await,
        dir: temp_dir("files"),
    };
    let args = json!({"path": s.path("file"), "size": 1000, "overwrite": false});
    s.open(1, "files.write", args).await;
    s.hub.input(1, &[b'x'; 500]).await;
    s.hub.next_stream().await;
    assert_eq!(s.names().len(), 1);
    let pid: i32 = fs::read_to_string(pid).unwrap().trim().parse().unwrap();
    // SAFETY: a plain signal to a child of this test.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    s.hub.input(1, &[b'x'; 500]).await;
    let code = end(s.hub.next_stream().await);
    assert_eq!(code.as_deref(), Some("files_failed"));
    assert_eq!(s.names(), Vec::<String>::new());
}

#[tokio::test]
async fn a_host_without_a_file_server_says_so() {
    let mut hub = start_session(ctx(Path::new("/nonexistent"), &fixture_root())).await;
    let got = op_on(&mut hub, "files.list", json!({"path": "/"})).await;
    assert_eq!(got, Err("unsupported".to_owned()));
}

/// An Incus that answers one request with `reply`, then, if it was a `101`,
/// is an `sftp-server`. Gives the request's first line.
fn fake_incus(reply: &'static str) -> (PathBuf, tokio::task::JoinHandle<String>) {
    let socket = temp_dir("incus").join("unix.socket");
    let listener = UnixListener::bind(&socket).unwrap();
    let task = tokio::spawn(async move {
        let (mut stream, head) = loop {
            let mut stream = BufReader::new(listener.accept().await.unwrap().0);
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                head.push(line.trim().to_lowercase());
            }
            // The agent also subscribes to the events.
            if head.contains(&"upgrade: sftp".to_owned()) {
                break (stream, head);
            }
        };
        stream.write_all(reply.as_bytes()).await.unwrap();
        if reply.starts_with("HTTP/1.1 101") {
            let mut server = tokio::process::Command::new(sftp_server())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut output = server.stdout.take().unwrap();
            let mut input = server.stdin.take().unwrap();
            let (mut from_agent, mut to_agent) = tokio::io::split(stream);
            // Until the agent hangs up.
            tokio::select! {
                _ = tokio::io::copy(&mut from_agent, &mut input) => {}
                _ = tokio::io::copy(&mut output, &mut to_agent) => {}
            }
        }
        head[0].clone()
    });
    (socket, task)
}

#[tokio::test]
async fn an_instance_is_reached_through_incus() {
    let upgrade =
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: sftp\r\n\r\n";
    for (project, path) in [
        (None, "/1.0/instances/web-1/sftp"),
        (Some("media"), "/1.0/instances/web-1/sftp?project=media"),
    ] {
        let (socket, incus) = fake_incus(upgrade);
        let mut hub = start_session(ctx(&socket, &fixture_root())).await;
        let dir = temp_dir("instance");
        fs::write(dir.join("inside"), b"x").unwrap();
        let mut args = json!({"instance": "web-1", "path": dir});
        if let Some(project) = project {
            args["project"] = project.into();
        }
        let list = op_on(&mut hub, "files.list", args).await.unwrap();
        assert_eq!(list["entries"][0]["name"], "inside");
        let request = tokio::time::timeout(Duration::from_secs(5), incus).await;
        assert_eq!(
            request.expect("the connection is still open").unwrap(),
            format!("get {path} http/1.1")
        );
    }
}

#[tokio::test]
async fn what_incus_refuses_has_a_code() {
    for (reply, code) in [
        (
            "HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n\
             {\"type\":\"error\",\"error\":\"Instance not found\"}",
            "not_found",
        ),
        (
            "HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\n\r\n\
             {\"error\":\"Failed getting instance SFTP connection: VM agent isn't currently running\"}",
            "agent_unavailable",
        ),
    ] {
        let (socket, _incus) = fake_incus(reply);
        let mut hub = start_session(ctx(&socket, &fixture_root())).await;
        let args = json!({"instance": "web-1", "path": "/"});
        let got = op_on(&mut hub, "files.list", args).await;
        assert_eq!(got, Err(code.to_owned()));
    }
}
