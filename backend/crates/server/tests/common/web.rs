//! Plays every outside web server, on loopback HTTP.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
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
}

impl FakeWeb {
    pub async fn new() -> FakeWeb {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", tcp.local_addr().unwrap())).unwrap();
        let fake = FakeWeb {
            url,
            script: Arc::default(),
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

    /// What was asked, as `METHOD path[?query]`.
    pub fn requests(&self) -> Vec<String> {
        self.script.lock().unwrap().requests.clone()
    }
}

async fn reply(State(fake): State<FakeWeb>, method: Method, uri: Uri) -> Response {
    let mut script = fake.script.lock().unwrap();
    let asked = uri.path_and_query().map_or("/", |p| p.as_str()).to_owned();
    script.requests.push(format!("{method} {asked}"));
    match script.replies.get(&asked) {
        // `Location` matters only to a 3xx: it must not be followed.
        Some((status, body)) => {
            (*status, [(header::LOCATION, "/moved")], body.clone()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
