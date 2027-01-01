//! Cross-host instance migration (`POST .../instances/{name}/migrate`) across
//! two connected test agents.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use protocol::{AgentMsg, HubMsg, RpcError};
use serde_json::{Value, json};
use server::rdp::store;
use tokio::task::JoinHandle;
use tokio::time::timeout;

mod common;

use common::hub::{Hub, TestAgent};
use common::incus::{operation, sync};
use common::tls::AgentCert;

const OP: &str = "/1.0/operations/op1";

/// What goes wrong on the way.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    None,
    /// The export ends with this error after its first piece.
    Export(&'static str),
    ExportEmpty,
    /// The source's link drops after the first piece.
    SourceGone,
    DeleteRefused,
    /// The import ends with this error at its first piece.
    Import(&'static str),
    ImportClosed,
    ImportMiscounts,
    /// The destination's link drops at the first piece.
    DestinationGone,
    /// The import ends without naming Incus's operation.
    NoOperation,
    OperationFails,
    CleanRefused,
}

fn refused(message: &str) -> (u16, Value) {
    (
        500,
        json!({"type": "error", "error": message, "error_code": 500}),
    )
}

struct TwoHosts {
    hub: Hub,
    src_id: String,
    dst_id: String,
    src_task: JoinHandle<()>,
    dst_task: JoinHandle<()>,
    src_deleted: Arc<Mutex<bool>>,
    dst_imported: Arc<Mutex<Vec<u8>>>,
    dst_patched: Arc<Mutex<Option<Value>>>,
    /// What the source was asked to export.
    exported: Arc<Mutex<Option<Value>>>,
}

impl Drop for TwoHosts {
    fn drop(&mut self) {
        self.src_task.abort();
        self.dst_task.abort();
    }
}

fn spawn_src_agent(
    mut agent: TestAgent,
    src_status: &'static str,
    fault: Fault,
    sibling: Option<(&'static str, &'static str)>,
    src_deleted: Arc<Mutex<bool>>,
    exported: Arc<Mutex<Option<Value>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let msg = agent.msg().await;
            match msg {
                HubMsg::Req { id, op, args } => {
                    assert_eq!(op, "incus.request");
                    let method = args["method"].as_str().unwrap_or("");
                    let path = args["path"].as_str().unwrap_or("");
                    let (status, body) = match (method, path) {
                        ("GET", "/1.0/instances/web") => sync(json!({
                            "name": "web",
                            "status": src_status,
                            "config": {"user.incusui.image": "nginx:latest"},
                            "devices": {},
                        })),
                        ("DELETE", "/1.0/instances/web") if fault == Fault::DeleteRefused => {
                            refused("the instance is busy")
                        }
                        ("DELETE", "/1.0/instances/web") => {
                            *src_deleted.lock().unwrap() = true;
                            (
                                202,
                                json!({"type": "async", "operation": OP, "metadata": {}}),
                            )
                        }
                        ("GET", p) if p.starts_with(OP) => operation(200, ""),
                        ("GET", p) if sibling.is_some_and(|(s, _)| p.ends_with(s)) => {
                            let (name, mark) = sibling.unwrap();
                            sync(json!({"name": name, "config": {mark: "web"}}))
                        }
                        _ => (
                            404,
                            json!({"type": "error", "error": "not found", "error_code": 404}),
                        ),
                    };
                    agent
                        .send(&AgentMsg::Res {
                            id,
                            ok: true,
                            data: Some(json!({"status": status, "body": body})),
                            error: None,
                        })
                        .await;
                }
                HubMsg::StreamOpen {
                    stream_id,
                    kind,
                    args,
                } => {
                    assert_eq!(kind, "backup.export");
                    *exported.lock().unwrap() = Some(args);
                    agent.send(&AgentMsg::StreamOpened { stream_id }).await;
                    if fault != Fault::ExportEmpty {
                        agent.binary(stream_id, b"chunk-one-").await;
                    }
                    if fault == Fault::SourceGone {
                        return;
                    }
                    if let Fault::Export(msg) = fault {
                        agent
                            .send(&AgentMsg::StreamClose {
                                stream_id,
                                code: None,
                                error: Some(RpcError {
                                    code: "incus_error".into(),
                                    message: msg.into(),
                                }),
                            })
                            .await;
                    } else {
                        if fault != Fault::ExportEmpty {
                            agent.binary(stream_id, b"chunk-two").await;
                        }
                        agent
                            .send(&AgentMsg::StreamClose {
                                stream_id,
                                code: None,
                                error: None,
                            })
                            .await;
                    }
                }
                HubMsg::StreamAck { .. } | HubMsg::StreamClose { .. } => {}
                other => panic!("unexpected src msg: {other:?}"),
            }
        }
    })
}

