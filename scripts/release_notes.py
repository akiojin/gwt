#!/usr/bin/env python3
"""Write the text of a formal release from its CHANGELOG section.

GitHub refuses a release text over 125,000 characters. A release with
thousands of commits is longer, and it would be refused only after main was
merged and everything was built. A section that is too long therefore keeps
what changes for the people who use gwt, says how much is left out, and links
the whole list.
"""

from __future__ import annotations

import argparse
from pathlib import Path

# In UTF-8 bytes, which are never fewer than characters: this path cannot be
# tried before a real release, so it fits however GitHub counts.
LIMIT = 120_000
# Kept in this order when the section does not fit as it is.
FIRST = ("Features", "Bug Fixes", "Performance", "Security")


def size(text: str) -> int:
    return len(text.encode("utf-8"))


def section(changelog: str, version: str) -> list[str]:
    """The lines from this version's heading to the next version's.

    Everything is built by the time this runs, so a missing section gives a
    short text and does not stop the release.
    """
    lines = changelog.splitlines()
    start = next((i for i, line in enumerate(lines) if line.startswith(f"## [{version}]")), None)
    if start is None:
        return [f"Release v{version}"]
    end = next((i for i in range(start + 1, len(lines)) if lines[i].startswith("## [")), len(lines))
    return lines[start:end]


def notes(changelog: str, version: str, tail: str, full_list: str, limit: int = LIMIT) -> str:
    lines = section(changelog, version)
    whole = "\n".join(lines).strip() + "\n\n" + tail.strip() + "\n"
    if size(whole) <= limit:
        return whole

    groups: dict[str, list[str]] = {}
    name = ""
    for line in lines[1:]:
        if line.startswith("### "):
            name = line[4:].strip()
        elif line.strip():
            groups.setdefault(name, []).append(line)
    total = sum(map(len, groups.values()))

    def ending(left_out: int) -> str:
        return (f"\n{left_out} of {total} changes are not listed here. "
                f"The whole list: {full_list}\n\n{tail.strip()}\n")

    room = limit - size(lines[0]) - 1 - size(ending(total))
    taken: dict[str, list[str]] = {}
    # The shortest group first, so that a long one does not push it out, and the
    # newest changes of the one that is cut.
    for name in sorted(FIRST, key=lambda name: size("".join(groups.get(name, [])))):
        room -= size(f"\n### {name}\n") + 1
        taken[name] = []
        for line in reversed(groups.get(name, [])):
            if room < size(line) + 1:
                break
            room -= size(line) + 1
            taken[name].insert(0, line)
    kept = [lines[0]]
    for name in FIRST:
        if taken[name]:
            kept += [f"\n### {name}\n", *taken[name]]
    return "\n".join(kept) + "\n" + ending(total - sum(map(len, taken.values())))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    parser.add_argument("--changelog", type=Path, required=True)
    parser.add_argument("--tail", type=Path, required=True, help="text to end with")
    parser.add_argument("--full-list", required=True, help="address of the whole list")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    text = notes(
        args.changelog.read_text(encoding="utf-8"), args.version,
        args.tail.read_text(encoding="utf-8"), args.full_list,
    )
    args.out.write_text(text, encoding="utf-8")


if __name__ == "__main__":
    main()
