//! Code graphs from Graphify: upload, background embedding and graph queries.
//!
//! Embedding runs in the background, inside the index window or when asked for. Until a node is
//! embedded, it is found by its identifier but not by meaning.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use agent_memory_core::code::{
    CodeHit, CodeNode, CodePath, CodeSearchRequest, DEFAULT_MAP_NODES, Direction, EntryRef,
    FileContext, GraphMap, GraphMapRequest, GraphStatus, Impact, ImpactItem, MAX_IMPACT_DEPTH,
    MAX_MAP_NODES, MapEdge, MapNode, Neighbor, Neighbors, PathStep,
};
use agent_memory_core::validate_segment;
use chrono::{DateTime, Utc};
use pgvector::Vector;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::embed::BACKGROUND_BATCH;
use crate::store::{IndexRun, Store, StoreError, exact_filtered_scan};

/// How often the scheduler checks for queued graphs.
const SCHEDULER_INTERVAL: Duration = Duration::from_secs(60);
const MAX_NEIGHBORS: usize = 60;
const MAX_IMPACT_ITEMS: usize = 80;
const MAX_FILE_NODES: usize = 80;
const MAX_PATH_LENGTH: usize = 12;
/// A node waiting for its embedding, with the hash of the text it is embedded from.
#[derive(sqlx::FromRow)]
struct PendingNode {
    id: String,
    qualified: String,
    kind: String,
    source_file: Option<String>,
    text_hash: Vec<u8>,
}

/// Failed embedding runs are tried again this many times, inside the index window.
const MAX_INDEX_FAILURES: i32 = 3;
/// How long to wait after a failed run before trying again.
const RETRY_AFTER_MINUTES: i32 = 60;
const DEFAULT_SEARCH_LIMIT: u32 = 10;
const MAX_SEARCH_LIMIT: u32 = 50;

/// Edges along which a change spreads: whoever calls, imports or extends a node depends on it.
const DEPENDENCY_RELATIONS: &[&str] = &[
    "calls",
    "indirect_call",
    "references",
    "imports",
    "imports_from",
    "re_exports",
    "extends",
    "inherits",
    "implements",
];

/// Edges that make one node part of another.
const STRUCTURE_RELATIONS: &[&str] = &["contains", "method", "declares"];

#[derive(Debug, Deserialize)]
struct GraphFile {
    nodes: Vec<GraphFileNode>,
    #[serde(default, alias = "edges")]
    links: Vec<GraphFileLink>,
    #[serde(default)]
    built_at_commit: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GraphFileNode {
    id: String,
    label: String,
    #[serde(default)]
    file_type: Option<String>,
    #[serde(default)]
    source_file: Option<String>,
    #[serde(default)]
    source_location: Option<String>,
    #[serde(default, rename = "_callable")]
    callable: Option<serde_json::Value>,
    #[serde(default, rename = "_callable_class")]
    callable_class: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct GraphFileLink {
    source: String,
    target: String,
    relation: String,
}

/// A node prepared for storage.
#[derive(Debug, Clone, PartialEq)]
struct PreparedNode {
    id: String,
    label: String,
    qualified: String,
    kind: String,
    source_file: Option<String>,
    source_location: Option<String>,
    words: String,
    text_hash: Vec<u8>,
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty()).map(str::to_owned)
}

fn truthy(value: Option<&serde_json::Value>) -> bool {
    matches!(value, Some(serde_json::Value::Bool(true)))
}

/// Whether a node stands for its source file: its label is the file name or, for files with the
/// same name elsewhere, the end of the file's path.
fn labels_its_file(node: &GraphFileNode) -> bool {
    let Some(file) = node.source_file.as_deref().filter(|file| !file.is_empty()) else {
        return false;
    };
    let label = node.label.as_str();
    !label.is_empty()
        && (file == label
            || file
                .strip_suffix(label)
                .is_some_and(|rest| rest.ends_with('/')))
}

fn node_kind(node: &GraphFileNode) -> &'static str {
    if labels_its_file(node) {
        "file"
    } else if truthy(node.callable_class.as_ref()) {
        "class"
    } else if truthy(node.callable.as_ref()) {
        "function"
    } else if node.file_type.as_deref() == Some("concept") {
        "concept"
    } else {
        "symbol"
    }
}

/// Splits identifiers and paths into lowercase words: `iconFuelCan` gives `icon fuel can`.
pub fn split_words(text: &str) -> String {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous: Option<char> = None;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous = None;
            continue;
        }
        let boundary = match previous {
            Some(p) => {
                (p.is_lowercase() && c.is_uppercase())
                    || (p.is_alphabetic() && c.is_numeric())
                    || (p.is_numeric() && c.is_alphabetic())
            }
            None => false,
        };
        if boundary && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.extend(c.to_lowercase());
        previous = Some(c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words.join(" ")
}

