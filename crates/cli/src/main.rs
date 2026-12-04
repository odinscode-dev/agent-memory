mod clear_hint;
mod condense;
mod config;
mod handler;
mod project;
mod skills;
mod tickets;
mod worktime;

use std::io::{IsTerminal as _, Read as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use agent_memory_core::code::{
    CodeHit, CodePath, FileContext, GraphStatus, Impact, Neighbors, hits_to_markdown, short_commit,
};
use agent_memory_core::condense::{CondenseReport, CondenseRequest};
use agent_memory_core::skills::{SaveSkill, SavedSkill, Skill, SkillSummary};
use agent_memory_core::tasks::{CreateTaskList, StopCheck, Task, TaskListDetail, TaskListSummary};
use agent_memory_core::{
    Entry, EntrySummary, ErrorBody, Kind, Overview, PendingSession, RelationKind, RelationRequest,
    RememberRequest, SearchHit, SessionEvent, SessionEventKind, SessionInfo, StateRequest,
};
use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};
use reqwest::{Method, RequestBuilder, StatusCode, header};
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// Hooks must never hold up the agent for long.
const HOOK_TIMEOUT: Duration = Duration::from_secs(3);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// Where Graphify writes its graph, relative to the repository root.
const GRAPH_FILE: &str = "graphify-out/graph.json";

#[derive(Debug, Parser)]
#[command(version, about = "agent-memory command line client")]
struct Cli {
    /// Base URL of the agent-memory server.
    #[arg(long, env = "AGENT_MEMORY_URL", global = true)]
    server: Option<String>,

