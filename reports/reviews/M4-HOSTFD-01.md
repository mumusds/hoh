# Review record: HOSTFD-01 (the host keeps descriptors it did not open; DC-HOSTFD01)

## What

HOSTFD-01 (medium, product, found 2026-12-17) came from a process incident: 34 leaked `hoh __host` processes kept the
test slot's flock descriptor for 79 minutes (`.hoh-dev/evidence/slot-leak-20261217/`). The client starts the host with
std::process::Command, so every non-CLOEXEC descriptor >= 3 the client inherited (a flock(1) lock, a shell's extra pipe)
stayed open in `hoh __host` for the host's whole life, and in every agent the host started.

The lead's design DC-HOSTFD01 (`.hoh-dev/m4-preqa/hostfd/dc-hostfd01.md`, rules H1-H6):
- H1: in main(), as the first statement for `__host` (before `hold_installation` and anything else that opens a
  descriptor), the process reads /proc/self/fd, drops the listing, and closes every listed descriptor >= 3 with
  `nix::unistd::close` (safe; nix 0.31.3 is already pinned; no unsafe, no new dependency or feature).
- H2: no Rust object owns a descriptor >= 3 at that point (no static initializer or global constructor opens one).
- H3: the host never fails to start because of this; a listing failure or a close error other than the listing's own
  EBADF is one line in host.log after ready, never on stderr before ready.
- H4: red first (lock, pipe, installation lock, H3 through an LD_PRELOAD close fault), two mutants killed.

Commits (in order):
- 'M4: hostfd01 red: a shell's lock and pipe stay open in the host a client started, and nothing says so (HOSTFD-01; DC-HOSTFD01) (REQ-036)'
- 'M4: hostfd01: the host closes every descriptor from 3 up it inherited before it opens one, and logs what it could not close (HOSTFD-01; DC-HOSTFD01) (REQ-036)'
- this record, with the ADR-021 startup-order note and docs/24 6.15.

Authors:
- The fix: a fresh Claude session.
- Design and rulings: the lead (Claude).
- Reviewers: agy and Grok, never Claude.

## Round 1 (two complementary reviewers, at e14008ead on main 52d157fca)

| Half, reviewer, ids | Verdict |
|---|---|
| A: the product change (H1-H3, all `__host` entry paths, H2's pre-main audit), agy, HOSTFD-R-100..149 | PASS. Low R-100. |
| B: the tests and every host-starting target, Grok, HOSTFD-R-150..199 | PASS. Low R-150. |

Half A (agy), evidence `.hoh-dev/m4-preqa/hostfd/review1-a-agy-evidence/`:
- Every path into `__host` (direct client spawn, `systemd-run --user --scope`, `hoh-host@.service`, install.sh, the
  test spawns); none passes LISTEN_FDS, NOTIFY_SOCKET or another descriptor >= 3 on purpose.
- H2 on the built binary: `.init_array` holds only std's ARGV init and frame_dummy; a standalone std probe opened no
  descriptor >= 3 in four stdio cases; nix's `close` read from its installed source.
- H3's EINTR case run through an LD_PRELOAD shim: the host started, its starter's stderr stayed empty, host.log held
  one line.
- Whole targets on the head: hostfd01 4, host 57, host_stop 22, install 92, service 40; no host left behind.
- Mutants: the close moved after `StderrLog::start` (killed by the installation-lock test) and the range cut at fd 8
  (killed by the lock test).

Half B (Grok), evidence `.hoh-dev/m4-preqa/hostfd/review1-b-grok-evidence/`:
- The four tests' oracles never read the product's own list of closed descriptors (a real shell flock and an
  exclusive non-blocking flock; a pipe's EOF within a bound counted from host.json; the host's own `.lock`; H3 through
  LD_PRELOAD with the inherited file still linked and the host alive).
- Reds on the red tree: lock, pipe and H3 fail for their reasons; the installation-lock test passes as H4(c) says.
- Mutants M1 (close from 4 up), M2 (after hold_installation), O1 (every EBADF ignored), O2 (fd 9 not closed): each
  killed by a named test.
- Other host-starting targets, whole: attach 55, db_faults 22 (5 privileged ignored), client_script 6, tui_pty 215,
  product 128; no host left at exit.

Lead ruling on the developer's question: a leaked host no longer holds the `m4measure shared` lock; the formal
measurement lists `__host` processes before and after on its own (Grok's D-1 note agrees).

## Deferred (low backlog, `.hoh-dev/m4-low-backlog-lead.md`)

- HOSTFD-R-100: the listing's own EBADF is recognised by position (the first EBADF), not by its descriptor number.
- HOSTFD-R-150: the test environment's drop sends SIGKILL and returns without waiting for the host to be gone.

## Result

Round 1 passed with no critical, high or medium finding. Merge after the bundle, pre-pr and green CI. REQ-036's formal
acceptance stays with its owning task's checks; M5-T01 writes "a daemon keeps no descriptor it did not open" into the
host lifecycle checks (docs/24 6.15).
