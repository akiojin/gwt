#!/usr/bin/env python3
"""Unit tests for scripts/release_notes.py."""

from __future__ import annotations

import unittest

import release_notes as rn

FULL = "https://example.invalid/CHANGELOG.md"


def changelog(features: int, fixes: int, tests: int) -> str:
    def group(name: str, count: int) -> str:
        return f"### {name}\n\n" + "".join(f"- **gwt:** {name} の変更 {n}\n" for n in range(count)) + "\n"

    return (
        "# Changelog\n\n## [9.187.0] - 2026-12-31\n\n"
        + group("Bug Fixes", fixes) + group("Features", features) + group("Testing", tests)
        + "## [9.186.0] - 2026-12-09\n\n### Features\n\n- old\n"
    )


class NotesTests(unittest.TestCase):
    def test_a_section_that_fits_is_written_whole(self):
        text = rn.notes(changelog(1, 1, 1), "9.187.0", "Specs: 3\n", FULL)
        self.assertTrue(text.startswith("## [9.187.0] - 2026-12-31\n"))
        self.assertIn("### Testing\n", text)
        self.assertTrue(text.endswith("\n\nSpecs: 3\n"))
        self.assertNotIn("- old", text)
        self.assertNotIn(FULL, text)

    def test_a_long_section_keeps_what_people_see_and_links_the_rest(self):
        text = rn.notes(changelog(500, 1000, 9000), "9.187.0", "Specs: 3\n", FULL)
        self.assertLessEqual(rn.size(text), rn.LIMIT)
        self.assertEqual(text.count("Features の変更"), 500)
        self.assertEqual(text.count("Bug Fixes の変更"), 1000)
        self.assertLess(text.index("### Features"), text.index("### Bug Fixes"))
        self.assertNotIn("Testing", text)
        self.assertIn(f"9000 of 10500 changes are not listed here. The whole list: {FULL}\n", text)
        self.assertTrue(text.endswith("\n\nSpecs: 3\n"))

    def test_the_groups_people_see_are_cut_too_when_they_alone_are_too_long(self):
        text = rn.notes(changelog(9000, 9000, 0), "9.187.0", "Specs: 3\n", FULL)
        self.assertLessEqual(rn.size(text), rn.LIMIT)
        self.assertGreater(rn.size(text), rn.LIMIT - 200)
        listed = text.count(" の変更 ")
        self.assertIn("変更 8999\n", text)
        self.assertNotIn("変更 0\n", text)
        self.assertIn(f"{18000 - listed} of 18000 changes are not listed here.", text)

    def test_a_long_group_does_not_push_a_short_one_out(self):
        text = rn.notes(changelog(9000, 3, 0), "9.187.0", "Specs: 3\n", FULL)
        self.assertEqual(text.count("Bug Fixes の変更"), 3)
        self.assertLess(text.index("### Features"), text.index("### Bug Fixes"))
        self.assertLessEqual(rn.size(text), rn.LIMIT)

    def test_a_version_without_a_section_still_has_a_text(self):
        text = rn.notes(changelog(1, 1, 1), "9.188.0", "Specs: 3\n", FULL)
        self.assertEqual(text, "Release v9.188.0\n\nSpecs: 3\n")


if __name__ == "__main__":
    unittest.main()
