"""Phase 70 T-IDX-386 (Issue #3264): cooperative yield cross-process contract.

FR-389 / Issue #5431: background embedding checkpoints after each document. When a
higher-priority claimant is pending on the host-wide heavy lease, the
background build yields at the batch boundary, leaves a resumable
continuation, keeps the previously active index intact (AS-5), and a
follow-up run resumes without re-embedding already-staged documents.

The runner is exercised as a real subprocess (cross-process fidelity on both
Windows and POSIX): the pending heavy claimant is injected through the
coordinator directory (`GWT_INDEX_COORDINATOR_ROOT`).
"""

from __future__ import annotations

import contextlib
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
import uuid
from unittest import mock
from pathlib import Path

import chroma_index_runner as runner
from tests.git_fixture import git_fixture_env

RUNNER_PATH = Path(runner.__file__).resolve()

REPO_HASH = "abc1234567890def"
WORKTREE_HASH = "111122223333ffff"
TOTAL_DOCS = 40
CHECKPOINT_BATCH = 1


def _write_pending_claimant(coordinator_root: Path, priority: str) -> Path:
    pending_dir = coordinator_root / "heavy.pending"
    pending_dir.mkdir(parents=True, exist_ok=True)
    path = pending_dir / f"{uuid.uuid4()}.json"
    path.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "owner": {"pid": 999999, "start_id": "test-claimant"},
                "priority": priority,
                "registered_at_ms": 0,
            }
        ),
        encoding="utf-8",
    )
    return path


class CooperativeYieldTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        base = Path(self._tmp.name)
        self.home = base / "home"
        self.home.mkdir()
        self.coordinator_root = base / "coordinator"
        self.coordinator_root.mkdir()
        self.project_root = base / "project"
        src = self.project_root / "src"
        src.mkdir(parents=True)
        for index in range(TOTAL_DOCS):
            (src / f"module_{index:02}.rs").write_text(
                f"//! module {index}\nfn feature_{index}() {{}}\n",
                encoding="utf-8",
            )
        self.db_root = self.home / ".gwt" / "index"

    def tearDown(self):
        self._tmp.cleanup()

    def _run_index(self) -> dict:
        env = os.environ.copy()
        env["HOME"] = str(self.home)
        env["USERPROFILE"] = str(self.home)
        env["GWT_INDEX_FAKE_EMBEDDING"] = "1"
        env["GWT_INDEX_COORDINATOR_ROOT"] = str(self.coordinator_root)
        proc = subprocess.run(
            [
                sys.executable,
                str(RUNNER_PATH),
                "--action",
                "index-files",
                "--repo-hash",
                REPO_HASH,
                "--worktree-hash",
                WORKTREE_HASH,
                "--project-root",
                str(self.project_root),
                "--mode",
                "full",
                "--scope",
                "files",
                "--qos",
                "background",
            ],
            capture_output=True,
            text=True,
            timeout=180,
            env=env,
        )
        self.assertEqual(
            proc.returncode,
            0,
            f"runner failed: stdout={proc.stdout!r} stderr={proc.stderr!r}",
        )
        lines = [line for line in proc.stdout.splitlines() if line.strip()]
        self.assertTrue(lines, f"runner produced no stdout payload: {proc.stderr!r}")
        return json.loads(lines[-1])

    def _files_status(self) -> dict:
        return runner._scope_status_v2(
            REPO_HASH, WORKTREE_HASH, "files", db_root=self.db_root
        )

    def test_background_build_yields_at_checkpoint_and_resumes_from_staging(self):
        # 1. Baseline: a full build completes and becomes the active index.
        baseline = self._run_index()
        self.assertTrue(baseline.get("ok"), baseline)
        self.assertEqual(baseline.get("indexed"), TOTAL_DOCS, baseline)
        status = self._files_status()
        self.assertTrue(status["healthy"], status)
        self.assertEqual(status["document_count"], TOTAL_DOCS, status)

        # 2. An interactive claimant is pending on the heavy lease: the
        #    background rebuild must yield at the next document boundary with a
        #    resumable continuation instead of finishing the batch. Every
        #    document is changed first so the rebuild has real embedding work
        #    (unchanged records are reused without checkpoints, FR-391).
        for index in range(TOTAL_DOCS):
            (self.project_root / "src" / f"module_{index:02}.rs").write_text(
                f"//! module {index} v2\nfn feature_{index}_v2() {{}}\n",
                encoding="utf-8",
            )
        pending = _write_pending_claimant(self.coordinator_root, "interactive-search")
        yielded = self._run_index()
        self.assertTrue(yielded.get("ok"), yielded)
        self.assertTrue(
            yielded.get("yielded"),
            f"background build must yield to the pending interactive claimant: {yielded}",
        )
        self.assertTrue(yielded.get("resumable"), yielded)
        self.assertEqual(
            yielded.get("newly_embedded"),
            CHECKPOINT_BATCH,
            f"yield must happen at the next document checkpoint: {yielded}",
        )

        # 3. AS-5 / FR-390: the previously active index stays intact and
        #    searchable while the rebuild is parked in staging.
        status = self._files_status()
        self.assertTrue(
            status["healthy"],
            f"active index must stay healthy after a yielded rebuild: {status}",
        )
        self.assertEqual(
            status["document_count"],
            TOTAL_DOCS,
            f"active index must keep serving all documents after a yield: {status}",
        )

        # 4. Once the higher-priority claimant is gone, the rebuild resumes
        #    from the staged continuation and only embeds the remainder.
        pending.unlink()
        resumed = self._run_index()
        self.assertTrue(resumed.get("ok"), resumed)
        self.assertFalse(resumed.get("yielded"), resumed)
        self.assertEqual(resumed.get("indexed"), TOTAL_DOCS, resumed)
        self.assertEqual(
            resumed.get("newly_embedded"),
            TOTAL_DOCS - CHECKPOINT_BATCH,
            f"resume must not re-embed already-staged documents: {resumed}",
        )
        status = self._files_status()
        self.assertTrue(status["healthy"], status)
        self.assertEqual(status["document_count"], TOTAL_DOCS, status)

    def test_equal_priority_pending_does_not_preempt_background_build(self):
        _write_pending_claimant(self.coordinator_root, "background")
        payload = self._run_index()
        self.assertTrue(payload.get("ok"), payload)
        self.assertFalse(
            payload.get("yielded"),
            f"equal-priority claimants must not preempt the running build: {payload}",
        )
        self.assertEqual(payload.get("indexed"), TOTAL_DOCS, payload)



