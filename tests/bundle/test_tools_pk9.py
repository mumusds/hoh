"""M4 pre-QA package PK9: tools/common.py terminate_group (COMMON-TERMGROUP, CR-069) and tools/agent_task.py's parent
session variables (LOW16-S1B-3). Synthetic processes only; every process a test starts is ended by its recorded pid and
start time, never by name."""
import _thread,contextlib,errno,io,json,os,platform,signal,stat,subprocess,sys,tempfile,threading,time,unittest
from pathlib import Path
from unittest.mock import patch
import helpers  # noqa: F401  (puts tools/ on sys.path)
from helpers import ROOT,init_repository
from jsonschema import Draft202012Validator
import common
from common import GroupNotProved,Terminated,execute,install_interrupt_handlers,restore_handlers,terminate_group
import agent_task
import release_gate
import run_check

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

GROUP_FLAG=4  # PIDFD_SIGNAL_PROCESS_GROUP, linux/pidfd.h (Linux >= 6.9)

def group_pidfd_supported():
    """Whether this kernel accepts PIDFD_SIGNAL_PROCESS_GROUP: signal 0 through a pidfd of this process with the flag
    answers EINVAL where it does not (any other answer means the flag was accepted)."""
    fd=os.pidfd_open(os.getpid())
    try:signal.pidfd_send_signal(fd,0,None,GROUP_FLAG)
    except OSError as exc:return exc.errno!=errno.EINVAL
    finally:os.close(fd)
    return True

P1=group_pidfd_supported()

def p1(test):
    """P1 (the leader's group pidfd) for `test`, which is skipped only where the kernel answers EINVAL for the flag."""
    if not P1:test.skipTest(f'the kernel answers EINVAL for PIDFD_SIGNAL_PROCESS_GROUP (uname -r {platform.release()})')
    return patch.object(common,'GROUP_PIDFD',True,create=True)

def p2():
    """P2 (the owned unreaped leader under Popen's reap lock), forced by the module switch on a kernel that has P1."""
    return patch.object(common,'GROUP_PIDFD',False,create=True)

def fd_target(fd):
    """The pid /proc/self/fdinfo names for pidfd `fd` (-1 once its process is reaped), or None."""
    for line in Path(f'/proc/self/fdinfo/{fd}').read_text().splitlines():
        if line.startswith('Pid:'):return int(line.split()[1])
    return None

def until_exited(pid,bound=20.0):
    """Wait, without reaping it, until the child `pid` has exited (or was reaped)."""
    deadline=time.monotonic()+bound
    while leader_state(pid)=='running':
        if time.monotonic()>=deadline:raise AssertionError(f'the leader {pid} did not exit within {bound} s')
        time.sleep(.01)

def reap_in_other_thread(proc):
    """Another thread's Popen.poll(), as test_live_adapter's main thread runs beside its formal terminate_group thread,
    run to its end now: it reaps the leader when it may (the leader has exited and nothing holds Popen's reap lock)."""
    t=threading.Thread(target=proc.poll);t.start();t.join(10)

class Wire:
    """Every signal terminate_group sends, in order: ('killpg'|'kill', target, signal, the leader's state then) by
    number, ('pidfd', the pidfd's pid, signal, flags) through a pidfd. `hook(kind, signal)` runs first (an injected
    interleaving). A nonzero signal by number after the leader's reap is recorded and dropped, never sent (the number
    may name another group by then); `drop(pid)` drops nonzero signals to the pids it names; after the reap `alias` says
    which real group a number's signal 0 asks (the reuse model)."""
    def __init__(self,proc,hook=None,drop=lambda pid:False,alias=lambda target:target):
        self.proc=proc;self.hook=hook;self.drop=drop;self.alias=alias;self.sent=[]
        self.real=(os.killpg,os.kill,signal.pidfd_send_signal)
    def state(self):
        if self.proc is None:return 'none'
        return 'reaped' if self.proc.returncode is not None else leader_state(self.proc.pid)
    def killpg(self,target,sig):
        if self.hook:self.hook('killpg',sig)
        state=self.state();self.sent.append(('killpg',target,int(sig),state))
        if state=='reaped':
            if sig:return None
            target=self.alias(target)
        if sig and self.drop(target):return None
        return self.real[0](target,sig)
    def kill(self,pid,sig):
        if self.hook:self.hook('kill',sig)
        state=self.state();self.sent.append(('kill',pid,int(sig),state))
        if sig and (state=='reaped' or self.drop(pid)):return None
        return self.real[1](pid,sig)
    def pidfd(self,fd,sig,siginfo=None,flags=0):
        if self.hook:self.hook('pidfd',sig)
        target=fd_target(fd);self.sent.append(('pidfd',target,int(sig),flags))
        if sig and self.drop(target):return None
        return self.real[2](fd,sig,siginfo,flags)
    def patches(self):
        return (patch.object(os,'killpg',self.killpg),patch.object(os,'kill',self.kill),
                patch.object(signal,'pidfd_send_signal',self.pidfd))
    def by_number(self):
        return [s for s in self.sent if s[0]!='pidfd']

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
        flags=args[1] if len(args)>1 else kwargs.get('flags',0)
        if sig==signal.SIGKILL and flags&GROUP_FLAG:
            # P1's group SIGKILL through the leader's pidfd (DC-PK9-TERMGROUP) reaches the leader only, as the killpg
            # branch above does: only terminate_group sends with this flag here.
            try:real_pidfd(fd,signal.SIGKILL)
            except ProcessLookupError:pass
            return None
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
        # P2 sends by number while the leader is unreaped; P1 sends no number at all (GroupPins below).
        with patch.object(os,'killpg',spy),p2():terminate_group(g.proc,grace=1.0)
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
        wire=Wire(g.proc);_,kill,pidfd=wire.patches()
        # NO PIN (DC-PK9-TERMGROUP I1): no pidfd from before the reap, so nothing can address the original group.
        with patch.object(os,'killpg',spy),kill,pidfd,self.assertRaises(GroupNotProved) as raised:
            terminate_group(g.proc,grace=0.3)
        self.assertEqual([s for s in sent if s!=0],[],
                         f'killing signals {sent} went to the number {pgid} after its leader was reaped')
        self.assertEqual((sent,wire.sent),([],[]),'NO PIN sends nothing, signal 0 included')
        self.assertIn(str(pgid),str(raised.exception))
        self.assertIn(str(g.member[0]),str(raised.exception),'the error names the process found in the group')
        self.assertTrue(alive(g.member),'NO PIN signalled the member')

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

def member_leader_argv(root,leader_exits=False,member=MEMBER):
    """A leader that starts a MEMBER (its pid in root/member.pid) and sleeps, or exits once the member is there."""
    pidfile=str(root/'member.pid')
    return [sys.executable,'-c',f'import os,subprocess,sys,time\nsubprocess.Popen([sys.executable,"-c",{member!r},{pidfile!r}])\n'
            +(f'while not os.path.exists({pidfile!r}):time.sleep(.01)\nsys.exit(0)\n' if leader_exits else 'time.sleep(120)\n')]

