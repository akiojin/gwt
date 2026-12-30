"""SPEC-1939 Phase 17: Index search match modes."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from unittest import mock

import chroma_index_runner as runner


class SearchMatchModeTests(unittest.TestCase):
    def test_parse_required_terms_preserves_quoted_phrases_and_no_space_japanese(self):
        self.assertEqual(
            runner._parse_required_terms('Workspace "Project State" 移行'),
            ["Workspace", "Project State", "移行"],
        )
        self.assertEqual(
            runner._parse_required_terms("Workspace置き換え"),
            ["Workspace置き換え"],
        )

    def test_all_terms_split_keeps_strict_results_separate_from_suggestions(self):
        items = [
            {
                "id": "strict",
                "document": "Workspace terminology replacement keeps 置き換え history.",
                "metadata": {"title": "Workspace 置き換え"},
                "distance": 0.1,
            },
            {
                "id": "suggestion",
                "document": "Workspace terminology only.",
                "metadata": {"title": "Workspace"},
                "distance": 0.2,
            },
        ]

        strict, suggestions = runner._apply_match_mode(
            items,
            query="Workspace 置き換え",
            match_mode="all_terms",
        )

        self.assertEqual([item["id"] for item in strict], ["strict"])
        self.assertEqual([item["id"] for item in suggestions], ["suggestion"])
        self.assertEqual(strict[0]["matched_terms"], ["Workspace", "置き換え"])
        self.assertEqual(strict[0]["missing_terms"], [])
        self.assertEqual(suggestions[0]["matched_terms"], ["Workspace"])
        self.assertEqual(suggestions[0]["missing_terms"], ["置き換え"])

    def test_all_terms_preserves_authoritative_union_raw_order_and_distance(self):
        items = [
            {
                "id": "overlay",
                "document": "alpha beta from the authoritative overlay",
                "metadata": {"path": "src/z_overlay.rs"},
                "distance": 0.12341,
            },
            {
                "id": "base",
                "document": "alpha beta from the visible base",
                "metadata": {"path": "src/a_base.rs"},
                "distance": 0.12344,
            },
        ]

        strict, suggestions = runner._apply_match_mode(
            items,
            query="alpha beta",
            match_mode="all_terms",
        )

        self.assertEqual([item["id"] for item in strict], ["overlay", "base"])
        self.assertEqual(
            [item["distance"] for item in strict], [0.12341, 0.12344]
        )
        self.assertEqual(suggestions, [])

    def test_issue_excerpt_holds_the_first_matched_term_without_the_title(self):
        body = "intro " * 400 + "the PTY limit was reached here " + "tail " * 400
        item = {
            "id": "7", "document": f"Terminal limit\n{body}",
            "metadata": {"number": 7, "title": "Terminal limit"}, "matched_terms": ["pty"],
        }
        excerpt = runner._format_issue_results([item])[0]["excerpt"]
        self.assertIn("the PTY limit was reached here", excerpt)
        self.assertNotIn("Terminal limit", excerpt)
        self.assertTrue(excerpt.startswith("…") and excerpt.endswith("…"))
        self.assertLessEqual(len(excerpt), runner.EXCERPT_LIMIT + 2)

        item = {"id": "8", "document": "Short\nOnly this line.", "metadata": {"number": 8, "title": "Short"}}
        self.assertEqual(runner._format_issue_results([item])[0]["excerpt"], "Only this line.")

    def test_memory_and_discussion_results_carry_the_whole_note(self):
        body = "First line.\n\n" + "detail " * 250
        for format_results in (runner._format_memory_results, runner._format_discussion_results):
            item = {
                "id": "note", "document": f"Keep locks short\n## 2026-05-20 — Keep locks short\n{body}",
                "metadata": {"title": "Keep locks short", "heading": "## 2026-05-20 — Keep locks short"},
            }
            self.assertEqual(format_results([item])[0]["excerpt"], body.strip())

    def test_search_multi_returns_suggestions_by_scope(self):
        with mock.patch.object(
            runner,
            "_classify_scope_for_search",
            return_value=("fresh", {"reason": "ready"}),
        ), mock.patch.object(
            runner,
            "_search_scope_collection",
            return_value={
                "issueResults": [],
                "suggestions": [{"number": 1, "title": "Workspace only"}],
            },
        ) as search:
            result = runner.action_search_multi_v2(
                repo_hash="repo",
                worktree_hash=None,
                project_root="/repo",
                query="Workspace 置き換え",
                n_results=10,
                scopes=["issues"],
                match_mode="all_terms",
            )

        self.assertTrue(result["ok"])
        self.assertEqual(result["suggestions"]["issues"][0]["title"], "Workspace only")
        self.assertEqual(search.call_args.args[5], "all_terms")


class FakeCollection:
    """A store whose records are listed from nearest to farthest."""

    def __init__(self, records):
        self.records = records
        self.reads = 0

    def count(self):
        return len(self.records)

    def _pick(self, ids=None, where=None):
        return [record for record in self.records
                if (ids is None or record["id"] in ids)
                and all(record["metadata"].get(key) == value for key, value in (where or {}).items())]

    def get(self, ids=None, where=None, limit=None, offset=0, include=()):
        self.reads += 1
        picked = self._pick(ids, where)[offset:]
        picked = picked if limit is None else picked[:limit]
        return {"ids": [record["id"] for record in picked],
                "documents": [record["document"] for record in picked],
                "metadatas": [record["metadata"] for record in picked]}

    def query(self, n_results, ids=None, where=None, include=(), **_):
        picked = self._pick(ids, where)[:n_results]
        return {"ids": [[record["id"] for record in picked]],
                "documents": [[record["document"] for record in picked]],
                "metadatas": [[record["metadata"] for record in picked]],
                "distances": [[self.records.index(record) / 1000 for record in picked]]}


class StrictRecallTests(unittest.TestCase):
    """G179: a record that holds every word is found wherever it ranks."""

    def records(self, far_text="The Kobuta limit", scope="board"):
        records = [{"id": f"near-{index}", "document": "about the same thing", "metadata": {"entry_id": f"near-{index}"}}
                   for index in range(400)]
        records[333] = {"id": "far", "document": far_text, "metadata": {"entry_id": "far"}}
        return records

    def search(self, records, query="kobuta LIMIT", scope="board", match_mode="all_terms", **patches):
        collection = FakeCollection(records)
        defaults = {
            "_open_chroma_collection": mock.Mock(return_value=(mock.Mock(), collection)),
            "_active_issue_members": mock.Mock(return_value=None),
            "_active_store_layers": mock.Mock(return_value=[("store", set())]),
            "acquire_lock": mock.MagicMock(),
            **patches,
        }
        with mock.patch.multiple(runner, **defaults):
            payload = runner._search_scope_collection("repo", None, scope, query, 10, match_mode, None, [0.0])
        return payload, collection

    def test_a_far_record_with_every_term_is_a_strict_result(self):
        payload, _ = self.search(self.records())
        found = payload[runner._scope_result_key("board")]
        self.assertEqual([item["entry_id"] for item in found], ["far"])
        self.assertEqual(found[0]["missing_terms"], [])
        self.assertEqual(len(payload["suggestions"]), 10)

    def test_a_full_page_of_nearest_matches_reads_nothing_more(self):
        records = self.records()
        for index in range(10):
            records[index]["document"] = "kobuta limit"
        payload, collection = self.search(records)
        self.assertEqual([item["entry_id"] for item in payload[runner._scope_result_key("board")]],
                         [f"near-{index}" for index in range(10)])
        self.assertEqual(collection.reads, 0)

    def test_meaning_only_stays_as_it_was(self):
        payload, collection = self.search(self.records(), match_mode="semantic")
        self.assertNotIn("far", [item["entry_id"] for item in payload[runner._scope_result_key("board")]])
        self.assertEqual(collection.reads, 0)

    def test_a_record_replaced_by_a_newer_layer_never_returns(self):
        payload, _ = self.search(self.records(), _active_store_layers=mock.Mock(return_value=[("base", {"far"})]))
        self.assertEqual(payload[runner._scope_result_key("board")], [])

    def test_a_storage_address_is_not_text(self):
        records = self.records(far_text="unrelated")
        records[333]["metadata"] = {"entry_id": "other"}
        payload, _ = self.search(records, query="far")
        self.assertEqual(payload[runner._scope_result_key("board")], [])

    def test_a_far_issue_is_found_among_verified_members_only(self):
        records = [{"id": f"hash-{index}", "document": "about the same thing",
                    "metadata": {"record_kind": "issue", "number": index + 1, "title": f"Issue {index + 1}"}}
                   for index in range(400)]
        records[333]["document"] = "The Kobuta limit"
        records[334] = {"id": "hash-334", "document": "The Kobuta limit",
                        "metadata": {"record_kind": "spec", "spec_id": "335", "title": "A spec"}}
        members = {record["id"]: f"logical-{index}" for index, record in enumerate(records)}
        by_logical = {logical: record_id for record_id, logical in members.items()}
        payload, _ = self.search(
            records, scope="issues",
            _active_issue_members=mock.Mock(return_value=by_logical),
            _issue_record_pool=mock.Mock(return_value="pool"),
            _verified_issue_members=lambda collection, _: {
                record["id"]: {**record, "id": members[record["id"]]} for record in collection.records},
        )
        self.assertEqual([item["number"] for item in payload[runner._scope_result_key("issues")]], [334])


class SpecFileTests(unittest.TestCase):
    """G178: the search shows the SPEC files, not the Issues they came from."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.write("gui/logs-window.md", "id: logs-window\ntitle: \"Logs window\"\nstatus: current\n"
                   "issues:\n  - 7007\nsupersedes_issues:\n  - 2019\n  - 2011",
                   "## Purpose\n\nShows the log.\n\n## Filters\n\n- severity\n- keyword")
        self.write("gui/board.md", "id: board\ntitle: Board\nissues: [2018]\nsupersedes_issues: []",
                   "## Purpose\n\nShows posts.")
        (self.root / "specs/README.md").write_text("severity keyword", encoding="utf-8")

    def write(self, name, front_matter, body):
        path = self.root / "specs" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"---\n{front_matter}\n---\n\n{body}\n", encoding="utf-8")

    def issue(self, number, distance, title="Old text"):
        return {"id": f"spec-{number}:chunk-0", "document": f"{title}\n(intro)\nold body", "distance": distance,
                "metadata": {"record_kind": "spec", "spec_id": str(number), "title": title, "dir_name": f"#{number}"}}

    def search(self, query, items=(), match_mode="all_terms"):
        found = runner._spec_file_items(str(self.root), list(items), query, match_mode)
        strict, suggestions = runner._apply_match_mode(found, query, match_mode)
        return runner._format_spec_results(strict), runner._format_spec_results(suggestions)

    def test_the_file_takes_the_place_of_its_issues(self):
        results, _ = self.search("log filters", match_mode="semantic", items=[
            self.issue(2011, 0.1), self.issue(2019, 0.2), self.issue(2018, 0.3), self.issue(555, 0.4)])
        self.assertEqual([(item["spec_id"], item["distance"]) for item in results],
                         [("logs-window", 0.1), ("board", 0.3), ("555", 0.4)])
        self.assertEqual(results[0]["dir_name"], "specs/gui/logs-window.md")
        self.assertEqual(results[0]["issue_numbers"], [2011, 2019], "every Issue it stands for is named")
        self.assertNotIn("old body", results[0]["excerpt"])
        self.assertNotIn("issue_numbers", results[2], "an Issue without a file stays as it was")

    def test_every_word_is_found_in_the_files_without_an_index(self):
        results, _ = self.search("severity KEYWORD")
        self.assertEqual([item["spec_id"] for item in results], ["logs-window"], "a README is not a spec")
        self.assertEqual(results[0]["matched_section"], "## Filters")
        self.assertEqual(results[0]["issue_numbers"], [2019, 2011])
        self.assertIsNone(results[0]["distance"])

    def test_a_near_file_and_an_exact_file_are_one_result(self):
        results, suggestions = self.search("severity", [self.issue(2019, 0.2)])
        self.assertEqual([(item["spec_id"], item["distance"]) for item in results], [("logs-window", 0.2)])
        self.assertEqual(suggestions, [])

    def test_an_edited_file_is_read_again(self):
        self.assertEqual(self.search("pagination")[0], [])
        self.write("gui/board.md", "id: board\ntitle: Board", "## Purpose\n\nShows posts with pagination.")
        self.assertEqual([item["spec_id"] for item in self.search("pagination")[0]], ["board"])

    def write_unowned_specs(self):
        for name, title, body in (
            ("seat-host", "席ホスト — エージェントの端末を別のプロセスで持つ", "端末のプロセスは、gwtd が入れ替わっても残る。"),
            ("worktree-cleanup", "完了したタスクの worktree の片付け", "取り込みが終わった作業フォルダーを自動で消す条件。"),
            ("qwen", "Qwen Code alignment", "Installs, starts and resumes Qwen Code."),
        ):
            self.write(f"core/{name}.md", f"id: {name}\ntitle: \"{title}\"\nsupersedes_issues: []",
                       f"## 目的\n\n{body}\n\n## 背景\n\nなし。")

    def test_a_spec_without_an_issue_answers_a_semantic_search_by_its_words(self):
        self.write_unowned_specs()
        near = [self.issue(2011, 0.1), self.issue(555, 0.4)]
        for query, wanted in (
            ("端末を持つプロセス", "seat-host"),
            ("終わった作業のフォルダーを自動で消す", "worktree-cleanup"),
            ("how to resume qwen", "qwen"),
        ):
            results, _ = self.search(query, near, match_mode="semantic")
            self.assertEqual([item["spec_id"] for item in results], ["logs-window", "555", wanted], query)
            self.assertIsNone(results[-1]["distance"], "it was not measured, so no nearness is claimed")
            self.assertEqual(results[-1]["issue_numbers"], [], "no Issue holds it")
        results, _ = self.search("semantic", near, match_mode="semantic")
        self.assertEqual([item["spec_id"] for item in results], ["logs-window", "555"], "no shared word, nothing added")

    def test_a_spec_with_an_issue_is_left_to_its_issue(self):
        self.write_unowned_specs()
        results, _ = self.search("logs window filters", match_mode="semantic")
        self.assertNotIn("logs-window", [item["spec_id"] for item in results])

    def test_specs_found_by_words_keep_a_third_of_the_page(self):
        near = [self.issue(number, number / 100) for number in range(1, 11)]
        words = [{**self.issue(900 + number, None), "distance": None} for number in range(5)]
        shown = runner._format_scope_results("specs", near + words, 9)
        self.assertEqual([item["distance"] is None for item in shown], [False] * 6 + [True] * 3)
        shown = runner._format_scope_results("specs", near[:2] + words, 5)
        self.assertEqual([item["spec_id"] for item in shown], ["1", "2", "900", "901", "902"])
        self.assertEqual(len(runner._format_scope_results("specs", near, 9)), 9)

    def test_a_json_specification_is_searched_like_a_markdown_one(self):
        fixtures = Path(__file__).resolve().parents[4] / "scripts/fixtures/spec-file"
        sample = (fixtures / "sample.json").read_text(encoding="utf-8")
        fields, body = runner._parse_spec_json(sample)
        self.assertEqual(body, (fixtures / "sample.body.txt").read_text(encoding="utf-8"))
        self.assertEqual((fields["id"], fields["version"], fields["issues"]), ("sample", 3, [8153]))
        (self.root / "specs/core").mkdir()
        (self.root / "specs/core/sample.json").write_text(sample, encoding="utf-8")
        (self.root / "specs/core/cut.json").write_text(sample[:600], encoding="utf-8")
        (self.root / "specs/core/deep.json").write_text("[" * 200_000, encoding="utf-8")
        (self.root / "specs/rules.json").write_text("{}", encoding="utf-8")
        results, _ = self.search("番号の無い項目")
        self.assertEqual([item["dir_name"] for item in results], ["specs/core/sample.json"])

    def test_a_repository_without_spec_files_keeps_its_issues(self):
        items = [self.issue(1, 0.1)]
        self.assertIs(runner._spec_file_items(str(self.root / "missing"), items, "old", "all_terms"), items)
        self.assertIs(runner._spec_file_items(None, items, "old", "all_terms"), items)

    def test_a_long_list_is_split_between_its_lines(self):
        body = "## Rules\n\n" + "\n".join(f"- **FR-{index:03}**: {'rule ' * 40}" for index in range(60))
        chunks = runner._spec_file_chunks(body)
        self.assertTrue(all(len(chunk["body"]) <= 1800 for chunk in chunks))
        self.assertEqual("\n".join(chunk["body"] for chunk in chunks).count("**FR-"), 60)


if __name__ == "__main__":
    unittest.main()
