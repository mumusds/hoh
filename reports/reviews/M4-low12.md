# Review record: M4 low package 12 (hoh-agents compat hardening, persistence text-guard precision)

## Low package 12 (lead summary)

Scope: the 16 lows of two packages of the M4 low inventory (`.hoh-dev/evidence/m4-low-inventory/inventory.md`):
- **P-A3a, hoh-agents compat hardening (REQ-027, AC-027-01):** T11S1C-105(a), T11S1C-105(b), T11S1C-105(d),
  T11S1C-300, T11S1C-301, T11S1C-302, T11S1D-104, T11S1D-105.
- **P-A5a, text-guard precision in the hoh-core persistence tests (REQ-013, AC-013-04):** M4T06S1-200, M4T06S1-201,
  M4T06S1-202, M4T06S1-203, T06S1-F1-RESID, M4T02S3-400, M4T02S3-401, M4T02S3-402.

| Role | Agent | Work |
|---|---|---|
| Developer | Codex | run 1 (the code; BLOCKED before its first commit), fix1 and its continuation fix1b |
| Reviewer, round 1 | Claude (not the author) | LOW12-R-100..199, frozen read-only worktree at the rebased head |

One reviewer: the package changes test guards and compat loading only. It has no process lifetime, file deletion or
concurrency change (docs/19).

