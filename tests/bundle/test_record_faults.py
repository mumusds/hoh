"""Provider-fault fixtures (M2T07R-256, REQ-042): the fake provider, the sealed-namespace entry, the case validators and
the committed recordings under tests/fixtures/protocol/_provider-faults."""
import copy,errno,fcntl,importlib.util,json,os,re,shutil,sys,tempfile,unittest,urllib.error,urllib.request
from typing import Callable,NamedTuple
from pathlib import Path
from unittest.mock import patch
from helpers import ROOT
from test_record import FakeChildren,good_report,pi_install
from test_snapshot import StandIn,lock_state,make_writable,scratch_outside_tmp,scratch_parent
import agent_snapshot as snapshot_tool

spec=importlib.util.spec_from_file_location('record_faults',ROOT/'tests/fixtures/protocol/record_faults.py')
faults=importlib.util.module_from_spec(spec);spec.loader.exec_module(faults)
FAULTS=ROOT/'tests/fixtures/protocol/_provider-faults'

def load(agent:str,case:str,version:str='*'):
    d=next(FAULTS.glob(f'{agent}/{version}/{case}'))
    return faults.record.frames((d/'stdout.jsonl').read_bytes()),json.loads((d/'meta.json').read_text()),faults.record.sent_messages((d/'stdin.txt').read_bytes())

def versions(agent:str,case:str)->list[str]:
    """Every version directory that recorded the case (the older sets and the agent snapshot's)."""
    return sorted(d.parent.name for d in FAULTS.glob(f'{agent}/*/{case}') if d.is_dir())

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
    # Each negative runs on every version that recorded the case (S2-b2: the agent snapshot's sets too).
    def each(self,agent,case):
        vs=versions(agent,case);self.assertTrue(vs,f'{agent}/{case}')
        for v in vs:yield load(agent,case,v)
    def test_a_usage_limit_needs_its_reset_on_the_event_and_the_error(self):
        for fs,meta,sent in self.each('claude','fault-usage-limit'):
            bare=[{k:v for k,v in f.items() if k!='api_error_params'} for f in fs]
            self.assertTrue(any('api_error_params' in p for p in check('claude','fault-usage-limit',bare,meta,sent)))
            allowed=[f|{'rate_limit_info':f['rate_limit_info']|{'status':'allowed'}} if f.get('type')=='rate_limit_event' else f for f in fs]
            self.assertTrue(any('rate_limit_event' in p for p in check('claude','fault-usage-limit',allowed,meta,sent)))
    def test_a_long_retry_after_must_not_be_retried_by_claude(self):
        for fs,meta,sent in self.each('claude','fault-429-retry-after-long'):
            retry={'type':'system','subtype':'api_retry','attempt':1,'max_retries':10,'retry_delay_ms':120000,'error_status':429,'error':'rate_limit'}
            self.assertTrue(any('retried' in p for p in check('claude','fault-429-retry-after-long',[fs[0],retry,*fs[1:]],meta,sent)))
    def test_a_short_retry_after_is_waited_by_claude_itself(self):
        for fs,meta,sent in self.each('claude','fault-429-retry-after-short'):
            quick=[f|{'retry_delay_ms':500} if f.get('subtype')=='api_retry' else f for f in fs]
            self.assertTrue(any('Retry-After' in p for p in check('claude','fault-429-retry-after-short',quick,meta,sent)))
    def test_a_codex_usage_limit_needs_the_exhausted_window(self):
        for fs,meta,sent in self.each('codex','app-server-fault-usage-limit'):
            none=[f for f in fs if f.get('method')!='account/rateLimits/updated']
            self.assertTrue(any('account/rateLimits/updated' in p for p in check('codex','app-server-fault-usage-limit',none,meta,sent)))
    def test_exec_carries_nothing_structured(self):
        for fs,meta,sent in self.each('codex','exec-fault-usage-limit'):
            typed=[f|{'error':f['error']|{'resets_at':1}} if f.get('type')=='turn.failed' else f for f in fs]
            self.assertTrue(any('structured' in p for p in check('codex','exec-fault-usage-limit',typed,meta,sent)))
    def test_pi_waits_its_own_backoff_not_the_retry_after(self):
        for fs,meta,sent in self.each('pi','rpc-fault-429-retry-after'):
            server=[f|{'delayMs':3000} if f.get('type')=='auto_retry_start' else f for f in fs]
            self.assertTrue(any('delayMs' in p for p in check('pi','rpc-fault-429-retry-after',server,meta,sent)))
    def test_s2b2_13_claude_auth_refusals_keep_their_status_and_retries(self):
        for fs,meta,sent in self.each('claude','fault-401-authentication'):
            self.assertEqual(check('claude','fault-401-authentication',fs,meta,sent),[])
            unretried=[f for f in fs if f.get('subtype')!='api_retry']
            self.assertTrue(any('api_retry' in p for p in check('claude','fault-401-authentication',unretried,meta,sent)))
            bare=[{k:v for k,v in f.items() if k!='api_error_status'} if f.get('type')=='result' else f for f in fs]
            self.assertTrue(any('result api_error_status' in p for p in check('claude','fault-401-authentication',bare,meta,sent)))
        for fs,meta,sent in self.each('claude','fault-403-permission'):
            other=[f|{'error':'unknown'} if f.get('type')=='assistant' else f for f in fs]
            self.assertTrue(any('assistant error' in p for p in check('claude','fault-403-permission',other,meta,sent)))
        for fs,meta,sent in self.each('claude','fault-unauthenticated'):
            asked=copy.deepcopy(meta);asked['provider']['requests']=[{'at':0,'status':401,'headers':{}}]
            self.assertTrue(any('request without credentials' in p for p in check('claude','fault-unauthenticated',fs,asked,sent)))
    def test_s2b2_13_pi_auth_and_payment_refusals_are_not_retried(self):
        retry={'type':'auto_retry_start','attempt':1,'maxAttempts':3,'delayMs':2000,'errorMessage':'401'}
        for case in ('rpc-fault-401-authentication','rpc-fault-403-permission','rpc-fault-402-payment'):
            for fs,meta,sent in self.each('pi',case):
                self.assertEqual(check('pi',case,fs,meta,sent),[])
                self.assertTrue(any('retried' in p for p in check('pi',case,[*fs[:-1],retry,fs[-1]],meta,sent)))
        for fs,meta,sent in self.each('pi','rpc-fault-no-api-key'):
            ended=[*fs,{'type':'agent_end','willRetry':False}]
            self.assertTrue(any('agent_end' in p for p in check('pi','rpc-fault-no-api-key',ended,meta,sent)))
            taken=[f|{'success':True} if f.get('id')=='p1' else f for f in fs]
            self.assertTrue(any('prompt response' in p for p in check('pi','rpc-fault-no-api-key',taken,meta,sent)))
    def test_s2b2_13_codex_shapes_are_pinned_as_recorded(self):
        def final_info(fs,info):
            return [f|{'params':f['params']|{'error':f['params']['error']|{'codexErrorInfo':info}}} if f.get('method')=='error'
                    and f.get('params',{}).get('willRetry') is False else f for f in fs]
        for case in ('app-server-fault-401-invalid-key','app-server-fault-unauthenticated'):
            for fs,meta,sent in self.each('codex',case):
                self.assertEqual(check('codex',case,fs,meta,sent),[])
                self.assertTrue(check('codex',case,final_info(fs,'unauthorized'),meta,sent))
        for fs,meta,sent in self.each('codex','app-server-fault-unauthenticated'):
            posts=copy.deepcopy(meta);posts['provider']['requests']=[r for r in posts['provider']['requests'] if r['method']=='POST']
            self.assertTrue(any('WebSocket' in p for p in check('codex','app-server-fault-unauthenticated',fs,posts,sent)))
        for fs,meta,sent in self.each('codex','app-server-fault-500-retry-after'):
            six=copy.deepcopy(meta);six['provider']['requests']=six['provider']['requests'][:6]
            self.assertTrue(any('30' in p for p in check('codex','app-server-fault-500-retry-after',fs,six,sent)))
        for fs,meta,sent in self.each('codex','exec-fault-unauthenticated'):
            only_retries=[f for f in fs if not (f.get('type')=='error' and not str(f.get('message','')).startswith('Reconnecting...'))]
            self.assertTrue(any('terminal error' in p for p in check('codex','exec-fault-unauthenticated',only_retries,meta,sent)))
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
        self.assertEqual([n for n,_,_ in runs],['rpc-fault-429-retry-after','rpc-fault-503-retry-after','rpc-fault-usage-limit','rpc-fault-billing-no-retry',
                                                'rpc-fault-401-authentication','rpc-fault-403-permission','rpc-fault-402-payment','rpc-fault-no-api-key'])
        seen={}
        class Done:
            sent=b'{}\n';out=b'';err=b'';returncode=0
        def session(argv,cwd,msgs,until,abort_on=None,timeout=120,env=None,settle=0):
            i=argv.index(faults.record.PI_HELPER);seen.update(argv=argv,env=env,spec=json.loads(Path(argv[i+1]).read_text()),cwd=cwd)
            Path(argv[i+2]).write_text(json.dumps(good_report(argv[i+1],argv[i+5:],argv[i+3],argv[i+4])))
            seen['models']=json.loads((Path(seen['spec']['env']['PI_CODING_AGENT_DIR'])/'models.json').read_text())
            return Done(),faults.record.Stopped('exited')
        with patch.object(faults.record,'pi_session',session):shown,sent,out,err,rc,how,after=runs[0][1]('http://127.0.0.1:9')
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
        # LOW16-R-101: the good report's check is the value returned with the run, and it returns.
        self.assertIsNone(after())
        def no_report(argv,cwd,msgs,until,abort_on=None,timeout=120,env=None,settle=0):return Done(),faults.record.Stopped('exited')
        # FIX1-LIM-1: the closure returns, and the missing report is PiIsolationError from the check
        # returned with the run (case() runs that only after save). The assertion is not dropped.
        with patch.object(faults.record,'pi_session',no_report):
            missing=runs[1][1]('http://127.0.0.1:9')
        self.assertEqual(len(missing),7)
        with self.assertRaises(faults.record.PiIsolationError):missing[6]()
    def test_low16_fix1_lim_1_a_pi_isolation_failure_keeps_the_saved_case_frames(self):
        # FIX1-LIM-1: case() must save this case's frames before the pi report check. A missing
        # report is still PiIsolationError. Both the provider run and the no-key run.
        captured=[]
        def grab(rec,name,scenario,run,notes,env_overrides):
            captured.append((name,scenario,run,notes,env_overrides))
        with patch.object(faults,'case',grab):
            faults.pi(None)
        class Rec:
            def __init__(self,dest):
                self.dest=dest
                self.saved=[]
            def save(self,name,argv,sent,out,err,rc,notes,extra,stop=None):
                d=self.dest/name
                d.mkdir(parents=True)
                (d/'stdout.jsonl').write_bytes(out)
                self.saved.append(name)
                return []
        class Done:
            sent=b'{}\n';out=b'';err=b'';returncode=0
        def no_report(argv,cwd,msgs,until,abort_on=None,timeout=120,env=None,settle=0):
            return Done(),faults.record.Stopped('exited')
        def good_session(argv,cwd,msgs,until,abort_on=None,timeout=120,env=None,settle=0):
            i=argv.index(faults.record.PI_HELPER)
            Path(argv[i+2]).write_text(json.dumps(good_report(argv[i+1],argv[i+5:],argv[i+3],argv[i+4])))
            return Done(),faults.record.Stopped('exited')
        for index in (0,7):
            with self.subTest(index=index,report='missing'):
                rec=Rec(self.d/f'fix1-{index}')
                name,scenario,run,notes,env_overrides=captured[index]
                with patch.object(faults.record,'pi_session',no_report),self.assertRaises(faults.record.PiIsolationError):
                    faults.case(rec,name,scenario,run,notes,env_overrides)
                self.assertEqual(rec.saved,[name])
                self.assertTrue((rec.dest/name/'stdout.jsonl').is_file())
            # LOW16-R-101: a good report's check returns, after the frames are saved.
            with self.subTest(index=index,report='good'):
                rec=Rec(self.d/f'fix1-good-{index}')
                name,scenario,run,notes,env_overrides=captured[index]
                with patch.object(faults.record,'pi_session',good_session):
                    faults.case(rec,name,scenario,run,notes,env_overrides)
                self.assertEqual(rec.saved,[name])
                self.assertTrue((rec.dest/name/'stdout.jsonl').is_file())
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

