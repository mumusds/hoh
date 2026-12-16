"""M4-T10 S2-B r6 phase A: the structural test of the proxy's replayed section and its Env module (DC-T10S2B-OBS r6
Amendment 1 A1.6, Amendment 2 B9), on persistence_scan's lexer (split_rust, cfg_test_spans, identifier_tokens,
function_bodies): comments, string literals and `#[cfg(test)]` modules are blank, impl blocks are tracked (each
function's owner type and trait).

- The replayed section: `Relay::run` and `connect` in proxy.rs and every function they reach by a call the lexer
  resolves (a method call by name over proxy.rs's impls and parts.rs's SseParser, a `Type::f` path, a free call), the
  Env calls excepted (a call on the receiver `env`: `self.env.read(..)`, `relay.env.line(..)`, `env.connect()`).
  Every listed call kind (I/O, clock, channel and flag, process, file system, environment, randomness; A1.6 with
  agy's round-5 gaps: set_nonblocking, sleep, clock_gettime, var_os, socket_with) made in the section is a hit unless
  ALLOWED names it (`file:fn:token` with its reason); HashMap and HashSet are hits by name.
- The Env module (proxy_env.rs): a listed call kind is made only in `impl Env for Live`, whose every method that makes
  one records it (`rec`, `record`, `record_read` or the store's `line`), or in a function ALLOWED names; the
  Replay and Facts impls make none; HashMap and HashSet are hits by name.
- Amendment 3 C3 (review round 1, R-1208, R-1253, R-1254): the recv and send families are watched by prefix, and
  read_vectored by name; a module's `use X as Y` makes Y what X is (watched, or a hit by name); a watched function
  named as a value (`Instant::now` passed or bound, not called) is a hit; the receiver exemption holds only for an
  Env-typed parameter or field (`self.env` in a `Relay` method, `<p>.env` with p a `Relay` parameter, `env` a parameter
  typed by an Env-bounded generic), never for a root the body rebinds (a `let`, a closure parameter, a `for` or a
  match pattern); a Live recording method records on every return path: each `return` and `?` outside closures has a
  record call before it in its block, and each arm of its tail `match` records.
- What this test is: a LEXICAL TRIPWIRE over the source text, not a proof. A call it cannot see (a macro, a trait
  object reached by another name, a function pointer built elsewhere) is not found. The proof that the published
  journal is the replayed code's is the replay's byte equality (Amendment 3 C2: every relay line equal byte for byte
  to the replay's line of its seq, the rest a closed list of main-thread kinds).
- The baseline has no hit. agy's proxy.rs structural mutants (round 4: M1-M5, M8; round 5: M10-M14), injected after
  the client shutdown in `Relay::relay` (their round-5 anchor `client.shutdown(..)` is now `self.env.shutdown(Side::
  Client)`), are each a named hit; so are three Env-module mutants. agy's driver mutants (M6, M7, M9, M15) are
  test_m4measure_driver_structure's (phase B: the driver's section and Env module, on this module's helpers: a
  `Source` names the struct whose `env` field is the section's Env and the further call kinds its module watches)."""
import re, sys, unittest
from helpers import ROOT

sys.path.insert(0, str(ROOT / 'scripts/product'))
import persistence_scan as ps  # noqa: E402

DIR = ROOT / 'crates/hoh-app/examples/m4_measure'
PROXY, ENV, PARTS = 'proxy.rs', 'proxy_env.rs', 'parts.rs'
ROOTS = ((PROXY, 'Relay', 'run'), (PROXY, '', 'connect'))
IO = {'read', 'write', 'read_exact', 'read_vectored', 'write_all', 'write_vectored', 'readv', 'writev', 'recv', 'recv_from', 'recvfrom',
      'recvmsg', 'send', 'send_to', 'sendto', 'sendmsg', 'copy', 'splice', 'poll', 'accept', 'connect', 'shutdown',
      'ioctl', 'tcsetwinsize', 'tcgetpgrp', 'socket', 'socket_with', 'set_nonblocking'}
CLOCK = {'mono_ns', 'now', 'clock_gettime', 'clock_nanosleep_absolute', 'sleep', 'sleep_until'}
FLAG = {'recv_timeout', 'try_recv', 'load'}
PROCESS = {'spawn', 'var', 'var_os', 'vars', 'current_exe', 'read_to_string', 'read_link', 'symlink_metadata',
           'remove_file', 'rename', 'open', 'create', 'thread_rng', 'getrandom', 'random'}
