use std::time::Duration;

use agent_memory_core::code::{CodeSearchRequest, Direction, GraphMapRequest};
use agent_memory_core::{Kind, RememberRequest};
use serde_json::json;
use sqlx::PgPool;

use super::*;
use crate::embed::Embedder;
use crate::store::INITIAL_TENANT;
use crate::window::IndexWindow;

fn sample_graph(commit: &str) -> Vec<u8> {
    json!({
        "directed": false,
        "built_at_commit": commit,
        "nodes": [
            {"id": "f_alert", "label": "alert.ts", "file_type": "code",
             "source_file": "src/alert.ts", "source_location": "L1"},
            {"id": "c_alert", "label": "AlertComponent", "file_type": "code", "_callable": true,
             "_callable_class": true, "source_file": "src/alert.ts", "source_location": "L5"},
            {"id": "m_dismiss", "label": ".dismiss()", "file_type": "code", "_callable": true,
             "source_file": "src/alert.ts", "source_location": "L9"},
            {"id": "f_page", "label": "page.ts", "file_type": "code",
             "source_file": "src/page.ts", "source_location": "L1"},
            {"id": "fn_show", "label": "showWarning()", "file_type": "code", "_callable": true,
             "source_file": "src/page.ts", "source_location": "L3"},
            {"id": "f_util", "label": "util.ts", "file_type": "code",
             "source_file": "src/util.ts", "source_location": "L1"}
        ],
        "links": [
            {"source": "f_alert", "target": "c_alert", "relation": "contains"},
            {"source": "c_alert", "target": "m_dismiss", "relation": "method"},
            {"source": "f_page", "target": "fn_show", "relation": "contains"},
            {"source": "fn_show", "target": "m_dismiss", "relation": "calls"},
            {"source": "f_page", "target": "f_alert", "relation": "imports_from"},
            {"source": "f_page", "target": "f_alert", "relation": "imports_from"},
            {"source": "f_page", "target": "missing", "relation": "imports_from"}
        ]
    })
    .to_string()
    .into_bytes()
}

async fn uploaded(pool: PgPool) -> Store {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    store
        .upload_graph("claude", "app", &sample_graph("abc123456789"), None)
        .await
        .unwrap();
    wait_ready(&store).await;
    store
}

