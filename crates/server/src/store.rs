//! All database access: entries, search, context, sessions and API clients.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use agent_memory_core::{
    Entry, EntrySummary, Kind, PathError, PendingSession, Relation, RelationKind, RememberRequest,
    Role, SearchHit, SearchRequest, SessionEvent, SessionEventKind, project_of, state_path,
    validate_segment,
};
use chrono::{DateTime, Duration, Utc};
use pgvector::Vector;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use text_splitter::{ChunkConfig, MarkdownSplitter};
use uuid::Uuid;

use crate::embed::{EmbedError, Embedder};
use crate::window::IndexWindow;

/// How long a working state stays visible without being updated.
pub const STATE_LIFETIME: Duration = Duration::days(14);

const DEFAULT_SEARCH_LIMIT: u32 = 10;
const MAX_SEARCH_LIMIT: u32 = 50;
const CONTEXT_STATE_CHARS: usize = 1500;
const CONTEXT_LIST_CHARS: usize = 2400;
const SUMMARY_CHARS: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    InvalidPath(#[from] PathError),
    #[error("{0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error(transparent)]
    Embed(#[from] EmbedError),
    #[error(transparent)]
    Database(sqlx::Error),
    /// A tenant's data was asked for through a store that is not bound to a tenant.
    #[error("no tenant")]
    NoTenant,
}

impl StoreError {
    /// The message a caller sees. Database and embedding errors only go to the log, since they
    /// can name tables, queries or internal addresses.
    pub fn public_message(&self) -> String {
        match self {
            StoreError::Database(error) => {
                tracing::error!(%error, "request failed");
                "internal error".to_owned()
            }
            StoreError::NoTenant => {
                tracing::error!("store used without a tenant");
                "internal error".to_owned()
            }
            StoreError::Embed(error) => {
                tracing::error!(%error, "embedding failed");
                "the embedding service is not available right now; try again later".to_owned()
            }
            other => other.to_string(),
        }
    }
}

/// Postgres refuses text with NUL characters with this code.
const NUL_IN_TEXT: &str = "22021";

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        match &error {
            sqlx::Error::Database(db) if db.code().as_deref() == Some(NUL_IN_TEXT) => {
                StoreError::Invalid("text must not contain NUL characters".into())
            }
            _ => StoreError::Database(error),
        }
    }
}

/// A registered API client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub name: String,
    pub tenant: String,
    pub role: Role,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

/// A tenant: one user or group whose data is kept apart from everyone else's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenant {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub clients: i64,
}

/// Who is asking: determined from the token or browser session, never from the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub tenant: Uuid,
    pub tenant_name: String,
    pub client: String,
    pub role: Role,
}

impl Caller {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
}

struct CallerRow {
    tenant: Uuid,
    tenant_name: String,
    client: String,
    role: String,
}

impl TryFrom<CallerRow> for Caller {
    type Error = StoreError;

    fn try_from(row: CallerRow) -> Result<Self, Self::Error> {
        Ok(Caller {
            role: row
                .role
                .parse()
                .map_err(|e| StoreError::Invalid(format!("stored client {}: {e}", row.client)))?,
            tenant: row.tenant,
            tenant_name: row.tenant_name,
            client: row.client,
        })
    }
}

/// Whether `to` already replaces `from`, directly or through other entries, so that letting
/// `from` replace `to` would hide both.
pub(crate) async fn supersedes_cycle(
    executor: impl sqlx::PgExecutor<'_>,
    from: Uuid,
    to: Uuid,
) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"with recursive replaced(id) as (
               select to_id from relations where from_id = $2 and kind = 'supersedes'
               union
               select r.to_id from relations r join replaced p on r.from_id = p.id
               where r.kind = 'supersedes'
           )
           select exists (select 1 from replaced where id = $1) as "cycle!""#,
        from,
        to
    )
    .fetch_one(executor)
    .await?)
}

/// The entries that count as current knowledge of a project, for an `entries e`: no sessions or
/// working state, not expired and not replaced by a current entry. Every count of entries uses it.
pub(crate) const CURRENT_ENTRY: &str = "e.kind not in ('session', 'state')
    and (e.valid_until is null or e.valid_until > now())
    and not exists (select 1 from relations r join entries s on s.id = r.from_id
                    where r.to_id = e.id and r.kind = 'supersedes'
                      and (s.valid_until is null or s.valid_until > now()))";

pub(crate) fn supersedes_cycle_error(from: &str, to: &str) -> StoreError {
    StoreError::Invalid(format!(
        "`{from}` cannot replace `{to}`: `{to}` already replaces `{from}`, so both would be hidden"
    ))
}

/// Longest accepted session id.
const MAX_SESSION_ID_LEN: usize = 128;

/// Session ids end up in URL paths, so only plain characters are accepted.
pub(crate) fn validate_session_id(id: &str) -> Result<(), StoreError> {
    let valid = !id.is_empty()
        && id.len() <= MAX_SESSION_ID_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if valid {
        Ok(())
    } else {
        Err(StoreError::Invalid(format!(
            "session id `{id}` must be 1 to {MAX_SESSION_ID_LEN} letters, digits, `-`, `_` or `.`"
        )))
    }
}

