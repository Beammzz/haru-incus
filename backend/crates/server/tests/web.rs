use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use server::app::router;
use tower::ServiceExt;

mod common;

const INDEX: &str = "<!doctype html><title>fake app</title>";
const SECRET: &str = "top secret outside the web dir";

/// `<tmp>/<unique>/secret.txt` (outside the web dir) and
/// `<tmp>/<unique>/web/{index.html,main.dart.js,assets/a.txt}`.
fn site() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "incus-ui-web-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let web = root.join("web");
    std::fs::create_dir_all(web.join("assets")).unwrap();
    std::fs::write(root.join("secret.txt"), SECRET).unwrap();
    std::fs::write(web.join("index.html"), INDEX).unwrap();
    std::fs::write(web.join("main.dart.js"), "console.log(1);").unwrap();
    std::fs::write(web.join("assets/a.txt"), "asset").unwrap();
    web
}

async fn app_with(web_dir: Option<PathBuf>) -> Router {
    let mut config = common::test_config();
    config.web_dir = web_dir;
    router(common::state_with(config, std::sync::Arc::new(server::clock::SystemClock)).await)
}

async fn app() -> Router {
    app_with(Some(site())).await
}

async fn get(app: &Router, uri: &str) -> Response<Body> {
    app.clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn text(res: Response<Body>) -> String {
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

fn header_of<'a>(res: &'a Response<Body>, name: &str) -> &'a str {
    res.headers().get(name).unwrap().to_str().unwrap()
}

#[tokio::test]
async fn root_serves_index() {
    let res = get(&app().await, "/").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(header_of(&res, "content-type").starts_with("text/html"));
    assert_eq!(text(res).await, INDEX);
}

#[tokio::test]
async fn files_are_served_as_they_are() {
    let app = app().await;
    let res = get(&app, "/main.dart.js").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(text(res).await, "console.log(1);");
    let res = get(&app, "/assets/a.txt").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(text(res).await, "asset");
}

#[tokio::test]
async fn deep_link_falls_back_to_index() {
    let res = get(&app().await, "/instances/web-1/console").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(header_of(&res, "content-type").starts_with("text/html"));
    assert_eq!(text(res).await, INDEX);
}

#[tokio::test]
async fn unknown_api_path_is_json_404() {
    let app = app().await;
    for uri in ["/api/v1/nope", "/api/nope", "/api"] {
        let res = get(&app, uri).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{uri}");
        assert!(
            header_of(&res, "content-type").starts_with("application/json"),
            "{uri}"
        );
        let json: serde_json::Value = serde_json::from_str(&text(res).await).unwrap();
        assert_eq!(json["error"]["code"], "not_found", "{uri}");
    }
}

#[tokio::test]
async fn api_routes_win_over_static() {
    let web = site();
    // Files that would shadow real routes if static serving came first.
    std::fs::write(web.join("healthz"), "static healthz").unwrap();
    std::fs::create_dir_all(web.join("api/v1/diag")).unwrap();
    std::fs::write(web.join("api/v1/diag/headers"), "static diag").unwrap();
    let app = app_with(Some(web)).await;

    let res = get(&app, "/healthz").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(text(res).await, "ok");

    // A real API route (needs a session) answers with its own JSON error,
    // not index.html and not a static file.
    let res = get(&app, "/api/v1/hosts").await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(header_of(&res, "content-type").starts_with("application/json"));

    let res = get(&app, "/api/v1/diag/headers").await;
    assert_ne!(text(res).await, "static diag");
}

#[tokio::test]
async fn traversal_stays_in_web_dir() {
    let app = app().await;
    for uri in [
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/%2E%2E/secret.txt",
        "/..%2fsecret.txt",
        "/assets/../../secret.txt",
        "/assets/%2e%2e/%2e%2e/secret.txt",
        "/%252e%252e/secret.txt",
    ] {
        let res = get(&app, uri).await;
        let status = res.status();
        let body = text(res).await;
        assert!(!body.contains(SECRET), "{uri} leaked a file: {body}");
        // Either refused or answered with the SPA index; never the secret.
        assert!(
            status == StatusCode::NOT_FOUND
                || status == StatusCode::BAD_REQUEST
                || (status == StatusCode::OK && body == INDEX),
            "{uri}: {status} {body}"
        );
    }
}

#[tokio::test]
async fn index_has_security_headers() {
    let app = app().await;
    // The index three ways: directly, as `/`, and as the SPA fallback.
    for uri in ["/", "/index.html", "/some/deep/link"] {
        let res = get(&app, uri).await;
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        assert_eq!(
            header_of(&res, "content-security-policy"),
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
             style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
             font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; \
             object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
            "{uri}"
        );
        assert_eq!(
            header_of(&res, "x-content-type-options"),
            "nosniff",
            "{uri}"
        );
        assert_eq!(header_of(&res, "referrer-policy"), "no-referrer", "{uri}");
        assert_eq!(header_of(&res, "cache-control"), "no-cache", "{uri}");
    }
    // Every other static response too (a Nix-store build has a 1970 mtime, so
    // without `no-cache` the browser would keep an old main.dart.js).
    for uri in ["/main.dart.js", "/assets/a.txt"] {
        let res = get(&app, uri).await;
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        assert_security_headers(&res, uri);
        assert_eq!(header_of(&res, "cache-control"), "no-cache", "{uri}");
    }
}

