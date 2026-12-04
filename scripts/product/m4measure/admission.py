"""Noise admission and the result merge of the M4 measurement (CR-028 §5.1 测量排他, M4A-1502 NOISE).

The guardian samples, once a second from admission to cleanup, every runnable task (state R) whose last CPU is one of
the measured CPUs (0-3) with its kernel identity and cgroup. A task is allowed when it is a kernel thread, part of this
measurement's tree, or in a cgroup the frozen environment declares as a necessary service. The tree is judged by cgroup
first (M4T03A-502): a task in a registered tree cgroup (the work scope, each phase scope, the outer scope, a registered
cgroup) is the measurement's; a descendant of the runner counts only there or as the runner itself or one of its direct
children in the runner's own cgroup (its systemd-run and systemctl helpers); the guardian's cgroup holds the guardian
and its helpers, none of which descends from the runner. A transient scope of the real user manager that a descendant
of the runner started (the product's delegated host scope, a test's private manager) is part of the tree when its first
sight proved it (`scope_proof`, ADR-042 decision 4 amendment C5F-2): every process in it then was a descendant of the
runner by pid, start time and an ancestry chain read twice, and the guardian registered the scope, so the cleanup ends
it. Each window carries the first sights made since the previous one; the first sight of a cgroup decides, once. A
descendant of the runner anywhere else has left the tree it was started in (a self-made sibling cgroup, a unit the
manager forked, a scope not proven at its first sight, the guardian's or the runner's cgroup below its direct children):
the cleanup does not reach it, so it is unregistered load. `evaluate` is pure: the same function judges real windows and
injected synthetic ones (test_064_01_noise). Three classes make the measurement MEASUREMENT_NOISE: an unregistered
runnable workload, an observation gap > 2 s, and lock coverage that cannot be verified. HoH's own load is never noise: a
product overrun stays FAIL.

`merge` applies a verdict to test-result rows: affected rows become SKIPPED with detail reason MEASUREMENT_BUSY or
MEASUREMENT_NOISE, but an existing FAIL row is kept as FAIL; exit 78 for a skip, 1 whenever any row FAILS.
"""
from __future__ import annotations
import json, os, re, time
from pathlib import Path
from proc import ancestors, cgroup_of, stat_fields

PF_KTHREAD = 0x00200000
MAX_GAP = 2.0
EXIT_SKIPPED = 78
CLASSES = ('unregistered_workload', 'observation_gap', 'lock_coverage_unverifiable')


class DeclaredError(ValueError):
    pass


BROAD = (re.compile(r'.*\.slice$'), re.compile(r'^user@\d+\.service$'), re.compile(r'^session-[^/]+\.scope$'))


def validate_declared(entries) -> list[str]:
    """The necessary-service cgroups of the allow-set, one by one (CR-028 §5.1: declared item by item in the frozen
    environment, never a broad user slice): absolute cgroup paths of a .service or .scope that is not a slice, not a
    user manager (user@N.service) and not a login session (session-*.scope), each of which would mask other loads."""
    if not isinstance(entries, list):
        raise DeclaredError('declared_cgroups must be a list of cgroup paths')
    out = []
    for e in entries:
        if not isinstance(e, str) or not e.startswith('/') or e.endswith('/') or '//' in e or '/../' in e + '/' \
                or '/./' in e + '/':
            raise DeclaredError(f'declared cgroup {e!r} is not a normalised absolute cgroup path')
        leaf = e.rsplit('/', 1)[1]
        if not (leaf.endswith('.service') or leaf.endswith('.scope')) or any(b.match(leaf) for b in BROAD):
            raise DeclaredError(f'declared cgroup {e!r} is not one service or scope: a slice, a user manager or a login '
                                f'session would hide other loads')
        if e in out:
            raise DeclaredError(f'declared cgroup {e!r} appears twice')
        out.append(e)
    return out


def within(cg: str, roots) -> bool:
    return any(cg == p or cg.startswith(p.rstrip('/') + '/') for p in roots if p)


def classify(task: dict, tree: dict) -> str:
    if task.get('kthread'):
        return 'kernel'
    cg = task.get('cgroup') or ''
    if within(cg, tree.get('tree_cgroups', [])):
        return 'measurement'
    if task.get('runner_descendant'):
        runner_cg = tree.get('runner_cgroup')
        return 'measurement' if task.get('runner_child') is True and runner_cg and cg == runner_cg else 'unregistered'
    if within(cg, [tree.get('guardian_cgroup')]):
        return 'measurement'
    if within(cg, tree.get('declared_cgroups', [])):
        return 'declared'
    return 'unregistered'


