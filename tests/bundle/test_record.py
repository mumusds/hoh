"""Protocol fixture recorder (M0-T06): case validators, bounded process stop, staged publication, manifest provenance."""
import contextlib,copy,errno,fcntl,hashlib,importlib.util,io,json,os,shutil,signal,subprocess,sys,tempfile,time,unittest
from pathlib import Path
from unittest.mock import patch
from helpers import ROOT
from test_snapshot import StandIn,lock_state,make_writable,scratch_outside_tmp,scratch_parent,sigkill_gone_ok
import agent_snapshot as snapshot_tool

spec=importlib.util.spec_from_file_location('record',ROOT/'tests/fixtures/protocol/record.py')
record=importlib.util.module_from_spec(spec);spec.loader.exec_module(record)
FIXTURES=ROOT/'tests/fixtures/protocol'
# Children run in transient systemd user scopes (cgroups). Outside CI a machine without a user manager skips the
# process tests; in CI (where the workflow starts one) they must run, so a missing manager fails them instead.
SCOPES=record.scopes_available()
needs_scopes=unittest.skipUnless(SCOPES is None or os.environ.get('CI'),f'systemd user scopes unavailable: {SCOPES}')

def load_case(agent:str,version:str,case:str):
    d=FIXTURES/agent/version/case
    return record.frames((d/'stdout.jsonl').read_bytes()),json.loads((d/'meta.json').read_text()),record.sent_messages((d/'stdin.txt').read_bytes())

def context(agent:str,version:str)->dict:
    """Identifiers the recorder passes from earlier cases, rebuilt from the committed fixtures."""
    d=FIXTURES/agent/version;ctx={}
    # A version recorded with --cases only (M4-T11 S1-b) has none of the cases the legacy ones pass identifiers from.
    if agent=='claude' and (d/'success').is_dir():
        fs=record.frames((d/'success/stdout.jsonl').read_bytes())
        ctx['session_id']=next(f['session_id'] for f in fs if f.get('type')=='system' and f.get('subtype')=='init')
    if agent=='codex' and (d/'app-server-turn').is_dir():ctx['thread_id']=json.loads((d/'app-server-turn/meta.json').read_text())['thread_id']
    if agent=='pi' and (d/'rpc-prompt').is_dir():
        fs=record.frames((d/'rpc-prompt/stdout.jsonl').read_bytes())
        ctx['session_id']=record.pi_response(fs,'s1')['data']['sessionId']
    return ctx

def committed_cases():
    for meta in sorted(FIXTURES.glob('*/*/*/meta.json')):
        m=json.loads(meta.read_text());yield m['agent'],m['cli_version'],m['case']

class Validators(unittest.TestCase):
    def check(self,agent,case,fs,meta,sent=(),ctx=None,rc=None):
        return record.VALIDATORS[(agent,case)](fs,meta.get('exit_code') if rc is None else rc,meta,list(sent),ctx or {})
    def test_every_committed_case_is_valid(self):
        cases=list(committed_cases());self.assertGreaterEqual(len(cases),18)
        for agent,version,case in cases:
            with self.subTest(case=f'{agent}/{version}/{case}'):
                fs,meta,sent=load_case(agent,version,case)
                self.assertEqual(self.check(agent,case,fs,meta,sent,context(agent,version)),[])
    def test_every_case_has_a_validator(self):
        for agent,_,case in committed_cases():self.assertIn((agent,case),record.VALIDATORS)
    # M0R3-01: the four outcomes the old checks accepted.
    def test_claude_success_after_sigint_rejected(self):
        fs,meta,_=load_case('claude','2.1.317','sigint-cancel')
        bad=[f|{'subtype':'success','is_error':False} if f.get('type')=='result' else f for f in fs]
        problems=self.check('claude','sigint-cancel',bad,meta);self.assertTrue(any('reports success' in p for p in problems),problems)
        early=copy.deepcopy(meta);early['sigint_after_frame_index']=len(fs)
        self.assertTrue(any('before SIGINT' in p for p in self.check('claude','sigint-cancel',fs,early)))
        self.assertTrue(self.check('claude','sigint-cancel',fs,meta|{'killed_by_recorder':True}))
    # M1-T03: a tool-using success needs a tool_use and its tool_result as well as a successful result.
    def test_claude_tool_success_needs_the_tool_round_trip(self):
        fs,meta,_=load_case('claude','2.1.318','max-turns-error')
        # The max-turns run has the tool_use and tool_result but no successful result.
        self.assertTrue(any('result' in p for p in self.check('claude','tool-success',fs,meta|{'exit_code':0},rc=0)))
        ok,ok_meta,_=load_case('claude','2.1.318','success')
        self.assertTrue(any('no tool_use' in p for p in self.check('claude','tool-success',ok,ok_meta)))
        tool_use=next(f for f in fs if f.get('type')=='assistant')
        unanswered=[ok[0],tool_use]+ok[1:]
        self.assertTrue(any('without its tool_result' in p for p in self.check('claude','tool-success',unanswered,ok_meta)))
    # M1-T03: the not-logged-in surface needs Claude's own authentication_failed marker, not just a failure.
    def test_claude_unauthenticated_needs_the_authentication_marker(self):
        fs,meta,_=load_case('claude','2.1.318','unauthenticated')
        self.assertEqual(self.check('claude','unauthenticated',fs,meta,rc=meta['exit_code']),[])
        unmarked=[{k:v for k,v in f.items() if k!='error'} for f in fs]
        self.assertTrue(any('authentication_failed' in p for p in self.check('claude','unauthenticated',unmarked,meta,rc=meta['exit_code'])))
        ok,ok_meta,_=load_case('claude','2.1.318','success')
        self.assertTrue(self.check('claude','unauthenticated',ok,ok_meta,rc=0))
    # M1T03R-14: the not-logged-in recording keeps no variable that could reach the operator's credentials.
    def test_claude_isolated_env_keeps_no_way_to_credentials(self):
        base={'PATH':'/usr/bin','LANG':'C.UTF-8','HOME':'/home/op','ANTHROPIC_API_KEY':'k','ANTHROPIC_AUTH_TOKEN':'t',
              'CLAUDE_CODE_OAUTH_TOKEN':'o','CLAUDE_CONFIG_DIR':'/home/op/.claude','CLAUDE_SECURESTORAGE_CONFIG_DIR':'/home/op/.s',
              'XDG_CONFIG_HOME':'/home/op/.config','AWS_PROFILE':'p','CLAUDE_CODE_USE_BEDROCK':'1'}
        env=record.claude_isolated_env(base)
        self.assertEqual(env['PATH'],'/usr/bin')
        self.assertFalse({'ANTHROPIC_API_KEY','ANTHROPIC_AUTH_TOKEN','CLAUDE_CODE_OAUTH_TOKEN','CLAUDE_CONFIG_DIR',
                          'CLAUDE_SECURESTORAGE_CONFIG_DIR','AWS_PROFILE','CLAUDE_CODE_USE_BEDROCK'} & set(env))
        home=Path(env['HOME'])
        self.assertNotEqual(str(home),'/home/op')
        for k in ('XDG_CONFIG_HOME','XDG_DATA_HOME','XDG_STATE_HOME','XDG_CACHE_HOME','TMPDIR'):
            self.assertTrue(Path(env[k]).is_relative_to(home),k)
        self.assertEqual([p.name for p in home.rglob('*') if p.is_file()],[])
        shutil.rmtree(home); record.TEMP_DIRS.remove(home)
        # systemd-run needs the user bus to start the scope; claude itself runs without it.
        env=record.claude_isolated_env(base|{'XDG_RUNTIME_DIR':'/run/user/1','DBUS_SESSION_BUS_ADDRESS':'unix:path=/run/user/1/bus'})
        self.assertEqual(env['XDG_RUNTIME_DIR'],'/run/user/1')
        shutil.rmtree(env['HOME']); record.TEMP_DIRS.remove(Path(env['HOME']))
        argv=record.claude_isolated_argv(['claude','-p'])
        self.assertEqual(argv,['env','--unset=XDG_RUNTIME_DIR','--unset=DBUS_SESSION_BUS_ADDRESS','claude','-p'])
        out=subprocess.run(record.claude_isolated_argv(['env']),env={'PATH':os.environ['PATH'],'XDG_RUNTIME_DIR':'/x','DBUS_SESSION_BUS_ADDRESS':'y','KEEP':'1'},
                           capture_output=True,text=True,check=True).stdout.splitlines()
        self.assertEqual(sorted(l.split('=')[0] for l in out),['KEEP','PATH'])
    def test_codex_echoed_user_token_without_assistant_output_rejected(self):
        fs,meta,sent=load_case('codex','0.166.0','app-server-turn')
        # Drop the agent's message items; the userMessage item still echoes the prompt containing the token.
        bad=[f for f in fs if not (f.get('method','').startswith('item/') and f.get('params',{}).get('item',{}).get('type')=='agentMessage')
             and f.get('method')!='item/agentMessage/delta']
        self.assertIn(record.TOKEN,json.dumps(bad))
        self.assertTrue(any('agentMessage' in p for p in self.check('codex','app-server-turn',bad,meta,sent)))
    def test_codex_failed_steer_completion_rejected(self):
        fs,meta,sent=load_case('codex','0.166.0','app-server-steer')
        failed=[copy.deepcopy(f) for f in fs]
        for f in failed:
            if f.get('method')=='turn/completed':f['params']['turn']['status']='failed'
        self.assertTrue(any("expected 'completed'" in p for p in self.check('codex','app-server-steer',failed,meta,sent)))
        ignored=[f for f in fs if not (f.get('method')=='item/completed' and f['params']['item'].get('type')=='agentMessage')]
        self.assertTrue(any('STEERED' in p for p in self.check('codex','app-server-steer',ignored,meta,sent)))
        accepted_stale=[{**f,'result':{}} if 'error' in f and f.get('id')==record.requests(sent,'turn/steer')[0]['id'] else f for f in fs]
        accepted_stale=[{k:v for k,v in f.items() if k!='error'} for f in accepted_stale]
        self.assertTrue(any('stale' in p for p in self.check('codex','app-server-steer',accepted_stale,meta,sent)))
    def test_pi_error_followed_by_settled_rejected(self):
        fs,meta,sent=load_case('pi','1.5.0','rpc-prompt')
        errored=[copy.deepcopy(f) for f in fs]
        for f in errored:
            if f.get('type')=='message_end' and f['message'].get('role')=='assistant':f['message']['stopReason']='error'
        self.assertTrue(any('stop reasons error' in p for p in self.check('pi','rpc-prompt',errored,meta,sent)))
        rejected=[f|{'success':False} if f.get('id')=='p1' else f for f in fs]
        self.assertTrue(any('not accepted' in p for p in self.check('pi','rpc-prompt',rejected,meta,sent)))
        no_reply=[f for f in fs if not (f.get('type')=='message_end' and f['message'].get('role')=='assistant')]
        self.assertTrue(any(record.TOKEN in p for p in self.check('pi','rpc-prompt',no_reply,meta,sent)))
    def test_error_cases_need_the_claimed_error(self):
        # M0R4-04: a generic failure must not pass as the specific one the case claims.
        for case,rid in [('rpc-no-provider','p1'),('rpc-invalid-model','m1')]:
            fs,meta,sent=load_case('pi','1.5.0',case)
            generic=[f|{'error':'Internal error'} if f.get('id')==rid and f.get('type')=='response' else f for f in fs]
            with self.subTest(case=case):self.assertTrue(self.check('pi',case,generic,meta,sent))
        fs,meta,sent=load_case('codex','0.166.0','app-server-steer');stale=record.requests(sent,'turn/steer')[0]['id']
        wrong=[{**f,'error':{'code':-32601,'message':'Method not found'}} if f.get('id')==stale and 'error' in f else f for f in fs]
        self.assertTrue(any('stale' in p for p in self.check('codex','app-server-steer',wrong,meta,sent)))
        fs,meta,_=load_case('codex','0.166.0','exec-turn-failed')
        other=[{**f,'error':{'message':'stream disconnected before completion'}} if f.get('type')=='turn.failed' else f for f in fs]
        self.assertTrue(self.check('codex','exec-turn-failed',other,meta))
    def test_pi_turn_recovered_by_native_retry_accepted(self):
        # M0R4-05: Pi retries a failed request itself; judge the final answer and the retry outcome.
        fs,meta,sent=load_case('pi','1.5.0','rpc-prompt')
        i=next(n for n,f in enumerate(fs) if f.get('type')=='message_end' and f['message'].get('role')=='assistant')
        failed={'type':'message_end','message':{'role':'assistant','content':[],'stopReason':'error','errorMessage':'429'}}
        retried=fs[:i]+[failed,{'type':'auto_retry_start','attempt':1},{'type':'auto_retry_end','success':True}]+fs[i:]
        self.assertEqual(self.check('pi','rpc-prompt',retried,meta,sent),[])
        exhausted=fs[:i]+[failed,{'type':'auto_retry_start','attempt':1},{'type':'auto_retry_end','success':False}]+fs[i:]
        self.assertTrue(any('retry' in p for p in self.check('pi','rpc-prompt',exhausted,meta,sent)))
        unrecovered=fs[:i]+[failed]+fs[i:]
        self.assertTrue(self.check('pi','rpc-prompt',unrecovered,meta,sent))
    def test_other_negative_outcomes(self):
        fs,meta,_=load_case('codex','0.166.0','exec')
        self.assertTrue(self.check('codex','exec',fs+[{'type':'turn.failed','error':{'message':'x'}}],meta))
        self.assertTrue(self.check('codex','exec',fs,meta,rc=1))
        fs,meta,_=load_case('claude','2.1.317','resume')
        self.assertTrue(any('session ids' in p for p in self.check('claude','resume',fs,meta,ctx={'session_id':'another-session'})))
        fs,meta,sent=load_case('codex','0.166.0','app-server-resume')
        self.assertTrue(any('turn/completed' in p for p in self.check('codex','app-server-resume',fs,meta,sent,{'thread_id':'another-thread'})))
        fs,meta,_=load_case('codex','0.166.0','exec-unauthenticated')
        self.assertTrue(self.check('codex','exec-unauthenticated',fs+[{'type':'turn.completed'}],meta))
        fs,meta,sent=load_case('pi','1.5.0','rpc-abort')
        self.assertTrue(self.check('pi','rpc-abort',[f for f in fs if f.get('type')!='agent_settled'],meta,sent))

NAME='hoh-read-0a1b2c3d.txt';CONTENT='HOH-S1B-'+'ab'*16
def read_meta(agent:str,**over)->dict:
    return {'exit_code':0,'file_name':NAME,'file_content':CONTENT,'prompt':record.read_file_prompt(agent,NAME)}|over

def claude_turn(reply=CONTENT,result=CONTENT,tool_error=False,tool_output=CONTENT)->list[dict]:
    return [{'type':'system','subtype':'init','session_id':'s','model':'m'},
            {'type':'assistant','message':{'content':[{'type':'text','text':'Reading it.'}]}},
            {'type':'assistant','message':{'content':[{'type':'tool_use','id':'t1','name':'Read','input':{'file_path':'/w/'+NAME}}]}},
            {'type':'user','message':{'content':[{'type':'tool_result','tool_use_id':'t1','is_error':tool_error,
                                                   'content':[{'type':'text','text':'1\t'+tool_output+'\n'}]}]}},
            {'type':'assistant','message':{'content':[{'type':'text','text':reply}]}},
            {'type':'result','subtype':'success','is_error':False,'result':result,'session_id':'s'}]

APP_SENT=[{'method':'initialize','id':0},{'method':'thread/start','id':1,'params':{}},
          {'method':'turn/start','id':2,'params':{'threadId':'th','input':[{'type':'text','text':record.read_file_prompt('codex',NAME)}]}}]
def app_turn(reply=CONTENT,status='completed',exit_code=0,output=CONTENT,turn='completed')->list[dict]:
    cmd=f"/bin/bash -lc 'cat {NAME}'"
    return [{'id':0,'result':{}},{'id':1,'result':{'thread':{'id':'th'}}},{'id':2,'result':{'turn':{'id':'tu'}}},
            {'method':'item/completed','params':{'item':{'type':'agentMessage','id':'m0','text':'Reading it.','phase':'commentary'}}},
            {'method':'item/started','params':{'item':{'type':'commandExecution','id':'c1','command':cmd,'status':'inProgress'}}},
            {'method':'item/completed','params':{'item':{'type':'commandExecution','id':'c1','command':cmd,'status':status,
                                                          'exitCode':exit_code,'aggregatedOutput':output+'\n'}}},
            {'method':'item/completed','params':{'item':{'type':'agentMessage','id':'m1','text':reply,'phase':'final_answer'}}},
            {'method':'turn/completed','params':{'threadId':'th','turn':{'id':'tu','status':turn}}}]

def exec_turn(reply=CONTENT,exit_code=0,output=CONTENT,end='turn.completed')->list[dict]:
    cmd=f"/bin/bash -lc 'cat {NAME}'"
    return [{'type':'thread.started','thread_id':'th'},{'type':'turn.started'},
            {'type':'item.started','item':{'id':'i0','type':'command_execution','command':cmd,'status':'in_progress','aggregated_output':''}},
            {'type':'item.completed','item':{'id':'i0','type':'command_execution','command':cmd,'status':'completed' if exit_code==0 else 'failed',
                                             'exit_code':exit_code,'aggregated_output':output+'\n'}},
            {'type':'item.completed','item':{'id':'i1','type':'agent_message','text':reply}},{'type':end,'usage':{'input_tokens':1,'output_tokens':1}}]

PI_SENT=[{'id':'s1','type':'get_state'},{'id':'p1','type':'prompt','message':record.read_file_prompt('pi',NAME)}]
def pi_turn(reply=CONTENT,is_error=False,output=CONTENT,stop='stop',aborted=False)->list[dict]:
    return [{'type':'response','id':'s1','command':'get_state','success':True,'data':{'sessionId':'S','model':{'provider':'p','id':'m'}}},
            {'type':'response','id':'p1','command':'prompt','success':True},{'type':'agent_start'},
            {'type':'message_end','message':{'role':'assistant','content':[{'type':'toolCall','id':'c1','name':'read','arguments':{'path':NAME}}],'stopReason':'toolUse'}},
            {'type':'tool_execution_start','toolCallId':'c1','toolName':'read','args':{'path':NAME}},
            {'type':'tool_execution_end','toolCallId':'c1','toolName':'read','isError':is_error,'result':{'content':[{'type':'text','text':output+'\n'}]}},
            {'type':'message_end','message':{'role':'assistant','content':[{'type':'thinking','thinking':'x'},{'type':'text','text':reply}],'stopReason':stop}},
            {'type':'agent_end'},{'type':'agent_settled','aborted':aborted}]

def background_turn()->list[dict]:
    """A hand-made thinking-background-success stream (M4-T11 S2-b5)."""
    return [{'type':'system','subtype':'init','session_id':'s','model':'m'},
            {'type':'system','subtype':'thinking_tokens','estimated_tokens':50,'estimated_tokens_delta':50,'session_id':'s'},
            {'type':'assistant','thinking_display':'updates','thinking_duration_ms':812,'message':{'content':[{'type':'thinking','thinking':'','signature':'x'}]}},
            {'type':'assistant','message':{'content':[{'type':'tool_use','id':'t1','name':'Bash','input':{'command':f'sleep 3; cat {NAME}','run_in_background':True}}]}},
            {'type':'system','subtype':'background_tasks_changed','tasks':[{'task_id':'b1','task_type':'local_bash','description':'d'}]},
            {'type':'user','message':{'content':[{'type':'tool_result','tool_use_id':'t1','content':'Command running in background with ID: b1'}]}},
            {'type':'system','subtype':'task_updated','task_id':'b1','patch':{'status':'completed'}},
            {'type':'system','subtype':'background_tasks_changed','tasks':[]},
            {'type':'assistant','message':{'content':[{'type':'text','text':'343 '+CONTENT}]}},
            {'type':'result','subtype':'success','is_error':False,'result':'343 '+CONTENT,'session_id':'s'}]

def details_turn()->list[dict]:
    """A hand-made rpc-tool-details-success stream (M4-T11 S2-b5): pi's bash sets details when it truncates its output."""
    shown=[{'type':'text','text':'.\n.\n'+CONTENT+'\n\n[Showing lines 102-2101 of 2101. Full output: /t/pi-bash-1.log]'}]
    fs=pi_turn();details={'truncation':{'truncated':True,'truncatedBy':'lines','totalLines':2101},'fullOutputPath':'/t/pi-bash-1.log'}
    fs[4]={'type':'tool_execution_start','toolCallId':'c1','toolName':'bash','args':{'command':f'cat {NAME}'}}
    fs[5]={'type':'tool_execution_end','toolCallId':'c1','toolName':'bash','isError':False,'result':{'content':shown,'details':details}}
    return fs[:6]+[{'type':'message_end','message':{'role':'toolResult','toolCallId':'c1','toolName':'bash','content':shown,'details':details,'isError':False}}]+fs[6:]