#[derive(Debug, Clone)]
pub struct Store {
    pub(crate) pool: PgPool,
    pub(crate) embedder: Embedder,
    /// Code graphs (tenant and project) being embedded right now.
    pub(crate) indexing: Arc<Mutex<HashMap<(Uuid, String), IndexRun>>>,
    /// When code graphs are embedded without being asked for.
    pub(crate) window: IndexWindow,
    /// Largest cosine distance at which a vector match still counts as a search hit.
    pub(crate) vector_max_distance: f64,
    /// The tenant whose data this store reads and writes; `None` for server-wide work such as
    /// managing tenants and clients or the background indexer.
    pub(crate) tenant: Option<Uuid>,
}

/// The tenant that owns everything stored before tenants were introduced.
pub const INITIAL_TENANT: Uuid = Uuid::from_u128(1);

/// Cosine distance up to which a vector match counts as a search hit. With BGE-M3, relevant
/// matches land at or below about 0.52 and irrelevant ones at 0.59 or above; this sits in the gap.
/// Full-text matches need no cutoff.
pub const DEFAULT_VECTOR_MAX_DISTANCE: f64 = 0.55;

/// A running indexer of one project.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct IndexRun {
    /// Started on request: keeps running outside the index window.
    pub(crate) forced: bool,
    /// More work arrived while running; start again when done.
    pub(crate) again: bool,
}

