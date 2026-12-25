//! ISOs for Incus, from the hub or from a web server. Nothing is kept here:
//! what comes is passed on in a `POST` whose end stays open until all is there
//! and right. Incus takes one that breaks off for an error and leaves nothing.

use std::io;
use std::pin::Pin;
use std::time::Duration;

use futures_util::stream;
use http_body_util::{BodyExt, Limited, StreamBody};
use hyper::body::{Body, Bytes, Frame};
use hyper::{HeaderMap, Request, header};
use hyper_util::rt::TokioIo;
use protocol::RpcError;
use reqwest::{Response, StatusCode, redirect};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};
use url::Url;

use crate::exec::refusal;
use crate::files::ended;
use crate::incus::{Incus, MAX_BODY, err, parse, segment};
use crate::info::disk;
use crate::link::Ctx;
use crate::streams::{Input, Output, StreamEnd, StreamIo};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// A transfer ends if a server sends nothing, or Incus takes nothing, for this
/// long.
const STALLED: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(60)
};
/// Incus answers as soon as it has the last byte, and moves the ISO into the
/// pool after that. A bit less than the hub waits.
const REPLY_TIMEOUT: Duration = Duration::from_secs(100);
const MAX_REDIRECTS: usize = 10;
/// Time between two lines about the progress.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// Pieces and bytes on their way to Incus. A slow one slows down the sender.
const WAITING_PIECES: usize = 2;
const WAITING_BYTES: usize = 64 << 10;

/// Where the name of the format is, 5 bytes of the first volume descriptor.
const FORMAT_AT: usize = 32_769;
const FORMAT_END: usize = FORMAT_AT + 5;

type Result<T> = std::result::Result<T, RpcError>;

#[derive(Deserialize)]
struct UploadArgs {
    pool: String,
    name: String,
    size: u64,
}

#[derive(Deserialize)]
struct DownloadArgs {
    pool: String,
    name: String,
    /// Can hold a token: never in a log or an error.
    url: String,
    /// In hex.
    sha256: Option<String>,
}

/// Stream kind `iso.upload {pool, name, size}`: takes `size` bytes and answers
/// each piece as `files.write` does, then with [`operation_line`].
pub async fn upload(ctx: &Ctx, args: Value, mut io: StreamIo) -> StreamEnd {
    tokio::select! {
        biased;
        // Drops the connection to Incus, as every error does.
        () = io.output.closed() => StreamEnd::default(),
        done = receive(ctx, args, &mut io) => ended(done),
    }
}

/// Stream kind `iso.download {pool, name, url, sha256?}`: lines of
/// `{"done": n, "total": n?}`, then [`operation_line`].
pub async fn download(ctx: &Ctx, args: Value, io: StreamIo) -> StreamEnd {
    tokio::select! {
        biased;
        () = io.output.closed() => StreamEnd::default(),
        done = fetch(ctx, args, &io.output) => ended(done),
    }
}

async fn receive(ctx: &Ctx, args: Value, io: &mut StreamIo) -> Result<()> {
    let args: UploadArgs = parse(args)?;
    check_room(&ctx.incus, args.size)?;
    let mut import = Import::start(&ctx.incus, &args.pool, &args.name).await?;
    // Nobody to tell if it is closed: `upload` ends then.
    let _ = io.output.opened().await;
    let mut arrived = Arrived::new(Some(args.size), None);
    while arrived.bytes < args.size {
        let bytes = match io.input.recv().await {
            Some(Input::Data(bytes)) => bytes,
            Some(Input::Resize { .. }) => continue,
            None => return Err(err("bad_args", "the upload was cut off")),
        };
        arrived.add(&bytes)?;
        let taken = (bytes.len() as u32).to_be_bytes();
        import.send(bytes.into()).await?;
        let _ = io.output.data(&taken).await;
    }
    arrived.check()?;
    operation_line(&io.output, import.finish().await?).await;
    Ok(())
}

