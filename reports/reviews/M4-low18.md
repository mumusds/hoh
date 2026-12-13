# Review record: M4 low package 18 (P-A10b-1, P-A10b-2: the m4measure R1/C5 lows and the strace audit's birth order)

## Lead summary

Package P-A10b-1 and P-A10b-2 of the M4 low backlog (13 rows): M4T03R1-004..009 and -105..107, C5FIX3-R-400/451,
C5FIX4-R1..R5, C5FIX-358/359/361, LEAK-T502-CGROUP, and the medium M4L3-200 (the strace connect audit copied the
parent's fd table at its fork/clone return line, which strace 6.19 usually prints after the child's first syscalls, so
the child's own dup2/execve/close were overwritten). Slice: `scripts/product/m4measure/**`, `scripts/product/cargo-tests.sh`,
`crates/hoh-app/tests/template_deployment/mod.rs`, `tests/bundle/test_m4measure.py`, `tests/bundle/test_m4measure_guard.py`,
`docs/adr/ADR-042.md`. Test and measurement tooling only; no product code. REQ-064, REQ-029.

Branch `task/M4-low18` from main "M4: FLAKE-41 review record (REQ-062)"; rebased by the lead onto main "M4-T10: S2-A
review record (REQ-064)" before round 2 (9/9 '=') and onto main "M4: FLAKE-49 review record (REQ-064)" before round 3
(11/11 '=').

| Round | Reviewers, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Pi (half A: deletion, T502), LOW18-R-100..149; Codex gpt-6.3-astra (half B: audit, marker, EXIT), LOW18-R-150..199 | the package (7 commits) | FAIL: critical R-150; high R-151..R-157; medium R-100, R-101, R-158; lows R-102, R-159, R-160 |
| 2 | Pi (half A), LOW18-R-200..249; agy gemini-4-neon-high (half B), LOW18-R-250..299 | fix 1 (2 commits) | FAIL: high R-200; medium R-201, R-250; lows R-251, R-252 |
| 3 | Pi (half A), LOW18-R-300..349; agy (half B), LOW18-R-350..399 | fix 2 (2 commits) | PASS, no findings |

Authors: the package by Claude; fix 1 by Grok (it adopted the red `birth_order` tests Codex had started before its
provider's content filter stopped it); fix 2 by Grok. Two complementary reviewers in every round (file deletion and
process lifetime); from round 2 on neither is an author.

## Round 1: FAIL

- LOW18-R-150 (critical): a registered root inside the checkout was removable (`root_refusal` let every checkout
  subdirectory but `checkout` itself through; the protected set was read at hello, before `run_check.py` set the
  evidence dir), so `.hoh-dev/` or `crates/` could be deleted.
- LOW18-R-151 (high): the root row kept only a path; a directory swapped in after registration was removed and the
  original kept with a success proof.
- LOW18-R-152, R-153 (high): the audit's birth record was not bound to its creating call (a reused pid inherited a
  later creation) and a child whose first line was a signal skipped `first_line`.
- LOW18-R-154, R-155 (high) and R-100 (medium, Pi): the T502 failure test did not prove its cleanup object existed,
  and the spinner's identity was written only after the move.
- LOW18-R-156, R-157 (high): two unwrapped starters racing for the marker could join each other's execution; the EXIT
  trap collected under an old identity after a refused start.
- LOW18-R-158 (medium): a legacy manifest without `protected_paths` got an empty protected set.
- LOW18-R-101 (medium), R-102, R-159, R-160 (low): stop-time and cleanup-gate assertions, sibling-prefix/symlink/'..'
  cases, the serve-loop span on the failure path.

Lead design correction DC-LOW18-ROOTS (`.hoh-dev/m4-low18/lead-decisions.md`): a root is removable only strictly
inside an allow-listed scratch parent (deny by default), never on, holding or inside a protected path, and only while
its (st_dev, st_ino) recorded at registration still match; removal is fd-relative under O_DIRECTORY|O_NOFOLLOW; a
mismatch, a missing identity, a mount boundary or a legacy manifest keeps the root and reports the cleanup as not
proven. All other findings fixed in fix 1.

## Fix 1 (Grok) and round 2: FAIL

Fix 1 adopted the allow-list (`DISK_PARENT` direct children `m4-release-*`/`m4spec-*` plus `m4t03-r1-integ-*`, with the
call-site evidence), the identity checks, the birth window, the T502 identity-before-move and the refused-start rules.
Round 2 confirmed DC-LOW18-ROOTS, the identity cases and T502, re-injected the four round-1 mutants (caught), and found:
- LOW18-R-200 (high): `_rm_fd` chmod'ed a symlink entry with `follow_symlinks=False`, which raises ValueError (the lead
  reproduced it on Python 3.14.4), aborting removal of a root that holds a symlink.
