# Review record: M4 FLAKE-86 and FLAKE-92, the interrupt test of adapter-live.sh

Test only: `tests/bundle/test_live_adapter.py`. Author: the lead (Claude). Reviewer: agy (Gemini).

**Failure.** `test_053_05_low11_fix1_i5_deadline_names_an_unreaped_member` failed on a busy machine in two ways: 1.51 to 1.55 s against 1.5 s (four times, the last one stopped a pre-pr), and once with an empty `lock.json`.

**Causes, both in the test.** The script waits up to 1.4 s for its group, as designed, and has to be over before the formal KILL. That KILL comes 2 s after TERM (`terminate_group`), but the test had a margin of its own of 0.1 s, which measured the machine's load. The helper wrote `lock.json` in place while another process waited for it to appear.

**Now.** The limit stays 1.5 s for every signalled run. Every run is judged whole; only its time may be measured again, in a fresh directory, at most five times in all: every wait of the script ends at a time on the clock and load only adds to it, so a wrong bound is late in all five. The deadline test also looks at the time of the KILL (0.9 s and one look). The two tests that hold back a reap hold it 0.15 s instead of 0.3 s, which leaves 0.3 s for a busy machine. The formal mode uses `run_check`'s own `CHILD_GRACE`. `lock.json` and `done` are renamed into place, `lock.json` while the lock is held. Limit: a script that is late in some runs only is not seen; main's test met it by chance only. Cells: `.hoh-dev/flake86/round3/`.

## Round 1 (agy, e1d94d1a3): FAIL

The first fix read the limit from `terminate_group`'s default (2.0 s) and matched the script's two bounds in its text.

- FLK86-R-100, high: six wrong bounds of the script between 1.5 and 2.0 s passed, and a line that is never run satisfied the match. Fixed: both are gone, see above.
- FLK86-R-101, medium: 2.0 s is no formal runner's grace (`run_check` 15 s, the product 5 s). Fixed.
- FLK86-R-102, medium: the first fix wrote the lock record after the lock was released. Fixed.
- FLK86-R-103, medium: the delayed reap leaves about 0.2 s for a busy machine. Fixed: 0.15 s.
- FLK86-R-104, low: `done` was written in place. Fixed; the other files are followed by `ready`.
- FLK86-R-105, low: two clocks compared at 1.4 s. The lower limit is 1.3 s.

## Round 2 (agy, 61dfe69d0)

R-100 to R-105 closed. The second version set a late run aside without looking at it.

- FLK86-R-150, high: a run that was late lost its other failures too (a wrong exit status, a freed lock, a process left behind, a hang). Fixed: every run is judged whole.
- FLK86-R-151, medium: a script whose KILL came at 1.08 s passed more often than before. Fixed: the KILL's time is judged, and the reap tests are not repeated. A drain that polls every 0.48 s is late in some runs only: the limit above.
- FLK86-R-152, medium: after a hang the formal helper was still at work. Fixed: it is joined after the KILL and must have ended.
- FLK86-R-153, low: fixed where it was one line; `facts.json` and `member.json` are followed by `ready`.

## Round 3 (agy, the working tree of the third version): PASS

R-150, R-151 and R-153 closed. No critical or high.

- FLK86-R-200, medium (the rest of R-152): a script that hangs in a child of its own left that child running, so the formal helper went on for up to 15 s and hid the right message. Fixed by the lead: the fixture ends the script's whole group before it reaps the script. A hang now fails in 6 s with the right message instead of 11 s with a wrong one (`round3/once-hang-formal.log`, `round4/once-hang-formal.log`).
- FLK86-R-201, low: backlog. A machine that delays the KILL by 0.16 s in five runs one after the other fails the deadline test; a wall clock set forward by more than 0.1 s does too.

Reports: `.hoh-dev/flake86/`.
