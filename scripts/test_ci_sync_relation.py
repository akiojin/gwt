"""Deterministic acceptance checks for Issue #5059's cancellation decision."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import ci_sync_relation

SCRIPT = Path(__file__).with_name("ci_sync_relation.py")


class WorkflowPolicyTests(unittest.TestCase):
    def test_python_runner_requires_the_real_model_and_runs_the_ci_script_tests(self):
        workflow = (SCRIPT.parent.parent / ".github/workflows/test.yml").read_text(encoding="utf-8")
        header, jobs = workflow.split("\njobs:", 1)
        self.assertIn("github.run_id", header,
                      "workflow-wide cancellation must not kill a base-only run")
        runner = jobs.split("\n  test-python-runner:", 1)[1].split("\n  test-windows-core-build:", 1)[0]
        model = runner.split("- name: Run ignored e2e tests with real e5 model", 1)[1].split("- name:", 1)[0]
        self.assertNotIn("continue-on-error", model)
        self.assertIn("python -m unittest discover -s scripts -p 'test_ci_*.py'", runner,
                      "the source classifier regressions must run in CI")


class SyncRelationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.repo = Path(self.temp.name)
        self.git("init", "-b", "base")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "user.name", "Test")
        self.commit("source.txt", "original\n")
        self.original = self.git("rev-parse", "HEAD")
        self.git("checkout", "-b", "feature")
        self.commit("feature.txt", "feature\n")
        self.before = self.git("rev-parse", "HEAD")

    def git(self, *args, check=True):
        result = subprocess.run(
            ["git", *args], cwd=self.repo, capture_output=True, text=True, check=check
        )
        return result.stdout.strip()

    def commit(self, name, content):
        (self.repo / name).write_text(content)
        self.git("add", name)
        self.git("commit", "-m", "fixture")

    def synchronize(self):
        self.git("checkout", "base")
        self.commit("base.txt", "base advance\n")
        self.base = self.git("rev-parse", "HEAD")
        self.git("checkout", "feature")
        self.git("merge", "--no-ff", "base", "-m", "base sync")

    def relation(self, before=None):
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--before", before or self.before,
             "--head", "HEAD", "--base", "base", "--repo", str(self.repo)],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def gate(self, event, history, run_id):
        """Run the gate as test.yml does; `None` is a history it could not read."""
        event_file, runs_file = self.repo / "event.json", self.repo / "runs.json"
        output = self.repo / "output.txt"
        for path in (runs_file, output):
            path.unlink(missing_ok=True)
        event_file.write_text(json.dumps(event))
        if history is not None:
            runs_file.write_text(history)
        env = dict(os.environ, GITHUB_RUN_ID=str(run_id), GITHUB_OUTPUT=str(output))
        env.pop("GITHUB_STEP_SUMMARY", None)
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--event-file", str(event_file),
             "--runs-file", str(runs_file), "--repo", str(self.repo)],
            env=env, capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout), output.read_text()

    def test_base_sync_preserves_running_jobs_and_records_non_reuse_reason(self):
        self.synchronize()
        result = self.relation()
        self.assertIs(result["base_only"], True)
        self.assertEqual(result["classification"], "bookkeeping_or_base_sync")
        self.assertEqual(result["product_commits"], [])
        self.assertIs(result["reuse_evidence"], False)
        self.assertIn("source tree", result["reuse_reason"])
        self.assertIs(result["cancel_running"], False)

    def test_actual_product_push_supersedes_running_jobs(self):
        self.commit("feature.txt", "changed\n")
        result = self.relation()
        self.assertIs(result["base_only"], False)
        self.assertIs(result["cancel_running"], True)
        self.assertEqual(result["product_commits"], [self.git("rev-parse", "HEAD")])

    def test_metadata_push_cancels_only_proven_duplicate_predecessors(self):
        (self.repo / ".gwt").mkdir()
        self.commit(".gwt/event.json", "work event\n")
        head = self.git("rev-parse", "HEAD")
        event = {"action": "synchronize", "before": self.before, "pull_request": {
            "head": {"sha": head}, "base": {"sha": self.original},
        }}
        runs = [{"id": i, "head_sha": sha, "status": "in_progress",
                 "created_at": f"2026-10-05T17:0{i}:00Z"}
                for i, sha in [(1, self.before), (2, head)]]
        decide = lambda history: ci_sync_relation.cancellation_decision(self.repo, event, history, 2)
        result = decide(runs)
        self.assertIs(result["base_only"], True)
        self.assertIs(result["cancel_running"], True)
        self.assertIs(result["reuse_evidence"], False)
        # Missing current/old history cannot prove every affected job redundant.
        for history in [[], runs[:1], runs[1:], [dict(runs[0], head_sha="0" * 40), runs[1]]]:
            self.assertIs(decide(history)["cancel_running"], False)
        # A prior run may still be testing a different base tree.
        self.synchronize()
        event["before"] = head
        event["pull_request"]["head"]["sha"] = self.git("rev-parse", "HEAD")
        event["pull_request"]["base"]["sha"] = self.base
        runs[1]["head_sha"] = event["pull_request"]["head"]["sha"]
        self.assertIs(decide(runs)["cancel_running"], False)
        # Even a new metadata push must keep that older different-source run.
        self.commit(".gwt/event.json", "another event\n")
        event["before"] = runs[1]["head_sha"]
        event["pull_request"]["head"]["sha"] = self.git("rev-parse", "HEAD")
        runs[1]["head_sha"] = event["pull_request"]["head"]["sha"]
        self.assertIs(decide(runs)["cancel_running"], False)

    def test_metadata_cancellation_audit_is_distinct_from_base_sync(self):
        (self.repo / ".gwt").mkdir()
        self.commit(".gwt/event.json", "work event\n")
        runs = [{"id": i, "head_sha": sha, "conclusion": conclusion,
                 "created_at": f"2026-10-05T17:0{i}:00Z",
                 "updated_at": "2026-10-05T17:05:00Z"}
                for i, sha, conclusion in [(1, self.before, "cancelled"),
                                           (2, self.git("rev-parse", "HEAD"), "success")]]
        report = ci_sync_relation.cancellation_audit(self.repo, runs, self.original)
        self.assertEqual(report["metadata_successor_cancelled_runs"], 1)
        self.assertEqual(report["base_sync_successor_cancelled_runs"], 0)

    def test_develop_push_starts_ci_from_its_own_commit_range(self):
        self.commit("feature.txt", "merged source\n")
        head = self.git("rev-parse", "HEAD")
        event = {"ref": "refs/heads/develop", "before": self.before, "after": head}
        result = ci_sync_relation.event_relation(self.repo, event)
        self.assertEqual(result["head"], head)
        self.assertIs(result["base_only"], False)
        self.assertEqual(result["classification"], "initial")

    def test_base_sync_cannot_hide_a_product_push_whose_classifier_was_cancelled(self):
        self.commit("feature.txt", "actual push\n")
        pushed = self.git("rev-parse", "HEAD")
        self.synchronize()
        event = {"action": "synchronize", "before": pushed, "pull_request": {
            "head": {"sha": self.git("rev-parse", "HEAD")},
            "base": {"sha": self.base},
        }}
        self.assertIs(ci_sync_relation.event_relation(self.repo, event)["base_only"], True)
        runs = [
            {"id": 1, "head_sha": self.before, "status": "in_progress",
             "created_at": "2026-10-05T17:00:00Z"},
            {"id": 2, "head_sha": pushed, "status": "completed", "conclusion": "cancelled",
             "created_at": "2026-10-05T17:01:00Z"},
            {"id": 3, "head_sha": event["pull_request"]["head"]["sha"],
             "status": "in_progress", "created_at": "2026-10-05T17:02:00Z"},
        ]
        decision = getattr(ci_sync_relation, "cancellation_decision", None)
        self.assertIsNotNone(decision, "active work must not lose an intermediate push decision")
        report = decision(self.repo, event, runs, 3)
        self.assertIs(report["base_only"], False)
        self.assertIn(pushed, report["product_commits"])
        self.assertEqual([row["run_id"] for row in report["active_run_comparisons"]], [1])
        # The Actions list may not yet include this new run.
        self.assertIs(decision(self.repo, event, runs[:2], 3)["base_only"], False)

    def test_run_history_excludes_other_prs_repositories_and_prior_branch_lifetimes(self):
        pr = {"number": 7, "created_at": "2026-10-05T17:00:00Z", "closed_at": None,
              "head": {"ref": "feature", "repo": {"id": 10}}}
        run = {"head_branch": "feature", "head_repository": {"id": 10},
               "pull_requests": [], "created_at": "2026-10-05T17:01:00Z"}
        runs = [dict(run, id=1), dict(run, id=2, pull_requests=[{"number": 7}]),
                dict(run, id=3, pull_requests=[{"number": 8}]),
                dict(run, id=4, head_repository={"id": 11}),
                dict(run, id=5, created_at="2026-10-05T16:00:00Z"),
                # GitHub links every earlier run of a reused branch to the PR
                # that is open on it now (PR #9802: 6 of 6, 2027-01-01).
                dict(run, id=6, created_at="2026-10-05T16:00:00Z",
                     pull_requests=[{"number": 7}])]
        scope = getattr(ci_sync_relation, "runs_for_pr", None)
        self.assertIsNotNone(scope, "branch names alone must not attribute another PR's runs")
        selected, counts = scope(runs, pr)
        self.assertEqual([item["id"] for item in selected], [1, 2])
        self.assertEqual(counts, {"explicit_pr_association": 1,
                                  "inferred_head_repo_branch_lifetime": 1,
                                  "unproven": 0, "excluded": 4})

    def test_the_gate_compares_active_runs_and_leaves_the_audit_to_its_command(self):
        # pr-ci-throughput AC-039: 31 cancelled runs of an earlier PR held the
        # gate for 269 s (job 164752536526) for counts no later step reads.
        self.commit("feature.txt", "actual push\n")
        head = self.git("rev-parse", "HEAD")
        pr = {"number": 7, "created_at": "2026-10-05T17:00:00Z", "closed_at": None,
              "head": {"ref": "feature", "sha": head, "repo": {"id": 10}},
              "base": {"sha": self.original}}
        run = {"head_branch": "feature", "head_repository": {"id": 10}, "pull_requests": [],
               "head_sha": self.before, "updated_at": "2026-10-05T17:09:00Z"}
        run["pull_requests"] = [{"number": 7}]
        runs = [dict(run, id=1, status="completed", conclusion="cancelled",
                     created_at="2026-10-05T17:01:00Z"),
                dict(run, id=2, status="in_progress", conclusion=None,
                     created_at="2026-10-05T17:02:00Z"),
                dict(run, id=3, status="in_progress", conclusion=None, head_sha=head,
                     created_at="2026-10-05T17:03:00Z")]
        report, output = self.gate(
            {"action": "synchronize", "before": self.before, "pull_request": pr},
            json.dumps([{"workflow_runs": runs}]), 3)
        self.assertEqual([row["run_id"] for row in report["active_run_comparisons"]], [2])
        self.assertEqual(output, "base_only=false\ncancel_running=true\n")
        self.assertNotIn("cancellations", report)

    def test_the_gate_keeps_running_checks_it_cannot_tie_to_this_pr(self):
        # pr-ci-throughput AC-039: this base sync replaces nothing by itself.
        # A run of another PR, a run made before this PR, and a history that
        # cannot be read must not turn it into a cancellation.
        self.commit("feature.txt", "the earlier PR's source\n")
        earlier = self.git("rev-parse", "HEAD")
        self.commit("feature.txt", "feature\n")
        self.before = self.git("rev-parse", "HEAD")
        self.synchronize()
        head = self.git("rev-parse", "HEAD")
        event = {"action": "synchronize", "before": self.before, "pull_request": {
            "number": 7, "created_at": "2026-10-05T17:00:00Z", "closed_at": None,
            "head": {"ref": "feature", "sha": head, "repo": {"id": 10}},
            "base": {"sha": self.base}}}
        active = {"id": 1, "head_branch": "feature", "head_repository": {"id": 10},
                  "head_sha": earlier, "status": "in_progress", "conclusion": None,
                  "pull_requests": [{"number": 7}], "created_at": "2026-10-05T17:01:00Z"}
        current = dict(active, id=2, head_sha=head, created_at="2026-10-05T17:03:00Z")

        def history(run):
            return json.dumps([{"workflow_runs": [run, current]}])

        # The same run is replaced when it belongs to this PR.
        self.assertEqual(self.gate(event, history(active), 2)[1],
                         "base_only=false\ncancel_running=true\n")
        keep = "base_only=true\ncancel_running=false\n"
        for name, run in {
            "another PR": dict(active, pull_requests=[{"number": 8}]),
            "before this PR": dict(active, created_at="2026-10-05T16:59:00Z"),
        }.items():
            with self.subTest(name):
                report, output = self.gate(event, history(run), 2)
                self.assertEqual(output, keep)
                self.assertEqual(report["active_run_comparisons"], [])
        # Another PR's row is not read, so its bad date is not a failure.
        with self.subTest("another PR, null date"):
            report, output = self.gate(event, history(
                dict(active, pull_requests=[{"number": 8}], created_at=None)), 2)
            self.assertEqual(output, keep)
            self.assertEqual(report["active_run_comparisons"], [])
            self.assertNotIn("run_history", report)
        # Evidence that fits this PR and another one equally proves neither.
        for name, run in {
            "same second as this PR": dict(active, created_at="2026-10-05T17:00:00Z"),
            "same second, no association": dict(
                active, created_at="2026-10-05T17:00:00Z", pull_requests=[]),
            "this PR and another PR": dict(
                active, pull_requests=[{"number": 8}, {"number": 7}]),
            # Two PRs can share a branch, so its name does not tell them apart.
            "no association": dict(active, pull_requests=[]),
        }.items():
            with self.subTest(name):
                report, output = self.gate(event, history(run), 2)
                self.assertEqual(output, keep)
                self.assertEqual(report["active_run_comparisons"], [])
                self.assertEqual(report["unproven_active_runs"], [1])
        undated = {key: value for key, value in active.items() if key != "created_at"}
        for name, text in {"missing": None, "truncated": '[{"workflow_runs": [',
                           "undated run": history(undated),
                           "null date": history(dict(active, created_at=None)),
                           "date without a zone": history(
                               dict(active, created_at="2026-10-05T17:01:00")),
                           "association without a number": history(
                               dict(active, pull_requests=[{}])),
                           "null run": history(None),
                           "null page": "[null]",
                           "too deep to parse": "[" * 200_000}.items():
            with self.subTest(name):
                report, output = self.gate(event, text, 2)
                self.assertEqual(output, keep)
                self.assertEqual(report["run_history"]["status"], "unavailable")

    def test_a_run_that_may_be_this_prs_is_not_replaced_as_a_duplicate(self):
        # pr-ci-throughput AC-039: a Work-only push replaces a run of the same
        # source. An active run nobody can place may test another tree, and the
        # replacement would stop it too.
        (self.repo / ".gwt").mkdir()
        self.commit(".gwt/event.json", "work event\n")
        head = self.git("rev-parse", "HEAD")
        event = {"action": "synchronize", "before": self.before, "pull_request": {
            "number": 7, "created_at": "2026-10-05T17:00:00Z", "closed_at": None,
            "head": {"ref": "feature", "sha": head, "repo": {"id": 10}},
            "base": {"sha": self.original}}}
        proven = {"id": 2, "head_branch": "feature", "head_repository": {"id": 10},
                  "head_sha": self.before, "status": "in_progress", "conclusion": None,
                  "pull_requests": [{"number": 7}], "created_at": "2026-10-05T17:01:00Z"}
        current = dict(proven, id=3, head_sha=head, created_at="2026-10-05T17:03:00Z")
        unplaced = dict(proven, id=1, head_sha=self.original, created_at="2026-10-05T17:00:00Z")
        # Nor does a run whose order against the current one is unknown.
        tied = dict(unplaced, created_at=current["created_at"])
        for name, run, cancel in [
            ("unplaced", unplaced, "false"), ("tied", tied, "false"),
            # A number on one side only orders nothing.
            ("tied, one number", dict(tied, run_number=5), "false"),
            ("unplaced, completed", dict(unplaced, status="completed"), "true"),
        ]:
            with self.subTest(name):
                _, output = self.gate(event, json.dumps([{"workflow_runs": [
                    run, proven, current]}]), 3)
                self.assertEqual(output, f"base_only=true\ncancel_running={cancel}\n")

    def test_same_second_run_order_does_not_cancel_for_a_newer_base_sync(self):
        self.synchronize()
        first = self.git("rev-parse", "HEAD")
        self.git("checkout", "base")
        self.commit("base.txt", "base advances again\n")
        base = self.git("rev-parse", "HEAD")
        self.git("checkout", "feature")
        self.git("merge", "--no-ff", "base", "-m", "second base sync")
        second = self.git("rev-parse", "HEAD")
        event = {"action": "synchronize", "before": self.before, "pull_request": {
            "head": {"sha": first}, "base": {"sha": self.base},
        }}
        runs = [{"id": i, "run_number": i, "head_sha": head, "status": "in_progress",
                 "conclusion": None, "created_at": "2026-10-05T17:00:00Z",
                 "updated_at": "2026-10-05T17:01:00Z"}
                for i, head in [(1, self.before), (2, first), (3, second)]]
        decision = ci_sync_relation.cancellation_decision(self.repo, event, runs, 2)
        self.assertIs(decision["base_only"], True)
        self.assertEqual([row["run_id"] for row in decision["active_run_comparisons"]], [1])
        runs[0].update(status="completed", conclusion="cancelled")
        report = ci_sync_relation.cancellation_audit(self.repo, list(reversed(runs)), base)
        self.assertEqual(report["runs"][0]["successor_run_id"], 2)
        self.assertEqual(report["base_sync_successor_cancelled_runs"], 1)
        # With one number missing, neither run is known to be the later one.
        for missing in (0, 1):
            with self.subTest(missing=missing):
                partial = [dict(run) for run in runs[:2]]
                del partial[missing]["run_number"]
                report = ci_sync_relation.cancellation_audit(self.repo, partial, base)
                self.assertEqual(report["unknown_cancelled_runs"], 1)
                partial[0].update(status="in_progress", conclusion=None)
                decision = ci_sync_relation.cancellation_decision(self.repo, event, partial, 2)
                self.assertEqual(decision["active_run_comparisons"], [])
                self.assertEqual(decision["unproven_active_runs"], [1])

    def test_product_commit_and_revert_are_not_hidden_by_later_base_sync(self):
        self.commit("feature.txt", "changed\n")
        changed = self.git("rev-parse", "HEAD")
        self.git("revert", "--no-edit", changed)
        self.synchronize()
        result = self.relation()
        self.assertIs(result["base_only"], False)
        self.assertIn(changed, result["product_commits"])

    def test_product_merge_resolution_is_not_base_only(self):
        self.commit("source.txt", "feature\n")
        before = self.git("rev-parse", "HEAD")
        self.git("checkout", "base")
        self.commit("source.txt", "base\n")
        self.git("checkout", "feature")
        self.git("merge", "base", check=False)
        self.commit("source.txt", "manual resolution\n")
        result = self.relation(before)
        self.assertIs(result["base_only"], False)
        self.assertIn("source.txt", result["product_files"])

    def test_missing_history_does_not_authorize_cancellation(self):
        result = self.relation("0" * 40)
        self.assertIsNone(result["base_only"])
        self.assertEqual(result["classification"], "unprovable")
        self.assertTrue(result["diagnostic"])

    def test_synchronize_event_without_before_preserves_work_and_reports_unknown(self):
        self.synchronize()
        event = {"action": "synchronize", "pull_request": {
            "head": {"sha": self.git("rev-parse", "HEAD")},
            "base": {"sha": self.base},
        }}
        event_file = self.repo / "event.json"
        event_file.write_text(json.dumps(event))
        output, summary = self.repo / "output.txt", self.repo / "summary.md"
        env = dict(os.environ, GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(summary))
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--event-file", str(event_file),
             "--repo", str(self.repo)], env=env, capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIsNone(json.loads(result.stdout)["base_only"])
        self.assertEqual(output.read_text(), "base_only=unknown\ncancel_running=false\n")
        self.assertIn("cancel running jobs: `False`", summary.read_text())

    def test_cancelled_runs_are_counted_by_overlapping_successor_source_with_unknowns(self):
        self.synchronize()
        synced = self.git("rev-parse", "HEAD")
        self.commit("feature.txt", "actual push\n")
        pushed = self.git("rev-parse", "HEAD")
        runs = [
            {"id": 1, "head_sha": self.before, "conclusion": "cancelled",
             "created_at": "2026-10-05T17:00:00Z", "updated_at": "2026-10-05T17:05:00Z"},
            {"id": 2, "head_sha": synced, "conclusion": "cancelled",
             "created_at": "2026-10-05T17:04:00Z", "updated_at": "2026-10-05T17:10:00Z"},
            {"id": 3, "head_sha": pushed, "conclusion": "cancelled",
             "created_at": "2026-10-05T17:09:00Z", "updated_at": "2026-10-05T17:11:00Z"},
        ]
        audit = getattr(ci_sync_relation, "cancellation_audit", None)
        self.assertIsNotNone(audit, "AC-4 needs a cancellation-count read")
        report = audit(self.repo, runs, self.base)
        self.assertEqual(report["base_sync_successor_cancelled_runs"], 1)
        self.assertEqual(report["product_change_successor_cancelled_runs"], 1)
        self.assertEqual(report["unknown_cancelled_runs"], 1)
        self.assertEqual(report["attribution"], "inferred_from_successor_source_relation")
        # Both a preserved base sync and a later product push overlap run 1.
        runs[0]["updated_at"] = "2026-10-05T17:10:00Z"
        ambiguous = audit(self.repo, runs, self.base)
        self.assertEqual(ambiguous["base_sync_successor_cancelled_runs"], 0)
        self.assertEqual(ambiguous["unknown_cancelled_runs"], 2)
        # A run nobody can tie to the PR is not one of its cancellations.
        runs[2]["pr_membership"] = "unproven"
        self.assertEqual(audit(self.repo, runs, self.base)["unknown_cancelled_runs"], 1)


if __name__ == "__main__":
    unittest.main()
