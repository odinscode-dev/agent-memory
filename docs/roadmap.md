# Release history and open work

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
