"""M4-T10 S2-B r6 phase B: the structural test of the driver's replayed section and its Env module (DC-T10S2B-OBS r6
Amendment 1 A1.6, Amendment 2 B9, Amendment 3 C1.3, C2.3 and C3), on test_m4measure_proxy_structure's helpers
(persistence_scan's lexer).

- The replayed section: `Section::new`, `Section::run` and `reader` in tui.rs and every function they reach by a call
  the lexer resolves in tui.rs, screen.rs, parts.rs, and the pure helpers of proxy.rs and proxy_replay.rs the section
  imports; the Env calls excepted (`self.env.x(..)` in a `Section` method, `env.x(..)` on an Env-bounded parameter).
  Every listed call kind (test_m4measure_proxy_structure's WATCHED and families, plus EXTRA: the driver's file, /proc
  and PTY helpers, the flag store, a thread's join) made there is a hit unless
  ALLOWED_SECTION names it with its reason.
- A scenario's program (tui/detach.rs, tui/t05.rs, tui/t10.rs; S2C1-R-153) runs inside the section over its Env: every function of the
  file is scanned, reached or not. Its Env is `<x>.section.env`, `section` the one field of that name in the file, typed
  `Section<.., E>`; a call of the file's own method on `self`, on its `plan`, on `script` or on a block `b` of the plan is
  scanned in that body.
- The Env module (tui_env.rs): a listed call kind is made only in `impl Env for Live`, each method that makes one
  records it on every return path, or in a function ALLOWED names; the Replay makes none.
- HashMap and HashSet are hits by name in both.
- The closed lists are the code's: the lifecycle kinds (tui_replay.rs MAIN_KINDS) are the lines tui.rs writes outside
  the section, at the lines that write them; the decoder table (tui_env.rs, the docs) names each `C1.3 decoder` site.
- agy's round-5 call inventory (env-call-inventory.tsv): every driver row is an Env call kind or gone (INVENTORY).

What this test is: a LEXICAL TRIPWIRE, not a proof (Amendment 3 C3). The proof that the published journal is the
replayed code's is the replay's byte equality (C2, C5)."""
import functools, itertools, re, unittest
from helpers import ROOT

from test_m4measure_proxy_structure import BY_NAME, DIR, RECORDS, Source, hits_in, module_hits, owner_name

TUI, SCREEN, PARTS, PROXY, REPLAY = 'tui.rs', 'screen.rs', 'parts.rs', 'proxy.rs', 'proxy_replay.rs'
ENV, TUI_REPLAY = 'tui_env.rs', 'tui_replay.rs'
DOCS = ROOT / 'docs/m4-fixture-verification.md'
ROOTS = (('Section', 'new'), ('Section', 'run'), ('', 'reader'))
# The driver's own coarse helpers and the flag and thread calls, watched beside the proxy test's WATCHED: each reads or
# changes the world (files, /proc, the PTY), so the section makes it through the Env only.
EXTRA = frozenset({'wait_json', 'write_json', 'read_identity', 'open_pty', 'start_time', 'store', 'join', 'openpt',
                   'tcsetpgrp', 'kill_process', 'try_wait', 'wait_timeout', 'exists', 'metadata',
                   'poller_word', 'child_end', 'waitid', 'pidfd_open'})
