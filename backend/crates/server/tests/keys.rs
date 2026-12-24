use std::collections::BTreeSet;

use server::auth::session::token_hash;
use server::db;
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey, StoreError};
use sqlx::Row;

const NOW: i64 = 1_700_000_000;
const DAY: i64 = 86_400;

async fn insert_host(pool: &sqlx::SqlitePool, id: &str, name: &str) {
    sqlx::query("INSERT INTO hosts (id, name, created_at) VALUES (?, ?, ?)")
        .bind(id)
        .bind(name)
        .bind(NOW)
        .execute(pool)
        .await
        .unwrap();
}

fn new_key(name: &str, hosts: KeyHosts) -> NewKey {
    NewKey {
        name: name.to_owned(),
        hosts,
        permissions: Permissions {
            hosts: ReadLevel::Read,
            instances: Level::Read,
            ..Permissions::default()
        },
        host_shell_until: None,
        expires_at: NOW + 30 * DAY,
    }
}

fn is_valid_token(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("iui_") else {
        return false;
    };
    rest.len() == 43
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[tokio::test]
async fn create_stores_only_the_hash() {
    let pool = db::open_in_memory().await.unwrap();
    let (id, token) = store::create(&pool, &new_key("agent-1", KeyHosts::All), NOW)
        .await
        .unwrap();

    assert!(is_valid_token(&token), "unexpected token shape");

    let row = sqlx::query(
        "SELECT id, name, token_hash, enabled, all_hosts, permissions, \
                host_shell_until, created_at, expires_at, last_used, last_ip \
         FROM api_keys WHERE id = ?",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let stored_hash: String = row.get("token_hash");
    assert_eq!(stored_hash, token_hash(&token));

    // No text column of the row contains the raw token or its secret suffix.
    let secret = token.strip_prefix("iui_").unwrap();
    for col in ["name", "token_hash", "permissions"] {
        let val: String = row.get(col);
        assert!(!val.contains(&token), "column {col} leaked token");
        assert!(!val.contains(secret), "column {col} leaked secret");
    }
    let last_ip: Option<String> = row.get("last_ip");
    assert!(last_ip.is_none());

    let grant = store::by_id(&pool, id).await.unwrap().unwrap();
    assert_eq!(grant.id, id);
    assert_eq!(grant.name, "agent-1");
    assert!(grant.enabled);
    assert_eq!(grant.hosts, KeyHosts::All);
    assert_eq!(grant.permissions.hosts, ReadLevel::Read);
    assert_eq!(grant.permissions.instances, Level::Read);
    assert_eq!(grant.expires_at, NOW + 30 * DAY);
    assert_eq!(grant.host_shell_until, None);

    // Duplicate name is rejected with StoreError::NameTaken.
    let dup = store::create(&pool, &new_key("agent-1", KeyHosts::All), NOW).await;
    assert!(matches!(dup, Err(StoreError::NameTaken)));
}

#[tokio::test]
async fn find_needs_the_whole_token() {
    let pool = db::open_in_memory().await.unwrap();
    let (id, token) = store::create(&pool, &new_key("agent-1", KeyHosts::All), NOW)
        .await
        .unwrap();

    let found = store::find(&pool, &token).await.unwrap().unwrap();
    assert_eq!(found.id, id);

    // Prefix, suffix without "iui_", or a single altered character must not match.
    let prefix = &token[..token.len() - 1];
    assert!(store::find(&pool, prefix).await.unwrap().is_none());
    let without_prefix = token.strip_prefix("iui_").unwrap();
    assert!(store::find(&pool, without_prefix).await.unwrap().is_none());
    let mut flipped = token.clone();
    let last = flipped.pop().unwrap();
    flipped.push(if last == 'a' { 'b' } else { 'a' });
    assert!(store::find(&pool, &flipped).await.unwrap().is_none());
    assert!(store::find(&pool, "").await.unwrap().is_none());

    // Turning off all keys disables it in the database.
    let turned_off = store::turn_off_all(&pool).await.unwrap();
    assert_eq!(turned_off, 1);
    let after = store::find(&pool, &token).await.unwrap().unwrap();
    assert!(!after.enabled);
    assert!(!after.live(NOW));
    // Calling again affects 0 rows.
    assert_eq!(store::turn_off_all(&pool).await.unwrap(), 0);
}

#[tokio::test]
async fn twenty_first_key_is_refused() {
    let pool = db::open_in_memory().await.unwrap();
    for i in 1..=20 {
        store::create(&pool, &new_key(&format!("key-{i}"), KeyHosts::All), NOW)
            .await
            .unwrap();
    }
    let err = store::create(&pool, &new_key("key-21", KeyHosts::All), NOW).await;
    assert!(matches!(err, Err(StoreError::TooMany)));
}

#[tokio::test]
async fn deleting_a_host_takes_it_off_the_key() {
    let pool = db::open_in_memory().await.unwrap();
    insert_host(&pool, "h1", "phone-1").await;
    insert_host(&pool, "h2", "phone-2").await;

    let hosts = KeyHosts::Only(BTreeSet::from(["h1".to_owned(), "h2".to_owned()]));
    let (id, _) = store::create(&pool, &new_key("scoped", hosts), NOW)
        .await
        .unwrap();

    let before = store::by_id(&pool, id).await.unwrap().unwrap();
    assert!(before.sees("h1"));
    assert!(before.sees("h2"));

    sqlx::query("DELETE FROM hosts WHERE id = ?")
        .bind("h1")
        .execute(&pool)
        .await
        .unwrap();

    let after = store::by_id(&pool, id).await.unwrap().unwrap();
    assert!(!after.sees("h1"));
    assert!(after.sees("h2"));
    assert_eq!(
        after.hosts,
        KeyHosts::Only(BTreeSet::from(["h2".to_owned()]))
    );
}
