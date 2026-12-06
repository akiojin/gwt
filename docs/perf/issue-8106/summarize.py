"""Summarise the P03 samples of the interleaved control/treatment gate runs.

Usage: python3 docs/perf/issue-8106/summarize.py
Percentiles are nearest-rank, as in docs/perf/README.md.
"""
import json
import math
from pathlib import Path

HERE = Path(__file__).parent
# r3-r7 explored the host's load; r8-r10 were declared as the judging set
# before they ran (see README.md).
EXPLORATION = ["r3", "r4", "r5", "r6", "r7"]
JUDGING = ["r8", "r9", "r10"]


def rank(values, q):
    ordered = sorted(values)
    return ordered[max(0, math.ceil(q * len(ordered)) - 1)]


def row(label, values):
    print(f"| {label} | {len(values)} | {rank(values, 0.5):.1f} | {rank(values, 0.95):.1f} | {max(values):.1f} |")


def p03(name):
    return next(route for route in json.loads((HERE / name).read_text()) if route["path"] == "P03")


for title, rounds in (("judging set r8-r10", JUDGING), ("exploration r3-r7", EXPLORATION), ("all rounds", EXPLORATION + JUDGING)):
    print(f"\n### {title}\n\n| run | n | p50 ms | p95 ms | max ms |\n|---|---:|---:|---:|---:|")
    for arm in ("control", "treatment"):
        every, empty, shells, transferred, early = [], [], [], [], 0
        for round_name in rounds:
            both = []
            for theme in ("dark", "light"):
                route = p03(f"{round_name}-{arm}-{theme}.json")
                samples = route["samples_ms"]
                assert route["n"] == 20, (round_name, arm, theme, route["n"])
                both += samples
                empty += samples[0::2]
                shells += samples[1::2]
                transferred += [switch["transferred_bytes"] for switch in route["switches"]]
                early += sum(switch["socket_ms"] < switch["app_js_ms"] for switch in route["switches"])
            every += both
            if len(rounds) <= 5:
                row(f"{arm} {round_name}", both)
        row(f"{arm}, pooled", every)
        row(f"{arm}, to the empty Project", empty)
        row(f"{arm}, to the Project with 20 Shells", shells)
        print(f"<!-- {arm}: transferred per switch {min(transferred)}..{max(transferred)} bytes; "
              f"connection before app.js in {early}/{len(transferred)} switches -->")
