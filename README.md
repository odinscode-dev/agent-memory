<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo.svg" alt="Layered pages with an orange index tab" width="104" height="104">
  </picture>
</p>

<h1 align="center">agent-memory</h1>
<p align="center">Persistent project memory for Claude Code.</p>
<p align="center">
  <a href="https://github.com/odinscode-dev/agent-memory/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/odinscode-dev/agent-memory/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: Apache 2.0" src="https://img.shields.io/badge/license-Apache%202.0-006ce0"></a>
  <a href="Cargo.toml"><img alt="Rust edition 2024" src="https://img.shields.io/badge/rust-edition%202024-fa6f00?logo=rust&logoColor=white"></a>
</p>

When you reopen a repository, Claude Code can pick up the last working state, the decisions that still apply and the tasks you left open. Each decision has a stable path. You can read its rationale, see previous versions or record what replaced it.

The agent chooses what to save. A self-hosted Rust server versions Markdown entries in PostgreSQL and combines keyword and vector search. BGE-M3 generates embeddings. If you ask for a session summary, the CLI reads the transcript on your machine and invokes Claude through your local account.

## What carries over

| What you need next time | What to save |
| --- | --- |
| The reason you chose a storage engine | A decision with a one-line summary, rationale and links to related entries or code |
| Where to resume tomorrow | A working state with the current goal, next step and files in progress |
| A sequence of changes to finish | A task list with dependencies, acceptance criteria and questions for you |
| A procedure you want Claude to reuse | A versioned skill folder that the start hook installs locally |
| The code behind a decision | A Graphify snapshot searchable by symbol, file, dependency or meaning |

## Where the data lives

```mermaid
flowchart LR
  subgraph Local["Developer machine"]
    A["Claude Code"]
    C["CLI and session hooks"]
    T["Local transcript"]
    A -->|hook event| C
    T -->|on demand| C
  end
  A <-->|MCP over HTTP| S["Rust server"]
  C <-->|REST| S
  W["Web interface"] <-->|REST| S
  S <-->|entries, vectors, versions| P[("PostgreSQL + pgvector")]
  S <-->|text chunks / embeddings| E["BGE-M3"]
```

## Quick start

From a checkout, you need Docker Compose and the Rust toolchain specified in the workspace. The example binds the server to loopback. Keep the same database password for the lifetime of the database volume. The following commands use Bash.

```bash
read -rsp 'Database password (hexadecimal): ' MEMORY_DB_PASSWORD; echo
export MEMORY_DB_PASSWORD
docker compose -f docs/compose.yaml up -d
cargo install --locked --path crates/cli
```

On the first start, the embedding service downloads BGE-M3. Wait for it to report ready in `docker compose -f docs/compose.yaml logs embeddings` before writing or searching entries. If the server image is unavailable, build it from this checkout and repeat the Compose command.

```bash
docker build -t ghcr.io/odinscode-dev/agent-memory-server:main .
```

Create a tenant for yourself and an admin client in it, pass its credential to the CLI and register the HTTP endpoint with Claude Code. Run Claude from a shell with `AGENT_MEMORY_TOKEN` set. Keep the credential in your local secret store for future shells.

```bash
docker compose -f docs/compose.yaml exec -T server agent-memory-server tenant add me
AGENT_MEMORY_TOKEN=$(docker compose -f docs/compose.yaml exec -T server agent-memory-server client add workstation --tenant me --role admin)
export AGENT_MEMORY_TOKEN
printf '%s\n' "$AGENT_MEMORY_TOKEN" | agent-memory login --url http://127.0.0.1:7600
agent-memory health
claude mcp add-json --scope user agent-memory '{"type":"http","url":"http://127.0.0.1:7600/mcp","headers":{"Authorization":"Bearer ${AGENT_MEMORY_TOKEN}"}}'
```

`login` confirms the client, tenant and role of the token. Install the [session hooks](docs/interfaces.md#claude-code-hooks) for automatic briefings. In a repository, try saving a decision and reading it back. The briefing includes its summary.

```bash
project=$(agent-memory project)
agent-memory remember "$project/decisions/migrations" --kind decision \
  --summary 'Apply database migrations at server startup.' \
  --body 'A fresh checkout should start against an empty database.'
agent-memory context
```

```mermaid
sequenceDiagram
    participant A as Current session
    participant M as Project memory
    participant B as Next session
    A->>M: Save a decision and update working state
    B->>M: SessionStart requests a briefing
    M-->>B: Working state and current summaries
    B->>M: Read the decision by path
    M-->>B: Full rationale and related entries
```

## Reference

| Guide | Contents |
| --- | --- |
| [Architecture](docs/architecture.md) | Data model, versioning, search and graph indexing |
| [Working with memory](docs/workflows.md) | Session summaries, working state, tasks and skills |
| [Interfaces](docs/interfaces.md) | REST routes, MCP tools and Claude Code hook configuration |
| [Operations](docs/operations.md) | Containers, authentication, web interface and resource limits |
| [Tenants and additional users](docs/tenants.md) | Several users on one server, roles, and setting up another user |
| [Development](docs/development.md) | Workspace, local database, tests, web build and ticket CLI |
| [Roadmap](docs/roadmap.md) | Release history and open work |

Distributed under the [Apache License 2.0](LICENSE). See [NOTICE](NOTICE) for bundled components.
