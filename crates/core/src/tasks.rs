//! Task lists: many tasks of a project, one description and one set of rules for all of them,
//! worked through by agents one after the other.

use std::fmt::{self, Write as _};
use std::str::FromStr;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// State of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Waiting to be taken.
    Open,
    /// Taken by an agent.
    InProgress,
    Done,
    /// Parked until the user answers the question in the note.
    NeedsInput,
    /// Could not be done; the note says why.
    Failed,
}

impl TaskStatus {
    pub const ALL: [TaskStatus; 5] = [
        TaskStatus::Open,
        TaskStatus::InProgress,
        TaskStatus::Done,
        TaskStatus::NeedsInput,
        TaskStatus::Failed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Open => "open",
            TaskStatus::InProgress => "in_progress",
            TaskStatus::Done => "done",
            TaskStatus::NeedsInput => "needs_input",
            TaskStatus::Failed => "failed",
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Returned when a string does not name a known [`TaskStatus`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown task status: {0}")]
pub struct UnknownStatus(pub String);

impl FromStr for TaskStatus {
    type Err = UnknownStatus;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        TaskStatus::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| UnknownStatus(s.to_owned()))
    }
}

/// A task to add to a list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NewTask {
    /// Short unique handle within the list, like a ticket id (`OCT-42`). Defaults to `T<n>`.
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
    pub title: String,
    /// What to do, in Markdown.
    #[serde(default)]
    pub body: String,
    /// Conditions that must hold when the task is done; each needs evidence when finishing.
    #[serde(default)]
    pub criteria: Vec<String>,
    /// Refs of tasks in the same list that must be done first.
    #[serde(default)]
    pub depends_on: Vec<String>,
}

/// A new task list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CreateTaskList {
    /// Project name: lowercase letters, digits, `.`, `_` and `-`. Over HTTP the project in the
    /// path is enough.
    #[serde(default)]
    pub project: String,
    /// Short name of the list, unique in the project, like `stage-4-tickets`.
    pub name: String,
    pub title: String,
    /// What the tasks are about and how to approach them, in Markdown. Every agent working on
    /// the list gets it once per session, again when it changes and when it resumes a task.
    #[serde(default)]
    pub description: String,
    /// What agents may and may not do without asking, in Markdown.
    #[serde(default)]
    pub rules: String,
    /// Keep agents working until the list is through (default true).
    #[serde(default)]
    pub autopilot: Option<bool>,
    pub tasks: Vec<NewTask>,
}

/// Number of tasks per state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskCounts {
    pub open: i64,
    pub in_progress: i64,
    pub done: i64,
    pub needs_input: i64,
    pub failed: i64,
}

impl TaskCounts {
    pub fn total(&self) -> i64 {
        self.open + self.in_progress + self.done + self.needs_input + self.failed
    }

    pub fn line(&self) -> String {
        let mut line = format!("{} of {} done", self.done, self.total());
        for (count, label) in [
            (self.in_progress, "in progress"),
            (self.needs_input, "waiting for the user"),
            (self.failed, "failed"),
        ] {
            if count > 0 {
                let _ = write!(line, ", {count} {label}");
            }
        }
        line
    }
}

/// A list without its tasks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TaskListSummary {
    pub project: String,
    pub name: String,
    pub title: String,
    /// `open` or `closed`.
    pub status: String,
    pub autopilot: bool,
    pub counts: TaskCounts,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
}

/// One task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Task {
    pub position: i32,
    #[serde(rename = "ref")]
    pub reference: String,
    pub title: String,
    pub body: String,
    pub criteria: Vec<String>,
    /// Refs of the tasks this one waits for.
    pub depends_on: Vec<String>,
    pub status: TaskStatus,
    /// The question (needs input), the reason (failed) or a remark (done).
    pub note: String,
    /// The user's answer to the last question.
    pub answer: String,
    /// What was done, in Markdown.
    pub result: String,
    /// Evidence for each criterion, in the same order.
    pub evidence: Vec<String>,
    pub claimed_by: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Time between taking and finishing, summed over every time the task was taken.
    pub worked_seconds: i64,
}

impl Task {
    /// `OCT-42 Fix the login` or `T3 Fix the login`.
    pub fn label(&self) -> String {
        format!("{} {}", self.reference, self.title)
    }