class GroupPins(unittest.TestCase):
    """DC-PK9-TERMGROUP: terminate_group sends nothing to a group number or a member pid unless the original group is
    pinned at that moment: P1 the leader's group pidfd, P2 the owned unreaped leader under Popen's reap lock; NO PIN
    sends nothing (PK9-R-100, PK9-R-101). execute's outcome order (I3, PK9-R-102) and its own cleanup (I4, PK9-R-103)."""
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='pk9-pins-');self.root=Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)
    def group(self,**kw):
        g=Group(self.root,**kw);self.addCleanup(g.close);return g
    def spawned(self,popen_class=None):
        """A patch of subprocess.Popen that records what execute starts; each is ended by its pid and start time and
        waited for at cleanup, also when the test fails."""
        real=subprocess.Popen;started=[];test=self
        class Recorded(popen_class or real):
            def __init__(self,*args,**kwargs):
                super().__init__(*args,**kwargs);started.append(self)
                test.addCleanup(self.wait,10);test.addCleanup(end_if_alive,(self.pid,stat_fields(self.pid)[2]))
        return patch.object(subprocess,'Popen',Recorded),started
    def member(self):
        """The member a member_leader_argv leader started, ended by its pid and start time at cleanup."""
        pidfile=self.root/'member.pid';deadline=time.monotonic()+20
        while not pidfile.exists() and time.monotonic()<deadline:time.sleep(.01)
        self.assertTrue(pidfile.exists(),'the member did not start')
        pid=int(pidfile.read_text());st=stat_fields(pid)
        self.assertIsNotNone(st,f'the member {pid} ended before it was recorded')
        self.addCleanup(end_if_alive,(pid,st[2]));return pid,st[2]

    # PK9-R-100: another thread reaps the leader between terminate_group's look at it and a signal.
    def concurrent_reap(self,pin,before,numbers):
        """Another thread's Popen.poll() runs to its end right before the group's TERM (`before`; the leader exited
        before the call) or right before its KILL (the leader dies of the TERM). No signal by number after a reap;
        `numbers` False: no signal by number at all."""
        g=self.group(leader_exits=before==signal.SIGTERM);pgid=g.proc.pid
        if before==signal.SIGTERM:until_exited(pgid)
        injected=[]
        def hook(kind,sig):
            if sig==before and not injected:
                if before==signal.SIGKILL:until_exited(pgid)
                reap_in_other_thread(g.proc);injected.append((kind,g.proc.returncode))
        wire=Wire(g.proc,hook);a,b,c=wire.patches()
        with pin,a,b,c:terminate_group(g.proc,grace=0)
        if not numbers:self.assertEqual(wire.by_number(),[],f'P1 sent signals by number: {wire.sent}')
        after=[s for s in wire.by_number() if s[2] and s[3]=='reaped']
        self.assertEqual(after,[],f'signals by number after the leader {pgid} was reaped (the number was no longer '
                                  f'pinned): {wire.sent}')
        self.assertTrue(injected,f'no {signal.Signals(before).name} was sent: {wire.sent}')
        self.assertFalse(alive(g.member),f'member {g.member[0]} alive after terminate_group returned')
        with self.assertRaises(ProcessLookupError,msg=f'group {pgid} not empty after terminate_group returned'):
            os.killpg(pgid,0)
        return wire,injected

    def test_pk9_f1_r100_p2_a_reap_attempt_before_the_term_finds_the_leader_pinned(self):
        _,injected=self.concurrent_reap(p2(),signal.SIGTERM,numbers=True)
        self.assertEqual(injected,[('killpg',None)],'the other thread reaped the leader while P2 held it')

    def test_pk9_f1_r100_p2_a_reap_attempt_before_the_kill_finds_the_leader_pinned(self):
        _,injected=self.concurrent_reap(p2(),signal.SIGKILL,numbers=True)
        self.assertEqual(injected,[('killpg',None)],'the other thread reaped the leader while P2 held it')

    def test_pk9_f1_r100_p1_a_reap_before_the_term_is_harmless(self):
        wire,injected=self.concurrent_reap(p1(self),signal.SIGTERM,numbers=False)
        self.assertEqual([k for k,_ in injected],['pidfd']);self.assertIsNotNone(injected[0][1],'premise: the reap ran')
        self.assertTrue(all(s[3]==GROUP_FLAG for s in wire.sent),f'a pidfd signal without the group flag: {wire.sent}')

    def test_pk9_f1_r100_p1_a_reap_before_the_kill_is_harmless(self):
        wire,injected=self.concurrent_reap(p1(self),signal.SIGKILL,numbers=False)
        self.assertEqual([k for k,_ in injected],['pidfd']);self.assertIsNotNone(injected[0][1],'premise: the reap ran')
        self.assertTrue(all(s[3]==GROUP_FLAG for s in wire.sent),f'a pidfd signal without the group flag: {wire.sent}')

    # PK9-R-101: a number reused after the leader's reap.
    def reuse_model(self,pin,reaped_before):
        """Codex's model (pk9-review-codex-evidence/probes.py:143-177), two real groups: once the first leader is reaped
        its number names the second group: /proc's pgid of the second group's member and killpg(number, 0) answer for
        it. Nothing reaches the second group. Returns the GroupNotProved (or None), the wire and the pids whose pgid was
        read after the reap."""
        first=subprocess.Popen([sys.executable,'-c','pass'],start_new_session=True,
                               stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        self.addCleanup(first.wait,10)
        until_exited(first.pid)
        if reaped_before:first.wait(timeout=20)
        second=self.group();number=first.pid;others={second.proc.pid,second.member[0]}
        real_pgid_of=common._pgid_of;read_after_reap=[]
        def pgid_of(pid):
            value=real_pgid_of(pid)
            if first.returncode is not None:
                read_after_reap.append(pid)
                if value==second.proc.pid:return number
            return value
        wire=Wire(first,drop=lambda pid:pid in others,alias=lambda target:second.proc.pid if target==number else target)
        a,b,c=wire.patches();outcome=None
        with pin,a,b,c,patch.object(common,'_pgid_of',pgid_of):
            try:terminate_group(first,grace=0,empty_timeout=0.25)
            except GroupNotProved as exc:outcome=exc
        hits=[s for s in wire.sent if (s[0]!='killpg' and s[2] and s[1] in others) or (s[0]=='killpg' and s[2] and s[3]=='reaped')]
        self.assertEqual(hits,[],f'signals for the second group, which reused the number {number}: {wire.sent}')
        self.assertTrue(alive(second.member),'the second group lost its member')
        return outcome,wire,read_after_reap

    def test_pk9_f1_r101_a_leader_reaped_before_the_call_is_no_pin_and_unproved(self):
        outcome,wire,_=self.reuse_model(contextlib.nullcontext(),reaped_before=True)
        self.assertEqual(wire.sent,[],'NO PIN sends nothing, signal 0 included')
        self.assertIsInstance(outcome,GroupNotProved,'a process /proc shows in the group must leave it unproved')
        self.assertIn('not addressable',str(outcome))

    def test_pk9_f1_r101_p1_no_number_path_after_the_reap(self):
        outcome,wire,read=self.reuse_model(p1(self),reaped_before=False)
        self.assertEqual(wire.by_number(),[],f'P1 sent signals by number: {wire.sent}')
        self.assertEqual(read,[],'P1 read a pgid number after the reap')
        self.assertTrue(all(s[3]==GROUP_FLAG for s in wire.sent),f'a pidfd signal without the group flag: {wire.sent}')
        self.assertIsNone(outcome,'P1 proves the original group empty through its pidfd')

    def test_pk9_f1_r101_p2_nothing_after_the_reap(self):
        outcome,wire,read=self.reuse_model(p2(),reaped_before=False)
        self.assertEqual([s for s in wire.sent if s[0]=='pidfd' or s[3]=='reaped'],[],
                         f'P2 sent after the reap or through a pidfd: {wire.sent}')
        self.assertEqual(read,[],'P2 read a pgid number after the reap')
        self.assertIsNone(outcome,'P2 sees no member before the reap (a kill and scan, A1-1)')

    # NO PIN and P2 without the reap lock: nothing is sent.
    def test_pk9_f1_no_pin_an_empty_group_returns_and_sends_nothing(self):
        leader=subprocess.Popen([sys.executable,'-c','pass'],start_new_session=True)
        leader.wait(timeout=20)
        wire=Wire(leader);a,b,c=wire.patches()
        with a,b,c:terminate_group(leader,grace=0.3)
        self.assertEqual(wire.sent,[],'NO PIN sends nothing, signal 0 included')

    def test_pk9_f1_no_pin_an_incomplete_scan_is_unproved(self):
        leader=subprocess.Popen([sys.executable,'-c','pass'],start_new_session=True)
        leader.wait(timeout=20)
        real=common._pgid_of;me=os.getpid()
        def unreadable(pid):
            if pid==me:raise PermissionError(errno.EACCES,'injected')
            return real(pid)
        wire=Wire(leader);a,b,c=wire.patches()
        with a,b,c,patch.object(common,'_pgid_of',unreadable),self.assertRaises(GroupNotProved,msg='an incomplete scan proved nothing'):
            terminate_group(leader,grace=0.3)
        self.assertEqual(wire.sent,[],'NO PIN sends nothing, signal 0 included')

    def test_pk9_f1_p2_without_the_reap_lock_sends_nothing(self):
        g=self.group();lock=g.proc._waitpid_lock
        wire=Wire(g.proc);a,b,c=wire.patches()
        lock.acquire()  # held by someone else: a Popen.wait() blocked on the leader
        try:
            with p2(),a,b,c,self.assertRaises(GroupNotProved,msg='P2 cannot pin without the reap lock'):
                terminate_group(g.proc,grace=0,empty_timeout=0.2)
        finally:lock.release()
        self.assertEqual(wire.by_number(),[],f'signals by number without the reap lock: {wire.sent}')
        self.assertTrue(alive(g.member),'the member was signalled')

    # I3 (PK9-R-102): the in-flight work exception, else a recorded signal, else the unproved group; lower ones as notes.
    def test_pk9_f1_r102_a_signal_recorded_in_the_timeout_cleanup_outranks_the_unproved_group(self):
        spawn,started=self.spawned();real=common.terminate_group;pidfile=self.root/'member.pid'
        def cleanup(*args,**kwargs):
            deadline=time.monotonic()+20
            while not pidfile.exists() and time.monotonic()<deadline:time.sleep(.01)
            signal.raise_signal(signal.SIGTERM)  # recorded by execute's handlers inside the timeout cleanup
            return real(*args,**kwargs)
        a,b,c=deny_member_kill(lambda:{p.pid for p in started})
        record=install_interrupt_handlers();error=None
        try:
            with spawn,a,b,c,patch.object(common,'terminate_group',cleanup),patch.object(common,'GROUP_EMPTY_TIMEOUT',0.5,create=True):
                try:execute(member_leader_argv(self.root),self.root,self.root/'out',self.root/'err',0.5,grace=0.3)
                except BaseException as exc:error=exc
        finally:restore_handlers(record)
        member=self.member()
        self.assertEqual(record.received,[signal.SIGTERM],'premise: the SIGTERM was recorded in the cleanup')
        self.assertTrue(alive(member),'premise: the member outlived every SIGKILL')
        self.assertIsInstance(error,Terminated,f'the unproved group outranked the recorded signal: {error!r}')
        notes=' '.join(getattr(error,'__notes__',()))
        self.assertIn('GroupNotProved',notes);self.assertIn(str(started[0].pid),notes)

    def test_pk9_f1_r102_a_work_exception_keeps_a_recorded_signal_as_a_note(self):
        spawn,started=self.spawned()
        def notify():
            signal.raise_signal(signal.SIGTERM);raise RuntimeError('on_spawn failed')
        record=install_interrupt_handlers()
        try:
            with spawn,self.assertRaises(RuntimeError) as raised:
                execute([sys.executable,'-c','import time;time.sleep(60)'],self.root,self.root/'out',self.root/'err',10,
                        grace=0.3,on_spawn=notify)
        finally:restore_handlers(record)
        notes=' '.join(getattr(raised.exception,'__notes__',()))
        self.assertIn('SIGTERM',notes,'the recorded signal is not on the work exception')
        self.assertIsNotNone(started[0].returncode,'the group was not cleaned')

    # I4 (PK9-R-103): this call's cleanup ran or not, never the exception's type.
    def test_pk9_f1_r103_an_on_spawn_group_not_proved_still_cleans_this_group(self):
        spawn,started=self.spawned()
        def notify():raise GroupNotProved('from another group')
        with spawn,self.assertRaises(GroupNotProved) as raised:
            execute([sys.executable,'-c','import time;time.sleep(60)'],self.root,self.root/'out',self.root/'err',10,
                    grace=0.3,on_spawn=notify)
        self.assertIn('from another group',str(raised.exception))
        self.assertIsNotNone(started[0].returncode,"this call's group was never cleaned: its leader runs on")
        with self.assertRaises(ProcessLookupError,msg='the group was not proved empty'):os.killpg(started[0].pid,0)

    # I2: the pin opened at spawn reaches the group after communicate reaped the leader.
    def signal_after_communicate(self,pin):
        """execute's signal-after-communicate path: communicate reaps the leader (it exits once its member runs), then a
        SIGTERM is recorded and execute's next poll raises it, its cleanup finding the leader reaped."""
        wire=Wire(None);test=self;box={}
        class Late(subprocess.Popen):
            def __init__(self,*args,**kwargs):
                super().__init__(*args,**kwargs);wire.proc=self
            def communicate(self,*args,**kwargs):
                result=super().communicate(*args,**kwargs)
                box['member']=test.member()  # recorded before the cleanup can end it
                signal.raise_signal(signal.SIGTERM);return result
        spawn,started=self.spawned(Late);a,b,c=wire.patches()
        record=install_interrupt_handlers();error=None
        try:
            with spawn,pin,a,b,c:
                try:execute(member_leader_argv(self.root,leader_exits=True),self.root,self.root/'out',self.root/'err',30,grace=0.3)
                except BaseException as exc:error=exc
        finally:restore_handlers(record)
        self.assertIsInstance(error,Terminated,f'the signal is not the outcome: {error!r}')
        return error,wire,box['member'],started[0].pid

    def test_pk9_f1_i2_p1_the_spawn_pin_cleans_the_group_after_communicate(self):
        error,wire,member,pgid=self.signal_after_communicate(p1(self))
        self.assertEqual(wire.by_number(),[],f'P1 sent signals by number: {wire.sent}')
        self.assertTrue(wire.sent and all(s[3]==GROUP_FLAG for s in wire.sent),
                        f'the group was not addressed through the spawn pin with the group flag: {wire.sent}')
        self.assertFalse(alive(member),f'member {member[0]} alive after execute returned')
        self.assertEqual(getattr(error,'__notes__',[]),[],'the group was proved empty, yet a note says otherwise')
        with self.assertRaises(ProcessLookupError,msg=f'group {pgid} not empty after execute returned'):os.killpg(pgid,0)

    def test_pk9_f1_i2_without_p1_after_communicate_is_no_pin_noted(self):
        error,wire,member,pgid=self.signal_after_communicate(p2())
        self.assertEqual(wire.sent,[],'NO PIN sends nothing, signal 0 included')
        self.assertTrue(alive(member),'NO PIN signalled the member')
        notes=' '.join(getattr(error,'__notes__',()))
        self.assertIn('GroupNotProved',notes);self.assertIn(str(pgid),notes)

# DC-PK9-TERMGROUP Amendment 1 (A1-1): what terminate_group returns. Only P1 proves the original group empty; P2 and
# NO PIN kill (P2) and scan, and only say that no member was seen.
PROVED='proved empty'
KILLED_NO_MEMBER_SEEN='killed, no member seen'
NO_MEMBER_SEEN='nothing sent, no member seen'
CR_069=common.ROOT/'docs/cr/CR-069-check-group-termination-proof.md'

def live_in_group(pgid):
    """The pids /proc shows in process group `pgid` that are not zombies, read after the call under test returned."""
    found=[]
    for name in os.listdir('/proc'):
        if name.isdigit() and (st:=stat_fields(int(name))) is not None and st[1]==pgid and st[0]!='Z':found.append(int(name))
    return found

def open_pidfd_of(fd,pid):
    """Whether descriptor `fd` is still open as a pidfd of `pid`."""
    try:return fd_target(fd)==pid
    except FileNotFoundError:return False

def file_text(path,bound=20.0):
    """The text of `path` (written whole under another name, then renamed) once it appears."""
    deadline=time.monotonic()+bound
    while not path.exists():
        if time.monotonic()>=deadline:raise AssertionError(f'{path.name} did not appear within {bound} s')
        time.sleep(.01)
    return path.read_text()

# A member that, once SIGTERM reaches it, becomes a fork/exit chain: each process forks a same-group child and exits,
# so the group's members change all through the cleanup (PK9-R-202). Each forked process appends its pid to
# <pidfile>.pids; a chain nobody kills ends by itself after 30 s.
CHAIN_MEMBER=('import os,signal,sys,time\n'
              'go=[];signal.signal(signal.SIGTERM,lambda *a:go.append(1))\n'
              'p=sys.argv[1];log=os.open(p+".pids",os.O_WRONLY|os.O_APPEND|os.O_CREAT,0o600)\n'
              'open(p+".tmp","w").write(str(os.getpid()));os.replace(p+".tmp",p)\n'
              'while not go:time.sleep(.005)\n'
              'end=time.monotonic()+30\n'
              'while time.monotonic()<end:\n'
              '    if os.fork():os._exit(0)\n'
              '    os.write(log,b"%d\\n"%os.getpid());time.sleep(.002)\n')

# A leader whose forked child leaves the group for its own one in the same session (setpgid) and, on a byte from the
# test through fd argv[1], rejoins the original group (PK9-R-203); argv[2] is its pid file, <pidfile>.joined its group
# after the rejoin.
REJOIN=('import os,sys,time\n'
        'r=int(sys.argv[1]);p=sys.argv[2]\n'
        'if os.fork()==0:\n'
        '    old=os.getpgrp();os.setpgid(0,0)\n'
        '    open(p+".tmp","w").write(str(os.getpid()));os.replace(p+".tmp",p)\n'
        '    if os.read(r,1)==b"j":\n'
        '        os.setpgid(0,old)\n'
        '        open(p+".j","w").write(str(os.getpgrp()));os.replace(p+".j",p+".joined")\n'
        '    time.sleep(60);os._exit(0)\n'
        'time.sleep(60)\n')

# A leader that exits at once; its child m stays in the group and, on a byte from the test through fd argv[1], forks a
# same-group child n and exits: the group passes from m to n (PK9-R-202). argv[2] is m's pid file, <pidfile>.n n's.
HANDOFF=('import os,sys,time\n'
         'r=int(sys.argv[1]);p=sys.argv[2]\n'
         'if os.fork():os._exit(0)\n'
         'open(p+".tmp","w").write(str(os.getpid()));os.replace(p+".tmp",p)\n'
         'if os.read(r,1)==b"f":\n'
         '    if os.fork():os._exit(0)\n'
         '    open(p+".m","w").write(str(os.getpid()));os.replace(p+".m",p+".n")\n'
         'time.sleep(60)\n')

class AmendmentOne(unittest.TestCase):
    """DC-PK9-TERMGROUP Amendment 1 (PK9-R-200..206): only P1 claims the proof (A1-1); group_pin holds Popen's reap
    lock over its returncode check, pidfd_open and waitid and closes the pidfd on every exit before it hands it over
    (A1-2); precondition P0, checked where cheap: SIGCHLD ignored trusts no pin and uses no P2, and P2 re-reads the leader
    before each signal by number (A1-3); a signal recorded in the cleanup is a note whatever the exception (A1-4); the
    pin's tests (A1-5); the R-202/R-203 scenarios with real processes: proved under P1, documented limits under P2/NO PIN."""
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='pk9-a1-');self.root=Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)
    def group(self,**kw):
        g=Group(self.root,**kw);self.addCleanup(g.close);return g
    spawned=GroupPins.spawned
    member=GroupPins.member
    def leader(self,argv,**kw):
        """A leader in its own session, ended by its pid and start time and waited for at cleanup."""
        p=subprocess.Popen(argv,start_new_session=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,**kw)
        self.addCleanup(p.wait,10);self.addCleanup(end_if_alive,(p.pid,stat_fields(p.pid)[2]))
        return p
    def exited_leader(self):
        """A leader that exited and is not reaped yet (a zombie: a Popen.poll() would reap it)."""
        p=self.leader([sys.executable,'-c','pass']);until_exited(p.pid);return p

    # A1-1: P1 proves; P2 and NO PIN never claim it.
    def test_pk9_f2_a1_1_p1_returns_the_proof(self):
        g=self.group();pgid=g.proc.pid
        with p1(self):outcome=terminate_group(g.proc,grace=0.3)
        self.assertEqual(live_in_group(pgid),[],f'a live process in group {pgid} after P1 returned')
        self.assertEqual(outcome,PROVED,f'P1 (the group pidfd) does not say it proved the group empty: {outcome!r}')

    def test_pk9_f2_a1_1_p2_kills_and_scans_and_never_claims_the_proof(self):
        g=self.group()
        with p2():outcome=terminate_group(g.proc,grace=0.3)
        self.assertFalse(alive(g.member),'premise: P2 killed the member')
        self.assertEqual(outcome,KILLED_NO_MEMBER_SEEN,f'P2 (kill and scan) does not say what it did: {outcome!r}')

    def test_pk9_f2_a1_1_no_pin_sends_nothing_and_never_claims_the_proof(self):
        leader=self.exited_leader();leader.wait(timeout=20)
        wire=Wire(leader);a,b,c=wire.patches()
        with a,b,c:outcome=terminate_group(leader,grace=0.3)
        self.assertEqual(wire.sent,[],'NO PIN sends nothing, signal 0 included')
        self.assertEqual(outcome,NO_MEMBER_SEEN,f'NO PIN (a scan, nothing sent) does not say what it did: {outcome!r}')

    # A1-2 (PK9-R-200, PK9-R-205) and A1-5 (PK9-R-206): the pin.
    def test_pk9_f2_r200_a_poll_in_the_pin_window_cannot_reap_the_leader(self):
        leader=self.exited_leader();real_open=os.pidfd_open;window=[]
        def opening(pid):
            # Another thread's Popen.poll() between group_pin's returncode check and its pidfd_open, run to its end.
            reap_in_other_thread(leader);window.append((leader.returncode,leader_state(leader.pid)))
            return real_open(pid)
        with patch.object(os,'pidfd_open',opening):fd=common.group_pin(leader)
        if fd is not None:self.addCleanup(os.close,fd)
        self.assertEqual(window,[(None,'exited')],"another thread's Popen.poll() reaped the leader between group_pin's "
                                                   'returncode check and its pidfd_open: the number was free for reuse')
        self.assertIsNotNone(fd,'no pin although the leader was provably unreaped')
        self.assertEqual(fd_target(fd),leader.pid)

    def test_pk9_f2_r200_the_pin_never_addresses_a_child_that_reused_the_number(self):
        # Codex's model (pk9-review2-codex-evidence/recheck.py:180-211): once a poll in the pin window reaped the first
        # leader, its number names a same-parent child in another group (the second Group's leader), whose waitid passes.
        first=self.exited_leader();second=self.group();others={second.proc.pid,second.member[0]}
        real_open,real_waitid=os.pidfd_open,os.waitid
        def opening(pid):
            reap_in_other_thread(first)
            return real_open(second.proc.pid if first.returncode is not None else pid)
        def waitid(idtype,pid,options):
            return real_waitid(idtype,second.proc.pid if pid==first.pid and first.returncode is not None else pid,options)
        wire=Wire(first,drop=lambda pid:pid in others);a,b,c=wire.patches();outcome=None
        with p1(self),a,b,c,patch.object(os,'pidfd_open',opening),patch.object(os,'waitid',waitid):
            try:outcome=terminate_group(first,grace=0,empty_timeout=0.25)
            except GroupNotProved as exc:outcome=exc
        self.assertEqual([s for s in wire.sent if s[1] in others],[],
                         f'signals through a pin of the child that reused the number {first.pid}: {wire.sent}')
        self.assertTrue(alive(second.member),'the second group lost its member')
        self.assertEqual(outcome,PROVED,f'the first group was not proved empty through its own pin: {outcome!r}')

    def test_pk9_f2_r200_no_pin_while_another_holds_the_reap_lock(self):
        g=self.group();opened=[];real_open=os.pidfd_open
        def opening(pid):opened.append(pid);return real_open(pid)
        lock=g.proc._waitpid_lock;lock.acquire()  # held by someone else: a Popen.wait() blocked on the leader
        try:
            start=time.monotonic()
            with patch.object(os,'pidfd_open',opening):fd=common.group_pin(g.proc)
            took=time.monotonic()-start
        finally:lock.release()
        if fd is not None:os.close(fd)
        self.assertIsNone(fd,"group_pin pinned without Popen's reap lock: a Popen method could reap in its window")
        self.assertEqual(opened,[],"pidfd_open ran without Popen's reap lock")
        self.assertLess(took,5.0,"group_pin waited for Popen's reap lock without a short bound")

    def test_pk9_f2_r206_a_number_held_by_a_non_child_is_no_pin(self):
        # The model: the leader's number names a process this one did not start (the member, the leader's child), so
        # waitid answers ECHILD. The mutant without the waitid check (pk9-review2-codex-evidence/mut-skip-waitid.diff)
        # keeps that pidfd.
        g=self.group();member=g.member[0];real_open,real_waitid=os.pidfd_open,os.waitid;opened=[]
        def opening(pid):
            fd=real_open(member);opened.append(fd);return fd
        def waitid(idtype,pid,options):
            return real_waitid(idtype,member if pid==g.proc.pid else pid,options)
        with patch.object(os,'pidfd_open',opening),patch.object(os,'waitid',waitid):fd=common.group_pin(g.proc)
        if fd is not None:self.addCleanup(os.close,fd)
        self.assertIsNone(fd,f'group_pin kept a pidfd of {member}, which is not its child: the waitid identity check is gone')
        self.assertEqual(len(opened),1,'premise: the pidfd was opened')
        self.assertFalse(open_pidfd_of(opened[0],member),'the refused pidfd was left open')

    def test_pk9_f2_r205_an_interrupt_in_the_pin_window_closes_the_pidfd(self):
        g=self.group();real_open=os.pidfd_open;opened=[]
        def opening(pid):
            fd=real_open(pid);opened.append(fd);return fd
        def interrupted(*args):raise KeyboardInterrupt('injected between pidfd_open and waitid')
        with patch.object(os,'pidfd_open',opening),patch.object(os,'waitid',interrupted):
            with self.assertRaises(KeyboardInterrupt,msg='group_pin swallowed the interrupt'):common.group_pin(g.proc)
        self.assertEqual(len(opened),1,'premise: the pidfd was opened')
        leaked=open_pidfd_of(opened[0],g.proc.pid)
        if leaked:os.close(opened[0])  # the leaked pidfd of our own leader
        self.assertFalse(leaked,'group_pin left its pidfd open when the interrupt came before it handed the pidfd over')
        self.assertFalse(g.proc._waitpid_lock.locked(),"group_pin kept Popen's reap lock")

    # A1-3 (PK9-R-201): precondition P0.
    def test_pk9_f2_r201_sigchld_ignored_trusts_no_pin_and_sends_nothing(self):
        g=self.group();pgid=g.proc.pid
        fd=os.pidfd_open(pgid);self.addCleanup(os.close,fd)  # a pin opened while SIGCHLD was still at its default
        wire=Wire(g.proc);a,b,c=wire.patches();own=None
        previous=signal.signal(signal.SIGCHLD,signal.SIG_IGN)  # the kernel reaps children: P0 cannot hold
        try:
            own=common.group_pin(g.proc)
            if own is not None:os.close(own)
            with a,b,c:
                try:outcome=terminate_group(g.proc,grace=0,empty_timeout=0.2,pin=fd)
                except GroupNotProved as exc:outcome=exc
        finally:signal.signal(signal.SIGCHLD,previous)
        self.assertEqual(wire.sent,[],f'signals while SIGCHLD is ignored (precondition P0 cannot hold): {wire.sent}')
        self.assertIsNone(own,'group_pin pinned while SIGCHLD is ignored')
        self.assertIsInstance(outcome,GroupNotProved,f'the group is not addressable, yet {outcome!r}')
        self.assertIn('SIGCHLD',str(outcome))
        self.assertTrue(alive(g.leader) and alive(g.member),'a process of the group was signalled')

    def sigchld_ignored_timeout(self,pin):
        """execute's timeout cleanup while SIGCHLD is ignored (Codex's integration case, PK9-R-201)."""
        wire=Wire(None)
        class Seen(subprocess.Popen):
            def __init__(self,*args,**kwargs):
                super().__init__(*args,**kwargs);wire.proc=self
        spawn,started=self.spawned(Seen);a,b,c=wire.patches();error=None
        previous=signal.signal(signal.SIGCHLD,signal.SIG_IGN)
        try:
            with spawn,pin,a,b,c:
                try:execute([sys.executable,'-c','import time;time.sleep(60)'],self.root,self.root/'out',self.root/'err',0.3,grace=0.3)
                except BaseException as exc:error=exc
        finally:signal.signal(signal.SIGCHLD,previous)
        self.assertEqual(wire.sent,[],f'signals while SIGCHLD is ignored (precondition P0 cannot hold): {wire.sent}')
        self.assertIsInstance(error,GroupNotProved,f'{error!r}')
        self.assertIn('SIGCHLD',str(error))

    def test_pk9_f2_r201_p1_execute_timeout_with_sigchld_ignored_sends_nothing(self):
        self.sigchld_ignored_timeout(p1(self))

    def test_pk9_f2_r201_p2_execute_timeout_with_sigchld_ignored_sends_nothing(self):
        self.sigchld_ignored_timeout(p2())

    def outside_reaper(self,grace,deny):
        """P2 (forced) on a Group whose leader dies of the TERM (its member ignores it); an outside reaper -- os.waitpid
        on the leader's pid, which Popen's reap lock does not stop: precondition P0 broken -- takes the leader during
        P2's first /proc scan: after the TERM (grace > 0) or after the first KILL (grace 0, the member denied SIGKILL so
        a second KILL is due). Nothing may go by number after that."""
        g=self.group();pgid=g.proc.pid;real_listdir=os.listdir;reaped=[]
        def listing(path):
            if path=='/proc' and not reaped:
                until_exited(pgid);reaped.append(os.waitpid(pgid,0)[0])
            return real_listdir(path)
        with contextlib.ExitStack() as stack:
            stack.enter_context(p2())
            if deny:
                for cm in deny_member_kill(lambda:{pgid}):stack.enter_context(cm)
            wire=Wire(g.proc)
            for cm in wire.patches():stack.enter_context(cm)
            stack.enter_context(patch.object(os,'listdir',listing))
            try:outcome=terminate_group(g.proc,grace=grace,empty_timeout=0.5)
            except GroupNotProved as exc:outcome=exc
        self.assertEqual(reaped,[pgid],'premise: the outside reaper took the leader')
        self.assertEqual([s for s in wire.by_number() if s[3]=='reaped'],[],
                         f'signals by number after an outside reaper took the leader {pgid}: {wire.sent}')
        self.assertIsInstance(outcome,GroupNotProved,f'P2 went on after the leader was reaped outside Popen: {outcome!r}')
        self.assertIn('P0',str(outcome))

    def test_pk9_f2_r201_p2_no_kill_by_number_after_an_outside_reap_following_the_term(self):
        self.outside_reaper(0.5,deny=False)

    def test_pk9_f2_r201_p2_no_second_kill_by_number_after_an_outside_reap(self):
        self.outside_reaper(0,deny=True)

    # A1-4 (PK9-R-204): a signal recorded during the cleanup is a note, whatever the in-flight exception.
    def recorded_in_cleanup(self,pin,argv,deny=False):
        """execute with a SIGHUP recorded in on_spawn (its next poll raises Terminated('SIGHUP')) and a SIGTERM recorded
        inside the cleanup that follows (Codex's integration case). Returns (error, record, leader pid)."""
        spawn,started=self.spawned();real=common.terminate_group;pidfile=self.root/'member.pid'
        def cleanup(*args,**kwargs):
            if deny:file_text(pidfile)
            signal.raise_signal(signal.SIGTERM);return real(*args,**kwargs)
        record=install_interrupt_handlers();error=None
        try:
            with contextlib.ExitStack() as stack:
                for cm in (spawn,pin,patch.object(common,'terminate_group',cleanup),patch.object(common,'GROUP_EMPTY_TIMEOUT',0.5,create=True),
                           *(deny_member_kill(lambda:{p.pid for p in started}) if deny else ())):
                    stack.enter_context(cm)
                try:execute(argv,self.root,self.root/'out',self.root/'err',30,grace=0.3,
                            on_spawn=lambda:signal.raise_signal(signal.SIGHUP))
                except BaseException as exc:error=exc
        finally:restore_handlers(record)
        return error,record,started[0].pid

    def test_pk9_f2_r204_a_signal_recorded_in_the_cleanup_is_noted_on_an_in_flight_terminated(self):
        for name,pin in (('P1',lambda:p1(self)),('P2',p2)):
            with self.subTest(name):
                error,record,_=self.recorded_in_cleanup(pin(),[sys.executable,'-c','import time;time.sleep(60)'])
                self.assertEqual(record.received,[signal.SIGHUP,signal.SIGTERM],'premise: SIGHUP, then SIGTERM in the cleanup')
                self.assertIsInstance(error,Terminated,f'the first signal is no longer the outcome: {error!r}')
                self.assertEqual(str(error),'SIGHUP')
                notes=getattr(error,'__notes__',[])
                self.assertEqual(notes,['Terminated: SIGTERM'],
                                 f'the SIGTERM recorded in the cleanup is lost, or the SIGHUP the exception names repeated: {notes}')

    def test_pk9_f2_r204_a_cleanup_signal_and_an_unproved_group_are_both_noted(self):
        error,record,pgid=self.recorded_in_cleanup(contextlib.nullcontext(),member_leader_argv(self.root),deny=True)
        member=self.member()
        self.assertTrue(alive(member),'premise: the member outlived every SIGKILL')
        self.assertEqual(record.received,[signal.SIGHUP,signal.SIGTERM],'premise: SIGHUP, then SIGTERM in the cleanup')
        self.assertIsInstance(error,Terminated,f'the first signal is no longer the outcome: {error!r}')
        notes=getattr(error,'__notes__',[])
        self.assertTrue(any(n.startswith('GroupNotProved') and str(pgid) in n for n in notes),f'no unproved group note: {notes}')
        self.assertIn('Terminated: SIGTERM',notes,f'the SIGTERM recorded in the cleanup is lost: {notes}')

    # PK9-R-202 and PK9-R-203 with real processes: P1 proves the group empty; under P2 and NO PIN they are the limits
    # CR-069 names, never claimed as fixed.
    def rejoin_group(self):
        """A REJOIN leader. Returns (leader, the outside process's identity, the trigger's write end, its pid file)."""
        r,w=os.pipe();self.addCleanup(os.close,w);pidfile=self.root/'outside.pid'
        try:leader=self.leader([sys.executable,'-c',REJOIN,str(r),str(pidfile)],pass_fds=(r,))
        finally:os.close(r)
        pid=int(file_text(pidfile));st=stat_fields(pid)
        self.assertIsNotNone(st,f'the outside process {pid} ended before it was recorded')
        outside=(pid,st[2]);self.addCleanup(end_if_alive,outside)
        self.assertEqual(st[1],pid,'premise: the outside process left the group for its own')
        return leader,outside,w,pidfile

    def test_pk9_f2_r202_p1_a_fork_exit_chain_in_the_cleanup_leaves_no_live_member(self):
        pin=p1(self);pidfile=self.root/'member.pid'
        leader=self.leader([sys.executable,'-c',f'import subprocess,sys,time\nsubprocess.Popen([sys.executable,"-c",'
                            f'{CHAIN_MEMBER!r},{str(pidfile)!r}])\ntime.sleep(60)\n'])
        pgid=leader.pid;member=int(file_text(pidfile))
        # Whatever the outcome, the chain never outlives the test: SIGKILL to the original group through a pidfd of
        # its leader, opened while the leader is our unreaped child.
        fd=os.pidfd_open(pgid);self.addCleanup(os.close,fd)
        def stop_chain():
            end=time.monotonic()+10
            while time.monotonic()<end:
                try:signal.pidfd_send_signal(fd,signal.SIGKILL,None,GROUP_FLAG)
                except ProcessLookupError:return
                time.sleep(.02)
        self.addCleanup(stop_chain)
        self.assertEqual(stat_fields(member)[1],pgid,'premise: the member is in the group')
        with pin:outcome=terminate_group(leader,grace=0.3)
        chain=Path(str(pidfile)+'.pids').read_text().split()
        self.assertTrue(chain,'premise: the member forked no same-group child during the cleanup')
        self.assertEqual(live_in_group(pgid),[],f'a live process in group {pgid} after P1 returned ({len(chain)} forks)')
        self.assertEqual(outcome,PROVED,f'P1 does not say it proved the group empty: {outcome!r}')

    def test_pk9_f2_r203_p1_a_rejoin_before_the_leader_reap_leaves_no_live_member(self):
        pin=p1(self);leader,outside,trigger,pidfile=self.rejoin_group();pgid=leader.pid;real_wait=leader.wait;seen=[]
        def wait(timeout=None):
            # P1 reaps the leader after its group SIGKILL; right before, the leader is a zombie, so its group can still
            # be joined: the outside process rejoins it now.
            if not seen:
                until_exited(pgid);os.write(trigger,b'j')
                seen.append((int(file_text(Path(str(pidfile)+'.joined'))),stat_fields(outside[0])))
            return real_wait(timeout=timeout)
        leader.wait=wait
        try:
            with pin:outcome=terminate_group(leader,grace=0)
        finally:del leader.wait
        self.assertTrue(seen and seen[0][0]==pgid and seen[0][1][1]==pgid,
                        f'premise: the outside process rejoined group {pgid} before the leader reap: {seen}')
        self.assertEqual(live_in_group(pgid),[],f'a live process in group {pgid} after P1 returned')
        self.assertFalse(alive(outside),f'the process {outside[0]} that rejoined group {pgid} is alive after P1 returned')
        self.assertEqual(outcome,PROVED,f'P1 does not say it proved the group empty: {outcome!r}')

    def test_pk9_f2_r202_limit_a_member_handoff_racing_the_no_pin_scan_is_documented(self):
        # PK9-R-202, a limit of the kill-and-scan paths (not fixed): a member forks a same-group child and exits while
        # the /proc scan runs, so the scan may see no member although one lives. NO PIN never claims the proof here.
        r,w=os.pipe();self.addCleanup(os.close,w);pidfile=self.root/'m.pid'
        try:leader=self.leader([sys.executable,'-c',HANDOFF,str(r),str(pidfile)],pass_fds=(r,))
        finally:os.close(r)
        pgid=leader.pid;m=int(file_text(pidfile));st=stat_fields(m)
        self.assertIsNotNone(st,f'the member {m} ended before it was recorded');self.addCleanup(end_if_alive,(m,st[2]))
        leader.wait(timeout=20)  # NO PIN: the leader was reaped before the call; m keeps the group
        real_listdir=os.listdir;handed=[]
        def listing(path):
            names=real_listdir(path)
            if path=='/proc' and not handed:
                # The listing is in hand; before any stat read m hands the group to n and exits.
                os.write(w,b'f');n=int(file_text(Path(str(pidfile)+'.n')));nst=stat_fields(n)
                self.addCleanup(end_if_alive,(n,nst[2]));handed.append((n,nst[1]))
                end=time.monotonic()+10
                while stat_fields(m) is not None and time.monotonic()<end:time.sleep(.01)
            return names
        wire=Wire(leader);a,b,c=wire.patches()
        with a,b,c,patch.object(os,'listdir',listing):
            try:outcome=terminate_group(leader,grace=0,empty_timeout=0.2)
            except GroupNotProved as exc:outcome=exc
        self.assertEqual(handed[:1] and handed[0][1],pgid,f'premise: m handed group {pgid} to a child during the scan: {handed}')
        self.assertEqual(wire.sent,[],'NO PIN sends nothing, signal 0 included')
        self.assertNotEqual(outcome,PROVED,'NO PIN claimed the proof')
        self.assertTrue(outcome==NO_MEMBER_SEEN or isinstance(outcome,GroupNotProved),
                        f'NO PIN does not say it only scanned: {outcome!r}')
        self.assertIn('PK9-R-202',CR_069.read_text(encoding='utf-8'),'CR-069 does not name the limit PK9-R-202')

    def test_pk9_f2_r203_limit_a_rejoin_before_the_p2_reap_is_documented(self):
        # PK9-R-203, a limit of P2 (not fixed): after P2's last scan, before its reap of the zombie leader, a same-session
        # process that had left the group rejoins it. P2 never claims the proof here.
        leader,outside,trigger,pidfile=self.rejoin_group();pgid=leader.pid;real_waitpid=os.waitpid;seen=[]
        def waitpid(pid,options):
            if pid==pgid and not seen:
                until_exited(pgid);os.write(trigger,b'j');seen.append(int(file_text(Path(str(pidfile)+'.joined'))))
            return real_waitpid(pid,options)
        with p2(),patch.object(os,'waitpid',waitpid):
            try:outcome=terminate_group(leader,grace=0,empty_timeout=0.5)
            except GroupNotProved as exc:outcome=exc
        self.assertEqual(seen,[pgid],'premise: the outside process rejoined the group before P2 reaped the leader')
        self.assertNotEqual(outcome,PROVED,'P2 claimed the proof')
        self.assertTrue(outcome==KILLED_NO_MEMBER_SEEN or isinstance(outcome,GroupNotProved),
                        f'P2 does not say it only killed and scanned: {outcome!r}')
        self.assertIn('PK9-R-203',CR_069.read_text(encoding='utf-8'),'CR-069 does not name the limit PK9-R-203')

