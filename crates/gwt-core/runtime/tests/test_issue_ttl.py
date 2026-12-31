"""Phase 8: tests for the Issue index TTL handling.

The Issue index records last_full_refresh in meta.json. The status action
returns the remaining TTL. With --respect-ttl, only healthy refreshes within
the TTL window are no-ops. Failed rebuilds stop until repair or source change.
"""

from __future__ import annotations

import contextlib
import datetime
import json
import multiprocessing
import os
import tempfile
import time
import unittest
import uuid
from pathlib import Path
from unittest import mock

import chroma_index_runner as runner


def _hold_issue_build(db: str, fingerprint: str, started):
    with runner.acquire_lock(Path(db) / "build", exclusive=True):
        runner._issue_build_failure(Path(db), fingerprint, "full", "BUILD_INCOMPLETE", 0, 1)
        started.set()
        time.sleep(60)  # Parent kills this owned process after observing readiness.


class IssueTtlTests(unittest.TestCase):
    def _write_cached_issue(self, root: Path, number: int, title: str, body: str, labels):
        issue = root / str(number)
        issue.mkdir(parents=True, exist_ok=True)
        (issue / "meta.json").write_text(
            json.dumps(
                {
                    "number": number,
                    "title": title,
                    "labels": labels,
                    "state": "open",
                    "updated_at": "2026-04-13T00:00:00Z",
                    "comment_ids": [],
                }
            )
        )
        (issue / "body.md").write_text(body)

    def test_index_issues_v2_writes_meta_last_full_refresh(self):
        with tempfile.TemporaryDirectory() as tmp:
            db_root = Path(tmp) / "index_root"
            cache_root = Path(tmp) / ".gwt" / "cache" / "issues" / "abc1234567890def"
            self._write_cached_issue(cache_root, 1, "First issue", "Body of issue 1", ["bug"])
            revision = str(uuid.uuid4())
            (cache_root / "source-revision").write_text(revision, encoding="utf-8")

            with mock.patch.dict(os.environ, {"HOME": tmp}, clear=False):
                legacy_fingerprint = runner._issue_source_fingerprint(
                    runner._load_cached_issue_documents("abc1234567890def"))
                result = runner.action_index_issues_v2(
                    repo_hash="abc1234567890def",
                    project_root=tmp,
                    db_root=db_root,
                    respect_ttl=False,
                )
            self.assertTrue(result["ok"], result)

            meta_path = (
                db_root / "abc1234567890def" / "issues" / "meta.json"
            )
            self.assertTrue(meta_path.exists())
            meta = json.loads(meta_path.read_text())
            self.assertIn("last_full_refresh", meta)
            self.assertEqual(meta.get("ttl_minutes"), 15)
            self.assertRegex(meta.get("source_cache_fingerprint", ""), r"^[0-9a-f]{64}$")
            self.assertEqual(meta.get("source_document_count"), 1)
            self.assertEqual(meta.get("source_cache_revision"), revision)
            self.assertEqual(meta.get("issue_cache_fingerprint"), legacy_fingerprint)

            # A canonical cache revision may advance without changing indexed
            # payloads (for example, a SPEC task section). Acknowledge it with
            # no record writes rather than leave the GUI stale until TTL expiry.
            next_revision = str(uuid.uuid4())
            (cache_root / "source-revision").write_text(next_revision, encoding="utf-8")
            with mock.patch.dict(os.environ, {"HOME": tmp}, clear=False):
                refreshed = runner.action_index_issues_v2(
                    "abc1234567890def", tmp, db_root=db_root, respect_ttl=True, mode="incremental")
            self.assertNotIn("skipped", refreshed)
            self.assertEqual(refreshed["newly_embedded"], 0)
            self.assertEqual(runner._read_issue_meta(meta_path.parent)["source_cache_revision"], next_revision)

    def test_build_does_not_stamp_records_with_a_revision_changed_during_read(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            repo = "abc1234567890def"
            cache = root / ".gwt/cache/issues" / repo
            self._write_cached_issue(cache, 1, "First issue", "Body", ["bug"])
            stamp = cache / "source-revision"
            stamp.write_text(str(uuid.uuid4()), encoding="utf-8")
            load_records = runner._load_issue_records

            def load_then_advance(repo_hash):
                records = load_records(repo_hash)
                stamp.write_text(str(uuid.uuid4()), encoding="utf-8")
                return records

            with mock.patch.object(runner, "_load_issue_records", side_effect=load_then_advance):
                result = runner.action_index_issues_v2(repo, tmp, db_root=root / "index")
            self.assertTrue(result["ok"], result)
            meta = runner._read_issue_meta(root / "index" / repo / "issues")
            self.assertNotIn("source_cache_revision", meta)
            self.assertEqual(meta.get("issue_cache_fingerprint"), runner._issue_source_fingerprint(
                runner._load_cached_issue_documents(repo)))

    def test_status_reports_source_cache_changed_when_cached_issue_state_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            db_root = Path(tmp) / "index_root"
            cache_root = Path(tmp) / ".gwt" / "cache" / "issues" / "abc1234567890def"
            self._write_cached_issue(cache_root, 2867, "Recent Projects", "cache body", ["bug"])

            with mock.patch.dict(os.environ, {"HOME": tmp}, clear=False):
                result = runner.action_index_issues_v2(
                    repo_hash="abc1234567890def",
                    project_root=tmp,
                    db_root=db_root,
                    respect_ttl=False,
                )
            self.assertTrue(result["ok"], result)

            # A closed Issue leaves the source, so the record count differs.
            for field, value, reason in (
                ("labels", ["bug", "ui"], "source_cache_changed"),
                ("state", "closed", "count_mismatch"),
            ):
                with self.subTest(field=field):
                    meta_path = cache_root / "2867" / "meta.json"
                    meta = json.loads(meta_path.read_text())
                    meta[field] = value
                    meta_path.write_text(json.dumps(meta))

                    with mock.patch.dict(os.environ, {"HOME": tmp}, clear=False):
                        status = runner.action_status_v2(
                            repo_hash="abc1234567890def",
                            worktree_hash=None,
                            db_root=db_root,
                        )

                    issues = status["status"]["issues"]
                    self.assertFalse(issues["healthy"], issues)
                    self.assertTrue(issues["repair_required"], issues)
                    self.assertEqual(issues["reason"], reason)
                    self.assertTrue(issues["source_drift"], issues)

    def test_status_reports_count_mismatch_when_issue_cache_outgrows_index(self):
        with tempfile.TemporaryDirectory() as tmp:
            db_root = Path(tmp) / "index_root"
            issues_root = db_root / "abc1234567890def" / "issues"
            issues_root.mkdir(parents=True)
            (issues_root / runner.META_FILENAME).write_text("{}")
            indexed_meta = {
                "record_layout": runner.ISSUE_RECORD_LAYOUT,
                "document_count": 1,
                "source_document_count": 1,
                "source_cache_fingerprint": "indexed",
            }
            current_source = {"document_count": 2, "fingerprint": "current"}

            with (
                mock.patch.object(
                    runner, "_read_issue_meta", return_value=indexed_meta
                ),
                mock.patch.object(
                    runner,
                    "_issue_cache_source_snapshot",
                    return_value=current_source,
                ),
                mock.patch.object(
                    runner, "_scope_document_count", return_value=(True, 1)
                ),
            ):
                issues = runner._issue_status_v2(
                    repo_hash="abc1234567890def",
                    db_root=db_root,
                )

            self.assertFalse(issues["healthy"], issues)
            self.assertTrue(issues["repair_required"], issues)
            self.assertEqual(issues["reason"], "count_mismatch")
            self.assertEqual(issues["document_count"], 1)
            self.assertEqual(issues["source_document_count"], 1)
            self.assertEqual(issues["current_source_document_count"], 2)
            # Issue #4132: the store matches its own manifest and only trails
            # the Issue cache, so search must serve it instead of blocking.
            self.assertTrue(issues["source_drift"], issues)

    def test_status_reports_no_source_drift_when_store_contradicts_its_meta(self):
        with tempfile.TemporaryDirectory() as tmp:
            db_root = Path(tmp) / "index_root"
            issues_root = db_root / "abc1234567890def" / "issues"
            issues_root.mkdir(parents=True)
            (issues_root / runner.META_FILENAME).write_text("{}")
            indexed_meta = {
                "record_layout": runner.ISSUE_RECORD_LAYOUT,
                "document_count": 3,
                "source_document_count": 3,
                "source_cache_fingerprint": "indexed",
            }
            current_source = {"document_count": 3, "fingerprint": "indexed"}

            with (
                mock.patch.object(
                    runner, "_read_issue_meta", return_value=indexed_meta
                ),
                mock.patch.object(
                    runner,
                    "_issue_cache_source_snapshot",
                    return_value=current_source,
                ),
                mock.patch.object(
                    runner, "_scope_document_count", return_value=(True, 1)
                ),
            ):
                issues = runner._issue_status_v2(
                    repo_hash="abc1234567890def",
                    db_root=db_root,
                )

            self.assertFalse(issues["healthy"], issues)
            self.assertTrue(issues["repair_required"], issues)
            self.assertEqual(issues["reason"], "count_mismatch")
            self.assertFalse(issues["source_drift"], issues)

    def _set_cached_state(self, root: Path, number: int, state: str):
        path = root / str(number) / "meta.json"
        path.write_text(json.dumps({**json.loads(path.read_text()), "state": state}))

    def test_a_closed_issue_leaves_the_search_and_the_index(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            repo = "abc1234567890def"
            cache = root / ".gwt/cache/issues" / repo
            args = dict(repo_hash=repo, project_root=tmp, db_root=root / "index")
            db = runner.resolve_db_path(repo, None, "issues", args["db_root"])

            def found():
                result = runner.action_search_v2(
                    action="search-issues", worktree_hash=None, query="Recent Projects",
                    n_results=5, **args)
                self.assertTrue(result["ok"], result)
                return {item["number"] for item in result["issueResults"]}

            self._write_cached_issue(cache, 1, "Recent Projects", "body", ["bug"])
            self._write_cached_issue(cache, 2, "Recent windows", "body", [])
            self.assertEqual(found(), {1, 2})

            # Before any rebuild, the old index still holds the closed Issue.
            self._set_cached_state(cache, 1, "closed")
            served = runner.action_search_multi_v2(
                repo, None, tmp, "Recent Projects", 5, ["issues"], db_root=args["db_root"])
            self.assertEqual(served["scopes"]["issues"]["state"], "stale", served)
            self.assertEqual(
                [item["number"] for item in served["scope_results"]["issues"]["issueResults"]], [2])
            self.assertEqual(set(runner._active_issue_members(db)), {"1", "2"})

            self.assertEqual(found(), {2})
            self.assertEqual(set(runner._active_issue_members(db)), {"2"})
            self.assertTrue((cache / "1/body.md").is_file(), "only the index drops the Issue")

            # The last open Issue closes: an empty index is then complete.
            self._set_cached_state(cache, 2, "closed")
            self.assertEqual(found(), set())
            self.assertEqual(runner._active_issue_members(db), {})
            health = runner._issue_status_v2(repo, args["db_root"])
            self.assertTrue(health["healthy"], health)
            self.assertTrue(runner._read_issue_meta(db)["source_all_closed"])
            self.assertTrue(runner.action_index_issues_v2(**args, respect_ttl=True)["skipped"])

            self._set_cached_state(cache, 1, "open")
            self.assertEqual(found(), {1})
            self.assertNotIn("source_all_closed", runner._read_issue_meta(db))

    def test_closed_spec_issues_keep_their_records(self):
        # Their vectors place the specification files in a search (FR-440).
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            cache = Path(tmp) / ".gwt/cache/issues/repo"
            self._write_cached_issue(cache, 1, "Plain", "body", [])
            self._write_cached_issue(cache, 2, "Spec", "<!-- gwt-spec id=2 version=1 -->\nwhy", [])
            for number in (1, 2):
                self._set_cached_state(cache, number, "closed")
            self.assertEqual([record["id"] for record in runner._load_issue_records("repo")],
                             ["spec-2:chunk-0"])

    def test_status_v2_returns_ttl_remaining_seconds(self):
        with tempfile.TemporaryDirectory() as tmp:
            db_root = Path(tmp) / "index_root"
            issues = db_root / "abc1234567890def" / "issues"
            issues.mkdir(parents=True)
            now = datetime.datetime.now(datetime.timezone.utc)
            five_minutes_ago = now - datetime.timedelta(minutes=5)
            (issues / "meta.json").write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "last_full_refresh": five_minutes_ago.isoformat(),
                        "ttl_minutes": 15,
                    }
                )
            )

            result = runner.action_status_v2(
                repo_hash="abc1234567890def",
                worktree_hash=None,
                db_root=db_root,
            )
            self.assertTrue(result["ok"], result)
            issues_status = result["status"]["issues"]
            self.assertTrue(issues_status["exists"])
            remaining = issues_status["ttl_remaining_seconds"]
            self.assertGreater(remaining, 9 * 60)
            self.assertLess(remaining, 11 * 60)

    def test_index_issues_v2_skips_only_healthy_index_within_ttl(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            self._write_cached_issue(cache, 1, "First", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            self.assertTrue(runner.action_index_issues_v2(**args, respect_ttl=True)["skipped"])
            self._write_cached_issue(cache, 2, "Second", "body", [])
            result = runner.action_index_issues_v2(**args, respect_ttl=True)
            self.assertEqual(result.get("indexed"), 2, result)
            db = root / "index/abc1234567890def/issues"
            client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
            try:
                collection.delete(ids=list(runner._active_issue_members(db).values()))
            finally:
                runner._close_chroma_client(client)
            recovered = runner.action_index_issues_v2(**args, respect_ttl=True)
            self.assertEqual(recovered.get("indexed"), 2, recovered)

    def test_empty_cache_is_failure_and_explicit_repair_recovers(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            result = runner.action_index_issues_v2(**args)
            self.assertFalse(result["ok"], result)
            self.assertEqual(result["error_code"], "EMPTY_CORPUS")
            self.assertFalse((root / "index/abc1234567890def/issues/meta.json").exists())
            self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 1, "First", "body", [])
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])

    def test_legacy_empty_index_cannot_skip_within_ttl(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            db = root / "index/abc1234567890def/issues"
            client, _ = runner._make_chroma_collection_repairing(db, "issues")
            runner._close_chroma_client(client)
            runner._write_issue_meta(db, {
                "document_count": 0, "source_document_count": 0,
                "source_cache_fingerprint": runner._issue_source_fingerprint([]),
                "last_full_refresh": runner._now_utc().isoformat(), "ttl_minutes": 15,
            })
            health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
            self.assertFalse(health["healthy"], health)
            self.assertEqual(health["reason"], "record_layout_changed")
            result = runner.action_index_issues_v2(**args, respect_ttl=True)
            self.assertFalse(result["ok"], result)
            self.assertEqual(result["error_code"], "EMPTY_CORPUS")

    def test_count_failure_stops_repeat_and_explicit_repair_resets(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 1, "First", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            self.assertTrue(runner.action_index_issues_v2(**args, mode="incremental")["ok"])
            with mock.patch.object(runner, "_verified_issue_members", return_value=set()):
                result = runner.action_index_issues_v2(**args, repair=True)
            self.assertFalse(result["ok"], result)
            self.assertEqual(result["error_code"], "COUNT_MISMATCH")
            self.assertEqual(result["repair"]["actual_document_count"], 0)
            with mock.patch.object(runner, "_make_chroma_collection") as create:
                stopped = runner.action_index_issues_v2(**args)
            self.assertEqual(stopped["error_code"], "REPAIR_STOPPED")
            create.assert_not_called()
            health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
            self.assertEqual(health["reason"], "repair_stopped")
            self.assertEqual(health["mode"], "full")
            self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 2, "Second", "body", [])
            health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
            self.assertNotEqual(health["reason"], "repair_stopped")
            self.assertEqual(health["mode"], "incremental")
            self.assertTrue(runner.action_index_issues_v2(**args, repair=True)["ok"])

    def test_published_count_mismatch_stops_next_build_and_status(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            self._write_cached_issue(cache, 1, "First", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            db = root / "index/abc1234567890def/issues"
            publish = runner._publish_generation

            def publish_then_lose_records(*args, **kwargs):
                result = publish(*args, **kwargs)
                client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
                try:
                    collection.delete(ids=[runner._active_issue_members(db)["1"]])
                finally:
                    runner._close_chroma_client(client)
                return result

            with mock.patch.object(runner, "_publish_generation", side_effect=publish_then_lose_records):
                result = runner.action_index_issues_v2(**args)
            self.assertFalse(result["ok"], result)
            self.assertEqual(result["error_code"], "COUNT_MISMATCH")
            health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
            self.assertEqual(health["reason"], "repair_stopped")
            self.assertFalse(health["healthy"])
            with mock.patch.object(runner, "_make_chroma_collection") as create:
                self.assertEqual(runner.action_index_issues_v2(**args)["error_code"], "REPAIR_STOPPED")
            create.assert_not_called()
            self._write_cached_issue(cache, 2, "Second", "body", [])
            health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
            self.assertNotEqual(health["reason"], "repair_stopped")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])

    def test_publication_exceptions_stop_repeat_build(self):
        for failing_operation in ("_publish_generation", "write_manifest"):
            with self.subTest(operation=failing_operation), tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
                root = Path(tmp)
                self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 1, "First", "body", [])
                args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
                with mock.patch.object(runner, failing_operation, side_effect=RuntimeError("publish interrupted")):
                    result = runner.action_index_issues_v2(**args)
                self.assertFalse(result["ok"], result)
                self.assertEqual(result["error_code"], "PUBLISH_FAILED")
                with mock.patch.object(runner, "_make_chroma_collection") as create:
                    self.assertEqual(runner.action_index_issues_v2(**args)["error_code"], "REPAIR_STOPPED")
                create.assert_not_called()

    def test_publication_os_error_preserves_active_generation_and_diagnostic(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            self._write_cached_issue(cache, 1, "First", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", db_root=args["db_root"])
            pointer_before = runner.active_pointer_path(db).read_bytes()
            meta_before = (db / runner.META_FILENAME).read_bytes()
            self._write_cached_issue(cache, 1, "Changed", "body", [])
            replace = os.replace
            error = PermissionError("[WinError 5] staging handle is still open")

            def fail_staging(source, destination):
                if Path(source) == runner._staging_dir_for(db):
                    raise error
                return replace(source, destination)

            with mock.patch.object(runner.os, "replace", side_effect=fail_staging):
                result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertEqual(result["error_code"], "PUBLISH_FAILED", result)
            self.assertIn(str(error), result["error"])
            self.assertIn(str(error), runner._read_issue_repair(db)["error"])
            self.assertEqual(runner.active_pointer_path(db).read_bytes(), pointer_before)
            self.assertEqual((db / runner.META_FILENAME).read_bytes(), meta_before)

    @unittest.skipUnless(os.name == "nt", "Windows native publication contract")
    def test_native_incremental_refresh_publishes_1622_issues_after_ttl(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {
            "HOME": tmp, "GWT_INDEX_COORDINATOR_ROOT": str(Path(tmp) / "coordinator")
        }):
            issues = [{"number": number, "title": f"Issue {number}", "body": "body",
                       "state": "open", "labels": []} for number in range(1, 1623)]
            fake = runner._FakeEmbeddingModel()
            model = mock.Mock()
            # Keep native Chroma/SQLx/HNSW, with the production E5 vector size.
            model.encode.side_effect = lambda texts: [vector * 24 for vector in fake.encode(texts)]
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=Path(tmp) / "index")
            with mock.patch.object(runner, "_load_cached_issue_documents", return_value=issues), mock.patch.object(
                runner, "_get_embedding_model", return_value=model
            ), mock.patch.object(runner, "emit_progress"):
                baseline = runner.action_index_issues_v2(**args)
                self.assertTrue(baseline["ok"], baseline)
                db = runner.resolve_db_path(args["repo_hash"], None, "issues", db_root=args["db_root"])
                pointer_before = runner.active_pointer_path(db).read_bytes()
                meta = runner._read_issue_meta(db)
                meta["last_full_refresh"] = "2000-01-01T00:00:00Z"
                runner._write_issue_meta(db, meta)
                issues[0]["body"] = "updated body"
                issues[-1] = dict(issues[-1], number=1623)
                result = runner.action_index_issues_v2(**args, mode="incremental", respect_ttl=True)
                self.assertTrue(result["ok"], result)
                self.assertEqual(result["mode"], "incremental")
                self.assertEqual(result["indexed"], 1622)
                self.assertEqual(result["newly_embedded"], 2)
                self.assertNotEqual(runner.active_pointer_path(db).read_bytes(), pointer_before)
                self.assertTrue(runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])["healthy"])

    def test_building_serves_previous_generation(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            self._write_cached_issue(cache, 1, "Published", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            self._write_cached_issue(cache, 1, "Pending", "body changed", [])
            create = runner._make_chroma_collection

            def inspect_active_build(*create_args, **kwargs):
                health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
                self.assertEqual(health["reason"], "building", health)
                result = runner.action_search_multi_v2(
                    **args, worktree_hash=None, query="Published", n_results=5, scopes=["issues"])
                self.assertTrue(result["ok"], result)
                self.assertEqual(result["scopes"]["issues"]["state"], "stale", result)
                self.assertEqual(result["issueResults"][0]["title"], "Published")
                direct = runner.action_search_v2(
                    **args, action="search-issues", worktree_hash=None,
                    query="Published", n_results=5, no_auto_build=True)
                self.assertTrue(direct["ok"], direct)
                self.assertEqual(direct["issueResults"][0]["title"], "Published")
                return create(*create_args, **kwargs)

            with mock.patch.object(runner, "_make_chroma_collection", side_effect=inspect_active_build):
                self.assertTrue(runner.action_index_issues_v2(**args)["ok"])

    def test_build_started_after_recovery_probe_is_building(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 1, "Published", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = root / "index/abc1234567890def/issues"
            fingerprint = runner._read_issue_meta(db)["source_cache_fingerprint"]

            def start_after_probe(_db):
                runner._issue_build_failure(db, fingerprint, "full", "BUILD_INCOMPLETE", 0, 1)
                return False

            with mock.patch.object(runner, "_recover_issue_build", side_effect=start_after_probe):
                health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
            self.assertEqual(health["reason"], "building", health)
            self.assertTrue(health["healthy"], health)

    def test_status_recovers_sentinel_after_builder_process_dies(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 1, "Published", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = root / "index/abc1234567890def/issues"
            fingerprint = runner._read_issue_meta(db)["source_cache_fingerprint"]
            ctx = multiprocessing.get_context("spawn")
            started = ctx.Event()
            process = ctx.Process(target=_hold_issue_build, args=(str(db), fingerprint, started))
            process.start()
            try:
                self.assertTrue(started.wait(30), "builder did not acquire its lock")
                self.assertEqual(runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])["reason"], "building")
                process.terminate()
                process.join(30)
                self.assertFalse(process.is_alive())
                health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
                self.assertTrue(health["healthy"], health)
                self.assertFalse((db / "repair.json").exists())
            finally:
                if process.is_alive():
                    process.terminate()
                process.join(30)

    def test_interrupted_build_leaves_marker_and_next_build_recovers(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 1, "First", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            with mock.patch.object(runner, "_make_chroma_collection", side_effect=KeyboardInterrupt):
                with self.assertRaises(KeyboardInterrupt):
                    runner.action_index_issues_v2(**args)
            db = root / "index/abc1234567890def/issues"
            marker = runner._read_issue_repair(db)
            self.assertEqual(marker.get("last_error"), "BUILD_INCOMPLETE")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            self.assertFalse((db / "repair.json").exists())

    def test_incremental_reuses_unchanged_and_removes_deleted(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            for number in (1, 2, 3):
                self._write_cached_issue(cache, number, "First", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertEqual(runner.action_index_issues_v2(**args)["newly_embedded"], 3)
            self._write_cached_issue(cache, 2, "Changed", "new body", [])
            import shutil
            shutil.rmtree(cache / "3")
            self._write_cached_issue(cache, 4, "Added", "body", [])
            result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertEqual(result.get("mode"), "incremental", result)
            self.assertEqual(result["newly_embedded"], 2)
            db = root / "index/abc1234567890def/issues"
            records = self._visible_issue_records(db)
            self.assertEqual(set(records), {"1", "2", "4"})
            self.assertEqual(records["2"], "Changed\nnew body")

    def _store_records(self, store: Path, members=None) -> dict:
        client, collection = runner._open_chroma_collection(store, "issues")
        try:
            got = collection.get(**({"ids": list(members.values())} if members is not None else {}))
            logical = {value: key for key, value in members.items()} if members is not None else {}
            return {logical.get(key, key): doc for key, doc in zip(got["ids"], got["documents"])}
        finally:
            runner._close_chroma_client(client)

    def _visible_issue_records(self, db: Path) -> dict:
        """The exact logical record set readers see, including legacy layers."""
        members = runner._active_issue_members(db)
        if members is not None:
            return self._store_records(runner._issue_record_pool(db), members)
        records = self._store_records(runner.resolve_active_store(db))
        delta = runner._issue_delta_state(db)
        if delta is not None:
            for record_id in delta["shadowed"]:
                records.pop(record_id, None)
            records.update(self._store_records(delta["store"]))
        return records

    def test_incremental_refresh_reuses_records_across_successive_issue_changes(self):
        """Issue #6979 AC-1: an Issue refresh never re-copies unchanged records."""
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            for number in range(1, 41):
                self._write_cached_issue(cache, number, f"Issue {number}", f"body {number}", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertEqual(runner.action_index_issues_v2(**args)["newly_embedded"], 40)
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", db_root=args["db_root"])
            base_store = runner.resolve_active_store(db)
            # Byte snapshots would be meaningless: Chroma replays its unsynced
            # log tail into the HNSW files on every reader open.
            base_members = runner._active_issue_members(db)
            base_before = self._visible_issue_records(db)

            self._write_cached_issue(cache, 2, "Changed", "new body", [])
            import shutil
            shutil.rmtree(cache / "3")
            self._write_cached_issue(cache, 41, "Added", "added body", [])
            copied = []
            copy = runner._copy_unchanged_records
            validations = []
            verify_members = runner._verified_issue_members

            def record_copy(*copy_args, **copy_kwargs):
                count = copy(*copy_args, **copy_kwargs)
                copied.append(count)
                return count

            def record_validation(collection, members):
                validations.append(len(members))
                return verify_members(collection, members)

            with (mock.patch.object(runner, "_copy_unchanged_records", side_effect=record_copy),
                  mock.patch.object(runner, "_verified_issue_members", side_effect=record_validation)):
                result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(result["ok"], result)
            self.assertEqual(result["mode"], "incremental", result)
            self.assertEqual(result["indexed"], 40, result)
            self.assertEqual(result["newly_embedded"], 2, result)
            self.assertEqual(sum(copied), 0, "no unchanged record may be copied into the delta")
            self.assertEqual(validations.count(40), 1, "only pre-health scans every payload")
            self.assertLessEqual(sum(validations), 40 + 2 * 2, validations)

            # The preceding snapshot retains exact membership, while the pool
            # contains both versions. Physical count is not logical count.
            self.assertNotEqual(runner.resolve_active_store(db), base_store)
            self.assertEqual(self._store_records(runner._issue_record_pool(db), base_members), base_before)
            self.assertEqual(len(self._store_records(runner._issue_record_pool(db))), 42)
            previous_store = runner.resolve_active_store(db)
            previous_members = runner._active_issue_members(db)

            records = self._visible_issue_records(db)
            self.assertEqual(len(records), 40)
            self.assertNotIn("3", records)
            self.assertEqual(records["2"], "Changed\nnew body")
            health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
            self.assertTrue(health["healthy"], health)
            self.assertEqual(health["document_count"], 40)
            search = runner.action_search_multi_v2(
                args["repo_hash"], None, tmp, "Changed new body", 40, ["issues"], db_root=args["db_root"])
            titles = {item["number"]: item["title"] for item in search["issueResults"]}
            self.assertEqual(len(titles), len(search["issueResults"]), search)
            self.assertEqual(len(titles), 40, search)
            self.assertNotIn(3, titles, search)
            # Only the selected version is served.
            self.assertEqual(titles[2], "Changed", search)

            # A later refresh reuses all previous members and inserts only B.
            self._write_cached_issue(cache, 5, "Changed again", "fifth body", [])
            copied.clear()
            validations.clear()
            from chromadb.api.models.Collection import Collection
            upsert = Collection.upsert
            inserted = []

            def record_upsert(collection, *upsert_args, **kwargs):
                inserted.extend(kwargs["ids"])
                return upsert(collection, *upsert_args, **kwargs)

            with (mock.patch.object(runner, "_copy_unchanged_records", side_effect=record_copy),
                  mock.patch.object(Collection, "upsert", autospec=True, side_effect=record_upsert),
                  mock.patch.object(runner, "_verified_issue_members", side_effect=record_validation)):
                result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(result["ok"], result)
            self.assertEqual(sum(copied), 0, "earlier delta members must not be copied again")
            self.assertEqual(result["newly_embedded"], 1, result)
            self.assertEqual(validations.count(40), 1, validations)
            self.assertLessEqual(sum(validations), 40 + 2, validations)
            members = runner._active_issue_members(db)
            self.assertEqual(inserted, [members["5"]])
            self.assertTrue(previous_store.is_dir())
            self.assertEqual(runner._read_issue_membership(previous_store), previous_members)
            self.assertEqual(len(self._visible_issue_records(db)), 40)
            self.assertTrue(runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])["healthy"])
            inserted.clear()
            validations.clear()
            with (mock.patch.object(Collection, "upsert", autospec=True, side_effect=record_upsert),
                  mock.patch.object(runner, "_verified_issue_members", side_effect=record_validation)):
                unchanged = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(unchanged["ok"], unchanged)
            self.assertEqual(inserted, [])
            self.assertEqual(unchanged["newly_embedded"], 0)
            self.assertEqual(sum(validations), 40, validations)

    @contextlib.contextmanager
    def _issue_index(self):
        """A cache directory, build arguments and the passages the model embeds."""
        embedded = []
        encode = runner._FakeEmbeddingModel.encode

        def record_encode(model, texts, **kwargs):
            embedded.extend(text for text in texts if text.startswith("passage: "))
            return encode(model, texts, **kwargs)

        with (tempfile.TemporaryDirectory() as tmp,
              mock.patch.dict(os.environ, {"HOME": tmp}),
              mock.patch.object(runner._FakeEmbeddingModel, "encode", autospec=True,
                                side_effect=record_encode)):
            root = Path(tmp)
            repo = "abc1234567890def"
            yield (root / ".gwt/cache/issues" / repo,
                   dict(repo_hash=repo, project_root=tmp, db_root=root / "index"), embedded)

    def _issue_records(self, args) -> dict:
        """Logical ID -> (document, metadata, unit vector) that readers see."""
        db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
        members = runner._active_issue_members(db)
        logical = {value: key for key, value in members.items()}
        client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
        try:
            got = collection.get(ids=list(logical), include=["documents", "metadatas", "embeddings"])
            return {logical[record_id]: (document, metadata, [
                float(value) / sum(float(part) ** 2 for part in vector) ** 0.5 for value in vector])
                for record_id, document, metadata, vector in zip(
                    got["ids"], got["documents"], got["metadatas"], got["embeddings"])}
        finally:
            runner._close_chroma_client(client)

    def _assert_same_vector(self, left, right):
        self.assertEqual(len(left), len(right))
        for one, other in zip(left, right):
            self.assertAlmostEqual(one, other, places=5)

    def test_label_change_copies_the_vector_of_the_same_text(self):
        for qos in ("interactive", "background"):
            with self.subTest(qos=qos), self._issue_index() as (cache, args, embedded):
                self._write_cached_issue(cache, 1, "Labelled", "same body", ["bug"])
                self._write_cached_issue(cache, 2, "Other", "other body", [])
                self.assertEqual(runner.action_index_issues_v2(**args, qos=qos)["newly_embedded"], 2)
                before = self._issue_records(args)["1"]
                # Labels change twice: a copied vector stays reusable.
                for labels in (["bug", "done"], ["done"]):
                    embedded.clear()
                    self._write_cached_issue(cache, 1, "Labelled", "same body", labels)
                    result = runner.action_index_issues_v2(**args, mode="incremental", qos=qos)
                    self.assertTrue(result["ok"], result)
                    self.assertEqual(embedded, [], "the text is the same, so the model must not run")
                    self.assertEqual((result["newly_embedded"], result["vectors_copied"]), (0, 1), result)
                    document, metadata, vector = self._issue_records(args)["1"]
                    self.assertEqual(document, before[0])
                    self.assertEqual(metadata["labels"], ",".join(labels))
                    self._assert_same_vector(vector, before[2])
                health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
                self.assertTrue(health["healthy"], health)

    def test_label_that_goes_back_and_changes_again_stays_copyable(self):
        with self._issue_index() as (cache, args, embedded):
            for labels in (["bug"], ["done"], ["bug"], ["later"]):
                self._write_cached_issue(cache, 1, "Title", "body", labels)
                result = runner.action_index_issues_v2(**args, mode="incremental")
                self.assertTrue(result["ok"], result)
            self.assertEqual(embedded, ["passage: Title\nbody"], "only the first build embeds the text")
            self.assertEqual(self._issue_records(args)["1"][1]["labels"], "later")

    def test_build_completes_when_the_vector_list_cannot_be_written(self):
        write = runner._write_json_atomic

        def refuse_list(path, payload):
            if path.name == runner.ISSUE_VECTORS_FILENAME:
                raise PermissionError("in use")
            write(path, payload)

        with self._issue_index() as (cache, args, embedded):
            self._write_cached_issue(cache, 1, "Title", "body", ["bug"])
            with mock.patch.object(runner, "_write_json_atomic", side_effect=refuse_list):
                result = runner.action_index_issues_v2(**args)
            self.assertTrue(result["ok"], result)
            embedded.clear()
            self._write_cached_issue(cache, 1, "Title", "body", ["done"])
            result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(result["ok"], result)
            self.assertEqual(embedded, ["passage: Title\nbody"])

    def test_closing_a_spec_copies_every_chunk_vector(self):
        with self._issue_index() as (cache, args, embedded):
            self._write_cached_issue(cache, 2, "Spec", "<!-- gwt-spec id=2 version=1 -->\nwrapper", [])
            sections = cache / "2/sections"
            sections.mkdir()
            (sections / "spec.md").write_text("## Alpha\nalpha text\n## Omega\nomega text", encoding="utf-8")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            before = self._issue_records(args)
            self.assertGreater(len(before), 1)
            embedded.clear()
            self._set_cached_state(cache, 2, "closed")
            result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(result["ok"], result)
            self.assertEqual(embedded, [])
            self.assertEqual(result["vectors_copied"], len(before), result)
            after = self._issue_records(args)
            self.assertEqual(set(after), set(before))
            for record_id, (document, metadata, vector) in after.items():
                self.assertEqual(document, before[record_id][0])
                self.assertNotEqual(metadata, before[record_id][1])
                self._assert_same_vector(vector, before[record_id][2])
            # A new first section only shifts the others: they keep their text.
            (sections / "spec.md").write_text(
                "## New\nnew text\n## Alpha\nalpha text\n## Omega\nomega text", encoding="utf-8")
            result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(result["ok"], result)
            self.assertTrue(embedded and all("new text" in text for text in embedded), embedded)
            self.assertEqual(result["newly_embedded"] + result["vectors_copied"],
                             len(self._issue_records(args)), result)

    def test_source_change_that_touches_no_record_writes_no_generation(self):
        """#6979: a comment, a closed Issue, text beyond the indexed part and an unindexed
        SPEC section move the source revision, but nothing readers search."""
        def comment(cache):
            meta = cache / "1/meta.json"
            meta.write_text(json.dumps({**json.loads(meta.read_text()), "comment_ids": [7],
                                        "updated_at": "2026-12-31T00:00:00Z"}))

        def relabel_a_closed_issue(cache):
            meta = cache / "3/meta.json"
            meta.write_text(json.dumps({**json.loads(meta.read_text()), "labels": ["late"]}))

        def edit_beyond_the_indexed_text(cache):
            body = cache / "1/body.md"
            body.write_text(body.read_text() + " more")

        def edit_the_plan(cache):
            (cache / "2/sections/plan.md").write_text("another plan")

        for change in (comment, relabel_a_closed_issue, edit_beyond_the_indexed_text, edit_the_plan):
            with self.subTest(change=change.__name__), self._issue_index() as (cache, args, embedded):
                self._write_cached_issue(cache, 1, "Open", "x" * 2500, [])
                self._write_cached_issue(cache, 2, "Spec", "<!-- gwt-spec id=x version=1 -->", [])
                (cache / "2/sections").mkdir()
                (cache / "2/sections/spec.md").write_text("## Alpha\nrequirements")
                self._write_cached_issue(cache, 3, "Closed", "body", [])
                meta = cache / "3/meta.json"
                meta.write_text(json.dumps({**json.loads(meta.read_text()), "state": "closed"}))
                (cache / "source-revision").write_text(str(uuid.uuid4()))
                self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
                db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
                pointer = runner.active_pointer_path(db).read_bytes()
                records = self._issue_records(args)
                embedded.clear()

                change(cache)
                revision = str(uuid.uuid4())
                (cache / "source-revision").write_text(revision)
                with mock.patch.object(runner, "_publish_generation") as publish:
                    result = runner.action_index_issues_v2(**args, mode="incremental", qos="background")
                self.assertTrue(result["ok"], result)
                self.assertTrue(result["unchanged"], result)
                publish.assert_not_called()
                self.assertEqual(embedded, [])
                self.assertEqual(runner.active_pointer_path(db).read_bytes(), pointer)
                self.assertEqual(self._issue_records(args), records)
                self.assertEqual(runner._read_issue_meta(db)["source_cache_revision"], revision)
                self.assertFalse((db / "repair.json").exists())
                self.assertTrue(runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])["healthy"])

    @contextlib.contextmanager
    def _pool_loads(self, db: Path):
        """Loads of the record pool, and its clients still open.

        Chroma loads a store with its first client and drops it with the last,
        so clients that overlap share one load."""
        import chromadb
        pool = runner._chroma_store_path(runner._issue_record_pool(db))
        live, loads = [], []
        open_client, close_client = chromadb.PersistentClient, runner._close_chroma_client

        def record_open(path, *open_args, **options):
            client = open_client(path, *open_args, **options)
            if path == pool:
                if not live:
                    loads.append(path)
                live.append(client)
            return client

        def record_close(client):
            live[:] = [other for other in live if other is not client]
            close_client(client)

        with (mock.patch.object(chromadb, "PersistentClient", side_effect=record_open),
              mock.patch.object(runner, "_close_chroma_client", side_effect=record_close)):
            yield loads, live

    def test_one_search_loads_and_verifies_the_record_pool_once(self):
        """Issue #8112: a search over Issues and SPECs holds the host-wide lease,
        and read every record four times from a store it loaded four times."""
        with self._issue_index() as (cache, args, _):
            for number in range(1, 13):
                self._write_cached_issue(cache, number, f"Issue {number}", f"body {number}", [])
            self._write_cached_issue(cache, 20, "Spec", "<!-- gwt-spec id=x version=1 -->", [])
            (cache / "20/sections").mkdir()
            (cache / "20/sections/spec.md").write_text("## Alpha\nrequirements\n## Omega\nmore")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            members = len(runner._active_issue_members(db))

            def search(scopes, query="body 7"):
                return runner.action_search_multi_v2(
                    args["repo_hash"], None, args["project_root"], query, 5, scopes, db_root=args["db_root"])

            verify = runner._verified_issue_members
            with (self._pool_loads(db) as (loads, live),
                  mock.patch.object(runner, "_verified_issue_members", side_effect=verify) as verified):
                both = search(["issues", "specs"])
            self.assertTrue(both["ok"], both)
            self.assertEqual(len(loads), 1)
            self.assertEqual(live, [])
            self.assertEqual([len(call.args[1]) for call in verified.call_args_list], [members])
            self.assertEqual(both["issueResults"], search(["issues"])["issueResults"])
            self.assertEqual(both["specResults"], search(["specs"])["specResults"])

            # Nothing is kept for the next search: it sees a later publication,
            # and a record damaged in between.
            self._write_cached_issue(cache, 7, "Renamed", "body 7", [])
            self.assertTrue(runner.action_index_issues_v2(**args, mode="incremental")["ok"])
            self.assertIn("Renamed", [item["title"] for item in search(["issues", "specs"], "Renamed")["issueResults"]])
            client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
            try:
                collection.delete(ids=[runner._active_issue_members(db)["7"]])
            finally:
                runner._close_chroma_client(client)
            self.assertEqual(search(["issues", "specs"])["scopes"]["issues"]["state"], "corrupt")

    def test_publication_waits_for_a_search_that_reuses_its_check(self):
        with self._issue_index() as (cache, args, _):
            self._write_cached_issue(cache, 1, "First", "body", [])
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])

            def publication_would_wait():
                try:
                    with runner.acquire_lock(db, exclusive=True, blocking=False):
                        return False
                except OSError:
                    return True

            waits = {}
            for step in ("_classify_scope_for_search", "_search_scope_collection"):
                def observed(*a, _step=step, _run=getattr(runner, step), **k):
                    waits.setdefault(_step, []).append(publication_would_wait())
                    return _run(*a, **k)
                self.enterContext(mock.patch.object(runner, step, side_effect=observed))
            embed = runner.E5EmbeddingFunction.embed_query

            def observed_embed(function, *a, **k):
                waits.setdefault("model", []).append(publication_would_wait())
                return embed(function, *a, **k)
            self.enterContext(mock.patch.object(
                runner.E5EmbeddingFunction, "embed_query", autospec=True, side_effect=observed_embed))
            result = runner.action_search_multi_v2(
                args["repo_hash"], None, args["project_root"], "First", 5, ["issues", "specs"], db_root=args["db_root"])
            self.assertTrue(result["ok"], result)
            self.assertEqual(waits, {"model": [False], "_classify_scope_for_search": [True, True],
                                     "_search_scope_collection": [True, True]})
            self.assertFalse(publication_would_wait())

    def test_search_without_its_lock_or_with_a_late_loss_reports_only_that_scope(self):
        with self._issue_index() as (cache, args, _):
            for number in range(1, 4):
                self._write_cached_issue(cache, number, f"Issue {number}", "body", [])
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])

            def search():
                return runner.action_search_multi_v2(
                    args["repo_hash"], None, args["project_root"], "Issue", 10, ["issues"], db_root=args["db_root"])

            for error in (PermissionError("no lock"), RuntimeError("not an OSError")):
                with mock.patch.object(runner, "_issue_generation_held", side_effect=error):
                    self.assertEqual(len(search()["issueResults"]), 3)

            # What the first step proved serves only the same members of the same index.
            members = runner._active_issue_members(db)
            fewer = dict(list(members.items())[:1])
            with runner._issue_generation_held(db), \
                    mock.patch.object(runner, "_verified_issue_members", side_effect=lambda _, asked: dict(asked)) as verify:
                for path, asked in ((db, members), (db, members), (db, fewer), (db.parent / "other", fewer)):
                    self.assertEqual(runner._verified_active_issue_members(path, None, asked), asked)
                self.assertEqual(verify.call_count, 3)
                with mock.patch.object(runner, "acquire_lock") as lock:
                    runner._scope_read_lock(db)
                    lock.assert_not_called()
                    runner._scope_read_lock(db.parent / "other")
                    lock.assert_called_once()

            # An index that waits for an explicit repair says so without a model.
            repair = db / "repair.json"
            repair.write_text(json.dumps({"schema_version": 1, "failures": 1}))
            self.assertFalse(runner._issue_generation_can_be_held(db))
            repair.write_text(json.dumps({"schema_version": 1, "failures": 1, "last_error": "BUILD_INCOMPLETE"}))
            self.assertTrue(runner._issue_generation_can_be_held(db), "a build is running")
            repair.unlink()
            self.assertTrue(runner._issue_generation_can_be_held(db))

            with mock.patch.object(runner.E5EmbeddingFunction, "embed_query", side_effect=RuntimeError("no model")) as embed:
                self.assertEqual(search()["error_code"], "SEARCH_FAILED")
                self.assertEqual(embed.call_count, 1)
                (db / "cancel-requested").touch()
                embed.reset_mock()
                cancelled = search()
                self.assertTrue(cancelled["ok"], cancelled)
                self.assertEqual(cancelled["scopes"]["issues"], {"state": "corrupt", "reason": "cancelled"})
                embed.assert_not_called()
                (db / "cancel-requested").unlink()

            query = runner._search_scope_collection

            def lose_a_record(*a, **k):
                client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
                try:
                    collection.delete(ids=[runner._active_issue_members(db)["1"]])
                finally:
                    runner._close_chroma_client(client)
                return query(*a, **k)

            with mock.patch.object(runner, "_search_scope_collection", side_effect=lose_a_record):
                result = search()
            self.assertTrue(result["ok"], result)
            self.assertEqual(result["scopes"]["issues"]["state"], "corrupt")
            with mock.patch.object(runner.E5EmbeddingFunction, "embed_query", side_effect=RuntimeError("no model")):
                broken = search()
            self.assertTrue(broken["ok"], broken)
            self.assertEqual(broken["scopes"]["issues"]["state"], "corrupt")
            import shutil
            shutil.rmtree(db)
            self.assertEqual(search()["scopes"]["issues"]["state"], "missing")
            self.assertFalse(db.exists(), "a search creates no folder")

    def test_one_build_loads_the_record_pool_once(self):
        with self._issue_index() as (cache, args, _):
            for number in range(1, 4):
                self._write_cached_issue(cache, number, f"Issue {number}", "body", [])
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            for title, unchanged in (("Changed", None), ("Changed", True)):
                self._write_cached_issue(cache, 1, title, "body", [])
                with self._pool_loads(db) as (loads, live):
                    result = runner.action_index_issues_v2(**args, mode="incremental")
                self.assertTrue(result["ok"], result)
                self.assertEqual(result.get("unchanged"), unchanged)
                self.assertEqual(len(loads), 1)
                self.assertEqual(live, [])

    def test_source_with_every_issue_closed_writes_no_further_generation(self):
        with self._issue_index() as (cache, args, _):
            self._write_cached_issue(cache, 1, "Closed", "body", [])
            meta = cache / "1/meta.json"
            meta.write_text(json.dumps({**json.loads(meta.read_text()), "state": "closed"}))
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            meta.write_text(json.dumps({**json.loads(meta.read_text()), "labels": ["late"]}))
            self.assertTrue(runner.action_index_issues_v2(**args)["unchanged"])

    def test_source_that_returns_after_an_interrupted_publication_is_built_again(self):
        """The pointer already names the new records while meta and manifest
        still describe the old ones, so health alone sees nothing wrong."""
        for interrupted in ("_write_issue_meta", "write_manifest"):
            with self.subTest(interrupted=interrupted), self._issue_index() as (cache, args, _):
                self._write_cached_issue(cache, 1, "First", "body", [])
                self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
                self._write_cached_issue(cache, 1, "Changed", "body", [])
                with (mock.patch.object(runner, interrupted, side_effect=KeyboardInterrupt),
                      self.assertRaises(KeyboardInterrupt)):
                    runner.action_index_issues_v2(**args)
                if interrupted == "_write_issue_meta":
                    self._write_cached_issue(cache, 1, "First", "body", [])
                    wanted = "First\nbody"
                else:
                    wanted = "Changed\nbody"
                result = runner.action_index_issues_v2(**args)
                self.assertTrue(result["ok"], result)
                self.assertNotIn("unchanged", result)
                self.assertEqual(self._issue_records(args)["1"][0], wanted)
                db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
                self.assertEqual({entry["path"]: entry["content_hash"] for entry in runner.read_manifest(db, "issues")},
                                 runner._active_issue_members(db))
                self.assertTrue(runner.action_index_issues_v2(**args)["unchanged"])

    def test_scattered_changes_leave_no_growing_pile_of_old_records(self):
        with self._issue_index() as (cache, args, _):
            for number in range(1, 101):
                self._write_cached_issue(cache, number, f"Issue {number}", "body", [])
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            for step in range(6):
                for number in range(1, 101, 25):
                    self._write_cached_issue(cache, number + step, f"Issue {number + step}", "body", [f"step-{step}"])
                self.assertTrue(runner.action_index_issues_v2(**args, mode="incremental")["ok"])
                self.assertTrue(runner.action_index_issues_v2(**args, mode="incremental")["unchanged"])
                # The previous generation is kept, and with it its four records.
                self.assertLessEqual(len(self._store_records(runner._issue_record_pool(db))), 104)

    def test_acknowledgement_that_cannot_be_written_is_tried_again(self):
        with self._issue_index() as (cache, args, _):
            self._write_cached_issue(cache, 1, "First", "body", [])
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            write = Path.write_text

            def fail_meta(path, text, *write_args, **options):
                if "meta.json" in path.name:
                    write(path, text[:10], *write_args, **options)
                    raise OSError(28, "No space left on device")
                return write(path, text, *write_args, **options)

            with mock.patch.object(Path, "write_text", autospec=True, side_effect=fail_meta):
                result = runner.action_index_issues_v2(**args)
            self.assertEqual(result["error_code"], "PUBLISH_FAILED", result)
            self.assertTrue(runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])["healthy"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            self.assertEqual(list(db.glob("*.tmp")) + list(db.glob(".*.tmp")), [])
            self.assertTrue(runner.action_index_issues_v2(**args)["unchanged"])

    def test_unchanged_source_still_repairs(self):
        for damaged, repair in ((True, False), (True, True), (False, True)):
            with self.subTest(damaged=damaged, repair=repair), self._issue_index() as (cache, args, embedded):
                self._write_cached_issue(cache, 1, "First", "body", [])
                self._write_cached_issue(cache, 2, "Second", "body", [])
                self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
                db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
                record_id = runner._active_issue_members(db)["1"]
                client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
                try:
                    if damaged:
                        collection.update(ids=[record_id], documents=["damaged"], embeddings=[[1.0] * 32])
                finally:
                    runner._close_chroma_client(client)
                result = runner.action_index_issues_v2(**args, mode="incremental", repair=repair)
                self.assertTrue(result["ok"], result)
                self.assertNotIn("unchanged", result)
                self.assertEqual(self._issue_records(args)["1"][0], "First\nbody")

    def test_changed_text_is_always_embedded_again(self):
        changes = {
            "title": ("New title", "body", ["bug"]),
            "body": ("Title", "body.", ["bug"]),
            "body and label": ("Title", "new body", ["done"]),
        }
        for name, (title, body, labels) in changes.items():
            with self.subTest(name), self._issue_index() as (cache, args, embedded):
                self._write_cached_issue(cache, 1, "Title", "body", ["bug"])
                self._write_cached_issue(cache, 2, "Other", "other body", [])
                self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
                embedded.clear()
                self._write_cached_issue(cache, 1, title, body, labels)
                result = runner.action_index_issues_v2(**args, mode="incremental")
                self.assertTrue(result["ok"], result)
                self.assertEqual(embedded, [f"passage: {title}\n{body}"])
                self.assertEqual((result["newly_embedded"], result["vectors_copied"]), (1, 0), result)
                document, _, vector = self._issue_records(args)["1"]
                self.assertEqual(document, f"{title}\n{body}")
                expected = runner._FakeEmbeddingModel().encode([f"passage: {document}"])[0]
                norm = sum(value ** 2 for value in expected) ** 0.5
                self._assert_same_vector(vector, [value / norm for value in expected])

    def test_vector_of_another_or_unknown_model_revision_is_never_copied(self):
        def vectors_path(args):
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            return runner.resolve_active_store(db) / runner.ISSUE_VECTORS_FILENAME

        def another_revision(_args):
            return mock.patch.object(runner, "FILE_INDEX_V2_MODEL_REVISION", "0" * 40)

        def unnamed_revision(_args):
            return mock.patch.object(runner._IssueVectors, "model_is_pinned", return_value=False)

        def written_by_an_older_gwt(args):
            vectors_path(args).unlink()
            return contextlib.nullcontext()

        def unreadable(args):
            vectors_path(args).write_text('{"schema_version": 1, "texts": []}', encoding="utf-8")
            return contextlib.nullcontext()

        for change in (another_revision, unnamed_revision, written_by_an_older_gwt, unreadable):
            with self.subTest(change.__name__), self._issue_index() as (cache, args, embedded):
                self._write_cached_issue(cache, 1, "Title", "body", ["bug"])
                self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
                embedded.clear()
                self._write_cached_issue(cache, 1, "Title", "body", ["done"])
                with change(args):
                    result = runner.action_index_issues_v2(**args, mode="incremental")
                self.assertTrue(result["ok"], result)
                self.assertEqual(embedded, ["passage: Title\nbody"])
                self.assertEqual((result["newly_embedded"], result["vectors_copied"]), (1, 0), result)

    def test_vectors_of_an_unnamed_model_revision_are_not_recorded(self):
        with self._issue_index() as (cache, args, embedded):
            self._write_cached_issue(cache, 1, "Title", "body", ["bug"])
            with mock.patch.object(runner._IssueVectors, "model_is_pinned", return_value=False):
                self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            embedded.clear()
            self._write_cached_issue(cache, 1, "Title", "body", ["done"])
            result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(result["ok"], result)
            self.assertEqual(embedded, ["passage: Title\nbody"])

    def test_default_model_is_pinned_only_when_its_revision_is_known(self):
        pin = runner.FILE_INDEX_V2_MODEL_REVISION
        model, other = object(), object()
        for cache, qos, resolved, expected in (
            ({None: model, pin: model}, "background", None, True),
            ({None: model, pin: other}, "interactive", pin, False),
            ({None: model}, "background", pin, False),
            ({}, "background", pin, True),
            ({}, "background", None, False),
            (None, None, pin, False),
        ):
            with (self.subTest(cache=cache, qos=qos, resolved=resolved),
                  mock.patch.dict(os.environ, {"GWT_INDEX_FAKE_EMBEDDING": "0"}),
                  mock.patch.object(runner, "_MODEL_CACHE", cache),
                  mock.patch.object(runner, "_SEARCH_WORKER_QOS", qos),
                  mock.patch.object(runner, "_background_default_model_revision",
                                    return_value=resolved) as lookup):
                vectors = runner._IssueVectors()
                self.assertIs(vectors.model_is_pinned(), expected)
                self.assertIs(vectors.model_is_pinned(), expected)
                self.assertLessEqual(lookup.call_count, 1, "the hub is asked once per build")

    def test_missing_source_record_is_embedded_again(self):
        with self._issue_index() as (cache, args, embedded):
            self._write_cached_issue(cache, 1, "Title", "body", ["bug"])
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            vectors_path = runner.resolve_active_store(db) / runner.ISSUE_VECTORS_FILENAME
            payload = json.loads(vectors_path.read_text(encoding="utf-8"))
            for entry in payload["texts"].values():
                entry["record"] = "0" * 64
            vectors_path.write_text(json.dumps(payload), encoding="utf-8")
            embedded.clear()
            self._write_cached_issue(cache, 1, "Title", "body", ["done"])
            result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(result["ok"], result)
            self.assertEqual(embedded, ["passage: Title\nbody"])

    def test_replaced_vector_or_text_is_not_copied(self):
        for name, update in (
            ("vector", {"embeddings": [[1.0] * runner._FakeEmbeddingModel.DIM]}),
            ("text", {"documents": ["REPLACED"]}),
        ):
            with self.subTest(name), self._issue_index() as (cache, args, embedded):
                self._write_cached_issue(cache, 1, "Title", "body", ["bug"])
                self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
                db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
                client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
                try:
                    collection.update(ids=[runner._active_issue_members(db)["1"]], **update)
                finally:
                    runner._close_chroma_client(client)
                embedded.clear()
                self._write_cached_issue(cache, 1, "Title", "body", ["done"])
                result = runner.action_index_issues_v2(**args, mode="incremental")
                self.assertTrue(result["ok"], result)
                self.assertEqual(embedded, ["passage: Title\nbody"])

    def test_explicit_repair_embeds_a_relabelled_issue_again(self):
        with self._issue_index() as (cache, args, embedded):
            self._write_cached_issue(cache, 1, "Title", "body", ["bug"])
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            embedded.clear()
            self._write_cached_issue(cache, 1, "Title", "body", ["done"])
            result = runner.action_index_issues_v2(**args, repair=True)
            self.assertTrue(result["ok"], result)
            self.assertEqual(embedded, ["passage: Title\nbody"])

    def test_interrupted_build_keeps_its_vectors_when_labels_change_meanwhile(self):
        with self._issue_index() as (cache, args, embedded):
            for number in (1, 2):
                self._write_cached_issue(cache, number, f"Title {number}", "body", ["bug"])
            with mock.patch.object(runner, "_pending_higher_priority", return_value=True):
                parked = runner.action_index_issues_v2(**args, qos="background")
            self.assertTrue(parked["yielded"], parked)
            self.assertEqual(len(embedded), 1)
            for number in (1, 2):
                self._write_cached_issue(cache, number, f"Title {number}", "body", ["done"])
            result = runner.action_index_issues_v2(**args, qos="background")
            self.assertTrue(result["ok"], result)
            self.assertEqual((result["newly_embedded"], result["vectors_copied"]), (1, 1), result)
            self.assertEqual(sorted(embedded), ["passage: Title 1\nbody", "passage: Title 2\nbody"])

    def test_many_issue_changes_reuse_unchanged_members_without_compaction(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            for number in range(1, 11):
                self._write_cached_issue(cache, number, f"Issue {number}", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", db_root=args["db_root"])
            base_store = runner.resolve_active_store(db)
            for number in (1, 2, 3):
                self._write_cached_issue(cache, number, f"Changed {number}", "new", [])
            result = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertTrue(result["ok"], result)
            self.assertEqual(result["newly_embedded"], 3, result)
            self.assertNotEqual(runner.resolve_active_store(db), base_store)
            self.assertIsNone(runner._issue_delta_state(db))
            records = self._visible_issue_records(db)
            self.assertEqual(len(records), 10)
            self.assertEqual(records["1"], "Changed 1\nnew")
            self.assertTrue(runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])["healthy"])

    def test_issue_pool_missing_member_is_not_masked_by_old_records_or_count(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            self._write_cached_issue(cache, 1, "Before", "body", [])
            self._write_cached_issue(cache, 2, "Unchanged", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            self._write_cached_issue(cache, 1, "After", "changed", [])
            self.assertTrue(runner.action_index_issues_v2(**args, mode="incremental")["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
            try:
                collection.delete(ids=[runner._active_issue_members(db)["1"]])
                self.assertEqual(collection.count(), 2, "physical count still matches logical count")
            finally:
                runner._close_chroma_client(client)
            self.assertFalse(runner._issue_status_v2(args["repo_hash"], args["db_root"])["healthy"])
            with self.assertRaisesRegex(ValueError, "missing Issue generation member"):
                runner._query_active_layers(db, "issues", "Before", 10)
            repaired = runner.action_index_issues_v2(**args, repair=True)
            self.assertTrue(repaired["ok"], repaired)
            self.assertEqual(repaired["newly_embedded"], 1)
            self.assertEqual(self._visible_issue_records(db)["1"], "After\nchanged")
            client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
            try:
                collection.update(ids=[runner._active_issue_members(db)["1"]], documents=["CORRUPTED PAYLOAD"])
            finally:
                runner._close_chroma_client(client)
            self.assertFalse(runner._issue_status_v2(args["repo_hash"], args["db_root"])["healthy"])
            repaired = runner.action_index_issues_v2(**args, repair=True)
            self.assertTrue(repaired["ok"], repaired)
            self.assertEqual(repaired["newly_embedded"], 1)
            self.assertEqual(self._visible_issue_records(db)["1"], "After\nchanged")

    def test_issue_pool_gc_retains_exact_members_and_stops_on_unknown_contract(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            cache = root / ".gwt/cache/issues/abc1234567890def"
            self._write_cached_issue(cache, 1, "Retained", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            pointer_path = runner.active_pointer_path(db)
            original_pointer = pointer_path.read_bytes()
            future_pointer = json.loads(original_pointer)
            future_pointer["writer_protocol"] = "issues-records-v99"
            pointer_path.write_text(json.dumps(future_pointer))
            future_bytes = pointer_path.read_bytes()
            refused = runner.action_index_issues_v2(**args, mode="incremental", repair=True)
            self.assertFalse(refused["ok"], refused)
            self.assertEqual(pointer_path.read_bytes(), future_bytes)
            self.assertTrue((pointer_path.parent / future_pointer["generation"]).is_dir())
            pointer_path.write_bytes(original_pointer)
            client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
            orphans = [f"{number:064x}" for number in range(20)]
            try:
                collection.upsert(ids=orphans, documents=["orphan"] * len(orphans),
                                  embeddings=[[1.0] * runner._FakeEmbeddingModel.DIM] * len(orphans),
                                  metadatas=[{"record_kind":"issue"}] * len(orphans))
                before_ids = set(collection.get(include=[])["ids"])
            finally:
                runner._close_chroma_client(client)
            unknown = runner.generations_root(db) / "gen-future"
            unknown.mkdir()
            (unknown / runner.ISSUE_MEMBERSHIP_FILENAME).write_text('{"writer_protocol":"future"}')
            from chromadb.api.models.Collection import Collection
            get_records = Collection.get
            with runner.acquire_lock(db / "build", exclusive=True), runner.acquire_lock(db, exclusive=True):
                self.assertEqual(runner._prune_issue_record_pool(db), 0)
                (unknown / runner.ISSUE_MEMBERSHIP_FILENAME).unlink()
                unknown.rmdir()
                with (mock.patch.object(runner, "ISSUE_PRUNE_LIMIT", 15),
                      mock.patch.object(runner, "INDEX_ID_PAGE", 8),
                      mock.patch.object(Collection, "get", autospec=True, side_effect=get_records) as gc_read):
                    self.assertEqual(runner._prune_issue_record_pool(db), 15)
                client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
                try:
                    left = set(collection.get(include=[])["ids"])
                    self.assertEqual(len(left), len(before_ids) - 15)
                    self.assertEqual(before_ids - left - set(orphans), set(), "only unused IDs may be deleted")
                finally:
                    runner._close_chroma_client(client)
                self.assertEqual(runner._prune_issue_record_pool(db), len(orphans) - 15)
            self.assertEqual(self._visible_issue_records(db), {"1":"Retained\nbody"})
            pages = [call.kwargs for call in gc_read.call_args_list]
            self.assertGreater(len(pages), 1)
            self.assertEqual(pages, [{"limit": 8, "offset": 8 * page, "include": []} for page in range(len(pages))])

    def test_explicit_repair_quarantines_an_unreadable_issue_pool(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 1, "Recover", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(args["repo_hash"], None, "issues", args["db_root"])
            pool = runner._issue_record_pool(db)
            with mock.patch.object(runner, "_make_chroma_collection", side_effect=PermissionError("temporarily unavailable")):
                transient = runner.action_index_issues_v2(**args, repair=True)
            self.assertFalse(transient["ok"], transient)
            self.assertEqual(list(pool.parent.glob(".store.quarantine-*")), [])
            (pool / "chroma.sqlite3").write_bytes(b"not a SQLite database")
            # An ordinary build in the same process finds the broken pool first.
            (db / "repair.json").unlink()
            failed = runner.action_index_issues_v2(**args)
            self.assertEqual(failed["error_code"], "BUILD_FAILED", failed)
            repaired = runner.action_index_issues_v2(**args, repair=True)
            self.assertTrue(repaired["ok"], repaired)
            self.assertEqual(repaired["newly_embedded"], 1)
            self.assertTrue(runner._issue_status_v2(args["repo_hash"], args["db_root"])["healthy"])
            quarantines = list(pool.parent.glob(".store.quarantine-*"))
            self.assertEqual(len(quarantines), 1)
            self.assertEqual((quarantines[0] / "chroma.sqlite3").read_bytes(), b"not a SQLite database")

    def test_spec_chunks_share_the_issue_store_and_filter_before_top_k(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            repo = "abc1234567890def"
            cache = root / ".gwt/cache/issues" / repo
            self._write_cached_issue(cache, 1, "Shared alpha", "alpha issue", ["bug"])
            self._write_cached_issue(cache, 2, "Shared alpha", "<!-- gwt-spec id=test version=1 -->\nbody wrapper", [])
            sections = cache / "2/sections"
            sections.mkdir()
            spec = sections / "spec.md"
            spec.write_text("## Alpha\nalpha requirements\n## Omega\nomega requirements", encoding="utf-8")
            args = dict(repo_hash=repo, project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_specs_v2(worktree_hash=None, **args)["ok"])
            db = runner.resolve_db_path(repo, None, "issues", args["db_root"])
            self.assertNotIn("source_cache_revision", runner._read_issue_meta(db))
            source_stamp = runner._read_issue_meta(db)["source_content_fingerprint"]
            self.assertEqual(source_stamp, runner._legacy_issue_source_snapshot(repo))
            self.assertEqual(runner.resolve_db_path(repo, None, "specs", args["db_root"]), db)
            self.assertEqual(runner.read_manifest(db, "specs"), runner.read_manifest(db, "issues"))
            client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
            try:
                members = runner._active_issue_members(db)
                records = collection.get(ids=list(members.values()))
                self.assertEqual(set(members), {"1", "spec-2:chunk-0", "spec-2:chunk-1"})
                self.assertEqual(sorted(meta["record_kind"] for meta in records["metadatas"]), ["issue", "spec", "spec"])
            finally:
                runner._close_chroma_client(client)
            result = runner.action_search_multi_v2(
                repo, None, tmp, "alpha", 1, ["specs", "issues"], db_root=args["db_root"])
            self.assertEqual(result["specResults"][0]["spec_id"], "2", result)
            self.assertEqual(result["issueResults"][0]["number"], 1, result)
            self.assertTrue(all(scope["state"] == "fresh" for scope in result["scopes"].values()), result)

            # A section edit outside the truncated Issue body must invalidate
            # the shared source, then reuse the unchanged issue and chunk.
            spec.write_text("## Alpha\nalpha requirements\n## Omega\nchanged requirements", encoding="utf-8")
            self.assertNotEqual(source_stamp, runner._legacy_issue_source_snapshot(repo))
            self.assertTrue(runner._issue_status_v2(repo, args["db_root"])["source_drift"])
            rebuilt = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertEqual(rebuilt["newly_embedded"], 1, rebuilt)
            self._write_cached_issue(cache, 2, "Plain now", "ordinary body", [])
            rebuilt = runner.action_index_issues_v2(**args, mode="incremental")
            self.assertEqual(rebuilt["newly_embedded"], 1, rebuilt)
            from chromadb.api.models.Collection import Collection
            query_collection = Collection.query

            def omit_unchanged_issue(collection, *query_args, **query_kwargs):
                found = query_collection(collection, *query_args, **query_kwargs)
                if query_kwargs.get("ids"):
                    keep = [index for index, meta in enumerate(found["metadatas"][0])
                            if meta.get("number") != 1]
                    for field in ("ids", "metadatas", "documents", "distances"):
                        found[field] = [[found[field][0][index] for index in keep]]
                return found

            # An ANN index may omit a member even when every member is requested.
            # The unchanged Issue is closer than the newly reclassified Issue.
            with mock.patch.object(Collection, "query", omit_unchanged_issue):
                result = runner.action_search_multi_v2(
                    repo, None, tmp, "alpha", 5, ["specs", "issues"], db_root=args["db_root"])
            self.assertEqual(result["specResults"], [], result)
            self.assertEqual({item["number"] for item in result["issueResults"]}, {1, 2}, result)
            self.assertEqual([item["number"] for item in result["issueResults"]], [1, 2], result)

            with mock.patch.object(Collection, "query", autospec=True, side_effect=query_collection) as ann:
                runner.action_search_multi_v2(
                    repo, None, tmp, "alpha", 1, ["issues"], db_root=args["db_root"])
            self.assertEqual(ann.call_count, 1, "ordinary top-k still uses ANN")

            get_records = Collection.get
            for broken_vector in ([0.0] * 32, [float("nan")] * 32, [1.0]):
                with self.subTest(vector=broken_vector):
                    def invalid_vectors(collection, *get_args, **get_kwargs):
                        found = get_records(collection, *get_args, **get_kwargs)
                        if get_kwargs.get("include") == ["embeddings"]:
                            found["embeddings"] = [broken_vector for _ in found["ids"]]
                        return found

                    with mock.patch.object(Collection, "get", invalid_vectors):
                        with self.assertRaises(ValueError):
                            runner._query_active_layers(db, "issues", "alpha", 5)

    def test_member_top_k_selects_the_kind_by_ids_without_a_metadata_filter(self):
        # Issue #8112: Chroma answers `ids` alone in milliseconds, but `ids`
        # combined with `where` took 4 s for 4093 members. The verified
        # member metadata already tells which records have the wanted kind.
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            repo = "abc1234567890def"
            cache = root / ".gwt/cache/issues" / repo
            for number in (1, 2, 3):
                self._write_cached_issue(cache, number, f"Alpha {number}", "alpha issue", [])
            self._write_cached_issue(cache, 4, "Alpha spec", "<!-- gwt-spec id=test version=1 -->\nbody wrapper", [])
            sections = cache / "4/sections"
            sections.mkdir()
            (sections / "spec.md").write_text(
                "## Alpha\nalpha requirements\n## Omega\nalpha omega", encoding="utf-8")
            args = dict(repo_hash=repo, project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_specs_v2(worktree_hash=None, **args)["ok"])
            db = runner.resolve_db_path(repo, None, "issues", args["db_root"])
            members = runner._active_issue_members(db)
            expected = {
                "issues": {members[key] for key in ("1", "2", "3")},
                "specs": {value for key, value in members.items() if key.startswith("spec-4:")},
            }
            from chromadb.api.models.Collection import Collection
            for scope, kind in (("issues", "issue"), ("specs", "spec")):
                with self.subTest(scope=scope):
                    with mock.patch.object(
                        Collection, "query", autospec=True, side_effect=Collection.query
                    ) as ann:
                        items, count = runner._query_active_layers(db, scope, "alpha", 1)
                    self.assertEqual(count, len(members))
                    self.assertEqual(ann.call_count, 1, "top-k below the member count uses ANN")
                    query = ann.call_args.kwargs
                    self.assertNotIn("where", query)
                    self.assertEqual(set(query["ids"]), expected[scope])
                    self.assertEqual([item["metadata"]["record_kind"] for item in items], [kind])

    def test_old_issue_layout_is_not_served_as_a_unified_store(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            repo = "abc1234567890def"
            self._write_cached_issue(root / ".gwt/cache/issues" / repo, 1, "First", "body", [])
            args = dict(repo_hash=repo, project_root=tmp, db_root=root / "index")
            self.assertTrue(runner.action_index_issues_v2(**args)["ok"])
            db = runner.resolve_db_path(repo, None, "issues", args["db_root"])
            meta = runner._read_issue_meta(db)
            meta.pop("record_layout", None)
            runner._write_issue_meta(db, meta)
            for action in ("search-issues", "search-specs"):
                result = runner.action_search_v2(
                    action=action, worktree_hash=None, query="First", no_auto_build=True, **args)
                self.assertFalse(result["ok"], result)
                self.assertEqual(result["status"]["reason"], "record_layout_changed")
            rebuilt = runner.action_index_issues_v2(**args, mode="incremental", respect_ttl=True)
            self.assertTrue(rebuilt["ok"], rebuilt)
            self.assertEqual(rebuilt["mode"], "full", rebuilt)

    def test_cancel_prevents_publish_and_explicit_repair_clears_flag(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            root = Path(tmp)
            self._write_cached_issue(root / ".gwt/cache/issues/abc1234567890def", 1, "First", "body", [])
            args = dict(repo_hash="abc1234567890def", project_root=tmp, db_root=root / "index")
            db = root / "index/abc1234567890def/issues"
            db.mkdir(parents=True)
            (db / "cancel-requested").touch()
            health = runner._issue_status_v2(args["repo_hash"], db_root=args["db_root"])
            self.assertEqual(health["reason"], "cancelled")
            self.assertFalse(health["healthy"])
            self.assertEqual(runner.action_index_issues_v2(**args)["error_code"], "CANCELLED")
            self.assertFalse((db / "meta.json").exists())
            with mock.patch.object(runner, "_write_heavy_progress", side_effect=lambda *args: (db / "cancel-requested").touch()):
                cancelled = runner.action_index_issues_v2(**args, repair=True)
            self.assertEqual(cancelled["error_code"], "CANCELLED")
            self.assertFalse((db / "meta.json").exists())
            self.assertTrue(runner.action_index_issues_v2(**args, repair=True)["ok"])
            self.assertFalse((db / "cancel-requested").exists())

    def test_index_issues_v2_runs_when_ttl_expired(self):
        with tempfile.TemporaryDirectory() as tmp:
            db_root = Path(tmp) / "index_root"
            issues = db_root / "abc1234567890def" / "issues"
            issues.mkdir(parents=True)
            cache_root = Path(tmp) / ".gwt" / "cache" / "issues" / "abc1234567890def"
            self._write_cached_issue(
                cache_root,
                1,
                "First issue",
                "Body of issue 1",
                ["bug"],
            )
            now = datetime.datetime.now(datetime.timezone.utc)
            stale = now - datetime.timedelta(minutes=20)
            (issues / "meta.json").write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "last_full_refresh": stale.isoformat(),
                        "ttl_minutes": 15,
                    }
                )
            )

            with mock.patch.dict(os.environ, {"HOME": tmp}, clear=False):
                with mock.patch("subprocess.run") as gh:
                    result = runner.action_index_issues_v2(
                        repo_hash="abc1234567890def",
                        project_root=tmp,
                        db_root=db_root,
                        respect_ttl=True,
                    )

            self.assertTrue(result["ok"], result)
            self.assertFalse(result.get("skipped"))
            gh.assert_not_called()

    def test_index_issues_v2_reads_repo_scoped_issue_cache_without_gh(self):
        with tempfile.TemporaryDirectory() as tmp:
            db_root = Path(tmp) / "index_root"
            cache_root = Path(tmp) / ".gwt" / "cache" / "issues" / "abc1234567890def"
            self._write_cached_issue(
                cache_root,
                1776,
                "Launch Agent issue linkage",
                "Body from cache",
                ["ux"],
            )

            with mock.patch.dict(os.environ, {"HOME": tmp}, clear=False):
                with mock.patch("subprocess.run") as gh:
                    result = runner.action_index_issues_v2(
                        repo_hash="abc1234567890def",
                        project_root=tmp,
                        db_root=db_root,
                        respect_ttl=False,
                    )

            self.assertTrue(result["ok"], result)
            self.assertFalse(
                any(call.args and call.args[0] == "gh" for call in gh.call_args_list),
                gh.call_args_list,
            )


if __name__ == "__main__":
    unittest.main()
