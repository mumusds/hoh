# shellcheck shell=bash
# Sourced first by every everyday cargo entry point (cargo-tests.sh, tui-pty.sh, deployment.sh, recovery.sh,
# adapter-live.sh, static.sh, release-exe.sh, traceability.sh; scripts/check.sh --product, M4T03A-405; scripts/check.sh
# --bundle and --reports, whose suite starts real systemd units, C5-FIX3 (e)): unless the script already holds the D4 measurement lock, it runs itself again, once, under
# `m4measure shared` (CR-028 section 5.1 C1, M4T03A-210), so no build or test of a check overlaps an M4 measurement on
# this machine. On a host that registers no measurement lock (GitHub CI) m4measure says so and the script runs on as it
# is; inside a verified exclusive measurement context it makes no request. It never takes the test slot: run_check stays
# slot-free and its callers hold the slot (BT-03).
_m4measure="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/m4measure"
if ! python3 "$_m4measure" shared --held; then
  _m4self="$(cd -- "$(dirname -- "${BASH_SOURCE[1]}")" && pwd)/$(basename -- "${BASH_SOURCE[1]}")"
  exec python3 "$_m4measure" shared -- bash "$_m4self" "$@"
fi
unset _m4measure
