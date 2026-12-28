//! `image.download` over the link, with a socket that acts as Incus: it
//! answers an export as Incus 7.0.2 does, whole or broken off.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use protocol::{AgentMsg, HubMsg, RpcError};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::time::timeout;

mod common;
use common::{Frame, HubEnd, ctx, fixture_root, start_session, temp_dir};

const FP: &str = "06b86454720d36b20f94e31c6812e05ec51c1b568cf3a8abd273769d213394bb";
/// As Go makes them: 60 hex digits.
const BOUNDARY: &str = "5c1d0e8f9a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b";

struct Setup {
    hub: HubEnd,
    /// The request lines of the exports, in lower case.
    asked: mpsc::UnboundedReceiver<String>,
}

/// An Incus that answers each export with `reply`, byte for byte, and then
/// closes.
async fn setup(reply: Vec<u8>) -> Setup {
    let socket = temp_dir("image").join("unix.socket");
    let listener = UnixListener::bind(&socket).unwrap();
    let (tx, asked) = mpsc::unbounded_channel();
    let reply = Arc::new(reply);
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (reply, tx) = (reply.clone(), tx.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                if export_head(&mut stream, &tx).await {
                    // The agent may have gone, having what it wanted.
                    let _ = stream.get_mut().write_all(&reply).await;
                    let _ = stream.get_mut().shutdown().await;
                }
            });
        }
    });
    Setup {
        hub: start_session(ctx(&socket, &fixture_root())).await,
        asked,
    }
}

/// Read a request's head. False if it isn't about an image: the link asks for
/// the version by itself.
async fn export_head(
    stream: &mut BufReader<UnixStream>,
    asked: &mpsc::UnboundedSender<String>,
) -> bool {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if stream.read_line(&mut head).await.unwrap() == 0 {
            return false;
        }
    }
    let line = head.lines().next().unwrap().to_lowercase();
    let export = line.starts_with("get /1.0/images/");
    if export {
        let _ = asked.send(line);
    }
    export
}

/// A file of `len` bytes, with what looks like the start of a delimiter here
/// and there.
fn file(len: usize, seed: u8) -> Vec<u8> {
    let mut all: Vec<u8> = (0..len).map(|i| (i % 251) as u8 ^ seed).collect();
    let almost = format!("\r\n--{}", &BOUNDARY[..BOUNDARY.len() - 1]);
    for at in [7, len / 3, len / 2] {
        if at + almost.len() <= len {
            all[at..at + almost.len()].copy_from_slice(almost.as_bytes());
        }
    }
    all
}

/// The reply for an image of one file.
fn unified(body: &[u8], length: usize) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {length}\r\n\
         Content-Disposition: inline;filename={FP}.tar.xz\r\nX-Incus-Type: incus\r\n\r\n"
    );
    [head.as_bytes(), body].concat()
}

/// A part of a multipart body, as Go's `CreateFormFile` writes it.
fn part(name: &str, file: &str, data: &[u8], first: bool) -> Vec<u8> {
    let start = if first { "" } else { "\r\n" };
    let head = format!(
        "{start}--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"; \
         filename=\"{file}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    [head.as_bytes(), data].concat()
}

/// What Go's `Writer.Close` writes.
fn closing() -> Vec<u8> {
    format!("\r\n--{BOUNDARY}--\r\n").into_bytes()
}

/// What Incus adds after that if it could not send a file whole.
const FAILED: &[u8] =
    b"{\"type\":\"error\",\"status\":\"\",\"error_code\":500,\"error\":\"input/output error\"}\n";

fn head_of_two() -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: multipart/form-data; boundary={BOUNDARY}\r\n\
         Transfer-Encoding: chunked\r\nX-Incus-Type: incus\r\n\r\n"
    )
    .into_bytes()
}

/// `body` in chunks, without the one that ends it.
fn chunks(body: &[u8]) -> Vec<u8> {
    let mut all = Vec::new();
    for chunk in body.chunks(40_000) {
        all.extend(format!("{:x}\r\n", chunk.len()).into_bytes());
        all.extend(chunk);
        all.extend(b"\r\n");
    }
    all
}

/// A whole reply with the body `body`.
fn multipart(body: &[u8]) -> Vec<u8> {
    [head_of_two(), chunks(body), b"0\r\n\r\n".to_vec()].concat()
}

/// The body for a split image.
fn split_body(metadata: &[u8], kind: &str, rootfs: &[u8]) -> Vec<u8> {
    [
        part("metadata", &format!("meta-{FP}.tar.xz"), metadata, true),
        part(kind, &format!("{FP}.squashfs"), rootfs, false),
        closing(),
    ]
    .concat()
}

