"""scripts/product/adapter-live.sh's qa path (TEST-053-05, docs/adr/ADR-029.md S7) and its commander path (TEST-021-07,
docs/adr/ADR-032.md, CR-024) with fake agents and a stand-in for the ignored live tests: availability and root are judged
by the script before any test runs, the qa verdict maps to TEST-053-05, and nothing but a live run's own verdict with the
native sessions of its bindings is ever a PASS; TEST-021-07 is v1 only: not run and not counted under v0.1, counted
under v1. No agent and no cargo is ever run: every program the script finds is this test's own, the registered agent
snapshot C' included (a directory of fake launchers with a stand-in `tools/agent_snapshot.py verify`; docs/adr/ADR-045.md
decisions 2, 3, 5-7: the binding, the use lock, E-live, TEST-014-05's row and the doctor post-assertion)."""
import fcntl,hashlib,json,os,re,shlex,shutil,signal,subprocess,sys,tempfile,threading,time,unittest
from pathlib import Path
from helpers import ROOT,install_m4_stand_in,own_python

QA_TEST='crates/hoh-app/tests/verification_live.rs::verification_live_candidate_to_qa'
QA_BLOCKED={'qa':{'status':'BLOCKED','detail':'fake','sessions':[]}}  # for tests of the other rows' exit code
QA_ARGV=['test','-p','hoh-app','--locked','--test','verification_live','--','--ignored','--exact',
         'verification_live_candidate_to_qa','--nocapture']
# The stand-in for `cargo test`: records how it was called and writes the verdict FAKE_VERDICTS gives for the test it
# was asked to run (none when it gives none), as the ignored test would into HOH_LIVE_OUT.
FAKE_CARGO=r"""import json,os,subprocess,sys
args=sys.argv[1:]
facts={'fd9_open':os.path.exists('/proc/self/fd/9'),'path_head':os.environ.get('PATH','').split(':')[:2],
       'path':os.environ.get('PATH','').split(':'),
       'tmpdir':os.environ.get('TMPDIR'),'names':sorted(k for k in os.environ if k.startswith(('HOH_AGENT_SNAPSHOT','PI_','NODE_','DISABLE_','CODEX_MANAGED_','LD_'))),
       'hoh':sorted(k for k in os.environ if k.startswith('HOH_'))}
with open(os.environ['CALLS'],'a') as f:f.write(json.dumps({'argv':args,'env':{k:v for k,v in os.environ.items() if k.startswith('HOH_LIVE')},'facts':facts})+'\n')
if os.environ.get('FAKE_TRY_OUTER_EVIDENCE'):
    # A scenario's descendant inherits cargo's environment, as the in-process host and its agents do. Reproduce a
    # fixture check run directly by an agent, without the inner run-check assigning its own evidence directory.
    subprocess.run([sys.executable,'-c', '''import json,os
if os.environ.get('HOH_EVIDENCE_DIR'):
    with open(os.path.join(os.environ['HOH_EVIDENCE_DIR'],'test-results.jsonl'),'a') as f:
        f.write(json.dumps({'schema_version':'1.0','test_id':'TEST-090-02','name':'fixture','status':'FAIL'})+'\\n')
'''],check=True)
    with open(os.environ['FAKE_TRY_OUTER_EVIDENCE'],'a') as f:
        f.write(json.dumps({k:v for k,v in os.environ.items() if k in
            ('HOH_EVIDENCE_DIR','HOH_CHECK_ID','HOH_CANDIDATE_ID','HOH_SPEC_SHA256','HOH_CANDIDATE_FILE','HOH_CHECK_RECORD_ID')})+'\n')
name=args[args.index('--exact')+1]
agent={'claude_live_turns_resume_and_cancel':'claude','codex_live_turn_and_cancel':'codex','pi_live_turns_resume_and_cancel':'pi',
       'doctor_live_versions_whitelist_and_verified_logins':'doctor','verification_live_candidate_to_qa':'qa',
       'commander_live_read_only_turns':'commander','steer_live::test_017_02_steer_boundaries_live':'steer',
       'public_streams_live_three_agents_detach_cancel':'publicstreams'}[name]
open(os.path.join(os.environ['HOH_LIVE_OUT'],'shared-name.txt'),'w').write(agent)
for rel,text in json.loads(os.environ.get('FAKE_FILES','{}')).get(agent,{}).items():
    path=os.path.join(os.environ['HOH_LIVE_OUT'],rel);os.makedirs(os.path.dirname(path),exist_ok=True);open(path,'w').write(text)
v=json.loads(os.environ.get('FAKE_VERDICTS','{}')).get(agent)
if v is not None:open(os.path.join(os.environ['HOH_LIVE_OUT'],agent+'-live-verdict.json'),'w').write(json.dumps(v))
"""
DEFAULT={'developer':'claude','qa':'pi','reviewer':'codex'}
SNAPSHOT_ID='snap-20261206-0123456789ab'
# The stand-in `tools/agent_snapshot.py verify`: FAKE_VERIFY lists the results of its calls in order (the last one
# repeats; default OK), each for the directory it is given, with the snapshot's fixed identity.
FAKE_SNAPSHOT_TOOL=r"""import json,os,sys
assert sys.argv[1]=='verify',sys.argv
calls=os.environ['VERIFY_CALLS'];n=sum(1 for _ in open(calls)) if os.path.exists(calls) else 0
open(calls,'a').write(sys.argv[2]+'\n')
results=json.loads(os.environ.get('FAKE_VERIFY','["OK"]'));result=results[min(n,len(results)-1)]
print(json.dumps({'result':result,'path':os.path.realpath(sys.argv[2]),'snapshot_id':os.path.basename(sys.argv[2]),
                  'closure_sha256':'c'*64,'snapshot_json_sha256':'d'*64 if n==0 or result=='OK' else 'e'*64,'detail':'fake '+result}))
if os.environ.get('VERIFY_LOCK'):
    import fcntl
    snap=os.path.realpath(sys.argv[2])
    lock=os.path.join(os.path.dirname(snap),'.locks',os.path.basename(snap)+'.lock')
    state='absent'
    if os.path.exists(lock):
        fd=os.open(lock,os.O_RDWR)
        try:
            fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);state='free';fcntl.flock(fd,fcntl.LOCK_UN)
        except BlockingIOError:
            state='busy'
        os.close(fd)
    open(calls+'.lock','a').write(state+'\n')
sys.exit({'OK':0,'MODIFIED':1}.get(result,3))
"""

def session(agent,sid):return {'agent':agent,'cli_version':'FAKE-1.0','session_id':sid,'resolved_model':'fake-model'}

def passed(agents=DEFAULT):
    """A PASS verdict as the live test writes one: a native session of each bound agent (the Developer's and the QA's
    distinct even when both are claude)."""
    return {'status':'PASS','detail':'fake','agents':agents,
            'sessions':[session(agents[r],f'native-{r}') for r in ('developer','qa','reviewer')]}

FIELD_AGENT={'claude':'claude','codex':'codex','pi':'pi','cancel':'claude'}

def cause(origin,tag,agent,subject=None,upstream=None):
    """A field's typed cause as driver.rs cause_json writes it (DC-S2C-ROWS rev 2)."""
    return {'origin':origin,'tag':tag,'agent':agent,'auth_subject':subject}|({'upstream':upstream} if upstream else {})

def field(name,status):
    """A field as driver.rs field_json writes one: PASS row Pass, FAIL row A, BLOCKED an (e) after its own quota frame."""
    if status=='PASS':return {'status':'PASS','row':'Pass','reasons':[],'cause':None}
    if status=='FAIL':return {'status':'FAIL','row':'A','reasons':['broken'],'cause':None}
    if status=='BLOCKED':return {'status':'BLOCKED','row':'E','reasons':['after quota frame'],'cause':cause('own','quota',FIELD_AGENT[name])}
    return {'status':status}

def streams(claude='PASS',codex='PASS',pi='PASS',cancel='PASS',status=None,sessions=('claude','codex','pi')):
    """A TEST-014-05 verdict as the driver writes one: its four fields and the row DC-S2-VERDICT gives them."""
    fields={'claude':claude,'codex':codex,'pi':pi,'cancel':cancel}
    row='FAIL' if 'FAIL' in fields.values() else 'PASS' if set(fields.values())=={'PASS'} else 'BLOCKED'
    return {'status':status or row,'detail':'; '.join(f'{k}={v}' for k,v in fields.items()),
            'sessions':[session(a,f'native-ps-{a}') for a in sessions],'fields':{k:field(k,v) for k,v in fields.items()}}

class Harness(unittest.TestCase):
    """The script in a directory of its own, with this test's fakes, stand-in cargo and stand-in snapshot only."""
    def setUp(self):
        t=tempfile.TemporaryDirectory(prefix='hoh-adapter-live-');self.addCleanup(t.cleanup);self.root=Path(t.name)
        (self.root/'scripts/product').mkdir(parents=True)
        for name in ('adapter-live.sh','adapter_live.py','live_faults.py','live_login_status.py'):
            shutil.copy(ROOT/'scripts/product'/name,self.root/'scripts/product'/name)
        install_m4_stand_in(self.root/'scripts/product')  # the shared measurement lock's guard, held (M4T03A-210)
        self.bin=self.root/'bin';self.bin.mkdir();self.tools=self.root/'tools';self.tools.mkdir()
        # Only the tools the script uses, and none of the system's PATH: an agent installed there is never found.
        # `env` removes inherited HOH_* names that are not shell identifiers (S2D0-R-200).
        for tool in ['dirname','basename','mkdir','rm','id','mktemp','flock','cp','env','sleep']:
            found=shutil.which(tool,path='/usr/bin:/bin');self.assertIsNotNone(found,tool);os.symlink(found,self.tools/tool)
        (self.tools/'agent_snapshot.py').write_text(FAKE_SNAPSHOT_TOOL)
        (self.root/'cargo.py').write_text(FAKE_CARGO)
        # bash, not the script() default of /bin/sh: dash drops environment names that are not identifiers, so a
        # /bin/sh cargo would hide an inherited HOH_* name the scenario's binary still receives (S2D0-R-200).
        cargo=self.bin/'cargo'
        cargo.write_text(f'#!/bin/bash\nexec {shlex.quote(sys.executable)} {shlex.quote(str(self.root/"cargo.py"))} "$@"\n')
        cargo.chmod(0o755)
        self.ev=self.root/'evidence';self.ev.mkdir();self.calls=self.root/'calls.jsonl'
        self.snap=self.root/'snaps'/SNAPSHOT_ID;(self.snap/'bin').mkdir(parents=True);(self.snap/'node/bin').mkdir(parents=True)
        (self.snap/'snapshot.json').write_text(json.dumps({'snapshot_id':SNAPSHOT_ID,'agents':{a:{
            'version_line':'FAKE-1.0','semver':'1.0','launcher_relpath':f'bin/{a}','implementation_sha256':'i-'+a} for a in ('claude','codex','pi')}}))
        self.verify_calls=self.root/'verify-calls.txt'
    def script(self,name,body,where=None):
        p=(where or self.bin)/name;p.write_text(f'#!/bin/sh\n{body}\n');p.chmod(0o755);return p
    def agent(self,name):return str(self.snap/'bin'/name)
    def run_script(self,agents=('claude','codex','pi'),verdicts=None,root=False,env=None,files=None,snapshot=True,status=None):
        p=subprocess.run([shutil.which('bash'),str(self.root/'scripts/product/adapter-live.sh')],capture_output=True,text=True,
                         env=self.script_env(agents,verdicts,root,env,files,snapshot,status),timeout=60)
        results={}
        for line in (self.ev/'test-results.jsonl').read_text().splitlines():
            row=json.loads(line);results[row['test_id']]=row
        calls=[json.loads(l) for l in self.calls.read_text().splitlines()] if self.calls.exists() else []
        return p,results,[c for c in calls if 'verification_live' in c['argv']]
    def script_env(self,agents=('claude','codex','pi'),verdicts=None,root=False,env=None,files=None,snapshot=True,status=None):
        """The fakes run_script installs and the environment it runs the script under."""
        for name in ['claude','codex','pi']:(self.snap/'bin'/name).unlink(missing_ok=True)
        (self.bin/'id').unlink(missing_ok=True)
        # The snapshot's launchers answer the status commands as a logged-in CLI does.
        answers={'codex':'echo "Logged in using ChatGPT"','claude':'echo \'{"loggedIn": true}\'','pi':'echo \'{"status": "ready"}\''}|(status or {})
        for agent in agents:self.script(agent,answers[agent],self.snap/'bin')
        if root:self.script('id','[ "$1" = -u ] && { echo 0; exit 0; }; exit 1')
        # The other live tests' verdicts are given too, so the path under test is the only one that matters.
        caller_files={k: dict(v) for k, v in (files or {}).items()}
        given={a:{'status':'BLOCKED','detail':'fake','sessions':[]} for a in ('claude','codex','pi','commander','steer','publicstreams')}
        # S2C-R-553: a fieldless publicstreams BLOCKED is (a) unless the detail is one of the driver's three
        # check-level reasons. The stand-in is the snapshot reason, so a test of another row keeps its exit code
        # (doctor below is a recomputing PASS for the same reason, S2C-R-202).
        given['publicstreams'] = {
            'status': 'BLOCKED',
            'detail': "no agent snapshot for this check (PATH does not start with <C'>/bin:<C'>/node/bin)",
            'sessions': [],
        }
        # A caller that does not supply doctor gets observations that recompute to PASS. No observations would be
        # FAIL (S2C-R-202) and would change every other row's exit code.
        if not verdicts or 'doctor' not in verdicts:
            doctor_verdict, doctor_files = self.doctor()
            # Observations recompute to PASS. Drop the stand-in sessions so live-sessions.json
            # stays the caller's (S2C-R-202 must not invent sessions for every other row).
            doctor_verdict = {**doctor_verdict, 'sessions': []}
            given['doctor'] = doctor_verdict
            caller_files.setdefault('doctor', {})
            for rel, text in doctor_files.get('doctor', {}).items():
                caller_files['doctor'].setdefault(rel, text)
        else:
            given['doctor'] = {'status': 'BLOCKED', 'detail': 'fake', 'sessions': []}
        given|=(verdicts or {})
        own_python(self.bin,str(self.tools))
        # Same as cargo: the driver's python has to see every inherited name, not only identifiers (S2D0-R-200).
        py=self.bin/'python3'
        py.write_text(f'#!/bin/bash\nexec {shlex.quote(sys.executable)} "$@"\n')
        py.chmod(0o755)
        base={'PATH':f'{self.bin}:{self.tools}','HOME':str(self.root),'HOH_EVIDENCE_DIR':str(self.ev),
              'CALLS':str(self.calls),'FAKE_VERDICTS':json.dumps(given),'FAKE_FILES':json.dumps(caller_files),
              'VERIFY_CALLS':str(self.verify_calls)}
        if snapshot:base['HOH_AGENT_SNAPSHOT']=str(self.snap)
        return base|(env or {})
    def all_calls(self):return [json.loads(l) for l in self.calls.read_text().splitlines()] if self.calls.exists() else []
    def candidate(self,block=True,**changes):
        """A candidate whose frozen environment carries the snapshot block the stand-in verify agrees with (decision 3),
        `changes` applied to the block."""
        probes={a:{'path':self.agent(a)} for a in ('claude','codex','pi')}
        if block:
            probes['agent_snapshot']={'snapshot_id':SNAPSHOT_ID,'closure_sha256':'c'*64,'path':str(self.snap),
                                      'snapshot_json_sha256':'d'*64,'scope':{'checks':['adapter-live']}}|changes
        environment=self.root/'environment.json';environment.write_text(json.dumps({'probes':probes}))
        candidate=self.root/'candidate.json';candidate.write_text(json.dumps({'environment':{'path':str(environment)}}))
        return candidate
    def doctor(self,changes=None,status='PASS',live_exit=0,logs=None):
        """doctor_live's verdict with the observations it records (the snapshot's three agents, all verified unless
        `changes` says otherwise), and the raw logs it copies into doctor-live/<agent>/ (FAKE_FILES)."""
        names={'claude':'stdout.jsonl','codex':'app-server.stdout.jsonl','pi':'stdout.jsonl'}
        ends={'claude':{'type':'result','subtype':'success','is_error':False},'codex':{'method':'turn/completed','params':{}},
              'pi':{'type':'agent_end','willRetry':False}}
        item=lambda a,check:{'installed':True,'path':self.agent(a),'version':'FAKE-1.0','binary_sha256':'i-'+a,'auth_check':check}
        default={'agents':{a:item(a,'not_verified') for a in ('claude','codex','pi')},
                 'probes':[{'argv':[self.agent(a),'--version']} for a in ('claude','codex','pi')]}
        live={'agents':{a:item(a,'verified')|{'live':{'mode':'live','native_session_id':f'native-doc-{a}','state':'SETTLED',
                                                          'failure_reason':None,'stored':{'state':'SETTLED'}}} for a in ('claude','codex','pi')}}
        files={}
        for a in ('claude','codex','pi'):
            frames=(logs or {}).get(a,[{'session_id':f'native-doc-{a}'},ends[a]])
            files[f'doctor-live/{a}/{names[a]}']=''.join(json.dumps(f)+'\n' for f in frames)
        for (mode,agent),change in (changes or {}).items():
            target=(default if mode=='default' else live)['agents'][agent]
            for k,v in change.items():
                if isinstance(v,dict) and isinstance(target.get(k),dict):target[k]=target[k]|v
                else:target[k]=v
        sessions=[session(a,f'native-doc-{a}') for a in ('claude','codex','pi') if live['agents'][a]['auth_check']=='verified']
        verdict={'status':status,'detail':'fake doctor','sessions':sessions,
                 'observations':{'native_versions':{a:'FAKE-1.0' for a in ('claude','codex','pi')},'default_exit':0,'live_exit':live_exit,
                                 'default':default,'live':live}}
        return verdict,{'doctor':files}
    def fresh(self):
        for f in (self.calls,self.ev/'test-results.jsonl',self.verify_calls):f.unlink(missing_ok=True)