# `file:fn:token` -> why the section's call is not the Env's: the section makes no nondeterministic call of its own.
ALLOWED_SECTION = {
    'tui.rs:Draft::text:join': 'the draft\'s lines joined into one string (slice::join), not a thread\'s join',
}
# The scenarios' programs: every module under tui/ but EIGHT, the `detach` command around its sections and the detach's system
# calls, which only the Env module makes (EXTRA).
SCENARIOS = ('tui/detach.rs', 'tui/t05.rs', 'tui/t10.rs')
EIGHT = 'tui/eight.rs'
# Each planted in a method of each program, with the token its hit names.
SCENARIO_MUTANTS = {
    'a file looked for past the Env': ('if std::path::Path::new("unlisted.json").exists() { return Ok(()); }', 'exists'),
    'a clock': ('let _t = std::time::Instant::now();', 'now'),
    'the driver\'s clock': ('let _t = crate::parts::mono_ns();', 'mono_ns'),
    'a file read': ('let _ = std::fs::read("x");', 'read'),
    'a sleep': ('std::thread::sleep(std::time::Duration::from_millis(1));', 'sleep'),
    'an environment read': ('let _ = std::env::var("HOH_X");', 'var'),
    'a local named env': ('let env = std::fs::File::open("x")?; let _ = env.metadata();', 'metadata'),
    'a plan that is a file': ('let plan = std::fs::File::options(); let _ = plan.open("x");', 'open'),
    'a HashMap': ('let _m: std::collections::HashMap<u8, u8> = std::collections::HashMap::new();', 'HashMap'),
}
# `file:fn:token` -> why the call in the Env module is not made in a recording method of Live.
ALLOWED = {}
# Live::received records the receive of recv and try_recv (its one exit: the `rec` call before its tail).
LIVE_RECORDS = RECORDS | {'received'}
ANCHOR = '        self.after(input, id, &outcome, step.require)'
# agy's tui.rs mutants (rounds 4 and 5: s2b-design4-agy-evidence/structural-test-mutants.json, s2b-design5-agy-
# evidence/structural-test-env-mutants.json), the DC's list "phase B" of phase A, then this phase's own: injected in
# Section::key (agy's anchor), each with the token its hit names.
DRIVER_MUTANTS = {
    'M6_unwrapped_pty_resize_ioctl': ('let _ = rustix::termios::tcsetwinsize(&*master, winsize(phase.size));',
                                      'tcsetwinsize'),
    'M7_unwrapped_pty_readv': ('let _ = rustix::io::readv(&*master, &mut []);', 'readv'),
    'M9_clock_mono_ns': ('let _t = parts::mono_ns();', 'mono_ns'),
    'M15_env_var_os_outside_env': ('let _v = std::env::var_os("HOH_X");', 'var_os'),
    'a receive past the Env': ('let _ = self.rx.recv_timeout(Duration::from_millis(1));', 'recv_timeout'),
    'a PTY write past the Env': ('let _ = rustix::io::write(&*master, &bytes);', 'write'),
    'the signal flag past the Env': ('let _ = self.term.load(Ordering::SeqCst);', 'load'),
    'a file wait past the Env': ('let _ = wait_json(&path, limit, &term);', 'wait_json'),
    'a file write past the Env': ('let _ = write_json(&path, &value);', 'write_json'),
    'a /proc readback past the Env': ('let _ = read_identity(1, "", &master);', 'read_identity'),
    'a sleep': ('std::thread::sleep(Duration::from_millis(1));', 'sleep'),
    'a clock through a free function': ('let _ = clock();', 'read_to_string'),
    'a clock named as a value': ('let _f: fn() -> i64 = parts::mono_ns;', 'mono_ns'),
    'a local named env': ('let env = &*master; let _ = env.read(&mut buf);', 'read'),
    'a HashMap': ('let _m: std::collections::HashMap<u8, u8> = std::collections::HashMap::new();', 'HashMap'),
}
# agy's inventory of the driver's call sites (round 5, env-call-inventory.tsv, tui.rs rows at its tree): the symbol ->
# the Env call that makes it now (tui_env.rs), or why it is gone.
INVENTORY = {
    'reader stop.load': 'stop', 'reader poll': 'poll', 'reader read': 'read', 'reader mono_ns (at)': 'clock',
    'reader tx.send': 'send', 'reader mono_ns (end)': 'clock', 'Journal::line mono_ns': 'line',
    'Journal::line write_all': 'line', 'run stop line': 'line', 'Driver::new mono_ns (last_parsed)': 'clock',
    'release line': 'line', 'wait_file tui-registered.json': 'wait_file', 'start_reader spawn': 'start_reader',
    'attach line': 'line', 'spawn': 'spawn_tui', 'publish /proc stat, exe, start_time, tcgetpgrp': 'tui_identity',
    'publish tui.json': 'publish', 'feed sleep (parse_delay)': 'line', 'next term.load': 'term',
    'next mono_ns': 'clock', 'next recv_timeout': 'recv', 'next_ready try_recv': 'try_recv',
    'settle mono_ns': 'clock', 'hold write_json': 'write_file', 'hold, unhold wait_file': 'wait_file',
    'write_input sleep (write_delay), write': 'write', 'resize tcsetwinsize': 'set_winsize',
    'finish reader_stop.store': 'stop_reader', 'finish join': 'join_reader', 'finish master closed': 'close',
    'hangup line': 'line',
}


