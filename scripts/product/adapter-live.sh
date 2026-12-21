#!/usr/bin/env bash
# Check "adapter-live" (mode live): the native adapters against the installed CLIs, with model calls.
#   TEST-025-04  claude  crates/hoh-agents/tests/claude_live.rs::claude_live_turns_resume_and_cancel
#   TEST-024-04  codex   crates/hoh-agents/tests/codex_live.rs::codex_live_turn_and_cancel
#   TEST-026-04  pi      crates/hoh-agents/tests/pi_live.rs::pi_live_turns_resume_and_cancel
#   TEST-006-03  doctor  crates/hoh-app/tests/doctor_live.rs::doctor_live_versions_whitelist_and_verified_logins
#   TEST-053-05  qa      crates/hoh-app/tests/verification_live.rs::verification_live_candidate_to_qa
#   TEST-021-07  commander  crates/hoh-agents/tests/commander_live.rs::commander_live_read_only_turns
#   TEST-014-05  publicstreams  crates/hoh-app/tests/public_streams_live.rs::public_streams_live_three_agents_detach_cancel
# Each is an ignored test whose name carries no TEST id (so the integration check never reports it as skipped); it
# writes $HOH_LIVE_OUT/<agent>-live-verdict.json, which scripts/product/adapter_live.py turns into test-results.jsonl
# lines and live-sessions.json (contracts/live-session.schema.json). A verdict is PASS, BLOCKED (CLI missing, not logged
# in, or claude run as root), NOT_RUN (pi not installed, AC-026-04) or FAIL; BLOCKED and NOT_RUN are reported SKIPPED,
# never PASS, and every row's detail starts `verdict=<status>: snapshot=<id>; user_path=<agent>=<version>,...`. Exit
# 0 = all PASS, 1 = any FAIL, 3 = otherwise BLOCKED or NOT_RUN.
# The check runs on the registered agent snapshot C' only (docs/adr/ADR-045.md decisions 2, 3 and 5): adapter_live.py
# bind takes it from the frozen environment's probes.agent_snapshot block (HOH_CANDIDATE_FILE; a development self-test
# without a candidate names it in HOH_AGENT_SNAPSHOT). The script locates the snapshot (no verify), takes LOCK_SH
# on fd 9, then bind verifies it and binds the candidate to it, before
# HOH_CANDIDATE_FILE is unset. No snapshot: every live row BLOCKED, exit 3; a modified one or a candidate prepared on
# another: every live row FAIL, exit 1. The use lock (never
# inherited by a scenario) is held from before the first verify until the verify after the last scenario. Then it records each agent's login status, and runs the
# scenarios in E-live: PATH starts with <C'>/bin:<C'>/node/bin, then the inherited PATH without the repository's own
# .hoh-dev/{venv,runtime/node,tooling}/bin entries, its main checkout's too in a linked worktree (recorded as path_removed), the updaters switched off, the inherited PI_* (but
# PI_CODING_AGENT_DIR), CODEX_MANAGED_*, NODE_PATH, NODE_OPTIONS and LD_* removed, TMPDIR a short directory of its own
# under ${XDG_CACHE_HOME:-$HOME/.cache}/hoh-live (adapter_live.py preflight: the steer companion's host socket fits).
# adapter_live.py post then verifies the snapshot again (a change makes every live row FAIL), checks every session's
# cli_version against the snapshot, recomputes the doctor row from its observations (decision 7) and writes
# test-results.jsonl once, atomically, after the bytes it already had.
# commander is the Commander's read-only profile on claude, codex and pi (CR-024, docs/adr/ADR-032.md decision 8): it
# needs all three (its full-access controls run claude's YOLO profile, so not as root). commander and publicstreams
# (TEST-014-05) are v1 only: under
# HOH_LIVE_PROFILE=v0.1 neither is run, each is recorded NOT_RUN ("v1 only"), and those NOT_RUN rows do not make the exit code
# 3; every other BLOCKED or NOT_RUN still does. Under v1 they run and count like the others.
# qa is one candidate->QA loop through hoh with the default team (docs/adr/ADR-029.md, AC-053-05): Developer claude,
# QA pi, Reviewer codex; claude in place of a missing pi or codex only under an explicit HOH_LIVE_PROFILE=v0.1. It is
# BLOCKED without claude, as root, or without pi or codex otherwise; its PASS counts only with the native sessions of
# the agents its verdict says it bound.
# The parent agent session's variables are removed first, as the protocol recorder does, so a nested run is a fresh
# native session; each scenario gets no inherited HOH_* name but the HOH_LIVE_* ones (S2D-RCA-007; the removed names
# are recorded in agent-snapshot.json, never their values). bind prints those names one per line. A name that cannot
# be one line (a newline or a NUL) is FAIL `preflight: hoh_name_unrepresentable` before any scenario (S2D0-R-200).
# `unset` only edits shell identifiers, so the scenario command is `env --unset` for every name, quoted.
set -Eeuo pipefail
# shellcheck source=scripts/product/m4shared.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/m4shared.sh"  # under the shared D4 measurement lock
cd "$(dirname -- "${BASH_SOURCE[0]}")/../.."
out="${HOH_EVIDENCE_DIR:-$(mktemp -d)}"
mkdir -p "$out"
unset AI_AGENT CLAUDECODE CLAUDE_PID CLAUDE_EFFORT CLAUDE_CODE_SESSION_ID CLAUDE_CODE_CHILD_SESSION \
  CLAUDE_CODE_MESSAGING_SOCKET CLAUDE_CODE_MESSAGING_TOKEN CLAUDE_CODE_SESSION_ATTENDED CLAUDE_CODE_ENTRYPOINT \
  CLAUDE_CODE_EXECPATH CODEX_SANDBOX CODEX_SANDBOX_NETWORK_DISABLED

