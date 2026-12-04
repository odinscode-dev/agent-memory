//! Types shared by the agent-memory server and CLI.

pub mod code;
pub mod condense;
pub mod skills;
pub mod tasks;

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What an entry represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Something that was decided, ideally with the reason.
    Decision,
    /// Something that is true about the project or its environment.
    Fact,
    /// Something agents must or must not do.
    Rule,
    /// Anything worth keeping that fits nowhere else.
    Note,
    /// Instructions for a repeatable task.
    Skill,
    /// A condensed record of an agent session.
    Session,
    /// The working state of a project: where the work stands right now.
    State,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Decision,
        Kind::Fact,
        Kind::Rule,
        Kind::Note,
        Kind::Skill,
        Kind::Session,
        Kind::State,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Decision => "decision",
            Kind::Fact => "fact",
            Kind::Rule => "rule",
            Kind::Note => "note",
            Kind::Skill => "skill",
            Kind::Session => "session",
            Kind::State => "state",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Returned when a string does not name a known [`Kind`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown entry kind: {0}")]
pub struct UnknownKind(pub String);

impl FromStr for Kind {
    type Err = UnknownKind;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Kind::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| UnknownKind(s.to_owned()))
    }
}

/// Relation between two entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    /// The source entry replaces the target; the target is no longer current.
    Supersedes,
    /// The source entry adds to the target, which stays current.
    Extends,
    /// The source entry was drawn from the target, like a decision from a session record.
    DerivedFrom,
    /// The entries are about related things.
    RelatesTo,
}

impl RelationKind {
    pub const ALL: [RelationKind; 4] = [
        RelationKind::Supersedes,
        RelationKind::Extends,
        RelationKind::DerivedFrom,
        RelationKind::RelatesTo,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            RelationKind::Supersedes => "supersedes",
            RelationKind::Extends => "extends",
            RelationKind::DerivedFrom => "derived_from",
            RelationKind::RelatesTo => "relates_to",
        }
    }

    /// How the relation reads from the target's side.
    pub fn incoming_label(self) -> &'static str {
        match self {
            RelationKind::Supersedes => "superseded by",
            RelationKind::Extends => "extended by",
            RelationKind::DerivedFrom => "source of",
            RelationKind::RelatesTo => "related to",
        }
    }
}

impl fmt::Display for RelationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Returned when a string does not name a known [`RelationKind`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown relation kind: {0}")]
pub struct UnknownRelation(pub String);

impl FromStr for RelationKind {
    type Err = UnknownRelation;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        RelationKind::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| UnknownRelation(s.to_owned()))
    }
}

/// A relation to set from the entry being saved to another entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RelationRequest {
    pub kind: RelationKind,
    /// Path of the other entry, which must exist.
    pub path: String,
}

/// A relation of a stored entry, seen from that entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Relation {
    pub kind: RelationKind,
    /// True if the entry points at the other one, false if the other one points at it.
    pub outgoing: bool,
    pub path: String,
    pub summary: String,
}

/// Why a path was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("path must have at least two segments, like `project/name`")]
    TooShort,
    #[error(
        "invalid path segment `{0}`: use lowercase letters, digits, `.`, `_` and `-`, \
         starting with a letter or digit"
    )]
    InvalidSegment(String),
    #[error("a path segment has {0} characters; at most {MAX_SEGMENT_CHARS} are allowed")]
    TooLong(usize),
}

/// Longest project name or path segment.
pub const MAX_SEGMENT_CHARS: usize = 100;

/// Checks a single path segment, which is also the format of a project name.
pub fn validate_segment(segment: &str) -> Result<(), PathError> {
    let length = segment.chars().count();
    if length > MAX_SEGMENT_CHARS {
        return Err(PathError::TooLong(length));
    }
    let mut chars = segment.chars();
    let valid = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c));
    if valid {
        Ok(())
    } else {
        Err(PathError::InvalidSegment(segment.to_owned()))
    }
}

