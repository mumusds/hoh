import contextlib,fcntl,io,json,os,re,shutil,signal,subprocess,sys,tempfile,time,unittest
from pathlib import Path
from unittest.mock import patch
from helpers import ROOT,init_repository,install_m4_stand_in,load_json,json_file
from common import Terminated,execute,install_interrupt_handlers,ref_for,restore_handlers,safe_path,terminate_group
from candidate import verify,freeze
from agent_task import command_for,inspect_output
from common import flag_supported
from render_prompt import render
import run_check

# What tools/run_check.py sets for the check it runs (agent_task.py and the product scripts read them).
from agent_task import CHECK_VARIABLES as CHECK_VARS
FAKE=r"""#!/usr/bin/env python3
import json,os,sys,time
name=os.path.basename(sys.argv[0]);args=sys.argv[1:]
if name=='grok' and os.getenv('FAKE_MODE')=='old-grok' and '--background-wait-timeout' in args:
 print("error: unexpected argument '--background-wait-timeout' found",file=sys.stderr);sys.exit(2)
if '--help' in args:
 print('--json --dangerously-bypass-approvals-and-sandbox --skip-git-repo-check --output-format --verbose --dangerously-skip-permissions --mode --session-dir --approve --no-lens --model --prompt-file --always-approve --input-format --print');sys.exit(0)
if '--version' in args:print('MOCK_AGENT_VERSION');sys.exit(0)
# Grok takes its prompt from the file --prompt-file names (the bridge passes /dev/stdin).
data=open(args[args.index('--prompt-file')+1],'rb').read() if name=='grok' else sys.stdin.buffer.read()
if os.environ.get('FAKE_TRACE'):
 open(os.environ['FAKE_TRACE'],'w').write(json.dumps({'argv':args,'stdin':data.decode(),'env':sorted(k for k in os.environ if k.startswith(('CLAUDE','CODEX','HOH_','ANTHROPIC','AI_'))),'hoh':{k:v for k,v in os.environ.items() if k.startswith('HOH_')},'pi_offline':os.environ.get('PI_OFFLINE')}))
mode=os.getenv('FAKE_MODE','ok')
print('mock diagnostic',file=sys.stderr)
if mode=='exit-error':sys.exit(7)
if mode=='malformed':print('NOT JSON');sys.exit(0)
if mode=='timeout':time.sleep(60)
if mode=='no-terminal':print(json.dumps({'type':'message','text':'done'}));sys.exit(0)
if name=='codex':
 print(json.dumps({'type':'thread.started','thread_id':'mock-thread'}))
 print(json.dumps({'type':'turn.failed' if mode=='semantic-error' else 'turn.completed','usage':{}}))
elif name=='claude':print(json.dumps({'type':'result','subtype':'success','is_error':mode=='semantic-error','session_id':'mock-claude','result':os.getenv('FAKE_RESULT','')}))
elif name=='agy':
 # agy 1.5.17 print mode: --input-format stream-json reads {"event":"user","message":{"role":"user","content":...}} lines.
 m=json.loads(data.decode().splitlines()[0])
 assert m['event']=='user' and m['message']['role']=='user' and isinstance(m['message']['content'],str),m
 cid='mock-agy'
 print(json.dumps({'event':'init','conversation_id':cid,'init':{'model':'agy-mock','cwd':os.getcwd(),'tools':[]}}))
 print(json.dumps({'event':'step_update','step_update':{'conversation_id':cid,'step_index':1,'state':'DONE','step_type':'agent_response','text_delta':'done'}}))
 print(json.dumps({'event':'result','result':{'conversation_id':cid,'status':'ERROR' if mode=='semantic-error' else 'SUCCESS','response':os.getenv('FAKE_RESULT','done'),'num_turns':1}}))
elif name=='grok':
 print(json.dumps({'type':'system','subtype':'init','session_id':'mock-grok','model':'grok-mock'}))
 print(json.dumps({'type':'assistant','message':{'role':'assistant','content':[{'type':'text','text':'done'}]},'session_id':'mock-grok'}))
 print(json.dumps({'type':'result','subtype':'error_during_execution' if mode=='semantic-error' else 'success','is_error':mode=='semantic-error','result':os.getenv('FAKE_RESULT','done'),'session_id':'mock-grok'}))
else:
 print(json.dumps({'type':'message_end','message':{'content':'Unicode \u2028 record not separator','stopReason':'error' if mode=='semantic-error' else 'stop'}},ensure_ascii=False))
 print(json.dumps({'type':'agent_end'}))
"""

def pi_project(root:Path,installed:str|None,locked:str|None,version:str='1.0.0',source:str|None=None)->None:
    """A project whose .pi/settings.json lists pi-demo, optionally installed under .pi/npm and recorded in the plugin lock."""
    (root/'.pi').mkdir(exist_ok=True);(root/'.pi/settings.json').write_text(json.dumps({'packages':[source or 'npm:pi-demo@1.0.0']}))
    if installed is not None:
        (root/'.pi/npm/node_modules/pi-demo').mkdir(parents=True,exist_ok=True)
        (root/'.pi/npm/package-lock.json').write_text(json.dumps({'packages':{'node_modules/pi-demo':{'version':version,'integrity':installed}}}))
    if locked is not None:
        (root/'.hoh-dev').mkdir(exist_ok=True)
        (root/'.hoh-dev/plugin-lock.json').write_text(json.dumps({'plugins':{'demo':{'package':'pi-demo','version':'1.0.0','integrity':locked,'state':'INSTALLED'}}}))

class PiPackages(unittest.TestCase):
    """M0R3-05: project packages Pi would load must be the installations the plugin lock verified."""
    def setUp(self):
        self.t=tempfile.TemporaryDirectory();self.addCleanup(self.t.cleanup);self.root=Path(self.t.name)
    def verify(self):
        from install_pi_plugins import verify_installed
        return verify_installed(self.root)
    def test_no_project_settings(self):self.assertEqual(self.verify(),{'verified':[],'absent':[],'problems':[]})
    def test_verified_installation(self):
        pi_project(self.root,installed='sha512-PINNED',locked='sha512-PINNED');self.assertEqual(self.verify(),{'verified':['pi-demo'],'absent':[],'problems':[]})
    def test_absent_package_is_not_a_problem(self):
        # With PI_OFFLINE=1 Pi skips a missing package instead of installing it; plugins are degradable.
        pi_project(self.root,installed=None,locked=None);self.assertEqual(self.verify(),{'verified':[],'absent':['pi-demo'],'problems':[]})
    def test_problems(self):
        for kwargs,needle in [({'installed':'sha512-TAMPERED','locked':'sha512-PINNED'},'integrity'),({'installed':'sha512-PINNED','locked':None},'plugin lock'),
                              ({'installed':'sha512-PINNED','locked':'sha512-PINNED','version':'2.0.0'},'version'),
                              ({'installed':None,'locked':None,'source':'git:github.com/x/pi-demo'},'not an npm')]:
            with self.subTest(**kwargs):
                shutil.rmtree(self.root/'.pi',ignore_errors=True);shutil.rmtree(self.root/'.hoh-dev',ignore_errors=True)
                pi_project(self.root,**kwargs);r=self.verify()
                self.assertEqual(r['verified'],[]);self.assertTrue(any(needle in p for p in r['problems']),r)
    def test_repository_packages_verified(self):
        # The checked-in .pi/settings.json against this VM's installation (skipped where plugins are not installed).
        from install_pi_plugins import verify_installed
        if not (ROOT/'.pi/npm/package-lock.json').is_file():self.skipTest('Pi packages not installed here')
        self.assertEqual(verify_installed(ROOT)['problems'],[])

SESSION_MARKERS=('HOH_BOOTSTRAP_PARENT','HOH_DELEGATED_TASK','HOH_TOP_LEVEL_SESSION')
class NativeBridge(unittest.TestCase):
    def setUp(self):
        self.t=tempfile.TemporaryDirectory(prefix='hoh mock 中文 ');self.addCleanup(self.t.cleanup);self.root=Path(self.t.name)
        self.bin=self.root/'bin';self.bin.mkdir()
        for name in ['codex','claude','pi','grok','agy']:
            p=self.bin/name;p.write_text(FAKE);p.chmod(0o755)
        self.prompt=self.root/'prompt with spaces.md';self.prompt.write_text('真实Unicode input，不是产品验收。')
        # Outside any check: run_check's variables would send the mock sessions into that check's evidence.
        # Nor inside a session: a session's own markers would make --top-level refuse (SAR-07).
        outside={k:v for k,v in os.environ.items() if k not in CHECK_VARS and k not in SESSION_MARKERS}
        self.env=outside|{'PATH':str(self.bin)+os.pathsep+os.environ.get('PATH',''),'FAKE_TRACE':str(self.root/'trace.json'),'PYTHONDONTWRITEBYTECODE':'1'}
    def bridge(self,agent='codex',mode='ok',timeout='10'):
        env=self.env|{'FAKE_MODE':mode};out=self.root/'attempt'
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent',agent,'--prompt-file',str(self.prompt),'--cwd',str(self.root),'--output-dir',str(out),'--timeout',timeout],capture_output=True,text=True,env=env,timeout=20)
        return p,out
    def test_codex_real_subprocess_mock(self):
        p,out=self.bridge();self.assertEqual(p.returncode,0,p.stderr);r=load_json(out/'attempt.json');self.assertFalse(r['product_accepted']);self.assertEqual(r['status'],'NATIVE_TURN_COMPLETED');self.assertIn('mock diagnostic',(out/'stderr.log').read_text())
    def test_stdin_unicode_and_spaces(self):
        p,_=self.bridge();self.assertEqual(p.returncode,0,p.stderr);t=load_json(self.root/'trace.json');self.assertTrue(t['stdin'].startswith('[HOH_DELEGATED_TASK]'));self.assertTrue(t['stdin'].endswith(self.prompt.read_text()));self.assertEqual(t['argv'][-1],'-')
    def test_pi_json_one_shot(self):
        p,out=self.bridge(agent='pi');self.assertEqual(p.returncode,0,p.stderr);self.assertIn('--approve',load_json(out/'attempt.json')['argv'])
        # LEAK-S5H: pi-lens's turn-end test runner ran cargo test outside the test slot and left hosts running; a
        # delegated Pi starts with it disabled whenever its help offers --no-lens.
        self.assertIn('--no-lens',load_json(out/'attempt.json')['argv'])
        # M0R3-05: Pi starts with PI_OFFLINE=1, so it never installs configured packages outside the integrity guard.
        self.assertEqual(load_json(self.root/'trace.json')['pi_offline'],'1');self.assertEqual(load_json(out/'attempt.json')['pi_packages']['problems'],[])
    def test_pi_refuses_unverified_project_package(self):
        pi_project(self.root,installed='sha512-TAMPERED',locked='sha512-PINNED')
        p,out=self.bridge(agent='pi');self.assertEqual(p.returncode,78,p.stderr);self.assertIn('pi-demo',p.stderr);self.assertFalse(out.exists())
        self.assertFalse((self.root/'trace.json').exists())
    def test_grok_headless_message_stream(self):
        # Grok's headless mode: the prompt through --prompt-file (here stdin), Claude-style messages, a final result.
        p,out=self.bridge(agent='grok');self.assertEqual(p.returncode,0,p.stderr);r=load_json(out/'attempt.json')
        self.assertEqual(r['status'],'NATIVE_TURN_COMPLETED');self.assertEqual(r['session_ids'],['mock-grok']);self.assertEqual(r['resolved_models'],['grok-mock'])
        argv=r['argv'];self.assertEqual(argv[argv.index('--prompt-file')+1],'/dev/stdin');self.assertEqual(argv[argv.index('--output-format')+1],'streaming-messages-json')
        self.assertIn('--always-approve',argv)
        t=load_json(self.root/'trace.json');self.assertTrue(t['stdin'].startswith('[HOH_DELEGATED_TASK]'));self.assertTrue(t['stdin'].endswith(self.prompt.read_text()))
    def test_the_bridge_tests_run_outside_any_check(self):
        # A self-test run inside a check, or in a reviewer's shell, inherits run_check's variables: the bridge tests
        # must neither write into that check's evidence nor meet the bridge's in-check refusal.
        ev=self.root/'outer-evidence';ev.mkdir()
        outer={'HOH_EVIDENCE_DIR':str(ev),'HOH_CHECK_ID':'static','HOH_CANDIDATE_ID':'CAND-'+'c'*64,'HOH_SPEC_SHA256':'d'*64,
               'HOH_CANDIDATE_FILE':str(self.root/'candidate.json'),'HOH_CHECK_RECORD_ID':'r-1'}
        self.assertEqual(set(outer),set(CHECK_VARS))
        with patch.dict(os.environ,outer):
            self.setUp()
        self.assertFalse(set(CHECK_VARS)&self.env.keys())
        # Grok would be refused inside a check; codex would record its session there (TB-02).
        for agent in ['grok','codex']:
            p,out=self.bridge(agent=agent);self.assertEqual(p.returncode,0,p.stderr);shutil.rmtree(out)
        self.assertEqual(list(ev.iterdir()),[])
    def test_a_native_session_never_sees_the_check_it_runs_in(self):
        # TB-04: the bridge itself records the session in the check; the agent it starts gets none of run_check's
        # variables, so a product script it runs (static.sh, cargo test) cannot write into that check's evidence.
        ev=self.root/'evidence';ev.mkdir()
        outer={'HOH_EVIDENCE_DIR':str(ev),'HOH_CHECK_ID':'adapter-live','HOH_CANDIDATE_ID':'CAND-'+'a'*64,'HOH_SPEC_SHA256':'b'*64,
               'HOH_CANDIDATE_FILE':str(self.root/'candidate.json'),'HOH_CHECK_RECORD_ID':'r-1'}
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','codex','--prompt-file',str(self.prompt),'--cwd',str(self.root),'--output-dir',str(self.root/'a3'),'--timeout','10'],
                         capture_output=True,text=True,env=self.env|outer,timeout=20)
        self.assertEqual(p.returncode,0,p.stderr)
        seen=set(load_json(self.root/'trace.json')['env'])
        self.assertFalse(set(CHECK_VARS)&seen,seen);self.assertIn('HOH_BOOTSTRAP_PARENT',seen)
        self.assertEqual([s['session_id'] for s in load_json(ev/'live-sessions.json')['sessions']],['mock-thread'])
        self.assertTrue(set(CHECK_VARS)<=set(load_json(self.root/'a3/attempt.json')['env_removed']))
    def test_the_bundle_self_test_unsets_every_check_variable(self):
        # TB-03, TB-06: scripts/check.sh --bundle, run in a copy whose python3 records how it was started, starts the
        # unittest run without any of run_check's variables.
        (self.root/'scripts').mkdir();shutil.copy(ROOT/'scripts/check.sh',self.root/'scripts/check.sh')
        # check.sh --bundle sources the shared D4 lock guard (C5-FIX3 (e)); its m4measure call is the recorder too.
        (self.root/'scripts/product').mkdir();shutil.copy(ROOT/'scripts/product/m4shared.sh',self.root/'scripts/product/m4shared.sh')
        calls=self.root/'calls.jsonl';recorder=self.bin/'recorder.py'
        recorder.write_text('import json,os,sys\nopen(os.environ["CALLS"],"a").write(json.dumps({"argv":sys.argv[1:],"env":sorted(os.environ)})+"\\n")\n')
        # A shell shim, not a shebang with the interpreter's path: that path may hold spaces (TB-08).
        import shlex
        (self.bin/'python3').write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} {shlex.quote(str(recorder))} "$@"\n')
        (self.bin/'python3').chmod(0o755)
        outer=dict.fromkeys(CHECK_VARS,'x')|{'CALLS':str(calls)}
        p=subprocess.run(['bash',str(self.root/'scripts/check.sh'),'--bundle'],capture_output=True,text=True,env=self.env|outer,timeout=20)
        self.assertEqual(p.returncode,0,p.stderr)
        runs=[json.loads(l) for l in calls.read_text().splitlines()]
        [unittest_run]=[r for r in runs if r['argv'][:2]==['-m','unittest']]
        self.assertFalse(set(CHECK_VARS)&set(unittest_run['env']),unittest_run['env'])
        self.assertTrue(all(set(CHECK_VARS)<=set(r['env']) for r in runs if r is not unittest_run),'the other steps keep the environment')
    def test_grok_waits_for_its_background_work_as_long_as_the_bridge_does(self):
        # BT-02: headless Grok stops its background tasks 600 s after a turn ends unless --background-wait-timeout says
        # otherwise (grok 1.0.92; attempt df2c4c5c died so); the bridge's own --timeout is the limit that applies.
        for timeout,wait in (('10','10'),('0.5','1'),('3600','3600')):
            with self.subTest(timeout=timeout):
                shutil.rmtree(self.root/'attempt',ignore_errors=True)
                p,out=self.bridge(agent='grok',timeout=timeout);self.assertEqual(p.returncode,0,p.stderr);argv=load_json(out/'attempt.json')['argv']
                self.assertEqual(argv[argv.index('--background-wait-timeout')+1],wait)
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','grok','--prompt-file',str(self.prompt),'--timeout','90.5','--dry-run'],capture_output=True,text=True,env=self.env)
        argv=json.loads(p.stdout)['argv'];self.assertEqual(argv[argv.index('--background-wait-timeout')+1],'91')
    def test_a_grok_without_the_background_wait_flag_is_refused_before_it_starts(self):
        # The flag is hidden from grok --help, so the bridge probes it; without it long background work would be lost.
        p,out=self.bridge(agent='grok',mode='old-grok');self.assertEqual(p.returncode,78,p.stderr)
        self.assertIn('--background-wait-timeout',p.stderr);self.assertFalse(out.exists());self.assertFalse((self.root/'trace.json').exists())
    def review(self,result,role='reviewer'):
        env=self.env|{'FAKE_RESULT':result};out=self.root/'review';shutil.rmtree(out,ignore_errors=True)
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','claude','--role',role,'--prompt-file',str(self.prompt),'--cwd',str(self.root),'--output-dir',str(out),'--timeout','10'],
                         capture_output=True,text=True,env=env,timeout=20)
        return p,out,json.loads(p.stdout.splitlines()[-1])
    def test_a_review_outside_a_check_captures_its_report_block(self):
        # BT-01: without --report-out (which needs run_check's candidate binding) the pointer said "report": null and the
        # lead parsed stdout.jsonl by hand. The agent's block is kept as it gave it, unbound: a claim, not the independent report.
        p,out,pointer=self.review(REPORT_BLOCK);self.assertEqual(p.returncode,0,p.stderr)
        self.assertEqual(pointer['report'],None);self.assertEqual(pointer['hoh_report'],str(out/'hoh-report.json'))
        self.assertEqual(load_json(out/'hoh-report.json'),json.loads(agent_report_body(REPORT_BLOCK)))
        self.assertNotIn('hoh_report_error',load_json(out/'attempt.json'))
    def test_a_review_without_a_usable_block_says_why_and_still_completes(self):
        for result,reason in (('All good, PASS.','no ```hoh-report'),(REPORT_BLOCK.replace('"role"','"session_id": "x", "role"',1),'may only contain'),
                              (REPORT_BLOCK,'differs from --role'),
                              # L10-01: a block nested past Python's recursion limit is a bad block, not a bridge failure.
                              ('```hoh-report\n{"role": "reviewer", "status": "PASS", "scope": [], "findings": '+'['*1100+']'*1100+'}\n```','too deeply nested')):
            role='qa' if reason=='differs from --role' else 'reviewer'
            with self.subTest(reason=reason):
                p,out,pointer=self.review(result,role=role);self.assertEqual(p.returncode,0,p.stderr)
                self.assertIsNone(pointer['hoh_report']);self.assertFalse((out/'hoh-report.json').exists())
                self.assertIn(reason,load_json(out/'attempt.json')['hoh_report_error']);self.assertIn(reason,p.stderr)
    def test_other_roles_capture_no_report_block(self):
        p,out,pointer=self.review(REPORT_BLOCK,role='developer');self.assertEqual(p.returncode,0,p.stderr)
        self.assertIsNone(pointer['hoh_report']);self.assertFalse((out/'hoh-report.json').exists())
        self.assertNotIn('hoh_report_error',load_json(out/'attempt.json'))
    def test_agy_print_mode_stream(self):
        # agy (Antigravity CLI, bootstrap helper like Grok) takes the prompt as one stream-json user message on stdin.
        p,out=self.bridge(agent='agy');self.assertEqual(p.returncode,0,p.stderr);r=load_json(out/'attempt.json')
        self.assertEqual(r['status'],'NATIVE_TURN_COMPLETED');self.assertEqual(r['session_ids'],['mock-agy']);self.assertEqual(r['resolved_models'],['agy-mock'])
        t=load_json(self.root/'trace.json');lines=t['stdin'].splitlines();self.assertEqual(len(lines),1)
        m=json.loads(lines[0]);self.assertEqual((m['event'],m['message']['role']),('user','user'))
        self.assertTrue(m['message']['content'].startswith('[HOH_DELEGATED_TASK]'));self.assertTrue(m['message']['content'].endswith(self.prompt.read_text()))
        self.assertEqual(r['argv'][-1],'-p=');self.assertIn('--dangerously-skip-permissions',r['argv'])
    def test_agy_error_result_fails_the_turn_despite_a_zero_exit(self):
        p,out=self.bridge(agent='agy',mode='semantic-error');self.assertEqual(p.returncode,1,p.stderr);r=load_json(out/'attempt.json')
        self.assertEqual((r['status'],r['exit_code'],r['terminal_observed'],r['native_error_observed']),('NATIVE_FAILED',0,True,True))
    def test_agy_final_text_is_the_result_response(self):
        p=self.raw({'event':'step_update','step_update':{'conversation_id':'c','state':'DONE','text_delta':REPORT_BLOCK}},{'event':'result','result':{'conversation_id':'c','status':'SUCCESS','response':'last'}})
        o=inspect_output('agy',p);self.assertEqual(o['_final_text'],'last');self.assertEqual(o['session_ids'],['c']);self.assertTrue(o['terminal_observed'])
        p=self.raw({'event':'result','result':{'conversation_id':'c','status':'SUCCESS','response':REPORT_BLOCK}},{'event':'result','result':{'conversation_id':'c','status':'SUCCESS'}})
        self.assertEqual(inspect_output('agy',p)['_final_text'],'')
    def test_agy_result_that_is_not_an_object_fails_the_turn(self):
        # BTA-002: a malformed result body is a failed turn, not a bridge crash.
        o=inspect_output('agy',self.raw({'event':'result','result':'oops'}))
        self.assertTrue(o['terminal_observed']);self.assertTrue(o['native_error_observed']);self.assertEqual(o['_final_text'],'')
    def test_agy_refuses_a_prompt_that_is_not_utf8(self):
        # BTA-001: refused as a usage error before any attempt directory exists.
        bad=self.root/'bad.md';bad.write_bytes(b'\xff\xfe review')
        out=self.root/'attempt-bad'
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','agy','--role','reviewer','--prompt-file',str(bad),'--cwd',str(self.root),'--timeout','10','--output-dir',str(out)],
                         capture_output=True,text=True,env=self.env,timeout=20)
        self.assertEqual(p.returncode,2,p.stderr);self.assertIn('UTF-8',p.stderr);self.assertFalse(out.exists())
    def test_agy_command(self):
        c=command_for('agy',self.root,'gemini-x');self.assertEqual(c[0],'agy');self.assertEqual(c[-1],'-p=');self.assertEqual(c[-3:-1],['--model','gemini-x'])
        for flag in ['--input-format','--output-format','--dangerously-skip-permissions']:self.assertIn(flag,c)
        with self.assertRaisesRegex(ValueError,'--input-format'):command_for('agy',self.root,None,'--output-format --dangerously-skip-permissions --print')
    def test_grok_error_result_fails_the_turn_despite_a_zero_exit(self):
        p,out=self.bridge(agent='grok',mode='semantic-error');self.assertEqual(p.returncode,1,p.stderr);r=load_json(out/'attempt.json')
        self.assertEqual((r['status'],r['exit_code'],r['terminal_observed'],r['native_error_observed']),('NATIVE_FAILED',0,True,True))
    def test_a_live_check_refuses_an_agent_its_session_schema_does_not_accept(self):
        # TG-01: live-sessions.json may only name agents contracts/live-session.schema.json accepts; Grok is not one.
        # BTA-004: agy is a bootstrap helper too.
        for agent in ['grok','agy']:
            with self.subTest(agent=agent):
                ev=self.root/f'evidence-{agent}';ev.mkdir()
                p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent',agent,'--role','reviewer','--prompt-file',str(self.prompt),'--cwd',str(self.root),'--timeout','10'],
                                 capture_output=True,text=True,env=self.env|{'HOH_EVIDENCE_DIR':str(ev),'HOH_CHECK_ID':'independent-review','HOH_CANDIDATE_ID':'CAND-'+'a'*64},timeout=20)
                self.assertEqual(p.returncode,64,p.stderr);self.assertIn('live-session.schema.json',p.stderr)
                self.assertEqual(list(ev.iterdir()),[]);self.assertFalse((self.root/'trace.json').exists())
    def test_native_nonzero(self):
        p,out=self.bridge(mode='exit-error');self.assertEqual(p.returncode,7);self.assertEqual(load_json(out/'attempt.json')['status'],'NATIVE_FAILED')
    def test_semantic_failure_zero_exit(self):p,_=self.bridge(mode='semantic-error');self.assertNotEqual(p.returncode,0)
    def test_missing_terminal(self):p,_=self.bridge(mode='no-terminal');self.assertNotEqual(p.returncode,0)
    def test_malformed_json(self):p,_=self.bridge(mode='malformed');self.assertNotEqual(p.returncode,0)
    def test_timeout_record(self):
        p,out=self.bridge(mode='timeout',timeout='0.15');self.assertEqual(p.returncode,124);self.assertTrue(load_json(out/'attempt.json')['timed_out'])
    def test_model_no_shell_interpolation(self):
        model='name; touch /tmp/SHOULD_NOT_RUN';c=command_for('codex',self.root,model);self.assertIn(model,c);self.assertEqual(c[-1],'-')
    def test_unsupported_native_flags(self):
        with self.assertRaisesRegex(ValueError,'unsupported'):command_for('codex',self.root,None,'--json')
    def test_claude_command(self):
        c=command_for('claude',self.root,None);self.assertIn('-p',c);self.assertIn('--verbose',c);self.assertIn('stream-json',c)
        c=command_for('grok',self.root,'grok-x');self.assertEqual(c[:3],['grok','--prompt-file','/dev/stdin']);self.assertEqual(c[-2:],['--model','grok-x'])
        with self.assertRaisesRegex(ValueError,'--always-approve'):command_for('grok',self.root,None,'--prompt-file --output-format')
        # A Pi without the pi-lens extension gets no --no-lens (its CLI would refuse an unknown flag).
        self.assertNotIn('--no-lens',command_for('pi',self.root,None,'--mode --session-dir --approve'))
        self.assertIn('--no-lens',command_for('pi',self.root,None,'--mode --session-dir --no-lens'))
    def test_top_level_restricted_to_coordinator_roles(self):
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','codex','--prompt-file',str(self.prompt),'--role','qa','--top-level','--dry-run'],capture_output=True,text=True,env=self.env)
        self.assertEqual(p.returncode,2)
    def test_nested_top_level_refused(self):
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','claude','--prompt-file',str(self.prompt),'--role','developer','--top-level','--dry-run'],capture_output=True,text=True,env=self.env|{'HOH_BOOTSTRAP_PARENT':'outer'})
        self.assertEqual(p.returncode,2);self.assertIn('already inside bootstrap session',p.stderr)
    def test_parent_session_variables_not_inherited(self):
        parent={'CLAUDECODE':'1','CLAUDE_CODE_SESSION_ID':'parent','CLAUDE_CODE_MESSAGING_TOKEN':'secret','CLAUDE_CODE_MESSAGING_SOCKET':'/tmp/s',
                'CLAUDE_CODE_ENTRYPOINT':'cli','CODEX_SANDBOX':'seatbelt','AI_AGENT':'claude-code_x','CLAUDE_CODE_USE_BEDROCK':'1','ANTHROPIC_MODEL':'m',
                'CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS':'1'}
        self.env=self.env|parent;p,out=self.bridge(agent='claude');self.assertEqual(p.returncode,0,p.stderr)
        seen=set(load_json(self.root/'trace.json')['env'])
        removed={'CLAUDECODE','CLAUDE_CODE_SESSION_ID','CLAUDE_CODE_MESSAGING_TOKEN','CLAUDE_CODE_MESSAGING_SOCKET','CLAUDE_CODE_ENTRYPOINT','CODEX_SANDBOX'}
        self.assertFalse(seen&(removed|{'AI_AGENT'}))
        self.assertTrue({'CLAUDE_CODE_USE_BEDROCK','ANTHROPIC_MODEL','CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS','HOH_BOOTSTRAP_PARENT'}<=seen)  # config and our marker stay
        self.assertTrue(removed|{'AI_AGENT'}<=set(load_json(out/'attempt.json')['env_removed']))
    def test_only_a_delegated_session_is_marked_delegated(self):
        # SAR-01, SAR-08, SAR-10: a delegated session carries HOH_DELEGATED_TASK=<role> and a HOH_BOOTSTRAP_PARENT that
        # is not the top-level session's; a top-level one carries HOH_TOP_LEVEL_SESSION equal to its own
        # HOH_BOOTSTRAP_PARENT and no HOH_DELEGATED_TASK, even if the shell that starts it had one.
        p,out=self.bridge();self.assertEqual(p.returncode,0,p.stderr)
        hoh=load_json(self.root/'trace.json')['hoh']
        self.assertEqual(hoh['HOH_DELEGATED_TASK'],'developer')
        self.assertEqual(hoh['HOH_BOOTSTRAP_PARENT'],load_json(out/'attempt.json')['attempt_id'])
        self.assertNotIn('HOH_TOP_LEVEL_SESSION',hoh)
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','codex','--role','commander','--top-level','--prompt-file',str(self.prompt),'--cwd',str(self.root),'--output-dir',str(self.root/'top'),'--timeout','10'],
                         capture_output=True,text=True,env=self.env|{'FAKE_MODE':'ok','HOH_DELEGATED_TASK':'qa'},timeout=20)
        self.assertEqual(p.returncode,0,p.stderr)
        hoh=load_json(self.root/'trace.json')['hoh']
        self.assertNotIn('HOH_DELEGATED_TASK',hoh)
        self.assertEqual(hoh['HOH_TOP_LEVEL_SESSION'],hoh['HOH_BOOTSTRAP_PARENT'])
        self.assertEqual(hoh['HOH_BOOTSTRAP_PARENT'],load_json(self.root/'top/attempt.json')['attempt_id'])
        # A delegated session started by that top-level one keeps its id and gets its own parent.
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','codex','--role','reviewer','--prompt-file',str(self.prompt),'--cwd',str(self.root),'--output-dir',str(self.root/'child'),'--timeout','10'],
                         capture_output=True,text=True,env=self.env|{'FAKE_MODE':'ok','HOH_BOOTSTRAP_PARENT':'top-1','HOH_TOP_LEVEL_SESSION':'top-1'},timeout=20)
        self.assertEqual(p.returncode,0,p.stderr)
        hoh=load_json(self.root/'trace.json')['hoh']
        self.assertEqual((hoh['HOH_DELEGATED_TASK'],hoh['HOH_TOP_LEVEL_SESSION']),('reviewer','top-1'))
        self.assertNotEqual(hoh['HOH_BOOTSTRAP_PARENT'],'top-1')
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','codex','--role','','--prompt-file',str(self.prompt),'--dry-run'],capture_output=True,text=True,env=self.env)
        self.assertEqual(p.returncode,2,p.stderr)
    def test_child_sees_parent_marker(self):
        p,out=self.bridge();self.assertEqual(p.returncode,0,p.stderr)
        self.assertEqual(load_json(out/'attempt.json')['cli_version'],'MOCK_AGENT_VERSION')
    def test_existing_attempt_dir_refused(self):
        (self.root/'attempt').mkdir();p,_=self.bridge();self.assertEqual(p.returncode,64)
    def test_attempt_lives_in_check_evidence_dir(self):
        ev=self.root/'evidence';ev.mkdir()
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','claude','--role','qa','--prompt-file',str(self.prompt),'--cwd',str(self.root),'--timeout','10'],
                         capture_output=True,text=True,env=self.env|{'HOH_EVIDENCE_DIR':str(ev),'HOH_CHECK_ID':'independent-qa','HOH_CANDIDATE_ID':'CAND-'+'a'*64},timeout=20)
        self.assertEqual(p.returncode,0,p.stderr);[rec]=list((ev/'attempts').glob('*/attempt.json'));r=load_json(rec)
        self.assertEqual((r['candidate_id'],r['check_id'],r['role']),('CAND-'+'a'*64,'independent-qa','qa'));self.assertEqual(r['stdout_sha256'],ref_for(rec.parent/'stdout.jsonl',rec.parent)['sha256'])
    def test_live_sessions_recorded_under_run_check(self):
        ev=self.root/'evidence';ev.mkdir()
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','claude','--prompt-file',str(self.prompt),'--cwd',str(self.root),'--output-dir',str(self.root/'a2'),'--timeout','10'],
                         capture_output=True,text=True,env=self.env|{'HOH_EVIDENCE_DIR':str(ev),'HOH_CHECK_ID':'adapter-live','HOH_CANDIDATE_ID':'CAND-'+'a'*64},timeout=20)
        self.assertEqual(p.returncode,0,p.stderr);s=load_json(ev/'live-sessions.json')
        self.assertEqual([x['session_id'] for x in s['sessions']],['mock-claude']);self.assertEqual(s['sessions'][0]['cli_version'],'MOCK_AGENT_VERSION')
        from jsonschema import Draft202012Validator
        Draft202012Validator(load_json(ROOT/'contracts/live-session.schema.json')).validate(s)
    def test_whole_token_flag_detection(self):
        self.assertFalse(flag_supported('--model NAME','--mode'));self.assertTrue(flag_supported('  --mode <m>','--mode'))
        with self.assertRaisesRegex(ValueError,'--mode'):command_for('pi',self.root,None,'--model --session-dir')
    def test_assistant_text_not_echoed_user_prompt(self):
        p=self.root/'raw';p.write_text('{"type":"message_end","message":{"role":"user","content":[{"type":"text","text":"HOH_NATIVE_SMOKE_OK"}]}}\n')
        self.assertEqual(inspect_output('pi',p)['assistant_text_tail'],'')
    def test_assistant_text_extraction(self):
        p=self.root/'raw';p.write_text('{"type":"item.completed","item":{"type":"agent_message","text":"HOH_NATIVE_SMOKE_OK"}}\n')
        self.assertEqual(inspect_output('codex',p)['assistant_text_tail'],'HOH_NATIVE_SMOKE_OK')
    def test_claude_failure_output(self):
        p=self.root/'raw';p.write_text('{"type":"result","is_error":true,"subtype":"error_max_turns"}\n');self.assertTrue(inspect_output('claude',p)['native_error_observed'])
        # Grok 1.0.70 reports a turn that could not run (here an unknown --model, observed 2026-11-05) as an error result.
        p.write_text('{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0,"errors":["unknown model id"]}\n');o=inspect_output('grok',p)
        self.assertTrue(o['terminal_observed']);self.assertTrue(o['native_error_observed'])
    def test_the_last_result_alone_is_the_final_text(self):
        # TG-03: a report in an earlier result must not stand in for a last result that carries none.
        for agent in ['claude','grok']:
            p=self.raw({'type':'result','subtype':'success','result':REPORT_BLOCK},{'type':'result','subtype':'success','result':''})
            self.assertEqual(inspect_output(agent,p)['_final_text'],'',agent)
            p=self.raw({'type':'result','subtype':'success','result':REPORT_BLOCK},{'type':'result','subtype':'success'})
            self.assertEqual(inspect_output(agent,p)['_final_text'],'',agent)
    def raw(self,*records):
        p=self.root/'raw';p.write_text(''.join(json.dumps(r)+'\n' for r in records));return p
    def test_pi_session_header_is_the_session_id(self):
        # Pi 1.5.0 JSON mode: first line is the session header {"type":"session","id":...} (print-mode.js, session-manager.js).
        o=inspect_output('pi',self.raw({'type':'session','version':3,'id':'pi-session-1','cwd':'/x'},
                                       {'type':'message_end','message':{'role':'assistant','content':[],'stopReason':'stop'}},{'type':'agent_end'}))
        self.assertEqual(o['session_ids'],['pi-session-1']);self.assertFalse(o['native_error_observed'])
    def test_codex_transient_error_then_completed(self):
        o=inspect_output('codex',self.raw({'type':'thread.started','thread_id':'t'},{'type':'error','message':'Reconnecting... 1/5'},{'type':'turn.completed','usage':{}}))
        self.assertTrue(o['terminal_observed']);self.assertFalse(o['native_error_observed']);self.assertEqual(o['transient_errors'],1)
    def test_codex_errors_without_completion_fail(self):
        o=inspect_output('codex',self.raw({'type':'error','message':'Reconnecting... 5/5'},{'type':'turn.failed','error':{'message':'401'}}))
        self.assertTrue(o['native_error_observed'])
    def test_pi_auto_retry_recovered(self):
        o=inspect_output('pi',self.raw({'type':'message_end','message':{'role':'assistant','content':[],'stopReason':'error'}},
                                       {'type':'auto_retry_start','attempt':1},{'type':'auto_retry_end','success':True,'attempt':1},
                                       {'type':'message_end','message':{'role':'assistant','content':[{'type':'text','text':'ok'}],'stopReason':'stop'}},{'type':'agent_end'}))
        self.assertFalse(o['native_error_observed']);self.assertEqual(o['transient_errors'],1)
    def test_pi_auto_retry_exhausted_fails(self):
        o=inspect_output('pi',self.raw({'type':'auto_retry_start','attempt':3},{'type':'auto_retry_end','success':False,'attempt':3,'finalError':'x'},
                                       {'type':'message_end','message':{'role':'assistant','content':[],'stopReason':'error'}},{'type':'agent_end'}))
        self.assertTrue(o['native_error_observed'])
    def test_final_text_is_complete_last_message(self):
        long='x'*20000+'END'
        o=inspect_output('claude',self.raw({'type':'result','subtype':'success','result':long,'session_id':'s'}))
        self.assertEqual(o['_final_text'],long)
    def test_oversized_json_frame(self):
        # A frame over the bound counts malformed without being parsed (the bound shrunk to 1 MiB here, as it was).
        with patch('agent_task.LINE_LIMIT',1024*1024):
            p=self.root/'raw';p.write_bytes(b'{"text":"'+b'x'*(1024*1024)+b'"}\n');self.assertEqual(inspect_output('pi',p)['malformed_records'],1)
    def test_long_pi_agent_end_record_is_parsed(self):
        # BT-04: pi 1.6.0's terminal agent_end carries the whole message history (1.4 MB in the M3-T05 QA); a valid
        # JSON line over 1 MiB is a record, not a malformed one, so a long pi session still completes.
        history=[{'role':'user','content':[{'type':'text','text':'y'*1024}]}]*1500
        o=inspect_output('pi',self.raw({'type':'session','id':'pi-long'},
                                       {'type':'message_end','message':{'role':'assistant','content':[{'type':'text','text':'done'}],'stopReason':'stop'}},
                                       {'type':'agent_end','messages':history}))
        self.assertGreater((self.root/'raw').stat().st_size,1024*1024+1)
        self.assertEqual((o['malformed_records'],o['records'],o['terminal_observed'],o['native_error_observed']),(0,3,True,False))
    def test_long_invalid_line_is_still_malformed(self):
        p=self.root/'raw';p.write_bytes(b'{"type":"agent_end","messages":"'+b'x'*(2*1024*1024)+b'\n{"type":"agent_end"}\n')
        o=inspect_output('pi',p);self.assertEqual((o['malformed_records'],o['records']),(1,1))
    def test_dry_run_no_attempt_dir(self):
        p=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','codex','--prompt-file',str(self.prompt),'--cwd',str(self.root),'--output-dir',str(self.root/'unused'),'--dry-run'],capture_output=True,text=True,env=self.env)
        self.assertEqual(p.returncode,0,p.stderr);self.assertFalse((self.root/'unused').exists())

