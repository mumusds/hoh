"""Provider-fault fixtures (M2T07R-256, REQ-042): the fake provider, the sealed-namespace entry, the case validators and
the committed recordings under tests/fixtures/protocol/_provider-faults."""
import copy,errno,importlib.util,json,os,shutil,sys,tempfile,unittest,urllib.error,urllib.request
from pathlib import Path
from unittest.mock import patch
from helpers import ROOT
from test_record import FakeChildren,good_report,pi_install

spec=importlib.util.spec_from_file_location('record_faults',ROOT/'tests/fixtures/protocol/record_faults.py')
faults=importlib.util.module_from_spec(spec);spec.loader.exec_module(faults)
FAULTS=ROOT/'tests/fixtures/protocol/_provider-faults'

def load(agent:str,case:str,version:str='*'):
    d=next(FAULTS.glob(f'{agent}/{version}/{case}'))
    return faults.record.frames((d/'stdout.jsonl').read_bytes()),json.loads((d/'meta.json').read_text()),faults.record.sent_messages((d/'stdin.txt').read_bytes())

def check(agent,case,fs,meta,sent=()):
    return faults.VALIDATORS[(agent,case)](fs,meta.get('exit_code'),meta,list(sent),{})

class Recordings(unittest.TestCase):
    def test_every_declared_case_is_committed_and_valid(self):
        # Every version directory's cases, each judged (an agent may keep an older version with fewer cases).
        recorded={(m.parts[-4],m.parts[-3],m.parts[-2]) for m in FAULTS.glob('*/*/*/meta.json')}
        committed={(agent,case) for agent,_,case in recorded}
        self.assertEqual(committed,set(faults.VALIDATORS))
        for agent,version,case in sorted(recorded):
            with self.subTest(case=f'{agent}/{version}/{case}'):
                fs,meta,sent=load(agent,case,version)
                self.assertEqual(meta['mode'],'fake-provider')
                self.assertTrue(meta['valid'])
                self.assertEqual(check(agent,case,fs,meta,sent),[])
    def test_every_version_directory_states_its_sealed_namespace(self):
        versions=sorted(p for p in FAULTS.glob('*/*') if p.is_dir())
        self.assertEqual({p.parent.name for p in versions},{'claude','codex','pi'})
        for v in versions:
            prov=json.loads((v/'provenance.json').read_text())
            self.assertEqual(prov['cli_version'],v.name)
            self.assertEqual(prov['namespace']['interfaces'],['lo'])
            self.assertEqual(prov['namespace']['route_out'],'ENETUNREACH')
    def test_the_live_recorder_and_the_manifest_never_see_them(self):
        # The live recorder's cases are <agent>/<version>/<case>; the manifest skips directories starting with '_'.
        live=ROOT/'tests/fixtures/protocol'
        self.assertFalse([m for m in live.glob('*/*/*/meta.json') if m.parts[-4].startswith('_')])
        manifest=json.loads((live/'compat-manifest.json').read_text())
        self.assertFalse([a for a in manifest['agents'] if a.startswith('_')])