def _write_reservation(coordinator_root: Path, priority: str, reserved_until_ms: int) -> Path:
    """Issue #4086: a durable pending claim with no live lock holder."""
    pending_dir = coordinator_root / "heavy.pending"
    pending_dir.mkdir(parents=True, exist_ok=True)
    path = pending_dir / "reservation-repo--verification--wt.json"
    path.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "owner": {"pid": 999999, "start_id": "test-reservation"},
                "priority": priority,
                "registered_at_ms": 0,
                "reserved_until_ms": reserved_until_ms,
            }
        ),
        encoding="utf-8",
    )
    return path


class HeavyReservationTests(unittest.TestCase):
    """Issue #4086 AC-1 / AC-2: reservations are honored only while unexpired."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.coordinator_root = Path(self._tmp.name) / "coordinator"
        self.coordinator_root.mkdir()
        self._env = mock.patch.dict(
            os.environ, {"GWT_INDEX_COORDINATOR_ROOT": str(self.coordinator_root)}
        )
        self._env.start()

    def tearDown(self):
        self._env.stop()
        self._tmp.cleanup()

    def test_live_reservation_preempts_background(self):
        _write_reservation(
            self.coordinator_root, "manual-rebuild", int(time.time() * 1000) + 600_000
        )
        self.assertTrue(runner._pending_higher_priority("background"))

    def test_expired_reservation_is_ignored(self):
        _write_reservation(self.coordinator_root, "manual-rebuild", int(time.time() * 1000) - 1)
        self.assertFalse(runner._pending_higher_priority("background"))


ISSUE_REPO_HASH = "4086408640864086"
ISSUE_TOTAL = 40


class IssueIndexCooperativeYieldTests(unittest.TestCase):
    """Issue #4086 AC-2 / AC-4: the issues build checkpoints like the files
    build — it yields at the batch boundary to a pending verification
    claimant, resumes from staging, and publishes its batch progress next to
    the heavy ticket so a refused claimant can estimate the wait."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        base = Path(self._tmp.name)
        self.home = base / "home"
        self.home.mkdir()
        self.coordinator_root = base / "coordinator"
        self.coordinator_root.mkdir()
        self.db_root = self.home / ".gwt" / "index"
        cache_root = self.home / ".gwt" / "cache" / "issues" / ISSUE_REPO_HASH
        for number in range(1, ISSUE_TOTAL + 1):
            issue = cache_root / str(number)
            issue.mkdir(parents=True, exist_ok=True)
            (issue / "meta.json").write_text(
                json.dumps(
                    {
                        "number": number,
                        "title": f"Issue {number}",
                        "labels": ["bug"],
                        "state": "open",
                        "updated_at": "2026-09-07T00:00:00Z",
                        "comment_ids": [],
                    }
                ),
                encoding="utf-8",
            )
            (issue / "body.md").write_text(f"body of issue {number}\n", encoding="utf-8")
        self._env = mock.patch.dict(
            os.environ,
            {
                "HOME": str(self.home),
                "USERPROFILE": str(self.home),
                "GWT_INDEX_FAKE_EMBEDDING": "1",
                "GWT_INDEX_COORDINATOR_ROOT": str(self.coordinator_root),
            },
        )
        self._env.start()

    def tearDown(self):
        self._env.stop()
        self._tmp.cleanup()

    def _run(self) -> dict:
        return runner.action_index_issues_v2(
            repo_hash=ISSUE_REPO_HASH,
            project_root=str(self.home),
            db_root=self.db_root,
            respect_ttl=False,
            qos="background",
        )

    def _progress(self) -> dict:
        return json.loads(
            (self.coordinator_root / "heavy.progress.json").read_text(encoding="utf-8")
        )

    def test_issue_build_yields_to_a_verification_reservation_and_resumes(self):
        # SPEC chunks share the same continuation and must also survive a
        # background yield without embedding the staged chunk a second time.
        cache = self.home / ".gwt/cache/issues" / ISSUE_REPO_HASH
        for path in cache.glob("*/meta.json"):
            body = path.parent / "body.md"
            body.write_text("<!-- gwt-spec id=test version=1 -->\n" + body.read_text(encoding="utf-8"), encoding="utf-8")
        pending = _write_reservation(
            self.coordinator_root, "manual-rebuild", int(time.time() * 1000) + 600_000
        )
        yielded = self._run()
        self.assertTrue(yielded.get("ok"), yielded)
        self.assertTrue(yielded.get("yielded"), yielded)
        self.assertTrue(yielded.get("resumable"), yielded)
        self.assertEqual(yielded.get("newly_embedded"), CHECKPOINT_BATCH, yielded)

        progress = self._progress()
        self.assertEqual(progress["target"], f"{ISSUE_REPO_HASH}--issues")
        self.assertEqual(progress["done"], CHECKPOINT_BATCH)
        self.assertEqual(progress["total"], ISSUE_TOTAL)
        self.assertEqual(progress["batch_size"], CHECKPOINT_BATCH)
        self.assertGreaterEqual(progress["batch_ms"], 0)

        pending.unlink()
        resumed = self._run()
        self.assertTrue(resumed.get("ok"), resumed)
        self.assertFalse(resumed.get("yielded"), resumed)
        self.assertEqual(resumed.get("indexed"), ISSUE_TOTAL, resumed)
        self.assertEqual(
            resumed.get("newly_embedded"),
            ISSUE_TOTAL - CHECKPOINT_BATCH,
            f"resume must not re-embed already-staged issues: {resumed}",
        )
        self.assertEqual(self._progress()["done"], ISSUE_TOTAL)

    def test_issue_build_completes_without_pending_claimants(self):
        payload = self._run()
        self.assertTrue(payload.get("ok"), payload)
        self.assertFalse(payload.get("yielded"), payload)
        self.assertEqual(payload.get("indexed"), ISSUE_TOTAL, payload)

    def test_issue_build_budget_yields_and_resumes_without_reembedding(self):
        with mock.patch.dict(os.environ, {"GWT_INDEX_REFRESH_YIELD_AT_MS": "1"}):
            yielded = self._run()
        self.assertTrue(yielded.get("yielded"), yielded)
        self.assertTrue(yielded.get("budget_exhausted"), yielded)
        self.assertEqual(yielded.get("newly_embedded"), CHECKPOINT_BATCH, yielded)
        resumed = self._run()
        self.assertTrue(resumed.get("ok"), resumed)
        self.assertFalse(resumed.get("yielded"), resumed)
        self.assertEqual(resumed.get("newly_embedded"), ISSUE_TOTAL - CHECKPOINT_BATCH)

    def test_known_budget_interruption_and_health_probe_crash_remain_retryable(self):
        db = self.db_root / ISSUE_REPO_HASH / "issues"
        with mock.patch.dict(os.environ, {"GWT_INDEX_REFRESH_RUN_ID": "run-a"}), \
                mock.patch.object(runner, "_pending_higher_priority", side_effect=KeyboardInterrupt):
            with self.assertRaises(KeyboardInterrupt):
                self._run()
        marker = runner._read_issue_repair(db)
        self.assertEqual(marker.get("refresh_run_id"), "run-a")
        marker["expected_budget_interruption"] = {
            "fingerprint": marker["fingerprint"], "run_id": "run-a",
        }
        runner._write_json_atomic(db / "repair.json", marker)
        with mock.patch.dict(os.environ, {"GWT_INDEX_REFRESH_RUN_ID": "run-b"}), \
                mock.patch.object(runner, "_issue_status_v2", side_effect=KeyboardInterrupt):
            with self.assertRaises(KeyboardInterrupt):
                self._run()
        resumed = self._run()
        self.assertTrue(resumed.get("ok"), resumed)
        self.assertEqual(resumed.get("newly_embedded"), ISSUE_TOTAL - CHECKPOINT_BATCH)
        self.assertFalse((db / "repair.json").exists())

    def test_known_budget_interruption_finishes_without_reembedding_checkpoint(self):
        db = self.db_root / ISSUE_REPO_HASH / "issues"
        with mock.patch.dict(os.environ, {"GWT_INDEX_REFRESH_RUN_ID": "run-a"}), \
                mock.patch.object(runner, "_pending_higher_priority", side_effect=KeyboardInterrupt):
            with self.assertRaises(KeyboardInterrupt):
                self._run()
        marker = runner._read_issue_repair(db)
        marker["expected_budget_interruption"] = {
            "fingerprint": marker["fingerprint"], "run_id": "run-a",
        }
        runner._write_json_atomic(db / "repair.json", marker)
        resumed = self._run()
        self.assertTrue(resumed.get("ok"), resumed)
        self.assertEqual(resumed.get("newly_embedded"), ISSUE_TOTAL - CHECKPOINT_BATCH)
        self.assertFalse((db / "repair.json").exists())

    def test_known_budget_interruption_before_first_batch_can_restart(self):
        db = self.db_root / ISSUE_REPO_HASH / "issues"
        with mock.patch.dict(os.environ, {"GWT_INDEX_REFRESH_RUN_ID": "run-a"}), \
                mock.patch.object(runner, "_open_issue_pool_for_build", side_effect=KeyboardInterrupt):
            with self.assertRaises(KeyboardInterrupt):
                self._run()
        self.assertFalse((runner._staging_dir_for(db) / runner.CONTINUATION_FILENAME).exists())
        marker = runner._read_issue_repair(db)
        marker["expected_budget_interruption"] = {
            "fingerprint": marker["fingerprint"], "run_id": "run-a",
        }
        runner._write_json_atomic(db / "repair.json", marker)
        resumed = self._run()
        self.assertTrue(resumed.get("ok"), resumed)
        self.assertEqual(resumed.get("newly_embedded"), ISSUE_TOTAL)
        self.assertFalse((db / "repair.json").exists())


