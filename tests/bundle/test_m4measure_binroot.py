"""M4-T05 S5b-4 DC-S5B4-BIN (option A; REQ-012, ADR-042 decision 4, the T10 binding chain C16): a TUI run's replay binds at
derive time after this execution's own teardown removed the release root that held the measured m4_measure.

cargo-tests.sh integration_exit runs `teardown --group release`, then `verdict --final`, then `derive`, then `collect`. The
teardown removes this execution's registered release root (release.root: m4/release-root.json), which holds the binary
m4/builds.json names, and its record (m4/teardown/record.json, __main__.cmd_teardown) lists that root as 'removed'.
derive.bound_replay recomputed the binary's digest at that path and so could never bind a formal T05 or T10 TUI run.

Option A: the measured binary still has builds.json's digest, and builds.json's digest is still the record's; at its path
there is either (i) a regular, single-named file with that digest now, or (ii) nothing at all (lstat's ENOENT, no other errno)
because this execution's release root, which lexically holds the path (neither path with '..'), was removed by this
execution's teardown (the root listed exactly once, as 'removed'). Every other state stays Unbound with a closed reason.

The run is test_m4measure_bound's synthetic one (Run): a stand-in m4_measure writes the report prepared for it."""
import json, os, shutil, sys, tempfile, unittest
from pathlib import Path
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
DOCS = ROOT / 'docs/m4-fixture-verification.md'
sys.path.insert(0, str(PKG))
import collect, derive, tui_path  # noqa: E402
from test_m4measure_bound import NAME, Run, invalid  # noqa: E402

ROOT_JSON, TEARDOWN = 'm4/release-root.json', 'm4/teardown/record.json'


def absent(name='m4_measure'):
    """What bound_replay said of an absent binary before DC-S5B4-BIN, and still says first."""
    return f'the measured m4_measure: {name}: FileNotFoundError'


ABSENT = absent()


class Chain:
    """A TUI run bound as the measure phase binds one, then left as the EXIT order leaves it: the measured m4_measure under
    this execution's registered release root, the root removed, and the release-group teardown's record listing it as
    'removed' among the other roots it removed. `inside`: the binary is in the release root (else in a directory beside
    it, removed with it)."""

    def __init__(self, test, inside=True):
        self.test, self.run = test, Run(test)
        self.ev = self.run.ev
        exec_id = collect.begin(self.ev)['exec_id']
        self.release = Path(tempfile.mkdtemp(prefix=f'm4-release-{exec_id}-', dir=self.run.root))
        st = self.release.stat()
        collect.bound_json(self.ev, self.ev / ROOT_JSON, {'path': str(self.release), 'dev': st.st_dev, 'ino': st.st_ino})
        self.home = self.release if inside else self.run.root / 'elsewhere'
        self.exe = self.home / 'target-candidate/release/examples/m4_measure'
        self.exe.parent.mkdir(parents=True)
        self.run.build(self.exe)
        self.run.builds(self.exe)
        record = self.run.bind()
        test.assertEqual((record['valid'], self.run.said), (True, []))
        # State (i): while the root stands, the binary at builds.json's path is re-hashed and binds.
        test.assertEqual(self.read().invalid, ())
        self.others = [str(self.run.root / 'm4spec-a'), str(self.run.root / 'm4spec-b')]

    def read(self):
        return tui_path.read_run(self.ev, NAME)

    def remove(self):
        """The release group's teardown: the release root (and the binary's directory beside it) gone."""
        for directory in {self.release, self.home}:
            shutil.rmtree(directory)
        self.test.assertFalse(os.path.lexists(self.exe))

    def teardown(self, roots=None):
        """m4/teardown/record.json as cmd_teardown writes it: the guardian's proof as a subrecord of this execution."""
        if roots is None:
            roots = [{'path': str(self.release), 'result': 'removed'}]
        roots = [{'path': self.others[0], 'result': 'removed'}, *roots, {'path': self.others[1], 'result': 'removed'}]
        proof = {'ok': True, 'group': 'release', 'problems': [], 'gate': False, 'mode': 'component',
                 'steps': {'order': [], 'processes': [], 'scopes': [], 'units': [], 'cgroups': [], 'roots': roots}}
        collect.subrecord(self.ev, 'teardown', proof, [])

    def exit_order(self):
        self.remove()
        self.teardown()
        return self

    def builds_path(self, path):
        """builds.json names `path` for the measured binary, with the same digest (the binary is its digest, R-3A-2102)."""
        self.edit('m4/builds.json', lambda b: b['builds']['candidate']['binaries']['m4_measure'].update(path=str(path)))

    def edit(self, rel, change):
        target = self.ev / rel
        data = json.loads(target.read_text())
        change(data)
        target.write_text(json.dumps(data))

    def unbound(self, reason):
        """bound_replay refuses with exactly `reason`; read_run's model is invalid with it."""
        with self.test.assertRaises(derive.Unbound) as caught:
            derive.bound_replay(self.ev, NAME)
        self.test.assertEqual(str(caught.exception), reason)
        invalid(self.test, self.read(), reason)


