//! Stream kind `incus.screen`: a VM's graphical console. The agent speaks SPICE
//! with QEMU through Incus, keeps the picture, and sends the app what changed
//! as PNG or JPEG files. A slow app misses frames, never the newest one.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, ensure};
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::{Notify, Semaphore};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::tungstenite::Message;

use crate::exec::Operation;
use crate::incus::{Incus, err, instance_path, parse, websocket};
use crate::sftp::Io;
use crate::spice::{self, Reader, Rect, common, display, inputs, main};
use crate::streams::{Input, InputRx, StreamEnd, StreamIo};

/// The time between two frames.
const FRAME: Duration = Duration::from_millis(33);
/// QEMU answers at once, unless it hangs.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// For letting go of keys and buttons, and closing.
const END_TIMEOUT: Duration = Duration::from_secs(1);
/// Frames on their way that the app hasn't shown yet. The stream's window alone
/// leaves room for old pictures in all the buffers up to the app.
const MAX_UNSHOWN: usize = 3;
/// Changes are kept for squares of this many pixels.
const TILE: usize = 64;
/// A PNG over this is compared with a JPEG.
const SMALL: usize = 32 << 10;
const JPEG_QUALITY: u8 = 85;

const TO_APP_SIZE: u8 = 1;
const TO_APP_PICTURE: u8 = 2;
const TO_APP_FRAME_END: u8 = 3;
const KEY: u8 = 1;
const POINTER: u8 = 2;
const WHEEL: u8 = 3;
const FRAME_SHOWN: u8 = 4;
/// Longer than any message from the app, also those of a later version.
const MAX_INPUT: usize = 64;

/// What is on the screen, and which parts the app hasn't got.
#[derive(Default)]
pub struct Picture {
    width: usize,
    height: usize,
    /// Blue, green, red for each pixel.
    pixels: Vec<u8>,
    /// Changed tiles, row by row.
    changed: Vec<bool>,
    /// Those of them that are still to be sent in this frame.
    sending: Vec<bool>,
    /// The app doesn't know the size.
    resized: bool,
}

/// The pixels of a part of a picture at one time.
pub struct Pixels {
    area: Rect,
    pixels: Vec<u8>,
}

impl Pixels {
    /// `None` outside the part.
    pub fn get(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        let Rect {
            left,
            top,
            right,
            bottom,
        } = self.area;
        if x < left || y < top || x >= right || y >= bottom {
            return None;
        }
        let width = (right - left) as usize;
        let at = ((y - top) as usize * width + (x - left) as usize) * 3;
        Some([self.pixels[at], self.pixels[at + 1], self.pixels[at + 2]])
    }
}

/// A part of the picture for the app: its place, and its pixels in RGB.
#[derive(Debug, PartialEq)]
struct Part {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Picture {
    /// A black screen of this size.
    pub fn resize(&mut self, width: u16, height: u16) {
        (self.width, self.height) = (width.into(), height.into());
        self.pixels = vec![0; self.width * self.height * 3];
        self.changed = vec![false; self.columns() * self.height.div_ceil(TILE)];
        // The rest of a frame of the old size isn't sent.
        self.sending = self.changed.clone();
        self.resized = true;
    }

    fn columns(&self) -> usize {
        self.width.div_ceil(TILE)
    }

