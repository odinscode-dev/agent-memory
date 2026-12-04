# Interfaces

## HTTP access

Use a bearer credential with the API. The web interface uses a session cookie. Cookie-authenticated writes to protected routes also require the `x-agent-memory` header. The health endpoint, sign-in flow and web assets are public. Every other request works in the tenant of its client; paths and project names never cross tenants (see [Tenants and additional users](tenants.md)). MCP accepts loopback hosts by default. Configure additional hosts with `AGENT_MEMORY_ALLOWED_HOSTS`.

### Entries, projects and sessions

| Method and route | Operation |
| --- | --- |
| `GET /health` | Public liveness check. |
| `PUT /entries` | Create an entry or save a revision, optionally adding relations. |
| `GET /entries?project=` | List summaries of current decisions, rules, facts and notes for a project. |
| `GET /entries/{path}`, `DELETE /entries/{path}` | Read an entry or expire it. |
| `GET /search?query=&project=&kind=&limit=` | Search current entries by meaning and keywords. |
| `DELETE /project-data/{project}?confirm={project}` | Delete a project and its entries, lists, sessions, skills and graph. The confirmation must match the name. Also available in the cockpit and via `agent-memory project delete <name> --confirm <name>`. |
| `POST`/`DELETE /sessions/{id}/claim` | Claim a session for condensation (30-minute lease) or release it. |
| `GET /context/{project}` | Read the project briefing as Markdown. |
| `GET /state/{project}`, `PUT /state/{project}` | Read or replace the project working state. |
| `POST /sessions` | Record a session start or end. The first reporting client owns the session. Other clients receive 403. IDs may contain letters, digits, hyphens, underscores and periods. |
| `GET /sessions?project=` | List sessions with potentially unprocessed content. |
| `POST /sessions/{id}/condensed` | Record processed `bytes` and total `transcript_bytes`. Only the owning client may update the offset. |
| `POST /sessions/{id}/discard` | Discard a session from pending condensation. |
| `POST /sessions/{id}/restore` | Take a discarded session back; it is pending again while it has parts not condensed. |

### Code graphs

| Method and route | Operation |
| --- | --- |
| `PUT /graphs/{project}` | Upload a Graphify graph (up to 64 MB). Outside the indexing window it enters the queue. |
| `GET /graphs/{project}` | Read the indexed commit, node count, outstanding embeddings and status (`queued`, `indexing`, `ready` or `failed`). |
| `POST /graphs/{project}/index` | Start indexing immediately, including outside the scheduled window. |
| `GET /graphs/{project}/search\|file\|neighbors\|path\|impact` | Search symbols, inspect a file or its neighbors, find a path or trace impact. |
| `GET /graphs/{project}/map?kind=&prefix=&limit=` | Return nodes and edges for visualization. Filter by comma-separated kinds and file prefix. Returns up to 5,000 highly connected nodes by default, configurable up to 20,000. Check `truncated` for omission. |

### Task lists

| Method and route | Operation |
| --- | --- |
| `GET /task-lists/{project}?closed=`, `POST /task-lists/{project}` | List project task lists or create one. |
| `GET /task-lists/{project}/{name}` | Read a list, its tasks, activity log or closing report. |
| `PATCH /task-lists/{project}/{name}` | Edit an open list's `title`, `description` or `rules`. The log records an `edited` event. |
| `POST /task-lists/{project}/{name}/tasks` | Append tasks to the list. |
| `POST /task-lists/{project}/{name}/tasks/{ref}/finish\|answer` | Finish a task or answer its pending question. |
| `POST /task-lists/{project}/{name}/note\|close` | Append a log note or close the list and generate its report. |
| `POST /next-task/{project}` | Claim the next eligible task with `list` and `session`. |
| `GET /stop-check/{project}?session=` | Check whether the session may stop. |

### Skills

| Method and route | Operation |
| --- | --- |
| `GET /skills?project=`, `PUT /skills` | List global and project skills or save a skill version. |
| `GET /skills/search?query=&project=` | Search skill descriptions and content by meaning and keywords. |
| `GET\|DELETE /skills/global/{name}`, `GET\|DELETE /skills/project/{project}/{name}` | Read a skill and its files or withdraw it from distribution. |
| `GET /skills/{global\|project/{project}}/{name}/versions` | List versions, current first. |
| `GET …/versions/{version}` | Read one version and its files. |
| `POST …/versions/{version}/restore` | Restore an older version as a new revision. |

