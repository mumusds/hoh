"""Binding a TUI run's replay in the measure phase (M4-T10 S2-B r6 phase C; DC-T10S2B-OBS r6 A1.7, C12).

The chain, each link checked where it is used:
1. `m4/builds.json` (bound to this execution) names the measured `m4_measure` and its sha256; the file at that path has it.
2. That binary, and no other, runs `replay --dir D` over the run's sealed files: D/replay.json.
3. The report and the sealed files it was made from are copied to `m4/<name>/`, each copy with the digest the report names.
4. The copies are judged: the replay's verdict, its `sources` against the files (C12.2), its journal and `capture` against
   the sealed ones (R-1851), the primitive invariants (A1.2), the caps; and no refusal artifact stands in D (C12.3). Then
   `collect.subrecord` binds them: the record is exactly derive.replay_record of the report's sha256, the measured
   executable's and the report's `sources`.
5. `derive.bound_replay` reads that report, and tui_path.read_run builds the model from it alone.

A run that fails any of it is bound as INVALID: a record made of `REASONS` and counts (C11), no copy of a sealed file, the
report beside it only when it is itself an INVALID one (diagnostics alone).

S2-C's call, in measure.py after the driver has ended and before the path's teardown (phase C adds none there, Q13):

    tui_bind.bind_run(evidence, d, 'tui-<path>-<k>', deadline, say)

and, where the clauses are derived: `tui_path.read_run(evidence, 'tui-<path>-<k>')`, the model every converter takes.
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import collect
import owned
import tui_path
from deadline import Deadline
from derive import REPLAY, REPLAY_RECORD, replay_record
from proc import sha256_file

# Why a run is bound as INVALID: the closed list. executable: the binary is not the one m4/builds.json names; replay_time:
# the replay did not end within the deadline; replay_exit: it exited non-zero (an INVALID replay, or none); proxy, driver:
# tui_path refuses that half of the report or its sealed files; refusal: D holds a refusal artifact; copy: a copy is not
# the file the report names.
REASONS = ('executable', 'replay_time', 'replay_exit', 'refusal', 'copy', 'proxy', 'driver')
SEALED = tuple(n for names in tui_path.SEALED.values() for n in names)


def bind_run(evidence: Path, d: Path, name: str, deadline: Deadline, say=lambda text: None) -> dict:
    """The run in `d` (its driver and proxy ended) replayed by the measured m4_measure and bound as `name`: the record
    written (module docstring). One record per name and execution. `say` is told why a run is INVALID."""
    evidence, d = Path(evidence), Path(d)
    built = collect.read_bound(evidence, evidence / 'm4/builds.json')['builds']['candidate']['binaries']['m4_measure']
    to = evidence / 'm4' / name
    if not collect.NAME.match(name) or to.exists():
        raise collect.CollectError(f'{name!r}: a bad name, or bound already: one record per run and execution')
    to.mkdir(parents=True)
    reasons, problems, code = [], {'proxy': 0, 'driver': 0}, None
    if sha256_file(Path(built['path'])) != built['sha256']:
        reasons.append('executable')
    else:
        try:
            code = owned.run([built['path'], 'replay', '--dir', str(d)], stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                             timeout=deadline.remaining()).returncode
            reasons += ['replay_exit'] if code != 0 else []
        except subprocess.TimeoutExpired:
            reasons.append('replay_time')
    markers = [marker for marker in tui_path.REFUSALS if os.path.lexists(d / marker)]
    if not reasons and markers:
        reasons.append('refusal')
        say(f'{name}: {", ".join(markers)}: the run is not whole')
    if not reasons:
        captures, why = _copied(d, to)
        if why:
            reasons.append('copy')
            say(f'{name}: {why}')
        else:
            record = replay_record(sha256_file(to / REPLAY), built['sha256'], captures)
            for half, read in (('proxy', tui_path.read_proxy), ('driver', tui_path.read_driver)):
                found = read(to)[1]
                problems[half] = len(found)
                if found:
                    reasons.append(half)
                    say(f'{name}: {half}: ' + '; '.join(found[:5])[:2000])
            if not reasons:
                collect.subrecord(evidence, name, record, [to / REPLAY, *(to / s['name'] for s in captures)])
                return record
    for path in [to / n for n in (REPLAY, *SEALED)]:
        path.unlink(missing_ok=True)
    report = [to / REPLAY] if reasons == ['replay_exit'] and _diagnostics(d / REPLAY, to / REPLAY) else []
    record = {'gate': False, 'mode': 'component', 'schema': REPLAY_RECORD, 'valid': False, 'reasons': reasons,
              'replay_exit': code, 'problems': problems}
    collect.subrecord(evidence, name, record, report)
    say(f'{name}: the run is INVALID: {", ".join(reasons)}')
    return record


def _copied(d: Path, to: Path) -> tuple[list, str | None]:
    """The report and each sealed file it names copied from `d` to `to`: (the report's `sources`, None), or why not: it
    names another file than a sealed one, `d` holds a sealed one it does not name (C12.2), or a copy is not the file it
    names."""
    try:
        data = (d / REPLAY).read_bytes()
        captures = json.loads(data)['sources']
        if not all(set(s) == {'name', 'sha256'} and s['name'] in SEALED for s in captures):
            return [], 'sources: not a list of sealed files and their digests'
        unnamed = [n for n in SEALED if os.path.lexists(d / n) and all(s['name'] != n for s in captures)]
        if unnamed:
            return [], f'sources: {", ".join(unnamed)} is not named'
        (to / REPLAY).write_bytes(data)
        for source in captures:
            shutil.copyfile(d / source['name'], to / source['name'])
            if sha256_file(to / source['name']) != source['sha256']:
                return [], f'sources: {source["name"]} is not the file that was replayed'
    except (OSError, ValueError, KeyError, TypeError) as exc:
        return [], f'sources: the report or a file it names is not read: {type(exc).__name__}'
    return captures, None


def _diagnostics(report: Path, to: Path) -> bool:
    """An INVALID report (diagnostics alone, C11) kept beside its record; any other report is not."""
    try:
        data = report.read_bytes()
        value = json.loads(data)
        halves = [value, *([value['driver']] if 'driver' in value else [])]
        if any(half['verdict']['valid'] is not False or 'journal' in half or 'capture' in half for half in halves):
            return False
    except (OSError, ValueError, KeyError, TypeError):
        return False
    to.write_bytes(data)
    return True
