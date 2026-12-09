"""Issue #5170: a develop push run classifies everything since the last tree
this workflow ran to completion, not only its own push event range."""

import json
import os
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import ci_push_range  # noqa: E402

# develop history: A -> B (product push) -> C (docs-only push).
ORDER = ["A", "B", "C"]


def linear(ancestor, descendant):
    return ORDER.index(ancestor) <= ORDER.index(descendant)


def run(sha, conclusion, created_at, event="push", status="completed"):
    return {
        "head_sha": sha,
        "conclusion": conclusion,
        "created_at": created_at,
        "event": event,
        "status": status,
    }


class SelectBase(unittest.TestCase):
    def test_a_product_push_replaced_by_a_docs_only_push_stays_in_the_range(self):
        # B's pending run was replaced by C, so it was cancelled before running.
        runs = [run("B", "cancelled", "2026-12-09T10:02:00Z"), run("A", "success", "2026-12-09T10:00:00Z")]
        self.assertEqual(ci_push_range.select_base(runs, "C", "B", linear), ("A", False))

    def test_a_failed_run_still_ran_its_checks_for_its_tree(self):
        runs = [run("B", "failure", "2026-12-09T10:02:00Z"), run("A", "success", "2026-12-09T10:00:00Z")]
        self.assertEqual(ci_push_range.select_base(runs, "C", "B", linear), ("B", False))

    def test_the_newest_completed_tree_wins(self):
        runs = [run("A", "success", "2026-12-09T10:00:00Z"), run("B", "success", "2026-12-09T10:02:00Z")]
        self.assertEqual(ci_push_range.select_base(runs, "C", "B", linear), ("B", False))

    def test_an_earlier_attempt_for_the_same_tree_is_not_a_base(self):
        runs = [run("C", "failure", "2026-12-09T10:04:00Z"), run("A", "success", "2026-12-09T10:00:00Z")]
        self.assertEqual(ci_push_range.select_base(runs, "C", "B", linear), ("A", False))

    def test_unfinished_and_non_push_runs_are_ignored(self):
        runs = [
            run("B", None, "2026-12-09T10:02:00Z", status="in_progress"),
            run("B", "success", "2026-12-09T10:01:00Z", event="pull_request"),
        ]
        self.assertEqual(ci_push_range.select_base(runs, "C", "B", linear), ("B", True))

    def test_a_tree_outside_the_pushed_history_is_not_a_base(self):
        runs = [run("X", "success", "2026-12-09T10:02:00Z")]
        self.assertEqual(
            ci_push_range.select_base(runs, "C", "B", lambda *_: False), ("B", True)
        )

    def test_no_history_falls_back_conservatively(self):
        self.assertEqual(ci_push_range.select_base([], "C", "B", linear), ("B", True))


class Cli(unittest.TestCase):
    def invoke(self, runs_file):
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "ci_push_range.py")
        return subprocess.run(
            [sys.executable, script, "--runs-file", runs_file, "--head", "C", "--event-base", "B"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.splitlines()

    def test_a_missing_or_malformed_history_is_conservative(self):
        with tempfile.TemporaryDirectory() as temp:
            self.assertEqual(
                self.invoke(os.path.join(temp, "absent.json")), ["base=B", "conservative=true"]
            )
            broken = os.path.join(temp, "broken.json")
            with open(broken, "w", encoding="utf-8") as handle:
                handle.write("{not json")
            self.assertEqual(self.invoke(broken), ["base=B", "conservative=true"])

    def test_pages_and_single_documents_are_both_read(self):
        page = {"workflow_runs": [run("A", "success", "2026-12-09T10:00:00Z")]}
        self.assertEqual(len(ci_push_range.workflow_runs(page)), 1)
        self.assertEqual(len(ci_push_range.workflow_runs([page, page])), 2)
        self.assertEqual(ci_push_range.workflow_runs(json.loads("null")), [])


if __name__ == "__main__":
    unittest.main()
