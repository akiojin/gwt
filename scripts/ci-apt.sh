#!/usr/bin/env bash
#
# Bounded apt-get for CI and local Linux installs (Issue #3701, Issue #4191).
#
# GitHub-hosted Ubuntu images often run unattended-upgrades just after boot
# and hold /var/lib/dpkg/lock-frontend. A bare `apt-get` then either fails
# immediately (`Could not get lock`) or waits without a deadline. This
# wrapper waits for the lock with a greppable log line, then runs apt-get
# with DPkg::Lock::Timeout so a lock that reappears mid-transaction still
# cannot hang the job.
#
# Issue #4191 added the rest. `Install tray + GTK dependencies (Linux)` is the
# first step of `Test (Rust)`, the only job that runs the whole workspace
# suite, and it used to run under a 5-minute GitHub step cap. Measured across
# the last 60 green runs the step takes p50 29s, p90 48s, p95 60s, max 106s,
# so that cap was ~3x the worst healthy run: a step that hit it was a stalled
# mirror, not a slow one, and the job then reported FAILURE having executed
# zero tests -- indistinguishable from a code failure.
#
# Raising the cap alone would not fix that, so the deadline now lives here:
#
#   * GWT_APT_TOTAL_DEADLINE bounds the whole invocation,
#   * a failed attempt is retried inside that deadline,
#   * GWT_APT_CACHE_DIR keeps the downloaded .debs so a warm CI cache
#     installs without touching a mirror,
#   * and giving up is reported as a dependency-install failure, in the log
#     and in the GitHub job summary, so "no tests ran" is legible at a glance.
#
# The workflow `timeout-minutes` is only the outer net and must stay above the
# total deadline; if GitHub kills the step first, none of the reporting above
# ever runs. crates/gwt/tests/ci_linux_dependency_install_contract_test.rs
# pins that relationship.
#
# Issue #4268 is what was left after all of that. The retries did not help:
# run 34575831565 burned all three attempts on one stall, and the log read
#
#   Need to get 59.2 MB of archives.
#   Get:1 file:/etc/apt/apt-mirrors.txt Mirrorlist [144 B]
#   <239 seconds of silence>
#
# with the archive cache reported as `Cache not found for input keys`. Not one
# byte of the 59.2 MB arrived. apt has no acquire timeout by default, so a
# mirror that accepts the connection and then stops sending is waited on
# forever: the `timeout` below was the only cut-off, it took the entire attempt
# with it, and the next attempt started over against the same mirror. Adding
# attempts or seconds cannot fix that — three 240s attempts against an
# unbounded wait are three unbounded waits.
#
# So the acquire is bounded instead. `harden_apt` drops
# Acquire::{http,https,ftp}::Timeout, Acquire::Retries and Acquire::ForceIPv4
# into apt.conf.d before the first fetch, which turns a stalled connection into
# a fast error apt itself retries and fails over from, inside one attempt.
# (scripts/install-playwright-browsers.sh carries the same drop-in for the
# apt-get that `playwright install-deps` spawns, where this script is not in
# the call path.)
#
# A failed attempt now also reports where its budget went — step, lock wait,
# bytes asked for, how far the fetch got, and the mirror it was sitting on —
# because "timed out after 240s" alone cannot be told apart from a slow mirror,
# a lock wait, or a fetch that never started, and eight pull requests sat
# parked on exactly that ambiguity.
#
# AC-5 (a path that runs the tests anyway when the fetch fails) is deliberately
# not taken: `Test (Rust)` runs `cargo test --workspace --all-features`, and
# the workspace links tao against GTK and D-Bus, so without these
# packages the job cannot compile `gwt` at all. A gtk-free subset would be a
# second job with its own compile and its own cargo cache, paying a permanent
# cost to soften a failure whose cause is now bounded and legible.
#
# Usage:
#   ci-apt.sh wait
#   ci-apt.sh harden
#   ci-apt.sh update
#   ci-apt.sh install -y libgtk-3-dev ...
#   ci-apt.sh gtk-deps [extra packages...]
#
# Environment:
#   GWT_APT_LOCK_TIMEOUT     seconds to wait for a held lock (default: 180)
#   GWT_APT_LOCK_POLL        seconds between probe polls (default: 5)
#   GWT_APT_ATTEMPTS         attempts before giving up (default: 3)
#   GWT_APT_ATTEMPT_TIMEOUT  seconds allowed per apt-get call (default: 240)
#   GWT_APT_RETRY_DELAY      seconds between attempts (default: 15)
#   GWT_APT_TOTAL_DEADLINE   seconds for the whole invocation (default: 900)
#   GWT_APT_ACQUIRE_TIMEOUT  seconds apt may wait on one connection (default: 30)
#   GWT_APT_ACQUIRE_RETRIES  apt's own per-item retries (default: 3)
#   GWT_APT_CONF_DIR         apt drop-in directory (default: /etc/apt/apt.conf.d)
#   GWT_APT_CACHE_DIR        .deb archive dir reused across CI runs
#   GWT_APT_OFFLINE_CACHE    1 enables complete GTK cache replay (exact runner image key only)
#   GWT_APT_ETC_DIR          apt source root (default: /etc/apt; test override)
#   GWT_APT_GET              apt-get binary (default: apt-get)
#   GWT_APT_DPKG             dpkg binary (default: dpkg)
#   GWT_APT_DPKG_QUERY       dpkg-query binary (default: dpkg-query)
#   GWT_APT_LOCK_PROBE       test-only command; exit 0 means the lock is held
#   GWT_APT_FALLBACK_MIRRORS space-separated CI fallback Ubuntu archive URLs
#                            (default: http://azure.archive.ubuntu.com/ubuntu)

