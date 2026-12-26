"""The private systemd user manager of a release measurement and the units it runs (ADR-042 decision 1, CR item 2/5).

Same layout as crates/hoh-app/tests/installed/mod.rs::Manager: the real user manager hosts only the outer scope
hoh-m4-manager-<exec>.scope (Delegate=yes, RuntimeMaxSec <= 3600 and no later than the work scope); the root is made
by mkdtemp in the given parent on the project disk (never /tmp in a measurement); HOME=<root>/h with its XDG
directories, XDG_RUNTIME_DIR=<root>/r, no D-Bus address, so every systemctl reaches <root>/r/systemd/private only. The
manager starts an empty target. Before it starts, <root>/h/.config/systemd/user.conf sets CPUAffinity=0 1 2 3: the
manager and every process it forks are 0-3 from their fork (M4T03R-402); its Cpus_allowed_list is read back at start
and after each daemon-reload (ENVELOPE_SETUP otherwise).

Under test: the common slice hoh-m4-<exec>.slice (MemoryMax=8 GiB, MemorySwapMax=0, CPUQuota=400%, read back from
the manager and the cgroup files); the service path's instance drop-in; the release hoh installed by its real
installer; clients as transient services behind a start barrier (FIFO, RemainAfterExit=yes, never --collect, identity
read before the release); the driver launcher service and the literal scope it asks for in the delegated tree.

Every object is registered (`register`, the guardian by default) with group "release" before it can outlive this
process. No fake systemctl and no direct `__host` (decision 1).
"""
from __future__ import annotations
import errno, hashlib, json, os, shutil, subprocess, tempfile, time
from pathlib import Path

import deadline
import lifecycle
import owned
from deadline import Deadline
from owned import Owned, all_ended
from proc import cgroup_of, now, sha256_file, start_time, status_lines

SYSTEMD = Path('/usr/lib/systemd/systemd')
CPU_SET = frozenset({0, 1, 2, 3})
CPUS = '0-3'
MEMORY_MAX = 8589934592
ENVELOPE_PROPS = ['MemoryMax=8589934592', 'MemorySwapMax=0', 'CPUQuota=400%']
CGROUP_EXPECT = {'memory.max': '8589934592', 'memory.swap.max': '0', 'cpu.max': '400000 100000'}
MANAGER_WAIT = 10.0
CLIENT_WAIT = 120.0
SYSTEMCTL_S = 30          # one systemctl call to a manager (a readback or a stop): its result is judged, not its time
SYSTEMD_RUN_S = 30        # one systemd-run of a transient unit: it returns once the manager queued the unit
INSTALL_S = 120           # the real installer, run once per round
MANAGER_EXIT_S = 10       # component tests' close(): `systemctl exit` of the private manager
GATE_S = 10.0             # the barrier shell opening its FIFO's read end
IDENTITY_S = 10.0         # a client unit's MainPID and ControlGroup read back after its systemd-run
REPO = Path(__file__).resolve().parents[3]
# The launcher shell's last command: the driver scope's exit code into $EXIT_FILE, written whole under a temporary name
# and renamed, so setup.Driver, which parses only $EXIT_FILE once it exists, never reads it empty or partial (lead
# decision D-R3-2, R3B-004: the FLK-21 class).
# No variable of its own and no `%`: below systemd 254 systemd-run expands $NAME (and the unit sets only EXIT_FILE).
EXIT_RECORD = 'echo $? > "$EXIT_FILE.partial" && mv -f "$EXIT_FILE.partial" "$EXIT_FILE"'


class SetupError(Exception):
    """A release path that cannot be set up as decision 1 requires: the path FAILS with `reason` (never skipped)."""

    def __init__(self, reason: str, detail, category: str | None = None):
        super().__init__(f'{reason}: {detail}')
        self.reason, self.detail, self.category = reason, detail, category

    def record(self) -> dict:
        return {'reason': self.reason, 'detail': self.detail, **({'category': self.category} if self.category else {})}


def cpu_list(text: str) -> set[int]:
    """The CPUs of a Cpus_allowed_list ('0-3,5'); a malformed list is a ValueError."""
    out: set[int] = set()
    for part in text.strip().split(','):
        lo, _, hi = part.partition('-')
        out.update(range(int(lo), int(hi or lo) + 1))
    return out


def cpus_allowed(pid: int) -> str:
    for line in status_lines(pid):
        if line.startswith('Cpus_allowed_list:'):
            return line.split(':', 1)[1].strip()
    raise ValueError(f'/proc/{pid}/status has no Cpus_allowed_list')


def instance(project: Path) -> str:
    """hoh_core::unit::instance: the first 8 bytes of SHA-256 of the canonical project path, in hex."""
    return hashlib.sha256(os.fsencode(str(Path(project).resolve()))).digest()[:8].hex()


def show_text(text: str) -> dict:
    return dict(line.split('=', 1) for line in text.splitlines() if '=' in line)


def subtree_pids(cgroup: str) -> list[int]:
    """Every pid of `cgroup` and the cgroups below it (recursive cgroup.procs).

    A removed cgroup (ENOENT, ENODEV) was empty and is skipped. Any other OSError is raised: a PermissionError is not
    an empty member list (T10S2B-R-613)."""
    out = []
    for _dirpath, pids in lifecycle.walk_cgroup_procs(lifecycle.cgroup_dir(cgroup)):
        out += pids
    return out


def open_gate(gate: Path, limit: float = GATE_S) -> int:
    """The FIFO's write end once the barrier shell has opened its read end (ENXIO until then), at most `limit` s."""
    def opened():
        try:
            return [os.open(gate, os.O_WRONLY | os.O_NONBLOCK)]
        except OSError as exc:
            if exc.errno != errno.ENXIO:
                raise SetupError('CLIENT_IDENTITY_UNREAD', {'gate': str(gate), 'error': str(exc)}) from None
            return None
    got = Deadline.after(limit).wait(opened, 0.01)
    if got.value is None:
        raise SetupError('CLIENT_IDENTITY_UNREAD', {'gate': str(gate), 'error': f'not opened within {limit} s'})
    fd = got.value[0]
    if not got.ok:   # M4T03R23-100 pattern a: opened only after the limit is not within it
        os.close(fd)
        raise SetupError('CLIENT_IDENTITY_UNREAD', {'gate': str(gate), 'error': f'opened after {limit} s'})
    return fd


