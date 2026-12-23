//! `GET /api/v1/packages`, against fake distro servers.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::http::{Method, StatusCode};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use server::packages::{Packages, Sources};
use tokio::sync::Semaphore;
use url::Url;

mod common;

use common::hub::Hub;
use common::web::FakeWeb;

const DEBIAN: &str = "/madison?package=git+htpo+apt&s=trixie&a=amd64,all&f=json";
const UBUNTU: &str =
    "/~ubuntu-archive/madison.cgi?package=git+htpo+apt&s=noble,noble-updates&a=arm64,all&text=on";
const MAIN: &str = "/alpine/v3.22/main/x86_64/APKINDEX.tar.gz";
const COMMUNITY: &str = "/alpine/v3.22/community/x86_64/APKINDEX.tar.gz";

fn sources(url: &Url) -> Sources {
    Sources {
        debian: url.clone(),
        ubuntu: url.clone(),
        alpine: url.clone(),
    }
}

/// A hub that asks a fake server.
async fn setup() -> (Hub, FakeWeb) {
    let mut hub = Hub::new().await;
    let web = FakeWeb::new().await;
    hub.state.packages = Arc::new(Packages::new(sources(&web.url)));
    (hub, web)
}

fn path(os: &str, release: &str, arch: &str, names: &[&str]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("os", os)
        .append_pair("release", release)
        .append_pair("arch", arch);
    for name in names {
        query.append_pair("name", name);
    }
    format!("/api/v1/packages?{}", query.finish())
}