class AmendmentTwo(unittest.TestCase):
    """DC-PK9-TERMGROUP Amendment 2 (PK9-R-300, R-301, R-350, R-351, R-352): contract tests for A1-3's first-signal
    re-read, A1-4's note attachment across exception types, carried > 1 and cleaned=True timeout paths, and A2-1's
    supported recorder mode under a contended group_pin with _thread.interrupt_main()."""
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='pk9-a2-');self.root=Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)
    def group(self,**kw):
        g=Group(self.root,**kw);self.addCleanup(g.close);return g
    spawned=GroupPins.spawned

    # A2-2 (PK9-R-350): A1-4 note on in-flight GroupNotProved, subprocess.TimeoutExpired and KeyboardInterrupt.
    def test_pk9_f3_r350_cleanup_signal_noted_on_in_flight_non_terminated_exceptions(self):
        cases=(
            ('GroupNotProved',lambda:GroupNotProved('from another group')),
            ('TimeoutExpired',lambda:subprocess.TimeoutExpired(['fake'],1.0)),
            ('KeyboardInterrupt',lambda:KeyboardInterrupt('injected in-flight')),
        )
        for name,make_exc in cases:
            with self.subTest(name):
                spawn,started=self.spawned();real_tg=common.terminate_group;injected=make_exc()
                def cleanup(*args,**kwargs):
                    signal.raise_signal(signal.SIGTERM);return real_tg(*args,**kwargs)
                def notify():raise injected
                record=install_interrupt_handlers();error=None
                try:
                    with spawn,patch.object(common,'terminate_group',cleanup):
                        try:
                            execute([sys.executable,'-c','import time;time.sleep(60)'],self.root,
                                    self.root/f'out-{name}',self.root/f'err-{name}',30,grace=0.3,on_spawn=notify)
                        except BaseException as exc:error=exc
                finally:restore_handlers(record)
                self.assertIs(error,injected,f'in-flight {name} was replaced by {error!r}')
                self.assertEqual(record.received,[signal.SIGTERM],'premise: SIGTERM was recorded during cleanup')
                self.assertEqual(getattr(error,'__notes__',[]),['Terminated: SIGTERM'],
                                 f'cleanup SIGTERM note missing on in-flight {name}: {getattr(error,"__notes__",[])!r}')
                self.assertIsNotNone(started[0].returncode,'this call group was not cleaned')

    # A2-2 (PK9-R-351): two signals carried before poll(), then a new signal and a repeat during cleanup.
    def test_pk9_f3_r351_carried_gt_one_notes_only_signals_recorded_after_poll(self):
        spawn,started=self.spawned();real_tg=common.terminate_group
        def spawn_two():
            signal.raise_signal(signal.SIGHUP);signal.raise_signal(signal.SIGINT)
        def cleanup(*args,**kwargs):
            signal.raise_signal(signal.SIGTERM);signal.raise_signal(signal.SIGHUP)
            return real_tg(*args,**kwargs)
        # Ensure SIGINT is not inherited SIG_IGN so install_interrupt_handlers records it (M3LS-200).
        prev_int=signal.signal(signal.SIGINT,signal.default_int_handler)
        record=install_interrupt_handlers();error=None
        try:
            with spawn,patch.object(common,'terminate_group',cleanup):
                try:
                    execute([sys.executable,'-c','import time;time.sleep(60)'],self.root,
                            self.root/'out-r351',self.root/'err-r351',30,grace=0.3,on_spawn=spawn_two)
                except BaseException as exc:error=exc
        finally:
            restore_handlers(record)
            signal.signal(signal.SIGINT,prev_int)
        self.assertEqual(record.received,[signal.SIGHUP,signal.SIGINT,signal.SIGTERM,signal.SIGHUP],
                         f'premise: expected [SIGHUP, SIGINT, SIGTERM, SIGHUP], got {record.received!r}')
        self.assertIsInstance(error,Terminated,f'expected Terminated, got {error!r}')
        self.assertEqual(str(error),'SIGHUP, SIGINT')
        self.assertEqual((getattr(error,'carried',None),getattr(error,'__notes__',[])),
                         (2,['Terminated: SIGTERM, SIGHUP']),
                         f'carried or post-poll note mismatch: carried={getattr(error,"carried",None)!r}, '
                         f'notes={getattr(error,"__notes__",[])!r}')
        self.assertIsNotNone(started[0].returncode,'the group was not cleaned')

    # A2-2 (PK9-R-352): on the timeout path after cleaned=True, a signal recorded after Terminated is built is noted.
    def test_pk9_f3_r352_timeout_path_notes_signal_recorded_after_terminated_built(self):
        for name,raise_gnp in (('timeout_group_not_proved',True),('timeout_cleaned',False)):
            with self.subTest(name):
                spawn,started=self.spawned();real_tg=common.terminate_group;real_poll=common.SignalRecord.poll
                fired=[]
                def cleanup(proc,grace,pin=None):
                    signal.raise_signal(signal.SIGHUP)
                    res=real_tg(proc,grace,pin=pin)
                    if raise_gnp:raise GroupNotProved('simulated unproved')
                    return res
                def poll_then_term(rec):
                    try:return real_poll(rec)
                    except Terminated:
                        if not fired:
                            fired.append(1);signal.raise_signal(signal.SIGTERM)
                        raise
                record=install_interrupt_handlers();error=None
                try:
                    with spawn,patch.object(common,'terminate_group',cleanup),patch.object(common.SignalRecord,'poll',poll_then_term):
                        try:
                            execute([sys.executable,'-c','import time;time.sleep(60)'],self.root,
                                    self.root/f'out-{name}',self.root/f'err-{name}',0.1,grace=0.3)
                        except BaseException as exc:error=exc
                finally:restore_handlers(record)
                self.assertEqual(fired,[1],'premise: late SIGTERM was recorded after Terminated was built')
                self.assertEqual(record.received,[signal.SIGHUP,signal.SIGTERM])
                self.assertIsInstance(error,Terminated,f'expected Terminated, got {error!r}')
                self.assertEqual(str(error),'SIGHUP')
                self.assertEqual(getattr(error,'carried',None),1)
                expected_notes=(['GroupNotProved: simulated unproved','Terminated: SIGTERM']
                                if raise_gnp else ['Terminated: SIGTERM'])
                self.assertEqual(getattr(error,'__notes__',[]),expected_notes,
                                 f'signal recorded after cleaned=True was dropped: {getattr(error,"__notes__",[])!r}')
                self.assertIsNotNone(started[0].returncode,'the group was not cleaned')

    # A2-2 (PK9-R-301): outside reap of the leader BEFORE P2's first SIGTERM sends nothing by number.
    def test_pk9_f3_r301_p2_no_term_by_number_after_outside_reap_before_first_signal(self):
        g=self.group(leader_exits=True);pgid=g.proc.pid
        until_exited(pgid)
        real_state=common._leader_state;reaped=[]
        def state_then_reap(proc):
            st=real_state(proc)
            if proc is g.proc and st=='exited' and not reaped:
                # Outside reap (os.waitpid, breaking precondition P0) after terminate_group's gate check, before P2's TERM.
                reaped.append(os.waitpid(pgid,0)[0])
            return st
        wire=Wire(g.proc);a,b,c=wire.patches();outcome=None
        with p2(),a,b,c,patch.object(common,'_leader_state',state_then_reap):
            try:outcome=terminate_group(g.proc,grace=0.5,empty_timeout=0.5)
            except GroupNotProved as exc:outcome=exc
        self.assertEqual(reaped,[pgid],'premise: the outside reaper took the leader before P2 sent SIGTERM')
        self.assertEqual(wire.by_number(),[],
                         f'P2 sent a signal by number after the leader {pgid} was reaped before TERM: {wire.sent}')
        self.assertIsInstance(outcome,GroupNotProved,f'P2 did not fail closed on outside reap: {outcome!r}')
        self.assertIn('P0',str(outcome))
        self.assertTrue(alive(g.member),'the member was signalled after an outside reap')

    # A2-1 (PK9-R-300): supported mode (install_interrupt_handlers) under contended group_pin + _thread.interrupt_main.
    def test_pk9_f3_r300_recorder_mode_under_contended_pin_and_interrupt_main(self):
        def open_fds():
            out=set()
            for n in os.listdir('/proc/self/fd'):
                if not n.isdigit():continue
                try:os.fstat(int(n));out.add(int(n))
                except OSError:pass
            return out
        g=self.group();pgid=g.proc.pid;lock=g.proc._waitpid_lock
        ready,begin=threading.Event(),threading.Event()
        prev_int=signal.getsignal(signal.SIGINT)
        prev_term=signal.getsignal(signal.SIGTERM)
        prev_hup=signal.getsignal(signal.SIGHUP)
        signal.signal(signal.SIGINT,signal.default_int_handler)
        record=install_interrupt_handlers()
        fd=None;fds_before=None;fds_after_pin_close=None;fds_after_term=None;outcome=None;exc_seen=None

        def rival():
            with lock:
                ready.set()
                assert begin.wait(10)
                time.sleep(0.05)
                _thread.interrupt_main()
                time.sleep(0.02)

        t=threading.Thread(target=rival)
        t.start()
        try:
            self.assertTrue(ready.wait(10),'premise: rival thread did not acquire _waitpid_lock')
            fds_before=open_fds()
            begin.set()
            try:fd=common.group_pin(g.proc)
            except BaseException as exc:exc_seen=exc
            t.join(10)
            self.assertFalse(t.is_alive(),'rival thread did not exit')
            self.assertIsNone(exc_seen,f'recorder mode raised during contended group_pin: {exc_seen!r}')
            self.assertFalse(lock.locked(),"Popen's _waitpid_lock was left held after contended group_pin")
            self.assertEqual(record.received,[signal.SIGINT],
                             f'expected SIGINT recorded by install_interrupt_handlers, got {record.received!r}')
            self.assertIsNotNone(fd,'contended group_pin returned no pin')
            self.assertEqual(fd_target(fd),pgid,'pin does not name the leader')
            self.assertEqual(open_fds()-fds_before,{fd},
                             'unexpected extra fd left open by group_pin')
            os.close(fd);fd=None
            fds_after_pin_close=open_fds()
            self.assertEqual(fds_after_pin_close,fds_before,'fd left open after closing pin')
            outcome=terminate_group(g.proc,grace=0.2)
            fds_after_term=open_fds()
        finally:
            begin.set()
            if t.is_alive():t.join(10)
            if fd is not None:
                try:os.close(fd)
                except OSError:pass
            restore_handlers(record)
            signal.signal(signal.SIGINT,prev_int)
        self.assertEqual(signal.getsignal(signal.SIGINT),prev_int,'SIGINT handler not restored')
        self.assertEqual(signal.getsignal(signal.SIGTERM),prev_term,'SIGTERM handler not restored')
        self.assertEqual(signal.getsignal(signal.SIGHUP),prev_hup,'SIGHUP handler not restored')
        self.assertFalse(lock.locked(),"Popen's _waitpid_lock left held after terminate_group")
        self.assertEqual(fds_after_term,fds_before,'fd left open after terminate_group')
        expected_outcome=PROVED if (P1 and common.GROUP_PIDFD) else KILLED_NO_MEMBER_SEEN
        self.assertEqual(outcome,expected_outcome,f'later terminate_group outcome mismatch: {outcome!r}')
        self.assertFalse(alive(g.member),f'member {g.member[0]} alive after later terminate_group')
        self.assertEqual(live_in_group(pgid),[],f'live process in group {pgid} after later terminate_group')

