#!/usr/bin/env python3
"""The measurement CPU isolation, an operator step of the reference machine's step-2 procedure (docs/19; ADR-042
decision 4b item 7; the lead's DC-C5-ISO). Never run by m4measure: the wrapper only observes and records the CPUs.

    measure_isolation.py status     the units' AllowedCPUs and the intent file
    measure_isolation.py apply      restrict system.slice and every login session scope off the measured CPUs
    measure_isolation.py restore    give every unit of the intent file its AllowedCPUs back

`apply` refuses while an intent file exists (run `restore` first), without `sudo -n`, when a unit's AllowedCPUs cannot be
read, or when one already leaves out a measured CPU (a restriction nobody recorded). Otherwise it writes the intent file
first (the units, each one's prior AllowedCPUs, the measured and allowed CPUs, the time, boot, pid, argv and --note),
fsynced with its directory, and only then runs `sudo -n systemctl set-property --runtime <unit> AllowedCPUs=<the other
CPUs>` per unit, each read back. Any failure, a timeout or SIGTERM/SIGINT/SIGHUP during apply rolls back every unit of
the intent (setting a unit to its prior value is idempotent, so one whose set took effect and then failed or timed out is
put back too). `restore` sets every unit of the intent file back to its prior value and reads it back; a unit no longer
loaded (a login session that ended) took its runtime property with it. The intent file is removed only after every unit
read back its prior value; until then it stays, and a new `apply` refuses. `--runtime` properties end with the boot, so
an intent file of an earlier boot is only a stale record: `restore` removes it after the same readback.

Every sudo or systemctl call runs in a process group of its own (C5FIX-400). One that times out or is interrupted has its
group signalled (TERM, then KILL) and waited for until no process of it is left: sudo's command runs as root, which this
user cannot signal, so a set-property can outlive the sudo that started it and still take effect. A group still not
empty after GROUP_S may still restrict a unit later: the intent file then stays with that group (`unreaped_groups`, of
the boot `unreaped_boot_id`), written before the rollback starts (a second signal may end the tool during it), the tool
says so and exits 1, and a later `restore` first waits for those groups to be gone (this boot only).

Exit codes: 0 done (status: no intent and no unit restricted); 1 refused or failed (status: an intent file exists, or a
unit's AllowedCPUs could not be read); 3 status found a unit whose AllowedCPUs leaves out a measured CPU without an intent
file; 128+N interrupted by signal N (apply, rolled back). An intent file that cannot be read is a refusal (1) with the way
to recover by hand. `--tools DIR` (DIR/sudo and DIR/systemctl stand-ins) and `--cgroup-root DIR` are test seams: tests
never reach the machine's sudo, systemctl or cgroups.
"""
from __future__ import annotations
import argparse, datetime, json, os, signal, subprocess, sys, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import isolation, lifecycle  # noqa: E402

COMMAND_S = 15   # one sudo or systemctl call
GROUP_S = 15.0   # a timed-out or interrupted call's process group: TERM, then KILL halfway, then given up
POLL_S = 0.1     # a running call is checked this often for a signal and its timeout
EXIT_LEFTOVER = 3
SIGNALS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)


class Interrupted(Exception):
    def __init__(self, signum: int):
        super().__init__(signal.Signals(signum).name)
        self.signum = signum


class IntentUnreadable(Exception):
    pass


def wall() -> str:
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='milliseconds')


def boot_id() -> str:
    return Path('/proc/sys/kernel/random/boot_id').read_text().strip()


