//! The way out of a bad release: an update from the web app, with nothing faked
//! between the browser's requests and `switch-to-configuration`. The hub with its
//! database on disk, its web and agent listeners, the enrolled agent's link and
//! its detached `apply-update` are the real ones; only the programs of NixOS
//! that the updater calls are scripts.
//!
//! If one of these fails, a release could leave hosts that can't be updated from
//! the app any more. Don't ship it.

use std::net::SocketAddr;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use agent::host_shell::HostShell;
use agent::incus::Incus;
use agent::link::{self, Ctx, UpdateConfig};
use agent::updates::{ToolBins, Updates};
use agent::{enroll, state};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use server::agents::{identity, listener};
use server::app::{AppState, router};
use server::auth::create_user;
use server::clock::SystemClock;
use server::config::Config;
use tokio::runtime::Runtime;

mod chrome;
mod common;
use chrome::Chrome;
use common::{
    fixture_root, temp_dir, write_executable, write_fake_nix, write_fake_systemctl,
    write_fake_systemd_run,
};

const PASSWORD: &str = "correct horse battery";
const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

/// Where `flutter build web` put the web app.
const WEB_DIR: &str = "INCUS_UI_WEB_DIR";

/// The code an authenticator shows `ahead` from now.
fn code(ahead: Duration) -> String {
    let now = SystemTime::now() + ahead;
    let now = now.duration_since(SystemTime::UNIX_EPOCH).unwrap();
    let secret = totp_rs::Secret::try_from_base32(SECRET).unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
    totp.generate(now.as_secs()).to_string()
}

fn lock(rev: char) -> String {
    let locked = |rev: char, date: i64| json!({"locked": {"lastModified": date, "rev": rev.to_string().repeat(40)}});
    let date = if rev == 'a' {
        1_700_000_000
    } else {
        1_700_010_000
    };
    json!({
        "version": 7,
        "root": "root",
        "nodes": {
            "root": {"inputs": {"incus-ui": "incus-ui", "nixpkgs": "nixpkgs"}},
            "incus-ui": locked(rev, date),
            "nixpkgs": locked('b', 1_700_000_000),
        },
    })
    .to_string()
}

fn free_port() -> u16 {
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    tcp.local_addr().unwrap().port()
}

/// The hub as `incus-ui serve` runs it, in a runtime of its own, so that
/// stopping it ends all it does, as the end of its process would.
struct Hub {
    config: PathBuf,
    web: SocketAddr,
    running: Option<Runtime>,
}

impl Hub {
    fn new(dir: &Path) -> Hub {
        let (web, agents) = (free_port(), free_port());
        let config = dir.join("hub.toml");
        let web_app = std::env::var(WEB_DIR)
            .map_or(String::new(), |dir| format!("web_dir = {}\n", json!(dir)));
        let text = format!(
            r#"
bind = "127.0.0.1:{web}"
agent_bind = "127.0.0.1:{agents}"
agent_urls = ["https://127.0.0.1:{agents}"]
public_origin = "http://127.0.0.1:{web}"
data_dir = "{}"
{web_app}"#,
            dir.join("data").display()
        );
        std::fs::write(&config, text).unwrap();
        Hub {
            config,
            web: SocketAddr::from(([127, 0, 0, 1], web)),
            running: None,
        }
    }

    async fn start(&mut self) {
        let config = Config::load(&self.config).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let started = runtime.spawn(async move {
            let db = server::db::open(&config.data_dir).await.unwrap();
            let identity = identity::load_or_create(&config.data_dir, &config.agent_urls).unwrap();
            let web = server::listen::bind(config.bind).await.unwrap();
            let agents = server::listen::bind(config.agent_bind).await.unwrap();
            let state = AppState::new(config, Arc::new(SystemClock), db, identity);
            server::instances::cache::spawn(state.clone());
            state.updates.spawn();
            server::metrics::spawn(state.clone());
            tokio::spawn(listener::serve(agents, state.clone()));
            let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
            tokio::spawn(async move { axum::serve(web, app).await });
        });
        started.await.unwrap();
        self.running = Some(runtime);
    }

    fn stop(&mut self) {
        self.running.take().expect("it runs").shutdown_background();
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        if let Some(runtime) = self.running.take() {
            runtime.shutdown_background();
        }
    }
}

/// The web app in a browser: signed in by cookie.
struct Browser {
    http: reqwest::Client,
    base: String,
    cookie: String,
}