What was delivered (per-item record: the worktree's `.hoh-dev/self-tests/m4-low12/items.md`):
- **Fixed red-first, P-A3a** (`compat/public.rs`, `tests/compat_definition.rs`):
  - **T11S1C-105(a):** a family's reviewed keys must belong to that family; keys reviewed for another family are
    refused. The five product families still load. Rule, ADR-043 l.96 (decision 3): "授权显式带 `family_id`，规范化器
    与 `known.rs` 使用同一族的受审表". Red: "accepted keys for codex-app-server-v1 under claude-stream-json-v1".
  - **T11S1C-105(d):** the compat definition refuses a file under `tests/fixtures/protocol/families/` that the family
    table does not reference. The recordings the table names stay out of the embeddings. Rule, ADR-043 l.81:
    "新增未登记文件、…的变异必须失败。录制原件只留测试目录". Red: "an unreferenced family definition must be refused".
    A second new test (`…keeps_named_recordings_out_of_embeddings`) stops the fix from embedding recordings; it is not
    a red test (0 tests on the red commit) and kills the reviewer's M10.
- **Fixed red-first, P-A5a** (`persistence/hold/tests.rs`):
  - **M4T06S1-200:** `braced_item`, `body` and `has_struct_literal` read Rust tokens, so braces and separators in
    comments no longer mislead them. The old helpers stay as `legacy_braced_item`, `legacy_body` and
    `legacy_has_struct_literal`, byte-identical but for the name, and the event-write guard still runs the old text
    pass: the new guard is the old text check ∪ the token check. Red: the three helper tests return None/false; the
    guard test fails "missed commented_literal". Scope: the event-write guard only (LOW12-R-102, below).
  - **M4T06S1-201:** the ALL count check must be one unconditional, top-level, complete item; the old `contains`
    check stays. Red: "ALL checks accepted: ["nested","duplicate"]".
  - **M4T06S1-202:** the public registry rule is compared token by token in full, wire literal and layer list
    included; the old first/last check stays. Red:
    "public rules accepted: ["wire","layer","duplicate","middle_tokens"]".
  - **T06S1-F1-RESID:** `InsertRow` has only its reviewed fields and one construction impl, and a `type` alias or a
    `use … as` rename is refused. Red: "extra field accepted", "second impl accepted", "renames accepted:
    ["alias","use_as"]".
  - Two superset tests pin special rule (a) on the developer's fixtures: event refusals 5/11 -> 11/11, registry 3/8
    -> 8/8, every old diagnostic kept.
- **Test gap, T11S1C-300:** `normalised()` refuses a 65-level schema and accepts 64. The test already passed on the
  red commit, as a test-gap test should. It kills the developer's M13 (depth check removed) and the reviewer's M3
  (depth cap +1).
- **Docs:**
  - **T11S1C-301** (`compat/public/keys.rs`): a `$shared` variant is exempt from the mapping load rule, while
    `check_object` still reports Unreviewed at runtime; the comment states this conservative boundary, and the runtime
    check is unchanged. The reviewer found the comment true to the code: none of the 5 published tables uses `$shared`
    as a discriminating variant; it appears as an object only in the 2 codex tables.
  - **T11S1C-302** (`probe/closed.rs`): an unreadable index still records the fixed unselected sentinel, and empty
    hits do not mean a comparison ran. The reviewer found it true to `facts()`.
- **Closed or deferred** by the lead's rulings (below): T11S1C-105(b) and T11S1D-104 closed with no change;
  T11S1D-105 and M4T06S1-203 deferred; M4T02S3-401 and M4T02S3-402 closed as accepted residuals. M4T02S3-400 was
  already fixed on main (LOW12-R-103, below).

| Round | Reviewer | Diff | Verdict |
|---|---|---|---|
| 1 | Claude, LOW12-R-100..199 | 68a686c23..bdd5aae72 (4 commits, 6 files) | PASS, no critical/high; lows R-100..R-103 |

Round 1 findings (all low):
- **LOW12-R-100 (risk):** the token `has_struct_literal` (`hold/tests.rs:854`), like the old one, does not see the
  turbofish construction `InsertRow::<'static> { .. }`, and `insert_row_shape_problems` does not stop it either. Probe
  `rv_turbofish_literal` passes both guards. Not a loosening by this change; a residual of F1-RESID's "constructed
  only in produced". Suggested fix: skip `::<…>` between the name and `{`, with a negative.
- **LOW12-R-101 (risk, pre-existing):** the SQL text check (`hold/tests.rs`, about l.1206-1218) misses a table name
  in escaped quotes in a plain string (`"INSERT INTO \"events\"…"`, `main.\"events\"`) and SQL split by `concat!`.
  Both guards pass them.
- **LOW12-R-102 (suggestion):** M4T06S1-200 is recorded as fixed but covers only the event-write guard.
- **LOW12-R-103 (suggestion):** the item record gives no commit subject for M4T02S3-400, and M4T02S3-401's closure
  speaks only to its false-positive half.

## Lead decisions

Recorded in `.hoh-dev/m4-low12/lead-decisions.md`; the plan is the brief `.hoh-dev/dev-tasks/m4-low12-codex.json`.

- **Plan:** verify each item still applies first; fix behaviour red-first, close a test gap with the mutant it kills,
  write the doc, or record already fixed / does not reproduce / needs a decision. Special rules:
  - (a) a rewritten P-A5a guard refuses a superset of what the old text check refused, shown on the same negatives,
    and the real tree stays green;
  - (b) M4T02S3-402 keeps the guarded file set identical, or needs a decision;
  - (c) a P-A3a change refuses only input the ADR/CR already forbids (rule quoted first); the product's
    `families.json` and `families/**` must still load;
  - (d) T11S1D-104 narrows visibility only if no other crate uses the item.

  Nothing is loosened; a fix that would loosen anything stops and is reported.
- **Run 1 (Codex), BLOCKED:** six source files uncommitted. LOW12-HARNESS-001 (bundle exit 1: 72 failures and 2
  errors, all in test_live_adapter, `companion_socket_path_too_long` 122 > 107) is not a harness defect. The session
  ran the bundle under its own TMPDIR (`/home/ai/dev/low12-…`), so the fixture's socket path grew past the limit: the
  same cause as low 11 fix1c. Ruling, as for low 11 fix1d: the bundle and the named test cells run with the inherited
  environment and no TMPDIR override. The developer withdrew the attribution in items.md and kept the evidence.
- **The six needs-decision items:**
  - **T11S1C-105(b): closed, no change.** ADR-043 does not require the selection predicate list to equal the snapshot
    mapping root list, so a new refusal would have no spec authority (special rule c).
  - **T11S1D-104: closed, no change.** hoh-app uses `normalise` and `Publisher.mode` (the reviewer found
    `chain.rs:398` and `product/tests.rs:1926,1932`), so their visibility stays (special rule d).
  - **T11S1D-105: deferred to the M4 low backlog.** The duplicate derive is in `crates/hoh-app/src/host/agents.rs`
    (l.1176), outside P-A3a's files; it joins a later hoh-app low package.
  - **M4T06S1-203: deferred to the M4 low backlog.** The helper is in
    `crates/hoh-core/src/persistence/timeline/tests.rs` (l.959), which is not in the inventory; it joins a later
    hoh-core timeline low package (P-A6*).
  - **M4T02S3-401: closed, accepted residual.** The comment-quote false positive is a conservative refusal: no real
    file trips it, and removing it would loosen the guard (special rule a).
  - **M4T02S3-402: closed, accepted residual.** `include_str!` cannot name the dynamically discovered source set or
    the runtime fixtures, so the runtime read stays (special rule b). The worktree's `guarded-files.txt` is the list.
- **fix1 (Codex) killed at the 4 h launch limit** (exit 124, no final message). The cause was the lead's: the brief's
  report deadline was 5 h 30 min, but the launch `--timeout` was 14400 s, and the session waited in the bundle lane for
  its hold-red bundle. At the kill, the agents group was committed (red and green), the hold group's red source was
  installed uncommitted and its static run had exited 0. The queued hold-red bundle ran as an orphan after the kill:
  "Ran 1526 tests in 645.660s", "OK (skipped=3)". Continuation **fix1b**: Codex (the author), bundle lane 2
  (DC-LANE-2), report deadline 3 h 15 min, launch timeout 4 h (`.hoh-dev/dev-tasks/m4-low12-fix1b-codex.json`).
- **fix1b accepted:** the hold group was committed red and green on the exact bytes run 1 left; the checks are under
  Verification.
- **Rebase:** the lead rebased the branch from "M4-T08: S2 review record (REQ-016)" onto main at "M4: DC-CR046-TYPED
  S5 review record (REQ-013, REQ-014)" before review: range-diff all "=" (`.hoh-dev/m4-low12/range-diff.txt`), 6 files,
  +674/-11.
- **Round 1 passes** (no critical/high; docs/19: lows deferred by default):
  - LOW12-R-100 and LOW12-R-101 go to the M4 low backlog.
  - **LOW12-R-102, stated here:** M4T06S1-200 covers only the events-write guard. `scan_chain_facts_guard`
    (`hold/tests.rs:4957`, `4960`), `every_events_insert_is_the_insert_function` (l.2483) and the s2_fix3 test
    (l.5069) still use `legacy_body`, which finds braces in the raw text. A misread there yields None, which errs to
    refusal, never to a bypass.
  - **LOW12-R-103, stated here:** M4T02S3-400 (the count INVENTORY left out the `snapshot_rows` read and the second
    `max_seq`) was fixed on main by "M4-T06: S3 fix2 201 202 red: the getRun guard compares every statement text with
    the three lists, and two matrix variants enter the refused and source-round branches (REQ-014)". The count
    inventory became the function list `GET_RUN_READ_FUNCTIONS` and the typed SQL list, which hold
    `commands::max_seq` and `commands::snapshot_rows`; that is list coverage, not per-call count or order equivalence.
    M4T02S3-401 has two halves. The false positive (a quoted word in a comment) is the accepted residual above. Its
    missed-refusal half (a `prepare`/`query_row` split, a module-level macro, a helper outside src/persistence) is
    covered by existing guards: `query_sql/tests/call_chain.rs:2129-2141` (`global_problems`: no `macro_rules!` in
    persistence, no SQL-executing call in a trait method Rust calls implicitly), `call_chain.rs:680-681` (`sql_method`:
    which method names prepare and which execute SQL) and `clippy.toml` (rusqlite's SQL methods are disallowed outside
    hoh-core::persistence, AC-062-05).
- **Process note (reviewer):** `git archive` exports keep commit mtimes, so a target dir reused across exports of
  different commits can reuse a stale binary. The reviewer caught it through the tree path embedded in the binary and
  rebuilt after a touch. It goes to docs/24 as a candidate lesson and to the brief rule for private target dirs.

## Verification (self-test, not acceptance; no live agent started)

- **Developer, the four commits:** static.sh exit 0 and the bundle 1523 passed, 3 skipped (1526 run) on each commit's
  exact bytes. The hold-red bundle is the orphan run of fix1's queued command; its exit 0 was judged from the complete
  log, not from the original wrapper's wait status (stated in the worktree's `fix1/hold-red-bundle.json`).
