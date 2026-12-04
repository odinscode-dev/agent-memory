//! The browser interface: signing in with a client token, the session cookie, and serving the
//! built web application.

use std::path::Path;

use agent_memory_core::{
    ActiveTask, Cockpit, EmbeddingBacklog, Overview, ProjectOverview, ProjectSummary, Role,
    StateLine, Today, WaitingQuestion,
};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get_service};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tower_http::services::{ServeDir, ServeFile};
use uuid::Uuid;

use crate::api::{ApiError, Scoped};
use crate::store::{CURRENT_ENTRY, Caller, Store, StoreError, hash_token};

/// Name of the cookie that carries the browser session.
pub const SESSION_COOKIE: &str = "am_session";
/// Header a browser must send with every request that changes something. Forms on other sites
/// cannot set it, so a stolen click cannot act with the session cookie.
pub const CSRF_HEADER: &str = "x-agent-memory";
/// How long a browser session lasts.
const SESSION_DAYS: i64 = 30;

impl Store {
    /// Opens a browser session for the client a token belongs to. Returns who signed in and the
    /// session token for the cookie, or `None` for an unknown token.
    pub async fn sign_in(&self, token: &str) -> Result<Option<(Caller, String)>, StoreError> {
        let Some(caller) = self.authenticate(token).await? else {
            return Ok(None);
        };
        let client_id: Uuid = sqlx::query_scalar("select id from clients where name = $1")
            .bind(&caller.client)
            .fetch_one(&self.pool)
            .await?;
        sqlx::query("delete from web_sessions where expires_at < now()")
            .execute(&self.pool)
            .await?;
        let bytes: [u8; 32] = rand::random();
        let session = format!("ams_{}", hex::encode(bytes));
        sqlx::query(
            "insert into web_sessions (token_hash, client_id, expires_at)
             values ($1, $2, now() + make_interval(days => $3))",
        )
        .bind(hash_token(&session))
        .bind(client_id)
        .bind(i32::try_from(SESSION_DAYS).unwrap_or(30))
        .execute(&self.pool)
        .await?;
        Ok(Some((caller, session)))
    }

    /// Who a live browser session belongs to.
    pub async fn session_caller(&self, session: &str) -> Result<Option<Caller>, StoreError> {
        let row: Option<(Uuid, String, String, String)> = sqlx::query_as(
            "select t.id, t.name, c.name, c.role
             from web_sessions s
             join clients c on c.id = s.client_id
             join tenants t on t.id = c.tenant_id
             where s.token_hash = $1 and s.expires_at > now()",
        )
        .bind(hash_token(session))
        .fetch_optional(&self.pool)
        .await?;
        row.map(|(tenant, tenant_name, client, role)| {
            Ok(Caller {
                role: role
                    .parse()
                    .map_err(|e| StoreError::Invalid(format!("stored client {client}: {e}")))?,
                tenant,
                tenant_name,
                client,
            })
        })
        .transpose()
    }

