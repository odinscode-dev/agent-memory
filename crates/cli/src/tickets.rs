//! Tickets in YouTrack without a language model: create, start and finish them with one call each,
//! and book the worked time measured from the session transcripts.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use chrono::{DateTime, TimeDelta, Utc};
use reqwest::{Method, RequestBuilder};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::worktime;

const TIMEOUT: Duration = Duration::from_secs(30);
/// Work item type used when none is given.
pub const DEFAULT_WORK_TYPE: &str = "Entwicklung";

/// The `[tickets]` section of the config file.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct TicketConfig {
    /// Base URL of YouTrack, like `https://youtrack.example.com`.
    pub url: Option<String>,
    /// Permanent YouTrack token.
    pub token: Option<String>,
    /// YouTrack project short name per agent-memory project, like `agent-memory = "MEM"`.
    #[serde(default)]
    pub projects: BTreeMap<String, String>,
}

/// When work on a ticket started, kept until the ticket is done.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartMarker {
    pub ticket: String,
    pub started_at: DateTime<Utc>,
    /// Working directory the transcripts belong to.
    pub dir: PathBuf,
    /// Agent session that started the work; its transcript counts wherever it lives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

pub struct YouTrack {
    http: reqwest::Client,
    url: String,
    token: String,
}

#[derive(Debug, Deserialize)]
struct Named {
    id: String,
    #[serde(default, alias = "shortName")]
    name: String,
}

#[derive(Debug, Deserialize)]
pub struct WorkItem {
    pub duration: WorkDuration,
    #[serde(default)]
    pub text: Option<String>,
    pub date: i64,
}

#[derive(Debug, Deserialize)]
pub struct WorkDuration {
    pub minutes: i64,
}

#[derive(Debug, Deserialize)]
pub struct Issue {
    #[serde(rename = "idReadable")]
    pub id: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, rename = "customFields")]
    pub fields: Vec<Value>,
}

impl Issue {
    /// Value of a custom field such as `State` or `Spent time`, as YouTrack presents it.
    pub fn field(&self, name: &str) -> Option<String> {
        let field = self.fields.iter().find(|f| f["name"] == name)?;
        let value = &field["value"];
        value["name"]
            .as_str()
            .or_else(|| value["presentation"].as_str())
            .map(str::to_owned)
    }
}