def unit_gone(state: dict) -> bool:
    """A stop_unit readback that proves the unit no longer runs: unloaded, or loaded but inactive or failed."""
    return state.get('LoadState') == 'not-found' or state.get('ActiveState') in ('inactive', 'failed')


def check_barrier(read: dict, slice_cgroup: str) -> None:
    """Decision 1 step 2 on a barrier readback: every item read, the cgroup under the slice, affinity within 0-3."""
    need = ('Id', 'MainPID', 'ControlGroup', 'InvocationID', 'Slice', 'start_time', 'cgroup', 'Cpus_allowed_list')
    missing = [k for k in need if read.get(k) in (None, '', 0, '0')]
    if missing:
        raise SetupError('CLIENT_IDENTITY_UNREAD', {'missing': missing, 'read': read})
    inside = slice_cgroup.rstrip('/') + '/'
    if read['cgroup'] != read['ControlGroup'] or not read['ControlGroup'].startswith(inside):
        raise SetupError('CLIENT_IDENTITY_UNREAD', {'outside_slice': slice_cgroup, 'read': read})
    try:
        cpus = cpu_list(read['Cpus_allowed_list'])
    except ValueError:
        raise SetupError('CLIENT_IDENTITY_UNREAD', {'cpus_unparsed': read['Cpus_allowed_list']}) from None
    if not cpus <= CPU_SET:
        raise SetupError('REFERENCE_ENV_MISMATCH', {'affinity': read['Cpus_allowed_list'], 'pid': read['MainPID']},
                         category='envelope')


def guardian_register(item: dict) -> dict:
    import client
    r = client.from_env({'op': 'register', 'item': item})
    if not r.get('ok'):
        raise SetupError('SETUP_UNREGISTERED', {'item': item, 'error': r.get('error')})
    return r['item']


