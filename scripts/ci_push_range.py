#!/usr/bin/env python3
"""Choose the base of a develop push run's changed-file classification.

Develop pushes share one concurrency group per workflow (Issue #5170), so
GitHub drops the pending runs between the tree under test and the newest
pushed tree. The push event's own `before..after` range then misses every
push that was replaced. The classification must instead cover everything
since the last pushed tree this workflow ran to completion.

Prints `base=<sha>` and `conservative=<true|false>`. `conservative=true`
means no such tree was found: the caller falls back to the event range and
must not skip checks on the strength of it.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from typing import Callable, Iterable

# A cancelled or skipped run never executed its checks for its tree.
RAN_TO_COMPLETION = {"success", "failure"}


def workflow_runs(document: object) -> list[dict]:
    """Accept one API page or a `--slurp` list of pages."""
    pages = document if isinstance(document, list) else [document]
    runs: list[dict] = []
    for page in pages:
        if isinstance(page, dict):
            runs.extend(run for run in page.get("workflow_runs", []) if isinstance(run, dict))
    return runs


def select_base(
    runs: Iterable[dict],
    head: str,
    event_base: str,
    is_ancestor: Callable[[str, str], bool],
) -> tuple[str, bool]:
    """Return `(base, conservative)` for the push run testing `head`."""
    candidates = [
        run
        for run in runs
        if run.get("event") == "push"
        and run.get("status") == "completed"
        and run.get("conclusion") in RAN_TO_COMPLETION
        # An earlier attempt for this same tree would yield an empty range.
        and run.get("head_sha") not in (None, "", head)
    ]
    candidates.sort(key=lambda run: str(run.get("created_at", "")), reverse=True)
    for run in candidates:
        sha = str(run["head_sha"])
        if is_ancestor(sha, head):
            return sha, False
    return event_base, True


def git_is_ancestor(ancestor: str, descendant: str) -> bool:
    result = subprocess.run(
        ["git", "merge-base", "--is-ancestor", ancestor, descendant],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    return result.returncode == 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs-file", required=True)
    parser.add_argument("--head", required=True)
    parser.add_argument("--event-base", required=True)
    args = parser.parse_args(argv)
    try:
        with open(args.runs_file, encoding="utf-8") as handle:
            runs = workflow_runs(json.load(handle))
    except (OSError, ValueError):
        runs = []
    base, conservative = select_base(runs, args.head, args.event_base, git_is_ancestor)
    print(f"base={base}")
    print(f"conservative={'true' if conservative else 'false'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