def another(run):
    """Another execution's identity, as an earlier run's file copied into this evidence directory has it."""
    return dict(run, exec_id='20261221T000000-000000', nonce='0' * 32)


class S5B4BinRemovedRoot(unittest.TestCase):
    """The one state the EXIT order always produces binds: the same report and record as before the teardown."""

    def test_s5b4_bin_the_exit_orders_removed_release_root_binds(self):
        chain = Chain(self)
        before = derive.bound_replay(chain.ev, NAME)
        chain.exit_order()
        self.assertFalse(os.path.lexists(chain.release))
        try:
            got = derive.bound_replay(chain.ev, NAME)
        except derive.Unbound as exc:
            self.fail(f"the EXIT order's state does not bind: {exc}")
        self.assertEqual(got, before)
        self.assertEqual(chain.read().invalid, ())
        # builds.json still names the removed path, and its digest is still the record's executable_sha256.
        built = derive.measured(chain.ev)
        self.assertEqual((built['path'], got[1]['executable_sha256']), (str(chain.exe), built['sha256']))

    def test_s5b4_bin_the_removed_binary_still_has_the_records_digest(self):
        # Absent at its path does not skip the digest: builds.json's must still be the record's.
        chain = Chain(self).exit_order()
        chain.edit('m4/builds.json', lambda b: b['builds']['candidate']['binaries']['m4_measure'].update(sha256='ab' * 32))
        chain.unbound('written by another m4_measure than the measured one')


