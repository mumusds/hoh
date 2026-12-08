#!/usr/bin/env python3
"""ADR-044 §13.5 / CR-053 §10.3: S2b SQL bytes, preparation and loop placement.

Usage: python3 scripts/dev/cr046_s2b_sql_compare.py OLD_COMMIT NEW_COMMIT
WORKTREE is accepted as NEW_COMMIT for pre-commit diagnostics only. Final evidence
uses two commits. Like the S2a tool this is a deliberately narrow source walker,
not an acceptance gate or a general Rust parser. Rust evaluates the actual strings.
"""
import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess

import cr046_s2a_sql_compare as base

SCOPE = {
    'questions': ('open', 'commander', 'asked_seq', 'runtime', 'task_question'),
    'need': ('is_verifier',),  # Forwarding helper of questions::task_question (ADR-044 §2 row 18).
    'blockers': ('load',),
    'handover': ('first_input_pending',),
    'team': ('at_revision', 'bound', 'before', 'changes', 'verdicts', 'lag_scope', 'resource_lag', 'view'),
    'staffing': ('pending_change',),
    'series': ('latest',),
    'resources': ('latest',),
    'spec_review': ('authors', 'identities_of'),
    'readiness': ('spec_questions', 'run_questions', 'revision', 'plan', 'plan_ids', 'review', 'run_readiness'),
    'spec': ('indexed',),
    'trace': ('export', 'rows', 'tasks'),
    'baseline': ('unsettled', 'tests_asked', 'regression'),
    'commands': ('snapshot_rows', 'degraded_tracking', 'run_live_attempts'),
    'activity_projection': ('load', 'binding_window', 'in_flight', 'latest_session_model', 'latest_marks'),
    'issues': ('world', 'issues', 'judged'),
    'requirement_progress': ('load', 'judged_issues', 'task_requirement_ids', 'previous_requirement_ids'),
    # S3 STEP 0: M4-T06 S4's new component and its shared budget dependency (CR-056).
    'status_projection': ('load', 'blocked_tasks', 'run_times', 'budget_caps', 'budget_risks',
                          'project_repo', 'last_accepted', 'spec_by_sha', 'spec_task_requirements',
                          'candidate_ac_rows'),
    'budget_view': ('rows', 'run_caps'),
}
HELPERS = {'trace': ('rows',), 'activity_projection': ('latest_marks',)}


def source(commit, path):
    if commit == 'WORKTREE':
        return (base.ROOT / base.PERSISTENCE / path).read_text()
    return base.show(commit, path)


def reads(src, module, name):
    return base.statements(src, name, base.functions(src, SCOPE[module]), HELPERS.get(module, ()))


def s3_root_read(src):
    """The one S3 addition: compare the old inline prepare with ActiveRoles, fail closed."""
    _, ts = base.functions(src, ('run_projection',))['run_projection']
    reads, controls = [], []
    loops = base.loop_contexts(ts)
    for i, token in enumerate(ts[:-3]):
        if token.text not in ('conn', 'tx') or ts[i + 1].text != '.' or ts[i + 3].text != '(':
            continue
        method = ts[i + 2].text
        args = base.arguments(ts, i + 3)
        if method in ('prepare', 'statement'):
            assert len(args) == 1, 'S3 root: preparation arguments changed'
            context = tuple(name for start, end, name in loops if start < i < end)
            reads.append(base.Statement(base.compact(args[0]), 'prepare', method, context))
        elif method == 'execute_batch':
            controls.append(base.compact(args[0]))
        elif method == 'route':
            assert len(args) == 2 and base.compact(args[1]) == 'super::ui_projection::read_in_tx', 'S3 root: route entry changed'
        else:
            raise AssertionError(f'S3 root: unmodelled handle method {method}')
    assert len(reads) == 1, 'S3 root: expected exactly the ActiveRoles read'
    assert controls == (['"BEGIN"', '"COMMIT"'] if reads[0].via == 'prepare' else []), 'S3 root: transaction controls changed'
    return reads[0]


