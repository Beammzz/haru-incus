//! `backup.export` and `backup.import` over the link, with a socket that acts
//! as Incus.

use std::io::Read;

use flate2::read::GzDecoder;
use protocol::{AgentMsg, HubMsg, RpcError};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::mpsc;

mod common;
use common::{Frame, HubEnd, ctx, fixture_root, start_session, temp_dir};

/// What Incus got of one request: its head in lower case, and its body with the
/// chunk framing taken off, with whether the body was ended.
struct Got {
    head: String,
    body: Vec<u8>,
    ended: bool,
}

/// An Incus that answers each request about instances with `reply` once it has
/// read it.
async fn setup(reply: Vec<u8>) -> (HubEnd, mpsc::UnboundedReceiver<Got>) {
    let socket = temp_dir("backup").join("unix.socket");
    let listener = UnixListener::bind(&socket).unwrap();
    let (tx, got) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (reply, tx) = (reply.clone(), tx.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut head).await.unwrap() == 0 {
                        return;
                    }
                }
                let head = head.to_lowercase();
                if !head.starts_with("post /1.0/instances") {
                    return;
                }
                let (mut body, mut ended) = (Vec::new(), false);
                if head.contains("transfer-encoding: chunked") {
                    loop {
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let len = usize::from_str_radix(line.trim(), 16).unwrap();
                        let mut chunk = vec![0; len + 2];
                        if stream.read_exact(&mut chunk).await.is_err() {
                            break;
                        }
                        if len == 0 {
                            ended = true;
                            break;
                        }
                        body.extend_from_slice(&chunk[..len]);
                    }
                } else {
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "));
                    body = vec![0; len.unwrap().parse().unwrap()];
                    stream.read_exact(&mut body).await.unwrap();
                    ended = true;
                }
                let _ = tx.send(Got { head, body, ended });
                if ended {
                    let _ = stream.get_mut().write_all(&reply).await;
                    let _ = stream.get_mut().shutdown().await;
                }
            });
        }
    });
    (start_session(ctx(&socket, &fixture_root())).await, got)
}

/// A reply of `body`, ended cleanly.
fn chunked(body: &[u8]) -> Vec<u8> {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                Transfer-Encoding: chunked\r\n\r\n";
    let mut all = head.as_bytes().to_vec();
    for chunk in body.chunks(40_000) {
        all.extend(format!("{:x}\r\n", chunk.len()).into_bytes());
        all.extend(chunk);
        all.extend(b"\r\n");
    }
    all.extend(b"0\r\n\r\n");
    all
}

