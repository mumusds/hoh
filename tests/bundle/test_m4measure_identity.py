"""The fixture identity set is what the prebuilt million-event fixture was made with (DC-S2D-ROUND D1).

fixture_verify compares every tracked file under IDENTITY_DIRS with the digests in the prepared fixture's manifest, so
one changed byte there fails every formal run with FIXTURE_PROVENANCE. This list fails in the bundle instead. Changing
it means that the fixture has to be prepared again: a decision of the lead, never a side effect of another slice.
It has one entry per directory, in the order of IDENTITY_DIRS: the package of the builder, then its read helper."""
import hashlib
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest import mock
import unittest
from helpers import ROOT

sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import fixture_verify  # noqa: E402

IDENTITY = ({
    'CALLS.md': '6cad2c5694d83ecaf932bf65eb0c09a5b53dc56f2c8579952a090c3a3442a334',
    'build.py': 'a623ae8706dbe2020dd5df11e402f697a528ed2fac6f34283bcaad6f3ca43c92',
    'disk.py': 'da7ce59d32cb7dc0405f5cf5bc220a84d495d85a482002f48f757b01028ba08a',
    'm4_fixture.rs': '7da014c29aa8c4c88c81812aff8339bc85f136fba528f6b54b153d14e2254513',
    'pin.py': 'f2c6e776560a7a510796fdcbc227de307dc05f86057465f5d7135942443068c7',
    'prepare.py': 'abce939fa8ecdef62779edcea605866917a282d20f0edf6fed8de59e85633ca5',
}, {
    'Cargo.lock': '59a284b2e6b4887a3cddcb69ae63a5a7a8d4a4a3b7be8064689be33cc1816020',
    'Cargo.toml': '8659fd265f38b58aafe20ec8fc229eb4e0f287f7a479c278a8df1384c481dc6a',
    'rust-toolchain.toml': 'd13306be0ecda81ce779baa290ffb417380d525928477f16200884b5169cca33',
    'src/main.rs': 'a95d8b01e7ee5f7175ead4886a4746c7bf1e035c4afab8f2996e295c28f3cdf1',
})


class IdentitySet(unittest.TestCase):
    def test_s2d_identity_rejects_empty_lists_and_tracked_target_files(self):
        with self.subTest(case='both empty'), mock.patch.object(fixture_verify, 'IDENTITY_DIRS', ()), mock.patch(__name__ + '.IDENTITY', ()):
            with self.assertRaises(AssertionError):
                self.test_s2d_the_fixture_identity_set_is_the_prebuilt_fixtures()
        with tempfile.TemporaryDirectory(prefix='s2d1f2-identity-') as d:
            root = Path(d)
            target = root / 'builder/target'
            target.mkdir(parents=True)
            env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
            subprocess.run(['git', 'init', '-q', d], check=True, env=env)
            with mock.patch(__name__ + '.ROOT', root), mock.patch.object(fixture_verify, 'IDENTITY_DIRS', ('builder',)):
                with self.subTest(case='directory empty'), mock.patch(__name__ + '.IDENTITY', ({},)), self.assertRaises(AssertionError):
                    self.test_s2d_the_fixture_identity_set_is_the_prebuilt_fixtures()
                (root / 'builder/a').write_bytes(b'a')
                (target / 'b').write_bytes(b'b')
                subprocess.run(['git', '-C', d, 'add', '-f', 'builder/a', 'builder/target/b'], check=True, env=env)
                with mock.patch(__name__ + '.IDENTITY', ({'a': hashlib.sha256(b'a').hexdigest()},)):
                    with self.assertRaisesRegex(AssertionError, 'target/b'):
                        self.test_s2d_the_fixture_identity_set_is_the_prebuilt_fixtures()

    def test_s2d_the_fixture_identity_set_is_the_prebuilt_fixtures(self):
        self.assertTrue(fixture_verify.IDENTITY_DIRS)
        self.assertTrue(IDENTITY)
        self.assertEqual(len(fixture_verify.IDENTITY_DIRS), len(IDENTITY))
        changed = []
        for directory, listed in zip(fixture_verify.IDENTITY_DIRS, IDENTITY):
            self.assertTrue(listed, directory)
            tracked = subprocess.check_output(['git', 'ls-files', '-z', '--', directory], cwd=ROOT)
            found = {str(Path(name).relative_to(directory)): hashlib.sha256((ROOT / name).read_bytes()).hexdigest()
                     for name in os.fsdecode(tracked).split('\0') if name}
            self.assertTrue(found, directory)
            changed += sorted(f'{directory}/{name}' for name in found.keys() | listed.keys()
                              if found.get(name) != listed.get(name))
        self.assertEqual(changed, [], 'the prebuilt fixture would fail every formal run with FIXTURE_PROVENANCE')


if __name__ == '__main__':
    unittest.main()
