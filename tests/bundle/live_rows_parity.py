#!/usr/bin/env python3
"""DC-S2C-ROWS rev 2 (4): the Python side of the rows' parity. Run by the Rust test
crates/hoh-app/tests/public_streams_live/parity.rs (never by unittest discovery: the name is not test_*.py):

    live_rows_parity.py <dir>

<dir> holds the case files the Rust test wrote with the live driver's own serialisation: {name, verdict, expect:
[{succeeded, status, row}], e2e: null | {missing}}. Each verdict goes through adapter_live.publicstreams_row with each
succeeded set; an e2e case also runs adapter-live.sh end to end through test_live_adapter's harness and must give
TEST-014-05 SKIPPED (BLOCKED) and exit 3: with `missing` an agent, that agent's own scenario BLOCKED and every other
*_live scenario PASS; with `missing` null, every login present and every other row PASS (so exit 3 is TEST-014-05's). Prints one line per check and `checked <n>`; exits 1 on any mismatch. No agent runs and no environment value is
printed."""
from __future__ import annotations
import json, re, sys, unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent / 'scripts/product'))
sys.path.insert(0, str(HERE))
import adapter_live  # noqa: E402


def row_of(status: str, detail: str) -> str:
    """The deciding row of a publicstreams_row result: `pass`, or the `(x)` the detail starts with."""
    if status == 'PASS':
        return 'pass'
    m = re.match(r'\(([a-g])\) ', detail)
    return m.group(1) if m else f'unlabelled: {detail}'


def e2e(verdict: dict, missing: str | None) -> tuple[str, int, str]:
    """adapter-live.sh with `verdict` as the publicstreams scenario's: `missing`'s login missing everywhere, or (None)
    every login present and every other scenario PASS; then every row but TEST-014-05 must be PASS."""
    import test_live_adapter as t
    if missing not in ('claude', None):
        raise SystemExit(f'the end-to-end run supports a missing claude login or none, not {missing}')
    out = {}

    class Run(t.Harness):
        def runTest(self):
            ok = lambda a: {'status': 'PASS', 'detail': 'fake', 'sessions': [t.session(a, f'native-{a}-1')]}
            if missing is None:
                doctor, files = self.doctor()
                p, results, _ = self.run_script(
                    verdicts={'claude': ok('claude'), 'codex': ok('codex'), 'pi': ok('pi'), 'doctor': doctor,
                              'steer': ok('codex'), 'qa': t.passed(), 'commander': ok('codex'),
                              'publicstreams': verdict},
                    files=files)
                out['row'] = results['TEST-014-05']
                out['rc'] = p.returncode
                out['others'] = sorted(f"{k}={r['status']}" for k, r in results.items()
                                       if k != 'TEST-014-05' and r['status'] != 'PASS')
                return
            blocked = {'status': 'BLOCKED', 'detail': f'{missing} missing', 'sessions': []}
            doctor, files = self.doctor(
                changes={('live', missing): {'auth_check': 'missing', 'live': {
                    'state': 'FAILED', 'failure_reason': 'BLOCKED_AUTH', 'native_session_id': None,
                    'stored': {'state': 'FAILED'}}}},
                status='PASS', live_exit=3, logs={missing: t.claude_frames()})
            p, results, _ = self.run_script(
                verdicts={'claude': blocked, 'codex': ok('codex'), 'pi': ok('pi'), 'doctor': doctor,
                          'steer': blocked, 'qa': blocked, 'commander': ok('codex'), 'publicstreams': verdict},
                files=files, status={'claude': 'echo \'{"loggedIn": false}\''})
            out['row'] = results['TEST-014-05']
            out['rc'] = p.returncode

    result = unittest.TextTestRunner(stream=sys.stderr, verbosity=0).run(Run())
    if not result.wasSuccessful():
        return 'harness error', -1, ''
    if out.get('others'):
        return 'other rows not PASS', out['rc'], ', '.join(out['others'])
    return out['row']['status'], out['rc'], out['row'].get('detail', '')


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print('usage: live_rows_parity.py <dir>', file=sys.stderr)
        return 2
    files = sorted(Path(argv[1]).glob('*.json'))
    if not files:
        print(f'no case file in {argv[1]}', file=sys.stderr)
        return 1
    checked, bad = 0, 0
    for path in files:
        case = json.loads(path.read_text(encoding='utf-8'))
        for want in case['expect']:
            status, detail = adapter_live.publicstreams_row(case['verdict'], set(want['succeeded']))
            got = (status, row_of(status, detail))
            checked += 1
            if got != (want['status'], want['row']):
                bad += 1
                print(f"MISMATCH {case['name']} succeeded={sorted(want['succeeded'])}: want "
                      f"{want['status']} ({want['row']}), got {got[0]} ({got[1]}): {detail}")
            else:
                print(f"ok {case['name']} succeeded={sorted(want['succeeded'])}: {status} ({got[1]})")
        if case.get('e2e'):
            status, rc, detail = e2e(case['verdict'], case['e2e']['missing'])
            checked += 1
            if (status, rc) != ('SKIPPED', 3):
                bad += 1
                print(f"MISMATCH {case['name']} end to end: want SKIPPED and exit 3, got {status} and exit {rc}: {detail}")
            else:
                print(f"ok {case['name']} end to end: TEST-014-05 {status}, exit {rc}")
    print(f'checked {checked}')
    return 1 if bad else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