class SnapshotInput(unittest.TestCase):
    """ADR-045 S2-b2 item 13: with `--agent-snapshot <C'>` (or HOH_AGENT_SNAPSHOT) the recorder runs only the copies in
    a registered snapshot: `verify` OK first (else refused, nothing started), every agent resolved from snapshot.json's
    relpaths with PATH=<C'>/bin:<C'>/node/bin:/usr/bin:/bin, never a user launcher and never ~/.pi (pi_home and
    pi_entry read ~/.pi/agent/install), and the namespace's read-only bind pointed at <C'>. The C' here is a stand-in
    made by tools/agent_snapshot.py from test_snapshot's stand-in installation; nothing runs sudo or a real agent."""
    def setUp(self):
        t=tempfile.TemporaryDirectory(prefix='hoh-faults-snap-test-',dir=scratch_parent());self.base=Path(t.name).resolve()
        self.addCleanup(lambda:(make_writable(self.base),t.cleanup()))
        with patch.object(snapshot_tool,'TMP_ROOTS',()):
            made=snapshot_tool.make(self.base/'snaps',StandIn(self.base/'install').environ,task='t11s2b2')
        self.c=Path(made['path']);self.path=f'{self.c}/bin:{self.c}/node/bin:/usr/bin:/bin'
        self.sudo=[]
        for p in (patch.object(faults.record.subprocess,'run',side_effect=lambda cmd,*a,**k:self.sudo.append(cmd) or
                               faults.record.subprocess.CompletedProcess(cmd,0)),
                  patch.object(faults,'pi_home',side_effect=AssertionError('pi_home reads ~/.pi')),
                  patch.object(faults.record,'pi_entry',side_effect=AssertionError('pi_entry reads ~/.pi/agent/install'))):
            p.start();self.addCleanup(p.stop)
        self.addCleanup(lambda:[shutil.rmtree(faults.record.TEMP_DIRS.pop(),ignore_errors=True) for _ in list(faults.record.TEMP_DIRS)])
    def modify(self):
        make_writable(self.c);(self.c/'bin/claude').chmod(0o755)
        with open(self.c/'bin/claude','a') as f:f.write('# changed\n')
    def test_s2b2_fix1_the_temp_dir_is_outside_tmp(self):
        # S2B2-R-105: an aborted run leaves nothing under /tmp.
        if scratch_outside_tmp() is None:self.skipTest('no writable scratch parent outside /tmp and the checkouts')
        self.assertFalse(self.base.is_relative_to(Path('/tmp').resolve()),self.base);self.assertEqual(self.base.parent,scratch_outside_tmp())
    def test_s2b2_13_a_snapshot_that_does_not_verify_is_refused_before_anything_runs(self):
        with patch.dict(os.environ,{},clear=False):
            os.environ.pop('HOH_AGENT_SNAPSHOT',None)
            self.assertEqual(faults.main(['--agents','claude','--agent-snapshot',str(self.base/'snaps/snap-20990101-000000000000')]),69)
            with patch.dict(os.environ,{'HOH_AGENT_SNAPSHOT':str(self.base/'missing')}):
                self.assertEqual(faults.main(['--agents','codex']),69)
            self.modify()
            self.assertEqual(snapshot_tool.verify(self.c)['result'],'MODIFIED')
            self.assertEqual(faults.main(['--agents','pi','--agent-snapshot',str(self.c)]),69)
            with self.assertRaises(faults.SnapshotRefused):faults.Snapshot(self.c)
        self.assertEqual(self.sudo,[])
    def test_s2b2_13_the_namespace_binds_the_snapshot_read_only_and_gets_only_its_path(self):
        env={'PATH':'/elsewhere/bin:/usr/bin','HOH_FAULTS_PI_NODE':'/elsewhere/pi-node/bin','TMPDIR':str(self.base),'HOME':'/home/x'}
        with patch.dict(os.environ,env):
            self.assertEqual(faults.main(['--agent-snapshot',str(self.c)]),0)
            with patch.dict(os.environ,{'HOH_AGENT_SNAPSHOT':str(self.c)}):self.assertEqual(faults.main(['--agents','codex']),0)
        for cmd,agents in zip(self.sudo,('claude,codex,pi','codex')):
            with self.subTest(agents=agents):
                self.assertEqual(cmd[:8],['sudo','-n','unshare','-n','--mount','--propagation','private','--'])
                i=cmd.index('-c');self.assertEqual(cmd[i+2:i+5],['sh',str(self.c),'env'])
                self.assertEqual(cmd[-5:],['--inside','--agents',agents,'--agent-snapshot',str(self.c)])
                passed=[a for a in cmd if '=' in a and not a.startswith('-')]
                self.assertIn(f'PATH={self.path}',passed);self.assertIn(f'TMPDIR={self.base}',passed)
                for name in ('HOH_FAULTS_PI_NODE','HOH_AGENT_SNAPSHOT','HOME'):
                    self.assertFalse([a for a in passed if a.startswith(name+'=')],name)
    def test_s2b2_13_each_agent_is_the_registered_copy(self):
        s=faults.Snapshot(self.c);reg=json.loads((self.c/'snapshot.json').read_text())
        self.assertEqual(s.path,self.c);self.assertEqual(s.env_path,self.path)
        for agent in ('claude','codex','pi'):
            self.assertEqual(s.launcher(agent),self.c/reg['agents'][agent]['launcher_relpath'])
            self.assertEqual(s.implementation(agent),self.c/reg['agents'][agent]['implementation_relpath'])
            self.assertEqual(s.version(agent),reg['agents'][agent]['semver'])
        with patch.object(faults,'SNAPSHOT',s):
            entry=faults.PiEntry()
            self.assertEqual((entry.entry,entry.node,entry.home,entry.release,entry.path),
                             (s.implementation('pi'),str(self.c/'node/bin/node'),self.c,'1.6.1',self.path))
            runs=[]
            with patch.object(faults,'case',lambda rec,name,scenario,run,notes,env_overrides:runs.append((name,run))):
                faults.claude(None);faults.codex(None)
            seen=[]
            def run(argv,stdin,cwd,timeout=300,env=None,descendant_grace=5):
                seen.append((argv,env));return b'',b'',1,faults.record.Stopped('exited')
            class Proc:
                def __init__(self,argv,cwd,env=None):seen.append((argv,env));raise RuntimeError('stop here')
            with patch.object(faults.record,'run',run),patch.object(faults.record,'Proc',Proc),patch.object(faults.record,'workdir',lambda:self.base):
                for name,fn in runs:
                    with self.subTest(case=name):
                        try:fn('http://127.0.0.1:9')
                        except RuntimeError:pass
                        argv,env=seen[-1];agent='claude' if name.startswith('fault-') else 'codex'
                        self.assertIn(str(self.c/f'bin/{agent}'),argv);self.assertNotIn(agent,argv)
                        self.assertEqual(env['PATH'],self.path)
                        self.assertEqual((env['DISABLE_AUTOUPDATER'],env['DISABLE_UPDATES']),('1','1'))
                        self.assertNotEqual(env['HOME'],os.environ.get('HOME'))
    def test_s2b3_both_recorders_resolve_a_snapshot_with_one_class(self):
        # S2-b3: record.py's live --cases take the same snapshot input; the resolution is shared, not forked.
        self.assertIs(faults.Snapshot,faults.record.Snapshot);self.assertIs(faults.SnapshotRefused,faults.record.SnapshotRefused)
        self.assertEqual((faults.SNAPSHOT_TAIL,faults.SWITCHES),(faults.record.SNAPSHOT_TAIL,faults.record.SWITCHES))
    def test_s2b2_13_version_and_identity_are_the_snapshot_s(self):
        s=faults.Snapshot(self.c);reg=json.loads((self.c/'snapshot.json').read_text())
        lines={'claude':b'2.1.333 (Claude Code)\n','codex':b'codex-cli 0.171.0\n'}
        calls=[]
        def run(argv,stdin,cwd,timeout=300,env=None,descendant_grace=5):
            calls.append(argv);agent=Path(argv[-2]).name;return lines[agent],b'',0,faults.record.Stopped('exited')
        with patch.object(faults,'SNAPSHOT',s),patch.object(faults.record,'run',run):
            self.assertEqual(faults.snapshot_version('claude'),'2.1.333');self.assertEqual(faults.snapshot_version('codex'),'0.171.0')
            self.assertEqual([a[-2:] for a in calls],[[str(self.c/'bin/claude'),'--version'],[str(self.c/'bin/codex'),'--version']])
            lines['claude']=b'2.1.334 (Claude Code)\n'
            with self.assertRaises(faults.record.RecordingFailed):faults.snapshot_version('claude')
        ident=s.identity('codex')
        self.assertEqual(ident['agent_snapshot'],{k:s.verified[k] for k in ('path','snapshot_id','closure_sha256','snapshot_json_sha256')})
        self.assertEqual(ident['agent_snapshot']['snapshot_id'],self.c.name)
        for k in ('launcher_relpath','launcher_sha256','implementation_relpath','implementation_sha256'):
            self.assertEqual(ident[k],reg['agents']['codex'][k],k)
        self.assertEqual(ident['node_sha256'],reg['node']['sha256'])
        s.check()
        self.modify()
        with self.assertRaises(faults.SnapshotRefused):s.check()
    # S2B2-FIX1-2 (S2-b3 fix round 1): the outer process holds the snapshot's use lock (LOCK_SH, agent_snapshot's
    # _use_lock on the realpath of its parent) from its pre-verify until the inner run has ended; the inner run holds its
    # own from its pre-verify to its last post-verify. A delete is refused meanwhile; a lock a delete holds refuses both
    # at once, before anything runs.
    def lock(self):
        return self.c.parent/'.locks'/f'{self.c.name}.lock'
    def test_s2b3_fix1_the_outer_run_holds_the_use_lock_while_the_inner_one_records(self):
        during=[]
        def inner(cmd,*a,**k):
            during.append((lock_state(self.lock()),snapshot_tool.delete(self.c,self.c.parent)))
            return faults.record.subprocess.CompletedProcess(cmd,0)
        with patch.object(faults.record.subprocess,'run',side_effect=inner):
            self.assertEqual(faults.main(['--agents','codex','--agent-snapshot',str(self.c)]),0)
        self.assertEqual([(state,d['status'],'in use' in d['reason']) for state,d in during],[('held','REFUSED',True)],during)
        self.assertEqual(lock_state(self.lock()),'free');self.assertEqual(snapshot_tool.verify(self.c)['result'],'OK')
    def test_s2b3_fix1_the_inner_run_holds_the_use_lock_from_the_pre_verify_to_the_post_verify(self):
        seen=[];real=snapshot_tool.verify_registration;deleted=[];recorded=[]
        def watched(path):
            seen.append(lock_state(self.lock()));r=real(path);seen.append(lock_state(self.lock()));return r
        def agent(name,namespace):
            deleted.append(snapshot_tool.delete(self.c,self.c.parent));faults.SNAPSHOT.check();recorded.append(name);return self.base/name
        with patch.object(faults,'interfaces',return_value=['lo']),patch.object(faults,'route_out',return_value=[errno.ENETUNREACH]*2),\
             patch.object(faults.record,'require_scopes'),patch.object(faults,'record_agent',side_effect=agent),\
             patch.object(faults,'SNAPSHOT',None),patch.object(snapshot_tool,'verify_registration',side_effect=watched),\
             patch.dict(faults.record.ENV,{}):
            self.assertEqual(faults.inside(['codex','pi'],self.c),0)
        self.assertEqual(recorded,['codex','pi'])
        self.assertGreaterEqual(len(seen),6);self.assertEqual(set(seen),{'held'},seen)  # the pre-verify and both post-verifies
        self.assertEqual([(d['status'],'in use' in d['reason']) for d in deleted],[('REFUSED',True)]*2,deleted)
        self.assertEqual(lock_state(self.lock()),'free');self.assertEqual(snapshot_tool.verify(self.c)['result'],'OK')
    def test_s2b3_fix1_a_snapshot_a_delete_holds_is_refused_at_once(self):
        fd=os.open(self.lock(),os.O_RDONLY|os.O_CREAT|os.O_CLOEXEC,0o644);self.addCleanup(os.close,fd);fcntl.flock(fd,fcntl.LOCK_EX)
        started=AssertionError('something was started')
        self.assertEqual(faults.main(['--agents','codex','--agent-snapshot',str(self.c)]),69)
        with patch.object(faults,'interfaces',return_value=['lo']),patch.object(faults,'route_out',return_value=[errno.ENETUNREACH]*2),\
             patch.object(faults.record,'require_scopes',side_effect=started),patch.object(faults,'record_agent',side_effect=started),\
             patch.object(faults,'SNAPSHOT',None):
            self.assertEqual(faults.inside(['codex'],self.c),69)
        self.assertEqual(self.sudo,[])
        with self.assertRaises(faults.SnapshotRefused) as cm:faults.Snapshot(self.c)
        self.assertIn('lock',str(cm.exception))

