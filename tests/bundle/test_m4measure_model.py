"""M4-T10 S2-B r6 phase C (DC-T10S2B-OBS r6 R4, M4-M6, A1.9, C9, C11): the sealed Model, the converters that read nothing
else, and the reduced run protocol.

- M5, C15: a Model is built by read_run alone, from a bound report; a replaced, rebuilt or mutated one is OBSERVATION_INVALID.
- C9: tui_rules.TRACE names every Model field's producer lines and their class (schema.rs LINES'); no class V, none unnamed.
  An edit of a line changes only the Model fields that name it.
- M6: no converter, nor a function it reaches, loads a name outside a pinned list; tui_rules.OUTPUTS names each output's
  Model fields, and an edit of a field changes only the outputs that name it.
- R4: tui_rules.R4 covers exactly the lifecycle lines (schema.rs LINES' class D, stop and hangup of an unreleased driver)
  and the five section lines its rows hold to them (SECTION); each row refuses its own edits by its name, and without the
  row nothing else says so.
- R5: the docs view's tables (docs/m4-fixture-verification.md) are the code's.
- r5 M4: one process in two runs of a round is refused, for each producer alone.
Synthetic logs (test_m4measure_tui); the real runs are the Rust tests'."""
import copy, dataclasses, dis, inspect, re, sys, types, unittest
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
EXAMPLE = ROOT / 'crates/hoh-app/examples/m4_measure'
sys.path.insert(0, str(PKG))
import derive, tui_bind, tui_path, tui_rules  # noqa: E402
from test_m4measure_bound import CONVERTERS, outputs  # noqa: E402
from test_m4measure_t10 import block_run  # noqa: E402
from test_m4measure_rebound import BOUNDS, binding, late  # noqa: E402
from test_m4measure_tui import (MS, S, DriverLog, ProxyLog, derived, drop, edit, five, insert, model, nth,  # noqa: E402
                                renumber, valid_run)

RECORDS = ('Model', 'Source', 'Attach', 'Request', 'Event', 'Sample', 'Sight', 'Shown', 'Detach')
RESERVED = ('enter', 'restore', 'lock_held', 'lock_free')     # S3-A's (A1.10)


def classes():
    """schema.rs LINES' class of each kind, `producer:kind`."""
    text = (EXAMPLE / 'schema.rs').read_text(encoding='utf-8')
    rows = re.findall(r'line\(Half::(\w+), "(\w+)", "[\w./]+:\d+", ([RDV]),', text)
    return {f'{half.lower()}:{kind}': cls for half, kind, cls in rows}


def leaves(m):
    """Each Model field's values, `Record.field` to the tuple of them over the model."""
    out = {}

    def walk(record):
        name = type(record).__name__
        for f in dataclasses.fields(record):
            value = getattr(record, f.name)
            if dataclasses.is_dataclass(value):
                walk(value)
            elif (name, f.name) in (('Model', 'requests'), ('Model', 'events'), ('Model', 'sights'), ('Model', 'shown')):
                for item in value:
                    walk(item)
            elif (name, f.name) == ('Model', 'samples'):
                for _, mine in value:
                    for item in mine:
                        walk(item)
            else:
                out.setdefault(f'{name}.{f.name}', []).append(value)
    walk(m)
    return out


def flat(value, path=()):
    """Each output of a converter, its place without list indexes and id or size keys, to the list of its values."""
    out = {}

    def walk(v, at):
        if '.'.join(at) in ('sent', 'timer', 'renderer', 'samples.timer', 'samples.start_reader', 'send_input', 'commands') \
                and not (at == ('commands',) and v and 'detach' not in path):
            out.setdefault('.'.join(at), []).append(v)
        elif isinstance(v, dict):
            for key, item in v.items():
                walk(item, at if len(at) == 1 and at[0] == 'by_id' and isinstance(item, dict) else at + (key,))
        elif isinstance(v, list):
            for item in v:
                walk(item, at)
        else:
            out.setdefault('.'.join(at), []).append(v)
    walk(value, ())
    return {k: v for k, v in out.items() if k != 'invalid'}


def reasons_alone(test, m):
    """The invalid model holds its reasons and nothing else: every other field is its declaration's own default, of its type
    (R-2054: None is no empty tuple)."""
    test.assertTrue(m.invalid)
    fields = [f for f in dataclasses.fields(tui_path.Model) if f.name != 'invalid']
    test.assertEqual({f.name: (type(getattr(m, f.name)), getattr(m, f.name)) for f in fields},
                     {f.name: (type(f.default), f.default) for f in fields})


