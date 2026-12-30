use std::os::unix::fs::PermissionsExt;

use server::auth::{MIN_PASSWORD_LEN, create_user, password};
use server::db;
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Row, SqlitePool};

const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const PASSWORD: &str = "correct horse battery";

#[tokio::test]
async fn migrations_seed_two_registries() {
    let pool = db::open_in_memory().await.unwrap();
    let rows = sqlx::query("SELECT name, url FROM registries ORDER BY name")
        .fetch_all(&pool)
        .await
        .unwrap();
    let got: Vec<(String, String)> = rows.iter().map(|r| (r.get("name"), r.get("url"))).collect();
    assert_eq!(
        got,
        [
            ("docker.io".to_owned(), "https://docker.io".to_owned()),
            ("ghcr.io".to_owned(), "https://ghcr.io".to_owned()),
        ]
    );
}

#[tokio::test]
async fn admin_init_refuses_second_user() {
    let pool = db::open_in_memory().await.unwrap();
    create_user(&pool, "alice", PASSWORD, SECRET).await.unwrap();
    let err = create_user(&pool, "bob", PASSWORD, SECRET)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("already exists"), "{err:#}");
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn create_user_stores_hash_and_secret() {
    let pool = db::open_in_memory().await.unwrap();
    create_user(&pool, "alice", PASSWORD, SECRET).await.unwrap();
    let row = sqlx::query("SELECT username, password_hash, totp_secret, created_at FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("username"), "alice");
    let hash: String = row.get("password_hash");
    assert_ne!(hash, PASSWORD);
    assert!(password::verify(PASSWORD, &hash));
    assert_eq!(row.get::<String, _>("totp_secret"), SECRET);
    assert!(row.get::<i64, _>("created_at") > 1_700_000_000);
}

#[tokio::test]
async fn create_user_rejects_bad_input() {
    let pool = db::open_in_memory().await.unwrap();
    let short = "x".repeat(MIN_PASSWORD_LEN - 1);
    assert!(create_user(&pool, "alice", &short, SECRET).await.is_err());
    for name in ["", "a:b", "has space", &"n".repeat(65)] {
        assert!(
            create_user(&pool, name, PASSWORD, SECRET).await.is_err(),
            "{name:?}"
        );
    }
    assert!(
        create_user(&pool, "alice", PASSWORD, "not base32!")
            .await
            .is_err()
    );
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn open_creates_private_dir_and_persists() {
    let base = std::env::temp_dir().join(format!("incus-ui-db-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("data");

    let pool = db::open(&dir).await.unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    create_user(&pool, "alice", PASSWORD, SECRET).await.unwrap();
    pool.close().await;

    // Reopening runs the migrations again without harm and keeps the data.
    let pool = db::open(&dir).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM registries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 2);
    pool.close().await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn foreign_keys_are_enforced() {
    let pool = db::open_in_memory().await.unwrap();
    let res = sqlx::query(
        "INSERT INTO sessions (user_id, token_hash, created_at, last_seen, fresh_until) \
         VALUES (999, 'x', 0, 0, 0)",
    )
    .execute(&pool)
    .await;
    assert!(res.is_err());
}

#[tokio::test]
async fn open_makes_existing_dir_and_files_private() {
    let dir = std::env::temp_dir().join(format!("incus-ui-db-perm-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A loose umask, as a service manager might leave it.
    let pool = db::open(&dir).await.unwrap();
    create_user(&pool, "alice", PASSWORD, SECRET).await.unwrap();

    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("incus-ui.db")), 0o600);
    // Whatever SQLite keeps beside the database (-wal, -shm) must be private too.
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(mode(&path) & 0o077, 0, "{}", path.display());
    }
    pool.close().await;
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A later release may have left a migration that this one doesn't know.
#[tokio::test]
async fn a_newer_database_opens() {
    let dir = std::env::temp_dir().join(format!("incus-ui-db-newer-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pool = db::open(&dir).await.unwrap();
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (9999, 'from the future', 1, x'00', 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;
    db::open(&dir).await.unwrap().close().await;
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Both ways back to 0.4 in docs/guides/guide-dev-setup.md. It knows only the
/// first two migrations and refuses others.
#[tokio::test]
async fn ways_back_to_0_4() {
    let base = std::env::temp_dir().join(format!("incus-ui-db-back-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (dir, copy) = (base.join("data"), base.join("copy.db"));
    let file = dir.join("incus-ui.db");
    std::fs::create_dir_all(&dir).unwrap();
    let known = sqlx::migrate!("./migrations").iter().take(2).cloned();
    let old = Migrator::with_migrations(known.collect());
    let open_old = async || {
        let options = SqliteConnectOptions::new()
            .filename(&file)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(options).await.unwrap();
        let result = old.run(&pool).await;
        (pool, result)
    };

    let (pool, result) = open_old().await;
    result.unwrap();
    create_user(&pool, "alice", PASSWORD, SECRET).await.unwrap();
    pool.close().await;
    std::fs::copy(&file, &copy).unwrap();
    db::open(&dir).await.unwrap().close().await;
    let (pool, result) = open_old().await;
    assert!(
        matches!(result, Err(MigrateError::VersionMissing(3))),
        "{result:?}"
    );

    // Without the migrations added after 0.4.
    sqlx::raw_sql(
        "DROP TABLE rdp_tokens; DROP TABLE host_samples; DROP TABLE host_samples_5m; DROP TABLE metrics_settings; \
         DROP TABLE jobs; DROP TABLE api_key_activity; DROP TABLE api_key_hosts; DROP TABLE api_keys; \
         DROP TABLE host_update_runs; DROP TABLE update_rollouts; DROP TABLE cloud_init_snippets; \
         DELETE FROM _sqlx_migrations WHERE version IN (3, 4, 5, 6, 7, 8, 9, 10);",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;
    let (pool, result) = open_old().await;
    result.unwrap();
    pool.close().await;
    // And forward again.
    db::open(&dir).await.unwrap().close().await;

    // With the copy.
    std::fs::copy(&copy, &file).unwrap();
    let (pool, result) = open_old().await;
    result.unwrap();
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(users, 1);
    pool.close().await;
    std::fs::remove_dir_all(&base).unwrap();
}
