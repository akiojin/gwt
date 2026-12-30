"""Issue #5170 (specs/ci/pr-ci-throughput.md FR-020): a change is specs-only
when every changed file is a specification or Markdown under specs/. Anything else, an empty
list included, keeps every check running."""

import os
import subprocess
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import ci_specs_only  # noqa: E402

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "ci_specs_only.py")

# Changed-file lists of merged pull requests (2026-12).
PR_8345 = ["specs/core/test-hygiene-gates.md"]
PR_8241 = [
    "specs/ci/webview-e2e-infrastructure.md",
    "specs/core/agent-management.md",
    "specs/workspace/work-session-continuation.md",
]
PR_8212 = [
    "docs/design/issue-7007/spec-coverage.md",
    "specs/MIGRATION.md",
    "specs/core/agent-registry.md",
]
PR_8198 = [
    "docs/design/issue-7007/mock-full-refresh-v4.html",
    "docs/design/issue-7007/spec-coverage.md",
]
PR_8262 = [
    ".gwt/work/events/4c/4c3d51a0db68e8dbaebfa107e0a090f5c25e1ff892a3d02a31c8bcd7c5e569e3.jsonl",
]
PR_8356 = [
    ".github/workflows/build.yml",
    "AGENTS.md",
    "crates/gwt/tests/ci_concurrency_contract_test.rs",
    "scripts/ci_push_range.py",
]


class SpecsOnlyTest(unittest.TestCase):
    def test_spec_markdown_alone_is_specs_only(self):
        self.assertTrue(ci_specs_only.specs_only(PR_8345))
        self.assertTrue(ci_specs_only.specs_only(PR_8241))
        self.assertTrue(ci_specs_only.specs_only(["specs/MIGRATION.md"]))
        self.assertTrue(ci_specs_only.specs_only(["specs/core/a.json", "specs/README.md"]))

    def test_the_rules_and_the_schema_are_not_specifications(self):
        for path in ("specs/rules.json", "specs/spec.schema.json", "specs/a/b/c.json", "specs/core/a.bind.yaml"):
            self.assertFalse(ci_specs_only.specs_only([path]), path)

    def test_any_other_path_keeps_every_check(self):
        for files in (PR_8212, PR_8198, PR_8262, PR_8356):
            self.assertFalse(ci_specs_only.specs_only(files), files)

    def test_a_work_record_beside_a_spec_keeps_every_check(self):
        self.assertFalse(ci_specs_only.specs_only(PR_8345 + PR_8262))

    def test_markdown_outside_specs_keeps_every_check(self):
        self.assertFalse(ci_specs_only.specs_only(PR_8345 + ["README.md"]))
        self.assertFalse(ci_specs_only.specs_only(["docs/specs/notes.md"]))
        self.assertFalse(ci_specs_only.specs_only(["crates/gwt/specs/a.md"]))

    def test_a_non_markdown_file_under_specs_keeps_every_check(self):
        self.assertFalse(ci_specs_only.specs_only(["specs/ci/check.py"]))
        self.assertFalse(ci_specs_only.specs_only(["specs/ci/a.md", "specs/x.json"]))

    def test_a_rename_into_specs_lists_its_old_path(self):
        # The caller lists both sides of a rename; the old path decides.
        renamed = ["specs/core/parity.md", "docs/gui-envelope-parity.md"]
        self.assertFalse(ci_specs_only.specs_only(renamed))

    def test_an_empty_list_keeps_every_check(self):
        self.assertFalse(ci_specs_only.specs_only([]))
        self.assertFalse(ci_specs_only.specs_only(["", "  "]))

    def run_script(self, stdin):
        return subprocess.run(
            [sys.executable, SCRIPT],
            input=stdin,
            capture_output=True,
            text=True,
            check=True,
        ).stdout

    def test_the_script_prints_one_output_line(self):
        self.assertEqual(self.run_script("\n".join(PR_8241) + "\n"), "specs_only=true\n")
        self.assertEqual(self.run_script("\n".join(PR_8356) + "\n"), "specs_only=false\n")

    def test_a_failed_listing_reaches_the_script_as_no_input(self):
        self.assertEqual(self.run_script(""), "specs_only=false\n")


if __name__ == "__main__":
    unittest.main()
