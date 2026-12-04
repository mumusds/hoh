#!/usr/bin/env python3
"""The measurement CPU isolation, an operator step of the reference machine's step-2 procedure (docs/19; ADR-042
decision 4b item 7; the lead's DC-C5-ISO). Never run by m4measure: the wrapper only observes and records the CPUs.

    measure_isolation.py status     the units' AllowedCPUs and the intent file
    measure_isolation.py apply      restrict system.slice and every login session scope off the measured CPUs
    measure_isolation.py restore    give every unit of the intent file its AllowedCPUs back

`apply` refuses while an intent file exists (run `restore` first), without `sudo -n`, or when a unit's AllowedCPUs
already leaves out the measured CPUs (a restriction nobody recorded). Otherwise it writes the intent file first (the
units, each one's prior AllowedCPUs, the measured and allowed CPUs, the time, boot, pid, argv and --note), fsynced with
its directory, and only then runs `sudo -n systemctl set-property --runtime <unit> AllowedCPUs=<the other CPUs>` per
unit, each read back. Any failure, a timeout or SIGTERM/SIGINT/SIGHUP during apply rolls back every unit of the intent
(setting a unit to its prior value is idempotent, so one whose set took effect and then failed or timed out is put back
too). `restore` sets every unit of the intent file back to its prior value and reads it back; a unit no longer loaded (a
login session that ended) took its runtime property with it. The intent file is removed only after every unit read back
its prior value; until then it stays, and a new `apply` refuses. `--runtime` properties end with the boot, so an intent
file of an earlier boot is only a stale record: `restore` removes it after the same readback.

Exit codes: 0 done (status: no intent and no unit restricted); 1 refused or failed (status: an intent file exists);
3 status found a unit restricted off the measured CPUs without an intent file; 128+N interrupted by signal N.
`--tools DIR` (DIR/sudo and DIR/systemctl stand-ins) and `--cgroup-root DIR` are test seams: tests never reach the
machine's sudo, systemctl or cgroups.
"""
from __future__ import annotations
import argparse, datetime, json, os, signal, subprocess, sys, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import isolation, lifecycle  # noqa: E402

COMMAND_S = 15   # one sudo or systemctl call
EXIT_LEFTOVER = 3


class Interrupted(Exception):
    def __init__(self, signum: int):
        super().__init__(signal.Signals(signum).name)
        self.signum = signum


def wall() -> str:
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='milliseconds')


def run(argv: list[str]) -> dict:
    try:
        r = subprocess.run(argv, capture_output=True, text=True, timeout=COMMAND_S)
        return {'argv': argv, 'exit': r.returncode, 'stdout': r.stdout, 'stderr': r.stderr.strip()[-500:]}
    except (OSError, subprocess.TimeoutExpired) as exc:
        return {'argv': argv, 'exit': None, 'stdout': '', 'stderr': f'{type(exc).__name__}: {exc}'}


