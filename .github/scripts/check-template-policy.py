#!/usr/bin/env python3
"""Check changed Copier-managed settings against a canonical template render."""

import argparse
import json
import re
import shutil
# Subprocesses use fixed Git and Copier commands with explicit argument vectors.
import subprocess  # nosec B404
import sys
import tempfile
import tomllib
from pathlib import Path

import yaml
from packaging.requirements import Requirement
from packaging.utils import canonicalize_name

POLICY = ".github/repo-template-policy.json"
WORKFLOW = ".github/workflows/repo-template-policy.yml"
CHECKER = ".github/scripts/check-template-policy.py"
DEPENDABOT = ".github/dependabot.yml"
WORKFLOW_PATH = re.compile(r"\.github/workflows/[A-Za-z0-9][A-Za-z0-9_.-]*\.ya?ml\Z")
MISSING = object()
TS_ROOT = "tsconfig.json"
TS_BUILD = "tsconfig.build.json"
TS_CONFIGS = {TS_ROOT, TS_BUILD}
TS_LISTS = {("compilerOptions", "lib"), ("compilerOptions", "types")}
TS_ROOT_OPTIONS = (
    "allowJs", "exactOptionalPropertyTypes", "forceConsistentCasingInFileNames",
    "isolatedModules", "lib", "module", "moduleResolution", "noEmit",
    "noFallthroughCasesInSwitch", "noImplicitOverride", "noUncheckedIndexedAccess",
    "noUnusedLocals", "noUnusedParameters", "skipLibCheck", "strict", "target", "types",
)
TS_BUILD_OPTIONS = ("declaration", "noEmit", "sourceMap", "types")
PYTHON_TOOLS = ("mypy", "pytest", "pytest-cov", "pytest-mock", "ruff", "taskipy", "vulture")
PYTHON_DEV = ("dependency-groups", "dev")
PYTHON_PYTEST = ("tool", "pytest", "ini_options")
# These optional managed keys may deliberately be absent from the generated manifest.
PYTHON_OPTIONAL_KEYS = {
    (*PYTHON_DEV, "pytest-cov"),
    ("tool", "mypy", "explicit_package_bases"),
    *((*PYTHON_PYTEST, key) for key in ("addopts", "markers", "python_files", "python_classes", "python_functions")),
}
JSON_STRING = r'"(?:[^"\\]|\\.)*"'
JSONC_COMMENTS = re.compile(rf"{JSON_STRING}|//[^\r\n]*|/\*[\s\S]*?\*/")
JSONC_TRAILING_COMMAS = re.compile(rf"{JSON_STRING}|,(?=\s*[}}\]])")
CONFIG = {
    "pyproject.toml": (
        ("tool", "ruff", "line-length"), ("tool", "ruff", "target-version"),
        ("tool", "ruff", "lint", "select"),
        ("tool", "ruff", "lint", "per-file-ignores", "tests/**/*.py"),
        ("tool", "mypy", "strict"), ("tool", "mypy", "python_version"),
        *(("tool", "mypy", key) for key in ("files", "exclude", "mypy_path", "explicit_package_bases")),
        *((*PYTHON_PYTEST, key) for key in ("pythonpath", "testpaths", "python_files", "python_classes", "python_functions", "addopts", "markers")),
        ("tool", "uv", "package"),
        *(("tool", "taskipy", "tasks", key) for key in ("check", "fix", "test")),
        *((*PYTHON_DEV, tool) for tool in PYTHON_TOOLS),
    ),
    TS_ROOT: tuple(("compilerOptions", key) for key in TS_ROOT_OPTIONS),
    TS_BUILD: (("extends",), *(("compilerOptions", key) for key in TS_BUILD_OPTIONS)),
    "Cargo.toml": (("package", "edition"), ("profile", "release", "lto"),
                   ("profile", "release", "strip")),
    "src-tauri/Cargo.toml": (("package", "edition"),),
    "rust-toolchain.toml": (("toolchain", "channel"), ("toolchain", "components")),
    "package.json": (
        *(("scripts", key) for key in ("check", "format", "format:check", "lint", "test",
                                       "test:run", "test:coverage", "typecheck", "cargo:fmt", "cargo:clippy",
                                       "cargo:test")),
        *(("devDependencies", key) for key in ("@types/chrome", "@types/node", "@vitest/coverage-v8",
                                               "jsdom", "oxlint", "oxlint-tsgolint", "prettier",
                                               "typescript", "vite", "vitest")),
    ),
}
EXACT = {CHECKER, WORKFLOW, DEPENDABOT, ".node-version", ".python-version", ".oxlintrc.json", ".prettierrc.json"}
SUPPORTED_KEYS = {f"{name}:{'.'.join(key)}" for name, keys in CONFIG.items() for key in keys}
SOURCES = {
    "https://github.com/mizucopo/repo-template.git",
    "https://github.com/mizucopo/repo-template",
    "git@github.com:mizucopo/repo-template.git",
    "ssh://git@github.com/mizucopo/repo-template.git",
    "gh:mizucopo/repo-template",
}

