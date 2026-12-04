//! Tenant isolation for every HTTP route and every MCP tool.
//!
//! Two tenants fill the same project with data of the same names, each marked with its own
//! word. The second tenant then calls every route and every tool, aimed at the first tenant's
//! names and ids. No response may carry the first tenant's marker, and the first tenant's own
//! view must be unchanged afterwards. The route table is checked against the router's source,
//! so that a new route without a case here fails the suite.

use std::collections::BTreeSet;

use super::*;

/// Appears in every piece of content of the first tenant.
const ALPHA: &str = "alphasecret";
/// Appears in every piece of content of the second tenant.
const BETA: &str = "betaown";

/// What a call of the second tenant must result in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// Works on the caller's own data of the same name: succeeds.
    Own,
    /// Aims at an id that exists only in the other tenant: fails with a client error.
    Foreign,
    /// Server administration without tenant content (clients, tenants, sign-in): may succeed,
    /// but must not show content.
    Server,
}

struct Case {
    method: &'static str,
    /// The route as written in the router.
    route: &'static str,
    uri: String,
    body: Option<Value>,
    expect: Expect,
}

fn case(method: &'static str, route: &'static str, uri: impl Into<String>, expect: Expect) -> Case {
    Case {
        method,
        route,
        uri: uri.into(),
        body: None,
        expect,
    }
}

fn with(mut case: Case, body: Value) -> Case {
    case.body = Some(body);
    case
}

/// Ids that exist in the first tenant only.
struct AlphaIds {
    session: String,
    condense_request: String,
}

/// Fills the caller's tenant with data in project `app`, every text carrying `marker`.
/// Returns the id of the condense request.
async fn fill(app: &TestApp, token: &str, marker: &str, session: &str) -> String {
    let call = |method: &'static str, uri: String, body: Value| async move {
        let (status, response) = app.call(method, &uri, Some(body), Some(token)).await;
        assert!(status.is_success(), "{method} {uri}: {status} {response}");
        response
    };
    for (path, summary) in [
        ("app/decisions/db", format!("{marker} database")),
        ("app/decisions/cache", format!("{marker} cache")),
    ] {
        call(
            "PUT",
            "/entries".into(),
            json!({"path": path, "kind": "decision", "summary": summary,
                   "body": format!("{marker} detail")}),
        )
        .await;
    }
    call(
        "POST",
        "/relations".into(),
        json!({"from": "app/decisions/cache", "kind": "relates_to", "to": "app/decisions/db"}),
    )
    .await;
    call(
        "PUT",
        "/state/app".into(),
        json!({"text": format!("# {marker} plan")}),
    )
    .await;
    call(
        "POST",
        "/sessions".into(),
        json!({"session_id": session, "project": "app", "agent": "claude",
               "event": "end", "transcript_bytes": 10}),
    )
    .await;
    call(
        "POST",
        "/task-lists/app".into(),
        json!({"name": "tickets", "title": format!("{marker} tickets"),
               "description": format!("{marker} description"),
               "tasks": [{"ref": "T-1", "title": format!("{marker} first")},
                         {"ref": "T-2", "title": format!("{marker} second")}]}),
    )
    .await;
    let skill = |project: Option<&str>, name: &str, text: &str| {
        json!({"project": project, "name": name, "files": [{"path": "SKILL.md",
               "content": format!("---\nname: {name}\ndescription: {marker} {text}\n---\n# {marker}\n")}]})
    };
    call(
        "PUT",
        "/skills".into(),
        skill(Some("app"), "deploy", "deploys"),
    )
    .await;
    call(
        "PUT",
        "/skills".into(),
        skill(Some("app"), "deploy", "deploys again"),
    )
    .await;
    call("PUT", "/skills".into(), skill(None, "release", "releases")).await;
    call(
        "PUT",
        "/skills".into(),
        skill(None, "release", "releases again"),
    )
    .await;
    let graph = json!({"built_at_commit": marker, "nodes": [
            {"id": "main_handler", "label": format!("{marker}Handler"), "source_file": "src/main.rs"},
            {"id": "main_store", "label": format!("{marker}Store"), "source_file": "src/main.rs"}],
        "links": [{"source": "main_handler", "target": "main_store", "relation": "calls"}]});
    let (status, response) = app
        .call("PUT", "/graphs/app", Some(graph), Some(token))
        .await;
    assert!(status.is_success(), "graph upload: {status} {response}");
    let (status, response) = app
        .call("POST", "/graphs/app/index", None, Some(token))
        .await;
    assert!(status.is_success(), "graph index: {status} {response}");
    let response = call(
        "POST",
        "/condense/requests".into(),
        json!({"project": "app"}),
    )
    .await;
    serde_json::from_str::<Value>(&response).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Every route of the router with a call of the second tenant. Calls that change something come
