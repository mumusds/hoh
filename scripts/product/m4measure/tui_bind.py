"""The red commit's stub: a TUI run's report taken as it stands, by whatever binary, bound to nothing (the old behaviour)."""
from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

import collect
import owned
import tui_path
from deadline import Deadline
from derive import REPLAY, replay_record

REASONS = ()
SEALED = tuple(n for names in tui_path.SEALED.values() for n in names)


def bind_run(evidence, d, name, deadline, say=lambda text: None) -> dict:
    evidence, d = Path(evidence), Path(d)
    built = collect.read_bound(evidence, evidence / 'm4/builds.json')['builds']['candidate']['binaries']['m4_measure']
    end = Deadline.after(600)
    owned.run([built['path'], 'replay', '--dir', str(d)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
              stderr=subprocess.DEVNULL, timeout=end.remaining())
    to = evidence / 'm4' / name
    to.mkdir(parents=True, exist_ok=True)
    files = [n for n in (REPLAY, *SEALED) if (d / n).exists()]
    for n in files:
        shutil.copyfile(d / n, to / n)
    record = replay_record(None, None, None)
    collect.subrecord(evidence, name, record, [to / n for n in files])
    return record