class ParentSessionVariables(unittest.TestCase):
    def test_pk9_low16_s1b_3_child_env_drops_the_parent_session_notes_and_cwd_variables(self):
        # LOW16-S1B-3: two more variables a parent Claude Code session gives its children (T11 S1-b launch plan).
        names=('CLAUDE_CODE_CHILD_NOTES_DIR','CLAUDE_CODE_HIDE_CWD')
        with patch.dict(os.environ,{n:'pk9-parent-value' for n in names}):
            env=agent_task.child_env('pk9-attempt')
        self.assertEqual(sorted(set(names)&env.keys()),[],'parent-session variables reach the delegated session')
        self.assertEqual(env[agent_task.PARENT_ENV],'pk9-attempt')

class InterruptedAttempt(unittest.TestCase):
    def test_pk9_r152_an_interrupted_attempt_keeps_the_exception_notes(self):
        # PK9-R-152: execute's Terminated carries an unproved group as a note (CR-069); the INTERRUPTED record keeps it.
        note='GroupNotProved: process group 4242 not proved empty'
        def interrupted(*args,**kwargs):
            exc=Terminated('SIGTERM');exc.add_note(note);raise exc
        with tempfile.TemporaryDirectory(prefix='pk9-r152-') as d:
            root=Path(d);prompt=root/'prompt.md';prompt.write_text('pk9 r152\n')
            with patch.dict(os.environ),patch.object(agent_task.shutil,'which',lambda name,*a,**k:'/nonexistent/'+name),\
                 patch.object(agent_task,'help_text',lambda agent,cwd:''),\
                 patch.object(agent_task,'command_for',lambda *a,**k:['claude']),\
                 patch.object(agent_task,'cli_version',lambda agent,cwd:'pk9 scripted'),\
                 patch.object(agent_task,'running_as_root',lambda:False),patch.object(agent_task,'execute',interrupted):
                for name in ('HOH_EVIDENCE_DIR',agent_task.PARENT_ENV):os.environ.pop(name,None)
                rc=agent_task.main(['--agent','claude','--prompt-file',str(prompt),'--cwd',str(root),
                                    '--output-dir',str(root/'attempt'),'--timeout','10'])
            record=json.loads((root/'attempt'/'attempt.json').read_text())
        self.assertEqual((rc,record['status']),(130,'INTERRUPTED'))
        self.assertTrue(record['error'].startswith('Terminated'),record['error'])
        self.assertIn(note,record['error'],'the exception notes are lost from the INTERRUPTED record')

