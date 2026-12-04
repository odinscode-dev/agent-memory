//! Condensing on request: the web interface asks for it, the local CLI does it with the user's
//! own model subscription and reports back.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A request that waits longer than this without being started expires.
pub const REQUEST_TTL_MINUTES: i64 = 10;

/// A running request without a sign of life for this long is given up as failed.
pub const SILENCE_LIMIT_MINUTES: i64 = 30;

/// How often a running client reports that it is still at work.
pub const ALIVE_EVERY_SECONDS: u64 = 300;

/// State of a condense request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CondenseStatus {
    /// Waiting for the local CLI to pick it up.
    Waiting,
    Running,
    Done,
    Failed,
    /// Nobody started it in time.
    Expired,
}

impl CondenseStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CondenseStatus::Waiting => "waiting",
            CondenseStatus::Running => "running",
            CondenseStatus::Done => "done",
            CondenseStatus::Failed => "failed",
            CondenseStatus::Expired => "expired",
        }
    }
}

impl std::str::FromStr for CondenseStatus {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "waiting" => Ok(CondenseStatus::Waiting),
            "running" => Ok(CondenseStatus::Running),
            "done" => Ok(CondenseStatus::Done),
            "failed" => Ok(CondenseStatus::Failed),
            "expired" => Ok(CondenseStatus::Expired),
            other => Err(format!("unknown condense status `{other}`")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CondenseRequest {
    pub id: Uuid,
    /// The project to condense; none means every project with sessions to condense.
    pub project: Option<String>,
    /// The one session to condense; none means every session of the project with new parts.
    #[serde(default)]
    pub session: Option<String>,
    pub status: CondenseStatus,
    pub requested_by: String,
    pub requested_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The client that runs or ran it.
    pub runner: Option<String>,
    /// Sessions condensed so far.
    pub sessions: i32,
    /// Entries saved so far.
    pub entries: i32,
    pub error: Option<String>,
    /// What a finished run wants the user to know, such as sessions it skipped.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NewCondenseRequest {
    #[serde(default)]
    pub project: Option<String>,
    /// Condense only this session; its project is taken from the session.
    #[serde(default)]
    pub session: Option<String>,
}

/// What the local CLI reports about a request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CondenseReport {
    /// It picked the request up; only a waiting request can be started.
    Running,
    /// It is still at work on a request it started.
    Alive,
    Done {
        sessions: i32,
        entries: i32,
        /// Sessions skipped or failed, one per line.
        #[serde(default)]
        note: Option<String>,
    },
    Failed {
        error: String,
        #[serde(default)]
        sessions: i32,
        #[serde(default)]
        entries: i32,
    },
}