impl YouTrack {
    pub fn new(config: &TicketConfig) -> anyhow::Result<Self> {
        let url = std::env::var("AGENT_MEMORY_TICKET_URL")
            .ok()
            .or_else(|| config.url.clone())
            .context("no YouTrack URL: set `url` in the [tickets] section of the config file")?;
        let token = std::env::var("AGENT_MEMORY_TICKET_TOKEN")
            .ok()
            .or_else(|| config.token.clone())
            .context(
                "no YouTrack token: set `token` in the [tickets] section of the config file",
            )?;
        Ok(YouTrack {
            http: reqwest::Client::builder().timeout(TIMEOUT).build()?,
            url: url.trim_end_matches('/').to_owned(),
            token,
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.url))
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT, "application/json")
    }

    async fn send<T: DeserializeOwned>(&self, request: RequestBuilder) -> anyhow::Result<T> {
        let response = request.send().await.context("YouTrack is not reachable")?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            let message: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let detail = message["error_description"]
                .as_str()
                .or_else(|| message["error"].as_str())
                .unwrap_or(&body);
            bail!("YouTrack answered {status}: {detail}");
        }
        if body.trim().is_empty() {
            return Ok(serde_json::from_value(Value::Null)?);
        }
        serde_json::from_str(&body).context("unexpected answer from YouTrack")
    }

    async fn project_id(&self, short_name: &str) -> anyhow::Result<String> {
        let projects: Vec<Named> = self
            .send(
                self.request(Method::GET, "/api/admin/projects")
                    .query(&[("fields", "id,shortName"), ("$top", "500")]),
            )
            .await?;
        projects
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(short_name))
            .map(|p| p.id)
            .with_context(|| format!("no YouTrack project `{short_name}`"))
    }

    async fn work_type_id(&self, name: &str) -> anyhow::Result<String> {
        let types: Vec<Named> = self
            .send(
                self.request(Method::GET, "/api/admin/timeTrackingSettings/workItemTypes")
                    .query(&[("fields", "id,name")]),
            )
            .await?;
        let known = types
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        types
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name))
            .map(|t| t.id.clone())
            .with_context(|| format!("no work item type `{name}`; known: {known}"))
    }

    /// Creates an issue and returns its readable id, like `MEM-12`.
    pub async fn create(
        &self,
        project: &str,
        summary: &str,
        description: &str,
    ) -> anyhow::Result<String> {
        let id = self.project_id(project).await?;
        let issue: Issue = self
            .send(
                self.request(Method::POST, "/api/issues")
                    .query(&[("fields", "idReadable")])
                    .json(&json!({
                        "project": {"id": id},
                        "summary": summary,
                        "description": description,
                    })),
            )
            .await?;
        Ok(issue.id)
    }

    /// Applies a YouTrack command such as `State Done` to an issue.
    pub async fn command(&self, ticket: &str, query: &str) -> anyhow::Result<()> {
        let _: Value = self
            .send(
                self.request(Method::POST, "/api/commands")
                    .json(&json!({"query": query, "issues": [{"idReadable": ticket}]})),
            )
            .await?;
        Ok(())
    }

    pub async fn issue(&self, ticket: &str) -> anyhow::Result<Issue> {
        self.send(
            self.request(Method::GET, &format!("/api/issues/{ticket}"))
                .query(&[(
                    "fields",
                    "idReadable,summary,customFields(name,value(name,presentation))",
                )]),
        )
        .await
    }

    /// Books worked minutes on the given day.
    pub async fn book(
        &self,
        ticket: &str,
        minutes: i64,
        day: DateTime<Utc>,
        text: &str,
        work_type: &str,
    ) -> anyhow::Result<()> {
        let type_id = self.work_type_id(work_type).await?;
        let _: Value = self
            .send(
                self.request(
                    Method::POST,
                    &format!("/api/issues/{ticket}/timeTracking/workItems"),
                )
                .query(&[("fields", "id")])
                .json(&json!({
                    "duration": {"minutes": minutes},
                    "date": booking_day(day).timestamp_millis(),
                    "text": text,
                    "type": {"id": type_id},
                })),
            )
            .await?;
        Ok(())
    }

    pub async fn work_items(&self, ticket: &str) -> anyhow::Result<Vec<WorkItem>> {
        self.send(
            self.request(
                Method::GET,
                &format!("/api/issues/{ticket}/timeTracking/workItems"),
            )
            .query(&[("fields", "duration(minutes),text,date")]),
        )
        .await
    }
}

/// What finishing a ticket did.
#[derive(Debug)]
pub struct Finished {
    /// Problems after the booking went through; the ticket is booked regardless.
    pub warnings: Vec<String>,
    pub spent: String,
}

/// Books the worked minutes and then sets the ticket to Done. `booked` runs as soon as the
/// booking is in, so that a later failure cannot lead to booking the same time twice.
pub async fn finish(
    youtrack: &YouTrack,
    ticket: &str,
    minutes: i64,
    now: DateTime<Utc>,
    text: Option<&str>,
    work_type: &str,
    booked: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<Finished> {
    let issue = youtrack.issue(ticket).await?;
    let text = text.map_or_else(|| issue.summary.clone(), str::to_owned);
    youtrack
        .book(ticket, minutes, now, &text, work_type)
        .await?;
    let mut warnings = Vec::new();
    if let Err(error) = booked() {
        warnings.push(format!("{error:#}"));
    }
    youtrack
        .command(ticket, "State Done")
        .await
        .with_context(|| format!("{ticket} is booked but could not be set to Done"))?;
    let day = booking_day(now).timestamp_millis();
    match youtrack.work_items(ticket).await {
        Ok(items)
            if items.iter().any(|item| {
                item.date == day
                    && item.duration.minutes == minutes
                    && item.text.as_deref() == Some(text.as_str())
            }) => {}
        Ok(_) => {
            warnings.push("the booking does not show up in YouTrack yet; check it there".into())
        }
        Err(error) => warnings.push(format!("could not check the booking: {error:#}")),
    }
    let spent = match youtrack.issue(ticket).await {
        Ok(issue) => issue.field("Spent time").unwrap_or_default(),
        Err(_) => String::new(),
    };
    Ok(Finished { warnings, spent })
}

/// The working day `at` falls on in local time, as YouTrack stores work item dates: midnight
/// UTC of that calendar day.
pub fn booking_day(at: DateTime<Utc>) -> DateTime<Utc> {
    day_in(at, &chrono_tz::Europe::Berlin)
}

fn day_in<Tz: chrono::TimeZone>(at: DateTime<Utc>, zone: &Tz) -> DateTime<Utc> {
    at.with_timezone(zone)
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map_or(at, |midnight| midnight.and_utc())
}

/// Checks that a ticket id looks like `MEM-12`, so it is safe in a URL path.
pub fn check_ticket(ticket: &str) -> anyhow::Result<String> {
    let valid = ticket.split_once('-').is_some_and(|(project, number)| {
        !project.is_empty()
            && project
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !number.is_empty()
            && number.chars().all(|c| c.is_ascii_digit())
    });
    if !valid {
        bail!("`{ticket}` is not a ticket id like MEM-12");
    }
    Ok(ticket.to_ascii_uppercase())
}

fn marker_dir() -> anyhow::Result<PathBuf> {
    Ok(dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .context("cannot find a directory for local state")?
        .join("agent-memory")
        .join("tickets"))
}

fn marker_path(ticket: &str) -> anyhow::Result<PathBuf> {
    Ok(marker_dir()?.join(format!("{ticket}.json")))
}

/// Markers of all tickets started here and not finished yet.
pub fn open_markers() -> anyhow::Result<Vec<StartMarker>> {
    let Ok(entries) = fs::read_dir(marker_dir()?) else {
        return Ok(Vec::new());
    };
    Ok(entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| serde_json::from_str(&fs::read_to_string(path).ok()?).ok())
        .collect())
}

