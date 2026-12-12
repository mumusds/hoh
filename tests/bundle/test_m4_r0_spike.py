"""scripts/dev/m4_r0_spike.py: the M4-T03 R0 pin spike's pure checks (docs/adr/ADR-042.md decision 3). Synthetic
fixtures under a temporary directory; never measurement evidence."""
import hashlib,sys,tempfile,unittest
from pathlib import Path
from helpers import ROOT

sys.path.insert(0,str(ROOT/'scripts/dev'))
import m4_r0_spike as spike  # noqa: E402

# M4T03F1-107: the lock, header and migration-name checks run against the production copies too, the ones the
# preparation command and release_build run (scripts/product/m4measure/fixture/build.py and prepare.py, imported as
# prepare imports its own build), not only against the superseded spike's.
FIXTURE=ROOT/'scripts/product/m4measure/fixture'
sys.path.insert(0,str(FIXTURE))
try:
    import prepare  # noqa: E402
finally:
    sys.path.remove(str(FIXTURE))

LOCK_PIN='''version = 4

[[package]]
name = "cc"
version = "1.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "aa"
dependencies = [
 "shlex",
]

[[package]]
name = "hoh-core"
version = "0.0.0"

[[package]]
name = "libsqlite3-sys"
version = "0.39.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "bb"
dependencies = [
 "cc",
]

[[package]]
name = "shlex"
version = "2.0.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "cc"
'''

def helper_lock(pin=LOCK_PIN):
    return pin.replace('name = "hoh-core"\nversion = "0.0.0"','name = "m4-sqlite"\nversion = "0.0.0"\ndependencies = [\n "libsqlite3-sys",\n]')

class PinFiles(unittest.TestCase):
    def tree(self,sql=b'002',lock=b'lock'):
        d=tempfile.TemporaryDirectory(prefix='m4t03-r0-test-');self.addCleanup(d.cleanup);root=Path(d.name)
        (root/'contracts/sql').mkdir(parents=True);(root/'contracts/sql/002_spec_drafting.sql').write_bytes(sql)
        (root/'Cargo.lock').write_bytes(lock);return root
    def pin(self,sql=b'002',lock=b'lock'):
        return {'sql_002_sha256':hashlib.sha256(sql).hexdigest(),'cargo_lock_sha256':hashlib.sha256(lock).hexdigest()}
    def test_equal_files_pass_with_their_digests(self):
        seen=spike.check_pin_files(self.tree(),self.pin())
        self.assertEqual(seen['Cargo.lock'],hashlib.sha256(b'lock').hexdigest())
    def test_a_changed_002_or_lock_fails_naming_the_file(self):
        with self.assertRaisesRegex(spike.SpikeError,'002_spec_drafting.sql'):
            spike.check_pin_files(self.tree(sql=b'003'),self.pin())
        with self.assertRaisesRegex(spike.SpikeError,'Cargo.lock'):
            spike.check_pin_files(self.tree(lock=b'other'),self.pin())
    def test_a_missing_or_linked_file_fails(self):
        root=self.tree();(root/'Cargo.lock').unlink()
        with self.assertRaisesRegex(spike.SpikeError,'not a regular file'):spike.check_pin_files(root,self.pin())
        (root/'Cargo.lock').symlink_to(root/'contracts/sql/002_spec_drafting.sql')
        with self.assertRaisesRegex(spike.SpikeError,'not a regular file'):spike.check_pin_files(root,self.pin())
    def test_the_constants_are_the_adr_pin(self):
        self.assertEqual(spike.PIN['commit'],'cc2c2df6fb2d5dccfdefc0af5d4170093f2223c2')
        self.assertEqual(spike.PIN['sql_002_sha256'],'950b4e57403d8fca46625ff9def64987f0494134e1884b60d266ccab7174865b')
        self.assertEqual(spike.PIN['cargo_lock_sha256'],'1e745cf42c9f5b03d83a425ebfd93b11e0bae5d1c68174ec42e9f025db0d0098')

