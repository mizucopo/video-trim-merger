#!/usr/bin/env python3
"""Number main once, then build and publish that exact commit in the same run."""

import argparse
import base64
import hashlib
import json
import os
import platform
import re
import shutil
import signal

# Release commands use argument lists, never a shell.
import subprocess  # nosec B404
import sys
import tarfile
import tempfile
import threading
import time
import tomllib
import zipfile
from contextlib import contextmanager, nullcontext
from http.client import HTTPException
from pathlib import Path
from urllib import error, parse, request

POLICY = ".github/release.json"
TAURI_NUMBERING_TAG = "Repo Template Tauri Release "
NUMBERING_TAG_MARKERS = {
    "tauri_tag_numbering": TAURI_NUMBERING_TAG,
    "python_tag_numbering": "Repo Template Python Release ",
}
LEVELS = {"patch", "minor", "major"}
SHA = re.compile(r"[0-9a-f]{40}\Z")
# The first nonnumeric prerelease character uniquely splits the identifier.
SEMVER = re.compile(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-((?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
    r"(?:\.(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*))?"
    r"(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?\Z"
)


class PreparationError(Exception):
    """A condition requires attention; never silently relax the contract."""


def require(condition, message):
    if not condition:
        raise PreparationError(message)


def canonical(value):
    return json.dumps(
        value, sort_keys=True, ensure_ascii=True, separators=(",", ":")
    ).encode()


def run(*args, data=None, env=None, cwd=None):
    # Executables and argv come from reviewed release code or its validated policy.
    result = subprocess.run(  # nosec B603
        args, input=data, capture_output=True, cwd=cwd, env=env
    )
    require(
        result.returncode == 0,
        f"{args[0]} failed: {result.stderr.decode(errors='replace')[:1000]}",
    )
    return result.stdout


def output(name, value):
    value = str(value)
    require("\n" not in value and "\r" not in value, f"Invalid output: {name}")
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a") as stream:
            stream.write(f"{name}={value}\n")


def safe_path(path):
    require(
        isinstance(path, str)
        and path
        and not path.startswith(("/", "-"))
        and "\\" not in path
        and not any(c in path for c in "\r\n\0")
        and all(part not in {".", "..", ""} for part in path.split("/")),
        f"Invalid repository path: {path!r}",
    )
    return path


def version_key(version, scheme):
    if scheme == "chrome":
        require(
            isinstance(version, str)
            and re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){0,3}", version),
            f"Invalid Chrome version: {version}",
        )
        parts = list(map(int, version.split(".")))
        require(
            any(parts) and max(parts) <= 65535,
            f"Chrome version out of range: {version}",
        )
        return tuple(parts + [0] * (4 - len(parts)))
    match = SEMVER.fullmatch(version) if isinstance(version, str) else None
    require(match, f"Invalid SemVer: {version}")
    core = tuple(map(int, match.groups()[:3]))
    pre = match.group(4)
    # Numeric identifiers precede nonnumeric identifiers; stable follows prerelease.
    if pre is None:
        return core, 1, ()
    identifiers = tuple(
        (0, int(item)) if item.isdigit() else (1, item) for item in pre.split(".")
    )
    return core, 0, identifiers


def policy_version_key(policy, version):
    config = policy["version"]
    scheme = config["scheme"]
    if scheme != "upstream-revision":
        return version_key(version, scheme)
    if config.get("upstream_format") != "semver-python":
        return version_key(version, "semver")
    match = (
        re.fullmatch(
            r"([0-9][0-9A-Za-z.-]*)-python([1-9][0-9]*)\.(0|[1-9][0-9]*)", version
        )
        if isinstance(version, str)
        else None
    )
    require(match, f"Invalid upstream version with Python variant: {version}")
    upstream, major, minor = match.groups()
    return (*version_key(upstream, "semver"), int(major), int(minor))


def bump(version, level, scheme):
    require(level in LEVELS, f"Unsupported release level: {level}")
    version_key(version, scheme)
    if scheme == "chrome":
        parts = list(map(int, version.split(".")))
        parts += [0] * max(0, 3 - len(parts))
        index = {"major": 0, "minor": 1, "patch": len(parts) - 1}[level]
        parts[index] += 1
        require(
            parts[index] <= 65535, f"Chrome {level} component exceeds 65535: {version}"
        )
        for i in range(index + 1, len(parts)):
            parts[i] = 0
        return ".".join(map(str, parts))
    match = SEMVER.fullmatch(version)
    parts = list(map(int, match.groups()[:3]))
    if match.group(4) and level == "patch":
        identifiers = match.group(4).split(".")
        require(
            identifiers[-1].isdigit(),
            "Prerelease needs an explicit numeric channel sequence",
        )
        identifiers[-1] = str(int(identifiers[-1]) + 1)
        return ".".join(map(str, parts)) + "-" + ".".join(identifiers)
    index = {"major": 0, "minor": 1, "patch": 2}[level]
    parts[index] = 1 if level == "major" and parts[0] == 0 else parts[index] + 1
    for i in range(index + 1, 3):
        parts[i] = 0
    return ".".join(map(str, parts))


def revision_number(value):
    require(
        isinstance(value, str) and re.fullmatch(r"r(?:0|[1-9][0-9]*)", value),
        f"Invalid revision: {value!r}; expected rN",
    )
    return int(value[1:])


def publication(policy, version, revision=None):
    spec = policy["publication"]
    if revision is not None:
        revision_number(revision)
    context = {
        "version": version,
        "revision": revision or "r0",
        "revision_suffix": f"-{revision}" if revision not in (None, "r0") else "",
    }
    try:
        tag = spec["release_tag"].format_map(context)
        images = [
            # SemVer cannot contain '_'; preserve metadata without aliasing '-'.
            {**image, "tag": image["tag"].format_map(context).replace("+", "_")}
            for image in spec["images"]
        ]
    except (KeyError, ValueError) as exc:
        raise PreparationError(f"Invalid publication tag template: {exc}") from exc
    run("git", "check-ref-format", f"refs/tags/{tag}")
    for image in images:
        require(
            re.fullmatch(r"[a-z0-9][a-z0-9_-]*", image["name"])
            and image["name"] != "release_tag",
            f"Invalid/reserved publication setting name: {image['name']}",
        )
        require(
            re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}", image["tag"])
            and image["tag"] not in image.get("aliases", [])
            and image["tag"] != "latest",
            f"Invalid immutable image tag: {image['name']}",
        )
        run(
            "git",
            "check-ref-format",
            f"refs/heads/automation/docker-images/{image['tag']}",
        )
    require(
        len({(i["repository"], i["tag"]) for i in images}) == len(images),
        "Duplicate immutable image tags",
    )
    require(
        len({i["name"] for i in images}) == len(images),
        "Duplicate publication setting names",
    )
    require(
        spec.get("latest_image") is None
        or spec["latest_image"] in {i["name"] for i in images},
        "latest_image does not name a declared image",
    )
    return {
        "release_tag": tag,
        **({"rust": rust_config(spec["rust"])} if "rust" in spec else {}),
        "images": images,
        "release_paths": spec["release_paths"],
        "latest_image": spec.get("latest_image"),
        "github_release": spec["github_release"],
        # Historical numbering records may carry an explicit classification.
        "is_prerelease": (
            spec["github_release_prerelease"]
            if "github_release_prerelease" in spec
            else policy["version"]["scheme"] != "chrome"
            and policy_version_key(policy, version)[1] == 0
        ),
    }


def choose(
    policy,
    base_version,
    level,
    explicit_minimum,
    occupied,
    base_revision=None,
    input_version=None,
    explicit_revision=None,
    *,
    initial=False,
):
    scheme = policy["version"]["scheme"]
    if scheme == "upstream-revision":
        version = input_version or base_version
        precedence = policy_version_key(policy, version)
        base_precedence = policy_version_key(policy, base_version)
        require(precedence >= base_precedence, "Upstream version would decrease")
        floor = (
            revision_number(base_revision or "r0") + 1
            if precedence == base_precedence and not initial
            else 0
        )
        if explicit_revision is not None:
            require(
                revision_number(explicit_revision) >= floor,
                "Explicit revision does not meet required increment",
            )
            floor = revision_number(explicit_revision)
        revision = f"r{floor}"
    else:
        pre = SEMVER.fullmatch(base_version).group(4) if scheme == "semver" else None
        if pre and level != "patch":
            require(
                explicit_minimum is not None,
                "Prerelease core/stable transition needs an explicit version minimum",
            )
        if (
            pre
            and level == "patch"
            and not pre.split(".")[-1].isdigit()
            and explicit_minimum is not None
        ):
            # No automatic sequence exists; an explicit transition must exceed base.
            version = base_version
        else:
            version = bump(base_version, level, scheme)
        if explicit_minimum is not None:
            minimum_key = version_key(explicit_minimum, scheme)
            required_key = version_key(version, scheme)
            if scheme == "semver" and required_key[1] == 1:
                # A core increment may start a prerelease at that same core.
                # Existing prerelease patch sequences still use full precedence.
                minimum_key, required_key = minimum_key[0], required_key[0]
            require(
                minimum_key >= required_key
                and version_key(explicit_minimum, scheme)
                > version_key(base_version, scheme),
                f"Explicit minimum {explicit_minimum} does not meet {level} "
                f"increment from {base_version}",
            )
            version = explicit_minimum
        revision = None
    for _ in range(100):
        plan = publication(policy, version, revision)
        require(
            not plan["release_tag"].startswith("-"),
            "Release tag must not start with '-'",
        )
        collisions = occupied(plan)
        if not collisions:
            return version, revision, plan
        next_version, next_revision = (
            (version, f"r{revision_number(revision) + 1}")
            if revision is not None
            else (bump(version, "patch", scheme), None)
        )
        next_plan = publication(policy, next_version, next_revision)
        objects = {
            "release_tag": lambda p: p["release_tag"],
            **{
                image["name"]: lambda p, name=image["name"]: next(
                    i["tag"] for i in p["images"] if i["name"] == name
                )
                for image in plan["images"]
            },
        }
        for name in collisions:
            require(name in objects, f"Unknown collision target: {name}")
            require(
                objects[name](plan) != objects[name](next_plan),
                f"Publication setting {name} cannot advance its colliding tag",
            )
        version, revision = next_version, next_revision
    raise PreparationError(
        "No unused version after 100 candidates; inspect publication settings"
    )


def get_field(data, keys):
    for key in keys:
        require(
            isinstance(data, list) if isinstance(key, int) else isinstance(data, dict),
            "Version path container does not match its key",
        )
        data = data[key]
    return data


def lock_package_index(data, spec):
    matches = [
        index
        for index, package in enumerate(data.get("package", []))
        if package.get("name") == spec["package"]
        and (not spec.get("package_manifest") or "source" not in package)
    ]
    if not matches and spec.get("optional_package"):
        return None
    require(len(matches) == 1, f"Missing or ambiguous root package in {spec['path']}")
    return matches[0]


def read_field(blob, spec):
    text = blob.decode()
    if spec["format"] == "text":
        require(
            len(text.strip().splitlines()) == 1,
            f"Expected one version line: {spec['path']}",
        )
        return text.strip()
    data = json.loads(text) if spec["format"] == "json" else tomllib.loads(text)
    if spec["format"] == "toml-lock":
        index = lock_package_index(data, spec)
        return data["package"][index]["version"] if index is not None else None
    return get_field(data, spec["key"])


def json_field_span(text, keys, index=0):
    """Locate one JSON value without changing whitespace or other fields."""
    decoder = json.JSONDecoder()

    def space(index):
        while index < len(text) and text[index].isspace():
            index += 1
        return index

    index = space(index)
    if not keys:
        _, end = decoder.raw_decode(text, index)
        return index, end
    opening = text[index]
    require(opening in {"{", "["}, "JSON version path is not a container")
    closing = "}" if opening == "{" else "]"
    index, ordinal = space(index + 1), 0
    while text[index] != closing:
        if opening == "{":
            key, index = decoder.raw_decode(text, index)
            index = space(index)
            require(text[index] == ":", "Invalid JSON property")
            index = space(index + 1)
        else:
            key = ordinal
        _, end = decoder.raw_decode(text, index)
        if key == keys[0]:
            return json_field_span(text, keys[1:], index)
        index = space(end)
        if text[index] != ",":
            break
        index, ordinal = space(index + 1), ordinal + 1
    raise PreparationError("JSON version field was not found")


def cargo_dependency_ids(packages, name):
    matches = [package for package in packages if package["name"] == name]
    versions = [package["version"] for package in matches]
    if len(matches) == 1:
        return [name]
    identifiers = []
    for package in matches:
        version = package["version"]
        identifier = f"{name} {version}"
        if "source" in package and versions.count(version) > 1:
            identifier += f" ({package['source']})"
        identifiers.append(identifier)
    return identifiers


def update_cargo_dependency_ids(text, previous, packages, name):
    # Cargo qualifies dependency references when crates share a name or version.
    current = cargo_dependency_ids(packages, name)
    replacements = {
        old: new for old, new in zip(previous, current, strict=True) if old != new
    }
    if not replacements:
        return text
    for package in packages:
        if "dependencies" in package:
            package["dependencies"] = [
                replacements.get(dependency, dependency)
                for dependency in package["dependencies"]
            ]
    return re.sub(
        r'^([ \t]*)"([^"\n]+)"(?=,[ \t]*$)',
        lambda match: (
            match[1] + json.dumps(replacements[match[2]])
            if match[2] in replacements
            else match[0]
        ),
        text,
        flags=re.M,
    )


def write_field(blob, spec, value):
    old = read_field(blob, spec)
    if old == value or (old is None and spec.get("optional_package")):
        return blob
    if spec["format"] == "text":
        return (value + "\n").encode()
    if spec["format"] == "json":
        text = blob.decode()
        start, end = json_field_span(text, spec["key"])
        updated = text[:start] + json.dumps(value, ensure_ascii=False) + text[end:]
        expected = json.loads(text)
        get_field(expected, spec["key"][:-1])[spec["key"][-1]] = value
        require(json.loads(updated) == expected, "Unexpected JSON version changes")
        return updated.encode()
    text = blob.decode()
    expected = tomllib.loads(text)
    if spec["format"] == "toml-lock":
        chunks = re.split(r"(?=^\[\[package\]\]\s*$)", text, flags=re.M)
        packages = expected["package"]
        require(
            len(chunks) == len(packages) + 1,
            f"Cannot locate packages in {spec['path']}",
        )
        index = lock_package_index(expected, spec)
        package_block = index + 1
        chunks[package_block], count = re.subn(
            r'^version\s*=\s*"[^"\n]*"',
            f'version = "{value}"',
            chunks[package_block],
            count=1,
            flags=re.M,
        )
        text = "".join(chunks)
        previous_ids = (
            cargo_dependency_ids(packages, spec["package"])
            if spec.get("package_manifest")
            else ()
        )
        packages[index]["version"] = value
        if previous_ids:
            text = update_cargo_dependency_ids(
                text, previous_ids, packages, spec["package"]
            )
    else:
        section = ".".join(spec["key"][:-1])
        pattern = r"(^\[" + re.escape(section) + r"\][^\n]*\n)(.*?)(?=^\[|\Z)"
        match = re.search(pattern, text, re.M | re.S)
        require(match, f"Missing version table: {spec['path']}")
        body, count = re.subn(
            r"^" + re.escape(spec["key"][-1]) + r'\s*=\s*"[^"\n]*"',
            f'{spec["key"][-1]} = "{value}"',
            match.group(2),
            count=1,
            flags=re.M,
        )
        text = text[: match.start(2)] + body + text[match.end(2) :]
        get_field(expected, spec["key"][:-1])[spec["key"][-1]] = value
    require(
        count == 1 and read_field(text.encode(), spec) == value,
        f"Cannot safely update {spec['path']}",
    )
    require(
        expected == tomllib.loads(text), f"Unexpected TOML changes in {spec['path']}"
    )
    return text.encode()


class Git:
    def __init__(self, root="."):
        self.root = str(Path(root).resolve())

    def command(self, *args, data=None, env=None):
        return run(
            "git",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
            self.root,
            *args,
            data=data,
            env=env,
        )

    def text(self, *args):
        return self.command(*args).decode().strip()

    def entries(self, tree):
        result = {}
        for line in self.command("ls-tree", "-rz", tree).split(b"\0"):
            if not line:
                continue
            header, path = line.split(b"\t", 1)
            mode, kind, oid = header.decode().split()
            result[path.decode()] = (mode, kind, oid)
        return result

    def blob(self, tree, path, optional=False):
        entry = self.entries(tree).get(safe_path(path))
        if entry is None and optional:
            return None
        require(
            entry and entry[0] in {"100644", "100755"} and entry[1] == "blob",
            f"Missing regular data file: {path} at {tree}",
        )
        return self.command("cat-file", "blob", entry[2])

    def patch_tree(self, tree, changes, modes=None):
        entries = self.entries(tree)
        with tempfile.TemporaryDirectory() as directory:
            env = {**os.environ, "GIT_INDEX_FILE": str(Path(directory) / "index")}
            self.command("read-tree", tree, env=env)
            for path, data in changes.items():
                safe_path(path)
                if data is None:
                    self.command("update-index", "--force-remove", "--", path, env=env)
                else:
                    mode = (modes or {}).get(path, entries.get(path, ("100644",))[0])
                    require(
                        mode in {"100644", "100755"},
                        f"Cannot update nonregular file: {path}",
                    )
                    oid = (
                        self.command("hash-object", "-w", "--stdin", data=data)
                        .decode()
                        .strip()
                    )
                    self.command(
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        f"{mode},{oid},{path}",
                        env=env,
                    )
            return self.command("write-tree", env=env).decode().strip()

    def fetch_main(self):
        self.command("fetch", "origin", "main", "--tags")
        return self.text("rev-parse", "FETCH_HEAD")

    def ancestors(self, commit):
        return self.text("rev-list", "--first-parent", commit).splitlines()

    def commit(self, tree, parent, message):
        return (
            self.command("commit-tree", tree, "-p", parent, data=message.encode())
            .decode()
            .strip()
        )

    def tag_object(self, commit, tag, marker=None, trailers=""):
        headers = self.text("cat-file", "commit", commit).partition("\n\n")[0]
        ident = next(
            line.removeprefix("committer ")
            for line in headers.splitlines()
            if line.startswith("committer ")
        )
        ident = f"{ident.rsplit(' ', 2)[0]} {int(time.time())} +0000"
        subject = f"{marker or 'Release '}{tag}"
        data = (
            f"object {commit}\ntype commit\ntag {tag}\ntagger {ident}\n\n"
            f"{subject}\n{trailers}"
        )
        return self.command("mktag", data=data.encode()).decode().strip()