    /// Ends a browser session.
    pub async fn sign_out(&self, session: &str) -> Result<(), StoreError> {
        sqlx::query("delete from web_sessions where token_hash = $1")
            .bind(hash_token(session))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

impl Store {
    /// Every project anything is stored for, most recently active first.
    pub async fn projects(&self) -> Result<Vec<ProjectSummary>, StoreError> {
        let rows: Vec<(String, i64, i64, Option<DateTime<Utc>>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "with activity as (
                 select project, updated_at as at from entries where tenant_id = $1
                 union all select project, coalesce(closed_at, created_at) from task_lists
                     where tenant_id = $1
                 union all select l.project, g.at from task_log g
                     join task_lists l on l.id = g.list_id where l.tenant_id = $1
                 union all select project, coalesce(ended_at, started_at) from sessions
                     where tenant_id = $1
                 union all select project, updated_at from skills
                     where tenant_id = $1 and project is not null
                 union all select project, uploaded_at from code_graphs where tenant_id = $1
             )
             select a.project,
                    (select count(*) from entries e
                     where e.tenant_id = $1 and e.project = a.project and {CURRENT_ENTRY}),
                    (select count(*) from task_lists t
                     where t.tenant_id = $1 and t.project = a.project and t.status = 'open'),
                    max(a.at)
             from activity a
             group by a.project
             order by max(a.at) desc nulls last, a.project"
            )))
            .bind(self.tenant()?)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(name, entries, open_task_lists, last_activity)| ProjectSummary {
                    name,
                    entries,
                    open_task_lists,
                    last_activity,
                },
            )
            .collect())
    }

    /// Every project with its working state, open task lists and uncondensed sessions, and the
    /// questions agents parked for the user.
    pub async fn overview(&self) -> Result<Overview, StoreError> {
        let mut projects = Vec::new();
        for summary in self.projects().await? {
            let state = self.state(&summary.name).await?.map(|entry| StateLine {
                line: state_line(&entry.body).unwrap_or(entry.summary),
                updated_at: entry.updated_at,
                author: entry.author,
            });
            let task_lists = self.task_lists(&summary.name, false).await?;
            let uncondensed_sessions = self.sessions_to_condense(&summary.name).await?;
            projects.push(ProjectOverview {
                summary,
                state,
                task_lists,
                uncondensed_sessions,
            });
        }
        let waiting = self.waiting_tasks("needs_input", None).await?;
        let failed = self.waiting_tasks("failed", None).await?;
        let active = self.active_tasks(None).await?;
        let window_start = self.window.start_text();
        let embedding = sqlx::query_as::<_, (String, i64, Option<String>)>(
            "select n.project, count(*), min(g.status) from code_nodes n
             left join code_graphs g on g.tenant_id = n.tenant_id and g.project = n.project
             where n.tenant_id = $1 and n.embedding is null
             group by n.project order by n.project",
        )
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|(project, pending, status)| EmbeddingBacklog {
            project,
            pending,
            status: status.unwrap_or_default(),
            window_start: window_start.clone(),
        })
        .collect();
        let (tasks_done, worked_seconds, new_entries): (i64, i64, i64) = sqlx::query_as(
            "with day as (
                 select (date_trunc('day', now() at time zone 'Europe/Berlin')
                         at time zone 'Europe/Berlin') as start
             )
             select
                 (select count(*) from tasks t join task_lists l on l.id = t.list_id, day
                  where l.tenant_id = $1 and t.status = 'done' and t.finished_at >= day.start),
                 (select coalesce(sum(t.worked_seconds), 0)::bigint
                  from tasks t join task_lists l on l.id = t.list_id, day
                  where l.tenant_id = $1 and t.status = 'done' and t.finished_at >= day.start),
                 (select count(*) from entries, day
                  where tenant_id = $1 and kind not in ('session', 'state')
                    and created_at >= day.start)",
        )
        .bind(self.tenant()?)
        .fetch_one(&self.pool)
        .await?;
        Ok(Overview {
            projects,
            waiting,
            failed,
            active,
            embedding,
            today: Today {
                tasks_done,
                worked_seconds,
                new_entries,
            },
            condense: self
                .condense_requests(None, crate::condense::RECENT_REQUESTS)
                .await?,
        })
    }

    /// Tasks of open lists in `status` (`needs_input` oldest first, `failed` newest first),
    /// of one project or of all.
    pub(crate) async fn waiting_tasks(
        &self,
        status: &str,
        project: Option<&str>,
    ) -> Result<Vec<WaitingQuestion>, StoreError> {
        let rows: Vec<WaitingRow> = sqlx::query_as(
            "select l.project, l.name as list, l.title as list_title, t.ref as reference,
                    t.title, t.note as question, t.updated_at as since
             from tasks t join task_lists l on l.id = t.list_id
             where l.tenant_id = $3 and t.status = $1 and l.status = 'open'
               and ($2::text is null or l.project = $2)
             order by case when $1 = 'failed' then -extract(epoch from t.updated_at)
                           else extract(epoch from t.updated_at) end,
                      l.project, t.position",
        )
        .bind(status)
        .bind(project)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(WaitingQuestion::from).collect())
    }

    /// Tasks agents hold right now, of one project or of all.
    pub(crate) async fn active_tasks(
        &self,
        project: Option<&str>,
    ) -> Result<Vec<ActiveTask>, StoreError> {
        let rows: Vec<ActiveRow> = sqlx::query_as(
            "select l.project, l.name as list, l.title as list_title, t.ref as reference, t.title,
                    (select g.author from task_log g
                     where g.task_id = t.id and g.kind in ('started', 'resumed')
                     order by g.at desc limit 1) as client,
                    t.claimed_by as session, t.started_at, t.lease_until
             from tasks t join task_lists l on l.id = t.list_id
             where l.tenant_id = $2 and t.status = 'in_progress' and t.lease_until > now()
               and l.status = 'open'
               and ($1::text is null or l.project = $1)
             order by t.started_at desc nulls last, l.project",
        )
        .bind(project)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(ActiveTask::from).collect())
    }
}

