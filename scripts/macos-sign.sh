#!/usr/bin/env bash
# Sign one macOS file or bundle, with the time stamp Apple gives.
#
# Usage: scripts/macos-sign.sh [codesign option ...] <path>
#
# codesign asks a server of Apple for the time. When that server gives none,
# codesign refuses to sign, and a build of half an hour was lost
# (v9.187.0-rc.471). Only that refusal is tried again, at most three times in
# all. Any other failure stops at once, and nothing is ever signed without the
# stamp or with another identity.
set -euo pipefail

: "${GWT_CODESIGN_IDENTITY:?the identity to sign with is not set}"
if [[ $# -eq 0 ]]; then
  echo "usage: $0 [codesign option ...] <path>" >&2
  exit 2
fi
target="${!#}"
wait_seconds="${GWT_SIGN_RETRY_SECONDS:-30}"

for attempt in 1 2 3; do
  if output="$(codesign --force --timestamp --sign "$GWT_CODESIGN_IDENTITY" "$@" 2>&1)"; then
    [[ -z "$output" ]] || printf '%s\n' "$output"
    # A signature with only this computer's own clock says "Signed Time=".
    if ! codesign --display --verbose=4 "$target" 2>&1 | grep '^Timestamp=' >/dev/null; then
      echo "$target: signed without the time stamp of Apple" >&2
      exit 1
    fi
    exit 0
  else
    status=$?
  fi
  printf '%s\n' "$output" >&2
  case "${output##*$'\n'}" in
    *": A timestamp was expected but was not found." | *": The timestamp service is not available.") ;;
    *) exit "$status" ;;
  esac
  echo "Apple gave no time stamp (attempt $attempt of 3)" >&2
  if [[ "$attempt" -lt 3 ]]; then
    sleep "$((wait_seconds * attempt))"
  fi
done
exit 1
