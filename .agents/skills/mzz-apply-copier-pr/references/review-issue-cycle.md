# Review and Issue cycle

## Obtain a current review

Apply [shared completion checks](../../mz-create-pr/references/release-classification.md#completion-checks) and the [CI and review guide](../../../../docs/agents/codex-review.md) to the selected PR on main. Restore automatic runs, requests from all authors, original timestamps, trigger IDs, targets, outcomes and pending decisions on resume. Recheck the open PR, both refs and local HEAD throughout. Return changed targets to the caller for inspection. Reapply Copier only to reconcile output.

Require a result from the latest trigger for the current pair. For reaction-only approval require the Codex summary's matching commit ID and an attributable Codex thumbs-up. After retargeting require a post-change trigger. Poll active reviews about every three minutes. An untraceable, failed, cancelled or expired run is `Result: review-incomplete`. A failed, unconfirmed or unacknowledged request at the guide's decision point is `Result: blocked` pending the user's answer. Never repeat a request merely to get a clean result.

## Classify each finding

Read every submitted review and inline thread from every author, including earlier and resolved threads. Exclude ordinary conversation and CI repairs except review-control signals. Separate independent findings from earlier replies. Check each against the request, current source, rendered baseline, answers and local integration. Never change files in response to review.

- Template source or generated baseline problems belong to `mizucopo/repo-template`.
- Answer, exception or integration problems specific to the destination belong to its tracker.
- Track every valid problem regardless of priority or when introduced. Incorrect, informational, obsolete or addressed findings need a concrete no-action response.
- Investigate uncertain validity or ownership. If still unresolved, explain the missing fact or authorization and next step in Japanese. Keep that finding pending without writing or resolving it.

## Issue tracking

Apply these rules to review findings and template candidates returned by [local application](../../mz-apply-copier-template/SKILL.md). Follow the [Issue guide](../../../../docs/agents/issue-tracker.md) in the responsible repository. Verify tracker identity and availability. Search open and closed Issues, reading plausible matches, labels and all comments. Reuse applicable Issues, including a closed one only when its resolution still covers the problem. Otherwise reopen the appropriate tracker or create one within authorization.

Record problem, evidence, ownership, impact, priority, useful completion criteria and safe source references. Add missing context to reused Issues. Check authorization and disclosure in both directions before each write, cross-link and report. Generalize restricted details. If a required write or useful reference cannot be shared safely, stop that action and return `Result: blocked`. Investigation and local-only application report matches without posting.

## Review responses

Reply where the finding originated or link the originating review in a PR response if necessary. Give the ownership reason and safe Issue reference or a concrete no-action reason. Resolve a thread only after every finding has its disposition and authorized reply. Recheck all reviews and threads before completion. Report the actual clean or non-clean result under the [caller’s result rules](../SKILL.md#report).