class T10S2BR6CSealed(unittest.TestCase):
    """r5 M5, M6; C11."""

    def refused(self, m):
        for name in CONVERTERS:
            got = getattr(tui_path, name)(m)
            if name in ('cache_verdict', 'input_verdict'):
                self.assertEqual((got.get('status'), got.get('reason')), ('FAIL', 'OBSERVATION_INVALID'), name)
                why = got.get('error')
            else:
                why = got.get('invalid')
            self.assertIn("not the derivation's", ' '.join(why or []), name)
        got = tui_path.detach_verdict((m,) * 5)
        self.assertEqual((got.get('status'), got.get('reason')), ('FAIL', 'OBSERVATION_INVALID'))
        self.assertIn("not the derivation's", ' '.join(got['error']))

    def test_s2b_r6c_only_the_derivation_builds_a_model(self):
        for args in ((), (None,), (object(),)):
            with self.assertRaises(TypeError):
                tui_path.Model(*args)
        m = model(*valid_run())
        with self.assertRaises((TypeError, ValueError)):
            dataclasses.replace(m, invalid=())
        self.assertTrue(tui_path.sealed(m))

    def test_s2b_r6c_a_changed_model_is_observation_invalid(self):
        good = outputs(model(*valid_run()))

        def nested(m):
            object.__setattr__(m, 'requests', (dataclasses.replace(m.requests[0], watermark=99),) + m.requests[1:])

        def inside(m):
            object.__setattr__(m.samples[0][1][0], 'visible', m.samples[0][1][0].visible - 1)

        def rebuilt(m):
            new = object.__new__(tui_path.Model)
            for f in dataclasses.fields(m):
                object.__setattr__(new, f.name, getattr(m, f.name))
            object.__setattr__(new, 'driver', (1, 1))
            return new
        for what, change in (('a nested request replaced', nested), ('a sample\'s field set', inside),
                             ('a field set', lambda m: object.__setattr__(m, 'tui', (501, 77))),
                             ('true for a 1', lambda m: object.__setattr__(m.events[0], 'request', True)),
                             ('the requests taken away', lambda m: object.__setattr__(m, 'requests', ())),
                             ('an invalid model cleared', None), ('a model rebuilt', rebuilt)):
            with self.subTest(change=what):
                m = model(*valid_run())
                if change is None:
                    proxy, driver = valid_run()
                    m = model(edit(proxy, 'exit', status=1), driver)
                    object.__setattr__(m, 'invalid', ())
                else:
                    m = change(m) or m
                self.refused(m)
        self.assertEqual(outputs(model(*valid_run())), good)

    def test_s2b_r6c_an_invalid_model_holds_its_reasons_alone(self):
        proxy, driver = valid_run()
        for what, m in (('a refused report', model(edit(proxy, 'begin', capture_cap=1), driver)),
                        ('a lifecycle line', model(edit(proxy, 'exit', status=1), driver)),
                        ('a line of a section', model(edit(proxy, 'event', id=None), driver)),
                        ('a line that does not load', model(proxy[:-1], driver))):
            with self.subTest(case=what):
                reasons_alone(self, m)
        source = inspect.getsource(tui_path)
        self.assertEqual(len(re.findall(r'\bModel\(_SEAL', source)), 1, 'one place builds a model')

    def test_s2b_r6c_the_converters_load_only_the_pinned_names(self):
        # r5 M6: each converter and every module function it reaches; a name outside the list (a file, a counter, a
        # mutable global, a look-back constant read here) fails.
        # Nor what an object says of itself (C20): no repr, no str() of one, no isinstance.
        functions = {'_why', 'sealed', '_digest', '_canonical', '_attempt', 'cache_facts', 'detach_sample', 'input_samples',
                     'load_under', 'event_rows'}
        pinned = functions | {'Model', 'result', 'judge', 'tui_judge', '_DERIVED', '_RECORDS', 'hashlib', 'fields',
                              'all', 'any', 'bool', 'dict', 'enumerate', 'getattr', 'int', 'len', 'list', 'map', 'next', 'set',
                              'sorted', 'str', 'tuple', 'type', 'vars', 'zip', 'TypeError'}
        seen, loaded, todo = set(), set(), list(CONVERTERS) + ['detach_verdict']

        def names(code):
            got = {i.argval for i in dis.get_instructions(code)
                   if i.opname in ('LOAD_GLOBAL', 'LOAD_NAME', 'STORE_GLOBAL', 'DELETE_GLOBAL', 'IMPORT_NAME')}
            for const in code.co_consts:
                if isinstance(const, types.CodeType):
                    got |= names(const)
            return got
        while todo:
            name = todo.pop()
            if name in seen:
                continue
            seen.add(name)
            got = names(getattr(tui_path, name).__code__)
            loaded |= got
            todo += [n for n in got if isinstance(getattr(tui_path, n, None), types.FunctionType)
                     and getattr(tui_path, n).__module__ == 'tui_path']
        self.assertEqual(loaded - pinned, set())
        self.assertEqual(seen - set(CONVERTERS) - {'detach_verdict'}, functions - set(CONVERTERS))
        # The module's converters are these and no other public function takes a Model.
        public = {n for n, f in vars(tui_path).items() if isinstance(f, types.FunctionType) and f.__module__ == 'tui_path'
                  and any(p.annotation == 'Model' for p in inspect.signature(f).parameters.values()) and not n.startswith('_')}
        self.assertEqual(public, set(CONVERTERS))

    def test_s2b_r6c_the_detach_sample_takes_the_commands_of_its_window(self):
        # r5 M6: an attempt is the sample's when it overlaps [Enter - 1 s, the TUI's exit], both instants included.
        def run(enter):
            p, d = ProxyLog(), DriverLog()
            d.attach()
            d.end_phase(2 * S)
            c = p.conn(5 * S)
            p.response(p.request(c, '/v1/commands', method='POST', length=180, command=('CancelRun', 'c9')), 5 * S + MS, body=2)
            p.close(c, 5 * S + 2 * MS)
            d.detach(enter)
            p.end(max(enter, 5 * S) + 600 * MS)
            d.finish(p.t)
            m = model(p.lines, d.lines)
            self.assertEqual(m.invalid, ())
            return m
        [r] = [r for r in run(6 * S).requests if r.command is not None]
        for what, enter, taken in (('ended 1 s before the Enter', r.end + S, True), ('1 ns earlier', r.end + S + 1, False),
                                   ('started at the exit', r.start - 400 * MS, True), ('1 ns later', r.start - 400 * MS - 1, False)):
            with self.subTest(attempt=what):
                self.assertEqual(tui_path.detach_sample(run(enter))['commands'],
                                 [{'name': 'CancelRun', 'command_id': 'c9'}] if taken else [])

    def test_s2b_r6c_one_process_is_in_one_run_of_the_round(self):
        # r5 M4: each producer's identity repeated alone, before any other field of the sample is read.
        self.assertEqual(tui_path.detach_verdict(five())['status'], 'PASS')
        for role, change in (('proxy', dict(ident=(900, 91))), ('driver', dict()), ('TUI', dict())):
            with self.subTest(role=role):
                runs = list(five())
                proxy, driver = valid_run(k=1, ident=change.get('ident', (901, 92)))
                if role == 'driver':
                    driver = edit(driver, 'begin', pid=300, start_time=40)
                if role == 'TUI':
                    driver = edit(edit(edit(driver, 'tui', pid=500, start_time=77), 'registered', pid=500, start_time=77),
                                  'child', pid=500)
                runs[1] = model(proxy, driver)
                self.assertEqual(runs[1].invalid, ())
                got = tui_path.detach_verdict(tuple(runs))
                self.assertEqual(got.get('reason'), 'OBSERVATION_INVALID', got)
                self.assertEqual(got['error'], [f'detach.runs: runs 0 and 1 are not two runs: one {role}'])