def read_version(git, tree, policy, allow_missing=False, allow_legacy_prefix=False):
    specs = policy["version"]["sources"]
    require(specs, "No version sources declared")
    values = []
    for spec in specs:
        blob = git.blob(tree, spec["path"], allow_missing)
        if blob is None:
            continue
        try:
            value = read_field(blob, spec)
        except (
            KeyError,
            IndexError,
        ):
            if not allow_missing:
                raise
            continue
        if (
            allow_legacy_prefix
            and policy["version"]["scheme"] == "semver"
            and spec["path"] == "version"
            and spec["format"] == "text"
        ):
            # Only the pre-adoption plain source used tag-form versions.
            value = value.removeprefix("v")
        if allow_missing:
            # A new field may be absent; existing fields must still be valid.
            policy_version_key(policy, value)
        values.append(value)
    require(len(set(values)) <= 1, "Declared version sources disagree")
    if len(values) != len(specs):
        return None
    policy_version_key(policy, values[0])
    return values[0]


def update_versions(git, tree, policy, version, revision):
    changes = {}
    for spec in policy["version"]["sources"] + policy["version"].get("locks", []):
        path = spec["path"]
        blob = changes.get(path)
        if blob is None:
            blob = git.blob(tree, path, spec.get("optional", False))
        if blob is None:
            continue
        if manifest := spec.get("package_manifest"):
            manifest_data = tomllib.loads(git.blob(tree, manifest).decode())
            spec = {**spec, "package": manifest_data["package"]["name"]}
        changes[path] = write_field(blob, spec, version)
    if revision is not None:
        changes[policy["version"]["revision_path"]] = (revision + "\n").encode()
    return git.patch_tree(tree, changes)


GITHUB_REQUEST_TIMEOUT = 30
GITHUB_READ_ATTEMPTS = 3
GITHUB_READ_FAILURE_LIMIT = 12
GITHUB_TEMPORARY_STATUSES = {502, 503, 504}


class GitHubTemporaryError(PreparationError):
    """A gateway failure or network timeout."""


class GitHubReadBudget:
    def __init__(self):
        self.deadline = None
        self.failures = 0

    def record_failure(self, started):
        if self.deadline is None:
            delays = sum(range(1, GITHUB_READ_ATTEMPTS))
            self.deadline = (
                started + GITHUB_REQUEST_TIMEOUT * GITHUB_READ_ATTEMPTS + delays
            )
        self.failures += 1

    def timeout_at(self, now):
        if self.deadline is None:
            return GITHUB_REQUEST_TIMEOUT
        return min(GITHUB_REQUEST_TIMEOUT, self.deadline - now)


class GitHubRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        old = parse.urlsplit(req.full_url)
        new = parse.urlsplit(newurl)
        require(
            new.scheme == "https"
            and new.hostname == old.hostname
            and (new.port or 443) == (old.port or 443)
            and new.username is None
            and new.password is None,
            "GitHub API redirect changed the HTTPS origin",
        )
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def github_open(req, *, timeout):
    # Keep authentication for same-origin repository renames only.
    return request.build_opener(GitHubRedirect()).open(req, timeout=timeout)


def github_read_failure(operation, exc, attempt):
    print(
        f"::warning::{operation}: {exc} (attempt {attempt}/{GITHUB_READ_ATTEMPTS})",
        file=sys.stderr,
        flush=True,
    )


def github_read_recovered(operation, attempt):
    print(
        f"{operation}: GitHub API responded on attempt "
        f"{attempt}/{GITHUB_READ_ATTEMPTS}",
        file=sys.stderr,
        flush=True,
    )


def github_read_timeout(_signum, _frame):
    raise TimeoutError


@contextmanager
def github_request_timeout(seconds):
    # API reads in Actions run on the main thread on Linux. Bound the entire
    # attempt, including a server that sends data before each socket timeout.
    if (
        not hasattr(signal, "setitimer")
        or threading.current_thread() is not threading.main_thread()
    ):
        yield
        return
    previous = signal.signal(signal.SIGALRM, github_read_timeout)
    try:
        signal.setitimer(signal.ITIMER_REAL, seconds)
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


class GitHubAPI:
    API_VERSION = "2022-11-28"

    def __init__(self, repository=None):
        self.repository = repository or os.environ["GITHUB_REPOSITORY"]
        self.root = os.environ.get("GITHUB_API_URL", "https://api.github.com")

    def api(
        self,
        path,
        method="GET",
        payload=None,
        missing=False,
        raw=False,
        *,
        budget=None,
    ):
        url = (
            os.environ.get("GITHUB_GRAPHQL_URL", self.root + path)
            if path == "/graphql"
            else self.root + path
        )
        endpoint = parse.urlsplit(url)
        require(
            endpoint.scheme == "https"
            and bool(endpoint.hostname)
            and endpoint.username is None
            and endpoint.password is None,
            "GitHub API endpoint must be an HTTPS URL without credentials",
        )
        headers = {
            "Authorization": f"Bearer {os.environ['GH_TOKEN']}",
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": self.API_VERSION,
            "Content-Type": "application/json",
        }
        data = canonical(payload) if payload is not None else None
        req = request.Request(url, headers=headers, data=data, method=method)
        if method != "GET":
            return self._request(req, path, missing, raw, False, GITHUB_REQUEST_TIMEOUT)

        paged = budget is not None
        budget = budget or GitHubReadBudget()
        operation = f"GitHub REST GET {path}"
        exhausted = f"{operation}: retry budget exhausted"
        for attempt in range(1, GITHUB_READ_ATTEMPTS + 1):
            started = time.monotonic()
            timeout = budget.timeout_at(started)
            require(timeout > 0, exhausted)
            try:
                value = self._request(req, path, missing, raw, paged, timeout)
            except GitHubTemporaryError as exc:
                github_read_failure(operation, exc, attempt)
                budget.record_failure(started)
                if (
                    attempt == GITHUB_READ_ATTEMPTS
                    or budget.failures >= GITHUB_READ_FAILURE_LIMIT
                    or budget.timeout_at(time.monotonic() + attempt) <= 0
                ):
                    raise PreparationError(exhausted) from None
                time.sleep(attempt)
            else:
                if attempt > 1:
                    github_read_recovered(operation, attempt)
                return value

    def _request(self, req, path, missing, raw, paged, timeout):
        deadline = (
            github_request_timeout(timeout)
            if req.method == "GET" or path == "/graphql"
            else nullcontext()
        )
        try:
            with deadline, github_open(req, timeout=timeout) as response:
                if req.method == "GET":
                    require(
                        response.status == 200,
                        f"Unexpected GitHub HTTP {response.status} for {path}",
                    )
                body = response.read()
                has_next = paged and bool(
                    re.search(
                        r';\s*rel="next"(?:\s*[,;]|\s*$)',
                        response.headers.get("Link", ""),
                    )
                )
        except error.HTTPError as exc:
            exc.close()
            if missing and exc.code == 404:
                return None
            if exc.code in GITHUB_TEMPORARY_STATUSES:
                raise GitHubTemporaryError(f"HTTP {exc.code}") from None
            raise PreparationError(
                f"GitHub API {req.method} {path}: HTTP {exc.code}; "
                "check token and permissions"
            ) from None
        except error.URLError as exc:
            if isinstance(exc.reason, TimeoutError):
                raise GitHubTemporaryError("communication timeout") from None
            raise PreparationError(
                f"GitHub API unavailable: {type(exc.reason).__name__}"
            ) from None
        except TimeoutError:
            raise GitHubTemporaryError("communication timeout") from None
        except HTTPException:
            raise PreparationError(f"Invalid GitHub HTTP response for {path}") from None
        if raw:
            return body.decode()
        if req.method != "GET":
            return json.loads(body) if body else None

        try:
            value = json.loads(body)
        except ValueError:
            raise PreparationError(f"Invalid GitHub JSON for {path}") from None
        require(isinstance(value, (dict, list)), f"Invalid GitHub response for {path}")
        return (value, has_next) if paged else value

    def repo(self, path="", **kwargs):
        return self.api(f"/repos/{self.repository}{path}", **kwargs)

    def pages(self, path, key=None):
        result = []
        # Resume the failed page while sharing this listing's recovery budget.
        budget = GitHubReadBudget()
        separator = "&" if "?" in path else "?"
        for page in range(1, 1001):
            value, has_next = self.repo(
                f"{path}{separator}per_page=100&page={page}", budget=budget
            )
            if key is not None:
                require(isinstance(value, dict), f"Invalid GitHub page for {path}")
                value = value.get(key)
            require(
                isinstance(value, list) and all(isinstance(row, dict) for row in value),
                f"Invalid GitHub pagination response for {path}, page {page}",
            )
            result.extend(value)
            if not has_next:
                return result
        raise PreparationError("GitHub pagination exceeded 1000 pages")

    def read_json(self, path, *, paginate=False, missing=False):
        require(
            path.startswith("/"), "GitHub API read requires a repository-relative path"
        )
        if paginate:
            return self.pages(path)
        value = self.repo(path, missing=missing)
        require(
            isinstance(value, dict) or (missing and value is None),
            f"Invalid GitHub object for {path}",
        )
        return value


class GitHub(GitHubAPI):
    API_VERSION = "2026-03-10"

    ASSOCIATION_BATCH_SIZE = 50
    ASSOCIATION_SMALL_BATCH_SIZE = 10
    ASSOCIATION_PAGE_SIZE = 100
    ASSOCIATION_SMALL_PAGE_SIZE = 25
    ASSOCIATION_FAILURE_LIMIT = GITHUB_READ_FAILURE_LIMIT
    ASSOCIATION_RECOVERY_LIMIT = 100

    def __init__(self, repository=None):
        super().__init__(repository)
        self.association_batch_size = self.ASSOCIATION_BATCH_SIZE
        self.association_page_size = self.ASSOCIATION_PAGE_SIZE
        self.association_failures = 0
        self.association_recovery_requests = 0

    def commit_prs(self, commits):
        for _, candidates in self.commit_associations(commits):
            yield from candidates

    def _association_repository(self, pending):
        if self.association_failures:
            # Include successful requests after a timeout, even after splitting.
            require(
                self.association_recovery_requests < self.ASSOCIATION_RECOVERY_LIMIT,
                "GitHub commit association recovery request budget exhausted",
            )
            self.association_recovery_requests += 1
        owner, name = self.repository.split("/")
        declarations = ["$owner:String!", "$name:String!"]
        variables = {"owner": owner, "name": name}
        fields = []
        for alias, (sha, cursor) in pending.items():
            declarations.extend([f"${alias}:GitObjectID!", f"${alias}After:String"])
            variables.update({alias: sha, alias + "After": cursor})
            fields.append(
                f"{alias}:object(oid:${alias}) "
                "{ ... on Commit { "
                f"associatedPullRequests(first:{self.association_page_size},"
                f"after:${alias}After) "
                "{ nodes { number merged baseRefName } "
                "pageInfo { hasNextPage endCursor } } } }"
            )
        query = (
            f"query({','.join(declarations)}) "
            "{ repository(owner:$owner,name:$name) { " + " ".join(fields) + " } }"
        )
        try:
            result = self.api(
                "/graphql",
                method="POST",
                payload={"query": query, "variables": variables},
            )
        except ValueError:
            raise PreparationError("Invalid GitHub commit association JSON") from None
        require(
            isinstance(result, dict) and not result.get("errors"),
            "GitHub commit association query failed",
        )
        data = result.get("data")
        repository = data.get("repository") if isinstance(data, dict) else None
        require(
            isinstance(repository, dict) and repository,
            "GitHub commit association repository unavailable",
        )
        return repository

    def _association_results(self, pending):
        remaining = list(pending.items())
        start = 0
        attempt = 1
        recovering = False
        while start < len(remaining):
            chunk = dict(remaining[start : start + self.association_batch_size])
            operation = (
                f"GitHub commit association lookup ({len(chunk)} commits, "
                f"page size {self.association_page_size})"
            )
            try:
                repository = self._association_repository(chunk)
            except GitHubTemporaryError as exc:
                recovering = True
                self.association_failures += 1
                github_read_failure(operation, exc, attempt)
                # The limit covers all batches, pages and recalculations.
                if self.association_failures >= self.ASSOCIATION_FAILURE_LIMIT:
                    raise PreparationError(
                        "GitHub commit association retry budget exhausted "
                        f"after {self.association_failures} temporary failures"
                    ) from None
                if attempt < GITHUB_READ_ATTEMPTS:
                    time.sleep(attempt)
                    attempt += 1
                    continue
                if len(chunk) > 1:
                    self.association_batch_size = (
                        self.ASSOCIATION_SMALL_BATCH_SIZE
                        if len(chunk) > self.ASSOCIATION_SMALL_BATCH_SIZE
                        else 1
                    )
                elif self.association_page_size > self.ASSOCIATION_SMALL_PAGE_SIZE:
                    self.association_page_size = self.ASSOCIATION_SMALL_PAGE_SIZE
                else:
                    raise PreparationError(
                        "GitHub API could not return commit associations "
                        "for a single commit with a reduced page size"
                    ) from None
                print(
                    "GitHub commit association lookup reduced to "
                    f"{self.association_batch_size} commits per query and "
                    f"{self.association_page_size} PRs per page",
                    file=sys.stderr,
                    flush=True,
                )
                attempt = 1
                continue
            if recovering:
                github_read_recovered(operation, attempt)
            for alias, (sha, cursor) in chunk.items():
                yield alias, sha, cursor, repository.get(alias)
            start += len(chunk)
            attempt = 1
            recovering = False

    def commit_associations(self, commits):
        batch_size = self.ASSOCIATION_BATCH_SIZE
        for start in range(0, len(commits), batch_size):
            batch = commits[start : start + batch_size]
            associations = {sha: [] for sha in batch}
            pending = {f"c{index}": (sha, None) for index, sha in enumerate(batch)}
            for _ in range(1000):
                following = {}
                for alias, sha, cursor, commit in self._association_results(pending):
                    connection = (
                        commit.get("associatedPullRequests")
                        if isinstance(commit, dict)
                        else None
                    )
                    require(
                        isinstance(connection, dict),
                        f"Missing PR association evidence for {sha}",
                    )
                    nodes, page = connection.get("nodes"), connection.get("pageInfo")
                    require(
                        isinstance(nodes, list)
                        and all(
                            isinstance(node, dict)
                            and type(node.get("number")) is int
                            and node["number"] > 0
                            and type(node.get("merged")) is bool
                            and isinstance(node.get("baseRefName"), str)
                            for node in nodes
                        )
                        and isinstance(page, dict)
                        and type(page.get("hasNextPage")) is bool
                        and "endCursor" in page,
                        f"Incomplete PR association evidence for {sha}",
                    )
                    associations[sha].extend(nodes)
                    if page["hasNextPage"]:
                        after = page.get("endCursor")
                        require(
                            isinstance(after, str) and after and after != cursor,
                            "Invalid PR association cursor",
                        )
                        following[alias] = (sha, after)
                pending = following
                if not pending:
                    break
            else:
                raise PreparationError(
                    "GitHub PR association pagination exceeded 1000 pages"
                )
            # Finish every page before selecting a PR. Preserve main ancestry
            # order even when older commits need additional association pages.
            for sha in batch:
                yield sha, associations[sha]


def policy_at(git, commit):
    policy = json.loads(git.blob(commit, POLICY))
    require(
        set(policy) == {"version", "publication"},
        "release.json requires version and publication only",
    )
    version = policy["version"]
    if "upstream_format" in version:
        require(
            version["scheme"] == "upstream-revision"
            and version["upstream_format"] in ("semver", "semver-python"),
            "Invalid upstream_format for automatic upstream-revision",
        )
    if "initial_revision_zero" in version:
        require(
            type(version["initial_revision_zero"]) is bool
            and version["scheme"] == "upstream-revision"
            and version.get("revision_path"),
            "initial_revision_zero requires a numbered upstream-revision path",
        )
    if "github_release_prerelease" in policy["publication"]:
        require(
            type(policy["publication"]["github_release_prerelease"]) is bool,
            "github_release_prerelease must be boolean",
        )
    publish = policy["publication"]
    tag_modes = NUMBERING_TAG_MARKERS.keys() & publish.keys()
    if tag_modes:
        require(
            len(tag_modes) == 1
            and (
                publish.get("python_tag_numbering") == "auto"
                or all(publish[mode] is True for mode in tag_modes)
            )
            and version["scheme"] == "semver"
            and publish["github_release"] is True
            and not publish["images"],
            "Tag-only numbering requires a SemVer GitHub Release",
        )
    if "python_tag_numbering" in tag_modes:
        source = {
            "path": "pyproject.toml",
            "format": "toml",
            "key": ["project", "version"],
        }
        require(
            version["sources"] == [source]
            and any(
                spec["path"] == "uv.lock"
                and spec["format"] == "toml-lock"
                and not spec.get("optional")
                and not spec.get("optional_package")
                for spec in version.get("locks", [])
            ),
            "Python tag-only numbering requires pyproject.toml and uv.lock",
        )
    return policy


