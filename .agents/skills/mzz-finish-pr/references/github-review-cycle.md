# GitHub review cycle

## Collect and classify findings

Read all submitted reviews and inline threads from every author, including resolved threads and later replies. Exclude ordinary conversation and CI repairs unless requested, except for review-control signals. Separate independent findings from prior disposition responses. Track each by source and cause, with evidence, priority, scope, disposition, verification, response and thread state. Reconstruct from GitHub on resume. Reuse sufficient prior actions.

- In scope — required by the approved work, introduced or worsened by this PR, or necessary for the original request to work.
- Out of scope — valid independent pre-existing problems. Track **every** one in an applicable Issue regardless of priority. Leave its files unchanged unless the user expands scope.
- No action — incorrect, informational, addressed or obsolete. Give the concrete reason.
- Undetermined — investigate the request, current candidate, affected paths, policy and checks. Assess unstated priority from evidence. If still unclear or missing authorization, explain the needed decision in Japanese and block that finding without writes or resolution.

Use actual evidence for local findings. Return required fixes grouped by cause through the [caller](../SKILL.md#prepare-the-candidate). Follow repository testing policy, using test-driven development for code when unspecified. Validate instruction changes with realistic scenarios.

## Count external review rounds

Count each distinct completed, attributable GitHub Codex execution on this PR once, including automatic and other authors' runs. Correlate trigger, target, review, inline comments and reactions. Keep proven rounds across pushes, base changes and resumes. Historical results count for their original pair only. Count neither local passes, requests and polls nor pending, failed or cancelled runs. If history is ambiguous use the proven lower bound.

## Route in-scope findings by priority

- P0 and P1 — fix and verify first.
- P2 — fix and verify in this PR. For limited impact, defer to an Issue if the fix is difficult or at least four external rounds have completed. From round four this includes easy limited-impact fixes.
- P3 — defer to an Issue.

Assess impact and priority from current evidence. Explain changes to a supplied priority. Never lower either to obtain deferral.

## Finish dispositions

For fixes, reply after publication with the change and verification. For deferral, keep files unchanged and follow the [Issue guide](../../../../docs/agents/issue-tracker.md). Search open and closed Issues and inspect plausible matches. Reuse a closed Issue only if its resolution still applies. Otherwise reuse an applicable open Issue, reopen or create within authorization. Add missing problem, priority, reason, evidence, impact, source and useful acceptance criteria. For four-round deferrals include round count and limited-impact rationale.

Respect disclosure and authorization for each write. Reply inline with the disposition, including the applicable Issue reference or no-action reason. If no direct reply exists, reference the source review in a PR response. Local findings need no invented GitHub replies. Resolve each thread only once every finding has a verified disposition and response. Missing required actions block completion. Reinspect all reviews and threads after publication and before requesting review or completing.

## Review runs

Follow [shared completion checks](../../mz-create-pr/references/release-classification.md#completion-checks) and the [CI and review guide](../../../../docs/agents/codex-review.md). Finish known dispositions first. Track all triggers, targets, posting times, acknowledgements, terminal results and disposition changes across resumes. Retain earlier runs to identify late signals. Poll active reviews about every three minutes. Assess stale feedback against current content.

A failed, cancelled, untraceable or expired review is `Result: review-incomplete`. A failed, unconfirmed or unacknowledged request at the guide's decision point is `Result: blocked` pending the user's answer. Recheck late activity first. Never automatically retry. For a non-clean result after changed dispositions, recheck metadata, responses, resolutions and current evidence before requesting review. Never repeat a request with unchanged target and dispositions. Without a qualifying result or new evidence return `Result: review-incomplete`.

## Completion

Recheck the open PR and shared completion conditions. Require the latest clean GitHub Codex result for the current head and base or the exception below. Require no pending run, verified published fixes, applicable Issues for deferrals, replies to all GitHub findings, resolution of every resolvable thread and no undetermined finding. Return changed state to the caller.

### Deferred completion

After at least four proven completed external rounds, a current non-clean result qualifies only if **every** remaining valid unfixed finding across all authors and scopes is limited-impact P2 or P3 and tracked in an applicable Issue. All other completion checks still apply. Report the actual result, round count, deferred Issues and rationale. Do not request another review solely for a clean result. A new head or base always requires its own review result.
