# Review record: M4 FLAKE-69 and FLAKE-67 (the TUI reader after its host stops; the test's project lock)

## What

FLAKE-69 (REQ-005; REQ-012 AC-012-03 related): the TUI's event reader could end while a new host was serving. When a
host stopped while a run's window was read, the reader asked the stopped host again with the old token. The next host
answered 403, and the connection was marked stale. Several CI logs carried this shape.

FLAKE-67 (REQ-010): `tui_pty test_010_03_a_host_error_resolving_the_target_keeps_the_draft_and_the_target` failed with
`Os code 11 WouldBlock`. The client's ensure took the project lock before the test's single non-blocking flock after
the kill. This is a test-side race, fixed in the test.

The binding design is DC-FLAKE69-HOST (`.hoh-dev/flake69/dc-flake69-host.md`), written after round 1 because the class
of FLAKE-69 itself recurred at sites the first fix did not reach. Its rules:
- H1: one classification of every reader request: Ok, Refused, Gone (any 503), Lost (no answer), or Answered.
- H2: after Gone or Lost, the next request goes only to a host found again, never to the old host with its token.
- H3: a bounded look.
- H4: one `暂不可用` notice per outage.
- H6: the reds.

Amendment 1 ruled on R-107..R-109. Amendment 2 corrected A3's premise: a stopping host's 503 on the stream open can
reach the reader, and the product already handles it by H1/H2.

Commits (in order):
- 'M4: FLAKE-69 red: a host stops while a window is read, a 503 then a new token on the same socket, a reopen and a snapshot without answer; the reader ended (REQ-005)'
- 'M4: FLAKE-69: the reader finds the host again before it opens the stream or reads the window once more, and does not end after one failed rediscovery (REQ-005)'
- 'M4: FLAKE-67 red: the client's ensure takes the project before the test's single non-blocking flock after the kill (Os code 11) (REQ-010)'
- 'M4: FLAKE-67: the test takes the project lock before the host is killed, so the client's ensure never holds it (REQ-010)'
- 'M4: FLAKE-69 fix1 red: the reader's reds per DC-FLAKE69-HOST H6 (FL69-R-100..R-106) (REQ-005)'
- 'M4: FLAKE-69 fix1: one classification of every read, the host found again before any re-ask (FL69-R-100..R-106, R-150) (REQ-005)'
- 'M4: FLAKE-69 fix1: the test host hands the socket path over before it answers 503, and its health check is not refused (FL69-R-100..R-106) (REQ-005)'
- 'M4: FLAKE-69 fix1b: the look finds the same host in the t10tx fixtures, test_012_03's 403 is the real host's answer to an old-token read, and one 暂不可用 per outage seen is pinned (FL69-R-107..R-109) (REQ-005, REQ-012)'
- 'M4: FLAKE-69 fix2 red: pin stream-open 503, one notice per page outage, reconnect shows the next refusal (FL69-R-200..R-202, R-204, R-250..R-253) (REQ-005)'
- 'M4: FLAKE-69 fix2: a usable 200 ends the outage, a reconnect shows the next refusal, the stub holds the stream first (FL69-R-200..R-202, R-204, R-250..R-253) (REQ-005)'
- 'M4: FLAKE-69 fix3 red: an end reason after an outage is said, the drop accepts nothing more, a usable 200 and the event loop's reconnect are pinned (FL69-R-300..R-303) (REQ-005)'
- 'M4: FLAKE-69 fix3: an end reason is said inside an outage, and the outage flag is cleared only by a usable 200 (FL69-R-300..R-303) (REQ-005)'

Authors:
- The first fix, FLAKE-67 and fix 1: Pi sessions.
- Fix 1b: a mechanical run by the lead, applying Pi's prepared changes.
- Fix 2 and fix 3: Grok sessions.

## Round 1 (two halves on the first fix: the reader's process lifetime and concurrency)

