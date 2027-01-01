//! A headless Chrome driven by its own debugging protocol: finds what the web
//! app shows by the names a screen reader gets, and clicks and types there as
//! its user would.

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const PATIENCE: Duration = Duration::from_secs(30);

/// Flutter draws on a canvas and makes its accessibility tree once asked to.
/// Gives the middle of the last element called `name`, if it is on the page:
/// the last, as a dialog comes after the page below it.
const FIND: &str = r#"(name, exact) => {
    document.querySelector('flt-semantics-placeholder')?.click();
    const all = [...document.querySelectorAll(
        'flt-semantics, flt-semantics input, flt-semantics span')];
    const names = (e) => [e.getAttribute('aria-label'), e.textContent]
        .flatMap((t) => (t ?? '').split('\n')).map((t) => t.trim());
    const fits = all.filter((e) => names(e).some(
        (t) => exact ? t === name : t.includes(name)));
    const e = fits.filter((e) => !fits.some((o) => o !== e && e.contains(o))).pop();
    if (!e) return null;
    const box = e.getBoundingClientRect();
    return [box.x + box.width / 2, box.y + box.height / 2];
}"#;

pub struct Chrome {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    /// What the page logged, for the message of a failure.
    console: Vec<String>,
    _process: Child,
}

impl Chrome {
    /// Opens `url` in the browser that `CHROME` names, with a new profile.
    pub async fn open(profile: &Path, url: &str) -> Chrome {
        let program = std::env::var("CHROME").expect("CHROME: the path of a Chrome or Chromium");
        let process = Command::new(program)
            .args(["--headless=new", "--no-sandbox", "--no-first-run"])
            .args(["--disable-dev-shm-usage", "--window-size=1400,1000"])
            // Nothing but the hub: it must work with no internet.
            .args(["--proxy-server=127.0.0.1:1", "--remote-debugging-port=0"])
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("starting CHROME");
        let deadline = Instant::now() + PATIENCE;
        let target = loop {
            if let Some(target) = page_target(profile).await {
                break target;
            }
            assert!(Instant::now() < deadline, "Chrome doesn't start");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let (ws, _) = tokio_tungstenite::connect_async(target).await.unwrap();
        let mut chrome = Chrome {
            ws,
            next_id: 0,
            console: Vec::new(),
            _process: process,
        };
        chrome.call("Runtime.enable", json!({})).await;
        chrome.call("Log.enable", json!({})).await;
        chrome.call("Page.navigate", json!({ "url": url })).await;
        chrome
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let msg = json!({"id": self.next_id, "method": method, "params": params});
        self.ws
            .send(Message::text(msg.to_string()))
            .await
            .expect("Chrome is gone");
        loop {
            let msg = self.ws.next().await.expect("Chrome is gone").unwrap();
            let Message::Text(text) = msg else { continue };
            let msg: Value = serde_json::from_str(&text).unwrap();
            if msg["id"] == self.next_id {
                assert!(msg["error"].is_null(), "{method}: {msg}");
                return msg["result"].clone();
            }
            let logs = [
                "Runtime.exceptionThrown",
                "Runtime.consoleAPICalled",
                "Log.entryAdded",
            ];
            if logs.contains(&msg["method"].as_str().unwrap_or("")) {
                self.console.push(msg["params"].to_string());
            }
        }
    }

    async fn eval(&mut self, script: &str) -> Value {
        let params = json!({"expression": script, "returnByValue": true});
        self.call("Runtime.evaluate", params).await["result"]["value"].take()
    }

    /// Waits for `name`, and until it has stopped moving.
    async fn find(&mut self, name: &str, exact: bool) -> Value {
        let script = format!("({FIND})({}, {exact})", json!(name));
        let deadline = Instant::now() + PATIENCE;
        let mut before = Value::Null;
        loop {
            let at = self.eval(&script).await;
            if !at.is_null() && at == before {
                return at;
            }
            before = at;
            if Instant::now() > deadline {
                let page = self.eval("document.body.innerText").await;
                let html = self.eval("document.body.outerHTML.slice(0, 6000)").await;
                let console = self.console.join("\n");
                panic!("no {name:?} on the page.\n{page}\n{html}\nconsole:\n{console}");
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    /// Waits until the page shows `text`, perhaps among more.
    pub async fn see(&mut self, text: &str) {
        self.find(text, false).await;
    }

    pub async fn click(&mut self, name: &str) {
        let at = self.find(name, true).await;
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            let button = if kind == "mouseMoved" { "none" } else { "left" };
            let params = json!({"type": kind, "x": at[0], "y": at[1],
                "button": button, "clickCount": 1});
            self.call("Input.dispatchMouseEvent", params).await;
        }
    }

    pub async fn type_in(&mut self, field: &str, text: &str) {
        self.click(field).await;
        // The field takes the focus in the frame after the click.
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.call("Input.insertText", json!({ "text": text })).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The debugging URL of the browser's page, once it listens.
async fn page_target(profile: &Path) -> Option<String> {
    let port = std::fs::read_to_string(profile.join("DevToolsActivePort")).ok()?;
    let url = format!("http://127.0.0.1:{}/json/list", port.lines().next()?);
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let text = http.get(url).send().await.ok()?.text().await.ok()?;
    let targets: Vec<Value> = serde_json::from_str(&text).ok()?;
    let page = targets.iter().find(|t| t["type"] == "page")?;
    page["webSocketDebuggerUrl"].as_str().map(str::to_owned)
}