# The snapshot C' and its binding to the candidate (decision 3), before any scenario and before HOH_CANDIDATE_FILE is
# unset; agent-snapshot.json is written before PATH changes (decision 5).
# Locate (no verify) and take LOCK_SH before bind's first verify (S2C-R-105).
bound=0 snapshot="" lock="" removed="" removed_hoh_names=() hoh_drop=() livetmp=""
# Record a FAIL on the binding and do not run scenarios. Returns 0 so `set -e` still reaches `post`.
refuse_hoh_names() {
  local reason="$1"
  python3 - "$out" "$reason" <<'PY'
import sys
from pathlib import Path
sys.path.insert(0, "scripts/product")
import adapter_live
out, reason = Path(sys.argv[1]), sys.argv[2]
record = adapter_live.read_json(out / "agent-snapshot.json")
record["result"] = {"status": "FAIL", "reason": reason}
adapter_live.write_json(out / "agent-snapshot.json", record)
print(f"adapter-live: FAIL: {reason}", file=sys.stderr)
PY
}
if located_out="$(python3 scripts/product/adapter_live.py locate --out "$out")"; then
  { read -r snapshot; read -r lock; } <<< "$located_out"
  mkdir -p "$(dirname -- "$lock")"
  exec 9>>"$lock"
  python3 scripts/product/adapter_live.py lock --fd 9