class Validators(unittest.TestCase):
    def test_a_usage_limit_needs_its_reset_on_the_event_and_the_error(self):
        fs,meta,sent=load('claude','fault-usage-limit')
        bare=[{k:v for k,v in f.items() if k!='api_error_params'} for f in fs]
        self.assertTrue(any('api_error_params' in p for p in check('claude','fault-usage-limit',bare,meta,sent)))
        allowed=[f|{'rate_limit_info':f['rate_limit_info']|{'status':'allowed'}} if f.get('type')=='rate_limit_event' else f for f in fs]
        self.assertTrue(any('rate_limit_event' in p for p in check('claude','fault-usage-limit',allowed,meta,sent)))
    def test_a_long_retry_after_must_not_be_retried_by_claude(self):
        fs,meta,sent=load('claude','fault-429-retry-after-long')
        retry={'type':'system','subtype':'api_retry','attempt':1,'max_retries':10,'retry_delay_ms':120000,'error_status':429,'error':'rate_limit'}
        self.assertTrue(any('retried' in p for p in check('claude','fault-429-retry-after-long',[fs[0],retry,*fs[1:]],meta,sent)))
    def test_a_short_retry_after_is_waited_by_claude_itself(self):
        fs,meta,sent=load('claude','fault-429-retry-after-short')
        quick=[f|{'retry_delay_ms':500} if f.get('subtype')=='api_retry' else f for f in fs]
        self.assertTrue(any('Retry-After' in p for p in check('claude','fault-429-retry-after-short',quick,meta,sent)))
    def test_a_codex_usage_limit_needs_the_exhausted_window(self):
        fs,meta,sent=load('codex','app-server-fault-usage-limit')
        none=[f for f in fs if f.get('method')!='account/rateLimits/updated']
        self.assertTrue(any('account/rateLimits/updated' in p for p in check('codex','app-server-fault-usage-limit',none,meta,sent)))
    def test_exec_carries_nothing_structured(self):
        fs,meta,sent=load('codex','exec-fault-usage-limit')
        typed=[f|{'error':f['error']|{'resets_at':1}} if f.get('type')=='turn.failed' else f for f in fs]
        self.assertTrue(any('structured' in p for p in check('codex','exec-fault-usage-limit',typed,meta,sent)))
    def test_pi_waits_its_own_backoff_not_the_retry_after(self):
        fs,meta,sent=load('pi','rpc-fault-429-retry-after')
        server=[f|{'delayMs':3000} if f.get('type')=='auto_retry_start' else f for f in fs]
        self.assertTrue(any('delayMs' in p for p in check('pi','rpc-fault-429-retry-after',server,meta,sent)))
    def test_pi_in_turn_errors_need_their_settled_end(self):
        # PI16-01, PI16-B1: each recorded in-turn error of every pi version whose agent_settled HoH trusts (1.5.0 and
        # 1.6.0) ends with one agent_settled, not aborted, as its last frame.
        cases=('rpc-fault-429-retry-after','rpc-fault-503-retry-after','rpc-fault-usage-limit','rpc-fault-billing-no-retry')
        for version,case in [(v,c) for v in ('1.5.0','1.6.0') for c in cases]:
            with self.subTest(version=version,case=case):
                fs,meta,sent=load('pi',case,version)
                self.assertEqual(check('pi',case,fs,meta,sent),[])
                unsettled=[f for f in fs if f.get('type')!='agent_settled']
                self.assertTrue(any('no agent_settled' in p for p in check('pi',case,unsettled,meta,sent)))
                early=[*unsettled[:-1],fs[-1],unsettled[-1]]
                self.assertTrue(any('last frame' in p for p in check('pi',case,early,meta,sent)))
                aborted=[f|{'aborted':True} if f.get('type')=='agent_settled' else f for f in fs]
                self.assertTrue(any('agent_settled' in p for p in check('pi',case,aborted,meta,sent)))
    def test_a_pi_billing_error_is_not_retried(self):
        retry={'type':'auto_retry_start','attempt':1,'maxAttempts':3,'delayMs':2000,'errorMessage':'400'}
        for version in ('1.5.0','1.6.0'):
            with self.subTest(version=version):
                fs,meta,sent=load('pi','rpc-fault-billing-no-retry',version)
                self.assertTrue(any('retried' in p for p in check('pi','rpc-fault-billing-no-retry',[*fs[:-1],retry,fs[-1]],meta,sent)))
    def test_a_request_log_that_does_not_match_fails(self):
        fs,meta,sent=load('codex','app-server-fault-429-retry-after')
        other=copy.deepcopy(meta);other['provider']['requests']=other['provider']['requests'][:1]
        self.assertTrue(check('codex','app-server-fault-429-retry-after',fs,other,sent))
    def test_codex_503_needs_its_thirty_requests(self):
        # RA-250 (M2T07R-256 review round 3): the recorded 503 case made 30 requests (5 stream retries of 6 each); a
        # recording that stopped after 6 must not pass as it.
        fs,meta,sent=load('codex','app-server-fault-503-retry-after')
        self.assertEqual(check('codex','app-server-fault-503-retry-after',fs,meta,sent),[])
        six=copy.deepcopy(meta);six['provider']['requests']=six['provider']['requests'][:6]
        self.assertTrue(any('30' in p for p in check('codex','app-server-fault-503-retry-after',fs,six,sent)))

