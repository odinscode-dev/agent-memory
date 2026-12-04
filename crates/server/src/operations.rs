//! What the operator looks at: session history, clients and how a query meets the entries.

use agent_memory_core::{ClientInfo, ProbeHit, SearchProbe, SessionInfo, validate_segment};
use chrono::{DateTime, Utc};
use pgvector::Vector;

use crate::store::{Store, StoreError};

const SESSION_LIMIT: i64 = 200;
const PROBE_NEAREST: i64 = 30;

#[derive(sqlx::FromRow)]
struct SessionRow {
    id: String,
    agent: String,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    end_reason: Option<String>,
    condensed_at: Option<DateTime<Utc>>,
    condensed_bytes: i64,
    discarded_at: Option<DateTime<Utc>>,
    needs_condensing: bool,
}

#[derive(sqlx::FromRow)]
struct ClientRow {
    name: String,
    tenant: String,
    role: String,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    web_sessions: i64,
}

#[derive(sqlx::FromRow)]
struct ProbeRow {
    path: String,
    kind: String,
    summary: String,
    distance: f64,
    words: bool,
}

impl Store {
    /// The latest sessions of a project, newest first.
    pub async fn session_history(&self, project: &str) -> Result<Vec<SessionInfo>, StoreError> {
        validate_segment(project)?;
        let rows: Vec<SessionRow> = sqlx::query_as(
            "select id, agent, started_at, ended_at, end_reason, condensed_at, condensed_bytes,
                    discarded_at,
                    coalesce(discarded_at is null
                             and (ended_at is not null
                              or started_at < now() - interval '12 hours')
                             and (condensed_at is null
                                  or condensed_bytes < transcript_bytes
                                  or (transcript_bytes is null and ended_at > condensed_at)),
                             false) as needs_condensing
             from sessions where tenant_id = $3 and project = $1
             order by started_at desc
             limit $2",
        )
        .bind(project)
        .bind(SESSION_LIMIT)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SessionInfo {
                id: row.id,
                agent: row.agent,
                started_at: row.started_at,
                ended_at: row.ended_at,
                end_reason: row.end_reason,
                condensed_at: row.condensed_at,
                condensed_bytes: row.condensed_bytes,
                discarded_at: row.discarded_at,
                needs_condensing: row.needs_condensing,
            })
            .collect())
    }

    /// Every client of every tenant, most recently used first. Names and use only, no content.
    pub async fn clients(&self) -> Result<Vec<ClientInfo>, StoreError> {
        let rows: Vec<ClientRow> = sqlx::query_as(
            "select c.name, t.name as tenant, c.role, c.created_at, c.last_used_at,
                    (select count(*) from web_sessions s
                     where s.client_id = c.id and s.expires_at > now()) as web_sessions
             from clients c join tenants t on t.id = c.tenant_id
             order by c.last_used_at desc nulls last, c.name",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(ClientInfo {
                    role: row.role.parse().map_err(|e| {
                        StoreError::Invalid(format!("stored client {}: {e}", row.name))
                    })?,
                    name: row.name,
                    tenant: row.tenant,
                    created_at: row.created_at,
                    last_used_at: row.last_used_at,
                    web_sessions: row.web_sessions,
                })
            })
            .collect()
    }

    /// The current entries nearest to a query by meaning, and those its words find, each with
    /// its cosine distance; nothing is cut off, so the threshold can be judged.
    pub async fn search_probe(
        &self,
        project: &str,
        query: &str,
    ) -> Result<SearchProbe, StoreError> {
        validate_segment(project)?;
        let query = query.trim();
        if query.is_empty() {
            return Err(StoreError::Invalid("query must not be empty".into()));
        }
        let vector = self
            .embedder
            .embed(&[query.to_owned()])
            .await?
            .pop()
            .map(Vector::from)
            .ok_or_else(|| StoreError::Invalid("no embedding for query".into()))?;
        let rows: Vec<ProbeRow> = sqlx::query_as(
            "with candidates as (
                 select e.id from entries e
                 where e.tenant_id = $5 and e.project = $3
                   and (e.valid_until is null or e.valid_until > now())
                   and not exists (
                       select 1 from relations r join entries s on s.id = r.from_id
                           where r.to_id = e.id and r.kind = 'supersedes'
                           and (s.valid_until is null or s.valid_until > now()))
             ),
             distances as (
                 select c.entry_id, min(c.embedding <=> $1) as distance
                 from chunks c join candidates k on k.id = c.entry_id
                 group by c.entry_id
             ),
             words as (
                 select distinct c.entry_id
                 from chunks c
                 join candidates k on k.id = c.entry_id
                 cross join websearch_to_tsquery('german', $2) q
                 where c.search @@ q
             ),
             ranked as (
                 select d.entry_id, d.distance, w.entry_id is not null as words,
                        row_number() over (order by d.distance) as nearness
                 from distances d left join words w on w.entry_id = d.entry_id
             )
             select e.path, e.kind, e.summary, r.distance, r.words
             from ranked r join entries e on e.id = r.entry_id
             where r.nearness <= $4 or r.words
             order by r.distance, e.path",
        )
        .bind(vector)
        .bind(query)
        .bind(project)
        .bind(PROBE_NEAREST)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        let hits = rows
            .into_iter()
            .map(|row| {
                Ok(ProbeHit {
                    kind: row.kind.parse().map_err(|e| {
                        StoreError::Invalid(format!("stored entry {}: {e}", row.path))
                    })?,
                    path: row.path,
                    summary: row.summary,
                    distance: row.distance,
                    words: row.words,
                })
            })
            .collect::<Result<_, StoreError>>()?;
        Ok(SearchProbe {
            max_distance: self.vector_max_distance,
            hits,
        })
    }
}

#[cfg(test)]
mod tests;
