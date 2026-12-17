"""docs/m4-native-public-stream-sources.json, the file list behind docs/m4-native-public-streams.md: every committed
recording and frame catalog has exactly one entry, with the hash of the file as it is (S2B5-D-004). Entries are only
appended: docs/adr/ADR-043.md cites their line numbers."""
import hashlib,json,unittest
from helpers import ROOT

SOURCES='docs/m4-native-public-stream-sources.json'
PROTOCOL=ROOT/'tests/fixtures/protocol'
CATALOG='versioned compat frame catalog (not a live recording)'

def committed():
    """path -> the source wording its entry has, for tests/fixtures/protocol/<agent>/<version>/<case>/stdout.jsonl and
    every known-frames.json. The directories whose name starts with _ (provider faults, snapshot probes) are not an
    agent's protocol recordings; families/ has neither file."""
    found={p:'recorded' for p in PROTOCOL.glob('[!_]*/*/*/stdout.jsonl')}
    found.update((p,CATALOG) for p in PROTOCOL.rglob('known-frames.json'))
    return {str(p.relative_to(ROOT)):kind for p,kind in found.items()}

class PublicStreamSources(unittest.TestCase):
    def setUp(self):
        self.entries=json.loads((ROOT/SOURCES).read_text());self.files=committed()
    def test_every_committed_recording_and_frame_catalog_has_exactly_one_entry(self):
        for agent in ('claude','codex','pi'):
            self.assertTrue(any(f.startswith(f'tests/fixtures/protocol/{agent}/') for f in self.files),agent)
        listed=[e['path'] for e in self.entries]
        wrong={f:listed.count(f) for f in sorted(self.files) if listed.count(f)!=1}
        self.assertEqual(wrong,{},f'append one entry for each of these to {SOURCES} (never reorder or rewrite one)')
    def test_every_entry_has_the_hash_of_its_file(self):
        stale=[e['path'] for e in self.entries
               if not (ROOT/e['path']).is_file() or hashlib.sha256((ROOT/e['path']).read_bytes()).hexdigest()!=e['sha256']]
        self.assertEqual(stale,[],'an entry whose file is gone or changed')
    def test_an_entry_names_the_agent_version_and_kind_of_its_file(self):
        for e in self.entries:
            if e['path'] not in self.files:continue
            agent,version=e['path'].split('/')[3:5]
            self.assertEqual((e['agent'],e['version'],e['source']),(agent,version,self.files[e['path']]),e['path'])

if __name__=='__main__':unittest.main()
