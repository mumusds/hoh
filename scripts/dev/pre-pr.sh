#!/usr/bin/env bash
# Run locally what CI's product, bundle and deployment jobs run (.github/workflows/bundle-ci.yml), before a PR.
# The privileged fault matrix (docs/09 item 7: db_faults --ignored on real tmpfs/read-only mounts, sudo -n) only ran in
# CI and let three changes reach a PR red (F7-51); this runs it too, and like CI it fails, never skips, without sudo.
# Signals are reset to their defaults for the test runs (a backgrounded shell ignores SIGINT; M2QA-001).
# Usage: bash scripts/dev/pre-pr.sh [--no-deployment]   (set CARGO_TARGET_DIR to your worktree's target first)
# Test runs take one machine-wide slot (flock on HOH_TEST_SLOT, default .hoh-test-slot.lock beside the main checkout, on
# this VM the dev directory that holds the hoh checkout); builds run outside it. Several sessions running the workspace suite at once drove the load to 50 and exhausted ephemeral ports,
# which failed unrelated timing and bind tests (FLK-05 evidence, 2026-11-23); queueing the runs keeps them comparable to CI.
# All locked test steps run under one slot hold (taken before workspace, released after deployment or fault-matrix-selftest
# with --no-deployment), with sudo -n and deny checked beforehand outside the slot (DC-SLOT-2). Releasing and requeuing
# between the four locked steps forced four queue cycles under multi-session load (50-80 min per wait), leaving short
# fault-matrix and deployment steps queued past session deadlines.
# The bundle steps are CI's bundle job: shellcheck, the bootstrap dry run, then the bundle self-test with CI=1 as in CI, so
# tests/bundle/test_record.py fails rather than skips its scope tests without a systemd user manager (PREPR-01, PREPR-02).
# Prerequisite: a user manager for this user (`sudo loginctl enable-linger "$USER"`; scripts/dev/test-infra.sh).
# CI runs that job on Python 3.11 to 3.14; pre-pr runs it on this machine's python3 only (PREPR-03), so a construct
# another of those versions rejects can still turn CI red.
set -euo pipefail
cd "$(dirname "$0")/../.."
usage='Usage: bash scripts/dev/pre-pr.sh [--no-deployment]'
deployment=1
case "$#:${1:-}" in
  0:) ;;
  1:--no-deployment) deployment=0 ;;
  *) printf '%s\n' "$usage" >&2; exit 64 ;;
esac
run() {  # name, command...
  local name=$1; shift
  printf '== %s\n' "$name"
  local start=$SECONDS
  if python3 -c 'import os, signal, sys
signal.signal(signal.SIGINT, signal.SIG_DFL); signal.signal(signal.SIGQUIT, signal.SIG_DFL)
os.execvp(sys.argv[1], sys.argv[1:])' "$@" 9>&-; then
    printf '== %s: ok (%ss)\n' "$name" "$((SECONDS - start))"
  else
    local code=$?
    printf '== %s: FAILED exit %s (%ss)\n' "$name" "$code" "$((SECONDS - start))"
    exit "$code"
  fi
}
# The slot is held on this script's own descriptor 9, which no step inherits (9>&- above): it is released after the last
# locked step ends, when pre-pr exits on a failure, or when pre-pr is killed, and no left-over descendant can keep it (PPS-02).
# pre-pr adds no signal handling: as before the slot, a pre-pr killed mid-step leaves that step's processes to their own
# signals (Ctrl+C reaches the whole foreground group); they no longer hold the slot. A pre-pr killed while queued dies at
# once; its waiting flock helper then takes and drops the slot without running anything.
default_slot() {  # the directory the main checkout and its worktrees share: the parent of the main checkout
  local common
  common=$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || return 1
  printf '%s/.hoh-test-slot.lock\n' "$(dirname -- "$(dirname -- "$common")")"
}
# The fixture lock pair is a seam of pre-pr's own tests: it is honoured only with a test slot of their own, never beside
# the machine's slot, so a stale variable cannot take everyday loads out of the measurement exclusion (M4T03A-010).
if [ -n "${HOH_M4_FIXTURE_LOCKS:-}" ] && { [ -z "${HOH_TEST_SLOT:-}" ] || [ "$HOH_TEST_SLOT" = "$(default_slot || true)" ]; }; then
  echo 'pre-pr: HOH_M4_FIXTURE_LOCKS is a test seam: it needs a non-default HOH_TEST_SLOT' >&2
  exit 64
fi
if [ -z "${HOH_TEST_SLOT:-}" ]; then
  slot=$(default_slot) || { echo 'pre-pr: no git checkout to place the test slot beside; set HOH_TEST_SLOT' >&2; exit 64; }
else
  slot=$HOH_TEST_SLOT
fi
exec 9>"$slot"
# Every cargo step takes the D4 measurement lock shared (CR-028 section 5.1, C1), so no build, lint or test run of pre-pr
# overlaps an M4 measurement: the test runs after the slot (slot first, then the measurement lock per step), the static,
# build and deny steps without the slot. Where the host registers no measurement lock (GitHub CI) scripts/product/m4measure
# says so and runs the step without it (M4-T03 Q4).
m4shared=(python3 scripts/product/m4measure shared)
[ -z "${HOH_M4_FIXTURE_LOCKS:-}" ] || m4shared+=(--fixture-locks "$HOH_M4_FIXTURE_LOCKS")  # tests' lock pair
shared() {  # name, command...: a cargo step outside the slot, under the shared measurement lock
  local name=$1; shift
  run "$name" "${m4shared[@]}" -- "$@"
}
slot_held=0
take_slot() {  # name: take the machine-wide test slot once for all locked steps (DC-SLOT-2)
  local name=$1
  if ! flock -n 9; then
    printf '== %s: waiting for the test slot %s\n' "$name" "$slot"
    flock 9
  fi
  slot_held=1
}
release_slot() {
  if [ "$slot_held" = 1 ]; then
    flock -u 9
    slot_held=0
  fi
}
locked() {  # name, command...: run under the held machine-wide test slot and a per-step shared measurement lock
  [ "$slot_held" = 1 ] || { echo "pre-pr: internal error: locked step '$1' called without holding the test slot" >&2; exit 70; }
  shared "$@"
}
run shellcheck shellcheck -S warning scripts/*.sh scripts/product/*.sh scripts/dev/*.sh
run bootstrap-dry-run bash scripts/bootstrap.sh --yolo --dry-run
run bundle env CI=1 bash scripts/check.sh --bundle
shared static bash scripts/product/static.sh
shared build cargo test --workspace --locked --no-run
shared deny cargo deny --locked check
sudo -n true 9>&- || { echo '== fault matrix: FAILED: sudo -n is not available (CI fails here too, it never skips)'; exit 1; }
take_slot workspace
locked workspace cargo test --workspace --locked --no-fail-fast
locked fault-matrix-db cargo test -p hoh-app --locked --test db_faults -- --ignored
locked fault-matrix-selftest cargo test -p hoh-core --locked --lib -- --ignored --exact \
  persistence::selftest::tests::a_file_system_that_fills_before_the_probes_commit_is_db_full
if [ "$deployment" = 1 ]; then
  locked deployment bash scripts/product/deployment.sh
fi
release_slot
echo '== pre-pr: all ok'