V2_REPO_HASH = "19391939abcd1939"
V2_WORKTREE_HASH = "aaaabbbbccccdddd"


class FileIndexV2CheckpointTests(unittest.TestCase):
    def test_cached_batches_only_checkpoint_new_embeddings_and_artifact_completion(self):
        records = [{"path": f"src/{index}.rs", "bucket": "code",
                    "document": str(index), "metadata": {}} for index in range(4)]
        plans = [{"path": record["path"], "scope": "files"} for record in records]
        checkpoint = mock.Mock()
        progress = mock.Mock()
        collection = mock.Mock()
        collection.get.return_value = {"ids": [], "documents": [], "metadatas": [],
                                       "embeddings": []}
        # CAS hits must still be resolved and checked, but only newly computed
        # vectors and artifact completion need persisted progress callbacks.
        resolved = [([[1.0]], 0, 1), ([[1.0]], 1, 0),
                    ([[1.0]], 0, 1), ([[1.0]], 0, 1)]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with mock.patch.multiple(
                runner,
                acquire_lock=lambda *args, **kwargs: contextlib.nullcontext(),
                _uses_file_record_pool=lambda descriptor: True,
                _file_artifact_store=lambda *args: root / "pool" / "store",
                _artifact_pair_metadata_is_verified=lambda *args: False,
                _make_file_index_v2_collection=lambda *args: (mock.Mock(), collection),
                _resolve_record_vector_batch=mock.Mock(side_effect=resolved),
                _write_heavy_progress=progress,
                _pending_higher_priority=lambda priority: False,
                _file_members_exist=lambda *args: True,
                _close_chroma_client=mock.Mock(),
                _write_json_atomic=mock.Mock(),
                _staged_artifact_vectors_are_verified=lambda *args: True,
                _fsync_file_index_v2_directory=mock.Mock(),
                _fsync_directory=mock.Mock(),
                _durably_replace_file_index_v2_directory=mock.Mock(),
            ):
                result = runner._materialize_file_artifact_pair(
                    root / "artifact", records, [{}] * len(records), plans,
                    {}, {}, root / "cas", qos="background", heavy_target="test",
                    on_checkpoint=checkpoint,
                )
        self.assertEqual(result, (1, 3, False))
        self.assertEqual(checkpoint.call_args_list, [mock.call(2), mock.call(4)])
        self.assertEqual([call.args[1] for call in progress.call_args_list], [0, 2, 4])