class T10S2BR6CTrace(unittest.TestCase):
    """C9: every Model field and every converter output has its source, and no other."""

    def test_s2b_r6c_every_model_field_names_its_lines_and_class(self):
        fields = {f'{r}.{f.name}' for r in RECORDS for f in dataclasses.fields(getattr(tui_path, r))}
        fields -= {'Model.invalid', 'Model.source', 'Model.attach', 'Model.requests', 'Model.events', 'Model.samples',
                   'Model.detach', 'Model.sights', 'Model.shown'}
        self.assertEqual(set(tui_rules.TRACE), fields)
        table, record = classes(), derive.replay_record('', '', [])
        for name, row in tui_rules.TRACE.items():
            with self.subTest(field=name):
                self.assertTrue(row.of)
                for place in row.of + row.by:
                    half, kind, field = re.fullmatch(r'(\w+):(\w+)(?:\.(\w+))?', place).groups()
                    if half == 'record':
                        self.assertIn(kind, record)
                        continue
                    declared = tui_path.GRAMMAR[half][kind]
                    self.assertIn(field, {f.name for f in declared.fields} | {'mono_ns', 'seq'} | ({'of'} if declared.of else set()))
                    if place in row.of:
                        self.assertEqual(row.class_, 'S3-A' if kind in RESERVED else table[f'{half}:{kind}'])
                if row.of[0].startswith('record:'):
                    self.assertEqual(row.class_, 'D')

    @staticmethod
    def spread(proxy, driver):
        """The run with every stamp of a log its own (the synthetic lines share some, each a whole millisecond): an edit of one
        by 1 keeps the order."""
        proxy, driver = copy.deepcopy(proxy), copy.deepcopy(driver)
        for log in (proxy, driver):
            for line in log:
                line['mono_ns'] += line['seq']
                if line['kind'] == 'settle':
                    line['stable_mono_ns'] = [x for x in log[:line['seq']] if x['kind'] == 'out'][-1]['mono_ns']
        return proxy, driver

    def runs(self):
        """(proxy, driver) logs, each a valid run: an ordinary one; a t10-block one; one with each way a request ends."""
        yield self.spread(*valid_run())
        yield self.spread(*block_run())
        p, d = ProxyLog(), DriverLog()
        d.attach()
        d.key('char', '> a', 2 * S)
        d.key('char', '> ab', 3 * S, status='timeout')
        d.key('char', '> abc', 6 * S)
        d.end_phase(7 * S)
        a = p.conn(1250 * MS)
        r = p.request(a, '/v1/runs/r1')
        p.response(r, 1260 * MS, body=40, watermark=5)
        p.close(a, 1270 * MS)
        for at, ends in ((3000, ('client_eof', 'client_close')), (4000, ('host_eof', 'client_shut')), (5000, ())):
            c = p.conn(at * MS)
            p.request(c, '/v1/commands', method='POST', command=('SendInput', f'c{at}'))
            for k, kind in enumerate(ends):
                p.add(kind, (at + 10 * (k + 1)) * MS, of=c)
            p.add('relay_end', (at + 100) * MS, of=c)
        p.end(8 * S)
        d.finish(p.t)
        yield self.spread(p.lines, d.lines)

    def edits(self, raw):
        """Each field of each line edited within its type, `mono_ns` and `of` too: (kind.field, the log)."""
        named = {(kind, f.name): f.values for kinds in tui_path.GRAMMAR.values() for kind, k in kinds.items()
                 for f in k.fields if f.kind == 'enum'}
        for i, line in enumerate(raw):
            for field, value in line.items():
                if field in ('seq', 'kind') or value is None:
                    continue
                if isinstance(value, bool):
                    new = [not value]
                elif isinstance(value, int):
                    new = [value + 1, value - 1]
                elif isinstance(value, str):
                    new = [value + 'x', value[:-1], 'late', *(['f' * 64] if field == 'data_sha256' else []),
                           *([str(int(value) + 1)] if value.isdigit() and field != 'data_sha256' else []),
                           *(v for v in named.get((line['kind'], field), ()) if v != value)]
                elif isinstance(value, dict):
                    new = [dict(value, limit='201'), dict(value, after='4')]
                else:
                    new = [value[:-1] + [value[-1] + 1]] if value and isinstance(value[-1], int) else []
                for v in new:
                    yield f'{line["kind"]}.{field}', raw[:i] + [dict(line, **{field: v})] + raw[i + 1:]

    def test_s2b_r6c_an_edit_changes_only_the_fields_that_name_its_line(self):
        changed, accepted = {}, 0
        sources = {field for field in tui_rules.TRACE if field.startswith('Source.')}
        for proxy, driver in self.runs():
            base = leaves(model(proxy, driver))
            self.assertEqual(model(proxy, driver).invalid, ())
            for half, raw in (('proxy', proxy), ('driver', driver)):
                for place, log in self.edits(raw):
                    m = derived(log, driver) if half == 'proxy' else derived(proxy, log)
                    if m.invalid:
                        continue
                    accepted += 1
                    got = leaves(m)
                    # What it is from is the binding's, whatever line was edited (R-2053): the same executable, and each
                    # digest the one of the file that is bound now; another log is another report.
                    self.assertEqual({field: got.get(field) for field in sources}, binding(), f'{half}:{place}')
                    self.assertEqual(got['Source.executable_sha256'], base['Source.executable_sha256'])
                    self.assertNotEqual(got['Source.replay_sha256'], base['Source.replay_sha256'])
                    for field in (set(base) | set(got)) - sources:
                        if field in tui_rules.TRACE and got.get(field) != base.get(field):
                            changed.setdefault(field, set()).add(f'{half}:{place}')
        self.assertGreater(accepted, 200)
        for field, places in changed.items():
            row = tui_rules.TRACE[field]
            self.assertEqual(places - set(row.of) - set(row.by), set(), field)
        # Each declared value source moves its field, where an edit of it alone is still a run.
        bound = {f for f, row in tui_rules.TRACE.items() if set(row.of) & changed.get(f, set())}
        fixed = set(tui_rules.TRACE) - bound
        self.assertEqual(fixed, FIXED, 'each of these is held by a comparison: an edit of one line alone is refused')

    def test_s2b_r6c_every_output_names_its_model_fields(self):
        self.assertEqual(set(tui_rules.OUTPUTS), set(CONVERTERS) | {'detach_verdict'})
        facts = [n for n in tui_rules.OUTPUTS if not any(v and v[0].endswith('()') for v in tui_rules.OUTPUTS[n].values())]
        self.assertEqual(sorted(facts), ['anchor_facts', 'attach_window', 'cache_facts', 'command_facts', 'detach_sample',
                                         'event_facts', 'input_samples', 'marker_facts', 'pace_facts'])
        # The scenario t10-block's own converters on such a run, the others on an ordinary one with its detach.
        block = ['anchor_facts', 'event_facts', 'marker_facts', 'pace_facts']
        self.outputs_name_their_fields(model(*valid_run()), [n for n in facts if n not in block])
        self.outputs_name_their_fields(model(*block_run()), block)

    def outputs_name_their_fields(self, m, facts):
        self.assertEqual(m.invalid, ())

        def all_outputs(m):
            return {f'{n}.{k}': v for n in facts for k, v in flat(getattr(tui_path, n)(m), (n.split('_')[0],)).items()}
        base = all_outputs(m)
        self.assertEqual(set(base), {f'{n}.{k}' for n in facts for k in tui_rules.OUTPUTS[n]})
        changed = {}
        for field, new in self.other_fields(m):
            # What the converters do with each value, if it were a bound run's: nothing seals such a model (C15), so the
            # check is asked to say yes here.
            self.assertFalse(tui_path.sealed(new), field)
            with mock.patch.object(tui_path, 'sealed', return_value=True):
                got = all_outputs(new)
            for place in set(base) | set(got):
                if got.get(place) != base.get(place):
                    changed.setdefault(place, set()).add(field)
        for name in facts:
            for place, fields in tui_rules.OUTPUTS[name].items():
                with self.subTest(output=f'{name}.{place}'):
                    got = changed.get(f'{name}.{place}', set())
                    self.assertLessEqual(got, set(fields))
                    if fields:
                        self.assertTrue(got, 'no edit of its fields moved it')

    def other_fields(self, m):
        """`m` with each field of each record given another value of its type, one at a time."""
        def others(value):
            if isinstance(value, bool):
                return [not value]
            if isinstance(value, int):
                return [value + 1]
            if isinstance(value, str):
                return [value + 'x']
            if isinstance(value, tuple):
                return [value[:i] + (new,) + value[i + 1:] for i, item in enumerate(value) for new in others(item)]
            return [1]

        def put(record, name, value):
            new = copy.copy(record)
            object.__setattr__(new, name, value)
            return new

        def edited(record):
            """`record` with one field another value: (Record.field, the record)."""
            for f in dataclasses.fields(record):
                value = getattr(record, f.name)
                if f.name == 'command' and value is None:
                    continue                     # a request of another kind made a command: another run, not another value
                for new in [(0, 1)] if f.name == 'range' and value is None else others(value):
                    yield f'{type(record).__name__}.{f.name}', put(record, f.name, new)
        for name in ('driver', 'tui', 'proxy', 'boot', 'sent', 'paced'):
            for new in others(getattr(m, name)):
                yield f'Model.{name}', put(m, name, new)
        if m.paced:                                        # an input fewer: another value of no input's
            yield 'Model.paced', put(m, 'paced', ((m.paced[0][0], m.paced[0][1][:-1]),) + m.paced[1:])
        for name in ('attach', 'detach'):
            for field, record in edited(getattr(m, name)):
                yield field, put(m, name, record)
        for name in ('requests', 'events', 'sights', 'shown'):
            items = getattr(m, name)
            for i, item in enumerate(items):
                for field, record in edited(item):
                    yield field, put(m, name, items[:i] + (record,) + items[i + 1:])
        size, mine = m.samples[0]
        for field, record in edited(mine[0]):
            yield field, put(m, 'samples', ((size, (record,) + mine[1:]),) + m.samples[1:])