    fn screen(&self) -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: self.width as i32,
            bottom: self.height as i32,
        }
    }

    /// The pixels of `area` that are on the screen.
    pub fn clone_pixels(&self, area: Rect) -> Pixels {
        let area = area.and(self.screen());
        let mut pixels = Vec::new();
        if !area.is_empty() {
            for y in area.top as usize..area.bottom as usize {
                let row = y * self.width;
                let (from, to) = (row + area.left as usize, row + area.right as usize);
                pixels.extend_from_slice(&self.pixels[from * 3..to * 3]);
            }
        }
        Pixels { area, pixels }
    }

    /// Set the pixels in `area` that are on the screen. `None` leaves one as it is.
    pub fn paint(&mut self, area: Rect, pixel: impl Fn(i32, i32) -> Option<[u8; 3]>) {
        let area = area.and(self.screen());
        if area.is_empty() {
            return;
        }
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                if let Some(bgr) = pixel(x, y) {
                    let at = (y as usize * self.width + x as usize) * 3;
                    self.pixels[at..at + 3].copy_from_slice(&bgr);
                }
            }
        }
        let columns = self.columns();
        for row in area.top as usize / TILE..=(area.bottom as usize - 1) / TILE {
            for column in area.left as usize / TILE..=(area.right as usize - 1) / TILE {
                self.changed[row * columns + column] = true;
            }
        }
    }

    /// What has changed until now is this frame. Gives the new size, once.
    fn start_frame(&mut self) -> Option<(u16, u16)> {
        self.sending = self.changed.clone();
        std::mem::take(&mut self.resized).then_some((self.width as u16, self.height as u16))
    }

    /// A rectangle of the frame's tiles, which count as sent now: a run in the
    /// first row that has one, and the same run in the rows below it. `None` at
    /// the frame's end, even if more has changed since its start.
    fn take_part(&mut self) -> Option<Part> {
        let columns = self.columns();
        let first = self.sending.iter().position(|changed| *changed)?;
        let (row, left) = (first / columns, first % columns);
        let is_run = |tiles: &[bool]| tiles.iter().all(|changed| *changed);
        let mut right = left + 1;
        while right < columns && self.sending[row * columns + right] {
            right += 1;
        }
        let mut end = row + 1;
        while (end + 1) * columns <= self.sending.len()
            && is_run(&self.sending[end * columns + left..end * columns + right])
        {
            end += 1;
        }
        for row in row..end {
            let tiles = row * columns + left..row * columns + right;
            self.sending[tiles.clone()].fill(false);
            // Its newest pixels go out, so what changed since the start is in.
            self.changed[tiles].fill(false);
        }
        let (x, y) = (left * TILE, row * TILE);
        let width = (right * TILE).min(self.width) - x;
        let height = (end * TILE).min(self.height) - y;
        let mut rgb = Vec::with_capacity(width * height * 3);
        for line in y..y + height {
            let at = (line * self.width + x) * 3;
            for bgr in self.pixels[at..at + width * 3].as_chunks::<3>().0 {
                rgb.extend([bgr[2], bgr[1], bgr[0]]);
            }
        }
        Some(Part {
            x,
            y,
            width,
            height,
            rgb,
        })
    }

    fn has_news(&self) -> bool {
        self.resized || self.changed.contains(&true)
    }
}

impl Part {
    /// A PNG file, or a JPEG file if that is smaller and the PNG isn't small.
    fn encode(&self) -> anyhow::Result<Vec<u8>> {
        let mut file = Vec::new();
        let mut png = png::Encoder::new(&mut file, self.width as u32, self.height as u32);
        png.set_color(png::ColorType::Rgb);
        png.set_compression(png::Compression::Fast);
        png.write_header()?.write_image_data(&self.rgb)?;
        if file.len() <= SMALL {
            return Ok(file);
        }
        let mut small = Vec::new();
        let mut jpeg = jpeg_encoder::Encoder::new(&mut small, JPEG_QUALITY);
        // Else coloured text is blurred.
        jpeg.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
        let (width, height) = (self.width as u16, self.height as u16);
        jpeg.encode(&self.rgb, width, height, jpeg_encoder::ColorType::Rgb)?;
        Ok(if small.len() < file.len() {
            small
        } else {
            file
        })
    }

    fn message(&self) -> anyhow::Result<Vec<u8>> {
        let mut data = Vec::new();
        for number in [self.x, self.y, self.width, self.height] {
            data.extend((number as u16).to_be_bytes());
        }
        data.extend(self.encode()?);
        Ok(to_app(TO_APP_PICTURE, &data))
    }
}

