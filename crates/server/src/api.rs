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
    EntryVersion, ErrorBody, Kind, PendingSession, RelationChange, RememberRequest, Role,
    SearchHit, SearchProbe, SearchRequest, SessionEvent, SessionInfo, StateRequest,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;

use crate::store::{Caller, Store, StoreError};
use crate::{condense, mcp, web};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_GRAPH_BYTES: usize = 64 * 1024 * 1024;

/// The store bound to the caller's tenant. Every protected handler that reads or writes data
/// takes it, so that no handler can reach another tenant's data.
pub struct Scoped(pub Store);

impl FromRequestParts<Store> for Scoped {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, store: &Store) -> Result<Self, ApiError> {
        let caller = parts
            .extensions
            .get::<Caller>()
            .ok_or(ApiError::Unauthorized)?;
        Ok(Scoped(store.in_tenant(caller.tenant)))
    }
}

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
        .route("/relations", post(relate).delete(unrelate))
        .route("/entries", put(remember).get(list_entries))
        .route("/entries/{*path}", get(read).delete(forget))
        .route("/search", get(search))
        .route("/context/{project}", get(context))
        .route("/state/{project}", get(get_state).put(set_state))
        .route("/sessions", post(session).get(pending_sessions))
        .route("/sessions/{id}/condensed", post(mark_condensed))
        .route("/sessions/{id}/discard", post(discard_session))
        .route("/sessions/{id}/restore", post(restore_session))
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
        .merge(
            Router::new()
                .route("/admin/clients", get(clients).post(add_client))
                .route("/admin/clients/{name}", delete(remove_client))
                .route("/admin/tenants", get(tenants).post(add_tenant))
                .route("/admin/tenants/{name}", delete(remove_tenant))
                .route("/admin/probe", get(search_probe))
                .route_layer(middleware::from_fn(require_admin)),
        )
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
    let caller = match bearer {
        Some(token) => store.authenticate(token).await?,
        None => {
            let session = web::session_cookie(request.headers()).ok_or(ApiError::Unauthorized)?;
            let caller = store.session_caller(session).await?;
            if caller.is_some()
                && web::needs_csrf_header(request.method())
                && request.headers().get(web::CSRF_HEADER).is_none()
            {
                return Err(ApiError::Forbidden);
            }
            caller
        }
    }
    .ok_or(ApiError::Unauthorized)?;
    request.extensions_mut().insert(caller);
    Ok(next.run(request).await)
}

/// Lets only admins through.
async fn require_admin(
    Extension(caller): Extension<Caller>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if !caller.is_admin() {
        return Err(ApiError::AdminOnly);
    }
    Ok(next.run(request).await)
}

async fn me(Extension(caller): Extension<Caller>) -> Json<web::Me> {
    Json(web::Me::from(&caller))
}

async fn remember(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Json(request): Json<RememberRequest>,
) -> Result<Json<Entry>, ApiError> {
    Ok(Json(store.remember(&client.client, request).await?))
}

async fn read(Scoped(store): Scoped, Path(path): Path<String>) -> Result<Json<Entry>, ApiError> {
    let entry = store
        .read(&path)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("entry `{path}`")))?;
    Ok(Json(entry))
}

async fn forget(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path(path): Path<String>,
) -> Result<Json<Entry>, ApiError> {
    Ok(Json(store.forget(&client.client, &path).await?))
}

async fn search(
    Scoped(store): Scoped,
    Query(request): Query<SearchRequest>,
) -> Result<Json<Vec<SearchHit>>, ApiError> {
    Ok(Json(store.search(&request).await?))
}

async fn context(Scoped(store): Scoped, Path(project): Path<String>) -> Result<Response, ApiError> {
    let text = store.context(&project).await?;
    Ok((
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        text,
    )
        .into_response())
}

async fn get_state(
    Scoped(store): Scoped,
    Path(project): Path<String>,
) -> Result<Json<Entry>, ApiError> {
    let state = store
        .state(&project)
        .await?
        .ok_or_else(|| StoreError::NotFound(agent_memory_core::state_path(&project)))?;
    Ok(Json(state))
}

async fn set_state(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path(project): Path<String>,
    Json(request): Json<StateRequest>,
) -> Result<Json<Entry>, ApiError> {
    Ok(Json(
        store
            .set_state(&client.client, &project, &request.text)
            .await?,
    ))
}

