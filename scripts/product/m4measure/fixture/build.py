"""Builds of the M4 release fixture (docs/adr/ADR-042.md decision 3, "SQLite helper" and "准备命令"; CR-042 decisions 1
and 4). One function builds the m4-sqlite helper for both the preparation command and the check's `release_build`, so
the two builds are the same argv, the same kept environment and the same copy step.

Every build runs in an `env -i` environment that keeps only PATH, HOME, CARGO_HOME, RUSTUP_HOME and CARGO_TARGET_DIR
(no LIBSQLITE3_SYS_* or SQLITE3_* variable reaches a build script), with `--release --locked --offline`. Every child
is started through `Children`, which waits for it before it returns and, should this process be interrupted, sends it
SIGTERM and waits for it before the interruption goes on: no child outlives the call that started it. Logs are the
children's complete stdout and stderr, never truncated.

Standard library only (the preparation command imports nothing outside the standard library and this directory).
"""
from __future__ import annotations
import hashlib, json, os, re, signal, subprocess, time
from pathlib import Path

KEPT_ENV = ('PATH', 'HOME', 'CARGO_HOME', 'RUSTUP_HOME', 'CARGO_TARGET_DIR')
SQLITE_VERSION = '3.54.1'
SQLITE_CRATE = 'libsqlite3-sys-0.39.1'
HELPER_DIR = 'scripts/product/m4measure/sqlite-helper'
HELPER_ARGV = ('cargo', 'build', '--release', '--locked', '--offline')
TERM_GRACE = 10.0
GIT_S = 120.0      # one git read of the local object store (ls-tree, cat-file, show); killed and waited after it


class BuildError(Exception):
    """A build, a lock comparison or a version read back failed: the build is unusable."""


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            h.update(block)
    return h.hexdigest()


def scrubbed_env(target: Path, base: dict | None = None) -> dict:
    """The five kept variables, CARGO_TARGET_DIR set to `target` (on the project disk, never the repository)."""
    base = os.environ if base is None else base
    home = base['HOME']
    env = {'PATH': base['PATH'], 'HOME': home,
           'CARGO_HOME': base.get('CARGO_HOME') or f'{home}/.cargo',
           'RUSTUP_HOME': base.get('RUSTUP_HOME') or f'{home}/.rustup',
           'CARGO_TARGET_DIR': str(target)}
    assert tuple(env) == KEPT_ENV
    return env


class Children:
    """Every child process this process starts, each waited for (`run`). A child still running when `run` is left by
    an exception (an interruption, a signal handler's exception) gets SIGTERM, then SIGKILL after TERM_GRACE, and is
    waited for before the exception goes on. `started` lists what ran: argv, pid, exit and seconds."""

    def __init__(self) -> None:
        self.started: list[dict] = []
        self.live: dict[int, subprocess.Popen] = {}

    def run(self, argv: list, *, stdout: Path, stderr: Path, cwd: Path | None = None, env: dict | None = None,
            stdin=subprocess.DEVNULL) -> dict:
        """Run argv to its end, its stdout and stderr written whole to the two files (new files: never appended)."""
        argv = [str(a) for a in argv]
        row = {'argv': argv, 'cwd': str(cwd) if cwd else None, 'stdout': str(stdout), 'stderr': str(stderr)}
        t0 = time.monotonic()
        with open(stdout, 'xb') as out, open(stderr, 'xb') as err:
            child = subprocess.Popen(argv, cwd=cwd, env=env, stdin=stdin, stdout=out, stderr=err, close_fds=True)
            self.live[child.pid] = child
            row['pid'] = child.pid
            self.started.append(row)
            try:
                row['exit'] = child.wait()
            finally:
                if child.returncode is None:
                    row['exit'] = self.stop(child)
                    row['interrupted'] = True
                self.live.pop(child.pid, None)
        row['elapsed_s'] = round(time.monotonic() - t0, 3)
        return row

    @staticmethod
    def stop(child: subprocess.Popen) -> int:
        """SIGTERM to our own unreaped child (its pid cannot be reused before the wait), SIGKILL after the grace."""
        try:
            child.send_signal(signal.SIGTERM)
            return child.wait(timeout=TERM_GRACE)
        except subprocess.TimeoutExpired:
            child.kill()
            return child.wait()

    def stop_all(self) -> None:
        for child in list(self.live.values()):
            self.stop(child)
            self.live.pop(child.pid, None)


def checked(row: dict, what: str) -> dict:
    if row.get('exit') != 0:
        raise BuildError(f'{what}: exit {row.get("exit")}; see {row["stderr"]}')
    return row


def lock_packages(text: str) -> dict:
    """The [[package]] entries of a Cargo.lock by (name, version): source, checksum and dependency list."""
    packages = {}
    for block in re.split(r'^\[\[package\]\]\s*$', text, flags=re.M)[1:]:
        fields = dict(re.findall(r'^(\w+) = "([^"]*)"\s*$', block, flags=re.M))
        deps = re.search(r'^dependencies = \[(.*?)\]', block, flags=re.M | re.S)
        fields['dependencies'] = sorted(re.findall(r'"([^"]+)"', deps.group(1))) if deps else []
        if 'name' not in fields or 'version' not in fields:
            raise BuildError(f'a lock entry without name or version: {block.strip()[:80]}')
        packages[(fields['name'], fields['version'])] = fields
    return packages


