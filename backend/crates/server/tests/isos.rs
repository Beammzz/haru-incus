//! ISOs from a link or an upload, with a hand-rolled agent that keeps to
//! `docs/specs/spec-agent.md`.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, Response, StatusCode, header};
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use protocol::{AgentMsg, HubMsg, RpcError};
use serde_json::{Value, json};
use server::app::router;
use server::events::AppEvent;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

mod common;

use common::capture_logs;
use common::hub::{Hub, TestAgent, logout, res_ok};
use common::incus::{operation, sync};
use common::tls::AgentCert;

const OPERATION: &str = "/1.0/operations/0a-1b";
const TOKEN: &str = "s3cret-t0ken";
const VOLUME: &str = "/1.0/storage-pools/my%20pool/volumes/custom/debian";
/// What is free in the pool.
const FREE: u64 = 5 << 30;

struct Setup {
    hub: Hub,
    agent: TestAgent,
    base: String,
    /// What Incus says when it is asked for the volume, its drivers, and how
    /// the operation goes.
    volume: (u16, Value),
    drivers: &'static str,
    ends: (u16, Value),
}

fn missing() -> (u16, Value) {
    let body = json!({"type": "error", "error": "not found", "error_code": 404});
    (404, body)
}

async fn setup() -> Setup {
    let mut hub = Hub::new().await;
    hub.state.session_check = Duration::from_millis(100);
    let cert = AgentCert::new();
    let id = hub.host("homelab", Some(&cert)).await;
    let agent = hub.agent(&id, &cert).await;
    Setup {
        base: format!("/api/v1/hosts/{id}"),
        hub,
        agent,
        volume: missing(),
        drivers: "lxc | qemu",
        ends: operation(200, ""),
    }
}

type Answer = JoinHandle<Response<Body>>;

impl Setup {
    /// Send a request in the background.
    fn send(&self, req: axum::http::request::Builder, body: Body) -> Answer {
        let token = format!("Bearer {}", self.hub.session);
        let req = req.header(header::AUTHORIZATION, token);
        let app = router(self.hub.state.clone());
        let req = req.body(body).unwrap();
        tokio::spawn(async move { app.oneshot(req).await.unwrap() })
    }

    fn download_as(&self, body: Value) -> Answer {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("{}/isos", self.base))
            .header(header::CONTENT_TYPE, "application/json");
        self.send(req, body.to_string().into())
    }

    fn download(&self) -> Answer {
        self.download_as(json!({"pool": "my pool", "name": "debian", "url": url()}))
    }

    fn put(&self, size: Option<u64>, body: Body) -> Answer {
        let mut req = Request::builder()
            .method(Method::PUT)
            .uri(format!("{}/pools/my%20pool/isos/debian", self.base));
        if let Some(size) = size {
            req = req.header(header::CONTENT_LENGTH, size);
        }
        self.send(req, body)
    }

    async fn answer(&mut self, id: u64, args: &Value) {
        let (status, body) = match args["path"].as_str().unwrap() {
            "/1.0" => sync(json!({"environment": {"driver": self.drivers}})),
            "/1.0/warnings?recursion=1" => sync(json!([])),
            VOLUME => self.volume.clone(),
            "/1.0/storage-pools/my%20pool/resources" => {
                let total = 100u64 << 30;
                sync(json!({"space": {"used": total - FREE, "total": total}}))
            }
            "/1.0/operations/0a-1b/wait?timeout=30" => self.ends.clone(),
            _ => missing(),
        };
        let data = json!({"status": status, "body": body});
        self.agent.send(&res_ok(id, data)).await;
    }

    /// Answer what the hub asks Incus until it opens a stream.
    async fn opening(&mut self) -> (u32, String, Value) {
        loop {
            match self.agent.msg().await {
                HubMsg::Req { id, args, .. } => self.answer(id, &args).await,
                HubMsg::StreamOpen {
                    stream_id,
                    kind,
                    args,
                } => return (stream_id, kind, args),
                other => panic!("expected stream_open, got {other:?}"),
            }
        }
    }

    async fn opened(&mut self) -> u32 {
        let (stream_id, ..) = self.opening().await;
        self.agent.send(&AgentMsg::StreamOpened { stream_id }).await;
        stream_id
    }

    async fn close(&mut self, stream_id: u32, error: Option<(&str, &str)>) {
        let error = error.map(|(code, message)| RpcError {
            code: code.into(),
            message: message.into(),
        });
        let code = None;
        let close = AgentMsg::StreamClose {
            stream_id,
            code,
            error,
        };
        self.agent.send(&close).await;
    }

    async fn line(&mut self, stream_id: u32, line: Value) {
        let line = format!("{line}\n");
        self.agent.binary(stream_id, line.as_bytes()).await;
    }

    /// Answer what the hub asks Incus until the request has its answer, which
    /// is a refusal: its status, code and message.
    async fn refused(&mut self, mut answer: Answer) -> (u16, String, String) {
        let res = loop {
            tokio::select! {
                res = &mut answer => break res.unwrap(),
                msg = self.agent.msg() => match msg {
                    HubMsg::Req { id, args, .. } => self.answer(id, &args).await,
                    other => panic!("unexpected {other:?}"),
                },
            }
        };
        let status = res.status().as_u16();
        let error = json_of(res).await["error"].clone();
        let text = |key: &str| error[key].as_str().unwrap().to_owned();
        (status, text("code"), text("message"))
    }

    async fn job(&self, id: &str) -> Value {
        let (status, job) = self.hub.get(&format!("/api/v1/jobs/{id}")).await;
        assert_eq!(status, StatusCode::OK);
        job
    }

    /// Answer what the hub asks Incus until the job has ended.
    async fn finished(&mut self, id: &str) -> Value {
        for _ in 0..500 {
            let job = self.job(id).await;
            if job["state"] != "running" {
                return job;
            }
            let soon = timeout(Duration::from_millis(10), self.agent.msg()).await;
            if let Ok(HubMsg::Req { id, args, .. }) = soon {
                self.answer(id, &args).await;
            }
        }
        panic!("the job never finished");
    }

    /// The hub closes the stream of a transfer.
    async fn closed(&mut self, id: u32) {
        let closed = async {
            loop {
                match self.agent.next().await {
                    Some(Message::Text(text)) => {
                        if let HubMsg::StreamClose { stream_id } =
                            serde_json::from_str(&text).unwrap()
                        {
                            return stream_id;
                        }
                    }
                    Some(_) => {}
                    None => panic!("the link ended"),
                }
            }
        };
        let closed = timeout(Duration::from_secs(2), closed).await;
        assert_eq!(closed.expect("the stream stays open"), id);
    }
}