class Private:
    def __init__(self, parent: Path, exec_id: str, register=None, real_env: dict | None = None):
        self.exec_id = exec_id
        self.register = register or guardian_register
        self.real_env = dict(real_env or os.environ)
        self.real_env.setdefault('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')
        self.real_env.pop('DBUS_SESSION_BUS_ADDRESS', None)
        self.scope = f'hoh-m4-manager-{exec_id}.scope'
        self.slice = f'hoh-m4-{exec_id}.slice'
        self.root = Path(tempfile.mkdtemp(prefix='m4spec-', dir=parent))
        st = self.root.stat()
        self.root_id = (st.st_dev, st.st_ino)
        self.child: subprocess.Popen | None = None
        self.manager_pid: int | None = None
        self.cgroup: str | None = None
        self.records: dict = {'root': str(self.root), 'exec_id': exec_id, 'affinity_reads': []}
        try:
            self.register({'kind': 'root', 'path': str(self.root), 'group': 'release', 'role': 'private-root'})
        except BaseException:
            # Nothing was placed in it yet: remove only this exact inode.
            current = os.lstat(self.root)
            if (current.st_dev, current.st_ino) == self.root_id:
                self.root.rmdir()
            raise

    # -- environment -------------------------------------------------------------------------------------------
    @property
    def home(self) -> Path:
        return self.root / 'h'

    @property
    def runtime(self) -> Path:
        return self.root / 'r'

    def vars(self) -> dict:
        home = self.home
        return {'HOME': str(home), 'XDG_CONFIG_HOME': str(home / '.config'), 'XDG_DATA_HOME': str(home / '.local/share'),
                'XDG_STATE_HOME': str(home / '.local/state'), 'XDG_CACHE_HOME': str(home / '.cache'),
                'XDG_RUNTIME_DIR': str(self.runtime), 'USER': self.real_env.get('USER') or os.environ.get('USER', ''),
                'LANG': 'C.UTF-8'}

    def env(self, path: str = '/usr/bin:/bin') -> dict:
        return dict(self.vars(), PATH=path)

    def systemctl(self, *args: str, timeout: float = SYSTEMCTL_S) -> subprocess.CompletedProcess:
        return owned.run(['systemctl', '--user', *args], env=self.env(), capture_output=True, text=True,
                         timeout=timeout)

    def show(self, unit: str, props: str) -> dict:
        r = self.systemctl('show', unit, '-p', props)
        if r.returncode != 0:
            raise SetupError('ENVELOPE_SETUP', {'show': unit, 'stderr': r.stderr.strip()[-500:]})
        return show_text(r.stdout)

    def real_show(self, unit: str, props: str) -> dict:
        r = owned.run(['systemctl', '--user', 'show', unit, '-p', props], env=self.real_env, capture_output=True,
                      text=True, timeout=SYSTEMCTL_S)
        return show_text(r.stdout) if r.returncode == 0 else {'error': r.stderr.strip()[-500:]}

    # -- the manager -------------------------------------------------------------------------------------------
    def start(self, runtime_max_s: int = 3600) -> dict:
        if not Path('/sys/fs/cgroup/cgroup.controllers').exists():
            raise SetupError('ENVELOPE_SETUP', 'cgroup v2 is not mounted at /sys/fs/cgroup')
        if not (Path(self.real_env['XDG_RUNTIME_DIR']) / 'systemd/private').exists():
            raise SetupError('ENVELOPE_SETUP', 'the real user manager does not answer')
        if not SYSTEMD.is_file():
            raise SetupError('ENVELOPE_SETUP', f'{SYSTEMD} is missing')
        for d in ('h/.config/systemd', 'h/.local/share', 'h/.local/state', 'h/.cache', 'r/systemd/user', 'bin'):
            (self.root / d).mkdir(parents=True, exist_ok=True)
        os.chmod(self.runtime, 0o700)
        # M4T03R-402: the manager's and every forked process's default affinity (systemd-user.conf(5)).
        (self.home / '.config/systemd/user.conf').write_text('[Manager]\nCPUAffinity=0 1 2 3\n')
        (self.runtime / 'systemd/user/hoh-m4.target').write_text('[Unit]\nDescription=HoH M4 private manager\n')
        bound = lifecycle.bounded(runtime_max_s)
        self.register({'kind': 'scope', 'name': self.scope, 'role': 'outer', 'group': 'release'})
        argv = [*lifecycle.scope_argv(self.scope, bound, ['Delegate=yes']), '/usr/bin/env', '-i',
                *[f'{k}={v}' for k, v in self.vars().items()], 'PATH=/usr/bin:/bin', str(SYSTEMD), '--user',
                '--log-target=console', '--unit=hoh-m4.target']
        log = open(self.root / 'manager.log', 'wb')
        try:
            self.child = subprocess.Popen(argv, env=self.real_env, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                          close_fds=True)
        finally:
            log.close()
        socket = self.runtime / 'systemd/private'
        # Pattern a, DC-R23c item 3: an answer seen late is none.
        if not Deadline.after(MANAGER_WAIT).wait(socket.exists, 0.05, until=lambda: self.child.poll() is not None):
            raise SetupError('ENVELOPE_SETUP', {'manager': 'did not answer', 'exit': self.child.poll(),
                                                'log': (self.root / 'manager.log').read_text()[-2000:]})
        own = self.systemctl('show', '-p', 'ControlGroup', '--value').stdout.strip()
        real = self.real_show(self.scope, 'Id,ControlGroup,InvocationID')
        if not own.endswith('/' + self.scope) or real.get('ControlGroup') != own:
            raise SetupError('ENVELOPE_SETUP', {'manager_cgroup': own, 'outer_scope': real})
        self.cgroup = own
        self.register({'kind': 'scope', 'name': self.scope, 'cgroup': own, 'role': 'outer', 'group': 'release'})
        # systemd --user moves itself into init.scope below its delegated cgroup: read the whole subtree.
        # An unreadable member list is the setup failing, not a manager that has no process.
        try:
            procs = subtree_pids(own)
        except OSError as exc:
            raise SetupError('ENVELOPE_SETUP', {'cgroup.procs': f'{type(exc).__name__}: {exc}'}) from None
        found = []
        for pid in procs:
            try:
                exe = os.readlink(f'/proc/{pid}/exe')
            except OSError:
                exe = None
            found.append({'pid': pid, 'start': start_time(pid), 'exe': exe})
        managers = [p for p in found if p['exe'] == str(SYSTEMD)]
        if len(managers) != 1:
            raise SetupError('ENVELOPE_SETUP', {'manager_process': found})
        self.manager_pid = managers[0]['pid']
        for p in found:
            self.register({'kind': 'process', 'pid': p['pid'], 'start': p['start'], 'group': 'release',
                           'role': 'private-manager' if p['pid'] == self.manager_pid else 'outer-scope-main'})
        self.records['manager'] = {'pid': self.manager_pid, 'start': managers[0]['start'], 'popen_pid': self.child.pid,
                                   'scope_processes': found, 'cgroup': own, 'outer_scope': real,
                                   'runtime_max_s': bound, 'user_conf': (self.home / '.config/systemd/user.conf').read_text()}
        self.check_affinity('start')
        return self.records['manager']

    def manager_affinity(self) -> str:
        return cpus_allowed(self.manager_pid)

    def check_affinity(self, when: str) -> None:
        try:
            read = self.manager_affinity()
        except (OSError, ValueError, TypeError) as exc:
            raise SetupError('ENVELOPE_SETUP', {'manager_affinity': str(exc), 'when': when}) from None
        self.records['affinity_reads'].append({'when': when, 'Cpus_allowed_list': read, **now()})
        if read != CPUS:
            raise SetupError('ENVELOPE_SETUP', {'manager_affinity': read, 'expected': CPUS, 'when': when})

    def reload(self, why: str) -> None:
        r = self.systemctl('daemon-reload')
        if r.returncode != 0:
            raise SetupError('ENVELOPE_SETUP', {'daemon-reload': r.stderr.strip()[-500:], 'why': why})
        self.check_affinity('daemon-reload: ' + why)

    # -- the envelope ------------------------------------------------------------------------------------------
    def start_slice(self) -> dict:
        unit = self.runtime / 'systemd/user' / self.slice
        unit.write_text('[Slice]\nMemoryMax=8589934592\nMemorySwapMax=0\nCPUQuota=400%\n')
        self.reload('slice')
        r = self.systemctl('start', self.slice)
        if r.returncode != 0:
            raise SetupError('ENVELOPE_SETUP', {'start': self.slice, 'stderr': r.stderr.strip()[-500:]})
        props = self.show(self.slice, 'Id,MemoryMax,MemorySwapMax,CPUQuotaPerSecUSec,ControlGroup,InvocationID,ActiveState')
        cg = props.get('ControlGroup', '')
        files = {}
        for name in (*CGROUP_EXPECT, 'cgroup.controllers'):
            try:
                files[name] = (lifecycle.cgroup_dir(cg) / name).read_text().strip() if cg else None
            except OSError as exc:
                files[name] = f'unreadable: {exc}'
        rec = {'unit': self.slice, 'file': str(unit), 'show': props, 'ControlGroup': cg, 'cgroup_files': files}
        bad = {k: v for k, v in CGROUP_EXPECT.items() if files.get(k) != v}
        controllers = set((files.get('cgroup.controllers') or '').split())
        if props.get('MemoryMax') != str(MEMORY_MAX) or props.get('MemorySwapMax') != '0' \
                or props.get('CPUQuotaPerSecUSec') != '4s' or bad or not {'memory', 'cpu'} <= controllers:
            raise SetupError('ENVELOPE_SETUP', {'slice': rec, 'mismatch': bad})
        self.register({'kind': 'unit', 'name': self.slice, 'runtime_dir': str(self.runtime), 'role': 'slice',
                       'group': 'release'})
        # The guardian samples the slice subtree from outside it every second (decision 1, envelope.py).
        self.register({'kind': 'slice', 'cgroup': cg, 'group': 'release', 'envelope': {
            'allowed_cpus': sorted(CPU_SET), 'memory_max': MEMORY_MAX, 'memory_swap_max': 0, 'cpu_quota': '400%'}})
        self.records['slice'] = rec
        return rec

    def dropin(self, project: Path, trace2: Path | None = None, *, merge_windows=False) -> dict:
        """The service path's instance drop-in: within the envelope, nothing else of the template changed. With
        `trace2` (M4-T10 S1, DC-T10S1-CHILDREN rule 1a: the backfill normal clone's instance only), one more line sets
        GIT_TRACE2_EVENT to that file: a declared observation aid that changes what git writes (git(1): a file target
        is appended to; git-config(1) trace2.destinationDebug: an unopenable target disables tracing silently), not a
        code path of the host. Only the full TUI round opts its host into merge-window diagnostics."""
        name = f'hoh-host@{instance(project)}.service'
        d = self.runtime / 'systemd/user' / f'{name}.d'
        d.mkdir(parents=True, exist_ok=True)
        text = (f'[Service]\nSlice={self.slice}\nCPUAffinity=0 1 2 3\nMemoryMax=8589934592\nMemorySwapMax=0\n'
                'CPUQuota=400%\n')
        if trace2 is not None:
            target = str(trace2)
            # systemd.exec(5) Environment=: no quoting, no specifier (`%`) and no space, so the value is the path itself.
            if not target.startswith('/') or any(not (c.isascii() and (c.isalnum() or c in '/._-')) for c in target):
                raise SetupError('ENVELOPE_SETUP', {'trace2_target': target, 'why': 'not a plain absolute path'})
            text += f'Environment=GIT_TRACE2_EVENT={target}\n'
        if merge_windows:
            text += 'Environment=HOH_LOG_MERGE_WINDOWS=1\n'
        (d / 'm4.conf').write_text(text)
        self.reload('drop-in ' + name)
        rec = {'unit': name, 'file': str(d / 'm4.conf'), 'text': text}
        if trace2 is not None:
            rec['observation_aid'] = {'GIT_TRACE2_EVENT': str(trace2), 'declared': 'git trace2 event stream of the '
                                      "host's gits: it changes what git writes, not a host code path (M4-T10 S1)"}
        self.records.setdefault('dropins', []).append(rec)
        return rec

    def install(self, hoh: Path, project: Path, *more: Path) -> dict:
        """The release hoh by its real installer (scripts/install.sh from a bundle staged as bundle.sh lays it out),
        the project's instance (and each of `more`'s) enabled; then the template and instance as the manager loads them."""
        bundle = self.root / 'bundle/hoh'
        (bundle / 'bin').mkdir(parents=True)
        shutil.copy2(hoh, bundle / 'bin/hoh')
        shutil.copy2(REPO / 'scripts/install.sh', bundle / 'install.sh')
        for f in ('LICENSE', 'THIRD_PARTY_NOTICES.md'):
            shutil.copy2(REPO / f, bundle / f)
        shutil.copytree(REPO / 'resources', bundle / 'resources')
        argv = ['bash', str(bundle / 'install.sh'), *[a for p in (project, *more) for a in ('--project', str(p))]]
        r = owned.run(argv, env=self.env(), cwd=self.root, capture_output=True, text=True, timeout=INSTALL_S)
        rec = {'argv': argv, 'exit': r.returncode, 'stdout': r.stdout[-4000:], 'stderr': r.stderr[-4000:]}
        if r.returncode != 0:
            raise SetupError('ENVELOPE_SETUP', {'install': rec})
        installed = self.home / '.local/bin/hoh'
        template = self.home / '.local/share/systemd/user/hoh-host@.service'
        unit = f'hoh-host@{instance(project)}.service'
        rec.update(installed=str(installed), installed_sha256=sha256_file(installed), template=str(template),
                   template_sha256=sha256_file(template), candidate_sha256=sha256_file(hoh),
                   unit=self.show(unit, 'Id,LoadState,FragmentPath,DropInPaths,ExecStart,EnvironmentFiles,Slice,'
                                        'CPUAffinity,MemoryMax,MemorySwapMax,CPUQuotaPerSecUSec'))
        self.check_affinity('install')
        self.records['install'] = rec
        return rec

    def enable(self, project: Path) -> dict:
        """One more project of the installation `install` made: the staged bundle's installer again with this project
        alone (it changes nothing else of an installation of the same bundle), after its drop-in. Its unit is then
        loaded by the manager, in the slice and not started: its first client starts it."""
        bundle, done = self.root / 'bundle/hoh', self.records.get('install')
        if done is None:
            raise SetupError('ENVELOPE_SETUP', {'enable': 'nothing is installed', 'project': str(project)})
        argv = ['bash', str(bundle / 'install.sh'), '--project', str(project)]
        r = owned.run(argv, env=self.env(), cwd=self.root, capture_output=True, text=True, timeout=INSTALL_S)
        rec = {'argv': argv, 'exit': r.returncode, 'stdout': r.stdout[-4000:], 'stderr': r.stderr[-4000:]}
        if r.returncode != 0:
            raise SetupError('ENVELOPE_SETUP', {'enable': rec})
        rec.update(installed=done['installed'], installed_sha256=sha256_file(Path(done['installed'])),
                   unit=self.show(f'hoh-host@{instance(project)}.service', 'Id,LoadState,ActiveState,Slice'))
        self.check_affinity('enable')
        self.records.setdefault('enabled', []).append(rec)
        unit = rec['unit']
        if (rec['installed_sha256'] != done['installed_sha256'] or unit.get('LoadState') != 'loaded'
                or unit.get('ActiveState') != 'inactive' or unit.get('Slice') != self.slice):
            raise SetupError('ENVELOPE_SETUP', {'enable': rec, 'installed_before': done['installed_sha256']})
        return rec

    # -- clients behind a start barrier ------------------------------------------------------------------------
    def no_expansion(self) -> list[str]:
        return ['--expand-environment=no'] if lifecycle.systemd_run_version() >= 254 else []

    def client(self, n: int, argv: list, cwd: Path, *, ledger: Owned, path_env: str = '/usr/bin:/bin',
               observe_delay: float = 0.0, role: str = 'client', poll=None, creates=()) -> dict:
        """Decision 1 steps 1-4: the client as a transient service behind a FIFO barrier; its identity read and
        registered before the release; its exit from the retained unit; the unit stopped and proven unloaded.

        The unit is a duty of `ledger.child()` (DC-R23c item 1, M4T03R23-400): the caller's path or clone ledger holds
        its row also when this call raises, and continues only when it reads back ended."""
        unit = f'hoh-m4-client-{self.exec_id}-{n}.service'
        gate = self.root / f'client-{n}.gate'
        out, err = self.root / f'client-{n}.out', self.root / f'client-{n}.err'
        os.mkfifo(gate, 0o600)
        rec = {'unit': unit, 'gate': str(gate), 'argv': [str(a) for a in argv], 'stdout_file': str(out),
               'stderr_file': str(err)}
        run = ['systemd-run', '--user', '--quiet', *self.no_expansion(), f'--unit={unit}',
               '-p', f'Slice={self.slice}', '-p', 'CPUAffinity=0 1 2 3', '-p', 'RemainAfterExit=yes',
               '-p', f'WorkingDirectory={cwd}', '-p', f'StandardOutput=file:{out}', '-p', f'StandardError=file:{err}',
               *[f'--setenv={k}={v}' for k, v in self.env(path_env).items()],
               '--', '/bin/sh', '-c', 'read _ < "$0"; exec taskset -c 0-3 "$@"', str(gate), *map(str, argv)]
        rec['systemd_run'] = run
        # DC-R23b item 2: the unit is owned from before its systemd-run, stopped by its name on every exit; its end is
        # a fresh readback by name (DC-R23c item 2).
        owner = ledger.child(f'client-{n}')
        for made in creates:
            owned.link(owner.place, made)

        def stop_client_unit():
            rec['stopped'] = self.stop_unit(unit)
            return rec['stopped']
        try:
            started = owner.own('unit', unit, start=lambda: owned.run(run, env=self.env(), capture_output=True,
                                                                     text=True, timeout=SYSTEMD_RUN_S),
                                stop=stop_client_unit, ended=lambda: self.unit_ended(unit))
            if started.returncode != 0:
                raise SetupError('CLIENT_IDENTITY_UNREAD', {'systemd-run': started.stderr.strip()[-500:]})
            last: dict = {}

            def identity():
                last['read'] = self.show(unit, 'Id,MainPID,ControlGroup,InvocationID,Slice,SubState')
                return int(last['read'].get('MainPID') or 0) > 0 and bool(last['read'].get('ControlGroup'))
            got = Deadline.after(IDENTITY_S).wait(identity, 0.02)
            read = last.get('read', {})
            if got.value and not got.ok:   # M4T03R23-100 pattern a: read only after the 10 s
                read = {'late': read}
            pid = int(read.get('MainPID') or 0)
            read['MainPID'] = pid
            try:
                read.update(start_time=start_time(pid), cgroup=cgroup_of(pid), Cpus_allowed_list=cpus_allowed(pid))
            except (OSError, ValueError, IndexError) as exc:
                read['error'] = str(exc)
            rec['barrier'] = read
            check_barrier(read, self.records['slice']['ControlGroup'])
            self.register({'kind': 'unit', 'name': unit, 'runtime_dir': str(self.runtime), 'role': role,
                           'group': 'release'})
            rec['registered_mono'] = deadline.now()
            fd = open_gate(gate)
            try:
                os.write(fd, b'go\n')
            finally:
                os.close(fd)
            rec['released_mono'] = released = deadline.now()
            if observe_delay:
                time.sleep(observe_delay)
            state: dict = {}

            def exited():
                state['after'] = self.show(unit, 'SubState,Result,ExecMainPID,ExecMainCode,ExecMainStatus,ActiveState')
                if state['after'].get('SubState') in ('exited', 'failed'):
                    return True
                if poll is not None:  # e.g. register the host unit this client starts, while it waits for it
                    poll()
                return False
            if not Deadline.after(CLIENT_WAIT, released).wait(exited, 0.05):
                # M4T03R23-100 pattern a: an exit first seen after CLIENT_WAIT is not within it
                raise SetupError('CLIENT_TIMEOUT', {'unit': unit, 'after': state.get('after')})
            after = state['after']
            after['observed_after_release_s'] = round(deadline.now() - released, 3)
            for k in ('ExecMainPID', 'ExecMainCode', 'ExecMainStatus'):
                after[k] = int(after.get(k) or 0)
            rec['after'] = after
            if after['ExecMainPID'] != pid:
                raise SetupError('CLIENT_IDENTITY_UNREAD', {'barrier_pid': pid, 'exec_main_pid': after['ExecMainPID']})
            # CLD_EXITED is 1: ExecMainStatus is then the exit code, else the signal that ended it.
            rec['exit_code'] = after['ExecMainStatus'] if after['ExecMainCode'] == 1 else 128 + after['ExecMainStatus']
            rec['stdout'] = out.read_text(errors='replace') if out.exists() else ''
            rec['stderr'] = err.read_text(errors='replace') if err.exists() else ''
        finally:
            try:
                rec['ended'] = owner.close()
            finally:
                gate.unlink(missing_ok=True)
        if not all_ended(rec['ended']):
            # M4T03R23-102 pattern c: a client unit not proven stopped is a failed client, never a finished one.
            raise SetupError('CLIENT_STOP', {'unit': unit, 'stopped': rec.get('stopped'), 'ended': rec['ended']})
        return rec

    def unit_ended(self, unit: str) -> bool:
        """A fresh readback by name: the unit is unloaded, or loaded but inactive or failed."""
        return unit_gone(self.show(unit, 'LoadState,ActiveState,SubState'))

    def stop_unit(self, unit: str) -> dict:
        stop = self.systemctl('stop', unit)
        state = self.show(unit, 'LoadState,ActiveState,SubState')
        if state.get('LoadState') != 'not-found':
            self.systemctl('reset-failed', unit)
            state = self.show(unit, 'LoadState,ActiveState,SubState')
        state['stop_exit'] = stop.returncode
        return state

    # -- the driver launcher and its literal scope -------------------------------------------------------------
    def launcher(self, path: str, argv: list, cwd: Path, files: Path, owner: Owned,
                 path_env: str = '/usr/bin:/bin') -> dict:
        """Decision 1: the launcher service waits only; the driver runs in the literal scope it asks for inside the
        delegated tree (systemd-run --user --scope from a unit of this manager), within the envelope and taskset.

        Both units are duties of `owner` (the driver's child of its path ledger) from before the systemd-run (DC-R23b
        item 2, M4T03R23-301), stopped by their names, known here before the start, also when the start or the
        guardian's registration after it raises. The launcher creates the scope (DC-R23c item 2, M4T03R23-401): it is
        stopped first and read back ended before the scope is stopped, so it cannot start the scope after the scope's
        stop; each has ended when a fresh readback after both stops says unloaded, inactive or failed."""
        unit = f'hoh-m4-driver-{self.exec_id}-{path}.service'
        scope = f'hoh-m4-driver-{self.exec_id}-{path}-run.scope'
        exit_file = files / 'driver.exit'
        inner = ('systemd-run --user --scope --quiet ' + ' '.join(self.no_expansion()) +
                 f' --unit={scope[:-len(".scope")]} --slice={self.slice} -p MemoryMax=8589934592 -p MemorySwapMax=0'
                 ' -p CPUQuota=400% -- taskset -c 0-3 "$@"; ' + EXIT_RECORD)
        run = ['systemd-run', '--user', '--quiet', *self.no_expansion(), f'--unit={unit}', '-p', f'Slice={self.slice}',
               '-p', 'CPUAffinity=0 1 2 3', '-p', f'WorkingDirectory={cwd}',
               '-p', f'StandardOutput=file:{files / "driver.stdout"}', '-p', f'StandardError=file:{files / "driver.stderr"}',
               *[f'--setenv={k}={v}' for k, v in self.env(path_env).items()], f'--setenv=EXIT_FILE={exit_file}',
               '--', '/bin/sh', '-c', inner, 'sh', *map(str, argv)]
        rec = {'unit': unit, 'scope': scope, 'argv': [str(a) for a in argv], 'systemd_run': run,
               'exit_file': str(exit_file)}

        def stopper(name):
            def stop():
                rec.setdefault('stopped', {})[name] = self.stop_unit(name)
                return rec['stopped'][name]
            return stop
        scope_duty = owner.register('scope', scope, stop=stopper(scope), ended=lambda: self.unit_ended(scope))
        started = owner.own('unit', unit, start=lambda: owned.run(run, env=self.env(), capture_output=True, text=True,
                                                                 timeout=SYSTEMD_RUN_S),
                            stop=stopper(unit), ended=lambda: self.unit_ended(unit), creates=[scope_duty])
        rec['started'] = started.returncode
        if started.returncode != 0:
            raise SetupError('DRIVER_IDENTITY_UNREAD', {'systemd-run': started.stderr.strip()[-500:]})
        self.register({'kind': 'unit', 'name': unit, 'runtime_dir': str(self.runtime), 'role': 'driver',
                       'group': 'release'})
        return rec

    def driver_readback(self, rec: dict, driver_pid: int) -> dict:
        """Before the driver's release: both units' identities, the driver in the scope, every affinity within 0-3."""
        scope = self.show(rec['scope'], 'Id,ControlGroup,InvocationID,Slice')
        launcher = self.show(rec['unit'], 'Id,MainPID,ControlGroup,InvocationID,Slice')
        read = {'scope': scope, 'launcher': launcher}
        try:
            procs = [int(x) for x in (lifecycle.cgroup_dir(scope['ControlGroup']) / 'cgroup.procs').read_text().split()]
            shell = int(launcher.get('MainPID') or 0)
            read['driver'] = {'pid': driver_pid, 'start_time': start_time(driver_pid), 'cgroup': cgroup_of(driver_pid),
                              'Cpus_allowed_list': cpus_allowed(driver_pid), 'in_scope_procs': driver_pid in procs}
            read['launcher_shell'] = {'pid': shell, 'start_time': start_time(shell),
                                      'Cpus_allowed_list': cpus_allowed(shell)}
        except (OSError, ValueError, IndexError, KeyError) as exc:
            raise SetupError('DRIVER_IDENTITY_UNREAD', {'error': str(exc), 'read': read}) from None
        inside = self.records['slice']['ControlGroup'].rstrip('/') + '/'
        if not (read['driver']['in_scope_procs'] and scope.get('InvocationID') and launcher.get('InvocationID')
                and scope.get('ControlGroup', '').startswith(inside) and launcher.get('ControlGroup', '').startswith(inside)):
            raise SetupError('DRIVER_IDENTITY_UNREAD', read)
        for who in ('driver', 'launcher_shell'):
            if not cpu_list(read[who]['Cpus_allowed_list']) <= CPU_SET:
                raise SetupError('REFERENCE_ENV_MISMATCH', {who: read[who]}, category='envelope')
        self.register({'kind': 'unit', 'name': rec['scope'], 'runtime_dir': str(self.runtime), 'role': 'driver',
                       'group': 'release'})
        self.register({'kind': 'process', 'pid': driver_pid, 'start': read['driver']['start_time'], 'role': 'driver',
                       'group': 'release'})
        rec['readback'] = read
        return read

    # -- test-only cleanup -------------------------------------------------------------------------------------
    def close(self) -> dict:
        """Component tests only (a measurement leaves this to the guardian's group teardown): stop the manager and
        its outer scope, prove its cgroup gone, remove the root by its recorded identity."""
        out = {'problems': []}
        if self.child is not None and self.child.poll() is None:
            try:
                self.systemctl('exit', timeout=MANAGER_EXIT_S)
                self.child.wait(timeout=MANAGER_WAIT)
            except (subprocess.TimeoutExpired, OSError):
                pass
        if self.cgroup:
            out['cgroup.kill'] = (lifecycle.cgroup_kill(self.cgroup, lifecycle.cgroup_id(self.cgroup))
                                  if lifecycle.cgroup_id(self.cgroup) else 'removed')
        stop = owned.run(['systemctl', '--user', 'stop', self.scope], env=self.real_env, capture_output=True,
                         text=True, timeout=SYSTEMCTL_S)
        out['scope_stop'] = stop.returncode
        if self.child is not None:
            try:
                self.child.wait(timeout=MANAGER_WAIT)
            except subprocess.TimeoutExpired:
                self.child.kill()
                self.child.wait()
        if self.cgroup:
            # DC-R23d item 6 (M4T03R23-704): the cgroup gone within MANAGER_WAIT, judged by the wait primitive (a read
            # that answers after the bound proves nothing).
            gone = Deadline.after(MANAGER_WAIT).wait(lambda: not lifecycle.cgroup_id(self.cgroup), 0.05)
            if not gone.ok:
                out['problems'].append(f'outer scope cgroup {self.cgroup} still exists' if not gone.value else
                                       f'outer scope cgroup {self.cgroup} gone only {gone.late:.3f} s after its bound')
        st = os.lstat(self.root) if self.root.exists() else None
        if st and (st.st_dev, st.st_ino) == self.root_id:
            out['root'] = lifecycle.remove_root(self.root, self.root_id)
            if out['root'] not in ('removed', 'absent'):
                out['problems'].append(f'root {self.root}: {out["root"]}')
        out['ok'] = not out['problems']
        return out

    def write_records(self, path: Path) -> None:
        path.write_text(json.dumps(self.records, indent=2, default=str) + '\n')