/// after those that read, and those that delete come last.
fn cases(alpha: &AlphaIds) -> Vec<Case> {
    use Expect::{Foreign, Own, Server};
    let session = &alpha.session;
    let request = &alpha.condense_request;
    vec![
        // Public and server administration.
        case("GET", "/health", "/health", Server),
        with(
            case("POST", "/auth/login", "/auth/login", Server),
            json!({"token": "am_not_a_token"}),
        ),
        case("POST", "/auth/logout", "/auth/logout", Server),
        case("GET", "/auth/me", "/auth/me", Server),
        case("GET", "/admin/clients", "/admin/clients", Server),
        case("GET", "/admin/tenants", "/admin/tenants", Server),
        case(
            "GET",
            "/admin/probe",
            "/admin/probe?project=app&query=database",
            Own,
        ),
        // Reading.
        case("GET", "/projects", "/projects", Own),
        case("GET", "/overview", "/overview", Own),
        case("GET", "/cockpit/{project}", "/cockpit/app", Own),
        case(
            "GET",
            "/condense/requests",
            "/condense/requests?project=app",
            Own,
        ),
        case(
            "GET",
            "/condense/requests/{id}",
            format!("/condense/requests/{request}"),
            Foreign,
        ),
        case("GET", "/catalog/{project}", "/catalog/app", Own),
        case(
            "GET",
            "/versions/{*path}",
            "/versions/app/decisions/db",
            Own,
        ),
        case(
            "GET",
            "/session-history/{project}",
            "/session-history/app",
            Own,
        ),
        case("GET", "/entries", "/entries?project=app", Own),
        case("GET", "/entries/{*path}", "/entries/app/decisions/db", Own),
        case("GET", "/search", "/search?query=database&project=app", Own),
        case("GET", "/context/{project}", "/context/app", Own),
        case("GET", "/state/{project}", "/state/app", Own),
        case("GET", "/sessions", "/sessions?project=app", Own),
        case("GET", "/graphs/{project}", "/graphs/app", Own),
        case(
            "GET",
            "/graphs/{project}/search",
            "/graphs/app/search?query=handler",
            Own,
        ),
        case(
            "GET",
            "/graphs/{project}/neighbors",
            "/graphs/app/neighbors?node=main_handler",
            Own,
        ),
        case(
            "GET",
            "/graphs/{project}/path",
            "/graphs/app/path?from=main_handler&to=main_store",
            Own,
        ),
        case(
            "GET",
            "/graphs/{project}/impact",
            "/graphs/app/impact?node=main_store",
            Own,
        ),
        case(
            "GET",
            "/graphs/{project}/file",
            "/graphs/app/file?path=src/main.rs",
            Own,
        ),
        case("GET", "/graphs/{project}/map", "/graphs/app/map", Own),
        case("GET", "/task-lists/{project}", "/task-lists/app", Own),
        case(
            "GET",
            "/task-lists/{project}/{name}",
            "/task-lists/app/tickets",
            Own,
        ),
        case("GET", "/skills", "/skills?project=app", Own),
        case(
            "GET",
            "/skills/search",
            "/skills/search?query=deploy&project=app",
            Own,
        ),
        case(
            "GET",
            "/skills/global/{name}",
            "/skills/global/release",
            Own,
        ),
        case(
            "GET",
            "/skills/project/{project}/{name}",
            "/skills/project/app/deploy",
            Own,
        ),
        case(
            "GET",
            "/skills/global/{name}/versions",
            "/skills/global/release/versions",
            Own,
        ),
        case(
            "GET",
            "/skills/global/{name}/versions/{version}",
            "/skills/global/release/versions/1",
            Own,
        ),
        case(
            "GET",
            "/skills/project/{project}/{name}/versions",
            "/skills/project/app/deploy/versions",
            Own,
        ),
        case(
            "GET",
            "/skills/project/{project}/{name}/versions/{version}",
            "/skills/project/app/deploy/versions/1",
            Own,
        ),
        case(
            "GET",
            "/stop-check/{project}",
            format!("/stop-check/app?session={session}"),
            Own,
        ),
        // Changing.
        with(
            case(
                "POST",
                "/condense/requests/{id}/status",
                format!("/condense/requests/{request}/status"),
                Foreign,
            ),
            json!({"status": "running"}),
        ),
        with(
            case("POST", "/relations", "/relations", Own),
            json!({"from": "app/decisions/db", "kind": "extends", "to": "app/decisions/cache"}),
        ),
        with(
            case("DELETE", "/relations", "/relations", Own),
            json!({"from": "app/decisions/cache", "kind": "relates_to", "to": "app/decisions/db"}),
        ),
        with(
            case("PUT", "/entries", "/entries", Own),
            json!({"path": "app/decisions/db", "kind": "decision", "summary": format!("{BETA} changed")}),
        ),
        with(
            case("PUT", "/state/{project}", "/state/app", Own),
            json!({"text": format!("{BETA} new plan")}),
        ),
        with(
            case("POST", "/sessions", "/sessions", Own),
            json!({"session_id": session, "project": "app", "agent": "claude",
                   "event": "start", "transcript_bytes": 0}),
        ),
        with(
            case(
                "POST",
                "/sessions/{id}/claim",
                format!("/sessions/{session}-x/claim"),
                Foreign,
            ),
            json!({"run": "run-1"}),
        ),
        case(
            "DELETE",
            "/sessions/{id}/claim",
            format!("/sessions/{session}-x/claim"),
            Foreign,
        ),
        with(
            case(
                "POST",
                "/sessions/{id}/condensed",
                format!("/sessions/{session}-x/condensed"),
                Foreign,
            ),
            json!({"bytes": 10}),
        ),
        case(
            "POST",
            "/sessions/{id}/discard",
            format!("/sessions/{session}-x/discard"),
            Foreign,
        ),
        case(
            "POST",
            "/sessions/{id}/restore",
            format!("/sessions/{session}-x/restore"),
            Foreign,
        ),
        with(
            case("PUT", "/graphs/{project}", "/graphs/app", Own),
            json!({"built_at_commit": BETA, "nodes": [
                {"id": "main_handler", "label": format!("{BETA}Handler"), "source_file": "src/main.rs"}],
                "links": []}),
        ),
        case("POST", "/graphs/{project}/index", "/graphs/app/index", Own),
        with(
            case("POST", "/task-lists/{project}", "/task-lists/app", Own),
            json!({"name": "more", "title": format!("{BETA} more"), "tasks": [{"ref": "M-1", "title": "m"}]}),
        ),
        with(
            case(
                "PATCH",
                "/task-lists/{project}/{name}",
                "/task-lists/app/tickets",
                Own,
            ),
            json!({"title": format!("{BETA} renamed")}),
        ),
        with(
            case(
                "POST",
                "/task-lists/{project}/{name}/tasks",
                "/task-lists/app/tickets/tasks",
                Own,
            ),
            json!([{"ref": "T-3", "title": format!("{BETA} third")}]),
        ),
        with(
            case("POST", "/next-task/{project}", "/next-task/app", Own),
            json!({"list": "tickets", "session": "beta-session"}),
        ),
        with(
            case(
                "POST",
                "/task-lists/{project}/{name}/tasks/{reference}/finish",
                "/task-lists/app/tickets/tasks/T-1/finish",
                Own,
            ),
            json!({"session": "beta-session", "status": "needs_input", "note": format!("{BETA} question")}),
        ),
        with(
            case(
                "POST",
                "/task-lists/{project}/{name}/tasks/{reference}/answer",
                "/task-lists/app/tickets/tasks/T-1/answer",
                Own,
            ),
            json!({"answer": format!("{BETA} answer")}),
        ),
        with(
            case(
                "POST",
                "/task-lists/{project}/{name}/note",
                "/task-lists/app/tickets/note",
                Own,
            ),
            json!({"text": format!("{BETA} note")}),
        ),
        case(
            "POST",
            "/task-lists/{project}/{name}/close",
            "/task-lists/app/tickets/close",
            Own,
        ),
        with(
            case("PUT", "/skills", "/skills", Own),
            json!({"project": "app", "name": "deploy", "files": [{"path": "SKILL.md",
                   "content": format!("---\nname: deploy\ndescription: {BETA} third\n---\n# x\n")}]}),
        ),
        case(
            "POST",
            "/skills/global/{name}/versions/{version}/restore",
            "/skills/global/release/versions/1/restore",
            Own,
        ),
        case(
            "POST",
            "/skills/project/{project}/{name}/versions/{version}/restore",
            "/skills/project/app/deploy/versions/1/restore",
            Own,
        ),
        with(
            case("POST", "/condense/requests", "/condense/requests", Own),
            json!({"project": "app"}),
        ),
        with(
            case("POST", "/admin/tenants", "/admin/tenants", Server),
            json!({"name": "spare"}),
        ),
        with(
            case("POST", "/admin/clients", "/admin/clients", Server),
            json!({"name": "spare-laptop", "tenant": "spare", "role": "member"}),
        ),
        case("POST", "/mcp", "/mcp", Server),
        // Deleting.
        case(
            "DELETE",
            "/admin/clients/{name}",
            "/admin/clients/spare-laptop",
            Server,
        ),
        case(
            "DELETE",
            "/admin/tenants/{name}",
            "/admin/tenants/spare",
            Server,
        ),
        case(
            "DELETE",
            "/entries/{*path}",
            "/entries/app/decisions/db",
            Own,
        ),
        case(
            "DELETE",
            "/skills/global/{name}",
            "/skills/global/release",
            Own,
        ),
        case(
            "DELETE",
            "/skills/project/{project}/{name}",
            "/skills/project/app/deploy",
            Own,
        ),
        case(
            "DELETE",
            "/project-data/{project}",
            "/project-data/app?confirm=app",
            Own,
        ),
    ]
}