# A MEMBER that writes only through the descriptors it inherited (PK10-R-100): once its check's stderr.log names the
# unproved group it writes over it through fd 2 (it never opens a log for writing) and says so (.wrote); once the test
# says go (.go), after the record, it writes through fd 1 and fd 2 again and says so (.after).
WRITER=('import os,signal,sys,time\n'
        'signal.signal(signal.SIGTERM,signal.SIG_IGN); p=sys.argv[1]\n'
        'log=os.path.join(os.path.dirname(os.environ["HOH_EVIDENCE_DIR"]),"stderr.log")\n'
        'def mark(s):\n'
        '    open(p+s+".tmp","w").close(); os.replace(p+s+".tmp",p+s)\n'
        'def until(f):\n'
        '    end=time.monotonic()+60\n'
        '    while not f() and time.monotonic()<end:time.sleep(.002)\n'
        '    return f()\n'
        'def seen():\n'
        '    try:\n'
        '        with open(log,"rb") as f:return f.read()\n'
        '    except OSError:return b""\n'
        'open(p+".tmp","w").write(str(os.getpid())); os.replace(p+".tmp",p)\n'
        'if until(lambda:b"GroupNotProved:" in seen()):\n'
        '    os.write(2,b"L"*(len(seen())+4096)+b"\\n"); mark(".wrote")\n'
        '    if until(lambda:os.path.exists(p+".go")):\n'
        '        os.write(1,b"late stdout\\n"); os.write(2,b"late stderr\\n"); mark(".after")\n'
        'time.sleep(120)\n')

# Every way an unproved group leaves execute (DC-PK10-RECORD): the exception, its notes in order (the unproved group is
# not always the first one), run_check's --timeout, the record's (started, timed_out, exit_code), run_check's exit code and
# the diagnostics at the end of stderr.log.
SCRIPTED='GroupNotProved: process group 4242: scripted'
BOTH=('Terminated: SIGHUP',SCRIPTED)
OUTCOMES={
    'interrupted':(lambda:Terminated('SIGTERM'),BOTH,'60',(True,False,130),130,[*BOTH]),
    'keyboard':(KeyboardInterrupt,BOTH,'60',(True,False,130),130,[*BOTH]),
    'timeout':(lambda:GroupNotProved('process group 4242: scripted'),BOTH[:1],'0.01',(True,True,124),124,[SCRIPTED,BOTH[0]]),
    'direct':(lambda:GroupNotProved('process group 4242: scripted'),BOTH[:1],'60',(True,False,127),1,[SCRIPTED,BOTH[0]]),
    'oserror':(lambda:OSError('scripted read failure'),BOTH,'60',(True,False,127),1,['OSError: scripted read failure',*BOTH]),
    'other':(lambda:RuntimeError('scripted failure'),BOTH,'60',(True,False,127),1,['RuntimeError: scripted failure',*BOTH]),
}
CONTENT={'stdout.log':b'command stdout\n','stderr.log':b'command stderr\n'}

def scripted(exc,notes,spawned=True,before=None,held=None):
    """An execute that writes CONTENT to the logs as a command would, tells on_spawn, calls before(evidence directory) and
    raises `exc` with `notes`. `held` receives the descriptors it opened, {name: fd}: what a surviving member inherited."""
    def execute(argv,cwd,out,err,timeout,on_spawn=None,**kwargs):
        for path in (out,err):
            fd=os.open(path,os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o644);os.write(fd,CONTENT[path.name])
            if held is None:os.close(fd)
            else:held[path.name]=fd
        if spawned:on_spawn()
        if before is not None:before(out.parent)
        if timeout<1:time.sleep(timeout+.01)
        for note in notes:exc.add_note(note)
        raise exc
    return execute

@contextlib.contextmanager
def fault(op,name,code=errno.EIO,once=False,error=None):
    """One step of publishing `name` fails with errno `code` (or raises error()), the first time or every time: mkstemp, write,
    fsync or replace of the temporary file it is written to ('.<name>.*'), 'unlink' of that file or of `name`, 'dirsync' (the
    fsync of the evidence directory) or 'hash' (the sha256 ref_for takes of `name`). Everything else is real. Yields the list
    of injected failures."""
    hits=[];mkstemp,fdopen,fsync,replace,sha256,unlink=tempfile.mkstemp,os.fdopen,os.fsync,os.replace,common.sha256,os.unlink
    def step(which,path):
        base=os.path.basename(path)
        if which==op and (which=='dirsync' or base==name or base.startswith(f'.{name}.')) and not (once and hits):
            hits.append(which);raise error() if error is not None else OSError(code,f'injected {which}: {os.strerror(code)}')
    def failing_mkstemp(suffix=None,prefix=None,dir=None,text=False):
        step('mkstemp',prefix or '');return mkstemp(suffix,prefix,dir,text)
    def failing_fdopen(fd,*args,**kwargs):
        path=os.readlink(f'/proc/self/fd/{fd}');f=fdopen(fd,*args,**kwargs);write=f.write
        def failing_write(data):
            step('write',path);return write(data)
        f.write=failing_write;return f
    def failing_fsync(fd):
        step('dirsync' if stat.S_ISDIR(os.fstat(fd).st_mode) else 'fsync',os.readlink(f'/proc/self/fd/{fd}'));return fsync(fd)
    def failing_replace(src,dst,**kwargs):
        step('replace',src);return replace(src,dst,**kwargs)
    def failing_sha256(path):
        step('hash',path);return sha256(path)
    def failing_unlink(path,**kwargs):
        step('unlink',path);return unlink(path,**kwargs)
    with patch.object(tempfile,'mkstemp',failing_mkstemp),patch.object(os,'fdopen',failing_fdopen),\
         patch.object(os,'fsync',failing_fsync),patch.object(os,'replace',failing_replace),\
         patch.object(common,'sha256',failing_sha256),patch.object(os,'unlink',failing_unlink):
        yield hits

@contextlib.contextmanager
def stderr_descriptor(into):
    """Descriptor 2 of this process is a temporary file, whose text goes to `into` at the end: run_check writes some of its
    own messages to the descriptor and not to sys.stderr (DC-PK10-RECORD A3)."""
    sys.stderr.flush();saved=os.dup(2)
    with tempfile.TemporaryFile() as f:
        os.dup2(f.fileno(),2)
        try:yield
        finally:os.dup2(saved,2);os.close(saved);f.seek(0);into.write(f.read().decode('utf-8'))

class BadName(type):
    """The metaclass of an exception type whose name cannot be read (PK10-R-301)."""
    @property
    def __name__(cls):raise ValueError('scripted: no type name')

class Blind(list):
    def __iter__(self):raise ValueError('scripted: notes cannot be read')

class Once(list):
    def __iter__(self):
        if vars(self).setdefault('read',False):raise ValueError('scripted: notes read twice')
        self.read=True;return super().__iter__()

def awkward(kind,base):
    """An exception of type `base` that accepts execute's notes and is difficult to read afterwards (PK10-R-300)."""
    class Awkward(base):
        sealed=False  # set once execute has raised it
        if kind=='sealed':
            @property
            def __notes__(self):
                if self.sealed:raise ValueError('scripted: notes cannot be read')
                return self.kept
            @__notes__.setter
            def __notes__(self,value):self.kept=value
        if kind=='refuses':  # from the start: execute's add_note fails and this one escapes in its place
            @property
            def __notes__(self):raise base('scripted: no notes here')
            @__notes__.setter
            def __notes__(self,value):pass
        if kind=='denied':
            def __getattribute__(self,name):
                if name=='__notes__' and object.__getattribute__(self,'sealed'):raise AttributeError(name)
                return super().__getattribute__(name)
        if kind=='clears':
            def __str__(self):
                self.__notes__.clear();return 'scripted message'
    exc=Awkward('scripted message');exc.__notes__=Blind() if kind=='blind' else Once() if kind=='once' else []
    return exc

# A MEMBER that writes through its inherited fd 1 and fd 2 when the test says go (.go) and says so (.after).
LATE_WRITER=('import os,signal,sys,time\n'
             'signal.signal(signal.SIGTERM,signal.SIG_IGN); p=sys.argv[1]\n'
             'open(p+".tmp","w").write(str(os.getpid())); os.replace(p+".tmp",p)\n'
             'end=time.monotonic()+60\n'
             'while not os.path.exists(p+".go") and time.monotonic()<end:time.sleep(.002)\n'
             'os.write(1,b"L"*8192); os.write(2,b"L"*8192); open(p+".after","w").close(); time.sleep(60)\n')