fn to_app(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut message = (data.len() as u32 + 1).to_be_bytes().to_vec();
    message.push(kind);
    message.extend(data);
    message
}

/// The next whole message from the app in `waiting`: its type and data.
fn from_app(waiting: &mut Vec<u8>) -> anyhow::Result<Option<(u8, Vec<u8>)>> {
    let Some(head) = waiting.first_chunk::<4>() else {
        return Ok(None);
    };
    let len = u32::from_be_bytes(*head) as usize;
    ensure!((1..=MAX_INPUT).contains(&len), "a message of {len} bytes");
    if waiting.len() < 4 + len {
        return Ok(None);
    }
    let rest = waiting.split_off(4 + len);
    let message = std::mem::replace(waiting, rest);
    Ok(Some((message[4], message[5..].to_vec())))
}

/// What the app presses and moves, as messages for the inputs channel.
#[derive(Default)]
struct Pointer {
    x: i32,
    y: i32,
    buttons: u8,
}

impl Pointer {
    fn translate(&mut self, kind: u8, data: &[u8], absolute: bool) -> anyhow::Result<Vec<Vec<u8>>> {
        match (kind, data) {
            (KEY, [down, high, low]) => Ok(vec![key(*down != 0, *high, *low)]),
            (POINTER, [x0, x1, y0, y1, buttons]) => {
                let x = i32::from(u16::from_be_bytes([*x0, *x1]));
                let y = i32::from(u16::from_be_bytes([*y0, *y1]));
                Ok(self.to(x, y, *buttons & 7, absolute))
            }
            (WHEEL, [up]) => {
                let button = if *up != 0 { 4 } else { 5 };
                Ok(vec![
                    self.button(inputs::TO_PRESS, button),
                    self.button(inputs::TO_RELEASE, button),
                ])
            }
            // The app is updated before the agents, so it may know more.
            _ => {
                tracing::debug!("message {kind} from the app is not known");
                Ok(Vec::new())
            }
        }
    }

    fn to(&mut self, x: i32, y: i32, buttons: u8, absolute: bool) -> Vec<Vec<u8>> {
        let mut messages = Vec::new();
        let (dx, dy) = (x - self.x, y - self.y);
        (self.x, self.y) = (x, y);
        let held = u16::from(self.buttons).to_le_bytes();
        if absolute {
            let mut body = x.to_le_bytes().to_vec();
            body.extend(y.to_le_bytes());
            body.extend(held);
            body.push(0);
            messages.push(spice::message(inputs::TO_POSITION, &body));
        } else if (dx, dy) != (0, 0) {
            let mut body = dx.to_le_bytes().to_vec();
            body.extend(dy.to_le_bytes());
            body.extend(held);
            messages.push(spice::message(inputs::TO_MOTION, &body));
        }
        // SPICE counts the buttons left, middle, right from 1.
        for (bit, button) in [(1, 1), (2, 2), (4, 3)] {
            if (self.buttons ^ buttons) & bit != 0 {
                self.buttons ^= bit;
                let kind = match buttons & bit {
                    0 => inputs::TO_RELEASE,
                    _ => inputs::TO_PRESS,
                };
                messages.push(self.button(kind, button));
            }
        }
        messages
    }

    fn button(&self, kind: u16, button: u8) -> Vec<u8> {
        spice::message(kind, &[button, self.buttons, 0])
    }
}

/// SPICE has the bytes that a keyboard would send, the first one lowest.
fn key(down: bool, high: u8, low: u8) -> Vec<u8> {
    let low = if down { low & 0x7f } else { low | 0x80 };
    let (code, kind) = match high {
        0 => (u32::from(low), down),
        _ => (u32::from(high) | u32::from(low) << 8, down),
    };
    let kind = if kind {
        inputs::TO_KEY_DOWN
    } else {
        inputs::TO_KEY_UP
    };
    spice::message(kind, &code.to_le_bytes())
}