set -euo pipefail

LOCK_TIMEOUT="${GWT_APT_LOCK_TIMEOUT:-180}"
POLL_SECONDS="${GWT_APT_LOCK_POLL:-5}"
ATTEMPTS="${GWT_APT_ATTEMPTS:-3}"
ATTEMPT_TIMEOUT="${GWT_APT_ATTEMPT_TIMEOUT:-240}"
RETRY_DELAY="${GWT_APT_RETRY_DELAY:-15}"
TOTAL_DEADLINE="${GWT_APT_TOTAL_DEADLINE:-900}"
ACQUIRE_TIMEOUT="${GWT_APT_ACQUIRE_TIMEOUT:-30}"
ACQUIRE_RETRIES="${GWT_APT_ACQUIRE_RETRIES:-3}"
APT_CONF_DIR="${GWT_APT_CONF_DIR:-/etc/apt/apt.conf.d}"
CACHE_DIR="${GWT_APT_CACHE_DIR:-}"
OFFLINE_CACHE="${GWT_APT_OFFLINE_CACHE:-0}"
APT_GET="${GWT_APT_GET:-apt-get}"
DPKG="${GWT_APT_DPKG:-dpkg}"
DPKG_QUERY="${GWT_APT_DPKG_QUERY:-dpkg-query}"

# The tray and native GTK build dependencies every Linux job installs. This is the
# one home for the set: the workflows key their actions/cache entry on a hash
# of this file, so changing the list here invalidates the cached archives
# instead of serving the previous ones.
GTK_PACKAGES=(
  libgtk-3-dev
  libayatana-appindicator3-dev
  libdbus-1-dev
)

# Sentinels above the range apt-get and GNU timeout use, so "we ran out of
# time" and "the lock never cleared" stay distinguishable from an apt failure
# in the reason line the job summary quotes.
DEADLINE_EXHAUSTED=199
LOCK_CONTENTION=198
APT_UNAVAILABLE=197
MIRROR_UNREACHABLE=196

# Issue #7081: an `apt-get update` whose InRelease fetches all fail on DNS still
# exits 0, so the outage used to surface one step later as "Unable to locate
# package" and burn every attempt in seconds. The CI sources point at the
# primary below (sanitize_ci_sources); the fallbacks are tried in order when it
# cannot be reached, the cached archives after that, and only then is the
# remaining budget spent on exponential backoff.
PRIMARY_MIRROR="https://archive.ubuntu.com/ubuntu"
SECURITY_MIRROR="https://security.ubuntu.com/ubuntu"
read -r -a FALLBACK_MIRRORS <<<"${GWT_APT_FALLBACK_MIRRORS:-http://azure.archive.ubuntu.com/ubuntu}"
MIRRORS=("${PRIMARY_MIRROR}" "${FALLBACK_MIRRORS[@]}")
MIRROR_INDEX=0
BACKOFF_STEP=0
CACHE_REPLAY_TRIED=0
MIRROR_OUTAGE_REASON=""
NO_SOURCE_INDEX=0

LAST_REASON="unknown"
LAST_ATTEMPT_BUDGET="${ATTEMPT_TIMEOUT}"
ATTEMPTS_USED=0
held_lock_path=""

# Issue #4268: everything needed to say where a failed attempt's budget went.
LAST_STEP="unknown"
LAST_ELAPSED=0
LAST_LOCK_WAIT=0
LAST_DIAGNOSIS=""
CACHE_STATE="none"
CACHE_ARCHIVES=0
ATTEMPT_LOG=""

log() {
  printf '[ci-apt] %s\n' "$*"
}

cleanup() {
  [[ -n "${ATTEMPT_LOG}" ]] && rm -f "${ATTEMPT_LOG}"
  return 0
}
trap cleanup EXIT

# The workflows invoke this script under sudo, so the drop-in and the lock
# probe usually need no escalation; the fallback keeps a non-root caller
# (scripts/install-linux-deps.sh) working.
run_as_root() {
  if [[ "$(id -u)" -ne 0 ]] && command -v sudo >/dev/null 2>&1; then
    sudo "$@"
  else
    "$@"
  fi
}

# Seconds left before the whole invocation must stop. SECONDS counts from
# script start, so this shrinks across attempts and lock waits alike.
remaining_seconds() {
  local left=$((TOTAL_DEADLINE - SECONDS))
  if ((left < 0)); then
    left=0
  fi
  printf '%s' "${left}"
}

smaller() {
  if (($1 < $2)); then
    printf '%s' "$1"
  else
    printf '%s' "$2"
  fi
}

fuser_lock() {
  run_as_root fuser "$1" >/dev/null 2>&1
}