class LockChecks:
    """The lock comparison's cases; `mod` is the module under test and `error` its exception."""
    def test_equal_entries_pass_and_the_own_package_is_skipped(self):
        self.assertEqual(self.mod.compare_locks(helper_lock(),LOCK_PIN),['cc 1.9.0','libsqlite3-sys 0.39.1','shlex 2.0.1'])
    def test_a_checksum_version_or_dependency_difference_fails(self):
        for old,new,why in [('checksum = "bb"','checksum = "bx"','checksum'),('version = "2.0.1"','version = "2.0.2"','not in the pin'),
                            (' "cc",\n]',' "cc",\n "pkg-config",\n]','dependencies'),
                            ('source = "registry+https://github.com/rust-lang/crates.io-index"\nchecksum = "bb"',
                             'source = "git+https://example.invalid/libsqlite3-sys"\nchecksum = "bb"','source')]:
            with self.subTest(why=why),self.assertRaisesRegex(self.error,why):
                self.mod.compare_locks(helper_lock().replace(old,new,1),LOCK_PIN)
    def test_a_lock_without_libsqlite3_sys_fails(self):
        lock=helper_lock().split('[[package]]\nname = "libsqlite3-sys"')[0]
        with self.assertRaisesRegex(self.error,'no libsqlite3-sys'):self.mod.compare_locks(lock,LOCK_PIN)
    def test_the_tracked_helper_lock_matches_the_pinned_entries_it_names(self):
        lock=(ROOT/'scripts/product/m4measure/sqlite-helper/Cargo.lock').read_text()
        names={n for n,_ in self.mod.lock_packages(lock)}
        self.assertEqual(names,{'m4-sqlite','libsqlite3-sys','cc','find-msvc-tools','shlex','pkg-config','vcpkg'})
        # The candidate's Cargo.lock still equals the pin's (docs/adr/ADR-042.md decision 6); the spike checks the pin's.
        self.assertIn('libsqlite3-sys 0.39.1',self.mod.compare_locks(lock,(ROOT/'Cargo.lock').read_text()))

class Locks(LockChecks,unittest.TestCase):
    mod=spike;error=spike.SpikeError

class ProductionLocks(LockChecks,unittest.TestCase):
    """M4T03F1-107: fixture/build.py, the copy the preparation command and release_build run."""
    mod=prepare.build;error=prepare.build.BuildError

class NameChecks:
    """The migration-name and header checks; `created_names`, `header_source_id` and `error` are the copies under test."""
    SQL='CREATE TABLE ui_a(x);\nCREATE UNIQUE INDEX ui_b ON ui_a(x) WHERE x=1;\ncreate index IF NOT EXISTS ui_c on ui_a(x);'
    def test_created_names(self):
        self.assertEqual(self.created_names(self.SQL),{'ui_a','ui_b','ui_c'})
        self.assertEqual(self.created_names('CREATE VIEW ui_v AS SELECT 1;\nCREATE TRIGGER ui_t AFTER INSERT ON ui_a BEGIN SELECT 1; END;'),
                         {'ui_v','ui_t'})
    def test_source_id_is_read_from_one_definition(self):
        self.assertEqual(self.header_source_id('#define SQLITE_SOURCE_ID      "2026-10-16 abc"\n'),'2026-10-16 abc')
        for text in ('','#define SQLITE_SOURCE_ID "a"\n#define SQLITE_SOURCE_ID "b"\n'):
            with self.subTest(text=text),self.assertRaises(self.error):self.header_source_id(text)

class ProductionNames(NameChecks,unittest.TestCase):
    """M4T03F1-107: prepare.py's created_names and build.py's header_source_id, the copies the preparation runs."""
    created_names=staticmethod(prepare.created_names);header_source_id=staticmethod(prepare.build.header_source_id)
    error=prepare.build.BuildError

class Readback(NameChecks,unittest.TestCase):
    created_names=staticmethod(spike.created_names);header_source_id=staticmethod(spike.header_source_id)
    error=spike.SpikeError
    def good(self):
        return {'user_version':2,'journal_mode':'wal','max_seq':7,'schema':[['table','events','events']],
                'tables':{'events':7,'runs':1}}
    def test_a_002_store_passes(self):
        spike.check_readback(self.good(),{'ui_a'},{'watermark':7,'at_least':{'runs':1}})
    def test_each_departure_fails(self):
        for change,why in [({'user_version':3},'user_version'),({'schema':[['index','ui_b','ui_a']]},'003 objects'),
                           ({'journal_mode':'delete'},'journal_mode'),({'max_seq':6},'watermark'),({'tables':{'runs':0}},'runs')]:
            with self.subTest(why=why),self.assertRaisesRegex(spike.SpikeError,why):
                spike.check_readback({**self.good(),**change},{'ui_b'},{'watermark':7,'at_least':{'runs':1}})