# Held by another line or record, so no edit of one line alone moves them: the report's digests (the binding's: A1.7); the
# three identities and the two boots (R4 compares each with another line); the stable time (the last out line's stamp); a
# size (each frame names it too); an event's seq (its id and its data name it); the seq a sight names (its frame's); what is a
# line's place in its log (its seq, the order).
FIXED = {'Source.replay_sha256', 'Source.executable_sha256', 'Source.captures', 'Model.tui', 'Model.proxy', 'Model.boot',
         'Attach.child_pid', 'Attach.stable', 'Model.sent', 'Sample.size', 'Sample.id', 'Sample.frame_index', 'Sight.size',
         'Request.conn', 'Request.seq', 'Request.ended_by', 'Event.request', 'Event.seq', 'Sight.event', 'Shown.size'}


# The lines of a section that a row of R4 holds to a lifecycle line: the release (the section's first line of a released
# driver), the three lines of the registration, the relay's end (its bound is the stop's).
SECTION = {'driver:release', 'driver:child', 'driver:tui', 'driver:registered', 'proxy:relay_end'}


class T10S2BR6CProtocol(unittest.TestCase):
    """R4: the run protocol on the lifecycle lines, each row a named refusal."""

    def test_s2b_r6c_the_table_covers_exactly_the_lifecycle_lines(self):
        table = {f'{k}' for k, cls in classes().items() if cls == 'D'}
        unreleased = re.search(r'pub const UNRELEASED: \[\(&str, Class\); \d+\] = \[([^;]*)\];',
                               (EXAMPLE / 'schema.rs').read_text(encoding='utf-8'))[1]
        table |= {f'driver:{k}' for k in re.findall(r'\("(\w+)", D\)', unreleased)}
        self.assertEqual({line for rule in tui_rules.R4 for line in rule.lines}, table | SECTION)
        self.assertEqual(len({rule.name for rule in tui_rules.R4}), len(tui_rules.R4))
        for rule in tui_rules.R4:
            self.assertTrue(rule.says.strip(), rule.name)
            self.assertFalse(any(line.split(':')[1] in RESERVED for line in rule.lines), rule.name)

    def test_s2b_r6cf1_r1908_each_row_names_lines_its_check_reads(self):
        read = []

        class Asked(tui_rules.Logs):
            def all(self, producer, kind):
                read.append(f'{producer}:{kind}')
                return super().all(producer, kind)
        logs = Asked(*(tui_path.load(raw, half)[0] for raw, half in zip(valid_run(), ('proxy', 'driver'))))
        for rule in tui_rules.R4:
            with self.subTest(row=rule.name):
                read.clear()
                rule.check(logs)
                self.assertTrue(rule.lines, 'it names no line')
                self.assertEqual(set(rule.lines) - set(read), set(), 'named and not read')

    def cases(self):
        """Each row's edits of a valid run: (the row, what, proxy, driver)."""
        p, d = valid_run()
        stop, swap = nth(p, 'stop')['seq'], nth(p, 'swap_back')['seq']
        last = [x for x in p if x['kind'] == 'relay_end'][-1]
        accept = [x for x in p if x['kind'] == 'accept']
        hangup = nth(d, 'hangup')['seq']

        def moved(lines, at, to):
            """The line of seq `at` right after the one of seq `to`, its stamp that one's."""
            rest = [x for x in lines if x['seq'] != at]
            k = next(i for i, x in enumerate(rest) if x['seq'] == to)
            return renumber(rest[:k + 1] + [dict(lines[at], mono_ns=rest[k]['mono_ns'])] + rest[k + 1:])

        def drop_one(lines, seq):
            return drop(lines, lambda x: x['seq'] == seq)
        boot = '5b1c0000-0000-4000-8000-000000000002'
        yield 'proxy.stop', 'no stop', drop_one(p, stop), d
        yield 'proxy.stop', 'two stops', insert(p, stop, {'kind': 'stop'}), d
        yield 'proxy.accept', 'a connection after the stop', self.late_accept(p, stop), d
        yield 'proxy.relay', 'no end of a relay', drop_one(p, last['seq']), d
        yield 'proxy.relay', 'an accept alone', insert(p, accept[-1]['seq'], {'kind': 'accept'}), d
        yield 'proxy.relay', 'two ends', insert(p, last['seq'], dict(last)), d
        yield 'proxy.swap_back', 'the names not exchanged back', edit(p, 'swap_back', restored=False), d
        yield 'proxy.swap_back', 'no exchange', drop_one(p, swap), d
        yield 'proxy.swap_back', 'a relay\'s end after it', moved(p, last['seq'], swap), d
        yield 'proxy.exit', 'a failure', edit(p, 'exit', status=1), d
        yield 'driver.start', 'no plan', p, drop_one(d, 1)
        yield 'driver.start', 'no proxy', p, drop(d, lambda x: x['kind'] in ('proxy', 'proxy_exit'))
        yield 'driver.start', 'the proxy before the plan', p, moved(d, 2, 0)
        yield 'driver.start', 'two plans', p, insert(d, 5, dict(d[1]))
        yield 'driver.stop', 'a stop', p, insert(d, hangup - 1, {'kind': 'stop', 'why': 'signal'})
        yield 'driver.release', 'a driver never released', p, self.unreleased(d)
        yield 'driver.release', 'a phase before the release', p, moved(d, 4, 2)
        yield 'driver.registered', 'another child (R-503)', p, edit(d, 'child', pid=501)
        yield 'driver.registered', 'another registration (R-509)', p, edit(d, 'registered', start_time=78)
        yield 'driver.hangup', 'no hangup', p, drop_one(d, hangup)
        yield 'driver.hangup', 'a line of the section after it', p, insert(
            d, hangup, {'kind': 'out', 'read_ns': 1, 'offset': 10 ** 9})
        yield 'driver.tui_exit', 'no end of the TUI', p, drop_one(d, nth(d, 'tui_exit')['seq'])
        yield 'driver.tui_exit', 'before the hangup', p, moved(d, hangup, nth(d, 'tui_exit')['seq'])
        yield 'driver.tui_exit', 'an exit code and a signal', p, edit(d, 'tui_exit', signal=1)
        yield 'driver.tui_exit', 'neither', p, edit(d, 'tui_exit', exit=None)
        yield 'driver.proxy_exit', 'a failure', p, edit(d, 'proxy_exit', exit=1)
        yield 'driver.proxy_exit', 'killed', p, edit(d, 'proxy_exit', killed=True)
        yield 'driver.proxy_exit', 'a signal', p, edit(d, 'proxy_exit', signal=9)
        yield 'driver.exit', 'a failure', p, edit(d, 'exit', status=1)
        yield 'driver.exit', 'not after the proxy\'s', p, insert(d, nth(d, 'proxy_exit')['seq'], {'kind': 'lock_free', 'of': nth(
            d, 'lock_held')['seq']})
        yield 'run.capture', 'the proxy without its capture', edit(p, 'begin', capture='off'), d
        yield 'run.capture', 'the driver without its capture', p, edit(d, 'begin', capture='off')
        yield 'run.boot', 'another boot', edit(p, 'begin', boot_id=boot), d
        yield 'run.boot', 'another time namespace', edit(p, 'begin', time_ns='time:[1]'), d
        yield 'run.proxy', 'another proxy', edit(p, 'begin', pid=999), d
        yield 'run.proxy', 'another start', edit(p, 'begin', start_time=92), d
        yield 'run.window', 'before the driver', edit(p, 'begin', mono_ns=100 * MS), d
        yield 'run.window', 'ready before it began', edit(p, 'begin', mono_ns=1060 * MS), d
        yield 'run.window', 'a connection before the spawn', edit(p, 'accept', mono_ns=1100 * MS), d
        yield 'run.stop_order', 'the stop one nanosecond before the TUI\'s end', edit(
            p, 'stop', mono_ns=nth(d, 'tui_exit')['mono_ns'] - 1), d
        for row, start, end, ns in BOUNDS:
            yield row, 'one nanosecond past it', *late((p, d), start, end, ns + 1)
        yield 'driver.tui_exit_bound', 'killed', p, edit(d, 'tui_exit', exit=None, signal=9, killed=True)
        yield 'run.identity', 'the driver its own TUI', p, edit(d, 'begin', pid=500, start_time=77)
        yield 'run.identity', 'the driver its own proxy', edit(p, 'begin', pid=300, start_time=40), edit(
            d, 'proxy', pid=300, start_time=40)

    def late_accept(self, p, stop):
        """A connection accepted, served and ended after the stop."""
        t = p[stop]['mono_ns']
        n = len(p)
        conn = [{'kind': 'accept', 'seq': n}, {'kind': 'connect', 'seq': n + 1, 'of': n},
                {'kind': 'relay_end', 'seq': n + 2, 'of': n, 'client_read': 0, 'host_written': 0, 'host_read': 0,
                 'client_written': 0, 'unfinished_response': 0, 'unfinished_request': 0}]
        return renumber(p[:stop + 1] + [dict(x, mono_ns=t) for x in conn] + p[stop + 1:])

    def unreleased(self, d):
        """A driver that never got its release: its own stop and hangup, the proxy's end."""
        keep = [x for x in d if x['kind'] in ('begin', 'plan', 'proxy', 'hangup', 'proxy_exit', 'exit')]
        return renumber(keep)

    def test_s2b_r6c_each_row_refuses_by_its_name_and_alone(self):
        seen = set()
        for name, what, proxy, driver in self.cases():
            with self.subTest(row=name, case=what):
                seen.add(name)
                m = model(proxy, driver)
                self.assertTrue(m.invalid, 'accepted')
                self.assertTrue(m.invalid[0].startswith(f'R4 {name}: '), m.invalid)
                # Without the row nothing refuses it by that name: the table is the one place that says it.
                rest = tuple(rule for rule in tui_rules.R4 if rule.name != name)
                with mock.patch.object(tui_rules, 'R4', rest):
                    self.assertFalse(' '.join(model(proxy, driver).invalid).startswith(f'R4 {name}: '))
        self.assertEqual(seen, {rule.name for rule in tui_rules.R4})
        self.assertEqual(model(*valid_run()).invalid, ())

    def test_s2b_r6c_capture_off_is_refused_by_every_converter(self):
        # B7: the perturbation A/B's flag, in both producers' begin lines: no converter takes such a run.
        for producer, (proxy, driver) in {
                'proxy': (edit(valid_run()[0], 'begin', capture='off'), valid_run()[1]),
                'driver': (valid_run()[0], edit(valid_run()[1], 'begin', capture='off'))}.items():
            m = model(proxy, driver)
            with self.subTest(off=producer):
                reasons_alone(self, m)
                self.assertEqual(m.invalid, (f'R4 run.capture: {producer} line 0 (begin): capture=off: the perturbation '
                                             'A/B\'s arm, never acceptance (B7)',))
                for name in ('attach_window', 'cache_facts', 'command_facts', 'detach_sample', 'input_samples'):
                    self.assertEqual(getattr(tui_path, name)(m)['invalid'], list(m.invalid), name)
                for verdict in (tui_path.cache_verdict(m), tui_path.input_verdict(m), tui_path.detach_verdict((m,))):
                    self.assertEqual((verdict['status'], verdict['reason']), ('FAIL', 'OBSERVATION_INVALID'))

    def test_s2b_r6c_the_detachs_kinds_stay_reserved(self):
        # A1.10: an S2-B run has none of S3-A's lines: its model is valid, its detach sample refused by name.
        proxy, driver = valid_run()
        m = model(proxy, drop(driver, lambda x: x['kind'] in RESERVED))
        self.assertEqual(m.invalid, ())
        self.assertEqual((m.detach.enter, m.detach.commands, m.detach.send_input), (None, (), None))
        self.assertIn('S3-A', ' '.join(tui_path.detach_sample(m)['invalid']))
        self.assertEqual(tui_path.detach_verdict((m,)).get('reason'), 'SAMPLE_INVALID')


