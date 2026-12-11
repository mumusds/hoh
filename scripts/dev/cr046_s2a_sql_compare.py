#!/usr/bin/env python3
"""ADR-044 §13.5 / CR-053 §10.3: compare S2a SQL bytes and preparation per function.

Usage: python3 scripts/dev/cr046_s2a_sql_compare.py OLD_COMMIT NEW_COMMIT
Reads both commits with git show; never checks out or edits either tree. A small Rust
program evaluates the old literals and the new ReadSql::ALL from the committed file,
so Rust (not Python escape decoding) defines the compared bytes. The source walker
only accepts the mechanical forms of this slice and fails on other SQL arguments.
The writer's evidence_where split is resolved at both callers, including prepare.
An already-converted baseline is also supported: every S2a variant must already
exist there and retain its bytes; variants added by another slice are counted,
the count must equal --outside N (BATCH10-R-101), and they must be checked by that
slice's comparison script.
This is diagnostic evidence, not an acceptance gate or a general Rust parser.
"""
import argparse
from dataclasses import dataclass
import hashlib
from pathlib import Path
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[2]
PERSISTENCE = 'crates/hoh-core/src/persistence/'
SCOPE = {
    'snapshot': ('run_spec', 'scope', 'candidates', 'latest_matches_spec', 'standing',
                 'rows', 'claimed', 'scenario_checks', 'evidence_links', 'shown',
                 'reports', 'checks', 'view_in'),
    'results': ('ids', 'view'),
    'closing': ('rounds', 'closed', 'attempts', 'evidence_where', 'evidence', 'candidate_evidence'),
    'decide': ('requirements_passed', 'criteria_satisfied'),
    'verification': ('round_of_task', 'refused'),
    'reports': ('report_status',),
    'retry': ('run_cost',),
}


@dataclass
class Token:
    text: str
    start: int
    end: int


def tokens(src):
    """Drop comments/space; keep Rust strings/chars whole, with source offsets."""
    out, i = [], 0
    while i < len(src):
        start = i
        if src[i].isspace():
            i += 1
            continue
        if src.startswith('//', i):
            end = src.find('\n', i)
            i = len(src) if end < 0 else end
            continue
        if src.startswith('/*', i):
            depth, i = 1, i + 2
            while depth and i < len(src):
                if src.startswith('/*', i):
                    depth, i = depth + 1, i + 2
                elif src.startswith('*/', i):
                    depth, i = depth - 1, i + 2
                else:
                    i += 1
            assert depth == 0, 'unterminated comment'
            continue
        raw = re.match(r'(?:br|r)(#*)"', src[i:])
        if raw:
            close = '"' + raw[1]
            end = src.find(close, i + raw.end())
            assert end >= 0, 'unterminated raw string'
            i = end + len(close)
        elif src[i] == '"':
            i += 1
            while i < len(src) and src[i] != '"':
                i += 2 if src[i] == '\\' else 1
            assert i < len(src), 'unterminated string'
            i += 1
        elif src[i] == "'" and (char := re.match(r"'(?:\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.)|[^'\\])'", src[i:])):
            i += char.end()
        elif word := re.match(r'[A-Za-z_][A-Za-z0-9_]*', src[i:]):
            i += word.end()
        else:
            i += 1
        out.append(Token(src[start:i], start, i))
    return out


def matching(ts, start):
    pairs = {'(': ')', '[': ']', '{': '}'}
    stack = [pairs[ts[start].text]]
    for i in range(start + 1, len(ts)):
        t = ts[i].text
        if t in pairs:
            stack.append(pairs[t])
        elif t in pairs.values():
            assert stack and t == stack.pop(), 'unbalanced Rust delimiters'
            if not stack:
                return i
    raise AssertionError('unclosed Rust delimiter')


def functions(src, names=None):
    ts, out = tokens(src), {}
    for i, t in enumerate(ts):
        if t.text != 'fn':
            continue
        name = ts[i + 1].text
        if names is not None and name not in names:
            continue
        at = i + 2
        while ts[at].text not in ('{', ';'):
            at += 1
        if ts[at].text == ';':
            continue
        end = matching(ts, at)
        assert name not in out, f'duplicate function {name}'
        out[name] = (ts[i:at], ts[at + 1:end])
    return out