ADR=ROOT/'docs/adr/ADR-045.md'
PROTOCOL=ROOT/'tests/fixtures/protocol'
PROBES=PROTOCOL/'_snapshot-probes'
TAGS=('auth','quota','service')

def rule_rows(text:str|None=None)->list[tuple[str,str,str,str]]:
    """Decision 6's raw-frame rule table: (family, rule cell, tag cell, citation cell) per row."""
    text=ADR.read_text() if text is None else text
    start=text.index('**原始帧规则表');end=text.index('**取消与产品自停之后的帧')
    rows=[]
    for line in text[start:end].splitlines():
        cells=[c.strip() for c in line.split('|')[1:-1]]
        if len(cells)==4 and cells[0].split()[0] in ('Claude','Codex','Pi'):rows.append((cells[0],cells[1],cells[2],cells[3]))
    return rows

def agent_of(family:str)->str:
    return {'Claude':'claude','Pi':'pi'}.get(family.split()[0],'codex')

def snapshot_versions()->dict[str,str]:
    """agent -> the version directory under _provider-faults recorded on the agent snapshot."""
    out={}
    for prov in FAULTS.glob('*/*/provenance.json'):
        if 'agent_snapshot' in json.loads(prov.read_text()):out[prov.parts[-3]]=prov.parts[-2]
    return out

def tag_of(family:str,fs:list[dict],i:int)->str|None:
    """The table's rules as a test-side reader (ADR-045 decision 6, DC-S2-EVIDENCE (1)): the tag of frame i, or None.
    Independent of the product; S2-c implements the same table as the driver's code."""
    import re
    f=fs[i]
    if family=='Claude':
        if f.get('type')=='assistant':return {'rate_limit':'quota','server_error':'service','authentication_failed':'auth'}.get(f.get('error'))
        if f.get('type')=='result':
            st=f.get('api_error_status')
            return 'quota' if st==429 else 'service' if isinstance(st,int) and 500<=st<600 else 'auth' if st in (401,403) else None
        return None
    if family=='Codex app-server':
        if f.get('method')!='error' or f.get('params',{}).get('willRetry') is not False:return None
        info=f['params'].get('error',{}).get('codexErrorInfo')
        if info=='usageLimitExceeded':return 'quota'
        if info in ('serverOverloaded','internalServerError'):return 'service'
        if info=='unauthorized':return 'auth'
        if isinstance(info,dict):
            for key in ('responseTooManyFailedAttempts','httpConnectionFailed'):
                st=(info.get(key) or {}).get('httpStatusCode')
                if key=='responseTooManyFailedAttempts' and st==429:return 'quota'
                if key=='responseTooManyFailedAttempts' and isinstance(st,int) and 500<=st<600:return 'service'
                if key=='httpConnectionFailed' and st in (401,403):return 'auth'
                if key=='httpConnectionFailed' and isinstance(st,int) and 500<=st<600:return 'service'
        return None
    if family=='Codex exec':
        if f.get('type')!='error':return None
        m=str(f.get('message',''))
        return 'quota' if m.startswith('You’ve hit your usage limit') else 'auth' if m.startswith('unexpected status 401 Unauthorized') else None
    if family=='Pi':
        if f.get('type')=='response' and f.get('command')=='prompt' and f.get('success') is False and str(f.get('error','')).startswith('No API key found'):return 'auth'
        if f.get('type')!='agent_end' or f.get('willRetry') is not False:return None
        prior=[g['message'] for g in fs[:i] if g.get('type') in ('message_end','turn_end') and (g.get('message') or {}).get('role')=='assistant']
        if not prior or prior[-1].get('stopReason')!='error':return None
        m=re.match(r'^(\d{3}) (\{.*\})$',str(prior[-1].get('errorMessage','')),re.S)
        if not m:return None
        code,err=int(m.group(1)),json.loads(m.group(2)).get('error',{})
        if code==429 and err.get('type')=='rate_limit_error':return 'quota'
        if code==400 and err.get('type')=='invalid_request_error' and 'credit balance is too low' in err.get('message',''):return 'quota'
        return 'service' if 500<=code<600 else 'auth' if code in (401,403) else 'quota' if code==402 else None
    raise AssertionError(family)

_PATH=r'(?P<pf>_provider-faults/)?(?P<agent>claude|codex|pi)/(?P<version>\d+\.\d+\.\d+)'
_LINES=r'\d+(?:–\d+)?(?:、\d+(?:–\d+)?)*'
_HYPHENED=r'[a-z0-9]+(?:-[a-z0-9]+)+'
FULL=re.compile(rf'{_PATH}/(?P<case>[a-z0-9-]+)/stdout\.jsonl:(?P<lines>{_LINES})')  # <path>/stdout.jsonl:2, :2–3, :15、18、20
CASE_DIR=re.compile(rf'{_PATH}/(?P<case>[a-z0-9-]+)')  # a recording named without a line; later :lines refer to it
VERSION_DIR=re.compile(rf'{_PATH}/')  # `<dir>/` 同名…: the row's cases in that directory
LINES=re.compile(rf':{_LINES}(?:、:{_LINES})*')  # :3, :2–3, :14、22、30, :3–6、:8–12 of the file cited last
CASE_LINES=re.compile(rf'(?P<case>{_HYPHENED}):(?P<lines>{_LINES})')  # sigint-cancel:3
CASE_NAME=re.compile(_HYPHENED)  # a case of the snapshot version named without a line
SOURCE=re.compile(r'[\w/]+\.rs:\d+(?:–\d+)?')  # product source, not a recording
CITATION_LIKE=re.compile(r'stdout\.jsonl|_provider-faults|^:\d|^(?:claude|codex|pi)/\d')

class Cite(NamedTuple):
    token:int  # which citation of the row (ROW_SHAPES gives its frame shape)
    case:Path  # recording directory relative to tests/fixtures/protocol
    lines:list[int]

def line_numbers(spec:str)->list[int]:
    out=[]
    for part in spec.replace(':','').split('、'):
        a,_,b=part.partition('–');a,b=int(a),int(b or a)
        if b<a:raise ValueError(spec)
        out+=range(a,b+1)
    return out

def parse_citations(cell:str,agent:str,snapshot_version:str)->tuple[list[Cite],list[Path],list[str]]:
    """Every recording citation of one citation cell, in the forms the table uses: full paths in and outside
    _provider-faults with a line, a range or an a、b、c list; `:lines` of the file cited last; `:a`/`:b` paired with the
    last full paths in order; `<dir>/` … 同名 … `:lines` (the row's cases in that directory, one line each or one for
    all); （x、y 同号） (the same lines in the sibling recordings x and y); `case:line` (the row's recording of that case,
    else the snapshot version's). Returns the citations, the recordings named without a line, and what it could not read."""
    parts=re.split(r'`([^`]*)`',cell);cites:list[Cite]=[];refs:list[Path]=[];errors:list[str]=[]
    full:list[Path]=[];current:Path|None=None;dirs:list[Path]=[];since_dir='';token=0;i=1
    def is_lines(k:int)->bool:return k<len(parts) and LINES.fullmatch(parts[k]) is not None
    while i<len(parts):
        text,span=parts[i-1],parts[i]
        if dirs:since_dir+=text
        same=re.search(r'（([^（）`]*)同号）',text)
        if same and current is not None:
            siblings=[d.name for d in (PROTOCOL/current.parent).iterdir() if d.is_dir()] if (PROTOCOL/current.parent).is_dir() else []
            for word in (w.strip() for w in same.group(1).split('、')):
                named=[s for s in siblings if s.endswith(f'-{word}') or f'-{word}-' in s]
                if len(named)!=1:errors.append(f'同号 {word!r} names {named} beside {current}');continue
                cites+=[Cite(c.token,current.parent/named[0],c.lines) for c in list(cites) if c.case==current]
        if (m:=FULL.fullmatch(span)):
            case=Path(m['pf'] or '')/m['agent']/m['version']/m['case'];cites.append(Cite(token,case,line_numbers(m['lines'])))
            token+=1;full.append(case);current=case
        elif is_lines(i):
            group=[i]
            while is_lines(group[-1]+2) and parts[group[-1]+1] in ('/','、'):group.append(group[-1]+2)
            seps={parts[k+1] for k in group[:-1]}
            if dirs:
                if '同名' not in since_dir:errors.append(f'{span!r} after {[str(d) for d in dirs]} without 同名')
                names=list(dict.fromkeys(c.name for c in full));specs=[parts[k] for k in group]
                if len(specs)==1:specs=specs*len(names)
                if len(specs)!=len(names):errors.append(f'同名 lines {specs} for the cases {names}')
                for d in dirs:
                    for n,(name,spec) in enumerate(zip(names,specs)):cites.append(Cite(token+(n if len(group)>1 else 0),d/name,line_numbers(spec)))
                token+=len(group);dirs=[];since_dir=''
            elif seps=={'/'}:
                if len(full)<len(group):errors.append(f'paired {[parts[k] for k in group]} with {len(full)} cited files')
                for k,case in zip(group,full[-len(group):]):cites.append(Cite(token,case,line_numbers(parts[k])));token+=1
            else:
                group=[i]
                if current is None:errors.append(f'{span!r} before any cited file')
                else:cites.append(Cite(token,current,line_numbers(span)));token+=1
            i=group[-1]+2;continue
        elif (m:=VERSION_DIR.fullmatch(span)):
            d=Path(m['pf'] or '')/m['agent']/m['version'];refs.append(d);dirs.append(d);since_dir=''
        elif (m:=CASE_DIR.fullmatch(span)):
            case=Path(m['pf'] or '')/m['agent']/m['version']/m['case'];refs.append(case);current=case
        elif (m:=CASE_LINES.fullmatch(span)):
            named=[c for c in full if c.name==m['case']]
            case=named[-1] if named else Path('_provider-faults')/agent/snapshot_version/m['case']
            cites.append(Cite(token,case,line_numbers(m['lines'])));token+=1
        elif SOURCE.fullmatch(span):pass
        elif CASE_NAME.fullmatch(span):refs.append(Path('_provider-faults')/agent/snapshot_version/span)
        elif CITATION_LIKE.search(span):errors.append(f'cannot read the citation {span!r}')
        i+=2
    if dirs:errors.append(f'{[str(d) for d in dirs]} cited without lines')
    return cites,refs,errors

