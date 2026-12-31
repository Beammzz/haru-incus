//! An instance as one archive, out of Incus and into it: nothing is kept here.
//!
//! Incus 7.0.2 ends the reply of an export that failed as it does a whole one.
//! So the archive is asked for uncompressed, walked for its end, and compressed
//! here; the gzip stream is finished only if the end came.

use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, header};
use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::files::ended;
use crate::image::Export;
use crate::import::{Import, check_room, free_in, operation_line};
use crate::incus::{Incus, err, parse, segment};
use crate::link::Ctx;
use crate::streams::{Input, Output, StreamEnd, StreamIo};
use crate::tar_end::TarEnd;

type Result<T> = std::result::Result<T, RpcError>;

#[derive(Deserialize)]
struct ExportArgs {
    /// Left out, `default`.
    project: Option<String>,
    name: String,
    snapshots: bool,
}

/// Stream kind `backup.export {project?, name, snapshots}`: the instance as a
/// gzip of Incus's tar. The stream ends without an error only if it is whole.
pub async fn export(ctx: &Ctx, args: Value, io: StreamIo) -> StreamEnd {
    tokio::select! {
        biased;
        // Drops the connection to Incus.
        () = io.output.closed() => StreamEnd::default(),
        done = send(&ctx.incus, args, &io.output) => ended(done),
    }
}

async fn send(incus: &Incus, args: Value, output: &Output) -> Result<()> {
    let args: ExportArgs = parse(args)?;
    let mut path = format!("/1.0/instances/{}/backups", segment(&args.name));
    if let Some(project) = &args.project {
        path = format!("{path}?project={}", segment(project));
    }
    let body = json!({
        "instance_only": !args.snapshots,
        "optimized_storage": false,
        "compression_algorithm": "none",
    });
    let request = Request::post(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/octet-stream")
        .body(Full::new(Bytes::from(body.to_string())))
        .map_err(|e| err("bad_args", e.to_string()))?;
    let mut reply = Export::send(incus, request).await?;
    let _ = output.opened().await;
    let mut tar = TarEnd::default();
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    let cut = |why: String| err("incus_error", format!("the export broke off: {why}"));
    while let Some(frame) = reply.body.frame().await {
        let frame = frame.map_err(|e| cut(e.to_string()))?;
        let Ok(bytes) = frame.into_data() else {
            continue;
        };
        tar.feed(&bytes);
        gzip.write_all(&bytes).map_err(|e| cut(e.to_string()))?;
        let packed = std::mem::take(gzip.get_mut());
        let _ = output.data(&packed).await;
    }
    if !tar.complete() {
        return Err(cut("Incus did not send the whole archive".into()));
    }
    let rest = gzip.finish().map_err(|e| cut(e.to_string()))?;
    let _ = output.data(&rest).await;
    Ok(())
}

#[derive(Deserialize)]
struct ImportArgs {
    /// Left out, `default`.
    project: Option<String>,
    /// The name the instance gets.
    name: String,
    pool: String,
    /// Of all that comes; omitted when streaming from another host whose
    /// compressed archive size is not known upfront (ended by an empty frame).
    #[serde(default)]
    size: Option<u64>,
}

/// Stream kind `backup.import {project?, name, pool, size?}`: takes `size`
/// bytes (or until an empty frame when `size` is omitted), which are an
/// exported instance. Answers each piece as `files.write` does, then with
/// `{"operation": …}`.
pub async fn import(ctx: &Ctx, args: Value, mut io: StreamIo) -> StreamEnd {
    tokio::select! {
        biased;
        // Drops the connection to Incus, as every error does.
        () = io.output.closed() => StreamEnd::default(),
        done = receive(&ctx.incus, args, &mut io) => ended(done),
    }
}

async fn receive(incus: &Incus, args: Value, io: &mut StreamIo) -> Result<()> {
    let args: ImportArgs = parse(args)?;
    if let Some(size) = args.size {
        if size == 0 {
            return Err(err("bad_args", "size: the file is empty"));
        }
        // Incus writes the file into its folder `backups` first, which with
        // `storage.backups_volume` is a link to another file system.
        let dir = incus.socket().parent();
        let free = dir.and_then(|dir| free_in(&dir.join("backups")).or_else(|| free_in(dir)));
        check_room(free, size, |free, needed| {
            format!(
                "the host has only {free} MiB free where Incus takes in the file, which needs \
                 {needed} MiB"
            )
        })?;
    }
    let mut path = "/1.0/instances".to_owned();
    if let Some(project) = &args.project {
        path = format!("{path}?project={}", segment(project));
    }
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header("X-Incus-name", &args.name)
        .header("X-Incus-pool", &args.pool)
        // Import as a copy so Incus generates a fresh `volatile.uuid` (which
        // is what kept versions are found by) instead of rejecting an override
        // or reusing the original's uuid.
        .header("X-Incus-copy", "true")
        // Set as the instance is made, so that an upload cut after the last byte
        // still does not start with the host.
        .header("X-Incus-config", "boot.autostart=false");
    let mut import = Import::start(incus, request).await?;
    // Nobody to tell if it is closed: `import` ends then.
    let _ = io.output.opened().await;
    let mut arrived = 0u64;
    match args.size {
        Some(size) => {
            while arrived < size {
                let bytes = match io.input.recv().await {
                    Some(Input::Data(bytes)) if bytes.is_empty() => {
                        return Err(err("bad_args", "the upload was cut off"));
                    }
                    Some(Input::Data(bytes)) => Bytes::from(bytes),
                    Some(Input::Resize { .. }) => continue,
                    None => return Err(err("bad_args", "the upload was cut off")),
                };
                let len = bytes.len() as u64;
                if len > size - arrived {
                    return Err(err("bad_args", "more bytes than the size"));
                }
                import.send(bytes).await?;
                arrived += len;
                let _ = io.output.data(&(len as u32).to_be_bytes()).await;
            }
        }
        None => loop {
            match io.input.recv().await {
                Some(Input::Data(bytes)) if bytes.is_empty() => {
                    if arrived == 0 {
                        return Err(err("bad_args", "the archive is empty"));
                    }
                    break;
                }
                Some(Input::Data(bytes)) => {
                    let bytes = Bytes::from(bytes);
                    let len = bytes.len() as u64;
                    import.send(bytes).await?;
                    arrived += len;
                    let _ = io.output.data(&(len as u32).to_be_bytes()).await;
                }
                Some(Input::Resize { .. }) => continue,
                None => return Err(err("bad_args", "the upload was cut off")),
            }
        },
    }
    operation_line(&io.output, import.finish().await?).await;
    Ok(())
}
