//! `iso.upload` and `iso.download` over the link, with a socket that acts as
//! Incus: it tells a body that was ended from one that was only cut off.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use protocol::{AgentMsg, HubMsg, RpcError};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::time::timeout;

mod common;
use common::{Frame, HubEnd, Log, ctx, fixture_root, start_session, temp_dir};

const OPERATION: &str = "/1.0/operations/0a-1b";
const TOKEN: &str = "s3cret-t0ken";

/// What came with one `POST`.
#[derive(Debug, Default)]
struct Posted {
    /// The request line and the headers, in lower case.
    head: String,
    body: Vec<u8>,
    /// Whether the body came to its proper end.
    ended: bool,
}

/// What the socket does with a `POST`.
#[derive(Clone, Copy)]
enum Incus {
    Takes,
    /// Answers an error before it has the body, as when its disk is full.
    Refuses,
    /// Reads no body.
    Hangs,
}

struct Setup {
    hub: HubEnd,
    posts: mpsc::UnboundedReceiver<Posted>,
}

async fn setup(incus: Incus) -> Setup {
    let socket = temp_dir("iso").join("unix.socket");
    let listener = UnixListener::bind(&socket).unwrap();
    let (tx, posts) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(post(stream, incus, tx.clone()));
        }
    });
    Setup {
        hub: start_session(ctx(&socket, &fixture_root())).await,
        posts,
    }
}

async fn post(stream: UnixStream, incus: Incus, tx: mpsc::UnboundedSender<Posted>) {
    let mut stream = BufReader::new(stream);
    let mut posted = Posted::default();
    while !posted.head.ends_with("\r\n\r\n") {
        if stream.read_line(&mut posted.head).await.unwrap() == 0 {
            return;
        }
    }
    posted.head = posted.head.to_lowercase();
    // The link asks for the version by itself.
    if posted.head.starts_with("get ") {
        return;
    }
    match incus {
        Incus::Takes => {}
        Incus::Refuses => {
            let body = json!({"type": "error", "error": "no space left on device"});
            answer(&mut stream, "500 Internal Server Error", &body).await;
            let _ = stream.get_mut().shutdown().await;
            let _ = stream.read_to_end(&mut Vec::new()).await;
            return;
        }
        Incus::Hangs => std::future::pending().await,
    }
    loop {
        let mut size = String::new();
        if stream.read_line(&mut size).await.unwrap_or(0) == 0 {
            break;
        }
        let size = usize::from_str_radix(size.trim(), 16).unwrap();
        let mut chunk = vec![0; size + 2];
        if stream.read_exact(&mut chunk).await.is_err() {
            break;
        }
        if size == 0 {
            posted.ended = true;
            break;
        }
        posted.body.extend(&chunk[..size]);
    }
    if posted.ended {
        let body = json!({"type": "async", "operation": OPERATION, "metadata": {}});
        answer(&mut stream, "202 Accepted", &body).await;
    }
    let _ = tx.send(posted);
}

async fn answer(stream: &mut BufReader<UnixStream>, status: &str, body: &Value) {
    let body = body.to_string();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all((head + &body).as_bytes()).await.unwrap();
}

impl Setup {
    async fn open(&mut self, kind: &str, args: Value) {
        let open = json!({"type": "stream_open", "stream_id": 1, "kind": kind, "args": args});
        self.hub.send(open).await;
    }

    /// Open a stream that must start.
    async fn opened(&mut self, kind: &str, args: Value) {
        self.open(kind, args).await;
        let opened = AgentMsg::StreamOpened { stream_id: 1 };
        assert_eq!(self.hub.next_stream().await, Frame::Msg(opened));
    }

    async fn upload(&mut self, size: usize) {
        let args = json!({"pool": "my pool", "name": "debian-13", "size": size});
        self.opened("iso.upload", args).await;
    }

    async fn download(&mut self, url: &str, sha256: Option<&str>) {
        let mut args = json!({"pool": "default", "name": "win", "url": url});
        if let Some(sum) = sha256 {
            args["sha256"] = sum.into();
        }
        self.opened("iso.download", args).await;
    }