class AdapterLiveQa(Harness):
    def test_check_environment_lists_match_the_bridges_source_of_truth(self):
        # EVL-02: keep the shell/Rust implementations simple, but fail the bundle if either drifts from
        # agent_task.CHECK_VARIABLES. Native turns also remove the scenario-only live profile and output path.
        import re
        from agent_task import CHECK_VARIABLES
        shell=(ROOT/'scripts/product/adapter-live.sh').read_text()
        unset=re.search(r'(?m)^\s+unset HOH_.*(?:\\\n.*)*',shell).group(0)
        rust=(ROOT/'crates/hoh-app/src/gate.rs').read_text().split('fn agent_environment(',1)[1].split('\n}',1)[0]
        self.assertEqual(set(re.findall(r'\bHOH_[A-Z0-9_]+\b',unset)),set(CHECK_VARIABLES))
        self.assertEqual(set(re.findall(r'"(HOH_[A-Z0-9_]+)"',rust)),
                         set(CHECK_VARIABLES)|{'HOH_LIVE_PROFILE','HOH_LIVE_OUT','HOH_AGENT_SNAPSHOT_ROOT','HOH_AGENT_SNAPSHOT'})
        # The snapshot's two names have a statement of their own (S2D-F-101): never on the check variables' line.
        self.assertRegex(shell,r'(?m)^\s+unset HOH_AGENT_SNAPSHOT_ROOT HOH_AGENT_SNAPSHOT$')

    def test_agent_kept_hoh_names_are_exactly_the_attempt_contract(self):
        # S2E-R3-EVL02: the fixed removal list and this exact keep-list have separate drift checks.
        rust=(ROOT/'crates/hoh-app/src/gate.rs').read_text()
        kept=re.search(r'(?m)^const AGENT_KEPT_HOH: \[&str; (\d+)\] = \[([^\]]*)\];',rust)
        self.assertIsNotNone(kept,'missing named agent keep-list outside agent_environment')
        names=re.findall(r'"([^"]+)"',kept.group(2))
        self.assertEqual(sorted(names),sorted([
            'HOH_ATTEMPT_ID','HOH_RUN_CHECK','HOH_ASK','HOH_AGENT_TEST_CONFIG']))
        self.assertEqual(int(kept.group(1)),len(names))
        function=rust.split('fn agent_environment(',1)[1].split('\n}',1)[0]
        self.assertIn('AGENT_KEPT_HOH.contains(&name)',function)

    def test_each_scenario_has_its_own_evidence_directory(self):
        # EVL-01: identical relative artifact names must survive all eight scenarios.
        p,results,_=self.run_script(verdicts={'qa':passed()})
        self.assertEqual(p.returncode,3,p.stderr)
        self.assertEqual(len(results),8)
        calls=[json.loads(line) for line in self.calls.read_text().splitlines()]
        dirs=[Path(call['env']['HOH_LIVE_OUT']) for call in calls]
        self.assertEqual(len(set(dirs)),8,'scenarios share an evidence directory')
        for agent in ('claude','codex','pi','doctor','qa','commander','steer','publicstreams'):
            directory=self.ev/agent
            self.assertIn(directory,dirs)
            self.assertEqual((directory/'shared-name.txt').read_text(),agent)
            self.assertTrue((directory/f'{agent}-live-verdict.json').is_file())
        self.assertFalse((self.ev/'shared-name.txt').exists())

    def test_live_scenarios_cannot_inherit_the_outer_checks_evidence(self):
        # Regression for V01QA-001/-002 (AC-025-04 / AC-053-05). Keep an existing row byte-for-byte: isolation must
        # prevent the write, not discard a foreign FAIL after it has reached the outer evidence file.
        results_file=self.ev/'test-results.jsonl'
        sentinel=json.dumps({'schema_version':'1.0','test_id':'TEST-025-04','name':'outer','status':'PASS'})+'\n'
        results_file.write_text(sentinel)
        seen=self.root/'seen.jsonl'
        parent={'HOH_CHECK_ID':'adapter-live','HOH_CANDIDATE_ID':'CAND-'+'a'*64,'HOH_SPEC_SHA256':'b'*64,
                'HOH_CANDIDATE_FILE':str(self.candidate()),'HOH_CHECK_RECORD_ID':'outer-record',
                'FAKE_TRY_OUTER_EVIDENCE':str(seen)}
        for profile in ('v0.1','v1'):
            with self.subTest(profile=profile):
                results_file.write_text(sentinel);seen.unlink(missing_ok=True);self.calls.unlink(missing_ok=True)
                p,results,calls=self.run_script(verdicts={'qa':passed()},env=parent|{'HOH_LIVE_PROFILE':profile})
                self.assertEqual(p.returncode,3,p.stderr)  # Other mock verdicts remain BLOCKED.
                self.assertTrue(results_file.read_text().startswith(sentinel))
                self.assertNotIn('TEST-090-02',results,'a nested fixture contaminated the outer evidence')
                environments=[json.loads(line) for line in seen.read_text().splitlines()]
                # v0.1 skips commander and publicstreams (TEST-014-05 is v1 only), so two scenarios never start.
                self.assertEqual(len(environments),6 if profile=='v0.1' else 8)
                self.assertTrue(all(e=={} for e in environments),environments)
                self.assertEqual(calls[0]['env']['HOH_LIVE_PROFILE'],profile,'the harness still selects its team')
                live=json.loads((self.ev/'live-sessions.json').read_text())
                self.assertEqual(live['check_id'],'adapter-live')
                self.assertEqual(live['harness_candidate_id'],parent['HOH_CANDIDATE_ID'])

    def assertBlocked(self,results,calls,why):
        row=results['TEST-053-05'];self.assertEqual((row['status'],row['name']),('SKIPPED',QA_TEST),row)
        self.assertTrue(row['detail'].startswith('verdict=BLOCKED: snapshot='+SNAPSHOT_ID+'; '),row);self.assertIn(why,row['detail'])
        self.assertEqual(calls,[],'the live test is never run')
    def test_qa_is_blocked_without_claude(self):
        p,results,calls=self.run_script(agents=('codex','pi'))
        self.assertBlocked(results,calls,'claude is not installed');self.assertEqual(p.returncode,3,p.stderr)
    def test_qa_is_blocked_as_root(self):
        p,results,calls=self.run_script(root=True)
        self.assertBlocked(results,calls,'running as root');self.assertEqual(p.returncode,3,p.stderr)
    def test_the_default_qa_and_reviewer_are_needed_unless_v01_is_asked_for(self):
        # AC-053-05's given: Developer claude, QA pi, Reviewer codex; claude in their place only under HOH_LIVE_PROFILE=v0.1.
        for agents,missing in [(('claude',),'pi codex'),(('claude','codex'),'pi'),(('claude','pi'),'codex')]:
            with self.subTest(agents=agents):
                self.calls.unlink(missing_ok=True)
                _,results,calls=self.run_script(agents=agents);self.assertBlocked(results,calls,missing+' not installed')
                self.assertIn('HOH_LIVE_PROFILE=v0.1',results['TEST-053-05']['detail'])
        self.calls.unlink(missing_ok=True)
        _,results,calls=self.run_script(agents=('claude',),env={'HOH_LIVE_PROFILE':'v0.1'},
                                        verdicts={'qa':{'status':'BLOCKED','detail':'not logged in','sessions':[]}})
        self.assertEqual(len(calls),1,calls);self.assertEqual(calls[0]['env']['HOH_LIVE_CLAUDE'],self.agent('claude'))
        self.assertEqual((calls[0]['env']['HOH_LIVE_PI'],calls[0]['env']['HOH_LIVE_CODEX']),('',''))
        self.assertEqual(results['TEST-053-05']['status'],'SKIPPED')
    def test_the_qa_verdict_is_test_053_05(self):
        for verdict,status in [(passed(),'PASS'),({'status':'FAIL','detail':'AC-B PASS','sessions':[]},'FAIL'),
                               ({'status':'BLOCKED','detail':'BLOCKED_AUTH','sessions':[]},'SKIPPED')]:
            with self.subTest(verdict=verdict['status']):
                self.calls.unlink(missing_ok=True);(self.ev/'test-results.jsonl').unlink(missing_ok=True)
                p,results,calls=self.run_script(verdicts={'qa':verdict},env={'HOH_CANDIDATE_ID':'CAND-'+'a'*64})
                self.assertEqual(len(calls),1,calls);self.assertEqual(calls[0]['argv'],QA_ARGV)
                self.assertEqual(calls[0]['env'],{'HOH_LIVE_OUT':str(self.ev/'qa'),'HOH_LIVE_CLAUDE':self.agent('claude'),
                                                  'HOH_LIVE_PI':self.agent('pi'),'HOH_LIVE_CODEX':self.agent('codex')})
                row=results['TEST-053-05'];self.assertEqual((row['status'],row['name']),(status,QA_TEST),row)
                self.assertTrue(row['detail'].startswith('verdict='+verdict['status']+': snapshot='+SNAPSHOT_ID+'; user_path='),row)
                if status=='PASS':
                    live=json.loads((self.ev/'live-sessions.json').read_text())
                    self.assertEqual([s['session_id'] for s in live['sessions']],['native-developer','native-qa','native-reviewer'])
                    self.assertEqual(p.returncode,3,'the other live tests are BLOCKED')
    def test_a_fake_run_never_passes_test_053_05(self):
        v01=dict(DEFAULT,qa='claude',reviewer='claude')
        no_qa_session=passed();no_qa_session['sessions']=[s for s in no_qa_session['sessions'] if s['agent']!='pi']
        one_session=passed(v01);one_session['sessions']=[session('claude','native-1')]
        cases=[
            # A PASS left from an earlier run (or put there) while the live test writes none.
            ('stale verdict',None,{},'no verdict'),
            # A PASS without the native session of a bound agent, or of the Developer and the QA as one session.
            ('no qa session',no_qa_session,{},'live sessions'),
            ('one session',one_session,{'HOH_LIVE_PROFILE':'v0.1'},'live sessions'),
            # claude in place of the default QA and Reviewer without the explicit v0.1 flag.
            ('fallback without v0.1',passed(v01),{},'live sessions'),
            ('no bindings',{k:v for k,v in passed().items() if k!='agents'},{},'live sessions'),
            ('bindings not an object',passed()|{'agents':['claude','pi','codex']},{},'live sessions')]
        for name,verdict,env,why in cases:
            with self.subTest(name):
                self.calls.unlink(missing_ok=True);(self.ev/'test-results.jsonl').unlink(missing_ok=True)
                (self.ev/'qa').mkdir(exist_ok=True)
                (self.ev/'qa/qa-live-verdict.json').write_text(json.dumps(passed()))
                p,results,calls=self.run_script(verdicts={} if verdict is None else {'qa':verdict},env=env)
                self.assertEqual(len(calls),1,calls)
                row=results['TEST-053-05'];self.assertEqual(row['status'],'FAIL',row);self.assertIn(why,row['detail'])
                self.assertEqual(p.returncode,1,p.stderr)
        # The same bindings under the flag, with two claude sessions, do pass (v0.1 allows them, AC-053-05).
        self.calls.unlink(missing_ok=True);(self.ev/'test-results.jsonl').unlink(missing_ok=True)
        _,results,_=self.run_script(verdicts={'qa':passed(v01)},env={'HOH_LIVE_PROFILE':'v0.1'})
        self.assertEqual(results['TEST-053-05']['status'],'PASS',results['TEST-053-05'])

COMMANDER_TEST='crates/hoh-agents/tests/commander_live.rs::commander_live_read_only_turns'

class AdapterLiveCommander(Harness):
    """TEST-021-07 in the check (CR-024): v1 only."""
    def commander_calls(self):
        return [json.loads(l) for l in self.calls.read_text().splitlines() if 'commander_live' in l] if self.calls.exists() else []
    def everything_else_passes(self,v01):
        bound=dict(DEFAULT,qa='claude',reviewer='claude') if v01 else DEFAULT
        ok={'status':'PASS','detail':'fake','sessions':[session('claude','native-x')]}
        doctor,self.files=self.doctor()
        return {'claude':ok,'codex':ok,'pi':ok,'doctor':doctor,'steer':ok,'qa':passed(bound),'publicstreams':streams()}
    def test_test_021_07_is_not_run_under_v01_and_does_not_count(self):
        # Under v0.1 the commander test is never invoked, TEST-021-07 is SKIPPED with "v1 only", and with every other
        # item PASS the exit code is 0; another item's NOT_RUN still makes it 3.
        env={'HOH_LIVE_PROFILE':'v0.1'}
        p,results,_=self.run_script(verdicts=self.everything_else_passes(True)|{'commander':{'status':'PASS','detail':'never read','sessions':[]}},
                                    env=env,files=self.files)
        self.assertEqual(self.commander_calls(),[],'the commander test is never run under v0.1')
        row=results['TEST-021-07'];self.assertEqual((row['status'],row['name']),('SKIPPED',COMMANDER_TEST),row)
        self.assertTrue(row['detail'].startswith('verdict=NOT_RUN: snapshot=') and row['detail'].endswith('; v1 only'),row)
        self.assertEqual(p.returncode,0,p.stderr+json.dumps(results))
        (self.ev/'test-results.jsonl').unlink();self.calls.unlink(missing_ok=True)
        p,results,_=self.run_script(verdicts=self.everything_else_passes(True)|{'pi':{'status':'NOT_RUN','detail':'pi is not installed','sessions':[]}},
                                    env=env,files=self.files)
        self.assertTrue(results['TEST-021-07']['detail'].endswith('; v1 only'))
        self.assertEqual(p.returncode,3,'another NOT_RUN still counts')
    def test_test_021_07_runs_and_counts_under_v1(self):
        # Under v1 it is run with the three agents' paths; its FAIL makes the exit code 1, its PASS lets it be 0, and a
        # missing agent or root BLOCKS it without a run.
        for verdict,status,code in [({'status':'FAIL','detail':'a round FAILED','sessions':[]},'FAIL',1),
                                    ({'status':'PASS','detail':'fake','sessions':[session('codex','native-c')]},'PASS',0)]:
            with self.subTest(status=status):
                self.calls.unlink(missing_ok=True);(self.ev/'test-results.jsonl').unlink(missing_ok=True)
                p,results,_=self.run_script(verdicts=self.everything_else_passes(False)|{'commander':verdict},files=self.files)
                calls=self.commander_calls();self.assertEqual(len(calls),1,calls)
                self.assertEqual(calls[0]['argv'],['test','-p','hoh-agents','--locked','--test','commander_live','--','--ignored',
                                                   '--exact','commander_live_read_only_turns','--nocapture'])
                self.assertEqual(calls[0]['env'],{'HOH_LIVE_OUT':str(self.ev/'commander'),'HOH_LIVE_CLAUDE':self.agent('claude'),
                                                  'HOH_LIVE_PI':self.agent('pi'),'HOH_LIVE_CODEX':self.agent('codex')})
                row=results['TEST-021-07'];self.assertEqual((row['status'],row['name']),(status,COMMANDER_TEST),row)
                self.assertEqual(p.returncode,code,p.stderr+json.dumps(results))
        for agents,root,why in [(('claude','codex'),False,'pi not installed'),(('claude','pi'),False,'codex not installed'),
                                (('codex','pi'),False,'claude is not installed'),(('claude','codex','pi'),True,'running as root')]:
            with self.subTest(why=why):
                self.calls.unlink(missing_ok=True);(self.ev/'test-results.jsonl').unlink(missing_ok=True)
                p,results,_=self.run_script(agents=agents,root=root,verdicts=self.everything_else_passes(False))
                self.assertEqual(self.commander_calls(),[])
                row=results['TEST-021-07'];self.assertEqual(row['status'],'SKIPPED',row);self.assertIn(why,row['detail'])
                self.assertTrue(row['detail'].startswith('verdict=BLOCKED: '),row)

class AdapterLiveSteer(Harness):
    def steer_calls(self):
        return [json.loads(l) for l in self.calls.read_text().splitlines() if 'steer_live::test_017_02' in l] if self.calls.exists() else []
    def test_017_02_steer_entry_records_its_own_verdict_and_codex_path(self):
        p,results,_=self.run_script(verdicts={'qa':{'status':'BLOCKED','detail':'fake','sessions':[]},'steer':{'status':'PASS','detail':'fake native boundary','sessions':[session('codex','native-steer')]}})
        self.assertEqual(p.returncode,3,'the other mock scenarios are blocked')
        row=results['TEST-017-02']
        self.assertEqual((row['status'],row['name']),('PASS','crates/hoh-app/tests/steer_live/mod.rs::test_017_02_steer_boundaries_live'))
        calls=self.steer_calls();self.assertEqual(len(calls),1)
        self.assertEqual(calls[0]['argv'],['test','-p','hoh-app','--locked','--test','product','--','--ignored','--exact','steer_live::test_017_02_steer_boundaries_live','--nocapture'])
        self.assertEqual(calls[0]['env']['HOH_LIVE_CODEX'],self.agent('codex'))
        self.assertEqual(calls[0]['env']['HOH_LIVE_OUT'],str(self.ev/'steer'))
    def test_017_02_missing_codex_or_root_never_runs_the_steer_entry(self):
        for agents,root,why in [(('claude','pi'),False,'codex is not installed'),(('claude','codex','pi'),True,'running as root')]:
            with self.subTest(why=why):
                self.calls.unlink(missing_ok=True)
                p,results,_=self.run_script(agents=agents,root=root)
                self.assertEqual(p.returncode,3,p.stderr)
                self.assertEqual(self.steer_calls(),[])
                self.assertEqual(results['TEST-017-02']['status'],'SKIPPED')
                self.assertIn(why,results['TEST-017-02']['detail'])
    def test_017_02_missing_or_failed_verdict_cannot_pass(self):
        for verdict in [None,{'status':'FAIL','detail':'boundary wrong','sessions':[]}]:
            with self.subTest(verdict=verdict):
                self.calls.unlink(missing_ok=True)
                (self.ev/'steer/steer-live-verdict.json').unlink(missing_ok=True)
                p,results,_=self.run_script(verdicts={'steer':verdict})
                self.assertEqual(p.returncode,1,p.stderr)
                self.assertEqual(results['TEST-017-02']['status'],'FAIL')

class AdapterLiveSnapshot(Harness):
    """docs/adr/ADR-045.md decision 3's table and the binding, decision 2's E-live and use lock, decision 5's detail."""
    def test_no_snapshot_blocks_every_live_row_and_runs_nothing(self):
        p,results,_=self.run_script(snapshot=False,verdicts={'qa':passed()})
        self.assertEqual(p.returncode,3,p.stderr);self.assertEqual(self.all_calls(),[],'no scenario runs')
        self.assertEqual(len(results),8)
        for row in results.values():
            self.assertEqual(row['status'],'SKIPPED',row)
            self.assertTrue(row['detail'].startswith('verdict=BLOCKED: snapshot=none; user_path='),row)
            self.assertIn('no agent snapshot for this check',row['detail'])
        self.assertFalse(self.verify_calls.exists(),'nothing to verify')
    def test_verify_decides_blocked_or_fail_before_any_scenario(self):
        for result,status,code,why in [('NOT_REGISTERED','SKIPPED',3,'no agent snapshot for this check'),
                                      ('MODIFIED','FAIL',1,'agent_snapshot_modified')]:
            with self.subTest(result=result):
                self.fresh()
                p,results,_=self.run_script(env={'FAKE_VERIFY':json.dumps([result])},verdicts={'qa':passed()})
                self.assertEqual(p.returncode,code,p.stderr);self.assertEqual(self.all_calls(),[])
                self.assertEqual({r['status'] for r in results.values()},{status})
                self.assertTrue(all(why in r['detail'] for r in results.values()),results)
    def test_root_blocks_every_live_row_before_any_scenario(self):
        # A check-level precondition (decision 0 usage note (i)): as root no scenario runs, not even pi's or codex's.
        p,results,_=self.run_script(root=True,verdicts={'qa':passed(),'pi':passed()})
        self.assertEqual(p.returncode,3,p.stderr);self.assertEqual(self.all_calls(),[],'no scenario runs')
        self.assertEqual(len(results),8)
        for row in results.values():
            self.assertEqual(row['status'],'SKIPPED',row)
            self.assertTrue(row['detail'].startswith(f'verdict=BLOCKED: snapshot={SNAPSHOT_ID}; user_path='),row)
            self.assertIn('running as root',row['detail'])
        self.assertEqual(json.loads((self.ev/'agent-snapshot.json').read_text())['result']['status'],'BLOCKED')
        self.fresh()
        p,results,_=self.run_script(root=True,env={'FAKE_VERIFY':json.dumps(['MODIFIED'])})
        self.assertEqual(p.returncode,1,'a modified snapshot fails before root is looked at');self.assertEqual(self.all_calls(),[])
        self.assertEqual({r['status'] for r in results.values()},{'FAIL'})
    def test_a_snapshot_changed_during_the_check_fails_every_row(self):
        p,results,_=self.run_script(env={'FAKE_VERIFY':json.dumps(['OK','MODIFIED'])},verdicts={'qa':passed()})
        self.assertEqual(p.returncode,1,p.stderr);self.assertEqual(len(self.all_calls()),8,'the scenarios ran')
        self.assertEqual(self.verify_calls.read_text().splitlines(),[str(self.snap)]*2,'verify before and after')
        self.assertEqual({r['status'] for r in results.values()},{'FAIL'})
        self.assertTrue(all('agent_snapshot_changed' in r['detail'] for r in results.values()),results)
    def test_the_candidate_names_the_snapshot_and_must_match_it(self):
        elsewhere=str(self.root/'snaps/snap-20261206-ffffffffffff')
        p,results,_=self.run_script(env={'HOH_CANDIDATE_FILE':str(self.candidate()),'HOH_AGENT_SNAPSHOT':elsewhere})
        self.assertEqual(self.verify_calls.read_text().splitlines()[0],str(self.snap),'a formal run ignores HOH_AGENT_SNAPSHOT')
        self.assertEqual(json.loads((self.ev/'agent-snapshot.json').read_text())['binding'],'candidate')
        self.assertEqual(len(self.all_calls()),8)
        for changes,status,code,why in [({'snapshot_id':'snap-20261206-ffffffffffff'},'FAIL',1,'agent_snapshot_candidate_mismatch'),
                                        ({'closure_sha256':'0'*64},'FAIL',1,'agent_snapshot_candidate_mismatch'),
                                        (None,'SKIPPED',3,'no agent_snapshot block')]:
            with self.subTest(changes=changes):
                self.fresh()
                candidate=self.candidate(block=False) if changes is None else self.candidate(**changes)
                p,results,_=self.run_script(env={'HOH_CANDIDATE_FILE':str(candidate)})
                self.assertEqual(p.returncode,code,p.stderr);self.assertEqual(self.all_calls(),[])
                self.assertEqual({r['status'] for r in results.values()},{status})
                self.assertTrue(all(why in r['detail'] for r in results.values()),results)
        # A probe path outside the snapshot is a mismatch too.
        self.fresh();environment_probe=self.candidate()
        data=json.loads((self.root/'environment.json').read_text());data['probes']['pi']['path']=str(self.bin/'pi')
        (self.root/'environment.json').write_text(json.dumps(data))
        p,results,_=self.run_script(env={'HOH_CANDIDATE_FILE':str(environment_probe)})
        self.assertEqual(p.returncode,1,p.stderr);self.assertIn('probes.pi.path',results['TEST-014-05']['detail'])
    def test_scenarios_run_in_e_live_without_the_lock_fd_or_the_snapshot_names(self):
        lock=self.root/'snaps/.locks'/f'{SNAPSHOT_ID}.lock'
        user=self.root/'home/.local/share/claude/versions/2.1.300';user.parent.mkdir(parents=True);user.write_text('#!/bin/sh\n');user.chmod(0o755)
        os.symlink(user,self.bin/'claude')
        env={'HOH_AGENT_SNAPSHOT_ROOT':str(self.root/'snaps'),'NODE_OPTIONS':'--x','PI_MANAGED_INSTALL_ROOT':'/elsewhere',
             'PI_CODING_AGENT_DIR':str(self.root/'pi-agent'),'CODEX_MANAGED_BY':'x','LD_PRELOAD':'/x.so'}
        p,results,_=self.run_script(env=env,verdicts=QA_BLOCKED)
        self.assertEqual(p.returncode,3,p.stderr)
        calls=self.all_calls();self.assertEqual(len(calls),8)
        for call in calls:
            facts=call['facts']
            self.assertEqual(facts['path_head'],[str(self.snap/'bin'),str(self.snap/'node/bin')])
            self.assertFalse(facts['fd9_open'],'the use lock fd reached a scenario')
            self.assertEqual(set(facts['names'])&{'HOH_AGENT_SNAPSHOT','HOH_AGENT_SNAPSHOT_ROOT','NODE_OPTIONS','PI_MANAGED_INSTALL_ROOT',
                                                  'CODEX_MANAGED_BY','LD_PRELOAD'},set(),facts['names'])
            self.assertTrue({'DISABLE_AUTOUPDATER','DISABLE_UPDATES','PI_CODING_AGENT_DIR','PI_OFFLINE','PI_SKIP_VERSION_CHECK',
                             'PI_TELEMETRY'}<=set(facts['names']),facts['names'])
            # A short directory of the check's own under the live base, not the evidence directory (S2D-RCA-009).
            self.assertEqual(Path(facts['tmpdir']).parent,self.root/'.cache/hoh-live',facts['tmpdir'])
        self.assertFalse(Path(calls[0]['facts']['tmpdir']).exists(),'the check-owned TMPDIR is removed by its exact path')
        self.assertTrue(lock.is_file(),'the use lock lives beside the snapshot root')
        record=json.loads((self.ev/'agent-snapshot.json').read_text())
        self.assertEqual(record['binding'],'dev')
        self.assertEqual(record['env_removed'],['CODEX_MANAGED_BY','LD_PRELOAD','NODE_OPTIONS','PI_MANAGED_INSTALL_ROOT'])
        self.assertNotIn('/elsewhere',json.dumps(record),'names only, never values')
        self.assertEqual(record['user_path']['claude']['version'],'2.1.300')
        self.assertEqual(record['snapshot']['agents']['pi']['launcher'],self.agent('pi'))
        self.assertEqual(record['verify']['after']['result'],'OK')
        for row in results.values():
            self.assertIn(f'snapshot={SNAPSHOT_ID}; user_path=claude=2.1.300,codex=unknown,pi=unknown; ',row['detail'])
    def test_the_lock_is_held_shared_while_the_scenarios_run(self):
        lock=self.root/'snaps/.locks'/f'{SNAPSHOT_ID}.lock'
        probe=self.root/'probe.py';probe.write_text('import fcntl,os,sys\nf=open(sys.argv[1])\ntry:fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)\n'
                                                    'except BlockingIOError:print("busy")\nelse:print("free")\n')
        cargo=(self.root/'cargo.py').read_text()
        (self.root/'cargo.py').write_text(cargo+f'open({str(self.root/"lock-seen.txt")!r},"a").write(__import__("subprocess").run([sys.executable,{str(probe)!r},{str(lock)!r}],capture_output=True,text=True).stdout)\n')
        self.run_script()
        self.assertEqual(set((self.root/'lock-seen.txt').read_text().split()),{'busy'},'delete could take the lock during a scenario')
        self.assertEqual(subprocess.run([sys.executable,str(probe),str(lock)],capture_output=True,text=True).stdout.strip(),'free')

    def test_the_use_lock_is_held_before_the_first_verify_r105(self):
        # S2C-R-105: LOCK_SH is taken before bind's verify, so the first verify already sees the lock busy.
        self.fresh()
        self.run_script(env={'VERIFY_LOCK':'1'})
        seen=(self.verify_calls.parent/(self.verify_calls.name+'.lock')).read_text().splitlines()
        self.assertGreaterEqual(len(seen),1,seen)
        self.assertEqual(seen[0],'busy',seen)
    def test_a_session_whose_cli_version_is_not_the_snapshots_fails_its_row(self):
        for version,status in [('FAKE-1.0','PASS'),('1.0','PASS'),('2.1.300','FAIL')]:
            with self.subTest(version=version):
                self.fresh()
                ok={'status':'PASS','detail':'fake','sessions':[session('claude','native-c')|{'cli_version':version}]}
                _,results,_=self.run_script(verdicts={'claude':ok})
                self.assertEqual(results['TEST-025-04']['status'],status,results['TEST-025-04'])
                if status=='FAIL':self.assertIn('cli_version_mismatch',results['TEST-025-04']['detail'])
    def test_live_sessions_keep_only_the_schemas_keys(self):
        ok={'status':'PASS','detail':'fake','sessions':[session('claude','native-c')|{'launcher':'/x','extra':1}]}
        self.run_script(verdicts={'claude':ok},env={'HOH_CANDIDATE_ID':'CAND-'+'a'*64})
        live=json.loads((self.ev/'live-sessions.json').read_text())
        self.assertEqual([set(s) for s in live['sessions']],[{'agent','cli_version','session_id','resolved_model'}])