- LOW18-R-201 (medium): a 0o500 subdirectory was entered before its permission was restored.
- LOW18-R-250 (medium): `FdTables::inherit` also retained fds for a shared (CLONE_FILES) table: a false reject of a
  valid connect under thread interleaving.
- LOW18-R-251, R-252 (low, cheap tests): `root_refusal` called directly; a signal-before-unfinished-line vector.

## Fix 2 (Grok) and round 3: PASS

Fix 2: no chmod of non-directories, fchmod before descent (a failed fchmod -> not proven, root kept), retain only in the
copied-table branch, the two tests. Round 3 half A (Pi) verified symlinks, fifo, socket and hard-link children (nothing
outside the root changed), nested 0o500/0o000 directories, the narrow guard entry, the round-2 identity regressions, 5/5
mutants killed. Half B (agy) verified the shared-table retain with 24 close/open/dup/unshare/execve/fork interleavings
plus the 25 earlier vectors, `signal_before_unfinished_line`, `root_refusal`'s direct tests (all resolve->absolute
mutants killed) and that no assertion was loosened; 5 Rust and 5 Python mutants killed (one equivalent, covered by
existing tests).

## Lead decisions

- Round 3 passes (no critical, high, medium or low).
- Items the package reported as needing a decision go to the M4 low backlog: M4T03R1-009's remainder (taking the
  group-unit systemctl call off the guardian's serve loop changes the guardian protocol; the span is now recorded),
  M4T03R1-007 (a) and (b) (outside this package's files), M4T03R1-105 (ADR-042 names no status for an executed untimed
  phase), C5FIX-361 (one /proc listing per sample).
- Not applicable or already covered, with the developer's evidence: C5FIX4-R1..R5, C5FIX-358/359.

## Verification (self-test, not acceptance; no live agent started)

- Package (Claude): red and green per item, whole `test_m4measure` 566 OK, `deployment` 22 passed, the bundle 1717 OK.
- Fix 1 (Grok): bundle 1727 OK, `test_m4measure` 576, guard 34, `deployment` 36 + 3 ignored. Fix 2 (Grok): bundle OK,
  `test_m4measure` 584, guard 34; mutants killed.
- Reviews: `.hoh-dev/m4-low18/{review-a-pi,review-b-codex,rereview-a-pi,rereview-b-agy,rereview3-a-pi,rereview3-b-agy}-evidence/`;
  developer logs `.hoh-dev/self-tests/m4-low18/` of the worktree (moved to `.hoh-dev/worktree-evidence/m4-low18/` after
  the merge).
- Record commit: bundle and pre-pr, see the PR.

## Commits (cite by subject)

- M4: low18 red: the strace audit keeps a child's own calls made before its parent's return line (M4L3-200) (REQ-029)
- M4: low18 M4L3-200: the strace audit takes a child's fd table at its first line and its parent's return line never
  overwrites it (REQ-029)
- M4: low18 red: group fixed at first registration, teardown worker errors, protected roots, stop times, unwrapped
  begin, t502 sibling cleanup; coverage for p95 boundary, frozen-verdict note, reread guard, 65-hex digest,
  PHASE_TIMEOUT_EARLIER dispatch (M4T03R1-004..008/106/107, C5FIX3-R-400/451, LEAK-T502-CGROUP) (REQ-064)
- M4: low18 M4T03R1-004/005/006/008/106, LEAK-T502-CGROUP: a row keeps its first registration's group, a teardown
  worker error is recorded at once, no root on a protected path is registered or removed, process and cgroup stop
  times, an unwrapped start refuses an old marker, the t502 case removes its sibling cgroup on every path (REQ-064)
- M4: low18 red: a registration records the serve loop's span it took (M4T03R1-009) (REQ-064)
- M4: low18 M4T03R1-009: the register line records the serve loop's span in the registration, so a sampling gap a slow
  manager answer caused is matched to it (REQ-064)
- M4: low18 M4T03R1-006: the R23c group-teardown fixture built without __init__ carries the empty protected_paths
  __init__ sets, so its root removal reaches the protection check (REQ-064)
- M4: low18 fix1 red: scratch roots, birth window, refused start and exit identity (LOW18-R-150..R-160) (REQ-064)
- M4: low18 fix1 R-150..R-160: allow-listed roots, birth window, cleanup identity and a refused start (REQ-064, REQ-029)
- M4: low18 fix2 red: symlink unlink, readonly descent, shared-table birth (LOW18-R-200, R-201, R-250..252) (REQ-064)
- M4: low18 fix2: do not chmod non-directories, fchmod before descent, retain only copied tables (REQ-064, REQ-029)
- M4: low18 review record (REQ-064, REQ-029)
