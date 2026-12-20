# Review record: M4 pre-QA package PK1 (the measurement tool's process lifetime and signals)

## What

PK1 is a package of the M4 pre-QA program (lead rulings R1-R8 in `.hoh-dev/m4-preqa/lead-rulings.md`, on Pi's
inventory `.hoh-dev/m4-preqa/inventory.md`). It covers the lifecycle of `scripts/product/m4measure`: group teardown,
pidfd ownership, reap, the terminal records of its entry points, and their signal handlers. It started with 14
low-backlog items (13 closed in the first delivery; LOW24-R-303 stopped outside the boundary). Reviews then showed that
the item-by-item fixes missed the same classes again and again. The package therefore became a design correction,
DC-PK1-LIFE (`.hoh-dev/m4-preqa/dc-pk1-life.md`, Amendments 1-9, rules M1-M7, N1-N5, P1-P14), implemented in fixes 1-6c.

Files (relative to `main`): `scripts/product/m4measure/{lifecycle,guardian,phases,wrapper,prepare_wrap,locks,proc}.py`;
`tests/bundle/test_m4measure_pk1.py` (new); `tests/bundle/test_m4measure_pk1_matrix.py` (new: the generated fault
matrix with STATE/ANSWER dimensions); the guard rules in `tests/bundle/test_m4measure_guard.py`; and fake extensions in
`test_m4measure.py`, `test_m4measure_low24.py` and `test_m4measure_scale.py`. No existing assertion was loosened: the
ledgers of changed tests were checked in rounds 2-4.

The binding rules, in short:

- **M1/N1/P1 identity before ownership.** Only a `Verified` claim (pid, start time and cgroup read after the pidfd) is
  ever signalled.
- **M2/N2/P2 manager answers.** One answer parser and one stop proof (InvocationID, settled state, no pending restart)
  for every stop path.
- **M3/N3/P3-P8 fault order.** One recording primitive keeps every error in order; close and signal happen only in
  their primitives (AST guard rules with planted negatives); every entry point has one Exit object.
- **M6/N4 terminal record.** A terminal record is written on every exit.
- **P9 handler holds.** A handler hold is restored only after the terminal record.
- **P10 stage independence.** Stage independence is tested as equality tables, with mutants per row.
- **P11-P14 signals against the record.**
  - No delivered signal is lost: a held signal is either in a LANDED terminal record (cancelled_by, FAIL, rc >= 1) or
    ends the process by SIG_DFL.
  - A write that did not land names the signals it had to carry (`NotWritten.signals`, the handlers' `taken` readers).
  - A restored SIG_IGN never discards a signal delivered during the hold. The hold ends with SIG_DFL under the mask, and
    the caller's disposition comes back after the lift.

## Rounds and verdicts

| Round | Candidate | Reviewers (ids) | Verdict | Outcome |
|---|---|---|---|---|
| 1 | cca6f90f5 | Codex A (PK1-R-100..149), agy B (150..199) | FAIL: criticals R-100, R-107; highs | DC-PK1-LIFE M1-M7, fix 1 |
| 2 | fix 1 | Codex A (200..249), agy B (250..299) | FAIL: criticals R-200..R-205; highs | Amendments 1-2 (N1-N5), fixes 2/2b/2c |
| 3 | e98ca6e1a | Codex A (300..349), agy B (350..399) | A FAIL: criticals R-300..R-302; B PASS + medium R-350 | Amendment 3 (P1-P8), fix 3 |
| 4 = cap | f7054ebe6 | Grok A (400..449), agy B (450..499) | FAIL: high R-400 (handler restored before the record), high R-450 | Amendment 4 (P9, P10), fix 4 |
| final (fresh) | 0dfa17639 | Grok A (500..549), agy B (550..599) | A FAIL: high R-500; B PASS (lows R-550, R-551) | owner blocker; recommendation executed: Amendment 5 (P11), fix 5 |
| narrow 5 | 993e4d2e4 | Grok (600..649) | FAIL: R-500, R-550 closed; new high R-600 | Amendment 6 (P12), fix 6; self-reported F6-BODY, F6-IGN -> Amendment 7 (P13), fix 6b; Amendment 8 (P14), fix 6c; Amendment 9 |
| narrow 6 | 80cfc7d0a | Grok (650..699) | **PASS**, no findings | R-600, F6-BODY, F6-IGN, F6B-Q1 closed; Amendment 9 Q-A/Q-B/Q-C confirmed |

Lead checks ran after each fix: the reds on their red commits or on the earlier products, the greens, lead mutants and
the whole modules. They are recorded in `.hoh-dev/m4-preqa/pk1-fix*-lead/steps.log`.

The last lead check found two lead mutants that the whole module did not catch:

- **L7** (a landed rewrite forgets signals let in while a handler raised) was killed.
- **L9** (no `held -= mask`) survived. The lead therefore added the cells `Pk1LeadCallerBlocked`, which kill L9 by the
  writes.

Report files are under `.hoh-dev/m4-preqa/`: `pk1-review*-final.txt`, `pk1-reviewF-*-final.txt`,
`pk1-verify5-grok-final.txt` and `pk1-verify6-grok-final.txt`, each with its evidence directory.

## Owner blocker (round cap)

The final round after the cap had one high, PK1-R-500: a signal at `_publish_phase`'s entry gave PASS, cancelled_by
null, rc 0. Under the round cap this is an owner blocker. Under the owner's standing directive (2026-11-23, review
escalations: the lead executes its recommendation and reports after), the lead executed a root-cause rule (P11), a
lead-checked fix, and ONE narrow fresh verification with a stated bound. The bound: a critical/high there parks PK1
unmerged with options for the owner.