fn url() -> String {
    format!("https://user:{TOKEN}@mirror.example.com/{TOKEN}/debian.iso?t={TOKEN}")
}

async fn json_of(res: Response<Body>) -> Value {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

/// The id of the job that was started.
async fn accepted(answer: Answer) -> String {
    let res = answer.await.unwrap();
    let status = res.status();
    let body = json_of(res).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    body["job_id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_link_becomes_a_job() {
    let mut s = setup().await;
    let mut events = s.hub.state.changes.subscribe();
    let sum = "Ab".repeat(32);
    let answer = s.download_as(
        json!({"pool": "my pool", "name": "debian", "url": "http://192.0.2.7/x.iso", "sha256": sum}),
    );
    let (id, kind, args) = s.opening().await;
    assert_eq!(kind, "iso.download");
    assert_eq!(
        args,
        json!({"pool": "my pool", "name": "debian", "url": "http://192.0.2.7/x.iso",
            "sha256": sum.to_lowercase()})
    );
    s.agent
        .send(&AgentMsg::StreamOpened { stream_id: id })
        .await;
    let job = accepted(answer).await;
    let running = s.job(&job).await;
    assert_eq!(running["kind"], "iso.download");
    assert_eq!(running["target"], "debian");
    assert_eq!(running.get("progress"), None);

    // A line may come in parts, and with the start of the next.
    let first = b"{\"done\": 0, \"total\": 1000}\n{\"done\": 400, ";
    s.agent.binary(id, first).await;
    s.agent.binary(id, b"\"total\": 1000}\n").await;
    let progress = |event: AppEvent| match event {
        AppEvent::JobUpdated { job } => Some(serde_json::to_value(&job).unwrap()),
        _ => None,
    };
    let at_400 = async {
        loop {
            let job = progress(events.recv().await.unwrap());
            if job.is_some_and(|j| j["progress"] == json!({"done": 400, "total": 1000})) {
                return;
            }
        }
    };
    timeout(Duration::from_secs(5), at_400)
        .await
        .expect("no progress");
    assert_eq!(s.job(&job).await["progress"]["done"], 400);

    s.ends = operation(103, "");
    s.line(id, json!({"operation": OPERATION})).await;
    s.close(id, None).await;
    // Not before Incus has moved it into the pool.
    for _ in 0..3 {
        loop {
            if let HubMsg::Req { id, args, .. } = s.agent.msg().await {
                assert!(args["path"].as_str().unwrap().starts_with(OPERATION));
                s.answer(id, &args).await;
                break;
            }
        }
        assert_eq!(s.job(&job).await["state"], "running");
    }
    s.ends = operation(200, "");
    let job = s.finished(&job).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job.get("progress"), None);
}

#[tokio::test]
async fn the_url_is_nowhere() {
    let log = capture_logs();
    let mut s = setup().await;
    let answer = s.download();
    let (id, _, args) = s.opening().await;
    assert_eq!(args["url"], url());
    s.agent
        .send(&AgentMsg::StreamOpened { stream_id: id })
        .await;
    let job = accepted(answer).await;
    s.close(id, Some(("download_failed", "the server answered 403")))
        .await;
    let job = s.finished(&job).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "the server answered 403");
    let (_, tasks) = s.hub.get("/api/v1/tasks").await;
    assert_eq!(tasks["tasks"][0]["kind"], "iso.download");
    // And a link that isn't taken.
    let bad = json!({"pool": "my pool", "name": "debian", "url": format!("ftp://{TOKEN}/")});
    let answer = s.download_as(bad);
    let refused = s.refused(answer).await;
    assert_eq!(refused.0, 400);
    let log = log.text();
    assert!(log.contains("iso.download"), "{log}");
    for text in [job.to_string(), tasks.to_string(), refused.2, log] {
        assert!(!text.contains(TOKEN), "{text}");
        assert!(!text.contains("mirror.example.com"), "{text}");
    }
}

