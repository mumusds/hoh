"""S2D-R1..R3, R9: the ENOSPC clone facility and the judges over its facts.

Red stubs: each judge accepts the facts, and validation reports SKIPPED. The tests assert the opposite.
"""
from __future__ import annotations

SEGMENT_BYTES = 8_388_608
SEGMENTS = 5
MIN_FREE = 32 << 20
CLONE_STEPS = ('rebind', 'integrity', 'outbox', 'first_ready', 'index', 'client', 'stop', 'readback')
PHASE_STEPS = ('install', 'integrity', 'readback')


class FacilityMissing(Exception):
    code = 'FACILITY_MISSING'


def _pass() -> dict:
    return {'status': 'PASS', 'reason': None, 'failures': []}


def validate(record, *, mountinfo=None, owner_uid=None) -> dict:
    del record, mountinfo, owner_uid
    return {'status': 'SKIPPED'}


def fill_leaving(path, leave_bytes, *, recorded_mount, name='t10s2d1-filler-leaving.bin') -> dict:
    del leave_bytes, recorded_mount
    from pathlib import Path
    target = Path(path) / name
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(b'x')
    return {'status': 'PASS', 'path': str(target)}


def fill_to_enospc(path, *, recorded_mount, name='t10s2d1-filler-enospc.bin') -> dict:
    return fill_leaving(path, 0, recorded_mount=recorded_mount, name=name)


def copy_under(source, dest, recorded_mount) -> dict:
    del recorded_mount
    import shutil
    from pathlib import Path
    shutil.copytree(source, dest)
    return {'status': 'PASS', 'dest': str(Path(dest))}


def prove_empty(mount) -> dict:
    return {'empty': True, 'entries': [], 'mount': str(mount)}


def seed_logs(log_dir, *, segment=SEGMENT_BYTES) -> dict:
    del log_dir, segment
    return {'files': {}, 'status': 'PASS'}


def judge_log_rotation(facts) -> dict:
    del facts
    return _pass()


def judge_reference(facts) -> dict:
    del facts
    return _pass()


def judge_low_space(facts) -> dict:
    del facts
    return _pass()


def judge_emptiness(facts) -> dict:
    del facts
    return _pass()


def judge_step_times(facts, required=PHASE_STEPS) -> dict:
    del facts, required
    return _pass()


def load_record(infra_path, key='enospc_clone') -> dict:
    del infra_path, key
    return {'status': 'SKIPPED'}