def scope_proof(seen: dict, runner) -> dict:
    """Whether the first sight `seen` of a transient scope (scopes.look plus the manager's answer and the guardian's
    registration) proves it part of the measurement tree: a complete look at a loaded transient `.scope` unit whose
    ControlGroup is that cgroup, with at least one process, every process in that cgroup's subtree and not the runner,
    and the runner's exact (pid, start time) in every process's ancestry chain. A pid of the runner under another start
    time is a reused pid, not the runner. Without a proof the scope is outside the tree for good."""
    def no(why: str) -> dict:
        return {'proven': False, 'why': why}
    if not isinstance(runner, dict) or runner.get('pid') is None or runner.get('start') is None:
        return no('no runner identity')
    rpid, rstart = int(runner['pid']), str(runner['start'])
    cg = seen.get('cgroup') or ''
    if seen.get('state') != 'observed':
        return no(f'first sight {seen.get("state") or "missing"}: no complete look at its processes')
    if seen.get('dev') is None or seen.get('ino') is None:
        return no('no cgroup identity')
    unit = seen.get('unit') or {}
    if not cg.endswith('.scope') or unit.get('LoadState') != 'loaded' or unit.get('Transient') != 'yes' \
            or unit.get('ControlGroup') != cg:
        return no('not a loaded transient scope of the manager at that cgroup')
    procs = seen.get('members') or []
    if not procs:
        return no('no process')
    for m in procs:
        try:
            ident = (int(m['pid']), str(m['start']))
            chain = [(int(p), str(s)) for p, s in m.get('chain') or []]
        except (KeyError, TypeError, ValueError):
            return no('a process record without its identity or chain')
        if not within(m.get('cgroup') or '', [cg]):
            return no(f'process {ident[0]} is outside the scope')
        if ident == (rpid, rstart):
            return no('the runner itself is in the scope')
        if (rpid, rstart) not in chain:
            if any(p == rpid for p, _ in chain):
                return no(f'process {ident[0]}: the runner\'s pid {rpid} with another start time (a reused pid)')
            return no(f'process {ident[0]} is not a descendant of the runner')
    if seen.get('registered') is not True:
        return no(f'not registered with the guardian: {seen.get("registration_error") or "no registration"}')
    return {'proven': True, 'why': None}


def sample(cpus: set[int], runner: tuple[int, str] | None, lock_coverage: bool) -> dict:
    """One window: the runnable tasks on `cpus` now, read from /proc."""
    window = {'mono': time.monotonic(), 'wall': time.time(), 'lock_coverage': lock_coverage, 'tasks': []}
    for pid_name in os.listdir('/proc'):
        if not pid_name.isdigit():
            continue
        pid = int(pid_name)
        try:
            tids = os.listdir(f'/proc/{pid}/task')
        except OSError:
            continue
        for tid_name in tids:
            try:
                f = stat_fields(pid, int(tid_name))
            except (OSError, ValueError):
                continue
            if f[0] != 'R' or int(f[36]) not in cpus:
                continue
            try:
                comm = Path(f'/proc/{pid}/task/{tid_name}/comm').read_text().strip()
            except OSError:
                comm = '?'
            kthread = bool(int(f[6]) & PF_KTHREAD)
            descendant = child = False
            if runner and not kthread:
                try:
                    up, me = ancestors(pid), (pid, f[19]) == tuple(runner)
                    child = me or up[:1] == [tuple(runner)]
                    descendant = me or tuple(runner) in up
                except (OSError, IndexError):
                    descendant = child = False
            window['tasks'].append({'pid': pid, 'tid': int(tid_name), 'start': f[19], 'comm': comm, 'cpu': int(f[36]),
                                    'cgroup': cgroup_of(pid), 'kthread': kthread, 'runner_descendant': descendant,
                                    'runner_child': child})
    return window


