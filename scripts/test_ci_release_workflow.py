"""Exercise the actual release source gate and snapshot push with local Git repos."""

import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest


ROOT = Path(__file__).resolve().parents[1]
BASH = (str(Path(shutil.which("git")).parents[1] / "bin" / "bash.exe")
        if os.name == "nt" else shutil.which("bash"))


def workflow_script(filename, step):
    text = (ROOT / ".github" / "workflows" / filename).read_text(encoding="utf-8")
    block = text.split(f"- name: {step}\n", 1)[1].split("\n      - ", 1)[0]
    return textwrap.dedent(block.split("run: |\n", 1)[1])


def with_the_signing_script(folder):
    """The steps run it from the root of the repository."""
    (Path(folder) / "scripts").mkdir()
    shutil.copy2(ROOT / "scripts" / "macos-sign.sh", Path(folder) / "scripts")


class ReleaseWorkflowTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.repo = Path(self.temp.name) / "repo"
        self.repo.mkdir()
        self.git("init", "-b", "develop")
        self.git("config", "user.name", "Release test")
        self.git("config", "user.email", "release@example.test")
        self.commit("initial")
        self.git("branch", "main")
        remote = Path(self.temp.name) / "remote.git"
        self.git("clone", "--bare", ".", str(remote))
        self.git("remote", "add", "origin", str(remote))
        self.env = dict(os.environ, PR_HEAD_REF="release/v1.0.1",
                        PR_HEAD_REPO="owner/repo", GITHUB_REPOSITORY="owner/repo",
                        TAG_NAME="v1.0.1", GITHUB_OUTPUT=str(Path(self.temp.name) / "output"))

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, text=True,
                                       stderr=subprocess.STDOUT).strip()

    def remote_head(self, branch):
        line = self.git("ls-remote", "origin", f"refs/heads/{branch}")
        return line.split()[0] if line else None

    def commit(self, value):
        (self.repo / "source.txt").write_text(value, encoding="utf-8")
        self.git("add", "source.txt")
        self.git("commit", "-m", f"fix: {value}")
        return self.git("rev-parse", "HEAD")

    def run_step(self, filename, step):
        return subprocess.run([BASH, "-c", workflow_script(filename, step)],
                              cwd=self.repo, env=self.env, text=True, capture_output=True)

    def gate(self):
        return self.run_step("pr-source-check.yml", "Check PR source branch")

    def test_snapshot_stays_fixed_when_develop_advances_and_cannot_be_overwritten(self):
        result = self.run_step("prepare-release.yml", "Guard against existing release snapshot")
        self.assertEqual(result.returncode, 0, result.stderr)
        frozen = self.commit("version bump")
        result = self.run_step("prepare-release.yml", "Freeze release snapshot")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.remote_head("develop"), frozen, "the bump lands with its snapshot")
        self.assertIn("branch=release/v1.0.1", Path(self.env["GITHUB_OUTPUT"]).read_text())
        self.commit("subsequent delivery")
        self.git("push", "origin", "develop")
        self.assertEqual(self.remote_head("release/v1.0.1"), frozen)
        result = self.run_step("prepare-release.yml", "Guard against existing release snapshot")
        self.assertNotEqual(result.returncode, 0, "a rerun must refuse before another version bump")
        self.assertIn("release.status", result.stderr)
        result = self.run_step("prepare-release.yml", "Freeze release snapshot")
        self.assertNotEqual(result.returncode, 0, "a second push must not move the frozen head")
        self.assertEqual(self.remote_head("release/v1.0.1"), frozen)

    def test_the_bump_reaches_develop_only_together_with_its_snapshot(self):
        before = self.remote_head("develop")
        self.git("push", "origin", "HEAD:refs/heads/release/v1.0.1")
        self.commit("version bump")
        result = self.run_step("prepare-release.yml", "Freeze release snapshot")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.remote_head("develop"), before,
                         "a bump without its snapshot could never be released again")

        # The other half: develop moved, so no snapshot may appear either.
        self.git("push", "origin", ":refs/heads/release/v1.0.1")
        self.git("push", "origin", "HEAD:refs/heads/develop")
        self.git("reset", "--hard", "HEAD~1")
        moved = self.remote_head("develop")
        self.commit("another version bump")
        result = self.run_step("prepare-release.yml", "Freeze release snapshot")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.remote_head("develop"), moved, "develop is never forced")
        self.assertIsNone(self.remote_head("release/v1.0.1"))

    def test_develop_and_frozen_snapshot_pass_after_develop_advances(self):
        snapshot = self.commit("version bump")
        self.commit("subsequent delivery")
        self.git("push", "origin", "develop")
        self.git("checkout", "--detach", snapshot)
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.env["PR_HEAD_REF"] = "develop"
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_content_preserving_main_sync_passes(self):
        # Main gets a release merge with the same tree, as in the real pipeline.
        snapshot = self.commit("version bump")
        self.git("push", "origin", "develop")
        self.git("checkout", "main")
        self.git("merge", "--no-ff", "develop", "-m", "Merge release")
        self.git("checkout", "--detach", snapshot)
        self.git("merge", "--no-ff", "main", "-m", "Sync main")
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_source_outside_develop_and_wrong_repository_are_rejected(self):
        self.commit("unmerged feature")
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, "release naming must not bypass develop")
        self.assertIn("develop", result.stdout + result.stderr)
        self.env["PR_HEAD_REF"] = "develop"
        self.env["PR_HEAD_REPO"] = "fork/repo"
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, "a fork's develop is not this repository's develop")