async fn wait_ready(store: &Store) {
    for _ in 0..100 {
        let status = store.graph_status("app").await.unwrap().unwrap();
        if status.status == "ready" && status.pending == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("graph did not finish indexing");
}

fn same_named_files() -> Vec<u8> {
    json!({
        "directed": false,
        "built_at_commit": "def",
        "nodes": [
            {"id": "f_server", "label": "server/src/code.rs", "file_type": "code",
             "source_file": "crates/server/src/code.rs", "source_location": "L1"},
            {"id": "f_core", "label": "core/src/code.rs", "file_type": "code",
             "source_file": "crates/core/src/code.rs", "source_location": "L1"},
            {"id": "s_hit", "label": "CodeHit", "file_type": "code",
             "source_file": "crates/core/src/code.rs", "source_location": "L8"},
            {"id": "s_suffix", "label": "src/code.rs", "file_type": "code",
             "source_file": "crates/core/src/xsrc/code.rs", "source_location": "L9"}
        ],
        "links": [
            {"source": "f_core", "target": "s_hit", "relation": "contains"},
            {"source": "f_server", "target": "f_core", "relation": "imports_from"}
        ]
    })
    .to_string()
    .into_bytes()
}

#[test]
fn files_labelled_with_part_of_their_path_are_files() {
    let file: GraphFile = serde_json::from_slice(&same_named_files()).unwrap();
    let (nodes, _) = prepare(file);
    let kind = |id: &str| nodes.iter().find(|n| n.id == id).unwrap().kind.clone();
    assert_eq!(kind("f_server"), "file");
    assert_eq!(kind("f_core"), "file");
    assert_eq!(kind("s_suffix"), "symbol", "only whole path segments count");
    let hit = nodes.iter().find(|n| n.id == "s_hit").unwrap();
    assert_eq!(hit.qualified, "CodeHit", "not named after the file");
}

#[sqlx::test(migrations = "./migrations")]
async fn same_named_files_are_found_by_path(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    store
        .upload_graph("claude", "app", &same_named_files(), None)
        .await
        .unwrap();
    wait_ready(&store).await;
    let node = store
        .resolve_node("app", "crates/core/src/code.rs")
        .await
        .unwrap();
    assert_eq!(node.id, "f_core");
    assert_eq!(node.kind, "file");
}

#[test]
fn split_words_breaks_identifiers_and_paths() {
    assert_eq!(split_words("iconFuelCan"), "icon fuel can");
    assert_eq!(
        split_words("src/lib/HTTPClient2.ts"),
        "src lib httpclient 2 ts"
    );
    assert_eq!(split_words(".dismiss()"), "dismiss");
}

#[test]
fn prepare_names_methods_after_their_class_and_drops_bad_edges() {
    let file: GraphFile = serde_json::from_slice(&sample_graph("c")).unwrap();
    let (nodes, edges) = prepare(file);
    let by_id = |id: &str| nodes.iter().find(|n| n.id == id).unwrap();
    assert_eq!(by_id("m_dismiss").qualified, "AlertComponent.dismiss()");
    assert_eq!(by_id("m_dismiss").kind, "function");
    assert_eq!(by_id("c_alert").kind, "class");
    assert_eq!(by_id("f_alert").kind, "file");
    assert_eq!(by_id("c_alert").qualified, "AlertComponent");
    assert_eq!(edges.len(), 5);
}

#[test]
fn shortest_path_ignores_direction() {
    let edges = vec![
        ("a".into(), "b".into(), "calls".into()),
        ("c".into(), "b".into(), "calls".into()),
    ];
    assert_eq!(
        shortest_path(&edges, "a", "c"),
        vec![
            ("b".to_owned(), "calls".to_owned(), true),
            ("c".to_owned(), "calls".to_owned(), false)
        ]
    );
    assert!(shortest_path(&edges, "a", "z").is_empty());
}

#[test]
fn dependents_include_users_of_contained_nodes() {
    let file: GraphFile = serde_json::from_slice(&sample_graph("c")).unwrap();
    let (_, edges) = prepare(file);
    let found = dependents(&edges, "f_alert", 2);
    let ids: Vec<&str> = found.iter().map(|f| f.0.as_str()).collect();
    assert!(ids.contains(&"fn_show"), "{found:?}");
    assert!(ids.contains(&"f_page"), "{found:?}");
    assert!(!ids.contains(&"f_util"));
}

#[sqlx::test(migrations = "./migrations")]
async fn graph_map_keeps_the_best_connected_nodes(pool: PgPool) {
    let store = uploaded(pool).await;
    let all = store
        .graph_map("app", &GraphMapRequest::default())
        .await
        .unwrap();
    assert_eq!(all.commit, "abc123456789");
    assert_eq!(all.nodes.len(), 6);
    assert!(!all.truncated);
    assert_eq!(all.edges.len(), 5, "duplicates and dangling links are gone");
    let page = all.nodes.iter().find(|n| n.id == "f_page").unwrap();
    assert_eq!((page.degree, page.kind.as_str()), (2, "file"));

    let top = store
        .graph_map(
            "app",
            &GraphMapRequest {
                limit: Some(2),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(top.truncated);
    assert_eq!(top.matching, 6);
    assert_eq!(top.nodes.len(), 2);
    assert!(top.nodes.iter().all(|n| n.degree == 2));
    let kept: Vec<&str> = top.nodes.iter().map(|n| n.id.as_str()).collect();
    assert!(
        top.edges
            .iter()
            .all(|e| kept.contains(&e.source.as_str()) && kept.contains(&e.target.as_str()))
    );

    let files = store
        .graph_map(
            "app",
            &GraphMapRequest {
                kinds: vec!["file".into()],
                prefix: Some("./src/a".into()),
                limit: None,
            },
        )
        .await
        .unwrap();
    let ids: Vec<&str> = files.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["f_alert"]);
    assert!(files.edges.is_empty());

    let missing = store.graph_map("nope", &GraphMapRequest::default()).await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));
}