# Vitest settings are rendered from validated Node profile answers.
EXACT.add("vitest.config.ts")

CHROME_QUALITY = ".github/workflows/chrome-extension-quality-checks.yml"
CHROME_RELEASE = ".github/workflows/chrome-extension-release.yml"
CHROME_WORKFLOWS = {CHROME_QUALITY, CHROME_RELEASE}
RUST_CLI_DISTRIBUTION = {
    ".github/workflows/release.yml",
    ".github/workflows/rust-quality-checks.yml",
    ".github/scripts/rust-verified-distribution.py",
}
RUST_CLI_CHECKS = {
    "rust_quality_unittest", "rust_quality_build_release", "rust_quality_locked",
}
TAURI_QUALITY = ".github/workflows/tauri-quality-checks.yml"
TAURI_RELEASE = ".github/workflows/tauri-build.yml"
TAURI_APP_CONFIG = "src-tauri/tauri.conf.json"
RELEASE_CONFIG = ".github/release.json"
CHROME_ONLY_KEYS = {
    TS_BUILD: {("compilerOptions", key) for key in ("declaration", "noEmit", "sourceMap", "types")},
    "package.json": {("devDependencies", "@types/chrome")},
}
TAURI_CONFIGS = {
    TS_ROOT, TS_BUILD, "package.json", "rust-toolchain.toml", "src-tauri/Cargo.toml",
    TAURI_APP_CONFIG, RELEASE_CONFIG,
}
TAURI_PACKAGE_KEYS = (
    ("scripts", "build"), ("scripts", "tauri"),
    ("dependencies", "@tauri-apps/api"), ("devDependencies", "@tauri-apps/cli"),
)
TAURI_RELEASE_KEYS = (
    ("version", "scheme"), ("version", "sources"), ("version", "locks"),
    ("version", "use_recorded_version_sources"),
    ("publication", "github_release"), ("publication", "tauri_tag_numbering"),
)
OPTIONAL_CHECKS = (
    "use_gh_actions_bandit", "use_gh_actions_cargo_audit", "use_gh_actions_codeql",
    "use_gh_actions_docker_quality", "use_gh_actions_native_pr", "vitest_coverage",
    "rust_quality_unittest", "rust_quality_build_release", "rust_quality_locked",
    "rust_native_pr_packaged_smoke", "use_native_pr_hook", "use_docker_quality_hook",
    "docker_quality_test_target", "docker_smoke_command", "docker_quality_smoke_offline",
    "python_pytest_coverage_minimum", "python_pytest_strict_markers",
)
CHECK_TARGETS = ("codeql_languages", "docker_quality_platforms")


def git_result(repo, *parts, check=True):
    executable = shutil.which("git")
    if executable is None:
        raise ValueError("Git is required for the template policy check")
    # Only the trusted checker selects read-only Git commands. Revisions are
    # fixed names, verified commit IDs, or Git-provided blob IDs, not shell text.
    return subprocess.run(  # nosec B603
        [str(Path(executable).resolve()), "-C", str(repo), *parts],
        check=check, capture_output=True, timeout=60,
    )