/// Validates an entry path and returns its project, which is the first segment.
pub fn project_of(path: &str) -> Result<&str, PathError> {
    let mut segments = path.split('/');
    let project = segments.next().unwrap_or_default();
    validate_segment(project)?;
    let mut rest = 0;
    for segment in segments {
        validate_segment(segment)?;
        rest += 1;
    }
    if rest == 0 {
        return Err(PathError::TooShort);
    }
    Ok(project)
}

/// Path of the working state entry of a project.
pub fn state_path(project: &str) -> String {
    format!("{project}/state")
}

/// Request to create or replace an entry.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RememberRequest {
    /// Path of the entry, like `my-project/decisions/storage-engine`. The first segment is the project.
    pub path: String,
    pub kind: Kind,
    /// One line that says what the entry is about.
    pub summary: String,
    /// Optional paragraph with the essentials.
    #[serde(default)]
    pub overview: Option<String>,
    /// Full text in Markdown.
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// The entry is ignored after this point in time.
    #[serde(default)]
    pub valid_until: Option<DateTime<Utc>>,
    /// Free-form metadata such as source links.
    #[serde(default)]
    pub extra: Option<serde_json::Value>,
    /// Files (relative to the repository root) or code graph node ids the entry is about.
    #[serde(default)]
    pub code_refs: Vec<String>,
    /// Relations to other entries. They are added to the existing ones; `supersedes` takes the
    /// other entry out of search and context.
    #[serde(default)]
    pub relations: Vec<RelationRequest>,
}

/// A stored entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Entry {
    pub id: Uuid,
    pub project: String,
    pub path: String,
    pub kind: Kind,
    pub summary: String,
    pub overview: Option<String>,
    pub body: String,
    pub tags: Vec<String>,
    pub valid_until: Option<DateTime<Utc>>,
    pub extra: serde_json::Value,
    pub code_refs: Vec<String>,
    pub author: String,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Relations in both directions.
    #[serde(default)]
    pub relations: Vec<Relation>,
}

impl Entry {
    /// Renders the entry as Markdown for agents and terminals.
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "# {}\n\n`{}` · {} · version {} · updated {} by {}",
            self.summary,
            self.path,
            self.kind,
            self.version,
            self.updated_at.format("%Y-%m-%d %H:%M UTC"),
            self.author
        );
        if !self.tags.is_empty() {
            out.push_str(&format!(" · tags: {}", self.tags.join(", ")));
        }
        if !self.code_refs.is_empty() {
            out.push_str(&format!(" · code: {}", self.code_refs.join(", ")));
        }
        if let Some(until) = self.valid_until {
            out.push_str(&format!(
                " · valid until {}",
                until.format("%Y-%m-%d %H:%M UTC")
            ));
        }
        out.push('\n');
        if let Some(overview) = self.overview.as_deref().filter(|o| !o.trim().is_empty()) {
            out.push_str(&format!("\n{}\n", overview.trim()));
        }
        if !self.body.trim().is_empty() {
            out.push_str(&format!("\n{}\n", self.body.trim()));
        }
        if !self.relations.is_empty() {
            out.push_str("\n**Relations**\n\n");
            for relation in &self.relations {
                let label = if relation.outgoing {
                    relation.kind.as_str().replace('_', " ")
                } else {
                    relation.kind.incoming_label().to_owned()
                };
                out.push_str(&format!(
                    "- {label} `{}`: {}\n",
                    relation.path, relation.summary
                ));
            }
        }
        out
    }
}

/// Parameters of a search.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct SearchRequest {
    /// What to look for, in natural language or keywords.
    pub query: String,
    /// Restrict the search to one project.
    #[serde(default)]
    pub project: Option<String>,
    /// Restrict the search to one kind of entry.
    #[serde(default)]
    pub kind: Option<Kind>,
    /// Maximum number of hits, 1 to 50 (default 10).
    #[serde(default)]
    pub limit: Option<u32>,
}

/// One search hit: enough to decide whether to read the entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchHit {
    pub path: String,
    pub kind: Kind,
    pub summary: String,
    pub updated_at: DateTime<Utc>,
    pub score: f64,
}