| Reviewer, ids | Verdict |
|---|---|
| A: fresh Claude, FL69-R-100..149 | FAIL. Highs R-100 and R-101; mediums R-102, R-103, R-104; lows R-105 and R-106. |
| B: Grok, FL69-R-150..199 | PASS. Low R-150. |

Half A's findings:
- R-100 (high): after a 503 on getRun or a window page, the reader slept 200 ms and asked the same socket with the old
  token. The next host answered 403 and the reader ended. Reproduced with the real TUI and a real next host.
- R-101 (high): an open stream that closed kept `found = true`, so it reopened with the old token.
- R-102 (medium): the project-level reader kept both defects.
- R-103 (medium, pre-existing): a 403 on an already stale screen was not redrawn.
- R-104 (medium): answered 404/500 pages looped forever.
- R-105 (low): the pause and the stop check were unpinned.
- R-106 (low): a unit test pinned R-100's old-host re-read.

The same class as FLAKE-69 recurred, so the lead wrote DC-FLAKE69-HOST before fix 1. Fix 1 was by Pi; fix 1b was
completed by the lead's mechanical run. Amendment 1 ruled:
- A1: every 503 is Gone, including DB_BUSY. After it the look finds the same live host.
- A2: test_012_03 keeps every assertion, and its 403 comes from the real restarted host.
- A3: the rewritten stream-503 test is accepted, with an H4 condition.

## Round 2 (two halves on the fix-1 diff)

| Reviewer, ids | Verdict |
|---|---|
| A: fresh Claude, FL69-R-200..249 | PASS. Mediums R-200, R-201, R-202, R-203; lows R-204, R-205. |
| B: Grok, FL69-R-250..299 | PASS. Lows R-250..R-253. No assertion loosened; the reds were real on the old product. |

The mediums:
- R-200: the rewritten stream-503 test no longer guarded the stream-open path; mutants RM2 and RM3 survived.
- R-201: a project page answering 500 or 404 cleared the outage flag on every answer, so 12 notices were drawn in 6 s.
- R-202: a stub race.

The lead fixed R-200..R-202 and the cheap lows R-204 and R-250..R-253 in fix 2 (Grok). Fix 2 showed that the
stream-open 503 is reachable, and Amendment 2 corrected A3's premise; the new tests kill RM1..RM3.

Deferred to the backlog:
- FL69-R-203: a pre-existing medium. After a host crash, a stale host.json passes the token-less /healthz for about
  1-4 ms.
- R-205: a question. Repeated looks might use up systemd's start limit.

## Round 3 (one fresh Claude session on the fix-2 diff): PASS