def python_numbering_destination():
    # This workflow only runs on main. Freeze the choice on the candidate so
    # later jobs and reruns never reinterpret a change in branch protection.
    protected = os.environ.get("GITHUB_REF_PROTECTED", "").lower()
    require(protected in ("true", "false"), "Expected GITHUB_REF_PROTECTED on main")
    return "tag" if protected == "true" else "main"


def classification(pr):
    labels = [
        label["name"] for label in pr["labels"] if label["name"].startswith("release:")
    ]
    if not labels:
        return None
    require(
        len(labels) == 1 and labels[0][8:] in LEVELS,
        f"PR #{pr['number']} needs exactly one release:patch/minor/major label",
    )
    require(
        bool(re.sub(r"<!--.*?(?:-->|$)", "", pr.get("body") or "", flags=re.S).strip()),
        f"PR #{pr['number']} needs a classification reason in its body",
    )
    return labels[0][8:]


def record_at(git, commit):
    message = git.text("show", "-s", "--format=%B", commit)
    lines = message.splitlines()
    # A marker quoted in ordinary prose is not a record. Once release fields
    # appear, validate the entire record, including missing or invalid fields.
    if "Repo-Template-Release: 1" not in lines or not any(
        line.startswith("Release-") for line in lines
    ):
        return None
    fields = {}
    for line in lines:
        if line.startswith("Release-"):
            key, sep, value = line.partition(":")
            require(sep and key[8:] not in fields, "Invalid release commit trailers")
            fields[key[8:]] = value.strip()
    policy = policy_at(git, commit)
    publish = policy["publication"]
    required_fields = {"Source", "Run", "Tag", "Version", "PRs"}
    if publish.get("python_tag_numbering") == "auto":
        required_fields.add("Python-Commit")
        require(
            fields.get("Python-Commit") in ("main", "tag"),
            "Invalid Python release destination",
        )
    require(set(fields) - {"Base"} == required_fields, "Invalid release commit record")
    require(
        SHA.fullmatch(fields["Source"]) and fields["Run"].isdigit(),
        "Invalid release source/run",
    )
    require(
        git.text("rev-list", "--parents", "-n", "1", commit).split()
        == [commit, fields["Source"]],
        "Release source must be the sole parent",
    )
    require(
        read_version(git, commit, policy) == fields["Version"],
        "Release version differs from its record",
    )
    plan = publication_at(git, commit, policy)
    require(plan["release_tag"] == fields["Tag"], "Release tag differs from its record")
    allowed = {
        spec["path"]
        for spec in policy["version"]["sources"] + policy["version"].get("locks", [])
    }
    if policy["version"].get("revision_path"):
        allowed.add(policy["version"]["revision_path"])
    changed = set(
        git.text(
            "diff-tree", "--no-commit-id", "--name-only", "-r", commit
        ).splitlines()
    )
    require(changed <= allowed, "Release commit changes files outside version metadata")
    require(
        fields.get("Base", "-") == "-" or SHA.fullmatch(fields["Base"]),
        "Invalid release numbering baseline",
    )
    fields["commit"] = commit
    # Legacy Python and Tauri tag policies have no destination trailer.
    for mode, marker in NUMBERING_TAG_MARKERS.items():
        if mode in publish and fields.get("Python-Commit") != "main":
            fields["tag_marker"] = marker
    return fields


def numbered_tags(git):
    rows = git.command(
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(*objectname)"
        "%00%(contents:subject)",
        "refs/tags",
    ).split(b"\n")
    tags = []
    markers = tuple(marker.encode() for marker in NUMBERING_TAG_MARKERS.values())
    for row in rows:
        if not row:
            continue
        ref, oid, kind, commit, subject = row.split(b"\0", 4)
        if kind != b"tag" or not subject.startswith(markers):
            continue
        name = ref.removeprefix(b"refs/tags/")
        tag = name.decode()
        commit = commit.decode()
        require(
            SHA.fullmatch(commit)
            and any(subject == marker + name for marker in markers),
            f"Invalid numbering tag: {tag}",
        )
        tags.append((ref, oid, tag, commit, subject))
    if not tags:
        return []
    remote_rows = git.command("ls-remote", "--refs", "--tags", "origin").split(b"\n")
    remote = {ref: oid for oid, ref in (row.split(b"\t") for row in remote_rows if row)}
    result = []
    for ref, oid, tag, commit, subject in tags:
        require(remote.get(ref) == oid, f"Numbering tag changed: {tag}")
        annotation = git.text("cat-file", "tag", oid.decode())
        headers = annotation.split("\n\n", 1)[0].splitlines()
        require(
            headers[:3] == [f"object {commit}", "type commit", f"tag {tag}"],
            f"Numbering tag does not point directly to its commit: {tag}",
        )
        record = record_at(git, commit)
        require(
            record
            and record.get("tag_marker")
            and record["Tag"] == tag
            and subject == (record["tag_marker"] + tag).encode(),
            f"Tag does not match a numbering record: {tag}",
        )
        result.append(record)
    return result


def numbering_source(record):
    return record["Source"] if record.get("tag_marker") else record["commit"]


def records(git, main):
    commits = git.text(
        "log",
        "--first-parent",
        "--format=%H",
        "--grep=^Repo-Template-Release: 1$",
        main,
    )
    history = [
        record
        for commit in commits.splitlines()
        if (record := record_at(git, commit)) is not None
        and not record.get("tag_marker")
    ]
    tags = numbered_tags(git)
    history.extend(tags)
    require(
        len({record["Run"] for record in history}) == len(history),
        "Ambiguous numbering records for the same run",
    )
    if not tags:
        return history
    positions = {sha: index for index, sha in enumerate(git.ancestors(main))}
    sources = [numbering_source(record) for record in history]
    require(
        set(sources) <= positions.keys() and len(sources) == len(set(sources)),
        "Numbering tags must identify distinct commits on main",
    )
    return sorted(history, key=lambda record: positions[numbering_source(record)])


def publication_at(git, commit, policy=None):
    policy = policy or policy_at(git, commit)
    version = read_version(git, commit, policy)
    revision_path = policy["version"].get("revision_path")
    revision = (
        (git.blob(commit, revision_path, True) or b"r0").decode().strip()
        if revision_path
        else None
    )
    return publication(policy, version, revision)


class NoRegistryRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, _req, _fp, _code, _msg, _headers, _newurl):
        return None


def registry_open(req):
    # Credentials and scoped tokens must stay on their fixed HTTPS endpoints.
    return request.build_opener(NoRegistryRedirect()).open(req, timeout=30)


def registry_json(url, headers=None, payload=None, missing=False):
    headers = dict(headers or {})
    data = canonical(payload) if payload is not None else None
    if data is not None:
        headers["Content-Type"] = "application/json"
    try:
        with registry_open(
            request.Request(url, data=data, headers=headers)
        ) as response:
            return json.load(response)
    except error.HTTPError as exc:
        exc.close()
        if missing and exc.code == 404:
            return None
        raise PreparationError(
            f"Registry lookup failed: HTTP {exc.code} at {url}"
        ) from exc
    except (error.URLError, ValueError, OSError) as exc:
        raise PreparationError(f"Registry lookup failed at {url}") from exc


def registry_head_digest(url, headers):
    try:
        with registry_open(
            request.Request(url, headers=headers, method="HEAD")
        ) as response:
            require(
                response.status == 200,
                f"Registry lookup failed: HTTP {response.status} at {url}",
            )
            # Only HTTP 404 is absent; a missing digest must fail validation.
            return response.headers.get("Docker-Content-Digest") or ""
    except error.HTTPError as exc:
        exc.close()
        if exc.code == 404:
            return None
        raise PreparationError(
            f"Registry lookup failed: HTTP {exc.code} at {url}"
        ) from exc
    except (error.URLError, ValueError, OSError) as exc:
        raise PreparationError(f"Registry lookup failed at {url}") from exc


def image_digest(image):
    if image.get("registry", "dockerhub") == "ecr":
        # AWS CLI is runner-installed; argv is explicit and no shell is invoked.
        result = subprocess.run(  # nosec B603, B607
            [
                "aws",
                "ecr",
                "describe-images",
                "--registry-id",
                image["account"],
                "--region",
                image["region"],
                "--repository-name",
                image["repository"],
                "--image-ids",
                ("imageDigest=" if image["tag"].startswith("sha256:") else "imageTag=")
                + image["tag"],
            ],
            capture_output=True,
        )
        if result.returncode:
            require(
                b"ImageNotFoundException" in result.stderr,
                f"ECR lookup failed for {image['name']}",
            )
            return None
        rows = json.loads(result.stdout)["imageDetails"]
        require(len(rows) == 1, "ECR returned ambiguous image state")
        digests = [rows[0].get("imageDigest")]
    else:
        headers, credentials = {}, {}
        if os.environ.get("DOCKERHUB_TOKEN"):
            require(
                os.environ.get("DOCKERHUB_USERNAME"), "DOCKERHUB_USERNAME is required"
            )
            auth = registry_json(
                "https://hub.docker.com/v2/auth/token",
                payload={
                    "identifier": os.environ["DOCKERHUB_USERNAME"],
                    "secret": os.environ["DOCKERHUB_TOKEN"],
                },
            )
            token = auth.get("access_token") if isinstance(auth, dict) else None
            require(
                isinstance(token, str) and token,
                "Docker Hub did not return an access token",
            )
            headers["Authorization"] = "Bearer " + token
            basic = (
                f"{os.environ['DOCKERHUB_USERNAME']}:{os.environ['DOCKERHUB_TOKEN']}"
            )
            credentials["Authorization"] = (
                "Basic " + base64.b64encode(basic.encode()).decode()
            )
        root = f"https://hub.docker.com/v2/repositories/{image['repository']}/"
        require(
            isinstance(registry_json(root, headers), dict),
            "Docker Hub returned invalid repository metadata",
        )  # A private/unknown repository is not an absent tag.
        # Hub tag metadata may lag behind an image that the registry already serves.
        auth = registry_json(
            "https://auth.docker.io/token?"
            + parse.urlencode(
                {
                    "service": "registry.docker.io",
                    "scope": f"repository:{image['repository']}:pull",
                }
            ),
            credentials,
        )
        token = (
            (auth.get("token") or auth.get("access_token"))
            if isinstance(auth, dict)
            else None
        )
        require(
            isinstance(token, str) and token,
            "Docker registry did not return an access token",
        )
        digest = registry_head_digest(
            "https://registry-1.docker.io/v2/"
            + parse.quote(image["repository"], safe="/")
            + "/manifests/"
            + parse.quote(image["tag"], safe=""),
            {
                "Authorization": "Bearer " + token,
                "Accept": (
                    "application/vnd.docker.distribution.manifest.v2+json, "
                    "application/vnd.docker.distribution.manifest.list.v2+json, "
                    "application/vnd.oci.image.manifest.v1+json, "
                    "application/vnd.oci.image.index.v1+json"
                ),
            },
        )
        if digest is None:
            return None
        digests = [digest]
    require(
        digests
        and all(
            isinstance(d, str) and re.fullmatch(r"sha256:[0-9a-f]{64}", d)
            for d in digests
        ),
        f"Registry returned no verifiable digest for {image['name']}",
    )
    return "|".join(sorted(set(digests)))


def verify_published_image(image):
    attempts, interval = 6, 5
    for attempt in range(1, attempts + 1):
        digest = image_digest(image)
        if digest is not None:
            return digest
        if attempt < attempts:
            print(
                f"Published image is not visible ({attempt}/{attempts}); "
                f"retrying in {interval} seconds",
                file=sys.stderr,
            )
            time.sleep(interval)
    raise PreparationError(
        f"Published image is still missing after {attempts} attempts "
        f"with a {interval}-second retry interval"
    )


def remote_collisions(gh, plan):
    tag = parse.quote(plan["release_tag"], safe="")
    # Authenticated listing includes drafts; the tag endpoint alone does not.
    collisions = (
        ["release_tag"]
        if (
            gh.repo(f"/git/ref/tags/{tag}", missing=True) is not None
            or any(r["tag_name"] == plan["release_tag"] for r in gh.pages("/releases"))
        )
        else []
    )
    collisions.extend(
        image["name"] for image in plan["images"] if image_digest(image) is not None
    )
    return collisions


def prepared(git, record):
    require(not record["Tag"].startswith("-"), "Release tag must not start with '-'")
    if record.get("tag_marker"):
        verify_tag_snapshot(git, record)
    if "Base" not in record:
        require(finalized_tag(git, record), "Historical numbering tag is missing")
    return {
        "publish": "true",
        "release_sha": record["commit"],
        "release_tag": record["Tag"],
        "version": record["Version"],
    }


def verify_tag_snapshot(git, record):
    source = record["Source"]
    policy = policy_at(git, source)
    tree = update_versions(git, source, policy, record["Version"], None)
    require(
        tree == git.text("rev-parse", record["commit"] + "^{tree}"),
        "Numbering tag contains changes beyond generated version metadata",
    )


def verify_squash_merge(git, gh, commit, pr):
    parents = git.text("rev-list", "--parents", "-n", "1", commit).split()
    require(len(parents) == 2, "Use squash merge only")
    base = pr.get("base", {}).get("sha")
    history = git.ancestors(commit)
    require(
        isinstance(base, str) and SHA.fullmatch(base) and base in history[1:],
        f"PR #{pr['number']} needs a verifiable main base SHA",
    )
    # The recorded base can predate unrelated main updates. Only commits
    # introduced by this PR after that base distinguish a multi-commit rebase.
    # Associations at or before the base are not evidence of this merge.
    require(
        not any(
            candidate["number"] == pr["number"]
            and candidate["merged"]
            and candidate["baseRefName"] == "main"
            for candidate in gh.commit_prs(history[1 : history.index(base)])
        ),
        f"Use squash merge only: PR #{pr['number']} introduced multiple main commits",
    )


def remote_ref(git, ref):
    row = git.text("ls-remote", "--refs", "origin", ref)
    if not row:
        return None
    oid, separator, name = row.partition("\t")
    require(
        separator and name == ref and SHA.fullmatch(oid), f"Invalid remote ref: {ref}"
    )
    return oid


def candidate_ref(run_id):
    require(str(run_id).isdigit(), "GITHUB_RUN_ID is required")
    return f"refs/heads/automation/release-candidates/{run_id}"


def saved_candidate(git, run_id):
    ref = candidate_ref(run_id)
    if not remote_ref(git, ref):
        return None
    tracking = "refs/remotes/origin/" + ref.removeprefix("refs/heads/")
    git.command("fetch", "--no-tags", "origin", f"{ref}:{tracking}")
    commit = git.text("rev-parse", tracking)
    require(remote_ref(git, ref) == commit, "Release candidate changed during fetch")
    record = record_at(git, commit)
    require(
        record and record["Run"] == str(run_id) and "Base" in record,
        "Release candidate does not match its run",
    )
    return record


def preparation_input(git, gh, run_id, control_commit=None, *, attempt=1):
    require(str(run_id).isdigit(), "GITHUB_RUN_ID is required")
    require(
        gh.repo()["default_branch"] == "main", "Release requires default branch main"
    )
    main = git.fetch_main()
    history = records(git, main)
    prior = next((r for r in history if r["Run"] == str(run_id)), None)
    saved = saved_candidate(git, run_id)
    if saved:
        require(
            not prior or saved == prior,
            "Release candidate differs from finalized history",
        )
        return {"record": saved}
    if prior:
        if "Base" in prior:
            oid = verified_release_tag(git, prior)
            if attempt > 1:
                verify_cleanup_history(gh, prior, oid, attempt)
        return {"record": prior}
    # A deleted tag-only release has no marker on main. Never allocate another
    # number on a rerun if both sources of identity have disappeared.
    if attempt != 1:
        verify_unprepared_attempts(gh, run_id, attempt)
    if control_commit:

        def controls(commit):
            return {
                path: entry
                for path, entry in git.entries(commit).items()
                if path == POLICY
                or path.startswith((".github/scripts/", ".github/workflows/"))
            }

        if controls(control_commit) != controls(main):
            # The newer push has its own queued run with the updated workflow.
            print(
                "::notice::Release skipped because main has updated release "
                "workflows, scripts, or settings; this run will not publish.",
                file=sys.stderr,
                flush=True,
            )
            return None
    last = history[0] if history else None
    if last and last.get("tag_marker"):
        verify_tag_snapshot(git, last)
    policy = policy_at(git, main)
    require(
        policy["version"].get("revision_policy") != "authored"
        and policy["publication"].get("tag_source_commit") is not True,
        "Legacy Docker publication settings cannot be used for new releases",
    )
    introduction = None
    if last:
        boundary = numbering_source(last)
    else:
        introductions = git.text(
            "log",
            "--first-parent",
            "--diff-filter=A",
            "--format=%H",
            main,
            "--",
            POLICY,
        ).splitlines()
        require(introductions, "Cannot find release configuration introduction")
        introduction = introductions[-1]
        parents = git.text("rev-list", "--parents", "-n", "1", introduction).split()
        boundary = parents[1] if len(parents) == 2 else None
    commits = git.ancestors(main)
    pending = commits[: commits.index(boundary)] if boundary else commits
    if not pending:
        return None
    # Stop at the newest merge on main; older PR classifications are irrelevant.
    pr = None
    for commit, candidates in gh.commit_associations(pending):
        # API 2026-03-10 omits merge_commit_sha from PRs. The timeline's
        # merged event still identifies the final merge commit.
        matches = []
        for candidate in candidates:
            if not candidate["merged"] or candidate["baseRefName"] != "main":
                continue
            merges = [
                event.get("commit_id")
                for event in gh.pages(f"/issues/{candidate['number']}/timeline")
                if event.get("event") == "merged"
            ]
            require(
                len(merges) == 1
                and isinstance(merges[0], str)
                and SHA.fullmatch(merges[0]),
                f"PR #{candidate['number']} needs a verifiable merge event",
            )
            if merges[0] == commit:
                matches.append(candidate)
        require(
            len(matches) <= 1, f"Commit {commit} needs exactly one squash-merged PR"
        )
        if matches:
            pr = gh.repo(f"/pulls/{matches[0]['number']}")
            verify_squash_merge(git, gh, commit, pr)
            break
    if pr is None:
        return None
    level = classification(pr)
    if level is None:
        return None
    return {
        "main": main,
        "last": last,
        "baseline": last["commit"] if last else boundary or commits[-1],
        "introduction": introduction,
        "pr": pr,
        "level": level,
    }