#[tokio::test]
async fn what_a_link_must_be() {
    let mut s = setup().await;
    let good = json!({"pool": "my pool", "name": "debian", "url": "http://192.0.2.7/x.iso"});
    for (key, bad) in [
        ("pool", json!("")),
        ("name", json!("a/b")),
        ("url", json!("x.iso")),
        ("url", json!("file:///etc/passwd")),
        ("sha256", json!("abc")),
        ("sha256", json!("g".repeat(64))),
    ] {
        let mut body = good.clone();
        body[key] = bad;
        let answer = s.download_as(body);
        let (status, code, message) = s.refused(answer).await;
        assert_eq!((status, code.as_str()), (400, "bad_request"));
        assert!(message.starts_with(key), "{message}");
    }
}

#[tokio::test]
async fn an_upload_answers_with_a_job() {
    let mut s = setup().await;
    let file = Bytes::from(vec![7; 100_000]);
    let answer = s.put(Some(100_000), Body::from(file.clone()));
    let (id, kind, args) = s.opening().await;
    assert_eq!(kind, "iso.upload");
    assert_eq!(
        args,
        json!({"pool": "my pool", "name": "debian", "size": 100_000})
    );
    s.agent
        .send(&AgentMsg::StreamOpened { stream_id: id })
        .await;
    let (mut got, mut answers) = (Vec::new(), Vec::new());
    while got.len() < file.len() {
        let bytes = s.agent.next_binary().await.1;
        answers.extend((bytes.len() as u32).to_be_bytes());
        got.extend(bytes);
    }
    assert!(got == file);
    // Incus has nothing to move yet.
    assert!(!answer.is_finished());
    // The last answer and the line after it may come as one, cut anywhere.
    answers.extend(format!("{}\n", json!({"operation": OPERATION})).bytes());
    let cut = answers.len() - 20;
    s.agent.binary(id, &answers[..cut]).await;
    s.agent.binary(id, &answers[cut..]).await;
    s.close(id, None).await;
    let job = accepted(answer).await;
    s.ends = operation(400, "no space left on device");
    let job = s.finished(&job).await;
    assert_eq!(job["kind"], "iso.import");
    assert_eq!(job["target"], "debian");
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "no space left on device");
}