/// The text that is embedded for a node.
fn embed_text(qualified: &str, kind: &str, source_file: Option<&str>) -> String {
    match source_file {
        Some(file) => format!("{qualified} ({kind}) in {file}"),
        None => format!("{qualified} ({kind})"),
    }
}

/// Turns a Graphify graph into nodes and edges ready for storage. Edges to unknown nodes and
/// duplicate edges are dropped.
fn prepare(file: GraphFile) -> (Vec<PreparedNode>, Vec<(String, String, String)>) {
    let labels: HashMap<&str, (&str, &'static str)> = file
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), (n.label.as_str(), node_kind(n))))
        .collect();

    // A method or nested symbol is named after its container: `Alert.dismiss()`.
    let mut parents: HashMap<&str, &str> = HashMap::new();
    for link in &file.links {
        let structural = link.relation == "method" || link.relation == "contains";
        if let Some((parent_label, parent_kind)) = labels.get(link.source.as_str())
            && structural
            && *parent_kind != "file"
        {
            parents.insert(link.target.as_str(), parent_label);
        }
    }

    let nodes = file
        .nodes
        .iter()
        .map(|node| {
            let kind = node_kind(node);
            let qualified = match parents.get(node.id.as_str()) {
                Some(parent) if node.label.starts_with('.') => format!("{parent}{}", node.label),
                Some(parent) => format!("{parent}.{}", node.label),
                None => node.label.clone(),
            };
            let text = embed_text(&qualified, kind, node.source_file.as_deref());
            PreparedNode {
                id: node.id.clone(),
                label: node.label.clone(),
                words: split_words(&format!(
                    "{qualified} {}",
                    node.source_file.as_deref().unwrap_or_default()
                )),
                text_hash: Sha256::digest(text.as_bytes()).to_vec(),
                qualified,
                kind: kind.to_owned(),
                source_file: non_empty(node.source_file.as_deref()),
                source_location: non_empty(node.source_location.as_deref()),
            }
        })
        .collect();

    let mut seen = HashSet::new();
    let edges = file
        .links
        .into_iter()
        .filter(|l| {
            labels.contains_key(l.source.as_str()) && labels.contains_key(l.target.as_str())
        })
        .map(|l| (l.source, l.target, l.relation))
        .filter(|edge| seen.insert(edge.clone()))
        .collect();
    (nodes, edges)
}

type NodeRow = (String, String, String, Option<String>, Option<String>);

#[derive(sqlx::FromRow)]
struct StatusRow {
    commit: String,
    node_count: i32,
    edge_count: i32,
    status: String,
    error: Option<String>,
    uploaded_by: String,
    uploaded_at: DateTime<Utc>,
    indexed_at: Option<DateTime<Utc>>,
    pending: i64,
}

#[derive(sqlx::FromRow)]
struct ScoredNodeRow {
    id: String,
    qualified: String,
    kind: String,
    source_file: Option<String>,
    source_location: Option<String>,
    score: f64,
}

#[derive(sqlx::FromRow)]
struct NeighborRow {
    relation: String,
    outgoing: bool,
    id: String,
    qualified: String,
    kind: String,
    source_file: Option<String>,
    source_location: Option<String>,
}

fn to_node((id, qualified, kind, source_file, source_location): NodeRow) -> CodeNode {
    CodeNode {
        id,
        qualified,
        kind,
        source_file,
        source_location,
    }
}

