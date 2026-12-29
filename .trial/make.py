# Builds a small crate from the very lines of the pull request, for tests on macOS.
import re, sys, pathlib
src, out = map(pathlib.Path, sys.argv[1:3])
base = src / "crates/gwt/src"
whole = (base / "project_work_events.rs").read_text()
def item(start):
    at = whole.index(start)
    # take the doc comments and attributes above
    lines = whole[:at].split("\n")
    n = len(lines) - 1
    while n and re.match(r"\s*(///|#\[)", lines[n - 1]): n -= 1
    begin = len("\n".join(lines[:n])) + (1 if n else 0)
    end = whole.index("\n}\n", at) + 3
    return whole[begin:end]
parts = [item(s) for s in (
    "fn buckets_stand_as(", "fn settled_buckets(", "fn settled_buckets_in_one_go(", "fn stood_still(",
    "struct ShardDirStamp {", "struct ShardDirIdentity {", "impl ShardDirStamp {",
    "fn shard_buckets_digest(", "fn is_work_event_bucket_name(")]
settle = re.search(r"^const SHARD_DIR_MEMO_SETTLE.*?;\n", whole, re.M | re.S).group(0)
tests = (base / "project_work_events/incremental_tests.rs").read_text()
at = tests.index("/// macOS is asked for all buckets of a store in one go")
theirs = tests[at:]
(out / "src/pwe").mkdir(parents=True, exist_ok=True)
(out / "src/pwe/folder_listing.rs").write_text((base / "project_work_events/folder_listing.rs").read_text())
(out / "src/pwe/incremental.rs").write_text("#[cfg(test)]\nmod tests {\n" + theirs + "\n}\n")
(out / "src/pwe/mine.rs").write_text(pathlib.Path(__file__).with_name("mine.rs").read_text())
(out / "src/lib.rs").write_text("#![allow(dead_code)]\nmod pwe;\n")
(out / "src/pwe/mod.rs").write_text(
    "use std::{collections::BTreeMap, path::Path};\n"
    "#[cfg(any(target_os = \"macos\", all(test, unix)))]\nmod folder_listing;\nmod incremental;\n#[cfg(test)]\nmod mine;\n"
    "fn content_fingerprint(text: &str) -> String { text.to_owned() }\n" + settle + "\n".join(parts))
(out / "Cargo.toml").write_text('[package]\nname = "one-go"\nversion = "0.0.0"\nedition = "2021"\n[workspace]\n[dependencies]\nlibc = "=0.2.192"\nserde = { version = "1", features = ["derive"] }\nserde_json = "1"\n[dev-dependencies]\ntempfile = "3"\n')