# The steer companion's longest host socket under the scenarios' TMPDIR (control.rs host_base_in: m3t09-host-XXXXXX/p,
# the host's .hoh/host.sock) and the limit the host checks (S2D-RCA-009).
COMPANION_SOCKET='/m3t09-host-XXXXXX/p/.hoh/host.sock'
SOCKET_PATH_MAX=107
# Inherited HOH_* names of a development session that no scenario reads (S2D-RCA-007), each with a value that must
# never be recorded.
DEV_NAMES={'HOH_PROJECT_ROOT':'/dev/repo/VALUE-PR','HOH_M4_OUT':'/dev/m4/VALUE-M4','HOH_ENOSPC_MOUNT':'/dev/enospc/VALUE-EN',
           'HOH_REJUDGE':'/dev/rejudge/VALUE-RJ','HOH_DEBUG_WRITER_WAIT':'VALUE-DW'}

class AdapterLiveS2d0(Harness):
    """S2-d0: the scenarios' TMPDIR is a short directory of the check's own under the live base, whatever the evidence
    directory, with a preflight on the steer companion's host socket (S2D-RCA-009); the scenarios get no inherited HOH_*
    name but the HOH_LIVE_* ones they read, and the removed names (never values) are recorded (S2D-RCA-007)."""
    def long_evidence(self):
        # Under the old line (TMPDIR = HOH_EVIDENCE_DIR/.live-tmp.XXXXXX) the companion's socket is HOH_EVIDENCE_DIR plus
        # 52 bytes: an evidence directory over 55 bytes (run_check's --out/artifacts: a --out over 45) did not fit. This
        # one is far past that.
        self.ev=self.root/('o'*90)/'artifacts';self.ev.mkdir(parents=True)
    def companion_socket(self,cache:Path)->str:
        """The path preflight measures: <cache>/hoh-live/adapter-live.XXXXXX + the companion suffix. The six X's stand
        in for mktemp's suffix, so the byte length is the length the script will see."""
        return str(cache/'hoh-live'/'adapter-live.XXXXXX')+COMPANION_SOCKET
    def cache_of_byte_length(self,n:int)->Path:
        """A directory of exactly `n` bytes under /tmp, removed by this exact path. The socket boundary cannot sit
        under the fixture root: that root grows with TMPDIR (S2D0-R-202)."""
        parent=Path('/tmp')
        stem='s2d0f'+os.urandom(4).hex()
        name_len=n-len(os.fsencode(str(parent)))-1
        self.assertGreaterEqual(name_len,len(stem))
        path=parent/(stem+'x'*(name_len-len(stem)))
        self.assertEqual(len(os.fsencode(str(path))),n)
        path.mkdir()
        self.addCleanup(shutil.rmtree,path)
        return path
    def cache_root_that_fits(self,candidate:Path,suffix:str='')->Path:
        """Fall back to a short unique XDG_CACHE_HOME or HOME. Count the default .cache suffix
        against the same 107-byte socket limit (S2D0-R-203, S2D0F-L1)."""
        if len(os.fsencode(self.companion_socket(candidate/suffix)))<=SOCKET_PATH_MAX:
            return candidate
        path=Path('/tmp')/('s2d0f-'+os.urandom(4).hex())
        path.mkdir()
        self.addCleanup(shutil.rmtree,path)
        self.assertLessEqual(len(os.fsencode(self.companion_socket(path/suffix))),SOCKET_PATH_MAX,path)
        return path
    def test_017_02_s2d0_the_scenarios_tmpdir_is_short_and_check_owned_whatever_the_evidence_directory(self):
        self.long_evidence()
        # S2D0F-L1: exercise a long fixture root even on a machine with a short temporary directory.
        xdg=self.cache_root_that_fits(self.root/'xdg-cache')
        # PK4D-R-101: a 37-byte HOME fits only without '.cache' (101 vs 108 bytes), so the suffix must be counted.
        for home,cache in ((self.root,None),(self.root,xdg),(self.root/('h'*48),None),(self.cache_of_byte_length(37),None)):
            with self.subTest(xdg=cache is not None,long_home=home!=self.root):
                self.fresh()
                if cache is None:home=self.cache_root_that_fits(home,'.cache')
                env={'XDG_CACHE_HOME':str(cache)} if cache else {'HOME':str(home)}
                base=cache or home/'.cache'
                self.assertLessEqual(len(os.fsencode(self.companion_socket(base))),SOCKET_PATH_MAX,
                                     'the fixture must reach the scenario before checking its TMPDIR')
                p,_,_=self.run_script(env=env,verdicts=QA_BLOCKED)
                self.assertEqual(p.returncode,3,p.stderr)
                base=base/'hoh-live'
                calls=self.all_calls();self.assertEqual(len(calls),8)
                tmpdirs={c['facts']['tmpdir'] for c in calls};self.assertEqual(len(tmpdirs),1,tmpdirs)
                tmpdir=Path(tmpdirs.pop())
                self.assertEqual(tmpdir.parent,base,'the TMPDIR is a directory of its own under the live base')
                self.assertFalse(tmpdir.is_relative_to(self.ev),'never under the evidence directory')
                self.assertLessEqual(len(os.fsencode(str(tmpdir)+COMPANION_SOCKET)),SOCKET_PATH_MAX,tmpdir)
                self.assertFalse(tmpdir.exists(),'removed by its exact path')
                self.assertTrue(base.is_dir(),'the shared live base is kept')
    def test_017_02_s2d0_r202_a_socket_of_107_bytes_runs_and_108_is_refused_before_any_scenario(self):
        # S2D0-R-202: `size <= 107` is the host's boundary. 107 runs the scenario; 108 is FAIL before any scenario.
        # An off-by-one `< 107` refuses the 107-byte socket and fails this test.
        tail=len('/hoh-live/adapter-live.XXXXXX')+len(COMPANION_SOCKET)
        self.assertEqual(tail,64)
        for size,runs in ((107,True),(108,False)):
            with self.subTest(socket_bytes=size):
                self.fresh()
                cache=self.cache_of_byte_length(size-tail)
                self.assertEqual(len(os.fsencode(self.companion_socket(cache))),size)
                p,results,_=self.run_script(env={'XDG_CACHE_HOME':str(cache)},verdicts=QA_BLOCKED)
                if runs:
                    self.assertEqual(p.returncode,3,p.stderr)
                    calls=self.all_calls();self.assertEqual(len(calls),8,calls)
                    tmpdirs={c['facts']['tmpdir'] for c in calls};self.assertEqual(len(tmpdirs),1,tmpdirs)
                    tmpdir=tmpdirs.pop()
                    self.assertEqual(len(os.fsencode(tmpdir+COMPANION_SOCKET)),107,tmpdir)
                    self.assertFalse(Path(tmpdir).exists(),'removed by its exact path')
                    self.assertTrue(all('companion_socket_path_too_long' not in r['detail'] for r in results.values()),results)
                else:
                    self.assertEqual(self.all_calls(),[],'no scenario runs')
                    self.assertEqual(p.returncode,1,p.stderr)
                    self.assertEqual(len(results),8)
                    for row in results.values():
                        self.assertEqual(row['status'],'FAIL',row)
                        self.assertIn('preflight: companion_socket_path_too_long',row['detail'])
                        self.assertIn('would have 108 bytes',row['detail'])
                    self.assertEqual([c.name for c in (cache/'hoh-live').iterdir()],[],'the TMPDIR is removed by its exact path')
    def test_017_02_s2d0_a_live_base_too_long_for_the_companions_socket_fails_before_any_scenario(self):
        cache=self.root/('c'*90)
        p,results,_=self.run_script(env={'XDG_CACHE_HOME':str(cache)},verdicts=QA_BLOCKED)
        self.assertEqual(self.all_calls(),[],'no scenario runs')
        self.assertEqual(p.returncode,1,p.stderr)
        self.assertEqual(len(results),8)
        for row in results.values():
            self.assertEqual(row['status'],'FAIL',row)
            self.assertIn('preflight: companion_socket_path_too_long',row['detail'])
        self.assertEqual([c.name for c in (cache/'hoh-live').iterdir()],[],'the TMPDIR is removed by its exact path')
    def test_053_05_s2d0_scenarios_get_only_their_hoh_live_names_and_the_removed_names_are_recorded(self):
        env=DEV_NAMES|{'HOH_LIVE_PROFILE':'v1'}
        p,_,_=self.run_script(env=env,verdicts=QA_BLOCKED)
        self.assertEqual(p.returncode,3,p.stderr)
        calls=self.all_calls();self.assertEqual(len(calls),8)
        for call in calls:
            names=set(call['facts']['hoh'])
            self.assertTrue(all(n.startswith('HOH_LIVE_') for n in names),sorted(names))
            self.assertIn('HOH_LIVE_OUT',names)
        qa=[c for c in calls if 'verification_live' in c['argv']][0]
        self.assertEqual(qa['env']['HOH_LIVE_PROFILE'],'v1','the qa scenario still reads its live profile')
        record=json.loads((self.ev/'agent-snapshot.json').read_text())
        self.assertEqual(record['env_removed_hoh'],sorted(set(DEV_NAMES)|{'HOH_AGENT_SNAPSHOT','HOH_EVIDENCE_DIR'}))
        self.assertEqual(record['env_removed'],[],'E-live\'s own names stay as they are')
        written=(self.ev/'agent-snapshot.json').read_text()+(self.ev/'test-results.jsonl').read_text()
        for value in DEV_NAMES.values():
            self.assertNotIn(value,written,'names only, never values')
    def test_053_05_s2d0_r200_a_space_or_glob_in_an_inherited_hoh_name_is_removed(self):
        # S2D0-R-200: the file is what an unquoted HOH_* expands to in the script's cwd (the fixture root, after its
        # cd). A space in the joined list is a second word. Neither name may remain in the scenario, and no value is
        # recorded. HOH_LIVE_* is kept.
        (self.root/'HOH_STARFILE').write_text('x')
        odd={'HOH_A B':'VALUE-SPACE','HOH_*':'VALUE-GLOB'}
        env=odd|{'HOH_PROJECT_ROOT':'VALUE-PR','HOH_LIVE_PROFILE':'v1'}
        p,_,_=self.run_script(env=env,verdicts=QA_BLOCKED)
        self.assertEqual(p.returncode,3,p.stderr)
        calls=self.all_calls();self.assertEqual(len(calls),8,calls)
        for call in calls:
            names=set(call['facts']['hoh'])
            self.assertNotIn('HOH_A B',names,sorted(names))
            self.assertNotIn('HOH_*',names,sorted(names))
            self.assertNotIn('HOH_PROJECT_ROOT',names,sorted(names))
            self.assertTrue(all(n.startswith('HOH_LIVE_') for n in names),sorted(names))
            self.assertIn('HOH_LIVE_OUT',names)
        qa=[c for c in calls if 'verification_live' in c['argv']][0]
        self.assertEqual(qa['env']['HOH_LIVE_PROFILE'],'v1','the qa scenario still reads its live profile')
        record=json.loads((self.ev/'agent-snapshot.json').read_text())
        self.assertEqual(record['env_removed_hoh'],sorted(set(odd)|{'HOH_PROJECT_ROOT','HOH_AGENT_SNAPSHOT','HOH_EVIDENCE_DIR'}))
        blob=(self.ev/'agent-snapshot.json').read_text()+(self.ev/'test-results.jsonl').read_text()+p.stdout+p.stderr
        for path in self.ev.glob('*-live.log'):
            blob+=path.read_text()
        for value in ('VALUE-SPACE','VALUE-GLOB','VALUE-PR'):
            self.assertNotIn(value,blob,'names only, never values')
    def test_053_05_s2d0_r200_a_newline_in_an_inherited_hoh_name_is_refused_before_any_scenario(self):
        # A newline cannot be one `IFS= read -r` record. Refusing is the result; leaving the name set is not.
        env={'HOH_A\nB':'VALUE-NL'}
        p,results,_=self.run_script(env=env,verdicts=QA_BLOCKED)
        self.assertEqual(self.all_calls(),[],'no scenario runs')
        self.assertEqual(p.returncode,1,p.stderr)
        self.assertEqual(len(results),8)
        for row in results.values():
            self.assertEqual(row['status'],'FAIL',row)
            self.assertIn('preflight: hoh_name_unrepresentable',row['detail'])
        record=json.loads((self.ev/'agent-snapshot.json').read_text())
        self.assertIn('HOH_A\nB',record['env_removed_hoh'])
        blob=(self.ev/'agent-snapshot.json').read_text()+(self.ev/'test-results.jsonl').read_text()+p.stdout+p.stderr
        self.assertNotIn('VALUE-NL',blob,'names only, never values')