/// New working state of a project.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StateRequest {
    /// Markdown: current goal, done, next steps, open questions, files in progress.
    pub text: String,
}

/// Start or end of an agent session, as reported by a hook.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvent {
    pub session_id: String,
    pub project: String,
    /// The agent that runs the session, like `claude`.
    pub agent: String,
    pub event: SessionEventKind,
    #[serde(default)]
    pub transcript_path: Option<String>,
    /// Size of the transcript in bytes when the event happened.
    #[serde(default)]
    pub transcript_bytes: Option<i64>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEventKind {
    Start,
    End,
}

/// An agent session that has parts not condensed yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingSession {
    pub id: String,
    pub project: String,
    pub agent: String,
    pub transcript_path: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub condensed_at: Option<DateTime<Utc>>,
    /// Bytes of the transcript that were condensed before.
    pub condensed_bytes: i64,
}

/// What was removed with a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedProject {
    pub project: String,
    pub entries: i64,
    pub task_lists: i64,
    pub sessions: i64,
    pub skills: i64,
    pub graph: bool,
}

/// A condensing run that reserves a session, or gives it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimRequest {
    /// Id of the run, the same for every session it condenses.
    pub run: String,
}

/// Marks a session as condensed up to a point in its transcript.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CondensedRequest {
    /// Bytes of the transcript that are condensed now.
    pub bytes: i64,
    /// Size of the whole transcript as the condensing client sees it; more than `bytes` keeps
    /// the session open.
    #[serde(default)]
    pub transcript_bytes: Option<i64>,
}

/// One line about a current entry, for listings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EntrySummary {
    pub path: String,
    pub kind: Kind,
    pub summary: String,
    pub updated_at: DateTime<Utc>,
}

/// Body of every error response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_round_trips_through_str() {
        for kind in Kind::ALL {
            assert_eq!(kind.as_str().parse::<Kind>(), Ok(kind));
        }
    }

    #[test]
    fn relation_kind_round_trips_through_str() {
        for kind in RelationKind::ALL {
            assert_eq!(kind.as_str().parse::<RelationKind>(), Ok(kind));
        }
        assert!("replaces".parse::<RelationKind>().is_err());
    }

    #[test]
    fn kind_rejects_unknown_names() {
        assert_eq!("memo".parse::<Kind>(), Err(UnknownKind("memo".into())));
    }

    #[test]
    fn kind_serializes_as_snake_case() {
        assert_eq!(
            serde_json::to_string(&Kind::Decision).unwrap(),
            "\"decision\""
        );
        assert_eq!(
            serde_json::to_string(&RelationKind::DerivedFrom).unwrap(),
            "\"derived_from\""
        );
    }

    #[test]
    fn project_is_first_segment() {
        assert_eq!(project_of("my-app/decisions/db"), Ok("my-app"));
        assert_eq!(project_of("my-app/state"), Ok("my-app"));
    }

    #[test]
    fn path_needs_two_segments() {
        assert_eq!(project_of("my-app"), Err(PathError::TooShort));
    }

    #[test]
    fn path_rejects_invalid_segments() {
        for path in [
            "My-App/x", "app//x", "app/x/", "app/-x", "app/x y", "/app/x",
        ] {
            assert!(project_of(path).is_err(), "{path} should be rejected");
        }
    }

    #[test]
    fn markdown_contains_summary_path_and_body() {
        let now = Utc::now();
        let entry = Entry {
            id: Uuid::now_v7(),
            project: "app".into(),
            path: "app/decisions/db".into(),
            kind: Kind::Decision,
            summary: "Use Postgres".into(),
            overview: None,
            body: "Because of pgvector.".into(),
            tags: vec!["storage".into()],
            valid_until: None,
            extra: serde_json::json!({}),
            code_refs: vec![],
            author: "claude".into(),
            version: 2,
            created_at: now,
            updated_at: now,
            relations: vec![Relation {
                kind: RelationKind::Supersedes,
                outgoing: false,
                path: "app/decisions/db-v2".into(),
                summary: "Use Postgres 18".into(),
            }],
        };
        let text = entry.to_markdown();
        assert!(text.starts_with("# Use Postgres"));
        assert!(text.contains("`app/decisions/db` · decision · version 2"));
        assert!(text.contains("tags: storage"));
        assert!(text.contains("Because of pgvector.\n"));
        assert!(text.ends_with("- superseded by `app/decisions/db-v2`: Use Postgres 18\n"));
    }
}

