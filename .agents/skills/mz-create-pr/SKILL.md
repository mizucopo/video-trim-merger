---
name: mz-create-pr
description: Create and verify a GitHub PR from existing commits only. Use directly for PR creation alone or as the creation step of a composed workflow.
---

# Create a PR from current commits

Accept one optional base branch (default `main`). Leave the index, worktree and feedback untouched. For implementation use [mzz-finish-pr](../mzz-finish-pr/SKILL.md), for routine consumer updates [mzz-apply-copier-pr](../mzz-apply-copier-pr/SKILL.md). When delegated, keep the caller's reviewed repositories, candidate and verification evidence.

Follow the [repository instructions](../../../AGENTS.md) and the [PR creation guide](../../../docs/agents/create-pr.md) from target selection through readback. Use the [shared PR mechanics](references/release-classification.md) for trusted base policy, classification, permissions and labels. Fetch the requested base into its remote-tracking ref. Same-named branches require distinct repositories in a verified fork network. Keep implementation off main.

Title the PR `type: 日本語の説明` without scope. Cover observable changes, checks run or omitted, risks, migration, follow-up and release decision. Stop on divergence or unexpected ref changes. Return to the caller for renewed inspection, or reassess directly when acting alone. Never force-push, rebase, reset or discard work without explicit authorization.

Use the GitHub integration first. If unavailable or form-only, recheck for a matching PR before using `gh pr create` with explicit `--repo`, `--base`, `--head`, `--title`, `--body-file` and only authorized labels. Use `owner:branch` for forks and a method supporting `head_repo` for organization forks. If neither works, explain both failures and ask before using a web form. Never switch methods to bypass denial or an inconclusive lookup.

Create ready for review (`draft: false`, omit `--draft`). Preserve existing drafts. Both composed workflows require ready status on new-PR readback. Report URL, exact title, explicit or default target, local changes, policy sources and release evidence. Explain a failed required write or verification in Japanese even if a URL exists. Stop before CI and review and return control to the caller.