fn spawn_dst_agent(
    mut agent: TestAgent,
    fault: Fault,
    dst_imported: Arc<Mutex<Vec<u8>>>,
    dst_patched: Arc<Mutex<Option<Value>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut created = false;
        let mut import_stream: Option<u32> = None;
        loop {
            if let Some(stream_id) = import_stream {
                let (sid, bytes) = agent.next_binary().await;
                assert_eq!(sid, stream_id);
                if bytes.is_empty() {
                    created = true;
                    let named = fault != Fault::NoOperation;
                    let line = format!("{{\"operation\":\"{OP}\"}}\n");
                    if named {
                        agent.binary(stream_id, line.as_bytes()).await;
                    }
                    agent
                        .send(&AgentMsg::StreamClose {
                            stream_id,
                            code: None,
                            error: None,
                        })
                        .await;
                    import_stream = None;
                } else {
                    let error = match fault {
                        Fault::DestinationGone => return,
                        Fault::Import(message) => Some(RpcError {
                            code: "incus_error".into(),
                            message: message.into(),
                        }),
                        _ => None,
                    };
                    if error.is_some() || fault == Fault::ImportClosed {
                        agent
                            .send(&AgentMsg::StreamClose {
                                stream_id,
                                code: None,
                                error,
                            })
                            .await;
                        // What was under way is not for anyone any more.
                        import_stream = None;
                        continue;
                    }
                    let len = bytes.len() as u32 + u32::from(fault == Fault::ImportMiscounts);
                    dst_imported.lock().unwrap().extend_from_slice(&bytes);
                    agent.binary(stream_id, &len.to_be_bytes()).await;
                }
                continue;
            }
            let msg = agent.msg().await;
            match msg {
                HubMsg::Req { id, op, args } => {
                    assert_eq!(op, "incus.request");
                    let method = args["method"].as_str().unwrap_or("");
                    let path = args["path"].as_str().unwrap_or("");
                    let (status, body) = match (method, path) {
                        ("GET", "/1.0/storage-pools/default/resources") => sync(json!({
                            "space": {"total": 10_000_000_000u64, "used": 1_000_000u64}
                        })),
                        ("GET", "/1.0/instances/web") | ("GET", "/1.0/instances/web-copy") => {
                            if created {
                                sync(json!({
                                    "name": path.rsplit('/').next().unwrap(),
                                    "status": "Stopped",
                                    "config": {
                                        "user.incusui.image": "nginx:latest",
                                        "boot.autostart": "true",
                                    },
                                    "devices": {},
                                    "expanded_devices": {},
                                }))
                            } else {
                                (
                                    404,
                                    json!({"type": "error", "error": "Instance not found", "error_code": 404}),
                                )
                            }
                        }
                        ("GET", "/1.0/instances/taken") => sync(json!({"name": "taken"})),
                        ("GET", "/1.0/instances?recursion=1&all-projects=true") => sync(json!([])),
                        ("PATCH", _) if fault == Fault::CleanRefused => refused("no"),
                        ("PATCH", "/1.0/instances/web") | ("PATCH", "/1.0/instances/web-copy") => {
                            *dst_patched.lock().unwrap() = Some(args["body"].clone());
                            (
                                202,
                                json!({"type": "async", "operation": OP, "metadata": {}}),
                            )
                        }
                        ("GET", p) if p.starts_with(OP) && fault == Fault::OperationFails => {
                            operation(400, "no space left")
                        }
                        ("GET", p) if p.starts_with(OP) => operation(200, ""),
                        _ => (
                            404,
                            json!({"type": "error", "error": "not found", "error_code": 404}),
                        ),
                    };
                    agent
                        .send(&AgentMsg::Res {
                            id,
                            ok: true,
                            data: Some(json!({"status": status, "body": body})),
                            error: None,
                        })
                        .await;
                }
                HubMsg::StreamOpen {
                    stream_id,
                    kind,
                    args,
                } => {
                    assert_eq!(kind, "backup.import");
                    assert!(args.get("size").is_none());
                    agent.send(&AgentMsg::StreamOpened { stream_id }).await;
                    import_stream = Some(stream_id);
                }
                HubMsg::StreamAck { .. } | HubMsg::StreamClose { .. } => {}
                other => panic!("unexpected dst msg: {other:?}"),
            }
        }
    })
}

