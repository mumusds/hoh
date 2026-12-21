"""M4 pre-QA package PK9: tools/common.py terminate_group (COMMON-TERMGROUP, CR-069) and tools/agent_task.py's parent
session variables (LOW16-S1B-3). Synthetic processes only; every process a test starts is ended by its recorded pid and
start time, never by name."""
import os,signal,subprocess,sys,tempfile,threading,time,unittest
from pathlib import Path
from unittest.mock import patch
import helpers  # noqa: F401  (puts tools/ on sys.path)
import common
from common import Terminated,execute,install_interrupt_handlers,restore_handlers,terminate_group
import agent_task

def stat_fields(pid):
    """(state, pgid, start time) of `pid` from /proc, or None when it is gone."""
    try:data=Path(f'/proc/{pid}/stat').read_bytes()
    except (FileNotFoundError,ProcessLookupError):return None
    f=data[data.rfind(b')')+2:].split()
    return f[0].decode(),int(f[2]),int(f[19])

def alive(identity):
    """Whether the process recorded as (pid, start time) still exists and is not a zombie."""
    pid,start=identity;st=stat_fields(pid)
    return st is not None and st[2]==start and st[0]!='Z'

def end_if_alive(identity):
    """SIGKILL to the process recorded as (pid, start time) while it is still that process. One that exits between the
    check and the signal is already what this wants (FLAKE-51): ESRCH is not an error, every other error raises."""
    if alive(identity):
        try:os.kill(identity[0],signal.SIGKILL)
        except ProcessLookupError:pass

def leader_state(pid):
    """The leader as waitid sees it without reaping it: running, exited (unreaped) or reaped."""
    try:info=os.waitid(os.P_PID,pid,os.WEXITED|os.WNOHANG|os.WNOWAIT)
    except ChildProcessError:return 'reaped'
    return 'running' if info is None else 'exited'

# A member of the leader's group that ignores SIGTERM and says its pid through a file that appears whole (FLAKE-27).
MEMBER=('import os,signal,sys,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); p=sys.argv[1]; '
        'open(p+".tmp","w").write(str(os.getpid())); os.replace(p+".tmp",p); time.sleep(120)')