def git(repo, *parts):
    return git_result(repo, *parts).stdout


class Tree:
    """Read committed regular blobs without executing anything from the candidate."""

    def __init__(self, path, commit=None):
        self.path = path
        if commit is not None and not re.fullmatch(r"[0-9a-f]{40}", commit):
            raise ValueError("head commit must be a full hexadecimal SHA")
        self.files = {}
        for entry in git(path, "ls-tree", "-rz", commit or "HEAD").split(b"\0"):
            if entry:
                info, name = entry.split(b"\t", 1)
                self.files[name.decode("utf-8", errors="surrogateescape")] = info.split()

    def read(self, name):
        if name not in self.files:
            return None
        mode, kind, object_id = self.files[name]
        if kind != b"blob" or mode not in {b"100644", b"100755"}:
            raise ValueError(f"managed path is not a regular file: {name!r}")
        oid = object_id.decode()
        if int(git(self.path, "cat-file", "-s", oid)) > 1024 * 1024:
            raise ValueError(f"managed file is too large: {name!r}")
        return git(self.path, "cat-file", "blob", oid)


class Render:
    def __init__(self, path):
        self.path = path
        self.files = {
            f.relative_to(path).as_posix() for name in ("workflows", "scripts")
            for f in (path / ".github" / name).rglob("*") if f.is_file()
        }

    def read(self, name):
        path = self.path / name
        return path.read_bytes() if path.is_file() else None


def policy(data):
    if data is None:
        raise ValueError(f"missing {POLICY}")
    value = json.loads(data)
    if not isinstance(value, dict) or set(value) != {"local_workflows", "local_managed_keys"}:
        raise ValueError("invalid policy schema")
    result = []
    for key, check in (("local_workflows", WORKFLOW_PATH.fullmatch),
                       ("local_managed_keys", SUPPORTED_KEYS.__contains__)):
        items = value[key]
        if not isinstance(items, list) or not all(
            isinstance(item, str) and check(item) for item in items
        ) or len(items) != len(set(items)):
            raise ValueError(f"invalid {key}; list unique exact supported paths, not globs")
        result.append(set(items))
    return result


def answers(tree):
    data = tree.read(".copier-answers.yml")
    value = yaml.safe_load(data) if data is not None else None
    if not isinstance(value, dict) or not all(isinstance(key, str) for key in value):
        raise ValueError("invalid Copier answers")
    rev, src = value.get("_commit"), value.get("_src_path")
    if not isinstance(src, str) or src not in SOURCES:
        raise ValueError("Copier source differs from the canonical template repository")
    if not isinstance(rev, str) or not re.fullmatch(r"[0-9a-f]{7,40}", rev):
        raise ValueError("Copier revision must be a hexadecimal commit")
    if value.get("use_repo_template_policy") is not True:
        raise ValueError("the active repo-template policy cannot be disabled in a candidate PR")
    return rev, {key: v for key, v in value.items() if not key.startswith("_")}


def sha_at(repo, name):
    return git(repo, "rev-parse", "--verify", f"{name}^{{commit}}").decode().strip()


def ancestor(repo, earlier, later):
    run = git_result(repo, "merge-base", "--is-ancestor", earlier, later, check=False)
    if run.returncode:
        raise ValueError("template commit must advance on canonical main, not a separate branch")


def render(repo, rev, values, dest):
    answer_file = dest.parent / f"{dest.name}.json"
    answer_file.write_text(json.dumps(values, allow_nan=False), encoding="utf-8")
    # Use the current Python interpreter with a fixed Copier command; the
    # candidate answers are data and template tasks remain disabled.
    run = subprocess.run(  # nosec B603
        [sys.executable, "-m", "copier", "copy", "--trust", "--skip-tasks",
         "--defaults", "--vcs-ref", rev, "--data-file", str(answer_file), str(repo), str(dest)],
        timeout=180, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
    )
    if run.returncode:
        raise ValueError("canonical Copier render failed; check the approved answers and revision")
    return Render(dest)