WATCHED = IO | CLOCK | FLAG | PROCESS
# Amendment 3 C3 (R-1253): every recv* and send* name is I/O (recv_with, send_with, recvmmsg, sendfile, ...).
PREFIXES = ('recv', 'send')
MODULES = {'fs', 'env', 'rand', 'process', 'Command', 'File', 'OpenOptions'}
BY_NAME = {'HashMap', 'HashSet'}
RECORDS = {'rec', 'record', 'record_read', 'line'}
# `file:fn:token` -> why the call is not replayed through the Env (A1.6: each with its reason).
ALLOWED = {
    'proxy_env.rs:Store::record:mono_ns': 'the one locked global stamp (A1.1, B5): every record\'s (g, ns), taken '
                                          'under the store\'s lock; its value is in the record itself',
    'proxy_env.rs:Store::record_read:mono_ns': 'the same stamp for a read record (its bytes appended under the lock)',
    'proxy_env.rs:Store::line:mono_ns': 'the same stamp for a journal line\'s record (the line\'s mono_ns is it)',
    'proxy_env.rs:Store::stop_store:mono_ns': 'the main thread\'s stop store\'s pre-time (B5 b), in its record',
    'proxy_env.rs:read_token:read_to_string': 'the token file read once before the relays start (B3), never replayed',
    'proxy_env.rs:write_out_as:write': 'the write-out\'s files after the relays joined (B8): not a replayed section',
    'proxy_env.rs:write_journal:write': 'the off arm\'s live journal (--no-capture, B7), proved first, after the relays '
                                        'joined (B8); that run is replayed by nobody',
    'proxy_env.rs:write_verdict:read': 'the proxy\'s token verdict (names and counts), kept in the driver\'s INVALID one, '
                                       'outside the section (B8)',
    'proxy_env.rs:write_verdict:write': 'token-verdict.json, the only file of an INVALID token verdict (C1.4)',
    'proxy_env.rs:Store::write_proved:write': 'a file before the write-out, proved in memory first (Amendment 5 C7.4); '
                                              'the section reaches it through its Env, whose record holds the result',
    'proxy_env.rs:Store::write_proved:rename': 'the same file moved to its name (whole or not there)',
    'proxy_env.rs:unsealed:write': 'the record of a write-out that could not be sealed (Amendment 5 C7.5), after it',
    'proxy_env.rs:unsealed:remove_file': 'the proxy\'s own replay.json taken back when its capture is not sealed (C7.5)',
    'proxy_env.rs:write_out_as:rename': 'the report moved to its name, the last file but the exit line (Amendment 7 C12.1)',
    'proxy_env.rs:write_out_as:remove_file': 'the report\'s temporary file taken back when the run is not whole (C12.1)',
    'proxy_env.rs:write_out_as:sleep': 'the test-only pause of the write-out (--pause-write-out), after the relays',
    'proxy_env.rs:write_out_as:mono_ns': 'the write-out\'s duration (A1.4, recorded in its end record)',
    'proxy_env.rs:append_line:mono_ns': 'the exit line\'s stamp, after the write-out (B8): not a replayed section',
    'proxy_env.rs:append_line:new': 'the exit line\'s append (OpenOptions) after the write-out (B8)',
    'proxy_env.rs:append_line:open': 'the exit line\'s append (OpenOptions) after the write-out (B8)',
}
# The blanket `impl<T: Env + ?Sized> Env for &T` forwards each Env method to the Env it borrows, the same method.
FORWARDING = ('T', 'Env')
ANCHOR = '                let _ = self.env.shutdown(Side::Client);'
PROXY_MUTANTS = {
    'M1_unwrapped_socket_read': ('let _ = (&*client).read(&mut buf);', 'read'),
    'M2_unwrapped_write_vectored': ('let _ = (&*client).write_vectored(&[]);', 'write_vectored'),
    'M3_unwrapped_io_copy': ('let _ = std::io::copy(&mut &*client, &mut &*host);', 'copy'),
    'M4_unwrapped_read_exact': ('let _ = (&*client).read_exact(&mut buf[..1]);', 'read_exact'),
    'M5_unwrapped_sendmsg': ('let _ = rustix::net::sendto(client, &[], rustix::net::SendFlags::empty(), &addr);',
                             'sendto'),
    'M8_raw_ident_r_hash_read': ('let _ = (&*client).r#read(&mut buf);', 'read'),
    'M10_clock_instant_now': ('let _t = std::time::Instant::now();', 'now'),
    'M11_clock_gettime_direct': ('let _t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);',
                                 'clock_gettime'),
    'M12_atomic_load_outside_env': ('let _s = self.stop.load(Ordering::SeqCst);', 'load'),
    'M13_hashmap_in_replayed': ('let _m: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();',
                                'HashMap'),
    'M14_set_nonblocking_and_sleep': ('let _ = client.set_nonblocking(true); '
                                      'std::thread::sleep(Duration::from_millis(1));', 'set_nonblocking'),
}
# Review round 1's probes (DC-T10S2B-OBS r6 Amendment 3 C3: the structure test's negative rows). Codex
# (crosscheck.py, R-1208) and Grok (probe_structure.py, R-1253, R-1254), each injected at ANCHOR (a `prefix` goes at
# the file's top): (snippet, prefix, the token the hit names).
REVIEW_PROBES = {
    'codex_aliased_time': ('let stamp = parts::mono_ns; if stamp() % 2 == 0 { break; }', '', 'mono_ns'),
    'codex_local_env_flag': ('let env = &self.counts.connect_failed; if env.load(Ordering::SeqCst) != 0 { break; }',
                             '', 'load'),
    'grok_read_vectored': ('let _ = (&*client).read_vectored(&mut []);', '', 'read_vectored'),
    'grok_recv_with': ('let _ = rustix::net::recv_with(client, &mut [], rustix::net::RecvFlags::empty());', '',
                       'recv_with'),
    'grok_send_with': ('let _ = rustix::net::send_with(client, &[], rustix::net::SendFlags::empty());', '',
                       'send_with'),
    'grok_env_local_read': ('let env = &*client; let mut buf = [0u8; 8]; let _ = env.read(&mut buf);', '', 'read'),
    'grok_hashmap_alias_module_use': ('let _m: Map<u8, u8> = Map::new();', 'use std::collections::HashMap as Map;\n',
                                      'Map'),
    'clock_alias_module_use': ('let _t = stamp();', 'use crate::parts::mono_ns as stamp;\n', 'stamp'),
    'clock_named_as_a_value': ('let _f: fn() -> std::time::Instant = std::time::Instant::now;', '', 'now'),
    'recv_family_by_prefix': ('let _ = rustix::net::recvmmsg_probe(client);', '', 'recvmmsg_probe'),
    'send_family_by_prefix': ('let _ = client.sendfile_probe(&host);', '', 'sendfile_probe'),
    'closure_env_param': ('let f = |env: &std::os::unix::net::UnixStream| { let _ = env.shutdown(std::net::Shutdown::Both); }; '
                          'f(&client);', '', 'shutdown'),
}
# Codex's live_return (crosscheck.py, R-1208): an early return before Live::write's syscall that records nothing.
LIVE_RETURN = ('let r = self.with(side, |mut s| s.write(bytes));', 'if parts::mono_ns() % 2 == 0 { return Ok(0); }')