#[derive(Deserialize)]
struct Args {
    project: Option<String>,
    instance: String,
    force: bool,
}

/// Stream kind `incus.screen {project?, instance, force}`.
pub async fn screen(incus: &Incus, args: Value, mut io: StreamIo) -> StreamEnd {
    let args: Args = match parse(args) {
        Ok(args) => args,
        Err(e) => return e.into(),
    };
    through_incus(incus, &args, &mut io)
        .await
        .map_or_else(StreamEnd::from, |()| StreamEnd::default())
}

async fn through_incus(incus: &Incus, args: &Args, io: &mut StreamIo) -> Result<(), RpcError> {
    let path = instance_path(args.project.as_deref(), &args.instance, "console")?;
    let body = json!({"type": "vga", "force": args.force, "width": 0, "height": 0});
    let failed = |e: anyhow::Error| err("incus_error", format!("{e:#}"));
    let start = async {
        let operation = Operation::start(incus, &path, body).await.map_err(|e| {
            if e.message.contains("only supported by virtual machines") {
                err("no_screen", "only a virtual machine has a screen")
            } else {
                e
            }
        })?;
        // Its end ends all the others.
        let control = incus.websocket(&operation.control).await.map_err(failed)?;
        Ok::<_, RpcError>((operation, control))
    };
    let mut start = std::pin::pin!(start);
    let (operation, mut control) = tokio::select! {
        biased;
        () = io.output.closed() => {
            // Incus waits for the control socket without a limit, and calls the
            // console busy until that is closed.
            let _ = timeout(START_TIMEOUT, start).await;
            return Ok(());
        }
        started = &mut start => started?,
    };
    let (socket, path) = (incus.socket().to_owned(), operation.data);
    let dial: Dial = Box::new(move || {
        let (socket, path) = (socket.clone(), path.clone());
        Box::pin(async move {
            let mut socket = websocket(&socket, &path).await?;
            let (ours, mut theirs) = tokio::io::duplex(256 << 10);
            // Ends when either side does.
            tokio::spawn(async move {
                while pump(&mut socket, &mut theirs).await.is_some() {}
                // Said goodbye to, so that what was sent last still arrives.
                // Incus answers once it has passed that on, but hangs up only
                // after the control socket is closed.
                let _ = timeout(END_TIMEOUT, async {
                    let _ = socket.close(None).await;
                    while let Some(Ok(message)) = socket.next().await {
                        if message.is_close() {
                            break;
                        }
                    }
                })
                .await;
            });
            Ok(Box::new(ours) as Box<dyn Io>)
        })
    });
    // Read, so that pings on it are answered.
    let ended = async { while let Some(Ok(_)) = control.next().await {} };
    run(&dial, io, ended).await
}

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>;

/// Pass on one piece, either way. `None` at the end.
async fn pump(socket: &mut Socket, io: &mut DuplexStream) -> Option<()> {
    let mut bytes = [0; 16 << 10];
    tokio::select! {
        message = socket.next() => match message?.ok()? {
            Message::Binary(bytes) => io.write_all(&bytes).await.ok(),
            Message::Close(_) => None,
            _ => Some(()),
        },
        n = io.read(&mut bytes) => match n.ok()? {
            0 => None,
            n => socket.send(Message::binary(bytes[..n].to_vec())).await.ok(),
        },
    }
}

/// One channel. Its reader answers pings and sends acks beside other writes.
struct Channel {
    read: ReadHalf<Box<dyn Io>>,
    write: Writer,
    /// Messages until the next ack, and between two.
    ack: Option<(u32, u32)>,
}

#[derive(Clone)]
struct Writer(Arc<tokio::sync::Mutex<WriteHalf<Box<dyn Io>>>>);