class FakeProvider(unittest.TestCase):
    def test_answers_its_scenario_in_turn_and_logs_no_key(self):
        scenario={'routes':[{'method':'POST','path_prefix':'/v1/x','responses':[
                      {'status':429,'headers':{'retry-after':'7','x-reset':'{now+60}'},'body':{'resets_at':'{now+60}'}},
                      {'status':503,'headers':{},'body':{'error':'busy'}}]}],
                  'default':{'status':404,'body':{'error':'no route'}}}
        p=faults.FakeProvider(scenario)
        try:
            def post(path):
                req=urllib.request.Request(p.url+path,data=b'{"model":"m"}',method='POST',headers={'x-api-key':'secret','authorization':'Bearer secret'})
                try:
                    with urllib.request.urlopen(req,timeout=10) as r:return r.status,dict(r.headers),json.loads(r.read())
                except urllib.error.HTTPError as e:
                    with e:return e.code,dict(e.headers),json.loads(e.read())
            s1,h1,b1=post('/v1/x');s2,_,_=post('/v1/x');s3,_,_=post('/v1/x');s4,_,_=post('/other')
        finally:
            p.close()
        self.assertEqual([s1,s2,s3,s4],[429,503,503,404])
        self.assertEqual(h1['retry-after'],'7')
        self.assertEqual(int(h1['x-reset']),b1['resets_at'])
        self.assertAlmostEqual(b1['resets_at'],p.log[0]['at']+60,delta=2)
        self.assertEqual([e['status'] for e in p.log],[429,503,503,404])
        self.assertEqual(p.log[0]['model'],'m')
        self.assertNotIn('secret',json.dumps(p.log))

    def test_flk17_an_answer_is_logged_before_the_client_can_read_it(self):
        # FLK-17: the provider wrote the response before logging it, so a client that read the answer and closed
        # the provider at once could find the last request missing from the log (seen once in pre-pr: [429, 503, 503]).
        p=faults.FakeProvider({'routes':[],'default':{'status':404,'body':{'error':'no route'}}})
        try:
            for n in range(1,301):
                req=urllib.request.Request(p.url+'/x',data=b'{}',method='POST')
                try:urllib.request.urlopen(req,timeout=10).close()
                except urllib.error.HTTPError as e:e.close()
                self.assertEqual(len(p.log),n)
        finally:
            p.close()

class Namespace(unittest.TestCase):
    def test_only_loopback_and_no_route_out_is_sealed(self):
        self.assertEqual(faults.sealed_problems(['lo'],[errno.ENETUNREACH,errno.ENETUNREACH]),[])
        self.assertTrue(faults.sealed_problems(['lo','eth0'],[errno.ENETUNREACH,errno.ENETUNREACH]))
        self.assertTrue(faults.sealed_problems(['lo'],[0,errno.ENETUNREACH]))
        self.assertTrue(faults.sealed_problems(['lo'],[errno.ENETUNREACH,errno.ETIMEDOUT]))
    def test_the_entry_reexecutes_itself_in_a_new_network_namespace_with_an_allow_listed_environment(self):
        env={'PATH':'/bin','LANG':'C.UTF-8','ANTHROPIC_API_KEY':'k','CODEX_HOME':'/home/x/.codex','HOME':'/home/x','XDG_RUNTIME_DIR':'/run/user/1'}
        cmd=faults.outer_command(['--agents','pi'],env,1000,1000,'/usr/bin/python3')
        self.assertEqual(cmd[:5],['sudo','-n','unshare','-n','--'])
        self.assertIn('ip link set lo up',' '.join(cmd))
        self.assertIn('--reuid=1000',' '.join(cmd))
        self.assertEqual(cmd[-3:],['--inside','--agents','pi'])
        passed=[a for a in cmd if '=' in a and not a.startswith('-')]
        self.assertIn('PATH=/bin',passed);self.assertIn('XDG_RUNTIME_DIR=/run/user/1',passed)
        for name in ('ANTHROPIC_API_KEY','CODEX_HOME','HOME'):
            self.assertFalse([a for a in passed if a.startswith(name+'=')],name)