def arguments(ts, opening):
    end = matching(ts, opening)
    args, start, i = [], opening + 1, opening + 1
    while i < end:
        if ts[i].text in ('(', '[', '{'):
            i = matching(ts, i) + 1
        elif ts[i].text == ',':
            args.append(ts[start:i])
            start, i = i + 1, i + 1
        else:
            i += 1
    if start < end:
        args.append(ts[start:end])
    return args


def compact(ts):
    return ''.join(t.text for t in ts)


def show(commit, file):
    return subprocess.check_output(['git', 'show', f'{commit}:{PERSISTENCE}{file}'], cwd=ROOT, text=True)


@dataclass
class Statement:
    expr: str
    preparation: str
    via: str
    loops: tuple[str, ...] = ()


def loop_contexts(ts):
    """Lexical loop intervals (while conditions repeat; for iterator expressions do not).

    These slices use ordinary for/while/loop bodies. Keep the binding as well as the
    depth and ordinal, so moving a prepare to a sibling loop cannot compare equal either.
    Delimited expressions in a header are skipped; unexpected forms fail closed.
    """
    loops = []
    for i, token in enumerate(ts):
        if token.text not in ('for', 'while', 'loop'):
            continue
        at = i + 1
        while at < len(ts) and ts[at].text != '{':
            assert ts[at].text not in (';', '}'), 'unmodelled loop header'
            at = matching(ts, at) + 1 if ts[at].text in ('(', '[') else at + 1
        assert at < len(ts), 'loop without body'
        # SQL/helper arguments in iterator expressions change spelling during conversion.
        # Identify a loop by its ordinal, kind and binding, not that expression's text.
        binding = ''
        start = i
        if token.text == 'for':
            split = next(j for j in range(i + 1, at) if ts[j].text == 'in')
            binding = ':' + compact(ts[i + 1:split])
            start = at
        loops.append((start, matching(ts, at), f'{token.text}#{len(loops)}{binding}'))
    return loops


def statements(src, name, fns, helpers=('ids', 'evidence_where')):
    """Resolve the slice's SQL-taking calls, in source order (including helper arguments)."""
    _, ts = fns[name]
    found = []
    loops = loop_contexts(ts)
    for i, t in enumerate(ts):
        context = tuple(header for start, end, header in loops if start < i < end)
        if t.text in ('conn', 'tx', 'db') and i + 3 < len(ts) and ts[i + 1].text == '.' and ts[i + 3].text == '(':
            method = ts[i + 2].text
            if method == 'project_root':
                assert not arguments(ts, i + 3)
                continue
            if method not in ('prepare', 'prepare_cached', 'query_row', 'statement', 'registered'):
                raise AssertionError(f'{name}: unmodelled connection method {method}')
            arg = arguments(ts, i + 3)[0]
            prep = {'query_row': 'prepare', 'statement': 'prepare', 'registered': 'prepare_cached'}.get(method, method)
            found.append(Statement(compact(arg), prep, method, context))
        elif t.text in helpers and i + 1 < len(ts) and ts[i + 1].text == '(':
            args = arguments(ts, i + 1)
            # After the split evidence_where takes a prepared statement, not a connection.
            if compact(args[0]) not in ('conn', 'tx', 'db'):
                assert t.text == 'evidence_where' and compact(args[0]) == '&mutstatement', (name, args)
                continue
            nested = statements(src, t.text, fns, helpers)
            assert len(nested) == 1 and nested[0].expr == 'sql', f'{t.text}: helper shape changed'
            found.append(Statement(compact(args[1]), nested[0].preparation, t.text + '/' + nested[0].via,
                                   context + nested[0].loops))
    return found


def literal(src, expr):
    if expr.startswith(('"', 'r"', 'r#')):
        assert len(tokens(expr)) == 1, f'not one literal: {expr}'
        return expr
    ts = tokens(src)
    for i, t in enumerate(ts):
        if t.text == 'const' and ts[i + 1].text == expr:
            at = i + 2
            while ts[at].text != '=':
                at += 1
            assert ts[at + 2].text == ';', f'{expr}: not a literal constant'
            return literal(src, ts[at + 1].text)
    raise AssertionError(f'not a literal or a local literal constant: {expr}')