The first narrow verification found the next layer of the same class (R-600: a consumed signal whose rewrite failed).
The rule was completed at the record (P12-P14) rather than patched per cell. The second narrow verification passed.
The owner was told at each step.

## Deferred (low backlog, `.hoh-dev/m4-low-backlog-lead.md`, pre-QA batch)

- **Items from rounds 1-3:**
  - LOW24-R-303 (setup.py wording, outside the boundary)
  - PK1-N1, PK1-N2
  - PK1-F1-Q2, PK1-F1-Q5
  - PK1-R-215, PK1-R-216
  - PK1-PRE-OPEN-DIR
  - PK1-R-318, PK1-R-351
  - PK1-F3-Q1
- **Items from fix 4 onward:**
  - PK1-P10-REST (with R-551)
  - PK1-F4-OBS-1
  - PK1-F5-BACKFILL, PK1-F5-THREADS
  - PK1-F6B-Q2 (first/last cancelled_by across writers)
  - PK1-F6C-BLOCKED-IGN (a signal the caller blocks and ignores is the caller's)
- **Flakes:** FLAKE-97 (test environment, found in round 2) is in the flake batch.

## Authors and independence

- **Package and fixes 1-6c:** fresh Claude sessions, a new one each time. Fix 2c was the developer's tested patch,
  applied by the lead.
- **Lead (Claude):** rulings, design amendments, lead checks, and the `Pk1LeadCallerBlocked` cells (commit 'M4:
  preqa-pk1 lead: P11's caller-blocked clause as named cells ...').
- **Reviewers:** non-Claude in every round: Codex, agy and Grok. Codex was excluded from the final round on PK1 because
  of its content filter.

The branch was rebased by the lead onto main several times (each time with patch-ids equal), last onto main 3a9babef1.
Before that last rebase the head was 80cfc7d0a; after it, 96 commits were patch-equal.

Self-test, not acceptance: the bundle and pre-pr results are in the PR. The package changes no AC, gate, threshold or
locked contract.

## CI fix after this record (PK1-CI-01)

PR #310's first CI run failed in the bundle on Python 3.11 and 3.12 (`test_pk1_r313` statdir; 3.13 and 3.14 were
cancelled by fail-fast). The local bundle runs only 3.14.

- **Root cause:** the test's one-shot EIO fake for the out directory's `stat` was consumed by 3.11/3.12's
  non-strict `Path.resolve`, which calls `stat` on its result and drops every `OSError` but `ELOOP`; the check under
  test (`prepare_wrap.out_empty`) then saw a successful `stat`. 3.13 and 3.14's `resolve` is `os.path.realpath` only.
  Reproduced locally on 3.11.18 and 3.12.16.
- **Fix** (lead, commit 'M4: preqa-pk1 CI: the out directory's stat fails every time, so Python 3.11/3.12's
  Path.resolve cannot consume the fault before the check (PK1-CI-01, PK1-R-313; REQ-064)'): the fault fails every
  follow-symlink `stat` of that path. Green on 3.11, 3.12, 3.13 and 3.14; the lead's mutants M1/M2 killed on 3.11 and
  3.14 (`.hoh-dev/m4-preqa/pk1-ci-fix/`). No other one-shot fake of this class in the module.
- **Review:** narrow non-Claude review by Grok (ids PK1-R-700..729). The first session hit a server timeout after its
  cells and before its report; a continuation session adopted its export and evidence and reported PASS with no
  findings (`.hoh-dev/m4-preqa/pk1-ci-review-grok2-final.txt`), with each interpreter's `resolve` source cited and a
  probe of the follow-stat count per interpreter.
- **CI:** the push run passed; the PR run's product-app job failed on FLAKE-102 (an unrelated `m4measure_tui` flake,
  registered in the low backlog) and passed on the rerun of the failed jobs. PR #310 was then merged.