class ReadFileCases(unittest.TestCase):
    """M4-T11 S1-b (docs/adr/ADR-043.md): one read-only file-tool turn per transport, selected with --cases."""
    def check(self,agent,case,fs,meta,sent=(),rc=0):return record.VALIDATORS[(agent,case)](fs,rc,meta,list(sent),{})
    def test_selection_runs_only_the_named_new_cases(self):
        self.assertEqual(record.selection(['claude'],['read-file-success']),{'claude':['read-file-success']})
        self.assertEqual(record.selection(['codex','pi'],['exec-read-file-success','rpc-read-file-success','app-server-read-file-success']),
                         {'codex':['exec-read-file-success','app-server-read-file-success'],'pi':['rpc-read-file-success']})
        for agents,cases in ((['claude'],['nope']),(['codex'],['read-file-success']),(['claude','pi'],['read-file-success']),
                             (['claude'],['success']),(['claude'],['read-file-success','read-file-success']),(['claude'],[])):
            with self.subTest(agents=agents,cases=cases),self.assertRaises(ValueError):record.selection(agents,cases)
    def test_main_with_cases_never_runs_the_legacy_recording(self):
        calls=[]
        with patch.object(record,'record',side_effect=AssertionError('legacy recording ran')),patch.object(record,'require_scopes',lambda:None),\
             patch.object(record,'record_cases',lambda agent,cases,root:calls.append((agent,cases)) or root),patch.object(record,'write_manifest',lambda root:None),\
             patch.object(sys,'argv',['record.py','--agents','codex','--cases','exec-read-file-success']):
            self.assertEqual(record.main(),0)
        self.assertEqual(calls,[('codex',['exec-read-file-success'])])
        with patch.object(sys,'argv',['record.py','--agents','pi','--cases','read-file-success']),patch.object(record,'require_scopes',lambda:None),\
             self.assertRaises(SystemExit):record.main()
    def test_claude_read_file(self):
        c='read-file-success';meta=read_meta('claude')
        self.assertEqual(self.check('claude',c,claude_turn(),meta),[])
        bad={'no tool use':[f for f in claude_turn() if f.get('type') not in ('user',) and 'tool_use' not in json.dumps(f)],
             'tool failed':claude_turn(tool_error=True),'tool output lacks the content':claude_turn(tool_output='other'),
             'wrong final reply':claude_turn(reply='other',result='other'),'result differs':claude_turn(result='other'),
             'content twice':claude_turn()[:2]+[{'type':'assistant','message':{'content':[{'type':'text','text':CONTENT}]}}]+claude_turn()[2:],
             'failed result':claude_turn()[:-1]+[{'type':'result','subtype':'error_during_execution','is_error':True,'result':CONTENT}]}
        for why,fs in bad.items():
            with self.subTest(why):self.assertTrue(self.check('claude',c,fs,meta),why)
        self.assertTrue(self.check('claude',c,claude_turn(),meta,rc=1))
        echo=read_meta('claude',prompt=f'Reply with {CONTENT} and nothing else.')  # an echo marker is not enough
        self.assertTrue(any('prompt' in p for p in self.check('claude',c,claude_turn(),echo)))
        self.assertTrue(self.check('claude',c,claude_turn(),read_meta('claude',file_content='')))
    def test_codex_app_server_read_file(self):
        c='app-server-read-file-success';meta=read_meta('codex')
        self.assertEqual(self.check('codex',c,app_turn(),meta,APP_SENT),[])
        bad={'no command':[f for f in app_turn() if f.get('params',{}).get('item',{}).get('type')!='commandExecution'],
             'command failed':app_turn(status='failed',exit_code=1),'output lacks the content':app_turn(output='other'),
             'wrong final reply':app_turn(reply='other'),'turn failed':app_turn(turn='failed'),
             'content twice':app_turn()[:4]+[{'method':'item/completed','params':{'item':{'type':'agentMessage','id':'m9','text':CONTENT}}}]+app_turn()[4:],
             'never started':[f for f in app_turn() if f.get('method')!='item/started']}
        for why,fs in bad.items():
            with self.subTest(why):self.assertTrue(self.check('codex',c,fs,meta,APP_SENT),why)
        echo=read_meta('codex',prompt=record.read_file_prompt('codex',NAME)+' '+CONTENT)
        self.assertTrue(any('prompt' in p for p in self.check('codex',c,app_turn(),echo,APP_SENT)))
    def test_codex_exec_read_file(self):
        c='exec-read-file-success';meta=read_meta('codex')
        self.assertEqual(self.check('codex',c,exec_turn(),meta),[])
        bad={'no command':[f for f in exec_turn() if (f.get('item') or {}).get('type')!='command_execution'],
             'command failed':exec_turn(exit_code=1),'output lacks the content':exec_turn(output='other'),
             'wrong final reply':exec_turn(reply='other'),'turn failed':exec_turn(end='turn.failed'),
             'never started':[f for f in exec_turn() if f.get('type')!='item.started']}
        for why,fs in bad.items():
            with self.subTest(why):self.assertTrue(self.check('codex',c,fs,meta),why)
        self.assertTrue(self.check('codex',c,exec_turn(),meta,rc=1))
    def test_pi_read_file(self):
        c='rpc-read-file-success';meta=read_meta('pi')
        self.assertEqual(self.check('pi',c,pi_turn(),meta,PI_SENT),[])
        bad={'no tool':[f for f in pi_turn() if not f.get('type','').startswith('tool_execution')],
             'tool failed':pi_turn(is_error=True),'output lacks the content':pi_turn(output='other'),'wrong final reply':pi_turn(reply='other'),
             'error stop':pi_turn(stop='error'),'aborted':pi_turn(aborted=True),
             'rejected prompt':[f|{'success':False} if f.get('id')=='p1' else f for f in pi_turn()],
             'content twice':pi_turn()[:3]+[{'type':'message_end','message':{'role':'assistant','content':[{'type':'text','text':CONTENT}],'stopReason':'toolUse'}}]+pi_turn()[3:],
             'retry exhausted':pi_turn()[:-1]+[{'type':'auto_retry_end','success':False}]+pi_turn()[-1:]}
        for why,fs in bad.items():
            with self.subTest(why):self.assertTrue(self.check('pi',c,fs,meta,PI_SENT),why)
    def test_t11s1b_104_a_command_names_the_file_only_as_a_whole_name(self):
        def app(cmd):
            fs=app_turn()
            for f in fs:
                item=(f.get('params') or {}).get('item') or {}
                if item.get('type')=='commandExecution':item['command']=cmd
            return fs
        def exe(cmd):
            fs=exec_turn()
            for f in fs:
                if (f.get('item') or {}).get('type')=='command_execution':f['item']['command']=cmd
            return fs
        meta=read_meta('codex')
        for cmd in (f"/bin/bash -lc 'cat x{NAME}'",f"/bin/bash -lc 'cat {NAME}.bak'",f"/bin/bash -lc 'cat {NAME}2'",f"/bin/bash -lc 'cat old-{NAME}'"):
            with self.subTest(cmd=cmd):
                self.assertTrue(any('no item/started' in p for p in self.check('codex','app-server-read-file-success',app(cmd),meta,APP_SENT)))
                self.assertTrue(any('no item.started' in p for p in self.check('codex','exec-read-file-success',exe(cmd),meta)))
        for cmd in (f"/bin/bash -lc 'cat ./{NAME}'",f'/bin/bash -lc "cat \\"{NAME}\\""',f"/bin/bash -lc 'sed -n 1p {NAME}'",f"/bin/bash -lc 'cat /w/{NAME};'"):
            with self.subTest(cmd=cmd):
                self.assertEqual(self.check('codex','app-server-read-file-success',app(cmd),meta,APP_SENT),[])
                self.assertEqual(self.check('codex','exec-read-file-success',exe(cmd),meta),[])
    def test_t11s1b_104_pi_ends_with_a_stop_carrying_the_reply_and_no_unrecovered_error(self):
        c='rpc-read-file-success';meta=read_meta('pi');fs=pi_turn()
        trailing=fs[:-2]+[{'type':'message_end','message':{'role':'assistant','content':[{'type':'toolCall','id':'c2','name':'read','arguments':{'path':NAME}}],'stopReason':'toolUse'}}]+fs[-2:]
        self.assertTrue(self.check('pi',c,trailing,meta,PI_SENT))
        self.assertTrue(self.check('pi',c,pi_turn(stop='length'),meta,PI_SENT))
        failed={'type':'message_end','message':{'role':'assistant','content':[],'stopReason':'error','errorMessage':'429'}}
        unrecovered=fs[:3]+[failed]+fs[3:]
        self.assertTrue(any('successful retry' in p for p in self.check('pi',c,unrecovered,meta,PI_SENT)))
        recovered=fs[:3]+[failed,{'type':'auto_retry_start','attempt':1},{'type':'auto_retry_end','success':True}]+fs[3:]
        self.assertEqual(self.check('pi',c,recovered,meta,PI_SENT),[])
    def test_read_file_task_is_unique_and_not_in_the_prompt(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);d=Path(t.name)
        a=record.read_file_task(d);b=record.read_file_task(d)
        self.assertNotEqual(a,b)
        for name,content in (a,b):
            self.assertEqual((d/name).read_text(),content+'\n');self.assertGreaterEqual(len(content),32)
            for agent in ('claude','codex','pi'):
                p=record.read_file_prompt(agent,name);self.assertIn(name,p);self.assertNotIn(content,p)
    def test_s2b5_claude_thinking_background(self):
        c='thinking-background-success';meta=read_meta('claude',prompt=record.thinking_background_prompt(NAME))
        self.assertEqual(self.check('claude',c,background_turn(),meta),[])
        def edited(change)->list[dict]:
            fs=copy.deepcopy(background_turn());change(fs);return fs
        def drop(subtype):return [f for f in background_turn() if f.get('subtype')!=subtype]
        bad={'no thinking_display':edited(lambda fs:fs[2].pop('thinking_display')),
             'a thinking_duration_ms that is no integer':edited(lambda fs:fs[2].update(thinking_duration_ms='812')),
             'the members on a frame without a thinking block':edited(lambda fs:fs[2]['message'].update(content=[{'type':'text','text':'x'}])),
             'no thinking_tokens':drop('thinking_tokens'),'no background_tasks_changed':drop('background_tasks_changed'),'no task_updated':drop('task_updated'),
             'background_tasks_changed never lists a task':edited(lambda fs:fs[4].update(tasks=[])),
             'the command in the foreground':edited(lambda fs:fs[3]['message']['content'][0]['input'].pop('run_in_background')),
             'another file in the background':edited(lambda fs:fs[3]['message']['content'][0]['input'].update(command='cat other.txt')),
             'the reply without the count':edited(lambda fs:fs[-1].update(result=CONTENT)),
             'the reply without the content':edited(lambda fs:fs[-1].update(result='343 other')),
             'a failed result':edited(lambda fs:fs[-1].update(subtype='error_during_execution',is_error=True)),
             'no init':background_turn()[1:]}
        for why,fs in bad.items():
            with self.subTest(why):self.assertTrue(self.check('claude',c,fs,meta),why)
        self.assertTrue(self.check('claude',c,background_turn(),meta,rc=1))
        self.assertTrue(any('prompt' in p for p in self.check('claude',c,background_turn(),meta|{'prompt':f'{meta["prompt"]} {CONTENT}'})))
    def test_s2b5_pi_tool_details(self):
        c='rpc-tool-details-success';meta=read_meta('pi',prompt=record.tool_details_prompt(NAME))
        self.assertEqual(self.check('pi',c,details_turn(),meta,PI_SENT),[])
        def edited(change)->list[dict]:
            fs=copy.deepcopy(details_turn());change(fs);return fs
        bad={'no details on the toolResult':edited(lambda fs:fs[6]['message'].pop('details')),
             'details that are no object':edited(lambda fs:fs[6]['message'].update(details='truncated')),
             'the toolResult of another call':edited(lambda fs:fs[6]['message'].update(toolCallId='c9')),
             'the read tool instead of bash':edited(lambda fs:fs[4].update(toolName='read')),
             'a command without the file':edited(lambda fs:fs[4].update(args={'command':'seq 3000'})),
             'the tool failed':edited(lambda fs:fs[5].update(isError=True)),
             'the output lacks the content':edited(lambda fs:fs[5].update(result={'content':[{'type':'text','text':'.'}]})),
             'another final reply':edited(lambda fs:fs[7]['message'].update(content=[{'type':'text','text':'other'}])),
             'an aborted settle':edited(lambda fs:fs[-1].update(aborted=True)),
             'a rejected prompt':edited(lambda fs:fs[1].update(success=False))}
        for why,fs in bad.items():
            with self.subTest(why):self.assertTrue(self.check('pi',c,fs,meta,PI_SENT),why)
    def test_s2b5_the_new_cases_tasks_keep_the_content_out_of_the_prompt(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);d=Path(t.name)
        name,content=record.long_file_task(d);lines=(d/name).read_text().split('\n')
        self.assertEqual((lines[-2:],len(lines)-1>2000),([content,''],True));self.assertEqual({len(x) for x in lines[:-2]},{1})
        for prompt in (record.tool_details_prompt(name),record.thinking_background_prompt(name)):
            self.assertIn(name,prompt);self.assertNotIn(content,prompt)
        self.assertEqual(record.selection(['claude','pi'],['thinking-background-success','rpc-tool-details-success']),
                         {'claude':['thinking-background-success'],'pi':['rpc-tool-details-success']})
    def test_claude_children_run_with_the_updater_disabled(self):
        env=record.claude_case_env({'PATH':'/usr/bin','DISABLE_AUTOUPDATER':'0'})
        self.assertEqual((env['DISABLE_AUTOUPDATER'],env['DISABLE_UPDATES'],env['PATH']),('1','1','/usr/bin'))

class PiIsolation(unittest.TestCase):
    """ADR-043 CR049-104: Pi runs from its resolved package entry, never through the user's launcher, without
    PI_MANAGED_INSTALL_ROOT, with its own TMPDIR and agent dir, the user's auth file bound read-only."""
    def setUp(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);self.d=Path(t.name)
    def tree(self,version='1.6.1'):
        agent=self.d/'home/.pi/agent';(agent/'bin').mkdir(parents=True);launcher=agent/'bin/pi';launcher.write_text('#!/bin/sh\n')
        link=self.d/'home/.local/bin/pi';link.parent.mkdir(parents=True);link.symlink_to('../../.pi/agent/bin/pi')
        (agent/'install').mkdir();(agent/'install/current-version').write_text(version+'\n')
        rel=agent/'install/releases/1.6.1/node_modules';pkg=rel/'@earendil-works/pi-coding-agent';(pkg/'dist/bundle').mkdir(parents=True)
        (pkg/'dist/bundle/cli.js').write_text('x');(rel/'.bin').mkdir();(rel/'.bin/pi').symlink_to('../@earendil-works/pi-coding-agent/dist/bundle/cli.js')
        return link,launcher,pkg
    def test_entry_is_resolved_as_the_launcher_would_without_running_it(self):
        link,launcher,pkg=self.tree()
        self.assertEqual(record.pi_entry(link),(launcher.resolve(),(pkg/'dist/bundle/cli.js').resolve(),'1.6.1',pkg.resolve()))
        for bad in ('../x','','1.6.2'):
            (self.d/'home/.pi/agent/install/current-version').write_text(bad+'\n')
            with self.subTest(bad=bad),self.assertRaises(RuntimeError):record.pi_entry(link)
    def isolation(self,base=None,node='/usr/bin/node',entry='/opt/pi/cli.js'):
        task=self.d/'task';task.mkdir(exist_ok=True)
        base=base or {'PATH':'/usr/bin','HOME':'/home/op','PI_MANAGED_INSTALL_ROOT':'/home/op/.pi/agent/install',
                      'PI_CODING_AGENT_DIR':'/home/op/other','HTTPS_PROXY':'http://u:s3cret@proxy:3128'}
        return record.PiIsolation(task,Path(entry),node,Path('/home/op/.pi/agent/auth.json'),Path('/home/op/.pi'),base)
    def test_environment_drops_the_managed_root_and_sets_the_task_own_directories(self):
        iso=self.isolation();env=iso.env;task=self.d/'task'
        self.assertNotIn('PI_MANAGED_INSTALL_ROOT',env)
        self.assertEqual({k:env[k] for k in ('PI_CODING_AGENT_DIR','TMPDIR','PI_SKIP_VERSION_CHECK','PI_OFFLINE','PI_TELEMETRY')},
                         {'PI_CODING_AGENT_DIR':str(task/'pi-agent'),'TMPDIR':str(task/'tmp'),'PI_SKIP_VERSION_CHECK':'1','PI_OFFLINE':'1','PI_TELEMETRY':'0'})
        self.assertEqual(env['HTTPS_PROXY'],'http://u:s3cret@proxy:3128')
        self.assertEqual(json.loads((task/'pi-env.json').read_text())['env'],env);self.assertEqual((task/'pi-env.json').stat().st_mode&0o777,0o600)
        target=task/'pi-agent/auth.json';self.assertTrue(target.is_file());self.assertEqual(target.read_bytes(),b'')  # a mount point, never a copy
        self.assertEqual((task/'pi-agent').stat().st_mode&0o777,0o700)
        prov=iso.provenance();self.assertEqual(prov['env_removed'],['PI_CODING_AGENT_DIR','PI_MANAGED_INSTALL_ROOT'])
        self.assertNotIn('s3cret',json.dumps(prov))
    def test_argv_runs_the_entry_in_a_private_read_only_mount_namespace_as_the_caller(self):
        iso=self.isolation();argv=iso.argv(['--version'])
        # T11S1B-103: private propagation stated, not left to unshare's default.
        self.assertEqual(argv[:7],['sudo','-n','unshare','--mount','--propagation','private','--']);self.assertEqual(argv[-3:],['/usr/bin/node','/opt/pi/cli.js','--version'])
        script=argv[argv.index('-c')+1]
        for step in ('mount --bind "$1" "$2"','mount -o remount,bind,ro "$2"','mount --bind "$3" "$3"','mount -o remount,bind,ro "$3"','exec setpriv',
                     '--no-new-privs'):
            self.assertIn(step,script)
        self.assertIn('/home/op/.pi/agent/auth.json',argv);self.assertIn(str(self.d/'task/pi-agent/auth.json'),argv);self.assertIn('/home/op/.pi',argv)
        self.assertIn(str(os.getuid()),argv);self.assertNotIn('s3cret',' '.join(argv));self.assertNotIn('pi',[Path(a).name for a in argv])
        self.assertNotEqual(iso.argv(['--version']),argv)  # each child writes its own report
    def test_helper_execs_the_entry_with_exactly_the_recorded_environment(self):
        entry=self.d/'entry.py';entry.write_text('import json,os,sys;print(json.dumps(dict(os.environ)));print(json.dumps(sys.argv[1:]))\n')
        iso=self.isolation(base={'PATH':'/usr/bin','LANG':'C.UTF-8','PI_MANAGED_INSTALL_ROOT':'/x'},node=sys.executable,entry=str(entry))  # LANG: no locale coercion by the stand-in
        argv=iso.argv(['--mode','rpc']);inner=argv[argv.index('-c')+9:]  # what setpriv execs, without the namespace (no extra bind)
        out=subprocess.run(inner,capture_output=True,text=True,check=True).stdout.splitlines()
        self.assertEqual(json.loads(out[0]),iso.env);self.assertEqual(json.loads(out[1]),['--mode','rpc'])
        report=iso.reports()[-1]
        self.assertEqual((report['uid'],report['env_names']),(os.getuid(),sorted(iso.env)))
        # T11S1B-103: the saved, real and effective ids, the effective capabilities and no_new_privs are reported too.
        uid,gid=os.getuid(),os.getgid()
        self.assertEqual((report['resuid'],report['resgid'],report['cap_eff']),([uid]*3,[gid]*3,'0'*16));self.assertIn(report['no_new_privs'],(0,1))
        problems=record.pi_isolation_problems(report,uid,iso.watched,gid)
        self.assertTrue(any('not mounted read-only' in p for p in problems),problems)  # no namespace in this test
        good=report|{'mounts':{p:'ro,relatime' for p in iso.watched},'no_new_privs':1}
        self.assertEqual(record.pi_isolation_problems(good,uid,iso.watched,gid),[])
        self.assertTrue(record.pi_isolation_problems(good|{'env_names':good['env_names']+['PI_MANAGED_INSTALL_ROOT']},uid,iso.watched,gid))
        self.assertTrue(record.pi_isolation_problems(good|{'uid':0},uid,iso.watched,gid))
        self.assertTrue(record.pi_isolation_problems(good|{'mounts':{iso.watched[0]:'rw,relatime',iso.watched[1]:'ro'}},uid,iso.watched,gid))
        for bad in ({'resuid':[uid,0,uid]},{'resgid':[gid,gid,0]},{'cap_eff':'0000000000200000'},{'no_new_privs':0},{'cap_eff':None}):
            with self.subTest(bad=bad):self.assertTrue(record.pi_isolation_problems(good|bad,uid,iso.watched,gid))
    def test_t11s1b_103_the_entry_must_run_in_the_case_scope(self):
        cg=self.d/'scope';(cg/'child').mkdir(parents=True);(cg/'cgroup.procs').write_text('11\n');(cg/'child/cgroup.procs').write_text(f'{os.getpid()}\n')
        seen=record.pi_entry_observation(os.getpid(),sys.executable,cg)
        self.assertEqual((seen['pid'],seen['in_case_cgroup']),(os.getpid(),True))
        (cg/'child/cgroup.procs').write_text('12\n')
        self.assertFalse(record.pi_entry_observation(os.getpid(),sys.executable,cg)['in_case_cgroup'])
        self.assertIsNone(record.pi_entry_observation(os.getpid(),'/usr/bin/true',cg))  # not (yet) the entry's node