/// A tar of one file, without its end.
fn entry() -> Vec<u8> {
    let data: Vec<u8> = (0..100 * 1024).map(|i| (i % 251) as u8).collect();
    let mut header = vec![0; 512];
    header[..5].copy_from_slice(b"index");
    header[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    header[156] = b'0';
    [header, data].concat()
}

async fn open(hub: &mut HubEnd, kind: &str, args: Value) {
    let open = json!({"type": "stream_open", "stream_id": 1, "kind": kind, "args": args});
    hub.send(open).await;
}

/// What comes, and how the stream ended.
async fn rest(hub: &mut HubEnd) -> (Vec<u8>, Option<RpcError>) {
    let mut all = Vec::new();
    loop {
        match hub.next_stream().await {
            Frame::Data(_, bytes) => {
                let ack = HubMsg::StreamAck {
                    stream_id: 1,
                    bytes: bytes.len() as u32,
                };
                hub.send(serde_json::to_value(ack).unwrap()).await;
                all.extend(bytes);
            }
            Frame::Msg(AgentMsg::StreamOpened { .. }) => {}
            Frame::Msg(AgentMsg::StreamClose { error, .. }) => return (all, error),
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// The unpacked bytes, and whether the gzip stream was finished.
fn unpack(packed: &[u8]) -> (Vec<u8>, bool) {
    let mut all = Vec::new();
    let done = GzDecoder::new(packed).read_to_end(&mut all).is_ok();
    (all, done)
}

#[tokio::test]
async fn an_export_is_the_gzip_of_a_whole_tar() {
    let tar = [entry(), vec![0; 1024]].concat();
    let (mut hub, mut got) = setup(chunked(&tar)).await;
    let args = json!({"project": "media", "name": "web", "snapshots": false});
    open(&mut hub, "backup.export", args).await;
    let (packed, error) = rest(&mut hub).await;
    assert_eq!(error, None);
    assert!(unpack(&packed) == (tar, true));
    let got = got.recv().await.unwrap();
    let line = "post /1.0/instances/web/backups?project=media http/1.1\r\n";
    assert!(got.head.starts_with(line), "{}", got.head);
    assert!(got.head.contains("accept: application/octet-stream\r\n"));
    let body: Value = serde_json::from_slice(&got.body).unwrap();
    assert_eq!(
        body,
        json!({"instance_only": true, "optimized_storage": false,
            "compression_algorithm": "none"})
    );
}

/// Incus ends a failed export cleanly: only the archive tells.
#[tokio::test]
async fn an_export_without_the_tars_end_fails_and_is_not_finished() {
    let (mut hub, _got) = setup(chunked(&entry())).await;
    let args = json!({"name": "web", "snapshots": true});
    open(&mut hub, "backup.export", args).await;
    let (packed, error) = rest(&mut hub).await;
    assert_eq!(error.expect("it ended well").code, "incus_error");
    assert!(!unpack(&packed).1);
}

fn accepted() -> Vec<u8> {
    let body = json!({"type": "async", "operation": "/1.0/operations/abc"}).to_string();
    format!(
        "HTTP/1.1 202 Accepted\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

async fn importing(hub: &mut HubEnd, size: u64) {
    let args = json!({"project": "media", "name": "web", "pool": "tank", "size": size});
    open(hub, "backup.import", args).await;
    let opened = AgentMsg::StreamOpened { stream_id: 1 };
    assert_eq!(hub.next_stream().await, Frame::Msg(opened));
}

#[tokio::test]
async fn an_import_is_passed_on() {
    let (mut hub, mut got) = setup(accepted()).await;
    importing(&mut hub, 5).await;
    hub.input(1, b"hello").await;
    let (said, error) = rest(&mut hub).await;
    assert_eq!(error, None);
    let line = b"{\"operation\":\"/1.0/operations/abc\"}\n";
    assert_eq!(said, [&5u32.to_be_bytes()[..], line].concat());
    let got = got.recv().await.unwrap();
    let line = "post /1.0/instances?project=media http/1.1\r\n";
    assert!(got.head.starts_with(line), "{}", got.head);
    for header in [
        "content-type: application/octet-stream",
        "x-incus-name: web",
        "x-incus-pool: tank",
        "x-incus-copy: true",
        "x-incus-config: boot.autostart=false\r\n",
    ] {
        assert!(got.head.contains(header), "{header}");
    }
    assert_eq!((got.body.as_slice(), got.ended), (&b"hello"[..], true));
}

#[tokio::test]
async fn a_short_body_cuts_the_connection() {
    let (mut hub, mut got) = setup(accepted()).await;
    importing(&mut hub, 10).await;
    hub.input(1, b"hello").await;
    let close = HubMsg::StreamClose { stream_id: 1 };
    hub.send(serde_json::to_value(close).unwrap()).await;
    assert!(!got.recv().await.unwrap().ended);
}

#[tokio::test]
async fn streaming_import_without_size_finishes_on_empty_frame() {
    let (mut hub, mut got) = setup(accepted()).await;
    let args = json!({"name": "web", "pool": "tank"});
    open(&mut hub, "backup.import", args).await;
    assert_eq!(
        hub.next_stream().await,
        Frame::Msg(AgentMsg::StreamOpened { stream_id: 1 })
    );
    hub.input(1, b"hel").await;
    hub.input(1, b"lo").await;
    hub.input(1, b"").await;
    let (said, error) = rest(&mut hub).await;
    assert_eq!(error, None);
    let line = b"{\"operation\":\"/1.0/operations/abc\"}\n";
    assert_eq!(
        said,
        [&3u32.to_be_bytes()[..], &2u32.to_be_bytes()[..], line].concat()
    );
    let got = got.recv().await.unwrap();
    assert_eq!((got.body.as_slice(), got.ended), (&b"hello"[..], true));
}

#[tokio::test]
async fn streaming_import_without_empty_frame_cuts_the_connection() {
    let (mut hub, mut got) = setup(accepted()).await;
    let args = json!({"name": "web", "pool": "tank"});
    open(&mut hub, "backup.import", args).await;
    assert_eq!(
        hub.next_stream().await,
        Frame::Msg(AgentMsg::StreamOpened { stream_id: 1 })
    );
    hub.input(1, b"hello").await;
    let close = HubMsg::StreamClose { stream_id: 1 };
    hub.send(serde_json::to_value(close).unwrap()).await;
    assert!(!got.recv().await.unwrap().ended);
}

#[tokio::test]
async fn streaming_import_rejects_empty_archive_and_early_empty_frame() {
    let (mut hub, _got) = setup(accepted()).await;
    open(
        &mut hub,
        "backup.import",
        json!({"name": "web", "pool": "tank"}),
    )
    .await;
    assert_eq!(
        hub.next_stream().await,
        Frame::Msg(AgentMsg::StreamOpened { stream_id: 1 })
    );
    hub.input(1, b"").await;
    let (_, error) = rest(&mut hub).await;
    assert_eq!(error.expect("empty archive fails").code, "bad_args");

    let (mut hub, _got) = setup(accepted()).await;
    importing(&mut hub, 10).await;
    hub.input(1, b"").await;
    let (_, error) = rest(&mut hub).await;
    assert_eq!(error.expect("early empty frame fails").code, "bad_args");
}