def group_alive(pgid: int) -> bool:
    """Whether a process of the group `pgid` is left: kill(2) with signal 0 finds none (ESRCH), or finds only processes
    this user may not signal (EPERM: root's systemctl under sudo), which are still there."""
    try:
        os.killpg(pgid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def excludes_measured(allowed: str | None, measured) -> bool:
    """Whether a unit's AllowedCPUs leaves out a measured CPU ('' is unset: every CPU)."""
    return bool(allowed) and not set(measured) <= isolation.cpus(allowed)


class Tool:
    def __init__(self, a):
        self.intent = Path(a.intent) if a.intent else isolation.intent_path()
        self.measured = a.cpus
        self.sudo = f'{a.tools}/sudo' if a.tools else 'sudo'
        self.systemctl = f'{a.tools}/systemctl' if a.tools else 'systemctl'
        self.note = getattr(a, 'note', None)
        self.unreaped: set[int] = set()   # process groups of this tool's calls not seen empty
        self.signum: int | None = None    # a signal received while apply's sets run

    def say(self, text: str) -> None:
        print(f'measure_isolation: {text}', file=sys.stderr, flush=True)

    # -- one call ---------------------------------------------------------------------------------------------------
    def run(self, argv: list[str]) -> dict:
        """`argv` in a process group of its own, bounded by COMMAND_S; on its timeout, or a signal received meanwhile
        (apply's sets), its group is ended and waited for (`end_group`) before this returns or raises Interrupted."""
        try:  # stdin not a terminal: sudo runs its command without a pty, in this group
            p = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 text=True, start_new_session=True)
        except OSError as exc:
            return {'argv': argv, 'exit': None, 'stdout': '', 'stderr': f'{type(exc).__name__}: {exc}'}
        end = time.monotonic() + COMMAND_S
        while True:
            try:
                out, err = p.communicate(timeout=POLL_S)
                return {'argv': argv, 'exit': p.returncode, 'stdout': out, 'stderr': err.strip()[-500:]}
            except subprocess.TimeoutExpired:
                pass
            if self.signum is not None:
                self.end_group(p, argv)
                raise Interrupted(self.signum)
            if time.monotonic() >= end:
                ended = self.end_group(p, argv)
                return {'argv': argv, 'exit': None, 'stdout': '',
                        'stderr': f'timed out after {COMMAND_S} s; its process group {p.pid} '
                                  f'{"ended" if ended else "not reaped"}'}

    def end_group(self, p: subprocess.Popen, argv: list[str]) -> bool:
        """Signal the process group of `p` (TERM, then KILL halfway through GROUP_S) and wait until no process of it is
        left, the call's own child reaped. A group still not empty is kept in `unreaped`: its command may still act."""
        pgid = p.pid  # start_new_session: the call's child leads its own group
        start = time.monotonic()
        try:
            for sig, until in ((signal.SIGTERM, start + GROUP_S / 2), (signal.SIGKILL, start + GROUP_S)):
                try:
                    os.killpg(pgid, sig)
                except (ProcessLookupError, PermissionError):
                    pass  # none left, or only processes of another user (root), which the wait below covers
                while True:
                    if p.poll() is not None and not group_alive(pgid):
                        return True
                    if time.monotonic() >= until:
                        break
                    time.sleep(0.05)
            self.unreaped.add(pgid)
            self.say(f'process group {pgid} of {" ".join(argv[-3:])} not reaped after {GROUP_S} s')
            return False
        finally:
            for f in (p.stdout, p.stderr):
                try:
                    f.close()
                except OSError:
                    pass

    def settle(self, pgids) -> list[int]:
        """Wait, up to GROUP_S in all, until each process group of `pgids` is empty; the ones still not are returned."""
        end = time.monotonic() + GROUP_S
        left = sorted(set(pgids))
        while left:
            left = [g for g in left if group_alive(g)]
            if not left or time.monotonic() >= end:
                break
            time.sleep(0.05)
        self.unreaped = set(left) | (self.unreaped - set(pgids))
        return left

    def show(self, unit: str) -> dict:
        """The manager's LoadState and AllowedCPUs of `unit` (read-only, no sudo); `ok` only for an answer with both,
        whose AllowedCPUs is a CPU list."""
        r = self.run([self.systemctl, 'show', '-p', 'LoadState,AllowedCPUs', unit])
        props = dict(line.split('=', 1) for line in r['stdout'].splitlines() if '=' in line)
        got = {'exit': r['exit'], 'load': props.get('LoadState'), 'allowed': props.get('AllowedCPUs')}
        try:
            parsed = got['allowed'] is not None and isolation.cpus(got['allowed']) is not None
        except ValueError:
            parsed = False
        got['ok'] = r['exit'] == 0 and got['load'] is not None and parsed
        if not got['ok']:
            got['stderr'] = r['stderr']
        return got

    def set_cpus(self, unit: str, value: str) -> dict:
        r = self.run([self.sudo, '-n', self.systemctl, 'set-property', '--runtime', unit, f'AllowedCPUs={value}'])
        return {'exit': r['exit'], 'stderr': r['stderr']}

    def sudo_ok(self) -> dict:
        return self.run([self.sudo, '-n', 'true'])

    # -- the intent file --------------------------------------------------------------------------------------------
    def read_intent(self) -> dict | None:
        """The intent, None when there is no file; IntentUnreadable when there is one that cannot be read as an intent
        (the prior values it holds are then unknown)."""
        try:
            data = json.loads(self.intent.read_text())
        except FileNotFoundError:
            return None
        except (OSError, ValueError) as exc:
            raise IntentUnreadable(f'{type(exc).__name__}: {exc}') from None
        units = data.get('units') if isinstance(data, dict) else None
        if not isinstance(units, list) or not all(isinstance(u, dict) and isinstance(u.get('unit'), str)
                                                  and isinstance(u.get('before'), str) for u in units):
            raise IntentUnreadable('not an intent record: no list of units with their prior AllowedCPUs')
        return data

    def unreadable(self, why: str) -> int:
        self.say(f'refused: the intent file {self.intent} cannot be read ({why}), so the prior AllowedCPUs of the units '
                 f'it records are unknown; nothing changed. Recover by hand: read what is left of the file, set each unit '
                 f'back (sudo systemctl set-property --runtime <unit> AllowedCPUs=<its prior value, empty when unset>), '
                 f'check with `systemctl show -p AllowedCPUs <unit>`, then remove the file')
        return 1

    def write_intent(self, data: dict) -> None:
        """Through a temporary file: its data fsynced, renamed, then the directory fsynced, so the record is on disk
        before this returns (and so before any set-property)."""
        self.intent.parent.mkdir(parents=True, exist_ok=True)
        part = self.intent.with_name(f'.{self.intent.name}.{os.getpid()}.part')
        with open(part, 'w', encoding='utf-8') as f:
            json.dump(data, f, indent=2)
            f.write('\n')
            f.flush()
            os.fsync(f.fileno())
        os.replace(part, self.intent)
        self.sync_dir()

    def remove_intent(self) -> None:
        self.intent.unlink()
        self.sync_dir()

    def sync_dir(self) -> None:
        fd = os.open(self.intent.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)

    # -- status -----------------------------------------------------------------------------------------------------
    def status(self) -> int:
        try:
            intent = self.read_intent()
        except IntentUnreadable as exc:
            return self.unreadable(str(exc))
        units = [u['unit'] for u in isolation.system_units()]
        units += [u['unit'] for u in (intent or {}).get('units', []) if u['unit'] not in units]
        rows = []
        for unit in units:
            got = self.show(unit)
            rows.append({'unit': unit, 'load': got['load'], 'allowed': got['allowed'], 'readable': got['ok'],
                         'excludes_measured': got['ok'] and excludes_measured(got['allowed'], self.measured),
                         **({'error': got['stderr']} if not got['ok'] else {})})
        observed = isolation.observe(self.measured)
        print(json.dumps({'intent_file': str(self.intent), 'intent': intent, 'measured': isolation.cpulist(self.measured),
                          'units': rows, 'observed': observed}, indent=2))
        code = 0
        unread = [r for r in rows if not r['readable']]
        if unread:
            self.say(f'AllowedCPUs not readable for {", ".join(r["unit"] for r in unread)} '
                     f'({"; ".join(str(r.get("error")) for r in unread)}): no evidence that they are not restricted')
            code = 1
        if intent is not None:
            self.say(f'an isolation intent exists ({intent.get("applied_at")}, note {intent.get("note")!r}): the units '
                     f'stay restricted until `restore`')
            return 1
        leftover = [r['unit'] for r in rows if r['excludes_measured']]
        if leftover:
            self.say(f'no intent file, but {", ".join(leftover)} leave out measured CPUs ({isolation.cpulist(self.measured)}):'
                     f' a restriction nobody recorded; set each back by hand (sudo systemctl set-property --runtime '
                     f'<unit> AllowedCPUs=)')
            return code or EXIT_LEFTOVER
        if code == 0:
            self.say('no isolation intent; no unit leaves out a measured CPU')
        return code

    # -- apply ------------------------------------------------------------------------------------------------------
    def apply(self) -> int:
        try:
            intent = self.read_intent()
        except IntentUnreadable as exc:
            return self.unreadable(str(exc))
        if intent is not None:
            self.say(f'refused: an isolation intent exists at {self.intent} ({intent.get("applied_at")}): run restore '
                     f'first')
            return 1
        units = [u['unit'] for u in isolation.system_units()]
        allowed = isolation.cpus(isolation.online()) - set(self.measured)
        if not units or not allowed:
            self.say(f'refused: nothing to restrict (units {units}, CPUs outside the measured ones {sorted(allowed)})')
            return 1
        probe = self.sudo_ok()
        if probe['exit'] != 0:
            self.say(f'refused: sudo -n is not available ({probe["exit"]}): {probe["stderr"]}; nothing changed')
            return 1
        rows = []
        for unit in units:
            got = self.show(unit)
            if not got['ok'] or got['load'] != 'loaded':
                self.say(f'refused: AllowedCPUs of {unit} not readable ({got}); nothing changed')
                return 1
            if excludes_measured(got['allowed'], self.measured):
                self.say(f'refused: {unit} already has AllowedCPUs={got["allowed"]}, which leaves out measured CPUs, and '
                         f'no intent records it: set it back by hand first (sudo systemctl set-property --runtime {unit} '
                         f'AllowedCPUs=)')
                return 1
            rows.append({'unit': unit, 'before': got['allowed']})
        value = isolation.cpulist(allowed)
        record = {'schema': 1, 'tool': 'scripts/dev/measure_isolation.py', 'applied_at': wall(), 'boot_id': boot_id(),
                  'pid': os.getpid(), 'argv': sys.argv, 'note': self.note, 'measured': isolation.cpulist(self.measured),
                  'allowed': value, 'units': rows}
        self.write_intent(record)  # durable before the first set-property
        done = []
        try:
            with self.signals_noted():
                for row in rows:
                    self.check()
                    got = self.set_cpus(row['unit'], value)
                    back = self.show(row['unit'])
                    done.append({'unit': row['unit'], 'set': got, 'after': back['allowed']})
                    if got['exit'] != 0 or not back['ok'] or back['allowed'] != value:
                        raise RuntimeError(f'{row["unit"]}: set-property exit {got["exit"]} ({got["stderr"]}), read back '
                                           f'{back["allowed"]!r}, not {value!r}')
                self.check()
        except (Exception, Interrupted) as exc:  # noqa: BLE001 -- every failure rolls the whole intent back
            self.say(f'apply failed: {exc}; rolling back every unit of the intent')
            code = 128 + exc.signum if isinstance(exc, Interrupted) else 1
            # Before the rollback, whose signals take their default action: a group not reaped is on disk for restore.
            record = self.note_groups(record, self.unreaped)
            back = self.restore_from(record)
            return code if back == 0 else 1
        print(json.dumps({'applied': done, 'intent_file': str(self.intent), 'allowed': value,
                          'measured': record['measured']}, indent=2))
        self.say(f'applied: {", ".join(r["unit"] for r in rows)} AllowedCPUs={value}; after the measurement run '
                 f'`restore`')
        return 0

    def check(self) -> None:
        if self.signum is not None:
            raise Interrupted(self.signum)

    def signals_noted(self):
        """SIGTERM, SIGINT and SIGHUP are noted inside the block, never raised at an arbitrary point: a running call
        ends its process group first (`run`), and apply checks between its steps; as they were after it."""
        tool = self

        class Block:
            def __enter__(self):
                self.saved = {s: signal.getsignal(s) for s in SIGNALS}
                for s in SIGNALS:
                    signal.signal(s, lambda signum, _frame: setattr(tool, 'signum', tool.signum or signum))

            def __exit__(self, *_exc):
                for s, h in self.saved.items():
                    signal.signal(s, h)
                tool.signum = None  # a rollback after the block runs its calls to their end
                return False
        return Block()

    # -- restore ----------------------------------------------------------------------------------------------------
    def restore(self) -> int:
        try:
            intent = self.read_intent()
        except IntentUnreadable as exc:
            return self.unreadable(str(exc))
        if intent is None:
            self.say(f'no isolation intent at {self.intent}: nothing to restore')
            return 0
        return self.restore_from(intent)

    def restore_from(self, intent: dict) -> int:
        """Every unit of `intent` back to its prior AllowedCPUs and read back; the intent file goes only when every
        readback holds and no process group of a set-property (this tool's, or one the intent recorded in this boot) is
        left, since such a group may still restrict a unit after the readback (C5FIX-400)."""
        recorded = (intent.get('unreaped_groups') or []) if intent.get('unreaped_boot_id') == boot_id() else []
        left = self.settle(set(recorded) | self.unreaped)   # before the readbacks: a late set lands before them, or never
        probe = self.sudo_ok()
        if probe['exit'] != 0:
            self.say(f'restore failed: sudo -n is not available ({probe["exit"]}): {probe["stderr"]}; the intent '
                     f'stays at {self.intent}')
            return self.keep(intent, left)
        failed = []
        for row in reversed(intent['units']):
            got = self.set_cpus(row['unit'], row['before'])
            back = self.show(row['unit'])
            if back['ok'] and back['load'] == 'not-found':
                continue  # the unit is gone, its runtime property with it
            if got['exit'] != 0 or not back['ok'] or back['allowed'] != row['before']:
                failed.append({'unit': row['unit'], 'before': row['before'], 'set': got, 'read_back': back})
        left = sorted(set(left) | set(self.settle(self.unreaped)))
        if failed:
            self.say(f'restore failed for {", ".join(f["unit"] for f in failed)}: {failed}; the intent stays at '
                     f'{self.intent}: run restore again')
            return self.keep(intent, left)
        if left:
            self.say(f'every unit read back its prior AllowedCPUs, but the process groups {left} of set-property calls are '
                     f'not reaped: one may still restrict a unit after this readback; the intent stays at {self.intent}: '
                     f'once `ps -o pid,user,cmd -g {",".join(map(str, left))}` lists nothing, run restore again')
            return self.keep(intent, left)
        self.remove_intent()
        self.say(f'restored: {", ".join(r["unit"] for r in intent["units"])}; intent removed')
        return 0

    def keep(self, intent: dict, left) -> int:
        """The intent stays (exit 1); with the process groups not reaped, of this boot, recorded for a later restore."""
        self.note_groups(intent, left)
        return 1

    def note_groups(self, intent: dict, groups) -> dict:
        """`intent` with the process groups `groups` not reaped recorded on disk, with this boot (`unreaped_boot_id`; the
        intent's own `boot_id` stays the one of its apply), so a later restore waits for them."""
        groups = sorted(set(groups))
        if not groups or (intent.get('unreaped_groups') == groups and intent.get('unreaped_boot_id') == boot_id()):
            return intent
        noted = dict(intent, unreaped_groups=groups, unreaped_boot_id=boot_id())
        try:
            self.write_intent(noted)
        except OSError as exc:
            self.say(f'could not record the process groups {groups} in the intent ({exc}); it stays as it was')
            return intent
        return noted


