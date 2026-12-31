#!/usr/bin/env python3
"""Measure the document ranks returned by the public gwt search command."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
DATASET = ROOT / "scripts/fixtures/search-quality/queries.json"
TARGET_KINDS = {"specs": "spec_file", "issues": "issue", "files": "file"}
TOP_K = 10

# semantic-search-infrastructure FR-456
def load_cases(contents):
    cases = json.loads(contents)
    if not isinstance(cases, list) or not 30 <= len(cases) <= 50:
        raise ValueError("expected 30 to 50 benchmark queries")

    ids = set()
    counts = dict.fromkeys(TARGET_KINDS, 0)
    for case in cases:
        if not isinstance(case, dict):
            raise ValueError("expected a benchmark query object")
        case_id = case.get("id")
        for key in ("id", "scope", "query", "reason"):
            if not isinstance(case.get(key), str) or not case[key].strip():
                raise ValueError(f"{case_id}: missing {key}")
        scope = case["scope"]
        if case_id in ids or scope not in counts:
            raise ValueError(f"{case_id}: repeated ID or unknown scope {scope}")
        expected = case.get("expected")
        if scope == "issues":
            valid = type(expected) is int and expected > 0
        else:
            valid = (isinstance(expected, str) and bool(expected)
                     and not PurePosixPath(expected).is_absolute()
                     and ".." not in PurePosixPath(expected).parts)
        if not valid:
            raise ValueError(f"{case_id}: invalid expected document")
        ids.add(case_id)
        counts[scope] += 1
    if min(counts.values()) < 10:
        raise ValueError("expected at least 10 queries per scope")
    return cases


# semantic-search-infrastructure FR-457
def search(gwtd, case):
    case_id = case["id"]
    envelope = {
        "schema_version": 1,
        "operation": "search",
        "params": {
            "query": case["query"],
            "scopes": [case["scope"]],
            "match_mode": "semantic",
            "n_results": TOP_K,
        },
    }
    try:
        proc = subprocess.run(
            [gwtd], input=json.dumps(envelope), capture_output=True,
            encoding="utf-8", cwd=ROOT, timeout=120,
        )
        response = json.loads(proc.stdout)
    except subprocess.TimeoutExpired as error:
        raise ValueError(f"{case_id}: search timed out after 120 seconds") from error
    except (OSError, ValueError) as error:
        raise ValueError(f"{case_id}: could not read search response: {error}") from error
    if not isinstance(response, dict):
        raise ValueError(f"{case_id}: expected a search response object")
    data = response.get("data")
    if proc.returncode or response.get("ok") is not True or not isinstance(data, dict):
        detail = response.get("error") or proc.stderr.strip() or f"exit {proc.returncode}"
        raise ValueError(f"{case_id}: search failed: {detail}")
    if data.get("ok") is not True or not isinstance(data.get("results"), list):
        raise ValueError(f"{case_id}: incomplete search response")
    if data.get("partial") or data.get("unavailable_scopes"):
        raise ValueError(f"{case_id}: incomplete scopes: {data.get('unavailable_scopes', [])}")
    for result in data["results"]:
        if not isinstance(result, dict) or not isinstance(result.get("target"), dict):
            raise ValueError(f"{case_id}: malformed search result")
    return data


def metrics(rows):
    ranks = [row["rank"] for row in rows if row["rank"] is not None]
    count = len(rows)
    return {
        "queries": count,
        "hit_at_5": sum(rank <= 5 for rank in ranks) / count,
        "hit_at_10": len(ranks) / count,
        "mrr_at_10": sum(1 / rank for rank in ranks) / count,
    }


def evaluate(cases, lookup):
    rows = []
    for case in cases:
        scope = case["scope"]
        data = lookup(case)
        field = "number" if scope == "issues" else "path"
        rank = None
        for position, result in enumerate(data["results"][:TOP_K], 1):
            target = result["target"]
            if (
                result.get("scope") == scope
                and target.get("kind") == TARGET_KINDS[scope]
                and target.get(field) == case["expected"]
            ):
                rank = position
                break
        rows.append({
            "id": case["id"],
            "scope": scope,
            "rank": rank,
            "stale_scopes": data.get("stale_scopes", []),
        })
    return {
        "overall": metrics(rows),
        "by_scope": {
            scope: metrics([row for row in rows if row["scope"] == scope])
            for scope in TARGET_KINDS
        },
        "queries": rows,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gwtd", default=os.environ.get("GWT_BIN_PATH") or "gwtd")
    args = parser.parse_args()
    # Resolve before starting the child with the repository as its cwd.
    gwtd = str(Path(args.gwtd).resolve()) if Path(args.gwtd).is_file() else args.gwtd
    try:
        contents = DATASET.read_bytes()
        report = evaluate(load_cases(contents), lambda case: search(gwtd, case))
        report["schema_version"] = 1
        report["dataset_sha256"] = hashlib.sha256(contents).hexdigest()
        print(json.dumps(report, indent=2, allow_nan=False))
    except (OSError, ValueError) as error:
        print(f"search quality: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