@functools.lru_cache(maxsize=None)
def parsed(name, text=None):
    return Source(name, text, owner='Section', extra=EXTRA)


def sources(tui_text=None):
    return {name: parsed(name, tui_text if name == TUI else None) for name in (TUI, SCREEN, PARTS, PROXY, REPLAY)}


def imported(tui):
    """The free functions tui.rs takes from another module of the example by `use crate::m::{f, ..}`."""
    names = {}
    for module, items in re.findall(r'\buse\s+crate::(\w+)::([^;]+);', tui.code):
        for name in re.findall(r'\w+', items):
            names[name] = f'{module}.rs'
    return names


def section(files):
    """The replayed section: (source, fn, the call sites resolved to a function of the section)."""
    tui = files[TUI]
    uses = imported(tui)

    def find(how, name, qual, here, at):
        out = []
        for fname, src in files.items():
            for f in src.fns:
                if f[4] != name:
                    continue
                # A method by its name over the section's own types; a trait method (the Env's) never.
                if how == 'method' and f[2] and not f[3] and fname in (TUI, SCREEN):
                    out.append((fname, f))
                elif how == 'path' and f[2] and (f[2] == qual or (qual == 'Self' and f[2] == here)):
                    out.append((fname, f))
                elif how == 'path' and not f[2] and fname == f'{qual}.rs':
                    out.append((fname, f))
                elif how == 'free' and not f[2] and fname in (at, uses.get(name) if at == TUI else at):
                    out.append((fname, f))
        return out

    todo = [(TUI, f) for f in tui.fns if (f[2], f[4]) in ROOTS]
    seen = set()
    while todo:
        fname, f = todo.pop()
        if (fname, f[0]) in seen:
            continue
        seen.add((fname, f[0]))
        src, resolved = files[fname], set()
        for s, name, how, qual in src.calls(f[0], f[1]):
            if how == 'method' and src.env_call(f, s):
                continue
            found = find(how, name, qual, f[2], fname)
            # A watched helper is a hit where it is called (EXTRA), not only where it makes its calls.
            if found and not src.watched(name):
                resolved.add(s)
            todo += found
        yield src, f, resolved


def section_hits(tui_text=None):
    out, reached = [], []
    for src, f, resolved in section(sources(tui_text)):
        reached.append(f'{src.name}:{owner_name(f)}')
        out += hits_in(src, f, ALLOWED_SECTION, resolved)
    return sorted(set(out)), sorted(set(reached))


def env_hits(text=None):
    return module_hits(Source(ENV, text, owner='Section', extra=EXTRA), ALLOWED, LIVE_RECORDS)


def section_env(src, s):
    """Whether the method call at `s` is on the section's Env as a scenario reaches it: `<x>.section.env.name(`, the file
    having one field `section`, the section's."""
    fields = re.findall(r"\bsection\s*:\s*([^,;)]+)", src.code)
    typed = fields and all(re.fullmatch(r"&\s*(?:'\w+\s+)?mut Section<'\w+", t.strip()) for t in fields)
    return bool(typed) and re.search(r'\b\w+\s*\.\s*section\s*\.\s*env\s*\.\s*$', src.code[:s]) is not None