def agent_report_body(text:str)->str:return text.split('```hoh-report\n',1)[1].split('\n```',1)[0]

REPORT_BLOCK='Review done.\n```hoh-report\n'+json.dumps({'role':'reviewer','status':'FAIL','scope':['AC-001-01'],'findings':[{'id':'F1','severity':'high','summary':'AC-001-01 FAIL: x'}]})+'\n```\n'

class IndependentReport(unittest.TestCase):
    """--report-out: identity and hashes come from the bridge after the native process exited."""
    def setUp(self):
        self.t=tempfile.TemporaryDirectory(prefix='hoh-report-');self.addCleanup(self.t.cleanup);self.root=Path(self.t.name)
        (self.root/'contracts').mkdir();shutil.copy(ROOT/'contracts/independent-report.schema.json',self.root/'contracts')
        self.att=self.root/'attempt';self.att.mkdir();(self.att/'stdout.jsonl').write_text('{}\n');(self.att/'attempt.json').write_text('{}\n')
        self.env={'HOH_CANDIDATE_ID':'CAND-'+'a'*64,'HOH_SPEC_SHA256':'b'*64}
    def build(self,text,sessions=('s-rev',),role='reviewer',env=None):
        import agent_task
        with patch.object(agent_task,'ROOT',self.root),patch.dict(os.environ,self.env if env is None else env):
            return agent_task.build_report(role,text,list(sessions),self.att/'stdout.jsonl',self.att/'attempt.json')
    def test_report_filled_by_bridge(self):
        r=self.build(REPORT_BLOCK)
        self.assertEqual((r['session_id'],r['candidate_id'],r['spec_sha256'],r['status']),('s-rev','CAND-'+'a'*64,'b'*64,'FAIL'))
        self.assertEqual(r['raw_session'],{'path':'attempt/stdout.jsonl','sha256':ref_for(self.att/'stdout.jsonl',self.root)['sha256']})
        self.assertEqual(r['native_attempt']['path'],'attempt/attempt.json')
    def test_last_block_wins(self):
        first=REPORT_BLOCK.replace('"FAIL"','"PASS"',1)
        self.assertEqual(self.build(first+REPORT_BLOCK)['status'],'FAIL')
    def test_missing_block(self):
        with self.assertRaisesRegex(ValueError,'no ```hoh-report'):self.build('All good, PASS.')
    def test_agent_cannot_supply_identity_or_hashes(self):
        forged=REPORT_BLOCK.replace('"role"','"session_id": "dev", "role"',1)
        with self.assertRaisesRegex(ValueError,'may only contain'):self.build(forged)
    def test_role_mismatch(self):
        with self.assertRaisesRegex(ValueError,'differs from --role'):self.build(REPORT_BLOCK,role='qa')
    def test_needs_exactly_one_session(self):
        with self.assertRaisesRegex(ValueError,'exactly one'):self.build(REPORT_BLOCK,sessions=('a','b'))
    def test_needs_candidate_binding(self):
        with self.assertRaisesRegex(ValueError,'HOH_SPEC_SHA256'):self.build(REPORT_BLOCK,env={'HOH_CANDIDATE_ID':'CAND-'+'a'*64,'HOH_SPEC_SHA256':''})
    def test_schema_enforced(self):
        bad=REPORT_BLOCK.replace('"high"','"blocker"',1)
        with self.assertRaisesRegex(ValueError,'invalid'):self.build(bad)
    def test_report_out_requires_reviewer_or_qa(self):
        p=self.root/'p.md';p.write_text('x')
        r=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent','claude','--role','developer','--prompt-file',str(p),'--report-out',str(self.root/'r.json'),'--dry-run'],capture_output=True,text=True)
        self.assertEqual(r.returncode,2);self.assertIn('qa or reviewer',r.stderr)

def product_test_results():
    """scripts/product/test_results.py as a module, for calling its results() in process."""
    import importlib.util
    spec=importlib.util.spec_from_file_location('product_test_results',ROOT/'scripts/product/test_results.py')
    module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)
    return module

def pre_low6_results(log):
    """results() of scripts/product/test_results.py before CR-059 (main 908d812b), copied: every result-shaped line is a
    row. The oracle of LOW6-R-100: CR-059 rule 7 may drop PASS and SKIPPED rows only, never a FAIL row."""
    line_re=re.compile(r'^test (?P<name>.+?) \.\.\. (?P<result>ok|FAILED|ignored)\b')
    test_id=re.compile(r'(?:^|[^0-9A-Za-z])test_(\d{3})_(\d{2})(?![0-9])')
    status={'ok':'PASS','FAILED':'FAIL','ignored':'SKIPPED'}
    out=[]
    for line in log.splitlines():
        m=line_re.match(line.strip())
        if not m:
            continue
        for req,num in sorted(set(test_id.findall(m['name']))):
            row={'schema_version':'1.0','test_id':f'TEST-{req}-{num}','name':m['name'],'status':status[m['result']]}
            tail=line.strip()[m.end():].strip()
            if m['result']=='ignored' and tail.startswith(',') and tail[1:].strip():
                row['detail']=tail[1:].strip()[:4096]
            out.append(row)
    return out

def libtest_shaped_logs(seed,count):
    """Seeded random logs of libtest's line shapes in any order: result lines (also `- should panic`), `failures:`
    headers, captured-output headers, failure-name lines, summaries with small counts, running headers, cargo's binary
    headers, blank lines and leaked text."""
    import random
    rnd=random.Random(seed)
    names=['test_001_01_a','m::test_002_01_b','test_008_01_c','plain_helper']
    def line():
        n=rnd.choice(names);k=rnd.randrange(14)
        if k==0:return f'running {rnd.randrange(4)} tests'
        if k in (1,2):return f'test {n} ... ok'
        if k in (3,4):return f'test {n} ... FAILED'
        if k==5:return f'test {n} ... ignored'+rnd.choice(['',', needs time'])
        if k==6:return f'test {n} - should panic ... FAILED'
        if k==7:return 'failures:'
        if k==8:return f'---- {n} stdout ----'
        if k==9:return f'    {n}'
        if k==10:
            p,f,i=rnd.randrange(3),rnd.randrange(3),rnd.randrange(2)
            return (f'test result: {"FAILED" if f else "ok"}. {p} passed; {f} failed; {i} ignored; 0 measured; '
                    '0 filtered out; finished in 0.00s')
        if k==11:return rnd.choice(['     Running tests/a.rs (target/debug/deps/a-0)','   Doc-tests hoh_core'])
        if k==12:return ''
        return rnd.choice(['boom',f'leaked test {n} ... ok','note: run with `RUST_BACKTRACE=1`'])
    return ['\n'.join(line() for _ in range(rnd.randrange(1,30)))+'\n' for _ in range(count)]

