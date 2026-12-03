# Development

The Rust 2024 workspace targets stable Rust. The minimum compiler version is declared in [Cargo.toml](../Cargo.toml).

| Directory | Package | Responsibility |
| --- | --- | --- |
| `crates/core` | `agent-memory-core` | Shared types for entries, relations, tasks and skills |
| `crates/server` | `agent-memory-server` | HTTP, MCP, database migrations, search and indexing |
| `crates/cli` | `agent-memory` | Terminal commands, local transcript processing and agent hooks |
| `web` | Angular application | Project and task management with Carbide NG components |

The server uses axum 0.8 on Tokio and Tower. The workspace adds libraries as the implementation needs them.

| Purpose | Libraries |
| --- | --- |
| HTTP routing and middleware | `axum`, `tower-http` for tracing, timeouts and size limits |
| MCP transport | `rmcp` SDK with Streamable HTTP |
| Storage | `sqlx` for checked SQL and migrations, `pgvector` for embeddings |
| HTTP clients and arguments | `reqwest` for embeddings and CLI requests, `clap` for command parsing |
| Markdown | `text-splitter` and `gray_matter` for chunks and frontmatter |
| Types, diagnostics and time | `serde`, `schemars`, `thiserror`, `anyhow`, `tracing`, UUID v7 and `chrono` |
| Credentials and CLI config | `sha2`, `rand`, `hex`, `dirs` and `toml` |

Queries use SQL directly. PostgreSQL handles full-text and vector indexes. Background scheduling runs in the server process.

## Build and test

Start the local development database with `docker compose -f compose.dev.yml up -d`. It exposes PostgreSQL 18 with pgvector on loopback port 5434. Set `DATABASE_URL` to the connection URI from the [development configuration](../compose.dev.yml) in your shell or a local, untracked environment file. Each `#[sqlx::test]` gets a separate database. The committed `.sqlx/` metadata supports offline compilation. After editing a checked query, run `cargo sqlx prepare --workspace` with sqlx-cli and include the updated metadata.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
AGENT_MEMORY_DATABASE_URL="$DATABASE_URL" cargo run -p agent-memory-server -- serve --hashing-embeddings
```

Migrations run at startup. The development flag uses deterministic hash vectors, also used in tests. For semantic retrieval, omit it and set `AGENT_MEMORY_EMBEDDINGS_URL` to the BGE-M3 service.

For the web client use Node 22 and pnpm. From `web/`, run `pnpm install --frozen-lockfile` and `pnpm exec ng build`. Carbide NG packages come from npm. Output goes to `web/dist/agent-memory/browser` relative to the repository. For live development bind the server to port 7601 and run `pnpm start` from `web/`. The development proxy forwards API calls. The test `web_application_is_served_for_unclaimed_paths` covers client-side routes and detects collisions with API paths.

## CLI configuration

`agent-memory login --url <URL>` reads the token from standard input and writes the Linux config to `~/.config/agent-memory/config.toml` with mode 0600. Set `AGENT_MEMORY_URL` or `AGENT_MEMORY_TOKEN` to override connection settings. `AGENT_MEMORY_PROJECT` overrides the inferred project name. Otherwise `agent-memory project` prints the lowercase repository name. A worktree shares its main repository's project. A submodule has its own.

Use `remember`, `read`, `search`, `context`, `state show|set` and `forget` to manage entries and working state.

## Optional YouTrack integration

The ticket commands call YouTrack directly. Configure the service with `agent-memory ticket setup --url https://youtrack.example.com --map sample=APP`. The command reads the credential from standard input and saves it in the `[tickets]` section of the CLI config. Environment overrides are `AGENT_MEMORY_TICKET_URL` and `AGENT_MEMORY_TICKET_TOKEN`.

| Command after `agent-memory ticket` | Effect |
| --- | --- |
| `new --title <title> [--body <text>] [--start]` | Creates an issue in the mapped project. Use `--body -` for standard input. Prints the issue ID even if the subsequent start fails. |
| `start <ID>` | Sets In Progress and records the start in `~/.local/state/agent-memory/tickets`. Repeating it preserves the first start and reports other active issues. |
| `done <ID> [--text <text>]` | Books time on the local calendar date before setting Done. Use `--type` to override the default work type (`Entwicklung`), or `--minutes` or `--since` to override the measurement. Readback failure produces a warning. |
| `show <ID>` | Displays state, booked time and the current measurement. |

The measurement uses user and assistant messages in local Claude Code JSONL transcripts. Gaps of up to 15 minutes count. Overlapping sessions count once. Previously booked windows recorded in `booked.jsonl` are excluded for 30 days. Time is rounded to five minutes with a five-minute minimum. If there is no measured activity, `done` asks for explicit minutes.