class Group:
    """A leader in its own session (it dies on SIGTERM) with one member in its group; `leader_exits` makes the leader
    exit by itself once the member is there."""
    def __init__(self,root,leader_exits=False):
        self.pidfile=root/'member.pid'
        leader=('import subprocess,sys,time\n'
                +f'subprocess.Popen([sys.executable,"-c",{MEMBER!r},{str(self.pidfile)!r}])\n'
                +('import os\nwhile not os.path.exists(%r):time.sleep(.01)\nsys.exit(0)\n'%str(self.pidfile) if leader_exits else 'time.sleep(120)\n'))
        self.proc=subprocess.Popen([sys.executable,'-c',leader],start_new_session=True,
                                   stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        self.leader=(self.proc.pid,stat_fields(self.proc.pid)[2]);self.member=None
        deadline=time.monotonic()+20
        while not self.pidfile.exists() and time.monotonic()<deadline:time.sleep(.01)
        if not self.pidfile.exists():
            self.close();raise AssertionError('the member did not start')
        pid=int(self.pidfile.read_text());st=stat_fields(pid)
        if st is None or st[1]!=self.proc.pid:
            self.close();raise AssertionError(f'the member {pid} is not in the group {self.proc.pid}: {st}')
        self.member=(pid,st[2])
    def close(self):
        """SIGKILL to what is still ours by pid and start time, the leader reaped, the member waited for (its parent
        is the reaper it was given)."""
        for ident in (self.member,self.leader):
            if ident:end_if_alive(ident)
        try:self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:pass
        deadline=time.monotonic()+10
        while self.member and alive(self.member) and time.monotonic()<deadline:time.sleep(.01)

def deny_member_kill(leaders):
    """Patches under which no SIGKILL reaches a member of a group led by one of `leaders()` other than the leader (as
    for a member in uninterruptible sleep): the group's SIGKILL reaches its leader only, and SIGKILL to a member by pid
    or through a pidfd is dropped. Everything else is real."""
    real_killpg,real_kill,real_pidfd=os.killpg,os.kill,signal.pidfd_send_signal
    def member(pid):
        st=stat_fields(pid)
        return st is not None and st[1] in leaders() and pid not in leaders()
    def killpg(target,sig):
        if target in leaders() and sig==signal.SIGKILL:
            if leader_state(target)=='running':real_kill(target,signal.SIGKILL)  # an unreaped child of this process
            return None
        return real_killpg(target,sig)
    def kill(pid,sig):
        if sig==signal.SIGKILL and member(pid):return None
        return real_kill(pid,sig)
    def pidfd_send_signal(fd,sig,*args,**kwargs):
        target=None
        for line in Path(f'/proc/self/fdinfo/{fd}').read_text().splitlines():
            if line.startswith('Pid:'):target=int(line.split()[1])
        if sig==signal.SIGKILL and target is not None and member(target):return None
        return real_pidfd(fd,sig,*args,**kwargs)
    return (patch.object(os,'killpg',killpg),patch.object(os,'kill',kill),
            patch.object(signal,'pidfd_send_signal',pidfd_send_signal))

class TerminateGroup(unittest.TestCase):
    """COMMON-TERMGROUP (CR-069, DC-FLAKE68 S1): the leader is not reaped before the group was killed, the group is
    proved empty, an unproved group is an error, and no killing signal goes to the number after the leader's reap."""
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='pk9-termgroup-');self.root=Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)
    def group(self,**kw):
        g=Group(self.root,**kw);self.addCleanup(g.close);return g

    def test_pk9_termgroup_leader_is_not_reaped_before_the_group_sigkill(self):
        g=self.group();pgid=g.proc.pid;real=os.killpg;at_kill=[]
        def spy(target,sig):
            if target==pgid and sig==signal.SIGKILL:at_kill.append((leader_state(pgid),g.proc.returncode))
            return real(target,sig)
        with patch.object(os,'killpg',spy):terminate_group(g.proc,grace=1.0)
        self.assertTrue(at_kill,f'no SIGKILL went to group {pgid} although member {g.member[0]} ignores SIGTERM')
        self.assertIn(at_kill[0][0],('running','exited'),
                      f'the leader {pgid} was already reaped when its group got SIGKILL ({at_kill}): the pgid was no '
                      'longer pinned, so the number could name another group')
        self.assertIsNone(at_kill[0][1],'Popen had reaped the leader before the group SIGKILL')
        with self.assertRaises(ProcessLookupError,msg=f'group {pgid} not empty after terminate_group returned'):
            os.killpg(pgid,0)
        self.assertFalse(alive(g.member),f'member {g.member[0]} alive after terminate_group returned')

    def test_pk9_termgroup_a_member_that_outlives_sigkill_is_an_error(self):
        g=self.group();pgid=g.proc.pid;outcome=None
        a,b,c=deny_member_kill(lambda:{pgid})
        with a,b,c,patch.object(common,'GROUP_EMPTY_TIMEOUT',0.5,create=True):
            try:terminate_group(g.proc,grace=0.3)
            except Exception as exc:outcome=exc  # the error type is the implementation's; its words name the group
        self.assertTrue(alive(g.member),'premise: the member outlived every SIGKILL')
        self.assertIsNotNone(outcome,f'terminate_group returned while member {g.member[0]} of group {pgid} was alive: '
                                     'an unproved group must be an error the caller sees')
        self.assertNotIsInstance(outcome,OSError,'an OSError reads as a spawn failure in run_check')
        self.assertIn(str(pgid),str(outcome))
        self.assertIn(str(g.member[0]),str(outcome),'the error names the member still in the group')

    def test_pk9_termgroup_a_reaped_leader_gets_no_killing_signal_by_number(self):
        g=self.group(leader_exits=True);pgid=g.proc.pid
        g.proc.wait(timeout=20)  # the caller reaped the leader; its member keeps the group
        self.assertTrue(alive(g.member),'premise: the member outlives the reaped leader')
        real=os.killpg;sent=[]
        def spy(target,sig):
            if target==pgid:sent.append(sig)
            return real(target,sig)
        with patch.object(os,'killpg',spy):terminate_group(g.proc,grace=0.3)
        self.assertEqual([s for s in sent if s!=0],[],
                         f'killing signals {sent} went to the number {pgid} after its leader was reaped')
        self.assertFalse(alive(g.member),f'member {g.member[0]} alive after terminate_group returned')
        with self.assertRaises(ProcessLookupError,msg=f'group {pgid} not empty after terminate_group returned'):
            os.killpg(pgid,0)

    def run_execute(self,argv,timeout,when_ready=None):
        """execute() in a thread, every member of its leader's group denied SIGKILL from the start; `when_ready` runs once
        the member is there. Returns (result, error, member identity, pgid)."""
        started=[];real_popen=subprocess.Popen;box={}
        def popen(*args,**kw):
            p=real_popen(*args,**kw);started.append(p);return p
        def run():
            try:box['result']=execute(argv,self.root,self.root/'out',self.root/'err',timeout,grace=0.3)
            except BaseException as exc:box['error']=exc
        a,b,c=deny_member_kill(lambda:{p.pid for p in started})
        with patch.object(subprocess,'Popen',popen),a,b,c,patch.object(common,'GROUP_EMPTY_TIMEOUT',0.5,create=True):
            t=threading.Thread(target=run);t.start()
            pidfile=self.root/'member.pid';deadline=time.monotonic()+20
            while not pidfile.exists() and time.monotonic()<deadline:time.sleep(.01)
            member=None
            if pidfile.exists():
                pid=int(pidfile.read_text());st=stat_fields(pid)
                if st is not None:member=(pid,st[2]);self.addCleanup(end_if_alive,member)
                if when_ready is not None:when_ready()
            t.join(60)
        self.assertIsNotNone(member,'the member did not start')
        self.assertFalse(t.is_alive(),'execute did not end')
        return box.get('result'),box.get('error'),member,started[0].pid

    def leader_argv(self):
        return [sys.executable,'-c',f'import subprocess,sys,time\nsubprocess.Popen([sys.executable,"-c",{MEMBER!r},'
                                    f'{str(self.root/"member.pid")!r}])\ntime.sleep(120)\n']

    def test_pk9_termgroup_execute_timeout_raises_an_unproved_group(self):
        # execute (run_check's command execution) passes the failure on instead of returning a timeout result.
        result,error,member,pgid=self.run_execute(self.leader_argv(),5.0)
        self.assertTrue(alive(member),'premise: the member outlived every SIGKILL')
        self.assertIsNone(result,f'execute returned {result} while member {member[0]} of group {pgid} was alive: an '
                                 'unproved group must be an error the caller sees')
        self.assertIsNotNone(error)
        self.assertNotIsInstance(error,OSError,'an OSError reads as a spawn failure in run_check')
        self.assertIn(str(pgid),str(error))

    def test_pk9_termgroup_execute_keeps_the_signal_first_and_notes_the_unproved_group(self):
        # DC-FLAKE68 A5: a signal that ends execute stays the outcome (run_check records 130 for it); the group that
        # could not be proved empty is attached to it as a note, never dropped.
        previous=install_interrupt_handlers()
        try:
            # Recorded by the handler, raised by execute's next poll; sent once the member runs and every SIGKILL to it
            # is denied.
            result,error,member,pgid=self.run_execute(self.leader_argv(),60.0,
                                                      when_ready=lambda:os.kill(os.getpid(),signal.SIGTERM))
        finally:restore_handlers(previous)
        self.assertIsNone(result)
        self.assertIsInstance(error,Terminated,f'the signal is no longer the outcome: {error!r}')
        self.assertTrue(alive(member),'premise: the member outlived every SIGKILL')
        notes=' '.join(getattr(error,'__notes__',()))
        self.assertIn(str(pgid),notes,f'the unproved group {pgid} is not named on the outcome: notes={notes!r}')

class ParentSessionVariables(unittest.TestCase):
    def test_pk9_low16_s1b_3_child_env_drops_the_parent_session_notes_and_cwd_variables(self):
        # LOW16-S1B-3: two more variables a parent Claude Code session gives its children (T11 S1-b launch plan).
        names=('CLAUDE_CODE_CHILD_NOTES_DIR','CLAUDE_CODE_HIDE_CWD')
        with patch.dict(os.environ,{n:'pk9-parent-value' for n in names}):
            env=agent_task.child_env('pk9-attempt')
        self.assertEqual(sorted(set(names)&env.keys()),[],'parent-session variables reach the delegated session')
        self.assertEqual(env[agent_task.PARENT_ENV],'pk9-attempt')

if __name__=='__main__':unittest.main()