async fn session(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Json(event): Json<SessionEvent>,
) -> Result<StatusCode, ApiError> {
    store.record_session(&client.client, &event).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct ProjectParams {
    project: String,
}

async fn pending_sessions(
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
    Path(project): Path<String>,
    Query(params): Query<ConfirmParams>,
) -> Result<Json<agent_memory_core::DeletedProject>, ApiError> {
    Ok(Json(store.delete_project(&project, &params.confirm).await?))
}

async fn claim_session(
    Scoped(store): Scoped,
    Path(id): Path<String>,
    Json(request): Json<ClaimRequest>,
) -> Result<StatusCode, ApiError> {
    store.claim_session(&id, &request.run).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn release_session(
    Scoped(store): Scoped,
    Path(id): Path<String>,
    Json(request): Json<ClaimRequest>,
) -> Result<StatusCode, ApiError> {
    store.release_session(&id, &request.run).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mark_condensed(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path(id): Path<String>,
    Json(request): Json<CondensedRequest>,
) -> Result<StatusCode, ApiError> {
    store
        .mark_condensed(&client.client, &id, request.bytes, request.transcript_bytes)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn discard_session(
    Scoped(store): Scoped,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    store.discard_session(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn restore_session(
    Scoped(store): Scoped,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    store.restore_session(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct BrowseParams {
    kind: Option<Kind>,
    #[serde(default)]
    status: EntryFilter,
}

async fn browse_entries(
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
    Path(project): Path<String>,
) -> Result<Json<Vec<SessionInfo>>, ApiError> {
    Ok(Json(store.session_history(&project).await?))
}

async fn clients(State(store): State<Store>) -> Result<Json<Vec<ClientInfo>>, ApiError> {
    Ok(Json(store.clients().await?))
}

#[derive(Debug, Serialize)]
struct TenantInfo {
    name: String,
    created_at: chrono::DateTime<chrono::Utc>,
    clients: i64,
}

async fn tenants(State(store): State<Store>) -> Result<Json<Vec<TenantInfo>>, ApiError> {
    let tenants = store.list_tenants().await?;
    Ok(Json(
        tenants
            .into_iter()
            .map(|tenant| TenantInfo {
                name: tenant.name,
                created_at: tenant.created_at,
                clients: tenant.clients,
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
struct NewTenant {
    name: String,
}

async fn add_tenant(
    State(store): State<Store>,
    Json(request): Json<NewTenant>,
) -> Result<StatusCode, ApiError> {
    store.create_tenant(request.name.trim()).await?;
    Ok(StatusCode::CREATED)
}

async fn remove_tenant(
    State(store): State<Store>,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    store.remove_tenant(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct NewClient {
    name: String,
    tenant: String,
    role: Role,
}

/// A new client with its token, which is shown this once and never again.
#[derive(Debug, Serialize)]
struct CreatedClient {
    name: String,
    tenant: String,
    role: Role,
    token: String,
}

async fn add_client(
    State(store): State<Store>,
    Json(request): Json<NewClient>,
) -> Result<(StatusCode, Json<CreatedClient>), ApiError> {
    let name = request.name.trim().to_owned();
    let token = store
        .create_client(&name, &request.tenant, request.role)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(CreatedClient {
            name,
            tenant: request.tenant,
            role: request.role,
            token,
        }),
    ))
}

async fn remove_client(
    State(store): State<Store>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    if name == caller.client {
        return Err(StoreError::Conflict("a client cannot remove itself".into()).into());
    }
    if !store.remove_client(&name).await? {
        return Err(StoreError::NotFound(format!("client `{name}`")).into());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct ProbeParams {
    project: String,
    query: String,
}

async fn search_probe(
    Scoped(store): Scoped,
    Query(params): Query<ProbeParams>,
) -> Result<Json<SearchProbe>, ApiError> {
    Ok(Json(
        store.search_probe(&params.project, &params.query).await?,
    ))
}

async fn entry_versions(
    Scoped(store): Scoped,
    Path(path): Path<String>,
) -> Result<Json<Vec<EntryVersion>>, ApiError> {
    Ok(Json(store.entry_versions(&path).await?))
}

async fn relate(
    Scoped(store): Scoped,
    Json(change): Json<RelationChange>,
) -> Result<StatusCode, ApiError> {
    store.relate(&change).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unrelate(
    Scoped(store): Scoped,
    Json(change): Json<RelationChange>,
) -> Result<StatusCode, ApiError> {
    store.unrelate(&change).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn update_task_list(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path((project, name)): Path<(String, String)>,
    Json(update): Json<UpdateTaskList>,
) -> Result<Json<TaskListDetail>, ApiError> {
    Ok(Json(
        store
            .update_task_list(&client.client, &project, &name, update)
            .await?,
    ))
}

async fn list_entries(
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path(project): Path<String>,
    Query(params): Query<UploadParams>,
    body: Bytes,
) -> Result<(StatusCode, Json<GraphStatus>), ApiError> {
    let status = store
        .upload_graph(&client.client, &project, &body, params.commit)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(status)))
}

async fn graph_status(
    Scoped(store): Scoped,
    Path(project): Path<String>,
) -> Result<Json<GraphStatus>, ApiError> {
    let status = store
        .graph_status(&project)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("code graph of {project}")))?;
    Ok(Json(status))
}

async fn index_graph(
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
    Query(params): Query<SkillSearchParams>,
) -> Result<Json<Vec<SkillSummary>>, ApiError> {
    Ok(Json(
        store
            .search_skills(&params.query, params.project.as_deref(), params.limit)
            .await?,
    ))
}

async fn save_skill(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Json(request): Json<SaveSkill>,
) -> Result<Json<SavedSkill>, ApiError> {
    let (skill, changed) = store.save_skill(&client.client, request).await?;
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
    Scoped(store): Scoped,
    Path(path): Path<SkillPath>,
) -> Result<Json<Vec<SkillVersion>>, ApiError> {
    Ok(Json(
        store
            .skill_versions(&path.name, path.project.as_deref())
            .await?,
    ))
}

async fn read_skill_version(
    Scoped(store): Scoped,
    Path(path): Path<SkillPath>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(
        store
            .read_skill_version(&path.name, path.project.as_deref(), path.version()?)
            .await?,
    ))
}

async fn restore_skill(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path(path): Path<SkillPath>,
) -> Result<Json<SavedSkill>, ApiError> {
    let (skill, changed) = store
        .restore_skill(
            &client.client,
            &path.name,
            path.project.as_deref(),
            path.version()?,
        )
        .await?;
    Ok(Json(SavedSkill { skill, changed }))
}

async fn read_global_skill(
    Scoped(store): Scoped,
    Path(name): Path<String>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(store.read_skill(&name, None, false).await?))
}

async fn read_project_skill(
    Scoped(store): Scoped,
    Path((project, name)): Path<(String, String)>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(store.read_skill(&name, Some(&project), false).await?))
}

async fn remove_global_skill(
    Scoped(store): Scoped,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    store.remove_skill(&name, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_project_skill(
    Scoped(store): Scoped,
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
    Scoped(store): Scoped,
    Path(project): Path<String>,
    Query(params): Query<ListsParams>,
) -> Result<Json<Vec<TaskListSummary>>, ApiError> {
    Ok(Json(store.task_lists(&project, params.closed).await?))
}

async fn create_task_list(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path(project): Path<String>,
    Json(mut request): Json<CreateTaskList>,
) -> Result<(StatusCode, Json<TaskListDetail>), ApiError> {
    request.project = project;
    let detail = store.create_task_list(&client.client, request).await?;
    Ok((StatusCode::CREATED, Json(detail)))
}

async fn task_list(
    Scoped(store): Scoped,
    Path((project, name)): Path<(String, String)>,
) -> Result<Json<TaskListDetail>, ApiError> {
    Ok(Json(store.task_list(&project, &name).await?))
}

async fn add_tasks(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path((project, name)): Path<(String, String)>,
    Json(tasks): Json<Vec<NewTask>>,
) -> Result<Json<TaskListDetail>, ApiError> {
    Ok(Json(
        store
            .add_tasks(&client.client, &project, &name, tasks)
            .await?,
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
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path(project): Path<String>,
    Json(body): Json<NextTaskBody>,
) -> Result<Json<NextTask>, ApiError> {
    Ok(Json(
        store
            .next_task(
                &client.client,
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
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path((project, name, reference)): Path<(String, String, String)>,
    Json(body): Json<FinishBody>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        store
            .finish_task(
                &client.client,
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
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path((project, name, reference)): Path<(String, String, String)>,
    Json(body): Json<AnswerBody>,
) -> Result<Json<Task>, ApiError> {
    Ok(Json(
        store
            .answer_task(&client.client, &project, &name, &reference, &body.answer)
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
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path((project, name)): Path<(String, String)>,
    Json(body): Json<NoteBody>,
) -> Result<StatusCode, ApiError> {
    store
        .note_task(
            &client.client,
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
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path((project, name)): Path<(String, String)>,
) -> Result<Json<Report>, ApiError> {
    let report = store
        .close_task_list(&client.client, &project, &name)
        .await?;
    Ok(Json(Report { report }))
}

#[derive(Debug, Deserialize)]
struct StopParams {
    session: String,
}

async fn stop_check(
    Scoped(store): Scoped,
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
    #[error("only admins may do this")]
    AdminOnly,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            ApiError::Unauthorized => StatusCode::UNAUTHORIZED,
            ApiError::Forbidden | ApiError::AdminOnly => StatusCode::FORBIDDEN,
            ApiError::Store(StoreError::InvalidPath(_) | StoreError::Invalid(_)) => {
                StatusCode::BAD_REQUEST
            }
            ApiError::Store(StoreError::NotFound(_)) => StatusCode::NOT_FOUND,
            ApiError::Store(StoreError::Forbidden(_)) => StatusCode::FORBIDDEN,
            ApiError::Store(StoreError::Conflict(_)) => StatusCode::CONFLICT,
            ApiError::Store(StoreError::Embed(_)) => StatusCode::BAD_GATEWAY,
            ApiError::Store(StoreError::Database(_) | StoreError::NoTenant) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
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
