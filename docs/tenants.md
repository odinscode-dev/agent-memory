# Tenants and additional users

One server can hold the memory of several people. Each person, or each group that shares its memory, is a **tenant**. Every client token belongs to exactly one tenant, and the server binds every request to the tenant of its token. No request names a tenant; a token cannot reach another tenant's data.

## What is separate and what is shared

| Separate per tenant | Shared by everyone on the server |
| --- | --- |
| Projects, entries, versions and relations | The server process, its database and backups |
| Working states and session records | The embedding service and its CPU and memory |
| Task lists, tasks, logs and questions | The graph indexing queue and its time window |
| Skills, project and global alike | Server configuration such as `AGENT_MEMORY_INDEX_WINDOW` |
| Code graphs and their search index | The list of clients and tenants, visible to admins |
| Condensation requests | |

Names are unique within a tenant. Two tenants can both have a project `app` with an entry `app/decisions/db`; each sees only its own. "Global" skills are global across the projects of one tenant, not across tenants.

Client names are unique across the server, so that `client remove <name>` is unambiguous. Pick names that say whose machine it is, such as `alex-laptop`.

The operator of the server can read the database. Tenants protect users from each other's agents and from each other in the web interface. They do not protect them from the person who runs the server.

## Roles

| Role | May |
| --- | --- |
| `member` | Work with the data of its own tenant: MCP, CLI, hooks and the web interface. |
| `admin` | Everything a member may do, and manage tenants and clients, see the client list of all tenants and use the search probe. An admin never sees another tenant's content. |

The role belongs to the client, not to the tenant. A user can have an admin token on one machine and member tokens elsewhere.

## Managing tenants and clients

On the server, use the server binary. With the [Compose example](compose.yaml), prefix each command with `docker compose -f docs/compose.yaml exec -T server`.

```bash
agent-memory-server tenant add alex
agent-memory-server tenant list
agent-memory-server client add alex-laptop --tenant alex             # role member
agent-memory-server client add ops-desktop --tenant ops --role admin
agent-memory-server client list
agent-memory-server client remove alex-laptop
agent-memory-server tenant remove alex
```

`client add` prints the token once. Only a hash is stored, so a lost token cannot be recovered; remove the client and add a new one. Removing a client also ends its browser sessions. A tenant can only be removed when it has no clients and no data left. With one of its clients, delete its projects (for example from the project cockpit in the web interface) and its global skills first, then remove its clients and finally the tenant.

Admins can do the same in the web interface under **Verwaltung** (`/administration`): create and remove tenants and clients and copy a new token while it is shown. An admin cannot remove the client it is signed in with.

On a server upgraded from a version without tenants, all existing data and clients belong to the initial tenant `odin`, and existing clients become admins.

## Setting up another user

The steps below set up a second person, here called Alex, on a running server.

### 1. Create the tenant and the client (admin)

```bash
docker compose -f docs/compose.yaml exec -T server agent-memory-server tenant add alex
docker compose -f docs/compose.yaml exec -T server agent-memory-server client add alex-laptop --tenant alex
```

Or use **Verwaltung** in the web interface. Pass the token to Alex through a channel that does not keep it, such as a password manager share or in person. Do not send it by e-mail or chat, and do not put it in a ticket or a repository.

### 2. Install the CLI (Alex)

Alex needs the Rust toolchain of the workspace and a checkout of this repository:

```bash
cargo install --locked --path crates/cli
```

### 3. Sign in (Alex)

```bash
agent-memory login --url https://memory.example.com
# paste the token, then press Ctrl-D
```

`login` checks the token against the server and only then stores the URL and token in the user's configuration directory. It answers with the client, tenant and role, for example ``Signed in as client `alex-laptop` of tenant `alex` (member)``. If it reports that the server did not accept the token, nothing is saved; the token was mistyped or the client has been removed.

```bash
agent-memory health
```

### 4. Register the MCP server in Claude Code (Alex)

Keep the token in the shell environment, for example from a local secret store, and register the endpoint once:

```bash
export AGENT_MEMORY_TOKEN=...   # from your secret store
claude mcp add-json --scope user agent-memory \
  '{"type":"http","url":"https://memory.example.com/mcp","headers":{"Authorization":"Bearer ${AGENT_MEMORY_TOKEN}"}}'
```

Start Claude Code from a shell where `AGENT_MEMORY_TOKEN` is set.

### 5. Install the hooks (Alex)

Merge the hook configuration from [Claude Code hooks](interfaces.md#claude-code-hooks) into `~/.claude/settings.json`. The hooks use the token stored by `login`, so they work in the tenant of that token without further setup.

### 6. Check

In any Git repository, start Claude Code; the session-start briefing appears for the project of that repository. Then save and read back a first entry:

```bash
project=$(agent-memory project)
agent-memory remember "$project/notes/first" --kind note --summary 'First entry of this tenant.'
agent-memory context
```

Alex can also sign in to the web interface with the same token. The header shows the client and the tenant. Alex sees only the projects of tenant `alex`.

### Ticket commands

`agent-memory ticket` talks to YouTrack directly and keeps its configuration and time measurements on the local machine. Nothing of it is stored on the memory server. Each user runs `agent-memory ticket setup` with their own YouTrack token if they want to use it.
