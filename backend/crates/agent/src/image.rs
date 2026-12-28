//! The files of an image that Incus keeps, passed on as Incus sends them:
//! nothing is kept here. An image is one file, or two (its metadata, and its
//! root file system or VM disk), which Incus sends in one
//! `multipart/form-data` reply.
//!
//! Incus 7.0.2 closes that reply's writer also when a file broke off, and
//! appends the error. So a part counts as whole only if what had to come after
//! it did.

use std::pin::Pin;
use std::task::Poll;

use futures_util::stream;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::{Body, Bytes, Incoming};
use hyper::{HeaderMap, Request, header};
use hyper_util::rt::TokioIo;
use multer::{Field, Multipart};
use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::task::JoinSet;

use crate::exec::refusal;
use crate::files::ended;
use crate::incus::{Incus, MAX_BODY, err, parse, segment};
use crate::link::Ctx;
use crate::streams::{Output, StreamEnd, StreamIo};

/// What is read from Incus at a time.
const BUFFER: usize = 64 << 10;
/// The parts of an image: `image` is its only file, the others are of two.
const PARTS: [&str; 4] = ["image", "metadata", "rootfs", "rootfs.img"];

type Result<T> = std::result::Result<T, RpcError>;

#[derive(Deserialize)]
struct Args {
    /// Left out, `default`.
    project: Option<String>,
    fingerprint: String,
    /// Left out: which parts there are.
    part: Option<String>,
}

/// Stream kind `image.download {project?, fingerprint, part?}`: without `part`
/// one line `{"parts": [{"part": …, "file": …}, …]}`, with it that part's
/// bytes. The stream ends without an error only if they are all there.
pub async fn download(ctx: &Ctx, args: Value, io: StreamIo) -> StreamEnd {
    tokio::select! {
        biased;
        // Drops the connection to Incus.
        () = io.output.closed() => StreamEnd::default(),
        done = send(&ctx.incus, args, &io.output) => ended(done),
    }
}

async fn send(incus: &Incus, args: Value, output: &Output) -> Result<()> {
    let args: Args = parse(args)?;
    let print = &args.fingerprint;
    if !(12..=64).contains(&print.len()) || !print.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(err("bad_args", "fingerprint: 12 to 64 hex digits"));
    }
    if args.part.as_deref().is_some_and(|p| !PARTS.contains(&p)) {
        return Err(err("bad_args", "part: not one of an image's"));
    }
    let export = Export::get(incus, args.project.as_deref(), print).await?;
    let content_type = export.headers.get(header::CONTENT_TYPE);
    let content_type = content_type.and_then(|t| t.to_str().ok()).unwrap_or("");
    match multer::parse_boundary(content_type) {
        Ok(boundary) => two(export, &boundary, args.part.as_deref(), output).await,
        Err(_) => one(export, print, args.part.as_deref(), output).await,
    }
}

/// An image of one file.
async fn one(
    mut export: Export,
    fingerprint: &str,
    part: Option<&str>,
    output: &Output,
) -> Result<()> {
    // Without it, a cut could look like the end.
    let length = export.headers.get(header::CONTENT_LENGTH);
    let length: u64 = length
        .and_then(|l| l.to_str().ok()?.parse().ok())
        .ok_or_else(|| err("incus_error", "Incus didn't say how big the file is"))?;
    let name = export.headers.get(header::CONTENT_DISPOSITION);
    let name = name
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').find_map(|p| p.strip_prefix("filename=")))
        .map(|name| name.trim_matches('"'))
        .unwrap_or(fingerprint);
    match part {
        None => return list(output, &[("image", name)]).await,
        Some("image") => {}
        Some(part) => return Err(absent(part)),
    }
    let _ = output.opened().await;
    let mut came = 0;
    while let Some(frame) = export.body.frame().await {
        if let Ok(bytes) = frame.map_err(cut)?.into_data() {
            came += bytes.len() as u64;
            let _ = output.data(&bytes).await;
        }
    }
    if came != length {
        return Err(cut(format!("only {came} of {length} bytes came")));
    }
    Ok(())
}

