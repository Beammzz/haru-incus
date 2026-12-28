//! `image.download` and `image.upload` over the link, with a socket that acts
//! as Incus: it answers an export as Incus 7.0.2 does, whole or broken off, and
//! tells a body that was ended from one that was only cut off.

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

mod upload {
    use std::time::Duration;

    use futures_util::stream;
    use multer::Multipart;
    use protocol::{AgentMsg, RpcError};
    use serde_json::{Value, json};
    use tokio::net::UnixListener;
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    use super::common::{
        Frame, HubEnd, OnPost, Posted, ctx, fixture_root, start_session, take_post, temp_dir,
    };
    use super::file;

    const OPERATION: &str = "/1.0/operations/0a-1b";

    struct Setup {
        hub: HubEnd,
        posts: mpsc::UnboundedReceiver<Posted>,
        /// Where the socket is: Incus's own folder.
        dir: std::path::PathBuf,
    }

    async fn setup(incus: OnPost) -> Setup {
        let dir = temp_dir("upload");
        let socket = dir.join("unix.socket");
        let listener = UnixListener::bind(&socket).unwrap();
        let (tx, posts) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(take_post(stream, incus, OPERATION, tx.clone()));
            }
        });
        Setup {
            hub: start_session(ctx(&socket, &fixture_root())).await,
            posts,
            dir,
        }
    }

    fn args(size: usize) -> Value {
        json!({"alias": "site", "vm": false, "size": size})
    }

    impl Setup {
        async fn open(&mut self, args: Value) {
            let open = json!({"type": "stream_open", "stream_id": 1, "kind": "image.upload", "args": args});
            self.hub.send(open).await;
        }

        async fn opened(&mut self, args: Value) {
            self.open(args).await;
            let opened = AgentMsg::StreamOpened { stream_id: 1 };
            assert_eq!(self.hub.next_stream().await, Frame::Msg(opened));
        }

        /// What comes, and how the stream ended.
        async fn rest(&mut self) -> (Vec<u8>, Option<RpcError>) {
            let mut all = Vec::new();
            loop {
                match self.hub.next_stream().await {
                    Frame::Data(_, bytes) => all.extend(bytes),
                    Frame::Msg(AgentMsg::StreamClose { error, .. }) => return (all, error),
                    other => panic!("unexpected {other:?}"),
                }
            }
        }

        /// Send `file` in pieces of `piece` bytes, and have it taken.
        async fn sent(&mut self, file: &[u8], piece: usize) -> Posted {
            let mut answers = Vec::new();
            for piece in file.chunks(piece) {
                self.hub.input(1, piece).await;
                answers.extend((piece.len() as u32).to_be_bytes());
            }
            let (said, error) = self.rest().await;
            assert_eq!(error, None);
            // The answers of `files.write`, then the operation.
            assert_eq!(said[..answers.len()], answers);
            let last = format!("{}\n", json!({"operation": OPERATION}));
            assert_eq!(String::from_utf8_lossy(&said[answers.len()..]), last);
            self.posted().await
        }

        async fn posted(&mut self) -> Posted {
            timeout(Duration::from_secs(5), self.posts.recv())
                .await
                .expect("Incus got nothing")
                .unwrap()
        }

        /// The stream ends without having started, and Incus is told nothing.
        async fn refused(&mut self, args: Value) -> RpcError {
            self.open(args).await;
            let error = match self.hub.next_stream().await {
                Frame::Msg(AgentMsg::StreamClose { error, .. }) => error,
                other => panic!("unexpected {other:?}"),
            };
            assert!(self.posts.try_recv().is_err());
            error.expect("it ended well")
        }
    }

    /// The value of the header `name`, as it came.
    fn header<'a>(posted: &'a Posted, name: &str) -> Option<&'a str> {
        let mut lines = posted.raw_head.lines().skip(1);
        lines.find_map(|line| {
            let (is, value) = line.split_once(": ")?;
            is.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    #[tokio::test]
    async fn unified() {
        let mut s = setup(OnPost::Takes).await;
        let whole = file(300_000, 1);
        let mut with = args(whole.len());
        with["alias"] = "os/my.site:1\r\nX-Incus-public: true".into();
        // Incus is never given one this way: see the hub.
        with["description"] = "Debian".into();
        // Says nothing of a file that is one.
        with["vm"] = true.into();
        s.opened(with).await;
        let posted = s.sent(&whole, 16_000).await;
        assert!(posted.ended && posted.body == whole);
        assert_eq!(
            posted.raw_head.lines().next().unwrap(),
            "POST /1.0/images HTTP/1.1"
        );
        assert_eq!(
            header(&posted, "content-type"),
            Some("application/octet-stream")
        );
        assert_eq!(
            header(&posted, "x-incus-aliases"),
            Some("alias=os%2Fmy.site%3A1%0D%0AX-Incus-public%3A+true")
        );
        assert_eq!(header(&posted, "x-incus-properties"), None);
        assert_eq!(header(&posted, "x-incus-public"), None);
        assert_eq!(header(&posted, "transfer-encoding"), Some("chunked"));
    }

    #[tokio::test]
    async fn the_project_is_in_the_path() {
        let mut s = setup(OnPost::Takes).await;
        let mut with = args(10);
        with["project"] = "my x&y".into();
        s.opened(with).await;
        let posted = s.sent(b"0123456789", 4).await;
        assert_eq!(
            posted.raw_head.lines().next().unwrap(),
            "POST /1.0/images?project=my%20x%26y HTTP/1.1"
        );
    }

    /// The parts of a `multipart/form-data` body: name and bytes.
    async fn parts(posted: &Posted) -> Vec<(String, Vec<u8>)> {
        let content_type = header(posted, "content-type").unwrap();
        assert!(content_type.starts_with("multipart/form-data; boundary="));
        let boundary = multer::parse_boundary(content_type).unwrap();
        let closing = format!("\r\n--{boundary}--\r\n");
        assert!(posted.body.ends_with(closing.as_bytes()));
        let body = Ok::<_, std::io::Error>(posted.body.clone());
        let body = stream::once(async { body.map(axum::body::Bytes::from) });
        let mut reply = Multipart::new(body, boundary);
        let mut parts = Vec::new();
        while let Some(field) = reply.next_field().await.unwrap() {
            let name = field.name().unwrap().to_owned();
            assert_eq!(field.file_name(), Some(&name[..]));
            parts.push((name, field.bytes().await.unwrap().to_vec()));
        }
        parts
    }

    /// Wherever the first file ends within a piece.
    #[tokio::test]
    async fn split() {
        for (vm, name) in [(false, "rootfs"), (true, "rootfs.img")] {
            // In the middle of a piece, at its end, one byte into and before it.
            for first in [5_000, 8_000, 8_001, 15_999, 1, 39_999] {
                let mut s = setup(OnPost::Takes).await;
                let whole = file(40_000, 3);
                let mut with = args(whole.len());
                with["vm"] = vm.into();
                with["metadata_size"] = first.into();
                s.opened(with).await;
                let posted = s.sent(&whole, 8_000).await;
                assert!(posted.ended);
                let (metadata, rootfs) = whole.split_at(first);
                assert!(
                    parts(&posted).await
                        == [
                            ("metadata".to_owned(), metadata.to_vec()),
                            (name.to_owned(), rootfs.to_vec()),
                        ],
                    "{vm} {first}"
                );
                assert_eq!(header(&posted, "x-incus-aliases"), Some("alias=site"));
            }
        }
    }

    #[tokio::test]
    async fn a_short_body_leaves_nothing() {
        for metadata_size in [None, Some(1_000)] {
            let mut s = setup(OnPost::Takes).await;
            let whole = file(40_000, 1);
            let mut with = args(whole.len());
            if let Some(size) = metadata_size {
                with["metadata_size"] = size.into();
            }
            s.opened(with).await;
            s.hub.input(1, &whole[..39_999]).await;
            assert!(matches!(s.hub.next_stream().await, Frame::Data(1, _)));
            s.hub
                .send(json!({"type": "stream_close", "stream_id": 1}))
                .await;
            let posted = s.posted().await;
            assert!(!posted.ended, "Incus took it for whole");
            if metadata_size.is_some() {
                assert!(!posted.body.ends_with(b"--\r\n"));
            }
        }
    }

    /// The hub is gone without a word, one byte before the end.
    #[tokio::test]
    async fn a_lost_link_never_ends_the_body() {
        let mut s = setup(OnPost::Takes).await;
        s.opened(args(1_000)).await;
        s.hub.input(1, &file(999, 1)).await;
        assert!(matches!(s.hub.next_stream().await, Frame::Data(1, _)));
        let Setup { hub, mut posts, .. } = s;
        drop(hub.ws);
        let posted = timeout(Duration::from_secs(5), posts.recv()).await;
        assert!(!posted.expect("the transfer goes on").unwrap().ended);
    }

    #[tokio::test]
    async fn more_than_the_size_never_ends_the_body() {
        let mut s = setup(OnPost::Takes).await;
        s.opened(args(10)).await;
        s.hub.input(1, &file(11, 1)).await;
        assert_eq!(s.rest().await.1.unwrap().code, "bad_args");
        assert!(!s.posted().await.ended);
    }

    #[tokio::test]
    async fn no_room() {
        let mut s = setup(OnPost::Takes).await;
        // More than there is on any disk.
        let error = s.refused(args(1 << 60)).await;
        assert_eq!(error.code, "no_space", "{}", error.message);
        assert!(error.message.contains("the image"), "{}", error.message);
        // Twice the size must not overflow.
        let error = s.refused(args(usize::MAX)).await;
        assert_eq!(error.code, "no_space", "{}", error.message);
    }

    /// With `storage.images_volume` it is a link to another file system, where
    /// there is its own room: `/proc` has none.
    #[tokio::test]
    async fn room_is_looked_for_where_the_images_are() {
        let mut s = setup(OnPost::Takes).await;
        std::os::unix::fs::symlink("/proc", s.dir.join("images")).unwrap();
        let error = s.refused(args(10)).await;
        assert_eq!(error.code, "no_space", "{}", error.message);
    }

    #[tokio::test]
    async fn bad_arguments_never_reach_incus() {
        let mut s = setup(OnPost::Takes).await;
        for (field, value) in [
            ("size", json!(0)),
            ("metadata_size", json!(0)),
            ("metadata_size", json!(100)),
            ("metadata_size", json!(101)),
            ("alias", json!(null)),
        ] {
            let mut with = args(100);
            with[field] = value;
            let error = s.refused(with.clone()).await;
            assert_eq!(error.code, "bad_args", "{with}");
        }
    }

    /// Incus 7.0.2 reads a body that starts as a JSON object as a request of
    /// its own, such as to fetch an image from a link.
    #[tokio::test]
    async fn a_file_that_incus_would_read_as_a_request() {
        for start in ["{", " {", "\n{", "\t{", "\r{"] {
            let mut s = setup(OnPost::Takes).await;
            let body = format!("{start}\"source\": {{\"type\": \"url\"}}}}");
            s.opened(args(body.len())).await;
            s.hub.input(1, body.as_bytes()).await;
            let error = s.rest().await.1.unwrap();
            assert_eq!(error.code, "bad_args", "{start:?}: {}", error.message);
            assert!(!s.posted().await.ended, "{start:?}");
        }
    }

    #[tokio::test]
    async fn what_incus_refuses_early_is_said() {
        let mut s = setup(OnPost::Refuses).await;
        s.opened(args(1 << 20)).await;
        for piece in file(1 << 20, 1).chunks(16_000).take(16) {
            s.hub.input(1, piece).await;
        }
        let error = s.rest().await.1.unwrap();
        assert_eq!(
            (error.code.as_str(), error.message.as_str()),
            ("incus_error", "no space left on device")
        );
    }
}
