"""TEST-015-03 release self-test only: the paste RSS round alone, as a component run on a release build. Scripted product
fixtures, never a live agent; its record is a component's, so it can never give a gate row.

    python3 crates/hoh-app/tests/m4t07_s5b/release_paste.py <hoh> <m4_measure> <new evidence directory>
"""
import json
import os
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / 'scripts/product/m4measure'))
import collect
import owned
import paste_round
import private
from fixture import disk

hoh, exe, evidence = (Path(a).absolute() for a in sys.argv[1:4])
for name in ('HOH_M4_EXEC_ID', 'HOH_M4_LOCKS', 'HOH_M4_STARTED_MONO'):
    os.environ.pop(name, None)
evidence.mkdir()
run = collect.begin(evidence)
root = Path(tempfile.mkdtemp(prefix='t07s5b-', dir=disk.DISK_PARENT))
start = time.monotonic()
p = private.Private(root, run['exec_id'], register=[].append)
try:
    p.start()
    p.start_slice()
    ready = time.monotonic()
    with owned.Owned('release-paste') as ledger:
        rec = paste_round.run(evidence, p, hoh, exe, root / 'unused', ledger, print)
    ended = time.monotonic()
    collect.paste_record(evidence, rec, ledger.rows())
finally:
    assert p.close()['ok'], 'private manager cleanup'
    root.rmdir()
sub = json.loads((evidence / 'm4' / paste_round.ROUND / 'record.json').read_text())
brief = {k: rec.get(k) for k in ('status', 'reason', 'step', 'decision', 'driver_exit')}
brief.update(round_seconds=round(ended - ready, 2), tui_exit=rec.get('tui_exit'),
             stages={k: round((v - rec['stages']['began']) / 1e9, 2) for k, v in rec['stages'].items()},
             with_manager_seconds=round(time.monotonic() - start, 2),
             collector=paste_round.validate(evidence, sub, require_gate=False))
print(json.dumps(brief, indent=1), flush=True)
try:
    paste_round.validate(evidence, sub)
except collect.CollectError as exc:
    print(f'as gate evidence: refused: {exc}')
else:
    raise AssertionError('a component passed as gate evidence')
assert owned.all_ended(ledger.rows()) and brief['collector']['status'] == 'PASS'
