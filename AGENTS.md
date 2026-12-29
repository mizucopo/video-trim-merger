# Agent guide for video-trim-merger

Read [project instructions](.codex/project.md) for local requirements. They take precedence over language guides, which take precedence over the common rules below.

## Task guides

Consult the guides relevant to the task.

- For Codex, select the [repository skill](docs/agents/skills.md) matching the requested scope. Use `mzz-finish-pr` for implementation and `mzz-apply-copier-pr` for routine template updates. For commit, PR creation or local Copier work alone, use the corresponding `mz-` skill and stop there.
- Before staging or committing, follow the [commit guidelines](docs/agents/commits.md).
- Use [CONTRIBUTING.md](CONTRIBUTING.md) from the fetched PR base for publication policy.
- When adding or fixing features, changing documentation or reviewing those PRs, follow the [README and docs guide](docs/agents/readme.md).
- [Tauri checks](.codex/languages/typescript.md) apply to both `src/` and `src-tauri/`, even for Rust-only app changes.
- [Rust setup](.codex/languages/rust.md) covers the app lockfile in `src-tauri/`.
- Before changing terminology or architecture, read [the domain guide](docs/agents/domain.md).
- For GitHub Issues, follow [issue management](docs/agents/issue-tracker.md) and check [Issue and PR label purposes](docs/agents/triage-labels.md). Preserve legacy holds during migration.
- Check labels before selecting or starting work. `blocked` overrides `ready-for-agent` and any other readiness label. Skip blocked issues in both manual and automated work. Only verify the conditions for unblocking and follow the documented steps to remove the label.
- Never start automatically on issue creation or `ready-for-agent` alone. Require a single owner-authorized `implementation:cloud` or `implementation:local` label. Recheck eligibility and independence before implementation, before every external write and at PR completion.
- Run independent Issues in parallel even in the same repository when work and verification are isolated. Serialize conflicting, dependent or uncertain work. When `main` advances, repeat all checks and external review for each automated Issue PR.

## Work boundaries

- Check `git status --short --branch` before editing. Preserve unrelated changes. Use a non-`main` branch for implementation changes.
- Keep credentials out of source, test fixtures, logs and PRs.
- Merges, deployments, releases and changes to credentials, permissions or branch protection need separate authorization.

## Verification

- Verify the changed behavior and satisfy all applicable quality gates. Run local checks from the repository root. CI requirements are in `.github/workflows/`.
- Do not weaken checks or test configuration to make a change pass. Report results and identify any failed, blocked or skipped checks.

## Pull requests

- When asked only to [create a PR from existing commits](docs/agents/create-pr.md), stop after verifying the PR.
- For implementation tasks, including issue fixes, prepare the PR and complete review within the authorized scope. Include changes and verification results in the PR body.
- Issue investigation and triage alone do not require a PR.
- For authorized implementation work on ordinary PRs and Copier updates, follow the [required Codex review procedure](docs/agents/codex-review.md). Only the required `@codex review` request on the target PR needs no separate confirmation. Other external messages and third-party agent requests require authorization.

## Delegation

When subagent tools are available and parallel work would help, delegate independent tasks with clear scope and acceptance criteria. Continue local work and verify results before integrating them.

## Template updates

- Generated configuration and source files remain Copier-managed. Keep product code, dependencies, deployment settings and hooks local. Use documented extension points.
- Fix shared workflows, checks and tool defaults in `repo-template` first. Propose missing extension points there. The Repository Template Policy check rejects new drift, local workflow overrides and new exceptions.
- For routine updates, use `copier update`, not `copier recopy`. On a clean non-`main` branch, run `copier update --trust --defaults --vcs-ref HEAD` from the root to update from `repo-template/main`.
- Review the complete diff and resolve every Copier conflict before running the quality gates.
