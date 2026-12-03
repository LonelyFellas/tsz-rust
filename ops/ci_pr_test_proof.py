"""Reuse a completed same-repository PR's runtime tests for the exact main tree."""

import json
import os
from pathlib import Path
import re
import subprocess
import time


TEST_SUMMARY_JOB = "Format, lint and test"
WORKFLOW = ".github/workflows/ci.yml"


def git_commit(revision):
    return subprocess.check_output(
        ["git", "rev-parse", "--verify", revision], text=True, timeout=5
    ).strip()


def api(resource, query=""):
    repository = os.environ["GITHUB_REPOSITORY"]
    response = subprocess.run(
        ["gh", "api", f"repos/{repository}/{resource}{query}"],
        check=True, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=12,
    ).stdout
    return json.loads(response)


def tested_sha(run, pr_number):
    run_id = run["id"]
    attempt = run["run_attempt"]
    jobs = api(f"actions/runs/{run_id}/attempts/{attempt}/jobs", "?per_page=100")["jobs"]
    summaries = [
        job for job in jobs
        if job["name"] == TEST_SUMMARY_JOB and job["conclusion"] == "success"
        and job["run_id"] == run_id and job["run_attempt"] == attempt
        and job["head_sha"] == run["head_sha"]
    ]
    if len(summaries) != 1:
        return None

    matches = [
        match.group(1)
        for step in summaries[0]["steps"]
        if step["conclusion"] == "success"
        and (match := re.fullmatch(rf"PR #{pr_number} tested ([0-9a-f]{{40}})", step["name"]))
    ]
    return matches[0] if len(matches) == 1 else None


def pr_runs(head, repo_id, merged_at):
    # A required check can turn green a few seconds before GitHub marks the
    # whole PR run completed. Allow that run to finish while main builds.
    query = f"?event=pull_request&head_sha={head}&per_page=10"
    for remaining in (2, 1, 0):
        candidates = [
            run for run in api("actions/workflows/ci.yml/runs", query)["workflow_runs"]
            if run["event"] == "pull_request" and run["path"] == WORKFLOW
            and run["head_sha"] == head and run["head_repository"]["id"] == repo_id
            and run["created_at"] <= merged_at
        ]
        successful = [
            run for run in candidates
            if run["status"] == "completed" and run["conclusion"] == "success"
        ]
        if successful or not remaining or all(run["status"] == "completed" for run in candidates):
            return successful
        time.sleep(8)


def checked_pr_run(event):
    sha = os.environ["GITHUB_SHA"]
    if event["forced"] or event["created"] or event["deleted"] or event["after"] != sha:
        return None
    # Only verify a single push whose first parent was the previous tip of main.
    if git_commit("HEAD") != sha or git_commit("HEAD^1") != event["before"]:
        return None

    repo_id = event["repository"]["id"]
    merged_prs = [
        pr for pr in api(f"commits/{sha}/pulls", "?per_page=100")
        if pr["merged_at"] and pr["merge_commit_sha"] == sha
        and pr["base"]["ref"] == "main" and pr["base"]["repo"]["id"] == repo_id
        and pr["base"]["sha"] == event["before"]
        and (pr["head"]["repo"] or {}).get("id") == repo_id
    ]
    if len(merged_prs) != 1:
        return None

    pr = merged_prs[0]
    head = pr["head"]["sha"]
    tree = git_commit("HEAD^{tree}")
    for run in pr_runs(head, repo_id, pr["merged_at"]):
        sha_tested = tested_sha(run, pr["number"])
        if not sha_tested:
            continue
        candidate = api(f"git/commits/{sha_tested}")
        if (candidate["tree"]["sha"] == tree and
                [parent["sha"] for parent in candidate["parents"]] == [event["before"], head]):
            return run["id"]
    return None


def main():
    try:
        event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
        run_id = checked_pr_run(event)
    except (OSError, ValueError, LookupError, TypeError, subprocess.SubprocessError):
        run_id = None

    if run_id:
        repository = os.environ["GITHUB_REPOSITORY"]
        server = os.environ["GITHUB_SERVER_URL"]
        print(f"Runtime tests already passed in {server}/{repository}/actions/runs/{run_id}")
    else:
        print("No matching PR test proof. Running runtime tests on main.")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
        print(f"reuse={'true' if run_id else 'false'}", file=output)


if __name__ == "__main__":
    main()
