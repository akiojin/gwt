"""The first minute of a background index refresh, with the real model.

Times what gwt does inside its 60 second limit right after an update: two cold
checks of the search tools, then one Issue refresh. Synthetic Issues only.
"""
import hashlib, json, os, random, shutil, subprocess, sys, tempfile, time, uuid
from pathlib import Path

HERE, REPO = Path(__file__).resolve().parent, "benchmark6979000"
WORDS = [hashlib.sha256(str(n).encode()).hexdigest()[: 3 + n % 9] for n in range(4000)]
ISSUES, CHANGED = int(os.environ.get("BENCH_ISSUES", "150")), 40


def text(rng, size):
    out = ""
    while len(out) < size:
        out += rng.choice(WORDS) + " "
    return out


def write(cache, number, title):
    entry = cache / str(number)
    entry.mkdir(parents=True, exist_ok=True)
    (entry / "meta.json").write_text(json.dumps(
        {"number": number, "title": title, "labels": ["bug"], "state": "open"}), encoding="utf-8")
    (entry / "body.md").write_text(text(random.Random(title), 1700), encoding="utf-8")


def run(name, command, home, extra=None):
    env = {**os.environ, "HOME": str(home), "USERPROFILE": str(home), "PYTHONUTF8": "1",
           "GWT_INDEX_COORDINATOR_ROOT": str(home / "coordinator"), **(extra or {})}
    begin = time.perf_counter()
    done = subprocess.run(command, env=env, capture_output=True, text=True, encoding="utf-8", errors="replace")
    took = time.perf_counter() - begin
    last = (done.stdout.strip().splitlines() or [""])[-1][:400]
    print(f"{took:7.1f} s | {name} | exit {done.returncode} | {last}", flush=True)
    if done.returncode:
        print(done.stderr[-1500:], flush=True)
    return took


def refresh(runner, home, qos, limit=None):
    extra = {} if limit is None else {
        "GWT_INDEX_REFRESH_YIELD_AT_MS": str(int((time.time() + limit) * 1000)),
        "GWT_INDEX_REFRESH_RUN_ID": str(uuid.uuid4())}
    return [sys.executable, str(runner), "--action", "index-issues", "--repo-hash", REPO, "--project-root",
            str(home), "--mode", "incremental", "--qos", qos], extra


root = Path(tempfile.mkdtemp(prefix="first-minute-"))
seed = root / "seed"
cache = seed / ".gwt/cache/issues" / REPO
for number in range(1, ISSUES + 1):
    write(cache, number, f"Issue {number}")
(cache / "source-revision").write_text(str(uuid.uuid4()), encoding="utf-8")
run("first import of chromadb", [sys.executable, "-c", "import chromadb"], seed)
run("again", [sys.executable, "-c", "import chromadb"], seed)
command, extra = refresh(HERE / "rc10.py", seed, "interactive")
run(f"seed index of {ISSUES}, model download included", command, seed, extra)
for turn in range(2):
    for version in ("rc10", "rc42") if turn == 0 else ("rc42", "rc10"):
        home = root / f"{version}-{turn}"
        shutil.copytree(seed, home)
        runner = home / "runner" / f"{version}.py"  # A fresh path, as after an update.
        runner.parent.mkdir()
        shutil.copy(HERE / f"{version}.py", runner)
        shutil.copy(HERE / "index_path_policy.json", runner.parent)
        cache = home / ".gwt/cache/issues" / REPO
        for number in range(1, CHANGED + 1):
            write(cache, number, f"Changed {turn} {number}")
        (cache / "source-revision").write_text(str(uuid.uuid4()), encoding="utf-8")
        total = run(f"{version} check 1", [sys.executable, "-c", "import chromadb"], home)
        total += run(f"{version} check 2", [sys.executable, str(runner), "--action", "probe"], home)
        for again in range(4):
            command, extra = refresh(runner, home, "background", max(1, 55 - (total if again == 0 else 0)))
            run(f"{version} refresh {again + 1} of {CHANGED} changed", command, home, extra)
        command, extra = refresh(runner, home, "background", 55)
        run(f"{version} no model hub", command, home, {**extra, "HF_HUB_OFFLINE": "1"})
