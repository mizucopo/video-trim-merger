---
name: mzz-apply-copier-pr
description: Update an existing mizucopo/repo-template consumer through PR and review Issues even when no PR was mentioned. For inspection or local application only use mz-apply-copier-template.
---

# Update a repo-template consumer

Accept no arguments. Update from trusted `mizucopo/repo-template` main into a PR targeting main. For inspection or local use only, follow [mz-apply-copier-template](../mz-apply-copier-template/SKILL.md) within that limit and stop. Template source changes are ordinary implementation.

Follow the [repository instructions](../../../AGENTS.md). Read each linked skill at its step from this repository and follow its references, safeguards and result. Stop on unreadable or failed steps. Carry identities, refs, policy evidence and constraints as context. This workflow owns candidate inspection and Issue tracking. Never invoke [mzz-finish-pr](../mzz-finish-pr/SKILL.md) for a consumer update or edit files to address review findings.

## Select and synchronize

Verify the recorded source. Require a clean named non-main branch without unfinished Git operations. Resolve writable head and push URL from request, Issue, remotes, push settings, permissions and forks. Find open PRs across plausible head repositories for this branch. If ambiguous show repositories, numbers, bases and titles and ask.

- No PR — fetch intended base main. Fast-forward if local HEAD is its ancestor, otherwise inspect branch-only commits.
- Existing PR — fetch both refs. Inspect incoming and local commits and full PR diff. Stop on divergence or unrelated changes before fast-forwarding or reuse.
- Other base — also fetch that repository's main and inspect the prospective diff. Block unrelated work. Confirm old-base reviews have finished. Require explicit retarget approval, asking only if absent. Use the selected URL or explicit repository and number, verify the new base and require fresh review.

Follow [shared PR mechanics](../mz-create-pr/references/release-classification.md) using fetched base policy throughout. Keep policy paths, SHAs, PR and expected refs current.

## Apply and commit

1. Recheck source, clean state and full scope after synchronization. Stop on unrelated work.
2. Check prior update Issues and PRs for the [README and docs review](../../../docs/agents/readme.md#このガイドを初めて定例更新で適用するとき). Include any outstanding review in the local application scope. Recheck the document index and roles against the incoming guide even if a previous review covered only the older rules. Require the review and any product documentation fixes before guideline checks, and carry the evidence into the same update PR. On resume, refresh affected evidence.
3. Read the [Issue rules](references/review-issue-cycle.md#issue-tracking) and call [mz-apply-copier-template](../mz-apply-copier-template/SKILL.md) without arguments. Require reviewed answers, approvals, classified changes, resolved conflicts and passing [guideline checks](../mz-apply-copier-template/SKILL.md#verify-and-return). Handle returned template candidates under the Issue rules within authorization.
4. Inspect the whole result. Ask how to preserve unrelated changes before staging. Otherwise call [mz-commit](../mz-commit/SKILL.md) without arguments. `nothing to commit` completes only this step. Recheck the worktree and commit only remaining verified update changes or stop.
5. Refetch main. If no PR was selected and no committed diff remains, return `Result: no-change`. Otherwise reconfirm scope and apply refreshed release policy to the complete diff.

## Publish and track findings

- New PR — call [mz-create-pr](../mz-create-pr/SKILL.md) with only `main`. Verify `draft: false` and inspected refs on readback.
- Resumed PR — refetch both refs and verify open state, repositories, main base and head branch before push or metadata writes. Preserve draft status. Verify authorization for all PRs sharing the head. Push only inspected commits to the resolved URL.
- Both paths — require published head equal to local HEAD. Apply [PR metadata](../mzz-finish-pr/references/pr-metadata.md), checking visibility before referencing Issues. Never force-push, rebase, reset or discard work without explicit authorization.
- On unexpected ref changes, pause publication. Inspect incoming commits and full diff. Refresh policy, classification, affected checks, metadata and review. Refresh guideline evidence if template target or relevant diff moves. Reapply only to reconcile output.
- Require [shared completion checks](../mz-create-pr/references/release-classification.md#completion-checks). Follow the [review and Issue cycle](references/review-issue-cycle.md) to obtain current GitHub Codex review, track findings and reply.

## Report

Show `Pull Request: <url>` on its own line when available. Summarize source, revision, answers, guideline evidence and gaps, verification, commits or unchanged state, PR creation or resumption, base/head, metadata, policy sources and decision, CI, requests and current review result. Include each finding's Issue or no-action reason, replies and thread resolutions. Disclose non-clean results.

End the PR workflow with one standalone result line. Explain missing requirements, reasons and next steps in Japanese. Finish independent safe checks while waiting.

- `Result: completed` — shared and applicable guideline checks pass. Current GitHub Codex review may be non-clean if every finding has an applicable Issue and reasoned reply or concrete no-action reply, all resolvable threads are resolved and no review is pending.
- `Result: no-change` — no selected PR and no committed difference against refreshed main after application.
- `Result: review-incomplete` — safe PR missing current review or complete feedback evidence.
- `Result: blocked` — unsafe state, missing required input, unresolved conflict, disclosure concern, undetermined finding, unmet policy or quality checks, or unreadable or failed required skill.