async fn fetch(ctx: &Ctx, args: Value, output: &Output) -> Result<()> {
    let args: DownloadArgs = parse(args)?;
    let url = Url::parse(&args.url)
        .ok()
        .filter(is_web)
        .ok_or_else(|| err("bad_args", "url: not an http or https address"))?;
    let _ = output.opened().await;
    let mut response = get(url).await?;
    let total = response.content_length();
    match total {
        Some(size) => check_room(&ctx.incus, size)?,
        None => {
            // Else the end of the connection is that of the file, and a cut
            // looks the same.
            if !is_chunked(response.headers()) && args.sha256.is_none() {
                let why = "the server doesn't say how big the file is, so a part can't be told \
                           from the whole: give its SHA-256";
                return Err(err("download_failed", why));
            }
        }
    }
    let mut import = Import::start(&ctx.incus, &args.pool, &args.name).await?;
    let mut arrived = Arrived::new(total, args.sha256);
    let mut next_line = Instant::now();
    loop {
        if next_line <= Instant::now() {
            next_line = Instant::now() + PROGRESS_EVERY;
            let mut line = json!({"done": arrived.bytes});
            if let Some(total) = total {
                line["total"] = total.into();
            }
            let _ = output.data(format!("{line}\n").as_bytes()).await;
        }
        let bytes = response.chunk().await;
        let Some(bytes) = bytes.map_err(|e| failed("the download broke off", e))? else {
            break;
        };
        arrived.add(&bytes)?;
        import.send(bytes).await?;
    }
    arrived.check()?;
    operation_line(output, import.finish().await?).await;
    Ok(())
}

/// The last line: `{"operation": "/1.0/operations/…"}`, in which Incus moves the
/// ISO into the pool.
async fn operation_line(output: &Output, operation: String) {
    let line = format!("{}\n", json!({"operation": operation}));
    let _ = output.data(line.as_bytes()).await;
}

