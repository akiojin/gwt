#!/usr/bin/env python3
"""Decide whether a change touches nothing but spec files.

specs/ci/pr-ci-throughput.md FR-020 (Issue #5170): a change is specs-only
when every changed file is a specification or Markdown under `specs/`. The only
readers of those files are the spec validation and Markdownlint, so the CI jobs that build and
test the product have nothing to check for such a change.

Reads one changed path per line on stdin and prints `specs_only=<true|false>`.
The caller lists both the old and the new path of a renamed file. An empty
list is not specs-only: a listing that failed must not skip any check.
"""

from __future__ import annotations

import re
import sys
from typing import Iterable


# `specs/rules.json` is not one: gwt's own hooks read it.
SPEC_FILE = re.compile(r"specs/(?:.*\.md|[^/]+/[^/]+\.json)")


def specs_only(paths: Iterable[str]) -> bool:
    changed = [path.strip() for path in paths if path.strip()]
    return bool(changed) and all(SPEC_FILE.fullmatch(path) for path in changed)


def main() -> int:
    print(f"specs_only={'true' if specs_only(sys.stdin) else 'false'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