def intent(git, gh, run_id, control_commit=None, *, attempt=1):
    candidate = preparation_input(git, gh, run_id, control_commit, attempt=attempt)
    if candidate is None:
        return {"publish": "false"}
    if "record" in candidate:
        return prepared(git, candidate["record"])
    return {"publish": "true"}


def numbered_baseline_version(git, last, policy):
    version = policy["version"]
    if version.get("use_recorded_version_sources") is True:
        recorded_policy = policy_at(git, last["commit"])
        if recorded_policy["version"]["scheme"] == version["scheme"]:
            policy = recorded_policy
    return read_version(git, last["commit"], policy)


def initial_baseline_version(git, baseline, introduction, policy):
    baseline_policy = policy
    if policy["version"].get("use_recorded_version_sources") is True:
        introductory_policy = policy_at(git, introduction)
        if introductory_policy["version"]["scheme"] == policy["version"]["scheme"]:
            baseline_policy = introductory_policy
    version = read_version(
        git,
        baseline,
        baseline_policy,
        allow_missing=True,
        allow_legacy_prefix=baseline != introduction,
    )
    if version is None:
        # Preserve the adoption value even when unlabeled PRs defer publication.
        baseline = introduction
        version = read_version(git, baseline, policy_at(git, baseline))
    return baseline, version


def prepare(git, gh, run_id, control_commit=None, *, attempt=1):
    candidate = preparation_input(git, gh, run_id, control_commit, attempt=attempt)
    if candidate is None:
        return {"publish": "false"}
    if "record" in candidate:
        return prepared(git, candidate["record"])
    main = candidate["main"]
    policy = policy_at(git, main)
    # Historical tags and saved runs retain their original numbering destination.
    require(
        "tauri_tag_numbering" not in policy["publication"],
        "Tauri releases must number main. Remove tauri_tag_numbering from release.json",
    )
    version = read_version(git, main, policy)
    revision_path = policy["version"].get("revision_path")
    revision = (
        (git.blob(main, revision_path, True) or b"r0").decode().strip()
        if revision_path
        else None
    )
    number = candidate["pr"]["number"]
    level, last = candidate["level"], candidate["last"]
    baseline = candidate["baseline"]
    if last:
        base_version = numbered_baseline_version(git, last, policy)
    else:
        baseline, base_version = initial_baseline_version(
            git, baseline, candidate["introduction"], policy
        )
    base_revision = (
        (git.blob(baseline, revision_path, True) or b"r0").decode().strip()
        if baseline and revision_path
        else revision
    )
    last_source_version = base_version
    if last and last.get("tag_marker"):
        source_policy = policy_at(git, last["Source"])
        last_source_version = read_version(git, last["Source"], source_policy)
    explicit = version if not revision_path and version != last_source_version else None
    # The seed revision is not a release record. For projects that
    # formerly reserved the bare tag, probe r0 first on the initial run
    # while retaining an explicitly seeded rN and any prior history.
    zero_seed = policy["version"].get("initial_revision_zero", False)
    initial = last is None and zero_seed
    version, revision, plan = choose(
        policy,
        base_version,
        level,
        explicit,
        lambda p: remote_collisions(gh, p),
        base_revision=base_revision,
        input_version=version,
        explicit_revision=revision
        if revision_path and (revision != base_revision or initial)
        else None,
        initial=initial,
    )
    base = last["commit"] if last else "-"
    tree = update_versions(git, main, policy, version, revision)
    message = (
        f"chore(release): {plan['release_tag']}\n\nRepo-Template-Release: 1\n"
        f"Release-Source: {main}\nRelease-Run: {run_id}\n"
        f"Release-Tag: {plan['release_tag']}\n"
        f"Release-Version: {version}\nRelease-PRs: {number}\nRelease-Base: {base}\n"
    )
    if policy["publication"].get("python_tag_numbering") == "auto":
        message += f"Release-Python-Commit: {python_numbering_destination()}\n"
    commit = git.commit(tree, main, message)
    ref = candidate_ref(run_id)
    try:
        git.command("push", f"--force-with-lease={ref}:", "origin", f"{commit}:{ref}")
    except PreparationError:
        # An accepted push can lose its response. Always read the frozen candidate.
        if not remote_ref(git, ref):
            raise
    saved = saved_candidate(git, run_id)
    require(saved, "Release candidate was not saved")
    return prepared(git, saved)


def verified_files(directory):
    root = Path(directory)
    paths = sorted(path for path in root.rglob("*") if path.is_file())
    require(paths, "Verified release artifacts are missing")
    files = {}
    for path in paths:
        require(
            path.resolve().is_relative_to(root.resolve()) and not path.is_symlink(),
            f"Invalid release artifact: {path.name}",
        )
        files[path.relative_to(root).as_posix()] = file_sha256(path)
    return files


def finalized_tag(git, record):
    ref = f"refs/tags/{record['Tag']}"
    oid = remote_ref(git, ref)
    if oid is None:
        return None
    git.command("fetch", "--no-tags", "origin", f"{ref}:{ref}")
    verify_tag_object(git, record, oid)
    verify_remote_tag(git, record["Tag"], oid)
    return oid


def verify_tag_object(git, record, oid):
    ref = f"refs/tags/{record['Tag']}"
    require(
        git.text("rev-parse", ref) == oid
        and git.text("rev-parse", oid + "^{commit}") == record["commit"],
        f"Release tag collision: {record['Tag']}",
    )
    if record.get("tag_marker") or "Base" in record:
        marker = record.get("tag_marker", "Release ") + record["Tag"]
        annotation = git.text("cat-file", "tag", oid)
        headers, _, message = annotation.partition("\n\n")
        require(
            headers.splitlines()[:3]
            == [f"object {record['commit']}", "type commit", f"tag {record['Tag']}"]
            and message.partition("\n")[0] == marker,
            "Release tag annotation differs from its numbering record",
        )


def tag_verification(git, oid):
    annotation = git.text("cat-file", "tag", oid).partition("\n\n")[2]
    lines = [
        line.removeprefix("Release-Verification: ")
        for line in annotation.splitlines()
        if line.startswith("Release-Verification: ")
    ]
    require(len(lines) == 1, "Release tag has no unique verification record")
    value = json.loads(lines[0])
    require(isinstance(value, dict), "Invalid release verification record")
    return value


def finalize(git, gh, commit, run_id, *, verification=None, tag_trailers=None):
    require(SHA.fullmatch(commit), "Verified release SHA must be a full commit SHA")
    record = record_at(git, commit)
    require(
        record and record["Run"] == str(run_id), "Expected this run's release candidate"
    )
    plan = publication_at(git, commit)
    main = git.fetch_main()
    require(
        record["Source"] in git.ancestors(main),
        "Release source is no longer on the first-parent history of main",
    )
    if oid := finalized_tag(git, record):
        if not record.get("tag_marker"):
            require(
                commit in git.ancestors(main), "Finalized release is missing from main"
            )
        if "Base" in record:
            saved = tag_verification(git, oid)
            if verification:
                require(
                    saved == verification,
                    "Verified artifacts differ from the finalized release",
                )
        return oid
    require("Base" in record, "Historical release tag is missing")
    require(
        remote_ref(git, candidate_ref(run_id)) == commit,
        "Verified SHA differs from the frozen release candidate",
    )
    require(
        main == record["Source"],
        "main advanced after numbering; start a new release run",
    )
    history = records(git, main)
    baseline = history[0]["commit"] if history else "-"
    require(
        baseline == record["Base"],
        "Release numbering baseline changed after verification",
    )
    require(
        not remote_collisions(gh, plan),
        "Release or image version collided after verification",
    )
    verification = verification or {}
    require(
        not plan["images"]
        or set(verification.get("images", {}))
        == {image["name"] for image in plan["images"]},
        "Verified image digests are required before tagging",
    )
    tag = record["Tag"]
    trailers = tag_trailers(plan, record["Version"]) if tag_trailers else ""
    receipt = canonical(verification).decode().strip()
    trailers = f"{trailers.rstrip()}\nRelease-Verification: {receipt}\n"
    marker = record.get("tag_marker")
    oid = git.tag_object(commit, tag, marker=marker, trailers=trailers)
    refs = [f"{oid}:refs/tags/{tag}"]
    options = ["--atomic"]
    if not marker:
        options.append(f"--force-with-lease=refs/heads/main:{record['Source']}")
        refs.append(f"{commit}:refs/heads/main")
    else:
        require(
            remote_ref(git, "refs/heads/main") == record["Source"],
            "main advanced after numbering; start a new release run",
        )
    try:
        git.command("push", *options, "origin", *refs)
    except PreparationError:
        if remote_ref(git, f"refs/tags/{tag}") != oid:
            raise
    require(finalized_tag(git, record) == oid, "Could not confirm the finalized tag")
    return oid


def verified_release_tag(git, record):
    oid = finalized_tag(git, record)
    require(oid, "Missing finalized release tag")
    tag_verification(git, oid)
    return oid


def verify_numbered(git, commit, run_id, *, read_only=False):
    require(SHA.fullmatch(commit), "Prepared release SHA must be a full commit SHA")
    record = record_at(git, commit)
    require(record and record["Run"] == run_id, "Expected this run's numbering commit")
    source = record["Source"] if "Base" in record else numbering_source(record)
    require(
        source in git.ancestors("refs/remotes/origin/main"),
        "Release numbering must come from the first-parent history of origin/main",
    )
    prepared(git, record)
    if "Base" not in record:
        return record
    ref = candidate_ref(run_id)
    tracking = "refs/remotes/origin/" + ref.removeprefix("refs/heads/")
    local = git.text("for-each-ref", "--format=%(objectname)", tracking)
    require(
        not local or local == commit,
        "Checkout differs from the frozen release candidate",
    )
    # Tauri build runners discard credentials after a fresh full checkout.
    # Only read their snapshot. Writers must also check the live refs.
    candidate = local if read_only else remote_ref(git, ref)
    if candidate:
        require(candidate == commit, "Remote release candidate changed")
    elif read_only:
        oid = git.text("rev-parse", f"refs/tags/{record['Tag']}")
        verify_tag_object(git, record, oid)
        tag_verification(git, oid)
        require(
            numbering_source(record) in git.ancestors("refs/remotes/origin/main"),
            "Missing finalized numbering history",
        )
    else:
        require(
            record in records(git, git.fetch_main()),
            "Missing finalized numbering history",
        )
        verified_release_tag(git, record)
    return record


def checkout_numbered(git, commit, run_id, *, read_only=False):
    record = verify_numbered(git, commit, run_id, read_only=read_only)
    git.command("checkout", "--detach", commit)
    return record


def verify_remote_tag(git, tag, oid):
    ref = f"refs/tags/{tag}"
    require(
        git.text("ls-remote", "--refs", "origin", ref) == f"{oid}\t{ref}",
        "Remote release tag differs from the verified numbering tag",
    )


def checkout_plan(git):
    commit = git.text("rev-parse", "HEAD")
    require(
        commit == os.environ.get("RELEASE_SHA"),
        "Checkout must match the prepared release SHA",
    )
    record = record_at(git, commit)
    require(record, "Checkout is not a numbering commit")
    prepared(git, record)
    plan = {
        "publication": publication_at(git, commit),
        "generated_version": record["Version"],
    }
    if (
        "Base" not in record
        and record.get("tag_marker") == NUMBERING_TAG_MARKERS["python_tag_numbering"]
    ):
        tag = record["Tag"]
        oid = git.text("rev-parse", f"refs/tags/{tag}")
        verify_remote_tag(git, tag, oid)
        plan["numbering_tag_oid"] = oid
    return plan


DOWNLOADS_START = "<!-- repo-template:downloads:start -->"
DOWNLOADS_END = "<!-- repo-template:downloads:end -->"


def checked_release_id(release, plan):
    release_id = release.get("id")
    require(
        type(release_id) is int
        and release_id > 0
        and release.get("tag_name") == plan["release_tag"]
        and type(release.get("draft")) is bool,
        "Invalid GitHub Release identity",
    )
    if not release["draft"]:
        require(
            type(release.get("prerelease")) is bool
            and release["prerelease"] == plan["is_prerelease"],
            "Published GitHub Release classification differs from publication plan",
        )
    return release_id


def previous_release_tag(git, tag, prerelease, releases):
    candidates = {
        row["tag_name"]: row["published_at"]
        for row in releases
        if row["tag_name"] != tag
        and row.get("draft") is False
        and row.get("prerelease") is prerelease
        and row.get("published_at")
    }
    if not candidates:
        return None
    # A tag-only numbering commit has its source on main as its sole parent.
    history = {
        sha: index for index, sha in enumerate(git.ancestors(f"refs/tags/{tag}"))
    }
    matches = []
    refs = git.text(
        "for-each-ref",
        "--format=%(refname:strip=2)%00%(objectname)%00%(*objectname)%00%(contents:subject)",
        "refs/tags",
    )
    for row in refs.split("\n"):
        if not row:
            continue
        name, oid, peeled, subject = row.split("\0", 3)
        if name not in candidates:
            continue
        commit = peeled or oid
        if commit not in history and any(
            subject == marker + name for marker in NUMBERING_TAG_MARKERS.values()
        ):
            commit = git.text("rev-parse", f"refs/tags/{name}^")
        if (position := history.get(commit)) is not None and position > 0:
            matches.append((-position, candidates[name], name))
    return max(matches)[2] if matches else None


CHANGELOG = re.compile(r"^\*\*Full Changelog\*\*: (.+)$", re.MULTILINE)
DRAFT_SUPPLEMENT = "<!-- repo-template:release-supplement -->\n"


def generate_notes(gh, tag, **options):
    return gh.repo(
        "/releases/generate-notes",
        method="POST",
        payload={"tag_name": tag, **options},
    )["body"]


def format_note_sections(sections, path=()):
    lines = sections[path]
    if path or lines:
        yield "\n".join((*path[-1:], *lines))
    for child in sections:
        if child and child[:-1] == path:
            yield from format_note_sections(sections, child)


def initial_release_notes(git, gh, tag, notes):
    # Auto can select a tag outside the series. Recover the earlier history
    # through the same GitHub generator, including its categories and filters.
    revision = f"refs/tags/{tag}"
    seen = {tag}
    sections = {(): {}}
    while True:
        link = CHANGELOG.search(notes)
        content = notes[: link.start()] if link else notes
        headings = []
        path = ()
        for line in content.splitlines():
            if match := re.match(r"^(#{1,6}) ", line):
                depth = len(match[1])
                while headings and headings[-1][0] >= depth:
                    headings.pop()
                headings.append((depth, line))
                path = tuple(title for _, title in headings)
                sections.setdefault(path, {})
            elif line.strip():
                sections[path][line] = None
        path = parse.urlsplit(link[1]).path if link else ""
        compare = path.partition("/compare/")[2]
        if not compare:
            break
        start, separator, _ = compare.partition("...")
        require(separator and start, "Invalid GitHub changelog comparison")
        previous = parse.unquote(start).removeprefix("refs/tags/")
        ref = f"refs/tags/{previous}"
        base = git.text("merge-base", revision, ref)
        if base == git.text("rev-parse", ref + "^{commit}"):
            next_tag = previous
            options = {}
        else:
            next_tag = f"repo-template-notes/{base}"
            options = {"target_commitish": base}
        require(next_tag not in seen, "GitHub changelog comparison did not advance")
        seen.add(next_tag)
        notes = generate_notes(gh, next_tag, **options)
        revision = base
    return "\n\n".join(format_note_sections(sections))


def release_notes(git, gh, plan, releases, supplement=""):
    tag = plan["release_tag"]
    previous = previous_release_tag(git, tag, plan["is_prerelease"], releases)
    options = {"previous_tag_name": previous} if previous is not None else {}
    notes = generate_notes(gh, tag, **options)
    changelog = CHANGELOG.search(notes)
    if previous is None and changelog and "/compare/" in changelog[1]:
        notes = initial_release_notes(git, gh, tag, notes)
        changelog = None
    if not changelog:
        server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
        encoded_tag = parse.quote(tag, safe="")
        if previous is None:
            path = f"commits/{encoded_tag}"
        else:
            encoded_previous = parse.quote(previous, safe="")
            path = f"compare/{encoded_previous}...{encoded_tag}"
        url = f"{server}/{gh.repository}/{path}"
        notes = f"{notes.rstrip()}\n\n**Full Changelog**: {url}"
    heading = "## What's Changed"
    if heading not in notes.splitlines():
        notes = heading + "\n\n" + notes.lstrip()
    return "\n\n".join(
        part for part in (notes.strip(), supplement.strip("\r\n")) if part
    )


def draft_release_notes(git, gh, plan, body):
    marker, separator, after_marker = body.partition("\n")
    if separator and marker.rstrip("\r") == DRAFT_SUPPLEMENT.rstrip("\n"):
        supplement = after_marker
    else:
        # Older drafts stored the API-generated text directly. Keep any text
        # after GitHub's changelog and generate the comparison again.
        link = CHANGELOG.search(body)
        server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
        release_url = f"{server}/{gh.repository}/"
        previous_notes = (release_url + "compare/", release_url + "commits/")
        prefix = body[: link.start()].lstrip() if link else body
        generated_pr = re.search(
            r"^\* .+ in " + re.escape(release_url) + r"pull/\d+$",
            prefix,
            re.MULTILINE,
        )
        if (
            link
            and link[1].startswith(previous_notes)
            and (not prefix or prefix.startswith("## What's Changed") or generated_pr)
        ):
            supplement = body[link.end() :]
        else:
            return release_notes(git, gh, plan, gh.pages("/releases"), body)
    return release_notes(git, gh, plan, gh.pages("/releases"), supplement)


