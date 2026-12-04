use agent_memory_core::{RelationKind, RememberRequest};
use sqlx::PgPool;

use super::*;
use crate::embed::Embedder;
use crate::store::INITIAL_TENANT;

fn store(pool: PgPool) -> Store {
    Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT)
}

fn entry(path: &str, summary: &str) -> RememberRequest {
    serde_json::from_value(serde_json::json!({
        "path": path, "kind": "decision", "summary": summary, "body": "first line\nsecond line"
    }))
    .unwrap()
}

fn change(from: &str, kind: RelationKind, to: &str) -> RelationChange {
    RelationChange {
        from: from.into(),
        kind,
        to: to.into(),
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn listing_separates_current_expired_and_superseded(pool: PgPool) {
    let store = store(pool);
    store
        .remember("a", entry("app/decisions/old", "Old way"))
        .await
        .unwrap();
    store
        .remember("a", entry("app/decisions/new", "New way"))
        .await
        .unwrap();
    store
        .remember("a", entry("app/decisions/gone", "Gone"))
        .await
        .unwrap();
    store.forget("a", "app/decisions/gone").await.unwrap();
    store
        .relate(&change(
            "app/decisions/new",
            RelationKind::Supersedes,
            "app/decisions/old",
        ))
        .await
        .unwrap();

    let paths = |listing: Vec<EntryListing>| {
        let mut paths: Vec<String> = listing.into_iter().map(|e| e.path).collect();
        paths.sort();
        paths
    };
    let current = store
        .browse_entries("app", None, EntryFilter::Current)
        .await
        .unwrap();
    assert_eq!(paths(current), ["app/decisions/new"]);
    let expired = store
        .browse_entries("app", None, EntryFilter::Expired)
        .await
        .unwrap();
    assert_eq!(paths(expired), ["app/decisions/gone"]);
    let superseded = store
        .browse_entries("app", None, EntryFilter::Superseded)
        .await
        .unwrap();
    assert_eq!(superseded[0].superseded_by, ["app/decisions/new"]);
    let all = store
        .browse_entries("app", Some(Kind::Decision), EntryFilter::All)
        .await
        .unwrap();
    assert_eq!(all.len(), 3);
    let facts = store
        .browse_entries("app", Some(Kind::Fact), EntryFilter::All)
        .await
        .unwrap();
    assert!(facts.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn versions_include_the_current_one(pool: PgPool) {
    let store = store(pool);
    store
        .remember("a", entry("app/facts/port", "Port 7600"))
        .await
        .unwrap();
    store
        .remember("b", entry("app/facts/port", "Port 7601"))
        .await
        .unwrap();
    let versions = store.entry_versions("app/facts/port").await.unwrap();
    let seen: Vec<(i32, &str, &str)> = versions
        .iter()
        .map(|v| (v.version, v.summary.as_str(), v.author.as_str()))
        .collect();
    assert_eq!(seen, [(2, "Port 7601", "b"), (1, "Port 7600", "a")]);
    assert!(store.entry_versions("app/facts/none").await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn relations_are_added_and_removed(pool: PgPool) {
    let store = store(pool);
    store
        .remember("a", entry("app/notes/one", "One"))
        .await
        .unwrap();
    store
        .remember("a", entry("app/notes/two", "Two"))
        .await
        .unwrap();
    let link = change("app/notes/one", RelationKind::RelatesTo, "app/notes/two");
    store.relate(&link).await.unwrap();
    store.relate(&link).await.unwrap();
    assert_eq!(
        store
            .read("app/notes/one")
            .await
            .unwrap()
            .unwrap()
            .relations
            .len(),
        1
    );

    store.unrelate(&link).await.unwrap();
    assert!(
        store
            .read("app/notes/one")
            .await
            .unwrap()
            .unwrap()
            .relations
            .is_empty()
    );
    assert!(matches!(
        store.unrelate(&link).await,
        Err(StoreError::NotFound(_))
    ));
    let own = change("app/notes/one", RelationKind::RelatesTo, "app/notes/one");
    assert!(matches!(
        store.relate(&own).await,
        Err(StoreError::Invalid(_))
    ));
}
