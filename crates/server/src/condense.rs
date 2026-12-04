//! Condense requests: the web interface asks, the local CLI picks a request up, condenses with the
//! user's own model subscription and reports how it went.

use agent_memory_core::condense::{
    CondenseReport, CondenseRequest, NewCondenseRequest, REQUEST_TTL_MINUTES, SILENCE_LIMIT_MINUTES,
};
use agent_memory_core::validate_segment;
use axum::Json;
use axum::extract::{Extension, Path, Query};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::{ApiError, Scoped};
use crate::store::{Caller, Store, StoreError, validate_session_id};

/// Requests listed in the overview and the cockpit.
pub const RECENT_REQUESTS: i64 = 5;

#[derive(sqlx::FromRow)]
struct RequestRow {
    id: Uuid,
    project: Option<String>,
    session: Option<String>,
    status: String,
    requested_by: String,
    requested_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    runner: Option<String>,
    sessions: i32,
    entries: i32,
    error: Option<String>,
    note: Option<String>,
}

impl TryFrom<RequestRow> for CondenseRequest {
    type Error = StoreError;

    fn try_from(row: RequestRow) -> Result<Self, StoreError> {
        Ok(CondenseRequest {
            id: row.id,
            project: row.project,
            session: row.session,
            status: row.status.parse().map_err(StoreError::Invalid)?,
            requested_by: row.requested_by,
            requested_at: row.requested_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            runner: row.runner,
            sessions: row.sessions,
            entries: row.entries,
            error: row.error,
            note: row.note,
        })
    }
}

macro_rules! columns {
    () => {
        "id, project, session, status, requested_by, requested_at, started_at, finished_at, runner, \
         sessions, entries, error, note"
    };
}

impl Store {
    /// Marks requests that waited too long as expired, and running ones whose client went
    /// silent as failed.
    async fn expire_condense_requests(&self) -> Result<(), StoreError> {
        sqlx::query(
            "update condense_requests set status = 'expired', finished_at = now()
             where status = 'waiting' and requested_at < now() - make_interval(mins => $1)",
        )
        .bind(i32::try_from(REQUEST_TTL_MINUTES).unwrap_or(i32::MAX))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "update condense_requests
             set status = 'failed', finished_at = now(),
                 error = 'no sign of life from the client for ' || $1::text || ' minutes; \
                          it probably stopped. Start again; finished parts are kept.'
             where status = 'running'
               and coalesce(alive_at, started_at) < now() - make_interval(mins => $1)",
        )
        .bind(i32::try_from(SILENCE_LIMIT_MINUTES).unwrap_or(i32::MAX))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn create_condense_request(
        &self,
        requested_by: &str,
        request: &NewCondenseRequest,
    ) -> Result<CondenseRequest, StoreError> {
        if let Some(project) = &request.project {
            validate_segment(project)?;
        }
        let project = match &request.session {
            Some(session) => {
                validate_session_id(session)?;
                let of_session: Option<String> = sqlx::query_scalar(
                    "select project from sessions where tenant_id = $2 and id = $1",
                )
                .bind(session)
                .bind(self.tenant()?)
                .fetch_optional(&self.pool)
                .await?;
                let of_session = of_session
                    .ok_or_else(|| StoreError::NotFound(format!("session `{session}`")))?;
                if request.project.as_ref().is_some_and(|p| *p != of_session) {
                    return Err(StoreError::Invalid(format!(
                        "session `{session}` belongs to project `{of_session}`"
                    )));
                }
                Some(of_session)
            }
            None => request.project.clone(),
        };
        let row: RequestRow = sqlx::query_as(concat!(
            "insert into condense_requests (id, project, session, requested_by, tenant_id)
             values ($1, $2, $3, $4, $5)
             returning ",
            columns!(),
            ""
        ))
        .bind(Uuid::now_v7())
        .bind(project)
        .bind(&request.session)
        .bind(requested_by)
        .bind(self.tenant()?)
        .fetch_one(&self.pool)
        .await?;
        row.try_into()
    }

    pub async fn condense_request(&self, id: Uuid) -> Result<CondenseRequest, StoreError> {
        self.expire_condense_requests().await?;
        let row: Option<RequestRow> = sqlx::query_as(concat!(
            "select ",
            columns!(),
            " from condense_requests where tenant_id = $2 and id = $1"
        ))
        .bind(id)
        .bind(self.tenant()?)
        .fetch_optional(&self.pool)
        .await?;
        row.ok_or_else(|| StoreError::NotFound(format!("condense request {id}")))?
            .try_into()
    }