/// A project as the overview lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectSummary {
    pub name: String,
    /// Current decisions, rules, facts and notes.
    pub entries: i64,
    pub open_task_lists: i64,
    /// Latest change to an entry, a task list, a session or a skill of the project.
    pub last_activity: Option<DateTime<Utc>>,
}

/// What the start page shows: every project with its state, and what waits for the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overview {
    pub projects: Vec<ProjectOverview>,
    /// Questions agents parked on tasks of open lists, oldest first.
    pub waiting: Vec<WaitingQuestion>,
    /// Tasks of open lists that failed; `question` holds the reason. Newest first.
    #[serde(default)]
    pub failed: Vec<WaitingQuestion>,
    /// Tasks agents hold right now.
    #[serde(default)]
    pub active: Vec<ActiveTask>,
    /// Code graph nodes that still wait for their embedding, per project.
    #[serde(default)]
    pub embedding: Vec<EmbeddingBacklog>,
    /// What happened today (Europe/Berlin).
    #[serde(default)]
    pub today: Today,
    /// The latest condense requests, newest first.
    #[serde(default)]
    pub condense: Vec<condense::CondenseRequest>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveTask {
    pub project: String,
    pub list: String,
    pub list_title: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub title: String,
    /// Client that took the task.
    pub client: Option<String>,
    /// Session that holds it.
    pub session: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    /// Until when the task is reserved for the session.
    pub lease_until: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingBacklog {
    pub project: String,
    pub pending: i64,
    /// State of the project's code graph: `queued`, `indexing`, `ready` or `failed`.
    #[serde(default)]
    pub status: String,
    /// When background embedding starts each day, like `00:00`; none if it may run at any time.
    #[serde(default)]
    pub window_start: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Today {
    pub tasks_done: i64,
    /// Worked time of the tasks finished today.
    pub worked_seconds: i64,
    /// Entries created today, without sessions and working states.
    pub new_entries: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectOverview {
    #[serde(flatten)]
    pub summary: ProjectSummary,
    /// One line of the working state and when it was written.
    pub state: Option<StateLine>,
    pub task_lists: Vec<tasks::TaskListSummary>,
    /// Sessions with parts that are not condensed yet.
    pub uncondensed_sessions: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateLine {
    pub line: String,
    pub updated_at: DateTime<Utc>,
    pub author: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitingQuestion {
    pub project: String,
    pub list: String,
    pub list_title: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub title: String,
    pub question: String,
    pub since: DateTime<Utc>,
}

/// Everything the page of one project shows, in one answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cockpit {
    pub project: String,
    /// The current working state as written by the agent.
    pub state: Option<Entry>,
    /// Questions parked on tasks of the project's open lists, oldest first.
    pub waiting: Vec<WaitingQuestion>,
    /// Failed tasks of the project's open lists, newest first.
    pub failed: Vec<WaitingQuestion>,
    /// Tasks agents hold right now.
    pub active: Vec<ActiveTask>,
    pub entries: EntryCounts,
    pub tasks: TaskTotals,
    /// Open task lists with their worked time and the task that comes next.
    pub task_lists: Vec<ListProgress>,
    pub skills: SkillCounts,
    pub sessions: SessionCounts,
    pub graph: Option<code::GraphStatus>,
    /// Entries changed last, newest first, working states included.
    pub recent: Vec<EntryListing>,
    /// The latest condense requests for the project or for every project, newest first.
    #[serde(default)]
    pub condense: Vec<condense::CondenseRequest>,
}

/// Current entries of a project by kind.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EntryCounts {
    pub total: i64,
    /// Count per kind, like `decision` or `rule`; sessions and working states are left out.
    pub by_kind: std::collections::BTreeMap<String, i64>,
    /// Current entries whose validity ends within the next seven days.
    pub expiring: i64,
}

/// Tasks of the open lists of a project, and how many lists are open and closed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskTotals {
    pub done: i64,
    pub total: i64,
    pub open_lists: i64,
    pub closed_lists: i64,
}

/// An open task list with what the page needs beyond its counts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListProgress {
    #[serde(flatten)]
    pub list: tasks::TaskListSummary,
    /// Worked time of its finished tasks.
    pub worked_seconds: i64,
    /// The open task handed out next, if any.
    pub next: Option<NextTask>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NextTask {
    #[serde(rename = "ref")]
    pub reference: String,
    pub title: String,
}

/// Skills an agent of the project gets.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillCounts {
    pub project: i64,
    pub global: i64,
    /// The skill changed last.
    pub latest: Option<SkillChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillChange {
    pub name: String,
    pub version: i32,
    pub updated_at: DateTime<Utc>,
}

/// Agent sessions of a project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionCounts {
    pub total: i64,
    /// Started within the last twelve hours and not ended.
    pub running: i64,
    pub uncondensed: i64,
}

/// Which entries a listing shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryFilter {
    /// Valid and not superseded.
    #[default]
    Current,
    /// Expired by `valid_until`.
    Expired,
    /// Superseded by another entry.
    Superseded,
    All,
}

