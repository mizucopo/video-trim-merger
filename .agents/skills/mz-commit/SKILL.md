---
name: mz-commit
description: Commit only the requested changes, including staged-only requests. Stop before push or PR creation.
---

# Commit only

Read the [repository instructions](../../../AGENTS.md) and follow the [commit guide](../../../docs/agents/commits.md) for scope, message, staging, verification and failure handling.

Accept only one optional mode. Reject other inputs before mutation.

- `stage` (default) uses the ordinary commit procedure. Record newly staged paths.
- `no-stage` uses the staged-only procedure. Leave the index untouched before committing, including partially staged files.

Report newly staged paths or none. Return `nothing to commit` only for a successfully verified empty staged diff. Otherwise report the verified SHA, subject and remaining changes. On failure report the operation and state and stop. Return control to the caller without pushing or creating a PR.