# Issue #4268: the root-cause fix. apt has no acquire timeout of its own, so a
# mirror that accepts the connection and stops sending is waited on until
# something outside apt gives up -- which costs the whole attempt and teaches
# the retry nothing. These bounds let apt fail the item in seconds and retry or
# fail over inside the attempt instead. Non-fatal on purpose: the per-attempt
# timeout still bounds the run, so refusing to install because a config file
# could not be written would trade a slow path for no path.
harden_apt() {
  if [[ ! -d "${APT_CONF_DIR}" ]]; then
    log "apt-hardening=skipped reason=${APT_CONF_DIR} does not exist"
    return 0
  fi

  local conf="${APT_CONF_DIR}/99-gwt-ci-apt-acquire"
  local body
  body="$(
    cat <<CONF
Acquire::Retries "${ACQUIRE_RETRIES}";
Acquire::http::Timeout "${ACQUIRE_TIMEOUT}";
Acquire::https::Timeout "${ACQUIRE_TIMEOUT}";
Acquire::ftp::Timeout "${ACQUIRE_TIMEOUT}";
Acquire::ForceIPv4 "true";
DPkg::Lock::Timeout "${LOCK_TIMEOUT}";
CONF
  )"

  if [[ -w "${APT_CONF_DIR}" ]]; then
    if ! printf '%s\n' "${body}" >"${conf}"; then
      log "apt-hardening=failed conf=${conf} (continuing; attempts stay bounded)"
      return 0
    fi
  elif ! printf '%s\n' "${body}" | run_as_root tee "${conf}" >/dev/null; then
    log "apt-hardening=failed conf=${conf} (continuing; attempts stay bounded)"
    return 0
  fi

  log "apt-hardening=applied conf=${conf} acquire_timeout=${ACQUIRE_TIMEOUT}s acquire_retries=${ACQUIRE_RETRIES}"
}

# GitHub's runner includes unrelated Microsoft feeds that can return 403 or
# expired signatures. Keep Ubuntu entries, including mixed .list files and
# deb822 files. Local installs do not modify the user's source configuration.
# Issue #6080: the runner's Azure HTTP mirror can trickle data without hitting
# the per-connection timeout, then lose all three install attempts. Cold caches
# must bypass that route too: use Ubuntu's direct HTTPS archives in CI, keeping
# the suites, components and signing keys from the runner image.
# An injected apt binary is a test fixture and must not edit host sources.
sources_are_managed() {
  [[ ( "${GITHUB_ACTIONS:-}" == "true" && -z "${GWT_APT_GET:-}" ) || -n "${GWT_APT_ETC_DIR:-}" ]]
}

source_files() {
  local apt_dir="${GWT_APT_ETC_DIR:-/etc/apt}"
  local source
  for source in "${apt_dir}/sources.list" "${apt_dir}/sources.list.d/"*.list "${apt_dir}/sources.list.d/"*.sources; do
    if [[ -f "${source}" ]]; then
      printf '%s\n' "${source}"
    fi
  done
}

# Issue #7081 AC-4: point every Ubuntu archive and security entry at one
# mirror. Like the HTTPS rewrite, this only ever touches CI sources.
switch_mirror() {
  local target="$1"
  local expressions=() url source
  for url in "${MIRRORS[@]}" "${SECURITY_MIRROR}"; do
    expressions+=(-e "s|${url//./[.]}|${target}|g")
  done
  while IFS= read -r source; do
    if [[ -w "${source}" ]]; then
      sed -i "${expressions[@]}" "${source}"
    else
      run_as_root sed -i "${expressions[@]}" "${source}"
    fi
  done < <(source_files)
  log "mirror-switch to=${target}"
}

sanitize_ci_sources() {
  sources_are_managed || return 0
  local source filtered
  while IFS= read -r source; do
    filtered="$(mktemp)"
    if ! grep -qi 'packages\.microsoft\.com' "${source}"; then
      cat "${source}" >"${filtered}"
    elif [[ "${source}" == *.sources ]]; then
      awk 'BEGIN { RS=""; ORS="\n\n" } tolower($0) !~ /packages[.]microsoft[.]com/' "${source}" >"${filtered}"
    else
      awk 'tolower($0) !~ /packages[.]microsoft[.]com/' "${source}" >"${filtered}"
    fi
    if [[ "${GITHUB_ACTIONS:-}" == "true" ]]; then
      sed -i \
        -e 's|mirror+file:/etc/apt/apt-mirrors-security.txt|https://security.ubuntu.com/ubuntu/|g' \
        -e 's|mirror+file:/etc/apt/apt-mirrors.txt|https://archive.ubuntu.com/ubuntu/|g' \
        -e 's|http[s]\?://azure\.archive\.ubuntu\.com/ubuntu|https://archive.ubuntu.com/ubuntu|g' \
        -e 's|http://archive\.ubuntu\.com/ubuntu|https://archive.ubuntu.com/ubuntu|g' \
        -e 's|http://security\.ubuntu\.com/ubuntu|https://security.ubuntu.com/ubuntu|g' \
        "${filtered}"
    fi
    if cmp -s "${source}" "${filtered}"; then
      rm -f "${filtered}"
      continue
    fi
    if grep -qi 'packages\.microsoft\.com' "${source}"; then
      log "source-filter=removed-microsoft source=${source}"
    fi
    if [[ "${GITHUB_ACTIONS:-}" == "true" ]] && grep -q 'https://.*ubuntu.com/ubuntu' "${filtered}"; then
      log "source-mirror=ubuntu-https source=${source}"
    fi
    if [[ -w "${source}" ]]; then
      cat "${filtered}" >"${source}"
    else
      run_as_root tee "${source}" <"${filtered}" >/dev/null
    fi
    rm -f "${filtered}"
  done < <(source_files)
}

# Issue #5170: nine jobs on 2026-12-10 (job 149356068824 is one), all on
# AWS-hosted runners of image 20261207.23.1, started with no Ubuntu source apt
# could read. `apt-get update` printed "Reading package lists...", fetched
# nothing, exited 0, and each of the three attempts ended a second later in
# "Unable to locate package". That is no mirror outage, so nothing above
# applied. Why the runner has no source is not visible from the job; the state
# found is printed here so the next occurrence records it.
#
# The source written is the one sanitize_ci_sources leaves on a healthy runner.
# Other architectures use a different archive, and a host that is not a CI
# runner keeps whatever its owner configured.
SOURCES_RESTORED=0