impl Store {
    /// Replaces the code graph of a project and starts embedding its new or changed nodes.
    pub async fn upload_graph(
        &self,
        author: &str,
        project: &str,
        body: &[u8],
        commit: Option<String>,
    ) -> Result<GraphStatus, StoreError> {
        validate_segment(project)?;
        let file: GraphFile = serde_json::from_slice(body)
            .map_err(|e| StoreError::Invalid(format!("not a Graphify graph file: {e}")))?;
        let commit = commit
            .or_else(|| file.built_at_commit.clone())
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| StoreError::Invalid("the graph names no commit".into()))?;
        let mut seen = HashSet::new();
        let mut twice: Vec<&str> = file
            .nodes
            .iter()
            .map(|n| n.id.as_str())
            .filter(|id| !seen.insert(*id))
            .collect();
        if !twice.is_empty() {
            twice.sort_unstable();
            twice.dedup();
            let shown: Vec<String> = twice.iter().take(5).map(|id| format!("`{id}`")).collect();
            return Err(StoreError::Invalid(format!(
                "the graph has {} node id(s) more than once: {}",
                twice.len(),
                shown.join(", ")
            )));
        }
        let (nodes, edges) = prepare(file);
        let start_now = self.indexing_allowed(project);

        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "insert into code_graphs
                 (project, commit, node_count, edge_count, status, uploaded_by, uploaded_at,
                  tenant_id)
             values ($1, $2, $3, $4, $6, $5, now(), $7)
             on conflict (tenant_id, project) do update
             set commit = excluded.commit, node_count = excluded.node_count,
                 edge_count = excluded.edge_count, status = excluded.status, error = null,
                 uploaded_by = excluded.uploaded_by, uploaded_at = now(), indexed_at = null,
                 failures = 0, failed_at = null",
        )
        .bind(project)
        .bind(&commit)
        .bind(i32::try_from(nodes.len()).unwrap_or(i32::MAX))
        .bind(i32::try_from(edges.len()).unwrap_or(i32::MAX))
        .bind(author)
        .bind(if start_now { "indexing" } else { "queued" })
        .bind(self.tenant()?)
        .execute(&mut *tx)
        .await?;

        let column = |f: fn(&PreparedNode) -> String| nodes.iter().map(f).collect::<Vec<_>>();
        let ids = column(|n| n.id.clone());
        // An unchanged node keeps its embedding; a changed one is embedded again.
        sqlx::query(
            "insert into code_nodes
                 (tenant_id, project, id, label, qualified, kind, source_file, source_location,
                  words, text_hash)
             select $10, $1, * from unnest($2::text[], $3::text[], $4::text[], $5::text[],
                                           $6::text[], $7::text[], $8::text[], $9::bytea[])
             on conflict (tenant_id, project, id) do update
             set label = excluded.label, qualified = excluded.qualified, kind = excluded.kind,
                 source_file = excluded.source_file, source_location = excluded.source_location,
                 words = excluded.words,
                 embedding = case when code_nodes.text_hash = excluded.text_hash
                                  then code_nodes.embedding end,
                 text_hash = excluded.text_hash",
        )
        .bind(project)
        .bind(&ids)
        .bind(column(|n| n.label.clone()))
        .bind(column(|n| n.qualified.clone()))
        .bind(column(|n| n.kind.clone()))
        .bind(
            nodes
                .iter()
                .map(|n| n.source_file.clone())
                .collect::<Vec<_>>(),
        )
        .bind(
            nodes
                .iter()
                .map(|n| n.source_location.clone())
                .collect::<Vec<_>>(),
        )
        .bind(column(|n| n.words.clone()))
        .bind(
            nodes
                .iter()
                .map(|n| n.text_hash.clone())
                .collect::<Vec<_>>(),
        )
        .bind(self.tenant()?)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "delete from code_nodes where tenant_id = $3 and project = $1 and id <> all($2)",
        )
        .bind(project)
        .bind(&ids)
        .bind(self.tenant()?)
        .execute(&mut *tx)
        .await?;

        sqlx::query("delete from code_edges where tenant_id = $2 and project = $1")
            .bind(project)
            .bind(self.tenant()?)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "insert into code_edges (tenant_id, project, source, target, relation)
             select $5, $1, * from unnest($2::text[], $3::text[], $4::text[])",
        )
        .bind(project)
        .bind(edges.iter().map(|e| e.0.clone()).collect::<Vec<_>>())
        .bind(edges.iter().map(|e| e.1.clone()).collect::<Vec<_>>())
        .bind(edges.iter().map(|e| e.2.clone()).collect::<Vec<_>>())
        .bind(self.tenant()?)
        .execute(&mut *tx)
        .await?;
        // A graph whose nodes all kept their embeddings needs no indexing.
        sqlx::query(
            "update code_graphs set status = 'ready', indexed_at = now()
             where tenant_id = $2 and project = $1 and not exists (
                 select 1 from code_nodes where tenant_id = $2 and project = $1 and embedding is null)",
        )
        .bind(project)
        .bind(self.tenant()?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        if start_now {
            self.spawn_indexer(project.to_owned(), false);
        }
        self.graph_status(project)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("code graph of {project}")))
    }

    /// Whether a graph may be embedded now: inside the index window, or while an indexer
    /// started on request runs for it.
    fn indexing_allowed(&self, project: &str) -> bool {
        self.window.contains(Utc::now()) || self.forced_run(project)
    }

    fn forced_run(&self, project: &str) -> bool {
        let Some(tenant) = self.tenant else {
            return false;
        };
        self.indexing.lock().is_ok_and(|runs| {
            runs.get(&(tenant, project.to_owned()))
                .is_some_and(|run| run.forced)
        })
    }

    /// Embeds pending nodes of a project in the background. If an indexer already runs for the
    /// project, it is told to look again when done; `forced` lets it run outside the window.
    pub fn spawn_indexer(&self, project: String, forced: bool) {
        let Some(tenant) = self.tenant else {
            tracing::error!(%project, "indexer started without a tenant");
            return;
        };
        let key = (tenant, project.clone());
        {
            let Ok(mut runs) = self.indexing.lock() else {
                return;
            };
            if let Some(run) = runs.get_mut(&key) {
                run.again = true;
                run.forced |= forced;
                return;
            }
            runs.insert(
                key.clone(),
                IndexRun {
                    forced,
                    again: false,
                },
            );
        }
        let store = self.clone();
        tokio::spawn(async move {
            let uploaded_at: Option<DateTime<Utc>> = sqlx::query_scalar(
                "select uploaded_at from code_graphs where tenant_id = $2 and project = $1",
            )
            .bind(&project)
            .bind(tenant)
            .fetch_optional(&store.pool)
            .await
            .ok()
            .flatten();
            let result = store.index_pending(&project).await;
            let rerun = store
                .indexing
                .lock()
                .ok()
                .and_then(|mut runs| runs.remove(&key))
                .filter(|run| run.again);
            match result {
                Ok(()) => {
                    if let Some(run) = rerun {
                        store.spawn_indexer(project, run.forced);
                    }
                }
                Err(error) => {
                    tracing::error!(%project, %error, "indexing code graph failed");
                    if let Some(run) = rerun {
                        store.spawn_indexer(project, run.forced);
                        return;
                    }
                    // A graph uploaded meanwhile keeps its own status.
                    let _ = sqlx::query(
                        "update code_graphs
                         set status = 'failed', error = $2, failures = failures + 1,
                             failed_at = now()
                         where tenant_id = $4 and project = $1 and uploaded_at = $3",
                    )
                    .bind(&project)
                    .bind(error.to_string())
                    .bind(uploaded_at)
                    .bind(tenant)
                    .execute(&store.pool)
                    .await;
                }
            }
        });
    }

    /// Starts embedding a project's graph now, regardless of the index window.
    pub async fn index_now(&self, project: &str) -> Result<GraphStatus, StoreError> {
        self.require_graph(project).await?;
        sqlx::query(
            "update code_graphs set status = 'indexing', error = null
             where tenant_id = $2 and project = $1 and exists (
                 select 1 from code_nodes where tenant_id = $2 and project = $1 and embedding is null)",
        )
        .bind(project)
        .bind(self.tenant()?)
        .execute(&self.pool)
        .await?;
        self.spawn_indexer(project.to_owned(), true);
        self.require_graph(project).await
    }

    /// Starts indexers for graphs that wait for the window, or puts graphs back in the queue
    /// when the window is closed and nobody works on them, for example after a restart.
    pub async fn start_due_indexing(&self) -> Result<(), StoreError> {
        let open = self.window.contains(Utc::now());
        // Oldest uploads first, whichever tenant they belong to, so that no tenant waits behind
        // another's stream of uploads.
        let graphs: Vec<(Uuid, String)> = sqlx::query_as(
            "select tenant_id, project from code_graphs
             where status in ('queued', 'indexing')
                or ($1 and status = 'failed' and failures < $2
                    and failed_at < now() - make_interval(mins => $3))
             order by uploaded_at",
        )
        .bind(open)
        .bind(MAX_INDEX_FAILURES)
        .bind(RETRY_AFTER_MINUTES)
        .fetch_all(&self.pool)
        .await?;
        for (tenant, project) in graphs {
            let key = (tenant, project);
            let running = self
                .indexing
                .lock()
                .is_ok_and(|runs| runs.contains_key(&key));
            if running {
                continue;
            }
            let store = self.in_tenant(tenant);
            if open {
                store.spawn_indexer(key.1, false);
            } else {
                store.requeue(&key.1).await?;
            }
        }
        Ok(())
    }

    /// Checks for due graphs now and then every minute, for as long as the server runs.
    pub fn spawn_scheduler(&self) {
        tracing::info!(window = %self.window, "code graphs are embedded inside this window");
        let store = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SCHEDULER_INTERVAL);
            loop {
                interval.tick().await;
                if let Err(error) = store.start_due_indexing().await {
                    tracing::error!(%error, "cannot start indexing of code graphs");
                }
            }
        });
    }

    async fn requeue(&self, project: &str) -> Result<(), StoreError> {
        sqlx::query(
            "update code_graphs set status = 'queued' where tenant_id = $2 and project = $1 and status = 'indexing'",
        )
        .bind(project)
        .bind(self.tenant()?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Embeds nodes in small batches until none are pending or the window closes. Each batch
    /// waits until no interactive request is running.
    async fn index_pending(&self, project: &str) -> Result<(), StoreError> {
        let mut started = false;
        loop {
            if !self.indexing_allowed(project) {
                tracing::info!(%project, "index window closed, graph queued");
                return self.requeue(project).await;
            }
            if !started {
                sqlx::query(
                    "update code_graphs set status = 'indexing', error = null
                     where tenant_id = $2 and project = $1 and status <> 'indexing'",
                )
                .bind(project)
                .bind(self.tenant()?)
                .execute(&self.pool)
                .await?;
                started = true;
            }
            let rows: Vec<PendingNode> = sqlx::query_as(
                "select id, qualified, kind, source_file, text_hash from code_nodes
                 where tenant_id = $3 and project = $1 and embedding is null
                 order by id limit $2",
            )
            .bind(project)
            .bind(i64::try_from(BACKGROUND_BATCH).unwrap_or(i64::MAX))
            .bind(self.tenant()?)
            .fetch_all(&self.pool)
            .await?;
            if rows.is_empty() {
                let done = sqlx::query(
                    "update code_graphs set status = 'ready', indexed_at = now()
                     where tenant_id = $2 and project = $1 and not exists (
                         select 1 from code_nodes where tenant_id = $2 and project = $1 and embedding is null)",
                )
                .bind(project)
                .bind(self.tenant()?)
                .execute(&self.pool)
                .await?
                .rows_affected();
                if done > 0 || self.graph_status(project).await?.is_none() {
                    return Ok(());
                }
                // Nodes arrived meanwhile.
                continue;
            }
            let texts: Vec<String> = rows
                .iter()
                .map(|n| embed_text(&n.qualified, &n.kind, n.source_file.as_deref()))
                .collect();
            let vectors = self.embedder.embed_background(&texts).await?;
            let mut tx = self.pool.begin().await?;
            // A node whose text changed while it was embedded keeps waiting for its new vector.
            for (node, vector) in rows.iter().zip(vectors) {
                sqlx::query(
                    "update code_nodes set embedding = $3
                     where tenant_id = $5 and project = $1 and id = $2 and text_hash = $4",
                )
                .bind(project)
                .bind(&node.id)
                .bind(Vector::from(vector))
                .bind(&node.text_hash)
                .bind(self.tenant()?)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
        }
    }

    pub async fn graph_status(&self, project: &str) -> Result<Option<GraphStatus>, StoreError> {
        validate_segment(project)?;
        let row: Option<StatusRow> = sqlx::query_as(
            "select commit, node_count, edge_count, status, error, uploaded_by, uploaded_at,
                    indexed_at,
                    (select count(*) from code_nodes n
                     where n.tenant_id = g.tenant_id and n.project = g.project and n.embedding is null) as pending
             from code_graphs g where tenant_id = $2 and project = $1",
        )
        .bind(project)
        .bind(self.tenant()?)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| GraphStatus {
            project: project.to_owned(),
            commit: row.commit,
            node_count: row.node_count,
            edge_count: row.edge_count,
            status: row.status,
            error: row.error,
            uploaded_by: row.uploaded_by,
            uploaded_at: row.uploaded_at,
            indexed_at: row.indexed_at,
            pending: row.pending,
        }))
    }

    async fn require_graph(&self, project: &str) -> Result<GraphStatus, StoreError> {
        self.graph_status(project).await?.ok_or_else(|| {
            StoreError::NotFound(format!(
                "code graph of {project}; upload one with `agent-memory graph push`"
            ))
        })
    }

    /// Finds a node by id, file path or symbol name.
    pub async fn resolve_node(&self, project: &str, query: &str) -> Result<CodeNode, StoreError> {
        let query = query.trim().trim_start_matches("./");
        let exact: Option<NodeRow> = sqlx::query_as(
            "select id, qualified, kind, source_file, source_location from code_nodes
             where tenant_id = $3 and project = $1 and (id = $2 or (kind = 'file' and source_file = $2))
             order by (id = $2) desc limit 1",
        )
        .bind(project)
        .bind(query)
        .bind(self.tenant()?)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = exact {
            return Ok(to_node(row));
        }
        let candidates: Vec<NodeRow> = sqlx::query_as(
            "select id, qualified, kind, source_file, source_location from code_nodes
             where tenant_id = $3 and project = $1
               and (lower(qualified) = lower($2) or lower(qualified) = lower($2) || '()'
                    or lower(label) = lower($2)
                    or lower(label) = lower($2) || '()' or lower(label) = '.' || lower($2) || '()')
             order by kind = 'concept', qualified
             limit 11",
        )
        .bind(project)
        .bind(query)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        match candidates.len() {
            0 => Err(StoreError::NotFound(format!(
                "code node `{query}` in {project}; try `code_search`"
            ))),
            1 => Ok(to_node(candidates.into_iter().next().unwrap_or_default())),
            _ => Err(StoreError::Invalid(format!(
                "`{query}` matches several nodes, use one of these ids:\n{}",
                candidates
                    .into_iter()
                    .take(10)
                    .map(|row| {
                        let node = to_node(row);
                        format!("- `{}` ({}, {})", node.id, node.qualified, node.location())
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            ))),
        }
    }

    async fn nodes_by_id(
        &self,
        project: &str,
        ids: &[String],
    ) -> Result<HashMap<String, CodeNode>, StoreError> {
        let rows: Vec<NodeRow> = sqlx::query_as(
            "select id, qualified, kind, source_file, source_location from code_nodes
             where tenant_id = $3 and project = $1 and id = any($2)",
        )
        .bind(project)
        .bind(ids)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.0.clone(), to_node(row)))
            .collect())
    }

    /// Semantic and identifier search over the nodes of a code graph.
    pub async fn code_search(
        &self,
        request: &CodeSearchRequest,
    ) -> Result<Vec<CodeHit>, StoreError> {
        let query = request.query.trim();
        if query.is_empty() {
            return Err(StoreError::Invalid("query must not be empty".into()));
        }
        self.require_graph(&request.project).await?;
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
        let words = split_words(query);
        let mut tx = self.pool.begin().await?;
        exact_filtered_scan(&mut tx).await?;
        let rows: Vec<ScoredNodeRow> =
            sqlx::query_as(
                "with semantic as (
                     select id, row_number() over (order by distance) as rank
                     from (select id, embedding <=> $2 as distance from code_nodes
                           where tenant_id = $6 and project = $1 and embedding is not null
                           order by distance limit 50) s
                     where distance <= $5
                 ),
                 lexical as (
                     select id, row_number() over (order by relevance desc) as rank
                     from (select id, ts_rank_cd(search, q) as relevance
                           from code_nodes, plainto_tsquery('simple', $3) q
                           where tenant_id = $6 and project = $1 and search @@ q
                           order by relevance desc limit 50) l
                 )
                 select n.id, n.qualified, n.kind, n.source_file, n.source_location,
                        (coalesce(1.0 / (60 + s.rank), 0) + coalesce(1.0 / (60 + l.rank), 0))::float8
                            as score
                 from code_nodes n
                 left join semantic s on s.id = n.id
                 left join lexical l on l.id = n.id
                 where n.tenant_id = $6 and n.project = $1 and (s.id is not null or l.id is not null)
                 order by score desc, n.kind = 'concept', n.qualified
                 limit $4",
            )
            .bind(&request.project)
            .bind(vector)
            .bind(words)
            .bind(i64::from(limit))
            .bind(self.vector_max_distance)
            .bind(self.tenant()?)
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(rows
            .into_iter()
            .map(|row| CodeHit {
                node: to_node((
                    row.id,
                    row.qualified,
                    row.kind,
                    row.source_file,
                    row.source_location,
                )),
                score: row.score,
            })
            .collect())
    }

    /// Direct neighbors of a node.
    pub async fn code_neighbors(
        &self,
        project: &str,
        node: &str,
        direction: Direction,
    ) -> Result<Neighbors, StoreError> {
        self.require_graph(project).await?;
        let node = self.resolve_node(project, node).await?;
        let rows: Vec<NeighborRow> = sqlx::query_as(
            "select e.relation, e.source = $2 as outgoing, n.id, n.qualified, n.kind,
                        n.source_file, n.source_location
                 from code_edges e
                 join code_nodes n on n.tenant_id = e.tenant_id and n.project = e.project
                      and n.id = case when e.source = $2 then e.target else e.source end
                 where e.tenant_id = $5 and e.project = $1
                   and (($3 and e.source = $2) or ($4 and e.target = $2))
                 order by outgoing desc, e.relation, n.qualified",
        )
        .bind(project)
        .bind(&node.id)
        .bind(direction != Direction::Incoming)
        .bind(direction != Direction::Outgoing)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        let omitted = rows.len().saturating_sub(MAX_NEIGHBORS);
        let neighbors = rows
            .into_iter()
            .take(MAX_NEIGHBORS)
            .map(|row| Neighbor {
                relation: row.relation,
                outgoing: row.outgoing,
                node: to_node((
                    row.id,
                    row.qualified,
                    row.kind,
                    row.source_file,
                    row.source_location,
                )),
            })
            .collect();
        Ok(Neighbors {
            node,
            neighbors,
            omitted,
        })
    }

    async fn edges(&self, project: &str) -> Result<Vec<(String, String, String)>, StoreError> {
        Ok(sqlx::query_as(
            "select source, target, relation from code_edges where tenant_id = $2 and project = $1",
        )
        .bind(project)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Nodes and edges of a code graph for drawing it, cut to the best connected nodes.
    pub async fn graph_map(
        &self,
        project: &str,
        request: &GraphMapRequest,
    ) -> Result<GraphMap, StoreError> {
        let status = self.require_graph(project).await?;
        let limit = request
            .limit
            .unwrap_or(DEFAULT_MAP_NODES)
            .clamp(1, MAX_MAP_NODES) as usize;
        let prefix = request
            .prefix
            .as_deref()
            .map(|p| p.trim().trim_start_matches("./"))
            .filter(|p| !p.is_empty());
        let rows: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
            "select id, label, kind, source_file from code_nodes
             where tenant_id = $4 and project = $1
               and (cardinality($2::text[]) = 0 or kind = any($2))
               and ($3::text is null or starts_with(source_file, $3))",
        )
        .bind(project)
        .bind(&request.kinds)
        .bind(prefix)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        let edges = self.edges(project).await?;
        let mut degree: HashMap<&str, u32> = HashMap::new();
        let mut seen: HashSet<(&str, &str)> = HashSet::new();
        for (source, target, _) in &edges {
            if source != target && seen.insert((source.as_str(), target.as_str())) {
                *degree.entry(source.as_str()).or_default() += 1;
                *degree.entry(target.as_str()).or_default() += 1;
            }
        }
        let matching = rows.len();
        let mut nodes: Vec<MapNode> = rows
            .into_iter()
            .map(|(id, label, kind, file)| MapNode {
                degree: degree.get(id.as_str()).copied().unwrap_or(0),
                id,
                label,
                kind,
                file: file.filter(|f| !f.is_empty()),
            })
            .collect();
        nodes.sort_by(|a, b| b.degree.cmp(&a.degree).then_with(|| a.id.cmp(&b.id)));
        nodes.truncate(limit);
        let kept: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        let edges = edges
            .iter()
            .filter(|(source, target, _)| {
                source != target && kept.contains(source.as_str()) && kept.contains(target.as_str())
            })
            .map(|(source, target, relation)| MapEdge {
                source: source.clone(),
                target: target.clone(),
                relation: relation.clone(),
            })
            .collect();
        Ok(GraphMap {
            project: project.to_owned(),
            commit: status.commit,
            matching: u32::try_from(matching).unwrap_or(u32::MAX),
            truncated: matching > nodes.len(),
            nodes,
            edges,
        })
    }

    /// Shortest connection between two nodes, following edges in either direction.
    pub async fn code_path(
        &self,
        project: &str,
        from: &str,
        to: &str,
    ) -> Result<CodePath, StoreError> {
        self.require_graph(project).await?;
        let from = self.resolve_node(project, from).await?;
        let to = self.resolve_node(project, to).await?;
        let edges = self.edges(project).await?;
        let hops = shortest_path(&edges, &from.id, &to.id);
        let ids: Vec<String> = hops.iter().map(|hop| hop.0.clone()).collect();
        let nodes = self.nodes_by_id(project, &ids).await?;
        let steps = hops
            .into_iter()
            .filter_map(|(id, relation, forward)| {
                Some(PathStep {
                    relation,
                    forward,
                    node: nodes.get(&id)?.clone(),
                })
            })
            .collect();
        Ok(CodePath {
            from,
            to,
            steps,
            max_steps: MAX_PATH_LENGTH,
        })
    }

    /// Everything that depends on a node, directly or through up to `depth` steps. For a file
    /// or class, its contents count as the changed node too.
    pub async fn code_impact(
        &self,
        project: &str,
        node: &str,
        depth: Option<u32>,
    ) -> Result<Impact, StoreError> {
        self.require_graph(project).await?;
        let node = self.resolve_node(project, node).await?;
        let depth = depth.unwrap_or(2).clamp(1, MAX_IMPACT_DEPTH);
        let edges = self.edges(project).await?;
        let found = dependents(&edges, &node.id, depth);
        let omitted = found.len().saturating_sub(MAX_IMPACT_ITEMS);
        let found: Vec<_> = found.into_iter().take(MAX_IMPACT_ITEMS).collect();
        let ids: Vec<String> = found.iter().map(|f| f.0.clone()).collect();
        let nodes = self.nodes_by_id(project, &ids).await?;
        let dependents = found
            .into_iter()
            .filter_map(|(id, distance, relation)| {
                Some(ImpactItem {
                    distance,
                    relation,
                    node: nodes.get(&id)?.clone(),
                })
            })
            .collect();
        Ok(Impact {
            node,
            depth,
            dependents,
            omitted,
        })
    }

    /// Symbols of a file, the files that use it and the entries about it.
    pub async fn code_file(&self, project: &str, path: &str) -> Result<FileContext, StoreError> {
        validate_segment(project)?;
        let path = path.trim().trim_start_matches("./");
        let rows: Vec<NodeRow> = sqlx::query_as(
            "select id, qualified, kind, source_file, source_location from code_nodes
             where tenant_id = $3 and project = $1 and source_file = $2
             order by kind <> 'file',
                      coalesce(nullif(regexp_replace(source_location, '\\D', '', 'g'), '')::int, 0),
                      qualified",
        )
        .bind(project)
        .bind(path)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        let ids: Vec<String> = rows.iter().map(|row| row.0.clone()).collect();
        let used_by: Vec<String> = sqlx::query_scalar(
            "select distinct user_node.source_file from code_edges e
             join code_nodes user_node on user_node.tenant_id = e.tenant_id and user_node.project = e.project and user_node.id = e.source
             where e.tenant_id = $5 and e.project = $1 and e.target = any($2) and e.relation = any($3)
               and user_node.source_file is not null and user_node.source_file <> $4
             order by 1",
        )
        .bind(project)
        .bind(&ids)
        .bind(DEPENDENCY_RELATIONS)
        .bind(path)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        let mut refs = ids.clone();
        refs.push(path.to_owned());
        let entries: Vec<(String, String, String)> = sqlx::query_as(
            "select path, kind, summary from entries e
             where tenant_id = $3 and project = $1 and code_refs && $2
               and (valid_until is null or valid_until > now())
               and not exists (
                   select 1 from relations r join entries s on s.id = r.from_id
                       where r.to_id = e.id and r.kind = 'supersedes'
                       and (s.valid_until is null or s.valid_until > now()))
             order by updated_at desc",
        )
        .bind(project)
        .bind(&refs)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        if rows.is_empty() && entries.is_empty() {
            return Err(StoreError::NotFound(format!(
                "file `{path}` in the code graph of {project}"
            )));
        }
        let omitted = rows.len().saturating_sub(MAX_FILE_NODES);
        Ok(FileContext {
            file: path.to_owned(),
            nodes: rows.into_iter().take(MAX_FILE_NODES).map(to_node).collect(),
            omitted,
            used_by,
            entries: entries
                .into_iter()
                .filter_map(|(path, kind, summary)| {
                    Some(EntryRef {
                        kind: kind.parse().ok()?,
                        path,
                        summary,
                    })
                })
                .collect(),
        })
    }
}

