//! Shells and consoles of instances: an Incus exec or console operation,
//! whose `0` (data) and `control` sockets are relayed to a stream.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hyper::Method;
use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use crate::incus::{Incus, err, instance_path, parse, plain_name};
use crate::streams::{Input, StreamEnd, StreamIo};

/// Saying goodbye on a socket must finish within this; then it is just dropped.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Deserialize)]
struct ExecArgs {
    project: Option<String>,
    instance: String,
    command: Vec<String>,
    cols: u16,
    rows: u16,
}

#[derive(Deserialize)]
struct ConsoleArgs {
    project: Option<String>,
    instance: String,
    cols: u16,
    rows: u16,
    force: bool,
}

/// Stream kind `incus.exec {project?, instance, command, cols, rows}`: run
/// `command` on a terminal in the instance.
pub async fn exec(incus: &Incus, args: Value, io: StreamIo) -> StreamEnd {
    let args: ExecArgs = match parse(args) {
        Ok(args) => args,
        Err(e) => return e.into(),
    };
    let body = json!({
        "command": args.command,
        "wait-for-websocket": true,
        "interactive": true,
        "width": args.cols,
        "height": args.rows,
        "environment": {"TERM": "xterm-256color"},
    });
    let path = instance_path(args.project.as_deref(), &args.instance, "exec");
    run(incus, path, Kind::Exec, body, io).await
}

/// Stream kind `incus.console {project?, instance, cols, rows, force}`: the
/// instance's text console. `force` takes it over from whoever has it open.
pub async fn console(incus: &Incus, args: Value, io: StreamIo) -> StreamEnd {
    let args: ConsoleArgs = match parse(args) {
        Ok(args) => args,
        Err(e) => return e.into(),
    };
    let body = json!({
        "type": "console",
        "force": args.force,
        "width": args.cols,
        "height": args.rows,
    });
    let path = instance_path(args.project.as_deref(), &args.instance, "console");
    run(incus, path, Kind::Console, body, io).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Exec,
    Console,
}

async fn run(
    incus: &Incus,
    path: Result<String, RpcError>,
    kind: Kind,
    body: Value,
    io: StreamIo,
) -> StreamEnd {
    let path = match path {
        Ok(path) => path,
        Err(e) => return e.into(),
    };
    tokio::select! {
        biased;
        // Dropping the relay drops both sockets, wherever it is. It must be both:
        // without `0` alone the shell lives on. No goodbye, it could get stuck.
        () = io.output.closed() => StreamEnd::default(),
        end = relay(incus, kind, &path, body, io) => end.unwrap_or_else(StreamEnd::from),
    }
}