class AdapterLiveS2d1(Harness):
    """S2-d1 (S2D2-RCA-002, docs/adr/ADR-045.md decision 2 as CR-061 amends it): E-live's PATH is the snapshot's two
    directories, then the inherited PATH without the repository's own development tool directories
    (.hoh-dev/{venv,runtime/node,tooling}/bin under the repository the script runs from, which the development shell's
    env.sh puts first): their entries are removed, every other entry stays in its order, and the removed entries are
    recorded in agent-snapshot.json."""
    def test_014_05_s2d1_002_e_live_path_drops_the_repositorys_own_dev_entries_and_records_them(self):
        dev=[self.root/'.hoh-dev'/d for d in ('venv/bin','runtime/node/bin','tooling/bin')]
        # Near misses stay: the venv itself, a sibling, another repository's venv, a relative spelling.
        near=[self.root/'.hoh-dev/venv',self.root/'.hoh-dev/venv/bin2',self.root/'other/.hoh-dev/venv/bin']
        for d in dev+near:d.mkdir(parents=True,exist_ok=True)  # near[0] is dev[0]'s parent
        inherited=[str(dev[0]),str(self.bin),str(near[0]),str(dev[1])+'/',str(self.tools),str(near[1]),
                   '.hoh-dev/tooling/bin',str(dev[2]),str(near[2]),'',str(dev[0])]
        removed=[str(dev[0]),str(dev[1])+'/',str(dev[2]),str(dev[0])]
        kept=[e for e in inherited if e not in removed]
        p,_,_=self.run_script(env={'PATH':':'.join(inherited)},verdicts=QA_BLOCKED)
        self.assertEqual(p.returncode,3,p.stderr)
        calls=self.all_calls();self.assertEqual(len(calls),8)
        for call in calls:
            self.assertEqual(call['facts']['path'],[str(self.snap/'bin'),str(self.snap/'node/bin')]+kept)
        record=json.loads((self.ev/'agent-snapshot.json').read_text())
        self.assertEqual(record['path_removed'],removed)
    def test_014_05_s2d1_fix1_201_in_a_linked_worktree_e_live_path_drops_the_main_checkouts_dev_entries_too(self):
        """S2D1-R-201: the script runs from a linked worktree whose shell sourced the main checkout's env.sh; the main
        checkout (the parent of `git rev-parse --git-common-dir`) has the same three exact directories removed, by
        realpath, besides the worktree's own; near misses of either stay."""
        git=shutil.which('git',path='/usr/bin:/bin');self.assertIsNotNone(git)
        genv=dict(os.environ)|{'GIT_CONFIG_GLOBAL':'/dev/null','GIT_CONFIG_NOSYSTEM':'1'}
        t=tempfile.TemporaryDirectory(prefix='hoh-adapter-live-main-');self.addCleanup(t.cleanup)
        main=Path(t.name)/'main';staged=Path(t.name)/'staged'
        def run(*args):subprocess.run([git,*args],env=genv,check=True,capture_output=True,timeout=60)
        run('init','-q',str(main))
        run('-C',str(main),'-c','user.name=t','-c','user.email=t@example.invalid','commit','-q','--allow-empty','--no-verify','-m','base')
        run('-C',str(main),'worktree','add','-q','--detach',str(staged))
        # The script's directory becomes that linked worktree, as hoh-wt/<name> is of the main checkout.
        shutil.copy(staged/'.git',self.root/'.git');run('-C',str(self.root),'worktree','repair')
        os.symlink(git,self.tools/'git')
        dev=[main/'.hoh-dev'/d for d in ('venv/bin','runtime/node/bin','tooling/bin')]
        own=[self.root/'.hoh-dev'/d for d in ('venv/bin','runtime/node/bin','tooling/bin')]
        near=[main/'.hoh-dev/venv',main/'.hoh-dev/venv/bin2',main/'other/.hoh-dev/venv/bin',Path(t.name)/'.hoh-dev/venv/bin']
        for d in dev+own+near:d.mkdir(parents=True,exist_ok=True)
        inherited=[str(dev[0]),str(self.bin),str(own[0]),str(near[0]),str(dev[1])+'/',str(self.tools),str(near[1]),
                   str(dev[2]),str(near[2]),str(own[2]),str(near[3]),'.hoh-dev/venv/bin','']
        removed=[str(dev[0]),str(own[0]),str(dev[1])+'/',str(dev[2]),str(own[2])]
        kept=[e for e in inherited if e not in removed]
        p,_,_=self.run_script(env={'PATH':':'.join(inherited)},verdicts=QA_BLOCKED)
        self.assertEqual(p.returncode,3,p.stderr)
        calls=self.all_calls();self.assertEqual(len(calls),8)
        for call in calls:
            self.assertEqual(call['facts']['path'],[str(self.snap/'bin'),str(self.snap/'node/bin')]+kept)
        record=json.loads((self.ev/'agent-snapshot.json').read_text())
        self.assertEqual(record['path_removed'],removed)
    def test_014_05_s2d1_fix1_204_e_live_path_ends_with_the_snapshot_when_nothing_else_is_inherited(self):
        """S2D1-R-204: when every inherited entry is one E-live removes, the scenarios' PATH is the snapshot's two
        directories alone: no empty last entry (POSIX reads it as the current directory)."""
        venv=self.root/'.hoh-dev/venv';venv.mkdir(parents=True);os.symlink(self.bin,venv/'bin')
        tooling=self.root/'.hoh-dev/tooling';tooling.mkdir(parents=True);os.symlink(self.tools,tooling/'bin')
        # The scenarios find what they run in the snapshot's node/bin (here links to the stand-ins).
        for name in ('cargo','python3'):os.symlink(self.bin/name,self.snap/'node/bin'/name)
        for tool in self.tools.iterdir():
            if tool.name!='agent_snapshot.py':os.symlink(tool,self.snap/'node/bin'/tool.name)
        inherited=[str(venv/'bin'),str(tooling/'bin')]
        p,_,_=self.run_script(env={'PATH':':'.join(inherited)},verdicts=QA_BLOCKED)
        self.assertEqual(p.returncode,3,p.stderr)
        calls=self.all_calls();self.assertEqual(len(calls),8)
        for call in calls:
            self.assertEqual(call['facts']['path'],[str(self.snap/'bin'),str(self.snap/'node/bin')])
        record=json.loads((self.ev/'agent-snapshot.json').read_text())
        self.assertEqual(record['path_removed'],inherited)

# Appended to the stand-in cargo: the scenario FAKE_HOLD names (its directory is FAKE_HOLD_DIR) reports that it runs,
# with its TMPDIR, its ignored INT/QUIT and its stdin. On release or cooperative TERM it writes into its TMPDIR
# and reports whether it could; the TERM-ignoring variant holds until released or killed. No real agent runs.
HOLD_CARGO=r"""
if os.environ.get('FAKE_HOLD')==agent:
    import signal,time
    hold=os.environ['FAKE_HOLD_DIR']
    terminated=False
    def term(sig,frame):
        global terminated
        open(os.path.join(hold,'term'),'w').close()
        if os.environ.get('FAKE_IGNORE_TERM')!='1':terminated=True
    signal.signal(signal.SIGTERM,term)
    ignored=int(next(l for l in open('/proc/self/status') if l.startswith('SigIgn:')).split()[1],16)
    open(os.path.join(hold,'facts.json'),'w').write(json.dumps({'tmpdir':os.environ['TMPDIR'],'stdin':os.readlink('/proc/self/fd/0'),
        'int_ignored':bool(ignored&1<<1),'quit_ignored':bool(ignored&1<<2),
        'pid':os.getpid(),'pgid':os.getpgrp(),'ppid':os.getppid(),'fd9_open':os.path.exists('/proc/self/fd/9')}))
    open(os.path.join(hold,'ready'),'w').close()
    deadline=time.monotonic()+30
    while not terminated and not os.path.exists(os.path.join(hold,'release')) and time.monotonic()<deadline:time.sleep(0.05)
    try:
        open(os.path.join(os.environ['TMPDIR'],'late-write'),'w').write('written after the signal')
        wrote='wrote'
    except OSError as e:
        wrote=type(e).__name__
    with open(os.path.join(hold,'done.part'),'w') as f:f.write(wrote)
    os.rename(os.path.join(hold,'done.part'),os.path.join(hold,'done'))
"""


# A scenario with one TERM-ignoring member. The private subreaper below owns that member once the scenario exits;
# withholding its waitpid makes the post-KILL zombie deterministic, without changing the unittest runner's reaping.
ORPHAN_CARGO=r"""
if agent=='claude':
    import signal,time
    hold=os.environ['FAKE_ORPHAN_DIR']
    child=os.fork()
    if child==0:
        signal.signal(signal.SIGTERM,signal.SIG_IGN)
        fields=open('/proc/self/stat').read().rsplit(')',1)[1].split()
        open(os.path.join(hold,'member.json'),'w').write(json.dumps({'pid':os.getpid(),'start':fields[19],
            'pgid':os.getpgrp(),'tmpdir':os.environ['TMPDIR']}))
        open(os.path.join(hold,'ready'),'w').close()
        while True:time.sleep(.05)
    while not os.path.exists(os.path.join(hold,'ready')):time.sleep(.005)
    if os.environ['FAKE_ORPHAN_MODE'] not in ('normal','between','normal-deadline'):
        while True:time.sleep(.05)
"""

SUBREAPER_RUN=r"""import ctypes,fcntl,json,os,signal,subprocess,sys,time
from pathlib import Path
script,hold,lock,mode=sys.argv[1:];hold=Path(hold)
assert ctypes.CDLL(None,use_errno=True).prctl(36,1,0,0,0)==0,'PR_SET_CHILD_SUBREAPER failed'
def stat(pid):
    try:
        f=Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')',1)[1].decode('ascii').split()
        return {'pid':pid,'state':f[0],'start':f[19],'pgid':int(f[2])}
    except (FileNotFoundError,ProcessLookupError):return None
def same(r):
    now=stat(r['pid']);return now is not None and now['start']==r['start']
def send(r,sig):
    if same(r):
        try:os.kill(r['pid'],sig)
        except ProcessLookupError:pass
def group_exists(pgid):
    try:os.killpg(pgid,0);return True
    except ProcessLookupError:return False
for sig in (signal.SIGHUP,signal.SIGINT,signal.SIGQUIT,signal.SIGTERM,signal.SIGUSR1,signal.SIGUSR2,
            signal.SIGALRM,signal.SIGVTALRM,signal.SIGXCPU,signal.SIGXFSZ):signal.signal(sig,signal.SIG_DFL)
member=None;watcher=None;owned=[];p=None;reaped=False
try:
    with (hold/'stderr').open('w') as err:
        p=subprocess.Popen(['/bin/bash',script],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=err,
                           start_new_session=True)
    owner=stat(p.pid);owned.append(owner)
    until=time.monotonic()+10
    while not (hold/'ready').exists():
        assert time.monotonic()<until,'fake member never became ready'
        time.sleep(.005)
    member=json.loads((hold/'member.json').read_text());owned.append(member)
    # Record every descendant before any signal; cleanup never targets an unrecorded or reused pid.
    for path in Path('/proc').iterdir():
        if path.name.isdigit():
            r=stat(int(path.name))
            if r and r['pgid'] in (owner['pgid'],member['pgid']) and r not in owned:owned.append(r)
    watcher=os.fork()
    if watcher==0:
        with open(lock,'a') as stream:
            fcntl.flock(stream,fcntl.LOCK_EX)
            # Whole when it appears: the helper below reads the file as soon as it exists (FLAKE-86).
            (hold/'lock.part').write_text(json.dumps({'group_exists':group_exists(member['pgid'])}))
            (hold/'lock.part').rename(hold/'lock.json')
        os._exit(0)
    owned.append(stat(watcher))
    # I2: even a full drain budget spent before TERM must not shorten the handler's own 1.4 s.
    if mode=='late':time.sleep(1.6)
    began=time.monotonic()
    if mode not in ('normal','between','normal-deadline'):send(owner,signal.SIGTERM)
    died=None;watchdog=False
    while p.poll() is None:
        now=time.monotonic();state=stat(member['pid'])
        if mode=='between' and (hold/'between').exists() and not (hold/'sent').exists():
            send(owner,signal.SIGTERM)
            (hold/'sent').touch()
        # Only the nominated member has a delayed reap. Reap other adopted children normally, or a TERM-killed
        # stand-in cargo would create a second, unintended held zombie in the same group.
        for r in owned:
            if r and r['pid'] not in (p.pid,member['pid'],watcher):
                child=stat(r['pid'])
                if child and child['start']==r['start'] and child['state']=='Z':
                    try:os.waitpid(r['pid'],os.WNOHANG)
                    except ChildProcessError:pass
        if state and state['state']=='Z':
            if died is None:died=now
            if mode not in ('deadline','normal-deadline') and now-died>=.15 and not reaped:
                os.waitpid(member['pid'],0);reaped=True
        if now-began>5:
            watchdog=True;send(owner,signal.SIGKILL);p.wait(timeout=2);break
        time.sleep(.005)
    elapsed=time.monotonic()-began
    # Observe before cleanup and before releasing a deliberately withheld zombie.
    until=time.monotonic()+2
    while not (hold/'lock.json').exists():
        assert time.monotonic()<until,'lock watcher did not finish'
        time.sleep(.005)
    result={'rc':p.returncode,'elapsed':elapsed,'died':died and died-began,'watchdog':watchdog,'member':member,
            'remaining':group_exists(member['pgid']),'lock':json.loads((hold/'lock.json').read_text()),
            'stderr':(hold/'stderr').read_text(),'tmpdir_kept':Path(member['tmpdir']).is_dir(),
            'zombie_observed':died is not None,'reaped_before_exit':reaped}
    print(json.dumps(result),flush=True)
finally:
    for r in reversed(owned):
        if r:send(r,signal.SIGKILL)
    if p:p.wait(timeout=2)
    # All remaining children belong to this private helper, including adopted grandchildren.
    while True:
        try:os.waitpid(-1,0)
        except ChildProcessError:break
"""

