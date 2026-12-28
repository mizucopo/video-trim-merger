# PR metadata

Use the caller's reviewed base and published head. Apply the [shared PR mechanics](../../mz-create-pr/references/release-classification.md) before and after every write. Reassess classification for the entire committed change after substantive changes, review fixes or base updates. Return moving refs to the caller for inspection.

Refresh only stale metadata before review. Use a Japanese Conventional Commit title without scope. Explain visible behavior, verification, risks, migration and follow-up. Preserve Issue references, links, manual cautions and unrelated content. Investigate conflicts and leave disputed intent intact pending authorization. Reconcile the release proposal, reason and labels under the trusted policy, preserving unrelated labels and valid overrides.

Prefer the GitHub integration. With `gh pr edit`, supply the selected URL or number and explicit `--repo`, use `--body-file` for multiline content and target only authorized label changes. Verify all metadata on readback. Failed required writes or verification block the workflow. A pending maintainer label remains pending.
