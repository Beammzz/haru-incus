//! A VM's screen over the link: a fake Incus passes its sockets on to a small
//! SPICE server, or to a real QEMU.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message as AxMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use protocol::{AgentMsg, HubMsg};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::time::timeout;

mod common;
use common::{Frame, HubEnd, ctx, fixture_root, start_session, temp_dir};

/// The body of the request for the console, and whether the control socket is open.
#[derive(Clone)]
struct Incus {
    spice: PathBuf,
    asked: Arc<Mutex<Option<Value>>>,
    /// The path and query of that request.
    asked_at: Arc<Mutex<String>>,
    control_open: Arc<Mutex<bool>>,
    /// How often the control socket was opened.
    controls: Arc<Mutex<usize>>,
    /// How long it takes to start the console.
    slow: Duration,
    refuse: Option<(u16, &'static str)>,
}

impl Incus {
    /// Serve on a new socket, with a screen behind the socket `spice`.
    fn start(spice: &Path, refuse: Option<(u16, &'static str)>) -> (Incus, PathBuf) {
        Self::start_slow(spice, refuse, Duration::ZERO)
    }

    fn start_slow(
        spice: &Path,
        refuse: Option<(u16, &'static str)>,
        slow: Duration,
    ) -> (Incus, PathBuf) {
        let incus = Incus {
            spice: spice.to_owned(),
            asked: Arc::default(),
            asked_at: Arc::default(),
            control_open: Arc::default(),
            controls: Arc::default(),
            slow,
            refuse,
        };
        let socket = temp_dir("incus").join("unix.socket");
        let app = Router::new()
            .route("/1.0/instances/vm/console", post(console))
            .route("/1.0/operations/op/websocket", get(websocket))
            .with_state(incus.clone());
        let listener = UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        (incus, socket)
    }
}

async fn console(State(incus): State<Incus>, uri: Uri, Json(body): Json<Value>) -> Response {
    *incus.asked_at.lock().unwrap() = uri.to_string();
    if let Some((status, error)) = incus.refuse {
        let status = StatusCode::from_u16(status).unwrap();
        return (status, Json(json!({"type": "error", "error": error}))).into_response();
    }
    *incus.asked.lock().unwrap() = Some(body);
    tokio::time::sleep(incus.slow).await;
    let fds = json!({"0": "data", "control": "control"});
    let operation = json!({"id": "op", "metadata": {"fds": fds}});
    Json(json!({"type": "async", "metadata": operation})).into_response()
}

async fn websocket(
    State(incus): State<Incus>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Response {
    let control = query["secret"] == "control";
    ws.on_upgrade(async move |mut socket| {
        if control {
            *incus.control_open.lock().unwrap() = true;
            *incus.controls.lock().unwrap() += 1;
            while let Some(Ok(_)) = socket.recv().await {}
            *incus.control_open.lock().unwrap() = false;
        } else {
            mirror(
                &mut socket,
                UnixStream::connect(&incus.spice).await.unwrap(),
            )
            .await;
            // As the real one: it answers a Close, but hangs up only once the
            // control socket is closed.
            let _ = timeout(Duration::from_millis(20), socket.recv()).await;
            while *incus.control_open.lock().unwrap() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    })
}

async fn mirror(socket: &mut WebSocket, mut spice: UnixStream) {
    let mut bytes = vec![0; 32 << 10];
    loop {
        tokio::select! {
            message = socket.recv() => match message {
                Some(Ok(AxMessage::Binary(b))) => {
                    if spice.write_all(&b).await.is_err() {
                        return;
                    }
                }
                Some(Ok(_)) => {}
                _ => return,
            },
            n = spice.read(&mut bytes) => match n {
                Ok(n) if n > 0 => {
                    let part = AxMessage::Binary(bytes[..n].to_vec().into());
                    if socket.send(part).await.is_err() {
                        return;
                    }
                }
                _ => return,
            },
        }
    }
}

fn open_screen() -> Value {
    json!({"type": "stream_open", "stream_id": 1, "kind": "incus.screen",
        "args": {"instance": "vm", "force": true}})
}

/// The app's side: messages, acknowledged as they come.
struct App {
    hub: HubEnd,
    waiting: Vec<u8>,
    /// Whether it says that it has shown a frame, and how many it got.
    shows: bool,
    frames: usize,
}

impl App {
    async fn open(incus: &Path) -> App {
        let mut hub = start_session(ctx(incus, &fixture_root())).await;
        hub.send(open_screen()).await;
        let opened = hub.next_stream().await;
        assert_eq!(opened, Frame::Msg(AgentMsg::StreamOpened { stream_id: 1 }));
        App {
            hub,
            waiting: Vec::new(),
            shows: true,
            frames: 0,
        }
    }

    /// The next message: its type and data.
    async fn next(&mut self) -> (u8, Vec<u8>) {
        loop {
            if let Some(len) = self.waiting.first_chunk::<4>() {
                let end = 4 + u32::from_be_bytes(*len) as usize;
                if self.waiting.len() >= end {
                    let rest = self.waiting.split_off(end);
                    let message = std::mem::replace(&mut self.waiting, rest);
                    if message[4] == 3 {
                        if self.shows {
                            self.send(4, &[]).await;
                        }
                        self.frames += 1;
                        continue;
                    }
                    return (message[4], message[5..].to_vec());
                }
            }
            match self.hub.next_stream().await {
                Frame::Data(stream_id, bytes) => {
                    self.waiting.extend(&bytes);
                    let bytes = bytes.len() as u32;
                    let ack = HubMsg::StreamAck { stream_id, bytes };
                    self.hub.send(serde_json::to_value(ack).unwrap()).await;
                }
                other => panic!("the screen ended: {other:?}"),
            }
        }
    }

    async fn send(&mut self, kind: u8, data: &[u8]) {
        let mut message = (data.len() as u32 + 1).to_be_bytes().to_vec();
        message.push(kind);
        message.extend(data);
        self.hub.input(1, &message).await;
    }
}

fn numbers<const N: usize>(data: &[u8]) -> [u16; N] {
    std::array::from_fn(|i| u16::from_be_bytes([data[2 * i], data[2 * i + 1]]))
}

/// The pixels of a PNG file.
fn decode(file: &[u8]) -> Vec<u8> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(file))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    pixels
}

fn spice_message(kind: u16, numbers: &[u32]) -> Vec<u8> {
    let mut message = kind.to_le_bytes().to_vec();
    message.extend((numbers.len() as u32 * 4).to_le_bytes());
    message.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
    message
}

async fn spice_receive(socket: &mut UnixStream) -> Option<(u16, Vec<u8>)> {
    let kind = socket.read_u16_le().await.ok()?;
    let mut body = vec![0; socket.read_u32_le().await.ok()? as usize];
    socket.read_exact(&mut body).await.ok()?;
    Some((kind, body))
}

/// How the guest behind the SPICE server behaves.
#[derive(Clone, Copy, PartialEq)]
enum Guest {
    /// It draws ten times after the first picture.
    Calm,
    /// It has a larger screen, and never stops drawing on it.
    Busy,
    /// Its driver for the tablet starts only after the screen was opened.
    Booting,
}

/// A SPICE server with a screen of 100x80 that is filled red. Gives what comes
/// on its inputs channel, and type 0 at its end. It asks for acks, and draws again after one.
fn spice_server() -> (PathBuf, mpsc::UnboundedReceiver<(u16, Vec<u8>)>) {
    spice_server_of(Guest::Calm)
}

fn spice_server_of(guest: Guest) -> (PathBuf, mpsc::UnboundedReceiver<(u16, Vec<u8>)>) {
    let path = temp_dir("spice").join("qemu.spice");
    let listener = UnixListener::bind(&path).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(spice_channel(guest, socket, tx.clone()));
        }
    });
    (path, rx)
}

