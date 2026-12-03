//! HTTP interface: REST routes, token check and the MCP endpoint.

use agent_memory_core::code::{
    CodeHit, CodePath, CodeSearchRequest, Direction, FileContext, GraphMap, GraphMapRequest,
    GraphStatus, Impact, Neighbors,
};
use agent_memory_core::skills::{SaveSkill, SavedSkill, Skill, SkillSummary, SkillVersion};
use agent_memory_core::tasks::{
    CreateTaskList, FinishTask, NewTask, NextTask, StopCheck, Task, TaskListDetail,
    TaskListSummary, UpdateTaskList,
};
use agent_memory_core::{
    ClaimRequest, ClientInfo, CondensedRequest, Entry, EntryFilter, EntryListing, EntrySummary,
    EntryVersion, ErrorBody, Kind, PendingSession, RelationChange, RememberRequest, SearchHit,
    SearchProbe, SearchRequest, SessionEvent, SessionInfo, StateRequest,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;

use crate::store::{Store, StoreError};
use crate::{condense, mcp, web};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_GRAPH_BYTES: usize = 64 * 1024 * 1024;

/// Name of the authenticated client, available to every protected handler.
#[derive(Debug, Clone)]
pub struct ClientName(pub String);

/// The assembled HTTP application.
pub struct App {
    pub router: Router,
    /// Ends open MCP streams so that a graceful shutdown can finish.
    pub close_streams: Box<dyn FnOnce() + Send>,
}

/// Builds the application. `allowed_hosts` restricts the `Host` header on the MCP endpoint;
/// empty means loopback only. With `web_dir`, the built web application is served for every
/// path no route claims.
pub fn app(store: Store, allowed_hosts: Vec<String>, web_dir: Option<&std::path::Path>) -> App {
    let (mcp_service, close_streams) = mcp::service(store.clone(), allowed_hosts);
    let small = Router::new()
        .route("/auth/me", get(me))
        .route("/projects", get(web::projects))
        .route("/project-data/{project}", delete(delete_project))
        .route("/overview", get(web::overview))
        .route("/cockpit/{project}", get(web::cockpit))
        .route(
            "/condense/requests",
            post(condense::create).get(condense::list),
        )
        .route("/condense/requests/{id}", get(condense::get))
        .route("/condense/requests/{id}/status", post(condense::report))
        .route("/catalog/{project}", get(browse_entries))
        .route("/versions/{*path}", get(entry_versions))
        .route("/session-history/{project}", get(session_history))
        .route("/admin/clients", get(clients))
        .route("/admin/probe", get(search_probe))
        .route("/relations", post(relate).delete(unrelate))
        .route("/entries", put(remember).get(list_entries))
        .route("/entries/{*path}", get(read).delete(forget))
        .route("/search", get(search))
        .route("/context/{project}", get(context))
        .route("/state/{project}", get(get_state).put(set_state))
        .route("/sessions", post(session).get(pending_sessions))
        .route("/sessions/{id}/condensed", post(mark_condensed))
        .route("/sessions/{id}/discard", post(discard_session))
        .route(
            "/sessions/{id}/claim",
            post(claim_session).delete(release_session),
        )
        .route("/graphs/{project}", get(graph_status))
        .route("/graphs/{project}/index", post(index_graph))
        .route("/graphs/{project}/search", get(code_search))
        .route("/graphs/{project}/neighbors", get(code_neighbors))
        .route("/graphs/{project}/path", get(code_path))
        .route("/graphs/{project}/impact", get(code_impact))
        .route("/graphs/{project}/file", get(code_file))
        .route("/graphs/{project}/map", get(code_map))
        .route(
            "/task-lists/{project}",
            get(task_lists).post(create_task_list),
        )
        .route(
            "/task-lists/{project}/{name}",
            get(task_list).patch(update_task_list),
        )
        .route("/task-lists/{project}/{name}/tasks", post(add_tasks))
        .route(
            "/task-lists/{project}/{name}/tasks/{reference}/finish",
            post(finish_task),
        )
        .route(
            "/task-lists/{project}/{name}/tasks/{reference}/answer",
            post(answer_task),
        )
        .route("/task-lists/{project}/{name}/note", post(note_task))
        .route("/task-lists/{project}/{name}/close", post(close_task_list))
        .route("/skills", get(list_skills).put(save_skill))
        .route("/skills/search", get(search_skills))
        .route(
            "/skills/global/{name}",
            get(read_global_skill).delete(remove_global_skill),
        )
        .route(
            "/skills/project/{project}/{name}",
            get(read_project_skill).delete(remove_project_skill),
        )
        .route("/skills/global/{name}/versions", get(skill_versions))
        .route(
            "/skills/global/{name}/versions/{version}",
            get(read_skill_version),
        )
        .route(
            "/skills/global/{name}/versions/{version}/restore",
            post(restore_skill),
        )
        .route(
            "/skills/project/{project}/{name}/versions",
            get(skill_versions),
        )
        .route(
            "/skills/project/{project}/{name}/versions/{version}",
            get(read_skill_version),
        )
        .route(
            "/skills/project/{project}/{name}/versions/{version}/restore",
            post(restore_skill),
        )
        .route("/next-task/{project}", post(next_task))
        .route("/stop-check/{project}", get(stop_check))
        .route_service("/mcp", mcp_service)
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES));
    // Graph files of large repositories are several megabytes.
    let large = Router::new()
        .route("/graphs/{project}", put(upload_graph))
        .layer(DefaultBodyLimit::max(MAX_GRAPH_BYTES))
        .layer(RequestBodyLimitLayer::new(MAX_GRAPH_BYTES));
    let protected = small
        .merge(large)
        .route_layer(middleware::from_fn_with_state(
            store.clone(),
            require_client,
        ));

    let mut router = Router::new()
        .route("/health", get(health))
        .route("/auth/login", post(web::sign_in))
        .route("/auth/logout", post(web::sign_out))
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .merge(protected);
    if let Some(dir) = web_dir {
        router = router.fallback_service(web::static_files(dir));
    }
    let router = router.layer(TraceLayer::new_for_http()).with_state(store);
    App {
        router,
        close_streams,
    }
}

