# Review record: M4 pre-QA package PK9 (check process-group termination, CR-069, and five lows)

## What

PK9 is a package of the M4 pre-QA program. Sources:
- the inventory rows marked PK9 in `.hoh-dev/m4-preqa/inventory.md` (COMMON-TERMGROUP, FL79-R-102, LEAD-LOW-2,
  S2D-RCA-010, LOW16-S1B-3, S5B0-OBS, FL69-R-205);
- the lead's rulings in `.hoh-dev/m4-preqa/lead-rulings.md`, sections 'PK9 started' through 'PK9 round 3 (fix 2
  re-review) PASS -> DC-PK9-TERMGROUP Amendment 2 -> fix 3', and 'PK9 fix 3 delivered -> lead check' below.

The package changes the baseline-locked `tools/common.py` under **CR-069** (approved and relocked in the commit that
carries this record: baseline revision 48). It changes no gate, threshold, check plan, migration or recorded fixture.
Files:
- `tools/common.py` (locked; CR-069)
- `docs/cr/CR-069-check-group-termination-proof.md`
- `tests/bundle/test_tools_pk9.py` (new)
- `tools/agent_task.py`
- `crates/hoh-client/src/client.rs`
- `crates/hoh-app/src/host/mod.rs`
- `crates/hoh-app/src/host/tests.rs`

| Item | Class | Change |
|---|---|---|
| COMMON-TERMGROUP (medium) | (a), CR-069 | `terminate_group` signals the original group only while it is pinned. P1: a group pidfd opened while the leader is provably this Popen's unreaped child; every signal goes through `PIDFD_SIGNAL_PROCESS_GROUP`, and ESRCH through it proves the original group empty. P2 (kernel without the flag): the leader stays unreaped under Popen's reap lock, killpg by number only while pinned, the state re-read before each signal, the leader reaped last; it reports "killed, no member seen", not a proof. NO PIN: nothing is sent; a complete scan or `GroupNotProved`. `execute()` pins at spawn and keeps the outcome order: the in-flight exception, else a recorded signal, else `GroupNotProved`, each lower one as a note. |
| LOW16-S1B-3 | (a) | `agent_task.child_env` drops `CLAUDE_CODE_CHILD_NOTES_DIR` and `CLAUDE_CODE_HIDE_CWD`. |
| FL79-R-102 | (a) | A host start under the start lock gets its own 10 s, not what the lock wait and the probe left. |
| S2D-RCA-010 | (a) message; STOP P9-Q1 = A | A start refused for a socket path over 107 bytes names the path's length. The project socket and the limit stay. |
| PK9-R-151, R-152, R-153 (round 1 half B lows, folded into fix 1) | (a)/(b) | `under_start_lock` unlocks before its early return; agent_task's INTERRUPTED record keeps the exception's notes; `wal_probe_helper`'s `#[ignore]` names its reason. |
| LEAD-LOW-2, S5B0-OBS, FL69-R-205 | (d) | Closed with evidence (developer report section 2). |