class PiEntry(unittest.TestCase):
    """T11S1B-102: pi's fault cases never start the user's launcher (it exports PI_MANAGED_INSTALL_ROOT, and pi then
    cleans the managed install under its update lock: ADR-043 CR049-104). The composed command is

        sudo -n unshare -n --mount --propagation private -- sh -c \
          'ip link set lo up && mount --bind "$1" "$1" && mount -o remount,bind,ro "$1" && shift && exec setpriv --reuid=U --regid=G --init-groups -- "$@"' \
          sh ~/.pi env -i <allow-listed variables> python3 -I record_faults.py --inside --agents pi
        # inside, per child (in its own systemd scope):
        setpriv --no-new-privs -- python3 -I -c <record.PI_HELPER> <spec> <report> <node> <pi package entry> --mode rpc ...

    the helper writes the child's report (uid, ids, capabilities, mounts, environment names) and execs the entry with
    exactly the recorder-written environment. Nothing here runs sudo, a namespace or a real pi."""
    def setUp(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);self.d=Path(t.name)
        self.path=pi_install(self.d);self.pi_home=(self.d/'home/.pi').resolve()
        for p in (patch.dict(faults.record.ENV,{'PATH':self.path,'PI_MANAGED_INSTALL_ROOT':str(self.pi_home/'agent/install'),
                                                'XDG_RUNTIME_DIR':'/run/user/1','DBUS_SESSION_BUS_ADDRESS':'unix:path=/run/user/1/bus'}),
                  patch.dict(os.environ,{}),patch.object(faults.record,'Proc',side_effect=AssertionError('no real child here')),
                  patch.object(faults.record,'workdir',lambda:Path(tempfile.mkdtemp(dir=self.d)))):
            p.start();self.addCleanup(p.stop)
        os.environ.pop('HOH_FAULTS_PI_NODE',None)
        self.addCleanup(lambda:[shutil.rmtree(faults.record.TEMP_DIRS.pop(),ignore_errors=True) for _ in list(faults.record.TEMP_DIRS)])
    def test_t11s1b_102_the_outer_command_adds_a_private_mount_namespace_with_pi_home_read_only(self):
        env={'PATH':'/bin','LANG':'C.UTF-8','ANTHROPIC_API_KEY':'k','HOME':'/home/x'}
        cmd=faults.outer_command(['--agents','pi'],env,1000,1000,'/usr/bin/python3',pi_home=Path('/home/x/.pi'))
        self.assertEqual(cmd[:8],['sudo','-n','unshare','-n','--mount','--propagation','private','--'])
        i=cmd.index('-c');script=cmd[i+1]
        steps=['ip link set lo up','mount --bind "$1" "$1"','mount -o remount,bind,ro "$1"','shift','exec setpriv --reuid=1000 --regid=1000 --init-groups -- "$@"']
        self.assertEqual([script.index(s) for s in steps],sorted(script.index(s) for s in steps))
        self.assertEqual(cmd[i+2:i+5],['sh','/home/x/.pi','env'])
        self.assertEqual(cmd[-3:],['--inside','--agents','pi']);self.assertNotIn('ANTHROPIC_API_KEY=k',cmd)
        self.assertEqual(faults.outer_command(['--agents','codex'],env,1000,1000,'/usr/bin/python3')[:5],['sudo','-n','unshare','-n','--'])
        self.assertEqual(faults.pi_home(self.path),self.pi_home)
    def test_t11s1b_102_a_pi_case_runs_the_package_entry_under_the_helper(self):
        runs=[]
        with patch.object(faults,'case',lambda rec,name,scenario,run,notes,env_overrides:runs.append((name,run,env_overrides))):faults.pi(None)
        self.assertEqual([n for n,_,_ in runs],['rpc-fault-429-retry-after','rpc-fault-503-retry-after','rpc-fault-usage-limit','rpc-fault-billing-no-retry'])
        seen={}
        class Done:
            sent=b'{}\n';out=b'';err=b'';returncode=0
        def session(argv,cwd,msgs,until,abort_on=None,timeout=120,env=None,settle=0):
            i=argv.index(faults.record.PI_HELPER);seen.update(argv=argv,env=env,spec=json.loads(Path(argv[i+1]).read_text()),cwd=cwd)
            Path(argv[i+2]).write_text(json.dumps(good_report(argv[i+1],argv[i+5:],argv[i+3],argv[i+4])))
            seen['models']=json.loads((Path(seen['spec']['env']['PI_CODING_AGENT_DIR'])/'models.json').read_text())
            return Done(),faults.record.Stopped('exited')
        with patch.object(faults.record,'pi_session',session):shown,sent,out,err,rc,how=runs[0][1]('http://127.0.0.1:9')
        argv=seen['argv'];i=argv.index(faults.record.PI_HELPER);entry=(self.d/'home/.pi/agent/install/releases/1.6.1/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js').resolve()
        self.assertEqual(argv[:i+1],['setpriv','--no-new-privs','--',sys.executable,'-I','-c',faults.record.PI_HELPER])
        self.assertEqual(argv[i+3:],[str((self.d/'node/bin/node').resolve()),str(entry),'--mode','rpc','--session-dir',str(seen['cwd']/'pi-sessions'),'--provider','fake','--model','fake-model'])
        self.assertNotIn('pi',[Path(a).name for a in argv])
        env=seen['spec']['env'];self.assertEqual(seen['spec']['watch'],[str(self.pi_home)])
        self.assertFalse({'PI_MANAGED_INSTALL_ROOT','XDG_RUNTIME_DIR','DBUS_SESSION_BUS_ADDRESS'}&set(env))
        self.assertEqual({k:env[k] for k in ('PI_OFFLINE','PI_SKIP_VERSION_CHECK','PI_TELEMETRY')},{'PI_OFFLINE':'1','PI_SKIP_VERSION_CHECK':'1','PI_TELEMETRY':'0'})
        self.assertNotEqual(env['HOME'],os.environ.get('HOME'));self.assertEqual(seen['env']['XDG_RUNTIME_DIR'],'/run/user/1')  # systemd-run still reaches the bus
        self.assertEqual(seen['models']['providers']['fake']['baseUrl'],'http://127.0.0.1:9')
        self.assertEqual(shown[:2],['<node>','<pi-coding-agent>/dist/bundle/cli.js']);self.assertEqual(how,'exited')
        def no_report(argv,cwd,msgs,until,abort_on=None,timeout=120,env=None,settle=0):return Done(),faults.record.Stopped('exited')
        with patch.object(faults.record,'pi_session',no_report),self.assertRaises(faults.record.PiIsolationError):runs[1][1]('http://127.0.0.1:9')
    def test_t11s1b_102_version_and_identity_come_from_the_entry(self):
        fake=FakeChildren()
        with patch.object(faults.record,'run',fake):
            entry=faults.PiEntry();self.assertEqual(entry.version(),'1.6.1')
        self.assertEqual(fake.calls,[['--version']]);ident=entry.identity()
        self.assertEqual((ident['entry_path'],ident['release']),(str((self.d/'home/.pi/agent/bin/pi').resolve()),'1.6.1'))
        with patch.object(faults.record,'run',FakeChildren(lambda args:(b'',b'',1,None))),self.assertRaises(faults.record.PiIsolationError):entry.version()
        with patch.object(faults.record,'run',FakeChildren(lambda args:(b'1.6.0\n',b'',0,{}))),self.assertRaises(faults.record.PiProbeError):entry.version()
        root=self.d/'faults';body=lambda rec:rec.fail('case','stand-in')
        with patch.object(faults.record,'run',FakeChildren()),patch.object(faults,'ROOT',root),patch.object(faults.record,'REPO',self.d),\
             patch.dict(faults.AGENTS,{'pi':body}),self.assertRaises(faults.record.RecordingFailed) as cm:faults.record_agent('pi',{})
        self.assertIn('case: stand-in',str(cm.exception));self.assertNotIn('LegacyPiRefused',str(cm.exception))

if __name__=='__main__':unittest.main()
