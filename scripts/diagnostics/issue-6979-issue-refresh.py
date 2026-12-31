"""Cost of one Issue-index refresh and one search, for one or two versions of the runner.

    mkdir -p /tmp/b
    git show origin/develop:crates/gwt-core/runtime/chroma_index_runner.py > /tmp/b/before.py
    cp crates/gwt-core/runtime/index_path_policy.json /tmp/b/
    python scripts/diagnostics/issue-6979-issue-refresh.py --runner before=/tmp/b/before.py \\
        --runner after=crates/gwt-core/runtime/chroma_index_runner.py --output /tmp/b/out.json

It needs chromadb and portalocker from project_index_requirements.txt, and no
model. BENCH_SMALL=1 uses a small index, BENCH_STORE_CALLS=1 times store calls.

Every runner gets its own HOME with the same generated Issue cache and the same
trace of changes. Vectors are fake but 768 wide, so the store has its real size;
the time of the model itself is not part of any number. Each refresh is a fresh
process, measured from inside after its imports.
"""
from __future__ import annotations

import argparse, collections, ctypes, hashlib, importlib.util, itertools, json, os, random
import shutil, subprocess, sys, tempfile, time, uuid
from pathlib import Path

REPO = "benchmark6979000"
SMALL = os.environ.get("BENCH_SMALL") == "1"
OPEN_ISSUES, CLOSED_ISSUES, SPECS, SECTIONS = (175, 200, 20, 20) if SMALL else (175, 6000, 190, 35)
WORDS = [hashlib.sha256(str(n).encode()).hexdigest()[: 3 + n % 9] for n in range(4000)]
CASES = ("nothing indexed changed", "one label", "one title")


def text(rng, size):
    out, length = [], 0
    while length < size:
        word = rng.choice(WORDS)
        out.append(word)
        length += len(word) + 1
    return " ".join(out)


def write_issue(cache, number, **meta):
    entry = cache / str(number)
    entry.mkdir(parents=True, exist_ok=True)
    path = entry / "meta.json"
    old = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {
        "number": number, "title": f"Issue {number}", "labels": ["bug"], "state": "open"}
    path.write_text(json.dumps({**old, **meta}), encoding="utf-8")
    return entry


def stamp(cache):
    (cache / "source-revision").write_text(str(uuid.uuid4()), encoding="utf-8")


def seed(cache):
    rng = random.Random(6979)
    for number in range(1, OPEN_ISSUES + CLOSED_ISSUES + 1):
        entry = write_issue(cache, number, title=f"Issue {number} {text(rng, 40)}",
                            state="open" if number <= OPEN_ISSUES else "closed")
        (entry / "body.md").write_text(text(rng, rng.choice((400, 1700, 1700, 6000))), encoding="utf-8")
    for number in range(20001, 20001 + SPECS):
        entry = write_issue(cache, number, title=f"SPEC {number} {text(rng, 40)}")
        (entry / "body.md").write_text("<!-- gwt-spec id=x version=1 -->\n" + text(rng, 200), encoding="utf-8")
        (entry / "sections").mkdir(exist_ok=True)
        (entry / "sections/spec.md").write_text("\n\n".join(
            f"## Part {part}\n{text(rng, rng.randint(300, 1600))}" for part in range(SECTIONS)), encoding="utf-8")
    stamp(cache)


def change(cache, case, step):
    if case == CASES[0]:  # A closed Issue gets a label: closed Issues are not in the index.
        write_issue(cache, OPEN_ISSUES + 1 + step, labels=["bug", f"step-{step}"])
    elif case == CASES[1]:
        write_issue(cache, 1 + step, labels=["bug", f"step-{step}"])
    else:
        write_issue(cache, 50 + step, title=f"Changed title {step}")
    stamp(cache)