    /// The latest requests, newest first; for a project also those for every project.
    pub async fn condense_requests(
        &self,
        project: Option<&str>,
        limit: i64,
    ) -> Result<Vec<CondenseRequest>, StoreError> {
        if let Some(project) = project {
            validate_segment(project)?;
        }
        self.expire_condense_requests().await?;
        let rows: Vec<RequestRow> = sqlx::query_as(concat!(
            "select ",
            columns!(),
            " from condense_requests
             where tenant_id = $3 and ($1::text is null or project = $1 or project is null)
             order by requested_at desc limit $2"
        ))
        .bind(project)
        .bind(limit)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(TryInto::try_into).collect()
    }

    /// Records what the runner reports. Only a waiting request can start, and only the client
    /// that started a request can finish it.
    pub async fn report_condense(
        &self,
        id: Uuid,
        runner: &str,
        report: &CondenseReport,
    ) -> Result<CondenseRequest, StoreError> {
        self.expire_condense_requests().await?;
        let tenant = self.tenant()?;
        let row: Option<RequestRow> = match report {
            CondenseReport::Running => {
                sqlx::query_as(concat!(
                    "update condense_requests
                     set status = 'running', started_at = now(), runner = $2
                     where tenant_id = $3 and id = $1 and status = 'waiting' returning ",
                    columns!(),
                    ""
                ))
                .bind(id)
                .bind(runner)
                .bind(tenant)
                .fetch_optional(&self.pool)
                .await?
            }
            CondenseReport::Alive => {
                sqlx::query_as(concat!(
                    "update condense_requests set alive_at = now()
                     where tenant_id = $3 and id = $1 and status = 'running' and runner = $2
                     returning ",
                    columns!(),
                    ""
                ))
                .bind(id)
                .bind(runner)
                .bind(tenant)
                .fetch_optional(&self.pool)
                .await?
            }
            CondenseReport::Done {
                sessions, entries, ..
            }
            | CondenseReport::Failed {
                sessions, entries, ..
            } => {
                let (status, error, note) = match report {
                    CondenseReport::Failed { error, .. } => ("failed", Some(error.as_str()), None),
                    CondenseReport::Done { note, .. } => ("done", None, note.as_deref()),
                    CondenseReport::Running | CondenseReport::Alive => {
                        unreachable!("handled above")
                    }
                };
                sqlx::query_as(concat!(
                    "update condense_requests
                     set status = $3, finished_at = now(), sessions = $4, entries = $5, error = $6,
                         note = $7
                     where tenant_id = $8 and id = $1 and status = 'running' and runner = $2
                     returning ",
                    columns!(),
                    ""
                ))
                .bind(id)
                .bind(runner)
                .bind(status)
                .bind(sessions)
                .bind(entries)
                .bind(error)
                .bind(note)
                .bind(tenant)
                .fetch_optional(&self.pool)
                .await?
            }
        };
        match row {
            Some(row) => row.try_into(),
            None => {
                let current = self.condense_request(id).await?;
                let wanted = match report {
                    CondenseReport::Running => "waiting",
                    _ => "running for this client",
                };
                Err(StoreError::Invalid(format!(
                    "condense request {id} is {}, not {wanted}",
                    current.status.as_str()
                )))
            }
        }
    }
}

pub async fn create(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Json(request): Json<NewCondenseRequest>,
) -> Result<(StatusCode, Json<CondenseRequest>), ApiError> {
    let created = store
        .create_condense_request(&client.client, &request)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn get(
    Scoped(store): Scoped,
    Path(id): Path<Uuid>,
) -> Result<Json<CondenseRequest>, ApiError> {
    Ok(Json(store.condense_request(id).await?))
}

#[derive(Debug, Deserialize)]
pub struct ListParams {
    project: Option<String>,
}

pub async fn list(
    Scoped(store): Scoped,
    Query(params): Query<ListParams>,
) -> Result<Json<Vec<CondenseRequest>>, ApiError> {
    Ok(Json(
        store
            .condense_requests(params.project.as_deref(), RECENT_REQUESTS)
            .await?,
    ))
}

pub async fn report(
    Scoped(store): Scoped,
    Extension(client): Extension<Caller>,
    Path(id): Path<Uuid>,
    Json(report): Json<CondenseReport>,
) -> Result<Json<CondenseRequest>, ApiError> {
    Ok(Json(
        store.report_condense(id, &client.client, &report).await?,
    ))
}

#[cfg(test)]
mod tests;