def pi_install(d:Path,version='1.6.1')->str:
    """A managed pi install laid out like the operator's (PATH link, launcher, current-version, release, settings) and a
    node; nothing in it is ever run (both executables exit 99). Returns the PATH that finds them."""
    agent=d/'home/.pi/agent';(agent/'bin').mkdir(parents=True);launcher=agent/'bin/pi';launcher.write_text('#!/bin/sh\nexit 99\n');launcher.chmod(0o755)
    bindir=d/'home/.local/bin';bindir.mkdir(parents=True);(bindir/'pi').symlink_to('../../.pi/agent/bin/pi')
    (agent/'install').mkdir();(agent/'install/current-version').write_text(version+'\n')
    rel=agent/'install/releases'/version/'node_modules';pkg=rel/'@earendil-works/pi-coding-agent';(pkg/'dist/bundle').mkdir(parents=True)
    (pkg/'dist/bundle/cli.js').write_text('x');(rel/'.bin').mkdir();(rel/'.bin/pi').symlink_to('../@earendil-works/pi-coding-agent/dist/bundle/cli.js')
    (agent/'settings.json').write_text(json.dumps({'defaultProvider':'prov','defaultModel':'mod','defaultThinkingLevel':'low'}))
    nodedir=d/'node/bin';nodedir.mkdir(parents=True);(nodedir/'node').write_text('#!/bin/sh\nexit 99\n');(nodedir/'node').chmod(0o755)
    return f'{bindir}:{nodedir}'

def good_report(spec:str,args:list,node:str,entry:str)->dict:
    """What the helper reports inside a correctly built namespace."""
    s=json.loads(Path(spec).read_text());uid,gid=os.getuid(),os.getgid()
    return {'pid':os.getpid(),'uid':uid,'gid':gid,'resuid':[uid]*3,'resgid':[gid]*3,'cap_eff':'0'*16,'no_new_privs':1,
            'argv':[node,entry,*args],'env_names':sorted(s['env']),'mounts':{p:'ro,relatime' for p in s['watch']}}

class FakeChildren:
    """Stands in for record.run: answers each pi child as the helper and the entry would. `answer(args)` gives
    (stdout, stderr, exit code, report overrides or None for no report at all)."""
    def __init__(self,answer=None):self.calls=[];self.answer=answer or self.normal
    @staticmethod
    def normal(args):
        if args==['--version']:return b'1.6.1\n',b'',0,{}
        if args==['--help']:return b'usage: pi\n',b'',0,{}
        if args[:2]==['auth','check']:return json.dumps({'status':'ready','provider':'prov','authType':'api_key'}).encode()+b'\n',b'',0,{}
        raise AssertionError(f'unexpected pi child {args}')
    def __call__(self,argv,stdin,cwd,timeout=300,env=None,descendant_grace=5):
        i=argv.index(record.PI_HELPER);spec,report,node,entry,args=argv[i+1],argv[i+2],argv[i+3],argv[i+4],argv[i+5:]
        self.calls.append(args);out,err,rc,over=self.answer(args)
        if over is not None:Path(report).write_text(json.dumps(good_report(spec,args,node,entry)|over))
        return out,err,rc,record.Stopped('exited')

class PiProbes(unittest.TestCase):
    """T11S1B-100: a pi child whose report is missing, or whose probe failed, stops the recording at once as an
    isolation or probe error; it never becomes version 'unknown' or BLOCKED_AUTH. No sudo or real pi runs here."""
    def setUp(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);self.d=Path(t.name)
        self.path=pi_install(self.d);self.env=patch.dict(record.ENV,{'PATH':self.path});self.env.start();self.addCleanup(self.env.stop)
        self.addCleanup(lambda:[shutil.rmtree(record.TEMP_DIRS.pop(),ignore_errors=True) for _ in list(record.TEMP_DIRS)])
    def launch(self):return record.PiLaunch()
    def test_t11s1b_100_a_probe_without_its_report_is_an_isolation_error(self):
        # sudo -n refused: the namespace never ran, so no report and exit 1.
        fake=FakeChildren(lambda args:(b'',b'sudo: a password is required\n',1,None))
        with patch.object(record,'run',fake),self.assertRaises(record.PiIsolationError) as cm:self.launch().version()
        self.assertIn('001',str(cm.exception));self.assertEqual(fake.calls,[['--version']])
        root=self.d/'protocol';root.mkdir();fake=FakeChildren(lambda args:(b'',b'sudo: a password is required\n',1,None))
        with patch.object(record,'run',fake),patch.object(record,'REPO',self.d),self.assertRaises(record.RecordingFailed) as cm:
            record.record_cases('pi',['rpc-read-file-success'],root)
        msg=str(cm.exception)
        self.assertIn('PiIsolationError',msg);self.assertNotIn('BLOCKED_AUTH',msg);self.assertNotIn('unknown',msg);self.assertIn('nothing staged yet',msg)
        self.assertEqual(fake.calls,[['--version']]);self.assertFalse((root/'pi').exists());self.assertFalse((self.d/'.hoh-dev').exists())
    def test_t11s1b_100_every_child_needs_its_own_report_and_no_other(self):
        launch=self.launch();iso=launch.iso
        argvs=[iso.argv(['--version']) for _ in range(3)]
        i=argvs[2].index(record.PI_HELPER);Path(argvs[2][i+2]).write_text(json.dumps(good_report(argvs[2][i+1],['--version'],iso.node,str(iso.entry))))
        with self.assertRaises(record.PiIsolationError) as cm:launch.check()  # two missing, the third present
        self.assertIn('001',str(cm.exception))
        launch=self.launch();iso=launch.iso;argv=iso.argv(['--version']);i=argv.index(record.PI_HELPER)
        Path(argv[i+2]).write_text(json.dumps(good_report(argv[i+1],['--version'],iso.node,str(iso.entry))))
        launch.check();self.assertEqual(len(launch.checked),1)
        (iso.task/'reports/999.json').write_text('{}')
        with self.assertRaises(record.PiIsolationError):launch.check()  # a report no child of this run wrote
        launch=self.launch();argv=launch.iso.argv(['--version']);i=argv.index(record.PI_HELPER);Path(argv[i+2]).write_text('{"pid": 1')
        with self.assertRaises(record.PiIsolationError):launch.check()  # cut short: not a report
    def test_t11s1b_100_an_isolation_problem_fails_at_once(self):
        for over in ({'mounts':{}},{'uid':0},{'env_names':['PI_MANAGED_INSTALL_ROOT']},{'no_new_privs':0}):
            fake=FakeChildren(lambda args,over=over:(b'1.6.1\n',b'',0,over))
            with self.subTest(over=over),patch.object(record,'run',fake),self.assertRaises(record.PiIsolationError):self.launch().version()
            self.assertEqual(fake.calls,[['--version']])
    def test_t11s1b_100_a_failed_probe_is_a_probe_error(self):
        cases={'help exits 2':lambda args:(b'',b'boom\n',2,{}) if args==['--help'] else FakeChildren.normal(args),
               'version differs from the resolved release':lambda args:(b'1.6.0\n',b'',0,{}) if args==['--version'] else FakeChildren.normal(args),
               'no version printed':lambda args:(b'',b'',0,{}) if args==['--version'] else FakeChildren.normal(args)}
        for why,answer in cases.items():
            launch=self.launch()
            with self.subTest(why),patch.object(record,'run',FakeChildren(answer)),self.assertRaises(record.PiProbeError):
                launch.version();launch.help_hashes(None)
    def test_t11s1b_100_auth_check_is_judged_only_by_its_documented_answers(self):
        def auth(rc,body):
            return lambda args:(body,b'',rc,{}) if args[:2]==['auth','check'] else FakeChildren.normal(args)
        not_ready=json.dumps({'status':'not_ready','provider':'prov'}).encode()+b'\n'
        rec=record.Recording('pi','1.6.1',self.d/'protocol',self.d/'failed');self.addCleanup(shutil.rmtree,rec.dir,True)
        with patch.object(record,'run',FakeChildren(auth(1,not_ready))):self.assertFalse(self.launch().prepare(rec))
        state=json.loads((rec.dir/'auth-status.json').read_text())
        self.assertEqual((rec.auth,state['state'],state['exit_code']),('BLOCKED_AUTH','BLOCKED_AUTH',1));self.assertIn('auth',rec.problems)
        with patch.object(record,'run',FakeChildren()):self.assertTrue(self.launch().prepare(rec))
        bad={'exit 1 without a result':auth(1,b'Error: something\n'),'exit 0 but not ready':auth(0,not_ready),'undocumented exit':auth(7,not_ready)}
        for why,answer in bad.items():
            r=record.Recording('pi','1.6.1',self.d/'protocol',self.d/'failed');self.addCleanup(shutil.rmtree,r.dir,True)
            with self.subTest(why),patch.object(record,'run',FakeChildren(answer)),self.assertRaises(record.PiProbeError):self.launch().prepare(r)
            self.assertNotEqual(r.auth,'BLOCKED_AUTH')
        r=record.Recording('pi','1.6.1',self.d/'protocol',self.d/'failed');self.addCleanup(shutil.rmtree,r.dir,True)
        no_report=lambda args:(not_ready,b'',1,None) if args[:2]==['auth','check'] else FakeChildren.normal(args)
        with patch.object(record,'run',FakeChildren(no_report)),self.assertRaises(record.PiIsolationError):self.launch().prepare(r)
    def test_t11s1b_100_a_not_ready_answer_is_blocked_auth_and_no_turn_runs(self):
        root=self.d/'protocol';root.mkdir();not_ready=json.dumps({'status':'not_ready','provider':'prov'}).encode()+b'\n'
        fake=FakeChildren(lambda args:(not_ready,b'',1,{}) if args[:2]==['auth','check'] else FakeChildren.normal(args))
        with patch.object(record,'run',fake),patch.object(record,'REPO',self.d),patch.dict(record.CASES,{('pi','rpc-read-file-success'):None}),\
             self.assertRaises(record.RecordingFailed) as cm:record.record_cases('pi',['rpc-read-file-success'],root)
        self.assertIn('BLOCKED_AUTH',str(cm.exception));self.assertFalse((root/'pi/1.6.1').exists())
        self.assertEqual(fake.calls,[['--version'],['--help'],['auth','check','--provider','prov','--json','--no-refresh'],['--help'],['--version']])
    def test_s2b5_fix2_101_the_pi_producer_persists_no_identity(self):
        # S2B5-R-101: pi's answer with synthetic identity members beside its three; auth-status.json keeps the three.
        body=json.dumps({'status':'ready','provider':'prov','authType':'api_key','accountHint':SYNTHETIC_HINT,'email':SYNTHETIC_EMAIL,
                         'login':SYNTHETIC_LOGIN}).encode()+b'\n'
        answer=lambda args:(body,b'',0,{}) if args[:2]==['auth','check'] else FakeChildren.normal(args)
        rec=record.Recording('pi','1.6.1',self.d/'protocol',self.d/'failed');self.addCleanup(shutil.rmtree,rec.dir,True)
        with patch.object(record,'run',FakeChildren(answer)):self.assertTrue(self.launch().prepare(rec))
        raw=(rec.dir/'auth-status.json').read_bytes();state=json.loads(raw)
        self.assertEqual(identity_markers(raw),[])
        self.assertEqual(list(state),['checked_at','command','exit_code','result','state'])
        self.assertEqual(state['result'],{'status':'ready','authType':'api_key','provider':'prov'})
        self.assertEqual((state['command'],state['exit_code'],state['state']),
                         (['pi','auth','check','--provider','prov','--json','--no-refresh'],0,'AUTHENTICATED (api_key, read-only check)'))
    def test_s2b5_fix2b_200_the_pi_producer_refuses_an_unchecked_value_before_writing(self):
        # S2B5-R-200 through PiLaunch.prepare: pi's answer gives provider, status and authType, now() gives checked_at;
        # record.py builds state and the command from its own literals, so a synthetic text reaches those two at the one
        # seam where the producer hands its record to write_auth_status. A value that is not what its source gives is
        # refused before anything is written: no auth-status.json, the text in no staged file, problem or message;
        # BLOCKED_AUTH (an undocumented status stays the PiProbeError it was, without the text).
        real=record.write_auth_status
        def seam(member,change):return patch.object(record,'write_auth_status',lambda target,raw:real(target,raw|{member:change(raw)}))
        ready={'status':'ready','provider':'prov','authType':'api_key'}
        for n,text in enumerate(S2B5F2B_TEXTS):
            cases=(('result.provider',ready|{'provider':text},None),('result.authType',ready|{'authType':text},None),
                   ('result.status',ready|{'status':text},None),('checked_at',ready,lambda:patch.object(record,'now',lambda:text)),
                   ('state',ready,lambda:seam('state',lambda raw:text)),
                   ('an extra command element',ready,lambda:seam('command',lambda raw:raw['command']+[text])))
            for why,answer,inject in cases:
                body=json.dumps(answer).encode()+b'\n'
                fake=FakeChildren(lambda args,body=body:(body,b'',0,{}) if args[:2]==['auth','check'] else FakeChildren.normal(args))
                rec=record.Recording('pi','1.6.1',self.d/'protocol',self.d/'failed');self.addCleanup(shutil.rmtree,rec.dir,True)
                with self.subTest(why,text=n),patch.object(record,'run',fake),(inject() if inject else contextlib.nullcontext()):
                    try:got,said=self.launch().prepare(rec),''
                    except record.PiProbeError as exc:got,said=None,str(exc)
                    staged=b''.join(f.read_bytes() for f in sorted(rec.dir.rglob('*')) if f.is_file())
                    self.assertEqual(identity_markers(staged),[],f'{why}: the value persists in the staging directory')
                    self.assertEqual(identity_markers((said+json.dumps(rec.problems)).encode()),[],f'{why}: the value is printed')
                    self.assertFalse((rec.dir/'auth-status.json').exists(),why)
                    if why=='result.status':self.assertIsNone(got)
                    else:self.assertEqual((got,rec.auth,'auth' in rec.problems),(False,'BLOCKED_AUTH',True))
        # The whole run: no turn, BLOCKED_AUTH, nothing published, the text in no file under this test's directory (the
        # staging moved to the failed root included) and not in the run's message.
        root=self.d/'whole-run';root.mkdir();started=[]
        body=json.dumps(ready|{'provider':SYNTHETIC_LOGIN}).encode()+b'\n'
        fake=FakeChildren(lambda args:(body,b'',0,{}) if args[:2]==['auth','check'] else FakeChildren.normal(args))
        with patch.object(record,'run',fake),patch.object(record,'REPO',self.d),\
             patch.dict(record.CASES,{('pi','rpc-read-file-success'):lambda rec,launch:started.append('turn')}):
            try:record.record_cases('pi',['rpc-read-file-success'],root);said=''
            except record.RecordingFailed as exc:said=str(exc)
        kept=b''.join(f.read_bytes() for f in sorted(self.d.rglob('*')) if f.is_file())
        self.assertEqual(identity_markers(kept),[],'the value persists under the test directory')
        self.assertEqual(identity_markers(said.encode()),[],'the value is printed')
        self.assertIn('BLOCKED_AUTH',said);self.assertEqual(started,[]);self.assertFalse((root/'pi/1.6.1').exists())

class LegacyPi(unittest.TestCase):
    """T11S1B-102: the legacy pi cases still started pi through the user's launcher; they refuse before starting anything."""
    def test_t11s1b_102_legacy_pi_refuses_before_starting_anything(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);d=Path(t.name)
        started=AssertionError('a pi child was started')
        with patch.object(record,'Proc',side_effect=started),patch.object(record,'run',side_effect=started):
            for what,call in (('version',record.INSTALLED_VERSION['pi']),('binaries',lambda:record.binaries('pi')),('cases',lambda:record.pi(None))):
                with self.subTest(what),self.assertRaisesRegex(record.LegacyPiRefused,'CR049-104'):call()
            with patch.object(record,'REPO',d),self.assertRaises(record.RecordingFailed) as cm:record.record('pi',d/'protocol')
        self.assertIn('--cases rpc-read-file-success',str(cm.exception));self.assertIn('nothing staged yet',str(cm.exception))
        self.assertFalse((d/'protocol/pi').exists())

class CommittedAdditions(unittest.TestCase):
    """M4-T11 S2-b5: the committed versions extended with --add-cases, each block held to the version it extends: the
    same snapshot, implementation and help, its cases listed after the earlier ones, valid and recorded in its run."""
    P=ROOT/'tests/fixtures/protocol'
    WANT={'claude/2.1.346':['thinking-background-success'],'pi/1.10.0':['rpc-tool-details-success']}
    def failures(self,version,prov,block)->list[str]:
        import hashlib
        out,d,agent=[],self.P/version,version.split('/')[0]
        def expect(ok,why):
            if not ok:out.append(why)
        expect(block['identity_before']==block['identity_after']==prov['identity_before'],'identity')
        expect(block['identity_before'].get('agent_snapshot')==prov['agent_snapshot'],'agent_snapshot')
        expect(block['help_files']==prov['help_files'] and all(h['sha256_before']==h['sha256_after']==hashlib.sha256((d/n).read_bytes()).hexdigest() for n,h in block['help_files'].items()),'help')
        expect(prov['recorded_at']<block['recording_started_at']<block['recorded_at'],'times')
        expect(block['selection']=='--add-cases '+','.join(block['recorded_cases']) and block['auth'].startswith('AUTHENTICATED'),'selection or auth')
        for case in block['recorded_cases']:
            m=json.loads((d/case/'meta.json').read_text());fs=record.frames((d/case/'stdout.jsonl').read_bytes())
            sent=record.sent_messages((d/case/'stdin.txt').read_bytes()) if agent=='pi' else []
            expect(m['valid'] is True and record.VALIDATORS[(agent,case)](fs,m['exit_code'],m,sent,{})==[],f'{case} is not valid')
            expect(block['recording_started_at']<m['recorded_at']<block['recorded_at'] and m['observed'].items()<=block['observed'][case].items(),f'{case} is not of this run')
        for n,c in enumerate(block['launch'].get('children') or []):
            expect(record.pi_isolation_problems(c,1000,list(c['mounts']),1000)==[] and len(c['mounts'])==3,f'child {n}')
        expect(('children' in block['launch'])==(agent=='pi'),'children')
        return out
    def committed(self)->dict[str,dict]:
        return {'/'.join(f.parts[-3:-1]):p for f in sorted(self.P.glob('*/*/provenance.json')) if 'additions' in (p:=json.loads(f.read_text()))}
    def test_s2b5_the_committed_additions_hold_together(self):
        got=self.committed();self.assertEqual({v:[b['recorded_cases'] for b in p['additions']] for v,p in got.items()},{v:[c] for v,c in self.WANT.items()})
        for version,prov in got.items():
            block=prov['additions'][0]
            with self.subTest(version):
                self.assertEqual(self.failures(version,prov,block),[])
                self.assertEqual(prov['recorded_cases'][-len(block['recorded_cases']):],block['recorded_cases'])
            for why,change in (('another implementation',lambda b:b['identity_after'].update(implementation_sha256='0'*64)),
                               ('another snapshot',lambda b:[b[k]['agent_snapshot'].update(closure_sha256='0'*64) for k in ('identity_before','identity_after')]),
                               ('another help',lambda b:[h.update(sha256_after='0'*64) for h in b['help_files'].values()]),
                               ('an earlier run',lambda b:b.update(recording_started_at='2026-01-01T00:00:00+00:00')),
                               ('another case\'s observation',lambda b:b['observed'].update({c:{} for c in b['recorded_cases']}))):
                with self.subTest(version,mutant=why):
                    b=copy.deepcopy(block);change(b);self.assertTrue(self.failures(version,prov,b))
    def test_s2b5_the_recorded_kinds_are_in_the_registry(self):
        keys={e['key']:e['sources'] for e in json.loads((self.P/'claude/2.1.346/known-frames.json').read_text())['frames']}
        for kind in record.BACKGROUND_KINDS:self.assertIn('recorded',keys.get(f'system/{kind}',[]),kind)

# M4-T11 S2-b5 fix 2 (S2B5-R-101): synthetic identity values a login status could print. None may reach a persisted
# auth-status record (auth-status.json, a provenance block's auth_status, compat-manifest.json).
SYNTHETIC_EMAIL='hoh-s2b5f2-synthetic@example.invalid'
SYNTHETIC_HINT='acct-hoh-s2b5f2-synthetic-hint'
SYNTHETIC_LOGIN=f'Logged in using ChatGPT as {SYNTHETIC_EMAIL} (workspace hoh-s2b5f2-synthetic-org)'

def identity_markers(raw:bytes)->list[str]:
    """Which synthetic identity markers `raw` carries."""
    return [m for m in ('hoh-s2b5f2-synthetic','@example.invalid') if m.encode() in raw]

def sha_of(text:str)->str:return hashlib.sha256(text.encode('utf-8')).hexdigest()

# M4-T11 S2-b5 fix 2b (S2B5-R-200): a record as each producer writes it, and the synthetic texts (an e-mail, a free-text
# login line) a value could carry instead of what its source gives.
S2B5F2B_CODEX={'checked_at':'2026-12-18T00:00:00+00:00','command':['codex','login','status'],'exit_code':0,'output':'Logged in using ChatGPT',
               'state':'AUTHENTICATED'}
S2B5F2B_PI={'checked_at':'2026-12-18T00:00:00+00:00','command':['pi','auth','check','--provider','prov','--json','--no-refresh'],'exit_code':0,
            'result':{'status':'ready','provider':'prov','authType':'api_key'},'state':'AUTHENTICATED (api_key, read-only check)'}
S2B5F2B_TEXTS=(SYNTHETIC_EMAIL,SYNTHETIC_LOGIN)