SUBMISSION_ID = "5ebbf247-cd26-4fd7-b98b-0aee62027f6a"
FAKE_XCRUN = """#!/bin/bash
# Stands in for Apple's tools: records each call and fails where the test says.
printf '%s\n' "$*" >> "$FAKE_LOG"
case "$1 $2" in
  "notarytool submit")
    [[ "${FAKE_SUBMIT_FAILS:-}" == 1 ]] && { echo "Error: HTTP status code: 403." >&2; exit 1; }
    printf '{"id": "%s", "message": "Successfully uploaded file"}\n' "$FAKE_ID"
    ;;
  "notarytool wait")
    calls=$(grep -c '^notarytool wait ' "$FAKE_LOG")
    if (( calls <= FAKE_WAIT_FAILURES )); then
      echo "Error: HTTPError(statusCode: nil, NSURLErrorDomain Code=-1004)" >&2
      exit 1
    fi
    echo "  status: Accepted"
    ;;
  "stapler staple")
    calls=$(grep -c '^stapler staple ' "$FAKE_LOG")
    if (( calls <= ${FAKE_STAPLE_FAILURES:-0} )); then
      echo "The staple and validate action failed! Error 65."
      exit 65
    fi
    ;;
esac
"""


class NotarizeStepTests(unittest.TestCase):
    """Issue #5170: run the real `Sign and notarize DMG` step against stand-in tools."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        root = Path(self.temp.name)
        tools = root / "tools"
        tools.mkdir()
        self.log = root / "calls.log"
        self.log.touch()
        (tools / "xcrun").write_text(FAKE_XCRUN, encoding="utf-8")
        with_the_signing_script(root)
        (tools / "codesign").write_text(FAKE_CODESIGN, encoding="utf-8")
        for name in ("spctl", "sleep"):
            (tools / name).write_text(f'#!/bin/bash\necho "{name} $*" >> "$FAKE_LOG"\n', encoding="utf-8")
        for tool in tools.iterdir():
            tool.chmod(0o755)
        self.env = dict(os.environ, PATH=f"{tools}{os.pathsep}{os.environ['PATH']}",
                        FAKE_LOG=str(self.log), FAKE_ID=SUBMISSION_ID, FAKE_WAIT_FAILURES="0",
                        APPLE_ID="id", APPLE_ID_PASSWORD="password", APPLE_TEAM_ID="team",
                        GWT_CODESIGN_IDENTITY="identity")
        self.script = workflow_script("release.yml", "Sign and notarize DMG").replace(
            "${{ matrix.dmg_name }}", "gwt-test.dmg")

    def notarize(self, **env):
        result = subprocess.run([BASH, "-c", self.script], cwd=self.temp.name,
                                env=dict(self.env, **env), text=True, capture_output=True)
        return result, self.log.read_text(encoding="utf-8").splitlines()

    def calls(self, lines, prefix):
        return [line for line in lines if line.startswith(prefix)]

    def test_a_dropped_connection_while_waiting_does_not_submit_again(self):
        result, lines = self.notarize(FAKE_WAIT_FAILURES="2")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.calls(lines, "notarytool submit ")), 1)
        waits = self.calls(lines, "notarytool wait ")
        self.assertEqual(len(waits), 3)
        self.assertTrue(all(f"wait {SUBMISSION_ID} " in wait for wait in waits), waits)
        self.assertEqual(len(self.calls(lines, "stapler staple ")), 1)
        self.assertEqual(len(self.calls(lines, "spctl ")), 2)

    def test_waiting_gives_up_after_five_attempts_without_stapling(self):
        result, lines = self.notarize(FAKE_WAIT_FAILURES="99")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(self.calls(lines, "notarytool submit ")), 1)
        self.assertEqual(len(self.calls(lines, "notarytool wait ")), 5)
        self.assertEqual(self.calls(lines, "stapler "), [])

    def test_a_ticket_that_is_not_ready_yet_is_asked_for_again(self):
        result, lines = self.notarize(FAKE_STAPLE_FAILURES="2")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.calls(lines, "notarytool submit ")), 1)
        self.assertEqual(len(self.calls(lines, "stapler staple ")), 3)
        self.assertEqual(len(self.calls(lines, "stapler validate ")), 1)

    def test_a_ticket_that_never_arrives_fails_the_step(self):
        result, lines = self.notarize(FAKE_STAPLE_FAILURES="99")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(self.calls(lines, "stapler staple ")), 11)
        self.assertEqual(self.calls(lines, "stapler validate "), [])
        self.assertEqual(self.calls(lines, "spctl "), [])

    def test_a_refused_submission_fails_at_once(self):
        result, lines = self.notarize(FAKE_SUBMIT_FAILS="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(self.calls(lines, "notarytool submit ")), 1)
        self.assertEqual(self.calls(lines, "notarytool wait "), [])
        self.assertEqual(self.calls(lines, "stapler "), [])


FAKE_CODESIGN = """#!/bin/bash
# Records each call and fails on the one the test names. Asked what a signature
# holds, it shows the time stamp of Apple.
[[ "$1" == --display ]] && { echo "Timestamp=Dec 29, 2026 at 16:25:36" >&2; exit 0; }
printf '%s\\n' "$*" >> "$FAKE_LOG"
[[ -z "${FAKE_FAILS_ON:-}" || "$*" != *"$FAKE_FAILS_ON" ]]
"""


class SignAppBundleTests(unittest.TestCase):
    """SPEC installer-and-update AC-066: the app is signed and checked before it is packed."""

    APP = "dist/GWT.app"

    def sign(self, **env):
        with tempfile.TemporaryDirectory() as temp:
            tool = Path(temp) / "codesign"
            tool.write_text(FAKE_CODESIGN, encoding="utf-8")
            tool.chmod(0o755)
            with_the_signing_script(temp)
            log = Path(temp) / "calls.log"
            log.touch()
            result = subprocess.run(
                [BASH, "-c", workflow_script("release.yml", "Sign app bundle")], cwd=temp,
                env=dict(os.environ, PATH=f"{temp}{os.pathsep}{os.environ['PATH']}",
                         FAKE_LOG=str(log), GWT_CODESIGN_IDENTITY="identity", **env),
                text=True, capture_output=True)
            return result, log.read_text(encoding="utf-8").splitlines()

    def test_both_programs_are_signed_before_the_app_and_the_result_is_verified(self):
        result, calls = self.sign()
        self.assertEqual(result.returncode, 0, result.stderr)
        *signed, verified = calls
        self.assertEqual({call.split()[-1] for call in signed[:-1]},
                         {f"{self.APP}/Contents/MacOS/gwt", f"{self.APP}/Contents/MacOS/gwtd"})
        self.assertEqual(signed[-1].split()[-1], self.APP, "the bundle seals what is inside")
        for call in signed:
            # Apple notarizes only a hardened runtime with a secure timestamp.
            for option in ("--options runtime", "--timestamp", "--sign identity"):
                self.assertIn(option, call)
        for option in ("--verify", "--deep", "--strict", self.APP):
            self.assertIn(option, verified.split())

    def test_a_signature_that_fails_stops_the_release(self):
        for target in ("Contents/MacOS/gwtd", "Contents/MacOS/gwt", "GWT.app",
                       "--verbose=4 dist/GWT.app"):
            with self.subTest(target=target):
                result, calls = self.sign(FAKE_FAILS_ON=target)
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue(calls[-1].endswith(target), calls)

    def test_the_dmg_job_signs_notarizes_and_checks_before_it_uploads(self):
        workflow = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
        job = re.split(r"\n  (?=\S)", workflow.split("\n  build-dmg:\n", 1)[1], maxsplit=1)[0]
        steps = ("Create app bundle", "Prepare macOS signing keychain", "Sign app bundle",
                 "Create DMG", "Sign and notarize DMG", "Validate DMG contents", "Upload artifact")
        places = [job.index(f"- name: {step}\n") for step in steps]
        self.assertEqual(places, sorted(places))
        validate = workflow_script("release.yml", "Validate DMG contents")
        for check in ("hdiutil attach ", "codesign --verify --deep --strict"):
            self.assertIn(check, validate)


if __name__ == "__main__":
    unittest.main()