def blank_tests(code):
    chars = list(code)
    for a, b in ps.cfg_test_spans(code):
        for k in range(a, b):
            if chars[k] != '\n':
                chars[k] = ' '
    return ''.join(chars)


def matching(code, at):
    """The index of the brace closing the one at `at`."""
    level = 0
    for j in range(at, len(code)):
        level += {'{': 1, '}': -1}.get(code[j], 0)
        if level == 0:
            return j
    return len(code)


def impls(code):
    """Each item-level impl block: (start, end, type, trait)."""
    out = []
    for m in re.finditer(r'\bimpl\b', code):
        line = code[code.rfind('\n', 0, m.start()) + 1:m.start()]
        if line.strip() not in ('', 'unsafe'):
            continue
        depth, i = 0, m.end()
        while i < len(code):
            c = code[i]
            depth += {'<': 1, '>': -1}.get(c, 0) if not (c == '>' and code[i - 1] == '-') else 0
            if depth == 0 and c in '{;':
                break
            i += 1
        if i >= len(code) or code[i] != '{':
            continue
        header, plain, d = code[m.end():i], [], 0
        for c in header:
            d += {'<': 1, '>': -1}.get(c, 0)
            if d == 0 and c not in '<>':
                plain.append(c)
        plain = ''.join(plain)
        trait, _, ty = plain.rpartition(' for ')
        names = re.findall(r'[A-Za-z_]\w*', ty)
        out.append((m.start(), matching(code, i), names[-1] if names else '', trait.strip()))
    return out