#[derive(Debug, Serialize)]
struct Health {
    status: &'static str,
    version: &'static str,
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

/// Accepts a client token (`Authorization: Bearer`) or a browser session cookie. Requests that
/// change something with the cookie must also carry the CSRF header.
async fn require_client(
    State(store): State<Store>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let bearer = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim);
    let name = match bearer {
        Some(token) => store.authenticate(token).await?,
        None => {
            let session = web::session_cookie(request.headers()).ok_or(ApiError::Unauthorized)?;
            let name = store.session_client(session).await?;
            if name.is_some()
                && web::needs_csrf_header(request.method())
                && request.headers().get(web::CSRF_HEADER).is_none()
            {
                return Err(ApiError::Forbidden);
            }
            name
        }
    }
    .ok_or(ApiError::Unauthorized)?;
    request.extensions_mut().insert(ClientName(name));
    Ok(next.run(request).await)
}

async fn me(Extension(client): Extension<ClientName>) -> Json<web::Me> {
    Json(web::Me { client: client.0 })
}

async fn remember(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Json(request): Json<RememberRequest>,
) -> Result<Json<Entry>, ApiError> {
    Ok(Json(store.remember(&client.0, request).await?))
}

async fn read(
    State(store): State<Store>,
    Path(path): Path<String>,
) -> Result<Json<Entry>, ApiError> {
    let entry = store
        .read(&path)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("entry `{path}`")))?;
    Ok(Json(entry))
}

async fn forget(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path(path): Path<String>,
) -> Result<Json<Entry>, ApiError> {
    Ok(Json(store.forget(&client.0, &path).await?))
}

async fn search(
    State(store): State<Store>,
    Query(request): Query<SearchRequest>,
) -> Result<Json<Vec<SearchHit>>, ApiError> {
    Ok(Json(store.search(&request).await?))
}

async fn context(
    State(store): State<Store>,
    Path(project): Path<String>,
) -> Result<Response, ApiError> {
    let text = store.context(&project).await?;
    Ok((
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        text,
    )
        .into_response())
}

async fn get_state(
    State(store): State<Store>,
    Path(project): Path<String>,
) -> Result<Json<Entry>, ApiError> {
    let state = store
        .state(&project)
        .await?
        .ok_or_else(|| StoreError::NotFound(agent_memory_core::state_path(&project)))?;
    Ok(Json(state))
}

async fn set_state(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path(project): Path<String>,
    Json(request): Json<StateRequest>,
) -> Result<Json<Entry>, ApiError> {
    Ok(Json(
        store.set_state(&client.0, &project, &request.text).await?,
    ))
}