def s2b5f2b_unchecked()->list[tuple[str,dict]]:
    """(why, record): each synthetic text in pi's provider, in state, in checked_at and as an extra command element, and
    each family's member in the other family's record."""
    pi,codex,out=S2B5F2B_PI,S2B5F2B_CODEX,[]
    for n,text in enumerate(S2B5F2B_TEXTS):
        out+=[(f'text {n} in result.provider',pi|{'result':pi['result']|{'provider':text}}),(f'text {n} in the codex state',codex|{'state':text}),
              (f'text {n} in the pi state',pi|{'state':text}),(f'text {n} in checked_at',pi|{'checked_at':text}),
              (f'text {n} as an extra codex command element',codex|{'command':codex['command']+[text]}),
              (f'text {n} as an extra pi command element',pi|{'command':pi['command']+[text]})]
    return out+[('a codex record carrying a pi result',codex|{'result':pi['result']}),('a pi record carrying a codex output',pi|{'output':codex['output']})]

class AuthStatusAllowlist(unittest.TestCase):
    """S2B5-R-101: one allowlist primitive (record.auth_status_record) builds every persisted auth-status record:
    checked_at, command, exit_code, state; pi's result only status/authType/provider; codex's output only when it is a
    reviewed fixed text, else its sha256 and UTF-8 byte length. Synthetic values only; nothing real runs."""
    def setUp(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);self.d=Path(t.name)
        self.addCleanup(lambda:[shutil.rmtree(record.TEMP_DIRS.pop(),ignore_errors=True) for _ in list(record.TEMP_DIRS)])
    def test_s2b5_fix2_101_the_allowlist_keeps_only_the_reviewed_members(self):
        at='2026-12-18T00:00:00+00:00';codex=['codex','login','status'];pi=['pi','auth','check','--provider','prov','--json','--no-refresh']
        cases=[  # (why, raw, the record by hand)
            ('a free-text login line',{'checked_at':at,'command':codex,'exit_code':0,'output':SYNTHETIC_LOGIN,'state':'AUTHENTICATED','account':SYNTHETIC_EMAIL},
             {'checked_at':at,'command':codex,'exit_code':0,'output_sha256':sha_of(SYNTHETIC_LOGIN),'output_bytes':len(SYNTHETIC_LOGIN.encode()),'state':'AUTHENTICATED'}),
            ('the reviewed fixed text',{'checked_at':at,'command':codex,'exit_code':0,'output':'Logged in using ChatGPT','state':'AUTHENTICATED'},
             {'checked_at':at,'command':codex,'exit_code':0,'output':'Logged in using ChatGPT','state':'AUTHENTICATED'}),
            ('a login failure',{'checked_at':at,'command':codex,'exit_code':1,'output':'Not logged in','state':'BLOCKED_AUTH','accountHint':SYNTHETIC_HINT},
             {'checked_at':at,'command':codex,'exit_code':1,'output_sha256':sha_of('Not logged in'),'output_bytes':13,'state':'BLOCKED_AUTH'}),
            ("pi's answer with identity members",{'checked_at':at,'command':pi,'exit_code':0,'accountHint':SYNTHETIC_HINT,'state':'AUTHENTICATED (api_key, read-only check)',
              'result':{'status':'ready','authType':'api_key','provider':'prov','accountHint':SYNTHETIC_HINT,'email':SYNTHETIC_EMAIL}},
             {'checked_at':at,'command':pi,'exit_code':0,'result':{'status':'ready','authType':'api_key','provider':'prov'},'state':'AUTHENTICATED (api_key, read-only check)'}),
            ("pi's not_ready answer",{'checked_at':at,'command':pi,'exit_code':1,'result':{'status':'not_ready','provider':'prov'},'state':'BLOCKED_AUTH'},
             {'checked_at':at,'command':pi,'exit_code':1,'result':{'status':'not_ready','provider':'prov'},'state':'BLOCKED_AUTH'}),
        ]
        for why,raw,want in cases:
            with self.subTest(why):
                got=record.auth_status_record(raw)
                self.assertEqual(json.dumps(got),json.dumps(want))  # members and their order
                self.assertEqual(identity_markers(json.dumps(got).encode()),[])
                self.assertEqual(json.dumps(record.auth_status_record(got)),json.dumps(got))  # a record it built maps to itself
        good=cases[0][1]
        for why,bad in (('a boolean exit code',good|{'exit_code':True}),('a command that is no list',good|{'command':'codex login status'}),
                        ('a state that is no string',good|{'state':{'account':SYNTHETIC_EMAIL}}),('a result that is no object',cases[3][1]|{'result':[SYNTHETIC_EMAIL]}),
                        ('a digest that is no digest',{k:v for k,v in cases[0][2].items()}|{'output_sha256':SYNTHETIC_HINT}),
                        ('no checked_at',{k:v for k,v in good.items() if k!='checked_at'})):
            with self.subTest(why),self.assertRaises(ValueError):record.auth_status_record(bad)
    def test_s2b5_fix2_101_the_codex_producers_persist_no_identity(self):
        # The legacy codex path (record.codex) and the --cases path (CodexLaunch.prepare), each with a login status that
        # prints a free-text line naming a synthetic account on stdout and an account hint on stderr.
        class Stop(Exception):pass
        printed=SYNTHETIC_LOGIN+'\n'+f'account hint {SYNTHETIC_HINT}'
        def run(argv,stdin,cwd,timeout=300,env=None,descendant_grace=5):
            args=argv[1:]
            if args[:2]==['app-server','generate-json-schema']:return b'',b'',0,record.Stopped('exited')
            if args==['login','status']:return (SYNTHETIC_LOGIN+'\n').encode(),f'account hint {SYNTHETIC_HINT}\n'.encode(),0,record.Stopped('exited')
            if '--help' in args:return b'usage\n',b'',0,record.Stopped('exited')
            raise Stop(argv)  # the first turn: the auth state is written before it
        # Two roots: a Recording recovers every unfinished one in its parent (record.recover), so a shared one loses the first.
        legacy=record.Recording('codex','0.0.0',self.d/'legacy',self.d/'failed');self.addCleanup(shutil.rmtree,legacy.dir,True)
        with patch.object(record,'run',run),self.assertRaises(Stop):record.codex(legacy)
        launch=record.Recording('codex','0.0.1',self.d/'launch',self.d/'failed');self.addCleanup(shutil.rmtree,launch.dir,True)
        with patch.object(record,'run',run),patch.object(record,'SNAPSHOT',None):self.assertTrue(record.CodexLaunch().prepare(launch))
        for name,rec in (('legacy codex()',legacy),('CodexLaunch.prepare',launch)):
            with self.subTest(name):
                raw=(rec.dir/'auth-status.json').read_bytes();state=json.loads(raw)
                self.assertEqual(identity_markers(raw),[])
                self.assertEqual(list(state),['checked_at','command','exit_code','output_sha256','output_bytes','state'])
                self.assertEqual((state['command'],state['exit_code'],state['output_sha256'],state['output_bytes'],state['state']),
                                 (['codex','login','status'],0,sha_of(printed),len(printed.encode()),'AUTHENTICATED'))
    def test_s2b5_fix2b_200_every_value_is_checked_against_its_source(self):
        # S2B5-R-200: the primitive keeps a value only when it is what its source gives: checked_at in now()'s form, a
        # command record.py builds, record.py's own states for that agent, pi's documented statuses, the reviewed authType
        # and the command's --provider; no family's member in the other's record. Anything else is refused with a
        # ValueError that names the member, never its value.
        pi,codex=S2B5F2B_PI,S2B5F2B_CODEX
        accepted=(('codex',codex),('codex blocked',codex|{'exit_code':1,'state':'BLOCKED_AUTH'}),('pi',pi),
                  ('pi not_ready without authType',pi|{'exit_code':1,'result':{'status':'not_ready','provider':'prov'},'state':'BLOCKED_AUTH'}),
                  ('pi invalid',pi|{'exit_code':2,'result':pi['result']|{'status':'invalid'},'state':'BLOCKED_AUTH'}),
                  ("now()'s form with microseconds",pi|{'checked_at':'2026-12-18T22:43:06.123456+00:00'}),('now() itself',codex|{'checked_at':record.now()}))
        for why,raw in accepted:
            with self.subTest(accepted=why):self.assertEqual(json.dumps(record.auth_status_record(raw)),json.dumps(raw))
        refused=s2b5f2b_unchecked()+[
            ('an undocumented status',pi|{'result':pi['result']|{'status':'unknown'}}),('another authType',pi|{'result':pi['result']|{'authType':'oauth'}}),
            ("another provider than the command's",pi|{'result':pi['result']|{'provider':'other'}}),
            ('a pi result without provider',pi|{'result':{'status':'ready','authType':'api_key'}}),('a pi record without result',{k:v for k,v in pi.items() if k!='result'}),
            ('a pi state in a codex record',codex|{'state':pi['state']}),('a codex state in a pi record',pi|{'state':codex['state']}),
            ('a codex digest in a pi record',pi|{'output_sha256':'0'*64,'output_bytes':0}),('a shorter codex command',codex|{'command':['codex','login']}),
            ('a pi command without --no-refresh',pi|{'command':pi['command'][:-1]}),('checked_at with Z',pi|{'checked_at':'2026-12-18T00:00:00Z'}),
            ('checked_at without a zone',pi|{'checked_at':'2026-12-18T00:00:00'}),('checked_at in another zone',pi|{'checked_at':'2026-12-18T01:00:00+01:00'}),
            ('checked_at with a text after it',pi|{'checked_at':pi['checked_at']+' '+SYNTHETIC_EMAIL})]
        for why,raw in refused:
            with self.subTest(refused=why):
                try:record.auth_status_record(raw)
                except ValueError as exc:self.assertEqual(identity_markers(str(exc).encode()),[],why)
                else:self.fail(f'{why}: the value persists')

class CommittedAuthRecords(unittest.TestCase):
    """S2B5-R-101: the allowlist maps every committed auth record to itself: each auth-status.json byte for byte, each
    provenance block's auth_status member for member. Failure messages name paths and sha256 digests only, never a
    value of a committed record."""
    def test_s2b5_fix2_101_every_committed_auth_record_maps_to_itself(self):
        def digest(b:bytes)->str:return hashlib.sha256(b).hexdigest()
        files=sorted(FIXTURES.glob('*/*/auth-status.json'));self.assertTrue(files)
        changed=[]
        for f in files:
            raw=f.read_bytes();again=(json.dumps(record.auth_status_record(json.loads(raw)),indent=2)+'\n').encode()
            if again!=raw:changed.append(f'{f.relative_to(ROOT)}: {digest(raw)} -> {digest(again)}')
        blocks=0
        for f in sorted(FIXTURES.glob('**/provenance.json')):
            for n,block in enumerate(json.loads(f.read_text()).get('additions') or []):
                if 'auth_status' not in block:continue
                blocks+=1;before=json.dumps(block['auth_status']).encode();after=json.dumps(record.auth_status_record(block['auth_status'])).encode()
                if after!=before:changed.append(f'{f.relative_to(ROOT)} additions[{n}].auth_status: {digest(before)} -> {digest(after)}')
        self.assertGreater(blocks,0)
        self.assertEqual(changed,[])