struct EntryRow {
    id: Uuid,
    project: String,
    path: String,
    kind: String,
    summary: String,
    overview: Option<String>,
    body: String,
    tags: Vec<String>,
    valid_until: Option<DateTime<Utc>>,
    extra: serde_json::Value,
    code_refs: Vec<String>,
    author: String,
    version: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<EntryRow> for Entry {
    type Error = StoreError;

    fn try_from(row: EntryRow) -> Result<Self, Self::Error> {
        Ok(Entry {
            kind: row
                .kind
                .parse()
                .map_err(|e| StoreError::Invalid(format!("stored entry {}: {e}", row.path)))?,
            id: row.id,
            project: row.project,
            path: row.path,
            summary: row.summary,
            overview: row.overview,
            body: row.body,
            tags: row.tags,
            valid_until: row.valid_until,
            extra: row.extra,
            code_refs: row.code_refs,
            author: row.author,
            version: row.version,
            created_at: row.created_at,
            updated_at: row.updated_at,
            relations: Vec::new(),
        })
    }
}

/// Lets an HNSW index scan continue until the query's limit is met, in exact distance order,
/// instead of stopping after `ef_search` candidates that a filter (project, removed) may then
/// thin out to almost nothing. Applies to the current transaction only.
pub(crate) async fn exact_filtered_scan(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<(), StoreError> {
    sqlx::query("set local hnsw.iterative_scan = 'strict_order'")
        .execute(&mut **tx)
        .await?;
    Ok(())
}

impl Store {
    pub fn new(pool: PgPool, embedder: Embedder) -> Self {
        Store {
            pool,
            embedder,
            indexing: Arc::default(),
            window: IndexWindow::Always,
            vector_max_distance: DEFAULT_VECTOR_MAX_DISTANCE,
            tenant: None,
        }
    }

    /// The same store, bound to one tenant: every read and write stays within its data.
    pub fn in_tenant(&self, tenant: Uuid) -> Store {
        Store {
            tenant: Some(tenant),
            ..self.clone()
        }
    }

    /// The tenant this store is bound to.
    pub(crate) fn tenant(&self) -> Result<Uuid, StoreError> {
        self.tenant.ok_or(StoreError::NoTenant)
    }

    /// Changes the cosine distance up to which vector matches count as hits (above 0, at most 2).
    pub fn with_vector_max_distance(self, distance: f64) -> Result<Self, StoreError> {
        if !(distance > 0.0 && distance <= 2.0) {
            return Err(StoreError::Invalid(format!(
                "vector cutoff {distance}: want a cosine distance above 0 and at most 2"
            )));
        }
        Ok(Store {
            vector_max_distance: distance,
            ..self
        })
    }

    /// Restricts background embedding of code graphs to a daily window.
    pub fn with_index_window(self, window: IndexWindow) -> Self {
        Store { window, ..self }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Creates an entry or replaces the current version of it.
    pub async fn remember(
        &self,
        author: &str,
        request: RememberRequest,
    ) -> Result<Entry, StoreError> {
        let project = project_of(&request.path)?.to_owned();
        let is_state_path = request.path == state_path(&project);
        if (request.kind == Kind::State) != is_state_path {
            return Err(StoreError::Invalid(format!(
                "the working state lives at `{}` with kind `state`, and nothing else does",
                state_path(&project)
            )));
        }
        let summary = one_line(&request.summary);
        if summary.is_empty() {
            return Err(StoreError::Invalid("summary must not be empty".into()));
        }
        let overview = request
            .overview
            .map(|o| o.trim().to_owned())
            .filter(|o| !o.is_empty());
        let body = request.body.unwrap_or_default().trim().to_owned();
        let tags = normalize_tags(request.tags);
        let valid_until = request
            .valid_until
            .or_else(|| (request.kind == Kind::State).then(|| Utc::now() + STATE_LIFETIME));
        let extra = request.extra.unwrap_or_else(|| serde_json::json!({}));
        let code_refs = normalize_code_refs(request.code_refs);
        for relation in &request.relations {
            project_of(&relation.path)?;
            if relation.path == request.path {
                return Err(StoreError::Invalid(
                    "an entry cannot relate to itself".into(),
                ));
            }
        }

        let tenant = self.tenant()?;
        let chunks = split_for_index(&summary, &tags, overview.as_deref(), &body);
        let vectors = self.embedder.embed(&chunks).await?;

        let mut tx = self.pool.begin().await?;
        let existing = sqlx::query_scalar!(
            "select id from entries where tenant_id = $1 and path = $2 for update",
            tenant,
            request.path
        )
        .fetch_optional(&mut *tx)
        .await?;

        let row = match existing {
            Some(id) => {
                snapshot(&mut tx, id).await?;
                sqlx::query_as!(
                    EntryRow,
                    "update entries
                     set kind = $2, summary = $3, overview = $4, body = $5, tags = $6,
                         valid_until = $7, extra = $8, author = $9, code_refs = $10,
                         version = version + 1, updated_at = now()
                     where id = $1
                     returning id, project, path, kind, summary, overview, body, tags,
                               valid_until, extra, code_refs, author, version, created_at, updated_at",
                    id,
                    request.kind.as_str(),
                    summary,
                    overview,
                    body,
                    &tags,
                    valid_until,
                    extra,
                    author,
                    &code_refs,
                )
                .fetch_one(&mut *tx)
                .await?
            }
            None => {
                sqlx::query_as!(
                    EntryRow,
                    "insert into entries
                         (id, project, path, kind, summary, overview, body, tags, valid_until,
                          extra, author, code_refs, tenant_id)
                     values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
                     returning id, project, path, kind, summary, overview, body, tags,
                               valid_until, extra, code_refs, author, version, created_at, updated_at",
                    Uuid::now_v7(),
                    project,
                    request.path,
                    request.kind.as_str(),
                    summary,
                    overview,
                    body,
                    &tags,
                    valid_until,
                    extra,
                    author,
                    &code_refs,
                    tenant,
                )
                .fetch_one(&mut *tx)
                .await?
            }
        };

        sqlx::query!("delete from chunks where entry_id = $1", row.id)
            .execute(&mut *tx)
            .await?;
        for (position, (content, vector)) in chunks.iter().zip(vectors).enumerate() {
            sqlx::query(
                "insert into chunks (entry_id, position, content, embedding) values ($1, $2, $3, $4)",
            )
            .bind(row.id)
            .bind(i32::try_from(position).unwrap_or(i32::MAX))
            .bind(content)
            .bind(Vector::from(vector))
            .execute(&mut *tx)
            .await?;
        }
        for relation in &request.relations {
            let target = sqlx::query_scalar!(
                "select id from entries where tenant_id = $1 and path = $2",
                tenant,
                relation.path
            )
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                StoreError::Invalid(format!(
                    "relation target `{}` does not exist",
                    relation.path
                ))
            })?;
            if relation.kind == RelationKind::Supersedes
                && supersedes_cycle(&mut *tx, row.id, target).await?
            {
                return Err(supersedes_cycle_error(&request.path, &relation.path));
            }
            sqlx::query!(
                "insert into relations (from_id, to_id, kind, tenant_id) values ($1, $2, $3, $4)
                 on conflict do nothing",
                row.id,
                target,
                relation.kind.as_str(),
                tenant
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.with_relations(row.try_into()?).await
    }

    /// Adds the relations of an entry in both directions.
    async fn with_relations(&self, mut entry: Entry) -> Result<Entry, StoreError> {
        let rows: Vec<(String, bool, String, String)> = sqlx::query_as(
            "select r.kind, true, e.path, e.summary
             from relations r join entries e on e.id = r.to_id where r.from_id = $1
             union all
             select r.kind, false, e.path, e.summary
             from relations r join entries e on e.id = r.from_id where r.to_id = $1
             order by 2 desc, 1, 3",
        )
        .bind(entry.id)
        .fetch_all(&self.pool)
        .await?;
        entry.relations = rows
            .into_iter()
            .map(|(kind, outgoing, path, summary)| {
                Ok(Relation {
                    kind: kind.parse::<RelationKind>().map_err(|e| {
                        StoreError::Invalid(format!("stored relation of {}: {e}", entry.path))
                    })?,
                    outgoing,
                    path,
                    summary,
                })
            })
            .collect::<Result<_, StoreError>>()?;
        Ok(entry)
    }

    /// Returns an entry, including expired ones.
    pub async fn read(&self, path: &str) -> Result<Option<Entry>, StoreError> {
        project_of(path)?;
        let row = sqlx::query_as!(
            EntryRow,
            "select id, project, path, kind, summary, overview, body, tags,
                    valid_until, extra, code_refs, author, version, created_at, updated_at
             from entries where tenant_id = $1 and path = $2",
            self.tenant()?,
            path
        )
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(row) => Ok(Some(self.with_relations(row.try_into()?).await?)),
            None => Ok(None),
        }
    }

    /// Lets an entry expire now. It stays readable but no longer shows up in search or context.
    pub async fn forget(&self, author: &str, path: &str) -> Result<Entry, StoreError> {
        project_of(path)?;
        let tenant = self.tenant()?;
        let mut tx = self.pool.begin().await?;
        let id = sqlx::query_scalar!(
            "select id from entries where tenant_id = $1 and path = $2 for update",
            tenant,
            path
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("entry `{path}`")))?;
        snapshot(&mut tx, id).await?;
        let row = sqlx::query_as!(
            EntryRow,
            "update entries
             set valid_until = now(), author = $2, version = version + 1, updated_at = now()
             where id = $1
             returning id, project, path, kind, summary, overview, body, tags,
                       valid_until, extra, code_refs, author, version, created_at, updated_at",
            id,
            author
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row.try_into()
    }

    /// Combined semantic and full-text search over current entries.
    pub async fn search(&self, request: &SearchRequest) -> Result<Vec<SearchHit>, StoreError> {
        let query = request.query.trim();
        if query.is_empty() {
            return Err(StoreError::Invalid("query must not be empty".into()));
        }
        if let Some(project) = &request.project {
            validate_segment(project)?;
        }
        let limit = request
            .limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .clamp(1, MAX_SEARCH_LIMIT);
        let vector = self
            .embedder
            .embed(&[query.to_owned()])
            .await?
            .pop()
            .map(Vector::from)
            .ok_or_else(|| StoreError::Invalid("no embedding for query".into()))?;

        // Both rankings are merged with reciprocal rank fusion.
        let rows: Vec<(String, String, String, DateTime<Utc>, f64)> = sqlx::query_as(
            "with candidates as (
                 select e.id from entries e
                 where e.tenant_id = $7
                   and ($3::text is null or e.project = $3)
                   and ($4::text is null or e.kind = $4)
                   and (e.valid_until is null or e.valid_until > now())
                   and not exists (
                       select 1 from relations r join entries s on s.id = r.from_id
                           where r.to_id = e.id and r.kind = 'supersedes'
                           and (s.valid_until is null or s.valid_until > now()))
             ),
             semantic as (
                 select entry_id, row_number() over (order by distance) as rank
                 from (select c.entry_id, min(c.embedding <=> $1) as distance
                       from chunks c join candidates k on k.id = c.entry_id
                       group by c.entry_id
                       having min(c.embedding <=> $1) <= $6
                       order by distance
                       limit 50) s
             ),
             lexical as (
                 select entry_id, row_number() over (order by relevance desc) as rank
                 from (select c.entry_id, max(ts_rank_cd(c.search, q)) as relevance
                       from chunks c
                       join candidates k on k.id = c.entry_id
                       cross join websearch_to_tsquery('german', $2) q
                       where c.search @@ q
                       group by c.entry_id
                       order by relevance desc
                       limit 50) l
             )
             select e.path, e.kind, e.summary, e.updated_at,
                    (coalesce(1.0 / (60 + s.rank), 0) + coalesce(1.0 / (60 + l.rank), 0))::float8
                        as score
             from entries e
             left join semantic s on s.entry_id = e.id
             left join lexical l on l.entry_id = e.id
             where s.entry_id is not null or l.entry_id is not null
             order by score desc, e.updated_at desc
             limit $5",
        )
        .bind(vector)
        .bind(query)
        .bind(request.project.as_deref())
        .bind(request.kind.map(Kind::as_str))
        .bind(i64::from(limit))
        .bind(self.vector_max_distance)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|(path, kind, summary, updated_at, score)| {
                Ok(SearchHit {
                    kind: kind
                        .parse()
                        .map_err(|e| StoreError::Invalid(format!("stored entry {path}: {e}")))?,
                    path,
                    summary,
                    updated_at,
                    score,
                })
            })
            .collect()
    }

