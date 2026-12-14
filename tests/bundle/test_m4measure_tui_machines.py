"""M4-T10 S2-B r5 phase A (revision 2): the consistency of the producers' state machines as data (scripts/product/
m4measure/tui_machines.py; DC-T10S2B-OBS r5 M1/M2, design round 1's R-700..R-717): every row names a declared machine,
state, kind, guard and effect; every GRAMMAR kind is routed and has a row, except the S3-A kinds the table denies
(Q9: routed, no row, no write point); every machine has an end state; every citation points at the producer line that
writes the kind; the write points are every log write in proxy.rs and tui.rs (screen.rs writes none), each with a row
or an explained NO_ROW; every new logged fact a guard needs is declared once, named by a guard, and listed at every
write point of its kind in the producer change list (phase B implements it); the physical bounds cite their code; the
module is data only; docs/m4-fixture-verification.md carries the generated view.

These are the table's own tests: no interpreter runs here (phase B), no test name carries a TEST id. The desk check
of the table against accepted and refused traces is evidence, not a test (.hoh-dev/self-tests/m4t10/s2b-r5a2/)."""
import ast, re, sys, unittest
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import tui_machines as M  # noqa: E402
import tui_path  # noqa: E402  (the grammar the table must cover; the module itself never imports it)

MODULE = PKG / 'tui_machines.py'
DOC = ROOT / 'docs/m4-fixture-verification.md'
BEGIN, END = '<!-- tui_machines:begin -->', '<!-- tui_machines:end -->'
KIND_AT = re.compile(r'\.line\(\s*"([a-z_]+)"')
REF = re.compile(r'(proxy\.rs|tui\.rs|screen\.rs|parts\.rs):([0-9][0-9 ,\-–>]*)')


def source(name):
    return (ROOT / M.SOURCES[name]).read_text(encoding='utf-8').split('\n')


def production(lines):
    """The lines before the file's test module (a `#[cfg(test)]` followed by `mod`)."""
    for i, line in enumerate(lines[:-1]):
        if line.strip() == '#[cfg(test)]' and lines[i + 1].lstrip().startswith('mod '):
            return lines[:i]
    return lines


def scanned_write_points():
    """Every `.line("<kind>"` call outside the test module, as ('file:line', kind), and every other `.line(` call."""
    points, other = set(), []
    for name in ('proxy.rs', 'tui.rs', 'screen.rs'):
        lines = production(source(name))
        for i, line in enumerate(lines):
            if '.line(' not in line:
                continue
            found = KIND_AT.search(' '.join(lines[i:i + 3]))
            if found and found.start() < len(line):
                points.add((f'{name}:{i + 1}', found.group(1)))
            elif '.line()' not in line:
                other.append(f'{name}:{i + 1}: {line.strip()}')
    return points, other