class S5B4BinStaysUnbound(unittest.TestCase):
    """Every other state stays Unbound, each with its own closed reason (DC-S5B4-BIN option A)."""

    def test_s5b4_bin_a_present_file_is_rehashed(self):
        # After the teardown a file stands at the path again: it is re-hashed (state i), never taken as removed.
        for what, make, reason in (
                ('another digest', lambda p, kept: p.write_bytes(b'#!/bin/sh\nexit 0\n'), 'not the file m4/builds.json names'),
                ('a symbolic link to the same bytes', lambda p, kept: p.symlink_to(kept), 'm4_measure: a symbolic link'),
                ('a dangling symbolic link', lambda p, kept: p.symlink_to(p.with_name('gone')), 'm4_measure: a symbolic link'),
                ('a hard link to the same bytes', lambda p, kept: os.link(kept, p), 'm4_measure: 2 hard links'),
                ('a directory', lambda p, kept: p.mkdir(), 'm4_measure: not a regular file')):
            with self.subTest(file=what):
                chain = Chain(self)
                kept = chain.run.root / 'kept'
                shutil.copy2(chain.exe, kept)
                chain.exit_order()
                chain.exe.parent.mkdir(parents=True)
                make(chain.exe, kept)
                chain.unbound(f'the measured m4_measure: {reason}')
            self.doCleanups()

    def test_s5b4_bin_an_absent_binary_outside_the_release_root(self):
        chain = Chain(self, inside=False).exit_order()
        chain.unbound(f"{ABSENT}, and it lay outside this execution's release root")
        self.doCleanups()
        # Lexically: a sibling whose name begins with the root's is outside; so is the root itself.
        for what, path in (('a sibling with the root as a prefix', lambda c: f'{c.release}-other/m4_measure'),
                           ('the root itself', lambda c: str(c.release))):
            with self.subTest(path=what):
                chain = Chain(self).exit_order()
                chain.builds_path(path(chain))
                chain.unbound(f"{absent(Path(path(chain)).name)}, and it lay outside this execution's release root")
            self.doCleanups()

    def test_s5b4_bin_no_teardown_record(self):
        chain = Chain(self)
        chain.remove()
        chain.unbound(f'{ABSENT}, and no {TEARDOWN}')

    def test_s5b4_bin_another_executions_teardown_record(self):
        chain = Chain(self).exit_order()
        chain.edit(TEARDOWN, lambda d: d.update(run=another(d['run'])))
        chain.unbound(f"{ABSENT}, and {TEARDOWN} is not this execution's")

    def test_s5b4_bin_no_release_root_of_this_execution(self):
        chain = Chain(self).exit_order()
        chain.edit(ROOT_JSON, lambda d: d.update(run=another(d['run'])))
        chain.unbound(f"{ABSENT}, and {ROOT_JSON} is not this execution's")
        (chain.ev / ROOT_JSON).unlink()
        chain.unbound(f'{ABSENT}, and no {ROOT_JSON}')

    def test_s5b4_bin_the_root_not_removed_by_this_executions_teardown(self):
        for what, result, kind in (('refused', 'refused: a protected path', 'refused'),
                                   ('not_proven', 'not_proven: root identity changed', 'not_proven'),
                                   ('error', 'error: root close', 'error'), ('absent', 'absent', 'absent'),
                                   ('another word', 'gone', 'another result'),
                                   ('not a string', ['removed'], 'another result')):
            with self.subTest(result=what):
                chain = Chain(self)
                chain.remove()
                chain.teardown([{'path': str(chain.release), 'result': result}])
                chain.unbound(f"{ABSENT}, and this execution's teardown did not remove its release root: {kind}")
            self.doCleanups()
        for what, roots, why in (('not listed', lambda c: [], 'did not list its release root'),
                                 ('listed under another spelling',
                                  lambda c: [{'path': str(c.release) + '/', 'result': 'removed'}], 'did not list its release root'),
                                 ('listed twice', lambda c: [{'path': str(c.release), 'result': 'removed'}] * 2,
                                  'listed its release root more than once')):
            with self.subTest(roots=what):
                chain = Chain(self)
                chain.remove()
                chain.teardown(roots(chain))
                chain.unbound(f"{ABSENT}, and this execution's teardown {why}")
            self.doCleanups()

    def test_s5b4_bin_a_path_with_dotdot_or_a_relative_one(self):
        dotted = "'..' in its path or the release root's"
        chain = Chain(self).exit_order()
        chain.builds_path(chain.release / 'target-candidate/../target-candidate/release/examples/m4_measure')
        chain.unbound(f'{ABSENT}, and {dotted}')
        self.doCleanups()
        # The release root's own path spelled with '..', and the teardown listing exactly that spelling as removed.
        chain = Chain(self)
        chain.remove()
        spelled = f'{chain.release.parent}/x/../{chain.release.name}'
        chain.edit(ROOT_JSON, lambda d: d.update(path=spelled))
        chain.teardown([{'path': spelled, 'result': 'removed'}])
        chain.unbound(f'{ABSENT}, and {dotted}')
        self.doCleanups()
        # A relative release root (no '..'), listed as removed; a relative binary path.
        relative = "its path or the release root's is relative"
        chain = Chain(self)
        chain.remove()
        chain.edit(ROOT_JSON, lambda d: d.update(path=chain.release.name))
        chain.teardown([{'path': chain.release.name, 'result': 'removed'}])
        chain.unbound(f'{ABSENT}, and {relative}')
        self.doCleanups()
        chain = Chain(self).exit_order()
        chain.builds_path(f'{chain.release.name}/m4_measure')
        chain.unbound(f'{ABSENT}, and {relative}')

    def test_s5b4_bin_an_errno_other_than_enoent(self):
        # lstat's ENOTDIR (a file where the root was), ELOOP (the root a link to itself), ENAMETOOLONG (a name too long in a
        # directory that is there: a lookup in the removed root would end at ENOENT first): never 'removed'.
        for what, make, error in (
                ('ENOTDIR', lambda c: c.release.write_text('a file'), 'NotADirectoryError'),
                ('ELOOP', lambda c: c.release.symlink_to(c.release), 'OSError'),
                ('ENAMETOOLONG', lambda c: c.builds_path(c.run.root / ('x' * 300) / 'm4_measure'), 'OSError')):
            with self.subTest(errno=what):
                chain = Chain(self).exit_order()
                make(chain)
                chain.unbound(f'the measured m4_measure: m4_measure: {error}')
            self.doCleanups()

    def test_s5b4_bin_the_records_of_the_removal_are_whole(self):
        # release-root.json and the teardown record are files of the chain at derive time: one name each, no link.
        for rel in (ROOT_JSON, TEARDOWN):
            for how, why in (('a symbolic link', 'a symbolic link'), ('a hard link', '2 hard links')):
                with self.subTest(file=rel, how=how):
                    chain = Chain(self).exit_order()
                    path, moved = chain.ev / rel, chain.run.root / 'moved.json'
                    if how == 'a symbolic link':
                        path.rename(moved)
                        path.symlink_to(moved)
                    else:
                        os.link(path, moved)
                    chain.unbound(f'{ABSENT}, and {rel}: {why}')
                self.doCleanups()

    def test_s5b4_bin_a_record_of_the_removal_that_is_not_an_object_or_names_no_root(self):
        for rel, what, change, why in (
                (ROOT_JSON, 'no path', lambda p: p.write_text(json.dumps({k: v for k, v in json.loads(p.read_text()).items()
                                                                          if k != 'path'})), f'{ROOT_JSON} names no root'),
                (ROOT_JSON, 'a path not a string', lambda p: p.write_text(json.dumps(dict(json.loads(p.read_text()),
                                                                                         path=['x']))),
                 f'{ROOT_JSON} names no root'),
                (ROOT_JSON, 'not JSON', lambda p: p.write_text('{'), f'{ROOT_JSON}: JSONDecodeError'),
                (ROOT_JSON, 'an array', lambda p: p.write_text('[]'), f'{ROOT_JSON}: AttributeError'),
                (TEARDOWN, 'not JSON', lambda p: p.write_text('{'), f'{TEARDOWN}: JSONDecodeError'),
                (TEARDOWN, 'an array', lambda p: p.write_text('[]'), f'{TEARDOWN}: AttributeError')):
            with self.subTest(file=rel, what=what):
                chain = Chain(self).exit_order()
                change(chain.ev / rel)
                chain.unbound(f'{ABSENT}, and {why}')
            self.doCleanups()

    def test_s5b4_bin_a_teardown_record_of_another_shape(self):
        for what, change in (('no steps', lambda d: d['record'].pop('steps')),
                             ('roots not a list', lambda d: d['record']['steps'].update(roots={'path': 'x'})),
                             ('a root not an object', lambda d: d['record']['steps']['roots'].append('x')),
                             ('another subcase', lambda d: d.update(subcase='admission'))):
            with self.subTest(shape=what):
                chain = Chain(self).exit_order()
                chain.edit(TEARDOWN, change)
                chain.unbound(f'{ABSENT}, and {TEARDOWN} is not a teardown record')
            self.doCleanups()


class S5B4BinDocs(unittest.TestCase):
    def test_s5b4_bin_the_docs_state_the_removed_root(self):
        docs = ''.join(line.strip() for line in DOCS.read_text(encoding='utf-8').splitlines())
        for words in ('DC-S5B4-BIN', '`lstat` 只得到 ENOENT', '本次执行的 `m4/release-root.json`', '在字面上位于这个根之内',
                      '本次执行的 `m4/teardown/record.json`', '恰好列出这个根一次、结果为 `removed`', '都不含 `..`'):
            self.assertIn(words, docs)


if __name__ == '__main__':
    unittest.main()