class TestResultsConverter(unittest.TestCase):
    """scripts/product/test_results.py maps libtest lines to TEST ids (CR-003 per-test evidence)."""
    def test_deployment_skip_keeps_its_check_binding_reason(self):
        with tempfile.TemporaryDirectory() as d:
            log=Path(d)/'log';out=Path(d)/'out.jsonl'
            reason='runs in deployment check (AC-005-06); needs the candidate release bundle'
            log.write_text('test test_005_06_release ... ignored, '+reason+'\n'
                           'test test_005_06_release ... ok\n'
                           'test test_005_06_release ... FAILED\n'
                           'test test_005_06_release ... ignored\n')
            r=subprocess.run([sys.executable,str(ROOT/'scripts/product/test_results.py'),'--log',str(log),'--out',str(out)],capture_output=True,text=True)
            self.assertEqual(r.returncode,0,r.stderr)
            rows=list(map(json.loads,out.read_text().splitlines()))
            self.assertEqual(rows[0]['status'],'SKIPPED')
            self.assertEqual(rows[0].get('detail'),reason)
            self.assertEqual([r['status'] for r in rows[1:]],['PASS','FAIL','SKIPPED'])
            self.assertTrue(all('detail' not in row for row in rows[1:]))
            self.assertTrue(all(row['test_id']=='TEST-005-06' for row in rows))

    def test_mapping_and_statuses(self):
        with tempfile.TemporaryDirectory() as d:
            log=Path(d)/'log';out=Path(d)/'out.jsonl'
            log.write_text('running 4 tests\ntest cli::tests::test_004_01_exit_code_table ... ok\n'
                           'test store::test_062_03_outbox_and_test_062_04_fs ... FAILED\ntest misc::helper_works ... ok\n'
                           'test slow::test_038_02_property ... ignored, needs time\ntest latest_test_1234_56 ... ok\n')
            r=subprocess.run([sys.executable,str(ROOT/'scripts/product/test_results.py'),'--log',str(log),'--out',str(out)],capture_output=True,text=True)
            self.assertEqual(r.returncode,0,r.stderr)
            got=[(x['test_id'],x['status']) for x in map(json.loads,out.read_text().splitlines())]
            self.assertEqual(got,[('TEST-004-01','PASS'),('TEST-062-03','FAIL'),('TEST-062-04','FAIL'),('TEST-038-02','SKIPPED')])
            schema=load_json(ROOT/'contracts/test-result.schema.json')
            from jsonschema import Draft202012Validator
            for line in out.read_text().splitlines():Draft202012Validator(schema).validate(json.loads(line))

    # A real libtest log (rustc --test, libtest of the pinned toolchain): a failing test whose captured output holds a
    # nested run's lines, its block's own summary, then (--no-fail-fast) the next binary's block.
    FAILING_LOG=('\nrunning 3 tests\ntest test_001_01_passes ... ok\ntest test_002_01_fails_with_nested_output ... FAILED\n'
                 'test test_005_01_should_panic_but_does_not - should panic ... FAILED\n\nfailures:\n\n'
                 '---- test_002_01_fails_with_nested_output stdout ----\nrunning 1 test\ntest test_003_01_forged ... ok\n\n'
                 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n'
                 'running 1 test\ntest test_004_01_forged_after_nested_summary ... ok\n\n'
                 "thread 'test_002_01_fails_with_nested_output' (2126009) panicked at t.rs:13:5:\nboom\n"
                 'note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\n'
                 '---- test_005_01_should_panic_but_does_not stdout ----\nnote: test did not panic as expected at t.rs:17:4\n\n'
                 'failures:\n    test_002_01_fails_with_nested_output\n    test_005_01_should_panic_but_does_not\n\n'
                 'test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n'
                 '\nrunning 1 test\ntest test_008_01_next_binary ... ok\n\n'
                 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n')
    def convert(self,log,*args):
        with tempfile.TemporaryDirectory() as d:
            path=Path(d)/'log';path.write_text(log);out=Path(d)/'out.jsonl'
            argv=[sys.executable,str(ROOT/'scripts/product/test_results.py'),'--log',str(path)]
            r=subprocess.run(argv+(['--out',str(out)] if '--out' in args else [])+(['--check-stdout'] if '--check-stdout' in args else []),
                             capture_output=True,text=True,timeout=30)
            rows=[json.loads(l) for l in out.read_text().splitlines()] if out.exists() else []
            return r,rows
    def test_low6_m4l3_203_captured_output_of_a_failing_test_gives_no_result_row(self):
        # M4L3-203 (CR-059 rule 7): every result-shaped line was a row, so a failing test's captured output (here a
        # nested run it printed) added PASS rows for TEST-003-01 and TEST-004-01. From a block's `failures:` line to its
        # own summary (the one whose counts are the block's) no line is a result.
        r,rows=self.convert(self.FAILING_LOG,'--out')
        self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual([(x['test_id'],x['status']) for x in rows],
                         [('TEST-001-01','PASS'),('TEST-002-01','FAIL'),('TEST-005-01','FAIL'),('TEST-008-01','PASS')])
        # The negative cases: without a `failures:` line every result line stays a row, also with no running header;
        # a `failures:` line before any FAILED result starts no report.
        r,rows=self.convert('test test_009_01_a ... FAILED\ntest test_009_02_b ... ok\ntest test_009_03_c ... ignored\n','--out')
        self.assertEqual([(x['test_id'],x['status']) for x in rows],
                         [('TEST-009-01','FAIL'),('TEST-009-02','PASS'),('TEST-009-03','SKIPPED')])
        r,rows=self.convert('running 2 tests\ntest test_009_04_d ... ok\nfailures:\ntest test_009_05_e ... ok\n','--out')
        self.assertEqual([(x['test_id'],x['status']) for x in rows],[('TEST-009-04','PASS'),('TEST-009-05','PASS')])
    def test_low6_r200_only_a_cargo_binary_header_ends_a_failure_report(self):
        start=('test test_002_01_outer ... FAILED\nfailures:\n\ncaptured output\n')
        inside=('test test_003_01_nested ... ok\ntest test_004_01_nested ... ignored\n'
                'test test_005_01_nested ... FAILED\n')
        for line in ('  Running migration 1', '     Running migration 1', '     Running tests/a.rs ()',
                     '     Running tests/a.rs (a) more', '    Running tests/a.rs (a)',
                     '   Doc-tests run later', '    Doc-tests hoh_core'):
            with self.subTest(line=line):
                rows=product_test_results().results(start+line+'\n'+inside)
                self.assertEqual([(x['test_id'],x['status']) for x in rows],
                                 [('TEST-002-01','FAIL'),('TEST-005-01','FAIL')])

    def test_low6_m4l3_204_check_stdout_on_a_failing_log_says_it_is_one(self):
        # M4L3-204 (CR-059 rule 8): on a failing log the guard reports the failure's own output (a nested summary in a
        # captured section, a binary that aborted mid-block) as possible leaks. Its verdict stays; a note says first
        # that the guard is meant for a passing run's log, which is where the check scripts run it.
        note='the stdout guard is meant for the log of a passing run'
        aborted='\nrunning 2 tests\ntest test_006_01_passes ... ok\ntest test_007_01_aborts ... '
        for label,log in (('failed tests',self.FAILING_LOG),('aborted binary',aborted)):
            with self.subTest(case=label):
                r,_=self.convert(log,'--check-stdout')
                self.assertEqual(r.returncode,1,r.stderr)
                first,*rest=r.stderr.splitlines()
                self.assertIn(note,first)
                self.assertTrue(rest and all('possible leaked child fd 1 output' in line for line in rest),r.stderr)
        # The negative cases: a leak in a passing log gets no note; a clean passing log prints nothing.
        passing='\nrunning 1 test\ntest test_008_01_a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n'
        r,_=self.convert(passing.replace('\ntest result','leaked line\n\ntest result'),'--check-stdout')
        self.assertEqual(r.returncode,1,r.stderr);self.assertNotIn(note,r.stderr)
        r,_=self.convert(passing,'--check-stdout')
        self.assertEqual((r.returncode,r.stderr),(0,''))

    # LOW6-R-100 (review 1 of low package 6): the reviewer's probes, failing logs on which rule 7 lost a later test's real
    # FAILED row: a result line broken before the report (its summary's counts never match the block's), a binary that
    # stopped after its `failures:` line followed by a second cargo run, and a `failures:` line leaked before a FAILED row.
    R100_PROBES={
        'broken result line before the report':(
            '\nrunning 2 tests\nleaked_prefixtest test_001_01_a ... ok\ntest test_002_01_b ... FAILED\n\nfailures:\n\n'
            '---- test_002_01_b stdout ----\nboom\n\nfailures:\n    test_002_01_b\n\n'
            'test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n'
            'running 1 test\ntest test_008_01_later_binary_real_failure ... FAILED\n\n'
            'failures:\n    test_008_01_later_binary_real_failure\n\n'
            'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'),
        'aborted after failures, a second cargo run':(
            '\nrunning 1 test\ntest test_002_01_b ... FAILED\n\nfailures:\n\n'
            '---- test_002_01_b stdout ----\n(binary killed before summary)\n'
            '\nrunning 1 test\ntest test_008_01_second_cargo_run_real_failure ... FAILED\n\n'
            'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'),
        'failures line leaked mid-block':(
            '\nrunning 2 tests\ntest test_002_01_first ... FAILED\nfailures:\n'
            'test test_008_01_second_in_same_binary ... FAILED\n\n'
            'failures:\n    test_002_01_first\n    test_008_01_second_in_same_binary\n\n'
            'test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n')}
    def test_low6_r100_a_failure_report_keeps_every_failed_row(self):
        # LOW6-R-100: traceability concludes FAIL (and FLAKY beside a passing run) from FAIL rows, and a run claiming
        # success with a FAIL row is EXIT_INCONSISTENT, so a lost FAILED row loosens the gate. Inside a block's failure
        # report only ok and ignored lines give no row; a FAILED line gives its row wherever it stands.
        for label,log in self.R100_PROBES.items():
            with self.subTest(case=label):
                r,rows=self.convert(log,'--out')
                self.assertEqual(r.returncode,0,r.stderr)
                self.assertEqual([(x['test_id'],x['status']) for x in rows],[('TEST-002-01','FAIL'),('TEST-008-01','FAIL')])

    # A block's failure report that does not end at its own summary (a leaked line broke the counts, or the binary
    # stopped), and the next block's PASS row that must still be a row.
    R100_LATER=('\nrunning 1 test\ntest test_008_01_later ... ok\n\n'
                'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n')
    R100_BOUNDARIES={
        'failure-name list':(
            '\nrunning 2 tests\nleaked test test_001_01_a ... ok\ntest test_002_01_b ... FAILED\n\nfailures:\n\n'
            '---- test_002_01_b stdout ----\nboom\n\nfailures:\n    test_002_01_b\n\n'
            'test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'),
        'failure-name list of a should-panic test':(
            '\nrunning 2 tests\nleaked test test_001_01_a ... ok\ntest test_002_01_b - should panic ... FAILED\n\nfailures:\n\n'
            '---- test_002_01_b stdout ----\nnote: test did not panic as expected\n\nfailures:\n    test_002_01_b\n\n'
            'test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'),
        'cargo binary header':(
            '\nrunning 1 test\ntest test_002_01_b ... FAILED\n\nfailures:\n\n---- test_002_01_b stdout ----\nboom\n'
            '     Running tests/b.rs (target/debug/deps/b-0)\n'),
        'cargo doc-tests header':(
            '\nrunning 1 test\ntest test_002_01_b ... FAILED\n\nfailures:\n\n---- test_002_01_b stdout ----\nboom\n'
            '   Doc-tests hoh_core\n')}
    # Inside the report: a nested run's own failure-name list (naming none of the block's FAILED tests), its running
    # header and its summary; then the block's list, which names a FAILED line leaked into the report too.
    R100_NESTED=('\nrunning 1 test\ntest test_002_01_b ... FAILED\n\nfailures:\n\n---- test_002_01_b stdout ----\n'
                 'running 2 tests\ntest test_003_01_nested ... ok\ntest test_004_01_nested ... FAILED\n\n'
                 'failures:\n    test_004_01_nested\n\n'
                 'test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'
                 'test test_005_01_after_nested_list ... ok\n\nfailures:\n    test_002_01_b\n\n'
                 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n')
    R100_LEAKED_FAILED=('\nrunning 2 tests\ntest test_002_01_b ... FAILED\nfailures:\ntest test_006_01_c ... FAILED\n\n'
                        'failures:\n    test_002_01_b\n    test_006_01_c\n\n'
                        'test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n')
    def test_low6_r100_a_failure_report_ends_at_its_own_block_boundary(self):
        # LOW6-R-100: a report that missed its block's summary went on to the end of the log and dropped the later
        # blocks' PASS rows too. It now ends at the first of the block's summary, the end of the block's failure-name
        # list (a `failures:` list naming every FAILED test of the block, without a `- should panic` mode) and cargo's
        # header of the next binary; the log is read block by block.
        for label,log in self.R100_BOUNDARIES.items():
            with self.subTest(case=label):
                r,rows=self.convert(log+self.R100_LATER,'--out')
                self.assertEqual(r.returncode,0,r.stderr)
                self.assertEqual([(x['test_id'],x['status']) for x in rows],[('TEST-002-01','FAIL'),('TEST-008-01','PASS')])
        # The negative cases: a nested run's failure-name list, running header and summary end no report (its ok lines
        # give no row, its FAILED line does); a FAILED line leaked into the report is in the block's list, which ends it.
        for label,log,want in (('nested run',self.R100_NESTED,[('TEST-002-01','FAIL'),('TEST-004-01','FAIL')]),
                               ('leaked FAILED line',self.R100_LEAKED_FAILED,[('TEST-002-01','FAIL'),('TEST-006-01','FAIL')])):
            with self.subTest(case=label):
                r,rows=self.convert(log+self.R100_LATER,'--out')
                self.assertEqual([(x['test_id'],x['status']) for x in rows],want+[('TEST-008-01','PASS')])
    def test_low6_r201_failure_report_list_and_summary_exits_are_independent(self):
        # No cargo or running header to reset the counters. A partial list is still
        # captured output. After a complete list the old failures must be forgotten.
        failed='test test_002_01_a ... FAILED\ntest test_005_01_b ... FAILED\nfailures:\n\n'
        partial='failures:\n    test_002_01_a\n\n'
        complete='failures:\n    test_002_01_a\n    test_005_01_b\n\n'
        summary='test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out\n'
        later='test test_008_01_later ... ok\n'
        cases={'partial list':partial+'test test_003_01_nested ... ok\n'+complete,
               'list resets counts':complete+'failures:\n\n',
               'matching summary only':summary,
               'ignored in report':'test test_004_01_nested ... ignored, nested\n'+complete}
        for label,body in cases.items():
            with self.subTest(case=label):
                rows=product_test_results().results(failed+body+later)
                self.assertEqual([(x['test_id'],x['status']) for x in rows],
                                 [('TEST-002-01','FAIL'),('TEST-005-01','FAIL'),('TEST-008-01','PASS')])

    def test_low6_r100_failed_rows_are_those_of_the_pre_low6_parser(self):
        # LOW6-R-100: rule 7 is monotone. On every log (the probes and fixtures of this class, and a seeded corpus of
        # libtest-shaped lines in any order) the FAIL rows are those of the parser before CR-059 (main 908d812b), in order,
        # and the rows are a subsequence of its rows: a failure report drops PASS and SKIPPED rows only.
        current=product_test_results()
        fixtures=[*self.R100_PROBES.values(),*(log+self.R100_LATER for log in self.R100_BOUNDARIES.values()),
                  self.R100_NESTED+self.R100_LATER,self.R100_LEAKED_FAILED+self.R100_LATER,self.FAILING_LOG,
                  'test test_009_01_a ... FAILED\ntest test_009_02_b ... ok\ntest test_009_03_c ... ignored\n',
                  'running 2 tests\ntest test_009_04_d ... ok\nfailures:\ntest test_009_05_e ... ok\n',
                  '\nrunning 2 tests\ntest test_006_01_passes ... ok\ntest test_007_01_aborts ... ']
        def fails(rows):return [x for x in rows if x['status']=='FAIL']
        def subsequence(rows,of):
            rest=iter(of);return all(any(x==y for y in rest) for x in rows)
        bad=[]
        for k,log in enumerate(fixtures+libtest_shaped_logs(59,4000)):
            old,new=pre_low6_results(log),current.results(log)
            if fails(new)!=fails(old) or not subsequence(new,old):
                bad.append((k,log,[(x['test_id'],x['status']) for x in old],[(x['test_id'],x['status']) for x in new]))
        self.assertEqual(bad[:1],[],f'{len(bad)} logs lose or add rows against the pre-low6 parser (index, log, old, new)')

# A stand-in cargo for scripts/product/cargo-tests.sh: `cargo test` over two test binaries, the first with a failing test,
# as cargo runs them (`cargo test --help`: "--no-fail-fast  Run all tests regardless of failure"): without the flag it
# stops after the first binary that failed; with it it runs the second too; either way it exits 101. `--doc` passes.
STAND_IN_CARGO=r"""#!/usr/bin/env bash
echo "$*" >> "$(dirname "$0")/argv"
summary() { echo "test result: $1. $2 passed; $3 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"; echo; }
if [[ " $* " == *" --doc "* ]]; then
  printf '   Doc-tests hoh_core\n\nrunning 1 test\ntest src/lib.rs - doc_test_003_01 (line 1) ... ok\n\n'; summary ok 1 0; exit 0
fi
printf '     Running tests/a.rs (target/debug/deps/a-0)\n\nrunning 1 test\ntest test_001_01_first ... FAILED\n\n'
summary FAILED 0 1
if [[ " $* " != *" --no-fail-fast "* ]]; then echo 'error: test failed, to rerun pass `--test a`'; exit 101; fi
printf '     Running tests/b.rs (target/debug/deps/b-0)\n\nrunning 1 test\ntest test_002_01_second ... ok\n\n'
summary ok 1 0
printf 'error: 1 target failed:\n    `--test a`\n'; exit 101
"""

class CargoTestsScript(unittest.TestCase):
    """scripts/product/cargo-tests.sh runs every test binary even when one fails (QA-C-006): the results of the binaries
    after a failing one are evidence too, and its exit status stays the failure's."""
    def run_check(self,kind):
        with tempfile.TemporaryDirectory() as d:
            d=Path(d);product=d/'repo/scripts/product';product.mkdir(parents=True)
            for name in ('cargo-tests.sh','test_results.py'):shutil.copy(ROOT/'scripts/product'/name,product/name)
            calls=install_m4_stand_in(product)
            bin_=d/'bin';bin_.mkdir();cargo=bin_/'cargo';cargo.write_text(STAND_IN_CARGO);cargo.chmod(0o755)
            evidence=d/'evidence';evidence.mkdir()
            env={**os.environ,'PATH':f'{bin_}:{os.environ["PATH"]}','HOH_EVIDENCE_DIR':str(evidence),'M4_CALLS':str(calls)}
            r=subprocess.run(['bash',str(product/'cargo-tests.sh'),kind],capture_output=True,text=True,env=env,timeout=60)
            results=[(x['test_id'],x['status']) for x in map(json.loads,(evidence/'test-results.jsonl').read_text().splitlines())]
            return r,results
    def test_integration_reports_the_binaries_after_a_failing_one(self):
        r,results=self.run_check('integration')
        self.assertEqual(r.returncode,1,r.stderr)  # R1: FAIL outranks unwrapped admission's 78
        self.assertEqual(results,[('TEST-001-01','FAIL'),('TEST-002-01','PASS')])
        self.assertIn('test result: ok. 1 passed',r.stdout)
    def test_unit_reports_the_binaries_after_a_failing_one_and_its_doctests(self):
        r,results=self.run_check('unit')
        self.assertEqual(r.returncode,101,r.stderr)
        self.assertEqual(results,[('TEST-001-01','FAIL'),('TEST-002-01','PASS'),('TEST-003-01','PASS')])

class MultiBinaryRunsPastAFailure(unittest.TestCase):
    """PREPRNFF-R-100: recovery.sh's second run (two test binaries) and check.sh --product (the workspace) pass
    --no-fail-fast like cargo-tests.sh, so a failing binary does not hide the results of the ones after it; recovery.sh's
    first run is one binary and stays as it is."""
    def run_entry(self,rel,*args):
        with tempfile.TemporaryDirectory(prefix='hoh-low8-nff-') as d:
            d=Path(d);repo=d/'repo';product=repo/'scripts/product';product.mkdir(parents=True)
            shutil.copy(ROOT/rel,repo/rel);shutil.copy(ROOT/'scripts/product/test_results.py',product/'test_results.py')
            calls=install_m4_stand_in(product);(repo/'Cargo.toml').write_text('[workspace]\nmembers=[]\n')
            bin_=d/'bin';bin_.mkdir();cargo=bin_/'cargo'
            # check.sh --product formats and lints first: those pass here and only `cargo test` is the stand-in.
            cargo.write_text(STAND_IN_CARGO.replace('#!/usr/bin/env bash\n','#!/usr/bin/env bash\n'
                             'if [[ "$1" == fmt || "$1" == clippy ]]; then echo "$*" >> "$(dirname "$0")/argv"; exit 0; fi\n',1))
            cargo.chmod(0o755)
            run=bin_/'systemd-run';run.write_text('#!/usr/bin/env bash\nwhile [[ "$1" != -- ]];do shift;done;shift;exec "$@"\n');run.chmod(0o755)
            evidence=d/'evidence';evidence.mkdir()
            env={**os.environ,'PATH':f'{bin_}:{os.environ["PATH"]}','HOH_EVIDENCE_DIR':str(evidence),'M4_CALLS':str(calls)}
            env.pop('HOH_M4_LOCKS',None);env.pop('HOH_RELEASE_MANIFEST',None)
            r=subprocess.run(['bash',str(repo/rel),*args],capture_output=True,text=True,env=env,timeout=60)
            argv=[l for l in (bin_/'argv').read_text().splitlines() if l.startswith('test ')]
            rows=evidence/'test-results.jsonl'
            results=[(x['test_id'],x['status']) for x in map(json.loads,rows.read_text().splitlines())] if rows.exists() else None
            return r,argv,results
    def test_preprnff_r_100_recovery_runs_both_binaries_of_its_second_run_past_a_failure(self):
        r,argv,results=self.run_entry('scripts/product/recovery.sh')
        self.assertEqual(r.returncode,101,r.stderr)
        self.assertEqual(argv,['test -p hoh-app --locked --test recovery',
                               'test -p hoh-app --locked --no-fail-fast --test recovery --test control'])
        self.assertEqual(results,[('TEST-001-01','FAIL'),('TEST-001-01','FAIL'),('TEST-002-01','PASS')])
    def test_preprnff_r_100_check_product_runs_every_test_binary_past_a_failure(self):
        r,argv,results=self.run_entry('scripts/check.sh','--product')
        self.assertEqual(r.returncode,101,r.stderr)
        self.assertEqual(argv,['test --workspace --locked --no-fail-fast'])
        self.assertIn('test test_002_01_second ... ok',r.stdout)

# A stand-in cargo whose test binary has host children writing to the inherited stderr while libtest writes its result
# lines to stdout in pieces (`test X ... `, `ok`, newline: libtest's pretty formatter flushes each), as in M3QA-018: a
# diagnostic before an unfinished line and one inside it. `HOH_FAKE_BUILD_ERROR` makes it a failed build instead.
def matrix_platform():
    """Same id scripts/product/tui-pty.sh prints from os-release and uname."""
    vals={}
    for line in Path('/etc/os-release').read_text().splitlines():
        if line.startswith('ID='):
            vals['ID']=line.split('=',1)[1].strip().strip('"')
        elif line.startswith('VERSION_ID='):
            vals['VERSION_ID']=line.split('=',1)[1].strip().strip('"')
    arch=subprocess.check_output(['uname','-m'],text=True).strip()
    return f"{vals['ID']}-{vals['VERSION_ID']}-{arch}"

INTERLEAVING_CARGO=r"""#!/usr/bin/env bash
if [[ -n "${HOH_FAKE_BUILD_ERROR:-}" ]]; then
  printf '   Compiling hoh-app v0.0.0\nerror[E0425]: cannot find value `qa018` in this scope\n' >&2
  printf 'error: could not compile `hoh-app` (test "a") due to 1 previous error\n' >&2; exit 101
fi
# tui-pty.sh's first cargo is the draw-path guard (M4-T07 S4b-2 2b-1 fix 1, Amendment 4).
if [[ " $* " == *" --test ui_glyph_inventory "* ]]; then
  names=(t07s4b2b_bypass_cell_width t07s4b2b_every_draw_path_goes_through_the_canvas)
  names+=(width_module_mir_has_no_env_or_path_hint_access t07s4b2b_client_environment_reads_are_accounted_for
          tests::t07s4b2b_the_matrix_clusters_are_the_classifiers_choice)
  case "${HOH_FAKE_GUARD:-}" in
    no-width-env) unset 'names[2]';; no-client-env) unset 'names[3]';; no-classifier) unset 'names[4]';;
    no-product-test) unset 'names[1]';; no-tests) names=();; esac
elif [[ " $* " == *" -p hoh-width "* ]]; then
  names=(client_tests::embedded::tests::embedded_intersection_loads_all_committed_platforms_and_paths
         client_tests::embedded::tests::embedded_platforms_match_all_committed_platform_directories_and_manifest)
  case "${HOH_FAKE_GUARD:-}" in
    no-tables) unset 'names[0]';; no-platforms) unset 'names[1]';; no-embedded-tests) names=();;
  esac
fi
if [[ " $* " == *" --test ui_glyph_inventory "* || " $* " == *" -p hoh-width "* ]]; then
  printf '\nrunning %d tests\n' "${#names[@]}"
  for name in "${names[@]}"; do printf 'test %s ... ' "$name"; printf 'ok'; printf '\n'; done
  printf '\ntest result: ok. %d passed; 0 failed; 0 ignored; 0 measured; 78 filtered out; finished in 0.01s\n\n' "${#names[@]}"
  if [[ "${HOH_FAKE_GUARD:-}" == exit-code ]]; then exit 101; fi
  exit 0
fi
# tui-pty.sh's last cargo is the four-path matrix. Same stream split as the first stand-in.
if [[ " $* " == *" --test tui_matrix "* ]]; then
  printf '     Running tests/tui_matrix.rs (target/debug/deps/tui_matrix-0)\n' >&2
  printf '\nrunning 46 tests\n'
  printf 'hoh host: origin lookup returned none: tcp_match missing' >&2
  # The corpus and tmux's own reports (2b-2) and the last column (2b-1) of M4-T07 S4b-2 on each path, before the keyboard set as libtest sorts them.
  printf 'test test_015_01_corpus_direct ... '; printf 'ok'; printf '\n'
  printf 'test test_015_01_corpus_ssh ... '; printf 'ok'; printf '\n'
  printf 'test test_015_01_corpus_ssh_tmux ... '; printf 'ok'; printf '\n'
  printf 'test test_015_01_corpus_tmux ... '; printf 'ok'; printf '\n'
  # S3 clauses (M4-T07 S4b-2 2b-2 S3).
  clauses=(docs03 paste_two_crlf backspace_wide submit_bytes move_resize panic_exit stty_while_alive)
  paths=(direct ssh tmux ssh_tmux)
  for clause in "${clauses[@]}" tables; do
    for path_id in "${paths[@]}"; do
      printf 'test test_015_01_%s_%s ... ' "$clause" "$path_id"; printf 'ok'; printf '\n'
    done
  done
  printf 'test test_015_01_direct ... '; printf 'ok'; printf '\n'
  printf 'test test_015_01_reports_ssh_tmux ... '; printf 'ok'; printf '\n'
  printf 'test test_015_01_reports_tmux ... '; printf 'ok'; printf '\n'
  printf 'test test_015_01_ssh ... '; printf 'ok'; printf '\n'
  printf 'test test_015_01_ssh_tmux ... '; printf 'ok'; printf '\n'
  printf 'test test_015_01_tmux ... '; printf 'ok'; printf '\n'
  printf 'test test_015_02_direct ... '; printf 'ok'; printf '\n'
  printf 'test test_015_02_ssh ... '; printf 'ok'; printf '\n'
  printf 'test test_015_02_tmux ... '; printf 'ok'; printf '\n'
  printf 'test test_015_02_ssh_tmux ... '; printf 'ok'; printf '\n'
  # One finished-variant record per path and tmux mouse setting, as the matrix appends them.
  python3 - "$HOH_TUI_MATRIX_RECORD" <<'PY'
import json, sys
kb = ["multiline", "shift-enter", "escape-timing", "layers", "history", "noops", "rearm", "palette-cancel",
      "detach-cancel", "ctrl-c", "armed-list", "rejected-paste", "rejected-history", "bounded-paste"]
sgr = ["sgr-coordinate-300", "sgr-truncated-x10", "sgr-bounded", "sgr-split-after-csi", "sgr-winch-stream"]
with open(sys.argv[1], "a") as out:
    for path, mouse in (("direct", False), ("ssh", False), ("tmux", False), ("tmux", True),
                        ("ssh-tmux", False), ("ssh-tmux", True)):
        cases = kb + (sgr if path == "direct" else []) + (["mouse-capture-exit-pairing"] if mouse else [])
        out.write(json.dumps({"path": path, "tmux_mouse": mouse, "cases": cases, "not_applicable": []}) + "\n")
    fits = [f"{kind}{tail}" for tail in ("", "-ruler") for kind in (
        "last-column", "last-column-end", "exact-fit-eligible-2", "exact-fit-safe-2", "exact-fit-safe-4",
        "one-over-safe-2", "one-over-safe-4")]
    for path in ("direct", "ssh", "tmux", "ssh-tmux"):
        for columns in (80, 120, 180):
            out.write(json.dumps({"path": path, "width_columns": columns, "cases": fits + [
                "cursor-eligible-2", "cursor-safe-2", "cursor-safe-4", "narrow-safe-4"]}) + "\n")
            if "tmux" in path:
                out.write(json.dumps({"path": path, "pane_reports": {"columns": columns, "cases": fits}}) + "\n")
        out.write(json.dumps({"path": path, "table_cases": [
            "tables-missing", "tables-path-span", "tables-platform-span", "tables-unsafe-layer"]}) + "\n")
        whole = {name: 158821 for name in ("items", "drawn", "judged", "unique")}
        fit = {name: 123032 for name in ("planned", "drawn", "rulers", "judged")}
        out.write(json.dumps({"path": path, "corpus": {**whole, "findings": 0, "seconds": 30.0}, "exact_fit": fit}) + "\n")
    clauses = ["docs03", "paste_two_crlf", "backspace_wide", "submit_bytes", "move_resize",
               "panic_exit", "stty_while_alive"]
    for path in ("direct", "ssh", "tmux", "ssh-tmux"):
        for clause in clauses:
            out.write(json.dumps({"path": path, "clause": clause, "cases": [clause]}) + "\n")
PY
  printf '\n' >&2
  printf 'hoh host: verification reconciled host_epoch=3' >&2; printf '\n' >&2
  if [[ -n "${HOH_FAKE_MATRIX_FAIL:-}" ]]; then
    # A failed matrix: the variants that finished have still appended their records.
    printf '\ntest result: FAILED. 45 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n'
    exit 101
  fi
  printf '\ntest result: ok. 46 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n'
  exit 0
fi
printf '     Running tests/a.rs (target/debug/deps/a-0)\n' >&2
printf '\nrunning 2 tests\n'
printf 'hoh host: origin lookup returned none: tcp_match missing' >&2
printf 'test test_001_01_first ... '; printf 'ok'; printf '\n'
printf '\n' >&2
printf 'test x::test_002_01_second ... '
printf 'hoh host: verification reconciled host_epoch=3' >&2; printf '\n' >&2
printf 'ok'; printf '\n'
printf '\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n'
"""

class TestLogStreams(unittest.TestCase):
    """M3QA-018 / DC-QA018: a check that parses libtest's result lines parses its stdout only; diagnostics of processes the
    tests start, on the inherited stderr, cannot break a result line. A failed build still fails the check, visibly."""
    SCRIPTS=('cargo-tests.sh','recovery.sh','tui-pty.sh')
    def run_script(self,script,*args,env_extra=None,evidence_file=None,edit=None):
        with tempfile.TemporaryDirectory(prefix='hoh-qa018-') as d:
            d=Path(d);product=d/'repo/scripts/product';product.mkdir(parents=True)
            for name in (script,'test_results.py'):shutil.copy(ROOT/'scripts/product'/name,product/name)
            if script=='tui-pty.sh':
                shutil.copy(ROOT/'scripts/product'/'tui_matrix_gate.py',product/'tui_matrix_gate.py')
                # This stand-in has no product clients. Both gates still get the original stdout streams.
                (product/'evidence_gate.py').write_text("""import os,sys
from pathlib import Path
args=sys.argv[1:]
assert args[:4]==['--check','tui-pty','--evidence',os.environ['HOH_EVIDENCE_DIR']]
assert args[4::2]==['--log','--log']
assert 'test_001_01' in Path(args[5]).read_text() and 'test_015_01' in Path(args[7]).read_text()
""")
                plat=matrix_platform()
                man=d/'repo'/'tests'/'fixtures'/'tui-matrix'
                man.mkdir(parents=True)
                row={'sent':'0d','received':'0d'}
                committed=json.loads((ROOT/'tests/fixtures/tui-matrix/ubuntu-26.04-x86_64.json').read_text())
                (man/f'{plat}.json').write_text(json.dumps({'platform':plat,'paths':{
                    name:{'delivery':[row],**{part:committed['paths'][name][part] for part in ('last_column','corpus','pane_reports','clauses','table_cases') if part in committed['paths'][name]}}
                    for name in ('direct','ssh','tmux','ssh-tmux')}}))
            if edit:
                copy=product/script;before=copy.read_text();copy.write_text(edit(before))
                self.assertNotEqual(copy.read_text(),before,'the edit changed nothing')
            calls=install_m4_stand_in(product)
            bin_=d/'bin';bin_.mkdir();cargo=bin_/'cargo';cargo.write_text(INTERLEAVING_CARGO);cargo.chmod(0o755)
            # recovery.sh's second run: a stand-in systemd-run that runs the command after `--` as it is.
            run=bin_/'systemd-run';run.write_text('#!/usr/bin/env bash\nwhile [[ "$1" != -- ]];do shift;done;shift;exec "$@"\n');run.chmod(0o755)
            evidence=d/'evidence';evidence.mkdir()
            env={**os.environ,'PATH':f'{bin_}:{os.environ["PATH"]}','HOH_EVIDENCE_DIR':str(evidence),'M4_CALLS':str(calls),**(env_extra or {})}
            r=subprocess.run(['bash',str(product/script),*args],capture_output=True,text=True,env=env,timeout=60)
            path=evidence/'test-results.jsonl'
            results=[(x['test_id'],x['status']) for x in map(json.loads,path.read_text().splitlines())] if path.exists() else []
            if evidence_file is not None:
                kept=evidence/evidence_file
                return r,results,(kept.read_text() if kept.exists() else None)
            return r,results
    def args(self,script):
        return ('integration',) if script=='cargo-tests.sh' else ()
    def test_qa018_child_stderr_cannot_break_a_result_line(self):
        for script in self.SCRIPTS:
            with self.subTest(script=script):
                r,results=self.run_script(script,*self.args(script))
                self.assertEqual(r.returncode,78 if script=='cargo-tests.sh' else 0,r.stderr)
                if script=='recovery.sh':
                    expect=[('TEST-001-01','PASS'),('TEST-002-01','PASS')]*2
                elif script=='tui-pty.sh':
                    # The matrix cargo appends three TEST-015-01 rows (tables, corpus, last column), one row per S3 clause (28) and one
                    # TEST-015-02 row per path, and one TEST-015-01 row (tmux's reports) per tmux path. The stderr split is unchanged.
                    expect=[('TEST-001-01','PASS'),('TEST-002-01','PASS')]+[('TEST-015-01','PASS')]*42+[('TEST-015-02','PASS')]*4
                else:
                    expect=[('TEST-001-01','PASS'),('TEST-002-01','PASS')]
                self.assertEqual(results,expect)
                # Both streams stay in the check's evidence: stdout.log and stderr.log under run_check.
                self.assertIn('test test_001_01_first ... ok\n',r.stdout)
                self.assertIn('hoh host: verification reconciled host_epoch=3\n',r.stderr)
                self.assertNotIn('hoh host:',r.stdout)
    def test_r352_the_variant_records_reach_the_evidence_also_when_the_matrix_fails(self):
        """T07S3B-R-352: tui-pty.sh copies the matrix's finished-variant records into the check's evidence before it looks
        at the matrix's exit code, so a failed matrix keeps what its variants recorded."""
        for fails in (False,True):
            with self.subTest(matrix_fails=fails):
                r,_results,kept=self.run_script('tui-pty.sh',env_extra={'HOH_FAKE_MATRIX_FAIL':'1'} if fails else {},
                                                evidence_file='tui-matrix-variants.jsonl')
                self.assertEqual(r.returncode,101 if fails else 0,r.stdout+r.stderr)
                self.assertIsNotNone(kept,'no tui-matrix-variants.jsonl in the evidence')
                records=[json.loads(line) for line in kept.splitlines()]
                self.assertEqual([(x['path'],x['tmux_mouse']) for x in records if 'tmux_mouse' in x],
                                 [('direct',False),('ssh',False),('tmux',False),('tmux',True),
                                  ('ssh-tmux',False),('ssh-tmux',True)])
                self.assertEqual([(x['path'],x['width_columns']) for x in records if 'width_columns' in x],
                                 [(p,c) for p in ('direct','ssh','tmux','ssh-tmux') for c in (80,120,180)])
                self.assertEqual([x['path'] for x in records if 'corpus' in x],['direct','ssh','tmux','ssh-tmux'])
                self.assertEqual([sum(part in x for x in records) for part in ('pane_reports','clause')],[6,28])
    GUARD='test t07s4b2b_every_draw_path_goes_through_the_canvas ... ok\n'
    def test_t07s4b2b_the_draw_path_guard_runs_first_in_tui_pty(self):
        """CR-048 decisions 2 and 3: proof 1 is in the same check as proof 2, before anything else, over the stand-in cargo."""
        r,results=self.run_script('tui-pty.sh')
        self.assertEqual(r.returncode,0,r.stdout+r.stderr)
        self.assertIn(self.GUARD,r.stdout)
        self.assertLess(r.stdout.index(self.GUARD),r.stdout.index('test test_001_01_first ... ok'))
        self.assertIn('the draw-path guard: 5 tests passed',r.stderr)
        self.assertEqual(len(results),48)
    def test_t07s4b2b_tui_pty_fails_without_a_part_of_the_guard(self):
        """One part dropped at a time: the step itself, its exit code, every test, the test that reads the product. The
        check fails for that part and starts no PTY test."""
        line='cargo test -p hoh-client --locked --test ui_glyph_inventory --test width_oracle -- t07s4b2b_ width_module_mir_has_no_env_or_path_hint_access | tee "$log" || rc=$?\n'
        for part,code,said,env_extra,edit in (
                ('the step',3,'the draw-path guard ran 0 tests',{},lambda text:text.replace(line,'')),
                ('exit code',101,'',{'HOH_FAKE_GUARD':'exit-code'},None),
                ('every test',3,'the draw-path guard ran 0 tests',{'HOH_FAKE_GUARD':'no-tests'},None),
                ('the product test',3,'every_draw_path_goes_through_the_canvas did not pass',{'HOH_FAKE_GUARD':'no-product-test'},None)):
            with self.subTest(dropped=part):
                r,results=self.run_script('tui-pty.sh',env_extra=env_extra,edit=edit)
                self.assertEqual(r.returncode,code,r.stdout+r.stderr)
                self.assertIn(said,r.stderr)
                self.assertNotIn('test_001_01_first',r.stdout)
                self.assertEqual(results,[])
    def test_au_missing_width_proof_stops_before_the_pty(self):
        for part in ('no-width-env', 'no-client-env', 'no-classifier', 'no-tables', 'no-platforms', 'no-embedded-tests'):
            with self.subTest(missing=part):
                r, results = self.run_script('tui-pty.sh', env_extra={'HOH_FAKE_GUARD': part})
                self.assertEqual(r.returncode, 3, r.stderr)
                self.assertNotIn('test_001_01_first', r.stdout)
                self.assertEqual(results, [])

    def test_qa018_a_build_error_fails_the_check_and_stays_visible(self):
        for script in self.SCRIPTS:
            with self.subTest(script=script):
                r,results=self.run_script(script,*self.args(script),env_extra={'HOH_FAKE_BUILD_ERROR':'1'})
                self.assertEqual(r.returncode,1 if script=='cargo-tests.sh' else 101,r.stdout+r.stderr)
                self.assertEqual(results,[])
                self.assertIn('error[E0425]: cannot find value `qa018` in this scope',r.stderr)
    def test_qa018_no_script_merges_stderr_into_a_parsed_log(self):
        """deployment.sh builds two releases, too heavy to run here: every script that feeds test_results.py is held to
        the same rule by its text. A `cargo test` line may not send stderr into the pipe whose log is parsed."""
        feeding=sorted(p.name for p in (ROOT/'scripts/product').glob('*.sh') if 'test_results.py' in p.read_text())
        self.assertEqual(feeding,['cargo-tests.sh','deployment.sh','recovery.sh','tui-pty.sh'])
        for name in feeding:
            for n,line in enumerate((ROOT/'scripts/product'/name).read_text().splitlines(),1):
                if 'cargo test' in line and '| tee' in line:
                    self.assertNotIn('2>&1',line,f'{name}:{n}')
                    self.assertNotIn('|&',line,f'{name}:{n}')
    def test_m3r1001_every_parsed_check_guards_fd1(self):
        feeding=sorted(p.name for p in (ROOT/'scripts/product').glob('*.sh') if 'test_results.py' in p.read_text())
        self.assertEqual(feeding,['cargo-tests.sh','deployment.sh','recovery.sh','tui-pty.sh'])
        for name in feeding:
            text=(ROOT/'scripts/product'/name).read_text()
            self.assertIn('--check-stdout',text,f'{name} does not guard stdout against leaked child fd 1 output')
    def test_m3r1001_child_writing_to_inherited_fd1_fails_the_check(self):
        # M3R-1001: a test child inheriting fd 1 (like the stray JSON line found in the M3QA-018 audit, or an
        # interleaved line that hides a test result) must fail the check instead of passing silently.
        leak_cases=[
            ('stray_json_line',
             '#!/usr/bin/env bash\n'
             'printf "\\nrunning 1 test\\n"\n'
             'printf \'{"reasons":["worktree dirty: x"],"status":"refused"}\\n\'\n'
             'printf "test test_001_01_ok ... ok\\n"\n'
             'printf "\\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\\n"\n'),
            ('interleaved_result_line',
             '#!/usr/bin/env bash\n'
             'printf "\\nrunning 1 test\\n"\n'
             'printf "child leak on fd1test test_001_01_ok ... ok\\n"\n'
             'printf "\\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\\n"\n'),
        ]
        for label,fake_cargo in leak_cases:
            for script in self.SCRIPTS:
                with self.subTest(case=label,script=script):
                    with tempfile.TemporaryDirectory(prefix='hoh-m3r1001-') as d:
                        d=Path(d);product=d/'repo/scripts/product';product.mkdir(parents=True)
                        for name in (script,'test_results.py'):shutil.copy(ROOT/'scripts/product'/name,product/name)
                        calls=install_m4_stand_in(product)
                        bin_=d/'bin';bin_.mkdir()
                        cargo=bin_/'cargo';cargo.write_text(fake_cargo);cargo.chmod(0o755)
                        run=bin_/'systemd-run';run.write_text('#!/usr/bin/env bash\nwhile [[ "$1" != -- ]];do shift;done;shift;exec "$@"\n');run.chmod(0o755)
                        env={**os.environ,'PATH':f'{bin_}:{os.environ["PATH"]}','M4_CALLS':str(calls)}
                        env.pop('HOH_EVIDENCE_DIR',None)
                        r=subprocess.run(['bash',str(product/script),*self.args(script)],capture_output=True,text=True,env=env,timeout=60)
                        self.assertNotEqual(r.returncode,0,f'{script} ({label}) should fail on child fd-1 leak: {r.stdout}{r.stderr}')
                        self.assertIn('fd 1',r.stderr.lower())
    def test_m4l3_001_accepts_real_edition_2024_merged_doctest_stdout_without_counting_it(self):
        # M4L3-001 / M4L3-100: real stdout from `cargo test --workspace --locked --no-fail-fast --doc` in this
        # edition 2024 workspace (crates with 0 doctests + hoh-core merged & compile_fail doctests + rustdoc footer).
        real_doctest_stdout=(
            '\nrunning 0 tests\n\n'
            'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n\n'
            'running 0 tests\n\n'
            'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n\n'
            'running 0 tests\n\n'
            'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n\n'
            'running 1 test\n'
            'test crates/hoh-core/src/persistence/need.rs - persistence::need::VerifierReason (line 168) ... ok\n\n'
            'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n\n'
            'running 1 test\n'
            'test crates/hoh-core/src/persistence/need.rs - persistence::need::VerifierReason (line 164) - compile fail ... ok\n\n'
            'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.06s\n\n'
            'all doctests ran in 0.31s; merged doctests compilation took 0.25s\n'
        )
        with tempfile.TemporaryDirectory(prefix='hoh-m4l3-001-') as d:
            d=Path(d);log=d/'doctest.log';out=d/'out.jsonl'
            log.write_text(real_doctest_stdout,encoding='utf-8')
            r=subprocess.run(
                [sys.executable,str(ROOT/'scripts/product/test_results.py'),'--log',str(log),'--out',str(out),'--check-stdout'],
                capture_output=True,text=True,timeout=30,
            )
            self.assertEqual(r.returncode,0,f'real doctest stdout rejected: {r.stderr}')
            self.assertEqual(out.read_text(encoding='utf-8'),'')
            # A near-miss or trailing text on the rustdoc line must still be rejected.
            bad_log=d/'doctest-bad.log'
            bad_log.write_text(real_doctest_stdout+'all doctests ran in 0.31s; merged doctests compilation took 0.25s leaked\n',encoding='utf-8')
            bad=subprocess.run(
                [sys.executable,str(ROOT/'scripts/product/test_results.py'),'--log',str(bad_log),'--check-stdout'],
                capture_output=True,text=True,timeout=30,
            )
            self.assertNotEqual(bad.returncode,0,'doctest footer with trailing text should be rejected')
            # End-to-end through cargo-tests.sh unit (the path that appends `--doc`).
            product=d/'repo/scripts/product';product.mkdir(parents=True)
            for name in ('cargo-tests.sh','test_results.py'):shutil.copy(ROOT/'scripts/product'/name,product/name)
            calls=install_m4_stand_in(product)
            bin_=d/'bin';bin_.mkdir()
            doc_fixture=d/'doctest-fixture.txt';doc_fixture.write_text(real_doctest_stdout,encoding='utf-8')
            fake_cargo=(
                '#!/usr/bin/env bash\n'
                'if [[ " $* " == *" --doc "* ]]; then\n'
                '  cat "$DOC_FIXTURE"\n'
                '  exit 0\n'
                'fi\n'
                'printf "\\nrunning 1 test\\n"\n'
                'printf "test cli::test_001_01_unit ... ok\\n"\n'
                'printf "\\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\\n\\n"\n'
            )
            cargo=bin_/'cargo';cargo.write_text(fake_cargo,encoding='utf-8');cargo.chmod(0o755)
            evidence=d/'evidence';evidence.mkdir()
            env={**os.environ,'PATH':f'{bin_}:{os.environ["PATH"]}','HOH_EVIDENCE_DIR':str(evidence),'DOC_FIXTURE':str(doc_fixture),'M4_CALLS':str(calls)}
            u=subprocess.run(['bash',str(product/'cargo-tests.sh'),'unit'],capture_output=True,text=True,env=env,timeout=60)
            self.assertEqual(u.returncode,0,f'cargo-tests.sh unit failed on real doctest stdout: {u.stdout}{u.stderr}')
            self.assertIn('unit: 3 tests passed.',u.stderr)
            rows=[json.loads(line) for line in (evidence/'test-results.jsonl').read_text(encoding='utf-8').splitlines()]
            self.assertEqual([(row['test_id'],row['status']) for row in rows],[('TEST-001-01','PASS')])
    def test_m4l3_101_rejects_spurious_failure_windows_extra_running_and_orphan_zero_summary(self):
        # M4L3-101: in an all-green log (or after a completed summary), leaked child output disguised as
        # `failures:` + indented lines, a `---- ... stdout|stderr ----` section, an extra `running N tests`,
        # or an orphan 0-count summary must be rejected. Real failing-test output and genuine empty suites remain valid.
        green=(
            '\nrunning 1 test\n'
            'test test_001_01_ok ... ok\n\n'
            'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'
        )
        zero_summary='test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'
        failing_block=(
            '\nrunning 1 test\n'
            'test test_001_01_bad ... FAILED\n\n'
            'failures:\n\n'
            '---- test_001_01_bad stdout ----\n'
            "thread 'test_001_01_bad' panicked at crates/a/src/lib.rs:10:5:\n"
            'assertion failed\n\n'
            'failures:\n'
            '    test_001_01_bad\n\n'
            'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'
        )
        reject_cases=[
            ('failures_frame_in_green',
             '\nrunning 1 test\nfailures:\n    leaked child payload\n\ntest test_001_01_ok ... ok\n\n'
             'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'),
            ('failures_no_blank_in_green',
             '\nrunning 1 test\nfailures:\n    leaked child payload\ntest test_001_01_ok ... ok\n\n'
             'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'),
            ('failures_frame_after_summary',
             green+'failures:\n    leaked after summary\n\n'),
            ('section_in_green',
             '\nrunning 1 test\ntest test_001_01_ok ... ok\n---- leak stdout ----\nleaked child payload\n\n'
             'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'),
            ('section_after_green_summary',
             green+'---- leak stdout ----\nleaked after summary\n'),
            ('section_after_failing_summary',
             failing_block+'---- leak stderr ----\nleaked after failing summary\n'),
            ('extra_running_inside_block',
             '\nrunning 1 test\nrunning 9 tests\ntest test_001_01_ok ... ok\n\n'
             'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'),
            ('extra_running_after_summary',
             green+'running 9 tests\n'),
            ('orphan_zero_summary_after_summary',
             green+zero_summary),
            ('orphan_zero_summary_inside_block',
             '\nrunning 1 test\n'+zero_summary+'test test_001_01_ok ... ok\n\n'
             'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'),
            ('running_count_mismatch',
             '\nrunning 2 tests\ntest test_001_01_ok ... ok\n\n'
             'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'),
        ]
        with tempfile.TemporaryDirectory(prefix='hoh-m4l3-101-') as d:
            d=Path(d)
            for label,payload in reject_cases:
                with self.subTest(reject=label):
                    log=d/f'{label}.log'
                    log.write_text(payload,encoding='utf-8')
                    r=subprocess.run(
                        [sys.executable,str(ROOT/'scripts/product/test_results.py'),'--log',str(log),'--check-stdout'],
                        capture_output=True,text=True,timeout=30,
                    )
                    self.assertNotEqual(r.returncode,0,f'{label} should be rejected by --check-stdout')
            # Genuine failing-test log and genuine empty binary must still be accepted.
            for label,payload in [
                ('real_failing_block',failing_block),
                ('real_empty_binary','\nrunning 0 tests\n\n'+zero_summary),
            ]:
                with self.subTest(accept=label):
                    log=d/f'{label}.log'
                    log.write_text(payload,encoding='utf-8')
                    r=subprocess.run(
                        [sys.executable,str(ROOT/'scripts/product/test_results.py'),'--log',str(log),'--check-stdout'],
                        capture_output=True,text=True,timeout=30,
                    )
                    self.assertEqual(r.returncode,0,f'{label} should be accepted: {r.stderr}')
    def test_m3r1003_recovery_fails_when_cargo_fails_inside_real_systemd_scope(self):
        # M3R-1003: recovery.sh's second run takes its pipe status from real `systemd-run --user --scope`; prove a
        # failing cargo inside the real delegated scope fails the check with cargo's exit code and records FAIL.
        probe=subprocess.run(
            ['systemd-run','--user','--scope','-p','Delegate=yes','--quiet','--collect','--','true'],
            capture_output=True,text=True,timeout=15,
        )
        if probe.returncode!=0:
            if not os.environ.get('CI'):
                self.skipTest(f'systemd user scopes unavailable: {probe.stderr.strip()}')
            self.fail(f'systemd user scopes unavailable in CI: {probe.stderr.strip()}')
        fake_cargo=(
            '#!/usr/bin/env bash\n'
            'if [[ "$*" == *"--test control"* ]]; then\n'
            '  cat /proc/self/cgroup > "$SCOPE_CGROUP_FILE"\n'
            '  printf "\\nrunning 1 test\\n"\n'
            '  printf "test test_036_01_scoped_fail ... FAILED\\n"\n'
            '  printf "\\nfailures:\\n\\nfailures:\\n    test_036_01_scoped_fail\\n"\n'
            '  printf "\\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\\n"\n'
            '  exit 101\n'
            'fi\n'
            'printf "\\nrunning 1 test\\n"\n'
            'printf "test test_036_01_proc_pass ... ok\\n"\n'
            'printf "\\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\\n"\n'
        )
        with tempfile.TemporaryDirectory(prefix='hoh-m3r1003-') as d:
            d=Path(d);product=d/'repo/scripts/product';product.mkdir(parents=True)
            for name in ('recovery.sh','test_results.py'):shutil.copy(ROOT/'scripts/product'/name,product/name)
            calls=install_m4_stand_in(product)
            bin_=d/'bin';bin_.mkdir()
            cargo=bin_/'cargo';cargo.write_text(fake_cargo);cargo.chmod(0o755)
            evidence=d/'evidence';evidence.mkdir()
            cgroup_file=d/'scope.cgroup'
            env={**os.environ,'PATH':f'{bin_}:{os.environ["PATH"]}','HOH_EVIDENCE_DIR':str(evidence),'SCOPE_CGROUP_FILE':str(cgroup_file),'M4_CALLS':str(calls)}
            r=subprocess.run(['bash',str(product/'recovery.sh')],capture_output=True,text=True,env=env,timeout=60)
            self.assertEqual(r.returncode,101,f'expected cargo exit 101 from scoped run: {r.stdout}{r.stderr}')
            self.assertTrue(cgroup_file.exists(),'second run did not execute inside systemd-run scope')
            self.assertIn('.scope',cgroup_file.read_text(),'second run did not run inside a systemd scope')
            results=[(x['test_id'],x['status']) for x in map(json.loads,(evidence/'test-results.jsonl').read_text().splitlines())]
            self.assertEqual(results,[('TEST-036-01','PASS'),('TEST-036-01','FAIL')])

class CheckShDependencies(unittest.TestCase):
    """scripts/check.sh names the Python dependency its bundle steps need before it runs any of them."""
    def test_low6_check_jsonschema_a_python_without_jsonschema_is_told_before_anything_runs(self):
        # CHECK-JSONSCHEMA: on a Python without jsonschema (a 3.11 shell without requirements-dev.txt) --bundle and
        # --reports asked for the shared lock and ended in validate_bundle's ModuleNotFoundError traceback. They now say
        # what is missing and exit 3 before anything else runs.
        import shlex
        with tempfile.TemporaryDirectory(prefix='hoh-checksh-') as d:
            d=Path(d);repo=d/'repo';product=repo/'scripts/product';product.mkdir(parents=True)
            shutil.copy(ROOT/'scripts/check.sh',repo/'scripts/check.sh');calls=install_m4_stand_in(product)
            shutil.copytree(ROOT/'tools',repo/'tools',ignore=shutil.ignore_patterns('__pycache__'))
            bin_=d/'bin';bin_.mkdir()
            # The interpreter without site-packages (-S): no jsonschema, whatever this run's environment installed.
            (bin_/'python3').write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} -S "$@"\n');(bin_/'python3').chmod(0o755)
            env={**os.environ,'PATH':f'{bin_}:{os.environ["PATH"]}','M4_CALLS':str(calls),'M4_HELD':'0'}
            for k in ('HOH_M4_LOCKS','PYTHONPATH'):env.pop(k,None)
            for args in (('--bundle',),('--reports',)):
                with self.subTest(args=args):
                    r=subprocess.run(['bash',str(repo/'scripts/check.sh'),*args],capture_output=True,text=True,env=env,timeout=60)
                    self.assertEqual(r.returncode,3,r.stderr)
                    self.assertIn('cannot import jsonschema',r.stderr);self.assertIn('requirements-dev.txt',r.stderr)
                    self.assertNotIn('Traceback',r.stderr)
                    self.assertFalse(calls.exists(),'the shared lock was asked for before the dependency check')
    def test_low6_r103_no_python3_on_path_is_told_and_exits_3(self):
        # LOW6-R-103 (review 1 of low package 6): with no python3 on PATH the jsonschema check printed an empty path and
        # bash's `python3: command not found` inside its 'cannot import jsonschema' line. It now says python3 is missing,
        # exits 3 and asks for nothing else.
        with tempfile.TemporaryDirectory(prefix='hoh-checksh-') as d:
            d=Path(d);repo=d/'repo';product=repo/'scripts/product';product.mkdir(parents=True)
            shutil.copy(ROOT/'scripts/check.sh',repo/'scripts/check.sh');calls=install_m4_stand_in(product)
            # A PATH holding only dirname, the one external command check.sh runs before its checks.
            bin_=d/'bin';bin_.mkdir();os.symlink(shutil.which('dirname'),bin_/'dirname')
            env={**os.environ,'PATH':str(bin_),'M4_CALLS':str(calls),'M4_HELD':'0'}
            for k in ('HOH_M4_LOCKS','PYTHONPATH'):env.pop(k,None)
            for args in (('--bundle',),('--reports',)):
                with self.subTest(args=args):
                    r=subprocess.run([shutil.which('bash'),str(repo/'scripts/check.sh'),*args],capture_output=True,text=True,
                                     env=env,timeout=60)
                    self.assertEqual(r.returncode,3,r.stderr)
                    self.assertIn('no python3 on PATH',r.stderr)
                    self.assertNotIn('command not found',r.stderr);self.assertNotIn('cannot import jsonschema',r.stderr)
                    self.assertFalse(calls.exists(),'the shared lock was asked for before the dependency check')

class TestInfraPaths(unittest.TestCase):
    """M4T03A-206: scripts/dev/test-infra.sh places the machine-wide test files (slot, D4 registry, ENOSPC image and
    mount) beside the main checkout; without a git checkout it fails clearly unless all three are given, absolute."""
    VARS=('HOH_TEST_SLOT','HOH_ENOSPC_IMAGE','HOH_ENOSPC_MOUNT')
    def dry_run(self,extra):
        with tempfile.TemporaryDirectory(prefix='hoh-infra-') as d:
            d=Path(d);dev=d/'repo/scripts/dev';dev.mkdir(parents=True);shutil.copy(ROOT/'scripts/dev/test-infra.sh',dev/'test-infra.sh')
            env={k:v for k,v in os.environ.items() if k not in self.VARS and not k.startswith('GIT_')}|extra|{'GIT_CEILING_DIRECTORIES':str(d)}
            return subprocess.run(['bash',str(dev/'test-infra.sh'),'--dry-run','--m4-only'],capture_output=True,text=True,env=env,timeout=60,cwd=d)
    def test_without_a_git_checkout_it_fails_unless_all_three_are_set(self):
        r=self.dry_run({});self.assertEqual(r.returncode,64,r.stdout+r.stderr)
        for v in self.VARS:self.assertIn(v,r.stderr)
        self.assertNotIn('DRY RUN',r.stdout)
        r=self.dry_run({'HOH_TEST_SLOT':'/x/slot.lock','HOH_ENOSPC_IMAGE':'relative.img','HOH_ENOSPC_MOUNT':'/x/mnt'})
        self.assertEqual(r.returncode,64,r.stdout+r.stderr);self.assertIn('absolute',r.stderr)
        r=self.dry_run({'HOH_TEST_SLOT':'/x/slot.lock','HOH_ENOSPC_IMAGE':'/x/e.img','HOH_ENOSPC_MOUNT':'/x/mnt'})
        self.assertEqual(r.returncode,0,r.stderr);self.assertIn('ext4 /x/e.img at /x/mnt',r.stdout)

class M4SharedEntryPoints(unittest.TestCase):
    """M4T03A-210 (CR-028 §5.1 C1): every everyday cargo entry point runs itself under the shared D4 measurement lock,
    through `m4measure shared` (a recorded no-op on a host without the lock's registration, such as CI; no request
    inside a verified exclusive context), and never takes the test slot (run_check stays slot-free, BT-03)."""
    # M4T03A-405: also static.sh, release-exe.sh, traceability.sh (its cargo product steps) and check.sh --product.
    SCRIPTS={'cargo-tests.sh':('unit',),'tui-pty.sh':(),'deployment.sh':(),'recovery.sh':(),'adapter-live.sh':(),
             'static.sh':(),'release-exe.sh':(),'traceability.sh':('v1',),'../check.sh':('--product',)}
    def run_script(self,name,args,held,cwd_sub=None,stand_in=None,unset=()):
        """The copied entry point run as `bash <path>`: absolute from the temporary directory, or (`cwd_sub`) by its
        path relative to that subdirectory of the copied repository; `stand_in` replaces the m4measure stand-in and
        `unset` names variables the caller's environment lacks."""
        with tempfile.TemporaryDirectory(prefix='hoh-m4shared-') as d:
            d=Path(d);product=d/'repo/scripts/product';product.mkdir(parents=True)
            shutil.copy(ROOT/'scripts/product'/name,product/name);calls=install_m4_stand_in(product)
            if stand_in is not None:(product/'m4measure/__main__.py').write_text(stand_in)
            bin_=d/'bin';bin_.mkdir()
            for tool in ('cargo','systemd-run','flock'):  # nothing of the script's body may run in this test
                t=bin_/tool;t.write_text('#!/bin/sh\necho "$0 $*" >> "$M4_CALLS.body"\nexit 99\n');t.chmod(0o755)
            env={**os.environ,'PATH':f'{bin_}:{os.environ["PATH"]}','M4_CALLS':str(calls),'M4_HELD':str(held),
                 'HOH_EVIDENCE_DIR':str(d/'evidence')}
            env.pop('HOH_M4_LOCKS',None)
            for k in unset:env.pop(k,None)
            cwd=d if cwd_sub is None else d/'repo'/cwd_sub
            cwd.mkdir(parents=True,exist_ok=True)
            script=str(product/name) if cwd_sub is None else os.path.relpath(product/name,cwd)
            r=subprocess.run(['bash',script,*args],capture_output=True,text=True,env=env,timeout=60,cwd=cwd)
            got=calls.read_text().splitlines() if calls.exists() else []
            body=Path(str(calls)+'.body').read_text().splitlines() if Path(str(calls)+'.body').exists() else []
            return r,got,body,product/name
    def test_each_entry_point_reruns_itself_under_the_shared_lock(self):
        for name,args in self.SCRIPTS.items():
            with self.subTest(script=name):
                r,got,body,path=self.run_script(name,args,held=1)
                self.assertEqual(got,['shared --held',' '.join(['shared','--','bash',str(path.resolve()),*args])],r.stderr)
                self.assertEqual((r.returncode,body),(0,[]),r.stderr)
    def test_c5fix3_e_the_bundle_self_test_reruns_itself_under_the_shared_lock(self):
        # C5-FIX3 (e): C5 step 2 attempt 4 counted 5 samples of real guardians, work and recorder scopes that concurrent
        # bundle runs (pre-pr's bundle step, check.sh --bundle) started in app.slice during the exclusive measurement:
        # neither took the D4 lock. The bundle self-test, and --reports which runs the same suite, now wait for an
        # exclusive measurement like every cargo entry point (a recorded no-op on CI, which registers no lock).
        for args in (('--bundle',),('--reports',)):
            with self.subTest(args=args):
                r,got,body,path=self.run_script('../check.sh',args,held=1)
                self.assertEqual(got,['shared --held',' '.join(['shared','--','bash',str(path.resolve()),*args])],r.stderr)
                self.assertEqual((r.returncode,body),(0,[]),r.stderr)
    def test_c5fix3_r203_check_sh_run_by_a_relative_path_from_a_subdirectory_reruns_itself(self):
        # C5FIX3-R-203: check.sh sourced m4shared.sh after its cd to the repository root, so the relative path the
        # script was started with (bash ../scripts/check.sh from tests/) named nothing there: exit 127 on a host with a
        # registered lock.
        for args in (('--bundle',),('--reports',),('--product',)):
            with self.subTest(args=args):
                r,got,body,path=self.run_script('../check.sh',args,held=1,cwd_sub='tests')
                self.assertEqual(got,['shared --held',' '.join(['shared','--','bash',str(path.resolve()),*args])],r.stderr)
                self.assertEqual((r.returncode,body),(0,[]),r.stderr)
    def test_c5fix3_r352_check_sh_stops_bytecode_before_it_asks_for_the_shared_lock(self):
        # C5FIX3-R-352: check.sh sourced m4shared.sh, whose `m4measure shared` imports the package, before it exported
        # PYTHONDONTWRITEBYTECODE: a caller without it got .pyc files under scripts/product/m4measure/__pycache__.
        seen=('import os,sys\nwith open(os.environ["M4_CALLS"],"a") as f:\n'
              '    f.write(" ".join(sys.argv[1:])+" PYTHONDONTWRITEBYTECODE="+os.environ.get("PYTHONDONTWRITEBYTECODE","<unset>")+"\\n")\n'
              'sys.exit(int(os.environ.get("M4_HELD","0")) if "--held" in sys.argv else 0)\n')
        for args in (('--bundle',),('--reports',),('--product',)):
            with self.subTest(args=args):
                r,got,body,path=self.run_script('../check.sh',args,held=1,stand_in=seen,unset=('PYTHONDONTWRITEBYTECODE',))
                self.assertEqual(got,['shared --held PYTHONDONTWRITEBYTECODE=1',
                                      ' '.join(['shared','--','bash',str(path.resolve()),*args])+' PYTHONDONTWRITEBYTECODE=1'],
                                 r.stderr)
                self.assertEqual((r.returncode,body),(0,[]),r.stderr)
    def test_once_held_the_body_runs_without_a_second_request(self):
        r,got,body,_=self.run_script('cargo-tests.sh',('unit',),held=0)
        self.assertEqual(got,['shared --held']);self.assertTrue(body and body[0].split()[1:3]==['test','--workspace'],body)
    def test_no_entry_point_takes_the_slot(self):
        for name in self.SCRIPTS:
            with self.subTest(script=name):
                text=(ROOT/'scripts/product'/name).read_text()
                self.assertNotIn('flock',text);self.assertNotIn('HOH_TEST_SLOT',text)

def scan_metadata(root,graph,dirs=None,features=None,targets=None,member_features=None,path_deps=(),target_dir=None,dependencies=None,members=None):
    """cargo metadata JSON for persistence_scan.py: graph maps a package to [(extern name, package, kind)]; dirs maps a
    workspace member to its directory under root (default crates/<name>); features lists rusqlite's features.
    dependencies maps a member to packages[].dependencies entries. A target item is (kind, src) or
    (kind, src, required-features)."""
    members=list(members or ['hoh-core','hoh-agents','hoh-app'])
    names=set(graph)|{p for deps in graph.values() for _,p,_ in deps}|set(members)
    pid=lambda n:f'id:{n}'
    where=lambda n:(Path(root)/(dirs or {}).get(n,f'crates/{n}')/'Cargo.toml') if n in members else Path(f'/registry/{n}/Cargo.toml')
    def one_target(item):
        target={'kind':[item[0]],'src_path':str(Path(root)/item[1]),'name':Path(item[1]).stem}
        if len(item)>2:target['required-features']=list(item[2])
        return target
    return {'workspace_members':[pid(m) for m in members],'target_directory':str(Path(root)/(target_dir or 'target')),
            'packages':[{'id':pid(n),'name':n,'manifest_path':str(where(n)),'features':(member_features or {}).get(n,{}),
                         'dependencies':list((dependencies or {}).get(n,[])),
                         'source':None if n in members or n in (path_deps or ()) else 'registry+https://github.com/rust-lang/crates.io-index',
                         'targets':[one_target(item) for item in (targets or {}).get(n,[])]} for n in sorted(names)],
            'resolve':{'nodes':[{'id':pid(n),'features':(features if n=='rusqlite' and features is not None else ['bundled','default']) if n=='rusqlite' else [],
                                 'deps':[{'name':e,'pkg':pid(p),'dep_kinds':[{'kind':k,'target':None}]} for e,p,k in graph.get(n,[])]} for n in sorted(names)]}}

BASE_GRAPH={'hoh-core':[('rusqlite','rusqlite',None)],'rusqlite':[('libsqlite3_sys','libsqlite3-sys',None)],
            'hoh-agents':[('hoh_core','hoh-core',None)],'hoh-app':[('hoh_core','hoh-core',None),('hoh_agents','hoh-agents',None)]}

SH_OPENERS={'if','while','until','for','case','select','{'}
SH_CLOSERS={'fi','done','esac'}
SH_PREFIXES={'then','do','else','elif','!','time'}

def _sh_unquoted(code):
    """code with the text inside single and double quotes blanked (the quote characters kept). A backslash escapes the
    next character outside quotes and inside double quotes (`"\\\\"` is closed, `"\\""` is not), never inside single ones."""
    out,quote,i=[],None,0
    while i<len(code):
        c=code[i]
        if quote!="'" and c=='\\' and i+1<len(code):
            out.append('  ');i+=2;continue
        if quote is None:
            quote=c if c in '\'"' else None
            out.append(c)
        elif c==quote:
            quote=None;out.append(c)
        else:
            out.append(' ')
        i+=1
    return ''.join(out)

def static_sh_executed_commands(text):
    """Command lines that run (CR045-102): top-level simple commands or pipelines, one per line, before the first exit.
    Not counted: blank lines and comments (a trailing ` #` comment is not part of the command); a line inside a compound
    command or a function body (if/while/until/for/case/select, `{ }`, `( )`) or a here-document; a one-line compound;
    a line holding `||` or `&&` outside quotes, whose command may not run. Counting ends after the first line with `exit`
    in command position (`exit`, `exit;`, `exit 0;`, `test -f x || exit 1`, inside a body too). Bounds: quotes and line
    continuations are honoured; other shell grammar is not read (aliases, eval, sourced files, `$(...)` nesting in an
    unquoted word, arithmetic `(( ))`, which counts as an opener and so stops counting until its line closes)."""
    commands,depth,heredoc,heredoc_tabs,pending=[],0,None,False,''
    for raw in text.splitlines():
        if heredoc is not None:
            # `<<WORD` ends at a line that is WORD exactly, `<<-WORD` at one that is WORD after its leading tabs.
            if (raw.lstrip('\t') if heredoc_tabs else raw)==heredoc:
                heredoc=None
            continue
        if re.search(r'(?<!\\)(?:\\\\)*\\$',raw):
            pending+=raw[:-1]+' '
            continue
        line,pending=pending+raw,''
        stripped=line.strip()
        if not stripped or stripped.startswith('#'):
            continue
        code=stripped.split(' #',1)[0].rstrip()
        if not code:
            continue
        if m:=re.search(r'(?<!<)<<(?!<)(-?)\s*([\'"]?)([A-Za-z_]\w*)\2',code):
            heredoc,heredoc_tabs=m.group(3),m.group(1)=='-'
        bare=_sh_unquoted(code)
        opens=closes=0;header=leaves=False
        for part in re.split(r'\|\||&&|[;&|]',bare):
            tokens=part.split()
            if not tokens:
                continue
            # A function head; its body opens on this line when `{` or `(` follows the head (`f(){`, `f() (`).
            if head:=re.match(r'(?:function\s+[^\s(){}]+(?:\s*\(\s*\))?|[\w:.-]+\s*\(\s*\))\s*',part.strip()):
                header=True;opens+=int(part.strip()[head.end():].startswith(('{','(')))
                continue
            k=0
            while k<len(tokens) and tokens[k] in SH_PREFIXES:
                k+=1
            if k==len(tokens):
                continue
            word=tokens[k]
            if word in SH_OPENERS or word.startswith('('):
                opens+=1
            elif word in SH_CLOSERS or word.startswith(('}',')')):
                closes+=1
            elif word=='exit':
                leaves=True
        if depth==0 and not opens and not closes and not header and not re.search(r'\|\||&&',bare):
            commands.append(code)
        depth=max(0,depth+opens-closes)
        if leaves:
            break
    return commands

def static_tui_acceptance_clippy_problems(text):
    """CR-045: the four clippy commands are uncommented lines that run before any exit, workspace dev, workspace
    release, then hoh-app tui-acceptance dev and release."""
    workspace_debug='cargo clippy --workspace --all-targets --locked -- -D warnings'
    workspace_release='cargo clippy --workspace --all-targets --release --locked -- -D warnings'
    feature_debug='cargo clippy -p hoh-app --all-targets --locked --features tui-acceptance -- -D warnings'
    feature_release='cargo clippy -p hoh-app --all-targets --release --locked --features tui-acceptance -- -D warnings'
    commands=static_sh_executed_commands(text)
    problems=[]
    idxs=[]
    for line in (workspace_debug,workspace_release,feature_debug,feature_release):
        found=[i for i,cmd in enumerate(commands) if line in cmd]
        if len(found)!=1:
            problems.append(f'missing or duplicated: {line}')
        idxs.append(found[0] if len(found)==1 else -1)
    if any(i<0 for i in idxs) or idxs!=sorted(idxs):
        problems.append('order: workspace dev, workspace release, then hoh-app tui-acceptance dev and release')
    return problems

def clippy_toml(skip=()):
    sys.path.insert(0,str(ROOT/'scripts/product'))
    import persistence_scan
    return 'disallowed-methods = [\n'+''.join(f'  {{ path = "{p}", reason = "AC-062-05" }},\n' for p in sorted(persistence_scan.REQUIRED) if p not in skip)+']\n'

class PersistenceScan(unittest.TestCase):
    """scripts/product/persistence_scan.py: AC-062-05, SQLite only through the Persistence module."""
    def run_scan(self,files,graph=BASE_GRAPH,out=None,dirs=None,features=None,clippy=None,targets=None,member_features=None,path_deps=(),
                 whitelist=None,symlinks=None,git=None,target_dir=None,modes=None,dependencies=None,members=None,git_add=False):
        """whitelist: the files of scripts/product/persistence-whitelist.json; None lists every fixture file the
        content rule would flag (so a test of another rule sees only that rule), False writes no whitelist.
        git: a .gitignore text to make the root a git work tree with; git_add: also stage every file, so the work tree
        has a real .git/index as a full clone does. modes: file -> permission bits to set."""
        with tempfile.TemporaryDirectory() as d:
            root=Path(d)/'repo';root.mkdir()
            files={'clippy.toml':clippy_toml() if clippy is None else clippy,**files}
            for m in ('hoh-core','hoh-agents','hoh-app'):
                files.setdefault(f"{(dirs or {}).get(m,f'crates/{m}')}/Cargo.toml",'[package]\n')
            if whitelist is None:
                sys.path.insert(0,str(ROOT/'scripts/product'))
                import persistence_scan
                member_prefixes=tuple(f"{(dirs or {}).get(m,f'crates/{m}')}/" for m in ('hoh-core','hoh-agents','hoh-app'))
                whitelist={rel:'fixture' for rel,text in files.items()
                           if persistence_scan.mentions(text) and not rel.startswith(persistence_scan.PERSISTENCE)
                           and not (rel.endswith('.rs') and rel.startswith(member_prefixes))}
            if whitelist is not False:
                files.setdefault('scripts/product/persistence-whitelist.json',json.dumps({'files':whitelist}))
            for rel,text in files.items():
                p=root/rel;p.parent.mkdir(parents=True,exist_ok=True);p.write_text(text)
            for rel,target in (symlinks or {}).items():
                p=root/rel;p.parent.mkdir(parents=True,exist_ok=True);p.symlink_to(target)
            for rel,mode in (modes or {}).items():
                (root/rel).chmod(mode)
            if git is not None:
                (root/'.gitignore').write_text(git)
                subprocess.run(['git','init','-q',str(root)],check=True)
                if git_add:
                    subprocess.run(['git','-C',str(root),'add','-A'],check=True)
            meta=Path(d)/'metadata.json';meta.write_text(json.dumps(scan_metadata(root,graph,dirs,features,targets,member_features,path_deps,target_dir,dependencies,members)))
            argv=[sys.executable,str(ROOT/'scripts/product/persistence_scan.py'),'--root',str(root),'--metadata',str(meta)]
            if out:argv+=['--out',str(out)]
            r=subprocess.run(argv,capture_output=True,text=True)
            return r.returncode,json.loads(r.stdout)
    def kinds(self,res):return sorted((h['path'],h['kind']) for h in res['hits'])
    def test_cr044_blob_open_is_confined_to_the_read_only_helper(self):
        helper='crates/hoh-core/src/persistence/ui_payload.rs'
        safe='''use super::{PersistError, sqlite_error};
use rusqlite::{Connection, MAIN_DB};
use std::io::{self, Read, Seek, SeekFrom};
pub(super) struct ReadEventPayload<'a> { blob: rusqlite::blob::Blob<'a> }
pub(super) fn event_payload(conn: &Connection, seq: i64) -> Result<ReadEventPayload<'_>, PersistError> {
    let blob = conn.blob_open(MAIN_DB, "events", "payload_json", seq, true).map_err(sqlite_error)?;
    Ok(ReadEventPayload { blob })
}
impl Read for ReadEventPayload<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> { self.blob.read(buf) }
}
impl Seek for ReadEventPayload<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> { self.blob.seek(pos) }
}
'''
        # Test the new API rule independently from the existing feature allowlist.
        rc,res=self.run_scan({helper:safe})
        self.assertEqual((rc,res['hits']),(0,[]))
        for label,text in {
            'writable-open':safe.replace('seq, true','seq, false'),
            'computed-readonly':safe.replace('seq, true','seq, 1 == 1'),
            'write-call':safe.replace('self.blob.read(buf)','{ self.blob.write_at(b"x",0); self.blob.read(buf) }'),
            'trait-write-call':safe.replace('self.blob.read(buf)','{ std::io::Write::write_all(&mut self.blob,b"x"); self.blob.read(buf) }'),
            'raw-escape':safe.replace('struct ReadEventPayload','struct ReadEventPayload').replace('blob: rusqlite','pub(super) blob: rusqlite'),
            'write-impl':safe+'impl std::io::Write for ReadEventPayload<\'_> {}',
            'second-open':safe+"fn another(c:&Connection){let _=c.blob_open(MAIN_DB,\"events\",\"payload_json\",1,true);}",
            'wrong-column':safe.replace('"payload_json"','"other"'),
        }.items():
            with self.subTest(label=label):
                rc,res=self.run_scan({helper:text})
                self.assertEqual(rc,1)
                self.assertIn((helper,'blob-boundary'),self.kinds(res))
        outside='crates/hoh-core/src/persistence/other.rs'
        for text in ['fn f(c:&rusqlite::Connection){c.blob_open("main","events","payload_json",1,true);}',
                     'fn f(b:&mut rusqlite::blob::Blob){b.write_all_at(b"x",0);}',
                     'use rusqlite::blob::Blob as Writable;',
                     'impl std::io::Write for ui_payload::ReadEventPayload<\'_> {}',
                     'type Writable = ui_payload::ReadEventPayload<\'static>; impl std::io::Write for Writable {}']:
            with self.subTest(outside=text):
                rc,res=self.run_scan({helper:safe,outside:text})
                self.assertEqual(rc,1)
                self.assertIn((outside,'blob-boundary'),self.kinds(res))
        rc,res=self.run_scan({helper:safe,outside:'fn f(v:ValueRef){match v {ValueRef::Blob(blob) => consume(blob),_=>{}}}'})
        self.assertEqual((rc,res['hits']),(0,[]))
        rc,res=self.run_scan({helper:safe,outside:'fn f(c:&Connection){let mut reader=ui_payload::event_payload(c,1)?;reader.read(&mut [0;4])?;}'})
        self.assertEqual((rc,res['hits']),(0,[]))
        # Enabling the feature requires exactly one complete read-only helper.
        rc,res=self.run_scan({helper:safe},features=['bundled','default','blob'])
        self.assertEqual((rc,res['hits']),(0,[]))
        rc,res=self.run_scan({},features=['bundled','default','blob'])
        self.assertEqual(rc,1)
        self.assertIn((helper,'blob-boundary'),self.kinds(res))
    def test_the_persistence_module_may_use_sqlite_and_others_may_name_things_freely(self):
        rc,res=self.run_scan({'crates/hoh-core/src/persistence/mod.rs':'#![allow(clippy::disallowed_methods)]\nfn f(c:&rusqlite::Connection){c.execute("INSERT INTO t VALUES (1)",[]);}',
                              'crates/hoh-app/src/main.rs':'// INSERT INTO t is only a comment\n/* DELETE FROM t */ fn main(){let s="update the docs"; Command.execute(); tx.transaction();}\n#[allow(dead_code)] fn x(){}',
                              'crates/hoh-app/tests/db.rs':'fn t(){ let q = "INSERT INTO t VALUES (1)"; }'})  # SQL in tests is no hit
        self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]))  # M2T01R-06: method names alone are not hits
    def test_sqlite_dependencies_outside_hoh_core_are_hits_by_package_identity(self):
        # M2T01R-04: a renamed package, a workspace-inherited one (resolved by cargo) and one reached through another crate.
        graph=dict(BASE_GRAPH)
        graph['hoh-app']=BASE_GRAPH['hoh-app']+[('db','rusqlite',None)]
        graph['hoh-agents']=BASE_GRAPH['hoh-agents']+[('orm','orm',None),('fixture_db','rusqlite','dev')]
        graph['orm']=[('ffi','libsqlite3-sys',None)]
        graph['hoh-core']=BASE_GRAPH['hoh-core']+[('rusqlite','rusqlite','build')]
        rc,res=self.run_scan({'crates/hoh-app/src/main.rs':'fn main(){}'},graph)
        self.assertEqual(rc,1)
        self.assertEqual(sorted(h['match'] for h in res['hits']),['hoh-agents -> orm -> libsqlite3-sys','hoh-app -> rusqlite','hoh-core build -> rusqlite'])
        self.assertEqual(res['dev_dependency_uses'],[{'member':'hoh-agents','package':'rusqlite'}])
    def test_every_repository_file_that_mentions_sqlite_is_whitelisted(self):
        # M2T01R-51: wherever a helper lies and however product code reaches it (Path::join, python3 -m, a driver
        # importing it, an embedded driver), the file that mentions SQLite or holds a SQL write is itself a hit unless
        # the whitelist (AC-062-05's whitelist configuration) names it. Markdown under docs/ and reports/ is prose.
        files={'crates/hoh-app/src/bin/r.rs':'fn main(){std::process::Command::new("python3").arg(std::path::Path::new("scripts").join("db_helper.py"));}',
               'scripts/db_helper.py':'import sqlite3\nsqlite3.connect("x").execute("INSERT INTO t VALUES (42)")\n',
               'tools/driver.py':'import db_helper\n',
               'crates/hoh-app/assets/q.sql':'DELETE FROM t;',
               'resources/prompt.md':'Write the SQLite database.',
               'docs/04-architecture.md':'The writer owns SQLite.',
               'reports/reviews/M2.md':'INSERT INTO is a SQL write.',
               'docs/run.sh':'sqlite3 db < x',
               'scripts/tool.rs':'fn main(){ let _ = "sqlite3"; }',
               'listed.py':'import sqlite3\n',
               'crates/hoh-core/src/persistence/mod.rs':'#![allow(clippy::disallowed_methods)]\n// SQLite'}
        rc,res=self.run_scan(files,whitelist={'clippy.toml':'the boundary configuration','listed.py':'a reviewed helper'})
        self.assertEqual(rc,1)
        self.assertEqual(self.kinds(res),[('crates/hoh-app/assets/q.sql','unlisted-file'),('docs/run.sh','unlisted-file'),
                                          ('resources/prompt.md','unlisted-file'),('scripts/db_helper.py','unlisted-file'),
                                          ('scripts/tool.rs','unlisted-file')])
    def test_the_whitelist_names_only_files_that_need_it(self):
        files={'old.py':'print(1)\n','crates/hoh-core/src/persistence/mod.rs':'#![allow(clippy::disallowed_methods)]\n// SQLite',
               'crates/hoh-app/src/main.rs':'// SQLite\nfn main(){}'}
        rc,res=self.run_scan(files,whitelist={'clippy.toml':'ok','old.py':'no longer mentions it','gone.py':'deleted',
                                              'crates/hoh-core/src/persistence/mod.rs':'covered by the module','crates/hoh-app/src/main.rs':'rust'})
        self.assertEqual(rc,1)
        self.assertEqual(sorted(h['match'] for h in res['hits'] if h['kind']=='whitelist'),
                         ['crates/hoh-app/src/main.rs: Rust sources of the members follow the literal and clippy rules',
                          'crates/hoh-core/src/persistence/mod.rs: inside the Persistence module',
                          'gone.py: not a file of the repository','old.py: mentions no SQLite and holds no SQL write'])
        rc,res=self.run_scan({},whitelist=False)
        self.assertEqual((rc,self.kinds(res)),(1,[('clippy.toml','unlisted-file'),('scripts/product/persistence-whitelist.json','whitelist')]))
    def test_in_a_git_work_tree_the_candidate_files_are_scanned(self):
        # Tracked and untracked files are scanned; ignored ones are not part of any candidate.
        files={'scripts/new_helper.py':'import sqlite3\n','ignored/local.py':'import sqlite3\n'}
        rc,res=self.run_scan(files,whitelist={'clippy.toml':'ok'},git='ignored/\n')
        self.assertEqual((rc,self.kinds(res)),(1,[('scripts/new_helper.py','unlisted-file')]))
    def test_a_moved_build_output_hides_no_candidate_file(self):
        # M2T01R-55: with the build output moved into the repository, a helper beside it is still a candidate file
        # (git's ignore rules alone decide), and the cargo configuration that moved it is refused.
        files={'.cargo/config.toml':'[build]\ntarget-dir = "build"\n','build/helpers/db_helper.py':'import sqlite3\n',
               'build/debug/out.py':'import sqlite3\n'}
        rc,res=self.run_scan(files,whitelist={'clippy.toml':'ok'},git='build/debug/\n',target_dir='build')
        self.assertEqual(rc,1)
        self.assertEqual(self.kinds(res),[('.cargo/config.toml','cargo-config'),('build/helpers/db_helper.py','unlisted-file')])
        self.assertIn('build.target-dir',[h['match'] for h in res['hits']])
    def test_doc_attributes_are_documentation_not_literals(self):
        # M2T01R-56: `#[doc = "..."]` is what `///` writes; a named macro argument called doc is still a value.
        ok={'crates/hoh-app/src/main.rs':'#![doc = "Talks to SQLite only through hoh-core."]\n'
                                          '#[doc = "Uses SQLite only through the Persistence API."]\n'
                                          '#[cfg_attr(docsrs, doc = "INSERT INTO happens in persistence")]\nfn main(){}'}
        self.assertEqual(self.run_scan(ok)[1]['hits'],[])
        bad={'crates/hoh-app/src/main.rs':'fn main(){ let doc = "sqlite3"; let _ = format!("{doc}", doc = "sqlite3"); }'}
        self.assertEqual(self.kinds(self.run_scan(bad)[1]),[('crates/hoh-app/src/main.rs','sqlite-literal')])
    def test_rust_sources_under_a_moved_build_output_are_read(self):
        # M2T01R-59: CARGO_TARGET_DIR=build with a member at build/helper; only git's ignore rules decide.
        files={'build/helper/src/lib.rs':'pub fn w(){ let _ = std::process::Command::new("sqlite3"); }','build/debug/gen.rs':'// sqlite3'}
        rc,res=self.run_scan(files,dirs={'hoh-agents':'build/helper'},git='build/debug/\n',target_dir='build')
        self.assertEqual((rc,self.kinds(res)),(1,[('build/helper/src/lib.rs','sqlite-literal')]))
    def test_documentation_forms_are_documentation(self):
        # M2T01R-60: doc = include_str!(…), doc = concat!(…) and doc text naming a file are documentation.
        ok={'README.md':'HoH stores its state in SQLite.\n','CONTRACT.md':'SQLite is the store.\n',
            'crates/hoh-app/src/main.rs':'#![doc = include_str!("../../../README.md")]\n'
                                          '#[doc = concat!("Talks to ", "SQLite only through persistence.")]\n'
                                          '#[doc = "See CONTRACT.md"]\n#[doc = "CONTRACT.md"]\nfn main(){}'}
        rc,res=self.run_scan(ok)
        self.assertEqual((rc,res['hits']),(0,[]))
    def test_doc_tokens_handed_to_a_macro_are_values(self):
        # M2T01R-61: `#[doc = "sqlite3"]` inside a macro invocation is input the macro may use at run time.
        bad={'crates/hoh-app/src/main.rs':'macro_rules! run { (#[doc = $s:literal]) => { std::process::Command::new($s) }; }\n'
                                           'fn main(){ let _ = run!(#[doc = "sqlite3"]); }'}
        self.assertEqual(self.kinds(self.run_scan(bad)[1]),[('crates/hoh-app/src/main.rs','sqlite-literal')])
    def test_cargo_configurations_may_not_include_others(self):
        # M2T01R-62: an included configuration could hold a profile the checks never see.
        rc,res=self.run_scan({'.cargo/config.toml':'include = ["extra.toml"]\n','.cargo/extra.toml':'[profile.production]\ninherits = "release"\n'})
        self.assertEqual(rc,1)
        self.assertIn('include',[h['match'] for h in res['hits'] if h['kind']=='cargo-config'])
    def test_macro_input_is_checked_whatever_its_form(self):
        # M2T01R-63: a doc comment inside a macro invocation is input the macro may take as #[doc = $s:literal];
        # M2T01R-64: macro names are Rust identifiers, not only ASCII ones.
        rule='macro_rules! {name} {{ (#[doc = $s:literal]) => {{ std::process::Command::new($s.trim()) }}; }}\n'
        # M2T01R-69: a raw keyword (r#while) and a name with a combining mark (e + U+0301) are macro names too.
        # M2T01R-71: an invocation of a macro named r#macro_rules is an invocation, not a definition.
        for call in ['r#macro_rules!(#[doc = "sqlite3"])','r#macro_rules!{ #[cfg(test)] mod helper { fn h() { let _ = "SQLite helper"; } } }']:
            src='macro_rules! r#macro_rules { ($($t:tt)*) => { () }; }\nfn main(){ let _ = '+call+'; }'
            res=self.run_scan({'crates/hoh-app/src/main.rs':src})[1]
            self.assertEqual(self.kinds(res),[('crates/hoh-app/src/main.rs','sqlite-literal')],call)
        for name,call in [('run','run!(\n    /// sqlite3\n)'),('运行','运行!(#[doc = "sqlite3"])'),('r#try_it','r#try_it!(#[doc = "sqlite3"])'),
                          ('r#while','r#while!(#[doc = "sqlite3"])'),('r#while','r#while!(\n    /// sqlite3\n)'),
                          ('e\u0301','e\u0301!(#[doc = "sqlite3"])')]:
            src=rule.format(name=name)+'fn main(){ let _ = '+call+'; }'
            res=self.run_scan({'crates/hoh-app/src/main.rs':src})[1]
            self.assertEqual(self.kinds(res),[('crates/hoh-app/src/main.rs','sqlite-literal')],name)
    def test_docs_a_macro_writes_and_inline_unit_tests_are_not_product_literals(self):
        # M2T01R-65: a macro definition that writes a doc attribute documents what it generates.
        # M2T01R-66/-70: an inline module under exactly #[cfg(test)] (also with a raw name) is test code, like tests/.
        ok={'crates/hoh-app/src/main.rs':'macro_rules! documented { () => { #[doc = "Uses SQLite only through persistence."] fn f() {} }; }\n'
                                          'documented!();\nfn main(){}\n'
                                          '#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(["SQL", "ite"].concat(), "SQLite"); }\n}\n'
                                          '#[cfg(test)]\n#[allow(dead_code)]\npub(crate) mod r#unit { fn t() { let _ = "sqlite3"; } }\n'
                                          '#[cfg(test)]\nmod e\u0301 { fn t() { assert_eq!(["SQL", "ite"].concat(), "SQLite"); } }'}
        rc,res=self.run_scan(ok)
        self.assertEqual((rc,res['hits']),(0,[]))
        # M2T01R-73: `count != { … }` compares; its block is no macro input.
        ne={'crates/hoh-app/src/main.rs':'fn main() {\n    let count = 1;\n    let _ = count != {\n'
                                          '        #[cfg(test)]\n        mod tests { fn t() { assert_eq!(["SQL", "ite"].concat(), "SQLite"); } }\n'
                                          '        #[doc = "Uses SQLite only through persistence."]\n        fn g() {}\n        1\n    };\n}'}
        rc,res=self.run_scan(ne)
        self.assertEqual((rc,res['hits']),(0,[]))
    def test_only_real_inline_cfg_test_modules_are_test_code(self):
        # M2T01R-67: module files are never exempt (resolving them misjudged a file the product compiles); M2T01R-68:
        # #[cfg(test)] handed to a macro is its input; other predicates are product code.
        bad={'crates/hoh-app/src/main.rs':'mod api { pub mod helper; }\nfn main(){}\n#[cfg(not(test))]\nmod v { fn f() { let _ = "sqlite3"; } }\n'
                                           '#[cfg(any(test, unix))]\nmod w { fn f() { let _ = "libsqlite.so"; } }\n'
                                           'product!(#[cfg(test)] mod helper { fn f() { let _ = "SQLite helper"; } });',
             'crates/hoh-app/src/lib.rs':'#[cfg(test)]\nmod api;',
             'crates/hoh-app/src/api.rs':'pub mod helper;',
             'crates/hoh-app/src/api/helper.rs':'pub fn f() { let _ = std::process::Command::new("sqlite3"); }',
             'crates/hoh-app/src/util.rs':'#[cfg(test)]\nmod tests;',
             'crates/hoh-app/src/util/tests.rs':'#[test]\nfn t() { let _ = "sqlite3"; }'}
        res=self.run_scan(bad,targets={'hoh-app':[('bin','crates/hoh-app/src/main.rs'),('lib','crates/hoh-app/src/lib.rs')]})[1]
        self.assertEqual(sorted(h['path'] for h in res['hits'] if h['kind']=='sqlite-literal'),
                         ['crates/hoh-app/src/api/helper.rs','crates/hoh-app/src/main.rs','crates/hoh-app/src/main.rs',
                          'crates/hoh-app/src/main.rs','crates/hoh-app/src/util/tests.rs'])
    def test_every_whitelist_entry_states_its_reason(self):
        # M2T01R-58.
        files={'a.py':'import sqlite3\n','b.py':'import sqlite3\n'}
        rc,res=self.run_scan(files,whitelist={'clippy.toml':'ok','a.py':'','b.py':'  '})
        self.assertEqual((rc,sorted(h['match'] for h in res['hits'])),(1,['a.py: no reason given','b.py: no reason given']))
        rc,res=self.run_scan({},whitelist=['clippy.toml'])
        self.assertEqual(rc,1)
        self.assertIn('scripts/product/persistence-whitelist.json',[h['path'] for h in res['hits'] if h['kind']=='whitelist'])
    def test_symlinks_are_refused(self):
        # M2T01R-52: a product module linked to a test helper (or a linked directory) would run code that the checks
        # classify as test code.
        files={'crates/hoh-app/src/bin/r10/main.rs':'mod helper;\nfn main(){helper::write()}',
               'crates/hoh-app/tests/helper.rs':'pub fn write(){ std::process::Command::new("sqlite3"); }'}
        rc,res=self.run_scan(files,symlinks={'crates/hoh-app/src/bin/r10/helper.rs':'../../../tests/helper.rs',
                                             'crates/hoh-app/src/shared':'../tests'})
        self.assertEqual(rc,1)
        self.assertEqual([k for k in self.kinds(res) if k[1]=='symlink'],
                         [('crates/hoh-app/src/bin/r10/helper.rs','symlink'),('crates/hoh-app/src/shared','symlink')])
    def test_profiles_in_cargo_configurations_are_refused(self):
        # M2T01R-50: a profile declared in a cargo configuration builds code that static.sh never lints.
        files={'.cargo/config.toml':'[profile.production]\ninherits = "release"\npanic = "abort"\n[profile.release]\npanic = "abort"\n[profile.dev]\nopt-level = 1\n'}
        rc,res=self.run_scan(files)
        self.assertEqual(rc,1)
        self.assertEqual(sorted(h['match'] for h in res['hits'] if h['kind']=='cargo-config'),['profile.production','profile.release.panic'])
    def test_files_embedded_from_outside_the_repository_are_refused(self):
        with tempfile.TemporaryDirectory() as outside:
            p=Path(outside)/'plain.txt';p.write_text('nothing here\n')
            rc,res=self.run_scan({'crates/hoh-app/src/main.rs':f'const S: &str = include_str!("{p}");\nfn main(){{}}'})
        self.assertEqual(rc,1)
        self.assertEqual([h['match'] for h in res['hits'] if h['kind']=='included-file'],[f'{p}: outside the repository'])
    def test_the_clippy_boundary_cannot_be_switched_off(self):
        # M2T01R-16..19: the boundary is clippy's disallowed-methods; its configuration and every way to allow the lint
        # outside persistence are checked.
        files={'crates/hoh-app/src/main.rs':'#[allow(clippy::disallowed_methods)]\nfn a(){}\n#[cfg_attr(test, allow(warnings))]\nfn b(){}',
               'crates/hoh-core/src/lib.rs':'#![allow(clippy::style)]\n#[expect(clippy::all)]\nmod m {}\n#[allow(dead_code, clippy::too_many_lines)] fn ok(){}',
               'crates/hoh-agents/clippy.toml':'',
               'crates/hoh-agents/Cargo.toml':'[package]\nname = "hoh-agents"\n[lints.clippy]\ndisallowed_methods = "allow"\n',
               'Cargo.toml':'[workspace]\n[workspace.lints.clippy]\nstyle = { level = "allow", priority = -1 }\n',
               '.cargo/config.toml':'[build]\nrustflags = ["-A", "clippy::disallowed_methods"]\n'}
        rc,res=self.run_scan(files,clippy=clippy_toml(skip={'rusqlite::Connection::execute'})+'')
        self.assertEqual(rc,1)
        self.assertEqual(self.kinds(res),[('.cargo/config.toml','cargo-config'),('Cargo.toml','lint-table'),('clippy.toml','clippy-config'),
                                          ('crates/hoh-agents/Cargo.toml','lint-table'),('crates/hoh-agents/clippy.toml','clippy-config'),
                                          ('crates/hoh-app/src/main.rs','lint-suppressed'),('crates/hoh-app/src/main.rs','lint-suppressed'),
                                          ('crates/hoh-core/src/lib.rs','lint-suppressed'),('crates/hoh-core/src/lib.rs','lint-suppressed')])
        self.assertIn('rusqlite::Connection::execute not disallowed',[h['match'] for h in res['hits']])
        rc,res=self.run_scan({},clippy='disallowed-methods = [ { path = "rusqlite::Connection::open", allow-invalid = true } ]\n')
        self.assertIn('rusqlite::Connection::open: allow-invalid',[h['match'] for h in res['hits']])
    def test_lint_names_are_normalised_and_test_or_example_files_are_not_exempt(self):
        # M2T01R-23: Cargo's hyphenated lint key (inherited through workspace = true), spaced paths kept by rustfmt::skip,
        # cfg_attr and the lint's former name. M2T01R-25: any .rs file may be compiled into the product (a bin path into
        # examples/, a cfg_attr(path) module from tests/), so none is exempt.
        files={'Cargo.toml':'[workspace]\n[workspace.lints.clippy]\ndisallowed-methods = { level = "allow", priority = 1 }\n',
               'crates/hoh-app/src/main.rs':'#[rustfmt::skip]\n#[allow(clippy :: disallowed_methods)]\nfn a(){}\n'
                                            '#[cfg_attr(unix, allow(clippy::disallowed_method))]\nfn b(){}\n'
                                            '#[cfg_attr(unix, path = "../tests/r5outside.rs")]\nmod outside;',
               'crates/hoh-app/tests/r5outside.rs':'#![allow(clippy::disallowed_methods)]\npub fn w(){}',
               'crates/hoh-app/examples/r5.rs':'#![expect(warnings)]\nfn main(){}'}
        rc,res=self.run_scan(files)
        self.assertEqual(rc,1)
        self.assertEqual(self.kinds(res),[('Cargo.toml','lint-table'),('crates/hoh-app/examples/r5.rs','lint-suppressed'),
                                          ('crates/hoh-app/src/main.rs','lint-suppressed'),('crates/hoh-app/src/main.rs','lint-suppressed'),
                                          ('crates/hoh-app/src/main.rs','path-or-include'),('crates/hoh-app/tests/r5outside.rs','lint-suppressed')])
    def test_the_canary_must_refuse_every_disallowed_method(self):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import persistence_scan as ps
        canary=ps.CANARY
        log=lambda paths,where=canary,extra='':''.join(f'error: use of a disallowed method `{p}`\n --> {where}:1:1\n' for p in paths)+extra+'error: could not compile `hoh-core`\n'
        self.assertEqual(ps.canary_verdict(log(sorted(ps.CANARY_REQUIRED)))['problems'],[])
        missing=sorted(ps.CANARY_REQUIRED)[1:]
        self.assertEqual(ps.canary_verdict(log(missing))['problems'],[f'not refused: {sorted(ps.CANARY_REQUIRED)[0]}'])
        elsewhere=ps.canary_verdict(log(sorted(ps.CANARY_REQUIRED))+log(['rusqlite::Connection::open'],'crates/hoh-app/src/main.rs'))['problems']
        self.assertEqual(len(elsewhere),1);self.assertIn('crates/hoh-app/src/main.rs',elsewhere[0])
        broken=ps.canary_verdict(log(sorted(ps.CANARY_REQUIRED),extra='error[E0308]: mismatched types\n'))['problems']
        self.assertEqual(broken,['error[E0308]: mismatched types'])
        self.assertEqual(len(ps.canary_verdict('')['problems']),len(ps.CANARY_REQUIRED))  # a canary that compiled refuses nothing
    def test_cargo_configuration_outside_the_repository_is_checked(self):
        # M2T01R-30: a wrapper or rustflags in an ancestor's or CARGO_HOME's configuration apply to the check as well.
        with tempfile.TemporaryDirectory() as d:
            base=Path(d);root=base/'repo';home=base/'home'
            (base/'.cargo').mkdir();(base/'.cargo/config.toml').write_text('[build]\nrustc-wrapper = "/tmp/w"\n[env]\nX = "1"\n')
            home.mkdir();(home/'config.toml').write_text('[target.x86_64-unknown-linux-gnu]\nrustflags = ["--cap-lints=allow"]\n[alias]\nclippy = "check"\n[net]\nretry = 3\n')
            for rel,text in {'clippy.toml':clippy_toml(),'crates/hoh-app/src/main.rs':'fn main(){}'}.items():
                p=root/rel;p.parent.mkdir(parents=True,exist_ok=True);p.write_text(text)
            for m in ('hoh-core','hoh-agents','hoh-app'):(root/f'crates/{m}').mkdir(parents=True,exist_ok=True);(root/f'crates/{m}/Cargo.toml').write_text('[package]\n')
            meta=base/'m.json';meta.write_text(json.dumps(scan_metadata(root,BASE_GRAPH)))
            r=subprocess.run([sys.executable,str(ROOT/'scripts/product/persistence_scan.py'),'--root',str(root),'--metadata',str(meta)],
                             capture_output=True,text=True,env={**os.environ,'CARGO_HOME':str(home)})
            res=json.loads(r.stdout)
            self.assertEqual(sorted(h['match'] for h in res['hits'] if h['kind']=='cargo-config'),
                             ['alias.clippy','build.rustc-wrapper','env','target.x86_64-unknown-linux-gnu.rustflags'])
    def test_every_target_root_forbids_the_lint(self):
        # M2T01R-27..29, -31, -33, -34: `forbid` makes the compiler reject any later allow (raw identifier, cfg_attr,
        # macro-generated), so every target root, wherever it lies, must carry it in its leading inner attributes (one in
        # an inline module covers that module only), together with forbid(unsafe_code); no build scripts.
        F='// boundary\n#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        files={'crates/hoh-agents/src/lib.rs':'//! docs\n'+F+'pub mod x;',
               'crates/hoh-app/src/main.rs':'fn main(){}',
               'crates/hoh-app/src/bin/inner.rs':'#![forbid(unsafe_code)]\nmod m { #![forbid(clippy::disallowed_methods)] }\nfn main(){}',
               'crates/hoh-app/src/bin/no_unsafe.rs':'#![forbid(clippy::disallowed_methods)]\nfn main(){}',
               'outside.rs':'#![forbid(clippy::style)]\n#![forbid(unsafe_code)]\nfn main(){}',
               'crates/hoh-app/tests/t.rs':F+'#[test] fn t(){}',
               'crates/hoh-app/build.rs':F+'fn main(){}',
               'crates/hoh-core/src/lib.rs':'//! core\n#![forbid(unsafe_code)]\n#[cfg(x)]\n#[forbid(clippy::disallowed_methods)]\nmod a;\npub mod persistence;\n'
                                           'pub mod protocol;\npub const VERSION: &str = env!("CARGO_PKG_VERSION");\nfn extra() {}'}
        targets={'hoh-agents':[('lib','crates/hoh-agents/src/lib.rs')],
                 'hoh-app':[('bin','crates/hoh-app/src/main.rs'),('bin','crates/hoh-app/src/bin/inner.rs'),('bin','crates/hoh-app/src/bin/no_unsafe.rs'),
                            ('bin','outside.rs'),('test','crates/hoh-app/tests/t.rs'),('custom-build','crates/hoh-app/build.rs')],
                 'hoh-core':[('lib','crates/hoh-core/src/lib.rs')]}
        rc,res=self.run_scan(files,targets=targets)
        self.assertEqual(rc,1)
        self.assertEqual(sorted((h['path'],h['kind'],h['match']) for h in res['hits']),
                         [('crates/hoh-app/build.rs','build-script','hoh-app build script'),
                          ('crates/hoh-app/src/bin/inner.rs','missing-forbid','hoh-app bin root'),
                          ('crates/hoh-app/src/bin/no_unsafe.rs','missing-forbid','hoh-app bin root: unsafe_code'),
                          ('crates/hoh-app/src/main.rs','missing-forbid','hoh-app bin root'),('crates/hoh-app/src/main.rs','missing-forbid','hoh-app bin root: unsafe_code'),
                          ('crates/hoh-core/src/lib.rs','core-root','fn extra() {}'),('crates/hoh-core/src/lib.rs','missing-forbid','mod protocol'),
                          ('outside.rs','missing-forbid','hoh-app bin root'),('outside.rs','product-root-outside-src',"a product target root outside its member's src/"),
                          ('outside.rs','target-outside-members','a target root outside the member directories')])
    def test_features_clippy_cfgs_and_sqlite_subprocesses_are_hits(self):
        # M2T01R-35..38: member features (code clippy never compiles, or extra dependency APIs), cfg(not(clippy)), and
        # SQLite run as a subprocess from product code; test-only files may mention sqlite.
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        files={'crates/hoh-app/src/main.rs':F+'#[cfg(not(clippy))]\nfn hidden(){}\nfn main(){ if cfg!(clippy) {} let _ = std::process::Command::new("sqlite3"); }',
               'crates/hoh-app/src/py.rs':'fn p(){ let _ = ["-c", "import sqlite3"]; }',
               'crates/hoh-app/tests/t.rs':F+'fn t(){ let _ = std::process::Command::new("sqlite3"); }',
               'crates/hoh-core/src/lib.rs':'#![forbid(unsafe_code)]\n#[cfg(hoh_clippy_canary)]\n#[forbid(clippy::disallowed_methods)]\nmod clippy_canary;\npub mod persistence;'}
        targets={'hoh-app':[('bin','crates/hoh-app/src/main.rs'),('test','crates/hoh-app/tests/t.rs')],'hoh-core':[('lib','crates/hoh-core/src/lib.rs')]}
        rc,res=self.run_scan(files,targets=targets,member_features={'hoh-core':{'r8':['rusqlite/backup']}})
        self.assertEqual(rc,1)
        self.assertEqual(sorted((h['path'].rsplit('/',1)[-1],h['kind'],h['match']) for h in res['hits']),
                         [('Cargo.toml','features',"hoh-core declares ['r8']"),('main.rs','clippy-cfg','clippy'),('main.rs','clippy-cfg','not(clippy)'),
                          ('main.rs','sqlite-literal','sqlite3'),('py.rs','sqlite-literal','import sqlite3')])
    def tui_acceptance_allow(self):
        # CR-045: the one whitelist object. cargo metadata's packages[].features for an empty feature is
        # {"tui-acceptance": []}; an optional dependency is an extra key whose value is ["dep:<name>"].
        return json.dumps({'files':{'clippy.toml':'fixture'},
                           'feature_allow':{'member':'hoh-app','feature':'tui-acceptance','enables':[],
                                            'reason':'REQ-015 / CR-045: the one empty feature'}})
    def test_hoh_app_empty_tui_acceptance_feature_is_not_a_hit(self):
        # CR-045: hoh-app may declare exactly tui-acceptance = [] (not in default, enables nothing).
        files={'scripts/product/persistence-whitelist.json':self.tui_acceptance_allow(),
               'crates/hoh-app/src/main.rs':'fn main(){}'}
        rc,res=self.run_scan(files,member_features={'hoh-app':{'tui-acceptance':[]}},whitelist=False)
        self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]),res)
        self.assertIn("'--all-features'",(ROOT/'scripts/product/persistence_scan.py').read_text())
    def test_every_other_member_feature_declaration_is_still_a_hit(self):
        # CR-045: the one entry does not waive any other declaration. These were already features hits.
        allow=self.tui_acceptance_allow()
        variants={
            'other member':{'hoh-core':{'r8':['rusqlite/backup']}},
            'other feature':{'hoh-app':{'other':[]}},
            'both':{'hoh-app':{'tui-acceptance':[],'other':[]}},
            'default list':{'hoh-app':{'default':['tui-acceptance'],'tui-acceptance':[]}},
            'empty default':{'hoh-app':{'default':[],'tui-acceptance':[]}},
            'non-empty blob':{'hoh-app':{'tui-acceptance':['rusqlite/blob']}},
            'non-empty dep':{'hoh-app':{'tui-acceptance':['dep:x']}},
            'optional dependency':{'hoh-app':{'tui-acceptance':[],'q':['dep:q']}},
            'optional dependency alone':{'hoh-app':{'q':['dep:q']}},
        }
        for label,member_features in variants.items():
            with self.subTest(case=label):
                files={'scripts/product/persistence-whitelist.json':allow,'crates/hoh-app/src/main.rs':'fn main(){}'}
                rc,res=self.run_scan(files,member_features=member_features,whitelist=False)
                self.assertEqual(rc,1,res)
                declares=[h for h in res['hits'] if h['kind']=='features' and 'declares' in h['match']]
                self.assertTrue(declares,res)
        with self.subTest(case='exact map without the allow entry'):
            files={'scripts/product/persistence-whitelist.json':json.dumps({'files':{'clippy.toml':'fixture'}}),
                   'crates/hoh-app/src/main.rs':'fn main(){}'}
            rc,res=self.run_scan(files,member_features={'hoh-app':{'tui-acceptance':[]}},whitelist=False)
            self.assertEqual(rc,1,res)
            self.assertTrue(any(h['kind']=='features' and 'declares' in h['match'] for h in res['hits']),res)
    def test_a_feature_allow_that_is_not_the_one_entry_is_a_hit(self):
        # A different object allows nothing. The exact map stays a features hit, and the entry is itself a hit.
        bad={'files':{'clippy.toml':'fixture'},
             'feature_allow':{'member':'hoh-app','feature':'other','enables':[],'reason':'not the one entry'}}
        files={'scripts/product/persistence-whitelist.json':json.dumps(bad),'crates/hoh-app/src/main.rs':'fn main(){}'}
        rc,res=self.run_scan(files,member_features={'hoh-app':{'tui-acceptance':[]}},whitelist=False)
        self.assertEqual(rc,1,res)
        self.assertTrue(any(h['kind']=='features' and 'feature_allow' in h['match'] for h in res['hits']),res)
        self.assertTrue(any(h['kind']=='features' and 'declares' in h['match'] for h in res['hits']),res)
        # The bad entry is a hit even when no member declares a feature.
        rc,res=self.run_scan({'scripts/product/persistence-whitelist.json':json.dumps(bad)},whitelist=False)
        self.assertEqual(rc,1,res)
        self.assertTrue(any(h['kind']=='features' and 'feature_allow' in h['match'] for h in res['hits']),res)
    def test_tui_acceptance_cfg_outside_hoh_app_tests_is_a_hit(self):
        # CR-045: the feature may gate only crates/hoh-app/tests/, and not(feature) is a hit there too.
        src=('#[cfg(feature = "tui-acceptance")]\nfn a() {}\n'
             '#[cfg_attr(feature = "tui-acceptance", allow(dead_code))]\nfn b() {}\n'
             'fn c() { let _ = cfg!(feature = "tui-acceptance"); }\n'
             '#[cfg(any(feature = "tui-acceptance", unix))]\nfn d() {}\n'
             '#[cfg(all(unix, feature = "tui-acceptance"))]\nfn e() {}\n'
             '#[cfg(not(feature = "tui-acceptance"))]\nfn f() {}\n'
             '#[cfg(not(any(unix, feature = "tui-acceptance")))]\nfn g() {}\n'
             '#[cfg(any(not(feature = "tui-acceptance"), unix))]\nfn h() {}\n'
             '#[cfg(custom(feature = "tui-acceptance"))]\nfn u() {}\n'
             '#[cfg(test)]\nmod tests {\n    #[cfg(feature = "tui-acceptance")]\n    fn z() {}\n}\n')
        files={'crates/hoh-app/src/lib.rs':src,
               'crates/hoh-core/src/lib.rs':'#[cfg(feature = "tui-acceptance")]\nfn y() {}\n',
               'crates/hoh-app/build.rs':'fn main() { let _ = cfg!(feature = "tui-acceptance"); }\n',
               'crates/hoh-app/tests/hidden.rs':'#[cfg(not(feature = "tui-acceptance"))]\nfn only_without() {}\n',
               'crates/hoh-core/tests/x.rs':'#[cfg(feature = "tui-acceptance")]\nfn x() {}\n',
               'crates/hoh-app/examples/e.rs':'#[cfg(feature = "tui-acceptance")]\nfn e() {}\n',
               'crates/hoh-app/benches/b.rs':'#[cfg(all(feature = "tui-acceptance", unix))]\nfn b() {}\n'}
        rc,res=self.run_scan(files)
        self.assertEqual(rc,1,res)
        got={}
        for h in res['hits']:
            if h['kind']=='tui-acceptance-cfg':
                got.setdefault(h['path'],[]).append(h['match'])
        self.assertIn('not(feature = "tui-acceptance")',got.get('crates/hoh-app/src/lib.rs',[]),got)
        self.assertGreaterEqual(got.get('crates/hoh-app/src/lib.rs',[]).count('feature = "tui-acceptance"'),5,got)
        self.assertIn('unparsed feature = "tui-acceptance"',got.get('crates/hoh-app/src/lib.rs',[]),got)
        for rel in ('crates/hoh-core/src/lib.rs','crates/hoh-app/build.rs','crates/hoh-app/tests/hidden.rs',
                    'crates/hoh-core/tests/x.rs','crates/hoh-app/examples/e.rs','crates/hoh-app/benches/b.rs'):
            self.assertIn(rel,got,got)
        self.assertIn('not(feature = "tui-acceptance")',got['crates/hoh-app/tests/hidden.rs'])
    def test_tui_acceptance_positive_cfg_in_hoh_app_tests_is_not_a_hit(self):
        # CR045-001/002: the only allowed form under crates/hoh-app/tests/ is an attribute that, with whitespace
        # removed, is exactly #[cfg(feature="tui-acceptance")] or #![cfg(feature="tui-acceptance")] (plain literal).
        # Comments and string literals are not identifier tokens. The two assertions that cfg_attr and cfg! were
        # allowed here are rewritten as hits in test_tui_acceptance_cfg_escapes_and_test_bypasses_are_hits, and so
        # are the any/all nests this body used to include: CR045-002 does not allow them.
        body=('// feature = "tui-acceptance" in a comment is not a cfg\n'
              'const DOC: &str = r#"feature = "tui-acceptance""#;\n'
              '#[cfg(feature = "tui-acceptance")]\nfn formal() {}\n'
              '#[ cfg ( feature = "tui-acceptance" ) ]\nfn spaced() {}\n'
              '#![cfg(feature="tui-acceptance")]\n')
        files={'scripts/product/persistence-whitelist.json':self.tui_acceptance_allow(),
               'crates/hoh-app/tests/matrix.rs':body}
        rc,res=self.run_scan(files,member_features={'hoh-app':{'tui-acceptance':[]}},whitelist=False)
        self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]),res)
    def test_tui_acceptance_cfg_escapes_and_test_bypasses_are_hits(self):
        # CR045-001/002. Each form was a full-scan PASS on 81fefd78. cfg_attr and cfg! below are the two forms
        # test_tui_acceptance_positive_cfg_in_hoh_app_tests_is_not_a_hit used to assert were allowed; they are hits.
        # The any/all nests from that same body are hits for the same reason (only the exact attribute is allowed).
        src={
            'hex escape': '#[cfg(feature = "tui\\x2dacceptance")]\nfn a() {}\n',
            'unicode dash': '#[cfg(feature = "tui\\u{2d}acceptance")]\nfn a() {}\n',
            'unicode t': '#[cfg(feature = "\\u{74}ui-acceptance")]\nfn a() {}\n',
            'line continuation': '#[cfg(feature = "tui-\\\nacceptance")]\nfn a() {}\n',
            'cfg bang macro argument': 'fn a() { let _ = cfg![feature = $f]; }\n',
            'bare identifier': 'fn feature() {}\n',
        }
        tests={
            'cfg_attr any': '#[cfg_attr(feature = "tui-acceptance", cfg(any()))]\nfn a() {}\n',
            'cfg_attr false': '#[cfg_attr(feature = "tui-acceptance", cfg(false))]\nfn a() {}\n',
            'cfg_attr ignore': '#[cfg_attr(feature = "tui-acceptance", ignore)]\nfn a() {}\n',
            'cfg bang return': 'fn test_015_97() { if !cfg!(feature = "tui-acceptance") { return; } }\n',
            'cfg_attr allow': '#[cfg_attr(feature = "tui-acceptance", allow(dead_code))]\nfn attr() {}\n',
            'cfg bang': 'fn gate() { let _ = cfg!(feature = "tui-acceptance"); }\n',
            'all nest': '#[cfg(all(unix, feature = "tui-acceptance"))]\nfn formal_unix() {}\n',
            'not debug nest': '#[cfg(all(not(debug_assertions), feature = "tui-acceptance"))]\nfn release_only() {}\n',
            'raw string': '#[cfg(feature = r"tui-acceptance")]\nfn a() {}\n',
            'raw identifier': '#[cfg(r#feature = "tui-acceptance")]\nfn a() {}\n',
            'bare identifier': 'fn feature() {}\n',
        }
        for label,body in src.items():
            with self.subTest(where='src',case=label):
                rel='crates/hoh-app/src/lib.rs'
                rc,res=self.run_scan({rel:body})
                hits=[h for h in res['hits'] if h['kind']=='tui-acceptance-cfg' and h['path']==rel]
                self.assertEqual(rc,1,res)
                self.assertTrue(hits,res)
        for label,body in tests.items():
            with self.subTest(where='tests',case=label):
                rel='crates/hoh-app/tests/bypass.rs'
                rc,res=self.run_scan({rel:body})
                hits=[h for h in res['hits'] if h['kind']=='tui-acceptance-cfg' and h['path']==rel]
                self.assertEqual(rc,1,res)
                self.assertTrue(hits,res)
    def test_low6_cr045_103_whitespace_inside_the_feature_literal_is_a_hit(self):
        # CR045-103 (CR-059 rule 2): the attribute text had all whitespace removed, inside the string literal too, so a
        # feature name that does not exist ("tui - acceptance") passed as the exact attribute. Whitespace is removed
        # outside the literal only.
        rel='crates/hoh-app/tests/bypass.rs'
        for label,body in {'inner spaces':'#[cfg(feature = "tui - acceptance")]\nfn a() {}\n',
                           'leading space':'#[cfg(feature = " tui-acceptance")]\nfn a() {}\n',
                           'trailing space inner':'#![cfg(feature="tui-acceptance ")]\n',
                           'newline inside':'#[cfg(feature = "tui-\nacceptance")]\nfn a() {}\n'}.items():
            with self.subTest(case=label):
                rc,res=self.run_scan({rel:body})
                self.assertEqual(rc,1,res)
                self.assertTrue([h for h in res['hits'] if h['kind']=='tui-acceptance-cfg' and h['path']==rel],res)
        # The negative case: whitespace and newlines outside the literal stay allowed.
        body=('#[\n  cfg (\n    feature\t=  "tui-acceptance"\n  )\n]\nfn formal() {}\n'
              '#! [ cfg ( feature = "tui-acceptance" ) ]\n')
        files={'scripts/product/persistence-whitelist.json':self.tui_acceptance_allow(),'crates/hoh-app/tests/matrix.rs':body}
        rc,res=self.run_scan(files,member_features={'hoh-app':{'tui-acceptance':[]}},whitelist=False)
        self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]),res)
    def test_low6_cr045_105_split_rust_reads_an_xid_continue_before_a_quote_as_an_identifier(self):
        # CR045-105 (CR-059 rule 3): split_rust asked isalnum whether an identifier ends before a quote; a combining mark
        # is XID_Continue but not alphanumeric, so `ér"\x41"` was a raw string. Read as the other identifier
        # functions do (XID), `ér` is an identifier and "\x41" a plain string, its escape decoded.
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import persistence_scan
        mark='\u0301'  # COMBINING ACUTE ACCENT
        self.assertTrue(('e'+mark).isidentifier());self.assertFalse(mark.isalnum())
        for prefix in ('r','br'):
            with self.subTest(prefix=prefix):
                _,literals=persistence_scan.split_rust(f'm!(e{mark}{prefix}"\\x41");')
                self.assertEqual([value for _,_,value in literals],['A'])
        # The negative case: after a space, `(`, `=` or `,` a raw string stays raw.
        for before in (' ','(','=',','):
            with self.subTest(before=before):
                _,literals=persistence_scan.split_rust(f'x{before}r"\\x41"; y{before}r#"\\x41"#;')
                self.assertEqual([value for _,_,value in literals],['\\x41','\\x41'])
    def test_low6_cr046i_502_debug_assertions_in_dev_or_release_is_refused(self):
        # CR046I-502 (CR-059 rule 1): `debug-assertions` in profile.dev or profile.release (the profile, a package
        # override or the build override) would compile cfg(debug_assertions) code (get_run_trace.rs) into release, or
        # out of both static clippies; refused like `panic`, in the manifests and in cargo configurations.
        main={'crates/hoh-app/src/main.rs':'#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\nfn main(){}'}
        files={**main,'Cargo.toml':('[workspace]\n[profile.release]\ndebug-assertions = true\nopt-level = 3\n'
                             '[profile.release.package."*"]\ndebug-assertions = true\n'
                             '[profile.release.build-override]\ndebug-assertions = true\n'
                             '[profile.dev]\ndebug-assertions = false\nopt-level = 1\n'
                             '[profile.dev.package.hoh-core]\ndebug-assertions = false\n'),
               '.cargo/config.toml':'[profile.release]\ndebug-assertions = true\n[profile.dev.package."*"]\ndebug-assertions = false\n'}
        rc,res=self.run_scan(files)
        self.assertEqual(rc,1,res)
        self.assertEqual(sorted((h['path'],h['kind'],h['match']) for h in res['hits']),
                         [('.cargo/config.toml','cargo-config','profile.dev.package.*.debug-assertions'),
                          ('.cargo/config.toml','cargo-config','profile.release.debug-assertions'),
                          ('Cargo.toml','profile','profile.dev.debug-assertions'),
                          ('Cargo.toml','profile','profile.dev.package.hoh-core.debug-assertions'),
                          ('Cargo.toml','profile','profile.release.build-override.debug-assertions'),
                          ('Cargo.toml','profile','profile.release.debug-assertions'),
                          ('Cargo.toml','profile','profile.release.package.*.debug-assertions')],res)
        # The negative case: the other keys of both profiles, their overrides included, stay allowed.
        files={**main,'Cargo.toml':('[workspace]\n[profile.release]\nopt-level = 3\nlto = true\n[profile.release.package."*"]\nopt-level = 2\n'
                             '[profile.release.build-override]\nopt-level = 0\n[profile.dev]\nopt-level = 1\n'),
               '.cargo/config.toml':'[profile.dev]\nopt-level = 1\n'}
        rc,res=self.run_scan(files)
        self.assertEqual((rc,res['hits']),(0,[]),res)
    def test_low6_scangit_101_a_nested_git_directory_of_a_non_git_tree_is_read(self):
        # SCANGIT-101 (CR-059 rule 4): outside git the walk pruned every `.git` directory, at any depth, so a helper in
        # x/.git/ mentioning SQLite was no unlisted-file hit. The root has no .git on this path; nothing is pruned.
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        files={'crates/hoh-app/src/main.rs':F+'fn main(){}','x/.git/y':'import sqlite3\n','x/.git/z':'plain\n'}
        rc,res=self.run_scan(files,whitelist={'clippy.toml':'fixture'})
        self.assertEqual((rc,sorted((h['path'],h['kind']) for h in res['hits'])),(1,[('x/.git/y','unlisted-file')]),res)
        # The negative case: listed, it is no hit.
        rc,res=self.run_scan(files,whitelist={'clippy.toml':'fixture','x/.git/y':'fixture'})
        self.assertEqual((rc,res['hits']),(0,[]),res)
    def test_low6_scangit_102_only_the_root_git_directory_is_no_named_file(self):
        # SCANGIT-102: the M4T03REL-200 test named only ".git/index" and a normal file, so leaving out every path whose
        # first component starts with ".git", or every path with a ".git" component, passed it. A file whose name only
        # starts with .git and a .git directory below the root stay named files; the root's .git, also reached through
        # "../../../", is none.
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        files={'crates/hoh-app/src/main.rs':F+('fn main(){ let _ = (".git/index", "../../../.git/index", ".git-driver.py", '
                                               '"x/.git/y", ".github/driver.py"); }'),
               '.git-driver.py':'import sqlite3\n','x/.git/y':'import sqlite3\n','.github/driver.py':'import sqlite3\n'}
        rc,res=self.run_scan(files,git='',git_add=True)
        self.assertEqual((rc,sorted(h['match'] for h in res['hits'] if h['kind']=='named-file')),
                         (1,[f'{name}: mentions SQLite or holds a SQL write' for name in ('.git-driver.py','.github/driver.py','x/.git/y')]),res)
    def test_low6_m4t03s5_954_bound_parameter_like_glob_and_in_are_refused_in_persistence(self):
        # M4T03S5-954 (CR-059 rule 5): every connection enables QPSG; CR-044's premise is that no product statement has
        # a bound LIKE/GLOB pattern or `IN ?`, whose plans depend on the bound value without QPSG (isLikeOrGlob calls
        # sqlite3VdbeReprepareOnBind). Refused in every literal and concat! run of the Persistence module.
        rel='crates/hoh-core/src/persistence/qpsg.rs'
        hits={'like numbered':'const Q: &str = "SELECT 1 FROM t WHERE a LIKE ?1";',
              'like bare':'const Q: &str = "SELECT 1 FROM t WHERE a like ?";',
              'not like named':'const Q: &str = "SELECT 1 FROM t WHERE a NOT LIKE :pattern";',
              'glob at':'const Q: &str = "SELECT 1 FROM t WHERE a GLOB @p";',
              'glob dollar in parentheses':'const Q: &str = "SELECT 1 FROM t WHERE a GLOB ( $p )";',
              'like function':'const Q: &str = "SELECT like(?2, a) FROM t";',
              'glob function nested parentheses':'const Q: &str = "SELECT 1 FROM t WHERE glob( (?1), a)";',
              'in parameter':'const Q: &str = "SELECT 1 FROM t WHERE a IN ?1";',
              'line continuation':'const Q: &str = "SELECT 1 FROM t WHERE a LIKE \\\n    ?3";',
              'concat run':'const Q: &str = concat!("SELECT 1 FROM t WHERE a LIKE", " ?1");',
              'inline test module':'#[cfg(test)]\nmod tests { const Q: &str = "SELECT 1 FROM t WHERE a LIKE ?1"; }'}
        for label,text in hits.items():
            with self.subTest(case=label):
                rc,res=self.run_scan({rel:text})
                self.assertEqual(rc,1,res)
                self.assertEqual([h['path'] for h in res['hits'] if h['kind']=='bound-pattern'],[rel],res)
        # The negative cases: constant patterns, IN lists and subqueries with parameters, a bound value that is not the
        # pattern, and the same text outside the Persistence module (test code there runs no product statement).
        quiet={rel:'const A: &str = "SELECT 1 FROM t WHERE f LIKE \'stalled/%\' AND substr(e, ?3 + 1) NOT GLOB \'*[^0-9]*\'";\n'
                   'const B: &str = "SELECT 1 FROM t WHERE a IN (?1,?2) AND b IN (\'A\', \'B\') AND c IN (SELECT value FROM json_each(?6))";\n'
                   'const C: &str = "SELECT like(a, ?1), glob(b, :p) FROM t JOIN u ON u.x = t.x WHERE a = ?2";\n',
               'crates/hoh-app/tests/world.rs':'const Q: &str = "SELECT state FROM decisions WHERE decision_id LIKE ?";\n'}
        rc,res=self.run_scan(quiet)
        self.assertEqual([h for h in res['hits'] if h['kind']=='bound-pattern'],[],res)
    def test_low6_r102_digit_led_named_parameters_are_bound_parameters(self):
        # LOW6-R-102 (review 1 of low package 6): SQLite's tokenizer reads `:`, `@` or `$` followed by any identifier
        # characters, digits first included, as a variable (sqlite3GetToken, CC_VARALPHA and CC_DOLLAR loop on IdChar),
        # so `$1`, `:1` and `@1` are bound parameters; check 9 took a parameter name to start with a letter or `_`.
        rel='crates/hoh-core/src/persistence/qpsg.rs'
        for label,sql in {'like dollar digit':'SELECT 1 FROM t WHERE a LIKE $1',
                          'like colon digit':'SELECT 1 FROM t WHERE a LIKE :1',
                          'glob at digit':'SELECT 1 FROM t WHERE a GLOB @1',
                          'not like colon digit in parentheses':'SELECT 1 FROM t WHERE a NOT LIKE ( :2x )',
                          'like function dollar digit':'SELECT like($1, a) FROM t',
                          'in dollar digit':'SELECT 1 FROM t WHERE a IN $1',
                          'in at digit':'SELECT 1 FROM t WHERE a IN @7'}.items():
            with self.subTest(case=label):
                rc,res=self.run_scan({rel:f'const Q: &str = "{sql}";'})
                self.assertEqual(rc,1,res)
                self.assertEqual([h['path'] for h in res['hits'] if h['kind']=='bound-pattern'],[rel],res)
        # The negative cases: a quoted pattern that looks like one, digit-led parameters in an IN list or as a value.
        rc,res=self.run_scan({rel:'const A: &str = "SELECT 1 FROM t WHERE a LIKE \':1%\' AND b IN (:1, $2) AND c = @3";\n'})
        self.assertEqual([h for h in res['hits'] if h['kind']=='bound-pattern'],[],res)
    def test_member_dependency_enabling_hoh_app_features_is_a_hit(self):
        # CR045-003. hoh-client already dev-depends on hoh-app. features = ["tui-acceptance"] on that entry (normal,
        # dev or build) was a scan PASS on 81fefd78: only packages[].features was checked.
        allow=self.tui_acceptance_allow()
        members=['hoh-core','hoh-agents','hoh-app','hoh-client']
        declared={'hoh-app':{'tui-acceptance':[]}}
        files={'scripts/product/persistence-whitelist.json':allow,'crates/hoh-app/src/main.rs':'fn main(){}',
               'crates/hoh-client/Cargo.toml':'[package]\n'}
        for kind in ('dev','normal','build'):
            with self.subTest(kind=kind):
                deps={'hoh-client':[{'name':'hoh-app','kind':None if kind=='normal' else kind,'features':['tui-acceptance']}]}
                rc,res=self.run_scan(files,member_features=declared,whitelist=False,dependencies=deps,members=members)
                self.assertEqual(rc,1,res)
                self.assertTrue(any(h['kind']=='features' and h['match']==f'hoh-client {kind} dependency hoh-app features [\'tui-acceptance\']' for h in res['hits']),res)
        with self.subTest(case='empty features list'):
            deps={'hoh-client':[{'name':'hoh-app','kind':'dev','features':[]}]}
            rc,res=self.run_scan(files,member_features=declared,whitelist=False,dependencies=deps,members=members)
            self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]),res)
        with self.subTest(case='another package features'):
            deps={'hoh-client':[{'name':'hoh-app','kind':'dev','features':[]},
                                {'name':'tokio','kind':None,'features':['rt']}]}
            rc,res=self.run_scan(files,member_features=declared,whitelist=False,dependencies=deps,members=members)
            self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]),res)
    def test_required_features_are_hits_on_every_target(self):
        # CR045-004. required-features on the hoh bin, and on an extra [[bin]], were scan PASS on 81fefd78.
        # CR-057: no exception remains. The integration check runs `cargo test --workspace --test '*'` (CR-028
        # CR28D-205), and cargo refuses that glob when any test target has required-features ("target `tui_matrix` in
        # package `hoh-app` requires the features: `tui-acceptance`", C5 attempt 10). A formal matrix test target is
        # registered by its crate-level `#![cfg(feature = "tui-acceptance")]`, an empty test crate without the feature.
        allow=self.tui_acceptance_allow()
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        declared={'hoh-app':{'tui-acceptance':[]}}
        def scan(files,targets,member_features=None,members=None):
            files={'scripts/product/persistence-whitelist.json':allow,**files}
            return self.run_scan(files,targets=targets,member_features=member_features if member_features is not None else declared,whitelist=False,members=members)
        with self.subTest(case='hoh bin'):
            rc,res=scan({'crates/hoh-app/src/main.rs':F+'fn main(){}'},
                        {'hoh-app':[('bin','crates/hoh-app/src/main.rs',['tui-acceptance'])]})
            self.assertEqual(rc,1,res)
            self.assertTrue(any(h['kind']=='features' and 'required-features' in h['match'] and "['tui-acceptance']" in h['match'] for h in res['hits']),res)
        with self.subTest(case='extra bin'):
            rc,res=scan({'crates/hoh-app/src/main.rs':F+'fn main(){}','crates/hoh-app/src/bin/extra.rs':F+'fn main(){}'},
                        {'hoh-app':[('bin','crates/hoh-app/src/main.rs'),('bin','crates/hoh-app/src/bin/extra.rs',['tui-acceptance'])]})
            self.assertEqual(rc,1,res)
            hits=[h for h in res['hits'] if h['kind']=='features' and 'required-features' in h['match']]
            self.assertEqual(len(hits),1,res)
            self.assertIn('extra',hits[0]['match'])
        with self.subTest(case='hoh-app test target with exactly tui-acceptance (CR-057)'):
            rc,res=scan({'crates/hoh-app/tests/matrix.rs':F+'#[cfg(feature = "tui-acceptance")]\nfn formal() {}\n'},
                        {'hoh-app':[('test','crates/hoh-app/tests/matrix.rs',['tui-acceptance'])]})
            self.assertEqual(rc,1,res)
            self.assertEqual([h['match'] for h in res['hits']],
                             ["hoh-app target matrix kind ['test'] required-features ['tui-acceptance']"],res)
        with self.subTest(case='hoh-app test crate gated by its crate-level cfg passes'):
            rc,res=scan({'crates/hoh-app/tests/matrix.rs':'#![cfg(feature = "tui-acceptance")]\n'+F+'fn formal() {}\n'},
                        {'hoh-app':[('test','crates/hoh-app/tests/matrix.rs')]})
            self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]),res)
        with self.subTest(case='hoh-app test target with another feature'):
            rc,res=scan({'crates/hoh-app/tests/matrix.rs':F+'fn formal() {}\n'},
                        {'hoh-app':[('test','crates/hoh-app/tests/matrix.rs',['tui-acceptance','other'])]})
            self.assertEqual(rc,1,res)
            self.assertTrue(any(h['kind']=='features' and 'required-features' in h['match'] for h in res['hits']),res)
        with self.subTest(case='other member test target'):
            rc,res=scan({'crates/hoh-core/tests/m.rs':F+'fn formal() {}\n'},
                        {'hoh-core':[('test','crates/hoh-core/tests/m.rs',['tui-acceptance'])]})
            self.assertEqual(rc,1,res)
            self.assertTrue(any(h['kind']=='features' and 'required-features' in h['match'] and 'hoh-core' in h['match'] for h in res['hits']),res)
        for kind,src in (('bench','crates/hoh-app/benches/b.rs'),('example','crates/hoh-app/examples/e.rs')):
            # CR045-106: a [[bench]] or [[example]] with required-features is a hit like a bin or a test.
            with self.subTest(case=f'hoh-app {kind} target'):
                rc,res=scan({src:F+'fn main(){}'},{'hoh-app':[(kind,src,['tui-acceptance'])]})
                self.assertEqual(rc,1,res)
                self.assertEqual([h['match'] for h in res['hits'] if h['kind']=='features'],
                                 [f"hoh-app target {Path(src).stem} kind ['{kind}'] required-features ['tui-acceptance']"],res)
    def test_stale_feature_allow_entry_is_a_hit(self):
        # CR045-007. The allow entry is present and exact, but hoh-app does not declare tui-acceptance = [].
        files={'scripts/product/persistence-whitelist.json':self.tui_acceptance_allow(),
               'crates/hoh-app/src/main.rs':'fn main(){}'}
        rc,res=self.run_scan(files,whitelist=False)
        self.assertEqual(rc,1,res)
        self.assertTrue(any(h['kind']=='features' and h['match']=='feature_allow: hoh-app does not declare exactly tui-acceptance = []' for h in res['hits']),res)
    def test_static_sh_clippies_tui_acceptance_in_dev_and_release(self):
        # CR-045: after the workspace clippy, debug then release, both with --features tui-acceptance.
        text=(ROOT/'scripts/product/static.sh').read_text()
        with self.subTest(case='real script'):
            self.assertEqual(static_tui_acceptance_clippy_problems(text),[],text)
        with self.subTest(case='mutation drops the flag'):
            release='cargo clippy -p hoh-app --all-targets --release --locked --features tui-acceptance -- -D warnings'
            mutated=text.replace(release,release.replace(' --features tui-acceptance',''),1)
            self.assertNotEqual(mutated,text)
            problems=static_tui_acceptance_clippy_problems(mutated)
            self.assertTrue(problems,problems)
            self.assertTrue(any('tui-acceptance' in p and 'release' in p for p in problems),problems)
        debug='cargo clippy -p hoh-app --all-targets --locked --features tui-acceptance -- -D warnings'
        with self.subTest(case='commented-out command'):
            # A commented-out line does not run. The old substring count still saw it.
            problems=static_tui_acceptance_clippy_problems(text.replace(debug,'# '+debug,1))
            self.assertTrue(problems,problems)
            self.assertTrue(any(debug in p for p in problems),problems)
        with self.subTest(case='command after exit'):
            # A line after exit 0 does not run. The old substring count still saw it.
            problems=static_tui_acceptance_clippy_problems(text.replace(debug,'exit 0\n'+debug,1))
            self.assertTrue(problems,problems)
            self.assertTrue(any(debug in p for p in problems),problems)
    def test_low6_cr045_102_only_top_level_simple_commands_run_and_every_exit_form_ends_the_script(self):
        # CR045-102: static_sh_executed_commands counted `true || cmd` and a line inside `if false; then ... fi` as run,
        # and did not take `exit;`, `exit 0;` or `test ... || exit 1` as the end. Only a top-level simple command (or
        # pipeline) on its own line counts, and any exit in command position ends the counted part.
        cmd='cargo clippy --workspace --all-targets --locked -- -D warnings'
        for label,text in {
            'or list':f'true || {cmd}\n',
            'and list':f'false && {cmd}\n',
            'if body':f'if false; then\n  {cmd}\nfi\n',
            'one-line if':f'if false; then {cmd}; fi\n',
            'else body':f'if true; then\n  :\nelse\n  {cmd}\nfi\n',
            'while body':f'while false; do\n  {cmd}\ndone\n',
            'for body':f'for x in a b; do\n  {cmd}\ndone\n',
            'function body':f'f() {{\n  {cmd}\n}}\n',
            'group':f'{{\n  {cmd}\n}} >/dev/null\n',
            'subshell':f'(\n  {cmd}\n)\n',
            'case arm':f'case x in\n  y) {cmd};;\nesac\n',
            'exit semicolon':f'exit;\n{cmd}\n',
            'exit status semicolon':f'exit 0;\n{cmd}\n',
            'or exit':f'test -f x || exit 1\n{cmd}\n',
            'exit in a body':f'if true; then\n  exit 0\nfi\n{cmd}\n',
            'continued or list':f'true || \\\n  {cmd}\n',
            'heredoc body':f"cat <<'EOF'\n{cmd}\nEOF\n",
        }.items():
            with self.subTest(case=label):
                counted=static_sh_executed_commands(text)
                self.assertEqual([c for c in counted if cmd in c],[],counted)
        # The negative cases: top-level commands, a pipeline, a trailing comment, a `;` sequence, a closed one-line
        # compound before them and an `exit` that is only an argument still count.
        text=(f'set -e\nif true; then :; fi\necho exit\n{cmd} 2>&1 | tee log  # dev\nlogs="$(mktemp -d)"; trap \'rm -rf "$logs"\' EXIT\n'
              f'{cmd}\n')
        self.assertEqual(static_sh_executed_commands(text),
                         ['set -e','echo exit',f'{cmd} 2>&1 | tee log','logs="$(mktemp -d)"; trap \'rm -rf "$logs"\' EXIT',cmd])
    def test_low6_r101_static_sh_reader_reads_escapes_function_heads_and_heredoc_terminators(self):
        # LOW6-R-101 (review 1 of low package 6): the reader kept a double-quoted string open after an escaped backslash
        # (`"\\"`), so a later `|| cmd` counted as run; `f(){`, `function f(){` and `f() (` opened no body; and a line
        # that only stripped equals the word ended a here-document. Bash (checked) ends `<<WORD` only at a line that is
        # WORD exactly and `<<-WORD` at one that is WORD after its leading tabs.
        cmd='cargo clippy --workspace --all-targets --locked -- -D warnings'
        for label,text in {
            'escaped backslash before or':f'test "$x" = "\\\\" || {cmd}\n',
            'function head without space':f'f(){{\n  {cmd}\n}}\n',
            'keyword function head without space':f'function f(){{\n  {cmd}\n}}\n',
            'subshell function body':f'f() (\n  {cmd}\n)\n',
            'indented terminator of <<':f"cat <<'EOF'\n  EOF\n{cmd}\nEOF\n",
            'terminator with a trailing space':f'cat <<EOF\nEOF \n{cmd}\nEOF\n',
            'space-indented terminator of <<-':f'cat <<-EOF\n  EOF\n{cmd}\nEOF\n',
        }.items():
            with self.subTest(case=label):
                counted=static_sh_executed_commands(text)
                self.assertEqual([c for c in counted if cmd in c],[],counted)
        # The negative cases: a tab-indented terminator ends `<<-`; an escaped quote keeps the string (and its `||`) open;
        # a one-line function and the command after it.
        text=f'cat <<-EOF\n\tbody\n\tEOF\necho "a\\" || b"\nf(){{ :; }}\n{cmd}\n'
        self.assertEqual(static_sh_executed_commands(text),['cat <<-EOF','echo "a\\" || b"',cmd])
    def test_embedded_files_test_classification_and_macro_cfgs(self):
        # M2T01R-41..43: an embedded helper run by an interpreter, a test target beside product modules exempting nothing,
        # and a cfg predicate taken from a macro argument.
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        files={'crates/hoh-app/src/main.rs':F+'mod helper;\nfn main(){ let _ = include_str!("db_helper.py"); let _ = include_str!("schema.json"); '
                                              'let _ = include_bytes!(concat!(env!("OUT_DIR"), "/x")); }\n'
                                              'macro_rules! hide { ($c:meta) => { #[cfg(not($c))] fn w(){} } }',
               'crates/hoh-app/src/db_helper.py':'import sqlite3\n',
               'crates/hoh-app/src/schema.json':'{"type": "object"}',
               'crates/hoh-app/src/helper/mod.rs':'pub fn w(){ let _ = std::process::Command::new("sqlite3"); }',
               'crates/hoh-app/src/helper/tests.rs':F+'#[test] fn t(){}',
               'crates/hoh-app/tests/ok.rs':F+'fn t(){ let _ = "sqlite3"; }'}
        targets={'hoh-app':[('bin','crates/hoh-app/src/main.rs'),('test','crates/hoh-app/src/helper/tests.rs'),('test','crates/hoh-app/tests/ok.rs')]}
        rc,res=self.run_scan(files,targets=targets)
        self.assertEqual(rc,1)
        self.assertEqual(sorted((h['path'].rsplit('/',1)[-1],h['kind'],h['match']) for h in res['hits']),
                         [('main.rs','clippy-cfg','not($c)'),('main.rs','included-file','db_helper.py: mentions SQLite or holds a SQL write'),
                          ('main.rs','included-file','include_str!/include_bytes! of a computed path'),
                          ('main.rs','named-file','db_helper.py: mentions SQLite or holds a SQL write'),('mod.rs','sqlite-literal','sqlite3')])
    def test_profiles_scripts_roots_include_aliases_path_deps_and_persistence_macros(self):
        # M2T01R-44..49.
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        files={'Cargo.toml':'[workspace]\n[profile.production]\ninherits = "release"\n[profile.release]\npanic = "abort"\n',
               'crates/hoh-app/src/main.rs':F+'fn main(){ let _ = std::process::Command::new("python3").arg("scripts/db_helper.py"); }',
               'scripts/db_helper.py':'import sqlite3\n',
               'crates/hoh-app/tool.rs':F+'mod tests { pub mod db_helper; }\nfn main(){}',
               'crates/hoh-app/tests/db_helper.rs':'pub fn w(){}',
               'crates/hoh-app/src/embed.rs':'use std::include_str as embed_text;\nconst S: &str = embed_text!("x.txt");',
               'crates/hoh-core/src/persistence/mod.rs':'macro_rules! gate { () => {} }'}
        graph=dict(BASE_GRAPH);graph['hoh-core']=BASE_GRAPH['hoh-core']+[('db_helper','db-helper',None)]
        targets={'hoh-app':[('bin','crates/hoh-app/src/main.rs'),('bin','crates/hoh-app/tool.rs')]}
        rc,res=self.run_scan(files,graph=graph,targets=targets,path_deps=('db-helper',))
        self.assertEqual(rc,1)
        self.assertEqual(sorted((h['path'].rsplit('/',1)[-1],h['kind'],h['match']) for h in res['hits']),
                         [('Cargo.toml','path-dependency','db-helper is not a workspace member'),('Cargo.toml','profile','profile.production'),
                          ('Cargo.toml','profile','profile.release.panic'),('embed.rs','included-file','an include macro imported under another name'),
                          ('main.rs','named-file','scripts/db_helper.py: mentions SQLite or holds a SQL write'),
                          ('mod.rs','persistence-macro','macro_rules! in persistence'),('tool.rs','product-root-outside-src',"a product target root outside its member's src/")])
    def test_a_literal_too_long_for_a_file_name_in_bytes_is_no_named_file_and_no_crash(self):
        # PR #70's CI (Python 3.12): a Rust literal of fewer than 256 characters but more than 255 UTF-8 bytes (a
        # Chinese sentence) was probed as a path; Path.is_file raised ENAMETOOLONG before Python 3.14 and the whole scan
        # failed. A literal that cannot name a file is no named file, on every supported Python.
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        long='只读'*60
        rc,res=self.run_scan({'crates/hoh-app/src/main.rs':F+'fn main(){ let _ = ("'+long+'", "'+long+'/x"); }'})
        self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]),res)
    def test_a_literal_naming_a_file_under_the_git_directory_is_no_named_file(self):
        # M4T03REL-200: tests name ".git/index" of their own temporary repositories. In a full clone (.git a directory)
        # the literal also resolved to the checkout's real index, which lists every tracked path, so the scan's result
        # depended on the checkout's layout (a linked worktree's .git is a file). The VCS directory is part of no
        # candidate (repository_files leaves it out too), so a literal naming a file in it is no named file; a literal
        # naming a candidate file still is.
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        files={'crates/hoh-app/src/main.rs':F+'fn main(){ let _ = (".git/index", "scripts/db.sh"); }',
               'scripts/product/m4measure/sqlite-helper/src/main.rs':'fn main(){}','scripts/db.sh':'sqlite3 x.db'}
        rc,res=self.run_scan(files,git='',git_add=True)
        self.assertEqual(rc,1)
        self.assertEqual(sorted((h['path'].rsplit('/',1)[-1],h['kind'],h['match']) for h in res['hits']),
                         [('main.rs','named-file','scripts/db.sh: mentions SQLite or holds a SQL write')])
    def test_a_listed_data_file_read_as_data_is_no_named_file_hit_and_nothing_else_is(self):
        # CR-019: a member literal may name a file of the whitelist's read_as_data list, a JSON or Markdown file that
        # mentions SQLite in prose and holds no SQL write (the specification the freeze reads); a listed file holding a
        # SQL write, a listed script, an entry without a reason and an unlisted data file stay hits.
        F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
        whitelist={'files':{'clippy.toml':'fixture','contracts/requirements.json':'fixture','contracts/notes.md':'fixture','contracts/writes.json':'fixture',
                            'scripts/db.sh':'fixture','contracts/other.json':'fixture'},
                   'read_as_data':{'contracts/requirements.json':'the specification, read as data','contracts/notes.md':'notes, read as data',
                                   'contracts/writes.json':'listed, but it holds a SQL write','scripts/db.sh':'listed, but a script',
                                   'contracts/empty.json':''}}
        files={'crates/hoh-app/src/main.rs':F+'fn main(){ let _ = ("contracts/requirements.json", "contracts/notes.md", '
                                              '"contracts/writes.json", "scripts/db.sh", "contracts/other.json"); }',
               'contracts/requirements.json':'{"text": "the store is SQLite"}','contracts/notes.md':'SQLite notes',
               'contracts/writes.json':'{"sql": "INSERT INTO t VALUES (1)"}','scripts/db.sh':'sqlite3 x.db',
               'contracts/other.json':'{"text": "SQLite again"}','contracts/empty.json':'{}',
               'scripts/product/persistence-whitelist.json':json.dumps(whitelist)}
        rc,res=self.run_scan(files,whitelist=False)
        self.assertEqual(rc,1)
        self.assertEqual(sorted((h['path'].rsplit('/',1)[-1],h['kind'],h['match']) for h in res['hits']),
                         [('main.rs','named-file','contracts/other.json: mentions SQLite or holds a SQL write'),
                          ('main.rs','named-file','contracts/writes.json: mentions SQLite or holds a SQL write'),
                          ('main.rs','named-file','scripts/db.sh: mentions SQLite or holds a SQL write'),
                          ('persistence-whitelist.json','whitelist','read_as_data contracts/empty.json: no reason given'),
                          ('persistence-whitelist.json','whitelist','read_as_data contracts/writes.json: holds a SQL write'),
                          ('persistence-whitelist.json','whitelist','read_as_data scripts/db.sh: not a JSON or Markdown file')])
    # CR-034: product code may embed (include_str!/include_bytes!) and name a Markdown file under resources/ that the
    # whitelist's embedded_markdown lists with its reason, identified by its own path (a regular, non-executable file of
    # the repository reached through no symbolic link), whose prose mentions SQLite and which holds no SQL write. The
    # tests keep three things apart (CR34-51): the allowed case (new), the refusals the exception leaves as they were
    # (the same included-file, named-file and symlink hits as before CR-034), and the entry diagnostics of check 6 (new).
    EMBED_F='#![forbid(clippy::disallowed_methods)]\n#![forbid(unsafe_code)]\n'
    EMBED_UP='../../../'
    EMBED_KINDS=('included-file','named-file','symlink')
    def embedded_fixture(self,includes,names=()):
        """A repository whose whitelist lists resources/skills/listed/SKILL.md (valid) and entries the exception does
        not cover, and whose crates/hoh-app/src/main.rs embeds `includes` and names `names` (paths as written)."""
        main=self.EMBED_F+'fn main(){ let _ = ('+', '.join(
            [f'include_str!("{p}")' for p in includes]+[f'"{p}"' for p in names])+'); }'
        prose={'resources/skills/listed/SKILL.md':'Keep the store in SQLite (WAL mode).\n',
               'resources/skills/unlisted/SKILL.md':'SQLite busy is a failure class.\n',
               'resources/skills/writes/SKILL.md':'SQLite notes.\n\n    INSERT INTO runs VALUES (1);\n',
               'resources/tools/run.md':'SQLite notes, but executable.\n','resources/tools/tool.sh':'sqlite3 x.db\n',
               'contracts/embedded.md':'SQLite notes outside resources.\n',
               'resources/skills/noreason/SKILL.md':'SQLite prose.\n'}
        embedded={'resources/skills/listed/SKILL.md':'built-in skill text naming SQLite, embedded as data',
                  'resources/skills/writes/SKILL.md':'listed, but it holds a SQL write',
                  'resources/skills/link.md':'listed, but a symbolic link to a listed file',
                  'resources/skills/jump/SKILL.md':'listed, but reached through a linked directory',
                  'resources/skills/jump/../listed/SKILL.md':'listed, but not in normal form',
                  'resources/skills/missing.md':'listed, but there is no such file',
                  'resources/ext/outside.md':'listed, but reached through a link leaving the repository',
                  'resources/tools/run.md':'listed, but executable','resources/tools/tool.sh':'listed, but a script',
                  'contracts/embedded.md':'listed, but not under resources/',
                  'resources/skills/plain/SKILL.md':'listed, but it mentions no SQLite',
                  'resources/skills/noreason/SKILL.md':''}
        whitelist={'files':{'clippy.toml':'fixture',**{rel:'fixture' for rel in prose}},'embedded_markdown':embedded}
        files={'crates/hoh-app/src/main.rs':main,**prose,'resources/skills/plain/SKILL.md':'No database here.\n',
               'scripts/product/persistence-whitelist.json':json.dumps(whitelist)}
        return files,{'symlinks':{'resources/skills/link.md':'listed/SKILL.md','resources/skills/jump':'listed',
                                  'resources/ext':'../..'},'modes':{'resources/tools/run.md':0o755}}
    def test_listed_embedded_markdown_under_resources_is_no_hit(self):
        # The allowed case: the listed file, embedded through a path with `..` that crosses no link and named from the
        # repository root, is no hit; the whole scan passes (the other entries are not used here, so they are left out).
        rel='resources/skills/listed/SKILL.md'
        whitelist={'files':{'clippy.toml':'fixture',rel:'fixture'},'embedded_markdown':{rel:'built-in skill text naming SQLite'}}
        files={'crates/hoh-app/src/main.rs':self.EMBED_F+'fn main(){ let _ = (include_str!("'+self.EMBED_UP+rel+'"), '
               'include_bytes!("../../hoh-app/src/'+self.EMBED_UP+rel+'"), "'+rel+'"); }',
               rel:'Keep the store in SQLite (WAL mode).\n','scripts/product/persistence-whitelist.json':json.dumps(whitelist)}
        rc,res=self.run_scan(files,whitelist=False)
        self.assertEqual((rc,res['status'],res['hits']),(0,'PASS',[]))
    def test_embedded_files_the_exception_does_not_cover_keep_their_hits(self):
        # Unchanged refusals, the same hits before and after CR-034 (green on both scanners): an unlisted file, a listed
        # file holding a SQL write, a symbolic link to a listed file, a path leaving the repository through a link, an
        # executable file, a script, Markdown outside resources/, and (CR34-50) any path crossing a linked directory,
        # even when `..` after the link lands on the listed file and even when the link is ignored by git.
        up=self.EMBED_UP;mention=': mentions SQLite or holds a SQL write'
        refused=['resources/skills/unlisted/SKILL.md','resources/skills/writes/SKILL.md','resources/skills/link.md',
                 'resources/tools/run.md','resources/tools/tool.sh','contracts/embedded.md',
                 'resources/skills/jump/SKILL.md','resources/skills/jump/../listed/SKILL.md']
        outside=['resources/ext/outside.md','../outside.md']
        for git in (None,'resources/skills/jump\n'):
            with self.subTest(jump='ignored by git' if git else 'in the candidate'):
                # Each include's literal names its file too; the last literal names one from the repository root.
                files,extra=self.embedded_fixture([up+p for p in refused+outside],['resources/skills/jump/../listed/SKILL.md'])
                rc,res=self.run_scan(files,whitelist=False,git=git,**extra)
                self.assertEqual(rc,1)
                symlinks=[('resources/ext','symlink','-> ../..'),('resources/skills/link.md','symlink','-> listed/SKILL.md')]
                if git is None:
                    symlinks.append(('resources/skills/jump','symlink','-> listed'))
                self.assertEqual(sorted((h['path'],h['kind'],h['match']) for h in res['hits'] if h['kind'] in self.EMBED_KINDS),sorted(
                    [('crates/hoh-app/src/main.rs','included-file',f'{name}{mention}') for name in
                     ('SKILL.md','SKILL.md','SKILL.md','run.md','tool.sh','embedded.md','SKILL.md','SKILL.md')]
                    +[('crates/hoh-app/src/main.rs','included-file',f'{up}{rel}: outside the repository') for rel in outside]
                    +[('crates/hoh-app/src/main.rs','named-file',f'{up}{rel}{mention}') for rel in refused]
                    +[('crates/hoh-app/src/main.rs','named-file',f'resources/skills/jump/../listed/SKILL.md{mention}')]
                    +symlinks))
    def test_a_dotdot_after_a_file_is_not_a_directory_undone(self):
        # CR34-100: `..` undoes a real directory only; `<listed file>/../SKILL.md` is no path to the listed file (the
        # kernel and rustc answer ENOTDIR), so it keeps the include and named-file hits; `<directory>/../<dir>/SKILL.md`
        # stays a path to it (positive control).
        rel='resources/skills/listed/SKILL.md'
        whitelist={'files':{'clippy.toml':'fixture',rel:'fixture'},'embedded_markdown':{rel:'built-in skill text naming SQLite'}}
        for written,hit in ((rel+'/../SKILL.md',True),('resources/skills/listed/../listed/SKILL.md',False)):
            with self.subTest(written=written):
                files={'crates/hoh-app/src/main.rs':self.EMBED_F+'const S: &str = include_str!("'+self.EMBED_UP+written+'");\nfn main(){}',
                       rel:'Skill prose naming SQLite.\n','scripts/product/persistence-whitelist.json':json.dumps(whitelist)}
                rc,res=self.run_scan(files,whitelist=False)
                kinds=sorted(h['kind'] for h in res['hits'] if h['kind'] in self.EMBED_KINDS)
                self.assertEqual((rc,kinds),(1,['included-file','named-file']) if hit else (0,[]))
    def test_embedded_markdown_holding_any_sql_write_keeps_its_hits(self):
        # Unchanged refusals (green on both scanners): the exception covers prose only; an INSERT, UPDATE or DELETE
        # statement in a listed file keeps the include and the named file hits.
        for statement in ('INSERT INTO runs VALUES (1)','UPDATE runs SET status = 2','DELETE FROM runs WHERE id = 1'):
            with self.subTest(statement=statement):
                rel='resources/skills/s/SKILL.md'
                whitelist={'files':{'clippy.toml':'fixture',rel:'fixture'},'embedded_markdown':{rel:'built-in skill text'}}
                files={'crates/hoh-app/src/main.rs':self.EMBED_F+'const S: &str = include_str!("'+self.EMBED_UP+rel+'");\nfn main(){}',
                       rel:'SQLite prose.\n\n'+statement+';\n','scripts/product/persistence-whitelist.json':json.dumps(whitelist)}
                rc,res=self.run_scan(files,whitelist=False)
                self.assertEqual((rc,sorted((h['kind'],h['match']) for h in res['hits'] if h['kind'] in self.EMBED_KINDS)),
                                 (1,[('included-file','SKILL.md: mentions SQLite or holds a SQL write'),
                                     ('named-file',f'{self.EMBED_UP}{rel}: mentions SQLite or holds a SQL write')]))
    def test_every_embedded_markdown_entry_is_checked(self):
        # New configuration diagnostics of check 6 (CR-034): every embedded_markdown entry but the valid one is a hit,
        # whether or not anything embeds it.
        files,extra=self.embedded_fixture([])
        rc,res=self.run_scan(files,whitelist=False,**extra)
        self.assertEqual(rc,1)
        self.assertEqual(sorted(h['match'] for h in res['hits'] if h['kind']=='whitelist'),sorted(
            f'embedded_markdown {rel}: {problem}' for rel,problem in
            (('contracts/embedded.md','not a Markdown file under resources/'),
             ('resources/ext/outside.md','not a regular file of the repository'),
             ('resources/skills/jump/../listed/SKILL.md','not a Markdown file under resources/'),
             ('resources/skills/jump/SKILL.md','not a regular file of the repository'),
             ('resources/skills/link.md','not a regular file of the repository'),
             ('resources/skills/missing.md','not a regular file of the repository'),
             ('resources/skills/noreason/SKILL.md','no reason given'),
             ('resources/skills/plain/SKILL.md','mentions no SQLite and holds no SQL write'),
             ('resources/skills/writes/SKILL.md','holds a SQL write'),
             ('resources/tools/run.md','executable'),
             ('resources/tools/tool.sh','not a Markdown file under resources/'))))
    def test_writes_to_the_append_only_tables_are_hits_outside_their_allowed_functions(self):
        # docs/adr/ADR-029.md decision 6 (J1; M2T18D-56, -152, -257, -356, -753): anywhere in the members' Rust sources,
        # persistence and tests included, an UPDATE, DELETE, REPLACE or upsert of acceptance_results or evidence is a
        # hit unless the whitelist's append_only_allow names its file, function and statement with a reason; the trigger
        # DDL, a plain INSERT and INSERT OR IGNORE are no hits; an entry without a reason or no longer used is a hit.
        allow=[{'file':'crates/hoh-core/src/persistence/evidence.rs','function':'amend','statement':'UPDATE acceptance_results','reason':'the repository interface the database refuses'},
               {'file':'crates/hoh-core/src/persistence/evidence.rs','function':'gone','statement':'UPDATE evidence','reason':'not there any more'},
               {'file':'crates/hoh-core/src/persistence/evidence.rs','function':'other','statement':'DELETE FROM acceptance_results','reason':''}]
        src=('fn amend(){ let _ = "UPDATE acceptance_results SET status = ?1 WHERE ac_id = ?2"; }\n'
             'fn other(){ let _ = "UPDATE evidence SET outcome = ?1"; let _ = "DELETE FROM acceptance_results";\n'
             ' let _ = "INSERT OR REPLACE INTO evidence VALUES (1)"; let _ = "REPLACE INTO main.acceptance_results VALUES (1)";\n'
             ' let _ = concat!("INSERT INTO acceptance_results VALUES (1) ", "ON CONFLICT(ac_id) DO UPDATE SET status = 2");\n'
             ' let _ = "UPDATE acceptance_results SET status = ?1"; }\n'
             'fn fine(){ let _ = "CREATE TEMP TRIGGER t BEFORE UPDATE ON main.acceptance_results BEGIN SELECT RAISE(ABORT, \'x\'); END";\n'
             ' let _ = "INSERT INTO acceptance_results VALUES (1)"; let _ = "INSERT OR IGNORE INTO evidence VALUES (1)"; }\n')
        files={'crates/hoh-core/src/persistence/evidence.rs':src,
               'crates/hoh-app/tests/fixture.rs':'fn t(){ let _ = "DELETE FROM evidence WHERE 1"; }',
               'scripts/product/persistence-whitelist.json':json.dumps({'files':{'clippy.toml':'fixture'},'append_only_allow':allow})}
        rc,res=self.run_scan(files,whitelist=False)
        self.assertEqual(rc,1)
        got=sorted((h['path'].rsplit('/',1)[-1],h['kind'],h['match']) for h in res['hits'] if h['kind'].startswith('append-only'))
        self.assertEqual(got,
                         [('evidence.rs','append-only','other: DELETE FROM ACCEPTANCE_RESULTS'),
                          ('evidence.rs','append-only','other: INSERT INTO ACCEPTANCE_RESULTS VALUES (1) ON CONFLICT(AC_ID) DO UPDATE'),
                          ('evidence.rs','append-only','other: INSERT OR REPLACE INTO EVIDENCE'),
                          ('evidence.rs','append-only','other: REPLACE INTO MAIN.ACCEPTANCE_RESULTS'),
                          ('evidence.rs','append-only','other: UPDATE ACCEPTANCE_RESULTS SET'),
                          ('evidence.rs','append-only','other: UPDATE EVIDENCE SET'),
                          ('fixture.rs','append-only','t: DELETE FROM EVIDENCE'),
                          ('persistence-whitelist.json','append-only-allow','evidence.rs gone UPDATE evidence: not used'),
                          ('persistence-whitelist.json','append-only-allow','evidence.rs other DELETE FROM acceptance_results: no reason given')])
    def test_an_allowed_functions_allowance_ends_with_its_body(self):
        # docs/adr/ADR-029.md decision 6 (M2T18R-02): a write after the allowed function's body, at module level or in
        # an item that follows it, is not inside that function and stays a hit; the same write inside the body is
        # allowed.
        allow=[{'file':'crates/hoh-core/src/persistence/evidence.rs','function':'amend','statement':'UPDATE acceptance_results','reason':'the refused interface'}]
        src=('fn amend(x: u8) -> Result<(), E> where E: Into<u8> { if x > 0 { let _ = "UPDATE acceptance_results SET status = ?1"; } Ok(()) }\n'
             'const SQL: &str = "UPDATE acceptance_results SET status = ?2";\n'
             'struct S { f: u8 }\nimpl S { const Q: &str = "UPDATE acceptance_results SET status = ?3"; }\n')
        files={'crates/hoh-core/src/persistence/evidence.rs':src,
               'scripts/product/persistence-whitelist.json':json.dumps({'files':{'clippy.toml':'fixture'},'append_only_allow':allow})}
        rc,res=self.run_scan(files,whitelist=False)
        self.assertEqual(rc,1)
        got=sorted(h['match'] for h in res['hits'] if h['kind'].startswith('append-only'))
        self.assertEqual(got,[': UPDATE ACCEPTANCE_RESULTS SET'])
    def test_append_only_writes_are_found_whatever_their_table_is_written_as(self):
        # docs/adr/ADR-029.md decision 6 (M2T18R-52): an alias, INDEXED BY, NOT INDEXED, a quoted or bracketed table name
        # and a schema prefix (main., temp.) do not hide a write to an append-only table.
        src=('fn w(){ let _ = "UPDATE evidence AS e SET outcome = 1"; }\n'
             'fn x(){ let _ = "UPDATE evidence INDEXED BY i SET outcome = 1"; let _ = "UPDATE acceptance_results NOT INDEXED SET status = 1"; }\n'
             'fn y(){ let _ = "DELETE FROM \\"evidence\\""; let _ = "DELETE FROM `acceptance_results`"; let _ = "REPLACE INTO [evidence] VALUES (1)"; }\n'
             'fn z(){ let _ = "UPDATE temp.evidence SET outcome = 1"; let _ = "UPDATE main.\\"acceptance_results\\" SET status = 1"; }\n'
             'fn fine(){ let _ = "UPDATE evidence_index SET x = 1"; let _ = "DELETE FROM evidences"; }\n')
        rc,res=self.run_scan({'crates/hoh-core/src/persistence/evidence.rs':src})
        self.assertEqual(rc,1)
        got=sorted(h['match'].split(':',1)[0] for h in res['hits'] if h['kind']=='append-only')
        self.assertEqual(got,['w','x','x','y','y','y','z','z'])
        # M2T18R-101: quoted schema, alias and index names too.
        src2=('fn q(){ let _ = "UPDATE evidence AS \\"e\\" SET outcome = 1"; let _ = "UPDATE evidence INDEXED BY \\"evidence_idx\\" SET outcome = 1"; }\n'
              'fn r(){ let _ = "UPDATE \\"main\\".\\"evidence\\" SET outcome = 1"; let _ = "DELETE FROM `temp`.[acceptance_results]"; }\n')
        rc,res=self.run_scan({'crates/hoh-core/src/persistence/evidence.rs':src2})
        self.assertEqual(rc,1)
        got=sorted(h['match'].split(':',1)[0] for h in res['hits'] if h['kind']=='append-only')
        self.assertEqual(got,['q','q','r','r'])
    def test_new_rusqlite_features_need_the_boundary_extended(self):
        rc,res=self.run_scan({},features=['bundled','default','backup'])
        self.assertEqual(self.kinds(res),[('Cargo.lock','rusqlite-feature')])
    CR047_OBSERVER='''//! The debug-only getRun statement observer (CR-047).
#![cfg(debug_assertions)]
#![deny(clippy::disallowed_methods)]

use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::{Connection, Error};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Debug, Default)]
pub(super) struct Sink(Arc<Mutex<Option<Vec<String>>>>);

/// Install the statement trace on a read connection (a trace_v2 call in a comment is not one).
pub(super) fn install(conn: &mut Connection) -> Result<Sink, Error> {
    let sink = Sink::default();
    let record = sink.0.clone();
    #[allow(clippy::disallowed_methods)]
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(move |event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(_, sql) = event {
                if let Some(statements) = record.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
                    statements.push(sql.to_owned());
                }
            }
        }),
    )?;
    Ok(sink)
}

impl Sink {
    pub(in crate::persistence) fn arm(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Vec::new());
    }
}
'''
    def test_cr047_trace_api_is_confined_to_the_debug_only_observer(self):
        observer='crates/hoh-core/src/persistence/get_run_trace.rs'
        safe=self.CR047_OBSERVER
        trace=['bundled','default','trace']
        rc,res=self.run_scan({observer:safe},features=trace)
        self.assertEqual((rc,res['hits']),(0,[]))
        pragma='let _: Result<i64, Error> = conn.pragma_query_value(None, "user_version", |r| r.get(0));\n    '
        for label,text in {
            # The observer outside #[cfg(debug_assertions)]: in a release cfg, or with no cfg at all.
            'release-cfg':safe.replace('#![cfg(debug_assertions)]','#![cfg(not(debug_assertions))]'),
            'no-cfg':safe.replace('#![cfg(debug_assertions)]\n',''),
            'always-cfg':safe.replace('#![cfg(debug_assertions)]','#![cfg(any(debug_assertions, not(debug_assertions)))]'),
            'no-deny':safe.replace('#![deny(clippy::disallowed_methods)]\n',''),
            'allow-all':safe.replace('#![deny(clippy::disallowed_methods)]','#![deny(clippy::disallowed_methods)]\n#![allow(clippy::all)]'),
            'second-allow':safe.replace('    pub(in crate::persistence) fn arm','    #[allow(clippy::disallowed_methods)]\n    pub(in crate::persistence) fn arm'),
            'allow-elsewhere':safe.replace('    #[allow(clippy::disallowed_methods)]\n    conn.trace_v2','    conn.trace_v2').replace('    let record =','    #[allow(clippy::disallowed_methods)]\n    let record ='),
            # A second trace_v2 site in the observer, on its own connection parameter or another.
            'second-trace-site':safe+'fn again(c: &mut Connection) { let _ = c.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<\'_>)>); }\n',
            'removal-call':safe.replace('    Ok(sink)','    conn.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<\'_>)>)?;\n    Ok(sink)'),
            # CR046I-301 canaries: a pragma on the connection, and on an alias of it.
            'pragma':safe.replace('    let sink = Sink::default();','    '+pragma+'let sink = Sink::default();'),
            'aliased-pragma':safe.replace('    let sink = Sink::default();','    let c = &*conn;\n    '+pragma.replace('conn.','c.')+'let sink = Sink::default();'),
            'aliased-trace':safe.replace('    let sink = Sink::default();','    let c = conn;\n    let sink = Sink::default();').replace('    conn.trace_v2','    c.trace_v2'),
            'other-method':safe.replace('    let sink = Sink::default();','    let _ = conn.is_autocommit();\n    let sink = Sink::default();'),
            'second-connection':safe+'fn other(c: &Connection) -> bool { c.is_autocommit() }\n',
            'crate-path':safe+'fn reader(r: &super::Reader) {}\n',
            'crate-import':safe.replace('use std::sync','use super::sqlite_error;\nuse std::sync'),
            'ffi-import':safe.replace('use std::sync','use rusqlite::ffi;\nuse std::sync'),
            'rusqlite-path':safe+'fn log() { rusqlite::trace::log(0, "x"); }\n',
            'module':safe+'mod inner { pub fn f() {} }\n',
        }.items():
            with self.subTest(label=label):
                rc,res=self.run_scan({observer:text},features=trace)
                self.assertEqual(rc,1,res)
                self.assertIn((observer,'trace-boundary'),self.kinds(res))
        outside='crates/hoh-core/src/persistence/other.rs'
        for path,text in [
            # A second trace_v2 site, in persistence, in its inline tests, in another member and in a test target.
            (outside,'fn f(c: &mut rusqlite::Connection) { let _ = c.trace_v2(rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT, None::<fn(rusqlite::trace::TraceEvent<\'_>)>); }'),
            (outside,'fn f() {}\n#[cfg(test)]\nmod tests {\n    fn t(c: &mut Connection) { let _ = c.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<\'_>)>); }\n}'),
            ('crates/hoh-app/src/main.rs','fn main() { let mut c = open(); let _ = c.trace_v2(Default::default(), None::<fn(_)>); }'),
            ('crates/hoh-app/tests/t.rs','#[test] fn t() { let _ = conn().trace_v2(Default::default(), None::<fn(_)>); }'),
            # trace::log and trace::config_log, however imported.
            (outside,'fn f() { rusqlite::trace::log(0, "x"); }'),
            (outside,'use rusqlite::trace::log;\nfn f() { log(0, "x"); }'),
            (outside,'use rusqlite::{Connection, trace};\nfn f() { trace::log(0, "x"); }'),
            (outside,'use rusqlite::*;\nfn f() { trace::log(0, "x"); }'),
            (outside,'use rusqlite::*;\nuse trace::{log as write_log};\nfn f() { write_log(0, "x"); }'),
            (outside,'fn f() { let _ = unsafe { rusqlite::trace::config_log(None) }; }'),
            (outside,'use rusqlite as r;\nfn f() { r::Connection::open_in_memory(); }'),
            ('crates/hoh-agents/src/lib.rs','pub fn f(e: &rusqlite::trace::TraceEvent<\'_>) {}'),
            # CR046I-500: one negative per rule that it alone catches (each other rule passes it).
            # The config_log name, reached through a glob import (no rusqlite::trace path, no trace::log):
            (outside,'use rusqlite::*;\nfn f() { let _ = unsafe { trace::config_log(None) }; }'),
            # a trace type name, imported from a trace module named without rusqlite:
            (outside,'use rusqlite::*;\nuse trace::StmtRef;\nfn f(r: StmtRef<\'_>) {}'),
            # the rusqlite::trace path to an item no other rule names:
            (outside,'fn f() { rusqlite::trace::unlisted(1); }'),
            # a use naming rusqlite and trace that imports nothing the other rules name:
            (outside,'use rusqlite::{Connection, trace};\nfn f(t: trace::Unlisted) {}'),
        ]:
            with self.subTest(outside=text):
                rc,res=self.run_scan({observer:safe,path:text},features=trace)
                self.assertEqual(rc,1,res)
                self.assertIn((path,'trace-boundary'),self.kinds(res))
        # Not the trace API: persistence's own trace module, names that only contain the word, comments, literals.
        rc,res=self.run_scan({observer:safe,
                              outside:'pub use trace::{TaskItem, TasksPage};\nfn f(c: &Connection) { let _ = trace::tasks_page(c); let _ = super::trace::export(c); }\n'
                                      '// conn.trace_v2(..) and rusqlite::trace::log are named only in this comment\n'
                                      '#[cfg(debug_assertions)]\nmod get_run_trace;\npub use get_run_trace::{DebugGetRunTrace, observe as debug_observe_get_run_trace};\n'
                                      'fn g() -> &\'static str { "trace_v2" }\n'},features=trace)
        self.assertEqual((rc,res['hits']),(0,[]))
        # The canary calls trace_v2 and trace::log on purpose: static.sh requires clippy to refuse each.
        rc,res=self.run_scan({observer:safe,'crates/hoh-core/src/clippy_canary.rs':'fn t(m: &mut Connection) { let _ = m.trace_v2(rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT, None::<fn(rusqlite::trace::TraceEvent<\'_>)>); rusqlite::trace::log(0, "canary"); }'},features=trace)
        self.assertEqual((rc,res['hits']),(0,[]))
    def test_cr047_trace_functions_are_required_in_clippy_toml_and_the_canary(self):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import persistence_scan as ps
        self.assertIn('trace',ps.KNOWN_RUSQLITE_FEATURES)
        for path in ['rusqlite::Connection::trace_v2','rusqlite::trace::log','rusqlite::trace::config_log']:
            with self.subTest(path=path):
                self.assertIn(path,ps.REQUIRED)
                rc,res=self.run_scan({},clippy=clippy_toml(skip=(path,)))
                self.assertEqual(rc,1)
                self.assertIn(('clippy.toml','clippy-config'),self.kinds(res))
        # The canary must call trace_v2 and log; config_log is unsafe and refused by forbid(unsafe_code).
        self.assertLessEqual({'rusqlite::Connection::trace_v2','rusqlite::trace::log'},ps.CANARY_REQUIRED)
        self.assertNotIn('rusqlite::trace::config_log',ps.CANARY_REQUIRED)
        canary=(ROOT/'crates/hoh-core/src/clippy_canary.rs').read_text()
        self.assertIn('.trace_v2(',canary)
        self.assertIn('rusqlite::trace::log(',canary)
    def test_members_are_found_from_metadata_and_path_or_include_are_hits(self):
        # M2T01R-14/-21: a member outside crates/, a module compiled through #[path], and include!.
        dirs={'hoh-core':'engine/hoh-core'}
        rc,res=self.run_scan({'engine/hoh-core/src/lib.rs':'#[path = "../database_ops.rs"]\nmod ops;\nconst X: &str = include!("../sql.rs");',
                              'engine/hoh-core/database_ops.rs':'#![allow(clippy::disallowed_methods)]\nfn w(){}',
                              'engine/hoh-core/src/persistence/mod.rs':'fn p(){}'},dirs=dirs)
        self.assertEqual(rc,1)
        self.assertEqual(self.kinds(res),[('engine/hoh-core/database_ops.rs','lint-suppressed'),('engine/hoh-core/src/lib.rs','path-or-include')])
        self.assertEqual(res['files_scanned'],3)
    def test_sql_write_literals_are_decoded_and_joined_like_rust(self):
        # M2T01R-03: format! placeholders, concat!, a continuation inside a word, a hex escape, a raw string, upserts.
        src=('fn g(){let a=format!("UPDATE {table} SET state = ?1"); let b=concat!("INSERT ", "INTO t VALUES (1)");\n'
             'let c="INS\\\n      ERT INTO t VALUES (2)"; let d="DELETE\\x20FROM t"; let e=r#"replace into t values (3)"#;\n'
             'let f="INSERT OR IGNORE INTO t VALUES (4)"; let g="... ON CONFLICT(id) DO UPDATE SET x = 1";}')
        rc,res=self.run_scan({'crates/hoh-app/src/api.rs':src})
        self.assertEqual(rc,1)
        self.assertEqual(sorted(h['match'].upper() for h in res['hits']),sorted(['UPDATE {TABLE} SET','INSERT INTO','INSERT INTO','DELETE FROM','REPLACE INTO','INSERT OR IGNORE INTO','ON CONFLICT(ID) DO UPDATE']))
    def test_web_lockfiles_are_searched_through(self):
        # M2T01R-10: a transitive npm alias and a package object's name in a v3 lockfile.
        lock={'lockfileVersion':3,'packages':{'':{'dependencies':{'orm':'1'}},'node_modules/orm':{'version':'1','dependencies':{'db':'npm:better-sqlite3@12'}},
                                              'node_modules/db':{'name':'better-sqlite3','version':'12.0.0'}}}
        rc,res=self.run_scan({'crates/hoh-app/src/main.rs':'fn main(){}','web/package.json':json.dumps({'dependencies':{'orm':'1'}}),
                              'web/package-lock.json':json.dumps(lock)})
        self.assertEqual(rc,1)
        self.assertEqual(sorted(h['match'] for h in res['hits']),['better-sqlite3','npm:better-sqlite3@12'])
    def test_web_sqlite_dependencies_and_imports_are_hits(self):
        rc,res=self.run_scan({'crates/hoh-app/src/main.rs':'fn main(){}',
                              'web/package.json':json.dumps({'dependencies':{'db':'npm:better-sqlite3@12','react':'18'}}),
                              'web/src/a.ts':'import x from "sql.js-wrapper-sqlite";'})
        self.assertEqual(self.kinds(res),[('web/package.json','web-dependency'),('web/src/a.ts','web-import')])
    def test_an_empty_scan_fails_and_the_result_is_recorded(self):
        with tempfile.TemporaryDirectory() as d:
            out=Path(d)/'test-results.jsonl'
            rc,res=self.run_scan({},out=out)
            self.assertEqual((rc,res['status'],res['files_scanned']),(1,'FAIL',0))
            line=json.loads(out.read_text())
            self.assertEqual((line['test_id'],line['status']),('TEST-062-05','FAIL'))
            from jsonschema import Draft202012Validator
            Draft202012Validator(load_json(ROOT/'contracts/test-result.schema.json')).validate(line)