impl Writer {
    async fn send(&self, message: Vec<u8>) -> anyhow::Result<()> {
        let mut io = self.0.lock().await;
        io.write_all(&message).await?;
        Ok(io.flush().await?)
    }

    /// Nothing more is sent.
    async fn finish(&self) -> anyhow::Result<()> {
        Ok(self.0.lock().await.shutdown().await?)
    }
}

impl Channel {
    async fn link(mut io: Box<dyn Io>, session: u32, kind: u8) -> anyhow::Result<Channel> {
        spice::link(&mut io, session, kind).await?;
        let (read, write) = tokio::io::split(io);
        Ok(Channel {
            read,
            write: Writer(Arc::new(tokio::sync::Mutex::new(write))),
            ack: None,
        })
    }

    /// The next message that isn't one of every channel. `None` at the end.
    async fn next(&mut self) -> anyhow::Result<Option<(u16, Vec<u8>)>> {
        loop {
            let (kind, body) = match spice::receive(&mut self.read).await {
                Ok(message) => message,
                Err(e) if e.is::<std::io::Error>() => return Ok(None),
                Err(e) => return Err(e),
            };
            if let Some((left, window)) = &mut self.ack {
                *left -= 1;
                if *left == 0 {
                    *left = *window;
                    let ack = spice::message(common::TO_ACK, &[]);
                    self.write.send(ack).await?;
                }
            }
            match kind {
                common::SET_ACK => {
                    let mut r = Reader::new(&body);
                    let (generation, window) = (r.u32()?, r.u32()?);
                    self.ack = (window > 0).then_some((window, window));
                    let sync = spice::message(common::TO_ACK_SYNC, &generation.to_le_bytes());
                    self.write.send(sync).await?;
                }
                common::PING => {
                    let stamp = body.get(..12).context("a short ping")?;
                    let pong = spice::message(common::TO_PONG, stamp);
                    self.write.send(pong).await?;
                }
                common::DISCONNECTING => return Ok(None),
                _ => return Ok(Some((kind, body))),
            }
        }
    }
}

/// What the main channel says about the pointer.
struct Mouse<'a> {
    main: &'a Writer,
    absolute: &'a AtomicBool,
}

impl Mouse<'_> {
    /// The modes there are, and the one that is used. The absolute one is only
    /// used after it was asked for, and is lost when the guest restarts.
    async fn modes(&self, supported: u32, current: u32) -> anyhow::Result<()> {
        let absolute = current == main::MOUSE_CLIENT;
        self.absolute.store(absolute, Ordering::Relaxed);
        if !absolute && supported & main::MOUSE_CLIENT != 0 {
            let mode = main::MOUSE_CLIENT as u16;
            let ask = spice::message(main::TO_MOUSE_MODE_REQUEST, &mode.to_le_bytes());
            self.main.send(ask).await?;
        }
        Ok(())
    }

    /// Look at a message of the main channel.
    async fn message(&self, kind: u16, body: &[u8]) -> anyhow::Result<()> {
        if kind != main::MOUSE_MODE {
            return Ok(());
        }
        let mut r = Reader::new(body);
        let supported = r.u16()?.into();
        self.modes(supported, r.u16()?.into()).await
    }
}

/// The picture, and a call for whoever sends it.
#[derive(Default)]
struct Shown {
    picture: Mutex<Picture>,
    news: Notify,
}

/// Gives a new connection to QEMU's SPICE socket each time.
pub type Dial = Box<dyn Fn() -> BoxFuture<'static, anyhow::Result<Box<dyn Io>>> + Send + Sync>;

