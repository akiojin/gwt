#!/usr/bin/env python3
"""Reject what a test job leaves in the runner's real HOME: project stores, and
changes of the settings or of an update that waits to be installed.

Take a snapshot before the suite and check it even when a test step fails.
The guard never creates, deletes, or restores anything in the observed HOME.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path


def project_entries(projects):
    try:
        return sorted(entry.name for entry in projects.iterdir() if entry.is_dir())
    except FileNotFoundError:
        return []


def settings(home):
    """Contents and time of the files a test must never write (Issue #5339)."""
    found = {}
    for name in ("config.toml", "pending-update/manifest.json"):
        path = home / name
        if path.is_file():
            found[name] = [hashlib.sha256(path.read_bytes()).hexdigest(), path.stat().st_mtime_ns]
    return found


def write_snapshot(state, projects=None):
    if projects is None:
        home = Path(os.environ.get("HOME") or os.environ.get("USERPROFILE") or Path.home())
        projects = home / ".gwt/projects"
    snapshot = {"projects": str(projects.absolute()), "entries": project_entries(projects),
                "settings": settings(projects.parent)}
    state.parent.mkdir(parents=True, exist_ok=True)
    state.write_text(json.dumps(snapshot), encoding="utf-8")
    print(f"Real HOME project stores before tests: {len(snapshot['entries'])}", flush=True)


def check_snapshot(state):
    snapshot = json.loads(state.read_text(encoding="utf-8"))
    before = set(snapshot["entries"])
    after = set(project_entries(Path(snapshot["projects"])))
    added = sorted(after - before)
    was, now = snapshot["settings"], settings(Path(snapshot["projects"]).parent)
    changed = sorted(name for name in {*was, *now} if was.get(name) != now.get(name))
    print(json.dumps({"real_home_projects": "FAIL" if added else "PASS",
                      "before": len(before), "after": len(after), "added": added,
                      "real_home_settings": "FAIL" if changed else "PASS", "changed": changed}), flush=True)
    if added or changed:
        print("Isolate the leaking fixture with ScopedGwtHome or a temporary HOME/USERPROFILE, "
              "then rerun the job. The guard leaves existing stores untouched.", flush=True)
    return 1 if added or changed else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=["snapshot", "check"])
    parser.add_argument("state", type=Path)
    args = parser.parse_args()
    if args.operation == "snapshot":
        write_snapshot(args.state)
        return 0
    return check_snapshot(args.state)


if __name__ == "__main__":
    raise SystemExit(main())