# ---- ADR-042 decision 3 `backfill` (slice R3): both clones on one private manager's service path -------------------
# Imported here, not above, so this appended block merges beside slice R2's edits of the lines above.
import threading  # noqa: E402

from proc import alive_as  # noqa: E402

BARRIER_WAIT = 60.0
ABANDON_S = CLIENT_WAIT + BARRIER_WAIT + 120   # a failed constructor's wait for its client thread (its unit's stop)
CLIENT_STOP_S = 60.0                           # a stopped client's thread: its unit stopped and unloaded


class ClientStopped(Exception):
    """Raised in a barrier client's wait when its owner stops it (M4T03R23-300): its unit is stopped and unloaded."""


def tui_unit(exec_id: str, n: int) -> str:
    """The TUI's literal scope (ADR-042 decision 1, the TUI row): `hoh-m4-tui-<exec>-<n>`, `.scope` added by
    systemd-run --scope; the driver starts it, scripts/product/m4measure/tui_path.py reads it back."""
    return f'hoh-m4-tui-{exec_id}-{n}'


def host_unit(project: Path) -> str:
    return f'hoh-host@{instance(project)}.service'


class BarrierClient:
    """R2's barrier client (`Private.client`: its identity read and registered before the release, its exit from the
    retained unit, the unit stopped and proven unloaded) run in a thread, because the backfill orchestrator observes the
    host itself and does not wait for the client (decision 3, M4T03R-203). `start()` returns once the client is
    released (or has failed); a failure before the release is a `backfill.LaunchError` with the barrier's reason.
    `poll()` is None while the client runs; `result()` is (exit code, stderr), (None, error) when its unit failed;
    `stop()` ends its wait (ClientStopped), so the thread's own finally stops and unloads the unit, and waits for the
    thread (M4T03R23-300). The constructor starts nothing: `start()` does, so the owner holds the object first."""

    def __init__(self, p: 'Private', n: int, argv: list, cwd: Path, poll, view: dict, ledger: Owned):
        self.p, self.n, self.argv, self.cwd = p, n, argv, cwd
        self.unit = f'hoh-m4-client-{p.exec_id}-{n}.service'
        self.rec: dict | None = None
        self.error: BaseException | None = None
        self.released = threading.Event()
        self.stopping = False
        # What the records keep: the client's own record once it is known (JSON, never this object).
        self.view = view
        view.update(n=n, argv=[str(a) for a in argv])

        def polled():
            self.released.set()
            if self.stopping:
                raise ClientStopped(f'client {n} stopped by its owner')
            poll()

        def run():
            try:
                self.rec = p.client(n, argv, cwd=cwd, poll=polled, ledger=ledger)
            except BaseException as exc:  # noqa: BLE001 -- handed to the orchestrator through result()
                self.error = exc
                self.view['error'] = exc.record() if isinstance(exc, SetupError) else f'{type(exc).__name__}: {exc}'
            finally:
                self.view.update(self.rec or {})
                self.released.set()
        self.thread = threading.Thread(target=run, daemon=True, name=f'm4-backfill-client-{n}')

    def start(self) -> 'BarrierClient':
        """Start the client; return once it is released, else a backfill.LaunchError with the barrier's reason."""
        import backfill
        n = self.n
        self.thread.start()
        if not Deadline.after(BARRIER_WAIT).event(self.released):
            self.abandon()
            raise backfill.LaunchError('CLIENT_IDENTITY_UNREAD', f'client {n} not released within {BARRIER_WAIT} s')
        if self.error is not None:  # before (or at once after) the release: the barrier's own reason
            self.abandon()
            reason = self.error.reason if isinstance(self.error, SetupError) else 'BACKFILL_CLIENT_FACILITY'
            raise backfill.LaunchError(reason, str(self.error))
        return self

    def abandon(self) -> None:
        """M4T03R23-101 pattern b: a start that fails waits here for its client thread (whose own finally stops and
        unloads the client unit) to end, and records whether it did; its owner's stop reads the unit back by name."""
        self.view['thread_ended'] = Deadline.after(ABANDON_S).join(self.thread).ok

    def stop(self) -> dict:
        """End the client's wait and wait for its thread; the unit is stopped by the thread's finally."""
        self.stopping = True
        self.view['thread_ended'] = Deadline.after(CLIENT_STOP_S).join(self.thread).ok
        return {'thread_ended': self.view['thread_ended']}

    def poll(self):
        if self.thread.is_alive():
            return None
        return self.rec['exit_code'] if self.rec is not None else -1

    def result(self):
        self.thread.join()
        if self.rec is None:
            return None, f'{type(self.error).__name__}: {self.error}'
        return self.rec['exit_code'], self.rec.get('stderr', '')