def physical_lines(path:Path)->list[dict]:
    """stdout.jsonl by physical line, as the table numbers them; a line that is not a JSON object reads as {}."""
    raw=path.read_bytes();out=[]
    for line in (raw[:-1] if raw.endswith(b'\n') else raw).split(b'\n'):
        try:f=json.loads(line)
        except ValueError:f=None
        out.append(f if isinstance(f,dict) else {})
    return out

def _codes(arg:str)->set[int]:
    return set(range(500,600)) if arg=='5xx' else {int(c) for c in arg.split(',')}

def _info(info,arg:str)->bool:
    key,_,codes=arg.partition('=')
    if not codes:return info==key
    return isinstance(info,dict) and list(info)==[key] and (info[key] or {}).get('httpStatusCode') in _codes(codes)

def _last(fs:list[dict],i:int,pred)->dict:
    return next((g for g in reversed(fs[:i]) if pred(g)),{})

def _pi_last_assistant(fs:list[dict],i:int)->dict:
    return (_last(fs,i,lambda g:g.get('type') in ('message_end','turn_end') and (g.get('message') or {}).get('role')=='assistant').get('message') or {})

def _pi_code(message:dict)->int|None:
    m=re.match(r'^(\d{3}) \{',str(message.get('errorMessage') or ''))
    return int(m.group(1)) if m and message.get('stopReason')=='error' else None

def _final_error(f:dict)->bool:
    return f.get('method')=='error' and (f.get('params') or {}).get('willRetry') is False

# The frame shapes the table's rows and their notes name; each takes (frames, index, argument).
SHAPES:dict[str,Callable[[list[dict],int,str],bool]]={
    # Claude
    'assistant':lambda fs,i,a:fs[i].get('type')=='assistant' and fs[i].get('error')==a,
    'result':lambda fs,i,a:fs[i].get('type')=='result' and fs[i].get('is_error') is True and fs[i].get('terminal_reason')=='api_error' and fs[i].get('api_error_status') in _codes(a),
    'result_without_status':lambda fs,i,a:fs[i].get('type')=='result' and fs[i].get('is_error') is True and fs[i].get('terminal_reason')=='api_error' and fs[i].get('api_error_status') is None,
    'api_retry':lambda fs,i,a:fs[i].get('type')=='system' and fs[i].get('subtype')=='api_retry' and fs[i].get('error_status')==int(a)
        and fs[i].get('error') is not None and fs[i].get('error')==next((g.get('error') for g in fs[i+1:] if g.get('type')=='assistant'),None),
    'sigint_result':lambda fs,i,a:fs[i].get('type')=='result' and fs[i].get('subtype')=='error_during_execution' and fs[i].get('is_error') is True
        and fs[i].get('terminal_reason')=='aborted_tools' and fs[i].get('api_error_status') is None,
    'rate_limit_event':lambda fs,i,a:fs[i].get('type')=='rate_limit_event' and (fs[i].get('rate_limit_info') or {}).get('status')==a,
    # Codex app-server
    'error':lambda fs,i,a:_final_error(fs[i]) and _info((fs[i]['params'].get('error') or {}).get('codexErrorInfo'),a),
    'turn_completed_same':lambda fs,i,a:fs[i].get('method')=='turn/completed' and ((fs[i].get('params') or {}).get('turn') or {}).get('status')=='failed'
        and bool(_last(fs,i,_final_error)) and fs[i]['params']['turn'].get('error')==_last(fs,i,_final_error)['params'].get('error'),
    'rate_limits_exhausted':lambda fs,i,a:fs[i].get('method')=='account/rateLimits/updated'
        and ((((fs[i].get('params') or {}).get('rateLimits') or {}).get('primary') or {}).get('usedPercent') or 0)>=100,
    'reconnect':lambda fs,i,a:fs[i].get('method')=='error' and (fs[i].get('params') or {}).get('willRetry') is True
        and str((fs[i]['params'].get('error') or {}).get('message','')).startswith('Reconnecting... ')
        and (fs[i]['params'].get('error') or {}).get('codexErrorInfo')=={'responseStreamDisconnected':{'httpStatusCode':None if a=='null' else int(a)}},
    # Codex exec
    'exec_error':lambda fs,i,a:fs[i].get('type')=='error' and str(fs[i].get('message','')).startswith(a),
    'turn_failed_same':lambda fs,i,a:fs[i].get('type')=='turn.failed' and bool((fs[i].get('error') or {}).get('message'))
        and (fs[i].get('error') or {}).get('message')==_last(fs,i,lambda g:g.get('type')=='error').get('message'),
    'exec_reconnect':lambda fs,i,a:fs[i].get('type')=='error' and re.match(rf'Reconnecting\.\.\. \d+/\d+ \(unexpected status {a} ',str(fs[i].get('message',''))) is not None,
    'item_error':lambda fs,i,a:fs[i].get('type')=='item.completed' and (fs[i].get('item') or {}).get('type')=='error' and str((fs[i].get('item') or {}).get('message','')).startswith(a),
    # Pi
    'no_api_key':lambda fs,i,a:fs[i].get('type')=='response' and fs[i].get('command')=='prompt' and fs[i].get('success') is False and str(fs[i].get('error','')).startswith('No API key found'),
    'agent_end_final':lambda fs,i,a:fs[i].get('type')=='agent_end' and fs[i].get('willRetry') is False and _pi_code(_pi_last_assistant(fs,i)) in _codes(a),
    'error_text':lambda fs,i,a:fs[i].get('type') in ('message_end','turn_end') and (fs[i].get('message') or {}).get('role')=='assistant' and _pi_code(fs[i]['message']) in _codes(a),
    'system_message':lambda fs,i,a:fs[i].get('type') in ('message_start','message_end') and (fs[i].get('message') or {}).get('role')=='system',
    'entry_appended':lambda fs,i,a:fs[i].get('type')=='entry_appended',
    'agent_end_retry':lambda fs,i,a:fs[i].get('type')=='agent_end' and fs[i].get('willRetry') is True,
    'auto_retry_start':lambda fs,i,a:fs[i].get('type')=='auto_retry_start',
    'auto_retry_end':lambda fs,i,a:fs[i].get('type')=='auto_retry_end',
    'aborted':lambda fs,i,a:(fs[i].get('type') in ('message_end','turn_end') and (fs[i].get('message') or {}).get('role')=='assistant'
        and fs[i]['message'].get('stopReason')=='aborted' and fs[i]['message'].get('errorMessage')=='Request was aborted')
        or (fs[i].get('type')=='agent_end' and fs[i].get('willRetry') is False and _pi_last_assistant(fs,i).get('stopReason')=='aborted'),
    'set_model_refused':lambda fs,i,a:fs[i].get('type')=='response' and fs[i].get('command')=='set_model' and fs[i].get('success') is False and str(fs[i].get('error','')).startswith('Model not found'),
}
# A shape without an argument that the row's rule names by a literal.
RULE_LITERAL={'no_api_key':'No API key found'}

_U='unexpected status 401 Unauthorized'
_LIMIT='You’ve hit your usage limit'
# Per row of decision 6's table, in order: (family, tag cell, the shape of each citation token as 'shape[:argument][/tag]').
# A token's frame must have the shape and exactly that tag under tag_of (none when no /tag); a tagged token of a positive
# row is the row's own rule, so its tag is the row's and its argument appears in the rule cell.
ROW_SHAPES:list[tuple[str,str,list[str]]]=[
    ('Claude','quota',['assistant:rate_limit/quota']*2+['api_retry:429']+['assistant:rate_limit/quota']*4),
    ('Claude','service',['assistant:server_error/service']*2),
    ('Claude','auth',['assistant:authentication_failed/auth','result_without_status','assistant:authentication_failed/auth','api_retry:401',
                      'assistant:authentication_failed/auth','assistant:authentication_failed/auth']),
    ('Claude','quota',['result:429/quota']*3),
    ('Claude','service',['result:5xx/service']),
    ('Claude','auth',['result:401,403/auth']*2),
    ('Claude','—（负例）',['sigint_result','rate_limit_event:allowed','rate_limit_event:rejected']),
    ('Claude','—（只记录）',['api_retry:401']*2+['api_retry:429']*2),
    ('Codex app-server','quota',['error:usageLimitExceeded/quota','rate_limits_exhausted','turn_completed_same','error:usageLimitExceeded/quota']),
    ('Codex app-server','service',['error:serverOverloaded/service','turn_completed_same','error:serverOverloaded/service']),
    ('Codex app-server','quota',['error:responseTooManyFailedAttempts=429/quota','turn_completed_same','error:responseTooManyFailedAttempts=429/quota']),
    ('Codex app-server','service',[]),
    ('Codex app-server','service',['error:internalServerError/service','turn_completed_same']),
    ('Codex app-server','service',['error:httpConnectionFailed=5xx/service','turn_completed_same']),
    ('Codex app-server','auth',[]),
    ('Codex app-server','auth',['error:httpConnectionFailed=401,403/auth']*2+['turn_completed_same']*2),
    ('Codex app-server','（未钉住）',[]),
    ('Codex app-server','—（只记录）',['reconnect:429']*2+['reconnect:null']*2+['reconnect:401']*5),
    ('Codex exec','quota',[f'exec_error:{_LIMIT}/quota','turn_failed_same',f'exec_error:{_LIMIT}/quota']),
    ('Codex exec','auth',[f'exec_error:{_U}/auth','turn_failed_same',f'exec_error:{_U}/auth']),
    ('Codex exec','—（只记录）',['exec_reconnect:401']*3+[f'exec_error:{_U}/auth','exec_reconnect:401']),
    ('Codex exec','—（负例）',['item_error:Model metadata for','item_error:Falling back from WebSockets to HTTPS transport']),
    ('Pi','auth',['no_api_key/auth']*3),
    ('Pi','quota',['agent_end_final:429/quota']+['error_text:429']*4+['agent_end_final:429/quota','error_text:429','system_message','entry_appended','agent_end_final:429/quota']),
    ('Pi','quota',['agent_end_final:400/quota','error_text:400','agent_end_final:400/quota']),
    ('Pi','service',['agent_end_final:5xx/service','error_text:503','agent_end_final:5xx/service']),
    ('Pi','auth',['agent_end_final:401,403/auth','error_text:401','agent_end_final:401,403/auth','error_text:403']),
    ('Pi','quota',['agent_end_final:402/quota','error_text:402']),
    ('Pi','—（负例）',['aborted']*2),
    ('Pi','—（负例）',['set_model_refused']),
    ('Pi','—（只记录）',['agent_end_retry']*3+['auto_retry_start','auto_retry_end','agent_end_final:429/quota']),
]