def parsed(name, data):
    if data is None:
        return {}
    if name in TS_CONFIGS:
        # TypeScript permits JSON comments and trailing commas; protect the
        # content of quoted strings (such as paths and URLs) while stripping them.
        uncommented = JSONC_COMMENTS.sub(
            lambda match: match[0] if match[0].startswith('"') else " ",
            data.decode("utf-8-sig"),
        )
        result = json.loads(JSONC_TRAILING_COMMAS.sub(
            lambda match: match[0] if match[0].startswith('"') else "", uncommented
        ))
    else:
        result = json.loads(data) if name.endswith(".json") else tomllib.loads(data.decode())
    if not isinstance(result, dict):
        raise ValueError(f"{name} is not structured configuration")
    return result


def field(value, key):
    for part in key:
        if not isinstance(value, dict) or part not in value:
            return MISSING
        value = value[part]
    return value


def shared_python_requirements(config):
    """Project onto the shared package identities in the PEP 735 dev group."""
    groups = config.get("dependency-groups", {})
    if not isinstance(groups, dict):
        raise ValueError("pyproject.toml: dependency-groups must be a table")
    normalized = {canonicalize_name(name): value for name, value in groups.items()}
    if len(normalized) != len(groups):
        raise ValueError("pyproject.toml: duplicate normalized dependency group names")
    groups = normalized
    visited = set()

    def requirements(group, active):
        if group in active:
            raise ValueError("pyproject.toml: cyclic dependency group include")
        if group in visited:
            return
        entries = groups.get(group)
        if not isinstance(entries, list):
            raise ValueError(f"pyproject.toml: invalid or missing dependency group {group!r}")
        for entry in entries:
            if isinstance(entry, str):
                yield Requirement(entry)
            elif (isinstance(entry, dict) and set(entry) == {"include-group"}
                  and isinstance(entry["include-group"], str)):
                yield from requirements(
                    canonicalize_name(entry["include-group"]), active | {group}
                )
            else:
                raise ValueError(f"pyproject.toml: invalid dependency in group {group!r}")
        visited.add(group)

    shared = {}
    if "dev" in groups:
        for requirement in requirements("dev", set()):
            package = canonicalize_name(requirement.name)
            if package in PYTHON_TOOLS:
                # Requirement handles PEP 508 operators, extras, direct URLs and
                # markers; the package identity itself is compared normalized.
                shared.setdefault(package, set()).add(requirement)
    return shared


def managed_values(name, key, configs):
    values = [field(config, key) for config in configs]
    if name == RELEASE_CONFIG:
        return [value if value is MISSING else json.dumps(value, sort_keys=True) for value in values]
    if name not in TS_CONFIGS:
        return values
    if key in TS_LISTS:
        def members(value):
            if value is MISSING:
                return set()
            if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
                raise ValueError(f"{name}:{'.'.join(key)} must be a list of strings")
            return {item.casefold() if key[-1] == "lib" else item for item in value}

        canonical = set().union(*(members(value) for value in values[2:]))
        return [
            value if value is MISSING else members(value) & canonical for value in values
        ]
    # For JSON booleans, 0/1 must not compare equal to false/true.
    return [value if value is MISSING else (type(value), value) for value in values]