#[derive(sqlx::FromRow)]
struct ActiveRow {
    project: String,
    list: String,
    list_title: String,
    reference: String,
    title: String,
    client: Option<String>,
    session: Option<String>,
    started_at: Option<DateTime<Utc>>,
    lease_until: DateTime<Utc>,
}

impl From<ActiveRow> for ActiveTask {
    fn from(row: ActiveRow) -> Self {
        ActiveTask {
            project: row.project,
            list: row.list,
            list_title: row.list_title,
            reference: row.reference,
            title: row.title,
            client: row.client,
            session: row.session,
            started_at: row.started_at,
            lease_until: row.lease_until,
        }
    }
}

#[derive(sqlx::FromRow)]
struct WaitingRow {
    project: String,
    list: String,
    list_title: String,
    reference: String,
    title: String,
    question: String,
    since: DateTime<Utc>,
}

impl From<WaitingRow> for WaitingQuestion {
    fn from(row: WaitingRow) -> Self {
        WaitingQuestion {
            project: row.project,
            list: row.list,
            list_title: row.list_title,
            reference: row.reference,
            title: row.title,
            question: row.question,
            since: row.since,
        }
    }
}

/// The first meaningful line of a working state: its heading, or its first line of text.
fn state_line(body: &str) -> Option<String> {
    body.lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

pub async fn overview(Scoped(store): Scoped) -> Result<Json<Overview>, ApiError> {
    Ok(Json(store.overview().await?))
}

pub async fn cockpit(
    Scoped(store): Scoped,
    axum::extract::Path(project): axum::extract::Path<String>,
) -> Result<Json<Cockpit>, ApiError> {
    Ok(Json(store.cockpit(&project).await?))
}

pub async fn projects(Scoped(store): Scoped) -> Result<Json<Vec<ProjectSummary>>, ApiError> {
    Ok(Json(store.projects().await?))
}

/// The session token from the request's cookies, if any.
pub fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value)
        .filter(|value| !value.is_empty())
}

/// Requests that change something need the CSRF header when they come with the cookie.
pub fn needs_csrf_header(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

fn cookie(value: &str, max_age_seconds: i64) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={value}; Path=/; HttpOnly; Secure; SameSite=Strict; \
         Max-Age={max_age_seconds}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

#[derive(Debug, Deserialize)]
pub struct SignIn {
    pub token: String,
}

#[derive(Debug, Serialize)]
pub struct Me {
    pub client: String,
    pub tenant: String,
    pub role: Role,
}

impl From<&Caller> for Me {
    fn from(caller: &Caller) -> Self {
        Me {
            client: caller.client.clone(),
            tenant: caller.tenant_name.clone(),
            role: caller.role,
        }
    }
}

pub async fn sign_in(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(request): Json<SignIn>,
) -> Result<Response, ApiError> {
    if headers.get(CSRF_HEADER).is_none() {
        return Err(ApiError::Forbidden);
    }
    let (caller, session) = store
        .sign_in(request.token.trim())
        .await?
        .ok_or(ApiError::Unauthorized)?;
    let mut response = Json(Me::from(&caller)).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, cookie(&session, SESSION_DAYS * 86_400));
    Ok(response)
}

pub async fn sign_out(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if headers.get(CSRF_HEADER).is_none() {
        return Err(ApiError::Forbidden);
    }
    if let Some(session) = session_cookie(&headers) {
        store.sign_out(session).await?;
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, cookie("", 0));
    Ok(response)
}

/// Serves the built web application: its files, and `index.html` for every other path so that
/// the application's own routes survive a reload.
pub fn static_files<S: Clone + Send + Sync + 'static>(dir: &Path) -> MethodRouter<S> {
    let index = ServeFile::new(dir.join("index.html"));
    get_service(ServeDir::new(dir).fallback(index))
}