fn assert_security_headers(res: &Response<Body>, what: &str) {
    assert!(
        res.headers().contains_key("content-security-policy"),
        "{what}"
    );
    assert_eq!(
        header_of(res, "x-content-type-options"),
        "nosniff",
        "{what}"
    );
    assert_eq!(header_of(res, "referrer-policy"), "no-referrer", "{what}");
    assert_eq!(header_of(res, "cache-control"), "no-cache", "{what}");
}

#[tokio::test]
async fn head_has_the_headers() {
    let res = app()
        .await
        .oneshot(Request::head("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_security_headers(&res, "HEAD /");
    assert_eq!(text(res).await, "");
}

async fn get_with(
    app: &Router,
    uri: &str,
    name: header::HeaderName,
    value: &str,
) -> Response<Body> {
    app.clone()
        .oneshot(
            Request::get(uri)
                .header(name, value)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

fn sha256_etag(content: &str) -> String {
    use sha2::Digest;
    format!(
        "\"{}\"",
        hex::encode(sha2::Sha256::digest(content.as_bytes()))
    )
}

#[tokio::test]
async fn static_files_have_content_hash_etags_and_no_last_modified() {
    let app = app().await;
    let res = get(&app, "/main.dart.js").await;
    assert_eq!(header_of(&res, "etag"), sha256_etag("console.log(1);"));
    assert!(!res.headers().contains_key("last-modified"));
    // The index, however it is reached, carries the index's tag.
    for uri in ["/", "/index.html", "/deep/link"] {
        let res = get(&app, uri).await;
        assert_eq!(header_of(&res, "etag"), sha256_etag(INDEX), "{uri}");
        assert!(!res.headers().contains_key("last-modified"), "{uri}");
    }
}

#[tokio::test]
async fn if_none_match_is_304_with_the_headers() {
    let app = app().await;
    let js = header_of(&get(&app, "/main.dart.js").await, "etag").to_string();
    let index = header_of(&get(&app, "/").await, "etag").to_string();
    for (uri, tag) in [
        ("/main.dart.js", js.as_str()),
        ("/", index.as_str()),
        ("/deep/link", index.as_str()),
    ] {
        for value in [tag.to_string(), format!("\"other\", W/{tag}"), "*".into()] {
            let res = get_with(&app, uri, header::IF_NONE_MATCH, &value).await;
            assert_eq!(res.status(), StatusCode::NOT_MODIFIED, "{uri} {value}");
            assert_security_headers(&res, uri);
            assert_eq!(header_of(&res, "etag"), tag, "{uri}");
            assert_eq!(text(res).await, "", "{uri}");
        }
    }
    // Another file's tag does not match.
    let res = get_with(&app, "/main.dart.js", header::IF_NONE_MATCH, &index).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn if_modified_since_is_ignored() {
    let app = app().await;
    for uri in ["/main.dart.js", "/"] {
        let res = get_with(
            &app,
            uri,
            header::IF_MODIFIED_SINCE,
            "Fri, 01 Jan 2100 00:00:00 GMT",
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        assert!(!text(res).await.is_empty(), "{uri}");
    }
}

#[tokio::test]
async fn same_size_change_with_same_mtime_gets_a_new_etag() {
    let web = site();
    let file = web.join("main.dart.js");
    let old = header_of(
        &get(&app_with(Some(web.clone())).await, "/main.dart.js").await,
        "etag",
    )
    .to_string();

    // A Nix-store build: same size, same (1970) mtime, different bytes.
    let mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
    std::fs::write(&file, "console.log(2);").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();

    let app = app_with(Some(web)).await;
    let res = get_with(&app, "/main.dart.js", header::IF_NONE_MATCH, &old).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_ne!(header_of(&res, "etag"), old);
    assert_eq!(text(res).await, "console.log(2);");
}

#[tokio::test]
async fn missing_file_is_404_but_app_routes_fall_back() {
    let app = app().await;
    for uri in [
        "/main.dart.js.map",
        "/favicon.ico",
        "/version.json",
        "/assets/missing.png",
    ] {
        let res = get(&app, uri).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{uri}");
        assert_security_headers(&res, uri);
        assert!(!text(res).await.contains("fake app"), "{uri}");
    }
    for uri in ["/instances/web-1", "/instances/", "/login"] {
        let res = get(&app, uri).await;
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        assert_eq!(text(res).await, INDEX, "{uri}");
    }
}

#[tokio::test]
async fn without_web_dir_nothing_is_served() {
    let app = app_with(None).await;
    for uri in ["/", "/index.html", "/api/v1/nope"] {
        let res = get(&app, uri).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{uri}");
        assert!(
            header_of(&res, "content-type").starts_with("application/json"),
            "{uri}"
        );
    }
    assert_eq!(get(&app, "/healthz").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn every_response_has_the_safe_headers() {
    // The app, static files, the health check and API refusals alike.
    let app = app().await;
    for uri in ["/", "/main.dart.js", "/healthz", "/api/v1/hosts"] {
        let res = get(&app, uri).await;
        for (name, value) in [
            (
                "strict-transport-security",
                "max-age=63072000; includeSubDomains",
            ),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
            ("x-frame-options", "DENY"),
            ("cross-origin-opener-policy", "same-origin"),
            ("cross-origin-resource-policy", "same-origin"),
        ] {
            assert_eq!(header_of(&res, name), value, "{uri}");
        }
        let policy = header_of(&res, "content-security-policy");
        assert!(policy.contains("frame-ancestors 'none'"), "{uri}: {policy}");
    }
    let api = get(&app, "/api/v1/hosts").await;
    assert_eq!(header_of(&api, "cache-control"), "no-store");
    let policy = header_of(&api, "content-security-policy");
    assert!(policy.starts_with("default-src 'none'"), "{policy}");
}
