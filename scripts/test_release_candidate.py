#!/usr/bin/env python3
"""Unit tests for scripts/release_candidate.py."""

from __future__ import annotations

import unittest

import release_candidate as rc

CARGO = '[workspace.package]\nversion = "9.186.0"\nedition = "2021"\n'


def runner(tags, subjects, changed, formal="v9.186.0", count="3", unpublished=()):
    """A git and gh stand-in: the tag list, the commit subjects, one diff listing per
    reference, and the tags whose Release run stopped before it published."""

    def run(cmd):
        if cmd[:3] == ["git", "tag", "--list"]:
            pattern = cmd[3]
            return "\n".join(t for t in tags + [formal] if ("-rc." in t) == ("-rc." in pattern)) + "\n"
        if cmd[:3] == ["git", "rev-list", "--count"]:
            return count
        if cmd[:2] == ["git", "log"]:
            return "\n".join(subjects) + "\n"
        if cmd[:3] == ["git", "diff", "--name-only"]:
            return "\n".join(changed.get(cmd[3], [])) + "\n"
        if cmd[:2] == ["gh", "api"]:
            return "\n".join(t for t in tags + [formal] if t not in unpublished) + "\n"
        raise AssertionError(f"unexpected command: {cmd}")

    return run


class PlanNextTests(unittest.TestCase):
    def test_first_candidate_of_a_cycle_is_rc_1_of_the_next_version(self):
        plan = rc.plan_next(CARGO, runner([], ["fix: bug"], {"v9.186.0": ["crates/gwt/src/main.rs"]}))
        self.assertEqual(plan, {"version": "9.186.1-rc.1", "tag": "v9.186.1-rc.1", "previous": "v9.186.0"})

    def test_candidates_of_one_version_are_numbered_in_order(self):
        tags = ["v9.186.1-rc.1", "v9.186.1-rc.2", "v9.185.0-rc.7"]
        plan = rc.plan_next(CARGO, runner(tags, ["fix: bug"], {"v9.186.1-rc.2": ["Cargo.lock"]}))
        self.assertEqual(plan["version"], "9.186.1-rc.3")
        self.assertEqual(plan["previous"], "v9.186.1-rc.2")

    def test_a_feature_moves_the_cycle_to_the_next_minor_and_restarts_the_count(self):
        tags = ["v9.186.1-rc.1", "v9.186.1-rc.2"]
        plan = rc.plan_next(CARGO, runner(tags, ["fix: bug", "feat: thing"], {"v9.186.1-rc.2": ["a.rs"]}))
        self.assertEqual(plan["version"], "9.187.0-rc.1")

    def test_the_decided_version_numbers_its_candidates_from_the_first_one(self):
        run = runner([], ["fix: bug"], {"v9.186.0": ["a.rs"]})
        self.assertEqual(rc.plan_next(CARGO, run, "10.0.0")["tag"], "v10.0.0-rc.1")
        run = runner(["v10.0.0-rc.1"], ["feat: thing"], {"v10.0.0-rc.1": ["a.rs"]})
        self.assertEqual(rc.plan_next(CARGO, run, "10.0.0")["tag"], "v10.0.0-rc.2")

    def test_the_decided_version_has_no_effect_once_it_is_out(self):
        run = runner([], ["fix: bug"], {"v10.0.0": ["a.rs"]}, formal="v10.0.0")
        cargo = CARGO.replace("9.186.0", "10.0.0")
        self.assertEqual(rc.plan_next(cargo, run, "10.0.0")["tag"], "v10.0.1-rc.1")

    def test_a_push_that_changes_only_specs_publishes_nothing(self):
        plan = rc.plan_next(CARGO, runner(["v9.186.1-rc.1"], ["docs(specs): x"], {"v9.186.1-rc.1": ["specs/a/b.md"]}))
        self.assertIn("nothing to distribute", plan["skip"])

    def test_a_tag_without_a_release_does_not_hide_its_changes(self):
        # The run that tagged rc.2 was cancelled; the push after it changes a spec.
        changed = {"v9.186.1-rc.1": ["crates/gwt/src/main.rs", "specs/a.md"], "v9.186.1-rc.2": ["specs/a.md"]}
        tags = ["v9.186.1-rc.1", "v9.186.1-rc.2"]
        run = runner(tags, ["docs(specs): x"], changed, unpublished=["v9.186.1-rc.2"])
        self.assertEqual(
            rc.plan_next(CARGO, run),
            {"version": "9.186.1-rc.3", "tag": "v9.186.1-rc.3", "previous": "v9.186.1-rc.1"},
        )

    def test_without_a_published_candidate_the_formal_release_is_the_reference(self):
        run = runner(["v9.186.1-rc.1"], ["fix: x"], {"v9.186.0": ["a.rs"]}, unpublished=["v9.186.1-rc.1"])
        self.assertEqual(rc.plan_next(CARGO, run)["previous"], "v9.186.0")

    def test_unreadable_releases_stop_the_plan_instead_of_guessing(self):
        run = runner(["v9.186.1-rc.1"], ["fix: x"], {})

        def without_gh(cmd):
            if cmd[0] == "gh":
                raise FileNotFoundError("gh")
            return run(cmd)

        with self.assertRaisesRegex(rc.ReleaseCandidateError, "could not be read"):
            rc.plan_next(CARGO, without_gh)

    def test_a_push_with_no_change_since_the_last_candidate_publishes_nothing(self):
        plan = rc.plan_next(CARGO, runner(["v9.186.1-rc.1"], ["fix: bug"], {}))
        self.assertIn("nothing to distribute", plan["skip"])

    def test_skill_markdown_ships_in_the_binary_and_publishes_a_candidate(self):
        changed = {"v9.186.0": [".claude/skills/gwt-verify/SKILL.md"]}
        self.assertEqual(rc.plan_next(CARGO, runner([], ["docs: x"], changed))["version"], "9.186.1-rc.1")

    def test_no_candidate_while_a_bumped_version_waits_for_its_formal_tag(self):
        bumped = CARGO.replace("9.186.0", "9.187.0")
        plan = rc.plan_next(bumped, runner(["v9.187.0-rc.4"], ["chore(release): v9.187.0"], {"v9.187.0-rc.4": ["Cargo.toml"]}))
        self.assertIn("v9.187.0 is being promoted", plan["skip"])

    def test_candidate_versions_never_go_back(self):
        with self.assertRaises(rc.ReleaseCandidateError):
            rc.plan_next(CARGO, runner(["v9.187.0-rc.1"], ["fix: bug"], {"v9.187.0-rc.1": ["a.rs"]}))


