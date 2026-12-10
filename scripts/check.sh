#!/usr/bin/env bash
set -Eeuo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
[[ ! -f "$ROOT/.hoh-dev/env.sh" ]] || source "$ROOT/.hoh-dev/env.sh"
# Before m4shared.sh, whose `m4measure shared` imports the package: no .pyc in the checkout (C5FIX3-R-352).
export PYTHONDONTWRITEBYTECODE=1
case "${1:---bundle}" in
 --bundle|--reports)
  # The bundle steps need jsonschema (requirements-dev.txt): say so before anything runs, not in a traceback after the
  # shared lock (CHECK-JSONSCHEMA); with no python3 at all, say that (LOW6-R-103).
  if ! command -v python3 >/dev/null; then
    echo "check.sh: no python3 on PATH; install Python 3.11 or later with requirements-dev.txt (README) and run again" >&2
    exit 3
  fi
  if ! python3 -c 'import jsonschema' 2>/dev/null; then
    echo "check.sh: $(command -v python3) ($(python3 -V 2>&1)) cannot import jsonschema; install requirements-dev.txt into its environment (README) and run again" >&2
    exit 3
  fi;;
esac
case "${1:---bundle}" in
 --bundle|--reports|--product)
  # The bundle suite (--bundle, and --reports which runs it) starts real systemd units (guardians, work and recorder
  # scopes), --product runs cargo (M4T03A-405): like every cargo entry point each waits for an exclusive M4 measurement
  # under the shared D4 lock (C5-FIX3 (e); a recorded no-op where no lock is registered, CI). Sourced before the cd:
  # it runs this script again by the path it was started with, relative to the caller's directory (C5FIX3-R-203).
  # shellcheck source=scripts/product/m4shared.sh
  source "$ROOT/scripts/product/m4shared.sh";;
esac
cd "$ROOT"
case "${1:---bundle}" in
 --bundle)
  python3 tools/validate_bundle.py
  python3 tools/baseline.py verify
  # The self-test never writes into a check it runs inside: none of tools/agent_task.py CHECK_VARIABLES reaches its
  # tools and scripts (tests/bundle/test_tools.py checks this list).
  env -u HOH_EVIDENCE_DIR -u HOH_CHECK_ID -u HOH_CANDIDATE_ID -u HOH_SPEC_SHA256 -u HOH_CANDIDATE_FILE -u HOH_CHECK_RECORD_ID \
    python3 -m unittest discover -s tests/bundle -p 'test_*.py' -v
  ;;
 --reports)
  # Regenerates reports/ from this machine. Commit them only together with the code they describe.
  # tools/test_bundle.py runs the same suite as --bundle: under the shared D4 lock too (C5-FIX3 (e)).
  python3 tools/validate_bundle.py --output reports/bundle-validation.json >/dev/null
  python3 tools/test_bundle.py --output reports/tests-bundle.json
  python3 tools/preflight.py --output reports/environment-preflight.json >/dev/null || true
  ;;
 --product)
  [[ -f Cargo.toml ]] || { echo 'NOT_IMPLEMENTED: no Cargo workspace. Bundle checks cannot certify product acceptance.' >&2; exit 3; }
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  # Every test binary runs also after one failed (PREPRNFF-R-100); cargo still exits non-zero.
  cargo test --workspace --locked --no-fail-fast
  echo 'Only Rust checks ran. Release acceptance runs each check of the frozen check plan via tools/run_check.py, then tools/release_gate.py.' >&2
  [[ -n "${HOH_RELEASE_MANIFEST:-}" ]] || { echo 'Set HOH_RELEASE_MANIFEST to the complete version-bound release manifest.' >&2; exit 3; }
  python3 tools/release_gate.py --manifest "$HOH_RELEASE_MANIFEST"
  ;;
 *) echo 'Usage: scripts/check.sh --bundle | --reports | --product' >&2; exit 64;;
esac