def own_method(src, f, s, name):
    """Whether the method call at `s` is of the file's own `name`, whose body is scanned: on `self`, on `plan` bound to
    `self.plan`, on `script` bound to a `Script` here, or on `b`, a `Target` no `let` binds."""
    _, root = src.receiver(s)
    own = {(g[2], g[4]) for g in src.fns}
    owners = {'plan': ('Plan', r'self\s*\.\s*plan\s*;'), 'script': ('Script', r'Script\s*\{')}
    if src.receiver(s) == (None, 'self'):
        return (f[2], name) in own
    if src.receiver(s) == (None, 'b'):
        return ('Target', name) in own and not re.search(r'\blet\s+(?:mut\s+)?b\b', src.code[f[0]:f[1]])
    if src.receiver(s)[0] is not None or root not in owners:
        return False
    owner, bound = owners[root]
    lets = re.findall(r'\blet\b[^=;]*\b' + root + r'\b[^=;]*=\s*(' + bound + ')?', src.code[f[0]:f[1]])
    return bool(lets) and all(lets) and (owner, name) in own


def scenario_hits(name, text=None):
    """A scenario's program: its hits, and the Env methods it calls."""
    src = Source(name, text, owner='Script', extra=EXTRA)
    out, env = [], set()
    for f in src.fns:
        mine = set()
        for s, call, how, _ in src.calls(f[0], f[1]):
            if how == 'method' and section_env(src, s):
                env.add(call)
                mine.add(s)
            elif how == 'method' and own_method(src, f, s, call):
                mine.add(s)
        out += hits_in(src, f, {}, mine)
    out += [f'{name}:{src.line_of(s)} {n}' for s, n in src.names(0, len(src.code)) if src.by_name(n)]
    return sorted(set(out)), sorted(env)


def trait_methods(env):
    """The Env trait's methods (tui_env.rs)."""
    at = env.code.index('pub trait Env {')
    return re.findall(r'\bfn\s+(\w+)\(', env.code[at:env.code.index('\n}', at)])