/// Show the screen that is behind `dial` until it, the app or `ended` ends it.
async fn run(
    dial: &Dial,
    io: &mut StreamIo,
    ended: impl Future<Output = ()>,
) -> Result<(), RpcError> {
    let failed = |e: anyhow::Error| err("incus_error", format!("the screen: {e:#}"));
    let absolute = AtomicBool::new(false);
    let start = async {
        let mut main = Channel::link(dial().await?, 0, spice::MAIN).await?;
        let (session, supported, current) = loop {
            let (kind, body) = main.next().await?.context("it ended at once")?;
            if kind == main::INIT {
                let mut r = Reader::new(&body);
                let session = r.u32()?;
                r.u32()?;
                break (session, r.u32()?, r.u32()?);
            }
        };
        let attach = spice::message(main::TO_ATTACH_CHANNELS, &[]);
        main.write.send(attach).await?;
        let write = main.write.clone();
        let mouse = Mouse {
            main: &write,
            absolute: &absolute,
        };
        loop {
            let (kind, body) = main.next().await?.context("it ended at once")?;
            if kind == main::CHANNELS_LIST {
                break;
            }
            mouse.message(kind, &body).await?;
        }
        if !absolute.load(Ordering::Relaxed) {
            mouse.modes(supported, current).await?;
        }

        let display = Channel::link(dial().await?, session, spice::DISPLAY).await?;
        // No caches: nothing that is asked for is sent as "you have it".
        let init = spice::message(display::TO_INIT, &[0; 14]);
        display.write.send(init).await?;
        let raw = [display::COMPRESSION_OFF];
        let raw = spice::message(display::TO_PREFERRED_COMPRESSION, &raw);
        display.write.send(raw).await?;
        let inputs = Channel::link(dial().await?, session, spice::INPUTS).await?;
        anyhow::Ok((main, display, inputs))
    };
    let started = tokio::select! {
        biased;
        () = io.output.closed() => return Ok(()),
        started = timeout(START_TIMEOUT, start) => started,
    };
    let (mut main, mut display, mut inputs) = started
        .map_err(|_| err("incus_error", "the screen didn't answer"))?
        .map_err(failed)?;
    if io.output.opened().await.is_err() {
        return Ok(());
    }

    let shown = Shown::default();
    let keys = inputs.write.clone();
    let main = async {
        let write = main.write.clone();
        let mouse = Mouse {
            main: &write,
            absolute: &absolute,
        };
        while let Some((kind, body)) = main.next().await? {
            mouse.message(kind, &body).await?;
        }
        anyhow::Ok(())
    };
    let display = async {
        while let Some((kind, body)) = display.next().await? {
            let known = spice::draw(&mut shown.picture.lock().unwrap(), kind, &body)?;
            if !known {
                tracing::debug!("display message {kind} is not drawn");
            }
            shown.news.notify_one();
        }
        anyhow::Ok(())
    };
    let other = async {
        while inputs.next().await?.is_some() {}
        anyhow::Ok(())
    };
    let unshown = Semaphore::new(MAX_UNSHOWN);
    let mut held = Held::default();
    let typed = take_input(&mut io.input, &keys, &absolute, &unshown, &mut held);
    let output = &io.output;
    let sent = async {
        let mut next = Instant::now();
        loop {
            while !shown.picture.lock().unwrap().has_news() {
                shown.news.notified().await;
            }
            sleep_until(next).await;
            // Its place comes back when the app has shown it.
            unshown.acquire().await?.forget();
            next = Instant::now() + FRAME;
            // What changes from here on is for the next frame: else a guest that
            // always draws would never come to the end of this one.
            let size = shown.picture.lock().unwrap().start_frame();
            if let Some((width, height)) = size {
                let [a, b] = width.to_be_bytes();
                let [c, d] = height.to_be_bytes();
                let size = to_app(TO_APP_SIZE, &[a, b, c, d]);
                // Fails if the stream is closed, which ends all this.
                let _ = output.data(&size).await;
            }
            loop {
                let part = shown.picture.lock().unwrap().take_part();
                let Some(part) = part else { break };
                let file = tokio::task::spawn_blocking(move || part.message()).await??;
                let _ = output.data(&file).await;
            }
            let _ = output.data(&to_app(TO_APP_FRAME_END, &[])).await;
        }
    };
    let result = tokio::select! {
        () = io.output.closed() => Ok(()),
        () = ended => Ok(()),
        ended = main => ended,
        ended = display => ended,
        ended = other => ended,
        ended = typed => ended,
        ended = sent => ended,
    };
    // QEMU lets go of the keys when it is left, but not of the buttons.
    let let_go = async {
        for message in held.release(absolute.load(Ordering::Relaxed)) {
            keys.send(message).await?;
        }
        keys.finish().await?;
        // It ends once QEMU has read all of it.
        tokio::io::copy(&mut inputs.read, &mut tokio::io::sink()).await?;
        anyhow::Ok(())
    };
    // The guest may be gone.
    let _ = timeout(END_TIMEOUT, let_go).await;
    result.map_err(failed)
}

