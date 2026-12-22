# Review record: M4 pre-QA package PK4e (public end gaps: the repaired all-zero gap and the executor-loss gap)

## What

PK4e is a package of the M4 pre-QA program. It carries PK4c's two STOPs, both decided as option 1:
- **P4C-Q1** (LOW17-R-155 = FLAKE25-R-101): an all-zero `public_output_lost` end gap was left after the end
  transaction had repaired the only unrecorded fact.
- **P4C-Q2** (LOW17-R-102): an `executor_lost` outcome dropped `finish()`'s `PublicEndGap`, so the reconcile wrote no
  end gap.

Sources:
- `.hoh-dev/m4-low-backlog-lead.md`, for each id above;
- the lead's rulings in `.hoh-dev/m4-preqa/lead-rulings.md`: 'PK4c delivered -> rulings -> review', 'PK4c MERGED ->
  PK4e started', 'PK4e delivered (Q2 fixed, Q1 STOP) -> P4E-Q1 option 1 -> continuation', 'PK4e review half A (fresh
  Claude) FAIL -> rulings P4E-R1 -> fix 1', and 'PK4e fix 1 delivered -> lead check + fresh Claude re-review'.

The package changes no gate, threshold, locked contract, migration or recorded fixture. It changes eight files:
- `crates/hoh-core/src/persistence/public.rs` (`ended()`; the debug fixtures)
- `crates/hoh-core/src/persistence/public/tests.rs`
- `crates/hoh-core/src/persistence/reconcile.rs`
- `crates/hoh-core/src/persistence/mod.rs`
- `crates/hoh-core/src/persistence/runner.rs`
- `crates/hoh-app/src/host/runner.rs`
- `crates/hoh-app/src/host/reconcile.rs`
- `docs/m4-native-public-streams.md`

| Item | Class | Change |
|---|---|---|
| P4C-Q2 / LOW17-R-102 | (a) | On `executor_lost`, the host keeps `finish()`'s gap: `settle` -> `reconcile::apply` -> `reconcile_apply_with_gap` -> persistence reconcile `Apply`. `public::ended` runs in the real end transaction, and only for a terminal or `UnknownEffect` transition. An `Unreaped` attempt stays pending without a gap. |
| P4C-Q1 / LOW17-R-155 / FLAKE25-R-101 | (a) | `ended()` returns `Option`. It returns `None` only for `public_output_lost` when unrecorded, dropped_bytes (after the end transaction's own repair subtraction), dropped_parts, frames_after_close and facts_evicted are all zero. Both call sites push only `Some`, and the existing count-guard tests require `Some`. |
| PK4E-R-100 (round 1, high) | (a), fix 1 | The debug public-attempt fixtures open the database at the one site G6 lists again (`debug_seed_public_attempt`). `DebugPublicAttempt {Running, PendingDispatch}` selects the start state. G6 and its list are unchanged. |
| PK4E-R-104 (round 1, low) | docs, fix 1 | `docs/m4-native-public-streams.md:105` states P4E-Q1's omission. |
| PK4E-R-130 (round 1, medium) | DEFERRED, fix 1 | `docs/m4-native-public-streams.md:106` states the limit. Ruling P4E-R1 R1-2 deferred it to the M4 low batch. |

Commits (by subject):
- 'M4: preqa-pk4e red: compare lost executor and normal public end gaps (P4C-Q2, LOW17-R-102) (REQ-011, REQ-041,
  REQ-064)'
- 'M4: preqa-pk4e: persist executor loss gaps in the reconcile end transaction (P4C-Q2, LOW17-R-102) (REQ-011,
  REQ-041, REQ-064)'
- 'M4: preqa-pk4e red: pin repair accounting and residual public gaps (P4C-Q1, LOW17-R-155, FLAKE25-R-101) (REQ-011,
  REQ-064)'
- 'M4: preqa-pk4e: omit the all-zero public_output_lost end gap after the end transaction's repair accounting (P4C-Q1,
  LOW17-R-155, FLAKE25-R-101) (REQ-011, REQ-064)'
- 'M4: preqa-pk4e fix1: the debug public-attempt fixtures open the database at the one listed G6 site again; the
  public streams doc names the P4E-Q1 omission and the PK4E-R-130 limit (PK4E-R-100, PK4E-R-104, PK4E-R-130) (REQ-011,
  REQ-064)'

