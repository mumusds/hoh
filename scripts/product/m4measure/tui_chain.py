"""The files of a TUI run's binding, held the same way when a run is bound and when it is read (M4-T10 S2-B r6 phase C fix 1;
DC-T10S2B-OBS r6 C5, C12, Amendment 8 C16, C17, Amendment 9 C21).

The chain is the binary m4/builds.json names, builds.json, the run's record.json, replay.json and each sealed file. Every one
is a regular file with one name: a symlink, a second hard link or any other entry is refused before a byte of it is read.
The binary alone may have two (Amendment 9 C21; release.py:107 records an example's path, which cargo hard-links to another
name beside it): its own is `m4_measure`, and exactly one other entry of its directory is the same file, named `m4_measure-`
and 16 lowercase hex digits. A third name, another base name, a partner elsewhere or of any other form is refused.

- `linked`: what stands in a place of the chain and may not, asked of every place before any of them is read.
- `read`: a file's bytes; `digest`: the binary's sha256; both through a descriptor of the file that was checked.
- `image`: the binary's bytes in a sealed memory file and their sha256: what is executed is what was hashed (C17).
- `markers`: the refusal artifacts in a directory (C12.3).
- `unpublished`: what one half of a report publishes that its sealed files do not hold (C5, R-1851).
"""
from __future__ import annotations

import contextlib
import fcntl
import hashlib
import json
import os
import re
import stat
from pathlib import Path

# The sealed files a replay reads, each half's: its report names every one that is there with its digest (C12.2).
SEALED = {'proxy': ('proxy-calls.jsonl', 'proxy-c2h.bin', 'proxy-h2c.bin', 'proxy.jsonl'),
          'driver': ('driver-calls.jsonl', 'driver-pty.bin', 'driver-plan.json', 'driver.jsonl')}
# What a producer whose run is not whole leaves (tui_env.rs REFUSALS): with any of them the directory has no evidence,
# whatever else it holds (C12.3).
REFUSALS = ('token-verdict.json', 'driver-invalid.json', 'proxy-invalid.json')
BLOCK = 1 << 20
BINARY = 'm4_measure'         # the measured example, as cargo names it; its partner is cargo's own name of the same file
PARTNER = re.compile(BINARY + '-[0-9a-f]{16}')
MFD_EXEC = 0x10              # linux/memfd.h (6.3): the file may be executed, whatever vm.memfd_noexec defaults to


class Refused(Exception):
    """A file of the chain that is not what it must be."""


def whole(path: Path, binary: bool = False) -> os.stat_result:
    """`path` is a regular file with one name (`binary`: or with cargo's one partner too, `_partnered`), or Refused: lstat
    alone, no byte read."""
    path = Path(path)
    try:
        st = os.lstat(path)
    except (OSError, ValueError) as exc:
        raise Refused(f'{path.name}: {type(exc).__name__}') from None
    if stat.S_ISLNK(st.st_mode):
        raise Refused(f'{path.name}: a symbolic link')
    if not stat.S_ISREG(st.st_mode):
        raise Refused(f'{path.name}: not a regular file')
    if st.st_nlink != 1 and not (binary and st.st_nlink == 2 and _partnered(path, st)):
        raise Refused(f'{path.name}: {st.st_nlink} hard links')
    return st


def linked(paths) -> str | None:
    """Why the first of `paths` that is there may not be, as it is, a file of the chain; else None."""
    try:
        for path in paths:
            if os.path.lexists(path):
                whole(path)
    except Refused as exc:
        return str(exc)
    return None


def _partnered(path: Path, st: os.stat_result) -> bool:
    """C21: the file is m4_measure, and of the other entries beside it exactly one is the same file, by cargo's name for it."""
    try:
        with os.scandir(path.parent) as entries:
            others = [e.name for e in entries if e.name != path.name and e.inode() == st.st_ino
                      and e.stat(follow_symlinks=False).st_dev == st.st_dev]
    except OSError:
        return False
    return path.name == BINARY and len(others) == 1 and PARTNER.fullmatch(others[0]) is not None


