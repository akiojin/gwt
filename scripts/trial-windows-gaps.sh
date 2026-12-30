#!/usr/bin/env bash
# usage: trial-windows-gaps.sh <run-op> <package> <kind> <target> <filter...>
op=$1 pkg=$2 kind=$3 name=$4; shift 4
for filter in "$@"; do
  f=(); [ "$filter" = ALL ] || f=("$filter")
  s=$(date +%s)
  timeout 600 node scripts/ci-windows-tests.mjs "$op" "$pkg" "$kind" "$name" "${f[@]}" > out.log 2>&1; rc=$?
  echo "GAP $pkg/$name $filter $(( $(date +%s) - s ))s rc=$rc $(grep -E '^test result' out.log | head -1)"
  if [ $rc -ne 0 ]; then echo "::group::$filter"; grep -E '\.\.\. FAILED|panicked|over 60' -A3 out.log | cut -c1-500 | head -60; tail -n 5 out.log; echo "::endgroup::"; fi
done
exit 0