class T10S2BR6DriverStructure(unittest.TestCase):
    """A1.6, B9 for the driver: its section and its Env module make every listed call through the Env."""

    def test_s2b_r6b_the_section_is_reached_from_the_roots(self):
        _, reached = section_hits()
        want = ['new', 'run', 'body', 'wait_file', 'phase', 'first_screen', 'plan', 'end_phase', 'start_tui',
                'publish_tui', 'feed', 'decoded', 'next', 'drain', 'next_ready', 'wait', 'settle', 'settle_logged',
                'settled', 'check_chain', 'hold', 'unhold', 'write_input', 'input_line', 'outcome', 'after', 'key',
                'resize', 'hang_up']
        for name in [f'tui.rs:Section::{n}' for n in want] + [
                'tui.rs:reader', 'tui.rs:stopped', 'tui.rs:parse_plan', 'tui.rs:validate_plan', 'tui.rs:Draft::apply',
                'tui.rs:Key::bytes', 'tui.rs:Key::predicate', 'screen.rs:Screen::feed', 'screen.rs:Screen::feed_each',
                'screen.rs:Screen::resize', 'screen.rs:Predicate::holds_at', 'screen.rs:editor_done',
                'proxy.rs:json_strings', 'proxy_replay.rs:digest']:
            self.assertIn(name, reached)
        # Every method of Section is the section: none is called from outside it only.
        self.assertEqual(sorted(x for x in reached if x.startswith('tui.rs:Section::')),
                         sorted({f'tui.rs:{owner_name(f)}' for f in Source(TUI).fns if f[2] == 'Section'}))
        for name in ('tui.rs:run', 'tui.rs:Driver::prepare', 'tui.rs:Driver::tear_down', 'tui.rs:open_pty'):
            self.assertNotIn(name, reached)

    def test_s2b_r6b_the_baseline_has_no_hit(self):
        self.assertEqual(section_hits()[0], [])
        self.assertEqual(env_hits(), [])
        # Each allowance is used and has its reason (one false friend of a thread's join; none in the Env module).
        self.assertEqual(ALLOWED, {})
        tui = Source(TUI)
        used = {f'{TUI}:{owner_name(f)}:{name}' for f in tui.fns for _, name, _, _ in tui.calls(f[0], f[1])}
        for key, why in ALLOWED_SECTION.items():
            self.assertIn(key, used)
            self.assertGreater(len(why), 20, key)

    def test_s2b_r6b_the_driver_mutants_are_each_a_named_hit(self):
        text = (DIR / TUI).read_text(encoding='utf-8')
        self.assertEqual(text.count(ANCHOR), 1)
        self.assertEqual(sum(name.startswith('M') for name in DRIVER_MUTANTS), 4, 'agy\'s driver mutants')
        for mutant, (snippet, token) in DRIVER_MUTANTS.items():
            with self.subTest(mutant=mutant):
                hits, _ = section_hits(text.replace(ANCHOR, f'        {snippet}\n{ANCHOR}', 1))
                self.assertTrue(any(f' {token} ' in h for h in hits), hits)

    def test_s2c_every_scenario_program_is_scanned_and_has_no_hit(self):
        # S2C1-R-153: a scenario runs inside the replayed section; a call past the Env in one is a call of the section.
        self.assertEqual(sorted(f'tui/{p.name}' for p in (DIR / 'tui').glob('*.rs')), sorted((*SCENARIOS, EIGHT)))
        # Of EIGHT the Env module takes the poller's link and these two calls, and no section and no program takes anything.
        used = {n: re.findall(r'\beight::(\{[^}]*\}|\w+)', parsed(n).code) for n in (*SCENARIOS, TUI, ENV)}
        self.assertEqual({n: u for n, u in used.items() if u}, {ENV: ['{Link, child_end, poller_word}']})
        methods = set(trait_methods(Source(ENV)))
        for name in SCENARIOS:
            with self.subTest(program=name):
                hits, env = scenario_hits(name)
                self.assertEqual(hits, [])
                self.assertLessEqual({'clock', 'line', 'term'} | ({'arm', 'edge', 'leave'} if 'detach' in name else {'write_file'}), set(env))
                self.assertLessEqual(set(env), methods)

    def test_s2c_a_call_past_the_env_in_a_scenario_is_a_named_hit(self):
        self.assertTrue(SCENARIOS, 'no scenario program is scanned')
        for name in SCENARIOS:
            text = (DIR / name).read_text(encoding='utf-8')
            anchor = '        if self.section.env.term() {\n'
            parts = text.split(anchor)
            self.assertGreater(len(parts), 1, name)
            for at, (mutant, (snippet, token)) in itertools.product(range(1, len(parts)), SCENARIO_MUTANTS.items()):
                with self.subTest(program=name, place=at, mutant=mutant):
                    planted = f'{anchor.join(parts[:at])}        {snippet}\n{anchor}{anchor.join(parts[at:])}'
                    self.assertEqual(len(planted), len(text) + len(snippet) + 9)
                    hits, _ = scenario_hits(name, planted)
                    self.assertTrue(any(f' {token} ' in h or h.endswith(f' {token}') for h in hits), hits)

    def test_s2b_r6b_env_module_mutants_are_each_a_named_hit(self):
        text = (DIR / ENV).read_text(encoding='utf-8')
        recorded = ('        self.stop.store(true, Ordering::SeqCst);\n'
                    '        self.rec("stop_store", &format!(",\\"pre\\":{pre}"));\n')
        early = '        let r = self.with_master(|fd| rustix::io::write(fd, bytes));\n'
        arm = '            Ok(0) => {\n                self.rec("read", &format!(",\\"len\\":{len},\\"r\\":\\"eof\\""));\n' \
              '            }\n'
        taken = '        self.rec(kind, &format!("{head}{body}"));\n'
        for point in (recorded, early, taken):
            self.assertEqual(text.count(point), 1, point)
        self.assertEqual(text.count(arm), 1)
        cases = {
            'a Live method that does not record its call':
                (text.replace(recorded, '        self.stop.store(true, Ordering::SeqCst);\n'),
                 'Live::stop_reader makes mono_ns and records nothing'),
            'an early return that records nothing':
                (text.replace(early, '        if bytes.len() == 1 { return Ok(0); }\n' + early),
                 'return in Live::write with no record before it'),
            'a clock read in the Replay':
                (text.replace("impl Env for Replay<'_> {\n", "impl Env for Replay<'_> {\n"
                              '    fn probe(&self) -> i64 { parts::mono_ns() }\n', 1), 'Replay::probe'),
            'a file read in the Replay':
                (text.replace("impl Env for Replay<'_> {\n", "impl Env for Replay<'_> {\n"
                              '    fn probe(&self) { let _ = std::fs::read("x"); }\n', 1), 'Replay::probe'),
            'a HashSet in the Env module':
                (text + '\nfn probe() { let _m = std::collections::HashSet::<u8>::new(); }\n', 'HashSet'),
        }
        for name, (mutated, word) in cases.items():
            with self.subTest(case=name):
                self.assertNotEqual(mutated, text)
                hits = env_hits(mutated)
                self.assertTrue(any(word in h for h in hits), hits)
        # `received` records for recv and try_recv: without its record the two receives would be unrecorded.
        live = next(f for f in Source(ENV).fns if owner_name(f) == 'Live::received')
        calls = [name for _, name, _, _ in Source(ENV).calls(live[0], live[1])]
        self.assertEqual(calls.count('rec'), 1)
        self.assertNotIn('return', Source(ENV).code[live[0]:live[1]])

    def test_s2b_r6b_the_lifecycle_kinds_are_the_closed_list(self):
        # C2.3: MAIN_KINDS names each kind tui.rs writes outside its section, at the line that writes it; the
        # section's lines go through its Env only.
        replay = (DIR / TUI_REPLAY).read_text(encoding='utf-8')
        table = re.findall(r'\("([a-z_]+)", "tui\.rs:(\d+)"\)', replay)
        tui = Source(TUI)
        tests = tui.text.index('#[cfg(test)]\nmod tests')
        written, inside = [], []
        for m in re.finditer(r'(\w+)(?:\s*)\.line\(\s*"([a-z_]+)"|append_line\(&self\.store, &journal, "([a-z_]+)"',
                             tui.text):
            if m.start() > tests:
                continue
            if m.group(1) == 'env':
                inside.append(m.group(2))
            else:
                written.append((m.group(2) or m.group(3), str(tui.line_of(m.start()))))
        self.assertEqual(sorted(table), sorted(written))
        self.assertEqual(len(table), 8)
        self.assertEqual(sorted(set(inside)), sorted({
            'release', 'phase', 'attach', 'child', 'tui', 'registered', 'input', 'out', 'frame', 'outcome', 'timeout',
            'settle', 'check', 'stop', 'hangup'}))
        # The kinds both write: a driver's that never got its release (their class differs then: schema.rs's one list).
        schema = (DIR / 'schema.rs').read_text(encoding='utf-8')
        unreleased = re.search(r'const UNRELEASED: \[\(&str, Class\); 2\] = \[\("(\w+)", D\), \("(\w+)", D\)\]', schema)
        self.assertEqual(set(unreleased.groups()), {k for k, _ in table} & set(inside))

    def test_s2b_r6b_the_drivers_journal_has_one_writer(self):
        # r5's "the driver's journal has one writer" on r6's code: a line is written by the store's `line` alone, under
        # its one lock (Live::line in the section, Driver::line outside it), the exit line by append_line; screen.rs
        # and the reader write none.
        tui, env = Source(TUI), Source(ENV)

        def callers(src, token):
            return sorted({owner_name(f) for f in src.fns for _, name, how, _ in src.calls(f[0], f[1])
                           if name == token})

        self.assertEqual([f for f in callers(env, 'line')], ['Live::line', 'Replay::line'])
        self.assertEqual(re.findall(r'self\.store\.line\(', tui.code), ['self.store.line('])
        self.assertEqual(callers(tui, 'append_line'), ['Driver::finish'])
        for src in (tui, env, Source(SCREEN)):
            self.assertEqual(callers(src, 'journal_line') + callers(src, 'writeln') + callers(src, 'write_all'), [])
        self.assertNotIn('.line("', Source(SCREEN).text)

    def test_s2b_r6b_the_decoder_table_names_each_call_site(self):
        # C1.3: the driver's decoders are a closed list, each named by file:line in the Decoder enum's doc and in the
        # docs' table; every `C1.3 decoder` comment is named in both, nothing else is.
        sites = set()
        for name in (TUI, TUI_REPLAY, ENV, SCREEN):
            for i, line in enumerate((DIR / name).read_text(encoding='utf-8').split('\n')):
                if line.lstrip().startswith('// C1.3 decoder'):
                    sites.add(f'{name}:{i + 1}')
        self.assertEqual(len(sites), 4)
        env = (DIR / ENV).read_text(encoding='utf-8')
        enum_doc = env[env.index("/// The driver's decoders"):env.index('pub enum Decoder')]
        docs = DOCS.read_text(encoding='utf-8')
        at = docs.index('| 驱动的解码器（`tui_env::Decoder`）')
        table = docs[at:docs.index('\n\n', at)]
        for where in (enum_doc, table):
            self.assertEqual(set(re.findall(r'\btui(?:_replay|_env)?\.rs:\d+', where)), sites, where[:80])
        # Every decoder is fed by the code: the enum's variants are the marked sites'.
        variants = re.findall(r'^    (\w+),$', env[env.index('pub enum Decoder'):env.index('impl Decoder')], re.M)
        code = ''.join((DIR / n).read_text(encoding='utf-8') for n in (TUI, TUI_REPLAY))
        self.assertEqual(sorted(variants), sorted(re.findall(r'// C1\.3 decoder (\w+)', code)))

    def test_s2b_r6b_every_inventoried_call_is_an_env_call_that_live_and_replay_make(self):
        env = Source(ENV)
        methods = set(trait_methods(env))
        self.assertLessEqual(set(INVENTORY.values()), methods)
        # Beyond the inventory: the starting state and the plan file (B9), and the dry replay's scan (C1.3).
        self.assertEqual(methods - set(INVENTORY.values()), {'start', 'read_plan', 'scanning', 'decoded',
                                                             'arm', 'edge', 'leave'})     # S3-A R4: the detach's
        for owner in ('Live', 'Replay'):
            self.assertEqual({f[4] for f in env.fns if (f[2], f[3]) == (owner, 'Env')}, methods, owner)
        # The replay consumes a record for every call but the scan's two.
        for f in env.fns:
            if (f[2], f[3]) == ('Replay', 'Env') and f[4] not in ('scanning', 'decoded'):
                body = env.code[f[0]:f[1]]
                self.assertTrue(re.search(r'\.calls\s*\.(?:take|line)\(', re.sub(r'\s+', ' ', body).replace(' .', '.')),
                                f[4])
        # HashMap and HashSet by name, over the section's whole files and the replay's.
        for name in (TUI, SCREEN, ENV, TUI_REPLAY):
            src = Source(name)
            self.assertEqual([n for _, n in src.names(0, len(src.code)) if n in BY_NAME], [], name)


if __name__ == '__main__':
    unittest.main()
