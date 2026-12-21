# Review record: M4-T05 done (Eight public block actions and bounded rendering)

## Lead summary

M4-T05 (REQ-012; acceptance AC-012-01..04; done_when in `contracts/development-tasks.json`) is done. The seven planned
product checks ran on one frozen candidate. Six exited 0. The seventh, tui-pty, exited 101: its two failing rows are
`test_015_02_tmux` and `test_015_02_ssh_tmux`, which are TEST-015-02 rows. That test belongs to AC-015-02 and M4-T07,
not to M4-T05. They failed because an Ubuntu security update changed the `/usr/bin/tmux` binary pinned in the
platform manifest (section "The tui-pty exit"). Every TEST-012 row passed in every check that carries it. No review of
any M4-T05 slice has an open critical or high finding.

This record lists the candidate, the commands, the exit codes and the per-test evidence, and it collects the review
convergence of every slice from the tracked records.

### Frozen candidate

- `CAND-f40b5dc9437f1bc0b4eb6a3763c30739107eb09b6e03c3e1a3a51cb531aaa7eb`, frozen at main 192d85ebc "M4-T05: S5b-4
  record: TEST-012-01 promoted; the formal frozen-candidate integration passes all five phases within the Q3 limits
  (REQ-012)", with `tools/candidate.py freeze --spec contracts/requirements.json --environment .hoh-dev/environment.json
  --test-plan tests/check-plan.json`.
  - Where: the lead's warm worktree `hoh-wt/m4t05-s5b4-c5`, checked out detached at that commit.
- The environment is the one S5b-4's formal run 3 used:
  - the frozen C5 reference with the lead's Q3 phase limits, 2090/160/20/400/330 s (the 3000 s total is unchanged);
  - `hard_match.physical_memory_bytes` re-pinned to 67396128768 after the 2026-12-18 kernel update;
  - fixture fx-184c7b7b. Its identity set is unchanged since 184c7b7b, and the script checks this.
- Every check's `execution.json` names this candidate and records `source_unchanged: true`, `timed_out: false` and no
  missing artifact.

### Checks

| Check | Command | Exit | Duration | Rows |
|---|---|---|---|---|
| integration | `m4measure exclusive --out <dir> --formal --environment <env> -- python3 tools/run_check.py --check-id integration --candidate-file <cand> --out .hoh-dev/evidence/m4t05-done/integration-1` (ADR-042 §3), under the operator's CPU isolation | 0 | 2638.7 s | 689: 681 PASS, 8 SKIPPED |
| recovery | `flock -o <slot> m4measure shared -- run_check.py --check-id recovery ...`, one slot session for recovery through deployment | 0 | 211.3 s | 88 PASS |
| build | the same, `--check-id build` | 0 | 82.7 s | (release tar) |
| static | `--check-id static` | 0 | 489.3 s | 1 PASS |
| unit | `--check-id unit` | 0 | 499.3 s | 925 PASS |
| tui-pty | `--check-id tui-pty` | **101** | 435.2 s | 103: 101 PASS, 2 FAIL (TEST-015-02, see below) |
| deployment | `--check-id deployment` | 0 | 61.8 s | 4 PASS |

Times (UTC, 2026-12-21):
- Integration ran from 16:06:55 to 16:50:54.
- The other checks ran from 16:50:55 to 17:20:38.
- The candidate was frozen at 15:22:47, and the measure marker was set at 15:22:50.
- The admission window opened at 16:06:54, once the slot and the D4 lock were free twice, 5 s apart.

Measured phases of the formal integration (`m4-measurements.json`; the frozen limits in parentheses):

| Phase | Elapsed (s) | Limit (s) | Result |
|---|---|---|---|
| debug_integration | 1902.2 | 2090 | PASS |
| release_build | 136.1 | 160 | PASS |
| fixture_verify | 11.9 | 20 | PASS |
| backfill | 311.2 | 400 | PASS |
| measure | 272.9 | 330 | PASS |

- Work was 2636.3 s of the 3000 s budget, leaving a margin of 963.7 s.
- The wrapper's result is DONE, exit 0. The guardian cleaned up, with proof_ok.
- The admission verdict is OK over 2595 windows: 0 unregistered workload, 0 observation gaps, 0 unverifiable lock
  coverage, 0 changed declared identities.
- The T05 gate record is PASS: gate on, driver exit 0, barrier_ok. The replay record is valid, with 8 captures and
  replay exit 0.

### Acceptance evidence

| AC | Test | Rows on the candidate |
|---|---|---|
| AC-012-01 | TEST-012-01 | integration 20 PASS; unit 4 PASS |
| AC-012-02 | TEST-012-02 | integration 2 PASS; unit 2 PASS; tui-pty 1 PASS |
| AC-012-03 | TEST-012-03 | integration 6 PASS; tui-pty 6 PASS |
| AC-012-04 | TEST-012-04 | unit 7 PASS |

The 20 integration rows of TEST-012-01 are:
- the eight release block rows `m4_measure::test_012_01_blocks_<kind>[t05-blocks]` (message, task, tool, diff, test,
  evidence, decision, handoff). collect derives these from the bound T05 gate record, the proxy journal and the replay,
  never from the driver's own PASS (Q12);
- the debug rows of `t05::` and `m4t05_s5b::matrix::`;
- `test_012_01_tool20mib_producer_frame_is_cr041_reducible`.

Each kind had 100 first-screen samples on the real PTY. The first-screen p95 per kind:

| Kind | p95 (ms) |
|---|---|
| message | 2.045 |
| task | 2.395 |
| tool (Tool20MiB) | 1.968 |
| diff | 2.266 |
| test | 1.894 |
| evidence | 2.466 |
| decision | 2.352 |
| handoff | 1.415 |

The bound is 500 ms. The T05 record's `k4_tool_ns` was 351.6 ms.

The done_when items and where they are proven:
- **Same action for all eight kinds, keyboard and mouse:**
  - single click selects, double click expands, the wheel scrolls;
  - search with n/N over two matches, zero commands;
  - full screen, then Esc returns to K/200, then copy file.

  These are the eight release block rows. Each is judged on the journal: zero commands in the plan window (the
  cancel after `tui_exit` is the only command), and only read-only GETs on routes the contract declares.
- **Cache bounds (M4A-506), checked in the same rows:** descriptions ≤ 1000, body ≤ 4 MiB, in-flight pages ≤ 2.
- **Range assembly and search boundaries:** TEST-012-02.
- **Plain-text file copy, reference errors, anchors, no OSC/DCS:** TEST-012-03 and TEST-012-04.
- **Body cache and virtual list regressed with small fixtures:** the unit rows. The million-event capacity is M4-T10's.
- **`ui.clipboard`/file loading with the example, the exports guard and the occupancy diagnostics:** S0-S4
  (`reports/reviews/M4.md`, "M4-T05 S0-S4").
- **TEST-012-01 with its PTY measurement inside the existing integration's release phase:** the measure phase.
- **The whole five-phase integration re-measured with each phase's elapsed time and limit and the total margin:** the
  table above, and S5b-4 formal run 3 before it.

### The tui-pty exit

The check runs `scripts/product/tui-pty.sh`:
- The `tui_pty` target: 221 passed, 0 failed, 2 ignored.
- The formal four-path matrix `tui_matrix`: 28 passed, 2 failed.

Both failures name the same cause:

> terminal is {"program":"/usr/bin/tmux","sha256":"16e5a035...","version":"tmux 3.6"} on this machine, the manifest
> records {"program":"/usr/bin/tmux","sha256":"79c1ab4e...","version":"tmux 3.6"}

`/var/log/dpkg.log` shows `tmux 3.6a-2ubuntu0.3` installed on 2026-12-18 at 07:54, an Ubuntu security update applied
in the same window as the kernel update that re-pinned MemTotal. The version string is unchanged; the binary is not.

- The direct and SSH paths passed.
- So did every TEST-012 row in this check: TEST-012-02 ×1 and TEST-012-03 ×6.

These two rows are TEST-015-02, the M4-T07 matrix, so they are not M4-T05 evidence; this record claims nothing from
them. The manifest is re-recorded with the existing recorder (`HOH_S3B_WRITE_MANIFEST=1
s3b_checks::s3b_record_delivery_tables --ignored`, the same tool that recorded it in T07 S3b), on its own branch with a
non-Claude review. This is TUI-MATRIX-TMUX-01. It lands before the next done run (M4-T06), so the matrix compares
the binary that is now installed. No assertion, row or gate is changed.

## Review convergence

No critical or high finding is open in any slice. Every record's last round passed. Severe items on the way:

- **S5b-P critical R-100:** re-rated medium/docs by the lead, then resolved.
- **S5b-1/2 R-100..102:** reported critical, rated high, fixed in fix 2.
- **S2 critical 301:** ruled an incident of the review environment, not a defect of the candidate.
- **S5B3-VIEW-REG-01:** found by the developer's own tui_pty run, fixed in step 3e.

| Slice | Developer(s) | Rounds (reviewer: verdict) | Record |
|---|---|---|---|
| S0-S4 (block state, bounded list and cache, artifact reads, export and error views) | see the record; the lead fixed S3-200, S4-300 | S0: Codex FAIL, FAIL, PASS. S1: Pi PASS. S2: Codex FAIL then resolved; agy PASS ×2. S3: agy FAIL; Claude PASS. S4: Claude + Codex FAIL; Claude + agy PASS | `reports/reviews/M4.md` "M4-T05 S0-S4" |
| S5a (wiring, MEM, COPY) | Claude, Codex (fix 4), agy (fix 5) | R1 Codex FAIL; R2 Codex FAIL / Pi PASS; MEM Pi PASS; R3 Codex FAIL / agy PASS; R4 (cap) Codex PASS + agy PASS; rebases agy PASS ×2 | `M4-T05-S5a.md` |
| S5b-0 (producers, CR-060) | Codex | agy PASS + Claude PASS | `M4-T05-S5b0.md` |
| S5b-P | Pi | R1 Codex FAIL; R2 agy PASS | `M4-T05-S5bP.md` |
| S5b-1/2 (lifetime, search transport) | Claude, Grok (fix 4) | R1 Codex FAIL + agy FAIL; R2 Grok PASS + agy PASS | `M4-T05-S5b12.md` |
| TEXTKIND (CR-063) | Codex | Pi PASS + agy PASS | `M4-T05-TEXTKIND.md` |
| STALL-VERIFY-01 | Claude | Grok PASS + agy PASS | `M4-T05-STALLVERIFY.md` |
| TOOLSTREAM A, B, C1, C2a, C2b, D, E | Codex, Grok, Claude (D run 3) | A: 3 rounds, PASS; B, C1: agy PASS; C2a: Claude + Pi PASS; C2b: Claude + agy PASS; D: Pi PASS; E: Pi PASS | `M4-T05-toolstream-*.md` |
| S5b-3 (record-only eight blocks) | Codex, the lead (Q25 patch) | step 2: Claude + Pi FAIL, fresh Claude PASS; step 3: agy + Grok PASS | `M4-T05-S5b3.md` |
| S5b-4 (promotion, gate, flakes, BIN) | Codex, the lead, fresh Claude (BIN) | R1 Grok PASS / agy FAIL; R2 agy FAIL; R3 agy PASS; rebase agy PASS; flakes Grok PASS; BIN Grok PASS | `M4-T05-S5b4.md`, `-S5b4-flakes.md`, `-S5b4-bin.md` |

Mediums were fixed red-first and lead-checked after a passing round or at the round cap, as docs/19 allows, or
deferred with a named owner. Lows are in the M4 low packages or the lead backlog.

Lead-written commits without a round of their own:
- "M4-T05: stallverify: the glyph inventory names reconcile_in's case-mapping closure by its index after closable moved
  out (STALL-VERIFY-01)": a two-line `COMPUTED_CHARS` renumbering after pre-pr. Independent review: fresh agy on a
  frozen checkout of main 192d85ebc (ids F683-R-100..119), PASS. `reconcile_in::{closure#12}` is the case-mapping
  closure at `closing.rs:644` (quoted from hoh-core's dev MIR). The renumbering comes from `closable` moving out of
  `reconcile_in` in the STALL-VERIFY commit. The other 14 entries are unchanged and name the same sites. The inventory
  fails by name on the `{closure#13}` mutant (rc 101). One low, F683-R-100 (stale line numbers in three other entries'
  reasons), went to the low batch.
- Toolstream A "the gap kind is a static..." and toolstream C1 "u8 joins the glyph inventory's numeric external
  constants" were lead-checked inside their records. Independent review: fresh Grok on the same frozen checkout (ids
  LF-R-100..119), PASS with no findings. `GAP_KIND` has two uses, both by value of a `Copy` unit variant, so the
  `static` behaves the same at each. The inventory now scans the static instead of refusing a computed `const`, and a
  computed static text still has to be listed. `u8::MAX` (frame/reduce.rs:324, a key length) is the only `u8` constant
  path in product MIR. It is numeric, and its entry matches the other integer entries. Without the entry the parent
  tree's pre-pr refused exactly that path, and a listed prefix the code no longer has fails the scan.

## Open items carried by other owners

- **S5B12F1-FRONTIER:** collapsed-reference bodies search through E page by page, accepted as documented
  (`docs/m4-t05-s5b.md` 6.2). Its re-decision belongs with the 100 MiB full-chain measurement that M4-T10 S3/S4 consume.
- **TS-E-R-102 (low):** stays in the backlog. The Tool20MiB release timing it waited for is now measured: the tool
  block row passed, with p95 1.968 ms and K4 351.6 ms.
- **The prebuilt fixtures' pre-`text_kind` refs (STOP S2):** dry-run at M4-T12/M4-T04.
- **Formal acceptance of REQ-021, REQ-040 and REQ-042:** stays with M4-T04, as the STALL-VERIFY record says.
- **Watch and owner items:**
  - S5A Q8 and a real-TUI open of a binary object: M4-T04 QA watch list.
  - S5A-MEM-OUT-1 (medium): with the transcript's owner.
  - S5B4-SSE-PHASE (medium): with the TEST-064-05 owner.
  - REFMEM-01: CR candidate against ADR-042 decision 6.
  - SV-R-100's ADR-031 text: a later docs CR.
- **NOT_DELIVERED rows of other tasks in the integration:** TEST-015-03 (M4-T07); TEST-015-05, TEST-064-01, TEST-064-02
  (M4-T10).
- **The integration's four other SKIPPED rows are by design:** TEST-047-03, TEST-005-06 and TEST-029-03 run in the
  deployment check; TEST-017-02 is live only.
- **TUI-MATRIX-TMUX-01:** the manifest re-record above (M4-T07's matrix).

## Verification

- **Evidence:** `.hoh-dev/evidence/m4t05-done/{integration-1,recovery-1,build-1,static-1,unit-1,tui-pty-1,deployment-1}`.
  Beside them are the candidate `candidate.json` and `SHA256SUMS.key` (sha256 of every execution.json and
  test-results.jsonl).
- **Logs:**
  - `.hoh-dev/m4t05/done/`: freeze, prewarm, the admission window, the run log, the wrapper's record;
  - `.hoh-dev/m4t05/done-rest/`: one log per check;
  - `.hoh-dev/m4t05/done-all/`.
- **Scripts:** `.hoh-dev/lead-tools/m4t05_done_all.sh` (the chain), `m4t05_done_integration.sh` (copied from S5b-4's
  `s5b4-formal3.sh`), `m4t05_done_rest.sh`.
  - A defect in `m4t05_done_rest.sh` (fixed after this run): it wrote rc 1 to `done-rest/rc` but did not exit with it, so `done-all/run.txt`
    shows "rest rc=0". The per-check exit codes above come from each `execution.json`.
- **README:** the record commit updates the delivery status (M4-T05 accepted; baseline revision 47).
- **Pre-pr:** runs on the commit that adds this record. The result is in the PR description.
