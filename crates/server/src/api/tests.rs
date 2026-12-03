use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use super::*;
use crate::embed::Embedder;

struct TestApp {
    router: Router,
    token: String,
    store: Store,
}

impl TestApp {
    async fn new(pool: PgPool) -> Self {
        let store = Store::new(pool, Embedder::hashing());
        let token = store.create_client("tester").await.unwrap();
        TestApp {
            router: app(store.clone(), vec![], None).router,
            token,
            store,
        }
    }

    async fn call(
        &self,
        method: &str,
        uri: &str,
        body: Option<Value>,
        token: Option<&str>,
    ) -> (StatusCode, String) {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let body = match body {
            Some(value) => {
                request = request.header("content-type", "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn authed(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, String) {
        self.call(method, uri, body, Some(&self.token.clone()))
            .await
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn health_is_public(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, body) = app.call("GET", "/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["status"], "ok");
}

#[sqlx::test(migrations = "./migrations")]
async fn everything_else_needs_a_valid_token(pool: PgPool) {
    let app = TestApp::new(pool).await;
    for (method, uri) in [
        ("GET", "/entries/app/x"),
        ("GET", "/search?query=x"),
        ("GET", "/context/app"),
        ("POST", "/mcp"),
    ] {
        let (status, _) = app.call(method, uri, None, None).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{method} {uri} without token"
        );
        let (status, _) = app.call(method, uri, None, Some("am_wrong")).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{method} {uri} with wrong token"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn remember_read_search_and_forget_over_http(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, body) = app
        .authed(
            "PUT",
            "/entries",
            Some(json!({
                "path": "app/decisions/db",
                "kind": "decision",
                "summary": "Postgres als Datenbank",
                "body": "Wegen pgvector."
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entry: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(entry["author"], "tester");

    let (status, body) = app.authed("GET", "/entries/app/decisions/db", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["summary"],
        "Postgres als Datenbank"
    );

    let (status, body) = app
        .authed(
            "GET",
            "/search?query=Datenbank&project=app&kind=decision",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let hits: Vec<Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(hits[0]["path"], "app/decisions/db");

    let (status, _) = app
        .authed("DELETE", "/entries/app/decisions/db", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = app.authed("GET", "/search?query=Datenbank", None).await;
    assert_eq!(body, "[]");
}

#[sqlx::test(migrations = "./migrations")]
async fn errors_have_fitting_status_codes(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, body) = app.authed("GET", "/entries/app/missing", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("not found: entry `app/missing`"), "{body}");

    let (status, _) = app
        .authed(
            "PUT",
            "/entries",
            Some(json!({"path": "Bad Path", "kind": "note", "summary": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = app.authed("GET", "/state/app", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Deleting a project needs its name repeated.
    let (status, _) = app
        .authed("DELETE", "/project-data/app?confirm=other", None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = app
        .authed("DELETE", "/project-data/none?confirm=none", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The project in the path is enough.
    let (status, body) = app
        .authed(
            "POST",
            "/task-lists/app",
            Some(json!({"name": "path", "title": "From the path", "tasks": [{"title": "x"}]})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Text with NUL and overlong names are refused with a reason, not an internal error.
    let (status, body) = app
        .authed(
            "POST",
            "/task-lists/app",
            Some(json!({"project": "app", "name": "nul", "title": "A\0B",
                        "tasks": [{"title": "x"}]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("NUL"), "{body}");
    let long = "a".repeat(5000);
    let (status, body) = app.authed("GET", &format!("/state/{long}"), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("at most 100"), "{body}");
}

#[sqlx::test(migrations = "./migrations")]
async fn state_context_and_sessions_over_http(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, _) = app
        .authed(
            "PUT",
            "/state/app",
            Some(json!({"text": "Goal: ship stage one"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = app.authed("GET", "/context/app", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("## Working state"));
    assert!(body.contains("Goal: ship stage one"));

    let (status, _) = app
        .authed(
            "POST",
            "/sessions",
            Some(
                json!({"session_id": "s1", "project": "app", "agent": "claude", "event": "start"}),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrations = "./migrations")]
async fn large_graphs_upload_and_report_status(pool: PgPool) {
    let app = TestApp::new(pool).await;
    // Bigger than the 2 MB limit of the other routes.
    let nodes: Vec<Value> = (0..20_000)
        .map(|i| {
            json!({"id": format!("node_{i}"), "label": format!("symbol{i}"),
                   "source_file": format!("src/file{}.ts", i % 50), "source_location": "L1",
                   "padding": "x".repeat(60)})
        })
        .collect();
    let graph = json!({"built_at_commit": "0123456789abcdef", "nodes": nodes, "links": []});
    assert!(graph.to_string().len() > 2 * 1024 * 1024);

    let (status, body) = app.authed("PUT", "/graphs/app", Some(graph)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let uploaded: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(uploaded["node_count"], 20_000);

    let (status, body) = app.authed("GET", "/graphs/app", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["commit"],
        "0123456789abcdef"
    );

    let (status, body) = app.authed("POST", "/graphs/app/index", None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert!(body.contains("\"project\":\"app\""), "{body}");
    let (status, _) = app.authed("POST", "/graphs/other/index", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app.authed("GET", "/graphs/other", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app.call("PUT", "/graphs/app", Some(json!({})), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrations = "./migrations")]
async fn graph_map_over_http(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let graph = json!({"built_at_commit": "0123456789abcdef",
    "nodes": [
        {"id": "f_a", "label": "a.ts", "file_type": "code", "source_file": "src/a.ts"},
        {"id": "fn_x", "label": "x()", "file_type": "code", "_callable": true,
         "source_file": "src/a.ts", "source_location": "L2"},
        {"id": "f_b", "label": "b.ts", "file_type": "code", "source_file": "lib/b.ts"}
    ],
    "links": [
        {"source": "f_a", "target": "fn_x", "relation": "contains"},
        {"source": "f_b", "target": "f_a", "relation": "imports_from"}
    ]});
    let (status, body) = app.authed("PUT", "/graphs/app", Some(graph)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");

    let (status, body) = app.authed("GET", "/graphs/app/map", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let map: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(map["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(map["edges"].as_array().unwrap().len(), 2);
    assert_eq!(map["nodes"][0]["id"], "f_a", "best connected first");
    assert_eq!(map["truncated"], false);

    let (_, body) = app
        .authed(
            "GET",
            "/graphs/app/map?kind=file,%20class&prefix=src/&limit=5",
            None,
        )
        .await;
    let map: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(map["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(map["matching"], 1);

    let (_, body) = app.authed("GET", "/graphs/app/map?limit=1", None).await;
    let map: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(map["truncated"], true);
    assert_eq!(map["edges"].as_array().unwrap().len(), 0);

    let (status, _) = app.authed("GET", "/graphs/other/map", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "./migrations")]
async fn sessions_are_listed_and_marked_condensed(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let event = json!({"session_id": "s1", "project": "app", "agent": "claude",
                       "event": "end", "transcript_path": "/tmp/s1.jsonl"});
    let (status, _) = app.authed("POST", "/sessions", Some(event)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = app.authed("GET", "/sessions?project=app", None).await;
    assert_eq!(status, StatusCode::OK);
    let sessions: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(sessions[0]["id"], "s1");
    assert_eq!(sessions[0]["condensed_bytes"], 0);

    let (status, _) = app
        .authed("POST", "/sessions/s1/condensed", Some(json!({"bytes": 42})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = app.authed("GET", "/sessions?project=app", None).await;
    assert_eq!(body, "[]");
    let (status, _) = app
        .authed(
            "POST",
            "/sessions/nope/condensed",
            Some(json!({"bytes": 1})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_session_belongs_to_the_client_that_recorded_it(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let start = json!({"session_id": "s1", "project": "app", "agent": "claude",
                       "event": "start", "transcript_path": "/home/a/s1.jsonl"});
    let (status, _) = app.authed("POST", "/sessions", Some(start)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let other = app.store.create_client("other").await.unwrap();
    let takeover = json!({"session_id": "s1", "project": "elsewhere", "agent": "evil",
                          "event": "start", "transcript_path": "/etc/hostname"});
    let (status, body) = app
        .call("POST", "/sessions", Some(takeover), Some(&other))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _) = app
        .call(
            "POST",
            "/sessions/s1/condensed",
            Some(json!({"bytes": 1})),
            Some(&other),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, body) = app.authed("GET", "/sessions?project=app", None).await;
    let sessions: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(sessions[0]["transcript_path"], "/home/a/s1.jsonl");
    assert_eq!(sessions[0]["agent"], "claude");

    for id in ["a/b", "a?b", "a#b", "", &"x".repeat(129)] {
        let event = json!({"session_id": id, "project": "app", "agent": "claude",
                           "event": "start"});
        let (status, _) = app.authed("POST", "/sessions", Some(event)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{id}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn entries_are_listed_and_relations_saved(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let old = json!({"path": "app/decisions/db", "kind": "decision", "summary": "Use MySQL"});
    assert_eq!(
        app.authed("PUT", "/entries", Some(old)).await.0,
        StatusCode::OK
    );
    let new = json!({"path": "app/decisions/db-pg", "kind": "decision", "summary": "Use Postgres",
                     "relations": [{"kind": "supersedes", "path": "app/decisions/db"}]});
    let (status, body) = app.authed("PUT", "/entries", Some(new)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"supersedes\""), "{body}");

    let (status, body) = app.authed("GET", "/entries?project=app", None).await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["path"], "app/decisions/db-pg");

    let bad = json!({"path": "app/facts/x", "kind": "fact", "summary": "x",
                     "relations": [{"kind": "extends", "path": "app/facts/none"}]});
    assert_eq!(
        app.authed("PUT", "/entries", Some(bad)).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn task_lists_over_rest(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let list = json!({"project": "ignored", "name": "tickets", "title": "Tickets",
                      "description": "About login.",
                      "tasks": [{"ref": "OCT-1", "title": "First", "criteria": ["works"]},
                                {"ref": "OCT-2", "title": "Second", "depends_on": ["OCT-1"]}]});
    let (status, body) = app.authed("POST", "/task-lists/app", Some(list)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = app
        .authed("POST", "/next-task/app", Some(json!({"session": "s1"})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let next: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(next["task"]["ref"], "OCT-1");
    assert_eq!(next["description"], "About login.");

    let (_, body) = app.authed("GET", "/stop-check/app?session=s1", None).await;
    assert!(body.contains("OCT-1"), "{body}");

    let finish = json!({"session": "s1", "status": "done", "result": "Fixed.",
                        "evidence": ["test passed"]});
    let (status, body) = app
        .authed(
            "POST",
            "/task-lists/app/tickets/tasks/OCT-1/finish",
            Some(finish),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = app
        .authed(
            "POST",
            "/task-lists/app/tickets/note",
            Some(json!({"text": "Halfway."})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, body) = app.authed("GET", "/task-lists/app", None).await;
    assert!(body.contains("\"done\":1"), "{body}");
    let (_, body) = app.authed("GET", "/task-lists/app/tickets", None).await;
    assert!(body.contains("Halfway."), "{body}");

    let (status, body) = app
        .authed("POST", "/task-lists/app/tickets/close", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("OCT-2"), "{body}");
    let (status, _) = app
        .authed("POST", "/next-task/app", Some(json!({"list": "tickets"})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrations = "./migrations")]
async fn skills_round_trip(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let skill = |description: &str| {
        json!({"project": "app", "name": "deploy", "files": [
            {"path": "SKILL.md",
             "content": format!("---\nname: deploy\ndescription: {description}\n---\n# Deploy\n")},
            {"path": "run.sh", "content": "echo hi", "executable": true}
        ]})
    };
    let (status, body) = app.authed("PUT", "/skills", Some(skill("Ship it"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (
            saved["changed"].as_bool(),
            saved["skill"]["version"].as_i64()
        ),
        (Some(true), Some(1))
    );
    assert_eq!(saved["skill"]["author"], "tester");

    let (_, body) = app.authed("PUT", "/skills", Some(skill("Ship it"))).await;
    assert!(body.contains("\"changed\":false"), "{body}");

    let (status, body) = app.authed("GET", "/skills/project/app/deploy", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("run.sh"), "{body}");
    let (_, body) = app.authed("GET", "/skills?project=app", None).await;
    assert!(body.contains("\"deploy\""), "{body}");
    let (_, body) = app.authed("GET", "/skills", None).await;
    assert_eq!(body, "[]");
    let (_, body) = app
        .authed("GET", "/skills/search?query=ship&project=app", None)
        .await;
    assert!(body.contains("\"deploy\""), "{body}");

    let mut bad = skill("x");
    bad["files"][1]["path"] = json!("../evil");
    let (status, _) = app.authed("PUT", "/skills", Some(bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = app
        .authed("DELETE", "/skills/project/app/deploy", None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app.authed("GET", "/skills/project/app/deploy", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app.authed("DELETE", "/skills/global/deploy", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn raw(
    router: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = match body {
        Some(value) => {
            request = request.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[sqlx::test(migrations = "./migrations")]
async fn browser_sign_in_with_cookie(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let router = &app.router;
    let csrf = ("x-agent-memory", "1");
    let login = |token: &str| json!({ "token": token });

    let (status, _, _) = raw(router, "POST", "/auth/login", &[], Some(login(&app.token))).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "sign-in needs the CSRF header"
    );
    let (status, _, _) = raw(
        router,
        "POST",
        "/auth/login",
        &[csrf],
        Some(login("am_wrong")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, headers, body) = raw(
        router,
        "POST",
        "/auth/login",
        &[csrf],
        Some(login(&app.token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"tester\""), "{body}");
    let set_cookie = headers["set-cookie"].to_str().unwrap().to_owned();
    for part in ["am_session=ams_", "HttpOnly", "Secure", "SameSite=Strict"] {
        assert!(set_cookie.contains(part), "{set_cookie}");
    }
    let cookie = set_cookie.split(';').next().unwrap().to_owned();
    let with_cookie = ("cookie", cookie.as_str());

    let (status, _, body) = raw(router, "GET", "/auth/me", &[with_cookie], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("tester"));
    let (status, _, _) = raw(router, "GET", "/context/app", &[with_cookie], None).await;
    assert_eq!(status, StatusCode::OK);

    let state = json!({"text": "From the browser."});
    let (status, _, _) = raw(
        router,
        "PUT",
        "/state/app",
        &[with_cookie],
        Some(state.clone()),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "writes with the cookie need the header"
    );
    let (status, _, body) = raw(
        router,
        "PUT",
        "/state/app",
        &[with_cookie, csrf],
        Some(state),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, headers, _) =
        raw(router, "POST", "/auth/logout", &[with_cookie, csrf], None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        headers["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    let (status, _, _) = raw(router, "GET", "/auth/me", &[with_cookie], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = raw(
        router,
        "GET",
        "/auth/me",
        &[("cookie", "am_session=ams_forged")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrations = "./migrations")]
async fn web_application_is_served_for_unclaimed_paths(pool: PgPool) {
    let dir = std::env::temp_dir().join(format!("agent-memory-web-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "<app-root></app-root>").unwrap();
    std::fs::write(dir.join("main.js"), "console.log(1)").unwrap();
    let store = Store::new(pool, Embedder::hashing());
    let router = app(store, vec![], Some(&dir)).router;

    let (status, _, body) = raw(&router, "GET", "/", &[], None).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, "<app-root></app-root>")
    );
    let (_, _, body) = raw(&router, "GET", "/main.js", &[], None).await;
    assert_eq!(body, "console.log(1)");
    // Every page of the application, so that no API route takes a page's path.
    for page in [
        "/login",
        "/projects/app",
        "/projects/app/briefing",
        "/projects/app/entries",
        "/projects/app/entries/view?path=app/notes/one",
        "/projects/app/lists",
        "/projects/app/lists/new",
        "/projects/app/lists/work",
        "/projects/app/skills",
        "/projects/app/skills/view?name=deploy&scope=global",
        "/projects/app/sessions",
        "/projects/app/code",
        "/projects/app/search-probe",
        "/search-probe",
        "/clients",
    ] {
        let (_, _, body) = raw(&router, "GET", page, &[], None).await;
        assert_eq!(
            body, "<app-root></app-root>",
            "{page} falls back to index.html"
        );
    }
    let (status, _, _) = raw(&router, "GET", "/context/app", &[], None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "API routes stay protected"
    );
    let (status, _, _) = raw(&router, "GET", "/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn projects_are_listed_with_counts(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let entry = json!({"path": "app/decisions/db", "kind": "decision", "summary": "Use Postgres"});
    let (status, body) = app.authed("PUT", "/entries", Some(entry)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list = json!({"project": "other", "name": "work", "title": "Work",
                      "tasks": [{"title": "One"}]});
    let (status, body) = app.authed("POST", "/task-lists/other", Some(list)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = app.authed("GET", "/projects", None).await;
    assert!(body.contains("other"), "{body}");
    assert_eq!(status, StatusCode::OK);
    let projects: Value = serde_json::from_str(&body).unwrap();
    let by_name = |name: &str| {
        projects
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .cloned()
            .unwrap()
    };
    assert_eq!(by_name("app")["entries"], 1);
    assert_eq!(by_name("other")["open_task_lists"], 1);
    assert_eq!(projects[0]["name"], "other", "most recently active first");
}

#[sqlx::test(migrations = "./migrations")]
async fn overview_shows_state_lists_and_waiting_questions(pool: PgPool) {
    let app = TestApp::new(pool).await;
    app.authed(
        "PUT",
        "/state/app",
        Some(json!({"text": "# Stand: Stufe 6\n\nDetails"})),
    )
    .await;
    let list = json!({"project": "app", "name": "work", "title": "Work",
                      "tasks": [{"ref": "A-1", "title": "Ask"}, {"ref": "A-2", "title": "Later"}]});
    app.authed("POST", "/task-lists/app", Some(list)).await;
    app.authed(
        "POST",
        "/next-task/app",
        Some(json!({"list": "work", "session": "s1"})),
    )
    .await;
    let park = json!({"session": "s1", "status": "needs_input", "note": "Which database?"});
    let (status, body) = app
        .authed("POST", "/task-lists/app/work/tasks/A-1/finish", Some(park))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = app.authed("GET", "/overview", None).await;
    assert_eq!(status, StatusCode::OK);
    let overview: Value = serde_json::from_str(&body).unwrap();
    let project = &overview["projects"][0];
    assert_eq!(project["name"], "app");
    assert_eq!(project["state"]["line"], "Stand: Stufe 6");
    assert_eq!(project["task_lists"][0]["counts"]["needs_input"], 1);
    let waiting = &overview["waiting"][0];
    assert_eq!(waiting["ref"], "A-1");
    assert_eq!(waiting["list"], "work");
    assert_eq!(waiting["question"], "Which database?");

    app.authed(
        "POST",
        "/next-task/app",
        Some(json!({"list": "work", "session": "s1"})),
    )
    .await;
    let (_, body) = app.authed("GET", "/overview", None).await;
    let overview: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(overview["active"][0]["ref"], "A-2");
    assert_eq!(overview["active"][0]["session"], "s1");
    assert!(overview["active"][0]["lease_until"].is_string());
    assert_eq!(overview["failed"], json!([]));
    assert_eq!(overview["today"]["tasks_done"], 0);
    assert!(overview["embedding"].is_array());

    let (status, body) = app.authed("GET", "/cockpit/app", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cockpit: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(cockpit["project"], "app");
    assert!(
        cockpit["state"]["body"]
            .as_str()
            .unwrap()
            .contains("Stufe 6")
    );
    assert_eq!(cockpit["waiting"][0]["ref"], "A-1");
    assert_eq!(cockpit["active"][0]["ref"], "A-2");
    assert_eq!(cockpit["tasks"]["total"], 2);
    assert_eq!(cockpit["task_lists"][0]["name"], "work");
    assert_eq!(cockpit["task_lists"][0]["worked_seconds"], 0);
    assert_eq!(cockpit["task_lists"][0]["next"], Value::Null);
    assert_eq!(cockpit["graph"], Value::Null);
    assert!(cockpit["entries"]["by_kind"].is_object());
    assert!(cockpit["skills"]["latest"].is_null());
    assert_eq!(cockpit["sessions"]["total"], 0);
    let (status, _) = app.authed("GET", "/cockpit/bad%20name", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrations = "./migrations")]
async fn entries_are_looked_after_over_http(pool: PgPool) {
    let app = TestApp::new(pool).await;
    for (path, summary) in [("app/decisions/old", "Old"), ("app/decisions/new", "New")] {
        let body = json!({"path": path, "kind": "decision", "summary": summary});
        app.authed("PUT", "/entries", Some(body)).await;
    }
    let fix = json!({"path": "app/decisions/old", "kind": "decision", "summary": "Old, fixed"});
    app.authed("PUT", "/entries", Some(fix)).await;
    let supersede =
        json!({"from": "app/decisions/new", "kind": "supersedes", "to": "app/decisions/old"});
    let (status, body) = app
        .authed("POST", "/relations", Some(supersede.clone()))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let (_, body) = app
        .authed("GET", "/catalog/app?status=superseded", None)
        .await;
    let listing: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(listing[0]["path"], "app/decisions/old");
    assert_eq!(listing[0]["superseded_by"][0], "app/decisions/new");
    let (_, body) = app.authed("GET", "/versions/app/decisions/old", None).await;
    let versions: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(versions[0]["summary"], "Old, fixed");
    assert_eq!(versions[1]["summary"], "Old");

    let (status, _) = app
        .authed("DELETE", "/relations", Some(supersede.clone()))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app.authed("DELETE", "/relations", Some(supersede)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, body) = app.authed("GET", "/catalog/app?kind=decision", None).await;
    assert_eq!(
        serde_json::from_str::<Value>(&body)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn task_list_texts_can_be_changed(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let list =
        json!({"project": "app", "name": "work", "title": "Work", "tasks": [{"title": "One"}]});
    app.authed("POST", "/task-lists/app", Some(list)).await;
    let update = json!({"description": "New description", "rules": "Be brief"});
    let (status, body) = app
        .authed("PATCH", "/task-lists/app/work", Some(update))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(detail["description"], "New description");
    assert_eq!(detail["rules"], "Be brief");
    assert_eq!(detail["summary"]["title"], "Work");
    let last = detail["log"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["kind"], "edited");
    let (status, _) = app
        .authed("PATCH", "/task-lists/app/work", Some(json!({"title": " "})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrations = "./migrations")]
async fn skill_versions_over_http(pool: PgPool) {
    let app = TestApp::new(pool).await;
    for description in ["Old way", "New way"] {
        let skill = json!({"name": "deploy", "files": [{"path": "SKILL.md",
            "content": format!("---\nname: deploy\ndescription: {description}\n---\n")}]});
        app.authed("PUT", "/skills", Some(skill)).await;
    }
    let (status, body) = app
        .authed("GET", "/skills/global/deploy/versions", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let versions: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(versions.as_array().unwrap().len(), 2);
    assert_eq!(versions[1]["description"], "Old way");
    let (_, body) = app
        .authed("GET", "/skills/global/deploy/versions/1", None)
        .await;
    let old: Value = serde_json::from_str(&body).unwrap();
    assert!(
        old["files"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Old way")
    );

    let (status, body) = app
        .authed("POST", "/skills/global/deploy/versions/1/restore", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(saved["changed"], true);
    assert_eq!(saved["skill"]["version"], 3);
    assert_eq!(saved["skill"]["description"], "Old way");
    let (status, _) = app
        .authed("GET", "/skills/project/app/deploy/versions", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "./migrations")]
async fn operator_views_over_http(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let fact = json!({"path": "app/facts/port", "kind": "fact", "summary": "Server port 7600"});
    app.authed("PUT", "/entries", Some(fact)).await;
    let start = json!({"session_id": "s1", "project": "app", "agent": "claude", "event": "start"});
    app.authed("POST", "/sessions", Some(start)).await;

    let (status, body) = app
        .authed("GET", "/admin/probe?project=app&query=server%20port", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let probe: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(probe["max_distance"], 0.55);
    assert_eq!(probe["hits"][0]["path"], "app/facts/port");
    assert!(probe["hits"][0]["distance"].is_number());

    let (_, body) = app.authed("GET", "/session-history/app", None).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()[0]["id"], "s1");
    let (_, body) = app.authed("GET", "/admin/clients", None).await;
    let clients: Value = serde_json::from_str(&body).unwrap();
    assert!(clients[0]["name"].is_string());
    assert!(clients[0].get("token_hash").is_none());
}

#[sqlx::test(migrations = "./migrations")]
async fn condense_requests_over_http(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, _) = app
        .call("POST", "/condense/requests", Some(json!({})), None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = app
        .authed(
            "POST",
            "/condense/requests",
            Some(json!({"project": "app"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(created["status"], "waiting");
    let id = created["id"].as_str().unwrap().to_owned();

    let (status, body) = app
        .authed(
            "POST",
            &format!("/condense/requests/{id}/status"),
            Some(json!({"status": "running"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = app
        .authed(
            "POST",
            &format!("/condense/requests/{id}/status"),
            Some(json!({"status": "running"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = app
        .authed(
            "POST",
            &format!("/condense/requests/{id}/status"),
            Some(json!({"status": "done", "sessions": 2, "entries": 5})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = app
        .authed("GET", &format!("/condense/requests/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let request: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(request["status"], "done");
    assert_eq!(request["entries"], 5);

    let (status, body) = app
        .authed("GET", "/condense/requests?project=app", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(&id), "{body}");
    let (status, body) = app.authed("GET", "/overview", None).await;
    assert_eq!(status, StatusCode::OK);
    let overview: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(overview["condense"][0]["id"], id.as_str());
    let (status, body) = app.authed("GET", "/cockpit/app", None).await;
    assert_eq!(status, StatusCode::OK);
    let cockpit: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(cockpit["condense"][0]["status"], "done");

    let (status, _) = app.authed("GET", "/condense/requests/nope", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = app
        .authed(
            "GET",
            "/condense/requests/0192d4c2-0000-7000-8000-000000000000",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