    /// Worked time in minutes, rounded to five, at least five.
    pub fn worked_minutes_rounded(&self) -> i64 {
        let minutes = (self.worked_seconds + 30) / 60;
        ((minutes + 2) / 5 * 5).max(5)
    }
}

/// One line of a list's log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TaskLogEntry {
    pub at: DateTime<Utc>,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub kind: String,
    pub text: String,
    pub author: String,
}

/// Changes to a list's texts; fields left out stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateTaskList {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub rules: Option<String>,
}

/// A list with its tasks and the latest log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TaskListDetail {
    pub summary: TaskListSummary,
    pub description: String,
    pub rules: String,
    pub tasks: Vec<Task>,
    pub log: Vec<TaskLogEntry>,
    pub report: Option<String>,
}

impl TaskListSummary {
    pub fn line(&self) -> String {
        let mut line = format!("- `{}` {}: {}", self.name, self.title, self.counts.line());
        if self.status == "closed" {
            line.push_str(" (closed)");
        } else if !self.autopilot {
            line.push_str(" (no autopilot)");
        }
        line
    }
}

impl TaskListDetail {
    pub fn to_markdown(&self) -> String {
        let summary = &self.summary;
        let mut out = format!(
            "# {}\n\nList `{}` of {}: {}{}.\n",
            summary.title,
            summary.name,
            summary.project,
            summary.counts.line(),
            if summary.autopilot {
                ""
            } else {
                ", no autopilot"
            }
        );
        if let Some(report) = &self.report {
            let _ = write!(out, "\nClosed. Report:\n\n{report}\n");
            return out;
        }
        if !self.description.trim().is_empty() {
            let _ = write!(out, "\n## About this list\n\n{}\n", self.description.trim());
        }
        if !self.rules.trim().is_empty() {
            let _ = write!(out, "\n## Rules\n\n{}\n", self.rules.trim());
        }
        out.push_str("\n## Tasks\n\n");
        for task in &self.tasks {
            let _ = write!(out, "- {} ({})", task.label(), task.status);
            if !task.depends_on.is_empty() {
                let _ = write!(out, ", after {}", task.depends_on.join(", "));
            }
            if !task.note.is_empty() {
                let _ = write!(out, ": {}", task.note);
            }
            out.push('\n');
        }
        if !self.log.is_empty() {
            out.push_str("\n## Latest log\n\n");
            for entry in self.log.iter().rev().take(10).rev() {
                let _ = writeln!(
                    out,
                    "- {} {}{}: {}",
                    entry.at.format("%Y-%m-%d %H:%M"),
                    entry.kind,
                    entry
                        .reference
                        .as_deref()
                        .map(|r| format!(" {r}"))
                        .unwrap_or_default(),
                    entry.text
                );
            }
        }
        out
    }
}

/// An open task that cannot be taken yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BlockedTask {
    #[serde(rename = "ref")]
    pub reference: String,
    pub title: String,
    pub waiting_for: Vec<String>,
}

/// What `next_task` hands out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NextTask {
    pub list: TaskListSummary,
    /// The task taken, or none when nothing can be taken.
    pub task: Option<Task>,
    /// True when the task was already taken by this session and is handed out again.
    pub resumed: bool,
    /// Description and rules, only when this session has not seen the current version.
    pub description: Option<String>,
    pub rules: Option<String>,
    /// Tasks waiting for the user, with their questions.
    pub waiting: Vec<Task>,
    pub blocked: Vec<BlockedTask>,
}