def _blocks(path: Path, binary: bool = False):
    """The file's bytes, block by block, through a descriptor of the very file `whole` accepted, with the names it had then
    (R-3A-2101)."""
    st = whole(path, binary)
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
        try:
            now = os.fstat(fd)
            if (now.st_dev, now.st_ino, now.st_nlink) != (st.st_dev, st.st_ino, st.st_nlink):
                raise Refused(f'{Path(path).name}: another file, or another number of hard links, now')
            while block := os.read(fd, BLOCK):
                yield block
        finally:
            os.close(fd)
    except OSError as exc:
        raise Refused(f'{Path(path).name}: {type(exc).__name__}') from None


def read(path: Path) -> bytes:
    """The bytes of a file of the chain, or Refused."""
    return b''.join(_blocks(path))


def digest(path: Path) -> str:
    """The sha256 of the measured binary at `path`, or Refused."""
    h = hashlib.sha256()
    for block in _blocks(path, binary=True):
        h.update(block)
    return h.hexdigest()


@contextlib.contextmanager
def image(path: Path):
    """The measured binary's bytes in a memory file of this process, sealed against every later write, and their sha256,
    taken from that file after the seals (C17): (what to execute, the descriptor's path, for a child that inherits it; the
    digest), or Refused. It has the file's own permissions, so a file that may not run does not run from here."""
    mode = stat.S_IMODE(whole(path, binary=True).st_mode)
    fd = os.memfd_create(Path(path).name, os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING | MFD_EXEC)
    try:
        for block in _blocks(path, binary=True):
            while block:
                block = block[os.write(fd, block):]
        os.fchmod(fd, mode)
        fcntl.fcntl(fd, fcntl.F_ADD_SEALS,
                    fcntl.F_SEAL_SEAL | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_WRITE)
        h, at = hashlib.sha256(), 0
        while block := os.pread(fd, BLOCK, at):
            h.update(block)
            at += len(block)
        yield f'/proc/self/fd/{fd}', h.hexdigest()
    finally:
        os.close(fd)


def markers(d: Path) -> list:
    """C12.3: the refusal artifacts in the directory, whatever kind of entry has the name."""
    return [name for name in REFUSALS if os.path.lexists(Path(d) / name)]


def same(a, b) -> bool:
    """One JSON value: of the same types too (Python's True equals 1, its 1 equals 1.0)."""
    return json.dumps(a, sort_keys=True) == json.dumps(b, sort_keys=True)


def within(a, b) -> bool:
    """Every field of `a`, at any depth of objects, is `b`'s."""
    if isinstance(a, dict) and isinstance(b, dict):
        return all(k in b and within(v, b[k]) for k, v in a.items())
    return same(a, b)


def unpublished(part: dict, half: str, sealed: dict) -> list:
    """R-1851: what the report publishes is the sealed files' (C7.5, C12.4, C16.4): each line of its journal, written as its
    producer writes one (serde_json's compact form), is the sealed journal's, byte for byte and in its order; its `capture`
    holds only fields of the call records' end record. `sealed`: the bytes of the half's files, by name. No fact is read from
    a live journal here: it can only refuse."""
    calls, _, _, journal = SEALED[half]
    problems = []
    try:
        lines = b''.join(json.dumps(line, separators=(',', ':'), ensure_ascii=False).encode() + b'\n'
                         for line in part['journal'])
    except (KeyError, TypeError, ValueError, RecursionError):
        lines = None
    if lines != sealed[journal]:
        problems.append(f'its journal is not {journal} (R-1851)')
    try:
        end = json.loads(sealed[calls].splitlines()[-1])
    except (ValueError, IndexError, RecursionError) as exc:
        return problems + [f'{calls} has no end record: {type(exc).__name__}']
    capture = part.get('capture')
    if not isinstance(capture, dict) or not isinstance(end, dict) or not within(capture, end):
        problems.append(f'its capture is not the end record of {calls} (R-1851)')
    return problems