def shape_of(spec:str)->tuple[str,str,str|None]:
    """'shape[:argument][/tag]' -> (shape, argument, tag)."""
    body,_,tag=spec.rpartition('/')
    if tag not in TAGS:body,tag=spec,None
    name,_,arg=body.partition(':')
    return name,arg,tag

def citation_failures(text:str)->list[str]:
    """Decision 6's rule table against the recordings, one line per citation that does not hold (empty: all hold):
    every citation form parsed, every cited recording and line present, each cited frame of the shape its row names
    with exactly its tag (none for negatives, record-only frames and context lines)."""
    rows=rule_rows(text);versions=snapshot_versions();out=[]
    if [(f,t) for f,_,t,_ in rows]!=[(f,t) for f,t,_ in ROW_SHAPES]:
        return [f'the table rows {[(f,t) for f,_,t,_ in rows]} are not the {len(ROW_SHAPES)} rows ROW_SHAPES describes']
    for n,((family,rule,tag,cell),(_,_,shapes)) in enumerate(zip(rows,ROW_SHAPES),1):
        where=f'row {n} ({family}, {tag})'
        cites,refs,errors=parse_citations(cell,agent_of(family),versions[agent_of(family)])
        out+=[f'{where}: {e}' for e in errors]
        out+=[f'{where}: {r} does not exist' for r in refs if not (PROTOCOL/r).is_dir()]
        tokens=1+max((c.token for c in cites),default=-1)
        if tokens!=len(shapes):out.append(f'{where}: {tokens} citations, {len(shapes)} shapes');continue
        for spec in shapes:
            name,arg,want=shape_of(spec)
            if name not in SHAPES:out.append(f'{where}: unknown shape {spec!r}')
            elif tag in TAGS and want is not None and want!=tag:out.append(f'{where}: {spec!r} is tagged {want}, the row {tag}')
            elif tag in TAGS and want==tag and (arg or RULE_LITERAL.get(name,'')).partition('=')[0].split(',')[0] not in rule:
                out.append(f'{where}: the rule {rule!r} does not name {spec!r}')
        for c in cites:
            name,arg,want=shape_of(shapes[c.token]);path=PROTOCOL/c.case/'stdout.jsonl'
            if not path.is_file():out.append(f'{where}: {c.case}/stdout.jsonl does not exist');continue
            fs=physical_lines(path)
            for line in c.lines:
                cited=f'{where}: {c.case}/stdout.jsonl:{line}'
                if not 1<=line<=len(fs) or not fs[line-1]:out.append(f'{cited} is not a frame (the file has {len(fs)} lines)');continue
                if name in SHAPES and not SHAPES[name](fs,line-1,arg):out.append(f'{cited} is not {shapes[c.token]!r}: {json.dumps(fs[line-1])[:200]}')
                if (got:=tag_of(family,fs,line-1))!=want:out.append(f'{cited} is tagged {got}, not {want}')
    return out

def mutate(text:str,old:str,new:str)->str:
    """The ADR with one citation changed (the old text occurs exactly once)."""
    assert text.count(old)==1,(old,text.count(old))
    return text.replace(old,new)

# S2B2-R-200: each mutant changes one citation the bundle did not pin before fix 2 (a range, a 同名 / 同号 reference, a
# paired line, a short case:line form, an a、b、c list, a comparison outside _provider-faults, a negative or record-only
# row's line); the table check must report it.
CITATION_MUTANTS=[
    ('M4 range in a record-only row','（`:2–3`，401）','（`:3–4`，401）'),
    ('M4 同名 comparison line','同名三例 `:2`、`:4`、`:3`','同名三例 `:2`、`:3`、`:3`'),
    ('M4 a、b、c list','（`:14、22、30`）','（`:14、22、31`）'),
    ('M4 comparison outside _provider-faults','`claude/2.1.318/unauthenticated/stdout.jsonl:2`','`claude/2.1.318/unauthenticated/stdout.jsonl:3`'),
    ('M4 paired lines','`:18`/`:22` 的 `turn/completed` 同','`:18`/`:21` 的 `turn/completed` 同'),
    ('M4 abbreviated context line','`:11` 的 `account/rateLimits/updated`','`:12` 的 `account/rateLimits/updated`'),
    ('M4 path without stdout.jsonl and its ranges','`codex/0.166.0/exec-unauthenticated` 的 `:3–6、:8–12`','`codex/0.166.0/exec-unauthenticated` 的 `:3–7、:8–12`'),
    ('M4 同号 reference','（503、usage-limit 同号）','（503、billing-no-retry 同号）'),
    ('M4 second line of a positive row','错误文本 `:34–35`，前几轮','错误文本 `:33–35`，前几轮'),
    ('M4b negative row on another frame','`pi/1.6.0/rpc-invalid-model/stdout.jsonl:5`','`pi/1.6.0/rpc-invalid-model/stdout.jsonl:6`'),
    ('M4b Claude negative on another frame','`claude/2.1.318/sigint-cancel/stdout.jsonl:8`','`claude/2.1.318/sigint-cancel/stdout.jsonl:7`'),
    ('M4b negative in _provider-faults on another frame','`_provider-faults/codex/0.174.0/exec-fault-usage-limit/stdout.jsonl:2`','`_provider-faults/codex/0.174.0/exec-fault-usage-limit/stdout.jsonl:3`'),
    ('M4b short case:line form','`sigint-cancel:3`','`sigint-cancel:4`'),
    ('M4b negative list','`pi/1.6.0/rpc-abort/stdout.jsonl:15、18、20`','`pi/1.6.0/rpc-abort/stdout.jsonl:15、18、19`'),
    ('M4b record-only line','`:37` 的 `auto_retry_end`','`:38` 的 `auto_retry_end`'),
    ('a citation the parser cannot read','`pi/1.6.0/rpc-invalid-model/stdout.jsonl:5`','`pi/1.6.0/rpc-invalid-model/stdout.json:5`'),
]

def committed_bindings()->dict[str,dict]:
    """Every provenance in the repository that names the agent snapshot: the fault re-recordings by <agent>/<version>,
    the snapshot probe fixtures by probe:<agent>/<version>."""
    out={}
    for p in sorted(FAULTS.glob('*/*/provenance.json')):
        prov=json.loads(p.read_text())
        if 'agent_snapshot' in prov:out[f'{p.parts[-3]}/{p.parts[-2]}']=prov
    for p in sorted(PROBES.glob('*/*/provenance.json')):out[f'probe:{p.parts[-3]}/{p.parts[-2]}']=json.loads(p.read_text())
    return out

BLOCK_KEYS=('closure_sha256','path','snapshot_id','snapshot_json_sha256')
AGENT_FIELDS=('launcher_relpath','launcher_sha256','implementation_relpath','implementation_sha256')

def agent_key(key:str)->str:
    return key.removeprefix('probe:').removeprefix('live:').split('/')[0]

def binding_failures(provs:dict[str,dict],registration:tuple[dict,str]|None=None)->list[str]:
    """The provenances' agent_snapshot bindings, one line per inconsistency (empty: they bind one snapshot): one block
    (path, id, closure, snapshot.json hash) in every provenance and in each recording's namespace, the id's suffix the
    closure's prefix, one node over the recordings, Claude's launcher its implementation, Pi's entry and executed entry
    the launcher and implementation under the block's path, each agent's relpaths, hashes and version the same wherever
    they appear and, given the registration (snapshot.json and its sha256), equal to it."""
    out=[];blocks={}
    for k,p in provs.items():
        block=p.get('snapshot') if k.startswith('probe:') else p.get('agent_snapshot')
        if not isinstance(block,dict) or tuple(sorted(block))!=BLOCK_KEYS:out.append(f'{k}: snapshot block {block}');continue
        blocks[k]=block
        if not k.startswith(('probe:','live:')) and (p.get('namespace') or {}).get('agent_snapshot')!=block:
            out.append(f'{k}: the namespace binds {(p.get("namespace") or {}).get("agent_snapshot")}, the provenance {block}')
    if len({json.dumps(b,sort_keys=True) for b in blocks.values()})>1:out.append(f'the provenances bind different snapshots: {blocks}')
    for k,b in blocks.items():
        m=snapshot_tool.NAME.match(str(b['snapshot_id']))
        if not m or m.group(2)!=str(b['closure_sha256'])[:12]:out.append(f'{k}: the id {b["snapshot_id"]} does not end in the closure prefix {str(b["closure_sha256"])[:12]}')
    recordings={k:p for k,p in provs.items() if not k.startswith('probe:')}
    if len(nodes:={(p.get('node_relpath'),p.get('node_sha256')) for p in recordings.values()})!=1:out.append(f'the recordings run the nodes {sorted(map(str,nodes))}')
    seen:dict[str,tuple[str,dict]]={}
    for k,p in provs.items():
        fields={f:p.get(f) for f in AGENT_FIELDS}|{'semver':p.get('semver',p.get('cli_version'))}
        first=seen.setdefault(agent_key(k),(k,fields))
        if first[1]!=fields:out.append(f'{k} records {agent_key(k)} as {fields}, {first[0]} as {first[1]}')
        if agent_key(k)=='claude' and (p.get('launcher_relpath'),p.get('launcher_sha256'))!=(p.get('implementation_relpath'),p.get('implementation_sha256')):
            out.append(f'{k}: the launcher {p.get("launcher_relpath")} {p.get("launcher_sha256")} is not the implementation {p.get("implementation_relpath")} {p.get("implementation_sha256")}')
        if 'entry_sha256' in p and k in blocks:
            root=blocks[k]['path']
            if (p.get('entry_path'),p.get('entry_sha256'))!=(f'{root}/{p.get("launcher_relpath")}',p.get('launcher_sha256')):out.append(f'{k}: the entry is not the launcher')
            if agent_key(k)!='pi':continue  # codex's live provenance names its launcher as the entry; only Pi runs node <entry>
            if (p.get('executed_entry_path'),p.get('executed_entry_sha256'))!=(f'{root}/{p.get("implementation_relpath")}',p.get('implementation_sha256')):out.append(f'{k}: the executed entry is not the implementation')
            if p.get('node_path')!=f'{root}/{p.get("node_relpath")}' or not str(p.get('executed_entry_path')).startswith(f'{p.get("package_path")}/'):out.append(f'{k}: the node or package path is not under the snapshot')
            # S2B3-R-301: the package is the executed entry's (<package>/dist/bundle/cli.js, record.py's entry.parents[2])
            # and the release is the version and the one release directory the executed entry lies in.
            entry=Path(str(p.get('executed_entry_path')));releases=[b for a,b in zip(entry.parts,entry.parts[1:]) if a=='releases']
            if len(entry.parents)<3 or p.get('package_path')!=str(entry.parents[2]):out.append(f'{k}: the package path {p.get("package_path")} is not the executed entry\'s package')
            if p.get('release')!=p.get('cli_version') or releases!=[p.get('release')]:
                out.append(f'{k}: release {p.get("release")}, version {p.get("cli_version")}, the executed entry\'s release directories {releases}')
    if registration is not None:
        reg,digest=registration;block=next(iter(blocks.values()),{})
        if digest!=block.get('snapshot_json_sha256'):out.append(f'snapshot.json hashes to {digest}, the provenances bind {block.get("snapshot_json_sha256")}')
        if (reg.get('snapshot_id'),reg.get('closure_sha256'))!=(block.get('snapshot_id'),block.get('closure_sha256')):
            out.append(f'snapshot.json registers {reg.get("snapshot_id")} {reg.get("closure_sha256")}, the provenances bind {block.get("snapshot_id")} {block.get("closure_sha256")}')
        node=reg.get('node') or {}
        for k,p in provs.items():
            want=(reg.get('agents') or {}).get(agent_key(k))
            if want is None:out.append(f'{k}: {agent_key(k)} is not registered');continue
            for f in AGENT_FIELDS+('semver',):
                got=p.get(f,p.get('cli_version')) if f=='semver' else p.get(f)
                if got!=want.get(f):out.append(f'{k}: {f} {got}, registered {want.get(f)}')
            if 'version_line' in p and p['version_line']!=want.get('version_line'):out.append(f'{k}: version_line {p["version_line"]!r}, registered {want.get("version_line")!r}')
            if k in recordings and (p.get('node_relpath'),p.get('node_sha256'))!=(node.get('relpath'),node.get('sha256')):
                out.append(f'{k}: node {p.get("node_relpath")} {p.get("node_sha256")}, registered {node.get("relpath")} {node.get("sha256")}')
    return out

