---
name: mz-apply-copier-template
description: Generate a project, investigate or apply Copier locally only, or update other templates. Use mzz-apply-copier-pr for routine repo-template consumer updates.
---

# Apply a Copier template

For investigation stop after preview and answer review without changing the destination. For local application verify and report follow-up. Never commit, push or write to GitHub, including Issues. Route routine repo-template consumer updates to [mzz-apply-copier-pr](../mzz-apply-copier-pr/SKILL.md) even when no PR was mentioned. When delegated, return results to the caller without routing back.

## Baseline

Read [repository instructions](../../../AGENTS.md), project and template guides, configuration, tests and CI. Resolve the source and initial answers for generation, or inspect the recorded source and answers for an existing project. Resolve the target independently of the starting `_commit`. Check Git state before changes. Stop on dirty work and ask how to preserve it. Check installed Copier version and subcommand help, especially trust, defaults, overwrites and conflicts.

Capture a faithful preview or isolated render using the proposed answers and new defaults. Report any uncertainty from missing preview evidence. For consumers of `mizucopo/repo-template`, pin trusted main and read [usage and migration](https://github.com/mizucopo/repo-template/blob/main/docs/repo-template/usage.md) and [Repository Template Policy](https://github.com/mizucopo/repo-template/blob/main/docs/repo-template-policy-trust.md) at that SHA. Missing required guides or prerequisites block application. For routine updates verify the recorded source resolves to trusted main and follow the repository's root-level update procedure on a clean named non-main branch.

## Answers and application

Review every answer against project behavior, separately from template cleanup. Redact sensitive values. Template output, new or changed defaults and `_commit` need no extra confirmation for authorized application. Before adding or changing a non-default answer, obtain explicit approval for that proposal. Show setting, purpose, old value (or unset), new value, evidence and effect. For secrets give only change type and safe context.

If the target moves, refresh the preview or impact assessment and affected checks. Reconfirm only changed proposals. Apply reviewed answers at the assessed target, verify the recorded revision and repeat affected checks on drift. Compare the full result to the baseline, including existing answers. Resolve conflicts preserving user work.

## Classify the diff

1. **Template adoption** — use shared mechanisms and remove redundancy. Preserve project instructions in `.codex/project.md` and unmanaged files, including local skills. Verify the [shared skills](../../../docs/agents/skills.md) against the render. Stop on unresolved collisions.
2. **Repository-specific exception** — justify necessary differences against source and output. Record paths and reasons.
3. **Template candidate** — route reusable changes upstream. Never implement them downstream, duplicate shared features, add exceptions, override workflows or weaken checks. Keep required existing behavior temporarily only if trusted policy permits. Stop if it cannot be preserved.

For repo-template candidates follow the [Issue rules](../mzz-apply-copier-pr/references/review-issue-cycle.md#issue-tracking). Search open and closed upstream Issues and report matches, use case, expected behavior, safe evidence and follow-up. Return any required writes to the authorized caller.

## Verify and return

Match managed output to the render except permitted differences. Verify actual entry points, including unchanged callers. For Tauri read rendered `docs/tauri-gui.md` and, for Tauri releases, `docs/tauri-updater.md`. Check settings, dialogs, Esc, focus, preview audio and updater as applicable, including GUI smoke or direct operation. Imports and builds alone are insufficient.

For each applicable common rule record section, path or behavior, evidence and status (verified, not applicable with reason, noncompliant or unverified). Fix in-scope gaps through documented shared integration points. Noncompliance or missing required evidence blocks compliance.

Run required repository and affected CI checks within the requested mode. Report Copier version, command and rationale, source and revision, answer decisions and impact, all three categories, Issues, checks and blockers. Finish independent safe checks even when blocked.