- Every round-2 item is resolved.
- Cells: glyph inventory 35 passed in the slot (this is the record for fix 2's cell that was not run); client lib 792;
  tui_pty 201.
- Repeats: flake69 x10, the forced PTY test x10, test_012_03 6/6.

Findings:
- FL69-R-300 (medium): R-201's fix made a reader that ends after an outage silent. A 503 on a window page followed by a
  500 from the found host ended the reader with no reason on screen.
- R-301 (low): a wait could miss extra requests.
- R-302 (low): mutants PM1, PM3, PM4 and PM5 survived.
- R-303 (low): stale comments.

Lead: the round passes. Fix 3 (Grok) fixes R-300 and the three lows, and the lead checks it without another round,
because the medium is fixed by a non-Claude author.

## Fix 3 and lead check

The fix:
- `feed.rs` says an end reason unconditionally, also inside an outage. H4 bounds the outage notice, not the end.
- The outage flag is checked before the page body is parsed.
- r105 also asserts that `accepted()` did not grow.
- r201 keeps `said == 1` and adds three things: the reader stays alive, it keeps asking, and a watermark-0 segment
  still says one notice.
- P7 and the event loop's `reconnect_shown` call are named tests.
- The comments are aligned with R-201 and Amendments 1-2.

Lead check (Claude):
- The product diff is the end branch and the parse order only.
- No existing assertion was removed: r201's `assert_eq!(said, 1, ...)` stays, and r105's `(asked, health) == (1, 0)`
  stays.
- The red r300 fails for its stated reason on the fix-2 tree ("the reader ended and the reason that ended it was never
  said") and passes on fix 3.
- Mutants RM1..RM3 and PM1..PM8 are each killed by a named test.
- Whole targets: client lib 795 passed, tui_pty 201 passed, test_012_03 passed, glyph inventory 35 passed.
- Repeats: flake69 x10 (21 each) and the forced PTY test x10.
- Static and the bundle passed before both commits.

Evidence: `.hoh-dev/flake69/fix3-grok-final.txt` and the worktree's `.hoh-dev/self-tests/m4-flake69/fix3/`.

## After the record: FLAKE-79 (the rebase brought a test the proxy held)

The first pre-pr on the record commit (1f9eb0d84) failed one test:
- the test: tui_pty `m4t05_s5a::test_012_02_evidence_bound_binary_object_shows_metadata_and_zero_marker_bytes`;
- the text: 'the host did not become ready in 10 s'.

Pi's read-only triage (`.hoh-dev/flake79/facts.md`), verified by the lead at `m4t05_s5a/mod.rs:1116,1591,1743`, gave
the cause:
- Fix 1b's shared test Proxy holds every `GET /healthz` until a 403 or `release()`.
- test_012_02 came from main in the branch's rebase. It binds `Proxy::forward` before the client attaches and never
  releases it.
- So `client::ensure`'s two health probes each spent `WAIT = 10 s`, and `start()` ran with an expired deadline.

The failure was deterministic, not load. The lead first recorded it as unrelated to this branch; that was wrong.

The fix ('M4: FLAKE-79: the request-counting proxy holds nothing, ...', lead-written):
- `Proxy::forward` holds nothing.
- `Proxy::start`, the 403 fixture, keeps the hold.
- Both go through `Proxy::spawn(root, old, new, hold)`.

The lead's cells (`.hoh-dev/flake69/fl79-fix/`):
- red on the base binary: 30.63 s, the exact text;
- green: 6 of 6;
- the m4t05_s5a group: 9 passed;
- bundle 0, static 0.

Review (Pi; the fix is Claude-authored), `.hoh-dev/flake69/fl79-fix/review-pi-final.txt`:
- No critical/high.
- The chain is verified line by line.
- Every Proxy caller was checked, and the 403 test's hold is unchanged.
- No other test binds a holding proxy before attaching.
- Its cells, run by the lead under the PI CELLS RULE (`review-pi-evidence/slot-session.log`), were all as predicted:
  - head: the group 9 passed, test_012_02 x5, test_012_03_403;
  - M1 (forward holds again): test_012_02 fails in 30.63 s;
  - M3 (release is a no-op): test_012_03_403 fails;
  - M2 (start holds nothing): survives 5 of 5. This is pre-existing, FL79-R-101: the hold is a race guard, not a
    behaviour assertion. It is in the backlog.

Lows:
- FL79-R-100: the Proxy doc now says that only `start` arms the hold. Fixed in this commit.
- FL79-R-101: in the M4 backlog.
- FL79-R-102: in the M4 backlog. `client::ensure` sets its deadline before the lock wait. This is a product question
  outside this branch.

## Deferred, with reasons

| Item | Severity | Reason |
|---|---|---|
| FL69-R-203 | medium, pre-existing | Outside the reader; fix with a token request or the pid check in `client.rs`. In the M4 backlog. |
| FL69-R-205 | question | systemd's start limit under repeated looks; observable only on a host that fails at start. In the backlog. |

## Status

Merged as a flake fix; the M4 acceptance runs come later. Flake package A (FLAKE-70, 72..77) merges after this branch,
because both change `tui_pty.rs`.
