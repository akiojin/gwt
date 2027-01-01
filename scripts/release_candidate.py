#!/usr/bin/env python3
"""Number release candidates and decide which one a formal release promotes.

The release-flow spec (Issue #8213). A develop push publishes a
release candidate `vX.Y.Z-rc.N`: `X.Y.Z` is the version the next formal
release would get from the commits since the latest formal tag, or from the
version the owner decided (`compute_release_version.py`, `bump=auto`), and `N` counts the candidates of
that version. A formal release is the promotion of the newest published
candidate, so `Prepare Release` refuses to run until it covers develop. A run
that stopped after tagging leaves a tag without a release; such a tag uses up
its number but covers nothing.

Subcommands:

- `next` prints `version=` / `tag=` / `previous=` for the candidate to publish,
  or `skip=<reason>` when this push publishes none.
- `promotable --version X.Y.Z [--ref REV]` prints the candidate tag that
  covers `REV` (default `HEAD`), or fails with the reason.

Pure functions are unit tested in `scripts/test_release_candidate.py` with an
injected command runner.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import NamedTuple, Sequence

import compute_release_version as crv
from ci_specs_only import specs_only

RC_TAG_RE = re.compile(r"^v(\d+)\.(\d+)\.(\d+)-rc\.(\d+)$")
CARGO_VERSION_RE = re.compile(r'^version = "(\d+)\.(\d+)\.(\d+)"', re.MULTILINE)

Version = tuple[int, int, int]


class Candidate(NamedTuple):
    base: Version
    number: int
    tag: str


class ReleaseCandidateError(RuntimeError):
    """Raised when no candidate can be numbered or promoted safely."""


def version_text(version: Version) -> str:
    return ".".join(str(part) for part in version)


def parse_candidates(tag_list: str) -> list[Candidate]:
    found = []
    for line in tag_list.splitlines():
        match = RC_TAG_RE.match(line.strip())
        if match:
            major, minor, patch, number = (int(group) for group in match.groups())
            found.append(Candidate((major, minor, patch), number, line.strip()))
    return found


def cargo_version(cargo_toml: str) -> Version:
    """The workspace version: the first `version = "X.Y.Z"` line of Cargo.toml."""
    match = CARGO_VERSION_RE.search(cargo_toml)
    if not match:
        raise ReleaseCandidateError("Cargo.toml has no workspace version line")
    return (int(match.group(1)), int(match.group(2)), int(match.group(3)))


def candidates_after(formal: Version, runner: crv.CommandRunner) -> list[Candidate]:
    """Candidates of the cycle in progress: those above the latest formal tag."""
    tags = runner(["git", "tag", "--list", "v[0-9]*-rc.*"])
    return sorted(c for c in parse_candidates(tags) if c.base > formal)


def published_only(candidates: list[Candidate], runner: crv.CommandRunner) -> list[Candidate]:
    """The candidates that people can install: those with a published release."""
    if not candidates:
        return []
    repository = os.environ.get("GITHUB_REPOSITORY", "")
    try:
        listing = runner(
            [
                "gh",
                "api",
                f"repos/{repository}/releases?per_page=100",
                "--jq",
                ".[] | select(.draft | not) | .tag_name",
            ]
        )
    except (OSError, subprocess.CalledProcessError) as error:
        raise ReleaseCandidateError(f"the published releases could not be read: {error}") from error
    tags = {line.strip() for line in listing.splitlines()}
    return [candidate for candidate in candidates if candidate.tag in tags]


def changed_paths(since: str, ref: str, runner: crv.CommandRunner) -> list[str]:
    out = runner(["git", "diff", "--name-only", since, ref])
    return [line.strip() for line in out.splitlines() if line.strip()]


def changes_distribution(paths: Sequence[str]) -> bool:
    """A change ships unless it is empty or touches nothing but spec files."""
    return bool(paths) and not specs_only(paths)


def plan_next(
    cargo_toml: str, runner: crv.CommandRunner, declared: str | None = None
) -> dict[str, str]:
    """Decide the candidate this develop push publishes, or why it publishes none."""
    formal_tag = crv.latest_version_tag(runner)
    formal = crv.parse_tag(formal_tag) or (0, 0, 0)
    bumped = cargo_version(cargo_toml)
    if bumped > formal:
        # Prepare Release has landed the bump and the formal tag does not exist
        # yet. A candidate numbered now would sort below that formal release
        # while carrying commits the release does not have.
        return {"skip": f"v{version_text(bumped)} is being promoted; candidates resume once it is tagged"}

    commit_range = f"{formal_tag}..HEAD" if formal_tag else "HEAD"
    if crv.count_commits(commit_range, runner) == 0:
        return {"skip": f"no commits since {formal_tag}"}
    subjects, body = crv.gather_commits(commit_range, runner)
    base_text = crv.resolve_version(formal_tag, subjects, body, "auto", declared)
    base = crv.parse_tag(f"v{base_text}")

    cycle = candidates_after(formal, runner)
    newest = cycle[-1] if cycle else None
    if newest and newest.base > base:
        raise ReleaseCandidateError(
            f"{newest.tag} is newer than the next version {base_text}; candidate versions must not go back"
        )
    published = published_only(cycle, runner)
    previous = published[-1].tag if published else formal_tag
    if previous and not changes_distribution(changed_paths(previous, "HEAD", runner)):
        return {"skip": f"nothing to distribute changed since {previous}"}

    number = max((c.number for c in cycle if c.base == base), default=0) + 1
    version = f"{base_text}-rc.{number}"
    return {"version": version, "tag": f"v{version}", "previous": previous or ""}


def promotable(version: str, ref: str, runner: crv.CommandRunner) -> str:
    """The candidate a formal release of `version` promotes, when it covers `ref`."""
    target = crv.parse_tag(f"v{version}")
    if target is None:
        raise ReleaseCandidateError(f"invalid release version: {version}")
    formal = crv.parse_tag(crv.latest_version_tag(runner)) or (0, 0, 0)
    cycle = published_only(candidates_after(formal, runner), runner)
    if not cycle:
        raise ReleaseCandidateError(
            "no release candidate has been published since the latest formal release; "
            "a formal release is the promotion of a candidate"
        )
    newest = cycle[-1]
    if newest.base > target:
        raise ReleaseCandidateError(
            f"v{version} is older than {newest.tag}; installations on that candidate could never move to it"
        )
    uncovered = changed_paths(newest.tag, ref, runner)
    if changes_distribution(uncovered):
        listing = "\n".join(f"  {path}" for path in uncovered[:20])
        raise ReleaseCandidateError(
            f"{newest.tag} does not cover {ref}: {len(uncovered)} file(s) changed after it.\n{listing}\n"
            "Wait until the candidate built from develop is published, then run Prepare Release again."
        )
    return newest.tag


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("next")
    promote = commands.add_parser("promotable")
    promote.add_argument("--version", required=True)
    promote.add_argument("--ref", default="HEAD")
    args = parser.parse_args(argv)
    runner = crv._default_runner
    try:
        if args.command == "next":
            cargo_toml = (Path(__file__).resolve().parents[1] / "Cargo.toml").read_text(encoding="utf-8")
            for key, value in plan_next(cargo_toml, runner, crv.read_declared_version()).items():
                print(f"{key}={value}")
        else:
            print(promotable(args.version, args.ref, runner))
    except (ReleaseCandidateError, crv.ReleaseVersionError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