/// What is down in the guest.
#[derive(Default)]
struct Held {
    pointer: Pointer,
    keys: BTreeSet<(u8, u8)>,
}

impl Held {
    fn translate(&mut self, kind: u8, data: &[u8], absolute: bool) -> anyhow::Result<Vec<Vec<u8>>> {
        let messages = self.pointer.translate(kind, data, absolute)?;
        if let (KEY, [down, high, low]) = (kind, data) {
            match down {
                0 => self.keys.remove(&(*high, *low)),
                _ => self.keys.insert((*high, *low)),
            };
        }
        Ok(messages)
    }

    /// Messages that let go of it all.
    fn release(&mut self, absolute: bool) -> Vec<Vec<u8>> {
        let keys = std::mem::take(&mut self.keys);
        let mut messages: Vec<_> = keys.iter().map(|(h, l)| key(false, *h, *l)).collect();
        if self.pointer.buttons != 0 {
            let (x, y) = (self.pointer.x, self.pointer.y);
            messages.extend(self.pointer.to(x, y, 0, absolute));
        }
        messages
    }
}

/// Pass on keys and the pointer until the stream is closed.
async fn take_input(
    input: &mut InputRx,
    keys: &Writer,
    absolute: &AtomicBool,
    unshown: &Semaphore,
    held: &mut Held,
) -> anyhow::Result<()> {
    let mut waiting = Vec::new();
    while let Some(input) = input.recv().await {
        let Input::Data(bytes) = input else { continue };
        waiting.extend(bytes);
        while let Some((kind, data)) = from_app(&mut waiting)? {
            if kind == FRAME_SHOWN {
                if unshown.available_permits() < MAX_UNSHOWN {
                    unshown.add_permits(1);
                }
                continue;
            }
            let absolute = absolute.load(Ordering::Relaxed);
            for message in held.translate(kind, &data, absolute)? {
                keys.send(message).await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn place(part: &Part) -> [usize; 4] {
        [part.x, part.y, part.width, part.height]
    }

    #[test]
    fn only_changed_parts_are_sent_once() {
        let mut p = Picture::default();
        assert!(!p.has_news());
        p.resize(300, 200);
        assert_eq!(p.start_frame(), Some((300, 200)));
        assert_eq!(p.start_frame(), None);
        assert_eq!(p.take_part(), None);
        // Four tiles around a corner, and the last one, which is cut.
        p.paint(rect(60, 60, 70, 70), |_, _| Some([1, 2, 3]));
        p.paint(rect(299, 199, 900, 900), |_, _| Some([1, 2, 3]));
        assert_eq!(p.take_part(), None);
        assert_eq!(p.start_frame(), None);
        let part = p.take_part().unwrap();
        assert_eq!(place(&part), [0, 0, 128, 128]);
        assert_eq!(&part.rgb[(60 * 128 + 60) * 3..][..3], [3, 2, 1]);
        assert_eq!(place(&p.take_part().unwrap()), [256, 192, 44, 8]);
        assert_eq!(p.take_part(), None);
        assert!(!p.has_news());
    }

    #[test]
    fn a_new_size_ends_the_frame() {
        let mut p = Picture::default();
        p.resize(200, 200);
        p.paint(rect(0, 0, 1, 1), |_, _| Some([1, 2, 3]));
        p.start_frame();
        p.resize(100, 100);
        p.paint(rect(0, 0, 1, 1), |_, _| Some([1, 2, 3]));
        assert_eq!(p.take_part(), None);
        assert_eq!(p.start_frame(), Some((100, 100)));
        assert_eq!(place(&p.take_part().unwrap()), [0, 0, 64, 64]);
    }

    #[test]
    fn flat_parts_are_png_and_noise_is_jpeg() {
        let part = |rgb: Vec<u8>| Part {
            x: 0,
            y: 0,
            width: 256,
            height: 256,
            rgb,
        };
        let flat = part(vec![9; 256 * 256 * 3]).encode().unwrap();
        assert!(flat.starts_with(b"\x89PNG") && flat.len() < SMALL);
        let mut seed = 1u32;
        let noise = (0..256 * 256 * 3).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 26) as u8
        });
        let noise = part(noise.collect()).encode().unwrap();
        assert!(noise.starts_with(&[0xff, 0xd8]));
    }

    #[test]
    fn messages_come_in_pieces_of_any_size() {
        let mut all = to_app(KEY, &[1, 0, 0x1e]);
        all.extend(to_app(WHEEL, &[1]));
        let mut waiting = Vec::new();
        let mut got = Vec::new();
        for byte in all {
            waiting.push(byte);
            while let Some(message) = from_app(&mut waiting).unwrap() {
                got.push(message);
            }
        }
        assert_eq!(got, [(KEY, vec![1, 0, 0x1e]), (WHEEL, vec![1])]);
        assert!(from_app(&mut vec![0, 0, 0, 0]).is_err());
        assert!(from_app(&mut vec![0xff, 0, 0, 0]).is_err());
    }

    fn parse(message: &[u8]) -> (u16, Vec<u8>) {
        let kind = u16::from_le_bytes([message[0], message[1]]);
        (kind, message[6..].to_vec())
    }

    #[test]
    fn keys_are_the_bytes_of_a_keyboard() {
        assert_eq!(
            parse(&key(true, 0, 0x1e)),
            (inputs::TO_KEY_DOWN, vec![0x1e, 0, 0, 0])
        );
        assert_eq!(
            parse(&key(false, 0, 0x1e)),
            (inputs::TO_KEY_UP, vec![0x9e, 0, 0, 0])
        );
        assert_eq!(
            parse(&key(false, 0xe0, 0x48)),
            (inputs::TO_KEY_UP, vec![0xe0, 0xc8, 0, 0])
        );
    }

    #[test]
    fn a_pointer_is_moved_and_then_pressed() {
        let mut p = Pointer::default();
        let mut to = |data: [u8; 5], absolute| -> Vec<_> {
            let messages = p.translate(POINTER, &data, absolute).unwrap();
            messages.iter().map(|m| parse(m)).collect()
        };
        assert_eq!(
            to([1, 0, 0, 5, 1], true),
            [
                (inputs::TO_POSITION, vec![0, 1, 0, 0, 5, 0, 0, 0, 0, 0, 0]),
                (inputs::TO_PRESS, vec![1, 1, 0]),
            ]
        );
        // Without a tablet: by how much, and nothing if it stays.
        assert_eq!(
            to([1, 2, 0, 4, 1], false),
            [(
                inputs::TO_MOTION,
                vec![2, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 1, 0]
            )]
        );
        assert_eq!(
            to([1, 2, 0, 4, 4], false),
            [
                (inputs::TO_RELEASE, vec![1, 0, 0]),
                (inputs::TO_PRESS, vec![3, 4, 0]),
            ]
        );
        // Of a later version.
        assert!(p.translate(9, &[1, 2], true).unwrap().is_empty());
    }
}
