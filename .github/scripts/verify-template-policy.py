"""Verify the latest Repository Template Policy result for an open PR."""

import argparse
import shutil
import subprocess  # nosec B404

import json
import os
import re
import signal
import sys
import threading
import time
from contextlib import contextmanager, nullcontext
from http.client import HTTPException
from urllib import error, parse, request


class PreparationError(Exception):
    pass


def require(condition, message):
    if not condition:
        raise PreparationError(message)


def canonical(value):
    return json.dumps(value).encode()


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



class LogRedirect(request.HTTPRedirectHandler):
    """Actions redirects job logs to a temporary download URL."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        target = parse.urlsplit(newurl)
        require(
            target.scheme == "https" and target.hostname and not target.username
            and not target.password,
            "Invalid Actions log redirect",
        )
        return super().redirect_request(req, fp, code, msg, headers, newurl)


class PolicyAPI(GitHubAPI):
    def cli(self, path, log):
        gh = shutil.which("gh")
        require(gh, "Set GH_TOKEN or authenticate GitHub CLI to read policy results")
        args = [gh, "api", "--hostname", "github.com", f"/repos/{self.repository}{path}"]
        # Newer gh versions require explicit opt-in for ANSI in raw job logs.
        # Only capture the response for parsing, never echo it to a terminal.
        for options in ([], ["--allow-escape-sequences"]):
            try:
                result = subprocess.run(  # nosec B603
                    args + options, timeout=GITHUB_REQUEST_TIMEOUT, capture_output=True,
                )
            except (OSError, subprocess.SubprocessError):
                break
            if not result.returncode:
                data = result.stdout.decode("utf-8-sig")
                return data if log else json.loads(data)
            if not log or b"--allow-escape-sequences" not in result.stderr:
                break
        raise PreparationError(f"Cannot read {path} with GitHub CLI")

    def read(self, path, *, log=False):
        if not os.environ.get("GH_TOKEN"):
            return self.cli(path, log)
        if not log:
            return self.repo(path)
        req = request.Request(f"{self.root}/repos/{self.repository}{path}")
        # The signed download URL must never receive the repository credential.
        req.add_unredirected_header("Authorization", f"Bearer {os.environ['GH_TOKEN']}")
        try:
            with request.build_opener(LogRedirect()).open(req, timeout=GITHUB_REQUEST_TIMEOUT) as response:
                return response.read().decode("utf-8-sig")
        except (OSError, HTTPException, ValueError):
            raise PreparationError(f"Cannot read {path}") from None


def current_target(api, number):
    pr = api.read(f"/pulls/{number}")
    base, head = pr["base"], pr["head"]
    require(
        pr["state"] == "open" and pr["number"] == number
        and base["repo"]["full_name"] == head["repo"]["full_name"] == api.repository
        and base["ref"] == base["repo"]["default_branch"],
        "Expected an open same-repository PR targeting the default branch",
    )

    def ref(name):
        sha = api.read("/git/ref/" + parse.quote(name))["object"]["sha"]
        require(re.fullmatch("[a-f0-9]{40}", sha), f"Invalid SHA for {name}")
        return sha

    base_sha = ref("heads/" + base["ref"])
    head_sha = ref("heads/" + head["ref"])
    require(head_sha == head["sha"], "PR head changed")
    merge = ref(f"pull/{number}/merge")
    commit = api.read(f"/git/commits/{merge}")
    require(
        commit["sha"] == merge
        and [parent["sha"] for parent in commit["parents"]] == [base_sha, head_sha],
        f"Merge candidate {merge} does not match base {base_sha} and head {head_sha}",
    )
    return base["ref"], head["ref"], base_sha, head_sha, merge


def workflow_runs(api, workflow, event, branch, sha):
    query = parse.urlencode({"event": event, "head_sha": sha, "branch": branch})
    path = f"/actions/workflows/{workflow}/runs?{query}&per_page=100"
    first = api.read(path)
    runs = first["workflow_runs"]
    count = first["total_count"]
    require(count < 1000, "Policy run search reached the GitHub results limit")
    for page in range(2, (count + 99) // 100 + 1):
        runs.extend(api.read(f"{path}&page={page}")["workflow_runs"])
    require(len(runs) == len({run["id"] for run in runs}) == count, "Incomplete policy run list")
    for run in runs:
        require(
            run["path"] == f".github/workflows/{workflow}" and run["event"] == event
            and run["head_sha"] == sha and run["head_branch"] == branch,
            "Unexpected policy workflow or ref",
        )
    return runs


def latest_attempt(api, number, target):
    base, head, base_sha, head_sha, _ = target
    # pull_request_target is indexed by the PR head, dispatch by the base.
    automatic = workflow_runs(api, "repo-template-policy-target.yml", "pull_request_target", head, head_sha)
    runs = [run for run in automatic if run["display_title"] == f"Repository Template Policy PR #{number}"]
    runs.extend(workflow_runs(api, "repo-template-policy.yml", "workflow_dispatch", base, base_sha))
    require(runs, "No matching policy run")

    def started(run):
        return run["run_started_at"] or run["created_at"]

    runs.sort(key=started, reverse=True)
    latest = runs[0]
    require(len(runs) == 1 or started(latest) != started(runs[1]),
            "Ambiguous latest policy run")
    identity = latest["id"], latest["run_attempt"], latest["event"]
    require(latest["status"] == "completed" and latest["conclusion"] in ("success", "failure"),
            f"Run {identity[0]}/{identity[1]} is {latest['conclusion'] or latest['status']}")
    return (*identity, latest["conclusion"])


def verify(api, number):
    target = current_target(api, number)
    _, _, base, head, merge = target
    attempt = latest_attempt(api, number, target)
    run, retry, event, conclusion = attempt
    print(f"PR #{number} run={run}/{retry} head={head} base={base} merge={merge}")
    name = "repo-template-policy"
    if event == "pull_request_target":
        name = "check-pr / " + name
    page = api.read(f"/actions/runs/{run}/attempts/{retry}/jobs?per_page=100")
    jobs = [job for job in page["jobs"] if job["name"] == name]
    require(len(page["jobs"]) == page["total_count"] and len(jobs) == 1,
            f"Missing or ambiguous {name} job")
    job = jobs[0]
    require(job["run_id"] == run and job["run_attempt"] == retry and job["status"] == "completed"
            and job["conclusion"] in ("success", "failure"), f"Invalid {name} job or attempt")
    log = api.read(f"/actions/jobs/{job['id']}/logs", log=True)
    rows = re.findall(
        rf"^\d+-\S+Z repo-template-policy pr={number} (.*)$", log, re.MULTILINE
    )
    require(len(rows) == 1, f"Expected one policy result, found {len(rows)}")
    refs, _, verdict = rows[0].rstrip("\r").partition(" result=")
    expected = f"head={head} base={base} merge="
    require(
        refs == expected + merge or (verdict == "Not checked" and refs == expected + "-"),
        "Policy result does not match the current head, base or merge",
    )
    require(verdict in ("Passed", "Not checked", "Policy violation"), "Unknown policy result")
    require(latest_attempt(api, number, target) == attempt, "Policy attempt changed")
    require(current_target(api, number) == target, "PR refs or merge changed")
    require(verdict == "Passed", verdict)
    if event == "workflow_dispatch" and job["conclusion"] == conclusion == "failure":
        raise PreparationError("Passed (batch failed)")
    require(job["conclusion"] == conclusion == "success", "Policy job or run failed")
    print(f"PR #{number} Passed")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repository", metavar="OWNER/REPO")
    parser.add_argument("number", type=int, metavar="PR")
    args = parser.parse_args(argv)
    if not re.fullmatch(r"[\w.-]+/[\w.-]+", args.repository) or args.number < 1:
        parser.error("Expected OWNER/REPO and a positive PR number")
    try:
        verify(PolicyAPI(args.repository), args.number)
    except (PreparationError, KeyError, TypeError, ValueError, OSError) as exc:
        print(f"PR #{args.number}: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