Commits (by subject; the developer of the package, fix 1 and fix 2 was a fresh Claude session each, fix 3 was agy):
- 'M4: preqa-pk9 red: terminate_group reaps the leader before the group's SIGKILL, ...' (COMMON-TERMGROUP)
- 'M4: preqa-pk9 red: agent_task.child_env keeps CLAUDE_CODE_CHILD_NOTES_DIR and CLAUDE_CODE_HIDE_CWD ...' (LOW16-S1B-3)
- 'M4: preqa-pk9: CR-069 DRAFT: a check's process group is killed before its leader is reaped and proved empty, ...'
- 'M4: preqa-pk9: terminate_group kills the group before it reaps the leader, proves the group empty ...'
- 'M4: preqa-pk9: agent_task drops CLAUDE_CODE_CHILD_NOTES_DIR and CLAUDE_CODE_HIDE_CWD ...'
- 'M4: preqa-pk9 red: a start after a probe under the start lock that hung for its whole WAIT ...' (FL79-R-102)
- 'M4: preqa-pk9 red: a host start refused for a socket path over 107 bytes does not say how long the path is ...'
- 'M4: preqa-pk9: the start under the start lock waits its own 10 s for the host it starts, ...'
- 'M4: preqa-pk9: a host start refused for its socket path names the path's length beside the 107-byte limit ...'
- 'M4: preqa-pk9: the termgroup tests end a member they found alive tolerating it gone in between, ...'
- 'M4: preqa-pk9 red: the S2D-RCA-010 test starts its host with a WAL probe its own binary answers, ...'
- fix 1: three red commits ('M4: preqa-pk9 fix 1 red: ...'), four fixes ('M4: preqa-pk9 fix 1: terminate_group signals
  the original group only while it is pinned ...', '... agent_task's INTERRUPTED record keeps the exception's notes
  ...', '... under_start_lock unlocks the project directory ...', '... wal_probe_helper says why it is ignored ...')
  and the CR text ('M4: preqa-pk9 fix 1: CR-069 (still DRAFT) states DC-PK9-TERMGROUP ...');
- fix 2: 'M4: preqa-pk9 fix 2: red tests for DC-PK9-TERMGROUP Amendment 1 ...', 'M4: preqa-pk9 fix 2: DC-PK9-TERMGROUP
  Amendment 1: only P1 proves; ...', 'M4: preqa-pk9 fix 2: CR-069 (still DRAFT) states precisely how the pin lock is
  taken ...';
- fix 3: 'M4: preqa-pk9 fix3 red: contract tests for A1-3 and A1-4 and the recorder mode under a contended pin ...',
  'M4: preqa-pk9 fix3: CR-069 names the raising-handler pin window and every no-pin case ...'.

## Independent review

COMMON-TERMGROUP changes process lifetime: every round had two complementary non-Claude reviewers with disjoint
finding ids, on a frozen read-only checkout.

| Round | Diff | Half A | Half B | Outcome |
|---|---|---|---|---|
| 1 | 351cd2ee2..3a79b0e9d | Codex (attempt 2): FAIL. PK9-R-100 high (state check and killpg are two steps; another thread's `Popen.poll()` reaps in between, so signals go by number after the reap), R-101 high (after the leader's reap the scan and the pidfd re-check compare the pgid number only), R-102, R-103 medium | agy: PASS; lows R-150..R-153 | R-100/R-101 are the FLAKE-68 R-150 class (pgid reuse) again: design correction **DC-PK9-TERMGROUP** (pin-only signalling, P1/P2/NO PIN, I1-I5); fix 1 |
| 2 | 3a79b0e9d..49e55f3fa | Codex: FAIL. R-200 high (a reap between the returncode check and pidfd_open), R-201 high (reapers outside Popen), R-202 high (the NO PIN scan is not atomic), R-203 high (a same-session process rejoins before P2's reap), R-204, R-205, R-206 medium | Grok: PASS; low R-250 | P2 and NO PIN cannot prove emptiness against membership changes by the command's own processes: **Amendment 1** (only P1 proves; P2/NO PIN kill and scan and say so; R-202/R-203 documented limits; group_pin under the reap lock; precondition P0); fix 2 |
| 3 | 49e55f3fa..3db128c99 | Grok (Codex attempt stopped by the provider's content filter, no report): PASS. R-300 medium, R-301, R-302 low | agy: PASS. R-350, R-351, R-352 medium | Round passes (no critical/high). R-300 is the R-205 class (an asynchronous interrupt in the pin window): **Amendment 2** (documented limit under a raising handler, the recorder is the supported mode, no signal masks; contract tests for A1-3/A1-4); fix 3 by agy, lead-checked without another round |

Reports and evidence (all under `.hoh-dev/m4-preqa/`): `pk9-review-codex2-final.txt`, `pk9-review-agy-final.txt`,
`pk9-review2-codex-final.txt`, `pk9-review2-grok-final.txt`, `pk9-review3-grok-final.txt`, `pk9-review3-agy.out`,
`pk9-review3-codex-partial/`, and the `*-evidence/` directories beside them.

### Round 3 findings

| Finding | Severity | Disposition |
|---|---|---|
| PK9-R-300: `group_pin`'s `lock.acquire` sits outside the try; a KeyboardInterrupt raised by the default SIGINT handler right after a contended acquire returns leaves `Popen._waitpid_lock` held (`interrupt_main` 39/40). Under execute's recorder 8/8 no leak; a real SIGINT during the wait 20/20 interrupts the acquire itself; CPython's own `Popen.wait` leaks the same way 15/15. | medium | Amendment 2 A2-1: documented limit in CR-069 (raising handler only; the recorder that run_check and agent_task install is the supported mode); test `test_pk9_f3_r300_recorder_mode_under_contended_pin_and_interrupt_main` pins the supported mode |
| PK9-R-350: A1-4's note on an in-flight GroupNotProved, TimeoutExpired or KeyboardInterrupt was untested (mutant M1 survived) | medium | Fix 3: `test_pk9_f3_r350_...`, red against M1 |
| PK9-R-351: carried > 1 untested (M2b) | medium | Fix 3: `test_pk9_f3_r351_...`, red against M2b |
| PK9-R-352: a signal recorded after cleaned=True untested (M5) | medium | Fix 3: `test_pk9_f3_r352_...`, red against M5 |
| PK9-R-301: P2's first SIGTERM by raw `os.killpg` survived the module (Grok's M4) | low | Fix 3: `test_pk9_f3_r301_...`, red against M4 |
| PK9-R-302: CR-069 said P2/NO PIN occur "only" in three cases; a lock timeout or an OSError in `group_pin` also gives no pin | low | Fix 3: CR-069 wording |

### Fix 3 lead check: PASS

Fix 3's author is agy, so the lead's check is not self-review (`.hoh-dev/m4-preqa/pk9-fix3-lead/run.txt`, lane 1,
scratch export of 935caa737, removed after the run):
- `test_tools_pk9` 46 tests OK three times and with P2 forced (`common.GROUP_PIDFD=False`);
- each round-3 surviving mutant fails exactly its contract test: M1 -> r350 (`[GroupNotProved]`), M2b -> r351,
  M5 -> r352 (both subtests), M4 -> r301 (also with P2 forced);
- `test_tools` 230 OK (1 skipped), `test_live_adapter` 125 OK, `test_snapshot` 230 OK.

The developer's own runs (`.hoh-dev/m4-preqa/pk9-fix3-agy-final.txt`; evidence in the worktree's
`.hoh-dev/self-tests/m4-preqa/pk9/fix3/`, archived at merge): the module 20/20, forced P2, the three modules, and a
scratch relock (revision 48, 33 files) with the full bundle (2976 OK, 3 skipped). `tools/common.py` is unchanged by
fix 3.

## Open items

- **CR batch:** COMMON-TERMGROUP-CGROUP (a cgroup per check command, which closes R-202/R-203 for P2 and NO PIN),
  COMMON-TERMGROUP-NORMAL (members left after a normal `execute()` exit, P9-Q3), COMMON-TERMGROUP-RECORD
  (`run_check` writes a non-PASS record with the GroupNotProved note; includes PK9-R-250 and P9F2-Q3; `run_check.py`
  is locked).
- **Lows to the M4 low batch** (`.hoh-dev/m4-low-backlog-lead.md`): PK9-R-150, P9-Q1's doctor hint, P9-Q5, P9-Q6,
  P9-Q8, P9F1-OOS-1.

## Verification

- CR-069 approved under CR-003 D1 in the commit that carries this record; `tools/gen_spec_views.py`, `tools/baseline.py
  relock --cr docs/cr/CR-069-check-group-termination-proof.md` (revision 48) and the bundle run before that commit.
- Pre-pr runs on the rebased head that carries this record. The result is in the PR description.