class Source:
    """One file through the lexer: its code (comments, literals and test modules blank), its functions with their
    owners, its identifier tokens. `owner`: the struct whose `env` field is the section's Env; `extra`: call kinds
    this file watches beyond WATCHED."""

    def __init__(self, name, text=None, owner='Relay', extra=frozenset()):
        self.name, self.owner, self.extra = name, owner, extra
        self.text = (DIR / name).read_text(encoding='utf-8') if text is None else text
        code, _ = ps.split_rust(self.text)
        self.code = blank_tests(code)
        blocks = impls(self.code)
        self.fns = []
        for start, end, fn in ps.function_bodies(self.code):
            owner = [(s, ty, tr) for s, e, ty, tr in blocks if s < start <= e]
            ty, tr = (max(owner)[1], max(owner)[2]) if owner else ('', '')
            self.fns.append((start, end, ty, tr, fn))
        self.tokens = ps.identifier_tokens(self.code)
        # Amendment 3 C3 (R-1254): the `use X as Y` table, Y -> X (a grouped `use a::{X as Y}` too).
        self.aliases = {}
        for m in re.finditer(r'\buse\b([^;]*);', self.code):
            for x, y in re.findall(r'(\w+)\s+as\s+(\w+)', m.group(1)):
                self.aliases[y] = x
        self.sigs = {}
        heads = [m for m in re.finditer(r'\bfn\s+(?:r#)?\w+', self.code)]
        for start, end, ty, tr, fn in self.fns:
            head = max((m.start() for m in heads if m.start() < start), default=start)
            self.sigs[start] = self.code[head:start]
        self.impl_heads = [(s, e, self.code[s:self.code.find('{', s)]) for s, e, _, _ in blocks]

    def line_of(self, offset):
        return self.text.count('\n', 0, offset) + 1

    def calls(self, start, end):
        """The call sites in a body: (offset, name, how, qualifier): how is 'method' (qualifier: the receiver's last
        identifier, or the closing token), 'path' (qualifier: the segment before `::`) or 'free'."""
        code = self.code
        for s, e, name in self.tokens:
            if not start < s <= end:
                continue
            after = code[e:].lstrip()
            if not (after.startswith('(') or after.startswith('::<')):
                continue
            k = s - 2 if code[s - 2:s] == 'r#' else s
            before = code[:k].rstrip()
            if before.endswith('.'):
                rec = before[:-1].rstrip()
                m = re.search(r'([A-Za-z_]\w*)$', rec)
                yield s, name, 'method', m.group(1) if m else rec[-1:]
            elif before.endswith('::'):
                m = re.search(r'([A-Za-z_]\w*)$', before[:-2].rstrip())
                yield s, name, 'path', m.group(1) if m else ''
            else:
                yield s, name, 'free', ''

    def names(self, start, end):
        for s, e, name in self.tokens:
            if start < s <= end:
                yield s, name

    def plain(self, name):
        """What a name stands for: X for a `use X as name` alias, else the name."""
        return self.aliases.get(name, name)

    def watched(self, name):
        name = self.plain(name)
        return name in WATCHED or name in self.extra or name.startswith(PREFIXES)

    def by_name(self, name):
        return self.plain(name) in BY_NAME

    def receiver(self, s):
        """A method call's receiver at `s`: (root, field) for `root.field.name(`, (None, root) for `root.name(`."""
        k = s - 2 if self.code[s - 2:s] == 'r#' else s
        before = self.code[:k].rstrip()[:-1].rstrip()
        m = re.search(r'(?:([A-Za-z_]\w*)\s*\.\s*)?([A-Za-z_]\w*)$', before)
        if not m:
            return None, None
        if before[:m.start()].rstrip().endswith(('.', '::')):
            return '', m.group(2)
        return m.group(1), m.group(2)

    def env_call(self, f, s):
        """Amendment 3 C3 (R-1208, R-1254): the method call at `s` in `f` is on an Env: `self.env` in a method of the
        owner (`Relay`, the struct's `env` field typed by its Env-bounded parameter), `<p>.env` with p a parameter of
        the owner's type, or `env` a parameter typed by an Env-bounded generic; and the root is not rebound in the
        body."""
        root, field = self.receiver(s)
        inner = innermost(self.fns, s) or f
        sig = self.sigs.get(inner[0], '')
        impl = ''.join(h for a, b, h in self.impl_heads if a < inner[0] <= b)
        body = self.code[inner[0]:inner[1]]
        if root == 'self' and field == 'env':
            return inner[2] == self.owner and env_field(self.code, self.owner)
        if root and field == 'env':
            typed = re.search(r'\b' + re.escape(root) + r'\s*:\s*&?\s*(?:mut\s+)?' + self.owner + r'\s*<', sig)
            return bool(typed) and not rebound(body, root)
        if root is None and field == 'env':
            bounds = set(re.findall(r'\b(\w+)\s*:\s*(?:\?Sized\s*\+\s*)?Env\b', sig + impl))
            m = re.search(r"\benv\s*:\s*&?\s*(?:'\w+\s+)?(?:mut\s+)?(impl\s+Env|dyn\s+Env|\w+)\s*[,)]", sig)
            typed = m is not None and (m.group(1) in bounds or m.group(1).split()[0] in ('impl', 'dyn'))
            return typed and not rebound(body, 'env')
        return False


