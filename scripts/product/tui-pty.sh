#!/usr/bin/env bash
# Check "tui-pty" (mode product): the TUI in real pseudo-terminals, crates/hoh-app/tests/tui_pty.rs (ADR-014): the
# Workspace opening with the project's host connected, the input history across sessions, and the terminal restored
# (stty -g, alternate screen, cursor) after a detach, SIGTERM, SIGHUP and a panic. Under tools/run_check.py the per-test results are written to
# $HOH_EVIDENCE_DIR/test-results.jsonl, also when tests fail; tests whose names carry no TEST id count but add no line
# (TEST-001-01/02 arrive with M2-T13). Fails if no test passed. Then the AC-015-02 four-path matrix (tui_matrix, CR-045):
# test_015_02_direct, _ssh, _tmux and _ssh_tmux must pass, and every variant (the tmux paths with tmux's mouse off and on)
# must have recorded its finished cases and not-applicable clauses (scripts/product/tui_matrix_gate.py).
set -Eeuo pipefail
# shellcheck source=scripts/product/m4shared.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/m4shared.sh"  # under the shared D4 measurement lock
cd "$(dirname -- "${BASH_SOURCE[0]}")/../.."
# The matrix panics unless this check id is set. run_check sets it; a direct run does too.
export HOH_CHECK_ID="${HOH_CHECK_ID:-tui-pty}"
if [[ "$HOH_CHECK_ID" != "tui-pty" ]]; then
  echo "tui-pty: HOH_CHECK_ID must be tui-pty, got $HOH_CHECK_ID" >&2
  exit 2
fi
log="$(mktemp)"; matrix_log="$(mktemp)"; record="$(mktemp)"; trap 'rm -f "$log" "$matrix_log" "$record"' EXIT
rc=0
# The parsed log is cargo's stdout only: its stderr (build output, and diagnostics of the processes the tests start)
# stays on this script's stderr, where it cannot break a libtest result line (M3QA-018, DC-QA018).
cargo test -p hoh-app --locked --test tui_pty | tee "$log" || rc=$?
if [[ -n "${HOH_EVIDENCE_DIR:-}" ]]; then
  python3 scripts/product/test_results.py --log "$log" --out "$HOH_EVIDENCE_DIR/test-results.jsonl"
fi
[[ "$rc" -eq 0 ]] || exit "$rc"
python3 scripts/product/test_results.py --log "$log" --check-stdout
# Formal four-path matrix. One thread: each path owns a tmux server or an sshd. Each finished variant (tmux paths:
# tmux mouse off and on) appends a record (cases that reached their end, not-applicable clauses) for the gate below.
HOH_TUI_MATRIX_RECORD="$record" cargo test -p hoh-app --locked --features tui-acceptance --test tui_matrix -- --test-threads=1 | tee "$matrix_log" || rc=$?
if [[ -n "${HOH_EVIDENCE_DIR:-}" ]]; then
  python3 scripts/product/test_results.py --log "$matrix_log" --out "$HOH_EVIDENCE_DIR/test-results.jsonl"
  # The finished-variant records the gate reads, also those of a failed matrix (T07S3B-R-352).
  cp "$record" "$HOH_EVIDENCE_DIR/tui-matrix-variants.jsonl"
fi
[[ "$rc" -eq 0 ]] || exit "$rc"
python3 scripts/product/test_results.py --log "$matrix_log" --check-stdout
platform="$(python3 - <<'PY'
import pathlib, subprocess
vals = {}
for line in pathlib.Path("/etc/os-release").read_text().splitlines():
    if line.startswith("ID="):
        vals["ID"] = line.split("=", 1)[1].strip().strip('"')
    elif line.startswith("VERSION_ID="):
        vals["VERSION_ID"] = line.split("=", 1)[1].strip().strip('"')
arch = subprocess.check_output(["uname", "-m"], text=True).strip()
print(f"{vals['ID']}-{vals['VERSION_ID']}-{arch}")
PY
)"
python3 scripts/product/tui_matrix_gate.py --log "$matrix_log" --manifest "tests/fixtures/tui-matrix/${platform}.json" \
  --record "$record"
passed="$(grep -h -Eo 'test result: [a-z]+\. [0-9]+ passed' "$log" "$matrix_log" | awk '{s+=$4} END {print s+0}')"
if [[ "$passed" -eq 0 ]]; then
  echo "NO_TESTS: the tui-pty check passed 0 executed tests; an empty or all-ignored suite is not evidence." >&2
  exit 3
fi
echo "tui-pty: $passed tests passed." >&2
