"""python3 scripts/product/m4measure <command>: the M4 measurement wrapper and its parts (CR-028 §5.1, D4, C1, C5).

  shared      -- CMD   run CMD under the shared D4 lock (ordinary cargo/check loads); a no-op with a note where the
                       host registers no measurement lock (Q4); inside a verified exclusive holder no request is made.
  verify-inherited     print the verified exclusive context of HOH_M4_LOCKS (exit 1 when it does not verify).
"""
from __future__ import annotations
import argparse, fcntl, json, os, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import locks  # noqa: E402


def lockset(a) -> locks.LockSet:
    return locks.LockSet.fixture(Path(a.fixture_locks)) if a.fixture_locks else locks.LockSet.machine()


def say(text: str) -> None:
    print(f'm4measure: {text}', file=sys.stderr, flush=True)


def cmd_shared(a) -> int:
    ls = lockset(a)
    argv = a.command[1:] if a.command[:1] == ['--'] else a.command
    if not argv:
        say('shared needs a command')
        return 64
    if 'HOH_M4_LOCKS' in os.environ:
        try:
            ctx = locks.verify_inherited(os.environ)
        except locks.InheritError as exc:
            say(f'FAIL: inherited measurement locks do not verify: {exc}')
            return 1
        if ctx['measure']['path'] != str(ls.measure):
            say(f'FAIL: the inherited measurement lock {ctx["measure"]["path"]} is not {ls.measure}')
            return 1
        os.execvp(argv[0], argv)
    try:
        fac = locks.check_facility(ls)
    except locks.FacilityError as exc:
        say(f'FAIL: measurement facility: {exc}')
        return 1
    if not fac['registered']:
        say(f'{fac["note"]}; running without the shared measurement lock')
        os.execvp(argv[0], argv)
    fd = os.open(ls.measure, os.O_RDONLY | os.O_NOFOLLOW)
    st = os.fstat(fd)
    if (st.st_dev, st.st_ino) != (fac['lock']['dev'], fac['lock']['ino']):
        say('FAIL: the measurement lock changed between its check and its open')
        return 1
    try:
        fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        say(f'waiting for the shared measurement lock {ls.measure} (a measurement holds it)')
        fcntl.flock(fd, fcntl.LOCK_SH)
    os.set_inheritable(fd, True)
    os.execvp(argv[0], argv)
    return 127


def cmd_verify(a) -> int:
    try:
        print(json.dumps(locks.verify_inherited(os.environ)))
        return 0
    except locks.InheritError as exc:
        say(f'FAIL: {exc}')
        return 1


def main(argv=None) -> int:
    p = argparse.ArgumentParser(prog='m4measure', description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='cmd', required=True)
    s = sub.add_parser('shared')
    s.add_argument('--fixture-locks', help='component seam: the lock pair under this directory, never the machine locks')
    s.add_argument('command', nargs=argparse.REMAINDER)
    s.set_defaults(func=cmd_shared)
    s = sub.add_parser('verify-inherited')
    s.set_defaults(func=cmd_verify)
    a = p.parse_args(argv)
    return a.func(a)


if __name__ == '__main__':
    sys.exit(main())