async fn setup(src_status: &'static str, fault: Fault) -> TwoHosts {
    setup_with(src_status, fault, None).await
}

/// [`setup`] with another instance on the source: its name, and the mark that
/// says it belongs to `web`.
async fn setup_with(
    src_status: &'static str,
    fault: Fault,
    sibling: Option<(&'static str, &'static str)>,
) -> TwoHosts {
    let hub = Hub::new().await;
    let src_cert = AgentCert::new();
    let dst_cert = AgentCert::new();
    let src_id = hub.host("host-a", Some(&src_cert)).await;
    let dst_id = hub.host("host-b", Some(&dst_cert)).await;
    let src_agent = hub.agent(&src_id, &src_cert).await;
    let dst_agent = hub.agent(&dst_id, &dst_cert).await;

    let src_deleted = Arc::new(Mutex::new(false));
    let dst_imported = Arc::new(Mutex::new(Vec::new()));
    let dst_patched = Arc::new(Mutex::new(None));
    let exported = Arc::new(Mutex::new(None));

    let src_task = spawn_src_agent(
        src_agent,
        src_status,
        fault,
        sibling,
        Arc::clone(&src_deleted),
        Arc::clone(&exported),
    );
    let dst_task = spawn_dst_agent(
        dst_agent,
        fault,
        Arc::clone(&dst_imported),
        Arc::clone(&dst_patched),
    );

    TwoHosts {
        hub,
        src_id,
        dst_id,
        src_task,
        dst_task,
        src_deleted,
        dst_imported,
        dst_patched,
        exported,
    }
}

/// How many `.rdp` files are saved for `web` on the source.
async fn rdp_files(t: &TwoHosts) -> usize {
    let list = store::list_tokens(&t.hub.state.db, &t.src_id, "default", "web");
    list.await.unwrap().len()
}

async fn save_rdp_file(t: &TwoHosts) {
    let db = &t.hub.state.db;
    store::create_saved_token(db, &t.src_id, "default", "web", 3389, "a", 0, None)
        .await
        .unwrap();
}

async fn post_migrate(t: &TwoHosts, body: Value) -> (StatusCode, Value) {
    let path = format!("/api/v1/hosts/{}/instances/web/migrate", t.src_id);
    t.hub
        .request(Method::POST, &path, Some(&t.hub.session), &[], Some(body))
        .await
}