async fn session(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Json(event): Json<SessionEvent>,
) -> Result<StatusCode, ApiError> {
    store.record_session(&client.0, &event).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct ProjectParams {
    project: String,
}

async fn pending_sessions(
    State(store): State<Store>,
    Query(params): Query<ProjectParams>,
) -> Result<Json<Vec<PendingSession>>, ApiError> {
    Ok(Json(store.pending_sessions(&params.project).await?))
}

#[derive(serde::Deserialize)]
struct ConfirmParams {
    #[serde(default)]
    confirm: String,
}

async fn delete_project(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<ConfirmParams>,
) -> Result<Json<agent_memory_core::DeletedProject>, ApiError> {
    Ok(Json(store.delete_project(&project, &params.confirm).await?))
}

async fn claim_session(
    State(store): State<Store>,
    Path(id): Path<String>,
    Json(request): Json<ClaimRequest>,
) -> Result<StatusCode, ApiError> {
    store.claim_session(&id, &request.run).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn release_session(
    State(store): State<Store>,
    Path(id): Path<String>,
    Json(request): Json<ClaimRequest>,
) -> Result<StatusCode, ApiError> {
    store.release_session(&id, &request.run).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mark_condensed(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path(id): Path<String>,
    Json(request): Json<CondensedRequest>,
) -> Result<StatusCode, ApiError> {
    store
        .mark_condensed(&client.0, &id, request.bytes, request.transcript_bytes)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn discard_session(
    State(store): State<Store>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    store.discard_session(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct BrowseParams {
    kind: Option<Kind>,
    #[serde(default)]
    status: EntryFilter,
}

async fn browse_entries(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<BrowseParams>,
) -> Result<Json<Vec<EntryListing>>, ApiError> {
    Ok(Json(
        store
            .browse_entries(&project, params.kind, params.status)
            .await?,
    ))
}

async fn session_history(
    State(store): State<Store>,
    Path(project): Path<String>,
) -> Result<Json<Vec<SessionInfo>>, ApiError> {
    Ok(Json(store.session_history(&project).await?))
}

async fn clients(State(store): State<Store>) -> Result<Json<Vec<ClientInfo>>, ApiError> {
    Ok(Json(store.clients().await?))
}

#[derive(Debug, Deserialize)]
struct ProbeParams {
    project: String,
    query: String,
}

async fn search_probe(
    State(store): State<Store>,
    Query(params): Query<ProbeParams>,
) -> Result<Json<SearchProbe>, ApiError> {
    Ok(Json(
        store.search_probe(&params.project, &params.query).await?,
    ))
}

async fn entry_versions(
    State(store): State<Store>,
    Path(path): Path<String>,
) -> Result<Json<Vec<EntryVersion>>, ApiError> {
    Ok(Json(store.entry_versions(&path).await?))
}

async fn relate(
    State(store): State<Store>,
    Json(change): Json<RelationChange>,
) -> Result<StatusCode, ApiError> {
    store.relate(&change).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unrelate(
    State(store): State<Store>,
    Json(change): Json<RelationChange>,
) -> Result<StatusCode, ApiError> {
    store.unrelate(&change).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn update_task_list(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path((project, name)): Path<(String, String)>,
    Json(update): Json<UpdateTaskList>,
) -> Result<Json<TaskListDetail>, ApiError> {
    Ok(Json(
        store
            .update_task_list(&client.0, &project, &name, update)
            .await?,
    ))
}

async fn list_entries(
    State(store): State<Store>,
    Query(params): Query<ProjectParams>,
) -> Result<Json<Vec<EntrySummary>>, ApiError> {
    Ok(Json(store.list_entries(&params.project).await?))
}

#[derive(Debug, Deserialize)]
struct UploadParams {
    /// Overrides the commit named in the graph file.
    commit: Option<String>,
}

async fn upload_graph(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path(project): Path<String>,
    Query(params): Query<UploadParams>,
    body: Bytes,
) -> Result<(StatusCode, Json<GraphStatus>), ApiError> {
    let status = store
        .upload_graph(&client.0, &project, &body, params.commit)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(status)))
}

async fn graph_status(
    State(store): State<Store>,
    Path(project): Path<String>,
) -> Result<Json<GraphStatus>, ApiError> {
    let status = store
        .graph_status(&project)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("code graph of {project}")))?;
    Ok(Json(status))
}

async fn index_graph(
    State(store): State<Store>,
    Path(project): Path<String>,
) -> Result<(StatusCode, Json<GraphStatus>), ApiError> {
    Ok((StatusCode::ACCEPTED, Json(store.index_now(&project).await?)))
}

#[derive(Debug, Deserialize)]
struct CodeSearchParams {
    query: String,
    limit: Option<u32>,
}

async fn code_search(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<CodeSearchParams>,
) -> Result<Json<Vec<CodeHit>>, ApiError> {
    let request = CodeSearchRequest {
        project,
        query: params.query,
        limit: params.limit,
    };
    Ok(Json(store.code_search(&request).await?))
}

#[derive(Debug, Deserialize)]
struct NeighborParams {
    node: String,
    #[serde(default)]
    direction: Direction,
}

async fn code_neighbors(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<NeighborParams>,
) -> Result<Json<Neighbors>, ApiError> {
    let neighbors = store
        .code_neighbors(&project, &params.node, params.direction)
        .await?;
    Ok(Json(neighbors))
}

#[derive(Debug, Deserialize)]
struct CodePathParams {
    from: String,
    to: String,
}

async fn code_path(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<CodePathParams>,
) -> Result<Json<CodePath>, ApiError> {
    Ok(Json(
        store.code_path(&project, &params.from, &params.to).await?,
    ))
}

#[derive(Debug, Deserialize)]
struct ImpactParams {
    node: String,
    depth: Option<u32>,
}

async fn code_impact(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<ImpactParams>,
) -> Result<Json<Impact>, ApiError> {
    Ok(Json(
        store
            .code_impact(&project, &params.node, params.depth)
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
struct MapParams {
    /// Comma separated node kinds.
    kind: Option<String>,
    prefix: Option<String>,
    limit: Option<u32>,
}

async fn code_map(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<MapParams>,
) -> Result<Json<GraphMap>, ApiError> {
    let request = GraphMapRequest {
        kinds: params
            .kind
            .iter()
            .flat_map(|kinds| kinds.split(','))
            .map(str::trim)
            .filter(|kind| !kind.is_empty())
            .map(str::to_owned)
            .collect(),
        prefix: params.prefix,
        limit: params.limit,
    };
    Ok(Json(store.graph_map(&project, &request).await?))
}

#[derive(Debug, Deserialize)]
struct FileParams {
    path: String,
}

async fn code_file(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<FileParams>,
) -> Result<Json<FileContext>, ApiError> {
    Ok(Json(store.code_file(&project, &params.path).await?))
}

#[derive(Debug, Deserialize)]
struct SkillScope {
    #[serde(default)]
    project: Option<String>,
}

async fn list_skills(
    State(store): State<Store>,
    Query(params): Query<SkillScope>,
) -> Result<Json<Vec<SkillSummary>>, ApiError> {
    Ok(Json(store.list_skills(params.project.as_deref()).await?))
}

#[derive(Debug, Deserialize)]
struct SkillSearchParams {
    query: String,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

async fn search_skills(
    State(store): State<Store>,
    Query(params): Query<SkillSearchParams>,
) -> Result<Json<Vec<SkillSummary>>, ApiError> {
    Ok(Json(
        store
            .search_skills(&params.query, params.project.as_deref(), params.limit)
            .await?,
    ))
}

async fn save_skill(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Json(request): Json<SaveSkill>,
) -> Result<Json<SavedSkill>, ApiError> {
    let (skill, changed) = store.save_skill(&client.0, request).await?;
    Ok(Json(SavedSkill { skill, changed }))
}

/// Path of a skill, global or of a project, optionally with a version.
#[derive(Debug, Deserialize)]
struct SkillPath {
    project: Option<String>,
    name: String,
    version: Option<i32>,
}

impl SkillPath {
    fn version(&self) -> Result<i32, ApiError> {
        self.version
            .ok_or_else(|| StoreError::Invalid("no version in the path".into()).into())
    }
}

async fn skill_versions(
    State(store): State<Store>,
    Path(path): Path<SkillPath>,
) -> Result<Json<Vec<SkillVersion>>, ApiError> {
    Ok(Json(
        store
            .skill_versions(&path.name, path.project.as_deref())
            .await?,
    ))
}

async fn read_skill_version(
    State(store): State<Store>,
    Path(path): Path<SkillPath>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(
        store
            .read_skill_version(&path.name, path.project.as_deref(), path.version()?)
            .await?,
    ))
}

async fn restore_skill(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path(path): Path<SkillPath>,
) -> Result<Json<SavedSkill>, ApiError> {
    let (skill, changed) = store
        .restore_skill(
            &client.0,
            &path.name,
            path.project.as_deref(),
            path.version()?,
        )
        .await?;
    Ok(Json(SavedSkill { skill, changed }))
}

async fn read_global_skill(
    State(store): State<Store>,
    Path(name): Path<String>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(store.read_skill(&name, None, false).await?))
}

async fn read_project_skill(
    State(store): State<Store>,
    Path((project, name)): Path<(String, String)>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(store.read_skill(&name, Some(&project), false).await?))
}

async fn remove_global_skill(
    State(store): State<Store>,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    store.remove_skill(&name, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_project_skill(
    State(store): State<Store>,
    Path((project, name)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    store.remove_skill(&name, Some(&project)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct ListsParams {
    #[serde(default)]
    closed: bool,
}

async fn task_lists(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<ListsParams>,
) -> Result<Json<Vec<TaskListSummary>>, ApiError> {
    Ok(Json(store.task_lists(&project, params.closed).await?))
}

async fn create_task_list(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path(project): Path<String>,
    Json(mut request): Json<CreateTaskList>,
) -> Result<(StatusCode, Json<TaskListDetail>), ApiError> {
    request.project = project;
    let detail = store.create_task_list(&client.0, request).await?;
    Ok((StatusCode::CREATED, Json(detail)))
}

async fn task_list(
    State(store): State<Store>,
    Path((project, name)): Path<(String, String)>,
) -> Result<Json<TaskListDetail>, ApiError> {
    Ok(Json(store.task_list(&project, &name).await?))
}

async fn add_tasks(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path((project, name)): Path<(String, String)>,
    Json(tasks): Json<Vec<NewTask>>,
) -> Result<Json<TaskListDetail>, ApiError> {
    Ok(Json(
        store.add_tasks(&client.0, &project, &name, tasks).await?,
    ))
}

#[derive(Debug, Deserialize)]
struct NextTaskBody {
    #[serde(default)]
    list: Option<String>,
    #[serde(default)]
    session: Option<String>,
}

async fn next_task(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path(project): Path<String>,
    Json(body): Json<NextTaskBody>,
) -> Result<Json<NextTask>, ApiError> {
    Ok(Json(
        store
            .next_task(
                &client.0,
                &project,
                body.list.as_deref(),
                body.session.as_deref(),
            )
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
struct FinishBody {
    #[serde(default)]
    session: Option<String>,
    #[serde(flatten)]
    finish: FinishTask,
}

async fn finish_task(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path((project, name, reference)): Path<(String, String, String)>,
    Json(body): Json<FinishBody>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        store
            .finish_task(
                &client.0,
                &project,
                &name,
                &reference,
                body.session.as_deref(),
                body.finish,
            )
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
struct AnswerBody {
    answer: String,
}

async fn answer_task(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path((project, name, reference)): Path<(String, String, String)>,
    Json(body): Json<AnswerBody>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        store
            .answer_task(&client.0, &project, &name, &reference, &body.answer)
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
struct NoteBody {
    #[serde(default, rename = "ref")]
    reference: Option<String>,
    text: String,
}

async fn note_task(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path((project, name)): Path<(String, String)>,
    Json(body): Json<NoteBody>,
) -> Result<StatusCode, ApiError> {
    store
        .note_task(
            &client.0,
            &project,
            &name,
            body.reference.as_deref(),
            &body.text,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
struct Report {
    report: String,
}

async fn close_task_list(
    State(store): State<Store>,
    Extension(client): Extension<ClientName>,
    Path((project, name)): Path<(String, String)>,
) -> Result<Json<Report>, ApiError> {
    let report = store.close_task_list(&client.0, &project, &name).await?;
    Ok(Json(Report { report }))
}

#[derive(Debug, Deserialize)]
struct StopParams {
    session: String,
}

async fn stop_check(
    State(store): State<Store>,
    Path(project): Path<String>,
    Query(params): Query<StopParams>,
) -> Result<Json<StopCheck>, ApiError> {
    Ok(Json(store.stop_check(&project, &params.session).await?))
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("missing or invalid token")]
    Unauthorized,
    #[error("browser requests that change something need the `x-agent-memory` header")]
    Forbidden,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            ApiError::Unauthorized => StatusCode::UNAUTHORIZED,
            ApiError::Forbidden => StatusCode::FORBIDDEN,
            ApiError::Store(StoreError::InvalidPath(_) | StoreError::Invalid(_)) => {
                StatusCode::BAD_REQUEST
            }
            ApiError::Store(StoreError::NotFound(_)) => StatusCode::NOT_FOUND,
            ApiError::Store(StoreError::Forbidden(_)) => StatusCode::FORBIDDEN,
            ApiError::Store(StoreError::Conflict(_)) => StatusCode::CONFLICT,
            ApiError::Store(StoreError::Embed(_)) => StatusCode::BAD_GATEWAY,
            ApiError::Store(StoreError::Database(_)) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let message = match &self {
            ApiError::Store(error) => error.public_message(),
            other => other.to_string(),
        };
        (status, Json(ErrorBody { error: message })).into_response()
    }
}

#[cfg(test)]
mod tests;