### Web sessions and administration

| Method and route | Operation |
| --- | --- |
| `POST /auth/login`, `POST /auth/logout` | Sign in with a client token or sign out. Browser session cookie `am_session` lasts 30 days. |
| `GET /auth/me` | Identify the signed-in client with its `tenant` and `role`. |
| `GET /projects` | List projects with current entry counts, open lists and last activity. |
| `GET /overview` | Get project state, open lists, pending sessions, questions, failed tasks and active tasks. |
| `GET /cockpit/{project}` | Read a project dashboard with state, pending items, counts by kind, upcoming expiry, task times by list, skills, sessions, graph status and recent entries. |
| `POST /condense/requests` | Request condensation for one `project` or omit it for all projects with pending sessions. With `session` only that session is condensed; its project is taken from the session. An unclaimed request expires after ten minutes. |
| `GET /condense/requests?project=` / `GET /condense/requests/{id}` | List recent requests (a project filter also includes requests for all projects) or read one request, its status, sessions, entries and errors. |
| `POST /condense/requests/{id}/status` | Claim a waiting request with `running`, send `alive` heartbeats, or complete with `done` and `sessions`, `entries`, `note`, or `failed` and `error`. After the claim only the claimant can update it. A 30-minute silence marks it failed. |
| `GET /catalog/{project}?kind=&status=` | Browse entries by kind and status. Status accepts `current` (default), `superseded`, `expired` or `all`. |
| `GET /versions/{path}` | Read entry history, current version first. |
| `GET /session-history/{project}` | Read the last 200 sessions and their condensation state. |
| `GET /admin/clients` | List clients of all tenants with tenant, role, creation time, last use and open browser sessions. Admins only, like every `/admin` route. |
| `POST /admin/clients` | Create a client from `name`, `tenant` and `role`; the response carries its `token`, shown only this once. |
| `DELETE /admin/clients/{name}` | Remove a client and its browser sessions. The calling client cannot remove itself. |
| `GET /admin/tenants`, `POST /admin/tenants` | List tenants with their number of clients, or create one from `name`. |
| `DELETE /admin/tenants/{name}` | Remove a tenant without clients and data; otherwise 409. |
| `GET /admin/probe?project=&query=` | Inspect nearest current entries with raw cosine distances, keyword hits and the configured cutoff. |
| `POST /relations`, `DELETE /relations` | Add or remove a typed relation with `from`, `kind` and `to` between existing entries. |

## MCP

The server exposes Streamable HTTP at `/mcp`. The following tool names are stable identifiers for a client configuration or agent instruction.

| Area | Tools |
| --- | --- |
| Memory | `context`, `search`, `read`, `remember`, `set_state`, `forget` |
| Code graph | `code_search`, `code_context`, `code_neighbors`, `code_path`, `code_impact` |
| Planning | `create_task_list`, `add_tasks`, `task_lists`, `task_list_status`, `next_task`, `finish_task`, `note_task`, `answer_task`, `close_task_list` |
| Skills | `skill_search`, `read_skill`, `save_skill` |

## Claude Code hooks

After CLI login, merge the following fields into your Claude Code user settings (`~/.claude/settings.json`). Keep any existing hooks for the same events. The CLI must be on the path visible to Claude Code.

```json
{
  "hooks": {
    "SessionStart": [
      {"hooks": [{"type": "command", "command": "agent-memory hook session-start"}]}
    ],
    "SessionEnd": [
      {"hooks": [{"type": "command", "command": "agent-memory hook session-end"}]}
    ],
    "Stop": [
      {"hooks": [{"type": "command", "command": "agent-memory hook stop"}]}
    ]
  }
}
```

Hooks read event JSON from standard input. Each invocation has a shared three-second budget for server requests and exits with status zero. The start hook emits the session ID and briefing, syncs skills and checks graph freshness. If it times out, it reports missing information and can direct the agent to call `context`. The end hook records session metadata. The stop hook checks planner state and allows a stop on timeout. If it cannot persist its cache, it sends the agent back at most once.

The stop hook estimates context size from the last request in the transcript. Above `AGENT_MEMORY_CLEAR_HINT_TOKENS` (default 150,000, zero disables), a clean checkout and no waiting task can trigger one `/clear` reminder per commit. If the working state predates the last commit, the reminder suggests saving it first. To show project, model and context size in the Claude Code status line, use `agent-memory hook status-line` as its command. The indicator turns yellow at two thirds of the threshold and red above it.