def create_release(gh, plan, *, git=None, target_sha=None, tag_oid=None):
    require(
        target_sha is None or re.fullmatch(r"[0-9a-f]{40}", target_sha),
        "Invalid GitHub Release target SHA",
    )
    # GitHub ignores target_commitish when the tag already exists. In that
    # case the verified annotated tag identifies the Python snapshot.
    expected_target = None if tag_oid else target_sha
    tag = plan["release_tag"]
    releases = gh.pages("/releases")
    matches = [r for r in releases if r["tag_name"] == tag]
    require(len(matches) <= 1, "Multiple GitHub Releases match the tag")
    if matches:
        if tag_oid:
            verify_remote_tag(git, tag, tag_oid)
        require(
            expected_target is None
            or matches[0].get("target_commitish") == expected_target,
            "Existing GitHub Release target differs from the verified commit",
        )
        return checked_release_id(matches[0], plan)
    if not tag_oid:
        require(
            gh.repo(f"/git/ref/tags/{parse.quote(tag, safe='')}", missing=True),
            "Git tag must exist before creating a GitHub Release",
        )
    notes_path = os.environ.get("RELEASE_NOTES_PATH")
    supplement = Path(notes_path).read_text() if notes_path else ""
    draft = os.environ.get("RELEASE_DRAFT") == "true"
    body = (
        DRAFT_SUPPLEMENT + supplement
        if draft
        else release_notes(git or Git(), gh, plan, releases, supplement)
    )
    payload = {
        "tag_name": tag,
        "name": tag,
        "body": body,
        "draft": draft,
        "prerelease": plan["is_prerelease"],
        "make_latest": "false",
    }
    if target_sha is not None:
        payload["target_commitish"] = target_sha
    if tag_oid:
        verify_remote_tag(git, tag, tag_oid)
    release = gh.repo("/releases", method="POST", payload=payload)
    if tag_oid:
        verify_remote_tag(git, tag, tag_oid)
    release_id = checked_release_id(release, plan)
    require(
        release["draft"] == draft
        and type(release.get("prerelease")) is bool
        and release["prerelease"] == plan["is_prerelease"]
        and (
            expected_target is None
            or release.get("target_commitish") == expected_target
        ),
        "Created GitHub Release metadata differs from publication plan",
    )
    return release_id


def distribution_body(body, images, *, keep_legacy_downloads=False):
    lines = []
    if images:
        lines = ["## Docker Images", ""]
        for image in images:
            repository = image["repository"]
            if image.get("registry", "dockerhub") == "ecr":
                repository = (
                    f"{image['account']}.dkr.ecr.{image['region']}.amazonaws.com/"
                    + repository
                )
            else:
                lines.append(f"- [Docker Hub](https://hub.docker.com/r/{repository})")
            lines += ["", "```sh", f"docker pull {repository}:{image['tag']}", "```"]
    newline = "\r\n" if "\r\n" in body else "\n"
    block = (
        DOWNLOADS_START
        + newline
        + newline.join(lines).strip()
        + newline
        + DOWNLOADS_END
        if lines
        else ""
    )
    pattern = re.compile(
        "^"
        + re.escape(DOWNLOADS_START)
        + r"\r?$.*?^"
        + re.escape(DOWNLOADS_END)
        + r"(?=\r?$)",
        re.MULTILINE | re.DOTALL,
    )
    if DOWNLOADS_START in body or DOWNLOADS_END in body:
        existing = pattern.search(body)
        require(
            body.count(DOWNLOADS_START) == body.count(DOWNLOADS_END) == 1
            and existing is not None,
            "Malformed release distribution block",
        )
        if keep_legacy_downloads and images:
            start = DOWNLOADS_START + newline
            docker_heading = newline + "## Docker Images" + newline
            legacy, heading, _ = existing[0].partition(docker_heading)
            if heading and legacy.startswith(start + "## Downloads" + newline):
                block = legacy + newline + block.removeprefix(start)
        return body[: existing.start()] + block + body[existing.end() :]
    return body + (newline * 2 if body and block else "") + block


RUST_TARGETS = {
    "x86_64-unknown-linux-gnu": (
        "ubuntu-latest",
        "linux-x86_64",
        "tar.gz",
        "Linux",
        "x86_64",
    ),
    "x86_64-pc-windows-msvc": (
        "windows-latest",
        "windows-x86_64",
        "zip",
        "Windows",
        "x86_64",
    ),
    "aarch64-pc-windows-msvc": (
        "windows-11-arm",
        "windows-arm64",
        "zip",
        "Windows",
        "aarch64",
    ),
    "aarch64-apple-darwin": (
        "macos-latest",
        "macos-arm64",
        "tar.gz",
        "Darwin",
        "aarch64",
    ),
}


def rust_config(spec):
    targets = spec.get("targets")
    require(
        isinstance(targets, list)
        and targets
        and all(isinstance(t, str) and t in RUST_TARGETS for t in targets)
        and len(set(targets)) == len(targets),
        "Rust distribution requires distinct supported targets",
    )
    for field in ("smoke_args", "stage_command"):
        value = spec.get(field, ["--help"] if field == "smoke_args" else [])
        require(
            isinstance(value, list)
            and all(isinstance(arg, str) and "\0" not in arg for arg in value),
            f"Invalid Rust {field}",
        )
    return {
        "targets": targets,
        "smoke_args": spec.get("smoke_args", ["--help"]),
        "stage_command": spec.get("stage_command", []),
    }


def rust_name(package, tag, target):
    _, suffix, extension, _, _ = RUST_TARGETS[target]
    # Keep SemVer metadata literal while preserving safe custom tag separators.
    return f"{package}-{parse.quote(tag, safe='+')}-{suffix}.{extension}"


def rust_package(git):
    return tomllib.loads((Path(git.root) / "Cargo.toml").read_text(encoding="utf-8"))[
        "package"
    ]["name"]


def file_sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def rust_archive(archive, stage):
    files = sorted(path for path in stage.rglob("*") if path.is_file())
    require(
        files and not any(path.is_symlink() for path in stage.rglob("*")),
        "Rust staging must contain regular files without symlinks",
    )
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as bundle:
            for path in files:
                bundle.write(path, path.relative_to(stage).as_posix())
    else:
        with tarfile.open(archive, "w:gz") as bundle:
            for path in files:
                bundle.add(path, arcname=path.relative_to(stage).as_posix())


def rust_extract(archive, destination):
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as bundle:
            names = bundle.namelist()
            require(len(set(names)) == len(names), "Duplicate Rust archive members")
            for name in names:
                safe_path(name)
            # ZIP member paths were checked for absolute paths and traversal above.
            bundle.extractall(destination)  # nosec B202
    else:
        with tarfile.open(archive) as bundle:
            members = bundle.getmembers()
            require(
                len({m.name for m in members}) == len(members),
                "Duplicate Rust archive members",
            )
            for member in members:
                safe_path(member.name)
                require(member.isfile(), "Rust archive contains a non-regular file")
            bundle.extractall(destination, filter="data")
            names = [m.name for m in members]
    return names


def rust_smoke(archive, binaries, args):
    with tempfile.TemporaryDirectory() as directory:
        extracted = Path(directory)
        members = rust_extract(archive, extracted)
        require(
            all(name in members for name in binaries),
            "Rust archive is missing executables",
        )
        for name in binaries:
            try:
                # Intentionally smoke-test the verified, extracted release binary.
                result = subprocess.run(  # nosec B603
                    [str(extracted / name), *args],
                    cwd=extracted,
                    capture_output=True,
                    timeout=30,
                )
            except (OSError, subprocess.TimeoutExpired) as exc:
                raise PreparationError(
                    f"Rust startup smoke failed: {name}: {exc}"
                ) from exc
            require(result.returncode == 0, f"Rust startup smoke failed: {name}")


def build_rust_distribution(git, plan, release_sha, target, directory):
    spec = rust_config(plan["rust"])
    require(target in spec["targets"], "Rust target is not selected")
    _, _, _, system, architecture = RUST_TARGETS[target]
    machine = {"amd64": "x86_64", "arm64": "aarch64"}.get(
        platform.machine().lower(), platform.machine().lower()
    )
    require(
        platform.system() == system and machine == architecture,
        "Rust distribution requires a native runner for build and startup smoke",
    )
    require(
        (Path(git.root) / "Cargo.lock").is_file(),
        "Commit Cargo.lock before building distributions",
    )
    package = rust_package(git)
    metadata = json.loads(
        run(
            "cargo",
            "metadata",
            "--locked",
            "--no-deps",
            "--format-version=1",
            cwd=git.root,
        )
    )
    entry = next(p for p in metadata["packages"] if p["name"] == package)
    targets = [t for t in entry["targets"] if "bin" in t["kind"]]
    binaries = []
    if targets:
        build = run(
            "cargo",
            "build",
            "--release",
            "--locked",
            "--package",
            package,
            "--bins",
            "--target",
            target,
            "--message-format=json",
            cwd=git.root,
        )
        artifacts = [json.loads(line) for line in build.decode().splitlines()]
        binaries = [
            Path(git.root) / a["executable"]
            for a in artifacts
            if a.get("reason") == "compiler-artifact"
            and a.get("package_id") == entry["id"]
            and "bin" in a["target"]["kind"]
            and a.get("executable")
        ]
        suffix = ".exe" if system == "Windows" else ""
        declared = {t["name"] + suffix for t in targets}
        mandatory = {
            t["name"] + suffix for t in targets if not t.get("required-features")
        }
        produced = {p.name for p in binaries}
        # Cargo's package build, not workspace-wide metadata, decides optional bins.
        require(
            mandatory <= produced <= declared
            and len(binaries) == len(produced)
            and all(p.is_file() and p.stat().st_size > 0 for p in binaries),
            "Cargo did not produce all selected Rust executables",
        )
    destination = Path(directory) / target
    destination.mkdir(parents=True, exist_ok=True)
    manifest = {
        "release_sha": release_sha,
        "release_tag": plan["release_tag"],
        "target": target,
        "package": package,
        "binaries": [p.name for p in binaries],
        "archive": None,
        "sha256": None,
        "smoke": "native",
    }
    if binaries:
        archive = destination / rust_name(package, plan["release_tag"], target)
        with tempfile.TemporaryDirectory() as stage_directory:
            stage = Path(stage_directory)
            for binary in binaries:
                shutil.copy2(binary, stage / binary.name)
            if spec["stage_command"]:
                run(
                    *spec["stage_command"],
                    cwd=git.root,
                    env={
                        **os.environ,
                        "RUST_RELEASE_STAGE_DIR": str(stage),
                        "RUST_RELEASE_TARGET": target,
                        "RUST_RELEASE_TAG": plan["release_tag"],
                    },
                )
            rust_archive(archive, stage)
        rust_smoke(archive, manifest["binaries"], spec["smoke_args"])
        digest = file_sha256(archive)
        (destination / (archive.name + ".sha256")).write_bytes(
            f"{digest}  {archive.name}\n".encode()
        )
        manifest.update(archive=archive.name, sha256=digest)
    (destination / "manifest.json").write_bytes(canonical(manifest))


def rust_deliverables(git, plan, release_sha, directory):
    package = rust_package(git)
    deliverables = []
    binary_names = None
    for target in rust_config(plan["rust"])["targets"]:
        root = Path(directory) / ("rust-release-" + target)
        manifest = json.loads((root / "manifest.json").read_text())
        require(
            all(
                manifest.get(key) == value
                for key, value in {
                    "release_sha": release_sha,
                    "release_tag": plan["release_tag"],
                    "target": target,
                    "package": package,
                    "smoke": "native",
                }.items()
            ),
            "Rust artifact identity or native smoke differs from publication plan",
        )
        names = manifest.get("binaries")
        require(
            isinstance(names, list)
            and all(isinstance(n, str) for n in names)
            and len(set(names)) == len(names),
            "Invalid Rust executable manifest",
        )
        for name in names:
            safe_path(name)
            require("/" not in name, "Invalid Rust executable name")
            if "windows" in target:
                require(
                    name.endswith(".exe"), "Windows Rust executable must end in .exe"
                )
        normalized = (
            {n.removesuffix(".exe") for n in names}
            if "windows" in target
            else set(names)
        )
        if binary_names is None:
            binary_names = normalized
        require(
            normalized == binary_names, "Rust executable sets differ between targets"
        )
        if not names:
            require(
                manifest.get("archive") is None and manifest.get("sha256") is None,
                "Library-only Rust artifact must not contain an archive",
            )
            continue
        name = rust_name(package, plan["release_tag"], target)
        require(
            manifest.get("archive") == name,
            "Rust archive name differs from publication plan",
        )
        archive = root / name
        digest = file_sha256(archive)
        require(
            manifest.get("sha256") == digest,
            "Rust archive checksum differs from manifest",
        )
        require(
            (root / (name + ".sha256")).read_text(encoding="utf-8")
            == f"{digest}  {name}\n",
            "Rust checksum sidecar differs from archive",
        )
        with tempfile.TemporaryDirectory() as extracted_directory:
            members = rust_extract(archive, Path(extracted_directory))
            require(
                all(n in members for n in names), "Rust archive is missing executables"
            )
        deliverables.append(archive)
    return deliverables


def completed_rust_asset(assets, name):
    matches = [a for a in assets if a["name"] == name]
    complete = [
        a for a in matches if a.get("state") == "uploaded" and a.get("size", 0) > 0
    ]
    require(
        len(complete) <= 1 and (not complete or len(matches) == 1),
        f"Ambiguous Rust distribution asset: {name}",
    )
    return complete[0] if complete else None


def read_rust_asset(git, gh, asset):
    require(
        type(asset.get("id")) is int and asset["id"] > 0, "Invalid release asset ID"
    )
    return run(
        "gh",
        "api",
        f"/repos/{gh.repository}/releases/assets/{asset['id']}",
        "-H",
        "Accept: application/octet-stream",
        cwd=git.root,
    )


