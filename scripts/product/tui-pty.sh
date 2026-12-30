#!/usr/bin/env bash
# Check "tui-pty" (mode product): the TUI in real pseudo-terminals, crates/hoh-app/tests/tui_pty.rs (ADR-014): the
# Workspace opening with the project's host connected, the input history across sessions, and the terminal restored
# (stty -g, alternate screen, cursor) after a detach, SIGTERM, SIGHUP and a panic. Under tools/run_check.py the per-test results are written to
# $HOH_EVIDENCE_DIR/test-results.jsonl, also when tests fail; tests whose names carry no TEST id count but add no line
# (TEST-001-01/02 arrive with M2-T13). Fails if no test passed. Then the AC-015-02 four-path matrix (tui_matrix, CR-045):
# test_015_02_direct, _ssh, _tmux and _ssh_tmux must pass, and every variant (the tmux paths with tmux's mouse off and on)
# must have recorded its finished cases and not-applicable clauses (scripts/product/tui_matrix_gate.py). The same run and
# gate hold the last column and the exact fit (CR-048): test_015_01_direct, _ssh, _tmux and _ssh_tmux, each at 80, 120 and
# 180 columns with every case of the platform manifest recorded. The draw-path guard runs first (CR-048 decisions 2 and 3
# want both proofs in this check of one candidate). Check the classifier, the environment
# guards and the embedded tables here too, before opening a PTY. test_015_01_tables_<path>
# draws the disagreements and the controls on the four real paths.
# And the whole terminal-width corpus (DC-T07S4B2-STEP2 Amendment 3): test_015_01_corpus_direct, _ssh, _tmux and _ssh_tmux
# draw every item of tests/fixtures/terminal-width/corpus.json with hoh's own canvas and judge each by the terminal's
# report and the cells; the gate requires every item, once, on every path.
# The same run and gate hold AC-015-01's other then-clauses (S3): test_015_01_<clause>_<path> on the four paths. The
# gate requires each clause's record; a missing clause, a skipped one, a duplicate or a record of no part of the gate fails
# the check.
# Then a product tree remeasures the four terminal-width paths side by side and fails on any drift (nonzero, never 78).
set -Eeuo pipefail
# shellcheck source=scripts/product/m4shared.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/m4shared.sh"  # under the shared D4 measurement lock
cd "$(dirname -- "${BASH_SOURCE[0]}")/../.."
# The matrix panics unless this check id is set. run_check sets it; a direct run does too.
export HOH_CHECK_ID="${HOH_CHECK_ID:-tui-pty}"
if [[ "$HOH_CHECK_ID" != "tui-pty" ]]; then
  echo "tui-pty: HOH_CHECK_ID must be tui-pty" >&2
  exit 2
fi
log="$(mktemp)"; matrix_log="$(mktemp)"; record="$(mktemp)"; trap 'rm -f "$log" "$matrix_log" "$record"' EXIT
rc=0
# The guard: its exit code, its log's lines, a test run at all (a filter that matches nothing exits 0), and the test that
# reads the product.
require_pass() {
  local name
  for name in "$@"; do
    if [[ "$(grep -Fxc "test $name ... ok" "$log" || true)" != 1 ]]; then
      echo "tui-pty: $name did not pass exactly once." >&2
      exit 3
    fi
  done
}
cargo test -p hoh-client --locked --test ui_glyph_inventory --test width_oracle -- t07s4b2b_ width_module_mir_has_no_env_or_path_hint_access | tee "$log" || rc=$?
if [[ -n "${HOH_EVIDENCE_DIR:-}" ]]; then
  python3 scripts/product/test_results.py --log "$log" --out "$HOH_EVIDENCE_DIR/test-results.jsonl"
fi
[[ "$rc" -eq 0 ]] || exit "$rc"
python3 scripts/product/test_results.py --log "$log" --check-stdout
guarded="$(grep -Ec '^test .* \.\.\. ok$' "$log" || true)"
if [[ "$guarded" -eq 0 ]]; then
  echo "NO_TESTS: the draw-path guard ran 0 tests." >&2
  exit 3