class SpawnScan(unittest.TestCase):
    """scripts/product/spawn_scan.py: docs/adr/ADR-031.md 设计修正 2, E as its corrections after the second
    implementation review leave it (the crate graph, the judging over clippy's places; the clippy and cargo metadata
    runs themselves are static.sh's)."""
    def scan(self):
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import spawn_scan
        return spawn_scan
    def manifest(self,sites=(),host_only=('hoh_app::gate::main',),stderr=()):
        return {'client_files':['crates/hoh-client/src/'],
                'host_only_files':['crates/hoh-app/src/host/','crates/hoh-app/src/gate.rs','crates/hoh-app/src/installer.rs'],
                'entry_files':['crates/hoh-app/src/main.rs'],'library_dirs':['crates/hoh-core/src/','crates/hoh-agents/src/'],
                'host_only_functions':list(host_only),'stderr_functions':['hoh_client::stderr::fd2'],
                'sites':[dict(zip(('file','item','count','owner','reason'),site)) for site in sites],
                'stderr_sites':[dict(zip(('file','item','count','reason'),site)) for site in stderr]}
    GATE=('crates/hoh-client/src/signals/owned.rs','hoh_core::spawn::Direct',1,'gate','the gate')
    def metadata(self,client_deps):
        """A cargo metadata resolve graph: hoh-client's deps as (name, kind) pairs, hoh-core has none, hoh-app needs
        hoh-client."""
        pkg=lambda n:{'id':f'{n} 0.0.0','name':n}
        dep=lambda n,k:{'pkg':f'{n} 0.0.0','dep_kinds':[{'kind':k}]}
        return {'packages':[pkg(n) for n in ('hoh-client','hoh-app','hoh-core','other')],
                'resolve':{'nodes':[{'id':'hoh-client 0.0.0','deps':[dep(n,k) for n,k in client_deps]},
                                    {'id':'hoh-app 0.0.0','deps':[dep('hoh-client',None)]},
                                    {'id':'other 0.0.0','deps':[dep('hoh-app',None)]},
                                    {'id':'hoh-core 0.0.0','deps':[]}]}}
    def test_the_client_crate_never_depends_on_the_hosts(self):
        # CLT-1350: the boundary is cargo's. A normal (or build) path from hoh-client to hoh-app, direct or through
        # another crate, fails; a dev-dependency (the client's tests' in-process host) does not.
        s=self.scan()
        self.assertEqual(s.closure_problems(self.metadata([('hoh-core',None),('hoh-app','dev')])),[])
        self.assertIn('hoh-client -> hoh-app',' '.join(s.closure_problems(self.metadata([('hoh-app',None)]))))
        self.assertIn('hoh-client -> other -> hoh-app',' '.join(s.closure_problems(self.metadata([('other','build')]))))
    def test_listed_places_pass_and_any_difference_fails(self):
        s=self.scan();gate=self.GATE
        self.assertEqual(s.judge([gate[:2]],self.manifest([gate])),[])
        self.assertIn('is listed x1 but found x2',' '.join(s.judge([gate[:2]]*2,self.manifest([gate]))))
        self.assertIn('is listed but no longer found',' '.join(s.judge([],self.manifest([gate]))))
        host=('crates/hoh-app/src/host/control.rs','std::process::Command::spawn')
        self.assertIn('is not listed',' '.join(s.judge([gate[:2],host],self.manifest([gate]))))
        self.assertIn('without a reason',' '.join(s.judge([host],self.manifest([(*host,1,'host-only',' ')]))))
        self.assertIn('no known owner',' '.join(s.judge([host],self.manifest([(*host,1,'helper','x')]))))
    def test_no_client_file_but_the_gate_starts_a_process_or_calls_a_host_only_function(self):
        s=self.scan()
        doctor=('crates/hoh-client/src/doctor/live.rs','hoh_core::spawn::Direct')
        self.assertIn('outside the gate',' '.join(s.judge([doctor],self.manifest())))
        self.assertIn('outside the gate',' '.join(s.judge([doctor],self.manifest([(*doctor,1,'host-only','x')]))))
        self.assertIn('only for',' '.join(s.judge([doctor],self.manifest([(*doctor,1,'gate','x')]))))
        client=('crates/hoh-client/src/client.rs','hoh_app::gate::main')
        self.assertIn('calls the host-only function',' '.join(s.judge([client],self.manifest())))
        self.assertEqual(s.judge([('crates/hoh-app/src/main.rs','hoh_app::gate::main')],self.manifest()),[])
        self.assertIn('outside the gate',' '.join(s.judge([('crates/hoh-client/src/follow.rs','nix::unistd::execvp')],self.manifest())))
    def test_places_are_read_from_clippy_by_lint_once_each_and_an_unresolved_entry_is_a_problem(self):
        s=self.scan()
        def message(code,text,file='crates/hoh-client/src/client.rs',line=3):
            return json.dumps({'reason':'compiler-message','message':{'code':{'code':code} if code else None,'message':text,
                               'spans':[{'is_primary':True,'file_name':file,'line_start':line,'column_start':5}]}})
        lines=[message('clippy::disallowed_methods','use of a disallowed method `std::os::unix::process::CommandExt::exec`'),
               message('clippy::disallowed_methods','use of a disallowed method `std::os::unix::process::CommandExt::exec`'),
               message('clippy::disallowed_types','use of a disallowed type `hoh_core::spawn::Direct`',line=9),
               message('clippy::needless_return','unneeded `return` statement'),
               message(None,'`hoh_app::gate::mainx` does not refer to a reachable function'),'not json']
        found,problems=s.found_in('\n'.join(lines))
        self.assertEqual(found,[('crates/hoh-client/src/client.rs','std::os::unix::process::CommandExt::exec'),
                                ('crates/hoh-client/src/client.rs','hoh_core::spawn::Direct')])
        self.assertEqual(len(problems),1)
        self.assertIn('does not refer to a reachable function',problems[0])
    def test_the_host_only_files_start_nothing_with_std_but_through_hoh_cores_spawn(self):
        # DC-FLAKE35 (docs/adr/ADR-021.md decision 8d, the spawn ledger): a start in the host process goes through
        # hoh-core's spawn.rs, so the ledger sees it; a std start in a host-only file fails even when listed.
        s=self.scan()
        for item in ('std::process::Command::spawn','std::process::Command::output','std::process::Command::status'):
            host=('crates/hoh-app/src/host/control.rs',item)
            self.assertIn('through hoh-core',' '.join(s.judge([host],self.manifest([(*host,1,'host-only','x')]))),item)
        spawner=('crates/hoh-core/src/spawn.rs','std::process::Command::spawn')
        self.assertEqual(s.judge([spawner],self.manifest([(*spawner,1,'spawner','x')])),[])
        gate=('crates/hoh-app/src/gate.rs','std::os::unix::process::CommandExt::exec')
        self.assertEqual(s.judge([gate],self.manifest([(*gate,1,'host-only','x')])),[])
    def test_the_plain_spawner_is_made_only_in_the_host_only_modules(self):
        s=self.scan()
        host=('crates/hoh-app/src/host/agents.rs','hoh_core::spawn::Direct')
        self.assertEqual(s.judge([host],self.manifest([(*host,1,'host-only','x')])),[])
        unit=('crates/hoh-app/src/installer.rs','hoh_core::spawn::Direct')
        self.assertEqual(s.judge([unit],self.manifest([(*unit,1,'entry','x')])),[])
        agents=('crates/hoh-agents/src/probe.rs','hoh_core::spawn::Direct')
        self.assertIn('only for the host-only modules',' '.join(s.judge([agents],self.manifest([(*agents,1,'host-only','x')]))))
    def test_client_entry_and_library_files_write_stderr_only_where_listed(self):
        # C, E and CLT-1352 (1), (3): a direct stderr write (dup2_stderr and the client's stderr functions included) in
        # a client, entry or library file is listed with its count; in host-only code it is not the client's.
        s=self.scan()
        fd2=('crates/hoh-client/src/stderr.rs','std::io::stderr')
        self.assertEqual(s.judge([fd2],self.manifest(stderr=[(*fd2,1,'the writer')])),[])
        self.assertIn('writes stderr directly',' '.join(s.judge([fd2],self.manifest())))
        for other in [('crates/hoh-client/src/doctor/live.rs','std::eprintln'),('crates/hoh-client/src/prompt.rs','hoh_client::stderr::fd2'),
                      ('crates/hoh-app/src/main.rs','rustix::stdio::dup2_stderr'),('crates/hoh-agents/src/probe.rs','std::eprintln'),
                      ('crates/hoh-core/src/persistence/selftest.rs','std::io::stderr')]:
            self.assertIn('writes stderr directly',' '.join(s.judge([fd2,other],self.manifest(stderr=[(*fd2,1,'w')]))),other)
        self.assertIn('listed x1 as a stderr site but found x2',' '.join(s.judge([fd2,fd2],self.manifest(stderr=[(*fd2,1,'w')]))))
        self.assertIn('no longer found',' '.join(s.judge([],self.manifest(stderr=[(*fd2,1,'w')]))))
        self.assertIn('is not a client',' '.join(s.judge([],self.manifest(stderr=[('crates/hoh-app/src/host/http.rs','std::io::stderr',0,'w')]))))
        self.assertEqual(s.judge([('crates/hoh-app/src/host/http.rs','std::io::stderr')],self.manifest()),[])
        self.assertIn('rustix::stdio::dup2_stderr',s.configuration([],[]))
        self.assertIn('nix::unistd::fork',s.configuration([],[]))
    def test_the_shipped_list_names_known_owners_with_reasons(self):
        s=self.scan();manifest=json.loads((ROOT/'scripts/product/spawn-sites.json').read_text())
        found=[(e['file'],e['item']) for e in manifest['sites']+manifest['stderr_sites'] for _ in range(e['count'])]
        self.assertEqual(s.judge(found,manifest),[])
        self.assertEqual(s.classify(manifest)[1],[])
        self.assertEqual(manifest['client_files'],['crates/hoh-client/src/','crates/hoh-width/src/'])
    def test_a_client_file_never_names_stderr_by_its_path(self):
        # CLT-1254: the one check with no type to resolve.
        s=self.scan()
        with tempfile.TemporaryDirectory() as d:
            root=Path(d);f=root/'crates/hoh-client/src/a.rs';f.parent.mkdir(parents=True)
            f.write_text('fn f() { let _ = std::fs::File::create("/dev/stderr"); }')
            m={'client_files':['crates/hoh-client/src/']}
            self.assertIn('names stderr by its path',' '.join(s.path_problems(m,root)))
            f.write_text('fn f() {}');self.assertEqual(s.path_problems(m,root),[])
    def test_a_width_crate_file_never_names_stderr_by_its_path(self):
        # Amendment 8 Q4: the shipped client_files list now covers crates/hoh-width/src/.
        s=self.scan()
        manifest=json.loads((ROOT/'scripts/product/spawn-sites.json').read_text())
        self.assertEqual(manifest['client_files'],['crates/hoh-client/src/','crates/hoh-width/src/'])
        with tempfile.TemporaryDirectory() as d:
            root=Path(d)
            f=root/'crates/hoh-width/src/a.rs'
            f.parent.mkdir(parents=True)
            f.write_text('fn f() { let _ = std::fs::File::create("/dev/stderr"); }')
            problems=s.path_problems(manifest, root)
            self.assertIn('crates/hoh-width/src/a.rs: a client file names stderr by its path (/dev/stderr), around its writer', problems)
            f.write_text('fn f() {}')
            self.assertEqual(s.path_problems(manifest, root), [])
    def test_no_allow_hides_a_place_and_tokios_process_starts_are_named(self):
        # CLT-1450, CLT-1452: the scan forces its three lints, so persistence's allow (or any other) hides nothing.
        # CLT-1454 (3): tokio's process starts are in the configuration; unresolved while no member enables the
        # feature, that is no problem, while any other unresolved entry still is.
        s=self.scan()
        for lint in s.LINTS:
            self.assertIn(f'--force-warn {lint}',s.rustflags())
        self.assertIn('--cap-lints warn',s.rustflags())
        self.assertIn('tokio::process::Command::spawn',s.configuration([],[]))
        line=lambda text:json.dumps({'reason':'compiler-message','message':{'code':None,'message':text,'spans':[]}})
        found,problems=s.found_in('\n'.join([line('`tokio::process::Command::output` does not refer to a reachable function'),
                                             line('`std::process::Command::spawnx` does not refer to a reachable function')]))
        self.assertEqual(found,[]);self.assertEqual(len(problems),1);self.assertIn('spawnx',problems[0])
        self.assertIn('outside the gate',' '.join(s.judge([('crates/hoh-client/src/prompt.rs','tokio::process::Command::spawn')],self.manifest())))
        # CLN3-01: once tokio's process feature is on, an optional entry that does not resolve is a problem too, and
        # all three starts are configured by their full paths.
        for m in ('spawn','output','status'):
            self.assertIn(f'tokio::process::Command::{m}',s.configuration([],[]))
        _,problems=s.found_in(line('`tokio::process::Command::spawnx` does not refer to a reachable function'),optional_may_be_unresolved=False)
        self.assertEqual(len(problems),1)
        meta=lambda feats:{'packages':[{'id':'t','name':'tokio'}],'resolve':{'nodes':[{'id':'t','features':feats}]}}
        self.assertTrue(s.tokio_process_enabled(meta(['process','rt'])));self.assertFalse(s.tokio_process_enabled(meta(['rt'])))
    def test_every_source_file_is_in_one_class(self):
        # CLT-1251, CLT-1350 (b): every .rs file under crates/*/src, tests.rs included, is in exactly one class.
        s=self.scan()
        with tempfile.TemporaryDirectory() as d:
            root=Path(d)
            for f in ['crates/hoh-client/src/client.rs','crates/hoh-client/src/session/tests.rs','crates/hoh-app/src/main.rs',
                      'crates/hoh-app/src/extra.rs','crates/hoh-core/src/lib.rs']:
                (root/f).parent.mkdir(parents=True,exist_ok=True);(root/f).write_text('')
            manifest={'client_files':['crates/hoh-client/src/'],'entry_files':['crates/hoh-app/src/main.rs'],
                      'library_dirs':['crates/hoh-core/src/'],'host_only_files':[]}
            classes,problems=s.classify(manifest,root)
            self.assertEqual(classes['crates/hoh-client/src/session/tests.rs'],'client_files')
            self.assertEqual(len(problems),1);self.assertIn('crates/hoh-app/src/extra.rs: in no class',problems[0])
            manifest['host_only_files']=['crates/hoh-app/src/main.rs','crates/hoh-app/src/extra.rs']
            self.assertIn('more than one class',' '.join(s.classify(manifest,root)[1]))

