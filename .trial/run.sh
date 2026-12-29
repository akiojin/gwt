#!/bin/bash
# The tests on the lines as they are, then with one thing broken at a time.
cd "$(dirname "$0")/crate" || exit 1
f=src/pwe/folder_listing.rs m=src/pwe/mod.rs
echo "== as it is"; cargo test --release -- --nocapture 2>&1 | grep -vE "Compiling|warning|note|help" ; code=${PIPESTATUS[0]}
broken() { # name, file, perl
  cp "$2" keep; perl -0pi -e "$3" "$2"
  if cmp -s keep "$2"; then echo "== $1: NOTHING CHANGED"; else
  for whose in "--skip mine" "mine"; do
    out=$(cargo test --release -- $whose 2>&1); echo "== $1 [$whose]: $(grep -E '^test result: .* [0-9]+ filtered' <<<"$out" | head -1 | cut -c1-70) $(grep -E '^test .*FAILED|^error' <<<"$out" | tr '\n' ' ')"
  done; fi
  cp keep "$2"
}
broken "always stands when answered" $m 's/settled_buckets_in_one_go\(events_dir\)\.is_some_and\(stand\)/settled_buckets_in_one_go(events_dir).is_some()/'
broken "fresh folders accepted" $m 's/if !stood_still\(identity\.modified\)/if false \&\& !stood_still(identity.modified)/'
broken "links accepted" $m 's/ListedKind::File => \{\}\n\s*ListedKind::Folder \| ListedKind::Other/ListedKind::File | ListedKind::Other => {}\n ListedKind::Folder/'
broken "strange folders accepted" $m 's/ListedKind::File => \{\}\n\s*ListedKind::Folder \| ListedKind::Other => return None/ListedKind::File | ListedKind::Folder => {}\n ListedKind::Other => return None/'
broken "change time is the write time" $f 's/let changed = fields\.time\(\)\?;/let _ = fields.time()?; let changed = modified;/'
broken "only the first answer" $f 's/count => read\(&answer, count, &mut entries\)\?,/count => { read(\&answer, count, \&mut entries)?; return Some(entries); }/'
broken "what is lacking is not looked at" $f 's/if returned != \[[^\]]*\]/if returned.contains(\&None)/'
broken "never one by one" $m 's/\n    settled_buckets\(events_dir\)\.is_some_and\(stand\)/\n    cfg!(not(target_os = "macos")) \&\& settled_buckets(events_dir).is_some_and(stand)/'
broken "inode left out" $f 's/inode: fields\.u64\(\)\?,/inode: fields.u64()? * 0,/'
exit $code