/// What the first tenant sees of its own data; compared before and after the second tenant's
/// calls.
const ALPHA_VIEW: &[&str] = &[
    "/projects",
    "/cockpit/app",
    "/catalog/app",
    "/versions/app/decisions/db",
    "/session-history/app",
    "/entries?project=app",
    "/entries/app/decisions/db",
    "/entries/app/decisions/cache",
    "/context/app",
    "/state/app",
    "/sessions?project=app",
    "/graphs/app",
    "/graphs/app/neighbors?node=main_handler",
    "/graphs/app/file?path=src/main.rs",
    "/task-lists/app",
    "/task-lists/app/tickets",
    "/skills?project=app",
    "/skills/global/release",
    "/skills/project/app/deploy",
    "/skills/global/release/versions",
    "/skills/project/app/deploy/versions",
    "/condense/requests?project=app",
];

async fn alpha_view(app: &TestApp, alpha: &AlphaIds) -> Vec<(String, StatusCode, String)> {
    let mut view = Vec::new();
    let request = format!("/condense/requests/{}", alpha.condense_request);
    for uri in ALPHA_VIEW.iter().copied().chain([request.as_str()]) {
        let (status, body) = app.authed("GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        view.push((uri.to_owned(), status, body));
    }
    view
}

/// The second tenant with an admin client, so that admin routes are covered as well.
async fn beta(app: &TestApp) -> String {
    app.store.create_tenant("beta").await.unwrap();
    app.store
        .create_client("beta-admin", "beta", Role::Admin)
        .await
        .unwrap()
}

async fn two_tenants(pool: PgPool) -> (TestApp, String, AlphaIds) {
    let app = TestApp::new(pool).await;
    let beta = beta(&app).await;
    let condense_request = fill(&app, &app.token, ALPHA, "s-alpha").await;
    fill(&app, &beta, BETA, "s-beta").await;
    let ids = AlphaIds {
        session: "s-alpha".into(),
        condense_request,
    };
    (app, beta, ids)
}

#[sqlx::test(migrations = "./migrations")]
async fn no_http_route_crosses_tenants(pool: PgPool) {
    let (app, beta, alpha) = two_tenants(pool).await;
    let before = alpha_view(&app, &alpha).await;
    assert!(
        before.iter().any(|(_, _, body)| body.contains(ALPHA)),
        "the first tenant sees its own data"
    );

    for case in cases(&alpha) {
        let label = format!("{} {}", case.method, case.uri);
        let (status, body) = app
            .call(case.method, &case.uri, case.body.clone(), Some(&beta))
            .await;
        assert!(
            !body.contains(ALPHA),
            "{label} shows the other tenant: {body}"
        );
        assert!(!status.is_server_error(), "{label}: {status} {body}");
        match case.expect {
            Expect::Own => assert!(status.is_success(), "{label}: {status} {body}"),
            Expect::Foreign => assert!(
                status.is_client_error() && status != StatusCode::UNAUTHORIZED,
                "{label} reached another tenant's id: {status} {body}"
            ),
            Expect::Server => {}
        }
    }

    let after = alpha_view(&app, &alpha).await;
    for ((uri, _, old), (_, _, new)) in before.iter().zip(&after) {
        assert_eq!(old, new, "{uri} changed for the first tenant");
        assert!(!new.contains(BETA), "{uri} shows the second tenant: {new}");
    }
}

/// The routes registered in the router, as `METHOD /path`, read from its source.
fn registered_routes() -> BTreeSet<String> {
    let source = include_str!("../../api.rs");
    let mut routes = BTreeSet::new();
    for (start, _) in source.match_indices(".route") {
        let rest = &source[start..];
        let Some(open) = rest.find('(') else { continue };
        let name = &rest[".route".len()..open];
        if !name.is_empty() && name != "_service" {
            continue;
        }
        let mut depth = 0;
        let mut end = open;
        for (offset, c) in rest[open..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                end = open + offset;
                break;
            }
        }
        let call = &rest[open + 1..end];
        let path = call.split('"').nth(1).expect("route path literal");
        if name == "_service" {
            routes.insert(format!("POST {path}"));
            continue;
        }
        for method in ["get", "post", "put", "patch", "delete"] {
            let mut search = call;
            while let Some(at) = search.find(method) {
                let before = search[..at].chars().last();
                let after = search[at + method.len()..].chars().next();
                if after == Some('(') && !before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    routes.insert(format!("{} {path}", method.to_uppercase()));
                }
                search = &search[at + method.len()..];
            }
        }
    }
    routes
}

