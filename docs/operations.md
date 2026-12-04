# Operations

Start the three services using the [Compose example](compose.yaml) and [quick start](../README.md#quick-start). It keeps the database and model cache in named volumes. Only the server port is published on the host.

| Service | Configuration |
| --- | --- |
| PostgreSQL | `pgvector/pgvector:pg18`. Set `AGENT_MEMORY_DATABASE_URL` on the server. Migrations run at startup. |
| Embeddings | Text Embeddings Inference CPU 1.9 with `BAAI/bge-m3` and `--auto-truncate`. Set `AGENT_MEMORY_EMBEDDINGS_URL` to its base URL. |
| Server | `ghcr.io/odinscode-dev/agent-memory-server:main`, port 7600. The image includes the compiled web interface. |

The [CI workflow](../.github/workflows/ci.yml) builds and tests the project before publishing the Linux amd64 image on eligible pushes. Tags include `main`, `sha-<short-commit>` and release tags matching `v*`. To build locally, use `docker build -t agent-memory-server .`. The Dockerfile accepts optional BuildKit secrets named `npmrc` and `ca` for an npm mirror or additional certificate authority. These mounts exist only during dependency installation.

Limit embedding resources for CPU deployments. The example uses two tokenization workers, a maximum batch of 4,096 tokens, two Rayon threads, two CPUs and 4 GB of memory. A previous deployment indexed about four nodes per second and processed 5,000 nodes in roughly 20 minutes. These figures describe that deployment.

## Client access

Every client belongs to a tenant and has the role `member` or `admin`. Run `docker compose -f docs/compose.yaml exec server agent-memory-server client add <name> --tenant <tenant>` to issue a credential; add `--role admin` for a client that manages tenants and clients. The server prints the token once. Use `client list` to inspect registered clients and `client remove <name>` to revoke one, and `tenant add`, `tenant list` and `tenant remove` for tenants. Enter a client token at the web interface to create a browser session in the client's tenant. The database stores a hash of the session identifier. [Tenants and additional users](tenants.md) explains what tenants separate and how to set up another user.

For access through a reverse proxy, configure HTTPS and include the public hostname in `AGENT_MEMORY_ALLOWED_HOSTS` (comma-separated). Forward MCP streams without buffering. For Caddy, set `flush_interval -1` in the reverse proxy configuration.

## Indexing and the web interface

Set `AGENT_MEMORY_INDEX_WINDOW` to a daily interval such as `00:00-08:00` (default) or `always` for unrestricted background indexing. `AGENT_MEMORY_TIMEZONE` defaults to `Europe/Berlin`. The [indexing guide](architecture.md#code-graphs) explains queue states and interactive priority.

The server serves the Angular build from `--web-dir` or `AGENT_MEMORY_WEB_DIR`. The image sets the path. Unclaimed application routes resolve to `index.html`, so direct links and browser reloads work.

| Page | What you can inspect or change |
| --- | --- |
| Overview | Answer pending questions, see active agents, project handoffs and list progress. A shared footer reports activity across pages. |
| Project cockpit | Inspect working state by section, counts, open lists and recent entries. Delete project data with name confirmation. |
| Task lists | Create and edit lists, answer questions, inspect active time and logs, close lists and read their reports. |
| Agent briefing | Compare the rendered briefing and the raw Markdown delivered to the agent. |
| Entries | Filter by kind or validity, search, compare revisions by line, correct or expire an entry, mark it superseded, add or remove relations. |
| Skills | Browse files by version, compare revisions and restore an earlier version. |
| Sessions | Inspect history and unprocessed transcripts, condense all or single sessions, discard unavailable sessions after a confirmation and restore discarded ones. |
| Code graph | Search the visual graph, inspect neighboring symbols and dependency impact in the sidebar. |
| Search probe | Compare raw cosine distances to the configured threshold and inspect keyword matches. Admins only. |
| Verwaltung | Create and remove tenants and clients, see every client's tenant, role, last use and browser sessions. A new token is shown once. Admins only. |

The header shows the signed-in client and its tenant. Every page shows only the data of that tenant.