class FileIndexV2CooperativeYieldTests(unittest.TestCase):
    """SPEC #1939 Phase 71 T-IDX-436 / AS-30 / FR-418.

    The v2 canonical-base + worktree-overlay build is the path production
    search actually uses (`--file-index-protocol v2`), so it is the path that
    must checkpoint after each document and hand the heavy lease back when an
    interactive search queues behind it. The repo-scoped Embedding CAS is the
    checkpoint: a yielded run leaves every vector it computed durably cached,
    so the follow-up run resumes without re-embedding them and publishes no
    partial view in between.
    """

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        base = Path(self._tmp.name)
        self.home = base / "home"
        self.home.mkdir()
        self.coordinator_root = base / "coordinator"
        self.coordinator_root.mkdir()
        self.db_root = self.home / ".gwt" / "index"
        self.project_root = base / "project"
        src = self.project_root / "src"
        src.mkdir(parents=True)
        for index in range(TOTAL_DOCS):
            (src / f"module_{index:02}.rs").write_text(
                f"//! module {index}\nfn feature_{index}() {{}}\n",
                encoding="utf-8",
            )

    def tearDown(self):
        self._tmp.cleanup()

    def _run_v2(self, finalization_marker: Path | None = None) -> dict:
        env = os.environ.copy()
        env["HOME"] = str(self.home)
        env["USERPROFILE"] = str(self.home)
        env["GWT_INDEX_FAKE_EMBEDDING"] = "1"
        env["GWT_INDEX_COORDINATOR_ROOT"] = str(self.coordinator_root)
        command = [sys.executable]
        if finalization_marker is not None:
            # Observe interpreter teardown without depending on its wall time.
            command.extend(["-c", (
                "import atexit, pathlib, runpy, sys; "
                f"atexit.register(lambda: pathlib.Path({str(finalization_marker)!r}).write_text('finalized')); "
                "script = sys.argv.pop(1); sys.argv[0] = script; "
                "runpy.run_path(script, run_name='__main__')"
            )])
        proc = subprocess.run(
            command + [
                str(RUNNER_PATH),
                "--action",
                "index-files",
                "--repo-hash",
                V2_REPO_HASH,
                "--worktree-hash",
                V2_WORKTREE_HASH,
                "--project-root",
                str(self.project_root),
                "--mode",
                "full",
                "--scope",
                "files",
                "--qos",
                "background",
                "--db-root",
                str(self.db_root),
                "--file-index-protocol",
                "v2",
            ],
            capture_output=True,
            text=True,
            timeout=300,
            env=env,
        )
        self.assertEqual(
            proc.returncode,
            0,
            f"runner failed: stdout={proc.stdout!r} stderr={proc.stderr!r}",
        )
        lines = [line for line in proc.stdout.splitlines() if line.strip()]
        self.assertTrue(lines, f"runner produced no stdout payload: {proc.stderr!r}")
        return json.loads(lines[-1])

    def _worktree_head(self) -> Path:
        return (
            runner.resolve_file_index_v2_root(V2_REPO_HASH, db_root=self.db_root)
            / "worktrees"
            / V2_WORKTREE_HASH
            / "head.json"
        )

    def test_v2_build_yields_at_the_checkpoint_and_resumes_from_the_cas(self):
        pending = _write_pending_claimant(self.coordinator_root, "interactive-search")

        finalization_marker = self.home / "interpreter-finalized"
        first = self._run_v2(finalization_marker)
        self.assertFalse(
            finalization_marker.exists(),
            "a durable yielded CLI must reap without unused model teardown",
        )
        self.assertTrue(first.get("ok"), first)
        self.assertTrue(
            first.get("yielded"),
            f"the v2 build must yield to a pending interactive search: {first}",
        )
        self.assertTrue(first.get("resumable"), first)
        self.assertEqual(
            first.get("computed_embeddings"),
            CHECKPOINT_BATCH,
            f"the yield must land on the next document checkpoint: {first}",
        )
        self.assertFalse(
            self._worktree_head().exists(),
            "a yielded v2 build must not publish a partial worktree view",
        )
        status = runner._explicit_file_index_v2_status(
            V2_REPO_HASH, V2_WORKTREE_HASH, self.db_root
        )
        for scope in ("files", "files-docs"):
            progress = status[scope]["build_progress"]
            self.assertEqual(progress["done"], CHECKPOINT_BATCH)
            self.assertEqual(progress["total"], TOTAL_DOCS)
            self.assertEqual(progress["phase"], "overlay")
            self.assertTrue(progress["resumable"])
            self.assertNotEqual(status[scope]["reason"], "collection_missing")
            self.assertFalse(
                runner.resolve_db_path(
                    V2_REPO_HASH, V2_WORKTREE_HASH, scope, db_root=self.db_root
                ).exists()
            )

        # A second yielded run makes real forward progress: the first batch is
        # served entirely from the CAS checkpoint, and only the next batch
        # costs model work.
        second = self._run_v2()
        self.assertTrue(second.get("ok"), second)
        self.assertTrue(second.get("yielded"), second)
        self.assertEqual(
            second.get("computed_embeddings"),
            CHECKPOINT_BATCH,
            f"a resumed yield must not re-embed the cached checkpoint: {second}",
        )
        self.assertEqual(
            second.get("embedding_cache_hits"),
            CHECKPOINT_BATCH,
            f"the first batch must be served from the CAS checkpoint: {second}",
        )
        status = runner._explicit_file_index_v2_status(
            V2_REPO_HASH, V2_WORKTREE_HASH, self.db_root
        )
        self.assertEqual(status["files"]["build_progress"]["done"], 2 * CHECKPOINT_BATCH)

        # 3. With the claimant gone the build finishes, embedding only the
        #    documents no earlier run had reached.
        pending.unlink()
        final = self._run_v2(finalization_marker)
        self.assertTrue(
            finalization_marker.exists(),
            "a published build must retain normal interpreter teardown",
        )
        self.assertTrue(final.get("ok"), final)
        self.assertFalse(final.get("yielded"), final)
        self.assertEqual(
            final.get("computed_embeddings"),
            TOTAL_DOCS - 2 * CHECKPOINT_BATCH,
            f"the final run must only embed what no checkpoint had reached: {final}",
        )
        self.assertTrue(
            self._worktree_head().exists(),
            "a completed v2 build must publish the worktree view",
        )
        status = runner._explicit_file_index_v2_status(
            V2_REPO_HASH, V2_WORKTREE_HASH, self.db_root
        )
        self.assertNotIn("build_progress", status["files"])

    def test_v2_build_completes_without_pending_claimants(self):
        payload = self._run_v2()
        self.assertTrue(payload.get("ok"), payload)
        self.assertFalse(payload.get("yielded"), payload)
        self.assertEqual(payload.get("computed_embeddings"), TOTAL_DOCS, payload)
        self.assertTrue(self._worktree_head().exists(), payload)

    def test_v2_build_budget_yields_and_resumes_from_the_cas(self):
        with mock.patch.dict(os.environ, {"GWT_INDEX_REFRESH_YIELD_AT_MS": "1"}):
            # A cold model would not load in time: gwt would kill the refresh,
            # and every later one at the same place. This one ends by itself.
            waiting = self._run_v2()
            self.assertTrue(waiting.get("yielded"), waiting)
            self.assertTrue(waiting.get("budget_exhausted"), waiting)
            self.assertEqual(waiting.get("computed_embeddings"), 0, waiting)
            # The next one loads the model and nothing else.
            loaded = self._run_v2()
            self.assertTrue(loaded.get("yielded"), loaded)
            self.assertTrue(loaded.get("budget_exhausted"), loaded)
            self.assertEqual(loaded.get("requested_embeddings"), 0, loaded)
            # From then on, every refresh gets further.
            yielded = self._run_v2()
        self.assertTrue(yielded.get("yielded"), yielded)
        self.assertTrue(yielded.get("budget_exhausted"), yielded)
        self.assertEqual(yielded.get("computed_embeddings"), CHECKPOINT_BATCH, yielded)
        self.assertFalse(self._worktree_head().exists())
        resumed = self._run_v2()
        self.assertTrue(resumed.get("ok"), resumed)
        self.assertFalse(resumed.get("yielded"), resumed)
        self.assertEqual(resumed.get("computed_embeddings"), TOTAL_DOCS - CHECKPOINT_BATCH)
        self.assertTrue(self._worktree_head().exists())

    def test_v2_build_with_little_time_left_loads_the_model_in_a_refresh_of_its_own(self):
        def refresh(seconds):
            end = str(int((time.time() + seconds) * 1000))
            with mock.patch.dict(os.environ, {"GWT_INDEX_REFRESH_YIELD_AT_MS": end}):
                return self._run_v2()

        waiting = refresh(runner.MODEL_LOAD_ROOM_SECONDS - 5)
        self.assertTrue(waiting.get("budget_exhausted"), waiting)
        self.assertEqual(waiting.get("computed_embeddings"), 0, waiting)
        loaded = refresh(600)
        self.assertTrue(loaded.get("yielded"), loaded)
        self.assertTrue(loaded.get("budget_exhausted"), "a fresh turn follows, not the rest of this one")
        # The same process, so the model is there, and little time is enough.
        built = refresh(runner.MODEL_LOAD_ROOM_SECONDS - 5)
        self.assertEqual(built.get("worker_pid"), waiting.get("worker_pid"))
        self.assertGreater(built.get("computed_embeddings"), 0, built)

    def test_v2_build_yields_between_base_and_overlay_and_resumes(self):
        # Commit one checkpoint as the Base; leave the rest as Overlay input.
        for args in (
            ["init"],
            ["add", *[f"src/module_{index:02}.rs" for index in range(CHECKPOINT_BATCH)]],
            ["-c", "user.name=Test", "-c", "user.email=test@example.com",
             "-c", "commit.gpgsign=false", "commit", "-m", "test: seed base"],
        ):
            subprocess.run(
                ["git", *args], cwd=self.project_root, check=True,
                capture_output=True, env=git_fixture_env(),
            )
        pending = _write_pending_claimant(self.coordinator_root, "interactive-search")

        first = self._run_v2()
        self.assertTrue(first.get("yielded"), first)
        self.assertEqual(first.get("computed_embeddings"), CHECKPOINT_BATCH, first)
        self.assertFalse(self._worktree_head().exists(), first)
        progress = runner._explicit_file_index_v2_status(
            V2_REPO_HASH, V2_WORKTREE_HASH, self.db_root
        )["files"]["build_progress"]
        self.assertEqual(progress["phase"], "base")
        self.assertEqual(progress["done"], CHECKPOINT_BATCH)

        second = self._run_v2()
        self.assertTrue(second.get("yielded"), second)
        self.assertEqual(second.get("computed_embeddings"), CHECKPOINT_BATCH, second)
        self.assertEqual(second.get("embedding_cache_hits"), CHECKPOINT_BATCH, second)
        self.assertFalse(self._worktree_head().exists(), second)

        pending.unlink()
        final = self._run_v2()
        self.assertFalse(final.get("yielded"), final)
        self.assertEqual(final.get("computed_embeddings"), TOTAL_DOCS - 2 * CHECKPOINT_BATCH, final)
        self.assertTrue(self._worktree_head().exists(), final)

    def test_search_arriving_during_encode_preempts_before_the_next_document(self):
        with mock.patch.dict(os.environ, {
            "HOME": str(self.home), "USERPROFILE": str(self.home),
            "GWT_INDEX_FAKE_EMBEDDING": "1",
            "GWT_INDEX_COORDINATOR_ROOT": str(self.coordinator_root),
        }):
            model = runner._get_embedding_model(runner.FILE_INDEX_V2_MODEL_REVISION)
            batches = []

            def load_model(_revision):
                progress = json.loads(
                    (self.coordinator_root / "heavy.progress.json").read_text()
                )
                self.assertEqual(progress["model_state"], "warming")
                runner._MODEL_CACHE = {_revision: model}
                runner._MODEL_LOAD_MS = 16_000
                return mock.Mock(encode=encode)

            def encode(inputs):
                batches.append(len(inputs))
                # Arrival is causally inside the non-interruptible encode,
                # not dependent on a scheduler delay or a prequeued request.
                _write_pending_claimant(self.coordinator_root, "interactive-search")
                return model.encode(inputs)

            with mock.patch.object(runner, "_MODEL_CACHE", None), \
                    mock.patch.object(runner, "_MODEL_LOAD_MS", 0), \
                    mock.patch.object(runner, "_get_embedding_model", side_effect=load_model):
                result = runner.action_index_files_v2(
                    str(self.project_root), V2_REPO_HASH, V2_WORKTREE_HASH,
                    mode="full", db_root=self.db_root, qos="background",
                    file_index_protocol="v2",
                )
                progress = json.loads(
                    (self.coordinator_root / "heavy.progress.json").read_text()
                )
                self.assertEqual(progress["model_state"], "warm")
                self.assertEqual(progress["model_load_ms"], 16_000)
        self.assertTrue(result.get("yielded"), result)
        self.assertEqual(batches, [1], "a pending search must not wait for 16 encodes")
        self.assertEqual(result.get("computed_embeddings"), 1, result)
        self.assertFalse(self._worktree_head().exists())


if __name__ == "__main__":
    unittest.main()
