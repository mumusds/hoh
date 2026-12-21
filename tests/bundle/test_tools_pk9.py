"""M4 pre-QA package PK9: tools/common.py terminate_group (COMMON-TERMGROUP, CR-069) and tools/agent_task.py's parent
session variables (LOW16-S1B-3). Synthetic processes only; every process a test starts is ended by its recorded pid and
start time, never by name."""
import contextlib,errno,json,os,platform,signal,subprocess,sys,tempfile,threading,time,unittest
from pathlib import Path
from unittest.mock import patch
import helpers  # noqa: F401  (puts tools/ on sys.path)
import common
from common import GroupNotProved,Terminated,execute,install_interrupt_handlers,restore_handlers,terminate_group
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

def member_leader_argv(root,leader_exits=False):
    """A leader that starts a MEMBER (its pid in root/member.pid) and sleeps, or exits once the member is there."""
    pidfile=str(root/'member.pid')
    return [sys.executable,'-c',f'import os,subprocess,sys,time\nsubprocess.Popen([sys.executable,"-c",{MEMBER!r},{pidfile!r}])\n'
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
        self.assertIsNone(outcome,'P2 proves the group empty before the reap')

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

if __name__=='__main__':unittest.main()
