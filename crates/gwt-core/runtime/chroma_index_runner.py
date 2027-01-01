#!/usr/bin/env python3
"""ChromaDB project index helper for gwt.

This helper is executed by Rust backend commands and returns JSON on stdout.
"""

from __future__ import annotations

import argparse
import contextlib
import datetime
import hashlib
import importlib.util
import json
import math
import os
import re
import secrets
import socket
import stat
import shutil
import subprocess
import sys
import threading
import time
import uuid
from collections import Counter
from functools import lru_cache
from pathlib import Path
from typing import Any, Callable, ContextManager, Dict, Iterable, Iterator, List, Optional, Sequence


def emit(payload: dict) -> None:
    # Keep stdout JSON ASCII-only so Windows locale encodings never corrupt output bytes.
    sys.stdout.write(json.dumps(payload, ensure_ascii=True))
    sys.stdout.flush()


# ---------------------------------------------------------------------
# Phase 70 (SPEC #1939 / Issue #3264): QoS thread caps and priority
# ---------------------------------------------------------------------

# FR-385: thread environment must be configured before torch /
# sentence-transformers are imported, so this section stays stdlib-only.
QOS_THREAD_CAPS = {"background": "2", "interactive": "4"}
QOS_THREAD_ENV_KEYS = (
    "OMP_NUM_THREADS",
    "OPENBLAS_NUM_THREADS",
    "MKL_NUM_THREADS",
    "NUMEXPR_NUM_THREADS",
    "VECLIB_MAXIMUM_THREADS",
)


def default_qos_for_action(action: str) -> str:
    """Index builds are background work; searches and light actions default
    to interactive so legacy callers keep their latency profile (FR-398)."""
    return "background" if action.startswith("index") else "interactive"


def configure_qos_threads(qos: str, *, single_query: bool = False) -> None:
    """Apply the FR-385 QoS profile: embedding thread caps (background=2 /
    interactive=4), inter-op 1, tokenizer parallelism off, and a lowered
    process priority for background work. Single-query searches use one
    thread to avoid parallel overhead and Windows Normal priority rather
    than inheriting the launching agent's BelowNormal class. Must run before
    the lazy model import; it never imports torch itself."""
    caps = QOS_THREAD_CAPS.get(qos)
    if caps is None:
        raise ValueError(f"unknown qos profile: {qos}")
    if single_query and qos == "interactive":
        caps = "1"
    for key in QOS_THREAD_ENV_KEYS:
        os.environ[key] = caps
    os.environ["TOKENIZERS_PARALLELISM"] = "false"
    torch = sys.modules.get("torch")
    if torch is not None:
        try:
            torch.set_num_threads(int(caps))
            torch.set_num_interop_threads(1)
        except Exception:
            # set_num_interop_threads raises once parallel work has started;
            # the env caps above still bound any new thread pools.
            pass
    if qos == "background":
        _lower_process_priority()
    elif single_query and os.name == "nt":
        try:
            import ctypes
            from ctypes import wintypes

            kernel = ctypes.windll.kernel32
            kernel.GetCurrentProcess.restype = wintypes.HANDLE
            kernel.SetPriorityClass.argtypes = [wintypes.HANDLE, wintypes.DWORD]
            kernel.SetPriorityClass.restype = wintypes.BOOL
            kernel.SetPriorityClass(kernel.GetCurrentProcess(), 0x00000020)  # Normal
        except OSError:
            pass


def _lower_process_priority() -> None:
    if os.name == "nt":
        try:
            import ctypes
            from ctypes import wintypes

            kernel = ctypes.windll.kernel32
            kernel.GetCurrentProcess.restype = wintypes.HANDLE
            kernel.SetPriorityClass.argtypes = [wintypes.HANDLE, wintypes.DWORD]
            kernel.SetPriorityClass.restype = wintypes.BOOL
            kernel.GetProcessWorkingSetSizeEx.argtypes = [
                wintypes.HANDLE, ctypes.POINTER(ctypes.c_size_t),
                ctypes.POINTER(ctypes.c_size_t), ctypes.POINTER(wintypes.DWORD),
            ]
            kernel.GetProcessWorkingSetSizeEx.restype = wintypes.BOOL
            kernel.SetProcessWorkingSetSizeEx.argtypes = [
                wintypes.HANDLE, ctypes.c_size_t, ctypes.c_size_t, wintypes.DWORD,
            ]
            kernel.SetProcessWorkingSetSizeEx.restype = wintypes.BOOL
            handle = kernel.GetCurrentProcess()
            minimum, maximum, limits = ctypes.c_size_t(), ctypes.c_size_t(), wintypes.DWORD()
            have_limits = kernel.GetProcessWorkingSetSizeEx(
                handle, ctypes.byref(minimum), ctypes.byref(maximum), ctypes.byref(limits)
            )
            # CPU priority alone leaves Chroma's disk I/O at normal priority.
            # Enter resource background mode before loading model/Chroma so
            # their worker threads also inherit the lower I/O priority.
            started = kernel.SetPriorityClass(handle, 0x00100000)  # BACKGROUND_BEGIN
            if started and have_limits:
                # Background mode also imposes a 32MiB hard working-set cap,
                # causing E5 to thrash. Preserve the caller's memory limits
                # while keeping the lower I/O and memory priorities.
                kernel.SetProcessWorkingSetSizeEx(handle, minimum.value, maximum.value, limits.value)
            # Background mode resets the CPU class to Normal. Restore the
            # FR-385 class while retaining background I/O; also covers failure.
            kernel.SetPriorityClass(handle, 0x00004000)  # Below Normal
        except Exception:
            pass
    else:
        try:
            # A resident worker inherits the forwarding process's nice level.
            current = os.nice(0)
            if current < 10:
                os.nice(10 - current)
        except OSError:
            pass


# ---------------------------------------------------------------------
# Phase 70: cooperative yield against the host-wide coordinator
# ---------------------------------------------------------------------

_QOS_PRIORITY_RANK = {
    "interactive-search": 0,
    "manual-rebuild": 1,
    "background": 2,
}


def _coordinator_root() -> Path:
    """Coordinator root shared with the Rust side. Resolution mirrors
    `gwt_index_root` (HOME / USERPROFILE) so both halves observe the same
    directory; `GWT_INDEX_COORDINATOR_ROOT` is the explicit override."""
    override = os.environ.get("GWT_INDEX_COORDINATOR_ROOT")
    if override:
        return Path(override)
    home = os.environ.get("HOME") or os.environ.get("USERPROFILE") or str(Path.home())
    return Path(home) / ".gwt" / "runtime" / "index-coordinator"


def _pending_higher_priority(than: str) -> bool:
    """True when a claimant with priority strictly higher than `than` is
    pending on the host-wide heavy lease (FR-389). Presence of the pending
    registration is the signal; stale files are swept by the Rust side, so
    the worst case is one unnecessary yield."""
    if than == "background" and _refresh_budget_exhausted():
        return True
    pending_dir = _coordinator_root() / "heavy.pending"
    try:
        entries = list(pending_dir.iterdir())
    except OSError:
        return False
    rank = _QOS_PRIORITY_RANK.get(than, 99)
    now_ms = int(time.time() * 1000)
    for path in entries:
        if path.suffix != ".json":
            continue
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        # Issue #4086: a reservation is a claimant with no live process behind
        # it; it counts only until its deadline (the Rust side sweeps it).
        reserved_until = data.get("reserved_until_ms")
        if isinstance(reserved_until, (int, float)) and reserved_until <= now_ms:
            continue
        if _QOS_PRIORITY_RANK.get(data.get("priority"), 99) < rank:
            return True
    return False


def _refresh_budget_exhausted() -> bool:
    """A refresh quantum cooperatively ends at the existing batch checkpoint."""
    try:
        deadline_ms = int(os.environ["GWT_INDEX_REFRESH_YIELD_AT_MS"])
    except (KeyError, ValueError):
        return False
    return int(time.time() * 1000) >= deadline_ms


# A cold model took 43 seconds to load on a Windows PC in daily use.
MODEL_LOAD_ROOM_SECONDS = 45
# The next background file refresh of this process loads the model first.
_LOAD_MODEL_FIRST = False


class _ModelLoadPostponed(Exception):
    """A cold model load would not fit into what is left of this refresh."""


def _postpone_cold_model_load(revision: Optional[str]) -> None:
    """End this background refresh instead of starting a load that it cannot end.

    gwt kills a refresh that overruns, and the load with it, so the next one
    would find the same cold model and get no further either. A resident worker
    that ends in time stays, and its next refresh begins with the load.
    """
    global _LOAD_MODEL_FIRST
    if _SEARCH_WORKER_QOS != "background" or revision in (_MODEL_CACHE or {}):
        return
    try:
        left = int(os.environ["GWT_INDEX_REFRESH_YIELD_AT_MS"]) / 1000 - time.time()
    except (KeyError, ValueError):
        return
    if left < MODEL_LOAD_ROOM_SECONDS:
        _LOAD_MODEL_FIRST = True
        raise _ModelLoadPostponed("no time left to load the embedding model")


HEAVY_PROGRESS_FILENAME = "heavy.progress.json"


def _heavy_target_stem(repo_hash: str, scope: str, worktree_hash: Optional[str] = None) -> str:
    """Coordinator target stem, mirroring `TargetKey::file_stem` on the Rust
    side (`<repo>--<scope>[--<worktree>]`, non-alphanumerics replaced)."""

    def sanitize(part: str) -> str:
        return "".join(ch if (ch.isalnum() or ch in "-_") else "_" for ch in part)

    stem = f"{sanitize(repo_hash)}--{sanitize(scope)}"
    if worktree_hash:
        stem += f"--{sanitize(worktree_hash)}"
    return stem


def _write_heavy_progress(
    target: str, done: int, total: int, batch_size: int, batch_ms: int,
    *, model_revision: Optional[str] = None,
) -> None:
    """Publish batch progress next to the heavy ticket (Issue #4086 AC-4) so
    a refused verification claimant can estimate the remaining wait. Best
    effort: a failure here never fails the build."""
    path = _coordinator_root() / HEAVY_PROGRESS_FILENAME
    payload = {
        "target": target,
        "done": int(done),
        "total": int(total),
        "batch_size": int(batch_size),
        "batch_ms": int(max(batch_ms, 0)),
        # CAS hits do not load a model. Only the expected cached revision
        # makes the current runner warm (Issue #5431).
        "model_state": "warm" if (
            _MODEL_CACHE is not None and model_revision in _MODEL_CACHE
        ) else "warming",
        "model_load_ms": _MODEL_LOAD_MS,
        "updated_at_ms": int(time.time() * 1000),
    }
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_name(f".{path.name}.tmp-{os.getpid()}")
        tmp.write_text(json.dumps(payload, ensure_ascii=True), encoding="utf-8")
        os.replace(tmp, path)
    except OSError:
        pass


INDEX_PATH_POLICY_FILE = "index_path_policy.json"
FALLBACK_INDEX_PATH_POLICY = {
    "schema_version": 1,
    "max_file_size": 1_048_576,
    "allow_paths": [
        ".gwt/work/memory.md",
        ".gwt/work/discussions.md",
        ".gwt/work/events.jsonl",
    ],
    "deny_root_prefixes": [
        ".git",
        ".claude",
        ".codex",
        ".gemini",
        ".gwt",
        "tasks",
        "specs",
    ],
    "deny_directory_names": [
        "node_modules",
        "target",
        "dist",
        "build",
        ".next",
        ".nuxt",
        "vendor",
        ".venv",
        "venv",
        ".tox",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        ".gradle",
        ".terraform",
        "coverage",
        "htmlcov",
        ".turbo",
        ".parcel-cache",
        "__pycache__",
    ],
    "deny_file_extensions": [".snap"],
    "binary_extensions": [
        ".png",
        ".jpg",
        ".jpeg",
        ".gif",
        ".bmp",
        ".ico",
        ".svg",
        ".woff",
        ".woff2",
        ".ttf",
        ".eot",
        ".otf",
        ".pdf",
        ".zip",
        ".tar",
        ".gz",
        ".bz2",
        ".xz",
        ".7z",
        ".mp3",
        ".mp4",
        ".wav",
        ".avi",
        ".mov",
        ".mkv",
        ".dmg",
        ".msi",
        ".deb",
        ".rpm",
        ".AppImage",
        ".safetensors",
        ".bin",
        ".onnx",
        ".pt",
        ".pth",
    ],
}


def load_index_path_policy() -> Dict[str, Any]:
    """Load the shared project-index path policy bundled with the runner."""
    policy_path = Path(__file__).with_name(INDEX_PATH_POLICY_FILE)
    try:
        policy = json.loads(policy_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        policy = dict(FALLBACK_INDEX_PATH_POLICY)

    merged = dict(FALLBACK_INDEX_PATH_POLICY)
    merged.update(policy)
    return merged


INDEX_PATH_POLICY = load_index_path_policy()
BINARY_EXTENSIONS = {ext.lower() for ext in INDEX_PATH_POLICY["binary_extensions"]}
MAX_FILE_SIZE = int(INDEX_PATH_POLICY["max_file_size"])
CODE_COLLECTION = "files_code"
DOC_COLLECTION = "files_docs"
LEGACY_FILE_COLLECTION = "files"

SKIP_FILE_EXTENSIONS = {ext.lower() for ext in INDEX_PATH_POLICY["deny_file_extensions"]}
SKIP_ROOT_DIRECTORIES = set(INDEX_PATH_POLICY["deny_root_prefixes"])

DOC_FILE_EXTENSIONS = {
    ".md",
    ".mdx",
    ".rst",
    ".adoc",
    ".txt",
}

DOC_ROOT_DIRECTORIES = {
    "docs",
}


def normalize_rel_path(path: Path) -> str:
    """Normalize relative paths to forward-slash form across platforms."""
    return path.as_posix()


# Names what Git keeps but a search leaves out. ripgrep reads the same file.
IGNORE_FILE = ".ignore"


def _policy_allowlisted(rel_path: str, policy: Optional[Dict[str, Any]] = None) -> bool:
    policy = policy or INDEX_PATH_POLICY
    return rel_path.strip("/") in set(policy["allow_paths"])


def _policy_denies_path(rel_path: str, policy: Optional[Dict[str, Any]] = None) -> bool:
    policy = policy or INDEX_PATH_POLICY
    rel_path = rel_path.strip("/")
    if not rel_path or _policy_allowlisted(rel_path, policy):
        return False

    parts = [part for part in rel_path.split("/") if part]
    if not parts:
        return False

    if parts[0] in set(policy["deny_root_prefixes"]):
        return True

    if any(part in set(policy["deny_directory_names"]) for part in parts):
        return True

    suffix = Path(rel_path).suffix.lower()
    return suffix in {ext.lower() for ext in policy["deny_file_extensions"]}


def load_gitignore_patterns(project_root: Path) -> List[tuple[str, str]]:
    """Load the project's own info/exclude, .gitignore and .ignore patterns."""
    return load_project_ignore_patterns(project_root)


def load_project_ignore_patterns(project_root: Path) -> List[tuple[str, str]]:
    """Load project-local ignore patterns without consulting global git ignores.

    Later patterns win, so the order is ripgrep's: info/exclude, then the
    .gitignore files from the root down, then the .ignore files from the root
    down.
    """
    policy = load_index_path_policy()
    patterns: List[tuple[str, str]] = []
    search_only: List[tuple[str, str]] = []

    info_exclude = _git_info_exclude_path(project_root)
    if info_exclude and info_exclude.is_file():
        patterns += _ignore_patterns(info_exclude.read_bytes(), "")

    for root, dirs, files in os.walk(project_root):
        root_path = Path(root)
        rel_root = root_path.relative_to(project_root)
        base_rel = "" if str(rel_root) == "." else rel_root.as_posix()

        dirs[:] = [
            d for d in dirs
            if not _policy_denies_path(
                f"{base_rel}/{d}" if base_rel else d,
                policy,
            )
        ]

        for name, found in ((".gitignore", patterns), (IGNORE_FILE, search_only)):
            if name in files:
                found += _ignore_patterns((root_path / name).read_bytes(), base_rel)

    return patterns + search_only


def _ignore_patterns(content: bytes, base_rel: str) -> List[tuple[str, str]]:
    """The patterns of one ignore file, each with the folder it is read from."""
    lines = (
        re.sub(r"(?<!\\)[ \r]+$", "", line)
        for line in content.decode("utf-8-sig", errors="replace").split("\n")
    )
    return [(base_rel, line) for line in lines if line and not line.startswith("#")]


def _git_info_exclude_path(project_root: Path) -> Optional[Path]:
    try:
        completed = subprocess.run(
            ["git", "-C", str(project_root), "rev-parse", "--git-path", "info/exclude"],
            check=False,
            capture_output=True,
            text=True,
        )
    except OSError:
        return None
    if completed.returncode != 0:
        return None
    path_text = completed.stdout.strip()
    if not path_text:
        return None
    path = Path(path_text)
    return path if path.is_absolute() else project_root / path


def _glob_to_regex(glob: str) -> Optional[str]:
    """Translate one gitignore glob; None for an unclosed bracket."""
    out = []
    pos = 0
    while pos < len(glob):
        char = glob[pos]
        at_segment_start = pos == 0 or glob[pos - 1] == "/"
        if glob.startswith("**/", pos) and at_segment_start:
            out.append("(?:.*/)?")
            pos += 3
        elif glob[pos:] == "**" and at_segment_start:
            out.append(".+")
            pos += 2
        elif char == "*":
            out.append("[^/]*")
            pos += 1
        elif char == "?":
            out.append("[^/]")
            pos += 1
        elif char == "[":
            start = pos + 1
            negated = glob[start:start + 1] in ("!", "^")
            start += negated
            # A `]` right after the opening is a member, not the end.
            end = glob.find("]", start + 1)
            if end < 0:
                return None
            members = re.sub(r"([\[&~|^])", r"\\\1", glob[start:end])
            out.append(f"(?!/)[{'^' if negated else ''}{members}]")
            pos = end + 1
        else:
            if char == "\\" and pos + 1 < len(glob):
                pos += 1
            out.append(re.escape(glob[pos]))
            pos += 1
    return "".join(out)


def _pattern_to_regex(pattern: str, base_rel: str = "") -> Optional[re.Pattern]:
    """Compile one gitignore line for `should_ignore`.

    The regex matches the named entry itself, directories with a trailing
    slash. A `!` line carries the empty group `reinclude`.
    """
    negated = pattern.startswith("!")
    glob = pattern[negated:]
    directory_only = glob.endswith("/")
    glob = glob.rstrip("/")
    anchored = "/" in glob
    glob = glob.lstrip("/")
    regex = _glob_to_regex(glob) if glob else None
    if regex is None:
        return None
    base_rel = base_rel.strip("/")
    regex = (
        ("(?P<reinclude>)" if negated else "")
        + "^" + (re.escape(base_rel) + "/" if base_rel else "")
        + ("" if anchored else "(?:.*/)?") + regex
        # `dir/*` names what is in the directory, never the directory itself.
        + (r"(?<!/)/\Z" if directory_only else r"(?<!/)/?\Z")
    )
    try:
        return re.compile(regex, re.DOTALL)
    except re.error:
        return None


@lru_cache(maxsize=16384)
def _should_ignore_cached(
    rel_path: str, compiled_patterns: tuple[re.Pattern, ...],
) -> bool:
    # As in Git, nothing below an ignored directory can be re-included.
    parent, separator, _name = rel_path.rstrip("/").rpartition("/")
    if separator and _should_ignore_cached(parent + separator, compiled_patterns):
        return True
    for pattern in reversed(compiled_patterns):
        if pattern.search(rel_path):
            return "reinclude" not in pattern.groupindex
    return False


def should_ignore(rel_path: str, compiled_patterns: Sequence[re.Pattern]) -> bool:
    """Check the pure predicate; callers still load current ignore patterns.

    A directory is named with a trailing slash.
    """
    return _should_ignore_cached(rel_path, tuple(compiled_patterns))


def is_binary_file(path: Path) -> bool:
    """Check if a file is likely binary."""
    return path.suffix.lower() in BINARY_EXTENSIONS


def classify_file_bucket(rel_path: str) -> str:
    """Classify a collected file into code/docs buckets or skip it entirely."""
    rel = Path(rel_path)
    parts = rel.parts
    suffix = rel.suffix.lower()

    if suffix in SKIP_FILE_EXTENSIONS:
        return "skip"

    if parts and parts[0] in SKIP_ROOT_DIRECTORIES:
        return "skip"

    if rel.name.lower().startswith("readme"):
        return "docs"

    if suffix in DOC_FILE_EXTENSIONS:
        return "docs"

    if parts and parts[0] in DOC_ROOT_DIRECTORIES:
        return "docs"

    return "code"


def collect_files(project_root: Path) -> List[Path]:
    """Recursively collect project files, respecting the shared path policy."""
    policy = load_index_path_policy()
    patterns = load_project_ignore_patterns(project_root)
    compiled = tuple(
        p for p in (_pattern_to_regex(pat, base) for base, pat in patterns) if p is not None
    )
    result = []
    for root, dirs, files in os.walk(project_root):
        root_path = Path(root)
        rel_root = root_path.relative_to(project_root)
        rel_root_str = rel_root.as_posix() if str(rel_root) != "." else ""

        dirs[:] = [
            d for d in dirs
            if not _policy_denies_path(
                f"{rel_root_str}/{d}" if rel_root_str else d,
                policy,
            )
            and not should_ignore(f"{rel_root_str}/{d}/" if rel_root_str else f"{d}/", compiled)
        ]

        for fname in files:
            rel = f"{rel_root_str}/{fname}" if rel_root_str else fname
            if _policy_denies_path(rel, policy):
                continue
            if should_ignore(rel, compiled):
                continue
            fpath = root_path / fname
            if is_binary_file(fpath):
                continue
            try:
                if fpath.stat().st_size > MAX_FILE_SIZE:
                    continue
            except OSError:
                continue
            result.append(fpath)
    return result


def _extract_description_from_content(rel_path: str, content: str) -> str:
    """Extract the same description from filesystem and immutable Git blobs."""
    file_path = Path(rel_path)
    suffix = file_path.suffix.lower()
    name = file_path.name.lower()
    try:
        lines = content.splitlines()
    except (AttributeError, TypeError):
        return file_path.name
    if not lines:
        return file_path.name

    if suffix == ".rs":
        for line in lines[:20]:
            stripped = line.strip()
            if stripped.startswith("//!"):
                text = stripped[3:].strip()
                if text:
                    return text
        return file_path.name

    if suffix in (".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"):
        for line in lines[:20]:
            stripped = line.strip()
            if stripped.startswith("//") and not stripped.startswith("///"):
                text = stripped[2:].strip()
                if text and not text.startswith("!"):
                    return text
            if stripped.startswith("/**"):
                text = stripped[3:].rstrip("*/").strip()
                if text:
                    return text
                for next_line in lines[1:10]:
                    next_stripped = next_line.strip().lstrip("* ").rstrip("*/").strip()
                    if next_stripped:
                        return next_stripped
                break
        return file_path.name

    if suffix == ".svelte":
        in_script = False
        for line in lines[:40]:
            stripped = line.strip()
            if "<script" in stripped:
                in_script = True
                continue
            if in_script:
                if stripped.startswith("//"):
                    text = stripped[2:].strip()
                    if text:
                        return text
                elif stripped.startswith("/**"):
                    text = stripped[3:].rstrip("*/").strip()
                    if text:
                        return text
                elif stripped and not stripped.startswith("import") and not stripped.startswith("export"):
                    break
        return file_path.name

    if suffix in (".md", ".mdx"):
        for line in lines[:10]:
            stripped = line.strip()
            if stripped.startswith("# "):
                return stripped[2:].strip()
        return file_path.name

    if suffix == ".toml" or name == "cargo.toml":
        for line in lines[:50]:
            stripped = line.strip()
            if stripped.startswith("description"):
                match = re.match(r'description\s*=\s*"(.+?)"', stripped)
                if match:
                    return match.group(1)
        return file_path.name

    if suffix in (".json", ".jsonc") and "package" in name:
        try:
            data = json.loads(content)
            if isinstance(data, dict) and "description" in data:
                return str(data["description"])
        except (json.JSONDecodeError, ValueError):
            pass
        return file_path.name

    if suffix == ".py":
        for line in lines[:10]:
            stripped = line.strip()
            if stripped.startswith('"""'):
                text = stripped[3:].removesuffix('"""').strip()
                if text:
                    return text
            if stripped.startswith("'''"):
                text = stripped[3:].removesuffix("'''").strip()
                if text:
                    return text
            if stripped.startswith("#") and not stripped.startswith("#!"):
                text = stripped[1:].strip()
                if text:
                    return text
        return file_path.name

    if suffix in (".yml", ".yaml"):
        for line in lines[:10]:
            stripped = line.strip()
            if stripped.startswith("#"):
                text = stripped[1:].strip()
                if text:
                    return text
        return file_path.name

    return file_path.name


def extract_description(file_path: Path) -> str:
    """Extract a short description from a file's content."""
    try:
        content = file_path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return file_path.name
    return _extract_description_from_content(file_path.name, content)


def action_probe() -> dict:
    """Check if chromadb is available."""
    if importlib.util.find_spec("chromadb") is None:
        return {"ok": False, "error": "Missing Python package: chromadb"}

    import chromadb  # type: ignore

    return {
        "ok": True,
        "chromadbVersion": chromadb.__version__,
        "pythonVersion": sys.version.split()[0],
        "file_index_protocols": ["legacy", "v2"],
    }


def action_index(project_root: str, db_path: str) -> dict:
    """Index all project files into ChromaDB."""
    import chromadb  # type: ignore

    root = Path(project_root).resolve()
    db = Path(db_path).resolve()
    db.mkdir(parents=True, exist_ok=True)

    start = time.monotonic()

    client = chromadb.PersistentClient(path=_chroma_store_path(db))
    code_collection = client.get_or_create_collection(
        name=CODE_COLLECTION,
        metadata={"hnsw:space": "cosine"},
    )
    doc_collection = client.get_or_create_collection(
        name=DOC_COLLECTION,
        metadata={"hnsw:space": "cosine"},
    )

    files = collect_files(root)
    current_code_ids = set()
    current_doc_ids = set()

    batch_size = 100
    total_code_indexed = 0
    total_doc_indexed = 0

    if files:
        for i in range(0, len(files), batch_size):
            batch = files[i : i + batch_size]
            code_ids = []
            code_documents = []
            code_metadatas = []
            doc_ids = []
            doc_documents = []
            doc_metadatas = []

            for fpath in batch:
                rel = str(fpath.relative_to(root))
                bucket = classify_file_bucket(rel)
                if bucket == "skip":
                    continue
                desc = extract_description(fpath)
                try:
                    size = fpath.stat().st_size
                except OSError:
                    size = 0

                payload = {
                    "path": rel,
                    "description": desc,
                    "file_type": fpath.suffix.lstrip(".") or "unknown",
                    "size": size,
                    "bucket": bucket,
                }

                if bucket == "docs":
                    current_doc_ids.add(rel)
                    doc_ids.append(rel)
                    doc_documents.append(f"{rel}: {desc}")
                    doc_metadatas.append(payload)
                else:
                    current_code_ids.add(rel)
                    code_ids.append(rel)
                    code_documents.append(f"{rel}: {desc}")
                    code_metadatas.append(payload)

            if code_ids:
                code_collection.upsert(
                    ids=code_ids,
                    documents=code_documents,
                    metadatas=code_metadatas,
                )
                total_code_indexed += len(code_ids)

            if doc_ids:
                doc_collection.upsert(
                    ids=doc_ids,
                    documents=doc_documents,
                    metadatas=doc_metadatas,
                )
                total_doc_indexed += len(doc_ids)

    try:
        existing_code = code_collection.get()
        stale_code = [eid for eid in existing_code["ids"] if eid not in current_code_ids]
        if stale_code:
            code_collection.delete(ids=stale_code)

        existing_docs = doc_collection.get()
        stale_docs = [eid for eid in existing_docs["ids"] if eid not in current_doc_ids]
        if stale_docs:
            doc_collection.delete(ids=stale_docs)
    except Exception as exc:
        print(f"Warning: stale entry cleanup failed: {exc}", file=sys.stderr)

    try:
        client.delete_collection(LEGACY_FILE_COLLECTION)
    except Exception:
        pass

    elapsed = int((time.monotonic() - start) * 1000)
    return {
        "ok": True,
        "filesIndexed": total_code_indexed + total_doc_indexed,
        "codeFilesIndexed": total_code_indexed,
        "docFilesIndexed": total_doc_indexed,
        "durationMs": elapsed,
    }


def _load_file_collection(client, name: str):
    """Load a file collection, falling back to the legacy collection for code search."""
    try:
        return client.get_collection(name)
    except Exception:
        if name == CODE_COLLECTION:
            return client.get_collection(LEGACY_FILE_COLLECTION)
        raise


def _search_file_collection(db_path: str, query: str, n_results: int, collection_name: str, missing_message: str) -> dict:
    """Search one of the file-oriented collections."""
    import chromadb  # type: ignore

    db = Path(db_path).resolve()
    if not db.is_dir():
        return {"ok": False, "error": f"Index not found at {db}"}

    client = chromadb.PersistentClient(path=_chroma_store_path(db))
    try:
        collection = _load_file_collection(client, collection_name)
    except Exception:
        return {"ok": False, "error": missing_message}

    count = collection.count()
    if count == 0:
        return {"ok": True, "results": []}

    actual_n = min(n_results, count)
    results = collection.query(query_texts=[query], n_results=actual_n)

    items = []
    if results and results["ids"] and results["ids"][0]:
        for idx, file_id in enumerate(results["ids"][0]):
            meta = results["metadatas"][0][idx] if results["metadatas"] else {}
            distance = results["distances"][0][idx] if results["distances"] else None
            items.append({
                "path": meta.get("path", file_id),
                "description": meta.get("description", ""),
                "distance": round(distance, 4) if distance is not None else None,
                "fileType": meta.get("file_type", ""),
                "size": meta.get("size", 0),
            })

    if not items:
        items = fallback_substring_search(collection, query, actual_n)

    return {"ok": True, "results": items}


def _finalize_normalized_origin(host: str, path: str) -> str:
    """Mirror gwt_core::repo_hash::finalize_normalized: lowercase host + path,
    trim surrounding slashes from the path, and strip a single `.git` suffix."""
    path = path.strip("/")
    if path.endswith(".git"):
        path = path[: -len(".git")]
    return f"{host.lower()}/{path.lower()}"


def normalize_origin_url(url: str) -> str:
    """Byte-for-byte port of gwt_core::repo_hash::normalize_origin_url.

    All of these produce `github.com/akiojin/gwt`:
      - https://github.com/akiojin/gwt.git
      - https://github.com/Akiojin/gwt
      - git@github.com:akiojin/gwt.git
      - ssh://git@github.com:22/akiojin/gwt.git
    """
    s = url.strip()
    while s.endswith("/"):
        s = s[:-1]

    # 1. SSH shorthand: git@host:user/repo[.git]
    if s.startswith("git@"):
        rest = s[len("git@"):]
        idx = rest.find(":")
        if idx != -1:
            return _finalize_normalized_origin(rest[:idx], rest[idx + 1:])

    # 2. scheme://[user[:pass]@]host[:port]/path
    scheme_end = s.find("://")
    if scheme_end != -1:
        after_scheme = s[scheme_end + 3:]
        at = after_scheme.find("@")
        after_user = after_scheme[at + 1:] if at != -1 else after_scheme
        slash = after_user.find("/")
        if slash != -1:
            host_port = after_user[:slash]
            host = host_port.split(":", 1)[0]
            return _finalize_normalized_origin(host, after_user[slash + 1:])

    # 3. Bare host/path form (already mostly normalized).
    slash = s.find("/")
    if slash != -1:
        return _finalize_normalized_origin(s[:slash], s[slash + 1:])

    return s.lower()


def compute_repo_hash(origin_url: str) -> str:
    """SHA256[:16] of the normalized origin URL (matches Rust RepoHash)."""
    return hashlib.sha256(
        normalize_origin_url(origin_url).encode("utf-8")
    ).hexdigest()[:16]


def compute_worktree_hash(worktree_path: str) -> str:
    """SHA256[:16] of the canonicalized worktree path (matches Rust WorktreeHash)."""
    return hashlib.sha256(
        str(Path(worktree_path).resolve()).encode("utf-8")
    ).hexdigest()[:16]


def _git_origin_url(project_root: str) -> Optional[str]:
    """Return the configured `origin` remote URL for `project_root`, or None.

    Uses `git remote get-url origin` (which applies any `url.*.insteadOf`
    rewrites), matching the Rust launch-time `detect_repo_hash_for_dir`.
    """
    try:
        result = subprocess.run(
            ["git", "remote", "get-url", "origin"],
            cwd=str(project_root),
            capture_output=True,
            encoding="utf-8",
            check=True,
        )
    except (subprocess.CalledProcessError, FileNotFoundError, OSError):
        return None
    url = result.stdout.strip()
    return url or None


def _derive_hashes_from_project_root(project_root: str) -> Optional[Dict[str, str]]:
    """Derive (repo_hash, worktree_hash) from a worktree path.

    Used when the caller omitted --repo-hash/--worktree-hash (e.g. an agent
    pane whose launch environment did not export GWT_REPO_HASH /
    GWT_WORKTREE_HASH). The derived hashes match the Rust canonical
    implementations so they address the same on-disk index the gwt app builds.

    Returns None when project_root is empty or no `origin` remote is found.
    """
    if not project_root:
        return None
    url = _git_origin_url(project_root)
    if not url:
        return None
    try:
        worktree_hash = compute_worktree_hash(project_root)
    except OSError:
        return None
    return {
        "repo_hash": compute_repo_hash(url),
        "worktree_hash": worktree_hash,
    }


def _legacy_to_v2_args(db_path: str) -> Optional[Dict[str, str]]:
    """Derive (repo_hash, worktree_hash, project_root) from a legacy
    `--db-path = $WORKTREE/.gwt/index` argument so the legacy entrypoints
    can transparently fall through to the v2 auto-build pipeline.

    Returns None when the path does not match the legacy pattern.
    """
    p = Path(db_path).resolve()
    # Expected layout: <worktree>/.gwt/index
    if p.name != "index":
        return None
    parent = p.parent
    if parent.name != ".gwt":
        return None
    worktree = parent.parent
    if not worktree.is_dir():
        return None
    url = _git_origin_url(str(worktree))
    if not url:
        return None
    return {
        "repo_hash": compute_repo_hash(url),
        "worktree_hash": hashlib.sha256(
            str(worktree).encode("utf-8")
        ).hexdigest()[:16],
        "project_root": str(worktree),
    }


def action_search(db_path: str, query: str, n_results: int = 10) -> dict:
    """Search implementation-focused project files (legacy entrypoint).

    Phase 8: when the legacy index path is missing, transparently fall
    through to the v2 auto-build pipeline.
    """
    legacy_db = Path(db_path).resolve()
    if not legacy_db.is_dir():
        v2 = _legacy_to_v2_args(db_path)
        if v2:
            return action_search_v2(
                action="search-files",
                repo_hash=v2["repo_hash"],
                worktree_hash=v2["worktree_hash"],
                project_root=v2["project_root"],
                query=query,
                n_results=n_results,
                no_auto_build=False,
            )
    return _search_file_collection(
        db_path,
        query,
        n_results,
        CODE_COLLECTION,
        "Collection 'files_code' not found. Run index-files first.",
    )


def action_search_docs(db_path: str, query: str, n_results: int = 10) -> dict:
    """Search project docs (legacy entrypoint with v2 auto-build fallback)."""
    legacy_db = Path(db_path).resolve()
    if not legacy_db.is_dir():
        v2 = _legacy_to_v2_args(db_path)
        if v2:
            return action_search_v2(
                action="search-files-docs",
                repo_hash=v2["repo_hash"],
                worktree_hash=v2["worktree_hash"],
                project_root=v2["project_root"],
                query=query,
                n_results=n_results,
                no_auto_build=False,
            )
    return _search_file_collection(
        db_path,
        query,
        n_results,
        DOC_COLLECTION,
        "Collection 'files_docs' not found. Run index-files first.",
    )


def fallback_substring_search(collection, query: str, n_results: int) -> List[dict]:
    """Fallback search using case-insensitive substring matching on path/description."""
    normalized = query.strip().lower()
    if not normalized or n_results <= 0:
        return []

    try:
        snapshot = collection.get(include=["metadatas"])
    except Exception:
        return []

    ids = snapshot.get("ids") or []
    metadatas = snapshot.get("metadatas") or []
    matches = []

    for idx, file_id in enumerate(ids):
        meta = metadatas[idx] if idx < len(metadatas) and metadatas[idx] else {}
        path = str(meta.get("path", file_id))
        description = str(meta.get("description", ""))

        path_pos = path.lower().find(normalized)
        desc_pos = description.lower().find(normalized)

        positions = [pos for pos in (path_pos, desc_pos) if pos >= 0]
        if not positions:
            continue

        rank = 0 if path_pos >= 0 else 1
        best_pos = min(positions)
        matches.append((
            rank,
            best_pos,
            path,
            {
                "path": path,
                "description": description,
                "distance": None,
                "fileType": meta.get("file_type", ""),
                "size": meta.get("size", 0),
            },
        ))

    matches.sort(key=lambda item: (item[0], item[1], item[2]))
    return [item[3] for item in matches[:n_results]]


def action_index_issues(project_root: str, db_path: str) -> dict:
    """Index GitHub Issues into ChromaDB collection 'issues'."""
    import chromadb  # type: ignore

    root = Path(project_root).resolve()
    db = Path(db_path).resolve()
    db.mkdir(parents=True, exist_ok=True)

    start = time.monotonic()

    try:
        result = subprocess.run(
            [
                "gh", "issue", "list",
                "--state", "all",
                "--limit", "200",
                "--json", "number,title,body,labels,state,url",
            ],
            cwd=str(root),
            capture_output=True,
            encoding="utf-8",
            check=True,
        )
        issues = json.loads(result.stdout)
    except subprocess.CalledProcessError as exc:
        return {"ok": False, "error": f"gh issue list failed: {exc.stderr.strip()}"}
    except (json.JSONDecodeError, ValueError) as exc:
        return {"ok": False, "error": f"Failed to parse gh output: {exc}"}

    client = chromadb.PersistentClient(path=_chroma_store_path(db))
    collection = client.get_or_create_collection(
        name="issues",
        metadata={"hnsw:space": "cosine"},
    )

    try:
        existing = collection.get()
        if existing["ids"]:
            collection.delete(ids=existing["ids"])
    except Exception:
        pass

    if not issues:
        elapsed = int((time.monotonic() - start) * 1000)
        return {"ok": True, "issuesIndexed": 0, "durationMs": elapsed}

    ids = []
    documents = []
    metadatas = []

    for issue in issues:
        number = issue.get("number", 0)
        title = issue.get("title", "")
        body = (issue.get("body") or "")[:500]
        state = issue.get("state", "")
        url = issue.get("url", "")
        labels = [lbl.get("name", "") for lbl in issue.get("labels", [])]

        ids.append(str(number))
        documents.append(f"{title}\n{body}")
        metadatas.append({
            "number": number,
            "title": title,
            "url": url,
            "state": state,
            "labels": ",".join(labels),
        })

    batch_size = 100
    for i in range(0, len(ids), batch_size):
        collection.upsert(
            ids=ids[i : i + batch_size],
            documents=documents[i : i + batch_size],
            metadatas=metadatas[i : i + batch_size],
        )

    elapsed = int((time.monotonic() - start) * 1000)
    return {"ok": True, "issuesIndexed": len(ids), "durationMs": elapsed}


def action_search_issues(db_path: str, query: str, n_results: int = 10) -> dict:
    """Search the GitHub Issues index (legacy entrypoint with v2 fallback)."""
    import chromadb  # type: ignore

    db = Path(db_path).resolve()
    if not db.is_dir():
        v2 = _legacy_to_v2_args(db_path)
        if v2:
            return action_search_v2(
                action="search-issues",
                repo_hash=v2["repo_hash"],
                worktree_hash=None,
                project_root=v2["project_root"],
                query=query,
                n_results=n_results,
                no_auto_build=False,
            )
        return {"ok": False, "error": f"Index not found at {db}"}

    client = chromadb.PersistentClient(path=_chroma_store_path(db))
    try:
        collection = client.get_collection("issues")
    except Exception:
        return {"ok": False, "error": "Collection 'issues' not found. Run index-issues first."}

    count = collection.count()
    if count == 0:
        return {"ok": True, "issueResults": []}

    actual_n = min(n_results, count)
    results = collection.query(query_texts=[query], n_results=actual_n)

    items = []
    if results and results["ids"] and results["ids"][0]:
        for idx, issue_id in enumerate(results["ids"][0]):
            meta = results["metadatas"][0][idx] if results["metadatas"] else {}
            distance = results["distances"][0][idx] if results["distances"] else None
            labels_raw = meta.get("labels", "")
            labels = [lb for lb in labels_raw.split(",") if lb] if labels_raw else []
            items.append({
                "number": meta.get("number", int(issue_id)),
                "title": meta.get("title", ""),
                "url": meta.get("url", ""),
                "state": meta.get("state", ""),
                "labels": labels,
                "distance": round(distance, 4) if distance is not None else None,
            })

    return {"ok": True, "issueResults": items}


def action_index_specs(project_root: str, db_path: str) -> dict:
    """Legacy entrypoint: index local SPEC directories into collection 'specs'."""
    import chromadb  # type: ignore

    root = Path(project_root).resolve()
    db = Path(db_path).resolve()
    db.mkdir(parents=True, exist_ok=True)

    start = time.monotonic()

    specs_dir = root / "specs"
    spec_dirs = sorted(specs_dir.glob("SPEC-*")) if specs_dir.is_dir() else []

    client = chromadb.PersistentClient(path=_chroma_store_path(db))
    collection = client.get_or_create_collection(
        name="specs",
        metadata={"hnsw:space": "cosine"},
    )

    try:
        existing = collection.get()
        if existing["ids"]:
            collection.delete(ids=existing["ids"])
    except Exception:
        pass

    ids = []
    documents = []
    metadatas = []

    for spec_path in spec_dirs:
        metadata_file = spec_path / "metadata.json"
        if not metadata_file.is_file():
            continue

        try:
            meta = json.loads(metadata_file.read_text(encoding="utf-8", errors="replace"))
        except (json.JSONDecodeError, ValueError, OSError):
            continue

        spec_id = meta.get("id", "")
        title = meta.get("title", "")
        status = meta.get("status", "")
        dir_name = spec_path.name

        spec_content = ""
        spec_md = spec_path / "spec.md"
        if spec_md.is_file():
            try:
                spec_content = spec_md.read_text(encoding="utf-8", errors="replace")[:500]
            except OSError:
                pass

        ids.append(f"spec-{spec_id}")
        documents.append(f"{title}\n{spec_content}")
        metadatas.append({
            "spec_id": str(spec_id),
            "title": title,
            "status": status,
            "dir_name": dir_name,
        })

    if ids:
        batch_size = 100
        for i in range(0, len(ids), batch_size):
            collection.upsert(
                ids=ids[i : i + batch_size],
                documents=documents[i : i + batch_size],
                metadatas=metadatas[i : i + batch_size],
            )

    elapsed = int((time.monotonic() - start) * 1000)
    return {"ok": True, "specsIndexed": len(ids), "durationMs": elapsed}


def action_search_specs(db_path: str, query: str, n_results: int = 10) -> dict:
    """Search the SPEC index (legacy entrypoint with v2 fallback)."""
    import chromadb  # type: ignore

    db = Path(db_path).resolve()
    if not db.is_dir():
        v2 = _legacy_to_v2_args(db_path)
        if v2:
            return action_search_v2(
                action="search-specs",
                repo_hash=v2["repo_hash"],
                worktree_hash=v2["worktree_hash"],
                project_root=v2["project_root"],
                query=query,
                n_results=n_results,
                no_auto_build=False,
            )
        return {"ok": False, "error": f"Index not found at {db}"}

    client = chromadb.PersistentClient(path=_chroma_store_path(db))
    try:
        collection = client.get_collection("specs")
    except Exception:
        return {"ok": False, "error": "Collection 'specs' not found. Run index-specs first."}

    count = collection.count()
    if count == 0:
        return {"ok": True, "specResults": []}

    actual_n = min(n_results, count)
    results = collection.query(query_texts=[query], n_results=actual_n)

    items = []
    if results and results["ids"] and results["ids"][0]:
        for idx, spec_id in enumerate(results["ids"][0]):
            meta = results["metadatas"][0][idx] if results["metadatas"] else {}
            distance = results["distances"][0][idx] if results["distances"] else None
            items.append({
                "spec_id": meta.get("spec_id", spec_id),
                "title": meta.get("title", ""),
                "status": meta.get("status", ""),
                "dir_name": meta.get("dir_name", ""),
                "distance": round(distance, 4) if distance is not None else None,
            })

    return {"ok": True, "specResults": items}


def action_status(db_path: str) -> dict:
    """Get index status."""
    import chromadb  # type: ignore

    db = Path(db_path).resolve()
    if not db.is_dir():
        return {"ok": True, "indexed": False, "totalFiles": 0}

    client = chromadb.PersistentClient(path=_chroma_store_path(db))
    total_code = 0
    total_docs = 0
    indexed = False

    try:
        total_code = _load_file_collection(client, CODE_COLLECTION).count()
        indexed = indexed or total_code > 0
    except Exception:
        total_code = 0

    try:
        total_docs = client.get_collection(DOC_COLLECTION).count()
        indexed = indexed or total_docs > 0
    except Exception:
        total_docs = 0

    if not indexed:
        return {"ok": True, "indexed": False, "totalFiles": 0, "totalCodeFiles": 0, "totalDocFiles": 0}

    db_size = sum(f.stat().st_size for f in db.rglob("*") if f.is_file())

    return {
        "ok": True,
        "indexed": True,
        "totalFiles": total_code + total_docs,
        "totalCodeFiles": total_code,
        "totalDocFiles": total_docs,
        "dbSizeBytes": db_size,
    }


# =====================================================================
# Phase 8: index lifecycle redesign (FR-017〜FR-029)
# =====================================================================

INDEX_SCHEMA_VERSION = 1
ISSUE_TTL_MINUTES_DEFAULT = 15
MANIFEST_FILENAME = "manifest.json"
LOCK_FILENAME = ".lock"
META_FILENAME = "meta.json"

V2_SCOPES = ("issues", "specs", "memory", "discussions", "board", "works", "reports", "files", "files-docs")
WORKTREE_SCOPED = {"files", "files-docs"}

V2_FILES_CODE_COLLECTION = "files_code"
V2_FILES_DOCS_COLLECTION = "files_docs"
V2_SPECS_COLLECTION = "issues"
V2_ISSUES_COLLECTION = "issues"
ISSUE_RECORD_LAYOUT = "issue-spec-chunks-v1"
ISSUE_RECORD_PROTOCOL = "issues-records-v1"
ISSUE_MEMBERSHIP_FILENAME = "membership.json"
ISSUE_VECTORS_FILENAME = "vectors.json"
# Historical base/delta generations remain readable during lazy migration.
ISSUE_DELTA_FILENAME = "delta.json"
ISSUE_BASE_MANIFEST_FILENAME = "base-manifest.json"
V2_MEMORY_COLLECTION = "memory"
V2_DISCUSSIONS_COLLECTION = "discussions"
V2_BOARD_COLLECTION = "board"
V2_WORKS_COLLECTION = "works"
V2_REPORTS_COLLECTION = "reports"

FILE_INDEX_V2_LAYOUT_VERSION = 2
FILE_INDEX_V2_WRITER_PROTOCOL = "file-index-v2-records"
FILE_INDEX_V2_LOCAL_WRITER_PROTOCOL = "file-index-v2"
FILE_INDEX_V2_MODEL_ID = "intfloat/multilingual-e5-base"
FILE_INDEX_V2_MODEL_REVISION = "d128750597153bb5987e10b1c3493a34e5a4502a"
FILE_INDEX_V2_COMPATIBILITY_FIELDS = (
    "layout_version",
    "index_schema_version",
    "scope_set",
    "model_id",
    "model_revision",
    "dimension",
    "normalization",
    "metric",
    "query_prefix",
    "passage_prefix",
    "document_contract",
    "path_policy_hash",
    "writer_protocol",
)
FILE_EMBEDDING_CONTRACT_FIELDS = (
    "model_id",
    "revision",
    "dimension",
    "normalization",
    "metric",
    "query_prefix",
    "passage_prefix",
)
FILE_INDEX_V2_REQUIRED_FIELDS = FILE_INDEX_V2_COMPATIBILITY_FIELDS + (
    "runner_hash",
)
CANONICAL_BLOB_BATCH_BYTES = 8 * 1024 * 1024
FILE_INDEX_V2_VECTOR_BATCH = 16
# Membership/document reads do not fetch vectors or run the model.
INDEX_RECORD_READ_BATCH = 128
# Listing IDs by offset passes over all earlier rows again for every page.
INDEX_ID_PAGE = 1024
# Only a change of an indexed Issue publishes, so each publication removes what
# such changes left behind, a bulk change in several steps.
ISSUE_PRUNE_LIMIT = 256
_FILE_INDEX_V2_CONTROL_CHAR_RE = re.compile(r"[\x00-\x1f\x7f]")


def gwt_index_root() -> Path:
    """Return the root directory for all gwt vector index data."""
    home = Path(os.environ.get("HOME") or os.environ.get("USERPROFILE") or Path.home())
    return home / ".gwt" / "index"


def resolve_db_path(
    repo_hash: str,
    worktree_hash: Optional[str],
    scope: str,
    db_root: Optional[Path] = None,
) -> Path:
    """Compute the on-disk DB directory for the given (repo, worktree, scope)."""
    if scope not in V2_SCOPES:
        raise ValueError(f"unknown scope: {scope}")
    if scope in WORKTREE_SCOPED and not worktree_hash:
        raise ValueError(f"scope {scope} requires worktree_hash")

    root = (db_root or gwt_index_root()).resolve()
    repo_dir = root / repo_hash

    if scope in {"issues", "specs", "memory", "discussions", "board", "works", "reports"}:
        return repo_dir / ("issues" if scope == "specs" else scope)

    return repo_dir / "worktrees" / worktree_hash / scope


def resolve_file_index_v2_root(
    repo_hash: str, db_root: Optional[Path] = None
) -> Path:
    """Return the additive repo-scoped Phase 71 file-index root."""
    root = Path(db_root) if db_root is not None else gwt_index_root()
    return root / _safe_artifact_id(repo_hash) / "file-index-v2"


def _safe_artifact_id(value: str) -> str:
    if not isinstance(value, str) or not re.fullmatch(
        r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", value
    ):
        raise ValueError(f"unsafe file-index-v2 artifact id: {value!r}")
    return value


def resolve_file_index_v2_base_dir(
    repo_hash: str, generation_id: str, db_root: Optional[Path] = None
) -> Path:
    return resolve_file_index_v2_root(repo_hash, db_root=db_root) / "bases" / _safe_artifact_id(generation_id)


def resolve_file_index_v2_overlay_dir(
    repo_hash: str,
    worktree_hash: str,
    generation_id: str,
    db_root: Optional[Path] = None,
) -> Path:
    return (
        resolve_file_index_v2_root(repo_hash, db_root=db_root)
        / "worktrees"
        / _safe_artifact_id(worktree_hash)
        / "overlays"
        / _safe_artifact_id(generation_id)
    )


def _stable_json_bytes(value: Any) -> bytes:
    return json.dumps(
        value, sort_keys=True, separators=(",", ":"), ensure_ascii=True
    ).encode("utf-8")


def _sha256_json(value: Any) -> str:
    return hashlib.sha256(_stable_json_bytes(value)).hexdigest()


def _path_policy_hash() -> str:
    return _sha256_json(INDEX_PATH_POLICY)


def default_file_index_compatibility() -> Dict[str, Any]:
    """Pinned semantic contract for newly built v2 file artifacts."""
    try:
        runner_hash = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
    except OSError:
        runner_hash = "unavailable"
    return {
        "layout_version": FILE_INDEX_V2_LAYOUT_VERSION,
        "index_schema_version": INDEX_SCHEMA_VERSION,
        "scope_set": ["files", "files-docs"],
        "model_id": FILE_INDEX_V2_MODEL_ID,
        "model_revision": FILE_INDEX_V2_MODEL_REVISION,
        "dimension": 768,
        "normalization": "none",
        "metric": "cosine",
        "query_prefix": "query: ",
        "passage_prefix": "passage: ",
        "document_contract": {
            "payload_builder_version": 1,
            "decode": "utf-8-replace",
            "content_limit": 2000,
        },
        "path_policy_hash": _path_policy_hash(),
        "writer_protocol": FILE_INDEX_V2_WRITER_PROTOCOL,
        "runner_hash": runner_hash,
    }


def _semantic_file_index_contract(descriptor: Dict[str, Any]) -> Dict[str, Any]:
    return {field: descriptor.get(field) for field in FILE_INDEX_V2_COMPATIBILITY_FIELDS}


def _file_index_descriptor_has_valid_shape(descriptor: Any) -> bool:
    if not isinstance(descriptor, dict) or any(
        field not in descriptor for field in FILE_INDEX_V2_REQUIRED_FIELDS
    ):
        return False
    positive_int_fields = ("layout_version", "index_schema_version", "dimension")
    if any(
        not isinstance(descriptor.get(field), int)
        or isinstance(descriptor.get(field), bool)
        or descriptor[field] <= 0
        for field in positive_int_fields
    ):
        return False
    if descriptor.get("scope_set") != ["files", "files-docs"]:
        return False
    string_fields = (
        "model_id",
        "model_revision",
        "normalization",
        "metric",
        "query_prefix",
        "passage_prefix",
        "path_policy_hash",
        "writer_protocol",
        "runner_hash",
    )
    if any(
        not isinstance(descriptor.get(field), str) or not descriptor[field]
        for field in string_fields
    ):
        return False
    document_contract = descriptor.get("document_contract")
    if not isinstance(document_contract, dict):
        return False
    if any(
        not isinstance(document_contract.get(field), str)
        or not document_contract[field]
        for field in ("decode",)
    ):
        return False
    payload_version = document_contract.get("payload_builder_version")
    content_limit = document_contract.get("content_limit")
    return (
        isinstance(payload_version, int)
        and not isinstance(payload_version, bool)
        and payload_version > 0
        and isinstance(content_limit, int)
        and not isinstance(content_limit, bool)
        and content_limit > 0
    )


def _validated_file_index_descriptor(descriptor: Any) -> Dict[str, Any]:
    if not _file_index_descriptor_has_valid_shape(descriptor):
        raise ValueError("invalid file-index-v2 compatibility descriptor")
    if descriptor.get("layout_version") != FILE_INDEX_V2_LAYOUT_VERSION:
        raise ValueError("unsupported file-index-v2 layout version")
    if descriptor.get("writer_protocol") not in {
        FILE_INDEX_V2_WRITER_PROTOCOL, FILE_INDEX_V2_LOCAL_WRITER_PROTOCOL
    }:
        raise ValueError("unsupported file-index-v2 writer protocol")
    return descriptor


def file_index_compatibility(
    left: Dict[str, Any], right: Dict[str, Any]
) -> bool:
    """Return whether two artifact descriptors have the same semantics.

    `runner_hash` is intentionally provenance-only; every field that can
    change stored documents, vectors, or search distance remains semantic.
    """
    if not _file_index_descriptor_has_valid_shape(
        left
    ) or not _file_index_descriptor_has_valid_shape(right):
        return False
    return _semantic_file_index_contract(left) == _semantic_file_index_contract(right)


def _embedding_contract(descriptor: Dict[str, Any]) -> Dict[str, Any]:
    return {
        "model_id": descriptor.get("model_id"),
        "revision": descriptor.get("model_revision"),
        "dimension": descriptor.get("dimension"),
        "normalization": descriptor.get("normalization"),
        "metric": descriptor.get("metric"),
        "query_prefix": descriptor.get("query_prefix"),
        "passage_prefix": descriptor.get("passage_prefix"),
    }


def file_embedding_cas_key(
    embedding_contract: Dict[str, Any], model_input: str
) -> Dict[str, str]:
    """Identify a vector by its pinned model contract and exact input bytes."""
    normalized_contract = {
        field: embedding_contract.get(field)
        for field in FILE_EMBEDDING_CONTRACT_FIELDS
    }
    input_digest = hashlib.sha256(model_input.encode("utf-8")).hexdigest()
    cas_key = hashlib.sha256(
        _stable_json_bytes(normalized_contract) + b"\0" + bytes.fromhex(input_digest)
    ).hexdigest()
    return {"cas_key": cas_key, "input_digest": input_digest}


# ---------------------------------------------------------------------
# flock helpers
# ---------------------------------------------------------------------


@contextlib.contextmanager
def acquire_lock(db_path: Path, exclusive: bool = True, blocking: bool = True) -> Iterator[None]:
    """Cross-process file lock around a DB directory.

    Uses portalocker when available; falls back to fcntl on POSIX and
    msvcrt on Windows. The sentinel file lives at ``<db_path>/.lock``.
    """
    db_path = Path(db_path)
    db_path.mkdir(parents=True, exist_ok=True)
    lock_path = db_path / LOCK_FILENAME

    try:
        import portalocker  # type: ignore

        flag = portalocker.LOCK_EX if exclusive else portalocker.LOCK_SH
        if not blocking:
            flag |= portalocker.LOCK_NB
        lock = portalocker.Lock(str(lock_path), mode="a+", flags=flag,
                                timeout=None if blocking else 0)
        try:
            fh = lock.acquire()
        except portalocker.exceptions.LockException as error:
            raise BlockingIOError(str(error)) from error
        try:
            yield
        finally:
            try:
                fh.flush()
            except Exception:
                pass
            try:
                lock.release()
            except Exception:
                pass
        return
    except ImportError:
        pass

    # Fallback path: fcntl on POSIX, msvcrt on Windows.
    if os.name == "nt":
        import msvcrt  # type: ignore

        fh = open(lock_path, "a+b")
        try:
            mode = msvcrt.LK_LOCK if blocking else msvcrt.LK_NBLCK
            fh.seek(0)
            msvcrt.locking(fh.fileno(), mode, 1)
            try:
                yield
            finally:
                try:
                    fh.seek(0)
                    msvcrt.locking(fh.fileno(), msvcrt.LK_UNLCK, 1)
                except Exception:
                    pass
        finally:
            fh.close()
        return

    import fcntl  # type: ignore

    fh = open(lock_path, "a+b")
    try:
        flags = fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH
        fcntl.flock(fh, flags if blocking else flags | fcntl.LOCK_NB)
        try:
            yield
        finally:
            try:
                fcntl.flock(fh, fcntl.LOCK_UN)
            except Exception:
                pass
    finally:
        fh.close()


def _file_index_v2_reader_state_exists(v2_root: Path, worktree_hash: str) -> bool:
    """True when the worktree has any v2 head a reader could pin."""
    worktree_root = v2_root / "worktrees" / worktree_hash
    return (worktree_root / "head.json").is_file() or (
        worktree_root / "head.previous.json"
    ).is_file()


def _file_index_v2_reader_pin_if_present(
    repo_hash: str,
    worktree_hash: str,
    db_root: Optional[Path],
):
    """Reader pin for search / status, or a no-op when only legacy can serve.

    AS-31: a worktree without any v2 head or journal has no closure to
    protect, and the read-only legacy fallback must not create ``leases/``
    or any other byte below the v2 layout.
    """
    v2_root = resolve_file_index_v2_root(_safe_artifact_id(repo_hash), db_root=db_root)
    if _file_index_v2_reader_state_exists(v2_root, _safe_artifact_id(worktree_hash)):
        return _file_index_v2_pin(repo_hash, worktree_hash, "reader", db_root)
    return contextlib.nullcontext()


@contextlib.contextmanager
def _file_index_v2_pin(
    repo_hash: str,
    worktree_hash: str,
    kind: str,
    db_root: Optional[Path],
) -> Iterator[Dict[str, Any]]:
    """Publish one live GC pin while a v2 reader or migration owns its closure.

    The registry lock makes marker setup/removal atomic with the Rust GC scan.
    The per-pin advisory lock is the liveness source of truth; ``pin.json`` is
    durable diagnostic data and supplies the conservative protected roots.
    """
    if kind not in {"reader", "migration", "continuation"}:
        raise ValueError(f"unknown file-index-v2 pin kind: {kind}")
    safe_repo_hash = _safe_artifact_id(repo_hash)
    safe_worktree_hash = _safe_artifact_id(worktree_hash)
    v2_root = resolve_file_index_v2_root(safe_repo_hash, db_root=db_root)
    leases_root = v2_root / "leases"
    pin_id = uuid.uuid4().hex
    pin_dir = leases_root / pin_id
    marker_path = pin_dir / "pin.json"
    pin_lock = None
    pin_lock_held = False
    pin_dir_created = False
    canonical = {
        "schema_version": 1,
        "pin_id": pin_id,
        "kind": kind,
        "repo_hash": safe_repo_hash,
        "worktree_hash": safe_worktree_hash,
        "protected_paths": [
            "bases",
            "cas",
            "record-stores",
            f"worktrees/{safe_worktree_hash}",
        ],
        "owner_pid": os.getpid(),
        "created_at": _file_index_timestamp(),
    }
    payload = {**canonical, "checksum": _sha256_json(canonical)}
    try:
        with acquire_lock(leases_root, exclusive=False):
            pin_dir.mkdir(parents=False, exist_ok=False)
            pin_dir_created = True
            pin_lock = acquire_lock(pin_dir, exclusive=False)
            pin_lock.__enter__()
            pin_lock_held = True
            _write_durable_json_atomic(marker_path, payload)
        yield payload
    finally:
        # A GC scan takes the registry lock exclusively. Holding the shared
        # handshake here prevents it from observing a half-created or
        # half-removed pin directory. If reacquiring that handshake fails,
        # always release the individual liveness lock and leave the directory
        # for the next stale-pin sweep.
        registry_lock = None
        registry_lock_held = False
        if pin_dir_created:
            try:
                registry_lock = acquire_lock(leases_root, exclusive=False)
                registry_lock.__enter__()
                registry_lock_held = True
            except Exception:
                registry_lock = None
        try:
            if registry_lock_held:
                with contextlib.suppress(OSError):
                    marker_path.unlink()
                    _fsync_directory(pin_dir)
        finally:
            if pin_lock_held and pin_lock is not None:
                with contextlib.suppress(Exception):
                    pin_lock.__exit__(None, None, None)
                pin_lock_held = False
            if registry_lock_held:
                with contextlib.suppress(OSError):
                    (pin_dir / LOCK_FILENAME).unlink()
                with contextlib.suppress(OSError):
                    pin_dir.rmdir()
                    _fsync_directory(leases_root)
                assert registry_lock is not None
                with contextlib.suppress(Exception):
                    registry_lock.__exit__(None, None, None)


# ---------------------------------------------------------------------
# Embedding model + E5 prefix handling
# ---------------------------------------------------------------------


class _FakeEmbeddingModel:
    """Deterministic hash-based embedding used by tests.

    Activated by setting GWT_INDEX_FAKE_EMBEDDING=1. Produces 32-dim
    pseudo-vectors derived from a SHA256 hash of the input text. This
    avoids downloading the real e5 model in the unit-test suite.
    """

    DIM = 32

    def encode(self, texts: Sequence[str], **_: Any) -> List[List[float]]:
        out: List[List[float]] = []
        for text in texts:
            digest = hashlib.sha256(text.encode("utf-8")).digest()
            vec = [(digest[i] / 255.0) - 0.5 for i in range(self.DIM)]
            out.append(vec)
        return out


_MODEL_CACHE: Optional[dict[Optional[str], Any]] = None
_SEARCH_WORKER_QOS: Optional[str] = None
# Issue #4698: milliseconds this process spent importing and constructing the
# embedding model. The one-shot runner pays it on every search, so the caller
# subtracts it to hold the warm remainder to its own budget.
_MODEL_LOAD_MS = 0
_model_load_clock = time.monotonic
_SEARCH_WORKER_ENDPOINT: Optional[Path] = None
# Issue #7493: set when an interactive caller left while this worker's first
# model load was still running. The load finishes so the retry finds a warm
# worker, but no embedding may follow on the abandoned request.
_SEARCH_WORKER_ABANDONED: Optional[threading.Event] = None
_MODEL_LOADING = False
# A load that still has not settled this long after its caller left is stuck
# rather than warming.
_COLD_START_GRACE_SECONDS = 120.0


class _SearchCallerGone(RuntimeError):
    """The caller dropped its heavy lease before the model was ready."""


def _publish_search_model_state(state: str) -> None:
    """Expose model loading without probing or waking the resident worker."""
    if _SEARCH_WORKER_ENDPOINT is None:
        return
    try:
        endpoint = json.loads(_SEARCH_WORKER_ENDPOINT.read_text(encoding="utf-8"))
        if isinstance(endpoint, dict) and endpoint.get("pid") == os.getpid():
            endpoint.update(model_state=state, model_load_ms=_MODEL_LOAD_MS)
            _write_json_atomic(_SEARCH_WORKER_ENDPOINT, endpoint)
            _SEARCH_WORKER_ENDPOINT.chmod(0o600)
    except (OSError, ValueError):
        pass  # Diagnostics must never fail a query.


def _background_default_model_revision() -> Optional[str]:
    """Pin only a default artifact selected by the constructor's own Hub path."""
    try:
        if Path(FILE_INDEX_V2_MODEL_ID).exists():
            return None  # SentenceTransformer gives local models precedence.
        from huggingface_hub import hf_hub_download

        modules = Path(hf_hub_download(
            FILE_INDEX_V2_MODEL_ID, filename="modules.json", subfolder=".",
            revision=None, library_name="sentence-transformers", token=None,
            cache_dir=os.getenv("SENTENCE_TRANSFORMERS_HOME"), local_files_only=False,
        ))
        snapshot = modules.parent.name
        if (modules.is_absolute() and modules.name == "modules.json"
                and modules.parent.parent.name == "snapshots"
                and modules.parent.parent.parent.name == "models--" + FILE_INDEX_V2_MODEL_ID.replace("/", "--")
                and re.fullmatch(r"[0-9a-f]{40}", snapshot)
                and snapshot == FILE_INDEX_V2_MODEL_REVISION):
            return snapshot
    except Exception:
        pass  # Preserve the normal constructor's SDK/local/cache fallback.
    return None


def _get_embedding_model(revision: Optional[str] = None) -> Any:
    """Return the retained model unless this request's caller already left."""
    model = _load_embedding_model(revision)
    if _SEARCH_WORKER_ABANDONED is not None and _SEARCH_WORKER_ABANDONED.is_set():
        raise _SearchCallerGone("search caller disconnected during model load")
    return model


def _load_embedding_model(revision: Optional[str] = None) -> Any:
    """Lazily load and retain each model revision for this process.

    Honors GWT_INDEX_FAKE_EMBEDDING=1 to substitute a deterministic
    hash-based fake. Otherwise loads ``intfloat/multilingual-e5-base``.
    """
    global _MODEL_CACHE, _MODEL_LOAD_MS, _MODEL_LOADING
    if _MODEL_CACHE is None:
        _MODEL_CACHE = {}
    if revision in _MODEL_CACHE:
        _publish_search_model_state("warm")
        return _MODEL_CACHE[revision]

    _publish_search_model_state("warming")
    _MODEL_LOADING = True
    try:
        model_revision = revision
        if (_SEARCH_WORKER_QOS == "background" and revision is None
                and os.environ.get("GWT_INDEX_FAKE_EMBEDDING") != "1"):
            model_revision = _background_default_model_revision()
            if model_revision is not None and model_revision in _MODEL_CACHE:
                model = _MODEL_CACHE[model_revision]
                _MODEL_CACHE[None] = model
                _publish_search_model_state("warm")
                return model
        if _SEARCH_WORKER_QOS == "background" and _MODEL_CACHE:
            # Two E5 revisions exceed the background runner's RSS budget.
            # Drop the old graph before allocating its replacement.
            import gc

            _MODEL_CACHE.clear()
            gc.collect()
        if os.environ.get("GWT_INDEX_FAKE_EMBEDDING") == "1":
            model = _FakeEmbeddingModel()
        else:
            started = _model_load_clock()
            from sentence_transformers import SentenceTransformer  # type: ignore

            options = {} if model_revision is None else {"revision": model_revision}
            if _SEARCH_WORKER_QOS == "background":
                model = SentenceTransformer(FILE_INDEX_V2_MODEL_ID, **options)
            else:
                # A ready local index already has its model cached. Hub metadata
                # probes must not consume a cold search's bounded heavy lease.
                try:
                    model = SentenceTransformer(
                        FILE_INDEX_V2_MODEL_ID, local_files_only=True, **options
                    )
                except OSError:
                    # Preserve first-use provisioning for an incomplete cache.
                    model = SentenceTransformer(FILE_INDEX_V2_MODEL_ID, **options)
            _MODEL_LOAD_MS += int(round((_model_load_clock() - started) * 1000))
        _MODEL_CACHE[revision] = model
        if revision is None and model_revision is not None:
            _MODEL_CACHE[model_revision] = model
    except Exception:
        _publish_search_model_state("cold")
        raise
    finally:
        _MODEL_LOADING = False
    _publish_search_model_state("warm")
    return model


class E5EmbeddingFunction:
    """Custom Chroma EmbeddingFunction that prepends e5 prefixes.

    e5 family models require ``passage: `` for documents and ``query: ``
    for queries. Existing prefixes are detected to avoid double-application.

    Compatible with both ChromaDB's plural-`input` protocol and a
    convenience single-string call for `embed_query`.
    """

    def __init__(self, model: Optional[Any] = None) -> None:
        self._model = model

    def _model_or_default(self) -> Any:
        return self._model if self._model is not None else _get_embedding_model()

    @staticmethod
    def _prefix(items: Sequence[str], tag: str) -> List[str]:
        prepared: List[str] = []
        for text in items:
            if text.startswith(f"{tag}: "):
                prepared.append(text)
            else:
                prepared.append(f"{tag}: {text}")
        return prepared

    def _to_list(self, input_value: Any) -> List[str]:
        if isinstance(input_value, str):
            return [input_value]
        return list(input_value)

    @staticmethod
    def _native_finite_query_vectors(output: Any) -> List[List[float]]:
        """Normalize model output at the Chroma API boundary.

        SentenceTransformer returns NumPy float32 scalars. Chroma's public
        embedding contract accepts native Python floats and rejects the NumPy
        scalars before querying an otherwise healthy collection.
        """
        vectors: List[List[float]] = []
        for vector_index, vector in enumerate(output):
            normalized: List[float] = []
            for value_index, value in enumerate(vector):
                try:
                    native_value = float(value)
                except (TypeError, ValueError, OverflowError) as error:
                    raise ValueError(
                        "embedding value must be numeric "
                        f"(vector={vector_index}, value={value_index})"
                    ) from error
                if not math.isfinite(native_value):
                    raise ValueError(
                        "embedding value must be finite "
                        f"(vector={vector_index}, value={value_index})"
                    )
                normalized.append(native_value)
            vectors.append(normalized)
        return vectors

    def embed_documents(self, input: Any = None, **kwargs: Any) -> List[List[float]]:  # noqa: A002
        if input is None:
            input = kwargs.get("input")  # noqa: A001
        prepared = self._prefix(self._to_list(input), "passage")
        out = self._model_or_default().encode(prepared)
        return [list(vector) for vector in out]

    def embed_query(self, input: Any = None, **kwargs: Any) -> List[List[float]]:  # noqa: A002
        if input is None:
            input = kwargs.get("input")  # noqa: A001
        prepared = self._prefix(self._to_list(input), "query")
        out = self._model_or_default().encode(prepared)
        return self._native_finite_query_vectors(out)

    # Chroma EmbeddingFunction protocol: callable on a sequence of strings.
    # Default to passage mode (used during indexing).
    def __call__(self, input: Sequence[str]) -> List[List[float]]:  # noqa: A002
        return self.embed_documents(input)

    # Chroma >= 0.4 expects this attribute on EmbeddingFunctions for telemetry.
    def name(self) -> str:  # pragma: no cover - trivial
        return "e5-multilingual-base"

    # Newer chromadb checks `is_legacy()` to silence the legacy-config warning.
    @staticmethod
    def is_legacy() -> bool:  # pragma: no cover - trivial
        return False


class IndexStorePathError(RuntimeError):
    """The index store has no path chromadb can persist HNSW files under."""


def _windows_short_path(text: str) -> str:
    """8.3 alias of an existing Windows path, or `text` when none exists."""
    import ctypes
    from ctypes import wintypes

    get_short_path = ctypes.windll.kernel32.GetShortPathNameW
    get_short_path.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD]
    get_short_path.restype = wintypes.DWORD
    size = get_short_path(text, None, 0)
    if size == 0:
        return text
    buffer = ctypes.create_unicode_buffer(size)
    if get_short_path(text, buffer, size) == 0:
        return text
    return buffer.value


def _chroma_store_path(db_path: Path) -> str:
    """Path to hand `chromadb.PersistentClient` for an existing store.

    Issue #4205: on Windows chromadb's HNSW layer silently fails to write and
    load its `.bin` files under a non-ASCII directory (a Japanese user-profile
    name puts every store there). The build still counts correctly in-process,
    but every later process reads the collection as unloadable, so the index
    looks empty and is rebuilt forever. Use the ASCII 8.3 alias instead, and
    refuse loudly when the volume has none rather than build an unreadable
    store.
    """
    text = str(db_path)
    if os.name != "nt" or text.isascii():
        return text
    short = _windows_short_path(text)
    if not short.isascii():
        raise IndexStorePathError(
            f"index store path has no ASCII alias for chromadb HNSW files: {text}"
        )
    return short


def _make_chroma_collection(db_path: Path, collection_name: str):
    """Create or open a chroma collection wired with the e5 embedding fn."""
    import chromadb  # type: ignore

    db_path.mkdir(parents=True, exist_ok=True)
    client = chromadb.PersistentClient(path=_chroma_store_path(db_path))
    ef = E5EmbeddingFunction()
    try:
        collection = client.get_or_create_collection(
            name=collection_name,
            embedding_function=ef,
            metadata={"hnsw:space": "cosine"},
        )
    except Exception:
        _close_chroma_client(client)
        raise
    return client, collection


def _make_chroma_collection_repairing(db_path: Path, collection_name: str):
    try:
        return _make_chroma_collection(db_path, collection_name)
    except Exception:
        _reset_chroma_store(db_path)
        return _make_chroma_collection(db_path, collection_name)


def _forget_failed_chroma_store(store: Path) -> None:
    """Let a store be opened again whose opening failed.

    Chroma registers a System before native startup. A failed constructor
    leaves that exact path cached without bindings; release only this broken
    store, never the process-wide cache.
    """
    with contextlib.suppress(Exception):
        from chromadb.api.shared_system_client import SharedSystemClient
        SharedSystemClient._release_system(_chroma_store_path(store))


def _reset_chroma_store(db_path: Path) -> None:
    db_path.mkdir(parents=True, exist_ok=True)
    for child in db_path.iterdir():
        if child.name == LOCK_FILENAME:
            continue
        if child.is_dir():
            shutil.rmtree(child, ignore_errors=True)
        else:
            try:
                child.unlink()
            except OSError:
                pass


SEARCH_WORKER_READ_CLIENT_LIMIT = 16
_SEARCH_WORKER_READ_CLIENTS: Optional[Dict[tuple[Path, str], tuple[Path, Any, Any]]] = None


@contextlib.contextmanager
def _search_worker_read_clients() -> Iterator[None]:
    """Retain bounded immutable Issue-store readers for one worker lifetime."""
    global _SEARCH_WORKER_READ_CLIENTS
    previous = _SEARCH_WORKER_READ_CLIENTS
    retained: Dict[tuple[Path, str], tuple[Path, Any, Any]] = {}
    _SEARCH_WORKER_READ_CLIENTS = retained
    try:
        yield
    finally:
        _SEARCH_WORKER_READ_CLIENTS = previous
        for _, client, _ in retained.values():
            _close_chroma_client(client)


def _open_chroma_collection(db_path: Path, collection_name: str):
    """Open an existing collection without silently creating a new one."""
    import chromadb  # type: ignore

    db_path = Path(db_path)
    retained = _SEARCH_WORKER_READ_CLIENTS
    cache_key = None
    # Closing the last Chroma client stops its System. Issue indexing always
    # publishes a new generation (base or delta, both immutable). Other repo
    # scopes update the active store in place, so retaining their readers
    # would keep stale query vectors.
    if (
        retained is not None
        and db_path.parent.name.endswith(GENERATIONS_DIR_SUFFIX)
        and db_path.name.startswith("gen-")
        and collection_name == V2_ISSUES_COLLECTION
    ):
        db_path = db_path.resolve()
        layer = "delta" if (db_path / ISSUE_DELTA_FILENAME).is_file() else "base"
        cache_key = (db_path.parent, collection_name, layer)
        cached = retained.pop(cache_key, None)
        if cached is not None:
            if cached[0] == db_path:
                retained[cache_key] = cached
                return cached[1], cached[2]
            _close_chroma_client(cached[1])

    client = chromadb.PersistentClient(path=_chroma_store_path(db_path))
    ef = E5EmbeddingFunction()
    try:
        collection = client.get_collection(
            name=collection_name,
            embedding_function=ef,
        )
    except Exception:
        _close_chroma_client(client)
        raise
    if cache_key is not None:
        retained[cache_key] = (db_path, client, collection)
        while len(retained) > SEARCH_WORKER_READ_CLIENT_LIMIT:
            _, oldest_client, _ = retained.pop(next(iter(retained)))
            _close_chroma_client(oldest_client)
    return client, collection


def _make_file_index_v2_collection(db_path: Path, collection_name: str):
    """Create a v2 collection without attaching the legacy floating model."""
    import chromadb  # type: ignore

    db_path.mkdir(parents=True, exist_ok=True)
    client = chromadb.PersistentClient(path=_chroma_store_path(db_path))
    try:
        collection = client.get_or_create_collection(
            name=collection_name,
            embedding_function=None,
            metadata={"hnsw:space": "cosine"},
        )
    except Exception:
        _close_chroma_client(client)
        raise
    return client, collection


def _open_file_index_v2_collection(db_path: Path, collection_name: str):
    """Open a v2 collection; query vectors must be encoded explicitly."""
    import chromadb  # type: ignore

    client = chromadb.PersistentClient(path=_chroma_store_path(db_path))
    try:
        collection = client.get_collection(
            name=collection_name,
            embedding_function=None,
        )
    except Exception:
        _close_chroma_client(client)
        raise
    return client, collection


# ---------------------------------------------------------------------
# Manifest helpers (incremental indexing)
# ---------------------------------------------------------------------


def _manifest_path(worktree_dir: Path, scope: str) -> Path:
    """Manifest lives at the worktree-level (one per scope).

    The argument may be either the worktree-level dir
    (`.../worktrees/<wt>/`) or a scope-leaf dir
    (`.../worktrees/<wt>/files/`); both are normalized to the worktree
    level so writers and readers always agree on the location.
    """
    if scope == "specs":
        scope = "issues"
    if worktree_dir.name in (
        "specs",
        "files",
        "files-docs",
        "issues",
        "memory",
        "discussions",
        "board",
        "works",
        "reports",
    ):
        return worktree_dir.parent / f"manifest-{scope}.json"
    return worktree_dir / f"manifest-{scope}.json"


def read_manifest(worktree_dir: Path, scope: str) -> List[Dict[str, Any]]:
    """Read the manifest for the given scope. Returns [] if missing."""
    path = _manifest_path(worktree_dir, scope)
    if not path.is_file():
        return []
    try:
        payload = json.loads(path.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        return []
    if isinstance(payload, dict) and isinstance(payload.get("entries"), list):
        return payload["entries"]
    if isinstance(payload, list):
        return payload
    return []


def write_manifest(worktree_dir: Path, scope: str, entries: List[Dict[str, Any]]) -> None:
    path = _manifest_path(worktree_dir, scope)
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "schema_version": INDEX_SCHEMA_VERSION,
        "scope": scope,
        "entries": entries,
    }
    path.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")


def compute_manifest_diff(
    old: List[Dict[str, Any]],
    new: List[Dict[str, Any]],
) -> Dict[str, List[str]]:
    old_map = {entry["path"]: entry for entry in old}
    new_map = {entry["path"]: entry for entry in new}
    added = sorted(set(new_map) - set(old_map))
    removed = sorted(set(old_map) - set(new_map))
    changed: List[str] = []
    for path in sorted(set(new_map) & set(old_map)):
        if (
            new_map[path].get("mtime") != old_map[path].get("mtime")
            or new_map[path].get("size") != old_map[path].get("size")
        ):
            changed.append(path)
    return {"added": added, "changed": changed, "removed": removed}


def _scan_files(project_root: Path, bucket_filter: Optional[str]) -> List[Path]:
    """Scan project files honoring the existing classify_file_bucket rules."""
    files = collect_files(project_root)
    if bucket_filter is None:
        return files
    out: List[Path] = []
    for fpath in files:
        rel = normalize_rel_path(fpath.relative_to(project_root))
        if classify_file_bucket(rel) == bucket_filter:
            out.append(fpath)
    return out


def _content_hash_for(path: Path) -> Optional[str]:
    """Stable content hash for FR-391 embedding reuse."""
    try:
        return hashlib.sha256(path.read_bytes()).hexdigest()[:16]
    except OSError:
        return None


def _build_manifest_entries(project_root: Path, paths: List[Path]) -> List[Dict[str, Any]]:
    entries: List[Dict[str, Any]] = []
    for fpath in paths:
        try:
            stat = fpath.stat()
        except OSError:
            continue
        rel = normalize_rel_path(fpath.relative_to(project_root))
        entries.append({
            "path": rel,
            "mtime": int(stat.st_mtime),
            "size": int(stat.st_size),
            "content_hash": _content_hash_for(fpath),
        })
    entries.sort(key=lambda e: e["path"])
    return entries


# ---------------------------------------------------------------------
# Stderr NDJSON progress
# ---------------------------------------------------------------------


def emit_progress(payload: dict) -> None:
    try:
        sys.stderr.write(json.dumps(payload, ensure_ascii=True) + "\n")
        sys.stderr.flush()
    except Exception:  # pragma: no cover
        pass


# ---------------------------------------------------------------------
# Document embedding helper used by full + incremental indexing
# ---------------------------------------------------------------------


def embed_documents_for_paths(
    paths: List[Path],
    project_root: Path,
    collection,
) -> int:
    """Compute embeddings for the given paths and upsert into the collection.

    Returns the number of paths actually upserted (skipping unreadable files).
    Tests patch this function with `wraps=` to count incremental re-embeds.
    """
    if not paths:
        return 0

    ids: List[str] = []
    documents: List[str] = []
    metadatas: List[Dict[str, Any]] = []

    for fpath in paths:
        try:
            rel = normalize_rel_path(fpath.relative_to(project_root))
        except ValueError:
            continue
        bucket = classify_file_bucket(rel)
        if bucket == "skip":
            continue
        try:
            stat = fpath.stat()
        except OSError:
            continue
        desc = extract_description(fpath)
        try:
            text = fpath.read_text(encoding="utf-8", errors="replace")[:2000]
        except OSError:
            text = ""
        ids.append(rel)
        documents.append(
            build_embedding_document(
                rel_path=rel,
                description=desc,
                text=text,
                bucket=bucket,
                file_type=fpath.suffix.lstrip(".") or "unknown",
            )
        )
        metadatas.append(
            {
                "path": rel,
                "description": desc,
                "file_type": fpath.suffix.lstrip(".") or "unknown",
                "size": int(stat.st_size),
                "bucket": bucket,
            }
        )

    if not ids:
        return 0

    batch = 64
    for i in range(0, len(ids), batch):
        collection.upsert(
            ids=ids[i : i + batch],
            documents=documents[i : i + batch],
            metadatas=metadatas[i : i + batch],
        )
    return len(ids)


def _delete_paths_from_collection(collection, rel_paths: Sequence[str]) -> None:
    if not rel_paths:
        return
    try:
        collection.delete(ids=list(rel_paths))
    except Exception:
        pass


def build_embedding_document(
    rel_path: str,
    description: str,
    text: str,
    bucket: str,
    file_type: str,
) -> str:
    """Build a structured embedding payload for code/docs files."""
    normalized_text = text.strip()
    parts = [
        f"path: {rel_path}",
        f"bucket: {bucket}",
        f"file_type: {file_type}",
        f"description: {description}",
        "content:",
    ]
    if normalized_text:
        parts.append(normalized_text)
    return "\n".join(parts)


def _record_from_bytes(rel_path: str, content_bytes: bytes) -> Optional[Dict[str, Any]]:
    if len(content_bytes) > MAX_FILE_SIZE:
        return None
    suffix = Path(rel_path).suffix.lower()
    if suffix in BINARY_EXTENSIONS or _policy_denies_path(rel_path):
        return None
    bucket = classify_file_bucket(rel_path)
    if bucket == "skip":
        return None
    text = content_bytes.decode("utf-8", errors="replace")
    description = _extract_description_from_content(rel_path, text)
    document = build_embedding_document(
        rel_path=rel_path,
        description=description,
        text=text[:2000],
        bucket=bucket,
        file_type=Path(rel_path).suffix.lstrip(".") or "unknown",
    )
    return {
        "path": rel_path,
        "bucket": bucket,
        "document": document,
        "source_digest": hashlib.sha256(content_bytes).hexdigest(),
        "source_object": f"sha256:{hashlib.sha256(content_bytes).hexdigest()}",
        "metadata": {
            "path": rel_path,
            "description": description,
            "file_type": Path(rel_path).suffix.lstrip(".") or "unknown",
            "size": len(content_bytes),
            "bucket": bucket,
        },
    }


class _FileIndexSourceSnapshotChanged(RuntimeError):
    """A filesystem source disappeared or was renamed during fixed capture."""


def _is_usable_file_index_v2_name(rel_path: str) -> bool:
    try:
        # A name that is not UTF-8 on disk arrives with lone surrogates.
        rel_path.encode("utf-8")
    except UnicodeEncodeError:
        return False
    return _is_safe_file_index_v2_logical_path(rel_path)


def _collect_file_index_v2_files_strict(project_root: Path) -> List[tuple[str, Path]]:
    """Collect v2 sources without turning I/O failures into deletions."""
    policy = load_index_path_policy()
    patterns = load_project_ignore_patterns(project_root)
    compiled = tuple(
        pattern
        for pattern in (
            _pattern_to_regex(raw_pattern, base)
            for base, raw_pattern in patterns
        )
        if pattern is not None
    )

    def fail_walk(error: OSError) -> None:
        if isinstance(error, FileNotFoundError):
            raise _FileIndexSourceSnapshotChanged(
                f"file-index-v2 source changed during traversal: {error.filename}"
            ) from error
        raise RuntimeError(
            f"file-index-v2 source traversal failed: {error}"
        ) from error

    result: List[tuple[str, Path]] = []
    unusable: List[str] = []
    for current_root, directories, files in os.walk(
        project_root, onerror=fail_walk
    ):
        root_path = Path(current_root)
        relative_root = root_path.relative_to(project_root)
        relative_root_text = "" if str(relative_root) == "." else relative_root.as_posix()
        normalized_root = normalize_rel_path(relative_root) if relative_root_text else ""
        directories[:] = [
            directory
            for directory in directories
            if not _policy_denies_path(
                f"{relative_root_text}/{directory}"
                if relative_root_text
                else directory,
                policy,
            )
            and not should_ignore(
                f"{relative_root_text}/{directory}/"
                if relative_root_text
                else f"{directory}/",
                compiled,
            )
        ]
        for filename in files:
            relative_path = (
                f"{relative_root_text}/{filename}"
                if relative_root_text
                else filename
            )
            if _policy_denies_path(relative_path, policy) or should_ignore(
                relative_path, compiled
            ):
                continue
            path = root_path / filename
            if is_binary_file(path):
                continue
            normalized_path = f"{normalized_root}/{filename}" if normalized_root else filename
            if not _is_usable_file_index_v2_name(normalized_path):
                unusable.append(normalized_path)
                continue
            try:
                size = path.stat().st_size
            except FileNotFoundError as error:
                raise _FileIndexSourceSnapshotChanged(
                    f"file-index-v2 source changed during stat: {relative_path}"
                ) from error
            except OSError as error:
                raise RuntimeError(
                    f"file-index-v2 source stat failed: {relative_path}: {error}"
                ) from error
            if size <= MAX_FILE_SIZE:
                result.append((normalized_path, path))
    _warn_unusable_paths("visible", unusable)
    return result


def _visible_file_records(
    root: Path,
    git_snapshot: Optional[Dict[str, Optional[str]]] = None,
    inherited_records: Optional[Dict[str, Dict[str, Any]]] = None,
) -> List[Dict[str, Any]]:
    """Capture one fixed visible corpus using Git objects for clean paths.

    The index blob, not checkout bytes, is canonical for a clean tracked file.
    This preserves inherited classification across EOL/smudge filters while
    still treating staged branch differences as overlay input. Dirty and
    untracked bytes are read exactly once and retained in the returned records.
    """
    visible_paths: Dict[str, Path] = {}
    for rel_path, path in _collect_file_index_v2_files_strict(root):
        if rel_path in visible_paths:
            raise RuntimeError("file-index-v2 source contains duplicate normalized paths")
        visible_paths[rel_path] = path

    records_by_path: Dict[str, Dict[str, Any]] = {}
    clean_paths: set[str] = set()
    if git_snapshot is not None:
        dirty_paths = _git_worktree_dirty_paths(root)
        index_entries = {
            rel_path: (blob_oid, size)
            for rel_path, blob_oid, size in _git_index_blob_entries(root)
            if rel_path in visible_paths and rel_path not in dirty_paths
        }
        entries_to_read: List[tuple[str, str, int]] = []
        inherited_records = inherited_records or {}
        for rel_path, (blob_oid, size) in sorted(index_entries.items()):
            inherited = inherited_records.get(rel_path)
            if inherited is not None and inherited.get("source_object") == f"git:{blob_oid}":
                records_by_path[rel_path] = inherited
                clean_paths.add(rel_path)
            else:
                entries_to_read.append((rel_path, blob_oid, size))
        for batch in _bounded_blob_entry_batches(entries_to_read):
            blobs = _git_cat_file_batch(root, batch)
            if set(blobs) != {rel_path for rel_path, _, _ in batch}:
                raise RuntimeError("git cat-file omitted a clean tracked source")
            for rel_path, blob_oid, _ in batch:
                record = _record_from_bytes(rel_path, blobs[rel_path])
                if record is not None:
                    record["source_object"] = f"git:{blob_oid}"
                    records_by_path[rel_path] = record
                clean_paths.add(rel_path)

    for rel_path, path in sorted(visible_paths.items()):
        if rel_path in clean_paths:
            continue
        try:
            content = path.read_bytes()
        except FileNotFoundError as error:
            raise _FileIndexSourceSnapshotChanged(
                f"file-index-v2 source changed during capture: {rel_path}"
            ) from error
        except OSError as error:
            raise RuntimeError(
                f"file-index-v2 source is unreadable: {rel_path}: {error}"
            ) from error
        record = _record_from_bytes(rel_path, content)
        if record is not None:
            records_by_path[rel_path] = record
    return [records_by_path[path] for path in sorted(records_by_path)]


def _capture_visible_file_records(
    root: Path,
    git_snapshot: Optional[Dict[str, Optional[str]]],
    inherited_records: Optional[Dict[str, Dict[str, Any]]] = None,
) -> List[Dict[str, Any]]:
    for _ in range(2):
        try:
            return _visible_file_records(root, git_snapshot, inherited_records)
        except _FileIndexSourceSnapshotChanged:
            continue
    raise _FileIndexSourceSnapshotChanged(
        "file-index-v2 source kept changing during fixed capture"
    )


def _git_command(root: Path, args: Sequence[str], input_bytes: Optional[bytes] = None):
    environment = os.environ.copy()
    for override in (
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_NAMESPACE",
        "GIT_COMMON_DIR",
    ):
        environment.pop(override, None)
    environment["GIT_NO_LAZY_FETCH"] = "1"
    environment["GIT_TERMINAL_PROMPT"] = "0"
    try:
        return subprocess.run(
            ["git", "-C", str(root), *args],
            input=input_bytes,
            check=False,
            capture_output=True,
            env=environment,
            timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise RuntimeError(f"git {' '.join(args)} failed: {error}") from error


def _canonical_git_tree(root: Path) -> Optional[Dict[str, Optional[str]]]:
    """Pin the first available canonical local ref without fetching."""
    boundary_fields = []
    head_tree_oid = None
    try:
        boundary_probe = _git_command(
            root, ["rev-parse", "--is-inside-work-tree", "--show-toplevel", "--show-prefix",
                   "--verify", "--quiet", "HEAD^{tree}"]
        )
        if boundary_probe.returncode in (0, 1) and isinstance(boundary_probe.stdout, bytes):
            boundary_fields = boundary_probe.stdout.split(b"\n")
            if boundary_probe.returncode == 0:
                if len(boundary_fields) == 5 and boundary_fields[-1] == b"":
                    candidate = boundary_fields[3].lower()
                    if len(candidate) in (40, 64) and all(char in b"0123456789abcdef" for char in candidate):
                        head_tree_oid = candidate.decode("ascii")
                        del boundary_fields[3]
                    else:
                        boundary_fields = []
                else:
                    boundary_fields = []
    except RuntimeError:
        # Keep the original boundary/error classification on probe failure.
        pass
    if (len(boundary_fields) == 4 and boundary_fields[-1] == b""
            and boundary_fields[0] in (b"true", b"false")):
        root_output, prefix_bytes = boundary_fields[1:3]
    else:
        head_tree_oid = None
        repository_probe = _git_command(root, ["rev-parse", "--is-inside-work-tree"])
        if repository_probe.returncode != 0:
            if (root / ".git").exists():
                raise RuntimeError("git repository metadata is present but unreadable")
            return None
        top_level = _git_command(root, ["rev-parse", "--show-toplevel"])
        prefix_output = _git_command(root, ["rev-parse", "--show-prefix"])
        if top_level.returncode != 0 or prefix_output.returncode != 0:
            raise RuntimeError("git repository root boundary could not be resolved")
        root_output, prefix_bytes = top_level.stdout, prefix_output.stdout
    try:
        top_level_path = Path(root_output.decode("utf-8", errors="strict").strip())
        tree_prefix = prefix_bytes.decode("utf-8", errors="strict").strip()
    except UnicodeDecodeError as error:
        raise RuntimeError("git repository root boundary is not valid UTF-8") from error
    if tree_prefix and not tree_prefix.endswith("/"):
        raise RuntimeError("git repository prefix is malformed")
    expected_root = top_level_path.joinpath(*tree_prefix.rstrip("/").split("/"))
    if root.resolve() != expected_root.resolve():
        raise RuntimeError("git project root does not match its repository prefix")
    candidates = (
        ("origin/develop", "refs/remotes/origin/develop"),
        ("origin/HEAD", "refs/remotes/origin/HEAD"),
        ("origin/main", "refs/remotes/origin/main"),
        ("origin/master", "refs/remotes/origin/master"),
    )
    ref_listing = _git_command(
        root,
        [
            "for-each-ref",
            "--format=%(refname)",
            *(refname for _, refname in candidates),
            "refs/heads/",
        ],
    )
    if ref_listing.returncode != 0:
        raise RuntimeError("git canonical ref existence probe failed")
    try:
        existing_refs = {
            line
            for line in ref_listing.stdout.decode("utf-8", errors="strict").splitlines()
            if line
        }
    except UnicodeDecodeError as error:
        raise RuntimeError("git canonical ref listing is not valid UTF-8") from error
    candidate_presence = [
        (reference, refname in existing_refs) for reference, refname in candidates
    ]
    candidate_presence.append(("HEAD", True))

    for reference, exists in candidate_presence:
        if not exists:
            continue
        if reference == "HEAD" and head_tree_oid is not None:
            return {"reference": reference, "root_tree_oid": head_tree_oid,
                    "tree_prefix": tree_prefix}
        expression = f"{reference}^{{tree}}"
        completed = _git_command(root, ["rev-parse", "--verify", "--quiet", expression])
        if completed.returncode != 0:
            if reference == "HEAD":
                head_probe = _git_command(
                    root, ["rev-parse", "--symbolic-full-name", "--verify", "--quiet", "HEAD"]
                )
                if head_probe.returncode == 0:
                    head_exists = True
                else:
                    symbolic_head = _git_command(root, ["symbolic-ref", "--quiet", "HEAD"])
                    if symbolic_head.returncode == 0:
                        try:
                            head_target = symbolic_head.stdout.decode(
                                "utf-8", errors="strict"
                            ).strip()
                        except UnicodeDecodeError as error:
                            raise RuntimeError("git symbolic HEAD is not valid UTF-8") from error
                        head_exists = head_target in existing_refs
                    else:
                        # A valid repository always has HEAD. A non-symbolic HEAD that
                        # cannot resolve is detached on a missing/corrupt object.
                        head_exists = True
                if not head_exists:
                    continue
            stderr = completed.stderr.decode("utf-8", errors="replace").strip()
            raise RuntimeError(
                f"git canonical ref {expression} exists but could not be peeled: {stderr}"
            )
        tree_oid = completed.stdout.decode("ascii", errors="ignore").strip().lower()
        if len(tree_oid) in (40, 64) and all(char in "0123456789abcdef" for char in tree_oid):
            return {
                "reference": reference,
                "root_tree_oid": tree_oid,
                "tree_prefix": tree_prefix,
            }
        raise RuntimeError(f"git rev-parse returned an invalid tree OID for {expression}")
    return {"reference": None, "root_tree_oid": None, "tree_prefix": tree_prefix}


def _canonical_git_rel_path(raw_path: bytes, tree_prefix: str) -> Optional[str]:
    """Return the project-relative path, or None for a name the index cannot hold.

    One such file must not stop the index of every other file.
    """
    prefix = tree_prefix.encode("utf-8")
    if not raw_path.startswith(prefix):
        raise RuntimeError("git tree path escaped the project prefix")
    try:
        rel_path = raw_path[len(prefix) :].decode("utf-8", errors="strict")
    except UnicodeDecodeError:
        return None
    return rel_path if _is_safe_file_index_v2_logical_path(rel_path) else None


def _warn_unusable_paths(source: str, names: Sequence[Any]) -> None:
    if names:
        print(
            f"Warning: {len(names)} {source} file(s) are not indexed because their "
            f"names are not usable, e.g. {ascii(names[0])}",
            file=sys.stderr,
        )


def _git_worktree_dirty_paths(root: Path) -> set[str]:
    completed = _git_command(
        root, ["diff-files", "--name-only", "-z", "--relative", "--", "."]
    )
    if completed.returncode != 0:
        raise RuntimeError("git diff-files failed during source capture")
    dirty = set()
    for raw_path in completed.stdout.split(b"\0"):
        rel_path = _canonical_git_rel_path(raw_path, "") if raw_path else None
        if rel_path is not None:
            dirty.add(rel_path)
    return dirty


def _git_index_blob_entries(root: Path) -> List[tuple[str, str, int]]:
    completed = _git_command(root, ["ls-files", "--stage", "-z", "--", "."])
    if completed.returncode != 0:
        raise RuntimeError("git ls-files failed during source capture")
    staged: List[tuple[str, str]] = []
    normalized_paths = set()
    for raw_entry in completed.stdout.split(b"\0"):
        if not raw_entry:
            continue
        if b"\t" not in raw_entry:
            raise RuntimeError("git ls-files returned a malformed entry")
        header, raw_path = raw_entry.split(b"\t", 1)
        parts = header.split()
        if len(parts) != 3:
            raise RuntimeError("git ls-files returned a malformed header")
        mode, raw_oid, raw_stage = parts
        if raw_stage != b"0" or mode not in {b"100644", b"100755"}:
            continue
        try:
            oid = raw_oid.decode("ascii", errors="strict").lower()
        except UnicodeDecodeError as error:
            raise RuntimeError("git index returned an invalid blob OID") from error
        if len(oid) not in (40, 64) or any(
            char not in "0123456789abcdef" for char in oid
        ):
            raise RuntimeError("git index returned an invalid blob OID")
        rel_path = _canonical_git_rel_path(raw_path, "")
        if rel_path is None:
            continue
        if rel_path in normalized_paths:
            raise RuntimeError("git index contains duplicate normalized paths")
        normalized_paths.add(rel_path)
        staged.append((rel_path, oid))

    if not staged:
        return []
    request = b"".join(oid.encode("ascii") + b"\n" for _, oid in staged)
    checked = _git_command(
        root,
        ["cat-file", "--batch-check=%(objectname) %(objecttype) %(objectsize)"],
        input_bytes=request,
    )
    if checked.returncode != 0:
        raise RuntimeError("git cat-file --batch-check failed for index blobs")
    lines = checked.stdout.splitlines()
    if len(lines) != len(staged):
        raise RuntimeError("git cat-file --batch-check returned the wrong object count")
    entries: List[tuple[str, str, int]] = []
    for (rel_path, expected_oid), line in zip(staged, lines):
        fields = line.split()
        if len(fields) != 3 or fields[1] != b"blob":
            raise RuntimeError("git index object is not a blob")
        try:
            actual_oid = fields[0].decode("ascii", errors="strict").lower()
            size = int(fields[2])
        except (UnicodeDecodeError, ValueError) as error:
            raise RuntimeError("git index returned invalid blob metadata") from error
        if actual_oid != expected_oid or size < 0:
            raise RuntimeError("git index blob metadata changed during capture")
        if (
            size <= MAX_FILE_SIZE
            and Path(rel_path).suffix.lower() not in BINARY_EXTENSIONS
            and not _policy_denies_path(rel_path)
            and classify_file_bucket(rel_path) != "skip"
        ):
            entries.append((rel_path, expected_oid, size))
    entries.sort(key=lambda item: item[0])
    return entries


def _git_tree_blob_entries(
    root: Path, tree_oid: str, tree_prefix: str
) -> List[tuple[str, str, int]]:
    pathspec = f"{tree_prefix}." if tree_prefix else "."
    completed = _git_command(
        root, ["ls-tree", "-rlz", "--full-tree", tree_oid, "--", pathspec]
    )
    if completed.returncode != 0:
        raise RuntimeError("git ls-tree failed for the pinned canonical tree")
    entries: List[tuple[str, str, int]] = []
    normalized_paths = set()
    unusable: List[bytes] = []
    for raw_entry in completed.stdout.split(b"\0"):
        if not raw_entry:
            continue
        if b"\t" not in raw_entry:
            raise RuntimeError("git ls-tree returned a malformed entry")
        header, raw_path = raw_entry.split(b"\t", 1)
        header_parts = header.split()
        if len(header_parts) != 4:
            raise RuntimeError("git ls-tree returned a malformed header")
        if header_parts[1] != b"blob" or header_parts[0] not in {b"100644", b"100755"}:
            continue
        rel_path = _canonical_git_rel_path(raw_path, tree_prefix)
        if rel_path is None:
            unusable.append(raw_path)
            continue
        try:
            oid = header_parts[2].decode("ascii", errors="strict").lower()
            size = int(header_parts[3])
        except (UnicodeDecodeError, ValueError) as error:
            raise RuntimeError("git ls-tree returned invalid blob identity") from error
        if (
            len(oid) not in (40, 64)
            or any(char not in "0123456789abcdef" for char in oid)
            or size < 0
        ):
            raise RuntimeError("git ls-tree returned invalid blob identity")
        if rel_path in normalized_paths:
            raise RuntimeError("git tree contains duplicate normalized paths")
        normalized_paths.add(rel_path)
        if (
            size > MAX_FILE_SIZE
            or Path(rel_path).suffix.lower() in BINARY_EXTENSIONS
            or _policy_denies_path(rel_path)
            or classify_file_bucket(rel_path) == "skip"
        ):
            continue
        entries.append((rel_path, oid, size))
    _warn_unusable_paths("canonical", unusable)
    entries.sort(key=lambda item: item[0])
    return entries


def _git_cat_file_batch(
    root: Path, entries: Sequence[tuple[str, str, int]]
) -> Dict[str, bytes]:
    if not entries:
        return {}
    request = b"".join(oid.encode("ascii") + b"\n" for _, oid, _ in entries)
    completed = _git_command(root, ["cat-file", "--batch"], input_bytes=request)
    if completed.returncode != 0:
        raise RuntimeError("git cat-file --batch failed for the pinned canonical tree")
    output = completed.stdout
    cursor = 0
    blobs: Dict[str, bytes] = {}
    for rel_path, expected_oid, expected_size in entries:
        line_end = output.find(b"\n", cursor)
        if line_end < 0:
            raise RuntimeError("git cat-file --batch truncated an object header")
        header = output[cursor:line_end].decode("ascii", errors="replace").split()
        cursor = line_end + 1
        if len(header) != 3 or header[0].lower() != expected_oid or header[1] != "blob":
            raise RuntimeError("git cat-file --batch returned an unexpected object")
        try:
            size = int(header[2])
        except ValueError:
            raise RuntimeError("git cat-file --batch returned an invalid object size")
        if size != expected_size:
            raise RuntimeError("git cat-file --batch returned an unexpected object size")
        blob = output[cursor : cursor + size]
        cursor += size
        if output[cursor : cursor + 1] != b"\n":
            raise RuntimeError("git cat-file --batch truncated object content")
        cursor += 1
        blobs[rel_path] = blob
    return blobs


def _bounded_blob_entry_batches(
    entries: Sequence[tuple[str, str, int]],
) -> Iterator[List[tuple[str, str, int]]]:
    batch: List[tuple[str, str, int]] = []
    batch_bytes = 0
    for entry in entries:
        if batch and batch_bytes + entry[2] > CANONICAL_BLOB_BATCH_BYTES:
            yield batch
            batch = []
            batch_bytes = 0
        batch.append(entry)
        batch_bytes += entry[2]
    if batch:
        yield batch


def _file_payload_matches_manifest(document: Any, metadata: Any, entry: Dict[str, Any]) -> bool:
    try:
        return (isinstance(document, str) and isinstance(metadata, dict)
                and hashlib.sha256(document.encode("utf-8")).hexdigest() == entry["payload_digest"]
                and _sha256_json(metadata) == entry["metadata_digest"])
    except (KeyError, TypeError, ValueError):
        return False


def _file_index_v2_reuse_inputs(
    repo_hash: str, worktree_hash: str, descriptor: Dict[str, Any], db_root: Optional[Path],
) -> Dict[str, Dict[str, Any]]:
    """Read prior immutable metadata, not a proof of current native membership."""
    root = resolve_file_index_v2_root(repo_hash, db_root=db_root)
    worktree = root / "worktrees" / _safe_artifact_id(worktree_hash)
    try:
        head = _read_file_index_v2_head(worktree / "head.json")
        if head is None:
            return {}
        view_dir = worktree / "views" / head["active_view_id"]
        view = _read_artifact_descriptor(view_dir)
        if (view is None or view.get("repo_hash") != repo_hash
                or view.get("worktree_hash") != worktree_hash
                or not file_index_compatibility(view.get("compatibility", {}), descriptor)
                or not _verify_file_index_v2_view(view_dir, metadata_only=True)):
            return {}
        result = {}
        for kind, directory in (
            ("base", root / "bases" / view["base_generation_id"]),
            ("overlay", worktree / "overlays" / view["overlay_generation_id"]),
        ):
            loaded = _load_file_index_v2_artifact_metadata(directory, kind)
            if loaded is None or not _uses_file_record_pool(loaded[0]):
                return {}
            previous, entries, _ = loaded
            if not file_index_compatibility(previous["compatibility"], descriptor):
                return {}
            result[kind] = {"descriptor": previous,
                            "entries": {entry["path"]: entry for entry in entries},
                            "store": _file_artifact_store(directory, previous),
                            "invalid_paths": set()}
        return result
    except (OSError, ValueError, TypeError, KeyError):
        # Unknown or broken prior metadata supplies no reusable proof.
        return {}


def _file_reusable_payload_records(
    reuse_inputs: Dict[str, Any], entries: Sequence[tuple[str, str, int]],
) -> Dict[str, Dict[str, Any]]:
    """Load actual persisted payloads only for matching canonical Git blobs."""
    previous = reuse_inputs["descriptor"]
    dimension = _expected_file_index_vector_dimension(previous["compatibility"])
    candidates = {}
    for path, oid, size in entries:
        entry = reuse_inputs["entries"].get(path)
        bucket = classify_file_bucket(path)
        if (entry is not None and entry["source_object"] == f"git:{oid}"
                and entry["dimension"] == dimension
                and entry["scope"] == ("files" if bucket == "code" else "files-docs")):
            candidates[_file_record_id(entry)] = (entry, oid, size, bucket)
    result = {}
    store = reuse_inputs["store"]
    opened = []
    try:
        if not (store / "chroma.sqlite3").is_file():
            return result
        with acquire_lock(store.parent, exclusive=False):
            for scope, collection_name in (("files", V2_FILES_CODE_COLLECTION), ("files-docs", V2_FILES_DOCS_COLLECTION)):
                selected = [record_id for record_id, (entry, _, _, _) in candidates.items() if entry["scope"] == scope]
                if not selected:
                    continue
                client, collection = _open_file_index_v2_collection(store, collection_name)
                opened.append(client)
                for start in range(0, len(selected), INDEX_RECORD_READ_BATCH):
                    requested = selected[start:start + INDEX_RECORD_READ_BATCH]
                    got = collection.get(ids=requested, include=["documents", "metadatas"])
                    ids, documents, metadatas = got["ids"], got.get("documents") or [], got.get("metadatas") or []
                    if not (len(ids) == len(documents) == len(metadatas)):
                        continue
                    for record_id, document, metadata in zip(ids, documents, metadatas):
                        if record_id not in requested:
                            continue
                        entry, oid, size, bucket = candidates[record_id]
                        if (not _file_payload_matches_manifest(document, metadata, entry)
                                or type(metadata.get("size")) is not int or metadata["size"] != size
                                or metadata.get("path") != entry["path"] or metadata.get("bucket") != bucket):
                            continue
                        identity = file_embedding_cas_key(
                            _embedding_contract(previous["compatibility"]),
                            _final_passage_input(previous["compatibility"], document),
                        )
                        if any(identity[key] != entry[key] for key in ("cas_key", "input_digest")):
                            continue
                        result[entry["path"]] = {"path": entry["path"], "bucket": bucket,
                            "document": document, "metadata": metadata,
                            "source_digest": entry["source_digest"], "source_object": f"git:{oid}"}
        return result
    except Exception:
        # Any uncertain candidates take the original source/parser path.
        result.clear()
        return result
    finally:
        for client in opened:
            _close_chroma_client(client)
        reuse_inputs["invalid_paths"].update(
            entry["path"] for entry, _, _, _ in candidates.values() if entry["path"] not in result
        )


def _entries_a_search_covers(
    root: Path, entries: List[tuple[str, str, int]]
) -> List[tuple[str, str, int]]:
    """Leave out what the `.ignore` files of the same tree name.

    The overlay of a worktree hides or adds what its own files decide, so this
    only spares the embeddings that no worktree of this tree would show.
    """
    rules = [entry for entry in entries if entry[0].rpartition("/")[2] == IGNORE_FILE]
    if not rules:
        return entries
    contents = _git_cat_file_batch(root, rules)
    compiled = tuple(
        pattern
        for path in sorted(contents, key=lambda path: path.count("/"))
        for base, raw in _ignore_patterns(contents[path], path.rpartition("/")[0])
        if (pattern := _pattern_to_regex(raw, base)) is not None
    )
    return [entry for entry in entries if not should_ignore(entry[0], compiled)]


def _canonical_base_records(
    root: Path, snapshot: Dict[str, Optional[str]],
    *, reuse_inputs: Optional[Dict[str, Any]] = None,
) -> List[Dict[str, Any]]:
    tree_oid = snapshot.get("root_tree_oid")
    if tree_oid is None:
        return []
    entries = _git_tree_blob_entries(root, tree_oid, snapshot.get("tree_prefix") or "")
    entries = _entries_a_search_covers(root, entries)
    reused = _file_reusable_payload_records(reuse_inputs, entries) if reuse_inputs is not None else {}
    records: List[Dict[str, Any]] = list(reused.values())
    entries = [entry for entry in entries if entry[0] not in reused]
    for entry_batch in _bounded_blob_entry_batches(entries):
        blobs = _git_cat_file_batch(root, entry_batch)
        if set(blobs) != {rel_path for rel_path, _, _ in entry_batch}:
            raise RuntimeError("git cat-file did not return every pinned tree blob")
        for rel_path, blob_oid, _ in entry_batch:
            record = _record_from_bytes(rel_path, blobs[rel_path])
            if record is None:
                continue
            record["source_object"] = f"git:{blob_oid}"
            records.append(record)
    records.sort(key=lambda record: record["path"])
    return records


def _final_passage_input(descriptor: Dict[str, Any], document: str) -> str:
    prefix = str(descriptor.get("passage_prefix") or "passage: ")
    return document if document.startswith(prefix) else f"{prefix}{document}"


def _cas_entry_path(cas_root: Path, cas_key: str) -> Path:
    safe_key = _safe_artifact_id(cas_key)
    return cas_root / safe_key[:2] / f"{safe_key}.json"


def _vector_checksum(vector: Sequence[Any]) -> str:
    return hashlib.sha256(
        _stable_json_bytes([float(value) for value in vector])
    ).hexdigest()


def _chroma_vector_matches_cas(
    stored: Sequence[Any], expected: Sequence[Any]
) -> bool:
    """Allow only Chroma's float32 roundtrip drift at the storage boundary."""
    if len(stored) != len(expected):
        return False
    try:
        numpy = sys.modules.get("numpy")
        if (numpy is not None and type(stored) is numpy.ndarray
                and stored.ndim == 1 and stored.dtype.kind == "f"
                and stored.dtype.itemsize in (4, 8)):
            native_expected = (
                type(expected) in (list, tuple)
                and all(type(value) is float for value in expected)
            ) or (
                type(expected) is numpy.ndarray and expected.ndim == 1
                and expected.dtype.kind == "f" and expected.dtype.itemsize in (4, 8)
            )
            if native_expected:
                left = stored.astype(numpy.float64, copy=False)
                right = numpy.asarray(expected, dtype=numpy.float64)
                with numpy.errstate(over="ignore", invalid="ignore"):
                    return bool(numpy.all(numpy.isfinite(left))
                                and numpy.all(numpy.abs(left - right) <= 1e-6))
        return all(
            math.isfinite(float(left))
            and math.isclose(
                float(left),
                float(right),
                rel_tol=0.0,
                abs_tol=1e-6,
            )
            for left, right in zip(stored, expected)
        )
    except (TypeError, ValueError, OverflowError):
        return False


def _file_index_timestamp() -> str:
    return datetime.datetime.now(datetime.timezone.utc).isoformat()


def _is_file_index_timestamp(value: Any) -> bool:
    if not isinstance(value, str) or not value:
        return False
    try:
        parsed = datetime.datetime.fromisoformat(value)
    except ValueError:
        return False
    return parsed.tzinfo is not None


def _expected_file_index_vector_dimension(descriptor: Dict[str, Any]) -> int:
    declared_dimension = int(descriptor["dimension"])
    if (
        os.environ.get("GWT_INDEX_FAKE_EMBEDDING") == "1"
        and declared_dimension == default_file_index_compatibility()["dimension"]
    ):
        return _FakeEmbeddingModel.DIM
    return declared_dimension


def _read_cas_vector(
    cas_root: Path,
    identity: Dict[str, str],
    embedding_contract: Dict[str, Any],
    expected_dimension: int,
    *,
    expected_manifest_checksum: Optional[str] = None,
) -> Optional[List[float]]:
    path = _cas_entry_path(cas_root, identity["cas_key"])
    try:
        payload = json.loads(path.read_text(encoding="utf-8"))
        vector = [float(value) for value in payload["vector"]]
    except (OSError, ValueError, TypeError, KeyError):
        return None
    if (
        not vector
        or not all(math.isfinite(value) for value in vector)
        or payload.get("schema_version") != 1
        or payload.get("cas_key") != identity["cas_key"]
        or payload.get("input_digest") != identity["input_digest"]
        or payload.get("embedding_contract") != embedding_contract
        or payload.get("dimension") != expected_dimension
        or len(vector) != expected_dimension
        or not _is_file_index_timestamp(payload.get("created_at"))
        or not _is_file_index_timestamp(payload.get("last_verified_at"))
    ):
        return None
    checksum = _vector_checksum(vector)
    if (payload.get("vector_checksum") != checksum
            or (expected_manifest_checksum is not None
                and expected_manifest_checksum != checksum)):
        return None
    return vector


def _write_bytes_atomic(path: Path, content: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(
        f".{path.name}.{os.getpid()}.{time.time_ns()}.tmp"
    )
    try:
        temporary.write_bytes(content)
        os.replace(temporary, path)
    finally:
        try:
            temporary.unlink()
        except OSError:
            pass


def _fsync_directory(path: Path) -> None:
    """Persist directory entries where the platform exposes directory fsync."""
    if os.name == "nt":
        return
    flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0)
    directory_fd = os.open(str(path), flags)
    try:
        os.fsync(directory_fd)
    finally:
        os.close(directory_fd)


def _fsync_file_index_v2_directory(path: Path) -> None:
    for current_root, _directories, filenames in os.walk(path, topdown=False):
        current = Path(current_root)
        for filename in filenames:
            # Windows rejects fsync on a read-only handle (EBADF), so open
            # read/write without truncating; POSIX accepts either mode.
            with (current / filename).open("r+b") as artifact:
                os.fsync(artifact.fileno())
        _fsync_directory(current)


def _durably_replace_file_index_v2_directory(staging: Path, target: Path) -> None:
    """Publish a verified immutable directory before a durable head names it."""
    _fsync_file_index_v2_directory(staging)
    target.parent.mkdir(parents=True, exist_ok=True)
    _replace_staging_generation(staging, target)
    _fsync_directory(target.parent)


def _write_cas_vector(
    cas_root: Path,
    identity: Dict[str, str],
    embedding_contract: Dict[str, Any],
    vector: Sequence[Any],
    expected_dimension: int,
) -> List[float]:
    normalized = [float(value) for value in vector]
    if (
        len(normalized) != expected_dimension
        or not all(math.isfinite(value) for value in normalized)
    ):
        raise ValueError("embedding CAS vector has invalid values or dimension")
    path = _cas_entry_path(cas_root, identity["cas_key"])
    path.parent.mkdir(parents=True, exist_ok=True)
    timestamp = _file_index_timestamp()
    payload = {
        "schema_version": 1,
        "cas_key": identity["cas_key"],
        "input_digest": identity["input_digest"],
        "embedding_contract": embedding_contract,
        "vector": normalized,
        "vector_checksum": _vector_checksum(normalized),
        "dimension": expected_dimension,
        "created_at": timestamp,
        "last_verified_at": timestamp,
    }
    _write_bytes_atomic(path, _stable_json_bytes(payload))
    return normalized


def _plan_file_artifact(
    records: Sequence[Dict[str, Any]],
    descriptor: Dict[str, Any],
) -> tuple[List[Dict[str, str]], List[Dict[str, Any]]]:
    """Plan stable identities and manifest fields without retaining model inputs."""
    embedding_contract = _embedding_contract(descriptor)
    identities: List[Dict[str, str]] = []
    manifest_plans: List[Dict[str, Any]] = []
    for record in records:
        model_input = _final_passage_input(descriptor, record["document"])
        identity = file_embedding_cas_key(embedding_contract, model_input)
        identities.append(identity)
        manifest_plans.append(
            {
                "path": record["path"],
                "source_object": record["source_object"],
                "source_digest": record["source_digest"],
                "payload_digest": hashlib.sha256(
                    record["document"].encode("utf-8")
                ).hexdigest(),
                "metadata_digest": _sha256_json(record["metadata"]),
                "scope": "files" if record["bucket"] == "code" else "files-docs",
                "cas_key": identity["cas_key"],
                "input_digest": identity["input_digest"],
            }
        )
    return identities, manifest_plans


def _resolve_record_vector_batch(
    records: Sequence[Dict[str, Any]],
    identities: Sequence[Dict[str, str]],
    descriptor: Dict[str, Any],
    cas_root: Path,
) -> tuple[List[List[float]], int, int]:
    """Resolve at most one bounded batch under the repo-wide CAS lock."""
    if len(records) != len(identities) or len(records) > FILE_INDEX_V2_VECTOR_BATCH:
        raise ValueError("file-index-v2 vector batch violates the bounded contract")
    embedding_contract = _embedding_contract(descriptor)
    expected_dimension = _expected_file_index_vector_dimension(descriptor)
    inputs = [
        _final_passage_input(descriptor, record["document"]) for record in records
    ]
    vectors: List[Optional[List[float]]] = [None] * len(records)
    hits = 0
    computed = 0
    populate_lock = cas_root / ".populate"
    with acquire_lock(populate_lock, exclusive=True):
        missing: List[int] = []
        for index, identity in enumerate(identities):
            cached = _read_cas_vector(
                cas_root, identity, embedding_contract, expected_dimension
            )
            if cached is None:
                missing.append(index)
            else:
                vectors[index] = cached
                hits += 1
        if missing:
            model_inputs = [inputs[index] for index in missing]
            _postpone_cold_model_load(FILE_INDEX_V2_MODEL_REVISION)
            encoded = _get_embedding_model(FILE_INDEX_V2_MODEL_REVISION).encode(
                model_inputs
            )
            if len(encoded) != len(missing):
                raise ValueError("embedding model returned the wrong vector count")
            for index, vector in zip(missing, encoded):
                vectors[index] = _write_cas_vector(
                    cas_root,
                    identities[index],
                    embedding_contract,
                    vector,
                    expected_dimension,
                )
                computed += 1
    return [vector or [] for vector in vectors], computed, hits


def _manifest_entry_with_vector(
    manifest_plan: Dict[str, Any], vector: Sequence[Any]
) -> Dict[str, Any]:
    return {
        **manifest_plan,
        "vector_checksum": _vector_checksum(vector),
        "dimension": len(vector),
    }


def _write_json_atomic(path: Path, payload: Dict[str, Any]) -> None:
    _write_bytes_atomic(path, _stable_json_bytes(payload))


def _read_artifact_descriptor(path: Path) -> Optional[Dict[str, Any]]:
    try:
        payload = json.loads((path / "descriptor.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return payload if isinstance(payload, dict) else None


def _json_typed_equal(left: Any, right: Any) -> bool:
    if type(left) is not type(right):
        return False
    if isinstance(left, dict):
        return set(left) == set(right) and all(
            _json_typed_equal(left[key], right[key]) for key in left
        )
    if isinstance(left, list):
        return len(left) == len(right) and all(
            _json_typed_equal(left_item, right_item)
            for left_item, right_item in zip(left, right)
        )
    return left == right


def _count_incompatible_artifacts(
    artifacts_root: Path,
    source_field: str,
    source_identity: Optional[str],
    descriptor: Dict[str, Any],
) -> int:
    try:
        artifacts = list(artifacts_root.iterdir())
    except OSError:
        return 0
    rejected = 0
    for artifact in artifacts:
        existing = _read_artifact_descriptor(artifact)
        if (
            not existing
            or source_field not in existing
            or existing.get(source_field) != source_identity
        ):
            continue
        if not file_index_compatibility(existing.get("compatibility", {}), descriptor):
            rejected += 1
    return rejected


def _file_index_record_identity(record: Dict[str, Any]) -> tuple[str, str, str, str, str]:
    """Return every field that can change a persisted file document."""
    return (
        record["path"],
        record["source_digest"],
        record["bucket"],
        hashlib.sha256(record["document"].encode("utf-8")).hexdigest(),
        _sha256_json(record["metadata"]),
    )


def _plan_file_index_v2_overlay(
    base_records: Sequence[Dict[str, Any]],
    visible_records: Sequence[Dict[str, Any]],
) -> Dict[str, Any]:
    """Classify one immutable worktree snapshot against its pinned base.

    Equality deliberately includes path, source bytes, scope, final payload,
    and metadata. A source-digest-only diff would miss path-policy scope moves
    and payload-builder changes, allowing the old base record to leak through.
    """
    base_by_path = {record["path"]: record for record in base_records}
    visible_by_path = {record["path"]: record for record in visible_records}
    inherited: List[str] = []
    upserts: List[Dict[str, Any]] = []
    files_shadow: set[str] = set()
    files_docs_shadow: set[str] = set()

    def add_shadow(record: Dict[str, Any]) -> None:
        target = files_shadow if record["bucket"] == "code" else files_docs_shadow
        target.add(record["path"])

    for path in sorted(visible_by_path):
        record = visible_by_path[path]
        base_record = base_by_path.get(path)
        if base_record is not None and _file_index_record_identity(
            base_record
        ) == _file_index_record_identity(record):
            inherited.append(path)
            continue
        upserts.append(record)
        add_shadow(record)
        if base_record is not None:
            # Same-path scope movement shadows the old scope and upserts the
            # new one in the same overlay/View publication.
            add_shadow(base_record)

    tombstones = sorted(set(base_by_path) - set(visible_by_path))
    for path in tombstones:
        add_shadow(base_by_path[path])

    source_snapshot_id = _sha256_json(
        [_file_index_record_identity(visible_by_path[path]) for path in sorted(visible_by_path)]
    )
    return {
        "source_snapshot_id": source_snapshot_id,
        "inherited": inherited,
        "upserts": upserts,
        "tombstones": tombstones,
        "files_shadow": sorted(files_shadow),
        "files_docs_shadow": sorted(files_docs_shadow),
    }


def _uses_file_record_pool(descriptor: Dict[str, Any]) -> bool:
    return descriptor["compatibility"]["writer_protocol"] == FILE_INDEX_V2_WRITER_PROTOCOL


def _file_artifact_store(artifact_dir: Path, descriptor: Dict[str, Any]) -> Path:
    if not _uses_file_record_pool(descriptor):
        return artifact_dir / "store"
    v2_root = artifact_dir.parent.parent if descriptor["kind"] == "base" else artifact_dir.parents[3]
    contract_id = _sha256_json(_semantic_file_index_contract(descriptor["compatibility"]))
    return v2_root / "record-stores" / FILE_INDEX_V2_WRITER_PROTOCOL / contract_id / "store"


def _file_record_id(entry: Dict[str, Any]) -> str:
    # Git-vs-filesystem provenance does not change the persisted document.
    return _sha256_json({key: value for key, value in entry.items() if key != "source_object"})


def _file_member_ids(entries: Sequence[Dict[str, Any]], scope: str) -> List[str]:
    return [_file_record_id(entry) for entry in entries if entry["scope"] == scope]


def _file_members_exist(collection, ids: Sequence[str]) -> bool:
    for start in range(0, len(ids), INDEX_RECORD_READ_BATCH):
        batch = list(ids[start:start + INDEX_RECORD_READ_BATCH])
        if set(collection.get(ids=batch, include=[])["ids"]) != set(batch):
            return False
    return True


def _prune_unreferenced_record_block(collection, retained: set[str]) -> int:
    """Page ID reads while retaining the 16-ID delete boundary."""
    for offset in range(0, collection.count(), INDEX_RECORD_READ_BATCH):
        ids = collection.get(limit=INDEX_RECORD_READ_BATCH, offset=offset, include=[])["ids"]
        for start in range(0, len(ids), FILE_INDEX_V2_VECTOR_BATCH):
            unused = [
                record_id for record_id in ids[start:start + FILE_INDEX_V2_VECTOR_BATCH]
                if record_id not in retained
            ]
            if unused:
                collection.delete(ids=unused)
                return len(unused)
    return 0


def _prune_file_record_pool(v2_root: Path) -> int:
    """Prune at most one batch, with no live reader or writer and exact marks.

    Retain all completed manifests, including previous Views and generations
    awaiting Rust GC. The registry lock fences new pins; a live per-pin lock
    prevents collection even when that pin's diagnostic marker is unreadable.
    """
    pools_root = v2_root / "record-stores" / FILE_INDEX_V2_WRITER_PROTOCOL
    if not pools_root.is_dir():
        return 0
    leases_root = v2_root / "leases"
    try:
        with acquire_lock(leases_root, exclusive=True, blocking=False):
            for pin in leases_root.iterdir():
                if pin.is_dir():
                    with acquire_lock(pin, exclusive=True, blocking=False):
                        pass
            marks: Dict[str, Dict[str, set[str]]] = {}
            containers = [v2_root / "bases"]
            worktrees = v2_root / "worktrees"
            if worktrees.is_dir():
                containers.extend(path / "overlays" for path in worktrees.iterdir() if path.is_dir())
            for container in containers:
                if not container.is_dir():
                    continue
                for artifact in container.iterdir():
                    if not artifact.is_dir() or artifact.name.startswith("."):
                        continue
                    descriptor = _read_artifact_descriptor(artifact)
                    if descriptor is None or not _is_exact_file_index_v2_compatibility(descriptor.get("compatibility")):
                        return 0
                    base = container.name == "bases"
                    if (set(descriptor) != (_BASE_DESCRIPTOR_FIELDS if base else _OVERLAY_DESCRIPTOR_FIELDS)
                            or descriptor.get("schema_version") != 1
                            or descriptor.get("kind") != ("base" if base else "overlay")):
                        return 0
                    if not _uses_file_record_pool(descriptor):
                        continue
                    if any(descriptor[field]["store"] != "records"
                           for field in ("files_generation", "files_docs_generation")):
                        return 0
                    manifest = json.loads((artifact / "manifest.json").read_text(encoding="utf-8"))
                    entries = manifest["entries"]
                    if (_manifest_entries_digest_from_file(artifact / "manifest.json")
                            != descriptor["manifest_digest"]
                            or _validated_file_index_v2_manifest_scope_paths(entries) is None
                            or _file_index_v2_artifact_generation_id(descriptor, entries) != artifact.name):
                        return 0
                    pool_id = _file_artifact_store(artifact, descriptor).parent.name
                    pool_marks = marks.setdefault(pool_id, {"files": set(), "files-docs": set()})
                    for scope in pool_marks:
                        pool_marks[scope].update(_file_member_ids(entries, scope))
            for pool in pools_root.iterdir():
                if not pool.is_dir() or pool.is_symlink() or not _is_sha256(pool.name):
                    continue
                opened = []
                try:
                    for scope, collection_name in (
                        ("files", V2_FILES_CODE_COLLECTION), ("files-docs", V2_FILES_DOCS_COLLECTION)
                    ):
                        client, collection = _open_file_index_v2_collection(pool / "store", collection_name)
                        opened.append(client)
                        retained = marks.get(pool.name, {}).get(scope, set())
                        removed = _prune_unreferenced_record_block(collection, retained)
                        if removed:
                            return removed
                finally:
                    for client in opened:
                        _close_chroma_client(client)
    except Exception:
        # Cleanup cannot invalidate a completed refresh. Contention, malformed
        # membership or a failed store open withholds deletion until next time.
        return 0
    return 0


def _manifest_entries_digest_from_file(path: Path) -> Optional[str]:
    """Hash canonical manifest entries with constant auxiliary memory."""
    prefix = b'{"entries":'
    suffix = b',"schema_version":1}'
    digest = hashlib.sha256()
    try:
        with path.open("rb") as source:
            if source.read(len(prefix)) != prefix:
                return None
            tail = b""
            while True:
                chunk = source.read(64 * 1024)
                if not chunk:
                    break
                combined = tail + chunk
                if len(combined) <= len(suffix):
                    tail = combined
                    continue
                split_at = len(combined) - len(suffix)
                digest.update(combined[:split_at])
                tail = combined[split_at:]
    except OSError:
        return None
    return digest.hexdigest() if tail == suffix else None


def _artifact_pair_metadata_is_verified(
    artifact_dir: Path,
    records: Sequence[Dict[str, Any]],
    descriptor_identity: Dict[str, Any],
) -> bool:
    store = _file_artifact_store(artifact_dir, descriptor_identity)
    existing_descriptor = _read_artifact_descriptor(artifact_dir)
    dynamic_fields = {"manifest_digest", "created_at", "verified_at"}
    expected_fields = set(descriptor_identity) | dynamic_fields
    immutable_fields = tuple(
        field for field in descriptor_identity if field != "compatibility"
    )
    same_immutable_identity = (
        existing_descriptor is not None
        and set(existing_descriptor) == expected_fields
        and all(
            _json_typed_equal(
                existing_descriptor[field], descriptor_identity[field]
            )
            for field in immutable_fields
        )
        and file_index_compatibility(
            existing_descriptor.get("compatibility", {}),
            descriptor_identity.get("compatibility", {}),
        )
        and _is_file_index_timestamp(existing_descriptor.get("created_at"))
        and _is_file_index_timestamp(existing_descriptor.get("verified_at"))
    )
    if not same_immutable_identity or not (store / "chroma.sqlite3").is_file():
        return False
    manifest_digest = existing_descriptor.get("manifest_digest")
    if not isinstance(manifest_digest, str) or not re.fullmatch(
        r"[0-9a-f]{64}", manifest_digest
    ):
        return False
    if (
        _manifest_entries_digest_from_file(artifact_dir / "manifest.json")
        != manifest_digest
    ):
        return False
    pooled = _uses_file_record_pool(descriptor_identity)
    entries = []
    if pooled:
        try:
            entries = json.loads((artifact_dir / "manifest.json").read_text(encoding="utf-8"))["entries"]
        except (OSError, ValueError, KeyError):
            return False
        if _validated_file_index_v2_manifest_scope_paths(entries) is None:
            return False
    opened = []
    try:
        for bucket, collection_name in (
            ("code", V2_FILES_CODE_COLLECTION),
            ("docs", V2_FILES_DOCS_COLLECTION),
        ):
            client, collection = _open_file_index_v2_collection(
                store, collection_name
            )
            opened.append(client)
            expected_count = sum(
                record["bucket"] == bucket for record in records
            )
            if pooled:
                scope = "files" if bucket == "code" else "files-docs"
                ids = _file_member_ids(entries, scope)
                if len(ids) != expected_count or not _file_members_exist(collection, ids):
                    return False
            elif _safe_collection_count(collection) != expected_count:
                return False
        return True
    except Exception:
        return False
    finally:
        for client in opened:
            _close_chroma_client(client)


def _staged_artifact_vectors_are_verified(
    artifact_dir: Path,
    records: Sequence[Dict[str, Any]],
    identities: Sequence[Dict[str, str]],
    manifest_entries: Sequence[Dict[str, Any]],
    descriptor_identity: Dict[str, Any],
    cas_root: Path,
    *, inherited_members: Optional[set[str]] = None,
) -> bool:
    if not (
        len(records) == len(identities) == len(manifest_entries)
        and _artifact_pair_metadata_is_verified(
            artifact_dir, records, descriptor_identity
        )
    ):
        return False
    store = _file_artifact_store(artifact_dir, descriptor_identity)
    pooled = _uses_file_record_pool(descriptor_identity)
    embedding_contract = _embedding_contract(descriptor_identity["compatibility"])
    expected_dimension = _expected_file_index_vector_dimension(
        descriptor_identity["compatibility"]
    )
    opened: Dict[str, tuple[Any, Any]] = {}
    try:
        for start in range(0, len(records), FILE_INDEX_V2_VECTOR_BATCH):
            stop = start + FILE_INDEX_V2_VECTOR_BATCH
            indexes = range(start, min(stop, len(records)))
            for bucket in ("code", "docs"):
                selected = [
                    index for index in indexes if records[index]["bucket"] == bucket
                    and not (pooled and inherited_members and _file_record_id(manifest_entries[index]) in inherited_members)
                ]
                if not selected:
                    continue
                expected_vectors = []
                for index in selected:
                    vector = _read_cas_vector(
                        cas_root,
                        identities[index],
                        embedding_contract,
                        expected_dimension,
                        expected_manifest_checksum=manifest_entries[index]["vector_checksum"],
                    )
                    if vector is None:
                        return False
                    expected_vectors.append(vector)
                if bucket not in opened:
                    collection_name = V2_FILES_CODE_COLLECTION if bucket == "code" else V2_FILES_DOCS_COLLECTION
                    opened[bucket] = _open_file_index_v2_collection(store, collection_name)
                collection = opened[bucket][1]
                stored = collection.get(
                    ids=[_file_record_id(manifest_entries[index]) if pooled else records[index]["path"] for index in selected],
                    include=["documents", "metadatas", "embeddings"],
                )
                stored_ids = list(stored.get("ids") or [])
                documents = list(stored.get("documents") or [])
                metadatas = list(stored.get("metadatas") or [])
                raw_embeddings = stored.get("embeddings")
                embeddings = list(raw_embeddings) if raw_embeddings is not None else []
                if not (
                    len(stored_ids)
                    == len(documents)
                    == len(metadatas)
                    == len(embeddings)
                    == len(selected)
                ):
                    return False
                stored_by_id = {
                    record_id: (document, metadata, embedding)
                    for record_id, document, metadata, embedding in zip(
                        stored_ids, documents, metadatas, embeddings
                    )
                }
                if len(stored_by_id) != len(selected):
                    return False
                for index, expected_vector in zip(selected, expected_vectors):
                    record = records[index]
                    manifest_entry = manifest_entries[index]
                    record_id = _file_record_id(manifest_entry) if pooled else record["path"]
                    stored_record = stored_by_id.get(record_id)
                    if stored_record is None:
                        return False
                    document, metadata, embedding = stored_record
                    if (
                        hashlib.sha256(str(document).encode("utf-8")).hexdigest()
                        != manifest_entry.get("payload_digest")
                        or _sha256_json(metadata)
                        != manifest_entry.get("metadata_digest")
                        or len(expected_vector) != manifest_entry.get("dimension")
                        or not _chroma_vector_matches_cas(
                            embedding, expected_vector
                        )
                    ):
                        return False
    except Exception:
        return False
    finally:
        for client, _ in opened.values():
            _close_chroma_client(client)
    return True


def _materialize_file_artifact_pair(
    artifact_dir: Path,
    records: Sequence[Dict[str, Any]],
    identities: Sequence[Dict[str, str]],
    manifest_plans: Sequence[Dict[str, Any]],
    descriptor_identity: Dict[str, Any],
    descriptor: Dict[str, Any],
    cas_root: Path,
    qos: str = "interactive",
    heavy_target: Optional[str] = None,
    progress_offset: int = 0,
    progress_total: Optional[int] = None,
    on_checkpoint: Optional[Callable[[int], None]] = None,
    reuse_entries: Optional[Dict[str, Dict[str, Any]]] = None,
    invalid_paths: Optional[set[str]] = None,
) -> tuple[int, int, bool]:
    """Build one Base or Overlay artifact pair.

    Returns `(computed, cache_hits, yielded)`. A background build checkpoints
    after each document and hands the host-wide heavy
    lease back when a higher-priority claimant queues behind it (FR-418). The
    repo-scoped Embedding CAS is the checkpoint: every vector computed before
    the yield is already durable, so the follow-up run resolves it as a cache
    hit instead of re-embedding it. A yielded build publishes nothing — the
    caller must not materialize a View from a partial artifact.
    """
    artifact_dir.parent.mkdir(parents=True, exist_ok=True)
    lock_dir = artifact_dir.parent / ".locks" / artifact_dir.name
    pooled = _uses_file_record_pool(descriptor_identity)
    pool_lock = (
        acquire_lock(_file_artifact_store(artifact_dir, descriptor_identity).parent, exclusive=True)
        if pooled else contextlib.nullcontext()
    )
    with acquire_lock(lock_dir, exclusive=True), pool_lock:
        # This artifact's writer lock also proves any previous staging writer
        # has exited, including when the completed artifact is already reusable.
        staging_pattern = rf"\.{re.escape(artifact_dir.name)}\.staging-\d+-\d+"
        for candidate in artifact_dir.parent.iterdir():
            if (
                re.fullmatch(staging_pattern, candidate.name)
                and candidate.is_dir()
                and not candidate.is_symlink()
            ):
                shutil.rmtree(candidate, ignore_errors=True)
        # IDs alone cannot clear payload failures observed by this build.
        has_invalid_payloads = bool(invalid_paths) and not invalid_paths.isdisjoint(
            record["path"] for record in records
        )
        if not has_invalid_payloads and _artifact_pair_metadata_is_verified(
            artifact_dir, records, descriptor_identity
        ):
            if on_checkpoint is not None:
                on_checkpoint(len(records))
            return 0, len(records), False
        if not (len(records) == len(identities) == len(manifest_plans)):
            raise ValueError("file-index-v2 artifact plan length mismatch")
        staging = artifact_dir.with_name(
            f".{artifact_dir.name}.staging-{time.time_ns()}-{os.getpid()}"
        )
        shutil.rmtree(staging, ignore_errors=True)
        store = _file_artifact_store(staging, descriptor_identity)
        manifest_entries: List[Dict[str, Any]] = []
        computed = 0
        hits = 0
        opened: Dict[str, tuple[Any, Any]] = {}
        quarantine: Optional[Path] = None
        try:
            for bucket, collection_name in (
                ("code", V2_FILES_CODE_COLLECTION),
                ("docs", V2_FILES_DOCS_COLLECTION),
            ):
                opened[bucket] = _make_file_index_v2_collection(
                    store, collection_name
                )
            inherited: Dict[int, Dict[str, Any]] = {}
            if pooled and reuse_entries:
                dimension = _expected_file_index_vector_dimension(descriptor)
                for index, plan in enumerate(manifest_plans):
                    entry = reuse_entries.get(plan["path"])
                    if (entry is not None and entry["dimension"] == dimension
                            and all(entry.get(key) == value for key, value in plan.items())):
                        inherited[index] = {**plan, "vector_checksum": entry["vector_checksum"], "dimension": dimension}
                # This writer lock fences protocol writers; the migration pin
                # fences GC. Recheck IDs and actual payloads, without vectors.
                for bucket in ("code", "docs"):
                    indexes = [index for index in inherited if records[index]["bucket"] == bucket]
                    for start in range(0, len(indexes), INDEX_RECORD_READ_BATCH):
                        selected = indexes[start:start + INDEX_RECORD_READ_BATCH]
                        ids = [_file_record_id(inherited[index]) for index in selected]
                        got = opened[bucket][1].get(ids=ids, include=["documents", "metadatas"])
                        stored = dict(zip(got["ids"], zip(got.get("documents") or [], got.get("metadatas") or [])))
                        for index, record_id in zip(selected, ids):
                            previous = stored.get(record_id)
                            if previous is None or not _file_payload_matches_manifest(previous[0], previous[1], inherited[index]):
                                del inherited[index]
            # Issue #5431: a 16-document encode took 17.6 seconds on CPU,
            # longer than a search can wait. Check priority after each
            # non-interruptible encode; keep batching for foreground work.
            checkpoint_batch = 1 if qos == "background" else FILE_INDEX_V2_VECTOR_BATCH
            if heavy_target is not None:
                _write_heavy_progress(
                    heavy_target, progress_offset,
                    progress_total if progress_total is not None else len(records),
                    checkpoint_batch, 0, model_revision=FILE_INDEX_V2_MODEL_REVISION,
                )
            for start in range(0, len(records), checkpoint_batch):
                stop = min(start + checkpoint_batch, len(records))
                batch_records = records[start:stop]
                batch_started = time.monotonic()
                unresolved = [index for index in range(start, stop) if index not in inherited]
                try:
                    resolved, batch_computed, batch_hits = _resolve_record_vector_batch(
                        [records[index] for index in unresolved], [identities[index] for index in unresolved], descriptor, cas_root
                    ) if unresolved else ([], 0, 0)
                except _ModelLoadPostponed:
                    for client, _ in opened.values():
                        _close_chroma_client(client)
                    opened.clear()
                    return computed, hits, True
                vectors = {index: vector for index, vector in zip(unresolved, resolved)}
                batch_hits += len(batch_records) - len(unresolved)
                computed += batch_computed
                hits += batch_hits
                checkpoint_needed = batch_computed > 0 or stop == len(records)
                if on_checkpoint is not None and checkpoint_needed:
                    on_checkpoint(stop)
                if heavy_target is not None and checkpoint_needed:
                    _write_heavy_progress(
                        heavy_target,
                        progress_offset + stop,
                        progress_total if progress_total is not None else len(records),
                        len(batch_records),
                        int((time.monotonic() - batch_started) * 1000),
                        model_revision=FILE_INDEX_V2_MODEL_REVISION,
                    )
                manifest_entries.extend(
                    inherited[index] if index in inherited else _manifest_entry_with_vector(manifest_plans[index], vectors[index])
                    for index in range(start, stop)
                )
                for bucket in ("code", "docs"):
                    selected = [
                        (records[index], vectors[index], manifest_entries[index])
                        for index in unresolved if records[index]["bucket"] == bucket
                    ]
                    if not selected:
                        continue
                    if pooled:
                        stored = opened[bucket][1].get(
                            ids=[_file_record_id(entry) for _, _, entry in selected],
                            include=["documents", "metadatas", "embeddings"],
                        )
                        raw_vectors = stored.get("embeddings")
                        stored_records = dict(zip(
                            stored["ids"], zip(
                                stored.get("documents") or [],
                                stored.get("metadatas") or [],
                                list(raw_vectors) if raw_vectors is not None else [],
                            )
                        ))
                        missing = []
                        for record, vector, entry in selected:
                            previous = stored_records.get(_file_record_id(entry))
                            if (previous is None or previous[0] != record["document"]
                                    or previous[1] != record["metadata"]
                                    or not _chroma_vector_matches_cas(previous[2], vector)):
                                missing.append((record, vector, entry))
                        selected = missing
                    if not selected:
                        continue
                    opened[bucket][1].upsert(
                        ids=[_file_record_id(entry) if pooled else record["path"] for record, _, entry in selected],
                        embeddings=[list(vector) for _, vector, _ in selected],
                        documents=[record["document"] for record, _, _ in selected],
                        metadatas=[record["metadata"] for record, _, _ in selected],
                    )
                # FR-418: hand the heavy lease back at the checkpoint boundary
                # when an interactive search is queued behind this build. Only
                # a batch that actually loaded the model can yield — a batch
                # served entirely from the CAS did no heavy work, and yielding
                # on it would let a resumed build spin without progressing.
                # The final Base batch also has work remaining when an Overlay
                # follows; the quantum spans the whole build, not one artifact.
                if (
                    (
                        stop < len(records)
                        or (
                            progress_total is not None
                            and progress_offset + stop < progress_total
                        )
                    )
                    and batch_computed > 0
                    and qos == "background"
                    and _pending_higher_priority("background")
                ):
                    for client, _ in opened.values():
                        _close_chroma_client(client)
                    opened.clear()
                    return computed, hits, True
            for bucket in ("code", "docs"):
                expected_count = sum(
                    record["bucket"] == bucket for record in records
                )
                scope = "files" if bucket == "code" else "files-docs"
                valid = (
                    _file_members_exist(opened[bucket][1], _file_member_ids(manifest_entries, scope))
                    if pooled else _safe_collection_count(opened[bucket][1]) == expected_count
                )
                if not valid:
                    raise RuntimeError(
                        f"file-index-v2 {bucket} collection count mismatch"
                    )
            for client, _ in opened.values():
                _close_chroma_client(client)
            opened.clear()
            manifest_digest = _sha256_json(manifest_entries)
            timestamp = _file_index_timestamp()
            descriptor_payload = {
                **descriptor_identity,
                "manifest_digest": manifest_digest,
                "created_at": timestamp,
                "verified_at": timestamp,
            }
            _write_json_atomic(
                staging / "manifest.json",
                {"schema_version": 1, "entries": list(manifest_entries)},
            )
            _write_json_atomic(staging / "descriptor.json", descriptor_payload)
            if not _staged_artifact_vectors_are_verified(
                staging,
                records,
                identities,
                manifest_entries,
                descriptor_identity,
                cas_root,
                **({"inherited_members": {_file_record_id(entry) for entry in inherited.values()}} if inherited else {}),
            ):
                raise RuntimeError("file-index-v2 staging artifact verification failed")
            if pooled:
                _fsync_file_index_v2_directory(store)
                for parent in list(store.parents)[:4]:
                    _fsync_directory(parent)
            # Keep the published metadata in place across yields and staging failures.
            if artifact_dir.exists():
                quarantine = artifact_dir.with_name(
                    f".{artifact_dir.name}.quarantine-{time.time_ns()}-{os.getpid()}"
                )
                os.replace(artifact_dir, quarantine)
            _durably_replace_file_index_v2_directory(staging, artifact_dir)
            return computed, hits, False
        finally:
            for client, _ in opened.values():
                _close_chroma_client(client)
            # Windows cannot delete SQLite files while Chroma owns their handles.
            # A process kill or delayed native close is retried under the next lock.
            shutil.rmtree(staging, ignore_errors=True)
            if quarantine is not None and not artifact_dir.exists():
                os.replace(quarantine, artifact_dir)
                _fsync_directory(artifact_dir.parent)


_BASE_DESCRIPTOR_FIELDS = {
    "schema_version",
    "kind",
    "base_generation_id",
    "repo_hash",
    "root_tree_oid",
    "canonical_ref",
    "compatibility",
    "files_generation",
    "files_docs_generation",
    "manifest_digest",
    "document_counts",
    "build_state",
    "created_at",
    "verified_at",
}
_OVERLAY_DESCRIPTOR_FIELDS = {
    "schema_version",
    "kind",
    "overlay_generation_id",
    "repo_hash",
    "worktree_hash",
    "base_generation_id",
    "source_snapshot_id",
    "compatibility",
    "files_generation",
    "files_docs_generation",
    "files_shadow",
    "files_docs_shadow",
    "tombstones",
    "manifest_digest",
    "build_state",
    "created_at",
    "verified_at",
}
_VIEW_DESCRIPTOR_FIELDS = {
    "schema_version",
    "view_id",
    "repo_hash",
    "worktree_hash",
    "base_generation_id",
    "overlay_generation_id",
    "compatibility",
    "visible_counts",
    "source_snapshot_id",
    "descriptor_checksum",
    "verified_at",
}
_HEAD_FIELDS = {
    "schema_version",
    "active_view_id",
    "previous_view_id",
    "sequence",
    "checksum",
}
_RECOVERY_MARKER_FIELDS = {
    "schema_version",
    "view_id",
    "head_sequence",
    "reason",
    "fallback_source",
    "checksum",
}
_MANIFEST_ENTRY_FIELDS = {
    "path",
    "source_object",
    "source_digest",
    "payload_digest",
    "metadata_digest",
    "scope",
    "cas_key",
    "input_digest",
    "vector_checksum",
    "dimension",
}


def _is_safe_file_index_v2_id(value: Any) -> bool:
    try:
        return _safe_artifact_id(value) == value
    except ValueError:
        return False


def _is_sha256(value: Any) -> bool:
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value) is not None


def _is_exact_file_index_v2_compatibility(value: Any) -> bool:
    if not isinstance(value, dict) or set(value) != set(FILE_INDEX_V2_REQUIRED_FIELDS):
        return False
    document_contract = value.get("document_contract")
    if not isinstance(document_contract, dict) or set(document_contract) != {
        "payload_builder_version",
        "decode",
        "content_limit",
    }:
        return False
    try:
        _validated_file_index_descriptor(value)
    except ValueError:
        return False
    return value.get("index_schema_version") == INDEX_SCHEMA_VERSION


def _is_generation_reference(value: Any, collection: str) -> bool:
    return value in (
        {"store": "store", "collection": collection},
        {"store": "records", "collection": collection},
    )


def _is_sorted_unique_string_list(value: Any) -> bool:
    return (
        isinstance(value, list)
        and all(_is_safe_file_index_v2_logical_path(item) for item in value)
        and value == sorted(set(value))
    )


def _is_safe_file_index_v2_logical_path(value: Any) -> bool:
    if not isinstance(value, str) or not value or value.startswith("/") or "\\" in value:
        return False
    parts = value.split("/")
    return (
        all(part not in {"", ".", ".."} for part in parts)
        and _FILE_INDEX_V2_CONTROL_CHAR_RE.search(value) is None
        and normalize_rel_path(Path(value)) == value
    )


def _validated_file_index_v2_manifest_scope_paths(
    entries: Any,
) -> Optional[Dict[str, set[str]]]:
    if not isinstance(entries, list):
        return None
    scope_paths: Dict[str, set[str]] = {"files": set(), "files-docs": set()}
    all_paths: set[str] = set()
    for entry in entries:
        if (
            not isinstance(entry, dict)
            or set(entry) != _MANIFEST_ENTRY_FIELDS
            or not _is_safe_file_index_v2_logical_path(entry.get("path"))
            or not isinstance(entry.get("source_object"), str)
            or not entry["source_object"]
            or entry.get("scope") not in scope_paths
            or any(
                not _is_sha256(entry.get(field))
                for field in (
                    "source_digest",
                    "payload_digest",
                    "metadata_digest",
                    "cas_key",
                    "input_digest",
                    "vector_checksum",
                )
            )
            or not isinstance(entry.get("dimension"), int)
            or isinstance(entry.get("dimension"), bool)
            or entry["dimension"] <= 0
            or entry["path"] in all_paths
        ):
            return None
        all_paths.add(entry["path"])
        scope_paths[entry["scope"]].add(entry["path"])
    return scope_paths


def _file_index_v2_artifact_generation_id(
    descriptor: Dict[str, Any], entries: Sequence[Dict[str, Any]]
) -> str:
    records = [[entry["path"], entry["cas_key"]] for entry in entries]
    identity = {
        "compatibility": _semantic_file_index_contract(descriptor["compatibility"]),
        "records": records,
    }
    if descriptor["kind"] == "base":
        identity["root_tree_oid"] = descriptor["root_tree_oid"]
    else:
        identity["source_snapshot_id"] = descriptor["source_snapshot_id"]
        identity["base_generation_id"] = descriptor["base_generation_id"]
    return _sha256_json(identity)


def _file_index_v2_manifest_record_identity(
    entry: Dict[str, Any],
) -> tuple[str, str, str, str, str]:
    return (
        entry["path"],
        entry["source_digest"],
        "code" if entry["scope"] == "files" else "docs",
        entry["payload_digest"],
        entry["metadata_digest"],
    )


def _load_file_index_v2_artifact_metadata(
    artifact_dir: Path, kind: str
) -> Optional[tuple[Dict[str, Any], List[Dict[str, Any]], Dict[str, set[str]]]]:
    descriptor = _read_artifact_descriptor(artifact_dir)
    expected_fields = (
        _BASE_DESCRIPTOR_FIELDS if kind == "base" else _OVERLAY_DESCRIPTOR_FIELDS
    )
    id_field = "base_generation_id" if kind == "base" else "overlay_generation_id"
    if (
        descriptor is None
        or set(descriptor) != expected_fields
        or descriptor.get("schema_version") != 1
        or descriptor.get("kind") != kind
        or descriptor.get("build_state") != "verified"
        or descriptor.get(id_field) != artifact_dir.name
        or not _is_safe_file_index_v2_id(descriptor.get(id_field))
        or not _is_safe_file_index_v2_id(descriptor.get("repo_hash"))
        or not _is_exact_file_index_v2_compatibility(
            descriptor.get("compatibility")
        )
        or not _is_generation_reference(
            descriptor.get("files_generation"), V2_FILES_CODE_COLLECTION
        )
        or not _is_generation_reference(
            descriptor.get("files_docs_generation"), V2_FILES_DOCS_COLLECTION
        )
        or not _is_sha256(descriptor.get("manifest_digest"))
        or not _is_file_index_timestamp(descriptor.get("created_at"))
        or not _is_file_index_timestamp(descriptor.get("verified_at"))
    ):
        return None
    if kind == "base":
        root_tree_oid = descriptor.get("root_tree_oid")
        canonical_ref = descriptor.get("canonical_ref")
        counts = descriptor.get("document_counts")
        if (
            (root_tree_oid is not None and not _is_safe_file_index_v2_id(root_tree_oid))
            or (canonical_ref is not None and not isinstance(canonical_ref, str))
            or canonical_ref == ""
            or not isinstance(counts, dict)
            or set(counts) != {"files", "files-docs", "total"}
            or any(
                not isinstance(counts.get(scope), int)
                or isinstance(counts.get(scope), bool)
                or counts[scope] < 0
                for scope in ("files", "files-docs", "total")
            )
            or counts["total"] != counts["files"] + counts["files-docs"]
        ):
            return None
    else:
        if (
            not _is_safe_file_index_v2_id(descriptor.get("worktree_hash"))
            or not _is_safe_file_index_v2_id(descriptor.get("base_generation_id"))
            or not _is_safe_file_index_v2_id(descriptor.get("source_snapshot_id"))
            or not all(
                _is_sorted_unique_string_list(descriptor.get(field))
                for field in ("files_shadow", "files_docs_shadow", "tombstones")
            )
        ):
            return None

    expected_store = "records" if _uses_file_record_pool(descriptor) else "store"
    if any(descriptor[field]["store"] != expected_store for field in ("files_generation", "files_docs_generation")):
        return None

    manifest_path = artifact_dir / "manifest.json"
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if (
        not isinstance(manifest, dict)
        or set(manifest) != {"schema_version", "entries"}
        or manifest.get("schema_version") != 1
        or not isinstance(manifest.get("entries"), list)
        or _manifest_entries_digest_from_file(manifest_path)
        != descriptor["manifest_digest"]
    ):
        return None
    entries = manifest["entries"]
    scope_paths = _validated_file_index_v2_manifest_scope_paths(entries)
    if scope_paths is None:
        return None
    if [entry["path"] for entry in entries] != sorted(
        entry["path"] for entry in entries
    ):
        return None
    if _file_index_v2_artifact_generation_id(descriptor, entries) != descriptor[id_field]:
        return None

    manifest_counts = {scope: len(paths) for scope, paths in scope_paths.items()}
    if kind == "base" and any(
        descriptor["document_counts"][scope] != manifest_counts[scope]
        for scope in ("files", "files-docs")
    ):
        return None
    return descriptor, entries, scope_paths


def _load_verified_file_index_v2_artifact(
    artifact_dir: Path, kind: str
) -> Optional[tuple[Dict[str, Any], List[Dict[str, Any]], Dict[str, set[str]]]]:
    loaded = _load_file_index_v2_artifact_metadata(artifact_dir, kind)
    if loaded is None:
        return None
    descriptor, entries, scope_paths = loaded
    manifest_counts = {scope: len(paths) for scope, paths in scope_paths.items()}
    opened = []
    try:
        for scope, collection_name in (
            ("files", V2_FILES_CODE_COLLECTION),
            ("files-docs", V2_FILES_DOCS_COLLECTION),
        ):
            client, collection = _open_file_index_v2_collection(
                _file_artifact_store(artifact_dir, descriptor), collection_name
            )
            opened.append(client)
            valid = (
                _file_members_exist(collection, _file_member_ids(entries, scope))
                if _uses_file_record_pool(descriptor)
                else _safe_collection_count(collection) == manifest_counts[scope]
            )
            if not valid:
                return None
        return descriptor, entries, scope_paths
    except Exception:
        return None
    finally:
        for client in opened:
            _close_chroma_client(client)


def _file_index_v2_view_identity(
    repo_hash: str,
    worktree_hash: str,
    base_generation_id: str,
    overlay_generation_id: str,
    compatibility: Dict[str, Any],
    visible_counts: Dict[str, int],
    source_snapshot_id: str,
) -> Dict[str, Any]:
    return {
        "schema_version": 1,
        "repo_hash": repo_hash,
        "worktree_hash": worktree_hash,
        "base_generation_id": base_generation_id,
        "overlay_generation_id": overlay_generation_id,
        "compatibility": _semantic_file_index_contract(compatibility),
        "visible_counts": visible_counts,
        "source_snapshot_id": source_snapshot_id,
    }


def _verify_file_index_v2_view(view_dir: Path, *, metadata_only: bool = False) -> bool:
    """Verify the complete Base/Overlay/View closure before publication."""
    view_dir = Path(view_dir)
    descriptor = _read_artifact_descriptor(view_dir)
    if (
        descriptor is None
        or set(descriptor) != _VIEW_DESCRIPTOR_FIELDS
        or descriptor.get("schema_version") != 1
        or descriptor.get("view_id") != view_dir.name
        or not all(
            _is_safe_file_index_v2_id(descriptor.get(field))
            for field in (
                "view_id",
                "repo_hash",
                "worktree_hash",
                "base_generation_id",
                "overlay_generation_id",
                "source_snapshot_id",
            )
        )
        or not _is_exact_file_index_v2_compatibility(
            descriptor.get("compatibility")
        )
        or not _is_file_index_timestamp(descriptor.get("verified_at"))
        or not _is_sha256(descriptor.get("descriptor_checksum"))
    ):
        return False
    visible_counts = descriptor.get("visible_counts")
    if (
        not isinstance(visible_counts, dict)
        or set(visible_counts) != {"files", "files-docs"}
        or any(
            not isinstance(visible_counts.get(scope), int)
            or isinstance(visible_counts.get(scope), bool)
            or visible_counts[scope] < 0
            for scope in ("files", "files-docs")
        )
    ):
        return False
    checksum_payload = {
        key: value for key, value in descriptor.items() if key != "descriptor_checksum"
    }
    if _sha256_json(checksum_payload) != descriptor["descriptor_checksum"]:
        return False
    expected_view_id = _sha256_json(
        _file_index_v2_view_identity(
            descriptor["repo_hash"],
            descriptor["worktree_hash"],
            descriptor["base_generation_id"],
            descriptor["overlay_generation_id"],
            descriptor["compatibility"],
            visible_counts,
            descriptor["source_snapshot_id"],
        )
    )
    if descriptor["view_id"] != expected_view_id:
        return False

    worktree_root = view_dir.parent.parent
    v2_root = worktree_root.parent.parent
    if (
        view_dir.parent.name != "views"
        or worktree_root.parent.name != "worktrees"
        or v2_root.name != "file-index-v2"
        or descriptor["worktree_hash"] != worktree_root.name
        or descriptor["repo_hash"] != v2_root.parent.name
    ):
        return False
    base_dir = v2_root / "bases" / descriptor["base_generation_id"]
    overlay_dir = worktree_root / "overlays" / descriptor["overlay_generation_id"]
    loader = _load_file_index_v2_artifact_metadata if metadata_only else _load_verified_file_index_v2_artifact
    base_verified = loader(base_dir, "base")
    overlay_verified = loader(overlay_dir, "overlay")
    if base_verified is None or overlay_verified is None:
        return False
    base_descriptor, base_entries, base_paths = base_verified
    overlay_descriptor, overlay_entries, overlay_paths = overlay_verified
    if (
        base_descriptor["repo_hash"] != descriptor["repo_hash"]
        or overlay_descriptor["repo_hash"] != descriptor["repo_hash"]
        or overlay_descriptor["worktree_hash"] != descriptor["worktree_hash"]
        or overlay_descriptor["base_generation_id"]
        != descriptor["base_generation_id"]
        or overlay_descriptor["source_snapshot_id"]
        != descriptor["source_snapshot_id"]
        or not file_index_compatibility(
            base_descriptor["compatibility"], descriptor["compatibility"]
        )
        or not file_index_compatibility(
            overlay_descriptor["compatibility"], descriptor["compatibility"]
        )
    ):
        return False

    files_shadow = set(overlay_descriptor["files_shadow"])
    files_docs_shadow = set(overlay_descriptor["files_docs_shadow"])
    tombstones = set(overlay_descriptor["tombstones"])
    base_all = base_paths["files"] | base_paths["files-docs"]
    overlay_all = overlay_paths["files"] | overlay_paths["files-docs"]
    changed_or_removed = overlay_all | tombstones
    expected_files_shadow = overlay_paths["files"] | (
        base_paths["files"] & changed_or_removed
    )
    expected_files_docs_shadow = overlay_paths["files-docs"] | (
        base_paths["files-docs"] & changed_or_removed
    )
    if (
        tombstones & overlay_all
        or not tombstones.issubset(base_all)
        or files_shadow != expected_files_shadow
        or files_docs_shadow != expected_files_docs_shadow
    ):
        return False
    expected_counts = {
        "files": len(base_paths["files"] - files_shadow)
        + len(overlay_paths["files"]),
        "files-docs": len(base_paths["files-docs"] - files_docs_shadow)
        + len(overlay_paths["files-docs"]),
    }
    if visible_counts != expected_counts:
        return False
    visible_entries: Dict[str, Dict[str, Any]] = {}
    for entry in base_entries:
        shadow = files_shadow if entry["scope"] == "files" else files_docs_shadow
        if entry["path"] not in shadow:
            visible_entries[entry["path"]] = entry
    for entry in overlay_entries:
        if entry["path"] in visible_entries:
            return False
        visible_entries[entry["path"]] = entry
    expected_source_snapshot_id = _sha256_json(
        [
            _file_index_v2_manifest_record_identity(visible_entries[path])
            for path in sorted(visible_entries)
        ]
    )
    return expected_source_snapshot_id == descriptor["source_snapshot_id"]


def _materialize_file_index_v2_view(
    v2_root: Path,
    repo_hash: str,
    worktree_hash: str,
    base_generation_id: str,
    overlay_generation_id: str,
    compatibility: Dict[str, Any],
    visible_counts: Dict[str, int],
    source_snapshot_id: str,
) -> tuple[Path, str]:
    identity = _file_index_v2_view_identity(
        repo_hash,
        worktree_hash,
        base_generation_id,
        overlay_generation_id,
        compatibility,
        visible_counts,
        source_snapshot_id,
    )
    view_id = _sha256_json(identity)
    worktree_root = v2_root / "worktrees" / _safe_artifact_id(worktree_hash)
    view_dir = worktree_root / "views" / _safe_artifact_id(view_id)
    lock_dir = worktree_root / ".locks" / f"view-{view_id}"
    with acquire_lock(lock_dir, exclusive=True):
        if view_dir.exists():
            if not _verify_file_index_v2_view(view_dir):
                raise RuntimeError("file-index-v2 existing View failed closure verification")
            return view_dir, view_id
        staging = view_dir.with_name(
            f".{view_id}.staging-{time.time_ns()}-{os.getpid()}"
        )
        shutil.rmtree(staging, ignore_errors=True)
        try:
            timestamp = _file_index_timestamp()
            descriptor = {
                "schema_version": 1,
                "view_id": view_id,
                "repo_hash": repo_hash,
                "worktree_hash": worktree_hash,
                "base_generation_id": base_generation_id,
                "overlay_generation_id": overlay_generation_id,
                "compatibility": compatibility,
                "visible_counts": visible_counts,
                "source_snapshot_id": source_snapshot_id,
                "verified_at": timestamp,
            }
            descriptor["descriptor_checksum"] = _sha256_json(descriptor)
            _write_json_atomic(staging / "descriptor.json", descriptor)
            view_dir.parent.mkdir(parents=True, exist_ok=True)
            _durably_replace_file_index_v2_directory(staging, view_dir)
        except Exception:
            shutil.rmtree(staging, ignore_errors=True)
            raise
        if not _verify_file_index_v2_view(view_dir):
            raise RuntimeError("file-index-v2 View closure verification failed")
    return view_dir, view_id


def _file_index_v2_head_is_valid(payload: Any) -> bool:
    if (
        not isinstance(payload, dict)
        or set(payload) != _HEAD_FIELDS
        or payload.get("schema_version") != 1
        or not _is_safe_file_index_v2_id(payload.get("active_view_id"))
        or (
            payload.get("previous_view_id") is not None
            and (
                not _is_safe_file_index_v2_id(payload.get("previous_view_id"))
                or payload["previous_view_id"] == payload.get("active_view_id")
            )
        )
        or not isinstance(payload.get("sequence"), int)
        or isinstance(payload.get("sequence"), bool)
        or payload["sequence"] <= 0
        or payload["sequence"] > (2**64 - 1)
        or not _is_sha256(payload.get("checksum"))
    ):
        return False
    canonical = {key: payload[key] for key in _HEAD_FIELDS if key != "checksum"}
    return payload["checksum"] == _sha256_json(canonical)


def _read_file_index_v2_head_token(
    path: Path,
) -> tuple[Optional[bytes], Optional[Dict[str, Any]]]:
    try:
        token = path.read_bytes()
    except OSError:
        return None, None
    try:
        payload = json.loads(token.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        return token, None
    return token, payload if _file_index_v2_head_is_valid(payload) else None


def _read_file_index_v2_head(path: Path) -> Optional[Dict[str, Any]]:
    return _read_file_index_v2_head_token(path)[1]


def _file_index_v2_head_bytes_are_damaged(token: Optional[bytes]) -> bool:
    """Whether an invalid head was read in full and no newer gwt wrote it."""
    if token is None:
        return False
    try:
        payload = json.loads(token.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        return True
    version = payload.get("schema_version") if isinstance(payload, dict) else None
    return not (isinstance(version, int) and not isinstance(version, bool) and version > 1)


def _write_durable_json_atomic(path: Path, payload: Dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(f".{path.name}.{os.getpid()}.{time.time_ns()}.tmp")
    try:
        with temporary.open("xb") as output:
            output.write(_stable_json_bytes(payload))
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, path)
        _fsync_directory(path.parent)
    finally:
        with contextlib.suppress(OSError):
            temporary.unlink()


def _write_file_index_v2_head_atomic(path: Path, payload: Dict[str, Any]) -> None:
    """Durably replace a flat head without unlinking the old Windows file."""
    if not _file_index_v2_head_is_valid(payload):
        raise ValueError("invalid file-index-v2 head payload")
    _write_durable_json_atomic(path, payload)


def _file_index_v2_recovery_marker_is_valid(payload: Any) -> bool:
    if (
        not isinstance(payload, dict)
        or set(payload) != _RECOVERY_MARKER_FIELDS
        or payload.get("schema_version") != 1
        or not _is_safe_file_index_v2_id(payload.get("view_id"))
        or not isinstance(payload.get("head_sequence"), int)
        or isinstance(payload.get("head_sequence"), bool)
        or payload["head_sequence"] <= 0
        or payload["head_sequence"] > (2**64 - 1)
        or not isinstance(payload.get("reason"), str)
        or not payload["reason"]
        or payload.get("fallback_source") != "previous"
        or not _is_sha256(payload.get("checksum"))
    ):
        return False
    canonical = {
        key: payload[key]
        for key in _RECOVERY_MARKER_FIELDS
        if key != "checksum"
    }
    return payload["checksum"] == _sha256_json(canonical)


def _read_file_index_v2_recovery_marker(path: Path) -> Optional[Dict[str, Any]]:
    try:
        payload = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return payload if _file_index_v2_recovery_marker_is_valid(payload) else None


def _write_file_index_v2_recovery_marker_atomic(
    path: Path, payload: Dict[str, Any]
) -> None:
    if not _file_index_v2_recovery_marker_is_valid(payload):
        raise ValueError("invalid file-index-v2 recovery marker payload")
    _write_durable_json_atomic(path, payload)


def _clear_file_index_v2_recovery_marker(path: Path) -> None:
    try:
        path.unlink()
    except FileNotFoundError:
        return
    _fsync_directory(path.parent)


def _visible_file_index_v2_snapshot_id(
    root: Path,
    git_snapshot: Optional[Dict[str, Optional[str]]],
    inherited_records: Dict[str, Dict[str, Any]],
) -> str:
    records = _capture_visible_file_records(root, git_snapshot, inherited_records)
    by_path = {record["path"]: record for record in records}
    return _sha256_json(
        [_file_index_record_identity(by_path[path]) for path in sorted(by_path)]
    )


def _publish_file_index_v2_view(
    root: Path,
    v2_root: Path,
    worktree_hash: str,
    view_dir: Path,
    view_id: str,
    desired_root_tree_oid: Optional[str],
    desired_source_snapshot_id: str,
    inherited_records: Dict[str, Dict[str, Any]],
) -> Dict[str, Any]:
    worktree_root = v2_root / "worktrees" / _safe_artifact_id(worktree_hash)
    head_path = worktree_root / "head.json"
    previous_head_path = worktree_root / "head.previous.json"
    recovery_marker_path = worktree_root / "head.recovery.json"
    head_lock = worktree_root / ".head-lock"
    if not _verify_file_index_v2_view(view_dir):
        return {
            "ok": False,
            "error_code": "BUILD_VERIFY_FAILED",
            "error": "file-index-v2 View closure verification failed before publish",
            "retryable": True,
        }
    with acquire_lock(head_lock, exclusive=True):
        try:
            current_canonical = _canonical_git_tree(root)
            current_root_tree_oid = (
                current_canonical.get("root_tree_oid") if current_canonical else None
            )
            current_source_snapshot_id = _visible_file_index_v2_snapshot_id(
                root, current_canonical, inherited_records
            )
        except _FileIndexSourceSnapshotChanged:
            return {"ok": True, "published": False, "superseded": True}
        except (OSError, RuntimeError) as error:
            return {
                "ok": False,
                "error_code": "BUILD_VERIFY_FAILED",
                "error": f"file-index-v2 desired snapshot capture failed: {error}",
                "retryable": True,
            }
        if (
            current_root_tree_oid != desired_root_tree_oid
            or current_source_snapshot_id != desired_source_snapshot_id
        ):
            return {"ok": True, "published": False, "superseded": True}
        if not _verify_file_index_v2_view(view_dir):
            return {
                "ok": False,
                "error_code": "BUILD_VERIFY_FAILED",
                "error": "file-index-v2 View closure changed before head publish",
                "retryable": True,
            }
        current_token, current = _read_file_index_v2_head_token(head_path)
        lost_head = None
        if head_path.exists() and current is None:
            if not _file_index_v2_head_bytes_are_damaged(current_token):
                return {
                    "ok": False,
                    "error_code": "PUBLISH_FAILED",
                    "error": "existing file-index-v2 head is invalid",
                    "retryable": True,
                }
            # Nothing can serve damaged bytes and no other step replaces them,
            # so this verified View does. The journal is the head before the
            # lost one: keep it reachable and count past the lost sequence.
            lost_head = _read_file_index_v2_head(previous_head_path)
            if lost_head is not None and lost_head["sequence"] >= 2**64 - 2:
                lost_head = None
        if current is not None and current["active_view_id"] == view_id:
            try:
                _clear_file_index_v2_recovery_marker(recovery_marker_path)
            except OSError as error:
                return {
                    "ok": False,
                    "error_code": "PUBLISH_FAILED",
                    "error": f"failed to clear file-index-v2 recovery marker: {error}",
                    "retryable": True,
                }
            return {
                "ok": True,
                "published": False,
                "superseded": False,
                "already_active": True,
            }
        if current is not None and current["sequence"] == 2**64 - 1:
            return {
                "ok": False,
                "error_code": "PUBLISH_FAILED",
                "error": "file-index-v2 View head sequence is exhausted",
                "retryable": False,
            }
        canonical = {
            "schema_version": 1,
            "active_view_id": view_id,
            "previous_view_id": (
                current["active_view_id"] if current is not None
                else lost_head["active_view_id"]
                if lost_head is not None and lost_head["active_view_id"] != view_id
                else None
            ),
            "sequence": (
                current["sequence"] + 1 if current is not None
                else lost_head["sequence"] + 2 if lost_head is not None
                else 1
            ),
        }
        head = {**canonical, "checksum": _sha256_json(canonical)}
        try:
            if current is not None:
                # Keep the exact last published head as the only recovery
                # journal. Readers must never infer a predecessor by scanning
                # immutable View directories: verified but unpublished Views
                # may exist after a superseded or interrupted build.
                _write_file_index_v2_head_atomic(previous_head_path, current)
            _write_file_index_v2_head_atomic(head_path, head)
            _clear_file_index_v2_recovery_marker(recovery_marker_path)
        except OSError as error:
            return {
                "ok": False,
                "error_code": "PUBLISH_FAILED",
                "error": f"failed to publish file-index-v2 View head: {error}",
                "retryable": True,
            }
    return {"ok": True, "published": True, "superseded": False}


# ---------------------------------------------------------------------
# v2 actions: index-files
# ---------------------------------------------------------------------


EMBED_CHECKPOINT_BATCH = 16
STAGING_DIR_SUFFIX = ".staging"
CONTINUATION_FILENAME = "continuation.json"
GENERATIONS_DIR_SUFFIX = ".gen"
ACTIVE_POINTER_FILENAME = "active.json"


def _staging_dir_for(db_path: Path) -> Path:
    return db_path.parent / (db_path.name + STAGING_DIR_SUFFIX)


# ---------------------------------------------------------------------
# Phase 70 FR-390: versioned generation store with an atomic active pointer
# ---------------------------------------------------------------------


def generations_root(db_path: Path) -> Path:
    """Sibling directory holding immutable generations + the active pointer."""
    return db_path.parent / (db_path.name + GENERATIONS_DIR_SUFFIX)


def active_pointer_path(db_path: Path) -> Path:
    return generations_root(db_path) / ACTIVE_POINTER_FILENAME


def _unknown_issue_pointer_contract(db_path: Path) -> bool:
    try:
        payload = json.loads(active_pointer_path(db_path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    return isinstance(payload, dict) and (
        (type(payload.get("schema_version")) is int and payload["schema_version"] not in (1, 2))
        or ("writer_protocol" in payload and (
            payload.get("schema_version") != 2 or payload["writer_protocol"] != ISSUE_RECORD_PROTOCOL))
    )


def _read_active_pointer(db_path: Path) -> Optional[Dict[str, Any]]:
    pointer_path = active_pointer_path(db_path)
    try:
        payload = json.loads(pointer_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if (not isinstance(payload, dict)
            or not isinstance(payload.get("generation"), str)
            or re.fullmatch(r"gen-[A-Za-z0-9_-]+", payload["generation"]) is None
            or type(payload.get("schema_version")) is not int
            or payload["schema_version"] not in (1, 2)
            or (payload["schema_version"] == 1 and "writer_protocol" in payload)
            or (payload["schema_version"] == 2
                and payload.get("writer_protocol") != ISSUE_RECORD_PROTOCOL)):
        return None
    return payload


def _active_pointer_corrupt(db_path: Path) -> bool:
    """True when an active pointer file exists but cannot be trusted."""
    pointer_path = active_pointer_path(db_path)
    if not pointer_path.is_file():
        return False
    pointer = _read_active_pointer(db_path)
    if pointer is None:
        return True
    return not (generations_root(db_path) / pointer["generation"]).is_dir()


def resolve_active_store(db_path: Path) -> Path:
    """Directory readers must open: the active generation when the pointer is
    valid, else the legacy scope directory (AS-17 lazy migration)."""
    pointer = _read_active_pointer(db_path)
    if pointer is not None:
        generation_dir = generations_root(db_path) / pointer["generation"]
        if generation_dir.is_dir():
            return generation_dir
    return db_path


def _issue_delta_state(db_path: Path) -> Optional[Dict[str, Any]]:
    """The active Issue delta layered over the base generation, if any.

    An unreadable delta yields None: readers then serve the base alone, whose
    count disagrees with the Issue meta, so health reports a repair.
    """
    pointer = _read_active_pointer(db_path)
    if pointer is None or not isinstance(pointer.get("delta"), str):
        return None
    if re.fullmatch(r"gen-[A-Za-z0-9_-]+", pointer["delta"]) is None:
        raise ValueError("invalid Issue delta generation")
    store = generations_root(db_path) / pointer["delta"]
    try:
        payload = json.loads((store / ISSUE_DELTA_FILENAME).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if (
        not isinstance(payload, dict)
        or payload.get("base_generation") != pointer.get("generation")
        or not isinstance(payload.get("shadowed"), list)
    ):
        return None
    return {
        "store": store,
        "generation": pointer["delta"],
        "base_generation": pointer["generation"],
        "shadowed": frozenset(str(record_id) for record_id in payload["shadowed"]),
    }


def _active_store_layers(db_path: Path) -> List[tuple]:
    """`(store, hidden_ids)` layers readers combine, base first."""
    if _active_pointer_corrupt(db_path):
        raise ValueError("invalid active generation pointer")
    base = resolve_active_store(db_path)
    delta = _issue_delta_state(db_path)
    if delta is None:
        return [(base, frozenset())]
    return [(base, delta["shadowed"]), (delta["store"], frozenset())]


def _issue_record_pool(db_path: Path) -> Path:
    return generations_root(db_path) / "record-stores" / ISSUE_RECORD_PROTOCOL / "store"


@contextlib.contextmanager
def _issue_pool_kept_open(db_path: Path) -> Iterator[None]:
    """Let every step of one build share a single load of the record pool.

    Chroma loads its vector graph and replays the changes since the last saved
    one whenever the first client of a store opens, and drops it with the last.
    A build opens the pool to check, write, prune and check again.
    """
    client = None
    pool = _issue_record_pool(db_path)
    if (pool / "chroma.sqlite3").is_file() and not _unknown_issue_pointer_contract(db_path):
        import chromadb  # type: ignore
        try:
            client = chromadb.PersistentClient(path=_chroma_store_path(pool))
        except Exception:
            # An unreadable pool is reported by the step that needs it. A failed
            # constructor leaves the path cached; a later repair needs it gone.
            _forget_failed_chroma_store(pool)
    try:
        yield
    finally:
        if client is not None:
            _close_chroma_client(client)


# While one search holds an Issue generation: its database path, members and
# verified records.
_HELD_ISSUE_GENERATION: Optional[Dict[str, Any]] = None


@contextlib.contextmanager
def _issue_generation_held(db_path: Path) -> Iterator[None]:
    """Serve one search from a single load and a single check of the records.

    Publishing and pruning need the exclusive scope lock. Under the shared one
    the active members stay, and nothing rewrites a stored record to other
    content (a build can only restore lost or damaged ones), so a search over both
    record kinds may reuse what its first step verified.
    Loading a model takes long; do that before.
    """
    global _HELD_ISSUE_GENERATION
    with acquire_lock(db_path, exclusive=False), _issue_pool_kept_open(db_path):
        _HELD_ISSUE_GENERATION = {"db_path": db_path}
        try:
            yield
        finally:
            _HELD_ISSUE_GENERATION = None


def _issue_generation_can_be_held(db_path: Path) -> bool:
    """Whether a pool generation is published and served. Creates nothing."""
    pointer = _read_active_pointer(db_path) if db_path.is_dir() else None
    # A running build records its own failure in advance; searches go on.
    repair = _read_issue_repair(db_path)
    stopped = repair.get("failures", 0) and repair.get("last_error") != "BUILD_INCOMPLETE"
    return (pointer is not None and pointer["schema_version"] == 2
            and not (db_path / "cancel-requested").exists()
            and not stopped
            and (_issue_record_pool(db_path) / "chroma.sqlite3").is_file())


def _forget_held_issue_records() -> None:
    """Make the next step of this search verify the records again."""
    if _HELD_ISSUE_GENERATION is not None:
        _HELD_ISSUE_GENERATION.pop("members", None)


def _scope_read_lock(db_path: Path) -> ContextManager[None]:
    """The shared scope lock, which a held generation already has."""
    held = _HELD_ISSUE_GENERATION
    if held is not None and held["db_path"] == db_path:
        return contextlib.nullcontext()
    return acquire_lock(db_path, exclusive=False)


def _verified_active_issue_members(
    db_path: Path, collection, members: Dict[str, str],
) -> Dict[str, Dict[str, Any]]:
    """`_verified_issue_members` of the active generation, once per held one."""
    held = _HELD_ISSUE_GENERATION
    if held is None or held["db_path"] != db_path:
        return _verified_issue_members(collection, members)
    if held.get("members") != members:
        held.update(records=_verified_issue_members(collection, members), members=members)
    return held["records"]


def _read_issue_membership(generation: Path) -> Dict[str, str]:
    payload = json.loads((generation / ISSUE_MEMBERSHIP_FILENAME).read_text(encoding="utf-8"))
    members = payload.get("members") if isinstance(payload, dict) else None
    if (not isinstance(payload, dict)
            or set(payload) != {"schema_version", "writer_protocol", "record_layout", "members", "members_digest"}
            or type(payload["schema_version"]) is not int or payload["schema_version"] != 1
            or payload["writer_protocol"] != ISSUE_RECORD_PROTOCOL
            or payload["record_layout"] != ISSUE_RECORD_LAYOUT
            or not isinstance(members, dict)
            or not all(isinstance(key, str) and key and key.isascii() and _is_sha256(value)
                       for key, value in members.items())
            or len(set(members.values())) != len(members)
            or payload["members_digest"] != _sha256_json(members)):
        raise ValueError("invalid Issue generation membership")
    return members


def _active_issue_members(db_path: Path) -> Optional[Dict[str, str]]:
    if _active_pointer_corrupt(db_path):
        raise ValueError("invalid active Issue pointer")
    pointer = _read_active_pointer(db_path)
    if pointer is None or pointer["schema_version"] == 1:
        return None
    members = _read_issue_membership(generations_root(db_path) / pointer["generation"])
    if (type(pointer.get("document_count")) is not int
            or pointer["document_count"] != len(members)
            or pointer.get("membership_digest") != _sha256_json(members)
            or pointer.get("scope") != "issues"
            or "delta" in pointer):
        raise ValueError("Issue pointer and membership disagree")
    return members


# Issue #8112 AC-1: time this process spent re-reading Issue members. A
# search reports the difference across its own request, like _MODEL_LOAD_MS.
_VERIFY_MEMBERS_MS = 0.0
_verify_members_clock = time.monotonic


def _verified_issue_members(collection, members: Dict[str, str]) -> Dict[str, Dict[str, Any]]:
    """Only reuse records whose persisted payload still matches their address."""
    global _VERIFY_MEMBERS_MS
    started = _verify_members_clock()
    try:
        logical_ids = {value: key for key, value in members.items()}
        ids = list(logical_ids)
        verified: Dict[str, Dict[str, Any]] = {}
        for start in range(0, len(ids), INDEX_RECORD_READ_BATCH):
            got = collection.get(ids=ids[start:start + INDEX_RECORD_READ_BATCH],
                                 include=["documents", "metadatas"])
            for record_id, document, metadata in zip(got["ids"], got["documents"], got["metadatas"]):
                record = {"id": logical_ids[record_id], "document": document, "metadata": metadata}
                if _record_source_fingerprint([record]) == record_id:
                    verified[record_id] = record
        return verified
    finally:
        _VERIFY_MEMBERS_MS += (_verify_members_clock() - started) * 1000


def _vector_mark(vector: Sequence[Any]) -> Optional[List[float]]:
    """Leading components of the unit vector, enough to notice a replacement.

    Chroma may hand a cosine vector back normalized, so an exact checksum of
    the model output would not survive a store round trip.
    """
    values = [float(value) for value in vector]
    norm = math.sqrt(sum(value * value for value in values))
    if not math.isfinite(norm) or norm == 0:
        return None
    return [round(value / norm, 6) for value in values[:8]]


def _text_digest(document: str) -> str:
    return hashlib.sha256(document.encode("utf-8")).hexdigest()


class _IssueVectors:
    """Pool vectors that one build may copy instead of running the model.

    A record's address covers its labels and state, so a new address does not
    mean a new text. `texts` maps a text digest to the pool record holding its
    vector and to a mark of that vector. Only vectors of the pinned model
    revision are listed, and the list is published with each generation.
    """

    def __init__(self) -> None:
        self.contract = _embedding_contract(default_file_index_compatibility())
        if os.environ.get("GWT_INDEX_FAKE_EMBEDDING") == "1":
            self.contract.update(model_id="fake", dimension=_FakeEmbeddingModel.DIM)
        self.texts: Dict[str, Dict[str, Any]] = {}
        self._cold_model_is_pinned: Optional[bool] = None

    def model_is_pinned(self) -> bool:
        """Whether default embeddings come from the pinned model revision.

        Never loads the model. A revision that cannot be named counts as not
        pinned: such vectors are neither listed nor mixed with listed ones.
        """
        if os.environ.get("GWT_INDEX_FAKE_EMBEDDING") == "1":
            return True
        cache = _MODEL_CACHE or {}
        if None in cache:
            return cache.get(FILE_INDEX_V2_MODEL_REVISION) is cache[None]
        if self._cold_model_is_pinned is None:
            # Asks the model hub, so once per build and not once per record.
            self._cold_model_is_pinned = (
                _SEARCH_WORKER_QOS == "background"
                and _background_default_model_revision() is not None)
        return self._cold_model_is_pinned

    def load(self, directory: Path) -> None:
        """Add a published or parked list. An unusable one only means that its
        texts are embedded again."""
        try:
            payload = json.loads((directory / ISSUE_VECTORS_FILENAME).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return
        if (not isinstance(payload, dict) or payload.get("schema_version") != 1
                or payload.get("embedding_contract") != self.contract
                or not isinstance(payload.get("texts"), dict)):
            return
        self.texts.update({
            digest: entry for digest, entry in payload["texts"].items()
            if isinstance(entry, dict) and _is_sha256(entry.get("record"))
            and isinstance(entry.get("mark"), list) and entry["mark"]
            and all(type(value) in (int, float) for value in entry["mark"])
        })

    def follow(self, records: Sequence[Dict[str, Any]], members: Dict[str, str]) -> None:
        """Point listed texts at the records published now. A label that goes
        back reuses its older record without passing `upsert`; the mark still
        decides whether that record's vector may be copied."""
        published = set(members.values())
        for record in records:
            entry = self.texts.get(_text_digest(record["document"]))
            if entry is not None and entry["record"] not in published:
                entry["record"] = members[record["id"]]

    def save(self, directory: Path, retained: Optional[set[str]] = None) -> None:
        _write_json_atomic(directory / ISSUE_VECTORS_FILENAME, {
            "schema_version": 1, "embedding_contract": self.contract,
            "texts": {digest: entry for digest, entry in self.texts.items()
                      if retained is None or entry["record"] in retained},
        })

    @staticmethod
    def _stored(collection, record_ids: Sequence[str]) -> Dict[str, tuple]:
        got = collection.get(ids=list(record_ids), include=["embeddings", "documents"])
        if not got["ids"] or got["embeddings"] is None:
            return {}
        return {record_id: (document, vector) for record_id, document, vector in zip(
            got["ids"], got["documents"], got["embeddings"])}

    def _copyable(self, collection, records: Sequence[Dict[str, Any]]) -> Dict[str, List[float]]:
        """Stored vectors of exactly these records' texts, by text digest."""
        wanted = {digest: record["document"] for digest, record in (
            (_text_digest(record["document"]), record) for record in records) if digest in self.texts}
        if not wanted or not self.model_is_pinned():
            return {}
        stored = self._stored(collection, sorted({self.texts[digest]["record"] for digest in wanted}))
        copyable: Dict[str, List[float]] = {}
        for digest, document in wanted.items():
            stored_document, vector = stored.get(self.texts[digest]["record"], (None, None))
            if stored_document != document:
                continue
            mark, expected = _vector_mark(vector), self.texts[digest]["mark"]
            if (mark is not None and len(mark) == len(expected)
                    and all(abs(left - right) <= 1e-5 for left, right in zip(mark, expected))):
                copyable[digest] = [float(value) for value in vector]
        return copyable

    def upsert(self, collection, records: Sequence[Dict[str, Any]], members: Dict[str, str]) -> int:
        """Store `records`; return how many texts the model had to embed."""
        vectors = self._copyable(collection, records)
        copied: List[Dict[str, Any]] = []
        changed: List[Dict[str, Any]] = []
        for record in records:
            (copied if _text_digest(record["document"]) in vectors else changed).append(record)
        for batch, options in (
            (copied, {"embeddings": [vectors[_text_digest(record["document"])] for record in copied]}),
            (changed, {}),
        ):
            if batch:
                collection.upsert(
                    ids=[members[record["id"]] for record in batch],
                    documents=[record["document"] for record in batch],
                    metadatas=[record["metadata"] for record in batch],
                    **options,
                )
        for record in copied:
            digest = _text_digest(record["document"])
            self.texts[digest] = {**self.texts[digest], "record": members[record["id"]]}
        if changed and self.model_is_pinned():
            stored = self._stored(collection, [members[record["id"]] for record in changed])
            for record_id, (document, vector) in stored.items():
                mark = _vector_mark(vector)
                if mark is not None:
                    self.texts[_text_digest(document)] = {"record": record_id, "mark": mark}
        return len(changed)


def _open_issue_pool_for_build(db_path: Path, repair: bool):
    pool = _issue_record_pool(db_path)
    try:
        return _make_chroma_collection(pool, V2_ISSUES_COLLECTION)
    except Exception as open_error:
        if not repair:
            raise
        # Explicit repair may replace an unreadable *known* store. Exclude
        # readers, preserve the original bytes, and never reset a future pool.
        with acquire_lock(db_path, exclusive=True):
            if _unknown_issue_pointer_contract(db_path):
                raise ValueError("unsupported Issue writer contract")
            # An unavailable healthy store (permissions, locks, disk full)
            # must not be mistaken for corruption and lose its old versions.
            import sqlite3
            corrupt = False
            try:
                with contextlib.closing(sqlite3.connect(
                    (pool / "chroma.sqlite3").resolve().as_uri() + "?mode=ro", uri=True
                )) as database:
                    corrupt = database.execute("PRAGMA quick_check").fetchone() != ("ok",)
            except sqlite3.DatabaseError as error:
                if getattr(error, "sqlite_errorcode", None) in (sqlite3.SQLITE_CORRUPT, sqlite3.SQLITE_NOTADB):
                    corrupt = True
            if not corrupt:
                raise open_error
            for generation in generations_root(db_path).glob("gen-*"):
                if (generation / ISSUE_MEMBERSHIP_FILENAME).exists():
                    _read_issue_membership(generation)
                elif not (generation / "chroma.sqlite3").is_file():
                    raise ValueError("unknown retained Issue generation")
            _forget_failed_chroma_store(pool)
            quarantine = pool.with_name(f".store.quarantine-{time.time_ns()}")
            _replace_staging_generation(pool, quarantine)
            _fsync_directory(pool.parent)
            return _make_chroma_collection(pool, V2_ISSUES_COLLECTION)


def _prune_issue_record_pool(db_path: Path) -> int:
    """Caller holds build + exclusive scope locks, excluding writers/readers."""
    try:
        marks: set[str] = set()
        for generation in generations_root(db_path).iterdir():
            if not generation.is_dir() or not generation.name.startswith("gen-"):
                continue
            if (generation / ISSUE_MEMBERSHIP_FILENAME).exists():
                marks.update(_read_issue_membership(generation).values())
            elif not ((generation / ISSUE_BASE_MANIFEST_FILENAME).is_file()
                      or (generation / ISSUE_DELTA_FILENAME).is_file()):
                # Unknown retained contract: it might name this pool.
                return 0
        pool = _issue_record_pool(db_path)
        if not (pool / "chroma.sqlite3").is_file():
            return 0
        client, collection = _open_chroma_collection(pool, V2_ISSUES_COLLECTION)
        try:
            unused: List[str] = []
            for offset in range(0, collection.count(), INDEX_ID_PAGE):
                ids = collection.get(limit=INDEX_ID_PAGE, offset=offset, include=[])["ids"]
                unused += [record_id for record_id in ids if record_id not in marks]
                if len(unused) >= ISSUE_PRUNE_LIMIT:
                    break
            unused = unused[:ISSUE_PRUNE_LIMIT]
            if unused:
                collection.delete(ids=unused)
            return len(unused)
        finally:
            _close_chroma_client(client)
    except Exception:
        # Cleanup never makes a published generation unavailable.
        return 0
    return 0


def _active_store_document_count(db_path: Path, scope: str) -> Optional[int]:
    """Documents in the store readers currently resolve to, or None when that
    cannot be determined.

    Unlike `_scope_document_count` this takes no lock: callers run inside the
    exclusive target lock, and `acquire_lock` is not reentrant.
    """
    store = resolve_active_store(db_path)
    if scope != "issues" and not (store / "chroma.sqlite3").exists():
        return None
    try:
        return _layered_document_count(db_path, scope)
    except Exception:
        return None


def _replace_staging_generation(staging: Path, generation_dir: Path) -> None:
    """Replace a path, waiting briefly on Windows until nobody has it open.

    Also used for a file that readers open without a lock.

    Chroma closes its Rust bindings before SQLx's SQLite worker threads have
    necessarily released their files. Windows cannot rename that directory
    until those handles close; POSIX can. Retry only Windows access/sharing
    violations, with at most 1.03 seconds of backoff, preserving the OS error.
    """
    for attempt in range(8):
        try:
            os.replace(staging, generation_dir)
            return
        except OSError as error:
            if (os.name != "nt" or getattr(error, "winerror", None) not in (5, 32)
                    or attempt == 7):
                raise
            time.sleep(min(0.01 * (2 ** attempt), 0.4))


def _publish_generation(
    db_path: Path,
    staging: Path,
    scope: str,
    document_count: int,
    source_fingerprint: Optional[str] = None,
    after_publish=None,
    delta_of: Optional[str] = None,
    issue_membership: Optional[Dict[str, str]] = None,
    source_is_empty: bool = False,
) -> Dict[str, Any]:
    """Atomically publish `staging` as the new active generation (FR-390).

    With `delta_of`, `staging` is an Issue delta (#6979): the pointer keeps
    `delta_of` as its base generation and layers the new directory over it.
    `document_count` is then the logical count readers see.

    Under the exclusive target lock: rename the staging store into an
    immutable generation directory, atomically replace `active.json`, clean
    the legacy in-place store (lazy migration), and GC all completed generations
    except the active and previous ones.
    Any OS failure returns a typed `PUBLISH_FAILED` payload — the previous
    active generation stays untouched.

    Issue #4205 AC-11: a build that staged zero documents is refused before
    anything is replaced when the active store still holds documents. Such a
    publish is doubly destructive — it promotes the empty generation *and*
    runs the lazy-migration cleanup that drops the legacy in-place store — and
    it emptied `specs` (500 -> 0) and `board` (51 -> 0) in production. A scope
    that is legitimately empty (no active store yet, an active store that is
    already empty, or `source_is_empty`: the source was read and holds nothing
    to index) still publishes.
    """
    gen_root = generations_root(db_path)
    generation_name = f"gen-{int(time.time() * 1000)}-{os.getpid()}"
    try:
        gen_root.mkdir(parents=True, exist_ok=True)
        with acquire_lock(db_path, exclusive=True):
            if scope == "issues" and _unknown_issue_pointer_contract(db_path):
                return {"ok": False, "error_code": "INDEX_INCOMPATIBLE", "scope": scope,
                        "error": "unsupported Issue writer contract; existing generation preserved"}
            previous = _read_active_pointer(db_path)
            if document_count == 0 and not source_is_empty:
                active_documents = _active_store_document_count(db_path, scope)
                if active_documents:
                    return {
                        "ok": False,
                        "error_code": "EMPTY_CORPUS",
                        "error": (
                            f"refusing to publish an empty {scope} generation over "
                            f"{active_documents} live document(s)"
                        ),
                        "scope": scope,
                        "active_document_count": active_documents,
                        "retryable": True,
                    }
            generation_dir = gen_root / generation_name
            if issue_membership is not None:
                _fsync_file_index_v2_directory(staging)
            _replace_staging_generation(staging, generation_dir)
            if issue_membership is not None:
                _fsync_directory(gen_root)
            for residue in (CONTINUATION_FILENAME, LOCK_FILENAME):
                with contextlib.suppress(OSError):
                    (generation_dir / residue).unlink()
            pointer_payload = {
                "schema_version": INDEX_SCHEMA_VERSION,
                "generation": delta_of or generation_name,
                **({"delta": generation_name} if delta_of else {}),
                "scope": scope,
                "document_count": document_count,
                "published_at": _now_utc().isoformat(),
            }
            if source_fingerprint is not None:
                pointer_payload["source_fingerprint"] = source_fingerprint
            if issue_membership is not None:
                pointer_payload.update(schema_version=2, writer_protocol=ISSUE_RECORD_PROTOCOL,
                                       membership_digest=_sha256_json(issue_membership))
                _write_durable_json_atomic(active_pointer_path(db_path), pointer_payload)
            else:
                _write_json_atomic(active_pointer_path(db_path), pointer_payload)
            if after_publish is not None:
                # PR #3301 review: manifest / meta belong to the same
                # publication as the pointer swap, so run them while the
                # exclusive target lock is still held. The pointer is
                # already committed; a failure here degrades to the
                # count-mismatch repair path instead of failing the publish.
                with contextlib.suppress(Exception):
                    after_publish()
            # Lazy migration (AS-17): the legacy in-place store is no longer
            # read once a pointer exists; drop its chroma files (metadata
            # like the issues meta.json stays in place).
            _remove_legacy_chroma_files(db_path)
            _gc_abandoned_generations(
                gen_root,
                keep={
                    generation_name,
                    delta_of,
                    previous.get("generation") if previous else None,
                    previous.get("delta") if previous else None,
                },
            )
            if issue_membership is not None:
                _prune_issue_record_pool(db_path)
    except OSError as error:
        return {
            "ok": False,
            "error_code": "PUBLISH_FAILED",
            "error": f"failed to publish index generation: {error}",
            "scope": scope,
            "retryable": True,
        }
    return {"ok": True, "generation": generation_name}


def _gc_abandoned_generations(gen_root: Path, keep: set) -> None:
    """Retain only the active and previous completed generations.

    The caller holds the exclusive logical store lock, excluding live readers.
    Unknown directories are not completed generations and remain untouched.
    Deletion failures (e.g. Windows open handles) are ignored — the next
    publish retries.
    """
    try:
        entries = list(gen_root.iterdir())
    except OSError:
        return
    for entry in entries:
        if (
            not re.fullmatch(r"gen-\d+-\d+", entry.name)
            or not entry.is_dir()
            or entry.is_symlink()
            or entry.name in keep
        ):
            continue
        shutil.rmtree(entry, ignore_errors=True)


def _looks_like_chroma_segment(name: str) -> bool:
    return bool(re.fullmatch(r"[0-9a-fA-F-]{36}", name))


def _remove_legacy_chroma_files(db_path: Path) -> None:
    """Drop chroma store artifacts from a legacy scope dir after a
    generation publish, preserving metadata files (e.g. issues meta.json)."""
    with contextlib.suppress(OSError):
        (db_path / "chroma.sqlite3").unlink()
    try:
        children = list(db_path.iterdir())
    except OSError:
        return
    for child in children:
        if child.is_dir() and _looks_like_chroma_segment(child.name):
            shutil.rmtree(child, ignore_errors=True)


def _full_build_store(db_path: Path, mode: str) -> tuple:
    """Destination store for an index build (FR-390).

    Incremental updates write into the resolved active store; full rebuilds
    write into a fresh staging dir that is atomically published afterwards —
    the live store is never reset in place.
    """
    if mode == "incremental":
        return resolve_active_store(db_path), None
    staging = _staging_dir_for(db_path)
    shutil.rmtree(staging, ignore_errors=True)
    staging.mkdir(parents=True, exist_ok=True)
    return staging, staging


def _finish_full_build(
    db_path: Path,
    staging: Optional[Path],
    scope: str,
    expected_count: Optional[int] = None,
    after_publish=None,
):
    """Publish a staged full build; no-op for incremental builds.

    Returns the typed error payload when publishing failed, else None.
    """
    if staging is None:
        return None
    try:
        client, collection = _open_chroma_collection(
            staging, _scope_collection_name(scope)
        )
        try:
            document_count = int(collection.count())
            if expected_count is not None and document_count != expected_count:
                raise ValueError(
                    f"staged {scope} count {document_count} != source count {expected_count}"
                )
        finally:
            _close_chroma_client(client)
    except Exception as error:
        # PR #3301 review (Critical): an unverifiable staging build must
        # never replace the healthy active generation.
        return {
            "ok": False,
            "error_code": "BUILD_VERIFY_FAILED",
            "error": f"failed to verify staging generation: {error}",
            "scope": scope,
            "retryable": True,
        }
    publish = _publish_generation(
        db_path,
        staging,
        scope=scope,
        document_count=document_count,
        **({"after_publish": after_publish} if after_publish is not None else {}),
    )
    return None if publish.get("ok") else publish


def _manifest_fingerprint(entries: List[Dict[str, Any]]) -> str:
    payload = json.dumps(entries, sort_keys=True, ensure_ascii=True).encode("utf-8")
    return hashlib.sha256(payload).hexdigest()[:16]


def _write_continuation(
    continuation_path: Path,
    scope: str,
    fingerprint: str,
    done: int,
    total: int,
    reused: int = 0,
) -> None:
    continuation_path.parent.mkdir(parents=True, exist_ok=True)
    continuation_path.write_text(
        json.dumps(
            {
                "schema_version": INDEX_SCHEMA_VERSION,
                "scope": scope,
                "fingerprint": fingerprint,
                "done": done,
                "total": total,
                "reused": reused,
            },
            ensure_ascii=True,
        ),
        encoding="utf-8",
    )


def _read_continuation(continuation_path: Path) -> Optional[Dict[str, Any]]:
    try:
        return json.loads(continuation_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def _validated_file_index_v2_action_inputs(
    project_root: str,
    repo_hash: str,
    worktree_hash: str,
    scope: str,
    compatibility_descriptor: Optional[Dict[str, Any]],
) -> tuple[Path, Dict[str, Any]]:
    """Validate every externally supplied path/identity before source access."""
    _safe_artifact_id(repo_hash)
    _safe_artifact_id(worktree_hash)
    if scope not in {"files", "files-docs"}:
        raise ValueError(f"file-index-v2 does not support scope {scope!r}")
    if (
        not isinstance(project_root, str)
        or not project_root
        or any(ord(char) < 32 or ord(char) == 127 for char in project_root)
    ):
        raise ValueError("file-index-v2 project root is invalid")
    root = Path(project_root).resolve()
    if not root.is_dir():
        raise ValueError("file-index-v2 project root must be an existing directory")
    try:
        descriptor_input = (
            default_file_index_compatibility()
            if compatibility_descriptor is None
            else compatibility_descriptor
        )
        raw_descriptor = json.loads(json.dumps(descriptor_input))
    except (TypeError, ValueError) as error:
        raise ValueError("invalid file-index-v2 compatibility descriptor") from error
    descriptor = _validated_file_index_descriptor(raw_descriptor)
    if os.environ.get("GWT_INDEX_FAKE_EMBEDDING") != "1" and not file_index_compatibility(
        descriptor, default_file_index_compatibility()
    ):
        raise ValueError(
            "file-index-v2 descriptor does not match the pinned build contract"
        )
    return root, descriptor


_FILE_INDEX_V2_YIELDED = False


def _file_index_v2_yielded_result(
    scope: str, requested: int, computed: int, cache_hits: int
) -> dict:
    """Payload for a v2 build that handed the heavy lease back mid-artifact
    (FR-418). No View is materialized and no head is replaced, so readers keep
    serving whatever was already published. `yielded` is the flag the Rust
    orchestrator reads to reschedule the continuation."""
    global _FILE_INDEX_V2_YIELDED
    _FILE_INDEX_V2_YIELDED = True
    emit_progress(
        {
            "phase": "yielded",
            "scope": scope,
            "staged": computed + cache_hits,
            "total": requested,
        }
    )
    return {
        "ok": True,
        "scope": scope,
        "yielded": True,
        "budget_exhausted": _LOAD_MODEL_FIRST or _refresh_budget_exhausted(),
        "resumable": True,
        "published": False,
        "requested_embeddings": requested,
        "computed_embeddings": computed,
        "embedding_cache_hits": cache_hits,
        "newly_embedded": computed,
        "total": requested,
    }


def _read_file_index_v2_build_progress(path: Path) -> Optional[Dict[str, Any]]:
    try:
        progress = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if (
        not isinstance(progress, dict)
        or progress.get("schema_version") != 1
        or type(progress.get("done")) is not int
        or type(progress.get("total")) is not int
        or not 0 <= progress["done"] <= progress["total"]
        or progress.get("phase") not in ("base", "overlay")
    ):
        return None
    return progress


def _action_index_files_protocol_v2(
    project_root: str,
    repo_hash: str,
    worktree_hash: str,
    db_root: Optional[Path],
    scope: str,
    compatibility_descriptor: Optional[Dict[str, Any]],
    qos: str = "interactive",
) -> dict:
    with _file_index_v2_pin(
        repo_hash,
        worktree_hash,
        "migration",
        db_root,
    ):
        result = _action_index_files_protocol_v2_pinned(
            project_root,
            repo_hash,
            worktree_hash,
            db_root,
            scope,
            compatibility_descriptor,
            qos=qos,
        )
    if result.get("published") or result.get("already_active"):
        _prune_file_record_pool(resolve_file_index_v2_root(repo_hash, db_root=db_root))
    return result


def _action_index_files_protocol_v2_pinned(
    project_root: str,
    repo_hash: str,
    worktree_hash: str,
    db_root: Optional[Path],
    scope: str,
    compatibility_descriptor: Optional[Dict[str, Any]],
    qos: str = "interactive",
) -> dict:
    root, descriptor = _validated_file_index_v2_action_inputs(
        project_root,
        repo_hash,
        worktree_hash,
        scope,
        compatibility_descriptor,
    )
    reuse_inputs = _file_index_v2_reuse_inputs(repo_hash, worktree_hash, descriptor, db_root)
    canonical = _canonical_git_tree(root)
    if canonical is not None and canonical.get("root_tree_oid") is not None:
        base_records = _canonical_base_records(root, canonical, reuse_inputs=reuse_inputs.get("base"))
    else:
        base_records = []
    base_by_path = {record["path"]: record for record in base_records}
    visible_records = _capture_visible_file_records(root, canonical, base_by_path)
    root_tree_oid = canonical.get("root_tree_oid") if canonical else None

    overlay_plan = _plan_file_index_v2_overlay(base_records, visible_records)
    overlay_records = overlay_plan["upserts"]
    source_snapshot_id = overlay_plan["source_snapshot_id"]
    files_shadow = overlay_plan["files_shadow"]
    files_docs_shadow = overlay_plan["files_docs_shadow"]
    tombstones = overlay_plan["tombstones"]
    v2_root = resolve_file_index_v2_root(repo_hash, db_root=db_root)
    cas_root = v2_root / "cas"
    base_identities, base_manifest_plans = _plan_file_artifact(
        base_records, descriptor
    )
    overlay_identities, overlay_manifest_plans = _plan_file_artifact(
        overlay_records, descriptor
    )

    semantic_contract = _semantic_file_index_contract(descriptor)
    base_generation_id = _sha256_json(
        {
            "root_tree_oid": root_tree_oid,
            "compatibility": semantic_contract,
            "records": [
                [record["path"], identity["cas_key"]]
                for record, identity in zip(base_records, base_identities)
            ],
        }
    )
    overlay_generation_id = _sha256_json(
        {
            "source_snapshot_id": source_snapshot_id,
            "base_generation_id": base_generation_id,
            "compatibility": semantic_contract,
            "records": [
                [record["path"], identity["cas_key"]]
                for record, identity in zip(overlay_records, overlay_identities)
            ],
        }
    )

    bases_root = v2_root / "bases"
    overlays_root = v2_root / "worktrees" / _safe_artifact_id(worktree_hash) / "overlays"
    compatibility_rejections = _count_incompatible_artifacts(
        bases_root, "root_tree_oid", root_tree_oid, descriptor
    )
    compatibility_rejections += _count_incompatible_artifacts(
        overlays_root, "source_snapshot_id", source_snapshot_id, descriptor
    )
    base_dir = resolve_file_index_v2_base_dir(
        repo_hash, base_generation_id, db_root=db_root
    )
    overlay_dir = resolve_file_index_v2_overlay_dir(
        repo_hash, worktree_hash, overlay_generation_id, db_root=db_root
    )
    base_document_counts = {
        "files": sum(record["bucket"] == "code" for record in base_records),
        "files-docs": sum(record["bucket"] == "docs" for record in base_records),
    }
    base_document_counts["total"] = (
        base_document_counts["files"] + base_document_counts["files-docs"]
    )
    overlay_document_counts = {
        "files": sum(record["bucket"] == "code" for record in overlay_records),
        "files-docs": sum(record["bucket"] == "docs" for record in overlay_records),
    }
    artifact_store = "records" if descriptor["writer_protocol"] == FILE_INDEX_V2_WRITER_PROTOCOL else "store"
    files_generation = {
        "store": artifact_store,
        "collection": V2_FILES_CODE_COLLECTION,
    }
    files_docs_generation = {
        "store": artifact_store,
        "collection": V2_FILES_DOCS_COLLECTION,
    }
    base_descriptor_identity = {
        "schema_version": 1,
        "kind": "base",
        "base_generation_id": base_generation_id,
        "repo_hash": repo_hash,
        "root_tree_oid": root_tree_oid,
        "canonical_ref": canonical.get("reference") if canonical else None,
        "compatibility": descriptor,
        "files_generation": files_generation,
        "files_docs_generation": files_docs_generation,
        "document_counts": base_document_counts,
        "build_state": "verified",
    }
    requested = len(base_records) + len(overlay_records)
    progress_path = (
        v2_root / "worktrees" / _safe_artifact_id(worktree_hash) / "build-progress.json"
    )
    progress = {
        "schema_version": 1,
        "base_generation_id": base_generation_id,
        "overlay_generation_id": overlay_generation_id,
        "done": 0,
        "total": requested,
        "phase": "base" if base_records else "overlay",
        "resumable": True,
    }
    previous_progress = _read_file_index_v2_build_progress(progress_path)
    if previous_progress is not None and all(
        previous_progress.get(key) == progress[key]
        for key in ("base_generation_id", "overlay_generation_id", "total")
    ):
        progress.update(previous_progress)

    def checkpoint(done: int, phase: str) -> None:
        # Cached batches are replayed into staging on resume. Do not make
        # their already durable CAS progress appear to go backwards.
        if done >= progress["done"]:
            progress.update(done=done, phase=phase)
        progress["updated_at"] = _file_index_timestamp()
        _write_json_atomic(progress_path, progress)

    checkpoint(0, progress["phase"])
    heavy_target = _heavy_target_stem(repo_hash, scope, worktree_hash)
    base_computed, base_hits, base_yielded = _materialize_file_artifact_pair(
        base_dir,
        base_records,
        base_identities,
        base_manifest_plans,
        base_descriptor_identity,
        descriptor,
        cas_root,
        qos=qos,
        heavy_target=heavy_target,
        progress_offset=0,
        progress_total=requested,
        on_checkpoint=lambda done: checkpoint(done, "base"),
        **({"reuse_entries": {path: entry for path, entry in reuse_inputs["base"]["entries"].items()
                            if path not in reuse_inputs["base"]["invalid_paths"]},
            "invalid_paths": reuse_inputs["base"]["invalid_paths"]} if "base" in reuse_inputs else {}),
    )
    if base_yielded:
        return _file_index_v2_yielded_result(
            scope, requested, base_computed, base_hits
        )
    overlay_descriptor_identity = {
        "schema_version": 1,
        "kind": "overlay",
        "overlay_generation_id": overlay_generation_id,
        "repo_hash": repo_hash,
        "worktree_hash": worktree_hash,
        "base_generation_id": base_generation_id,
        "source_snapshot_id": source_snapshot_id,
        "compatibility": descriptor,
        "files_generation": files_generation,
        "files_docs_generation": files_docs_generation,
        "files_shadow": files_shadow,
        "files_docs_shadow": files_docs_shadow,
        "tombstones": tombstones,
        "build_state": "verified",
    }
    overlay_computed, overlay_hits, overlay_yielded = _materialize_file_artifact_pair(
        overlay_dir,
        overlay_records,
        overlay_identities,
        overlay_manifest_plans,
        overlay_descriptor_identity,
        descriptor,
        cas_root,
        qos=qos,
        heavy_target=heavy_target,
        progress_offset=len(base_records),
        progress_total=requested,
        on_checkpoint=lambda done: checkpoint(len(base_records) + done, "overlay"),
        **({"reuse_entries": {path: entry for path, entry in reuse_inputs["overlay"]["entries"].items()
                            if path not in reuse_inputs["overlay"]["invalid_paths"]},
            "invalid_paths": reuse_inputs["overlay"]["invalid_paths"]} if "overlay" in reuse_inputs else {}),
    )
    computed = base_computed + overlay_computed
    cache_hits = base_hits + overlay_hits
    if overlay_yielded:
        return _file_index_v2_yielded_result(scope, requested, computed, cache_hits)
    if requested != computed + cache_hits:
        raise RuntimeError("file-index-v2 CAS accounting invariant violated")
    visible_counts = {
        "files": sum(record["bucket"] == "code" for record in visible_records),
        "files-docs": sum(record["bucket"] == "docs" for record in visible_records),
    }
    view_dir, view_id = _materialize_file_index_v2_view(
        v2_root,
        repo_hash,
        worktree_hash,
        base_generation_id,
        overlay_generation_id,
        descriptor,
        visible_counts,
        source_snapshot_id,
    )
    visible_count = sum(
        record["bucket"] == ("code" if scope == "files" else "docs")
        for record in visible_records
    )
    # The publication recheck retains only Base records for the Git-object
    # identity fast path. Release overlay/source planning structures before
    # taking the worktree head lock.
    del visible_records, overlay_records, base_identities, overlay_identities
    del base_manifest_plans, overlay_manifest_plans
    publication = _publish_file_index_v2_view(
        root,
        v2_root,
        worktree_hash,
        view_dir,
        view_id,
        root_tree_oid,
        source_snapshot_id,
        base_by_path,
    )
    result = {
        "ok": True,
        "scope": scope,
        "indexed": visible_count,
        "total": visible_count,
        "base_document_count": base_document_counts[scope],
        "overlay_document_count": overlay_document_counts[scope],
        "base_generation_id": base_generation_id,
        "overlay_generation_id": overlay_generation_id,
        "requested_embeddings": requested,
        "computed_embeddings": computed,
        "embedding_cache_hits": cache_hits,
        "compatibility_rejections": compatibility_rejections,
        "view_id": view_id,
    }
    if not publication.get("ok"):
        return {**result, **publication, "ok": False}
    if publication.get("published") or publication.get("already_active"):
        with contextlib.suppress(OSError):
            progress_path.unlink()
    result.update(publication)
    return result


def action_index_files_v2(
    project_root: str,
    repo_hash: str,
    worktree_hash: str,
    mode: str = "full",
    db_root: Optional[Path] = None,
    scope: str = "files",
    qos: str = "background",
    file_index_protocol: str = "legacy",
    compatibility_descriptor: Optional[Dict[str, Any]] = None,
) -> dict:
    """Index project files into ChromaDB under the v2 layout.

    Full mode builds into a resumable staging store and only replaces the
    active store after the staging build finished (Phase 70 FR-389/FR-390):
    the previous index keeps serving reads during the build, and a
    background build yields after the current document when a
    higher-priority claimant is pending on the heavy lease.
    """
    if file_index_protocol == "v2":
        return _action_index_files_protocol_v2(
            project_root=project_root,
            repo_hash=repo_hash,
            worktree_hash=worktree_hash,
            db_root=db_root,
            scope=scope,
            compatibility_descriptor=compatibility_descriptor,
            qos=qos,
        )
    if file_index_protocol != "legacy":
        raise ValueError(f"unknown file index protocol: {file_index_protocol}")

    root = Path(project_root).resolve()

    db_path = resolve_db_path(repo_hash, worktree_hash, scope, db_root=db_root)
    bucket = "code" if scope == "files" else "docs"

    paths = _scan_files(root, bucket_filter=bucket)
    new_entries = _build_manifest_entries(root, paths)

    emit_progress(
        {
            "phase": "indexing",
            "scope": scope,
            "mode": mode,
            "done": 0,
            "total": len(new_entries),
        }
    )

    if mode != "incremental":
        return _index_files_full_with_staging(
            root=root,
            db_path=db_path,
            scope=scope,
            paths=paths,
            new_entries=new_entries,
            repo_hash=repo_hash,
            worktree_hash=worktree_hash,
            db_root=db_root,
            qos=qos,
        )

    with acquire_lock(db_path, exclusive=True):
        # PR #3301 review: after full mode published a generation, readers
        # resolve through the active pointer — incremental updates must land
        # in that same store, never in the migrated legacy path.
        store = resolve_active_store(db_path)
        client, collection = _make_chroma_collection(
            store,
            V2_FILES_CODE_COLLECTION if scope == "files" else V2_FILES_DOCS_COLLECTION,
        )
        try:
            old_entries = read_manifest(db_path, scope=scope)
            diff = compute_manifest_diff(old_entries, new_entries)
            to_embed = diff["added"] + diff["changed"]
            to_delete = diff["removed"]

            embedded_paths = [root / rel for rel in to_embed]
            newly_embedded = embed_documents_for_paths(embedded_paths, root, collection)
            _delete_paths_from_collection(collection, to_delete)
            emit_progress(
                {
                    "phase": "diff",
                    "scope": scope,
                    "added": len(diff["added"]),
                    "changed": len(diff["changed"]),
                    "removed": len(diff["removed"]),
                }
            )

            write_manifest(db_path, scope=scope, entries=new_entries)
            actual_count = _safe_collection_count(collection)
            _write_scope_meta(
                repo_hash=repo_hash,
                worktree_hash=worktree_hash,
                scope=scope,
                db_root=db_root,
                updates={
                    "last_repair_at": _now_utc().isoformat(),
                    "document_count": actual_count,
                },
            )
        finally:
            _close_chroma_client(client)

    emit_progress(
        {
            "phase": "complete",
            "scope": scope,
            "mode": mode,
            "indexed": actual_count,
            "total": len(new_entries),
        }
    )
    return {
        "ok": True,
        "scope": scope,
        "indexed": actual_count,
        "total": len(new_entries),
        "newly_embedded": newly_embedded,
    }


def _copy_unchanged_records(
    db_path: Path,
    scope: str,
    staging_collection,
    collection_name: str,
    new_hashes: Dict[str, Optional[str]],
) -> int:
    """FR-391: copy records whose content hash is unchanged from the previous
    verified generation into the staging store, reusing their embeddings."""
    copied = 0
    try:
        with acquire_lock(db_path, exclusive=False):
            prev_entries = read_manifest(db_path, scope=scope)
            prev_hashes = {
                entry.get("path"): entry.get("content_hash") for entry in prev_entries
            }
            unchanged = [
                rel
                for rel, content_hash in new_hashes.items()
                if content_hash and prev_hashes.get(rel) == content_hash
            ]
            if not unchanged:
                return 0
            # Newest layer first: a record in the Issue delta supersedes its
            # shadowed base copy.
            for prev_store, hidden in reversed(_active_store_layers(db_path)):
                ids_left = [record_id for record_id in unchanged if record_id not in hidden]
                if not ids_left or not (prev_store / "chroma.sqlite3").exists():
                    continue
                client, previous = _open_chroma_collection(prev_store, collection_name)
                try:
                    found: set = set()
                    batch = 64
                    for start in range(0, len(ids_left), batch):
                        ids = ids_left[start : start + batch]
                        got = previous.get(
                            ids=ids, include=["embeddings", "documents", "metadatas"]
                        )
                        got_ids = got.get("ids") or []
                        embeddings = got.get("embeddings")
                        if not got_ids or embeddings is None:  # pragma: no cover - store drift
                            continue
                        staging_collection.upsert(
                            ids=list(got_ids),
                            embeddings=[list(vector) for vector in embeddings],
                            documents=got.get("documents"),
                            metadatas=got.get("metadatas"),
                        )
                        copied += len(got_ids)
                        found.update(got_ids)
                finally:
                    _close_chroma_client(client)
                unchanged = [record_id for record_id in unchanged if record_id not in found]
    except Exception:
        # Reuse is an optimization: whatever was not copied is re-embedded.
        return copied
    return copied


def _index_files_full_with_staging(
    root: Path,
    db_path: Path,
    scope: str,
    paths: List[Path],
    new_entries: List[Dict[str, Any]],
    repo_hash: str,
    worktree_hash: str,
    db_root: Optional[Path],
    qos: str,
) -> dict:
    """Full rebuild via a resumable staging store and an atomic generation
    publish (Phase 70 FR-389/FR-390/FR-391)."""
    collection_name = (
        V2_FILES_CODE_COLLECTION if scope == "files" else V2_FILES_DOCS_COLLECTION
    )
    bucket = "code" if scope == "files" else "docs"
    staging = _staging_dir_for(db_path)
    continuation_path = staging / CONTINUATION_FILENAME
    fingerprint = _manifest_fingerprint(new_entries)
    total = len(new_entries)

    continuation = _read_continuation(continuation_path)
    if continuation is not None and (
        continuation.get("scope") != scope
        or continuation.get("fingerprint") != fingerprint
    ):
        # Sources changed since the parked build: the staged embeddings can
        # no longer be trusted wholesale, restart the staging build.
        shutil.rmtree(staging, ignore_errors=True)
        continuation = None
    staging.mkdir(parents=True, exist_ok=True)

    new_hashes: Dict[str, Optional[str]] = {
        entry["path"]: entry.get("content_hash") for entry in new_entries
    }
    newly_embedded = 0
    reused = 0
    yielded = False
    with acquire_lock(staging, exclusive=True):
        client, collection = _make_chroma_collection_repairing(staging, collection_name)
        try:
            staged_ids: set = set()
            if continuation is not None:
                reused = int(continuation.get("reused", 0))
                try:
                    staged_ids = set(collection.get().get("ids") or [])
                except Exception:  # pragma: no cover - defensive chroma fallback
                    staged_ids = set()
            else:
                # FR-391: reuse unchanged embeddings from the previous
                # verified generation instead of re-encoding the corpus.
                reused = _copy_unchanged_records(
                    db_path, scope, collection, collection_name, new_hashes
                )
                if reused:
                    try:
                        staged_ids = set(collection.get().get("ids") or [])
                    except Exception:  # pragma: no cover - defensive chroma fallback
                        staged_ids = set()
            pending_paths: List[Path] = []
            for fpath in paths:
                try:
                    rel = normalize_rel_path(fpath.relative_to(root))
                except ValueError:
                    continue
                if rel not in staged_ids:
                    pending_paths.append(fpath)

            heavy_target = _heavy_target_stem(repo_hash, scope, worktree_hash)
            checkpoint_batch = 1 if qos == "background" else EMBED_CHECKPOINT_BATCH
            _write_heavy_progress(
                heavy_target, len(staged_ids), total, checkpoint_batch, 0,
            )
            for start in range(0, len(pending_paths), checkpoint_batch):
                batch_paths = pending_paths[start : start + checkpoint_batch]
                batch_started = time.monotonic()
                newly_embedded += embed_documents_for_paths(batch_paths, root, collection)
                done = len(staged_ids) + newly_embedded
                _write_heavy_progress(
                    heavy_target,
                    done,
                    total,
                    len(batch_paths),
                    int((time.monotonic() - batch_started) * 1000),
                )
                _write_continuation(
                    continuation_path,
                    scope=scope,
                    fingerprint=fingerprint,
                    done=done,
                    total=total,
                    reused=reused,
                )
                emit_progress(
                    {
                        "phase": "indexing",
                        "scope": scope,
                        "mode": "full",
                        "done": done,
                        "total": total,
                    }
                )
                remaining = len(pending_paths) - (start + len(batch_paths))
                if remaining > 0 and qos == "background" and _pending_higher_priority("background"):
                    yielded = True
                    break
            staged_count = len(staged_ids) + newly_embedded
            actual_count = _safe_collection_count(collection)
        finally:
            _close_chroma_client(client)

    if yielded:
        emit_progress(
            {
                "phase": "yielded",
                "scope": scope,
                "staged": staged_count,
                "total": total,
            }
        )
        return {
            "ok": True,
            "scope": scope,
            "yielded": True,
            "budget_exhausted": _refresh_budget_exhausted(),
            "resumable": True,
            "indexed": staged_count,
            "total": total,
            "newly_embedded": newly_embedded,
        }

    # FR-392 / AS-10: late revalidation — the sources may have moved while
    # the staging build ran; a stale generation must never be published.
    revalidated_entries = _build_manifest_entries(
        root, _scan_files(root, bucket_filter=bucket)
    )
    if _manifest_fingerprint(revalidated_entries) != fingerprint:
        return {
            "ok": False,
            "error_code": "SOURCE_CHANGED",
            "error": "source files changed during the index build; retry",
            "scope": scope,
            "retryable": True,
        }
    if actual_count != total:
        return {
            "ok": False,
            "error_code": "BUILD_VERIFY_FAILED",
            "error": (
                f"staging store holds {actual_count} documents, expected {total}"
            ),
            "scope": scope,
            "retryable": True,
        }

    def _commit_manifest_and_meta():
        write_manifest(db_path, scope=scope, entries=new_entries)
        _write_scope_meta(
            repo_hash=repo_hash,
            worktree_hash=worktree_hash,
            scope=scope,
            db_root=db_root,
            updates={
                "last_repair_at": _now_utc().isoformat(),
                "document_count": actual_count,
            },
        )

    publish = _publish_generation(
        db_path,
        staging,
        scope=scope,
        document_count=actual_count,
        source_fingerprint=fingerprint,
        after_publish=_commit_manifest_and_meta,
    )
    if not publish.get("ok"):
        return publish

    emit_progress(
        {
            "phase": "complete",
            "scope": scope,
            "mode": "full",
            "indexed": actual_count,
            "total": total,
        }
    )
    return {
        "ok": True,
        "scope": scope,
        "indexed": actual_count,
        "total": total,
        "newly_embedded": newly_embedded,
        "reused_embeddings": reused,
    }


# ---------------------------------------------------------------------
# v2 actions: index-specs
# ---------------------------------------------------------------------


def _chunk_spec_content(content: str, max_chunk_len: int = 1800) -> List[Dict[str, str]]:
    """Split a spec.md body into semantic chunks.

    - Split primarily by H2 headings (`## ...`) so each functional area becomes
      its own embedding unit.
    - If a section exceeds `max_chunk_len`, split further by blank lines
      (paragraphs), packing paragraphs into chunks until the limit is reached.
    - Returns a list of {heading, body} dicts.
    """
    if not content.strip():
        return []

    # Split while keeping headings at the start of each resulting section.
    sections = re.split(r"(?m)^(?=## )", content)
    chunks: List[Dict[str, str]] = []
    for section in sections:
        section = section.strip()
        if not section:
            continue
        heading_match = re.match(r"^(## .+?)(?:\n|$)", section)
        heading = heading_match.group(1) if heading_match else "(intro)"
        if len(section) <= max_chunk_len:
            chunks.append({"heading": heading, "body": section})
            continue
        # Too large: pack paragraphs into smaller chunks under the cap.
        paragraphs = re.split(r"\n\s*\n", section)
        current = ""
        part = 1
        for paragraph in paragraphs:
            if not paragraph.strip():
                continue
            candidate = f"{current}\n\n{paragraph}" if current else paragraph
            if len(candidate) > max_chunk_len and current:
                chunks.append(
                    {"heading": f"{heading} [{part}]", "body": current.strip()}
                )
                part += 1
                current = paragraph
            else:
                current = candidate
        if current.strip():
            chunks.append({"heading": f"{heading} [{part}]", "body": current.strip()})
    return chunks


def action_index_specs_v2(
    project_root: str,
    repo_hash: str,
    worktree_hash: Optional[str],
    mode: str = "full",
    db_root: Optional[Path] = None,
    qos: str = "interactive",
) -> dict:
    """Compatibility entrypoint for the shared Issue/SPEC corpus."""
    del worktree_hash
    result = action_index_issues_v2(
        repo_hash, project_root, db_root=db_root, mode=mode, qos=qos,
        allow_empty=True,
    )
    return {**result, "scope": "specs"}


# ---------------------------------------------------------------------
# v2 actions: index-issues with TTL
# ---------------------------------------------------------------------


def _read_issue_meta(db_path: Path) -> Optional[Dict[str, Any]]:
    meta_file = db_path / META_FILENAME
    if not meta_file.is_file():
        return None
    try:
        return json.loads(meta_file.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        return None


def _write_issue_meta(db_path: Path, payload: Dict[str, Any]) -> None:
    db_path.mkdir(parents=True, exist_ok=True)
    temporary = db_path / f".{META_FILENAME}.{os.getpid()}.{time.time_ns()}.tmp"
    try:
        temporary.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
        # Status probes read the meta without a lock, which Windows refuses to
        # replace for that moment.
        _replace_staging_generation(temporary, db_path / META_FILENAME)
    finally:
        with contextlib.suppress(OSError):
            temporary.unlink()


def _now_utc() -> datetime.datetime:
    return datetime.datetime.now(datetime.timezone.utc)


def _parse_iso(value: str) -> Optional[datetime.datetime]:
    try:
        return datetime.datetime.fromisoformat(value)
    except ValueError:
        return None


def _issue_cache_root(repo_hash: str) -> Path:
    home = Path(os.environ.get("HOME") or os.environ.get("USERPROFILE") or Path.home())
    return home / ".gwt" / "cache" / "issues" / repo_hash


def _issue_cache_is_populated(repo_hash: str) -> bool:
    """Return True when the GitHub Issue cache holds at least one cached issue.

    Both the issues and specs scopes build their search corpus from
    ``~/.gwt/cache/issues/<repo_hash>/`` (one-directional GitHub -> cache -> UI
    flow, SPEC-12). An absent or entry-less cache root means the cache was never
    synced for this repo-hash (or the repo-hash does not match the populated
    cache), which is distinct from a repository that genuinely has no Issues.
    """
    root = _issue_cache_root(repo_hash)
    if not root.is_dir():
        return False
    try:
        entries = root.iterdir()
    except OSError:
        return False
    for entry in entries:
        if entry.is_dir() and entry.name.isdigit() and (entry / "meta.json").is_file():
            return True
    return False


def _is_spec_issue(body: str) -> bool:
    return bool(re.match(
        r"\s*<!--(?:\s*gwt-spec\s+id=\S+\s+version=\d+\s*| GWT_SPEC_ID:(?:#|SPEC-)\d+ )-->",
        body,
    ))


def _build_cache_manifest_entry(name: str, paths: Sequence[Path]) -> Optional[Dict[str, Any]]:
    mtimes: List[int] = []
    total_size = 0
    for path in paths:
        try:
            stat = path.stat()
        except OSError:
            continue
        mtimes.append(int(stat.st_mtime))
        total_size += int(stat.st_size)
    if not mtimes:
        return None
    return {
        "path": name,
        "mtime": max(mtimes),
        "size": total_size,
    }


def _load_cached_issue_documents(repo_hash: str) -> List[Dict[str, Any]]:
    return _cached_issue_source(repo_hash, "documents", lambda: _read_cached_issue_documents(repo_hash))


def _load_cached_issue_metadata(repo_hash: str) -> List[tuple[Path, int, Dict[str, Any]]]:
    def load() -> List[tuple[Path, int, Dict[str, Any]]]:
        root = _issue_cache_root(repo_hash)
        if not root.is_dir():
            return []
        metadata = []
        for entry in sorted(root.iterdir(), key=lambda item: item.name):
            if not entry.is_dir():
                continue
            try:
                number = int(entry.name)
            except ValueError:
                continue
            meta_path = entry / "meta.json"
            if not meta_path.is_file():
                continue
            try:
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
            except (json.JSONDecodeError, OSError, ValueError, UnicodeDecodeError):
                continue
            metadata.append((entry, number, meta))
        return metadata

    return _cached_issue_source(repo_hash, "metadata", load)


def _read_cached_issue_documents(repo_hash: str) -> List[Dict[str, Any]]:
    issues: List[Dict[str, Any]] = []
    for entry, number, meta in _load_cached_issue_metadata(repo_hash):
        body_path = entry / "body.md"
        try:
            body = (
                body_path.read_text(encoding="utf-8") if body_path.is_file() else ""
            )
        except (OSError, UnicodeDecodeError):
            body = ""
        labels = meta.get("labels", [])
        if isinstance(labels, str):
            labels = [labels]
        issues.append(
            {
                "number": number,
                "title": meta.get("title", ""),
                "body": body[:2000],
                "state": meta.get("state", ""),
                "labels": [label for label in labels if isinstance(label, str)],
            }
        )
    return issues


def _issue_cache_refresh_meta(repo_hash: str) -> Dict[str, Any]:
    meta_path = _issue_cache_root(repo_hash) / "refresh-meta.json"
    if not meta_path.is_file():
        return {}
    try:
        return json.loads(meta_path.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError, UnicodeDecodeError):
        return {}


def _issue_source_fingerprint(issues: Sequence[Dict[str, Any]]) -> str:
    payload: List[Dict[str, Any]] = []
    for issue in sorted(issues, key=lambda item: int(item.get("number", 0) or 0)):
        labels = issue.get("labels", [])
        if isinstance(labels, str):
            labels = [labels]
        payload.append(
            {
                "number": int(issue.get("number", 0) or 0),
                "title": str(issue.get("title", "") or ""),
                "body": str(issue.get("body", "") or ""),
                "state": str(issue.get("state", "") or ""),
                "labels": sorted(label for label in labels if isinstance(label, str)),
            }
        )
    raw = json.dumps(
        payload,
        ensure_ascii=False,
        sort_keys=True,
        separators=(",", ":"),
    ).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()


_ISSUE_SOURCE_CACHE: Dict[tuple, tuple] = {}


def _issue_source_revision(repo_hash: str) -> Optional[str]:
    """Canonical IssueCache writers publish this only when source bytes change."""
    try:
        revision = (_issue_cache_root(repo_hash) / "source-revision").read_text(encoding="utf-8")
        return str(uuid.UUID(revision))
    except (OSError, ValueError, UnicodeDecodeError):
        # Legacy/unversioned sources still use the complete read on every call.
        return None


def _legacy_issue_source_snapshot(repo_hash: str) -> str:
    """Match Rust's legacy source probe, including complete SPEC payloads."""
    root = _issue_cache_root(repo_hash)
    digest = hashlib.sha256(_issue_source_fingerprint(
        _load_cached_issue_documents(repo_hash)).encode("utf-8"))
    paths = []
    for issue in root.iterdir() if root.is_dir() else []:
        if (not issue.is_dir() or issue.is_symlink()
                or re.fullmatch(r"\+?[0-9]+", issue.name) is None
                or int(issue.name) > 2**64 - 1):
            continue
        body = issue / "body.md"
        if body.is_file():
            paths.append(body)
        sections = issue / "sections"
        if sections.is_dir():
            paths.extend(path for path in sections.iterdir()
                         if path.is_file() and not path.is_symlink() and path.suffix == ".md")
    for path in sorted(paths, key=lambda path: path.parts):
        digest.update(str(path.relative_to(root)).encode("utf-8"))
        digest.update(b"\0")
        with path.open("rb") as source:
            digest.update(os.fstat(source.fileno()).st_size.to_bytes(8, "little"))
            while chunk := source.read(64 * 1024):
                digest.update(chunk)
    return "source:" + digest.hexdigest()


def _cached_issue_source(repo_hash: str, kind: str, load: Callable[[], Any]) -> Any:
    key = (str(_issue_cache_root(repo_hash)), kind)
    revision = _issue_source_revision(repo_hash)
    cached = _ISSUE_SOURCE_CACHE.get(key)
    if revision is not None and cached is not None and cached[0] == revision:
        return cached[1]
    _ISSUE_SOURCE_CACHE.pop(key, None)
    result = load()
    # Do not retain a snapshot spanning a concurrent canonical mutation.
    if revision is not None and revision == _issue_source_revision(repo_hash):
        if len(_ISSUE_SOURCE_CACHE) >= 16:
            _ISSUE_SOURCE_CACHE.pop(next(iter(_ISSUE_SOURCE_CACHE)))
        _ISSUE_SOURCE_CACHE[key] = (revision, result)
    return result


def _issue_cache_source_snapshot(repo_hash: str) -> Dict[str, Any]:
    def load() -> Dict[str, Any]:
        records = _load_issue_records(repo_hash)
        return {"fingerprint": _record_source_fingerprint(records), "document_count": len(records),
                "all_closed": _issue_source_is_all_closed(repo_hash, records)}

    source = _cached_issue_source(repo_hash, "issues", load)
    refresh_meta = _issue_cache_refresh_meta(repo_hash)
    return {
        **source,
        "cache_refresh_at": refresh_meta.get("last_full_refresh"),
    }


def _issue_is_closed(state: Any) -> bool:
    return str(state or "").strip().casefold() == "closed"


def _issue_source_is_all_closed(repo_hash: str, records: Sequence[Dict[str, Any]]) -> bool:
    """No record is left because every cached Issue is closed, not because the
    cache is missing or unreadable."""
    return not records and bool(_load_cached_issue_metadata(repo_hash))


def _record_source_fingerprint(records: Sequence[Dict[str, Any]]) -> str:
    raw = json.dumps(records, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()


def _load_issue_records(repo_hash: str) -> List[Dict[str, Any]]:
    """Store open ordinary Issues once and SPECs only as full section chunks.

    Closed ordinary Issues only ever grow in number and stay out (FR-435). A
    closed SPEC Issue stays: its vector places its `specs/` file (FR-440).
    """
    def load() -> List[Dict[str, Any]]:
        records = []
        for issue in _load_cached_issue_documents(repo_hash):
            if _is_spec_issue(issue["body"]) or _issue_is_closed(issue["state"]):
                continue
            records.append({
                "id": str(issue["number"]),
                "document": f"{issue['title']}\n{issue['body']}",
                "metadata": {
                    "record_kind": "issue", "number": issue["number"],
                    "title": issue["title"], "url": "", "state": issue["state"],
                    "labels": ",".join(issue["labels"]),
                },
            })
        specs, _ = _load_cached_spec_documents(repo_hash)
        records.extend(_build_spec_records(specs))
        return sorted(records, key=lambda record: record["id"])

    return _cached_issue_source(repo_hash, "records", load)


def _load_cached_spec_documents(
    repo_hash: str,
) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    return _cached_issue_source(repo_hash, "specs", lambda: _read_cached_spec_documents(repo_hash))


def _read_cached_spec_documents(
    repo_hash: str,
) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    specs: List[Dict[str, Any]] = []
    manifest_entries: List[Dict[str, Any]] = []
    for entry, number, meta in _load_cached_issue_metadata(repo_hash):
        meta_path = entry / "meta.json"
        spec_path = entry / "sections" / "spec.md"
        body_path = entry / "body.md"
        try:
            body = body_path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        if not _is_spec_issue(body):
            continue
        content = body
        if spec_path.is_file():
            try:
                content = spec_path.read_text(encoding="utf-8")
            except (OSError, UnicodeDecodeError):
                content = ""

        manifest_entry = _build_cache_manifest_entry(
            str(number),
            [meta_path, body_path, spec_path],
        )
        if manifest_entry is not None:
            manifest_entries.append(manifest_entry)

        specs.append(
            {
                "spec_id": str(meta.get("number", number)),
                "title": meta.get("title", ""),
                "status": meta.get("state", ""),
                "dir_name": f"#{number}",
                "content": content,
            }
        )

    return specs, manifest_entries


# ---------------------------------------------------------------------
# SPEC files: `specs/<area>/<id>.json` (`<id>.md` in a project that began
# before) is the canonical text of a specification. The SPEC Issue it was
# written from keeps the older text, and only that text has vectors. A search
# shows the file in place of its Issue and reads the files themselves for exact
# words, so nothing is embedded again.
# ---------------------------------------------------------------------

_SPEC_FILE_CACHE: Dict[str, tuple] = {}


def _parse_spec_front_matter(content: str) -> Optional[tuple[Dict[str, Any], str]]:
    """The scalar and list fields of a spec's front matter, and its body."""
    if not content.startswith("---\n"):
        return None
    head, separator, body = content[4:].partition("\n---")
    if not separator:
        return None
    fields: Dict[str, Any] = {}
    name = ""
    for line in head.split("\n"):
        item = re.match(r"\s*-\s+(.+?)\s*$", line)
        if item and isinstance(fields.get(name), list):
            fields[name].append(item.group(1).strip("\"'"))
            continue
        field = re.match(r"([A-Za-z_]+):\s*(.*?)\s*$", line)
        if field:
            name, value = field.groups()
            if value.startswith("[") and value.endswith("]"):
                fields[name] = [part.strip().strip("\"'") for part in value[1:-1].split(",") if part.strip()]
            else:
                fields[name] = value.strip("\"'") if value else []
    return fields, body.lstrip("-").lstrip("\n")


def _parse_spec_json(content: str) -> Optional[tuple[Dict[str, Any], str]]:
    """The header of a JSON spec, and its text as the Markdown of the older
    form. crates/gwt-spec-links/src/spec_file.rs and scripts/spec-file.mjs do
    the same; scripts/fixtures/spec-file/ holds what the three agree on."""

    def joined(text: Any) -> str:
        return text if isinstance(text, str) else "".join(text)

    def write(out: List[str], entries: List[Dict[str, Any]]) -> None:
        after_item = False
        for entry in entries:
            def label(key: str) -> str:
                return f"（{entry[key]}）" if key in entry else ""

            if "id" in entry:
                start, key = f"- **{entry['id']}{label('title')}**{label('source')}: ", "text"
            elif "version" in entry:
                revision = f" r{entry['revision']}" if "revision" in entry else ""
                start, key = f"- v{entry['version']}{revision}", "text"
            elif "group" in entry:
                start, key = "### ", "group"
            elif "item" in entry:
                start, key = "- ", "item"
            else:
                start, key = "", "text"
            text = joined(entry[key])
            if "status" in entry:
                successors = [name for name in entry.get("replaced_by", []) if name.split(" ")[-1] not in text]
                if successors or not re.search("廃止|欠番|取り下げ|撤回", entry.get("title", "") + text):
                    name = "欠番" if entry["status"] == "unused" else "廃止済み"
                    text += f"（{name}{'：後継は ' + '、'.join(successors) if successors else ''}）"
            item = start.startswith("- ")
            if not (item and after_item):
                out.append("")
            first, *rest = text.split("\n")
            out.append(start + first)
            out.extend(f"  {line}" if item and line else line for line in rest)
            after_item = item

    try:
        spec = json.loads(content)
        lines: List[str] = []
        write(lines, spec["intro"])
        for section in spec["sections"]:
            lines += ["", f"## {section['heading']}"]
            write(lines, section["entries"])
    except (ValueError, KeyError, TypeError, AttributeError, RecursionError):
        return None
    return {key: value for key, value in spec.items() if key not in ("intro", "sections")}, "\n".join(lines) + "\n"


def _spec_file_chunks(body: str, limit: int = 1800) -> List[Dict[str, str]]:
    """Section chunks; a list without blank lines is split between its lines."""
    chunks: List[Dict[str, str]] = []
    for chunk in _chunk_spec_content(body, limit):
        if len(chunk["body"]) <= limit:
            chunks.append(chunk)
            continue
        current = ""
        for line in chunk["body"].split("\n"):
            if current and len(current) + len(line) + 1 > limit:
                chunks.append({"heading": chunk["heading"], "body": current})
                current = line
            else:
                current = f"{current}\n{line}" if current else line
        if current.strip():
            chunks.append({"heading": chunk["heading"], "body": current})
    return chunks


def _load_spec_files(project_root: Optional[str]) -> List[Dict[str, Any]]:
    """Every specification of the working tree, re-read only when it changed."""
    root = Path(project_root) / "specs" if project_root else None
    if root is None or not root.is_dir():
        return []
    paths, signature = [], []
    for path in sorted([*root.rglob("*.md"), *root.glob("*/*.json")]):
        try:
            stat = path.lstat()
        except OSError:
            continue
        if not path.is_symlink() and path.is_file() and stat.st_size <= MAX_FILE_SIZE:
            paths.append(path)
            signature.append((str(path), stat.st_mtime_ns, stat.st_size))
    cached = _SPEC_FILE_CACHE.get(str(root))
    if cached is not None and cached[0] == signature:
        return cached[1]
    specs: List[Dict[str, Any]] = []
    for path in paths:
        try:
            read = _parse_spec_json if path.suffix == ".json" else _parse_spec_front_matter
            parsed = read(path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError):
            continue
        # READMEs and migration tables live beside the specs without an id.
        if parsed is None or not isinstance(parsed[0].get("id"), str):
            continue
        fields, body = parsed

        def numbers(name: str) -> List[int]:
            values = fields.get(name)
            return [int(value) for value in values if str(value).isdigit()] if isinstance(values, list) else []

        rel_path = path.relative_to(root.parent).as_posix()
        title = str(fields.get("title") or fields["id"])
        records = []
        for idx, chunk in enumerate(_spec_file_chunks(body)):
            heading = re.sub(r"\s+\[\d+\]$", "", chunk["heading"])
            document = f"{title}\n{heading}\n{chunk['body']}"
            records.append({
                "id": f"{rel_path}:chunk-{idx}",
                "document": document,
                "metadata": {
                    "record_kind": "spec", "spec_id": fields["id"], "title": title,
                    "status": str(fields.get("status") or ""), "dir_name": rel_path,
                    "chunk_heading": heading,
                },
                "text": f"{rel_path}\n{document}".casefold(),
            })
        specs.append({
            "path": rel_path, "records": records,
            "issues": numbers("issues"), "supersedes": numbers("supersedes_issues"),
        })
    if len(_SPEC_FILE_CACHE) >= 4:
        _SPEC_FILE_CACHE.pop(next(iter(_SPEC_FILE_CACHE)))
    _SPEC_FILE_CACHE[str(root)] = (signature, specs)
    return specs


_SPEC_WORD_RE = re.compile(r"[a-z0-9_\u00c0-\u024f]+|[^\W\d_a-z\u00c0-\u024f\u3040-\u309f]+")
_SPEC_WORDS_LEFT_OUT = frozenset(
    "a an and are by do does for from how in is it of on or that the this to what when where which who why with".split()
)
# How much of a specification says what it is about: its headings and the text
# up to here. Reading more makes long specifications answer everything.
_SPEC_WORD_TEXT = 3_000
_SPEC_WORD_TITLE_WEIGHT = 3
_SPEC_WORD_BEST = 5
_SPEC_WORD_ADDED = 3
_SPEC_WORD_SHARE = 0.5


def _spec_words(text: str) -> List[str]:
    """Words of the text. Scripts without spaces give pairs of characters.
    Hiragana, which mostly joins words, and the words that do so in English
    give none."""
    words: List[str] = []
    for word in _SPEC_WORD_RE.findall(text.casefold()):
        if word in _SPEC_WORDS_LEFT_OUT:
            continue
        if word[0] < "\u0250":
            words.append(word[:-1] if len(word) > 3 and word.endswith("s") else word)
        else:
            words += [word[at:at + 2] for at in range(max(1, len(word) - 1))]
    return words


def _specs_by_words(specs: List[Dict[str, Any]], query: str) -> List[tuple]:
    """Specifications without a SPEC Issue that answer the query by its words.

    Nothing holds a vector for them (FR-441), so a semantic search could not
    show them at all. Every specification is ranked (BM25), and one of these is
    shown only when it is among the best of all of them and holds at least half
    of what the query says. A different word for the same thing is not found.
    """
    if all(spec["supersedes"] for spec in specs):
        return []
    asked = set(_spec_words(query))
    if not asked:
        return []
    counts = []
    for spec in specs:
        if "words" not in spec:
            texts = [record["metadata"]["chunk_heading"] for record in spec["records"]]
            room = _SPEC_WORD_TEXT
            for record in spec["records"]:
                texts.append(record["document"][:room])
                room -= len(record["document"])
                if room <= 0:
                    break
            words = Counter(_spec_words("\n".join(texts)))
            title = spec["records"][0]["metadata"]["title"] if spec["records"] else ""
            for word in set(_spec_words(title)):
                words[word] += _SPEC_WORD_TITLE_WEIGHT
            spec["words"] = (words, sum(words.values()))
        counts.append(spec["words"])
    average = sum(length for _, length in counts) / len(counts) or 1
    weight = {}
    for word in asked:
        holding = sum(word in words for words, _ in counts)
        weight[word] = math.log(1 + (len(specs) - holding + 0.5) / (holding + 0.5))
    whole = sum(weight.values())
    ranked = []
    for spec, (words, length) in zip(specs, counts):
        shared = [word for word in asked if words[word]]
        score = sum(
            weight[word] * words[word] * 2.2 / (words[word] + 1.2 * (0.25 + 0.75 * length / average))
            for word in shared
        )
        ranked.append((-score, spec["path"], spec, sum(weight[word] for word in shared) / whole))
    ranked.sort(key=lambda entry: entry[:2])
    chosen = [
        spec for score, _, spec, share in ranked[:_SPEC_WORD_BEST]
        if score < 0 and share >= _SPEC_WORD_SHARE and spec["records"] and not spec["supersedes"]
    ][:_SPEC_WORD_ADDED]
    # The section that shares the most words; the purpose, which is first, on a tie.
    return [
        (spec, max(spec["records"], key=lambda record: len(asked.intersection(_spec_words(record["document"])))))
        for spec in chosen
    ]


def _spec_file_items(
    project_root: Optional[str],
    items: List[Dict[str, Any]],
    query: str,
    match_mode: str,
) -> List[Dict[str, Any]]:
    """Put the SPEC files in place of the SPEC Issues they were written from.

    An Issue's vector still says how near its specification is, so the file
    takes over the distance. With `all_terms`, every section that holds all
    the words is added from the files themselves; it has no distance. A
    semantic search adds, the same way, the specifications no SPEC Issue
    stands for, by the words they share with the query.
    """
    specs = _load_spec_files(project_root)
    if not specs:
        return items
    terms = list(dict.fromkeys(term.casefold() for term in _parse_required_terms(query)))

    def hits(record: Dict[str, Any]) -> int:
        return sum(term in record["text"] for term in terms)

    def item(spec: Dict[str, Any], record: Dict[str, Any], issues: List[int], distance: Optional[float]):
        return {"id": record["id"], "document": record["document"], "distance": distance,
                "metadata": {**record["metadata"], "issue_numbers": issues}}

    owners: Dict[int, Dict[str, Any]] = {}
    for field in ("supersedes", "issues"):
        for spec in specs:
            for number in spec[field]:
                owners.setdefault(number, spec)
    best: Dict[str, Dict[str, Any]] = {}
    out: List[Dict[str, Any]] = []
    for found in items:
        spec_id = str((found.get("metadata") or {}).get("spec_id", ""))
        spec = owners.get(int(spec_id)) if spec_id.isdigit() else None
        if spec is None or not spec["records"]:
            out.append(found)
            continue
        # `max` keeps the first section, the purpose, when no word decides.
        record = best.setdefault(spec["path"], max(spec["records"], key=hits))
        out.append(item(spec, record, [int(spec_id)], found.get("distance")))
    if match_mode == "all_terms" and terms:
        near = {found["metadata"].get("dir_name") for found in out if found.get("distance") is not None}
        exact = []
        for spec in specs:
            full = [record for record in spec["records"] if hits(record) == len(terms)]
            if not full:
                continue
            title = spec["records"][0]["metadata"]["title"].casefold()
            named = sum(term in title for term in terms)
            # `best` already shows a section with every word for these.
            if spec["path"] in near and hits(best.get(spec["path"], full[0])) == len(terms):
                continue
            exact.append((-named, -len(full), spec["path"], item(spec, full[0], spec["supersedes"], None)))
        out += [entry[-1] for entry in sorted(exact, key=lambda entry: entry[:-1])]
    elif match_mode != "all_terms":
        near = {found["metadata"].get("dir_name") for found in out}
        out += [
            item(spec, record, spec["supersedes"], None)
            for spec, record in _specs_by_words(specs, query)
            if spec["path"] not in near
        ]
    return out


_MEMORY_DATE_HEADING_RE = re.compile(
    r"^##\s+(?P<date>\d{4}-\d{2}-\d{2})\s+(?:—|--|-)\s+(?P<title>.+?)\s*$"
)
_MEMORY_BARE_HEADING_RE = re.compile(r"^##\s+(?P<title>.+?)\s*$")
_MEMORY_HEADING_CHUNK_SUFFIX_RE = re.compile(r"\s+\[\d+\]\s*$")


def _parse_memory_heading(heading: str) -> tuple[str, str]:
    """Extract (date, title) from an H2 heading.

    Handles three shapes:
    - ``## 2026-05-20 — title`` → ("2026-05-20", "title")
    - ``## title without date`` → ("", "title without date")
    - ``## 2026-05-20 — title [2]`` (paragraph-split suffix) → strip suffix
    """
    cleaned = _MEMORY_HEADING_CHUNK_SUFFIX_RE.sub("", heading)
    dated = _MEMORY_DATE_HEADING_RE.match(cleaned)
    if dated:
        return dated.group("date"), dated.group("title").strip()
    bare = _MEMORY_BARE_HEADING_RE.match(cleaned)
    if bare:
        return "", bare.group("title").strip()
    return "", heading.strip()


def _work_notes_source_path(project_root: str, repo_hash: str, file_name: str) -> Path:
    """Resolve a work-notes source file with home-first fallback.

    SPEC-3214 (FR-007): memory/discussions are machine-local scratch under
    ``~/.gwt/projects/<repo-hash>/work-notes/``. The git-tracked repo-local
    ``.gwt/work/`` file remains a read fallback for pre-migration repos.
    """
    home = Path(os.environ.get("HOME") or os.environ.get("USERPROFILE") or Path.home())
    if repo_hash:
        home_path = home / ".gwt" / "projects" / repo_hash / "work-notes" / file_name
        if home_path.is_file():
            return home_path
    return Path(project_root) / ".gwt" / "work" / file_name


def _load_memory_documents(
    project_root: str,
    repo_hash: str = "",
) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    """Load the project memory log and chunk it into memory units.

    The source is the machine-local home work-notes file when present,
    otherwise the legacy repo-local ``.gwt/work/memory.md`` (SPEC-3214).
    Returns a tuple ``(memory, manifest_entries)`` where ``manifest_entries``
    contains at most one entry describing the source file's mtime/size.
    Missing file → both empty. Empty file → empty memory but a manifest
    entry so that the runner can still detect future content additions.
    A file that cannot be read raises ``ValueError``.
    """
    source_path = _work_notes_source_path(project_root, repo_hash, "memory.md")
    if not source_path.is_file():
        return [], []

    # An unreadable log is not an empty one: returning no records would delete
    # every indexed entry.
    try:
        content = source_path.read_text(encoding="utf-8")
        stat = source_path.stat()
    except (OSError, UnicodeDecodeError) as error:
        raise ValueError(f"invalid memory corpus: {source_path}: {error}") from error
    manifest_entries = [
        {
            # The manifest key switches to the absolute home path after the
            # SPEC-3214 migration so the source change triggers one re-index.
            "path": str(source_path),
            "mtime": int(stat.st_mtime),
            "size": int(stat.st_size),
        }
    ]

    chunks = _chunk_spec_content(content)
    if not chunks:
        return [], manifest_entries

    memories: List[Dict[str, Any]] = []
    grouped: Dict[tuple[str, str], int] = {}
    for chunk in chunks:
        heading = chunk["heading"]
        body = chunk["body"]
        # `_chunk_spec_content` emits a synthetic "(intro)" chunk for any
        # leading content before the first H2 (e.g. the `# Project Memory`
        # title line). That preamble is not a real memory — skip it.
        if not heading.startswith("## "):
            continue
        date, title = _parse_memory_heading(heading)
        key = (date, title)
        chunk_idx = grouped.get(key, 0)
        grouped[key] = chunk_idx + 1
        digest_input = f"{heading}\n{body}".encode("utf-8")
        memory_id = hashlib.sha1(digest_input).hexdigest()[:12]
        memories.append(
            {
                "memory_id": memory_id,
                "date": date,
                "title": title,
                "heading": heading,
                "body": body,
                "chunk_idx": chunk_idx,
                # total_chunks is filled in once the whole file is scanned
                "total_chunks": 0,
            }
        )

    for entry in memories:
        key = (entry["date"], entry["title"])
        entry["total_chunks"] = grouped[key]

    return memories, manifest_entries


def _build_memory_records(
    memories: Sequence[Dict[str, Any]],
) -> List[Dict[str, Any]]:
    """Materialize Chroma upsert records for the memory scope."""
    records: List[Dict[str, Any]] = []
    for entry in memories:
        title = entry.get("title", "")
        heading = entry.get("heading", "")
        body = entry.get("body", "")
        document = f"{title}\n{heading}\n{body}".strip()
        records.append(
            {
                "id": f"memory-{entry.get('memory_id', '')}",
                "document": document,
                "metadata": {
                    "memory_id": entry.get("memory_id", ""),
                    "date": entry.get("date", ""),
                    "title": title,
                    "heading": heading,
                    "chunk_idx": int(entry.get("chunk_idx", 0)),
                    "total_chunks": int(entry.get("total_chunks", 1)),
                },
            }
        )
    return records


def _load_user_instruction_records(repo_hash: str) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    """Read the canonical instruction corpus without masking corrupt source data."""
    if not repo_hash:
        return [], []
    home = Path(os.environ.get("HOME") or os.environ.get("USERPROFILE") or Path.home())
    source = home / ".gwt" / "projects" / repo_hash / "project-state" / "user-instructions.json"
    try:
        source_stat = source.stat()
    except FileNotFoundError:
        return [], []
    try:
        content = source.read_bytes()
        instructions = json.loads(content, parse_constant=_reject_non_json_constant)
    except (OSError, UnicodeDecodeError, ValueError) as error:
        raise ValueError(f"invalid user instruction corpus: {source}: {error}") from error
    if not isinstance(instructions, list):
        raise ValueError(f"user instruction corpus must be a JSON array: {source}")

    records: List[Dict[str, Any]] = []
    seen = set()
    for instruction in instructions:
        if (
            not isinstance(instruction, dict)
            or any(not isinstance(instruction.get(field), str) for field in (
                "id", "created_at", "original", "summary", "answer", "kind"
            ))
            or not instruction["id"]
            or instruction["id"] in seen
            or instruction["kind"] not in {"standing", "one_off", "question"}
            or not isinstance(instruction.get("actions"), list)
            or any(not isinstance(action, str) for action in instruction["actions"])
            or not isinstance(instruction.get("issue_numbers"), list)
            or any(type(number) is not int or number < 0 for number in instruction["issue_numbers"])
            or "superseded_by" not in instruction
            or (instruction["superseded_by"] is not None and not isinstance(instruction["superseded_by"], str))
        ):
            raise ValueError(f"invalid record in user instruction corpus: {source}")
        seen.add(instruction["id"])
        title = instruction["summary"]
        date = instruction["created_at"][:10]
        metadata = {field: instruction[field] for field in (
            "created_at", "original", "summary", "answer", "kind"
        )}
        metadata.update({
            "source": "user_instruction",
            "instruction_id": instruction["id"],
            "date": date,
            "title": title,
            "heading": f"## {date} — {title}",
            "actions": json.dumps(instruction["actions"], ensure_ascii=False),
            "issue_numbers": json.dumps(instruction["issue_numbers"]),
            "superseded_by": instruction["superseded_by"] or "",
            "status": "superseded" if instruction["superseded_by"] else "active",
        })
        records.append({
            "id": f"user-instruction-{instruction['id']}",
            "document": "\n".join([
                instruction["original"], title, instruction["answer"], *instruction["actions"]
            ]),
            "metadata": metadata,
        })
    # Empty arrays contribute no documents; omitting them from the manifest
    # keeps the existing source-count health check valid. Future additions
    # are still discovered by reading the corpus on every indexing pass.
    entries = [{
        "path": str(source), "mtime": int(source_stat.st_mtime),
        "size": len(content), "content_hash": hashlib.sha256(content).hexdigest(),
    }] if records else []
    return records, entries


def action_index_memory_v2(
    project_root: str,
    repo_hash: str,
    worktree_hash: Optional[str],
    mode: str = "full",
    db_root: Optional[Path] = None,
    qos: str = "interactive",
) -> dict:
    """Index work notes and saved instructions by document difference."""
    del worktree_hash
    memories, entries = _load_memory_documents(project_root, repo_hash)
    instructions, instruction_entries = _load_user_instruction_records(repo_hash)
    entries.extend(instruction_entries)
    return _index_repo_records_v2(
        repo_hash, "memory", _build_memory_records(memories) + instructions,
        entries, mode, db_root, project_root, qos,
    )


def _report_fields(value: Any, required: set[str], optional: set[str] = frozenset()) -> None:
    if not isinstance(value, dict) or not required <= value.keys() <= required | optional:
        raise ValueError("invalid versioned PM report fields")


def _report_json_object(pairs: list[tuple[str, Any]]) -> dict:
    value = {}
    for key, item in pairs:
        if key in value:
            raise ValueError("duplicate PM report JSON field")
        value[key] = item
    return value


def _validate_report_summary(summary: Any) -> None:
    _report_fields(summary, {"result"}, {"impact", "owner", "next_action", "decision"})
    values = [summary["result"]]
    values.extend(summary[field] for field in ("impact", "owner", "next_action") if summary.get(field) is not None)
    decision = summary.get("decision")
    if decision is not None:
        _report_fields(decision, {"question", "recommendation", "reason", "options"})
        if not isinstance(decision["options"], list) or not 2 <= len(decision["options"]) <= 4:
            raise ValueError("invalid PM report decision options")
        values.extend([decision["question"], decision["recommendation"], decision["reason"], *decision["options"]])
    if any(not isinstance(value, str) or not value.strip() or len(value) > 240
           or any(ord(char) < 32 or 127 <= ord(char) < 160 or char in "\u2028\u2029" for char in value) for value in values):
        raise ValueError("invalid PM report summary")


def _validate_report_text(value: Any) -> None:
    if not isinstance(value.get("details"), str) or not isinstance(value.get("refs", []), list) or any(
        not isinstance(ref, str) or not ref.strip() or len(ref.encode("utf-8")) > 2048
        or any(ord(char) < 32 or 127 <= ord(char) < 160 or char in "\u2028\u2029" for char in ref)
        for ref in value.get("refs", [])
    ):
        raise ValueError("invalid PM report details or refs")
    _validate_report_summary(value.get("summary"))


def _report_submission_size(submission: dict) -> int:
    """Measure validated input as Rust's compact typed JSON, without changing it."""
    def summary(value: dict) -> dict:
        return {**dict.fromkeys(("impact", "owner", "next_action", "decision")), **value}

    def timestamp(value: Optional[str]) -> Optional[str]:
        if value is None:
            return None
        seconds, nanoseconds = _parse_rfc3339_instant(value)
        epoch = datetime.datetime(1970, 1, 1, tzinfo=datetime.timezone.utc)
        instant = epoch + datetime.timedelta(seconds=seconds)
        base = instant.isoformat(timespec="seconds").removesuffix("+00:00")
        # Chrono's Serde serializer uses UTC Z and AutoSi (0/3/6/9 digits).
        if nanoseconds == 0:
            return base + "Z"
        digits = 3 if nanoseconds % 1_000_000 == 0 else 6 if nanoseconds % 1_000 == 0 else 9
        return base + "." + f"{nanoseconds:09d}"[:digits] + "Z"

    wire = {**submission, "events": [],
            "digest": summary(submission["digest"]) if submission.get("digest") is not None else None}
    for event in submission["events"]:
        action = event["state"].get("action")
        state = {**event["state"], "milestone_id": event["state"].get("milestone_id"),
                 "action": {**action, "deadline": timestamp(action.get("deadline"))} if action is not None else None}
        wire["events"].append({
            **event, "state": state, "summary": summary(event["summary"]),
            "refs": event.get("refs", []), "observed_at": timestamp(event.get("observed_at")),
        })
    return len(json.dumps(wire, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode("utf-8"))


class _ReportDigestMismatch(ValueError):
    """A version 2 journal line whose payload no longer matches its digest."""


def _versioned_report_cards(envelope: Any, requests: set[str]) -> list[dict]:
    """Check the journal wire and project saved cards, without rerunning posting policy."""
    _report_fields(envelope, {"journal_schema", "payload", "payload_sha256"})
    payload = envelope["payload"]
    if (type(envelope["journal_schema"]) is not int or envelope["journal_schema"] != 2
            or not isinstance(payload, str) or not isinstance(envelope["payload_sha256"], str)):
        raise ValueError("invalid or unsupported PM report journal envelope")
    if hashlib.sha256(payload.encode("utf-8")).hexdigest() != envelope["payload_sha256"]:
        raise _ReportDigestMismatch("PM report journal payload does not match its digest")
    transaction = json.loads(payload, parse_constant=_reject_non_json_constant, object_pairs_hook=_report_json_object)
    _report_fields(transaction, {"submission", "receipt"})
    submission, receipt = transaction["submission"], transaction["receipt"]
    _report_fields(submission, {"schema_version", "request_id", "events"}, {"digest"})
    _report_fields(receipt, {"schema_version", "request_id", "created_at", "decisions", "reports"})
    request_id = submission["request_id"]
    if (type(submission["schema_version"]) is not int or submission["schema_version"] != 1
            or type(receipt["schema_version"]) is not int or receipt["schema_version"] != 1
            or not isinstance(request_id, str) or not re.fullmatch(r"[A-Za-z0-9_.:/-]{1,128}", request_id)
            or receipt["request_id"] != request_id or request_id in requests
            or not isinstance(receipt["created_at"], str)):
        raise ValueError("invalid PM report submission or receipt identity")
    _parse_rfc3339_instant(receipt["created_at"])
    events, decisions, cards = submission["events"], receipt["decisions"], receipt["reports"]
    if (not isinstance(events, list) or not 1 <= len(events) <= 32
            or not isinstance(decisions, list) or len(decisions) != len(events) or not isinstance(cards, list)):
        raise ValueError("invalid PM report transaction lists")
    if submission.get("digest") is not None:
        _validate_report_summary(submission["digest"])
    event_keys, referenced = set(), set()
    for event, decision in zip(events, decisions):
        _report_fields(event, {"episode_id", "event_id", "expected_revision", "kind", "state", "summary", "details"}, {"refs", "observed_at"})
        _report_fields(decision, {"episode_id", "event_id", "revision", "reason", "report_id"})
        key = event["episode_id"], event["event_id"]
        if (any(not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9_.:/-]{1,128}", value) for value in key)
                or key in event_keys or key != (decision["episode_id"], decision["event_id"])
                or type(event["expected_revision"]) is not int or not 0 <= event["expected_revision"] < (1 << 53) - 1
                or type(decision["revision"]) is not int or not 1 <= decision["revision"] <= (1 << 53) - 1
                or event["kind"] not in ("progress", "decision", "blocker")
                or decision["reason"] not in ("unchanged", "immediate", "first", "changed", "resolved", "recurrence")
                or decision["revision"] != event["expected_revision"] + int(decision["reason"] != "unchanged")):
            raise ValueError("invalid PM report event or decision")
        event_keys.add(key)
        state = event["state"]
        _report_fields(state, {"status", "severity", "impact"}, {"action", "milestone_id"})
        if (state["status"] not in ("active", "waiting", "completed", "resolved", "unknown")
                or state["severity"] not in ("routine", "important", "fatal", "blackout", "needs_human", "stale_unknown")
                or state["impact"] not in ("none", "local", "project", "service", "data_loss")):
            raise ValueError("invalid PM report material state")
        action = state.get("action")
        if action is not None:
            _report_fields(action, {"id", "kind"}, {"deadline"})
            if action["kind"] not in ("monitor", "retry", "respond", "decide", "intervene"):
                raise ValueError("invalid PM report action")
            if action.get("deadline") is not None:
                if not isinstance(action["deadline"], str):
                    raise ValueError("invalid PM report action deadline")
                _parse_rfc3339_instant(action["deadline"])
        for identity in (state.get("milestone_id"), action["id"] if action else None):
            if identity is not None and (not isinstance(identity, str) or not re.fullmatch(r"[A-Za-z0-9_.:/-]{1,128}", identity)):
                raise ValueError("invalid PM report material identity")
        if event.get("observed_at") is not None:
            if not isinstance(event["observed_at"], str):
                raise ValueError("invalid PM report observation timestamp")
            _parse_rfc3339_instant(event["observed_at"])
        _validate_report_text(event)
        if len(event["details"].encode("utf-8")) > 64 * 1024 or len(event.get("refs", [])) > 16:
            raise ValueError("PM report event exceeds details or refs limit")
        report_id = decision["report_id"]
        if (decision["reason"] == "unchanged") != (report_id is None):
            raise ValueError("invalid suppressed PM report decision")
        if report_id is not None:
            if not isinstance(report_id, str) or not report_id:
                raise ValueError("invalid PM report reference")
            referenced.add(report_id)
    if _report_submission_size(submission) > 256 * 1024:
        raise ValueError("PM report submission exceeds 256 KiB")
    card_ids = set()
    for card in cards:
        _report_fields(card, {"id", "kind", "body", "created_at", "structured"}, {"question"})
        if (not isinstance(card["id"], str) or not card["id"] or card["id"] in card_ids
                or card["kind"] not in ("progress", "decision", "blocker") or card.get("question") is not None
                or card["created_at"] != receipt["created_at"]):
            raise ValueError("invalid versioned PM report card")
        card_ids.add(card["id"])
        _report_fields(card["structured"], {"summary", "details", "refs"})
        _validate_report_text(card["structured"])
    if card_ids != referenced:
        raise ValueError("PM report receipt references do not match saved cards")
    requests.add(request_id)
    return cards


def _report_event_keys(payload: str) -> Optional[List[tuple]]:
    """Event identities of a skipped payload, or None when it cannot be decoded."""
    try:
        events = json.loads(payload)["submission"]["events"]
        keys = [(event["episode_id"], event["event_id"]) for event in events]
    except (ValueError, TypeError, KeyError):
        return None
    if not all(isinstance(value, str) for key in keys for value in key):
        return None
    return keys


def _load_report_records(repo_hash: str) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    """Read posted Reports and instruction-backed Q&A for this project only."""
    records, entries, _ = _read_report_records(repo_hash)
    return records, entries


def _read_report_records(
    repo_hash: str,
) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]], List[Dict[str, Any]]]:
    """Read posted Reports and instruction-backed Q&A for this project only.

    Peer-message projections are not PM report posts and are outside this
    corpus. Reject incomplete/corrupt ledgers before changing the active index.

    Issue #8612 (ruling 54 (a), as the Rust reader does for #8602): a version 2
    line whose payload no longer matches its digest is skipped, and so is a
    later line that cannot replay without it. Both are returned with their line
    numbers as the third value and warned on stderr; their bytes stay in place.
    """
    if not repo_hash:
        return [], [], []
    source = _gwt_home() / "projects" / repo_hash / "project-state" / "pm-reports.jsonl"
    reports = []
    entries = []
    unreadable: List[Dict[str, Any]] = []
    try:
        content = source.read_bytes()
    except FileNotFoundError:
        pass
    except OSError as error:
        raise ValueError(f"invalid PM report corpus: {source}: {error}") from error
    else:
        try:
            text = content.decode("utf-8")
            if text and not text.endswith("\n"):
                raise ValueError("incomplete PM report record (missing newline)")
            seen = set()
            requests = set()
            # The revision each event reached through replayed lines, and the
            # skipped line an event traces back to (the Rust reader's replay).
            revisions: Dict[tuple, int] = {}
            tainted: Dict[tuple, int] = {}
            undecoded_skip: Optional[int] = None
            for number, line in enumerate(text.split("\n"), 1):
                if not line.strip():
                    continue
                row = json.loads(line, parse_constant=_reject_non_json_constant, object_pairs_hook=_report_json_object)
                if isinstance(row, dict) and "journal_schema" in row:
                    try:
                        cards = _versioned_report_cards(row, requests)
                    except _ReportDigestMismatch:
                        keys = _report_event_keys(row["payload"])
                        if keys is None:
                            undecoded_skip = undecoded_skip or number
                        else:
                            for key in keys:
                                tainted.setdefault(key, number)
                        unreadable.append({"line": number, "reason": "digest_mismatch"})
                        continue
                    transaction = json.loads(row["payload"])
                    pairs = list(zip(transaction["submission"]["events"], transaction["receipt"]["decisions"]))
                    keys = [(event["episode_id"], event["event_id"]) for event, _ in pairs]
                    if any(event["expected_revision"] != revisions.get(key, 0)
                           for (event, _), key in zip(pairs, keys)):
                        origins = [tainted[key] for key in keys if key in tainted]
                        origin = min(origins) if origins else undecoded_skip
                        # A stale line that builds on no skipped line keeps the
                        # reader's existing behaviour.
                        if origin is not None:
                            requests.discard(transaction["submission"]["request_id"])
                            for key in keys:
                                tainted.setdefault(key, origin)
                            unreadable.append({
                                "line": number, "reason": "depends_on_unreadable", "depends_on": origin,
                            })
                            continue
                    for (_, decision), key in zip(pairs, keys):
                        if decision["reason"] != "unchanged":
                            revisions[key] = decision["revision"]
                else:
                    cards = [row]
                for report in cards:
                    if (
                        not isinstance(report, dict)
                        or any(not isinstance(report.get(field), str) for field in (
                            "id", "kind", "body", "created_at"
                        ))
                        or not report["id"] or report["id"] in seen
                        or report["kind"] not in ("progress", "decision", "blocker", "qa")
                        or (report.get("question") is not None and not isinstance(report["question"], str))
                    ):
                        raise ValueError("invalid PM report record")
                    if datetime.datetime.fromisoformat(report["created_at"].replace("Z", "+00:00")).tzinfo is None:
                        raise ValueError("PM report timestamp requires timezone")
                    structured = report.get("structured")
                    detail_text = ""
                    if structured is not None:
                        _report_fields(structured, {"summary", "details", "refs"})
                        _validate_report_text(structured)
                        detail_text = "\n".join([structured["details"], *structured["refs"]])
                    seen.add(report["id"])
                    report["source"] = "pm_report"
                    report["detail_document"] = detail_text
                    report["issue_numbers"] = sorted({
                        int(number) for prefix, number in re.findall(
                            r"((?<!\w)(?:PR|pull\s+request)\s*#|(?<!\w)#|/issues/)([1-9]\d*)\b",
                            f"{report.get('question') or ''}\n{report['body']}\n{detail_text}",
                            flags=re.IGNORECASE,
                        ) if prefix.lower() in {"#", "/issues/"}
                    })
                    reports.append(report)
            entries.append({
                "path": str(source), "mtime": int(source.stat().st_mtime),
                "size": len(content), "content_hash": hashlib.sha256(content).hexdigest(),
            })
        except (OSError, UnicodeDecodeError, ValueError) as error:
            raise ValueError(f"invalid PM report corpus: {source}: {error}") from error
        if unreadable:
            print(
                "Warning: PM report journal lines were skipped as unreadable: "
                f"{[entry['line'] for entry in unreadable]} ({source}); their bytes are preserved",
                file=sys.stderr,
            )

    instructions, instruction_entries = _load_user_instruction_records(repo_hash)
    entries.extend(instruction_entries)
    for instruction in instructions:
        meta = instruction["metadata"]
        reports.append({
            "id": meta["instruction_id"], "source": "user_instruction", "kind": "qa",
            "created_at": meta["created_at"], "question": meta["summary"], "body": meta["answer"],
            "issue_numbers": json.loads(meta["issue_numbers"]),
            "instruction_document": instruction["document"],
        })
    records = []
    for report in reports:
        question, body = report.get("question") or "", report["body"]
        records.append({
            "id": f"report-{report['source']}-{report['id']}",
            "document": "\n".join([
                report["kind"], report["created_at"], question, body,
                " ".join(f"#{number}" for number in report["issue_numbers"]),
                report.get("instruction_document", ""),
            ] + ([report["detail_document"]] if report.get("detail_document") else [])),
            "metadata": {
                "report_id": report["id"], "source": report["source"],
                "kind": report["kind"], "report_type": "qa" if report["kind"] == "qa" else "digest",
                "created_at": report["created_at"], "question": question, "body": body,
                "title": question or next(iter(body.splitlines()), "")[:160],
                "issue_numbers": json.dumps(report["issue_numbers"]),
            },
        })
    entries.sort(key=lambda entry: entry["path"])
    return records, entries, unreadable


def action_index_reports_v2(
    repo_hash: str,
    project_root: Optional[str],
    mode: str = "full",
    db_root: Optional[Path] = None,
    qos: str = "interactive",
) -> dict:
    """Index one document per posted report using the shared document diff."""
    records, entries, unreadable = _read_report_records(repo_hash)
    result = _index_repo_records_v2(
        repo_hash, "reports", records, entries, mode, db_root, project_root, qos,
    )
    if isinstance(result, dict):
        result["unreadable_lines"] = unreadable
    return result


def _extract_discussion_field(body: str, field: str) -> str:
    match = re.search(rf"(?m)^{re.escape(field)}:[ \t]*([^\r\n]*)", body)
    return match.group(1).strip() if match else ""


def _split_discussion_csv(value: str) -> List[str]:
    if not value:
        return []
    return [part.strip() for part in value.split(",") if part.strip()]


def _parse_related_specs(value: str) -> List[str]:
    specs: List[str] = []
    for raw in _split_discussion_csv(value):
        cleaned = raw.strip()
        if cleaned.startswith("#"):
            cleaned = cleaned[1:]
        if cleaned.lower().startswith("spec-"):
            cleaned = cleaned[5:]
        if cleaned:
            specs.append(cleaned)
    return specs


def _load_discussion_documents(
    project_root: str,
    repo_hash: str = "",
) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    """Load the discussion log into discussion chunks.

    The source is the machine-local home work-notes file when present,
    otherwise the legacy repo-local ``.gwt/work/discussions.md`` (SPEC-3214).
    A file that cannot be read raises ``ValueError``.
    """
    source_path = _work_notes_source_path(project_root, repo_hash, "discussions.md")
    if not source_path.is_file():
        return [], []

    # An unreadable log is not an empty one: returning no records would delete
    # every indexed entry.
    try:
        content = source_path.read_text(encoding="utf-8")
        stat = source_path.stat()
    except (OSError, UnicodeDecodeError) as error:
        raise ValueError(f"invalid discussion corpus: {source_path}: {error}") from error
    manifest_entries = [
        {
            # The manifest key switches to the absolute home path after the
            # SPEC-3214 migration so the source change triggers one re-index.
            "path": str(source_path),
            "mtime": int(stat.st_mtime),
            "size": int(stat.st_size),
        }
    ]

    chunks = _chunk_spec_content(content)
    if not chunks:
        return [], manifest_entries

    discussions: List[Dict[str, Any]] = []
    grouped: Dict[tuple[str, str], int] = {}
    for chunk in chunks:
        heading = chunk["heading"]
        body = chunk["body"]
        if not heading.startswith("## "):
            continue

        date, title = _parse_memory_heading(heading)
        key = (date, title)
        chunk_idx = grouped.get(key, 0)
        grouped[key] = chunk_idx + 1
        digest_input = f"{heading}\n{body}".encode("utf-8")
        discussion_id = hashlib.sha1(digest_input).hexdigest()[:12]
        discussions.append(
            {
                "discussion_id": discussion_id,
                "date": date,
                "title": title,
                "status": _extract_discussion_field(body, "Status"),
                "topics": _split_discussion_csv(_extract_discussion_field(body, "Topics")),
                "related_specs": _parse_related_specs(
                    _extract_discussion_field(body, "Related SPECs")
                ),
                "related_works": _split_discussion_csv(
                    _extract_discussion_field(body, "Related Works")
                ),
                "promoted_to": _split_discussion_csv(
                    _extract_discussion_field(body, "Promoted To")
                ),
                "heading": heading,
                "body": body,
                "chunk_idx": chunk_idx,
                "total_chunks": 0,
            }
        )

    for entry in discussions:
        key = (entry["date"], entry["title"])
        entry["total_chunks"] = grouped[key]

    return discussions, manifest_entries


def _build_discussion_records(
    discussions: Sequence[Dict[str, Any]],
) -> List[Dict[str, Any]]:
    """Materialize Chroma upsert records for the discussions scope."""
    records: List[Dict[str, Any]] = []
    for entry in discussions:
        title = entry.get("title", "")
        heading = entry.get("heading", "")
        body = entry.get("body", "")
        document = f"{title}\n{heading}\n{body}".strip()
        records.append(
            {
                "id": f"discussion-{entry.get('discussion_id', '')}",
                "document": document,
                "metadata": {
                    "discussion_id": entry.get("discussion_id", ""),
                    "date": entry.get("date", ""),
                    "title": title,
                    "status": entry.get("status", ""),
                    "topics": ",".join(entry.get("topics", [])),
                    "related_specs": ",".join(entry.get("related_specs", [])),
                    "related_works": ",".join(entry.get("related_works", [])),
                    "promoted_to": ",".join(entry.get("promoted_to", [])),
                    "heading": heading,
                    "chunk_idx": int(entry.get("chunk_idx", 0)),
                    "total_chunks": int(entry.get("total_chunks", 1)),
                },
            }
        )
    return records


def _store_answers_a_search(store: Path, scope: str) -> bool:
    """Whether a store still loads its vectors. Waits out a passing lock."""
    for last in (False, False, True):
        client = None
        try:
            client, collection = _open_chroma_collection(store, _scope_collection_name(scope))
            if collection.count():
                vector = collection.get(limit=1, include=["embeddings"])["embeddings"][0]
                collection.query(query_embeddings=[[float(value) for value in vector]], n_results=1)
            return True
        except IndexStorePathError:
            return True  # No new store would fare better in this place.
        except Exception:
            if client is None:
                _forget_failed_chroma_store(store)
            if last:
                return False
        finally:
            if client is not None:
                _close_chroma_client(client)
        time.sleep(0.5)
    return False


def _new_store_works(db_path: Path, scope: str) -> bool:
    """Whether the fault is in one store, and not in Chroma, the disk or the memory."""
    trial = db_path.with_name(f".{db_path.name}.trial-{os.getpid()}-{time.time_ns()}")
    try:
        client, collection = _make_chroma_collection(trial, _scope_collection_name(scope))
        try:
            collection.upsert(ids=["trial"], embeddings=[[1.0, 0.0]], documents=["trial"])
        finally:
            _close_chroma_client(client)
        return _store_answers_a_search(trial, scope)
    except Exception:
        return False
    finally:
        shutil.rmtree(trial, ignore_errors=True)


# A store that is unreadable again so soon after it was made new has a fault that
# another new one would have too.
STORE_RESET_REST_SECONDS = 24 * 60 * 60


def _heal_repo_store(repo_hash: str, scope: str, db_root: Optional[Path]) -> str:
    """Empty a repo-scoped store that no search can read any more.

    An incremental update can only add to such a store, so it failed the same
    way for ever. Everything in it is made again from its source. Returns
    "readable", "emptied", or "unreadable" for a store that had to stay.
    """
    db_path = resolve_db_path(repo_hash, None, scope, db_root=db_root)
    store = resolve_active_store(db_path)
    if not (store / "chroma.sqlite3").is_file():
        return "readable"
    emptied_at = db_path.with_name(f".{db_path.name}.emptied")
    with acquire_lock(db_path, exclusive=True):
        if _store_answers_a_search(store, scope):
            return "readable"
        with contextlib.suppress(OSError):
            if 0 <= time.time() - emptied_at.stat().st_mtime < STORE_RESET_REST_SECONDS:
                return "unreadable"
        if not _new_store_works(db_path, scope):
            return "unreadable"
        emptied_at.write_text("", encoding="utf-8")
        # Windows refuses to delete the files until the last reader let go.
        deadline = time.monotonic() + 5
        while True:
            _reset_chroma_store(store)
            if all(child.name == LOCK_FILENAME for child in store.iterdir()):
                return "emptied"
            if time.monotonic() >= deadline:
                return "unreadable"
            time.sleep(0.2)


def _index_repo_records_v2(
    repo_hash: str,
    scope: str,
    records: List[Dict[str, Any]],
    new_entries: List[Dict[str, Any]],
    mode: str,
    db_root: Optional[Path],
    project_root: Optional[str],
    qos: str,
) -> dict:
    """Apply document differences, to a new store if the old one is unreadable.

    The update itself reads no vectors when nothing changed, so it can succeed
    on a store that no search can use. That is looked at after it, too.
    """
    arguments = (repo_hash, scope, records, new_entries, mode, db_root, project_root, qos)
    if mode != "incremental":
        return _update_repo_records_v2(*arguments)
    try:
        result = _update_repo_records_v2(*arguments)
    except Exception:
        if _heal_repo_store(repo_hash, scope, db_root) != "emptied":
            raise
        return _update_repo_records_v2(*arguments)
    if result.get("yielded"):
        return result
    state = _heal_repo_store(repo_hash, scope, db_root)
    if state == "emptied":
        return _update_repo_records_v2(*arguments)
    if state == "unreadable" and result.get("ok"):
        return {"ok": False, "scope": scope, "error_code": "BUILD_VERIFY_FAILED",
                "error": f"no search can read the {scope} index", "retryable": True}
    return result


def _update_repo_records_v2(
    repo_hash: str,
    scope: str,
    records: List[Dict[str, Any]],
    new_entries: List[Dict[str, Any]],
    mode: str,
    db_root: Optional[Path],
    project_root: Optional[str],
    qos: str,
) -> dict:
    """Apply document differences and publish only a verified source count."""
    db_path = resolve_db_path(repo_hash, None, scope, db_root=db_root)
    by_id = {record["id"]: record for record in records}
    expected_count = len(by_id)
    emit_progress({
        "phase": "indexing", "scope": scope, "mode": mode,
        "done": 0, "total": expected_count,
    })

    def commit_metadata():
        write_manifest(db_path, scope=scope, entries=new_entries)
        _write_scope_meta(
            repo_hash, None, scope, db_root,
            updates={
                "last_repair_at": _now_utc().isoformat(),
                "document_count": expected_count,
                "source_document_count": expected_count,
                "source_project_root": project_root,
            },
        )

    build_store, staging = _full_build_store(db_path, mode)
    with acquire_lock(staging if staging is not None else db_path, exclusive=True):
        make_collection = (
            _make_chroma_collection if mode == "incremental"
            else _make_chroma_collection_repairing
        )
        client, collection = make_collection(build_store, _scope_collection_name(scope))
        try:
            diff = compute_manifest_diff(read_manifest(db_path, scope), new_entries)
            emit_progress({
                "phase": "diff", "scope": scope,
                **{key: len(value) for key, value in diff.items()},
            })
            existing_by_id = {}
            if mode == "incremental":
                existing = collection.get(include=["documents", "metadatas"])
                existing_by_id = {
                    record_id: (document, metadata)
                    for record_id, document, metadata in zip(
                        existing["ids"], existing["documents"], existing["metadatas"]
                    )
                }
                removed = sorted(set(existing_by_id) - set(by_id))
                if removed:
                    collection.delete(ids=removed)
            changed = [
                record for record_id, record in by_id.items()
                if existing_by_id.get(record_id) != (record["document"], record["metadata"])
            ]
            checkpoint_batch = 1 if qos == "background" else 100
            for offset in range(0, len(changed), checkpoint_batch):
                batch = changed[offset:offset + checkpoint_batch]
                batch_started = time.monotonic()
                collection.upsert(
                    ids=[record["id"] for record in batch],
                    documents=[record["document"] for record in batch],
                    metadatas=[record["metadata"] for record in batch],
                )
                embedded = offset + len(batch)
                done = expected_count - len(changed) + embedded
                _write_heavy_progress(
                    _heavy_target_stem(repo_hash, scope), done, expected_count,
                    len(batch), int((time.monotonic() - batch_started) * 1000),
                )
                emit_progress({"phase": "indexing", "scope": scope, "mode": mode,
                               "done": done, "total": expected_count})
                if (embedded < len(changed) and qos == "background"
                        and _pending_higher_priority("background")):
                    emit_progress({"phase": "yielded", "scope": scope,
                                   "staged": done, "total": expected_count})
                    return {"ok": True, "scope": scope, "yielded": True,
                            "budget_exhausted": _refresh_budget_exhausted(),
                            "resumable": staging is None,
                            "indexed": embedded, "total": expected_count}
            actual_count = int(collection.count())
            if actual_count != expected_count:
                raise ValueError(
                    f"{scope} count {actual_count} != source count {expected_count}"
                )
            if staging is None:
                commit_metadata()
        except Exception as error:
            return {
                "ok": False, "scope": scope, "error_code": "BUILD_VERIFY_FAILED",
                "error": f"failed to verify {scope} build: {error}", "retryable": True,
            }
        finally:
            _close_chroma_client(client)

    publish_error = _finish_full_build(
        db_path, staging, scope, expected_count=expected_count,
        after_publish=commit_metadata,
    )
    if publish_error is not None:
        return publish_error
    indexed = len(changed)
    emit_progress({
        "phase": "complete", "scope": scope, "mode": mode,
        "indexed": indexed, "total": expected_count,
    })
    return {
        "ok": True, "scope": scope, "indexed": indexed,
        "document_count": expected_count, "source_document_count": expected_count,
    }


def action_index_discussions_v2(
    project_root: str,
    repo_hash: str,
    worktree_hash: Optional[str],
    mode: str = "full",
    db_root: Optional[Path] = None,
    qos: str = "interactive",
) -> dict:
    """Index the discussion log into its repo-scoped store."""
    del worktree_hash
    discussions, entries = _load_discussion_documents(project_root, repo_hash)
    return _index_repo_records_v2(
        repo_hash, "discussions", _build_discussion_records(discussions),
        entries, mode, db_root, project_root, qos,
    )


def _gwt_home() -> Path:
    return Path(os.environ.get("HOME") or os.environ.get("USERPROFILE") or Path.home()) / ".gwt"


def _board_coordination_roots(repo_hash: str, project_root: Optional[str]) -> List[Path]:
    roots = [_gwt_home() / "projects" / repo_hash / "coordination"]
    if project_root:
        legacy = Path(project_root) / ".gwt" / "coordination"
        if legacy not in roots:
            roots.append(legacy)
    return roots


def _load_board_segment_events(segment_path: Path) -> List[Dict[str, Any]]:
    entries: List[Dict[str, Any]] = []
    try:
        lines = segment_path.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return entries
    for line in lines:
        raw = line.strip()
        if not raw:
            continue
        try:
            payload = json.loads(raw)
        except json.JSONDecodeError:
            continue
        entry = payload.get("entry")
        if isinstance(entry, dict):
            entries.append(entry)
    return entries


def _load_board_documents(
    repo_hash: str,
    project_root: Optional[str],
) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    """Load Board entries from repo-scoped segmented coordination history."""
    for coordination_root in _board_coordination_roots(repo_hash, project_root):
        manifest_path = coordination_root / "events.manifest.json"
        segments_root = coordination_root / "events"
        if not manifest_path.is_file() or not segments_root.is_dir():
            continue
        try:
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            continue
        docs: List[Dict[str, Any]] = []
        manifest_entries: List[Dict[str, Any]] = []
        for segment in manifest.get("segments", []):
            if not isinstance(segment, dict):
                continue
            file_name = str(segment.get("file", "")).strip()
            if not file_name:
                continue
            segment_path = segments_root / file_name
            if not segment_path.is_file():
                continue
            try:
                stat = segment_path.stat()
            except OSError:
                continue
            manifest_entries.append(
                {
                    "path": f"coordination/events/{file_name}",
                    "mtime": int(stat.st_mtime),
                    "size": int(stat.st_size),
                }
            )
            for entry in _load_board_segment_events(segment_path):
                if "entry_id" not in entry and entry.get("id"):
                    entry["entry_id"] = entry.get("id")
                docs.append(entry)
        docs.sort(key=lambda entry: entry.get("created_at", ""))
        return _without_question_threads(docs), manifest_entries

    return [], []


def _without_question_threads(entries: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Leave out what stands in a question to another person.

    Whether an agent may read it depends on what the person agreed to, which can
    change at any time; `pm.team_question` knows and an index does not.
    """
    held = {entry.get("id") for entry in entries if entry.get("person_question")}
    more = held
    while more:
        more = {entry.get("id") for entry in entries if entry.get("parent_id") in more} - held
        held |= more
    return [entry for entry in entries if entry.get("id") not in held]


def _board_entry_document(entry: Dict[str, Any]) -> str:
    parts = [
        str(entry.get("title") or ""),
        str(entry.get("title_summary") or ""),
        str(entry.get("kind") or ""),
        str(entry.get("body") or ""),
        " ".join(str(value) for value in entry.get("related_topics") or []),
        " ".join(str(value) for value in entry.get("related_owners") or []),
        str(entry.get("author") or ""),
        str(entry.get("origin_branch") or ""),
    ]
    return "\n".join(part for part in parts if part).strip()


def _build_board_records(entries: Sequence[Dict[str, Any]]) -> List[Dict[str, Any]]:
    records: List[Dict[str, Any]] = []
    for entry in entries:
        entry_id = str(entry.get("id") or "").strip()
        if not entry_id:
            continue
        body = str(entry.get("body") or "")
        records.append(
            {
                "id": entry_id,
                "document": _board_entry_document(entry),
                "metadata": {
                    "entry_id": entry_id,
                    "kind": str(entry.get("kind") or ""),
                    "author": str(entry.get("author") or ""),
                    # Only a titled post changes, so the others keep their vectors.
                    **({"title": str(entry["title"])} if entry.get("title") else {}),
                    "title_summary": str(entry.get("title_summary") or ""),
                    "body_preview": body[:500],
                    "created_at": str(entry.get("created_at") or ""),
                    "updated_at": str(entry.get("updated_at") or ""),
                    "origin_branch": str(entry.get("origin_branch") or ""),
                    "origin_session_id": str(entry.get("origin_session_id") or ""),
                    "audience": ",".join(str(value) for value in entry.get("audience") or []),
                    "related_topics": ",".join(str(value) for value in entry.get("related_topics") or []),
                    "related_owners": ",".join(str(value) for value in entry.get("related_owners") or []),
                },
            }
        )
    return records


def action_index_board_v2(
    repo_hash: str,
    project_root: Optional[str],
    mode: str = "full",
    db_root: Optional[Path] = None,
    qos: str = "interactive",
) -> dict:
    """Index Board coordination history into the repo-scoped board store."""
    entries, manifest = _load_board_documents(repo_hash, project_root)
    return _index_repo_records_v2(
        repo_hash, "board", _build_board_records(entries),
        manifest, mode, db_root, project_root, qos,
    )


def _work_project_state_dir(repo_hash: str) -> Path:
    return _gwt_home() / "projects" / repo_hash / "project-state"


_KNOWN_WORK_EVENT_KINDS = {
    "start",
    "claim",
    "update",
    "blocked",
    "handoff",
    "resume",
    "split",
    "merge",
    "pr",
    "pause",
    "done",
    "discard",
    "backfill",
}
_WORK_EVENT_OPTIONAL_STRING_FIELDS = {
    "title",
    "intent",
    "summary",
    "progress_summary",
    "owner",
    "next_action",
    "agent_session_id",
    "agent_id",
    "display_name",
    "board_entry_id",
    "related_work_item_id",
}
_WORK_EVENT_CONTAINER_FIELDS = {
    "branch",
    "worktree_path",
    "pr_number",
    "pr_url",
    "pr_state",
}
_RFC3339_INSTANT_RE = re.compile(
    r"^(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}:\d{2})(?:\.(\d{1,9}))?(Z|[+-]\d{2}:\d{2})$"
)


def _parse_rfc3339_instant(value: str) -> tuple[int, int]:
    match = _RFC3339_INSTANT_RE.fullmatch(value)
    if match is None:
        raise ValueError("invalid RFC 3339 timestamp")
    date, time, fraction, offset = match.groups()
    parsed = datetime.datetime.fromisoformat(
        f"{date}T{time}{'+00:00' if offset == 'Z' else offset}"
    )
    if parsed.tzinfo is None:
        raise ValueError("timezone required")
    utc = parsed.astimezone(datetime.timezone.utc)
    epoch = datetime.datetime(1970, 1, 1, tzinfo=datetime.timezone.utc)
    delta = utc - epoch
    seconds = delta.days * 86_400 + delta.seconds
    nanoseconds = int((fraction or "0").ljust(9, "0"))
    return seconds, nanoseconds


def _validate_work_event_schema(event: Any, source: Path) -> bool:
    """Validate the current compatible WorkEvent surface.

    Additive top-level fields remain future-compatible. Unknown event kinds
    validate all current fields but return ``False`` so the fallback leaves
    their immutable source bytes untouched and skips projection.
    """
    if not isinstance(event, dict):
        raise ValueError(f"Work event shard must contain a JSON object: {source}")
    for field in ("id", "work_item_id", "kind", "updated_at"):
        if not isinstance(event.get(field), str):
            raise ValueError(
                f"Work event shard field {field!r} must be a string: {source}"
            )
    try:
        _parse_rfc3339_instant(event["updated_at"])
    except ValueError as error:
        raise ValueError(f"Work event shard has invalid updated_at: {source}") from error

    for field in _WORK_EVENT_OPTIONAL_STRING_FIELDS:
        value = event.get(field)
        if value is not None and not isinstance(value, str):
            raise ValueError(
                f"Work event shard field {field!r} must be a string or null: {source}"
            )
    status = event.get("status_category")
    if status is not None and status not in {
        "active",
        "idle",
        "blocked",
        "done",
        "unknown",
    }:
        raise ValueError(f"Work event shard has invalid status_category: {source}")
    container = event.get("execution_container")
    if container is not None:
        if not isinstance(container, dict) or not set(container).issubset(
            _WORK_EVENT_CONTAINER_FIELDS
        ):
            raise ValueError(
                f"Work event shard has invalid execution_container: {source}"
            )
        for field in ("branch", "worktree_path", "pr_url", "pr_state"):
            value = container.get(field)
            if value is not None and not isinstance(value, str):
                raise ValueError(
                    f"Work event shard execution_container.{field} is invalid: {source}"
                )
        pr_number = container.get("pr_number")
        if pr_number is not None and (
            isinstance(pr_number, bool)
            or not isinstance(pr_number, int)
            or pr_number < 0
            or pr_number > (1 << 64) - 1
        ):
            raise ValueError(
                f"Work event shard execution_container.pr_number is invalid: {source}"
            )
    return event["kind"] in _KNOWN_WORK_EVENT_KINDS


def _is_ignorable_work_event_store_entry(path: Path) -> bool:
    """A writer's own temporary file or a file manager's marker."""
    if path.name not in (".DS_Store", "Thumbs.db") and re.fullmatch(
        r"\.[0-9a-f]{64}\.jsonl\.create-.+", path.name
    ) is None:
        return False
    try:
        return stat.S_ISREG(path.lstat().st_mode)
    except OSError:
        return False


def _reject_non_json_constant(value: str) -> None:
    raise ValueError(f"non-standard JSON constant {value}")


def _read_work_event_shard(path: Path) -> Optional[str]:
    if re.fullmatch(r"[0-9a-f]{64}\.jsonl", path.name) is None:
        raise ValueError(f"invalid Work event shard filename or file type: {path}")
    try:
        is_regular_file = stat.S_ISREG(path.lstat().st_mode)
    except OSError as error:
        raise ValueError(f"failed to inspect Work event shard: {path}") from error
    if not is_regular_file:
        raise ValueError(f"invalid Work event shard filename or file type: {path}")
    try:
        content = path.read_bytes()
    except OSError as error:
        raise ValueError(f"failed to read Work event shard: {path}") from error
    if not content.endswith(b"\n") or content.count(b"\n") != 1:
        raise ValueError(
            f"Work event shard must contain exactly one newline-terminated event: {path}"
        )
    payload = content[:-1]
    try:
        text = payload.decode("utf-8")
        event = json.loads(text, parse_constant=_reject_non_json_constant)
    except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
        raise ValueError(f"invalid Work event shard JSON: {path}") from error
    known = _validate_work_event_schema(event, path)
    expected = hashlib.sha256(event["id"].encode("utf-8")).hexdigest() + ".jsonl"
    if path.name != expected:
        raise ValueError(f"Work event shard filename does not match payload id: {path}")
    return text if known else None


def _work_event_shard_store_exists(shard_dir: Path) -> bool:
    # Missing managed parents are the ordinary first-run/no-source case. Walk
    # root-first so a symlinked `.gwt` is still rejected even when its target
    # does not happen to contain `work/` yet.
    for managed_parent in (shard_dir.parent.parent, shard_dir.parent):
        try:
            managed_parent_mode = managed_parent.lstat().st_mode
        except FileNotFoundError:
            return False
        except OSError as error:
            raise ValueError(
                f"failed to inspect Work event shard store parent: {managed_parent}"
            ) from error
        if not stat.S_ISDIR(managed_parent_mode):
            raise ValueError(
                "Work event shard store parent must be a real directory: "
                f"{managed_parent}"
            )
    try:
        shard_dir_mode = shard_dir.lstat().st_mode
    except FileNotFoundError:
        return False
    except OSError as error:
        raise ValueError(
            f"failed to inspect Work event shard store: {shard_dir}"
        ) from error
    if not stat.S_ISDIR(shard_dir_mode):
        raise ValueError(
            f"Work event shard store must be a real directory: {shard_dir}"
        )
    return True


def _enumerate_work_event_shards(shard_dir: Path) -> List[Path]:
    """Return compatible flat and canonical two-hex-bucket shard paths.

    W-33 flat shards remain immutable read inputs. New W-33b shards live at
    ``<digest[:2]>/<digest>.jsonl``. Any other entry makes discovery
    incomplete and therefore fails closed before index publication.
    """
    try:
        entries = sorted(shard_dir.iterdir())
    except OSError as error:
        raise ValueError(
            f"failed to enumerate Work event shards: {shard_dir}"
        ) from error

    shards: List[Path] = []
    for entry in entries:
        if _is_ignorable_work_event_store_entry(entry):
            continue
        try:
            mode = entry.lstat().st_mode
        except OSError as error:
            raise ValueError(f"failed to inspect Work event shard: {entry}") from error

        if stat.S_ISREG(mode):
            if re.fullmatch(r"[0-9a-f]{64}\.jsonl", entry.name) is None:
                raise ValueError(
                    f"invalid Work event shard filename or file type: {entry}"
                )
            shards.append(entry)
            continue

        if not stat.S_ISDIR(mode) or re.fullmatch(r"[0-9a-f]{2}", entry.name) is None:
            raise ValueError(
                f"invalid Work event shard bucket name or file type: {entry}"
            )

        try:
            bucket_entries = sorted(entry.iterdir())
        except OSError as error:
            raise ValueError(
                f"failed to enumerate Work event shard bucket: {entry}"
            ) from error
        for shard in bucket_entries:
            if _is_ignorable_work_event_store_entry(shard):
                continue
            try:
                shard_mode = shard.lstat().st_mode
            except OSError as error:
                raise ValueError(
                    f"failed to inspect Work event shard: {shard}"
                ) from error
            match = re.fullmatch(r"([0-9a-f]{64})\.jsonl", shard.name)
            if (
                not stat.S_ISREG(shard_mode)
                or match is None
                or match.group(1)[:2] != entry.name
            ):
                raise ValueError(
                    f"invalid Work event shard bucket, filename, or file type: {shard}"
                )
            shards.append(shard)
    return shards


def _fold_work_events_into_items(
    items_by_id: Dict[str, Dict[str, Any]],
    order: List[str],
    content: str,
) -> None:
    """Fold raw ``work-events.jsonl`` / ``events.jsonl`` lines into Work items.

    Mirrors the minimal subset of the Rust ``WorkItemsProjection`` fold needed
    for search documents: title/intent/summary/owner take the last non-empty
    value, status follows the latest event, execution containers accumulate,
    and board/related references are collected. The fold is order-tolerant —
    events are sorted by ``updated_at`` before applying — so it can absorb
    git union-merge artifacts and duplicate lines (dedup by event id).
    """
    events: List[Dict[str, Any]] = []
    for line in content.splitlines():
        raw = line.strip()
        if not raw:
            continue
        try:
            event = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if (
            isinstance(event, dict)
            and event.get("work_item_id")
            and event.get("kind") in _KNOWN_WORK_EVENT_KINDS
        ):
            events.append(event)

    seen_event_ids: set = set()
    for item in items_by_id.values():
        for ev in item.get("events", []):
            ev_id = ev.get("id") if isinstance(ev, dict) else None
            if ev_id:
                seen_event_ids.add(ev_id)

    def updated_at_key(event: Dict[str, Any]) -> tuple[int, Any]:
        value = str(event.get("updated_at") or "")
        try:
            return (0, _parse_rfc3339_instant(value))
        except (ValueError, OverflowError):
            # Legacy JSONL is intentionally tolerant; keep malformed legacy
            # timestamps in a deterministic compatibility bucket.
            return (1, value)

    events.sort(key=updated_at_key)
    for event in events:
        event_id = event.get("id")
        if event_id and event_id in seen_event_ids:
            continue
        if event_id:
            seen_event_ids.add(event_id)
        work_id = str(event.get("work_item_id") or "").strip()
        if not work_id:
            continue
        item = items_by_id.get(work_id)
        if item is None:
            title = event.get("title") or event.get("intent") or work_id
            item = {
                "id": work_id,
                "title": str(title or work_id),
                "intent": event.get("intent") or "",
                "summary": event.get("summary") or "",
                "status_category": "",
                "owner": event.get("owner") or "",
                "execution_containers": [],
                "board_refs": [],
                "related_work_item_ids": [],
                "discarded": False,
                "events": [],
            }
            items_by_id[work_id] = item
            order.append(work_id)

        for field in ("title", "intent", "summary", "owner"):
            value = event.get(field)
            if isinstance(value, str) and value.strip():
                item[field] = value
        status = event.get("status_category")
        if isinstance(status, str) and status.strip():
            item["status_category"] = status
        elif event.get("kind") == "done":
            item["status_category"] = "done"
        if event.get("kind") == "discard":
            item["discarded"] = True
        container = event.get("execution_container")
        if isinstance(container, dict):
            item.setdefault("execution_containers", []).append(container)
        board_entry_id = event.get("board_entry_id")
        if isinstance(board_entry_id, str) and board_entry_id.strip():
            item.setdefault("board_refs", []).append(board_entry_id)
        related = event.get("related_work_item_id")
        if isinstance(related, str) and related.strip():
            item.setdefault("related_work_item_ids", []).append(related)


def _apply_work_items_overlay(
    projection_path: Path, overlay_path: Path, works: List[Dict[str, Any]]
) -> List[Dict[str, Any]]:
    """Fold the Work updates a host appended beside ``works.json`` (Issue #8121).

    A record names the SHA-256 of the projection bytes it extends; any other
    record belongs to a projection that has been replaced since.
    """
    try:
        overlay = overlay_path.read_bytes()
    except OSError:
        return works
    end = overlay.rfind(b"\n")
    if end < 0:
        return works
    try:
        base = hashlib.sha256(projection_path.read_bytes()).hexdigest()
    except OSError:
        return works
    for line in overlay[: end + 1].splitlines():
        if not line.strip():
            continue
        try:
            record = json.loads(line)
        except (json.JSONDecodeError, UnicodeDecodeError):
            return works
        if not isinstance(record, dict) or record.get("base") != base:
            continue
        upserts = [
            item
            for item in record.get("upserts", [])
            if isinstance(item, dict) and str(item.get("id") or "").strip()
        ]
        positions = record.get("positions", [])
        replaced = {item["id"] for item in upserts}
        works = [item for item in works if item.get("id") not in replaced]
        for index, item in enumerate(upserts):
            position = positions[index] if index < len(positions) else len(works)
            if not isinstance(position, int):
                position = len(works)
            works.insert(min(position, len(works)), item)
    return works


def _load_work_documents(
    repo_hash: str,
    project_root: Optional[str],
) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    """Load Work items from the home-scoped projection (primary) or event logs.

    Primary path: the home projection JSON written by the Rust Work surface
    (``~/.gwt/projects/<repo_hash>/project-state/works.json``; the legacy name
    ``work_items.json`` is also accepted). When that file is absent, fall back
    to folding ``project-state/work-events.jsonl`` and the repo-local
    ``<project_root>/.gwt/work/events.jsonl`` into items, mirroring the Rust
    projection build.

    ALL works are returned, including completed and discarded ones — finding a
    Work done a month ago is the whole point of the scope (SPEC-2359 US-80).

    Returns ``(works, manifest_entries)`` where ``manifest_entries`` describes
    each source file's mtime/size so incremental rebuilds can detect changes.
    """
    state_dir = _work_project_state_dir(repo_hash)
    manifest_entries: List[Dict[str, Any]] = []

    projection_path: Optional[Path] = None
    for name in ("works.json", "work_items.json"):
        candidate = state_dir / name
        if candidate.is_file():
            projection_path = candidate
            break

    if projection_path is not None:
        try:
            payload = json.loads(projection_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError, UnicodeDecodeError):
            payload = None
        if isinstance(payload, dict):
            works = [
                item
                for item in payload.get("work_items", [])
                if isinstance(item, dict) and str(item.get("id") or "").strip()
            ]
            overlay_path = projection_path.with_suffix(".overlay.jsonl")
            works = _apply_work_items_overlay(projection_path, overlay_path, works)
            for path in (projection_path, overlay_path):
                try:
                    path_stat = path.stat()
                    manifest_entries.append(
                        {
                            "path": f"project-state/{path.name}",
                            "mtime": int(path_stat.st_mtime),
                            "size": int(path_stat.st_size),
                        }
                    )
                except OSError:
                    pass
            return works, manifest_entries

    # Fallback: validate/discover every event source, then fold one globally
    # ordered stream so source enumeration does not decide event order.
    items_by_id: Dict[str, Dict[str, Any]] = {}
    order: List[str] = []
    event_sources: List[tuple[Path, str, bool]] = [
        (state_dir / "work-events.jsonl", "project-state/work-events.jsonl", False)
    ]
    if project_root:
        repo_work_dir = Path(project_root) / ".gwt" / "work"
        event_sources.append(
            (
                repo_work_dir / "events.jsonl",
                ".gwt/work/events.jsonl",
                False,
            )
        )
        shard_dir = repo_work_dir / "events"
        if _work_event_shard_store_exists(shard_dir):
            for shard in _enumerate_work_event_shards(shard_dir):
                path_label = shard.relative_to(Path(project_root)).as_posix()
                event_sources.append(
                    (shard, path_label, True)
                )

    event_contents: List[str] = []
    for source, path_label, is_shard in event_sources:
        if not source.is_file():
            if is_shard:
                raise ValueError(
                    f"invalid Work event shard filename or file type: {source}"
                )
            continue
        if is_shard:
            content = _read_work_event_shard(source)
        else:
            try:
                content = source.read_text(encoding="utf-8", errors="replace")
            except OSError:
                continue
        if content is not None:
            event_contents.append(content)
        try:
            source_stat = source.stat()
        except OSError:
            continue
        manifest_entries.append(
            {
                "path": path_label,
                "mtime": int(source_stat.st_mtime),
                "size": int(source_stat.st_size),
            }
        )

    _fold_work_events_into_items(items_by_id, order, "\n".join(event_contents))

    works = [items_by_id[work_id] for work_id in order]
    return works, manifest_entries


def _work_entry_document(work: Dict[str, Any]) -> str:
    """Join the non-empty searchable fields of a Work into one document string.

    Includes title, intent, summary, owner, the branch name(s) of every
    execution container, and the linked PR / Issue identifiers (PR numbers /
    URLs from execution containers, plus board / related-work references).
    """
    parts: List[str] = [
        str(work.get("title") or ""),
        str(work.get("intent") or ""),
        str(work.get("summary") or ""),
        str(work.get("owner") or ""),
    ]
    for container in work.get("execution_containers") or []:
        if not isinstance(container, dict):
            continue
        branch = container.get("branch")
        if isinstance(branch, str) and branch.strip():
            parts.append(branch)
        pr_number = container.get("pr_number")
        if pr_number is not None:
            parts.append(f"#{pr_number}")
        pr_url = container.get("pr_url")
        if isinstance(pr_url, str) and pr_url.strip():
            parts.append(pr_url)
    for ref in work.get("board_refs") or []:
        if isinstance(ref, str) and ref.strip():
            parts.append(ref)
    for ref in work.get("related_work_item_ids") or []:
        if isinstance(ref, str) and ref.strip():
            parts.append(ref)
    return "\n".join(part for part in parts if part).strip()


def _work_branches(work: Dict[str, Any]) -> List[str]:
    branches: List[str] = []
    for container in work.get("execution_containers") or []:
        if not isinstance(container, dict):
            continue
        branch = container.get("branch")
        if isinstance(branch, str) and branch.strip() and branch not in branches:
            branches.append(branch)
    return branches


def _work_pr_numbers(work: Dict[str, Any]) -> List[str]:
    prs: List[str] = []
    for container in work.get("execution_containers") or []:
        if not isinstance(container, dict):
            continue
        pr_number = container.get("pr_number")
        if pr_number is not None:
            value = str(pr_number)
            if value not in prs:
                prs.append(value)
    return prs


def _build_work_records(works: Sequence[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Materialize Chroma upsert records for the works scope.

    The metadata carries the contract fields the Rust ``work_result()`` reads:
    ``work_id`` (required), ``title``, ``intent``, ``status``.
    """
    records: List[Dict[str, Any]] = []
    for work in works:
        work_id = str(work.get("id") or "").strip()
        if not work_id:
            continue
        status = str(work.get("status_category") or "")
        if work.get("discarded"):
            status = "discarded"
        records.append(
            {
                "id": f"work-{work_id}",
                "document": _work_entry_document(work),
                "metadata": {
                    "work_id": work_id,
                    "title": str(work.get("title") or ""),
                    "intent": str(work.get("intent") or ""),
                    "status": status,
                    "owner": str(work.get("owner") or ""),
                    "branches": ",".join(_work_branches(work)),
                    "pr_numbers": ",".join(_work_pr_numbers(work)),
                },
            }
        )
    return records


def action_index_works_v2(
    project_root: Optional[str],
    repo_hash: str,
    worktree_hash: Optional[str],
    mode: str = "full",
    db_root: Optional[Path] = None,
    qos: str = "interactive",
) -> dict:
    """Index every past Work, including completed and discarded items."""
    del worktree_hash
    works, entries = _load_work_documents(repo_hash, project_root)
    entries.sort(key=lambda entry: entry["path"])
    return _index_repo_records_v2(
        repo_hash, "works", _build_work_records(works),
        entries, mode, db_root, project_root, qos,
    )


def _format_memory_results(
    items: List[Dict[str, Any]], n_results: int = 10
) -> List[Dict[str, Any]]:
    """Collapse work-note chunks while preserving individual instructions."""
    formatted: List[Dict[str, Any]] = []
    seen: set = set()
    for it in items:
        meta = it.get("metadata") or {}
        date = meta.get("date", "")
        title = meta.get("title", "")
        is_instruction = meta.get("source") == "user_instruction"
        key = ("user_instruction", meta.get("instruction_id")) if is_instruction else (date, title)
        if key in seen:
            continue
        seen.add(key)
        formatted.append(
            _attach_match_fields(
                {
                    "date": date,
                    "title": title,
                    "heading": meta.get("heading", ""),
                    "chunk_idx": int(meta.get("chunk_idx", 0)),
                    "distance": _wire_distance(it.get("distance")),
                    "excerpt": _match_excerpt(it, FULL_NOTE_LIMIT),
                },
                it,
            )
        )
        if is_instruction:
            formatted[-1].update({field: meta.get(field, "") for field in (
                "source", "instruction_id", "created_at", "original", "summary", "answer", "kind", "status"
            )})
            formatted[-1].update({
                "actions": json.loads(meta.get("actions", "[]")),
                "issue_numbers": json.loads(meta.get("issue_numbers", "[]")),
                "superseded_by": meta.get("superseded_by") or None,
            })
        if len(formatted) >= n_results:
            break
    return formatted


def _format_discussion_results(
    items: List[Dict[str, Any]], n_results: int = 10
) -> List[Dict[str, Any]]:
    """Collapse chunked discussion results so each dated title appears once."""
    formatted: List[Dict[str, Any]] = []
    seen: set = set()
    for it in items:
        meta = it.get("metadata") or {}
        date = meta.get("date", "")
        title = meta.get("title", "")
        key = (date, title)
        if key in seen:
            continue
        seen.add(key)
        formatted.append(
            _attach_match_fields(
                {
                    "discussion_id": meta.get("discussion_id", it.get("id", "")),
                    "date": date,
                    "title": title,
                    "status": meta.get("status", ""),
                    "topics": _split_csv_meta(meta.get("topics", "")),
                    "related_specs": _split_csv_meta(meta.get("related_specs", "")),
                    "related_works": _split_csv_meta(meta.get("related_works", "")),
                    "promoted_to": _split_csv_meta(meta.get("promoted_to", "")),
                    "heading": meta.get("heading", ""),
                    "chunk_idx": int(meta.get("chunk_idx", 0)),
                    "distance": _wire_distance(it.get("distance")),
                    "excerpt": _match_excerpt(it, FULL_NOTE_LIMIT),
                },
                it,
            )
        )
        if len(formatted) >= n_results:
            break
    return formatted


def _build_spec_records(specs: Sequence[Dict[str, Any]]) -> List[Dict[str, Any]]:
    records: List[Dict[str, Any]] = []
    for spec in specs:
        chunks = _chunk_spec_content(spec.get("content", ""))
        if not chunks:
            chunks = [{"heading": "(empty)", "body": ""}]
        total_chunks = len(chunks)
        for idx, chunk in enumerate(chunks):
            document = f"{spec.get('title', '')}\n{chunk['heading']}\n{chunk['body']}"
            records.append(
                {
                    "id": f"spec-{spec.get('spec_id', '')}:chunk-{idx}",
                    "document": document,
                    "metadata": {
                        "record_kind": "spec",
                        "spec_id": spec.get("spec_id", ""),
                        "title": spec.get("title", ""),
                        "status": spec.get("status", ""),
                        "dir_name": spec.get("dir_name", ""),
                        "chunk_idx": idx,
                        "total_chunks": total_chunks,
                        "chunk_heading": chunk["heading"],
                    },
                }
            )
    return records


def _delete_spec_records(collection, spec_ids: Sequence[str]) -> None:
    if not spec_ids:
        return
    targets = {str(spec_id) for spec_id in spec_ids}
    try:
        existing = collection.get()
    except Exception:
        return

    ids = existing.get("ids") or []
    metadatas = existing.get("metadatas") or []
    to_delete: List[str] = []
    for idx, record_id in enumerate(ids):
        meta = metadatas[idx] if idx < len(metadatas) else {}
        spec_id = str((meta or {}).get("spec_id", ""))
        if not spec_id and record_id.startswith("spec-"):
            spec_id = record_id[5:].split(":chunk-", 1)[0]
        if spec_id in targets:
            to_delete.append(record_id)
    if to_delete:
        try:
            collection.delete(ids=to_delete)
        except Exception:
            pass


def _safe_collection_count(collection) -> int:
    try:
        return int(collection.count())
    except Exception:
        return 0


def _scope_meta_path(
    repo_hash: str,
    worktree_hash: Optional[str],
    scope: str,
    db_root: Optional[Path] = None,
) -> Path:
    if scope == "specs":
        return resolve_db_path(repo_hash, None, "specs", db_root=db_root) / META_FILENAME
    if scope == "memory":
        return resolve_db_path(repo_hash, None, "memory", db_root=db_root) / META_FILENAME
    if scope == "discussions":
        return resolve_db_path(repo_hash, None, "discussions", db_root=db_root) / META_FILENAME
    if scope == "board":
        return resolve_db_path(repo_hash, None, "board", db_root=db_root) / META_FILENAME
    if scope == "works":
        return resolve_db_path(repo_hash, None, "works", db_root=db_root) / META_FILENAME
    if scope == "reports":
        return resolve_db_path(repo_hash, None, "reports", db_root=db_root) / META_FILENAME
    if scope in WORKTREE_SCOPED:
        worktree_dir = resolve_db_path(repo_hash, worktree_hash, scope, db_root=db_root).parent
        return worktree_dir / META_FILENAME
    raise ValueError(f"scope meta unsupported for {scope}")


def _read_scope_meta_blob(
    repo_hash: str,
    worktree_hash: Optional[str],
    scope: str,
    db_root: Optional[Path] = None,
) -> Dict[str, Any]:
    meta_path = _scope_meta_path(repo_hash, worktree_hash, scope, db_root=db_root)
    if not meta_path.is_file():
        return {"schema_version": INDEX_SCHEMA_VERSION, "scopes": {}}
    try:
        payload = json.loads(meta_path.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError, ValueError, UnicodeDecodeError):
        return {"schema_version": INDEX_SCHEMA_VERSION, "scopes": {}}
    if not isinstance(payload, dict):
        return {"schema_version": INDEX_SCHEMA_VERSION, "scopes": {}}
    scopes = payload.get("scopes")
    if not isinstance(scopes, dict):
        payload["scopes"] = {}
    payload.setdefault("schema_version", INDEX_SCHEMA_VERSION)
    return payload


def _read_scope_meta(
    repo_hash: str,
    worktree_hash: Optional[str],
    scope: str,
    db_root: Optional[Path] = None,
) -> Dict[str, Any]:
    payload = _read_scope_meta_blob(repo_hash, worktree_hash, scope, db_root=db_root)
    scopes = payload.get("scopes") or {}
    scope_payload = scopes.get(scope, {})
    return scope_payload if isinstance(scope_payload, dict) else {}


def _write_scope_meta(
    repo_hash: str,
    worktree_hash: Optional[str],
    scope: str,
    db_root: Optional[Path] = None,
    updates: Optional[Dict[str, Any]] = None,
) -> None:
    meta_path = _scope_meta_path(repo_hash, worktree_hash, scope, db_root=db_root)
    payload = _read_scope_meta_blob(repo_hash, worktree_hash, scope, db_root=db_root)
    payload["schema_version"] = INDEX_SCHEMA_VERSION
    scopes = payload.setdefault("scopes", {})
    scope_payload = scopes.get(scope, {})
    if not isinstance(scope_payload, dict):
        scope_payload = {}
    if updates:
        scope_payload.update(updates)
    scopes[scope] = scope_payload
    meta_path.parent.mkdir(parents=True, exist_ok=True)
    meta_path.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8"
    )


def _scope_collection_name(scope: str) -> str:
    return {
        "files": V2_FILES_CODE_COLLECTION,
        "files-docs": V2_FILES_DOCS_COLLECTION,
        "specs": V2_SPECS_COLLECTION,
        "issues": V2_ISSUES_COLLECTION,
        "memory": V2_MEMORY_COLLECTION,
        "discussions": V2_DISCUSSIONS_COLLECTION,
        "board": V2_BOARD_COLLECTION,
        "works": V2_WORKS_COLLECTION,
        "reports": V2_REPORTS_COLLECTION,
    }[scope]


def _legacy_residue_detected(
    repo_hash: str,
    worktree_hash: Optional[str],
    db_root: Optional[Path] = None,
) -> bool:
    if not worktree_hash:
        return False
    worktree_root = resolve_db_path(repo_hash, worktree_hash, "files", db_root=db_root).parent
    return worktree_root.joinpath("specs").exists() or worktree_root.joinpath("manifest-specs.json").exists()


def _close_chroma_client(client) -> None:
    if _SEARCH_WORKER_READ_CLIENTS is not None and any(
        cached[1] is client for cached in _SEARCH_WORKER_READ_CLIENTS.values()
    ):
        return
    try:
        client.close()
    except Exception:
        pass


def _scope_document_count(
    db_path: Path, scope: str,
    verified_issue_records: Optional[Dict[str, Dict[str, Any]]] = None,
    proven_issue_ids: frozenset = frozenset(),
) -> tuple[bool, int]:
    try:
        # Acquiring the scope lock creates its directory; a status probe must not.
        if not db_path.is_dir():
            return False, 0
        with _scope_read_lock(db_path):
            store = resolve_active_store(db_path)
            if (scope not in ("issues", "specs") or _active_issue_members(db_path) is None):
                if not (store / "chroma.sqlite3").exists():
                    return False, 0
            return True, _layered_document_count(
                db_path, scope, verified_issue_records, proven_issue_ids)
    except Exception:
        return False, 0


def _layered_document_count(
    db_path: Path, scope: str,
    verified_issue_records: Optional[Dict[str, Dict[str, Any]]] = None,
    proven_issue_ids: frozenset = frozenset(),
) -> int:
    """Documents visible through the active layers. Caller holds a lock.

    `proven_issue_ids` are record addresses whose payload the running build has
    already verified. Nothing rewrites a record under its address, so they only
    have to be there still; every other member is read and verified.
    """
    members = _active_issue_members(db_path) if scope in ("issues", "specs") else None
    if members is not None:
        client, collection = _open_chroma_collection(_issue_record_pool(db_path), V2_ISSUES_COLLECTION)
        try:
            unproven = {logical_id: record_id for logical_id, record_id in members.items()
                        if record_id not in proven_issue_ids}
            verified = (_verified_issue_members(collection, unproven) if proven_issue_ids
                        else _verified_active_issue_members(db_path, collection, members))
            if verified_issue_records is not None:
                verified_issue_records.update(verified)
            if len(verified) != len(unproven) or not _file_members_exist(
                    collection, sorted(proven_issue_ids.intersection(members.values()))):
                raise ValueError("missing Issue generation member")
            return len(members)
        finally:
            _close_chroma_client(client)
    total = 0
    for store, hidden in _active_store_layers(db_path):
        client, collection = _open_chroma_collection(store, _scope_collection_name(scope))
        try:
            count = int(collection.count())
            if count:
                # count() only reads metadata: a broken HNSW segment can still
                # report the expected size. Exercise the query reader with a
                # stored vector so health matches search without loading E5.
                sample = collection.get(limit=1, include=["embeddings"])
                vectors = E5EmbeddingFunction._native_finite_query_vectors(sample["embeddings"])
                if len(vectors) != 1:
                    raise ValueError("missing scope health probe vector")
                collection.query(query_embeddings=vectors, n_results=1, include=[])
            total += count
            if hidden:
                total -= len(collection.get(ids=sorted(hidden), include=[])["ids"])
        finally:
            _close_chroma_client(client)
    return total


def _search_complete_records(
    collection,
    records: Dict[str, Dict[str, Any]],
    query: str,
    query_embedding: Optional[List[float]],
) -> List[Dict[str, Any]]:
    """Return every given record without relying on ANN graph recall."""
    if not records:
        return []
    query_vector = E5EmbeddingFunction._native_finite_query_vectors([
        query_embedding if query_embedding is not None
        else E5EmbeddingFunction().embed_query(query)[0]
    ])[0]
    query_norm = math.hypot(*query_vector)
    if not query_norm or not math.isfinite(query_norm):
        raise ValueError("query vector has invalid norm")
    items: List[Dict[str, Any]] = []
    ids = list(records)
    for start in range(0, len(ids), FILE_INDEX_V2_VECTOR_BATCH):
        batch = ids[start:start + FILE_INDEX_V2_VECTOR_BATCH]
        stored = collection.get(ids=batch, include=["embeddings"])
        if set(stored["ids"]) != set(batch) or stored.get("embeddings") is None:
            raise ValueError("missing record vector")
        vectors = E5EmbeddingFunction._native_finite_query_vectors(stored["embeddings"])
        if len(vectors) != len(batch):
            raise ValueError("missing record vector")
        for record_id, vector in zip(stored["ids"], vectors):
            norm = math.hypot(*vector)
            if len(vector) != len(query_vector) or not norm or not math.isfinite(norm):
                raise ValueError("record vector has invalid dimension or norm")
            distance = 1.0 - math.fsum(
                (left / query_norm) * (right / norm)
                for left, right in zip(query_vector, vector)
            )
            items.append(dict(records[record_id], id=record_id, distance=distance))
    return sorted(items, key=lambda item: item["distance"])


def _closed_issue_numbers(repo_hash: str, scope: str) -> frozenset:
    if scope != "issues":
        return frozenset()
    return frozenset(number for _, number, meta in _load_cached_issue_metadata(repo_hash)
                     if _issue_is_closed(meta.get("state")))


def _query_active_layers(
    db_path: Path,
    scope: str,
    query: str,
    fetch_n: int,
    query_embedding: Optional[List[float]] = None,
    strict_n: int = 0,
    closed_issues: frozenset = frozenset(),
) -> tuple[List[Dict[str, Any]], int]:
    """Query every active layer and merge by distance. Caller holds a lock.

    `closed_issues` are left out even while the index still trails the cache.

    With `strict_n`, records that hold every query term are added even when
    they lie beyond the nearest `fetch_n`, until that many can be shown.

    Base records shadowed by the Issue delta are over-fetched and dropped so
    a changed or deleted Issue never surfaces with its stale base vector.
    """
    items: List[Dict[str, Any]] = []
    extra: List[Dict[str, Any]] = []
    count = 0
    members = _active_issue_members(db_path) if scope in ("issues", "specs") else None
    if members is not None:
        client, collection = _open_chroma_collection(_issue_record_pool(db_path), V2_ISSUES_COLLECTION)
        try:
            verified = _verified_active_issue_members(db_path, collection, members)
            if len(verified) != len(members):
                raise ValueError("missing Issue generation member")
            kind = "spec" if scope == "specs" else "issue"
            eligible = {record_id: record for record_id, record in verified.items()
                        if record["metadata"].get("record_kind") == kind
                        and not (kind == "issue" and record["metadata"].get("number") in closed_issues)}
            if len(eligible) <= fetch_n:
                items = _search_complete_records(collection, eligible, query, query_embedding)
            else:
                # Issue #8112: the verified metadata already selected the
                # kind. Chroma answers `ids` alone in milliseconds; adding
                # `where` to the same ids took seconds per scope.
                items = _search_collection_v2(
                    collection, query, fetch_n, query_embedding=query_embedding,
                    ids=list(eligible),
                )
                if strict_n:
                    missed = _missed_strict_ids(scope, query, items, strict_n, lambda: (
                        dict(record, id=record_id) for record_id, record in eligible.items()))
                    items += _search_collection_v2(
                        collection, query, fetch_n, query_embedding=query_embedding, ids=missed)
            logical_ids = {value: key for key, value in members.items()}
            for item in items:
                item["id"] = logical_ids[item["id"]]
            return items, len(members)
        finally:
            _close_chroma_client(client)
    layers = _active_store_layers(db_path)
    for store, hidden in layers:
        client, collection = _open_chroma_collection(store, _scope_collection_name(scope))
        try:
            count += _safe_collection_count(collection) - len(hidden)
            found = _search_collection_v2(
                collection, query, fetch_n + len(hidden),
                query_embedding=query_embedding, **_scope_record_filter(scope),
            )
            if strict_n:
                missed = _missed_strict_ids(
                    scope, query, [item for item in found if item["id"] not in hidden], strict_n,
                    lambda: _read_collection_records(collection, **_scope_record_filter(scope)))
                extra += _search_collection_v2(
                    collection, query, fetch_n, query_embedding=query_embedding,
                    ids=[record_id for record_id in missed if record_id not in hidden])
        finally:
            _close_chroma_client(client)
        items.extend(item for item in found if item["id"] not in hidden)
    if len(layers) > 1:
        items.sort(key=lambda item: float("inf") if item.get("distance") is None else item["distance"])
        items = items[:fetch_n]
    if extra:
        known = {item["id"] for item in items}
        items += [item for item in extra if item["id"] not in known]
        items.sort(key=lambda item: float("inf") if item.get("distance") is None else item["distance"])
    return items, max(count, 0)


def _scope_status_v2(
    repo_hash: str,
    worktree_hash: Optional[str],
    scope: str,
    db_root: Optional[Path] = None,
) -> Dict[str, Any]:
    if scope == "specs":
        health = _issue_status_v2(repo_hash, db_root=db_root)
        if health.get("reason") == "empty_corpus":
            # An explicitly built empty SPEC corpus remains searchable; the
            # agent auto-build path reports unsynced caches separately.
            health.update(healthy=True, repair_required=False, reason="ready")
        return health
    db_path = resolve_db_path(repo_hash, worktree_hash, scope, db_root=db_root)
    manifest_path = _manifest_path(db_path, scope)
    manifest_entries = read_manifest(db_path, scope=scope)
    manifest_count = len(manifest_entries)
    pointer_corrupt = _active_pointer_corrupt(db_path)
    exists = (resolve_active_store(db_path) / "chroma.sqlite3").exists()
    count_ok, document_count = _scope_document_count(db_path, scope)
    legacy_detected = _legacy_residue_detected(repo_hash, worktree_hash, db_root=db_root)
    scope_meta = _read_scope_meta(repo_hash, worktree_hash, scope, db_root=db_root)
    saved_source_count = scope_meta.get("source_document_count")
    source_document_count = (
        saved_source_count if type(saved_source_count) is int and saved_source_count >= 0 else None
    )
    source_root = scope_meta.get("source_project_root")
    if scope == "specs":
        documents, source_entries = _load_cached_spec_documents(repo_hash)
        if source_entries:
            source_document_count = len({record["id"] for record in _build_spec_records(documents)})
    elif scope == "memory":
        try:
            documents, source_entries = _load_memory_documents(source_root or "", repo_hash)
            instructions, instruction_entries = _load_user_instruction_records(repo_hash)
        except ValueError:
            # A corrupt source must not invalidate the last verified store.
            # Builds and multi-scope search retain strict source validation.
            pass
        else:
            if source_entries or instruction_entries:
                records = _build_memory_records(documents) + instructions
                source_document_count = len({record["id"] for record in records})
    elif scope == "board":
        documents, _ = _load_board_documents(repo_hash, source_root)
        source_document_count = len({record["id"] for record in _build_board_records(documents)})
    elif scope == "discussions":
        try:
            documents, _ = _load_discussion_documents(source_root or "", repo_hash)
        except ValueError:
            # As for memory: keep the last verified count.
            pass
        else:
            source_document_count = len({record["id"] for record in _build_discussion_records(documents)})
    elif scope == "works":
        documents, _ = _load_work_documents(repo_hash, source_root)
        source_document_count = len({record["id"] for record in _build_work_records(documents)})
    elif scope == "reports":
        try:
            records, _ = _load_report_records(repo_hash)
        except ValueError:
            # Preserve the last verified store; indexing and multi-scope
            # freshness checks still validate corrupt source data strictly.
            pass
        else:
            source_document_count = len({record["id"] for record in records})

    reason = "ready"
    healthy = True
    repair_required = False
    source_drift = (
        exists and count_ok and manifest_path.is_file()
        and not pointer_corrupt and not legacy_detected
        and source_document_count is not None and document_count != source_document_count
        and type(saved_source_count) is int and document_count == saved_source_count
    )

    if pointer_corrupt:
        # Phase 70 FR-390: an unreadable active pointer must classify for
        # repair instead of silently reading an arbitrary store.
        reason = "active_pointer_corrupt"
        healthy = False
        repair_required = True
    elif not exists or not count_ok:
        reason = "collection_missing"
        healthy = False
        repair_required = True
    elif not manifest_path.is_file():
        reason = "manifest_missing"
        healthy = False
        repair_required = True
    elif legacy_detected:
        reason = "legacy_residue"
        healthy = False
        repair_required = True
    elif source_document_count is not None and document_count != source_document_count:
        reason = "empty_collection" if document_count == 0 else "count_mismatch"
        healthy = False
        repair_required = not source_drift
    elif source_document_count is None and document_count == 0 and manifest_count > 0:
        reason = "empty_collection"
        healthy = False
        repair_required = True
    elif source_document_count is None and scope in ("specs", "memory") and document_count < manifest_count:
        reason = "count_mismatch"
        healthy = False
        repair_required = True
    elif scope not in ("specs", "memory", "discussions", "board", "works", "reports") and document_count != manifest_count:
        reason = "empty_collection" if document_count == 0 and manifest_count > 0 else "count_mismatch"
        healthy = False
        repair_required = True

    return {
        "exists": exists,
        "healthy": healthy,
        "repair_required": repair_required,
        "document_count": document_count,
        **({"source_document_count": source_document_count} if source_document_count is not None else {}),
        **({"source_drift": True} if source_drift else {}),
        "reason": reason,
        "legacy_residue_detected": legacy_detected,
        "last_repair_at": scope_meta.get("last_repair_at"),
    }


def _read_issue_repair(db_path: Path) -> Dict[str, Any]:
    try:
        payload = json.loads((db_path / "repair.json").read_text(encoding="utf-8"))
        return payload if isinstance(payload, dict) else {}
    except (OSError, ValueError):
        return {}


def _issue_build_failure(db_path: Path, fingerprint: str, mode: str,
                         error_code: str, actual: int, expected: int,
                         error: Optional[str] = None) -> dict:
    payload = {
        "schema_version": 1, "fingerprint": fingerprint, "failures": 1,
        "last_error": error_code, "actual_document_count": actual,
        "expected_document_count": expected, "mode": mode,
    }
    if error_code == "BUILD_INCOMPLETE" and os.environ.get("GWT_INDEX_REFRESH_RUN_ID"):
        payload["refresh_run_id"] = os.environ["GWT_INDEX_REFRESH_RUN_ID"]
    if error:
        payload["error"] = error
    _write_json_atomic(db_path / "repair.json", payload)
    return {"ok": False, "scope": "issues", "error_code": error_code,
            "error": error or f"issues rebuild failed: {error_code} ({actual}/{expected})",
            "repair": payload, "mode": mode}


def _recover_issue_build(db_path: Path) -> bool:
    """Recover an orphan sentinel under the build lock; return whether it is live."""
    if _read_issue_repair(db_path).get("last_error") != "BUILD_INCOMPLETE":
        return False
    try:
        with acquire_lock(db_path / "build", blocking=False):
            # Re-read after locking: never erase a newer build's real failure.
            if _read_issue_repair(db_path).get("last_error") == "BUILD_INCOMPLETE":
                (db_path / "repair.json").unlink(missing_ok=True)
        return False
    except OSError:
        # Contention or an unreadable lock cannot prove the builder died.
        return True


def _issue_status_v2(
    repo_hash: str,
    db_root: Optional[Path] = None,
    source: Optional[Dict[str, Any]] = None,
    check_repair: bool = True,
    verified_issue_records: Optional[Dict[str, Dict[str, Any]]] = None,
    proven_issue_ids: frozenset = frozenset(),
) -> Dict[str, Any]:
    db_path = resolve_db_path(repo_hash, None, "issues", db_root=db_root)
    meta = _read_issue_meta(db_path) or {}
    source = source if source is not None else _issue_cache_source_snapshot(repo_hash)
    exists = (resolve_active_store(db_path) / "chroma.sqlite3").exists() or (
        db_path / META_FILENAME
    ).is_file()
    count_ok, document_count = _scope_document_count(
        db_path, "issues", verified_issue_records, proven_issue_ids)

    reason = "ready"
    healthy = True
    repair_required = False
    # Issue #4132: distinguish a store that contradicts itself (only a rebuild
    # can settle it) from one that is internally consistent and merely trails
    # the Issue cache. Every `issue.create` / `issue.comment` moves the cache
    # ahead of the built index, so treating that drift as corruption made the
    # issues scope unsearchable within minutes of every rebuild.
    source_drift = False

    if not exists or not count_ok:
        reason = "collection_missing"
        healthy = False
        repair_required = True
    elif not meta:
        reason = "metadata_missing"
        healthy = False
        repair_required = True
    elif meta.get("record_layout") != ISSUE_RECORD_LAYOUT:
        reason = "record_layout_changed"
        healthy = False
        repair_required = True
    else:
        indexed_document_count = meta.get("document_count")
        current_source_document_count = source.get("document_count")
        indexed_fingerprint = meta.get("source_cache_fingerprint")
        current_fingerprint = source.get("fingerprint")
        if (
            indexed_document_count is not None
            and document_count != indexed_document_count
        ):
            reason = "count_mismatch"
            healthy = False
            repair_required = True
        elif (
            current_source_document_count is not None
            and document_count != current_source_document_count
        ):
            reason = "count_mismatch"
            healthy = False
            repair_required = True
            source_drift = True
        elif current_fingerprint and indexed_fingerprint != current_fingerprint:
            reason = "source_cache_changed"
            healthy = False
            repair_required = True
            source_drift = True

    if healthy and document_count == 0 and not source.get("all_closed"):
        reason = "empty_corpus"
        healthy = False
        repair_required = True

    status: Dict[str, Any] = {
        "exists": exists,
        "healthy": healthy,
        "repair_required": repair_required,
        "source_drift": source_drift,
        "document_count": document_count,
        "reason": reason,
        "legacy_residue_detected": False,
        "last_repair_at": meta.get("last_full_refresh"),
    }
    if meta:
        status.update(
            {
                "last_full_refresh": meta.get("last_full_refresh"),
                "ttl_minutes": meta.get("ttl_minutes", ISSUE_TTL_MINUTES_DEFAULT),
            }
        )
        if meta.get("source_cache_fingerprint"):
            status["source_cache_fingerprint"] = meta.get("source_cache_fingerprint")
        if "source_document_count" in meta:
            status["source_document_count"] = meta.get("source_document_count")
        if meta.get("source_cache_refresh_at"):
            status["source_cache_refresh_at"] = meta.get("source_cache_refresh_at")
        if reason in ("source_cache_changed", "count_mismatch"):
            status["current_source_cache_fingerprint"] = source.get("fingerprint")
            status["current_source_document_count"] = source.get("document_count")
        last = _parse_iso(meta.get("last_full_refresh", "")) if meta.get("last_full_refresh") else None
        if last is not None:
            age = (_now_utc() - last).total_seconds()
            ttl_secs = meta.get("ttl_minutes", ISSUE_TTL_MINUTES_DEFAULT) * 60
            status["ttl_remaining_seconds"] = max(0, int(ttl_secs - age))
    status["mode"] = meta.get("mode", "full")
    if check_repair:
        _recover_issue_build(db_path)
    repair_state = _read_issue_repair(db_path)
    if repair_state:
        status["repair"] = repair_state
        # A builder can create its sentinel after the recovery probe.
        if check_repair and repair_state.get("last_error") == "BUILD_INCOMPLETE":
            status.update(reason="building", building=True)
        elif check_repair and repair_state.get("fingerprint") == source.get("fingerprint") and repair_state.get("failures", 0):
            status.update(reason="repair_stopped", healthy=False, repair_required=True, source_drift=False)
            status["mode"] = repair_state.get("mode", status["mode"])
    if (db_path / "cancel-requested").exists():
        status.update(reason="cancelled", healthy=False, repair_required=True, source_drift=False)
    return status


def action_index_issues_v2(
    repo_hash: str,
    project_root: str,
    db_root: Optional[Path] = None,
    respect_ttl: bool = False,
    ttl_minutes: int = ISSUE_TTL_MINUTES_DEFAULT,
    qos: str = "interactive",
    mode: str = "full",
    repair: bool = False,
    allow_empty: bool = False,
) -> dict:
    db_path = resolve_db_path(repo_hash, None, "issues", db_root=db_root)
    # Separate from the publication lock so readers keep using the active
    # generation while staging is built. OS ownership ends even on process kill.
    with acquire_lock(db_path / "build"):
        if _read_issue_repair(db_path).get("last_error") == "BUILD_INCOMPLETE":
            (db_path / "repair.json").unlink(missing_ok=True)
        # An explicit repair may have to move the pool's files away.
        with contextlib.nullcontext() if repair else _issue_pool_kept_open(db_path):
            return _index_issues_v2_locked(repo_hash, project_root, db_root, respect_ttl,
                                           ttl_minutes, qos, mode, repair, allow_empty)


def _index_issues_v2_locked(
    repo_hash: str,
    project_root: str,
    db_root: Optional[Path] = None,
    respect_ttl: bool = False,
    ttl_minutes: int = ISSUE_TTL_MINUTES_DEFAULT,
    qos: str = "interactive",
    mode: str = "full",
    repair: bool = False,
    allow_empty: bool = False,
) -> dict:
    """Index GitHub Issues using the v2 layout. Respects TTL on demand.

    Issue #4086 AC-2 / Issue #5431: background builds checkpoint after each
    document and yield while a higher-priority
    claimant (a verification reservation) is pending on the heavy lease and
    leaves a resumable staging continuation; the next run resumes without
    re-embedding staged issues. Progress is published for AC-4.
    """
    db_path = resolve_db_path(repo_hash, None, "issues", db_root=db_root)

    if _unknown_issue_pointer_contract(db_path):
        return {"ok": False, "scope": "issues", "error_code": "INDEX_INCOMPATIBLE",
                "error": "unsupported Issue writer contract; existing generation preserved"}
    if repair:
        for name in ("cancel-requested", "repair.json"):
            (db_path / name).unlink(missing_ok=True)
    if (db_path / "cancel-requested").exists():
        return {"ok": False, "scope": "issues", "error_code": "CANCELLED"}

    source_revision = _issue_source_revision(repo_hash)
    source_content_fingerprint = (
        _legacy_issue_source_snapshot(repo_hash) if source_revision is None else None
    )
    records = _load_issue_records(repo_hash)
    issue_cache_fingerprint = _issue_source_fingerprint(_load_cached_issue_documents(repo_hash))
    if source_revision != _issue_source_revision(repo_hash):
        source_revision = None
    source = {"fingerprint": _record_source_fingerprint(records),
              "document_count": len(records),
              "all_closed": _issue_source_is_all_closed(repo_hash, records),
              "cache_refresh_at": _issue_cache_refresh_meta(repo_hash).get("last_full_refresh")}
    fingerprint = source["fingerprint"]
    previous_failure = _read_issue_repair(db_path)
    if (previous_failure.get("fingerprint") == fingerprint
            and previous_failure.get("failures", 0)):
        return {"ok": False, "scope": "issues", "error_code": "REPAIR_STOPPED",
                "error": "issues rebuild stopped after failure for the same source; use explicit repair",
                "repair": previous_failure, "mode": previous_failure.get("mode", mode)}
    # The build lock excludes other writers for this request. Reuse only the
    # actual hash-verified payloads read by pre-health; status remains fresh
    # outside this request, and publication checks that every member is there.
    preverified: Dict[str, Dict[str, Any]] = {}
    health = _issue_status_v2(repo_hash, db_root=db_root, source=source,
                              verified_issue_records=preverified)
    if respect_ttl and not repair and health.get("healthy"):
        meta = _read_issue_meta(db_path) or {}
        source_acknowledged = (
            meta.get("source_cache_revision") == source_revision if source_revision is not None
            else source_content_fingerprint is not None
            and meta.get("source_content_fingerprint") == source_content_fingerprint
        )
        last = _parse_iso(meta.get("last_full_refresh", ""))
        if last is not None:
            age = (_now_utc() - last).total_seconds()
            if age < ttl_minutes * 60 and source_acknowledged:
                return {"ok": True, "skipped": True, "scope": "issues",
                        "mode": meta.get("mode", "full"),
                        "ttl_remaining_seconds": int(ttl_minutes * 60 - age)}
    if not records and not allow_empty and not source["all_closed"]:
        return _issue_build_failure(db_path, fingerprint, mode, "EMPTY_CORPUS", 0, 0)
    new_entries = [{"path": record["id"],
                    "content_hash": _record_source_fingerprint([record])} for record in records]
    # Record identity includes the complete persisted input (logical ID,
    # document and metadata). The versioned pool fixes the embedding contract.
    members = {entry["path"]: entry["content_hash"] for entry in new_entries}

    def issue_meta() -> Dict[str, Any]:
        return {
            "schema_version": INDEX_SCHEMA_VERSION,
            "record_layout": ISSUE_RECORD_LAYOUT,
            "mode": mode,
            "last_full_refresh": _now_utc().isoformat(),
            "ttl_minutes": ttl_minutes,
            "document_count": len(records),
            "source_cache_fingerprint": source["fingerprint"],
            "issue_cache_fingerprint": issue_cache_fingerprint,
            **({"source_cache_revision": source_revision} if source_revision is not None else {}),
            **({"source_content_fingerprint": source_content_fingerprint}
               if source_content_fingerprint is not None else {}),
            "source_document_count": source["document_count"],
            **({"source_all_closed": True} if source["all_closed"] else {}),
            "source_cache_refresh_at": source.get("cache_refresh_at"),
        }

    old_entries = read_manifest(db_path, scope="issues")
    # Reuse only a self-consistent previous generation; source drift is expected.
    manifest_valid = (
        bool(old_entries)
        and len(old_entries) == health.get("document_count")
        and all(isinstance(entry, dict) and entry.get("path") and entry.get("content_hash")
                for entry in old_entries)
    )
    if repair or not manifest_valid or not (health.get("healthy") or health.get("source_drift")):
        mode = "full"
    # Most cache changes touch nothing that is indexed: a comment, a closed
    # Issue, a body beyond the indexed text, a SPEC section other than spec.md.
    # Pre-health just verified every active record, so only acknowledge the new
    # source.
    # A manifest that disagrees was left by an interrupted publication.
    if (not repair and health.get("healthy") and old_entries == new_entries
            and _active_issue_members(db_path) == members):
        try:
            with acquire_lock(db_path, exclusive=True):
                _write_issue_meta(db_path, issue_meta())
            (db_path / "repair.json").unlink(missing_ok=True)
        except OSError as error:
            # Nothing was built, so no repair stop: the next request tries again.
            return {"ok": False, "scope": "issues", "error_code": "PUBLISH_FAILED",
                    "error": f"failed to acknowledge the Issue source: {error}",
                    "mode": mode, "retryable": True}
        emit_progress({"phase": "complete", "scope": "issues", "mode": mode,
                       "indexed": len(records), "total": len(records)})
        return {"ok": True, "scope": "issues", "unchanged": True, "indexed": len(records),
                "newly_embedded": 0, "vectors_copied": 0, "mode": mode}
    staging_fingerprint = f"{ISSUE_RECORD_PROTOCOL}:{fingerprint}"

    # Persist before staging. The held build lock distinguishes a live build
    # from an orphan left by process death. Normal yield/success clear it.
    _issue_build_failure(db_path, fingerprint, mode, "BUILD_INCOMPLETE", 0, len(records))

    emit_progress(
        {
            "phase": "indexing",
            "scope": "issues",
            "mode": mode,
            "done": 0,
            "total": 0,
        }
    )

    staging = _staging_dir_for(db_path)
    continuation_path = staging / CONTINUATION_FILENAME
    total = len(records)
    heavy_target = _heavy_target_stem(repo_hash, "issues")

    continuation = _read_continuation(continuation_path)
    if continuation is not None and (
        continuation.get("scope") != "issues"
        or continuation.get("fingerprint") != staging_fingerprint
        or repair
    ):
        # The Issue cache moved since the parked build: restart staging.
        continuation = None
    vectors = _IssueVectors()
    if not repair:  # Explicit repair trusts no vector stored earlier.
        vectors.load(resolve_active_store(db_path))
        vectors.load(staging)
    if continuation is None:
        shutil.rmtree(staging, ignore_errors=True)
    staging.mkdir(parents=True, exist_ok=True)

    newly_embedded = 0
    vectors_copied = 0
    yielded = False
    staged_count = 0
    try:
        pool = _issue_record_pool(db_path)
        with acquire_lock(staging, exclusive=True):
            # Never reset a shared pool when open fails: retained generations
            # may still name it. Explicit repair fills missing members below.
            client, collection = _open_issue_pool_for_build(db_path, repair)
            try:
                desired_ids = set(members.values())
                # Explicit repair can replace a broken pool, invalidating all
                # prior reads. Ordinary builds reuse only this request's proof.
                staged_ids = ({record_id: record for record_id, record in preverified.items()
                               if record_id in desired_ids} if not repair else {})
                unknown_members = {logical_id: record_id for logical_id, record_id in members.items()
                                   if record_id not in staged_ids}
                if unknown_members:
                    staged_ids.update(_verified_issue_members(collection, unknown_members))
                pending: List[Dict[str, Any]] = [
                    record for record in records if members[record["id"]] not in staged_ids
                ]
                checkpoint_batch = 1 if qos == "background" else EMBED_CHECKPOINT_BATCH
                _write_heavy_progress(
                    heavy_target, len(staged_ids), total, checkpoint_batch, 0,
                )
                for start in range(0, len(pending), checkpoint_batch):
                    if (db_path / "cancel-requested").exists():
                        return {"ok": False, "scope": "issues", "error_code": "CANCELLED"}
                    batch_records = pending[start : start + checkpoint_batch]
                    batch_started = time.monotonic()
                    embedded = vectors.upsert(collection, batch_records, members)
                    newly_embedded += embedded
                    vectors_copied += len(batch_records) - embedded
                    done = len(staged_ids) + newly_embedded + vectors_copied
                    _write_continuation(
                        continuation_path,
                        scope="issues",
                        fingerprint=staging_fingerprint,
                        done=done,
                        total=total,
                    )
                    _write_heavy_progress(
                        heavy_target,
                        done,
                        total,
                        len(batch_records),
                        int((time.monotonic() - batch_started) * 1000),
                    )
                    emit_progress(
                        {
                            "phase": "indexing",
                            "scope": "issues",
                            "done": done,
                            "total": total,
                        }
                    )
                    if (db_path / "cancel-requested").exists():
                        return {"ok": False, "scope": "issues", "error_code": "CANCELLED"}
                    remaining = len(pending) - (start + len(batch_records))
                    if remaining > 0 and qos == "background" and _pending_higher_priority("background"):
                        yielded = True
                        break
                if not yielded:
                    inserted_members = {record["id"]: members[record["id"]] for record in pending}
                    if inserted_members:
                        staged_ids.update(_verified_issue_members(collection, inserted_members))
                staged_count = len(staged_ids) + (newly_embedded + vectors_copied if yielded else 0)
                if not yielded and staged_count != total:
                    return _issue_build_failure(db_path, fingerprint, mode, "COUNT_MISMATCH", staged_count, total)
            finally:
                _close_chroma_client(client)
            if not yielded:
                vectors.follow(records, members)
            # The list only saves work: a build without it is still complete.
            with contextlib.suppress(OSError):
                vectors.save(staging, None if yielded else desired_ids)
            if not yielded:
                _fsync_file_index_v2_directory(pool)
                for parent in (pool.parent, pool.parent.parent, generations_root(db_path), db_path.parent):
                    _fsync_directory(parent)
    except Exception as error:
        result = _issue_build_failure(db_path, fingerprint, mode, "BUILD_FAILED", staged_count, total)
        result["error"] = str(error)
        return result

    if yielded:
        (db_path / "repair.json").unlink(missing_ok=True)
        emit_progress(
            {
                "phase": "yielded",
                "scope": "issues",
                "staged": staged_count,
                "total": total,
            }
        )
        return {
            "ok": True,
            "scope": "issues",
            "yielded": True,
            "budget_exhausted": _refresh_budget_exhausted(),
            "resumable": True,
            "mode": mode,
            "indexed": staged_count,
            "total": total,
            "newly_embedded": newly_embedded,
            "vectors_copied": vectors_copied,
        }
    # The continuation only describes an unfinished staging build.
    try:
        continuation_path.unlink()
    except OSError:
        pass

    if (db_path / "cancel-requested").exists():
        return {"ok": False, "scope": "issues", "error_code": "CANCELLED"}

    publication_error: Optional[Exception] = None

    def _commit_issue_meta():
        nonlocal publication_error
        try:
            # Meta (TTL / source fingerprint) is only advanced once the new
            # generation is actually active (FR-390), inside the same
            # publication lock as the pointer swap.
            _write_issue_meta(db_path, issue_meta())
            write_manifest(db_path, scope="issues", entries=new_entries)
        except Exception as error:
            # The shared publisher suppresses callback errors after swapping
            # the pointer. Preserve this failure for the issues repair gate.
            publication_error = error

    try:
        _write_durable_json_atomic(staging / ISSUE_MEMBERSHIP_FILENAME, {
            "schema_version": 1, "writer_protocol": ISSUE_RECORD_PROTOCOL,
            "record_layout": ISSUE_RECORD_LAYOUT, "members": members,
            "members_digest": _sha256_json(members),
        })
        publish = _publish_generation(
            db_path,
            staging,
            scope="issues",
            document_count=len(records),
            after_publish=_commit_issue_meta,
            issue_membership=members,
            source_is_empty=source["all_closed"],
        )
        if publication_error is not None:
            raise publication_error
        if not publish.get("ok"):
            return _issue_build_failure(db_path, fingerprint, mode, publish.get("error_code", "PUBLISH_FAILED"), staged_count, total, error=publish.get("error"))

        # Verify the published generation against the exact source we embedded.
        # A concurrent cache refresh must not turn this check into source drift.
        published_health = _issue_status_v2(repo_hash, db_root=db_root, source=source, check_repair=False,
                                            proven_issue_ids=frozenset(staged_ids))
        if published_health.get("reason") == "cancelled":
            return {"ok": False, "scope": "issues", "error_code": "CANCELLED"}
        if not published_health.get("healthy") and not (
            allow_empty and published_health.get("reason") == "empty_corpus"
        ):
            actual = published_health.get("document_count", 0)
            error_code = "COUNT_MISMATCH" if actual != len(records) else "INDEX_UNHEALTHY"
            return _issue_build_failure(db_path, fingerprint, mode, error_code, actual, len(records))
    except Exception as error:
        return _issue_build_failure(db_path, fingerprint, mode, "PUBLISH_FAILED", staged_count, total, error=str(error))

    (db_path / "repair.json").unlink(missing_ok=True)

    emit_progress(
        {
            "phase": "complete",
            "scope": "issues",
            "mode": mode,
            "indexed": len(records),
            "total": len(records),
        }
    )
    return {
        "ok": True,
        "scope": "issues",
        "indexed": len(records),
        "newly_embedded": newly_embedded,
        "vectors_copied": vectors_copied,
        "mode": mode,
    }


# ---------------------------------------------------------------------
# v2 actions: search-* with auto-build fallback
# ---------------------------------------------------------------------


def _parse_required_terms(query: str) -> List[str]:
    terms: List[str] = []
    for match in re.finditer(r'"([^"]+)"|(\S+)', query):
        term = (match.group(1) if match.group(1) is not None else match.group(2)).strip()
        if term:
            terms.append(term)
    return terms


def _item_match_text(item: Dict[str, Any]) -> str:
    parts: List[str] = [str(item.get("id", "")), str(item.get("document", ""))]

    def collect(value: Any) -> None:
        if value is None:
            return
        if isinstance(value, dict):
            for nested in value.values():
                collect(nested)
            return
        if isinstance(value, (list, tuple, set)):
            for nested in value:
                collect(nested)
            return
        parts.append(str(value))

    collect(item.get("metadata") or {})
    return "\n".join(parts).casefold()


def _copy_with_match_fields(
    item: Dict[str, Any],
    match_mode: str,
    matched_terms: Sequence[str],
    missing_terms: Sequence[str],
) -> Dict[str, Any]:
    enriched = dict(item)
    enriched["match_mode"] = match_mode
    enriched["matched_terms"] = list(matched_terms)
    enriched["missing_terms"] = list(missing_terms)
    return enriched


def _apply_match_mode(
    items: List[Dict[str, Any]],
    query: str,
    match_mode: str,
) -> tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
    if match_mode != "all_terms":
        return items, []
    required_terms = _parse_required_terms(query)
    if not required_terms:
        return items, []

    strict: List[Dict[str, Any]] = []
    suggestions: List[Dict[str, Any]] = []
    for item in items:
        haystack = _item_match_text(item)
        matched = [term for term in required_terms if term.casefold() in haystack]
        missing = [term for term in required_terms if term.casefold() not in haystack]
        enriched = _copy_with_match_fields(item, match_mode, matched, missing)
        if missing:
            suggestions.append(enriched)
        else:
            strict.append(enriched)
    return strict, suggestions


def _attach_match_fields(result: Dict[str, Any], item: Dict[str, Any]) -> Dict[str, Any]:
    if item.get("match_mode"):
        result["match_mode"] = item.get("match_mode")
        result["matched_terms"] = list(item.get("matched_terms") or [])
        result["missing_terms"] = list(item.get("missing_terms") or [])
    return result


# Text the search window shows around a match. Memory and discussion notes have
# no screen of their own, so a whole note (chunks are capped at 1,800) is sent.
EXCERPT_LIMIT = 900
FULL_NOTE_LIMIT = 4_000


def _match_excerpt(item: Dict[str, Any], limit: int) -> str:
    """The part of a record's text that holds its first matched term.

    A record repeats its title or heading before the body; those lines are
    already in the result, so the excerpt starts after them.
    """
    meta = item.get("metadata") or {}
    shown = {str(meta.get(field) or "").lstrip("# ").strip() for field in ("title", "heading", "chunk_heading")}
    lines = str(item.get("document") or "").strip().split("\n")
    while lines and lines[0].lstrip("# ").strip() in shown | {""}:
        lines.pop(0)
    text = "\n".join(lines).strip()
    if len(text) <= limit:
        return text
    lowered = text.lower()
    found = [at for at in (lowered.find(term.lower()) for term in item.get("matched_terms") or []) if at >= 0]
    start = min(max(0, min(found, default=0) - limit // 4), len(text) - limit)
    end = start + limit
    return f"{'…' if start else ''}{text[start:end].strip()}{'…' if end < len(text) else ''}"


def _search_fetch_count(scope: str, n_results: int, match_mode: str) -> int:
    base = n_results * 5 if scope in ("specs", "memory", "discussions") else n_results
    if match_mode == "all_terms":
        return min(max(base, n_results * 5, 50), 200)
    return base


def _search_collection_v2(
    collection,
    query: str,
    n_results: int,
    query_embedding: Optional[List[float]] = None,
    where: Optional[Dict[str, Any]] = None,
    ids: Optional[List[str]] = None,
) -> List[Dict[str, Any]]:
    if ids == []:
        return []
    try:
        count = collection.count()
    except Exception:
        return []
    if count == 0:
        return []
    actual_n = min(n_results, count, len(ids) if ids is not None else count)
    filters = {"where": where} if where is not None else {}
    if ids is not None:
        filters["ids"] = ids
    if query_embedding is not None:
        # Phase 70 AS-2: reuse one query embedding across every scope in a
        # batch request instead of re-encoding per scope.
        results = collection.query(
            query_embeddings=[query_embedding],
            n_results=actual_n,
            include=["metadatas", "documents", "distances"],
            **filters,
        )
    else:
        results = collection.query(
            query_texts=[query],
            n_results=actual_n,
            include=["metadatas", "documents", "distances"],
            **filters,
        )
    items: List[Dict[str, Any]] = []
    if results and results.get("ids") and results["ids"][0]:
        for idx, doc_id in enumerate(results["ids"][0]):
            meta = results["metadatas"][0][idx] if results.get("metadatas") else {}
            distance = results["distances"][0][idx] if results.get("distances") else None
            items.append(
                {
                    "id": doc_id,
                    "metadata": meta,
                    "document": results["documents"][0][idx] if results.get("documents") else "",
                    "distance": float(distance) if distance is not None else None,
                }
            )
    if where is None and ids is None and len(items) < actual_n == count:
        # Every record was asked for, so a missing one is not a worse match:
        # the approximate graph lost its way to it, which an update of a small
        # collection can do. Rank the few records exactly instead.
        stored = collection.get(include=["metadatas", "documents"])
        records = {
            record_id: {"metadata": metadata or {}, "document": document or ""}
            for record_id, metadata, document in zip(
                stored["ids"], stored["metadatas"], stored["documents"])
        }
        return _search_complete_records(collection, records, query, query_embedding)
    return items


def _read_collection_records(
    collection,
    ids: Optional[Sequence[str]] = None,
    where: Optional[Dict[str, Any]] = None,
) -> Iterator[Dict[str, Any]]:
    """Every stored record, or those of `ids`, read in bounded batches."""
    start = 0
    while True:
        page = (
            {"ids": list(ids[start:start + INDEX_RECORD_READ_BATCH])} if ids is not None
            else {"limit": INDEX_RECORD_READ_BATCH, "offset": start, **({"where": where} if where else {})}
        )
        if page.get("ids") == []:
            return
        got = collection.get(include=["documents", "metadatas"], **page)
        for record_id, document, metadata in zip(got["ids"], got["documents"], got["metadatas"]):
            yield {"id": record_id, "document": document, "metadata": metadata}
        start += INDEX_RECORD_READ_BATCH
        if ids is None and len(got["ids"]) < INDEX_RECORD_READ_BATCH:
            return


def _missed_strict_ids(
    scope: str,
    query: str,
    nearest: Sequence[Dict[str, Any]],
    n_results: int,
    records: Callable[[], Iterable[Dict[str, Any]]],
) -> List[str]:
    """Records that hold every term but lie beyond the nearest candidates.

    Strict results are ordered by distance, so once the nearest candidates
    fill the page nothing farther can enter it and `records` is not read.
    """
    terms = [term.casefold() for term in _parse_required_terms(query)]
    if not terms:
        return []
    strict, _ = _apply_match_mode(list(nearest), query, "all_terms")
    if len(_format_scope_results(scope, strict, n_results)) >= n_results:
        return []
    known = {item["id"] for item in nearest}
    missed = []
    for record in records():
        if record["id"] in known:
            continue
        # A storage address is not text that someone can search for.
        haystack = _item_match_text({**record, "id": ""})
        if all(term in haystack for term in terms):
            missed.append(record["id"])
    return missed


def _scope_record_filter(scope: str) -> Dict[str, Any]:
    return {"where": {"record_kind": "spec" if scope == "specs" else "issue"}} if scope in {"issues", "specs"} else {}


def _wire_distance(value: Any) -> Optional[float]:
    """Round only while formatting the public wire payload."""
    return round(float(value), 4) if value is not None else None


def _format_file_results(items: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    formatted = []
    for it in items:
        formatted.append(
            _attach_match_fields(
                {
                    "path": (it["metadata"] or {}).get("path", it["id"]),
                    "description": (it["metadata"] or {}).get("description", ""),
                    "distance": _wire_distance(it.get("distance")),
                    "fileType": (it["metadata"] or {}).get("file_type", ""),
                    "size": (it["metadata"] or {}).get("size", 0),
                },
                it,
            )
        )
    return formatted


def _format_spec_results(items: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Collapse chunked SPEC results so each spec_id appears only once.

    Items are delivered in distance order (lowest first), so the first
    occurrence of each spec_id is the best-scoring chunk for that SPEC.
    """
    formatted: List[Dict[str, Any]] = []
    seen_spec_ids: Dict[str, Dict[str, Any]] = {}
    for it in items:
        meta = it["metadata"] or {}
        spec_id = meta.get("spec_id", it["id"])
        if spec_id in seen_spec_ids:
            # One file can stand for several SPEC Issues: name each of them.
            known = seen_spec_ids[spec_id].get("issue_numbers", [])
            known += [number for number in meta.get("issue_numbers", []) if number not in known]
            continue
        source = {"issue_numbers": list(meta["issue_numbers"])} if "issue_numbers" in meta else {}
        formatted.append(
            _attach_match_fields(
                {
                    "spec_id": spec_id,
                    "title": meta.get("title", ""),
                    "status": meta.get("status", ""),
                    "dir_name": meta.get("dir_name", ""),
                    "distance": _wire_distance(it.get("distance")),
                    "matched_section": meta.get("chunk_heading", ""),
                    "excerpt": _match_excerpt(it, EXCERPT_LIMIT),
                    **source,
                },
                it,
            )
        )
        seen_spec_ids[spec_id] = formatted[-1]
    return formatted


def _format_issue_results(items: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    formatted = []
    for it in items:
        meta = it["metadata"] or {}
        labels_raw = meta.get("labels", "")
        labels = [lb for lb in labels_raw.split(",") if lb] if labels_raw else []
        formatted.append(
            _attach_match_fields(
                {
                    "number": meta.get("number", it["id"]),
                    "title": meta.get("title", ""),
                    "url": meta.get("url", ""),
                    "state": meta.get("state", ""),
                    "labels": labels,
                    "distance": _wire_distance(it.get("distance")),
                    "excerpt": _match_excerpt(it, EXCERPT_LIMIT),
                },
                it,
            )
        )
    return formatted


def _split_csv_meta(value: Any) -> List[str]:
    if not value:
        return []
    return [part for part in str(value).split(",") if part]


def _format_board_results(items: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    formatted = []
    for it in items:
        meta = it["metadata"] or {}
        formatted.append(
            _attach_match_fields(
                {
                    "entry_id": meta.get("entry_id", it["id"]),
                    "kind": meta.get("kind", ""),
                    "author": meta.get("author", ""),
                    "title": meta.get("title", ""),
                    "title_summary": meta.get("title_summary", ""),
                    "body_preview": meta.get("body_preview", ""),
                    "created_at": meta.get("created_at", ""),
                    "updated_at": meta.get("updated_at", ""),
                    "origin_branch": meta.get("origin_branch", ""),
                    "origin_session_id": meta.get("origin_session_id", ""),
                    "audience": _split_csv_meta(meta.get("audience", "")),
                    "related_topics": _split_csv_meta(meta.get("related_topics", "")),
                    "related_owners": _split_csv_meta(meta.get("related_owners", "")),
                    "distance": _wire_distance(it.get("distance")),
                },
                it,
            )
        )
    return formatted


def _format_work_results(items: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Format works-scope hits, carrying the Rust ``work_result()`` contract.

    Each item exposes ``work_id`` (required — Rust drops items without it),
    ``title``, ``intent``, ``status``, the standard ``distance``, and the
    optional ``matched_terms`` / ``missing_terms`` arrays via
    ``_attach_match_fields``. Items missing a ``work_id`` are dropped to honor
    the contract on the Python side too.
    """
    formatted = []
    for it in items:
        meta = it["metadata"] or {}
        work_id = meta.get("work_id", it["id"])
        if not work_id:
            continue
        formatted.append(
            _attach_match_fields(
                {
                    "work_id": work_id,
                    "title": meta.get("title", ""),
                    "intent": meta.get("intent", ""),
                    "status": meta.get("status", ""),
                    "owner": meta.get("owner", ""),
                    "branches": _split_csv_meta(meta.get("branches", "")),
                    "pr_numbers": _split_csv_meta(meta.get("pr_numbers", "")),
                    "distance": _wire_distance(it.get("distance")),
                },
                it,
            )
        )
    return formatted


def _format_report_results(items: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Preserve report identity, answer, and references in the search wire."""
    formatted = []
    for item in items:
        meta = item.get("metadata") or {}
        if not meta.get("report_id"):
            continue
        result = {field: meta.get(field, "") for field in (
            "report_id", "source", "kind", "report_type", "created_at", "title", "body"
        )}
        result.update({
            "question": meta.get("question") or None,
            "issue_numbers": json.loads(meta.get("issue_numbers", "[]")),
            "distance": _wire_distance(item.get("distance")),
        })
        formatted.append(_attach_match_fields(result, item))
    return formatted


def _scope_result_key(scope: str) -> str:
    return {
        "files": "results",
        "files-docs": "results",
        "specs": "specResults",
        "issues": "issueResults",
        "memory": "memoryResults",
        "discussions": "discussionResults",
        "board": "boardResults",
        "works": "workResults",
        "reports": "reportResults",
    }[scope]


def _format_scope_results(
    scope: str,
    items: List[Dict[str, Any]],
    n_results: int,
) -> List[Dict[str, Any]]:
    if scope in ("files", "files-docs"):
        return _format_file_results(items)[:n_results]
    if scope == "specs":
        # A specification found by its words has no distance and comes last; a
        # third of the page stays open for those, as in the search window.
        formatted = _format_spec_results(items)
        near = [result for result in formatted if result["distance"] is not None]
        by_words = [result for result in formatted if result["distance"] is None]
        kept = min(len(by_words), max(n_results // 3, n_results - len(near)))
        return near[:n_results - kept] + by_words[:kept]
    if scope == "memory":
        return _format_memory_results(items, n_results)
    if scope == "discussions":
        return _format_discussion_results(items, n_results)
    if scope == "board":
        return _format_board_results(items)[:n_results]
    if scope == "works":
        return _format_work_results(items)[:n_results]
    if scope == "reports":
        return _format_report_results(items)[:n_results]
    return _format_issue_results(items)[:n_results]


def _empty_corpus_diagnostic(scope: str, repo_hash: str) -> dict:
    """Build the non-OK payload for an unpopulated issues/specs search corpus.

    Returned by :func:`action_search_v2` when an auto-build search finds an
    empty index that the issue cache cannot explain (Issue #2979). The message
    is agent-facing: it states the empty result is a tooling failure, points at
    the cache directory, and tells the caller to refresh rather than treat the
    empty list as "no existing SPEC/Issue".
    """
    cache_dir = _issue_cache_root(repo_hash)
    noun = "SPECs" if scope == "specs" else "Issues"
    return {
        "ok": False,
        "error_code": "EMPTY_CORPUS",
        "scope": scope,
        "indexed": 0,
        "issue_cache_dir": str(cache_dir),
        "issue_cache_populated": False,
        "error": (
            f"{scope} search corpus is empty: the GitHub Issue cache at "
            f"{cache_dir} holds no cached issues for repo-hash {repo_hash}. "
            "This is a tooling failure (the cache was never synced for this "
            "repository, or the repo-hash does not match the populated cache), "
            f"not proof that the repository has no {noun}. Refresh the cache "
            "(open the project in the gwt GUI to sync, or run a gwtd issue "
            "sync) and retry the search before concluding no owner exists."
        ),
    }


def action_search_v2(
    action: str,
    repo_hash: str,
    worktree_hash: Optional[str],
    project_root: Optional[str],
    query: str,
    n_results: int = 10,
    no_auto_build: bool = False,
    db_root: Optional[Path] = None,
    match_mode: str = "semantic",
    file_index_protocol: str = "legacy",
) -> dict:
    """Unified v2 search dispatcher with auto-build fallback."""
    scope_for_action = {
        "search-files": "files",
        "search-files-docs": "files-docs",
        "search-specs": "specs",
        "search-issues": "issues",
        "search-memory": "memory",
        "search-discussions": "discussions",
        "search-board": "board",
        "search-works": "works",
        "search-reports": "reports",
    }
    if action not in scope_for_action:
        return {"ok": False, "error_code": "BAD_ARGS", "error": f"unknown action {action}"}
    scope = scope_for_action[action]
    if file_index_protocol not in {"legacy", "v2"}:
        raise ValueError(f"unknown file index protocol: {file_index_protocol}")
    if file_index_protocol == "v2" and scope in {"files", "files-docs"}:
        result = action_search_multi_v2(
            repo_hash=repo_hash,
            worktree_hash=worktree_hash,
            project_root=project_root,
            query=query,
            n_results=n_results,
            scopes=[scope],
            db_root=db_root,
            match_mode=match_mode,
            file_index_protocol="v2",
        )
        if not result.get("ok"):
            return result
        scope_payload = (result.get("scope_results") or {}).get(scope) or {}
        payload = {"ok": True, **scope_payload}
        scope_state = (result.get("scopes") or {}).get(scope) or {}
        if scope_state.get("fallback_source"):
            payload["fallback_source"] = scope_state["fallback_source"]
        return payload

    db_path = resolve_db_path(repo_hash, worktree_hash, scope, db_root=db_root)
    if scope == "issues":
        health = _issue_status_v2(repo_hash, db_root=db_root)
    else:
        health = _scope_status_v2(repo_hash, worktree_hash, scope, db_root=db_root)

    needs_build = not health["exists"] or health.get("repair_required", False)
    if scope in {"issues", "specs"} and health.get("building") and (
        health.get("healthy") or health.get("source_drift")
    ):
        needs_build = False
    if needs_build:
        if no_auto_build and needs_build:
            error_code = "INDEX_UNHEALTHY" if health["exists"] else "INDEX_MISSING"
            return {
                "ok": False,
                "error_code": error_code,
                "error": (
                    f"index unhealthy at {db_path}: {health.get('reason', 'repair_required')}"
                    if error_code == "INDEX_UNHEALTHY"
                    else f"index not found at {db_path}"
                ),
                "status": health,
            }
        if project_root is None:
            return {
                "ok": False,
                "error_code": "BAD_ARGS",
                "error": "project_root required for auto-build",
            }
        if (
            scope in {"issues", "specs"}
            and not health["exists"]
            and not _issue_cache_is_populated(repo_hash)
        ):
            return _empty_corpus_diagnostic(scope, repo_hash)
        emit_progress({"phase": "indexing", "scope": scope, "done": 0, "total": 0})
        if scope == "issues":
            build = action_index_issues_v2(
                repo_hash=repo_hash,
                project_root=project_root,
                db_root=db_root,
                respect_ttl=False,
            )
        elif scope == "specs":
            build = action_index_specs_v2(
                project_root=project_root,
                repo_hash=repo_hash,
                worktree_hash=worktree_hash or "",
                mode="full" if needs_build else "incremental",
                db_root=db_root,
            )
        elif scope == "memory":
            build = action_index_memory_v2(
                project_root=project_root,
                repo_hash=repo_hash,
                worktree_hash=None,
                mode="full",
                db_root=db_root,
            )
        elif scope == "discussions":
            build = action_index_discussions_v2(
                project_root=project_root,
                repo_hash=repo_hash,
                worktree_hash=None,
                mode="full",
                db_root=db_root,
            )
        elif scope == "board":
            build = action_index_board_v2(
                repo_hash=repo_hash,
                project_root=project_root,
                mode="full",
                db_root=db_root,
            )
        elif scope == "works":
            build = action_index_works_v2(
                project_root=project_root,
                repo_hash=repo_hash,
                worktree_hash=None,
                mode="full",
                db_root=db_root,
            )
        elif scope == "reports":
            build = action_index_reports_v2(
                repo_hash=repo_hash,
                project_root=project_root,
                mode="full",
                db_root=db_root,
            )
        else:
            build = action_index_files_v2(
                project_root=project_root,
                repo_hash=repo_hash,
                worktree_hash=worktree_hash or "",
                mode="full",
                db_root=db_root,
                scope=scope,
            )
        if not build.get("ok"):
            return build
        emit_progress({"phase": "complete", "scope": scope, "total": build.get("indexed", 0)})

    with acquire_lock(db_path, exclusive=False):
        fetch_n = _search_fetch_count(scope, n_results, match_mode)
        items, collection_count = _query_active_layers(
            db_path, scope, query, fetch_n,
            strict_n=n_results if match_mode == "all_terms" else 0,
            closed_issues=_closed_issue_numbers(repo_hash, scope),
        )
    if scope == "specs":
        items = _spec_file_items(project_root, items, query, match_mode)

    # Issue #2979: an issues/specs search whose corpus is empty *because the
    # source issue cache was never populated for this repo-hash* must not
    # silently report `ok: true` with no results — agents read that empty list
    # as proof that no SPEC/Issue owner exists and create duplicates. Surface a
    # diagnostic so the failure is visible. This is gated to the agent
    # auto-build preflight (no_auto_build is False); the interactive GUI search
    # (search-multi, no_auto_build=True) keeps returning empty results so one
    # empty scope never fails the whole multi-scope search. A populated cache
    # that simply has no matching SPECs is a legitimate empty result and is left
    # untouched.
    if (
        scope in ("issues", "specs")
        and not no_auto_build
        and collection_count == 0
        and not items
        and not _issue_cache_is_populated(repo_hash)
    ):
        return _empty_corpus_diagnostic(scope, repo_hash)

    strict_items, suggestion_items = _apply_match_mode(items, query, match_mode)
    payload = {
        "ok": True,
        _scope_result_key(scope): _format_scope_results(scope, strict_items, n_results),
    }
    if match_mode == "all_terms":
        payload["suggestions"] = _format_scope_results(scope, suggestion_items, n_results)
    return payload


def _classify_scope_for_search(
    repo_hash: str,
    worktree_hash: Optional[str],
    scope: str,
    db_root: Optional[Path] = None,
) -> tuple:
    """Map scope health to the Phase 70 search state (FR-387 / FR-388).

    - ``missing``: store was never built.
    - ``corrupt``: store exists but needs repair before it can be trusted.
    - ``stale``: verified store is intact but its source moved on (TTL expiry
      or Issue-cache drift) — serve it and queue a refresh.
    - ``fresh``: healthy and current.
    """
    if scope in {"issues", "specs"}:
        health = _issue_status_v2(repo_hash, db_root=db_root) if scope == "issues" else _scope_status_v2(repo_hash, worktree_hash, scope, db_root=db_root)
        if not health.get("exists"):
            return "missing", health
        if health.get("building") and (health.get("healthy") or health.get("source_drift")):
            return "stale", health
        if health.get("healthy"):
            if health.get("ttl_remaining_seconds") == 0:
                return "stale", health
            return "fresh", health
        # Issue #4132: an index that still agrees with its own manifest and
        # only trails the Issue cache is behind, not broken. Serving it keeps
        # the gwt-search preflight usable while the queued refresh catches up;
        # blocking it made every agent's duplicate check fail with
        # INDEX_NOT_READY after the first `issue.create` following a rebuild.
        if health.get("source_drift"):
            return "stale", health
        return "corrupt", health
    health = _scope_status_v2(repo_hash, worktree_hash, scope, db_root=db_root)
    if not health.get("exists"):
        return "missing", health
    if health.get("source_drift"):
        return "stale", health
    if health.get("repair_required"):
        return "corrupt", health
    if scope == "memory":
        # Instruction changes join the existing stale-scope rebuild queue.
        # Validate the canonical source before serving any old active records.
        _, instruction_entries = _load_user_instruction_records(repo_hash)
        current_hashes = {entry["path"]: entry["content_hash"] for entry in instruction_entries}
        db_path = resolve_db_path(repo_hash, None, "memory", db_root=db_root)
        indexed_hashes = {
            entry["path"]: entry["content_hash"]
            for entry in read_manifest(db_path, scope="memory") if "content_hash" in entry
        }
        if current_hashes != indexed_hashes:
            return "stale", health
    if scope == "reports":
        try:
            _, entries = _load_report_records(repo_hash)
        except ValueError:
            # Invalid Reports must not abort healthy scopes in the same batch.
            return "corrupt", {
                **health, "healthy": False, "repair_required": True, "reason": "source_invalid",
            }
        current_hashes = {entry["path"]: entry["content_hash"] for entry in entries}
        db_path = resolve_db_path(repo_hash, None, scope, db_root=db_root)
        indexed_hashes = {
            entry["path"]: entry["content_hash"]
            for entry in read_manifest(db_path, scope=scope) if "content_hash" in entry
        }
        if current_hashes != indexed_hashes:
            return "stale", health
    return "fresh", health


def _file_index_v2_view_metadata_is_valid(
    view_dir: Path, descriptor: Any
) -> bool:
    """Validate a View descriptor without opening either Chroma store."""
    if (
        not isinstance(descriptor, dict)
        or set(descriptor) != _VIEW_DESCRIPTOR_FIELDS
        or descriptor.get("schema_version") != 1
        or descriptor.get("view_id") != view_dir.name
        or not all(
            _is_safe_file_index_v2_id(descriptor.get(field))
            for field in (
                "view_id",
                "repo_hash",
                "worktree_hash",
                "base_generation_id",
                "overlay_generation_id",
                "source_snapshot_id",
            )
        )
        or not _is_file_index_timestamp(descriptor.get("verified_at"))
        or not _is_sha256(descriptor.get("descriptor_checksum"))
    ):
        return False
    compatibility = descriptor.get("compatibility")
    if (
        not isinstance(compatibility, dict)
        or set(compatibility) != set(FILE_INDEX_V2_REQUIRED_FIELDS)
        or not _file_index_descriptor_has_valid_shape(compatibility)
        or not isinstance(compatibility.get("document_contract"), dict)
        or set(compatibility["document_contract"])
        != {"payload_builder_version", "decode", "content_limit"}
    ):
        return False
    visible_counts = descriptor.get("visible_counts")
    if (
        not isinstance(visible_counts, dict)
        or set(visible_counts) != {"files", "files-docs"}
        or any(
            not isinstance(visible_counts.get(scope), int)
            or isinstance(visible_counts.get(scope), bool)
            or visible_counts[scope] < 0
            for scope in ("files", "files-docs")
        )
    ):
        return False
    checksum_payload = {
        key: value for key, value in descriptor.items() if key != "descriptor_checksum"
    }
    if _sha256_json(checksum_payload) != descriptor["descriptor_checksum"]:
        return False
    expected_view_id = _sha256_json(
        _file_index_v2_view_identity(
            descriptor["repo_hash"],
            descriptor["worktree_hash"],
            descriptor["base_generation_id"],
            descriptor["overlay_generation_id"],
            compatibility,
            visible_counts,
            descriptor["source_snapshot_id"],
        )
    )
    worktree_root = view_dir.parent.parent
    v2_root = worktree_root.parent.parent
    return (
        descriptor["view_id"] == expected_view_id
        and view_dir.parent.name == "views"
        and worktree_root.parent.name == "worktrees"
        and v2_root.name == "file-index-v2"
        and descriptor["worktree_hash"] == worktree_root.name
        and descriptor["repo_hash"] == v2_root.parent.name
    )


def _file_index_v2_compatibility_contract_kind(value: Any) -> str:
    """Classify current, future-additive, and malformed compatibility shapes."""
    if not isinstance(value, dict):
        return "corrupt"
    required = set(FILE_INDEX_V2_REQUIRED_FIELDS)
    fields = set(value)
    if not required.issubset(fields):
        return "corrupt"
    if fields != required:
        return "incompatible"
    document_contract = value.get("document_contract")
    if not isinstance(document_contract, dict):
        return "corrupt"
    required_document_fields = {
        "payload_builder_version",
        "decode",
        "content_limit",
    }
    document_fields = set(document_contract)
    if not required_document_fields.issubset(document_fields):
        return "corrupt"
    if document_fields != required_document_fields:
        return "incompatible"
    if not _file_index_descriptor_has_valid_shape(value):
        return "corrupt"
    return "current"


def _file_index_v2_view_contract_kind(descriptor: Any) -> str:
    if not isinstance(descriptor, dict):
        return "corrupt"
    schema_version = descriptor.get("schema_version")
    if (
        isinstance(schema_version, int)
        and not isinstance(schema_version, bool)
        and schema_version > 1
    ):
        return "incompatible"
    if schema_version != 1:
        return "corrupt"
    fields = set(descriptor)
    if not _VIEW_DESCRIPTOR_FIELDS.issubset(fields):
        return "corrupt"
    if fields != _VIEW_DESCRIPTOR_FIELDS:
        return "incompatible"
    return _file_index_v2_compatibility_contract_kind(
        descriptor.get("compatibility")
    )


def _file_index_v2_reader_compatible(compatibility: Dict[str, Any]) -> bool:
    expected = default_file_index_compatibility()
    if compatibility.get("writer_protocol") == FILE_INDEX_V2_LOCAL_WRITER_PROTOCOL:
        expected["writer_protocol"] = FILE_INDEX_V2_LOCAL_WRITER_PROTOCOL
    if os.environ.get("GWT_INDEX_FAKE_EMBEDDING") == "1":
        # The deterministic test runtime deliberately uses compact vectors;
        # every other semantic field remains reader-pinned.
        expected["dimension"] = compatibility.get("dimension")
    return file_index_compatibility(compatibility, expected)


def _file_index_v2_component_is_reader_compatible(path: Path) -> bool:
    """Reject a newer component contract before any Chroma client is opened."""
    descriptor = _read_artifact_descriptor(path)
    if descriptor is None:
        return True
    expected_fields = (
        _BASE_DESCRIPTOR_FIELDS
        if path.parent.name == "bases"
        else _OVERLAY_DESCRIPTOR_FIELDS
        if path.parent.name == "overlays"
        else None
    )
    schema_version = descriptor.get("schema_version")
    if (
        isinstance(schema_version, int)
        and not isinstance(schema_version, bool)
        and schema_version > 1
    ):
        return False
    if expected_fields is not None:
        fields = set(descriptor)
        if expected_fields.issubset(fields) and fields != expected_fields:
            return False
    compatibility = descriptor.get("compatibility")
    contract_kind = _file_index_v2_compatibility_contract_kind(compatibility)
    if contract_kind == "incompatible":
        return False
    if contract_kind == "corrupt":
        return True
    return _file_index_v2_reader_compatible(compatibility)


def _inspect_file_index_v2_view(
    v2_root: Path,
    worktree_root: Path,
    view_id: str,
) -> Dict[str, Any]:
    """Inspect compatibility first, then verify and pin one complete closure."""
    view_dir = worktree_root / "views" / _safe_artifact_id(view_id)
    descriptor = _read_artifact_descriptor(view_dir)
    contract_kind = _file_index_v2_view_contract_kind(descriptor)
    if contract_kind == "incompatible":
        return {"kind": "incompatible", "reason": "active_view_incompatible"}
    if not _file_index_v2_view_metadata_is_valid(view_dir, descriptor):
        return {
            "kind": "corrupt",
            "reason": "view_descriptor_invalid",
            "corrupt_component": view_dir,
        }
    assert descriptor is not None
    if not _file_index_v2_reader_compatible(descriptor["compatibility"]):
        return {"kind": "incompatible", "reason": "active_view_incompatible"}
    base_dir = v2_root / "bases" / descriptor["base_generation_id"]
    overlay_dir = worktree_root / "overlays" / descriptor["overlay_generation_id"]
    if not _file_index_v2_component_is_reader_compatible(
        base_dir
    ) or not _file_index_v2_component_is_reader_compatible(overlay_dir):
        return {"kind": "incompatible", "reason": "active_view_incompatible"}
    if not _verify_file_index_v2_view(view_dir):
        # Base generations are shared by every worktree and are never
        # quarantined by a reader. An invalid worktree-private Overlay or View
        # can be isolated, but only after a fallback head is durable.
        base_verified = _load_verified_file_index_v2_artifact(base_dir, "base")
        overlay_verified = _load_verified_file_index_v2_artifact(
            overlay_dir, "overlay"
        )
        corrupt_component = None
        if base_verified is not None and overlay_verified is None:
            corrupt_component = overlay_dir
        elif base_verified is not None and overlay_verified is not None:
            corrupt_component = view_dir
        return {
            "kind": "corrupt",
            "reason": "view_closure_invalid",
            "corrupt_component": corrupt_component,
        }
    overlay_descriptor = _read_artifact_descriptor(overlay_dir)
    if overlay_descriptor is None:  # pragma: no cover - closure guard
        return {
            "kind": "corrupt",
            "reason": "overlay_descriptor_missing",
            "corrupt_component": overlay_dir,
        }
    base_descriptor = _read_artifact_descriptor(base_dir)
    memberships = {}
    for role, artifact_dir, artifact_descriptor in (
        ("base", base_dir, base_descriptor), ("overlay", overlay_dir, overlay_descriptor)
    ):
        if _uses_file_record_pool(artifact_descriptor):
            entries = json.loads((artifact_dir / "manifest.json").read_text(encoding="utf-8"))["entries"]
            memberships[role + "_members"] = {
                scope: _file_member_ids(entries, scope) for scope in ("files", "files-docs")
            }
    return {
        "kind": "compatible",
        "view": {
            "view_id": descriptor["view_id"],
            "view_dir": view_dir,
            "compatibility": descriptor["compatibility"],
            "visible_counts": descriptor["visible_counts"],
            "base_store": _file_artifact_store(base_dir, base_descriptor),
            "overlay_store": _file_artifact_store(overlay_dir, overlay_descriptor),
            **memberships,
            "files_shadow": frozenset(overlay_descriptor["files_shadow"]),
            "files_docs_shadow": frozenset(
                overlay_descriptor["files_docs_shadow"]
            ),
            "tombstones": frozenset(overlay_descriptor["tombstones"]),
        },
    }


def _repair_file_index_v2_head_and_quarantine(
    worktree_root: Path,
    source_head: Dict[str, Any],
    source_head_path: Path,
    source_head_token: Optional[bytes],
    expected_head_token: Optional[bytes],
    selected_view: Dict[str, Any],
    reason: str,
    corrupt_component: Optional[Path],
) -> bool:
    """Repair a search head, then isolate only a proven private component."""
    head_path = worktree_root / "head.json"
    previous_head_path = worktree_root / "head.previous.json"
    recovery_marker_path = worktree_root / "head.recovery.json"
    head_lock = worktree_root / ".head-lock"
    sequence = source_head["sequence"]
    if sequence == 2**64 - 1:
        return False
    sequence += 1
    canonical = {
        "schema_version": 1,
        "active_view_id": selected_view["view_id"],
        "previous_view_id": None,
        "sequence": sequence,
    }
    repaired = {**canonical, "checksum": _sha256_json(canonical)}
    marker_canonical = {
        "schema_version": 1,
        "view_id": selected_view["view_id"],
        "head_sequence": sequence,
        "reason": reason,
        "fallback_source": "previous",
    }
    marker = {
        **marker_canonical,
        "checksum": _sha256_json(marker_canonical),
    }
    with acquire_lock(head_lock, exclusive=True):
        # A publisher may have advanced the head after selection. Never
        # overwrite its newer decision, and never quarantine based on a stale
        # closure diagnosis.
        current_head_token, _current = _read_file_index_v2_head_token(head_path)
        if current_head_token != expected_head_token:
            return False
        current_source_token, current_source = _read_file_index_v2_head_token(
            source_head_path
        )
        if current_source_token != source_head_token or current_source != source_head:
            return False
        component_lock = _file_index_v2_private_component_lock(
            worktree_root, corrupt_component
        )
        lock_context = (
            acquire_lock(component_lock, exclusive=True)
            if component_lock is not None
            else contextlib.nullcontext()
        )
        # Lock order is always head -> private component. Writers release the
        # immutable component lock before acquiring head, so repair cannot
        # deadlock a publisher.
        with lock_context:
            if not _verify_file_index_v2_view(selected_view["view_dir"]):
                return False
            should_quarantine = _file_index_v2_private_component_is_corrupt(
                worktree_root, corrupt_component
            )
            try:
                # A matching durable marker is written first. If head replace
                # fails, the marker cannot match the old head and is ignored.
                _write_file_index_v2_recovery_marker_atomic(
                    recovery_marker_path, marker
                )
                # A private component that is about to be quarantined must no
                # longer be rooted by the durable journal. Publish the same
                # verified fallback to both heads before moving the corrupt
                # View/Overlay out of its canonical path.
                journal_head = repaired if should_quarantine else source_head
                _write_file_index_v2_head_atomic(previous_head_path, journal_head)
                _write_file_index_v2_head_atomic(head_path, repaired)
            except OSError:
                return False
            readback = _read_file_index_v2_head(head_path)
            if (
                readback != repaired
                or not _verify_file_index_v2_view(selected_view["view_dir"])
            ):
                return False
            if not should_quarantine or not _file_index_v2_private_component_is_corrupt(
                worktree_root, corrupt_component
            ):
                return True
            assert corrupt_component is not None
            quarantine = corrupt_component.with_name(
                f".{corrupt_component.name}.quarantine-{time.time_ns()}-{os.getpid()}"
            )
            with contextlib.suppress(OSError):
                os.replace(corrupt_component, quarantine)
            return True


def _file_index_v2_private_component_lock(
    worktree_root: Path, component: Optional[Path]
) -> Optional[Path]:
    if component is None:
        return None
    if component.parent == worktree_root / "views":
        return worktree_root / ".locks" / f"view-{component.name}"
    if component.parent == worktree_root / "overlays":
        return component.parent / ".locks" / component.name
    return None


def _file_index_v2_private_component_is_corrupt(
    worktree_root: Path, component: Optional[Path]
) -> bool:
    if component is None or not component.exists():
        return False
    if component.parent == worktree_root / "views":
        return not _verify_file_index_v2_view(component)
    if component.parent == worktree_root / "overlays":
        return _load_verified_file_index_v2_artifact(component, "overlay") is None
    return False


def _select_file_index_v2_view(
    repo_hash: str,
    worktree_hash: str,
    db_root: Optional[Path],
    *,
    repair_corruption: bool,
) -> Dict[str, Any]:
    """Select active, predecessor, or legacy without scanning View dirs."""
    v2_root = resolve_file_index_v2_root(repo_hash, db_root=db_root)
    worktree_root = v2_root / "worktrees" / _safe_artifact_id(worktree_hash)
    head_path = worktree_root / "head.json"
    head_token, head = _read_file_index_v2_head_token(head_path)
    journal = None
    journal_token = None
    primary_issue: Optional[Dict[str, Any]] = None
    if head is None:
        reason = "view_head_invalid" if head_path.exists() else "view_head_missing"
        primary_issue = {
            "kind": "corrupt",
            "reason": reason,
            "corrupt_component": None,
        }
        journal_path = worktree_root / "head.previous.json"
        journal_token, journal = _read_file_index_v2_head_token(journal_path)
    source_head = head if head is not None else journal
    source_head_path = (
        head_path if head is not None else worktree_root / "head.previous.json"
    )
    source_head_token = head_token if head is not None else journal_token
    if source_head is None:
        return {
            "view": None,
            "state": "missing",
            "reason": primary_issue["reason"] if primary_issue else "view_head_missing",
            "repair_required": True,
        }

    recovery_marker = _read_file_index_v2_recovery_marker(
        worktree_root / "head.recovery.json"
    )
    recovery_pending = bool(
        head is not None
        and recovery_marker is not None
        and recovery_marker["view_id"] == head["active_view_id"]
        and recovery_marker["head_sequence"] == head["sequence"]
    )
    candidates = [(source_head["active_view_id"], "active")]
    if source_head.get("previous_view_id") is not None:
        candidates.append((source_head["previous_view_id"], "previous"))
    for view_id, role in candidates:
        inspection = _inspect_file_index_v2_view(v2_root, worktree_root, view_id)
        if inspection["kind"] != "compatible":
            if role == "active":
                primary_issue = inspection
            continue
        selected_view = inspection["view"]
        marker_fallback = recovery_pending and role == "active"
        fallback = head is None or role == "previous" or marker_fallback
        if (
            fallback
            and not marker_fallback
            and repair_corruption
            and primary_issue is not None
            and primary_issue["kind"] == "corrupt"
        ):
            _repair_file_index_v2_head_and_quarantine(
                worktree_root,
                source_head,
                source_head_path,
                source_head_token,
                head_token,
                selected_view,
                primary_issue["reason"],
                primary_issue.get("corrupt_component"),
            )
        return {
            "view": selected_view,
            "state": "stale" if fallback else "fresh",
            "reason": (
                recovery_marker["reason"]
                if marker_fallback and recovery_marker is not None
                else primary_issue["reason"]
                if fallback and primary_issue is not None
                else "ready"
            ),
            "fallback_source": "previous" if fallback else None,
            "repair_required": fallback,
        }
    return {
        "view": None,
        "state": "corrupt",
        "reason": primary_issue["reason"] if primary_issue else "view_closure_invalid",
        "repair_required": True,
    }


def _encode_file_index_v2_query(
    pinned_view: Dict[str, Any], query: str
) -> List[float]:
    """Encode once with the exact embedding contract verified for the View."""
    compatibility = pinned_view["compatibility"]
    query_prefix = compatibility["query_prefix"]
    model_input = query if query.startswith(query_prefix) else f"{query_prefix}{query}"
    encoded = _get_embedding_model(compatibility["model_revision"]).encode(
        [model_input]
    )
    vectors = E5EmbeddingFunction._native_finite_query_vectors(encoded)
    if len(vectors) != 1:
        raise ValueError("file-index-v2 query model returned the wrong vector count")
    vector = vectors[0]
    if len(vector) != _expected_file_index_vector_dimension(compatibility):
        raise ValueError("file-index-v2 query model returned the wrong vector dimension")
    return vector


def _file_index_v2_item_path(item: Dict[str, Any]) -> str:
    metadata = item.get("metadata") or {}
    return str(metadata.get("path") or item.get("id") or "")


def _file_index_v2_raw_distance(item: Dict[str, Any]) -> float:
    value = item.get("distance")
    return float(value) if value is not None else math.inf


def _rank_file_index_v2_candidates(
    base_items: Sequence[Dict[str, Any]],
    overlay_items: Sequence[Dict[str, Any]],
) -> List[Dict[str, Any]]:
    """Deduplicate by logical path with Overlay authority, then raw-rank."""
    by_path: Dict[str, Dict[str, Any]] = {}
    for item in overlay_items:
        by_path[_file_index_v2_item_path(item)] = item
    for item in base_items:
        by_path.setdefault(_file_index_v2_item_path(item), item)
    return sorted(by_path.values(), key=_file_index_v2_raw_distance)


def _search_file_index_v2_scope(
    pinned_view: Dict[str, Any],
    scope: str,
    query: str,
    n_results: int,
    match_mode: str,
    query_embedding: List[float],
) -> Dict[str, Any]:
    """Query one scope from a pinned Base/Overlay pair and merge raw hits."""
    collection_name = (
        V2_FILES_CODE_COLLECTION
        if scope == "files"
        else V2_FILES_DOCS_COLLECTION
    )
    shadow_field = "files_shadow" if scope == "files" else "files_docs_shadow"
    shadowed_paths = set(pinned_view[shadow_field]) | set(
        pinned_view["tombstones"]
    )
    target = max(1, _search_fetch_count(scope, n_results, match_mode))
    base_members = pinned_view.get("base_members", {}).get(scope)
    overlay_members = pinned_view.get("overlay_members", {}).get(scope)
    overlay_client = None
    base_client = None
    try:
        overlay_client, overlay_collection = _open_file_index_v2_collection(
            pinned_view["overlay_store"], collection_name
        )
        base_client, base_collection = _open_file_index_v2_collection(
            pinned_view["base_store"], collection_name
        )
        # The pinned closure was verified moments ago. A new count failure is
        # a query failure, never an empty result or a legacy-health fallback.
        int(overlay_collection.count())
        base_count = int(base_collection.count())
        if base_members is not None:
            base_count = len(base_members)
        overlay_items = _search_collection_v2(
            overlay_collection,
            query,
            target,
            query_embedding=query_embedding,
            **({"ids": overlay_members} if overlay_members is not None else {}),
        )
        base_fetch = target
        ranked: List[Dict[str, Any]] = list(overlay_items)
        while True:
            base_items = _search_collection_v2(
                base_collection,
                query,
                base_fetch,
                query_embedding=query_embedding,
                **({"ids": base_members} if base_members is not None else {}),
            )
            visible_base = [
                item
                for item in base_items
                if _file_index_v2_item_path(item) not in shadowed_paths
            ]
            ranked = _rank_file_index_v2_candidates(visible_base, overlay_items)
            if base_fetch >= base_count or len(base_items) < base_fetch:
                break
            boundary = (
                _file_index_v2_raw_distance(base_items[-1])
                if base_items
                else math.inf
            )
            kth_distance = (
                _file_index_v2_raw_distance(ranked[target - 1])
                if len(ranked) >= target
                else math.inf
            )
            if len(ranked) >= target and kth_distance <= boundary:
                break
            next_fetch = min(base_count, max(base_fetch + 1, base_fetch * 2))
            if next_fetch <= base_fetch:
                break
            base_fetch = next_fetch
        if match_mode == "all_terms":
            def missed(collection, members):
                found = _missed_strict_ids(scope, query, ranked, n_results,
                                           lambda: _read_collection_records(collection, members))
                return _search_collection_v2(
                    collection, query, target + len(shadowed_paths),
                    query_embedding=query_embedding, ids=found)

            missed_base = [item for item in missed(base_collection, base_members)
                           if _file_index_v2_item_path(item) not in shadowed_paths]
            missed_overlay = missed(overlay_collection, overlay_members)
            ranked = _rank_file_index_v2_candidates(missed_base + ranked, missed_overlay)
    finally:
        if base_client is not None:
            _close_chroma_client(base_client)
        if overlay_client is not None:
            _close_chroma_client(overlay_client)

    # Storage hashes select immutable members; term matching keeps the public
    # file identity so an opaque hash can never become searchable text.
    for item in ranked:
        item["id"] = _file_index_v2_item_path(item)
    strict_items, suggestion_items = _apply_match_mode(ranked, query, match_mode)
    payload = {
        "results": _format_scope_results(scope, strict_items, n_results),
        "view_id": pinned_view["view_id"],
    }
    if match_mode == "all_terms":
        payload["suggestions"] = _format_scope_results(
            scope, suggestion_items, n_results
        )
    return payload


def _search_scope_collection(
    repo_hash: str,
    worktree_hash: Optional[str],
    scope: str,
    query: str,
    n_results: int,
    match_mode: str,
    db_root: Optional[Path],
    query_embedding: Optional[List[float]],
    project_root: Optional[str] = None,
) -> Dict[str, Any]:
    """Query one verified scope store (no health gating, no auto-build)."""
    db_path = resolve_db_path(repo_hash, worktree_hash, scope, db_root=db_root)
    with _scope_read_lock(db_path):
        fetch_n = _search_fetch_count(scope, n_results, match_mode)
        items, _ = _query_active_layers(
            db_path, scope, query, fetch_n, query_embedding=query_embedding,
            strict_n=n_results if match_mode == "all_terms" else 0,
            closed_issues=_closed_issue_numbers(repo_hash, scope),
        )
    if scope == "specs":
        items = _spec_file_items(project_root, items, query, match_mode)
    strict_items, suggestion_items = _apply_match_mode(items, query, match_mode)
    payload = {
        _scope_result_key(scope): _format_scope_results(scope, strict_items, n_results),
    }
    if match_mode == "all_terms":
        payload["suggestions"] = _format_scope_results(scope, suggestion_items, n_results)
    return payload


def _search_failed_payload(
    affected_scopes: Sequence[str],
    stage: str,
    error: Exception,
) -> Dict[str, Any]:
    error_type = type(error).__name__[:64] or "Error"
    scopes = list(dict.fromkeys(affected_scopes))
    return {
        "ok": False,
        "error_code": "SEARCH_FAILED",
        "retryable": False,
        "error": (
            f"semantic search {stage} failed for scopes "
            f"[{', '.join(scopes)}] ({error_type})"
        ),
        "affected_scopes": scopes,
    }


def _action_search_multi_v2_pinned(
    held: contextlib.ExitStack,
    repo_hash: str,
    worktree_hash: Optional[str],
    project_root: Optional[str],
    query: str,
    n_results: int,
    scopes: Sequence[str],
    db_root: Optional[Path] = None,
    match_mode: str = "semantic",
    file_index_protocol: str = "legacy",
) -> Dict[str, Any]:
    """Versioned batch search across v2 scopes (Phase 70 FR-384).

    One process, one model load, one query encode for every requested scope
    (AS-2). Each scope is classified (fresh / stale / missing / corrupt)
    before searching: fresh and stale scopes are served from their verified
    stores, broken scopes are reported in ``scopes`` instead of failing the
    whole batch or silently returning empty results (FR-387 / FR-388). The
    Rust caller owns repair scheduling and the stale refresh queue.

    Timings separate View/health inspection, model loading, warm query encoding,
    scope search and batch payload assembly. Scope search includes store open,
    match filtering and per-scope formatting inside the existing search helpers;
    assembly measures combining those results, not their JSON serialization.
    ``verify_members`` is the Issue member re-read this request paid; it is
    already contained in ``index_read`` and ``query``, not added to them.
    """
    model_load_started = _MODEL_LOAD_MS
    verify_members_started = _VERIFY_MEMBERS_MS
    timings_ms = {
        "index_read": 0.0,
        "model_load": 0,
        "query_encode": 0.0,
        "query": 0.0,
        "assemble": 0.0,
        "verify_members": 0.0,
    }

    def timed(phase: str, action: Callable[[], Any]) -> Any:
        started = time.monotonic()
        model_load_before = _MODEL_LOAD_MS
        try:
            return action()
        finally:
            elapsed_ms = (time.monotonic() - started) * 1000
            if phase == "query_encode":
                elapsed_ms -= _MODEL_LOAD_MS - model_load_before
            timings_ms[phase] += max(0.0, elapsed_ms)

    def finish(result: Dict[str, Any]) -> Dict[str, Any]:
        started = time.monotonic()
        result["model_load_ms"] = _MODEL_LOAD_MS - model_load_started
        timings_ms["model_load"] = result["model_load_ms"]
        timings_ms["verify_members"] = _VERIFY_MEMBERS_MS - verify_members_started
        result["timings_ms"] = timings_ms
        timings_ms["assemble"] += (time.monotonic() - started) * 1000
        return result

    valid_scopes = {
        "issues",
        "specs",
        "memory",
        "discussions",
        "board",
        "works",
        "reports",
        "files",
        "files-docs",
    }
    if file_index_protocol not in {"legacy", "v2"}:
        raise ValueError(f"unknown file index protocol: {file_index_protocol}")
    invalid_scopes = [scope for scope in scopes if scope not in valid_scopes]
    if invalid_scopes:
        return finish({
            "ok": False,
            "error_code": "BAD_ARGS",
            "error": f"unsupported search scope {invalid_scopes[0]}",
        })
    v2_file_scopes = [
        scope for scope in scopes if scope in {"files", "files-docs"}
    ]
    pinned_file_view: Optional[Dict[str, Any]] = None
    file_selection: Optional[Dict[str, Any]] = None
    legacy_file_selections: Dict[str, Dict[str, Any]] = {}
    if file_index_protocol == "v2" and v2_file_scopes:
        if not worktree_hash:
            raise ValueError("file-index-v2 search requires worktree_hash")
        file_selection = timed(
            "index_read",
            lambda: _select_file_index_v2_view(
                repo_hash,
                worktree_hash,
                db_root,
                repair_corruption=True,
            ),
        )
        pinned_file_view = file_selection["view"]
        if pinned_file_view is None:
            unresolved: List[str] = []
            for scope in dict.fromkeys(v2_file_scopes):
                state, health = timed(
                    "index_read",
                    lambda: _classify_scope_for_search(
                        repo_hash, worktree_hash, scope, db_root=db_root
                    ),
                )
                if state in ("missing", "corrupt"):
                    unresolved.append(scope)
                    legacy_file_selections[scope] = {"state": state, **health}
                    continue
                legacy_file_selections[scope] = {
                    "state": "stale",
                    "reason": file_selection["reason"],
                    "fallback_source": "legacy",
                    "health": health,
                }
            if unresolved and all(scope in unresolved for scope in scopes):
                return finish({
                    "ok": False,
                    "error_code": "INDEX_NOT_READY",
                    "retryable": True,
                    "retry_after_ms": 250,
                    "waited_ms": 0,
                    "affected_scopes": unresolved,
                    "error": "file index v2 has no compatible readable corpus",
                })
    payload: Dict[str, Any] = {"ok": True}
    scope_states: Dict[str, Dict[str, Any]] = {}
    scope_results: Dict[str, Any] = {}
    stale_scopes: List[str] = []
    query_embedding: Optional[List[float]] = None

    def encode_query() -> List[float]:
        if pinned_file_view is not None:
            return timed(
                "query_encode",
                lambda: _encode_file_index_v2_query(pinned_file_view, query),
            )
        return timed(
            "query_encode",
            lambda: E5EmbeddingFunction().embed_query([query])[0],
        )

    def encoding_failed(error: Exception) -> Dict[str, Any]:
        return finish(_search_failed_payload(
            [candidate for candidate in scopes if candidate in valid_scopes],
            "query embedding",
            error,
        ))

    encoding_error: Optional[Exception] = None
    issues_path = resolve_db_path(repo_hash, None, "issues", db_root=db_root)
    if (any(scope in {"issues", "specs"} for scope in scopes)
            and _issue_generation_can_be_held(issues_path)):
        try:
            query_embedding = encode_query()
        except Exception as error:
            # Scopes that no query can reach still report their own state.
            encoding_error = error
        else:
            # Not held, every step works as it would alone and reports its own scope.
            with contextlib.suppress(Exception):
                timed("index_read", lambda: held.enter_context(_issue_generation_held(issues_path)))
    for scope in scopes:
        scope_worktree = worktree_hash if scope in WORKTREE_SCOPED else None
        is_v2_file_scope = (
            file_index_protocol == "v2" and scope in {"files", "files-docs"}
        )
        if is_v2_file_scope:
            if pinned_file_view is not None:
                assert file_selection is not None
                state, health = file_selection["state"], file_selection
            else:
                health = legacy_file_selections[scope]
                state = health["state"]
        else:
            state, health = timed(
                "index_read",
                lambda: _classify_scope_for_search(
                    repo_hash, scope_worktree, scope, db_root=db_root
                ),
            )
        if state in ("missing", "corrupt"):
            scope_states[scope] = {
                "state": state,
                "reason": health.get("reason", state),
            }
            continue
        if query_embedding is None:
            if encoding_error is not None:
                return encoding_failed(encoding_error)
            try:
                query_embedding = encode_query()
            except Exception as error:
                return encoding_failed(error)
        try:
            if is_v2_file_scope:
                if pinned_file_view is not None:
                    result = timed(
                        "query",
                        lambda: _search_file_index_v2_scope(
                            pinned_file_view,
                            scope,
                            query,
                            n_results,
                            match_mode,
                            query_embedding,
                        ),
                    )
                else:
                    result = timed(
                        "query",
                        lambda: _search_scope_collection(
                            repo_hash,
                            scope_worktree,
                            scope,
                            query,
                            n_results,
                            match_mode,
                            db_root,
                            query_embedding,
                        ),
                    )
            else:
                result = timed(
                    "query",
                    lambda: _search_scope_collection(
                        repo_hash,
                        scope_worktree,
                        scope,
                        query,
                        n_results,
                        match_mode,
                        db_root,
                        query_embedding,
                        **({"project_root": project_root} if scope == "specs" else {}),
                    ),
                )
        except Exception as error:
            if is_v2_file_scope:
                return finish(_search_failed_payload([scope], "query", error))
            # Phase 70a FR-400: query-contract failures (for example an
            # unsupported embedding scalar type) do not prove the verified
            # store is corrupt. Re-check the same canonical health source used
            # by status; only an actually missing/corrupt store enters repair.
            _forget_held_issue_records()
            try:
                current_state, current_health = timed(
                    "index_read",
                    lambda: _classify_scope_for_search(
                        repo_hash, scope_worktree, scope, db_root=db_root
                    ),
                )
            except Exception:
                current_state, current_health = state, health
            if current_state in ("missing", "corrupt"):
                scope_states[scope] = {
                    "state": current_state,
                    "reason": current_health.get("reason", current_state),
                }
                continue
            return finish(_search_failed_payload([scope], "query", error))
        assembly_started = time.monotonic()
        scope_states[scope] = {"state": state}
        if is_v2_file_scope:
            if pinned_file_view is not None:
                scope_states[scope]["view_id"] = pinned_file_view["view_id"]
            fallback_source = health.get("fallback_source")
            if fallback_source:
                scope_states[scope]["fallback_source"] = fallback_source
            if health.get("reason") != "ready":
                scope_states[scope]["reason"] = health.get("reason")
        if state == "stale":
            stale_scopes.append(scope)
        scope_results[scope] = result
        for key, value in result.items():
            if key == "suggestions":
                payload.setdefault("suggestions", {})[scope] = value
            else:
                payload[key] = value
        timings_ms["assemble"] += (time.monotonic() - assembly_started) * 1000
    assembly_started = time.monotonic()
    payload["scopes"] = scope_states
    payload["scope_results"] = scope_results
    if stale_scopes:
        payload["stale_scopes"] = stale_scopes
    timings_ms["assemble"] += (time.monotonic() - assembly_started) * 1000
    return finish(payload)


def action_search_multi_v2(
    repo_hash: str,
    worktree_hash: Optional[str],
    project_root: Optional[str],
    query: str,
    n_results: int,
    scopes: Sequence[str],
    db_root: Optional[Path] = None,
    match_mode: str = "semantic",
    file_index_protocol: str = "legacy",
) -> Dict[str, Any]:
    has_v2_file_scope = any(scope in {"files", "files-docs"} for scope in scopes)
    with contextlib.ExitStack() as held:
        if file_index_protocol == "v2" and has_v2_file_scope and worktree_hash:
            held.enter_context(_file_index_v2_reader_pin_if_present(repo_hash, worktree_hash, db_root))
        return _action_search_multi_v2_pinned(
            held,
            repo_hash,
            worktree_hash,
            project_root,
            query,
            n_results,
            scopes,
            db_root,
            match_mode,
            file_index_protocol,
        )


# ---------------------------------------------------------------------
# v2 status
# ---------------------------------------------------------------------


def _runtime_status_v2() -> Dict[str, Any]:
    try:
        asset_hash = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:16]
    except OSError:
        asset_hash = ""
    return {
        "healthy": True,
        "repaired": False,
        "reason": "ready",
        "asset_hash": asset_hash,
        "smoke_test": "passed",
    }


def _explicit_file_index_v2_status(
    repo_hash: str,
    worktree_hash: str,
    db_root: Optional[Path],
) -> Dict[str, Dict[str, Any]]:
    with _file_index_v2_reader_pin_if_present(
        repo_hash,
        worktree_hash,
        db_root,
    ):
        return _explicit_file_index_v2_status_pinned(
            repo_hash,
            worktree_hash,
            db_root,
        )


def _explicit_file_index_v2_status_pinned(
    repo_hash: str,
    worktree_hash: str,
    db_root: Optional[Path],
) -> Dict[str, Dict[str, Any]]:
    """Project the shared selector into additive, read-only scope health."""
    selection = _select_file_index_v2_view(
        repo_hash,
        worktree_hash,
        db_root,
        repair_corruption=False,
    )
    view = selection["view"]
    progress = _read_file_index_v2_build_progress(
        resolve_file_index_v2_root(repo_hash, db_root)
        / "worktrees" / _safe_artifact_id(worktree_hash) / "build-progress.json"
    )
    if view is not None:
        result: Dict[str, Dict[str, Any]] = {}
        for scope in ("files", "files-docs"):
            status: Dict[str, Any] = {
                "exists": True,
                "healthy": True,
                "repair_required": selection["repair_required"],
                "document_count": view["visible_counts"][scope],
                "reason": selection["reason"],
                "legacy_residue_detected": False,
                "last_repair_at": None,
                "view_id": view["view_id"],
            }
            if selection.get("fallback_source"):
                status["fallback_source"] = selection["fallback_source"]
            if progress is not None:
                status["build_progress"] = progress
            result[scope] = status
        return result

    result = {}
    for scope in ("files", "files-docs"):
        legacy = _scope_status_v2(
            repo_hash, worktree_hash, scope, db_root=db_root
        )
        if legacy.get("healthy") and not legacy.get("repair_required"):
            legacy = {
                **legacy,
                "healthy": True,
                "repair_required": True,
                "reason": selection["reason"],
                "fallback_source": "legacy",
            }
        else:
            legacy = {
                **legacy,
                "healthy": False,
                "repair_required": True,
                "reason": selection["reason"],
            }
        result[scope] = legacy
        if progress is not None:
            result[scope]["build_progress"] = progress
            if selection["reason"] == "view_head_missing":
                result[scope]["reason"] = "build_incomplete"
    return result


def action_status_v2(
    repo_hash: str,
    worktree_hash: Optional[str],
    db_root: Optional[Path] = None,
    worktree_hashes: Optional[Sequence[str]] = None,
    file_index_protocol: str = "legacy",
) -> dict:
    if file_index_protocol not in {"legacy", "v2"}:
        raise ValueError(f"unknown file index protocol: {file_index_protocol}")
    out: Dict[str, Any] = {
        "issues": _issue_status_v2(repo_hash, db_root=db_root),
        "specs": _scope_status_v2(repo_hash, None, "specs", db_root=db_root),
        "memory": _scope_status_v2(repo_hash, None, "memory", db_root=db_root),
        "discussions": _scope_status_v2(repo_hash, None, "discussions", db_root=db_root),
        "board": _scope_status_v2(repo_hash, None, "board", db_root=db_root),
        "works": _scope_status_v2(repo_hash, None, "works", db_root=db_root),
        "reports": _scope_status_v2(repo_hash, None, "reports", db_root=db_root),
    }
    if worktree_hash:
        if file_index_protocol == "v2":
            out.update(
                _explicit_file_index_v2_status(
                    repo_hash, worktree_hash, db_root
                )
            )
        else:
            for scope in ("files", "files-docs"):
                out[scope] = _scope_status_v2(
                    repo_hash, worktree_hash, scope, db_root=db_root
                )

    payload = {"ok": True, "runtime": _runtime_status_v2(), "status": out}
    if worktree_hashes:
        # Phase 70 FR-393 / AS-13: one batch process reports every requested
        # worktree so all-worktree status no longer spawns one Python per
        # worktree.
        if file_index_protocol == "v2":
            payload["worktrees"] = {
                hash_value: _explicit_file_index_v2_status(
                    repo_hash, hash_value, db_root
                )
                for hash_value in worktree_hashes
                if hash_value
            }
        else:
            payload["worktrees"] = {
                hash_value: {
                    scope: _scope_status_v2(
                        repo_hash, hash_value, scope, db_root=db_root
                    )
                    for scope in ("files", "files-docs")
                }
                for hash_value in worktree_hashes
                if hash_value
            }
    return payload


# =====================================================================
# Argparse + main
# =====================================================================


def _read_search_worker_message(
    connection: socket.socket, pending: Optional[bytearray] = None,
) -> Dict[str, Any]:
    """Read one bounded ASCII/UTF-8 JSON line from the local transport."""
    frame = pending if pending is not None else bytearray()
    limit = 16 * 1024 * 1024
    while True:
        newline = frame.find(b"\n")
        if 0 <= newline <= limit:
            line = bytes(frame[:newline])
            remainder = frame[newline + 1:]
            if pending is None and remainder:
                raise ValueError("unexpected data after search worker request")
            frame[:] = remainder
            payload = json.loads(line)
            if not isinstance(payload, dict):
                raise ValueError("search worker message must be an object")
            return payload
        if len(frame) > limit:
            raise ValueError("search worker message is too large")
        chunk = connection.recv(65536)
        if not chunk:
            raise ConnectionError("search worker connection closed")
        frame.extend(chunk)


_WORKER_REFRESH_ENV = ("GWT_INDEX_REFRESH_YIELD_AT_MS", "GWT_INDEX_REFRESH_RUN_ID")


@contextlib.contextmanager
def _worker_refresh_environment(context: Dict[str, Any]) -> Iterator[None]:
    if (not isinstance(context, dict) or set(context) - set(_WORKER_REFRESH_ENV)
            or any(value is not None and not isinstance(value, str) for value in context.values())):
        raise ValueError("invalid worker refresh context")
    previous = {key: os.environ.get(key) for key in _WORKER_REFRESH_ENV}
    try:
        for key in _WORKER_REFRESH_ENV:
            value = context.get(key)
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        yield
    finally:
        for key, value in previous.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value


def _is_background_index_request(arguments: Dict[str, Any]) -> bool:
    action = arguments.get("action", "")
    return (
        (arguments.get("qos") or default_qos_for_action(action)) == "background"
        and (action == "index-issues" or (
            action == "index-files" and arguments.get("file_index_protocol") == "v2"
        ))
    )


def _index_action_payload(action: str, arguments: Dict[str, Any]) -> Dict[str, Any]:
    common = dict(
        repo_hash=arguments["repo_hash"], project_root=arguments["project_root"],
        db_root=Path(arguments["db_root"]) if arguments.get("db_root") else None,
        qos=arguments.get("qos") or default_qos_for_action(action),
        mode=arguments.get("mode", "full"),
    )
    if action == "index-issues":
        return action_index_issues_v2(
            **common, respect_ttl=arguments.get("respect_ttl", False),
            repair=arguments.get("repair", False),
        )
    scope = arguments.get("scope") or ("files-docs" if action == "index-files-docs" else "files")
    global _LOAD_MODEL_FIRST
    if _LOAD_MODEL_FIRST:
        _LOAD_MODEL_FIRST = False
        if FILE_INDEX_V2_MODEL_REVISION not in (_MODEL_CACHE or {}):
            _get_embedding_model(FILE_INDEX_V2_MODEL_REVISION)
            if "GWT_INDEX_REFRESH_YIELD_AT_MS" in os.environ:
                # Reading the project again may not fit after the load. This
                # process keeps the model, so the next refresh has all its time.
                return {**_file_index_v2_yielded_result(scope, 0, 0, 0), "budget_exhausted": True}
    return action_index_files_v2(
        **common, worktree_hash=arguments.get("worktree_hash") or "",
        scope=scope,
        file_index_protocol=arguments.get("file_index_protocol", "legacy"),
    )


def _clear_search_worker_read_clients() -> None:
    if _SEARCH_WORKER_READ_CLIENTS is not None:
        retained = list(_SEARCH_WORKER_READ_CLIENTS.values())
        _SEARCH_WORKER_READ_CLIENTS.clear()
        for _, client, _ in retained:
            _close_chroma_client(client)


def _spawn_search_worker(worker_dir: Path, qos: str) -> subprocess.Popen:
    """Start a resident worker; an interactive one outlives its first caller.

    Issue #7493: the caller's deadline kills its whole process tree. A cold
    interactive worker inside that tree lost its model load on every attempt
    and never became warm, so it leaves the tree. Background workers stay
    inside it: their index work must end with the caller's lease.
    """
    command = [sys.executable, str(Path(__file__).resolve()),
               "--action", "serve-search-worker", "--worker-dir", str(worker_dir),
               "--qos", qos]
    options: Dict[str, Any] = dict(
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        close_fds=True,
    )
    detached = qos == "interactive"
    if os.name != "nt":
        return subprocess.Popen(command, start_new_session=detached, **options)
    hidden = subprocess.CREATE_NO_WINDOW
    if detached:
        try:
            return subprocess.Popen(
                command, creationflags=hidden | subprocess.CREATE_BREAKAWAY_FROM_JOB, **options)
        except OSError:
            pass  # The enclosing Job forbids breakaway; stay inside it.
    return subprocess.Popen(command, creationflags=hidden, **options)


def _search_worker_request(args: argparse.Namespace) -> Dict[str, Any]:
    """Reuse one model process while Rust retains the request's heavy lease."""
    qos = args.qos or default_qos_for_action(args.action)
    identity = _sha256_json({
        "script": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "python": str(Path(sys.executable).resolve()),
        "prefix": str(Path(sys.prefix).resolve()),
        "fake_embedding": os.environ.get("GWT_INDEX_FAKE_EMBEDDING", ""),
        "qos": qos,
    })
    worker_dir = (Path(args.worker_dir) if getattr(args, "worker_dir", None) else
                  _gwt_home() / "runtime" / "search-workers" / identity)
    endpoint_path = worker_dir / "endpoint.json"

    def connect():
        endpoint = json.loads(endpoint_path.read_text(encoding="utf-8"))
        if endpoint.get("qos", "interactive") != qos:
            raise RuntimeError("search worker QoS mismatch")
        port, token = endpoint["port"], endpoint["token"]
        if not isinstance(port, int) or not isinstance(token, str):
            raise ValueError("invalid search worker endpoint")
        connection = socket.create_connection(("127.0.0.1", port), timeout=1)
        connection.settimeout(None)  # Rust owns the request deadline.
        return connection, token

    # Only startup is locked: the existing host-wide heavy lease serializes
    # searches. Never replay a request after sending it to a worker.
    with acquire_lock(worker_dir):
        try:
            connection, token = connect()
        except (OSError, ValueError, KeyError, TypeError):
            process = _spawn_search_worker(worker_dir, qos)
            deadline = time.monotonic() + 10
            while True:
                try:
                    connection, token = connect()
                    break
                except (OSError, ValueError, KeyError, TypeError) as error:
                    if process.poll() is not None or time.monotonic() >= deadline:
                        if process.poll() is None:
                            process.terminate()
                        try:
                            process.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            process.kill()
                            process.wait()
                        raise RuntimeError("search worker failed to start") from error
                    time.sleep(0.1)

    with connection:
        arguments = dict(vars(args))
        if _is_background_index_request(arguments):
            for key in ("project_root", "db_root"):
                if arguments.get(key):
                    arguments[key] = str(Path(arguments[key]).resolve())
        request = {"token": token, "args": arguments, "refresh_context": {
            key: os.environ.get(key) for key in _WORKER_REFRESH_ENV
        }}
        connection.sendall(json.dumps(request, ensure_ascii=True).encode("ascii") + b"\n")
        pending = bytearray()
        while True:
            payload = _read_search_worker_message(connection, pending)
            if set(payload) != {"worker_progress"}:
                if pending:
                    raise ValueError("unexpected data after search worker result")
                return payload
            if not isinstance(payload["worker_progress"], dict):
                raise ValueError("invalid worker progress")
            emit_progress(payload["worker_progress"])


def _serve_search_worker(worker_dir: Path, idle_timeout: float = 300, qos: str = "interactive") -> int:
    """Serve searches or background index requests; release models after idle expiry."""
    global _SEARCH_WORKER_ENDPOINT, _SEARCH_WORKER_QOS, emit_progress, _FILE_INDEX_V2_YIELDED
    global _SEARCH_WORKER_ABANDONED
    _SEARCH_WORKER_QOS = qos
    worker_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
    worker_dir.chmod(0o700)
    endpoint_path = worker_dir / "endpoint.json"
    token = secrets.token_hex(32)
    pid = os.getpid()
    with _search_worker_read_clients(), socket.socket(socket.AF_INET, socket.SOCK_STREAM) as server:
        server.bind(("127.0.0.1", 0))
        server.listen(1)
        server.settimeout(idle_timeout)
        _write_json_atomic(endpoint_path, {
            "pid": pid, "port": server.getsockname()[1], "token": token,
            "model_state": "cold", "model_load_ms": 0, "qos": qos,
        })
        endpoint_path.chmod(0o600)
        _SEARCH_WORKER_ENDPOINT = endpoint_path
        try:
            while True:
                try:
                    connection, _ = server.accept()
                except socket.timeout:
                    return 0
                with connection:
                    completed = threading.Event()
                    previous_progress = emit_progress
                    index_request = False
                    disconnect_watcher = None
                    try:
                        connection.settimeout(10)
                        request = _read_search_worker_message(connection)
                        supplied_token = request.get("token")
                        arguments = request.get("args")
                        if (
                            not isinstance(supplied_token, str)
                            or not secrets.compare_digest(supplied_token, token)
                            or not isinstance(arguments, dict)
                            or not isinstance(arguments.get("action"), str)
                            or not arguments.get("repo_hash")
                        ):
                            raise ValueError("invalid search worker request")
                        action = arguments.get("action")
                        index_request = _is_background_index_request(arguments)
                        if ((arguments.get("qos") or default_qos_for_action(action)) != qos
                                or (index_request and not arguments.get("project_root"))
                                or (not index_request and (
                                    action != "search-multi" or not arguments.get("query")))):
                            raise ValueError("invalid search worker request")
                        connection.settimeout(None)

                        abandoned = threading.Event()
                        _SEARCH_WORKER_ABANDONED = None if index_request else abandoned

                        def cancel_on_disconnect(connection=connection, completed=completed,
                                                 abandoned=abandoned, cold_search=not index_request):
                            try:
                                connection.recv(1)
                            except OSError:
                                pass
                            if completed.is_set():
                                return
                            # A killed/timed-out Rust caller has dropped its
                            # heavy lease. No embedding may outlive it.
                            abandoned.set()
                            if cold_search and _MODEL_LOADING:
                                # Issue #7493: only a model load in progress
                                # may finish; `_get_embedding_model` then
                                # refuses the abandoned request before it can
                                # embed.
                                if completed.wait(_COLD_START_GRACE_SECONDS):
                                    return
                            os._exit(1)

                        disconnect_watcher = threading.Thread(target=cancel_on_disconnect, daemon=True)
                        disconnect_watcher.start()
                        with _worker_refresh_environment(request.get("refresh_context", {})):
                            if index_request:
                                _FILE_INDEX_V2_YIELDED = False
                                _clear_search_worker_read_clients()

                                def forward_progress(progress):
                                    connection.sendall(json.dumps({"worker_progress": progress},
                                                                 ensure_ascii=True).encode("ascii") + b"\n")

                                emit_progress = forward_progress
                                payload = _index_action_payload(action, arguments)
                            else:
                                payload = action_search_multi_v2(
                                    repo_hash=arguments["repo_hash"],
                                    worktree_hash=arguments.get("worktree_hash") or None,
                                    project_root=arguments.get("project_root") or None,
                                    query=arguments["query"],
                                    n_results=arguments.get("n_results", 10),
                                    scopes=[scope.strip() for scope in arguments.get("scopes", "").split(",") if scope.strip()],
                                    match_mode=arguments.get("match_mode", "semantic"),
                                    db_root=Path(arguments["db_root"]) if arguments.get("db_root") else None,
                                    file_index_protocol=arguments.get("file_index_protocol", "legacy"),
                                )
                    except ValueError as error:
                        payload = {"ok": False, "error_code": "BAD_ARGS", "error": str(error)}
                    except Exception as error:
                        payload = {"ok": False, "error_code": "RUNTIME_ERROR", "error": str(error)}
                    finally:
                        _SEARCH_WORKER_ABANDONED = None
                        emit_progress = previous_progress
                        if index_request:
                            _clear_search_worker_read_clients()
                            _FILE_INDEX_V2_YIELDED = False
                        completed.set()
                    payload["worker_pid"] = pid
                    try:
                        connection.sendall(json.dumps(payload, ensure_ascii=True).encode("ascii") + b"\n")
                    except OSError:
                        pass
                    finally:
                        # Winsock forbids close concurrent with the watcher's
                        # recv. Send FIN, then let the client close after its
                        # terminal frame before releasing this socket.
                        with contextlib.suppress(OSError):
                            connection.shutdown(socket.SHUT_WR)
                        if disconnect_watcher is not None and disconnect_watcher.is_alive():
                            disconnect_watcher.join(timeout=1)
                            if disconnect_watcher.is_alive():
                                with contextlib.suppress(OSError):
                                    connection.shutdown(socket.SHUT_RDWR)
                                disconnect_watcher.join(timeout=1)
                                if disconnect_watcher.is_alive():
                                    # No active work remains; do not close a
                                    # socket still used by a stuck watcher.
                                    os._exit(1)
        finally:
            _SEARCH_WORKER_ENDPOINT = None
            # A stale worker must never erase a replacement worker's endpoint.
            with contextlib.suppress(OSError, ValueError):
                if json.loads(endpoint_path.read_text(encoding="utf-8")).get("pid") == pid:
                    endpoint_path.unlink()


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="gwt ChromaDB index helper")
    parser.add_argument(
        "--action",
        required=True,
        choices=[
            "probe",
            "index-files",
            "index-files-docs",
            "search-files",
            "search-files-docs",
            "index",
            "search",
            "status",
            "index-issues",
            "search-issues",
            "index-specs",
            "search-specs",
            "index-memory",
            "search-memory",
            "index-discussions",
            "search-discussions",
            "index-board",
            "search-board",
            "index-works",
            "search-works",
            "index-reports",
            "search-reports",
            "search-multi",
            "serve-search-worker",
        ],
    )
    parser.add_argument("--project-root", default="")
    parser.add_argument("--worker-dir", default="")
    parser.add_argument("--db-path", default="")
    parser.add_argument("--query", default="")
    parser.add_argument("--n-results", type=int, default=10)
    # Phase 8 flags
    parser.add_argument("--repo-hash", dest="repo_hash", default="")
    parser.add_argument("--worktree-hash", dest="worktree_hash", default="")
    parser.add_argument(
        "--scope",
        default="",
        choices=["", "issues", "specs", "files", "files-docs", "memory", "discussions", "board", "works", "reports"],
    )
    parser.add_argument("--scopes", default="")
    parser.add_argument("--match-mode", default="semantic", choices=["semantic", "all_terms"])
    parser.add_argument("--mode", default="full", choices=["full", "incremental"])
    parser.add_argument("--no-auto-build", dest="no_auto_build", action="store_true")
    parser.add_argument("--respect-ttl", dest="respect_ttl", action="store_true")
    parser.add_argument("--repair", action="store_true")
    # Phase 70 (Issue #3264): QoS profile for thread caps / process priority.
    parser.add_argument(
        "--qos",
        default=None,
        choices=["background", "interactive"],
    )
    # Explicit index root override (defaults to ~/.gwt/index).
    parser.add_argument("--db-root", dest="db_root", default="")
    # Phase 70 AS-13: batch all-worktree status in one process.
    parser.add_argument("--worktree-hashes", dest="worktree_hashes", default="")
    parser.add_argument(
        "--file-index-protocol",
        dest="file_index_protocol",
        default="legacy",
        choices=["legacy", "v2"],
    )
    return parser.parse_args()


def _dispatch_v2(action: str, args: argparse.Namespace) -> int:
    """Phase 8 v2 dispatcher."""
    repo_hash = args.repo_hash
    worktree_hash = args.worktree_hash or None
    db_root = Path(args.db_root) if getattr(args, "db_root", "") else None

    try:
        if action == "status":
            worktree_hashes = [
                value.strip()
                for value in (args.worktree_hashes or "").split(",")
                if value.strip()
            ]
            emit(
                action_status_v2(
                    repo_hash,
                    worktree_hash,
                    db_root=db_root,
                    worktree_hashes=worktree_hashes or None,
                    file_index_protocol=args.file_index_protocol,
                )
            )
            return 0

        if action in ("index-issues", "index-files", "index-files-docs"):
            if not args.project_root:
                emit({"ok": False, "error_code": "BAD_ARGS", "error": "--project-root is required"})
                return 2
            result = _index_action_payload(action, vars(args))
            emit(result)
            return (0 if result.get("ok") else 1) if action == "index-issues" else 0

        if action == "index-specs":
            if not args.project_root:
                emit({"ok": False, "error_code": "BAD_ARGS", "error": "--project-root is required"})
                return 2
            emit(
                action_index_specs_v2(
                    project_root=args.project_root,
                    repo_hash=repo_hash,
                    worktree_hash=worktree_hash or "",
                    mode=args.mode,
                    db_root=db_root,
                    qos=args.qos or default_qos_for_action(action),
                )
            )
            return 0

        if action == "index-memory":
            if not args.project_root:
                emit({"ok": False, "error_code": "BAD_ARGS", "error": "--project-root is required"})
                return 2
            emit(
                action_index_memory_v2(
                    project_root=args.project_root,
                    repo_hash=repo_hash,
                    worktree_hash=None,
                    mode=args.mode,
                    db_root=db_root,
                    qos=args.qos or default_qos_for_action(action),
                )
            )
            return 0

        if action == "index-discussions":
            if not args.project_root:
                emit({"ok": False, "error_code": "BAD_ARGS", "error": "--project-root is required"})
                return 2
            emit(
                action_index_discussions_v2(
                    project_root=args.project_root,
                    repo_hash=repo_hash,
                    worktree_hash=None,
                    mode=args.mode,
                    db_root=db_root,
                    qos=args.qos or default_qos_for_action(action),
                )
            )
            return 0

        if action == "index-board":
            emit(
                action_index_board_v2(
                    repo_hash=repo_hash,
                    project_root=args.project_root or None,
                    mode=args.mode,
                    db_root=db_root,
                    qos=args.qos or default_qos_for_action(action),
                )
            )
            return 0

        if action == "index-works":
            emit(
                action_index_works_v2(
                    project_root=args.project_root or None,
                    repo_hash=repo_hash,
                    worktree_hash=None,
                    mode=args.mode,
                    db_root=db_root,
                    qos=args.qos or default_qos_for_action(action),
                )
            )
            return 0

        if action == "index-reports":
            emit(
                action_index_reports_v2(
                    repo_hash=repo_hash,
                    project_root=args.project_root or None,
                    mode=args.mode,
                    db_root=db_root,
                    qos=args.qos or default_qos_for_action(action),
                )
            )
            return 0

        if action == "search-multi":
            if not args.query:
                emit({"ok": False, "error_code": "BAD_ARGS", "error": "--query is required"})
                return 2
            scopes = [scope.strip() for scope in args.scopes.split(",") if scope.strip()]
            emit(
                action_search_multi_v2(
                    repo_hash=repo_hash,
                    worktree_hash=worktree_hash,
                    project_root=args.project_root or None,
                    query=args.query,
                    n_results=args.n_results,
                    scopes=scopes,
                    match_mode=args.match_mode,
                    db_root=db_root,
                    file_index_protocol=args.file_index_protocol,
                )
            )
            return 0

        if action in (
            "search-files",
            "search-files-docs",
            "search-specs",
            "search-issues",
            "search-memory",
            "search-discussions",
            "search-board",
            "search-works",
            "search-reports",
        ):
            if not args.query:
                emit({"ok": False, "error_code": "BAD_ARGS", "error": "--query is required"})
                return 2
            emit(
                action_search_v2(
                    action=action,
                    repo_hash=repo_hash,
                    worktree_hash=worktree_hash,
                    project_root=args.project_root or None,
                    query=args.query,
                    n_results=args.n_results,
                    no_auto_build=args.no_auto_build,
                    match_mode=args.match_mode,
                    db_root=db_root,
                    file_index_protocol=args.file_index_protocol,
                )
            )
            return 0

        emit({"ok": False, "error_code": "BAD_ARGS", "error": f"unknown v2 action {action}"})
        return 2
    except ValueError as exc:
        emit({"ok": False, "error_code": "BAD_ARGS", "error": str(exc)})
        return 2
    except Exception as exc:
        emit({"ok": False, "error_code": "RUNTIME_ERROR", "error": str(exc)})
        return 1


def main() -> int:
    global _FILE_INDEX_V2_YIELDED
    args = parse_args()

    try:
        action = {
            "index": "index-files",
            "search": "search-files",
        }.get(args.action, args.action)

        # Phase 70 FR-385: thread caps / priority must be in place before any
        # action can trigger the lazy model import.
        configure_qos_threads(
            args.qos or default_qos_for_action(action),
            single_query=action in {"search-multi", "serve-search-worker"},
        )

        if action == "serve-search-worker":
            if not args.worker_dir:
                raise ValueError("--worker-dir is required")
            return _serve_search_worker(Path(args.worker_dir), qos=args.qos or "interactive")

        # Issue #2933: when the caller omitted --repo-hash (e.g. an agent pane
        # whose launch env did not export GWT_REPO_HASH / GWT_WORKTREE_HASH)
        # but did pass --project-root, derive the hashes here so the v2 search
        # pipeline engages instead of failing with "--db-path is required".
        if not args.repo_hash and args.project_root:
            derived = _derive_hashes_from_project_root(args.project_root)
            if derived:
                args.repo_hash = derived["repo_hash"]
                if not args.worktree_hash:
                    args.worktree_hash = derived["worktree_hash"]

        # Phase 8: when --repo-hash is supplied, dispatch the v2 action layer.
        if args.repo_hash:
            index_request = _is_background_index_request(vars(args))
            if action == "search-multi" or index_request:
                if action == "search-multi" and not args.query:
                    emit({"ok": False, "error_code": "BAD_ARGS", "error": "--query is required"})
                    return 2
                if index_request and not args.project_root:
                    emit({"ok": False, "error_code": "BAD_ARGS", "error": "--project-root is required"})
                    return 2
                try:
                    payload = _search_worker_request(args)
                except (OSError, ValueError, RuntimeError):
                    payload = {
                        "ok": False,
                        "error_code": "RUNTIME_ERROR" if index_request else "SEARCH_UNAVAILABLE",
                        "retryable": True,
                        "reason": "search worker transport failed",
                        "retry_after_ms": 250,
                    }
                emit(payload)
                if index_request and payload.get("ok") is True and payload.get("yielded") is True:
                    _FILE_INDEX_V2_YIELDED = True
                return 0 if payload.get("ok") else 1
            return _dispatch_v2(action, args)

        if action == "probe":
            emit(action_probe())
            return 0

        if action == "index-files":
            if not args.project_root:
                emit({"ok": False, "error": "--project-root is required for index-files"})
                return 2
            if not args.db_path:
                emit({"ok": False, "error": "--db-path is required for index-files"})
                return 2
            emit(action_index(args.project_root, args.db_path))
            return 0

        if action == "search-files":
            if not args.db_path:
                emit({"ok": False, "error": "--db-path is required for search-files"})
                return 2
            if not args.query:
                emit({"ok": False, "error": "--query is required for search-files"})
                return 2
            emit(action_search(args.db_path, args.query, args.n_results))
            return 0

        if action == "search-files-docs":
            if not args.db_path:
                emit({"ok": False, "error": "--db-path is required for search-files-docs"})
                return 2
            if not args.query:
                emit({"ok": False, "error": "--query is required for search-files-docs"})
                return 2
            emit(action_search_docs(args.db_path, args.query, args.n_results))
            return 0

        if action == "status":
            if not args.db_path:
                emit({"ok": False, "error": "--db-path is required for status"})
                return 2
            emit(action_status(args.db_path))
            return 0

        if action == "index-issues":
            if not args.project_root:
                emit({"ok": False, "error": "--project-root is required for index-issues"})
                return 2
            if not args.db_path:
                emit({"ok": False, "error": "--db-path is required for index-issues"})
                return 2
            emit(action_index_issues(args.project_root, args.db_path))
            return 0

        if action == "search-issues":
            if not args.db_path:
                emit({"ok": False, "error": "--db-path is required for search-issues"})
                return 2
            if not args.query:
                emit({"ok": False, "error": "--query is required for search-issues"})
                return 2
            emit(action_search_issues(args.db_path, args.query, args.n_results))
            return 0

        if action == "index-specs":
            if not args.project_root:
                emit({"ok": False, "error": "--project-root is required for index-specs"})
                return 2
            if not args.db_path:
                emit({"ok": False, "error": "--db-path is required for index-specs"})
                return 2
            emit(action_index_specs(args.project_root, args.db_path))
            return 0

        if action == "search-specs":
            if not args.db_path:
                emit({"ok": False, "error": "--db-path is required for search-specs"})
                return 2
            if not args.query:
                emit({"ok": False, "error": "--query is required for search-specs"})
                return 2
            emit(action_search_specs(args.db_path, args.query, args.n_results))
            return 0

        emit({"ok": False, "error": f"Unsupported action: {action}"})
        return 2

    except Exception as exc:
        emit({"ok": False, "error": str(exc)})
        return 1


if __name__ == "__main__":
    exit_code = main()
    if exit_code == 0 and _FILE_INDEX_V2_YIELDED:
        # Issue #5782: the yielded action has closed Chroma, persisted its CAS
        # checkpoint and unwound its locks. Avoid seconds of unused PyTorch
        # interpreter teardown; the parent still reaps us before releasing the
        # heavy lease (FR-417). Other success/failure paths retain normal exit.
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(0)
    raise SystemExit(exit_code)
