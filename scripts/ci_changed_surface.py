#!/usr/bin/env python3
"""Decide which develop pull request checks a change can affect.

pr-ci-throughput FR-026 (Issue #5170). Reads one changed path per line on
stdin and prints `python=<true|false>` and `webview=<true|false>`:

- `python`: `Test (Python runner)` runs the index runner's suite and the tests
  of the CI scripts.
- `webview`: the headed browser suite loads the frontend sources from the
  checkout and never compiles or starts a Rust binary.

An empty list answers `true` for both: a listing that failed must not skip a
check. The caller lists both the old and the new path of a renamed file.
"""

from __future__ import annotations

import sys
from typing import Iterable

SURFACES = {
    "python": (
        ".config/",
        ".github/",
        "Cargo.lock",
        "crates/gwt-core/runtime/",
        "crates/gwt-core/tests/index_runner_spawn",
        "crates/gwt/build.rs",
        "scripts/",
    ),
    "webview": (
        ".github/workflows/test.yml",
        "crates/gwt/playwright/",
        "crates/gwt/src/cli/verification_record/headed_e2e_reporter.cjs",
        "crates/gwt/src/embedded_web.rs",
        "crates/gwt/web-react/",
        "crates/gwt/web/",
        "scripts/",
    ),
}


def surfaces(paths: Iterable[str]) -> dict[str, bool]:
    changed = [path.strip() for path in paths if path.strip()]
    return {
        name: not changed or any(path.startswith(prefixes) for path in changed)
        for name, prefixes in SURFACES.items()
    }


def main() -> int:
    for name, affected in surfaces(sys.stdin).items():
        print(f"{name}={'true' if affected else 'false'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