# Prints the sources apt read, so a failure that leaves apt without a package
# candidate records the configuration it ran with.
log_source_state() {
  local apt_dir="${GWT_APT_ETC_DIR:-/etc/apt}" source
  ls -la "${apt_dir}" "${apt_dir}/sources.list.d" 2>&1 | sed 's/^/[ci-apt] source-state /'
  while IFS= read -r source; do
    log "source-state file=${source} bytes=$(wc -c <"${source}" | tr -d ' ')"
    grep -av '^[[:space:]]*\(#\|$\)' "${source}" | head -n 20 | sed 's/^/[ci-apt] source-state   /'
  done < <(source_files)
}

update_fetched_nothing() {
  ! grep -aqE '^(Hit|Get|Ign|Err):[0-9]+ ' "${ATTEMPT_LOG}"
}

restore_ubuntu_sources() {
  ((SOURCES_RESTORED == 0)) || return 1
  sources_are_managed && [[ "${GITHUB_ACTIONS:-}" == "true" ]] || return 1
  SOURCES_RESTORED=1

  local apt_dir="${GWT_APT_ETC_DIR:-/etc/apt}"
  local os_release="${apt_dir%/*}/os-release"
  local id="" codename="" arch
  if [[ -r "${os_release}" ]]; then
    id="$(sed -n 's/^ID=//p' "${os_release}" | tr -d '"')"
    codename="$(sed -n 's/^VERSION_CODENAME=//p' "${os_release}" | tr -d '"')"
  fi
  arch="$("${DPKG}" --print-architecture 2>/dev/null || true)"

  log "source-restore=needed reason=apt-get update fetched no index id=${id:-unknown} codename=${codename:-unknown} arch=${arch:-unknown}"
  log_source_state

  if [[ "${id}" != ubuntu || -z "${codename}" || "${arch}" != amd64 ]]; then
    log "source-restore=skipped reason=only an amd64 Ubuntu runner with a known release is restored"
    return 1
  fi

  local restored="${apt_dir}/sources.list.d/gwt-ci-ubuntu.sources"
  local body
  body="$(printf '%s\n' \
    "Types: deb" \
    "URIs: ${PRIMARY_MIRROR}/" \
    "Suites: ${codename} ${codename}-updates ${codename}-backports ${codename}-security" \
    "Components: main universe restricted multiverse" \
    "Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg")"
  if [[ -w "${apt_dir}/sources.list.d" ]]; then
    printf '%s\n' "${body}" >"${restored}" || return 1
  elif ! printf '%s\n' "${body}" | run_as_root tee "${restored}" >/dev/null; then
    log "source-restore=failed source=${restored}"
    return 1
  fi
  log "source-restore=applied source=${restored}"
}

lock_is_held() {
  if [[ -n "${GWT_APT_LOCK_PROBE:-}" ]]; then
    held_lock_path="probe"
    if "${GWT_APT_LOCK_PROBE}"; then
      return 0
    fi
    return 1
  fi

  if ! command -v fuser >/dev/null 2>&1; then
    return 1
  fi

  local lock
  local locks=(
    /var/lib/dpkg/lock-frontend
    /var/lib/dpkg/lock
    /var/lib/apt/lists/lock
    /var/cache/apt/archives/lock
  )
  for lock in "${locks[@]}"; do
    if [[ -e "${lock}" ]] && fuser_lock "${lock}"; then
      held_lock_path="${lock}"
      return 0
    fi
  done
  return 1
}

wait_for_apt_lock() {
  local budget
  budget="$(smaller "${LOCK_TIMEOUT}" "$(remaining_seconds)")"
  local waited=0
  LAST_LOCK_WAIT=0
  while lock_is_held; do
    if ((waited >= budget)); then
      LAST_LOCK_WAIT="${waited}"
      log "reason=dpkg lock contention after ${waited}s holder=${held_lock_path}"
      return 1
    fi
    log "waiting for dpkg lock holder=${held_lock_path} waited=${waited}s timeout=${budget}s"
    sleep "${POLL_SECONDS}"
    waited=$((waited + POLL_SECONDS))
  done
  LAST_LOCK_WAIT="${waited}"
  if ((waited > 0)); then
    log "dpkg lock released after ${waited}s"
  fi
  return 0
}

# Bounds one apt-get call. Every Linux host that has apt-get also has
# coreutils `timeout`; the fallback keeps the script usable on hosts without
# it rather than refusing to run.
run_with_timeout() {
  local seconds="$1"
  shift
  local status=0

  if ((seconds <= 0)); then
    return "${DEADLINE_EXHAUSTED}"
  fi
  if command -v timeout >/dev/null 2>&1; then
    timeout -k 15 "${seconds}" "$@" || status=$?
  else
    "$@" || status=$?
  fi
  return "${status}"
}

apt_options() {
  APT_OPTIONS=(-o "DPkg::Lock::Timeout=${LOCK_TIMEOUT}")
  if [[ -n "${CACHE_DIR}" ]]; then
    APT_OPTIONS+=(-o "Dir::Cache::archives=${CACHE_DIR}")
  fi
  if [[ "${OFFLINE_CACHE}" == 1 ]]; then
    APT_OPTIONS+=(-o APT::Keep-Downloaded-Packages=true)
  fi
}

count_archives() {
  find "${CACHE_DIR}" -maxdepth 1 -type f -name '*.deb' 2>/dev/null | wc -l | tr -d ' '
}

