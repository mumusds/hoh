# Review record: M4-T06, the Timeline's range filter in the terminal (REQ-013)

Component work for AC-013-01; it accepts no AC. CR-028 (F13) asks for the range in the screen as well as in the host's list; the clause audit found it missing in the terminal (J2), and the owner chose on 2026-12-30 to build it, not to take the clause away. `g` in the Timeline opens a small dialog with after_seq, before_seq and watermark, `G` clears it. The host filters: the terminal sends the three numbers and shows what it is given. Without a range the list is the whole one, as before.

## Parts
| Part | Written by | Checked by | Result |
|---|---|---|---|
| The filter, its tests against the real host and the key traversal | Codex | lead, then agy | lead found one defect (LEAD-1), fixed red first; round 1 FAIL |
| Fix of round 1 | lead (Claude) | agy, fix diff only | round 2 PASS, no critical or high |
| Fix of round 2's medium | lead (Claude) | lead, red first | closed; by docs/19 no further round |

## Findings
LEAD-1 (before round 1): the answer that refused a range ended the read it stood for; a level chosen meanwhile was never read and an owed refresh was lost.

Round 1: T06RNG-R-100 (high): whether a page's own seq stands for a side of the range was kept beside the page and went out of step with it, so that a turn after a reload or a lost answer sent before_seq twice (the host answers 400) or left the user's bound out. The page itself says it now. T06RNG-R-101 (medium): a lost connection was taken for a refusal. T06RNG-R-102 (medium): two assertions were missing. All three CLOSED in round 2, with the reviewer's two failing sequences and a walk over four pages both ways on a real host. One of the new tests tries 625 orders of five steps on two ranges against a model of the host's rules.

Round 2: T06RNG-R-150 (medium): a host that came back with another token answers 403, and that was taken for a refusal of the range as well. Only HTTP 400 is one now. T06RNG-R-151 (low): while a range waits to be asked for again, the dialog shows the one in force; backlog. A low note of round 1 (at 40 columns, numbers of ten digits or more lose the tail of the head line): backlog.

Evidence: `.hoh-dev/m4t06/range/` (dc-range.md, briefs, finals, evidence directories, lead-fix1, lead-fix2b, lead-fix3).