class ReleaseSeams(unittest.TestCase):
    """scripts/product/release_seams.sh (CLT-1256): the build check reads the release binary, or fails."""
    def run_on(self,path):
        return subprocess.run(['bash',str(ROOT/'scripts/product/release_seams.sh'),str(path)],capture_output=True,text=True)
    def test_a_missing_or_unreadable_binary_fails_and_only_a_clean_one_passes(self):
        with tempfile.TemporaryDirectory() as d:
            r=Path(d)
            self.assertEqual(self.run_on(r/'missing').returncode,1)
            (r/'clean').write_bytes(b'\x7fELF no seams here')
            self.assertEqual(self.run_on(r/'clean').returncode,0)
            (r/'held').write_bytes(b'\x7fELF ... HOH_DEBUG_HOLD_DIR ...')
            self.assertEqual(self.run_on(r/'held').returncode,1)
            (r/'dir').mkdir()
            self.assertEqual(self.run_on(r/'dir').returncode,1)

def proc_stat(pid):
    """The /proc/<pid>/stat the reap wait reads. A test replaces this with a path double."""
    return Path('/proc') / str(pid) / 'stat'

def _proc_state(stat):
    """One read of a /proc/<pid>/stat path. ENOENT or ESRCH means that pid is gone."""
    try:
        data = stat.read_bytes()
    except (FileNotFoundError, ProcessLookupError):
        return None
    return data.rsplit(b')', 1)[1].split()[0]