#[cfg(test)]
mod tests {
    use agent_memory_core::tasks::{CreateTaskList, FinishTask, NewTask, TaskStatus};
    use agent_memory_core::{Kind, RememberRequest};
    use sqlx::PgPool;

    use crate::store::INITIAL_TENANT;

    use super::*;
    use crate::embed::Embedder;

    #[sqlx::test(migrations = "./migrations")]
    async fn overview_tells_what_failed_who_works_and_what_happened_today(pool: PgPool) {
        let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
        let task = |reference: &str| NewTask {
            reference: Some(reference.into()),
            title: format!("Task {reference}"),
            ..Default::default()
        };
        store
            .create_task_list(
                "claude",
                CreateTaskList {
                    project: "app".into(),
                    name: "work".into(),
                    title: "Work".into(),
                    tasks: vec![task("A-1"), task("A-2"), task("A-3")],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let finish = |status, note: &str| FinishTask {
            status,
            note: note.into(),
            result: String::new(),
            evidence: Vec::new(),
        };
        store
            .next_task("claude", "app", Some("work"), Some("s1"))
            .await
            .unwrap();
        store
            .finish_task(
                "claude",
                "app",
                "work",
                "A-1",
                Some("s1"),
                finish(TaskStatus::Done, ""),
            )
            .await
            .unwrap();
        store
            .next_task("claude", "app", Some("work"), Some("s1"))
            .await
            .unwrap();
        store
            .finish_task(
                "claude",
                "app",
                "work",
                "A-2",
                Some("s1"),
                finish(TaskStatus::Failed, "Tests stay red"),
            )
            .await
            .unwrap();
        store
            .next_task("werkbank", "app", Some("work"), Some("s2"))
            .await
            .unwrap();
        store
            .remember(
                "claude",
                RememberRequest {
                    path: "app/facts/one".into(),
                    kind: Kind::Fact,
                    summary: "One".into(),
                    overview: None,
                    body: None,
                    tags: vec![],
                    valid_until: None,
                    extra: None,
                    code_refs: vec![],
                    relations: vec![],
                },
            )
            .await
            .unwrap();

        let overview = store.overview().await.unwrap();
        assert_eq!(overview.failed.len(), 1);
        assert_eq!(overview.failed[0].reference, "A-2");
        assert_eq!(overview.failed[0].question, "Tests stay red");
        assert_eq!(overview.active.len(), 1);
        let active = &overview.active[0];
        assert_eq!(active.reference, "A-3");
        assert_eq!(active.client.as_deref(), Some("werkbank"));
        assert_eq!(active.session.as_deref(), Some("s2"));
        assert!(active.lease_until > Utc::now());
        assert_eq!(overview.today.tasks_done, 1);
        assert_eq!(overview.today.new_entries, 1);
        assert!(overview.embedding.is_empty());
    }

    #[test]
    fn state_line_takes_the_heading() {
        assert_eq!(
            state_line("\n# Stand: fertig\n\nmehr").as_deref(),
            Some("Stand: fertig")
        );
        assert_eq!(state_line("plain text").as_deref(), Some("plain text"));
        assert_eq!(state_line("  \n"), None);
    }

    #[test]
    fn session_cookie_is_found_among_others() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("theme=dark; am_session=ams_abc; other=1"),
        );
        assert_eq!(session_cookie(&headers), Some("ams_abc"));
        let mut empty = HeaderMap::new();
        empty.insert(header::COOKIE, HeaderValue::from_static("am_session="));
        assert_eq!(session_cookie(&empty), None);
        assert_eq!(session_cookie(&HeaderMap::new()), None);
    }

    #[test]
    fn cookie_is_locked_down() {
        let value = cookie("ams_abc", 60);
        let text = value.to_str().unwrap();
        for part in [
            "HttpOnly",
            "Secure",
            "SameSite=Strict",
            "Path=/",
            "Max-Age=60",
        ] {
            assert!(text.contains(part), "{text}");
        }
    }

    #[test]
    fn only_changing_requests_need_the_csrf_header() {
        assert!(!needs_csrf_header(&Method::GET));
        assert!(needs_csrf_header(&Method::POST));
        assert!(needs_csrf_header(&Method::PUT));
        assert!(needs_csrf_header(&Method::DELETE));
    }
}
