# Review record: NOISE-GONE-01 (the admission sampler's reads of a process it has bound)

## What

The lead's S5b-4 five-phase feasibility record found the defect: one sample in 2036 windows made a whole formal run
NOISE, so every integration row was SKIPPED. The admission sampler of the M4 measurement tool
(`scripts/product/m4measure/admission.py`) opened and bound a pidfd of a process only after reading its task states.
A short-lived task of the measured phase's own registered scope, reaped in between, then had no exit record. It was
counted as unregistered load (`lost` `gone`, comm `?`).

The first fix opened and bound the pidfd before the state reads. Round 1 showed that this was not enough: the pidfd
was bound to the process instance, but every read after it still went by the pid number. After a reap and a reuse of
the pid, those reads answered the successor. The design correction DC-NG-ANCHOR (`.hoh-dev/m4-noisegone/dc-ng.md`)
therefore requires:

- A1: open `/proc/<pid>` first; every later read of the process goes through `openat` on that directory. After the
  reap, each read fails ESRCH and never reaches a successor.
- A2: the binding read (the start time again, right after `pidfd_open`) goes through the directory.
- A3: one classifier. ENOENT and ESRCH mean gone. Any other OSError, or a stat that does not parse, is unreadable.
- A4: an unreadable read is one observation lost `unreadable` (fail closed). An unreadable binding read closes the
  pidfd before any further read. A closing read that is gone closes on the exit record. A closing read that is
  unreadable is lost `unreadable` and asks no exit record.
- A5: the directory, the pidfd and the task directory of one process are closed before the next process's directory
  is opened.
- A6: `unreadable` is a new lost reason, classified as unregistered load. There is no new verdict class.

Files (relative to `main`): `scripts/product/m4measure/admission.py`, `scripts/product/m4measure/proc.py` (new
anchored readers only) and `tests/bundle/test_m4measure.py` (classes `NoiseGone01`, `NoiseGone01Lead`,
`NoiseGone01Anchor` R1-R9, `NoiseGone01Lead2`). Existing tests had their hooks moved from the by-name readers to the
anchored ones at the same read points. No outcome assertion was loosened. Two were tightened: Q1, and `every_pidfd`'s
`mine == []`. A window's `sample()` got cheaper: median 6.3 -> 5.0 ms at about 273 processes (agy: 7.5 -> 5.9 ms at
282).

Commits (in order):
- 'M4: noisegone red: reap a task between its state read and the pidfd open or its binding (NOISE-GONE-01; REQ-064)'
- 'M4: noisegone: open and bind the pidfd before the task states are read (NOISE-GONE-01; REQ-064)'
- 'M4: noisegone lead: a process whose pidfd cannot be opened is still an observation (NoiseGone01Lead): lead mutant L1 (a failed pidfd_open skips the process: its runnable load uncounted, fail open) passed the whole module; this cell fails on it (NOISE-GONE-01; REQ-064)'
- 'M4: noisegone red: reads of a sampled process after its binding follow the pid to a successor, and an unreadable read is taken as gone (DC-NG-ANCHOR, NG-R-100, NG-R-101, NG-R-102, NG-R-103, NG-R-104, NG-R-150, NG-R-151; REQ-064)'
- 'M4: noisegone: read a sampled process only through its /proc directory and tell an unreadable read from a gone one (DC-NG-ANCHOR, NG-R-100, NG-R-101, NG-R-102, NG-R-103, NG-R-104, NG-R-150, NG-R-151; REQ-064)'
- 'M4: noisegone: hold the process directory in a context and close the pidfd in the finally right after its open (DC-NG-ANCHOR A5, NG-R-101; REQ-064)'
- 'M4: noisegone lead: an unreadable closing read, task state or process directory is one unreadable observation and a closing one asks no exit record (NoiseGone01Lead2): lead mutants L2-L4 passed the whole module (DC-NG-ANCHOR A4; REQ-064)'
- 'M4: noisegone lead: PK1's P4 registry names the anchored readers' descriptor opens (anchored, proc_dir, read_at, tasks_at: each closed in its own finally) and drops the stale bracket entry, after the rebase onto PK1 (NOISE-GONE-01, PK1 P4; REQ-064)'
- this review record

Authors:
- Fix 1 and fix 2: two fresh Claude sessions.
- The lead cells (NoiseGone01Lead, NoiseGone01Lead2), the P4 registry fix, the design correction and the rulings:
  the lead (Claude).
- Reviewers: all non-Claude. Round 1: Codex and agy. Round 2: agy, and Grok in place of a Codex session that ended on
  Codex's content filter. The P4 registry fix: Grok.

## Lead checks

- Fix 1 (`.hoh-dev/m4-noisegone/lead/`):
  - the red cells fail on the red commit and pass on the fix;
  - the base test file against the fix fails exactly the four adapted tests (STOP-1);
  - lead mutant L1 (a failed `pidfd_open` skips the process) survived the whole module, so the lead added the cell
    NoiseGone01Lead;
  - bundle 2682 OK.