class SnapshotInput(unittest.TestCase):
    """ADR-045 S2-b3: `record.py --cases ... --agent-snapshot <C'>` (or HOH_AGENT_SNAPSHOT) runs only the copies in a
    registered agent snapshot, resolved exactly as record_faults.py resolves them (one Snapshot class): verify OK first,
    else exit 69 with nothing started; claude and codex are <C'>/bin/<agent>, pi is <C'>/node/bin/node running the
    registered entry; every child gets PATH=<C'>/bin:<C'>/node/bin:/usr/bin:/bin and no argv or environment names the
    user's installation (launchers, nvm, ~/.pi/agent/bin or install). S1-b's auth handling and Pi isolation stay as they
    are. The C' is a stand-in made by tools/agent_snapshot.py from test_snapshot's stand-in installation; nothing real,
    no sudo and no namespace runs."""
    def setUp(self):
        t=tempfile.TemporaryDirectory(prefix='hoh-record-snap-test-',dir=scratch_parent());self.base=Path(t.name).resolve()
        self.addCleanup(lambda:(make_writable(self.base),t.cleanup()))
        self.standin=StandIn(self.base/'install');home=self.standin.home
        with patch.object(snapshot_tool,'TMP_ROOTS',()):
            made=snapshot_tool.make(self.base/'snaps',self.standin.environ,task='t11s2b3')
        self.c=Path(made['path']);self.path=f'{self.c}/bin:{self.c}/node/bin:/usr/bin:/bin'
        (self.standin.pi_agent/'settings.json').write_text(json.dumps({'defaultProvider':'prov','defaultModel':'mod','defaultThinkingLevel':'low'}))
        self.user_dirs=[str(home/'.local'),str(self.standin.nvm_bin.parent.parent),str(self.standin.pi_agent/'bin'),str(self.standin.pi_agent/'install')]
        for p in (patch.dict(record.ENV,{'PATH':self.standin.environ['PATH'],'HOME':str(home)}),patch.object(record,'SNAPSHOT',None),
                  patch.object(record,'pi_entry',side_effect=AssertionError('pi_entry reads ~/.pi/agent/install'))):
            p.start();self.addCleanup(p.stop)
        self.addCleanup(lambda:[shutil.rmtree(record.TEMP_DIRS.pop(),ignore_errors=True) for _ in list(record.TEMP_DIRS)])
    def modify(self):
        make_writable(self.c);(self.c/'bin/claude').chmod(0o755)
        with open(self.c/'bin/claude','a') as f:f.write('# changed\n')
    def use(self):
        s=record.Snapshot(self.c);record.use_snapshot(s);return s
    def fake_run(self,seen=None,lines=None):
        """Stands in for record.run: the copies' version lines, help, schema export and login status."""
        lines=lines or {'claude':b'2.1.333 (Claude Code)\n','codex':b'codex-cli 0.171.0\n'}
        def run(argv,stdin,cwd,timeout=300,env=None,descendant_grace=5):
            if seen is not None:seen.append((list(argv),dict(env or record.ENV)))  # Proc's own default: ENV
            args=argv[1:]
            if args==['--version']:return lines[Path(argv[0]).name],b'',0,record.Stopped('exited')
            if args[:2]==['app-server','generate-json-schema']:
                out=Path(args[args.index('--out')+1]);out.mkdir(parents=True)
                for name in ('ServerNotification.json','ServerRequest.json'):(out/name).write_text('{"oneOf": []}\n')
            if args==['login','status']:return b'Logged in\n',b'',0,record.Stopped('exited')
            return b'usage\n',b'',0,record.Stopped('exited')
        return run
    def assert_only_the_copies(self,seen):
        self.assertTrue(seen)
        for argv,env in seen:
            with self.subTest(argv=argv[:3]):
                self.assertEqual(env.get('PATH'),self.path)
                for d in self.user_dirs:
                    self.assertFalse([a for a in argv if d in str(a)],d)
                    self.assertFalse([k for k,v in env.items() if d in str(v)],d)
    def main(self,*argv):
        with patch.object(sys,'argv',['record.py',*argv]):return record.main()
    def test_s2b3_a_snapshot_that_does_not_verify_is_refused_before_anything_runs(self):
        started=AssertionError('something was started')
        with patch.object(record,'require_scopes',side_effect=started),patch.object(record,'record_cases',side_effect=started),\
             patch.object(record,'Proc',side_effect=started),patch.object(record,'run',side_effect=started),\
             patch.object(record,'write_manifest',side_effect=started),patch.dict(os.environ,{},clear=False):
            os.environ.pop('HOH_AGENT_SNAPSHOT',None)
            self.assertEqual(self.main('--agents','codex','--cases','exec-read-file-success','--agent-snapshot',
                                       str(self.base/'snaps/snap-20990101-000000000000')),69)
            with patch.dict(os.environ,{'HOH_AGENT_SNAPSHOT':str(self.base/'missing')}):
                self.assertEqual(self.main('--agents','codex','--cases','exec-read-file-success'),69)
            self.modify();self.assertEqual(snapshot_tool.verify(self.c)['result'],'MODIFIED')
            self.assertEqual(self.main('--agents','pi','--cases','rpc-read-file-success','--agent-snapshot',str(self.c)),69)
            with self.assertRaises(record.SnapshotRefused):record.Snapshot(self.c)
            # Only selected cases run on a snapshot: the legacy cases start the names on PATH.
            with self.assertRaises(SystemExit):self.main('--agents','claude','--agent-snapshot',str(self.c))
        self.assertIsNone(record.SNAPSHOT);self.assertEqual(record.ENV['PATH'],self.standin.environ['PATH'])
    def test_s2b3_each_agent_runs_only_its_registered_copy_with_the_snapshot_path(self):
        s=self.use();reg=json.loads((self.c/'snapshot.json').read_text())
        self.assertEqual((record.SNAPSHOT,record.ENV['PATH']),(s,self.path))
        seen=[]
        class Stop(Exception):pass
        class Proc:
            def __init__(self,argv,cwd,env=None):seen.append((list(argv),dict(env or record.ENV)));raise Stop()
        rec=record.Recording('codex','0.171.0',self.base/'protocol',self.base/'failed');self.addCleanup(shutil.rmtree,rec.dir,True)
        with patch.object(record,'run',self.fake_run(seen)),patch.object(record,'Proc',Proc):
            for cls,agent in ((record.ClaudeLaunch,'claude'),(record.CodexLaunch,'codex')):
                launch=cls();n=len(seen)
                self.assertEqual(launch.argv(['--help'])[0],str(self.c/reg['agents'][agent]['launcher_relpath']))
                launch.version();launch.help_hashes(None)
                self.assertTrue(all(argv[0]==str(self.c/f'bin/{agent}') for argv,_ in seen[n:]),seen[n:])
            crec=record.Recording('claude','2.1.333',self.base/'protocol',self.base/'failed');self.addCleanup(shutil.rmtree,crec.dir,True)
            record.claude_read_file(crec,record.ClaudeLaunch())
            self.assertEqual(seen[-1][0][:2],[str(self.c/'bin/claude'),'-p'])
            self.assertEqual((seen[-1][1]['DISABLE_AUTOUPDATER'],seen[-1][1]['DISABLE_UPDATES']),('1','1'))
            codex=record.CodexLaunch()
            self.assertTrue(codex.prepare(rec))
            record.codex_exec_read_file(rec,codex)
            self.assertEqual(seen[-1][0][:2],[str(self.c/'bin/codex'),'exec'])
            with self.assertRaises(Stop):record.codex_app_read_file(rec,codex)
            self.assertEqual(seen[-1][0],[str(self.c/'bin/codex'),'app-server'])
        self.assertEqual(json.loads((rec.dir/'exec-read-file-success/meta.json').read_text())['argv'][0],str(self.c/'bin/codex'))
        self.assert_only_the_copies(seen)
        # Pi: the registered entry under the snapshot's node, never resolved through the user's launcher; the user's
        # agent dir (settings, the auth.json bound read-only) is Pi's own default, $HOME/.pi/agent, as in S1-b.
        fake=FakeChildren()
        with patch.object(record,'run',fake):
            pi=record.PiLaunch();self.assertEqual(pi.version(),'1.6.1');pi.help_hashes(None)
        self.assertEqual((pi.iso.entry,pi.iso.node),(s.implementation('pi'),str(self.c/'node/bin/node')))
        self.assertEqual((pi.iso.auth_source,pi.iso.pi_home),(self.standin.pi_agent/'auth.json',self.standin.home/'.pi'))
        self.assertEqual(pi.flags(),['--provider','prov','--model','mod','--thinking','low'])
        argv=pi.argv(['--mode','rpc'])
        self.assertEqual(argv[-4:],[str(self.c/'node/bin/node'),str(s.implementation('pi')),'--mode','rpc'])
        self.assertEqual(pi.iso.env['PATH'],self.path)
        self.assert_only_the_copies([(argv,pi.iso.env)])
        self.assertEqual(fake.calls,[['--version'],['--help']])
    def test_s2b3_version_and_identity_are_the_snapshot_s(self):
        s=self.use();reg=json.loads((self.c/'snapshot.json').read_text())
        lines={'claude':b'2.1.333 (Claude Code)\n','codex':b'codex-cli 0.171.0\n'}
        with patch.object(record,'run',self.fake_run(lines=lines)):
            self.assertEqual(record.ClaudeLaunch().version(),'2.1.333');self.assertEqual(record.CodexLaunch().version(),'0.171.0')
            lines['claude']=b'2.1.334 (Claude Code)\n'
            with self.assertRaises(record.RecordingFailed):record.ClaudeLaunch().version()
        binding={k:s.verified[k] for k in ('path','snapshot_id','closure_sha256','snapshot_json_sha256')}
        for agent in ('claude','codex'):
            ident=record.LAUNCHES[agent]().identity()
            self.assertEqual(ident['agent_snapshot'],binding)
            for k in ('launcher_relpath','launcher_sha256','implementation_relpath','implementation_sha256'):
                self.assertEqual(ident[k],reg['agents'][agent][k],(agent,k))
            self.assertEqual(ident['node_sha256'],reg['node']['sha256'])
        self.assertEqual(record.ClaudeLaunch().identity()['entry_path'],str(self.c/'bin/claude'))  # known-frames reads its literals
        with patch.object(record,'run',FakeChildren()):pi=record.PiLaunch().identity()
        self.assertEqual(pi['agent_snapshot'],binding);self.assertEqual(pi['implementation_sha256'],reg['agents']['pi']['implementation_sha256'])
        self.assertEqual(Path(pi['package_path']),s.implementation('pi').parents[2])
    def test_s2b3_a_recording_binds_the_snapshot_and_fails_when_it_changes(self):
        s=self.use();root=self.base/'protocol';root.mkdir()
        with patch.object(record,'run',self.fake_run()),patch.object(record,'REPO',self.base),\
             patch.dict(record.CASES,{('codex','exec-read-file-success'):lambda rec,launch:{}}):
            final=record.record_cases('codex',['exec-read-file-success'],root)
        prov=json.loads((final/'provenance.json').read_text())
        self.assertEqual(final,root/'codex/0.171.0')
        self.assertEqual(prov['agent_snapshot'],{k:s.verified[k] for k in ('path','snapshot_id','closure_sha256','snapshot_json_sha256')})
        self.assertEqual(prov['identity_before'],prov['identity_after']);self.assertEqual(prov['help_argv'],[str(self.c/'bin/codex'),'exec','--help'])
        self.assertIn('snapshot',json.dumps(prov['launch']))
        def changing(rec,launch):
            self.modify();return {}
        with patch.object(record,'run',self.fake_run()),patch.object(record,'REPO',self.base),\
             patch.dict(record.CASES,{('codex','exec-read-file-success'):changing}),self.assertRaises(record.RecordingFailed) as cm:
            record.record_cases('codex',['exec-read-file-success'],self.base/'protocol2')
        self.assertIn('changed',str(cm.exception));self.assertFalse((self.base/'protocol2/codex/0.171.0').exists())

    # S2B2-FIX1-2 (S2-b3 fix round 1): the recorder holds the snapshot's use lock, LOCK_SH on <root>/.locks/<id>.lock --
    # agent_snapshot's own (_use_lock, the realpath of the snapshot's parent) -- from before the pre-verify until after
    # the last post-verify; a concurrent delete is refused meanwhile, and a snapshot a delete holds is refused at once.
    def lock(self):
        return self.c.parent/'.locks'/f'{self.c.name}.lock'
    def test_s2b3_fix1_the_recorder_holds_the_use_lock_from_the_pre_verify_to_the_post_verify(self):
        seen=[];real=snapshot_tool.verify_registration;deleted=[];checked=[]
        def watched(path):
            seen.append(lock_state(self.lock()));r=real(path);seen.append(lock_state(self.lock()));return r
        def cases(agent,chosen,root):
            deleted.append(snapshot_tool.delete(self.c,self.c.parent));record.SNAPSHOT.check();checked.append(agent);return root/agent
        with patch.object(snapshot_tool,'verify_registration',side_effect=watched),patch.object(record,'require_scopes'),\
             patch.object(record,'record_cases',side_effect=cases),patch.object(record,'write_manifest'):
            self.assertEqual(self.main('--agents','codex,pi','--cases','exec-read-file-success,rpc-read-file-success',
                                       '--agent-snapshot',str(self.c)),0)
        self.assertEqual(checked,['codex','pi'])
        self.assertGreaterEqual(len(seen),6);self.assertEqual(set(seen),{'held'},seen)  # the pre-verify and both post-verifies
        self.assertEqual([(d['status'],'in use' in d['reason']) for d in deleted],[('REFUSED',True)]*2,deleted)
        self.assertEqual(lock_state(self.lock()),'free');self.assertEqual(snapshot_tool.verify(self.c)['result'],'OK')
    def test_s2b3_fix1_a_snapshot_a_delete_holds_is_refused_at_once(self):
        fd=os.open(self.lock(),os.O_RDONLY|os.O_CREAT|os.O_CLOEXEC,0o644);self.addCleanup(os.close,fd)
        fcntl.flock(fd,fcntl.LOCK_EX)
        started=AssertionError('something was started')
        with patch.object(record,'require_scopes',side_effect=started),patch.object(record,'record_cases',side_effect=started),\
             patch.object(record,'write_manifest',side_effect=started):
            t0=time.monotonic()
            self.assertEqual(self.main('--agents','codex','--cases','exec-read-file-success','--agent-snapshot',str(self.c)),69)
            self.assertLess(time.monotonic()-t0,5)
        with self.assertRaises(record.SnapshotRefused) as cm:record.Snapshot(self.c)
        self.assertIn('lock',str(cm.exception))
        self.assertIsNone(record.SNAPSHOT)
    def test_s2b3_fix1_a_path_through_a_linked_directory_and_dotdot_locks_the_real_root(self):
        # agent_snapshot's realpath root (S2B2-R-300): <other>/link/../snap-<id> with link -> <root>/sub locks <root>'s
        # lock, never <other>/.locks; the verified snapshot is the root's child.
        other=self.base/'other';(other/'.locks').mkdir(parents=True);(self.c.parent/'sub').mkdir()
        os.symlink(self.c.parent/'sub',other/'link')
        s=record.Snapshot(other/'link'/'..'/self.c.name);self.addCleanup(s.close)
        self.assertEqual(s.path,self.c);self.assertEqual(lock_state(self.lock()),'held')
        self.assertEqual(snapshot_tool.delete(self.c,self.c.parent)['status'],'REFUSED');self.assertEqual(os.listdir(other/'.locks'),[])
        s.close();self.assertEqual(lock_state(self.lock()),'free')
        with self.assertRaises(record.SnapshotRefused):s.check()  # a post-verify needs the lock still held
    # S2B3-R-302: while a Snapshot holds the use lock, a child the recorder starts (record.Proc, its own scope) and that
    # child's descendants have no descriptor on the lock file: a member holding it would keep the snapshot "in use" for
    # as long as it lives, and after a SIGKILLed recorder the lock would outlive the run.
    @needs_scopes
    def test_s2b3_fix2_302_no_member_of_a_child_s_scope_has_the_use_lock_open(self):
        s=record.Snapshot(self.c);self.addCleanup(s.close);lock=os.path.realpath(self.lock())
        def holders(pids:list[int])->list[tuple[int,str]]:
            out=[]
            for pid in pids:
                try:fds=os.listdir(f'/proc/{pid}/fd')
                except OSError:continue
                for fd in fds:
                    try:target=os.readlink(f'/proc/{pid}/fd/{fd}')
                    except OSError:continue
                    if target==lock:out.append((pid,fd))
            return out
        self.assertEqual(lock_state(self.lock()),'held');self.assertTrue(holders([os.getpid()]),'this process holds no descriptor on the lock')
        self.addCleanup(record.stop_all)
        p=record.Proc(['sh','-c','sleep 30 & sleep 30 & wait'],self.base,dict(os.environ))  # the child and two descendants
        deadline=time.monotonic()+10
        while len(record.members(p.cgroup))<3 and time.monotonic()<deadline:time.sleep(0.02)
        scope=record.members(p.cgroup)
        self.assertGreaterEqual(len(scope),3,scope);self.assertIn(p.p.pid,scope)
        self.assertEqual(holders(scope),[],scope)
        p.terminate();self.assertEqual(lock_state(self.lock()),'held')
    # S2B3-R-304: the real chain -- record.main, its Snapshot, record_selected, record_cases and record.run's scoped
    # children -- records one case of a stand-in claude in a snapshot of its own. The stand-in tries the use lock at every
    # start (LOCK_EX|LOCK_NB, as lock_state does) and writes what it met: each start of the recording (version, help, the
    # case, help and version again) meets the lock held, and it is free once main has returned. Nothing is patched but
    # the protocol root (record.HERE) and the failed-recording root (under record.REPO): every path is this test's own.
    R304_CLAUDE=r'''# DISABLE_AUTOUPDATER DISABLE_UPDATES
import fcntl,json,os,re,sys
a=sys.argv[1:]
if os.path.exists(PROBE):
    with open(PROBE) as f:probe=json.load(f)
    fd=os.open(probe['lock'],os.O_RDONLY|os.O_CREAT|os.O_CLOEXEC,0o644)
    try:
        try:fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);met='free'
        except BlockingIOError:met='held'
    finally:os.close(fd)
    with open(probe['out'],'a') as f:f.write(json.dumps({'args':a,'lock':met})+'\n')
if a==['--version']:print('2.1.333 (Claude Code)');sys.exit(0)
if a==['--help']:print('Usage: claude --output-format --verbose --dangerously-skip-permissions');sys.exit(0)
if a[:1]!=['-p']:sys.exit(9)
name=re.search(r'read the file (\S+) in the current directory',sys.stdin.read()).group(1)
with open(name) as f:content=f.read().strip()
def say(frame):print(json.dumps(frame),flush=True)
say({'type':'system','subtype':'init','session_id':'r304','model':'stand-in'})
say({'type':'assistant','message':{'content':[{'type':'tool_use','id':'r','name':'Read','input':{'file_path':os.path.abspath(name)}}]}})
say({'type':'user','message':{'content':[{'type':'tool_result','tool_use_id':'r','content':content}]}})
say({'type':'assistant','message':{'content':[{'type':'text','text':content}]}})
say({'type':'result','subtype':'success','is_error':False,'result':content})
'''
    @needs_scopes
    def test_s2b3_r304_every_cli_start_of_a_real_recording_meets_the_use_lock_held(self):
        base=self.base/'r304';standin=StandIn(base/'install');probe=base/'probe.json';starts=base/'starts.jsonl'
        standin.claude_bin.write_text(f'#!{sys.executable}\nPROBE={str(probe)!r}\n'+self.R304_CLAUDE)
        with patch.object(snapshot_tool,'TMP_ROOTS',()):
            c=Path(snapshot_tool.make(base/'snaps',standin.environ,task='t11s2b3r304')['path'])
        lock=c.parent/'.locks'/f'{c.name}.lock';root=base/'protocol';root.mkdir()
        probe.write_text(json.dumps({'lock':str(lock),'out':str(starts)}))  # make ran the stand-in before: not observed
        out,err=io.StringIO(),io.StringIO()
        with patch.object(record,'HERE',root),patch.object(record,'REPO',base),contextlib.redirect_stdout(out),\
             contextlib.redirect_stderr(err):
            rc=record.main(['--agents','claude','--cases','read-file-success','--agent-snapshot',str(c)])
        self.assertEqual(rc,0,err.getvalue()[-2000:])
        met=[(s['args'][:1],s['lock']) for s in map(json.loads,starts.read_text().splitlines())]
        self.assertEqual(met,[(['--version'],'held'),(['--help'],'held'),(['-p'],'held'),(['--help'],'held'),(['--version'],'held')])
        self.assertTrue(json.loads((root/'claude/2.1.333/read-file-success/meta.json').read_text())['valid'])
        self.assertEqual(lock_state(lock),'free');self.assertFalse(record.SNAPSHOT.locked)
    # M4-T11 S2-b5 (DC-LIVESHAPE L1): --add-cases records new case directories into a version directory recorded from the
    # same snapshot and extends its provenance; nothing already recorded changes, and what it cannot extend it refuses
    # before a child is started.
    FIRST,ADDED='exec-read-file-success','app-server-read-file-success'
    def saved(self,case,valid=True,after=lambda:None):
        def run(rec,launch):
            d=rec.dir/case;d.mkdir();(d/'stdout.jsonl').write_text(json.dumps({'method':f'hoh/{case}'})+'\n')
            (d/'meta.json').write_text(json.dumps({'valid':valid}))
            if not valid:rec.problems[case]=['invalid']
            after();return {'seen':case}
        return run
    def recorded(self)->Path:
        """root/codex/0.171.0 recorded with --cases: FIRST only."""
        self.use();root=self.base/'protocol';root.mkdir()
        with patch.object(record,'run',self.fake_run()),patch.object(record,'REPO',self.base),patch.dict(record.CASES,{('codex',self.FIRST):self.saved(self.FIRST)}):
            return record.record_cases('codex',[self.FIRST],root)
    def add(self,final:Path,case=None,run=None,fake=None):
        case=case or self.ADDED
        with patch.object(record,'run',fake or self.fake_run()),patch.object(record,'REPO',self.base),patch.dict(record.CASES,{('codex',case):run or self.saved(case)}):
            return record.record_cases('codex',[case],final.parents[1],add=True)
    @staticmethod
    def tree(d:Path)->dict[str,bytes]:
        return {str(f.relative_to(d)):f.read_bytes() for f in sorted(d.rglob('*')) if f.is_file()}
    def test_s2b5_an_added_case_extends_the_version_and_rewrites_nothing_recorded(self):
        final=self.recorded();old=self.tree(final);prov=json.loads(old['provenance.json'])
        self.assertEqual(self.add(final),final)
        new=self.tree(final);self.assertEqual([p.name for p in final.parent.iterdir()],['0.171.0'])
        self.assertEqual({k for k in old if new.get(k)!=old[k]},{'provenance.json','known-frames.json'})
        self.assertEqual(set(new)-set(old),{f'{self.ADDED}/stdout.jsonl',f'{self.ADDED}/meta.json'})
        got=json.loads(new['provenance.json'])
        self.assertEqual({k:v for k,v in got.items() if k not in ('recorded_cases','additions')},{k:v for k,v in prov.items() if k!='recorded_cases'})
        self.assertEqual(got['recorded_cases'],[self.FIRST,self.ADDED]);self.assertEqual(len(got['additions']),1)
        block=got['additions'][0]
        self.assertEqual((block['recorded_cases'],block['selection'],block['observed']),([self.ADDED],f'--add-cases {self.ADDED}',{self.ADDED:{'seen':self.ADDED}}))
        self.assertEqual(block['identity_before'],prov['identity_before']);self.assertEqual(block['identity_after'],block['identity_before'])
        self.assertEqual(block['help_files'],prov['help_files']);self.assertEqual(block['auth'],'AUTHENTICATED');self.assertIn('launch',block)
        self.assertEqual(block['auth_status']['state'],'AUTHENTICATED')  # this run's check; the file keeps the first run's
        self.assertLessEqual(prov['recorded_at'],block['recording_started_at'])
        def keys(raw:bytes)->dict:return {k['key']:set(k['sources']) for k in json.loads(raw)['app_server']['notifications']}
        before,after=keys(old['known-frames.json']),keys(new['known-frames.json'])
        self.assertEqual(after,before|{f'hoh/{self.ADDED}':{'recorded'}})
        record.write_manifest(final.parents[1])
        entry=json.loads((final.parents[1]/'compat-manifest.json').read_text())['agents']['codex']['0.171.0']
        self.assertEqual(sorted(entry['cases']),sorted([self.FIRST,self.ADDED]))
    def test_s2b5_what_add_cases_cannot_extend_is_refused_before_anything_starts(self):
        final=self.recorded();root=final.parents[1];old=self.tree(final);prov=json.loads(old['provenance.json']);started=AssertionError('something was started')
        def refused(why,needle,case=self.ADDED,snapshot=True):
            with self.subTest(why),patch.object(record,'run',side_effect=started),patch.object(record,'Proc',side_effect=started),patch.object(record,'REPO',self.base),\
                 patch.object(record,'SNAPSHOT',record.SNAPSHOT if snapshot else None):
                with self.assertRaises(record.RecordingFailed) as cm:record.record_cases('codex',[case],root,add=True)
                self.assertIn(needle,str(cm.exception));self.assertNotIn('something was started',str(cm.exception))
            self.assertEqual([p.name for p in final.parent.iterdir()],[final.name] if final.exists() else [])
        refused('an existing case','already',case=self.FIRST)
        refused('no agent snapshot','agent snapshot',snapshot=False)
        (final/self.ADDED).mkdir();refused('an unlisted directory of that name','already');(final/self.ADDED).rmdir()
        def with_prov(p):(final/'provenance.json').write_text(p if isinstance(p,str) else json.dumps(p))
        for field in ('snapshot_id','closure_sha256','snapshot_json_sha256'):
            with_prov(prov|{'agent_snapshot':prov['agent_snapshot']|{field:'0'*64}});refused(f'another {field}',field)
        with_prov({k:v for k,v in prov.items() if k!='agent_snapshot'});refused('a provenance that binds no snapshot','snapshot_id')
        with_prov(prov|{'identity_before':prov['identity_before']|{'launcher_sha256':'0'*64}});refused('another launcher','launcher_sha256')
        with_prov(prov|{'recorded_cases':[self.FIRST,self.ADDED]});refused('a listed case without its directory','already')
        with_prov('{');refused('an unreadable provenance','provenance.json')
        (final/'provenance.json').unlink();refused('no provenance','provenance.json')
        (final/'provenance.json').write_bytes(old['provenance.json']);self.assertEqual(self.tree(final),old)
        shutil.rmtree(final);refused('no version directory','--cases')
    def test_s2b5_a_failed_add_leaves_the_published_version_as_it_was(self):
        final=self.recorded();old=self.tree(final);plain=self.fake_run()
        def other_help(argv,stdin,cwd,timeout=300,env=None,descendant_grace=5):
            out=plain(argv,stdin,cwd,timeout,env,descendant_grace);return (b'another usage\n',*out[1:]) if '--help' in argv else out
        def no_turn(rec,launch):raise AssertionError('a turn was started')
        for why,needle,args in (('an invalid case','invalid',{'run':self.saved(self.ADDED,valid=False)}),('another help','help',{'run':no_turn,'fake':other_help})):
            with self.subTest(why):
                with self.assertRaises(record.RecordingFailed) as cm:self.add(final,**args)
                self.assertIn(needle,str(cm.exception));self.assertNotIn('a turn was started',str(cm.exception));self.assertEqual(self.tree(final),old)
                self.assertEqual([p.name for p in final.parent.iterdir()],['0.171.0'])
        # The published directory changed while the case ran: what was read at the start is not what would be replaced.
        for name in (f'{self.FIRST}/stdout.jsonl','provenance.json','known-frames.json','a-new-file'):
            with self.subTest(changed_meanwhile=name):
                with self.assertRaises(record.RecordingFailed) as cm:self.add(final,run=self.saved(self.ADDED,after=lambda:(final/name).write_text('{}\n')))
                self.assertIn('changed during the recording',str(cm.exception));self.assertEqual(self.tree(final),old|{name:b'{}\n'})
            if name in old:(final/name).write_bytes(old[name])
            else:(final/name).unlink()
        with self.assertRaises(record.RecordingFailed) as cm:self.add(final,run=self.saved(self.ADDED,after=self.modify))  # last: it changes the C'
        self.assertIn('MODIFIED',str(cm.exception));self.assertEqual(self.tree(final),old)
    def test_s2b5_an_add_that_would_lose_a_recorded_registry_key_or_source_fails(self):
        final=self.recorded();f=final/'known-frames.json';kept=f.read_bytes()
        for why,change in (('a key this recorder no longer derives',lambda d:d['app_server']['notifications'].append({'key':'hoh/other','sources':['recorded']})),
                           ('a source it no longer finds',lambda d:d['exec'][0]['sources'].append('hoh-other'))):
            with self.subTest(why):
                d=json.loads(kept);change(d);f.write_text(json.dumps(d));old=self.tree(final)
                with self.assertRaises(record.RecordingFailed) as cm:self.add(final)
                self.assertIn('registry lost',str(cm.exception));self.assertEqual(self.tree(final),old)
    def test_s2b5_the_command_line_takes_add_cases_only_with_a_snapshot_and_without_cases(self):
        started=AssertionError('something was started');calls=[]
        with patch.dict(os.environ,{},clear=False),patch.object(record,'require_scopes'),patch.object(record,'write_manifest'):
            os.environ.pop('HOH_AGENT_SNAPSHOT',None)
            with patch.object(record,'record_cases',side_effect=lambda *a,**k:calls.append((a,k)) or Path('x')):
                self.assertEqual(self.main('--agents','codex','--add-cases',self.ADDED,'--agent-snapshot',str(self.c)),0)
            with patch.object(record,'record_cases',side_effect=started):
                for argv in (('--add-cases',self.ADDED),('--add-cases',self.ADDED,'--cases',self.ADDED,'--agent-snapshot',str(self.c)),
                             ('--add-cases','no-such-case','--agent-snapshot',str(self.c))):
                    with self.subTest(argv=argv),self.assertRaises(SystemExit):self.main('--agents','codex',*argv)
        self.assertEqual(calls,[(('codex',[self.ADDED],record.HERE),{'add':True})])
    def test_s2b5_an_added_pi_case_child_joins_the_recorded_cases_children(self):
        def children(task,cases):
            return [{'argv':['n','e',*a],'mounts':{f'/{task}/pi-agent/auth.json':'ro'}} for a in (['--version'],['--help'],['auth','check'],*[['--mode','rpc',c] for c in cases],['--help'],['--version'])]
        prov={'recorded_cases':['a'],'auth':'A','launch':{'executed':['n','e'],'children':children('one',['a'])},'observed':{'a':1}}
        block={'recorded_cases':['b'],'launch':{'executed':['n','e'],'children':children('two',['b'])},'observed':{'b':2}};kept=copy.deepcopy((prov,block))
        got=record.extended_provenance(prov,block);self.assertEqual((prov,block),kept)
        self.assertEqual([c['argv'][2:] for c in got['launch']['children']],[['--version'],['--help'],['auth','check'],['--mode','rpc','a'],['--mode','rpc','b'],['--help'],['--version']])
        self.assertEqual([c for c in got['launch']['children'] if c!=block['launch']['children'][3]],prov['launch']['children'])
        self.assertEqual((got['recorded_cases'],got['additions'],got['observed'],got['auth']),(['a','b'],[block],{'a':1},'A'))
        again=record.extended_provenance(got,{'recorded_cases':['c'],'launch':{'children':children('three',['c'])}})
        self.assertEqual((again['recorded_cases'],[c['argv'][-1] for c in again['launch']['children'][3:6]],len(again['additions'])),(['a','b','c'],['a','b','c'],2))
        with self.assertRaises(record.RecordingFailed):record.extended_provenance(prov,block|{'launch':{'children':children('two',[])}})
    # S2B3-R-101: on a snapshot the C' is bound read-only in Pi's namespace too (as record_faults.py binds it), and each
    # child reports it among its watched mounts; S1-b's auth.json and ~/.pi binds are unchanged.
    def test_s2b3_fix1_101_pi_s_namespace_binds_the_snapshot_read_only(self):
        self.use();pi=record.PiLaunch();iso=pi.iso
        self.assertEqual(iso.watched,[str(iso.auth_target),str(iso.pi_home),str(self.c)])
        argv=pi.argv(['--version']);i=argv.index('-c')
        self.assertEqual(argv[i+2:i+10],['sh',str(iso.auth_source),str(iso.auth_target),str(iso.pi_home),str(os.getuid()),str(os.getgid()),
                                         '1',str(self.c)])
        self.assertEqual(argv[-3:],[str(self.c/'node/bin/node'),str(iso.entry),'--version'])
        # The namespace script as sh runs it, with mount and setpriv stood in for (no namespace here): every path bound
        # onto itself and remounted read-only, the auth file onto its mount point, then setpriv runs the helper as given.
        fake=self.base/'fakebin';fake.mkdir();log=self.base/'namespace.log'
        for name in ('mount','setpriv'):
            (fake/name).write_text(f'#!/bin/sh\nprintf \'%s\\n\' "{name} $*" >> "{log}"\n');(fake/name).chmod(0o755)
        subprocess.run(['sh','-c',argv[i+1],*argv[i+2:]],env={'PATH':f'{fake}:/usr/bin:/bin'},check=True)
        lines=log.read_text().split('\n',6)
        self.assertEqual(lines[:6],[f'mount --bind {iso.auth_source} {iso.auth_target}',f'mount -o remount,bind,ro {iso.auth_target}',
                                    f'mount --bind {iso.pi_home} {iso.pi_home}',f'mount -o remount,bind,ro {iso.pi_home}',
                                    f'mount --bind {self.c} {self.c}',f'mount -o remount,bind,ro {self.c}'])
        inner=' '.join(argv[i+10:])
        self.assertEqual(lines[6],f'setpriv --reuid={os.getuid()} --regid={os.getgid()} --init-groups --no-new-privs -- {inner}\n')
        self.assertIn(str(self.c),iso.provenance()['namespace'])
        # Without a snapshot (S1-b's recordings): no extra bind.
        task=self.base/'plain-task';task.mkdir()
        plain=record.PiIsolation(task,iso.entry,iso.node,iso.auth_source,iso.pi_home,{'PATH':'/usr/bin'})
        self.assertEqual(plain.watched,[str(plain.auth_target),str(plain.pi_home)])
        argv=plain.argv(['--version']);i=argv.index('-c');self.assertEqual(argv[i+7:i+9],[str(os.getgid()),'0'])
    # S2B3-R-104: this class's temporary directory is outside /tmp too.
    def test_s2b3_fix1_the_temp_dir_is_outside_tmp(self):
        if scratch_outside_tmp() is None:self.skipTest('no writable scratch parent outside /tmp and the checkouts')
        self.assertFalse(self.base.is_relative_to(Path('/tmp').resolve()),self.base);self.assertEqual(self.base.parent,scratch_outside_tmp())

    # S2B5-R-101: what merge() puts into a provenance block is the allowlist's record, whatever lies beside the cases.
    def test_s2b5_fix2_101_an_added_run_s_auth_status_persists_no_identity(self):
        final=self.recorded();plain=self.fake_run()
        def login(argv,stdin,cwd,timeout=300,env=None,descendant_grace=5):
            if argv[1:]==['login','status']:return (SYNTHETIC_LOGIN+'\n').encode(),b'',0,record.Stopped('exited')
            return plain(argv,stdin,cwd,timeout,env,descendant_grace)
        self.assertEqual(self.add(final,fake=login),final)  # CodexLaunch.prepare's record, then merge()
        # A report beside the cases that no allowlist built (as a producer before fix 2 wrote it): merge() rebuilds it.
        case='hoh-s2b5f2-raw-report';inner=self.saved(case)
        unfiltered={'checked_at':'2026-12-18T00:00:00+00:00','command':['pi','auth','check','--provider','prov','--json','--no-refresh'],'exit_code':0,
                    'result':{'status':'ready','authType':'api_key','provider':'prov','accountHint':SYNTHETIC_HINT,'email':SYNTHETIC_EMAIL},
                    'state':'AUTHENTICATED (api_key, read-only check)','account':SYNTHETIC_EMAIL,'login':SYNTHETIC_LOGIN}
        def raw_report(rec,launch):
            out=inner(rec,launch);(rec.dir/'auth-status.json').write_text(json.dumps(unfiltered));return out
        self.assertEqual(self.add(final,case=case,run=raw_report),final)
        prov=json.loads((final/'provenance.json').read_text());first,second=(b['auth_status'] for b in prov['additions'])
        self.assertEqual(json.dumps(first),json.dumps({'checked_at':first['checked_at'],'command':['codex','login','status'],'exit_code':0,
                                                       'output_sha256':sha_of(SYNTHETIC_LOGIN),'output_bytes':len(SYNTHETIC_LOGIN.encode()),'state':'AUTHENTICATED'}))
        self.assertEqual(json.dumps(second),json.dumps({'checked_at':'2026-12-18T00:00:00+00:00','command':unfiltered['command'],'exit_code':0,
                                                        'result':{'status':'ready','authType':'api_key','provider':'prov'},'state':'AUTHENTICATED (api_key, read-only check)'}))
        record.write_manifest(final.parents[1])
        for path in (final/'provenance.json',final.parents[1]/'compat-manifest.json'):
            self.assertEqual(identity_markers(path.read_bytes()),[],path.name)
    # S2B5-R-200: merge() checks what lies beside the cases value by value, with the producers' own primitive; a refused
    # record ends the run as a failed auth check, the published version stays as it was, and the value is in no file
    # under this test's directory (the failed staging included) and not in the run's message.
    def test_s2b5_fix2b_200_merge_refuses_an_unchecked_value_before_writing(self):
        final=self.recorded()
        for n,(why,raw) in enumerate(s2b5f2b_unchecked()):
            case=f'hoh-s2b5f2b-{n}';inner=self.saved(case);before=self.tree(final)
            def beside(rec,launch,raw=raw,inner=inner):
                out=inner(rec,launch);(rec.dir/'auth-status.json').write_text(json.dumps(raw));return out
            with self.subTest(why):
                try:self.add(final,case=case,run=beside);said=''
                except record.RecordingFailed as exc:said=str(exc)
                after=self.tree(final);changed=sorted(k for k in before.keys()|after.keys() if before.get(k)!=after.get(k))
                self.assertEqual(changed,[],f'{why}: the record persists in the published version')
                kept=b''.join(f.read_bytes() for d in (self.base/'protocol',self.base/'.hoh-dev') if d.exists() for f in sorted(d.rglob('*')) if f.is_file())
                self.assertEqual(identity_markers(kept+said.encode()),[],f'{why}: the value is in a file or the message')
                self.assertIn('BLOCKED_AUTH',said)

