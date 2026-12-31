"""The tests of the scripts have to run somewhere."""

from pathlib import Path
import re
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


if __name__ == "__main__":
    unittest.main()
