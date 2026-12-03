//! Types for code graphs: upload status, nodes and the answers of graph queries.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Kind;

/// Maximum depth of an impact query.
pub const MAX_IMPACT_DEPTH: u32 = 4;

/// State of the code graph of a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GraphStatus {
    pub project: String,
    /// Commit the graph was built from.
    pub commit: String,
    pub node_count: i32,
    pub edge_count: i32,
    /// `queued` (waits for the index window), `indexing`, `ready` or `failed`.
    pub status: String,
    pub error: Option<String>,
    pub uploaded_by: String,
    pub uploaded_at: DateTime<Utc>,
    pub indexed_at: Option<DateTime<Utc>>,
    /// Nodes that still wait for their embedding.
    pub pending: i64,
}

impl GraphStatus {
    pub fn summary_line(&self) -> String {
        let mut line = format!(
            "Code graph of `{}`: commit {}, {} nodes, {} edges, {}",
            self.project,
            short_commit(&self.commit),
            self.node_count,
            self.edge_count,
            self.status
        );
        match self.status.as_str() {
            "indexing" => {
                let _ = write!(line, " ({} nodes left)", self.pending);
            }
            "queued" => {
                let _ = write!(
                    line,
                    " ({} nodes wait for the night window; identifiers are searchable now, \
                     `agent-memory graph index` embeds them at once)",
                    self.pending
                );
            }
            _ => {}
        }
        if let Some(error) = &self.error {
            let _ = write!(line, ": {error}");
        }
        line.push('.');
        line
    }
}

pub fn short_commit(commit: &str) -> &str {
    commit.get(..8).unwrap_or(commit)
}

/// One node of a code graph: a file, class, function or other symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CodeNode {
    pub id: String,
    /// Label with its container, like `Alert.dismiss()`.
    pub qualified: String,
    /// `file`, `class`, `function`, `symbol` or `concept`.
    pub kind: String,
    pub source_file: Option<String>,
    pub source_location: Option<String>,
}

impl CodeNode {
    /// Where the node lives, like `src/alert.ts:L45`.
    pub fn location(&self) -> String {
        match (&self.source_file, &self.source_location) {
            (Some(file), Some(line)) if self.kind != "file" => format!("{file}:{line}"),
            (Some(file), _) => file.clone(),
            (None, _) => "(no file)".to_owned(),
        }
    }