class KnownFrames(unittest.TestCase):
    """The known-frames registry of a version recorded with --cases is derived from its own recordings and sources."""
    def test_codex_rule_reproduces_the_0_166_0_registry(self):
        d=FIXTURES/'codex/0.166.0';built=record.codex_known_frames(d,'0.166.0');committed=json.loads((d/'known-frames.json').read_text())
        self.assertEqual((built['app_server'],built['exec']),(committed['app_server'],committed['exec']))
        self.assertEqual(built['key'],committed['key'])
    def test_pi_rule_reads_the_event_types_of_the_package(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);mods=Path(t.name)/'@earendil-works'
        pkg=mods/'pi-coding-agent';(pkg/'dist/core').mkdir(parents=True);(mods/'pi-agent-core/dist').mkdir(parents=True)
        (pkg/'dist/core/agent-session.d.ts').write_text('export type E = { type: "agent_settled" } | { type: "auto_retry_start"; attempt: number };\n')
        (mods/'pi-agent-core/dist/types.d.ts').write_text('{ type: "message_end"; message: M } | { type: "turn_start" }\n')
        rec=Path(t.name)/'rec';(rec/'rpc-x').mkdir(parents=True);(rec/'rpc-x/stdout.jsonl').write_text('{"type":"response"}\n{"type":"turn_start"}\n{"type":"x_new"}\n')
        reg=record.pi_known_frames(pkg,rec,'9.9.9')
        self.assertEqual({f['key']:f['sources'] for f in reg['frames']},
                         {'agent_settled':['docs'],'auto_retry_start':['docs'],'message_end':['docs'],'turn_start':['recorded','docs'],
                          'response':['recorded','docs'],'extension_ui_request':['docs'],'extension_error':['docs'],'x_new':['recorded']})
        self.assertEqual(reg['key'],json.loads((FIXTURES/'pi/1.6.0/known-frames.json').read_text())['key'])
    def test_claude_rule_scans_the_binary_and_carries_reference_keys_still_present(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);rec=Path(t.name)
        (rec/'read-file-success').mkdir();(rec/'read-file-success/stdout.jsonl').write_text('{"type":"system","subtype":"init"}\n{"type":"assistant"}\n{"type":"brand_new"}\n')
        binary=b'..type:"system",subtype:"init"..type:"system",subtype:"api_retry"..subtype:"success"..subtype:"error_max_turns"..type:"assistant"..type:"keep_alive"..'
        reg=record.claude_known_frames(binary,['assistant','user','keep_alive','system/gone','result/success'],rec,'9.9.9')
        self.assertEqual({f['key']:f['sources'] for f in reg['frames']},
                         {'assistant':['recorded','binary'],'keep_alive':['binary'],'system/init':['recorded','binary'],'system/api_retry':['binary'],
                          'result/success':['binary'],'result/error_max_turns':['binary'],'brand_new':['recorded']})

SLEEPER=r"""import json,os,signal,sys,time
mode=sys.argv[1]
if mode=='ignore-term':signal.signal(signal.SIGTERM,signal.SIG_IGN)
if mode=='escape':
    if os.fork()==0:
        os.setsid();open(sys.argv[2],'w').write(str(os.getpid()));time.sleep(30);os._exit(0)  # leaves the group, keeps stdout open
    sys.exit(0)
if mode=='exit-on-eof':sys.stdin.read();print('bye');sys.exit(0)
if mode=='count-stdin':print(len(sys.stdin.buffer.read()));sys.exit(0)
if mode=='close-then-read':
    os.close(1);os.close(2);n=len(sys.stdin.buffer.read());open(sys.argv[2],'w').write(str(n));sys.exit(0)
if mode=='linger':
    if os.fork()==0:
        os.setsid();fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        time.sleep(1);os._exit(0)  # like the last `sleep 2` of a cancelled tool: ends on its own shortly
    sys.exit(0)
if mode=='relay':
    if os.fork()==0:
        os.setsid();fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        time.sleep(0.5)
        if os.fork()==0:time.sleep(1.0);os._exit(0)  # B, born during the grace period, ends on its own
        os._exit(0)  # A hands over to B
    sys.exit(0)
if mode=='hidden':
    if os.fork()==0:
        import ctypes;ctypes.CDLL(None).prctl(4,0,0,0,0)  # PR_SET_DUMPABLE=0: /proc/<pid>/environ unreadable
        os.setsid();fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        open(sys.argv[2],'w').write(str(os.getpid()));time.sleep(30);os._exit(0)
    time.sleep(0.3);sys.exit(0)
if mode=='dispositions':
    print(json.dumps({s:str(signal.getsignal(getattr(signal,s))) for s in ('SIGINT','SIGTERM','SIGHUP')}));sys.exit(0)
if mode=='spawner':
    if os.fork()==0:
        os.setsid();fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        end=time.time()+10
        while time.time()<end:  # keeps forking new descendants, also while it is being killed
            if os.fork()==0:open(os.path.join(sys.argv[2],str(os.getpid())),'w').close();time.sleep(30);os._exit(0)
            time.sleep(0.02)
        os._exit(0)
    time.sleep(0.3);sys.exit(0)
if mode=='relay-fast':
    if os.fork()==0:
        os.setsid();fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        if os.fork()==0:time.sleep(0.8);os._exit(0)  # B takes over at once
        os._exit(0)
    sys.exit(0)
if mode=='version-probe':
    if os.fork()==0:
        os.setsid();fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        open(sys.argv[2],'w').write(str(os.getpid()));time.sleep(30);os._exit(0)
    print('9.9.9');sys.stdout.flush();sys.exit(0) if len(sys.argv)<4 else time.sleep(30)
if mode=='subcgroup':
    own='/sys/fs/cgroup'+open('/proc/self/cgroup').read().strip().rsplit(':',1)[-1]
    worker=os.path.join(own,'worker');os.mkdir(worker)
    if os.fork()==0:
        open(os.path.join(worker,'cgroup.procs'),'w').write(str(os.getpid()))  # into a child cgroup of the scope
        fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        open(sys.argv[2],'w').write(str(os.getpid()));time.sleep(30);os._exit(0)
    time.sleep(0.3);sys.exit(0)
if mode=='unlistable':
    own='/sys/fs/cgroup'+open('/proc/self/cgroup').read().strip().rsplit(':',1)[-1]
    if os.fork()==0:
        go=sys.argv[2]+'.go'
        while not os.path.exists(go):time.sleep(0.01)  # only once the recorder has finished building the Proc
        os.chmod(own,0o111)  # the scope directory can still be traversed but no longer listed
        fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        open(sys.argv[2],'w').write(str(os.getpid()));time.sleep(30);os._exit(0)
    time.sleep(0.3);sys.exit(0)
if mode=='escape-quiet':
    if os.fork()==0:
        os.setsid();fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        open(sys.argv[2],'w').write(str(os.getpid()));time.sleep(30);os._exit(0)  # leaves the group and closes its stdio
    time.sleep(0.3);sys.exit(0)
if mode=='chatty':
    sys.stderr.write('e'*1_000_000);sys.stderr.flush();print('done');sys.exit(0)
if mode=='parent':
    signal.signal(signal.SIGTERM,signal.SIG_IGN)
    if os.fork()==0:
        fd=os.open(os.devnull,os.O_RDWR)
        for n in (0,1,2):os.dup2(fd,n)
        open(sys.argv[2],'w').write(str(os.getpid()));time.sleep(30);os._exit(0)  # a descendant in the same group
time.sleep(60)
"""

FAKE_PI=r"""import json,os,re,signal,sys,time
def emit(f):sys.stdout.write(json.dumps(f)+'\n');sys.stdout.flush()
for line in sys.stdin:
    m=json.loads(line)
    if m['type']=='get_state':emit({'type':'response','id':m['id'],'command':'get_state','success':True,'data':{'sessionId':'S','model':{'provider':'p','id':'m'},'thinkingLevel':'low'}})
    if m['type']=='prompt':
        emit({'type':'response','id':m['id'],'command':'prompt','success':True});emit({'type':'agent_start'})
        name=re.search(r'hoh-read-[0-9a-f]+[.]txt',m['message']).group(0);content=open(name).read().strip()
        emit({'type':'message_end','message':{'role':'assistant','content':[{'type':'toolCall','id':'c1','name':'read','arguments':{'path':name}}],'stopReason':'toolUse'}})
        emit({'type':'tool_execution_start','toolCallId':'c1','toolName':'read','args':{'path':name}})
        emit({'type':'tool_execution_end','toolCallId':'c1','toolName':'read','isError':False,'result':{'content':[{'type':'text','text':content+'\n'}]}})
        emit({'type':'message_end','message':{'role':'assistant','content':[{'type':'text','text':content}],'stopReason':'stop','provider':'p','model':'m'}})
        emit({'type':'agent_end'});emit({'type':'agent_settled','aborted':False})
if os.environ.get('FAKE_PI_HANG'):signal.signal(signal.SIGTERM,signal.SIG_IGN);time.sleep(60)
"""

@needs_scopes
class PiCaseChain(unittest.TestCase):
    """pi_read_file end to end with a stand-in entry run by the real helper in a real scope (no sudo, no namespace: the
    report's namespace fields are not judged here). T11S1B-101: a SIGTERM the caller may not send (the leader of a real
    pi child is the root sudo) escalates to cgroup.kill and the case is still saved; T11S1B-100: a case child without
    its report fails after the case was saved; T11S1B-103: the entry's pid is checked against the case's scope."""
    def setUp(self):
        t=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR'));self.addCleanup(t.cleanup);self.d=Path(t.name)
        self.addCleanup(record.stop_all)
        self.addCleanup(lambda:[shutil.rmtree(record.TEMP_DIRS.pop(),ignore_errors=True) for _ in list(record.TEMP_DIRS)])
        (self.d/'fake_pi.py').write_text(FAKE_PI)
    def launch(self,hang=False,report=True):
        base=dict(os.environ)|({'FAKE_PI_HANG':'1'} if hang else {})
        task=self.d/'task';task.mkdir()
        iso=record.PiIsolation(task,self.d/'fake_pi.py',sys.executable,None,self.d,base)
        launch=record.PiLaunch.__new__(record.PiLaunch);record.Launch.__init__(launch)
        launch.checked=[];launch.iso=iso;launch.model={'defaultProvider':'p','defaultModel':'m','defaultThinkingLevel':'low'}
        if report:launch.argv=iso.local
        else:  # the entry started without the helper: nothing reports it
            def bare(args):
                iso.local(args);return [sys.executable,str(self.d/'fake_pi.py'),*args]
            launch.argv=bare
        return launch
    def recording(self):
        return record.Recording('pi','1.6.1',self.d/'protocol',self.d/'failed')
    def test_t11s1b_101_a_denied_sigterm_still_saves_the_case(self):
        launch=self.launch(hang=True);rec=self.recording()
        with patch.object(record.os,'killpg',side_effect=PermissionError(errno.EPERM,'Operation not permitted')),\
             patch.object(record,'CASE_STOP_GRACE',0.5),patch.object(record,'pi_isolation_problems',lambda *a,**k:[]):
            observed=record.pi_read_file(rec,launch)
        meta=json.loads((rec.dir/'rpc-read-file-success/meta.json').read_text())
        self.assertEqual(meta['stopped'],'SIGKILL+SIGTERM-denied');self.assertTrue(any('process cleanup' in p for p in meta['problems']),meta['problems'])
        self.assertEqual([p for p in meta['problems'] if 'process cleanup' not in p],[])  # the turn itself was valid
        self.assertTrue(observed['final_entry_environ']['in_case_cgroup']);self.assertEqual(len(launch.checked),1)
        self.assertEqual(record.LIVE,set())
    def test_t11s1b_100_a_case_child_without_its_report_fails_after_the_case_is_saved(self):
        launch=self.launch(report=False);rec=self.recording()
        with self.assertRaises(record.PiIsolationError):record.pi_read_file(rec,launch)
        meta=json.loads((rec.dir/'rpc-read-file-success/meta.json').read_text());self.assertEqual(meta['stopped'],'exited')
        self.assertIsNone(meta['final_entry_environ'])
    def test_t11s1b_103_an_entry_outside_the_case_scope_fails_the_case(self):
        launch=self.launch();rec=self.recording();real=record.pi_entry_observation
        def elsewhere(pid,node,cg):
            seen=real(pid,node,cg);return None if seen is None else seen|{'in_case_cgroup':False}
        with patch.object(record,'pi_isolation_problems',lambda *a,**k:[]),patch.object(record,'pi_entry_observation',side_effect=elsewhere):
            record.pi_read_file(rec,launch)
        self.assertTrue(any('scope' in p for p in rec.problems.get('pi-isolation',[])),rec.problems)
        self.assertEqual(rec.problems.get('rpc-read-file-success'),None)  # the turn itself was valid

def _wait_killed_proc(pid, deadline):
    """Poll /proc until the pid is gone (ESRCH/ENOENT), 'Z' or 'X'. A live letter at `deadline` raises.

    stop() returns when cgroup_exit has emptied the scope, which is before exit_notify sets Z/X. The bound is the
    caller's. 2s (the call sites) is the exit-window publication, not a pardon: the 30s sleeper a kill missed is
    still 'S' at 2s and this raises. That is the same kill check as one read, repeated until the kernel publishes it."""
    while True:
        state=record.proc_state(pid)
        if state in (None,'Z','X'):
            return state
        if time.monotonic()>=deadline:
            raise AssertionError(f'escaped pid {pid} still {state!r} at the reap deadline; the kill guarantee is unchanged')
        time.sleep(0.02)

class ExitDead(unittest.TestCase):
    """S4PRE-01: EXIT_DEAD ('X') is dead, and the post-stop read must wait out the exit window."""
    def test_s4pre01_exit_dead_x_is_not_alive(self):
        # alive() fed a /proc stat in state X. EXIT_DEAD is gone, the same as Z and ESRCH.
        with patch.object(record,'proc_state',return_value='X'):
            self.assertFalse(record.alive(4242))
        with patch.object(record,'proc_state',return_value='Z'):
            self.assertFalse(record.alive(4242))
        with patch.object(record,'proc_state',return_value='S'):
            self.assertTrue(record.alive(4242))
    def test_s4pre01_the_exit_window_is_a_bounded_poll(self):
        # stop() has returned. The first reads are still 'D' (do_exit, before exit_notify), then 'X'.
        # One read fails the kill check. A live letter still present at the deadline fails loudly.
        seq=iter(['D','D','X'])
        def scripted(_pid):
            try:return next(seq)
            except StopIteration:return 'X'
        with patch.object(record,'proc_state',side_effect=scripted):
            state=_wait_killed_proc(4242,time.monotonic()+2)
        self.assertEqual(state,'X')
        with patch.object(record,'proc_state',return_value='S'):
            with self.assertRaises(AssertionError) as c:
                _wait_killed_proc(4242,time.monotonic()+0.05)
        self.assertIn('still',str(c.exception))

