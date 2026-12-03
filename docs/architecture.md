# Architecture

The CLI and MCP tools address the same project data. The Rust server handles concurrent writes in PostgreSQL transactions. Entry text is Markdown. Fields used for filtering, sorting and indexing have SQL types. Free-form metadata such as source links and tool-specific attributes lives in JSONB.

## Storage

| Table | Contents |
| --- | --- |
| `entries` | UUID v7, unique path, project, kind, summary, optional overview, Markdown body, tags, expiry, extra metadata, author, timestamps and version |
| `entry_versions` | Append-only snapshots of earlier versions, including their author and change time |
| `chunks` | Ordered Markdown sections with a 1,024-dimensional BGE-M3 embedding and a generated German full-text search vector |
| `relations` | Directed, typed references between entries |

A path such as `sample/decisions/database` identifies an entry. A text prefix index supports lookups below `sample/decisions/`. Kinds are `decision`, `rule`, `fact`, `note`, `session`, `state` and `skill`. The versioned skill distribution service also stores whole folders. Markdown with frontmatter is the intended file interchange format. The CLI currently materializes skill folders with `skills sync`. See the [schema migrations](../crates/server/migrations).

An entry has three reading levels. A search returns its one-line summary, an overview gives a paragraph of context, and the body holds the full record. To write, the agent sends a path, kind, text, tags and optional relations. The server archives the previous revision, splits the body into Markdown chunks, obtains embeddings and indexes the chunks.

## What counts as current

A decision, rule, fact or note stays current until it expires or a current entry supersedes it. Stable preferences fit in rules. The developer's current focus belongs in working state. Use an external, source-reviewed knowledge base for findings that need evidence and long-term verification.

| Relation | Meaning |
| --- | --- |
| `supersedes` | Hides the target from current search and briefings while the replacement applies. Cycles are rejected. |
| `extends` | Adds information to the target. |
| `derived_from` | Identifies the source, such as a session summary. |
| `relates_to` | Associates entries without changing their validity. |

Targets must exist. MCP and REST accept relations with `remember`. The CLI exposes `--supersedes`, `--extends`, `--derived-from` and `--relates-to`. Saving adds to existing relations. Reading shows both directions. The catalog and version endpoints expose historical entries.

## Retrieval

Search merges rankings from pgvector cosine distance (`<=>`) and PostgreSQL full-text matches (`@@`, German dictionary). Keyword matches qualify independently. The default maximum vector distance is 0.55, equivalent to a cosine similarity of at least 0.45. This cutoff applies to entries, skills and code symbols. The recorded BGE-M3 calibration placed relevant examples at or below 0.516 and irrelevant examples at or above 0.590. Use the search probe with queries from your own corpus when adjusting `AGENT_MEMORY_VECTOR_MAX_DISTANCE` (greater than 0, at most 2).

Filtered HNSW queries use `hnsw.iterative_scan = strict_order` (pgvector 0.8 or later) so project filters can continue scanning for matches. Read individual entries by path for context and full details.

## Code graphs

Run `agent-memory graph push` in a repository. The CLI invokes `graphify update` to build a graph locally from syntax trees, then uploads `graph.json` with its commit. Use `--no-build` to upload the existing file. If Graphify is unavailable, the CLI can use an existing graph. Install the builder with `uv tool install graphifyy`.

PostgreSQL stores nodes and edges. Breadth-first traversal supports path and impact queries. Identifier search works after upload, semantic search as embeddings become available. Unchanged nodes retain their vectors. A fully indexed, unchanged upload can become `ready` immediately.

The scheduler checks queued graphs every minute. Work normally runs between midnight and 08:00 in Europe/Berlin. Closing the window returns unfinished work to `queued`. Run `agent-memory graph index` to index through the window boundary. Restarting the process interrupts that run. Use `graph status` to inspect progress.

Interactive requests take priority. Background indexing starts a batch of eight nodes only after a quiet period of at least 1.5 seconds and while no interactive request is active. A new interactive request may wait for a batch already in flight (about two seconds in the recorded deployment).

The start hook compares the local and uploaded graph commits before uploading a newer local graph. A stale checkout cannot overwrite a newer graph through this hook. The briefing reports known differences between checkout and graph. Direct code queries operate on the uploaded snapshot. Use `remember --code-ref` to associate an entry with a repository file or symbol. File context then includes both structure and the relevant decisions. The CLI exposes `code search`, `file`, `neighbors`, `path` and `impact` through one server for multiple repositories.
