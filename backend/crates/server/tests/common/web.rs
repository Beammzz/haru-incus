//! Plays every outside web server, on loopback HTTP.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use tokio::sync::watch;
use url::Url;

#[derive(Default)]
struct Script {
    replies: HashMap<String, (StatusCode, Vec<u8>)>,
    requests: Vec<String>,
}

#[derive(Clone)]
pub struct FakeWeb {
    pub url: Url,
    script: Arc<Mutex<Script>>,
    /// The paths that get no answer for now.
    held: watch::Sender<HashSet<String>>,
}

impl FakeWeb {
    pub async fn new() -> FakeWeb {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", tcp.local_addr().unwrap())).unwrap();
        let fake = FakeWeb {
            url,
            script: Arc::default(),
            held: watch::Sender::default(),
        };
        let app = Router::new().fallback(reply).with_state(fake.clone());
        tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
        fake
    }

    /// What `path_and_query` answers from now on; anything not set is `404`.
    pub fn set(&self, path_and_query: &str, status: StatusCode, body: impl Into<Vec<u8>>) {
        let mut script = self.script.lock().unwrap();
        script
            .replies
            .insert(path_and_query.into(), (status, body.into()));
    }

    /// Leave requests for `path_and_query` unanswered until [`FakeWeb::release`].
    pub fn hold(&self, path_and_query: &str) {
        self.held.send_modify(|held| {
            held.insert(path_and_query.into());
        });
    }

    /// Answer the held requests with what is set now, and hold no more.
    pub fn release(&self, path_and_query: &str) {
        self.held.send_modify(|held| {
            held.remove(path_and_query);
        });
    }

    /// What was asked, as `METHOD path[?query]`.
    pub fn requests(&self) -> Vec<String> {
        self.script.lock().unwrap().requests.clone()
    }
}

async fn reply(State(fake): State<FakeWeb>, method: Method, uri: Uri) -> Response {
    let asked = uri.path_and_query().map_or("/", |p| p.as_str()).to_owned();
    let request = format!("{method} {asked}");
    fake.script.lock().unwrap().requests.push(request);
    let mut held = fake.held.subscribe();
    let released = held.wait_for(|held| !held.contains(&asked)).await;
    released.expect("the sender is in the state");
    let script = fake.script.lock().unwrap();
    match script.replies.get(&asked) {
        // `Location` matters only to a 3xx: it must not be followed.
        Some((status, body)) => {
            (*status, [(header::LOCATION, "/moved")], body.clone()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
