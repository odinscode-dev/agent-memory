# Release history and open work

## 0.3.0

Safer handling of sessions:

- Discarding a session on the sessions page asks for confirmation first.
- Each open session has its own condense button; condense requests take an optional `session`.
- Discarded sessions can be restored (`POST /sessions/{id}/restore`, "Zurückholen" on the sessions page, `agent-memory condense --session <id> --restore`); they count as open again.

Upgrading runs migration `0019_condense_request_session` at startup.

## 0.2.0

Several users on one server:

- Tenants separate projects, entries, working states, sessions, task lists, skills, code graphs and condensation requests. Every request works in the tenant of its client token; existing data moves to the initial tenant `odin`.
- Client roles `member` and `admin`. Admins manage tenants and clients through the server CLI (`tenant`, `client --tenant --role`), the `/admin` routes and the new administration page of the web interface.
- The web interface header shows client and tenant; admin pages and the search probe are hidden from members and refused by the server.
- `agent-memory login` checks the token and reports client, tenant and role.
- An isolation test suite calls every HTTP route and every MCP tool from a second tenant and fails when a route is added without a case.

Upgrading runs migration `0018_tenants` at startup. Existing clients become admins of tenant `odin`. Client names stay unique across the server.

## 0.1.0

First public release. It contains:

- Server, CLI and MCP for storing, searching and reading entries, with versions, relations and expiry.
- Working state, session-start briefings and session-end records for Claude Code.
- Graph uploads, code search and code references. The start hook recognizes a newer local graph and reports stale snapshots. Scheduled and manual indexing yield to interactive requests.
- On-demand condensation with Haiku, three levels of entry detail, the `/merken` command and briefing reminders, also triggered from the web interface through the local CLI.
- A task planner per project with dependencies, acceptance criteria and a stop hook. A run with Haiku exercised unattended progression and an explicit user stop after one task.
- Versioned skill storage, CLI management and start-hook distribution.
- A Carbide NG web interface: project cockpit, tasks, entries, skills, sessions, search diagnostics, code graph visualization and clients.
- Work-time tracking for tickets, project deletion and checkpoint reminders for `/clear`.

## Open work

A cross-encoder such as `bge-reranker-v2-m3` could rerank the best search results if retrieval quality warrants its memory cost. Graph indexing capacity also depends on the available hardware and interactive load. The original overnight planning estimate was approximately 100,000 nodes per eight-hour window.