/// Start the operation at `path`, relay its sockets, and see how it ended.
async fn relay(
    incus: &Incus,
    kind: Kind,
    path: &str,
    body: Value,
    mut io: StreamIo,
) -> Result<StreamEnd, RpcError> {
    let operation = Operation::start(incus, path, body).await?;
    // Together: Incus gives up unless both are connected within 10 s.
    let sockets = tokio::try_join!(
        incus.websocket(&operation.data),
        incus.websocket(&operation.control)
    );
    let (data, control) = match sockets {
        Ok(sockets) => sockets,
        Err(e) => {
            // The operation may have failed already, and knows better why.
            let ended = operation.wait(incus).await?;
            ended.failure()?;
            return Err(err("incus_error", format!("{e:#}")));
        }
    };
    let (mut data_tx, mut data_rx) = data.split();
    let (mut control_tx, mut control_rx) = control.split();
    if io.output.opened().await.is_err() {
        return Ok(StreamEnd::default());
    }

    let mut any_output = false;
    let output = async {
        while let Some(Ok(msg)) = data_rx.next().await {
            match msg {
                Message::Binary(bytes) => {
                    any_output |= !bytes.is_empty();
                    if io.output.data(&bytes).await.is_err() {
                        break;
                    }
                }
                // An empty text frame marks the end of the output.
                Message::Text(t) if t.is_empty() => break,
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    let input = async {
        while let Some(input) = io.input.recv().await {
            // An error means that the socket is closing, which `output` sees as the end.
            match input {
                Input::Resize { cols, rows } => {
                    let _ = control_tx.send(resize(cols, rows)).await;
                }
                Input::Data(bytes) => {
                    // Always binary: a text frame ends the shell's input.
                    let mut sent = data_tx.send(Message::binary(bytes));
                    // A program that doesn't read can still be resized.
                    loop {
                        tokio::select! {
                            _ = &mut sent => break,
                            (cols, rows) = io.input.resized() => {
                                let _ = control_tx.send(resize(cols, rows)).await;
                            }
                        }
                    }
                }
            }
        }
        std::future::pending::<()>().await
    };
    // Read too, so that pings on it are answered.
    let control = async {
        while let Some(Ok(_)) = control_rx.next().await {}
        std::future::pending::<()>().await
    };
    // Side by side: a program that doesn't read its input can still print.
    tokio::select! {
        () = output => {}
        () = input => {}
        () = control => {}
    }

    // Until `0` is closed the operation stays `Running`; `control` must outlive
    // it, since closing that kills what still runs.
    close(data_tx, data_rx).await;
    let ended = operation.wait(incus).await?;
    match ended.code {
        // Not found or not executable, and it said nothing: there was no shell to say it.
        Some(126 | 127) if !any_output => {
            Err(err("no_shell", "there is no shell in this instance"))
        }
        // -1 with an error: Incus couldn't start it, and the error says why.
        Some(code) if code >= 0 || ended.error.is_empty() => Ok(StreamEnd {
            code: Some(code),
            error: None,
        }),
        _ => {
            ended.failure()?;
            match kind {
                Kind::Console => Ok(StreamEnd::default()),
                Kind::Exec => Err(err("incus_error", "Incus gave no exit code")),
            }
        }
    }
}

fn resize(cols: u16, rows: u16) -> Message {
    let args = json!({"width": cols.to_string(), "height": rows.to_string()});
    Message::text(json!({"command": "window-resize", "args": args}).to_string())
}

type Socket = WebSocketStream<UnixStream>;

/// Close a socket: a Close frame if it can still be sent, then the connection.
async fn close(
    mut tx: futures_util::stream::SplitSink<Socket, Message>,
    rx: futures_util::stream::SplitStream<Socket>,
) {
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, tx.close()).await;
    drop((tx, rx));
}

/// A started operation of class `websocket`.
pub(crate) struct Operation {
    id: String,
    /// Paths of its two sockets. They hold secrets: never log them.
    pub(crate) data: String,
    pub(crate) control: String,
}

impl Operation {
    pub(crate) async fn start(
        incus: &Incus,
        path: &str,
        body: Value,
    ) -> Result<Operation, RpcError> {
        let (status, reply) = incus.call(Method::POST, path, Some(body)).await?;
        if status >= 400 {
            return Err(refusal(status, &reply));
        }
        let operation = &reply["metadata"];
        let fds = &operation["metadata"]["fds"];
        let (Some(id), Some(data), Some(control)) = (
            operation["id"].as_str().filter(|id| plain_name(id)),
            fds["0"].as_str(),
            fds["control"].as_str(),
        ) else {
            return Err(err("incus_error", "Incus gave no sockets to connect to"));
        };
        let socket = |secret| format!("/1.0/operations/{id}/websocket?secret={secret}");
        Ok(Operation {
            id: id.to_owned(),
            data: socket(data),
            control: socket(control),
        })
    }

    /// How it ended. Ask at once: Incus forgets it 5 s after its end.
    async fn wait(&self, incus: &Incus) -> Result<Ended, RpcError> {
        let path = format!("/1.0/operations/{}/wait?timeout=5", self.id);
        let (status, reply) = incus.call(Method::GET, &path, None).await?;
        if status >= 400 {
            return Err(err("incus_error", error_text(status, &reply)));
        }
        let operation = &reply["metadata"];
        Ok(Ended {
            code: operation["metadata"]["return"].as_i64().map(|c| c as i32),
            error: operation["err"].as_str().unwrap_or_default().to_owned(),
        })
    }
}

struct Ended {
    code: Option<i32>,
    /// Empty if it didn't fail.
    error: String,
}

impl Ended {
    fn failure(&self) -> Result<(), RpcError> {
        if self.error.is_empty() {
            return Ok(());
        }
        let code = if lacks_agent(&self.error) {
            "agent_unavailable"
        } else {
            "incus_error"
        };
        Err(err(code, self.error.clone()))
    }
}

/// The error for a refused exec, console or file connection.
pub(crate) fn refusal(status: u16, reply: &Value) -> RpcError {
    let text = error_text(status, reply);
    let code = match status {
        400 if text.contains("is not running") || text.contains("is frozen") => "not_running",
        404 => "not_found",
        _ if lacks_agent(&text) => "agent_unavailable",
        500 if text.contains("Force is required to take it over") => "console_busy",
        _ => "incus_error",
    };
    if code == "console_busy" {
        // Incus has one place for both.
        let text = "The console is open elsewhere; in a VM that can also be its screen. Taking over \
                    closes it there.";
        return err(code, text);
    }
    err(code, text)
}

/// Whether Incus's error says that a VM has no running `incus-agent`.
fn lacks_agent(error: &str) -> bool {
    [
        "VM agent isn't currently running",
        "Failed to connect to the agent",
    ]
    .iter()
    .any(|text| error.contains(text))
}

fn error_text(status: u16, reply: &Value) -> String {
    match reply["error"].as_str() {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => format!("Incus answered {status}"),
    }
}