def evaluate(windows: list[dict], start: float, end: float, tree: dict, max_gap: float = MAX_GAP) -> dict:
    """The admission verdict over the windows of [start, end] (monotonic seconds)."""
    found: dict[str, list] = {c: [] for c in CLASSES}
    decided: dict[str, dict] = {}
    for w in windows:  # the first sight of each scope decides (C5F-2); it joins the tree for every window
        for seen in w.get('scopes') or []:
            cg = seen.get('cgroup')
            if cg and cg not in decided:
                decided[cg] = scope_proof(seen, tree.get('runner'))
    adopted = [cg for cg, proof in decided.items() if proof['proven']]
    tree = {**tree, 'tree_cgroups': list(tree.get('tree_cgroups', [])) + adopted}
    marks = [start] + [w['mono'] for w in windows] + [end]
    for a, b in zip(marks, marks[1:]):
        if b - a > max_gap:
            found['observation_gap'].append({'from': a, 'to': b, 'gap_s': round(b - a, 3)})
    for w in windows:
        if not w.get('lock_coverage', False):
            found['lock_coverage_unverifiable'].append({'mono': w['mono']})
        for t in w.get('tasks', []):
            if classify(t, tree) == 'unregistered':
                found['unregistered_workload'].append({'mono': w['mono'], **{k: t.get(k) for k in ('pid', 'tid', 'start', 'comm', 'cgroup')}})
    classes = [c for c in CLASSES if found[c]]
    unproven = [{'cgroup': cg, 'why': proof['why']} for cg, proof in decided.items() if not proof['proven']]
    return {'status': 'NOISE' if classes else 'OK', 'reason': 'MEASUREMENT_NOISE' if classes else None,
            'classes': classes, 'windows': len(windows), 'evidence': {c: found[c][:20] for c in classes},
            'counts': {c: len(found[c]) for c in CLASSES},
            'scopes': {'adopted': len(adopted), 'unproven': len(unproven), 'unproven_first': unproven[:20]}}


def exclude_dry_runs(verdict: dict | None, phases) -> dict | None:
    """Caller-supplied phase limits are diagnostic, even in an otherwise quiet, admitted execution (F2-L02).
    Keep noise observations for diagnosis. Older phase records carry only formal=false; C5 feasibility is separate.
    """
    names = sorted({p.get('phase', p.get('name')) for p in phases
                    if p.get('dry_run') is True or (p.get('formal') is False and not p.get('feasibility'))} - {None})
    if not names:
        return verdict
    return {**(verdict or {}), 'status': 'NON_MEASUREMENT', 'reason': 'DRY_RUN_LIMITS', 'dry_run_phases': names}


def merge(rows: list[dict], affected: list[str], verdict: dict | None = None, busy: dict | None = None) -> tuple[list[dict], int]:
    """Apply a busy or noise verdict to test-result rows (contracts/test-result.schema.json)."""
    out = [dict(r) for r in rows]
    skip = None
    if busy is not None:
        skip = {'reason': 'MEASUREMENT_BUSY', **busy}
    elif verdict is not None and verdict.get('status') == 'NON_MEASUREMENT':
        skip = {'reason': 'DRY_RUN_LIMITS', 'phases': verdict.get('dry_run_phases', [])}
    elif verdict is not None and verdict.get('status') == 'NOISE':
        skip = {'reason': 'MEASUREMENT_NOISE', 'classes': verdict['classes']}
    elif verdict is not None and verdict.get('status') == 'MISMATCH':
        mismatches = verdict.get('mismatches', [])
        skip = {'reason': 'REFERENCE_ENV_MISMATCH', 'mismatch_count': len(mismatches),
                'keys': [str(m.get('key', 'envelope') if isinstance(m, dict) else m)[:80] for m in mismatches[:20]]}
    if skip:
        seen = set()
        for r in out:
            if r['test_id'] in affected:
                seen.add(r['test_id'])
                if r['status'] != 'FAIL':
                    r['detail'] = json.dumps({**skip, 'was': r['status']}, separators=(',', ':'))[:4096]
                    r['status'] = 'SKIPPED'
        for test_id in affected:
            if test_id not in seen:
                out.append({'schema_version': '1.0', 'test_id': test_id, 'name': f'm4-measurement::{test_id}',
                            'status': 'SKIPPED', 'detail': json.dumps({**skip, 'was': None}, separators=(',', ':'))[:4096]})
    if any(r['status'] == 'FAIL' for r in out):
        return out, 1
    return out, EXIT_SKIPPED if skip else 0