/// An image of two files, in the reply whose parts `boundary` divides.
async fn two(export: Export, boundary: &str, part: Option<&str>, output: &Output) -> Result<()> {
    let Export {
        mut body,
        _connection,
        ..
    } = export;
    let closing = format!("\r\n--{boundary}--\r\n");
    // The last bytes of the reply.
    let mut end = Vec::new();
    let mut gave = false;
    let pieces = stream::poll_fn(|cx| {
        // The parser takes all that is ready into memory: one piece at a time.
        if std::mem::take(&mut gave) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        loop {
            let frame = std::task::ready!(Pin::new(&mut body).poll_frame(cx));
            return Poll::Ready(match frame {
                Some(Ok(frame)) => {
                    // Else it is the trailers.
                    let Ok(bytes) = frame.into_data() else {
                        continue;
                    };
                    keep_end(&mut end, &bytes, closing.len());
                    gave = true;
                    Some(Ok(bytes))
                }
                Some(Err(e)) => Some(Err(e)),
                None => None,
            });
        }
    });
    let mut reply = Multipart::new(pieces, boundary);

    let metadata = next(&mut reply).await?.ok_or_else(unusable)?;
    let (first, name) = described(&metadata)?;
    if first != "metadata" {
        return Err(unusable());
    }
    let want_rootfs = match part {
        None => false,
        Some("metadata") => {
            let _ = output.opened().await;
            copy(metadata, output).await?;
            // Incus goes on to the second file only once it has sent all of
            // this one.
            next(&mut reply).await?.ok_or_else(broke_off)?;
            return Ok(());
        }
        Some(_) => true,
    };
    // Its data is skipped.
    drop(metadata);
    let rootfs = next(&mut reply).await?.ok_or_else(broke_off)?;
    let (second, second_name) = described(&rootfs)?;
    if second != "rootfs" && second != "rootfs.img" {
        return Err(unusable());
    }
    if !want_rootfs {
        return list(output, &[("metadata", &name), (&second, &second_name)]).await;
    }
    if let Some(part) = part
        && part != second
    {
        return Err(absent(part));
    }
    let _ = output.opened().await;
    copy(rootfs, output).await?;
    if next(&mut reply).await?.is_some() {
        return Err(unusable());
    }
    drop(reply);
    // The reply ends here, and with the delimiter: what Incus adds when the
    // file broke off comes after it.
    while let Some(frame) = body.frame().await {
        if let Ok(bytes) = frame.map_err(cut)?.into_data() {
            keep_end(&mut end, &bytes, closing.len());
        }
    }
    if end != closing.as_bytes() {
        return Err(broke_off());
    }
    Ok(())
}

/// Keep the last `len` bytes of `end` and `bytes`.
fn keep_end(end: &mut Vec<u8>, bytes: &[u8], len: usize) {
    end.extend_from_slice(&bytes[bytes.len().saturating_sub(len)..]);
    end.drain(..end.len().saturating_sub(len));
}

async fn next<'r>(reply: &mut Multipart<'r>) -> Result<Option<Field<'r>>> {
    reply.next_field().await.map_err(cut)
}

/// A part's name and file name.
fn described(field: &Field<'_>) -> Result<(String, String)> {
    match (field.name(), field.file_name()) {
        (Some(part), Some(file)) => Ok((part.to_owned(), file.to_owned())),
        _ => Err(unusable()),
    }
}

/// All of a part. An error if the delimiter after it doesn't come.
async fn copy(mut field: Field<'_>, output: &Output) -> Result<()> {
    while let Some(bytes) = field.chunk().await.map_err(cut)? {
        let _ = output.data(&bytes).await;
    }
    Ok(())
}

/// The line that says which parts there are, and what their files are called.
async fn list(output: &Output, parts: &[(&str, &str)]) -> Result<()> {
    let parts: Vec<Value> = parts
        .iter()
        .map(|(part, file)| json!({"part": part, "file": file}))
        .collect();
    let _ = output.opened().await;
    let line = format!("{}\n", json!({"parts": parts}));
    let _ = output.data(line.as_bytes()).await;
    Ok(())
}

fn absent(part: &str) -> RpcError {
    err("not_found", format!("the image has no part '{part}'"))
}

fn unusable() -> RpcError {
    err("incus_error", "Incus gave an unusable reply")
}

fn cut(why: impl std::fmt::Display) -> RpcError {
    err("incus_error", format!("Incus's reply broke off: {why}"))
}

fn broke_off() -> RpcError {
    cut("it could not send the whole file")
}

/// Incus's reply to an export, once its head is there.
struct Export {
    headers: HeaderMap,
    body: Incoming,
    /// Closed with this.
    _connection: JoinSet<()>,
}

impl Export {
    async fn get(incus: &Incus, project: Option<&str>, fingerprint: &str) -> Result<Export> {
        let unavailable = |e: anyhow::Error| err("incus_unavailable", format!("{e:#}"));
        let mut path = format!("/1.0/images/{fingerprint}/export");
        if let Some(project) = project {
            path = format!("{path}?project={}", segment(project));
        }
        let request = Request::get(path)
            .header(header::HOST, "localhost")
            .body(Empty::<Bytes>::new())
            .map_err(|e| err("bad_args", e.to_string()))?;
        let connect = async {
            let stream = UnixStream::connect(incus.socket()).await?;
            let builder = hyper::client::conn::http1::Builder::new()
                .max_buf_size(BUFFER)
                .handshake(TokioIo::new(stream));
            anyhow::Ok(builder.await?)
        };
        let (mut sender, connection) = connect.await.map_err(unavailable)?;
        let mut task = JoinSet::new();
        task.spawn(async move {
            // The body tells of a failure.
            let _ = connection.await;
        });
        let reply = sender.send_request(request).await;
        let reply = reply.map_err(|e| unavailable(e.into()))?;
        let (head, body) = reply.into_parts();
        if head.status.as_u16() >= 400 {
            let body = Limited::new(body, MAX_BODY).collect().await;
            let body = body.map(|b| b.to_bytes()).unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            return Err(refusal(head.status.as_u16(), &body));
        }
        Ok(Export {
            headers: head.headers,
            body,
            _connection: task,
        })
    }
}