def compare_locks(helper: str, pin: str, own: str = 'm4-sqlite') -> list:
    """Every package of the helper's lock other than its own, field by field equal to the pin's entry."""
    mine, theirs = lock_packages(helper), lock_packages(pin)
    checked_ = []
    for key, entry in sorted(mine.items()):
        if key[0] == own:
            continue
        other = theirs.get(key)
        if other is None:
            raise BuildError(f'{key[0]} {key[1]}: not in the pin\'s Cargo.lock')
        for field in ('source', 'checksum', 'dependencies'):
            if entry.get(field) != other.get(field):
                raise BuildError(f'{key[0]} {key[1]}: {field} {entry.get(field)!r} differs from the pin\'s '
                                 f'{other.get(field)!r}')
        checked_.append(f'{key[0]} {key[1]}')
    if not any(name == 'libsqlite3-sys' for name, _ in mine):
        raise BuildError('the helper\'s lock has no libsqlite3-sys')
    return checked_


def header_source_id(text: str) -> str:
    """SQLITE_SOURCE_ID of a sqlite3.h."""
    found = re.findall(r'^#define SQLITE_SOURCE_ID\s+"([^"]+)"', text, flags=re.M)
    if len(found) != 1:
        raise BuildError(f'sqlite3.h: {len(found)} SQLITE_SOURCE_ID definitions')
    return found[0]


def blobs(repo: Path, commit: str, rel: str) -> list[tuple[str, bytes]]:
    """The regular files under `rel` in commit `commit` (path, content), by path: what a build copies, read from the
    repository's objects, so a later change to the working tree cannot reach the build."""
    out = subprocess.run(['git', '-C', str(repo), 'ls-tree', '-r', '-z', commit, '--', rel], capture_output=True,
                         check=True, timeout=GIT_S).stdout
    files = []
    for entry in out.split(b'\0'):
        if not entry:
            continue
        meta, path = entry.split(b'\t', 1)
        mode, kind, blob = meta.decode().split()
        if kind != 'blob' or mode not in ('100644', '100755'):
            raise BuildError(f'{path.decode()}: a {kind} of mode {mode}, not a regular file')
        content = subprocess.run(['git', '-C', str(repo), 'cat-file', 'blob', blob], capture_output=True,
                                 check=True, timeout=GIT_S).stdout
        files.append((path.decode(), content))
    return sorted(files)


def build_helper(repo: Path, commit: str, work: Path, logs: Path, pin_lock: str, children: Children,
                 base_env: dict | None = None) -> dict:
    """The m4-sqlite helper: its files of commit `commit` copied to <work>/helper (no target in the repository), its
    lock checked against the pin's Cargo.lock entry by entry, built in the scrubbed environment with CARGO_TARGET_DIR
    <work>/target-helper, then `m4-sqlite version` read back: SQLite 3.54.1 and the source id of the crate's own
    sqlite3.h. Logs go to <logs>/build-helper.* and <logs>/helper-version.*. A BuildError on any difference."""
    helper = work / 'helper'
    if helper.exists() or helper.is_symlink():
        raise BuildError(f'{helper} exists: every build copies into a new directory')
    files = blobs(repo, commit, HELPER_DIR)
    if not files:
        raise BuildError(f'no file under {HELPER_DIR} in {commit}')
    copied = []
    for name, content in files:
        dest = helper / Path(name).relative_to(HELPER_DIR)
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(content)
        copied.append({'path': name, 'sha256': sha256_file(dest)})
    lock_checked = compare_locks((helper / 'Cargo.lock').read_text(), pin_lock)
    env = scrubbed_env(work / 'target-helper', base_env)
    row = checked(children.run(list(HELPER_ARGV), cwd=helper, env=env, stdout=logs / 'build-helper.stdout',
                               stderr=logs / 'build-helper.stderr'), 'helper build')
    binary = Path(env['CARGO_TARGET_DIR']) / 'release' / 'm4-sqlite'
    if binary.is_symlink() or not binary.is_file():
        raise BuildError(f'the helper build left no {binary}')
    version_row = checked(children.run([binary, 'version'], env=env, stdout=logs / 'helper-version.stdout',
                                       stderr=logs / 'helper-version.stderr'), 'm4-sqlite version')
    try:
        version = json.loads(Path(version_row['stdout']).read_text())
    except ValueError as exc:
        raise BuildError(f'm4-sqlite version: not JSON ({exc})') from None
    headers = sorted(Path(env['CARGO_HOME']).glob(f'registry/src/*/{SQLITE_CRATE}/sqlite3/sqlite3.h'))
    if not headers:
        raise BuildError(f'no {SQLITE_CRATE}/sqlite3/sqlite3.h under CARGO_HOME')
    source_ids = {header_source_id(h.read_text(encoding='utf-8', errors='replace')) for h in headers}
    if version.get('libversion') != SQLITE_VERSION or len(source_ids) != 1 or {version.get('sourceid')} != source_ids:
        raise BuildError(f'm4-sqlite links {version}, not {SQLITE_VERSION} with {sorted(source_ids)}')
    return {'argv': list(HELPER_ARGV), 'cwd': 'helper', 'commit': commit, 'env': env, 'copied': copied, 'lock_checked': lock_checked,
            'binary': str(binary), 'sha256': sha256_file(binary), 'sqlite_version': version['libversion'],
            'sqlite_sourceid': version['sourceid'], 'headers': [str(h) for h in headers],
            'elapsed_s': row['elapsed_s']}