class AdapterLiveInterrupted(Harness):
    """S2C-R-106 / DC-LIVE-INTR: interrupts drain the scenario group before releasing its use lock, keep and name
    the E-live TMPDIR, and preserve its late writes during TERM handling. A normal exit waits and removes the exact
    path (test_017_02_s2d0_the_scenarios_tmpdir_is_short_and_check_owned_whatever_the_evidence_directory)."""
    # DC-LIVE-INTR: the handler's own waits end 1.4 s after its entry; 0.1 s is for the signal's way and the exit.
    BOUND=1.5
    def in_time(self,run,judge,late):
        """`judge` every run whole; only its time may be measured again, in a fresh directory, at most five times in all
        (FLAKE-92). A busy machine adds to the time of a script whose waits end at a time on the clock; one that waits
        too long is late in all five. Not seen: a script that is late in some runs only."""
        for left in range(4,-1,-1):
            r=run();judge(r)
            if not late(r):return
            self.assertTrue(left,f"I5: late in five runs, the last {r['elapsed']:.3f} s, KILL seen {r.get('died')}")
            self.assertTrue(self.doCleanups(),'the late run left something behind')
            self.setUp()
    @staticmethod
    def handled_signals_at_default():
        """The script starts with the signals it handles at their default dispositions, whatever its runner ignores
        (nohup ignores HUP, an asynchronous list INT and QUIT): bash can neither trap nor reset a signal ignored on
        entry, so an inherited SIG_IGN would test the runner instead of the script."""
        for sig in (signal.SIGHUP,signal.SIGINT,signal.SIGQUIT,signal.SIGTERM,signal.SIGUSR1,signal.SIGUSR2,
                    signal.SIGALRM,signal.SIGVTALRM,signal.SIGXCPU,signal.SIGXFSZ):signal.signal(sig,signal.SIG_DFL)
    def wait_for(self,path:Path,seconds=30):
        deadline=time.monotonic()+seconds
        while not path.exists():
            self.assertLess(time.monotonic(),deadline,f'{path.name} never appeared')
            time.sleep(0.05)
        return path
    def test_053_05_low11_r106_an_interrupted_run_keeps_and_names_its_e_live_tmpdir(self):
        with (self.root/'cargo.py').open('a') as f:f.write(HOLD_CARGO)
        for sig,code in ((signal.SIGTERM,143),(signal.SIGHUP,129)):
            with self.subTest(signal=sig.name):
                self.fresh()
                hold=self.root/f'hold-{sig.name}';hold.mkdir()
                env=self.script_env()|{'FAKE_HOLD':'claude','FAKE_HOLD_DIR':str(hold)}
                with (hold/'stderr').open('w') as err:
                    p=subprocess.Popen([shutil.which('bash'),str(self.root/'scripts/product/adapter-live.sh')],
                                       stdin=subprocess.PIPE,stdout=subprocess.DEVNULL,stderr=err,env=env,
                                       preexec_fn=self.handled_signals_at_default)
                script=self.process(p.pid)
                rc=None
                try:
                    self.wait_for(hold/'ready')
                    self.signal_owned(script,sig)
                    try:
                        rc=p.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        self.fail(f'the script did not end within 10 s of SIG{sig.name}: it waited for the scenario')
                finally:
                    (hold/'release').touch()
                    self.wait_for(hold/'done')
                    if p.poll() is None:self.signal_owned(script,signal.SIGKILL)
                    p.wait(timeout=10);p.stdin.close()
                facts=json.loads((hold/'facts.json').read_text());tmpdir=Path(facts['tmpdir'])
                stderr=(hold/'stderr').read_text()
                self.assertEqual(tmpdir.parent,self.root/'.cache'/'hoh-live')
                self.assertTrue(tmpdir.is_dir(),'an interrupted run keeps the E-live TMPDIR')
                self.assertEqual((hold/'done').read_text(),'wrote','the scenario still writes in its TMPDIR after the signal')
                self.assertIn(f'kept the E-live TMPDIR {tmpdir} ',stderr,'and names it by its exact path')
                self.assertEqual(rc,code,stderr)
                # The scenario is still what it was: INT and QUIT reach it (a terminal's ^C still stops it) and it reads
                # the script's stdin, not the /dev/null an asynchronous list gets by default.
                self.assertFalse(facts['int_ignored'] or facts['quit_ignored'],facts)
                self.assertTrue(facts['stdin'].startswith('pipe:'),facts['stdin'])

    @staticmethod
    def process(pid):
        """Identity and group only; never read a process's environment."""
        try:
            fields=Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')',1)[1].decode('ascii').split()
            return {'pid':pid,'ppid':int(fields[1]),'pgid':int(fields[2]),'start':fields[19]}
        except (OSError,ValueError):return None
    def same_process(self,record):
        now=self.process(record['pid'])
        return now is not None and now['start']==record['start']
    def signal_owned(self,record,sig):
        self.assertTrue(self.same_process(record),'signal target must match its recorded pid and start time')
        os.kill(record['pid'],sig)
    def group_members(self,pgid):
        return [s for p in Path('/proc').iterdir() if p.name.isdigit()
                and (s:=self.process(int(p.name))) is not None and s['pgid']==pgid]
    def lock_state(self):
        with (self.root/'snaps/.locks'/f'{SNAPSHOT_ID}.lock').open('a') as f:
            try:fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)
            except BlockingIOError:return 'busy'
            return 'free'
    def interrupted_run(self,sig,judge=lambda r:None,**how):
        """`held_once` with a signal: its exit status, no results, what `judge` asks, and the bound."""
        def whole(r):
            self.assertIsNotNone(r['rc'],'I5: the script must exit before any formal KILL')
            self.assertEqual(r['rc'],128+sig,'I6: signal-specific exit status')
            self.assertFalse(r['results'],'I6: an interrupted run cannot publish a pass')
            judge(r)
        self.in_time(lambda:self.held_once(sig,**how),whole,lambda r:r['elapsed']>self.BOUND)
    def held_once(self,sig=None,formal=False,ignore_term=False):
        """One fake scenario, with identities recorded before signalling and exact-owner cleanup even on red."""
        from common import terminate_group
        from run_check import CHILD_GRACE
        with (self.root/'cargo.py').open('a') as f:f.write(HOLD_CARGO)
        # The production handler's polling tool, from the same restricted system-tool PATH as Harness.
        hold=self.root/'hold-contract';hold.mkdir()
        env=self.script_env(verdicts=QA_BLOCKED)|{'FAKE_HOLD':'claude','FAKE_HOLD_DIR':str(hold),
                                                'FAKE_IGNORE_TERM':str(int(ignore_term))}
        with (hold/'stderr').open('w') as err:
            p=subprocess.Popen([shutil.which('bash'),str(self.root/'scripts/product/adapter-live.sh')],
                               stdin=subprocess.PIPE,stdout=subprocess.DEVNULL,stderr=err,env=env,
                               start_new_session=True,preexec_fn=self.handled_signals_at_default)
        script=self.process(p.pid);owned=[script];formal_thread=None
        try:
            ready_until=time.monotonic()+30
            while not (hold/'ready').exists():
                self.assertIsNone(p.poll(),'I4: the script exited before the held scenario was released')
                self.assertLess(time.monotonic(),ready_until,'the fake scenario did not become ready')
                time.sleep(.01)
            facts=json.loads((hold/'facts.json').read_text())
            for pid in (facts['ppid'],facts['pid']):
                entry=self.process(pid)
                self.assertIsNotNone(entry,'the held fake scenario must still exist')
                if entry not in owned:owned.append(entry)
            # M3 counts every child of the script, including children outside the scenario's group.
            children=[x for entry in Path('/proc').iterdir() if entry.name.isdigit()
                      and (x:=self.process(int(entry.name))) is not None and x['ppid']==p.pid]
            time.sleep(.2)
            waiting={'alive':p.poll() is None,'calls':len(self.all_calls()),
                     'results':(self.ev/'test-results.jsonl').exists()}
            start=time.monotonic();lock_samples=[]
            if sig is None:(hold/'release').touch()
            elif formal:
                self.assertTrue(self.same_process(script))
                self.assertEqual(os.getpgid(p.pid),p.pid)
                # Exactly run_check's TERM-to-group, then KILL after its grace.
                formal_thread=threading.Thread(target=terminate_group,args=(p,CHILD_GRACE))
                formal_thread.start()
            else:self.signal_owned(script,sig)
            # The shortest formal grace is the product's (hoh-agents process.rs, Escalation::default: 5 s).
            deadline=start+5
            while p.poll() is None and time.monotonic()<deadline:
                members=self.group_members(facts['pgid'])
                if members:
                    state=self.lock_state()
                    # A group can end between the first read and acquiring the lock; check it again after acquisition.
                    if state=='busy' or self.group_members(facts['pgid']):lock_samples.append(state)
                time.sleep(.01)
            elapsed=time.monotonic()-start
            remaining=[x for x in self.group_members(facts['pgid']) if x['pid']!=p.pid]
            result={'rc':p.poll(),'elapsed':elapsed,'remaining':remaining,'facts':facts,'children':children,
                    'waiting':waiting,'calls_after':len(self.all_calls()),'tmpdir_kept':Path(facts['tmpdir']).is_dir(),'locks':lock_samples,
                    'stderr':(hold/'stderr').read_text(),'scenario_log':(self.ev/'claude-live.log').read_text(),'results':(self.ev/'test-results.jsonl').exists()}
            # Let the formal helper finish its own ladder before fixture cleanup.
            if formal_thread and p.poll() is not None:formal_thread.join(timeout=3)
            return result
        finally:
            (hold/'release').touch()
            # The script leads a group of its own, whose number is its own while it is not reaped: end what it still runs.
            if self.same_process(script):
                try:os.killpg(script['pid'],signal.SIGKILL)
                except ProcessLookupError:pass
            for record in reversed(owned):
                # The identity was just checked; signal_owned would assert it again and fail the cleanup of a process
                # that ended in between (FLK5152-R-102).
                if self.same_process(record):
                    try:os.kill(record['pid'],signal.SIGKILL)
                    except ProcessLookupError:pass
            p.wait(timeout=5);p.stdin.close()
            if formal_thread:
                formal_thread.join(timeout=5)
                self.assertFalse(formal_thread.is_alive(),'the formal helper is still at work')
            end=time.monotonic()+5
            while any(self.same_process(x) for x in owned) and time.monotonic()<end:time.sleep(.01)
            self.assertFalse(any(self.same_process(x) for x in owned),'the fixture left an owned process behind')
    def assert_group_ended(self,sig,formal=False):
        def judge(r):
            self.assertFalse(r['remaining'],'I1: a process of the held scenario survives the interrupted script')
            self.assertEqual(r['facts']['pgid'],r['facts']['ppid'],'M1: scenario pid equals its pgid')
            self.assertEqual([x['pid'] for x in r['children']],[r['facts']['pgid']],'M3: only the scenario is a child')
            self.assertFalse(r['facts']['fd9_open'],'I2: the lock fd must not reach the scenario')
            self.assertTrue(r['locks'],'I2: observe the held group during the TERM grace')
            self.assertEqual(set(r['locks']),{'busy'},'I2: the use lock outlives the scenario group')
            self.assertIn('ended after KILL',r['stderr'],'M2: a TERM-ignoring fake reaches the KILL step')
            self.assertNotRegex(r['stderr']+r['scenario_log'],r'\[\d+\]|Terminated|Killed|Done','M1: no job notices in stderr')
        self.interrupted_run(sig,judge,formal=formal,ignore_term=True)
    def assert_tmpdir_kept(self,sig):
        def judge(r):
            self.assertTrue(r['tmpdir_kept'],'I3: interrupted scenario TMPDIR was removed')
            self.assertIn(f"kept the E-live TMPDIR {r['facts']['tmpdir']} ",r['stderr'],'I3: exact TMPDIR must be named')
            self.assertIn(f"pgid={r['facts']['pgid']}",r['stderr'],'I3: scenario pgid must be named')
            self.assertIn('ended after TERM',r['stderr'],'I3: the ending must be named')
        self.interrupted_run(sig,judge)
    def test_053_05_low11_fix1_i1_pid_hup_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGHUP)
    def test_053_05_low11_fix1_i1_pid_int_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGINT)
    def test_053_05_low11_fix1_i1_pid_quit_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGQUIT)
    def test_053_05_low11_fix1_i1_pid_term_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGTERM)
    def test_053_05_low11_fix1_i1_pid_usr1_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGUSR1)
    def test_053_05_low11_fix1_i1_pid_usr2_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGUSR2)
    def test_053_05_low11_fix1_i1_pid_alrm_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGALRM)
    def test_053_05_low11_fix1_i1_pid_vtalrm_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGVTALRM)
    def test_053_05_low11_fix1_i1_pid_xcpu_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGXCPU)
    def test_053_05_low11_fix1_i1_pid_xfsz_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGXFSZ)
    def test_053_05_low11_fix1_i1_formal_termination_ends_the_scenario_group(self):
        self.assert_group_ended(signal.SIGTERM,formal=True)
    def test_053_05_low11_fix1_i3_hup_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGHUP)
    def test_053_05_low11_fix1_i3_int_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGINT)
    def test_053_05_low11_fix1_i3_quit_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGQUIT)
    def test_053_05_low11_fix1_i3_term_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGTERM)
    def test_053_05_low11_fix1_i3_usr1_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGUSR1)
    def test_053_05_low11_fix1_i3_usr2_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGUSR2)
    def test_053_05_low11_fix1_i3_alrm_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGALRM)
    def test_053_05_low11_fix1_i3_vtalrm_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGVTALRM)
    def test_053_05_low11_fix1_i3_xcpu_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGXCPU)
    def test_053_05_low11_fix1_i3_xfsz_keeps_and_names_the_tmpdir_and_group(self):
        self.assert_tmpdir_kept(signal.SIGXFSZ)
    def test_053_05_low11_fix1_i4_waits_before_the_next_scenario_and_post(self):
        r=self.held_once()
        self.assertTrue(r['waiting']['alive'],'I4: the script exited while its first scenario held')
        self.assertEqual(r['waiting']['calls'],1,'I4: a later scenario started before the held one ended')
        self.assertFalse(r['waiting']['results'],'I4: post wrote results before the held scenario ended')
        self.assertFalse(r['tmpdir_kept'],'normal completion removes the exact TMPDIR')
        self.assertEqual(r['calls_after'],8,'I4: all eight scenarios run after the held one is released')
    def test_053_05_low11_fix1_i6_hup_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGHUP)
    def test_053_05_low11_fix1_i6_int_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGINT)
    def test_053_05_low11_fix1_i6_quit_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGQUIT)
    def test_053_05_low11_fix1_i6_term_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGTERM)
    def test_053_05_low11_fix1_i6_usr1_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGUSR1)
    def test_053_05_low11_fix1_i6_usr2_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGUSR2)
    def test_053_05_low11_fix1_i6_alrm_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGALRM)
    def test_053_05_low11_fix1_i6_vtalrm_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGVTALRM)
    def test_053_05_low11_fix1_i6_xcpu_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGXCPU)
    def test_053_05_low11_fix1_i6_xfsz_returns_128_plus_signal(self):
        self.interrupted_run(signal.SIGXFSZ)

    def orphan_run(self,mode):
        with (self.root/'cargo.py').open('a') as f:f.write(ORPHAN_CARGO)
        hold=self.root/'orphan';hold.mkdir()
        env=self.script_env(verdicts=QA_BLOCKED)|{'FAKE_ORPHAN_DIR':str(hold),'FAKE_ORPHAN_MODE':mode}
        if mode=='between':
            # Block the next scenario's mkdir until the subreaper has signalled the driver. Bash runs
            # its trap when the foreground command returns, before the next scenario has a pid.
            self.script('mkdir',f'''set -e
{shlex.quote(str(self.tools/'mkdir'))} "$@"
if [ "$2" = "$HOH_EVIDENCE_DIR/codex" ]; then
    python3 - <<'PY'
import os,time
from pathlib import Path
hold=Path(os.environ['FAKE_ORPHAN_DIR'])
(hold/'between').touch()
until=time.monotonic()+3
while not (hold/'sent').exists():
    assert time.monotonic()<until,'missing inter-scenario signal'
    time.sleep(.005)
PY
fi''')
        helper=self.root/'subreaper.py';helper.write_text(SUBREAPER_RUN)
        result=subprocess.run([sys.executable,str(helper),str(self.root/'scripts/product/adapter-live.sh'),str(hold),
                               str(self.root/'snaps/.locks'/f'{SNAPSHOT_ID}.lock'),mode],
                              env=env,capture_output=True,text=True,timeout=20)
        self.assertEqual(result.returncode,0,result.stderr)
        return json.loads(result.stdout)
    def test_053_05_low11_fix1_i2_lock_waits_for_delayed_zombie_reap(self):
        self.assert_delayed_reap('delay')
    def test_053_05_low11_r300_i2_bound_starts_at_the_interrupt(self):
        self.assert_delayed_reap('late')
    def assert_delayed_reap(self,mode):
        r=self.orphan_run(mode)
        self.assertFalse(r['lock']['group_exists'],'I2: lock released while the scenario group still existed')
        self.assertTrue(r['zombie_observed'],'the subreaper must observe the unreaped member')
        self.assertTrue(r['reaped_before_exit'],'M2 prime: drain waits for the delayed reap')
        self.assertEqual(r['rc'],143,'I6: TERM status')
        self.assertFalse(r['remaining'],'I1: the group drained before exit')
    def test_053_05_low11_fix1_i5_deadline_names_an_unreaped_member(self):
        def judge(r):
            self.assertFalse(r['watchdog'],'I5: the drain must have a deadline')
            # The script reads the wall clock, this test another one.
            self.assertGreaterEqual(r['elapsed'],1.3,'I5: the drain has its whole bound')
            self.assertEqual(r['rc'],143,'I6: TERM status')
            self.assertRegex(r['stderr'],rf"scenario group {r['member']['pgid']} not empty at exit: .*\b{r['member']['pid']}\b",
                             'M2 prime: the deadline leftover must be named')
            self.assertTrue(r['zombie_observed'],'the member is dead but deliberately unreaped')
            self.assertTrue(r['remaining'],'the fixture withholds the reap until the script exits')
            self.assertTrue(r['tmpdir_kept'],'I3: keep the interrupted TMPDIR')
        # KILL is due 0.9 s after the interrupt, and one look (0.05 s) later at most.
        self.in_time(lambda:self.orphan_run('deadline'),judge,lambda r:r['elapsed']>self.BOUND or r['died']>1.05)
    def test_053_05_low11_fix1_m5_normal_exit_drains_and_fails_a_leftover_group(self):
        r=self.orphan_run('normal')
        self.assertFalse(r['remaining'],'M5: a successful scenario left its sleeper running')
        self.assertFalse(r['lock']['group_exists'],'M5: normal exit releases the lock only after the drain')
        self.assertIn(f"scenario group {r['member']['pgid']}",r['stderr'],'M5: stderr names the leftover group')
        rows=[json.loads(line) for line in (self.ev/'test-results.jsonl').read_text().splitlines()]
        row=next(row for row in rows if row['test_id']=='TEST-025-04')
        self.assertEqual(row['status'],'FAIL','M5: leaving a group cannot pass')
        self.assertIn(f"leftover scenario group {r['member']['pgid']}",row['detail'],'M5: failure names the group')
        self.assertEqual(r['rc'],1,'M5: scenario failure uses the existing nonzero result path')

    def test_053_05_low11_r403_m5_unreaped_group_keeps_the_directory_and_fails(self):
        r=self.orphan_run('normal-deadline')
        self.assertFalse(r['watchdog'],'M5: the drain must have a deadline')
        self.assertTrue(r['zombie_observed'] and r['remaining'],'M5: withhold the reap until exit')
        self.assertTrue(r['lock']['group_exists'],'M5: the group still exists at lock release')
        self.assertTrue(r['tmpdir_kept'],'M5: keep the directory for an undrained group')
        self.assertRegex(r['stderr'],rf"kept the E-live TMPDIR \S+ \(pgid={r['member']['pgid']}; not empty after (?:TERM|KILL)\)",
                         'M5: the kept directory names the undrained group and its ending (PK4D-R-100)')
        self.assertEqual(r['rc'],1,'M5: deadline must fail the check')
        self.assertTrue(re.search(rf"scenario group {r['member']['pgid']} not empty at exit: .*\b{r['member']['pid']}\b",
                                  r['stderr']),'M5: name the unreaped member at the deadline')
        self.assertEqual(len(self.all_calls()),1,'M5: do not start another scenario')

    def test_053_05_low11_r302_interrupt_between_scenarios_reports_no_running_group(self):
        r=self.orphan_run('between')
        self.assertTrue(r['reaped_before_exit'],'M5: the first group must drain')
        self.assertFalse(r['remaining'])
        self.assertEqual(len(self.all_calls()),1,'only the first scenario ran')
        self.assertEqual(r['rc'],143,'I6: TERM status')
        self.assertTrue(r['tmpdir_kept'])
        self.assertTrue('(pgid=none; no running scenario)' in r['stderr'],'M5: stale ending after the drain')

class AdapterLiveResultsFile(Harness):
    """S2C-R-107: post appends its rows after the bytes test-results.jsonl already has (S2D-R-306); when those bytes do
    not end their last line, the first new row still starts a line of its own."""
    def test_053_05_low11_r107_rows_after_a_results_file_without_its_final_newline_start_a_line_of_their_own(self):
        results_file=self.ev/'test-results.jsonl'
        old=json.dumps({'schema_version':'1.0','test_id':'TEST-025-04','name':'outer','status':'PASS'}).encode()
        results_file.write_bytes(old)
        p=subprocess.run([shutil.which('bash'),str(self.root/'scripts/product/adapter-live.sh')],capture_output=True,text=True,
                         env=self.script_env(verdicts=QA_BLOCKED),timeout=60)
        self.assertEqual(p.returncode,3,p.stderr)
        data=results_file.read_bytes()
        self.assertTrue(data.startswith(old+b'\n'),'the old row is kept byte for byte and its line is ended')
        self.assertTrue(data.endswith(b'\n'))
        lines=data.decode('utf-8').split('\n')[:-1]
        rows=[]
        for n,line in enumerate(lines,1):
            try:
                rows.append(json.loads(line))
            except json.JSONDecodeError as e:
                self.fail(f'line {n} of test-results.jsonl is not one row: {e}')
        self.assertEqual(rows[0]['test_id'],'TEST-025-04')
        self.assertIn('TEST-053-05',{r['test_id'] for r in rows[1:]})

PUBLIC_TEST='crates/hoh-app/tests/public_streams_live.rs::public_streams_live_three_agents_detach_cancel'
PUBLIC_ARGV=['test','-p','hoh-app','--locked','--test','public_streams_live','--','--ignored','--exact',
             'public_streams_live_three_agents_detach_cancel','--nocapture']

class AdapterLivePublicStreams(Harness):
    """TEST-014-05's row (decision 6 "写出" and "状态映射"): four fields, DC-S2-VERDICT's row, verdict= detail."""
    def public_calls(self):return [c for c in self.all_calls() if 'public_streams_live' in c['argv']]
    def test_the_scenario_runs_with_its_login_records_and_no_new_live_variable(self):
        p,results,_=self.run_script(verdicts={'publicstreams':streams()}|QA_BLOCKED)
        calls=self.public_calls();self.assertEqual(len(calls),1);self.assertEqual(calls[0]['argv'],PUBLIC_ARGV)
        self.assertEqual(calls[0]['env'],{'HOH_LIVE_OUT':str(self.ev/'publicstreams')},'no HOH_LIVE_* but its output (S2D-R-404)')
        for agent,conclusion in [('claude','LOGGED_IN'),('codex','LOGGED_IN'),('pi','UNKNOWN')]:
            record=json.loads((self.ev/'publicstreams/login-status'/f'{agent}.json').read_text())
            self.assertEqual(record['conclusion'],conclusion,record)
            self.assertEqual((self.ev/'publicstreams/login-status'/f'{agent}.json').read_bytes(),
                             (self.ev/'login-status'/f'{agent}.json').read_bytes())
        row=results['TEST-014-05'];self.assertEqual((row['status'],row['name']),('PASS',PUBLIC_TEST),row)
        self.assertTrue(row['detail'].startswith(f'verdict=PASS: snapshot={SNAPSHOT_ID}; user_path='),row)
        self.assertIn('claude=PASS; codex=PASS; pi=PASS; cancel=PASS',row['detail'])
        self.assertEqual(p.returncode,3,'the other scenarios are BLOCKED')
    def test_mixed_fields_follow_the_rows_order(self):
        # Decision 6 "状态映射": any FAIL field fails the row; else any BLOCKED field blocks it; PASS only with all four.
        cases=[(streams(codex='FAIL',pi='BLOCKED'),'FAIL'),
               (streams(pi='BLOCKED'),'SKIPPED'),
               (streams(cancel='FAIL'),'FAIL'),
               # S2-b' not merged: codex's App Server channel unsupported is the candidate's gap, FAIL (decision 6 item 5).
               (streams(codex='FAIL')|{'detail':'claude=PASS; codex=FAIL (public_channel: public_stream_unsupported); pi=PASS; cancel=PASS'},'FAIL'),
               # S2-b' merged: the same row passes once codex's turn does.
               (streams(),'PASS'),
               # A verdict whose status is not its fields' row, or without its fields, or a PASS without the sessions.
               (streams(status='BLOCKED'),'FAIL'),
               ({'status':'PASS','detail':'fake','sessions':[session(a,'n-'+a) for a in ('claude','codex','pi')]},'FAIL'),
               (streams(sessions=('claude','codex')),'FAIL')]
        for verdict,status in cases:
            with self.subTest(detail=verdict['detail'],status=verdict['status']):
                self.fresh()
                p,results,_=self.run_script(verdicts={'publicstreams':verdict}|QA_BLOCKED)
                self.assertEqual(results['TEST-014-05']['status'],status,results['TEST-014-05'])
                self.assertEqual(p.returncode,1 if status=='FAIL' else 3,p.stderr)
    def test_root_or_no_verdict_never_passes(self):
        p,results,_=self.run_script(root=True,verdicts={'publicstreams':streams()})
        self.assertEqual(self.public_calls(),[]);self.assertEqual(results['TEST-014-05']['status'],'SKIPPED')
        self.assertIn('running as root',results['TEST-014-05']['detail'])
        self.fresh();(self.ev/'publicstreams').mkdir(exist_ok=True)
        (self.ev/'publicstreams/publicstreams-live-verdict.json').write_text(json.dumps(streams()))
        p,results,_=self.run_script(verdicts={'publicstreams':None})  # the stand-in writes none
        self.assertEqual(results['TEST-014-05']['status'],'FAIL','a stale verdict is removed before the run')

    def test_014_05_is_not_run_under_v01_and_does_not_count_p3(self):
        # P3 / S2C-R-203: HOH_LIVE_PROFILE=v0.1 records TEST-014-05 NOT_RUN 'v1 only', uncounted, and never calls
        # public_streams_live. With every other counted row PASS the exit is 0.
        env={'HOH_LIVE_PROFILE':'v0.1'}
        doctor,files=self.doctor()
        bound=dict(DEFAULT,qa='claude',reviewer='claude')
        ok={'status':'PASS','detail':'fake','sessions':[session('claude','native-x')]}
        verdicts={'claude':ok,'codex':ok,'pi':ok,'doctor':doctor,'steer':ok,'qa':passed(bound),
                  'commander':{'status':'PASS','detail':'never read','sessions':[]},
                  'publicstreams':streams(status='FAIL')}
        p,results,_=self.run_script(verdicts=verdicts,env=env,files=files)
        self.assertEqual(self.public_calls(),[],'public_streams_live is not called under v0.1')
        row=results['TEST-014-05']
        self.assertEqual((row['status'],row['name']),('SKIPPED',PUBLIC_TEST),row)
        self.assertTrue(row['detail'].startswith('verdict=NOT_RUN: snapshot=') and row['detail'].endswith('; v1 only'),row)
        self.assertEqual(p.returncode,0,p.stderr+json.dumps(results))

    def test_rule_5_a_blocked_auth_field_contradicted_by_another_scenario_fails(self):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import adapter_live
        auth=streams(claude='BLOCKED')
        auth['fields']['claude']={'status':'BLOCKED','row':'D','reasons':['BLOCKED_AUTH: login-status/claude.json MISSING'],
                                  'cause':cause('own','probe_missing','claude','claude')}
        status,detail=adapter_live.publicstreams_row(auth,{'claude'})
        self.assertEqual(status,'FAIL',detail)
        self.assertIn('missing_contradicted',detail)
        quota=streams(claude='BLOCKED')
        quota['fields']['claude']={'status':'BLOCKED','row':'E','reasons':['after a quota frame'],'cause':cause('own','quota','claude')}
        status,detail=adapter_live.publicstreams_row(quota,{'claude'})
        self.assertEqual(status,'BLOCKED',detail)
        self.assertNotIn('missing_contradicted',detail)

    def test_fix2_row_table_includes_auth_e_and_cancel_d_p5a_p5b(self):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import adapter_live
        cases = [
            ('claude', 'D', ['BLOCKED_AUTH: login-status/claude.json MISSING'], cause('own','probe_missing','claude','claude'), 'FAIL'),
            ('claude', 'E', ['after auth frame claude.assistant.authentication_failed (claude) of A1 at stdout.jsonl:4@100'],
             cause('own','auth','claude','claude'), 'FAIL'),
            ('cancel', 'D', ['LoginMissing'], cause('own','latch','claude','claude'), 'FAIL'),
            ('cancel', 'E', ['after auth frame claude.result.401_403 (claude)'], cause('own','auth','claude','claude'), 'FAIL'),
            ('claude', 'E', ['after quota frame'], cause('own','quota','claude'), 'BLOCKED'),
            ('cancel', 'E', ['after service frame'], cause('own','service','claude'), 'BLOCKED'),
        ]
        for name, row, reasons, why, expected in cases:
            with self.subTest(field=name, row=row, reasons=reasons):
                v=streams(**{name:'BLOCKED'})
                v['fields'][name]={'status':'BLOCKED','row':row,'reasons':reasons,'cause':why}
                status, detail=adapter_live.publicstreams_row(v, {'claude'})
                self.assertEqual(status,expected,detail)
                self.assertEqual('missing_contradicted' in detail, expected=='FAIL',detail)



