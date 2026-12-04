//! MCP tools for agents, served over Streamable HTTP.

use std::sync::Arc;

use agent_memory_core::code::{
    CodeSearchRequest, FileRequest, ImpactRequest, NodeRequest, PathRequest, hits_to_markdown,
};
use agent_memory_core::skills::SaveSkill;
use agent_memory_core::tasks::{CreateTaskList, FinishTask, NewTask, TaskStatus};
use agent_memory_core::{Entry, RememberRequest, SearchRequest};
use axum::http::request::Parts;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::store::{Caller, Store};

const INSTRUCTIONS: &str = "Memory for coding agents. Call `context` with the project name at the \
start of work. Use `search` before deciding something that may have been decided before, and \
`read` for the full entry. Record decisions, rules and facts with `remember`: one self-contained \
thing per entry, a one-line summary, the reason in the body. Keep the working state current with \
`set_state` (goal, done, next steps, open questions) before you stop. For projects with a code \
graph: `code_search` finds code by meaning or name, `code_context` shows a file with its \
symbols, users and the entries about it, `code_impact` lists what depends on a node before you \
change it. Give entries about specific files `code_refs`. Task lists: `next_task` hands out \
the next task with what to do and when it is done; work on it, record the outcome with \
`finish_task`, then call `next_task` again without asking the user, until nothing is left. Pass \
the session id from the briefing as `session`. Skills: before a repeatable task, look for one \
with `skill_search`; when you have worked out how to do such a task, keep it with `save_skill` \
so that every agent gets it at the next session start.";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SkillSearchParams {
    /// What the skill should do, in natural language or keywords.
    pub query: String,
    /// Include the skills of this project besides the global ones.
    #[serde(default)]
    pub project: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadSkillParams {
    /// Name of the skill.
    pub name: String,
    /// Project whose skill to prefer; a global skill of the same name is used otherwise.
    #[serde(default)]
    pub project: Option<String>,
    /// A file of the skill other than `SKILL.md`, like `references/api.md`.
    #[serde(default)]
    pub file: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListParams {
    /// Project name.
    pub project: String,
    /// Name of the task list.
    pub list: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListsParams {
    /// Project name.
    pub project: String,
    /// Include closed lists.
    #[serde(default)]
    pub closed: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddTasksParams {
    /// Project name.
    pub project: String,
    /// Name of the task list.
    pub list: String,
    pub tasks: Vec<NewTask>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NextTaskParams {
    /// Project name.
    pub project: String,
    /// Name of the task list; may be left out if the project has one open list.
    #[serde(default)]
    pub list: Option<String>,
    /// The session id from the briefing. It ties the task to this session.
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FinishTaskParams {
    /// Project name.
    pub project: String,
    /// Name of the task list.
    pub list: String,
    /// Ref of the task, like `OCT-42` or `T3`.
    pub task: String,
    /// The session id from the briefing.
    #[serde(default)]
    pub session: Option<String>,
    /// `done`, `needs_input` or `failed`.
    pub status: TaskStatus,
    /// The question for the user (needs_input), the reason (failed) or a remark (done).
    #[serde(default)]
    pub note: String,
    /// What was done, in Markdown: changes, commits, results.
    #[serde(default)]
    pub result: String,
    /// One piece of evidence per criterion, in order.
    #[serde(default)]
    pub evidence: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NoteTaskParams {
    /// Project name.
    pub project: String,
    /// Name of the task list.
    pub list: String,
    /// Ref of the task the note is about, if any.
    #[serde(default)]
    pub task: Option<String>,
    pub text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnswerTaskParams {
    /// Project name.
    pub project: String,
    /// Name of the task list.
    pub list: String,
    /// Ref of the task.
    pub task: String,
    /// The user's answer, in their words.
    pub answer: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PathParams {
    /// Entry path, like `my-project/decisions/storage-engine`.
    pub path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectParams {
    /// Project name: lowercase letters, digits, `.`, `_` and `-`.
    pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetStateParams {
    /// Project name: lowercase letters, digits, `.`, `_` and `-`.
    pub project: String,
    /// Markdown: current goal, done, next steps, open questions, files in progress.
    pub text: String,
}

#[derive(Clone)]
pub struct MemoryServer {
    store: Store,
    tool_router: ToolRouter<Self>,
}

fn author(parts: &Parts) -> String {
    parts
        .extensions
        .get::<Caller>()
        .map_or_else(|| "unknown".to_owned(), |caller| caller.client.clone())
}

fn saved(entry: &Entry) -> String {
    format!("Saved `{}` (version {}).", entry.path, entry.version)
}

#[tool_router(router = tool_router)]
impl MemoryServer {
    /// The store of the caller's tenant. Every tool works through it, so that a call never sees
    /// another tenant's data, whichever MCP session it arrives on.
    fn scoped(&self, parts: &Parts) -> Result<Store, String> {
        parts
            .extensions
            .get::<Caller>()
            .map(|caller| self.store.in_tenant(caller.tenant))
            .ok_or_else(|| "not signed in".to_owned())
    }

    pub fn new(store: Store) -> Self {
        MemoryServer {
            store,
            tool_router: Self::tool_router()
                + Self::code_router()
                + Self::task_router()
                + Self::skill_router(),
        }
    }

    #[tool(
        description = "Briefing for a project: working state, then rules, decisions, facts and \
                       notes as one-liners. Call it at the start of work."
    )]
    async fn context(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<ProjectParams>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .context(&params.project)
            .await
            .map_err(|e| e.public_message())
    }

    #[tool(
        description = "Search current entries by meaning and keywords. Returns paths and \
                       one-line summaries; use `read` for the full text."
    )]
    async fn search(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<SearchRequest>,
    ) -> Result<String, String> {
        let hits = self
            .scoped(&parts)?
            .search(&request)
            .await
            .map_err(|e| e.public_message())?;
        if hits.is_empty() {
            return Ok("No matching entries.".to_owned());
        }
        Ok(hits
            .iter()
            .map(|hit| {
                format!(
                    "- `{}` ({}, {}): {}",
                    hit.path,
                    hit.kind,
                    hit.updated_at.format("%Y-%m-%d"),
                    hit.summary
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    #[tool(description = "Read one entry in full, including expired ones.")]
    async fn read(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<PathParams>,
    ) -> Result<String, String> {
        match self
            .scoped(&parts)?
            .read(&params.path)
            .await
            .map_err(|e| e.public_message())?
        {
            Some(entry) => Ok(entry.to_markdown()),
            None => Err(format!("not found: entry `{}`", params.path)),
        }
    }

    #[tool(
        description = "Create an entry or replace it with a new version (the old one is kept). \
                       Kinds: decision, fact, rule, note, skill, session. The working state has \
                       its own tool, `set_state`. Use `code_refs` for the files the entry is about. \
                       Set `relations` to other entries: `supersedes` when this entry replaces \
                       one (the old one leaves search and context while this one is current; \
                       replacing in a circle is refused), `extends`, `derived_from` or \
                       `relates_to`."
    )]
    async fn remember(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<RememberRequest>,
    ) -> Result<String, String> {
        let entry = self
            .scoped(&parts)?
            .remember(&author(&parts), request)
            .await
            .map_err(|e| e.public_message())?;
        Ok(saved(&entry))
    }

    #[tool(
        description = "Replace the working state of a project: where the work stands right now. \
                       It expires after 14 days without an update."
    )]
    async fn set_state(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<SetStateParams>,
    ) -> Result<String, String> {
        let entry = self
            .scoped(&parts)?
            .set_state(&author(&parts), &params.project, &params.text)
            .await
            .map_err(|e| e.public_message())?;
        Ok(saved(&entry))
    }

    #[tool(
        description = "Let an entry expire now because it is no longer true. It stays readable \
                       but leaves search and context."
    )]
    async fn forget(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<PathParams>,
    ) -> Result<String, String> {
        let entry = self
            .scoped(&parts)?
            .forget(&author(&parts), &params.path)
            .await
            .map_err(|e| e.public_message())?;
        Ok(format!("Forgot `{}`.", entry.path))
    }
}

#[tool_router(router = code_router)]
impl MemoryServer {
    #[tool(
        description = "Search the code graph of a project by meaning or identifier. Returns \
                       symbols with file and line."
    )]
    async fn code_search(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<CodeSearchRequest>,
    ) -> Result<String, String> {
        let status = self
            .scoped(&parts)?
            .graph_status(&request.project)
            .await
            .map_err(|e| e.public_message())?;
        let hits = self
            .scoped(&parts)?
            .code_search(&request)
            .await
            .map_err(|e| e.public_message())?;
        let header = status.map(|s| s.summary_line()).unwrap_or_default();
        Ok(format!("{header}\n\n{}", hits_to_markdown(&hits)))
    }

    #[tool(
        description = "A file of the code graph: its symbols, the files that use it and the \
                       memory entries about it. Read it before changing the file."
    )]
    async fn code_context(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<FileRequest>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .code_file(&request.project, &request.path)
            .await
            .map(|context| context.to_markdown())
            .map_err(|e| e.public_message())
    }

    #[tool(
        description = "Direct neighbors of a code node: what it contains, calls and imports, or \
                       what contains, calls and imports it."
    )]
    async fn code_neighbors(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<NodeRequest>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .code_neighbors(&request.project, &request.node, request.direction)
            .await
            .map(|neighbors| neighbors.to_markdown())
            .map_err(|e| e.public_message())
    }

    #[tool(description = "Shortest connection between two code nodes.")]
    async fn code_path(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<PathRequest>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .code_path(&request.project, &request.from, &request.to)
            .await
            .map(|path| path.to_markdown())
            .map_err(|e| e.public_message())
    }

    #[tool(
        description = "What depends on a code node (callers, importers, subclasses), including \
                       the users of everything a file or class contains. Use it before changing \
                       shared code."
    )]
    async fn code_impact(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<ImpactRequest>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .code_impact(&request.project, &request.node, request.depth)
            .await
            .map(|impact| impact.to_markdown())
            .map_err(|e| e.public_message())
    }
}