def rust_values(temp, label, registry, expressions):
    """Evaluate committed literals/enum code using rustc, no cargo or third-party crate."""
    variants = sorted(set(re.findall(r'=>\s*StmtId::([A-Za-z0-9_]+)', registry)))
    registry_file = temp / f'{label}_read_sql.rs'
    registry_file.write_text(registry)
    # Keep the visibility ancestry of the real file. StmtId is never evaluated here;
    # S2a has only Plain conversions, and its RouteSql is checked unchanged separately.
    program = f'''#![allow(dead_code)]
mod persistence {{
    mod query_sql {{
        #[derive(Clone, Copy)]
        pub(super) enum StmtId {{ {','.join(variants)} }}
        #[path = "{registry_file}"]
        pub(super) mod read_sql;
    }}
    pub fn dump() {{
        use query_sql::read_sql::ReadSql;
        for v in ReadSql::ALL {{ emit(&format!("variant:{{v:?}}"), v.sql()); }}
        {''.join(f'emit("expr:{i}", {expr});' for i, expr in enumerate(expressions))}
    }}
    fn emit(name: &str, value: &str) {{
        print!("{{name}} ");
        for byte in value.as_bytes() {{ print!("{{byte:02x}}"); }}
        println!();
    }}
}}
fn main() {{ persistence::dump(); }}
'''
    source, binary = temp / f'{label}.rs', temp / label
    source.write_text(program)
    subprocess.run(['rustc', '--edition=2024', str(source), '-o', str(binary)], check=True)
    output = subprocess.check_output([str(binary)], text=True)
    return {name: bytes.fromhex(value) for name, value in (line.split(' ', 1) for line in output.splitlines())}


def prepared_reader(before, after, headers):
    """Check the original split or an unchanged prepared reader; never lose a prepare."""
    prepared = [bool(re.search(r'statement:&mut(?:[A-Za-z_][A-Za-z0-9_]*::)*Statement<', compact(h)))
                for h in headers]
    assert after == [] and prepared[1], 'evidence_where: new reader must take a prepared statement'
    if before:
        assert [(s.expr, s.preparation, s.loops) for s in before] == [('sql', 'prepare', ())], \
            'evidence_where: original preparation changed'
        assert not prepared[0], 'evidence_where: prepared baseline unexpectedly prepares SQL'
        return False
    assert prepared[0], 'evidence_where: baseline lost its preparation without a prepared argument'
    return True


def compare_variants(values, used, rechecking, outside=None):
    """Initial conversion covers every addition; a recheck covers only existing S2a names.

    BATCH10-R-101: a recheck asserts how many variants other slices added (OUTSIDE S2a), so an
    addition no script compares fails this run too; an initial conversion adds none of them.
    """
    old, new = [{k for k in side if k.startswith('variant:')} for side in values]
    assert old <= new, f'existing variants removed: {old - new}'
    for key in old:
        assert values[0][key] == values[1][key], f'existing variant changed: {key}'
    added = new - old
    if rechecking:
        assert used <= old, f'S2a recheck introduced variants: {used - old}'
        assert outside is not None, 'OUTSIDE S2a: a recheck must state the expected count (--outside N)'
    else:
        assert used == added, f'added variants not exactly converted statements: {used ^ added}'
    if outside is not None:
        assert len(added - used) == outside, f'OUTSIDE S2a: {len(added - used)} added variants, expected {outside}'
    return added


def compare_preparation(old, new, read, *, s3=False):
    for path in ('read_handle.rs', 'query_sql.rs', 'query_sql/identities.rs', 'query_sql/readers.rs'):
        if s3 and path == 'read_handle.rs':
            continue  # M5: G2 part 4 pins S3's intentional TCB change.
        assert read(old, path) == read(new, path), f'trusted preparation/register changed: {path}'


