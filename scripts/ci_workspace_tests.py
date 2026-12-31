#!/usr/bin/env python3
"""Verify that workspace shards executed the unpartitioned test set exactly once."""
import argparse
import json
import math
from pathlib import Path
import xml.etree.ElementTree as ET


def inventory(data):
    result = {}
    for binary, suite in data["rust-suites"].items():
        for name, test in suite["testcases"].items():
            ignored = test["ignored"]
            selected = test["filter-match"]["status"] == "matches"
            if not ignored and not selected:
                raise ValueError(f"inventory excludes non-ignored test: {binary}::{name}")
            result[(binary, name)] = ignored
    if not result:
        raise ValueError("empty test inventory")
    return result


def durations(xml, phase):
    result = {}
    for suite in ET.fromstring(xml).iter("testsuite"):
        for test in suite.findall("testcase"):
            key = (test.get("classname", suite.attrib["name"]), test.attrib["name"])
            if key in result:
                raise ValueError(f"duplicate JUnit test: {key}")
            if any(test.find(tag) is not None for tag in ("failure", "error", "skipped", "rerun", "flakyFailure", "flakyError")):
                raise ValueError(f"{phase}: JUnit contains failed, retried or skipped test: {key}")
            seconds = float(test.attrib["time"])
            if not math.isfinite(seconds) or seconds < 0:
                raise ValueError(f"invalid JUnit duration: {key}")
            result[key] = seconds
    if not result:
        raise ValueError("empty JUnit report")
    return result


def verify_shards(root, count):
    expected_paths = {root / f"workspace-tests-{index}" for index in range(1, count + 1)}
    if count < 1 or set(root.glob("workspace-tests-*")) != expected_paths:
        raise ValueError("missing or unexpected workspace shard artifacts")
    baseline, executed, counts = None, set(), []
    for shard in sorted(expected_paths):
        listed = inventory(json.loads(
            (shard / "workspace-test-evidence/inventory.json").read_text(encoding="utf-8")))
        if baseline is None:
            baseline = listed
        elif listed != baseline:
            raise ValueError(f"{shard.name}: unpartitioned inventory or ignored status differs")
        cases = set(durations((shard / "nextest/ci/junit.xml").read_text(encoding="utf-8"), shard.name))
        if executed & cases:
            raise ValueError(f"{shard.name}: tests executed in multiple shards: {sorted(executed & cases)}")
        executed.update(cases)
        counts.append(len(cases))
    expected = {key for key, ignored in baseline.items() if not ignored}
    if executed != expected:
        raise ValueError(f"shard execution differs from unpartitioned inventory: "
                         f"missing={sorted(expected - executed)}, unexpected={sorted(executed - expected)}")
    return {"total": len(baseline), "executed": len(executed),
            "ignored": len(baseline) - len(executed), "per_shard": counts}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--shards", type=int, required=True)
    args = parser.parse_args()
    print(json.dumps(verify_shards(args.root, args.shards), indent=2))