DOCS = ROOT / 'docs/m4-fixture-verification.md'


def table(header):
    """The rows under the docs' table `header` (its first cell), each cell's backticked names and its text."""
    lines = DOCS.read_text(encoding='utf-8').split('\n')
    at = [i for i, line in enumerate(lines) if line.strip().startswith(f'| {header} |')]
    assert len(at) == 1, (header, at)
    rows = []
    for line in lines[at[0] + 2:]:
        if not line.strip().startswith('|'):
            return rows
        cells = [c.strip() for c in line.strip().strip('|').split(' | ')]
        rows.append([(re.findall(r'`([^`]+)`', c), c) for c in cells])


class T10S2BR6CDocs(unittest.TestCase):
    """Item (5), R5: the docs view's three tables are the code's, and it says for each converter field why an ordering
    that nothing checks cannot change it."""

    def test_s2b_r6c_the_docs_name_every_row_of_r4(self):
        rows = {names[0]: lines for (names, _), (lines, _), _ in table('R4 行（拒绝名）')}
        self.assertEqual(rows, {rule.name: list(rule.lines) for rule in tui_rules.R4})

    def test_s2b_r6c_the_docs_name_every_model_fields_source(self):
        rows = {}
        for (names, _), (_, class_), (of, _), (by, _) in table('模型字段'):
            for name in names:
                self.assertNotIn(name, rows)
                rows[name] = (class_, set(of), set(by))
        self.assertEqual(rows, {name: (f.class_, set(f.of), set(f.by)) for name, f in tui_rules.TRACE.items()})

    def test_s2b_r6c_the_docs_give_every_converter_field_its_ordering_reason(self):
        rows = {}
        for (names, _), (fields, _), (_, why) in table('转换函数的输出'):
            self.assertTrue(why, names)
            for name in names:
                self.assertNotIn(name, rows)
                rows[name] = set(fields)
        self.assertEqual(rows, {f'{converter}.{output}': set(fields) for converter, outputs in tui_rules.OUTPUTS.items()
                                for output, fields in outputs.items()})

    def test_s2b_r6c_the_docs_list_the_closed_reasons_and_the_calls_s2c_adds(self):
        text = DOCS.read_text(encoding='utf-8')
        self.assertIn('（' + '、'.join(f'`{r}`' for r in tui_bind.REASONS) + '）', text.replace('\n  ', ''))
        for call in ("tui_bind.bind_run(evidence, d, 'tui-<path>-<k>', deadline, say)",
                     "tui_path.read_run(evidence, 'tui-<path>-<k>')"):
            self.assertIn(call, text)
            self.assertIn(call, (ROOT / 'scripts/product/m4measure/tui_bind.py').read_text(encoding='utf-8'))
        self.assertIn('`foreign_thread`', text)
        # R-1656: the boundary the ADR names is the one there is.
        self.assertNotIn('tui_path.evidence', (ROOT / 'docs/adr/ADR-042.md').read_text(encoding='utf-8'))


if __name__ == '__main__':
    unittest.main()
