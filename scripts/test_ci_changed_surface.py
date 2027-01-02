import subprocess
import sys
import unittest
from pathlib import Path

from ci_changed_surface import SURFACES, surfaces

ROOT = Path(__file__).resolve().parent.parent


class ChangedSurfaceTest(unittest.TestCase):
    def test_a_rust_change_affects_neither(self):
        self.assertEqual(
            surfaces(["crates/gwt/src/scheduler.rs", "crates/gwt-core/src/index.rs", "docs/a.md"]),
            {"python": False, "webview": False, "screen": False},
        )

    def test_a_frontend_change_affects_the_browser_suite(self):
        for path, screen in (
            ("crates/gwt/web/app.js", True),
            ("crates/gwt/web-react/src/a.jsx", True),
            ("crates/gwt/playwright/tests/a.spec.ts", False),
            ("crates/gwt/src/embedded_web.rs", False),
        ):
            self.assertEqual(
                surfaces([path]), {"python": False, "webview": True, "screen": screen}, path
            )

    def test_a_screen_change_is_one_a_person_can_see(self):
        for path in ("crates/gwt/web/styles/app.css", "crates/gwt/web-mobile/page.css"):
            self.assertTrue(surfaces([path])["screen"], path)
        for path in (
            "crates/gwt/web/__tests__/a.test.mjs",
            "crates/gwt/web-react/src/__tests__/a.test.mjs",
            "crates/gwt/web-mobile/__tests__/a.test.mjs",
            "crates/gwt/web-react/package.json",
            "scripts/a.sh",
        ):
            self.assertFalse(surfaces([path])["screen"], path)

    def test_the_index_runner_affects_the_python_suite(self):
        self.assertEqual(
            surfaces(["crates/gwt-core/runtime/chroma_index_runner.py"]),
            {"python": True, "webview": False, "screen": False},
        )

    def test_scripts_and_workflows_affect_both(self):
        for path in ("scripts/run-visual-tests.sh", ".github/workflows/test.yml"):
            self.assertEqual(surfaces([path]), {"python": True, "webview": True, "screen": False}, path)

    def test_one_affected_path_is_enough(self):
        self.assertTrue(surfaces(["crates/gwt/src/a.rs", "crates/gwt/web/a.js"])["webview"])

    def test_an_empty_listing_skips_nothing(self):
        for listing in ([], ["", "\n"]):
            self.assertEqual(surfaces(listing), {"python": True, "webview": True, "screen": True})

    def test_every_listed_path_exists(self):
        # A moved directory would silently stop selecting its check.
        for prefixes in SURFACES.values():
            for prefix in prefixes:
                self.assertTrue(list(ROOT.glob(prefix.rstrip("/") + ("*" if not (ROOT / prefix).exists() else ""))), prefix)

    def test_the_command_prints_github_outputs(self):
        result = subprocess.run(
            [sys.executable, str(ROOT / "scripts/ci_changed_surface.py")],
            input="crates/gwt/src/a.rs\n", capture_output=True, text=True, check=True,
        )
        self.assertEqual(result.stdout, "python=false\nwebview=false\nscreen=false\n")


if __name__ == "__main__":
    unittest.main()