def env_field(code, owner):
    """`struct Relay<E: Env> { .. env: E, .. }`, `struct Section<'e, E: Env> { env: &'e E, .. }`: the field is the
    Env."""
    m = re.search(r"\bstruct\s+" + owner + r"\s*<\s*(?:'\w+\s*,\s*)?(\w+)\s*:\s*Env\s*>\s*\{", code)
    if not m:
        return False
    body = code[m.end():matching(code, m.end() - 1)]
    return re.search(r"\benv\s*:\s*(?:&\s*'\w+\s+)?" + m.group(1) + r'\s*,', body) is not None


def rebound(body, root):
    """`root` is bound again in the body: a `let` pattern, a closure parameter, a `for` pattern, a match or `if let`
    pattern (`root =>`, `Some(root) =>`, `root @`)."""
    name = r'\b' + re.escape(root) + r'\b'
    if re.search(r'\blet\b[^=;]*' + name, body):
        return True
    for params in re.findall(r'\|([^|]*)\|', body):
        if re.search(name, params) and '.' not in params and '(' not in params:
            return True
    if any(re.search(name, pat) for pat in re.findall(r'\bfor\b([^{;]*?)\bin\b', body)):
        return True
    return re.search(name + r'\s*(?:\)\s*)*(?:=>|@)', body) is not None


def innermost(fns, offset):
    inside = [f for f in fns if f[0] < offset <= f[1]]
    return max(inside) if inside else None


def section(proxy, parts):
    """The replayed section: the bodies reached from ROOTS, as (source, fn tuple)."""
    files = {PROXY: proxy, PARTS: parts}

    def find(how, name, qual, here):
        out = []
        for fname, src in files.items():
            for f in src.fns:
                ty = f[2]
                if f[4] != name or (fname == PARTS and ty != 'SseParser'):
                    continue
                if how == 'method' and ty and not f[3]:
                    out.append((fname, f))
                elif how == 'path' and (ty == qual or (qual == 'Self' and ty == here)):
                    out.append((fname, f))
                elif how == 'free' and not ty and fname == PROXY:
                    out.append((fname, f))
        return out

    free = {f[4] for f in proxy.fns if not f[2]}
    todo = [(PROXY, f) for f in proxy.fns if (PROXY, f[2], f[4]) in ROOTS]
    seen = set()
    while todo:
        fname, f = todo.pop()
        if (fname, f[0]) in seen:
            continue
        seen.add((fname, f[0]))
        resolved = set()
        for s, name, how, qual in files[fname].calls(f[0], f[1]):
            if how == 'method' and files[fname].env_call(f, s):
                continue
            found = find(how, name, qual, f[2])
            if found:
                resolved.add(s)
            todo += found
        # A free function passed by name (`.map(range)`, `.map_or(0, text_bytes)`) is reached too.
        for s, name in files[fname].names(f[0], f[1]):
            if fname == PROXY and name in free and not files[fname].code[:s].rstrip().endswith(('.', '::')):
                todo += find('free', name, '', f[2])
        yield files[fname], f, resolved


def owner_name(f):
    return f'{f[2]}::{f[4]}' if f[2] else f[4]


def hits_in(src, f, allowed, resolved=frozenset()):
    """The listed call kinds and the forbidden names in one body (innermost: a nested fn is its own body); `resolved`:
    the call sites that name a function of the section (scanned as its own body)."""
    out = []
    for s, name, how, qual in src.calls(f[0], f[1]):
        inner = innermost(src.fns, s)
        if inner is not None and inner[0] != f[0]:
            continue
        if (how == 'method' and src.env_call(f, s)) or s in resolved:
            continue
        if src.watched(name) or (how == 'path' and src.plain(qual) in MODULES):
            key = f'{src.name}:{owner_name(f)}:{src.plain(name)}'
            if key not in allowed:
                out.append(f'{src.name}:{src.line_of(s)} {name} in {owner_name(f)}')
    code = src.code
    for s, name in src.names(f[0], f[1]):
        inner = innermost(src.fns, s)
        if inner is not None and inner[0] != f[0]:
            continue
        if src.by_name(name):
            out.append(f'{src.name}:{src.line_of(s)} {name} in {owner_name(f)}')
            continue
        # A watched function named as a value (a path not called: `Instant::now` bound or passed), R-1208.
        after = code[s + len(name):].lstrip()
        if (src.watched(name) and code[:s].rstrip().endswith('::')
                and not after.startswith(('(', '::', '!'))):
            out.append(f'{src.name}:{src.line_of(s)} {name} (named as a value) in {owner_name(f)}')
    return out


