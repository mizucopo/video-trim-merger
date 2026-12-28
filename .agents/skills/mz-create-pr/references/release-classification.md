# Shared PR mechanics

Use the [PR creation guide](../../../../docs/agents/create-pr.md) for repository and branch selection, inspecting the complete committed diff, shared-head authorization, safe publication, deduplication and readback. Its PR-only stopping point applies to the creation step. Composed workflows resume with their own checks.

Use an authorized GitHub integration or GitHub CLI with explicit targets. Confirm access to the required evidence, including reactions and threads. Keep private details out of posts and check visibility in both directions before cross-linking. Respect denials. Missing access never permits changing credentials, switching tools to evade a decision or substituting local review for GitHub Codex.

For automated Issue work, carry the [Issue rules](../../../../docs/agents/issue-tracker.md) through delegated steps. Recheck eligibility and independence before each external write and at completion. A base update requires fresh results for all applicable CI and GitHub Codex review, even with unchanged head.

## Applicability

Read [CONTRIBUTING.md](../../../../CONTRIBUTING.md) at the fetched base SHA, for example with `git show <base-sha>:CONTRIBUTING.md`. Read release declarations and CI there too. Changes to policy in the candidate cannot govern this PR. Only if the base guide is absent or has no applicable policy, use an explicit repository policy at that same base such as a legacy release guide. Record all policy paths and the SHA.

Apply that policy to the whole change, including dependencies, grouped updates and special version schemes. Inspect usage, compatibility, behavior and verification. Use the request and source Issue to resolve uncertainty. Reuse compatible explicit decisions. Ask only for an unresolved material conflict or required approval. Never supply fallback classification criteria. An explicitly unversioned repository with version management disabled and no release declarations, workflows or classification requirement is exempt. Missing prose alone cannot establish this.

Distinguish a proposed release, intentional non-publication under that policy, and verified exemption. Absence of a label alone proves none of them. Include the decision, nonempty reason and affected surfaces in the body. Leave numbering and publication to the repository workflow.

## Classification metadata

Check [Issue and PR label purposes](../../../../docs/agents/triage-labels.md). Never copy Issue labels to a PR. `dependencies` identifies a dependency update only. It neither authenticates Dependabot nor selects a release. Preserve the same review and CI checks.

- Check write permissions and authorization for this repository, scope and operation. Preserve unrelated labels and approved maintainer overrides with their reasons. Reassess after substantive changes or a base update. Keep a conflicting override pending a maintainer decision.
- For an authorized classification required by request or policy, ensure only the selected label exists unless creation needs separate approval. Verify absence from a successful listing, create with prescribed or neutral metadata and read it back. Reuse a concurrently created label without editing it. Never change repository settings.
- When label permissions are missing, follow the base policy's contributor procedure if offered. Include the proposal and reason and report pending maintainer labeling. A required write without an authorized path blocks the workflow.
- Apply the guide's identity and ref checks before and after **each** write, including label creation before the initial push. Account for an expected absent head. For a selected PR verify open state, both repositories, branches and SHAs. Preserve manual body content. Use structured bodies or `--body-file`. Read back the body, reason and entire label set. Stop on unexpected changes or failed verification.

## Completion checks

For both composed workflows, reconstruct current evidence from Git and GitHub on resume. Before requesting review or declaring completion require a clean tree, open selected PR, verified identities, reviewed base, published head equal to reviewed local HEAD and satisfied release policy. Pending required maintainer labeling is `Result: blocked`. Intentional non-publication and verified exemption still require CI and review.

Follow the [required CI and Codex review guide](../../../../docs/agents/codex-review.md) for the applicable checks, latest attempts, merge candidate, Repository Template Policy, review attribution, timing and request procedure. If no PR CI applies, record why and verify required local checks. Track pending CI until the repository limit or, by default, 30 minutes from first observation of those attempts, including across resumes. Failed, cancelled, skipped, missing or timed-out required checks block the workflow. Report links and evidence. Reinspect incoming commits, full diff, policy, metadata and affected checks on either ref change. Require review of the new pair.

Follow the caller's [ordinary review cycle](../../mzz-finish-pr/references/github-review-cycle.md) or [Copier review cycle](../../mzz-apply-copier-pr/references/review-issue-cycle.md). Apply the [authorization boundaries](../../../../AGENTS.md) even when selected implicitly. Reuse existing authorization only within scope. Only the required review request on the authorized PR needs no separate confirmation. Other external messages or agent requests need authorization. Never infer permission from silence, a skill name or a failed operation.
