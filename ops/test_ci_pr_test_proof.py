import copy
import io
import json
import os
import subprocess
import unittest
from unittest.mock import patch

import ci_pr_test_proof as proof


class PrTestProofTests(unittest.TestCase):
    def setUp(self):
        self.base = "a" * 40
        self.head = "b" * 40
        self.candidate = "c" * 40
        self.merge = "d" * 40
        self.tree = "e" * 40
        self.event = dict(forced=False, created=False, deleted=False,
                          before=self.base, after=self.merge, repository={"id": 99})
        self.pr = {
            "number": 13, "merged_at": "2026-12-03T03:00:00Z", "merge_commit_sha": self.merge,
            "base": {"sha": self.base, "ref": "main", "repo": {"id": 99}},
            "head": {"sha": self.head, "repo": {"id": 99}},
        }
        self.run_data = {
            "id": 17, "run_attempt": 2, "status": "completed", "conclusion": "success",
            "event": "pull_request", "path": proof.WORKFLOW, "head_sha": self.head,
            "head_repository": {"id": 99}, "created_at": "2026-12-03T02:55:00Z",
        }
        self.summary = {
            "name": proof.TEST_SUMMARY_JOB, "run_id": 17, "run_attempt": 2,
            "head_sha": self.head, "conclusion": "success",
            "steps": [{"name": f"PR #13 tested {self.candidate}", "conclusion": "success"}],
        }
        self.commit = {"tree": {"sha": self.tree}, "parents": [{"sha": self.base}, {"sha": self.head}]}
        self.revisions = {"HEAD": self.merge, "HEAD^1": self.base, "HEAD^{tree}": self.tree}
        self.addCleanup(patch.stopall)
        patch.dict(os.environ, {"GITHUB_SHA": self.merge}).start()
        self.wait = patch.object(proof.time, "sleep").start()
        patch.object(proof, "git_commit", side_effect=self.revisions.__getitem__).start()
        patch.object(proof, "api", side_effect=self.api).start()

    def api(self, resource, query=""):
        if resource == f"commits/{self.merge}/pulls":
            return [self.pr]
        if resource == "actions/workflows/ci.yml/runs":
            self.assertIn(f"head_sha={self.head}", query)
            return {"workflow_runs": [self.run_data]}
        if resource == "actions/runs/17/attempts/2/jobs":
            self.assertEqual(query, "?per_page=100")
            return {"jobs": [self.summary]}
        if resource == f"git/commits/{self.candidate}":
            return self.commit
        self.fail(f"unexpected API call: {resource}")

    def test_uses_successful_run_for_the_exact_merged_tree(self):
        self.assertEqual(proof.checked_pr_run(self.event), 17)

    def test_rechecks_a_pr_run_that_is_finishing_as_main_starts(self):
        self.run_data["status"] = "in_progress"
        self.wait.side_effect = lambda delay: self.run_data.update(status="completed")
        self.assertEqual(proof.checked_pr_run(self.event), 17)
        self.wait.assert_called_once()

    def test_changed_tree_or_base_requires_runtime_tests(self):
        self.commit["tree"]["sha"] = "f" * 40
        self.assertIsNone(proof.checked_pr_run(self.event))
        self.commit["tree"]["sha"] = self.tree
        self.commit["parents"][0]["sha"] = "f" * 40
        self.assertIsNone(proof.checked_pr_run(self.event))

    def test_only_successful_proof_from_the_expected_summary_and_attempt_counts(self):
        summary = copy.deepcopy(self.summary)
        for field, value in (
            ("run_attempt", 1), ("conclusion", "failure"), ("name", "Other job"),
            ("steps", [{"name": f"PR #13 tested {self.candidate}", "conclusion": "skipped"}]),
            ("steps", [{"name": f"PR #99 tested {self.candidate}", "conclusion": "success"}]),
        ):
            with self.subTest(field=field, value=value):
                self.summary = {**summary, field: value}
                self.assertIsNone(proof.checked_pr_run(self.event))

    def test_ineligible_runs_require_runtime_tests(self):
        run = copy.copy(self.run_data)
        for field, value in (("status", "in_progress"), ("conclusion", "failure"),
                             ("head_repository", {"id": 100}), ("path", ".github/workflows/other.yml")):
            with self.subTest(field=field):
                self.run_data = {**run, field: value}
                self.assertIsNone(proof.checked_pr_run(self.event))

    def test_push_with_no_matching_pr_or_wrong_previous_tip_requires_runtime_tests(self):
        self.pr["merge_commit_sha"] = "f" * 40
        self.assertIsNone(proof.checked_pr_run(self.event))
        self.pr["merge_commit_sha"] = self.merge
        self.revisions["HEAD^1"] = "f" * 40
        self.assertIsNone(proof.checked_pr_run(self.event))

    def test_gh_failure_leaves_reuse_disabled(self):
        with (
            patch.object(proof.Path, "read_text", return_value=json.dumps(self.event)),
            patch.object(proof.Path, "open") as output,
            patch.object(proof, "api", side_effect=subprocess.CalledProcessError(1, "gh")),
            patch.dict(os.environ, {"GITHUB_EVENT_PATH": "unused", "GITHUB_OUTPUT": "unused"}),
        ):
            sink = io.StringIO()
            output.return_value.__enter__.return_value = sink
            proof.main()
            self.assertEqual(sink.getvalue(), "reuse=false\n")