def flip(h:str)->str:
    return h[:-1]+('0' if h[-1]!='0' else '1')

def changed(provs:dict[str,dict],*edits:tuple[str,tuple[str,...],object])->dict[str,dict]:
    """A deep copy with each (provenance, key path, new value) applied; a callable value maps the old one."""
    out=copy.deepcopy(provs)
    for key,path,value in edits:
        d=out[key]
        for k in path[:-1]:d=d[k]
        d[path[-1]]=value(d[path[-1]]) if callable(value) else value
    return out

def registration_stand_in(provs:dict[str,dict])->tuple[dict,str]:
    """What snapshot.json registers for the committed provenances (its sha256 the bound one): a host-independent
    registration for the mutants that only a registration can tell (the C' is not on every host)."""
    block=provs['claude/2.1.333']['agent_snapshot'];agents={}
    for k,p in provs.items():
        agent=agent_key(k)
        entry=agents.setdefault(agent,{f:p[f] for f in AGENT_FIELDS}|{'semver':p.get('semver',p.get('cli_version'))})
        if 'version_line' in p:entry['version_line']=p['version_line']
    node=provs['claude/2.1.333']
    return {'snapshot_id':block['snapshot_id'],'closure_sha256':block['closure_sha256'],'agents':agents,
            'node':{'relpath':node['node_relpath'],'sha256':node['node_sha256']}},block['snapshot_json_sha256']

def registration_on_this_host(provs:dict[str,dict])->tuple[dict,str]|None:
    """The registered snapshot.json the provenances name, when this host has it (read only)."""
    import hashlib
    p=Path(provs['claude/2.1.333']['agent_snapshot']['path'])/'snapshot.json'
    if not p.is_file():return None
    raw=p.read_bytes();return json.loads(raw),hashlib.sha256(raw).hexdigest()

# S2B2-R-201: M3c/M3d/M3e and their neighbours; each changes one binding the bundle did not compare before fix 2.
BINDING_MUTANTS=[
    ('M3c closure of one recording',[('codex/0.174.0',('agent_snapshot','closure_sha256'),flip)]),
    ('M3c closure of the namespace block',[('claude/2.1.333',('namespace','agent_snapshot','closure_sha256'),flip)]),
    ('M3c snapshot.json hash of one recording',[('pi/1.8.0',('agent_snapshot','snapshot_json_sha256'),flip)]),
    ('M3d snapshot.json hash of the probe fixture',[('probe:codex/0.174.0',('snapshot','snapshot_json_sha256'),flip)]),
    ('M3d closure of the probe fixture',[('probe:codex/0.174.0',('snapshot','closure_sha256'),flip)]),
    ('M3d probe id and closure prefix moved together',[('probe:codex/0.174.0',('snapshot','snapshot_id'),'snap-20261205-000000000000'),
                                                     ('probe:codex/0.174.0',('snapshot','closure_sha256'),lambda h:'000000000000'+h[12:])]),
    ('M3e claude implementation hash',[('claude/2.1.333',('implementation_sha256',),flip)]),
    ('M3e codex launcher hash of the recording',[('codex/0.174.0',('launcher_sha256',),flip)]),
    ('M3e codex implementation hash of the probe fixture',[('probe:codex/0.174.0',('implementation_sha256',),flip)]),
    ('M3e pi implementation hash',[('pi/1.8.0',('implementation_sha256',),flip)]),
    ('M3e pi launcher hash',[('pi/1.8.0',('launcher_sha256',),flip)]),
    ('node hash of one recording',[('pi/1.8.0',('node_sha256',),flip)]),
]
# Changed consistently in every provenance: only the registration (snapshot.json) can tell.
REGISTRATION_MUTANTS=[
    ('M3e codex implementation hash everywhere',[('codex/0.174.0',('implementation_sha256',),flip),('probe:codex/0.174.0',('implementation_sha256',),flip)]),
    ('M3e claude launcher and implementation hash together',[('claude/2.1.333',('launcher_sha256',),flip),('claude/2.1.333',('implementation_sha256',),flip)]),
    ('node hash everywhere',[(k,('node_sha256',),flip) for k in ('claude/2.1.333','codex/0.174.0','pi/1.8.0')]),
]

# S2B3-R-100: the live recordings on the agent snapshot (record.py --cases --agent-snapshot, S2-b3) bind the same
# snapshot as the fault re-recordings and the probe fixture, and their own provenance holds together.
LIVE=('codex/0.174.0','pi/1.8.0')
IDENTITY=('agent_snapshot','launcher_relpath','launcher_sha256','implementation_relpath','implementation_sha256','node_relpath','node_sha256')
NO_CASE={'app-server-schema'}  # the only directory of a live version that is no case: codex's App Server schema export
PI_SHOWN=['<node>','<pi-coding-agent>/dist/bundle/cli.js']  # how record.py's PiLaunch.shown writes Pi's entry in argv

def live_bindings()->dict[str,dict]:
    """The live version directories recorded on the agent snapshot, by live:<agent>/<version>."""
    return {f'live:{v}':json.loads((PROTOCOL/v/'provenance.json').read_text()) for v in LIVE}

def pi_children_failures(k:str,p:dict)->list[str]:
    """A Pi provenance's isolation reports (ADR-043 CR049-104), judged by record.py's own pi_isolation_problems: one
    child per probe in record_cases' order (version, help, the auth check, one per recorded case, help, version), each
    the snapshot's node running the registered entry, as one non-root uid/gid with no capabilities and no_new_privs, the
    task's auth.json mount point and the user's ~/.pi read-only, PI_MANAGED_INSTALL_ROOT absent."""
    out=[];launch=p.get('launch') or {};children=launch.get('children') or [];executed=[p.get('node_path'),p.get('executed_entry_path')]
    if launch.get('executed')!=executed:out.append(f'{k}: launch.executed {launch.get("executed")}, the provenance runs {executed}')
    cases=p.get('recorded_cases') or []
    want=[['--version'],['--help'],['auth','check'],*[['--mode','rpc']]*len(cases),['--help'],['--version']]
    got=[(c.get('argv') or [])[2:2+len(w)] for c,w in zip(children,want)]
    if len(children)!=len(want) or got!=want:out.append(f'{k}: {len(children)} children {got}, expected {len(want)} {want}')
    if not children:return out+[f'{k}: no isolation report']
    uid=children[0].get('uid');gid=(children[0].get('resgid') or [None])[0]
    if not isinstance(uid,int) or uid==0 or not isinstance(gid,int) or gid==0:out.append(f'{k}: pi ran as uid {uid} gid {gid}')
    snapshot=(p.get('agent_snapshot') or {}).get('path')
    for n,c in enumerate(children,1):
        watched=sorted(c.get('mounts') or {});home=[w for w in watched if w.endswith('/.pi')];auth=[w for w in watched if w.endswith('/pi-agent/auth.json')]
        if len(home)!=1 or len(auth)!=1 or set(watched)-{*home,*auth,snapshot}:  # <C'> too, once a recording binds it (S2B3-R-101)
            out.append(f'{k}: child {n} watched {watched}, not the user\'s ~/.pi and the task\'s auth.json mount point')
        if (c.get('argv') or [])[:2]!=executed:out.append(f'{k}: child {n} ran {(c.get("argv") or [])[:2]}, not {executed}')
        if c.get('PI_MANAGED_INSTALL_ROOT_in_env') is not False:out.append(f'{k}: child {n} had PI_MANAGED_INSTALL_ROOT')
        report=dict(c)|{'env_names':['PI_MANAGED_INSTALL_ROOT'] if c.get('PI_MANAGED_INSTALL_ROOT_in_env') else []}
        out+=[f'{k}: child {n}: {problem}' for problem in faults.record.pi_isolation_problems(report,uid,watched,gid)]
    return out

def live_failures(provs:dict[str,dict],root:Path=PROTOCOL)->list[str]:
    """The live provenances' own consistency, one line per inconsistency: the snapshot identity hashed before the
    recording equal to the one after it and to the top-level fields, the help hashes (before, after and help_sha256 of
    the help the recorder names) equal to the committed help files' sha256, help_argv the block's launcher (Pi: its
    shown entry) with the help probe of that file, every case directory (NO_CASE aside) named once by recorded_cases
    and each case's meta.json that case run by the block's launcher (codex, claude: argv[0]) or the block's node with no
    managed install root (Pi: final_entry_environ, argv the shown entry), and Pi's isolation reports (S2B3-R-300/301)."""
    import hashlib
    out=[]
    for k,p in provs.items():
        v=k.removeprefix('live:');agent=agent_key(k);d=root/v
        top={f:p.get(f) for f in IDENTITY}
        for when in ('identity_before','identity_after'):
            ident=p.get(when) or {}
            if {f:ident.get(f) for f in IDENTITY}!=top:out.append(f'{k}: {when} is not the provenance\'s identity')
        if p.get('identity_before')!=p.get('identity_after'):out.append(f'{k}: the identity changed during the recording')
        helps=p.get('help_files') or {}
        if not helps:out.append(f'{k}: no help files')
        for name,h in helps.items():
            f=d/name;digest=hashlib.sha256(f.read_bytes()).hexdigest() if f.is_file() else None
            if (h.get('sha256_before'),h.get('sha256_after'))!=(digest,digest):out.append(f'{k}: {name} hashes to {digest}, recorded {h}')
        main=faults.record.HELP[agent][0]
        if p.get('help_sha256')!=(helps.get(main) or {}).get('sha256_before'):out.append(f'{k}: help_sha256 is not {main}\'s')
        root_path=(p.get('agent_snapshot') or {}).get('path')
        shown=[f'{root_path}/{p.get("launcher_relpath")}'] if agent in ('codex','claude') else PI_SHOWN
        probe=dict(faults.record.LAUNCHES[agent].helps).get(main)
        if probe is None or p.get('help_argv')!=[*shown,*probe]:out.append(f'{k}: help_argv {p.get("help_argv")}, the recorder runs {[*shown,*(probe or [])]} for {main}')
        listed=p.get('recorded_cases') or [];dirs=sorted(x.name for x in d.iterdir() if x.is_dir() and x.name not in NO_CASE) if d.is_dir() else []
        if len(set(listed))!=len(listed) or sorted(listed)!=dirs:out.append(f'{k}: case directories {dirs}, recorded_cases {listed}')
        for case in sorted(set(listed)|set(dirs)):
            try:meta=json.loads((d/case/'meta.json').read_text())
            except (OSError,ValueError) as exc:out.append(f'{k}: {case}/meta.json: {exc}');continue
            if not isinstance(meta,dict):out.append(f'{k}: {case}/meta.json is no object');continue
            argv=meta.get('argv') or [None]
            if meta.get('case')!=case:out.append(f'{k}: {case}/meta.json records the case {meta.get("case")}')
            if agent in ('codex','claude') and argv[0]!=shown[0]:out.append(f'{k}: {case} ran {argv[0]}, not the snapshot\'s launcher')
            if agent=='pi':
                env=meta.get('final_entry_environ') or {}
                if argv[:2]!=PI_SHOWN:out.append(f'{k}: {case} ran {argv[:2]}, not the shown entry {PI_SHOWN}')
                if env.get('exe')!=f'{root_path}/{p.get("node_relpath")}' or env.get('exe')!=p.get('node_path') or env.get('PI_MANAGED_INSTALL_ROOT_in_env') is not False:
                    out.append(f'{k}: {case}\'s entry ran {env.get("exe")} (managed root {env.get("PI_MANAGED_INSTALL_ROOT_in_env")})')
        if agent=='pi':out+=pi_children_failures(k,p)
    return out

