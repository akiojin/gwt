"""Tests for the shared project-index path policy."""

from __future__ import annotations

import contextlib
import io
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import chroma_index_runner as runner
from tests.git_fixture import git_fixture_env


class IndexPathPolicyTests(unittest.TestCase):
    def test_collect_files_honors_nested_gitignore(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            app = root / "packages" / "app"
            app.mkdir(parents=True)
            (app / ".gitignore").write_text("*.generated\n", encoding="utf-8")
            (app / "view.generated").write_text("ignored\n", encoding="utf-8")
            (app / "view.rs").write_text("fn view() {}\n", encoding="utf-8")

            collected = {
                "legacy": {path.relative_to(root).as_posix() for path in runner.collect_files(root)},
                "strict": {relative for relative, _ in runner._collect_file_index_v2_files_strict(root)},
            }

            for collector, rels in collected.items():
                with self.subTest(collector=collector):
                    self.assertIn("packages/app/view.rs", rels)
                    self.assertNotIn("packages/app/view.generated", rels)

    def test_collect_files_honors_git_info_exclude(self):
        if shutil.which("git") is None:
            self.skipTest("git is required for info/exclude policy coverage")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            subprocess.run(
                ["git", "init", str(root)], check=True, capture_output=True,
                env=git_fixture_env(),
            )
            (root / ".git" / "info" / "exclude").write_text(
                "local-secret.txt\n",
                encoding="utf-8",
            )
            (root / "local-secret.txt").write_text("secret\n", encoding="utf-8")
            (root / "src.rs").write_text("fn main() {}\n", encoding="utf-8")

            rels = {
                path.relative_to(root).as_posix()
                for path in runner.collect_files(root)
            }

            self.assertIn("src.rs", rels)
            self.assertNotIn("local-secret.txt", rels)

    def test_ignore_rules_select_the_files_git_selects(self):
        if shutil.which("git") is None:
            self.skipTest("git is the reference for ignore rules")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            env = git_fixture_env()
            subprocess.run(["git", "init", str(root)], check=True, capture_output=True, env=env)
            rules = {
                ".gitignore": [
                    "# comment", "/package-lock.json", "*.log", "!keep.log", "logs/", "!logs/kept.rs",
                    "cache/*", "!cache/keep/", "/docs/*.tmp.md", "**/gen/*.rs", "a/**/z.rs", "[bc]at.rs",
                    "[!d]og.rs", "q?.rs", "\\#hash.rs", "\\!bang.rs", "trail.rs   ", "x+y.rs", "sub/only",
                ],
                "nested/.gitignore": ["*.rs", "!view.rs", "/top.txt"],
                ".git/info/exclude": ["shared.rs", "notes.rs"],
            }
            rules[".gitignore"].append("!shared.rs")
            for name, lines in rules.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("\n".join(lines) + "\n", encoding="utf-8")
            names = [
                "package-lock.json", "web/package-lock.json", "a.log", "keep.log", "deep/keep.log",
                "logs/kept.rs", "cache/x.rs", "cache/keep/y.rs", "cache/keep/z.log",
                "docs/a.tmp.md", "docs/in/a.tmp.md", "gen/a.rs", "m/gen/a.rs", "m/gen/in/a.rs",
                "a/z.rs", "a/b/c/z.rs", "bat.rs", "cat.rs", "hat.rs", "dog.rs", "fog.rs", "q1.rs", "q12.rs",
                "#hash.rs", "!bang.rs", "trail.rs", "x+y.rs", "xxy.rs", "sub/only", "m/sub/only",
                "nested/view.rs", "nested/other.rs", "nested/in/view.rs", "nested/top.txt", "nested/in/top.txt",
                "shared.rs", "notes.rs", "plain.rs",
            ]
            for name in names:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("text\n", encoding="utf-8")
            listed = subprocess.run(
                ["git", "-C", str(root), "ls-files", "--others", "--exclude-per-directory=.gitignore",
                 f"--exclude-from={root / '.git/info/exclude'}", "-z"],
                check=True, capture_output=True, text=True, env=env,
            ).stdout.split("\0")
            expected = {name for name in names if name in listed}

            for collector, found in {
                "legacy": {path.relative_to(root).as_posix() for path in runner.collect_files(root)},
                "strict": {name for name, _ in runner._collect_file_index_v2_files_strict(root)},
            }.items():
                with self.subTest(collector=collector):
                    self.assertEqual({name for name in names if name in found}, expected)

    def test_ignore_files_select_the_files_ripgrep_selects(self):
        # The Rust test reads the same table and compares it with ripgrep's walker.
        cases = json.loads(
            Path(__file__).with_name("project_ignore_cases.json").read_text(encoding="utf-8")
        )
        by_gwt = cases["decided_by_gwt"]
        names = {*cases["indexed"], *cases["hidden"], *by_gwt["indexed"], *by_gwt["hidden"]}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            subprocess.run(
                ["git", "init", str(root)], check=True, capture_output=True, env=git_fixture_env()
            )
            texts = {name: "\n".join(lines) + "\n" for name, lines in cases["rules"].items()}
            for name, text in {**texts, **dict.fromkeys(names, "text\n")}.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")

            # The walk never enters `.gwt`, so its allowed files are not listed here.
            for collector, found in {
                "legacy": {path.relative_to(root).as_posix() for path in runner.collect_files(root)},
                "strict": {name for name, _ in runner._collect_file_index_v2_files_strict(root)},
            }.items():
                with self.subTest(collector=collector):
                    self.assertEqual(found & names, set(cases["indexed"]))

    def test_an_ignore_file_added_changed_and_removed_moves_tracked_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            env = git_fixture_env()

            def git(*args):
                subprocess.run(
                    ["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@example.test",
                     *args], check=True, capture_output=True, env=env,
                )

            def indexed():
                """What a search can return: the canonical tree, corrected by the worktree."""
                tree = runner._canonical_git_tree(root)
                base = runner._canonical_base_records(root, tree)
                visible = runner._capture_visible_file_records(
                    root, tree, {record["path"]: record for record in base})
                plan = runner._plan_file_index_v2_overlay(base, visible)
                shadow = {*plan["files_shadow"], *plan["files_docs_shadow"]}
                names = {record["path"] for record in base} - shadow
                names |= {record["path"] for record in plan["upserts"]}
                return names - {runner.IGNORE_FILE}, {record["path"] for record in base}

            git("init")
            for name in ["src/a.rs", "docs/perf/run.json", "docs/perf/README.md"]:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("text\n", encoding="utf-8")
            git("add", "-A")
            git("commit", "-m", "fixture")
            everything = {"src/a.rs", "docs/perf/run.json", "docs/perf/README.md"}
            self.assertEqual(indexed()[0], everything)

            rules = root / runner.IGNORE_FILE
            rules.write_text("docs/perf/\n", encoding="utf-8")
            self.assertEqual(indexed()[0], {"src/a.rs"}, "added, not committed")
            git("add", "-A")
            git("commit", "-m", "leave the measurements out")
            found, base = indexed()
            self.assertEqual(found, {"src/a.rs"})
            self.assertEqual(base, {"src/a.rs", runner.IGNORE_FILE}, "nothing hidden is embedded")

            rules.write_bytes(b"\xef\xbb\xbfdocs/perf/*\r\n!docs/perf/README.md\r\n")
            self.assertEqual(indexed()[0], {"src/a.rs", "docs/perf/README.md"}, "changed")

            rules.unlink()
            self.assertEqual(indexed()[0], everything, "removed")

    def test_collect_files_denies_common_generated_directories(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            for rel in [
                ".venv/lib/python/site.py",
                ".pytest_cache/v/cache/nodeids",
                ".gradle/caches/modules-2.bin",
                ".terraform/providers/state.json",
                "coverage/lcov.info",
            ]:
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("generated\n", encoding="utf-8")
            (root / "src.rs").write_text("fn main() {}\n", encoding="utf-8")

            rels = {
                path.relative_to(root).as_posix()
                for path in runner.collect_files(root)
            }

            self.assertEqual(rels, {"src.rs"})

    @unittest.skipIf(os.name == "nt", "Windows cannot create these names")
    def test_a_name_the_index_cannot_hold_skips_only_that_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()

            def git(*args):
                return subprocess.run(
                    ["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@example.test",
                     *args],
                    check=True, capture_output=True, text=True, env=git_fixture_env(),
                ).stdout.strip()

            git("init")
            names = ["ok.rs", "a\\b.png", "a\\b.rs", "line\nbreak.rs"]
            for name in names:
                (root / name).write_text("fn main() {}\n", encoding="utf-8")
            git("add", "-A")
            git("commit", "-m", "fixture")
            tree = git("rev-parse", "HEAD^{tree}")
            for name in names:
                (root / name).write_text("fn changed() {}\n", encoding="utf-8")
            (root / "new\\file.rs").write_text("fn untracked() {}\n", encoding="utf-8")

            errors = io.StringIO()
            with contextlib.redirect_stderr(errors):
                canonical = runner._git_tree_blob_entries(root, tree, "")
                visible = runner._collect_file_index_v2_files_strict(root)
            self.assertEqual([path for path, _, _ in canonical], ["ok.rs"])
            self.assertEqual([path for path, _ in visible], ["ok.rs"])
            self.assertEqual([path for path, _, _ in runner._git_index_blob_entries(root)], ["ok.rs"])
            self.assertEqual(runner._git_worktree_dirty_paths(root), {"ok.rs"})
            self.assertIn("3 canonical file(s) are not indexed", errors.getvalue())
            self.assertIn("3 visible file(s) are not indexed", errors.getvalue())
            self.assertEqual(len(errors.getvalue().splitlines()), 2)

    def test_only_an_unusable_name_is_skipped_and_an_escape_still_stops(self):
        usable = runner._canonical_git_rel_path
        self.assertEqual(usable("app/日本.rs".encode(), "app/"), "日本.rs")
        self.assertIsNone(usable(b"app/\xff.rs", "app/"))
        self.assertIsNone(usable(b"app/../x.rs", "app/"))
        with self.assertRaisesRegex(RuntimeError, "escaped the project prefix"):
            usable(b"other/x.rs", "app/")
        self.assertFalse(runner._is_usable_file_index_v2_name("\udcff.rs"))

    def test_shared_policy_exposes_memory_allowlist(self):
        policy = runner.load_index_path_policy()

        self.assertIn(".gwt/work/memory.md", policy["allow_paths"])
        self.assertIn(".gwt/work/discussions.md", policy["allow_paths"])
        self.assertIn(".gwt", policy["deny_root_prefixes"])


if __name__ == "__main__":
    unittest.main()
