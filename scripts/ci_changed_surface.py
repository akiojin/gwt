#!/usr/bin/env python3
"""Decide which develop pull request checks a change can affect.

pr-ci-throughput FR-026 (Issue #5170). Reads one changed path per line on
stdin and prints `python`, `webview` and `screen`, each `=<true|false>`:

- `python`: `Test (Python runner)` runs the index runner's suite and the tests
  of the CI scripts.
- `webview`: the headless browser suite loads the frontend sources from the
  checkout and never compiles or starts a Rust binary.
- `screen`: the change can alter what a person sees, so its pull request says
  how the look was checked (FR-037, Issue #9104). Tests of the screens do not.

An empty list answers `true` for all: a listing that failed must not skip a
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
    "screen": (
        "crates/gwt/web-mobile/",
        "crates/gwt/web-react/src/",
        "crates/gwt/web/",
    ),
}
SCREEN_TESTS = "/__tests__/"


def surfaces(paths: Iterable[str]) -> dict[str, bool]:
    changed = [path.strip() for path in paths if path.strip()]
    return {
        name: not changed
        or any(
            path.startswith(prefixes) and not (name == "screen" and SCREEN_TESTS in path)
            for path in changed
        )
        for name, prefixes in SURFACES.items()
    }


def main() -> int:
    for name, affected in surfaces(sys.stdin).items():
        print(f"{name}={'true' if affected else 'false'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
