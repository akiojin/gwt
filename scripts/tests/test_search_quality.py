import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch
from subprocess import CompletedProcess, TimeoutExpired

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import search_quality as quality


def result(scope, **target):
    return {"scope": scope, "target": target}


class SearchQualityTests(unittest.TestCase):
    def test_benchmark_cases_are_auditable(self):
        cases = quality.load_cases(quality.DATASET.read_bytes())
        self.assertEqual(30, len(cases))
        for case in cases:
            self.assertTrue(case["reason"])
            if case["scope"] != "issues":
                self.assertTrue((quality.ROOT / case["expected"]).is_file(), case)

    def test_first_matching_document_uses_public_rank(self):
        cases = [
            {"id": "s", "scope": "specs", "query": "spec", "expected": "specs/x.md"},
            {"id": "i", "scope": "issues", "query": "issue", "expected": 7},
            {"id": "f", "scope": "files", "query": "file", "expected": "src/x.rs"},
        ]
        others = [result("issues", kind="issue", number=8)] * 5
        payloads = [
            {"results": [result("specs", kind="spec_file", path="specs/x.md")]},
            {"results": [*others, result("issues", kind="issue", number=7)],
             "stale_scopes": ["issues"]},
            {"results": [result("files", kind="file", path="src/other.rs")]},
        ]
        report = quality.evaluate(cases, lambda case: payloads.pop(0))
        self.assertEqual([1, 6, None], [row["rank"] for row in report["queries"]])
        self.assertEqual(["issues"], report["queries"][1]["stale_scopes"])
        self.assertEqual(1 / 3, report["overall"]["hit_at_5"])
        self.assertEqual(2 / 3, report["overall"]["hit_at_10"])
        self.assertAlmostEqual((1 + 1 / 6) / 3, report["overall"]["mrr_at_10"])
        self.assertEqual(1 / 6, report["by_scope"]["issues"]["mrr_at_10"])
        self.assertEqual(0, report["by_scope"]["files"]["hit_at_10"])

    def test_search_adapter_uses_the_public_single_scope_command(self):
        case = {"id": "s", "scope": "specs", "query": "仕様 を探す"}
        payload = {"ok": True, "results": []}
        with patch.object(quality.subprocess, "run", return_value=CompletedProcess(
            [], 0, json.dumps({"ok": True, "data": payload}), ""
        )) as run:
            self.assertEqual(payload, quality.search("gwtd", case))
        self.assertEqual(["gwtd"], run.call_args.args[0])
        envelope = json.loads(run.call_args.kwargs["input"])
        self.assertEqual("search", envelope["operation"])
        self.assertEqual({"query": case["query"], "scopes": ["specs"],
                          "match_mode": "semantic", "n_results": 10}, envelope["params"])

    def test_unavailable_or_failed_search_does_not_become_a_miss(self):
        case = {"id": "s", "scope": "specs", "query": "spec"}
        for code, envelope in [
            (0, {"ok": True, "data": {"ok": True, "results": [],
                                      "unavailable_scopes": [{"scope": "specs"}]}}),
            (2, {"ok": False, "error": "not ready"}),
        ]:
            with self.subTest(code=code), patch.object(
                quality.subprocess, "run", return_value=CompletedProcess(
                    [], code, json.dumps(envelope), ""
                )
            ), self.assertRaisesRegex(ValueError, "s:"):
                quality.search("gwtd", case)

    def test_timeout_names_the_case(self):
        case = {"id": "s", "scope": "specs", "query": "spec"}
        with patch.object(quality.subprocess, "run", side_effect=TimeoutExpired(
            ["gwtd"], 120
        )), self.assertRaisesRegex(ValueError, "s:.*timed out"):
            quality.search("gwtd", case)


if __name__ == "__main__":
    unittest.main()
