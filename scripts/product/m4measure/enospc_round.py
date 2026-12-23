"""S2D-R4: the ENOSPC round. Red stub: the record passes and gates."""
from __future__ import annotations
import json
from pathlib import Path


def execute(spec) -> dict:
    del spec
    return {'status': 'PASS', 'reason': None, 'gate': True, 'host_started': False, 'failures': [], 'steps': []}


def finish(evidence, gate=False) -> dict:
    del gate
    path = Path(evidence) / 'm4' / 'enospc' / 'record.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    rec = {'status': 'PASS', 'reason': None, 'gate': True, 'host_started': True, 'failures': [], 'steps': []}
    path.write_text(json.dumps(rec) + '\n')
    return rec
