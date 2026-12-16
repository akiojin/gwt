"""Phase 70 T-IDX-389 (Issue #3264): versioned search-multi contract.

FR-384 / AS-2: one search-multi request encodes the query once and reuses
the embedding across every scope. FR-387/FR-388: per-scope classification
(fresh / stale / missing / corrupt) is reported instead of failing the whole
batch or silently returning empty results for broken scopes.
"""

from __future__ import annotations

import argparse
import contextlib
import datetime
import json
import math
import os
import socket
import subprocess
import sys
import tempfile
import time
import types
import unittest
import weakref
from pathlib import Path
from unittest import mock

import numpy

import chroma_index_runner as runner

REPO_HASH = "abc1234567890def"
WORKTREE_HASH = "111122223333ffff"


class _KnownDistanceEmbeddingModel:
    """Return 16-dimensional unit vectors with exact query cosine distances."""

    DIMENSION = 16

    def __init__(self, marker_distances: dict[str, float]) -> None:
        self._marker_distances = marker_distances
        self.query_encode_count = 0

    @classmethod
    def _vector_for_distance(cls, distance: float) -> list[float]:
        cosine = 1.0 - distance
        vector = [cosine, math.sqrt(max(0.0, 1.0 - cosine * cosine))]
        return vector + [0.0] * (cls.DIMENSION - len(vector))

    def encode(self, values, **_):
        vectors = []
        for value in values:
            text = str(value)
            if text.startswith("query: "):
                self.query_encode_count += 1
                vectors.append([1.0] + [0.0] * (self.DIMENSION - 1))
                continue
            marker = next(
                (candidate for candidate in self._marker_distances if candidate in text),
                None,
            )
            if marker is None:
                raise AssertionError(f"fixture document has no distance marker: {text}")
            vectors.append(self._vector_for_distance(self._marker_distances[marker]))
        return vectors