#[test]
fn every_route_has_an_isolation_case() {
    let ids = AlphaIds {
        session: String::new(),
        condense_request: String::new(),
    };
    let covered: BTreeSet<String> = cases(&ids)
        .iter()
        .map(|case| format!("{} {}", case.method, case.route))
        .collect();
    let registered = registered_routes();
    assert!(registered.len() > 50, "routes found: {registered:?}");
    let missing: Vec<_> = registered.difference(&covered).collect();
    assert!(
        missing.is_empty(),
        "routes without an isolation case: {missing:?}"
    );
    let stale: Vec<_> = covered.difference(&registered).collect();
    assert!(
        stale.is_empty(),
        "cases for routes that do not exist: {stale:?}"
    );
}

/// Every MCP tool with a call of the second tenant aimed at the first tenant's names.
fn tool_calls() -> Vec<(&'static str, Value)> {
    vec![
        ("context", json!({"project": "app"})),
        ("search", json!({"query": "database", "project": "app"})),
        ("read", json!({"path": "app/decisions/db"})),
        ("code_search", json!({"project": "app", "query": "handler"})),
        (
            "code_context",
            json!({"project": "app", "path": "src/main.rs"}),
        ),
        (
            "code_neighbors",
            json!({"project": "app", "node": "main_handler"}),
        ),
        (
            "code_path",
            json!({"project": "app", "from": "main_handler", "to": "main_store"}),
        ),
        (
            "code_impact",
            json!({"project": "app", "node": "main_store"}),
        ),
        ("task_lists", json!({"project": "app"})),
        (
            "task_list_status",
            json!({"project": "app", "list": "tickets"}),
        ),
        ("skill_search", json!({"query": "deploy", "project": "app"})),
        ("read_skill", json!({"name": "deploy", "project": "app"})),
        ("read_skill", json!({"name": "release"})),
        (
            "remember",
            json!({"path": "app/decisions/db", "kind": "decision", "summary": format!("{BETA} via mcp")}),
        ),
        (
            "set_state",
            json!({"project": "app", "text": format!("{BETA} mcp plan")}),
        ),
        (
            "create_task_list",
            json!({"project": "app", "name": "mcp", "title": "mcp", "tasks": [{"ref": "X-1", "title": "x"}]}),
        ),
        (
            "add_tasks",
            json!({"project": "app", "list": "tickets", "tasks": [{"ref": "T-9", "title": "nine"}]}),
        ),
        (
            "next_task",
            json!({"project": "app", "list": "tickets", "session": "beta-mcp"}),
        ),
        (
            "finish_task",
            json!({"project": "app", "list": "tickets", "task": "T-1", "session": "beta-mcp",
                   "status": "needs_input", "note": "question"}),
        ),
        (
            "answer_task",
            json!({"project": "app", "list": "tickets", "task": "T-1", "answer": "yes"}),
        ),
        (
            "note_task",
            json!({"project": "app", "list": "tickets", "text": format!("{BETA} note")}),
        ),
        (
            "save_skill",
            json!({"project": "app", "name": "deploy", "files": [{"path": "SKILL.md",
                   "content": format!("---\nname: deploy\ndescription: {BETA} mcp\n---\n# x\n")}]}),
        ),
        (
            "close_task_list",
            json!({"project": "app", "list": "tickets"}),
        ),
        ("forget", json!({"path": "app/decisions/db"})),
    ]
}

#[sqlx::test(migrations = "./migrations")]
async fn no_mcp_tool_crosses_tenants(pool: PgPool) {
    let (app, beta, alpha) = two_tenants(pool).await;
    let before = alpha_view(&app, &alpha).await;
    let mut client = McpClient::connect(&app, &beta).await;

    let (status, _, body) = McpClient::post(
        &app,
        &beta,
        Some(&client.session),
        json!({"jsonrpc": "2.0", "id": 999, "method": "tools/list"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let offered: BTreeSet<String> = McpClient::message(&body)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    let calls = tool_calls();
    let covered: BTreeSet<String> = calls.iter().map(|(name, _)| (*name).to_owned()).collect();
    assert_eq!(offered, covered, "every MCP tool needs an isolation call");

    for (tool, arguments) in calls {
        let (text, failed) = client.try_call(tool, arguments.clone()).await;
        assert!(
            !text.contains(ALPHA),
            "{tool} shows the other tenant: {text}"
        );
        assert!(!failed, "{tool} {arguments} failed: {text}");
    }

    let after = alpha_view(&app, &alpha).await;
    for ((uri, _, old), (_, _, new)) in before.iter().zip(&after) {
        assert_eq!(old, new, "{uri} changed for the first tenant");
    }
}