impl Setup {
    async fn open(&mut self, part: Option<&str>) {
        let mut args = json!({"fingerprint": FP});
        if let Some(part) = part {
            args["part"] = part.into();
        }
        self.open_with(args).await;
    }

    async fn open_with(&mut self, args: Value) {
        let open =
            json!({"type": "stream_open", "stream_id": 1, "kind": "image.download", "args": args});
        self.hub.send(open).await;
    }

    async fn opened(&mut self, part: Option<&str>) {
        self.open(part).await;
        let opened = AgentMsg::StreamOpened { stream_id: 1 };
        assert_eq!(self.hub.next_stream().await, Frame::Msg(opened));
    }

    async fn ack(&mut self, bytes: usize) {
        let bytes = bytes as u32;
        let ack = HubMsg::StreamAck {
            stream_id: 1,
            bytes,
        };
        self.hub.send(serde_json::to_value(ack).unwrap()).await;
    }

    /// What comes, and how the stream ended.
    async fn rest(&mut self) -> (Vec<u8>, Option<RpcError>) {
        let mut all = Vec::new();
        loop {
            match self.hub.next_stream().await {
                Frame::Data(_, bytes) => {
                    all.extend_from_slice(&bytes);
                    self.ack(bytes.len()).await;
                }
                Frame::Msg(AgentMsg::StreamOpened { .. }) => {}
                Frame::Msg(AgentMsg::StreamClose { error, .. }) => return (all, error),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    /// The line that lists the parts.
    async fn parts(&mut self) -> Value {
        self.opened(None).await;
        let (said, error) = self.rest().await;
        assert_eq!(error, None);
        assert_eq!(said.last(), Some(&b'\n'));
        serde_json::from_slice(&said).unwrap()
    }

    /// The whole of `part`, which must be there.
    async fn got(&mut self, part: &str) -> Vec<u8> {
        self.opened(Some(part)).await;
        let (said, error) = self.rest().await;
        assert_eq!(error, None, "{part}");
        said
    }

    async fn error(&mut self, part: Option<&str>) -> RpcError {
        self.open(part).await;
        self.rest().await.1.expect("it ended well")
    }
}

#[tokio::test]
async fn a_unified_image_is_one_part() {
    let whole = file(700_000, 1);
    let mut s = setup(unified(&whole, whole.len())).await;
    assert_eq!(
        s.parts().await,
        json!({"parts": [{"part": "image", "file": format!("{FP}.tar.xz")}]})
    );
    assert!(s.got("image").await == whole);
    let line = format!("get /1.0/images/{FP}/export http/1.1");
    assert_eq!(s.asked.recv().await.unwrap(), line);
}

#[tokio::test]
async fn a_split_image_gives_the_part_asked_for() {
    for kind in ["rootfs", "rootfs.img"] {
        let (metadata, rootfs) = (file(1_200, 2), file(900_000, 3));
        let mut s = setup(multipart(&split_body(&metadata, kind, &rootfs))).await;
        assert_eq!(
            s.parts().await,
            json!({"parts": [
                {"part": "metadata", "file": format!("meta-{FP}.tar.xz")},
                {"part": kind, "file": format!("{FP}.squashfs")},
            ]})
        );
        assert!(s.got("metadata").await == metadata);
        assert!(s.got(kind).await == rootfs);
    }
    // A big one before the other is skipped whole.
    let (metadata, rootfs) = (file(300_000, 4), file(10, 5));
    let mut s = setup(multipart(&split_body(&metadata, "rootfs", &rootfs))).await;
    assert!(s.got("rootfs").await == rootfs);
}

#[tokio::test]
async fn the_project_goes_in_the_query() {
    let mut s = setup(unified(b"x", 1)).await;
    let args = json!({"fingerprint": &FP[..12], "project": "my x&y", "part": "image"});
    s.open_with(args).await;
    assert_eq!(s.rest().await, (b"x".to_vec(), None));
    let line = format!(
        "get /1.0/images/{}/export?project=my%20x%26y http/1.1",
        &FP[..12]
    );
    assert_eq!(s.asked.recv().await.unwrap(), line);
}

/// Whether the part it asked for ends in an error.
async fn cut(reply: Vec<u8>, part: &str, what: &str) {
    let mut s = setup(reply).await;
    s.open(Some(part)).await;
    let (_, error) = s.rest().await;
    let error = error.unwrap_or_else(|| panic!("{what}: it ended well"));
    assert_eq!(error.code, "incus_error", "{what}: {}", error.message);
}

#[tokio::test]
async fn a_cut_reply_ends_in_an_error() {
    let whole = file(300_000, 1);
    cut(unified(&whole[..200_000], whole.len()), "image", "short").await;

    let (metadata, rootfs) = (file(1_200, 2), file(300_000, 3));
    let body = split_body(&metadata, "rootfs", &rootfs);
    let open = &body[..body.len() - closing().len()];
    cut(multipart(open), "rootfs", "no closing delimiter").await;
    cut(multipart(&body[..body.len() - 4]), "rootfs", "half a one").await;
    cut(multipart(&body[..100_000]), "rootfs", "half a file").await;
    // All is there, but the reply was never ended.
    let unended = [head_of_two(), chunks(&body)].concat();
    cut(unended, "rootfs", "no last chunk").await;

    // Incus closes its writer also when a file broke off, and says why after.
    let failed = [open[..100_000].to_vec(), closing(), FAILED.to_vec()].concat();
    cut(multipart(&failed), "rootfs", "an error in the second").await;
    let first = part("metadata", "meta-x", &metadata[..100], true);
    let failed = [first, closing(), FAILED.to_vec()].concat();
    cut(multipart(&failed), "metadata", "an error in the first").await;
}

/// Neither is enough to be whole.
#[tokio::test]
async fn a_cut_reply_lists_nothing() {
    let metadata = part("metadata", "meta-x", b"meta", true);
    let mut s = setup(multipart(&[metadata, closing()].concat())).await;
    assert_eq!(s.error(None).await.code, "incus_error");
}

#[tokio::test]
async fn what_is_not_there() {
    let mut s = setup(unified(b"x", 1)).await;
    for part in ["metadata", "rootfs"] {
        assert_eq!(s.error(Some(part)).await.code, "not_found", "{part}");
    }
    let body = split_body(b"m", "rootfs", b"r");
    let mut s = setup(multipart(&body)).await;
    for part in ["image", "rootfs.img"] {
        assert_eq!(s.error(Some(part)).await.code, "not_found", "{part}");
    }

    let body = json!({"type": "error", "error": "Image not found"}).to_string();
    let gone = format!(
        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut s = setup(gone.into_bytes()).await;
    let error = s.error(None).await;
    assert_eq!(
        (error.code.as_str(), error.message.as_str()),
        ("not_found", "Image not found")
    );
}

#[tokio::test]
async fn bad_arguments_never_reach_incus() {
    let mut s = setup(unified(b"x", 1)).await;
    for args in [
        json!({"fingerprint": "0123456789a"}),
        json!({"fingerprint": "../../../../1.0/x"}),
        json!({"fingerprint": "0123456789ab?project=x"}),
        json!({"fingerprint": "0".repeat(65)}),
        json!({"fingerprint": FP, "part": "rootfs.tar"}),
        json!({"part": "image"}),
    ] {
        s.open_with(args.clone()).await;
        let error = s.rest().await.1.expect("it ended well");
        assert_eq!(error.code, "bad_args", "{args}");
    }
    assert!(s.asked.try_recv().is_err());
}

/// What the hub doesn't take stays with Incus, not in the agent.
#[tokio::test]
async fn a_slow_hub_slows_incus() {
    const PIECE: usize = 1 << 20;
    let socket = temp_dir("image").join("unix.socket");
    let listener = UnixListener::bind(&socket).unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let count = sent.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let (tx, _rx) = mpsc::unbounded_channel();
            if !export_head(&mut stream, &tx).await {
                continue;
            }
            let start = [head_of_two(), chunks(&part("metadata", "m", b"m", true))].concat();
            let rootfs = chunks(&part("rootfs", "r", b"", false));
            let _ = stream.get_mut().write_all(&[start, rootfs].concat()).await;
            let piece = chunks(&vec![7; PIECE]);
            for _ in 0..200 {
                if stream.get_mut().write_all(&piece).await.is_err() {
                    break;
                }
                count.fetch_add(PIECE, Ordering::Relaxed);
            }
        }
    });
    let mut hub = start_session(ctx(&socket, &fixture_root())).await;
    let args = json!({"fingerprint": FP, "part": "rootfs"});
    hub.send(
        json!({"type": "stream_open", "stream_id": 1, "kind": "image.download", "args": args}),
    )
    .await;
    // Nothing is acknowledged.
    let read = async {
        loop {
            hub.next_stream().await;
        }
    };
    let _ = timeout(Duration::from_secs(2), read).await;
    let stuck = sent.load(Ordering::Relaxed);
    // Most of that is in the buffers of the socket.
    assert!(stuck < 40 * PIECE, "{stuck} bytes are on the way");
}