class AdapterLiveRows(unittest.TestCase):
    """The normative row precedence, including each BLOCKED row and the fail-closed default."""
    def test_fix2_row_e_exemptions_use_the_fault_citation(self):
        # DC-S2C-ROWS rev 2: the exemption is the typed cause's tag (no auth_subject); the reason text, which says
        # otherwise here, is never read.
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import adapter_live
        for tag, later, expected in [
            ('quota', 'auth_response_not_observed', 'BLOCKED'),
            ('service', 'missing_reply_after_fault', 'BLOCKED'),
            ('auth', 'service_response_not_observed', 'FAIL'),
        ]:
            with self.subTest(tag=tag):
                value=streams(cancel='BLOCKED')
                value['fields']['cancel']={'status':'BLOCKED','row':'E','cause':cause('own',tag,'claude','claude' if tag=='auth' else None),
                    'reasons':[f'after {"auth" if tag!="auth" else "quota"} frame recorded.rule (claude) of A at stdout.jsonl:2@100', later]}
                status,detail=adapter_live.publicstreams_row(value,{'claude'})
                self.assertEqual(status,expected,detail)

    def test_fix2_every_verdict_row_and_fail_before_blocked(self):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import adapter_live
        cases=[
            ({'a':['broken product action'],'d':['login refusal']},'FAIL','(a)'),
            ({'b':['auth contradiction'],'f':['doctor failure set']},'FAIL','(b)'),
            ({'c':['terminal outside allowed table'],'e':['fault cancelled']},'FAIL','(c)'),
            ({'pass':['observed success']},'PASS','observed success'),
            ({'d':['supported login refusal']},'BLOCKED','(d)'),
            ({'e':['agent output missing after service fault']},'BLOCKED','(e)'),
            ({'f':['doctor failures all supported by recorded frames']},'BLOCKED','(f)'),
            ({},'FAIL','(g)'),
            ({'g':['unknown observation']},'FAIL','(g)'),
        ]
        for facts,status,prefix in cases:
            with self.subTest(facts=facts):
                got,detail=adapter_live.decide_row(facts)
                self.assertEqual(got,status,detail)
                self.assertTrue(detail.startswith(prefix),detail)


def p8a_cascade():
    """S2C-R-450 P8a (round 3 half B): claude's login missing, the other turns cascade from it."""
    claude=['role_bindings: state="BLOCKED"; BLOCKED_AUTH; : login-status/claude.json MISSING']
    own=cause('own','probe_missing','claude','claude');cascade=cause('cascade','probe_missing','claude','claude','claude')
    return {'status':'BLOCKED','detail':'claude=BLOCKED; pi=BLOCKED; codex=BLOCKED; cancel=BLOCKED','sessions':[],
            'fields':{'claude':{'status':'BLOCKED','row':'D','reasons':claude,'cause':own},
                      'pi':{'status':'BLOCKED','row':'D','reasons':['not started: claude BLOCKED (d)']+claude,'cause':cascade},
                      'codex':{'status':'BLOCKED','row':'D','reasons':['not started: claude BLOCKED (d)']+claude,'cause':cascade},
                      'cancel':{'status':'BLOCKED','row':'D','reasons':claude,'cause':own}}}

def p8b_sibling():
    """S2C-R-450 P8b: pi's auth frame cancels the run; codex is its sibling (e)."""
    cite='after auth frame pi.agent_end.401_403 (pi) of A2 at stdout.jsonl:2@50'
    return {'status':'BLOCKED','detail':'claude=PASS; pi=BLOCKED; codex=BLOCKED; cancel=PASS',
            'sessions':[session('claude','native-c1')],
            'fields':{'claude':{'status':'PASS','row':'Pass','reasons':[],'cause':None},
                      'pi':{'status':'BLOCKED','row':'E','reasons':[cite,'markers'],'cause':cause('own','auth','pi','pi')},
                      'codex':{'status':'BLOCKED','row':'E','reasons':[cite,'markers'],'cause':cause('sibling','auth','pi','pi')},
                      'cancel':{'status':'PASS','row':'Pass','reasons':[],'cause':None}}}

class AdapterLiveRowsFix3(Harness):
    """S2C-R-450 / R-453 (DC-S2C-ROWS rev 2): an auth conclusion contradicts only its own subject's success elsewhere,
    and a field that is not one of the table's shapes fails closed."""
    def rows(self):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import adapter_live
        return adapter_live
    def test_014_05_fix3_p8a_a_cascade_of_another_agents_missing_login_is_blocked(self):
        status,detail=self.rows().publicstreams_row(p8a_cascade(),{'pi','codex'})
        self.assertEqual(status,'BLOCKED',detail)
        status,detail=self.rows().publicstreams_row(p8a_cascade(),{'claude'})
        self.assertEqual(status,'FAIL',detail);self.assertIn('missing_contradicted',detail)
    def test_014_05_fix3_p8a_end_to_end_one_missing_login_is_blocked_exit_3(self):
        ok=lambda a:{'status':'PASS','detail':'fake','sessions':[session(a,f'native-{a}-1')]}
        blocked={'status':'BLOCKED','detail':'claude missing','sessions':[]}
        doctor,files=self.doctor(changes={('live','claude'):{'auth_check':'missing','live':{'state':'FAILED',
            'failure_reason':'BLOCKED_AUTH','native_session_id':None,'stored':{'state':'FAILED'}}}},status='PASS',live_exit=3,
            logs={'claude':claude_frames()})
        p,results,_=self.run_script(verdicts={'claude':blocked,'codex':ok('codex'),'pi':ok('pi'),'doctor':doctor,'steer':blocked,
                                              'qa':blocked,'commander':ok('codex'),'publicstreams':p8a_cascade()},
                                    files=files,status={'claude':'echo \'{"loggedIn": false}\''})
        self.assertEqual(results['TEST-014-05']['status'],'SKIPPED',results['TEST-014-05'])
        self.assertEqual(p.returncode,3,p.stderr)
    def test_014_05_fix3_p8b_a_siblings_e_after_another_agents_auth_frame_is_blocked(self):
        status,detail=self.rows().publicstreams_row(p8b_sibling(),{'claude','codex'})
        self.assertEqual(status,'BLOCKED',detail)
        status,detail=self.rows().publicstreams_row(p8b_sibling(),{'pi'})
        self.assertEqual(status,'FAIL',detail);self.assertIn('missing_contradicted',detail)
    def test_014_05_fix3_p8c_untagged_e_and_illegal_blocked_rows_fail_closed(self):
        for row,reasons,succeeded in [('E',['unlabelled reason'],{'claude'}),('G',['unknown_case'],set()),
                                      ('A',['broken'],set()),(None,['no row'],set())]:
            with self.subTest(row=row):
                v=streams(claude='BLOCKED')
                v['fields']['claude']={'status':'BLOCKED','row':row,'reasons':reasons}
                status,detail=self.rows().publicstreams_row(v,succeeded)
                self.assertEqual(status,'FAIL',detail);self.assertIn('(a) malformed field facts: claude',detail)
    def test_014_05_fix3_p8c_every_cause_shape_outside_the_closed_sets_fails_closed(self):
        # DC-S2C-ROWS rev 2 (3): each BLOCKED field shape verdict.rs cannot produce, and a cause on PASS or FAIL.
        own_d=cause('own','probe_missing','claude','claude')
        bad=[('PASS','Pass',own_d),('FAIL','A',own_d),('FAIL','G',cause('own','quota','claude')),
             ('BLOCKED','D',cause('own','probe_missing','claude')),('BLOCKED','D',cause('own','quota','claude','claude')),
             ('BLOCKED','D',cause('sibling','latch','claude','claude')),('BLOCKED','D',cause('cascade','latch','claude','claude')),
             ('BLOCKED','D',cause('own','latch','codex','claude')),('BLOCKED','E',cause('own','quota','claude','claude')),
             ('BLOCKED','E',cause('own','auth','claude')),('BLOCKED','E',cause('sibling','auth','pi','claude')),
             ('BLOCKED','E',cause('cascade','auth','claude','claude','claude')),('BLOCKED','E',cause('own','probe_missing','claude','claude')),
             ('BLOCKED','E',cause('own','quota','gemini')),('BLOCKED','E',cause('own','quota','claude')|{'extra':1}),
             ('BLOCKED','E','quota'),('BLOCKED','D',cause('cascade','latch','claude','claude','developer')),
             ('PASS','pass',None),('BLOCKED','e',cause('own','quota','claude')),('SKIPPED','Pass',None)]
        for status,row,why in bad:
            with self.subTest(status=status,row=row,cause=why):
                v=streams(claude='BLOCKED' if status=='BLOCKED' else status if status in ('PASS','FAIL') else 'BLOCKED')
                v['fields']['claude']={'status':status,'row':row,'reasons':['text never read'],'cause':why}
                for succeeded in (set(),{'claude','codex','pi'}):
                    got,detail=self.rows().publicstreams_row(v,succeeded)
                    self.assertEqual(got,'FAIL',detail);self.assertIn('(a) malformed field facts: claude',detail)
        # The shapes verdict.rs produces stay valid.
        for row,why,expected in [('D',own_d,'BLOCKED'),('D',cause('cascade','latch','claude','claude','claude'),'BLOCKED'),
                                 ('E',cause('sibling','auth','pi','pi'),'BLOCKED'),('E',cause('own','service','claude'),'BLOCKED')]:
            with self.subTest(row=row,cause=why):
                v=streams(claude='BLOCKED');v['fields']['claude']={'status':'BLOCKED','row':row,'reasons':[],'cause':why}
                got,detail=self.rows().publicstreams_row(v,set())
                self.assertEqual(got,expected,detail)

    def test_014_05_low19_r553_a_fieldless_blocked_without_a_check_level_reason_is_fail_a(self):
        """S2C-R-553: a fieldless BLOCKED or NOT_RUN passes through only for a closed set: the
        driver's three check-level reasons, and the sentences adapter-live.sh writes before a
        scenario starts. Any other detail, including a prefix of one of those sentences, is (a),
        and the detail stays in the fact."""
        rows = self.rows()
        accepted = (
            'running as root',
            "no agent snapshot for this check (PATH does not start with <C'>/bin:<C'>/node/bin)",
            "the live state's base /var/cache/hoh-live is under the system temp directory",
            'claude is not installed',
            'pi not installed (this check runs on claude, codex and pi)',
            'codex not installed (this check runs on claude, codex and pi)',
            'pi codex not installed (this check runs on claude, codex and pi)',
        )
        for status in ('BLOCKED', 'NOT_RUN'):
            for detail in accepted:
                with self.subTest(status=status, detail=detail):
                    got, out = rows.publicstreams_row(
                        {'status': status, 'detail': detail, 'fields': {}, 'sessions': []}, set())
                    self.assertEqual((got, out), (status, detail))
            got, out = rows.publicstreams_row(
                {'status': status, 'detail': 'not a check-level reason', 'fields': {}, 'sessions': []}, set())
            self.assertEqual(got, 'FAIL', out)
            self.assertIn('(a)', out)
            self.assertIn('not a check-level reason', out)
            self.assertIn('malformed field facts', out)
            for near in ('claude is not installed today', 'codex not installed', 'running as root.'):
                with self.subTest(status=status, near=near):
                    got, out = rows.publicstreams_row(
                        {'status': status, 'detail': near, 'fields': {}, 'sessions': []}, set())
                    self.assertEqual(got, 'FAIL', out)
                    self.assertIn(near, out)

    def test_014_05_low19_r554_a_driver_stopped_fail_keeps_its_detail(self):
        """S2C-R-554: a fieldless driver-stopped FAIL is (a), and the driver's detail is in that fact."""
        detail = 'the driver stopped: the host exited before the turns'
        got, out = self.rows().publicstreams_row(
            {'status': 'FAIL', 'detail': detail, 'fields': {}, 'sessions': []}, set())
        self.assertEqual(got, 'FAIL', out)
        self.assertIn('(a)', out)
        self.assertIn(detail, out)
        self.assertIn('malformed field facts', out)

    def test_014_05_low19_r555_own_and_cascade_causes_must_match_the_fields(self):
        """S2C-R-555: own => the cause agent is the field's family agent; cascade => the upstream
        field is row (d) with the same tag, agent and auth_subject. Validation only."""
        rows = self.rows()
        own = {'status': 'BLOCKED', 'row': 'D', 'reasons': [], 'cause': cause('own', 'latch', 'pi', 'pi')}
        v = streams(claude='BLOCKED')
        v['fields']['claude'] = own
        got, out = rows.publicstreams_row(v, set())
        self.assertEqual(got, 'FAIL', out)
        self.assertIn('own cause agent', out)
        own_e = {'status': 'BLOCKED', 'row': 'E', 'reasons': [], 'cause': cause('own', 'quota', 'claude')}
        v = streams(codex='BLOCKED')
        v['fields']['codex'] = own_e
        got, out = rows.publicstreams_row(v, set())
        self.assertEqual(got, 'FAIL', out)
        self.assertIn("not codex's family agent", out)
        casc = {'status': 'BLOCKED', 'row': 'D', 'reasons': [],
                'cause': cause('cascade', 'probe_missing', 'claude', 'claude', 'claude')}
        v = streams(pi='BLOCKED')
        v['fields']['pi'] = casc
        got, out = rows.publicstreams_row(v, set())
        self.assertEqual(got, 'FAIL', out)
        self.assertIn('not a valid row (d)', out)
        mismatched = p8a_cascade()
        mismatched['fields']['pi']['cause'] = cause('cascade', 'latch', 'claude', 'claude', 'claude')
        got, out = rows.publicstreams_row(mismatched, set())
        self.assertEqual(got, 'FAIL', out)
        self.assertIn('does not repeat', out)
        got, out = rows.publicstreams_row(p8a_cascade(), set())
        self.assertEqual(got, 'BLOCKED', out)
        v = streams(claude='BLOCKED')
        v['fields']['claude'] = {'status': 'BLOCKED', 'row': 'D', 'reasons': [],
                                 'cause': cause('cascade', 'latch', 'claude', 'claude', 'claude')}
        got, out = rows.publicstreams_row(v, set())
        self.assertEqual(got, 'BLOCKED', out)
        v = streams(claude='BLOCKED')
        v['fields']['claude'] = {'status': 'BLOCKED', 'row': 'E', 'reasons': [],
                                 'cause': cause('own', 'quota', 'claude')}
        got, out = rows.publicstreams_row(v, set())
        self.assertEqual(got, 'BLOCKED', out)
        v = streams(cancel='BLOCKED')
        v['fields']['cancel'] = {'status': 'BLOCKED', 'row': 'D', 'reasons': [],
                                 'cause': cause('own', 'latch', 'claude', 'claude')}
        got, out = rows.publicstreams_row(v, set())
        self.assertEqual(got, 'BLOCKED', out)


def claude_frames(*kinds):
    """claude raw frames: its session, then `auth`, `quota` or `end` frames."""
    frames=[{'type':'system','subtype':'init','session_id':'native-doc-claude'}]
    for k in kinds:
        frames+={'auth':[{'type':'assistant','error':'authentication_failed'}],
                 'quota':[{'type':'assistant','error':'rate_limit'},{'type':'result','subtype':'success','is_error':True,'api_error_status':429}],
                 'service':[{'type':'assistant','error':'server_error'},{'type':'result','subtype':'success','is_error':True,'api_error_status':503}],
                 'end':[{'type':'result','subtype':'success','is_error':False}]}[k]
    return frames