# apt refuses an archive directory without its partial/ subdirectory, and the
# cache action runs as the unprivileged runner user while apt writes as root,
# so the tree is made world-readable before it is saved.
#
# Issue #4268 AC-2: whether the restore actually hit is the difference between
# fetching 59.2 MB from a mirror and fetching nothing, and the failing runs were
# all cold. A run that starts cold says so and annotates it, so a cache key that
# never hits is visible from the run summary instead of only in the log body.
prepare_cache_dir() {
  [[ -n "${CACHE_DIR}" ]] || return 0
  mkdir -p "${CACHE_DIR}/partial"
  CACHE_ARCHIVES="$(count_archives)"
  if ((CACHE_ARCHIVES > 0)); then
    CACHE_STATE="warm"
  else
    CACHE_STATE="cold"
  fi
  log "cache=${CACHE_DIR} cache_state=${CACHE_STATE} archives=${CACHE_ARCHIVES}"
  if [[ "${CACHE_STATE}" == "cold" ]]; then
    printf '::warning title=Linux dependency cache miss::The apt archive cache at %s restored empty, so every package in this job is fetched from a mirror. A key that misses run after run is the reason a stalled mirror can cost the whole job.\n' \
      "${CACHE_DIR}"
  fi
}

publish_cache_dir() {
  [[ -n "${CACHE_DIR}" ]] || return 0
  chmod -R a+rX "${CACHE_DIR}" 2>/dev/null || true
  local saved
  saved="$(count_archives)"
  log "cache=${CACHE_DIR} cache_state=saved archives=${saved} fetched=$((saved - CACHE_ARCHIVES))"
}

# A complete cache is valid only for the exact runner image and package set.
# CI keys include ImageOS/ImageVersion/arch and this script, with no fallback.
# Never restore a filesystem tree or dpkg database: apt still configures every
# package normally, but --no-download refuses any missing dependency.
prepare_offline_cache() {
  [[ "${OFFLINE_CACHE}" == 1 && "${MODE}" == gtk-deps ]] || return 0
  if [[ -z "${CACHE_DIR}" ]]; then
    log "offline-cache=refused reason=GWT_APT_CACHE_DIR is required"
    return 1
  fi
  OFFLINE_ARCHIVES=()
  [[ -f "${CACHE_DIR}/.gwt-complete" ]] || return 0
  if ! (cd "${CACHE_DIR}" && sha256sum --check .gwt-complete) ||
    [[ "$(cat "${CACHE_DIR}/.gwt-packages")" != "${PACKAGES[*]}" ]]; then
    log "offline-cache=invalid reason=incomplete or changed contents; rebuilding online"
    rm -f "${CACHE_DIR}/.gwt-complete"
    return 0
  fi
  local checksum archive
  while read -r checksum archive; do
    [[ "${archive}" == *.deb ]] && OFFLINE_ARCHIVES+=("${CACHE_DIR}/${archive}")
  done <"${CACHE_DIR}/.gwt-complete"
  CACHE_STATE=offline
  log "cache=${CACHE_DIR} cache_state=offline archives=${#OFFLINE_ARCHIVES[@]}"
}

save_complete_cache() {
  [[ "${OFFLINE_CACHE}" == 1 && "${MODE}" == gtk-deps && "${CACHE_STATE}" != offline ]] || return 0
  (
    cd "${CACHE_DIR}"
    printf '%s\n' "${PACKAGES[*]}" >.gwt-packages
    shopt -s nullglob
    sha256sum .gwt-packages *.deb >.gwt-complete
  )
}

# Issue #4268 AC-1: turns the captured apt output into the one line a reviewer
# needs. `timed out after 240s` says nothing about which mirror, which package
# or whether anything was downloaded at all; these fields do. `stalled_after`
# is last because it carries an unquoted mirror URL.
summarize_attempt() {
  local needed="unknown"
  local throughput="none"
  local acquired=0
  local stalled_after="nothing"

  if [[ -n "${ATTEMPT_LOG}" && -s "${ATTEMPT_LOG}" ]]; then
    local match
    match="$(grep -aoE 'Need to get [0-9.]+ ?[kMG]?B' "${ATTEMPT_LOG}" | tail -n 1 || true)"
    [[ -n "${match}" ]] && needed="${match#Need to get }"
    match="$(grep -aoE '\([0-9.]+ ?[kMG]?B/s\)' "${ATTEMPT_LOG}" | tail -n 1 || true)"
    [[ -n "${match}" ]] && throughput="${match//[()]/}"
    acquired="$(grep -acE '^(Get|Hit):' "${ATTEMPT_LOG}" || true)"
    match="$(grep -aE '^(Get|Hit|Ign|Err):' "${ATTEMPT_LOG}" | tail -n 1 || true)"
    [[ -n "${match}" ]] && stalled_after="${match}"
  fi

  LAST_DIAGNOSIS="step=${LAST_STEP} elapsed=${LAST_ELAPSED}s budget=${LAST_ATTEMPT_BUDGET}s lock_wait=${LAST_LOCK_WAIT}s cache_state=${CACHE_STATE} needed=${needed// /} acquired=${acquired:-0} throughput=${throughput// /} stalled_after=${stalled_after}"
}

