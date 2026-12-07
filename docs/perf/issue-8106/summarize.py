"""Summarise the P03 samples of the interleaved control/treatment gate runs.

Usage: python3 docs/perf/issue-8106/summarize.py
Percentiles are nearest-rank, as in docs/perf/README.md.
"""
import json
import math
from pathlib import Path

HERE = Path(__file__).parent
# r14-r16 measure the delivered change and were declared as the judging set
# before they ran. r11-r13 measured it without the deferred terminals, and
# r3-r10 an earlier treatment that opened only the Project connection early
# (see README.md).
EARLIER_LOADED = ["r3", "r4", "r5", "r6", "r7"]
EARLIER = ["r8", "r9", "r10"]
WITHOUT_DEFERRED_TERMINALS = ["r11", "r12", "r13"]
JUDGING = ["r14", "r15", "r16"]


def rank(values, q):
    ordered = sorted(values)
    return ordered[max(0, math.ceil(q * len(ordered)) - 1)]


def row(label, values):
    print(f"| {label} | {len(values)} | {rank(values, 0.5):.1f} | {rank(values, 0.95):.1f} | {max(values):.1f} |")


def p03(name):
    return next(route for route in json.loads((HERE / name).read_text()) if route["path"] == "P03")


for title, rounds in (("judging set r14-r16", JUDGING),
                      ("treatment without deferred terminals r11-r13", WITHOUT_DEFERRED_TERMINALS),
                      ("earlier treatment r8-r10", EARLIER),
                      ("earlier treatment under load r3-r7", EARLIER_LOADED),
                      ("earlier treatment r3-r10", EARLIER_LOADED + EARLIER)):
    print(f"\n### {title}\n\n| run | n | p50 ms | p95 ms | max ms |\n|---|---:|---:|---:|---:|")
    for arm in ("control", "treatment"):
        every, empty, shells, transferred, early, parsing, terminals = [], [], [], [], 0, 0, []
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
                # Recorded from r14 on.
                parsing += sum(switch.get("socket_while_parsing", False) for switch in route["switches"])
                terminals += [switch["terminals_before_first_frame"] for switch in route["switches"]
                              if "terminals_before_first_frame" in switch]
            every += both
            if len(rounds) <= 5:
                row(f"{arm} {round_name}", both)
        row(f"{arm}, pooled", every)
        row(f"{arm}, to the empty Project", empty)
        row(f"{arm}, to the Project with 20 Shells", shells)
        print(f"<!-- {arm}: transferred per switch {min(transferred)}..{max(transferred)} bytes; "
              f"connection before app.js in {early}/{len(transferred)} switches -->")
        if terminals:
            print(f"<!-- {arm}: connection while the document was parsing in {parsing}/{len(transferred)} switches; "
                  f"terminals opened before the first frame {min(terminals)}..{max(terminals)} -->")