fi
require_pass t07s4b2b_every_draw_path_goes_through_the_canvas \
  width_module_mir_has_no_env_or_path_hint_access \
  t07s4b2b_client_environment_reads_are_accounted_for \
  tests::t07s4b2b_the_matrix_clusters_are_the_classifiers_choice
echo "tui-pty: the draw-path guard: $guarded tests passed." >&2
# The manifest, all platform directories, all embedded bytes and the production
# intersection must agree on this same candidate. No TEST id on these unit tests.
cargo test -p hoh-width --locked --lib -- client_tests::embedded::tests::embedded_ | tee "$log"
python3 scripts/product/test_results.py --log "$log" --check-stdout
require_pass client_tests::embedded::tests::embedded_intersection_loads_all_committed_platforms_and_paths \
  client_tests::embedded::tests::embedded_platforms_match_all_committed_platform_directories_and_manifest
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
# Judge the same completed runs independently, before starting terminal-width.
# A failure in one gate must not hide the result of the other.
matrix_rc=0
evidence_rc=0
python3 scripts/product/tui_matrix_gate.py --log "$matrix_log" --manifest "tests/fixtures/tui-matrix/${platform}.json" \
  --record "$record" || matrix_rc=$?
if [[ -n "${HOH_EVIDENCE_DIR:-}" ]]; then
  python3 scripts/product/evidence_gate.py --check tui-pty --evidence "$HOH_EVIDENCE_DIR" --log "$log" --log "$matrix_log" || evidence_rc=$?
  echo "tui-pty: matrix gate exit $matrix_rc, evidence gate exit $evidence_rc" >&2
fi
[[ "$matrix_rc" -eq 0 ]] || exit "$matrix_rc"
[[ "$evidence_rc" -eq 0 ]] || exit "$evidence_rc"
passed="$(grep -h -Eo 'test result: [a-z]+\. [0-9]+ passed' "$log" "$matrix_log" | awk '{s+=$4} END {print s+0}')"
if [[ "$passed" -eq 0 ]]; then
  echo "NO_TESTS: the tui-pty check passed 0 executed tests; an empty or all-ignored suite is not evidence." >&2
  exit 3
fi
if [[ -f Cargo.toml ]]; then
  # Product trees have Cargo.toml. The bundle stand-in that copies only this script has none and keeps today's
  # exit code. A tree with Cargo.toml never skips a missing platform or a drift.
  # run_check and timeout signal the whole process group: cargo or the driver gets the signal itself. With these traps
  # bash waits for that foreground child, which reaps its measurers, and only then exits 128+signal.
  trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM
  tw_binary="$(cargo build -p hoh-terminal-width --locked --release --example terminal-width \
    --message-format=json-render-diagnostics | python3 tools/terminal-width/built_example.py)"
  tw_parent=""
  if [[ -n ${HOH_EVIDENCE_DIR:-} ]]; then
    tw_out=$HOH_EVIDENCE_DIR/terminal-width
  else
    # The raw traces are large: on disk, in the checkout's ignored directory. Removed only after the phase passed.
    mkdir -p .hoh-dev/self-tests
    tw_parent="$(mktemp -d "$PWD/.hoh-dev/self-tests/tui-pty-terminal-width-XXXXXX")"
    trap 'rm -f "$log" "$matrix_log" "$record"
      [[ ! -d "$tw_parent" ]] || echo "tui-pty: terminal-width output kept: $tw_parent" >&2' EXIT
    tw_out=$tw_parent/terminal-width
  fi
  tw_rc=0
  python3 tools/terminal-width/side_by_side.py --side-by-side --slot-held --binary "$tw_binary" --out "$tw_out" || tw_rc=$?
  if [[ "$tw_rc" -ne 0 ]]; then
    echo "tui-pty: the terminal-width phase failed (exit $tw_rc)" >&2
    exit 1
  fi
  [[ -z "$tw_parent" ]] || rm -rf -- "$tw_parent"
fi
echo "tui-pty: $passed tests passed." >&2