The author of every commit is Codex (gpt-6.3-astra). Q1 was a continuation in a new session after Codex's first
delivery stopped at the brief's file boundary; that STOP was correct: the lead's brief had omitted `runner.rs`'s
`ended()` call site. Fix 1 was written in another new session.

The developer's self-tests, which are not acceptance:
- Q2: the three tests 20/20 each; modules, fmt, clippy, static and bundle (2951 OK) green.
- Q1: Q1's two tests and Q2's three tests 20/20 each; six module groups, 158 passed, 0 failed.
- Fix 1:
  - G6 15/17 on the round-1 head, 32/0 after the fix;
  - hoh-core lib 1771/0/19 and hoh-app lib 419/0/10;
  - the five PK4e tests 10/10 each;
  - static, clippy, fmt and bundle (2951 OK) green.

## Independent review, round 1 (two complementary non-Codex reviewers, disjoint halves): FAIL (one high)

Both halves reviewed the frozen read-only checkout of the whole package (base 28857d300, head at the Q1 fix).

**Half A, fresh Claude** (`.hoh-dev/m4-preqa/pk4e-review-claude-final.txt`, evidence `pk4e-review-claude-evidence/`).
- Scope: persistence (`public.rs`, `public/tests.rs`, `reconcile.rs`, `mod.rs`, `runner.rs`). Ids PK4E-R-100..129.
- Accepted:
  - Q1: the omission after the repair subtraction, read on the committing transaction;
  - every reader of a missing end gap;
  - Q2 in persistence: `ended()` only for a terminal or `UnknownEffect` transition, and no double end gap;
  - the runner call site;
  - the tests: the red fails for the stated reason, 20/20 ×3, and the count guards are stricter.
- 12 mutants, 10 killed. The two survivors are lows R-101 and R-102.
- **PK4E-R-100 (high):** the Q2 red's fixture refactor moved `debug_seed_public_attempt`'s `Connection::open` into a new
  helper and added a second one in `debug_dispatch_public_attempt`.
  - The G6 source guard (`query_sql/tests/call_chain.rs`, ADR-044 DC-TS3-G6DEBUG) failed 17 tests.
  - The whole hoh-core lib was 1754/17 on the head and 1769/0 on the base. The lead verified both.
  - The developer and the lead's check had run modules only. Since then, the lead's checks of hoh-core and hoh-app
    changes run the whole crate lib.

**Half B, agy** (`.hoh-dev/m4-preqa/pk4e-review-agy-final.txt`, evidence `pk4e-review-agy-evidence/`, 141 files).
- Scope: the host executor-loss and reconcile path, `host/runner.rs` and `host/reconcile.rs`; process lifetime. Ids
  PK4E-R-130..159.
- PASS. The red fails on the red base for the stated reason, and the two negatives pass there.
- On the head:
  - the three new tests passed 30/30 each;
  - module runs: `host::runner` 7, `host::reconcile` 6;
  - five mutants, all killed (the gap dropped on `executor_lost`, settle passing `None`, `reconcile::apply` dropping
    the gap, a gap for `Unreaped`, and a synthetic empty gap when there is no stream).

| Finding | Severity | Disposition |
|---|---|---|
| PK4E-R-100: the debug fixtures' second `Connection::open` breaks G6 | high | Fixed in fix 1 |
| PK4E-R-130: when the first settle of an `executor_lost` returns `Unreaped` (no end proof), no `a/public/end` is written. A later end of that attempt does not record the drain's loss counts. | medium | DEFERRED to the M4 low batch, with a documented limit (P4E-R1 R1-2; reason below) |
| PK4E-R-101: the omission path's dropped_bytes subtraction is not pinned (mutant M4b) | low | M4 low batch |
| PK4E-R-102: no hoh-core test pins the disposition filter (mutant M10) | low | M4 low batch |
| PK4E-R-103: a kept residual gap's `first_dropped_offset` can name the repaired offset | low | M4 low batch |
| PK4E-R-104: the docs lack the P4E-Q1 omission sentence | low | Fixed in fix 1 |
| PK4E-R-131: an `executor_lost` confirmed `Complete` through a custom Observer | low | M4 low batch |
| PK4E-R-132: frames read after `finish()` and before settle kills the process | low | M4 low batch |