/// Breadth-first search that ignores edge direction. Returns the hops after `from`: node id,
/// relation and whether the edge points along the path.
fn shortest_path(
    edges: &[(String, String, String)],
    from: &str,
    to: &str,
) -> Vec<(String, String, bool)> {
    if from == to {
        return Vec::new();
    }
    let mut adjacent: HashMap<&str, Vec<(&str, &str, bool)>> = HashMap::new();
    for (source, target, relation) in edges {
        adjacent.entry(source.as_str()).or_default().push((
            target.as_str(),
            relation.as_str(),
            true,
        ));
        adjacent.entry(target.as_str()).or_default().push((
            source.as_str(),
            relation.as_str(),
            false,
        ));
    }
    let mut previous: HashMap<&str, (&str, &str, bool)> = HashMap::new();
    let mut queue = VecDeque::from([(from, 0usize)]);
    let mut visited = HashSet::from([from]);
    while let Some((current, length)) = queue.pop_front() {
        if current == to {
            break;
        }
        if length >= MAX_PATH_LENGTH {
            continue;
        }
        for &(next, relation, forward) in adjacent.get(current).into_iter().flatten() {
            if visited.insert(next) {
                previous.insert(next, (current, relation, forward));
                queue.push_back((next, length + 1));
            }
        }
    }
    if !previous.contains_key(to) {
        return Vec::new();
    }
    let mut hops = Vec::new();
    let mut current = to;
    while current != from {
        let Some(&(before, relation, forward)) = previous.get(current) else {
            return Vec::new();
        };
        hops.push((current.to_owned(), relation.to_owned(), forward));
        current = before;
    }
    hops.reverse();
    hops
}