- **Developer, the final head** (before the rebase):
  - static.sh exit 0 (canary 63/63); bundle lane 2 exit 0, 1523 passed, 3 skipped;
  - one slot batch, 19/19 cells: hoh-agents lib 440 passed, 0 failed, 3 ignored; compat_definition 5 passed;
    `persistence::hold` 47 passed; `persistence::query_sql` 71 passed; the 15 named tests 1 passed each;
  - a candidate frozen and verified (exit 0). The bundle's 3 skips and the lib's 3 ignored entries are not counted as
    passes.
- **Developer, run 1:** every red test ran exactly one test and exited 101 for its stated gap. The first static.sh
  exited 101 (`clippy::err_expect` in a new test); an equivalent `let-else` fixed it and the rerun exited 0.
- **Reviewer, round 1** (one batched slot session, 35 cells, exit 0):
  - Red: the 11 red tests, run on exports of the two red commits, fail with 101 for the stated reasons.
  - Rule (a): the old guard (base) and the new guard (head) over the same 54 negatives (20 the developer's, 34 the
    reviewer's own: a comment-split brace, a qualified path, a macro body, a raw-string SQL, other whitespace,
    `concat!`, an alias in another file, a grouped `use as`, a turbofish, and more) plus 2 real-tree baselines.
    Refusals rose from 22 to 49; none moved from refused to passed, and no old message was lost. The baselines are
    clean on both sides. Structurally, the new event guard is the old text check ∪ the token check, and the registry
    guard's strict branch only appends violations.
  - Rule (c): every new compat refusal has ADR-043 authority (l.96 decision 3, l.81). The 5 product families'
    reviewed keys carry their own id, and every one of the 7 files under `families/` is referenced by the family table.
  - No loosening: all 11 removed lines checked one by one (4 `body` -> `legacy_body` renames of byte-identical
    helpers; `.into_iter()` -> `.iter().cloned()`, the same set; two functions renamed, with a new `strict`
    parameter). No assertion was removed, skipped or loosened.
  - Mutants: M1-M8 and M10 killed. M11 (accept the first count check) survives as an equivalent mutant: the
    shape-equality check from that point to the end already refuses a duplicate. M5 (drop the old text pass) is caught
    only by the superset test: hold 46 passed, 1 failed, "lost a legacy refusal for literal_in_comment".
  - Whole targets: hold 47/0, query_sql 71/0, hoh-agents lib 440/0/3, compat_definition 5/0.
- Reports: `.hoh-dev/m4-low12/developer-codex-final.txt` (run 1), `fix1-codex-final.txt` (an interim message only;
  fix1 was killed), `fix1b-codex-final.txt`; review `.hoh-dev/m4-low12/review-claude-final.txt`, evidence
  `review-claude-evidence/`. Self-tests are under the worktree's `.hoh-dev/self-tests/m4-low12/` (items.md,
  applicability.md, red-reasons.md, fix1/), moved to `.hoh-dev/worktree-evidence/m4-low12/` after the merge.
- Pre-pr runs on the commit that adds this record (result in the PR description).

## Commits (cite by subject; the rebase merge rewrites hashes)

- M4: low12 red: family key identity, unreferenced definitions and schema depth boundaries (REQ-027)
- M4: low12 T11S1C-105(a), T11S1C-105(d), T11S1C-300, T11S1C-301, T11S1C-302: bind family keys and definitions,
  cover depth and document limits (REQ-027)
- M4: low12 red: token boundaries, InsertRow shape and registry guard negatives (REQ-013)
- M4: low12 M4T06S1-200, M4T06S1-201, M4T06S1-202, T06S1-F1-RESID: strengthen persistence text guards without losing
  refusals (REQ-013)