class SearchMultiContractTests(unittest.TestCase):
    def test_missing_v2_files_do_not_block_available_issue_scope(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {"HOME": tmp}):
            base = Path(tmp)
            self._write_cached_issue(base, 5430, "Available issue")
            db_root = base / "index"
            self.assertTrue(runner.action_index_issues_v2(
                REPO_HASH, str(base), db_root=db_root)["ok"])
            payload = runner.action_search_multi_v2(
                REPO_HASH, WORKTREE_HASH, str(base), "Available", 5,
                ["files", "issues"], db_root=db_root, file_index_protocol="v2")
            self.assertTrue(payload["ok"], payload)
            self.assertEqual(payload["scopes"]["files"]["state"], "missing")
            self.assertNotIn("files", payload["scope_results"])
            self.assertEqual(payload["issueResults"][0]["number"], 5430)

    def setUp(self):
        runner._MODEL_CACHE = None
        self._coord_tmp = tempfile.TemporaryDirectory()
        self._env = mock.patch.dict(
            os.environ,
            {
                "GWT_INDEX_COORDINATOR_ROOT": self._coord_tmp.name,
                "GWT_INDEX_FAKE_EMBEDDING": "1",
            },
            clear=False,
        )
        self._env.start()

    def tearDown(self):
        self._env.stop()
        self._coord_tmp.cleanup()
        runner._MODEL_CACHE = None

    def _write_cached_issue(self, base: Path, number: int, title: str) -> None:
        issue_dir = base / ".gwt" / "cache" / "issues" / REPO_HASH / str(number)
        issue_dir.mkdir(parents=True)
        (issue_dir / "meta.json").write_text(
            json.dumps(
                {
                    "number": number,
                    "title": title,
                    "labels": ["bug"],
                    "state": "open",
                    "updated_at": "2026-07-01T00:00:00Z",
                    "comment_ids": [],
                }
            ),
            encoding="utf-8",
        )
        (issue_dir / "body.md").write_text(
            "alpha search regression details", encoding="utf-8"
        )

    def _seed_file_scopes(self, base: Path, db_root: Path) -> Path:
        project = base / "project"
        (project / "src").mkdir(parents=True)
        (project / "src" / "alpha.rs").write_text(
            "//! alpha searcher module\nfn alpha_search() {}\n", encoding="utf-8"
        )
        (project / "docs").mkdir()
        (project / "docs" / "guide.md").write_text(
            "# Guide\nalpha search documentation.\n", encoding="utf-8"
        )
        for scope in ("files", "files-docs"):
            result = runner.action_index_files_v2(
                project_root=str(project),
                repo_hash=REPO_HASH,
                worktree_hash=WORKTREE_HASH,
                mode="full",
                db_root=db_root,
                scope=scope,
            )
            self.assertTrue(result.get("ok"), result)
        return project

    def _run_fixture_git(self, project: Path, *arguments: str) -> None:
        git_env = os.environ.copy()
        git_env["GIT_CONFIG_NOSYSTEM"] = "1"
        git_env["GIT_CONFIG_GLOBAL"] = os.devnull
        git_env["GIT_ATTR_NOSYSTEM"] = "1"
        for key in (
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_SYSTEM",
        ):
            git_env.pop(key, None)
        for key in list(git_env):
            if (
                key == "GIT_CONFIG_COUNT"
                or key.startswith("GIT_CONFIG_KEY_")
                or key.startswith("GIT_CONFIG_VALUE_")
            ):
                git_env.pop(key)
        command = ["git", "-C", str(project), *arguments]
        try:
            completed = subprocess.run(
                command,
                check=False,
                capture_output=True,
                text=True,
                env=git_env,
                timeout=30,
            )
        except subprocess.TimeoutExpired as error:
            self.fail(f"git fixture command timed out: {error}")
        self.assertEqual(
            completed.returncode,
            0,
            f"{' '.join(command)} failed\n{completed.stderr}",
        )

    @staticmethod
    def _write_fixture_sources(project: Path, sources: dict[str, str | None]) -> None:
        for relative, content in sources.items():
            path = project / relative
            if content is None:
                path.unlink()
                continue
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")

    def _build_v2_view_fixture(
        self,
        base: Path,
        canonical_sources: dict[str, str],
        dirty_sources: dict[str, str | None],
        marker_distances: dict[str, float],
    ) -> tuple[Path, Path, _KnownDistanceEmbeddingModel]:
        project = base / "project"
        project.mkdir()
        self._write_fixture_sources(project, canonical_sources)
        self._run_fixture_git(project, "init", "--quiet")
        self._run_fixture_git(project, "symbolic-ref", "HEAD", "refs/heads/develop")
        self._run_fixture_git(project, "add", ".")
        self._run_fixture_git(
            project,
            "-c",
            "user.name=gwt tests",
            "-c",
            "user.email=gwt-tests@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "canonical search fixture",
        )
        self._write_fixture_sources(project, dirty_sources)

        db_root = base / "index"
        model = _KnownDistanceEmbeddingModel(marker_distances)
        compatibility = runner.default_file_index_compatibility()
        compatibility["dimension"] = model.DIMENSION
        with mock.patch.object(
            runner, "_get_embedding_model", return_value=model
        ), mock.patch.object(
            runner,
            "_expected_file_index_vector_dimension",
            return_value=model.DIMENSION,
        ):
            result = runner.action_index_files_v2(
                project_root=str(project),
                repo_hash=REPO_HASH,
                worktree_hash=WORKTREE_HASH,
                mode="full",
                db_root=db_root,
                scope="files",
                file_index_protocol="v2",
                compatibility_descriptor=compatibility,
            )
        self.assertTrue(result.get("ok"), result)
        self.assertTrue(result.get("published") or result.get("already_active"), result)
        model.query_encode_count = 0
        return project, db_root, model

    def _search_v2_view(
        self,
        project: Path,
        db_root: Path,
        model: _KnownDistanceEmbeddingModel,
        *,
        query: str = "alpha",
        n_results: int = 10,
        scopes: tuple[str, ...] = ("files",),
        match_mode: str = "semantic",
    ) -> dict:
        with mock.patch.object(runner, "_get_embedding_model", return_value=model):
            return runner.action_search_multi_v2(
                repo_hash=REPO_HASH,
                worktree_hash=WORKTREE_HASH,
                project_root=str(project),
                query=query,
                n_results=n_results,
                scopes=scopes,
                db_root=db_root,
                match_mode=match_mode,
                file_index_protocol="v2",
            )

    @staticmethod
    def _scope_file_results(payload: dict, scope: str) -> list[dict]:
        return list(
            ((payload.get("scope_results") or {}).get(scope) or {}).get("results")
            or []
        )

    def test_file_record_pool_queries_exact_pinned_membership_and_detects_missing_member(self):
        with tempfile.TemporaryDirectory() as tmp:
            project, db_root, model = self._build_v2_view_fixture(
                Path(tmp),
                {"src/changed.rs": "//! MARK_POOL_OLD alpha\n",
                 "src/keep.rs": "//! MARK_POOL_KEEP alpha\n"},
                {},
                {"MARK_POOL_OLD": 0.001, "MARK_POOL_KEEP": 0.2, "MARK_POOL_NEW": 0.1},
            )
            old = runner._select_file_index_v2_view(
                REPO_HASH, WORKTREE_HASH, db_root, repair_corruption=False
            )["view"]
            self._write_fixture_sources(project, {"src/changed.rs": "//! MARK_POOL_NEW alpha\n"})
            with mock.patch.object(runner, "_get_embedding_model", return_value=model), mock.patch.object(
                runner, "_expected_file_index_vector_dimension", return_value=model.DIMENSION
            ):
                built = runner.action_index_files_v2(
                    str(project), REPO_HASH, WORKTREE_HASH, db_root=db_root,
                    file_index_protocol="v2", compatibility_descriptor=old["compatibility"]
                )
            self.assertTrue(built.get("ok"), built)
            latest = self._search_v2_view(project, db_root, model)
            latest_results = self._scope_file_results(latest, "files")
            self.assertEqual(len(latest_results), 2, latest)
            self.assertIn("MARK_POOL_NEW", latest_results[0]["description"])
            old_result = runner._search_file_index_v2_scope(
                old, "files", "alpha", 10, "semantic", [1.0] + [0.0] * 15
            )
            self.assertIn("MARK_POOL_OLD", old_result["results"][0]["description"])
            hash_only = runner._search_file_index_v2_scope(
                old, "files", old["base_members"]["files"][0][:16], 10,
                "all_terms", [1.0] + [0.0] * 15
            )
            self.assertEqual(hash_only["results"], [])
            self.assertEqual(len(hash_only["suggestions"]), 2)
            latest_view = runner._select_file_index_v2_view(
                REPO_HASH, WORKTREE_HASH, db_root, repair_corruption=False
            )["view"]
            client, collection = runner._open_file_index_v2_collection(
                latest_view["overlay_store"], runner.V2_FILES_CODE_COLLECTION
            )
            try:
                collection.delete(ids=latest_view["overlay_members"]["files"])
                self.assertEqual(collection.count(), 2)  # Same as the logical view count.
            finally:
                runner._close_chroma_client(client)
            fallback = runner._select_file_index_v2_view(
                REPO_HASH, WORKTREE_HASH, db_root, repair_corruption=False
            )
            self.assertEqual(fallback["state"], "stale", fallback)
            self.assertEqual(fallback["view"]["view_id"], old["view_id"])

    def test_v2_view_search_excludes_tombstone_and_uses_overlay_authority(self):
        with tempfile.TemporaryDirectory() as tmp:
            project, db_root, model = self._build_v2_view_fixture(
                Path(tmp),
                {
                    "src/deleted.rs": "//! MARK_DELETED alpha beta\n",
                    "src/changed.rs": "//! MARK_CHANGED_BASE alpha beta\n",
                    "src/rename.rs": "//! MARK_RENAME alpha beta\n",
                    "src/keep.rs": "//! MARK_KEEP alpha beta\n",
                },
                {
                    "src/deleted.rs": None,
                    "src/changed.rs": "//! MARK_CHANGED_OVERLAY alpha\n",
                    "src/rename.rs": None,
                    "src/renamed.rs": "//! MARK_RENAME alpha beta\n",
                    "src/near.rs": "//! MARK_NEAR_OVERLAY alpha beta\n",
                },
                {
                    "MARK_DELETED": 0.01,
                    "MARK_CHANGED_BASE": 0.02,
                    "MARK_NEAR_OVERLAY": 0.005,
                    "MARK_RENAME": 0.15,
                    "MARK_CHANGED_OVERLAY": 0.9,
                    "MARK_KEEP": 0.3,
                },
            )

            payload = self._search_v2_view(
                project, db_root, model, n_results=2
            )

            self.assertTrue(payload.get("ok"), payload)
            results = self._scope_file_results(payload, "files")
            paths = [item["path"] for item in results]
            self.assertNotIn("src/deleted.rs", paths, payload)
            self.assertNotIn("src/rename.rs", paths, payload)
            self.assertEqual(paths.count("src/renamed.rs"), 1, payload)
            self.assertNotIn(
                "src/changed.rs",
                paths,
                "the low-score Overlay upsert is outside Overlay top-k, but its "
                f"complete shadow must still hide the high-score Base row: {payload}",
            )
            self.assertNotIn("MARK_CHANGED_BASE", json.dumps(payload))

    def test_v2_view_search_progressively_backfills_shadowed_base_top_k(self):
        with tempfile.TemporaryDirectory() as tmp:
            project, db_root, model = self._build_v2_view_fixture(
                Path(tmp),
                {
                    "src/deleted.rs": "//! MARK_BACKFILL_DELETED alpha\n",
                    "src/changed.rs": "//! MARK_BACKFILL_OLD alpha\n",
                    "src/keep_a.rs": "//! MARK_BACKFILL_A alpha\n",
                    "src/keep_b.rs": "//! MARK_BACKFILL_B alpha\n",
                    "src/keep_c.rs": "//! MARK_BACKFILL_C alpha\n",
                },
                {
                    "src/deleted.rs": None,
                    "src/changed.rs": "//! MARK_BACKFILL_NEW alpha\n",
                    "src/overlay.rs": "//! MARK_BACKFILL_OVERLAY alpha\n",
                },
                {
                    "MARK_BACKFILL_DELETED": 0.001,
                    "MARK_BACKFILL_OLD": 0.002,
                    "MARK_BACKFILL_OVERLAY": 0.0025,
                    "MARK_BACKFILL_A": 0.003,
                    "MARK_BACKFILL_B": 0.004,
                    "MARK_BACKFILL_C": 0.005,
                    "MARK_BACKFILL_NEW": 0.9,
                },
            )
            fetch_requests_by_collection = {}
            collection_counts = {}
            real_search = runner._search_collection_v2

            def record_fetch(collection, query, n_results, query_embedding=None, ids=None):
                collection_identity = (str(collection.id), tuple(ids) if ids is not None else None)
                fetch_requests_by_collection.setdefault(collection_identity, []).append(
                    n_results
                )
                collection_counts.setdefault(collection_identity, len(ids) if ids is not None else collection.count())
                return real_search(
                    collection,
                    query,
                    n_results,
                    query_embedding=query_embedding,
                    ids=ids,
                )

            with mock.patch.object(
                runner, "_search_collection_v2", side_effect=record_fetch
            ):
                payload = self._search_v2_view(
                    project, db_root, model, n_results=3
                )

            self.assertTrue(payload.get("ok"), payload)
            self.assertEqual(
                [item["path"] for item in self._scope_file_results(payload, "files")],
                ["src/overlay.rs", "src/keep_a.rs", "src/keep_b.rs"],
                payload,
            )
            self.assertTrue(fetch_requests_by_collection)
            self.assertTrue(
                all(requests[0] == 3 for requests in fetch_requests_by_collection.values()),
                "every queried generation must start at requested top-k, never "
                f"eagerly scan its full collection: {fetch_requests_by_collection}",
            )
            base_collections = [
                identity
                for identity, count in collection_counts.items()
                if count == 5
            ]
            self.assertEqual(
                len(base_collections),
                1,
                f"fixture must identify exactly one five-row Base: {collection_counts}",
            )
            base_requests = fetch_requests_by_collection[base_collections[0]]
            self.assertEqual(base_requests[0], 3, base_requests)
            self.assertTrue(
                any(request > 3 for request in base_requests[1:]),
                "the same Base collection must be progressively re-queried after "
                f"its shadowed top-k, not fetched eagerly once: {base_requests}",
            )
            self.assertTrue(
                all(
                    request <= 7
                    for requests in fetch_requests_by_collection.values()
                    for request in requests
                ),
                "backfill must not exceed this fixture's seven physical rows: "
                f"{fetch_requests_by_collection}",
            )
            self.assertLessEqual(
                sum(len(requests) for requests in fetch_requests_by_collection.values()),
                8,
                f"backfill must stay bounded: {fetch_requests_by_collection}",
            )

    def test_v2_view_search_applies_all_terms_after_authoritative_union(self):
        with tempfile.TemporaryDirectory() as tmp:
            project, db_root, model = self._build_v2_view_fixture(
                Path(tmp),
                {
                    "src/changed.rs": "//! MARK_TERMS_BASE alpha beta\n",
                    "src/strict.rs": "//! MARK_TERMS_STRICT alpha beta\n",
                },
                {"src/changed.rs": "//! MARK_TERMS_OVERLAY alpha only\n"},
                {
                    "MARK_TERMS_BASE": 0.01,
                    "MARK_TERMS_OVERLAY": 0.02,
                    "MARK_TERMS_STRICT": 0.3,
                },
            )

            payload = self._search_v2_view(
                project,
                db_root,
                model,
                query="alpha beta",
                match_mode="all_terms",
            )

            self.assertTrue(payload.get("ok"), payload)
            strict = self._scope_file_results(payload, "files")
            suggestions = list(
                ((payload.get("scope_results") or {}).get("files") or {}).get(
                    "suggestions"
                )
                or []
            )
            self.assertEqual([item["path"] for item in strict], ["src/strict.rs"])
            self.assertEqual(
                [item["path"] for item in suggestions], ["src/changed.rs"], payload
            )
            self.assertEqual(suggestions[0]["matched_terms"], ["alpha"])
            self.assertEqual(suggestions[0]["missing_terms"], ["beta"])
            self.assertIn("MARK_TERMS_OVERLAY", suggestions[0]["description"])
            self.assertNotIn("MARK_TERMS_BASE", suggestions[0]["description"])

    def test_v2_view_search_ranks_by_raw_distance_then_rounds_wire_value(self):
        with tempfile.TemporaryDirectory() as tmp:
            project, db_root, model = self._build_v2_view_fixture(
                Path(tmp),
                {"src/a_base.rs": "//! MARK_RAW_BASE alpha\n"},
                {"src/z_overlay.rs": "//! MARK_RAW_OVERLAY alpha\n"},
                {
                    "MARK_RAW_BASE": 0.12341,
                    "MARK_RAW_OVERLAY": 0.12344,
                },
            )

            payload = self._search_v2_view(
                project, db_root, model, n_results=1
            )

            self.assertTrue(payload.get("ok"), payload)
            results = self._scope_file_results(payload, "files")
            self.assertEqual([item["path"] for item in results], ["src/a_base.rs"])
            self.assertEqual(results[0]["distance"], 0.1234)

    def test_v2_view_search_moves_scope_once_and_encodes_common_view_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            project, db_root, model = self._build_v2_view_fixture(
                Path(tmp),
                {
                    "src/move.rs": "//! MARK_SCOPE_OLD alpha\n",
                    "docs/guide.md": "# MARK_SCOPE_GUIDE alpha\n",
                },
                {
                    "src/move.rs": None,
                    "docs/move.md": "# MARK_SCOPE_NEW alpha\n",
                },
                {
                    "MARK_SCOPE_OLD": 0.01,
                    "MARK_SCOPE_NEW": 0.02,
                    "MARK_SCOPE_GUIDE": 0.3,
                },
            )

            payload = self._search_v2_view(
                project,
                db_root,
                model,
                scopes=("files", "files-docs"),
            )

            self.assertTrue(payload.get("ok"), payload)
            files = self._scope_file_results(payload, "files")
            docs = self._scope_file_results(payload, "files-docs")
            all_paths = [item["path"] for item in files + docs]
            self.assertEqual(model.query_encode_count, 1, payload)
            self.assertNotIn("src/move.rs", all_paths, payload)
            self.assertEqual(all_paths.count("docs/move.md"), 1, payload)
            moved = next(item for item in docs if item["path"] == "docs/move.md")
            self.assertIn("MARK_SCOPE_NEW", moved["description"])
            self.assertNotIn("MARK_SCOPE_OLD", json.dumps(payload))

    def test_search_multi_encodes_query_once_across_scopes(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            project = self._seed_file_scopes(base, db_root)

            real_model = runner._FakeEmbeddingModel()
            counting = mock.MagicMock()
            counting.encode.side_effect = real_model.encode
            with mock.patch.object(
                runner, "_get_embedding_model", return_value=counting
            ):
                payload = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=WORKTREE_HASH,
                    project_root=str(project),
                    query="alpha search",
                    n_results=5,
                    scopes=["files", "files-docs"],
                    db_root=db_root,
                )
            self.assertTrue(payload.get("ok"), payload)
            self.assertEqual(
                counting.encode.call_count,
                1,
                "search-multi must encode the query once and reuse the "
                f"embedding across scopes (AS-2), calls: {counting.encode.call_args_list}",
            )

    def test_model_cache_reuses_each_revision_after_scope_switches(self):
        now = [100.0]
        download = mock.Mock(side_effect=AssertionError("interactive work must not prefetch"))

        def load(*_args, **_kwargs):
            now[0] += 2.5
            return runner._FakeEmbeddingModel()

        constructor = mock.Mock(side_effect=load)
        with mock.patch.dict(os.environ, {"GWT_INDEX_FAKE_EMBEDDING": "0"}), \
                mock.patch.dict("sys.modules", {
                    "sentence_transformers": mock.Mock(SentenceTransformer=constructor),
                    "huggingface_hub": types.SimpleNamespace(hf_hub_download=download),
                }), \
                mock.patch.object(runner, "_model_load_clock", lambda: now[0]), \
                mock.patch.object(runner, "_MODEL_LOAD_MS", 0), \
                mock.patch.object(runner, "_SEARCH_WORKER_QOS", "interactive", create=True):
            models, load_times = [], []
            for revision in (None, runner.FILE_INDEX_V2_MODEL_REVISION) * 2:
                before = runner._MODEL_LOAD_MS
                models.append(runner._get_embedding_model(revision))
                load_times.append(runner._MODEL_LOAD_MS - before)
            self.assertEqual(load_times, [2500, 2500, 0, 0])
            self.assertIs(models[0], models[2])
            self.assertIs(models[1], models[3])
            self.assertIsNot(models[0], models[1])
            self.assertEqual(constructor.call_count, 2)
            self.assertEqual(constructor.call_args_list, [
                mock.call(runner.FILE_INDEX_V2_MODEL_ID, local_files_only=True),
                mock.call(runner.FILE_INDEX_V2_MODEL_ID, revision=runner.FILE_INDEX_V2_MODEL_REVISION,
                          local_files_only=True),
            ])
            download.assert_not_called()

    def test_cold_search_downloads_only_when_the_local_model_is_missing(self):
        model = object()
        constructor = mock.Mock(side_effect=[OSError("model not cached"), model])
        with mock.patch.dict(os.environ, GWT_INDEX_FAKE_EMBEDDING="0"), \
                mock.patch.dict(sys.modules, {
                    "sentence_transformers": types.SimpleNamespace(SentenceTransformer=constructor),
                }), \
                mock.patch.object(runner, "_MODEL_CACHE", {}), \
                mock.patch.object(runner, "_SEARCH_WORKER_QOS", "interactive"):
            self.assertIs(runner._get_embedding_model(), model)
            self.assertIs(runner._get_embedding_model(), model)
        self.assertEqual(constructor.call_args_list, [
            mock.call(runner.FILE_INDEX_V2_MODEL_ID, local_files_only=True),
            mock.call(runner.FILE_INDEX_V2_MODEL_ID),
        ])

    def test_background_default_snapshot_reuses_the_pinned_graph_in_either_order(self):
        pin = runner.FILE_INDEX_V2_MODEL_REVISION
        snapshot = Path(self._coord_tmp.name) / "models--intfloat--multilingual-e5-base" / "snapshots" / pin / "modules.json"
        for order in ((None, pin, None, pin), (pin, None, pin, None)):
            with self.subTest(order=order):
                constructor = mock.Mock(return_value=object())
                download = mock.Mock(return_value=str(snapshot))
                with mock.patch.dict(os.environ, GWT_INDEX_FAKE_EMBEDDING="0", SENTENCE_TRANSFORMERS_HOME="model-cache"), \
                        mock.patch.dict(sys.modules, {
                            "sentence_transformers": types.SimpleNamespace(SentenceTransformer=constructor),
                            "huggingface_hub": types.SimpleNamespace(hf_hub_download=download),
                        }), \
                        mock.patch.object(runner, "_MODEL_CACHE", {}), \
                        mock.patch.object(runner, "_SEARCH_WORKER_QOS", "background"), \
                        mock.patch.object(runner.Path, "exists", return_value=False):
                    models = [runner._get_embedding_model(revision) for revision in order]
                    self.assertTrue(all(model is models[0] for model in models))
                    self.assertEqual(set(runner._MODEL_CACHE), {None, pin})
                constructor.assert_called_once_with(runner.FILE_INDEX_V2_MODEL_ID, revision=pin)
                download.assert_called_once_with(
                    runner.FILE_INDEX_V2_MODEL_ID, filename="modules.json", subfolder=".",
                    revision=None, library_name="sentence-transformers", token=None,
                    cache_dir="model-cache", local_files_only=False,
                )

    def test_background_default_snapshot_falls_back_without_alias_on_uncertain_selection(self):
        pin = runner.FILE_INDEX_V2_MODEL_REVISION
        repository = Path(self._coord_tmp.name) / "models--intfloat--multilingual-e5-base"
        cases = (
            (repository / "snapshots" / ("f" * 40) / "modules.json", False, True),
            (repository / "snapshots" / "main" / "modules.json", False, True),
            (repository.parent / "other-model" / "snapshots" / pin / "modules.json", False, True),
            (OSError("offline cache miss"), False, True),
            (None, False, False),  # Older SDK without the public download API.
            (repository / "snapshots" / pin / "modules.json", True, True),
        )
        for selection, local, available in cases:
            with self.subTest(selection=selection, local=local):
                constructor = mock.Mock(return_value=object())
                download = mock.Mock(side_effect=selection) if isinstance(selection, Exception) else mock.Mock(return_value=str(selection))
                hub = types.SimpleNamespace(hf_hub_download=download) if available else types.SimpleNamespace()
                with mock.patch.dict(os.environ, GWT_INDEX_FAKE_EMBEDDING="0"), \
                        mock.patch.dict(sys.modules, {
                            "sentence_transformers": types.SimpleNamespace(SentenceTransformer=constructor),
                            "huggingface_hub": hub,
                        }), \
                        mock.patch.object(runner, "_MODEL_CACHE", {}), \
                        mock.patch.object(runner, "_SEARCH_WORKER_QOS", "background"), \
                        mock.patch.object(runner.Path, "exists", return_value=local):
                    runner._get_embedding_model(pin)
                    runner._get_embedding_model()
                    self.assertEqual(set(runner._MODEL_CACHE), {None})
                self.assertEqual(constructor.call_args_list, [
                    mock.call(runner.FILE_INDEX_V2_MODEL_ID, revision=pin),
                    mock.call(runner.FILE_INDEX_V2_MODEL_ID),
                ])
                self.assertEqual(download.call_count, int(available and not local))

    def test_background_snapshot_constructor_failure_is_not_retried_as_default(self):
        pin = runner.FILE_INDEX_V2_MODEL_REVISION
        snapshot = Path(self._coord_tmp.name) / "models--intfloat--multilingual-e5-base" / "snapshots" / pin / "modules.json"
        constructor = mock.Mock(side_effect=RuntimeError("model load failed"))
        with mock.patch.dict(os.environ, GWT_INDEX_FAKE_EMBEDDING="0"), \
                mock.patch.dict(sys.modules, {
                    "sentence_transformers": types.SimpleNamespace(SentenceTransformer=constructor),
                    "huggingface_hub": types.SimpleNamespace(hf_hub_download=mock.Mock(return_value=str(snapshot))),
                }), \
                mock.patch.object(runner, "_MODEL_CACHE", {}), \
                mock.patch.object(runner, "_SEARCH_WORKER_QOS", "background"), \
                mock.patch.object(runner.Path, "exists", return_value=False):
            with self.assertRaisesRegex(RuntimeError, "model load failed"):
                runner._get_embedding_model()
            self.assertEqual(runner._MODEL_CACHE, {})
        constructor.assert_called_once_with(runner.FILE_INDEX_V2_MODEL_ID, revision=pin)

    def test_background_worker_releases_old_revision_before_constructing_the_next(self):
        references = []
        revisions = []
        pin = runner.FILE_INDEX_V2_MODEL_REVISION
        snapshot = Path(self._coord_tmp.name) / "models--intfloat--multilingual-e5-base" / "snapshots" / pin / "modules.json"

        class Model:
            def __init__(self):
                self.cycle = self  # Model graphs can require collection after cache eviction.

        def construct(_model_id, **kwargs):
            self.assertTrue(all(reference() is None for reference in references),
                            "release the prior model before allocating its replacement")
            model = Model()
            references.append(weakref.ref(model))
            revisions.append(kwargs.get("revision"))
            return model

        with mock.patch.dict(os.environ, {"GWT_INDEX_FAKE_EMBEDDING": "0"}), \
                mock.patch.dict(sys.modules, {
                    "sentence_transformers": mock.Mock(SentenceTransformer=construct),
                    "huggingface_hub": types.SimpleNamespace(hf_hub_download=mock.Mock(return_value=str(snapshot))),
                }), \
                mock.patch.object(runner, "_SEARCH_WORKER_QOS", "background", create=True), \
                mock.patch.object(runner.Path, "exists", return_value=False):
            for revision in (None, pin, "e" * 40, None):
                model = runner._get_embedding_model(revision)
                self.assertIs(runner._get_embedding_model(revision), model)
                del model
            self.assertEqual(revisions, [pin, "e" * 40, pin])

    def test_search_multi_reports_model_load_time_for_the_cold_warm_split(self):
        """Report each request's load cost, excluding prior warm worker requests.
        A deterministic clock stands in
        for the wall clock: loading the model advances it by exactly 2.5 s."""
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            project = self._seed_file_scopes(base, db_root)

            now = [100.0]

            class _SlowLoadingTransformer(runner._FakeEmbeddingModel):
                def __init__(self, *_args, **_kwargs):
                    now[0] += 2.5

            fake_module = mock.MagicMock(SentenceTransformer=_SlowLoadingTransformer)
            with mock.patch.dict(
                os.environ, {"GWT_INDEX_FAKE_EMBEDDING": "0"}
            ), mock.patch.dict(
                "sys.modules", {"sentence_transformers": fake_module}
            ), mock.patch.object(
                runner, "_model_load_clock", lambda: now[0]
            ), mock.patch.object(
                runner, "_MODEL_LOAD_MS", 0
            ):
                runner._MODEL_CACHE = None
                payload = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=WORKTREE_HASH,
                    project_root=str(project),
                    query="alpha search",
                    n_results=5,
                    scopes=["files", "files-docs"],
                    db_root=db_root,
                )
                warm = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=WORKTREE_HASH,
                    project_root=str(project),
                    query="alpha documentation",
                    n_results=5,
                    scopes=["files", "files-docs"],
                    db_root=db_root,
                )
            self.assertTrue(payload.get("ok"), payload)
            self.assertEqual(payload.get("model_load_ms"), 2500, payload)
            self.assertEqual(warm.get("model_load_ms"), 0, warm)
            for measured in (payload, warm):
                phases = measured["timings_ms"]
                self.assertEqual(set(phases), {
                    "index_read", "model_load", "query_encode", "query", "assemble",
                    "verify_members",
                })
                self.assertEqual(phases["model_load"], measured["model_load_ms"])
                self.assertEqual(phases["verify_members"], 0)
                self.assertTrue(all(value >= 0 for value in phases.values()), phases)

    def test_search_multi_reports_issue_member_verification_time(self):
        """Issue #8112 AC-1: the per-search re-read of every Issue member is
        reported as its own phase, per request rather than per worker."""
        now = [50.0]

        class _SlowPool:
            def get(self, ids, include):
                now[0] += 1.5
                return {"ids": [], "documents": [], "metadatas": []}

        def search(*_args, **_kwargs):
            runner._verified_issue_members(_SlowPool(), {"issue:1": "record-1"})
            return {"issueResults": []}

        with mock.patch.object(
            runner, "_verify_members_clock", lambda: now[0]
        ), mock.patch.object(
            runner, "_classify_scope_for_search", return_value=("fresh", {})
        ), mock.patch.object(runner, "_search_scope_collection", side_effect=search):
            payloads = [
                runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=None,
                    project_root=None,
                    query="alpha",
                    n_results=5,
                    scopes=["issues"],
                )
                for _ in range(2)
            ]
        for payload in payloads:
            self.assertTrue(payload.get("ok"), payload)
            # The phase is a difference of a float accumulated across the
            # process, so earlier re-reads leave a rounding error behind.
            self.assertAlmostEqual(
                payload["timings_ms"]["verify_members"], 1500, places=6, msg=payload)

    def test_search_multi_dispatch_forwards_explicit_file_index_protocol(self):
        args = argparse.Namespace(
            repo_hash=REPO_HASH,
            worktree_hash=WORKTREE_HASH,
            db_root="",
            project_root="/fixture/project",
            query="alpha beta",
            n_results=3,
            scopes="issues,files",
            match_mode="all_terms",
            file_index_protocol="v2",
        )
        with mock.patch.object(
            runner,
            "action_search_multi_v2",
            return_value={"ok": True, "scope_results": {}},
        ) as search, mock.patch.object(runner, "emit") as emit:
            exit_code = runner._dispatch_v2("search-multi", args)

        self.assertEqual(exit_code, 0)
        search.assert_called_once_with(
            repo_hash=REPO_HASH,
            worktree_hash=WORKTREE_HASH,
            project_root="/fixture/project",
            query="alpha beta",
            n_results=3,
            scopes=["issues", "files"],
            match_mode="all_terms",
            db_root=None,
            file_index_protocol="v2",
        )
        emit.assert_called_once_with({"ok": True, "scope_results": {}})

    def test_search_multi_accepts_real_model_numpy_float32_query_embedding(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            project = self._seed_file_scopes(base, db_root)
            fake_model = runner._FakeEmbeddingModel()
            numpy_model = mock.MagicMock()
            numpy_model.encode.side_effect = lambda values: numpy.asarray(
                fake_model.encode(values), dtype=numpy.float32
            )

            with mock.patch.object(
                runner, "_get_embedding_model", return_value=numpy_model
            ):
                payload = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=WORKTREE_HASH,
                    project_root=str(project),
                    query="alpha search",
                    n_results=5,
                    scopes=["files", "files-docs"],
                    db_root=db_root,
                )

            self.assertTrue(
                payload.get("ok"),
                "a healthy store must remain searchable when the real E5 model "
                f"returns NumPy float32 scalars: {payload}",
            )
            self.assertEqual(payload["scopes"]["files"]["state"], "fresh")
            self.assertEqual(payload["scopes"]["files-docs"]["state"], "fresh")

    def test_search_multi_reports_healthy_query_failure_without_corrupt_state(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            project = self._seed_file_scopes(base, db_root)

            with mock.patch.object(
                runner,
                "_search_scope_collection",
                side_effect=TypeError(
                    "private-vector=[0.123456789," + ("9" * 2048) + "]"
                ),
            ):
                payload = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=WORKTREE_HASH,
                    project_root=str(project),
                    query="alpha search",
                    n_results=5,
                    scopes=["files"],
                    db_root=db_root,
                )

            self.assertFalse(payload.get("ok"), payload)
            self.assertEqual(payload.get("error_code"), "SEARCH_FAILED", payload)
            self.assertIs(payload.get("retryable"), False, payload)
            self.assertEqual(payload.get("affected_scopes"), ["files"], payload)
            self.assertLessEqual(len((payload.get("error") or "").encode()), 512)
            self.assertNotIn("private-vector", json.dumps(payload))
            self.assertNotIn("scopes", payload)
            self.assertNotIn("scope_results", payload)

    def test_unreadable_board_ann_is_unhealthy_without_blocking_issue_search(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, HOME=tmp):
            base = Path(tmp)
            db_root = base / "index"
            self._write_cached_issue(base, 7493, "Available search result")
            self.assertTrue(runner.action_index_issues_v2(
                REPO_HASH, str(base), db_root=db_root)["ok"])
            board_entries = [{"id": "board-7493", "body": "Broken ANN graph"}]
            with mock.patch.object(runner, "_load_board_documents", return_value=(board_entries, [])):
                self.assertTrue(runner.action_index_board_v2(
                    REPO_HASH, str(base), db_root=db_root)["ok"])
                open_collection = runner._open_chroma_collection

                def open_with_unreadable_ann(path, name):
                    client, collection = open_collection(path, name)
                    if name == runner.V2_BOARD_COLLECTION:
                        self.assertEqual(collection.count(), 1)
                        collection = mock.Mock(wraps=collection)
                        collection.query.side_effect = RuntimeError("Error loading hnsw index")
                    return client, collection

                with mock.patch.object(runner, "_open_chroma_collection", open_with_unreadable_ann):
                    with mock.patch.object(runner, "_get_embedding_model", side_effect=AssertionError("health must not load a model")):
                        health = runner._scope_status_v2(REPO_HASH, None, "board", db_root)
                    self.assertFalse(health["healthy"], health)
                    self.assertTrue(health["repair_required"], health)
                    payload = runner.action_search_multi_v2(
                        REPO_HASH, None, str(base), "Available search result", 5,
                        ["board", "issues"], db_root=db_root)
                self.assertTrue(payload["ok"], payload)
                self.assertEqual(payload["scopes"]["board"]["state"], "corrupt")
                self.assertEqual(payload["scopes"]["board"]["reason"], health["reason"])
                self.assertNotIn("board", payload["scope_results"])
                self.assertEqual(payload["issueResults"][0]["number"], 7493)

    def test_search_multi_reports_query_encoding_failure_without_runtime_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            project = self._seed_file_scopes(base, db_root)

            with mock.patch.object(
                runner.E5EmbeddingFunction,
                "embed_query",
                side_effect=ValueError("model emitted a non-finite embedding"),
            ):
                payload = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=WORKTREE_HASH,
                    project_root=str(project),
                    query="alpha search",
                    n_results=5,
                    scopes=["files", "files-docs"],
                    db_root=db_root,
                )

            self.assertFalse(payload.get("ok"), payload)
            self.assertEqual(payload.get("error_code"), "SEARCH_FAILED", payload)
            self.assertIs(payload.get("retryable"), False, payload)
            self.assertEqual(
                payload.get("affected_scopes"), ["files", "files-docs"], payload
            )
            self.assertLessEqual(len((payload.get("error") or "").encode()), 512)
            self.assertNotIn("non-finite", json.dumps(payload))

    def test_search_multi_classifies_missing_and_corrupt_scopes(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            project = self._seed_file_scopes(base, db_root)
            # Corrupt the files-docs store; leave files healthy; query a
            # third scope that was never built (issues) as missing.
            docs_db = runner.resolve_db_path(
                REPO_HASH, WORKTREE_HASH, "files-docs", db_root=db_root
            )
            docs_store = runner.resolve_active_store(docs_db)
            (docs_store / "chroma.sqlite3").write_bytes(b"corrupt-not-a-database")

            payload = runner.action_search_multi_v2(
                repo_hash=REPO_HASH,
                worktree_hash=WORKTREE_HASH,
                project_root=str(project),
                query="alpha search",
                n_results=5,
                scopes=["issues", "files", "files-docs"],
                db_root=db_root,
            )

            self.assertTrue(
                payload.get("ok"),
                f"classification must not fail the whole batch: {payload}",
            )
            scopes = payload.get("scopes") or {}
            self.assertEqual(
                scopes.get("issues", {}).get("state"),
                "missing",
                f"never-built scope must classify as missing: {payload}",
            )
            self.assertEqual(
                scopes.get("files", {}).get("state"),
                "fresh",
                f"healthy scope must classify as fresh: {payload}",
            )
            self.assertEqual(
                scopes.get("files-docs", {}).get("state"),
                "corrupt",
                f"unreadable store must classify as corrupt, not silent-empty: {payload}",
            )

    def test_search_multi_serves_issue_results_when_source_cache_outgrows_index(self):
        """Issue #4132: an `issue.create` / `issue.comment` write is drift, not corruption.

        The built collection still agrees with its own manifest and is fully
        searchable; it merely trails the Issue cache by the documents that
        landed after the last build. Classifying that as `corrupt` made every
        `gwt-search` preflight fail with `INDEX_NOT_READY` until the next
        rebuild, which the very next Issue write broke again.
        """
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            self._write_cached_issue(base, 1, "First issue about alpha search")

            with mock.patch.dict(os.environ, {"HOME": str(base)}, clear=False):
                result = runner.action_index_issues_v2(
                    repo_hash=REPO_HASH,
                    project_root=str(base),
                    db_root=db_root,
                    respect_ttl=False,
                )
                self.assertTrue(result.get("ok"), result)
                self._write_cached_issue(base, 2, "Second issue about alpha search")

                payload = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=None,
                    project_root=str(base),
                    query="alpha search",
                    n_results=5,
                    scopes=["issues"],
                    db_root=db_root,
                )

            self.assertTrue(payload.get("ok"), payload)
            self.assertEqual(
                payload.get("scopes", {}).get("issues", {}).get("state"),
                "stale",
                f"source-cache drift must classify as stale, not corrupt: {payload}",
            )
            self.assertIn("issues", payload.get("stale_scopes") or [], payload)
            self.assertTrue(
                payload.get("issueResults"),
                f"the last verified index must keep answering: {payload}",
            )

    def test_search_multi_keeps_issue_scope_corrupt_when_store_contradicts_meta(self):
        """A collection that disagrees with its own manifest is still corrupt."""
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            self._write_cached_issue(base, 1, "First issue about alpha search")

            with mock.patch.dict(os.environ, {"HOME": str(base)}, clear=False):
                result = runner.action_index_issues_v2(
                    repo_hash=REPO_HASH,
                    project_root=str(base),
                    db_root=db_root,
                    respect_ttl=False,
                )
                self.assertTrue(result.get("ok"), result)

                # The manifest claims more documents than the store holds:
                # the built artifact contradicts itself and cannot be trusted.
                meta_path = db_root / REPO_HASH / "issues" / "meta.json"
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
                meta["document_count"] = meta["document_count"] + 5
                meta_path.write_text(json.dumps(meta), encoding="utf-8")

                payload = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=None,
                    project_root=str(base),
                    query="alpha search",
                    n_results=5,
                    scopes=["issues"],
                    db_root=db_root,
                )

            self.assertTrue(payload.get("ok"), payload)
            self.assertEqual(
                payload.get("scopes", {}).get("issues"),
                {"state": "corrupt", "reason": "count_mismatch"},
                payload,
            )
            self.assertNotIn("issues", payload.get("stale_scopes") or [], payload)
            self.assertNotIn("issueResults", payload, payload)
            self.assertFalse(payload.get("scope_results"), payload)

    def test_search_multi_marks_ttl_expired_issues_scope_stale(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            self._write_cached_issue(base, 1, "First issue about alpha search")

            with mock.patch.dict(os.environ, {"HOME": str(base)}, clear=False):
                result = runner.action_index_issues_v2(
                    repo_hash=REPO_HASH,
                    project_root=str(base),
                    db_root=db_root,
                    respect_ttl=False,
                )
                self.assertTrue(result.get("ok"), result)

                # Age the index past its TTL: healthy store, stale freshness.
                meta_path = db_root / REPO_HASH / "issues" / "meta.json"
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
                stale_at = datetime.datetime.now(
                    datetime.timezone.utc
                ) - datetime.timedelta(hours=1)
                meta["last_full_refresh"] = stale_at.isoformat()
                meta_path.write_text(json.dumps(meta), encoding="utf-8")

                payload = runner.action_search_multi_v2(
                    repo_hash=REPO_HASH,
                    worktree_hash=None,
                    project_root=str(base),
                    query="alpha search",
                    n_results=5,
                    scopes=["issues"],
                    db_root=db_root,
                )

            self.assertTrue(payload.get("ok"), payload)
            scopes = payload.get("scopes") or {}
            self.assertEqual(
                scopes.get("issues", {}).get("state"),
                "stale",
                f"TTL-expired healthy scope must classify as stale: {payload}",
            )
            self.assertIn(
                "issues",
                payload.get("stale_scopes") or [],
                f"stale scopes must be listed additively (FR-387): {payload}",
            )
            self.assertTrue(
                payload.get("issueResults"),
                f"stale scopes still serve verified results (FR-387): {payload}",
            )

    def test_v2_view_verifier_rejects_checksum_descriptor_manifest_and_count_mismatch(self):
        """FR-409/FR-412: prepublish closure verification rejects mixed pairs.

        This deliberately stops at view selection. Overlay/base query merge,
        ranking, and bounded backfill are owned by T-IDX-428; active/previous/
        legacy fallback and classification are owned by T-IDX-430.
        """
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            db_root = base / "index"
            project = base / "project"
            (project / "src").mkdir(parents=True)
            (project / "docs").mkdir()
            (project / "src" / "alpha.rs").write_text(
                "//! alpha implementation\nfn alpha() {}\n", encoding="utf-8"
            )
            (project / "docs" / "guide.md").write_text(
                "# Alpha guide\n", encoding="utf-8"
            )
            git_env = os.environ.copy()
            git_env["GIT_CONFIG_NOSYSTEM"] = "1"
            git_env["GIT_CONFIG_GLOBAL"] = os.devnull
            git_env["GIT_ATTR_NOSYSTEM"] = "1"
            for key in (
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_INDEX_FILE",
                "GIT_COMMON_DIR",
                "GIT_OBJECT_DIRECTORY",
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                "GIT_NAMESPACE",
                "GIT_PREFIX",
                "GIT_CONFIG_PARAMETERS",
                "GIT_CONFIG_SYSTEM",
            ):
                git_env.pop(key, None)
            for key in list(git_env):
                if (
                    key == "GIT_CONFIG_COUNT"
                    or key.startswith("GIT_CONFIG_KEY_")
                    or key.startswith("GIT_CONFIG_VALUE_")
                ):
                    git_env.pop(key)
            git_commands = (
                ["git", "init", "--quiet", str(project)],
                [
                    "git",
                    "-C",
                    str(project),
                    "symbolic-ref",
                    "HEAD",
                    "refs/heads/develop",
                ],
                ["git", "-C", str(project), "add", "."],
                [
                    "git",
                    "-C",
                    str(project),
                    "-c",
                    "user.name=gwt tests",
                    "-c",
                    "user.email=gwt-tests@example.invalid",
                    "commit",
                    "--quiet",
                    "-m",
                    "canonical view fixture",
                ],
            )
            for command in git_commands:
                try:
                    completed = subprocess.run(
                        command,
                        check=False,
                        capture_output=True,
                        text=True,
                        env=git_env,
                        timeout=30,
                    )
                except subprocess.TimeoutExpired as error:
                    self.fail(f"git fixture command timed out: {error}")
                self.assertEqual(
                    completed.returncode,
                    0,
                    f"{' '.join(command)} failed\n{completed.stderr}",
                )
            result = runner.action_index_files_v2(
                project_root=str(project),
                repo_hash=REPO_HASH,
                worktree_hash=WORKTREE_HASH,
                mode="full",
                db_root=db_root,
                scope="files",
                file_index_protocol="v2",
            )
            self.assertTrue(result.get("ok"), result)

            v2_root = runner.resolve_file_index_v2_root(REPO_HASH, db_root=db_root)
            worktree_root = v2_root / "worktrees" / WORKTREE_HASH
            head_path = worktree_root / "head.json"
            self.assertTrue(head_path.is_file(), "v2 build must publish a view head")
            head = json.loads(head_path.read_text(encoding="utf-8"))
            view_id = head.get("active_view_id")
            self.assertIsInstance(view_id, str, head)
            head_payload = {
                "schema_version": head["schema_version"],
                "active_view_id": head["active_view_id"],
                "previous_view_id": head["previous_view_id"],
                "sequence": head["sequence"],
            }
            expected_head_checksum = runner._sha256_json(head_payload)
            self.assertEqual(head.get("checksum"), expected_head_checksum)
            view_dir = worktree_root / "views" / view_id
            view_descriptor_path = view_dir / "descriptor.json"
            view = json.loads(view_descriptor_path.read_text(encoding="utf-8"))
            self.assertRegex(view.get("descriptor_checksum") or "", r"^[0-9a-f]{64}$")
            base_dir = runner.resolve_file_index_v2_base_dir(
                REPO_HASH, view["base_generation_id"], db_root=db_root
            )
            overlay_dir = runner.resolve_file_index_v2_overlay_dir(
                REPO_HASH,
                WORKTREE_HASH,
                view["overlay_generation_id"],
                db_root=db_root,
            )
            verify = getattr(runner, "_verify_file_index_v2_view", None)
            self.assertTrue(
                callable(verify),
                "T-IDX-427 requires a prepublish Worktree View closure verifier",
            )
            self.assertTrue(
                verify(view_dir),
                "the freshly published active view must verify before mutation",
            )

            mutation_cases = {
                "view descriptor checksum": (
                    view_descriptor_path,
                    lambda payload: payload.update(
                        {"overlay_generation_id": "different-overlay"}
                    ),
                ),
                "overlay descriptor pair": (
                    overlay_dir / "descriptor.json",
                    lambda payload: payload.update(
                        {"base_generation_id": "different-base"}
                    ),
                ),
                "base manifest digest": (
                    base_dir / "manifest.json",
                    lambda payload: payload["entries"].append(
                        dict(payload["entries"][0], path="src/phantom.rs")
                    ),
                ),
                "overlay manifest digest": (
                    overlay_dir / "manifest.json",
                    lambda payload: payload["entries"].append(
                        {"path": "src/overlay-phantom.rs"}
                    ),
                ),
                "base physical count": (
                    base_dir / "descriptor.json",
                    lambda payload: payload["document_counts"].update(
                        {"files": payload["document_counts"]["files"] + 1}
                    ),
                ),
            }
            for label, (path, mutate) in mutation_cases.items():
                with self.subTest(label=label):
                    original = path.read_bytes()
                    try:
                        payload = json.loads(original.decode("utf-8"))
                        mutate(payload)
                        path.write_text(
                            json.dumps(
                                payload,
                                sort_keys=True,
                                separators=(",", ":"),
                                ensure_ascii=True,
                            ),
                            encoding="utf-8",
                        )
                        self.assertFalse(
                            verify(view_dir),
                            f"{label} mismatch must reject the complete view",
                        )
                    finally:
                        path.write_bytes(original)

            base_manifest_path = base_dir / "manifest.json"
            base_descriptor_path = base_dir / "descriptor.json"
            original_manifest = base_manifest_path.read_bytes()
            original_descriptor = base_descriptor_path.read_bytes()

            def write_coherent_manifest_pair(manifest: dict, descriptor: dict) -> None:
                descriptor["manifest_digest"] = runner._sha256_json(
                    manifest["entries"]
                )
                base_manifest_path.write_text(
                    json.dumps(
                        manifest,
                        sort_keys=True,
                        separators=(",", ":"),
                        ensure_ascii=True,
                    ),
                    encoding="utf-8",
                )
                base_descriptor_path.write_text(
                    json.dumps(
                        descriptor,
                        sort_keys=True,
                        separators=(",", ":"),
                        ensure_ascii=True,
                    ),
                    encoding="utf-8",
                )

            for label, field, replacement in (
                (
                    "content-addressed generation id",
                    "cas_key",
                    "c" * 64,
                ),
                (
                    "visible source snapshot id",
                    "source_digest",
                    "d" * 64,
                ),
            ):
                with self.subTest(label=label):
                    try:
                        manifest = json.loads(original_manifest.decode("utf-8"))
                        descriptor = json.loads(original_descriptor.decode("utf-8"))
                        manifest["entries"][0][field] = replacement
                        write_coherent_manifest_pair(manifest, descriptor)
                        self.assertFalse(
                            verify(view_dir),
                            f"{label} must be recomputed from the canonical manifest",
                        )
                    finally:
                        base_manifest_path.write_bytes(original_manifest)
                        base_descriptor_path.write_bytes(original_descriptor)


class SearchWorkerTests(unittest.TestCase):
    def test_model_load_failure_never_leaves_worker_warming(self):
        with tempfile.TemporaryDirectory() as tmp:
            endpoint = Path(tmp) / "endpoint.json"
            endpoint.write_text(json.dumps({"pid": os.getpid(), "model_state": "cold"}))
            with mock.patch.object(runner, "_SEARCH_WORKER_ENDPOINT", endpoint), \
                 mock.patch.object(runner, "_MODEL_CACHE", None), \
                 mock.patch.dict(os.environ, GWT_INDEX_FAKE_EMBEDDING="1"), \
                 mock.patch.object(runner, "_FakeEmbeddingModel", side_effect=RuntimeError("load failed")):
                with self.assertRaisesRegex(RuntimeError, "load failed"):
                    runner._get_embedding_model()
                self.assertEqual(json.loads(endpoint.read_text())["model_state"], "cold")

    def test_worker_retains_repo_generation_clients_and_closes_replaced_stores(self):
        fake_chroma = mock.Mock()
        clients = [mock.Mock() for _ in range(5)]
        fake_chroma.PersistentClient.side_effect = clients
        with tempfile.TemporaryDirectory() as tmp, \
             mock.patch.dict(sys.modules, {"chromadb": fake_chroma}):
            root = Path(tmp)
            first = root / "issues.gen" / "gen-first"
            second = root / "issues.gen" / "gen-second"
            first.mkdir(parents=True)
            second.mkdir()
            with runner._search_worker_read_clients():
                pair = runner._open_chroma_collection(first, runner.V2_ISSUES_COLLECTION)
                runner._close_chroma_client(pair[0])
                self.assertEqual(
                    runner._open_chroma_collection(first, runner.V2_ISSUES_COLLECTION), pair
                )
                self.assertEqual(fake_chroma.PersistentClient.call_count, 1)
                clients[0].close.assert_not_called()
                replacement = runner._open_chroma_collection(
                    second, runner.V2_ISSUES_COLLECTION
                )
                clients[0].close.assert_called_once()
                runner._close_chroma_client(replacement[0])
                clients[1].close.assert_not_called()
                for store, collection in (
                    (root / "memory", runner.V2_MEMORY_COLLECTION),
                    (root / "file-index-v2" / "bases" / "base" / "store",
                     runner.V2_FILES_CODE_COLLECTION),
                ):
                    client, _ = runner._open_chroma_collection(store, collection)
                    runner._close_chroma_client(client)
                    client.close.assert_called_once()
            clients[1].close.assert_called_once()
            direct, _ = runner._open_chroma_collection(second, runner.V2_ISSUES_COLLECTION)
            runner._close_chroma_client(direct)
            direct.close.assert_called_once()

    def test_worker_retained_generation_clients_have_a_finite_limit(self):
        fake_chroma = mock.Mock()
        clients = [mock.Mock() for _ in range(3)]
        fake_chroma.PersistentClient.side_effect = clients
        with tempfile.TemporaryDirectory() as tmp, \
             mock.patch.dict(sys.modules, {"chromadb": fake_chroma}), \
             mock.patch.object(runner, "SEARCH_WORKER_READ_CLIENT_LIMIT", 2):
            with runner._search_worker_read_clients():
                for index in range(3):
                    store = Path(tmp) / str(index) / "issues.gen" / "gen-active"
                    store.mkdir(parents=True)
                    client, _ = runner._open_chroma_collection(
                        store, runner.V2_ISSUES_COLLECTION
                    )
                    runner._close_chroma_client(client)
                clients[0].close.assert_called_once()
                clients[1].close.assert_not_called()
                clients[2].close.assert_not_called()
            for client in clients:
                client.close.assert_called_once()

    def test_worker_closes_mutable_repo_generation_readers_after_each_request(self):
        fake_chroma = mock.Mock()
        with tempfile.TemporaryDirectory() as tmp, \
             mock.patch.dict(sys.modules, {"chromadb": fake_chroma}):
            for store, name in (
                (Path(tmp) / "memory.gen" / "gen-active", runner.V2_MEMORY_COLLECTION),
                (runner._issue_record_pool(Path(tmp) / "issues"), runner.V2_ISSUES_COLLECTION),
            ):
                store.mkdir(parents=True)
                fake_chroma.reset_mock()
                with runner._search_worker_read_clients():
                    client, _ = runner._open_chroma_collection(store, name)
                    runner._close_chroma_client(client)
                    client.close.assert_called_once()

    def test_worker_transport_failure_remains_retryable(self):
        for action, code in (("search-multi", "SEARCH_UNAVAILABLE"), ("index-issues", "RUNTIME_ERROR")):
            with self.subTest(action=action):
                args = argparse.Namespace(action=action, qos=None, project_root="owned-project",
                                          repo_hash=REPO_HASH, query="alpha")
                with mock.patch.object(runner, "parse_args", return_value=args), \
                     mock.patch.object(runner, "configure_qos_threads"), \
                     mock.patch.object(runner, "_search_worker_request", side_effect=ConnectionError("gone")) as request, \
                     mock.patch.object(runner, "_dispatch_v2") as fallback, \
                     mock.patch.object(runner, "emit") as emit:
                    self.assertEqual(runner.main(), 1)
                request.assert_called_once_with(args)
                fallback.assert_not_called()
                payload = emit.call_args.args[0]
                self.assertEqual(payload["error_code"], code)
                self.assertTrue(payload["retryable"])

    def test_background_worker_reuses_issue_and_file_builds_with_fresh_deadlines(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            project = base / "project"
            project.mkdir()
            cache = base / ".gwt/cache/issues" / REPO_HASH
            for number in (1, 2):
                issue = cache / str(number)
                issue.mkdir(parents=True)
                (issue / "meta.json").write_text(json.dumps({
                    "number": number, "title": f"Issue {number}", "labels": [],
                    "state": "open", "updated_at": "2026-11-12T00:00:00Z"}))
                (issue / "body.md").write_text(f"original {number}")
            revision = cache / "source-revision"
            revision.write_text("00000000-0000-4000-8000-000000000001")
            source = project / "worker.rs"
            source.write_text("//! First worker source.\n")
            env = dict(os.environ, HOME=tmp, USERPROFILE=tmp, GWT_INDEX_FAKE_EMBEDDING="1")
            subprocess.run(["git", "init", "--quiet", str(project)], env=env,
                           check=True, capture_output=True, timeout=30)
            common = [sys.executable, str(Path(runner.__file__).resolve()),
                      "--repo-hash", REPO_HASH, "--project-root", str(project),
                      "--worker-dir", str(base / "worker"), "--qos", "background",
                      "--worktree-hash", WORKTREE_HASH, "--file-index-protocol", "v2"]

            def invoke(action="index-issues", context=None):
                request_env = dict(env)
                for key in ("GWT_INDEX_REFRESH_YIELD_AT_MS", "GWT_INDEX_REFRESH_RUN_ID"):
                    request_env.pop(key, None)
                request_env.update(context or {})
                completed = subprocess.run(common + ["--action", action, "--mode", "incremental"],
                                           env=request_env, capture_output=True, text=True, timeout=60)
                self.assertEqual(completed.returncode, 0, completed.stdout + completed.stderr)
                return json.loads(completed.stdout), completed.stderr

            worker_pid = None
            try:
                first, progress = invoke()
                worker_pid = first.get("worker_pid")
                self.assertIsInstance(worker_pid, int, first)
                self.assertEqual(first["newly_embedded"], 2)
                self.assertIn('"phase": "indexing"', progress)
                for number in (1, 2):
                    (cache / str(number) / "body.md").write_text(f"changed {number}")
                    revision.write_text(f"00000000-0000-4000-8000-{number + 1:012}")
                    changed, _ = invoke()
                    self.assertEqual(changed["worker_pid"], worker_pid)
                    self.assertEqual(changed["newly_embedded"], 1)
                unchanged, _ = invoke()
                self.assertEqual(unchanged["newly_embedded"], 0)
                files, _ = invoke("index-files")
                self.assertEqual(files["worker_pid"], worker_pid)
                self.assertEqual(files["computed_embeddings"], 1)
                source.write_text("//! Changed worker source.\n")
                files, _ = invoke("index-files")
                self.assertEqual(files["worker_pid"], worker_pid)
                self.assertEqual(files["computed_embeddings"], 1)
                for number in (1, 2):
                    (cache / str(number) / "body.md").write_text(f"yielded {number}")
                revision.write_text("00000000-0000-4000-8000-000000000004")
                yielded, _ = invoke(context={"GWT_INDEX_REFRESH_YIELD_AT_MS": "0",
                                              "GWT_INDEX_REFRESH_RUN_ID": "first-run"})
                self.assertTrue(yielded["yielded"], yielded)
                self.assertEqual(yielded["worker_pid"], worker_pid)
                resumed, _ = invoke()
                self.assertFalse(resumed.get("yielded"), resumed)
                self.assertEqual(resumed["worker_pid"], worker_pid)
                self.assertEqual(resumed["newly_embedded"], 1)
            finally:
                endpoint = base / "worker/endpoint.json"
                if endpoint.exists():
                    worker_pid = json.loads(endpoint.read_text())["pid"]
                if worker_pid is not None:
                    import signal
                    os.kill(worker_pid, signal.SIGTERM)

    def test_worker_refresh_context_is_scoped_and_progress_frames_can_share_a_packet(self):
        context = {"GWT_INDEX_REFRESH_YIELD_AT_MS": "next-deadline",
                   "GWT_INDEX_REFRESH_RUN_ID": "next-run"}
        original = dict.fromkeys(context, "original")
        with mock.patch.dict(os.environ, original):
            with runner._worker_refresh_environment(context):
                self.assertEqual({key: os.environ.get(key) for key in context}, context)
            self.assertEqual({key: os.environ.get(key) for key in context}, original)
            with runner._worker_refresh_environment({}):
                self.assertTrue(all(key not in os.environ for key in context))
            with self.assertRaisesRegex(RuntimeError, "interrupted"):
                with runner._worker_refresh_environment(context):
                    raise RuntimeError("interrupted")
            self.assertEqual({key: os.environ.get(key) for key in context}, original)
            with self.assertRaises(ValueError):
                with runner._worker_refresh_environment({"PATH": "untrusted"}):
                    self.fail("only refresh context keys may be copied")
            self.assertEqual({key: os.environ.get(key) for key in context}, original)
        receiver, sender = socket.socketpair()
        with receiver, sender:
            sender.sendall(b'{"worker_progress":{"done":1}}\n{"ok":true}\n')
            pending = bytearray()
            self.assertEqual(runner._read_search_worker_message(receiver, pending),
                             {"worker_progress": {"done": 1}})
            self.assertEqual(runner._read_search_worker_message(receiver, pending), {"ok": True})

        connection = mock.MagicMock()
        connection.recv.return_value = b'{"ok":true}\n{"unexpected":true}\n'
        arguments = argparse.Namespace(action="search-multi", qos="interactive", worker_dir="owned-worker")
        with mock.patch.object(runner, "acquire_lock"), mock.patch.object(
            Path, "read_text", return_value='{"port":1234,"token":"owned-test-token"}'
        ), mock.patch.object(runner.socket, "create_connection", return_value=connection):
            with self.assertRaisesRegex(ValueError, "unexpected data after search worker result"):
                runner._search_worker_request(arguments)

    def test_cli_searches_reuse_worker_and_reopen_published_store(self):
        evidence = self._exercise_cli_worker_reuse()
        if os.environ.get("GWT_INDEX_REAL_SEARCH_BENCHMARK") == "1":
            self.assertLessEqual(max(evidence["warm_seconds"]), 2.0)

    @unittest.skipUnless(
        os.environ.get("GWT_INDEX_REAL_SEARCH_BENCHMARK") == "1",
        "requires the opt-in real embedding model",
    )
    def test_real_model_worker_exposes_readiness(self):
        evidence = self._exercise_cli_worker_reuse()
        self.assertIn("warming", evidence["observed_model_states"])

    def _exercise_cli_worker_reuse(self):
        real_model = os.environ.get("GWT_INDEX_REAL_SEARCH_BENCHMARK") == "1"
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            project = base / "project"
            project.mkdir()
            env = dict(os.environ, HOME=tmp, USERPROFILE=tmp,
                       GWT_INDEX_FAKE_EMBEDDING="0" if real_model else "1")
            subprocess.run(["git", "init", "--quiet", str(project)], env=env,
                           check=True, capture_output=True, timeout=30)
            if real_model:
                env["HF_HUB_OFFLINE"] = "1"
                env["HF_HUB_CACHE"] = os.environ.get(
                    "HF_HUB_CACHE", str(Path.home() / ".cache" / "huggingface" / "hub")
                )
            common = [sys.executable, str(Path(runner.__file__).resolve()),
                      "--repo-hash", REPO_HASH, "--project-root", str(project),
                      "--worker-dir", str(base / "worker"),
                      "--worktree-hash", WORKTREE_HASH, "--file-index-protocol", "v2"]
            source = project / "src" / "worker.rs"
            source.parent.mkdir()
            source.write_text("//! Persistent search worker model.\npub fn worker() {}\n",
                              encoding="utf-8")
            memory = base / ".gwt" / "projects" / REPO_HASH / "work-notes" / "memory.md"
            memory.parent.mkdir(parents=True)
            memory.write_text("## 2026-10-15 — alpha worker\n\nPersistent search model.\n",
                              encoding="utf-8")

            def invoke(*args):
                result = subprocess.run(common + list(args), env=env,
                                        capture_output=True, text=True, timeout=60)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                return json.loads(result.stdout.strip().splitlines()[-1])

            invoke("--action", "index-memory")
            cold_started = time.monotonic()
            first_args = ["--action", "search-multi", "--scopes", "memory",
                          "--query", "alpha worker"]
            observed_states = []
            if real_model:
                child = subprocess.Popen(common + first_args, env=env,
                                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                try:
                    deadline = time.monotonic() + 60
                    while child.poll() is None and time.monotonic() < deadline:
                        try:
                            state = json.loads((base / "worker" / "endpoint.json").read_text())["model_state"]
                            if state not in observed_states:
                                observed_states.append(state)
                        except FileNotFoundError:
                            pass
                        time.sleep(0.1)
                    stdout, stderr = child.communicate(timeout=10)
                    self.assertEqual(child.returncode, 0, stderr + stdout)
                    first = json.loads(stdout.strip().splitlines()[-1])
                finally:
                    if child.poll() is None:
                        child.kill()
                    child.communicate()
            else:
                first = invoke(*first_args)
            cold_seconds = time.monotonic() - cold_started
            self.assertTrue(first["ok"])
            self.assertTrue(
                first.get("scope_results", {}).get("memory", {}).get("memoryResults"), first
            )
            worker_pid = first["worker_pid"]
            try:
                self.assertEqual(json.loads((base / "worker" / "endpoint.json").read_text())["model_state"], "warm")
                invoke("--action", "index-files", "--worker-dir", str(base / "background-worker"))
                files_first = invoke("--action", "search-multi", "--scopes", "files",
                                     "--query", "persistent worker")
                self.assertEqual(files_first["worker_pid"], worker_pid)
                self.assertTrue(files_first.get("results"), files_first)
                memory.write_text("## 2026-10-15 — beta update\n\nChanged published memory.\n",
                                  encoding="utf-8")
                invoke("--action", "index-memory")
                warm_seconds = []
                warm_timings_ms = []
                for scope, query in (("memory", "beta update"),
                                     ("files", "persistent worker"),
                                     ("memory", "published memory"),
                                     ("files", "search model")):
                    started = time.monotonic()
                    second = invoke("--action", "search-multi", "--scopes", scope,
                                    "--query", query)
                    warm_seconds.append(time.monotonic() - started)
                    warm_timings_ms.append(second.get("timings_ms"))
                    self.assertEqual(second["worker_pid"], worker_pid)
                    self.assertEqual(second["model_load_ms"], 0)
                    self.assertEqual(json.loads((base / "worker" / "endpoint.json").read_text())["model_state"], "warm")
                    if scope == "memory":
                        self.assertIn("beta update", json.dumps(second))
                        self.assertNotIn("alpha worker", json.dumps(second))
                    else:
                        self.assertEqual(second["results"][0]["path"], "src/worker.rs")
                if real_model:
                    print(json.dumps({"platform": sys.platform, "worker_pid": worker_pid,
                                      "observed_model_states": observed_states,
                                      "cold_seconds": cold_seconds,
                                      "cold_model_load_ms": first["model_load_ms"],
                                      "files_cold_model_load_ms": files_first["model_load_ms"],
                                      "warm_seconds": warm_seconds,
                                      "cold_timings_ms": first.get("timings_ms"),
                                      "warm_timings_ms": warm_timings_ms,
                                      "warm_model_load_ms": second["model_load_ms"]}), flush=True)
                    self.assertGreater(first["model_load_ms"], 0)
                db_path = runner.resolve_db_path(
                    REPO_HASH, None, "memory", db_root=base / ".gwt" / "index"
                )
                client, collection = runner._open_chroma_collection(
                    runner.resolve_active_store(db_path), runner.V2_MEMORY_COLLECTION
                )
                try:
                    collection.delete(ids=collection.get()["ids"])
                finally:
                    runner._close_chroma_client(client)
                corrupted = invoke("--action", "search-multi", "--scopes", "memory",
                                   "--query", "beta update")
                self.assertEqual(corrupted["worker_pid"], worker_pid)
                self.assertEqual(corrupted["scopes"]["memory"]["state"], "corrupt")
                return {"observed_model_states": observed_states,
                        "warm_seconds": warm_seconds}
            finally:
                # This PID came from the worker launched by this isolated fixture.
                import signal
                os.kill(worker_pid, signal.SIGTERM)
                endpoint = base / "background-worker/endpoint.json"
                if endpoint.exists():
                    os.kill(json.loads(endpoint.read_text())["pid"], signal.SIGTERM)

    @unittest.skipUnless(hasattr(os, "killpg"), "requires POSIX process groups")
    def test_cold_start_survives_a_caller_that_gives_up(self):
        """Issue #7493: a caller deadline must not discard the cold model load."""
        import signal
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            project = base / "project"
            project.mkdir()
            gate = base / "model-gate"
            env = dict(os.environ, HOME=tmp, USERPROFILE=tmp, GWT_INDEX_FAKE_EMBEDDING="1",
                       GWT_TEST_MODEL_GATE=str(gate))
            subprocess.run(["git", "init", "--quiet", str(project)], env=env,
                           check=True, capture_output=True, timeout=30)
            # The model constructor blocks until the gate opens, standing in
            # for a load that outlasts the caller's deadline.
            launcher = base / "gated_runner.py"
            launcher.write_text(
                "import os, sys, time\n"
                "from pathlib import Path\n"
                f"sys.path.insert(0, {str(Path(runner.__file__).resolve().parent)!r})\n"
                "import chroma_index_runner as runner\n"
                "runner.__file__ = __file__\n"
                "gate = Path(os.environ['GWT_TEST_MODEL_GATE'])\n"
                "class GatedModel(runner._FakeEmbeddingModel):\n"
                "    def __init__(self):\n"
                "        while not gate.exists():\n"
                "            time.sleep(0.1)\n"
                "runner._FakeEmbeddingModel = GatedModel\n"
                "sys.exit(runner.main())\n",
                encoding="utf-8",
            )
            memory = base / ".gwt" / "projects" / REPO_HASH / "work-notes" / "memory.md"
            memory.parent.mkdir(parents=True)
            memory.write_text("## 2026-11-22 — alpha worker\n\nPersistent search model.\n",
                              encoding="utf-8")
            common = ["--repo-hash", REPO_HASH, "--project-root", str(project),
                      "--worktree-hash", WORKTREE_HASH, "--file-index-protocol", "v2"]
            indexed = subprocess.run(
                [sys.executable, str(Path(runner.__file__).resolve()), *common,
                 "--worker-dir", str(base / "background-worker"), "--action", "index-memory"],
                env=env, capture_output=True, text=True, timeout=60)
            self.assertEqual(indexed.returncode, 0, indexed.stderr + indexed.stdout)
            search = [sys.executable, str(launcher), *common,
                      "--worker-dir", str(base / "worker"), "--action", "search-multi",
                      "--scopes", "memory", "--query", "alpha worker"]
            endpoint = base / "worker" / "endpoint.json"

            def worker_state():
                try:
                    return json.loads(endpoint.read_text())
                except (OSError, ValueError):
                    return {}

            def wait_for_model_state(expected, pid=None):
                deadline = time.monotonic() + 60
                while time.monotonic() < deadline:
                    state = worker_state()
                    if state.get("model_state") == expected:
                        return state
                    if pid is not None:
                        try:
                            os.kill(pid, 0)
                        except OSError:
                            self.fail(f"worker {pid} was discarded before reaching {expected}")
                    time.sleep(0.1)
                self.fail(f"worker never reached {expected}: {worker_state()}")

            # Its own process group mirrors the deadline-bounded Rust spawn,
            # whose expiry kills that whole group.
            caller = subprocess.Popen(search, env=env, stdout=subprocess.DEVNULL,
                                      stderr=subprocess.DEVNULL, start_new_session=True)
            worker_pid = None
            try:
                worker_pid = wait_for_model_state("warming")["pid"]
                os.killpg(caller.pid, signal.SIGKILL)
                caller.wait(timeout=10)
                gate.touch()
                wait_for_model_state("warm", pid=worker_pid)

                retry = subprocess.run(search, env=env, capture_output=True, text=True, timeout=60)
                self.assertEqual(retry.returncode, 0, retry.stderr + retry.stdout)
                payload = json.loads(retry.stdout.strip().splitlines()[-1])
                self.assertTrue(payload["ok"], payload)
                self.assertEqual(payload["worker_pid"], worker_pid)
                self.assertTrue(payload["scope_results"]["memory"]["memoryResults"], payload)
            finally:
                gate.touch()
                if caller.poll() is None:
                    caller.kill()
                    caller.wait()
                for pid in {worker_pid, worker_state().get("pid"),
                            json.loads((base / "background-worker" / "endpoint.json").read_text())["pid"]
                            if (base / "background-worker" / "endpoint.json").exists() else None}:
                    if pid:
                        with contextlib.suppress(OSError):
                            os.kill(pid, signal.SIGKILL)

    def test_worker_readiness_surrounds_model_construction_and_cache_hits(self):
        with tempfile.TemporaryDirectory() as tmp:
            endpoint = Path(tmp) / "endpoint.json"
            endpoint.write_text(json.dumps({"pid": os.getpid(), "model_state": "cold"}))

            def construct():
                self.assertEqual(json.loads(endpoint.read_text())["model_state"], "warming")
                return object()

            with mock.patch.object(runner, "_SEARCH_WORKER_ENDPOINT", endpoint), \
                 mock.patch.object(runner, "_MODEL_CACHE", None), \
                 mock.patch.dict(os.environ, GWT_INDEX_FAKE_EMBEDDING="1"), \
                 mock.patch.object(runner, "_FakeEmbeddingModel", side_effect=construct) as model:
                first = runner._get_embedding_model()
                self.assertEqual(json.loads(endpoint.read_text())["model_state"], "warm")
                self.assertIs(runner._get_embedding_model(), first)
                self.assertEqual(json.loads(endpoint.read_text())["model_state"], "warm")
                model.assert_called_once()

    def test_idle_worker_exits_and_removes_endpoint(self):
        with tempfile.TemporaryDirectory() as tmp:
            worker_dir = Path(tmp) / "worker"
            code = ("import sys; from pathlib import Path; "
                    "import chroma_index_runner as r; "
                    "raise SystemExit(r._serve_search_worker(Path(sys.argv[1]), idle_timeout=1))")
            env = dict(os.environ, PYTHONPATH=str(Path(runner.__file__).resolve().parent))
            child = subprocess.Popen([sys.executable, "-c", code, str(worker_dir)],
                                     env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                deadline = time.monotonic() + 30
                endpoint = worker_dir / "endpoint.json"
                while not endpoint.exists() and child.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.1)
                self.assertTrue(endpoint.exists(), "worker must publish readiness before idle exit")
                self.assertEqual(json.loads(endpoint.read_text())["model_state"], "cold")
                stdout, stderr = child.communicate(timeout=15)
                self.assertEqual(child.returncode, 0, (stdout, stderr))
                self.assertFalse(endpoint.exists(), "idle exit must remove its endpoint")
            finally:
                if child.poll() is None:
                    child.kill()
                child.communicate()

    def test_disconnected_caller_stops_inflight_model_work(self):
        for action in ("search-multi", "index-issues"):
            with self.subTest(action=action):
                self._exercise_disconnected_caller(action)

    def _exercise_disconnected_caller(self, action):
        with tempfile.TemporaryDirectory() as tmp:
            worker_dir = Path(tmp)
            code = """
import sys, time
from pathlib import Path
import chroma_index_runner as r
directory = Path(sys.argv[1])
def search(**kwargs):
    (directory / 'started').touch()
    time.sleep(60)
r.action_search_multi_v2 = search
r.action_index_issues_v2 = search
r._serve_search_worker(directory, qos=sys.argv[2])
"""
            env = dict(os.environ, PYTHONPATH=str(Path(runner.__file__).resolve().parent))
            qos = "interactive" if action == "search-multi" else "background"
            child = subprocess.Popen([sys.executable, "-c", code, tmp, qos], env=env,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                endpoint = worker_dir / "endpoint.json"
                deadline = time.monotonic() + 30
                while not endpoint.exists() and child.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.1)
                metadata = json.loads(endpoint.read_text(encoding="utf-8"))
                with socket.create_connection(("127.0.0.1", metadata["port"]), timeout=10) as connection:
                    request = {"token": metadata["token"], "args": {
                        "action": action, "repo_hash": REPO_HASH, "query": "alpha",
                        "project_root": tmp, "qos": qos}}
                    connection.sendall(json.dumps(request).encode() + b"\n")
                    while not (worker_dir / "started").exists() and time.monotonic() < deadline:
                        time.sleep(0.1)
                    self.assertTrue((worker_dir / "started").exists())
                stdout, stderr = child.communicate(timeout=15)
                self.assertNotEqual(child.returncode, 0, (stdout, stderr))
            finally:
                if child.poll() is None:
                    child.kill()
                child.communicate()


if __name__ == "__main__":
    unittest.main()