def differences(base, head, old, new, migration, rules, chrome_to_tauri, rust_to_tauri):
    local_workflows, local_keys = rules
    failures = []
    replacements = set()
    configs_to_check = CONFIG
    to_tauri = chrome_to_tauri or rust_to_tauri
    if to_tauri:
        configs_to_check = CONFIG | {
            "package.json": CONFIG["package.json"] + TAURI_PACKAGE_KEYS,
            TAURI_APP_CONFIG: (("build", "beforeBuildCommand"), ("build", "frontendDist")),
        }
        replacements.add(TAURI_QUALITY)
        if (rust_to_tauri or CHROME_RELEASE in old.files
                or CHROME_RELEASE in base.files or TAURI_RELEASE in new.files):
            replacements.add(TAURI_RELEASE)
            if TAURI_RELEASE in new.files:
                configs_to_check[RELEASE_CONFIG] = TAURI_RELEASE_KEYS
        if rust_to_tauri:
            replacements.update({
                ".github/workflows/tauri-release-monitor.yml",
                ".github/workflows/release-classification.yml",
                ".github/scripts/release.py",
            })
            configs_to_check[RELEASE_CONFIG] = (("version",), ("publication",))
        # Vite's configuration is product-owned, but the build needs the file.
        if head.read("vite.config.ts") is None:
            failures.append("vite.config.ts")

    for name in sorted(set(base.files) | set(head.files) | old.files | new.files | EXACT | replacements):
        is_workflow = (name.startswith(".github/workflows/") and
                       name.lower().endswith((".yml", ".yaml")))
        is_generated_script = name.startswith(".github/scripts/") and (
            name in old.files or name in new.files
        )
        if not is_workflow and not is_generated_script and name not in EXACT:
            continue
        before, after = base.read(name), head.read(name)
        if name in replacements:
            expected = new.read(name)
            if expected is None or after != expected:
                failures.append(name)
            continue
        if ((chrome_to_tauri and name in CHROME_WORKFLOWS)
                or (rust_to_tauri and name in RUST_CLI_DISTRIBUTION)):
            if after is not None or new.read(name) is not None:
                failures.append(name)
            continue
        if before == after:
            continue
        if is_workflow and not WORKFLOW_PATH.fullmatch(name) and after is not None:
            failures.append(repr(name))
            continue
        expected, expected_before = new.read(name), old.read(name)
        if name in {WORKFLOW, CHECKER} and after is None:
            failures.append(name)
        elif expected_before is not None and expected is None and migration.read(name) is not None:
            failures.append(name)
        elif expected is not None or expected_before is not None:
            if after != expected:
                failures.append(name)
        elif after is not None and name not in local_workflows and (
            name == DEPENDABOT or name not in EXACT
        ):
            failures.append(name)
    for name, keys in configs_to_check.items():
        before, after = base.read(name), head.read(name)
        replacement = to_tauri and name in TAURI_CONFIGS
        if before == after and not replacement:
            continue
        expected_before, expected = old.read(name), new.read(name)
        if replacement and (expected is None or after is None):
            failures.append(name)
            continue
        # Copier may retire the root CLI manifest with its workflow. If the
        # product keeps that crate, its ordinary managed keys still apply.
        if rust_to_tauri and name == "Cargo.toml" and after is expected is None:
            continue
        if expected_before is None and expected is None:
            continue
        configs = [parsed(name, raw) for raw in (
            before, after, expected_before, expected, migration.read(name)
        )]
        if replacement and name == TAURI_APP_CONFIG and TAURI_RELEASE in replacements:
            version = configs[1].get("version")
            if not isinstance(version, str) or not version:
                failures.append(f"{name}:version")
        python_tools = (
            [shared_python_requirements(config) for config in configs]
            if name == "pyproject.toml" else None
        )
        for key in keys:
            label = f"{name}:{'.'.join(key)}"
            if label in local_keys:
                continue
            if python_tools is not None and key[:-1] == PYTHON_DEV:
                values = [tools.get(key[-1], MISSING) for tools in python_tools]
            else:
                values = managed_values(name, key, configs)
            before_value, after_value, old_value, expected_value, migration_value = values
            # A profile switch must apply its canonical settings even where
            # the PR left the old product file or key untouched.
            retired_key = chrome_to_tauri and key in CHROME_ONLY_KEYS.get(name, ())
            profile_change = replacement and (
                expected_value != migration_value or (retired_key and old_value != expected_value)
            )
            if before_value == after_value and not profile_change:
                continue
            optional_python = (
                name == "pyproject.toml" and expected is not None and key in PYTHON_OPTIONAL_KEYS
            )
            if old_value is expected_value is MISSING and not optional_python:
                continue
            disabled = (not optional_python and old_value is not MISSING and
                        expected_value is MISSING and migration_value is not MISSING)
            if (disabled and not retired_key) or after_value != expected_value:
                failures.append(label)
    return failures