async fn spice_channel(
    guest: Guest,
    mut socket: UnixStream,
    inputs: mpsc::UnboundedSender<(u16, Vec<u8>)>,
) {
    let mut head = [0; 16];
    socket.read_exact(&mut head).await.unwrap();
    assert_eq!(&head[..4], b"REDQ");
    let mut link = vec![0; u32::from_le_bytes(head[12..].try_into().unwrap()) as usize];
    socket.read_exact(&mut link).await.unwrap();
    let mut reply = b"REDQ".to_vec();
    // A key of the right form, for a ticket that nobody looks at.
    let mut body = vec![0; 4 + 25];
    body.extend([2, 0x81, 0x81, 0]);
    body.extend([0xff; 128]);
    body.extend([2, 3, 1, 0, 1]);
    body.extend([0; 12]);
    for number in [2, 2, body.len() as u32] {
        reply.extend(number.to_le_bytes());
    }
    reply.extend(body);
    socket.write_all(&reply).await.unwrap();
    // The way to sign in and the ticket.
    socket.read_exact(&mut [0; 132]).await.unwrap();
    socket.write_all(&[0; 4]).await.unwrap();

    let session = u32::from_le_bytes(link[..4].try_into().unwrap());
    match link[4] {
        1 => {
            assert_eq!(session, 0);
            let init = spice_message(103, &[77, 1, 3, 1, 0, 0, 0, 0]);
            socket.write_all(&init).await.unwrap();
            assert_eq!(spice_receive(&mut socket).await.unwrap().0, 104);
            socket.write_all(&spice_message(104, &[0])).await.unwrap();
            assert_eq!(
                spice_receive(&mut socket).await,
                Some((105, vec![2, 0])),
                "it asks for the client mouse mode"
            );
            if guest == Guest::Booting {
                // It said nothing to that. Now there is a tablet, but the mode
                // stays until it is asked for.
                let mode = spice_message(105, &[3 | 1 << 16]);
                socket.write_all(&mode).await.unwrap();
                assert_eq!(
                    spice_receive(&mut socket).await,
                    Some((105, vec![2, 0])),
                    "it asks again"
                );
            }
            // Now it has it.
            let mode = spice_message(105, &[3 | 2 << 16]);
            socket.write_all(&mode).await.unwrap();
        }
        2 => {
            assert_eq!(session, 77);
            assert_eq!(
                spice_receive(&mut socket).await.unwrap(),
                (101, vec![0; 14])
            );
            assert_eq!(spice_receive(&mut socket).await.unwrap(), (103, vec![1]));
            let (width, height) = match guest {
                Guest::Busy => (800, 600),
                _ => (100, 80),
            };
            let fill = |color| {
                let mut fill = 302u16.to_le_bytes().to_vec();
                fill.extend(26u32.to_le_bytes());
                for number in [0u32, 0, 0, height, width] {
                    fill.extend(number.to_le_bytes());
                }
                fill.extend([0, 1]);
                fill.extend(u32::to_le_bytes(color));
                fill
            };
            let mut all = spice_message(3, &[5, 2]);
            all.extend(spice_message(314, &[0, width, height, 32, 1]));
            all.extend(fill(0x00ff_0000));
            socket.write_all(&all).await.unwrap();
            assert_eq!(
                spice_receive(&mut socket).await.unwrap(),
                (1, vec![5, 0, 0, 0])
            );
            assert_eq!(spice_receive(&mut socket).await.unwrap(), (2, vec![]));
            tokio::time::sleep(Duration::from_millis(100)).await;
            if guest == Guest::Busy {
                for color in 0.. {
                    if socket.write_all(&fill(color)).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
            for shade in 0..10 {
                let color = 0x0000_00ff | shade << 16;
                socket.write_all(&fill(color)).await.unwrap();
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        3 => {
            assert_eq!(session, 77);
            while let Some(message) = spice_receive(&mut socket).await {
                let _ = inputs.send(message);
            }
            let _ = inputs.send((0, vec![]));
        }
        other => panic!("channel {other}"),
    }
    while spice_receive(&mut socket).await.is_some() {}
}

#[tokio::test]
async fn the_screen_is_shown_and_typed_on() {
    let (spice, mut inputs) = spice_server();
    let (incus, socket) = Incus::start(&spice, None);
    let mut app = App::open(&socket).await;
    let asked = incus.asked.lock().unwrap().clone().unwrap();
    assert_eq!(
        (&asked["type"], &asked["force"]),
        (&json!("vga"), &json!(true))
    );

    let (kind, size) = app.next().await;
    assert_eq!((kind, numbers(&size)), (1, [100, 80]));
    // Red, perhaps in several pieces, then blue.
    let mut last = Vec::new();
    while last != [9, 0, 255] {
        let (kind, piece) = app.next().await;
        assert_eq!(kind, 2);
        let [_, _, width, height] = numbers(&piece);
        let pixels = decode(&piece[8..]);
        assert_eq!(pixels.len(), usize::from(width) * usize::from(height) * 3);
        last = pixels[..3].to_vec();
        assert!(last == [255, 0, 0] || last[2] == 255 || last == [0; 3]);
    }

    app.send(1, &[1, 0, 0x1e]).await;
    app.send(2, &[0, 50, 0, 40, 1]).await;
    let mut next = async || timeout(Duration::from_secs(5), inputs.recv()).await;
    assert_eq!(next().await.unwrap().unwrap(), (101, vec![0x1e, 0, 0, 0]));
    let position = vec![50, 0, 0, 0, 40, 0, 0, 0, 0, 0, 0];
    assert_eq!(next().await.unwrap().unwrap(), (112, position));
    assert_eq!(next().await.unwrap().unwrap(), (113, vec![1, 1, 0]));

    // The end of the stream lets go of the key and the button, and closes
    // every socket.
    app.hub
        .send(json!({"type": "stream_close", "stream_id": 1}))
        .await;
    assert_eq!(next().await.unwrap().unwrap(), (102, vec![0x9e, 0, 0, 0]));
    let position = vec![50, 0, 0, 0, 40, 0, 0, 0, 1, 0, 0];
    assert_eq!(next().await.unwrap().unwrap(), (112, position));
    assert_eq!(next().await.unwrap().unwrap(), (114, vec![1, 0, 0]));
    let end = next().await.expect("the inputs channel is open");
    assert_eq!(end, Some((0, vec![])));
    let closed = async {
        while *incus.control_open.lock().unwrap() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    // At once: until then Incus calls the console busy, also for whoever goes
    // from the screen to the text console.
    timeout(Duration::from_millis(500), closed).await.unwrap();
}

/// What changes while a frame is sent is for the next one: else a guest that
/// always draws would never come to the end of a frame, and the app shows
/// nothing before that.
#[tokio::test]
async fn frames_end_while_the_guest_goes_on_drawing() {
    let (spice, _inputs) = spice_server_of(Guest::Busy);
    let (_, socket) = Incus::start(&spice, None);
    let mut app = App::open(&socket).await;
    let frames = async {
        while app.frames < 5 {
            app.next().await;
        }
    };
    timeout(Duration::from_secs(10), frames)
        .await
        .expect("five frames");
}

#[tokio::test]
async fn a_tablet_that_comes_later_is_used() {
    let (spice, mut inputs) = spice_server_of(Guest::Booting);
    let (_, socket) = Incus::start(&spice, None);
    let mut app = App::open(&socket).await;
    let absolute = async {
        for x in 0.. {
            app.send(2, &[0, x, 0, 40, 0]).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
            while let Ok((kind, _)) = inputs.try_recv() {
                if kind == 112 {
                    return;
                }
            }
        }
    };
    timeout(Duration::from_secs(4), absolute)
        .await
        .expect("a position, not a movement");
}

/// Incus waits for the control socket without a limit, and calls the console
/// busy all the while.
#[tokio::test]
async fn a_screen_closed_while_it_opens_leaves_nothing_behind() {
    let (incus, socket) =
        Incus::start_slow(Path::new("/nonexistent"), None, Duration::from_millis(300));
    let mut hub = start_session(ctx(&socket, &fixture_root())).await;
    hub.send(open_screen()).await;
    while incus.asked.lock().unwrap().is_none() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    hub.send(json!({"type": "stream_close", "stream_id": 1}))
        .await;
    let ended = async {
        while *incus.controls.lock().unwrap() == 0 || *incus.control_open.lock().unwrap() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(3), ended)
        .await
        .expect("the console was started and never taken up");
}

/// An app that is behind gets no more frames, and then the newest one.
#[tokio::test]
async fn a_slow_app_misses_frames() {
    let (spice, _inputs) = spice_server();
    let (_, socket) = Incus::start(&spice, None);
    let mut app = App::open(&socket).await;
    app.shows = false;
    let mut last = Vec::new();
    while let Ok((_, piece)) = timeout(Duration::from_secs(1), app.next()).await {
        last = piece;
    }
    assert_eq!(app.frames, 3);
    assert_ne!(decode(&last[8..])[..3], [9, 0, 255]);
    app.send(4, &[]).await;
    let (_, piece) = app.next().await;
    assert_eq!(decode(&piece[8..])[..3], [9, 0, 255]);
}

#[tokio::test]
async fn refusals_have_codes() {
    for (status, error, code) in [
        (
            400,
            "VGA console is only supported by virtual machines",
            "no_screen",
        ),
        (400, "Instance is not running", "not_running"),
        (
            500,
            "This console is already connected. Force is required to take it over.",
            "console_busy",
        ),
    ] {
        let (_, socket) = Incus::start(Path::new("/nonexistent"), Some((status, error)));
        let mut hub = start_session(ctx(&socket, &fixture_root())).await;
        hub.send(open_screen()).await;
        match hub.next_stream().await {
            Frame::Msg(AgentMsg::StreamClose { error, .. }) => {
                assert_eq!(error.unwrap().code, code);
            }
            other => panic!("expected the end, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn the_screen_is_that_of_the_project() {
    let refusal = (400, "Instance is not running");
    let (incus, socket) = Incus::start(Path::new("/nonexistent"), Some(refusal));
    let mut hub = start_session(ctx(&socket, &fixture_root())).await;
    let mut open = open_screen();
    open["args"]["project"] = "media".into();
    hub.send(open).await;
    hub.next_stream().await;
    assert_eq!(
        *incus.asked_at.lock().unwrap(),
        "/1.0/instances/vm/console?project=media"
    );
}

/// Against a real QEMU, with the display options Incus gives it. It has no
/// disk but a boot sector that shows what is typed. The pieces of the picture
/// go to `$SCREEN_DIR`, if set, to look at.
///
///     QEMU=$(nix build --print-out-paths --no-link nixpkgs#qemu)/bin/qemu-system-x86_64 \
///         cargo test -p agent --test screen -- --ignored
#[tokio::test]
#[ignore = "needs QEMU"]
async fn a_real_qemu() {
    let dir = temp_dir("qemu");
    let mut disk = vec![0; 1 << 20];
    // read: ah = 0, int 16h; ah = 0eh, int 10h; jmp read
    disk[..10].copy_from_slice(&[0xb4, 0, 0xcd, 0x16, 0xb4, 0x0e, 0xcd, 0x10, 0xeb, 0xf6]);
    disk[510..512].copy_from_slice(&[0x55, 0xaa]);
    std::fs::write(dir.join("disk"), disk).unwrap();
    let spice = dir.join("qemu.spice");
    let program = std::env::var_os("QEMU").expect("set QEMU to qemu-system-x86_64");
    let _qemu = tokio::process::Command::new(program)
        .args(["-machine", "q35,accel=tcg", "-m", "64", "-nodefaults"])
        .args(["-display", "none", "-device", "virtio-vga"])
        .args(["-device", "virtio-keyboard-pci"])
        .args(["-device", "virtio-tablet-pci"])
        .args(["-trace", "input_event_*", "-D"])
        .arg(dir.join("log"))
        .arg("-drive")
        .arg(format!("file={},format=raw", dir.join("disk").display()))
        .arg("-spice")
        .arg(format!(
            "unix=on,disable-ticketing=on,addr={}",
            spice.display()
        ))
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    while UnixStream::connect(&spice).await.is_err() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Let the BIOS get to the disk.
    tokio::time::sleep(Duration::from_secs(5)).await;

    let (_, socket) = Incus::start(&spice, None);
    let mut app = App::open(&socket).await;
    let save = std::env::var_os("SCREEN_DIR").map(PathBuf::from);
    let mut count = 0;
    let mut pieces = async |app: &mut App| {
        let mut got = 0;
        while let Ok((kind, data)) = timeout(Duration::from_millis(1500), app.next()).await {
            if kind == 1 {
                println!("size {:?}", numbers::<2>(&data));
                continue;
            }
            let place = numbers::<4>(&data);
            println!("piece {place:?}, {} bytes", data.len() - 8);
            if let Some(dir) = &save {
                let [x, y, ..] = place;
                std::fs::write(dir.join(format!("{count:03}-{x}-{y}")), &data[8..]).unwrap();
            }
            count += 1;
            got += 1;
            // A cursor that blinks would never let this end.
            if got > 12 {
                break;
            }
        }
        got
    };
    assert!(pieces(&mut app).await > 0, "no picture");
    for scan in [0x23, 0x17, 0x39, 0x23, 0x1e, 0x13, 0x16] {
        app.send(1, &[1, 0, scan]).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        app.send(1, &[0, 0, scan]).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    app.send(2, &[0, 50, 0, 40, 0]).await;
    assert!(pieces(&mut app).await > 0, "nothing was typed");

    // What is down at the end doesn't stay down.
    app.send(1, &[1, 0, 0x1d]).await;
    app.send(2, &[0, 50, 0, 40, 1]).await;
    let log = async |what: &str| {
        let seen = async {
            while !std::fs::read_to_string(dir.join("log"))
                .unwrap()
                .lines()
                .any(|line| what.split('*').all(|part| line.contains(part)))
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let seen = timeout(Duration::from_secs(5), seen).await;
        seen.unwrap_or_else(|_| panic!("no {what}"));
    };
    log("input_event_btn*left*down 1").await;
    app.hub
        .send(json!({"type": "stream_close", "stream_id": 1}))
        .await;
    log("input_event_btn*left*down 0").await;
    log("input_event_key*ctrl*down 0").await;
}
