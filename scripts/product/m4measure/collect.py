"""Per-subcase records and the EXIT collector of m4-measurements.json (CR-028 §5.1 M4A-1502; inventory §2.1 D-f).

Every subcase (busy, noise, cleanup, phases, ...) writes its own `$HOH_EVIDENCE_DIR/m4/<name>/record.json` with its
input, assertions, sub-results and the relative path and sha256 of each raw file it kept in the same check directory:
no two writers share a file. The collector merges them once into `$HOH_EVIDENCE_DIR/m4-measurements.json`, re-hashing
every file; a file outside the evidence directory, a changed digest or an existing merged file is refused (never
an import of another execution's results, never an overwrite).
"""
from __future__ import annotations
import json, os, re
from pathlib import Path
from proc import now, sha256_file, write_json

NAME = re.compile(r'^[a-z0-9][a-z0-9_.-]{0,63}$')


class CollectError(Exception):
    pass


def relative(evidence: Path, path: Path) -> str:
    ev, p = evidence.resolve(), Path(path).resolve()
    if os.path.islink(path) or not p.is_file():
        raise CollectError(f'{path} is not a regular file')
    try:
        return p.relative_to(ev).as_posix()
    except ValueError:
        raise CollectError(f'{path} is outside the evidence directory {ev}') from None


MODES = ('gate', 'component')


def check_mode(record) -> None:
    """Every subcase says whether it is gate evidence (M4A-2001): `gate` (bool) and `mode` (gate|component, matching)."""
    if not isinstance(record, dict) or not isinstance(record.get('gate'), bool) or record.get('mode') not in MODES \
            or record['gate'] != (record['mode'] == 'gate'):
        raise CollectError('a subcase record needs gate (true/false) and the matching mode (gate|component): '
                           f'{ {k: record.get(k) for k in ("gate", "mode")} if isinstance(record, dict) else record!r}')


def subrecord(evidence: Path, name: str, record: dict, raw: list[Path]) -> Path:
    if not NAME.match(name):
        raise CollectError(f'bad subcase name {name!r}')
    check_mode(record)
    files = [{'path': relative(evidence, f), 'sha256': sha256_file(f)} for f in raw]
    out = Path(evidence) / 'm4' / name / 'record.json'
    if out.exists():
        raise CollectError(f'{out} exists: one record per subcase and execution')
    write_json(out, {'subcase': name, 'at': now()['wall'], 'record': record, 'files': files})
    return out


def collect(evidence: Path) -> dict:
    evidence = Path(evidence)
    target = evidence / 'm4-measurements.json'
    if target.exists():
        raise CollectError(f'{target} exists: the collector runs once per execution')
    subcases = {}
    for rec_path in sorted((evidence / 'm4').glob('*/record.json')):
        rec = json.loads(rec_path.read_text())
        check_mode(rec.get('record'))
        for f in rec['files']:
            p = evidence / f['path']
            if relative(evidence, p) != f['path'] or sha256_file(p) != f['sha256']:
                raise CollectError(f'{f["path"]}: sha256 or path differs from its subrecord {rec_path}')
        rec['record_path'] = rec_path.relative_to(evidence).as_posix()
        rec['record_sha256'] = sha256_file(rec_path)
        subcases[rec['subcase']] = rec
    merged = {'schema_version': '0.1', 'collected': now()['wall'], 'subcases': subcases}
    write_json(target, merged)
    return merged
