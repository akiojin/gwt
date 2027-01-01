"""How far one 60 second refresh of the file index gets, and the next, and the next.

Every refresh runs as gwt runs it in the background: it is told to stop after 55
seconds and is killed after 60. Vectors are fake but 768 wide, so no number here
holds the time of the model. The project is gwt itself, before and after an update.
"""
import json, os, re, subprocess, sys, tempfile, time, uuid
from pathlib import Path

HERE, REPO, TREE = Path(__file__).resolve().parent, "benchmark6979000", "a" * 16
source = Path(sys.argv[1]).read_text(encoding="utf-8")
# 768 numbers as the real model gives; and say how long each part took.
source = source.replace("    DIM = 32\n", "    DIM = 768\n").replace(
    "vec = [(digest[i] / 255.0) - 0.5 for i in range(self.DIM)]",
    "vec = [(digest[i % 32] / 255.0) - 0.5 + i * 1e-4 for i in range(self.DIM)]")
TIMED = ("_file_index_v2_reuse_inputs", "_canonical_git_tree", "_canonical_base_records",
         "_capture_visible_file_records", "_plan_file_index_v2_overlay", "_plan_file_artifact",
         "_count_incompatible_artifacts", "_materialize_file_artifact_pair", "_materialize_file_index_v2_view",
         "_publish_file_index_v2_view", "_prune_file_record_pool", "_resolve_record_vector_batch")
source = source.replace('\nif __name__ == "__main__":', f'''
def _tell(name, function):
    total = [0.0]
    def call(*a, **k):
        begin = time.perf_counter()
        try:
            return function(*a, **k)
        finally:
            took = time.perf_counter() - begin
            total[0] += took
            if took > 0.3:
                print(f"PART {{name}} {{took:.1f}}", file=sys.stderr, flush=True)
    return call
for _name in {TIMED!r}:
    globals()[_name] = _tell(_name, globals()[_name])

if __name__ == "__main__":''', 1)
assert "def _tell" in source and "DIM = 768" in source
root = Path(tempfile.mkdtemp(prefix="files-minute-"))
runner = root / "runner" / "runner.py"
runner.parent.mkdir()
runner.write_text(source, encoding="utf-8")
(runner.parent / "index_path_policy.json").write_bytes((HERE / "index_path_policy.json").read_bytes())
project, home = Path(sys.argv[2]).resolve(), root / "home"
home.mkdir()


def refresh(name, qos="background", limit=55.0, kill=60.0):
    env = {**os.environ, "HOME": str(home), "USERPROFILE": str(home), "PYTHONUTF8": "1",
           "GWT_INDEX_FAKE_EMBEDDING": "1", "GWT_INDEX_COORDINATOR_ROOT": str(home / "coordinator")}
    if limit:
        env.update(GWT_INDEX_REFRESH_YIELD_AT_MS=str(int((time.time() + limit) * 1000)),
                   GWT_INDEX_REFRESH_RUN_ID=str(uuid.uuid4()))
    command = [sys.executable, str(runner), "--action", "index-files", "--repo-hash", REPO, "--project-root",
               str(project), "--mode", "full", "--qos", qos, "--worktree-hash", TREE, "--scope", "files",
               "--file-index-protocol", "v2"]
    begin = time.perf_counter()
    child = subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    killed = False
    try:
        out, err = child.communicate(timeout=kill)
    except subprocess.TimeoutExpired:
        child.kill()
        out, err = child.communicate()
        killed = True
    took = time.perf_counter() - begin
    answer = {}
    try:
        answer = json.loads(out.decode("utf-8", "replace").strip().splitlines()[-1])
    except (IndexError, ValueError):
        pass
    parts = re.findall(r"PART (\S+) (\S+)", err.decode("utf-8", "replace"))
    progress = [json.loads(path.read_text(encoding="utf-8")) for path in home.rglob("build-progress.json")]
    vectors = sum(1 for path in (home / ".gwt").rglob("cas/**/*") if path.is_file())
    print(f"{took:6.1f} s | {name} | {'KILLED' if killed else 'ended'} | "
          + json.dumps({key: answer.get(key) for key in ("ok", "yielded", "budget_exhausted", "published", "already_active", "error")
                        if answer.get(key) is not None})
          + f" | done {[(item.get('done'), item.get('total')) for item in progress]} | vectors kept {vectors}", flush=True)
    print("         " + ", ".join(f"{part} {seconds}" for part, seconds in parts), flush=True)
    if child.returncode and not killed:
        print(err.decode("utf-8", "replace")[-1500:], flush=True)
    return bool(answer.get("published") or answer.get("already_active"))


def git(*args):
    subprocess.run(["git", "-C", str(project), *args], check=True, capture_output=True)


old, new = sys.argv[3], sys.argv[4]
git("update-ref", "refs/remotes/origin/develop", old)
git("checkout", "-q", "--detach", old)
for turn in range(1, 8):
    if refresh(f"from nothing, refresh {turn}"):
        break
else:
    refresh("finished without a limit", qos="interactive", limit=None, kill=600)
refresh("again with nothing changed")
git("update-ref", "refs/remotes/origin/develop", new)
git("checkout", "-q", "--detach", new)
for turn in range(1, 5):
    if refresh(f"after the update, refresh {turn}"):
        break