    fn line(&self) -> String {
        format!(
            "`{}` ({}) {} · id `{}`",
            self.qualified,
            self.kind,
            self.location(),
            self.id
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CodeHit {
    pub node: CodeNode,
    pub score: f64,
}

pub fn hits_to_markdown(hits: &[CodeHit]) -> String {
    if hits.is_empty() {
        return "No matching code.\n".to_owned();
    }
    hits.iter()
        .map(|hit| format!("- {}\n", hit.node.line()))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Edges that start at the node: what it contains, calls, imports.
    Outgoing,
    /// Edges that end at the node: what contains, calls or imports it.
    Incoming,
    #[default]
    Both,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Neighbor {
    pub relation: String,
    /// True if the edge goes from the node to the neighbor.
    pub outgoing: bool,
    pub node: CodeNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Neighbors {
    pub node: CodeNode,
    pub neighbors: Vec<Neighbor>,
    /// Neighbors left out because of the limit.
    pub omitted: usize,
}

impl Neighbors {
    pub fn to_markdown(&self) -> String {
        let mut out = format!("Neighbors of {}\n\n", self.node.line());
        if self.neighbors.is_empty() {
            out.push_str("No neighbors.\n");
        }
        for neighbor in &self.neighbors {
            let arrow = if neighbor.outgoing {
                format!("→ {}", neighbor.relation)
            } else {
                format!("← {}", neighbor.relation)
            };
            let _ = writeln!(out, "- {arrow}: {}", neighbor.node.line());
        }
        if self.omitted > 0 {
            let _ = writeln!(out, "\n{} more not shown.", self.omitted);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PathStep {
    pub relation: String,
    /// True if the edge points along the path, from the previous node to this one.
    pub forward: bool,
    pub node: CodeNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CodePath {
    pub from: CodeNode,
    pub to: CodeNode,
    /// Empty when the two nodes are not connected.
    pub steps: Vec<PathStep>,
    /// The longest path searched for; longer connections are not found.
    #[serde(default)]
    pub max_steps: usize,
}

impl CodePath {
    pub fn to_markdown(&self) -> String {
        if self.steps.is_empty() && self.from != self.to {
            return format!(
                "No connection between `{}` and `{}` within {} steps.\n",
                self.from.qualified, self.to.qualified, self.max_steps
            );
        }
        let mut out = format!("1. {}\n", self.from.line());
        for (index, step) in self.steps.iter().enumerate() {
            let arrow = if step.forward { "→" } else { "←" };
            let _ = writeln!(
                out,
                "{}. {arrow} {}: {}",
                index + 2,
                step.relation,
                step.node.line()
            );
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImpactItem {
    /// Number of edges between the changed node and this one.
    pub distance: u32,
    /// Relation of the edge that reached this node.
    pub relation: String,
    pub node: CodeNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Impact {
    pub node: CodeNode,
    pub depth: u32,
    pub dependents: Vec<ImpactItem>,
    pub omitted: usize,
}

impl Impact {
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "What depends on {} (up to {} steps)\n\n",
            self.node.line(),
            self.depth
        );
        if self.dependents.is_empty() {
            out.push_str("Nothing depends on it.\n");
            return out;
        }
        let mut files: Vec<&str> = self
            .dependents
            .iter()
            .filter_map(|item| item.node.source_file.as_deref())
            .collect();
        files.sort_unstable();
        files.dedup();
        for item in &self.dependents {
            let _ = writeln!(
                out,
                "- {} step(s), via {}: {}",
                item.distance,
                item.relation,
                item.node.line()
            );
        }
        if self.omitted > 0 {
            let _ = writeln!(out, "\n{} more not shown.", self.omitted);
        }
        let _ = writeln!(
            out,
            "\nAffected files ({}): {}",
            files.len(),
            files.join(", ")
        );
        out
    }
}

/// An entry that points at code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EntryRef {
    pub path: String,
    pub kind: Kind,
    pub summary: String,
}

/// Everything known about one file: its symbols, who imports it and entries about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileContext {
    pub file: String,
    pub nodes: Vec<CodeNode>,
    pub omitted: usize,
    /// Other files with edges into this file.
    pub used_by: Vec<String>,
    /// Current entries whose code references name this file or one of its nodes.
    pub entries: Vec<EntryRef>,
}

impl FileContext {
    pub fn to_markdown(&self) -> String {
        let mut out = format!("# {}\n", self.file);
        if !self.entries.is_empty() {
            out.push_str("\n## Entries about this file\n\n");
            for entry in &self.entries {
                let _ = writeln!(
                    out,
                    "- {} ({}, `{}`)",
                    entry.summary, entry.kind, entry.path
                );
            }
        }
        out.push_str("\n## Symbols\n\n");
        if self.nodes.is_empty() {
            out.push_str("None in the graph.\n");
        }
        for node in &self.nodes {
            let _ = writeln!(out, "- {}", node.line());
        }
        if self.omitted > 0 {
            let _ = writeln!(out, "\n{} more not shown.", self.omitted);
        }
        if !self.used_by.is_empty() {
            let _ = writeln!(
                out,
                "\n## Used by {} file(s)\n\n{}",
                self.used_by.len(),
                self.used_by
                    .iter()
                    .map(|f| format!("- {f}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        out
    }
}

/// Parameters of a code search.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CodeSearchRequest {
    /// Project whose code graph to search.
    pub project: String,
    /// What to look for, in natural language or identifiers.
    pub query: String,
    /// Maximum number of hits, 1 to 50 (default 10).
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NodeRequest {
    pub project: String,
    /// Node id, symbol name (like `Alert.dismiss()` or `AlertComponent`) or file path.
    pub node: String,
    #[serde(default)]
    pub direction: Direction,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PathRequest {
    pub project: String,
    /// Start: node id, symbol name or file path.
    pub from: String,
    /// End: node id, symbol name or file path.
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImpactRequest {
    pub project: String,
    /// Node id, symbol name or file path.
    pub node: String,
    /// How many steps to follow, 1 to 4 (default 2).
    #[serde(default)]
    pub depth: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FileRequest {
    pub project: String,
    /// File path relative to the repository root, like `src/app/app.ts`.
    pub path: String,
}

/// Default and largest number of nodes in a graph map.
pub const DEFAULT_MAP_NODES: u32 = 5000;
pub const MAX_MAP_NODES: u32 = 20000;

/// Which part of a code graph to draw.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GraphMapRequest {
    /// Only nodes of these kinds (`file`, `class`, `function`, `symbol`, `concept`); all if empty.
    #[serde(default)]
    pub kinds: Vec<String>,
    /// Only nodes whose file starts with this path.
    #[serde(default)]
    pub prefix: Option<String>,
    /// Largest number of nodes; the best connected ones are kept.
    #[serde(default)]
    pub limit: Option<u32>,
}

/// A node of a graph map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MapNode {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub file: Option<String>,
    /// Connections to other nodes of the whole graph.
    pub degree: u32,
}

/// An edge of a graph map; both ends are nodes of the map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MapEdge {
    pub source: String,
    pub target: String,
    pub relation: String,
}

/// Nodes and edges of a code graph, ready to be drawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GraphMap {
    pub project: String,
    pub commit: String,
    /// Nodes that matched the filter before the limit.
    pub matching: u32,
    /// True when the limit left nodes out.
    pub truncated: bool,
    pub nodes: Vec<MapNode>,
    pub edges: Vec<MapEdge>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kind: &str, file: Option<&str>, line: Option<&str>) -> CodeNode {
        CodeNode {
            id: "x".into(),
            qualified: "X".into(),
            kind: kind.into(),
            source_file: file.map(Into::into),
            source_location: line.map(Into::into),
        }
    }

    #[test]
    fn location_shows_line_except_for_files() {
        assert_eq!(
            node("function", Some("a.ts"), Some("L4")).location(),
            "a.ts:L4"
        );
        assert_eq!(node("file", Some("a.ts"), Some("L1")).location(), "a.ts");
        assert_eq!(node("concept", None, None).location(), "(no file)");
    }

    #[test]
    fn unconnected_path_says_so() {
        let path = CodePath {
            from: node("file", Some("a.ts"), None),
            to: CodeNode {
                id: "y".into(),
                ..node("file", Some("b.ts"), None)
            },
            steps: vec![],
            max_steps: 12,
        };
        assert!(path.to_markdown().starts_with("No connection"));
        assert!(path.to_markdown().contains("within 12 steps"));
    }

    #[test]
    fn impact_lists_affected_files_once() {
        let impact = Impact {
            node: node("function", Some("a.ts"), Some("L1")),
            depth: 2,
            dependents: vec![
                ImpactItem {
                    distance: 1,
                    relation: "calls".into(),
                    node: node("function", Some("b.ts"), Some("L2")),
                },
                ImpactItem {
                    distance: 2,
                    relation: "calls".into(),
                    node: node("function", Some("b.ts"), Some("L9")),
                },
            ],
            omitted: 0,
        };
        assert!(impact.to_markdown().contains("Affected files (1): b.ts"));
    }
}
