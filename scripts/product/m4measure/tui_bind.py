"""Binding a TUI run's replay in the measure phase (M4-T10 S2-B r6 phase C; DC-T10S2B-OBS r6 A1.7, C12).

The chain, each link checked where it is used, each file of it a regular file with one name (tui_chain, Amendment 8 C16):
1. `m4/builds.json` (bound to this execution) names the measured `m4_measure` and its sha256. Its bytes are copied into a
   sealed memory file and hashed there: they are the ones named, or nothing runs.
2. That memory file, and no path, is executed (C17, R-1903): `replay --dir D` over the run's sealed files: D/replay.json. A
   report that stood there before is another replay's: it is removed first, as the replay itself would (C12.1), so what is
   there afterwards is this one's; a replay that never started has none (Amendment 9 C24, R-2055).
3. The report and the sealed files it was made from are copied to `m4/<name>/`, each copy with the digest the report names.
4. The copies are judged: the replay's verdict, its `sources` against the files (C12.2), its journal and `capture` against
   the sealed ones (R-1851), the primitive invariants (A1.2), the caps; and no refusal artifact stands in D (C12.3). Then
   `collect.subrecord` binds them: the record is exactly derive.replay_record of the report's sha256, the executed
   bytes' and the report's `sources`.
5. `derive.bound_replay` reads that report and holds links 1, 3 and 4's bindings again (C16), and tui_path.read_run builds
   the one sealed model from it alone (C15).

A run that fails any of it is bound as INVALID: a record made of `REASONS` and counts (C11), no copy of a sealed file, the
report beside it only when this replay ran and left an INVALID one (diagnostics alone).

S2-C's call, in measure.py after the driver has ended and before the path's teardown (phase C adds none there, Q13):

    tui_bind.bind_run(evidence, d, 'tui-<path>-<k>', deadline, say)

and, where the clauses are derived: `tui_path.read_run(evidence, 'tui-<path>-<k>')`, the model every converter takes.
"""
from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

import collect
import owned
import tui_chain
import tui_path
from deadline import Deadline
from derive import REPLAY, REPLAY_RECORD, measured, replay_record
from proc import sha256_file

# Why a run is bound as INVALID: the closed list. executable: the binary m4/builds.json names is not there as the one file
# it names; replay_time: the replay did not end within the deadline; replay_exit: it did not start, or exited non-zero (an
# INVALID replay, or none); proxy, driver: tui_path refuses that half of the report or its sealed files; refusal: D holds a
# refusal artifact; copy: a sealed file or the report is a link or no file, or a copy is not the file the report names.
REASONS = ('executable', 'replay_time', 'replay_exit', 'refusal', 'copy', 'proxy', 'driver')
SEALED = tuple(n for names in tui_chain.SEALED.values() for n in names)


def bind_run(evidence: Path, d: Path, name: str, deadline: Deadline, say=lambda text: None) -> dict:
    """The run in `d` (its driver and proxy ended) replayed by the measured m4_measure and bound as `name`: the record
    written (module docstring). One record per name and execution. `say` is told why a run is INVALID."""
    evidence, d = Path(evidence), Path(d)
    to = evidence / 'm4' / name
    if not collect.NAME.match(name) or to.exists():
        raise collect.CollectError(f'{name!r}: a bad name, or bound already: one record per run and execution')
    to.mkdir(parents=True)
    problems = {'proxy': 0, 'driver': 0}
    reason, code, executed, why = _replayed(evidence, d, deadline)
    reasons = [reason] if reason else []
    if why:
        say(f'{name}: {why}')
    markers = tui_chain.markers(d)
    if not reasons and markers:
        reasons.append('refusal')
        say(f'{name}: {", ".join(markers)}: the run is not whole')
    if not reasons:
        captures, why = _copied(d, to)
        if why:
            reasons.append('copy')
            say(f'{name}: {why}')
        else:
            record = replay_record(sha256_file(to / REPLAY), executed, captures)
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
    report = [to / REPLAY] if reasons == ['replay_exit'] and code and _diagnostics(d / REPLAY, to / REPLAY) else []
    record = {'gate': False, 'mode': 'component', 'schema': REPLAY_RECORD, 'valid': False, 'reasons': reasons,
              'replay_exit': code, 'problems': problems}
    collect.subrecord(evidence, name, record, report)
    say(f'{name}: the run is INVALID: {", ".join(reasons)}')
    return record


def _replayed(evidence: Path, d: Path, deadline: Deadline) -> tuple:
    """`d` replayed by the measured m4_measure: (the reason it is INVALID or None, its exit code or None, the sha256 of the
    bytes that ran or None, what to say or None). Nothing runs before the binary is the one named and every file of `d` that
    the replay reads, or the binding copies, is one the chain may hold."""
    try:
        built = measured(evidence)
        with tui_chain.image(built['path']) as (program, sha256):
            if sha256 != built['sha256']:
                raise tui_chain.Refused('the file at its path is not the m4_measure m4/builds.json names')
            linked = tui_chain.linked(d / name for name in (REPLAY, *SEALED))
            if linked:
                return 'copy', None, None, linked
            (d / REPLAY).unlink(missing_ok=True)
            code = owned.run([program, 'replay', '--dir', str(d)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, pass_fds=(int(Path(program).name),),
                             timeout=deadline.remaining()).returncode
            return 'replay_exit' if code != 0 else None, code, sha256, None
    except tui_chain.Refused as exc:
        return 'executable', None, None, str(exc)
    except subprocess.TimeoutExpired:
        return 'replay_time', None, None, None
    except OSError as exc:
        return 'replay_exit', None, None, f'the measured m4_measure did not start: {type(exc).__name__}'


def _copied(d: Path, to: Path) -> tuple[list, str | None]:
    """The report and each sealed file it names copied from `d` to `to`: (the report's `sources`, None), or why not: it
    names another file than a sealed one, `d` holds a sealed one it does not name (C12.2), or a copy is not the file it
    names."""
    try:
        data = tui_chain.read(d / REPLAY)
        captures = json.loads(data)['sources']
        if not all(set(s) == {'name', 'sha256'} and s['name'] in SEALED for s in captures):
            return [], 'sources: not a list of sealed files and their digests'
        unnamed = [n for n in SEALED if os.path.lexists(d / n) and all(s['name'] != n for s in captures)]
        if unnamed:
            return [], f'sources: {", ".join(unnamed)} is not named'
        (to / REPLAY).write_bytes(data)
        for source in captures:
            (to / source['name']).write_bytes(tui_chain.read(d / source['name']))
            if sha256_file(to / source['name']) != source['sha256']:
                return [], f'sources: {source["name"]} is not the file that was replayed'
    except tui_chain.Refused as exc:
        return [], f'sources: {exc}'
    except (OSError, ValueError, KeyError, TypeError) as exc:
        return [], f'sources: the report or a file it names is not read: {type(exc).__name__}'
    return captures, None


def _diagnostics(report: Path, to: Path) -> bool:
    """An INVALID report (diagnostics alone, C11) kept beside its record; any other report is not."""
    try:
        data = tui_chain.read(report)
        value = json.loads(data)
        halves = [value, *([value['driver']] if 'driver' in value else [])]
        if any(half['verdict']['valid'] is not False or 'journal' in half or 'capture' in half for half in halves):
            return False
    except (tui_chain.Refused, ValueError, KeyError, TypeError):
        return False
    to.write_bytes(data)
    return True