run_apt_get() {
  LAST_STEP="$1"
  LAST_ELAPSED=0
  : >"${ATTEMPT_LOG}"
  wait_for_apt_lock || return "${LOCK_CONTENTION}"
  if ! command -v "${APT_GET}" >/dev/null 2>&1; then
    log "apt-start=refused reason=command unavailable: ${APT_GET}"
    return "${APT_UNAVAILABLE}"
  fi
  # Preserve apt's resumable partial downloads, but recreate the directory
  # before every call (including recovery), not only before attempt one.
  if [[ -n "${CACHE_DIR}" ]]; then
    mkdir -p "${CACHE_DIR}/partial" || return "${APT_UNAVAILABLE}"
  fi
  # The last attempt before the total deadline is truncated to whatever is
  # left, so the reason line has to quote the budget actually applied rather
  # than the configured one.
  LAST_ATTEMPT_BUDGET="$(smaller "${ATTEMPT_TIMEOUT}" "$(remaining_seconds)")"
  log "cmd=${APT_GET} ${APT_OPTIONS[*]} $* timeout=${LAST_ATTEMPT_BUDGET}s"

  # Tee rather than redirect: the apt output still streams into the job log as
  # before, and the copy is what the diagnosis is read from. `timeout` signals
  # only the process group it created for apt-get, so this pipeline survives
  # the kill with everything apt managed to print already written.
  local started="${SECONDS}"
  local status=0
  # State-refusal diagnostics below must be independent of the runner locale.
  LC_ALL=C run_with_timeout "${LAST_ATTEMPT_BUDGET}" "${APT_GET}" "${APT_OPTIONS[@]}" "$@" 2>&1 |
    tee "${ATTEMPT_LOG}" || status=$?
  LAST_ELAPSED=$((SECONDS - started))
  log "step=${LAST_STEP} apt_exit=${status}"
  return "${status}"
}