def section_hits(proxy_text=None, parts_text=None):
    proxy, parts = Source(PROXY, proxy_text), Source(PARTS, parts_text)
    out, reached = [], []
    for src, f, resolved in section(proxy, parts):
        reached.append(f'{src.name}:{owner_name(f)}')
        out += hits_in(src, f, ALLOWED, resolved)
    return sorted(set(out)), sorted(reached)


def env_hits(text=None):
    return module_hits(Source(ENV, text), ALLOWED, RECORDS, FORWARDING)


def module_hits(src, allowed, records, forwarding=None):
    """The Env module's hits: a listed call outside `impl Env for Live` that `allowed` does not name, a Live method or
    return path that makes one and records nothing (`records`: the calls that record), HashMap and HashSet."""
    out = []
    for f in src.fns:
        if (f[2], f[3]) == forwarding:
            calls = list(src.calls(f[0], f[1]))
            if any(how != 'method' or name != f[4] for _, name, how, qual in calls):
                out.append(f'{src.name}: &T::{f[4]} does more than forward to the borrowed Env')
            continue
        if f[2] == 'Live' and f[3] == 'Env':
            body = hits_in(src, f, {})
            if body and not any(how == 'method' and name in records
                                for _, name, how, qual in src.calls(f[0], f[1])):
                out.append(f'{src.name}: Live::{f[4]} makes {body[0].split()[1]} and records nothing')
            if body:
                out += unrecorded_paths(src, f, records)
            continue
        out += hits_in(src, f, allowed)
    for s, name in src.names(0, len(src.code)):
        if name in BY_NAME:
            out.append(f'{src.name}:{src.line_of(s)} {name}')
    return sorted(set(out))


def closures(code, start, end):
    """The block bodies of the closures in code[start:end]: (open, close)."""
    out = []
    for m in re.finditer(r'\|([^|]*)\|\s*\{', code[start:end]):
        if '.' in m.group(1) or '(' in m.group(1):
            continue
        at = start + m.end() - 1
        out.append((at, matching(code, at)))
    return out


def block_start(code, start, at):
    """The `{` of the innermost block holding `at` (inside the body opening at `start`)."""
    level = 0
    for j in range(at - 1, start - 1, -1):
        level += {'}': 1, '{': -1}.get(code[j], 0)
        if level < 0:
            return j
    return start


def depth_zero(code, i, end, stops):
    """The first index from i before `end` where code starts with one of `stops` outside any bracket."""
    depth = 0
    while i < end:
        c = code[i]
        if depth == 0 and code.startswith(stops, i):
            return i
        depth += {'(': 1, '[': 1, '{': 1, ')': -1, ']': -1, '}': -1}.get(c, 0)
        i += 1
    return end


def unrecorded_paths(src, f, records):
    """Amendment 3 C3 (R-1208, Codex's live_return): a Live recording method's return paths. Each `return` and `?`
    outside closures has a record call before it in its innermost block; each arm of the body's tail `match` (its
    last expression) holds a record call."""
    record_call = re.compile(r'\.\s*(?:' + '|'.join(sorted(records)) + r')\s*\(')
    code, (start, end) = src.code, (f[0], f[1])
    inside = closures(code, start, end)
    out = []
    exits = [s for s, name in src.names(start, end) if name == 'return']
    exits += [start + i for i, c in enumerate(code[start:end]) if c == '?']
    for at in sorted(exits):
        if innermost(src.fns, at)[0] != start or any(a < at <= b for a, b in inside):
            continue
        if not record_call.search(code, block_start(code, start, at), at):
            out.append(f'{src.name}:{src.line_of(at)} return in Live::{f[4]} with no record before it')
    for s, name in src.names(start, end):
        if name != 'match' or block_start(code, start, s) != start:
            continue
        open_ = depth_zero(code, s, end, ('{',))
        close = matching(code, open_)
        if code[close + 1:end].strip():
            continue
        i = open_ + 1
        while True:
            while i < close and code[i].isspace():
                i += 1
            if i >= close:
                break
            arrow = depth_zero(code, i, close, ('=>',))
            if arrow >= close:
                break
            j = arrow + 2
            while j < close and code[j].isspace():
                j += 1
            if code[j] == '{':
                k = matching(code, j) + 1
                arm, i = code[j:k], k
                while i < close and code[i].isspace():
                    i += 1
                i += code[i] == ','
            else:
                k = depth_zero(code, j, close, (',',))
                arm, i = code[j:k], k + 1
            if not record_call.search(arm):
                out.append(f'{src.name}:{src.line_of(arrow)} arm in Live::{f[4]} records nothing')
    return out