# `python3 -c RUNNER <repo> <evidence dir name> <outcome> <check> <what>`: run_check as a process of its own, execute
# scripted with OUTCOMES[outcome]. <what>: 'fail' or 'large' the record cannot be written ('large' with a long error), 'close'
# the same with descriptor 2 closed first, 'record' nothing fails.
RUNNER=('import os,sys\nfrom pathlib import Path\nimport test_tools_pk9 as t\nimport common,run_check\n'
        'root,out,outcome,check,what=sys.argv[1:];root=Path(root);make,notes,timeout=t.OUTCOMES[outcome][:3]\n'
        'def atomic_json(path,record):\n'
        '    if what=="close":os.close(2)\n'
        '    raise OSError(5,"injected record"+"X"*(1<<20 if what=="large" else 0))\n'
        'if what!="record":run_check.atomic_json=atomic_json\n'
        'run_check.ROOT=root;run_check.execute=t.scripted(make(),notes);run_check.ref_for=lambda path:common.ref_for(path,root)\n'
        'run_check.STDERR_LIMIT=1.0\n'
        'sys.exit(run_check.main(["--check-id",check,"--candidate-file",str(root/".hoh-dev/candidate.json"),"--timeout",timeout,'
        '"--out",str(root/".hoh-dev"/out)]))\n')