class Tool:
    def __init__(self, a):
        self.intent = Path(a.intent) if a.intent else isolation.intent_path()
        self.measured = a.cpus
        self.sudo = f'{a.tools}/sudo' if a.tools else 'sudo'
        self.systemctl = f'{a.tools}/systemctl' if a.tools else 'systemctl'
        self.note = getattr(a, 'note', None)

    def say(self, text: str) -> None:
        print(f'measure_isolation: {text}', file=sys.stderr, flush=True)

    def show(self, unit: str) -> dict:
        """The manager's LoadState and AllowedCPUs of `unit` (read-only, no sudo)."""
        r = run([self.systemctl, 'show', '-p', 'LoadState,AllowedCPUs', unit])
        props = dict(line.split('=', 1) for line in r['stdout'].splitlines() if '=' in line)
        return {'exit': r['exit'], 'load': props.get('LoadState'), 'allowed': props.get('AllowedCPUs'),
                **({'stderr': r['stderr']} if r['exit'] != 0 else {})}

    def set_cpus(self, unit: str, value: str) -> dict:
        r = run([self.sudo, '-n', self.systemctl, 'set-property', '--runtime', unit, f'AllowedCPUs={value}'])
        return {'exit': r['exit'], 'stderr': r['stderr']}

    def sudo_ok(self) -> dict:
        return run([self.sudo, '-n', 'true'])

    def read_intent(self) -> dict | None:
        try:
            return json.loads(self.intent.read_text())
        except FileNotFoundError:
            return None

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
        intent = self.read_intent()
        units = [u['unit'] for u in isolation.system_units()]
        units += [u['unit'] for u in (intent or {}).get('units', []) if u['unit'] not in units]
        rows = []
        for unit in units:
            got = self.show(unit)
            row = {'unit': unit, 'load': got['load'], 'allowed': got['allowed']}
            row['off_measured'] = bool(got['allowed']) and not isolation.cpus(got['allowed']) & set(self.measured)
            rows.append(row)
        observed = isolation.observe(self.measured)
        print(json.dumps({'intent_file': str(self.intent), 'intent': intent, 'measured': isolation.cpulist(self.measured),
                          'units': rows, 'observed': observed}, indent=2))
        if intent is not None:
            self.say(f'an isolation intent exists ({intent.get("applied_at")}, note {intent.get("note")!r}): the units '
                     f'stay restricted until `restore`')
            return 1
        leftover = [r['unit'] for r in rows if r['off_measured']]
        if leftover:
            self.say(f'no intent file, but {", ".join(leftover)} leave out the measured CPUs: a restriction nobody '
                     f'recorded; set each back by hand (sudo systemctl set-property --runtime <unit> AllowedCPUs=)')
            return EXIT_LEFTOVER
        self.say('no isolation intent; no unit leaves out the measured CPUs')
        return 0

    # -- apply ------------------------------------------------------------------------------------------------------
    def apply(self) -> int:
        intent = self.read_intent()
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
            if got['exit'] != 0 or got['load'] != 'loaded' or got['allowed'] is None:
                self.say(f'refused: AllowedCPUs of {unit} not readable ({got}); nothing changed')
                return 1
            if got['allowed'] and not isolation.cpus(got['allowed']) & set(self.measured):
                self.say(f'refused: {unit} already has AllowedCPUs={got["allowed"]}, off the measured CPUs, and no '
                         f'intent records it: set it back by hand first (sudo systemctl set-property --runtime {unit} '
                         f'AllowedCPUs=)')
                return 1
            rows.append({'unit': unit, 'before': got['allowed']})
        value = isolation.cpulist(allowed)
        record = {'schema': 1, 'tool': 'scripts/dev/measure_isolation.py', 'applied_at': wall(),
                  'boot_id': Path('/proc/sys/kernel/random/boot_id').read_text().strip(), 'pid': os.getpid(),
                  'argv': sys.argv, 'note': self.note, 'measured': isolation.cpulist(self.measured), 'allowed': value,
                  'units': rows}
        self.write_intent(record)  # durable before the first set-property
        done = []
        try:
            with signals_raise():
                for row in rows:
                    got = self.set_cpus(row['unit'], value)
                    back = self.show(row['unit'])
                    done.append({'unit': row['unit'], 'set': got, 'after': back['allowed']})
                    if got['exit'] != 0 or back['allowed'] != value:
                        raise RuntimeError(f'{row["unit"]}: set-property exit {got["exit"]} ({got["stderr"]}), read back '
                                           f'{back["allowed"]!r}, not {value!r}')
        except (Exception, Interrupted) as exc:  # noqa: BLE001 -- every failure rolls the whole intent back
            self.say(f'apply failed: {exc}; rolling back every unit of the intent')
            code = 128 + exc.signum if isinstance(exc, Interrupted) else 1
            back = self.restore_from(record)
            return code if back == 0 else 1
        print(json.dumps({'applied': done, 'intent_file': str(self.intent), 'allowed': value,
                          'measured': record['measured']}, indent=2))
        self.say(f'applied: {", ".join(r["unit"] for r in rows)} AllowedCPUs={value}; after the measurement run '
                 f'`restore`')
        return 0

    # -- restore ----------------------------------------------------------------------------------------------------
    def restore(self) -> int:
        intent = self.read_intent()
        if intent is None:
            self.say(f'no isolation intent at {self.intent}: nothing to restore')
            return 0
        return self.restore_from(intent)

    def restore_from(self, intent: dict) -> int:
        probe = self.sudo_ok()
        if probe['exit'] != 0:
            self.say(f'restore failed: sudo -n is not available ({probe["exit"]}): {probe["stderr"]}; the intent '
                     f'stays at {self.intent}')
            return 1
        failed = []
        for row in reversed(intent['units']):
            got = self.set_cpus(row['unit'], row['before'])
            back = self.show(row['unit'])
            if back['exit'] == 0 and back['load'] == 'not-found':
                continue  # the unit is gone, its runtime property with it
            if got['exit'] != 0 or back['exit'] != 0 or back['allowed'] != row['before']:
                failed.append({'unit': row['unit'], 'before': row['before'], 'set': got, 'read_back': back})
        if failed:
            self.say(f'restore failed for {", ".join(f["unit"] for f in failed)}: {failed}; the intent stays at '
                     f'{self.intent}: run restore again')
            return 1
        self.remove_intent()
        self.say(f'restored: {", ".join(r["unit"] for r in intent["units"])}; intent removed')
        return 0


class signals_raise:
    """SIGTERM, SIGINT and SIGHUP raise Interrupted inside the block (so apply rolls back), as they were after it."""
    SIGNALS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)

    def __enter__(self):
        self.saved = {s: signal.getsignal(s) for s in self.SIGNALS}

        def handler(signum, _frame):
            raise Interrupted(signum)
        for s in self.SIGNALS:
            signal.signal(s, handler)

    def __exit__(self, *_exc):
        for s, h in self.saved.items():
            signal.signal(s, h)
        return False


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
