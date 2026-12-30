"""The tests of the scripts have to run somewhere, and a nightly failure has to
reach its own Issue."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).parent
ROOT = SCRIPTS.parent


class ScriptTests(unittest.TestCase):
    def test_every_test_of_a_script_is_run_by_a_workflow(self):
        # The release checks are run by lint.yml through this script.
        callers = [*ROOT.glob(".github/workflows/*.yml"), SCRIPTS / "check-release-flow.sh"]
        text = "\n".join(path.read_text(encoding="utf-8") for path in callers)
        tests = [path.name for path in SCRIPTS.iterdir()
                 if re.fullmatch(r".+\.test\.[mc]js|test[_-].+\.py", path.name)
                 # The Python runner job collects these by their name.
                 and not path.name.startswith("test_ci_")]
        self.assertEqual([], [name for name in sorted(tests) if name not in text])


class NightlyReportTests(unittest.TestCase):
    TITLE = "fix(ci): nightly Windows verification failed"

    def report(self, issues):
        """Run the real step with a `gh` that answers with `issues`."""
        workflow = (ROOT / ".github/workflows/nightly.yml").read_text(encoding="utf-8")
        step = workflow.split("- name: File or update the nightly failure Issue", 1)[1]
        script = "\n".join(line.removeprefix(" " * 10) for line in step.split("run: |\n", 1)[1].splitlines())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "issues.json").write_text(json.dumps(issues))
            gh = root / "gh"
            gh.write_text('''#!/usr/bin/env bash
if [ "$2" = list ]; then
  while [ "$1" != --jq ]; do shift; done
  jq -r "$2" "$ROOT_DIR/issues.json"
else
  echo "$2 $3" >> "$ROOT_DIR/writes"
fi
''')
            gh.chmod(0o755)
            subprocess.run(["bash", "-c", script], check=True, env={
                **os.environ, "PATH": f"{root}:{os.environ['PATH']}", "ROOT_DIR": str(root), "REPO": "o/r",
                "RUN_URL": "url", "TITLE": self.TITLE, "SEARCH": "x"})
            return (root / "writes").read_text().strip()

    def test_a_similar_title_is_another_issue(self):
        other = {"number": 7, "title": "perf(ci): nightly Windows verification takes 5 hours"}
        self.assertEqual("create --repo", self.report([other]))
        self.assertEqual("comment 9", self.report([other, {"number": 9, "title": self.TITLE}]))


if __name__ == "__main__":
    unittest.main()