fi
if binding="$(python3 scripts/product/adapter_live.py bind --out "$out")"; then
  # Line 3 is the names E-live removes (empty when there are none). Every later line is one inherited HOH_* name
  # but the HOH_LIVE_* ones, read back whole: no word splitting and no pathname expansion (S2D0-R-200).
  mapfile -t bind_lines <<< "$binding"
  snapshot="${bind_lines[0]:-}"
  lock="${bind_lines[1]:-}"
  removed="${bind_lines[2]:-}"
  if ((${#bind_lines[@]} > 3)); then
    removed_hoh_names=("${bind_lines[@]:3}")
  fi
  bound=1
fi
# DC-LIVE-INTR: hold the use lock until the scenario's group drains, bounded on interrupt to 1.4 s from handler
# entry (a leftover at that deadline is named). Normal completion also drains and fails any leftover group (M5).
# M4: descendants that leave this group (setsid by a host or agent) are outside this group-kill guarantee, as with
# run_check's group kill; the TMPDIR retained after an interrupt remains available for their late writes.
interrupted="" scenario_pid="" ending="no running scenario" keep_reason=""
cleanup() {
  if [[ -z "$livetmp" ]]; then
    return 0
  elif [[ -n "$interrupted" || -n "$keep_reason" ]]; then
    printf 'adapter-live: %s: kept the E-live TMPDIR %s (pgid=%s; %s)\n' \
      "${keep_reason:-interrupted by SIG$interrupted}" "$livetmp" "${scenario_pid:-none}" "$ending" >&2
  else
    rm -rf -- "$livetmp"
  fi
}
# Linux's kill -0 sees an unreaped zombie too. wait only reaps S, not all of S's descendants.
group_pids() {
  local entry stat tail pid
  local -a fields
  for entry in /proc/[0-9]*/stat; do
    IFS= read -r stat < "$entry" 2>/dev/null || continue
    tail="${stat##*) }"
    read -r -a fields <<< "$tail"
    if [[ "${fields[2]:-}" == "$scenario_pid" ]]; then
      pid="${entry%/stat}"
      printf '%s ' "${pid##*/}"
    fi
  done
}
stop_scenario() {
  local term_until="$1" drain_until="$2"
  kill -TERM -- "-$scenario_pid" 2>/dev/null || true
  ending="ended after TERM"
  while kill -0 -- "-$scenario_pid" 2>/dev/null && (( ${EPOCHREALTIME/./} < term_until )); do
    sleep 0.05
  done
  if kill -0 -- "-$scenario_pid" 2>/dev/null; then
    ending="ended after KILL"
    kill -KILL -- "-$scenario_pid" 2>/dev/null || true
  fi
  wait "$scenario_pid" 2>/dev/null || true
  # M2': keep fd 9 until the whole group disappears, including adopted zombies, within the caller's bound.
  while kill -0 -- "-$scenario_pid" 2>/dev/null && (( ${EPOCHREALTIME/./} < drain_until )); do
    sleep 0.01
  done
  if kill -0 -- "-$scenario_pid" 2>/dev/null; then
    ending="not empty after ${ending#ended after }"
    printf 'adapter-live: scenario group %s not empty at exit: %s\n' "$scenario_pid" "$(group_pids)" >&2
    return 1
  fi
}
interrupt() {
  local started="${EPOCHREALTIME/./}"
  trap '' HUP INT QUIT TERM USR1 USR2 ALRM VTALRM XCPU XFSZ
  interrupted="$1"
  if [[ -n "$scenario_pid" ]]; then
    stop_scenario "$((started + 900000))" "$((started + 1400000))" || true
  fi
  exit "$2"
}
trap cleanup EXIT
trap 'interrupt HUP 129' HUP
trap 'interrupt INT 130' INT
trap 'interrupt QUIT 131' QUIT
trap 'interrupt TERM 143' TERM
trap 'interrupt USR1 138' USR1
trap 'interrupt USR2 140' USR2
trap 'interrupt ALRM 142' ALRM
trap 'interrupt VTALRM 154' VTALRM
trap 'interrupt XCPU 152' XCPU
trap 'interrupt XFSZ 153' XFSZ
if [[ "$bound" == 1 ]]; then
  # Drop every listed name from a child and refuse unless nothing but HOH_LIVE_* remains. A name the line split, or
  # one `env --unset` cannot apply, must not reach a scenario.
  for inherited in "${removed_hoh_names[@]}"; do
    hoh_drop+=("--unset=${inherited}")
  done
  if ! env "${hoh_drop[@]}" python3 -c 'import os,sys; sys.exit(1 if any(k.startswith("HOH_") and not k.startswith("HOH_LIVE_") for k in os.environ) else 0)'; then
    refuse_hoh_names 'preflight: hoh_name_unrepresentable: an inherited HOH_* name was not removed before the scenarios' || true
    bound=0
  fi
fi
if [[ "$bound" == 1 ]]; then
  # The use lock is already held (LOCK_SH on fd 9, taken before bind's verify) and closed for every scenario (9>&-).
  # E-live (decision 2): the snapshot first on PATH, then the inherited PATH without the repository's own development
  # tool directories (S2D2-RCA-002: bind recorded the entries it drops), its updaters off, the inherited names that would
  # redirect it removed (names only are recorded, in agent-snapshot.json), a TMPDIR of the check's own.
  for name in $removed; do unset "$name"; done
  # The x keeps a trailing newline of the last entry, which the command substitution would strip. Nothing left is
  # nothing appended: an empty last entry would be the current directory (S2D1-R-204).
  elive_path="$(python3 scripts/product/adapter_live.py elive-path && printf x)"
  elive_path="${elive_path%x}"
  export PATH="$snapshot/bin:$snapshot/node/bin${elive_path:+:$elive_path}"
  export DISABLE_AUTOUPDATER=1 DISABLE_UPDATES=1 PI_SKIP_VERSION_CHECK=1 PI_OFFLINE=1 PI_TELEMETRY=0
  # The TMPDIR is short and outside the evidence directory, whatever --out is (S2D-RCA-009): under the live base the
  # live tests' worlds use (XDG_CACHE_HOME, else HOME/.cache; never the system /tmp). Normal exit removes the exact
  # path; an interrupt first ends the running scenario's group, then keeps and names the directory (DC-LIVE-INTR).
  # The preflight fails every live row before any scenario when the steer companion's host socket would not fit in it.
  livebase="${XDG_CACHE_HOME:-$HOME/.cache}/hoh-live"
  mkdir -p "$livebase"
  livetmp="$(mktemp -d -p "$livebase" adapter-live.XXXXXX)"
  export TMPDIR="$livetmp"
  python3 scripts/product/adapter_live.py preflight --out "$out" --tmpdir "$livetmp" || bound=0
fi
if [[ "$bound" == 1 ]]; then
  # Each agent's login status before the run, from the test side's own rules (decision 6).
  python3 scripts/product/live_login_status.py --snapshot "$snapshot" --out "$out" 9>&- > "$out/login-status.log" 2>&1 || true
fi

# live <agent> <test binary> <test name> [package]
live() {
  local agent="$1" binary="$2" name="$3" package="${4:-hoh-agents}" scenario verdict cli bin codex pi missing=""
  scenario="$out/$agent"
  mkdir -p "$scenario"
  verdict="$scenario/$agent-live-verdict.json"
  rm -f "$verdict"
  [[ "$bound" == 1 ]] || return 0
  # doctor runs every installed CLI itself ("hoh" stands for the binary under test, always present); qa and
  # publicstreams need claude for their Developer, and pi and codex for their default QA and Reviewer (qa: unless
  # HOH_LIVE_PROFILE=v0.1).
  case "$agent" in steer) cli=codex;; doctor) cli=hoh;; qa|commander|publicstreams) cli=claude;; *) cli="$agent";; esac
  if [[ "$cli" == hoh ]]; then bin=hoh; else bin="$(command -v "$cli" || true)"; fi
  codex="$bin" pi="$bin"
  if [[ "$agent" == commander || "$agent" == publicstreams ]]; then
    codex="$(command -v codex || true)" pi="$(command -v pi || true)"
    [[ -n "$pi" ]] || missing+="pi "
    [[ -n "$codex" ]] || missing+="codex "
  fi
  if [[ "$agent" == qa ]]; then
    codex="$(command -v codex || true)" pi="$(command -v pi || true)"
    if [[ "${HOH_LIVE_PROFILE:-}" != v0.1 ]]; then
      [[ -n "$pi" ]] || missing+="pi "
      [[ -n "$codex" ]] || missing+="codex "
    fi
  fi
  if [[ ("$agent" == commander || "$agent" == publicstreams) && "${HOH_LIVE_PROFILE:-}" == v0.1 ]]; then
    # v1 only: recorded, not run, and not counted. No cargo, and not BLOCKED for a missing pi/codex.
    printf '{"status": "NOT_RUN", "detail": "v1 only", "sessions": []}\n' > "$verdict"
  elif [[ -z "$bin" && "$agent" == pi ]]; then
    printf '{"status": "NOT_RUN", "detail": "pi is not installed", "sessions": []}\n' > "$verdict"
  elif [[ -z "$bin" ]]; then
    printf '{"status": "BLOCKED", "detail": "%s is not installed", "sessions": []}\n' "$cli" > "$verdict"
  elif [[ ("$agent" == claude || "$agent" == qa || "$agent" == commander || "$agent" == steer || "$agent" == publicstreams) \
          && "$(id -u)" == 0 ]]; then
    # AC-025-04 runs as a non-root user: the adapter never bypasses permissions as root.
    printf '{"status": "BLOCKED", "detail": "running as root", "sessions": []}\n' > "$verdict"
  elif [[ -n "$missing" && ("$agent" == commander || "$agent" == publicstreams) ]]; then
    printf '{"status": "BLOCKED", "detail": "%s not installed (this check runs on claude, codex and pi)", "sessions": []}\n' \
      "${missing% }" > "$verdict"
  elif [[ -n "$missing" ]]; then
    printf '{"status": "BLOCKED", "detail": "%s not installed (the default QA and Reviewer; HOH_LIVE_PROFILE=v0.1 puts claude in their place)", "sessions": []}\n' \
      "${missing% }" > "$verdict"
  else
    # Only this driver owns run_check's evidence context. A scenario may start an inner host whose agents run fixture
    # checks directly; none may inherit the outer evidence directory or its candidate/check identity. Keep the live
    # profile here for the scenario's team selection; the product's agent gate strips it before native turns start.
    # Job control only for this launch gives the scenario its own group (pgid = $!). The parent's builtin wait
    # takes trapped signals immediately; the handler owns that group. Keep stdin and close the use-lock fd.
    set -m
    (
      trap - INT QUIT
      unset HOH_EVIDENCE_DIR HOH_CHECK_ID HOH_CANDIDATE_ID HOH_SPEC_SHA256 HOH_CANDIDATE_FILE HOH_CHECK_RECORD_ID
      # The snapshot's selection never reaches a native agent (S2D-F-101; the gate strips both too).
      unset HOH_AGENT_SNAPSHOT_ROOT HOH_AGENT_SNAPSHOT
      # No other inherited HOH_* name either but the HOH_LIVE_* ones the scenarios read (S2D-RCA-007). `unset` removes
      # a shell identifier only; a name with a space or a glob stays in the environment block, so `env --unset` (one
      # quoted argument per name, built above) is what the scenario command actually runs under (S2D0-R-200).
      for inherited in "${removed_hoh_names[@]}"; do
        if [[ "$inherited" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then
          unset -- "$inherited"
        fi
      done
      if [[ "$agent" == publicstreams ]]; then
        # TEST-014-05 reads no HOH_LIVE_* but its output directory (S2D-R-404); its login records beside it.
        mkdir -p "$scenario/login-status"
        for file in "$out"/login-status/*; do [[ -f "$file" ]] && cp -- "$file" "$scenario/login-status/"; done
        env "${hoh_drop[@]}" HOH_LIVE_OUT="$scenario" cargo test -p "$package" --locked --test "$binary" -- --ignored --exact "$name" --nocapture
      else
        env "${hoh_drop[@]}" HOH_LIVE_OUT="$scenario" HOH_LIVE_CLAUDE="$bin" HOH_LIVE_CODEX="$codex" HOH_LIVE_PI="$pi" cargo test -p "$package" \
          --locked --test "$binary" -- --ignored --exact "$name" --nocapture
      fi
    ) 9>&- <&0 > "$out/$agent-live.log" 2>&1 &
    scenario_pid=$!
    set +m
    wait "$scenario_pid" || true
    if kill -0 -- "-$scenario_pid" 2>/dev/null; then
      local started="${EPOCHREALTIME/./}" leftover drained=1
      leftover="leftover scenario group $scenario_pid: $(group_pids)"
      printf 'adapter-live: %s\n' "$leftover" >&2
      # M5: up to 1 s for TERM, then up to 2 s for KILL/drain. A leftover is a scenario failure even if it drains.
      stop_scenario "$((started + 1000000))" "$((started + 3000000))" || drained=0
      python3 - "$verdict" "$agent" "$leftover" <<'PYFAIL'
import json, sys
from pathlib import Path
path, agent, reason = sys.argv[1:]
record = {"status": "FAIL", "detail": reason, "sessions": []}
if agent == "publicstreams":
    record["fields"] = {field: {"status": "FAIL", "row": "A", "reasons": [reason], "cause": None}
                        for field in ("claude", "codex", "pi", "cancel")}
Path(path).write_text(json.dumps(record) + "\n")
PYFAIL
      if [[ "$drained" == 0 ]]; then
        keep_reason="$leftover"
        exit 1
      fi
    fi
    scenario_pid="" ending="no running scenario"
  fi
}
live claude claude_live claude_live_turns_resume_and_cancel
live codex codex_live codex_live_turn_and_cancel
live steer product steer_live::test_017_02_steer_boundaries_live hoh-app
live pi pi_live pi_live_turns_resume_and_cancel
# doctor runs every installed CLI itself; "hoh" stands for the binary under test (always present).
live doctor doctor_live doctor_live_versions_whitelist_and_verified_logins hoh-app
live qa verification_live verification_live_candidate_to_qa hoh-app
live commander commander_live commander_live_read_only_turns
live publicstreams public_streams_live public_streams_live_three_agents_detach_cancel hoh-app

# The verify after the last scenario (still under the use lock), the bindings and post-assertions, one atomic write.
rc=0
python3 scripts/product/adapter_live.py post --out "$out" || rc=$?
exit "$rc"
