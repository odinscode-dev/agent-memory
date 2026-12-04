use agent_memory_core::condense::{CondenseReport, CondenseStatus, NewCondenseRequest};
use sqlx::PgPool;

use crate::embed::Embedder;
use crate::store::INITIAL_TENANT;
use crate::store::{Store, StoreError};

fn for_project(project: &str) -> NewCondenseRequest {
    NewCondenseRequest {
        project: Some(project.into()),
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_request_runs_from_waiting_to_done(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let created = store
        .create_condense_request("web", &for_project("app"))
        .await
        .unwrap();
    assert_eq!(created.status, CondenseStatus::Waiting);
    assert_eq!(created.requested_by, "web");

    let running = store
        .report_condense(created.id, "laptop", &CondenseReport::Running)
        .await
        .unwrap();
    assert_eq!(running.status, CondenseStatus::Running);
    assert_eq!(running.runner.as_deref(), Some("laptop"));
    assert!(running.started_at.is_some());

    let again = store
        .report_condense(created.id, "laptop", &CondenseReport::Running)
        .await;
    assert!(matches!(again, Err(StoreError::Invalid(_))), "{again:?}");

    let stranger = store
        .report_condense(
            created.id,
            "other",
            &CondenseReport::Done {
                sessions: 1,
                entries: 1,
                note: None,
            },
        )
        .await;
    assert!(
        matches!(stranger, Err(StoreError::Invalid(_))),
        "{stranger:?}"
    );

    let done = store
        .report_condense(
            created.id,
            "laptop",
            &CondenseReport::Done {
                sessions: 3,
                entries: 7,
                note: Some("app 1a2b3c4d: transcript not on this machine".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(done.status, CondenseStatus::Done);
    assert_eq!((done.sessions, done.entries), (3, 7));
    assert!(done.finished_at.is_some());
    assert_eq!(
        done.note.as_deref(),
        Some("app 1a2b3c4d: transcript not on this machine")
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a_failed_request_keeps_its_reason(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let created = store
        .create_condense_request("web", &NewCondenseRequest::default())
        .await
        .unwrap();
    assert_eq!(created.project, None);
    store
        .report_condense(created.id, "laptop", &CondenseReport::Running)
        .await
        .unwrap();
    let failed = store
        .report_condense(
            created.id,
            "laptop",
            &CondenseReport::Failed {
                error: "claude is not logged in".into(),
                sessions: 1,
                entries: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(failed.status, CondenseStatus::Failed);
    assert_eq!(failed.error.as_deref(), Some("claude is not logged in"));
    assert_eq!((failed.sessions, failed.entries), (1, 2));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_request_nobody_starts_expires(pool: PgPool) {
    let store = Store::new(pool.clone(), Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let created = store
        .create_condense_request("web", &for_project("app"))
        .await
        .unwrap();
    sqlx::query(
        "update condense_requests set requested_at = now() - interval '11 minutes' where id = $1",
    )
    .bind(created.id)
    .execute(&pool)
    .await
    .unwrap();

    let expired = store.condense_request(created.id).await.unwrap();
    assert_eq!(expired.status, CondenseStatus::Expired);
    let start = store
        .report_condense(created.id, "laptop", &CondenseReport::Running)
        .await;
    assert!(matches!(start, Err(StoreError::Invalid(_))), "{start:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn requests_of_a_project_include_those_for_every_project(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    store
        .create_condense_request("web", &for_project("app"))
        .await
        .unwrap();
    store
        .create_condense_request("web", &for_project("other"))
        .await
        .unwrap();
    store
        .create_condense_request("web", &NewCondenseRequest::default())
        .await
        .unwrap();

    let app = store.condense_requests(Some("app"), 5).await.unwrap();
    assert_eq!(app.len(), 2);
    assert_eq!(app[0].project, None, "newest first");
    assert_eq!(store.condense_requests(None, 5).await.unwrap().len(), 3);
    assert_eq!(store.condense_requests(None, 2).await.unwrap().len(), 2);

    let unknown = store
        .create_condense_request("web", &for_project("bad name"))
        .await;
    assert!(unknown.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn a_silent_running_request_fails_and_signs_of_life_keep_it(pool: PgPool) {
    let store = Store::new(pool.clone(), Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let mut ids = Vec::new();
    for _ in 0..2 {
        let created = store
            .create_condense_request("web", &for_project("app"))
            .await
            .unwrap();
        store
            .report_condense(created.id, "laptop", &CondenseReport::Running)
            .await
            .unwrap();
        ids.push(created.id);
    }
    sqlx::query("update condense_requests set started_at = now() - interval '31 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    // The second one reported in a minute ago and stays.
    sqlx::query(
        "update condense_requests set alive_at = now() - interval '1 minute' where id = $1",
    )
    .bind(ids[1])
    .execute(&pool)
    .await
    .unwrap();

    let silent = store.condense_request(ids[0]).await.unwrap();
    assert_eq!(silent.status, CondenseStatus::Failed);
    assert!(
        silent
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("no sign of life"),
        "{:?}",
        silent.error
    );
    let alive = store.condense_request(ids[1]).await.unwrap();
    assert_eq!(alive.status, CondenseStatus::Running);
    store
        .report_condense(ids[1], "laptop", &CondenseReport::Alive)
        .await
        .unwrap();
    assert!(
        store
            .report_condense(ids[0], "laptop", &CondenseReport::Alive)
            .await
            .is_err(),
        "too late once given up"
    );
    assert!(
        store
            .report_condense(ids[1], "other", &CondenseReport::Alive)
            .await
            .is_err(),
        "only the runner reports signs of life"
    );
}