class Extrapolation(unittest.TestCase):
    def test_each_component_scales_by_its_own_ratio(self):
        size={'runs':10,'iterations':10,'events':100000,'objects':1000,'object_bytes':16384}
        out=spike.extrapolate({'setup':1,'iterations':2,'events':3,'objects':4,'backup':0.5,'integrity':0.5,'fixed':1},size)
        self.assertEqual(out['ratios'],{'setup':10,'iterations':10,'events':10,'objects':10,'backup':10,'integrity':10,'ends':10})
        self.assertAlmostEqual(out['total_s'],111.0);self.assertTrue(out['fits'])
    def test_over_the_cap_does_not_fit(self):
        size={'runs':1,'iterations':1,'events':1000,'objects':1,'object_bytes':16384}
        self.assertFalse(spike.extrapolate({'events':1},size)['fits'])
    def test_per_run_parts_are_fitted_over_two_run_counts(self):
        # a=1, b=0.1: R runs cost R + 0.1*R*(R-1)/2.
        cost=lambda r:{'iterations':r+0.1*r*(r-1)/2,'setup':2*r}
        out=spike.fit_runs([(40,cost(40)),(10,cost(10))])
        self.assertAlmostEqual(out['iterations']['a_s'],1.0);self.assertAlmostEqual(out['iterations']['b_s'],0.1)
        self.assertAlmostEqual(out['iterations']['full_s'],595.0);self.assertAlmostEqual(out['setup']['full_s'],200.0)
        with self.assertRaises(spike.SpikeError):spike.fit_runs([(10,cost(10)),(10,cost(10))])
    def test_full_estimate_uses_the_fit_and_the_biggest_event_fixture(self):
        size=lambda r:{'runs':r,'iterations':10,'events':10000*r,'objects':100*r,'object_bytes':16384}
        fx={'a':{'size':size(10),'timings_s':{'iterations':14.5*10,'setup':20,'objects':1}},
            'b':{'size':size(40),'timings_s':{'iterations':118*10,'setup':80,'objects':4}}}
        out=spike.full_estimate(fx)
        self.assertAlmostEqual(out['parts_s']['iterations'],5950.0);self.assertAlmostEqual(out['parts_s']['objects'],10.0)
        self.assertNotIn('events',out['parts_s'])
        self.assertFalse(out['fits']);self.assertIn('fitted',out['method'])
    def test_full_estimate_fits_only_fixtures_of_the_same_density_per_run(self):
        # The fit reads growth with earlier runs; fixtures with other events or objects per run would mix in growth
        # with density, so they are left out of it (a minimal fixture beside the probes is not fitted).
        size=lambda r,e,o:{'runs':r,'iterations':10,'events':e,'objects':o,'object_bytes':16384}
        fx={'min':{'size':size(1,1000,10),'timings_s':{'iterations':1,'setup':1}},
            'a':{'size':size(10,100000,1000),'timings_s':{'iterations':145,'setup':20}},
            'b':{'size':size(40,400000,4000),'timings_s':{'iterations':1180,'setup':80}}}
        out=spike.full_estimate(fx)
        self.assertEqual(out['fitted_runs'],[10,40])
        fx['b']['size']=size(40,1,4000)
        with self.assertRaisesRegex(spike.SpikeError,'density'):spike.full_estimate(fx)
    def test_per_run_series_fit_by_least_squares(self):
        # Run r costs 2 + 0.5*r seconds: a and b come back from the series alone, and the full sum follows.
        series=[[2+0.5*r,1000*(r+1)] for r in range(10)]
        out=spike.fit_per_run(series)
        self.assertAlmostEqual(out['a_s'],2.0);self.assertAlmostEqual(out['b_s'],0.5)
        self.assertAlmostEqual(out['full_s'],100*2+0.5*100*99/2)
        with self.assertRaises(spike.SpikeError):spike.fit_per_run([[1,1]])
    def test_size_specs(self):
        self.assertEqual(spike.parse_size('p=1,2,3,4')[1]['iterations'],2)
        self.assertNotIn('events_at',spike.parse_size('p=1,2,3,4')[1])
        for bad in ('p=1,2,3','=1,2,3,4','p=0,1,1,1','p=1,2,3,4,ends','p=1,2,3,4,tail','p=1,2,x,4'):
            with self.subTest(bad=bad),self.assertRaises(Exception):spike.parse_size(bad)
    def test_log_names_carry_the_prefix(self):
        self.assertEqual(spike.log_name('r0b','build-old.log'),'r0b-build-old.log')
        self.assertEqual(spike.log_name('r0','spike-summary.json'),'r0-spike-summary.json')
        for bad in ('','a/b','..','r0 b'):
            with self.subTest(bad=bad),self.assertRaises(spike.SpikeError):spike.log_name(bad,'x.log')

if __name__=='__main__':unittest.main()
