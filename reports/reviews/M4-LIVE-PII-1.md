# Review record: LIVE-PII-1 (the login-status probe writes no account identity to disk)

## Lead summary

Why: formal adapter-live run 5's independent audit (Pi, T11S2D5-R-101, medium) found that three copies of the raw
`claude login status` stdout under the run's evidence carry the account e-mail and organisation name (personal data,
not a credential). Run 5's evidence stays local and is never attached to a PR, issue or report; its done record cites
digests only. This harness fix lands before formal adapter-live run 6 so run 6 writes no identity at all.

Lead ruling (binding): R1 the raw status output never reaches disk (the conclusion is computed from the raw bytes in
memory, `conclude()` unchanged); R2 `login-status/<agent>.stdout|.stderr` hold a redacted copy; R3 `stdout_sha256` is
the digest of the written bytes, plus `raw_stdout_sha256`/`raw_stderr_sha256` and `redacted: true`; R4 ADR-045
decision 6 amended. ADR-045 is not in the baseline lock: no CR.

Developer: agy.
- "M4: LIVE-PII-1 red: the login-status probe writes account identity (T11S2D5-R-101) (REQ-014)": three reds fail on
  6367681e for the stated reasons.
- "M4: LIVE-PII-1: the login-status probe writes a redacted copy and both digests (T11S2D5-R-101) (REQ-014)":
  `scripts/product/live_login_status.py` writes only the redacted copy and both digests; ADR-045 decision 6 and
  docs/22 follow.

Fix 1 (review findings, Grok; its bundle did not get the lane before its deadline, so the lead ran the bundle on the
same tree and made the green commit, content checked identical):
- "M4: LIVE-PII-1 fix1 red: every output shape of the login-status probe stays identity-free (LIVEPII-R-100..R-105)
  (REQ-014)": four reds fail on the first green commit (a hint line before JSON, two objects, a prefix with '{', a
  truncated object leaked the organisation name while `redacted: true`; unknown keys, unlisted status/reason values and
  digits kept; e-mail regex gaps; a lone surrogate aborted every later agent's record); six R-105 tests pass there and
  kill the reviewer's surviving mutants on the green tree.
- "M4: LIVE-PII-1 fix1: the probe masks everything outside decoded values, unknown keys, digits and every @ run, and
  records UNKNOWN when a redaction fails (LIVEPII-R-100..R-106) (REQ-014)": every JSON value is raw-decoded and every
  non-whitespace character outside a decoded value is masked; key names outside the fixed set and digits are masked;
  status/reason keep only the documented values; every whitespace run containing '@' is masked; the copy is written
  with `backslashreplace`; a per-agent failure writes an UNKNOWN record (`redaction failed`) and the loop goes on;
  `crates/hoh-agents/tests/codex_live.rs` writes only the exit code; docs/22 line 74 and ADR-045 decision 6 state the
  rule.

| Round | Reviewer | Verdict |
|---|---|---|
| 1 | Claude (fresh; author agy), LIVEPII-R-100..149, frozen checkout at the first green commit | PASS; medium R-100; lows R-101..R-106 |
| Fix 1 | lead check (findings fixed by a non-Claude author; no further round) | accepted |

Review evidence: `.hoh-dev/livepii/review-claude-final.txt`, `.hoh-dev/livepii/review-claude-evidence/`.

Lead decisions:
- Round 1 has no critical or high finding: passed. All findings fixed now (the probe must be identity-free before
  formal adapter-live run 6; same object, cheap).
- Lead check of fix 1 (`.hoh-dev/livepii/fix1-grok-final.txt`; the lead's notes in
  `.hoh-dev/m4t11/s2d-lead-decisions.md`): the redaction code reads as the ruling; every edited existing expectation in
  `tests/bundle/test_live_adapter.py` moved to the stricter masking; the conclusion-from-raw test now uses a claude
  output whose digits make the copy non-JSON (kills the developer's DEV-M3); codex's "Not logged in" -> MISSING stays
  covered by two other tests. 13 named tests OK; the whole `tests/bundle/test_live_adapter.py` 122 OK; 15 mutants
  (the review's 12, the developer's 3) killed; static.sh rc 0 on both trees; the lead's bundle on the green tree 2067
  OK. No loosening found.
- LIVEPII-L-1 (low, lead, backlog): two unknown keys of equal length collapse to one masked key in the audit copy and
  the later value replaces the earlier (data lost from the copy, no identity leaked).
- Nothing parses the audit copy as JSON (`crates/hoh-app/tests/public_streams_live/login.rs` compares bytes and the
  recorded digest), so masked digits making it non-JSON is safe.

## Self-tests (not acceptance)

The developers' self-tests: `hoh-wt/m4-livepii/.hoh-dev/self-tests/m4-livepii/` (`fix1/` for fix 1); the lead's green
bundle in `.hoh-dev/livepii/fix1-commit/`. The branch was rebased onto main 1852c807 before its first push
(range-diff all "="). The final run of this PR (bundle, record commit, pre-pr) is in `.hoh-dev/livepii/final/`. The
live CLIs, real login-status files and the ignored `codex_live` test were not run (they need real accounts; formal
adapter-live run 6 exercises the probe).