def _wait_proc_gone_or_zombie(stat, deadline):
    """The live test's wait: one read per poll. ENOENT and ESRCH are gone. Any other OSError, including
    PermissionError, propagates. The deadline is the caller's."""
    state = _proc_state(stat)
    while state not in (b'Z', None) and time.monotonic() < deadline:
        time.sleep(.02)
        state = _proc_state(stat)
    return state

class ProcessLifecycle(unittest.TestCase):
    def test_stdout_stderr_backpressure(self):
        with tempfile.TemporaryDirectory() as d:
            r=Path(d);rc,timed,_=execute([sys.executable,'-c','import sys;sys.stdout.write("x"*2000000);sys.stderr.write("y"*2000000)'],r,r/'out',r/'err',10)
            self.assertEqual(rc,0);self.assertFalse(timed);self.assertEqual((r/'out').stat().st_size,2000000);self.assertEqual((r/'err').stat().st_size,2000000)
    def test_termination_kills_stubborn_grandchild(self):
        with tempfile.TemporaryDirectory() as d:
            r=Path(d);pidfile=r/'pid'
            # The pid file appears whole or not at all (written under another name, then renamed): open(...,"w") alone
            # creates it empty before the write, and a reader polling exists() could read '' (FLAKE-27).
            child='import os,signal,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); open('+repr(str(pidfile)+'.tmp')+',"w").write(str(os.getpid())); os.replace('+repr(str(pidfile)+'.tmp')+','+repr(str(pidfile))+'); time.sleep(60)'
            parent='import subprocess,sys,time; subprocess.Popen([sys.executable,"-c",'+repr(child)+']);time.sleep(60)'
            proc=subprocess.Popen([sys.executable,'-c',parent],cwd=r,start_new_session=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            try:
                deadline=time.monotonic()+10
                while time.monotonic()<deadline and not pidfile.exists():time.sleep(.02)
                self.assertTrue(pidfile.exists(),'child did not reach ready marker')
                pid=int(pidfile.read_text());terminate_group(proc,grace=.4)
                stat=proc_stat(pid);deadline=time.monotonic()+2
                state=_wait_proc_gone_or_zombie(stat, deadline)
                if state is not None:self.assertEqual(state, b'Z', 'grandchild still running')
            finally:
                if proc.poll() is None:terminate_group(proc,grace=.2)
    def test_flake58_exists_then_read_races_the_reap(self):
        # FLAKE-58 / LOW23-R-200: the live test's /proc/<pid>/stat access goes through a seam. exists() True and
        # read_bytes() ProcessLookupError is a reaped pid, which the old exists-then-read loop raises. LOW23-R-201:
        # PermissionError on that read propagates from the wait helper, not only from _proc_state.
        class Gone:
            def exists(self):
                return True
            def read_bytes(self):
                raise ProcessLookupError(3, 'No such process')
        class Missing:
            def read_bytes(self):
                raise FileNotFoundError(2, 'No such file or directory')
        class Running:
            def read_bytes(self):
                return b'1 (sleep) R 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0'
        class Denied:
            def read_bytes(self):
                raise PermissionError(13, 'Permission denied')
        self.assertIsNone(_proc_state(Gone()))
        self.assertIsNone(_proc_state(Missing()))
        self.assertEqual(_proc_state(Running()), b'R')
        with self.assertRaises(PermissionError):
            _proc_state(Denied())
        self.assertIsNone(_wait_proc_gone_or_zombie(Gone(), time.monotonic() + 0.5))
        state = _wait_proc_gone_or_zombie(Running(), time.monotonic())
        with self.assertRaises(AssertionError) as caught:
            if state is not None:
                self.assertEqual(state, b'Z', 'grandchild still running')
        self.assertIn('grandchild still running', str(caught.exception))
        with self.subTest('permission'):
            with self.assertRaises(PermissionError):
                _wait_proc_gone_or_zombie(Denied(), time.monotonic() + 0.5)
        with self.subTest('seam'):
            # LOW24-R-106: the live test reads /proc through proc_stat. A body that uses os.path and open
            # (M4e) never calls the seam, so this call list stays empty.
            # LOW24-R-202: SeamPath exists() is true and read_bytes raises for /proc/*/stat, so a body that
            # calls proc_stat and then reads a Path of its own still dies (O12). LOW24-R-201: the stat
            # proc_stat returned was read at least once (O13 sets state to None and never reads it).
            seen = []
            reads = []

            class ReadStat:
                def exists(self):
                    return True

                def read_bytes(self):
                    reads.append(1)
                    raise ProcessLookupError(3, 'No such process')

            def recording(pid):
                seen.append(pid)
                return ReadStat()

            # The concrete class (PosixPath): Python 3.11 cannot subclass Path itself (no _flavour); 3.12+ can
            # subclass either (LOW24 CI fix).
            real = type(Path())

            class SeamPath(real):
                def exists(self):
                    parts = self.parts
                    if len(parts) >= 3 and parts[1] == 'proc' and parts[-1] == 'stat':
                        return True
                    return super().exists()

                def read_bytes(self):
                    parts = self.parts
                    if len(parts) >= 3 and parts[1] == 'proc' and parts[-1] == 'stat':
                        raise ProcessLookupError(3, 'No such process')
                    return super().read_bytes()

            def fake_popen(_argv, *args, **kwargs):
                cwd = kwargs.get('cwd')
                if cwd is not None:
                    dest = os.path.join(os.fspath(cwd), 'pid')
                    tmp = dest + '.tmp'
                    with open(tmp, 'w', encoding='ascii') as handle:
                        handle.write('999001')
                    os.replace(tmp, dest)

                class Proc:
                    def poll(self):
                        return None
                return Proc()

            with patch('test_tools.Path', SeamPath), \
                    patch('test_tools.subprocess.Popen', fake_popen), \
                    patch('test_tools.terminate_group', lambda *a, **k: None), \
                    patch('test_tools.proc_stat', recording):
                self.test_termination_kills_stubborn_grandchild()
            self.assertEqual(seen, [999001], 'the live test did not read /proc through proc_stat')
            self.assertGreaterEqual(len(reads), 1, 'the live test did not read the stat proc_stat returned')
        # LOW24-R-301: main f1d94dcc's source pins, restored beside the seam (LOW24-R-201).
        import inspect
        src = inspect.getsource(self.test_termination_kills_stubborn_grandchild)
        self.assertIn('_wait_proc_gone_or_zombie(', src)
        self.assertNotIn('stat.exists()', src)
    def test_path_traversal(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(ValueError):safe_path(Path(d),'../outside')

PY=sys.executable
PLAN={'spawn-missing':{'mode':'mock','argv':['/nonexistent-m3ld100-command']},
      'ran-127':{'mode':'mock','argv':['bash','-c','exec /nonexistent-m3ld100-command']},
      'ok':{'mode':'mock','argv':[PY,'-c','print("MOCK UNIT CHECK ONLY")']},
      'sleepy':{'mode':'mock','argv':[PY,'-c','import time;time.sleep(30)']},
      'fail':{'mode':'mock','argv':[PY,'-c','import sys;sys.exit(9)']},
      'mutate':{'mode':'mock','argv':[PY,'-c','open("source.txt","w").write("modified")']},
      'live':{'mode':'live','argv':[PY,'-c','pass']},
      'artifact':{'mode':'mock','argv':[PY,'-c','import os;open(os.path.join(os.environ["HOH_EVIDENCE_DIR"],"result.json"),"w").write("{}")'],'artifacts':['result.json']},
      'missing-artifact':{'mode':'mock','argv':[PY,'-c','pass'],'artifacts':['result.json']},
      'escape':{'mode':'mock','argv':[PY,'-c','pass'],'cwd':'../'},
      'env':{'mode':'mock','argv':[PY,'-c','import json,os;open(os.path.join(os.environ["HOH_EVIDENCE_DIR"],"env.json"),"w").write(json.dumps(sorted(k for k in os.environ if k.startswith("HOH_"))))'],'artifacts':['env.json']}}

class Signals(unittest.TestCase):
    def test_sigterm_stops_child_and_surfaces(self):
        import threading
        with tempfile.TemporaryDirectory() as d:
            r=Path(d);previous=install_interrupt_handlers()
            try:
                threading.Timer(0.3,lambda:os.kill(os.getpid(),signal.SIGTERM)).start();start=time.monotonic()
                with self.assertRaises(Terminated):execute([sys.executable,'-c','import time;time.sleep(30)'],r,r/'o',r/'e',30,grace=0.5)
                self.assertLess(time.monotonic()-start,10)
            finally:restore_handlers(previous)
    def test_inherited_sigint_ignore_is_kept(self):
        # M3LS-200: a background run_check without job control starts with SIGINT ignored; a terminal Ctrl-C must not
        # end its check, while SIGTERM still does, and the ignore survives restore_handlers.
        child=('import json,os,signal,sys;from pathlib import Path;sys.path.insert(0,sys.argv[2])\n'
               'from common import Terminated,execute,install_interrupt_handlers,restore_handlers\n'
               'r=Path(sys.argv[1]);state={"inherited":signal.getsignal(signal.SIGINT)==signal.SIG_IGN}\n'
               'record=install_interrupt_handlers()\n'
               'state.update(recorded=signal.SIGINT in record,ignored=signal.getsignal(signal.SIGINT)==signal.SIG_IGN)\n'
               'for signum in (signal.SIGINT,signal.SIGTERM):\n'
               '    os.kill(os.getpid(),signum)\n'
               '    try:state[signum.name]=execute([sys.executable,"-c","pass"],r,r/"o",r/"e",30)[0]\n'
               '    except Terminated as e:state[signum.name]=str(e)\n'
               'restore_handlers(record);state["after"]=signal.getsignal(signal.SIGINT)==signal.SIG_IGN\n'
               'print(json.dumps(state))\n')
        with tempfile.TemporaryDirectory(prefix='m3ls200-') as d:
            p=subprocess.run(['sh','-c','trap "" INT; exec "$@"','sh',sys.executable,'-c',child,d,str(ROOT/'tools')],
                             capture_output=True,text=True,timeout=60)
        self.assertEqual(p.returncode,0,p.stderr)
        self.assertEqual(json.loads(p.stdout),{'inherited':True,'recorded':False,'ignored':True,'SIGINT':0,'SIGTERM':'SIGTERM','after':True})

class CandidateAndChecks(unittest.TestCase):
    def setUp(self):
        self.t=tempfile.TemporaryDirectory(prefix='hoh-candidate-');self.addCleanup(self.t.cleanup);self.root=Path(self.t.name);self.c,self.cr=init_repository(self.root,PLAN)
    def test_symlinked_artifact_rejected(self):
        p=self.root/'.hoh-dev/environment.json';real=self.root/'.hoh-dev/env-real.json';p.rename(real);p.symlink_to(real)
        with self.assertRaisesRegex(ValueError,'symlink'):verify(self.root,self.c)
    def test_clean_candidate(self):verify(self.root,self.c)
    def test_dirty_source(self):
        (self.root/'source.txt').write_text('changed')
        with self.assertRaisesRegex(ValueError,'dirty'):verify(self.root,self.c)
    def test_new_untracked_source(self):
        (self.root/'new.rs').write_text('new')
        with self.assertRaisesRegex(ValueError,'dirty'):verify(self.root,self.c)
    def test_environment_mutation(self):
        (self.root/'.hoh-dev/environment.json').write_text('{}')
        with self.assertRaisesRegex(ValueError,'changed'):verify(self.root,self.c)
    def test_forged_candidate_id(self):
        self.c['candidate_id']='CAND-'+'0'*64
        with self.assertRaisesRegex(ValueError,'identity'):verify(self.root,self.c)
    def runcheck(self,check,extra=(),out='check'):
        out=self.root/'.hoh-dev'/out
        args=['--check-id',check,'--candidate-file',str(self.root/'.hoh-dev/candidate.json'),'--out',str(out),*extra]
        err=io.StringIO()
        with patch.object(run_check,'ROOT',self.root),patch.object(run_check,'ref_for',lambda p:ref_for(p,self.root)),contextlib.redirect_stdout(io.StringIO()),contextlib.redirect_stderr(err):rc=run_check.main(args)
        return rc,(load_json(out/'execution.json') if (out/'execution.json').exists() else None),err.getvalue()
    def test_real_check_record(self):
        rc,r,_=self.runcheck('ok');self.assertEqual(rc,0);self.assertTrue(r['source_unchanged']);self.assertEqual((r['mode'],r['cwd']),('mock','.'))
        self.assertEqual(r['command'],PLAN['ok']['argv']);self.assertEqual(r['producer_attempt_id'],r['record_id'])
    def test_052_04_started_records_the_actual_spawn(self):
        for check,expected,code in [('ok',True,0),('spawn-missing',False,127),('ran-127',True,127)]:
            with self.subTest(check=check):
                rc,r,_=self.runcheck(check,out='started-'+check)
                self.assertIs(r.get('started'),expected)
                self.assertEqual(r['exit_code'],code)
                self.assertEqual(bool(rc),bool(code))

    def test_052_04_io_failure_after_spawn_does_not_claim_not_started(self):
        # Verify calls git too: inject only in execute's process, after candidate verification.
        execute=run_check.execute
        def faulted(*args,**kwargs):
            with patch('subprocess.Popen.communicate',side_effect=OSError('read failed after spawn')):
                return execute(*args,**kwargs)
        with patch.object(run_check,'execute',faulted):
            rc,r,_=self.runcheck('ok')
        self.assertNotEqual(rc,0)
        self.assertIs(r.get('started'),True)
        self.assertEqual(r['exit_code'],127)

    def test_052_04_interrupt_as_spawn_returns_reaps_the_group_and_records_started(self):
        # M3LS-50: a SIGTERM or SIGINT arriving as Popen returns (here: raised at the end of its __init__) still ends
        # the child's process group and is recorded as an interrupted run of a started command (130, started=true).
        real=subprocess.Popen
        for signum in (signal.SIGTERM,signal.SIGINT):
            with self.subTest(signal=signum.name):
                spawned=[]
                class Interrupted(real):
                    def __init__(self,*args,**kwargs):
                        super().__init__(*args,**kwargs);spawned.append(self.pid);signal.raise_signal(signum)
                execute=run_check.execute
                def injected(*args,**kwargs):
                    with patch('subprocess.Popen',Interrupted):return execute(*args,**kwargs)
                previous=signal.signal(signal.SIGINT,signal.default_int_handler)
                try:
                    with patch.object(run_check,'execute',injected):rc,r,_=self.runcheck('sleepy',out='interrupted-'+signum.name)
                finally:
                    signal.signal(signal.SIGINT,previous);alive=[]
                    for pid in spawned:
                        try:os.killpg(pid,signal.SIGKILL);alive.append(pid)
                        except ProcessLookupError:continue
                        try:os.waitpid(pid,0)
                        except ChildProcessError:pass
                self.assertEqual(len(spawned),1)
                self.assertEqual(alive,[],"the check's process group lived on")
                self.assertEqual(rc,130)
                self.assertIs(r.get('started'),True)
                self.assertEqual(r['exit_code'],130)

    def test_052_04_interrupt_before_a_failed_spawn_records_not_started(self):
        # M3LS-50: an interrupt that arrives before the command could be started is recorded 127, started=false.
        real=subprocess.Popen
        class Interrupted(real):
            def __init__(self,*args,**kwargs):
                signal.raise_signal(signal.SIGTERM);super().__init__(*args,**kwargs)
        execute=run_check.execute
        def injected(*args,**kwargs):
            with patch('subprocess.Popen',Interrupted):return execute(*args,**kwargs)
        with patch.object(run_check,'execute',injected):rc,r,_=self.runcheck('spawn-missing')
        self.assertEqual(rc,130)
        self.assertIs(r.get('started'),False)
        self.assertEqual(r['exit_code'],127)

    def test_052_04_all_interrupt_windows_keep_every_signal_and_restore_handlers(self):
        # DC-LS-B: actual signals, with deterministic seams around a real Popen. Both signals must be observed
        # without handler exceptions, and the owned group must be reaped before run_check returns.
        real_popen=subprocess.Popen;real_install=run_check.install_interrupt_handlers
        for window in ('before','inside','after','wait','failed','failed_value'):
            with self.subTest(window=window):
                spawned=[];records=[];raised=[];swaps=[];sent=[]
                previous=signal.signal(signal.SIGINT,signal.default_int_handler)
                originals={s:signal.getsignal(s) for s in (signal.SIGINT,signal.SIGTERM,signal.SIGHUP)}
                def send():
                    if sent:return
                    for signum in (signal.SIGTERM,signal.SIGHUP):
                        sent.append(signum)
                        try:signal.raise_signal(signum)
                        except BaseException as exc:raised.append(type(exc).__name__)
                def installed():
                    record=real_install();records.append(record);return record
                class Interrupted(real_popen):
                    def __init__(self,*args,**kwargs):
                        if window in ('failed','failed_value'):send()
                        if window=='failed_value':raise ValueError('injected invalid Popen argument')
                        super().__init__(*args,**kwargs);spawned.append(self)
                        if window=='inside':send()
                    def communicate(self,*args,**kwargs):
                        if window=='wait':send()
                        return super().communicate(*args,**kwargs)
                real_signal=signal.signal
                def replaced(*args):
                    swaps.append(args[0]);return real_signal(*args)
                def injected(*args,**kwargs):
                    if window=='before':send()
                    if window=='after':
                        on_spawn=kwargs['on_spawn']
                        def notified():on_spawn();send()
                        kwargs['on_spawn']=notified
                    with patch('subprocess.Popen',Interrupted),patch('signal.signal',replaced):
                        return execute(*args,**kwargs)
                try:
                    with patch.object(run_check,'install_interrupt_handlers',installed),patch.object(run_check,'execute',injected):
                        rc,r,_=self.runcheck('spawn-missing' if window=='failed' else 'sleepy',
                                             extra=['--timeout','0.2'],out='window-'+window)
                    restored={s:signal.getsignal(s) for s in originals}
                    self.assertEqual(raised,[],'signal handlers raised instead of recording')
                    self.assertEqual(swaps,[],'execute swapped handlers')
                    self.assertEqual(records[0].received,[signal.SIGTERM,signal.SIGHUP])
                    self.assertEqual(restored,originals)
                    self.assertEqual(rc,130)
                    started=window not in ('before','failed','failed_value')
                    self.assertIs(r['started'],started)
                    self.assertEqual(r['exit_code'],130 if started else 127)
                    self.assertFalse(r['timed_out'])
                    self.assertEqual(len(spawned),int(started))
                    for proc in spawned:
                        self.assertIsNotNone(proc.returncode)
                        with self.assertRaises(ChildProcessError):os.waitpid(proc.pid,os.WNOHANG)
                        with self.assertRaises(ProcessLookupError):os.killpg(proc.pid,0)
                    with self.assertRaises(KeyboardInterrupt):signal.raise_signal(signal.SIGINT)
                finally:
                    for proc in spawned:
                        if proc.poll() is None:terminate_group(proc,grace=.1)
                    restore_handlers(originals);signal.signal(signal.SIGINT,previous)

    def test_check_failing_exit(self):rc,r,_=self.runcheck('fail');self.assertEqual(rc,9);self.assertEqual(r['exit_code'],9)
    def test_check_mutating_source(self):
        rc,r,_=self.runcheck('mutate');self.assertNotEqual(rc,0);self.assertFalse(r['source_unchanged'])
    def test_mode_comes_from_plan(self):
        rc,r,_=self.runcheck('live');self.assertEqual(r['mode'],'live')
        with self.assertRaises(SystemExit):self.runcheck('ok',['--mode','live'],out='c2')
    def test_unplanned_command_refused(self):
        rc,r,err=self.runcheck('ok',['--','true']);self.assertEqual(rc,1);self.assertIsNone(r);self.assertIn('differs from the frozen check plan',err)
    def test_planned_command_echo_allowed(self):rc,r,_=self.runcheck('ok',['--',*PLAN['ok']['argv']]);self.assertEqual(rc,0)
    def test_candidate_file_outside_project_refused(self):
        with tempfile.TemporaryDirectory() as d:
            outside=Path(d)/'candidate.json';outside.write_text((self.root/'.hoh-dev/candidate.json').read_text())
            err=io.StringIO()
            with patch.object(run_check,'ROOT',self.root),contextlib.redirect_stdout(io.StringIO()),contextlib.redirect_stderr(err):
                rc=run_check.main(['--check-id','ok','--candidate-file',str(outside),'--out',str(self.root/'.hoh-dev/x')])
            self.assertEqual(rc,1);self.assertIn('inside the project',err.getvalue());self.assertFalse((self.root/'.hoh-dev/x').exists())
    def test_untracked_check_plan_refused(self):
        (self.root/'.hoh-dev/plan.json').write_text((self.root/'plan.json').read_text())
        with self.assertRaisesRegex(ValueError,'committed file'):freeze(self.root,self.root/'spec.md',self.root/'.hoh-dev/environment.json',self.root/'.hoh-dev/plan.json')
    def test_unknown_check_refused(self):rc,r,err=self.runcheck('nonexistent');self.assertEqual(rc,1);self.assertIn('not in the frozen check plan',err)
    def test_artifact_hashed(self):
        rc,r,_=self.runcheck('artifact');self.assertEqual(rc,0);self.assertEqual([a['name'] for a in r['artifacts']],['result.json'])
        self.assertTrue(r['artifacts'][0]['path'].startswith('.hoh-dev/check/artifacts/'))
    def test_missing_artifact_fails(self):
        rc,r,_=self.runcheck('missing-artifact');self.assertNotEqual(rc,0);self.assertEqual(r['missing_artifacts'],['result.json'])
    def test_cwd_escape_refused(self):rc,r,err=self.runcheck('escape');self.assertEqual(rc,1);self.assertIn('escapes',err)
    def test_the_check_variables_are_those_run_check_sets(self):
        # TB-01, TB-09: one list for the bridge, the bundle self-test and check.sh, equal to the HOH_ variables a real
        # run_check adds to a check's environment, however run_check.py builds them.
        from agent_task import CHECK_VARIABLES
        outer={k:os.environ.pop(k) for k in list(os.environ) if k.startswith('HOH_')}
        try:rc,r,_=self.runcheck('env')
        finally:os.environ.update(outer)
        self.assertEqual(rc,0)
        self.assertEqual(set(load_json(self.root/'.hoh-dev/check/artifacts/env.json')),set(CHECK_VARIABLES))
    def test_evidence_dir_append_only(self):
        self.runcheck('ok');
        with self.assertRaises(SystemExit):self.runcheck('ok')
    def test_candidate_manifest_immutable(self):
        out=self.root/'.hoh-dev/cand.json';out.write_text('{}')
        import candidate as cand
        with patch.object(cand,'ROOT',self.root),contextlib.redirect_stderr(io.StringIO()):
            rc=cand.main(['freeze','--spec',str(self.root/'spec.md'),'--environment',str(self.root/'.hoh-dev/environment.json'),'--test-plan',str(self.root/'plan.json'),'--out',str(out)])
        self.assertEqual(rc,1);self.assertEqual(out.read_text(),'{}')

class PromptRenderer(unittest.TestCase):
    def test_substitution(self):self.assertEqual(render('goal={{GOAL}}',{'GOAL':'中文'}),'goal=中文')
    def test_missing_field(self):
        with self.assertRaises(ValueError):render('{{GOAL}}',{})
    def test_empty_field(self):
        with self.assertRaises(ValueError):render('{{GOAL}}',{'GOAL':' '})
    def test_nested_field(self):
        with self.assertRaises(ValueError):render('{{GOAL}}',{'GOAL':'{{MISSING}}'})
    def test_all_role_templates(self):
        c=load_json(ROOT/'examples/prompt-context.json')
        for p in (ROOT/'resources/prompts').glob('*.md'):
            with self.subTest(role=p.name):self.assertNotIn('{{',render(p.read_text(),c))

class PrePr(unittest.TestCase):
    """scripts/dev/pre-pr.sh runs what CI's bundle job runs (PREPR-01, PREPR-02) and refuses arguments it does not know (PREPR-04)."""
    STEPS={'scripts/check.sh','scripts/bootstrap.sh','scripts/product/static.sh','scripts/product/deployment.sh'}
    def setUp(self):
        # The copy lives one level down in the test's own directory, so the default slot beside it (pre-pr's
        # default_slot: the parent of the checkout) is this test's file, never a machine-shared one (M4T03A-202).
        self.t=tempfile.TemporaryDirectory(prefix='hoh-prepr-');self.addCleanup(self.t.cleanup);self.root=Path(self.t.name)/'repo'
        (self.root/'scripts/dev').mkdir(parents=True);(self.root/'scripts/product').mkdir()
        shutil.copy(ROOT/'scripts/dev/pre-pr.sh',self.root/'scripts/dev/pre-pr.sh')
        shutil.copytree(ROOT/'scripts/product/m4measure',self.root/'scripts/product/m4measure',ignore=shutil.ignore_patterns('__pycache__'))
        self.calls=self.root/'calls';bin_=self.root/'bin';bin_.mkdir()
        recorder='#!/bin/sh\nprintf \'%s CI=%s\\n\' "$0 $*" "${CI-unset}" >>"$CALLS"\n'
        for step in self.STEPS:(self.root/step).write_text(recorder)
        for name in ['cargo','sudo','shellcheck']:
            p=bin_/name;p.write_text(recorder);p.chmod(0o755)
        env={k:v for k,v in os.environ.items() if k!='CI'}
        (self.root/'m4locks').mkdir()  # a fixture pair with no lock policy: this "host" registers no measurement lock (Q4)
        self.env=env|{'PATH':str(bin_)+os.pathsep+env.get('PATH',''),'CALLS':str(self.calls),'HOH_TEST_SLOT':str(self.root/'slot.lock'),
                      'HOH_M4_FIXTURE_LOCKS':str(self.root/'m4locks')}
    def pre_pr(self,*args):
        return subprocess.run(['bash',str(self.root/'scripts/dev/pre-pr.sh'),*args],capture_output=True,text=True,env=self.env,timeout=60)
    def recorded(self):
        return [l.replace(str(self.root/'bin')+'/','').replace(str(self.root)+'/','') for l in self.calls.read_text().splitlines()] if self.calls.exists() else []
    def test_unknown_arguments_are_refused_before_any_step(self):
        for args in (['--no-deploymnet'],['--no-deployment','extra'],['-h']):
            with self.subTest(args=args):
                p=self.pre_pr(*args);self.assertEqual(p.returncode,64,p.stdout+p.stderr);self.assertIn('Usage',p.stderr)
                self.assertEqual(self.recorded(),[]);self.assertFalse((self.root/'slot.lock').exists())
    def test_it_runs_the_bundle_jobs_shellcheck_and_bootstrap_dry_run_like_ci(self):
        p=self.pre_pr('--no-deployment');self.assertEqual(p.returncode,0,p.stdout+p.stderr)
        calls=self.recorded()
        self.assertIn('shellcheck -S warning scripts/bootstrap.sh scripts/check.sh scripts/product/deployment.sh scripts/product/static.sh scripts/dev/pre-pr.sh CI=unset',calls)
        self.assertIn('scripts/bootstrap.sh --yolo --dry-run CI=unset',calls)
        self.assertLess(calls.index('scripts/bootstrap.sh --yolo --dry-run CI=unset'),calls.index('scripts/check.sh --bundle CI=1'))
        self.assertNotIn('scripts/product/deployment.sh  CI=unset',calls)
    def test_the_bundle_step_runs_as_in_ci_so_missing_user_scopes_fail_instead_of_skipping(self):
        # tests/bundle/test_record.py skips its scope tests without a user manager unless CI is set (PREPR-02).
        p=self.pre_pr();self.assertEqual(p.returncode,0,p.stdout+p.stderr)
        calls=self.recorded();self.assertIn('scripts/check.sh --bundle CI=1',calls)
        self.assertIn('scripts/product/deployment.sh  CI=unset',calls)
        self.assertTrue(all(c.endswith('CI=unset') for c in calls if 'check.sh --bundle' not in c),calls)
        # Every cargo step (static, build, the four under the slot, deny) goes through the shared measurement lock
        # wrapper, a recorded no-op here (C1, Q4; M4T03A-002).
        self.assertEqual(p.stderr.count('not a measurement host'),7,p.stderr)
    def test_prepr_nff_the_workspace_step_runs_every_test_binary_past_a_failure(self):
        # PREPR-NFF: without --no-fail-fast cargo stops at the first failing test binary, so a flake there hid a real
        # failure of a later binary for a whole pre-pr cycle (typed S3, 2026-12-09). The workspace step reports all.
        p=self.pre_pr('--no-deployment');self.assertEqual(p.returncode,0,p.stdout+p.stderr)
        workspace=[c for c in self.recorded() if c.startswith('cargo test --workspace') and '--no-run' not in c]
        self.assertEqual(workspace,['cargo test --workspace --locked --no-fail-fast CI=unset'],self.recorded())
    def test_the_fixture_lock_seam_needs_a_test_slot_of_its_own(self):
        # M4T03A-010: HOH_M4_FIXTURE_LOCKS with the default (or no) HOH_TEST_SLOT is refused before any step.
        subprocess.run(['git','init','-q',str(self.root)],check=True)
        default=self.root.parent/'.hoh-test-slot.lock';self.assertEqual(self.root.parent,Path(self.t.name))
        for slot in (None,str(default)):
            with self.subTest(slot=slot):
                env={k:v for k,v in self.env.items() if k!='HOH_TEST_SLOT'}|({'HOH_TEST_SLOT':slot} if slot else {})
                p=subprocess.run(['bash',str(self.root/'scripts/dev/pre-pr.sh')],capture_output=True,text=True,env=env,timeout=60,cwd=self.root)
                self.assertEqual(p.returncode,64,p.stdout+p.stderr);self.assertIn('HOH_M4_FIXTURE_LOCKS',p.stderr)
                self.assertEqual(self.recorded(),[]);self.assertFalse(default.exists())
    def _slot_is_free(self):
        fd=os.open(self.root/'slot.lock',os.O_RDWR|os.O_CREAT,0o600)
        try:
            fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);fcntl.flock(fd,fcntl.LOCK_UN);return True
        except BlockingIOError:
            return False
        finally:
            os.close(fd)
    def _wait_until(self,pred,timeout=15.0,desc='condition'):
        deadline=time.monotonic()+timeout
        while time.monotonic()<deadline:
            if pred():return
            time.sleep(0.01)
        self.fail(f'timed out waiting for {desc}')
    def _kill_pid(self,pid):
        try:os.kill(pid,signal.SIGTERM)
        except ProcessLookupError:return
        deadline=time.monotonic()+3.0
        while time.monotonic()<deadline:
            try:os.kill(pid,0)
            except ProcessLookupError:return
            time.sleep(0.02)
        with contextlib.suppress(ProcessLookupError):os.kill(pid,signal.SIGKILL)
    def _install_slot_probe(self,events,pause_on=None,fail_on=None,survivor_pid_file=None):
        probe=self.root/'slot_probe.py'
        probe.write_text(r"""#!/usr/bin/env python3
import errno,fcntl,os,subprocess,sys,time
from pathlib import Path
cmd,args=sys.argv[1],sys.argv[2:]
if cmd=='sudo':step='sudo'
elif cmd=='deployment':step='deployment'
elif cmd=='cargo' and args[:1]==['deny']:step='deny'
elif cmd=='cargo' and '--no-run' in args:step='build'
elif cmd=='cargo' and 'db_faults' in args:step='fault-matrix-db'
elif cmd=='cargo' and any('a_file_system_that_fills_before_the_probes_commit_is_db_full' in a for a in args):step='fault-matrix-selftest'
elif cmd=='cargo' and '--workspace' in args:step='workspace'
else:step=f'{cmd}:{" ".join(args)}'
try:
    os.fstat(9);fd9='open'
except OSError as e:
    fd9='closed' if e.errno==errno.EBADF else f'err-{e.errno}'
slot_fd=os.open(os.environ['HOH_TEST_SLOT'],os.O_RDWR|os.O_CREAT,0o600)
try:
    try:
        fcntl.flock(slot_fd,fcntl.LOCK_EX|fcntl.LOCK_NB);fcntl.flock(slot_fd,fcntl.LOCK_UN);slot='free'
    except BlockingIOError:
        slot='locked'
finally:
    os.close(slot_fd)
with open(os.environ['PROBE_EVENTS'],'a') as f:
    f.write(f'{step}:start slot={slot} fd9={fd9}\n')
if os.environ.get('PROBE_PAUSE_STEP')==step:
    Path(os.environ['PROBE_ENTERED']).write_text(str(os.getpid()))
    deadline=time.monotonic()+30
    while not Path(os.environ['PROBE_PROCEED']).exists():
        if time.monotonic()>deadline:sys.exit(99)
        time.sleep(0.01)
if os.environ.get('PROBE_FAIL_STEP')==step:
    if os.environ.get('PROBE_SURVIVOR_PID'):
        s=subprocess.Popen([sys.executable,'-c','import time; time.sleep(30)'],start_new_session=True,
                           stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        Path(os.environ['PROBE_SURVIVOR_PID']).write_text(str(s.pid))
    with open(os.environ['PROBE_EVENTS'],'a') as f:
        f.write(f'{step}:fail\n')
    sys.exit(int(os.environ.get('PROBE_FAIL_CODE','7')))
with open(os.environ['PROBE_EVENTS'],'a') as f:
    f.write(f'{step}:end\n')
""")
        for cmd,path in [('cargo',self.root/'bin/cargo'),('sudo',self.root/'bin/sudo'),
                         ('deployment',self.root/'scripts/product/deployment.sh')]:
            path.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{probe}" "{cmd}" "$@"\n')
            path.chmod(0o755)
        extra={'PROBE_EVENTS':str(events)}
        if pause_on:
            entered,proceed=self.root/'probe.entered',self.root/'probe.proceed'
            entered.unlink(missing_ok=True);proceed.unlink(missing_ok=True)
            extra|={'PROBE_PAUSE_STEP':pause_on,'PROBE_ENTERED':str(entered),'PROBE_PROCEED':str(proceed)}
        if fail_on:
            extra|={'PROBE_FAIL_STEP':fail_on[0],'PROBE_FAIL_CODE':str(fail_on[1])}
        if survivor_pid_file:
            survivor_pid_file.unlink(missing_ok=True)
            extra['PROBE_SURVIVOR_PID']=str(survivor_pid_file)
        return self.env|extra
    def test_locked_steps_hold_one_slot_from_first_to_last(self):
        # DC-SLOT-2: sudo -n and deny run before the first locked step outside the slot; all locked steps run
        # under one slot hold so another process cannot take the slot between them, and the slot is free after the last.
        cases=[
            ('full',(),['workspace','fault-matrix-db','fault-matrix-selftest','deployment'],7),
            ('no-deployment',('--no-deployment',),['workspace','fault-matrix-db','fault-matrix-selftest'],6),
        ]
        for label,args,locked_steps,m4_count in cases:
            with self.subTest(mode=label):
                events=self.root/f'events-{label}';events.unlink(missing_ok=True)
                env=self._install_slot_probe(events,pause_on='workspace')
                pre=subprocess.Popen(['bash',str(self.root/'scripts/dev/pre-pr.sh'),*args],
                                     stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env=env)
                contender=None
                try:
                    self._wait_until(lambda:(self.root/'probe.entered').exists() or pre.poll() is not None,desc='workspace entry')
                    self.assertIsNone(pre.poll(),'pre-pr exited before workspace')
                    self.assertFalse(self._slot_is_free(),'slot must be held during workspace')
                    contender_code=('import fcntl,os,sys;'
                                    'fd=os.open(sys.argv[1],os.O_RDWR);'
                                    'print("waiting",flush=True);'
                                    'fcntl.flock(fd,fcntl.LOCK_EX);'
                                    'open(sys.argv[2],"a").write("contender:acquired\\n");'
                                    'fcntl.flock(fd,fcntl.LOCK_UN);os.close(fd)')
                    contender=subprocess.Popen([sys.executable,'-c',contender_code,str(self.root/'slot.lock'),str(events)],
                                               stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
                    self.assertEqual(contender.stdout.readline().strip(),'waiting')
                    # Wait until contender is queued in kernel flock (or short fallback if wchan is unreadable).
                    wchan=Path(f'/proc/{contender.pid}/wchan')
                    deadline=time.monotonic()+0.3
                    while time.monotonic()<deadline:
                        if contender.poll() is not None:break
                        try:
                            if 'lock' in wchan.read_text():break
                        except OSError:
                            pass
                        time.sleep(0.01)
                    (self.root/'probe.proceed').write_text('go')
                    out,err=pre.communicate(timeout=30)
                    c_out,c_err=contender.communicate(timeout=15)
                finally:
                    for proc in (pre,contender):
                        if proc is not None:
                            if proc.poll() is None:
                                proc.kill();proc.wait(timeout=5)
                            for s in (proc.stdout,proc.stderr):
                                if s is not None:s.close()
                self.assertEqual(pre.returncode,0,out+err)
                self.assertEqual(contender.returncode,0,c_out+c_err)
                lines=events.read_text().splitlines()
                self.assertIn('contender:acquired',lines)
                last_end=f'{locked_steps[-1]}:end'
                self.assertGreater(lines.index('contender:acquired'),lines.index(last_end),
                                   f'another process took the slot before {locked_steps[-1]} finished: {lines}')
                ws_start=lines.index('workspace:start slot=locked fd9=closed')
                for unslotted in ('build','deny','sudo'):
                    idx=lines.index(f'{unslotted}:start slot=free fd9=closed')
                    self.assertLess(idx,ws_start,f'{unslotted} must run before workspace outside the slot: {lines}')
                for step in locked_steps:
                    self.assertIn(f'{step}:start slot=locked fd9=closed',lines)
                    self.assertIn(f'== {step}: ok (',out)
                self.assertIn('== pre-pr: all ok',out)
                self.assertEqual(err.count('not a measurement host'),m4_count,err)
                self.assertTrue(self._slot_is_free(),'slot must be free after the last locked step')
    def test_waiting_for_slot_is_reported_once_before_first_locked_step(self):
        # DC-SLOT-2: when another process holds the slot, pre-pr finishes unslotted steps, prints the waiting line
        # once for workspace, then runs all locked steps without waiting again.
        events=self.root/'events-wait';stdout_log=self.root/'stdout-wait'
        env=self._install_slot_probe(events)
        holder=os.open(self.root/'slot.lock',os.O_RDWR|os.O_CREAT,0o600)
        fcntl.flock(holder,fcntl.LOCK_EX)
        pre=None
        try:
            with open(stdout_log,'w') as out_f:
                pre=subprocess.Popen(['bash',str(self.root/'scripts/dev/pre-pr.sh')],
                                     stdout=out_f,stderr=subprocess.PIPE,text=True,env=env)
                self._wait_until(lambda:'== workspace: waiting for the test slot ' in stdout_log.read_text()
                                 or pre.poll() is not None,desc='workspace waiting line')
                self.assertIsNone(pre.poll(),'pre-pr should still be waiting for the slot')
                early=events.read_text().splitlines()
                self.assertIn('deny:end',early);self.assertIn('sudo:end',early)
                self.assertFalse(any(l.startswith('workspace:') for l in early),early)
                fcntl.flock(holder,fcntl.LOCK_UN);os.close(holder);holder=-1
                _,err=pre.communicate(timeout=30)
        finally:
            if holder>=0:
                with contextlib.suppress(OSError):fcntl.flock(holder,fcntl.LOCK_UN)
                os.close(holder)
            if pre is not None:
                if pre.poll() is None:
                    pre.kill();pre.wait(timeout=5)
                if pre.stderr is not None:pre.stderr.close()
        out=stdout_log.read_text()
        self.assertEqual(pre.returncode,0,out+err)
        self.assertEqual(out.count('waiting for the test slot'),1,out)
        self.assertIn(f'== workspace: waiting for the test slot {self.root/"slot.lock"}',out)
        for step in ('workspace','fault-matrix-db','fault-matrix-selftest','deployment'):
            self.assertIn(f'== {step}: ok (',out)
        self.assertTrue(self._slot_is_free())
    def test_slot_is_free_after_a_failing_locked_step_and_on_sigterm(self):
        # DC-SLOT-2 + PPS-02: a failing locked step propagates its exit code and frees the slot even with a
        # detached survivor; SIGTERM mid-hold also frees the slot immediately.
        events=self.root/'events-fail';survivor_file=self.root/'survivor.pid'
        env=self._install_slot_probe(events,fail_on=('fault-matrix-db',7),survivor_pid_file=survivor_file)
        p=subprocess.run(['bash',str(self.root/'scripts/dev/pre-pr.sh')],capture_output=True,text=True,env=env,timeout=30)
        survivor_pid=int(survivor_file.read_text().strip())
        self.addCleanup(self._kill_pid,survivor_pid)
        self.assertEqual(p.returncode,7,p.stdout+p.stderr)
        self.assertIn('== fault-matrix-db: FAILED exit 7 (',p.stdout)
        lines=events.read_text().splitlines()
        self.assertIn('workspace:end',lines)
        self.assertFalse(any(l.startswith(('fault-matrix-selftest:','deployment:')) for l in lines),lines)
        os.kill(survivor_pid,0)  # survivor is still alive
        self.assertTrue(self._slot_is_free(),'slot must be free after a failing locked step even with a survivor')
        self._kill_pid(survivor_pid)
        # SIGTERM during a mid-hold locked step releases the slot immediately.
        events_kill=self.root/'events-kill'
        env_kill=self._install_slot_probe(events_kill,pause_on='fault-matrix-db')
        pre=subprocess.Popen(['bash',str(self.root/'scripts/dev/pre-pr.sh')],
                             stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env=env_kill)
        step_pid=None
        try:
            self._wait_until(lambda:(self.root/'probe.entered').exists() or pre.poll() is not None,desc='fault-matrix-db pause')
            self.assertIsNone(pre.poll())
            step_pid=int((self.root/'probe.entered').read_text().strip())
            self.addCleanup(self._kill_pid,step_pid)
            self.assertFalse(self._slot_is_free(),'slot must be held during fault-matrix-db')
            pre.terminate()
            pre.wait(timeout=10)
            self.assertTrue(self._slot_is_free(),'slot must be free immediately after pre-pr is killed')
        finally:
            if pre.poll() is None:
                pre.kill();pre.wait(timeout=5)
            for s in (pre.stdout,pre.stderr):
                if s is not None:s.close()
            if step_pid is not None:
                self._kill_pid(step_pid)
        # Missing sudo -n fails before taking the slot or running workspace.
        events_sudo=self.root/'events-sudo'
        env_sudo=self._install_slot_probe(events_sudo,fail_on=('sudo',1))
        p_sudo=subprocess.run(['bash',str(self.root/'scripts/dev/pre-pr.sh')],capture_output=True,text=True,env=env_sudo,timeout=30)
        self.assertEqual(p_sudo.returncode,1,p_sudo.stdout+p_sudo.stderr)
        self.assertIn('sudo -n is not available',p_sudo.stdout)
        sudo_lines=events_sudo.read_text().splitlines()
        self.assertFalse(any(l.startswith('workspace:') for l in sudo_lines),sudo_lines)
        self.assertTrue(self._slot_is_free())

class MachinePathScan(unittest.TestCase):
    """M4L1-100 / M4L1-101: scripts/product/machine_path_scan.py catches unquoted shell paths, /home/<user> without
    a trailing slash, any username, and .toml/.yml/.yaml/.json sources, with an explicit allowlist."""
    def run_scan(self,files,allowlist=None):
        with tempfile.TemporaryDirectory(prefix='hoh-mpath-') as d:
            root=Path(d)/'repo';root.mkdir()
            for rel,text in files.items():
                p=root/rel;p.parent.mkdir(parents=True,exist_ok=True);p.write_text(text)
            argv=[sys.executable,str(ROOT/'scripts/product/machine_path_scan.py'),'--root',str(root)]
            if allowlist is None:
                argv.append('--no-allowlist')
            else:
                allow_path=root/'scripts/product/machine-path-allowlist.json'
                allow_path.parent.mkdir(parents=True,exist_ok=True)
                allow_path.write_text(json.dumps(allowlist))
                argv+=['--allowlist',str(allow_path)]
            return subprocess.run(argv,capture_output=True,text=True,timeout=30)
    def test_real_repository_is_clean_and_static_sh_runs_the_scan(self):
        self.assertIn('python3 scripts/product/machine_path_scan.py',(ROOT/'scripts/product/static.sh').read_text())
        r=subprocess.run([sys.executable,str(ROOT/'scripts/product/machine_path_scan.py')],capture_output=True,text=True,timeout=30)
        self.assertEqual(r.returncode,0,r.stdout+r.stderr)
    def test_catches_every_new_machine_path_shape(self):
        h='/'+'home/'
        canaries=[
            ('unquoted_shell','scripts/dev/example.sh',f'DIR={h}ai/dev\n'),
            ('unquoted_shell_default','scripts/dev/example.sh',f'slot=${{SLOT:-{h}ai/dev/.lock}}\n'),
            ('no_trailing_slash_shell','scripts/dev/example.sh',f'HOME="{h}ai"\n'),
            ('no_trailing_slash_rust','crates/a/src/lib.rs',f'const D: &str = "{h}ai";\n'),
            ('other_user_rust','crates/a/src/lib.rs',f'const D: &str = "{h}alice/work";\n'),
            ('other_user_python','tests/bundle/x.py',f'P = "{h}bob"\n'),
            ('toml_source','crates/a/Cargo.toml',f'path = "{h}carol/dep"\n'),
            ('top_level_toml','Cargo.toml',f'dir = "{h}carol/cache"\n'),
            ('yml_source','.github/workflows/ci.yml',f'workdir: {h}runner/work\n'),
            ('yaml_source','scripts/cfg.yaml',f'root: {h}dave\n'),
            ('json_source','tests/cfg.json',f'{{"dir": "{h}eve"}}\n'),
            ('double_slash_home','scripts/dev/example.sh',f'DIR=/{h}ai/dev\n'),
            ('dotdot_slash_home','crates/a/src/lib.rs',f'const D: &str = "..{h}alice/work";\n'),
            ('tempdir_in_home','crates/a/src/lib.rs','let _ = tempdir_in("/ho'+'me");\n'),
        ]
        for label,rel,content in canaries:
            with self.subTest(case=label,file=rel):
                r=self.run_scan({rel:content})
                self.assertEqual(r.returncode,1,f'{label} was not caught: {r.stdout}{r.stderr}')
                self.assertIn(rel,r.stderr)
    def test_low6_m4l3_205_var_home_and_users_homes_are_machine_paths(self):
        # M4L3-205 (CR-059 rule 6): /var/home/<user> (Fedora Silverblue and the like) and /Users/<user> (macOS) are home
        # directories too; the scan knew /home/<user> only.
        var,users='/var/'+'home/','/'+'Users/'
        cases=[('var_home_shell','scripts/dev/example.sh',f'DIR={var}ai/dev\n'),
               # The former other-directory negative case of the bare-home branch, a finding now.
               ('var_home_shell_default','scripts/dev/example.sh','x=${HOH_X:-%sx}\n'%var),
               ('var_home_json','tests/cfg.json',f'{{"dir": "{var}eve"}}\n'),
               ('users_rust','crates/a/src/lib.rs',f'const D: &str = "{users}alice/work";\n'),
               ('users_python','tests/bundle/x.py',f'P = "{users}bob"\n'),
               ('users_toml','crates/a/Cargo.toml',f'path = "{users}carol/dep"\n')]
        for label,rel,content in cases:
            with self.subTest(case=label):
                r=self.run_scan({rel:content})
                self.assertEqual(r.returncode,1,f'{label} was not caught: {r.stdout}{r.stderr}')
                self.assertIn(f'{rel}:1:',r.stderr)
        # allowed_users admits them as it admits /home/<user>.
        allow={'files':{'tests/bundle/x.py':{'allowed_users':['bob','eve'],'reason':'r'}},'directories':{}}
        r=self.run_scan({'tests/bundle/x.py':f'P = ("{users}bob", "{var}eve")\n'},allowlist=allow)
        self.assertEqual(r.returncode,0,r.stderr)
        # The negative cases: the prefixes without a user name (a list of home prefixes), and other system paths.
        r=self.run_scan({'crates/a/src/lib.rs':f'const P: [&str; 2] = ["{users}", "{var}"];\nconst U: &str = "/usr/local/bin";\n'
                                               'const V: &str = "/var/lib/x";\n'})
        self.assertEqual(r.returncode,0,r.stderr)
        # The scan's own canaries hold both shapes, so a scan that misses them fails before it reads any source.
        sys.path.insert(0,str(ROOT/'scripts/product'))
        import machine_path_scan
        texts=[text for _,text in machine_path_scan.canaries()]
        for prefix in (var,users):
            with self.subTest(canary=prefix):
                self.assertTrue(any(re.search(re.escape(prefix)+r'[A-Za-z0-9._-]',t) for t in texts),texts)
    def test_catches_every_shell_default_expansion_shape(self):
        # M4T03A-115, -205, -402 (ported from static.sh's former second scan): a ${VAR:-..}, ${VAR-..}, ${VAR:=..},
        # ${VAR=..}, ${VAR:+..} or ${VAR+..} default naming a home path, its word quoted or not, the bare home
        # directory included.
        h='/'+'home'
        canaries=[
            ('unquoted_default','slot=${HOH_X:-%s/someone/x}\n'),
            ('quoted_default','slot="${HOH_X:-%s/someone/x}"\n'),
            ('assign_default','slot=${HOH_X:=%s/someone/x}\n'),
            ('unset_default','slot=${HOH_X-%s/someone/x}\n'),
            ('unset_assign_default','slot=${HOH_X=%s/someone/x}\n'),
            ('quoted_inner_default','slot=${HOH_X:-"%s/someone/x"}\n'),
            ('set_alternative','slot=${HOH_X+%s/someone/x}\n'),
            ('nonempty_alternative','slot=${HOH_X:+%s/someone/x}\n'),
            ('bare_home','slot=${HOH_X:-%s}\n'),
            ('bare_home_trailing_slash','slot=${HOH_X:-%s/}\n'),
            ('bare_home_quoted_word','slot=${HOH_X:-"%s"}\n'),
            ('bare_home_single_quoted_word',"slot=${HOH_X=\'%s\'}\n"),
            ('bare_home_unset_alternative','slot=${HOH_X+%s}\n'),
        ]
        for label,template in canaries:
            for rel in ('scripts/dev/example.sh','tests/bundle/x.py','crates/a/src/lib.rs'):
                with self.subTest(case=label,file=rel):
                    r=self.run_scan({rel:template%h})
                    self.assertEqual(r.returncode,1,f'{label} was not caught: {r.stdout}{r.stderr}')
                    self.assertIn(rel,r.stderr)
    def test_catches_a_shell_default_whose_home_word_names_no_literal_user(self):
        # M4T03I-002: stream A's grep caught a home word followed by a variable, a second slash, a glob or a tilde.
        h='/'+'home'
        canaries=[
            ('user_variable','slot=${HOH_X:-%s/$USER/x}\n'),
            ('assign_user_variable','slot=${HOH_X:=%s/$USER}\n'),
            ('braced_user_variable','slot=${HOH_X:-%s/${USER}/x}\n'),
            ('double_slash','slot=${HOH_X-%s//x}\n'),
            ('glob','slot=${HOH_X:-%s/*}\n'),
            ('tilde','slot=${HOH_X:-%s/~x}\n'),
            ('quoted_user_variable','slot=${HOH_X:-"%s/$USER/x"}\n'),
        ]
        for label,template in canaries:
            with self.subTest(case=label):
                r=self.run_scan({'scripts/dev/example.sh':template%h})
                self.assertEqual(r.returncode,1,f'{label} was not caught: {r.stdout}{r.stderr}')
    def test_an_allowlisted_literal_is_refused_inside_a_shell_default(self):
        # M4T03I-001: no allowlist entry admits a home path as a shell default or alternative word (stream A removed
        # such defaults: M4T03A-115, -205, -402); the same literal outside an expansion stays admitted.
        h='/'+'home/'
        slot=f'{h}ai/dev/.hoh-test-slot.lock'
        allow={'files':{'scripts/dev/pre-pr.sh':{'allowed_literals':[slot],'reason':'r'}},'directories':{}}
        for label,text in [('default',f'slot=${{HOH_TEST_SLOT:-{slot}}}\n'),('quoted',f'slot="${{HOH_TEST_SLOT:-{slot}}}"\n'),
                           ('quoted_word',f'slot=${{HOH_TEST_SLOT:="{slot}"}}\n'),('alternative',f'slot=${{HOH_TEST_SLOT+{slot}}}\n')]:
            with self.subTest(case=label):
                r=self.run_scan({'scripts/dev/pre-pr.sh':text},allowlist=allow)
                self.assertEqual(r.returncode,1,f'{label}: {r.stderr}')
                self.assertIn('scripts/dev/pre-pr.sh:1',r.stderr)
    def test_the_real_allowlist_admits_no_shell_default_and_pre_pr_names_no_slot_path(self):
        # M4T03I-001: pre-pr.sh derives its slot at run time; the allowlist keeps no entry for it.
        allow=json.loads((ROOT/'scripts/product/machine-path-allowlist.json').read_text())
        self.assertNotIn('scripts/dev/pre-pr.sh',allow['files'])
        self.assertNotIn('/'+'home/','\n'.join(l for l in (ROOT/'scripts/dev/pre-pr.sh').read_text().splitlines()))
    def test_a_home_word_that_is_no_path_is_not_a_finding(self):
        # The bare-home branch needs the directory itself: a longer word or a default of another directory passes.
        # /var/home/<user> is a home directory itself since M4L3-205 (CR-059 rule 6), so the other directory is /srv/home.
        h='/'+'home'
        for label,text in [('longer_word','x=${HOH_X:-%sless}\n'),('other_dir','x=${HOH_X:-/srv%s/x}\n'),
                           ('plain_home_word','home=$HOME\n')]:
            with self.subTest(case=label):
                r=self.run_scan({'scripts/dev/example.sh':text%h if '%s' in text else text})
                self.assertEqual(r.returncode,0,f'{label}: {r.stderr}')
    def test_the_scan_refuses_to_run_when_a_built_in_canary_is_not_caught(self):
        # Like static.sh's former canaries: each canary, built at run time so the scanner does not match itself, must
        # be found on every run, or the scan is not in force (M4T03A-115).
        import importlib.util
        spec=importlib.util.spec_from_file_location('machine_path_scan_t',ROOT/'scripts/product/machine_path_scan.py')
        mps=importlib.util.module_from_spec(spec);spec.loader.exec_module(mps)
        self.assertEqual(mps.canary_problems(),[])
        names={name for name,_ in mps.canaries()}
        for need in ('unquoted.sh','quoted-default.sh','assign-default.sh','unset-default.sh','unset-assign-default.sh',
                     'quoted-inner-default.sh','set-alternative.sh','nonempty-alternative.sh','bare-home.sh','quoted.py',
                     'tempdir.rs','user-variable.sh','braced-user-variable.sh'):
            self.assertIn(need,names)
        weak=__import__('re').compile(r'tempdir_in\(\s*"'+'/ho'+'me')
        with patch.object(mps,'HOME_PATH',weak):
            problems=mps.canary_problems()
            self.assertTrue(problems and all('not in force' in p for p in problems),problems)
            self.assertEqual(mps.main(['--root',str(ROOT)]),1)
    def test_static_sh_keeps_a_single_machine_path_guard(self):
        # Integration of M4-T03 stream A with main: the scanner is the one guard; static.sh carries no second grep scan.
        text=(ROOT/'scripts/product/static.sh').read_text()
        self.assertEqual(text.count('machine_path_scan.py'),1)
        self.assertNotIn('home_paths',text);self.assertNotIn('home-canary',text)
    def test_allowlist_admits_only_the_named_pre_pr_slot_and_rejects_other_or_stale_entries(self):
        h='/'+'home/'
        slot=f'{h}ai/dev/.hoh-test-slot.lock'
        allow={
            'files':{
                'scripts/dev/pre-pr.sh':{
                    'allowed_literals':[slot],
                    'reason':'dev test-slot default',
                }
            },
            'directories':{},
        }
        # A plain literal (not a shell default word: those are never admitted, M4T03I-001).
        ok=self.run_scan({'scripts/dev/pre-pr.sh':f'slot={slot}\n'},allowlist=allow)
        self.assertEqual(ok.returncode,0,ok.stderr)
        other_in_same_file=self.run_scan(
            {'scripts/dev/pre-pr.sh':f'slot={slot}\nother={h}ai/other\n'},
            allowlist=allow,
        )
        self.assertEqual(other_in_same_file.returncode,1,other_in_same_file.stderr)
        self.assertIn('scripts/dev/pre-pr.sh:2',other_in_same_file.stderr)
        stale=self.run_scan({'scripts/dev/pre-pr.sh':'slot=/tmp/slot\n'},allowlist=allow)
        self.assertEqual(stale.returncode,1,stale.stderr)
        self.assertIn('stale allowlist',stale.stderr)
