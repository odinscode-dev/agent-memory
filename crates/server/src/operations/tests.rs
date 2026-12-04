use agent_memory_core::{RememberRequest, SessionEvent};
use sqlx::PgPool;

use super::*;
use crate::embed::Embedder;
use crate::store::DEFAULT_VECTOR_MAX_DISTANCE;
use crate::store::INITIAL_TENANT;
use agent_memory_core::Role;

fn store(pool: PgPool) -> Store {
    Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT)
}

fn entry(path: &str, summary: &str) -> RememberRequest {
    serde_json::from_value(serde_json::json!({"path": path, "kind": "fact", "summary": summary}))
        .unwrap()
}

fn event(id: &str, kind: &str) -> SessionEvent {
    serde_json::from_value(serde_json::json!({
        "session_id": id, "project": "app", "agent": "claude", "event": kind, "reason": "exit"
    }))
    .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn probe_shows_distances_without_cutting_off(pool: PgPool) {
    let store = store(pool);
    store
        .remember("a", entry("app/facts/port", "Server port 7600"))
        .await
        .unwrap();
    store
        .remember("a", entry("app/facts/db", "Postgres with pgvector"))
        .await
        .unwrap();
    store
        .remember("a", entry("other/facts/x", "Server port elsewhere"))
        .await
        .unwrap();

    let probe = store.search_probe("app", "server port").await.unwrap();
    assert!((probe.max_distance - DEFAULT_VECTOR_MAX_DISTANCE).abs() < f64::EPSILON);
    let paths: Vec<&str> = probe.hits.iter().map(|h| h.path.as_str()).collect();
    assert_eq!(
        paths.len(),
        2,
        "every entry of the project, none of others: {paths:?}"
    );
    assert!(
        probe
            .hits
            .windows(2)
            .all(|w| w[0].distance <= w[1].distance)
    );
    let port = probe
        .hits
        .iter()
        .find(|h| h.path == "app/facts/port")
        .unwrap();
    assert!(port.words);
    let db = probe
        .hits
        .iter()
        .find(|h| h.path == "app/facts/db")
        .unwrap();
    assert!(!db.words);
    assert!(store.search_probe("app", " ").await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn sessions_and_clients_are_listed(pool: PgPool) {
    let store = store(pool);
    store
        .record_session("test", &event("s1", "start"))
        .await
        .unwrap();
    store
        .record_session("test", &event("s1", "end"))
        .await
        .unwrap();
    store
        .record_session("test", &event("s2", "start"))
        .await
        .unwrap();
    let sessions = store.session_history("app").await.unwrap();
    let seen: Vec<(&str, bool, bool)> = sessions
        .iter()
        .map(|s| (s.id.as_str(), s.ended_at.is_some(), s.needs_condensing))
        .collect();
    assert_eq!(seen, [("s2", false, false), ("s1", true, true)]);

    let token = store
        .create_client("laptop", "odin", Role::Admin)
        .await
        .unwrap();
    store
        .create_client("idle", "odin", Role::Admin)
        .await
        .unwrap();
    store.sign_in(&token).await.unwrap().unwrap();
    let clients = store.clients().await.unwrap();
    let seen: Vec<(&str, bool, i64)> = clients
        .iter()
        .map(|c| (c.name.as_str(), c.last_used_at.is_some(), c.web_sessions))
        .collect();
    assert_eq!(seen, [("laptop", true, 1), ("idle", false, 0)]);
}