def compare(old, new, *, s3=False, outside=None):
    registries = [show(c, 'query_sql/read_sql.rs') for c in (old, new)]
    # No RouteSql conversions in this family; the Registered path and its source stay identical.
    compare_preparation(old, new, show, s3=s3)
    for part in ('enum RouteSql', 'impl RouteSql'):
        slices = []
        for reg in registries:
            at = reg.index(part)
            ts = tokens(reg[at:])
            start = next(i for i, t in enumerate(ts) if t.text == '{')
            slices.append(compact(ts[:matching(ts, start) + 1]))
        assert slices[0] == slices[1], f'{part} changed'
    prepared = []
    expressions = [[], []]
    rechecking = False
    for module, names in SCOPE.items():
        sources = [show(c, module + '.rs') for c in (old, new)]
        fns = [functions(src) for src in sources]
        for name in names:
            before, after = [statements(src, name, fs) for src, fs in zip(sources, fns)]
            # The shared reader loses its SQL argument at the split; compare its
            # callers above/below, and verify it accepts only a prepared statement.
            if module == 'closing' and name == 'evidence_where':
                rechecking = prepared_reader(before, after, [fs[name][0] for fs in fns])
                shape = 'unchanged shared &mut Statement' if rechecking else 'prepare(sql) -> shared &mut Statement'
                print(f'PASS closing::evidence_where: {shape}; both callers compared')
                continue
            assert len(before) == len(after), f'{module}::{name}: statement count {len(before)} != {len(after)}'
            if not (module == 'closing' and name == 'evidence'):
                assert re.search(r'(?:conn|tx):&dynReads[,)]', compact(fns[1][name][0])), f'{module}::{name}: not &dyn Reads'
            for index, (a, b) in enumerate(zip(before, after)):
                assert a.preparation == b.preparation, f'{module}::{name}: preparation {a} != {b}'
                assert a.loops == b.loops, f'{module}::{name}: prepare loop nesting {a.loops} != {b.loops}'
                if a.expr == 'sql':
                    assert module == 'results' and name == 'ids' and b.expr == 'sql'
                    assert 'sql:ReadSql' in compact(fns[1][name][0])
                    print('PASS results::ids: prepare(sql) -> statement(ReadSql), prepare; both call sites compared')
                    continue
                keys = []
                for side, st in enumerate((a, b)):
                    if st.expr.startswith('ReadSql::'):
                        keys.append('variant:' + st.expr.removeprefix('ReadSql::'))
                    else:
                        keys.append(f'expr:{len(expressions[side])}')
                        expressions[side].append(literal(sources[side], st.expr))
                prepared.append((f'{module}::{name}[{index}]', a, b, keys))
            if not before:
                print(f'PASS {module}::{name}: no direct SQL, &dyn Reads forwarding')
    common = Path(subprocess.check_output(['git', 'rev-parse', '--path-format=absolute', '--git-common-dir'], cwd=ROOT, text=True).strip())
    temp = Path(subprocess.check_output(['mktemp', '-d', '-p', str(common.parent.parent), 'typed-s2a-sql-XXXXXXXX'], text=True).strip())
    print(f'temporary directory (created/removed by this invocation): {temp}')
    try:
        values = [rust_values(temp, label, registry, exprs) for label, registry, exprs in zip(('old', 'new'), registries, expressions)]
        for name, a, b, keys in prepared:
            left, right = [v[k] for v, k in zip(values, keys)]
            assert left == right, f'{name}: SQL differs: {left!r} != {right!r}'
            print(f'PASS {name}: bytes={len(left)} sha256={hashlib.sha256(left).hexdigest()} preparation={a.preparation} loops={a.loops} old={a.via} new={b.via}/{b.expr if b.expr.startswith("ReadSql::") else "literal"}')
        used = {ks[1] for _, _, _, ks in prepared if ks[1].startswith('variant:')}
        new_variants = compare_variants(values, used, rechecking, outside)
        if rechecking:
            print(f'PASS: {len(prepared)} statement sites, {len(used)} existing ReadSql variants, seven modules; writer split included')
            print(f'PASS OUTSIDE S2a: {len(new_variants)} added variants, as stated; compare with the owning slice script')
        else:
            print(f'PASS: {len(prepared)} statement sites, {len(new_variants)} added ReadSql variants, seven modules; writer split included')
    finally:
        # Only the exact directory this invocation created.
        shutil.rmtree(temp)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('old_commit')
    parser.add_argument('new_commit')
    parser.add_argument('--s3', action='store_true', help='S3 comparison: skip only read_handle.rs whole-file equality (G2 part 4 pins it)')
    parser.add_argument('--outside', type=int, help='recheck: the expected number of ReadSql variants added outside S2a (asserted; required)')
    args = parser.parse_args()
    commits = [subprocess.check_output(['git', 'rev-parse', '--verify', c + '^{commit}'], cwd=ROOT, text=True).strip() for c in (args.old_commit, args.new_commit)]
    print(f'old={commits[0]} new={commits[1]}')
    compare(*commits, s3=args.s3, outside=args.outside)


if __name__ == '__main__':
    main()