/// Nodes that depend on `start`: its contents first (for files and classes), then whoever
/// reaches those nodes through dependency edges, up to `depth` steps. Ordered by distance.
fn dependents(
    edges: &[(String, String, String)],
    start: &str,
    depth: u32,
) -> Vec<(String, u32, String)> {
    let mut contents: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut users: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
    for (source, target, relation) in edges {
        if STRUCTURE_RELATIONS.contains(&relation.as_str()) {
            contents
                .entry(source.as_str())
                .or_default()
                .push(target.as_str());
        } else if DEPENDENCY_RELATIONS.contains(&relation.as_str()) {
            users
                .entry(target.as_str())
                .or_default()
                .push((source.as_str(), relation.as_str()));
        }
    }

    let mut changed = vec![start];
    let mut index = 0;
    while index < changed.len() && index < 1000 {
        for &child in contents.get(changed[index]).into_iter().flatten() {
            if !changed.contains(&child) {
                changed.push(child);
            }
        }
        index += 1;
    }

    let mut seen: HashSet<&str> = changed.iter().copied().collect();
    let mut frontier = changed;
    let mut found = Vec::new();
    for distance in 1..=depth {
        let mut next = Vec::new();
        for current in frontier {
            for &(user, relation) in users.get(current).into_iter().flatten() {
                if seen.insert(user) {
                    found.push((user.to_owned(), distance, relation.to_owned()));
                    next.push(user);
                }
            }
        }
        frontier = next;
    }
    found
}

#[cfg(test)]
mod tests;
