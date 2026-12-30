#!/usr/bin/env bash
# Checks "unit" and "integration": run one class of Rust tests and fail if none passed, so an empty
# or all-ignored suite can never count as evidence. unit = library/binary unit tests plus doctests;
# integration = tests/ targets. Under tools/run_check.py the per-test results are written to
# $HOH_EVIDENCE_DIR/test-results.jsonl (CR-003), also when tests fail.
set -Eeuo pipefail
# Wrapped integration verifies its inherited locks after installing its EXIT collector.
if [[ "${1:-}" != integration || -z "${HOH_M4_LOCKS+x}" ]]; then
  # shellcheck source=scripts/product/m4shared.sh
  source "$(dirname -- "${BASH_SOURCE[0]}")/m4shared.sh"  # under the shared D4 measurement lock
fi
cd "$(dirname -- "${BASH_SOURCE[0]}")/../.."
case "${1:-}" in
  unit) selector=(--lib --bins);;
  integration) selector=(--test '*');;
  *) echo 'usage: cargo-tests.sh unit|integration' >&2; exit 64;;
esac
log="$(mktemp)"; trap 'rm -f "$log"' EXIT
m4=(python3 scripts/product/m4measure)
wrapped=0
[[ -z "${HOH_M4_LOCKS+x}" ]] || wrapped=1
if [[ "$1" == integration ]]; then
  created_evidence_dir=0
  if [[ -z "${HOH_EVIDENCE_DIR:-}" ]]; then
    HOH_EVIDENCE_DIR="$(mktemp -d -t m4-integration-XXXXXX)"
    export HOH_EVIDENCE_DIR
    created_evidence_dir=1
    echo "integration diagnostics: $HOH_EVIDENCE_DIR" >&2
  fi
  obtained=0
  integration_exit() {
    local original=$? final=0 step=0
    trap - EXIT
    set +e
    if [[ "$wrapped" == 1 ]]; then
      "${m4[@]}" teardown --group release; step=$?
      [[ "$step" == 0 ]] || final=1
      "${m4[@]}" verdict --final; step=$?
      [[ "$step" == 0 || "$step" == 78 ]] || final=1
    fi
    # LOW18-R-157: derive and collect only after THIS execution obtained its identity. A refused start leaves the
    # evidence directory byte-identical (an old marker is not rewritten under itself).
    if [[ "$obtained" == 1 ]]; then
      "${m4[@]}" derive; step=$?
      [[ "$final" != 0 ]] || final=$step
      "${m4[@]}" collect --evidence "$HOH_EVIDENCE_DIR"; step=$?
      [[ "$step" == 0 ]] || final=1
    fi
    rm -f "$log"
    # Cargo/format failures outrank admission; NO_TESTS retains its established code 3.
    if [[ "$original" == 3 ]]; then final=3
    elif [[ "$original" != 0 && "$original" != 78 ]]; then final=1; fi
    # CARGO-TESTS-MKTEMP (decision B, 2026-12-10): keep the directory this script created (it can hold the only
    # m4-measurements.json) and re-print its path with a removal hint at exit; never delete it.
    if [[ "$created_evidence_dir" == 1 ]]; then
      printf 'integration diagnostics kept at %s; remove it when no longer needed: rm -rf -- %q\n' \
        "$HOH_EVIDENCE_DIR" "$HOH_EVIDENCE_DIR" >&2
    fi
    exit "$final"
  }
  trap integration_exit EXIT
  if "${m4[@]}" begin; then
    obtained=1
  else
    exit 1
  fi
  reference_rc=0
  if [[ "$wrapped" == 1 ]]; then
    "${m4[@]}" reference || reference_rc=$?
    [[ "$reference_rc" == 0 || "$reference_rc" == 78 ]] || exit 1
  fi
fi
rc=0
# The parsed log is cargo's stdout only: its stderr (build output, and diagnostics of the processes the tests start)
# stays on this script's stderr, where it cannot break a libtest result line (M3QA-018, DC-QA018).
# --no-fail-fast: every test binary runs even after one failed, so the results after it are evidence too (QA-C-006);
# cargo still exits non-zero when any failed.
if [[ "$1" == integration && "$wrapped" == 1 ]]; then
  "${m4[@]}" phase debug_integration -- cargo test --workspace --locked --no-fail-fast "${selector[@]}" | tee "$log" || rc=$?
  "${m4[@]}" debug-log --log "$log" || rc=1
else
  cargo test --workspace --locked --no-fail-fast "${selector[@]}" | tee "$log" || rc=$?
fi
if [[ "$1" == unit ]]; then cargo test --workspace --locked --no-fail-fast --doc | tee -a "$log" || rc=$?; fi
if [[ -n "${HOH_EVIDENCE_DIR:-}" ]]; then
  python3 scripts/product/test_results.py --log "$log" --out "$HOH_EVIDENCE_DIR/test-results.jsonl"
fi
[[ "$rc" -eq 0 ]] || exit "$rc"
python3 scripts/product/test_results.py --log "$log" --check-stdout
# Count executed tests from the summaries; ignored and filtered tests do not count.
passed="$(grep -Eo 'test result: [a-z]+\. [0-9]+ passed' "$log" | awk '{s+=$4} END {print s+0}')"
if [[ "$passed" -eq 0 ]]; then
  echo "NO_TESTS: the $1 check passed 0 executed tests; an empty or all-ignored suite is not evidence." >&2
  exit 3
fi
# The records of the TESTs this check owns: 015-03 in integration, 016-02 and 016-04 in unit (T07AU-R-015, T08AU-R-005).
# The bundle's stand-in trees have no crates, so nothing there could leave them.
if [[ -n "${HOH_EVIDENCE_DIR:-}" && -d crates/hoh-app/tests ]]; then
  python3 scripts/product/evidence_gate.py --check "$1" --evidence "$HOH_EVIDENCE_DIR" --log "$log"
fi
echo "$1: $passed tests passed." >&2
if [[ "$1" == integration ]]; then
  earlier='' reason=''
  if [[ "$wrapped" == 0 ]]; then reason=MEASUREMENT_NOISE
  elif [[ "$reference_rc" == 78 ]]; then reason=REFERENCE_ENV_MISMATCH; fi
  for phase in release_build fixture_verify backfill measure; do
    if [[ -n "$reason" ]]; then
      args=(phase "$phase" --not-executed "$reason")
      [[ -z "$earlier" ]] || args+=(--cause-phase "$earlier")
      "${m4[@]}" "${args[@]}"
      continue
    fi
    # R2/F2/R3 provide the release dispatcher. Missing implementations are real phase failures.
    phase_rc=0
    "${m4[@]}" phase "$phase" -- python3 scripts/product/m4measure release "$phase" || phase_rc=$?
    if [[ "$phase_rc" != 0 ]]; then
      earlier="$phase"
      reason=$(python3 - "$HOH_EVIDENCE_DIR/m4/phases/$phase.json" <<'PY'
import json, sys
r=json.load(open(sys.argv[1]))
print('PHASE_TIMEOUT_EARLIER' if r.get('reason')=='PHASE_TIMEOUT' else 'PHASE_FAILED_EARLIER')
PY
)
      # Non-timeout backfill failure does not suppress independent SSE measurements.
      if [[ "$phase" == backfill && "$reason" != PHASE_TIMEOUT_EARLIER ]]; then reason=''; fi
    fi
  done
fi