fn is_web(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Whether the body has an end mark: `chunked` is the last coding, as hyper
/// reads it. With any other one the body lasts until the connection ends, even
/// if there is a `Content-Length`.
fn is_chunked(headers: &HeaderMap) -> bool {
    let codings = headers.get_all(header::TRANSFER_ENCODING);
    let last = codings.iter().next_back().and_then(|c| c.to_str().ok());
    last.and_then(|codings| codings.rsplit(',').next())
        .is_some_and(|coding| coding.trim().eq_ignore_ascii_case("chunked"))
}

/// The answer for `url`, once its head is there. Addresses of the LAN are
/// fine: whoever may add an ISO may do more on this host.
async fn get(url: Url) -> Result<Response> {
    let redirects = redirect::Policy::custom(|attempt| {
        if is_web(attempt.url()) {
            redirect::Policy::limited(MAX_REDIRECTS).redirect(attempt)
        } else {
            attempt.error("it leads to something other than http or https")
        }
    });
    let client = reqwest::Client::builder()
        .user_agent(concat!("incus-ui/", env!("CARGO_PKG_VERSION")))
        .redirect(redirects)
        // It would give the URL to where a redirect leads.
        .referer(false)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(STALLED)
        .build()
        .map_err(|e| failed("the download can't start", e))?;
    let response = client.get(url).send().await;
    let response = response.map_err(|e| failed("can't reach the server", e))?;
    match response.status() {
        StatusCode::OK => Ok(response),
        status => {
            let why = format!("the server answered {status}");
            Err(err("download_failed", why))
        }
    }
}

/// Without the URL.
fn failed(what: &str, e: reqwest::Error) -> RpcError {
    let cause = if e.is_timeout() && !e.is_connect() {
        format!("nothing came for {} s", STALLED.as_secs())
    } else {
        format!("{:#}", anyhow::Error::new(e.without_url()))
    };
    err("download_failed", format!("{what}: {cause}"))
}

/// Incus writes the file into its own folder first. It has to fit there.
fn check_room(incus: &Incus, size: u64) -> Result<()> {
    let folder = incus.socket().parent();
    // Not known: Incus will say it.
    let Some(Ok((total, used))) = folder.map(disk) else {
        return Ok(());
    };
    let free = total.saturating_sub(used);
    if size <= free {
        return Ok(());
    }
    let mib = |bytes: u64| bytes >> 20;
    let why = format!(
        "the host has only {} MiB free where Incus takes in the ISO, which has {} MiB",
        mib(free),
        mib(size)
    );
    Err(err("no_space", why))
}

/// Whether a file that starts so is an ISO: ISO 9660, or UDF as Microsoft's.
/// False until byte 32,774.
fn is_iso(start: &[u8]) -> bool {
    let format = start.get(FORMAT_AT..FORMAT_END);
    format.is_some_and(|f| f == b"CD001" || f == b"BEA01")
}

fn not_iso() -> RpcError {
    err("not_iso", "this isn't an ISO")
}

/// What has come of a file, and what it has to be.
struct Arrived {
    bytes: u64,
    size: Option<u64>,
    /// The first [`FORMAT_END`] bytes.
    start: Vec<u8>,
    sum: Option<(Sha256, String)>,
}

impl Arrived {
    fn new(size: Option<u64>, sha256: Option<String>) -> Arrived {
        Arrived {
            bytes: 0,
            size,
            start: Vec::new(),
            sum: sha256.map(|sum| (Sha256::new(), sum.to_ascii_lowercase())),
        }
    }

    /// An error as soon as it can't be right any more.
    fn add(&mut self, bytes: &[u8]) -> Result<()> {
        self.bytes += bytes.len() as u64;
        if self.size.is_some_and(|size| self.bytes > size) {
            return Err(err("bad_args", "more bytes than the size"));
        }
        let missing = FORMAT_END - self.start.len();
        if missing > 0 {
            self.start.extend(bytes.iter().take(missing));
            if self.start.len() == FORMAT_END && !is_iso(&self.start) {
                return Err(not_iso());
            }
        }
        if let Some((sum, _)) = &mut self.sum {
            sum.update(bytes);
        }
        Ok(())
    }

    /// Whether this is all of it, and right.
    fn check(self) -> Result<()> {
        if let Some(size) = self.size
            && self.bytes != size
        {
            let why = format!("only {} of {size} bytes came", self.bytes);
            return Err(err("download_failed", why));
        }
        if !is_iso(&self.start) {
            return Err(not_iso());
        }
        if let Some((sum, want)) = self.sum {
            let is = format!("{:x}", sum.finalize());
            if is != want {
                let why = format!("the SHA-256 is {is}, not {want}");
                return Err(err("wrong_sum", why));
            }
        }
        Ok(())
    }
}

enum Part {
    Bytes(Bytes),
    /// All is there and right.
    End,
}

/// The body of an [`Import`]. It ends only with [`Part::End`]: a sender that is
/// gone before is an error, which cuts the connection.
fn body(parts: mpsc::Receiver<Part>) -> impl Body<Data = Bytes, Error = io::Error> + Send {
    StreamBody::new(stream::unfold(Some(parts), |parts| async {
        let mut parts = parts?;
        match parts.recv().await {
            Some(Part::Bytes(bytes)) => Some((Ok(Frame::data(bytes)), Some(parts))),
            Some(Part::End) => None,
            None => Some((Err(io::Error::other("cut off")), None)),
        }
    }))
}

/// An ISO on its way into Incus, over a connection of its own. Dropping it
/// before [`Import::finish`] makes Incus throw away what it has.
struct Import {
    parts: mpsc::Sender<Part>,
    /// The operation. It comes early only if Incus refuses.
    reply: Pin<Box<dyn Future<Output = Result<String>> + Send>>,
    /// Closed with this.
    _connection: JoinSet<()>,
}

impl Import {
    async fn start(incus: &Incus, pool: &str, name: &str) -> Result<Import> {
        let unavailable = |e: anyhow::Error| err("incus_unavailable", format!("{e:#}"));
        let (parts, waiting) = mpsc::channel(WAITING_PIECES);
        let path = format!("/1.0/storage-pools/{}/volumes/custom", segment(pool));
        let request = Request::post(path)
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header("X-Incus-type", "iso")
            .header("X-Incus-name", name)
            .body(body(waiting))
            .map_err(|e| err("bad_args", e.to_string()))?;
        let connect = async {
            let stream = UnixStream::connect(incus.socket()).await?;
            let builder = hyper::client::conn::http1::Builder::new()
                .max_buf_size(WAITING_BYTES)
                .handshake(TokioIo::new(stream));
            anyhow::Ok(builder.await?)
        };
        let (mut sender, connection) = connect.await.map_err(unavailable)?;
        let mut task = JoinSet::new();
        task.spawn(async move {
            // The reply tells of a failure.
            let _ = connection.await;
        });
        let sent = sender.send_request(request);
        let reply = async move {
            let _sender = sender;
            let reply = sent.await.map_err(|e| unavailable(e.into()))?;
            let status = reply.status().as_u16();
            let body = Limited::new(reply.into_body(), MAX_BODY).collect().await;
            let body = body.map(|b| b.to_bytes()).unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            if status >= 400 {
                return Err(refusal(status, &body));
            }
            let operation = body["operation"].as_str().map(str::to_owned);
            operation.ok_or_else(|| err("incus_error", "Incus gave an unusable reply"))
        };
        Ok(Import {
            parts,
            reply: Box::pin(reply),
            _connection: task,
        })
    }

    /// Pass on a piece, once there is room for it. After an error there is no
    /// use for this any more.
    async fn send(&mut self, bytes: Bytes) -> Result<()> {
        tokio::select! {
            biased;
            reply = &mut self.reply => Err(early(reply)),
            sent = timeout(STALLED, self.parts.send(Part::Bytes(bytes))) => match sent {
                Ok(Ok(())) => Ok(()),
                // The connection is gone.
                Ok(Err(_)) => Err(early((&mut self.reply).await)),
                Err(_) => {
                    let why = format!("Incus took nothing for {} s", STALLED.as_secs());
                    Err(err("incus_unavailable", why))
                }
            }
        }
    }

    /// All is there and right: end the body. Gives the operation that Incus
    /// has started.
    async fn finish(self) -> Result<String> {
        // Fails if the connection is gone, which the reply tells.
        let end = async {
            let _ = self.parts.send(Part::End).await;
            self.reply.await
        };
        let late = |_| {
            err(
                "incus_unavailable",
                "Incus didn't answer after the last byte",
            )
        };
        timeout(REPLY_TIMEOUT, end).await.map_err(late)?
    }
}

/// Why Incus answered before it had all.
fn early(reply: Result<String>) -> RpcError {
    let why = "Incus didn't wait for the end of the ISO";
    reply.err().unwrap_or_else(|| err("incus_error", why))
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn an_iso_says_so_in_its_first_descriptor() {
        for (format, is) in [(b"CD001", true), (b"BEA01", true), (b"CD002", false)] {
            let mut start = vec![0; FORMAT_AT];
            start.extend(format);
            assert_eq!(is_iso(&start), is);
            start.push(0);
            assert_eq!(is_iso(&start), is);
            start.truncate(FORMAT_END - 1);
            assert!(!is_iso(&start));
        }
    }

    /// Before its answer, and in the middle of the file.
    #[tokio::test]
    async fn a_server_that_goes_quiet_is_given_up() {
        for said in ["", "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhalf"] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                stream.read_u8().await.unwrap();
                stream.write_all(said.as_bytes()).await.unwrap();
                std::future::pending::<()>().await
            });
            let quiet = async {
                let mut response = get(url.parse().unwrap()).await?;
                while let Some(_bytes) = response.chunk().await.map_err(|e| failed("cut", e))? {}
                Ok::<_, RpcError>(())
            };
            let quiet = timeout(Duration::from_secs(5), quiet).await;
            let error = quiet.expect("it still waits").unwrap_err();
            assert!(error.message.contains("nothing came"), "{}", error.message);
        }
    }
}