async fn check(hub: &Hub, os: &str, release: &str, arch: &str, names: &[&str]) -> Value {
    let (status, body) = hub.get(&path(os, release, arch, names)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn debian(hub: &Hub, names: &[&str]) -> Value {
    check(hub, "Debian", "trixie", "x86_64", names).await
}

async fn alpine(hub: &Hub, names: &[&str]) -> Value {
    check(hub, "Alpine", "3.22", "x86_64", names).await
}

fn found(name: &str, version: &str) -> Value {
    json!({"name": name, "state": "found", "version": version})
}

fn missing(name: &str) -> Value {
    json!({"name": name, "state": "missing"})
}

fn unknown(name: &str) -> Value {
    json!({"name": name, "state": "unknown"})
}

/// The line for `apt` in an Ubuntu reply.
const APT: &str = " apt | 2.7.14build2 | noble | arm64\n";

/// What Debian's madison answers for these packages of a release it knows, so
/// `apt` is among them.
fn madison(packages: &[(&str, &str)]) -> String {
    let packages: serde_json::Map<String, Value> = packages
        .iter()
        .chain(&[("apt", "3.0.3")])
        .map(|(name, version)| {
            let entry = json!({"stable": {*version: {"component": "main"}}});
            (name.to_string(), entry)
        })
        .collect();
    json!([packages]).to_string()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(bytes).unwrap();
    gz.finish().unwrap()
}

/// A tar entry, without the end-of-archive blocks.
fn entry(name: &str, content: &[u8]) -> Vec<u8> {
    let mut tar = vec![0; 512];
    tar[..name.len()].copy_from_slice(name.as_bytes());
    tar.extend_from_slice(content);
    tar.resize(tar.len().next_multiple_of(512), 0);
    tar
}

/// An `APKINDEX.tar.gz`: a signature and the index, each gzipped on its own.
fn apkindex(text: &str) -> Vec<u8> {
    let mut file = gzip(&entry(".SIGN.RSA.test.rsa.pub", &[7; 256]));
    file.extend(gzip(&entry("APKINDEX", text.as_bytes())));
    file
}

fn index(packages: &[(&str, &str)]) -> Vec<u8> {
    let text: String = packages
        .iter()
        .map(|(name, version)| format!("P:{name}\nV:{version}\nA:x86_64\n\n"))
        .collect();
    apkindex(&text)
}

#[tokio::test]
async fn debian_found_and_missing() {
    let (hub, web) = setup().await;
    web.set(DEBIAN, StatusCode::OK, madison(&[("git", "1:2.47.3-0")]));
    assert_eq!(
        debian(&hub, &["git", "htpo"]).await,
        json!([found("git", "1:2.47.3-0"), missing("htpo")])
    );
    // None of them.
    web.set(
        "/madison?package=nope+apt&s=trixie&a=amd64,all&f=json",
        StatusCode::OK,
        madison(&[]),
    );
    assert_eq!(debian(&hub, &["nope"]).await, json!([missing("nope")]));
}

#[tokio::test]
async fn a_plus_in_a_name() {
    let (hub, web) = setup().await;
    let asked = "/madison?package=g%2B%2B+git+apt&s=trixie&a=amd64,all&f=json";
    let reply = madison(&[("g++", "4:14.2.0-1"), ("git", "1:2.47.3-0")]);
    web.set(asked, StatusCode::OK, reply);
    assert_eq!(
        debian(&hub, &["g++", "git"]).await,
        json!([found("g++", "4:14.2.0-1"), found("git", "1:2.47.3-0")])
    );
}

#[tokio::test]
async fn ubuntu_prefers_updates() {
    let (hub, web) = setup().await;
    web.set(
        UBUNTU,
        StatusCode::OK,
        " git | 1:2.43.0-1ubuntu7   | noble         | arm64\n \
         git | 1:2.43.0-1ubuntu7.5 | noble-updates | arm64\n \
         apt | 2.7.14build2 | noble | arm64\n",
    );
    let got = check(&hub, "Ubuntu", "noble", "aarch64", &["git", "htpo"]).await;
    assert_eq!(
        got,
        json!([found("git", "1:2.43.0-1ubuntu7.5"), missing("htpo")])
    );
}

#[tokio::test]
async fn a_reply_that_is_not_an_answer_is_unknown() {
    let (hub, web) = setup().await;
    web.set(DEBIAN, StatusCode::OK, "<html>sorry</html>");
    web.set(UBUNTU, StatusCode::OK, "<html>sorry</html>");
    let both = json!([unknown("git"), unknown("htpo")]);
    assert_eq!(debian(&hub, &["git", "htpo"]).await, both);
    let got = check(&hub, "Ubuntu", "noble", "aarch64", &["git", "htpo"]).await;
    assert_eq!(got, both);
}

#[tokio::test]
async fn alpine_reads_both_indexes() {
    let (hub, web) = setup().await;
    web.set(MAIN, StatusCode::OK, index(&[("git", "2.49.1-r0")]));
    web.set(COMMUNITY, StatusCode::OK, index(&[("htop", "3.4.1-r0")]));
    assert_eq!(
        alpine(&hub, &["htop", "htpo", "git"]).await,
        json!([
            found("htop", "3.4.1-r0"),
            missing("htpo"),
            found("git", "2.49.1-r0")
        ])
    );
    let mut requests = web.requests();
    requests.sort();
    assert_eq!(
        requests,
        [format!("GET {COMMUNITY}"), format!("GET {MAIN}")]
    );
}

#[tokio::test]
async fn alpine_edge_has_no_v() {
    let (hub, web) = setup().await;
    for repo in ["main", "community"] {
        web.set(
            &format!("/alpine/edge/{repo}/aarch64/APKINDEX.tar.gz"),
            StatusCode::OK,
            index(&[("git", "2.52.0-r0")]),
        );
    }
    let got = check(&hub, "Alpine", "edge", "aarch64", &["git"]).await;
    assert_eq!(got, json!([found("git", "2.52.0-r0")]));
}

#[tokio::test]
async fn half_an_alpine_index_is_unknown_not_missing() {
    let (hub, web) = setup().await;
    web.set(MAIN, StatusCode::OK, index(&[("git", "2.49.1-r0")]));
    web.set(COMMUNITY, StatusCode::INTERNAL_SERVER_ERROR, "");
    let half = json!([found("git", "2.49.1-r0"), unknown("htop")]);
    assert_eq!(alpine(&hub, &["git", "htop"]).await, half);
    // Only the part that failed is read again.
    web.set(COMMUNITY, StatusCode::OK, index(&[("htop", "3.4.1-r0")]));
    assert_eq!(
        alpine(&hub, &["git", "htop"]).await,
        json!([found("git", "2.49.1-r0"), found("htop", "3.4.1-r0")])
    );
    assert_eq!(web.requests().len(), 3);
}

#[tokio::test]
async fn a_broken_index_is_unknown() {
    let (hub, web) = setup().await;
    web.set(COMMUNITY, StatusCode::OK, index(&[("htop", "3.4.1-r0")]));
    let cut = index(&[("git", "2.49.1-r0")]);
    // Not gzip, cut short, and cut after the signature.
    let signature = gzip(&entry(".SIGN.RSA.test.rsa.pub", &[7; 256]));
    for broken in [b"<html>".to_vec(), cut[..cut.len() - 9].to_vec(), signature] {
        web.set(MAIN, StatusCode::OK, broken);
        assert_eq!(alpine(&hub, &["htpo"]).await, json!([unknown("htpo")]));
    }
}

#[tokio::test]
async fn an_unpacked_index_over_the_limit_is_unknown() {
    let (hub, web) = setup().await;
    let mut text = String::from("P:git\nV:2.49.1-r0\n\n");
    // Long lines, which are quicker to get through than empty ones.
    let filler = format!("T:{}\n", "x".repeat(1024 * 1024));
    text.push_str(&filler.repeat(64));
    web.set(MAIN, StatusCode::OK, apkindex(&text));
    web.set(COMMUNITY, StatusCode::OK, index(&[("htop", "3.4.1-r0")]));
    assert_eq!(
        alpine(&hub, &["git", "htop"]).await,
        json!([unknown("git"), found("htop", "3.4.1-r0")])
    );
}

#[tokio::test]
async fn other_systems_are_unknown() {
    let (hub, web) = setup().await;
    let got = check(&hub, "Fedora", "44", "x86_64", &["git"]).await;
    assert_eq!(got, json!([unknown("git")]));
    // An architecture that can't be named to the distro.
    for os in ["Debian", "Alpine"] {
        let got = check(&hub, os, "3.22", "../x", &["git"]).await;
        assert_eq!(got, json!([unknown("git")]));
    }
    assert_eq!(web.requests(), Vec::<String>::new());
}

#[tokio::test]
async fn a_dead_server_is_unknown_and_asked_again() {
    let (mut hub, web) = setup().await;
    let both = json!([unknown("git"), unknown("htpo")]);
    for status in [StatusCode::INTERNAL_SERVER_ERROR, StatusCode::FOUND] {
        web.set(DEBIAN, status, madison(&[]));
        assert_eq!(debian(&hub, &["git", "htpo"]).await, both);
    }
    web.set(DEBIAN, StatusCode::OK, madison(&[("git", "1")]));
    assert_eq!(
        debian(&hub, &["git", "htpo"]).await,
        json!([found("git", "1"), missing("htpo")])
    );
    assert_eq!(web.requests().len(), 3);

    // Nothing listens there.
    let gone = Url::parse("http://127.0.0.1:1").unwrap();
    hub.state.packages = Arc::new(Packages::new(sources(&gone)));
    assert_eq!(debian(&hub, &["git", "htpo"]).await, both);
    assert_eq!(alpine(&hub, &["git", "htpo"]).await, both);
}

/// Let `secs` pass at once.
async fn pass(secs: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(secs)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn answers_are_kept_for_an_hour() {
    let (hub, web) = setup().await;
    web.set(DEBIAN, StatusCode::OK, madison(&[("git", "1")]));
    let old = json!([found("git", "1"), missing("htpo")]);
    assert_eq!(debian(&hub, &["git", "htpo"]).await, old);

    web.set(DEBIAN, StatusCode::OK, madison(&[("git", "2")]));
    pass(3600 - 60).await;
    assert_eq!(debian(&hub, &["git", "htpo"]).await, old);
    assert_eq!(web.requests().len(), 1);
    pass(60).await;
    assert_eq!(
        debian(&hub, &["git", "htpo"]).await,
        json!([found("git", "2"), missing("htpo")])
    );
    assert_eq!(web.requests().len(), 2);
}

#[tokio::test]
async fn an_alpine_index_is_kept_for_six_hours() {
    let (hub, web) = setup().await;
    web.set(MAIN, StatusCode::OK, index(&[("git", "1")]));
    web.set(COMMUNITY, StatusCode::OK, index(&[("htop", "1")]));
    alpine(&hub, &["git"]).await;
    pass(6 * 3600 - 60).await;
    alpine(&hub, &["htop"]).await;
    assert_eq!(web.requests().len(), 2);
    web.set(MAIN, StatusCode::OK, index(&[("git", "2")]));
    pass(60).await;
    assert_eq!(alpine(&hub, &["git"]).await, json!([found("git", "2")]));
    assert_eq!(web.requests().len(), 4);
}

/// A server that answers each request only when let, with the same index.
async fn held() -> (Url, Arc<AtomicUsize>, Arc<Semaphore>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Semaphore::new(0));
    let (count, wait) = (asked.clone(), gate.clone());
    let app = Router::new().fallback(move || {
        let (count, wait) = (count.clone(), wait.clone());
        async move {
            count.fetch_add(1, Ordering::SeqCst);
            wait.acquire().await.unwrap().forget();
            index(&[("git", "1")])
        }
    });
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}", tcp.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    (url, asked, gate)
}

#[tokio::test]
async fn callers_share_a_read_that_outlives_the_one_who_left() {
    let (url, asked, gate) = held().await;
    let mut hub = Hub::new().await;
    hub.state.packages = Arc::new(Packages::new(sources(&url)));
    let ask = path("Alpine", "3.22", "x86_64", &["git"]);
    {
        let first = hub.get(&ask);
        tokio::pin!(first);
        tokio::select! {
            _ = &mut first => panic!("answered without the index"),
            () = common::hub::wait_until(|| asked.load(Ordering::SeqCst) == 2) => {}
        }
    }
    let let_go = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        gate.add_permits(2);
    };
    let (one, two, ()) = tokio::join!(hub.get(&ask), hub.get(&ask), let_go);
    let want = json!([found("git", "1")]);
    assert_eq!((&one.1, &two.1), (&want, &want));
    assert_eq!(asked.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn bad_names_are_400() {
    let (hub, web) = setup().await;
    let long = "a".repeat(101);
    let many = vec!["git"; 51];
    let mut bad: Vec<String> = ["", "-y", "a b", "a/b", "a&s=sid", "a%2B", "é", &long]
        .iter()
        .map(|name| path("Debian", "trixie", "x86_64", &["git", name]))
        .collect();
    bad.push(path("Debian", "trixie", "x86_64", &[]));
    bad.push(path("Debian", "trixie", "x86_64", &many));
    for release in ["", "a b", "a/b", "a&b", "a_b", &"a".repeat(41)] {
        bad.push(path("Alpine", release, "x86_64", &["git"]));
    }
    bad.push("/api/v1/packages?os=Debian&release=trixie&name=git".into());
    for ask in bad {
        let (status, body) = hub.get(&ask).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{ask}: {body}");
        assert_eq!(body["error"]["code"], "bad_request", "{ask}");
    }
    assert_eq!(web.requests(), Vec::<String>::new());
    // Both limits are allowed themselves.
    let most = "a".repeat(100);
    check(&hub, "Fedora", "44", "x86_64", &[most.as_str(); 50]).await;
}

#[tokio::test]
async fn only_names_are_sent() {
    let (hub, web) = setup().await;
    web.set(DEBIAN, StatusCode::OK, madison(&[]));
    web.set(UBUNTU, StatusCode::OK, APT);
    // A name asked twice is sent once and answered twice.
    let got = debian(&hub, &["git", "htpo", "git"]).await;
    assert_eq!(
        got,
        json!([missing("git"), missing("htpo"), missing("git")])
    );
    check(&hub, "Ubuntu", "noble", "aarch64", &["git", "htpo"]).await;
    // Only what isn't known yet.
    debian(&hub, &["htpo", "vim"]).await;
    assert_eq!(
        web.requests(),
        [
            format!("GET {DEBIAN}"),
            format!("GET {UBUNTU}"),
            "GET /madison?package=vim+apt&s=trixie&a=amd64,all&f=json".into(),
        ]
    );
}

#[tokio::test]
async fn apt_is_sent_once_and_answered_when_asked() {
    let (hub, web) = setup().await;
    let asked = "/madison?package=apt+htpo&s=trixie&a=amd64,all&f=json";
    web.set(asked, StatusCode::OK, madison(&[]));
    assert_eq!(
        debian(&hub, &["apt", "htpo"]).await,
        json!([found("apt", "3.0.3"), missing("htpo")])
    );
    assert_eq!(web.requests(), [format!("GET {asked}")]);
}

#[tokio::test]
async fn a_release_the_lookup_does_not_know_is_unknown() {
    let (hub, web) = setup().await;
    let both = json!([unknown("git"), unknown("htpo")]);
    // Both answer with nothing, not with an error.
    web.set(DEBIAN, StatusCode::OK, "[]");
    web.set(UBUNTU, StatusCode::OK, "");
    for _ in 0..2 {
        assert_eq!(debian(&hub, &["git", "htpo"]).await, both);
        let got = check(&hub, "Ubuntu", "noble", "aarch64", &["git", "htpo"]).await;
        assert_eq!(got, both);
    }
    // Not kept.
    assert_eq!(web.requests().len(), 4);
}

#[tokio::test]
async fn needs_a_session() {
    let (hub, web) = setup().await;
    let ask = path("Debian", "trixie", "x86_64", &["git"]);
    let (status, _) = hub.api(Method::GET, &ask, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(web.requests(), Vec::<String>::new());
}