@needs_scopes
class BoundedStop(unittest.TestCase):
    """M0R3-03: stopping a child never waits without bound."""
    def setUp(self):
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);self.dir=Path(t.name)
        self.addCleanup(record.stop_all)  # also covers a Proc whose construction raised (M0R13-01); runs before the cleanup above
        self.script=self.dir/'child.py';self.script.write_text(SLEEPER)
    def proc(self,mode):
        p=record.Proc([sys.executable,str(self.script),mode,str(self.dir/'escaped.pid')],self.dir,dict(os.environ))
        self.addCleanup(lambda:p.signal(signal.SIGKILL))
        self.addCleanup(lambda:(self.dir/'escaped.pid').exists() and record.alive(int((self.dir/'escaped.pid').read_text())) and sigkill_gone_ok(int((self.dir/'escaped.pid').read_text())))
        return p
    def timed_stop(self,p,**kw):
        t=time.monotonic();how=p.stop(**kw);return how,time.monotonic()-t
    def test_child_that_exits_right_after_entering_its_scope(self):
        # Live run: `git init` entered its scope and exited before a second read of cgroup.procs; that is not a failure.
        real=record.members;seen={'entered':False}
        def once(cg):
            got=real(cg)
            if seen['entered']:return []
            if got:seen['entered']=True
            return got
        with patch.object(record,'members',side_effect=once):p=self.proc('sleep')
        self.assertTrue(seen['entered']);p.terminate()
    def test_exits_on_stdin_close(self):
        p=self.proc('exit-on-eof');how,_=self.timed_stop(p,grace=10);self.assertEqual(how,'exited');self.assertEqual(p.out,b'bye\n');self.assertEqual(p.returncode,0)
    def test_term_escalation(self):
        p=self.proc('sleep');how,took=self.timed_stop(p,grace=0.5,term_grace=5);self.assertEqual(how,'SIGTERM');self.assertLess(took,5);self.assertEqual(p.returncode,-signal.SIGTERM)
    def test_kill_when_term_ignored(self):
        p=self.proc('ignore-term');time.sleep(0.3)
        how,took=self.timed_stop(p,grace=0.5,term_grace=0.5,kill_grace=5);self.assertEqual(how,'SIGKILL');self.assertLess(took,5);self.assertEqual(p.returncode,-signal.SIGKILL)
    def escaped_alive(self)->bool:
        pid=int((self.dir/'escaped.pid').read_text())
        return record.alive(pid)
    def wait_escaped_reaped(self):
        # Bound 2.0s: cgroup_exit (scope empty, stop has returned) precedes exit_notify's Z/X by milliseconds.
        # 2s matches the grandchild reap bound in test_tools. A live state at the deadline still fails, so an
        # unkilled 30s sleeper is still a failure. Not a loosening of the kill.
        _wait_killed_proc(int((self.dir/'escaped.pid').read_text()),time.monotonic()+2.0)
    def test_descendant_outside_group_killed(self):
        # M0R4-07: descendants that left the process group and hold a pipe are found by the Proc's token and killed.
        p=self.proc('escape');how,took=self.timed_stop(p,grace=0.5,term_grace=0.5,kill_grace=2)
        self.assertIn('descendants-outlived',how);self.assertLess(took,6);self.wait_escaped_reaped();self.assertFalse(self.escaped_alive())
    def test_quiet_escaped_descendant_killed_after_clean_exit(self):
        # M0R5-02: the child exits normally but leaves a setsid descendant with closed stdio.
        p=self.proc('escape-quiet');how,_=self.timed_stop(p,grace=5)
        self.assertEqual(how,'exited+descendants-outlived');self.wait_escaped_reaped();self.assertFalse(self.escaped_alive())
    def test_descendant_ending_on_its_own_is_only_recorded(self):
        # A descendant that exits within the grace period by itself is reported, not killed and not a failure.
        p=self.proc('linger');how=p.stop(grace=5)
        self.assertEqual(how,'exited');self.assertEqual(len(how.lingered),1);self.assertEqual(how.descendants,[])
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup)
        rec=record.Recording('pi','1.5.0',Path(t.name),Path(t.name)/'failed');d=FIXTURES/'pi/1.5.0/rpc-invalid-model'
        rec.save('rpc-invalid-model',['pi'],(d/'stdin.txt').read_bytes(),(d/'stdout.jsonl').read_bytes(),b'',0,'x',stop=how)
        self.assertEqual(rec.problems,{});meta=json.loads((rec.dir/'rpc-invalid-model/meta.json').read_text())
        self.assertEqual(len(meta['descendants_lingered']),1)
    def test_grace_covers_descendants_born_during_it(self):
        # M0R6-03: a tree that hands over to a new descendant and ends within the grace period is not killed.
        p=self.proc('relay');how=p.stop(grace=5,descendant_grace=5)
        self.assertEqual(how,'exited');self.assertEqual(how.descendants,[]);self.assertGreaterEqual(len(how.lingered),2)
    def test_nondumpable_descendant_killed(self):
        # M0R6-02: membership of the child's cgroup does not depend on reading /proc/<pid>/environ.
        p=self.proc('hidden');how=p.stop(grace=5,descendant_grace=1)
        self.assertEqual(how,'exited+descendants-outlived');self.wait_escaped_reaped();self.assertFalse(self.escaped_alive())
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup)
        rec=record.Recording('pi','1.5.0',Path(t.name),Path(t.name)/'failed');d=FIXTURES/'pi/1.5.0/rpc-invalid-model'
        rec.save('rpc-invalid-model',['pi'],(d/'stdin.txt').read_bytes(),(d/'stdout.jsonl').read_bytes(),b'',0,'x',stop=how)
        self.assertTrue(any('process cleanup' in p for p in rec.problems['rpc-invalid-model']))
    def test_descendants_forked_during_the_kill_are_killed(self):
        # M0R7-01: a tree that keeps forking cannot outrun the cleanup (cgroup.kill is atomic for the whole cgroup).
        spawned=self.dir/'spawned';spawned.mkdir()
        p=record.Proc([sys.executable,str(self.script),'spawner',str(spawned)],self.dir,dict(os.environ))
        how=p.stop(grace=5,descendant_grace=0.5);time.sleep(0.2)
        pids=[int(x.name) for x in spawned.iterdir()];self.assertGreater(len(pids),3)
        self.assertEqual(how,'exited+descendants-outlived');self.assertEqual([x for x in pids if record.alive(x)],[])
        self.assertFalse(record.populated(p.cgroup));self.assertNotIn(p,record.LIVE)
    def test_fast_handover_within_grace_is_not_killed(self):
        # M0R7-03: a descendant that hands over to a new one at once still counts as one tree ending on its own.
        p=self.proc('relay-fast');how=p.stop(grace=5,descendant_grace=3)
        self.assertEqual(how,'exited');self.assertEqual(how.descendants,[])
    def test_outlived_is_what_the_deadline_snapshot_lists(self):
        # M0R10-02/03: the verdict is one observation at the end of the grace period, never an attribution of who
        # ended a process. The kernel's members of the scope at that moment are the descendants that outlived it.
        real=record.members;snaps=[]
        def spy(cg):
            got=real(cg);snaps.append(list(got));return got
        p=self.proc('escape-quiet')
        with patch.object(record,'members',side_effect=spy):how=p.stop(grace=5,descendant_grace=0.2)
        self.assertEqual(how,'exited+descendants-outlived');self.assertEqual(len(how.descendants),1);self.wait_escaped_reaped();self.assertFalse(self.escaped_alive())
        self.assertTrue(any(snaps))
    def test_populated_flag_alone_does_not_mark_outlived(self):
        # M0R10-03: a scope that reads populated but lists no descendant at the deadline (the last one just exited)
        # is cleaned up without a verdict against the case.
        p=self.proc('exit-on-eof');real=record.populated;calls={'n':0};until=[None]
        def stale(cg):  # reads populated for 1.5 s after the deadline, then the truth
            calls['n']+=1
            if until[0] is None:until[0]=time.monotonic()+1.5
            return True if time.monotonic()<until[0] else real(cg)
        with patch.object(record,'populated',side_effect=stale),patch.object(record,'members',side_effect=lambda cg:[]):
            how=p.stop(grace=5,descendant_grace=0)
        self.assertEqual(how,'exited');self.assertEqual(how.descendants,[]);self.assertGreaterEqual(calls['n'],2)
    def test_backstop_without_cgroup_kill_kills_members(self):
        # M0R9-01 / M0R10-01: cgroup.kill is written and fails, so the per-member fallback must run and empty the scope.
        real_write=record.write_control;real_kill=record.kill_pid;used={'cgroup.kill':0,'kill_pid':0}
        def no_kill(cg,name,value):
            if name=='cgroup.kill':used['cgroup.kill']+=1;raise FileNotFoundError(2,'No such file or directory')
            return real_write(cg,name,value)
        def spy_kill(pid):
            used['kill_pid']+=1;return real_kill(pid)
        p=self.proc('escape-quiet')
        with patch.object(record,'write_control',side_effect=no_kill),patch.object(record,'kill_pid',side_effect=spy_kill):
            how=p.stop(grace=5,descendant_grace=0.2)
        self.assertGreaterEqual(used['cgroup.kill'],1);self.assertGreaterEqual(used['kill_pid'],1)
        self.assertEqual(how,'exited+descendants-outlived');self.assertFalse(self.escaped_alive())
        self.assertFalse(record.populated(p.cgroup));self.assertNotIn(p,record.LIVE)
    def test_t11s1b_101_a_denied_sigterm_escalates_to_cgroup_kill(self):
        # The group leader of a pi child is the setuid-root sudo: killpg from the caller's uid fails with EPERM.
        p=self.proc('ignore-term');time.sleep(0.3)
        with patch.object(record.os,'killpg',side_effect=PermissionError(errno.EPERM,'Operation not permitted')):
            how,took=self.timed_stop(p,grace=0.5,term_grace=30,kill_grace=5)
        self.assertEqual(how,'SIGKILL+SIGTERM-denied');self.assertLess(took,10)  # no wait for a SIGTERM that never went out
        self.assertEqual(p.returncode,-signal.SIGKILL);self.assertFalse(record.populated(p.cgroup));self.assertNotIn(p,record.LIVE)
    def test_t11s1b_101_a_member_that_cannot_be_signalled_does_not_stop_the_fallback(self):
        # Without cgroup.kill the members are killed one by one; one the caller may not signal is skipped, not fatal.
        p=self.proc('parent');deadline=time.monotonic()+10
        while not (self.dir/'escaped.pid').exists() and time.monotonic()<deadline:time.sleep(0.02)
        leader=p.p.pid;real_open,real_send=os.pidfd_open,signal.pidfd_send_signal;opened={}
        def pidfd_open(pid,*a):
            fd=real_open(pid,*a);opened[fd]=pid;return fd
        def denied(fd,sig,*a):  # the leader stands for the root sudo
            if opened.get(fd)==leader:raise PermissionError(errno.EPERM,'Operation not permitted')
            return real_send(fd,sig,*a)
        def no_kill(cg,name,value):raise PermissionError(errno.EACCES,'Permission denied')
        with patch.object(record.os,'killpg',side_effect=PermissionError(errno.EPERM,'Operation not permitted')),\
             patch.object(record.os,'pidfd_open',side_effect=pidfd_open),patch.object(record.signal,'pidfd_send_signal',side_effect=denied),\
             patch.object(record,'write_control',side_effect=no_kill),patch.object(record,'CONFIRM_SECONDS',0.5):
            with self.assertRaises(RuntimeError) as cm:p.stop(grace=0.3,term_grace=5,kill_grace=0.5,descendant_grace=0.2)
        self.assertNotIsInstance(cm.exception,PermissionError);self.assertIn('could not confirm',str(cm.exception))
        self.assertFalse(self.escaped_alive());self.assertTrue(record.alive(leader));self.assertIn(p,record.LIVE)
        p.terminate();self.assertFalse(record.alive(leader));self.assertNotIn(p,record.LIVE)
    def test_unkillable_scope_keeps_the_child_registered(self):
        def no_kill(cg,name,value):raise FileNotFoundError(2,'No such file or directory')
        p=self.proc('escape-quiet')
        with patch.object(record,'write_control',side_effect=no_kill),patch.object(record,'kill_pid',return_value=False),\
             patch.object(record,'CONFIRM_SECONDS',0.5):
            with self.assertRaises(RuntimeError):p.stop(grace=5,descendant_grace=0.2,kill_grace=0.5)
        self.assertIn(p,record.LIVE);self.assertTrue(self.escaped_alive());p.terminate();self.assertFalse(self.escaped_alive())
    def test_terminate_survives_cleanup_errors(self):
        # M0R7-02: an error inside terminate() must not skip the kill, the wait or the confirmation.
        p=self.proc('ignore-term');time.sleep(0.3)
        with patch.object(p,'drain',side_effect=OSError(5,'Input/output error')):p.terminate()
        self.assertIsNotNone(p.p.returncode);self.assertFalse(record.populated(p.cgroup));self.assertNotIn(p,record.LIVE)
    def test_unconfirmed_child_stays_registered(self):
        p=self.proc('ignore-term');time.sleep(0.3)
        with patch.object(p,'kill_tree'),patch.object(p,'signal'),patch.object(record,'CONFIRM_SECONDS',0.5):
            with self.assertRaises(RuntimeError):p.terminate()
        self.assertIn(p,record.LIVE);p.terminate();self.assertNotIn(p,record.LIVE)
    def test_child_gets_default_signal_dispositions(self):
        # A recorder started with SIGINT ignored (background job) must not pass that on: Claude's cancel needs SIGINT.
        old=signal.signal(signal.SIGINT,signal.SIG_IGN);self.addCleanup(signal.signal,signal.SIGINT,old)
        out,err,rc,how=record.run([sys.executable,str(self.script),'dispositions','-'],b'',self.dir,timeout=10)
        self.assertEqual(json.loads(out),{'SIGINT':str(signal.default_int_handler),'SIGTERM':str(signal.SIG_DFL),'SIGHUP':str(signal.SIG_DFL)})
    def test_descendant_in_a_child_cgroup_outlives(self):
        # M0R11-01: the deadline observation covers the whole scope subtree, like cgroup.events and cgroup.kill.
        p=self.proc('subcgroup');how=p.stop(grace=5,descendant_grace=0.3)
        self.assertEqual(how,'exited+descendants-outlived');self.assertEqual(len(how.descendants),1);self.assertFalse(self.escaped_alive())
        self.assertFalse(record.populated(p.cgroup))
    def test_unlistable_scope_fails_instead_of_looking_empty(self):
        # M0R12-01: an error listing the scope tree is not an empty member list; the stop fails, the scope is still cleaned.
        p=self.proc('unlistable');(self.dir/'escaped.pid.go').touch()
        deadline=time.monotonic()+10
        while time.monotonic()<deadline and os.stat(p.cgroup).st_mode&0o777!=0o111:time.sleep(0.01)
        with self.assertRaises(PermissionError):p.stop(grace=5,descendant_grace=0.3)
        self.assertFalse(self.escaped_alive());self.assertFalse(record.populated(p.cgroup));self.assertNotIn(p,record.LIVE)
    def test_unrelated_children_survive(self):
        # M0R5-06: only processes started by the stopped Proc (carrying its token) are killed.
        other=subprocess.Popen(['sleep','30']);self.addCleanup(lambda:(other.kill(),other.wait()))
        p=self.proc('escape-quiet');p.stop(grace=5);record.stop_all()
        self.assertIsNone(other.poll())
    def test_output_closed_input_still_delivered(self):
        # M0R5-04: pending stdin is still written after the child closed stdout and stderr.
        p=record.Proc([sys.executable,str(self.script),'close-then-read',str(self.dir/'n')],self.dir,dict(os.environ))
        p.write(b'z'*(3<<20));how=p.stop(grace=10)
        self.assertEqual((how,(self.dir/'n').read_text()),('exited',str(3<<20)))
    def test_stop_all_survives_a_failing_terminate(self):
        a=self.proc('sleep');b=self.proc('sleep')
        with patch.object(a,'terminate',side_effect=RuntimeError('boom')):record.stop_all()
        self.assertIsNotNone(b.p.poll());self.assertIn(a,record.LIVE);a.terminate()
    def test_unclean_stop_invalidates_case(self):
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup)
        rec=record.Recording('pi','1.5.0',Path(t.name),Path(t.name)/'failed');d=FIXTURES/'pi/1.5.0/rpc-invalid-model'
        rec.save('rpc-invalid-model',['pi'],(d/'stdin.txt').read_bytes(),(d/'stdout.jsonl').read_bytes(),b'',0,'x',stop='exited+descendants-outlived')
        self.assertTrue(any('process cleanup' in p for p in rec.problems['rpc-invalid-model']))
    def test_stderr_drained_while_waiting(self):
        p=self.proc('chatty');how,_=self.timed_stop(p,grace=10);self.assertEqual(how,'exited');self.assertEqual(len(p.err),1_000_000);self.assertEqual(p.out,b'done\n')
    def test_stdin_backpressure_is_bounded(self):
        # M0R4-06: a child that never reads stdin cannot block the recorder on a large input.
        t=time.monotonic();out,err,rc,how=record.run([sys.executable,str(self.script),'sleep','-'],b'x'*(1<<20),self.dir,timeout=0.2)
        self.assertLess(time.monotonic()-t,5);self.assertTrue(how.startswith('SIGTERM'),how)
    def test_large_stdin_fully_delivered(self):
        out,err,rc,how=record.run([sys.executable,str(self.script),'count-stdin','-'],b'y'*(3<<20),self.dir,timeout=30)
        self.assertEqual((out,how,rc),(str(3<<20).encode()+b'\n','exited',0))
    def test_run_reports_timeout_escalation(self):
        out,err,rc,how=record.run([sys.executable,str(self.script),'ignore-term','-'],b'',self.dir,timeout=0.5)
        self.assertTrue(how.startswith('SIGTERM') or how.startswith('SIGKILL'),how)

DRIVER_PREAMBLE='''import importlib.util,json,os,sys,time
from pathlib import Path
# argv[1] is a sandbox repository (see sandbox()), so record.HERE and every default path are temporary.
spec=importlib.util.spec_from_file_location('record',Path(sys.argv[1])/'tests/fixtures/protocol/record.py')
record=importlib.util.module_from_spec(spec);spec.loader.exec_module(record)
'''

def sandbox(d:Path)->Path:
    """A throw-away repository layout holding a copy of record.py: drivers can never touch the real fixtures,
    whichever version of the recorder they run."""
    repo=d/'repo';(repo/'tests/fixtures/protocol').mkdir(parents=True)
    shutil.copy(FIXTURES/'record.py',repo/'tests/fixtures/protocol/record.py');(repo/'tools').symlink_to(ROOT/'tools')
    return repo

def _reset_sigint():
    # CR046I-702: a background bundle run inherits SIG_IGN for SIGINT; reset so Python installs KeyboardInterrupt.
    signal.signal(signal.SIGINT,signal.SIG_DFL)
    signal.pthread_sigmask(signal.SIG_UNBLOCK,{signal.SIGINT})