    /// API token; prefer the config file written by `login`.
    #[arg(
        long,
        env = "AGENT_MEMORY_TOKEN",
        global = true,
        hide_env_values = true
    )]
    token: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum ProjectCommand {
    /// Delete a project with its entries, task lists, sessions, skills and code graph.
    Delete {
        name: String,
        /// The project name once more, as confirmation.
        #[arg(long)]
        confirm: String,
    },
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Store the server URL and a token (read from stdin) in the config file.
    Login {
        #[arg(long)]
        url: String,
    },
    /// Check that the server is reachable.
    Health,
    /// Print the project name detected for the current directory, or delete a project.
    Project {
        #[command(subcommand)]
        action: Option<ProjectCommand>,
    },
    /// Create an entry or replace it with a new version.
    Remember {
        /// Entry path, like `my-project/decisions/storage-engine`.
        path: String,
        #[arg(long)]
        kind: Kind,
        /// One line that says what the entry is about.
        #[arg(long)]
        summary: String,
        #[arg(long)]
        overview: Option<String>,
        /// Full text in Markdown; `-` reads it from stdin.
        #[arg(long)]
        body: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// File (relative to the repository root) or code graph node the entry is about.
        #[arg(long = "code-ref")]
        code_refs: Vec<String>,
        /// Entry this one replaces; it leaves search and context.
        #[arg(long)]
        supersedes: Vec<String>,
        /// Entry this one adds to.
        #[arg(long)]
        extends: Vec<String>,
        /// Entry this one was drawn from.
        #[arg(long)]
        derived_from: Vec<String>,
        /// Entry about a related thing.
        #[arg(long)]
        relates_to: Vec<String>,
    },
    /// Show one entry in full.
    Read { path: String },
    /// Search current entries.
    Search {
        query: Vec<String>,
        /// Restrict to one project; defaults to all projects.
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        kind: Option<Kind>,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Print the briefing for a project.
    Context {
        /// Defaults to the project of the current directory.
        #[arg(long)]
        project: Option<String>,
    },
    /// Show or replace the working state of a project.
    #[command(subcommand)]
    State(StateCommand),
    /// Let an entry expire now.
    Forget { path: String },
    /// Condense sessions of the project into entries with a small model (`claude -p`).
    Condense {
        #[arg(long)]
        project: Option<String>,
        /// Only this session (id or its beginning); by default every session with new parts.
        #[arg(long)]
        session: Option<String>,
        /// Show what would be saved without saving anything.
        #[arg(long)]
        dry_run: bool,
        /// Model name or alias passed to `claude --model`.
        #[arg(long, default_value = "haiku")]
        model: String,
        /// The `claude` executable.
        #[arg(long, env = "AGENT_MEMORY_CLAUDE", default_value = "claude")]
        claude: String,
        /// Carry out a condense request from the web interface and report to the server.
        #[arg(long, conflicts_with_all = ["project", "session", "dry_run"])]
        request: Option<String>,
        /// Set the session given with --session aside instead of condensing it, such as one
        /// whose transcript is on another machine.
        #[arg(long, requires = "session", conflicts_with = "dry_run")]
        discard: bool,
        /// Take back the discarding of the session given with --session, so that it counts as
        /// open again.
        #[arg(long, requires = "session", conflicts_with_all = ["dry_run", "discard"])]
        restore: bool,
    },
    /// Carry out an `agent-memory://` link from the web interface; the desktop calls this.
    Open { link: String },
    /// Set up this machine.
    #[command(subcommand)]
    Setup(SetupCommand),
    /// Work with the task lists of a project.
    #[command(subcommand)]
    Tasks(TasksCommand),
    /// Store skills and bring them to where agents load them.
    #[command(subcommand)]
    Skills(SkillsCommand),
    /// Upload or inspect the Graphify code graph of a repository.
    #[command(subcommand)]
    Graph(GraphCommand),
    /// Query the code graph of a project.
    #[command(subcommand)]
    Code(CodeCommand),
    /// Create, start and finish tickets in YouTrack and book the worked time.
    #[command(subcommand)]
    Ticket(TicketCommand),
    /// Entry points for agent hooks. They read the hook payload from stdin and never fail.
    #[command(subcommand)]
    Hook(HookCommand),
}

#[derive(Debug, Subcommand)]
enum TicketCommand {
    /// Store the YouTrack URL and, read from stdin, its token; map projects to YouTrack projects.
    Setup {
        /// Base URL of YouTrack, like https://youtrack.example.com.
        #[arg(long)]
        url: String,
        /// `project=KEY` pairs, like `agent-memory=MEM`; may be repeated.
        #[arg(long = "map")]
        maps: Vec<String>,
    },
    /// Create a ticket and print its id.
    New {
        #[arg(long)]
        title: String,
        /// Description in Markdown; `-` reads it from stdin.
        #[arg(long, default_value = "")]
        body: String,
        /// YouTrack project short name; by default the one mapped to the current project.
        #[arg(long)]
        project: Option<String>,
        /// Set it to In Progress right away and start measuring the time.
        #[arg(long)]
        start: bool,
    },
    /// Set a ticket to In Progress and start measuring the worked time.
    Start { ticket: String },
    /// Set a ticket to Done and book the worked time measured since `start`.
    Done {
        ticket: String,
        /// Book these minutes instead of the measured time.
        #[arg(long)]
        minutes: Option<i64>,
        /// Measure from this point in time (RFC 3339) when the ticket was not started here.
        #[arg(long)]
        since: Option<DateTime<Utc>>,
        /// What was done; by default the ticket summary.
        #[arg(long)]
        text: Option<String>,
        /// Work item type.
        #[arg(long = "type", default_value = tickets::DEFAULT_WORK_TYPE)]
        work_type: String,
    },
    /// Show state, spent time and booked work of a ticket.
    Show { ticket: String },
}

#[derive(Debug, Subcommand)]
enum StateCommand {
    Show {
        #[arg(long)]
        project: Option<String>,
    },
    /// Replace the working state; the text is read from stdin.
    Set {
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum SetupCommand {
    /// Let the desktop hand `agent-memory://` links to this CLI, so that the web interface can
    /// start condensing on this machine.
    UrlHandler {
        /// Remove the handler instead.
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Debug, Subcommand)]
enum GraphCommand {
    /// Bring `graphify-out/graph.json` of the repository up to date and upload it.
    Push {
        /// A directory inside the repository; defaults to the current one.
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        project: Option<String>,
        /// Upload the graph file as it is, without running `graphify update` first.
        #[arg(long)]
        no_build: bool,
    },
    /// Show the state of the uploaded graph.
    Status {
        #[arg(long)]
        project: Option<String>,
    },
    /// Embed the uploaded graph now instead of waiting for the night window.
    Index {
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum CodeCommand {
    /// Find code by meaning or identifier.
    Search {
        query: Vec<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Symbols of a file, the files that use it and the entries about it.
    File {
        path: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Direct neighbors of a node: `outgoing`, `incoming` or `both`.
    Neighbors {
        node: String,
        #[arg(long, default_value = "both")]
        direction: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Shortest connection between two nodes.
    Path {
        from: String,
        to: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// What depends on a node.
    Impact {
        node: String,
        #[arg(long)]
        depth: Option<u32>,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum HookCommand {
    /// Record the session start, print the project briefing and keep the code graph current.
    SessionStart {
        #[arg(long, default_value = "claude")]
        agent: String,
    },
    /// Record the session end.
    SessionEnd {
        #[arg(long, default_value = "claude")]
        agent: String,
    },
    /// Keep the agent working while a task list it works on has tasks ready, and tell the user
    /// when a long session has reached a good point for `/clear`.
    Stop,
    /// Print a status line with project, model and context size (for Claude Code's `statusLine`).
    StatusLine,
}

#[derive(Debug, Subcommand)]
enum TasksCommand {
    /// The task lists of the project.
    List {
        #[arg(long)]
        project: Option<String>,
        /// Include closed lists.
        #[arg(long)]
        closed: bool,
    },
    /// A list with its tasks and latest log.
    Show {
        list: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Create a list from JSON on stdin: `{"name", "title", "description", "rules", "tasks"}`.
    Create {
        #[arg(long)]
        project: Option<String>,
    },
    /// Answer a task that waits for the user; it is open again.
    Answer {
        list: String,
        task: String,
        answer: Vec<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Close a list and print its report.
    Close {
        list: String,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum SkillsCommand {
    /// Upload a skill folder as a new version. A folder under a repository's `.claude/skills`
    /// becomes a skill of that project, any other folder a global one, unless `--global` or
    /// `--project` says otherwise.
    Push {
        dir: PathBuf,
        #[arg(long, conflicts_with = "project")]
        global: bool,
        #[arg(long)]
        project: Option<String>,
        /// Save even if the stored skill has a newer version than the folder was based on,
        /// after merging both by hand.
        #[arg(long)]
        force: bool,
    },
    /// The global skills and those of the project.
    List {
        #[arg(long)]
        project: Option<String>,
    },
    /// Write new and changed skills to `~/.claude/skills` and the repository's `.claude/skills`.
    Sync,
    /// Take a skill out of distribution; its folders go at the next sync.
    Remove {
        name: String,
        #[arg(long, conflicts_with = "project")]
        global: bool,
        #[arg(long)]
        project: Option<String>,
    },
}

/// Fields of a hook payload that matter here; everything else is ignored.
#[derive(Debug, Default, Deserialize)]
struct HookInput {
    session_id: Option<String>,
    transcript_path: Option<String>,
    cwd: Option<PathBuf>,
    reason: Option<String>,
    source: Option<String>,
    #[serde(default)]
    stop_hook_active: bool,
    model: Option<HookModel>,
}

#[derive(Debug, Default, Deserialize)]
struct HookModel {
    display_name: Option<String>,
}

/// The only field of a graph file the client needs.
#[derive(Debug, Deserialize)]
struct GraphHead {
    built_at_commit: Option<String>,
}

#[derive(Clone)]
struct Api {
    base: String,
    token: Option<String>,
    client: reqwest::Client,
}

impl Api {
    fn new(cli: &Cli, timeout: Duration) -> anyhow::Result<Self> {
        let file = config::load()?;
        let base = cli
            .server
            .clone()
            .or(file.url)
            .unwrap_or_else(|| config::DEFAULT_URL.to_owned());
        Ok(Api {
            base: base.trim_end_matches('/').to_owned(),
            token: cli.token.clone().or(file.token),
            client: reqwest::Client::builder().timeout(timeout).build()?,
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let builder = self.client.request(method, format!("{}{path}", self.base));
        match &self.token {
            Some(token) => builder.bearer_auth(token),
            None => builder,
        }
    }

    async fn send(&self, builder: RequestBuilder) -> anyhow::Result<reqwest::Response> {
        let response = builder
            .send()
            .await
            .with_context(|| format!("cannot reach {}", self.base))?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let message = response
            .json::<ErrorBody>()
            .await
            .map_or_else(|_| status.to_string(), |body| body.error);
        bail!("{message} ({status})")
    }

    async fn json<T: DeserializeOwned>(&self, builder: RequestBuilder) -> anyhow::Result<T> {
        Ok(self.send(builder).await?.json().await?)
    }

    /// Like `json`, but a 404 is `None` instead of an error.
    async fn json_optional<T: DeserializeOwned>(
        &self,
        builder: RequestBuilder,
    ) -> anyhow::Result<Option<T>> {
        let response = builder
            .send()
            .await
            .with_context(|| format!("cannot reach {}", self.base))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            let status = response.status();
            bail!("request failed ({status})");
        }
        Ok(Some(response.json().await?))
    }

    async fn text(&self, builder: RequestBuilder) -> anyhow::Result<String> {
        Ok(self.send(builder).await?.text().await?)
    }

    async fn upload_graph(&self, project: &str, body: Vec<u8>) -> anyhow::Result<GraphStatus> {
        self.json(
            self.request(Method::PUT, &format!("/graphs/{}", path_segment(project)))
                .header(header::CONTENT_TYPE, "application/json")
                .body(body),
        )
        .await
    }
}

fn current_project(explicit: Option<String>) -> anyhow::Result<String> {
    if let Some(project) = explicit.or_else(|| std::env::var("AGENT_MEMORY_PROJECT").ok()) {
        return Ok(project);
    }
    let dir = std::env::current_dir()?;
    project::detect(&dir).context("cannot derive a project name from this directory; use --project")
}

async fn run_ticket(command: &TicketCommand) -> anyhow::Result<()> {
    let mut file = config::load()?;
    if let TicketCommand::Setup { url, maps } = command {
        if std::io::stdin().is_terminal() {
            eprintln!("Paste the YouTrack token and press Ctrl-D:");
        }
        let token = read_stdin()?.trim().to_owned();
        let mut tickets = file.tickets.take().unwrap_or_default();
        tickets.url = Some(url.clone());
        if !token.is_empty() {
            tickets.token = Some(token);
        }
        for map in maps {
            let (project, key) = map
                .split_once('=')
                .with_context(|| format!("`{map}` is not project=KEY"))?;
            tickets
                .projects
                .insert(project.trim().to_owned(), key.trim().to_uppercase());
        }
        if tickets.token.is_none() {
            bail!("no token given");
        }
        file.tickets = Some(tickets);
        let path = config::save(&file)?;
        println!("Saved {}", path.display());
        return Ok(());
    }
    let settings = file.tickets.unwrap_or_default();
    let youtrack = tickets::YouTrack::new(&settings)?;
    let now = chrono::Utc::now();
    match command {
        TicketCommand::Setup { .. } => unreachable!("handled above"),
        TicketCommand::New {
            title,
            body,
            project,
            start,
        } => {
            let key = match project {
                Some(key) => key.clone(),
                None => {
                    let name = current_project(None)?;
                    settings.projects.get(&name).cloned().with_context(|| {
                        format!(
                            "no YouTrack project mapped to `{name}`; use --project or \
                             `ticket setup --map {name}=KEY`"
                        )
                    })?
                }
            };
            let body = if body == "-" {
                read_stdin()?
            } else {
                body.clone()
            };
            let ticket = youtrack.create(&key, title, body.trim()).await?;
            println!("{ticket}");
            if *start {
                start_ticket(&youtrack, &ticket, now)
                    .await
                    .with_context(|| format!("{ticket} was created but could not be started"))?;
            }
        }
        TicketCommand::Start { ticket } => {
            let ticket = tickets::check_ticket(ticket)?;
            let started = start_ticket(&youtrack, &ticket, now).await?;
            if started == now {
                println!("{ticket}: In Progress, time is measured from now.");
            } else {
                println!(
                    "{ticket}: In Progress, already measured since {}.",
                    started.format("%Y-%m-%d %H:%M UTC")
                );
            }
            let others: Vec<String> = tickets::open_markers()?
                .into_iter()
                .filter(|marker| marker.ticket != ticket)
                .map(|marker| marker.ticket)
                .collect();
            if !others.is_empty() {
                eprintln!(
                    "Also started: {}. Time is booked on whichever ticket is finished first.",
                    others.join(", ")
                );
            }
        }
        TicketCommand::Done {
            ticket,
            minutes,
            since,
            text,
            work_type,
        } => {
            let ticket = tickets::check_ticket(ticket)?;
            let marker = match (tickets::load_marker(&ticket)?, since) {
                (_, Some(since)) => Some(tickets::StartMarker {
                    ticket: ticket.clone(),
                    started_at: *since,
                    dir: tickets::session_dir(&std::env::current_dir()?),
                    session: tickets::current_session(),
                }),
                (marker, None) => marker,
            };
            let (booked, how) = match (minutes, &marker) {
                (Some(minutes), _) => (*minutes, "as given".to_owned()),
                (None, Some(marker)) => {
                    let worked = tickets::measure(marker, now, &tickets::booked_windows()?);
                    if worked.num_seconds() < 30 {
                        bail!(
                            "{ticket}: no work measured since {}; pass --minutes <n> to book anyway",
                            marker.started_at.format("%Y-%m-%d %H:%M UTC")
                        );
                    }
                    (
                        worktime::booked_minutes(worked),
                        format!(
                            "measured {} min since {}",
                            worked.num_minutes(),
                            marker.started_at.format("%Y-%m-%d %H:%M UTC")
                        ),
                    )
                }
                (None, None) => bail!(
                    "{ticket} was not started with `agent-memory ticket start`; \
                     pass --since <time> or --minutes <n>"
                ),
            };
            if booked <= 0 {
                bail!("nothing to book");
            }
            let finished = tickets::finish(
                &youtrack,
                &ticket,
                booked,
                now,
                text.as_deref(),
                work_type,
                || {
                    if minutes.is_none()
                        && let Some(marker) = &marker
                    {
                        tickets::record_booked(tickets::BookedWindow {
                            ticket: ticket.clone(),
                            from: marker.started_at,
                            until: now,
                        })?;
                    }
                    tickets::remove_marker(&ticket)
                },
            )
            .await?;
            for warning in &finished.warnings {
                eprintln!("{ticket}: {warning}");
            }
            println!(
                "{ticket}: Done, booked {booked} min as {work_type} ({how}); spent in total {}.",
                finished.spent
            );
        }
        TicketCommand::Show { ticket } => {
            let ticket = tickets::check_ticket(ticket)?;
            let issue = youtrack.issue(&ticket).await?;
            println!("{} {}", issue.id, issue.summary);
            for field in ["State", "Spent time"] {
                println!(
                    "{field}: {}",
                    issue.field(field).unwrap_or_else(|| "–".into())
                );
            }
            for item in youtrack.work_items(&ticket).await? {
                let day = chrono::DateTime::from_timestamp_millis(item.date)
                    .map_or_else(String::new, |d| d.format("%Y-%m-%d").to_string());
                println!(
                    "  {day}  {:>4} min  {}",
                    item.duration.minutes,
                    item.text.unwrap_or_default()
                );
            }
            if let Some(marker) = tickets::load_marker(&ticket)? {
                let worked = tickets::measure(&marker, now, &tickets::booked_windows()?);
                println!(
                    "Started here {}; worked {} min so far.",
                    marker.started_at.format("%Y-%m-%d %H:%M UTC"),
                    worked.num_minutes()
                );
            }
        }
    }
    Ok(())
}

/// Sets the ticket in progress and starts measuring, unless it was started here before: then
/// the earlier start time stays. Returns the start time.
async fn start_ticket(
    youtrack: &tickets::YouTrack,
    ticket: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<DateTime<Utc>> {
    youtrack.command(ticket, "State In Progress").await?;
    if let Some(marker) = tickets::load_marker(ticket)? {
        return Ok(marker.started_at);
    }
    tickets::save_marker(&tickets::StartMarker {
        ticket: ticket.to_owned(),
        started_at: now,
        dir: tickets::session_dir(&std::env::current_dir()?),
        session: tickets::current_session(),
    })?;
    Ok(now)
}

fn read_stdin() -> anyhow::Result<String> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    Ok(text)
}

fn print_hits(hits: &[SearchHit]) {
    if hits.is_empty() {
        println!("No matching entries.");
    }
    for hit in hits {
        println!(
            "{}  {:<8}  {}  {}",
            hit.updated_at.format("%Y-%m-%d"),
            hit.kind.as_str(),
            hit.path,
            hit.summary
        );
    }
}

/// Runs `graphify update` on the repository, which rebuilds the code graph from the syntax tree
/// without a language model. Returns false when graphify is not installed.
fn build_graph(root: &Path) -> anyhow::Result<bool> {
    eprintln!("Updating the code graph with graphify …");
    let output = match std::process::Command::new("graphify")
        .arg("update")
        .arg(root)
        .current_dir(root)
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("graphify is not installed; uploading the graph file as it is");
            return Ok(false);
        }
        Err(error) => return Err(error).context("cannot run graphify"),
    };
    if !output.status.success() {
        bail!(
            "graphify update failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(true)
}

/// Reads the graph file of the repository around `dir`: root, contents and commit.
fn read_graph(dir: &Path) -> anyhow::Result<Option<(PathBuf, Vec<u8>, String)>> {
    let Some(root) = project::repo_root(dir) else {
        return Ok(None);
    };
    let path = root.join(GRAPH_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let head: GraphHead = serde_json::from_slice(&bytes)
        .with_context(|| format!("cannot parse {}", path.display()))?;
    let commit = head
        .built_at_commit
        .with_context(|| format!("{} names no commit", path.display()))?;
    Ok(Some((root, bytes, commit)))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match &cli.command {
        Command::Ticket(command) => run_ticket(command).await,
        Command::Hook(hook) => {
            // A failing hook must not disturb the agent session.
            if let Err(error) = run_hook(&cli, hook).await {
                eprintln!("agent-memory: {error:#}");
            }
            Ok(())
        }
        _ => run(&cli).await,
    }
}

async fn run(cli: &Cli) -> anyhow::Result<()> {
    let api = Api::new(cli, COMMAND_TIMEOUT)?;
    match &cli.command {
        Command::Login { url } => {
            if std::io::stdin().is_terminal() {
                eprintln!("Paste the token and press Ctrl-D:");
            }
            let token = read_stdin()?.trim().to_owned();
            if token.is_empty() {
                bail!("no token given");
            }
            let signed_in = Api {
                base: url.trim_end_matches('/').to_owned(),
                token: Some(token.clone()),
                client: api.client.clone(),
            };
            let me: serde_json::Value = signed_in
                .json(signed_in.request(Method::GET, "/auth/me"))
                .await
                .context("the server did not accept the token; nothing was saved")?;
            let mut file = config::load()?;
            file.url = Some(url.clone());
            file.token = Some(token);
            let path = config::save(&file)?;
            println!("Saved {}", path.display());
            println!(
                "Signed in as client `{}` of tenant `{}` ({})",
                me["client"].as_str().unwrap_or("?"),
                me["tenant"].as_str().unwrap_or("?"),
                me["role"].as_str().unwrap_or("?"),
            );
        }
        Command::Health => {
            let body: serde_json::Value = api.json(api.request(Method::GET, "/health")).await?;
            println!("{body}");
        }
        Command::Project { action: None } => println!("{}", current_project(None)?),
        Command::Project {
            action: Some(ProjectCommand::Delete { name, confirm }),
        } => {
            let deleted: agent_memory_core::DeletedProject = api
                .json(
                    api.request(
                        Method::DELETE,
                        &format!("/project-data/{}", path_segment(name)),
                    )
                    .query(&[("confirm", confirm)]),
                )
                .await?;
            println!(
                "Deleted project {}: {} entries, {} task lists, {} sessions, {} skills{}.",
                deleted.project,
                deleted.entries,
                deleted.task_lists,
                deleted.sessions,
                deleted.skills,
                if deleted.graph { ", code graph" } else { "" }
            );
        }
        Command::Remember {
            path,
            kind,
            summary,
            overview,
            body,
            tags,
            code_refs,
            supersedes,
            extends,
            derived_from,
            relates_to,
        } => {
            let relations = [
                (RelationKind::Supersedes, supersedes),
                (RelationKind::Extends, extends),
                (RelationKind::DerivedFrom, derived_from),
                (RelationKind::RelatesTo, relates_to),
            ]
            .into_iter()
            .flat_map(|(kind, paths)| {
                paths.iter().map(move |path| RelationRequest {
                    kind,
                    path: path.clone(),
                })
            })
            .collect();
            let body = match body.as_deref() {
                Some("-") => Some(read_stdin()?),
                other => other.map(str::to_owned),
            };
            let request = RememberRequest {
                path: path.clone(),
                kind: *kind,
                summary: summary.clone(),
                overview: overview.clone(),
                body,
                tags: tags.clone(),
                valid_until: None,
                extra: None,
                code_refs: code_refs.clone(),
                relations,
            };
            let entry: Entry = api
                .json(api.request(Method::PUT, "/entries").json(&request))
                .await?;
            println!("Saved {} (version {})", entry.path, entry.version);
        }
        Command::Read { path } => {
            let entry: Entry = api
                .json(api.request(Method::GET, &format!("/entries/{}", entry_url_path(path))))
                .await?;
            print!("{}", entry.to_markdown());
        }
        Command::Search {
            query,
            project,
            kind,
            limit,
        } => {
            let mut params = vec![("query", query.join(" "))];
            if let Some(project) = project {
                params.push(("project", project.clone()));
            }
            if let Some(kind) = kind {
                params.push(("kind", kind.as_str().to_owned()));
            }
            if let Some(limit) = limit {
                params.push(("limit", limit.to_string()));
            }
            let hits: Vec<SearchHit> = api
                .json(api.request(Method::GET, "/search").query(&params))
                .await?;
            print_hits(&hits);
        }
        Command::Context { project } => {
            let project = current_project(project.clone())?;
            print!(
                "{}",
                api.text(api.request(Method::GET, &format!("/context/{}", path_segment(&project))))
                    .await?
            );
        }
        Command::State(StateCommand::Show { project }) => {
            let project = current_project(project.clone())?;
            let entry: Entry = api
                .json(api.request(Method::GET, &format!("/state/{}", path_segment(&project))))
                .await?;
            print!("{}", entry.to_markdown());
        }
        Command::State(StateCommand::Set { project }) => {
            let project = current_project(project.clone())?;
            let request = StateRequest {
                text: read_stdin()?,
            };
            let entry: Entry = api
                .json(
                    api.request(Method::PUT, &format!("/state/{}", path_segment(&project)))
                        .json(&request),
                )
                .await?;
            println!("Saved {} (version {})", entry.path, entry.version);
        }
        Command::Forget { path } => {
            let entry: Entry = api
                .json(api.request(
                    Method::DELETE,
                    &format!("/entries/{}", entry_url_path(path)),
                ))
                .await?;
            println!("Forgot {}", entry.path);
        }
        Command::Graph(GraphCommand::Push {
            dir,
            project,
            no_build,
        }) => {
            let dir = match dir {
                Some(dir) => dir.clone(),
                None => std::env::current_dir()?,
            };
            let project = match project {
                Some(project) => project.clone(),
                None => current_project_of(&dir)?,
            };
            let root = project::repo_root(&dir)
                .with_context(|| format!("{} is not inside a git repository", dir.display()))?;
            let built = !*no_build && build_graph(&root)?;
            let (_, bytes, _) = read_graph(&root)?.with_context(|| {
                if built || *no_build {
                    format!("no {GRAPH_FILE} in this repository; run `graphify update .` first")
                } else {
                    format!(
                        "no {GRAPH_FILE} in this repository and graphify is not installed; \
                         install it with `uv tool install graphifyy`"
                    )
                }
            })?;
            let status = api.upload_graph(&project, bytes).await?;
            println!("{}", status.summary_line());
        }
        Command::Graph(GraphCommand::Status { project }) => {
            let project = current_project(project.clone())?;
            let status: GraphStatus = api
                .json(api.request(Method::GET, &format!("/graphs/{}", path_segment(&project))))
                .await?;
            println!("{}", status.summary_line());
        }
        Command::Graph(GraphCommand::Index { project }) => {
            let project = current_project(project.clone())?;
            let status: GraphStatus = api
                .json(api.request(
                    Method::POST,
                    &format!("/graphs/{}/index", path_segment(&project)),
                ))
                .await?;
            println!("{}", status.summary_line());
        }
        Command::Condense {
            project,
            session,
            dry_run,
            model,
            claude,
            request,
            discard,
            restore,
        } => {
            let model = condense::Model {
                program: claude.clone(),
                name: model.clone(),
            };
            if let Some(request) = request {
                let id = uuid::Uuid::parse_str(request)
                    .with_context(|| format!("`{request}` is not a request id"))?;
                run_request(&api, id, &model).await?;
            } else if *discard {
                let project = current_project(project.clone())?;
                let prefix = session.as_deref().unwrap_or_default();
                let sessions: Vec<PendingSession> = api
                    .json(
                        api.request(Method::GET, "/sessions")
                            .query(&[("project", project.as_str())]),
                    )
                    .await?;
                let matching: Vec<&PendingSession> = sessions
                    .iter()
                    .filter(|s| s.id.starts_with(prefix))
                    .collect();
                let [target] = matching.as_slice() else {
                    bail!(
                        "{} open sessions of {project} start with `{prefix}`; give one exactly",
                        matching.len()
                    );
                };
                api.send(api.request(
                    Method::POST,
                    &format!("/sessions/{}/discard", path_segment(&target.id)),
                ))
                .await?;
                println!(
                    "Session {} set aside; it no longer counts as open.",
                    target.id
                );
            } else if *restore {
                let project = current_project(project.clone())?;
                let prefix = session.as_deref().unwrap_or_default();
                let sessions: Vec<SessionInfo> = api
                    .json(api.request(
                        Method::GET,
                        &format!("/session-history/{}", path_segment(&project)),
                    ))
                    .await?;
                let matching: Vec<&SessionInfo> = sessions
                    .iter()
                    .filter(|s| s.discarded_at.is_some() && s.id.starts_with(prefix))
                    .collect();
                let [target] = matching.as_slice() else {
                    bail!(
                        "{} discarded sessions of {project} start with `{prefix}`; give one exactly",
                        matching.len()
                    );
                };
                api.send(api.request(
                    Method::POST,
                    &format!("/sessions/{}/restore", path_segment(&target.id)),
                ))
                .await?;
                println!("Session {} restored; it counts as open again.", target.id);
            } else {
                let project = current_project(project.clone())?;
                let mut tally = Tally::default();
                run_condense(
                    &api,
                    &project,
                    session.as_deref(),
                    *dry_run,
                    &model,
                    &mut tally,
                )
                .await?;
            }
        }
        Command::Open { link } => run_open(&api, link).await?,
        Command::Setup(SetupCommand::UrlHandler { remove }) => {
            if *remove {
                let path = handler::remove()?;
                println!("Removed {}", path.display());
            } else {
                let executable = std::env::current_exe()?;
                let path = handler::install(&executable)?;
                println!(
                    "Installed {}: agent-memory:// links now start {}",
                    path.display(),
                    executable.display()
                );
            }
        }
        Command::Code(command) => run_code(&api, command).await?,
        Command::Tasks(command) => run_tasks(&api, command).await?,
        Command::Skills(command) => run_skills(&api, command).await?,
        Command::Hook(_) | Command::Ticket(_) => unreachable!("handled in main"),
    }
    Ok(())
}

/// What a condense run got done.
#[derive(Debug, Default, Clone)]
struct Tally {
    sessions: i32,
    entries: i32,
    /// Sessions skipped or failed, for the report.
    notes: Vec<String>,
}

/// Carries out a condense request: takes it over, condenses and reports the outcome.
async fn run_request(api: &Api, id: uuid::Uuid, model: &condense::Model) -> anyhow::Result<()> {
    let request: CondenseRequest = api
        .json(api.request(Method::GET, &format!("/condense/requests/{id}")))
        .await?;
    handler::check_waiting(&request)?;
    let status = format!("/condense/requests/{id}/status");
    let _: CondenseRequest = api
        .json(
            api.request(Method::POST, &status)
                .json(&CondenseReport::Running),
        )
        .await?;
    let mut tally = Tally::default();
    let alive = {
        let api = api.clone();
        let status = status.clone();
        tokio::spawn(async move {
            let every =
                std::time::Duration::from_secs(agent_memory_core::condense::ALIVE_EVERY_SECONDS);
            loop {
                tokio::time::sleep(every).await;
                let sent = api
                    .send(
                        api.request(Method::POST, &status)
                            .json(&CondenseReport::Alive),
                    )
                    .await;
                if let Err(error) = sent {
                    eprintln!("could not report progress: {error:#}");
                }
            }
        })
    };
    let outcome = match (&request.project, &request.session) {
        (Some(project), Some(session)) => {
            run_condense(api, project, Some(session), false, model, &mut tally).await
        }
        _ => condense_requested(api, request.project.as_deref(), model, &mut tally).await,
    };
    alive.abort();
    let report = match &outcome {
        Ok(()) => CondenseReport::Done {
            sessions: tally.sessions,
            entries: tally.entries,
            note: (!tally.notes.is_empty()).then(|| tally.notes.join("\n")),
        },
        Err(error) => CondenseReport::Failed {
            error: format!("{error:#}"),
            sessions: tally.sessions,
            entries: tally.entries,
        },
    };
    report_with_retries(api, &status, &report).await?;
    outcome?;
    println!(
        "Condensed {} session(s), saved {} entr(ies).",
        tally.sessions, tally.entries
    );
    Ok(())
}

/// Sends the final report of a request, trying again a few times: a lost report would leave the
/// request running until it times out.
async fn report_with_retries(
    api: &Api,
    status: &str,
    report: &CondenseReport,
) -> anyhow::Result<()> {
    let mut wait = std::time::Duration::from_secs(2);
    let mut attempt = 1;
    loop {
        let sent: anyhow::Result<CondenseRequest> = api
            .json(api.request(Method::POST, status).json(report))
            .await;
        match sent {
            Ok(_) => return Ok(()),
            Err(error) if attempt >= 4 => {
                return Err(error.context("could not report the outcome to the server"));
            }
            Err(error) => {
                eprintln!("could not report the outcome ({error:#}); trying again");
                tokio::time::sleep(wait).await;
                wait *= 2;
                attempt += 1;
            }
        }
    }
}

/// Condenses one project, or every project with sessions to condense.
async fn condense_requested(
    api: &Api,
    project: Option<&str>,
    model: &condense::Model,
    tally: &mut Tally,
) -> anyhow::Result<()> {
    let projects = match project {
        Some(project) => vec![project.to_owned()],
        None => {
            let overview: Overview = api.json(api.request(Method::GET, "/overview")).await?;
            overview
                .projects
                .into_iter()
                .filter(|p| p.uncondensed_sessions > 0)
                .map(|p| p.summary.name)
                .collect()
        }
    };
    for project in projects {
        println!("Project {project}:");
        if let Err(error) = run_condense(api, &project, None, false, model, tally).await {
            eprintln!("Project {project}: failed: {error:#}");
            tally.notes.push(format!("{project}: failed: {error:#}"));
        }
    }
    Ok(())
}

/// Handles a link from the web interface: runs the request in a child process whose output goes
/// to the log file, then shows how it ended.
async fn run_open(api: &Api, link: &str) -> anyhow::Result<()> {
    let id = handler::parse_link(link)?;
    let log = handler::log_path()?;
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .with_context(|| format!("cannot open {}", log.display()))?;
    std::io::Write::write_all(
        &mut file,
        format!("\n== {} condense request {id}\n", Utc::now().to_rfc3339()).as_bytes(),
    )?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["condense", "--request", &id.to_string()])
        .stdout(file.try_clone()?)
        .stderr(file)
        .status()
        .context("cannot start the condense run")?;
    let request: Option<CondenseRequest> = api
        .json_optional(api.request(Method::GET, &format!("/condense/requests/{id}")))
        .await?;
    let (summary, body) = match request {
        Some(r) if status.success() => (
            "Condensing done".to_owned(),
            format!("{} session(s), {} new entr(ies)", r.sessions, r.entries),
        ),
        _ => (
            "Condensing failed".to_owned(),
            handler::last_error(&std::fs::read_to_string(&log).unwrap_or_default())
                .unwrap_or_else(|| "see the log".to_owned()),
        ),
    };
    handler::notify(&summary, &format!("{body}\nLog: {}", log.display()));
    if !status.success() {
        bail!("{summary}: {body} (log: {})", log.display());
    }
    println!("{summary}: {body}");
    Ok(())
}

/// Condenses the sessions of a project that have new parts, oldest first.
async fn run_condense(
    api: &Api,
    project: &str,
    only: Option<&str>,
    dry_run: bool,
    model: &condense::Model,
    tally: &mut Tally,
) -> anyhow::Result<()> {
    let mut sessions: Vec<PendingSession> = api
        .json(
            api.request(Method::GET, "/sessions")
                .query(&[("project", project)]),
        )
        .await?;
    if let Some(only) = only {
        sessions.retain(|s| s.id.starts_with(only));
        if sessions.is_empty() {
            bail!("no session of {project} starting with `{only}` has anything to condense");
        }
    }
    if sessions.is_empty() {
        println!("Nothing to condense for {project}.");
        return Ok(());
    }

    let projects = worktime::projects_dir().context("cannot find the home directory")?;
    let mut cost = 0.0;
    let run = uuid::Uuid::now_v7().to_string();
    for session in &sessions {
        let short: String = session.id.chars().take(8).collect();
        if !dry_run && !claim_session(api, &session.id, &run).await? {
            println!("Session {short}: another run condenses it right now, skipped.");
            continue;
        }
        let outcome =
            condense_session(api, project, session, &projects, dry_run, model, &mut cost).await;
        if !dry_run {
            release_session(api, &session.id, &run).await;
        }
        match outcome {
            Ok(SessionOutcome::Condensed(entries)) => {
                if !dry_run {
                    tally.sessions += 1;
                    tally.entries += entries;
                }
            }
            Ok(SessionOutcome::Unchanged) => {}
            Ok(SessionOutcome::Skipped(reason)) => {
                println!("Session {short}: {reason}, skipped.");
                // Running sessions of other machines show up here all the time; only ended
                // ones are worth a note.
                if session.ended_at.is_some() {
                    tally.notes.push(format!(
                        "{project} {short}: {reason}; `agent-memory condense --project {project} \
                         --session {short} --discard` sets it aside"
                    ));
                }
            }
            Err(error) => {
                eprintln!("Session {short}: failed: {error:#}");
                tally
                    .notes
                    .push(format!("{project} {short}: failed: {error:#}"));
            }
        }
    }
    if cost > 0.0 {
        println!("Model cost as reported: ${cost:.4}.");
    }
    Ok(())
}

/// Percent-encodes everything but unreserved characters, for one segment of a URL path.
fn path_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// An entry path for a URL: every segment encoded, the slashes between them kept.
fn entry_url_path(path: &str) -> String {
    path.split('/')
        .map(path_segment)
        .collect::<Vec<_>>()
        .join("/")
}

enum SessionOutcome {
    /// Condensed new parts; the number of entries saved.
    Condensed(i32),
    /// Nothing new to condense.
    Unchanged,
    /// Left alone, with the reason.
    Skipped(String),
}

/// Condenses the new parts of one session. Progress is recorded after every chunk, so that a
/// failure later on does not repeat the work already done.
async fn condense_session(
    api: &Api,
    project: &str,
    session: &PendingSession,
    projects: &Path,
    dry_run: bool,
    model: &condense::Model,
    cost: &mut f64,
) -> anyhow::Result<SessionOutcome> {
    let short: String = session.id.chars().take(8).collect();
    let Some(given) = session.transcript_path.as_deref().map(PathBuf::from) else {
        return Ok(SessionOutcome::Skipped("no transcript recorded".into()));
    };
    if !given.exists() {
        return Ok(SessionOutcome::Skipped(
            "transcript not on this machine".into(),
        ));
    }
    let Some(path) = worktime::transcript_inside(projects, &given) else {
        return Ok(SessionOutcome::Skipped(format!(
            "transcript {} is not inside {}",
            given.display(),
            projects.display()
        )));
    };
    let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let offset = usize::try_from(session.condensed_bytes).unwrap_or(0);
    if bytes.len() <= offset {
        return Ok(SessionOutcome::Unchanged);
    }
    let (part, end) = condense::new_part(&bytes, offset);
    let messages = condense::conversation(part);
    let length: usize = messages.iter().map(|m| m.chars().count()).sum();
    // A short rest of a running session waits for more; the rest of a finished one is the last
    // word of the session and is condensed however short it is.
    let wait_for_more = session.ended_at.is_none() && length < condense::MIN_CONVERSATION_CHARS;
    if messages.is_empty() || wait_for_more {
        println!("Session {short}: nothing new to condense.");
        // A running session may still add to this part; only a finished one is closed.
        if !dry_run && session.ended_at.is_some() {
            mark_condensed(
                api,
                &session.id,
                i64::try_from(end).unwrap_or(i64::MAX),
                bytes.len(),
            )
            .await?;
        }
        return Ok(SessionOutcome::Unchanged);
    }

    let record_path = condense::session_path(session);
    let mut parts = Vec::new();
    for (messages, chunk_end) in condense::chunks(part, offset, condense::MAX_PART_CHARS) {
        let texts = condense::split_parts(&messages, condense::MAX_PART_CHARS);
        let last = texts.len().saturating_sub(1);
        for (index, text) in texts.into_iter().enumerate() {
            parts.push((text, (index == last).then_some(chunk_end)));
        }
    }
    let mut saved = 0;
    let count = parts.len();
    for (index, (text, chunk_end)) in parts.into_iter().enumerate() {
        let existing: Vec<EntrySummary> = api
            .json(
                api.request(Method::GET, "/entries")
                    .query(&[("project", project)]),
            )
            .await?;
        let previous: Option<Entry> = api
            .json_optional(api.request(
                Method::GET,
                &format!("/entries/{}", entry_url_path(&record_path)),
            ))
            .await?;
        let previous = previous.map(|e| format!("{}\n\n{}", e.summary, e.body));
        let input = condense::model_input(
            project,
            &existing,
            previous.as_deref(),
            &text,
            index + 1,
            count,
        );
        eprintln!(
            "Session {short}: condensing part {} of {} with {}…",
            index + 1,
            count,
            model.name
        );
        let call = model.clone();
        let (condensed, call_cost) =
            tokio::task::spawn_blocking(move || call.condense(&input)).await??;
        *cost += call_cost.unwrap_or_default();

        let plan = condense::plan(project, &record_path, condensed, &existing);
        for warning in &plan.warnings {
            eprintln!("  note: {warning}");
        }
        for mut request in plan.requests {
            if request.kind != Kind::Session && existing.iter().any(|e| e.path == request.path) {
                let stored: Option<Entry> = api
                    .json_optional(api.request(
                        Method::GET,
                        &format!("/entries/{}", entry_url_path(&request.path)),
                    ))
                    .await?;
                if let Some(stored) = stored {
                    let today = Utc::now().format("%Y-%m-%d").to_string();
                    request = condense::merge_into_existing(&stored, request, &record_path, &today);
                }
            }
            if dry_run {
                println!(
                    "  would save {} ({}): {}",
                    request.path, request.kind, request.summary
                );
                continue;
            }
            let entry: Entry = api
                .json(api.request(Method::PUT, "/entries").json(&request))
                .await?;
            println!(
                "  saved {} (version {}): {}",
                entry.path, entry.version, entry.summary
            );
            saved += 1;
        }
        if let Some(chunk_end) = chunk_end
            && !dry_run
        {
            mark_condensed(
                api,
                &session.id,
                i64::try_from(chunk_end).unwrap_or(i64::MAX),
                bytes.len(),
            )
            .await?;
        }
    }
    Ok(SessionOutcome::Condensed(saved))
}

/// Reserves a session for this run. False if another run condenses it right now; a server that
/// does not know reservations lets every run go ahead.
async fn claim_session(api: &Api, id: &str, run: &str) -> anyhow::Result<bool> {
    let response = api
        .request(
            Method::POST,
            &format!("/sessions/{}/claim", path_segment(id)),
        )
        .json(&agent_memory_core::ClaimRequest {
            run: run.to_owned(),
        })
        .send()
        .await?;
    match response.status() {
        StatusCode::CONFLICT => Ok(false),
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => Ok(true),
        status if status.is_success() => Ok(true),
        status => bail!("cannot reserve session {id} ({status})"),
    }
}

async fn release_session(api: &Api, id: &str, run: &str) {
    let _ = api
        .request(
            Method::DELETE,
            &format!("/sessions/{}/claim", path_segment(id)),
        )
        .json(&agent_memory_core::ClaimRequest {
            run: run.to_owned(),
        })
        .send()
        .await;
}

async fn mark_condensed(
    api: &Api,
    id: &str,
    bytes: i64,
    transcript_bytes: usize,
) -> anyhow::Result<()> {
    api.send(
        api.request(
            Method::POST,
            &format!("/sessions/{}/condensed", path_segment(id)),
        )
        .json(&agent_memory_core::CondensedRequest {
            bytes,
            transcript_bytes: i64::try_from(transcript_bytes).ok(),
        }),
    )
    .await?;
    Ok(())
}

fn current_project_of(dir: &Path) -> anyhow::Result<String> {
    if let Ok(project) = std::env::var("AGENT_MEMORY_PROJECT") {
        return Ok(project);
    }
    project::detect(dir).context("cannot derive a project name; use --project")
}

async fn run_code(api: &Api, command: &CodeCommand) -> anyhow::Result<()> {
    let text = match command {
        CodeCommand::Search {
            query,
            project,
            limit,
        } => {
            let project = current_project(project.clone())?;
            let mut params = vec![("query", query.join(" "))];
            if let Some(limit) = limit {
                params.push(("limit", limit.to_string()));
            }
            let hits: Vec<CodeHit> = api
                .json(
                    api.request(
                        Method::GET,
                        &format!("/graphs/{}/search", path_segment(&project)),
                    )
                    .query(&params),
                )
                .await?;
            hits_to_markdown(&hits)
        }
        CodeCommand::File { path, project } => {
            let project = current_project(project.clone())?;
            let context: FileContext = api
                .json(
                    api.request(
                        Method::GET,
                        &format!("/graphs/{}/file", path_segment(&project)),
                    )
                    .query(&[("path", path)]),
                )
                .await?;
            context.to_markdown()
        }
        CodeCommand::Neighbors {
            node,
            direction,
            project,
        } => {
            let project = current_project(project.clone())?;
            let neighbors: Neighbors = api
                .json(
                    api.request(
                        Method::GET,
                        &format!("/graphs/{}/neighbors", path_segment(&project)),
                    )
                    .query(&[("node", node), ("direction", direction)]),
                )
                .await?;
            neighbors.to_markdown()
        }
        CodeCommand::Path { from, to, project } => {
            let project = current_project(project.clone())?;
            let path: CodePath = api
                .json(
                    api.request(
                        Method::GET,
                        &format!("/graphs/{}/path", path_segment(&project)),
                    )
                    .query(&[("from", from), ("to", to)]),
                )
                .await?;
            path.to_markdown()
        }
        CodeCommand::Impact {
            node,
            depth,
            project,
        } => {
            let project = current_project(project.clone())?;
            let mut params = vec![("node", node.clone())];
            if let Some(depth) = depth {
                params.push(("depth", depth.to_string()));
            }
            let impact: Impact = api
                .json(
                    api.request(
                        Method::GET,
                        &format!("/graphs/{}/impact", path_segment(&project)),
                    )
                    .query(&params),
                )
                .await?;
            impact.to_markdown()
        }
    };
    print!("{text}");
    Ok(())
}

async fn run_hook(cli: &Cli, hook: &HookCommand) -> anyhow::Result<()> {
    let input: HookInput = {
        let text = read_stdin()?;
        if text.trim().is_empty() {
            HookInput::default()
        } else {
            serde_json::from_str(&text).context("cannot parse hook payload")?
        }
    };
    let dir = match &input.cwd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()?,
    };
    if matches!(hook, HookCommand::StatusLine) {
        let project = std::env::var("AGENT_MEMORY_PROJECT")
            .ok()
            .or_else(|| project::detect(&dir));
        let tokens = input
            .transcript_path
            .as_deref()
            .and_then(|path| clear_hint::context_tokens(Path::new(path)));
        println!(
            "{}",
            clear_hint::status_line(
                project.as_deref(),
                input.model.as_ref().and_then(|m| m.display_name.as_deref()),
                tokens,
                clear_hint::threshold(),
            )
        );
        return Ok(());
    }
    let project = match std::env::var("AGENT_MEMORY_PROJECT") {
        Ok(project) => project,
        Err(_) => project::detect(&dir).context("cannot derive a project name")?,
    };
    let api = Api::new(cli, HOOK_TIMEOUT)?;
    let deadline = tokio::time::Instant::now() + HOOK_TIMEOUT;

    let (agent, kind) = match hook {
        HookCommand::SessionStart { agent } => (agent, SessionEventKind::Start),
        HookCommand::SessionEnd { agent } => (agent, SessionEventKind::End),
        HookCommand::StatusLine => return Ok(()),
        HookCommand::Stop => {
            return match tokio::time::timeout_at(deadline, stop_hook(&api, &project, &dir, &input))
                .await
            {
                Ok(result) => result,
                Err(_) => {
                    eprintln!(
                        "agent-memory: {}",
                        out_of_time("the stop check was skipped")
                    );
                    Ok(())
                }
            };
        }
    };
    if let Some(session_id) = &input.session_id {
        let event = SessionEvent {
            session_id: session_id.clone(),
            project: project.clone(),
            agent: agent.clone(),
            event: kind,
            transcript_path: input.transcript_path.clone(),
            transcript_bytes: input
                .transcript_path
                .as_deref()
                .and_then(|path| std::fs::metadata(path).ok())
                .and_then(|meta| i64::try_from(meta.len()).ok()),
            reason: input.reason.clone().or_else(|| input.source.clone()),
        };
        let recorded = tokio::time::timeout_at(
            deadline,
            api.send(api.request(Method::POST, "/sessions").json(&event)),
        )
        .await;
        match recorded {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => eprintln!("agent-memory: cannot record session: {error:#}"),
            Err(_) => eprintln!(
                "agent-memory: {}",
                out_of_time("the session was not recorded")
            ),
        }
    }
    if kind == SessionEventKind::Start {
        let briefing = tokio::time::timeout_at(
            deadline,
            api.text(api.request(Method::GET, &format!("/context/{}", path_segment(&project)))),
        )
        .await;
        let Ok(briefing) = briefing else {
            println!(
                "agent-memory: {} Call the `context` tool with project `{project}` to get it.",
                out_of_time("no briefing this time.")
            );
            return Ok(());
        };
        print!("{}", briefing?);
        if let Some(session_id) = &input.session_id {
            println!("\nSession id: `{session_id}` (pass it as `session` to the task list tools).");
        }
        match tokio::time::timeout_at(deadline, sync_skills(&api, &dir, &project)).await {
            Ok(Ok(notes)) => {
                for note in notes {
                    println!("{note}");
                }
            }
            Ok(Err(error)) => eprintln!("agent-memory: cannot sync skills: {error:#}"),
            Err(_) => println!(
                "\nagent-memory: {}",
                out_of_time("skills were not synced; the next session start tries again.")
            ),
        }
        match tokio::time::timeout_at(deadline, sync_graph(&api, &dir, &project)).await {
            Ok(Ok(notes)) => {
                for note in notes {
                    println!("{note}");
                }
            }
            Ok(Err(error)) => eprintln!("agent-memory: cannot sync code graph: {error:#}"),
            Err(_) => println!(
                "\nagent-memory: {}",
                out_of_time("the code graph was not synced; `agent-memory graph push` uploads it.")
            ),
        }
    }
    Ok(())
}

/// Blocks the agent from stopping while a list it works on has tasks ready. An agent that
/// stops again without any progress since the last block may stop, so a stuck agent is not
/// sent round in circles.
async fn stop_hook(api: &Api, project: &str, dir: &Path, input: &HookInput) -> anyhow::Result<()> {
    let Some(session_id) = &input.session_id else {
        return Ok(());
    };
    let check: StopCheck = api
        .json(
            api.request(
                Method::GET,
                &format!("/stop-check/{}", path_segment(project)),
            )
            .query(&[("session", session_id)]),
        )
        .await?;
    let marker = stop_marker(session_id);
    let last: Option<i64> = marker
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.trim().parse().ok());
    let Some(reason) = check.reason.as_deref() else {
        return clear_hint_for(api, project, dir, session_id, input).await;
    };
    if !should_block(input.stop_hook_active, last, check.progress) {
        return clear_hint_for(api, project, dir, session_id, input).await;
    }
    let saved = marker.as_ref().is_some_and(|path| {
        path.parent()
            .is_none_or(|dir| std::fs::create_dir_all(dir).is_ok())
            && std::fs::write(path, check.progress.to_string()).is_ok()
    });
    // Without a record of the progress it would send the agent back again and again.
    if !saved && input.stop_hook_active {
        return Ok(());
    }
    println!(
        "{}",
        serde_json::json!({"decision": "block", "reason": reason})
    );
    Ok(())
}

/// Shows the user a hint to clear the conversation when the session reached a good point for it,
/// once per commit.
async fn clear_hint_for(
    api: &Api,
    project: &str,
    dir: &Path,
    session_id: &str,
    input: &HookInput,
) -> anyhow::Result<()> {
    let threshold = clear_hint::threshold();
    let Some(tokens) = input
        .transcript_path
        .as_deref()
        .and_then(|path| clear_hint::context_tokens(Path::new(path)))
    else {
        return Ok(());
    };
    if threshold == 0 || tokens < threshold {
        return Ok(());
    }
    let Some(repository) = clear_hint::repository(dir) else {
        return Ok(());
    };
    let marker = clear_hint::marker(session_id);
    let hinted_at = marker
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| text.trim().to_owned());
    let state_saved_at = match api
        .json::<Entry>(api.request(Method::GET, &format!("/state/{}", path_segment(project))))
        .await
    {
        Ok(state) => Some(state.updated_at),
        Err(_) => None,
    };
    let situation = clear_hint::Situation {
        tokens,
        threshold,
        repository,
        hinted_at,
        state_saved_at,
    };
    let Some(text) = clear_hint::hint(&situation) else {
        return Ok(());
    };
    if let Some(path) = &marker {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, &situation.repository.head);
    }
    println!("{}", serde_json::json!({ "systemMessage": text }));
    Ok(())
}

/// A hook ran out of its time budget.
fn out_of_time(what: &str) -> String {
    format!(
        "the server did not answer within {} s, {what}",
        HOOK_TIMEOUT.as_secs()
    )
}

/// Whether to keep the agent working: not when it was already sent back once and nothing
/// moved since.
fn should_block(already_continued: bool, last_progress: Option<i64>, progress: i64) -> bool {
    !(already_continued && last_progress == Some(progress))
}

fn stop_marker(session_id: &str) -> Option<PathBuf> {
    let name: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    (!name.is_empty())
        .then(dirs::cache_dir)
        .flatten()
        .map(|dir| dir.join("agent-memory").join("stop").join(name))
}

async fn run_tasks(api: &Api, command: &TasksCommand) -> anyhow::Result<()> {
    match command {
        TasksCommand::List { project, closed } => {
            let project = current_project(project.clone())?;
            let lists: Vec<TaskListSummary> = api
                .json(
                    api.request(
                        Method::GET,
                        &format!("/task-lists/{}", path_segment(&project)),
                    )
                    .query(&[("closed", closed)]),
                )
                .await?;
            if lists.is_empty() {
                println!("No task lists in {project}.");
            }
            for list in lists {
                println!("{}", list.line());
            }
        }
        TasksCommand::Show { list, project } => {
            let project = current_project(project.clone())?;
            let detail: TaskListDetail = api
                .json(api.request(
                    Method::GET,
                    &format!(
                        "/task-lists/{}/{}",
                        path_segment(&project),
                        path_segment(list)
                    ),
                ))
                .await?;
            print!("{}", detail.to_markdown());
        }
        TasksCommand::Create { project } => {
            let project = current_project(project.clone())?;
            let mut value: serde_json::Value = serde_json::from_str(&read_stdin()?)
                .context("expected a task list as JSON on stdin")?;
            let Some(fields) = value.as_object_mut() else {
                bail!(
                    "expected a task list as a JSON object on stdin, like {{\"name\": …, \"tasks\": […]}}"
                );
            };
            fields.insert("project".into(), serde_json::Value::String(project.clone()));
            let request: CreateTaskList =
                serde_json::from_value(value).context("not a valid task list")?;
            let detail: TaskListDetail = api
                .json(
                    api.request(
                        Method::POST,
                        &format!("/task-lists/{}", path_segment(&project)),
                    )
                    .json(&request),
                )
                .await?;
            print!("{}", detail.to_markdown());
        }
        TasksCommand::Answer {
            list,
            task,
            answer,
            project,
        } => {
            let project = current_project(project.clone())?;
            let task: Task = api
                .json(
                    api.request(
                        Method::POST,
                        &format!(
                            "/task-lists/{}/{}/tasks/{}/answer",
                            path_segment(&project),
                            path_segment(list),
                            path_segment(task)
                        ),
                    )
                    .json(&serde_json::json!({"answer": answer.join(" ")})),
                )
                .await?;
            println!("{} is open again with your answer.", task.label());
        }
        TasksCommand::Close { list, project } => {
            let project = current_project(project.clone())?;
            let report: serde_json::Value = api
                .json(api.request(
                    Method::POST,
                    &format!(
                        "/task-lists/{}/{}/close",
                        path_segment(&project),
                        path_segment(list)
                    ),
                ))
                .await?;
            println!("{}", report["report"].as_str().unwrap_or_default());
        }
    }
    Ok(())
}

/// Uploads the local graph if the server has another commit, and says when the graph lags
/// behind the checked-out code.
/// Scope of a skill folder given on the command line: the project whose `.claude/skills` holds
/// it, or global.
fn skill_scope(dir: &Path, global: bool, project: Option<&str>) -> anyhow::Result<Option<String>> {
    if global {
        return Ok(None);
    }
    if let Some(project) = project {
        return Ok(Some(project.to_owned()));
    }
    let Some(root) = project::repo_root(dir) else {
        return Ok(None);
    };
    let inside = dir.canonicalize()?.starts_with(
        skills::project_root(&root)
            .canonicalize()
            .unwrap_or_default(),
    );
    Ok(if inside {
        Some(current_project_of(&root)?)
    } else {
        None
    })
}

async fn run_skills(api: &Api, command: &SkillsCommand) -> anyhow::Result<()> {
    match command {
        SkillsCommand::Push {
            dir,
            global,
            project,
            force,
        } => {
            let dir = dir
                .canonicalize()
                .with_context(|| format!("cannot open {}", dir.display()))?;
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .context("the skill folder needs a name")?;
            let scope = skill_scope(&dir, *global, project.as_deref())?;
            let base_version = skills::read_marker(&dir)
                .filter(|m| !force && m.name == name && m.project == scope)
                .map(|m| m.version);
            let (files, left_out) = skills::read_folder_reporting(&dir)?;
            for item in &left_out {
                eprintln!("left out: {item}");
            }
            let request = SaveSkill {
                project: scope.clone(),
                name,
                files,
                base_version,
            };
            let saved: SavedSkill = api
                .json(api.request(Method::PUT, "/skills").json(&request))
                .await?;
            skills::mark(&dir, &saved.skill)?;
            if scope.is_some()
                && let Some(root) = project::repo_root(&dir)
                && dir.parent() == skills::project_root(&root).canonicalize().ok().as_deref()
                && let Some(exclude) = project::exclude_file(&root)
            {
                skills::exclude_from_git(&exclude, &saved.skill.name)?;
            }
            let place = scope.as_deref().unwrap_or("global");
            if saved.changed {
                println!(
                    "Saved skill {} ({place}) as version {}",
                    saved.skill.name, saved.skill.version
                );
            } else {
                println!(
                    "Skill {} ({place}) is unchanged (version {})",
                    saved.skill.name, saved.skill.version
                );
            }
        }
        SkillsCommand::List { project } => {
            let project = current_project(project.clone()).ok();
            let mut request = api.request(Method::GET, "/skills");
            if let Some(project) = &project {
                request = request.query(&[("project", project)]);
            }
            let list: Vec<SkillSummary> = api.json(request).await?;
            if list.is_empty() {
                println!("No skills.");
            }
            for skill in list {
                println!("{}", skill.line());
            }
        }
        SkillsCommand::Sync => {
            let dir = std::env::current_dir()?;
            let project = current_project_of(&dir).ok();
            let notes = sync_skills(api, &dir, project.as_deref().unwrap_or_default()).await?;
            if notes.is_empty() {
                println!("Skills are up to date.");
            }
            for note in notes {
                println!("{}", note.trim_start());
            }
        }
        SkillsCommand::Remove {
            name,
            global,
            project,
        } => {
            let path = if *global {
                format!("/skills/global/{}", path_segment(name))
            } else {
                let project = current_project(project.clone())?;
                format!(
                    "/skills/project/{}/{}",
                    path_segment(&project),
                    path_segment(name)
                )
            };
            api.send(api.request(Method::DELETE, &path)).await?;
            println!("Removed skill {name}; its folders go at the next sync.");
        }
    }
    Ok(())
}

/// Brings global skills and those of the project to disk and reports what changed or was left
/// alone. Without a repository only global skills are synced.
async fn sync_skills(api: &Api, dir: &Path, project: &str) -> anyhow::Result<Vec<String>> {
    let repo = project::repo_root(dir).filter(|_| !project.is_empty());
    let mut request = api.request(Method::GET, "/skills");
    if repo.is_some() {
        request = request.query(&[("project", project)]);
    }
    let remote: Vec<SkillSummary> = api.json(request).await?;
    let mut scopes = Vec::new();
    if let Some(root) = skills::global_root() {
        scopes.push((root, None));
    }
    if let Some(repo) = &repo {
        scopes.push((skills::project_root(repo), Some(project)));
    }

    let mut done = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();
    for (root, scope) in scopes {
        let steps = match skills::plan(&root, &remote, scope) {
            Ok(steps) => steps,
            Err(error) => {
                failed.push(format!("- {}: {error:#}", root.display()));
                continue;
            }
        };
        for step in steps {
            let name = step.name().to_owned();
            match apply_skill_step(api, &root, scope, repo.as_deref(), step).await {
                Ok(SkillOutcome::Done(note)) => done.push(note),
                Ok(SkillOutcome::Skipped(reason)) => skipped.push(format!("- `{name}`: {reason}")),
                Err(error) => failed.push(format!("- `{name}`: {error:#}")),
            }
        }
    }
    let mut notes = Vec::new();
    if !done.is_empty() {
        notes.push(format!("\nSkills synced: {}.", done.join(", ")));
    }
    if !skipped.is_empty() {
        notes.push(format!("\nSkills left alone:\n{}", skipped.join("\n")));
    }
    if !failed.is_empty() {
        notes.push(format!(
            "\nSkills that could not be synced:\n{}",
            failed.join("\n")
        ));
    }
    Ok(notes)
}

enum SkillOutcome {
    Done(String),
    Skipped(String),
}

/// Carries out one step of the skill sync; a failure affects only this skill.
async fn apply_skill_step(
    api: &Api,
    root: &Path,
    scope: Option<&str>,
    repo: Option<&Path>,
    step: skills::Step,
) -> anyhow::Result<SkillOutcome> {
    match step {
        skills::Step::Install { name } | skills::Step::Update { name, .. } => {
            let path = match scope {
                None => format!("/skills/global/{}", path_segment(&name)),
                Some(project) => format!(
                    "/skills/project/{}/{}",
                    path_segment(project),
                    path_segment(&name)
                ),
            };
            let skill: Skill = api.json(api.request(Method::GET, &path)).await?;
            skills::install(root, &skill)?;
            if let (Some(repo), Some(_)) = (repo, scope)
                && let Some(exclude) = project::exclude_file(repo)
            {
                skills::exclude_from_git(&exclude, &name)?;
            }
            Ok(SkillOutcome::Done(format!(
                "`{name}` version {}",
                skill.version
            )))
        }
        skills::Step::Remove { name } => {
            skills::uninstall(root, &name)?;
            Ok(SkillOutcome::Done(format!("`{name}` removed")))
        }
        skills::Step::Skip { reason, .. } => Ok(SkillOutcome::Skipped(reason)),
    }
}

async fn sync_graph(api: &Api, dir: &Path, project: &str) -> anyhow::Result<Vec<String>> {
    let Some((root, bytes, commit)) = read_graph(dir)? else {
        return Ok(Vec::new());
    };
    let mut notes = Vec::new();
    let server: Option<GraphStatus> = api
        .json_optional(api.request(Method::GET, &format!("/graphs/{}", path_segment(project))))
        .await?;
    match server.as_ref().map(|s| s.commit.as_str()) {
        Some(stored) if stored == commit => {}
        // Another checkout may have uploaded a newer graph; only a successor replaces it.
        Some(stored) if !project::is_ancestor(&root, stored, &commit) => notes.push(format!(
            "\nThe server keeps the code graph of commit {}; the local one ({}) does not \
             follow it, so it was not uploaded.",
            short_commit(stored),
            short_commit(&commit)
        )),
        _ => {
            let status = api.upload_graph(project, bytes).await?;
            notes.push(format!(
                "\nUploaded the local code graph. {}",
                status.summary_line()
            ));
        }
    }
    if let Some(head) = project::head(&root)
        && head != commit
    {
        let relation = if project::is_ancestor(&root, &commit, &head) {
            project::commits_between(&root, &commit, &head)
                .map_or_else(|| "newer".to_owned(), |n| format!("{n} commit(s) newer"))
        } else if project::is_ancestor(&root, &head, &commit) {
            project::commits_between(&root, &head, &commit).map_or_else(
                || "older than the graph".to_owned(),
                |n| format!("{n} commit(s) older than the graph"),
            )
        } else {
            "on another line of history".to_owned()
        };
        notes.push(format!(
            "Note: the code graph was built from commit {}, the checkout is at {} ({relation}). \
             Graphify rebuilds it on the next commit.",
            short_commit(&commit),
            short_commit(&head)
        ));
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(super::path_segment("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(super::path_segment("BUG#12/x?y"), "BUG%2312%2Fx%3Fy");
        assert_eq!(super::path_segment("ä"), "%C3%A4");
        assert_eq!(
            super::entry_url_path("app/facts/a b#c"),
            "app/facts/a%20b%23c"
        );
    }

    use super::*;

    #[test]
    fn stop_hook_lets_a_stuck_agent_go() {
        // First stop: always sent back.
        assert!(should_block(false, None, 7));
        // Sent back before, and something moved since: sent back again.
        assert!(should_block(true, Some(7), 9));
        // Sent back before and nothing moved: the agent may stop.
        assert!(!should_block(true, Some(9), 9));
        // A new turn after the user spoke starts fresh.
        assert!(should_block(false, Some(9), 9));
    }

    #[test]
    fn stop_marker_uses_a_safe_file_name() {
        let path = stop_marker("../d3db3e22-43bb").unwrap();
        assert!(path.ends_with("agent-memory/stop/d3db3e22-43bb"));
        assert!(stop_marker("../").is_none());
    }
}