/// One entry in a listing, with what decides whether it is still in use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntryListing {
    pub path: String,
    pub kind: Kind,
    pub summary: String,
    pub tags: Vec<String>,
    pub author: String,
    pub version: i32,
    pub updated_at: DateTime<Utc>,
    pub valid_until: Option<DateTime<Utc>>,
    pub expired: bool,
    /// Paths of the entries that supersede this one.
    pub superseded_by: Vec<String>,
}

/// One version of an entry; the current one is included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntryVersion {
    pub version: i32,
    pub kind: Kind,
    pub summary: String,
    pub overview: Option<String>,
    pub body: String,
    pub tags: Vec<String>,
    pub valid_until: Option<DateTime<Utc>>,
    pub author: String,
    pub changed_at: DateTime<Utc>,
}

/// A relation to add or remove between two existing entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RelationChange {
    /// Path of the entry the relation starts at.
    pub from: String,
    pub kind: RelationKind,
    /// Path of the entry the relation points at.
    pub to: String,
}

/// A session as the hooks reported it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub agent: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub end_reason: Option<String>,
    pub condensed_at: Option<DateTime<Utc>>,
    pub condensed_bytes: i64,
    /// Set aside without condensing, such as a session whose transcript is on another machine.
    #[serde(default)]
    pub discarded_at: Option<DateTime<Utc>>,
    /// Has parts that are not condensed yet and was not set aside.
    pub needs_condensing: bool,
}

/// A client with a token, without the token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub name: String,
    pub tenant: String,
    pub role: Role,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    /// Browser sessions that have not expired.
    pub web_sessions: i64,
}

/// What a client may do besides working with the data of its own tenant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Also manages tenants and clients and sees operational views; never other tenants' data.
    Admin,
    /// Works with the data of its own tenant only.
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Member => "member",
        }
    }
}

impl std::str::FromStr for Role {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "admin" => Ok(Role::Admin),
            "member" => Ok(Role::Member),
            other => Err(format!("unknown role `{other}`: want `admin` or `member`")),
        }
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a query meets the entries of a project, before the cut-off is applied.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchProbe {
    /// Cosine distance up to which the meaning arm of the search takes an entry.
    pub max_distance: f64,
    pub hits: Vec<ProbeHit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeHit {
    pub path: String,
    pub kind: Kind,
    pub summary: String,
    /// Smallest cosine distance between the query and a piece of the entry.
    pub distance: f64,
    /// The full-text arm finds the entry by its words.
    pub words: bool,
}