async fn wait_job(hub: &Hub, id: &str) -> Value {
    let deadline = Duration::from_secs(5);
    timeout(deadline, async {
        loop {
            let (status, job) = hub.get(&format!("/api/v1/jobs/{id}")).await;
            assert_eq!(status, StatusCode::OK, "{job}");
            if job["state"] != "running" {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("job did not finish")
}

#[tokio::test]
async fn copy_across_hosts_streams_archive_and_cleans_destination() {
    let t = setup("Running", Fault::None).await;
    save_rdp_file(&t).await;
    let (status, reply) = post_migrate(
        &t,
        json!({
            "target_host": t.dst_id,
            "to": "web-copy",
            "pool": "default",
            "snapshots": true,
            "delete_source": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = wait_job(&t.hub, reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], "instance.migrate");
    assert_eq!(*t.dst_imported.lock().unwrap(), b"chunk-one-chunk-two");
    assert!(!*t.src_deleted.lock().unwrap());
    let exported = t.exported.lock().unwrap().clone();
    assert_eq!(exported, Some(json!({"name": "web", "snapshots": true})));
    // The source is still there, and so is the way in to it.
    assert_eq!(rdp_files(&t).await, 1);
    let patched = t.dst_patched.lock().unwrap().clone().expect("cleaned up");
    assert_eq!(patched["config"]["boot.autostart"], "false");
    assert_eq!(patched["config"]["user.incusui.image"], "");
}

#[tokio::test]
async fn move_across_hosts_deletes_stopped_source_after_import() {
    let t = setup("Stopped", Fault::None).await;
    save_rdp_file(&t).await;
    let mut revoked = t.hub.state.rdp.subscribe_revokes();
    let (status, reply) = post_migrate(
        &t,
        json!({
            "target_host": t.dst_id,
            "pool": "default",
            "delete_source": true,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = wait_job(&t.hub, reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(*t.dst_imported.lock().unwrap(), b"chunk-one-chunk-two");
    assert!(*t.src_deleted.lock().unwrap());
    let exported = t.exported.lock().unwrap().clone();
    assert_eq!(exported, Some(json!({"name": "web", "snapshots": false})));
    // What gets the name next is another instance.
    assert_eq!(rdp_files(&t).await, 0);
    assert!(revoked.try_recv().is_ok(), "nobody connected was told");
}

/// Asks for a move, and gives the job when it is over.
async fn moved(t: &TwoHosts) -> Value {
    let body = json!({"target_host": t.dst_id, "pool": "default", "delete_source": true});
    let (status, reply) = post_migrate(t, body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_job(&t.hub, reply["job_id"].as_str().unwrap()).await
}

/// Whatever fails on the way, the only good copy is the source: it stays.
#[tokio::test]
async fn a_move_that_fails_never_deletes_the_source() {
    for (fault, said) in [
        (Fault::Export("disk read error"), "disk read error"),
        (Fault::ExportEmpty, "empty archive"),
        (Fault::SourceGone, ""),
        (Fault::Import("no space left"), "no space left"),
        (Fault::ImportClosed, "closed early"),
        (Fault::ImportMiscounts, "unexpected byte count"),
        (Fault::DestinationGone, ""),
        (Fault::NoOperation, "may have been made"),
        (Fault::OperationFails, "no space left"),
        (Fault::CleanRefused, "not cleaned up"),
    ] {
        let t = setup("Stopped", fault).await;
        save_rdp_file(&t).await;
        let job = moved(&t).await;
        assert_eq!(job["state"], "failure", "{fault:?}: {job}");
        let message = job["message"].as_str().unwrap();
        assert!(message.contains(said), "{fault:?}: {message}");
        assert!(!*t.src_deleted.lock().unwrap(), "{fault:?}");
        assert_eq!(rdp_files(&t).await, 1, "{fault:?}");
        // And it can be tried again.
        drop(t.hub.state.locks.write(&t.src_id, "web").unwrap());
    }
}

#[tokio::test]
async fn a_move_whose_source_cant_be_deleted_says_there_are_two() {
    let t = setup("Stopped", Fault::DeleteRefused).await;
    save_rdp_file(&t).await;
    let job = moved(&t).await;
    assert_eq!(job["state"], "failure", "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(message.contains("copied to web"), "{message}");
    assert!(message.contains("the instance is busy"), "{message}");
    assert_eq!(rdp_files(&t).await, 1);
}

/// The kept or unfinished version of an app would be left behind.
#[tokio::test]
async fn an_app_with_another_version_isnt_moved() {
    for sibling in [
        ("web-old", "user.incusui.previous_of"),
        ("web-new", "user.incusui.new_for"),
    ] {
        let t = setup_with("Stopped", Fault::None, Some(sibling)).await;
        let body = json!({"target_host": t.dst_id, "pool": "default", "delete_source": true});
        let (status, reply) = post_migrate(&t, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{sibling:?}: {reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains(sibling.0), "{message}");
        assert_eq!(*t.exported.lock().unwrap(), None);
    }
}

#[tokio::test]
async fn migrate_validation_refusals() {
    let t = setup("Running", Fault::None).await;
    let (status, _) = post_migrate(&t, json!({"target_host": t.src_id, "pool": "default"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post_migrate(
        &t,
        json!({"target_host": t.dst_id, "pool": "default", "delete_source": true}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = post_migrate(
        &t,
        json!({"target_host": t.dst_id, "to": "taken", "pool": "default"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) =
        post_migrate(&t, json!({"target_host": t.dst_id, "pool": "missing-pool"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Stale TOTP session is refused with 403 reauth_required.
    t.hub.clock.advance(server::auth::session::FRESH);
    let (status, reply) =
        post_migrate(&t, json!({"target_host": t.dst_id, "pool": "default"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["error"]["code"], "reauth_required");
}

#[tokio::test]
async fn move_takes_exclusive_source_lock() {
    let t = setup("Stopped", Fault::None).await;
    // Hold a shared write lock on source: a move (exclusive lock) must be refused with 409.
    let _write = t.hub.state.locks.write(&t.src_id, "web").unwrap();
    let (status, reply) = post_migrate(
        &t,
        json!({"target_host": t.dst_id, "pool": "default", "delete_source": true}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
}
