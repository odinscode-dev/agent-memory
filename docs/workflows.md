# Working with memory

## Resume a project

Use working state for a short handoff. Record the current goal, completed work, next steps, open questions and files in progress. The agent writes it directly at a checkpoint, before condensation or when work stops. Each update replaces `<project>/state` and preserves the previous version. State expires after 14 days without an update. The next session receives the timestamped handoff before the project summary.

Closing a window or shutting down a machine can interrupt a session. The start and end hooks record the session ID, project, transcript path, byte count and timestamp. The transcript file survives context compaction. At the next start the briefing flags finished sessions with unprocessed content. You decide when to summarize them.

## Condense a session

Run `agent-memory condense` in a repository. Use `--project <name>` to select another project, `--session <id>` to select one session, `--dry-run` to preview or `--model <name>` to override the default, Haiku. To use `/merken` in Claude Code, copy the [command file](../claude/commands/merken.md) to `~/.claude/commands/`.

1. The CLI asks for sessions with new content. It reads each transcript locally from its saved byte offset. Accepted paths are under `~/.claude/projects` or `$CLAUDE_CONFIG_DIR/projects`.
2. The CLI keeps user and assistant text, limits tool calls to 200 characters and results to 300, and drops reasoning, subagent and administrative records. It redacts recognized token prefixes and bearer credentials. Inputs over 400,000 characters are processed in parts.
3. For each part the CLI invokes `claude -p --model haiku` with a JSON schema, tools and MCP disabled, hooks disabled and session persistence off. The model receives existing entry summaries and the previous session note so it can identify duplicates and replacements. This step uses the developer's Claude account.
4. The CLI validates kinds, names and relation targets. It saves a session entry under `<project>/sessions/<date>-<id>`, writes decisions, rules, facts or notes with all three reading levels, and links them to the session with `derived_from`. It checkpoints the transcript offset after each part. Contributions to existing entries from a different session are dated additions that preserve the summary, metadata and original text. A replacement gets a new entry with `supersedes`.

If a part fails, other sessions can still complete. Web requests report failed and skipped sessions. A finished session stays pending until the recorded transcript size is covered, including when it ends during processing. A running session can be condensed if its local transcript has grown. Only finished pending sessions count in the start briefing. The sessions page condenses a single session with its own button. If the transcript is on another machine, you can discard the session there, after a confirmation, or with `agent-memory condense --session <id> --discard`. A discarded session comes back with "Zurückholen" on the sessions page or `agent-memory condense --session <id> --restore`.

In one recorded run a transcript of just over 2 MB took about 90 seconds. Claude reported a cost of roughly USD 0.01–0.02. Timing and cost depend on the input, model and account.

### Start condensation from the web interface

On a Linux desktop, run `agent-memory setup url-handler`. It installs `~/.local/share/applications/agent-memory-handler.desktop` and registers the `agent-memory://` scheme with `xdg-mime`. Use `--remove` to unregister. Sign in with `agent-memory login` on that machine.

The web interface creates a request for one project or all projects with pending sessions, then opens `agent-memory://condense?request=<id>`. The handler accepts the single `condense` action and a single request parameter. It invokes the installed CLI's `open` command, which starts `condense --request <id>` using local credentials. The link carries only the request ID. The server must have a waiting request created by an authenticated client.

A request expires after ten minutes waiting for a worker. A worker claims it once, reports a heartbeat every five minutes and publishes session and entry counts with notes or a failure reason. It retries the final report up to four times. After 30 minutes of silence the server marks a running request failed. The CLI writes output to `~/.local/state/agent-memory/condense.log` and sends a desktop notification via `notify-send`.

## Task lists

A project owns each list. Give it a unique name, title, description and rules for unattended work. Autopilot defaults to on. Each task carries a stable `ref` (an issue ID or generated `T<n>`), title, body, acceptance criteria and dependencies expressed as refs. The start briefing includes progress, the next task and a session ID to pass to the tools.

| Action | Result |
| --- | --- |
| `next_task` | Returns the task held by this session, otherwise claims the next available task whose dependencies are complete. Includes list instructions on first use, after edits and on resumption. |
| `note_task` | Records progress and renews the two-hour lease. Another session may claim an expired lease. |
| `finish_task` | Accepts `done` with a result and one piece of evidence per criterion, `needs_input` with a question, or `failed` with a reason. Independent tasks can proceed while a question waits. |
| `answer_task` | Reopens a parked task with the answer. |
| `close_task_list` | Produces a report with results, notes and time per task. |

Active time accumulates between actions of the holding session up to 15 minutes apart. Claims, repeated requests, progress notes, stop-hook turns and completion count. Reassignment preserves recorded time. The ticket CLI books time separately from local transcripts.

The stop hook prompts the same session to continue while it holds a task or has claimable work in an autopilot list it worked on. It allows a stop when only questions remain, no task is ready, or a previous reminder produced no progress. The CLI also offers `tasks list|show|create|answer|close`. Creation reads JSON from standard input.

## Skills

A skill is a folder containing a `SKILL.md` with `name` and `description` in its frontmatter. It may include scripts, references and binary assets. Save a procedure once you know how to repeat it. New file content creates a version in `skill_versions`. Saving identical files leaves the version unchanged. The server rejects a stale `base_version`.

Global skills sync to `~/.claude/skills/<name>/`. Project skills sync to `<repo>/.claude/skills/<name>/` and enter `.git/info/exclude`. A project skill takes precedence over a global one with the same name when using `read_skill`.

The start hook writes new and updated skills and tracks each managed folder with a version and checksum in `.agent-memory.json`. It skips unmanaged folders. Local edits are preserved and the briefing shows how to upload them. Withdrawing a skill removes its unchanged managed folder on the next sync. The briefing lists global and project descriptions up to 250 characters each and 3,000 characters total. Overflow points to `skill_search`, including for MCP-only clients.

Both CLI and server enforce 200 files and 1 MiB per skill. Paths must be relative and cannot contain `..` or the directories `.git`, `node_modules`, `__pycache__` or `target`. Push reads symlinked files and reports skipped tool directories and directory symlinks.

Use `agent-memory skills push <folder> [--global|--project] [--force]`, `skills list`, `skills sync` or `skills remove <name> [--global]`. Push infers project scope under the repository's `.claude/skills` directory and global scope elsewhere. After manually merging local and remote changes, `--force` can upload against a newer stored version.