@needs_scopes
class Interrupted(unittest.TestCase):
    """M0R4-01: SIGINT or SIGTERM to the recorder stops every child before its directories are removed."""
    def interrupt(self,sig):
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);d=Path(t.name);repo=sandbox(d);root=repo/'tests/fixtures/protocol'
        driver=d/'driver.py';info=d/'child.json'
        driver.write_text(DRIVER_PREAMBLE+'''
root=Path(sys.argv[2]);info=Path(sys.argv[3])
def body(rec):
    p=record.Proc(['sleep','60'],record.workdir())
    info.write_text(json.dumps({'pid':p.p.pid,'cwd':str(record.TEMP_DIRS[-1])}))
    time.sleep(60)
record.AGENTS['pi']=body;record.INSTALLED_VERSION['pi']=lambda:'1.5.0';record.binaries=lambda name:{}
record.record('pi',root)
''')
        p=subprocess.Popen([sys.executable,str(driver),str(repo),str(root),str(info)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,preexec_fn=_reset_sigint)
        self.addCleanup(lambda:p.poll() is None and p.kill())
        deadline=time.monotonic()+30
        while not info.exists() and time.monotonic()<deadline:time.sleep(0.05)
        child=json.loads(info.read_text());p.send_signal(sig);out,err=p.communicate(timeout=60)
        try:os.kill(child['pid'],0);alive=True
        except ProcessLookupError:alive=False
        if alive:sigkill_gone_ok(child['pid'])
        self.assertFalse(alive,err.decode()[-2000:]);self.assertFalse(Path(child['cwd']).exists())
        self.assertNotEqual(p.returncode,0);self.assertFalse(any((root/'pi').glob('.recording-*')))
    def test_sigint(self):self.interrupt(signal.SIGINT)
    def test_sigint_with_ignored_parent_sigint(self):
        # CR046I-702: a background bundle run inherits SIG_IGN for SIGINT; the driver must still receive SIGINT
        # promptly rather than sleeping 60 s and racing communicate(timeout=60).
        old=signal.signal(signal.SIGINT,signal.SIG_IGN);self.addCleanup(signal.signal,signal.SIGINT,old)
        t=time.monotonic();self.interrupt(signal.SIGINT)
        self.assertLess(time.monotonic()-t,15,'SIGINT was ignored by the driver (60 s race)')
        t=time.monotonic();self.stop_interrupted(signal.SIGINT)
        self.assertLess(time.monotonic()-t,15,'SIGINT during stop was ignored by the driver')
    def test_sigterm(self):self.interrupt(signal.SIGTERM)
    def stop_interrupted(self,sig):
        # M0R6-01: a signal while stop() waits must still end with the child terminated before its cwd goes.
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);d=Path(t.name);repo=sandbox(d);root=repo/'tests/fixtures/protocol';info=d/'child.json'
        driver=d/'driver.py';driver.write_text(DRIVER_PREAMBLE+'''
root=Path(sys.argv[2]);info=Path(sys.argv[3])
def body(rec):
    cwd=record.workdir();p=record.Proc(['sleep','60'],cwd)
    info.write_text(json.dumps({'pid':p.p.pid,'cwd':str(cwd)}))
    p.stop(grace=30)
record.AGENTS['pi']=body;record.INSTALLED_VERSION['pi']=lambda:'1.5.0';record.binaries=lambda name:{}
record.record('pi',root)
''')
        p=subprocess.Popen([sys.executable,str(driver),str(repo),str(root),str(info)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,preexec_fn=_reset_sigint)
        self.addCleanup(lambda:p.poll() is None and p.kill())
        deadline=time.monotonic()+30
        while not info.exists() and time.monotonic()<deadline:time.sleep(0.05)
        time.sleep(0.5);child=json.loads(info.read_text());p.send_signal(sig);out,err=p.communicate(timeout=60)
        still=record.alive(child['pid'])
        if still:sigkill_gone_ok(child['pid'])
        self.assertFalse(still,err.decode()[-2000:]);self.assertFalse(Path(child['cwd']).exists())
    def test_sigint_during_stop(self):self.stop_interrupted(signal.SIGINT)
    def test_sigterm_during_stop(self):self.stop_interrupted(signal.SIGTERM)
    def test_sigterm_between_agents_still_rebuilds_manifest(self):
        # M0R6-04: SIGTERM while the next agent's version is probed must still rebuild the manifest.
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);d=Path(t.name);repo=sandbox(d);root=repo/'tests/fixtures/protocol'
        driver=d/'driver.py';driver.write_text(DRIVER_PREAMBLE+'''
import signal
root=Path(sys.argv[2]);src=Path(sys.argv[3])/'tests/fixtures/protocol/claude/2.1.317/max-turns-error'
def claude(rec):
    rec.save('max-turns-error',['claude'],(src/'stdin.txt').read_bytes(),(src/'stdout.jsonl').read_bytes(),b'',1,'x');(rec.dir/'help.txt').write_bytes(b'h')
def pi_version():
    os.kill(os.getpid(),signal.SIGTERM);time.sleep(5);return '1.5.0'
record.AGENTS.update(claude=claude);record.INSTALLED_VERSION.update(claude=lambda:'2.1.317',pi=pi_version)
record.binaries=lambda name:{};sys.argv=['record.py','--agents','claude,pi']
sys.exit(record.main())
''')
        r=subprocess.run([sys.executable,str(driver),str(repo),str(root),str(ROOT)],capture_output=True,text=True,timeout=60)
        self.assertEqual(r.returncode,128+signal.SIGTERM,r.stderr)
        entry=json.loads((root/'compat-manifest.json').read_text())['agents']['claude']['2.1.317']
        published=root/'claude/2.1.317/max-turns-error/stdout.jsonl'
        self.assertEqual(entry['cases']['max-turns-error']['files']['stdout.jsonl'],record.sha256(published.read_bytes()))
    def test_sigterm_during_version_probe_kills_its_descendants(self):
        # M0R7-04: version/help/schema/auth probes run in scopes too, so an interrupt kills their whole tree.
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);d=Path(t.name);repo=sandbox(d);root=repo/'tests/fixtures/protocol'
        pidfile=d/'probe.pid';script=d/'child.py';script.write_text(SLEEPER)
        driver=d/'driver.py';driver.write_text(DRIVER_PREAMBLE+'''
probe=[sys.executable,sys.argv[3],'version-probe',sys.argv[4],'block']
record.INSTALLED_VERSION['pi']=lambda:record.first_line(probe)
sys.argv=['record.py','--agents','pi'];sys.exit(record.main())
''')
        p=subprocess.Popen([sys.executable,str(driver),str(repo),str(root),str(script),str(pidfile)],stdout=subprocess.PIPE,stderr=subprocess.PIPE)
        self.addCleanup(lambda:p.poll() is None and p.kill())
        deadline=time.monotonic()+30
        while not pidfile.exists() and time.monotonic()<deadline:time.sleep(0.05)
        time.sleep(0.3);pid=int(pidfile.read_text());p.send_signal(signal.SIGTERM);out,err=p.communicate(timeout=60)
        still=record.alive(pid)
        if still:sigkill_gone_ok(pid)
        self.assertEqual(p.returncode,128+signal.SIGTERM,err.decode()[-2000:]);self.assertFalse(still)
    def test_sigterm_while_constructing_the_version_probe(self):
        # M0R8-01: the version probe runs before the recording; a signal while its Proc is built must still stop it.
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);d=Path(t.name);repo=sandbox(d);root=repo/'tests/fixtures/protocol'
        pidfile=d/'probe.pid';script=d/'child.py';script.write_text(SLEEPER)
        driver=d/'driver.py';driver.write_text(DRIVER_PREAMBLE+'''
import signal
probe=[sys.executable,sys.argv[3],'version-probe',sys.argv[4],'block'];real=os.set_blocking
def set_blocking(fd,flag):
    os.kill(os.getpid(),signal.SIGTERM);real(fd,flag)
def version():
    os.set_blocking=set_blocking
    try:return record.first_line(probe)
    finally:os.set_blocking=real
record.INSTALLED_VERSION['pi']=version
sys.argv=['record.py','--agents','pi'];sys.exit(record.main())
''')
        p=subprocess.run([sys.executable,str(driver),str(repo),str(root),str(script),str(pidfile)],capture_output=True,text=True,timeout=90)
        # Only scopes running this test's own child count (and are stopped): concurrent bundle runs have their own.
        def mine():
            scopes=subprocess.run(['systemctl','--user','list-units','hoh-recorder-*','--no-legend','--plain','--full'],capture_output=True,text=True).stdout
            return [line.split()[0] for line in scopes.splitlines() if str(script) in line]
        # The kernel decides at once: a scope still listed must already be empty. systemd removes the unit only after
        # it has seen the cgroup empty, a few ms after the recorder did, so the listing gets a bounded wait, unless a
        # scope still holds a process. Whatever happens, every unit seen and a probe still alive are stopped (TR-01).
        seen=set();occupied={};listed=[]
        try:
            base=record.require_scopes();listed=mine();seen.update(listed)
            occupied={unit:pids for unit in listed if (pids:=record.members(base/unit))}
            deadline=time.monotonic()+5
            while listed and not occupied and time.monotonic()<deadline:
                time.sleep(0.01);listed=mine();seen.update(listed)
        finally:
            try:  # the probe creates its pidfile before writing it: an empty one is not written yet (TR-02)
                pid=pidfile.read_text().strip() if pidfile.exists() else ''
                leaked=pid.isdigit() and record.alive(int(pid))
                if leaked:sigkill_gone_ok(int(pid))
            finally:
                for unit in seen:subprocess.run(['systemctl','--user','stop',unit],capture_output=True)
        self.assertEqual(p.returncode,128+signal.SIGTERM,p.stderr[-2000:]);self.assertEqual(occupied,{});self.assertEqual(listed,[])
        self.assertFalse(leaked)
    def test_version_probe_leaves_nothing_behind(self):
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);d=Path(t.name);script=d/'child.py';script.write_text(SLEEPER)
        self.assertEqual(record.first_line([sys.executable,str(script),'version-probe',str(d/'probe.pid')]),'9.9.9')
        pid=int((d/'probe.pid').read_text());still=record.alive(pid)
        if still:sigkill_gone_ok(pid)
        self.assertFalse(still)
    def test_signal_while_constructing_a_child(self):
        # M0R5-01: SIGTERM arriving inside Proc() is handled only once the child is registered, so it is still stopped.
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);d=Path(t.name);repo=sandbox(d);root=repo/'tests/fixtures/protocol';info=d/'child.json'
        driver=d/'driver.py';driver.write_text(DRIVER_PREAMBLE+'''
import signal
root=Path(sys.argv[2]);info=Path(sys.argv[3]);real=os.set_blocking
def set_blocking(fd,flag):
    os.kill(os.getpid(),signal.SIGTERM);real(fd,flag)
def body(rec):
    cwd=record.workdir();os.set_blocking=set_blocking
    try:record.Proc(['sleep','60'],cwd)
    finally:
        os.set_blocking=real
        info.write_text(json.dumps({'pids':[p.p.pid for p in record.LIVE],'cwd':str(cwd)}))
record.AGENTS['pi']=body;record.INSTALLED_VERSION['pi']=lambda:'1.5.0';record.binaries=lambda name:{}
record.record('pi',root)
''')
        r=subprocess.run([sys.executable,str(driver),str(repo),str(root),str(info)],capture_output=True,text=True,timeout=60)
        child=json.loads(info.read_text());self.assertEqual(len(child['pids']),1,r.stderr)
        self.assertFalse(record.alive(child['pids'][0]),r.stderr[-2000:]);self.assertFalse(Path(child['cwd']).exists())
        self.assertIn('Terminated',r.stderr);self.assertFalse(any((root/'pi').glob('.recording-*')))
    def test_interrupt_still_rebuilds_manifest(self):
        # M0R5-03: an agent published before the interrupt must appear in the manifest with its new hashes.
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);d=Path(t.name);repo=sandbox(d);root=repo/'tests/fixtures/protocol'
        driver=d/'driver.py';driver.write_text(DRIVER_PREAMBLE+'''
root=Path(sys.argv[2]);src=Path(sys.argv[3])/'tests/fixtures/protocol/claude/2.1.317/max-turns-error'
def claude(rec):
    rec.save('max-turns-error',['claude'],(src/'stdin.txt').read_bytes(),(src/'stdout.jsonl').read_bytes(),b'',1,'x');(rec.dir/'help.txt').write_bytes(b'h')
def pi(rec):raise KeyboardInterrupt
record.AGENTS.update(claude=claude,pi=pi);record.INSTALLED_VERSION.update(claude=lambda:'2.1.317',pi=lambda:'1.5.0')
record.binaries=lambda name:{};sys.argv=['record.py','--agents','claude,pi']
sys.exit(record.main())
''')
        r=subprocess.run([sys.executable,str(driver),str(repo),str(root),str(ROOT)],capture_output=True,text=True,timeout=60)
        self.assertEqual(r.returncode,130,r.stderr)
        entry=json.loads((root/'compat-manifest.json').read_text())['agents']['claude']['2.1.317']
        published=root/'claude/2.1.317/max-turns-error/stdout.jsonl'
        self.assertEqual(entry['cases']['max-turns-error']['files']['stdout.jsonl'],record.sha256(published.read_bytes()))

@needs_scopes
class StagedPublication(unittest.TestCase):
    """M0R3-02: a version directory is replaced only by a complete, valid recording."""
    def setUp(self):
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup);self.root=Path(t.name)/'protocol';self.root.mkdir()
        self.failed=Path(t.name)/'failed'
        self.published=self.root/'pi/1.5.0';(self.published/'rpc-prompt').mkdir(parents=True)
        (self.published/'rpc-prompt/meta.json').write_text(json.dumps({'valid':True}));(self.published/'old-only.txt').write_text('old')
        self.case=FIXTURES/'pi/1.5.0/rpc-invalid-model'
    def recording(self):return record.Recording('pi','1.5.0',self.root,self.failed)
    def save_invalid_model(self,rec,valid=True):
        d=self.case;out=(d/'stdout.jsonl').read_bytes()
        if not valid:out=out.replace(b'"success":false',b'"success":true');assert b'"success":true' in out
        return rec.save('rpc-invalid-model',['pi'],(d/'stdin.txt').read_bytes(),out,b'',0,'test')
    def test_valid_recording_replaces_whole_directory(self):
        rec=self.recording();self.save_invalid_model(rec);rec.publish({'cli_version':'1.5.0','auth':'X'})
        self.assertEqual(sorted(p.name for p in self.published.iterdir()),['provenance.json','rpc-invalid-model'])
        meta=json.loads((self.published/'rpc-invalid-model/meta.json').read_text());self.assertTrue(meta['valid']);self.assertEqual(meta['problems'],[])
        self.assertEqual([p.name for p in (self.root/'pi').iterdir()],['1.5.0'])
    def test_invalid_case_keeps_published_fixtures(self):
        rec=self.recording();self.save_invalid_model(rec,valid=False)
        with self.assertRaises(record.RecordingFailed):rec.publish({})
        where=rec.abandon()
        self.assertEqual((self.published/'old-only.txt').read_text(),'old');self.assertFalse((self.published/'rpc-invalid-model').exists())
        self.assertFalse(json.loads((where/'rpc-invalid-model/meta.json').read_text())['valid']);self.assertEqual([p.name for p in (self.root/'pi').iterdir()],['1.5.0'])
    def test_blocked_case_keeps_published_fixtures(self):
        rec=self.recording();self.save_invalid_model(rec);rec.fail('auth','BLOCKED_AUTH')
        with self.assertRaises(record.RecordingFailed):rec.publish({})
        rec.abandon();self.assertTrue((self.published/'old-only.txt').exists())
    def test_record_failure_leaves_fixtures_and_manifest_entry(self):
        (self.root/'compat-manifest.json').write_text(json.dumps({'agents':{'pi':{'1.5.0':{'cli_version':'1.5.0','auth':'OLD','help_sha256':'h','entry_sha256':'e'}}}}))
        def body(rec):self.save_invalid_model(rec,valid=False)
        with patch.dict(record.AGENTS,{'pi':body}),patch.dict(record.INSTALLED_VERSION,{'pi':lambda:'1.5.0'}),patch.object(record,'binaries',lambda name:{'entry_sha256':'NEW'}),\
             patch.object(record,'REPO',self.root.parent):
            with self.assertRaises(record.RecordingFailed) as cm:record.record('pi',self.root)
        self.assertIn('published fixtures unchanged',str(cm.exception));self.assertTrue((self.published/'old-only.txt').exists())
        record.write_manifest(self.root)
        entry=json.loads((self.root/'compat-manifest.json').read_text())['agents']['pi']['1.5.0']
        self.assertEqual((entry['auth'],entry['entry_sha256']),('OLD','e'))
    def test_binary_change_during_recording_fails(self):
        hashes=iter([{'entry_sha256':'A'},{'entry_sha256':'B'}])
        def body(rec):self.save_invalid_model(rec);(rec.dir/'help.txt').write_bytes(b'help')
        with patch.dict(record.AGENTS,{'pi':body}),patch.dict(record.INSTALLED_VERSION,{'pi':lambda:'1.5.0'}),patch.object(record,'binaries',lambda name:next(hashes)),\
             patch.object(record,'REPO',self.root.parent):
            with self.assertRaises(record.RecordingFailed) as cm:record.record('pi',self.root)
        self.assertIn('binary changed',str(cm.exception));self.assertTrue((self.published/'old-only.txt').exists())
    def test_successful_record_writes_provenance_from_recording_time(self):
        def body(rec):self.save_invalid_model(rec);(rec.dir/'help.txt').write_bytes(b'help');rec.auth='AUTHENTICATED (live turn recorded)'
        with patch.dict(record.AGENTS,{'pi':body}),patch.dict(record.INSTALLED_VERSION,{'pi':lambda:'1.5.0'}),patch.object(record,'binaries',lambda name:{'entry_sha256':'A'}):
            record.record('pi',self.root)
        with patch.object(record,'binaries',side_effect=AssertionError('manifest must not re-measure binaries')):record.write_manifest(self.root)
        entry=json.loads((self.root/'compat-manifest.json').read_text())['agents']['pi']['1.5.0']
        self.assertEqual((entry['entry_sha256'],entry['help_sha256'],entry['auth']),('A',record.sha256(b'help'),'AUTHENTICATED (live turn recorded)'))
        self.assertEqual(list(entry['cases']),['rpc-invalid-model'])
    def test_record_keeps_directories_of_a_child_it_could_not_stop(self):
        # M0R7-02: a cwd is removed only once nothing registered can still be using it.
        made={}
        def body(rec):
            made['cwd']=record.workdir();made['p']=record.Proc(['sleep','30'],made['cwd']);raise RuntimeError('case failed')
        with patch.dict(record.AGENTS,{'pi':body}),patch.dict(record.INSTALLED_VERSION,{'pi':lambda:'1.5.0'}),patch.object(record,'binaries',lambda name:{}),\
             patch.object(record,'REPO',self.root.parent),patch.object(record.Proc,'terminate',side_effect=RuntimeError('cannot confirm')):
            with self.assertRaises(record.RecordingFailed):record.record('pi',self.root)
        self.assertTrue(made['cwd'].exists());self.assertIn(made['p'],record.LIVE)
        made['p'].terminate();shutil.rmtree(made['cwd']);record.TEMP_DIRS.clear()
    def test_record_removes_its_temporary_directories(self):
        made=[]
        def body(rec):made.append(record.workdir());made.append(record.tempdir('hoh-codex-home-'));rec.fail('auth','BLOCKED_AUTH')
        with patch.dict(record.AGENTS,{'pi':body}),patch.dict(record.INSTALLED_VERSION,{'pi':lambda:'1.5.0'}),patch.object(record,'binaries',lambda name:{}),\
             patch.object(record,'REPO',self.root.parent):
            with self.assertRaises(record.RecordingFailed):record.record('pi',self.root)
        self.assertEqual(len(made),2);self.assertFalse(any(d.exists() for d in made));self.assertEqual(record.TEMP_DIRS,[])
    def test_recover_after_kill_mid_publish(self):
        parent=self.root/'pi';self.published.rename(parent/'.replaced-1.5.0-123');(parent/'.recording-1.5.0-abc').mkdir()
        record.recover(parent);self.assertEqual([p.name for p in parent.iterdir()],['1.5.0']);self.assertTrue((self.published/'old-only.txt').exists())
        (parent/'.replaced-1.5.0-456').mkdir();record.recover(parent);self.assertEqual([p.name for p in parent.iterdir()],['1.5.0'])
    def test_manifest_recovers_interrupted_publish(self):
        # M0R4-02: a publish interrupted between its renames must not drop the version from the manifest.
        (self.published/'provenance.json').write_text(json.dumps({'cli_version':'1.5.0','auth':'A'}))
        self.published.rename(self.root/'pi/.replaced-1.5.0-999');record.write_manifest(self.root)
        self.assertIn('1.5.0',json.loads((self.root/'compat-manifest.json').read_text())['agents']['pi']);self.assertTrue(self.published.is_dir())
    def test_publish_exchanges_directories(self):
        a=self.root/'a';b=self.root/'b';a.mkdir();b.mkdir();(a/'x').write_text('a');(b/'x').write_text('b')
        record.exchange(a,b);self.assertEqual(((a/'x').read_text(),(b/'x').read_text()),('b','a'))
    def test_corrupt_previous_manifest_is_rebuilt(self):
        # M0R4-03: a truncated manifest from an interrupted write does not block rebuilding it.
        (self.published/'provenance.json').write_text(json.dumps({'cli_version':'1.5.0','auth':'A','entry_sha256':'e'}))
        (self.root/'compat-manifest.json').write_text('{"agents": {"pi": {')
        record.write_manifest(self.root)
        self.assertEqual(json.loads((self.root/'compat-manifest.json').read_text())['agents']['pi']['1.5.0']['entry_sha256'],'e')
        self.assertEqual(sorted(p.name for p in self.root.iterdir()),['compat-manifest.json','pi'])
    def test_failed_exchange_keeps_the_new_recording(self):
        # M0R5-05: a publish that fails before the swap keeps the new recording as failure evidence.
        rec=self.recording();self.save_invalid_model(rec)
        with patch.object(record,'exchange',side_effect=PermissionError(13,'Permission denied')):
            with self.assertRaises(PermissionError):rec.publish({'cli_version':'1.5.0'})
        where=rec.abandon();self.assertTrue(str(where).startswith(str(self.failed)),where)
        self.assertTrue((where/'rpc-invalid-model/meta.json').is_file());self.assertTrue((where/'provenance.json').is_file())
        self.assertTrue((self.published/'old-only.txt').exists())
    def test_s2b3_manifest_lists_only_the_agents_directories(self):
        # S2-b3: the family table's directory (families/<id>/reviewed-keys.json, S1-c) is no agent: a recording run
        # rebuilt the manifest with families/<id> as versions of an agent "families".
        (self.root/'families/pi-rpc-v1').mkdir(parents=True);(self.root/'families/pi-rpc-v1/reviewed-keys.json').write_text('{}')
        (self.root/'families.json').write_text('{}');record.write_manifest(self.root)
        self.assertEqual(sorted(json.loads((self.root/'compat-manifest.json').read_text())['agents']),['pi'])
    def test_manifest_ignores_staging_directories(self):
        (self.root/'pi/.recording-1.5.0-x/rpc-prompt').mkdir(parents=True);record.write_manifest(self.root)
        self.assertEqual(list(json.loads((self.root/'compat-manifest.json').read_text())['agents']['pi']),['1.5.0'])

if __name__=='__main__':unittest.main()