impl NextTask {
    pub fn to_markdown(&self) -> String {
        let list = &self.list;
        let mut out = String::new();
        let Some(task) = &self.task else {
            let _ = write!(
                out,
                "Nothing left to take in `{}` ({}).",
                list.name,
                list.counts.line()
            );
            if !self.waiting.is_empty() {
                out.push_str(
                    "\n\nWaiting for the user. Ask all of these at once, then pass each answer \
                     to `answer_task`:\n",
                );
                for task in &self.waiting {
                    let _ = write!(out, "\n- {}: {}", task.label(), task.note);
                }
            }
            if !self.blocked.is_empty() {
                out.push_str("\n\nBlocked:\n");
                for blocked in &self.blocked {
                    let _ = write!(
                        out,
                        "\n- {} {}: waits for {}",
                        blocked.reference,
                        blocked.title,
                        blocked.waiting_for.join(", ")
                    );
                }
            }
            if self.waiting.is_empty() && list.counts.in_progress == 0 {
                out.push_str(
                    "\n\nWhen everything is settled, `close_task_list` writes the report.",
                );
            }
            return out;
        };

        let _ = write!(
            out,
            "# {}\n\nList `{}` ({}). {}",
            task.label(),
            list.name,
            list.counts.line(),
            if self.resumed {
                "You had already taken this task; continue it."
            } else {
                "Taken for you."
            }
        );
        if let Some(description) = self.description.as_deref().filter(|d| !d.trim().is_empty()) {
            let _ = write!(out, "\n\n## About this list\n\n{}", description.trim());
        }
        if let Some(rules) = self.rules.as_deref().filter(|r| !r.trim().is_empty()) {
            let _ = write!(out, "\n\n## Rules\n\n{}", rules.trim());
        }
        if !task.body.trim().is_empty() {
            let _ = write!(out, "\n\n## Task\n\n{}", task.body.trim());
        }
        if !task.criteria.is_empty() {
            out.push_str("\n\n## Done when\n");
            for (index, criterion) in task.criteria.iter().enumerate() {
                let _ = write!(out, "\n{}. {criterion}", index + 1);
            }
        }
        if !task.answer.is_empty() {
            let _ = write!(
                out,
                "\n\n## Answer from the user\n\nYou asked: {}\nAnswer: {}",
                task.note, task.answer
            );
        }
        out.push_str(
            "\n\nWhen finished, call `finish_task`: `done` with the result and one piece of \
             evidence per criterion, `needs_input` with the question (then go on with the next \
             task), or `failed` with the reason. Then call `next_task` without asking the user.",
        );
        out
    }
}

/// How a task ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FinishTask {
    /// `done`, `needs_input` or `failed`.
    pub status: TaskStatus,
    /// The question for the user (needs_input), the reason (failed) or a remark (done).
    #[serde(default)]
    pub note: String,
    /// What was done, in Markdown: changes, commits, results.
    #[serde(default)]
    pub result: String,
    /// One piece of evidence per criterion, in order: a test run, a commit, an output.
    #[serde(default)]
    pub evidence: Vec<String>,
}

/// Whether a session may stop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StopCheck {
    /// Why the session should go on; none if it may stop.
    pub reason: Option<String>,
    /// Changes whenever a task of the session's lists moves on; lets the hook notice an agent
    /// that stops again without doing anything.
    pub progress: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(seconds: i64) -> Task {
        Task {
            position: 1,
            reference: "T1".into(),
            title: "Fix it".into(),
            body: String::new(),
            criteria: vec![],
            depends_on: vec![],
            status: TaskStatus::Done,
            note: String::new(),
            answer: String::new(),
            result: String::new(),
            evidence: vec![],
            claimed_by: None,
            started_at: None,
            finished_at: None,
            worked_seconds: seconds,
        }
    }

    #[test]
    fn worked_time_is_rounded_to_five_minutes() {
        assert_eq!(task(0).worked_minutes_rounded(), 5);
        assert_eq!(task(7 * 60).worked_minutes_rounded(), 5);
        assert_eq!(task(8 * 60).worked_minutes_rounded(), 10);
        assert_eq!(task(42 * 60).worked_minutes_rounded(), 40);
        assert_eq!(task(43 * 60).worked_minutes_rounded(), 45);
    }

    #[test]
    fn status_round_trips() {
        for status in TaskStatus::ALL {
            assert_eq!(status.as_str().parse::<TaskStatus>(), Ok(status));
        }
        assert_eq!(
            serde_json::to_string(&TaskStatus::NeedsInput).unwrap(),
            "\"needs_input\""
        );
    }

    #[test]
    fn counts_line_names_only_what_is_there() {
        let counts = TaskCounts {
            open: 3,
            done: 2,
            needs_input: 1,
            ..TaskCounts::default()
        };
        assert_eq!(counts.line(), "2 of 6 done, 1 waiting for the user");
    }
}