Why R-130 is deferred (by AC-011-05 and observable behaviour):
- No block is ever claimed complete. With committed parts, the `interrupted` gap is written; with none, there is no
  block.
- What is lost is the end gap's loss counts, in a rare order: `executor_lost`, then `Unreaped`, then a later end.
- The base lost them on every `executor_lost`.

## Fix 1 and its re-review (fresh Claude, the fix diff only; author Codex, reviewer differs): PASS

- Fix 1 changes two files, +50/-29: `public.rs`'s debug fixtures and `docs/m4-native-public-streams.md:105-106`.
- The lead's check (`.hoh-dev/m4-preqa/pk4e-fix1-lead/steps.log`), on the fix head:
  - the G6 module 32/0;
  - the whole hoh-core lib 1771/0/19;
  - the whole hoh-app lib 419/0/10;
  - no host left.
- The re-review: report `.hoh-dev/m4-preqa/pk4e-rereview-claude-final.txt`, evidence `pk4e-rereview-claude-evidence/`
  (126 files, SHA256SUMS). Frozen read-only checkout at the fix head. Ids PK4E-R-160..179.

Verdict: PASS, no critical, high or medium finding.
- **G6 accepted.**
  - The head's `public.rs` has three `Connection::open` sites, all listed:
    - `debug_seed_public_attempt`;
    - `debug_count_native_parts`;
    - `DebugPartCount::open`.
  - That is the base's state. `call_chain.rs`'s blob is the same at the base, the round-1 head and the fix head.
  - G6 is 32/0 on the head and 15/17 on the round-1 head.
- **`DebugPublicAttempt` and its blanket `From<&P>` accepted.**
  - Every caller compiles to the expected fixture: `public/tests.rs`, `public_stream.rs`, `runner.rs` and
    `tests/m4t05_s5b.rs`.
  - There is no ambiguous conversion.
  - Everything is under `cfg(debug_assertions)` and not re-exported.
- **The dispatch fixture's open connection accepted.**
  - It holds no transaction while `create_attempt` runs, and its 5 s `busy_timeout` now also covers the outbox insert.
  - A reviewer plant showed both fixtures' end states byte-identical on the fix head and on the round-1 head:
    - RUNNING with the same facts;
    - PREPARED with exactly one PENDING `dispatch` row.
- **The two docs sentences accepted** against `ended()`, `reconcile.rs` and `attempts.rs`.
- **Runs:**
  - hoh-core lib 1771/0/19 and hoh-app lib 419/0/10;
  - the five PK4e tests 5/5 each.
- **Mutants:** three of four killed (MA, MB, MD). MC survives and is R-160.

| Finding | Severity | Disposition |
|---|---|---|
| PK4E-R-160: no lib test pins the debug fixtures' end states (mutant MC: a path alone selects PendingDispatch, and it survives) | low | M4 low batch |
| PK4E-R-161: the blanket `From<&P: AsRef<Path>>` also accepts `&str` or `&TempDir` (debug builds only; no caller misuses it) | low | M4 low batch |
| PK4E-R-162: `docs/m4-native-public-streams.md:106`'s "committed parts still get the interrupted gap" holds on every product path today, but not for an end at SETTLED through an Observer that reports Found (R-131) | low | M4 low batch, together with R-130 and R-131 |

Pass condition met: no open critical or high finding. The round-1 high is fixed and re-reviewed. The one medium is
deferred with its reason and a documented limit.

## Open items

- **PK4E-R-130 (medium, deferred):** the documented limit, `docs/m4-native-public-streams.md:106`.
- **Lows** PK4E-R-101, R-102, R-103, R-131, R-132, R-160, R-161 and R-162: M4 low batch
  (`.hoh-dev/m4-low-backlog-lead.md`).

## Verification

- The developer's evidence, `.hoh-dev/self-tests/m4-preqa/pk4e/` in the developer's worktree (`q1/`, `q1b/`, `fix1/`),
  is copied to `.hoh-dev/m4-preqa/pk4e-worktree-self-tests-final/` at merge.
- Rebased onto main 'M4-T06: done record: ...' before the record commit: 5 patch-ids equal.
- Pre-pr runs on the commit that carries this record. The result is in the PR description.