# The reviewer's M2, M4 and M6 (S2B3-R-100) and their neighbours: each must turn the live check red.
LIVE_MUTANTS=[
    ('M2 closure of both live provenances, three places each',
     [(k,path,'f'*64) for k in ('live:codex/0.174.0','live:pi/1.8.0')
      for path in (('agent_snapshot','closure_sha256'),('identity_before','agent_snapshot','closure_sha256'),('identity_after','agent_snapshot','closure_sha256'))]),
    ('M2 closure of one live provenance only',[('live:pi/1.8.0',('agent_snapshot','closure_sha256'),flip)]),
    ('snapshot.json hash of the codex live provenance',[('live:codex/0.174.0',('agent_snapshot','snapshot_json_sha256'),flip)]),
    ('M4 codex help_sha256 and every help file after',[('live:codex/0.174.0',('help_sha256',),'e'*64)]+
     [('live:codex/0.174.0',('help_files',n,'sha256_after'),'e'*64) for n in ('help.txt','help-exec.txt','help-app-server.txt')]),
    ('M4 one help file before',[('live:pi/1.8.0',('help_files','help.txt','sha256_before'),flip)]),
    ('M4 help_sha256 only',[('live:codex/0.174.0',('help_sha256',),flip)]),
    ('M6 child 1 with capabilities and without no_new_privs, child 2 ~/.pi read-write',
     [('live:pi/1.8.0',('launch','children',0,'cap_eff'),'0000000000000003'),('live:pi/1.8.0',('launch','children',0,'no_new_privs'),0),
      ('live:pi/1.8.0',('launch','children',1,'mounts'),lambda m:{k:('rw,relatime' if k.endswith('/.pi') else v) for k,v in m.items()})]),
    ('M6 child 4 (the case) as root',[('live:pi/1.8.0',('launch','children',3,'uid'),0)]),
    ('M6 child 3 auth.json mount read-write',
     [('live:pi/1.8.0',('launch','children',2,'mounts'),lambda m:{k:('rw,relatime' if k.endswith('auth.json') else v) for k,v in m.items()})]),
    ('M6 one child report missing',[('live:pi/1.8.0',('launch','children'),lambda c:c[:3]+c[4:])]),
    ('M6 a child running another entry',[('live:pi/1.8.0',('launch','children',0,'argv',1),lambda a:a+'.other')]),
    ('M6 a child watching only ~/.pi',[('live:pi/1.8.0',('launch','children',5,'mounts'),lambda m:{k:v for k,v in m.items() if k.endswith('/.pi')})]),
    ('identity after the recording changed',[('live:codex/0.174.0',('identity_after','implementation_sha256'),flip)]),
    ('node hash of the identity before',[('live:pi/1.8.0',('identity_before','node_sha256'),flip)]),
    ('codex launcher hash of the live provenance',[('live:codex/0.174.0',('launcher_sha256',),flip),
                                                   ('live:codex/0.174.0',('identity_before','launcher_sha256'),flip),
                                                   ('live:codex/0.174.0',('identity_after','launcher_sha256'),flip)]),
    ('pi implementation hash of the live provenance',[(k,('implementation_sha256',) if not w else (w,'implementation_sha256'),flip)
                                                      for k in ('live:pi/1.8.0',) for w in ('','identity_before','identity_after')]),
]

# S2B3-R-300/301 (fix round 2): Pi's re-review mutants O1/O2/O3/O6/O13 (they survived fix 1's check) and their
# neighbours; each must turn the check red. The fault re-recording pi/1.8.0 has the same package path and release.
C174,P180='live:codex/0.174.0','live:pi/1.8.0'
FIX2_MUTANTS=[
    ('O1 codex help_argv names a launcher outside the snapshot',[(C174,('help_argv',0),'/usr/local/bin/codex')]),
    ('codex help_argv names another file of the snapshot',[(C174,('help_argv',0),lambda a:a.rsplit('/',1)[0]+'/codex-other')]),
    ('O13 codex help_argv runs the app-server help for the exec help file',[(C174,('help_argv',1),'app-server')]),
    ('codex help_argv without --help',[(C174,('help_argv',),lambda a:a[:2])]),
    ('pi help_argv another probe',[(P180,('help_argv',),lambda a:a[:2]+['--version'])]),
    ('pi help_argv names a node outside the shown form',[(P180,('help_argv',0),'/usr/bin/node')]),
    ("O2 pi package_path shortened to <C'>/pi (still a prefix of the executed entry)",[(P180,('package_path',),lambda s:s.split('/pi/releases/')[0]+'/pi')]),
    ('pi package_path one level deeper',[(P180,('package_path',),lambda s:s+'/dist')]),
    ('O3 pi release another version',[(P180,('release',),'1.6.1')]),
    ('pi release another version before and after too',[(P180,path,'1.6.1') for path in (('release',),('identity_before','release'),('identity_after','release'))]),
    ('fault pi/1.8.0 package_path shortened',[('pi/1.8.0',('package_path',),lambda s:s.split('/pi/releases/')[0]+'/pi')]),
    ('fault pi/1.8.0 release another version',[('pi/1.8.0',('release',),'1.6.1')]),
    ('O6 codex recorded_cases without app-server-read-file-success',[(C174,('recorded_cases',),lambda c:[x for x in c if x!='app-server-read-file-success'])]),
    ('codex recorded_cases with a case twice',[(C174,('recorded_cases',),lambda c:c+c[:1])]),
    ('pi recorded_cases naming a case with no directory',[(P180,('recorded_cases',),lambda c:c+['rpc-other-case'])]),
]

class LiveSnapshotBinding(unittest.TestCase):
    """S2B3-R-100: the live recordings codex/0.174.0 and pi/1.8.0 bind the agent snapshot the fault re-recordings and
    the probe fixture bind (one agent_snapshot block, one node, each agent's relpaths and hashes the same everywhere and,
    where this host has the registration, snapshot.json's), the identity before the recording equals the one after,
    the help hashes are the committed help files', and Pi's isolation reports hold."""
    def provs(self)->dict[str,dict]:
        return committed_bindings()|live_bindings()
    def test_s2b3_fix1_100_the_live_recordings_bind_the_snapshot_of_the_re_recordings(self):
        self.assertEqual(sorted(live_bindings()),['live:codex/0.174.0','live:pi/1.8.0'])
        self.assertEqual(binding_failures(self.provs()),[]);self.assertEqual(live_failures(live_bindings()),[])
    def test_s2b3_fix1_100_the_registration_on_this_host_matches_when_present(self):
        provs=self.provs();reg=registration_on_this_host(provs)
        if reg is None:self.skipTest('the registered agent snapshot is not on this host')
        self.assertEqual(binding_failures(provs,reg),[])
    def test_s2b3_fix1_100_every_live_mutant_turns_the_check_red(self):
        provs=self.provs();reg=registration_on_this_host(provs) or registration_stand_in(provs)
        def failures(ps:dict[str,dict])->set[str]:
            return set(binding_failures(ps,reg))|set(live_failures({k:v for k,v in ps.items() if k.startswith('live:')}))
        self.assertEqual(failures(provs),set())
        for name,edits in LIVE_MUTANTS:
            with self.subTest(mutant=name):self.assertTrue(failures(changed(provs,*edits)),name)
    def test_s2b3_fix2_301_every_help_package_release_and_case_list_mutant_turns_the_check_red(self):
        # S2B3-R-301/300: help_argv is the block's launcher (codex; Pi's shown form) with the help probe of the hashed
        # help file; Pi's package_path is the executed entry's package and its release the version and the executed
        # entry's release directory; recorded_cases names each case directory once.
        provs=self.provs();reg=registration_on_this_host(provs) or registration_stand_in(provs)
        def failures(ps:dict[str,dict])->set[str]:
            return set(binding_failures(ps,reg))|set(live_failures({k:v for k,v in ps.items() if k.startswith('live:')}))
        self.assertEqual(failures(provs),set())
        for name,edits in FIX2_MUTANTS:
            with self.subTest(mutant=name):self.assertTrue(failures(changed(provs,*edits)),name)
    def test_s2b3_fix2_300_every_case_directory_is_a_recorded_case_run_by_the_snapshot(self):
        # S2B3-R-300: the set of case directories under each live version (the App Server schema export aside) equals
        # its recorded_cases, and each case's meta.json is that case, run by the block's launcher (codex: argv[0]) or
        # the block's node (Pi: final_entry_environ.exe) -- on a copy of the two live version directories.
        t=tempfile.TemporaryDirectory(prefix='hoh-faults-live-cases-',dir=scratch_parent());self.addCleanup(t.cleanup);root=Path(t.name)
        for v in LIVE:shutil.copytree(PROTOCOL/v,root/v)
        live=live_bindings();self.assertEqual(live_failures(live,root),[])
        codex,pi=root/'codex/0.174.0',root/'pi/1.8.0'
        def red(why:str,undo:Callable[[],object])->None:
            with self.subTest(mutant=why):
                try:self.assertTrue(live_failures(live,root),why)
                finally:undo()
            self.assertEqual(live_failures(live,root),[],f'{why}: not undone')
        def meta(where:Path,/,**edit)->Callable[[],object]:
            f=where/'meta.json';old=f.read_text();f.write_text(json.dumps(json.loads(old)|edit));return lambda:f.write_text(old)
        shutil.copytree(codex/'exec-read-file-success',codex/'exec-unlisted')  # a whole unlisted case, run by the right launcher
        red('a codex case directory recorded_cases does not list',lambda:shutil.rmtree(codex/'exec-unlisted'))
        shutil.copytree(pi/'rpc-read-file-success',pi/'rpc-unlisted')
        red('a pi case directory recorded_cases does not list',lambda:shutil.rmtree(pi/'rpc-unlisted'))
        (codex/'empty-dir').mkdir()
        red('a directory without meta.json under codex',lambda:(codex/'empty-dir').rmdir())
        shutil.move(codex/'app-server-read-file-success',root/'moved')
        red('a listed codex case directory missing',lambda:shutil.move(root/'moved',codex/'app-server-read-file-success'))
        m=json.loads((codex/'exec-read-file-success/meta.json').read_text())
        red('a codex case run by another launcher',meta(codex/'exec-read-file-success',argv=['/usr/local/bin/codex',*m['argv'][1:]]))
        red('a codex case meta.json of another case',meta(codex/'exec-read-file-success',case='app-server-read-file-success'))
        m=json.loads((pi/'rpc-read-file-success/meta.json').read_text())
        red('a pi case run by another node',meta(pi/'rpc-read-file-success',final_entry_environ=m['final_entry_environ']|{'exe':'/usr/bin/node'}))
        red('a pi case argv not the shown entry',meta(pi/'rpc-read-file-success',argv=['/usr/bin/node',*m['argv'][1:]]))
        (pi/'rpc-read-file-success/meta.json').write_text('{')
        red('a pi case meta.json unreadable',lambda:(pi/'rpc-read-file-success/meta.json').write_text((PROTOCOL/'pi/1.8.0/rpc-read-file-success/meta.json').read_text()))