def io_counters():
    if sys.platform == "linux":
        values = dict(line.split(": ") for line in Path("/proc/self/io").read_text().splitlines())
        return {"asked_to_write": int(values["wchar"]), "sent_to_disk": int(values["write_bytes"]),
                "asked_to_read": int(values["rchar"])}
    if os.name == "nt":
        class Counters(ctypes.Structure):
            _fields_ = [(name, ctypes.c_ulonglong) for name in (
                "reads", "writes", "others", "read_bytes", "write_bytes", "other_bytes")]
        counters = Counters()
        kernel = ctypes.windll.kernel32
        kernel.GetCurrentProcess.restype = ctypes.c_void_p
        kernel.GetProcessIoCounters.argtypes = [ctypes.c_void_p, ctypes.POINTER(Counters)]
        kernel.GetProcessIoCounters(kernel.GetCurrentProcess(), ctypes.byref(counters))
        return {"asked_to_write": counters.write_bytes, "asked_to_read": counters.read_bytes}
    return {}


def load(path):
    spec = importlib.util.spec_from_file_location("bench_runner", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module._FakeEmbeddingModel.DIM = 768

    def encode(self, texts, **_):
        out = []
        for item in texts:  # Bag of words, so that searches have a meaningful order.
            vector = [0.001] * 768
            for word in item.split():
                digest = hashlib.sha256(word.encode()).digest()
                vector[int.from_bytes(digest[:4], "big") % 768] += 1.0 if digest[4] & 1 else -1.0
            out.append(vector)
        return out

    module._FakeEmbeddingModel.encode = encode
    return module


def arguments(home):
    return dict(repo_hash=REPO, project_root=str(home), db_root=home / "index")


def worker(args):
    import chromadb  # noqa: F401  Import cost is the same for every version.
    runner = load(args.path)
    home = args.home
    if args.worker == "refresh":
        phases = collections.Counter()
        for name in ("_load_issue_records", "_load_cached_issue_documents", "_issue_source_fingerprint",
                     "_record_source_fingerprint", "_verified_issue_members", "_open_issue_pool_for_build",
                     "_prune_issue_record_pool", "_fsync_file_index_v2_directory", "_issue_status_v2",
                     "_publish_generation", "write_manifest", "_open_chroma_collection"):
            function = getattr(runner, name)

            def timed(*a, _function=function, _name=name, **k):
                begin = time.perf_counter()
                try:
                    return _function(*a, **k)
                finally:
                    phases[_name] += (time.perf_counter() - begin) * 1000
                    phases[_name + ".calls"] += 1
            setattr(runner, name, timed)
        with_store = os.environ.get("BENCH_STORE_CALLS") == "1"
        if with_store:
            from chromadb.api.models.Collection import Collection
            for name in ("get", "upsert", "delete", "count"):
                function = getattr(Collection, name)

                def store_call(*a, _function=function, _name=name, **k):
                    label = "store." + _name + ("+vectors" if "embeddings" in (k.get("include") or ()) else "")
                    begin, used = time.perf_counter(), time.process_time()
                    try:
                        return _function(*a, **k)
                    finally:
                        phases[label] += (time.perf_counter() - begin) * 1000
                        phases[label + ".cpu"] += (time.process_time() - used) * 1000
                        phases[label + ".calls"] += 1
                setattr(Collection, name, store_call)
        before, cpu, wall = io_counters(), time.process_time(), time.perf_counter()
        result = runner.action_index_issues_v2(**arguments(home), qos=args.qos,
                                               respect_ttl=args.respect_ttl, mode="incremental")
        wall, cpu = time.perf_counter() - wall, time.process_time() - cpu
        after = io_counters()
        return {"wall_ms": wall * 1000, "cpu_ms": cpu * 1000,
                **{key: after[key] - before[key] for key in before},
                "phases": {key: round(value, 1) for key, value in phases.items()}, "result": result}
    if args.worker == "probe":
        db = runner.resolve_db_path(REPO, None, "issues", home / "index")
        ids = list(runner._active_issue_members(db).values())
        client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")

        def read(size, include):
            for start in range(0, len(ids), size):
                collection.get(ids=ids[start:start + size], include=include)

        def pages(size):
            for offset in range(0, collection.count(), size):
                collection.get(limit=size, offset=offset, include=[])
        probes = {"count": collection.count, "all ids at once": lambda: collection.get(include=[]),
                  **{f"id pages of {size}": lambda size=size: pages(size) for size in (128, 1024)},
                  **{f"{'ids' if not include else 'texts'} by {size} ids": lambda size=size, include=include: read(size, include)
                     for include in ([], ["documents", "metadatas"]) for size in (128, 1024, 4096)}}
        report = {}
        for name, probe in probes.items():
            costs = []
            for _ in range(3):
                begin, cpu = time.perf_counter(), time.process_time()
                probe()
                costs.append((round((time.perf_counter() - begin) * 1000), round((time.process_time() - cpu) * 1000)))
            report[name] = sorted(costs)[1]
        runner._close_chroma_client(client)
        return report
    # What readers get: the records with their vectors, and the answers to searches.
    db = runner.resolve_db_path(REPO, None, "issues", args.home / "index")
    members = runner._active_issue_members(db)
    logical = {value: key for key, value in members.items()}
    client, collection = runner._open_chroma_collection(runner._issue_record_pool(db), "issues")
    try:
        got = collection.get(ids=list(logical), include=["documents", "metadatas", "embeddings"])
        records = sorted((logical[key], document, metadata, [round(float(value), 5) for value in vector])
                         for key, document, metadata, vector in zip(
                             got["ids"], got["documents"], got["metadatas"], got["embeddings"]))
    finally:
        runner._close_chroma_client(client)
    rng, answers, costs = random.Random(1), [], []
    queries = [text(rng, 40) for _ in range(20)] + [
        f"Changed title {n}" for n in range(3)] + [f"Issue {n}" for n in (1, 7, 100, 150)]
    for query in queries:
        begin, cpu = time.perf_counter(), time.process_time()
        found = runner.action_search_multi_v2(REPO, None, str(home), query, 10, ["issues", "specs"], db_root=home / "index")
        costs.append(((time.perf_counter() - begin) * 1000, (time.process_time() - cpu) * 1000))
        assert found.get("ok"), found
        answers.append([[item.get("number"), item.get("spec_id"), item.get("title"), item.get("labels"),
                         round(item["distance"], 5)] for key in ("issueResults", "specResults") for item in found[key]])
    import numpy
    matrix = numpy.array([record[3] for record in records], dtype=float)
    matrix /= numpy.linalg.norm(matrix, axis=1, keepdims=True)
    is_issue = numpy.array([record[2]["record_kind"] == "issue" for record in records])
    near = 0
    for query, answer in zip(queries, answers):
        vector = numpy.array(runner.E5EmbeddingFunction().embed_query(query)[0])
        distance = 1 - matrix @ (vector / numpy.linalg.norm(vector))
        for wanted, kind in ((is_issue, "number"), (~is_issue, "spec_id")):
            limit = sorted(distance[wanted])[9]
            near += sum(1 for item in answer if (item[0] if kind == "number" else item[1]) is not None and item[4] <= limit + 1e-4)
    health = runner._issue_status_v2(REPO, db_root=home / "index")
    return {"exact_hits": near, "exact_of": len(queries) * 20, "records": hashlib.sha256(json.dumps(records, sort_keys=True).encode()).hexdigest(),
            "record_count": len(records), "search_costs": costs, "answers": answers, "healthy": health["healthy"], "reason": health["reason"]}


def files(root):
    out = {}
    for path in root.rglob("*"):
        if path.is_file():
            stat = path.stat()
            out[str(path.relative_to(root))] = (stat.st_mtime_ns, stat.st_size, stat.st_ino)
    return out


def child(path, home, kind, respect_ttl=False, qos="background"):
    env = {**os.environ, "HOME": str(home), "USERPROFILE": str(home), "GWT_INDEX_FAKE_EMBEDDING": "1",
           "GWT_INDEX_COORDINATOR_ROOT": str(home / "coordinator"), "PYTHONUTF8": "1",
           "ANONYMIZED_TELEMETRY": "False"}
    run = subprocess.run([sys.executable, __file__, "--worker", kind, "--path", str(path), "--home", str(home), "--qos", qos,
                          *(["--respect-ttl"] if respect_ttl else [])], env=env, capture_output=True, text=True,
                         encoding="utf-8")
    if run.returncode:
        raise SystemExit(run.stdout[-3000:] + run.stderr[-6000:])
    return json.loads(run.stdout.splitlines()[-1])


def middle(values):
    return sorted(values)[len(values) // 2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", action="append", default=[])
    parser.add_argument("--repeat", type=int, default=5)
    parser.add_argument("--output", type=Path, default=Path("issue-refresh.json"))
    parser.add_argument("--worker"), parser.add_argument("--path"), parser.add_argument("--home", type=Path)
    parser.add_argument("--respect-ttl", action="store_true"), parser.add_argument("--qos", default="background")
    args = parser.parse_args()
    if args.worker:
        print(json.dumps(worker(args)))
        return
    root = Path(tempfile.mkdtemp(prefix="issue-refresh-"))
    runners = dict(item.split("=", 1) for item in args.runner)
    report, homes = {"platform": sys.platform, "versions": {}}, {}
    first = root / "seed"
    seed(first / ".gwt/cache/issues" / REPO)
    built = child(next(iter(runners.values())), first, "refresh", qos="interactive")
    assert built["result"]["ok"], built
    print("first build", round(built["wall_ms"]), "ms", built["result"], flush=True)
    for name in runners:  # All versions start from the same index.
        homes[name] = root / name
        shutil.copytree(first, homes[name])
        report["versions"][name] = {case: [] for case in CASES}
    for step in range(args.repeat):
        for case in CASES:
            # Alternate the order so that neither version always runs on a warm machine.
            for name in (list(runners) if step % 2 else list(runners)[::-1]):
                home = homes[name]
                change(home / ".gwt/cache/issues" / REPO, case, step)
                old = files(home / "index")
                time.sleep(0.05)
                run = child(runners[name], home, "refresh", respect_ttl=True)
                assert run["result"]["ok"], run
                new = files(home / "index")
                changed = {key: value[1] for key, value in new.items() if old.get(key) != value}
                run["changed_files"] = changed
                run["json_bytes"] = sum(size for key, size in changed.items() if key.endswith(".json"))
                report["versions"][name][case].append(run)
    print("probe (wall ms, cpu ms)", json.dumps(child(next(iter(runners.values())), first, "probe")), flush=True)
    states = {name: child(path, homes[name], "state") for name, path in runners.items()}
    report["states"] = states
    for case in CASES:
        for name in runners:
            runs = report["versions"][name][case]
            keys = [key for key in ("wall_ms", "cpu_ms", "asked_to_write", "sent_to_disk", "asked_to_read", "json_bytes")
                    if key in runs[0]]
            print(f"{case} | {name} | " + " ".join(f"{key}={middle([run[key] for run in runs]):,.0f}" for key in keys)
                  + f" max_wall={max(run['wall_ms'] for run in runs):,.0f} | "
                  + json.dumps({key: runs[-1]["result"].get(key) for key in ("newly_embedded", "vectors_copied", "unchanged", "skipped")}))
            last = runs[-1]
            print("   ", json.dumps(last["phases"]))
            print("   ", json.dumps(last["changed_files"]))
    for name, state in states.items():
        wall, cpu = zip(*state["search_costs"])
        print(f"one search of Issues and SPECs | {name} | wall_ms={middle(wall):,.0f} cpu_ms={middle(cpu):,.0f} max_wall={max(wall):,.0f}")
    print("records", {name: (state["record_count"], state["records"][:16], state["healthy"]) for name, state in states.items()})
    if len(states) > 1:
        print("of the exact nearest records, found:", {name: f"{state['exact_hits']}/{state['exact_of']}" for name, state in states.items()})
    for left, right in itertools.combinations(states, 2):
        same = sum(one == other for one, other in zip(states[left]["answers"], states[right]["answers"]))
        print(f"{left} and {right}: same records and vectors: {states[left]['records'] == states[right]['records']}; "
              f"searches answered alike to the last place: {same} of {len(states[left]['answers'])}")
    args.output.write_text(json.dumps(report, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