# #4883: timeout can interrupt dpkg after downloading, while unpacking. The
# kernel releases its locks when the process exits; deleting lock files or
# partial downloads cannot repair the package database journal.
recover_interrupted_install() {
  LAST_STEP="dpkg-recovery"
  LAST_ELAPSED=0
  wait_for_apt_lock || return "${LOCK_CONTENTION}"
  LAST_ATTEMPT_BUDGET="$(smaller "${ATTEMPT_TIMEOUT}" "$(remaining_seconds)")"
  log "recovery=configure cmd=${DPKG} --configure -a timeout=${LAST_ATTEMPT_BUDGET}s"
  local started="${SECONDS}" status=0
  run_with_timeout "${LAST_ATTEMPT_BUDGET}" "${DPKG}" --configure -a 2>&1 |
    tee "${ATTEMPT_LOG}" || status=$?
  LAST_ELAPSED=$((SECONDS - started))
  ((status == 0)) && return 0
  # A timeout or fatal dpkg error must not turn into a fresh apt transaction.
  ((status == 1)) || return "${status}"

  # configure cannot finish dependencies whose unpack was interrupted. Ask
  # dpkg which packages require reinstallation; never guess from stderr or
  # reinstall every cached archive. Pin the recorded version and prohibit
  # removals. With no unambiguous target, leave the error visible and stop.
  local snapshot state package version
  local reinstall=()
  LAST_STEP="dpkg-query"
  LAST_ATTEMPT_BUDGET="$(smaller "${ATTEMPT_TIMEOUT}" "$(remaining_seconds)")"
  snapshot="$(run_with_timeout "${LAST_ATTEMPT_BUDGET}" "${DPKG_QUERY}" -W \
    '--showformat=${db:Status-Abbrev}\t${binary:Package}\t${Version}\n')" || return $?
  while IFS=$'\t' read -r state package version; do
    if [[ "${state}" == i?R && -n "${package}" && -n "${version}" ]]; then
      reinstall+=("${package}=${version}")
    fi
  done <<<"${snapshot}"
  if ((${#reinstall[@]} == 0)); then
    log "recovery=failed reason=no install-selected reinstreq packages; refusing an untargeted repair"
    return 1
  fi
  log "recovery=reinstall packages=${reinstall[*]} removals=forbidden"
  status=0
  run_apt_get install --fix-broken --no-remove --reinstall -y "${reinstall[@]}" || status=$?
  LAST_STEP="dpkg-reinstall"
  return "${status}"
}

# Issue #7081 AC-1: the failed InRelease fetch is in the update output, not in
# its exit status. Only Ubuntu hosts count, so a dead third-party source on a
# developer machine is not mistaken for a mirror outage.
mirror_unreachable() {
  grep -aqE "(Could not resolve|Temporary failure resolving|Could not connect to|Cannot initiate the connection to|Failed to connect to) '?[A-Za-z0-9.-]*ubuntu[.]com" "${ATTEMPT_LOG}" ||
    failed_ubuntu_inrelease | grep -aqE "^[^ ]+ (Could not wait for server fd|SSL connection failed)"
}

# Issue #7717: apt names the host on the "Err:N <url> ... InRelease" line and
# gives the reason on the next one. Prints "<url> <reason>" per failed fetch
# from an Ubuntu host.
failed_ubuntu_inrelease() {
  awk '/^Err:[0-9]+ https?:\/\/[A-Za-z0-9.-]*ubuntu[.]com\/.* InRelease *$/ {
    url = $2
    if ((getline reason) > 0) { sub(/^ +/, "", reason); print url " " reason }
  }' "${ATTEMPT_LOG}"
}

# Issue #7717 AC-2: no InRelease was fetched and the Ubuntu ones failed, so the
# install that follows runs without an index.
index_missing() {
  ! grep -aqE '^(Hit|Get):[0-9]+ .* InRelease *$' "${ATTEMPT_LOG}" &&
    [[ -n "$(failed_ubuntu_inrelease)" ]]
}

# Issue #7081 AC-5: the newest archive per package from the restored cache.
# The install runs with --no-download, so an incomplete cache fails closed.
select_cache_archives() {
  OFFLINE_ARCHIVES=()
  [[ -n "${CACHE_DIR}" && "${MODE}" == gtk-deps ]] || return 1
  local archive
  while IFS= read -r archive; do
    OFFLINE_ARCHIVES+=("${CACHE_DIR}/${archive}")
  done < <(find "${CACHE_DIR}" -maxdepth 1 -type f -name '*_*.deb' -printf '%f\n' |
    sort -t_ -k1,1 -k2,2V | awk -F_ '{ last[$1] = $0 } END { for (p in last) print last[p] }' | sort)
  ((${#OFFLINE_ARCHIVES[@]} > 0))
}

# After an unreachable mirror: try the next mirror, then the cache, then wait
# with exponential backoff. Returns 1 once the budget cannot cover the wait.
handle_unreachable_mirror() {
  if sources_are_managed && [[ "${GITHUB_ACTIONS:-}" == "true" ]] &&
    ((MIRROR_INDEX + 1 < ${#MIRRORS[@]})); then
    MIRROR_INDEX=$((MIRROR_INDEX + 1))
    switch_mirror "${MIRRORS[MIRROR_INDEX]}"
    return 0
  fi
  if ((CACHE_REPLAY_TRIED == 0)) && select_cache_archives; then
    CACHE_REPLAY_TRIED=1
    CACHE_STATE=offline
    log "cache-replay archives=${#OFFLINE_ARCHIVES[@]} reason=every mirror unreachable"
    return 0
  fi
  local base="${RETRY_DELAY}"
  ((base > 0)) || base=1
  local delay=$((base << BACKOFF_STEP))
  if (($(remaining_seconds) <= delay)); then
    LAST_REASON="${MIRROR_OUTAGE_REASON}"
    return 1
  fi
  BACKOFF_STEP=$((BACKOFF_STEP + 1))
  log "phase=${MODE} status=mirror-unreachable backoff=${delay}s remaining=$(remaining_seconds)s"
  sleep "${delay}"
  if ((MIRROR_INDEX != 0)); then
    MIRROR_INDEX=0
    switch_mirror "${MIRRORS[0]}"
  fi
  return 0
}

# One attempt at whatever this invocation was asked to do. `gtk-deps` refreshes
# the index and installs in the same attempt on purpose: a retry that reused a
# half-fetched index would install from stale metadata.
run_once() {
  local status=0
  if [[ "${MODE}" == "gtk-deps" ]]; then
    if [[ "${CACHE_STATE}" == offline ]]; then
      run_apt_get install -y --no-download --no-remove "${OFFLINE_ARCHIVES[@]}" "${PACKAGES[@]}" || status=$?
      if ((status != 0)); then
        # Background runner upgrades can change the package baseline. Let the
        # existing retry/recovery loop rebuild instead of replaying it again.
        CACHE_STATE=warm
        rm -f "${CACHE_DIR}/.gwt-complete"
        log "offline-cache=incompatible status=${status}; next attempt rebuilds online"
      fi
      return "${status}"
    fi
    run_apt_get update || status=$?
    if ((status == 0)) && update_fetched_nothing && restore_ubuntu_sources; then
      run_apt_get update || status=$?
    fi
    if mirror_unreachable; then
      return "${MIRROR_UNREACHABLE}"
    fi
    ((status == 0)) || return "${status}"
    local without_index=0
    index_missing && without_index=1
    # Issue #8507: on a CI runner whose source could not be restored, an update
    # that fetched nothing leaves no index either; repeating it at once cannot
    # help, the cache replay and backoff of an outage can.
    if update_fetched_nothing && [[ "${GITHUB_ACTIONS:-}" == "true" ]]; then
      without_index=1
      NO_SOURCE_INDEX=1
    fi
    run_apt_get install -y "${PACKAGES[@]}" || status=$?
    if ((status != 0)) && grep -aq '^E: Unable to locate package ' "${ATTEMPT_LOG}"; then
      ((without_index)) && return "${MIRROR_UNREACHABLE}"
      log "candidate-missing packages=${PACKAGES[*]} reason=apt-get update fetched an index without these packages"
      log_source_state
    fi
    return "${status}"
  fi
  run_apt_get "${ARGS[@]}" || status=$?
  if [[ " ${ARGS[*]} " == *" update "* ]] && mirror_unreachable; then
    status="${MIRROR_UNREACHABLE}"
  fi
  return "${status}"
}

describe_failure() {
  local status="$1"
  if ((status == 124 || status == 137)); then
    printf 'timed out after %ss' "${LAST_ATTEMPT_BUDGET}"
  elif ((status == DEADLINE_EXHAUSTED)); then
    printf 'total deadline of %ss exhausted' "${TOTAL_DEADLINE}"
  elif ((status == LOCK_CONTENTION)); then
    printf 'dpkg lock contention'
  elif ((status == APT_UNAVAILABLE)); then
    printf 'apt could not start; inspect preparation diagnostics'
  else
    printf 'apt-get exited %s' "${status}"
  fi
}

run_with_retries() {
  local attempt=1
  local status=0
  while ((attempt <= ATTEMPTS)); do
    log "phase=${MODE} attempt=${attempt}/${ATTEMPTS} elapsed=${SECONDS}s deadline=${TOTAL_DEADLINE}s"
    status=0
    run_once || status=$?
    # A refused start is not an installation attempt. Use explicit launch
    # failures and apt's state diagnostics, never elapsed time: a warm cache
    # can legitimately finish in zero seconds. Stop on a state refusal rather
    # than retrying a permanent error forever without spending the budget.
    if ((status == LOCK_CONTENTION || status == APT_UNAVAILABLE || status == DEADLINE_EXHAUSTED || status == 126 || status == 127)) ||
      { ((status == 100)) && grep -aqE '^E: (dpkg was interrupted|Could not get lock |Could not open lock file |Unable to acquire the dpkg frontend lock|Unable to lock directory )' "${ATTEMPT_LOG}"; }; then
      LAST_REASON="apt state refusal (attempt not consumed): $(describe_failure "${status}")"
      if ((status == DEADLINE_EXHAUSTED)) && [[ -n "${MIRROR_OUTAGE_REASON}" ]]; then
        LAST_REASON="${MIRROR_OUTAGE_REASON}"
      fi
      log "phase=${MODE} attempt=${attempt}/${ATTEMPTS} status=refused exit=${status} reason=${LAST_REASON}"
      summarize_attempt
      break
    fi
    # Issue #7081: an outage does not consume an attempt; the budget bounds it.
    if ((status == MIRROR_UNREACHABLE)); then
      if ((NO_SOURCE_INDEX)); then
        MIRROR_OUTAGE_REASON="no apt source returned an index (runner source state logged above) within the ${TOTAL_DEADLINE}s budget"
      else
        MIRROR_OUTAGE_REASON="mirror unreachable (external cause / ミラー到達不能（外部要因）): ${MIRRORS[*]} could not be reached within the ${TOTAL_DEADLINE}s budget"
      fi
      LAST_REASON="${MIRROR_OUTAGE_REASON}"
      log "phase=${MODE} attempt=${attempt}/${ATTEMPTS} status=mirror-unreachable mirror=${MIRRORS[MIRROR_INDEX]}"
      summarize_attempt
      handle_unreachable_mirror || break
      continue
    fi
    ATTEMPTS_USED="${attempt}"
    if ((status == 0)); then
      log "phase=${MODE} attempt=${attempt}/${ATTEMPTS} status=ok exit=0"
      summarize_attempt
      log "diagnosis attempt=${attempt}/${ATTEMPTS} ${LAST_DIAGNOSIS}"
      return 0
    fi

    LAST_REASON="$(describe_failure "${status}")"
    log "phase=${MODE} attempt=${attempt}/${ATTEMPTS} status=failed exit=${status} reason=${LAST_REASON}"
    summarize_attempt
    log "diagnosis attempt=${attempt}/${ATTEMPTS} ${LAST_DIAGNOSIS}"

    attempt=$((attempt + 1))
    if ((attempt <= ATTEMPTS)); then
      if (($(remaining_seconds) <= RETRY_DELAY)); then
        LAST_REASON="total deadline of ${TOTAL_DEADLINE}s exhausted"
        break
      fi
      log "phase=${MODE} status=retrying in ${RETRY_DELAY}s"
      sleep "${RETRY_DELAY}"
      if ((status == 124 || status == 137)) && [[ "${LAST_STEP}" == "install" ]]; then
        local recovery_status=0
        recover_interrupted_install || recovery_status=$?
        if ((recovery_status != 0)); then
          LAST_REASON="interrupted dpkg recovery failed at ${LAST_STEP} (exit ${recovery_status})"
          summarize_attempt
          break
        fi
      fi
    fi
  done
  return 1
}

# The whole point of owning the deadline: a dependency install that gives up
# says so, instead of leaving a job that ran no tests looking like a job whose
# tests failed.
report_failure() {
  log "phase=${MODE} status=failed attempts=${ATTEMPTS_USED}/${ATTEMPTS} reason=${LAST_REASON}"
  log "diagnosis final ${LAST_DIAGNOSIS}"
  printf '::error title=Linux dependency install failed::scripts/ci-apt.sh %s gave up after %s attempt(s): %s. No test or build step in this job ran. %s\n' \
    "${MODE}" "${ATTEMPTS_USED}" "${LAST_REASON}" "${LAST_DIAGNOSIS}"
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    {
      printf '### Linux dependency install failed - no tests were executed\n\n'
      printf '`scripts/ci-apt.sh %s` gave up after %s attempt(s): %s.\n\n' \
        "${MODE}" "${ATTEMPTS_USED}" "${LAST_REASON}"
      printf 'Where the last attempt spent its budget:\n\n```\n%s\n```\n\n' "${LAST_DIAGNOSIS}"
      printf 'This is an infrastructure failure in the dependency install step, not a test or code failure. Every later step in this job was skipped, so this run says nothing about the change under review.\n'
    } >>"${GITHUB_STEP_SUMMARY}"
  fi
}

if [[ "$#" -eq 0 ]]; then
  echo "usage: $(basename "$0") wait | harden | gtk-deps [packages...] | <apt-get arguments...>" >&2
  exit 2
fi

MODE="$1"

if [[ "${MODE}" == "wait" ]]; then
  wait_for_apt_lock
  exit $?
fi

# Exposed on its own so a caller that spawns apt-get itself can still get the
# acquire bounds without routing the install through this script.
if [[ "${MODE}" == "harden" ]]; then
  sanitize_ci_sources
  harden_apt
  exit 0
fi

PACKAGES=()
ARGS=()
if [[ "${MODE}" == "gtk-deps" ]]; then
  shift
  PACKAGES=("${GTK_PACKAGES[@]}")
  if (($# > 0)); then
    PACKAGES+=("$@")
  fi
else
  ARGS=("$@")
fi

ATTEMPT_LOG="$(mktemp "${TMPDIR:-/tmp}/ci-apt-attempt.XXXXXX")"
apt_options
sanitize_ci_sources
harden_apt
prepare_cache_dir
prepare_offline_cache

if run_with_retries; then
  save_complete_cache
  publish_cache_dir
  exit 0
fi

report_failure
exit 1
