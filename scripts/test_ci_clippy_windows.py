"""Tests for ci-clippy-windows.sh (pr-ci-throughput FR-029)."""

from __future__ import annotations

import os
import pathlib
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name("ci-clippy-windows.sh")


@unittest.skipIf(os.name == "nt", "the script runs on a Linux host")
class ClippyWindowsTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = pathlib.Path(directory.name)
        self.repo = root / "repo"
        self.calls = root / "calls"
        tools = root / "bin"
        self.repo.mkdir()
        tools.mkdir()
        for name in ("cargo", "rustup", "x86_64-w64-mingw32-gcc"):
            tool = tools / name
            tool.write_text(f'#!/bin/sh\necho "{name} $*" >> "{self.calls}"\nexit "${{TOOL_EXIT:-0}}"\n')
            tool.chmod(0o755)
        self.env = {
            **os.environ,
            "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_NOSYSTEM": "1",
        }
        self.env.pop("GITHUB_ACTIONS", None)
        self.git("init", "-q")
        self.commit("README.md")

    def git(self, *args: str) -> None:
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"]
        subprocess.run(["git", *identity, *args], cwd=self.repo, env=self.env, check=True)

    def commit(self, *paths: str) -> None:
        for path in paths:
            file = self.repo / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text("changed\n")
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", "change")

    def run_script(self, *args: str, **env: str) -> tuple[int, str]:
        result = subprocess.run(
            ["bash", str(SCRIPT), *args],
            cwd=self.repo,
            env={**self.env, **env},
            capture_output=True,
            text=True,
            check=False,
        )
        return result.returncode, self.calls.read_text() if self.calls.exists() else ""

    def test_a_change_without_rust_costs_nothing(self) -> None:
        self.commit("crates/gwt/web/app.js", "docs/a.rs.md")
        self.assertEqual(self.run_script(), (0, ""))

    def test_rust_and_what_builds_it_are_checked(self) -> None:
        for path in (
            "crates/gwt/src/a.rs",
            "Cargo.lock",
            "crates/gwt/Cargo.toml",
            "rust-toolchain.toml",
            ".github/workflows/lint.yml",
        ):
            with self.subTest(path):
                self.calls.unlink(missing_ok=True)
                self.commit(path, "docs/a.md")
                code, calls = self.run_script()
                self.assertEqual(code, 0)
                self.assertIn("cargo clippy --target x86_64-pc-windows-gnu", calls)

    def test_a_change_that_cannot_be_read_is_checked(self) -> None:
        for base in ("no-such-commit", "HEAD"):
            with self.subTest(base):
                self.calls.unlink(missing_ok=True)
                self.assertIn("cargo clippy", self.run_script(base)[1])

    def test_only_a_develop_pull_request_is_checked_in_ci(self) -> None:
        self.commit("src/a.rs")
        for base in ("main", ""):
            with self.subTest(base):
                code = self.run_script(GITHUB_ACTIONS="true", GITHUB_BASE_REF=base)
                self.assertEqual(code, (0, ""))
        _, calls = self.run_script(GITHUB_ACTIONS="true", GITHUB_BASE_REF="develop")
        self.assertIn("cargo clippy", calls)

    def test_a_finding_fails_the_check(self) -> None:
        self.commit("src/a.rs")
        self.assertNotEqual(self.run_script(TOOL_EXIT="1")[0], 0)


if __name__ == "__main__":
    unittest.main()