def compare(old, new, modules, *, s3=False):
    registries = [source(c, 'query_sql/read_sql.rs') for c in (old, new)]
    base.compare_preparation(old, new, source, s3=s3)
    for part in ('enum RouteSql', 'impl RouteSql'):
        pieces = []
        for registry in registries:
            ts = base.tokens(registry[registry.index(part):])
            opening = next(i for i, t in enumerate(ts) if t.text == '{')
            pieces.append(base.compact(ts[:base.matching(ts, opening) + 1]))
        assert pieces[0] == pieces[1], f'{part} changed'
    prepared, expressions = [], [[], []]
    for module in modules:
        sources = [source(c, module + '.rs') for c in (old, new)]
        fns = [base.functions(s, SCOPE[module]) for s in sources]
        if module == 'budget_view':
            loads = [base.functions(s, ('load',))['load'] for s in sources]
            assert [base.compact(part) for part in loads[0]] == [base.compact(part) for part in loads[1]], \
                'budget_view::load: writer signature or body changed'
            print('PASS budget_view::load: unchanged writer signature and body')
        for name in SCOPE[module]:
            assert re.search(r'(?:conn|tx|db):&dynReads[,)]', base.compact(fns[1][name][0])), f'{module}::{name}: not &dyn Reads'
            before, after = [reads(s, module, name) for s in sources]
            assert len(before) == len(after), f'{module}::{name}: statement count changed'
            for index, (a, b) in enumerate(zip(before, after)):
                assert a.preparation == b.preparation, f'{module}::{name}: preparation changed: {a} -> {b}'
                assert a.loops == b.loops, f'{module}::{name}: prepare loop nesting {a.loops} != {b.loops}'
                if a.expr == 'sql':
                    assert name in HELPERS.get(module, ()) and b.expr == 'sql'
                    assert 'sql:ReadSql' in base.compact(fns[1][name][0])
                    print(f'PASS {module}::{name}: prepare(sql) -> statement(ReadSql); callers compared; loops={a.loops}')
                    continue
                keys = []
                for side, statement in enumerate((a, b)):
                    if statement.expr.startswith('ReadSql::'):
                        keys.append('variant:' + statement.expr.removeprefix('ReadSql::'))
                    else:
                        keys.append(f'expr:{len(expressions[side])}')
                        expressions[side].append(base.literal(sources[side], statement.expr))
                prepared.append((f'{module}::{name}[{index}]', a, b, keys))
            if not before:
                print(f'PASS {module}::{name}: no direct SQL; &dyn Reads forwarding')
    if s3 and 'commands' in modules:
        # Keep added <= used below: S3's additional variant is compared, never exempted.
        roots = [source(c, 'commands.rs') for c in (old, new)]
        a, b = [s3_root_read(src) for src in roots]
        assert a.preparation == b.preparation and a.loops == b.loops, 'S3 root: preparation/loop placement changed'
        assert b.expr == 'ReadSql::ActiveRoles', 'S3 root: ActiveRoles mapping changed'
        keys = []
        for side, statement in enumerate((a, b)):
            if statement.expr.startswith('ReadSql::'):
                keys.append('variant:' + statement.expr.removeprefix('ReadSql::'))
            else:
                keys.append(f'expr:{len(expressions[side])}')
                expressions[side].append(base.literal(roots[side], statement.expr))
        prepared.append(('commands::run_projection/ActiveRoles', a, b, keys))
    common = Path(subprocess.check_output(['git', 'rev-parse', '--path-format=absolute', '--git-common-dir'], cwd=base.ROOT, text=True).strip())
    temp = Path(subprocess.check_output(['mktemp', '-d', '-p', str(common.parent.parent), 'typed-s2b-sql-XXXXXXXX'], text=True).strip())
    print(f'temporary directory (created/removed by this invocation): {temp}')
    try:
        values = [base.rust_values(temp, label, registry, exprs) for label, registry, exprs in zip(('old', 'new'), registries, expressions)]
        for name, a, b, keys in prepared:
            left, right = [v[k] for v, k in zip(values, keys)]
            assert left == right, f'{name}: SQL differs: {left!r} != {right!r}'
            print(f'PASS {name}: bytes={len(left)} sha256={hashlib.sha256(left).hexdigest()} preparation={a.preparation} loops={a.loops} old={a.via} new={b.via}/{b.expr}')
        added = {k for k in values[1].keys() - values[0].keys() if k.startswith('variant:')}
        used = {ks[1] for _, _, _, ks in prepared if ks[1].startswith('variant:')}
        if set(modules) == set(SCOPE):
            assert added <= used, f'added variants not compared: {added - used}'
        for key in values[0].keys() & values[1].keys():
            if key.startswith('variant:'):
                assert values[0][key] == values[1][key], f'existing variant changed: {key}'
        # TS2A-R-100 is also checked on each S2b comparison, using the actual writer.
        writers = [base.statements(source(c, 'closing.rs'), 'evidence', base.functions(source(c, 'closing.rs'))) for c in (old, new)]
        assert writers[0] == writers[1], 'closing::evidence: writer preparation/loop placement changed'
        assert len(writers[0]) == 1 and writers[0][0].loops == ('for#0:attempt',)
        print('PASS closing::evidence: unchanged writer preparation inside for attempt in attempts')
        print(f'PASS: {len(prepared)} statement sites, {len(added)} added ReadSql variants, {len(modules)} modules')
    finally:
        shutil.rmtree(temp)  # Only the exact directory this invocation created.


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('old_commit')
    parser.add_argument('new_commit')
    parser.add_argument('--module', choices=SCOPE)
    parser.add_argument('--s3', action='store_true', help='S3 comparison: skip only read_handle.rs whole-file equality (G2 part 4 pins it)')
    args = parser.parse_args()
    commits = [subprocess.check_output(['git', 'rev-parse', '--verify', c + '^{commit}'], cwd=base.ROOT, text=True).strip() if c != 'WORKTREE' else c for c in (args.old_commit, args.new_commit)]
    assert commits[0] != 'WORKTREE', 'the baseline must be a commit'
    print(f'old={commits[0]} new={commits[1]}')
    compare(*commits, [args.module] if args.module else list(SCOPE), s3=args.s3)


if __name__ == '__main__':
    main()