class RunCheckRecord(unittest.TestCase):
    """COMMON-TERMGROUP-RECORD (CR-070; PK9-R-250, P9F2-Q3; REQ-052 behaviour 6: every execution has a record): a planned
    check whose cleanup cannot prove its process group empty -- every SIGKILL to its member dropped by
    deny_member_kill, never a real unkillable process -- still gets its execution.json, which is never a PASS, and the
    check's stderr.log names the unproved group."""
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='pk10-record-');self.addCleanup(self.tmp.cleanup)
        base=Path(self.tmp.name);self.root=base/'repo';self.side=base/'side';self.root.mkdir();self.side.mkdir()
        # The member's pid file is outside the candidate's tree, so the check leaves the source unchanged.
        init_repository(self.root,{'unproved':{'mode':'mock','argv':member_leader_argv(self.side)}})
        self.pidfile=self.side/'member.pid'

    def wait_member(self,bound=20.0):
        deadline=time.monotonic()+bound
        while not self.pidfile.exists() and time.monotonic()<deadline:time.sleep(.01)
        return self.pidfile.exists()

    def runcheck(self,*extra,when_ready=None,communicate=None,execute=None,before_hash=None,out='check'):
        """run_check.main for the planned check 'unproved' in this thread (its signal handlers need the main thread), every
        SIGKILL to a member of the check's group dropped. `when_ready` runs in another thread once the member is there;
        `communicate` replaces Popen.communicate inside execute; `execute` replaces run_check's execute; `before_hash`
        runs before each of run_check's ref_for calls (a synchronisation point, never an oracle); `out` names the evidence
        directory; what run_check prints to its own stderr is left in self.runner_stderr. Returns (exit
        code, the exception that escaped main or None, execution.json or None, the evidence directory, the member's
        identity or None, the group). An exception escaping main is what `python3 tools/run_check.py` ends with: a
        traceback and exit code 1."""
        out=self.root/'.hoh-dev'/out;self.runner_stderr=io.StringIO();leaders=[];real_popen=subprocess.Popen;real_execute=run_check.execute
        def popen(*args,**kw):
            p=real_popen(*args,**kw)
            if kw.get('start_new_session'):leaders.append(p)
            return p
        def watched(*args,**kw):
            with contextlib.ExitStack() as stack:
                if communicate is not None:stack.enter_context(patch.object(real_popen,'communicate',communicate))
                stack.enter_context(patch.object(subprocess,'Popen',popen))
                return real_execute(*args,**kw)
        def watch():
            if self.wait_member():when_ready()
        def ref(path):
            if before_hash is not None:before_hash()
            return common.ref_for(path,self.root)
        args=['--check-id','unproved','--candidate-file',str(self.root/'.hoh-dev/candidate.json'),'--out',str(out),*extra]
        a,b,c=deny_member_kill(lambda:{p.pid for p in leaders})
        watcher=threading.Thread(target=watch) if when_ready is not None else None;rc=escaped=None;member=None
        try:
            with a,b,c,patch.object(common,'GROUP_EMPTY_TIMEOUT',0.5,create=True),patch.object(run_check,'CHILD_GRACE',0.3),\
                 patch.object(run_check,'execute',execute or watched),patch.object(run_check,'ROOT',self.root),\
                 patch.object(run_check,'ref_for',ref),\
                 contextlib.redirect_stdout(io.StringIO()),contextlib.redirect_stderr(self.runner_stderr),\
                 stderr_descriptor(self.runner_stderr):
                if watcher is not None:watcher.start()
                try:rc=run_check.main(args)
                except Exception as exc:rc,escaped=1,exc
        finally:
            if watcher is not None:watcher.join(30)
            if self.pidfile.exists():
                pid=int(self.pidfile.read_text());st=stat_fields(pid)
                if st is not None and leaders and st[1]==leaders[0].pid:
                    member=(pid,st[2]);self.addCleanup(end_if_alive,member)
            for p in leaders:
                if p.poll() is None:p.kill();p.wait(10)  # an unreaped child of this process: its pid is still ours
        record=common.load_json(out/'execution.json') if (out/'execution.json').exists() else None
        return rc,escaped,record,out,member,(leaders[0].pid if leaders else None)

    def assert_valid_record(self,escaped,record):
        self.assertIsNone(escaped,f'run_check ended by {escaped!r} (as a script: a traceback, exit code 1); execution.json '
                                  f'written: {record is not None}')
        self.assertIsNotNone(record,'the execution has no execution.json (REQ-052 behaviour 6)')
        errors=[e.message for e in Draft202012Validator(common.load_json(ROOT/'contracts/execution.schema.json')).iter_errors(record)]
        self.assertEqual(errors,[],'execution.json does not validate against contracts/execution.schema.json')

    def assert_noted(self,out,record,note,*named):
        text=(out/'stderr.log').read_text(encoding='utf-8')
        self.assertIn(note,text,f"the check's stderr.log does not name the unproved group: {text!r}")
        for word in named:self.assertIn(word,text,f"the check's stderr.log does not carry the whole note: {text!r}")
        self.assertEqual(record['stderr'],common.ref_for(out/'stderr.log',self.root),'the record does not reference the noted stderr.log')

    def test_pk10_run_check_records_an_unproved_timeout_cleanup(self):
        # 5 s for the member to start, as test_pk9_termgroup_execute_timeout_raises_an_unproved_group gives it.
        rc,escaped,record,out,member,pgid=self.runcheck('--timeout','5')
        self.assertTrue(member and alive(member),'premise: the member outlived every SIGKILL')
        self.assert_valid_record(escaped,record)
        self.assertEqual((record['started'],record['timed_out'],record['exit_code'],rc),(True,True,124,124),
                         'a timeout cleanup that did not prove the group is a timed-out execution of a started command')
        self.assertGreaterEqual(record['duration_seconds'],5,'the duration is not the execution\'s')
        self.assert_noted(out,record,f'GroupNotProved: process group {pgid}',str(member[0]))

    def test_pk10_run_check_keeps_the_notes_of_an_interrupted_cleanup(self):
        rc,escaped,record,out,member,pgid=self.runcheck('--timeout','60',when_ready=lambda:os.kill(os.getpid(),signal.SIGTERM))
        self.assertTrue(member and alive(member),'premise: the member outlived every SIGKILL')
        self.assert_valid_record(escaped,record)
        self.assertEqual((record['started'],record['timed_out'],record['exit_code'],rc),(True,False,130,130),
                         'a signal stays the outcome (CR-069 I3)')
        self.assert_noted(out,record,f'GroupNotProved: process group {pgid}',str(member[0]))

    def test_pk10_run_check_keeps_the_notes_of_a_failed_execution(self):
        # An OSError after the spawn (as test_052_04_io_failure_after_spawn_does_not_claim_not_started injects) with a
        # group the cleanup cannot prove empty: the OSError's text, then its note.
        def communicate(proc,*args,**kwargs):
            self.wait_member();raise OSError('pk10: read failed after spawn')
        rc,escaped,record,out,member,pgid=self.runcheck('--timeout','60',communicate=communicate)
        self.assertTrue(member and alive(member),'premise: the member outlived every SIGKILL')
        self.assert_valid_record(escaped,record)
        self.assertEqual((record['started'],record['timed_out'],record['exit_code']),(True,False,127))
        self.assertNotEqual(rc,0)
        self.assertTrue((out/'stderr.log').read_text(encoding='utf-8').startswith('OSError: pk10: read failed after spawn\n'))
        self.assert_noted(out,record,f'GroupNotProved: process group {pgid}',str(member[0]))

    def test_pk10_run_check_records_an_unproved_group_outside_the_timeout_cleanup(self):
        # Any other GroupNotProved from execute (none today: only its timeout cleanup raises one, CR-069 section 7):
        # a started command whose execution failed after the spawn, as an OSError there is recorded (127, started).
        def unproved(*args,on_spawn,**kwargs):
            on_spawn();raise GroupNotProved('process group 4242: injected outside the timeout cleanup')
        rc,escaped,record,out,_,_=self.runcheck('--timeout','60',execute=unproved)
        self.assert_valid_record(escaped,record)
        self.assertEqual((record['started'],record['timed_out'],record['exit_code']),(True,False,127))
        self.assertNotEqual(rc,0)
        self.assertLess(record['duration_seconds'],60)
        self.assert_noted(out,record,'GroupNotProved: process group 4242: injected outside the timeout cleanup')

    def verdict(self,ref):
        """release_gate's verify_ref on one of the record's references: 'ok' or the GateError's message."""
        try:release_gate.verify_ref(self.root,ref)
        except release_gate.GateError as exc:return str(exc)
        return 'ok'

    def test_pk10_run_check_records_logs_a_surviving_member_cannot_change(self):
        # PK10-R-100 (R1-a), the reviewer's live writer: the leader exits once its WRITER member is there and communicate
        # reaps it; the SIGTERM that follows makes the cleanup NO PIN (P2 forced, the leader reaped), which sends nothing,
        # so the member survives with the check's stdout.log and stderr.log as its fd 1 and 2 ('wb', its own offset). It
        # writes through fd 2 once stderr.log names the group, and run_check computes no hash before that write is done.
        self.root=Path(self.tmp.name)/'writer-repo';self.root.mkdir()
        init_repository(self.root,{'unproved':{'mode':'mock','argv':member_leader_argv(self.side,leader_exits=True,member=WRITER)}})
        wrote,go,after=(Path(f'{self.pidfile}{s}') for s in ('.wrote','.go','.after'))
        def until(path,bound=30.0):
            deadline=time.monotonic()+bound
            while not path.exists() and time.monotonic()<deadline:time.sleep(.01)
            return path.exists()
        real=subprocess.Popen.communicate
        def after_reap(proc,*args,**kwargs):
            got=real(proc,*args,**kwargs);signal.raise_signal(signal.SIGTERM);return got
        with p2():
            rc,escaped,record,out,member,pgid=self.runcheck('--timeout','60',communicate=after_reap,before_hash=lambda:until(wrote))
        self.assertTrue(member and alive(member),'premise: the member outlived the cleanup')
        self.assertTrue(wrote.exists(),'premise: the member wrote through its inherited stderr once stderr.log named the group, before any hash')
        self.assert_valid_record(escaped,record)
        self.assertEqual((record['started'],record['timed_out'],record['exit_code'],rc),(True,False,130,130),
                         'a signal stays the outcome (CR-069 I3)')
        text=(out/'stderr.log').read_text(encoding='utf-8')
        self.assertTrue(f'GroupNotProved: process group {pgid}' in text,
                        f"a surviving member wrote over the note through its inherited stderr while the record's hash still "
                        f"verifies (verify_ref: {self.verdict(record['stderr'])}; stderr.log {len(text)} bytes, starts {text[:24]!r})")
        self.assert_noted(out,record,f'GroupNotProved: process group {pgid}',str(member[0]))
        self.assertFalse('L'*64 in text,"the member's write after the snapshot is in the recorded stderr.log")
        for name in ('stdout','stderr'):self.assertEqual(self.verdict(record[name]),'ok',f'the recorded {name}.log')
        go.touch()
        self.assertTrue(until(after),'premise: the member wrote through its inherited stdout and stderr after the record')
        for name in ('stdout','stderr'):
            self.assertEqual(self.verdict(record[name]),'ok',f'a member write after the record changed the recorded {name}.log')
        self.assertIn(f'GroupNotProved: process group {pgid}',(out/'stderr.log').read_text(encoding='utf-8'))

    def test_pk10_run_check_records_another_exception_that_carries_an_unproved_group(self):
        # PK10-R-101 (R1-b): an Exception other than OSError after the spawn (injected in communicate, as the reviewer's
        # probe does) whose cleanup cannot prove the group empty: 127 with started, as the post-spawn OSError row; the
        # exception's type and message, then every note, in the check's stderr.log.
        def communicate(proc,*args,**kwargs):
            self.wait_member();raise RuntimeError('pk10: communicate failed after spawn')
        rc,escaped,record,out,member,pgid=self.runcheck('--timeout','60',communicate=communicate)
        self.assertTrue(member and alive(member),'premise: the member outlived every SIGKILL')
        self.assert_valid_record(escaped,record)
        self.assertEqual((record['started'],record['timed_out'],record['exit_code'],rc),(True,False,127,1))
        lines=(out/'stderr.log').read_text(encoding='utf-8').splitlines()
        self.assertEqual(lines[:1],['RuntimeError: pk10: communicate failed after spawn'],f'the exception is not named first: {lines!r}')
        self.assertTrue(lines[1:2] and lines[1].startswith(f'GroupNotProved: process group {pgid}'),f'the note does not follow it: {lines!r}')
        self.assert_noted(out,record,f'GroupNotProved: process group {pgid}',str(member[0]))

    def test_pk10_run_check_lets_another_exception_without_an_unproved_group_escape(self):
        # R1-b's scope: an exception whose notes name no unproved group (here a signal note only) leaves run_check as
        # before CR-070: no record, the traceback of `python3 tools/run_check.py`.
        def failing(*args,on_spawn,**kwargs):
            on_spawn();exc=RuntimeError('pk10: failed after spawn, group proved');exc.add_note('Terminated: SIGHUP');raise exc
        rc,escaped,record,out,_,_=self.runcheck('--timeout','60',execute=failing)
        self.assertIsInstance(escaped,RuntimeError,'an exception without an unproved group no longer leaves run_check')
        self.assertIsNone(record,'an exception without an unproved group got a record')

    def test_pk10_run_check_keeps_every_note_of_the_cleanup_in_order(self):
        # PK10-R-103: the SIGTERM that interrupts the check, a SIGHUP recorded during its cleanup (as PK9's
        # recorded_in_cleanup records one) and a group the cleanup cannot prove empty: both notes in execute's order
        # (CR-069 A1-4), at the end of stderr.log, and the record's hash.
        real=common.terminate_group
        def cleanup(*args,**kwargs):
            signal.raise_signal(signal.SIGHUP);return real(*args,**kwargs)
        with patch.object(common,'terminate_group',cleanup):
            rc,escaped,record,out,member,pgid=self.runcheck('--timeout','60',when_ready=lambda:os.kill(os.getpid(),signal.SIGTERM))
        self.assertTrue(member and alive(member),'premise: the member outlived every SIGKILL')
        self.assert_valid_record(escaped,record)
        self.assertEqual((record['started'],record['timed_out'],record['exit_code'],rc),(True,False,130,130))
        lines=(out/'stderr.log').read_text(encoding='utf-8').splitlines()
        notes=[line for line in lines if line.startswith(('GroupNotProved:','Terminated:'))]
        self.assertEqual(len(notes),2,f'expected the unproved group and the cleanup signal: {notes!r}')
        self.assertTrue(notes[0].startswith(f'GroupNotProved: process group {pgid}') and str(member[0]) in notes[0],f'{notes!r}')
        self.assertEqual(notes[1],'Terminated: SIGHUP',f'the signal recorded during the cleanup is lost or out of order: {notes!r}')
        self.assertEqual(lines[-2:],notes,f'the notes are not the last lines of stderr.log: {lines!r}')
        self.assertEqual(record['stderr'],common.ref_for(out/'stderr.log',self.root),'the record does not reference the noted stderr.log')
        self.assertEqual(self.verdict(record['stderr']),'ok')

    def unproved(self,outcome,cell,*,before=None,held=None,before_hash=None):
        """runcheck with OUTCOMES[outcome] scripted, its evidence in a directory of its own."""
        make,notes,timeout,_,_,_=OUTCOMES[outcome]
        rc,escaped,record,out,_,_=self.runcheck('--timeout',timeout,execute=scripted(make(),notes,before=before,held=held),
                                                before_hash=before_hash,out=cell)
        return rc,escaped,record,out

    def assert_recorded(self,outcome,rc,escaped,record,out,*problems):
        """The outcome's record, both references valid, no temporary file; stderr.log ends with the outcome's diagnostics
        and then one line for each of `problems`, which that line contains."""
        _,_,_,fields,code,diagnostics=OUTCOMES[outcome]
        self.assert_valid_record(escaped,record)
        self.assertEqual((record['started'],record['timed_out'],record['exit_code']),fields)
        self.assertEqual(rc,code)
        for name in ('stdout','stderr'):self.assertEqual(self.verdict(record[name]),'ok',f'the recorded {name}.log')
        lines=(out/'stderr.log').read_text(encoding='utf-8').splitlines();n=len(problems)
        self.assertEqual(lines[len(lines)-n-len(diagnostics):len(lines)-n],diagnostics,f'the diagnostics are not in stderr.log: {lines!r}')
        for want,line in zip(problems,lines[len(lines)-n:]):self.assertIn(want,line)
        self.assertEqual([p.name for p in out.iterdir() if p.name.startswith('.')],[],'a temporary file is left')
        self.assertNotIn('EVIDENCE INCOMPLETE',self.runner_stderr.getvalue())

    def assert_incomplete(self,outcome,rc,escaped,out,*words):
        """D3: one block on run_check's own stderr with the check, the outcome, every diagnostic and the error; the
        outcome's exit code; no record, no temporary file."""
        _,_,_,(started,timed,exit_code),code,diagnostics=OUTCOMES[outcome]
        self.assertIsNone(escaped,f'run_check ended by {escaped!r} (as a script: a traceback, exit code 1), its outcome {outcome} lost')
        block=self.runner_stderr.getvalue()
        self.assertEqual((block.count('EVIDENCE INCOMPLETE'),block.splitlines()[0]),(1,'EVIDENCE INCOMPLETE'),f'{block!r}')
        for line in ('check_id: unproved',f'exit_code: {exit_code}',f'started: {json.dumps(started)}',f'timed_out: {json.dumps(timed)}',
                     *(f'diagnostic: {d}' for d in diagnostics)):self.assertIn(line,block.splitlines())
        for start in ('duration_seconds: ','error: '):self.assertTrue(any(l.startswith(start) for l in block.splitlines()),f'{start}: {block!r}')
        for word in words:self.assertIn(word,block)
        self.assertEqual(rc,code,'not the outcome\'s exit code')
        self.assertFalse((out/'execution.json').exists(),'a record is left although its evidence is incomplete')
        self.assertEqual([p.name for p in out.iterdir() if p.name.startswith('.')],[],'a temporary file is left')

    def test_pk10_fix2_r201_a_fifo_at_the_log_path_never_blocks_the_snapshot(self):
        # PK10-R-201 (D2): a FIFO in place of a log, itself or behind a symbolic link, with no writer. The releaser opens
        # its write end only when run_check has not returned after 3 s, and then only succeeds if run_check is waiting in
        # open(2) for it (ENXIO otherwise): the test is bounded whatever run_check does.
        for name in CONTENT:
            for via in ('fifo','symlink'):
                with self.subTest(log=name,via=via):
                    cell=f'fifo-{name}-{via}';fifo=self.side/cell;os.mkfifo(fifo);done=threading.Event();waited=[]
                    def swap(out,name=name,via=via,fifo=fifo):
                        (out/name).unlink()
                        if via=='fifo':os.link(fifo,out/name)
                        else:(out/name).symlink_to(fifo)
                    def release(fifo=fifo,done=done,waited=waited):
                        deadline=time.monotonic()+30;wait=3.0
                        while not done.wait(wait) and time.monotonic()<deadline:
                            wait=.05
                            try:os.close(os.open(fifo,os.O_WRONLY|os.O_NONBLOCK))
                            except OSError:continue
                            waited.append(name)
                    releaser=threading.Thread(target=release);releaser.start()
                    try:rc,escaped,record,out=self.unproved('interrupted',cell,before=swap)
                    finally:done.set();releaser.join(30)
                    self.assertEqual(waited,[],'run_check waited in open(2) for a writer of the FIFO at the log path')
                    self.assert_recorded('interrupted',rc,escaped,record,out,f'{name}: content omitted')
                    self.assertNotIn(CONTENT[name],(out/name).read_bytes())

    def test_pk10_fix2_d2_a_source_that_is_no_readable_regular_file_is_omitted_with_its_reason(self):
        # D2: only a regular file opened without following a link is copied; a missing log is an empty one; anything else is
        # a named omission. A directory at the log path cannot be replaced: D3.
        target=self.side/'target';target.write_bytes(b'content behind a link\n')
        def swap(kind,name):
            def apply(out):
                path=out/name
                if kind=='unreadable':path.chmod(0);return
                path.unlink()
                if kind=='symlink':path.symlink_to(target)
                elif kind=='dangling':path.symlink_to(self.side/'nothing')
                elif kind=='directory':path.mkdir()
            return apply
        for name in CONTENT:
            for kind in ('missing','symlink','dangling','unreadable','directory'):
                with self.subTest(log=name,kind=kind):
                    rc,escaped,record,out=self.unproved('interrupted',f'source-{name}-{kind}',before=swap(kind,name))
                    if kind=='directory':
                        self.assert_incomplete('interrupted',rc,escaped,out,f'{name}: content omitted','not a regular file','Is a directory');continue
                    self.assert_recorded('interrupted',rc,escaped,record,out,*([] if kind=='missing' else [f'{name}: content omitted']))
                    self.assertTrue(stat.S_ISREG((out/name).lstat().st_mode))
                    self.assertNotIn(b'content behind a link',(out/name).read_bytes(),'the link was followed')
        self.assertEqual(target.read_bytes(),b'content behind a link\n')

    def test_pk10_fix2_d2_a_read_error_omits_the_whole_content(self):
        # D2: the second read of a log fails: no part of the content stays, the reason does.
        def grow(out):(out/'stdout.log').write_bytes(b'P'*(3<<20))
        real=os.read;calls=[]
        def read(fd,n):
            if os.readlink(f'/proc/self/fd/{fd}').endswith('/stdout.log'):
                calls.append(n)
                if len(calls)==2:raise OSError(errno.EIO,'injected read')
            return real(fd,n)
        with patch.object(os,'read',read):rc,escaped,record,out=self.unproved('interrupted','read-error',before=grow)
        self.assert_recorded('interrupted',rc,escaped,record,out,'stdout.log: content omitted')
        self.assertNotIn(b'PP',(out/'stdout.log').read_bytes())

    def test_pk10_fix2_r202_a_publication_that_fails_once_keeps_the_record(self):
        # PK10-R-202 (D2): one failed step of either log's publication: the diagnostics alone are published, the record is
        # written, and stderr.log names the failure.
        for name in CONTENT:
            for op in ('mkstemp','write','fsync','replace'):
                for code in (errno.ENOSPC,errno.EIO):
                    with self.subTest(log=name,op=op,error=errno.errorcode[code]):
                        with fault(op,name,code,once=True) as hits:
                            rc,escaped,record,out=self.unproved('interrupted',f'once-{name}-{op}-{code}')
                        self.assertEqual(hits,[op],'premise: the step failed once')
                        self.assert_recorded('interrupted',rc,escaped,record,out,f'{name}: snapshot failed')
                        self.assertIn(f'injected {op}: {os.strerror(code)}',(out/'stderr.log').read_text(encoding='utf-8'))
                        self.assertNotIn(CONTENT[name],(out/name).read_bytes(),'the retry copied content again')

    def test_pk10_fix2_r202_a_publication_that_keeps_failing_is_said_aloud(self):
        # PK10-R-202 (D3): the same steps failing every time.
        for name in CONTENT:
            for op in ('mkstemp','write','fsync','replace'):
                for code in (errno.ENOSPC,errno.EIO):
                    with self.subTest(log=name,op=op,error=errno.errorcode[code]):
                        with fault(op,name,code) as hits:
                            rc,escaped,record,out=self.unproved('interrupted',f'always-{name}-{op}-{code}')
                        self.assert_incomplete('interrupted',rc,escaped,out,f'{name}: ',f'injected {op}: {os.strerror(code)}')
                        self.assertEqual(hits,[op]*2,'the publication is not retried exactly once')

    def test_pk10_fix2_d3_a_hash_or_record_that_fails_is_said_aloud_with_the_outcome(self):
        # D3: the hash of a log or of the record, or a step of atomic_json, fails: every outcome keeps its exit code.
        faults=[('hash','stdout.log'),('hash','stderr.log'),('hash','execution.json'),*((op,'execution.json') for op in ('mkstemp','write','fsync','replace','dirsync'))]
        outcomes=list(OUTCOMES)
        for i,(op,name) in enumerate(faults):
            outcome=outcomes[i%len(outcomes)]
            with self.subTest(op=op,name=name,outcome=outcome):
                with fault(op,name) as hits:rc,escaped,record,out=self.unproved(outcome,f'record-{op}-{name}')
                self.assertTrue(hits,'premise: the step failed')
                self.assert_incomplete(outcome,rc,escaped,out,f'injected {op}: ')

    def test_pk10_fix2_d3_is_only_for_an_unproved_group(self):
        # A record of a proved group that cannot be written leaves run_check as before.
        def finished(argv,cwd,out,err,timeout,on_spawn=None,**kwargs):
            out.write_bytes(b'');err.write_bytes(b'');on_spawn();return 0,False,.01
        with fault('replace','execution.json'):rc,escaped,record,out,_,_=self.runcheck(execute=finished)
        self.assertIsInstance(escaped,OSError);self.assertIsNone(record)
        self.assertNotIn('EVIDENCE INCOMPLETE',self.runner_stderr.getvalue())

    def test_pk10_fix2_r203_an_exception_without_a_readable_message_keeps_the_outcome(self):
        # PK10-R-203 (D1): str(exc) raises (CPython's int-to-str digit limit): the type and a fixed text stand for it.
        for exc in (RuntimeError(10**5000),OSError(10**5000),GroupNotProved(10**5000)):
            name=type(exc).__name__
            with self.subTest(exception=name):
                with self.assertRaises(ValueError,msg='premise: the message cannot be read'):str(exc)
                rc,escaped,record,out,_,_=self.runcheck('--timeout','60',execute=scripted(exc,BOTH),out=f'message-{name}')
                self.assert_valid_record(escaped,record)
                self.assertEqual((record['started'],record['timed_out'],record['exit_code'],rc),(True,False,127,1))
                self.assertEqual((out/'stderr.log').read_text(encoding='utf-8').splitlines()[-3:],[f'{name}: message unavailable',*BOTH])
                self.assertEqual(self.verdict(record['stderr']),'ok')

    def test_pk10_fix2_r204_r205_late_writes_through_an_inherited_descriptor_change_no_outcome(self):
        # PK10-R-204 and -R-205 (mutants G, H): for every unproved outcome, wherever the unproved group stands among the
        # notes, a holder of the descriptors execute opened (its own offset) writes right before the snapshot of
        # stderr.log is made, before each hash and after the record: no diagnostic is lost, no recorded log changes.
        late=b'L'*8192+b'\n';mkstemp=tempfile.mkstemp
        for outcome in OUTCOMES:
            with self.subTest(outcome=outcome):
                held={}
                def write():
                    for fd in held.values():os.write(fd,late)
                def before_snapshot(suffix=None,prefix=None,dir=None,text=False):
                    if prefix=='.stderr.log.':write()
                    return mkstemp(suffix,prefix,dir,text)
                try:
                    with patch.object(tempfile,'mkstemp',before_snapshot):
                        rc,escaped,record,out=self.unproved(outcome,f'late-{outcome}',held=held,before_hash=write)
                    write()
                    self.assert_recorded(outcome,rc,escaped,record,out)
                    self.assertTrue((out/'stdout.log').read_bytes().startswith(CONTENT['stdout.log']),"the command's stdout is not in the snapshot")
                finally:
                    for fd in held.values():os.close(fd)

    def test_pk10_fix2_r205_an_unproved_group_before_the_spawn_notice_escapes(self):
        # PK10-R-205 (mutant E): R1-b is for an execution that started; before that an exception leaves run_check as before.
        rc,escaped,record,out,_,_=self.runcheck('--timeout','60',execute=scripted(RuntimeError('not started'),BOTH,spawned=False))
        self.assertIsInstance(escaped,RuntimeError);self.assertIsNone(record)

    def test_pk10_fix2_r205_a_snapshot_is_synced_before_it_is_published(self):
        # PK10-R-205 (mutant I): the whole snapshot is fsynced before os.replace puts it at the log path.
        synced={};published={};fsync,replace=os.fsync,os.replace
        def record_fsync(fd):
            st=os.fstat(fd);fsync(fd);synced[st.st_ino]=st.st_size
        def record_replace(src,dst,**kwargs):
            st=os.stat(src);published[Path(dst).name]=(synced.get(st.st_ino),st.st_size);replace(src,dst,**kwargs)
        with patch.object(os,'fsync',record_fsync),patch.object(os,'replace',record_replace):
            rc,escaped,record,out=self.unproved('interrupted','synced')
        self.assert_recorded('interrupted',rc,escaped,record,out)
        for name in CONTENT:
            size=(out/name).stat().st_size;self.assertGreater(size,0)
            self.assertEqual(published.get(name),(size,size),f'{name}: (bytes synced before os.replace, bytes published)')

    def test_pk10_fix3_r300_a_survivor_changes_no_record_when_the_notes_are_hard_to_read(self):
        # PK10-R-300 (A1), the reviewer's probe: NO PIN as in ..._a_surviving_member_cannot_change, and execute's exception
        # hides, loses or refuses its notes after execute raised it, or never takes one (PK10-F3-1: only the context of what
        # escapes then says so). The member writes through fd 1 and fd 2 after the record.
        self.root=Path(self.tmp.name)/'late-repo';self.root.mkdir()
        init_repository(self.root,{'unproved':{'mode':'mock','argv':member_leader_argv(self.side,leader_exits=True,member=LATE_WRITER)}})
        go,after=(Path(f'{self.pidfile}{s}') for s in ('.go','.after'));real=subprocess.Popen.communicate;real_execute=run_check.execute
        def sealing(*args,**kwargs):
            try:return real_execute(*args,**kwargs)
            except BaseException as exc:exc.sealed=True;raise
        for kind in ('sealed','denied','blind','once','clears','refuses'):
            for base,fields,code in ((Terminated,(True,False,130),130),(OSError,(True,False,127),1),(RuntimeError,(True,False,127),1)):
                with self.subTest(notes=kind,exception=base.__name__):
                    for path in (self.pidfile,go,after):path.unlink(missing_ok=True)
                    def communicate(proc,*args,**kwargs):
                        real(proc,timeout=20);raise awkward(kind,base)
                    with p2(),patch.object(run_check,'execute',sealing):
                        rc,escaped,record,out,member,pgid=self.runcheck('--timeout','60',communicate=communicate,out=f'{kind}-{base.__name__}')
                    try:
                        self.assertTrue(member and alive(member),'premise: the member outlived the cleanup')
                        self.assert_valid_record(escaped,record)
                        self.assertEqual((record['started'],record['timed_out'],record['exit_code'],rc),(*fields,code))
                        for name in ('stdout','stderr'):self.assertEqual(self.verdict(record[name]),'ok',f'premise: the recorded {name}.log')
                        go.touch();deadline=time.monotonic()+20
                        while not after.exists() and time.monotonic()<deadline:time.sleep(.005)
                        self.assertTrue(after.exists(),'premise: the member wrote through its inherited descriptors')
                        stale=[name for name in ('stdout','stderr') if self.verdict(record[name])!='ok']
                        self.assertEqual(stale,[],'a member changed the recorded logs through the descriptors it inherited')
                        self.assertIn('notes unavailable' if kind=='sealed' else f'GroupNotProved: process group {pgid}',
                                      (out/'stderr.log').read_text(encoding='utf-8'))
                    finally:
                        if member:end_if_alive(member)

    def test_pk10_fix3_r300_what_the_notes_say_is_decided_before_they_become_text(self):
        # A1: a note that carries the marker counts whatever its text conversion does, a note that is no str cannot be read,
        # and neither can notes that are no list; before the spawn, unreadable notes leave run_check as before.
        class Mute(str):
            def __str__(self):raise ValueError('scripted: no text')
        for name,notes,line in (('mute',[Mute(SCRIPTED)],'message unavailable'),('no-str',[42],'42'),('no-list',SCRIPTED,'notes unavailable')):
            for spawned in (True,False):
                with self.subTest(notes=name,spawned=spawned):
                    exc=RuntimeError('scripted failure');exc.__notes__=notes
                    rc,escaped,record,out,_,_=self.runcheck('--timeout','60',execute=scripted(exc,(),spawned=spawned),out=f'{name}-{spawned}')
                    if not spawned:self.assertIs(escaped,exc);self.assertIsNone(record);continue
                    self.assert_valid_record(escaped,record);self.assertEqual((record['exit_code'],rc),(127,1))
                    self.assertEqual((out/'stderr.log').read_text(encoding='utf-8').splitlines()[-2:],['RuntimeError: scripted failure',line])

    def test_pk10_fix3_r301_a_type_name_that_cannot_be_read_costs_no_outcome(self):
        # PK10-R-301 (A2): in flight, then in each step that makes the evidence (once: the record stays; every time: D3).
        for base in (RuntimeError,OSError):
            with self.subTest(in_flight=base.__name__):
                exc=BadName('Nameless',(base,),{})('scripted')
                rc,escaped,record,out,_,_=self.runcheck('--timeout','60',execute=scripted(exc,BOTH),out=f'nameless-{base.__name__}')
                self.assert_valid_record(escaped,record);self.assertEqual((record['started'],record['exit_code'],rc),(True,127,1))
                self.assertEqual((out/'stderr.log').read_text(encoding='utf-8').splitlines()[-3:],['exception text unavailable',*BOTH])
        nameless=lambda:BadName('Nameless',(OSError,),{})(errno.EIO,'scripted')
        for op,name in (('mkstemp','stdout.log'),('replace','stderr.log'),('hash','stdout.log'),('replace','execution.json')):
            with self.subTest(op=op,name=name):
                with fault(op,name,error=nameless) as hits:rc,escaped,record,out=self.unproved('timeout',f'nameless-{op}-{name}')
                self.assertTrue(hits,'premise: the step failed')
                self.assert_incomplete('timeout',rc,escaped,out,'exception text unavailable')
        def unreadable(path):
            raise nameless();yield
        with self.subTest(op='read'),patch.object(run_check,'log_chunks',unreadable):
            rc,escaped,record,out=self.unproved('timeout','nameless-read')
            self.assert_recorded('timeout',rc,escaped,record,out,*[f'{n}: content omitted: exception text unavailable' for n in CONTENT])
        with self.subTest(op='unlink'),fault('hash','execution.json'),fault('unlink','execution.json',error=nameless):
            rc,escaped,record,out=self.unproved('timeout','nameless-unlink')
            self.assertEqual((escaped,rc),(None,124))
            self.assertIn('execution.json not removed: exception text unavailable',self.runner_stderr.getvalue())

    def runner(self,stderr,outcome,what='fail',check='unproved',drain=None):
        """RUNNER in a process of its own with `stderr` as descriptor 2, ended after 15 s. Returns (its exit status or 'hung',
        its duration, its stdout, the evidence directory)."""
        self.cells=getattr(self,'cells',0)+1;out=f'process-{self.cells}'
        env=os.environ|{'PYTHONPATH':os.pathsep.join((str(ROOT/'tests/bundle'),str(ROOT/'tools'))),'PYTHONDONTWRITEBYTECODE':'1'}
        begun=time.monotonic()
        p=subprocess.Popen([sys.executable,'-c',RUNNER,str(self.root),out,outcome,check,what],stdin=subprocess.DEVNULL,
                           stdout=subprocess.PIPE,stderr=stderr,env=env)
        try:
            while drain is not None and p.poll() is None and time.monotonic()-begun<15:drain()
            printed=p.communicate(timeout=max(.1,15-(time.monotonic()-begun)))[0];status=p.returncode
        except subprocess.TimeoutExpired:
            p.kill();printed=p.communicate()[0];status='hung'  # an unreaped child of this process: its pid is still ours
        return status,time.monotonic()-begun,printed,self.root/'.hoh-dev'/out

    @contextlib.contextmanager
    def pipe(self,full=False,reader=True):
        """A blocking pipe (read end, write end); `full` filled to its capacity, `reader` False without its read end."""
        r,w=os.pipe()
        try:
            if full:
                os.set_blocking(w,False)
                with contextlib.suppress(BlockingIOError):
                    while True:os.write(w,b'X'*4096)
                os.set_blocking(w,True)
            if not reader:os.close(r);r=None
            yield r,w
        finally:
            for fd in (r,w):
                if fd is not None:os.close(fd)

    CODES={'timeout':124,'interrupted':130,'other':1}

    def test_pk10_fix3_r302_a_full_stderr_pipe_holds_no_outcome_back(self):
        # PK10-R-302 (A3): the pipe is full and its reader open but idle; then a reader that takes a little at a time: one
        # total limit (STDERR_LIMIT is 1 s here), not one per write; then a reader that reads all: the whole block arrives.
        for outcome,code in self.CODES.items():
            with self.subTest(outcome=outcome),self.pipe(full=True) as (_,w):
                status,took,_,out=self.runner(w,outcome)
                self.assertEqual(status,code,'run_check waits for a reader of its stderr');self.assertLess(took,10)
                self.assertFalse((out/'execution.json').exists())
        with self.subTest(reader='slow'),self.pipe(full=True) as (r,w):
            status,took,_,_=self.runner(w,'timeout','large',drain=lambda:(time.sleep(.2),os.read(r,8192)))
            self.assertEqual(status,124,'the limit is not one total limit');self.assertLess(took,10)
        with self.subTest(reader='all'),tempfile.TemporaryFile() as f:
            self.assertEqual(self.runner(f,'timeout','large')[0],124);f.seek(0);block=f.read().decode('utf-8')
            self.assertEqual(block.splitlines()[0],'EVIDENCE INCOMPLETE');self.assertIn('X'*(1<<20),block)

    def test_pk10_fix3_r303_a_broken_stderr_changes_no_exit_status(self):
        # PK10-R-303 (A3): the status its parent sees, not main()'s return value: no buffered text is left for the
        # interpreter's exit to flush (it exits 120 when that fails).
        for outcome,code in self.CODES.items():
            with self.subTest(stderr='/dev/full',outcome=outcome),open('/dev/full','wb',buffering=0) as full:
                self.assertEqual(self.runner(full,outcome)[0],code)
            with self.subTest(stderr='closed',outcome=outcome):
                self.assertEqual(self.runner(subprocess.DEVNULL,outcome,'close')[0],code)
            with self.subTest(stderr='reader gone',outcome=outcome),self.pipe(reader=False) as (_,w):
                self.assertEqual(self.runner(w,outcome)[0],code)

    def test_pk10_fix3_a3_another_message_after_an_unproved_group_holds_no_outcome_back(self):
        # A3: the record is written, and what run_check says besides (here: a declared artifact is missing) uses the writer.
        self.root=Path(self.tmp.name)/'artifact-repo';self.root.mkdir()
        init_repository(self.root,{'artifact':{'mode':'mock','argv':['true'],'artifacts':['none.json']}})
        with contextlib.ExitStack() as stack:
            cells={'full pipe':stack.enter_context(self.pipe(full=True))[1],'/dev/full':stack.enter_context(open('/dev/full','wb',buffering=0)),
                   'file':stack.enter_context(tempfile.TemporaryFile())}
            for name,stderr in cells.items():
                with self.subTest(stderr=name):
                    status,_,printed,out=self.runner(stderr,'interrupted','record','artifact')
                    self.assertEqual(status,130);self.assertTrue((out/'execution.json').exists())
                    self.assertEqual(json.loads(printed),common.ref_for(out/'execution.json',self.root))
            cells['file'].seek(0);self.assertEqual(cells['file'].read(),b'Declared artifacts missing: none.json\n')

    def test_pk10_fix3_r304_a_removal_that_fails_is_retried_and_what_stays_is_named(self):
        # PK10-R-304 (A4): `name`'s temporary file or execution.json has to be removed after a failure (every time, but for
        # 'once'), and os.unlink fails once (nothing stays) or every time (what stays is named; no line denies it).
        for name,op,once in (('stdout.log','write',True),('stderr.log','write',True),('stdout.log','replace',False),
                             ('stderr.log','replace',False),('execution.json','write',False),('execution.json','hash',False)):
            for persistent in (False,True):
                with self.subTest(name=name,op=op,once=once,unlink='every time' if persistent else 'once'):
                    with fault('unlink',name,once=not persistent) as failed,fault(op,name,once=once):
                        rc,escaped,record,out=self.unproved('interrupted',f'unlink-{name}-{op}-{persistent}')
                    self.assertTrue(failed,'premise: os.unlink failed')
                    left=sorted(p.name for p in out.iterdir() if p.name.startswith('.') or (p.name=='execution.json' and not once))
                    if not persistent:
                        self.assertEqual(left,[],'one failed removal leaves a file')
                        if once:self.assert_recorded('interrupted',rc,escaped,record,out,f'{name}: snapshot failed')
                        # atomic_json's own failed os.unlink replaces the error it cleans up after.
                        else:self.assert_incomplete('interrupted',rc,escaped,out,'injected '+('unlink' if (name,op)==('execution.json','write') else op))
                        continue
                    self.assertEqual((escaped,rc),(None,130));self.assertTrue(left,'premise: a file stays')
                    said=(out/'stderr.log').read_text(encoding='utf-8') if once else self.runner_stderr.getvalue()
                    for file in left:self.assertTrue(any(f'{file} not removed: ' in l for l in said.splitlines()),f'{file} stays and is not named: {said!r}')
                    if once:self.assert_valid_record(escaped,record);self.assertEqual(self.verdict(record['stderr']),'ok');continue
                    self.assertEqual(said.splitlines()[0],'EVIDENCE INCOMPLETE')
                    self.assertIn('an execution.json that is still here is not a complete record: do not use it',said.splitlines())

if __name__=='__main__':unittest.main()