#[tool_router(router = task_router)]
impl MemoryServer {
    #[tool(
        description = "Create a task list for a project: many tasks, one description of what \
                       they are about and rules for what agents may do without asking. Give \
                       each task a `ref` (like a ticket id), `criteria` that must hold when it \
                       is done and `depends_on` refs where order matters."
    )]
    async fn create_task_list(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<CreateTaskList>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .create_task_list(&author(&parts), request)
            .await
            .map(|detail| detail.to_markdown())
            .map_err(|e| e.public_message())
    }

    #[tool(description = "Append tasks to an open task list.")]
    async fn add_tasks(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<AddTasksParams>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .add_tasks(&author(&parts), &params.project, &params.list, params.tasks)
            .await
            .map(|detail| detail.to_markdown())
            .map_err(|e| e.public_message())
    }

    #[tool(description = "The task lists of a project with their progress.")]
    async fn task_lists(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<ListsParams>,
    ) -> Result<String, String> {
        let lists = self
            .scoped(&parts)?
            .task_lists(&params.project, params.closed)
            .await
            .map_err(|e| e.public_message())?;
        if lists.is_empty() {
            return Ok(format!("No task lists in {}.", params.project));
        }
        Ok(lists
            .iter()
            .map(|list| list.line())
            .collect::<Vec<_>>()
            .join("\n"))
    }

    #[tool(
        description = "A task list with every task, its state and the latest log, or the \
                       report of a closed list."
    )]
    async fn task_list_status(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<ListParams>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .task_list(&params.project, &params.list)
            .await
            .map(|detail| detail.to_markdown())
            .map_err(|e| e.public_message())
    }

    #[tool(
        description = "Take the next task of a list: the one this session already holds, or \
                       the next whose dependencies are done. The first task of a session, a \
                       resumed task and the first task after the rules changed come with the \
                       list's description and rules. When nothing is left, it lists \
                       the questions waiting for the user."
    )]
    async fn next_task(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<NextTaskParams>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .next_task(
                &author(&parts),
                &params.project,
                params.list.as_deref(),
                params.session.as_deref(),
            )
            .await
            .map(|next| next.to_markdown())
            .map_err(|e| e.public_message())
    }

    #[tool(
        description = "Record how a task ended: `done` with the result and one piece of \
                       evidence per criterion; `needs_input` with the question for the user \
                       (the task is parked, go on with the next); `failed` with the reason. \
                       Then call `next_task` without asking."
    )]
    async fn finish_task(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FinishTaskParams>,
    ) -> Result<String, String> {
        let task = self
            .scoped(&parts)?
            .finish_task(
                &author(&parts),
                &params.project,
                &params.list,
                &params.task,
                params.session.as_deref(),
                FinishTask {
                    status: params.status,
                    note: params.note,
                    result: params.result,
                    evidence: params.evidence,
                },
            )
            .await
            .map_err(|e| e.public_message())?;
        let mut text = format!("{}: {}.", task.label(), task.status);
        if task.status == TaskStatus::Done {
            text.push_str(&format!(
                " Active about {} min. If the task is a ticket, book it with \
                 `agent-memory ticket done`, which measures the time from the transcripts.",
                (task.worked_seconds + 30) / 60
            ));
        }
        text.push_str(" Continue with `next_task`.");
        Ok(text)
    }

    #[tool(
        description = "Write a line into a task list's log, for example an intermediate result. \
                       It also keeps the task reserved for you."
    )]
    async fn note_task(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<NoteTaskParams>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .note_task(
                &author(&parts),
                &params.project,
                &params.list,
                params.task.as_deref(),
                &params.text,
            )
            .await
            .map(|()| "Noted.".to_owned())
            .map_err(|e| e.public_message())
    }

    #[tool(
        description = "Pass the user's answer to a task that waits for it (or failed); the task \
                       is open again and comes back with the answer."
    )]
    async fn answer_task(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<AnswerTaskParams>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .answer_task(
                &author(&parts),
                &params.project,
                &params.list,
                &params.task,
                &params.answer,
            )
            .await
            .map(|task| format!("{} is open again with the answer.", task.label()))
            .map_err(|e| e.public_message())
    }

    #[tool(
        description = "Close a task list and get its report: every task with outcome and \
                       worked time. Open tasks may remain; the report names them."
    )]
    async fn close_task_list(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<ListParams>,
    ) -> Result<String, String> {
        self.scoped(&parts)?
            .close_task_list(&author(&parts), &params.project, &params.list)
            .await
            .map_err(|e| e.public_message())
    }
}