class AdapterLiveDoctor(Harness):
    """TEST-006-03's row recomputed from doctor_live's observations and judged by DC-S2-VERDICT (decision 7 (a)-(f))."""
    def row(self,changes=None,status='PASS',live_exit=0,logs=None,claude_status=None,others=None):
        self.fresh()
        verdict,files=self.doctor(changes,status,live_exit,logs)
        p,results,_=self.run_script(verdicts={'doctor':verdict}|(others or {}),files=files,
                                    status={'claude':claude_status} if claude_status else None)
        return results['TEST-006-03'],p
    def missing(self,failure='BLOCKED_AUTH'):
        return {('live','claude'):{'auth_check':'missing','live':{'state':'FAILED','failure_reason':failure,'native_session_id':None,
                                                               'stored':{'state':'FAILED'}}}}
    def test_a_pass_with_the_snapshots_identity_passes(self):
        row,_=self.row();self.assertEqual(row['status'],'PASS',row)
        assertion=json.loads((self.ev/'doctor/doctor-live-assert.json').read_text())
        self.assertEqual(len(assertion['agents']['claude']['logs'][0]['sha256']),64)
    def test_a_identity_or_a_recomputed_observation_fails(self):
        for changes,why in [({('default','pi'):{'path':'/u/.local/bin/pi'}},'(a)'),
                            ({('live','codex'):{'binary_sha256':'0'*64}},'(a)'),
                            ({('default','claude'):{'version':'2.1.300'}},'version'),
                            ({('default','claude'):{'auth_check':'verified'}},'auth_check')]:
            with self.subTest(why=why,changes=str(changes)):
                row,p=self.row(changes);self.assertEqual(row['status'],'FAIL',row);self.assertIn(why,row['detail'])
        # A verified session that is not in its own raw stdout, or a log without the family's end frame.
        row,_=self.row(logs={'claude':[{'session_id':'other'},{'type':'result'}]});self.assertIn('(c)',row['detail'])
        row,_=self.row(logs={'pi':[{'session_id':'native-doc-pi'}]});self.assertIn('(c)',row['detail'])
    def test_missing_is_judged_by_its_pairing(self):
        cases=[
            # Every agent missing with an auth frame (and no other failure): (f) BLOCKED.
            (dict(changes={(m,a):v for a in ('claude','codex','pi') for (m,_),v in self.missing().items()},status='BLOCKED',live_exit=3,
                  logs={'claude':claude_frames('auth'),'codex':[{'method':'error','params':{'willRetry':False,'error':{'codexErrorInfo':{'httpConnectionFailed':{'httpStatusCode':401}}}}}],
                        'pi':[{'type':'response','command':'prompt','success':False,'error':'No API key found for anthropic'}]}),'SKIPPED','(f)'),
            # missing against a LOGGED_IN record and no auth frame: missing_contradicted.
            (dict(changes=self.missing(),status='PASS',live_exit=3,logs={'claude':claude_frames()}),'FAIL','missing_contradicted'),
            # missing on a quota frame only (the record neither MISSING nor LOGGED_IN): the adapter took a quota for a login.
            (dict(changes=self.missing(),status='PASS',live_exit=3,logs={'claude':claude_frames('quota')},claude_status='echo garbage'),
             'FAIL','missing_on_quota_frame'),
            # the same against a LOGGED_IN record: the record contradicts it first.
            (dict(changes=self.missing(),status='PASS',live_exit=3,logs={'claude':claude_frames('quota')}),'FAIL','missing_contradicted'),
            # missing with a MISSING record and the doctor's own PASS (the others verified): the row passes.
            (dict(changes=self.missing(),status='PASS',live_exit=3,logs={'claude':claude_frames()},
                  claude_status='echo \'{"loggedIn": false}\''),'PASS','fake doctor'),
            # missing with the wrong exit code.
            (dict(changes=self.missing(),status='PASS',live_exit=0,logs={'claude':claude_frames('auth')}),'FAIL','exit code'),
        ]
        for kwargs,status,why in cases:
            with self.subTest(why=why):
                row,_=self.row(**kwargs);self.assertEqual(row['status'],status,row);self.assertIn(why,row['detail'])
    def test_a_missing_contradicted_by_a_successful_session_fails(self):
        ok={'status':'PASS','detail':'fake','sessions':[session('claude','native-c')]}
        row,_=self.row(self.missing(),'PASS',3,{'claude':claude_frames('auth')},others={'claude':ok})
        self.assertEqual(row['status'],'FAIL',row);self.assertIn('missing_contradicted',row['detail'])
    def test_an_unknown_auth_check_is_judged_by_its_frames(self):
        unknown=lambda failure:{('live','claude'):{'auth_check':'unknown','live':{'state':'FAILED','failure_reason':failure,
                                                                                    'native_session_id':None,'stored':{'state':'FAILED'}}}}
        for failure,kinds,status,why in [('is_error',('auth',),'FAIL','auth_misclassified'),
                                         ('is_error',('quota',),'SKIPPED','(f)'),
                                         ('is_error',('service',),'SKIPPED','(f)'),
                                         ('PROTOCOL_INCOMPLETE',('quota',),'FAIL','(c)'),
                                         ('is_error',(),'FAIL','(g)')]:
            with self.subTest(failure=failure,kinds=kinds):
                row,_=self.row(unknown(failure),'FAIL',0,{'claude':claude_frames(*kinds)})
                self.assertEqual(row['status'],status,row);self.assertIn(why,row['detail'])

    def test_fix2_doctor_missing_probe_pairs_every_auth_failure_p7a(self):
        for check in ['not_verified', 'unknown', 'unrecognised', None]:
            with self.subTest(check=check):
                changes={('live','claude'):{'auth_check':check,'live':{'state':'FAILED','failure_reason':'is_error',
                    'native_session_id':None,'stored':{'state':'FAILED'}}}}
                row,_=self.row(changes,'FAIL',0,{'claude':claude_frames('quota')},claude_status='echo \'{"loggedIn": false}\'')
                self.assertEqual(row['status'],'FAIL',row)
                self.assertIn('(b) auth_misclassified',row['detail'])

    def test_fix2_publicstreams_success_contradicts_doctor_missing_r354(self):
        row,_=self.row(self.missing(),'PASS',3,{'claude':claude_frames('auth')},others={'publicstreams':streams()})
        self.assertEqual(row['status'],'FAIL',row)
        self.assertIn('missing_contradicted',row['detail'])


    def test_p2d_no_observations_is_fail_never_the_products_blocked(self):
        # P2d: a BLOCKED claim with no observations is FAIL. The product's own status is not evidence.
        _,results,_=self.run_script(verdicts={'doctor':{'status':'BLOCKED','detail':'product says blocked','sessions':[]}})
        row=results['TEST-006-03']
        self.assertEqual(row['status'],'FAIL',row)
        self.assertIn('no doctor observations',row['detail'])
        self.assertNotIn('verdict=BLOCKED',row['detail'])

    def test_p2a_missing_probe_with_unknown_is_auth_misclassified(self):
        # P2a: probe MISSING paired with auth_check unknown, even with no auth frame.
        unknown={('live','claude'):{'auth_check':'unknown','live':{'state':'FAILED','failure_reason':'is_error',
                                                                   'native_session_id':None,'stored':{'state':'FAILED'}}}}
        row,_=self.row(unknown,'PASS',0,{'claude':claude_frames()},claude_status='echo \'{"loggedIn": false}\'')
        self.assertEqual(row['status'],'FAIL',row)
        self.assertIn('auth_misclassified',row['detail'])

    def test_p2b_missing_probe_with_verified_is_missing_contradicted(self):
        # P2b: probe MISSING paired with auth_check verified.
        row,_=self.row(status='PASS',claude_status='echo \'{"loggedIn": false}\'')
        self.assertEqual(row['status'],'FAIL',row)
        self.assertIn('missing_contradicted',row['detail'])

    def test_p2c_a_pass_claim_with_nothing_verified_is_not_pass(self):
        # P2c: every agent missing, probes back the missing, product says PASS. Recomputed verified is 0, so not PASS.
        changes={(m,a):v for a in ('claude','codex','pi') for (m,_),v in self.missing().items()}
        logs={'claude':claude_frames('auth'),
              'codex':[{'method':'error','params':{'willRetry':False,'error':{'codexErrorInfo':{'httpConnectionFailed':{'httpStatusCode':401}}}}}],
              'pi':[{'type':'response','command':'prompt','success':False,'error':'No API key found for anthropic'}]}
        verdict,files=self.doctor(changes,'PASS',3,logs)
        self.fresh()
        _,results,_=self.run_script(verdicts={'doctor':verdict},files=files,status={
            'claude':'echo \'{"loggedIn": false}\'','codex':'echo \'Not logged in\'; exit 1',
            'pi':'echo \'{"status": "not_ready", "reason": "credentials_not_configured"}\''})
        row=results['TEST-006-03']
        self.assertNotEqual(row['status'],'PASS',row)
        self.assertEqual(row['status'],'SKIPPED',row)
        self.assertIn('(f)',row['detail'])

    def test_m7_a_service_frame_does_not_support_missing(self):
        # Catcher for mutant M7: missing + allowed service terminal + probe not MISSING is FAIL, not (f).
        row,_=self.row(self.missing('is_error'),'FAIL',3,{'claude':claude_frames('service')},claude_status='echo garbage')
        self.assertEqual(row['status'],'FAIL',row)
        self.assertIn('missing_on_quota_frame',row['detail'])
        self.assertNotIn('(f)',row['detail'])

    def test_006_03_fix3_p8d_a_verified_agent_with_a_tagged_frame_is_not_pass(self):
        # S2C-R-453 (3): verified with its own live turn's auth frame is auth evidence with its own success (b); a
        # quota/service frame with SETTLED is outside the allowed table (c), as verdict.rs's PASS precondition says.
        for kinds,why in [(('auth','end'),'(b) missing_contradicted'),(('quota','end'),'(c)'),(('service','end'),'(c)')]:
            with self.subTest(kinds=kinds):
                row,_=self.row(status='PASS',live_exit=0,logs={'claude':claude_frames(*kinds)})
                self.assertEqual(row['status'],'FAIL',row);self.assertIn(why,row['detail'])
    def test_006_03_fix3_p8d_g_a_verified_tagged_frame_the_allowed_table_admits_is_g_never_pass(self):
        # DC-S2C-ROWS rev 2 (5) "else (g)": today's allowed table never admits SETTLED, so this branch is reached only
        # with the table patched to admit it; the frame still keeps doctor from PASS (row (g), fail closed).
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import adapter_live
        from unittest import mock
        verdict,files=self.doctor(logs={'claude':claude_frames('quota','end')})
        scenario=self.root/'scenario'
        for rel,text in files['doctor'].items():
            (scenario/rel).parent.mkdir(parents=True,exist_ok=True);(scenario/rel).write_text(text)
        snapshot={'agents':{a:{'launcher':self.agent(a),'implementation_sha256':'i-'+a,'version':'FAKE-1.0'}
                            for a in ('claude','codex','pi')}}
        logins={a:{'conclusion':'LOGGED_IN'} for a in ('claude','codex','pi')}
        status,detail,_=adapter_live.doctor_row(scenario,verdict,snapshot,logins,set())
        self.assertEqual(status,'FAIL',detail);self.assertTrue(detail.startswith('(c) '),detail)
        allowed=adapter_live.live_faults.allowed
        admits=lambda family,rule,failure,state='FAILED':state=='SETTLED' or allowed(family,rule,failure,state)
        with mock.patch.object(adapter_live.live_faults,'allowed',admits):
            status,detail,_=adapter_live.doctor_row(scenario,verdict,snapshot,logins,set())
        self.assertEqual(status,'FAIL',detail);self.assertTrue(detail.startswith('(g) claude: claude.'),detail)
        # Without a tagged frame the same observations are PASS.
        verdict,files=self.doctor()
        for rel,text in files['doctor'].items():(scenario/rel).write_text(text)
        status,detail,_=adapter_live.doctor_row(scenario,verdict,snapshot,logins,set())
        self.assertEqual(status,'PASS',detail)
    def test_m2a_an_allowed_quota_terminal_does_not_support_missing(self):
        # Catcher for mutant M2a: missing + allowed quota terminal + probe not MISSING is FAIL missing_on_quota_frame.
        row,_=self.row(self.missing('is_error'),'FAIL',3,{'claude':claude_frames('quota')},claude_status='echo garbage')
        self.assertEqual(row['status'],'FAIL',row)
        self.assertIn('missing_on_quota_frame',row['detail'])
        self.assertNotIn('(f)',row['detail'])