    /// The rest of the stream, and how it ended.
    async fn rest(&mut self) -> (Vec<u8>, Option<RpcError>) {
        let mut all = Vec::new();
        loop {
            match self.hub.next_stream().await {
                Frame::Data(stream_id, bytes) => {
                    all.extend_from_slice(&bytes);
                    let bytes = bytes.len() as u32;
                    let ack = HubMsg::StreamAck { stream_id, bytes };
                    self.hub.send(serde_json::to_value(ack).unwrap()).await;
                }
                Frame::Msg(AgentMsg::StreamClose { error, .. }) => return (all, error),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    /// [`Setup::rest`] of a download: its lines.
    async fn lines(&mut self) -> (Vec<Value>, Option<RpcError>) {
        let (said, error) = self.rest().await;
        let said = String::from_utf8(said).unwrap();
        let lines = said.lines().map(|l| serde_json::from_str(l).unwrap());
        (lines.collect(), error)
    }

    /// The text of the error the stream ends with.
    async fn error(&mut self) -> RpcError {
        self.rest().await.1.expect("it ended well")
    }

    async fn posted(&mut self) -> Posted {
        timeout(Duration::from_secs(5), self.posts.recv())
            .await
            .expect("Incus got nothing")
            .unwrap()
    }

    /// Whatever came, it wasn't ended.
    async fn left_open(&mut self) {
        assert!(!self.posted().await.ended, "Incus took it for whole");
    }
}

/// `len` bytes that are an ISO.
fn iso(len: usize) -> Vec<u8> {
    let mut all: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    all[32_769..32_774].copy_from_slice(b"CD001");
    all
}

fn sum(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// A part of a web server's answer, and how long it waits before that.
type Part = (Duration, Vec<u8>);

fn now(bytes: impl Into<Vec<u8>>) -> Part {
    (Duration::ZERO, bytes.into())
}

fn ok(len: usize) -> Part {
    now(format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n"))
}

fn redirect(to: &str) -> Vec<Part> {
    let head = "HTTP/1.1 302 Found\r\nContent-Length: 0\r\nLocation: ";
    vec![now(format!("{head}{to}\r\n\r\n"))]
}

/// A web server: each connection gets the answer for its request's head, then
/// its end. Gives the server's base URL.
async fn web(answers: impl Fn(&str) -> Vec<Part> + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let answers = Arc::new(answers);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let answers = answers.clone();
            tokio::spawn(async move {
                let head = head(&mut stream).await;
                for (wait, part) in answers(&head) {
                    tokio::time::sleep(wait).await;
                    if stream.write_all(&part).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    base
}

async fn head(stream: &mut TcpStream) -> String {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap() as char);
    }
    head
}

#[tokio::test]
async fn an_upload_arrives_whole() {
    let mut s = setup(Incus::Takes).await;
    let file = iso(300_000);
    s.upload(file.len()).await;
    let mut answers = Vec::new();
    for piece in file.chunks(16_000) {
        s.hub.input(1, piece).await;
        answers.extend((piece.len() as u32).to_be_bytes());
    }
    let (said, error) = s.rest().await;
    assert_eq!(error, None);
    // The answers of `files.write`, then the operation.
    assert_eq!(said[..answers.len()], answers);
    let last = format!("{}\n", json!({"operation": OPERATION}));
    assert_eq!(String::from_utf8_lossy(&said[answers.len()..]), last);

    let posted = s.posted().await;
    assert!(posted.ended && posted.body == file);
    let mut lines = posted.head.lines();
    assert_eq!(
        lines.next().unwrap(),
        "post /1.0/storage-pools/my%20pool/volumes/custom http/1.1"
    );
    let headers: Vec<_> = lines.collect();
    for want in [
        "content-type: application/octet-stream",
        "x-incus-type: iso",
        "x-incus-name: debian-13",
        "transfer-encoding: chunked",
    ] {
        assert!(headers.contains(&want), "{want} is not in {headers:?}");
    }
}

#[tokio::test]
async fn a_cut_upload_never_ends_the_body() {
    let mut s = setup(Incus::Takes).await;
    let file = iso(100_000);
    s.upload(file.len()).await;
    s.hub.input(1, &file[..90_000]).await;
    assert!(matches!(s.hub.next_stream().await, Frame::Data(1, _)));
    s.hub
        .send(json!({"type": "stream_close", "stream_id": 1}))
        .await;
    s.left_open().await;
}

#[tokio::test]
async fn an_upload_must_be_an_iso_of_that_size() {
    let mut s = setup(Incus::Takes).await;
    let page = vec![b'x'; 50_000];
    s.upload(page.len()).await;
    s.hub.input(1, &page).await;
    let error = s.error().await;
    assert_eq!((error.code.as_str(), error.message.as_str()), NOT_ISO);
    s.left_open().await;

    let mut s = setup(Incus::Takes).await;
    s.upload(40_000).await;
    s.hub.input(1, &iso(40_001)).await;
    assert_eq!(s.error().await.code, "bad_args");
    s.left_open().await;

    // More than there is on any disk.
    let args = json!({"pool": "default", "name": "x", "size": 1u64 << 60});
    let mut s = setup(Incus::Takes).await;
    s.open("iso.upload", args).await;
    let error = s.error().await;
    assert_eq!(error.code, "no_space", "{}", error.message);
}

const NOT_ISO: (&str, &str) = ("not_iso", "this isn't an ISO");

#[tokio::test]
async fn a_download_reports_progress() {
    let file = iso(200_000);
    let whole = file.clone();
    let base = web(move |_| {
        vec![
            ok(whole.len()),
            now(&whole[..50_000]),
            // A second and more after the first line: one more.
            (Duration::from_millis(1100), whole[50_000..60_000].to_vec()),
            (Duration::from_millis(100), whole[60_000..].to_vec()),
        ]
    })
    .await;
    let mut s = setup(Incus::Takes).await;
    s.download(&base, Some(&sum(&file).to_uppercase())).await;
    let (lines, error) = s.lines().await;
    assert_eq!(error, None);
    assert_eq!(lines[0], json!({"done": 0, "total": 200_000}));
    assert_eq!(lines[1], json!({"done": 60_000, "total": 200_000}));
    assert_eq!(lines[2..], [json!({"operation": OPERATION})]);
    let posted = s.posted().await;
    assert!(posted.ended && posted.body == file);
    assert!(posted.head.contains("x-incus-name: win\r\n"));
}

#[tokio::test]
async fn a_wrong_sum_never_ends_the_body() {
    let file = iso(100_000);
    let real = sum(&file);
    let base = web(move |_| vec![ok(file.len()), now(&file[..])]).await;
    let mut s = setup(Incus::Takes).await;
    let wrong = "ab".repeat(32);
    s.download(&base, Some(&wrong)).await;
    let error = s.error().await;
    assert_eq!(error.message, format!("the SHA-256 is {real}, not {wrong}"));
    s.left_open().await;
}

/// An expired link often gives a page with status 200.
#[tokio::test]
async fn a_web_page_is_no_iso() {
    for len in [200, 60_000] {
        let base = web(move |_| vec![ok(len), now(vec![b'<'; len])]).await;
        let mut s = setup(Incus::Takes).await;
        s.download(&base, None).await;
        let error = s.error().await;
        assert_eq!((error.code.as_str(), error.message.as_str()), NOT_ISO);
        s.left_open().await;
    }
}

#[tokio::test]
async fn a_cut_download() {
    let file = iso(100_000);
    let part = file[..60_000].to_vec();
    let base = web(move |_| vec![ok(100_000), now(&part[..])]).await;
    let mut s = setup(Incus::Takes).await;
    s.download(&base, None).await;
    let error = s.error().await;
    assert_eq!(error.code, "download_failed");
    s.left_open().await;

    // Without a size its end could be a cut.
    let whole = file.clone();
    let base = web(move |_| vec![now("HTTP/1.0 200 OK\r\n\r\n"), now(&whole[..])]).await;
    let mut s = setup(Incus::Takes).await;
    s.download(&base, None).await;
    let error = s.error().await;
    assert!(error.message.contains("SHA-256"), "{}", error.message);
    // Nor does a coding that isn't chunked at last have an end, whatever the
    // length says.
    for headers in [
        "Transfer-Encoding: identity",
        "Transfer-Encoding: identity\r\nContent-Length: 100000",
        "Transfer-Encoding: chunked, identity",
        "Transfer-Encoding: chunked\r\nTransfer-Encoding: identity",
    ] {
        let part = file[..60_000].to_vec();
        let head = format!("HTTP/1.1 200 OK\r\n{headers}\r\n\r\n");
        let cut = web(move |_| vec![now(&head[..]), now(&part[..])]).await;
        let mut s = setup(Incus::Takes).await;
        s.download(&cut, None).await;
        let error = s.error().await;
        assert_eq!(error.code, "download_failed", "{headers}");
        assert!(error.message.contains("SHA-256"), "{}", error.message);
        assert!(s.posts.try_recv().is_err(), "{headers} got to Incus");
    }
    // The sum tells.
    let mut s = setup(Incus::Takes).await;
    s.download(&base, Some(&sum(&file))).await;
    let (lines, error) = s.lines().await;
    assert_eq!(error, None);
    assert_eq!(lines[0], json!({"done": 0}));
    assert!(s.posted().await.ended);
}

/// Chunks have an end of their own.
#[tokio::test]
async fn a_chunked_download() {
    let file = iso(100_000);
    let whole = file.clone();
    let base = web(move |head| {
        let mut parts = vec![
            now("HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n"),
            now(format!("{:x}\r\n", whole.len())),
            now(&whole[..]),
            now("\r\n"),
        ];
        if head.starts_with("GET /whole") {
            parts.push(now("0\r\n\r\n"));
        }
        parts
    })
    .await;
    let mut s = setup(Incus::Takes).await;
    s.download(&format!("{base}/whole"), None).await;
    assert_eq!(s.rest().await.1, None);
    let posted = s.posted().await;
    assert!(posted.ended && posted.body == file);

    let mut s = setup(Incus::Takes).await;
    s.download(&format!("{base}/cut"), None).await;
    assert_eq!(s.error().await.code, "download_failed");
    s.left_open().await;
}

#[tokio::test]
async fn a_download_ends_with_its_stream() {
    let start = iso(50_000);
    let base = web(move |_| {
        let rest = (Duration::from_secs(60), vec![0]);
        vec![ok(100_000), now(&start[..]), rest]
    })
    .await;
    let mut s = setup(Incus::Takes).await;
    s.download(&base, None).await;
    assert!(matches!(s.hub.next_stream().await, Frame::Data(1, _)));
    s.hub
        .send(json!({"type": "stream_close", "stream_id": 1}))
        .await;
    s.left_open().await;
}

/// The hub is gone without a word, one byte before the end.
#[tokio::test]
async fn a_lost_link_never_ends_the_body() {
    let file = iso(100_000);
    let most = file[..file.len() - 1].to_vec();
    let part = most.clone();
    let base = web(move |_| {
        let last = (Duration::from_secs(60), vec![0]);
        vec![ok(100_000), now(&part[..]), last]
    })
    .await;
    for kind in ["upload", "download"] {
        let mut s = setup(Incus::Takes).await;
        match kind {
            "upload" => {
                s.upload(file.len()).await;
                s.hub.input(1, &most).await;
            }
            _ => s.download(&base, None).await,
        }
        // The transfer runs.
        assert!(matches!(s.hub.next_stream().await, Frame::Data(1, _)));
        let Setup { hub, mut posts } = s;
        drop(hub.ws);
        let posted = timeout(Duration::from_secs(5), posts.recv()).await;
        let posted = posted.expect("the transfer goes on").unwrap();
        assert!(!posted.ended, "{kind}: Incus took it for whole");
    }
}

#[tokio::test]
async fn a_redirect_to_file_is_refused() {
    let file = iso(40_000);
    let whole = file.clone();
    let base = web(move |head| {
        let path = head.split(' ').nth(1).unwrap();
        // The token would be in it.
        assert!(!head.to_lowercase().contains("referer"), "{head}");
        match path.split(['?', '/']).nth(1).unwrap() {
            "good" => redirect("/whole"),
            "whole" => vec![ok(whole.len()), now(&whole[..])],
            "file" => redirect("file:///etc/passwd"),
            "ftp" => redirect("ftp://192.0.2.1/x.iso"),
            "loop" => redirect("/loop"),
            other => panic!("{other}"),
        }
    })
    .await;
    for path in ["file", "ftp", "loop"] {
        let mut s = setup(Incus::Takes).await;
        s.download(&format!("{base}/{path}?t={TOKEN}"), None).await;
        let error = s.error().await;
        assert_eq!(error.code, "download_failed", "{path}");
        assert!(!error.message.contains(TOKEN), "{}", error.message);
        assert!(s.posts.try_recv().is_err(), "{path} got to Incus");
    }
    let mut s = setup(Incus::Takes).await;
    s.download(&format!("{base}/good?t={TOKEN}"), None).await;
    assert_eq!(s.rest().await.1, None);
    assert!(s.posted().await.body == file);

    for url in ["file:///etc/passwd", "ftp://192.0.2.1/x.iso", "/x.iso"] {
        let mut s = setup(Incus::Takes).await;
        let args = json!({"pool": "default", "name": "win", "url": url});
        s.open("iso.download", args).await;
        assert_eq!(s.error().await.code, "bad_args", "{url}");
    }
}

#[tokio::test]
async fn a_failure_never_shows_the_url() {
    let log = Log::start();
    // Nobody listens there any more.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nobody = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let refuses = web(|_| vec![now("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")]).await;
    let nonsense = web(|_| vec![now("nonsense\r\n\r\n")]).await;
    for (base, part) in [
        (nobody, "refused"),
        (refuses, "403 Forbidden"),
        (nonsense, "invalid"),
    ] {
        let mut s = setup(Incus::Takes).await;
        let url = format!("{base}/{TOKEN}.iso?t={TOKEN}");
        s.download(&url, None).await;
        let error = s.error().await;
        assert_eq!(error.code, "download_failed");
        assert!(error.message.contains(part), "{}", error.message);
        assert!(!error.message.contains(TOKEN), "{}", error.message);
    }
    assert!(!log.text().contains(TOKEN), "{}", log.text());
}

#[tokio::test]
async fn incus_refuses() {
    let file = iso(3 << 20);
    let mut s = setup(Incus::Refuses).await;
    s.upload(file.len()).await;
    s.hub.input(1, &file[..100_000]).await;
    let error = s.error().await;
    assert_eq!(error.code, "incus_error");
    assert_eq!(error.message, "no space left on device");

    let base = web(move |_| vec![ok(file.len()), now(&file[..])]).await;
    let mut s = setup(Incus::Refuses).await;
    s.download(&base, None).await;
    assert_eq!(s.error().await.message, "no space left on device");
}

#[tokio::test]
async fn without_incus() {
    let mut hub = start_session(ctx(Path::new("/nonexistent/socket"), &fixture_root())).await;
    let args = json!({"pool": "default", "name": "x", "size": 40_000});
    let open = json!({"type": "stream_open", "stream_id": 1, "kind": "iso.upload", "args": args});
    hub.send(open).await;
    match hub.next_stream().await {
        Frame::Msg(AgentMsg::StreamClose { error: Some(e), .. }) => {
            assert_eq!(e.code, "incus_unavailable");
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// What Incus doesn't take stays with the server, not in the agent.
#[tokio::test]
async fn a_slow_incus_slows_the_download() {
    const PIECE: usize = 1 << 20;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let sent = Arc::new(AtomicUsize::new(0));
    let count = sent.clone();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        head(&mut stream).await;
        stream.write_all(&ok(200 * PIECE).1).await.unwrap();
        for _ in 0..200 {
            if stream.write_all(&iso(PIECE)).await.is_err() {
                return;
            }
            count.fetch_add(PIECE, Ordering::Relaxed);
        }
    });
    let mut s = setup(Incus::Hangs).await;
    s.download(&base, None).await;
    let mut before = usize::MAX;
    let stuck = loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        match sent.load(Ordering::Relaxed) {
            now if now == before && now > 0 => break now,
            now => before = now,
        }
    };
    // Most of that is in the buffers of the two sockets.
    assert!(stuck < 40 * PIECE, "{stuck} bytes are on the way");
}