class T10S2BMachines(unittest.TestCase):
    def test_s2b_r5_machines_declare_states_initial_and_end_states(self):
        self.assertEqual(len(M.MACHINES), len(M.MACHINE_LIST))
        for m in M.MACHINE_LIST:
            with self.subTest(machine=m.name):
                self.assertIn(m.producer, ('proxy', 'driver'))
                self.assertEqual(len(set(m.states)), len(m.states))
                self.assertNotIn(M.ANY, m.states)
                self.assertIn(m.initial, m.states)
                self.assertTrue(m.ends, 'a machine without an end state')
                self.assertLessEqual(set(m.ends), set(m.states))
                self.assertLessEqual(set(m.end_guards), set(M.GUARDS))
                self.assertTrue(m.doc.strip())

    def test_s2b_r5_rows_name_declared_machine_state_kind_guard_effect(self):
        for i, r in enumerate(M.ROW_LIST):
            with self.subTest(row=i, machine=r.machine, state=r.state, kind=r.kind):
                m = M.MACHINES[r.machine]
                self.assertTrue(r.state == M.ANY or r.state in m.states)
                self.assertIn(r.kind, tui_path.GRAMMAR[m.producer])
                self.assertLessEqual(set(r.guards), set(M.GUARDS))
                self.assertIn(r.effect, M.EFFECTS)
                self.assertTrue(r.next is None or r.next in m.states)
                for machine, state in r.opens:
                    self.assertFalse(M.MACHINES[machine].single, 'a row opens a single-instance machine')
                    self.assertEqual(M.MACHINES[machine].producer, m.producer)
                    self.assertIn(state, M.MACHINES[machine].states)
                    self.assertIn((m.producer, r.kind), {(x.producer, x.kind) for x in M.ROUTE_LIST})

    def test_s2b_r5_refusing_rows_are_the_any_rows_and_refuse_only(self):
        for i, r in enumerate(M.ROW_LIST):
            with self.subTest(row=i):
                self.assertEqual(r.next is None, r.effect == 'refuse')
                if r.state == M.ANY:
                    self.assertIsNone(r.next, 'an ANY row may only refuse')
                    self.assertTrue(r.note.strip(), 'a refusing ANY row says why')

    def test_s2b_r5_rows_of_one_state_and_kind_differ_by_their_selector(self):
        groups = {}
        for r in M.ROW_LIST:
            if r.next is not None:
                groups.setdefault((r.machine, r.state, r.kind), []).append(r)
        for key, rows in groups.items():
            if len(rows) > 1:
                with self.subTest(key=key):
                    firsts = [r.guards[0] if r.guards else None for r in rows]
                    self.assertNotIn(None, firsts)
                    self.assertEqual(len(set(firsts)), len(firsts), firsts)

    def test_s2b_r5_every_grammar_kind_is_routed_and_has_a_row_unless_denied(self):
        for producer, grammar in tui_path.GRAMMAR.items():
            for kind in grammar:
                with self.subTest(producer=producer, kind=kind):
                    routes = M.routes_of(producer, kind)
                    self.assertTrue(routes, 'a kind no route addresses')
                    has_row = any(r.kind == kind and r.machine == route.machine for route in routes for r in M.ROW_LIST)
                    # Q9: S3-A's kinds keep their grammar name and route, and no row takes them (default deny).
                    self.assertEqual(has_row, (producer, kind) not in M.DENIED_KINDS)
        for (producer, kind), why in M.DENIED_KINDS.items():
            with self.subTest(denied=kind):
                self.assertIn(kind, tui_path.GRAMMAR[producer])
                self.assertTrue(why.strip())
        for route in M.ROUTE_LIST:
            with self.subTest(route=route):
                self.assertIn(route.kind, tui_path.GRAMMAR[route.producer])
                self.assertEqual(M.MACHINES[route.machine].producer, route.producer)
                self.assertIn(route.instance, ('last', 'one'))
                if M.MACHINES[route.machine].single:
                    self.assertEqual(route.instance, 'one')
                elif route.instance == 'one':
                    # The machine's only instance: one row of a single-instance machine opens it, leaving its state.
                    openers = [r for r in M.ROW_LIST if any(x == route.machine for x, _ in r.opens)]
                    self.assertEqual(len(openers), 1, openers)
                    self.assertTrue(M.MACHINES[openers[0].machine].single)
                    self.assertNotEqual(openers[0].next, openers[0].state)
                for kind in route.path:
                    self.assertIn(kind, tui_path.GRAMMAR[route.producer])
        for r in M.ROW_LIST:
            with self.subTest(row=(r.machine, r.state, r.kind)):
                self.assertIn(r.machine, {x.machine for x in M.routes_of(M.MACHINES[r.machine].producer, r.kind)},
                              'a row its kind is never routed to')

    def test_s2b_r5_guards_and_effects_are_stubs_with_one_sentence_contracts(self):
        for table, items in (('guard', M.GUARD_LIST), ('effect', M.EFFECT_LIST)):
            names = [x.name for x in items]
            self.assertEqual(len(set(names)), len(names), f'{table} names repeat')
            for x in items:
                with self.subTest(**{table: x.name}):
                    self.assertTrue(x.contract.strip().endswith(('.', ')')), x.contract)
                    with self.assertRaises(NotImplementedError):
                        x()
        used = {g for r in M.ROW_LIST for g in r.guards} | {g for m in M.MACHINE_LIST for g in m.end_guards}
        self.assertEqual(sorted(set(M.GUARDS) - used), [], 'guards no row or end state uses')
        self.assertEqual(sorted(set(M.EFFECTS) - {r.effect for r in M.ROW_LIST}), [], 'effects no row uses')

    def test_s2b_r5_citations_point_at_the_lines_that_write_the_kind(self):
        files = {name: source(name) for name in M.SOURCES}
        for i, r in enumerate(M.ROW_LIST):
            for at in (r.writes,) + r.also:
                with self.subTest(row=i, kind=r.kind, writes=at):
                    name, line = at.split(':')
                    window = ' '.join(files[name][int(line) - 1:int(line) + 2])
                    self.assertIn('.line(', files[name][int(line) - 1])
                    found = KIND_AT.search(window)
                    self.assertIsNotNone(found)
                    self.assertEqual(found.group(1), r.kind)
        refs = [ref for r in M.ROW_LIST for ref in r.via] + [w.at for w in M.WRITE_POINTS] + \
               [at for at, _, _ in M.PRODUCER_REFUSES] + [g.contract for g in M.GUARD_LIST] + \
               [e.contract for e in M.EFFECT_LIST] + [why for _, why in M.BOUNDS.values()] + \
               [f.contract for f in M.FIELD_CHANGES] + [c.at + ' ' + c.change for c in M.PRODUCER_CHANGES]
        for ref in refs:
            for name, numbers in REF.findall(ref):
                for number in re.findall(r'[0-9]+', numbers):
                    with self.subTest(ref=ref, line=number):
                        self.assertTrue(1 <= int(number) <= len(files[name]), f'{name}:{number} is no line')

    def test_s2b_r5_write_points_are_every_log_write_of_the_producers(self):
        points, other = scanned_write_points()
        self.assertEqual(other, [], 'a log write whose kind is not a literal')
        self.assertEqual(sorted(points), sorted((w.at, w.kind) for w in M.WRITE_POINTS))
        self.assertFalse(any(at.startswith('screen.rs') for at, _ in points), 'screen.rs computes, never writes')
        # Each journal has one writer, its own `line` (proxy.rs Log::line, tui.rs Journal::line).
        self.assertEqual(sum('writeln!(w.file' in x for x in production(source('proxy.rs'))), 1)
        self.assertEqual(sum('self.file.write_all(' in x for x in production(source('tui.rs'))), 1)

    def test_s2b_r5_every_write_point_state_has_a_row_or_an_explained_no_row(self):
        points, undeclared = M.conformance()
        for at, kind, cells in points:
            for machine, state, rows in cells:
                with self.subTest(at=at, machine=machine, state=state):
                    self.assertIn(machine, {r.machine for r in M.routes_of(M.MACHINES[machine].producer, kind)})
                    self.assertIn(state, M.MACHINES[machine].states)
                    if rows == 'NO_ROW':
                        self.assertFalse([r for r in M.rows_of(machine, state, kind) if r.writes == at])
                        self.assertTrue(M.NO_ROW[(at, machine, state)].strip())
                    else:
                        self.assertIsInstance(rows, tuple, f'{at} {kind} in {machine}:{state} has no row')
        self.assertEqual(undeclared, ())
        written = {kind for _, kind, _ in points}
        for producer, kind in M.DENIED_KINDS:
            self.assertNotIn(kind, written, 'a denied kind has a write point: give it rows instead')
        declared = {(w.at, m, s) for w in M.WRITE_POINTS for m, s in w.states}
        self.assertLessEqual(set(M.NO_ROW), declared, 'a NO_ROW entry for no write point state')
        for i, r in enumerate(M.ROW_LIST):
            if r.writes is not None and r.state != M.ANY:
                with self.subTest(row=i):
                    w = next(w for w in M.WRITE_POINTS if w.at == r.writes)
                    self.assertEqual(w.kind, r.kind)
                    self.assertIn((r.machine, r.state), w.states, 'a row in a state its write point is never in')
        for at, guards, why in M.PRODUCER_REFUSES:
            with self.subTest(refuses=at):
                self.assertTrue(why.strip())
                self.assertLessEqual({g.strip() for g in guards.split(',')}, set(M.GUARDS))

    def test_s2b_r5_new_fields_are_declared_used_and_written_at_every_write_point(self):
        points = {}
        for w in M.WRITE_POINTS:
            points.setdefault(w.kind, set()).add(w.at)
        contracts = ' '.join(g.contract for g in M.GUARD_LIST)
        seen = set()
        for f in M.FIELD_CHANGES:
            with self.subTest(kind=f.kind, field=f.name):
                self.assertNotIn((f.producer, f.kind, f.name), seen, 'a new field declared twice')
                seen.add((f.producer, f.kind, f.name))
                kind = tui_path.GRAMMAR[f.producer][f.kind]
                self.assertNotIn(f.name, [x.name for x in kind.fields], 'not new: the grammar already has it')
                self.assertIn(f.type, ('int', 'bool', 'str', 'enum'))
                self.assertEqual(bool(f.values), f.type == 'enum')
                self.assertTrue(f.contract.strip())
                self.assertIn(f.name, contracts, 'a new field no guard reads')
                changes = {c.at for c in M.PRODUCER_CHANGES if c.kind == f.kind and f.name in c.fields}
                self.assertEqual(changes, points[f.kind], 'every write point of the kind must log the field')
        for producer, kind, name, why in M.REMOVED_FIELDS:
            with self.subTest(removed=(kind, name)):
                self.assertIn(name, [x.name for x in tui_path.GRAMMAR[producer][kind].fields])
                self.assertNotIn(name, {f.name for f in M.FIELD_CHANGES if f.kind == kind})
                self.assertEqual({c.at for c in M.PRODUCER_CHANGES if c.kind == kind and not c.fields}, points[kind])
                self.assertTrue(why.strip())
        files = {name: source(name) for name in M.SOURCES}
        for c in M.PRODUCER_CHANGES:
            with self.subTest(change=c.at):
                self.assertTrue(c.change.strip())
                name, line = c.at.split(':')
                self.assertTrue(1 <= int(line) <= len(files[name]))
                if c.kind:
                    self.assertIn(c.at, points[c.kind], 'a change at no write point of its kind')
                    self.assertLessEqual(set(c.fields), {f.name for f in M.FIELD_CHANGES if f.kind == c.kind})
                else:
                    self.assertEqual(c.fields, (), 'a behaviour change adds no field')

    def test_s2b_r5_bounds_are_positive_and_cite_their_code(self):
        self.assertTrue(M.BOUNDS)
        for name, (value, why) in M.BOUNDS.items():
            with self.subTest(bound=name):
                self.assertIsInstance(value, int)
                self.assertGreater(value, 0)
                self.assertTrue(REF.search(why) or 'PRODUCER_CHANGES' in why, why)

    def test_s2b_r5_module_is_data_without_tui_path_or_io(self):
        tree = ast.parse(MODULE.read_text(encoding='utf-8'))
        imported = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                imported |= {a.name for a in node.names}
            elif isinstance(node, ast.ImportFrom):
                imported.add(node.module)
        self.assertEqual(imported, {'__future__', 'dataclasses'})
        names = {n.id for n in ast.walk(tree) if isinstance(n, ast.Name)} | \
                {n.attr for n in ast.walk(tree) if isinstance(n, ast.Attribute)}
        for forbidden in ('open', 'print', 'tui_path', 'os', 'sys', 'Path', 'read_text', 'write_text', 'exec', 'eval'):
            self.assertNotIn(forbidden, names)

    def test_s2b_r5_docs_carry_the_generated_view(self):
        text = DOC.read_text(encoding='utf-8')
        self.assertEqual(text.count(BEGIN), 1)
        self.assertEqual(text.count(END), 1)
        view = text.split(BEGIN, 1)[1].split(END, 1)[0]
        self.assertEqual(view, '\n' + M.markdown(),
                         'regenerate the block from tui_machines.markdown() between the two markers')
        self.assertLess(text.index('（M4-T10 S2-B，'), text.index(BEGIN), 'the view belongs to the S2-B section')


if __name__ == '__main__':
    unittest.main()