#[tokio::test]
async fn an_upload_says_why_it_failed() {
    let mut s = setup().await;
    for (code, message, status, want) in [
        ("not_iso", "this isn't an ISO", 400, "bad_request"),
        ("no_space", "only 3 MiB free", 400, "bad_request"),
        ("incus_error", "quota", 502, "incus_error"),
        ("incus_unavailable", "gone", 502, "agent_error"),
        ("busy", "", 503, "busy"),
    ] {
        let answer = s.put(Some(5), Body::from("hello"));
        let (id, ..) = s.opening().await;
        s.close(id, Some((code, message))).await;
        let (got, code, text) = s.refused(answer).await;
        assert_eq!((got, code.as_str()), (status, want));
        if status != 503 {
            assert_eq!(text, message);
        }
    }
    // Nothing of an operation.
    let answer = s.put(Some(5), Body::from("hello"));
    let id = s.opened().await;
    s.agent.next_binary().await;
    s.agent.binary(id, &5u32.to_be_bytes()).await;
    s.close(id, None).await;
    let res = answer.await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn without_a_length() {
    let mut s = setup().await;
    let answer = s.put(None, Body::from("hello"));
    let (status, code, _) = s.refused(answer).await;
    assert_eq!((status, code.as_str()), (411, "length_required"));
}

#[tokio::test]
async fn a_name_that_is_taken() {
    let mut s = setup().await;
    s.volume = sync(json!({"name": "debian", "content_type": "iso"}));
    for answer in [s.download(), s.put(Some(5), Body::from("hello"))] {
        let (status, code, message) = s.refused(answer).await;
        assert_eq!((status, code.as_str()), (409, "conflict"));
        assert!(message.contains("`debian`"), "{message}");
    }
}

#[tokio::test]
async fn no_room() {
    let mut s = setup().await;
    // Said before the agent gets any of it.
    let answer = s.put(Some(FREE + 1), Body::from("some"));
    let (status, code, message) = s.refused(answer).await;
    assert_eq!((status, code.as_str()), (400, "bad_request"));
    assert!(message.contains("5120 MiB free"), "{message}");

    // A link's size is only known once the host has asked for it.
    let answer = s.download();
    let id = s.opened().await;
    let job = accepted(answer).await;
    s.line(id, json!({"done": 0, "total": FREE + 1})).await;
    s.closed(id).await;
    let job = s.finished(&job).await;
    let message = job["message"].as_str().unwrap();
    assert!(message.contains("5120 MiB free"), "{message}");
}

#[tokio::test]
async fn a_host_without_vms() {
    let mut s = setup().await;
    s.drivers = "lxc";
    for answer in [s.download(), s.put(Some(5), Body::from("hello"))] {
        let (status, code, message) = s.refused(answer).await;
        assert_eq!((status, code.as_str()), (400, "bad_request"));
        assert_eq!(message, "This host can't run VMs");
    }
}

#[tokio::test]
async fn an_unknown_pool() {
    let mut s = setup().await;
    let body = json!({"pool": "other", "name": "debian", "url": "http://192.0.2.7/x.iso"});
    let answer = s.download_as(body);
    let (status, _, message) = s.refused(answer).await;
    assert_eq!((status, message.as_str()), (404, "no such pool"));
}

#[tokio::test]
async fn an_old_agent() {
    let mut s = setup().await;
    for upload in [false, true] {
        let answer = match upload {
            true => s.put(Some(5), Body::from("hello")),
            false => s.download(),
        };
        let (id, ..) = s.opening().await;
        s.close(id, Some(("unknown_kind", "unknown stream kind")))
            .await;
        let (status, code, message) = s.refused(answer).await;
        assert_eq!((status, code.as_str()), (409, "agent_too_old"));
        assert_eq!(message, "update incus-ui on this host first");
    }
}

#[tokio::test]
async fn a_lost_link_fails_the_download() {
    let mut s = setup().await;
    let answer = s.download();
    let id = s.opened().await;
    let job = accepted(answer).await;
    s.line(id, json!({"done": 0, "total": 1000})).await;
    s.agent.ws.close(None).await.unwrap();
    let ended = async {
        loop {
            let job = s.job(&job).await;
            if job["state"] != "running" {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let job = timeout(Duration::from_secs(5), ended).await.unwrap();
    assert_eq!(job["state"], "failure");
    let message = job["message"].as_str().unwrap();
    assert!(message.contains("not connected"), "{message}");
}

/// The other way round for an upload: see below.
#[tokio::test]
async fn signing_out_does_not_stop_a_download() {
    let mut s = setup().await;
    let answer = s.download();
    let id = s.opened().await;
    let job = accepted(answer).await;
    logout(&s.hub, &s.hub.session).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    s.line(id, json!({"operation": OPERATION})).await;
    s.close(id, None).await;
    let state = &s.hub.state;
    assert!(state.jobs.get(&job).unwrap().finished_at.is_none());
    let HubMsg::Req { id, args, .. } = s.agent.msg().await else {
        panic!("the stream was closed");
    };
    s.answer(id, &args).await;
    let done = || s.hub.state.jobs.get(&job).unwrap().status == server::jobs::JobStatus::Success;
    common::hub::wait_until(done).await;
}

#[tokio::test]
async fn sign_out_ends_the_upload() {
    let mut s = setup().await;
    // It never comes to its end by itself.
    let first = stream::iter([Ok::<_, std::io::Error>(Bytes::from("part"))]);
    let body = Body::from_stream(first.chain(stream::pending()));
    let answer = s.put(Some(1000), body);
    let id = s.opened().await;
    assert_eq!(s.agent.next_binary().await, (id, b"part".to_vec()));
    logout(&s.hub, &s.hub.session).await;
    s.closed(id).await;
    let (_, jobs) = s.hub.get("/api/v1/tasks").await;
    assert_eq!(jobs["error"]["code"], "unauthorized");
    assert!(s.hub.state.jobs.all().is_empty());
    drop(answer);
}