def inject(text, snippet):
    assert text.count(ANCHOR) == 1, 'the mutants\' anchor is not in Relay::relay'
    return text.replace(ANCHOR, ANCHOR + '\n                ' + snippet, 1)


class T10S2BR6Structure(unittest.TestCase):
    """A1.6, B9: the replayed section and the Env module make every listed call through the Env, or name why not."""

    def test_s2b_r6_the_section_is_reached_from_the_roots(self):
        _, reached = section_hits()
        for name in ('proxy.rs:Relay::run', 'proxy.rs:Relay::relay', 'proxy.rs:Relay::forwarded',
                     'proxy.rs:Relay::end_line', 'proxy.rs:Relay::closed', 'proxy.rs:connect',
                     'proxy.rs:Requests::feed', 'proxy.rs:Requests::command', 'proxy.rs:Response::feed',
                     'proxy.rs:Response::body', 'proxy.rs:Response::end', 'proxy.rs:Dechunk::feed',
                     'proxy.rs:target', 'proxy.rs:decode', 'proxy.rs:range', 'proxy.rs:header',
                     'proxy.rs:text_bytes', 'parts.rs:SseParser::feed'):
            self.assertIn(name, reached)
        for name in ('proxy.rs:run', 'proxy.rs:Swap::bind', 'proxy.rs:Swap::restore', 'proxy.rs:Relay::new'):
            self.assertNotIn(name, reached)

    def test_s2b_r6_the_baseline_has_no_hit(self):
        self.assertEqual(section_hits()[0], [])
        self.assertEqual(env_hits(), [])

    def test_s2b_r6_every_allowance_is_used_and_has_its_reason(self):
        src = Source(ENV)
        used = set()
        for f in src.fns:
            for s, name, how, qual in src.calls(f[0], f[1]):
                used.add(f'{ENV}:{owner_name(f)}:{name}')
        for key, why in ALLOWED.items():
            self.assertIn(key, used, key)
            self.assertGreater(len(why), 20, key)

    def test_s2b_r6_agy_proxy_mutants_are_each_a_named_hit(self):
        text = (DIR / PROXY).read_text(encoding='utf-8')
        for mutant, (snippet, token) in PROXY_MUTANTS.items():
            with self.subTest(mutant=mutant):
                hits, _ = section_hits(proxy_text=inject(text, snippet))
                self.assertTrue(any(f' {token} in Relay::relay' in h for h in hits), hits)

    def test_s2b_r6_env_module_mutants_are_each_a_named_hit(self):
        text = (DIR / ENV).read_text(encoding='utf-8')
        recorded = ('        let r = self.with(side, |s| s.shutdown(std::net::Shutdown::Write));\n        self.rec(\n'
                    '            "shutdown",\n            &format!(",\\"s\\":\\"{}\\"{}", side.tag(), unit_tag(&r)),\n'
                    '        );\n        r\n')
        self.assertEqual(text.count(recorded), 1)
        cases = {
            'a Live method that does not record its call':
                (text.replace(recorded, '        self.with(side, |s| s.shutdown(std::net::Shutdown::Write))\n'),
                 'Live::shutdown makes shutdown and records nothing'),
            'a syscall in the Replay impl':
                (text.replace('impl Env for Replay<\'_> {\n',
                              'impl Env for Replay<\'_> {\n    fn probe(&self) { let _ = std::fs::read(\"x\"); }\n', 1),
                 'Replay::probe'),
            'a HashMap in the Env module': (text + '\nfn probe() { let _m = std::collections::HashSet::<u8>::new(); }\n',
                                            'HashSet'),
        }
        for name, (mutated, word) in cases.items():
            with self.subTest(case=name):
                self.assertNotEqual(mutated, text)
                hits = env_hits(mutated)
                self.assertTrue(any(word in h for h in hits), hits)

    def test_s2b_r6_fix1_review_probes_are_each_a_named_hit(self):
        # Amendment 3 C3 (R-1208, R-1253, R-1254): the recv and send families by prefix, read_vectored, the module's
        # `use X as Y` table, a watched function named as a value, the receiver exemption only for an Env-typed
        # parameter or field (a local or closure rebinding of `env` is not exempt).
        text = (DIR / PROXY).read_text(encoding='utf-8')
        for probe, (snippet, prefix, token) in REVIEW_PROBES.items():
            with self.subTest(probe=probe):
                hits, _ = section_hits(proxy_text=prefix + inject(text, snippet))
                self.assertTrue(any(f' {token} in Relay::relay' in h or f' {token} (' in h for h in hits), hits)

    def test_s2b_r6_fix1_live_recording_methods_record_on_every_return_path(self):
        # Amendment 3 C3 (R-1208, Codex's live_return): a return path of a Live recording method that records
        # nothing is a hit; so is a match arm that records nothing.
        text = (DIR / ENV).read_text(encoding='utf-8')
        point, early = LIVE_RETURN
        self.assertEqual(text.count(point), 1)
        hits = env_hits(text.replace(point, early + '\n        ' + point))
        self.assertTrue(any('Live::write' in h and 'return' in h for h in hits), hits)
        arm = '            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {\n                self.rec("write"'
        self.assertEqual(text.count(arm), 1)
        bare = text.replace(arm, '            Err(e) if e.raw_os_error() == Some(4) => Ok(0),\n' + arm)
        hits = env_hits(bare)
        self.assertTrue(any('Live::write' in h and 'arm' in h for h in hits), hits)

    def test_s2b_r6_fix1_the_main_thread_kinds_are_the_closed_list(self):
        # Amendment 3 C2.3: the replay's closed list of the proxy main thread's journal kinds (proxy_replay.rs
        # MAIN_KINDS) names each kind proxy.rs's `run` writes, at the line that writes it.
        replay = (DIR / 'proxy_replay.rs').read_text(encoding='utf-8')
        table = re.findall(r'\("([a-z_]+)", "proxy\.rs:(\d+)"\)', replay)
        proxy = Source(PROXY)
        run = next(f for f in proxy.fns if f[4] == 'run' and not f[2])
        written = []
        for m in re.finditer(r'(?:store\.line\(\s*None,\s*|append_line\(\s*&store,\s*&journal,\s*)"([a-z_]+)"',
                             proxy.text):
            if run[0] < m.start() <= run[1]:
                written.append((m.group(1), str(proxy.line_of(m.start()))))
        self.assertTrue(written)
        self.assertEqual(sorted(table), sorted(written))

    def test_s2b_r6_fix1_the_decoder_table_names_each_call_site(self):
        # Amendment 3 C1.3: the decoders are a closed list, each named by file:line in the code (the Decoder enum's
        # doc) and in the docs' table: every `C1.3 decoder` comment of proxy.rs is named in both, every proxy.rs line
        # they name is such a comment or the function it names.
        text = (DIR / PROXY).read_text(encoding='utf-8').split('\n')
        sites = {str(i + 1) for i, l in enumerate(text) if l.lstrip().startswith('// C1.3 decoder')}
        env = (DIR / ENV).read_text(encoding='utf-8')
        enum_doc = env[env.index("/// The producer's decoders"):env.index('pub enum Decoder')]
        docs = (ROOT / 'docs/m4-fixture-verification.md').read_text(encoding='utf-8')
        at = docs.index('| 解码器（`Decoder`）')
        table = docs[at:docs.index('\n\n', at)]
        self.assertEqual(len(sites), 7)
        for where in (enum_doc, table):
            named = set(re.findall(r'proxy\.rs:(\d+)', where))
            self.assertTrue(sites <= named, (sorted(sites - named), where[:80]))
            for n in named - sites:
                self.assertRegex(text[int(n) - 1], r'\bfn \w+', n)

    def test_s2b_r6_the_proxys_journal_has_one_writer(self):
        # r6's form of r5's "each journal has one writer" (tui_machines' proxy assertion, gone with the table): a
        # journal line's text is made only by journal_line, called by the store's line (live, in memory), append_line
        # (the exit line after the write-out) and the replay's line; proxy.rs writes no journal itself.
        src = Source(ENV)
        callers = sorted(owner_name(f) for f in src.fns for _, name, _, _ in src.calls(f[0], f[1])
                         if name == 'journal_line')
        # The replay's cursor is the proxy's and the driver's (r6 phase B).
        self.assertEqual(callers, ['Cursor::line', 'Store::line', 'append_line'])
        proxy = Source(PROXY)
        self.assertEqual([name for f in proxy.fns for _, name, _, _ in proxy.calls(f[0], f[1])
                          if name in ('journal_line', 'write_all', 'writeln')], [])


if __name__ == '__main__':
    unittest.main()