- Fix 2 (`.hoh-dev/m4-noisegone/lead2/`, `lead-l234/`):
  - R1-R9 fail on the red commit, and on the base code with the head's tests, for the reasons stated (R4/R5/R6 are
    regression guards, red on Codex's MD/MC mutants);
  - lead mutants L2 (an unreadable closing read asks the exit record), L3 (an unreadable task state is skipped) and
    L4 (an unreadable process directory is skipped) each survived the whole module, so the lead added the cells
    NoiseGone01Lead2, red on each mutant;
  - bundle 2697 OK.

## Round 1 (at bcfcd1eb3): FAIL in both halves

| Reviewer, ids | Findings |
|---|---|
| Codex, NG-R-100..149 | NG-R-100 critical: after a reap and pid reuse, the bound process's exit record closes the successor's observation (OK, load 0). NG-R-101 high: with one free descriptor, the early pidfd takes it and EMFILE is read as gone. NG-R-102 high: a registered task reaped with its pid reused reads its successor's start (false NOISE). NG-R-103 high: an adapted test lost the open-failure check. NG-R-104 high: the close-timing test misses a deferred close. NG-R-105 medium: cost at 110k entries. NG-R-106, NG-R-107 low. |
| agy, NG-R-150..199 | NG-R-150 high = NG-R-100 (proposed the directory fd); NG-R-151 low. |

Root cause: the pidfd names one process, but the reads after it went by number. The lead's kernel probe
(`lead-probe-anchor/`, kernel 7.0.0-48) showed that every `openat` on a reaped process's directory fd fails ESRCH, and
that anchored reads are cheaper than reads by path. The fix is DC-NG-ANCHOR (above).

## Round 2 (fix diff bcfcd1eb3..95012da41): PASS in both halves

| Reviewer, ids | Verdict |
|---|---|
| agy, NG-R-250..299 | PASS. Every round-1 item closed with a cell. Own mutants AGY1-AGY4 and M2. Probes: fd exhaustion with k = 0..4 free descriptors always counted; zero leaks with 12 RuntimeError injections; the reap between the closing reads; cost. Lows NG-R-250, NG-R-251, NG-R-252. |
| Grok (replacing Codex), NG-R-300..349 | PASS. A1-A6 checked against the code. Own mutants MA (classify lets `unreadable` pass) and MB (`bound` returns True) killed. Q1-Q5 accepted. Low NG-R-300. |

The Codex half of round 2 ended on Codex's content filter. Its lane cells, started under `m4measure shared`, kept
running without the lane lock after the session died. The lead stopped them by pid and start time; the evidence is in
`.hoh-dev/m4-noisegone/review2-codex-failed1-evidence/`. The orphan class is backlog item ORPHAN-LANE-CELLS.

## Rebase onto PK1 and PK1's P4 registry (lead fix, narrow review PASS)

Main took PK1 (PR #310) after round 2. The branch was rebased onto it, and all 7 commits stayed patch-equal. The
bundle on the rebased head then failed 3 cells of PK1's P4 guard:
`GuardPk1F3Exit.test_pk1_p4_acquisitions_are_hold_handler_or_transfer_operands_or_inside_their_primitives`.

That guard requires every descriptor acquisition in `scripts/product/m4measure` to sit inside a registered primitive
with its reason. NOISE-GONE's acquisitions were not registered:
- the anchored readers' `os.open` in `proc_dir`, `read_at` and `tasks_at`;
- `os.pidfd_open`, which moved into `anchored`.

The entry for `bracket` was stale. This was a semantic merge conflict, not a defect of either change.

The lead's fix, commit 'M4: noisegone lead: PK1's P4 registry names the anchored readers' descriptor opens (anchored,
proc_dir, read_at, tasks_at: each closed in its own finally) and drops the stale bracket entry, after the rebase onto
PK1 (NOISE-GONE-01, PK1 P4; REQ-064)', does two things:
- it registers the four call sites, each closed in its own finally, as the registered `cgroup_state` and
  `register_inode` are;
- it drops the stale `bracket` entry.

Guard module: 63 OK. Bundle: 2893 OK.

Narrow review by Grok (non-Claude; ids NG-R-400..429): PASS, no findings.
- Descriptor probes on 3.14 and 3.11 covered every exit of the four call sites. All of them showed `leaked=[]`.
- P4 asks these primitives for no signal mask or hold.
- The guard was not loosened. Each of two mutants was caught: an unregistered `os.open` in `comm_at`, and a registered
  call site that does not exist.
- The red fails exactly the three cells on both interpreters.

The report is `.hoh-dev/m4-noisegone/p4-review-grok-final.txt`.

## Deferred (M4 low backlog, `.hoh-dev/m4-low-backlog-lead.md`)

- NG-R-105 (medium, deferred with evidence): the cost of one window at very large process counts. A real gap fails
  closed as `observation_gap` NOISE; about 250-280 processes here.
- NG-R-106, NG-R-107 (low): NG-R-107 is ADR-042's text, which still describes the old read order.
- NG-R-250 = NG-R-300 (low): the ancestry chain above the anchored process still reads by pid (C5FIX3-R-100 by design).
  A reused parent pid can only mislabel a true descendant as not one, which fails closed.
- NG-R-251 (low): R2 does not reap between the closing cgroup and start reads; agy's probe P1 covers that path.
- NG-R-252 (low): `observe()` parses the kthread flag outside the READ guard. A field that does not parse would raise
  (fail-crash, never fail-open).
