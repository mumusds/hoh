# Review record: LEAK-S5H (a delegated Pi starts with pi-lens disabled)

## Lead summary

Why: 23 orphaned `hoh __host /tmp/hoh*/p` processes appeared during the M4-T07 S5h developer's Pi sessions. The
continuation session traced them to pi-lens, a Pi extension installed for this user: its turn-end test runner runs
`cargo test --no-fail-fast` in crates/hoh-app after every Pi turn that edits Rust, as a child of the Pi session,
outside the machine-wide test slot, and the attach tests it ran left their hosts behind. The lead stopped the hosts by
verified pid. Change (lead): tools/agent_task.py passes `--no-lens` to a delegated Pi when the Pi CLI's help offers
it (a Pi without the extension gets no unknown flag); red first in tests/bundle/test_tools.py.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Codex (quick review), NOLENS-100..129 | PASS; no findings |

Lead decisions:
- Passed. Until this merged, no new Pi session was started.