class LoginStatusRules(unittest.TestCase):
    """scripts/product/live_login_status.py: the test side's rules (decision 6), on the recorded status outputs."""
    @classmethod
    def setUpClass(cls):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import live_login_status;cls.m=live_login_status
    def test_the_recorded_outputs_are_logged_in(self):
        fixtures=ROOT/'tests/fixtures/protocol'
        for rel in ('codex/0.166.0/auth-status.json','codex/0.171.0/auth-status.json'):
            r=json.loads((fixtures/rel).read_text())
            self.assertEqual(self.m.conclude('codex',r['exit_code'],r['output']+'\n','')[0],'LOGGED_IN',rel)
        r=json.loads((fixtures/'pi/1.6.1/auth-status.json').read_text())
        self.assertEqual(self.m.conclude('pi',r['exit_code'],json.dumps(r['result']),'')[0],'LOGGED_IN')
    def test_missing_unknown_and_claudes_synthetic_shape(self):
        c=self.m.conclude
        self.assertEqual(c('codex',1,'','Not logged in\n')[0],'MISSING')
        self.assertEqual(c('codex',1,'Logged in using ChatGPT\n','')[0],'UNKNOWN','LOGGED_IN needs exit 0')
        # Claude has no recorded auth-status.json (S2D-R-457): synthetic samples of its --json shape only.
        self.assertEqual(c('claude',0,'{"loggedIn": true, "authMethod": "x"}','')[0],'LOGGED_IN')
        self.assertEqual(c('claude',1,'warning\n{"loggedIn": false}','')[0],'MISSING')
        self.assertEqual(c('claude',0,'garbage','')[0],'UNKNOWN')
        self.assertEqual(c('pi',1,'{"status": "not_ready", "reason": "credentials_not_configured"}','')[0],'MISSING')
        self.assertEqual(c('pi',0,'{"status": "not_ready", "reason": "other"}','')[0],'UNKNOWN')
    def test_records_name_their_outputs_and_pi_without_a_provider_is_not_run(self):
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True);trace=d/'trace'
            for agent,text in (('codex','Logged in using ChatGPT'),('claude','{"loggedIn": false}'),('pi','{"status": "ready"}')):
                p=snap/'bin'/agent;p.write_text(f'#!/bin/sh\necho "$0 $*" >> {trace}\necho \'{text}\'\n');p.chmod(0o755)
            env={'PATH':'/usr/bin:/bin','HOME':str(d/'home'),'SECRET_VALUE':'never-written'}
            for agent,conclusion in (('codex','LOGGED_IN'),('claude','MISSING')):
                rec=self.m.record(agent,snap,d/'out',env)
                self.assertEqual(rec['conclusion'],conclusion)
                written=json.loads((d/'out/login-status'/f'{agent}.json').read_text())
                self.assertEqual(written['stdout_sha256'],hashlib.sha256((d/'out/login-status'/f'{agent}.stdout').read_bytes()).hexdigest())
                self.assertNotIn('never-written',json.dumps(written))
            rec=self.m.record('pi',snap,d/'out',env)
            self.assertEqual((rec['ran'],rec['conclusion']),(False,'UNKNOWN'))
            (d/'home/.pi/agent').mkdir(parents=True);(d/'home/.pi/agent/settings.json').write_text('{"defaultProvider": "anthropic"}')
            rec=self.m.record('pi',snap,d/'out',env)
            self.assertEqual((rec['ran'],rec['conclusion'],rec['argv'][2:]),(True,'LOGGED_IN',['check','--provider','anthropic','--json','--no-refresh']))
            self.assertEqual(rec['argv'][:2],[str(snap/'bin/pi'),'auth'])

    def test_pi_settings_keeps_only_default_provider_r109(self):
        # S2C-R-109: settings.json may hold other keys (the schema allows them, and a legacy apiKeys migration still
        # reads that key). Only defaultProvider's value may reach an argv, a record or a written file.
        secret='sk-live-should-not-leak-9f3a'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            pi=snap/'bin'/'pi'
            pi.write_text('#!/bin/sh\necho \'{"status": "ready"}\'\n');pi.chmod(0o755)
            home=d/'home';agent=home/'.pi'/'agent';agent.mkdir(parents=True)
            (agent/'settings.json').write_text(json.dumps({
                'defaultProvider':'anthropic','apiKeys':{'anthropic':secret},'trackingId':secret,
                'httpProxy':'http://user:'+secret+'@proxy.example'}))
            env={'PATH':'/usr/bin:/bin','HOME':str(home)}
            rec=self.m.record('pi',snap,d/'out',env)
            self.assertEqual(rec['argv'][4],'anthropic')
            blob=json.dumps(rec)
            for path in (d/'out'/'login-status').iterdir():
                blob+='\n'+path.read_text(encoding='utf-8',errors='replace')
            self.assertNotIn(secret,blob)

    def test_live_pii_1_redacts_identity_and_records_both_digests(self):
        # LIVE-PII-1 (T11S2D5-R-101, LIVEPII-R-100..R-102): raw status stdout/stderr never reach disk.
        # claude/pi keep documented key names; every other key name and every string value becomes the
        # same number of '*'. Top-level status/reason keep only a documented code. codex replaces each
        # whitespace-delimited run that contains '@' (the surrounding parentheses included). Key order
        # is kept, conclusions stay equal to conclude() on the raw outputs, and the record stores both
        # digests plus redacted=True.
        claude_email='alice.probe@example.invalid'
        claude_org='Example Synthetic Org Ltd'
        codex_email='bob.probe@example.invalid'
        pi_email='carol.probe@example.invalid'
        pi_provider='synthetic-provider'
        claude_raw=json.dumps({
            'loggedIn':True,'authMethod':'claude.ai','email':claude_email,
            'orgName':claude_org,'nested':{'status':claude_org},
        })+'\n'
        codex_raw=f'Logged in using ChatGPT ({codex_email})\n'
        pi_raw=json.dumps({'status':'ready','provider':pi_provider,'account':pi_email})+'\n'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            home=d/'home';agent_dir=home/'.pi'/'agent';agent_dir.mkdir(parents=True)
            (agent_dir/'settings.json').write_text(json.dumps({'defaultProvider':pi_provider}))
            for agent,out_text in (('claude',claude_raw),('codex',codex_raw),('pi',pi_raw)):
                p=snap/'bin'/agent
                p.write_text(f'#!/bin/sh\nprintf %s {shlex.quote(out_text)}\n')
                p.chmod(0o755)
            env={'PATH':'/usr/bin:/bin','HOME':str(home)}
            raw_by_agent={'claude':claude_raw.encode('utf-8'),'codex':codex_raw.encode('utf-8'),'pi':pi_raw.encode('utf-8')}
            recs={a:self.m.record(a,snap,d/'out',env) for a in ('claude','codex','pi')}
            for path in sorted((d/'out').rglob('*')):
                if path.is_file():
                    data=path.read_bytes()
                    for secret in (claude_email,claude_org,codex_email,pi_email):
                        self.assertNotIn(secret.encode('utf-8'),data,f'{path.name} leaked {secret!r}')
            for agent in ('claude','codex','pi'):
                want=self.m.conclude(agent,0,raw_by_agent[agent].decode('utf-8'),'')
                self.assertEqual((recs[agent]['conclusion'],recs[agent]['rule']),want,agent)
                written=json.loads((d/'out/login-status'/f'{agent}.json').read_text(encoding='utf-8'))
                out_bytes=(d/'out/login-status'/f'{agent}.stdout').read_bytes()
                err_bytes=(d/'out/login-status'/f'{agent}.stderr').read_bytes()
                self.assertIs(written.get('redacted'),True,agent)
                self.assertEqual(written['stdout_sha256'],hashlib.sha256(out_bytes).hexdigest(),agent)
                self.assertEqual(written['stderr_sha256'],hashlib.sha256(err_bytes).hexdigest(),agent)
                self.assertEqual(written.get('raw_stdout_sha256'),hashlib.sha256(raw_by_agent[agent]).hexdigest(),agent)
                self.assertEqual(written.get('raw_stderr_sha256'),hashlib.sha256(b'').hexdigest(),agent)
                self.assertNotEqual(written['stdout_sha256'],written['raw_stdout_sha256'],agent)
            claude_written=json.loads((d/'out/login-status/claude.stdout').read_text(encoding='utf-8'))
            email_key,org_key,nested_key='*'*len('email'),'*'*len('orgName'),'*'*len('nested')
            self.assertEqual(list(claude_written.keys()),['loggedIn','authMethod',email_key,org_key,nested_key])
            self.assertIs(claude_written['loggedIn'],True)
            self.assertEqual(claude_written['authMethod'],'*'*len('claude.ai'))
            self.assertEqual(claude_written[email_key],'*'*len(claude_email))
            self.assertEqual(claude_written[org_key],'*'*len(claude_org))
            self.assertEqual(list(claude_written[nested_key]),['status'])
            self.assertEqual(claude_written[nested_key]['status'],'*'*len(claude_org))
            codex_token=f'({codex_email})'
            self.assertEqual((d/'out/login-status/codex.stdout').read_text(encoding='utf-8'),
                             f'Logged in using ChatGPT {"*"*len(codex_token)}\n')
            pi_written=json.loads((d/'out/login-status/pi.stdout').read_text(encoding='utf-8'))
            account_key='*'*len('account')
            self.assertEqual(list(pi_written.keys()),['status','provider',account_key])
            self.assertEqual(pi_written['status'],'ready')
            self.assertEqual(pi_written['provider'],'*'*len(pi_provider))
            self.assertEqual(pi_written[account_key],'*'*len(pi_email))

    def test_live_pii_1_masks_stderr_emails_and_prefixed_json(self):
        # LIVE-PII-1: outside a decoded JSON value every non-whitespace character is masked, a codex
        # stderr e-mail run is masked, and an unknown reason value is starred in full. A not-run pi
        # record still carries redacted=True and empty raw digests.
        dave_err='dave.stderr@example.invalid'
        eve_prefix='eve.prefix@example.invalid'
        frank_err='frank.stderr@example.invalid'
        grace_pi='grace.pi@example.invalid'
        heidi_err='heidi.stderr@example.invalid'
        ivan_reason='ivan.reason@example.invalid'
        prefixed_org='Prefixed Synthetic Org'
        cases={
            'codex':(0,'Logged in using ChatGPT\n',f'notice: signed in as {dave_err}\n'),
            'claude':(1,f'warn for {eve_prefix}\n'+json.dumps({'loggedIn':False,'orgName':prefixed_org})+'\n',
                      f'err: {frank_err}\n'),
            'pi':(1,json.dumps({'status':'not_ready','reason':'credentials_not_configured','email':grace_pi})+'\n',
                  f'pi stderr: {heidi_err}\n'),
        }
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            home=d/'home';agent_dir=home/'.pi'/'agent';agent_dir.mkdir(parents=True)
            (agent_dir/'settings.json').write_text(json.dumps({'defaultProvider':'synthetic-provider'}))
            for agent,(rc,out_t,err_t) in cases.items():
                p=snap/'bin'/agent
                p.write_text(f'#!/bin/sh\nprintf %s {shlex.quote(out_t)}\nprintf %s {shlex.quote(err_t)} >&2\nexit {rc}\n')
                p.chmod(0o755)
            env={'PATH':'/usr/bin:/bin','HOME':str(home)}
            recs={a:self.m.record(a,snap,d/'out',env) for a in cases}
            secrets=(dave_err,eve_prefix,frank_err,grace_pi,heidi_err,prefixed_org)
            for path in sorted((d/'out').rglob('*')):
                if path.is_file():
                    data=path.read_bytes()
                    for secret in secrets:
                        self.assertNotIn(secret.encode('utf-8'),data,f'{path.name} leaked {secret!r}')
            self.assertEqual((recs['codex']['conclusion'],recs['claude']['conclusion'],recs['pi']['conclusion']),
                             ('LOGGED_IN','MISSING','MISSING'))
            for agent,(_,out_t,err_t) in cases.items():
                written=json.loads((d/'out/login-status'/f'{agent}.json').read_text(encoding='utf-8'))
                err_bytes=(d/'out/login-status'/f'{agent}.stderr').read_bytes()
                self.assertIs(written.get('redacted'),True,agent)
                self.assertEqual(written['stderr_sha256'],hashlib.sha256(err_bytes).hexdigest(),agent)
                self.assertEqual(written.get('raw_stderr_sha256'),hashlib.sha256(err_t.encode('utf-8')).hexdigest(),agent)
                self.assertNotEqual(written['stderr_sha256'],written['raw_stderr_sha256'],agent)
            self.assertEqual((d/'out/login-status/codex.stderr').read_text(encoding='utf-8'),
                             f'notice: signed in as {"*"*len(dave_err)}\n')
            self.assertEqual((d/'out/login-status/claude.stderr').read_text(encoding='utf-8'),
                             '*'*len('err:')+' '+'*'*len(frank_err)+'\n')
            self.assertEqual((d/'out/login-status/pi.stderr').read_text(encoding='utf-8'),
                             '*'*len('pi')+' '+'*'*len('stderr:')+' '+'*'*len(heidi_err)+'\n')
            claude_out=(d/'out/login-status/claude.stdout').read_text(encoding='utf-8')
            prefix='*'*len('warn')+' '+'*'*len('for')+' '+'*'*len(eve_prefix)+'\n'
            self.assertTrue(claude_out.startswith(prefix),claude_out)
            self.assertEqual(json.loads(claude_out[claude_out.find('{'):]),
                             {'loggedIn':False,'*'*len('orgName'):'*'*len(prefixed_org)})
            self.assertEqual(json.loads((d/'out/login-status/pi.stdout').read_text(encoding='utf-8')),
                             {'status':'not_ready','reason':'credentials_not_configured','*'*len('email'):'*'*len(grace_pi)})
            # An unknown reason value is starred in full, newline included (LIVEPII-R-101, review R12).
            pi_bin=snap/'bin'/'pi'
            reason_raw=json.dumps({'status':'not_ready','reason':f'line1\n{ivan_reason}'})+'\n'
            pi_bin.write_text(f'#!/bin/sh\nprintf %s {shlex.quote(reason_raw)}\nexit 1\n')
            pi_bin.chmod(0o755)
            self.m.record('pi',snap,d/'out2',env)
            out2_bytes=(d/'out2/login-status/pi.stdout').read_bytes()
            self.assertNotIn(ivan_reason.encode('utf-8'),out2_bytes)
            self.assertEqual(json.loads(out2_bytes.decode('utf-8')),
                             {'status':'not_ready','reason':'*'*len('line1\n'+ivan_reason)})
            # Not-run pi record keeps the R3 fields cleanly.
            not_run=self.m.record('pi',snap,d/'out3',{'PATH':'/usr/bin:/bin','HOME':str(d/'empty-home')})
            self.assertEqual((not_run['ran'],not_run.get('redacted'),not_run.get('raw_stdout_sha256'),not_run.get('raw_stderr_sha256')),
                             (False,True,None,None))

    def test_live_pii_1_conclusion_comes_from_raw_not_redacted(self):
        # LIVE-PII-1 (R1, DEV-M3): conclusion and rule come from the raw bytes in memory. A claude
        # object that carries a number is written with those digits masked and unquoted, so the audit
        # copy is not JSON and conclude() on it is UNKNOWN, while record() on raw loggedIn with exit 0
        # is LOGGED_IN. Nothing parses the audit copy as JSON (login.rs:49-61 hashes it).
        raw_email='judy.raw@example.invalid'
        number='9081726354'
        raw_out=json.dumps({'loggedIn':True,'email':raw_email,'n':int(number)})+'\n'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            claude=snap/'bin'/'claude'
            claude.write_text(f'#!/bin/sh\nprintf %s {shlex.quote(raw_out)}\n')
            claude.chmod(0o755)
            env={'PATH':'/usr/bin:/bin','HOME':str(d/'home')}
            rec=self.m.record('claude',snap,d/'out',env)
            written_out=(d/'out/login-status/claude.stdout').read_bytes()
            self.assertNotIn(raw_email.encode('utf-8'),written_out)
            self.assertNotIn(number.encode('utf-8'),written_out)
            self.assertEqual(self.m.conclude('claude',0,written_out.decode('utf-8'),'')[0],'UNKNOWN')
            self.assertEqual(rec['conclusion'],'LOGGED_IN')
            self.assertEqual(rec['rule'],'claude: stdout JSON loggedIn true and exit 0')
            self.assertIs(rec.get('redacted'),True)
            self.assertEqual(rec['stdout_sha256'],hashlib.sha256(written_out).hexdigest())
            self.assertEqual(rec.get('raw_stdout_sha256'),hashlib.sha256(raw_out.encode('utf-8')).hexdigest())
            self.assertNotEqual(rec['stdout_sha256'],rec['raw_stdout_sha256'])

    def _written(self, root):
        hits=[]
        for path in sorted(Path(root).rglob('*')):
            if path.is_file():
                hits.append((path,path.read_bytes()))
        return hits

    def _leaks(self, root, needles, suffixes=None):
        found=[]
        for path,data in self._written(root):
            if suffixes is not None and not path.name.endswith(suffixes):
                continue
            for needle in needles:
                raw=needle if isinstance(needle,bytes) else needle.encode('utf-8')
                if raw in data:
                    found.append(f'{path.name}:{needle!r}')
        return found

    def _agent(self, snap, agent, text, rc=0, err=''):
        p=snap/'bin'/agent
        p.write_text(f'#!/bin/sh\nprintf %s {shlex.quote(text)}\nprintf %s {shlex.quote(err)} >&2\nexit {rc}\n')
        p.chmod(0o755)

    def test_live_pii_1_r100_every_output_shape_is_identity_free(self):
        # LIVEPII-R-100: a claude/pi status that is not one JSON value (hint after the object, two objects,
        # a prefix that itself contains '{', a truncated object) must not land the org name in any written
        # file, and redacted stays true only once that holds. On db6175d1 the parse fails closed onto the
        # e-mail mask, the org name is written, and the record still says redacted true.
        org='Invented Org Omega'
        body={'loggedIn':False,'orgName':org}
        shapes={
            'hint':json.dumps({'loggedIn':True,'orgName':org})+f'\nHint: welcome to {org}\n',
            'two':json.dumps(body)+f' garbage {org} '+json.dumps({'note':org})+'\n',
            'prefix':'{not-json '+org+'}\n'+json.dumps(body)+'\n',
            'truncated':'{"loggedIn": true, "orgName": "'+org,
        }
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            env={'PATH':'/usr/bin:/bin','HOME':str(d/'home')}
            for shape,text in shapes.items():
                self._agent(snap,'claude',text)
                rec=self.m.record('claude',snap,d/shape,env)
                leaks=self._leaks(d/shape,[org])
                if leaks or rec.get('redacted') is not True:
                    self.fail(f'{shape}: redacted={rec.get("redacted")!r} but identity reached a written file: {leaks}')
                out=(d/shape/'login-status/claude.stdout').read_text(encoding='utf-8')
                if shape=='truncated':
                    self.assertNotIn('loggedIn',out,shape)
                    self.assertNotIn('{',out,shape)
                else:
                    self.assertIn('loggedIn',out,shape)
                    self.assertNotIn('Hint',out)
                    self.assertNotIn('garbage',out)
                    self.assertNotIn('not-json',out)

    def test_live_pii_1_r101_unknown_keys_numbers_and_unlisted_values(self):
        # LIVEPII-R-101: key names outside the documented set are masked (same length); status/reason keep a
        # value only when it is one of the documented non-identifying codes; every digit is masked. The copy is
        # audit-only: public_streams_live/login.rs:49-61 hashes the files, driver.rs:601-608 and
        # adapter-live.sh:265-266 copy them, adapter_live.py:654 reads only login-status/<agent>.json.
        # Documented keys: loggedIn, authMethod (doctor/tests.rs:50, ADR-015.md:30); status, reason, provider
        # (ADR-015.md:32, doctor/tests.rs:70-91). Documented values: status ready/not_ready/invalid
        # (ADR-015.md:32, tests/fixtures/protocol/record.py:1755); reason credentials_not_configured
        # (ADR-015.md:32) and provider_not_found (doctor/tests.rs:91).
        org_key='InventedOrgKey'
        org_status='Invented Org Status'
        org_reason='Invented Org Reason'
        number='9081726354'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            home=d/'home';agent=home/'.pi'/'agent';agent.mkdir(parents=True)
            (agent/'settings.json').write_text('{"defaultProvider": "synthetic-provider"}')
            env={'PATH':'/usr/bin:/bin','HOME':str(home)}
            risky=json.dumps({
                'loggedIn':True,org_key:'kept-if-the-name-leaks','orgId':int(number),
                'status':org_status,'reason':org_reason,'nested':{'status':'ready'},
            })+'\n'
            self._agent(snap,'claude',risky)
            rec=self.m.record('claude',snap,d/'risky',env)
            leaks=self._leaks(d/'risky',[org_key,org_status,org_reason,'orgId'])
            leaks+=self._leaks(d/'risky',[number],suffixes=('.stdout','.stderr'))
            if leaks:
                self.fail(f'redacted={rec.get("redacted")!r} kept an identity-bearing key, value or digit: {leaks}')
            risky_out=(d/'risky/login-status/claude.stdout').read_text(encoding='utf-8')
            self.assertIn('true',risky_out)
            self.assertNotIn('ready',risky_out,'a nested status code is not the top-level allowlist')
            self.assertIs(rec.get('redacted'),True)
            known=json.dumps({'status':'not_ready','reason':'credentials_not_configured','provider':'synthetic-provider'})+'\n'
            self._agent(snap,'pi',known,rc=1)
            self.m.record('pi',snap,d/'known',env)
            parsed=json.loads((d/'known/login-status/pi.stdout').read_text(encoding='utf-8'))
            self.assertEqual(parsed['status'],'not_ready')
            self.assertEqual(parsed['reason'],'credentials_not_configured')
            self.assertEqual(parsed['provider'],'*'*len('synthetic-provider'))
            other=json.dumps({'status':'invalid','reason':'provider_not_found'})+'\n'
            self._agent(snap,'pi',other,rc=2)
            self.m.record('pi',snap,d/'other',env)
            parsed=json.loads((d/'other/login-status/pi.stdout').read_text(encoding='utf-8'))
            self.assertEqual((parsed['status'],parsed['reason']),('invalid','provider_not_found'))
            auth=json.dumps({'loggedIn':True,'authMethod':'claude.ai'})+'\n'
            self._agent(snap,'claude',auth)
            self.m.record('claude',snap,d/'auth',env)
            parsed=json.loads((d/'auth/login-status/claude.stdout').read_text(encoding='utf-8'))
            self.assertIs(parsed['loggedIn'],True)
            self.assertEqual(list(parsed),[ 'loggedIn','authMethod'])
            self.assertEqual(parsed['authMethod'],'*'*len('claude.ai'))

    def test_live_pii_1_r102_at_sign_masks_the_whole_run(self):
        # LIVEPII-R-102: every whitespace-delimited run that contains '@' is replaced by the same number of
        # '*', in codex plain text as well as anywhere else. The old local-part class left `o'`, a non-ASCII
        # local part, a quoted local part and an IP domain on disk.
        pieces=['note',"o'brien@omega.invalid",'jörg@sigma.invalid','"user"@tau.invalid','user@10.9.8.7','end']
        raw=' '.join(pieces)+'\n'
        want=' '.join(p if '@' not in p else '*'*len(p) for p in pieces)+'\n'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            self._agent(snap,'codex',raw)
            env={'PATH':'/usr/bin:/bin','HOME':str(d/'home')}
            rec=self.m.record('codex',snap,d/'out',env)
            got=(d/'out/login-status/codex.stdout').read_text(encoding='utf-8')
            self.assertEqual(got,want)
            self.assertNotIn("o'",got)
            self.assertNotIn('ö',got)
            self.assertNotIn('10.9.8.7',got)
            self.assertNotIn('tau.invalid',got)
            self.assertIs(rec.get('redacted'),True)
            self.assertIn('note',got)
            self.assertIn('end',got)

    def test_live_pii_1_r104_encoding_and_later_agents(self):
        # LIVEPII-R-104: a lone surrogate in an allowlisted string must not raise while the copy is written
        # (backslashreplace), and one agent's unexpected failure writes that agent's UNKNOWN record with a
        # fixed reason and does not stop the other agents. On db6175d1 the kept status value still holds the
        # surrogate, encode('utf-8') raises, and main() never reaches codex or pi.
        org='Invented Org Delta'
        secret='Invented Org From Exception'
        payload='{"loggedIn": true, "status": "\\ud800", "orgName": "'+org+'"}\n'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            home=d/'home';agent=home/'.pi'/'agent';agent.mkdir(parents=True)
            (agent/'settings.json').write_text('{"defaultProvider": "synthetic-provider"}')
            self._agent(snap,'claude',payload)
            self._agent(snap,'codex','Logged in using ChatGPT\n')
            self._agent(snap,'pi','{"status": "ready"}\n')
            saved={k:os.environ.get(k) for k in ('HOME','PATH','PI_CODING_AGENT_DIR')}
            os.environ['HOME']=str(home)
            os.environ['PATH']='/usr/bin:/bin'
            os.environ.pop('PI_CODING_AGENT_DIR',None)
            try:
                try:
                    rc=self.m.main(['--snapshot',str(snap),'--out',str(d/'out')])
                except UnicodeEncodeError:
                    self.fail('encoding raised UnicodeEncodeError; later agents are not recorded')
                except Exception as exc:
                    self.fail(f'record loop raised {type(exc).__name__}')
                self.assertEqual(rc,0)
                claude=json.loads((d/'out/login-status/claude.json').read_text(encoding='utf-8'))
                text=(d/'out/login-status/claude.stdout').read_text(encoding='utf-8')
                self.assertIs(claude.get('redacted'),True)
                self.assertEqual(claude['conclusion'],'LOGGED_IN')
                self.assertNotIn(org,text)
                self.assertNotIn('\ud800',text)
                self.assertIn('true',text)
                self.assertEqual(json.loads((d/'out/login-status/codex.json').read_text(encoding='utf-8'))['conclusion'],'LOGGED_IN')
                self.assertEqual(json.loads((d/'out/login-status/pi.json').read_text(encoding='utf-8'))['conclusion'],'LOGGED_IN')
                real=self.m.redact_text
                def boom(*_a,**_k):
                    raise RuntimeError(secret)
                self.m.redact_text=boom
                try:
                    rc=self.m.main(['--snapshot',str(snap),'--out',str(d/'out2')])
                finally:
                    self.m.redact_text=real
                self.assertEqual(rc,0)
                for name in ('claude','codex','pi'):
                    rec=json.loads((d/'out2/login-status'/f'{name}.json').read_text(encoding='utf-8'))
                    self.assertEqual(rec['conclusion'],'UNKNOWN',name)
                    self.assertEqual(rec['rule'],'redaction failed',name)
                    self.assertIs(rec['redacted'],False,name)
                self.assertEqual(self._leaks(d/'out2',[secret,org]),[])
            finally:
                for k,v in saved.items():
                    if v is None:os.environ.pop(k,None)
                    else:os.environ[k]=v

    def test_live_pii_1_r105_array_values_are_redacted(self):
        # Kills the mutant that returns a list unchanged (review R1).
        org='Invented Org Array'
        raw=json.dumps({'loggedIn':True,'groups':[org,{'name':org}]})+'\n'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            self._agent(snap,'claude',raw)
            self.m.record('claude',snap,d/'out',{'PATH':'/usr/bin:/bin','HOME':str(d/'home')})
            self.assertEqual(self._leaks(d/'out',[org]),[])

    def test_live_pii_1_r105_key_name_email_is_masked(self):
        # Kills the mutant that keeps a key name unchanged (review R2).
        email='someone@example.invalid'
        raw=json.dumps({email:'ok','loggedIn':True})+'\n'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            self._agent(snap,'claude',raw)
            self.m.record('claude',snap,d/'out',{'PATH':'/usr/bin:/bin','HOME':str(d/'home')})
            self.assertEqual(self._leaks(d/'out',[email]),[])

    def test_live_pii_1_r105_org_id_value_is_not_allowlisted(self):
        # Kills the mutant that adds orgId (and accountUuid) to the value allowlist (review R5).
        org_id='SyntheticOrgIdValue'
        account='SyntheticAccountUuid'
        raw=json.dumps({'loggedIn':True,'orgId':org_id,'accountUuid':account})+'\n'
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            self._agent(snap,'claude',raw)
            self.m.record('claude',snap,d/'out',{'PATH':'/usr/bin:/bin','HOME':str(d/'home')})
            self.assertEqual(self._leaks(d/'out',[org_id,account]),[])

    def test_live_pii_1_r105_no_write_holds_the_raw_identity(self):
        # Kills the mutant that write_bytes the raw stdout and then overwrites it (review R8).
        # Every write through Path.open is recorded; none may hold the identity.
        email='rita.raw@example.invalid'
        raw=json.dumps({'loggedIn':False,'email':email})+'\n'
        writes=[]
        orig=Path.open
        def wrapped(self, mode='r', *args, **kwargs):
            fh=orig(self, mode, *args, **kwargs)
            if 'w' in mode:
                raw_write=fh.write
                def logged(data, raw_write=raw_write):
                    writes.append(data.encode('utf-8','backslashreplace') if isinstance(data,str) else bytes(data))
                    return raw_write(data)
                fh.write=logged
            return fh
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            self._agent(snap,'claude',raw)
            Path.open=wrapped
            try:
                self.m.record('claude',snap,d/'out',{'PATH':'/usr/bin:/bin','HOME':str(d/'home')})
            finally:
                Path.open=orig
            self.assertTrue(writes)
            self.assertTrue(all(email.encode('utf-8') not in blob for blob in writes))
            self.assertEqual(self._leaks(d/'out',[email]),[])

    def test_live_pii_1_r105_timeout_branch_does_not_write_raw(self):
        # Kills the mutant that writes the raw stdout when the status command times out (review R10).
        org='Invented Org Timeout'
        raw=(json.dumps({'loggedIn':False,'orgName':org})+'\n').encode('utf-8')
        def raise_timeout(*_a,**_k):
            raise subprocess.TimeoutExpired(cmd='claude',timeout=60,output=raw,stderr=b'')
        orig=self.m.subprocess.run
        self.m.subprocess.run=raise_timeout
        try:
            with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
                d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
                self._agent(snap,'claude','unused\n')
                rec=self.m.record('claude',snap,d/'out',{'PATH':'/usr/bin:/bin','HOME':str(d/'home')})
                self.assertIs(rec['exit_code'],None)
                self.assertEqual(rec['raw_stdout_sha256'],hashlib.sha256(raw).hexdigest())
                self.assertEqual(self._leaks(d/'out',[org]),[])
                self.assertIs(rec.get('redacted'),True)
        finally:
            self.m.subprocess.run=orig

    def test_live_pii_1_r105_raw_digest_is_over_raw_bytes(self):
        # Kills the mutant that hashes the decoded text re-encoded as UTF-8 (review R11).
        email='someone@example.invalid'
        raw=b'\xff'+email.encode('ascii')
        with tempfile.TemporaryDirectory(prefix='hoh-login-status-') as d:
            d=Path(d);snap=d/'snap';(snap/'bin').mkdir(parents=True)
            script="#!/bin/sh\nprintf '\\377%s' "+shlex.quote(email)+"\n"
            p=snap/'bin'/'codex'
            p.write_text(script);p.chmod(0o755)
            rec=self.m.record('codex',snap,d/'out',{'PATH':'/usr/bin:/bin','HOME':str(d/'home')})
            reencoded=raw.decode('utf-8','replace').encode('utf-8')
            self.assertNotEqual(raw,reencoded)
            self.assertEqual(rec['raw_stdout_sha256'],hashlib.sha256(raw).hexdigest())
            self.assertNotEqual(rec['raw_stdout_sha256'],hashlib.sha256(reencoded).hexdigest())
            self.assertEqual(self._leaks(d/'out',[email]),[])

class LiveFaultsTable(unittest.TestCase):
    """scripts/product/live_faults.py and the driver's faults.rs give every cited recording the same label (decision 6)."""
    @classmethod
    def setUpClass(cls):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import live_faults;cls.m=live_faults
        cls.rust=(ROOT/'crates/hoh-app/tests/public_streams_live/faults.rs').read_text()
    FAMILY={'CL':'claude','CA':'codex-app-server','CE':'codex-exec','PI':'pi'}
    def test_the_adapter_tests_copy_is_the_drivers_file(self):
        # hoh-agents replays the cited recordings with a copy (no #[path]): it must be the driver's table byte for byte.
        self.assertEqual((ROOT/'crates/hoh-agents/tests/faults/mod.rs').read_bytes(),self.rust.encode())
    def test_every_cited_positive_line_has_its_rows_label(self):
        # rustfmt may break a call over lines: whitespace-tolerant.
        cited=re.findall(r'cited\(\s*(CL|CA|CE|PI),\s*"([^"]+)",\s*OUT,\s*(\d+),\s*Tag::(\w+),?\s*\)',self.rust)
        self.assertGreaterEqual(len(cited),37)
        for fam,case,line,tag in cited:
            frames=self.m.frames_of((ROOT/'tests/fixtures/protocol/_provider-faults'/case/'stdout.jsonl').read_text())
            got=self.m.rule_of(self.FAMILY[fam],frames,int(line)-1)
            self.assertEqual(got and got[1],tag.lower(),f'{case}:{line}')
    def test_every_cited_negative_line_matches_nothing(self):
        negative=re.findall(r'\(\s*(CL|CA|CE|PI),\s*"([^"]+)",\s*&\[([\d,\s]+)\],?\s*\)',self.rust)
        self.assertGreaterEqual(len(negative),10)
        for fam,case,lines in negative:
            frames=self.m.frames_of((ROOT/'tests/fixtures/protocol'/case/'stdout.jsonl').read_text())
            for line in (int(n) for n in lines.split(',') if n.strip()):
                self.assertIsNone(self.m.rule_of(self.FAMILY[fam],frames,line-1),f'{case}:{line}')
    def test_unrecorded_codex_shapes_and_the_allowed_table(self):
        error=lambda info:[{'method':'error','params':{'willRetry':False,'error':{'codexErrorInfo':info}}}]
        for info in ('unauthorized','rateLimitExceeded',{'responseTooManyFailedAttempts':{'httpStatusCode':503}}):
            self.assertIsNone(self.m.rule_of('codex-app-server',error(info),0),info)
        too_many=(self.m.CODEX_TOO_MANY_429,'quota')
        self.assertTrue(self.m.allowed('codex-app-server',too_many,'turn failed'))
        self.assertFalse(self.m.allowed('codex-app-server',('codex.app.usageLimitExceeded','quota'),'turn failed'))
        self.assertTrue(self.m.allowed('pi',('pi.agent_end.429','quota'),None,'CANCELLED'))
        self.assertFalse(self.m.allowed('claude',('claude.result.429','quota'),None,'SETTLED'))

if __name__=='__main__':unittest.main()