# M4-T11 S2-b4: the live recordings on the agent snapshot C'' (record.py --cases --agent-snapshot): a group of their own
# (binding_failures requires one snapshot per group, and the C' recordings above bind C'), each provenance held to what
# LIVE's are (S2B3-R-100/300/301), claude's included: its help and its case run by the block's launcher.
LIVE_CPP=('claude/2.1.346','codex/0.177.3','pi/1.10.0')
C2346,C2177,P2110='live:claude/2.1.346','live:codex/0.177.3','live:pi/1.10.0'

def live_cpp_bindings()->dict[str,dict]:
    return {f'live:{v}':json.loads((PROTOCOL/v/'provenance.json').read_text()) for v in LIVE_CPP}

def registration_cpp(provs:dict[str,dict])->tuple[dict,str]|None:
    """The snapshot.json the C'' provenances name and its sha256, when this host has it (read only); else a stand-in
    built from the provenances (registration_stand_in reads its block from the claude entry)."""
    import hashlib
    p=Path(provs[C2346]['agent_snapshot']['path'])/'snapshot.json'
    if not p.is_file():return registration_stand_in({'claude/2.1.333':provs[C2346],**provs})
    raw=p.read_bytes();return json.loads(raw),hashlib.sha256(raw).hexdigest()

LIVE_CPP_MUTANTS=[
    ('claude help_argv names a launcher outside the snapshot',[(C2346,('help_argv',0),'/usr/local/bin/claude')]),
    ('claude help_argv another probe',[(C2346,('help_argv',),lambda a:a[:1]+['--version'])]),
    ('claude help_sha256 only',[(C2346,('help_sha256',),flip)]),
    ('claude help file after',[(C2346,('help_files','help.txt','sha256_after'),flip)]),
    ('claude identity after the recording changed',[(C2346,('identity_after','implementation_sha256'),flip)]),
    ('claude launcher hash everywhere in its provenance',[(C2346,path,flip) for path in
                                                          (('launcher_sha256',),('identity_before','launcher_sha256'),('identity_after','launcher_sha256'))]),
    ('claude recorded_cases naming a case with no directory',[(C2346,('recorded_cases',),lambda c:c+['other-case'])]),
    ('claude closure of the block',[(C2346,('agent_snapshot','closure_sha256'),flip)]),
    ('codex help_argv runs the app-server help for the exec help file',[(C2177,('help_argv',1),'app-server')]),
    ('codex recorded_cases without app-server-read-file-success',[(C2177,('recorded_cases',),lambda c:[x for x in c if x!='app-server-read-file-success'])]),
    ('pi child 4 (the case) as root',[(P2110,('launch','children',3,'uid'),0)]),
    ('pi release another version',[(P2110,('release',),'1.8.0')]),
    ('node hash of one recording',[(P2110,('node_sha256',),flip)]),
]

class LiveSnapshotBindingCpp(unittest.TestCase):
    """S2-b4: the live recordings claude/2.1.346, codex/0.177.3 and pi/1.10.0 bind one agent snapshot, C'' (one
    agent_snapshot block, one node, each agent's relpaths and hashes and, where this host has the registration,
    snapshot.json's), and each provenance holds together: identity before = after, the committed help files' hashes,
    help_argv and every case run by the block's launcher (Pi: node and the shown entry) and Pi's isolation reports."""
    def test_s2b4_the_live_recordings_bind_one_snapshot(self):
        provs=live_cpp_bindings()
        self.assertEqual(sorted(provs),[C2346,C2177,P2110])
        self.assertEqual({p['agent_snapshot']['snapshot_id'] for p in provs.values()},{'snap-20261214-42be009140b6'})
        self.assertEqual(binding_failures(provs),[]);self.assertEqual(live_failures(provs),[])
        self.assertEqual(binding_failures(provs,registration_cpp(provs)),[])
    def test_s2b4_every_live_mutant_turns_the_check_red(self):
        provs=live_cpp_bindings();reg=registration_cpp(provs)
        def failures(ps:dict[str,dict])->set[str]:
            return set(binding_failures(ps,reg))|set(live_failures(ps))
        self.assertEqual(failures(provs),set())
        for name,edits in LIVE_CPP_MUTANTS:
            with self.subTest(mutant=name):self.assertTrue(failures(changed(provs,*edits)),name)
    def test_s2b4_a_claude_case_run_by_another_launcher_is_red(self):
        # On a copy of the claude live version directory: its case's meta.json run by a launcher outside the block.
        t=tempfile.TemporaryDirectory(prefix='hoh-faults-live-cpp-',dir=scratch_parent());self.addCleanup(t.cleanup);root=Path(t.name)
        shutil.copytree(PROTOCOL/'claude/2.1.346',root/'claude/2.1.346')
        live={C2346:live_cpp_bindings()[C2346]};self.assertEqual(live_failures(live,root),[])
        f=root/'claude/2.1.346/read-file-success/meta.json';m=json.loads(f.read_text())
        f.write_text(json.dumps(m|{'argv':['/usr/local/bin/claude',*m['argv'][1:]]}))
        self.assertTrue(live_failures(live,root))

class RuleTable(unittest.TestCase):
    """ADR-045 S2-b2 item 13: decision 6's rule table cites the re-recordings on the snapshot versions row by row; each
    cited line exists and has the row's shape and tag (a negative or record-only row's lines carry none), every positive
    row cites a recording of the snapshot version or says it has none, and every snapshot recording is cited."""
    def test_s2b2_13_every_snapshot_agent_has_a_recording(self):
        self.assertEqual(sorted(snapshot_versions()),['claude','codex','pi'])
        ids={json.loads((FAULTS/a/v/'provenance.json').read_text())['agent_snapshot']['snapshot_id'] for a,v in snapshot_versions().items()}
        self.assertEqual(len(ids),1,ids)
    def test_s2b2_13_each_cited_line_has_its_row_s_shape_and_tag(self):
        self.assertEqual(citation_failures(ADR.read_text()),[])
    def test_s2b2_fix2_200_every_unpinned_citation_mutant_turns_the_table_check_red(self):
        text=ADR.read_text();before=set(citation_failures(text))
        for name,old,new in CITATION_MUTANTS:
            with self.subTest(mutant=name):self.assertTrue(set(citation_failures(mutate(text,old,new)))-before,name)
    def test_s2b2_13_positive_rows_cite_the_snapshot_versions(self):
        versions=snapshot_versions();cases=set()
        for family,rule,tag,cell in rule_rows():
            agent=agent_of(family);cites,_,_=parse_citations(cell,agent,versions[agent])
            snap=[c for c in cites if c.case.parts[:3]==('_provider-faults',agent,versions[agent])];cases|={(agent,c.case.name) for c in snap}
            if tag in TAGS:
                with self.subTest(row=family,cell=cell[:80]):self.assertTrue(snap or '无录制' in cell,cell)
        recorded={(a,d.name) for a,v in versions.items() for d in (FAULTS/a/v).iterdir() if d.is_dir()}
        self.assertEqual(recorded-cases,set())

class SnapshotBinding(unittest.TestCase):
    """S2B2-R-201: the fault re-recordings and the snapshot probe fixture bind one agent snapshot -- one agent_snapshot
    block (path, id, closure, snapshot.json hash) and one node, the id's suffix the closure's prefix, Claude's launcher
    its implementation, each agent's hashes the same wherever they appear and, where this host has the registration,
    equal to snapshot.json's."""
    def test_s2b2_fix2_201_the_committed_provenances_bind_one_snapshot(self):
        provs=committed_bindings()
        self.assertEqual(sorted(provs),['claude/2.1.333','codex/0.174.0','pi/1.8.0','probe:codex/0.174.0'])
        self.assertEqual(binding_failures(provs),[])
    def test_s2b2_fix2_201_the_registration_on_this_host_matches_when_present(self):
        provs=committed_bindings();reg=registration_on_this_host(provs)
        if reg is None:self.skipTest('the registered agent snapshot is not on this host')
        self.assertEqual(binding_failures(provs,reg),[])
    def test_s2b2_fix2_201_every_binding_mutant_turns_the_check_red(self):
        provs=committed_bindings();reg=registration_on_this_host(provs) or registration_stand_in(provs)
        self.assertEqual(binding_failures(provs,registration_stand_in(provs)),[])
        for name,edits in BINDING_MUTANTS:
            with self.subTest(mutant=name):self.assertTrue(set(binding_failures(changed(provs,*edits)))-set(binding_failures(provs)),name)
        for name,edits in REGISTRATION_MUTANTS:
            with self.subTest(mutant=name):
                self.assertEqual(binding_failures(changed(provs,*edits)),[],f'{name} is meant to need the registration')
                self.assertTrue(set(binding_failures(changed(provs,*edits),reg))-set(binding_failures(provs,reg)),name)

class AdoptionWording(unittest.TestCase):
    """S2B2-R-207: ADR-045 records the lead's adoption of the three Codex 0.174.0 rows (2026-12-05 19:55 UTC), the
    status line names S2-b1 merged and S2-b2 under review, and the revision record lists S2-b2's table changes."""
    def test_s2b2_fix2_207_the_adopted_rows_status_line_and_revision_record(self):
        text=ADR.read_text()
        added=[cell for family,rule,tag,cell in rule_rows(text) if 'S2-b2 依录制新增' in cell]
        self.assertEqual(len(added),3,added)
        for cell in added:
            with self.subTest(cell=cell[:60]):
                self.assertNotIn('待 lead 确认',cell);self.assertIn('lead 2026-12-05 19:55 UTC 采纳',cell)
        status=text.splitlines()[2]
        self.assertTrue(status.startswith('状态：'),status)
        self.assertIn('S2-b1 已合并',status);self.assertIn('S2-b2 审查中',status);self.assertNotIn('S2-b、',status)
        record=text[text.index('## 修订记录'):]
        self.assertIn('### S2-b2 实施（规则表改指与新增行）',record)
        self.assertNotIn('待 lead 确认',text[text.index('## 移交与待确认项'):text.index('## 修订记录')])

if __name__=='__main__':unittest.main()
