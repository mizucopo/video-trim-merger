---
name: mzz-finish-pr
description: Finish implementation, Issue fixes or PR review responses through GitHub review. Exclude design only, commit or PR creation alone and consumer Copier updates.
---

# Finish implementation through PR review

Follow the [repository instructions](../../../AGENTS.md), original scope and publication checkpoints. Template source work is implementation. Route consumer updates to [mzz-apply-copier-pr](../mzz-apply-copier-pr/SKILL.md) and PR creation alone to [mz-create-pr](../mz-create-pr/SKILL.md). Read each linked skill from this repository and follow its references, safeguards and result. Stop on unreadable or failed steps. Pass reviewed state as context, never as extra arguments.

## Automated Issue work

Apply the [Issue rules](../../../docs/agents/issue-tracker.md) at selection, immediately before implementation, before every external write and at PR completion. Recheck authorization, holds and duplicate work. Compare planned and actual changes with active work and open PRs, including semantic dependencies, shared settings and exclusive test resources. Run independent Issues in parallel in isolated Cloud workspaces or Local worktrees as authorized, even while an independent PR awaits manual merge. Serialize conflicts, dependencies and uncertain cases.

When `main` advances, reassess independence and the full diff for each automated Issue PR. Verify the new base, head and merge candidate, repeat all applicable CI and official GitHub Codex review, and recheck unresolved findings, conflicts and protection requirements. Leave merging to the owner.

## Select the PR

Accept only an optional target branch. Reject PR URLs, numbers or extra arguments before delegation. Check status and branch. Block on detached HEAD, main, unfinished Git operations or the target branch itself.

Resolve repositories and branches. Consider only open PRs for the current head repository and branch.

- No PR — use the supplied target or `main`.
- Existing PR — keep its base. A conflicting target requires explicit retarget approval. Ask whether to keep or change it only if unresolved.
- Several — use request, Issue and repository evidence to select one. If ambiguous show numbers, bases and titles and ask before publishing.

Fetch the resolved base and selected remote head before editing. Apply the state checks below. Follow [shared PR mechanics](../mz-create-pr/references/release-classification.md) from fetched base policy through completion. On resume reconstruct current Git and GitHub state, feedback, dispositions, rounds and pending runs per the [review cycle](references/github-review-cycle.md).

## Prepare the candidate

1. Skip the initial commit for a prepared clean candidate. Verify every staged, unstaged and untracked change is authorized before calling [mz-commit](../mz-commit/SKILL.md) without arguments. Resolve unrelated work before staging.
2. Classify all findings through the review cycle. Group required fixes by cause, follow project test policy and verify affected behavior. Stage only approved fixes, block on unrelated staged work and call [mz-commit](../mz-commit/SKILL.md) with `no-stage`. Never commit solely for Issue or no-action dispositions. `nothing to commit` completes only the commit step.
3. Inspect the full committed diff, run required checks, record trusted release policy paths, SHAs, decision and evidence, then follow [candidate review](references/candidate-review.md). Return new findings to step 2. Recheck affected verification, classification and candidate after changes.

## Publish and review

- New PR — call [mz-create-pr](../mz-create-pr/SKILL.md) with the resolved target or no argument for default main. Require ready status (`draft: false`) on readback. For resumed PRs push only new reviewed commits and preserve draft status.
- For resumed PRs or stale metadata follow [PR metadata](references/pr-metadata.md). Verify release disposition and required PR CI under [completion checks](../mz-create-pr/references/release-classification.md#completion-checks).
- Follow the [GitHub review cycle](references/github-review-cycle.md) after each publication and before completion. Require current GitHub Codex review of head and base. Return required fixes to preparation. For dispositions alone recheck feedback and completion without republishing.

## State checks

Use the selected PR URL or explicit repository. Before publication, metadata edits, review requests and completion verify reviewed base, local HEAD and remote refs, including nested fetches. For a selected PR also verify open state and identities. Require a clean tree and published head equal to reviewed HEAD before review requests and completion.

Before pushing verify authorization for all PRs sharing the head. Never force-push, rebase, reset or discard work without explicit authorization. Inspect incoming commits before reconciling on a clean branch. Block unsafe divergence or unknown changes. On either ref change refresh policy, full diff, classification, affected checks and candidate review. Wait for pending runs before requesting fresh review.

## Report

Show `Pull Request: <url>` on its own line when available. Summarize creation or resumption, base/head, pushed commits, metadata, policy evidence, release decision, verification, CI and candidate review. Include requests, acknowledgements, completed rounds, latest result, priorities, reasons, fixes, Issues, replies, thread states and recurring causes or revised fixes.

End with one standalone result line. For incomplete work explain the gap, impact and next step in Japanese. Finish independent safe checks while waiting.

- `Result: completed` — require [full completion](references/github-review-cycle.md#completion), including the latest clean Codex result or [four-round exception](references/github-review-cycle.md#deferred-completion). For the exception report the non-clean result, round count and deferred Issues.
- `Result: review-incomplete` — safe PR missing current qualifying review or complete feedback evidence.
- `Result: blocked` — unsafe state, missing required input, unresolved finding or policy, pending required maintainer label, unmet quality checks, or unreadable or failed required skill.