    /// The working state of a project, if there is a current one.
    pub async fn state(&self, project: &str) -> Result<Option<Entry>, StoreError> {
        validate_segment(project)?;
        Ok(self
            .read(&state_path(project))
            .await?
            .filter(|entry| entry.valid_until.is_none_or(|until| until > Utc::now())))
    }

    /// Replaces the working state of a project.
    pub async fn set_state(
        &self,
        author: &str,
        project: &str,
        text: &str,
    ) -> Result<Entry, StoreError> {
        validate_segment(project)?;
        let text = text.trim();
        let summary = text
            .lines()
            .map(|line| line.trim().trim_start_matches('#').trim())
            .find(|line| !line.is_empty())
            .ok_or_else(|| StoreError::Invalid("working state must not be empty".into()))?
            .to_owned();
        self.remember(
            author,
            RememberRequest {
                path: state_path(project),
                kind: Kind::State,
                summary,
                overview: None,
                body: Some(text.to_owned()),
                tags: Vec::new(),
                valid_until: None,
                extra: None,
                code_refs: Vec::new(),
                relations: Vec::new(),
            },
        )
        .await
    }

    /// Short Markdown briefing for the start of a session: working state first, then rules,
    /// decisions, facts and notes as one-liners.
    pub async fn context(&self, project: &str) -> Result<String, StoreError> {
        validate_segment(project)?;
        let tenant = self.tenant()?;
        let state = self.state(project).await?;
        let items = sqlx::query!(
            "select path, kind, summary from entries e
             where tenant_id = $2 and project = $1
               and kind in ('rule', 'decision', 'fact', 'note')
               and (valid_until is null or valid_until > now())
               and not exists (
                   select 1 from relations r join entries s on s.id = r.from_id
                       where r.to_id = e.id and r.kind = 'supersedes'
                       and (s.valid_until is null or s.valid_until > now()))
             order by array_position(array['rule', 'decision', 'fact', 'note'], kind),
                      updated_at desc
             limit 100",
            project,
            tenant
        )
        .fetch_all(&self.pool)
        .await?;
        let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select count(*) from entries e
             where e.tenant_id = $2 and e.project = $1
               and e.kind in ('rule', 'decision', 'fact', 'note')
               and {CURRENT_ENTRY}"
        )))
        .bind(project)
        .bind(tenant)
        .fetch_one(&self.pool)
        .await?;

        let mut out = format!("# Project memory: {project}\n");
        let has_graph = self.graph_status(project).await?.is_some();
        let uncondensed = self.sessions_to_condense(project).await?;
        let task_lists = self.task_briefing(project).await?;
        let skills = self.skill_briefing(project).await?;
        if state.is_none()
            && items.is_empty()
            && !has_graph
            && uncondensed == 0
            && task_lists.is_empty()
            && skills.is_empty()
        {
            out.push_str(
                "\nNothing stored for this project yet. Record decisions, rules and facts with \
                 `remember`, and keep the working state current with `set_state`.\n",
            );
            return Ok(out);
        }

        if let Some(state) = state {
            let _ = write!(
                out,
                "\n## Working state\n\nUpdated {} by {}.\n\n{}\n",
                state.updated_at.format("%Y-%m-%d %H:%M UTC"),
                state.author,
                truncate(&state.body, CONTEXT_STATE_CHARS, &state.path)
            );
        }

        out.push_str(&task_lists);
        out.push_str(&skills);

        let mut used = 0;
        let mut current_kind = String::new();
        let mut shown = 0;
        for item in &items {
            let line = format!("- {} (`{}`)\n", item.summary, item.path);
            if used + line.len() > CONTEXT_LIST_CHARS {
                break;
            }
            if item.kind != current_kind {
                let heading = match item.kind.as_str() {
                    "rule" => "Rules",
                    "decision" => "Decisions",
                    "fact" => "Facts",
                    _ => "Notes",
                };
                let _ = write!(out, "\n## {heading}\n\n");
                current_kind.clone_from(&item.kind);
            }
            out.push_str(&line);
            used += line.len();
            shown += 1;
        }
        let hidden = usize::try_from(total).unwrap_or(0).saturating_sub(shown);
        if hidden > 0 {
            let _ = write!(
                out,
                "\n{hidden} more entries are not listed; use `search`.\n"
            );
        }
        if let Some(graph) = self.graph_status(project).await? {
            let _ = write!(
                out,
                "\n{} Use `code_search`, `code_context` for a file and `code_impact` before \
                 changing shared code.\n",
                graph.summary_line()
            );
        }
        if uncondensed > 0 {
            let _ = write!(
                out,
                "\n{uncondensed} earlier session(s) of this project are not condensed yet. \
                 Tell the user; `agent-memory condense` (or `/merken`) condenses them when \
                 the user asks for it.\n"
            );
        }
        out.push_str(
            "\nUse `search` and `read` for details. Record new decisions with `remember` and \
             update the working state with `set_state` before you stop.\n",
        );
        Ok(out)
    }

    /// Records the start or end of a session. A session belongs to the client that recorded it
    /// first; other clients cannot change it.
    pub async fn record_session(
        &self,
        client: &str,
        event: &SessionEvent,
    ) -> Result<(), StoreError> {
        validate_segment(&event.project)?;
        validate_session_id(&event.session_id)?;
        if event.agent.trim().is_empty() {
            return Err(StoreError::Invalid("agent must not be empty".into()));
        }
        let tenant = self.tenant()?;
        let recorded = match event.event {
            SessionEventKind::Start => sqlx::query!(
                "insert into sessions (id, project, agent, transcript_path, client,
                                       transcript_bytes, tenant_id)
                 values ($1, $2, $3, $4, $5, $6, $7)
                 on conflict (tenant_id, id) do update
                 set project = excluded.project, agent = excluded.agent,
                     transcript_path = coalesce(excluded.transcript_path,
                                                sessions.transcript_path),
                     client = excluded.client,
                     transcript_bytes = coalesce(excluded.transcript_bytes,
                                                 sessions.transcript_bytes)
                 where sessions.client is null or sessions.client = excluded.client",
                event.session_id,
                event.project,
                event.agent,
                event.transcript_path,
                client,
                event.transcript_bytes,
                tenant
            )
            .execute(&self.pool)
            .await?
            .rows_affected(),
            SessionEventKind::End => sqlx::query!(
                "insert into sessions (id, project, agent, transcript_path, ended_at, end_reason,
                                       client, transcript_bytes, tenant_id)
                 values ($1, $2, $3, $4, now(), $5, $6, $7, $8)
                 on conflict (tenant_id, id) do update
                 set ended_at = now(), end_reason = excluded.end_reason,
                     transcript_path = coalesce(excluded.transcript_path,
                                                sessions.transcript_path),
                     client = excluded.client,
                     transcript_bytes = coalesce(excluded.transcript_bytes,
                                                 sessions.transcript_bytes)
                 where sessions.client is null or sessions.client = excluded.client",
                event.session_id,
                event.project,
                event.agent,
                event.transcript_path,
                event.reason,
                client,
                event.transcript_bytes,
                tenant
            )
            .execute(&self.pool)
            .await?
            .rows_affected(),
        };
        if recorded == 0 {
            return Err(StoreError::Forbidden(format!(
                "session `{}` belongs to another client",
                event.session_id
            )));
        }
        Ok(())
    }

    /// Sessions of a project that may have parts not condensed yet, oldest first: never
    /// condensed, ended after the last condensing, with a reported transcript longer than what
    /// was condensed, or still running (only the client can see how far their transcript grew).
    pub async fn pending_sessions(&self, project: &str) -> Result<Vec<PendingSession>, StoreError> {
        validate_segment(project)?;
        Ok(sqlx::query_as!(
            PendingSession,
            "select id, project, agent, transcript_path, started_at, ended_at, condensed_at,
                    condensed_bytes
             from sessions
             where tenant_id = $2 and project = $1 and discarded_at is null
               and (condensed_at is null
                    or ended_at > condensed_at
                    or condensed_bytes < transcript_bytes
                    or (ended_at is null and started_at > now() - interval '30 days'))
             order by started_at",
            project,
            self.tenant()?
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Records that a session is condensed up to `bytes` of its transcript.
    pub async fn mark_condensed(
        &self,
        client: &str,
        id: &str,
        bytes: i64,
        transcript_bytes: Option<i64>,
    ) -> Result<(), StoreError> {
        if bytes < 0 {
            return Err(StoreError::Invalid("bytes must not be negative".into()));
        }
        let tenant = self.tenant()?;
        let owner: Option<Option<String>> = sqlx::query_scalar!(
            "select client from sessions where tenant_id = $1 and id = $2",
            tenant,
            id
        )
        .fetch_optional(&self.pool)
        .await?;
        match owner {
            None => return Err(StoreError::NotFound(format!("session `{id}`"))),
            Some(Some(owner)) if owner != client => {
                return Err(StoreError::Forbidden(format!(
                    "session `{id}` belongs to another client"
                )));
            }
            Some(_) => {}
        }
        sqlx::query!(
            "update sessions set condensed_at = now(), condensed_bytes = $2,
                 client = coalesce(client, $3),
                 transcript_bytes = greatest(transcript_bytes, $4)
             where tenant_id = $5 and id = $1",
            id,
            bytes,
            client,
            transcript_bytes,
            tenant
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Removes a project with everything stored for it: entries and their versions, task
    /// lists, sessions, skills of the project and the code graph. `confirm` must repeat the
    /// project name. Global skills and other projects stay untouched.
    pub async fn delete_project(
        &self,
        project: &str,
        confirm: &str,
    ) -> Result<agent_memory_core::DeletedProject, StoreError> {
        validate_segment(project)?;
        if confirm != project {
            return Err(StoreError::Invalid(format!(
                "to delete project `{project}`, repeat its name as confirmation"
            )));
        }
        let tenant = self.tenant()?;
        let mut tx = self.pool.begin().await?;
        let removed = |table: &'static str| {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "delete from {table} where tenant_id = $2 and project = $1"
            )))
            .bind(project)
            .bind(tenant)
        };
        let entries = removed("entries").execute(&mut *tx).await?.rows_affected();
        let task_lists = removed("task_lists")
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let sessions = removed("sessions").execute(&mut *tx).await?.rows_affected();
        let skills = removed("skills").execute(&mut *tx).await?.rows_affected();
        let graph = removed("code_graphs")
            .execute(&mut *tx)
            .await?
            .rows_affected();
        removed("condense_requests").execute(&mut *tx).await?;
        if entries + task_lists + sessions + skills + graph == 0 {
            return Err(StoreError::NotFound(format!("project `{project}`")));
        }
        tx.commit().await?;
        let count = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        Ok(agent_memory_core::DeletedProject {
            project: project.to_owned(),
            entries: count(entries),
            task_lists: count(task_lists),
            sessions: count(sessions),
            skills: count(skills),
            graph: graph > 0,
        })
    }

    /// Reserves a session for one condensing run for half an hour, so that two runs do not
    /// condense the same part twice. The same run may claim it again to extend the lease.
    pub async fn claim_session(&self, id: &str, run: &str) -> Result<(), StoreError> {
        validate_session_id(id)?;
        if run.trim().is_empty() {
            return Err(StoreError::Invalid("the run needs an id".into()));
        }
        let claimed = sqlx::query(
            "update sessions
             set condensing_by = $2,
                 condensing_until = now() + make_interval(mins => $3)
             where tenant_id = $4 and id = $1
               and (condensing_until is null or condensing_until < now() or condensing_by = $2)",
        )
        .bind(id)
        .bind(run)
        .bind(i32::try_from(agent_memory_core::condense::SILENCE_LIMIT_MINUTES).unwrap_or(30))
        .bind(self.tenant()?)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if claimed > 0 {
            return Ok(());
        }
        let exists: bool = sqlx::query_scalar(
            "select exists (select 1 from sessions where tenant_id = $2 and id = $1)",
        )
        .bind(id)
        .bind(self.tenant()?)
        .fetch_one(&self.pool)
        .await?;
        Err(if exists {
            StoreError::Conflict(format!("session `{id}` is being condensed by another run"))
        } else {
            StoreError::NotFound(format!("session `{id}`"))
        })
    }

    /// Ends the claim of a run on a session.
    pub async fn release_session(&self, id: &str, run: &str) -> Result<(), StoreError> {
        validate_session_id(id)?;
        sqlx::query(
            "update sessions set condensing_by = null, condensing_until = null
             where tenant_id = $3 and id = $1 and condensing_by = $2",
        )
        .bind(id)
        .bind(run)
        .bind(self.tenant()?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Sets a session aside: it is no longer offered for condensing nor counted as open.
    pub async fn discard_session(&self, id: &str) -> Result<(), StoreError> {
        validate_session_id(id)?;
        let updated = sqlx::query!(
            "update sessions set discarded_at = coalesce(discarded_at, now())
             where tenant_id = $2 and id = $1",
            id,
            self.tenant()?
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(StoreError::NotFound(format!("session `{id}`")));
        }
        Ok(())
    }

    /// Takes a discarded session back: it is offered for condensing and counted as open again
    /// as long as it has parts not condensed yet.
    pub async fn restore_session(&self, id: &str) -> Result<(), StoreError> {
        validate_session_id(id)?;
        let updated = sqlx::query!(
            "update sessions set discarded_at = null where tenant_id = $2 and id = $1",
            id,
            self.tenant()?
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(StoreError::NotFound(format!("session `{id}`")));
        }
        Ok(())
    }

    /// Sessions that ended or went quiet without being condensed.
    pub(crate) async fn sessions_to_condense(&self, project: &str) -> Result<i64, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"select count(*) as "count!" from sessions
               where tenant_id = $2 and project = $1 and discarded_at is null
                 and (ended_at is not null or started_at < now() - interval '12 hours')
                 and (condensed_at is null
                      or condensed_bytes < transcript_bytes
                      or (transcript_bytes is null and ended_at > condensed_at))"#,
            project,
            self.tenant()?
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Current decisions, rules, facts and notes of a project as one-liners, newest first.
    pub async fn list_entries(&self, project: &str) -> Result<Vec<EntrySummary>, StoreError> {
        validate_segment(project)?;
        let rows = sqlx::query!(
            "select path, kind, summary, updated_at from entries e
             where tenant_id = $2 and project = $1
               and kind in ('rule', 'decision', 'fact', 'note')
               and (valid_until is null or valid_until > now())
               and not exists (
                   select 1 from relations r join entries s on s.id = r.from_id
                       where r.to_id = e.id and r.kind = 'supersedes'
                       and (s.valid_until is null or s.valid_until > now()))
             order by updated_at desc
             limit 500",
            project,
            self.tenant()?
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(EntrySummary {
                    kind: row.kind.parse().map_err(|e| {
                        StoreError::Invalid(format!("stored entry {}: {e}", row.path))
                    })?,
                    path: row.path,
                    summary: row.summary,
                    updated_at: row.updated_at,
                })
            })
            .collect()
    }

    /// Creates a tenant and returns its id.
    pub async fn create_tenant(&self, name: &str) -> Result<Uuid, StoreError> {
        validate_segment(name)?;
        sqlx::query_scalar!(
            "insert into tenants (id, name) values ($1, $2)
             on conflict (name) do nothing returning id",
            Uuid::now_v7(),
            name
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::Invalid(format!("tenant `{name}` already exists")))
    }

    /// All tenants with the number of their clients.
    pub async fn list_tenants(&self) -> Result<Vec<Tenant>, StoreError> {
        Ok(sqlx::query_as!(
            Tenant,
            r#"select t.id, t.name, t.created_at,
                      (select count(*) from clients c where c.tenant_id = t.id) as "clients!"
               from tenants t order by t.name"#
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Removes a tenant without clients and without data.
    pub async fn remove_tenant(&self, name: &str) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        let id = sqlx::query_scalar!("select id from tenants where name = $1 for update", name)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("tenant `{name}`")))?;
        let used: bool = sqlx::query_scalar(
            "select exists (select 1 from clients where tenant_id = $1)
                 or exists (select 1 from entries where tenant_id = $1)
                 or exists (select 1 from sessions where tenant_id = $1)
                 or exists (select 1 from task_lists where tenant_id = $1)
                 or exists (select 1 from skills where tenant_id = $1)
                 or exists (select 1 from code_graphs where tenant_id = $1)
                 or exists (select 1 from condense_requests where tenant_id = $1)",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if used {
            return Err(StoreError::Conflict(format!(
                "tenant `{name}` still has clients or data"
            )));
        }
        sqlx::query!("delete from tenants where id = $1", id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Registers a client of a tenant and returns its token. Only a hash of the token is stored.
    pub async fn create_client(
        &self,
        name: &str,
        tenant: &str,
        role: Role,
    ) -> Result<String, StoreError> {
        validate_segment(name)?;
        let tenant_id = sqlx::query_scalar!("select id from tenants where name = $1", tenant)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("tenant `{tenant}`")))?;
        let bytes: [u8; 32] = rand::random();
        let token = format!("am_{}", hex::encode(bytes));
        let result = sqlx::query!(
            "insert into clients (id, name, token_hash, tenant_id, role) values ($1, $2, $3, $4, $5)
             on conflict (name) do nothing",
            Uuid::now_v7(),
            name,
            hash_token(&token),
            tenant_id,
            role.as_str()
        )
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::Invalid(format!(
                "client `{name}` already exists"
            )));
        }
        Ok(token)
    }

    /// Who a valid token belongs to.
    pub async fn authenticate(&self, token: &str) -> Result<Option<Caller>, StoreError> {
        sqlx::query_as!(
            CallerRow,
            "with used as (
                 update clients set last_used_at = now() where token_hash = $1
                 returning name, tenant_id, role
             )
             select t.id as tenant, t.name as tenant_name, u.name as client, u.role
             from used u join tenants t on t.id = u.tenant_id",
            hash_token(token)
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Caller::try_from)
        .transpose()
    }

    pub async fn list_clients(&self) -> Result<Vec<Client>, StoreError> {
        sqlx::query!(
            "select c.name, t.name as tenant, c.role, c.created_at, c.last_used_at
             from clients c join tenants t on t.id = c.tenant_id
             order by t.name, c.name"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(Client {
                role: row
                    .role
                    .parse()
                    .map_err(|e| StoreError::Invalid(format!("stored client {}: {e}", row.name)))?,
                name: row.name,
                tenant: row.tenant,
                created_at: row.created_at,
                last_used_at: row.last_used_at,
            })
        })
        .collect()
    }

    pub async fn remove_client(&self, name: &str) -> Result<bool, StoreError> {
        let result = sqlx::query!("delete from clients where name = $1", name)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }
}