def main(argv=None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--intent', help=f'the intent file (default {isolation.intent_path()})')
    p.add_argument('--cpus', type=lambda v: [int(c) for c in v.split(',')], default=[0, 1, 2, 3],
                   help='the measured CPUs, as `m4measure exclusive --cpus` (default 0,1,2,3)')
    p.add_argument('--tools', help='test seam: DIR/sudo and DIR/systemctl stand-ins')
    p.add_argument('--cgroup-root', help='test seam: a cgroup tree in place of /sys/fs/cgroup')
    sub = p.add_subparsers(dest='op', required=True)
    sub.add_parser('status', help='the units\' AllowedCPUs and the intent file')
    ap = sub.add_parser('apply', help='restrict the units off the measured CPUs (intent first)')
    ap.add_argument('--note', help='what the isolation is for (the execution it brackets), kept in the intent')
    sub.add_parser('restore', help='give every unit of the intent its AllowedCPUs back, then remove the intent')
    a = p.parse_args(argv)
    if a.cgroup_root:
        lifecycle.CGROUP_ROOT = Path(a.cgroup_root)
    tool = Tool(a)
    return {'status': tool.status, 'apply': tool.apply, 'restore': tool.restore}[a.op]()


if __name__ == '__main__':
    sys.exit(main())
