# Review record: T05-TEXTKIND-ROUTES (listEvidence carries the registered text kind; CR-063)

## Lead summary

Why: CR-060 decides an evidence block's view by the object's registered text kind (`ui_object_metadata.text_kind`),
but `GET /v1/runs/{run_id}/evidence` carried only `artifact_id/sha256/path/bytes/mime`, so the client's
`resolve_evidence` still chose by MIME. A check's `execution.json` (UTF-8 text, MIME `application/octet-stream`) was
shown as a download, and a binary or unclassified object could be requested as text. This residual of M4-T05 closes
before the T05 done record (S5b lead decisions, 2026-12-15).

Lead rulings (CTO, CR-003 D1; `.hoh-dev/m4t05/s5b-lead-decisions.md`):
- (1) CR-063, one description sentence on `listEvidence`, `docs/05`, a relock.
- (2) The text evidence view keeps the identity lines (artifact, sha256, bytes).
- (3') The registered `EvidenceWindow` (ADR-044 trusted base) gains `LEFT JOIN ui_object_metadata` on the object's
  sha256. This is a primary-key join: one more column, the same transaction, the plan assertions updated.
- (4) An evidence record object registered as text shows its text. The three S5a `action download` expectations are
  re-derived under CR-060/CR-063 with the sha256 assertions kept.

Ruling (3) (an unregistered `artifact_lookup::row` read) was replaced by (3') after developer attempt 1 showed that
CR-044 forbids that read. Ruling (3') also said `READ_SQL_SNAPSHOT` "follows". The developer showed that
`EvidenceWindow` is outside getRun's `ReadSql::ALL`/`RouteSql::ALL`, so the snapshot never held it, and half A
confirmed this (`.hoh-dev/m4t05/textkind/review-a-pi-evidence/attempt2/analysis.md:26`). The snapshot is unchanged.

Developer: Codex (two attempts in the same worktree).
- "M4-T05: TEXTKIND red: evidence refs decide text by the registered kind (CR-063 DRAFT) (REQ-012)". Five reds
  (AC-012-02 x3, AC-012-03 x2), each failing on 8943a208 for its stated reason.
- "M4-T05: TEXTKIND: listEvidence carries text_kind, resolve_evidence reads it (CR-063 DRAFT) (REQ-012)". The client
  shows text only for `text_kind == "text"`; binary, missing, null and unknown values show metadata and download and
  send zero object requests.
- "M4-T05: TEXTKIND: read text_kind in the registered EvidenceWindow (CR-063 DRAFT) (REQ-012)". `readers.rs`
  `EvidenceWindow` gains `LEFT JOIN ui_object_metadata m ON m.object_sha256 = a.sha256` with its descriptors.
  `evidence_page.rs` reads column 18. The plan test observes `SEARCH m USING INDEX sqlite_autoindex_ui_object_metadata_1`
  with QPSG both off and on.
- "M4-T05: TEXTKIND: keep the evidence row visible with the record expanded (CR-063 DRAFT) (REQ-012)". The evidence id
  and its state share one line, so the `evidence.recorded` row stays inside the 32x120 viewport. The eight-kinds test
  is unchanged.

| Round | Reviewer | Verdict |
|---|---|---|
| 1, half A (SQL, registry, host; TEXTKIND-R-100..149) | Pi (author Codex), frozen checkout at 403f9e80; attempt 2 ran the slot cells | PASS; lows R-101, R-102, R-103 |
| 1, half B (CR-063, client, tests; TEXTKIND-R-150..199) | agy (author Codex), same frozen checkout | PASS; lows R-150, R-151 |

Review evidence:
- Half A: `.hoh-dev/m4t05/textkind/review-a-pi-evidence/`. Reports: attempt 1
  `.hoh-dev/m4t05/textkind/review-a-pi-attempt1-report.json`; attempt 2 `.hoh-dev/attempts/3a3d23ce-8d50-4ace-a63c-839d767dc556/hoh-report.json`.
- Half B: `.hoh-dev/m4t05/textkind/review-b-agy-final.txt`, `.hoh-dev/m4t05/textkind/review-b-agy-evidence/`.

Lead decisions:
- Round 1 has no critical, high or medium finding: PASSED. CR-063 is approved by the lead (CTO) under CR-003 D1 in
  this record commit, and the baseline is relocked from revision 43 to revision 44 (`tools/baseline.py relock --cr
  docs/cr/CR-063-evidence-text-kind.md`; verify OK, 31 files).
- R-102 (the openapi digest differs from the lock while CR-063 was DRAFT) is resolved by this relock.
- Lows go to the M4 low backlog (`.hoh-dev/m4-low-backlog-lead.md`):
  - R-101: the plan test's SCAN deny-list does not name `ui_object_metadata`/`m`.
  - R-103: the plan test asserts declared ⊆ observed, not equality.
  - R-150: `resolve_evidence_for_candidate` trusts the caller's `expected.text`.
  - R-151: the binary PTY case does not itself assert the host's `text_kind == "binary"`, and `docs/m4-t05-s5a.md:17`
    keeps the old MIME note.
- Independence: every expected value of the new tests is a hand-written constant. Examples: the binary object's
  19-byte content and its sha256 `9de8f34f...`; the `text_kind` values; the record JSON lines.
- Half A's independent sqlite3 probe (no product code) confirmed that the primary key refuses a duplicate
  `object_sha256` and that the CHECK constraint allows only `text`/`binary`. Rows without metadata are kept, and the
  window bound is not multiplied.
- Half B confirmed that the three re-derived S5a expectations keep every C1/C2 exclusion and sha256 assertion.

## Self-tests (not acceptance)

The developer's self-tests are in `hoh-wt/m4t05-textkind/.hoh-dev/self-tests/m4t05/textkind/`:
- core lib 1649, client lib 848, ui_queries 99, S5a 9 and glyph inventory 35 all passed.
- Four mutants were killed.
- A scratch relock proof reached revision 44 with the bundle at 2054 OK.

Reviewer cells:
- Half A: core lib, ui_queries, and the plan and host tests with QPSG off and on.
- Half B: client lib 848; S5a 9 passed three times; glyph inventory 35; six client mutants killed.

The branch was rebased onto main 575456ee before its first push (range-diff all "="). The final run of this PR (bundle,
record commit with the relock, pre-pr) is in `.hoh-dev/m4t05/textkind-final/`.