def rust_asset_checksum(git, gh, asset):
    # A rerun must checksum the retained bytes, not a newly rebuilt archive.
    digest = asset.get("digest", "")
    if not isinstance(digest, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        digest = "sha256:" + hashlib.sha256(read_rust_asset(git, gh, asset)).hexdigest()
    return f"{digest.removeprefix('sha256:')}  {asset['name']}\n".encode()


def verify_release_uploads(git, gh, files, assets):
    require(files, "No verified files were recorded")
    for path, digest in files.items():
        name = Path(path).name
        asset = completed_rust_asset(assets, name)
        require(asset, f"Verified release asset is missing: {name}")
        expected = f"{digest}  {name}\n".encode()
        require(
            rust_asset_checksum(git, gh, asset) == expected,
            f"Uploaded asset differs from the verified artifact: {name}",
        )


def promote_tauri(gh, release, files):
    tag = release["tag_name"]
    version = version_key(tag, "semver")
    require(
        release["draft"] is False and release["prerelease"] is False and version[1] == 1,
        "Expected a published stable Tauri release",
    )
    prefix = gh.repository.split("/")[1] + "-" + tag
    names = {f"{prefix}-{platform}.zip" for platform in TAURI_PLATFORMS}
    require(set(files) == names and len(release["assets"]) == len(names), "Unexpected Tauri ZIP set")
    for name in names:
        asset = completed_rust_asset(release["assets"], name)
        require(
            asset and asset.get("digest") == "sha256:" + files[name],
            f"Missing or mismatched download digest for {name}",
        )
    current = gh.repo("/releases/latest", missing=True)
    if current is not None:
        require(current["draft"] is False and current["prerelease"] is False, "Invalid Latest release")
        previous = version_key(current["tag_name"].removeprefix("v"), "semver")
        if previous > version:
            return False
        if previous == version:
            require(current["id"] == release["id"], "Another release has the same version")
            return True
    gh.repo(f"/releases/{release['id']}", method="PATCH", payload={"make_latest": "true"})
    promoted = gh.repo("/releases/latest")
    require(
        promoted["id"] == release["id"] and promoted["tag_name"] == tag,
        "Could not confirm Latest Tauri release",
    )
    return True


def upload_rust_asset(git, gh, release, assets, path):
    complete = completed_rust_asset(assets, path.name)
    if complete:
        return complete
    require(
        release["draft"], f"Published Rust distribution asset is missing: {path.name}"
    )
    incomplete = [a for a in assets if a["name"] == path.name]
    require(
        all(type(a.get("id")) is int and a["id"] > 0 for a in incomplete),
        "Invalid release asset ID",
    )
    upload_url = release.get("upload_url")
    require(isinstance(upload_url, str) and upload_url, "Invalid release upload URL")
    for asset in incomplete:
        gh.repo(f"/releases/assets/{asset['id']}", method="DELETE")
    content_type = "application/octet-stream"
    if path.name.endswith(".zip"):
        content_type = "application/zip"
    elif path.name.endswith(".tar.gz"):
        content_type = "application/gzip"
    run(
        "gh",
        "api",
        "--method",
        "POST",
        f"{upload_url.split('{')[0]}?name={parse.quote(path.name, safe='')}",
        "-H",
        "Content-Type: " + content_type,
        "--input",
        str(path),
        cwd=git.root,
    )
    uploaded = completed_rust_asset(
        gh.pages(f"/releases/{release['id']}/assets"), path.name
    )
    require(uploaded, f"Rust distribution upload is incomplete: {path.name}")
    return uploaded


def rust_asset(git, gh, release, plan, assets, *, verified=False):
    archives = rust_deliverables(
        git, plan, git.text("rev-parse", "HEAD"), os.environ["RUST_RELEASE_DIR"]
    )
    # Check every target before any writes. Completed releases remain immutable.
    if not release["draft"]:
        for archive in archives:
            for name in (archive.name, archive.name + ".sha256"):
                require(
                    completed_rust_asset(assets, name),
                    f"Published Rust distribution asset is missing: {name}",
                )
    for archive in archives:
        uploaded = upload_rust_asset(git, gh, release, assets, archive)
        expected = rust_asset_checksum(git, gh, uploaded)
        if verified:
            require(
                expected == archive.with_name(archive.name + ".sha256").read_bytes(),
                f"Uploaded asset differs from the verified artifact: {archive.name}",
            )
        with tempfile.TemporaryDirectory() as directory:
            checksum = Path(directory) / (archive.name + ".sha256")
            checksum.write_bytes(expected)
            sidecar = upload_rust_asset(git, gh, release, assets, checksum)
        require(
            read_rust_asset(git, gh, sidecar) == expected,
            f"Published Rust checksum differs from archive: {archive.name}",
        )


def distribution(git, gh, plan, *, verification=None):
    tag = plan["release_tag"]
    matches = [r for r in gh.pages("/releases") if r["tag_name"] == tag]
    retained_id = os.environ.get("RELEASE_ID")
    require(len(matches) <= 1, "Multiple GitHub Releases match the tag")
    if retained_id:
        require(
            re.fullmatch(r"[1-9][0-9]*", retained_id),
            "Invalid retained GitHub Release ID",
        )
        release_id = int(retained_id)
        require(
            not matches or checked_release_id(matches[0], plan) == release_id,
            "Listed GitHub Release differs from retained ID",
        )
    else:
        require(len(matches) == 1, "Expected one GitHub Release for distribution")
        release_id = checked_release_id(matches[0], plan)
    release = gh.repo(f"/releases/{release_id}")
    require(
        checked_release_id(release, plan) == release_id, "GitHub Release ID differs"
    )
    if os.environ.get("BUILD_RUST_BINARY") == "true":
        assets = gh.pages(f"/releases/{release['id']}/assets")
        rust_asset(git, gh, release, plan, assets, verified=verification is not None)
    for image in plan["images"]:
        digest = image_digest(image)
        require(
            digest is not None,
            f"Published image is missing: {image['name']}",
        )
        if verification is not None:
            require(
                digest == verification["images"][image["name"]],
                f"Published image differs from the verified digest: {image['name']}",
            )
    release = gh.repo(f"/releases/{release['id']}")
    require(
        checked_release_id(release, plan) == release_id, "GitHub Release ID differs"
    )
    if release["draft"]:
        body = release.get("body") or ""
        notes = draft_release_notes(git, gh, plan, body)
        payload = {
            "body": distribution_body(notes, plan["images"]),
            "draft": False,
            "prerelease": plan["is_prerelease"],
            "make_latest": "false",
        }
        gh.repo(f"/releases/{release['id']}", method="PATCH", payload=payload)


IMAGE_OWNER_START = "<!-- repo-template:image-owners:v1\n"
IMAGE_OWNER_END = "\nrepo-template:image-owners:end -->"


def owner_release(gh, plan):
    matches = [r for r in gh.pages("/releases") if r["tag_name"] == plan["release_tag"]]
    require(len(matches) == 1, "Expected one completed image release")
    release = matches[0]
    checked_release_id(release, plan)
    require(release["draft"] is False, "Image release is still a draft")
    return release


def image_owner_receipt(plan):
    images = []
    for image in plan["images"]:
        digest = image_digest(image)
        require(digest is not None, f"Published image is missing: {image['name']}")
        images.append({**image, "digest": digest})
    require(images, "Image ownership requires images")
    return {
        "schema": 1,
        "release_sha": os.environ["RELEASE_SHA"],
        "release_tag": plan["release_tag"],
        "images": images,
    }


def retained_image_receipt(body):
    starts, ends = body.count(IMAGE_OWNER_START), body.count(IMAGE_OWNER_END)
    if not starts and not ends:
        return None
    require(starts == ends == 1, "Ambiguous image ownership receipt")
    start = body.index(IMAGE_OWNER_START) + len(IMAGE_OWNER_START)
    end = body.index(IMAGE_OWNER_END)
    require(end > start, "Invalid image ownership receipt")
    receipt = json.loads(body[start:end])
    require(
        isinstance(receipt, dict)
        and type(receipt.get("schema")) is int
        and receipt["schema"] == 1,
        "Unknown image ownership receipt schema",
    )
    return receipt


def restore_image_owner(git, gh, plan, tag):
    require(tag in {i["tag"] for i in plan["images"]}, "Unknown image owner tag")
    release = owner_release(gh, plan)
    retained = retained_image_receipt(release.get("body") or "")
    require(retained is not None, "Existing image has no completed ownership receipt")
    require(retained == image_owner_receipt(plan), "Image ownership receipt differs")
    run(
        "bash",
        str(Path(__file__).with_name("manage-docker-image-owner.sh")),
        "record",
        tag,
        cwd=git.root,
    )


def completed_image_run(git, gh, plan):
    record = record_at(git, os.environ["RELEASE_SHA"])
    require(record is not None, "Missing release numbering record")
    require(
        os.environ.get("GITHUB_ACTIONS") == "true",
        "Cleanup requires a serialized Actions job",
    )
    historical_run = os.environ.get("IMAGE_OWNER_COMPLETED_RUN_ID")
    run_id = historical_run or os.environ["GITHUB_RUN_ID"]
    require(record["Run"] == run_id, "Cleanup requires the original release run")
    state = gh.repo(f"/actions/runs/{run_id}")
    if state["status"] != "completed":
        require(
            not historical_run
            and state["status"] == "in_progress"
            and os.environ.get("GITHUB_JOB") == "cleanup-image-owners"
            and str(state["run_attempt"]) == os.environ.get("GITHUB_RUN_ATTEMPT"),
            "Release run is not ready for image cleanup",
        )
    else:
        require(state["conclusion"] == "success", "Release run did not succeed")
    jobs = gh.pages(
        f"/actions/runs/{run_id}/attempts/{state['run_attempt']}/jobs", key="jobs"
    )
    results = release_job_results(
        gh,
        run_id,
        state["run_attempt"],
        jobs,
        {"release", "promote-latest"},
        retained=not historical_run,
    )
    for name, result in results.items():
        allowed = {"success"}
        if name == "promote-latest" and (
            plan["is_prerelease"] or not plan["latest_image"]
        ):
            allowed.add("skipped")
        require(
            result in allowed,
            f"Release job is incomplete: {name}",
        )


def complete_image_owners(git, gh, plan):
    completed_image_run(git, gh, plan)
    release = owner_release(gh, plan)
    receipt = image_owner_receipt(plan)
    assets = gh.pages(f"/releases/{release['id']}/assets")
    if plan.get("rust"):
        directory = os.environ.get("RUST_RELEASE_DIR")
        require(directory, "Verified Rust artifacts are required for image cleanup")
        for archive in rust_deliverables(
            git, plan, os.environ["RELEASE_SHA"], directory
        ):
            uploaded = completed_rust_asset(assets, archive.name)
            sidecar = completed_rust_asset(assets, archive.name + ".sha256")
            require(uploaded and sidecar, f"Missing Rust asset: {archive.name}")
            expected = rust_asset_checksum(git, gh, uploaded)
            require(
                read_rust_asset(git, gh, sidecar) == expected,
                f"Published Rust checksum differs from archive: {archive.name}",
            )
    body = release.get("body") or ""
    require(
        distribution_body(body, plan["images"], keep_legacy_downloads=True) == body,
        "Release distribution is incomplete",
    )
    if (
        not plan["is_prerelease"]
        and plan["latest_image"]
        and latest(git, gh, os.environ["RELEASE_SHA"])
    ):
        require(
            gh.repo("/releases/latest")["id"] == release["id"],
            "GitHub Latest is incomplete",
        )
        image = next(i for i in receipt["images"] if i["name"] == plan["latest_image"])
        require(
            image_digest({**image, "tag": "latest"}) == image["digest"],
            "Docker latest differs",
        )
    retained = retained_image_receipt(body)
    require(retained is None or retained == receipt, "Image ownership receipt differs")
    helper = str(Path(__file__).with_name("manage-docker-image-owner.sh"))
    # Verify every owner before writing evidence or deleting any marker.
    for image in plan["images"]:
        run("bash", helper, "verify", image["tag"], cwd=git.root)
    if retained is None:
        body += (
            "\n"
            + IMAGE_OWNER_START
            + canonical(receipt).decode()
            + IMAGE_OWNER_END
            + "\n"
        )
        gh.repo(f"/releases/{release['id']}", method="PATCH", payload={"body": body})
    retained = gh.repo(f"/releases/{release['id']}")
    checked_release_id(retained, plan)
    require(
        retained["draft"] is False
        and retained_image_receipt(retained.get("body") or "") == receipt,
        "Could not confirm the retained ownership receipt",
    )
    for image in plan["images"]:
        run("bash", helper, "remove", image["tag"], cwd=git.root)


def staged_image_tag(run_id, attempt, index):
    require(
        str(run_id).isdigit() and str(attempt).isdigit(),
        "Invalid release run or attempt",
    )
    return f"rt-candidate-{run_id}-{attempt}-{index}"


def image_repository(image):
    if image.get("registry") == "ecr":
        return (
            f"{image['account']}.dkr.ecr.{image['region']}.amazonaws.com/"
            f"{image['repository']}"
        )
    return image["repository"]


def publish_verified_images(git, gh, commit, run_id, images=None):
    record = record_at(git, commit)
    require(
        record and record["Run"] == str(run_id), "Expected this run's release candidate"
    )
    plan = publication_at(git, commit)
    require(plan["images"], "Expected a Docker publication")
    existing_tag = finalized_tag(git, record)
    if existing_tag and "Base" in record:
        images = tag_verification(git, existing_tag)["images"]
    elif existing_tag:
        images = {
            image["name"]: verify_published_image(image) for image in plan["images"]
        }
    require(
        isinstance(images, dict)
        and set(images) == {image["name"] for image in plan["images"]}
        and all(
            re.fullmatch(r"sha256:[0-9a-f]{64}", digest) for digest in images.values()
        ),
        "Expected one verified registry digest for each image",
    )
    for image in plan["images"]:
        digest = images[image["name"]]
        require(
            image_digest({**image, "tag": digest}) == digest,
            f"Verified image digest is unavailable: {image['name']}",
        )
    verification = {"images": images}
    if directory := os.environ.get("RELEASE_VERIFIED_DIR"):
        verification["files"] = verified_files(directory)
    oid = finalize(git, gh, commit, run_id, verification=verification)

    owner = Path(__file__).with_name("manage-docker-image-owner.sh")
    published = existing_tag and any(
        r["tag_name"] == plan["release_tag"] and not r["draft"]
        for r in gh.pages("/releases")
    )
    for image in plan["images"]:
        tag, digest = image["tag"], images[image["name"]]
        current = image_digest(image)
        if current is None:
            require(not published, f"Published versioned image is missing: {tag}")
            run("bash", str(owner), "record", tag, cwd=git.root)
            repository = image_repository(image)
            run(
                "docker",
                "buildx",
                "imagetools",
                "create",
                "--prefer-index=false",
                "--tag",
                f"{repository}:{tag}",
                f"{repository}@{digest}",
                cwd=git.root,
            )
        else:
            require(current == digest, f"Image digest collision: {tag}")
            run("bash", str(owner), "verify", tag, cwd=git.root)
        require(
            verify_published_image(image) == digest, f"Published image differs: {tag}"
        )
    return oid


def check_prepared_outputs(record):
    require(
        record["Tag"] == os.environ["RELEASE_TAG"]
        and record["Version"] == os.environ["RELEASE_VERSION"],
        "Release tag or version differs from prepare",
    )


def cleanup_name(record, oid):
    # Keep the prepare and finalize identities in the run, independently of Git.
    return f"cleanup-candidate {record['commit']} {oid}"


def verify_cleanup_history(gh, record, oid, attempt):
    jobs = gh.pages(f"/actions/runs/{record['Run']}/jobs?filter=all", key="jobs")
    previous = {
        job["name"]
        for job in jobs
        if job["name"].startswith("cleanup-candidate ")
        and job["conclusion"] == "success"
        and 0 < job["run_attempt"] < attempt
    }
    require(
        previous == {cleanup_name(record, oid)},
        "Could not verify the original release SHA and tag against cleanup history",
    )


def verify_unprepared_attempts(gh, run_id, attempt):
    # Retry a failure before numbering, but never reinterpret a successful
    # prepare (including a no-op) as permission to number the current main.
    jobs = gh.pages(f"/actions/runs/{run_id}/jobs?filter=all", key="jobs")
    prior = [j for j in jobs if j["name"] == "prepare" and j["run_attempt"] < attempt]
    require(
        attempt > 1
        and sorted(j["run_attempt"] for j in prior) == list(range(1, attempt))
        and all(
            j["conclusion"] in ("failure", "cancelled")
            and not any(
                step["name"] == "Prepare an immutable release candidate"
                and step["conclusion"] == "success"
                for step in j["steps"]
            )
            for j in prior
        ),
        "No verifiable candidate or finalized record for this rerun",
    )


# CodeQL on the numbered SHA can take over eight minutes. Limit both elapsed
# time (including Git and API checks) and the number of full revalidations.
CANDIDATE_WAIT_SECONDS = 10 * 60
CANDIDATE_RETRY_SECONDS = 15
CANDIDATE_RETRIES = CANDIDATE_WAIT_SECONDS // CANDIDATE_RETRY_SECONDS
CANDIDATE_ACTIVE_STATUSES = ("queued", "in_progress", "waiting", "requested", "pending")


def check_candidate_users(gh, ref, commit):
    # An active run must not hide an invalid row or an incomplete second search.
    branch = parse.quote(ref.removeprefix("refs/heads/"), safe="")
    idle = True
    for query in (f"branch={branch}", f"head_sha={commit}"):
        result, has_next = gh.repo(
            f"/actions/runs?{query}&per_page=100", budget=GitHubReadBudget()
        )
        require(
            not has_next
            and isinstance(result, dict)
            and isinstance(result.get("workflow_runs"), list)
            and type(result.get("total_count")) is int
            and len(result["workflow_runs"]) == result["total_count"] < 100,
            f"Incomplete or invalid candidate run list for {query}",
        )
        for run in result["workflow_runs"]:
            status = run.get("status") if isinstance(run, dict) else None
            if status != "completed":
                require(
                    status in CANDIDATE_ACTIVE_STATUSES,
                    f"Unknown candidate run status for {query}",
                )
                idle = False
    return idle


def release_job_results(gh, run_id, attempt, jobs, required, *, retained=True):
    # A rerun of a single downstream job does not repeat successful ancestors.
    # Consult earlier attempts only for jobs missing from the current one.
    missing = required - {job["name"] for job in jobs}
    if missing and attempt > 1 and retained:
        history = gh.pages(f"/actions/runs/{run_id}/jobs?filter=all", key="jobs")
        for name in missing:
            prior = [
                j
                for j in history
                if j["name"] == name and 0 < j["run_attempt"] < attempt
            ]
            if prior:
                last = max(j["run_attempt"] for j in prior)
                jobs = jobs + [j for j in prior if j["run_attempt"] == last]
    results = {}
    for name in required:
        matches = [job for job in jobs if job["name"] == name]
        require(len(matches) == 1, f"Missing or ambiguous release job: {name}")
        results[name] = matches[0]["conclusion"]
    return results


def check_cleanup_run(gh, record, oid, plan):
    path = f"/actions/runs/{record['Run']}"
    attempt = int(os.environ["GITHUB_RUN_ATTEMPT"])
    jobs = gh.pages(f"{path}/attempts/{attempt}/jobs", key="jobs")
    # On individual reruns only some jobs run again. The workflow's direct
    # needs include retained results too. No other job may still be running.
    active = []
    for job in jobs:
        if job["status"] != "completed":
            active.append((job["name"], job["status"], job["conclusion"]))
        else:
            require(
                job["conclusion"] in ("success", "skipped"),
                "Release job did not succeed",
            )
    require(
        active == [(cleanup_name(record, oid), "in_progress", None)],
        "Expected only this release candidate cleanup to be running",
    )
    expected = {"prepare": "success", "promote-latest": "success"}
    expected.update(preflight="success", publish="success")
    expected["notify-homebrew"] = os.environ["NOTIFICATION_RESULT"]
    if plan["images"]:
        expected["cleanup-image-owners"] = "success"
    if plan["is_prerelease"] or (plan["images"] and not plan["latest_image"]):
        expected["promote-latest"] = "skipped"
    require(
        release_job_results(gh, record["Run"], attempt, jobs, set(expected))
        == expected,
        "Release jobs differ from the completed publication plan",
    )
    state = gh.repo(path)
    require(
        str(state["id"]) == record["Run"]
        and state["head_branch"] == "main"
        and state["head_sha"] == os.environ["GITHUB_SHA"]
        and state["run_attempt"] == attempt
        and state["status"] == "in_progress"
        and state["conclusion"] is None,
        "Release run or attempt changed",
    )


def verify_candidate_publication(git, gh, record, oid, plan):
    receipt = tag_verification(git, oid)
    release = gh.repo("/releases/tags/" + parse.quote(record["Tag"], safe=""))
    release_id = checked_release_id(release, plan)
    require(not release["draft"], "Release is still a draft")
    if os.environ.get("RELEASE_PROMOTED") == "true":
        require(
            gh.repo("/releases/latest")["id"] == release_id,
            "GitHub Latest promotion is incomplete",
        )
    files = receipt.get("files", {})
    if plan.get("rust"):
        # The build manifests are retained in Actions, not published.
        require(files, "Missing Rust build receipts")
        files = {p: d for p, d in files.items() if Path(p).name != "manifest.json"}
    require(files, "Missing distribution receipts")
    if files:
        verify_release_uploads(git, gh, files, release["assets"])
    if plan["images"]:
        retained = retained_image_receipt(release.get("body") or "")
        require(
            retained
            and retained["release_sha"] == record["commit"]
            and retained["release_tag"] == record["Tag"]
            and retained["images"]
            == [{**i, "digest": receipt["images"][i["name"]]} for i in plan["images"]],
            "Missing or conflicting completed image ownership receipt",
        )
    return release_id


def check_candidate_refs(git, ref, record, oid):
    # Read the candidate and both identities of the annotated tag together.
    commit = record["commit"]
    tag = "refs/tags/" + record["Tag"]
    peeled = tag + "^{}"
    rows = git.text("ls-remote", "origin", ref, tag, peeled).splitlines()
    require(
        sorted(rows)
        == sorted([f"{commit}\t{ref}", f"{oid}\t{tag}", f"{commit}\t{peeled}"]),
        "Candidate or finalized tag changed before cleanup",
    )


def cleanup_candidate(git, gh):
    require(
        os.environ.get("GITHUB_ACTIONS") == "true"
        and os.environ.get("GITHUB_JOB") == "cleanup-candidate",
        "Cleanup requires the serialized final Actions job",
    )
    run_id = os.environ["GITHUB_RUN_ID"]
    ref = candidate_ref(run_id)
    commit = os.environ["RELEASE_SHA"]
    record = verify_numbered(git, commit, run_id)
    require("Base" in record, "Historical releases have no cleanup contract")
    check_prepared_outputs(record)
    oid = verified_release_tag(git, record)
    require(oid == os.environ["RELEASE_TAG_OID"], "Finalized tag changed")
    require(
        record in records(git, git.fetch_main())
        and os.environ["GITHUB_SHA"] in git.ancestors(record["Source"]),
        "Missing finalized numbering history",
    )
    plan = publication_at(git, commit)
    release_id = verify_candidate_publication(git, gh, record, oid, plan)
    if not remote_ref(git, ref):
        return
    deadline = time.monotonic() + CANDIDATE_WAIT_SECONDS
    expired = (
        f"Release candidate check exceeded {CANDIDATE_WAIT_SECONDS}s, keeping {ref}"
    )
    for retry in range(CANDIDATE_RETRIES + 1):
        check_cleanup_run(gh, record, oid, plan)
        idle = check_candidate_users(gh, ref, commit)
        check_candidate_refs(git, ref, record, oid)
        remaining = deadline - time.monotonic()
        if idle:
            require(remaining >= 0, expired)
            break
        require(
            retry < CANDIDATE_RETRIES and remaining >= CANDIDATE_RETRY_SECONDS,
            "Release candidate still in use, no retries left within "
            f"{CANDIDATE_WAIT_SECONDS}s, keeping {ref}",
        )
        print(
            f"Release candidate in use, retrying in {CANDIDATE_RETRY_SECONDS}s "
            f"({retry + 1}/{CANDIDATE_RETRIES})",
            flush=True,
        )
        time.sleep(CANDIDATE_RETRY_SECONDS)
        require(time.monotonic() <= deadline, expired)
        require(
            verify_candidate_publication(git, gh, record, oid, plan) == release_id,
            "Published release changed while waiting for candidate runs",
        )
    git.command("push", f"--force-with-lease={ref}:{commit}", "origin", f":{ref}")
    require(not remote_ref(git, ref), "Release candidate still exists after cleanup")


def latest(git, gh, commit):
    if publication_at(git, commit)["is_prerelease"]:
        return False
    completed = [
        r for r in gh.pages("/releases") if not r["draft"] and not r.get("prerelease")
    ]
    require(
        len({r["tag_name"] for r in completed}) == len(completed),
        "Ambiguous completed releases",
    )
    releases = {r["tag_name"]: r for r in completed}
    for record in records(git, git.fetch_main()):
        if (
            record["Tag"] in releases
            and not publication_at(git, record["commit"])["is_prerelease"]
        ):
            require(finalized_tag(git, record), "Completed release tag is unavailable")
            return record["commit"] == commit
    raise PreparationError("No completed release exists on main")


TAURI_RECEIPT = "Repo-Template-Tauri-Distribution"
TAURI_WORKFLOW = ".github/workflows/tauri-build.yml"
TAURI_GRACE_SECONDS = 3600
TAURI_RETRY_MAX_AGE = 29 * 86400
HOSTED_RUNNER_UNACQUIRED = (
    "The job was not acquired by Runner of type hosted even after multiple attempts"
)
TAURI_PLATFORMS = ["linux-x86_64", "windows-x64", "windows-arm64", "macos-arm64"]
TAURI_RELEASE_PLATFORMS = TAURI_PLATFORMS
REPOSITORY_NAME = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")
RELEASE_ALERT_BOT = "github-actions[bot]"


def tauri_tag_trailers(plan, version, run_id, head, event_path):
    event = json.loads(event_path.read_text())
    repository = event["repository"]["full_name"]
    require(
        isinstance(repository, str) and REPOSITORY_NAME.fullmatch(repository),
        "Invalid Tauri event repository",
    )
    receipt = {
        "repository": repository,
        "head": head,
        "run": run_id,
        "platforms": TAURI_RELEASE_PLATFORMS,
        "zip_download": True,
        "version": version,
        "prerelease": plan["is_prerelease"],
    }
    # This annotation is pushed with the tag, even if prepare is cancelled
    # before it emits outputs. Keep the numbering tag's subject intact.
    return f"\n{TAURI_RECEIPT}: {canonical(receipt).decode().strip()}\n"


def tauri_tag_annotations(git, *refs):
    rows = git.command(
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(taggerdate:unix)%00"
        f"%(trailers:key={TAURI_RECEIPT},valueonly,unfold)%00",
        *(refs or ("refs/tags",)),
    )
    return [row for row in rows.split(b"\0\n") if row.rpartition(b"\0")[2].strip()]


def tauri_tag_receipt(git, row, prefix="refs/tags/"):
    ref, oid, commit, created, receipt_json = row.decode().split("\0")
    tag = ref.removeprefix(prefix)
    receipt = json.loads(receipt_json)
    require(
        SEMVER.fullmatch(tag)
        and SHA.fullmatch(oid)
        and SHA.fullmatch(commit)
        and created.isdecimal()
        and REPOSITORY_NAME.fullmatch(receipt["repository"])
        and SHA.fullmatch(receipt["head"])
        and re.fullmatch(r"[1-9][0-9]*", receipt["run"])
        and receipt["version"] == tag
        and type(receipt["prerelease"]) is bool
        and isinstance(receipt["platforms"], list)
        and bool(receipt["platforms"])
        and len(set(receipt["platforms"])) == len(receipt["platforms"])
        and set(receipt["platforms"]) <= set(TAURI_PLATFORMS)
        and type(receipt.get("zip_download", False)) is bool
        and (not receipt.get("zip_download") or (
            not receipt.get("linux_appimage") and not receipt.get("macos_updater")
        ))
        and type(receipt.get("linux_appimage", False)) is bool
        and (not receipt.get("linux_appimage") or "linux-x86_64" in receipt["platforms"])
        and type(receipt.get("macos_updater", False)) is bool
        and (not receipt.get("macos_updater") or (
            not receipt["prerelease"] and "macos-arm64" in receipt["platforms"]
        )),
        f"Invalid Tauri distribution annotation on {tag!r}",
    )
    record = record_at(git, commit)
    require(
        record and record["Tag"] == tag and record["Run"] == receipt["run"]
        and publication_at(git, commit)["is_prerelease"] == receipt["prerelease"],
        f"Tauri tag {tag} does not match its numbering record",
    )
    return {
        **receipt, "tag": tag, "oid": oid, "commit": commit, "created": int(created),
        "source": record["Source"],
    }


def tauri_releases(gh):
    releases = gh.pages("/releases")
    require(
        all(
            isinstance(release.get("tag_name"), str) and release["tag_name"]
            for release in releases
        ),
        "Invalid GitHub Release in Tauri release lookup",
    )
    return releases


def tauri_release_state(receipt, releases):
    tag = receipt["tag"]
    matches = [release for release in releases if release.get("tag_name") == tag]
    require(len(matches) <= 1, f"Multiple GitHub Releases match Tauri tag {tag}")
    release = matches[0] if matches else None
    uploaded = set()
    if release is not None:
        require(
            type(release["draft"]) is bool
            and type(release["prerelease"]) is bool
            and isinstance(release["assets"], list),
            f"Invalid GitHub Release state for {tag}",
        )
        uploaded = {
            asset["name"] for asset in release["assets"]
            if asset["state"] == "uploaded"
            and type(asset["size"]) is int and asset["size"] > 0
        }
    # Check the format recorded at release time, even after the project changes it.
    prefix = f"{receipt['repository'].split('/')[1]}-{receipt['version']}"
    required = []
    for platform in receipt["platforms"]:
        if platform == "linux-x86_64" and receipt.get("linux_appimage"):
            package = f"{prefix}-{platform}.AppImage"
            required.append(package)
            if not receipt["prerelease"]:
                required.extend([package + ".sig", "latest.json"])
        else:
            required.append(f"{prefix}-{platform}.zip")
    if receipt.get("macos_updater"):
        package = f"{prefix}-darwin-aarch64.app.tar.gz"
        required.extend([package, package + ".sig"])
        if "latest.json" not in required:
            required.append("latest.json")
    missing = [name for name in required if name not in uploaded]
    if release is None:
        return "unpublished", missing, False
    if release["draft"]:
        return "draft", missing, False
    if release["prerelease"] != receipt["prerelease"]:
        return "published with unexpected prerelease setting", missing, True
    signed_format = receipt.get("linux_appimage") or receipt.get("macos_updater")
    incomplete = "published with missing assets" if signed_format else "published with missing ZIPs"
    return (incomplete if missing else "complete"), missing, True


def tauri_stable_successors(receipt, receipts, main_positions):
    position = main_positions.get(receipt["source"])
    if receipt["prerelease"] or position is None:
        return []
    version = version_key(receipt["version"], "semver")
    return [
        candidate for candidate in receipts
        if not candidate["prerelease"]
        and main_positions.get(candidate["source"], position) < position
        and version_key(candidate["version"], "semver") > version
        and set(receipt["platforms"]) <= set(candidate["platforms"])
        and (candidate.get("zip_download") or (
            not receipt.get("zip_download")
            and (not receipt.get("linux_appimage") or candidate.get("linux_appimage"))
            and (not receipt.get("macos_updater") or candidate.get("macos_updater"))
        ))
    ]


def tauri_tag_unchanged(gh, receipt):
    tag = parse.quote(receipt["tag"], safe="")
    ref = gh.repo(f"/git/ref/tags/{tag}", missing=True)
    return bool(
        ref and ref["object"]["type"] == "tag" and ref["object"]["sha"] == receipt["oid"]
    )


def tauri_recovery_tag(gh, receipt, successors, releases):
    for candidate in successors:
        try:
            if (
                tauri_release_state(candidate, releases)[0] == "complete"
                and tauri_tag_unchanged(gh, candidate)
                and tauri_tag_unchanged(gh, receipt)
            ):
                return candidate["tag"]
        except (PreparationError, KeyError, ValueError, TypeError):
            # Recovery requires verifiable publication and tag identity.
            continue
    return None


def tauri_fetch_successor(git, gh, tag):
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    endpoint = parse.urlsplit(server)
    require(
        endpoint.scheme == "https"
        and endpoint.hostname
        and endpoint.username is None
        and endpoint.password is None
        and REPOSITORY_NAME.fullmatch(gh.repository),
        "Invalid GitHub repository endpoint for Tauri monitor",
    )
    url = f"{server.rstrip('/')}/{gh.repository}.git"
    authorization = base64.b64encode(f"x-access-token:{os.environ['GH_TOKEN']}".encode()).decode()
    main_ref = "refs/tauri-monitor/main"
    tag_ref = f"refs/tauri-monitor/tags/{tag}"
    # Refresh proof without changing the checkout or persisting the workflow token.
    git.command(
        "-c", "http.followRedirects=false", "fetch", "--no-tags", "--no-recurse-submodules",
        url, f"+refs/heads/main:{main_ref}",
        f"+refs/tags/{tag}:{tag_ref}",
        env={
            **os.environ,
            "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": f"http.{url}.extraHeader",
            "GIT_CONFIG_VALUE_0": f"Authorization: Basic {authorization}",
            "GIT_TERMINAL_PROMPT": "0",
        },
    )
    positions = {sha: index for index, sha in enumerate(git.ancestors(main_ref))}
    receipts = [
        tauri_tag_receipt(git, row, "refs/tauri-monitor/tags/")
        for row in tauri_tag_annotations(git, tag_ref)
    ]
    return receipts, positions


def tauri_unseen_stable_tags(receipt, receipts, positions, releases):
    # A release can become public after checkout, even if its tag and source
    # were not available in the checked-out refs.
    seen_tags = {r["tag"] for r in receipts if r["source"] in positions}
    version = version_key(receipt["version"], "semver")
    for release in releases:
        tag = release.get("tag_name")
        if (
            release.get("draft") is not False or release.get("prerelease") is not False
            or not isinstance(tag, str) or tag in seen_tags or not SEMVER.fullmatch(tag)
            or version_key(tag, "semver") <= version
        ):
            continue
        seen_tags.add(tag)
        yield tag


def tauri_verified_recovery(git, gh, receipt, receipts, positions, releases):
    successors = tauri_stable_successors(receipt, receipts, positions)
    if tag := tauri_recovery_tag(gh, receipt, successors, releases):
        return tag
    if receipt["prerelease"] or receipt["source"] not in positions:
        return None
    for tag in tauri_unseen_stable_tags(receipt, receipts, positions, releases):
        try:
            probe = {**receipt, "tag": tag, "version": tag, "repository": gh.repository}
            # Probe both sides of the migration. Only the fetched tag can
            # establish which format the successor really committed to.
            probes = [probe, {**probe, "linux_appimage": False, "macos_updater": False}]
            if "linux-x86_64" in receipt["platforms"] and not receipt.get("linux_appimage"):
                probes.append({**probe, "linux_appimage": True})
            if not any(tauri_release_state(item, releases)[0] == "complete" for item in probes):
                continue
            refreshed, refreshed_positions = tauri_fetch_successor(git, gh, tag)
            successors = tauri_stable_successors(receipt, refreshed, refreshed_positions)
            if verified := tauri_recovery_tag(gh, receipt, successors, releases):
                return verified
        except (PreparationError, KeyError, ValueError, TypeError):
            # Missing or malformed proof for one tag leaves other candidates and alerts eligible.
            continue
    return None


def tauri_original_run(gh, receipt):
    run_id = receipt["run"]
    run = gh.repo(f"/actions/runs/{run_id}", missing=True)
    if run is None:
        return None
    require(
        isinstance(run, dict)
        and run.get("id") == int(run_id)
        and run.get("head_sha") == receipt["head"]
        and run.get("head_branch") == "main"
        and run.get("path") == TAURI_WORKFLOW
        and run.get("event") in {"push", "workflow_dispatch"}
        and isinstance(run.get("status"), str)
        and "conclusion" in run
        and (run["conclusion"] is None or isinstance(run["conclusion"], str))
        and type(run.get("run_attempt")) is int
        and run["run_attempt"] > 0,
        f"Invalid GitHub Actions run {run_id} for Tauri release {receipt['tag']}",
    )
    return run


def tauri_confirmed_runner_failure(gh, receipt):
    allowed = {"preflight", "quality", "publish"}
    allowed.update(f"Build {platform}" for platform in receipt["platforms"])
    jobs = gh.pages(f"/actions/runs/{receipt['run']}/attempts/1/jobs", key="jobs")
    failed = [job for job in jobs if job["conclusion"] not in {"success", "skipped"}]
    if not failed or any(
        job["name"] not in allowed
        or job["status"] != "completed"
        or job["conclusion"] not in {"failure", "cancelled"}
        or job["runner_id"] != 0
        or job["runner_name"] not in {"", None}
        or job["steps"] != []
        for job in failed
    ):
        return False
    for job in failed:
        check = gh.repo(f"/check-runs/{job['id']}")
        if (
            check["app"]["slug"] != "github-actions"
            or check["head_sha"] != receipt["head"]
            or check["status"] != "completed"
            or check["conclusion"] != job["conclusion"]
        ):
            return False
        failures = {
            item["message"] for item in gh.pages(f"/check-runs/{job['id']}/annotations")
            if item["annotation_level"] == "failure"
        }
        if failures != {HOSTED_RUNNER_UNACQUIRED}:
            return False
    return True


def tauri_retry(gh, receipt, recovery_tag):
    run_id, tag, commit = receipt["run"], receipt["tag"], receipt["commit"]
    context = f"repo-template/tauri-retry/{run_id}"
    try:
        statuses = gh.pages(f"/commits/{commit}/statuses")
        if any(status["context"] == context for status in statuses):
            return False
        if not tauri_confirmed_runner_failure(gh, receipt):
            return False
        if not tauri_tag_unchanged(gh, receipt):
            return False
    except (PreparationError, KeyError, ValueError, TypeError):
        # Missing or ambiguous evidence leaves recovery to the maintainer.
        return False
    if recovery_tag(tauri_releases(gh)):
        return False
    try:
        # Reserve before POST so a lost response cannot cause a second attempt.
        gh.repo(f"/statuses/{commit}", method="POST", payload={
            "state": "success",
            "context": context,
            "description": "Automatic Tauri release retry reserved",
        })
    except (PreparationError, KeyError, ValueError, TypeError):
        return False
    releases = tauri_releases(gh)
    if tauri_release_state(receipt, releases)[2] or recovery_tag(releases):
        return False
    current = tauri_original_run(gh, receipt)
    if not current or (
        current["status"], current["conclusion"], current["run_attempt"]
    ) != (
        "completed", "failure", 1,
    ):
        return False
    try:
        gh.repo(f"/actions/runs/{run_id}/rerun-failed-jobs", method="POST")
        print(f"Requested failed-job rerun for Tauri tag {tag} (run {run_id})")
    except PreparationError:
        print(
            f"::warning::Could not confirm the retry request for Tauri tag "
            f"{tag} (run {run_id})"
        )
    # Check the resulting attempt in the next independent scan.
    return True


def tauri_alert_issues(gh):
    creator = parse.quote(RELEASE_ALERT_BOT, safe="")
    return gh.pages(f"/issues?state=all&creator={creator}")


def tauri_alert(gh, receipt, run, recovery_tag):
    issues = tauri_alert_issues(gh)
    # Distribution can recover while the Issue lookup is in progress.
    releases = tauri_releases(gh)
    state, missing, published = tauri_release_state(receipt, releases)
    if state == "complete":
        print(f"Distribution for Tauri release {receipt['tag']} is complete.")
        return
    if not published and tauri_log_recovery(
        receipt, state, missing, run, recovery_tag(releases)
    ):
        return

    missing_list = "\n".join(f"- `{name}`" for name in missing) or "- None"
    tauri_post_alert(
        gh, issues, receipt, run, state, sorted(missing),
        f"Required assets missing or incompletely uploaded\n{missing_list}",
    )


def tauri_post_alert(gh, issues, receipt, run, state, evidence, details):
    tag, run_id = receipt["tag"], receipt["run"]
    fingerprint = hashlib.sha256(canonical([tag, state, evidence])).hexdigest()
    marker = f"<!-- repo-template:tauri-release-alert:{fingerprint} -->"
    for issue in issues:
        if issue.get("pull_request") is not None:
            continue
        author, body = issue["user"], issue["body"]
        require(
            (
                author is None
                or isinstance(author, dict)
                and isinstance(author.get("login"), str)
            )
            and (body is None or isinstance(body, str)),
            "Invalid GitHub Issue in Tauri release alert lookup",
        )
        if (
            author
            and author["login"] == RELEASE_ALERT_BOT
            and marker in (body or "").splitlines()
        ):
            return
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    url = f"{server}/{gh.repository}/actions/runs/{run_id}"
    result = run["conclusion"] if run else "unavailable"
    gh.repo("/issues", method="POST", payload={
        "title": f"Tauri release {tag} is {state}",
        "body": (
            f"Tag `{tag}` is {state}.\n\n"
            f"{details}\n\n"
            f"Original Actions run ({result})\n{url}\n\n{marker}"
        ),
    })


def tauri_latest_gap(gh, receipts, positions, releases, now):
    # Promotion follows main's first-parent order, independent of platform coverage.
    # A newer public release with missing assets has its own distribution alert.
    published = {
        r["tag_name"] for r in releases
        if r.get("draft") is False and r.get("prerelease") is False
    }
    receipt = max(
        (r for r in receipts if not r["prerelease"] and r["tag"] in published
         and r["source"] in positions),
        key=lambda r: (-positions[r["source"]], version_key(r["version"], "semver")),
        default=None,
    )
    if not receipt or tauri_release_state(receipt, releases)[0] != "complete":
        return None
    run = tauri_original_run(gh, receipt)
    if not run or not run["conclusion"] or not tauri_release_due(run, now - receipt["created"]):
        return None
    latest = gh.repo("/releases/latest", missing=True)
    observed = None
    if latest is not None:
        require(
            isinstance(latest, dict) and latest.get("draft") is False
            and latest.get("prerelease") is False
            and isinstance(latest.get("tag_name"), str) and latest["tag_name"],
            "Invalid GitHub Latest release",
        )
        observed = latest["tag_name"]
        # Legacy tags can be observed even when their versions cannot be ordered.
        current = observed.removeprefix("v")
        if observed == receipt["tag"] or (
            SEMVER.fullmatch(current)
            and version_key(current, "semver") > version_key(receipt["version"], "semver")
        ):
            return None
    return receipt, run, observed


def monitor_tauri_latest(git, gh, receipts, positions, releases, now):
    gap = tauri_latest_gap(gh, receipts, positions, releases, now)
    if not gap:
        return
    target, _, _ = gap
    issues = tauri_alert_issues(gh)
    releases = tauri_releases(gh)
    # Another stable release may have been published from a newer main since
    # checkout. It takes precedence even if its platform set has changed.
    for tag in tauri_unseen_stable_tags(target, receipts, positions, releases):
        try:
            candidates, history = tauri_fetch_successor(git, gh, tag)
            if any(
                not candidate["prerelease"] and target["source"] in history
                and history.get(candidate["source"], len(history)) < history[target["source"]]
                and tauri_tag_unchanged(gh, candidate)
                for candidate in candidates
            ):
                return
        except (PreparationError, KeyError, ValueError, TypeError, OSError):
            # An unverifiable tag cannot supersede the target or other candidates.
            continue
    if not tauri_tag_unchanged(gh, target):
        return
    # The original run can be retried or a later release promoted during lookup.
    refreshed = tauri_latest_gap(gh, receipts, positions, releases, now)
    if not refreshed:
        return
    receipt, run, observed = refreshed
    if receipt["tag"] != target["tag"]:
        return
    latest = f"`{observed}`" if observed else "not set"
    tauri_post_alert(
        gh, issues, receipt, run, "published but not Latest", observed,
        f"Observed GitHub Latest: {latest}. Check the `promote-latest` job.",
    )


def monitor_tauri_releases(git, gh, now):
    annotations = tauri_tag_annotations(git)
    if not annotations:
        return
    releases = tauri_releases(gh)
    failed = False
    receipts = []
    for annotation in annotations:
        try:
            receipts.append(tauri_tag_receipt(git, annotation))
        except (PreparationError, KeyError, ValueError, TypeError, OSError) as exc:
            tag = annotation.partition(b"\0")[0].decode(errors="replace")
            print(
                f"::error::Could not check Tauri release {tag!r}: {exc}",
                file=sys.stderr,
            )
            failed = True
    # First-parent positions also cover releases whose numbering commits live only on tags.
    main_positions = {sha: index for index, sha in enumerate(git.ancestors("HEAD"))}
    for receipt in receipts:
        try:
            monitor_tauri_release(git, gh, receipt, receipts, main_positions, releases, now)
        except (PreparationError, KeyError, ValueError, TypeError, OSError) as exc:
            print(
                f"::error::Could not check Tauri release {receipt['tag']!r}: {exc}",
                file=sys.stderr,
            )
            failed = True
    try:
        monitor_tauri_latest(git, gh, receipts, main_positions, releases, now)
    except (PreparationError, KeyError, ValueError, TypeError, OSError) as exc:
        print(f"::error::Could not check Tauri Latest: {exc}", file=sys.stderr)
        failed = True
    require(not failed, "Some Tauri releases could not be checked")


def tauri_log_recovery(receipt, state, missing, run, tag):
    if not tag:
        return False
    result = f"{run['conclusion']}, attempt {run['run_attempt']}" if run else "unavailable"
    missing_list = ", ".join(missing) or "none"
    print(
        f"Tauri release {receipt['tag']} is {state}. Missing assets: {missing_list}. "
        f"Original run {receipt['run']} ({result}). Distribution recovered in stable {tag}."
    )
    return True


def monitor_tauri_release(git, gh, receipt, receipts, main_positions, releases, now):
    state, missing, published = tauri_release_state(receipt, releases)
    if state == "complete":
        return
    run = tauri_original_run(gh, receipt)
    age = now - receipt["created"]
    if not tauri_release_due(run, age):
        return
    def recovery_tag(releases):
        return tauri_verified_recovery(git, gh, receipt, receipts, main_positions, releases)

    if not published and tauri_log_recovery(receipt, state, missing, run, recovery_tag(releases)):
        return
    if (
        not published
        and run and run["conclusion"] == "failure" and run["run_attempt"] == 1
        and age < TAURI_RETRY_MAX_AGE
        and tauri_retry(gh, receipt, recovery_tag)
    ):
        return
    # Recheck the run after checking for a retry or a concurrent manual recovery.
    run = tauri_original_run(gh, receipt)
    if not tauri_release_due(run, age):
        return
    tauri_alert(gh, receipt, run, recovery_tag)


def tauri_release_due(run, age):
    if run and run["status"] != "completed":
        return False
    return age >= TAURI_GRACE_SECONDS or bool(run and run["conclusion"] != "success")

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "action",
        choices=[
            "intent",
            "prepare",
            "checkout-numbered",
            "cleanup-candidate",
            "finalize",
            "publish-images",
            "verify-rust-artifacts",
            "verify-uploads",
            "plan",
            "latest",
            "release-tag-state",
            "image-stage-plan",
            "image-stage-verify",
            "image-state",
            "image-verify",
            "image-owner-verify",
            "image-owner-complete",
            "classification",
            "distribution",
            "rust-matrix",
            "rust-build",
            "create",
            "notes",
            "read-api",
            "tauri-monitor",
            "tauri-promote",
        ],
    )
    parser.add_argument("--root", default=".")
    parser.add_argument("--image-tag")
    parser.add_argument("--draft-response", type=Path)
    parser.add_argument("--path")
    read_mode = parser.add_mutually_exclusive_group()
    read_mode.add_argument("--paginate", action="store_true")
    read_mode.add_argument("--missing", action="store_true")
    args = parser.parse_args()
    if args.action == "read-api":
        if args.path is None:
            parser.error("read-api requires --path")
        print(
            json.dumps(
                GitHubAPI().read_json(
                    args.path, paginate=args.paginate, missing=args.missing
                )
            )
        )
        return
    git = Git(args.root)
    if args.action == "checkout-numbered":
        require(
            os.environ.get("GITHUB_REF") == "refs/heads/main", "Release requires main"
        )
        record = checkout_numbered(
            git,
            os.environ["RELEASE_SHA"],
            os.environ["GITHUB_RUN_ID"],
            read_only=os.environ.get("GITHUB_JOB") in ("quality", "build"),
        )
        # An individual build rerun may inherit finalized=false from prepare.
        tagged = git.text(
            "for-each-ref", "--format=%(objectname)", f"refs/tags/{record['Tag']}"
        )
        if tagged:
            verify_tag_object(git, record, tagged)
        if os.environ.get("GITHUB_JOB") != "prepare":
            output("tag_exists", str(bool(tagged)).lower())
        return
    gh = GitHub()
    if args.action == "classification":
        event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
        if event["pull_request"]["state"] != "open":
            return
        pr = gh.repo(f"/pulls/{event['number']}")
        # A queued open-PR event can outlive the PR it was meant to validate.
        if pr["state"] == "open":
            classification(pr)
        return
    require(os.environ.get("GITHUB_REF") == "refs/heads/main", "Release requires main")
    if args.action == "tauri-monitor":
        monitor_tauri_releases(git, gh, time.time())
        return
    if args.action == "cleanup-candidate":
        cleanup_candidate(git, gh)
        return
    if args.action in ("intent", "prepare"):
        operation = intent if args.action == "intent" else prepare
        values = operation(
            git,
            gh,
            os.environ["GITHUB_RUN_ID"],
            os.environ["GITHUB_SHA"],
            attempt=int(os.environ["GITHUB_RUN_ATTEMPT"]),
        )
    else:
        plan = checkout_plan(git)
        if args.action == "plan":
            record = verify_numbered(
                git, os.environ["RELEASE_SHA"], os.environ["GITHUB_RUN_ID"]
            )
            check_prepared_outputs(record)
            Path(os.environ["RELEASE_PLAN_OUTPUT"]).write_bytes(canonical(plan))
            values = {"version": plan["generated_version"]}
        elif args.action in {"finalize", "publish-images"}:
            commit = os.environ["RELEASE_SHA"]
            run_id = os.environ["GITHUB_RUN_ID"]
            if args.action == "publish-images":
                images = None
                if digest := os.environ.get("VERIFIED_IMAGE_DIGEST"):
                    (image,) = plan["publication"]["images"]
                    images = {image["name"]: digest}
                oid = publish_verified_images(git, gh, commit, run_id, images)
            else:
                directory = os.environ.get("RELEASE_VERIFIED_DIR")
                verification = {"files": verified_files(directory)} if directory else {}
                oid = finalize(
                    git,
                    gh,
                    commit,
                    run_id,
                    verification=verification,
                    tag_trailers=lambda publication, version: tauri_tag_trailers(
                        publication,
                        version,
                        run_id,
                        os.environ["GITHUB_SHA"],
                        Path(os.environ["GITHUB_EVENT_PATH"]),
                    ),
                )
            values = {"tag_oid": oid}
        elif args.action == "verify-rust-artifacts":
            rust_deliverables(
                git,
                plan["publication"],
                os.environ["RELEASE_SHA"],
                os.environ["RUST_RELEASE_DIR"],
            )
            values = {}
        elif args.action == "create":
            record = record_at(git, os.environ["RELEASE_SHA"])
            tag_oid = plan.get("numbering_tag_oid")
            if "Base" in record:
                tag_oid = finalized_tag(git, record)
                require(
                    tag_oid, "Verified Git tag must exist before creating a release"
                )
                tag_verification(git, tag_oid)
            values = {
                "release_id": create_release(
                    gh,
                    plan["publication"],
                    git=git,
                    target_sha=os.environ["RELEASE_SHA"] if tag_oid else None,
                    tag_oid=tag_oid,
                )
            }
        elif args.action == "tauri-promote":
            tag = plan["publication"]["release_tag"]
            release = gh.repo("/releases/tags/" + parse.quote(tag, safe=""))
            checked_release_id(release, plan["publication"])
            files = tag_verification(git, git.text("rev-parse", f"refs/tags/{tag}"))["files"]
            values = {"promoted": str(promote_tauri(gh, release, files)).lower()}
        elif args.action == "verify-uploads":
            record = record_at(git, os.environ["RELEASE_SHA"])
            if "Base" in record:
                oid = finalized_tag(git, record)
                require(oid, "Verified Git tag must exist")
                receipts = tag_verification(git, oid)["files"]
                release = json.loads(args.draft_response.read_text())
                require(
                    release["tag_name"] == record["Tag"],
                    "Release tag differs from receipt",
                )
                verify_release_uploads(git, gh, receipts, release["assets"])
            values = {}
        elif args.action == "notes":
            publication_plan = plan["publication"]
            if args.draft_response:
                draft = json.loads(args.draft_response.read_text())
                checked_release_id(draft, publication_plan)
                require(draft["draft"], "Expected a GitHub Release draft")
                body = draft_release_notes(
                    git, gh, publication_plan, draft.get("body") or ""
                )
            else:
                body = release_notes(git, gh, publication_plan, gh.pages("/releases"))
            print(body)
            return
        elif args.action == "rust-matrix":
            values = {
                "rust_matrix": json.dumps(
                    [
                        {"target": target, "runner": RUST_TARGETS[target][0]}
                        for target in rust_config(plan["publication"]["rust"])[
                            "targets"
                        ]
                    ]
                )
            }
        elif args.action == "rust-build":
            target = os.environ["RUST_RELEASE_TARGET"]
            run("rustup", "target", "add", target, cwd=git.root)
            build_rust_distribution(
                git,
                plan["publication"],
                os.environ["RELEASE_SHA"],
                target,
                os.environ["RUST_RELEASE_DIR"],
            )
            values = {}
        elif args.action == "image-owner-verify":
            restore_image_owner(git, gh, plan["publication"], args.image_tag)
            values = {}
        elif args.action == "image-owner-complete":
            complete_image_owners(git, gh, plan["publication"])
            values = {}
        elif args.action == "distribution":
            record = record_at(git, os.environ["RELEASE_SHA"])
            receipt = None
            if "Base" in record:
                oid = finalized_tag(git, record)
                require(oid, "Verified Git tag must exist")
                receipt = tag_verification(git, oid)
            distribution(git, gh, plan["publication"], verification=receipt)
            values = {}
        elif args.action == "release-tag-state":
            record = record_at(git, os.environ["RELEASE_SHA"])
            values = {"tag_exists": str(finalized_tag(git, record) is not None).lower()}
        elif args.action in {"image-stage-plan", "image-stage-verify"}:
            (image,) = plan["publication"]["images"]
            stage = staged_image_tag(
                os.environ["GITHUB_RUN_ID"], os.environ["GITHUB_RUN_ATTEMPT"], 0
            )
            values = {"stage_tag": stage}
            if args.action == "image-stage-verify":
                digest = verify_published_image({**image, "tag": stage})
                require(
                    digest == os.environ["BUILT_IMAGE_DIGEST"],
                    "Registry candidate differs from the image built by this run",
                )
                values["digest"] = digest
        elif args.action in {"image-state", "image-verify"}:
            require(
                len(plan["publication"]["images"]) == 1,
                f"{args.action} requires one image",
            )
            image = plan["publication"]["images"][0]
            digest = (
                verify_published_image(image)
                if args.action == "image-verify"
                else image_digest(image)
            )
            values = {
                "version_exists": str(digest is not None).lower(),
                "image_tag": image["tag"],
            }
        else:
            values = {
                "promote_latest": str(
                    latest(git, gh, os.environ["RELEASE_SHA"])
                ).lower(),
                "release_tag": plan["publication"]["release_tag"],
            }
            name = plan["publication"]["latest_image"]
            if name:
                values["image_tag"] = next(
                    i["tag"] for i in plan["publication"]["images"] if i["name"] == name
                )
    for name, value in values.items():
        output(name, value)


if __name__ == "__main__":
    try:
        main()
    except (PreparationError, KeyError, ValueError, OSError) as exc:
        print(f"::error::{exc}", file=sys.stderr)
        raise SystemExit(1) from exc