/// Copies the current version of an entry into its history.
async fn snapshot(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into entry_versions
             (entry_id, version, kind, summary, overview, body, tags, valid_until, extra,
              code_refs, author, changed_at)
         select id, version, kind, summary, overview, body, tags, valid_until, extra,
                code_refs, author, updated_at
         from entries where id = $1",
        id
    )
    .execute(tx)
    .await?;
    Ok(())
}

pub(crate) fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(SUMMARY_CHARS) {
        Some((index, _)) => format!("{}…", &line[..index]),
        None => line,
    }
}

fn normalize_tags(tags: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = tags
        .into_iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn normalize_code_refs(refs: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = refs
        .into_iter()
        .map(|r| r.trim().trim_start_matches("./").to_owned())
        .filter(|r| !r.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn truncate(text: &str, max_chars: usize, path: &str) -> String {
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => format!("{}\n\n… (read `{path}` for the rest)", &text[..index]),
        None => text.to_owned(),
    }
}

/// Splits the indexed text of an entry into chunks along its Markdown structure. The tags go
/// with the title, so that searching for a tag finds the entry.
fn split_for_index(
    summary: &str,
    tags: &[String],
    overview: Option<&str>,
    body: &str,
) -> Vec<String> {
    let mut text = format!("# {summary}");
    if !tags.is_empty() {
        text.push_str("\n\nTags: ");
        text.push_str(&tags.join(", "));
    }
    for part in [overview.unwrap_or_default(), body] {
        if !part.is_empty() {
            text.push_str("\n\n");
            text.push_str(part);
        }
    }
    let splitter = MarkdownSplitter::new(ChunkConfig::new(300..1200));
    let chunks: Vec<String> = splitter.chunks(&text).map(str::to_owned).collect();
    if chunks.is_empty() {
        vec![text]
    } else {
        chunks
    }
}

#[cfg(test)]
mod tests;