class Backfill:
    """The release backfill phase's service path (decision 3; decision 1's private manager, slice R2): one round, one
    private manager for both clones, its names suffixed `-backfill` so a measure round's manager never shares them
    (M4T03R-409). `start()` starts the manager and the common slice, writes both instance drop-ins, and runs the real
    installer once with both projects (their instances enabled, not started: the first client starts each host). Per
    clone, `launch()` is backfill.Launch:

    - `client()`: `<installed hoh> attach <run> --output json --project <p>` as a barrier client service of this manager;
    - `unit(pid)`: the host unit registered for the release group at each new invocation (a restart after the kill is
      one), its readback (MainPID, ControlGroup, InvocationID, Slice) and the host process's cgroup and affinity;
    - `stop()`: `systemctl stop` of the host unit, the unit inactive and every host process read back ended.

    Every object outlives this process only as a registered object of the release group: decision 4's group teardown
    stops and removes them (component tests call `p.close()`)."""

    def __init__(self, parent: Path, exec_id: str, hoh: Path, projects: list, register=None,
                 trace2_for: Path | None = None):
        self.hoh = Path(hoh)
        self.projects = [Path(p) for p in projects]
        self.p = Private(parent, f'{exec_id}-backfill', register=register)
        self.installed: Path | None = None
        self.lock = threading.Lock()
        self.records: dict = {'private': self.p.records, 'clones': {}}
        # M4-T10 S1 (DC-T10S1-CHILDREN rule 1a): git's trace2 target of `trace2_for`'s host unit only, a file in the
        # private runtime directory: inside the release group's registered root, removed with it.
        self.trace2_for = None if trace2_for is None else Path(trace2_for)
        self.trace2 = None if trace2_for is None else self.p.runtime / 'hoh-m4-git-trace2.jsonl'
        if self.trace2_for is not None and self.trace2_for not in self.projects:
            raise SetupError('ENVELOPE_SETUP', {'trace2_for': str(trace2_for), 'why': 'not a project of this round'})

    def start(self) -> None:
        self.p.start()
        self.p.start_slice()
        if self.trace2 is not None:
            fd = os.open(self.trace2, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            try:
                st = os.fstat(fd)
            finally:
                os.close(fd)
            self.records['trace2'] = {'path': str(self.trace2), 'project': str(self.trace2_for), 'dev': st.st_dev,
                                      'ino': st.st_ino, 'registered': "inside the release group's private root"}
        for project in self.projects:
            self.p.dropin(project, trace2=self.trace2 if project == self.trace2_for else None)
        install = self.p.install(self.hoh, *self.projects)
        self.records['install'] = install
        self.installed = Path(install['installed'])
        units = {}
        for project in self.projects:
            unit = host_unit(project)
            units[unit] = self.p.show(unit, 'Id,LoadState,ActiveState,FragmentPath,DropInPaths,Slice,CPUAffinity,'
                                            'MemoryMax,MemorySwapMax,CPUQuotaPerSecUSec')
        self.records['units'] = units
        bad = {u: s for u, s in units.items() if s.get('LoadState') != 'loaded' or s.get('Slice') != self.p.slice
               or s.get('ActiveState') != 'inactive'}
        if bad:
            raise SetupError('ENVELOPE_SETUP', {'host_units': bad})
        if self.trace2 is not None:
            # The manager's own view: GIT_TRACE2_EVENT on the observed instance exactly, on no other.
            env = {host_unit(p): self.p.show(host_unit(p), 'Environment').get('Environment', '') for p in self.projects}
            self.records['trace2']['environment'] = env
            want = {host_unit(p): f'GIT_TRACE2_EVENT={self.trace2}' if p == self.trace2_for else '' for p in self.projects}
            if env != want:
                raise SetupError('ENVELOPE_SETUP', {'trace2_environment': env, 'expected': want})

    def launch(self, clone: str, project: Path, run_id: str):
        import backfill
        project = Path(project)
        unit = host_unit(project)
        rec = {'unit': unit, 'run_id': run_id, 'registered': [], 'reads': [], 'clients': []}
        self.records['clones'][clone] = rec
        n = len(self.records['clones'])
        argv = [self.installed, 'attach', run_id, '--output', 'json', '--project', project]
        seen: set = set()

        def register_host():
            with self.lock:
                props = self.p.show(unit, 'ControlGroup,InvocationID,MainPID,ActiveState')
                invocation = props.get('InvocationID')
                if props.get('ControlGroup') and invocation and invocation not in seen:
                    self.p.register({'kind': 'unit', 'name': unit, 'runtime_dir': str(self.p.runtime), 'role': 'host',
                                     'group': 'release'})
                    seen.add(invocation)
                    rec['registered'].append({**props, **now()})

        made: list = []
        client_unit = f'hoh-m4-client-{self.p.exec_id}-{n}.service'

        def client(ledger: Owned):
            view: dict = {}
            rec['clients'].append(view)
            made.append(BarrierClient(self.p, n, argv, project, register_host, view, ledger=ledger))
            return made[-1].start()

        def client_stop(_client) -> dict:
            """By identity (M4T03R23-300): the client object made before its start, then its unit by name."""
            out = made[-1].stop() if made else {}
            out['unit'] = self.p.stop_unit(client_unit)
            rec.setdefault('client_stops', []).append({**out, **now()})
            return out

        def client_ended(_client):
            if made and made[-1].thread.is_alive():
                return False
            return unit_gone(self.p.show(client_unit, 'LoadState,ActiveState,SubState'))

        def read_unit(pid: int) -> dict:
            try:
                register_host()
                read = self.p.show(unit, 'Id,MainPID,ControlGroup,InvocationID,Slice,ActiveState,NRestarts')
                read['host'] = {'pid': pid, 'start_time': start_time(pid), 'cgroup': cgroup_of(pid),
                                'Cpus_allowed_list': cpus_allowed(pid)}
            except (SetupError, OSError, ValueError, IndexError) as exc:
                raise backfill.LaunchError('BACKFILL_IDENTITY', f'{unit}: {exc}') from None
            inside = self.p.records['slice']['ControlGroup'].rstrip('/') + '/'
            read['in_slice'] = read['host']['cgroup'] == read.get('ControlGroup') and read['host']['cgroup'].startswith(inside)
            read['affinity_ok'] = cpu_list(read['host']['Cpus_allowed_list']) <= CPU_SET
            rec['reads'].append({**read, **now()})
            return read

        def stop() -> dict:
            try:
                done = self.p.systemctl('stop', unit)
                state = self.p.show(unit, 'ActiveState,SubState,MainPID,Result')
            except (SetupError, OSError, subprocess.SubprocessError) as exc:
                raise backfill.LaunchError('BACKFILL_STOP', f'{unit}: {exc}') from None
            alive = [r['host'] for r in rec['reads'] if alive_as(r['host']['pid'], r['host']['start_time'])]
            out = {'exit': done.returncode, 'stderr': done.stderr.strip()[-500:], **state, 'alive': alive, **now()}
            rec['stop'] = out
            if done.returncode != 0 or state.get('ActiveState') not in ('inactive', 'failed') or alive:
                raise backfill.LaunchError('BACKFILL_STOP', out)
            return out
        return backfill.Launch(client=client, unit=read_unit, stop=stop, client_identity=client_unit,
                               client_stop=client_stop, client_ended=client_ended)