#[tool_router(router = skill_router)]
impl MemoryServer {
    #[tool(
        description = "Find skills (instructions for repeatable tasks) by meaning or keywords, \
                       among the global ones and those of a project."
    )]
    async fn skill_search(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<SkillSearchParams>,
    ) -> Result<String, String> {
        let hits = self
            .scoped(&parts)?
            .search_skills(&params.query, params.project.as_deref(), None)
            .await
            .map_err(|e| e.public_message())?;
        if hits.is_empty() {
            return Ok("No matching skills.".to_owned());
        }
        Ok(hits
            .iter()
            .map(|skill| skill.line())
            .collect::<Vec<_>>()
            .join("\n"))
    }

    #[tool(
        description = "Read a skill: its `SKILL.md` and the list of its other files, or one of \
                       those files with `file`."
    )]
    async fn read_skill(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<ReadSkillParams>,
    ) -> Result<String, String> {
        let skill = self
            .scoped(&parts)?
            .read_skill(&params.name, params.project.as_deref(), true)
            .await
            .map_err(|e| e.public_message())?;
        match params.file {
            None => Ok(skill.to_markdown()),
            Some(path) => {
                let file = skill
                    .files
                    .iter()
                    .find(|f| f.path == path)
                    .ok_or_else(|| format!("skill `{}` has no file `{path}`", skill.name))?;
                if file.base64 {
                    Ok(format!(
                        "`{path}` is a binary file ({} bytes in base64).",
                        file.content.len()
                    ))
                } else {
                    Ok(file.content.clone())
                }
            }
        }
    }

    #[tool(
        description = "Save a skill as a new version: a folder name and all its files, \
                       `SKILL.md` with frontmatter `name` and `description` included. To change \
                       an existing skill, read it first and pass its version as `base_version`. \
                       Leave `project` out for a skill every project should get."
    )]
    async fn save_skill(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<SaveSkill>,
    ) -> Result<String, String> {
        let (skill, changed) = self
            .scoped(&parts)?
            .save_skill(&author(&parts), request)
            .await
            .map_err(|e| e.public_message())?;
        Ok(if changed {
            format!(
                "Saved skill `{}` as version {}. It reaches agents at their next session start \
                 (or now with `agent-memory skills sync`).",
                skill.name, skill.version
            )
        } else {
            format!(
                "Skill `{}` is unchanged (version {}).",
                skill.name, skill.version
            )
        })
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for MemoryServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "agent-memory",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

/// The MCP service and a function that closes its open streams.
pub fn service(
    store: Store,
    allowed_hosts: Vec<String>,
) -> (
    StreamableHttpService<MemoryServer, LocalSessionManager>,
    Box<dyn FnOnce() + Send>,
) {
    let mut config = StreamableHttpServerConfig::default();
    if !allowed_hosts.is_empty() {
        config = config.with_allowed_hosts(allowed_hosts);
    }
    let token = config.cancellation_token.clone();
    let service = StreamableHttpService::new(
        move || Ok(MemoryServer::new(store.clone())),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    (service, Box::new(move || token.cancel()))
}