/// A stretch of time already booked on a ticket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookedWindow {
    pub ticket: String,
    pub from: DateTime<Utc>,
    pub until: DateTime<Utc>,
}

/// How long booked windows are kept to be left out of later measurements.
const BOOKED_KEPT: TimeDelta = TimeDelta::days(30);

fn ledger_path() -> anyhow::Result<PathBuf> {
    Ok(marker_dir()?.join("booked.jsonl"))
}

/// Windows booked from measurements here, recent ones only.
pub fn booked_windows() -> anyhow::Result<Vec<BookedWindow>> {
    let path = ledger_path()?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    let cutoff = Utc::now() - BOOKED_KEPT;
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str::<BookedWindow>(line).ok())
        .filter(|window| window.until > cutoff)
        .collect())
}

/// Records a booked window, dropping windows older than the retention period.
pub fn record_booked(window: BookedWindow) -> anyhow::Result<()> {
    let mut windows = booked_windows()?;
    windows.push(window);
    let path = ledger_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let mut text = String::new();
    for window in windows {
        text.push_str(&serde_json::to_string(&window)?);
        text.push('\n');
    }
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

pub fn save_marker(marker: &StartMarker) -> anyhow::Result<()> {
    let path = marker_path(&marker.ticket)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    fs::write(&path, serde_json::to_string_pretty(marker)?)
        .with_context(|| format!("cannot write {}", path.display()))
}

pub fn load_marker(ticket: &str) -> anyhow::Result<Option<StartMarker>> {
    let path = marker_path(ticket)?;
    match fs::read_to_string(&path) {
        Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

pub fn remove_marker(ticket: &str) -> anyhow::Result<()> {
    let path = marker_path(ticket)?;
    match fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("cannot remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Worked time on a ticket since it was started, from the transcripts of its directory, without
/// the `booked` windows of other tickets.
pub fn measure(marker: &StartMarker, until: DateTime<Utc>, booked: &[BookedWindow]) -> TimeDelta {
    let Some(projects) = worktime::projects_dir() else {
        return TimeDelta::zero();
    };
    let sessions: Vec<String> = marker
        .session
        .iter()
        .cloned()
        .chain(current_session())
        .collect();
    measure_in(&projects, &sessions, marker, until, booked)
}

fn measure_in(
    projects: &Path,
    sessions: &[String],
    marker: &StartMarker,
    until: DateTime<Utc>,
    booked: &[BookedWindow],
) -> TimeDelta {
    let mut paths = worktime::transcripts_in(&worktime::transcript_dir_in(projects, &marker.dir));
    for session in sessions {
        paths.extend(worktime::session_transcripts(projects, session));
    }
    let excluded: Vec<worktime::Window> = booked
        .iter()
        .filter(|window| window.ticket != marker.ticket)
        .map(|window| (window.from, window.until))
        .collect();
    worktime::active_time(&paths, marker.started_at, until, &excluded)
}

/// Id of the Claude Code session this command runs in, if any.
pub fn current_session() -> Option<String> {
    std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

/// The working directory of the session: the repository root if there is one.
pub fn session_dir(cwd: &Path) -> PathBuf {
    crate::project::repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf())
}

#[cfg(test)]
mod tests;