class PromotableTests(unittest.TestCase):
    def test_the_newest_candidate_is_promoted_when_it_covers_develop(self):
        tags = ["v9.187.0-rc.1", "v9.187.0-rc.2", "v9.186.1-rc.9"]
        self.assertEqual(rc.promotable("9.187.0", "HEAD", runner(tags, [], {})), "v9.187.0-rc.2")

    def test_spec_changes_after_the_candidate_do_not_block_promotion(self):
        run = runner(["v9.187.0-rc.2"], [], {"v9.187.0-rc.2": ["specs/release/release-flow.md"]})
        self.assertEqual(rc.promotable("9.187.0", "HEAD", run), "v9.187.0-rc.2")

    def test_source_merged_after_the_candidate_blocks_promotion(self):
        run = runner(["v9.187.0-rc.2"], [], {"v9.187.0-rc.2": ["crates/gwt/src/main.rs"]})
        with self.assertRaisesRegex(rc.ReleaseCandidateError, "does not cover HEAD"):
            rc.promotable("9.187.0", "HEAD", run)

    def test_a_tag_without_a_release_is_never_promoted(self):
        tags = ["v9.187.0-rc.1", "v9.187.0-rc.2"]
        run = runner(tags, [], {"v9.187.0-rc.1": ["a.rs"]}, unpublished=["v9.187.0-rc.2"])
        with self.assertRaisesRegex(rc.ReleaseCandidateError, "rc.1 does not cover HEAD"):
            rc.promotable("9.187.0", "HEAD", run)

    def test_a_formal_release_needs_a_candidate(self):
        with self.assertRaisesRegex(rc.ReleaseCandidateError, "no release candidate"):
            rc.promotable("9.186.1", "HEAD", runner(["v9.186.0-rc.3"], [], {}))

    def test_a_formal_release_older_than_the_candidate_is_refused(self):
        with self.assertRaisesRegex(rc.ReleaseCandidateError, "older than v9.187.0-rc.1"):
            rc.promotable("9.186.1", "HEAD", runner(["v9.187.0-rc.1"], [], {}))

    def test_an_explicit_higher_bump_still_promotes_the_candidate(self):
        self.assertEqual(rc.promotable("10.0.0", "HEAD", runner(["v9.187.0-rc.1"], [], {})), "v9.187.0-rc.1")


class ParsingTests(unittest.TestCase):
    def test_only_rc_tags_are_candidates(self):
        tags = "v9.187.0-rc.2\nv9.187.0\nv9.187.0-beta.1\nv9.187.0-rc.x\n"
        self.assertEqual([c.tag for c in rc.parse_candidates(tags)], ["v9.187.0-rc.2"])

    def test_cargo_version_reads_the_workspace_version_line(self):
        self.assertEqual(rc.cargo_version(CARGO), (9, 186, 0))


if __name__ == "__main__":
    unittest.main()
