---
description: Condense the sessions of this project into agent-memory entries
allowed-tools: Bash(agent-memory condense:*)
---

Condense the sessions of the current project into memory entries:

1. Update the working state with `set_state` first, so that it reflects this session.
2. Run `agent-memory condense $ARGUMENTS` with Bash. It condenses every session of the project
   with new parts, the current one included, and saves the entries at once.
3. Report briefly which entries were saved, any notes the command printed, and the cost.
   Do not repeat the entries in full.