#[sqlx::test(migrations = "./migrations")]
async fn upload_indexes_every_node(pool: PgPool) {
    let store = uploaded(pool.clone()).await;
    let status = store.graph_status("app").await.unwrap().unwrap();
    assert_eq!(status.commit, "abc123456789");
    assert_eq!((status.node_count, status.edge_count), (6, 5));
    let missing: i64 =
        sqlx::query_scalar("select count(*) from code_nodes where embedding is null")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(missing, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn upload_rejects_files_without_commit(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let body = br#"{"nodes": [], "links": []}"#;
    assert!(
        store
            .upload_graph("claude", "app", body, None)
            .await
            .is_err()
    );
    assert!(
        store
            .upload_graph("claude", "app", b"not json", Some("c".into()))
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn reupload_keeps_embeddings_of_unchanged_nodes_and_drops_removed_ones(pool: PgPool) {
    let store = uploaded(pool.clone()).await;
    let mut graph: serde_json::Value = serde_json::from_slice(&sample_graph("def")).unwrap();
    let nodes = graph["nodes"].as_array_mut().unwrap();
    nodes.retain(|n| n["id"] != "f_util");
    nodes[4]["label"] = json!("showAlert()");
    store
        .upload_graph("claude", "app", graph.to_string().as_bytes(), None)
        .await
        .unwrap();
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "select id, embedding is null from code_nodes where project = 'app' order by id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(!rows.iter().any(|(id, _)| id == "f_util"));
    let pending: Vec<&str> = rows.iter().filter(|r| r.1).map(|r| r.0.as_str()).collect();
    assert!(pending.iter().all(|id| *id == "fn_show"), "{pending:?}");
    wait_ready(&store).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn search_finds_nodes_by_identifier_words(pool: PgPool) {
    let store = uploaded(pool).await;
    let hits = store
        .code_search(&CodeSearchRequest {
            project: "app".into(),
            query: "dismiss alert".into(),
            limit: Some(3),
        })
        .await
        .unwrap();
    assert_eq!(hits[0].node.id, "m_dismiss");
}

#[sqlx::test(migrations = "./migrations")]
async fn nodes_resolve_by_id_file_and_name(pool: PgPool) {
    let store = uploaded(pool).await;
    assert_eq!(
        store.resolve_node("app", "m_dismiss").await.unwrap().id,
        "m_dismiss"
    );
    assert_eq!(
        store.resolve_node("app", "./src/page.ts").await.unwrap().id,
        "f_page"
    );
    assert_eq!(
        store
            .resolve_node("app", "AlertComponent.dismiss()")
            .await
            .unwrap()
            .id,
        "m_dismiss"
    );
    assert_eq!(
        store.resolve_node("app", "showWarning").await.unwrap().id,
        "fn_show"
    );
    assert!(matches!(
        store.resolve_node("app", "nothing").await,
        Err(StoreError::NotFound(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn neighbors_path_and_impact(pool: PgPool) {
    let store = uploaded(pool).await;

    let incoming = store
        .code_neighbors("app", "m_dismiss", Direction::Incoming)
        .await
        .unwrap();
    let relations: Vec<&str> = incoming
        .neighbors
        .iter()
        .map(|n| n.relation.as_str())
        .collect();
    assert_eq!(relations, vec!["calls", "method"]);
    assert!(incoming.neighbors.iter().all(|n| !n.outgoing));

    let path = store
        .code_path("app", "showWarning", "src/alert.ts")
        .await
        .unwrap();
    assert!(!path.steps.is_empty());
    assert_eq!(path.steps.last().unwrap().node.id, "f_alert");

    let impact = store
        .code_impact("app", "src/alert.ts", Some(2))
        .await
        .unwrap();
    let ids: Vec<&str> = impact
        .dependents
        .iter()
        .map(|d| d.node.id.as_str())
        .collect();
    assert!(
        ids.contains(&"fn_show") && ids.contains(&"f_page"),
        "{ids:?}"
    );

    assert!(store.code_impact("other", "x", None).await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn file_context_lists_symbols_users_and_entries(pool: PgPool) {
    let store = uploaded(pool).await;
    store
        .remember(
            "claude",
            RememberRequest {
                path: "app/decisions/alert-api".into(),
                kind: Kind::Decision,
                summary: "Alerts are dismissed only through dismiss()".into(),
                overview: None,
                body: None,
                tags: vec![],
                valid_until: None,
                extra: None,
                code_refs: vec!["./src/alert.ts".into()],
                relations: vec![],
            },
        )
        .await
        .unwrap();

    let context = store.code_file("app", "src/alert.ts").await.unwrap();
    assert_eq!(context.nodes[0].kind, "file");
    assert_eq!(context.used_by, vec!["src/page.ts"]);
    assert_eq!(context.entries[0].path, "app/decisions/alert-api");
    assert!(store.code_file("app", "src/none.ts").await.is_err());

    let briefing = store.context("app").await.unwrap();
    assert!(briefing.contains("Code graph of `app`: commit abc12345, 6 nodes, 5 edges, ready."));
}

/// A daily window that starts in an hour, so that it is closed during the test.
fn closed_window() -> IndexWindow {
    let now = Utc::now();
    IndexWindow::Daily {
        start: (now + chrono::Duration::hours(1)).time(),
        end: (now + chrono::Duration::hours(2)).time(),
        zone: chrono_tz::UTC,
    }
}

async fn pending(pool: &PgPool) -> i64 {
    sqlx::query_scalar("select count(*) from code_nodes where embedding is null")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn upload_outside_window_queues_but_finds_identifiers(pool: PgPool) {
    let store = Store::new(pool.clone(), Embedder::hashing())
        .in_tenant(INITIAL_TENANT)
        .with_index_window(closed_window());
    let status = store
        .upload_graph("claude", "app", &sample_graph("abc"), None)
        .await
        .unwrap();
    assert_eq!((status.status.as_str(), status.pending), ("queued", 6));
    assert!(status.summary_line().contains("graph index"));

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(pending(&pool).await, 6, "embedded outside the window");

    let hits = store
        .code_search(&CodeSearchRequest {
            project: "app".into(),
            query: "showWarning".into(),
            limit: Some(3),
        })
        .await
        .unwrap();
    assert_eq!(hits[0].node.id, "fn_show");
}

#[sqlx::test(migrations = "./migrations")]
async fn index_now_runs_outside_the_window(pool: PgPool) {
    let store = Store::new(pool.clone(), Embedder::hashing())
        .in_tenant(INITIAL_TENANT)
        .with_index_window(closed_window());
    store
        .upload_graph("claude", "app", &sample_graph("abc"), None)
        .await
        .unwrap();
    // The indexer runs in the background and may finish such a small graph before the status is
    // read back, so both states are a correct answer.
    let status = store.index_now("app").await.unwrap();
    assert!(
        matches!(status.status.as_str(), "indexing" | "ready"),
        "unexpected status {}",
        status.status
    );
    wait_ready(&store).await;
    assert_eq!(pending(&pool).await, 0);
    assert!(matches!(
        store.index_now("other").await,
        Err(StoreError::NotFound(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn scheduler_starts_queued_graphs_when_the_window_opens(pool: PgPool) {
    let closed = Store::new(pool.clone(), Embedder::hashing())
        .in_tenant(INITIAL_TENANT)
        .with_index_window(closed_window());
    closed
        .upload_graph("claude", "app", &sample_graph("abc"), None)
        .await
        .unwrap();
    closed.start_due_indexing().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(pending(&pool).await, 6);

    let open = closed.with_index_window(IndexWindow::Always);
    open.start_due_indexing().await.unwrap();
    wait_ready(&open).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn unfinished_graphs_go_back_to_the_queue_outside_the_window(pool: PgPool) {
    let store = Store::new(pool.clone(), Embedder::hashing())
        .in_tenant(INITIAL_TENANT)
        .with_index_window(closed_window());
    store
        .upload_graph("claude", "app", &sample_graph("abc"), None)
        .await
        .unwrap();
    // As left behind by a server that stopped while indexing.
    sqlx::query("update code_graphs set status = 'indexing'")
        .execute(&pool)
        .await
        .unwrap();
    store.start_due_indexing().await.unwrap();
    assert_eq!(
        store.graph_status("app").await.unwrap().unwrap().status,
        "queued"
    );

    // An indexer started without request stops at the closed window, too.
    sqlx::query("update code_graphs set status = 'indexing'")
        .execute(&pool)
        .await
        .unwrap();
    store.spawn_indexer("app".into(), false);
    for _ in 0..100 {
        if store.graph_status("app").await.unwrap().unwrap().status == "queued" {
            assert_eq!(pending(&pool).await, 6);
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("indexer did not stop at the closed window");
}

#[sqlx::test(migrations = "./migrations")]
async fn unchanged_reupload_is_ready_at_once_outside_the_window(pool: PgPool) {
    let store = uploaded(pool.clone()).await;
    let closed = store.with_index_window(closed_window());
    let status = closed
        .upload_graph("claude", "app", &sample_graph("newcommit"), None)
        .await
        .unwrap();
    assert_eq!((status.status.as_str(), status.pending), ("ready", 0));
}

async fn wait_status(store: &Store, status: &str) {
    for _ in 0..250 {
        if store.graph_status("app").await.unwrap().unwrap().status == status {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("graph did not become {status}");
}

#[sqlx::test(migrations = "./migrations")]
async fn failed_indexing_is_tried_again_a_few_times(pool: PgPool) {
    let broken = Store::new(pool.clone(), Embedder::tei("http://127.0.0.1:9").unwrap())
        .in_tenant(INITIAL_TENANT)
        .with_index_window(closed_window());
    broken
        .upload_graph("claude", "app", &sample_graph("abc"), None)
        .await
        .unwrap();
    broken.index_now("app").await.unwrap();
    wait_status(&broken, "failed").await;
    let failures: i32 = sqlx::query_scalar("select failures from code_graphs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(failures, 1);

    let working = Store::new(pool.clone(), Embedder::hashing())
        .in_tenant(INITIAL_TENANT)
        .with_index_window(IndexWindow::Always);
    // Too soon after the failure: nothing happens.
    working.start_due_indexing().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        working.graph_status("app").await.unwrap().unwrap().status,
        "failed"
    );

    // After too many failures, neither.
    sqlx::query("update code_graphs set failed_at = now() - interval '2 hours', failures = 3")
        .execute(&pool)
        .await
        .unwrap();
    working.start_due_indexing().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        working.graph_status("app").await.unwrap().unwrap().status,
        "failed"
    );

    sqlx::query("update code_graphs set failures = 1")
        .execute(&pool)
        .await
        .unwrap();
    working.start_due_indexing().await.unwrap();
    wait_ready(&working).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn duplicate_node_ids_are_refused_with_the_id(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let graph = json!({
        "built_at_commit": "abc",
        "nodes": [
            {"id": "a_py", "label": "a.py", "file_type": "code", "source_file": "a.py"},
            {"id": "a_py", "label": "a.py", "file_type": "code", "source_file": "a.py"}
        ],
        "links": []
    })
    .to_string();
    let error = store
        .upload_graph("claude", "app", graph.as_bytes(), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, StoreError::Invalid(m) if m.contains("`a_py`")),
        "{error:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn graphs_of_the_same_project_in_two_tenants_stay_apart(pool: PgPool) {
    let odin = Store::new(pool.clone(), Embedder::hashing())
        .in_tenant(INITIAL_TENANT)
        .with_index_window(closed_window());
    let guest = odin.in_tenant(odin.create_tenant("guest").await.unwrap());
    odin.upload_graph("odin", "app", &sample_graph("abc"), None)
        .await
        .unwrap();
    guest
        .upload_graph("guest", "app", &same_named_files(), None)
        .await
        .unwrap();
    assert_eq!(
        odin.graph_status("app").await.unwrap().unwrap().commit,
        "abc"
    );
    assert_eq!(
        guest.graph_status("app").await.unwrap().unwrap().commit,
        "def"
    );
    assert!(
        guest
            .resolve_node("app", "fn_show")
            .await
            .is_err_and(|e| matches!(e, StoreError::NotFound(_)))
    );

    // The scheduler works without a tenant and embeds the queued graphs of every tenant.
    let scheduler = Store::new(pool.clone(), Embedder::hashing());
    scheduler.start_due_indexing().await.unwrap();
    wait_ready(&odin).await;
    wait_ready(&guest).await;
    assert_eq!(pending(&pool).await, 0);

    // Replacing one tenant's graph leaves the other's alone.
    guest
        .upload_graph("guest", "app", &same_named_files(), Some("ghi".into()))
        .await
        .unwrap();
    assert_eq!(
        odin.graph_status("app").await.unwrap().unwrap().commit,
        "abc"
    );
    let hits = odin
        .code_search(&CodeSearchRequest {
            project: "app".into(),
            query: "showWarning".into(),
            limit: Some(3),
        })
        .await
        .unwrap();
    assert_eq!(hits[0].node.id, "fn_show");
}