impl Browser {
    async fn sign_in(hub: &Hub) -> Browser {
        let mut browser = Browser {
            http: reqwest::Client::new(),
            base: format!("http://{}", hub.web),
            cookie: String::new(),
        };
        let body = json!({"username": "alice", "password": PASSWORD, "totp": code(Duration::ZERO)});
        let res = browser
            .request(Method::POST, "/auth/login", Some(body))
            .await;
        assert_eq!(res.status(), StatusCode::OK);
        let cookie = res.headers()["set-cookie"].to_str().unwrap();
        browser.cookie = cookie.split(';').next().unwrap().to_owned();
        browser
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> reqwest::Response {
        let mut req = self
            .http
            .request(method, format!("{}/api/v1{path}", self.base))
            .header("cookie", &self.cookie)
            .header("x-incus-ui", "1");
        if let Some(body) = body {
            req = req
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        req.send().await.unwrap()
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let res = self.request(method, path, body).await;
        let (status, text) = (res.status(), res.text().await.unwrap());
        assert!(status.is_success(), "{path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    async fn get(&self, path: &str) -> Value {
        self.call(Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        self.call(Method::POST, path, Some(body)).await
    }

    /// The only host, once it is `ready`.
    async fn host(&self, what: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let host = self.get("/updates").await["hosts"][0].take();
            if ready(&host) {
                return host;
            }
            assert!(Instant::now() < deadline, "not {what} in 20 s: {host}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn finished(&self, run_id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let run = self.get(&format!("/updates/runs/{run_id}")).await;
            if !["running", "verifying"].contains(&run["state"].as_str().unwrap()) {
                return run;
            }
            assert!(Instant::now() < deadline, "not over in 30 s: {run}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// A NixOS host with a flake that has an update, and two generations at most:
/// `old` is live, and the flake builds `new`.
struct Host {
    root: PathBuf,
    dir: PathBuf,
}

impl Host {
    fn new() -> Host {
        let host = Host {
            root: fixture_root(),
            dir: temp_dir("ota"),
        };
        std::fs::create_dir_all(host.flake()).unwrap();
        std::fs::write(host.flake().join("flake.nix"), "{ }\n").unwrap();
        std::fs::write(host.lock(), lock('a')).unwrap();
        std::fs::write(host.dir.join("new.lock"), lock('c')).unwrap();
        let profiles = host.root.join("nix/var/nix/profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        symlink(host.system("old", ""), profiles.join("system-1-link")).unwrap();
        symlink("system-1-link", profiles.join("system")).unwrap();
        host.switch_ends_with("");
        host.go_live("old");
        host.write_tools();
        host
    }

    fn flake(&self) -> PathBuf {
        self.dir.join("flake")
    }

    fn lock(&self) -> PathBuf {
        self.flake().join("flake.lock")
    }

    fn store_path(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    fn go_live(&self, name: &str) {
        let link = self.root.join("run/current-system");
        std::fs::remove_file(&link).unwrap();
        symlink(self.store_path(name), link).unwrap();
    }

    fn live(&self) -> String {
        let link = std::fs::read_link(self.root.join("run/current-system")).unwrap();
        link.display().to_string()
    }

    /// The system `name`, whose switch runs `then` after going live.
    fn system(&self, name: &str, then: &str) -> String {
        let path = self.store_path(name);
        std::fs::create_dir_all(format!("{path}/bin")).unwrap();
        write_executable(
            Path::new(&format!("{path}/bin/switch-to-configuration")),
            &format!(
                "#!/bin/sh\nset -eu\n[ \"$1\" = switch ]\necho 'switching to {name}'\n\
                 ln -sfn '{path}' '{}/run/current-system'\n{then}\n",
                self.root.display()
            ),
        );
        path
    }

    /// What the switch to `new` still does once it is live.
    fn switch_ends_with(&self, then: &str) {
        self.system("new", then);
    }

    fn write_tools(&self) {
        let bin = self.dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_fake_systemd_run(&bin, &bin.join("systemd-run.log"));
        write_fake_systemctl(&bin, &bin.join("unit-state"), &bin.join("reboot.log"));
        write_fake_nix(
            &bin.join("nix"),
            &format!(
                r#"opt() {{
    want="$1"
    shift
    while [ "$#" -gt 1 ]; do
        if [ "$1" = "$want" ]; then printf '%s' "$2"; return; fi
        shift
    done
}}
case "$1" in
    flake) cat '{dir}/new.lock' > "$(opt --output-lock-file "$@")" ;;
    build)
        grep -q cccccccc "$(opt --reference-lock-file "$@")"
        link="$(opt --out-link "$@")"
        if [ -n "$link" ]; then ln -s '{dir}/new' "$link"; fi
        echo 'building new' >&2
        echo '{dir}/new'
        ;;
    store) ;;
    *) exit 1 ;;
esac
"#,
                dir = self.dir.display()
            ),
        );
        // A profile with its generations, as the real one keeps it.
        write_executable(
            &bin.join("nix-env"),
            r#"#!/bin/sh
set -eu
[ "$1" = -p ]
profile="$2"
case "$3" in
    --set)
        ln -s "$4" "$profile-2-link"
        ln -sfn system-2-link "$profile"
        ;;
    --switch-generation)
        test -L "$profile-$4-link"
        ln -sfn "system-$4-link" "$profile"
        ;;
    *) exit 1 ;;
esac
"#,
        );
    }

    /// The agent's service, as systemd starts it. There is no Incus.
    fn agent(&self) -> tokio::task::JoinHandle<()> {
        let bin = self.dir.join("bin");
        let tools = ToolBins {
            nix: bin.join("nix"),
            nix_env: bin.join("nix-env"),
            systemd_run: bin.join("systemd-run"),
            systemctl: bin.join("systemctl"),
        };
        let ctx = Arc::new(Ctx {
            incus: Incus::new("/nonexistent"),
            root: self.root.clone(),
            host_shell: HostShell {
                program: "/nonexistent".into(),
                args: vec![],
                user: "nobody".into(),
            },
            sftp_server: None,
            state_dir: self.state_dir(),
            update: Some(UpdateConfig {
                flake: self.flake(),
                target: "homelab".into(),
                incus_ui_input: "incus-ui".into(),
                allow_reboot: true,
                reboot_note: None,
                link_wait: agent::updates::runner::LINK_WAIT,
                cleanup: Default::default(),
            }),
            is_hub_host: true,
            updates: Updates::with_tools(tools).with_self_exe(env!("CARGO_BIN_EXE_incus-ui-agent")),
            pulse: agent::pulse::Pulse::default(),
        });
        let enrolled = state::load(&self.state_dir()).unwrap().expect("enrolled");
        tokio::spawn(link::run(enrolled, ctx))
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.join("agent")
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct World {
    hub: Hub,
    host: Host,
    agent: tokio::task::JoinHandle<()>,
    browser: Browser,
    host_id: String,
}

/// A hub, a browser signed in to it, and its host with the agent running.
async fn world() -> World {
    let host = Host::new();
    let mut hub = Hub::new(&host.dir);
    let db = server::db::open(&host.dir.join("data")).await.unwrap();
    create_user(&db, "alice", PASSWORD, SECRET).await.unwrap();
    db.close().await;
    hub.start().await;
    let browser = Browser::sign_in(&hub).await;
    let added = browser.post("/hosts", json!({"name": "homelab"})).await;
    let token = added["token"].as_str().unwrap();
    enroll::enroll(token, &host.state_dir(), false)
        .await
        .unwrap();
    World {
        agent: host.agent(),
        hub,
        host,
        browser,
        host_id: added["host_id"].as_str().unwrap().to_owned(),
    }
}

impl World {
    async fn start(&self, what: &str, body: Value) -> String {
        let path = format!("/hosts/{}/{what}", self.host_id);
        let run = self.browser.post(&path, body).await;
        run["run_id"].as_str().unwrap().to_owned()
    }
}

/// The update of the hub's own host: it restarts the agent and the hub before
/// it is done. Then back to the version before.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_restarts_hub_and_agent_and_can_be_rolled_back() {
    let mut w = world().await;
    // As `systemctl restart` in a switch: it goes on when that is done.
    let (asked, done) = (w.host.dir.join("asked"), w.host.dir.join("done"));
    w.host.switch_ends_with(&format!(
        "touch '{}'; n=0; while [ ! -e '{}' ] && [ $n -lt 200 ]; do sleep 0.05; n=$((n + 1)); done",
        asked.display(),
        done.display()
    ));
    let (old, new) = (w.host.store_path("old"), w.host.store_path("new"));

    // The app's page: the host is there, has been checked and has an update.
    let found = |host: &Value| host["incus_ui_update"] == true;
    let host = w.browser.host("checked", found).await;
    assert_eq!(host["online"], true, "{host}");
    assert_eq!(host["configured"], true, "{host}");
    assert_eq!(host["current_system"], *old, "{host}");
    let path = format!("/hosts/{}/update/preview", w.host_id);
    let preview = w.browser.post(&path, json!({"scope": "incus_ui"})).await;
    assert_eq!(preview["inputs"][0]["update_available"], true, "{preview}");
    assert_eq!(std::fs::read_to_string(w.host.lock()).unwrap(), lock('a'));

    let run_id = w.start("update", json!({"scope": "incus_ui"})).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !asked.exists() {
        assert!(Instant::now() < deadline, "no switch in 20 s");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.agent.abort();
    w.hub.stop();
    w.hub.start().await;
    w.agent = w.host.agent();
    std::fs::write(&done, "").unwrap();

    // The browser is still signed in, and sees the end of its run.
    let run = w.browser.finished(&run_id).await;
    assert_eq!(run["state"], "succeeded", "{run}");
    assert_eq!(run["target_system"], *new, "{run}");
    let log = run["log"].as_str().unwrap();
    assert!(log.contains("building new"), "{log}");
    assert!(log.contains("switching to new"), "{log}");
    assert_eq!(w.host.live(), new);
    assert_eq!(std::fs::read_to_string(w.host.lock()).unwrap(), lock('c'));
    let path = format!("/hosts/{}/generations", w.host_id);
    let generations = w.browser.get(&path).await;
    let current = |n: usize| (&generations[n]["number"], &generations[n]["current"]);
    assert_eq!(current(0), (&json!(2), &json!(true)), "{generations}");
    assert_eq!(current(1), (&json!(1), &json!(false)), "{generations}");

    let run_id = w.start("rollback", json!({"generation": 1})).await;
    let run = w.browser.finished(&run_id).await;
    assert_eq!(run["state"], "succeeded", "{run}");
    assert_eq!(w.host.live(), old);
    w.agent.abort();
}

/// A release that fails on the host leaves one that can be updated again.
#[tokio::test(flavor = "multi_thread")]
async fn after_an_update_that_failed_the_next_one_works() {
    let w = world().await;
    w.host.switch_ends_with("echo 'a unit failed'; exit 4");
    w.browser.host("online", |h| h["online"] == true).await;
    let run_id = w.start("update", json!({"scope": "all"})).await;
    let run = w.browser.finished(&run_id).await;
    assert_eq!(run["state"], "failed", "{run}");
    assert!(run["log"].as_str().unwrap().contains("a unit failed"));

    w.host.switch_ends_with("");
    let profile = w.host.root.join("nix/var/nix/profiles/system-2-link");
    std::fs::remove_file(profile).unwrap();
    let run_id = w.start("update", json!({"scope": "all"})).await;
    let run = w.browser.finished(&run_id).await;
    assert_eq!(run["state"], "succeeded", "{run}");
    assert_eq!(w.host.live(), w.host.store_path("new"));
    w.agent.abort();
}

/// "Update all", which the app offers first.
#[tokio::test(flavor = "multi_thread")]
async fn update_all_updates_the_host() {
    let w = world().await;
    let found = |host: &Value| host["any_update"] == true;
    w.browser.host("checked", found).await;
    w.browser
        .post("/updates/rollout", json!({"scope": "incus_ui"}))
        .await;
    let ended = |host: &Value| {
        let state = &host["last_run"]["state"];
        state == "succeeded" || state == "failed"
    };
    let host = w.browser.host("updated", ended).await;
    assert_eq!(host["last_run"]["state"], "succeeded", "{host}");
    assert_eq!(w.host.live(), w.host.store_path("new"));
    w.agent.abort();
}

/// The built web app in a real browser: it starts, signs in and updates the
/// host, each step by a click or a key press.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs INCUS_UI_WEB_DIR (a built web app) and CHROME"]
async fn the_web_app_in_a_browser_updates_the_host() {
    assert!(std::env::var(WEB_DIR).is_ok(), "{WEB_DIR} isn't set");
    let w = world().await;
    let found = |host: &Value| host["incus_ui_update"] == true;
    w.browser.host("checked", found).await;

    let url = format!("http://{}/", w.hub.web);
    let mut page = Chrome::open(&w.host.dir.join("chrome"), &url).await;
    page.type_in("Username", "alice").await;
    page.type_in("Password", PASSWORD).await;
    // The code of now was used to add the host, and each works once.
    page.type_in("6-digit code", &code(Duration::from_secs(30)))
        .await;
    page.click("Sign in").await;
    page.click("Updates").await;
    page.click("Update HaruIncus").await;
    // The dialog, whose button has the same name.
    page.see("Nothing to build on the host").await;
    page.click("Update HaruIncus").await;

    let ended = |host: &Value| {
        let state = &host["last_run"]["state"];
        state == "succeeded" || state == "failed"
    };
    let host = w.browser.host("updated", ended).await;
    assert_eq!(host["last_run"]["state"], "succeeded", "{host}");
    assert_eq!(w.host.live(), w.host.store_path("new"));
    // And the app shows it.
    page.see("Succeeded").await;
    w.agent.abort();
}
