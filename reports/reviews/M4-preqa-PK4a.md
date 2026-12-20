# Review record: M4 pre-QA package PK4a (hoh-agents lows and small adapter defects)

## What

PK4a is a package of the M4 pre-QA program. The lead's rulings are in `.hoh-dev/m4-preqa/lead-rulings.md` (R3, R4 and
the PK4a sections); the items come from Pi's inventory, `.hoh-dev/m4-preqa/inventory.md` row PK4a. It changes
`crates/hoh-agents/src/**` (product fixes only for class (a) items), plus the following:
- one comment in `crates/hoh-agents/tests/codex_adapter.rs`;
- one assertion in `crates/hoh-app/tests/product_public_streams/chain.rs`;
- one new bundle test in `tests/bundle/test_record.py`;
- four places in `docs/m4-native-public-streams.md`.

No gate, threshold, locked contract or recorded fixture changes.

Authors: three fresh Claude sessions (the package, fix 1 for the developer's STOPs, fix 2 for review round 1's high).
Reviewer: Codex (gpt-6.3-astra), two rounds.

| Item | Class | Change |
|---|---|---|
| LOW10-R-103 | (a) | `From<PublicPart>`: a sealed redacted part keeps its flag on every segment when publish cuts it again |
| T11S1F-200, PK4A-OBS-001 | (a) | `shown()` escapes `"` and `\` inside the quoted key name; controls, U+2028/2029 and every Cf code point of the locked UCD 16.0.0 (170) become `?` |
| LOW16-R-102/103 | (a) | the nested display-decision walk reads names listed only in `required` and ThreadItem's base members; a reviewed member that reaches ThreadItem is Unknown (NOT_RUN) under LOW16-R-202's first-met rule (ruling P4A-Q9); the comb test's exact step pin moves 60 228 -> 60 238 (two base members x five steps), still exact |
| BNTK-R-400, PK4A-R-100 | (a) | the diagnostic `codex_thread_total` keeps the last readable `totalTokens` of a notification whose `turnId` is this turn, after a rewrite too; consumption and the subtractable baseline stay unknown/null where they were |
| LOW10-R-100/101/104, T11S1F-201, S2BP-R-602, T11S1F-202, S2B3-R-304 | (b) | tests that could not fail as written now fail on the defect (each shown by a mutant: the old assertion passes on it, the new one fails); S2B3-R-304's test drives the real `record.main`/`record_cases` with a stand-in CLI and a temporary registration only, and sees the use lock held at each of the five CLI starts |
| LOW10-R-102, BNTK-R-401, PK8-OBS-001, LOW10-R-105 and the docs qualifiers | comment/docs | wording matches the code |
| S2C-R-306, TS2-D-06 | (c) | closed: no reachable behaviour difference (owner directive 2026-12-14) |
| T11S1E-107/109, M4T06S3-108 | (d) | closed: already documented / fixed on main (cited) |

Not in this package (lead rulings P4A-Q5..Q7):
- TS4-H3 moved to PK4c, because it concerns concurrency and needs two reviewers.
- S2C-FIX1-RES (`?403` -> BLOCKED_AUTH) is deferred: it needs a real 403 recording.
- PI-CTX-LIMIT and PI-USAGE-NULL are post-v1 improvements.

## Review

Round 1 (Codex, ids PK4A-R-100..149): FAIL.
- Every item was accepted except BNTK-R-400 -> HIGH PK4A-R-100. `last_total` checked the turn only for the first
  matching sample, then searched backwards on the total alone. So after a rewrite, a late previous-turn notification (or
  one without `turnId`) became this turn's diagnostic, reproduced through the real `drove`. Consumption and the baseline
  stayed unknown; the diagnostic was wrong.
- The eight BNTK-R-400 tests whose expectation moved from null to an exact value were judged not loosened.
- Also accepted: the Cf table, the walk change and the docs.
- PK4A-R-101 (low, pre-existing): end labels are OR-ed across protocols, so a Pi stream that receives `result` or
  `turn.completed` is settled. Moved to the backlog.

Fix 2 (red first): four orderings failed on the old code with 500000 instead of 258400; the controls passed.
- Mutants killed: "no turn check" and "first instead of last".
- The nine BNTK-R-400 tests are unchanged and green.
- hoh-agents 825 passed, glyph inventory 35.

Round 2 (Codex, the fix diff, ids PK4A-R-150..199): PASS.
- The round-1 scenarios now give 258400 (408400 for a legal later sample of this turn).
- `of_turn` is byte-identical to the base.
- The developer's reading of case (iii) is accepted (the literal "before this turn's first sample" ordering cannot fail
  on the old code, so it is a control).
- New low PK4A-R-150 (BACKLOG, pre-existing, identical before and after the fix): `of_turn` compares samples after this
  turn's first one, including other turns'. A late smaller total makes consumption unknown. A same-thread other-turn
  total that grows in step can inflate this turn's delta (10000 recorded as 30000) and the subtractable baseline; this
  was reproduced with a synthetic replay and is not seen from a real upstream. It supersedes the fix-2 developer's
  "never a wrong number" note.

Lows to the M4 low batch: PK4A-R-101, PK4A-R-150, SANITIZE-CF-INV (other display sanitisers pass Cf).

## Checks

- Developer cells: under `.hoh-dev/self-tests/m4-preqa/pk4a/` (and `fix1/`, `fix2/`) in the package worktree.
- `scripts/dev/pre-pr.sh` all ok:
  - on fix 1's head and on fix 2's head;
  - the first package head failed only on FLAKE-101 (since fixed on main), and its unreached sections were re-run green.
- The branch was rebased onto main before the push; the patch-ids are equal (25 commits).