def disabled_checks(before, after, retired=()):
    disabled = [
        option for option in OPTIONAL_CHECKS
        if option not in retired and before.get(option) and not after.get(option)
    ]
    disabled.extend(
        option for option in CHECK_TARGETS if set(before.get(option, ())) - set(after.get(option, ()))
    )
    return [f".copier-answers.yml:{option}" for option in disabled]


def rust_cli_to_tauri(before, after):
    if not (
        before.get("use_rust") is True
        and before.get("rust_verified_distribution")
        and not before.get("use_tauri")
        and after.get("use_tauri") is True
        and not after.get("use_rust")
    ):
        return False
    targets = set(before["rust_release_targets"])
    if not (
        after.get("use_gh_actions_tauri_build") is True
        and after.get("tauri_native_pr_distribution") is True
        and after.get("use_gh_actions_native_pr") is True
        and (after.get("tauri_distribution_smoke") or after.get("tauri_distribution_smoke_script"))
        and targets <= set(after["tauri_release_targets"])
        and targets <= set(after["tauri_native_pr_targets"])
    ):
        raise ValueError(
            "verified Rust CLI migration requires Tauri release and native PR ZIP smoke "
            "on every previous Rust release target"
        )
    return True


def check(base_path, head_path, canonical, head_commit=None):
    base, head = Tree(base_path), Tree(head_path, head_commit)
    rules = policy(base.read(POLICY))
    candidate_rules = policy(head.read(POLICY))
    added_exceptions = sorted(set().union(*(
        proposed - current for current, proposed in zip(rules, candidate_rules, strict=True)
    )))
    if added_exceptions:
        raise ValueError("new downstream exceptions are not allowed; update repo-template first:\n- " +
                         "\n- ".join(added_exceptions))
    before, old_values = answers(base)
    after, new_values = answers(head)
    chrome_to_tauri = (
        old_values.get("use_chrome_extension") is True
        and old_values.get("use_tauri", False) is False
        and new_values.get("use_chrome_extension", False) is False
        and new_values.get("use_tauri") is True
    )
    old_sha, new_sha = sha_at(canonical, before), sha_at(canonical, after)
    ancestor(canonical, old_sha, new_sha)
    ancestor(canonical, new_sha, "HEAD")
    with tempfile.TemporaryDirectory(prefix="repo-template-policy-") as directory:
        root = Path(directory)
        old = render(canonical, old_sha, old_values, root / "base")
        new = old if old_sha == new_sha and old_values == new_values else render(
            canonical, new_sha, new_values, root / "candidate"
        )
        migration = old if old_sha == new_sha else (
            new if old_values == new_values else render(canonical, new_sha, old_values, root / "migration")
        )
        # Read canonical rendered answers, which include defaults and validated types.
        previous, proposed = (
            yaml.safe_load(profile.read(".copier-answers.yml")) for profile in (old, new)
        )
        rust_to_tauri = RUST_CLI_DISTRIBUTION <= old.files and rust_cli_to_tauri(previous, proposed)
        failures = differences(base, head, old, new, migration, rules, chrome_to_tauri, rust_to_tauri)
        if chrome_to_tauri or rust_to_tauri:
            failures.extend(disabled_checks(previous, proposed, RUST_CLI_CHECKS if rust_to_tauri else ()))
    if failures:
        raise ValueError("unapproved local changes; update repo-template first:\n- " +
                         "\n- ".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("base", "head", "template"):
        parser.add_argument(f"--{option}", type=Path, required=True)
    parser.add_argument("--head-commit", help="Read candidate blobs without checking out the commit")
    args = parser.parse_args()
    try:
        check(args.base, args.head, args.template, args.head_commit)
    except (OSError, ValueError, TypeError, yaml.YAMLError, subprocess.SubprocessError) as exc:
        print(f"Template policy: {exc}", file=sys.stderr)
        return 1
    print("Template policy: no unapproved managed changes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
