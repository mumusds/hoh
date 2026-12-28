"""ADR-045 S2-b: tools/agent_snapshot.py (make / verify / delete, root rule, snapshot.json) and preflight
--agent-snapshot, with stand-in installation trees. Synthetic: no real agent installation is read or run."""
import ast,contextlib,errno,fcntl,functools,hashlib,io,json,os,re,signal,stat,subprocess,sys,tempfile,textwrap,threading,time,unittest
from pathlib import Path
from typing import Callable
from unittest.mock import patch
from helpers import ROOT
import agent_snapshot as snap

PY=sys.executable
TRACED=('HOME','TMPDIR','XDG_CONFIG_HOME','XDG_DATA_HOME','XDG_CACHE_HOME','XDG_STATE_HOME','CODEX_HOME','CLAUDE_CONFIG_DIR',
        'PI_CODING_AGENT_DIR','DISABLE_AUTOUPDATER','DISABLE_UPDATES','PI_SKIP_VERSION_CHECK','PI_OFFLINE','PI_TELEMETRY','PATH')
SENTINEL='sentinel-value-never-recorded'

# The stand-ins name the switches split, so a stand-in without the Claude switch literals really lacks them.
KEEP='['+','.join(repr(k).replace("'DISABLE_","'DISABLE_'+'") for k in TRACED)+']'

def trace_head(trace: Path, name: str) -> str:
    return (f'import json,os,sys\n'
            f'with open({str(trace)!r},"a") as _f:_f.write(json.dumps({{"name":{name!r},"argv0":os.path.abspath(sys.argv[0]),'
            f'"args":sys.argv[1:],"env":{{k:os.environ.get(k) for k in {KEEP}}},"names":sorted(os.environ)}})+"\\n")\n'
            f'a=sys.argv[1:]\n')

def write(path: Path, text: str, mode: int=0o644, shebang: str|None=None) -> Path:
    path.parent.mkdir(parents=True,exist_ok=True)
    path.write_text((shebang+'\n' if shebang else '')+text);path.chmod(mode);return path

def link(path: Path, target: str) -> Path:
    path.parent.mkdir(parents=True,exist_ok=True);os.symlink(target,path);return path

class StandIn:
    """A user installation of the three agents and Node laid out as on the developer VM (ADR-045 decision 1), every
    executable a Python stand-in that appends what it saw to a trace file."""
    def __init__(self, base: Path, *, hoisted=False, hard_link=False, claude_literals=True, pi_literal=True,
                 pi_help='pi --mode --session-dir --no-extensions', bad_link=None, codex_version='codex-cli 0.171.0',
                 version_exit=0):
        self.base=base;self.trace=base/'trace.jsonl';home=base/'home';self.home=home
        tr=lambda name:trace_head(self.trace,name)
        lit='# DISABLE_AUTOUPDATER DISABLE_UPDATES\n' if claude_literals else '# no switches\n'
        self.claude_bin=write(home/'.local/share/claude/versions/2.1.333',lit+tr('claude')+
            f'if a==["--version"]:print("2.1.333 (Claude Code)");sys.exit({version_exit})\n'
            'if a==["--help"]:print("Usage: claude --output-format --verbose --dangerously-skip-permissions");sys.exit(0)\n'
            'sys.exit(9)\n',0o755,f'#!{PY}')
        write(home/'.local/share/claude/versions/2.1.332','old\n',0o755)
        link(home/'.local/bin/claude','../share/claude/versions/2.1.333')
        nvm=base/'nvm/versions/node/v26.13.0';self.nvm_bin=nvm/'bin'
        write(nvm/'bin/node',tr('node')+'if a==["--version"]:print("v26.13.0");sys.exit(0)\nos.execv(sys.executable,[sys.executable]+a)\n',0o755,f'#!{PY}')
        pkg=nvm/'lib/node_modules/@openai/codex';self.codex_pkg=pkg
        write(pkg/'package.json',json.dumps({'name':'@openai/codex','version':'0.171.0','bin':{'codex':'bin/codex.js'}}))
        write(pkg/'bin/codex.js',tr('codex.js')+
            'here=os.path.dirname(os.path.realpath(sys.argv[0]));pkg=os.path.dirname(here)\n'
            'nested=os.path.join(pkg,"node_modules","@openai","codex-linux-x64")\n'
            'plat=nested if os.path.isdir(nested) else os.path.join(os.path.dirname(pkg),"codex-linux-x64")\n'
            'native=os.path.join(plat,"vendor","x86_64-unknown-linux-musl","bin","codex")\n'
            'os.execv(native,[native]+a)\n',0o755,'#!/usr/bin/env node')
        plat=(nvm/'lib/node_modules/@openai/codex-linux-x64') if hoisted else (pkg/'node_modules/@openai/codex-linux-x64')
        self.platform=plat
        write(plat/'package.json',json.dumps({'name':'@openai/codex-linux-x64','version':'0.171.0'}))
        write(plat/'vendor/x86_64-unknown-linux-musl/bin/codex',tr('codex-native')+
            f'if a==["--version"]:print({codex_version!r});sys.exit(0)\n'
            'if a==["exec","--help"]:print("Usage: codex exec --json --dangerously-bypass-approvals-and-sandbox");sys.exit(0)\n'
            'if a==["app-server","--help"]:print("Usage: codex app-server --listen");sys.exit(0)\n'
            'sys.exit(9)\n',0o755,f'#!{PY}')
        write(plat/'vendor/x86_64-unknown-linux-musl/codex-path/rg','rg\n',0o755)
        link(nvm/'bin/codex','../lib/node_modules/@openai/codex/bin/codex.js')
        agent=home/'.pi/agent';self.pi_agent=agent
        write(agent/'bin/pi',tr('user-pi-launcher')+'sys.exit(42)\n',0o755,f'#!{PY}')
        link(home/'.local/bin/pi','../../.pi/agent/bin/pi')
        write(agent/'install/current-version','1.6.1\n')
        (agent/'install/staging').mkdir(parents=True)
        rel=agent/'install/releases/1.6.1/node_modules';self.pi_release=rel
        entry=rel/'@earendil-works/pi-coding-agent/dist/bundle/cli.js'
        write(entry,('# reads PI_MANAGED_INSTALL_ROOT through main.js\n' if pi_literal else '# no managed root\n')+tr('pi')+
            'if a==["--version"]:print("1.6.1");sys.exit(0)\n'
            f'if a==["--help"]:print({pi_help!r});sys.exit(0)\n'
            'sys.exit(9)\n',0o755,'#!/usr/bin/env node')
        write(rel/'@earendil-works/pi-coding-agent/dist/main.js',
              'const x = 1;\nif (process.env.PI_MANAGED_INSTALL_ROOT) {\n  cleanupManagedInstall(process.env.PI_MANAGED_INSTALL_ROOT);\n}\n'
              if pi_literal else 'const x = 1;\n')
        write(rel/'@earendil-works/pi-coding-agent/dist/package-manager-cli.js','export function cleanupManagedInstall(root) {}\n')
        write(rel/'@earendil-works/pi-coding-agent/package.json',json.dumps({'name':'@earendil-works/pi-coding-agent','version':'1.6.1'}))
        link(rel/'.bin/pi','../@earendil-works/pi-coding-agent/dist/bundle/cli.js')
        write(rel/'native-mod/build/Release/addon.node',"\x7fELF stand-in native module\n",0o755)
        if hard_link:os.link(rel/'native-mod/build/Release/addon.node',rel/'native-mod/build/Release/twin.node')
        if bad_link:link(rel/'native-mod/bad',bad_link)
        self.environ={'PATH':f'{home}/.local/bin:{self.nvm_bin}:/usr/bin:/bin','LANG':'C.UTF-8',
                      'PI_MANAGED_INSTALL_ROOT':SENTINEL,'NODE_OPTIONS':SENTINEL,'LD_PRELOAD':'','CODEX_MANAGED_BY_NPM':SENTINEL,
                      'HOH_AGENT_SNAPSHOT_ROOT':SENTINEL,'CLAUDECODE':'1','HOME':str(home)}

    def calls(self) -> list[dict]:
        return [json.loads(l) for l in self.trace.read_text().splitlines()] if self.trace.exists() else []

def drop_agent(reg: dict) -> dict:
    """A registration that no longer names pi (its files stay in the manifest)."""
    reg=dict(reg);reg['agents']={k:v for k,v in reg['agents'].items() if k!='pi'};return reg

def tree_state(path: Path) -> dict:
    """Every entry under path with its lstat mode, size, link target and content hash: 'nothing changed' evidence."""
    out={}
    for d,dirs,files in os.walk(path,followlinks=False):
        for n in ['.']+dirs+files:
            p=Path(d) if n=='.' else Path(d)/n;st=p.lstat();rel=str(p.relative_to(path))
            out[rel]=(st.st_mode,st.st_size,os.readlink(p) if stat.S_ISLNK(st.st_mode) else
                      hashlib.sha256(p.read_bytes()).hexdigest() if stat.S_ISREG(st.st_mode) else None)
    return out

class Interrupted(Exception):
    """Raised by the test's own SIGINT/SIGTERM handlers: a tool without handlers fails the test, not the runner."""

def raising_handlers(test: unittest.TestCase) -> None:
    def handler(signum,frame):raise Interrupted(signal.Signals(signum).name)
    previous={s:signal.signal(s,handler) for s in (signal.SIGINT,signal.SIGTERM)}
    test.addCleanup(lambda:[signal.signal(s,h) for s,h in previous.items()])
    test.handlers=handler

def live_thread(test: unittest.TestCase) -> None:
    """A second thread in this process, as a bundle run has: the kernel may deliver a process-directed signal to it,
    so a signal mask of the calling thread shields nothing (found by the fix-round-1 bundle run)."""
    stop=threading.Event();th=threading.Thread(target=stop.wait,args=(120,),daemon=True);th.start()
    test.addCleanup(lambda:(stop.set(),th.join(5)))

def alive(pid: int) -> bool:
    """A process that exists and is neither a zombie nor exit-dead (state Z or X, as rss_poll.py)."""
    try:return Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')',1)[1].split()[0] not in (b'Z', b'X')
    except (OSError,IndexError):return False

def sigkill_gone_ok(pid: int) -> None:
    """SIGKILL a process the caller has just found alive (test cleanup, FLAKE-51). It can exit between the check and
    the signal; then it is already gone, which is what the caller wants, so ESRCH is not an error. Every other error
    still raises."""
    try:os.kill(pid,signal.SIGKILL)
    except ProcessLookupError:pass

CHECKS=frozenset({'alive','alive_as','same_process','ended'})

def check_then_signal_lines(source: str) -> list[int]:
    """The lines of `source` that signal a process after the same function (or lambda, or module) checked whether it is
    there, without tolerating ESRCH (FLAKE-51, FLK5152-R-103): the process can exit between the check and the signal.
    A check is a call of alive, alive_as, same_process or ended (exact names) or an os.kill(pid, 0) probe, outside an
    assertion (a test's own step after an assertion that it is alive keeps ESRCH a finding). A signal is os.kill or
    os.killpg (not signal 0), tolerated inside a try with a ProcessLookupError/OSError handler or under
    contextlib.suppress of one; or signal_owned, which asserts the identity again, so only an AssertionError
    handler tolerates it."""
    tree=ast.parse(source)
    parent={child:node for node in ast.walk(tree) for child in ast.iter_child_nodes(node)}
    def ancestors(node):
        while node in parent:
            node=parent[node];yield node
    def name(call):
        f=call.func
        return f.id if isinstance(f,ast.Name) else f.attr if isinstance(f,ast.Attribute) else None
    def os_signal(call):
        f=call.func
        return isinstance(f,ast.Attribute) and f.attr in ('kill','killpg') and isinstance(f.value,ast.Name) and f.value.id=='os'
    def probe(call):
        return os_signal(call) and call.func.attr=='kill' and len(call.args)==2 and isinstance(call.args[1],ast.Constant) \
            and call.args[1].value==0
    def scope(node):
        return next(a for a in ancestors(node) if isinstance(a,(ast.FunctionDef,ast.AsyncFunctionDef,ast.Lambda,ast.Module)))
    def asserted(node):
        for a in ancestors(node):
            if isinstance(a,ast.Assert) or isinstance(a,ast.Call) and (name(a) or '').startswith('assert'):return True
            if isinstance(a,(ast.stmt,ast.Lambda)):return False
        return False
    def names_of(handler_type):
        types=handler_type.elts if isinstance(handler_type,ast.Tuple) else [handler_type]
        return {t.id if isinstance(t,ast.Name) else getattr(t,'attr',None) for t in types}
    def tolerated(node,errors):
        child=node
        for a in ancestors(node):
            if isinstance(a,(ast.FunctionDef,ast.AsyncFunctionDef,ast.Lambda)):return False
            if isinstance(a,ast.Try) and child in a.body and any(
                    (h.type is None or names_of(h.type)&errors)
                    and not any(isinstance(s,ast.Raise) for s in h.body) for h in a.handlers):
                return True
            if isinstance(a,ast.With) and child in a.body and any(
                    isinstance(i.context_expr,ast.Call) and name(i.context_expr)=='suppress'
                    and any(names_of(x)&errors for x in i.context_expr.args) for i in a.items):
                return True
            child=a
        return False
    at=lambda node:(node.lineno,node.col_offset)
    checks={}
    for node in ast.walk(tree):
        if isinstance(node,ast.Call) and (name(node) in CHECKS or probe(node)) and not asserted(node):
            checks.setdefault(scope(node),[]).append(at(node))
    lines=set()
    for node in ast.walk(tree):
        if not isinstance(node,ast.Call) or probe(node):continue
        if os_signal(node):errors={'ProcessLookupError','OSError','Exception','BaseException'}
        elif name(node)=='signal_owned':errors={'AssertionError','Exception','BaseException'}
        else:continue
        if any(c<at(node) for c in checks.get(scope(node),())) and not tolerated(node,errors):lines.add(node.lineno)
    return sorted(lines)

def proc_name_text_lines(text: str) -> list[int]:
    """The lines of `text` (Python source) that read a /proc stat, comm or status file as text (FLAKE-52), except one
    of /proc/self/, the reader's own name, as long as the path does not leave it with '..' (FLK5152-R-202)."""
    names='(?:'+'stat|comm|stat'+'us)'
    patterns=[re.compile(names+r"""['"]\)\.read_text\("""),
              re.compile(r"""open\(\s*f?(['"])/proc/.*?/"""+names+r"""\1\s*\)"""),
              re.compile(r"""\b"""+names+r"""\.read_text\(""")]
    lines=set()
    for n,line in enumerate(text.splitlines(),1):
        for pat in patterns:
            for m in pat.finditer(line):
                start=line.rfind('/proc/',0,m.end())
                if start>=0 and line.startswith('/proc/'+'self/',start) and '/..' not in line[start:m.end()]:continue
                lines.add(n)
    return sorted(lines)

def outside_mode(path: Path) -> tuple[int,int]:
    st=path.stat();return stat.S_IMODE(st.st_mode),st.st_nlink

def make_writable(path: Path) -> None:
    """Test cleanup of a read-only tree the tool left on purpose."""
    if not path.exists():return
    for d,dirs,files in os.walk(path):os.chmod(d,0o755)

@functools.cache
def scratch_outside_tmp() -> Path|None:
    """The caller's TMPDIR, else the directory that holds this checkout, the first one outside /tmp and outside every
    checkout of the repository (as a snapshot root must be); None in a layout where neither is (S2B2-R-105)."""
    for d in (os.environ.get('TMPDIR'),str(ROOT.parent)):
        if not d or not os.path.isdir(d) or not os.access(d,os.W_OK):continue
        d=Path(d).resolve()
        if not d.is_relative_to(Path('/tmp').resolve()) and not snap.root_problems(d/'hoh-snap-test'):return d
    return None

def scratch_parent() -> Path:
    """Where these tests make their temporary directories: outside /tmp where the layout allows."""
    return scratch_outside_tmp() or Path(tempfile.gettempdir()).resolve()

class Base(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='hoh-snap-test-',dir=scratch_parent());self.addCleanup(self.cleanup)
        self.base=Path(self.tmp.name).resolve();self.root=self.base/'snaps'
        p=patch.object(snap,'TMP_ROOTS',());p.start();self.addCleanup(p.stop)
    def cleanup(self):
        make_writable(self.base);self.tmp.cleanup()
    def made(self, **kw) -> tuple[StandIn,dict]:
        s=StandIn(self.base/'install',**kw)
        return s,snap.make(self.root,s.environ,task='t11s2b')
    def staging_children(self) -> list[str]:
        return sorted(os.listdir(self.root/'.staging')) if (self.root/'.staging').exists() else []

class RootRule(unittest.TestCase):
    def git(self,*a):subprocess.run(['git',*a],check=True,capture_output=True)
    def test_t11s2b_root_env_override_wins(self):
        self.assertEqual(snap.snapshot_root({'HOH_AGENT_SNAPSHOT_ROOT':'/srv/snaps'},ROOT),Path('/srv/snaps'))
    def test_t11s2b_relative_env_root_is_blocked(self):
        with self.assertRaises(snap.Blocked):snap.snapshot_root({'HOH_AGENT_SNAPSHOT_ROOT':'rel/snaps'},ROOT)
    def test_t11s2b_main_checkout_and_worktree_give_the_same_root(self):
        with tempfile.TemporaryDirectory(prefix='hoh-snap-root-',dir=scratch_parent()) as d:
            dev=Path(d).resolve();main=dev/'hoh';wt=dev/'hoh-wt/x'
            self.git('init','-q',str(main));self.git('-C',str(main),'-c','user.email=t@invalid.example','-c','user.name=t','commit','-q','--allow-empty','-m','x')
            self.git('-C',str(main),'worktree','add','-q',str(wt))
            want=dev/'hoh-agent-snapshots'
            self.assertEqual(snap.snapshot_root({},main),want)
            self.assertEqual(snap.snapshot_root({},wt),want)
    def test_t11s2b_no_git_and_no_env_is_blocked(self):
        with tempfile.TemporaryDirectory(prefix='hoh-snap-root-',dir=scratch_parent()) as d:
            with self.assertRaises(snap.Blocked) as c:snap.snapshot_root({},Path(d))
            self.assertIn('HOH_AGENT_SNAPSHOT_ROOT',str(c.exception))
    def test_t11s2b_make_refuses_a_root_in_a_checkout_or_under_tmp(self):
        self.assertTrue(snap.root_problems(ROOT/'snaps'))
        self.assertTrue(snap.root_problems(Path('/tmp/hoh-agent-snapshots')))
        self.assertTrue(snap.root_problems(Path('relative')))
        self.assertEqual(snap.root_problems(ROOT.parent/'hoh-agent-snapshots-test-only'),[])
    def test_t11s2b_fix1_every_checkout_is_refused_from_any_checkout_of_the_repository(self):
        # S2B-R-102 (M5): the main checkout and every sibling worktree, seen from each of them.
        with tempfile.TemporaryDirectory(prefix='hoh-snap-root-',dir=scratch_parent()) as d,patch.object(snap,'TMP_ROOTS',()):
            dev=Path(d).resolve();main=dev/'hoh';wts=[dev/'hoh-wt/a',dev/'hoh-wt/b']
            self.git('init','-q',str(main));self.git('-C',str(main),'-c','user.email=t@invalid.example','-c','user.name=t','commit','-q','--allow-empty','-m','x')
            for wt in wts:self.git('-C',str(main),'worktree','add','-q',str(wt))
            for checkout in [main,*wts]:
                for inside in [main,*wts]:
                    with self.subTest(checkout=str(checkout.relative_to(dev)),inside=str(inside.relative_to(dev))):
                        self.assertIn(f'the snapshot root {inside/"snaps"} is inside the checkout {inside}',
                                      snap.root_problems(inside/'snaps',checkout))
                self.assertEqual(snap.root_problems(dev/'hoh-agent-snapshots',checkout),[])

class RootRefusal(unittest.TestCase):
    def test_t11s2b_make_refuses_a_tmp_root_before_creating_anything(self):
        root=Path(tempfile.gettempdir()).resolve()/'hoh-agent-snapshots-refused-t11s2b'
        with patch.object(snap,'TMP_ROOTS',(Path(tempfile.gettempdir()),)):
            with self.assertRaises(snap.Blocked):snap.make(root,{'PATH':'/usr/bin:/bin'},task='t11s2b')
        self.assertFalse(os.path.lexists(root))

class Manifest(Base):
    def tree(self) -> Path:
        t=self.base/'t';(t/'d').mkdir(parents=True)
        write(t/'d/f','x',0o444);write(t/'x','y',0o555);link(t/'l','d/f')
        os.chmod(t/'d',0o555);os.chmod(t,0o555);return t
    def lines(self,t):
        s=snap.scan_tree(t);return s.lines,s.problems
    def test_t11s2b_manifest_lists_every_entry_with_its_line_format(self):
        t=self.tree();lines,problems=self.lines(t)
        self.assertEqual(problems,[])
        h=lambda b:hashlib.sha256(b).hexdigest()
        self.assertEqual(lines,['dir . 0555','dir d 0555',f'file d/f 0444 1 {h(b"x")}','symlink l d/f',f'file x 0555 1 {h(b"y")}'])
        self.assertEqual(snap.closure_of(lines),h(('\n'.join(lines)+'\n').encode()))
        self.assertEqual(self.lines(t),(lines,[]))  # stable
    def test_t11s2b_snapshot_json_is_not_in_the_closure(self):
        t=self.tree();before=self.lines(t);os.chmod(t,0o755);write(t/'snapshot.json','{}',0o444);os.chmod(t,0o555)
        self.assertEqual(self.lines(t),before)
    def test_t11s2b_every_change_kind_changes_the_manifest(self):
        changes={
            'content':lambda t:(os.chmod(t/'d',0o755),os.chmod(t/'d/f',0o644),(t/'d/f').write_text('z'),os.chmod(t/'d/f',0o444),os.chmod(t/'d',0o555)),
            'file mode':lambda t:os.chmod(t/'x',0o444),
            'link target':lambda t:(os.chmod(t,0o755),os.unlink(t/'l'),os.symlink('x',t/'l'),os.chmod(t,0o555)),
            'dir mode':lambda t:os.chmod(t/'d',0o500),
            'extra':lambda t:(os.chmod(t,0o755),write(t/'new','n',0o444),os.chmod(t,0o555)),
            'missing':lambda t:(os.chmod(t/'d',0o755),os.unlink(t/'d/f'),os.chmod(t/'d',0o555)),
        }
        for name,change in changes.items():
            with self.subTest(name):
                make_writable(self.base/'t');import shutil;shutil.rmtree(self.base/'t',ignore_errors=True)
                t=self.tree();before,_=self.lines(t);change(t)
                self.assertNotEqual(self.lines(t)[0],before)
    def test_t11s2b_invalid_entries_are_reported(self):
        cases={
            'writable file':lambda t:os.chmod(t/'x',0o755),
            'writable dir':lambda t:os.chmod(t/'d',0o755),
            'writable root':lambda t:os.chmod(t,0o755),
            'hard link':lambda t:(os.chmod(t,0o755),os.link(t/'x',t/'x2'),os.chmod(t,0o555)),
            'fifo':lambda t:(os.chmod(t,0o755),os.mkfifo(t/'p'),os.chmod(t,0o555)),
            'absolute link':lambda t:(os.chmod(t,0o755),os.symlink(str(t/'x'),t/'abs'),os.chmod(t,0o555)),
            'dangling link':lambda t:(os.chmod(t,0o755),os.symlink('nowhere',t/'dang'),os.chmod(t,0o555)),
            'escaping link':lambda t:(os.chmod(t,0o755),os.symlink('../outside',t/'esc'),os.chmod(t,0o555)),
        }
        write(self.base/'outside','o')
        for name,change in cases.items():
            with self.subTest(name):
                make_writable(self.base/'t');import shutil;shutil.rmtree(self.base/'t',ignore_errors=True)
                t=self.tree();change(t)
                self.assertTrue(self.lines(t)[1],name)
    # ---- fix round 3
    @staticmethod
    def kernel_verdict(link: Path, tree: Path) -> str:
        """What the kernel makes of the link at run time: 'ok' when it ends inside tree, 'escapes' when it ends outside,
        'dangling' when the open fails (ENOENT, ENOTDIR, ELOOP)."""
        try:fd=os.open(link,os.O_PATH|os.O_CLOEXEC)
        except OSError:return 'dangling'
        try:at=os.readlink(f'/proc/self/fd/{fd}')
        finally:os.close(fd)
        return 'ok' if at==str(tree) or at.startswith(str(tree)+'/') else 'escapes'
    @staticmethod
    def tool_verdict(rel: str, problems: list[str]) -> str:
        mine=[p for p in problems if p.startswith(f'{rel}: ')]
        if not mine:return 'ok'
        if len(mine)!=1:return '; '.join(mine)
        return 'escapes' if 'escapes the snapshot' in mine[0] else 'dangling' if 'dangling symlink' in mine[0] else mine[0]
    def test_t11s2b_fix3_link_verdicts_follow_the_kernels_runtime_resolution(self):
        # S2B-R-451 (MB4) and S2B-R-454: every escaping target exists outside the tree, so the kernel resolves it there
        # instead of failing; a '..' at the tree's top leaves it (the kernel does not clamp there), '..' is taken
        # physically after a symlink, and a component after a non-directory is ENOTDIR.
        outer=self.base/'outer';t=outer/'t'
        (t/'d/sub').mkdir(parents=True);write(t/'d/f','f');write(t/'x','x');write(t/'bin/claude','c')
        write(outer/'x','outside');write(outer/'bin/claude','outside')
        cases={'up-x':('../x','escapes'),                 # clamped at t it would be t/x, which exists (MB4)
               'd/up2-x':('../../x','escapes'),
               'd/sub/deep':('../../../bin/claude','escapes'),
               'lup':('..','escapes'),
               'up-link':('lup/x','escapes'),
               'd/in':('../x','ok'),
               'd/sub/in':('../f','ok'),
               'via':('d/sub/../f','ok'),
               'lsub':('d/sub','ok'),
               'phys':('lsub/../f','ok'),                 # physical: lsub is d/sub, so '..' is d and d/f exists
               'file-dotdot':('x/../x','dangling'),       # ENOTDIR (S2B-R-454)
               'file-slash':('x/','dangling'),
               'file-dot':('d/f/.','dangling'),
               'nowhere':('nope','dangling'),
               'loop':('loop','dangling')}
        for rel,(target,_) in cases.items():link(t/rel,target)
        link(t/'reenter','../t/x')  # leaves the tree and comes back by its current name
        problems=snap.scan_tree(t).problems
        for rel,(target,want) in cases.items():
            with self.subTest(rel=rel,target=target):
                self.assertEqual(self.kernel_verdict(t/rel,t),want)
                self.assertEqual(self.tool_verdict(rel,problems),want,problems)
        # Stricter than the kernel on purpose: C' is renamed from .staging into the root, so its name is not stable.
        self.assertEqual((self.kernel_verdict(t/'reenter',t),self.tool_verdict('reenter',problems)),('ok','escapes'))

def proc_diag(pid: int) -> str:
    """state, ppid and pgid from /proc/<pid>/stat (bytes, FLAKE-52), or 'gone'."""
    try:
        f=Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')',1)[1].split()
        return f'state={f[0].decode("ascii","replace")} ppid={int(f[1])} pgid={int(f[2])}'
    except (OSError,IndexError,ValueError):
        return 'gone'

class Make(Base):
    def test_t11s2b_make_lays_out_the_three_agents_and_node_read_only(self):
        s,r=self.made()
        self.assertEqual(r['status'],'OK',r)
        c=Path(r['path']);self.assertEqual(c.parent,self.root)
        self.assertRegex(c.name,r'^snap-\d{8}-[0-9a-f]{12}$');self.assertEqual(c.name[-12:],r['closure_sha256'][:12])
        self.assertTrue(stat.S_ISREG((c/'bin/claude').lstat().st_mode))
        self.assertEqual(os.readlink(c/'bin/codex'),'../codex/lib/node_modules/@openai/codex/bin/codex.js')
        self.assertEqual(os.readlink(c/'bin/pi'),'../pi/releases/1.6.1/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js')
        self.assertTrue((c/'codex/lib/node_modules/@openai/codex/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex').is_file())
        self.assertTrue((c/'node/bin/node').is_file())
        for d,dirs,files in os.walk(c):
            for n in ['.']+dirs+files:
                st=(Path(d)/n).lstat()
                if not stat.S_ISLNK(st.st_mode):self.assertEqual(st.st_mode&0o222,0,Path(d)/n)
        with self.assertRaises(PermissionError):(c/'bin/new').write_text('x')
        self.assertEqual(stat.S_IMODE(c.stat().st_mode),0o555)  # readable like every other directory of C'
        self.assertEqual(snap.verify(c)['result'],'OK')
        self.assertEqual(self.staging_children(),[])
        self.assertTrue((self.root/'.locks').is_dir())
    def test_t11s2b_registration_carries_versions_help_and_missing_flags(self):
        s,r=self.made(pi_help='pi --mode')
        reg=json.loads((Path(r['path'])/'snapshot.json').read_text())
        self.assertEqual(reg['maker']['tool'],'tools/agent_snapshot.py')
        self.assertEqual(reg['snapshot_id'],Path(r['path']).name)
        a=reg['agents'];p=reg['probes']
        self.assertEqual((a['claude']['version_line'],a['claude']['semver']),('2.1.333 (Claude Code)','2.1.333'))
        self.assertEqual((a['codex']['version_line'],a['codex']['semver']),('codex-cli 0.171.0','0.171.0'))
        self.assertEqual((a['pi']['version_line'],a['pi']['semver']),('1.6.1','1.6.1'))
        self.assertEqual((reg['node']['version_line'],reg['node']['relpath']),('v26.13.0','node/bin/node'))
        self.assertEqual(a['claude']['implementation_relpath'],'bin/claude')
        self.assertEqual(a['codex']['launcher_relpath'],'bin/codex')
        self.assertEqual(a['codex']['layout'],'npm-nested')
        self.assertTrue(a['codex']['implementation_relpath'].endswith('vendor/x86_64-unknown-linux-musl/bin/codex'))
        self.assertEqual(a['pi']['implementation_relpath'],'pi/releases/1.6.1/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js')
        self.assertEqual(set(p['codex']['help']),{'exec_help','app_server_help'});self.assertEqual(set(p['claude']['help']),{'help'})
        self.assertEqual(p['codex']['help']['exec_help']['argv'],['bin/codex','exec','--help'])
        self.assertEqual(p['claude']['version']['argv'],['bin/claude','--version'])
        self.assertIn('--dangerously-bypass-approvals-and-sandbox',p['codex']['help']['exec_help']['help_text'])
        self.assertEqual(p['codex']['help']['exec_help']['help_sha256'],hashlib.sha256(p['codex']['help']['exec_help']['help_text'].encode()).hexdigest())
        self.assertEqual((p['claude']['missing_flags'],p['codex']['missing_flags'],p['pi']['missing_flags']),([],[],['--session-dir']))
        self.assertEqual(reg['claude_switch_literals'],{'DISABLE_AUTOUPDATER':True,'DISABLE_UPDATES':True})
        self.assertTrue(any(g['file'].endswith('dist/main.js') for g in reg['pi_guard']))
        self.assertTrue(all(isinstance(g['line'],int) for g in reg['pi_guard']))
        self.assertEqual(reg['user_install_observed']['before'],reg['user_install_observed']['after'])
        self.assertEqual(reg['closure_sha256'],snap.closure_of(reg['manifest']))
        files={f['path'] for f in a['pi']['files']};self.assertIn('pi/releases/1.6.1/node_modules/native-mod/build/Release/addon.node',files)
        self.assertIn({'path':'bin/pi','target':'../pi/releases/1.6.1/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js'},a['pi']['symlinks'])
        # S2B-R-201: the six identity hashes, computed here from the copies (through bin/<agent>) and from the sources.
        c=Path(r['path']);h=lambda p:hashlib.sha256(Path(p).read_bytes()).hexdigest()
        cli=s.pi_release/'@earendil-works/pi-coding-agent/dist/bundle/cli.js'
        sources={'claude':(s.claude_bin,s.claude_bin),'codex':(s.codex_pkg/'bin/codex.js',s.platform/'vendor/x86_64-unknown-linux-musl/bin/codex'),
                 'pi':(cli,cli)}
        for agent,(launcher,impl) in sources.items():
            with self.subTest(agent):
                copy=Path(os.path.realpath(c/'bin'/agent));self.assertTrue(copy.is_relative_to(c),copy)
                self.assertEqual(a[agent]['launcher_sha256'],h(copy));self.assertEqual(a[agent]['launcher_sha256'],h(launcher))
                self.assertEqual(a[agent]['implementation_sha256'],h(c/a[agent]['implementation_relpath']))
                self.assertEqual(a[agent]['implementation_sha256'],h(impl))
        self.assertNotEqual(a['codex']['launcher_sha256'],a['codex']['implementation_sha256'])
        self.assertEqual(reg['node']['sha256'],h(c/'node/bin/node'));self.assertEqual(reg['node']['sha256'],h(s.nvm_bin/'node'))
    def test_t11s2b_probes_run_the_copies_in_e_probe_never_a_user_launcher(self):
        s,r=self.made();calls=s.calls();self.assertTrue(calls)
        staging=str(self.root/'.staging')+'/'
        names={c['name'] for c in calls}
        self.assertEqual(names,{'claude','codex.js','codex-native','pi','node'})
        for c in calls:
            self.assertTrue(c['argv0'].startswith(staging),c)  # a copy under staging, not the user's tree
            e=c['env']
            self.assertTrue(e['HOME'].startswith(staging) and e['HOME']!=c['argv0'],c)
            for k in ('TMPDIR','XDG_CONFIG_HOME','XDG_DATA_HOME','XDG_CACHE_HOME','XDG_STATE_HOME','CODEX_HOME','CLAUDE_CONFIG_DIR','PI_CODING_AGENT_DIR'):
                self.assertEqual(e[k],e['HOME'],k)
            self.assertEqual((e['DISABLE_AUTOUPDATER'],e['DISABLE_UPDATES'],e['PI_SKIP_VERSION_CHECK'],e['PI_OFFLINE'],e['PI_TELEMETRY']),('1','1','1','1','0'))
            for gone in ('PI_MANAGED_INSTALL_ROOT','NODE_OPTIONS','LD_PRELOAD','CODEX_MANAGED_BY_NPM','HOH_AGENT_SNAPSHOT_ROOT','CLAUDECODE'):
                self.assertNotIn(gone,c['names'])
            self.assertTrue(e['PATH'].startswith(staging),e['PATH'])
        self.assertFalse(any(c['name']=='user-pi-launcher' for c in calls))
        homes={c['env']['HOME'] for c in calls};self.assertGreater(len(homes),1)  # one empty dir per execution
        for h in homes:self.assertFalse(Path(h).exists(),h)
        text=(Path(r['path'])/'snapshot.json').read_text()
        self.assertNotIn(SENTINEL,text)
        reg=json.loads(text)
        for name in ('PI_MANAGED_INSTALL_ROOT','NODE_OPTIONS','LD_PRELOAD','CODEX_MANAGED_BY_NPM','HOH_AGENT_SNAPSHOT_ROOT','CLAUDECODE'):
            self.assertIn(name,reg['env_removed'])
    def test_t11s2b_hoisted_codex_platform_package_lands_hoisted(self):
        s,r=self.made(hoisted=True);c=Path(r['path'])
        self.assertTrue((c/'codex/lib/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex').is_file())
        self.assertFalse((c/'codex/lib/node_modules/@openai/codex/node_modules').exists())
        reg=json.loads((c/'snapshot.json').read_text())
        self.assertEqual(reg['agents']['codex']['layout'],'npm-hoisted')
        self.assertEqual(reg['agents']['codex']['implementation_relpath'],'codex/lib/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex')
    def test_t11s2b_a_source_hard_link_becomes_an_independent_copy(self):
        s,r=self.made(hard_link=True);c=Path(r['path'])
        d=c/'pi/releases/1.6.1/node_modules/native-mod/build/Release'
        self.assertEqual(((d/'twin.node').stat().st_nlink,(d/'addon.node').stat().st_nlink),(1,1))
        self.assertEqual(snap.verify(c)['result'],'OK')
    def test_t11s2b_an_escaping_or_absolute_source_link_is_refused_and_staging_cleaned(self):
        for target in ('../../../../../../../../outside','/etc/hostname'):
            with self.subTest(target):
                s=StandIn(self.base/f'install-{len(target)}',bad_link=target)
                with self.assertRaises(snap.MakeFailed):snap.make(self.root,s.environ,task='t11s2b')
                self.assertEqual(self.staging_children(),[])
                self.assertEqual([n for n in os.listdir(self.root) if n.startswith('snap-')],[])
    def test_t11s2b_a_copy_hash_that_differs_from_its_source_is_refused(self):
        s=StandIn(self.base/'install')
        with patch.object(snap,'copied_sha256',return_value='0'*64):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('sha256',str(c.exception))
        self.assertEqual(self.staging_children(),[])
    def test_t11s2b_a_failing_probe_fails_make_and_cleans_staging(self):
        s=StandIn(self.base/'install',version_exit=1)
        with self.assertRaises(snap.MakeFailed):snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(self.staging_children(),[]);self.assertTrue((self.root/'.staging').is_dir())
    def test_t11s2b_a_copy_reporting_another_version_than_its_source_fails(self):
        s=StandIn(self.base/'install',codex_version='codex-cli 0.172.0')
        with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('0.172.0',str(c.exception));self.assertEqual(self.staging_children(),[])
    def test_t11s2b_missing_claude_switch_literals_block(self):
        s=StandIn(self.base/'install',claude_literals=False)
        with self.assertRaises(snap.Blocked) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('DISABLE_AUTOUPDATER',str(c.exception));self.assertEqual(self.staging_children(),[])
    def test_t11s2b_missing_pi_managed_root_literal_blocks(self):
        s=StandIn(self.base/'install',pi_literal=False)
        with self.assertRaises(snap.Blocked) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('PI_MANAGED_INSTALL_ROOT',str(c.exception));self.assertEqual(self.staging_children(),[])
    def test_t11s2b_a_missing_cli_blocks(self):
        s=StandIn(self.base/'install');os.unlink(s.home/'.local/bin/claude')
        with self.assertRaises(snap.Blocked):snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(self.staging_children(),[])
    def test_t11s2b_a_signal_during_make_cleans_staging(self):
        s=StandIn(self.base/'install')
        # The node stand-in signals this process while make waits for it.
        node=s.nvm_bin/'node';text=node.read_text().replace('a=sys.argv[1:]\n','a=sys.argv[1:]\nimport signal;os.kill(os.getppid(),signal.SIGTERM)\nimport time;time.sleep(5)\n',1)
        node.write_text(text)
        previous=signal.getsignal(signal.SIGTERM)
        with self.assertRaises(snap.Terminated):snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(signal.getsignal(signal.SIGTERM),previous)
        self.assertEqual(self.staging_children(),[])
    def test_t11s2b_failed_cleanup_never_deletes_an_unregistered_staging_entry(self):
        s=StandIn(self.base/'install',version_exit=1)
        real=snap.finalize_modes
        def stray(fd,*a):
            write(Path(f'/proc/self/fd/{fd}').resolve()/'stray','not registered');real(fd,*a)
        with patch.object(snap,'finalize_modes',side_effect=stray):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        msg=str(c.exception);self.assertIn('stray',msg)
        left=self.staging_children();self.assertEqual(len(left),1)
        self.assertTrue((self.root/'.staging'/left[0]/'stray').exists())
    def test_t11s2b_a_user_installation_changing_during_make_fails(self):
        s=StandIn(self.base/'install');real=snap.observe;n={'i':0}
        def changing(environ):
            n['i']+=1;o=real(environ)
            if n['i']==2:o['pi']['install_entries'].append('update.lock')
            return o
        with patch.object(snap,'observe',side_effect=changing):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('user installation changed',str(c.exception));self.assertEqual(self.staging_children(),[])
        self.assertEqual([n for n in os.listdir(self.root) if n.startswith('snap-')],[])
    def test_t11s2b_a_task_name_that_is_not_a_plain_name_is_refused(self):
        s=StandIn(self.base/'install')
        for task in ('../escape','a/b','','.hidden'):
            with self.subTest(task):
                with self.assertRaises(ValueError):snap.make(self.root,s.environ,task=task)
        self.assertFalse(os.path.lexists(self.root));self.assertEqual(sorted(os.listdir(self.base)),['install'])
    def test_t11s2b_a_signal_while_a_probe_home_is_removed_still_removes_it(self):
        s=StandIn(self.base/'install');real=snap._remove_owned_dir;n={'i':0}
        def interrupted(parent,name):
            n['i']+=1
            if n['i']==1:os.kill(os.getpid(),signal.SIGTERM)
            return real(parent,name)
        with patch.object(snap,'_remove_owned_dir',side_effect=interrupted):
            with self.assertRaises(snap.Terminated):snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(self.staging_children(),[])
    def test_t11s2b_user_installation_is_unchanged_and_observed(self):
        s=StandIn(self.base/'install');before=tree_state(s.base/'home');nvm=tree_state(s.base/'nvm')
        r=snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(tree_state(s.base/'home'),before);self.assertEqual(tree_state(s.base/'nvm'),nvm)
        obs=json.loads((Path(r['path'])/'snapshot.json').read_text())['user_install_observed']['before']
        self.assertEqual({a:obs[a]['version'] for a in ('claude','codex','pi')},{'claude':'2.1.333','codex':'0.171.0','pi':'1.6.1'})
        self.assertEqual(obs['claude']['version_from'],str(s.claude_bin));self.assertEqual(obs['pi']['version_from'],str(s.pi_agent/'install/current-version'))
        self.assertIn('staging',obs['pi']['install_entries']);self.assertIn('2.1.332',obs['claude']['versions'])
    # ---- fix round 1
    def planted_in_finalize(self, plant):
        """finalize_modes that first runs plant(<staging copy>) once, on its top-level call."""
        real=snap.finalize_modes;done=[]
        def planted(fd,*a):
            if not done:done.append(1);plant(Path(f'/proc/self/fd/{fd}').resolve())
            return real(fd,*a)
        return patch.object(snap,'finalize_modes',side_effect=planted)
    def staging_entries(self) -> list[str]:
        left=self.staging_children();self.assertEqual(len(left),1,left)
        return sorted(os.listdir(self.root/'.staging'/left[0]))
    FOREIGN=('hard link to an outside file','plain file')
    def foreign(self, kind: str, i: int) -> tuple[Callable[[Path],None],Callable[[Path],None]]:
        """(plant at path, assert that what was planted is untouched): a file make never created, either sharing its
        inode with a file outside the root or a plain file of its own (S2B-R-101 isolates registration from links)."""
        outside=write(self.base/f'outside-{i}','foreign',0o444)
        if kind=='plain file':
            def plant(at):write(at,'foreign',0o444)
            def untouched(at):self.assertEqual((stat.S_IMODE(at.stat().st_mode),at.read_text()),(0o444,'foreign'))
        else:
            def plant(at):os.link(outside,at)
            def untouched(at):
                self.assertTrue(os.path.samefile(at,outside));self.assertEqual((outside_mode(outside),outside.read_text()),((0o444,2),'foreign'))
        return plant,untouched
    def test_t11s2b_fix1_a_copy_target_make_did_not_create_is_never_registered_chmodded_or_deleted(self):
        # S2B-R-101 (CASE-03C): bin/claude already exists in staging when make copies it.
        for i,kind in enumerate(self.FOREIGN):
            with self.subTest(kind):
                self.root=self.base/f'snaps-{i}';s=StandIn(self.base/f'install-{i}');plant,untouched=self.foreign(kind,i)
                real=snap.Staging.copy_file
                def copy_file(staging,src,rel):
                    if rel=='bin/claude':plant(staging.path/rel)
                    return real(staging,src,rel)
                with patch.object(snap.Staging,'copy_file',copy_file):
                    with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
                self.assertIn('staging cleanup stopped: unregistered entries left',str(c.exception));self.assertIn('bin/claude',str(c.exception))
                self.assertEqual(self.staging_entries(),['bin'])
                untouched(self.root/'.staging'/self.staging_children()[0]/'bin/claude')
    def test_t11s2b_fix1_a_snapshot_json_make_did_not_write_is_never_chmodded_or_deleted(self):
        # S2B-R-101 (CASE-03A): snapshot.json appears in staging before make's O_CREAT|O_EXCL.
        for i,kind in enumerate(self.FOREIGN):
            with self.subTest(kind):
                self.root=self.base/f'snaps-{i}';s=StandIn(self.base/f'install-{i}');plant,untouched=self.foreign(kind,i)
                real=snap.observe;n={'i':0}
                def observe(environ):
                    n['i']+=1;o=real(environ)
                    if n['i']==2:
                        [name]=self.staging_children();c=self.root/'.staging'/name
                        os.chmod(c,0o755);plant(c/'snapshot.json');os.chmod(c,0o555)
                    return o
                with patch.object(snap,'observe',side_effect=observe):
                    with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
                self.assertIn('staging cleanup stopped: unregistered entries left',str(c.exception));self.assertIn('snapshot.json',str(c.exception))
                self.assertEqual(self.staging_entries(),['bin','codex','node','pi','snapshot.json'])
                untouched(self.root/'.staging'/self.staging_children()[0]/'snapshot.json')
                self.assertEqual([n for n in os.listdir(self.root) if n.startswith('snap-')],[])
    def test_t11s2b_fix1_an_unregistered_snapshot_json_in_staging_stops_cleanup_before_any_change(self):
        # S2B-R-101 (CASE-03B): an early failure with a snapshot.json make never wrote.
        for i,kind in enumerate(self.FOREIGN):
            with self.subTest(kind):
                self.root=self.base/f'snaps-{i}';s=StandIn(self.base/f'install-{i}',version_exit=1);plant,untouched=self.foreign(kind,i)
                with self.planted_in_finalize(lambda d:plant(d/'snapshot.json')):
                    with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
                self.assertIn('staging cleanup stopped: unregistered entries left',str(c.exception));self.assertIn('snapshot.json',str(c.exception))
                self.assertEqual(self.staging_entries(),['bin','codex','node','pi','snapshot.json'])
                untouched(self.root/'.staging'/self.staging_children()[0]/'snapshot.json')
    def test_t11s2b_fix1_finalizing_modes_never_touches_an_inode_outside_the_registered_copies(self):
        # S2B-R-200/100 applied to make: every fchmod checks the entry first.
        plants={'unregistered hard link':(lambda d,o:os.link(o,d/'node/bin/foreign'),
                                          ['unregistered entry node/bin/foreign in the staging copy','unregistered entries left']),
                'registered file replaced by a hard link':(lambda d,o:(os.unlink(d/'node/bin/node'),os.link(o,d/'node/bin/node')),
                                                           ['node/bin/node changed after the pre-scan','hard-linked entries left'])}
        for i,(name,(plant,why)) in enumerate(plants.items()):
            with self.subTest(name):
                s=StandIn(self.base/f'install-{i}');outside=write(self.base/f'outside-{i}','foreign',0o644)
                with self.planted_in_finalize(lambda d:plant(d,outside)):
                    with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
                self.assertEqual(outside_mode(outside),(0o644,2))
                for w in why:self.assertIn(w,str(c.exception))
    def kill_grandchild(self, pidfile: Path) -> None:
        """Test cleanup of the grandchild this test's stand-in started (pid file plus its argv marker)."""
        try:pid=int(pidfile.read_text())
        except (OSError,ValueError):return
        try:mine=b't11s2b-fix1-grandchild' in Path(f'/proc/{pid}/cmdline').read_bytes()
        except OSError:return
        if mine and alive(pid):sigkill_gone_ok(pid)
    def test_t11s2b_fix1_a_second_signal_while_a_probe_group_is_terminated_still_kills_it(self):
        # S2B-R-103 (CASE-15): the probe ignores SIGTERM and has a child; make gets SIGTERM twice.
        s=StandIn(self.base/'install');pidfile=self.base/'grandchild.pid'
        code=('a=sys.argv[1:]\nimport signal,subprocess,time\n'
              'if a==["--version"]:\n'
              ' signal.signal(signal.SIGTERM,signal.SIG_IGN)\n'
              ' g=subprocess.Popen([sys.executable,"-c","import time;time.sleep(30)  # t11s2b-fix1-grandchild"])\n'
              f' open({str(pidfile)!r},"w").write(str(g.pid))\n'
              ' os.kill(os.getppid(),signal.SIGTERM);time.sleep(0.5);os.kill(os.getppid(),signal.SIGTERM);time.sleep(15)\n')
        s.claude_bin.write_text(s.claude_bin.read_text().replace('a=sys.argv[1:]\n',code,1))
        self.addCleanup(self.kill_grandchild,pidfile)
        start=time.monotonic();tg={'entered':False,'finished':False};real_tg=snap.terminate_group
        def spy_tg(p,*a,**k):
            tg['entered']=True
            try:return real_tg(p,*a,**k)
            finally:tg['finished']=True
        with patch.object(snap,'terminate_group',side_effect=spy_tg):
            with self.assertRaises(snap.Terminated):snap.make(self.root,s.environ,task='t11s2b')
        elapsed=time.monotonic()-start;pid=int(pidfile.read_text())
        deadline=time.monotonic()+3
        while alive(pid) and time.monotonic()<deadline:time.sleep(0.05)
        diag=f'elapsed={elapsed:.3f}s terminate_group_entered={tg["entered"]} terminate_group_finished={tg["finished"]} pid={pid} {proc_diag(pid)}'
        self.assertFalse(alive(pid),f'the probe group survived make ({diag})');self.assertLess(elapsed,10,diag)
        self.assertEqual(self.staging_children(),[])
    def test_t11s2b_fix1_a_signal_at_the_rename_leaves_a_complete_read_only_snapshot(self):
        # S2B-R-104 (CASE-07): rename and the final root fchmod are one masked step.
        s=StandIn(self.base/'install');real=os.rename
        def rename(*a,**k):
            real(*a,**k);os.kill(os.getpid(),signal.SIGTERM)
        with patch.object(snap.os,'rename',side_effect=rename):
            with self.assertRaises(snap.Terminated):snap.make(self.root,s.environ,task='t11s2b')
        [name]=[n for n in os.listdir(self.root) if n.startswith('snap-')];c=self.root/name
        self.assertEqual(stat.S_IMODE(c.stat().st_mode),0o555)
        v=snap.verify(c);self.assertEqual(v['result'],'OK',v)
        self.assertEqual(self.staging_children(),[])
        self.assertEqual(snap.delete(c,self.root)['status'],'DELETED')
    def test_t11s2b_fix1_a_signal_during_staging_cleanup_still_removes_the_staging_directory(self):
        # S2B-R-103/104 + DC-FLAKE68 A5: cleanup after a failed probe runs with SIGTERM masked, removes staging, and
        # raises the in-flight MakeFailed with SIGTERM attached as a note.
        s=StandIn(self.base/'install',version_exit=1);real=snap.cleanup_staging
        def interrupted(*a):
            os.kill(os.getpid(),signal.SIGTERM);return real(*a)
        with patch.object(snap,'cleanup_staging',side_effect=interrupted):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertTrue(any('SIGTERM' in n for n in getattr(c.exception,'__notes__',())),getattr(c.exception,'__notes__',()))
        self.assertEqual(self.staging_children(),[])
    def signal_after_mkdir(self, staging: bool):
        """os.mkdir that sends this process SIGTERM right after it makes the first staging directory (staging=True) or
        the first E-probe directory (staging=False) under .staging: the seam both make's own directory creation and
        tempfile.mkdtemp go through."""
        real=os.mkdir;done=[];own=f't11s2b-{os.getpid()}-'
        def mkdir(path,*a,**k):
            real(path,*a,**k);name=os.path.basename(os.fspath(path))
            if not done and name.startswith('t11s2b-') and name.startswith(own)==staging:
                done.append(name);os.kill(os.getpid(),signal.SIGTERM)
        return patch.object(snap.os,'mkdir',side_effect=mkdir),done
    def test_t11s2b_fix1_a_signal_right_after_the_staging_directory_is_made_still_removes_it(self):
        # S2B-R-104: the window between making the staging directory and the cleanup scope.
        s=StandIn(self.base/'install');p,done=self.signal_after_mkdir(staging=True)
        with p:
            with self.assertRaises(snap.Terminated):snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(len(done),1);self.assertEqual(self.staging_children(),[])
    # ---- fix round 2 (DC-S2B-FD): every change goes through the pinned directory fds and is checked against the
    # identity (st_dev, st_ino, st_ctime_ns, type) make recorded when it created or last changed the entry.
    def test_t11s2b_fix2_a_parent_swapped_for_an_outside_symlink_is_never_written_through(self):
        # S2B-R-353: bin/ is swapped for a symlink to an outside directory right before bin/claude is copied.
        s=StandIn(self.base/'install');outside=self.base/'outside';outside.mkdir();mode=stat.S_IMODE(outside.stat().st_mode)
        real=snap.Staging.copy_file;done=[]
        def copy_file(staging,src,rel):
            if rel=='bin/claude' and not done:
                done.append(1);p=staging.path/'bin';os.rmdir(p);os.symlink(str(outside),p)
            return real(staging,src,rel)
        with patch.object(snap.Staging,'copy_file',copy_file):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(os.listdir(outside),[]);self.assertEqual(stat.S_IMODE(outside.stat().st_mode),mode)
        self.assertIn('staging cleanup stopped: bin changed after make created it',str(c.exception))
        [left]=self.staging_children();self.assertTrue((self.root/'.staging'/left/'bin').is_symlink())
        self.assertEqual([n for n in os.listdir(self.root) if n.startswith('snap-')],[])
    def test_t11s2b_fix2_a_copy_hard_linked_while_it_is_written_is_never_chmodded(self):
        # S2B-R-352: an outside hard link to bin/claude made after its first write, before the copy's fchmod.
        s=StandIn(self.base/'install');alias=self.base/'outside-alias';real=os.write;done=[]
        staging=str(self.root/'.staging')+'/'
        def write_then_link(fd,data):
            n=real(fd,data)
            if not done:
                p=os.readlink(f'/proc/self/fd/{fd}')
                if p.startswith(staging) and p.endswith('/bin/claude'):done.append(p);os.link(p,alias)
            return n
        with patch.object(snap.os,'write',side_effect=write_then_link):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(len(done),1);self.assertEqual(outside_mode(alias),(0o600,2))
        self.assertIn('bin/claude: 2 hard links',str(c.exception));self.assertIn('staging cleanup stopped',str(c.exception))
    def test_t11s2b_fix2_a_copy_replaced_after_it_was_made_is_never_chmodded_or_deleted(self):
        # S2B-R-351: cleanup's pre-scan compares the entry with the identity make recorded, not with its name.
        s=StandIn(self.base/'install');foreign=write(self.base/'foreign','foreign',0o444);real=snap.Staging.copy_file;at=[]
        def copy_then_replace(staging,src,rel):
            real(staging,src,rel)
            if rel=='bin/claude':
                at.append(staging.path/rel);os.replace(foreign,staging.path/rel);raise snap.MakeFailed('injected after the replacement')
        with patch.object(snap.Staging,'copy_file',copy_then_replace):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('staging cleanup stopped: bin/claude changed after make created it',str(c.exception))
        [p]=at;self.assertEqual((stat.S_IMODE(p.stat().st_mode),p.read_text(),p.stat().st_nlink),(0o444,'foreign',1))
    def test_t11s2b_fix2_a_staging_directory_swapped_before_use_is_never_filled_or_chmodded(self):
        # S2B-R-351: the staging directory is pinned by the fd make opened on the directory it created.
        s=StandIn(self.base/'install');foreign=self.base/'foreign';foreign.mkdir(mode=0o700);real=snap._make_in;seen={}
        def swapped(staging,*a,**k):
            seen['path']=staging.path;os.rename(staging.path,self.base/'moved');os.rename(foreign,staging.path)
            os.chmod(staging.path,0o500);return real(staging,*a,**k)
        with patch.object(snap,'_make_in',swapped):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        p=seen['path'];self.assertEqual((stat.S_IMODE(p.stat().st_mode),os.listdir(p)),(0o500,[]))
        self.assertIn('is not the directory make created',str(c.exception))
        self.assertEqual([n for n in os.listdir(self.root) if n.startswith('snap-')],[])
    def test_t11s2b_fix2_an_entry_changed_in_place_after_the_prescan_is_never_chmodded_by_make(self):
        # S2B-R-350/300 (inode reuse): the same (st_dev, st_ino) with a new st_ctime is not the entry make recorded; an
        # in-place change is the deterministic stand-in for a reused inode number on any filesystem.
        s=StandIn(self.base/'install');at={}
        def touch(d):
            p=d/'node/bin/node';at['p']=p;at['mode']=stat.S_IMODE(p.stat().st_mode);os.chmod(p,at['mode'])
        with self.planted_in_finalize(touch):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('node/bin/node changed after the pre-scan',str(c.exception))
        self.assertTrue(at['mode']&0o200);self.assertEqual(stat.S_IMODE(at['p'].stat().st_mode),at['mode'])
    def walked_then(self, rel: str, fn):
        """Staging._walk that runs fn(<path of the directory fd it returns>) once, right after it checked rel: the window
        between make's last check of a directory and its next change there (DC-S2B-FD (5))."""
        real=snap.Staging._walk;done=[]
        def walk(staging,r):
            fd=real(staging,r)
            if r==rel and not done:done.append(1);fn(Path(f'/proc/self/fd/{fd}').resolve())
            return fd
        return patch.object(snap.Staging,'_walk',walk)
    def test_t11s2b_fix2_an_entry_planted_between_the_directory_check_and_o_excl_is_never_registered(self):
        # DC-S2B-FD (5): the window between the last check of bin/ and the O_CREAT|O_EXCL of bin/claude (agy M10).
        for hook in ('after the check','inside the open'):
            for i,kind in enumerate(self.FOREIGN):
                with self.subTest(hook=hook,kind=kind):
                    n=f'{hook[0]}{i}';self.root=self.base/f'snaps-{n}';s=StandIn(self.base/f'install-{n}');plant,untouched=self.foreign(kind,n)
                    real=os.open;at=[]
                    def opened(path,flags,*a,**k):
                        if not at and flags&os.O_EXCL and os.path.basename(os.fspath(path))=='claude':
                            d=k.get('dir_fd');p=Path(f'/proc/self/fd/{d}').resolve()/'claude' if d is not None else Path(path)
                            at.append(p);plant(p)
                        return real(path,flags,*a,**k)
                    seam=(self.walked_then('bin',lambda d:(at.append(d/'claude'),plant(d/'claude'))) if hook=='after the check'
                          else patch.object(snap.os,'open',side_effect=opened))
                    with seam:
                        with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
                    self.assertIn('staging cleanup stopped: unregistered entries left',str(c.exception));self.assertIn('bin/claude',str(c.exception))
                    self.assertEqual(len(at),1);untouched(at[0])
    def test_t11s2b_fix2_a_parent_swapped_after_its_check_is_never_written_through(self):
        # S2B-R-353: bin/ renamed away and replaced by a symlink to an outside directory right after make checked it;
        # the copy goes through the fd make holds on bin/, never through the path.
        s=StandIn(self.base/'install');outside=self.base/'outside';outside.mkdir()
        def swap(d):
            os.rename(d,d.parent/'bin-moved');os.symlink(str(outside),d)
        with self.walked_then('bin',swap):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(os.listdir(outside),[]);self.assertIn('staging cleanup stopped',str(c.exception))
    def test_t11s2b_fix2_a_signal_right_after_a_probe_home_is_made_still_removes_it(self):
        # S2B-R-302: the E-probe directory is made inside the masked cleanup scope.
        s=StandIn(self.base/'install');p,done=self.signal_after_mkdir(staging=False)
        with p:
            with self.assertRaises(snap.Terminated):snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(len(done),1);self.assertEqual(self.staging_children(),[])
    def test_t11s2b_fix2_a_signal_while_cleanup_stops_keeps_the_cleanup_reason(self):
        # S2B-R-303 + DC-FLAKE68 A5: when SIGTERM arrives while staging cleanup stops, the in-flight MakeFailed keeps
        # both SIGTERM and the cleanup reason; when SIGTERM itself ends make, Terminated keeps the cleanup reason.
        s=StandIn(self.base/'install',version_exit=1);real=snap.cleanup_staging
        def interrupted(*a):
            os.kill(os.getpid(),signal.SIGTERM);return real(*a)
        with self.planted_in_finalize(lambda d:write(d/'stray','x',0o444)),patch.object(snap,'cleanup_staging',side_effect=interrupted):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('SIGTERM',str(c.exception));self.assertIn('staging cleanup stopped: unregistered entries left',str(c.exception))
        [left]=self.staging_children();self.assertTrue((self.root/'.staging'/left/'stray').is_file())
        with self.subTest('signal ends make with stopped staging cleanup'):
            root2=self.base/'snaps-sig';s2=StandIn(self.base/'install-sig');real_fm=snap.finalize_modes;planted=[]
            def plant_and_term(fd,*a):
                rv=real_fm(fd,*a)
                if not planted:
                    planted.append(1);d=Path(f'/proc/self/fd/{fd}').resolve()
                    os.chmod(d,0o755);write(d/'stray','x',0o444);os.chmod(d,0o555)
                    os.kill(os.getpid(),signal.SIGTERM)
                return rv
            with patch.object(snap,'finalize_modes',side_effect=plant_and_term):
                with self.assertRaises(snap.Terminated) as c2:snap.make(root2,s2.environ,task='t11s2b')
            self.assertIn('SIGTERM',str(c2.exception));self.assertIn('staging cleanup stopped: unregistered entries left',str(c2.exception))
    def test_t11s2b_fix2_a_signal_while_the_shield_is_installed_restores_every_handler(self):
        # S2B-R-303 rewritten for DC-FLAKE68 A1 (mask, don't shield): a signal delivered during entry handler swap
        # leaves every handler and the caller's signal mask restored.
        def mine(signum,frame):raise snap.Terminated(signal.Signals(signum).name)
        previous={s:signal.signal(s,mine) for s in snap.SHIELDED}
        orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        self.addCleanup(lambda:([signal.signal(s,h) for s,h in previous.items()],signal.pthread_sigmask(signal.SIG_SETMASK,orig_mask)))
        real=signal.signal;sent=[]
        def swap(s,h):
            old=real(s,h)
            if s==signal.SIGTERM and not sent and h is not mine:sent.append(s);os.kill(os.getpid(),signal.SIGHUP)
            return old
        with patch.object(snap.signal,'signal',side_effect=swap):
            with self.assertRaises(snap.Terminated) as cm:
                with snap._masked_entry():snap._check_interrupted()
        self.assertEqual(str(cm.exception),'SIGHUP')
        self.assertEqual({s:signal.getsignal(s) for s in snap.SHIELDED},{s:mine for s in snap.SHIELDED})
        self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),orig_mask)
    def test_t11s2b_fix2_a_probe_home_is_removed_through_the_pinned_staging_directory(self):
        # DC-S2B-FD (1): .staging swapped, after make pinned it, for another directory holding the probe home's name.
        s=StandIn(self.base/'install');foreign=self.base/'foreign-staging';real=snap._remove_owned_dir;done=[]
        def swapped(parent,home):
            if not done:
                name=home if isinstance(home,str) else home.name;done.append(name)
                write(foreign/name/'keep','foreign',0o644)
                os.rename(self.root/'.staging',self.root/'.staging-moved');os.rename(foreign,self.root/'.staging')
            return real(parent,home)
        with patch.object(snap,'_remove_owned_dir',side_effect=swapped):
            with self.assertRaises(Exception) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual((self.root/'.staging'/done[0]/'keep').read_text(),'foreign')
        self.assertIsInstance(c.exception,snap.MakeFailed);self.assertEqual(os.listdir(self.root/'.staging-moved'),[])
    # ---- fix round 3
    def foreign_dir(self) -> tuple[Path,Callable[[Path],None]]:
        """A same-user directory make never created, holding evil.txt, and the assertion that it is untouched where it
        ends up."""
        d=self.base/'foreign-dir';d.mkdir();os.chmod(d,0o750);write(d/'evil.txt','foreign',0o644);before=tree_state(d)
        return d,lambda at:self.assertEqual(tree_state(at),before)
    def snapshots(self) -> list[str]:
        return [n for n in os.listdir(self.root) if n.startswith('snap-')]
    def test_t11s2b_fix3_a_staging_directory_swapped_before_placement_is_never_placed(self):
        # S2B-R-400 (agy M27): .staging/<name> swapped for a foreign directory after snapshot.json is written, before
        # place: nothing is moved into the root and the foreign directory is not changed.
        s=StandIn(self.base/'install');foreign,untouched=self.foreign_dir();real=snap.Staging.place;at=[]
        def place(staging,snapshot_id):
            at.append(staging.path);os.rename(staging.path,self.base/'moved');os.rename(foreign,staging.path)
            return real(staging,snapshot_id)
        with patch.object(snap.Staging,'place',place):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('is not the directory make created',str(c.exception));self.assertEqual(self.snapshots(),[])
        [p]=at;untouched(p)
    def test_t11s2b_fix3_a_directory_renamed_into_place_is_checked_before_make_says_ok(self):
        # S2B-R-400: the swap lands between place's check and its rename (window (iii)'s neighbour): make opens the
        # placed name through the pinned root fd and fails instead of reporting OK; what it moved is left as it is.
        s=StandIn(self.base/'install');foreign,untouched=self.foreign_dir();real=os.rename;at=[]
        def rename(src,dst,*a,**k):
            if not at and k.get('src_dir_fd') is not None:
                p=Path(f'/proc/self/fd/{k["src_dir_fd"]}').resolve()/src;at.append(p)
                real(p,self.base/'moved');real(foreign,p)
            return real(src,dst,*a,**k)
        with patch.object(snap.os,'rename',side_effect=rename):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(len(at),1);self.assertIn('is not the directory make created',str(c.exception))
        [final]=self.snapshots();untouched(self.root/final);self.assertNotEqual(snap.verify(self.root/final)['result'],'OK')
    def test_t11s2b_fix3_snapshot_json_hard_linked_between_two_writes_gets_no_more_bytes(self):
        # S2B-R-401 (agy R3-CASE-08): a short first write, then an outside hard link before the next write.
        s=StandIn(self.base/'install');alias=self.base/'sj-alias';real=os.write;done=[]
        staging=str(self.root/'.staging')+'/'
        def short_then_link(fd,data):
            if not done:
                p=os.readlink(f'/proc/self/fd/{fd}')
                if p.startswith(staging) and p.endswith('/snapshot.json'):
                    n=real(fd,bytes(data[:64]));done.append(n);os.link(p,alias);return n
            return real(fd,data)
        with patch.object(snap.os,'write',side_effect=short_then_link):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(done,[64]);self.assertIn('snapshot.json: 2 hard links',str(c.exception))
        self.assertEqual((outside_mode(alias),alias.stat().st_size),((0o444,2),64));self.assertEqual(self.snapshots(),[])
    def test_t11s2b_fix3_a_signal_while_a_probe_home_is_not_removed_keeps_the_reason(self):
        # S2B-R-402 (a): the deferred signal is raised with the reason the E-probe directory was not removed; SIGINT's
        # KeyboardInterrupt as well as SIGTERM's Terminated.
        previous=signal.signal(signal.SIGINT,signal.default_int_handler);self.addCleanup(signal.signal,signal.SIGINT,previous)
        for i,(sig,exc) in enumerate(((signal.SIGTERM,snap.Terminated),(signal.SIGINT,KeyboardInterrupt))):
            with self.subTest(signal.Signals(sig).name):
                self.root=self.base/f'snaps-{i}';s=StandIn(self.base/f'install-{i}');real=snap._remove_owned_dir;moved=[]
                def moved_away(parent,home):
                    if not moved:
                        moved.append(self.base/f'moved-home-{i}');os.rename(self.root/'.staging'/home.name,moved[0])
                        os.kill(os.getpid(),sig)
                    return real(parent,home)
                with patch.object(snap,'_remove_owned_dir',side_effect=moved_away):
                    with self.assertRaises(exc) as c:snap.make(self.root,s.environ,task='t11s2b')
                self.assertIn('E-probe directory not removed',str(c.exception));self.assertIn('is gone',str(c.exception))
                self.assertEqual(self.staging_children(),[]);self.assertTrue(moved[0].is_dir())
    def test_t11s2b_fix3_sigint_while_cleanup_stops_keeps_the_cleanup_reason(self):
        # S2B-R-402 (a) + DC-FLAKE68 A5: when SIGINT arrives while staging cleanup stops after a probe failure,
        # in-flight MakeFailed carries both SIGINT and the cleanup reason; when SIGINT ends make, KeyboardInterrupt keeps it.
        previous=signal.signal(signal.SIGINT,signal.default_int_handler);self.addCleanup(signal.signal,signal.SIGINT,previous)
        s=StandIn(self.base/'install',version_exit=1);real=snap.cleanup_staging
        def interrupted(*a):
            os.kill(os.getpid(),signal.SIGINT);return real(*a)
        with self.planted_in_finalize(lambda d:write(d/'stray','x',0o444)),patch.object(snap,'cleanup_staging',side_effect=interrupted):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('SIGINT',str(c.exception));self.assertIn('staging cleanup stopped: unregistered entries left',str(c.exception))
        [left]=self.staging_children();self.assertTrue((self.root/'.staging'/left/'stray').is_file())
        with self.subTest('sigint ends make with stopped staging cleanup'):
            root2=self.base/'snaps-int';s2=StandIn(self.base/'install-int');real_fm=snap.finalize_modes;planted=[]
            def plant_and_int(fd,*a):
                rv=real_fm(fd,*a)
                if not planted:
                    planted.append(1);d=Path(f'/proc/self/fd/{fd}').resolve()
                    os.chmod(d,0o755);write(d/'stray','x',0o444);os.chmod(d,0o555)
                    os.kill(os.getpid(),signal.SIGINT)
                return rv
            with patch.object(snap,'finalize_modes',side_effect=plant_and_int):
                with self.assertRaises(KeyboardInterrupt) as c2:snap.make(root2,s2.environ,task='t11s2b')
            self.assertIn('staging cleanup stopped: unregistered entries left',str(c2.exception))
    def test_t11s2b_fix3_a_root_switched_to_a_symlink_after_the_check_is_refused_through_its_fd(self):
        # S2B-R-402 (b) (agy M26): the root passes the check by path, then becomes a symlink into a refused place;
        # _prepare_root checks the directory its fd opened and refuses before anything is made there.
        forbidden=self.base/'forbidden';target=forbidden/'snaps';target.mkdir(parents=True);root=self.base/'switched'
        empty=self.base/'empty-bin';empty.mkdir();real=snap.root_problems;n={'i':0}
        def switching(r,*a):
            out=real(r,*a);n['i']+=1
            if n['i']==1:os.symlink(str(target),root)
            return out
        with patch.object(snap,'TMP_ROOTS',(forbidden,)),patch.object(snap,'root_problems',side_effect=switching):
            with self.assertRaises(snap.Blocked) as c:snap.make(root,{'PATH':str(empty)},task='t11s2b')
        self.assertIn(f'is under {forbidden}',str(c.exception));self.assertEqual(os.listdir(target),[])
    def test_t11s2b_fix3_a_link_that_escapes_onto_an_existing_name_is_refused(self):
        # S2B-R-451 (MB4): six '..' leave C' at run time; clamped at C' they would name C'/bin/claude, which exists.
        s=StandIn(self.base/'install',bad_link='../../../../../../bin/claude')
        with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('native-mod/bad: symlink ../../../../../../bin/claude escapes the snapshot',str(c.exception))
        self.assertEqual(self.staging_children(),[]);self.assertEqual(self.snapshots(),[])
    def test_t11s2b_fix3_a_new_directory_not_empty_or_not_in_its_created_mode_is_refused(self):
        # DC-S2B-FD (4) amendment, window (ii) (S2B-R-452): between mkdirat and the first open make holds no fd on the
        # new directory; it takes it as its own only when it is empty, this user's and in the mode its mkdir asked for
        # (umask applied). What was found there is left as it is.
        changes={'a file planted in it':(lambda p:write(p/'planted','x',0o444),lambda p:(p/'planted').read_text()=='x'),
                 'its mode changed':(lambda p:os.chmod(p,0o777),lambda p:stat.S_IMODE(p.stat().st_mode)==0o777),
                 # S2B-R-502 (c) (agy R4-CASE-11): the full mode is compared, the sticky bit included.
                 'the sticky bit set':(lambda p:os.chmod(p,stat.S_IMODE(p.stat().st_mode)|stat.S_ISVTX),
                                       lambda p:bool(p.stat().st_mode&stat.S_ISVTX))}
        own=f't11s2b-{os.getpid()}-'
        which={'bin':lambda name,parent:name=='bin' and parent.parent.name=='.staging',
               'staging':lambda name,parent:name.startswith(own),
               'probe home':lambda name,parent:name.startswith('t11s2b-') and not name.startswith(own)}
        for w,(kind,matches) in enumerate(which.items()):
            for i,(name,(change,kept)) in enumerate(changes.items()):
                with self.subTest(which=kind,change=name):
                    self.root=self.base/f'snaps-{w}{i}';s=StandIn(self.base/f'install-{w}{i}');real=os.mkdir;at=[]
                    def mkdir(path,*a,**k):
                        real(path,*a,**k);d=k.get('dir_fd');n=os.path.basename(os.fspath(path))
                        parent=Path(f'/proc/self/fd/{d}').resolve() if d is not None else Path(path).parent
                        if not at and matches(n,parent):at.append(parent/n);change(parent/n)
                    with patch.object(snap.os,'mkdir',side_effect=mkdir):
                        with self.assertRaises((snap.MakeFailed,OSError)) as c:snap.make(self.root,s.environ,task='t11s2b')
                    self.assertEqual(len(at),1);self.assertIn('is not the directory make created',str(c.exception))
                    self.assertTrue(kept(at[0]),at[0]);self.assertEqual(self.snapshots(),[])
    def test_t11s2b_fix3_the_root_filesystem_ctime_probe_is_recorded(self):
        # DC-S2B-FD (4) amendment, (iv): make measures st_ctime on the root's filesystem and records what it measured.
        s,r=self.made();p=json.loads((Path(r['path'])/'snapshot.json').read_text())['root_filesystem']['ctime_probe']
        self.assertEqual((p['trials'],p['in_place_equal'],p['recreated_equal']),(snap.CTIME_TRIALS,0,0),p)
        self.assertIsInstance(p['granularity_ns'],int);self.assertGreater(p['granularity_ns'],0)
        self.assertEqual(self.staging_children(),[])
    def test_t11s2b_fix3_a_root_whose_ctime_cannot_tell_a_recreated_inode_apart_is_refused(self):
        # DC-S2B-FD (4) amendment, (iv), emulated on fstat: inode numbers are reused and timestamps have a 10 s tick,
        # either for every change or only for new inodes (changes in place still move st_ctime).
        s=StandIn(self.base/'install');real=os.fstat
        def coarse(only_new):
            class Coarse:
                def __init__(self,st):self.st=st
                def __getattr__(self,k):
                    v=getattr(self.st,k)
                    if k=='st_ctime_ns' and (not only_new or self.st.st_ctime_ns==self.st.st_mtime_ns):return v//10**10*10**10
                    if k=='st_ino' and stat.S_ISREG(self.st.st_mode):return 1
                    return v
            return lambda fd:Coarse(real(fd))
        for i,(name,only_new,in_place) in enumerate((('every change',False,True),('new inodes only',True,False))):
            with self.subTest(name):
                self.root=self.base/f'snaps-{i}';d=self.base/f'probe-{i}';d.mkdir();fd=os.open(d,os.O_RDONLY|os.O_DIRECTORY)
                try:
                    with patch.object(snap.os,'fstat',side_effect=coarse(only_new)):p=snap.ctime_probe(fd,'t11s2b-ctime-')
                finally:os.close(fd)
                self.assertEqual(os.listdir(d),[]);self.assertGreater(p['recreated_equal'],0,p);self.assertEqual(p['in_place_equal']>0,in_place,p)
                with patch.object(snap.os,'fstat',side_effect=coarse(only_new)):
                    with self.assertRaises(snap.Blocked) as c:snap.make(self.root,s.environ,task='t11s2b')
                self.assertIn('cannot tell a recreated inode apart',str(c.exception))
                self.assertEqual(self.staging_children(),[]);self.assertEqual(self.snapshots(),[])
    # ---- fix round 4
    def test_t11s2b_fix4_a_ctime_probe_file_hard_linked_between_two_changes_is_never_changed_again(self):
        # S2B-R-500 (agy R4-CASE-08): an outside hard link to the probe file right after its first fchmod (0400); the
        # next fchmod would raise the shared inode back to 0600. Like copy_file, every fchmod goes to an fd checked
        # first: the same inode, unchanged since make's last change, its only link. The link lands before make's
        # record of its own change, so the probe file's name is still the recorded entry and is removed by identity.
        s=StandIn(self.base/'install');alias=self.base/'ctime-alias';real=os.fchmod;done=[]
        staging=str(self.root/'.staging')+'/'
        def link_after_first(fd,mode):
            real(fd,mode)
            if not done:
                p=os.readlink(f'/proc/self/fd/{fd}')
                if p.startswith(staging) and '-ctime-' in os.path.basename(p):done.append((p,mode));os.link(p,alias)
        with patch.object(snap.os,'fchmod',side_effect=link_after_first):
            try:out=snap.make(self.root,s.environ,task='t11s2b')
            except snap.Unsafe as e:out=e
        [(p,mode)]=done;self.assertEqual((mode,outside_mode(alias)),(0o400,(0o400,1)),out)
        self.assertIsInstance(out,snap.Unsafe);self.assertIn(f'{os.path.basename(p)}: 2 hard links',str(out))
        self.assertEqual(self.staging_children(),[]);self.assertEqual(self.snapshots(),[])
    def test_t11s2b_fix4_a_root_whose_ctime_misses_changes_in_place_is_refused_without_inode_reuse(self):
        # S2B-R-501 (agy M39, R4-CASE-09): st_ctime on a 10 s tick on a filesystem that never reuses an inode number,
        # emulated on the probe's fstat: in_place_equal > 0 with recreated_equal == 0 refuses the root by itself.
        s=StandIn(self.base/'install');real_fstat=os.fstat;real_create=snap._create_probe_file;real_probe=snap.ctime_probe
        created=[0]
        class Fresh:
            def __init__(self,st):self.st=st;self.made=created[0]
            def __getattr__(self,k):
                v=getattr(self.st,k)
                if stat.S_ISREG(self.st.st_mode) and k=='st_ctime_ns':return v//10**10*10**10
                if stat.S_ISREG(self.st.st_mode) and k=='st_ino':return v+self.made*2**40  # a new number per file made
                return v
        def create(*a):
            created[0]+=1;return real_create(*a)
        def probe(*a):
            with patch.object(snap.os,'fstat',side_effect=lambda fd:Fresh(real_fstat(fd))),\
                    patch.object(snap,'_create_probe_file',side_effect=create):
                return real_probe(*a)
        d=self.base/'probe';d.mkdir();fd=os.open(d,os.O_RDONLY|os.O_DIRECTORY)
        try:p=probe(fd,'t11s2b-ctime-')
        finally:os.close(fd)
        self.assertEqual(os.listdir(d),[]);self.assertEqual((p['recreated_equal'],p['inode_reused']),(0,0),p)
        self.assertGreater(p['in_place_equal'],0,p)
        with patch.object(snap,'ctime_probe',side_effect=probe):
            with self.assertRaises(snap.Blocked) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertIn('cannot tell a recreated inode apart',str(c.exception))
        self.assertEqual(self.staging_children(),[]);self.assertEqual(self.snapshots(),[])
    def test_t11s2b_fix4_a_new_symlink_retargeted_before_its_first_open_is_refused(self):
        # S2B-R-550 (Claude MC13, case C1), window (ii), symlink half: between symlinkat and the first O_PATH open the
        # in-package link .bin/pi is replaced by a same-user link to another file of the tree. make takes a new symlink
        # as its own only when its target is exactly the one it wrote; the link found there is left as it is.
        s=StandIn(self.base/'install');real=os.symlink;at=[];swapped='../native-mod/build/Release/addon.node'
        def symlink(target,name,*a,**k):
            real(target,name,*a,**k)
            if not at and name=='pi' and target.startswith('../@earendil-works'):
                p=Path(os.readlink(f'/proc/self/fd/{k["dir_fd"]}'))/name;os.unlink(p);real(swapped,p);at.append(p)
        with patch.object(snap.os,'symlink',side_effect=symlink):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(len(at),1);self.assertIn('node_modules/.bin/pi is not the symlink make created',str(c.exception))
        self.assertEqual(os.readlink(at[0]),swapped);self.assertEqual(self.snapshots(),[])
    def test_t11s2b_fix4_make_checks_its_new_directories_with_the_umask_it_runs_under(self):
        # S2B-R-502 (a) (agy M40, R4-CASE-07): under umask 077 a mkdir asking for 0755 makes 0700, which is make's own;
        # a 0755 directory found there instead is not. The stand-in tree is laid out before the umask changes.
        s=StandIn(self.base/'install');s2=StandIn(self.base/'install-2')
        previous=os.umask(0o077);self.addCleanup(os.umask,previous)
        r=snap.make(self.root,s.environ,task='t11s2b');self.assertEqual(snap.verify(Path(r['path']))['result'],'OK')
        self.root=self.base/'snaps-2';real=os.mkdir;at=[]
        def mkdir(path,*a,**k):
            real(path,*a,**k);d=k.get('dir_fd');n=os.path.basename(os.fspath(path))
            parent=Path(f'/proc/self/fd/{d}').resolve() if d is not None else Path(path).parent
            if not at and n=='bin' and parent.parent.name=='.staging':at.append(parent/n);os.chmod(parent/n,0o755)
        with patch.object(snap.os,'mkdir',side_effect=mkdir):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s2.environ,task='t11s2b')
        self.assertEqual(len(at),1);self.assertIn('bin is not the directory make created: mode 0755, its mkdir asked for 0700',str(c.exception))
        self.assertEqual(self.snapshots(),[])
    def test_t11s2b_fix4_make_in_a_setgid_root_takes_the_inherited_setgid_bit(self):
        # S2B-R-502 (c): the full mode is compared, but a directory made in a set-group-ID directory inherits that bit
        # on Linux; it is make's own only where its parent carries the bit.
        self.root.mkdir();os.chmod(self.root,0o2755)
        s,r=self.made();self.assertTrue((self.root/'.staging').stat().st_mode&stat.S_ISGID)
        self.assertEqual(snap.verify(Path(r['path']))['result'],'OK');self.assertEqual(self.staging_children(),[])
    def test_t11s2b_fix4_snapshot_json_hard_linked_after_its_last_write_is_refused_before_fsync(self):
        # S2B-R-502 (b) (agy M31, R4-CASE-04): the outside hard link is made right after the write that completes
        # snapshot.json: make checks the fd once more before fsync and places nothing.
        s=StandIn(self.base/'install');alias=self.base/'sj-alias';real=os.write;done=[]
        staging=str(self.root/'.staging')+'/'
        def link_after_last(fd,data):
            n=real(fd,data)
            if not done:
                p=os.readlink(f'/proc/self/fd/{fd}')
                if p.startswith(staging) and p.endswith('/snapshot.json') and n==len(data):done.append(n);os.link(p,alias)
            return n
        with patch.object(snap.os,'write',side_effect=link_after_last):
            with self.assertRaises(snap.MakeFailed) as c:snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(len(done),1);self.assertIn('snapshot.json: 2 hard links',str(c.exception))
        self.assertEqual(outside_mode(alias),(0o444,2));self.assertEqual(self.snapshots(),[])

class Flake68ProbeSignalWindows(Base):
    """FLAKE-68: deterministic reds for raising-handler windows between spawn/wait and shielded cleanup in run_probe
    (via make and probe_copy) and _observe_once (via observe_snapshot). No ptrace and no load-dependent sleeps."""
    def record_root(self, roots: list[tuple[int,int,int]], pid: int) -> None:
        """Record (pid, start_time, pgid) for verified-identity test cleanup (R-156)."""
        ident=proc_identity(pid)
        if ident is not None:roots.append((pid,ident[0],ident[1]))
    def kill_group_and_reap(self, roots: list[tuple[int,int,int]], pidfile: Path|None=None) -> None:
        """Test cleanup (R-156, FLAKE-51): signal a pid only after checking its start time and group, then reap."""
        for entry in roots:
            if not isinstance(entry,tuple) or len(entry)!=3:continue
            pid,start,pgid=entry
            if pid<=1 or pgid<=1:continue
            cur=proc_identity(pid)
            if cur is not None and cur[0]==start and cur[1]==pgid:
                with contextlib.suppress(ProcessLookupError):os.killpg(pgid,signal.SIGKILL)
            try:os.waitpid(pid,0)
            except ChildProcessError:pass
        if pidfile is not None and pidfile.exists():
            try:parts=[int(x) for x in pidfile.read_text().split()]
            except (OSError,ValueError):return
            if not parts or parts[0]<=1:return
            g=parts[0];cur=proc_identity(g)
            if cur is None:return
            if len(parts)>=3 and (cur[0]!=parts[1] or cur[1]!=parts[2]):return
            try:mine=b'flake68-grandchild' in Path(f'/proc/{g}/cmdline').read_bytes()
            except OSError:return
            if mine and cur[2]!='Z':sigkill_gone_ok(g)
    def install_stubborn_probe(self, s: StandIn, pidfile: Path, *, send_sigterm: bool, wait_ready: Path|None=None) -> None:
        """Make claude --version ignore SIGTERM, spawn a 30s grandchild, atomically write its verified identity
        (pid start pgid), optionally wait for `wait_ready` (R-154) and send SIGTERM to make, then sleep 3s."""
        if send_sigterm and wait_ready is not None:
            sig_line=(f' end=time.monotonic()+5\n'
                      f' while not Path({str(wait_ready)!r}).exists() and time.monotonic()<end:time.sleep(0.01)\n'
                      f' os.kill(os.getppid(),signal.SIGTERM)\n')
        elif send_sigterm:
            sig_line=' os.kill(os.getppid(),signal.SIGTERM)\n'
        else:
            sig_line=''
        code=('a=sys.argv[1:]\nimport signal,subprocess,time\nfrom pathlib import Path\n'
              'if a==["--version"]:\n'
              ' signal.signal(signal.SIGTERM,signal.SIG_IGN)\n'
              ' g=subprocess.Popen([sys.executable,"-c","import time;time.sleep(30)  # flake68-grandchild"])\n'
              ' st=Path(f"/proc/{g.pid}/stat").read_bytes().rsplit(b")",1)[1].split()\n'
              f' p={str(pidfile)!r};open(p+".tmp","w").write(f"{{g.pid}} {{int(st[19])}} {{int(st[2])}}");os.replace(p+".tmp",p)\n'
              f'{sig_line}'
              ' time.sleep(3);sys.exit(0)\n')
        s.claude_bin.write_text(s.claude_bin.read_text().replace('a=sys.argv[1:]\n',code,1))
    def wait_pidfile(self, pidfile: Path) -> None:
        end=time.monotonic()+10
        while not pidfile.exists() and time.monotonic()<end:time.sleep(0.01)
        self.assertTrue(pidfile.exists(),f'stand-in probe did not write {pidfile.name}')
    def wait_dead(self, pid: int, limit: float=3.0) -> None:
        """Wait briefly for a SIGKILLed grandchild (reparented to PID 1) to finish kernel do_exit()."""
        deadline=time.monotonic()+limit
        while alive(pid) and time.monotonic()<deadline:time.sleep(0.05)
    def test_flake68_window_a_signal_after_popen_kills_probe_group(self):
        # Window A (agent_snapshot.py:1054-1056): SIGTERM right after Popen returns, before wait loop.
        s=StandIn(self.base/'install');pidfile=self.base/'gc-window-a.pid'
        self.install_stubborn_probe(s,pidfile,send_sigterm=False)
        roots=[];injected=[];tg=[];real_popen=subprocess.Popen;real_tg=snap.terminate_group
        self.addCleanup(self.kill_group_and_reap,roots,pidfile)
        def popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session') and not injected:
                self.record_root(roots,p.pid);self.wait_pidfile(pidfile);injected.append(p.pid)
                os.kill(os.getpid(),signal.SIGTERM)
            return p
        def spy_tg(p,*a,**k):
            tg.append(p.pid);return real_tg(p,*a,**k)
        with patch.object(snap.subprocess,'Popen',side_effect=popen),patch.object(snap,'terminate_group',side_effect=spy_tg):
            with self.assertRaises(snap.Terminated):snap.make(self.root,s.environ,task='t11s2b')
        self.assertEqual(len(injected),1,'window-A seam did not fire')
        pid=int(pidfile.read_text().split()[0])
        if tg:self.wait_dead(pid)
        self.assertFalse(alive(pid),f'the probe group survived make (window A; terminate_group={tg}; pid={pid} {proc_diag(pid)})')
        self.assertTrue(tg,f'terminate_group never ran (window A; pid={pid} {proc_diag(pid)})')
        self.assertFalse(alive(roots[0][0]),f'the probe survived make (window A; pid={roots[0][0]} {proc_diag(roots[0][0])})')
        self.assertEqual(self.staging_children(),[])
    def test_flake68_window_b_second_signal_before_terminate_shield_kills_probe_group(self):
        # Window B: first signal arrives only after handshake that wait phase has begun (R-154, R-256); SIGTERM #2
        # right before _terminate_probe.
        s=StandIn(self.base/'install');pidfile=self.base/'gc-window-b.pid';wait_ready=self.base/'wait-ready-b'
        self.install_stubborn_probe(s,pidfile,send_sigterm=True,wait_ready=wait_ready)
        roots=[];injected=[];tg=[];wait_phase=[]
        real_popen=subprocess.Popen;real_tp=snap._terminate_probe;real_tg=snap.terminate_group;real_poll=snap._poll_probe_exited
        self.addCleanup(self.kill_group_and_reap,roots,pidfile)
        def popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):self.record_root(roots,p.pid)
            return p
        def spy_wait(pid):
            if roots and pid==roots[0][0] and not wait_phase:
                wait_phase.append(pid);wait_ready.touch()
            return real_poll(pid)
        def before_terminate(owner):
            if not injected:injected.append(owner.pgid);os.kill(os.getpid(),signal.SIGTERM)
            return real_tp(owner)
        def spy_tg(p,*a,**k):
            tg.append(p.pid);return real_tg(p,*a,**k)
        with patch.object(snap.subprocess,'Popen',side_effect=popen),\
             patch.object(snap,'_poll_probe_exited',side_effect=spy_wait),\
             patch.object(snap,'_terminate_probe',side_effect=before_terminate),\
             patch.object(snap,'terminate_group',side_effect=spy_tg):
            with self.assertRaises(snap.Terminated):snap.make(self.root,s.environ,task='t11s2b')
        self.assertTrue(wait_phase,'window-B wait phase never ran')
        self.assertEqual(len(injected),1,'window-B seam did not fire')
        pid=int(pidfile.read_text().split()[0])
        if tg:self.wait_dead(pid)
        self.assertFalse(alive(pid),f'the probe group survived make (window B; terminate_group={tg}; pid={pid} {proc_diag(pid)})')
        self.assertTrue(tg,f'terminate_group never ran (window B; pid={pid} {proc_diag(pid)})')
        self.assertEqual(self.staging_children(),[])
    def test_flake68_probe_copy_window_a_and_b_kill_probe_group(self):
        # Further caller probe_copy() masks signals across run_probe(); window B handshakes on wait (R-154, R-256).
        s=StandIn(self.base/'install')
        extra=('a=sys.argv[1:]\nimport signal,subprocess,time\nfrom pathlib import Path\n'
               'if a[:1]==["flake68-hold"]:\n'
               ' signal.signal(signal.SIGTERM,signal.SIG_IGN)\n'
               ' g=subprocess.Popen([sys.executable,"-c","import time;time.sleep(30)  # flake68-grandchild"])\n'
               ' st=Path(f"/proc/{g.pid}/stat").read_bytes().rsplit(b")",1)[1].split()\n'
               ' p=a[1];open(p+".tmp","w").write(f"{g.pid} {int(st[19])} {int(st[2])}");os.replace(p+".tmp",p)\n'
               ' if a[2]=="signal":\n'
               '  if len(a)>3:\n'
               '   end=time.monotonic()+5\n'
               '   while not Path(a[3]).exists() and time.monotonic()<end:time.sleep(0.01)\n'
               '  os.kill(os.getppid(),signal.SIGTERM)\n'
               ' time.sleep(3);sys.exit(0)\n')
        s.claude_bin.write_text(s.claude_bin.read_text().replace('a=sys.argv[1:]\n',extra,1))
        r=snap.make(self.root,s.environ,task='t11s2b');c=Path(r['path'])
        env={**s.environ,'PATH':'/usr/bin:/bin'}
        for window in ('A','B'):
            with self.subTest(window=window):
                pidfile=self.base/f'gc-probe-copy-{window}.pid'
                wait_ready=self.base/f'wait-ready-copy-{window}'
                roots=[];injected=[];tg=[];wait_phase=[]
                real_popen=subprocess.Popen;real_tp=snap._terminate_probe;real_tg=snap.terminate_group;real_poll=snap._poll_probe_exited
                self.addCleanup(self.kill_group_and_reap,roots,pidfile)
                def popen(*a,**k):
                    p=real_popen(*a,**k)
                    if k.get('start_new_session'):
                        self.record_root(roots,p.pid)
                        if window=='A' and not injected:
                            self.wait_pidfile(pidfile);injected.append(p.pid);os.kill(os.getpid(),signal.SIGTERM)
                    return p
                def spy_wait(pid):
                    if window=='B' and roots and pid==roots[0][0] and not wait_phase:
                        wait_phase.append(pid);wait_ready.touch()
                    return real_poll(pid)
                def before_terminate(owner):
                    if window=='B' and not injected:injected.append(owner.pgid);os.kill(os.getpid(),signal.SIGTERM)
                    return real_tp(owner)
                def spy_tg(p,*a,**k):
                    tg.append(p.pid);return real_tg(p,*a,**k)
                mode='nosignal' if window=='A' else 'signal'
                args=['flake68-hold',str(pidfile),mode]+([str(wait_ready)] if window=='B' else [])
                with patch.object(snap.subprocess,'Popen',side_effect=popen),\
                     patch.object(snap,'_poll_probe_exited',side_effect=spy_wait),\
                     patch.object(snap,'_terminate_probe',side_effect=before_terminate),\
                     patch.object(snap,'terminate_group',side_effect=spy_tg):
                    with self.assertRaises(snap.Terminated):
                        snap.probe_copy(c,'claude',args,env,task='t11s2b')
                if window=='B':self.assertTrue(wait_phase,'probe_copy window-B wait phase never ran')
                self.assertEqual(len(injected),1,f'probe_copy window-{window} seam did not fire')
                pid=int(pidfile.read_text().split()[0])
                if tg:self.wait_dead(pid)
                self.assertFalse(alive(pid),f'the probe group survived probe_copy (window {window}; terminate_group={tg}; pid={pid} {proc_diag(pid)})')
                self.assertTrue(tg,f'terminate_group never ran in probe_copy (window {window}; pid={pid} {proc_diag(pid)})')
                self.assertEqual(self.staging_children(),[])
        self.assertEqual(snap.verify(c)['result'],'OK')
    def test_flake68_observe_once_window_b_signal_before_end_shield_finishes_trace(self):
        # Further site _observe_once()/_end() under observe_snapshot()'s masked entry: Window B between
        # trace.run() and _end() still finishes trace and kills the probe.
        # No ptrace: _child_subreaper, preexec_fn, and _Trace.{begin,run,finish} are patched at agent_snapshot's own seams.
        s,r=self.made();c=Path(r['path']);env={**s.environ,'PATH':'/usr/bin:/bin'}
        for case in ('after signal in trace.run','after normal trace.run'):
            with self.subTest(case=case):
                roots=[];injected=[];finished=[];real_popen=subprocess.Popen;real_end=snap._end
                self.addCleanup(self.kill_group_and_reap,roots)
                def popen(cmd,*a,**k):
                    if k.get('start_new_session'):
                        k=dict(k);k.pop('preexec_fn',None)
                        p=real_popen([PY,'-c','import time;time.sleep(30)  # flake68-observe-probe'],*a,**k)
                        self.record_root(roots,p.pid);return p
                    return real_popen(cmd,*a,**k)
                def fake_run(trace,argv,*a):
                    if case=='after signal in trace.run':os.kill(os.getpid(),signal.SIGTERM)
                def fake_finish(trace):
                    finished.append(trace.p.pid);snap.terminate_group(trace.p,grace=0.2);return None
                def before_end_shield(trace,argv,e):
                    if not injected:injected.append(trace.root);os.kill(os.getpid(),signal.SIGTERM)
                    return real_end(trace,argv,e)
                with patch.object(snap,'_child_subreaper',return_value=False),\
                     patch.object(snap,'READER_GRACE',0.1),\
                     patch.object(snap.subprocess,'Popen',side_effect=popen),\
                     patch.object(snap._Trace,'begin',lambda trace,argv:None),\
                     patch.object(snap._Trace,'run',fake_run),\
                     patch.object(snap._Trace,'finish',fake_finish),\
                     patch.object(snap,'_end',side_effect=before_end_shield):
                    with self.assertRaises(snap.Terminated):
                        snap.observe_snapshot(c,env,task='t11s2b',user_home=str(s.home),probes={'claude':[['--version']]})
                self.assertEqual(len(injected),1,f'observe Window-B seam did not fire ({case})')
                if finished:self.wait_dead(roots[0][0])
                self.assertFalse(alive(roots[0][0]),f'the observed probe survived observe_snapshot ({case}; finished={finished}; pid={roots[0][0]} {proc_diag(roots[0][0])})')
                self.assertEqual(finished,[roots[0][0]],f'trace.finish never ran ({case})')
                self.assertEqual(self.staging_children(),[])
    def test_flake68_probe_timeout_bounds_probe_and_kills_group(self):
        # PROBE_TIMEOUT still bounds the probe, kills its process group and keeps MakeFailed's message unchanged.
        # R-155: wait_pidfile completes the fixture's start handshake before run_probe starts the timeout clock.
        s=StandIn(self.base/'install');pidfile=self.base/'gc-timeout.pid'
        self.install_stubborn_probe(s,pidfile,send_sigterm=False)
        roots=[];tg=[];real_popen=subprocess.Popen;real_tg=snap.terminate_group
        self.addCleanup(self.kill_group_and_reap,roots,pidfile)
        def popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):
                self.record_root(roots,p.pid);self.wait_pidfile(pidfile)
            return p
        def spy_tg(p,*a,**k):
            tg.append(p.pid);return real_tg(p,*a,**k)
        start=time.monotonic()
        with patch.object(snap,'PROBE_TIMEOUT',0.2),\
             patch.object(snap.subprocess,'Popen',side_effect=popen),\
             patch.object(snap,'terminate_group',side_effect=spy_tg):
            with self.assertRaises(snap.MakeFailed) as cm:snap.make(self.root,s.environ,task='t11s2b')
        elapsed=time.monotonic()-start
        self.assertIn('bin/claude --version did not exit within 0.2 s',str(cm.exception))
        self.assertLess(elapsed,8)
        pid=int(pidfile.read_text().split()[0])
        if tg:self.wait_dead(pid)
        self.assertTrue(tg,f'terminate_group never ran on timeout (pid={pid} {proc_diag(pid)})')
        self.assertFalse(alive(pid),f'the probe group survived timeout (terminate_group={tg}; pid={pid} {proc_diag(pid)})')
        self.assertEqual(self.staging_children(),[])

def popen_until(ready: Callable[[],bool], real=subprocess.Popen):
    """subprocess.Popen that gives back a probe (a session of its own) only once `ready()` or its end was seen, at most 30 s:
    a bound far shorter than a loaded machine's start of an interpreter then ends beside a probe that did what the test is
    about (FLAKE-134, FLAKE-135). The bound itself is the tool's and counts as it does."""
    def popen(cmd,*a,**k):
        p=real(cmd,*a,**k);end=time.monotonic()+30
        while k.get('start_new_session') and not ready() and time.monotonic()<end:
            if os.waitid(os.P_PID,p.pid,os.WEXITED|os.WNOHANG|os.WNOWAIT) is not None:break  # not reaped: the tool's to do
            time.sleep(0.01)
        return p
    return popen

def proc_identity(pid: int) -> tuple[int,int,str]|None:
    """(start_time, pgid, state) from /proc/<pid>/stat (bytes, FLAKE-52), or None if gone."""
    try:
        f=Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')',1)[1].split()
        return int(f[19]),int(f[2]),f[0].decode('ascii','replace')
    except (OSError,IndexError,ValueError):
        return None

class Flake68Fix1(Base):
    """DC-FLAKE68 S5 reds and mutant-proven locks for FLAKE-68 fix 1 (FL68-R-100..R-105, R-150..R-156)."""
    def kill_verified(self, records: list[tuple[int,int,int]]) -> None:
        """Clean up owned test processes only after verifying pid>1, start_time and pgid (R-156, FLAKE-51)."""
        for pid,start,pgid in records:
            if pid<=1 or pgid<=1:continue
            cur=proc_identity(pid)
            if cur is not None and cur[0]==start and cur[1]==pgid:
                with contextlib.suppress(ProcessLookupError):os.killpg(pgid,signal.SIGKILL)
            try:os.waitpid(pid,0)
            except ChildProcessError:pass
    def wait_until(self, cond, limit: float=4.0) -> bool:
        end=time.monotonic()+limit
        while not cond():
            if time.monotonic()>=end:return False
            time.sleep(0.01)
        return True
    def test_flake68_fix1_r150_normal_return_and_late_signal_kill_devnull_same_group_child(self):
        # R-150 & R-105 (DC-FLAKE68 S1): leader exits 0 leaving a same-group child with DEVNULL stdio.
        # Covers make normal return, probe_copy normal return, and signal-during-cleanup in both.
        child=(
            'import os,sys,time\n'
            'from pathlib import Path\n'
            'ready,release,ack=map(Path,sys.argv[1:])\n'
            'st=Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()\n'
            'tmp=ready.with_suffix(".tmp");tmp.write_text(f"{os.getpid()} {int(st[19])} {os.getpgrp()}");os.replace(tmp,ready)\n'
            'end=time.monotonic()+15\n'
            'while time.monotonic()<end:\n'
            ' if release.exists():ack.write_text(str(os.getpid()));break\n'
            ' time.sleep(0.01)\n'
        )
        cases=[('make',False),('probe_copy',False),('make',True),('probe_copy',True)]
        for idx,(api,interrupt) in enumerate(cases):
            with self.subTest(api=api,interrupt=interrupt):
                sub=self.base/f'r150-{idx}';sub.mkdir();root=sub/'snaps'
                s=StandIn(sub/'install')
                leader_f=sub/'leader';ready=sub/'ready';release=sub/'release';ack=sub/'ack'
                args=['--version'] if api=='make' else ['fl68-r150']
                code=(
                    f'a=sys.argv[1:]\n'
                    f'if a=={args!r}:\n'
                    f' import subprocess,time\n'
                    f' from pathlib import Path\n'
                    f' Path({str(leader_f)!r}).write_text(str(os.getpid()))\n'
                    f' subprocess.Popen([sys.executable,"-c",{child!r},{str(ready)!r},{str(release)!r},{str(ack)!r}],'
                    f'stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\n'
                    f' end=time.monotonic()+5\n'
                    f' while not Path({str(ready)!r}).exists() and time.monotonic()<end:time.sleep(0.01)\n'
                    f' print("2.1.333 (Claude Code)");sys.exit(0)\n'
                )
                s.claude_bin.write_text(s.claude_bin.read_text().replace('a=sys.argv[1:]\n',code,1))
                if api=='probe_copy':
                    c=Path(snap.make(root,s.environ,task='fl68f1')['path'])
                    env={**s.environ,'PATH':'/usr/bin:/bin'}
                    invoke=lambda:snap.probe_copy(c,'claude',args,env,task='fl68f1')
                else:
                    invoke=lambda:snap.make(root,s.environ,task='fl68f1')
                real_rm=snap._remove_owned_dir;injected=[];owned=[]
                self.addCleanup(self.kill_verified,owned)
                def on_rm(*a,**k):
                    if interrupt and not injected and ready.exists():
                        injected.append(True);os.kill(os.getpid(),signal.SIGTERM)
                    return real_rm(*a,**k)
                try:
                    with patch.object(snap,'_remove_owned_dir',side_effect=on_rm):
                        if interrupt:
                            with self.assertRaises(snap.Terminated):invoke()
                        else:
                            invoke()
                finally:
                    if ready.exists():
                        cpid,cstart,cpgid=map(int,ready.read_text().split())
                        owned.append((cpid,cstart,cpgid))
                    release.touch()
                self.assertEqual(bool(injected),interrupt)
                self.assertTrue(ready.exists(),'DEVNULL child never reported ready')
                cpid,cstart,cpgid=map(int,ready.read_text().split())
                leader=int(leader_f.read_text())
                self.assertEqual(cpgid,leader,'child must be in the probe leader group')
                def gone():
                    cur=proc_identity(cpid)
                    return cur is None or cur[0]!=cstart or cur[2] in ('Z','X','x')
                self.assertTrue(self.wait_until(gone,limit=3.0),'child did not exit after release')
                self.assertFalse(ack.exists(),f'same-group DEVNULL child survived {api} (interrupt={interrupt}) and answered post-API challenge')
                self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[])
    def test_flake68_fix1_s1_leader_unreaped_until_sigkill_and_killpg_zero_proves_empty(self):
        # DC-FLAKE68 S1: (a) leader stays unreaped until os.killpg(pgid, SIGKILL) runs (kills 'reap leader before
        # group kill' mutant); (b) os.killpg(pgid, 0) must prove ESRCH within bound (kills 'drop killpg(0) proof').
        s=StandIn(self.base/'install')
        c=Path(snap.make(self.root,s.environ,task='fl68f1')['path'])
        env={**s.environ,'PATH':'/usr/bin:/bin'}
        # (a) Normal return: leader unreaped at SIGKILL, and killpg(pgid, 0) probed for ESRCH.
        real_popen=subprocess.Popen;real_killpg=os.killpg
        probes=[];sigkills=[];zero_probes=[]
        def spy_popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):probes.append(p)
            return p
        def spy_killpg(pgid,sig):
            if probes and pgid==probes[-1].pid:
                p=probes[-1]
                if sig==signal.SIGKILL:
                    sigkills.append((pgid,p.returncode,proc_identity(pgid) is not None))
                elif sig==0:
                    zero_probes.append((pgid,p.returncode))
            return real_killpg(pgid,sig)
        with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),patch.object(os,'killpg',side_effect=spy_killpg):
            rec,_=snap.probe_copy(c,'claude',['--version'],env,task='fl68f1')
        self.assertEqual(rec['exit_code'],0)
        self.assertTrue(sigkills,'normal return must SIGKILL probe group before reaping leader')
        self.assertIsNone(sigkills[0][1],'leader was already reaped (returncode set) before SIGKILL')
        self.assertTrue(sigkills[0][2],'leader was already reaped from /proc before SIGKILL')
        self.assertTrue(zero_probes,'killpg(pgid, 0) ESRCH proof never ran')
        # (b) When killpg(pgid, 0) never returns ESRCH within the bound, run_probe fails with MakeFailed.
        probes2=[];stuck_zero=[]
        def spy_popen2(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):probes2.append(p)
            return p
        def stuck_killpg(pgid,sig):
            if probes2 and pgid==probes2[-1].pid and sig==0:
                stuck_zero.append(pgid);return None  # simulate group still present
            return real_killpg(pgid,sig)
        with patch.object(snap,'GROUP_EMPTY_TIMEOUT',0.15,create=True),\
             patch.object(snap.subprocess,'Popen',side_effect=spy_popen2),\
             patch.object(os,'killpg',side_effect=stuck_killpg):
            with self.assertRaises(snap.MakeFailed) as cm:
                snap.probe_copy(c,'claude',['--version'],env,task='fl68f1')
        self.assertTrue(stuck_zero,'killpg(pgid, 0) was not polled')
        self.assertIn('process group',str(cm.exception))
        self.assertEqual(self.staging_children(),[])
    def test_flake68_fix1_r151_shielded_replays_all_recorded_signals_and_after_restore_interrupt(self):
        # R-151 rewritten for DC-FLAKE68 A1/A6 (mask, don't shield): (a) two distinct signals recorded -> both
        # accounted for, first raised; (b) nested _masked_entry -> outer accounts for all in order without re-blocking;
        # (c) signal during restore -> handlers & mask restored, every recorded signal accounted for, first raised.
        orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        with self.subTest('two distinct signals in make E-probe cleanup'):
            s=StandIn(self.base/'install-a');root=self.base/'snaps-a'
            before={sig:signal.getsignal(sig) for sig in snap.SHIELDED}
            real_rm=snap._remove_owned_dir;sent=[]
            def intercept(*a,**k):
                if not sent:
                    sent.append(1)
                    os.kill(os.getpid(),signal.SIGTERM);snap._ACTIVE_SESSION.poll()
                    os.kill(os.getpid(),signal.SIGHUP);snap._ACTIVE_SESSION.poll()
                return real_rm(*a,**k)
            with patch.object(snap,'_remove_owned_dir',side_effect=intercept):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(root,s.environ,task='fl68f1')
            self.assertEqual(str(cm.exception),'SIGTERM')
            notes=getattr(cm.exception,'__notes__',())
            self.assertTrue(any('SIGHUP' in n for n in notes),f'second signal SIGHUP not accounted for: {notes!r}')
            self.assertEqual({sig:signal.getsignal(sig) for sig in snap.SHIELDED},before)
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),orig_mask)
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[])
        with self.subTest('nested masked entry accounts for all signals in order without re-blocking'):
            before={sig:signal.getsignal(sig) for sig in snap.SHIELDED}
            outer_seen=[]
            with self.assertRaises(snap.Terminated) as cm:
                with snap._masked_entry() as outer:
                    with snap._masked_entry() as inner:
                        self.assertIs(inner,outer)
                        os.kill(os.getpid(),signal.SIGTERM);inner.poll()
                        os.kill(os.getpid(),signal.SIGHUP);inner.poll()
                    outer_seen.extend(outer.signals)
            self.assertEqual(outer_seen,[signal.SIGTERM,signal.SIGHUP])
            self.assertEqual(str(cm.exception),'SIGTERM')
            self.assertTrue(any('SIGHUP' in n for n in getattr(cm.exception,'__notes__',())))
            self.assertEqual({sig:signal.getsignal(sig) for sig in snap.SHIELDED},before)
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),orig_mask)
        with self.subTest('signal during restore phase still accounts for all signals and restores handlers/mask'):
            before={sig:signal.getsignal(sig) for sig in snap.SHIELDED}
            real_sig=signal.signal;injected=[]
            def swap(sig,h):
                old=real_sig(sig,h)
                if sig==signal.SIGTERM and h==before[signal.SIGTERM] and not injected:
                    injected.append(sig);os.kill(os.getpid(),signal.SIGTERM)
                return old
            try:
                with patch.object(snap.signal,'signal',side_effect=swap):
                    with self.assertRaises(snap.Terminated) as cm:
                        with snap._masked_entry() as sess:
                            os.kill(os.getpid(),signal.SIGHUP);sess.poll()
                left=[sig.name for sig,h in before.items() if signal.getsignal(sig)!=h]
                self.assertEqual(injected,[signal.SIGTERM])
                self.assertEqual(left,[],f'handlers left swapped: {left}')
                self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),orig_mask)
                self.assertEqual(str(cm.exception),'SIGHUP','first recorded signal SIGHUP must be raised')
                self.assertTrue(any('SIGTERM' in n for n in getattr(cm.exception,'__notes__',())),
                                f'restore-phase signal SIGTERM not accounted for: {getattr(cm.exception,"__notes__",())!r}')
            finally:
                for sig,h in before.items():real_sig(sig,h)
                signal.pthread_sigmask(signal.SIG_SETMASK,orig_mask)
    def test_flake68_fix1_r100_r152_signal_after_swap_before_registration_restores_all_handlers(self):
        # R-100 & R-152 rewritten for DC-FLAKE68 A1/A6: signal arrives right after signal.signal(SIGTERM, ...) during
        # entry setup. Under A1 signals are already blocked before any swap, so every handler and the caller's mask
        # are restored and the signal is raised.
        orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        before={sig:signal.getsignal(sig) for sig in snap.SHIELDED}
        real_sig=signal.signal;injected=[]
        def swap(sig,h):
            old=real_sig(sig,h)
            if sig==signal.SIGTERM and not injected and h is not before[sig]:
                injected.append(sig);os.kill(os.getpid(),signal.SIGHUP)
            return old
        try:
            with patch.object(snap.signal,'signal',side_effect=swap):
                with self.assertRaises(snap.Terminated) as cm:
                    with snap._masked_entry():
                        snap._check_interrupted()
                        self.fail('entry body should not run past check point after entry signal')
            left=[sig.name for sig,h in before.items() if signal.getsignal(sig)!=h]
            self.assertEqual(injected,[signal.SIGTERM])
            self.assertEqual(str(cm.exception),'SIGHUP')
            self.assertEqual(left,[],f'handlers left swapped after entry interrupt: {left}')
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),orig_mask)
        finally:
            for sig,h in before.items():real_sig(sig,h)
            signal.pthread_sigmask(signal.SIG_SETMASK,orig_mask)
    def test_flake68_fix1_r102_restore_phase_interruption_restores_all_handlers_and_raises_signal(self):
        # R-102 rewritten for DC-FLAKE68 A1/A6: single/double signal during restore phase inside blocked span restores
        # every handler and the caller's mask, accounts for all signals, and raises the first one (kills RV7 & RV9).
        orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        for mode in ('single','double'):
            with self.subTest(mode=mode):
                before={sig:signal.getsignal(sig) for sig in snap.SHIELDED}
                real_sig=signal.signal;injected=[]
                def swap(sig,h):
                    old=real_sig(sig,h)
                    if sig==signal.SIGTERM and h==before[signal.SIGTERM] and 'TERM' not in injected:
                        injected.append('TERM');os.kill(os.getpid(),signal.SIGTERM)
                        if snap._ACTIVE_SESSION is not None:snap._ACTIVE_SESSION.poll()
                    elif mode=='double' and sig==signal.SIGHUP and h==before[signal.SIGHUP] and 'HUP' not in injected:
                        injected.append('HUP');os.kill(os.getpid(),signal.SIGHUP)
                        if snap._ACTIVE_SESSION is not None:snap._ACTIVE_SESSION.poll()
                    return old
                try:
                    with patch.object(snap.signal,'signal',side_effect=swap):
                        with self.assertRaises(snap.Terminated) as cm:
                            with snap._masked_entry():pass
                    left=[sig.name for sig,h in before.items() if signal.getsignal(sig)!=h]
                    self.assertIn('TERM',injected)
                    if mode=='double':
                        self.assertIn('HUP',injected)
                        self.assertTrue(any('SIGHUP' in n for n in getattr(cm.exception,'__notes__',())))
                    self.assertEqual(left,[],f'handlers left swapped ({mode}): {left}')
                    self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),orig_mask)
                    self.assertEqual(str(cm.exception),'SIGTERM')
                finally:
                    for sig,h in before.items():real_sig(sig,h)
                    signal.pthread_sigmask(signal.SIG_SETMASK,orig_mask)
    def test_flake68_fix1_r103_real_trace_run_ends_promptly_on_recorded_signal(self):
        # R-103 (DC-FLAKE68 S5): the real _Trace.run (NOT replaced) ends promptly on a pending signal with a
        # real stub tracee (no ptrace). Kills mutant RA3 (drop `if interrupted(): return`).
        s=StandIn(self.base/'install')
        c=Path(snap.make(self.root,s.environ,task='fl68f1')['path'])
        env={**s.environ,'PATH':'/usr/bin:/bin'}
        prev_int=signal.signal(signal.SIGINT,signal.default_int_handler)
        self.addCleanup(signal.signal,signal.SIGINT,prev_int)
        for sig,exc_type in ((signal.SIGTERM,snap.Terminated),(signal.SIGINT,KeyboardInterrupt)):
            with self.subTest(sig=sig.name):
                before={x:signal.getsignal(x) for x in snap.SHIELDED}
                owned=[];roots=[];fin=[];sent=[];real_popen=subprocess.Popen
                self.addCleanup(self.kill_verified,owned)
                def popen(cmd,*a,**k):
                    if k.get('start_new_session'):
                        k=dict(k);k.pop('preexec_fn',None)
                        p=real_popen([PY,'-c','import time;time.sleep(30)  # fl68f1-r103-stub'],*a,**k)
                        ident=proc_identity(p.pid)
                        if ident is not None:owned.append((p.pid,ident[0],ident[1]))
                        roots.append(p.pid);return p
                    return real_popen(cmd,*a,**k)
                def poll(tr,reaping=False):
                    if not sent:sent.append(sig);os.kill(os.getpid(),sig)
                    return False
                def finish(tr):
                    fin.append(tr.root);snap.terminate_group(tr.p,grace=0.2);return None
                t0=time.monotonic()
                with patch.object(snap,'OBSERVE_TIMEOUT',6),\
                     patch.object(snap,'_child_subreaper',return_value=False),\
                     patch.object(snap.subprocess,'Popen',side_effect=popen),\
                     patch.object(snap._Trace,'begin',lambda tr,argv:None),\
                     patch.object(snap._Trace,'poll',poll),\
                     patch.object(snap._Trace,'scan',lambda tr:set()),\
                     patch.object(snap._Trace,'finish',finish):
                    with self.assertRaises(exc_type):
                        snap.observe_snapshot(c,env,task='fl68f1',user_home=str(s.home),probes={'claude':[['--version']]})
                elapsed=time.monotonic()-t0
                self.assertEqual(sent,[sig],'poll seam did not fire')
                self.assertLess(elapsed,2.5,f'real _Trace.run did not end promptly on {sig.name} ({elapsed:.2f}s)')
                self.assertEqual(fin,roots,'trace.finish did not run')
                self.assertTrue(self.wait_until(lambda:not alive(roots[0]),limit=3.0))
                self.assertFalse(alive(roots[0]))
                self.assertEqual(self.staging_children(),[])
                self.assertEqual({x:signal.getsignal(x) for x in snap.SHIELDED},before)
    def test_flake68_fix1_r104_r153_one_and_two_signals_during_staging_cleanup_remove_staging(self):
        # R-104 & R-153 updated for DC-FLAKE68 A1/A5: (a) non-signal failure + SIGHUP at staging cleanup completes
        # cleanup_staging, leaves .staging empty, and raises in-flight MakeFailed with SIGHUP noted; (b) two signals
        # (SIGTERM in E-probe cleanup, then SIGHUP at staging cleanup) complete cleanup_staging, leave .staging empty,
        # and raise first signal SIGTERM with SIGHUP noted (kills RV9 & DROP_STAGING_CLEANUP).
        with self.subTest('R-104 one signal during staging cleanup after non-signal failure'):
            s=StandIn(self.base/'install-104',version_exit=1);root=self.base/'snaps-104'
            real_cs=snap.cleanup_staging;armed=[];hit=[]
            def fail_make(*a,**k):
                armed.append(1);raise snap.MakeFailed('probe failed (injected)')
            def spy_cs(*a,**k):
                if armed and not hit:hit.append(1);os.kill(os.getpid(),signal.SIGHUP)
                return real_cs(*a,**k)
            with patch.object(snap,'_make_in',side_effect=fail_make),\
                 patch.object(snap,'cleanup_staging',side_effect=spy_cs) as cleanup:
                with self.assertRaises(snap.MakeFailed) as cm:
                    snap.make(root,s.environ,task='fl68f1')
            self.assertEqual(hit,[1],'R-104 staging cleanup seam did not fire')
            self.assertIn('probe failed (injected)',str(cm.exception))
            self.assertTrue(any('SIGHUP' in n for n in getattr(cm.exception,'__notes__',())))
            self.assertGreaterEqual(cleanup.call_count,1,'cleanup_staging never ran (R-104)')
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[],
                             'staging directory leaked on single signal during cleanup (R-104)')
        with self.subTest('R-153 two signals: TERM in E-probe cleanup then HUP at staging cleanup'):
            s=StandIn(self.base/'install-153');root=self.base/'snaps-153'
            real_cs=snap.cleanup_staging;real_rm=snap._remove_owned_dir
            hits=[];staging_before=[]
            def on_rm(*a,**k):
                val=real_rm(*a,**k)
                if not hits:hits.append('eprobe');os.kill(os.getpid(),signal.SIGTERM)
                return val
            def on_cs(*a,**k):
                if len(hits)==1:
                    hits.append('before-staging-cleanup')
                    staging_before.extend(sorted(os.listdir(root/'.staging')))
                    os.kill(os.getpid(),signal.SIGHUP)
                return real_cs(*a,**k)
            with patch.object(snap,'cleanup_staging',side_effect=on_cs) as cleanup,\
                 patch.object(snap,'_remove_owned_dir',side_effect=on_rm):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(root,s.environ,task='fl68f1')
            self.assertEqual(hits,['eprobe','before-staging-cleanup'])
            self.assertEqual(str(cm.exception),'SIGTERM','R-153/RV9: first signal SIGTERM must be raised')
            self.assertTrue(any('SIGHUP' in n for n in getattr(cm.exception,'__notes__',())))
            self.assertEqual(len(staging_before),1)
            self.assertGreaterEqual(cleanup.call_count,1,'cleanup_staging never ran (R-153)')
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[],
                             'staging directory leaked on second signal at staging cleanup (R-153)')
    def test_flake68_fix1_r101_non_signal_failure_keeps_eprobe_directory_reason(self):
        # R-101 & S4: non-signal failure (timeout) + unremoved E-probe dir raises one MakeFailed naming both in
        # run_probe (make and probe_copy) and _observe_once; a signal keeps Terminated/KeyboardInterrupt with add_note.
        with self.subTest('run_probe via make'):
            s=StandIn(self.base/'install-make');root=self.base/'snaps-make';moved=self.base/'moved-make'
            code=f'a=sys.argv[1:]\nimport time\nif a==["--version"]:\n os.rename(os.getcwd(),{str(moved)!r});time.sleep(30)\n'
            s.claude_bin.write_text(s.claude_bin.read_text().replace('a=sys.argv[1:]\n',code,1))
            with patch.object(snap,'PROBE_TIMEOUT',0.4),patch.object(snap.subprocess,'Popen',side_effect=popen_until(moved.exists)):
                with self.assertRaises(snap.MakeFailed) as cm:snap.make(root,s.environ,task='fl68f1')
            msg=str(cm.exception)
            self.assertIn('did not exit within 0.4 s',msg)
            self.assertIn('E-probe directory not removed',msg)
            self.assertIn('is gone',msg)
        with self.subTest('run_probe via probe_copy'):
            s=StandIn(self.base/'install-copy');root=self.base/'snaps-copy';moved=self.base/'moved-copy'
            code=f'a=sys.argv[1:]\nimport time\nif a==["fl68-r101"]:\n os.rename(os.getcwd(),{str(moved)!r});time.sleep(30)\n'
            s.claude_bin.write_text(s.claude_bin.read_text().replace('a=sys.argv[1:]\n',code,1))
            c=Path(snap.make(root,s.environ,task='fl68f1')['path'])
            env={**s.environ,'PATH':'/usr/bin:/bin'}
            with patch.object(snap,'PROBE_TIMEOUT',0.4),patch.object(snap.subprocess,'Popen',side_effect=popen_until(moved.exists)):
                with self.assertRaises(snap.MakeFailed) as cm:snap.probe_copy(c,'claude',['fl68-r101'],env,task='fl68f1')
            msg=str(cm.exception)
            self.assertIn('did not exit within 0.4 s',msg)
            self.assertIn('E-probe directory not removed',msg)
            self.assertIn('is gone',msg)
        with self.subTest('_observe_once via observe_snapshot'):
            s=StandIn(self.base/'install-obs');root=self.base/'snaps-obs';moved=self.base/'moved-obs'
            c=Path(snap.make(root,s.environ,task='fl68f1')['path'])
            env={**s.environ,'PATH':'/usr/bin:/bin'};real_popen=subprocess.Popen;owned=[]
            self.addCleanup(self.kill_verified,owned)
            def popen(cmd,*a,**k):
                if k.get('start_new_session'):
                    k=dict(k);k.pop('preexec_fn',None)
                    p=real_popen([PY,'-c',f'import os,time;os.rename(os.getcwd(),{str(moved)!r});time.sleep(30)'],*a,**k)
                    ident=proc_identity(p.pid)
                    if ident is not None:owned.append((p.pid,ident[0],ident[1]))
                    return p
                return real_popen(cmd,*a,**k)
            with patch.object(snap,'OBSERVE_TIMEOUT',0.4),\
                 patch.object(snap,'_child_subreaper',return_value=False),\
                 patch.object(snap.subprocess,'Popen',side_effect=popen_until(moved.exists,popen)),\
                 patch.object(snap._Trace,'begin',lambda tr,argv:None),\
                 patch.object(snap._Trace,'poll',lambda tr,reaping=False:False),\
                 patch.object(snap._Trace,'scan',lambda tr:set()),\
                 patch.object(snap._Trace,'finish',lambda tr:(snap.terminate_group(tr.p,grace=0.2),None)[1]):
                with self.assertRaises(snap.MakeFailed) as cm:
                    snap.observe_snapshot(c,env,task='fl68f1',user_home=str(s.home),probes={'claude':[['--version']]})
            msg=str(cm.exception)
            self.assertIn('did not exit within 0.4 s',msg)
            self.assertIn('E-probe directory not removed',msg)
            self.assertIn('is gone',msg)
        with self.subTest('S4 signal keeps type with add_note'):
            prev_int=signal.signal(signal.SIGINT,signal.default_int_handler)
            self.addCleanup(signal.signal,signal.SIGINT,prev_int)
            for i,(sig,exc_type) in enumerate(((signal.SIGTERM,snap.Terminated),(signal.SIGINT,KeyboardInterrupt))):
                s=StandIn(self.base/f'install-note-{i}');root=self.base/f'snaps-note-{i}'
                real_rm=snap._remove_owned_dir;done=[]
                def moved_away(parent,home):
                    if not done:
                        done.append(home.name);os.rename(root/'.staging'/home.name,self.base/f'moved-note-{i}')
                        os.kill(os.getpid(),sig)
                    return real_rm(parent,home)
                with patch.object(snap,'_remove_owned_dir',side_effect=moved_away):
                    with self.assertRaises(exc_type) as cm:snap.make(root,s.environ,task='fl68f1')
                notes=getattr(cm.exception,'__notes__',[])
                self.assertTrue(any('E-probe directory not removed' in n for n in notes),
                                f'{exc_type.__name__} missing add_note for E-probe dir: notes={notes!r}')
                self.assertIn('E-probe directory not removed',str(cm.exception))
    def test_flake68_fix1_r154_window_b_requires_wait_phase_handshake(self):
        # R-154: Window B's first signal must wait for a handshake proving the wait phase has begun, and the test
        # must assert that the wait phase ran. Under a brief pause right after Popen returns, an un-handshaked probe
        # fires SIGTERM prematurely and skips the wait phase completely.
        import inspect
        case=Flake68ProbeSignalWindows('test_flake68_window_b_second_signal_before_terminate_shield_kills_probe_group')
        real_popen=subprocess.Popen;real_comm=subprocess.Popen.communicate;real_waitid=os.waitid
        phases=[];premature=[]
        def is_claude_ver(cmd):
            return isinstance(cmd,(list,tuple)) and len(cmd)>=2 and str(cmd[0]).endswith('/bin/claude') and list(cmd[1:])==['--version']
        def gated_popen(cmd,*a,**k):
            p=real_popen(cmd,*a,**k)
            if k.get('start_new_session') and is_claude_ver(cmd):
                phases.append('spawn')
                # Pause briefly before wait phase starts: a handshaked probe must NOT send SIGTERM yet.
                end=time.monotonic()+0.25
                while time.monotonic()<end:
                    if signal.SIGTERM in signal.sigpending():premature.append([int(signal.SIGTERM)]);break
                    h=signal.getsignal(signal.SIGTERM)
                    try:got=inspect.getclosurevars(h).nonlocals.get('got')
                    except TypeError:got=None
                    if got:premature.append(list(got));break
                    time.sleep(0.01)
            return p
        def spy_comm(p,*a,**k):
            if is_claude_ver(p.args):phases.append('wait')
            return real_comm(p,*a,**k)
        def spy_waitid(idtype,id_,options):
            if idtype==os.P_PID:phases.append('wait')
            return real_waitid(idtype,id_,options)
        with patch.object(real_popen,'communicate',spy_comm),\
             patch.object(subprocess,'Popen',side_effect=gated_popen),\
             patch.object(os,'waitid',side_effect=spy_waitid):
            res=case.run()
        self.assertTrue(res.wasSuccessful(),f'Window B failed under wait-phase schedule: {res.failures+res.errors}')
        self.assertEqual(premature,[],f'first signal arrived before wait phase began: {premature}')
        self.assertIn('wait',phases,f'wait phase never ran in Window B: {phases}')
    def test_flake68_fix1_r155_timeout_separates_start_handshake_from_timeout(self):
        # R-155: the PROBE_TIMEOUT test must separate the fixture's start handshake from the timeout mechanism so a
        # slow probe startup does not race PROBE_TIMEOUT and fail with FileNotFoundError.
        orig=Flake68ProbeSignalWindows.install_stubborn_probe
        case=Flake68ProbeSignalWindows('test_flake68_probe_timeout_bounds_probe_and_kills_group')
        def slow_start(inst,s,pidfile,*a,**kw):
            orig(inst,s,pidfile,*a,**kw)
            key=' signal.signal(signal.SIGTERM,signal.SIG_IGN)'
            t=s.claude_bin.read_text()
            self.assertEqual(t.count(key),1)
            s.claude_bin.write_text(t.replace(key,' import threading;threading.Event().wait(0.5)\n'+key,1))
        with patch.object(Flake68ProbeSignalWindows,'install_stubborn_probe',slow_start):
            res=case.run()
        self.assertTrue(res.wasSuccessful(),f'timeout test failed under slow probe startup: {res.failures+res.errors}')
    def test_flake68_fix1_r156_cleanup_signals_only_verified_pid_identity(self):
        # R-156: test cleanup kill_group_and_reap must verify pid's start time and pgid before calling os.killpg.
        p=subprocess.Popen([PY,'-c','import time;time.sleep(30)  # fl68f1-r156'],start_new_session=True)
        ident=proc_identity(p.pid)
        self.assertIsNotNone(ident)
        start,pgid,_=ident
        self.addCleanup(p.poll)
        self.addCleanup(self.kill_verified,[(p.pid,start,pgid)])
        helper=Flake68ProbeSignalWindows('test_flake68_window_a_signal_after_popen_kills_probe_group')
        signalled=[]
        real_killpg=os.killpg
        def spy_killpg(g,sig):
            signalled.append((g,sig))
        with patch.object(os,'killpg',side_effect=spy_killpg),patch.object(os,'waitpid',return_value=(0,0)):
            # Wrong start time -> must NOT signal
            helper.kill_group_and_reap([(p.pid,start+1,pgid)])
            # Wrong pgid -> must NOT signal
            helper.kill_group_and_reap([(p.pid,start,pgid+1)])
        self.assertEqual(signalled,[],f'kill_group_and_reap signalled mismatched identity: {signalled}')
        # Matching identity -> MUST signal and reap
        with patch.object(os,'killpg',wraps=real_killpg) as spy:
            helper.kill_group_and_reap([(p.pid,start,pgid)])
        spy.assert_called_with(pgid,signal.SIGKILL)
        self.assertTrue(self.wait_until(lambda:not alive(p.pid),limit=3.0))
        self.assertFalse(alive(p.pid))

class Flake68Fix2(Base):
    """DC-FLAKE68 Amendment 1 (A1-A6) & round-2 half A/B reds and locks (FL68-R-200..R-209, R-253, R-255, R-256)."""
    _WORKER=(
        'import os,sys,time\n'
        'from pathlib import Path\n'
        'mode=sys.argv[1];d=Path(sys.argv[2])\n'
        'def pub(name,data):\n'
        ' p=d/name;q=d/(name+".tmp");q.write_text(data);q.replace(p)\n'
        'def ident(name):\n'
        ' st=Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()\n'
        ' pub(name,f"{os.getpid()} {int(st[19])} {os.getpgrp()} {os.getsid(0)}")\n'
        'def wait(name,sec):\n'
        ' end=time.monotonic()+sec\n'
        ' while not (d/name).exists() and time.monotonic()<end:time.sleep(0.002)\n'
        ' return (d/name).exists()\n'
        'orig=os.getpgrp();ident("leader")\n'
        'if mode=="join":\n'
        ' if os.fork():\n'
        '  if not wait("ready",5):os._exit(81)\n'
        '  os._exit(0)\n'
        ' for fd in (0,1,2):\n'
        '  try:os.close(fd)\n'
        '  except OSError:pass\n'
        ' os.setpgid(0,0)\n'
        ' ident("ready")\n'
        ' if not wait("return-to-group",8):os._exit(82)\n'
        ' try:os.setpgid(0,orig)\n'
        ' except OSError as e:pub("join-error",str(e.errno))\n'
        ' ident("joined")\n'
        ' if wait("challenge",15):ident("answer")\n'
        ' os._exit(0)\n'
        'ident("ready")\n'
        'if wait("challenge",15):ident("answer")\n'
        'os._exit(0)\n'
    )
    def setUp(self):
        super().setUp()
        self._orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        self._saved_handlers={s:signal.getsignal(s) for s in snap.SHIELDED}
        if signal.getsignal(signal.SIGINT)==signal.SIG_IGN:
            signal.signal(signal.SIGINT,signal.default_int_handler)
        self._orig_handlers={s:signal.getsignal(s) for s in snap.SHIELDED}
        self.addCleanup(self._restore_signals)
    def _restore_signals(self):
        # Drain any left-over pending termination signal before restoring mask/handlers so a red failure never kills unittest.
        signal.pthread_sigmask(signal.SIG_BLOCK,snap.SHIELDED)
        while True:
            try:info=signal.sigtimedwait(snap.SHIELDED,0)
            except InterruptedError:continue
            if info is None:break
        for s,h in self._saved_handlers.items():signal.signal(s,h)
        signal.pthread_sigmask(signal.SIG_SETMASK,self._orig_mask)
    def _swapped_handlers(self) -> list[str]:
        return [s.name for s,h in self._orig_handlers.items() if signal.getsignal(s)!=h]
    @staticmethod
    def _sigblk_self() -> int:
        for line in Path('/proc/self/status').read_bytes().splitlines():
            if line.startswith(b'SigBlk:'):return int(line.split()[1],16)
        raise AssertionError('SigBlk missing from /proc/self/status')
    @staticmethod
    def _proc_stat(pid: int) -> tuple[int,int,int,str]|None:
        """(start, pgid, sid, state) from /proc/<pid>/stat (bytes, FLAKE-52), or None if gone."""
        try:
            f=Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')',1)[1].split()
            return int(f[19]),int(f[2]),int(f[3]),f[0].decode('ascii','replace')
        except (OSError,IndexError,ValueError):
            return None
    def _ended(self, pid: int, start: int) -> bool:
        cur=self._proc_stat(pid)
        return cur is None or cur[0]!=start or cur[3] in ('Z','X','x')
    def _wait_until(self, cond, limit: float=4.0) -> bool:
        end=time.monotonic()+limit
        while not cond():
            if time.monotonic()>=end:return False
            time.sleep(0.01)
        return True
    def _atomic_ints(self, p: Path, limit: float=4.0) -> list[int]:
        self.assertTrue(self._wait_until(p.exists,limit),f'{p.name} not written')
        return [int(x) for x in p.read_text().split()]
    def _kill_verified_pid(self, pid: int, start: int, sid: int|None=None, pgid: int|None=None) -> None:
        if pid<=1:return
        cur=self._proc_stat(pid)
        if cur is None or cur[0]!=start:return
        if sid is not None and cur[2]!=sid:return
        if pgid is not None and cur[1]!=pgid:return
        try:fd=os.pidfd_open(pid)
        except ProcessLookupError:return
        try:
            again=self._proc_stat(pid)
            if again is not None and again[0]==start:
                with contextlib.suppress(ProcessLookupError):signal.pidfd_send_signal(fd,signal.SIGKILL)
        finally:os.close(fd)
    def _install_worker(self, stand: StandIn) -> None:
        hook=f"a=sys.argv[1:]\nif len(a)==3 and a[0]=='fl68f2':\n sys.argv=[sys.argv[0],*a[1:]]\n exec({self._WORKER!r})\n"
        stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
    def test_flake68_fix2_r200_emfile_during_selector_setup_kills_probe_group(self):
        # FL68-R-200 / R-252 (A2): real EMFILE in selectors.DefaultSelector after real Popen must still kill the probe group.
        import resource,selectors
        stand=StandIn(self.base/'install');self._install_worker(stand)
        c=Path(snap.make(self.root,stand.environ,task='fl68f2')['path'])
        d=self.base/'r200';d.mkdir();actual=[]
        real_popen=subprocess.Popen;real_sel=selectors.DefaultSelector
        def cleanup():
            (d/'challenge').touch(exist_ok=True)
            for p,st in actual:
                if self._proc_stat(p.pid) is not None and self._proc_stat(p.pid)[0]==st:
                    self._kill_verified_pid(p.pid,st,pgid=p.pid)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
        self.addCleanup(cleanup)
        def spy_popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):
                st=self._proc_stat(p.pid);self.assertIsNotNone(st);actual.append((p,st[0]))
            return p
        def emfile_sel(*a,**k):
            if actual:
                self.assertTrue(self._wait_until((d/'ready').exists,4.0))
                lim=resource.getrlimit(resource.RLIMIT_NOFILE)
                try:
                    resource.setrlimit(resource.RLIMIT_NOFILE,(0,lim[1]))
                    return real_sel(*a,**k)
                finally:resource.setrlimit(resource.RLIMIT_NOFILE,lim)
            return real_sel(*a,**k)
        with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
             patch.object(snap.selectors,'DefaultSelector',side_effect=emfile_sel):
            with self.assertRaises(OSError) as cm:
                snap.probe_copy(c,'claude',['fl68f2','emfile',str(d)],stand.environ,task='fl68f2')
        self.assertEqual(cm.exception.errno,errno.EMFILE)
        self.assertEqual(len(actual),1)
        rec=self._atomic_ints(d/'ready')
        (d/'challenge').touch()
        self.assertTrue(self._wait_until(lambda:self._ended(rec[0],rec[1]),4.0),'probe still running after challenge')
        self.assertFalse((d/'answer').exists(),'R-200: probe survived EMFILE during selector setup and answered challenge')
        with self.assertRaises(ProcessLookupError):os.killpg(actual[0][0].pid,0)
        self.assertEqual(self.staging_children(),[])
    def test_flake68_fix2_r201_setpgid_leave_and_rejoin_killed_via_pidfd_no_post_reap_killpg(self):
        # FL68-R-201 (A3): a session member that leaves the pgid via setpgid(0,0) and rejoins before leader reap
        # must be dead when probe_copy ends, and NO killing signal (sig != 0) may go to numeric P after reap.
        stand=StandIn(self.base/'install');self._install_worker(stand)
        c=Path(snap.make(self.root,stand.environ,task='fl68f2')['path'])
        d=self.base/'r201';d.mkdir();actual=[];killpg_events=[];triggered=[]
        real_popen=subprocess.Popen;real_wait=os.waitpid;real_killpg=os.killpg
        def cleanup():
            (d/'return-to-group').touch(exist_ok=True);(d/'challenge').touch(exist_ok=True)
            if (d/'ready').exists():
                cpid,cstart,_,csid=map(int,(d/'ready').read_text().split())
                self._kill_verified_pid(cpid,cstart,sid=csid)
            for p in actual:
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
        self.addCleanup(cleanup)
        def spy_popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):actual.append(p)
            return p
        def spy_wait(pid,flags):
            if actual and pid==actual[-1].pid and not triggered:
                triggered.append(1)
                (d/'return-to-group').touch()
                # Give a surviving child a brief window to rejoin before reap (if A3 already killed it, it won't write joined).
                self._wait_until((d/'joined').exists,0.2)
            return real_wait(pid,flags)
        def spy_killpg(pg,sig):
            if actual and pg==actual[-1].pid:
                killpg_events.append((int(sig),actual[-1].returncode))
            return real_killpg(pg,sig)
        with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
             patch.object(os,'waitpid',spy_wait),\
             patch.object(os,'killpg',side_effect=spy_killpg):
            try:snap.probe_copy(c,'claude',['fl68f2','join',str(d)],stand.environ,task='fl68f2')
            except snap.MakeFailed:pass
        self.assertEqual(len(actual),1);self.assertEqual(triggered,[1],'the reap did not go through waitpid')
        leader=actual[0].pid;rec=self._atomic_ints(d/'ready')
        self.assertEqual(rec[3],leader,'child must share session with probe leader')
        self.assertNotEqual(rec[2],leader,'child left pgid via setpgid(0,0)')
        (d/'return-to-group').touch(exist_ok=True);(d/'challenge').touch()
        self.assertTrue(self._wait_until(lambda:self._ended(rec[0],rec[1]),4.0),'child did not end')
        self.assertFalse((d/'answer').exists(),'R-201: setpgid leave/rejoin session member survived and answered challenge')
        with self.assertRaises(ProcessLookupError):os.killpg(leader,0)
        post_reap_kills=[(sig,rc) for sig,rc in killpg_events if rc is not None and sig!=0]
        self.assertEqual(post_reap_kills,[],f'R-201/A3: killing signal sent to numeric P after reap: {killpg_events}')
        self.assertEqual(self.staging_children(),[])
    def test_flake68_fix2_r202_observe_finish_first_scan_emfile_still_kills_root_session(self):
        # FL68-R-202 (A4): EMFILE on the first /proc scan inside _Trace.finish() must NOT skip killing the root session.
        # Window-B stand-in style (no ptrace of our own).
        import resource
        stand,res=self.made();c=Path(res['path']);d=self.base/'r202';d.mkdir()
        code='import os;os.close(1);os.close(2)\n'+self._WORKER
        real_popen=subprocess.Popen;real_listdir=os.listdir
        actual=[];armed=[];scans=[]
        def cleanup():
            (d/'challenge').touch(exist_ok=True)
            for p,st in actual:
                self._kill_verified_pid(p.pid,st,pgid=p.pid)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
        self.addCleanup(cleanup)
        def spawn(cmd,*a,**k):
            if not k.get('start_new_session'):return real_popen(cmd,*a,**k)
            k=dict(k);k.pop('preexec_fn',None)
            p=real_popen([PY,'-c',code,'emfile',str(d)],*a,**k)
            st=self._proc_stat(p.pid);self.assertIsNotNone(st);actual.append((p,st[0]))
            return p
        def fake_run(tr,argv,*a):
            self.assertTrue(self._wait_until((d/'ready').exists,4.0))
            armed.append(1)
        def listing(path='.'):
            if armed and path=='/proc':
                scans.append(len(scans)+1)
                if len(scans)==1:
                    lim=resource.getrlimit(resource.RLIMIT_NOFILE)
                    try:
                        resource.setrlimit(resource.RLIMIT_NOFILE,(0,lim[1]))
                        return real_listdir(path)
                    finally:resource.setrlimit(resource.RLIMIT_NOFILE,lim)
            return real_listdir(path)
        with patch.object(snap,'_child_subreaper',return_value=False),\
             patch.object(snap.subprocess,'Popen',side_effect=spawn),\
             patch.object(snap._Trace,'begin',lambda tr,argv:None),\
             patch.object(snap._Trace,'run',fake_run),\
             patch.object(os,'listdir',side_effect=listing),\
             patch.object(snap,'_ptrace',side_effect=AssertionError('unexpected ptrace')):
            try:snap.observe_snapshot(c,stand.environ,task='fl68f2',user_home=str(stand.home),probes={'claude':[['--version']]})
            except (OSError,snap.MakeFailed):pass
        self.assertEqual(len(actual),1);self.assertGreaterEqual(len(scans),1)
        rec=self._atomic_ints(d/'ready')
        (d/'challenge').touch()
        self.assertTrue(self._wait_until(lambda:self._ended(rec[0],rec[1]),4.0))
        self.assertFalse((d/'answer').exists(),'R-202: observed root survived EMFILE on first _Trace.finish scan')
        with self.assertRaises(ProcessLookupError):os.killpg(actual[0][0].pid,0)
        self.assertEqual(self.staging_children(),[])
    def test_flake68_fix2_r203_signal_at_cleanup_entry_removes_staging_and_keeps_first_signal(self):
        # FL68-R-203 / R-250 (A1): real signal at the staging cleanup entry (single after probe fail, and double after
        # E-probe SIGTERM) must remove staging, restore handlers & mask, and keep the first signal.
        with self.subTest('single SIGHUP at staging cleanup entry after probe failure'):
            want_bits=(1<<(int(signal.SIGTERM)-1))|(1<<(int(signal.SIGHUP)-1))|(1<<(int(signal.SIGINT)-1))
            s=StandIn(self.base/'install-a',version_exit=17);root=self.base/'snaps-a'
            hits=[];blk_in_cleanup=[]
            if hasattr(snap,'_run_cleanup'):
                real_rc=snap._run_cleanup
                def hook_rc(fn):
                    err=sys.exception()
                    if not hits and isinstance(err,snap.MakeFailed) and not getattr(snap,'_SHIELD_DEPTH',0):
                        hits.append('pre-retry');blk_in_cleanup.append(self._sigblk_self()&want_bits)
                        os.kill(os.getpid(),signal.SIGHUP)
                    return real_rc(fn)
                cm_patch=patch.object(snap,'_run_cleanup',side_effect=hook_rc)
            else:
                real_cs=snap.cleanup_staging
                def hook_cs(*a,**k):
                    if not hits:
                        hits.append('cleanup-entry');blk_in_cleanup.append(self._sigblk_self()&want_bits)
                        os.kill(os.getpid(),signal.SIGHUP)
                    return real_cs(*a,**k)
                cm_patch=patch.object(snap,'cleanup_staging',side_effect=hook_cs)
            with cm_patch:
                with self.assertRaises((snap.MakeFailed,snap.Terminated)):
                    snap.make(root,s.environ,task='fl68f2')
            self.assertEqual(len(hits),1)
            self.assertEqual(blk_in_cleanup,[want_bits],'A1: signal mask restored before staging cleanup')
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[],
                             'R-203: staging survived signal at cleanup entry')
            self.assertEqual(self._swapped_handlers(),[])
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),self._orig_mask)
        with self.subTest('double signal: SIGTERM in E-probe cleanup then SIGHUP at staging cleanup entry'):
            s=StandIn(self.base/'install-b');root=self.base/'snaps-b'
            real_rm=snap._remove_owned_dir;hits=[]
            def hook_rm(*a,**k):
                val=real_rm(*a,**k)
                if not hits:hits.append('term');os.kill(os.getpid(),signal.SIGTERM)
                return val
            if hasattr(snap,'_run_cleanup'):
                real_rc=snap._run_cleanup
                def hook_rc2(fn):
                    err=sys.exception()
                    if len(hits)==1 and isinstance(err,snap.Terminated) and not getattr(snap,'_SHIELD_DEPTH',0):
                        hits.append('hup');os.kill(os.getpid(),signal.SIGHUP)
                    return real_rc(fn)
                cm_patch2=patch.object(snap,'_run_cleanup',side_effect=hook_rc2)
            else:
                real_cs=snap.cleanup_staging
                def hook_cs2(*a,**k):
                    if len(hits)==1:hits.append('hup');os.kill(os.getpid(),signal.SIGHUP)
                    return real_cs(*a,**k)
                cm_patch2=patch.object(snap,'cleanup_staging',side_effect=hook_cs2)
            with patch.object(snap,'_remove_owned_dir',side_effect=hook_rm),cm_patch2:
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(root,s.environ,task='fl68f2')
            self.assertEqual(hits,['term','hup'])
            self.assertEqual(str(cm.exception),'SIGTERM','R-203/RV9: first signal SIGTERM must be raised, not SIGHUP')
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[],
                             'R-203: staging survived double signal at cleanup entry')
            self.assertEqual(self._swapped_handlers(),[])
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),self._orig_mask)
    def test_flake68_fix2_r204_signal_after_mkdir_and_unknown_identity_after_create(self):
        # FL68-R-204 (A1 + A2): (a) real SIGTERM right after os.mkdir('bin') before identity registration still removes
        # staging cleanly; (b) non-signal OSError during identity read after create keeps entry as unknown-identity
        # (refused by cleanup, reported, never silently leaked).
        with self.subTest('real SIGTERM after mkdir before registration'):
            s=StandIn(self.base/'install-a');root=self.base/'snaps-a'
            real_mkdir=os.mkdir;hits=[]
            def after_mkdir(name,*a,**k):
                val=real_mkdir(name,*a,**k)
                if not hits and name=='bin' and 'dir_fd' in k:
                    p=Path(os.readlink(f'/proc/self/fd/{k["dir_fd"]}'))
                    if p.parent==root/'.staging':
                        hits.append(p.name);os.kill(os.getpid(),signal.SIGTERM)
                return val
            with patch.object(os,'mkdir',side_effect=after_mkdir):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(root,s.environ,task='fl68f2')
            self.assertEqual(len(hits),1)
            self.assertEqual(str(cm.exception),'SIGTERM')
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[],
                             'R-204: owned bin created before registration leaked staging')
            self.assertEqual(self._swapped_handlers(),[])
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),self._orig_mask)
        with self.subTest('non-signal OSError during identity read after mkdir is refused and reported'):
            s=StandIn(self.base/'install-b');root=self.base/'snaps-b'
            real_mkdir=os.mkdir;real_open=os.open;made_bin=[];failed_open=[]
            def spy_mkdir(name,*a,**k):
                val=real_mkdir(name,*a,**k)
                if not made_bin and name=='bin' and 'dir_fd' in k:
                    p=Path(os.readlink(f'/proc/self/fd/{k["dir_fd"]}'))
                    if p.parent==root/'.staging':made_bin.append(p.name)
                return val
            def fail_open(name,*a,**k):
                if made_bin and not failed_open and name=='bin' and 'dir_fd' in k:
                    failed_open.append(1);raise OSError(errno.EIO,'injected identity read error')
                return real_open(name,*a,**k)
            with patch.object(os,'mkdir',side_effect=spy_mkdir),patch.object(os,'open',side_effect=fail_open):
                with self.assertRaises(snap.MakeFailed) as cm:
                    snap.make(root,s.environ,task='fl68f2')
            self.assertEqual(len(failed_open),1)
            msg=str(cm.exception)
            self.assertIn('injected identity read error',msg)
            self.assertIn('staging cleanup stopped',msg)
            self.assertIn('bin',msg)
            self.assertTrue(sorted(os.listdir(root/'.staging')),'unknown-identity entry must be refused, not silently deleted')
    def test_flake68_fix2_r205_signal_during_handler_install_and_final_restore_restores_all(self):
        # FL68-R-205 / R-251 (A1): real signal during handler install AND at final restore entry must restore every
        # handler and caller mask, and raise the signal.
        with self.subTest('signal during install_termination_handlers'):
            s=StandIn(self.base/'install-a');root=self.base/'snaps-a'
            real_sig=signal.signal;hits=[]
            def swap(sig,h):
                old=real_sig(sig,h)
                if not hits and sig==signal.SIGTERM and 'install_termination_handlers' in getattr(h,'__qualname__',''):
                    hits.append(sig.name);os.kill(os.getpid(),signal.SIGTERM)
                return old
            with patch.object(signal,'signal',side_effect=swap):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(root,s.environ,task='fl68f2')
            self.assertEqual(hits,['SIGTERM'])
            self.assertEqual(str(cm.exception),'SIGTERM')
            self.assertEqual(self._swapped_handlers(),[],'R-205: handlers left swapped after install signal')
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),self._orig_mask)
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[])
        with self.subTest('signal at final restore_handlers entry'):
            caller_ran=[]
            def caller_h(sig,frame):caller_ran.append(sig)
            for _s in (signal.SIGTERM,signal.SIGHUP):signal.signal(_s,caller_h)
            s=StandIn(self.base/'install-b');root=self.base/'snaps-b'
            real_restore=snap.restore_handlers;hits=[];blk_in_restore=[]
            want_bits=(1<<(int(signal.SIGTERM)-1))|(1<<(int(signal.SIGHUP)-1))|(1<<(int(signal.SIGINT)-1))
            def before_restore(prev):
                hits.append(1);blk_in_restore.append(self._sigblk_self()&want_bits)
                os.kill(os.getpid(),signal.SIGHUP)
                return real_restore(prev)
            with patch.object(snap,'restore_handlers',side_effect=before_restore):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(root,s.environ,task='fl68f2')
            self.assertTrue(hits)
            self.assertEqual(str(cm.exception),'SIGHUP')
            self.assertEqual(blk_in_restore,[want_bits],'A1: mask was restored before restore_handlers ran')
            self.assertEqual(caller_ran,[],'A1: pending signal was not consumed before unblock and fired caller handler')
            for _s in (signal.SIGTERM,signal.SIGHUP):self.assertIs(signal.getsignal(_s),caller_h,'R-205: handler left swapped')
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),self._orig_mask)
    def test_flake68_fix2_r206_first_exception_kept_and_cleanup_result_never_discarded(self):
        # FL68-R-206 (A1 + A5): (a) SIGTERM in _make_in + SIGHUP in final restore raises SIGTERM (first signal);
        # (b) exception/signal during E-probe cleanup in make() and observe_snapshot() is never discarded.
        with self.subTest('case 1: SIGTERM in main work then SIGHUP in restore raises SIGTERM'):
            s=StandIn(self.base/'install-a');root=self.base/'snaps-a'
            real_common_restore=snap._common_restore_handlers;hits=[]
            def body(*a,**k):
                hits.append('make');os.kill(os.getpid(),signal.SIGTERM)
                # Under A1, blocked SIGTERM does not raise inside body; simulate check point / stop or return.
                if hasattr(snap,'_check_interrupted'):snap._check_interrupted()
            def restore(prev):
                hits.append('restore')
                if len(hits)==2:os.kill(os.getpid(),signal.SIGHUP)
                return real_common_restore(prev)
            with patch.object(snap,'_make_in',side_effect=body),\
                 patch.object(snap,'_common_restore_handlers',side_effect=restore):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(root,s.environ,task='fl68f2')
            self.assertEqual(str(cm.exception),'SIGTERM','R-206: first signal SIGTERM replaced by SIGHUP')
            self.assertEqual(self._swapped_handlers(),[])
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),self._orig_mask)
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[])
        with self.subTest('case 2a: exception during E-probe cleanup in make is never discarded'):
            s=StandIn(self.base/'install-b');root=self.base/'snaps-b'
            real_rm=snap._remove_owned_dir;hits=[]
            def interrupted(*a,**k):
                hits.append(1)
                rv=real_rm(*a,**k)
                if len(hits)==1:raise KeyboardInterrupt('first-interruption')
                return rv
            with patch.object(snap,'_remove_owned_dir',side_effect=interrupted):
                with self.assertRaises(KeyboardInterrupt) as cm:
                    snap.make(root,s.environ,task='fl68f2')
            self.assertIn('first-interruption',str(cm.exception))
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[])
        with self.subTest('case 2b: exception during E-probe cleanup in observe_snapshot is never discarded'):
            stand,res=self.made();c=Path(res['path']);env={**stand.environ,'PATH':'/usr/bin:/bin'}
            real_popen=subprocess.Popen;real_rm=snap._remove_owned_dir;hits=[]
            def spawn(cmd,*a,**k):
                if k.get('start_new_session'):
                    k=dict(k);k.pop('preexec_fn',None)
                    return real_popen([PY,'-c','pass'],*a,**k)
                return real_popen(cmd,*a,**k)
            def interrupted(*a,**k):
                hits.append(1)
                rv=real_rm(*a,**k)
                if len(hits)==1:raise KeyboardInterrupt('observe-eprobe-int')
                return rv
            with patch.object(snap,'_child_subreaper',return_value=False),\
                 patch.object(snap.subprocess,'Popen',side_effect=spawn),\
                 patch.object(snap._Trace,'begin',lambda tr,argv:None),\
                 patch.object(snap._Trace,'run',lambda tr,argv,*a:None),\
                 patch.object(snap._Trace,'finish',lambda tr:(snap.terminate_group(tr.p,grace=0.2),None)[1]),\
                 patch.object(snap,'_remove_owned_dir',side_effect=interrupted):
                with self.assertRaises(KeyboardInterrupt) as cm:
                    snap.observe_snapshot(c,env,task='fl68f2',user_home=str(stand.home),probes={'claude':[['--version']]})
            self.assertIn('observe-eprobe-int',str(cm.exception))
    def test_flake68_fix2_r207_transient_oserror_after_fchmod_retries_and_removes_staging(self):
        # FL68-R-207 (A4): transient OSError injected right after the tool's own fchmod in staging cleanup must retry,
        # recognize the tool's own updated identity on the owner, and remove staging.
        stand=StandIn(self.base/'install',version_exit=17)
        real_fchmod=snap._fchmod_checked;real_cleanup=snap.cleanup_staging
        in_cleanup=[];done=[]
        def spy_cleanup(*a,**k):
            in_cleanup.append(1)
            try:return real_cleanup(*a,**k)
            finally:in_cleanup.pop()
        def fail_once_after_fchmod(*a,**k):
            rv=real_fchmod(*a,**k)
            if in_cleanup and not done:
                done.append(a[1]);raise OSError(errno.EAGAIN,'transient after fchmod')
            return rv
        with patch.object(snap,'cleanup_staging',side_effect=spy_cleanup),\
             patch.object(snap,'_fchmod_checked',side_effect=fail_once_after_fchmod):
            with self.assertRaises(snap.MakeFailed) as cm:
                snap.make(self.root,stand.environ,task='fl68f2')
        self.assertEqual(len(done),1)
        self.assertNotIn('changed after make created it',str(cm.exception))
        self.assertEqual(self.staging_children(),[],'R-207: retried staging cleanup rejected its own fchmod and left staging')
    def test_flake68_fix2_r208_no_killing_signal_to_pgid_after_leader_reap(self):
        # FL68-R-208 (A3 + A4): after leader is reaped, retrying or continuing group empty proof must NEVER send a
        # killing signal (SIGTERM/SIGKILL) to the numeric pgid P — only signal 0 is allowed to P after reap.
        class Model:
            pid=99999999;returncode=None
            def wait(self,timeout=None):raise AssertionError('Popen.wait is no proof of a reap (DC-FLAKE68 D2)')
        # Case 1: already-reaped leader passed to terminate_group must never get SIGKILL/SIGTERM.
        m1=Model();m1.returncode=0;calls1=[]
        def kp1(pg,sig):
            calls1.append((int(sig),m1.returncode))
            if sig==0:raise ProcessLookupError()
        patches1=[patch.object(snap,'_waitid_exited',return_value=True),patch.object(os,'killpg',side_effect=kp1),patch.object(os,'waitpid',return_value=(m1.pid,0))]
        if hasattr(snap,'_scan_session_members'):
            patches1.append(patch.object(snap,'_scan_session_members',return_value=([],True)))
        if hasattr(snap,'_pgrp_other_members'):
            patches1.append(patch.object(snap,'_pgrp_other_members',return_value=[]))
        with contextlib.ExitStack() as st:
            for p in patches1:st.enter_context(p)
            snap.terminate_group(m1)
        self.assertNotIn((int(signal.SIGKILL),0),calls1,f'R-208: SIGKILL sent after reap: {calls1}')
        self.assertNotIn((int(signal.SIGTERM),0),calls1,f'R-208: SIGTERM sent after reap: {calls1}')
        self.assertIn((0,0),calls1)
        # Case 2: transient EAGAIN on post-reap killpg(P, 0) retries signal 0 without re-sending SIGKILL.
        m2=Model();calls2=[];zero_tries=[0]
        def kp2(pg,sig):
            calls2.append((int(sig),m2.returncode))
            if sig==0:
                zero_tries[0]+=1
                if zero_tries[0]==1:raise OSError(errno.EAGAIN,'transient killpg(0)')
                raise ProcessLookupError()
        patches2=[patch.object(snap,'_waitid_exited',return_value=True),patch.object(os,'killpg',side_effect=kp2),patch.object(os,'waitpid',return_value=(m2.pid,0))]
        if hasattr(snap,'_scan_session_members'):
            patches2.append(patch.object(snap,'_scan_session_members',return_value=([],True)))
        if hasattr(snap,'_pgrp_other_members'):
            patches2.append(patch.object(snap,'_pgrp_other_members',return_value=[]))
        with contextlib.ExitStack() as st:
            for p in patches2:st.enter_context(p)
            snap.terminate_group(m2)
        self.assertEqual(zero_tries[0],2)
        self.assertNotIn((int(signal.SIGKILL),0),calls2,f'R-208: SIGKILL sent after reap on retry: {calls2}')
        self.assertIn((int(signal.SIGKILL),None),calls2)
        self.assertIn((0,0),calls2)
    def test_flake68_fix2_r209_observe_finish_proves_session_empty_after_root_reaped(self):
        # FL68-R-209 (A3): even when _Trace has already reaped the root (root_reaped=True), _Trace.finish() must
        # still scan the root's session (sid == root), kill any remaining member via pidfd, and NEVER signal the
        # already-reaped root pid via os.kill or os.killpg.
        stand,res=self.made();c=Path(res['path']);d=self.base/'r209';d.mkdir()
        code='import os;os.close(1);os.close(2)\n'+self._WORKER
        real_popen=subprocess.Popen;real_kill=os.kill;real_killpg=os.killpg
        actual=[];signalled_root=[]
        def cleanup():
            (d/'return-to-group').touch(exist_ok=True);(d/'challenge').touch(exist_ok=True)
            if (d/'ready').exists():
                cpid,cstart,_,csid=map(int,(d/'ready').read_text().split())
                self._kill_verified_pid(cpid,cstart,sid=csid)
            for p in actual:
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
        self.addCleanup(cleanup)
        def spawn(cmd,*a,**k):
            if not k.get('start_new_session'):return real_popen(cmd,*a,**k)
            k=dict(k);k.pop('preexec_fn',None)
            p=real_popen([PY,'-c',code,'join',str(d)],*a,**k)
            actual.append(p);return p
        def fake_run(tr,argv,*a):
            # Wait for the setpgid child to report ready and the leader to exit, then reap the leader via tr.poll().
            self.assertTrue(self._wait_until((d/'ready').exists,4.0))
            self.assertTrue(self._wait_until(lambda:(tr.poll(),tr.root_reaped)[1],4.0),'leader was not reaped')
            self.assertTrue(tr.root_reaped)
        def spy_kill(pid,sig):
            if actual and pid==actual[-1].pid:signalled_root.append(('kill',pid,int(sig)))
            return real_kill(pid,sig)
        def spy_killpg(pg,sig):
            if actual and pg==actual[-1].pid:signalled_root.append(('killpg',pg,int(sig)))
            return real_killpg(pg,sig)
        with patch.object(snap,'_child_subreaper',return_value=False),\
             patch.object(snap.subprocess,'Popen',side_effect=spawn),\
             patch.object(snap._Trace,'begin',lambda tr,argv:None),\
             patch.object(snap._Trace,'run',fake_run),\
             patch.object(snap.os,'kill',side_effect=spy_kill),\
             patch.object(snap.os,'killpg',side_effect=spy_killpg),\
             patch.object(snap,'_ptrace',side_effect=AssertionError('unexpected ptrace')):
            snap.observe_snapshot(c,stand.environ,task='fl68f2',user_home=str(stand.home),probes={'claude':[['--version']]})
        self.assertEqual(len(actual),1)
        rec=self._atomic_ints(d/'ready')
        self.assertEqual(rec[3],actual[0].pid,'child must share session with reaped root')
        (d/'return-to-group').touch(exist_ok=True);(d/'challenge').touch()
        self.assertTrue(self._wait_until(lambda:self._ended(rec[0],rec[1]),4.0))
        self.assertFalse((d/'answer').exists(),'R-209: session member survived observe_snapshot after root was reaped')
        self.assertEqual(signalled_root,[],f'reaped root must never be signalled again: {signalled_root}')
        self.assertEqual(self.staging_children(),[])
    def test_flake68_fix2_r253_run_probe_fails_when_pipe_held_past_reader_grace(self):
        # FL68-R-253 (half B): when a setsid child still holds the probe's stdout open past READER_GRACE, run_probe
        # must raise MakeFailed (never silently return OK with possibly truncated output).
        stand=StandIn(self.base/'install');f_ident=self.base/'r253-esc';f_rel=self.base/'r253-rel'
        child_code=(
            f'import os,time\nfrom pathlib import Path\n'
            f'st=Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()\n'
            f'p=Path({str(f_ident)!r});q=p.with_suffix(".tmp");q.write_text(f"{{os.getpid()}} {{int(st[19])}} {{os.getpgrp()}} {{os.getsid(0)}}");q.replace(p)\n'
            f'end=time.monotonic()+15\n'
            f'while not Path({str(f_rel)!r}).exists() and time.monotonic()<end:time.sleep(0.01)\n'
        )
        hook=(
            'a=sys.argv[1:]\n'
            'if a==["--version"]:\n'
            ' import subprocess,time\n'
            f' subprocess.Popen([sys.executable,"-c",{child_code!r}],start_new_session=True)\n'
            f' end=time.monotonic()+5\n'
            f' while not os.path.exists({str(f_ident)!r}) and time.monotonic()<end:time.sleep(0.01)\n'
        )
        stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
        def cleanup():
            f_rel.touch(exist_ok=True)
            if f_ident.exists():
                pid,st,pg,sd=map(int,f_ident.read_text().split())
                if not self._wait_until(lambda:self._ended(pid,st),2.0):
                    self._kill_verified_pid(pid,st,sid=sd,pgid=pg)
                    self._wait_until(lambda:self._ended(pid,st),2.0)
        self.addCleanup(cleanup)
        with patch.object(snap,'READER_GRACE',0.4),patch.object(snap,'PROBE_TIMEOUT',8):
            with self.assertRaises(snap.MakeFailed) as cm:
                snap.make(self.root,stand.environ,task='fl68f2')
        self.assertIn('still open',str(cm.exception))
        self.assertIn('after every process of the probe was reaped',str(cm.exception))
        self.assertEqual(self.staging_children(),[])
    def test_flake68_fix2_r255_eprobe_dir_reason_attached_to_any_exception(self):
        # FL68-R-255 (A5): E-probe directory not-removed reason is attached to ANY in-flight exception (including
        # subprocess.SubprocessError from a failed preexec_fn), in both _observe_once and run_probe.
        stand,res=self.made();c=Path(res['path']);env={**stand.environ,'PATH':'/usr/bin:/bin'}
        real_popen=subprocess.Popen
        for idx,(label,call) in enumerate((
            ('observe_snapshot',lambda:snap.observe_snapshot(c,env,task='fl68f2',user_home=str(stand.home),probes={'claude':[['--version']]})),
            ('probe_copy',lambda:snap.probe_copy(c,'claude',['--version'],env,task='fl68f2')),
        )):
            with self.subTest(label):
                moved=self.base/f'r255-moved-{idx}'
                def boom(*a,**k):
                    if k.get('start_new_session'):
                        os.rename(k['cwd'],moved)
                        raise subprocess.SubprocessError('Exception occurred in preexec_fn.')
                    return real_popen(*a,**k)
                with patch.object(snap,'_child_subreaper',return_value=False),\
                     patch.object(snap.subprocess,'Popen',side_effect=boom):
                    with self.assertRaises(Exception) as cm:call()
                text=str(cm.exception)+' '+str(getattr(cm.exception,'__notes__',[]))
                self.assertIn('Exception occurred in preexec_fn.',text)
                self.assertIn('E-probe directory not removed',text)
                self.assertIn('is gone',text)
    def test_flake68_fix2_r256_window_b_wait_phase_marker_ignores_terminate_group(self):
        # FL68-R-256 (half B): stripping Window B's handshake and skipping the wait phase must make the Window-B test
        # FAIL — terminate_group's _waitid_exited must never satisfy the wait_phase marker.
        C=Flake68ProbeSignalWindows;orig=C.install_stubborn_probe
        case=C('test_flake68_window_b_second_signal_before_terminate_shield_kills_probe_group')
        real_popen=subprocess.Popen;real_wait=snap._waitid_exited
        callers=[]
        def no_handshake(inst,s,pidfile,*,send_sigterm,wait_ready=None):
            return orig(inst,s,pidfile,send_sigterm=send_sigterm)
        def gated_popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):
                end=time.monotonic()+5
                while time.monotonic()<end:
                    # Wait until SIGTERM is pending (A1 mask) or recorded in shield closure (pre-A1) before wait loop runs.
                    if signal.SIGTERM in signal.sigpending():break
                    h=signal.getsignal(signal.SIGTERM)
                    try:
                        import inspect
                        if inspect.getclosurevars(h).nonlocals.get('got'):break
                    except TypeError:pass
                    time.sleep(0.005)
            return p
        def spy_waitid(pid):
            f=sys._getframe(1);names=[]
            while f is not None and len(names)<12:names.append(f.f_code.co_name);f=f.f_back
            callers.append('terminate_group' if 'terminate_group' in names else 'poll_loop')
            return real_wait(pid)
        with patch.object(C,'install_stubborn_probe',no_handshake),\
             patch.object(snap,'_waitid_exited',side_effect=spy_waitid),\
             patch.object(subprocess,'Popen',side_effect=gated_popen):
            res=case.run()
        self.assertNotIn('poll_loop',callers,f'schedule did not skip wait phase: {callers}')
        self.assertEqual(res.errors,[],f'R-256: unexpected error in Window-B check: {res.errors}')
        self.assertFalse(res.wasSuccessful(),'R-256: wait_phase marker was falsely satisfied by terminate_group alone')
        self.assertTrue(any('window-B wait phase never ran' in tb for _,tb in res.failures),
                        f'R-256: expected wait-phase failure, got {res.failures}')
    def test_flake68_fix2_a1_signal_mask_blocked_restored_child_reset_and_single_thread(self):
        # DC-FLAKE68 A1/A6: (a) SigBlk contains TERM/HUP/INT during make, probe_copy and observe_snapshot;
        # (b) caller's mask is restored exactly; (c) spawned probe has SigBlk == 0; (d) non-main thread or
        # active_count() != 1 fails BEFORE creating anything.
        want_bits=(1<<(int(signal.SIGTERM)-1))|(1<<(int(signal.SIGHUP)-1))|(1<<(int(signal.SIGINT)-1))
        caller_mask=self._orig_mask|{signal.SIGUSR1}
        signal.pthread_sigmask(signal.SIG_SETMASK,caller_mask)
        stand=StandIn(self.base/'install')
        child_mask_file=self.base/'child-sigblk'
        hook=(
            'a=sys.argv[1:]\n'
            'if a==["--version"]:\n'
            ' for _l in open("/proc/self/status","rb").read().splitlines():\n'
            f'  if _l.startswith(b"SigBlk:"):open({str(child_mask_file)!r},"w").write(_l.split()[1].decode());break\n'
        )
        stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
        observed_masks:dict[str,int]={}
        real_run_probe=snap.run_probe
        def spy_run_probe(*a,**k):
            observed_masks.setdefault('in_run_probe',self._sigblk_self())
            return real_run_probe(*a,**k)
        with patch.object(snap,'run_probe',side_effect=spy_run_probe):
            r=snap.make(self.root,stand.environ,task='fl68f2')
        c=Path(r['path'])
        self.assertEqual(observed_masks.get('in_run_probe',0)&want_bits,want_bits,'A1: TERM/HUP/INT not blocked during make')
        self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),caller_mask,'A1: caller mask not restored exactly after make')
        self.assertEqual(int(child_mask_file.read_text(),16),0,'A1: spawned probe did not have SigBlk: 0')
        # probe_copy
        observed_masks.clear();child_mask_file.unlink()
        with patch.object(snap,'run_probe',side_effect=spy_run_probe):
            snap.probe_copy(c,'claude',['--version'],{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f2')
        self.assertEqual(observed_masks.get('in_run_probe',0)&want_bits,want_bits,'A1: TERM/HUP/INT not blocked during probe_copy')
        self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),caller_mask,'A1: caller mask not restored exactly after probe_copy')
        self.assertEqual(int(child_mask_file.read_text(),16),0,'A1: probe_copy child did not have SigBlk: 0')
        # observe_snapshot (Window-B stand-in, no ptrace)
        observed_masks.clear();obs_child_mask=self.base/'obs-sigblk'
        real_popen=subprocess.Popen
        def obs_spawn(cmd,*a,**k):
            if k.get('start_new_session'):
                observed_masks['in_observe']=self._sigblk_self()
                # Exercise the real _child_setup mask reset without PTRACE_TRACEME.
                k=dict(k);k.pop('preexec_fn',None)
                if hasattr(snap,'_child_setup'):k['preexec_fn']=snap._child_setup
                code=(
                    'for _l in open("/proc/self/status","rb").read().splitlines():\n'
                    f' if _l.startswith(b"SigBlk:"):open({str(obs_child_mask)!r},"w").write(_l.split()[1].decode());break\n'
                )
                return real_popen([PY,'-c',code],*a,**k)
            return real_popen(cmd,*a,**k)
        with patch.object(snap,'_child_subreaper',return_value=False),\
             patch.object(snap.subprocess,'Popen',side_effect=obs_spawn),\
             patch.object(snap._Trace,'begin',lambda tr,argv:None),\
             patch.object(snap._Trace,'run',lambda tr,argv,*a:self.assertTrue(self._wait_until(obs_child_mask.exists,4.0))),\
             patch.object(snap._Trace,'finish',lambda tr:(snap.terminate_group(tr.p,grace=0.2),None)[1]):
            snap.observe_snapshot(c,{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f2',user_home=str(stand.home),probes={'claude':[['--version']]})
        self.assertEqual(observed_masks.get('in_observe',0)&want_bits,want_bits,'A1: TERM/HUP/INT not blocked during observe_snapshot')
        self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),caller_mask,'A1: caller mask not restored exactly after observe_snapshot')
        self.assertEqual(int(obs_child_mask.read_text(),16),0,'A1: observe child did not have SigBlk: 0')
        # Single-thread / main-thread check: must fail BEFORE creating anything.
        mt_root=self.base/'mt-root'
        stop=threading.Event();th=threading.Thread(target=stop.wait,args=(60,),daemon=True);th.start()
        try:
            with self.assertRaises(snap.MakeFailed):snap.make(mt_root,stand.environ,task='fl68f2')
            self.assertFalse(mt_root.exists(),'A1: make created directory despite extra live thread')
            with self.assertRaises(snap.MakeFailed):
                snap.probe_copy(c,'claude',['--version'],{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f2')
            with self.assertRaises(snap.MakeFailed):
                snap.observe_snapshot(c,{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f2',user_home=str(stand.home),probes={'claude':[['--version']]})
        finally:
            stop.set();th.join(5)
        # Off main thread check
        worker_err=[]
        def run_off_main():
            try:snap.make(mt_root,stand.environ,task='fl68f2')
            except BaseException as exc:worker_err.append(exc)
        wt=threading.Thread(target=run_off_main);wt.start();wt.join(5)
        self.assertEqual(len(worker_err),1);self.assertIsInstance(worker_err[0],snap.MakeFailed)
        self.assertFalse(mt_root.exists(),'A1: make created directory when called off main thread')
    def test_flake68_fix2_a1_promptness_in_wait_trace_and_copy_loops(self):
        # DC-FLAKE68 A1/A6: a pending signal ends the wait loop, _Trace.run, and a copy loop promptly within
        # PROBE_POLL + cleanup bound while signals stay blocked throughout.
        want_bits=(1<<(int(signal.SIGTERM)-1))|(1<<(int(signal.SIGHUP)-1))|(1<<(int(signal.SIGINT)-1))
        stand=StandIn(self.base/'install')
        # Add 35 extra files in pi release tree for copy-loop promptness.
        extra_dir=stand.pi_release/'bulk'
        extra_dir.mkdir(parents=True,exist_ok=True)
        for i in range(35):write(extra_dir/f'f{i:02d}.txt',f'payload-{i}\n')
        # Subtest 1: copy loop promptness
        with self.subTest('copy loop promptness'):
            root_cp=self.base/'snaps-copy'
            real_cf=snap.Staging.copy_file;seen=[];after_sig=[];blk_during=[]
            def spy_cf(st,src,rel):
                blk_during.append(self._sigblk_self()&want_bits)
                if len(seen)==2:os.kill(os.getpid(),signal.SIGTERM)
                elif len(seen)>2:after_sig.append(rel)
                seen.append(rel)
                return real_cf(st,src,rel)
            t0=time.monotonic()
            with patch.object(snap.Staging,'copy_file',spy_cf):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(root_cp,stand.environ,task='fl68f2')
            elapsed=time.monotonic()-t0
            self.assertEqual(str(cm.exception),'SIGTERM')
            self.assertTrue(blk_during and all(b==want_bits for b in blk_during),'A1: signals not blocked in copy loop')
            self.assertLessEqual(len(after_sig),1,f'copy loop did not stop promptly after signal: {after_sig}')
            self.assertLess(elapsed,3.0)
            self.assertEqual(sorted(os.listdir(root_cp/'.staging')) if (root_cp/'.staging').exists() else [],[])
        # Subtest 2: wait loop promptness
        with self.subTest('wait loop promptness'):
            c=Path(snap.make(self.root,stand.environ,task='fl68f2')['path'])
            env={**stand.environ,'PATH':'/usr/bin:/bin'};real_popen=subprocess.Popen;sent=[];blk=[]
            def spy_popen(cmd,*a,**k):
                if k.get('start_new_session'):
                    blk.append(self._sigblk_self()&want_bits)
                    return real_popen([PY,'-c','import time;time.sleep(30)  # fl68f2-wait'],*a,**k)
                return real_popen(cmd,*a,**k)
            real_wait=snap._waitid_exited
            def spy_wait(pid):
                if not sent:sent.append(1);os.kill(os.getpid(),signal.SIGTERM)
                return real_wait(pid)
            t0=time.monotonic()
            with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
                 patch.object(snap,'_waitid_exited',side_effect=spy_wait):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.probe_copy(c,'claude',['--version'],env,task='fl68f2')
            elapsed=time.monotonic()-t0
            self.assertEqual(str(cm.exception),'SIGTERM')
            self.assertEqual(blk,[want_bits])
            self.assertLess(elapsed,4.0)
            self.assertEqual(self.staging_children(),[])
        # Subtest 3: _Trace.run promptness (real _Trace.run, stub tracee, no ptrace)
        with self.subTest('_Trace.run promptness'):
            c=Path(snap.make(self.root,stand.environ,task='fl68f2',now='2026-03-01')['path'])
            env={**stand.environ,'PATH':'/usr/bin:/bin'};real_popen=subprocess.Popen;sent=[];blk=[]
            def spy_popen(cmd,*a,**k):
                if k.get('start_new_session'):
                    blk.append(self._sigblk_self()&want_bits)
                    k=dict(k);k.pop('preexec_fn',None)
                    return real_popen([PY,'-c','import time;time.sleep(30)  # fl68f2-trace'],*a,**k)
                return real_popen(cmd,*a,**k)
            def spy_poll(tr,reaping=False):
                if not sent:sent.append(1);os.kill(os.getpid(),signal.SIGTERM)
                return False
            t0=time.monotonic()
            with patch.object(snap,'OBSERVE_TIMEOUT',8),\
                 patch.object(snap,'_child_subreaper',return_value=False),\
                 patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
                 patch.object(snap._Trace,'begin',lambda tr,argv:None),\
                 patch.object(snap._Trace,'poll',spy_poll),\
                 patch.object(snap._Trace,'scan',lambda tr:set()),\
                 patch.object(snap._Trace,'finish',lambda tr:(snap.terminate_group(tr.p,grace=0.2),None)[1]):
                with self.assertRaises(snap.Terminated) as cm:
                    snap.observe_snapshot(c,env,task='fl68f2',user_home=str(stand.home),probes={'claude':[['--version']]})
            elapsed=time.monotonic()-t0
            self.assertEqual(str(cm.exception),'SIGTERM')
            self.assertEqual(blk,[want_bits])
            self.assertLess(elapsed,3.0)
            self.assertEqual(self.staging_children(),[])
    def test_flake68_fix2_a3_two_consecutive_empty_session_scans_required(self):
        # DC-FLAKE68 A3/A6: both pre-reap and post-reap session scans must require TWO consecutive complete empty
        # scans (kills mutant "a session scan that stops at one empty scan").
        self.assertTrue(hasattr(snap,'_scan_session_members'),'A3: _scan_session_members missing')
        stand=StandIn(self.base/'install')
        c=Path(snap.make(self.root,stand.environ,task='fl68f2')['path'])
        env={**stand.environ,'PATH':'/usr/bin:/bin'}
        real_scan=snap._scan_session_members;real_wait=os.waitpid;real_popen=subprocess.Popen
        probes=[];pre_empty=[];post_empty=[];reaped=[False]
        def spy_popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):probes.append(p)
            return p
        def spy_wait(pid,flags):
            rv=real_wait(pid,flags)
            if probes and pid==probes[-1].pid and rv[0]==pid:reaped[0]=True
            return rv
        def spy_scan(sid,exclude_pid=None):
            members,complete=real_scan(sid,exclude_pid=exclude_pid)
            if probes and sid==probes[-1].pid and complete and not members:
                (post_empty if reaped[0] else pre_empty).append(exclude_pid)
            return members,complete
        with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
             patch.object(os,'waitpid',spy_wait),\
             patch.object(snap,'_scan_session_members',side_effect=spy_scan):
            rec,_=snap.probe_copy(c,'claude',['--version'],env,task='fl68f2')
        self.assertEqual(rec['exit_code'],0);self.assertEqual(reaped,[True],'the reap did not go through waitpid')
        self.assertGreaterEqual(len(pre_empty),2,f'A3: pre-reap scan stopped before 2 consecutive empty scans: {pre_empty}')
        self.assertGreaterEqual(len(post_empty),2,f'A3: post-reap scan stopped before 2 consecutive empty scans: {post_empty}')

class Flake68Fix3(Base):
    """DC-FLAKE68 Amendment 3 (C1-C14) reds and locks for round-3 findings (FL68-R-300..R-306, R-350..R-360)."""
    _WORKER=(
        'import ctypes,os,signal,sys,threading,time\n'
        'from pathlib import Path\n'
        'mode=sys.argv[1];d=Path(sys.argv[2])\n'
        'def pub(name,data):\n'
        ' p=d/name;q=d/(name+".tmp");q.write_text(data);q.replace(p)\n'
        'def ident(name):\n'
        ' st=Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()\n'
        ' pub(name,f"{os.getpid()} {int(st[19])} {os.getpgrp()} {os.getsid(0)}")\n'
        'def wait(name,sec):\n'
        ' end=time.monotonic()+sec\n'
        ' while not (d/name).exists() and time.monotonic()<end:time.sleep(0.002)\n'
        ' return (d/name).exists()\n'
        'orig=os.getpgrp();ident("leader")\n'
        'if mode=="auto":\n'
        ' os._exit(0)\n'
        'if mode=="ignore-term":\n'
        ' signal.signal(signal.SIGTERM,signal.SIG_IGN)\n'
        ' ident("ready")\n'
        ' if wait("challenge",12):ident("answer")\n'
        ' os._exit(0)\n'
        'if os.fork():\n'
        ' if not wait("ready",5):os._exit(81)\n'
        ' os._exit(0)\n'
        'for fd in (0,1,2):\n'
        ' try:os.close(fd)\n'
        ' except OSError:pass\n'
        'os.setpgid(0,0)\n'
        'def respond():\n'
        ' if mode=="zthread":\n'
        '  stop=time.monotonic()+4\n'
        '  while Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()[0]!=b"Z":\n'
        '   if time.monotonic()>stop:os._exit(82)\n'
        '   time.sleep(0.002)\n'
        '  pub("tid",str(threading.get_native_id()))\n'
        ' ident("ready")\n'
        ' if wait("challenge",15):ident("answer")\n'
        ' os._exit(0)\n'
        'if mode=="zthread":\n'
        ' th=threading.Thread(target=respond);th.start()\n'
        ' ctypes.CDLL(None).pthread_exit(None)\n'
        'else:respond()\n'
    )
    def setUp(self):
        super().setUp()
        self._orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        self._orig_handlers={s:signal.getsignal(s) for s in (*snap.SHIELDED,signal.SIGCHLD)}
        self.addCleanup(self._restore_signals)
    def _restore_signals(self):
        signal.pthread_sigmask(signal.SIG_BLOCK,snap.SHIELDED)
        while True:
            try:info=signal.sigtimedwait(snap.SHIELDED,0)
            except InterruptedError:continue
            if info is None:break
        for s,h in self._orig_handlers.items():signal.signal(s,h)
        signal.pthread_sigmask(signal.SIG_SETMASK,self._orig_mask)
    def _swapped_handlers(self) -> list[str]:
        return [s.name for s,h in self._orig_handlers.items() if s in snap.SHIELDED and signal.getsignal(s)!=h]
    @staticmethod
    def _sigblk_self() -> int:
        for line in Path('/proc/self/status').read_bytes().splitlines():
            if line.startswith(b'SigBlk:'):return int(line.split()[1],16)
        raise AssertionError('SigBlk missing from /proc/self/status')
    @staticmethod
    def _proc_stat(pid: int) -> tuple[int,int,int,str]|None:
        try:
            f=Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')',1)[1].split()
            return int(f[19]),int(f[2]),int(f[3]),f[0].decode('ascii','replace')
        except (OSError,IndexError,ValueError):
            return None
    @staticmethod
    def _live_session_tasks(sid: int) -> list[tuple[int,int,str]]:
        out=[]
        for n in os.listdir('/proc'):
            if not n.isdigit():continue
            try:tids=os.listdir(f'/proc/{n}/task')
            except OSError:continue
            for t in tids:
                if not t.isdigit():continue
                try:f=Path(f'/proc/{n}/task/{t}/stat').read_bytes().rsplit(b')',1)[1].split()
                except (OSError,IndexError,ValueError):continue
                if int(f[3])==sid and f[0] not in (b'Z',b'X',b'x'):
                    out.append((int(n),int(t),f[0].decode('ascii','replace')))
        return out
    @staticmethod
    def _exc_text(exc: BaseException) -> str:
        parts=[];cur:BaseException|None=exc
        while cur is not None and len(parts)<8:
            parts.append(f'{type(cur).__name__}: {cur}')
            for note in getattr(cur,'__notes__',()):parts.append(str(note))
            cur=cur.__cause__ or cur.__context__
        return ' | '.join(parts)
    def _wait_until(self, cond, limit: float=4.0) -> bool:
        end=time.monotonic()+limit
        while not cond():
            if time.monotonic()>=end:return False
            time.sleep(0.01)
        return True
    def _atomic_ints(self, p: Path, limit: float=4.0) -> list[int]:
        self.assertTrue(self._wait_until(p.exists,limit),f'{p.name} not written')
        return [int(x) for x in p.read_text().split()]
    def _kill_verified_pid(self, pid: int, start: int, sid: int|None=None, pgid: int|None=None) -> None:
        if pid<=1:return
        cur=self._proc_stat(pid)
        if cur is None or cur[0]!=start:return
        if sid is not None and cur[2]!=sid:return
        if pgid is not None and cur[1]!=pgid:return
        try:fd=os.pidfd_open(pid)
        except ProcessLookupError:return
        try:
            again=self._proc_stat(pid)
            if again is not None and again[0]==start:
                with contextlib.suppress(ProcessLookupError):signal.pidfd_send_signal(fd,signal.SIGKILL)
        finally:os.close(fd)
    def _install_worker(self, stand: StandIn) -> None:
        hook=f"a=sys.argv[1:]\nif len(a)==3 and a[0]=='fl68f3':\n sys.argv=[sys.argv[0],*a[1:]]\n exec({self._WORKER!r})\n"
        stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
    def _install_hook(self, stand: StandIn, body: str) -> None:
        hook="a=sys.argv[1:]\nif a[:1]==['fl68f3']:\n"+''.join(' '+l+'\n' for l in body.splitlines())
        stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))

    def test_flake68_fix3_r350_z_main_thread_live_worker_killed_no_injection(self):
        # FL68-R-350 (critical, C1): a same-session setpgid member whose main thread called pthread_exit (stat 'Z')
        # while its worker thread stays alive MUST be killed via verified pidfd with NO fault injection, and leader reaped.
        stand=StandIn(self.base/'install');self._install_worker(stand)
        c=Path(snap.make(self.root,stand.environ,task='fl68f3')['path'])
        d=self.base/'r350';d.mkdir();actual=[];real_popen=subprocess.Popen
        def cleanup():
            (d/'challenge').touch(exist_ok=True)
            if (d/'ready').exists():
                cpid,cstart,_,csid=map(int,(d/'ready').read_text().split())
                self._kill_verified_pid(cpid,cstart,sid=csid)
            for p,st in actual:
                self._kill_verified_pid(p.pid,st,pgid=p.pid)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
        self.addCleanup(cleanup)
        def spy_popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):
                st=self._proc_stat(p.pid);self.assertIsNotNone(st);actual.append((p,st[0]))
            return p
        with patch.object(snap.subprocess,'Popen',side_effect=spy_popen):
            rec,_=snap.probe_copy(c,'claude',['fl68f3','zthread',str(d)],stand.environ,task='fl68f3')
        self.assertEqual(rec['exit_code'],0)
        self.assertEqual(len(actual),1)
        p,lstart=actual[0]
        mrec=self._atomic_ints(d/'ready')
        self.assertEqual(mrec[3],p.pid,'worker must share session with leader')
        self.assertNotEqual(mrec[2],p.pid,'worker left pgid via setpgid(0,0)')
        (d/'challenge').touch()
        time.sleep(0.15)
        self.assertFalse((d/'answer').exists(),'R-350: Z-main-thread worker answered challenge after probe_copy')
        self.assertEqual(self._live_session_tasks(p.pid),[],'R-350: live task remained in session')
        lst=self._proc_stat(p.pid)
        self.assertTrue(lst is None or lst[0]!=lstart,'R-350: leader was left unreaped')
        self.assertIsNotNone(p.returncode)
        self.assertEqual(self.staging_children(),[])

    def test_flake68_fix3_r351_proc_stat_eio_not_treated_as_gone(self):
        # FL68-R-351 (critical, C2, restated by Amendment 4 D1): an error reading one member's /proc/<pid>/stat is
        # 'unknown', NEVER 'gone'. A persistent EIO (injected; the kernel does not produce it) MUST fail naming the pid and
        # EIO, and nothing is signalled unverified; EAGAIN for a while (the kernel can) MUST leave no member that answers.
        stand=StandIn(self.base/'install');self._install_worker(stand)
        c=Path(snap.make(self.root,stand.environ,task='fl68f3')['path'])
        d=self.base/'r351';d.mkdir();actual=[];reads=[];real_popen=subprocess.Popen;real_rb=Path.read_bytes
        def cleanup():
            (d/'challenge').touch(exist_ok=True)
            if (d/'ready').exists():
                cpid,cstart,_,csid=map(int,(d/'ready').read_text().split())
                self._kill_verified_pid(cpid,cstart,sid=csid)
            for p,st in actual:
                self._kill_verified_pid(p.pid,st,pgid=p.pid)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
        self.addCleanup(cleanup)
        def spy_popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):
                st=self._proc_stat(p.pid);self.assertIsNotNone(st);actual.append((p,st[0]))
            return p
        fault=[errno.EIO];signalled=[];real_send=signal.pidfd_send_signal
        def read_bytes(path):
            names=(sys._getframe(1).f_code.co_name,sys._getframe(2).f_code.co_name)
            if path.name=='stat' and (d/'ready').exists() and path.parent.name==(d/'ready').read_text().split()[0] and '_read_proc_stat' in names:
                if fault[0]==errno.EIO or len(reads)<8:reads.append(str(path));raise OSError(fault[0],'r351-stat-eio')
            return real_rb(path)
        def send(fd,sig,*a):
            if sig:signalled.append(Path(f'/proc/self/fdinfo/{fd}').read_text().split('Pid:')[1].split()[0])
            return real_send(fd,sig,*a)
        with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
             patch.object(Path,'read_bytes',read_bytes),\
             patch.object(signal,'pidfd_send_signal',send),\
             patch.object(snap,'GROUP_EMPTY_TIMEOUT',0.4):
            with self.assertRaises(snap.MakeFailed) as cm:
                snap.probe_copy(c,'claude',['fl68f3','setpgid',str(d)],stand.environ,task='fl68f3')
        self.assertGreaterEqual(len(reads),1)
        mrec=self._atomic_ints(d/'ready')
        text=self._exc_text(cm.exception)
        self.assertIn(str(mrec[0]),text,'R-351/C2: unknown pid must be named in failure')
        self.assertTrue('r351-stat-eio' in text or str(errno.EIO) in text or 'Input/output error' in text,text)
        self.assertNotIn(str(mrec[0]),signalled,'D1: a member whose stat cannot be read is never signalled')
        # C5: leader must still be reaped even on not-proved path.
        p,lstart=actual[0]
        lst=self._proc_stat(p.pid)
        self.assertTrue(lst is None or lst[0]!=lstart,'C5: leader must be reaped even on not-proved failure')
        # The kernel-producible case: eight EAGAIN reads, then none. Round 3's assertion: nobody answers after the call.
        cleanup();d=self.base/'r351-eagain';d.mkdir();actual.clear();reads.clear();fault[0]=errno.EAGAIN
        with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
             patch.object(Path,'read_bytes',read_bytes):
            rec,_=snap.probe_copy(c,'claude',['fl68f3','setpgid',str(d)],stand.environ,task='fl68f3')
        self.assertEqual((rec['exit_code'],len(reads)),(0,8))
        self._atomic_ints(d/'ready');(d/'challenge').touch();time.sleep(0.15)
        self.assertFalse((d/'answer').exists(),'R-351: a session member answered a challenge given after probe_copy')

    def test_flake68_fix3_r352_sigchld_ign_refused_and_lost_leader_no_killpg(self):
        # FL68-R-352 (high, C3): (a) SIGCHLD=SIG_IGN refused at entry before creating/spawning anything;
        # (b) simulated LOST leader (ECHILD) sends NO killpg of any kind after LOST, drains via pidfds, and fails naming LOST.
        stand=StandIn(self.base/'install');self._install_worker(stand)
        c=Path(snap.make(self.root,stand.environ,task='fl68f3')['path'])
        with self.subTest('SIGCHLD=SIG_IGN refused at entry'):
            mt_root=self.base/'sigchld-root';spawned=[]
            real_popen=subprocess.Popen
            def no_spawn(*a,**k):spawned.append(a);return real_popen(*a,**k)
            old_chld=signal.signal(signal.SIGCHLD,signal.SIG_IGN)
            try:
                with patch.object(snap.subprocess,'Popen',side_effect=no_spawn):
                    with self.assertRaises(snap.MakeFailed) as cm1:snap.make(mt_root,stand.environ,task='fl68f3')
                    with self.assertRaises(snap.MakeFailed) as cm2:
                        snap.probe_copy(c,'claude',['fl68f3','auto',str(self.base)],stand.environ,task='fl68f3')
                    with self.assertRaises(snap.MakeFailed) as cm3:
                        snap.observe_snapshot(c,stand.environ,task='fl68f3',user_home=str(stand.home),probes={'claude':[['--version']]})
            finally:signal.signal(signal.SIGCHLD,old_chld)
            self.assertFalse(mt_root.exists(),'C3: make created directory despite SIGCHLD=SIG_IGN')
            self.assertEqual(spawned,[],'C3: probe spawned despite SIGCHLD=SIG_IGN')
            for cm in (cm1,cm2,cm3):self.assertIn('SIGCHLD',str(cm.exception))
        with self.subTest('simulated LOST leader sends no killpg after LOST and drains via pidfds'):
            d=self.base/'r352-lost';d.mkdir();actual=[];killpg_after_lost=[];lost_at=[];real_popen=subprocess.Popen
            real_killpg=os.killpg;real_waitid=os.waitid
            def cleanup():
                (d/'challenge').touch(exist_ok=True)
                if (d/'ready').exists():
                    cpid,cstart,_,csid=map(int,(d/'ready').read_text().split())
                    self._kill_verified_pid(cpid,cstart,sid=csid)
                for p,st in actual:
                    self._kill_verified_pid(p.pid,st,pgid=p.pid)
                    with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                    for f in (p.stdout,p.stderr):
                        if f:f.close()
            self.addCleanup(cleanup)
            def spy_popen(*a,**k):
                p=real_popen(*a,**k)
                if k.get('start_new_session'):
                    st=self._proc_stat(p.pid);self.assertIsNotNone(st);actual.append((p,st[0]))
                return p
            def lost_waitid(idtype,pid,opts):
                res=real_waitid(idtype,pid,opts)
                if actual and pid==actual[-1][0].pid and res is not None:
                    # Simulate kernel SA_NOCLDWAIT auto-reap: reap the exited leader outside tool and raise ECHILD.
                    if not lost_at:
                        with contextlib.suppress(ChildProcessError):os.waitpid(pid,os.WNOHANG)
                        lost_at.append(pid)
                    raise ChildProcessError(errno.ECHILD,'simulated SA_NOCLDWAIT auto-reap')
                return res
            def spy_killpg(pg,sig):
                if lost_at and pg==lost_at[0]:
                    killpg_after_lost.append((pg,int(sig)))
                    if sig:raise ProcessLookupError()
                return real_killpg(pg,sig)
            with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
                 patch.object(os,'waitid',side_effect=lost_waitid),\
                 patch.object(os,'killpg',side_effect=spy_killpg):
                with self.assertRaises(snap.MakeFailed) as cm:
                    snap.probe_copy(c,'claude',['fl68f3','setpgid',str(d)],stand.environ,task='fl68f3')
            self.assertTrue(lost_at,'LOST injection did not fire')
            self.assertEqual(killpg_after_lost,[],f'R-352/C3: killpg sent after LOST: {killpg_after_lost}')
            mrec=self._atomic_ints(d/'ready')
            (d/'challenge').touch();time.sleep(0.15)
            self.assertFalse((d/'answer').exists(),'C3: session member survived LOST leader drain')
            text=self._exc_text(cm.exception).lower()
            self.assertTrue('lost' in text or 'echild' in text,text)

    def test_flake68_fix3_r353_term_grace_does_not_exhaust_sigkill_retry_window(self):
        # FL68-R-353 (high, C5): a probe ignoring SIGTERM exhausts the TERM grace window; a single transient EAGAIN
        # on the first SIGKILL must still be retried in its own step window and kill the probe.
        stand=StandIn(self.base/'install');self._install_worker(stand)
        c=Path(snap.make(self.root,stand.environ,task='fl68f3')['path'])
        d=self.base/'r353';d.mkdir();actual=[];sent=[];rec=[];real_popen=subprocess.Popen;real_kp=os.killpg
        def cleanup():
            (d/'challenge').touch(exist_ok=True)
            for p,st in actual:
                self._kill_verified_pid(p.pid,st,pgid=p.pid)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
        self.addCleanup(cleanup)
        def spy_popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):
                st=self._proc_stat(p.pid);self.assertIsNotNone(st);actual.append((p,st[0]))
                rec.extend(self._atomic_ints(d/'ready'))
            return p
        def spy_kp(pg,sig):
            if actual and pg==actual[-1][0].pid:
                sent.append(int(sig))
                if sig==signal.SIGKILL and sent.count(int(signal.SIGKILL))==1:
                    raise OSError(errno.EAGAIN,'r353-first-sigkill-eagain')
            return real_kp(pg,sig)
        with patch.object(snap.subprocess,'Popen',side_effect=spy_popen),\
             patch.object(os,'killpg',side_effect=spy_kp),\
             patch.object(snap,'PROBE_TIMEOUT',0.15):
            with self.assertRaises(snap.MakeFailed) as cm:
                snap.probe_copy(c,'claude',['fl68f3','ignore-term',str(d)],stand.environ,task='fl68f3')
        self.assertIn('did not exit within',str(cm.exception))
        self.assertGreaterEqual(sent.count(int(signal.SIGKILL)),2,f'R-353: SIGKILL was not retried: {sent}')
        (d/'challenge').touch();time.sleep(0.15)
        self.assertFalse((d/'answer').exists(),'R-353: leader survived transient SIGKILL EAGAIN and answered challenge')
        self.assertEqual(self._live_session_tasks(actual[0][0].pid),[])
        self.assertEqual(self.staging_children(),[])

    def test_flake68_fix3_r354_identity_refresh_eagain_after_fchmod_and_unlink(self):
        # FL68-R-354 (high, C6): (a) EAGAIN on fstat right after own fchmod retries on held fd and removes staging;
        # (b) EAGAIN on parent fstat right after own unlink + EINTR on next open retries and removes staging;
        # (c) permanent EIO on fstat after own fchmod reports refresh failure (never 'changed after make created it').
        with self.subTest('EAGAIN on fstat after fchmod'):
            stand=StandIn(self.base/'install-a',version_exit=17);root=self.base/'snaps-a'
            real_cs=snap.cleanup_staging;real_chmod=os.fchmod;real_fstat=os.fstat
            in_cs=[];pending=[];hits=[]
            def cs(*a,**k):in_cs.append(1);return real_cs(*a,**k)
            def ch(fd,*a,**k):
                r=real_chmod(fd,*a,**k)
                if in_cs and not hits:pending.append(fd)
                return r
            def fs(fd):
                if pending and fd==pending[0] and not hits:
                    hits.append(fd);raise OSError(errno.EAGAIN,'r354-fstat-after-fchmod')
                return real_fstat(fd)
            with patch.object(snap,'cleanup_staging',cs),patch.object(os,'fchmod',ch),patch.object(os,'fstat',fs):
                with self.assertRaises(snap.MakeFailed) as cm:snap.make(root,stand.environ,task='fl68f3')
            self.assertEqual(len(hits),1)
            self.assertNotIn('changed after make created it',str(cm.exception))
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[])
        with self.subTest('EAGAIN on parent fstat after unlink then EINTR on next open'):
            stand=StandIn(self.base/'install-b',version_exit=17);root=self.base/'snaps-b'
            real_cs=snap.cleanup_staging;real_unlink=os.unlink;real_fstat=os.fstat;real_open=os.open
            actions=[];pending=[]
            def cs(*a,**k):actions.append('cs');return real_cs(*a,**k)
            def ul(*a,**k):
                r=real_unlink(*a,**k)
                if actions==['cs']:actions.append('unlink');pending.append(k['dir_fd'])
                return r
            def fs(fd):
                if pending and fd==pending[0]:
                    pending.clear();actions.append('fstat-eagain');raise OSError(errno.EAGAIN,'r354-fstat-after-unlink')
                return real_fstat(fd)
            def op(*a,**k):
                if actions and actions[-1]=='fstat-eagain':
                    actions.append('open-eintr');raise OSError(errno.EINTR,'r354-next-open')
                return real_open(*a,**k)
            with patch.object(snap,'cleanup_staging',cs),patch.object(os,'unlink',ul),patch.object(os,'fstat',fs),patch.object(os,'open',op):
                with self.assertRaises(snap.MakeFailed) as cm:snap.make(root,stand.environ,task='fl68f3')
            self.assertEqual(len(actions),4,actions)
            self.assertNotIn('changed after make created it',str(cm.exception))
            self.assertEqual(sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else [],[])
        with self.subTest('permanent EIO on fstat after fchmod reports refresh failure, not outside change'):
            stand=StandIn(self.base/'install-c',version_exit=17);root=self.base/'snaps-c'
            real_cs=snap.cleanup_staging;real_chmod=os.fchmod;real_fstat=os.fstat
            in_cs=[];target_fd=[];hits=[]
            def cs(*a,**k):in_cs.append(1);return real_cs(*a,**k)
            def ch(fd,*a,**k):
                r=real_chmod(fd,*a,**k)
                if in_cs and not target_fd:target_fd.append(fd)
                return r
            def fs(fd):
                if target_fd and fd==target_fd[0]:
                    hits.append(fd);raise OSError(errno.EIO,'r354-perm-fstat-eio')
                return real_fstat(fd)
            with patch.object(snap,'cleanup_staging',cs),patch.object(os,'fchmod',ch),patch.object(os,'fstat',fs):
                with self.assertRaises(snap.MakeFailed) as cm:snap.make(root,stand.environ,task='fl68f3')
            self.assertGreaterEqual(len(hits),1)
            text=self._exc_text(cm.exception)
            self.assertIn('r354-perm-fstat-eio',text)
            self.assertNotIn('changed after make created it',text)

    def test_flake68_fix3_r355_trace_finish_permanent_scan_eio_and_subreaper_emfile(self):
        # FL68-R-355 (high, C6): (a) permanent EIO on first trace.finish scan is NEVER cleared by later success;
        # (b) transient EMFILE on subreaper restore retries and succeeds; permanent/exhausted failure is reported.
        stand,res=self.made();c=Path(res['path']);env={**stand.environ,'PATH':'/usr/bin:/bin'}
        real_popen=subprocess.Popen;real_scan=snap._Trace.scan
        for mode in ('scan-eio','subreaper-transient-then-ok','subreaper-emfile-exhausted'):
            with self.subTest(mode):
                scans=[];armed=[];ps=[]
                def start(cmd,*a,**k):
                    if not k.get('start_new_session'):return real_popen(cmd,*a,**k)
                    k=dict(k);k.pop('preexec_fn',None)
                    p=real_popen([PY,'-c','import time;time.sleep(4)'],*a,**k);ps.append(p);return p
                def scan_fn(tr):
                    scans.append(len(scans)+1)
                    if mode=='scan-eio' and len(scans)==1:raise OSError(errno.EIO,'r355-first-scan-eio')
                    return real_scan(tr)
                def sub_fn(on):
                    armed.append(on)
                    if not on:
                        if mode=='subreaper-transient-then-ok' and armed.count(False)==1:
                            raise OSError(errno.EMFILE,'r355-transient-emfile')
                        if mode=='subreaper-emfile-exhausted':
                            raise OSError(errno.EMFILE,'r355-exhausted-emfile')
                    return False
                try:
                    with patch.object(snap,'_child_subreaper',side_effect=sub_fn),\
                         patch.object(snap.subprocess,'Popen',side_effect=start),\
                         patch.object(snap._Trace,'begin',lambda tr,a:None),\
                         patch.object(snap._Trace,'run',lambda tr,a,*rest:None),\
                         patch.object(snap._Trace,'scan',scan_fn),\
                         patch.object(snap,'CLEANUP_RETRY_BOUND',0.15),\
                         patch.object(snap,'_ptrace',side_effect=AssertionError('no tracer')):
                        if mode=='subreaper-transient-then-ok':
                            r=snap.observe_snapshot(c,env,task='fl68f3',user_home=str(stand.home),probes={'claude':[['--version']]})
                            self.assertIn(r['status'],('PASS','FAIL','BLOCKED'))
                            self.assertGreaterEqual(armed.count(False),2,'R-355: transient EMFILE on subreaper restore not retried')
                        else:
                            with self.assertRaises(snap.MakeFailed) as cm:
                                snap.observe_snapshot(c,env,task='fl68f3',user_home=str(stand.home),probes={'claude':[['--version']]})
                            want='r355-first-scan-eio' if mode=='scan-eio' else 'r355-exhausted-emfile'
                            self.assertIn(want,self._exc_text(cm.exception))
                finally:
                    for p in ps:
                        with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                        for f in (p.stdout,p.stderr):
                            if f:f.close()
                self.assertEqual(self.staging_children(),[])

    def test_flake68_fix3_r356_r305_typeerror_inside_trace_poll_not_swallowed(self):
        # FL68-R-356 / R-305 (high, C6): real TypeError inside _Trace.poll during _Trace.run must NOT be swallowed
        # or cause trace.run to re-execute.
        stand,res=self.made();c=Path(res['path']);env={**stand.environ,'PATH':'/usr/bin:/bin'}
        real_popen=subprocess.Popen;real_poll=snap._Trace.poll;ps=[];events=[]
        def start(cmd,*a,**k):
            if not k.get('start_new_session'):return real_popen(cmd,*a,**k)
            k=dict(k);k.pop('preexec_fn',None)
            p=real_popen([PY,'-c','pass'],*a,**k);ps.append(p);return p
        def fail_poll(tr,*a,**k):
            if not k.get('reaping'):
                events.append('non-reaping-poll')
                if len(events)==1:raise TypeError('r356-poll-typeerror')
            return real_poll(tr,*a,**k)
        try:
            with patch.object(snap,'_child_subreaper',return_value=False),\
                 patch.object(snap.subprocess,'Popen',side_effect=start),\
                 patch.object(snap._Trace,'begin',lambda tr,a:None),\
                 patch.object(snap._Trace,'poll',fail_poll),\
                 patch.object(snap,'_ptrace',side_effect=AssertionError('no tracer')):
                with self.assertRaises(TypeError) as cm:
                    snap.observe_snapshot(c,env,task='fl68f3',user_home=str(stand.home),probes={'claude':[['--version']]})
        finally:
            for p in ps:
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
        self.assertIn('r356-poll-typeerror',str(cm.exception))
        self.assertEqual(events,['non-reaping-poll'],'R-356: trace.run re-executed after TypeError')
        self.assertEqual(self.staging_children(),[])

    def test_flake68_fix3_r357_preexec_failure_plus_eprobe_close_eio_keeps_both(self):
        # FL68-R-357 (high, C6/A5): real preexec_fn failure plus EIO on closing E-probe home.fd must keep BOTH
        # reasons in probe_copy and in main(['probe', ...]) JSON output.
        stand,res=self.made();c=Path(res['path']);env={**stand.environ,'PATH':'/usr/bin:/bin'}
        real_popen=subprocess.Popen;real_rm=snap._remove_owned_dir;real_close=os.close
        for via_cli in (False,True):
            with self.subTest(via_cli=via_cli):
                closing=[]
                def spawn(*a,**k):
                    if k.get('start_new_session'):
                        def fail_preexec():raise RuntimeError('r357-preexec-boom')
                        k=dict(k);k['preexec_fn']=fail_preexec
                    return real_popen(*a,**k)
                def rm_home(fd,owned):
                    out=real_rm(fd,owned);closing.append(owned.fd);return out
                def fail_close(fd):
                    real_close(fd)
                    if closing and fd==closing[0]:
                        closing.clear();raise OSError(errno.EIO,'r357-home-close-eio')
                if via_cli:
                    buf=io.StringIO()
                    with patch.object(snap.subprocess,'Popen',side_effect=spawn),\
                         patch.object(snap,'_remove_owned_dir',side_effect=rm_home),\
                         patch.object(os,'close',side_effect=fail_close),\
                         contextlib.redirect_stdout(buf):
                        rc=snap.main(['probe',str(c),'claude','--','--version'])
                    payload=json.loads(buf.getvalue())
                    self.assertEqual(rc,1)
                    self.assertIn('r357-home-close-eio',payload['reason'])
                    self.assertIn('preexec_fn',payload['reason'])
                else:
                    with patch.object(snap.subprocess,'Popen',side_effect=spawn),\
                         patch.object(snap,'_remove_owned_dir',side_effect=rm_home),\
                         patch.object(os,'close',side_effect=fail_close):
                        with self.assertRaises(snap.MakeFailed) as cm:
                            snap.probe_copy(c,'claude',['--version'],env,task='fl68f3')
                    text=self._exc_text(cm.exception)
                    self.assertIn('r357-home-close-eio',text)
                    self.assertIn('preexec_fn',text)
                self.assertEqual(self.staging_children(),[])

    def test_flake68_fix3_r358_deadline_after_one_empty_scan_is_not_proof(self):
        # FL68-R-358 (medium, C4): reaching the deadline after only 1 complete empty scan is NEVER proof;
        # terminate_group MUST raise TimeoutError.
        class Model:
            pid=99999999;returncode=None
            def wait(self,timeout=None):raise AssertionError('Popen.wait is no proof of a reap (DC-FLAKE68 D2)')
        m=Model();calls=[];clock=[0.0]
        def scan(sid,exclude_pid=None):
            calls.append(('scan',exclude_pid));clock[0]+=5.01;return [],True
        def kp(g,sig):
            calls.append(('killpg',int(sig)))
            if sig==0:raise ProcessLookupError()
        with patch.object(snap,'_waitid_exited',return_value=True),\
             patch.object(snap,'_scan_session_members',side_effect=scan),\
             patch.object(os,'killpg',side_effect=kp),\
             patch.object(os,'waitpid',return_value=(m.pid,0)),\
             patch.object(time,'monotonic',side_effect=lambda:clock[0]):
            with self.assertRaises(TimeoutError):
                snap.terminate_group(m)
        # C5: leader must still be reaped even on not-proved path.
        self.assertEqual(m.returncode,0,'C5: leader must be reaped even when pre-reap drain was not proved')

    def test_flake68_fix3_r359_observe_unreaped_root_pre_reap_drain_and_group_bound(self):
        # FL68-R-359 (medium, C7): (a) unreaped root at _Trace.finish runs >= 2 pre-reap session scans before reaping
        # the root and >= 2 post-reap scans after; (b) session drain uses GROUP_EMPTY_TIMEOUT, separate from REAP_TIMEOUT.
        with self.subTest('pre-reap session drain before root reap'):
            class Model:
                pid=99999999;returncode=None
            tr=snap._Trace(Model(),lambda _:None);events=[]
            def wait(pid,flags):events.append('reap');return pid,9
            def scan(sid,exclude_pid=None):events.append('post' if tr.root_reaped else 'pre');return [],True
            def kp(g,sig):
                events.append(('killpg',int(sig)))
                if sig==0:raise ProcessLookupError()
            with patch.object(os,'kill',lambda p,sig:events.append(('kill',int(sig)))),\
                 patch.object(os,'killpg',side_effect=kp),\
                 patch.object(os,'waitpid',side_effect=wait),\
                 patch.object(snap,'_waitid_exited',return_value=True),\
                 patch.object(snap,'_processes',return_value={}),\
                 patch.object(snap,'_scan_session_members',side_effect=scan):
                res=tr.finish()
            self.assertIsNone(res,f'unexpected finish error: {res}; events={events}')
            self.assertIn('reap',events)
            reap_idx=events.index('reap')
            self.assertGreaterEqual(events[:reap_idx].count('pre'),2,f'R-359: expected >=2 pre-reap scans before reap: {events}')
            self.assertGreaterEqual(events[reap_idx+1:].count('post'),2,f'R-359: expected >=2 post-reap scans after reap: {events}')
        with self.subTest('session drain uses GROUP_EMPTY_TIMEOUT not REAP_TIMEOUT'):
            class Model2:
                pid=99999999;returncode=0
            tr2=snap._Trace(Model2(),lambda _:None);tr2.root_reaped=True;tr2.live.clear()
            stuck=[{'pid':99999998,'state':'S','ppid':1,'pgid':99999998,'sid':99999999,'flags':0,'start':123}]
            t0=time.monotonic()
            with patch.object(snap,'GROUP_EMPTY_TIMEOUT',0.15),\
                 patch.object(snap,'REAP_TIMEOUT',10.0),\
                 patch.object(snap,'_processes',return_value={}),\
                 patch.object(snap,'_scan_session_members',return_value=(stuck,True)),\
                 patch.object(snap,'_kill_session_member',return_value=(True,None)):
                res=tr2.finish()
            elapsed=time.monotonic()-t0
            self.assertIsNotNone(res)
            self.assertLess(elapsed,2.5,f'R-359/C7: finish used REAP_TIMEOUT instead of GROUP_EMPTY_TIMEOUT ({elapsed:.2f}s)')

    def test_flake68_fix3_r360_c1_untraced_z_entry_present_in_running_and_signalled(self):
        # FL68-R-360 under C1: a known untraced entry whose leader thread stat shows 'Z' (may still have live worker
        # threads) MUST NOT be skipped by _Trace._running() and MUST still receive verified pidfd SIGKILL while matching
        # start time; a recycled pid (different start time) must NOT be signalled.
        class Model:
            pid=99999999;returncode=0
        tr=snap._Trace(Model(),lambda _:None);tr.root_reaped=True;tr.live.clear()
        tr.untraced[99999998]={'pid':99999998,'ppid':1,'fd':88888888,'start':42,'exes':[],'argv':[]}
        tr.untraced[99999997]={'pid':99999997,'ppid':1,'fd':88888887,'start':99,'exes':[],'argv':[]}
        signals=[]
        def fake_stat(pid):
            if pid==99999998:return {'pid':99999998,'state':'Z','ppid':1,'pgid':99999998,'sid':99999999,'flags':0,'start':42}
            if pid==99999997:return {'pid':99999997,'state':'S','ppid':1,'pgid':99999997,'sid':1,'flags':0,'start':555}
            return None
        with patch.object(snap,'_read_proc_stat',side_effect=fake_stat),\
             patch.object(snap,'_stat',side_effect=lambda p:fake_stat(int(p.split('/')[2])) if '/proc/' in p else None),\
             patch.object(snap,'_processes',return_value={}),\
             patch.object(snap,'_scan_session_members',return_value=([],True)),\
             patch.object(snap,'GROUP_EMPTY_TIMEOUT',0.15),\
             patch.object(signal,'pidfd_send_signal',side_effect=lambda fd,sig:signals.append((fd,int(sig)))):
            self.assertIn(99999998,tr._running(),'C1: Z-main-thread untraced entry must not be skipped as dead')
            self.assertNotIn(99999997,tr._running(),'C1: recycled pid must not be reported running')
            res=tr.finish()
        self.assertIsNotNone(res)
        self.assertIn((88888888,int(signal.SIGKILL)),signals,'C1: Z-main-thread untraced entry must get pidfd SIGKILL')
        self.assertNotIn((88888887,int(signal.SIGKILL)),signals,'C1: recycled pid must never be signalled')

    def test_flake68_fix3_r300_c9_entry_sig_block_race_never_leaks_mask(self):
        # FL68-R-300 (high, C9, P1/P1b): (a) deterministic exception raised by pthread_sigmask(SIG_BLOCK, non_empty)
        # AFTER blocking takes effect MUST restore caller's exact mask; (b) bounded real-signal stress test (2 s).
        with self.subTest('deterministic SIG_BLOCK raise restores caller mask'):
            real_mask=signal.pthread_sigmask;fired=[]
            def race_mask(how,sigs):
                old=real_mask(how,sigs)
                if how==signal.SIG_BLOCK and sigs and not fired:
                    fired.append(1);raise snap.Terminated('SIGTERM')
                return old
            with patch.object(signal,'pthread_sigmask',side_effect=race_mask):
                with self.assertRaises(snap.Terminated):
                    snap.probe_copy(Path('/nonexistent/not-a-snapshot'),'claude',[],{'PATH':'/usr/bin:/bin'})
            self.assertEqual(fired,[1])
            self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),self._orig_mask,
                             'R-300/C9: caller signal mask was left blocked after entry SIG_BLOCK raised')
        with self.subTest('bounded real-signal entry stress'):
            armed=[False];ran=[]
            def h(sig,frame):
                ran.append(signal.Signals(sig).name)
                if armed[0]:armed[0]=False;raise snap.Terminated(signal.Signals(sig).name)
            for s in (signal.SIGTERM,signal.SIGHUP):signal.signal(s,h)
            code=('import os,random,signal,sys,time\np=int(sys.argv[1]);end=time.monotonic()+10\n'
                  'while os.getppid()==p and time.monotonic()<end:\n os.kill(p,signal.SIGTERM);time.sleep(random.uniform(0.00002,0.0004))\n')
            sender=subprocess.Popen([PY,'-c',code,str(os.getpid())])
            def stop_sender():
                if sender.poll() is None:
                    fd=os.pidfd_open(sender.pid)
                    try:
                        with contextlib.suppress(ProcessLookupError):signal.pidfd_send_signal(fd,signal.SIGKILL)
                    finally:os.close(fd)
                sender.wait(timeout=5)
            self.addCleanup(stop_sender)
            bad=[];end=time.monotonic()+2.0;env={'PATH':'/usr/bin:/bin'}
            while time.monotonic()<end and not bad:
                try:
                    armed[0]=True
                    try:snap.probe_copy(Path('/nonexistent/not-a-snapshot'),'claude',[],env)
                    except (snap.Blocked,snap.MakeFailed):pass
                    armed[0]=False
                except snap.Terminated:
                    armed[0]=False
                left=signal.pthread_sigmask(signal.SIG_BLOCK,())^self._orig_mask
                if left:bad.append(sorted(signal.Signals(x).name for x in left))
            stop_sender()
            self.assertEqual(bad,[],f'R-300/C9: real-signal stress leaked blocked signals: {bad}')
            ran.clear();os.kill(os.getpid(),signal.SIGHUP);time.sleep(0.02)
            self.assertIn('SIGHUP',ran,'R-300/P1b: caller no longer receives SIGHUP')

    def test_flake68_fix3_r301_c11_work_failure_ranks_before_cleanup_signal(self):
        # FL68-R-301 (high, C11, P2): work failure (PROBE_TIMEOUT, pipe_held, group_problem) ranks BEFORE a signal
        # recorded later during cleanup; the signal is attached as a note.
        with self.subTest('PROBE_TIMEOUT before SIGTERM during group cleanup'):
            stand=StandIn(self.base/'install-a');ready=self.base/'r301-ready'
            self._install_hook(stand,
                'import signal,time\np=os.getppid()\n'
                'def h(*_):\n os.kill(p,signal.SIGTERM);time.sleep(0.2);os._exit(0)\n'
                f'signal.signal(signal.SIGTERM,h);open({str(ready)!r},"w").close()\ntime.sleep(60)')
            c=Path(snap.make(self.root,stand.environ,task='fl68f3')['path'])
            with patch.object(snap,'PROBE_TIMEOUT',0.4),patch.object(snap.subprocess,'Popen',side_effect=popen_until(ready.exists)):
                with self.assertRaises(snap.MakeFailed) as cm:
                    snap.probe_copy(c,'claude',['fl68f3'],{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f3')
            self.assertTrue(ready.exists())
            text=self._exc_text(cm.exception)
            self.assertIn('did not exit within',text,'R-301/C11: PROBE_TIMEOUT reason lost')
            self.assertIn('SIGTERM',text,'R-301/C11: cleanup signal note lost')
        with self.subTest('pipe_held in run_probe before late SIGTERM'):
            stand=StandIn(self.base/'install-b');f_ident=self.base/'r301-esc';f_rel=self.base/'r301-rel'
            child_code=(
                f'import os,time\nfrom pathlib import Path\n'
                f'st=Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()\n'
                f'p=Path({str(f_ident)!r});q=p.with_suffix(".tmp");q.write_text(f"{{os.getpid()}} {{int(st[19])}} {{os.getpgrp()}} {{os.getsid(0)}}");q.replace(p)\n'
                f'end=time.monotonic()+12\nwhile not Path({str(f_rel)!r}).exists() and time.monotonic()<end:time.sleep(0.01)\n'
            )
            self._install_hook(stand,
                'import subprocess,time\n'
                f'subprocess.Popen([sys.executable,"-c",{child_code!r}],start_new_session=True)\n'
                f'end=time.monotonic()+5\nwhile not os.path.exists({str(f_ident)!r}) and time.monotonic()<end:time.sleep(0.01)\n'
                'os._exit(0)')
            c=Path(snap.make(self.root,stand.environ,task='fl68f3',now='2026-04-01')['path'])
            def cleanup_esc():
                f_rel.touch(exist_ok=True)
                if f_ident.exists():
                    pid,st,pg,sd=map(int,f_ident.read_text().split())
                    self._kill_verified_pid(pid,st,sid=sd,pgid=pg)
            self.addCleanup(cleanup_esc)
            import selectors
            real_sel_cls=selectors.DefaultSelector;sent=[]
            class TermOnCloseSelector(real_sel_cls):
                def close(self):
                    if not sent:sent.append(1);os.kill(os.getpid(),signal.SIGTERM)
                    return super().close()
            with patch.object(snap,'READER_GRACE',0.3),patch.object(snap.selectors,'DefaultSelector',TermOnCloseSelector):
                with self.assertRaises(snap.MakeFailed) as cm:
                    snap.probe_copy(c,'claude',['fl68f3'],{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f3')
            self.assertEqual(sent,[1])
            text=self._exc_text(cm.exception)
            self.assertIn('still open',text,'R-301/C11: pipe_held reason lost to cleanup signal')
            self.assertIn('SIGTERM',text)
        with self.subTest('pipe_held in _observe_once before late SIGTERM'):
            import selectors
            stand,res=self.made();c=Path(res['path']);env={**stand.environ,'PATH':'/usr/bin:/bin'}
            held=[];real_popen=subprocess.Popen;real_sel_cls=selectors.DefaultSelector;sent=[]
            self.addCleanup(lambda:[os.close(fd) for fd in held])
            class TermOnCloseSelectorObs(real_sel_cls):
                def close(self):
                    if not sent:sent.append(1);os.kill(os.getpid(),signal.SIGTERM)
                    return super().close()
            def spawn_no_ptrace(cmd,*a,**k):
                if k.get('start_new_session'):
                    k=dict(k);k.pop('preexec_fn',None)
                    r,w=os.pipe()  # it ends once its stdout is held here: a zombie's fd directory is root's (FLAKE-130)
                    try:
                        p=real_popen([PY,'-c','import os;os.read(0,1)'],*a,**dict(k,stdin=r))
                        held.append(os.open(f'/proc/{p.pid}/fd/1',os.O_WRONLY|os.O_CLOEXEC))
                    finally:os.close(r);os.close(w)
                    return p
                return real_popen(cmd,*a,**k)
            with patch.object(snap,'READER_GRACE',0.3),\
                 patch.object(snap,'_child_subreaper',return_value=False),\
                 patch.object(snap.subprocess,'Popen',side_effect=spawn_no_ptrace),\
                 patch.object(snap._Trace,'begin',lambda tr,a:None),\
                 patch.object(snap._Trace,'run',lambda tr,a,*rest:None),\
                 patch.object(snap.selectors,'DefaultSelector',TermOnCloseSelectorObs):
                with self.assertRaises(snap.MakeFailed) as cm:
                    snap.observe_snapshot(c,env,task='fl68f3',user_home=str(stand.home),probes={'claude':[['--version']]})
            self.assertEqual(sent,[1])
            text=self._exc_text(cm.exception)
            self.assertIn('still open',text,'R-301/C11: observe pipe_held lost to cleanup signal')
            self.assertIn('SIGTERM',text)

    def test_flake68_fix3_r302_c10_ignored_sigint_stays_ignored_in_make_and_cli(self):
        # FL68-R-302 (high, C10, P3/P3b): caller SIGINT=SIG_IGN is NOT blocked, NOT consumed, NOT raised,
        # and background CLI `make &` completes with rc=0.
        with self.subTest('in-process make with SIGINT=SIG_IGN'):
            signal.signal(signal.SIGINT,signal.SIG_IGN)
            stand=StandIn(self.base/'install-a');sent=self.base/'r302-sent';seen_blk=[]
            stand.claude_bin.write_text(stand.claude_bin.read_text().replace(
                'a=sys.argv[1:]\n',
                f'a=sys.argv[1:]\nif a==["--version"]:\n import signal;os.kill(os.getppid(),signal.SIGINT);open({str(sent)!r},"w").close()\n',1))
            real_rp=snap.run_probe
            def spy_rp(*a,**k):seen_blk.append(self._sigblk_self());return real_rp(*a,**k)
            with patch.object(snap,'run_probe',side_effect=spy_rp):
                try:
                    r=snap.make(self.base/'snaps-a',stand.environ,task='fl68f3')
                except KeyboardInterrupt as exc:
                    self.fail(f'R-302/C10: ignored SIGINT raised KeyboardInterrupt: {exc!r}')
            self.assertTrue(sent.exists())
            self.assertEqual(r['status'],'OK')
            int_bit=1<<(int(signal.SIGINT)-1)
            self.assertTrue(seen_blk and all((b&int_bit)==0 for b in seen_blk),f'C10: SIGINT was blocked despite SIG_IGN: {seen_blk}')
        with self.subTest('CLI background job inherits SIGINT=SIG_IGN'):
            stand=StandIn(self.base/'install-b');sent=self.base/'r302-cli-sent'
            stand.claude_bin.write_text(stand.claude_bin.read_text().replace(
                'a=sys.argv[1:]\n',
                f'a=sys.argv[1:]\nif a==["--version"]:\n import signal;os.kill(os.getppid(),signal.SIGINT);open({str(sent)!r},"w").close()\n',1))
            env={k:v for k,v in os.environ.items() if not k.startswith('HOH_')}|stand.environ|{'PYTHONDONTWRITEBYTECODE':'1','PATH':stand.environ['PATH']}
            for k in ('NODE_OPTIONS','LD_PRELOAD'):env.pop(k,None)
            p=subprocess.run(['bash','-c','"$0" "$@" & wait $!; echo rc=$?',PY,str(Path(snap.__file__)),
                              'make','--root',str(self.base/'cli-snaps'),'--task','fl68f3'],
                             capture_output=True,text=True,env=env,timeout=120)
            self.assertTrue(sent.exists())
            self.assertIn('rc=0',p.stdout,f'R-302/P3b: background make failed: stdout={p.stdout[-300:]} stderr={p.stderr[-300:]}')

    def test_flake68_fix3_r303_c12_outcome_fixed_before_unmask_survives_late_signal(self):
        # FL68-R-303 (high, C12, P6/P6a/P6b): outcome is computed BEFORE unmasking; a signal delivered on unmask
        # is attached as a note to a failure outcome, or propagates if the outcome was success.
        def mine(sig,frame):raise snap.Terminated(signal.Signals(sig).name)
        for s in (signal.SIGTERM,signal.SIGHUP):signal.signal(s,mine)
        def inject_after_last_drain(stack,sig):
            real_stw=signal.sigtimedwait;sent=[]
            def stw(*a):
                r=real_stw(*a)
                if r is None and not sent and sys._getframe(2).f_code.co_name=='_finish' and signal.getsignal(signal.SIGTERM) is mine:
                    sent.append(1);os.kill(os.getpid(),sig)
                return r
            stack.enter_context(patch.object(signal,'sigtimedwait',stw))
            return sent
        with self.subTest('P6a: staging cleanup reason survives late SIGHUP on unmask'):
            stand=StandIn(self.base/'install-a')
            def body(staging,*a,**k):
                staging.created_unknown.add('planted');raise snap.MakeFailed('r303-probe-fail')
            with contextlib.ExitStack() as st:
                st.enter_context(patch.object(snap,'_make_in',side_effect=body))
                sent=inject_after_last_drain(st,signal.SIGHUP)
                with self.assertRaises(snap.MakeFailed) as cm:
                    snap.make(self.base/'snaps-a',stand.environ,task='fl68f3')
            self.assertEqual(sent,[1])
            text=self._exc_text(cm.exception)
            self.assertIn('staging cleanup stopped',text,'R-303/C12: staging cleanup reason lost to late SIGHUP')
            self.assertIn('SIGHUP',text)
        with self.subTest('P6b: first recorded SIGTERM survives late SIGHUP on unmask'):
            stand=StandIn(self.base/'install-b')
            def body(*a,**k):os.kill(os.getpid(),signal.SIGTERM);snap._check_interrupted()
            with contextlib.ExitStack() as st:
                st.enter_context(patch.object(snap,'_make_in',side_effect=body))
                sent=inject_after_last_drain(st,signal.SIGHUP)
                with self.assertRaises(snap.Terminated) as cm:
                    snap.make(self.base/'snaps-b',stand.environ,task='fl68f3')
            self.assertEqual(sent,[1])
            self.assertTrue(str(cm.exception).startswith('SIGTERM'),f'R-303/C12: SIGTERM replaced by late SIGHUP: {cm.exception}')
            self.assertIn('SIGHUP',self._exc_text(cm.exception))
        with self.subTest('success outcome propagates late SIGHUP on unmask'):
            with contextlib.ExitStack() as st:
                sent=inject_after_last_drain(st,signal.SIGHUP)
                with self.assertRaises(snap.Terminated) as cm:
                    with snap._masked_entry():pass
            self.assertEqual(sent,[1])
            self.assertEqual(str(cm.exception),'SIGHUP')
        with self.subTest('bounded real-signal exit stress (P6)'):
            armed=[False]
            def h(sig,frame):
                if armed[0]:armed[0]=False;raise snap.Terminated(signal.Signals(sig).name)
            for s in (signal.SIGTERM,signal.SIGHUP):signal.signal(s,h)
            code=('import os,random,signal,sys,time\np=int(sys.argv[1]);end=time.monotonic()+10\n'
                  'while os.getppid()==p and time.monotonic()<end:\n os.kill(p,signal.SIGHUP);time.sleep(random.uniform(0.00002,0.0004))\n')
            sender=subprocess.Popen([PY,'-c',code,str(os.getpid())])
            def stop_sender():
                if sender.poll() is None:
                    fd=os.pidfd_open(sender.pid)
                    try:
                        with contextlib.suppress(ProcessLookupError):signal.pidfd_send_signal(fd,signal.SIGKILL)
                    finally:os.close(fd)
                sender.wait(timeout=5)
            self.addCleanup(stop_sender)
            bad=[];end=time.monotonic()+2.0
            while time.monotonic()<end and not bad:
                first=None
                try:
                    armed[0]=True
                    with snap._masked_entry() as sess:
                        os.kill(os.getpid(),signal.SIGTERM);sess.poll();first=sess.signals[0].name
                        sess.record_cleanup('E-probe directory not removed: r303-injected')
                    armed[0]=False
                except snap.Terminated as e:
                    armed[0]=False
                    if first is not None and (not str(e).startswith(first) or 'r303-injected' not in str(e)):
                        bad.append((first,self._exc_text(e)))
                armed[0]=False
                signal.pthread_sigmask(signal.SIG_SETMASK,self._orig_mask)
            stop_sender()
            self.assertEqual(bad,[],f'R-303/C12: late signal replaced first signal or cleanup reason: {bad}')

    def test_flake68_fix3_r304_c13_mkdtemp_and_ctime_probe_register_unknown_on_emfile(self):
        # FL68-R-304 (medium, C13, P4a-e): _mkdtemp_at (staging and E-probe, open and umask EMFILE) and ctime_probe
        # register "created, identity unknown" right after create; cleanup refuses unknown identity and names it.
        import resource
        lim=resource.getrlimit(resource.RLIMIT_NOFILE)
        for idx,(staging,where) in enumerate(((True,'open'),(True,'umask'),(False,'open'),(False,'umask'))):
            with self.subTest(staging=staging,where=where):
                stand=StandIn(self.base/f'install-{idx}');root=self.base/f'snaps-{idx}'
                made=[];done=[];real_mkdir=os.mkdir;real_open=os.open;real_umask=snap._umask
                pat=re.compile(r'^fl68f3-\d+-[a-z0-9_]{8}$' if staging else r'^fl68f3-[a-z0-9_]{8}$')
                def mkdir(name,*a,**k):
                    r=real_mkdir(name,*a,**k)
                    if not made and isinstance(name,str) and pat.match(name) and 'dir_fd' in k:made.append(name)
                    return r
                def low(fn,*a,**k):
                    done.append(1);resource.setrlimit(resource.RLIMIT_NOFILE,(0,lim[1]))
                    try:return fn(*a,**k)
                    finally:resource.setrlimit(resource.RLIMIT_NOFILE,lim)
                def open_(name,*a,**k):
                    if made and not done and where=='open' and name==made[0]:return low(real_open,name,*a,**k)
                    return real_open(name,*a,**k)
                def umask():
                    if made and not done and where=='umask':return low(real_umask)
                    return real_umask()
                with patch.object(os,'mkdir',mkdir),patch.object(os,'open',open_),patch.object(snap,'_umask',umask):
                    with self.assertRaises(Exception) as cm:snap.make(root,stand.environ,task='fl68f3')
                self.assertTrue(made and done)
                left=sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else []
                self.assertIn(made[0],left,'C13: unknown-identity directory must be refused, not silently deleted')
                text=self._exc_text(cm.exception)
                self.assertIn(made[0],text,f'R-304/C13: leftover {made[0]} not named: {text}')
                self.assertTrue('not removed' in text or 'unknown' in text,text)
        with self.subTest('ctime_probe EMFILE on remove_entry open'):
            stand=StandIn(self.base/'install-ctime1');root=self.base/'snaps-ctime1'
            real_open=os.open;done=[]
            def open_ct(name,flags,*a,**k):
                if not done and isinstance(name,str) and '-ctime-' in name and flags==snap.OPEN_ENTRY:
                    done.append(name);resource.setrlimit(resource.RLIMIT_NOFILE,(0,lim[1]))
                    try:return real_open(name,flags,*a,**k)
                    finally:resource.setrlimit(resource.RLIMIT_NOFILE,lim)
                return real_open(name,flags,*a,**k)
            err=None
            with patch.object(os,'open',open_ct):
                try:snap.make(root,stand.environ,task='fl68f3')
                except Exception as e:err=e
            self.assertTrue(done)
            left=sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else []
            if left:
                self.assertIsNotNone(err)
                text=self._exc_text(err)
                self.assertIn(done[0],text);self.assertIn('not removed',text)
        with self.subTest('ctime_probe EIO on fstat after O_CREAT registers unknown'):
            stand=StandIn(self.base/'install-ctime2');root=self.base/'snaps-ctime2'
            real_open=os.open;real_fstat=os.fstat;ct_fd=[];done=[]
            def open_ct2(name,flags,*a,**k):
                fd=real_open(name,flags,*a,**k)
                if not ct_fd and isinstance(name,str) and '-ctime-' in name and (flags&os.O_CREAT):
                    ct_fd.append((fd,name))
                return fd
            def fstat_ct2(fd):
                if ct_fd and fd==ct_fd[0][0] and not done:
                    done.append(ct_fd[0][1]);raise OSError(errno.EIO,'r304-ctime-fstat-eio')
                return real_fstat(fd)
            with patch.object(os,'open',open_ct2),patch.object(os,'fstat',fstat_ct2):
                with self.assertRaises(Exception) as cm:snap.make(root,stand.environ,task='fl68f3')
            self.assertTrue(done)
            left=sorted(os.listdir(root/'.staging')) if (root/'.staging').exists() else []
            self.assertIn(done[0],left)
            text=self._exc_text(cm.exception)
            self.assertIn(done[0],text);self.assertTrue('not removed' in text or 'unknown' in text,text)

    def test_flake68_fix3_r306_c14_real_traceme_git_child_masks_and_multi_signal_exit(self):
        # FL68-R-306 (medium, C10/C14): (a) real _git, run_probe and _traceme (with _LIBC.ptrace stubbed to 0, no
        # real ptrace) across all 4 (SIGINT x SIGHUP) entry dispositions asserting exact SigBlk and SigIgn;
        # (b) 3 signals pending at exit (kills C8); (c) SIGHUP=SIG_IGN and SIGHUP=SIG_DFL drain before restore (kills C4).
        import shutil
        term_bit=1<<(int(signal.SIGTERM)-1);hup_bit=1<<(int(signal.SIGHUP)-1);int_bit=1<<(int(signal.SIGINT)-1)
        git_real=shutil.which('git');self.assertIsNotNone(git_real)
        real_libc=snap._libc()
        class NoPtraceLibc:
            def prctl(self,*a):return real_libc.prctl(*a)
            def ptrace(self,*a):return 0
        for idx,(int_disp,hup_disp) in enumerate((
            (signal.default_int_handler,signal.SIG_DFL),
            (signal.default_int_handler,signal.SIG_IGN),
            (signal.SIG_IGN,signal.SIG_DFL),
            (signal.SIG_IGN,signal.SIG_IGN),
        )):
            int_ign=(int_disp is signal.SIG_IGN)
            with self.subTest(sigint_ign=int_ign,sighup_ign=(hup_disp is signal.SIG_IGN)):
                signal.signal(signal.SIGINT,int_disp);signal.signal(signal.SIGHUP,hup_disp)
                log=self.base/f'c14-children-{idx}';fake=self.base/f'c14-fakebin-{idx}';fake.mkdir()
                rec=lambda who:(
                    'with open("/proc/self/status","rb") as _s:_t=_s.read().decode()\n'
                    f'with open({str(log)!r},"a") as _o:_o.write({who!r}+" "+" ".join(l.replace("\\t","") for l in _t.splitlines() if l.startswith(("SigBlk","SigIgn")))+"\\n")\n'
                )
                write(fake/'git','import os,sys\n'+rec('git')+f'os.execv({git_real!r},[{git_real!r}]+sys.argv[1:])\n',0o755,f'#!{PY}')
                stand=StandIn(self.base/f'c14-install-{idx}')
                stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n','a=sys.argv[1:]\n'+rec('probe'),1))
                root=self.base/f'c14-snaps-{idx}'
                with patch.dict(os.environ,{'PATH':f'{fake}:'+os.environ['PATH']}):
                    # Also exercise real _git directly outside _masked_entry (when SIGHUP=SIG_IGN is NOT replaced
                    # by install_termination_handlers), verifying _child_setup resets SIGHUP to SIG_DFL (kills C3).
                    snap.root_problems(root)
                    r=snap.make(root,stand.environ,task='fl68f3')
                    c=Path(r['path'])
                    env={**stand.environ,'PATH':'/usr/bin:/bin'}
                    snap.probe_copy(c,'claude',['--version'],env,task='fl68f3')
                    # Exercise the REAL _traceme preexec_fn in observe_snapshot with only _LIBC.ptrace stubbed to 0!
                    real_popen=subprocess.Popen
                    def obs_spawn(cmd,*a,**k):
                        if k.get('start_new_session'):
                            # Keep the real preexec_fn (_traceme)! Replace only the argv script so it logs as 'traceme'.
                            code=rec('traceme')
                            return real_popen([PY,'-c',code],*a,**k)
                        return real_popen(cmd,*a,**k)
                    with patch.object(snap,'_LIBC',NoPtraceLibc()),\
                         patch.object(snap,'_libc',return_value=NoPtraceLibc()),\
                         patch.object(snap,'_child_subreaper',return_value=False),\
                         patch.object(snap.subprocess,'Popen',side_effect=obs_spawn),\
                         patch.object(snap._Trace,'begin',lambda tr,argv:None),\
                         patch.object(snap._Trace,'run',lambda tr,argv,*rest:self.assertTrue(
                             self._wait_until(lambda:log.exists() and 'traceme ' in log.read_text(),4.0))),\
                         patch.object(snap._Trace,'finish',lambda tr:(snap.terminate_group(tr.p,grace=0.2),None)[1]):
                        snap.observe_snapshot(c,env,task='fl68f3',user_home=str(stand.home),probes={'claude':[['--version']]})
                lines=sorted(set(log.read_text().splitlines()))
                for who in ('git','probe','traceme'):
                    self.assertTrue(any(l.startswith(who+' ') for l in lines),f'missing {who} in {lines}')
                for l in lines:
                    vals={k:int(v,16) for k,v in re.findall(r'(SigBlk|SigIgn):([0-9a-f]+)',l)}
                    self.assertEqual(vals['SigBlk'],0,f'C14: non-zero SigBlk in {l}')
                    self.assertEqual(vals['SigIgn']&(term_bit|hup_bit),0,f'C10/C14: TERM/HUP ignored in child: {l}')
                    want_int=int_bit if int_ign else 0
                    self.assertEqual(vals['SigIgn']&int_bit,want_int,f'C10/C14: SIGINT SigIgn mismatch in {l}')
        with self.subTest('three signals pending at exit (kills C8)'):
            ran=[]
            def caller_h(sig,frame):ran.append(signal.Signals(sig).name)
            for s in snap.SHIELDED:signal.signal(s,caller_h)
            with self.assertRaises((snap.Terminated,KeyboardInterrupt)) as cm:
                with snap._masked_entry():
                    for s in snap.SHIELDED:os.kill(os.getpid(),s)
            self.assertEqual(ran,[],f'C14/C8: unconsumed signal fired caller handler: {ran}')
            text=self._exc_text(cm.exception)
            for name in ('SIGHUP','SIGINT','SIGTERM'):
                self.assertTrue(name in text or (name=='SIGINT' and isinstance(cm.exception,KeyboardInterrupt)),text)
        with self.subTest('SIGHUP drained before handler restore under SIG_IGN and SIG_DFL (kills C4)'):
            for hup_disp in (signal.SIG_IGN,signal.SIG_DFL):
                signal.signal(signal.SIGINT,signal.default_int_handler)
                signal.signal(signal.SIGHUP,hup_disp)
                with self.assertRaises(snap.Terminated) as cm:
                    with snap._masked_entry():
                        os.kill(os.getpid(),signal.SIGHUP)
                self.assertEqual(str(cm.exception),'SIGHUP')
                self.assertIs(signal.getsignal(signal.SIGHUP),hup_disp)

class Flake68Fix4(Base):
    """DC-FLAKE68 Amendment 4 (D1-D5): the round-4 findings FL68-R-400..R-411, R-450..R-453 and R-455.

    D1 splits the faults. KERNEL: what the kernel can do to a live same-uid process (EINTR, EAGAIN, EMFILE, ECHILD after
    an outside reap, exits in any order): no member may answer once the call has ended. INJECTED: a persistent EIO on a
    /proc stat, the /proc listing or a pidfd call, or a malformed stat: a named failure with every member's pid and the
    errno (or 'listing failed: errno=N'), never success, never a signal to a pid that was not verified, inside the bound;
    a member that survives it is the declared boundary and is ended here by its own verified identity."""
    _FLOCK=(
        'import os,sys,time\n'
        'from pathlib import Path\n'
        'd=Path(sys.argv[1]);n=int(sys.argv[2])\n'
        'def ident(name):\n'
        ' st=Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()\n'
        ' q=d/(name+".tmp");q.write_text(f"{os.getpid()} {int(st[19])} {os.getpgrp()} {os.getsid(0)}");q.replace(d/name)\n'
        'def wait(name,sec):\n'
        ' end=time.monotonic()+sec\n'
        ' while not (d/name).exists() and time.monotonic()<end:time.sleep(0.002)\n'
        ' return (d/name).exists()\n'
        'for i in range(n):\n'
        ' if os.fork()==0:\n'
        '  for fd in (0,1,2):os.close(fd)\n'
        '  os.setpgid(0,0);ident(f"member{i}")\n'
        '  if wait("challenge",20):ident(f"answer{i}")\n'
        '  os._exit(0)\n'
        'ok=all(wait(f"member{i}",8) for i in range(n));ident("leader")\n'
        'os._exit(0 if ok else 81)\n'
    )
    _restore_signals=Flake68Fix3._restore_signals;_swapped_handlers=Flake68Fix3._swapped_handlers
    _proc_stat=staticmethod(Flake68Fix3._proc_stat);_exc_text=staticmethod(Flake68Fix3._exc_text)
    _wait_until=Flake68Fix3._wait_until;_atomic_ints=Flake68Fix3._atomic_ints;_kill_verified_pid=Flake68Fix3._kill_verified_pid
    def setUp(self):
        super().setUp()
        self._orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        self._orig_handlers={s:signal.getsignal(s) for s in (*snap.SHIELDED,signal.SIGCHLD)}
        self.addCleanup(self._restore_signals)
        self._flocked:tuple[StandIn,Path]|None=None
    def _flock_snapshot(self) -> tuple[StandIn,Path]:
        if self._flocked:return self._flocked
        stand=StandIn(self.base/'install')
        hook=f"a=sys.argv[1:]\nif len(a)==3 and a[0]=='fl68f4':\n sys.argv=[sys.argv[0],*a[1:]]\n exec({self._FLOCK!r})\n"
        stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
        self._flocked=stand,Path(snap.make(self.root,stand.environ,task='fl68f4')['path'])
        return self._flocked
    @staticmethod
    def _malformed(raw: bytes, shape: str) -> bytes:
        head,tail=raw.rsplit(b') ',1);v=tail.split()
        if shape=='foreign-prefix-and-sid':v[3]=b'-1';return b'bad) '+b' '.join(v)+b'\n'
        if shape=='foreign-pid':return b'1'+raw
        if shape=='foreign-sid-field':v[3]=b'-7'
        elif shape=='short':v=v[:20]
        return head+b') '+b' '.join(v)+b'\n'
    def _flock(self, entry: str, stand: StandIn, c: Path, tag: str, n: int, fault: str, err: int|None=None, times: int|None=None,
               shape: str|None=None) -> dict:
        """One call of `entry` whose probe has n members of its session in groups of their own; `fault` ('stat', 'list',
        'open', 'send') is injected below the tool's own wrappers once every member is ready, `times` times (None: every
        time). Returns what happened; every member is gone when this returns."""
        d=self.base/f'{entry}-{tag}';d.mkdir();spawned=[];events=[];hits=[];fds={};members={}
        real_popen=subprocess.Popen;rb=Path.read_bytes;ld=os.listdir;po=os.pidfd_open;ps=signal.pidfd_send_signal;kp=os.killpg;kl=os.kill
        def hit() -> bool:
            if not members or (times is not None and len(hits)>=times):return False
            hits.append(1);return True
        def spawn(cmd,*a,**k):
            if not k.get('start_new_session'):return real_popen(cmd,*a,**k)
            if entry=='observe':
                k=dict(k);k.pop('preexec_fn',None);cmd=[PY,'-c',self._FLOCK,str(d),str(n)]
            p=real_popen(cmd,*a,**k);spawned.append((p,self._proc_stat(p.pid)[0]))
            ready={}
            for i in range(n):
                r=self._atomic_ints(d/f'member{i}',8.0);self.assertEqual(r[3],p.pid);self.assertEqual(r[0],r[2]);ready[r[0]]=r[1]
            self._atomic_ints(d/'leader',8.0);members.update(ready);return p
        def read(path):
            parts=path.parts
            if len(parts)==4 and parts[1]=='proc' and parts[3]=='stat' and parts[2].isdigit() and int(parts[2]) in members:
                pid=int(parts[2])
                if fault=='stat' and hit():
                    if shape is None:events.append(('stat-fault',pid));raise OSError(err,os.strerror(err))
                    events.append(('stat-fault',pid));return self._malformed(rb(path),shape)
                raw=rb(path);events.append(('stat',pid));return raw
            return rb(path)
        def listing(path='.'):
            if fault=='list' and str(path)=='/proc' and hit():raise OSError(err,os.strerror(err))
            return ld(path)
        def opening(pid,*a):
            if fault=='open' and pid in members and hit():raise OSError(err,os.strerror(err))
            fd=po(pid,*a);fds[fd]=pid;events.append(('open',pid));return fd
        def sending(fd,sig,*a):
            pid=fds.get(fd)
            if fault=='send' and pid in members and sig and hit():raise OSError(err,os.strerror(err))
            events.append(('send',pid,int(sig)));return ps(fd,sig,*a)
        def unreaped(pid):
            try:os.waitid(os.P_PID,pid,os.WEXITED|os.WNOHANG|os.WNOWAIT);return True
            except ChildProcessError:return False
        def groupkill(pg,sig):
            if spawned and pg==spawned[-1][0].pid:events.append(('killpg',int(sig),unreaped(pg)))
            return kp(pg,sig)
        def numbered(pid,sig):
            if members and pid!=os.getpid():events.append(('kill',pid,int(sig),unreaped(pid)))
            return kl(pid,sig)
        stack=[patch.object(snap.subprocess,'Popen',side_effect=spawn),patch.object(Path,'read_bytes',read),patch.object(os,'listdir',listing),
               patch.object(os,'pidfd_open',opening),patch.object(signal,'pidfd_send_signal',sending),patch.object(os,'killpg',groupkill),
               patch.object(os,'kill',numbered),patch.object(snap,'GROUP_EMPTY_TIMEOUT',0.6),patch.object(snap,'REAP_TIMEOUT',1.0)]
        if entry=='observe':
            stack+=[patch.object(snap,'_child_subreaper',return_value=False),patch.object(snap._Trace,'begin',lambda tr,a:None),
                    patch.object(snap._Trace,'run',lambda tr,a,*rest:None),patch.object(snap,'_ptrace',side_effect=AssertionError('no tracer'))]
        env={**stand.environ,'PATH':'/usr/bin:/bin'};err_out=None
        try:
            with contextlib.ExitStack() as ctx:
                for p in stack:ctx.enter_context(p)
                t0=time.monotonic()
                try:
                    if entry=='observe':
                        snap.observe_snapshot(c,env,task='fl68f4',user_home=str(stand.home),probes={'claude':[['--version']]})
                    else:snap.probe_copy(c,'claude',['fl68f4',str(d),str(n)],env,task='fl68f4')
                except BaseException as e:err_out=e
                elapsed=time.monotonic()-t0
            leader=self._proc_stat(spawned[0][0].pid);leader_left=leader is not None and leader[0]==spawned[0][1]
            (d/'challenge').touch()
            settle=time.monotonic()+0.4
            while time.monotonic()<settle and not any((d/f'answer{i}').exists() for i in range(n)):time.sleep(0.01)
            answers=sorted(i for i in range(n) if (d/f'answer{i}').exists())
        finally:
            (d/'challenge').touch(exist_ok=True)
            for pid,start in members.items():self._kill_verified_pid(pid,start)
            for p,start in spawned:
                self._kill_verified_pid(p.pid,start)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):
                    if f:f.close()
            self.assertTrue(self._wait_until(lambda:all((s:=self._proc_stat(p)) is None or s[0]!=t for p,t in members.items())),'test cleanup')
        return {'exc':err_out,'text':self._exc_text(err_out) if err_out else '','members':members,'events':events,'hits':len(hits),
                'elapsed':elapsed,'answers':answers,'leader_left':leader_left}
    def _assert_only_verified_signals(self, r: dict) -> None:
        """A number is signalled only while its process is an unreaped child; a pidfd only after it was opened on a pid
        whose stat was then read without a fault."""
        seen={}
        for ev in r['events']:
            if ev[0] in ('stat','stat-fault','open'):
                if ev[0]=='open':seen[ev[1]]='open'
                elif seen.get(ev[1]):seen[ev[1]]='read' if ev[0]=='stat' else 'open'
            elif ev[0]=='send' and ev[1] in r['members'] and ev[2]:self.assertEqual(seen.get(ev[1]),'read',f'D1: unverified signal {ev}')
            elif ev[0]=='killpg':self.assertTrue(ev[2] or ev[1]==0,f'D2: group signal to a reaped leader {ev}')
            elif ev[0]=='kill':self.assertTrue(ev[3],f'D2: signal by number to no child of ours {ev}')
    def _assert_named(self, r: dict, err: int|str, pids: list[int]|None) -> None:
        """D1's outcome for a fault the kernel does not produce: every pid beside the errno, or the failed listing."""
        self.assertIsInstance(r['exc'],snap.MakeFailed,r['text'])
        text=str(r['exc']);marks=(f'errno={err}',f'Errno {err}',os.strerror(err)) if isinstance(err,int) else (err,)
        if pids is None:self.assertIn(f'listing failed: errno={err}',text);return
        parts=[s for s in text.split(';') if any(m in s for m in marks)]
        missing=[p for p in pids if not any(re.search(rf'\b{p}\b',s) for s in parts)]
        self.assertEqual(missing,[],f'D1: {len(missing)} of {len(pids)} members are not named with {marks[0]}: {text[:900]}')
    def _d1(self, entry: str, cases: tuple) -> None:
        stand,c=self._flock_snapshot()
        for tag,fault,err,shape in cases:
            with self.subTest(entry=entry,fault=tag):
                r=self._flock(entry,stand,c,tag,12,fault,err,shape=shape)
                self.assertGreaterEqual(r['hits'],2,'the fault was not injected')
                self._assert_named(r,'malformed' if shape else err,None if fault=='list' else sorted(r['members']))
                self._assert_only_verified_signals(r)
                if fault=='stat':self.assertEqual([e for e in r['events'] if e[0]=='send' and e[1] in r['members'] and e[2]],[])
                self.assertFalse(r['leader_left'],'C5: the leader is reaped on every path')
                self.assertLess(r['elapsed'],9.0,'outside the stated bound (2+0.6+2+0.6+2+2 s with these timeouts)')
    def _kernel(self, entry: str, cases: tuple) -> None:
        stand,c=self._flock_snapshot()
        for tag,fault,err,times in cases:
            with self.subTest(entry=entry,fault=tag):
                r=self._flock(entry,stand,c,tag,3,fault,err,times=times)
                self.assertEqual(r['hits'],times);self.assertEqual(r['answers'],[],f'a member answered after the call: {r["text"]}')
                self._assert_only_verified_signals(r);self.assertFalse(r['leader_left'])

    # ---------------------------------------------------------------- D1
    def test_flake68_fix4_r400_probe_injected_faults_name_every_member_and_errno(self):
        # FL68-R-400 (critical, D1): a persistent listing or pidfd fault leaves members the tool cannot end; the failure
        # must name each of the 12 with the errno. fcaf4c070 keeps 5 errors and drops the errno of a persistent EMFILE.
        self._d1('probe',(('list-eio','list',errno.EIO,None),('open-eio','open',errno.EIO,None),('open-emfile','open',errno.EMFILE,None),
                          ('send-eio','send',errno.EIO,None)))
    def test_flake68_fix4_r403_stat_eio_names_every_member_and_kernel_faults_leave_none(self):
        # FL68-R-403 (high, D5): R-351's case, with the no-answer assertion back for what the kernel can produce and D1's
        # named failure for the persistent EIO (fcaf4c070 names 10 of the 12 unknown pids).
        self._d1('probe',(('stat-eio','stat',errno.EIO,None),))
        self._kernel('probe',(('stat-eagain','stat',errno.EAGAIN,7),('list-emfile','list',errno.EMFILE,4),('open-emfile-6','open',errno.EMFILE,6),
                              ('send-eagain','send',errno.EAGAIN,6)))
    def test_flake68_fix4_r451_observe_injected_faults_name_every_member_and_errno(self):
        # FL68-R-451 (high, D1): the same faults under observe_snapshot, members kept in groups of their own.
        self._d1('observe',(('stat-eio','stat',errno.EIO,None),('list-eio','list',errno.EIO,None),('open-eio','open',errno.EIO,None),
                            ('open-emfile','open',errno.EMFILE,None),('send-eio','send',errno.EIO,None)))
    def test_flake68_fix4_r451_observe_kernel_faults_leave_no_member(self):
        self._kernel('observe',(('stat-eagain','stat',errno.EAGAIN,7),('list-emfile','list',errno.EMFILE,4),('open-emfile','open',errno.EMFILE,6),
                                ('send-eagain','send',errno.EAGAIN,6)))
    def test_flake68_fix4_r401_malformed_member_stat_is_unknown_never_gone(self):
        # FL68-R-401 (critical, D4): a malformed stat of a live member was read as another session's, so the call returned
        # success. It is unknown: named, never a vote for an empty scan, never signalled.
        stand,c=self._flock_snapshot()
        for shape in ('foreign-prefix-and-sid','foreign-pid','foreign-sid-field','short'):
            for entry in ('probe','observe'):
                with self.subTest(shape=shape,entry=entry):
                    r=self._flock(entry,stand,c,shape,2,'stat',shape=shape)
                    self._assert_named(r,'malformed',sorted(r['members']));self._assert_only_verified_signals(r)
                    self.assertEqual([e for e in r['events'] if e[0]=='send' and e[1] in r['members'] and e[2]],[])
                    self.assertFalse(r['leader_left'])
    def test_flake68_fix4_r401_stat_parser_table(self):
        # FL68-R-401 (D4): the parser takes the kernel's line for the pid it read, whatever comm holds, and nothing else.
        own=os.getpid();raw=Path('/proc/self/stat').read_bytes();tail=raw[raw.rindex(b')')+2:]
        good=b'%d (x) y) R (\xff'%own+b') '+tail;released=tail.split();released[1:4]=[b'0',b'-1',b'-1']
        def parse(data):
            rb=Path.read_bytes
            with patch.object(Path,'read_bytes',lambda p:data if str(p)==f'/proc/{own}/stat' else rb(p)):return snap._read_proc_stat(own)
        v=tail.split()
        for ok in (raw,good):self.assertEqual((parse(ok)['sid'],parse(ok)['start']),(os.getsid(0),int(v[19])))
        self.assertIsNone(parse(b'%d (x) '%own+b' '.join(released)+b'\n'),'a task released between the open and the read is gone')
        def field(i,x):w=list(v);w[i]=x;return b'%d (x) '%own+b' '.join(w)+b'\n'
        for name,data in (('empty',b''),('no comm',b'%d '%own+tail),('prefix',b'%d (x) '%(own+1)+tail),('no pid',b'bad) '+tail),
                          ('short',b'%d (x) '%own+b' '.join(v[:30])),('state',field(0,b'RR')),('state digit',field(0,b'7')),('ppid',field(1,b'-3')),('pgid',field(2,b'-1')),
                          ('sid',field(3,b'-1')),('sid text',field(3,b'1x')),('sid underscore',field(3,b'1_0')),('start',field(19,b'-5')),
                          ('flags',field(6,b'?'))):
            with self.subTest(name):
                with self.assertRaises(OSError) as cm:parse(data)
                self.assertNotIn(cm.exception.errno,(errno.ENOENT,errno.ESRCH));self.assertIn('malformed',str(cm.exception))

    # ---------------------------------------------------------------- D4: an error seen once is kept
    def test_flake68_fix4_r404_one_permanent_error_then_success_is_kept(self):
        # FL68-R-404 (high): one EIO and then no fault: the member is ended, and the call still fails with the EIO.
        stand,c=self._flock_snapshot()
        for entry in ('probe','observe'):
            for fault in ('stat','list','open','send'):
                with self.subTest(entry=entry,fault=fault):
                    r=self._flock(entry,stand,c,'once-'+fault,1,fault,errno.EIO,times=1)
                    self.assertEqual(r['hits'],1);self.assertEqual(r['answers'],[])
                    self._assert_named(r,errno.EIO,None if fault=='list' else sorted(r['members']))

    # ---------------------------------------------------------------- D2: one root state machine
    def _observe_plain(self, stand: StandIn, c: Path, code: str, patches: list, spawned: list) -> BaseException|None:
        """observe_snapshot with a plain Python child in place of the traced probe (no ptrace)."""
        real_popen=subprocess.Popen
        def spawn(cmd,*a,**k):
            if not k.get('start_new_session'):return real_popen(cmd,*a,**k)
            k=dict(k);k.pop('preexec_fn',None);p=real_popen([PY,'-c',code],*a,**k);spawned.append((p,self._proc_stat(p.pid)[0]));return p
        with contextlib.ExitStack() as ctx:
            for p in [patch.object(snap,'_child_subreaper',return_value=False),patch.object(snap.subprocess,'Popen',side_effect=spawn),
                      patch.object(snap,'_ptrace',side_effect=AssertionError('no tracer')),*patches]:ctx.enter_context(p)
            try:
                snap.observe_snapshot(c,{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f4',user_home=str(stand.home),probes={'claude':[['--version']]})
                return None
            except BaseException as e:return e
    def test_flake68_fix4_r402_observe_root_lost_before_begin_is_never_signalled_by_number(self):
        # FL68-R-402 (critical, D2): the root is reaped outside the tool before its first wait. ECHILD there is LOST at
        # once: no kill or killpg by number (each is caught here before the system call) and a failure that says so.
        stand,res=self.made();c=Path(res['path'])
        for mode in ('begin-ECHILD','poll-ECHILD','external-returncode'):
            with self.subTest(mode):
                spawned=[];events=[];real_wait=os.waitpid
                def root():return spawned[0][0].pid if spawned else None
                def wait(pid,flags):
                    if pid==root() and mode!='external-returncode' and not events:
                        self.assertEqual(real_wait(pid,0)[0],pid);events.append(('outside reap',pid))
                    return real_wait(pid,flags)
                def caught(name):
                    def f(pid,sig):
                        events.append((name,pid,int(sig)));raise ProcessLookupError(errno.ESRCH,'caught before the system call')
                    return f
                def begin(tr,argv):
                    if mode=='external-returncode':tr.p.wait(timeout=5);events.append(('outside wait',tr.p.pid))
                patches=[patch.object(os,'waitpid',wait),patch.object(os,'kill',caught('kill')),patch.object(os,'killpg',caught('killpg'))]
                if mode!='begin-ECHILD':patches.append(patch.object(snap._Trace,'begin',begin))
                if mode=='external-returncode':patches.append(patch.object(snap._Trace,'run',lambda tr,*a:None))
                err=self._observe_plain(stand,c,'pass',patches,spawned)
                for p,_ in spawned:
                    with contextlib.suppress(OSError):p.wait(timeout=5)
                    for f in (p.stdout,p.stderr):f.close()
                self.assertTrue(events);self.assertEqual([e for e in events if e[0] in ('kill','killpg')],[],'signal by number after the root was lost')
                self.assertIsInstance(err,snap.MakeFailed);self.assertIn('lost',str(err));self.assertEqual(self.staging_children(),[])
    def test_flake68_fix4_r405_leader_reaped_outside_before_the_final_wait_is_lost(self):
        # FL68-R-405 (high, D2): CPython's Popen.wait answers 0 when another wait took the child; the tool then took the
        # reap as its own, sent killpg(P, 0) and returned success.
        stand,res=self.made();c=Path(res['path']);real_wait=os.waitpid;real_kp=os.killpg;real_popen=subprocess.Popen;spawned=[];events=[]
        def spawn(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):spawned.append(p)
            return p
        def wait(pid,flags):
            if spawned and pid==spawned[0].pid and not events:
                self.assertEqual(real_wait(pid,0)[0],pid);events.append('outside reap')
            return real_wait(pid,flags)
        def kp(pg,sig):
            if events and spawned and pg==spawned[0].pid:
                events.append(('killpg',int(sig)));raise ProcessLookupError(errno.ESRCH,'caught before the system call')
            return real_kp(pg,sig)
        with patch.object(snap.subprocess,'Popen',side_effect=spawn),patch.object(os,'waitpid',wait),patch.object(os,'killpg',kp):
            with self.assertRaises(snap.MakeFailed) as cm:snap.probe_copy(c,'claude',['--version'],{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f4')
        self.assertEqual(events,['outside reap'],'a signal by number after the leader was reaped outside');self.assertIn('lost',str(cm.exception))
        self.assertEqual(self.staging_children(),[])
    def test_flake68_fix4_d2_a_probe_whose_owner_cannot_be_made_is_still_ended(self):
        # D1/D2: a failure between the start of a probe and the making of its owner left the probe running after the call.
        stand,c=self._flock_snapshot();d=self.base/'no-owner';d.mkdir();spawned=[];planted=[];real_popen=subprocess.Popen;real_owner=snap._ProbeSession
        def spawn(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):
                spawned.append(p)
                for i in range(2):self._atomic_ints(d/f'member{i}',8.0)
            return p
        def owner(*a,**k):
            if not planted:planted.append(1);raise RuntimeError('planted: no owner')
            return real_owner(*a,**k)
        def end():
            (d/'challenge').touch()
            for p in spawned:
                p.wait(timeout=10)
                for f in (p.stdout,p.stderr):f.close()
        self.addCleanup(end)
        with patch.object(snap.subprocess,'Popen',side_effect=spawn),patch.object(snap,'_ProbeSession',side_effect=owner):
            with self.assertRaises(Exception) as cm:snap.probe_copy(c,'claude',['fl68f4',str(d),'2'],{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f4')
        reaped=spawned[0].returncode is not None;(d/'challenge').touch();time.sleep(0.2)
        self.assertIn('planted: no owner',self._exc_text(cm.exception))
        self.assertEqual([i for i in range(2) if (d/f'answer{i}').exists()],[],'a member answered after the call');self.assertTrue(reaped,'the leader is left')
    def test_flake68_fix4_r406_persistent_wait_error_still_reaps_the_leader(self):
        # FL68-R-406 (high, D2): waitpid on the leader keeps failing with EIO: a consuming waitid reaps it, and the error
        # is reported. fcaf4c070 leaves a zombie.
        stand,res=self.made();c=Path(res['path']);real_wait=os.waitpid;real_popen=subprocess.Popen
        for entry in ('probe','observe'):
            with self.subTest(entry):
                spawned=[];hits=[]
                def spawn(*a,**k):
                    p=real_popen(*a,**k)
                    if k.get('start_new_session'):spawned.append((p,self._proc_stat(p.pid)[0]))
                    return p
                def wait(pid,flags):
                    if spawned and pid==spawned[0][0].pid:hits.append(pid);raise OSError(errno.EIO,'r406-wait-eio')
                    return real_wait(pid,flags)
                if entry=='probe':
                    with patch.object(snap.subprocess,'Popen',side_effect=spawn),patch.object(os,'waitpid',wait):
                        try:snap.probe_copy(c,'claude',['--version'],{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f4');err=None
                        except BaseException as e:err=e
                else:
                    err=self._observe_plain(stand,c,'pass',[patch.object(os,'waitpid',wait),patch.object(snap,'REAP_TIMEOUT',1.0),
                        patch.object(snap._Trace,'begin',lambda tr,a:None),patch.object(snap._Trace,'run',lambda tr,a,*rest:None)],spawned)
                p,start=spawned[0];left=self._proc_stat(p.pid)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=5)
                for f in (p.stdout,p.stderr):f.close()
                self.assertTrue(hits);self.assertTrue(left is None or left[0]!=start,f'R-406: the leader was left unreaped: {left}')
                self.assertIsInstance(err,snap.MakeFailed);self.assertIn('r406-wait-eio',self._exc_text(err));self.assertEqual(self.staging_children(),[])
    def _model(self, rc: int=0):
        class P:
            pid=99999999;returncode=None
            def wait(self,timeout=None):self.returncode=rc;return rc
        return P()
    def test_flake68_fix4_r411_running_observe_root_is_never_a_pre_reap_proof(self):
        # FL68-R-411 (medium, D2): waitid never shows the root's exit, so two empty scans prove nothing about its session:
        # pre_reap_drained stays false, the failure says so, and the root is still reaped.
        p=self._model();tr=snap._Trace(p,lambda _:None);seen=[];clock=[0.0]
        def wait(pid,flags):seen.append((tr.root_state,tr.pre_reap_drained));return pid,9
        def kp(pg,sig):
            if sig==0:raise ProcessLookupError()
        with patch.object(snap,'_scan_session_members',return_value=([],True)),patch.object(snap,'_waitid_exited',return_value=False),\
             patch.object(snap,'_processes',return_value={}),patch.object(os,'killpg',kp),patch.object(os,'kill',lambda *a:None),\
             patch.object(os,'waitpid',wait),patch.object(os,'waitid',return_value=None),patch.object(time,'monotonic',lambda:clock[0]),\
             patch.object(time,'sleep',lambda n:clock.__setitem__(0,clock[0]+max(n,0.001))):
            out=tr.finish()
        self.assertTrue(seen);self.assertNotIn(True,[d for _,d in seen],f'R-411: pre_reap_drained with a running root: {seen[:3]}')
        self.assertIsNotNone(out);self.assertIn('pre-reap',out);self.assertEqual(tr.root_state,snap.LEADER_REAPED)
    def test_flake68_fix4_r410_pinned_untraced_member_gets_the_full_verification(self):
        # FL68-R-410 (medium, D2): a pinned untraced member is signalled like any session member: stat of the pinned pid,
        # signal 0, then SIGKILL; an unreadable stat (D1) or another start time sends nothing.
        for case,want in (('same',[0,9]),('eio',[]),('recycled',[]),('esrch',[0])):
            with self.subTest(case):
                tr=snap._Trace(self._model(),lambda _:None);entry={'pid':99999998,'ppid':1,'state':'S','start':88,'sid':99999999,'pgid':99999998,'flags':0};sent=[];order=[]
                tr.untraced[99999998]={'pid':99999998,'ppid':1,'fd':88888888,'start':88,'exes':[],'argv':[]}
                def stat_of(pid):
                    order.append('stat')
                    if case=='eio':raise OSError(errno.EIO,'r410-stat-eio')
                    return {**entry,'start':99} if case=='recycled' else entry
                def send(fd,sig,*a):
                    order.append(int(sig));sent.append(int(sig))
                    if case=='esrch':raise ProcessLookupError(errno.ESRCH,'gone')
                with patch.object(snap,'_read_proc_stat',stat_of),patch.object(signal,'pidfd_send_signal',send),patch.object(os,'close',lambda fd:None):
                    tr._signal_untraced()
                self.assertEqual(sent,want,f'R-410 {case}: {order}')
                if want:self.assertEqual(order[0],'stat')

    # ---------------------------------------------------------------- D3: one deadline per step, read after the work
    def test_flake68_fix4_r407_second_empty_scan_after_the_deadline_is_no_proof(self):
        # FL68-R-407 (high, D3): the second empty scan ends 0.1 s after the step's deadline.
        for observe in (False,True):
            for late in ('pre','post'):
                with self.subTest(observe=observe,late=late):
                    p=self._model();calls=[];clock=[0.0];tr=snap._Trace(p,lambda _:None)
                    def scan(sid,exclude_pid=None):
                        phase='post' if p.returncode is not None else 'pre'
                        if phase==late and phase in calls:clock[0]+=5.1
                        calls.append(phase);return [],True
                    def kp(pg,sig):
                        if sig==0:raise ProcessLookupError()
                    with patch.object(snap,'_scan_session_members',scan),patch.object(snap,'_waitid_exited',return_value=True),\
                         patch.object(snap,'_processes',return_value={}),patch.object(os,'killpg',kp),patch.object(os,'kill',lambda *a:None),\
                         patch.object(os,'waitpid',return_value=(p.pid,9)),patch.object(time,'monotonic',lambda:clock[0]),patch.object(time,'sleep',lambda n:None):
                        if observe:out=tr.finish()
                        else:
                            try:snap.terminate_group(p);out=None
                            except (TimeoutError,snap.MakeFailed) as e:out=str(e)
                    self.assertIn('not proved' if not observe or late=='pre' else 'tracees left',out or 'accepted as a proof')
    def test_flake68_fix4_r408_probe_clock_starts_at_creation_and_refuses_a_late_success(self):
        # FL68-R-408 (high, D3): PROBE_TIMEOUT 0.10 s, a probe that sleeps 0.20 s, and 0.45 s spent on its first stat.
        stand=StandIn(self.base/'install')
        hook="a=sys.argv[1:]\nif a==['fl68f4']:\n import time\n time.sleep(0.2);print('done');sys.exit(0)\n"
        stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
        c=Path(snap.make(self.root,stand.environ,task='fl68f4')['path']);spawned=[];slow=[];real_popen=subprocess.Popen;read=snap._read_proc_stat
        def spawn(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):spawned.append(p)
            return p
        def stat_of(pid):
            if spawned and pid==spawned[0].pid and not slow:slow.append(pid);time.sleep(0.45)
            return read(pid)
        with patch.object(snap,'PROBE_TIMEOUT',0.10),patch.object(snap.subprocess,'Popen',side_effect=spawn),patch.object(snap,'_read_proc_stat',stat_of):
            with self.assertRaises(snap.MakeFailed) as cm:snap.probe_copy(c,'claude',['fl68f4'],{**stand.environ,'PATH':'/usr/bin:/bin'},task='fl68f4')
        self.assertTrue(slow);self.assertIn('did not exit within',str(cm.exception));self.assertIsNotNone(spawned[0].returncode)
        self.assertEqual(self.staging_children(),[])
    def test_flake68_fix4_r409_term_retry_and_grace_share_one_deadline(self):
        # FL68-R-409 (medium, D3): every step needs almost its whole window; the total stays inside the stated 18 s.
        p=self._model(-9);clock=[0.0];start={};sent=[]
        def busy(name,dt):
            t=start.setdefault(name,clock[0])
            if clock[0]-t<dt:raise OSError(errno.EAGAIN,name)
        def kp(pg,sig):
            busy(f'signal {int(sig)}',1.94)
            if sig==0:raise ProcessLookupError()
            sent.append(int(sig))
        def scan(sid,exclude_pid=None):
            if 9 not in sent:return [],True
            return [],clock[0]-start.setdefault('post' if p.returncode is not None else 'pre',clock[0])>=4.94
        def wait(pid,flags):busy('reap',1.94);return pid,9
        def popen_wait(timeout=None):busy('reap',1.94);p.returncode=-9;return -9
        p.wait=popen_wait
        with patch.object(snap,'_waitid_exited',lambda pid:9 in sent),patch.object(snap,'_scan_session_members',scan),patch.object(os,'waitpid',wait),\
             patch.object(os,'killpg',kp),patch.object(time,'monotonic',lambda:clock[0]),patch.object(time,'sleep',lambda n:clock.__setitem__(0,clock[0]+n)):
            try:snap.terminate_group(p)
            except (TimeoutError,snap.MakeFailed):pass
        self.assertIn(15,sent);self.assertIn(9,sent);self.assertLessEqual(clock[0],18.0,{k:round(v,2) for k,v in start.items()})

    # ---------------------------------------------------------------- D4: the outcome is fixed before the mask is restored
    def _late(self, sigs: tuple, work: Callable[[],None]) -> BaseException:
        """Signals of this process's own sent after the last drain of _finish, before the unmask; the caller's handler
        raises for each, as tools/common.install_termination_handlers' does. What the caller sees is returned."""
        sent=[];live=[True];real=signal.pthread_sigmask
        def handler(sig,frame):
            if live[0]:raise KeyboardInterrupt() if sig==signal.SIGINT else snap.Terminated(signal.Signals(sig).name)
        for s in snap.SHIELDED:signal.signal(s,handler)
        def mask(how,sigset):
            if how==signal.SIG_SETMASK and not sent and snap._ACTIVE_SESSION is None:
                sent.append(1)
                for s in sigs:os.kill(os.getpid(),s)
            return real(how,sigset)
        err=None
        with patch.object(signal,'pthread_sigmask',mask):
            try:
                try:work()
                except BaseException as e:live[0]=False;err=e
            except BaseException as e:live[0]=False;err=err or e
            live[0]=False
        self.assertEqual(sent,[1]);self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK,()),self._orig_mask);self.assertIsNotNone(err);return err
    def test_flake68_fix4_r450_a_second_late_signal_never_replaces_the_outcome(self):
        # FL68-R-450 (high, D4): two signals are pending at the unmask; the second handler ran inside outcome.add_note().
        def failing():
            with snap._masked_entry() as s:s.record_cleanup('staging cleanup stopped: planted reason');raise snap.MakeFailed('planted work failure')
        def signalled():
            with snap._masked_entry() as s:
                os.kill(os.getpid(),signal.SIGTERM);s.poll();s.record_cleanup('staging cleanup stopped: planted reason');snap._check_interrupted()
        hup,term,intr=signal.SIGHUP,signal.SIGTERM,signal.SIGINT
        for sigs,work,want in (((hup,),failing,'planted work failure'),((hup,term),failing,'planted work failure'),((hup,term,intr),failing,'planted work failure'),
                               ((hup,intr),signalled,'planted reason')):
            with self.subTest(signals=[s.name for s in sigs],work=work.__name__):
                err=self._late(sigs,work)
                self.assertIn(want,str(err),f'the fixed outcome was replaced by {err!r}')
                self.assertTrue(any('signal delivered after cleanup' in n for n in err.__notes__),err.__notes__)
        with self.subTest('make, a failed probe'):
            stand=StandIn(self.base/'install',version_exit=17)
            err=self._late((hup,term),lambda:snap.make(self.root,stand.environ,task='fl68f4'));self.assertIn('exited 17',str(err))
    def test_flake68_fix4_r452_close_errors_never_replace_the_failure_in_flight(self):
        # FL68-R-452 (high, D4): while a failure is propagating, every close of the tool releases its fd and then reports
        # EIO. The first failure stays the outcome, with its exit class, and no fd is left open.
        real_close=os.close;stand=StandIn(self.base/'install');ro=lambda probe:(lambda fd,prefix:probe)
        bad={'trials':1,'in_place_equal':1,'recreated_equal':0,'inode_reused':0,'granularity_ns':None}
        def once(real,match):
            hit=[]
            def f(*a,**k):
                if not hit and match(*a,**k):hit.append(1);raise snap.MakeFailed('planted failure')
                return real(*a,**k)
            return f
        def boom(*a,**k):raise snap.MakeFailed('planted failure')
        def called_in(name):return lambda *a,**k:sys._getframe(2).f_code.co_name==name
        cases=(('_prepare_root blocked',snap,'ctime_probe',ro(bad),'cannot tell a recreated inode'),('_prepare_root failed',snap,'ctime_probe',boom,'planted'),
               ('mkdirs',snap,'_check_new_dir',once(snap._check_new_dir,lambda fd,rel,*a:rel=='bin'),'planted'),
               ('symlink',os,'readlink',once(os.readlink,called_in('symlink')),'planted'),
               ('copy_file',snap,'copied_sha256',once(snap.copied_sha256,lambda fd:True),'planted'),
               ('finalize_modes',snap,'_fchmod_checked',once(snap._fchmod_checked,lambda *a,**k:k.get('file') and a[1]!='.'),'planted'),
               ('create_registration',os,'fsync',once(os.fsync,called_in('create_registration')),'planted'),('final verify',snap,'_verify_open',boom,'planted'))
        for i,(label,owner,name,fake,want) in enumerate(cases):
            with self.subTest(label):
                failed=[]
                def close(fd):
                    real_close(fd)
                    if sys.exc_info()[0] is not None and sys._getframe(1).f_globals.get('__name__')==snap.__name__:
                        failed.append(fd);raise OSError(errno.EIO,'r452-close-eio')
                before=set(os.listdir('/proc/self/fd'))
                with patch.object(owner,name,fake),patch.object(os,'close',close):
                    try:snap.make(self.base/f'snaps-{i}',stand.environ,task='fl68f4');err=None
                    except BaseException as e:err=e
                leaked=set(os.listdir('/proc/self/fd'))-before
                self.assertTrue(failed,'no close failed');said=f'{err} '+' '.join(getattr(err,'__notes__',()))
                self.assertIn(want,said,f'the failure in flight was replaced by {err!r}');self.assertIn('r452-close-eio',said)
                self.assertIsInstance(err,snap.Blocked if label.endswith('blocked') else snap.MakeFailed);self.assertEqual(leaked,set(),'fds left open')
    def test_flake68_fix4_r452_a_close_error_of_delete_leaves_its_record_true(self):
        # FL68-R-452, the closes at delete's end: an error there replaced the whole record (REFUSED, 0 deleted) after the
        # snapshot was gone. The record keeps what happened, names the error, and the command still fails.
        _,r=self.made();c=Path(r['path']);real_close=os.close;failed=[];out=io.StringIO()
        def close(fd):
            at=os.readlink(f'/proc/self/fd/{fd}');real_close(fd)
            if not c.exists() and at in (str(self.root),f'{self.root}/.locks/{c.name}.lock'):failed.append(at);raise OSError(errno.EIO,'r452-close-eio')
        with patch.object(os,'close',close),contextlib.redirect_stdout(out):rc=snap.main(['delete','--path',str(c),'--root',str(self.root)])
        rec=json.loads(out.getvalue());self.assertFalse(c.exists())
        self.assertEqual((rec['status'],rec['remaining'],rc),('DELETED',0,1),rec);self.assertGreater(rec['deleted'],0);self.assertIn('r452-close-eio',rec['reason'])
        self.assertEqual(len(failed),2,'an fd was not closed')
    def test_flake68_fix4_r453_refresh_failure_after_our_own_change_is_identity_unknown(self):
        # FL68-R-453 (medium, D4): the fstat after make's own fchmod fails: a transient error is retried on the held fd, a
        # permanent one is 'identity unknown', never 'changed after make created it'.
        for i,(where,err,times) in enumerate((('copy_file',errno.EAGAIN,1),('finalize_modes',errno.EAGAIN,1),('copy_file',errno.EIO,None),('finalize_modes',errno.EIO,1))):
            with self.subTest(where=where,errno=errno.errorcode[err]):
                stand=StandIn(self.base/f'install-{i}');root=self.base/f'snaps-{i}';held=[];hits=[];real_chmod=os.fchmod;real_fstat=os.fstat
                def chmod(fd,mode):
                    r=real_chmod(fd,mode);f=sys._getframe(1);names=[]
                    while f is not None and len(names)<6:names.append(f.f_code.co_name);f=f.f_back
                    if where in names and not held:held.append(fd)
                    return r
                def fstat(fd):
                    if held and fd==held[0] and (times is None or len(hits)<times):hits.append(1);raise OSError(err,'r453-refresh')
                    return real_fstat(fd)
                with patch.object(os,'fchmod',chmod),patch.object(os,'fstat',fstat),patch.object(snap,'STEP_RETRY_BOUND',0.3):
                    try:snap.make(root,stand.environ,task='fl68f4');exc=None
                    except BaseException as e:exc=e
                self.assertTrue(hits);text=self._exc_text(exc) if exc else ''
                self.assertNotIn('changed after make created it',text)
                if err==errno.EAGAIN:
                    self.assertIsNone(exc,text);self.assertEqual(os.listdir(root/'.staging'),[])
                else:
                    self.assertIsInstance(exc,snap.MakeFailed);self.assertIn('identity unknown',str(exc));self.assertIn('r453-refresh',str(exc))
                    for name in os.listdir(root/'.staging'):self.assertIn(name,str(exc))

    # ---------------------------------------------------------------- D5: two orders no test held (FL68-R-455)
    def test_flake68_fix4_r455_group_failure_ranks_before_a_later_signal(self):
        # FL68-R-455 (medium, D5 / C11): the cleanup of the session failed first and the signal came afterwards (real, at
        # the selector's close): the outcome is the failure. Kills half B's mut-m-group.
        import selectors
        stand,res=self.made();c=Path(res['path']);env={**stand.environ,'PATH':'/usr/bin:/bin'};real=selectors.DefaultSelector
        for entry in ('probe','observe'):
            with self.subTest(entry):
                sent=[]
                class Selector(real):
                    def close(self):
                        if not sent:sent.append(1);os.kill(os.getpid(),signal.SIGTERM)
                        return super().close()
                if entry=='probe':
                    term=snap._terminate_probe
                    def failed(owner):term(owner);return 'planted group failure'
                    with patch.object(snap.selectors,'DefaultSelector',Selector),patch.object(snap,'_terminate_probe',failed):
                        with self.assertRaises((snap.MakeFailed,snap.Terminated)) as cm:snap.probe_copy(c,'claude',['--version'],env,task='fl68f4')
                    err=cm.exception
                else:
                    end=snap._end;spawned=[]
                    def failed_end(*a):end(*a);return 'planted group failure'
                    err=self._observe_plain(stand,c,'pass',[patch.object(snap.selectors,'DefaultSelector',Selector),patch.object(snap,'_end',failed_end),
                        patch.object(snap._Trace,'begin',lambda tr,a:None),patch.object(snap._Trace,'run',lambda tr,a,*rest:None)],spawned)
                self.assertEqual(sent,[1]);self.assertIsInstance(err,snap.MakeFailed,'C11: the later signal replaced the group failure')
                self.assertIn('planted group failure',str(err));self.assertIn('SIGTERM',self._exc_text(err))
    def test_flake68_fix4_r455_thread_check_runs_with_the_signals_blocked(self):
        # FL68-R-455 (medium, D5 / C9): threading.active_count takes a lock a raising handler could leave held, so it runs
        # only after the block. Kills half B's mut-m-early.
        # C10: a background job may inherit ignored SIGINT. Keep the caller's
        # mask and require exactly the signals the entry must add.
        inherited=signal.pthread_sigmask(signal.SIG_BLOCK,())
        block={signal.SIGTERM,signal.SIGHUP} if signal.getsignal(signal.SIGINT)==signal.SIG_IGN else set(snap.SHIELDED)
        seen=[];real=threading.active_count
        def count():seen.append(signal.pthread_sigmask(signal.SIG_BLOCK,()));return real()
        with patch.object(snap.threading,'active_count',count):
            with snap._masked_entry():pass
        self.assertEqual(seen,[inherited|block])

class Verify(Base):
    def setUp(self):
        super().setUp();self.s,self.r=self.made();self.c=Path(self.r['path'])
    def edit(self, rel, fn):
        """Open the parent of rel for writing, apply fn, restore the parent's mode."""
        p=self.c/rel;parent=p.parent;mode=stat.S_IMODE(parent.stat().st_mode)
        os.chmod(parent,0o755)
        try:fn(p)
        finally:os.chmod(parent,mode)
    def test_t11s2b_ok_carries_the_registration_hashes(self):
        v=snap.verify(self.c)
        self.assertEqual((v['result'],v['snapshot_id'],v['closure_sha256']),('OK',self.c.name,self.r['closure_sha256']))
        self.assertEqual(v['snapshot_json_sha256'],hashlib.sha256((self.c/'snapshot.json').read_bytes()).hexdigest())
        self.assertEqual(v['snapshot_json_sha256'],self.r['snapshot_json_sha256'])
        self.assertEqual(snap.verify(Path(str(self.c)+'/'))['result'],'OK')
    def test_t11s2b_not_registered(self):
        self.assertEqual(snap.verify(self.root/'snap-20260101-000000000000')['result'],'NOT_REGISTERED')
        link(self.base/'alias',str(self.c))
        self.assertEqual(snap.verify(self.base/'alias')['result'],'NOT_REGISTERED')
        write(self.base/'plain','x');self.assertEqual(snap.verify(self.base/'plain')['result'],'NOT_REGISTERED')
        cases={'missing':lambda p:os.unlink(p),
               'invalid json':lambda p:(os.unlink(p),write(p,'{not json',0o444)),
               'symlink':lambda p:(os.rename(p,p.parent/'real.json'),os.symlink('real.json',p)),
               'fifo':lambda p:(os.unlink(p),os.mkfifo(p,0o444))}
        for name,fn in cases.items():
            with self.subTest(name):
                c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-01-0%d'%(1+list(cases).index(name)))['path'])
                p=c/'snapshot.json';os.chmod(c,0o755);fn(p);os.chmod(c,0o555)
                self.assertEqual(snap.verify(c)['result'],'NOT_REGISTERED',name)
    def reregistered(self, change) -> Callable:
        """An edit that rewrites snapshot.json from the made registration with change(reg) applied."""
        def fn(p):
            reg=json.loads(Path(str(self.c)+'.json-orig').read_text());change(reg);os.unlink(p);write(p,json.dumps(reg),0o444)
        return fn
    def test_t11s2b_modified(self):
        # Each case trips one rule; detail names it (S2B-R-202: the snapshot.json link lives outside the root).
        zero=lambda *keys:lambda reg:reg['agents'][keys[0]].__setitem__(keys[1],'0'*64) if len(keys)==2 else reg['node'].__setitem__('sha256','0'*64)
        cases={
            'entry point missing':('bin/claude',lambda p:os.unlink(p),'missing bin/claude'),
            'link retargeted':('bin/codex',lambda p:(os.unlink(p),os.symlink('../node/bin/node',p)),'changed bin/codex'),
            'bytes changed':('node/bin/node',lambda p:(os.chmod(p,0o755),p.write_text('#!/bin/sh\n'),os.chmod(p,0o555)),'changed node/bin/node'),
            'write bit restored':('node/bin/node',lambda p:os.chmod(p,0o755),'node/bin/node: writable file 0755'),
            'extra entry':('bin/extra',lambda p:write(p,'x',0o444),'extra bin/extra'),
            'snapshot.json writable':('snapshot.json',lambda p:os.chmod(p,0o644),'=snapshot.json is writable (0644)'),
            'snapshot.json hard link outside the root':('snapshot.json',lambda p:os.link(p,self.base/f'sj-outside-{self.c.name}'),'=snapshot.json has 2 links'),
            'agent missing from the registration':('snapshot.json',self.reregistered(lambda reg:reg['agents'].pop('pi')),"the registration names ['claude', 'codex']"),
            'snapshot.json id':('snapshot.json',self.reregistered(lambda reg:reg.__setitem__('snapshot_id','snap-20260101-'+reg['closure_sha256'][:12])),'snapshot_id snap-20260101-'),
            'launcher sha256 differs':('snapshot.json',self.reregistered(zero('codex','launcher_sha256')),'=codex: launcher_sha256 is not the sha256 of bin/codex'),
            'implementation sha256 differs':('snapshot.json',self.reregistered(zero('pi','implementation_sha256')),'=pi: implementation_sha256 is not the sha256 of '),
            'node sha256 differs':('snapshot.json',self.reregistered(zero('node')),'=node: sha256 is not the sha256 of node/bin/node'),
            # S2B-R-455: codex's implementation named as claude's binary, with that binary's hash.
            'implementation outside the agent subtree':('snapshot.json',self.reregistered(lambda reg:reg['agents']['codex'].update(
                implementation_relpath='bin/claude',implementation_sha256=reg['agents']['claude']['implementation_sha256'])),
                '=codex: implementation_relpath bin/claude is not in its subtree (bin/codex, codex)'),
        }
        for i,(name,(rel,fn,want)) in enumerate(cases.items()):
            with self.subTest(name):
                c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-02-%02d'%(i+1))['path'])
                self.c=c;Path(str(c)+'.json-orig').write_text((c/'snapshot.json').read_text())
                self.edit(rel,fn)
                v=snap.verify(c);self.assertEqual(v['result'],'MODIFIED',(name,v))
                if want.startswith('='):self.assertTrue(v['detail'].startswith(want[1:]) and ';' not in v['detail'],(name,v['detail']))
                else:self.assertIn(want,v['detail'],name)
    def test_t11s2b_fix1_a_corrupt_manifest_line_is_not_registered_never_a_traceback(self):
        # S2B-R-106/203: verify NOT_REGISTERED (exit 3), delete REFUSED (exit 1), JSON on stdout, nothing changed.
        run=lambda *a:subprocess.run([PY,str(ROOT/'tools/agent_snapshot.py'),*map(str,a)],capture_output=True,text=True,timeout=60)
        for i,bad in enumerate(('garbage','file','dir x','file a 0444 1 nothex','symlink a b c','dir a 0444 extra')):
            with self.subTest(bad):
                self.c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-05-%02d'%(i+1))['path'])
                Path(str(self.c)+'.json-orig').write_text((self.c/'snapshot.json').read_text())
                self.edit('snapshot.json',self.reregistered(lambda reg:reg['manifest'].append(bad)))
                before=tree_state(self.c)
                v=run('verify',self.c);self.assertEqual(v.returncode,3,v.stderr);self.assertNotIn('Traceback',v.stderr)
                self.assertEqual(json.loads(v.stdout)['result'],'NOT_REGISTERED')
                self.assertIn('manifest',json.loads(v.stdout)['detail'])
                d=run('delete','--path',self.c,'--root',self.root);self.assertEqual(d.returncode,1,d.stderr);self.assertNotIn('Traceback',d.stderr)
                self.assertEqual(json.loads(d.stdout)['status'],'REFUSED');self.assertEqual(tree_state(self.c),before)
    def test_t11s2b_fix2_verify_rechecks_snapshot_json_after_the_scan(self):
        # S2B-R-354: snapshot.json linked outside the root or replaced while the tree is scanned.
        changes={'hard link outside the root':(lambda c:os.link(c/'snapshot.json',self.base/f'sj-{c.name}'),'snapshot.json has 2 links'),
                 'replaced':(lambda c:(os.chmod(c,0o755),os.unlink(c/'snapshot.json'),write(c/'snapshot.json','{}',0o444),os.chmod(c,0o555)),
                             'snapshot.json changed while it was verified')}
        for i,(name,(change,why)) in enumerate(changes.items()):
            with self.subTest(name):
                c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-06-%02d'%(i+1))['path']);real=snap._scan_dir_fd;done=[]
                def scan(fd,*a,**k):
                    if not done:done.append(1);change(c)
                    return real(fd,*a,**k)
                with patch.object(snap,'_scan_dir_fd',side_effect=scan):v=snap.verify(c)
                self.assertEqual(v['result'],'MODIFIED',v);self.assertIn(why,v['detail'])
    # ---- fix round 3
    def scanned_then(self, c: Path, fn):
        """_scan_dir_fd that runs fn(c) once: before the scan (when='before') or right after it returns."""
        real=snap._scan_dir_fd;done=[]
        def scan(fd,*a,**k):
            if not done and fn[0]=='before':done.append(1);fn[1](c)
            out=real(fd,*a,**k)
            if not done and fn[0]=='after':done.append(1);fn[1](c)
            return out
        return patch.object(snap,'_scan_dir_fd',side_effect=scan)
    def test_t11s2b_fix3_verify_rechecks_snapshot_json_against_a_valid_replacement_and_a_ctime_change(self):
        # S2B-R-450 (MB2): a well-formed but different registration swapped in during the scan, and a link made and
        # removed again (only st_ctime changes); the next verify sees the replacement at rest, and the ctime change not.
        def valid_other(c):
            reg=json.loads((c/'snapshot.json').read_text());reg['agents']['pi']['launcher_sha256']='0'*64
            os.chmod(c,0o755);os.unlink(c/'snapshot.json');write(c/'snapshot.json',json.dumps(reg),0o444);os.chmod(c,0o555)
        def link_unlink(c):
            alias=self.base/f'sj-{c.name}';os.link(c/'snapshot.json',alias);os.unlink(alias)
        for i,(name,change,after) in enumerate((('another valid registration',valid_other,'MODIFIED'),('linked and unlinked',link_unlink,'OK'))):
            with self.subTest(name):
                c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-07-%02d'%(i+1))['path'])
                with self.scanned_then(c,('before',change)):v=snap.verify(c)
                self.assertEqual(v['result'],'MODIFIED',v);self.assertIn('snapshot.json changed while it was verified',v['detail'])
                self.assertEqual(snap.verify(c)['result'],after)
    def test_t11s2b_fix3_a_closure_entry_changed_after_the_scan_read_it_is_modified(self):
        # S2B-R-453: OK holds at one instant: every scanned entry's identity is compared once more after the scan.
        def rewrite(c):
            p=c/'node/bin/node';os.chmod(p,0o755);p.write_text('#!/bin/sh\n');os.chmod(p,0o555)
        def chmod_in_place(c):
            os.chmod(c/'codex',0o555)
        for i,(name,change,rel,after) in enumerate((('bytes rewritten',rewrite,'node/bin/node','MODIFIED'),
                                                     ('directory changed in place',chmod_in_place,'codex','OK'))):
            with self.subTest(name):
                c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-08-%02d'%(i+1))['path'])
                with self.scanned_then(c,('after',change)):v=snap.verify(c)
                self.assertEqual(v['result'],'MODIFIED',v);self.assertIn(f'{rel} changed while it was verified',v['detail'])
                self.assertEqual(snap.verify(c)['result'],after)
    # ---- fix round 4
    def test_t11s2b_fix4_the_snapshot_directory_changed_after_the_scan_read_it_is_modified(self):
        # S2B-R-551 (Claude MC19, case C2): C' itself made writable after the scan read it: the post-scan identity check
        # covers '.', so this verify says MODIFIED, not only the next one.
        with self.scanned_then(self.c,('after',lambda c:os.chmod(c,0o755))):v=snap.verify(self.c)
        self.assertEqual(v['result'],'MODIFIED',v);self.assertIn('. changed while it was verified',v['detail'])
        v=snap.verify(self.c);self.assertEqual(v['result'],'MODIFIED');self.assertIn('.: writable directory 0755',v['detail'])
    def test_t11s2b_fix4_an_implementation_in_a_sibling_prefixed_directory_is_outside_the_subtree(self):
        # S2B-R-552 (Claude MC20): a wholly forged tree and registration that name codex's implementation codexx/impl,
        # registered with its right hash: codex's subtree is codex/ and bin/codex, not every path starting "codex".
        c=self.c;reg=json.loads((c/'snapshot.json').read_text());codex=reg['agents']['codex']
        os.chmod(c,0o755);os.unlink(c/'snapshot.json')
        write(c/'codexx/impl',(c/codex['implementation_relpath']).read_text(),0o555);os.chmod(c/'codexx',0o555);os.chmod(c,0o555)
        self.assertEqual(snap.file_sha256(c/'codexx/impl'),codex['implementation_sha256'])
        codex['implementation_relpath']='codexx/impl';reg['manifest']=snap.scan_tree(c).lines
        reg['closure_sha256']=snap.closure_of(reg['manifest']);reg['snapshot_id']=snap._id_for(reg['made_at'],reg['closure_sha256'])
        os.chmod(c,0o755);write(c/'snapshot.json',json.dumps(reg),0o444);os.chmod(c,0o555)
        forged=c.parent/reg['snapshot_id'];os.rename(c,forged)
        v=snap.verify(forged)
        self.assertEqual((v['result'],v['detail']),('MODIFIED','codex: implementation_relpath codexx/impl is not in its subtree (bin/codex, codex)'),v)
    def test_t11s2b_cli_exit_codes(self):
        run=lambda *a:subprocess.run([PY,str(ROOT/'tools/agent_snapshot.py'),*a],capture_output=True,text=True)
        ok=run('verify',str(self.c));self.assertEqual(ok.returncode,0,ok.stderr);self.assertEqual(json.loads(ok.stdout)['result'],'OK')
        self.assertEqual(run('verify',str(self.root/'snap-20260101-000000000000')).returncode,3)
        self.edit('node/bin/node',lambda p:os.chmod(p,0o755))
        self.assertEqual(run('verify',str(self.c)).returncode,1)

class Delete(Base):
    def setUp(self):
        super().setUp();self.s,self.r=self.made();self.c=Path(self.r['path'])
    def refused(self, path, **kw):
        before=tree_state(self.c);r=snap.delete(path,self.root,**kw)
        self.assertEqual(r['status'],'REFUSED',r);self.assertEqual(tree_state(self.c),before)
        return r
    def test_t11s2b_delete_removes_everything_and_keeps_the_root_dirs(self):
        reg=json.loads((self.c/'snapshot.json').read_text());r=snap.delete(self.c,self.root)
        self.assertEqual(r['status'],'DELETED',r);self.assertFalse(os.path.lexists(self.c))
        self.assertEqual(sorted(os.listdir(self.root)),['.locks','.staging'])
        self.assertEqual((r['snapshot_id'],r['path']),(self.c.name,str(self.c)))
        self.assertEqual(r['remaining'],0);self.assertGreater(r['deleted'],10)
        self.assertEqual(r['maker_tool_sha256'],reg['maker']['tool_sha256'])
        self.assertRegex(r['current_tool_sha256'],'^[0-9a-f]{64}$')
    def test_t11s2b_refuses_paths_that_are_not_a_registered_direct_child(self):
        link(self.root.parent/'alias',str(self.c))
        self.assertIn('symlink',self.refused(self.root.parent/'alias')['reason'])
        self.refused(Path(str(self.root.parent/'alias')+'/'))
        other=self.base/'elsewhere';other.mkdir()
        os.chmod(self.c,0o755);os.rename(self.c,other/self.c.name);self.c=other/self.c.name;os.chmod(self.c,0o555)
        self.refused(self.c)
        os.chmod(self.c,0o755);os.rename(self.c,self.root/self.c.name);self.c=self.root/self.c.name;os.chmod(self.c,0o555)
        os.chmod(self.root,0o755)
        bad=self.root/'snap-2026-x';bad.mkdir();self.assertIn('name',snap.delete(bad,self.root)['reason'])
        self.refused(self.root/'.locks')
    def test_t11s2b_refuses_what_this_tool_did_not_register(self):
        p=self.c/'snapshot.json';orig=json.loads(p.read_text())
        for name,data in {'other tool':{**orig,'maker':{'tool':'something/else.py','tool_sha256':'0'*64}},
                          'id differs':{**orig,'snapshot_id':'snap-20260101-'+orig['closure_sha256'][:12]},
                          'closure differs':{**orig,'closure_sha256':'f'*64}}.items():
            with self.subTest(name):
                os.chmod(self.c,0o755);os.chmod(p,0o644);p.write_text(json.dumps(data));os.chmod(p,0o444);os.chmod(self.c,0o555)
                self.refused(self.c)
        os.chmod(self.c,0o755);os.chmod(p,0o644);p.write_text(json.dumps(orig));os.chmod(p,0o444);os.chmod(self.c,0o555)
    def test_t11s2b_refuses_while_a_check_holds_the_use_lock(self):
        lock=self.root/'.locks'/(self.c.name+'.lock');lock.touch()
        fd=os.open(lock,os.O_RDONLY)
        try:
            fcntl.flock(fd,fcntl.LOCK_SH)
            self.assertIn('lock',self.refused(self.c)['reason'])
        finally:os.close(fd)
        self.assertEqual(snap.delete(self.c,self.root)['status'],'DELETED')
    def test_t11s2b_refuses_when_the_prescan_finds_a_difference(self):
        d=self.c/'node/bin';os.chmod(d,0o755);write(d/'stray','x',0o444);os.chmod(d,0o555)
        r=self.refused(self.c);self.assertIn('node/bin/stray',r['reason'])
    def test_t11s2b_a_snapshot_of_an_older_tool_is_deleted(self):
        with patch.object(snap,'tool_sha256',return_value='a'*64):
            c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-03-01')['path'])
        r=snap.delete(c,self.root)
        self.assertEqual((r['status'],r['maker_tool_sha256']),('DELETED','a'*64));self.assertNotEqual(r['current_tool_sha256'],'a'*64)
    def restored_then(self, fn):
        """_unlink_tree that runs fn(<snapshot path>) once, on its top-level call: after delete restored the write bits,
        before its first unlink (DC-S2B-FD (5): the hook between the last check and the next change)."""
        real=snap._unlink_tree;done=[]
        def hooked(fd,*a,**k):
            if not done:done.append(1);fn(self.c)
            return real(fd,*a,**k)
        return patch.object(snap,'_unlink_tree',side_effect=hooked)
    def test_t11s2b_a_new_entry_during_deletion_stops_with_counts_and_keeps_snapshot_json(self):
        def stray(path):
            d=path/'pi';os.chmod(d,0o755);write(d/'stray','x',0o444)
        with self.restored_then(stray):r=snap.delete(self.c,self.root)
        self.assertEqual(r['status'],'PARTIAL',r);self.assertEqual(r['reason'],'unregistered entry pi/stray')
        self.assertTrue((self.c/'snapshot.json').exists());self.assertGreater(r['remaining'],0);self.assertGreater(r['deleted'],0)
        self.assertEqual(stat.S_IMODE((self.c/'pi/stray').stat().st_mode),0o444)  # S2B-R-102 (M4): never chmodded
        self.assertEqual(r['deleted']+r['remaining'],len(json.loads((self.c/'snapshot.json').read_text())['manifest'])+1)
        self.assertNotEqual(snap.verify(self.c)['result'],'OK')
    def test_t11s2b_a_locks_symlink_is_refused_not_a_crash(self):
        os.rmdir(self.root/'.locks');os.symlink(str(self.base),self.root/'.locks')
        self.assertIn('.locks',self.refused(self.c)['reason'])
    # ---- fix round 1
    def test_t11s2b_fix1_an_outside_hard_link_stops_delete_before_any_mode_change(self):
        # S2B-R-200/100 (CASE-01/02): a closure file or snapshot.json shares its inode with a file outside the root.
        for rel,mode,why in (('node/bin/node',0o555,'node/bin/node: 2 hard links'),('snapshot.json',0o444,'snapshot.json has 2 links')):
            with self.subTest(rel):
                alias=self.base/('outside-'+rel.replace('/','-'));os.link(self.c/rel,alias)
                r=self.refused(self.c);self.assertIn(why,r['reason'])
                self.assertEqual((r['deleted'],outside_mode(alias)),(0,(mode,2)))
                os.unlink(alias)
        self.assertEqual(snap.delete(self.c,self.root)['status'],'DELETED')
    def test_t11s2b_fix1_a_writable_snapshot_json_stops_delete(self):
        # S2B-R-100 (CASE-16): verify says MODIFIED, so delete refuses.
        os.chmod(self.c/'snapshot.json',0o644)
        self.assertIn('snapshot.json is writable (0644)',self.refused(self.c)['reason'])
    def test_t11s2b_fix1_no_fchmod_reaches_an_inode_linked_after_the_prescan(self):
        # S2B-R-200/100: a hard link made between the pre-scan and the write restore.
        alias=self.base/'late-alias'
        r=snap.delete(self.c,self.root,on_prescanned=lambda p:os.link(p/'node/bin/node',alias))
        self.assertIn(r['status'],('PARTIAL','REFUSED'),r);self.assertEqual(r['reason'],'node/bin/node: 2 hard links')
        self.assertEqual(outside_mode(alias),(0o555,2));self.assertTrue((self.c/'snapshot.json').is_file())
        self.assertEqual(r['deleted'],0)
    def test_t11s2b_fix1_no_fchmod_reaches_an_entry_replaced_after_the_prescan(self):
        # S2B-R-200/100: identity change between the pre-scan and the write restore.
        def replace(p):
            d=p/'node/bin';os.chmod(d,0o755);os.unlink(d/'node');write(d/'node','other',0o555);os.chmod(d,0o555)
        r=snap.delete(self.c,self.root,on_prescanned=replace)
        self.assertIn(r['status'],('PARTIAL','REFUSED'),r);self.assertEqual(r['reason'],'node/bin/node changed after the pre-scan')
        n=self.c/'node/bin/node';self.assertEqual((stat.S_IMODE(n.stat().st_mode),n.read_text()),(0o555,'other'))
    def test_t11s2b_fix1_snapshot_json_outlives_an_unregistered_entry_that_sorts_after_it(self):
        # S2B-R-102 (M6): snapshot.json is skipped in the bottom-up pass, not just reached last by sort order.
        with self.restored_then(lambda p:write(p/'z-stray','x',0o444)):r=snap.delete(self.c,self.root)
        self.assertEqual((r['status'],r['reason']),('PARTIAL','unregistered entry z-stray'),r)
        self.assertTrue((self.c/'snapshot.json').is_file());self.assertEqual(stat.S_IMODE((self.c/'z-stray').stat().st_mode),0o444)
    def test_t11s2b_fix1_a_trailing_slash_never_follows_a_snapshot_named_link(self):
        # S2B-R-102 (M1): the raw string with its trailing slash, naming a link inside the root.
        os.chmod(self.root,0o755);alias=self.root/('snap-20260101-'+'a'*12);os.symlink(str(self.c),alias)
        self.assertIn(f'{alias} is a symlink',self.refused(str(alias)+'/')['reason'])
    def test_t11s2b_fix1_a_lock_path_that_is_not_a_regular_file_is_refused_without_blocking(self):
        # S2B-R-107 (CASE-11): a FIFO at .locks/<id>.lock.
        os.mkfifo(self.root/'.locks'/(self.c.name+'.lock'));before=tree_state(self.c)
        p=subprocess.run([PY,str(ROOT/'tools/agent_snapshot.py'),'delete','--path',str(self.c),'--root',str(self.root)],
                         capture_output=True,text=True,timeout=20)
        self.assertEqual(p.returncode,1,p.stderr);r=json.loads(p.stdout)
        self.assertEqual(r['status'],'REFUSED');self.assertIn('not a regular file',r['reason']);self.assertEqual(tree_state(self.c),before)
    def locked_then(self, fn):
        """fcntl.flock that runs fn right after delete takes its exclusive use lock."""
        real=fcntl.flock
        def flock(fd,op):
            real(fd,op)
            if op&fcntl.LOCK_EX:fn()
        return patch.object(snap.fcntl,'flock',side_effect=flock)
    def test_t11s2b_fix1_snapshot_json_is_rechecked_under_the_lock(self):
        # S2B-R-108: snapshot.json removed between the ownership read and the lock.
        def drop():
            os.chmod(self.c,0o755);os.unlink(self.c/'snapshot.json');os.chmod(self.c,0o555)
        before=tree_state(self.c);before.pop('snapshot.json');before.pop('.')  # the directory's st_size changes
        with self.locked_then(drop):r=snap.delete(self.c,self.root)
        self.assertEqual((r['status'],r['deleted']),('REFUSED',0),r);self.assertIn('snapshot.json',r['reason'])
        after=tree_state(self.c);self.assertEqual(stat.S_IMODE(after.pop('.')[0]),0o555);self.assertEqual(after,before)
    def test_t11s2b_fix1_the_directory_identity_is_rechecked_under_the_lock(self):
        # S2B-R-108: an identical registered tree swapped in under the same name after the ownership read.
        c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-04-01')['path'])
        twin=Path(snap.make(self.base/'snaps2',self.s.environ,task='t11s2b',now='2026-04-01')['path'])
        self.assertEqual(twin.name,c.name)
        os.chmod(twin,0o755);os.unlink(twin/'snapshot.json');write(twin/'snapshot.json',(c/'snapshot.json').read_text(),0o444);os.chmod(twin,0o555)
        aside=self.root/'aside';original=tree_state(c);swapped=tree_state(twin)
        self.assertEqual(original,swapped)
        def swap():
            os.rename(c,aside);os.chmod(twin,0o755);os.rename(twin,c);os.chmod(c,0o555)
        with self.locked_then(swap):r=snap.delete(c,self.root)
        self.assertEqual((r['status'],r['deleted'],r['reason']),('REFUSED',0,f'{c} changed while it was checked'),r)
        self.assertEqual((tree_state(c),tree_state(aside)),(swapped,original))
    def total(self) -> int:
        return len(json.loads((self.c/'snapshot.json').read_text())['manifest'])+1
    def test_t11s2b_fix1_sigint_before_any_change_refuses_with_counts(self):
        # S2B-R-105: SIGINT after the pre-scan, before the first mode change.
        live_thread(self)
        raising_handlers(self);total=self.total();before=tree_state(self.c)
        r=snap.delete(self.c,self.root,on_prescanned=lambda p:os.kill(os.getpid(),signal.SIGINT))
        self.assertEqual((r['status'],r['deleted'],r['remaining']),('REFUSED',0,total),r)
        self.assertIn('SIGINT',r['reason']);self.assertEqual(tree_state(self.c),before);self.assertEqual(snap.verify(self.c)['result'],'OK')
        self.assertIs(signal.getsignal(signal.SIGINT),self.handlers)
    def test_t11s2b_fix1_sigterm_during_unlinking_stops_with_exact_counts(self):
        # S2B-R-105 (CASE-06): SIGTERM after the 7th unlink/rmdir.
        live_thread(self)
        raising_handlers(self);total=self.total();n={'i':0}
        def counted(real):
            def f(*a,**k):
                real(*a,**k);n['i']+=1
                if n['i']==7:os.kill(os.getpid(),signal.SIGTERM)
            return f
        with patch.object(snap.os,'unlink',side_effect=counted(os.unlink)),patch.object(snap.os,'rmdir',side_effect=counted(os.rmdir)):
            r=snap.delete(self.c,self.root)
        self.assertEqual((r['status'],r['deleted'],r['remaining']),('PARTIAL',7,total-7),r)
        self.assertIn('SIGTERM',r['reason']);self.assertTrue((self.c/'snapshot.json').is_file())
        self.assertIs(signal.getsignal(signal.SIGTERM),self.handlers)
    # ---- fix round 2 (DC-S2B-FD)
    def test_t11s2b_fix2_a_stray_made_after_the_prescan_stops_before_its_directory_changes(self):
        # A directory's identity carries st_ctime: a new entry in it stops delete before that directory's fchmod.
        def stray(path):
            d=path/'pi';os.chmod(d,0o755);write(d/'stray','x',0o444);os.chmod(d,0o555)
        r=snap.delete(self.c,self.root,on_prescanned=stray)
        self.assertEqual((r['status'],r['reason'],r['deleted']),('PARTIAL','unregistered entry pi/stray',0),r)
        self.assertEqual(stat.S_IMODE((self.c/'pi').stat().st_mode),0o555)  # pi itself never chmodded
        self.assertEqual(stat.S_IMODE((self.c/'pi/stray').stat().st_mode),0o444);self.assertTrue((self.c/'snapshot.json').is_file())
    def test_t11s2b_fix2_an_entry_changed_in_place_after_the_prescan_is_never_chmodded_or_deleted(self):
        # S2B-R-350/300: same (st_dev, st_ino), new st_ctime (what a reused inode number looks like) -> not the entry.
        n=self.c/'node/bin/node'
        r=snap.delete(self.c,self.root,on_prescanned=lambda p:os.chmod(p/'node/bin/node',0o555))
        self.assertEqual((r['reason'],r['deleted']),('node/bin/node changed after the pre-scan',0),r)
        self.assertEqual(stat.S_IMODE(n.stat().st_mode),0o555);self.assertTrue((self.c/'snapshot.json').is_file())
    def test_t11s2b_fix2_an_entry_changed_in_place_after_its_restore_is_never_unlinked(self):
        # S2B-R-350/300: the unlink compares the entry, opened O_NOFOLLOW through its directory fd, with its identity
        # after delete's own write restore.
        n=self.c/'node/bin/node'
        with self.restored_then(lambda p:os.chmod(p/'node/bin/node',0o755)):r=snap.delete(self.c,self.root)
        self.assertEqual((r['status'],r['reason']),('PARTIAL','node/bin/node changed after the pre-scan'),r)
        self.assertTrue(n.is_file());self.assertTrue((self.c/'snapshot.json').is_file())
    def test_t11s2b_fix2_a_registered_symlink_replaced_after_the_restore_is_never_unlinked(self):
        # S2B-R-301 (M16): symlinks are never restored, so the unlink's identity check is their only guard.
        def replace(p):
            l=p/'bin/pi';t=os.readlink(l);os.symlink(t,p/'bin/pi.new');os.replace(p/'bin/pi.new',l)
        with self.restored_then(replace):r=snap.delete(self.c,self.root)
        self.assertEqual((r['status'],r['reason']),('PARTIAL','bin/pi changed after the pre-scan'),r)
        self.assertTrue((self.c/'bin/pi').is_symlink());self.assertTrue((self.c/'snapshot.json').is_file())
    def test_t11s2b_fix2_a_registered_symlink_changed_in_place_after_the_restore_is_never_unlinked(self):
        # S2B-R-301 (M16): the same symlink inode with a new st_ctime; its directory is unchanged, so only the unlink's
        # own identity check sees it.
        n=self.c/'bin/pi'
        with self.restored_then(lambda p:os.utime(p/'bin/pi',ns=(1,1),follow_symlinks=False)):r=snap.delete(self.c,self.root)
        self.assertEqual((r['status'],r['reason']),('PARTIAL','bin/pi changed after the pre-scan'),r)
        self.assertTrue(n.is_symlink());self.assertTrue((self.c/'snapshot.json').is_file())
    def test_t11s2b_fix2_a_directory_changed_in_place_after_the_restore_is_never_entered(self):
        # S2B-R-350 for a directory: the same inode with a new st_ctime is not the directory delete restored.
        with self.restored_then(lambda p:os.utime(p/'node/bin',ns=(1,1))):r=snap.delete(self.c,self.root)
        self.assertEqual((r['status'],r['reason']),('PARTIAL','node/bin changed after the pre-scan'),r)
        self.assertTrue((self.c/'node/bin/node').is_file());self.assertTrue((self.c/'snapshot.json').is_file())
    def test_t11s2b_cli_delete(self):
        p=subprocess.run([PY,str(ROOT/'tools/agent_snapshot.py'),'delete','--path',str(self.c),'--root',str(self.root)],capture_output=True,text=True)
        self.assertEqual(p.returncode,0,p.stderr);self.assertEqual(json.loads(p.stdout)['status'],'DELETED')

class Preflight(Base):
    AGENTS=('claude','codex','pi','grok','agy','node')
    def stand_in_path(self) -> tuple[str,Path]:
        b=self.base/'pf-bin';trace=self.base/'pf-trace.jsonl'
        for n in self.AGENTS:
            write(b/n,trace_head(trace,n)+'print("v26.13.0" if a==["--version"] and sys.argv[0].endswith("node") else "--json --dangerously-bypass-approvals-and-sandbox --output-format --verbose --dangerously-skip-permissions --mode --session-dir --prompt-file --always-approve --input-format --print")\n',0o755,f'#!{PY}')
        return f'{b}:/usr/bin:/bin',trace
    def run_preflight(self, *args, env_extra=None):
        path,trace=self.stand_in_path();out=self.base/'env.json'
        if out.exists():out.unlink()
        if trace.exists():trace.unlink()
        env={k:v for k,v in os.environ.items() if k!='HOH_AGENT_SNAPSHOT'};env['PATH']=path;env.update(env_extra or {})
        p=subprocess.run([PY,str(ROOT/'tools/preflight.py'),'--output',str(out),*args],capture_output=True,text=True,env=env)
        seen=[json.loads(l) for l in trace.read_text().splitlines()] if trace.exists() else []
        # A preflight probe of npm runs node as its interpreter; only a direct `node --version` is a node probe.
        calls=[c['name'] for c in seen if c['name']!='node' or c['args']==['--version']]
        return p,(json.loads(out.read_text()) if out.exists() else None),calls
    def test_t11s2b_preflight_with_a_snapshot_runs_no_agent_cli_and_writes_the_block(self):
        s,r=self.made();c=Path(r['path'])
        plain,env_plain,calls_plain=self.run_preflight()
        self.assertTrue({'claude','codex','pi','grok','agy','node'}<=set(calls_plain),calls_plain)  # unchanged path runs them
        p,env,calls=self.run_preflight('--agent-snapshot',str(c))
        self.assertEqual(calls,[],calls);self.assertIsNotNone(env,p.stderr)
        self.assertEqual(set(env['probes']),set(env_plain['probes'])-{'grok_capabilities','agy_capabilities'}|{'agent_snapshot'})
        reg=json.loads((c/'snapshot.json').read_text());pr=env['probes']
        for a in ('claude','codex','pi'):
            self.assertEqual((pr[a]['path'],pr[a]['text'],pr[a]['exit_code']),(str(c/'bin'/a),reg['agents'][a]['version_line'],0))
            self.assertEqual(pr[a+'_capabilities']['missing_flags'],reg['probes'][a]['missing_flags'])
        self.assertEqual(pr['codex_capabilities']['text'],reg['probes']['codex']['help']['exec_help']['help_text'])
        self.assertEqual((pr['node']['path'],pr['node']['text'],pr['node']['supported']),(str(c/'node/bin/node'),'v26.13.0',True))
        b=pr['agent_snapshot'];v=snap.verify(c)
        self.assertEqual({k:b[k] for k in ('snapshot_id','closure_sha256','path','snapshot_json_sha256')},
                         {k:v[k] for k in ('snapshot_id','closure_sha256','path','snapshot_json_sha256')})
        self.assertEqual(b['scope']['agents'],['claude','codex','pi'])
        self.assertEqual(b['scope']['checks'],['adapter-live','independent-qa','independent-review'])
        self.assertEqual(set(b['scope']['out_of_scope']),{'grok','agy'})
        self.assertEqual(p.returncode,0,p.stdout+p.stderr) if env['ready_for_native_smoke'] else self.assertEqual(p.returncode,3)
    def test_t11s2b_preflight_reads_the_snapshot_variable(self):
        s,r=self.made()
        p,env,calls=self.run_preflight(env_extra={'HOH_AGENT_SNAPSHOT':r['path']})
        self.assertEqual(calls,[]);self.assertEqual(env['probes']['agent_snapshot']['snapshot_id'],Path(r['path']).name)
    def test_t11s2b_preflight_verifies_first(self):
        s,r=self.made();c=Path(r['path'])
        p,env,calls=self.run_preflight('--agent-snapshot',str(self.root/'snap-20260101-000000000000'))
        self.assertEqual((p.returncode,env,calls),(3,None,[]))
        os.chmod(c/'node/bin/node',0o755)
        p,env,calls=self.run_preflight('--agent-snapshot',str(c))
        self.assertEqual((p.returncode,env,calls),(3,None,[]))
        self.assertIn('MODIFIED',p.stdout+p.stderr)
    def test_t11s2b_preflight_refuses_a_registration_it_cannot_read(self):
        s,r=self.made();c=Path(r['path']);p=c/'snapshot.json'
        reg=json.loads(p.read_text());del reg['probes']
        mode=stat.S_IMODE(c.stat().st_mode);os.chmod(c,0o755);os.unlink(p);write(p,json.dumps(reg),0o444);os.chmod(c,mode)
        self.assertEqual(snap.verify(c)['result'],'OK')
        p,env,calls=self.run_preflight('--agent-snapshot',str(c))
        self.assertEqual((p.returncode,env,calls),(3,None,[]),p.stderr)
        self.assertIn('probes',p.stdout+p.stderr)
    def test_t11s2b_preflight_refuses_live_with_a_snapshot(self):
        s,r=self.made()
        p,env,calls=self.run_preflight('--agent-snapshot',r['path'],'--live')
        self.assertNotEqual(p.returncode,0);self.assertEqual((env,calls),(None,[]))

class Probe(Base):
    """ADR-045 S2-b2 item 12: `agent_snapshot.py probe <C'> <agent> [--out FILE] -- <args>` runs one registered copy in
    the E-probe environment (verify OK before and after; nothing runs otherwise) and records its stdout byte-exact with
    the provenance: snapshot id, closure, snapshot.json sha256, the argv relative to C', exit code and the environment's
    names (set, isolated, removed; never a value it removed). Stand-in snapshot only."""
    def test_s2b2_12_a_probe_runs_the_copy_in_e_probe_and_records_its_provenance(self):
        s,r=self.made();c=Path(r['path']);before=len(s.calls())
        env={**s.environ,'PATH':'/usr/bin:/bin'}
        rec,raw=snap.probe_copy(c,'codex',['exec','--help'],env,task='t11s2b2')
        self.assertEqual(raw,b'Usage: codex exec --json --dangerously-bypass-approvals-and-sandbox\n')
        self.assertEqual(rec['argv'],["<C'>/bin/codex",'exec','--help']);self.assertEqual(rec['exit_code'],0)
        self.assertEqual(rec['stdout_sha256'],hashlib.sha256(raw).hexdigest())
        self.assertEqual({k:rec['snapshot'][k] for k in ('snapshot_id','closure_sha256','snapshot_json_sha256')},
                         {k:r[k] for k in ('snapshot_id','closure_sha256','snapshot_json_sha256')})
        reg=json.loads((c/'snapshot.json').read_text())
        self.assertEqual((rec['version_line'],rec['implementation_sha256']),(reg['agents']['codex']['version_line'],reg['agents']['codex']['implementation_sha256']))
        self.assertEqual(rec['environment']['set'],snap.ENV_SET);self.assertEqual(rec['environment']['isolated'],list(snap.ISOLATED))
        self.assertIn('PI_MANAGED_INSTALL_ROOT',rec['environment']['removed']);self.assertNotIn(SENTINEL,json.dumps(rec))
        self.assertEqual(rec['environment']['path'],"<C'>/bin:<C'>/node/bin:/usr/bin:/bin")
        ran=s.calls()[before:]
        self.assertEqual([x['name'] for x in ran],['node','codex.js','codex-native'])
        native=ran[-1];self.assertTrue(native['argv0'].startswith(str(c)+'/'),native['argv0'])
        home=Path(native['env']['HOME']);self.assertEqual(home.parent,self.root/'.staging')
        self.assertTrue(all(native['env'][k]==str(home) for k in snap.ISOLATED))
        self.assertEqual(self.staging_children(),[])
    def test_s2b2_12_the_committed_exec_resume_help_is_the_snapshot_s_recording(self):
        # The fixture the compat suite's fakes answer `codex exec resume --help` with (crates/hoh-agents/src/compat/suite/
        # tests.rs recorded_resume_help, world/mod.rs CodexExecOnly, product_public_streams/mod.rs): recorded by
        # `probe` from the registered snapshot's codex copy, its digest and provenance consistent, names only recorded.
        d=ROOT/'tests/fixtures/protocol/_snapshot-probes/codex/0.174.0';help_=(d/'exec-resume-help.txt').read_bytes()
        prov=json.loads((d/'provenance.json').read_text())
        self.assertEqual((prov['source'],prov['recorded'],prov['file']),('recorded',True,'exec-resume-help.txt'))
        self.assertEqual(prov['sha256'],hashlib.sha256(help_).hexdigest());self.assertEqual(prov['stdout_sha256'],prov['sha256'])
        self.assertEqual(prov['argv'],["<C'>/bin/codex",'exec','resume','--help']);self.assertEqual(prov['exit_code'],0)
        self.assertEqual(prov['stands_for'],['codex','exec','resume','--help'])
        self.assertEqual((prov['version_line'],prov['semver']),('codex-cli 0.174.0','0.174.0'))
        m=snap.NAME.match(prov['snapshot']['snapshot_id']);self.assertTrue(m,prov['snapshot'])
        self.assertEqual(m.group(2),prov['snapshot']['closure_sha256'][:12])
        self.assertEqual(prov['environment']['set'],snap.ENV_SET);self.assertTrue(all(isinstance(n,str) and '=' not in n for n in prov['environment']['removed']))
        self.assertTrue(prov['environment']['path'].startswith("<C'>/bin:<C'>/node/bin"))
        text=help_.decode()
        self.assertIn('\nUsage: codex exec resume ',text)
        for flag in ('--json','--dangerously-bypass-approvals-and-sandbox','--model'):self.assertTrue(snap.flag_supported(text,flag),flag)
    def test_s2b2_12_the_cli_writes_the_fixture_and_refuses_an_unverified_snapshot(self):
        s,r=self.made();c=Path(r['path']);out=self.base/'fixture/exec-help.txt'
        env={**s.environ,'PATH':'/usr/bin:/bin'}
        with patch.dict(os.environ,env,clear=True):
            self.assertEqual(snap.main(['probe',str(c),'codex','--out',str(out),'--','exec','--help']),0)
        prov=json.loads((out.parent/'provenance.json').read_text())
        self.assertEqual(prov['file'],'exec-help.txt');self.assertEqual(prov['sha256'],hashlib.sha256(out.read_bytes()).hexdigest())
        self.assertEqual(prov['stands_for'],['codex','exec','--help']);self.assertEqual(prov['source'],'recorded')
        with patch.dict(os.environ,env,clear=True):  # an existing fixture is never overwritten
            self.assertEqual(snap.main(['probe',str(c),'codex','--out',str(out),'--','exec','--help']),1)
        make_writable(c);(c/'bin/claude').chmod(0o755)
        with open(c/'bin/claude','a') as f:f.write('# changed\n')
        n=len(s.calls())
        with patch.dict(os.environ,env,clear=True):
            self.assertEqual(snap.main(['probe',str(c),'codex','--out',str(self.base/'other.txt'),'--','exec','--help']),3)
        self.assertEqual(len(s.calls()),n);self.assertFalse((self.base/'other.txt').exists())
    def test_s2b2_12_the_copy_s_arguments_are_everything_after_the_first_double_dash_on_every_python(self):
        # The same on every Python the bundle supports (3.11-3.14): argparse before 3.12 refused an option between the
        # positionals and '--' and dropped a later '--' (PR #194 CI, 3.11). Nothing runs: probe_copy is recorded.
        seen=[];written=[]
        def probe_copy(c,agent,args,environ,task):seen.append((str(c),agent,args,task));return {'exit_code':0},b''
        def run(argv):
            seen.clear();written.clear()
            with patch.object(snap,'probe_copy',side_effect=probe_copy),\
                 patch.object(snap,'write_probe_fixture',side_effect=lambda out,rec,raw:written.append(str(out))),\
                 contextlib.redirect_stdout(io.StringIO()),contextlib.redirect_stderr(io.StringIO()):
                try:return snap.main(argv)
                except SystemExit as e:return f'usage error {e.code}'
        o=str(self.base/'o.txt')
        cases=[(['probe','C','codex','--out',o,'--','exec','--help'],('C','codex',['exec','--help'],'agent-snapshot-probe'),[o]),
               (['probe','C','codex','--task','t2','--','--version'],('C','codex',['--version'],'t2'),[]),
               (['probe','--task','t1','C','pi','--','--help'],('C','pi',['--help'],'t1'),[]),
               (['probe','C','codex','--','exec','--','x'],('C','codex',['exec','--','x'],'agent-snapshot-probe'),[]),
               (['probe','C','claude','--'],('C','claude',[],'agent-snapshot-probe'),[])]
        for argv,want,outs in cases:
            with self.subTest(argv=argv):self.assertEqual((run(argv),seen,written),(0,[want],outs))
        # The copy's arguments only after '--', the tool's own positionals only before it: anything else is a usage error.
        for argv in (['probe','C','codex','exec'],['probe','C','codex','--out',o,'exec'],['probe','C','--','codex','exec']):
            with self.subTest(argv=argv):self.assertEqual((run(argv),seen,written),('usage error 2',[],[]))

SYSTEM_PYTHON='/usr/bin/python3'
# Run by SYSTEM_PYTHON: its version and every file it maps executable once the modules the ELF stand-ins' scripts use
# are loaded.
MAPS_PROBE=('import ctypes,json,platform,shutil,subprocess,threading\n'
            'maps=set()\n'
            'for line in open("/proc/self/maps"):\n'
            ' f=line.split(None,5)\n'
            ' if len(f)==6 and "x" in f[1] and f[5].startswith("/"):maps.add(f[5].rstrip("\\n"))\n'
            'print(json.dumps({"version":platform.python_version(),"maps":sorted(maps)}))\n')

@functools.cache
def elf_interpreter() -> tuple[str,str]:
    """(path, version) of the ELF interpreter whose copies stand in for the native executables: the system's python3,
    never the interpreter running these tests. A copy loads its libpython and extension modules from where its original
    was installed (a CI runner's /opt/hostedtoolcache/Python/<v>/x64/lib/libpython3.x.so.1.0) or cannot start at all (a
    relocatable build looking for its /install prefix): with the tests' own interpreter the observe verdicts under test
    -- rightly K4b exe_unclassified for such a mapping -- would depend on where that interpreter lives (PR #194 CI).
    The product's class table is not widened for the tests; the premise that the system interpreter is an ELF under the
    system directories that maps only files there is checked here, and a host without it fails the tests that need it."""
    path=os.path.realpath(SYSTEM_PYTHON);under=lambda p:any(snap._within(p,r) for r in snap.SYSTEM_ROOTS)
    problem=None
    if not under(path):problem=f'{path} is not under the system directories {snap.SYSTEM_ROOTS}'
    elif not os.path.isfile(path) or Path(path).read_bytes()[:4]!=b'\x7fELF':problem=f'{path} is not an ELF file'
    else:
        r=subprocess.run([path,'-I','-c',MAPS_PROBE],env={'PATH':'/usr/bin:/bin','LANG':'C.UTF-8'},capture_output=True,
                         text=True,timeout=60)
        if r.returncode!=0:problem=f'{path} exited {r.returncode}: {r.stderr[-400:]}'
        else:
            got=json.loads(r.stdout);outside=[m for m in got['maps'] if not under(m)]
            if outside:problem=f'{path} maps files outside the system directories: {outside}'
    if problem:raise AssertionError(f'the ELF stand-ins need {SYSTEM_PYTHON}, a system interpreter: {problem}')
    return path,got['version']

class ElfStandIn(StandIn):
    """StandIn whose claude, node and codex native binary are copies of the system Python interpreter ELF
    (elf_interpreter), so /proc/<pid>/exe names the copy as for the real ELFs; codex.js and pi's cli.js are Python
    scripts run by that node through `#!/usr/bin/env node`. codex_mode: 'execve' (replace the node process in place,
    as codex.js does on Node >= 22), 'spawn' (a child, the older Node fallback), 'none' (never run the native binary),
    'k3' or 'k4b' (exec, instead of the vendored ELF, the user's claude version file or an ELF outside every class).
    pi_help_runs: on --help pi also runs a copy of the ELF it put in its TMPDIR ('tmpdir') or the user's claude
    version file ('user-install'). The file `mode` (written after make, so make's own probes stay plain) makes pi
    --help exit 42 ('exit42'), leave a setsid grandchild that writes its pid to <file> ('outlive:<file>'), write its
    PR_GET_PDEATHSIG to <file> ('pdeathsig:<file>'), exit_group while a thread creates threads ('lost-clone'), or make a
    child with clone3(CLONE_UNTRACED) that writes its pid to <file> and sleeps 30 s holding stdout ('untraced-hold:<file>')
    or closes stdio and execs the ELF outside every class, which writes its pid and sleeps ('untraced-escape:<file>'),
    and exit 0 once <file> is there. 'untraced-wait:<file>' is 'untraced-hold' whose maker exits 0 only once <file>.go is
    there too; 'untraced-setsid:<file>' the same with the child in a session of its own."""
    def __init__(self, base: Path, *, codex_mode='execve', pi_help_runs=None, **kw):
        super().__init__(base,**kw);py,version=elf_interpreter()
        def elf(dst: Path, extra: bytes=b''):
            dst.unlink();dst.write_bytes(Path(py).read_bytes()+extra);dst.chmod(0o755)
        # make checks the copy's --version against the version file's name: the interpreter's version names it.
        self.claude_bin=self.claude_bin.parent/version;self.claude_bin.write_bytes(b'')
        (self.home/'.local/bin/claude').unlink();link(self.home/'.local/bin/claude',f'../share/claude/versions/{version}')
        elf(self.claude_bin,b'\n'+b'DISABLE_'+b'AUTOUPDATER DISABLE_'+b'UPDATES\n');elf(self.nvm_bin/'node')
        self.native=self.platform/'vendor/x86_64-unknown-linux-musl/bin/codex';elf(self.native)
        self.outside=base.parent/'outside-k4b/elf';self.outside.parent.mkdir(parents=True,exist_ok=True)
        self.outside.write_bytes(Path(py).read_bytes());self.outside.chmod(0o755)
        self.mode=base/'mode';escape={'k3':str(self.claude_bin),'k4b':str(self.outside)}
        native_code='import sys;a=sys.argv[1:];print("codex-cli 0.171.0" if a==["--version"] else "Usage: codex "+" ".join(a))'
        hold='import os,sys,time\np=sys.argv[1]\nopen(p+".tmp","w").write(str(os.getpid()));os.rename(p+".tmp",p);time.sleep(30)\n'
        write(self.codex_pkg/'bin/codex.js',
              'import os,subprocess,sys\n'
              'pkg=os.path.dirname(os.path.dirname(os.path.realpath(sys.argv[0])))\n'
              'native=os.path.join(pkg,"node_modules","@openai","codex-linux-x64","vendor","x86_64-unknown-linux-musl","bin","codex")\n'
              f'a=sys.argv[1:];mode={codex_mode!r};code={native_code!r}\n'
              'if mode=="execve":os.execv(native,[native,"-c",code,*a])\n'
              'if mode=="spawn":sys.exit(subprocess.call([native,"-c",code,*a]))\n'
              f'if mode in ("k3","k4b"):x={escape!r}[mode];os.execv(x,[x,"-c",code,*a])\n'
              'print("codex-cli 0.171.0" if a==["--version"] else "Usage: codex")\n',0o755,'#!/usr/bin/env node')
        entry=self.pi_release/'@earendil-works/pi-coding-agent/dist/bundle/cli.js'
        write(entry,'# reads PI_MANAGED_INSTALL_ROOT through main.js\nimport os,shutil,subprocess,sys\na=sys.argv[1:]\n'
              'if a==["--version"]:print("1.6.1");sys.exit(0)\n'
              f'runs={pi_help_runs!r}\n'
              'if runs=="tmpdir":\n'
              f' x=os.path.join(os.environ["TMPDIR"],"helper");shutil.copy({py!r},x);os.chmod(x,0o755);subprocess.call([x,"-c","import time;time.sleep(0.3)"])\n'
              f'if runs=="user-install":subprocess.call([{str(self.claude_bin)!r},"-c","import time;time.sleep(0.3)"])\n'
              f'mode=open({str(self.mode)!r}).read() if os.path.exists({str(self.mode)!r}) else ""\n'
              'if mode=="exit42":print("pi --mode --session-dir --no-extensions");sys.exit(42)\n'
              'if mode.startswith("outlive:"):\n'
              ' import time;pidfile=mode[len("outlive:"):]\n'
              ' if os.fork()==0:\n'
              '  os.setsid()\n'
              '  with open(pidfile+".tmp","w") as f:f.write(str(os.getpid()))\n'
              '  os.rename(pidfile+".tmp",pidfile);time.sleep(30);os._exit(0)\n'
              ' while not os.path.exists(pidfile):time.sleep(0.01)\n'
              'if mode.startswith("pdeathsig:"):\n'
              ' import ctypes;v=ctypes.c_int(-1);ctypes.CDLL(None).prctl(2,ctypes.byref(v),0,0,0)\n'
              ' open(mode[len("pdeathsig:"):],"w").write(str(v.value))\n'
              'if mode=="lost-clone":\n'
              ' import ctypes,threading,time\n'
              ' libc=ctypes.CDLL(None);start=ctypes.cast(libc.pthread_exit,ctypes.c_void_p)\n'
              ' def spawn():\n'
              '  t=ctypes.c_ulong()\n'
              '  while True:libc.pthread_create(ctypes.byref(t),None,start,None)\n'
              ' print("pi --mode --session-dir --no-extensions",flush=True)\n'
              ' threading.Thread(target=spawn,daemon=True).start();time.sleep(0.2);os._exit(0)\n'
              'if mode.startswith("untraced-"):\n'
              ' import ctypes,time\n'
              f' kind,_,pidfile=mode.partition(":");hold={hold!r};outside={str(self.outside)!r}\n'
              ' libc=ctypes.CDLL(None,use_errno=True);libc.syscall.restype=ctypes.c_long\n'
              ' args=(ctypes.c_uint64*11)(0x00800000,0,0,0,17,0,0,0,0,0,0)\n'  # struct clone_args: CLONE_UNTRACED, exit signal SIGCHLD
              ' pid=libc.syscall(435,ctypes.byref(args),ctypes.c_size_t(88))\n'
              ' if pid==0:\n'
              '  if kind=="untraced-escape":\n'
              '   fd=os.open("/dev/null",os.O_RDWR)\n'
              '   for n in (0,1,2):os.dup2(fd,n)\n'
              '   os.execv(outside,[outside,"-c",hold,pidfile])\n'
              '  if kind=="untraced-setsid":os.setsid()\n'
              '  sys.argv=["-c",pidfile];exec(hold);os._exit(0)\n'
              ' if pid<0:sys.exit(5)\n'
              ' while not os.path.exists(pidfile):time.sleep(0.01)\n'
              ' while kind in ("untraced-wait","untraced-setsid") and not os.path.exists(pidfile+".go"):time.sleep(0.01)\n'
              ' print("pi --mode --session-dir --no-extensions",flush=True);os._exit(0)\n'
              'print("pi --mode --session-dir --no-extensions")\n',0o755,'#!/usr/bin/env node')

class Observe(Base):
    """ADR-045 S2-b2 item 10: `agent_snapshot.py observe <C'>` runs every --version/--help probe of the copies in the
    E-probe environment and samples exe, cmdline and executable mappings of the probe process and its descendants from
    before the exec until the end; decision 1's class table (K1 K0 K3 K4a K2 K4b, first hit), E1 for Claude, the
    offline E2 for the JS launchers (exe = C' node, realpath(argv[1]) = realpath(launcher)), Codex's ELF on the same
    pid or a child (S2D-F-100), else BLOCKED after one more try. ELF stand-ins: copies of the system Python interpreter."""
    def observed(self, **kw):
        s=ElfStandIn(self.base/'install',**kw)
        r=snap.make(self.root,s.environ,task='t11s2b2');self.assertEqual(r['status'],'OK',r)
        c=Path(r['path']);env={**s.environ,'PATH':'/usr/bin:/bin'}
        return s,c,snap.observe_snapshot(c,env,task='t11s2b2',user_home=str(s.home))
    def probe(self, o, agent, *args):
        return next(p for p in o['probes'] if p['agent']==agent and p['argv'][1:]==list(args))
    def test_s2b2_10_the_copies_pass_with_e1_e2_and_codex_replacing_node_in_place(self):
        s,c,o=self.observed()
        self.assertEqual(o['status'],'PASS',json.dumps([(p['agent'],p['argv'],p['failures']) for p in o['probes']],indent=1))
        self.assertEqual(sorted({p['agent'] for p in o['probes']}),['claude','codex','pi']);self.assertEqual(len(o['probes']),7)
        v=self.probe(o,'claude','--version')
        self.assertEqual(v['identity'],{'rule':'E1','ok':True,'want_exe':str(c/'bin/claude')})
        self.assertIn('K1',{m['class'] for m in v['mappings']});self.assertIn('K2',{m['class'] for m in v['mappings']})
        k1=[m for m in v['mappings'] if m['path']==str(c/'bin/claude')]
        self.assertEqual(k1[0]['sha256'],json.loads((c/'snapshot.json').read_text())['agents']['claude']['implementation_sha256'])
        p=self.probe(o,'pi','--help')
        self.assertEqual((p['identity']['rule'],p['identity']['ok'],p['identity']['want_exe']),('E2-offline',True,str(c/'node/bin/node')))
        root=[x for x in p['processes'] if x['root'] and x['stage']=='probe']
        self.assertTrue(any(x['exe']==str(c/'node/bin/node') and x['argv'][1:2]==[str(c/'bin/pi')] for x in root),root)
        self.assertTrue(any(x['argv'][:2]==['/usr/bin/env','node'] and x['exe_class']=='K2' for x in root),root)  # the shebang's lookup
        x=self.probe(o,'codex','exec','--help')
        self.assertEqual((x['identity']['ok'],x['identity']['elf_on']),(True,'same_pid'))
        impl=str(c/json.loads((c/'snapshot.json').read_text())['agents']['codex']['implementation_relpath'])
        pids={q['pid'] for q in x['processes'] if q['root']}
        self.assertEqual(len(pids),1);self.assertIn(impl,{q['exe'] for q in x['processes'] if q['root']})
        self.assertTrue(all(q['eprobe_dir'].startswith(str(self.root/'.staging')+'/') for q in o['probes']))
        self.assertEqual(self.staging_children(),[])
        self.assertEqual(o['claude_tmpdir_objects'],[]);self.assertEqual(snap.verify(c)['result'],'OK')
    def test_s2b2_10_codex_spawning_its_elf_as_a_child_is_accepted(self):
        s,c,o=self.observed(codex_mode='spawn')
        self.assertEqual(o['status'],'PASS',o['status'])
        for args in (('--version',),('exec','--help'),('app-server','--help')):
            x=self.probe(o,'codex',*args);self.assertEqual((x['identity']['elf_on'],x['attempt']),('child',1),args)
    def test_s2b2_10_codex_without_its_elf_is_blocked_after_one_more_try(self):
        s,c,o=self.observed(codex_mode='none')
        self.assertEqual(o['status'],'BLOCKED')
        x=self.probe(o,'codex','--version');self.assertEqual((x['status'],x['attempt'],x['identity']['elf_on']),('BLOCKED',2,None))
        self.assertEqual(self.probe(o,'claude','--version')['status'],'PASS')
    def test_s2b2_10_an_executable_from_the_probe_s_own_tmpdir_fails_k0(self):
        s,c,o=self.observed(pi_help_runs='tmpdir')
        self.assertEqual(o['status'],'FAIL');p=self.probe(o,'pi','--help')
        bad=[f for f in p['failures'] if f.get('class')=='K0']
        self.assertTrue(bad,p['failures']);self.assertEqual({f['reason'] for f in bad},{'exe_unclassified'})
        self.assertTrue(all(f['path'].startswith(p['eprobe_dir']+'/') for f in bad),bad)
        self.assertEqual(self.probe(o,'pi','--version')['status'],'PASS')
    def test_s2b2_10_the_user_s_installation_fails_k3_wherever_it_runs(self):
        s,c,o=self.observed(pi_help_runs='user-install')
        p=self.probe(o,'pi','--help');bad=[f for f in p['failures'] if f.get('class')=='K3']
        self.assertTrue(bad,p['failures']);self.assertEqual({f['reason'] for f in bad},{'agent_snapshot_escape'})
        self.assertEqual({f['path'] for f in bad},{str(s.claude_bin.resolve())})
    def test_s2b2_10_the_class_table_is_applied_top_down(self):
        h='/srv/u';k=snap.Classes('/snaps/snap-1',['/snaps/.staging/t-1'],h,f'{h}/.config',f'{h}/.cache')
        cases={'/snaps/snap-1/bin/claude':'K1','/snaps/.staging/t-1/x.node (deleted)':'K0',f'{h}/.cache/hoh-live/t/x':'K0',
               f'{h}/.pi/agent/bin/pi':'K3',f'{h}/.pi/agent/install/releases/1/x.node':'K3',f'{h}/.local/bin/claude':'K3',
               f'{h}/.nvm/versions/node/v26/bin/node':'K3',f'{h}/.pi/agent/extensions/a.so':'K4a',f'{h}/.claude/x':'K4a',
               f'{h}/.cache/other/x.so':'K4a','/usr/lib/x86_64-linux-gnu/libc.so.6':'K2','/lib64/ld-linux-x86-64.so.2':'K2',
               '/opt/x/y.so':'K4b','/tmp/x.node':'K4b','/memfd:x (deleted)':'K4b','/usr2/x':'K4b',f'{h}/.pi/agentx':'K4b'}
        for path,cls in cases.items():self.assertEqual(k.of(path),cls,path)
    def test_s2b2_10_an_unverified_snapshot_is_never_observed(self):
        s=ElfStandIn(self.base/'install');r=snap.make(self.root,s.environ,task='t11s2b2');c=Path(r['path'])
        make_writable(c);(c/'bin/claude').chmod(0o755)
        with open(c/'bin/claude','ab') as f:f.write(b'x')
        with self.assertRaises(snap.Blocked):snap.observe_snapshot(c,{**s.environ,'PATH':'/usr/bin:/bin'},task='t11s2b2',user_home=str(s.home))

def lock_state(path: Path) -> str:
    """'held' when another descriptor holds the use lock (shared or exclusive), else 'free'."""
    fd=os.open(path,os.O_RDONLY|os.O_CREAT|os.O_CLOEXEC,0o644)
    try:
        try:fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError:return 'held'
        return 'free'
    finally:os.close(fd)

class ObserveFix1(Base):
    """S2-b2 fix round 1 (review A, S2B2-R-100..105): failures judged before the Codex premise, a non-zero exit is a
    failure, every tracee drained and reaped before the call returns (signal-shielded, PR_SET_PDEATHSIG, a reaped root
    never signalled), a tracee no fork/clone stop named (the real claude --version hang) found through /proc, the use
    lock held from the pre-verify to the post-verify."""
    observed=Observe.observed;probe=Observe.probe
    def standin(self, **kw) -> tuple[ElfStandIn,Path,dict]:
        s=ElfStandIn(self.base/'install',**kw)
        r=snap.make(self.root,s.environ,task='t11s2b2');self.assertEqual(r['status'],'OK',r)
        return s,Path(r['path']),{**s.environ,'PATH':'/usr/bin:/bin'}
    def observe(self, s, c, env, probes):
        return snap.observe_snapshot(c,env,task='t11s2b2',user_home=str(s.home),probes=probes)
    def spawned(self) -> list[int]:
        """Records each probe root's pid (the real Popen does the work; only the probe starts a new session, git does
        not); a root still alive at the end is killed."""
        pids=[];real=subprocess.Popen
        def popen(*a,**k):
            p=real(*a,**k)
            if k.get('start_new_session'):pids.append(p.pid)
            return p
        def cleanup():
            for pid in pids:
                if alive(pid):
                    sigkill_gone_ok(pid)
                    try:os.waitpid(pid,0)
                    except ChildProcessError:pass
        self.addCleanup(cleanup)
        p=patch.object(snap.subprocess,'Popen',side_effect=popen);p.start();self.addCleanup(p.stop)
        return pids
    def outlived(self, s, pidfile: Path):
        s.mode.write_text(f'outlive:{pidfile}')
        def cleanup():
            if pidfile.exists() and alive(int(pidfile.read_text())):sigkill_gone_ok(int(pidfile.read_text()))
        self.addCleanup(cleanup)

    # S2B2-R-100: a Codex probe that executed an ELF outside the closure FAILs on its first try; BLOCKED is only for
    # a probe with no failure that never showed the vendored ELF.
    def test_s2b2_fix1_codex_executing_a_user_installation_elf_fails_k3_not_blocked(self):
        s,c,o=self.observed(codex_mode='k3')
        self.assertEqual(o['status'],'FAIL')
        for args in (('--version',),('exec','--help'),('app-server','--help')):
            x=self.probe(o,'codex',*args);self.assertEqual((x['status'],x['attempt'],x['identity']['elf_on']),('FAIL',1,None),args)
            bad=[f for f in x['failures'] if f.get('class')=='K3']
            self.assertEqual({(f['reason'],f['path']) for f in bad},{('agent_snapshot_escape',str(s.claude_bin))},x['failures'])
    def test_s2b2_fix1_codex_executing_an_elf_outside_every_class_fails_k4b_not_blocked(self):
        s,c,o=self.observed(codex_mode='k4b')
        self.assertEqual(o['status'],'FAIL')
        x=self.probe(o,'codex','--version');self.assertEqual((x['status'],x['attempt'],x['identity']['elf_on']),('FAIL',1,None))
        bad=[f for f in x['failures'] if f.get('class')=='K4b']
        self.assertEqual({(f['reason'],f['path']) for f in bad},{('exe_unclassified',str(s.outside))},x['failures'])

    # S2B2-R-103: a probe exiting non-zero is a named failure.
    def test_s2b2_fix1_a_probe_exiting_non_zero_fails_with_a_named_failure(self):
        s,c,env=self.standin();s.mode.write_text('exit42')
        o=self.observe(s,c,env,{'pi':[['--version'],['--help']]})
        self.assertEqual(o['status'],'FAIL')
        x=self.probe(o,'pi','--help');self.assertEqual((x['status'],x['exit_code']),('FAIL',42))
        self.assertIn({'reason':'probe_nonzero_exit','exit_code':42},x['failures'])
        self.assertEqual(self.probe(o,'pi','--version')['status'],'PASS')

    # S2B2-R-101: process lifetime.
    def test_s2b2_fix1_descendants_outliving_the_probe_are_reaped_and_the_reaped_root_never_signalled(self):
        s,c,env=self.standin();gc=self.base/'gc.pid';self.outlived(s,gc);roots=self.spawned()
        signalled=[];kill,killpg=os.kill,os.killpg
        def rec_kill(pid,sig):signalled.append(('kill',pid,sig));return kill(pid,sig)
        def rec_killpg(pgid,sig):signalled.append(('killpg',pgid,sig));return killpg(pgid,sig)
        t=time.monotonic()
        with patch.object(snap,'OUTLIVE',1,create=True),patch.object(snap.os,'kill',side_effect=rec_kill),\
             patch.object(snap.os,'killpg',side_effect=rec_killpg):
            with self.assertRaises(snap.MakeFailed) as cm:self.observe(s,c,env,{'pi':[['--help']]})
        took=time.monotonic()-t
        self.assertIn('descendants outlived the probe',str(cm.exception))
        g=int(gc.read_text());self.assertFalse(alive(g),f'grandchild {g} left: {Path(f"/proc/{g}/status").read_bytes()[:200] if Path(f"/proc/{g}").exists() else ""}')
        self.assertIn(('kill',g,signal.SIGKILL),signalled)
        self.assertEqual([x for x in signalled if x[1]==roots[0]],[],'the root was reaped before the cleanup: never signalled')
        self.assertLess(took,8,'no reader stall: every tracee was reaped before the readers were joined')
        self.assertEqual(self.staging_children(),[])
    def test_s2b2_fix1_a_signal_between_popen_and_the_trace_options_kills_and_reaps_the_probe(self):
        s,c,env=self.standin();roots=[];real=subprocess.Popen
        def popen(*a,**k):
            p=real(*a,**k)
            if k.get('start_new_session'):roots.append(p.pid);os.kill(os.getpid(),signal.SIGTERM)  # the probe, not git
            return p
        def cleanup():
            for pid in roots:
                if alive(pid):
                    sigkill_gone_ok(pid)
                    try:os.waitpid(pid,0)
                    except ChildProcessError:pass
        self.addCleanup(cleanup)
        with patch.object(snap.subprocess,'Popen',side_effect=popen):
            with self.assertRaises(snap.Terminated):self.observe(s,c,env,{'pi':[['--version']]})
        self.assertEqual(len(roots),1);self.assertFalse(alive(roots[0]),'the probe stopped at its exec is killed and reaped')
        self.assertEqual(self.staging_children(),[])
    def test_s2b2_fix1_a_second_signal_during_the_cleanup_still_reaps_every_tracee(self):
        # DC-FLAKE68 A5: OUTLIVE MakeFailed ends trace.run, SIGTERM arrives during trace.finish -> tracee reaped,
        # in-flight MakeFailed raised with SIGTERM attached as note.
        s,c,env=self.standin();gc=self.base/'gc.pid';self.outlived(s,gc);kill=os.kill;sent=[]
        def interrupting(pid,sig):
            if not sent:sent.append(pid);kill(os.getpid(),signal.SIGTERM)
            return kill(pid,sig)
        with patch.object(snap,'OUTLIVE',1,create=True),patch.object(snap.os,'kill',side_effect=interrupting):
            with self.assertRaises(snap.MakeFailed) as cm:self.observe(s,c,env,{'pi':[['--help']]})
        self.assertIn('descendants outlived the probe',str(cm.exception))
        self.assertTrue(any('SIGTERM' in n for n in getattr(cm.exception,'__notes__',())))
        self.assertTrue(sent);g=int(gc.read_text());self.assertFalse(alive(g),f'grandchild {g} left')
        self.assertEqual(self.staging_children(),[])
    def test_s2b2_fix1_the_probe_is_killed_should_the_tracer_die_before_exitkill(self):
        s,c,env=self.standin();out=self.base/'pdeathsig';s.mode.write_text(f'pdeathsig:{out}')
        o=self.observe(s,c,env,{'pi':[['--help']]})
        self.assertEqual(o['status'],'PASS');self.assertEqual(out.read_text(),str(int(signal.SIGKILL)))
    def test_s2b2_fix1_a_deferred_signal_keeps_why_the_e_probe_directory_stayed(self):
        s,c,env=self.standin();real=snap._remove_owned_dir;moved=[]
        def moved_away(parent,home):
            if not moved:
                moved.append(self.base/'moved-home');os.rename(self.root/'.staging'/home.name,moved[0]);os.kill(os.getpid(),signal.SIGTERM)
            return real(parent,home)
        with patch.object(snap,'_remove_owned_dir',side_effect=moved_away):
            with self.assertRaises(snap.Terminated) as cm:self.observe(s,c,env,{'pi':[['--version']]})
        self.assertIn('E-probe directory not removed',str(cm.exception));self.assertIn('is gone',str(cm.exception))
        self.assertTrue(moved[0].is_dir())

    # S2B2-R-102: the real C' claude --version hang. A thread stopped at its clone event and woken by exit_group's
    # SIGKILL before the tracer read the new tid (here: PTRACE_GETEVENTMSG held back until after the exit_group) leaves
    # a tracee no event named, stopped at its exit event with the leader a zombie waiting for it. /proc finds it.
    def test_s2b2_fix1_a_tracee_no_clone_stop_named_is_found_continued_and_reaped(self):
        s,c,env=self.standin();s.mode.write_text('lost-clone');real=snap._ptrace
        def late(req,pid,data=0):
            if req==snap.PTRACE_GETEVENTMSG:time.sleep(1)
            return real(req,pid,data)
        with patch.object(snap,'OBSERVE_TIMEOUT',20),patch.object(snap,'_ptrace',side_effect=late):
            o=self.observe(s,c,env,{'pi':[['--help']]})
        x=self.probe(o,'pi','--help')
        self.assertEqual((o['status'],x['status'],x['exit_code']),('PASS','PASS',0),x['failures'])
        self.assertGreaterEqual(x['tracees_found_in_proc'],1)
        self.assertEqual(self.staging_children(),[])
    def test_s2b2_fix1_only_a_new_tracee_s_first_sigstop_is_withheld_and_event_tids_are_checked(self):
        # The stop sequence of one auto-attached thread whose first reported stop is another signal: that signal is
        # delivered, the SIGSTOP after it is the attach stop (withheld), a later SIGSTOP is delivered; a fork/clone
        # message that does not name a task this thread traces (a stale exit code after a SIGKILL wake) is not taken
        # as a tracee: it would be waited for and signalled.
        stopped=lambda sig,event=0:(((event<<8)|sig)<<8)|0x7f
        script={101:[stopped(signal.SIGUSR1),stopped(signal.SIGSTOP),stopped(signal.SIGSTOP),
                     stopped(signal.SIGTRAP,snap.EVENT_CLONE),stopped(signal.SIGTRAP,snap.EVENT_CLONE)]}
        conts=[];messages=[0,102]
        def waitpid(pid,flags):
            q=script.get(pid);return (pid,q.pop(0)) if q else (0,0)
        def ptrace(req,pid,data=0):
            if req==snap.PTRACE_CONT:conts.append((pid,data))
            if req==snap.PTRACE_GETEVENTMSG:return messages.pop(0)
            return 0
        class P:pid=100;returncode=None
        tracer=threading.get_native_id()
        with patch.object(snap.os,'waitpid',side_effect=waitpid),patch.object(snap,'_ptrace',side_effect=ptrace),\
             patch.object(snap,'_tracer_of',side_effect=lambda tid:tracer if tid in (101,102) else 1):
            t=snap._Trace(P(),lambda tid:None);t.live.add(101)
            for _ in range(5):t.poll()
        self.assertEqual(conts,[(101,signal.SIGUSR1),(101,0),(101,signal.SIGSTOP),(101,0),(101,0)])
        self.assertEqual(t.live,{100,101,102})

    # S2B2-R-104: LOCK_SH on <root>/.locks/<id>.lock from before the pre-verify until after the post-verify.
    def lock_watch(self, c):
        lock=self.root/'.locks'/f'{c.name}.lock';seen=[];real=snap.verify_registration
        def watched(path):
            seen.append(lock_state(lock));r=real(path);seen.append(lock_state(lock));return r
        return lock,seen,patch.object(snap,'verify_registration',side_effect=watched)
    def test_s2b2_fix1_observe_holds_the_use_lock_from_the_pre_verify_to_the_post_verify(self):
        s,c,env=self.standin();lock,seen,watch=self.lock_watch(c);real=snap._observe_once;deleted=[]
        def during(*a,**k):
            deleted.append(snap.delete(c,self.root));return real(*a,**k)
        with watch,patch.object(snap,'_observe_once',side_effect=during):
            o=self.observe(s,c,env,{'pi':[['--version']]})
        self.assertEqual(o['status'],'PASS');self.assertEqual(seen,['held']*4)
        self.assertEqual(deleted[0]['status'],'REFUSED');self.assertIn('in use',deleted[0]['reason'])
        self.assertEqual(lock_state(lock),'free');self.assertEqual(snap.verify(c)['result'],'OK')
    def test_s2b2_fix1_probe_holds_the_use_lock_from_the_pre_verify_to_the_post_verify(self):
        s,c,env=self.standin();lock,seen,watch=self.lock_watch(c);real=snap.run_probe;deleted=[]
        def during(*a,**k):
            deleted.append(snap.delete(c,self.root));return real(*a,**k)
        with watch,patch.object(snap,'run_probe',side_effect=during):
            rec,raw=snap.probe_copy(c,'codex',['exec','--help'],env,task='t11s2b2')
        self.assertEqual(rec['exit_code'],0);self.assertEqual(seen,['held']*4)
        self.assertEqual(deleted[0]['status'],'REFUSED');self.assertIn('in use',deleted[0]['reason'])
        self.assertEqual(lock_state(lock),'free')
    def test_s2b2_fix1_observe_and_probe_are_blocked_while_a_delete_holds_the_lock(self):
        s,c,env=self.standin();lock=self.root/'.locks'/f'{c.name}.lock'
        fd=os.open(lock,os.O_RDONLY|os.O_CREAT|os.O_CLOEXEC,0o644);self.addCleanup(os.close,fd);fcntl.flock(fd,fcntl.LOCK_EX)
        n=len(s.calls());spawned=self.spawned()
        with self.assertRaises(snap.Blocked) as cm:self.observe(s,c,env,{'pi':[['--version']]})
        self.assertIn('lock',str(cm.exception))
        with self.assertRaises(snap.Blocked):snap.probe_copy(c,'codex',['exec','--help'],env,task='t11s2b2')
        self.assertEqual((spawned,len(s.calls())),([],n))

    # S2B2-R-105: these tests' temporary directories are outside /tmp.
    def test_s2b2_fix1_the_bundle_temp_dirs_are_outside_tmp(self):
        if scratch_outside_tmp() is None:self.skipTest('no writable scratch parent outside /tmp and the checkouts')
        self.assertFalse(self.base.is_relative_to(Path('/tmp').resolve()),self.base)
        self.assertEqual(self.base.parent,scratch_outside_tmp())

def proc_stat(pid: int) -> tuple[str,int,int]|None:
    """(state, ppid, start time) of a process from /proc/<pid>/stat; None once it is gone (reaped)."""
    try:
        f=Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')',1)[1].decode('ascii').split();return f[0],int(f[1]),int(f[19])
    except (OSError,IndexError,ValueError):return None

class ObserveFix3(Base):
    """S2-b2 fix round 3 (re-reviews, S2B2-R-300, -301, -350, -351): the use lock on the kernel's resolution of the
    snapshot's parent and the verified snapshot a child of that locked root; a descendant made with CLONE_UNTRACED
    fails the probe and is killed (the observer a child subreaper); a fork/clone message naming a task another tracer
    traces never becomes a tracee; fix round 1's defensive branches under test."""
    observed=Observe.observed;probe=Observe.probe
    standin=ObserveFix1.standin;observe=ObserveFix1.observe;spawned=ObserveFix1.spawned;outlived=ObserveFix1.outlived

    # S2B2-R-300 (ADV-9a): <other>/link/../snap-<id> with link -> <root>/sub and an <other>/.locks. A lexical fold of
    # '..' locked <other>/.locks/<id>.lock while verify opened <root>/snap-<id>: a concurrent delete removed the copy.
    def test_s2b2_fix3_a_path_through_a_linked_directory_and_dotdot_locks_the_real_root(self):
        s,c,env=self.standin();other=self.base/'other';(other/'.locks').mkdir(parents=True);(self.root/'sub').mkdir()
        os.symlink(self.root/'sub',other/'link');tricky=other/'link'/'..'/c.name;deleted=[]
        real_once,real_run=snap._observe_once,snap.run_probe
        def deleting(real):
            def during(*a,**k):
                deleted.append(snap.delete(c,self.root));return real(*a,**k)
            return during
        with patch.object(snap,'_observe_once',side_effect=deleting(real_once)):o=self.observe(s,tricky,env,{'pi':[['--version']]})
        with patch.object(snap,'run_probe',side_effect=deleting(real_run)):
            rec,raw=snap.probe_copy(tricky,'codex',['exec','--help'],env,task='t11s2b2')
        self.assertEqual((o['status'],o['snapshot']['path'],rec['exit_code'],rec['snapshot']['path']),('PASS',str(c),0,str(c)))
        self.assertEqual([(d['status'],'in use' in d['reason']) for d in deleted],[('REFUSED',True)]*2,deleted)
        self.assertEqual(os.listdir(other/'.locks'),[]);self.assertEqual(snap.verify(c)['result'],'OK')
    def test_s2b2_fix3_a_snapshot_verified_outside_the_locked_root_is_blocked(self):
        s,c,env=self.standin();elsewhere=self.base/'elsewhere';elsewhere.mkdir();real=snap.verify_registration
        def moved(path):  # verify opened a snapshot that is not under the root locked before it (a parent swapped meanwhile)
            res,reg=real(path);return res|{'path':str(elsewhere/c.name)},reg
        spawned=self.spawned();n=len(s.calls())
        with patch.object(snap,'verify_registration',side_effect=moved):
            for run in (lambda:self.observe(s,c,env,{'pi':[['--version']]}),
                        lambda:snap.probe_copy(c,'codex',['exec','--help'],env,task='t11s2b2')):
                with self.assertRaises(snap.Blocked) as cm:run()
                self.assertIn(f'not a child of the locked root {self.root}',str(cm.exception))
        self.assertEqual((spawned,len(s.calls()),os.listdir(elsewhere)),([],n,[]))

    # S2B2-R-350: a child made with clone3(CLONE_UNTRACED) gets no fork/clone stop and is not traced; the scans find
    # it as the probe's process not traced by this thread: the probe FAILs and it is killed (and reaped: the observer
    # is a child subreaper, so the orphan is its child) before observe returns.
    def untraced_standin(self, kind: str) -> tuple[ElfStandIn,Path,dict,Path]:
        s,c,env=self.standin();pidfile=self.base/f'{kind}.pid';s.mode.write_text(f'{kind}:{pidfile}')
        def cleanup():  # an observer that leaves it running: killed here through a pidfd, once its exe shows it is ours
            if not pidfile.exists():return
            try:fd=os.pidfd_open(int(pidfile.read_text()))
            except OSError:return
            try:
                if os.readlink(f'/proc/{int(pidfile.read_text())}/exe').startswith(str(self.base)+'/'):
                    signal.pidfd_send_signal(fd,signal.SIGKILL);os.waitpid(int(pidfile.read_text()),0)  # an orphan, so our child
            except OSError:pass
            finally:os.close(fd)
        self.addCleanup(cleanup)
        return s,c,env,pidfile
    def untraced(self, kind: str) -> tuple[ElfStandIn,dict,int,float]:
        s,c,env,pidfile=self.untraced_standin(kind)
        t=time.monotonic();o=self.observe(s,c,env,{'pi':[['--help']]});took=time.monotonic()-t
        return s,self.probe(o,'pi','--help')|{'overall':o['status']},int(pidfile.read_text()),took
    def assert_untraced_failed_and_gone(self, x: dict, pid: int, took: float) -> list[dict]:
        self.assertEqual((x['overall'],x['status'],x['exit_code']),('FAIL','FAIL',0),x['failures'])
        bad=[f for f in x['failures'] if f['reason']=='untraced_descendant']
        self.assertEqual([f['pid'] for f in bad],[pid],x['failures'])
        self.assertIsNone(proc_stat(pid),'killed and reaped before observe returned: nothing left running, no zombie')
        self.assertLess(took,8,'killed, not waited for (it sleeps 30 s)');self.assertEqual(self.staging_children(),[])
        return bad
    def test_s2b2_fix3_an_untraced_descendant_holding_stdout_fails_the_probe_and_is_killed(self):
        s,x,pid,took=self.untraced('untraced-hold')
        bad=self.assert_untraced_failed_and_gone(x,pid,took)
        self.assertEqual([e['class'] for e in bad[0]['exes']],['K1'],bad)  # the forked C' node, never exec'd
    def test_s2b2_fix3_an_untraced_descendant_closing_stdio_and_executing_outside_the_closure_fails_and_is_killed(self):
        s,x,pid,took=self.untraced('untraced-escape')
        bad=self.assert_untraced_failed_and_gone(x,pid,took)
        self.assertIn({'path':str(s.outside),'class':'K4b'},bad[0]['exes'],bad)

    def test_s2b2_fix3_an_untraced_descendant_no_pidfd_pins_is_never_signalled_and_fails_observe(self):
        # pidfd_open failing (not ESRCH): the process stays a failure and is reported left, never signalled by its pid.
        with patch.object(snap.os,'pidfd_open',side_effect=OSError(errno.ENOSYS,'Function not implemented')),\
             patch.object(snap,'REAP_TIMEOUT',0.5),patch.object(snap,'READER_GRACE',0.5,create=True):
            with self.assertRaises(snap.MakeFailed) as cm:self.untraced('untraced-hold')
        self.assertIn('"untraced": true',str(cm.exception));self.assertIn('pidfd_open: Function not implemented',str(cm.exception))
        self.assertTrue(alive(int((self.base/'untraced-hold.pid').read_text())),'never signalled without a pidfd')
        self.assertEqual(self.staging_children(),[])

    # S2B2-R-351: a fork/clone message naming a live task that another tracer traces (a stale message read after a
    # SIGKILL wake can name any tid) is not this thread's tracee: never added, waited for or signalled.
    def test_s2b2_fix3_an_event_message_naming_a_task_another_tracer_traces_is_never_waited_for_or_signalled(self):
        stopped=lambda sig,event=0:(((event<<8)|sig)<<8)|0x7f
        foreign=4242;tracer=threading.get_native_id();waited=[];signalled=[];messages=[foreign,foreign]
        script={101:[stopped(signal.SIGTRAP,snap.EVENT_CLONE),stopped(signal.SIGTRAP,snap.EVENT_FORK)]}
        def waitpid(pid,flags):
            waited.append(pid);q=script.get(pid);return (pid,q.pop(0)) if q else (0,0)
        def ptrace(req,pid,data=0):
            return messages.pop(0) if req==snap.PTRACE_GETEVENTMSG else 0
        record=lambda how:lambda *a:signalled.append((how,*a))  # nothing is sent: the tids here are made up
        class P:pid=100;returncode=None
        with patch.object(snap.os,'waitpid',side_effect=waitpid),patch.object(snap,'_ptrace',side_effect=ptrace),\
             patch.object(snap.os,'waitid',return_value=None),\
             patch.object(snap,'_tracer_of',side_effect=lambda tid:tracer if tid in (100,101) else 77 if tid==foreign else None),\
             patch.object(snap._Trace,'scan',lambda self:set()),patch.object(snap,'REAP_TIMEOUT',0.05),\
             patch.object(snap.os,'kill',side_effect=record('kill')),patch.object(snap.os,'killpg',side_effect=record('killpg')),\
             patch.object(snap.signal,'pidfd_send_signal',side_effect=record('pidfd')):
            t=snap._Trace(P(),lambda tid:None);t.live.add(101)
            for _ in range(4):t.poll()
            self.assertEqual(t.live,{100,101})
            self.assertIn('tracees left',t.finish())
        self.assertNotIn(foreign,waited);self.assertEqual([x for x in signalled if foreign in x[1:2]],[])
        self.assertIn(('kill',101,signal.SIGKILL),signalled)

    # S2B2-R-301: fix round 1's defensive branches (updated for DC-FLAKE68 A5: in-flight MakeFailed keeps residual + SIGTERM).
    def test_s2b2_fix3_a_deferred_signal_keeps_the_tracees_left_after_the_cleanup(self):
        s,c,env=self.standin();gc=self.base/'gc.pid';self.outlived(s,gc);real=snap._Trace.finish
        residual='tracees left 10 s after SIGKILL: [stand-in residual]'
        def finishing(trace):
            real(trace);os.kill(os.getpid(),signal.SIGTERM);return residual
        with patch.object(snap,'OUTLIVE',1,create=True),patch.object(snap._Trace,'finish',finishing):
            with self.assertRaises(snap.MakeFailed) as cm:self.observe(s,c,env,{'pi':[['--help']]})
        self.assertIn(residual,str(cm.exception))
        self.assertIn('SIGTERM',str(cm.exception))
        self.assertFalse(alive(int(gc.read_text())));self.assertEqual(self.staging_children(),[])
    def test_s2b2_fix3_the_use_lock_refuses_a_fifo_a_symlink_a_missing_locks_and_a_bad_name(self):
        s,c,env=self.standin();lock=self.root/'.locks'/f'{c.name}.lock';spawned=self.spawned();n=len(s.calls())
        def blocked(path: Path, why: str) -> None:
            for run in (lambda:self.observe(s,path,env,{'pi':[['--version']]}),
                        lambda:snap.probe_copy(path,'codex',['--version'],env,task='t11s2b2')):
                with self.assertRaises(snap.Blocked) as cm:run()
                self.assertIn(why,str(cm.exception))
        if os.path.lexists(lock):lock.unlink()
        os.mkfifo(lock);blocked(c,f'.locks/{c.name}.lock is not a regular file');lock.unlink()
        target=self.base/'lock-target';os.symlink(target,lock)
        blocked(c,f'.locks/{c.name}.lock: Too many levels of symbolic links');self.assertFalse(os.path.lexists(target));lock.unlink()
        (self.base/'no-locks'/c.name).mkdir(parents=True);blocked(self.base/'no-locks'/c.name,'(not a snapshot root)')
        blocked(self.base/'snap-1-x','is not a snap-<yyyymmdd>-<12 hex> name')
        self.assertEqual((spawned,len(s.calls())),([],n));self.assertEqual(snap.verify(c)['result'],'OK')
    def test_s2b2_fix3_stdout_held_outside_the_trace_fails_after_one_reader_grace_period(self):
        # Every descendant is gone but a process outside the trace (here this test) holds the probe's stdout: the
        # readers are given READER_GRACE s together, then observe fails rather than block.
        s,c,env=self.standin();held=[];real=subprocess.Popen
        def popen(*a,**k):
            p=real(*a,**k)
            if k.get('start_new_session'):held.append(os.open(f'/proc/{p.pid}/fd/1',os.O_WRONLY|os.O_CLOEXEC))
            return p
        self.addCleanup(lambda:[os.close(fd) for fd in held])
        t=time.monotonic()
        with patch.object(snap,'READER_GRACE',0.5,create=True),patch.object(snap.subprocess,'Popen',side_effect=popen):
            with self.assertRaises(snap.MakeFailed) as cm:self.observe(s,c,env,{'pi':[['--version']]})
        took=time.monotonic()-t
        self.assertIn('held outside the trace',str(cm.exception));self.assertEqual(len(held),1)
        self.assertLess(took,4,'one grace period for both readers together');self.assertEqual(self.staging_children(),[])

class Flake68Fix4b(Base):
    """FL68-F4-LEAD-2 (DC-FLAKE68 Amendment 4 D1, D4): a /proc scan meets an untraced process no pidfd can be opened on
    while the probe's root still runs. The stand-in's root does not exit before that pin was refused, so the order is
    fixed by the test and not by the machine's load."""
    standin=ObserveFix1.standin;spawned=ObserveFix1.spawned;untraced_standin=ObserveFix3.untraced_standin
    def refused(self, kind: str, then, *, bound: float=0.5) -> tuple[snap.MakeFailed,int,list]:
        """observe of the stand-in `kind` with every pidfd_open refused (ENOSYS); then(pid, pidfile) runs at the first
        refusal. What observe raised, the untraced process's pid and every signal sent by number (signal 0 left out). `bound`
        is the session's time to be empty: short where the process stays and all of it is waited out."""
        s,c,env,pidfile=self.untraced_standin(kind);pinned=[];sent=[]
        def refuse(pid,flags=0):
            pinned.append(pid)
            if len(pinned)==1:then(pid,pidfile)
            raise OSError(errno.ENOSYS,'Function not implemented')
        def by_number(how,real):
            def send(number,sig):
                if sig:sent.append((how,number,signal.Signals(sig).name))
                return real(number,sig)
            return send
        with patch.object(snap.os,'pidfd_open',side_effect=refuse),patch.object(snap,'GROUP_EMPTY_TIMEOUT',bound),\
             patch.object(snap,'_sys_kill',side_effect=by_number('kill',os.kill)),\
             patch.object(snap,'_sys_killpg',side_effect=by_number('killpg',os.killpg)):
            with self.assertRaises(snap.MakeFailed) as cm:
                snap.observe_snapshot(c,env,task='t11s2b2',user_home=str(s.home),probes={'pi':[['--help']]})
        pid=int(pidfile.read_text());self.assertEqual(set(pinned),{pid});self.assertEqual(self.staging_children(),[])
        return cm.exception,pid,sent
    def named(self, message: str) -> list[dict]:
        """The untraced entries of every diagnosis in `message`."""
        out=[];at=message.find('[{')
        while at>=0:
            found,end=json.JSONDecoder().raw_decode(message,at);out+=[e for e in found if e.get('untraced')];at=message.find('[{',end)
        return out
    def test_flake68_fix4b_lead2_a_pin_refused_while_the_root_runs_names_the_process_left_running(self):
        # The root exits by itself right after the refused pin, so the process is the same one, left running, as in
        # test_s2b2_fix3_an_untraced_descendant_no_pidfd_pins_...: never signalled, and named as untraced with its exe
        # and the reason. Ending the run at the refusal killed the root's group and the process with it.
        e,pid,sent=self.refused('untraced-wait',lambda pid,pidfile:Path(f'{pidfile}.go').touch());left=self.named(str(e))
        self.assertEqual((alive(pid),sent,sorted({x['tid'] for x in left})),(True,[],[pid]),str(e))
        self.assertEqual(left[0]['exes'],[os.readlink(f'/proc/{pid}/exe')])
        self.assertIn('pidfd_open: Function not implemented: not signalled',left[0]['last_stop'])
        self.assertIn(f'pidfd_open failed: errno={errno.ENOSYS} (Function not implemented) for pid {pid}',str(e))
    def test_flake68_fix4b_lead2_a_signal_after_a_refused_pin_keeps_the_failure_and_the_group_ends(self):
        # The refused pin has failed the run before the signal came (C11). The root still runs: its group, which the
        # unreaped root pins, is ended by number, and the process that no pidfd pins with it; nothing is left to name.
        e,pid,sent=self.refused('untraced-wait',lambda pid,pidfile:os.kill(os.getpid(),signal.SIGTERM),bound=5.0)
        self.assertIsNone(proc_stat(pid),'ended with the group of the unreaped root and reaped')
        self.assertIn(f'pidfd_open failed: errno={errno.ENOSYS} (Function not implemented) for pid {pid}',str(e))
        self.assertIn('SIGTERM',' '.join([str(e),*getattr(e,'__notes__',())]))
        self.assertTrue(any(x[0]=='killpg' for x in sent),sent);self.assertNotIn(pid,[x[1] for x in sent])
        self.assertEqual(self.named(str(e)),[])
    def test_flake68_fix4b_lead2_a_later_permanent_error_ranks_after_the_refused_pin_and_the_process_is_named(self):
        # The process left the root's session, so nothing ends it. Its stat fails once (EIO) in the scan after the refused
        # pin, with the root running: that ends the run. The first error stays first (D4), the root is ended, the process
        # is not taken for gone (D1), is named with its exe and the reason, and is not signalled.
        armed=[];reads=[];real=snap._sys_proc_read
        def read(path):
            if armed and path==f'/proc/{armed[0]}/stat':
                reads.append(path)  # 1: the pin's own second look at the process, 2: the next scan
                if len(reads)==2:raise OSError(errno.EIO,'Input/output error')
            return real(path)
        with patch.object(snap,'_sys_proc_read',side_effect=read):e,pid,sent=self.refused('untraced-setsid',lambda pid,pidfile:armed.append(pid))
        text=str(e);first=f'pidfd_open failed: errno={errno.ENOSYS} (Function not implemented) for pid {pid}'
        later=f'stat failed: errno={errno.EIO} (Input/output error) for pid {pid}'
        self.assertIn(first,text);self.assertIn(later,text);self.assertLess(text.index(first),text.index(later),text)
        left=self.named(text);self.assertEqual((alive(pid),sorted({x['tid'] for x in left})),(True,[pid]),text)
        self.assertEqual(left[0]['exes'],[os.readlink(f'/proc/{pid}/exe')])
        self.assertIn('pidfd_open: Function not implemented: not signalled',left[0]['last_stop']);self.assertNotIn(pid,[x[1] for x in sent])
    def test_flake68_fix4b_lead2_an_error_reading_the_roots_start_never_hides_an_untraced_process(self):
        # An orphan is the probe's by the root's start time. The one read of it, right after the spawn, fails once: EMFILE
        # is retried and the process found as ever; EIO fails the call by name. Passed over, the process was nobody's
        # and the probe PASSed. No scan comes before the root has gone, the order of a busy machine.
        for err in (errno.EMFILE,errno.EIO):
            with self.subTest(errno.errorcode[err]):
                home=self.base;self.addCleanup(setattr,self,'base',home)
                self.base=home/errno.errorcode[err];self.base.mkdir();self.root=self.base/'snaps'
                s,c,env,pidfile=self.untraced_standin('untraced-escape');roots=self.spawned();hits=[];real=snap._sys_proc_read
                def read(path):
                    if roots and path==f'/proc/{roots[0]}/stat' and not hits:
                        hits.append(path);raise OSError(err,os.strerror(err))
                    return real(path)
                o=failure=None
                with patch.object(snap,'_sys_proc_read',side_effect=read),patch.object(snap,'SCAN_EVERY',float('inf')):
                    try:o=snap.observe_snapshot(c,env,task='t11s2b2',user_home=str(s.home),probes={'pi':[['--help']]})
                    except snap.MakeFailed as e:failure=str(e)
                pid=int(pidfile.read_text());self.assertEqual(len(hits),1)
                self.assertIsNone(proc_stat(pid),'killed and reaped before observe ended');self.assertEqual(self.staging_children(),[])
                if err==errno.EIO:
                    self.assertIn(f'stat failed: errno={err} ({os.strerror(err)}) for pid {roots[0]}',str(failure),o and o['status']);continue
                self.assertIsNone(failure)
                self.assertEqual([(x['status'],[(f['reason'],f['pid']) for f in x['failures']]) for x in o['probes']],
                                 [('FAIL',[('untraced_descendant',pid)])])

class Flake68Fix4c(Base):
    """FL68-R-500 (DC-FLAKE68 C2, D1, D4): the /proc listing of the observe run's own scans fails, in _Trace.run's loop or
    in its deadline branch. The fault is injected at the tool's _sys_proc_listdir seam while the real _Trace.run runs (a
    permanent one also at every listing after it, finish()'s included), so the scan that meets it is fixed by the test and
    not by the machine's load. The fault matrix stubs _Trace.run (test_snapshot_faults.py), so this call site is here."""
    standin=ObserveFix1.standin
    def observed(self, s, c, env, fault: Callable[[int],int|None], *, sticky: bool=False, at_the_deadline: bool=False,
                 once_gone: bool=False) -> dict:
        """observe of `pi --version`. fault(n): the errno the n-th /proc listing inside _Trace.run raises, None to list.
        `sticky`: every listing after the first fault raises it too, wherever it comes from. `at_the_deadline`: the run
        starts with its deadline passed (OBSERVE_TIMEOUT 0 inside the run only), so its first pass ends in the deadline
        branch. `once_gone`: only the listings made when the run has no live tracee left count, the scans that can end
        it. What observe returned or raised, the faults raised, the listings counted, the probe roots."""
        roots=[];inside=[];listed=[];raised=[]
        real_run,real_list,real_popen=snap._Trace.run,snap._sys_proc_listdir,subprocess.Popen
        def run(trace,*a,**k):
            inside.append(trace)
            try:
                with patch.object(snap,'OBSERVE_TIMEOUT',0) if at_the_deadline else contextlib.nullcontext():return real_run(trace,*a,**k)
            finally:inside.pop()
        def listdir(path):
            if path=='/proc':
                counted=bool(inside) and not (once_gone and inside[-1].live)
                if counted:listed.append(path)
                err=raised[0] if sticky and raised else fault(len(listed)) if counted else None
                if err is not None:raised.append(err);raise OSError(err,os.strerror(err))
            return real_list(path)
        def popen(*a,**k):
            p=real_popen(*a,**k)
            if k.get('start_new_session'):roots.append((p.pid,proc_stat(p.pid)))
            return p
        def cleanup():  # a root observe left: SIGKILL through a pidfd once its start time shows it is the same process
            for pid,st in roots:
                with contextlib.suppress(OSError):
                    fd=os.pidfd_open(pid)
                    try:
                        now=proc_stat(pid)
                        if st is not None and now is not None and now[2]==st[2]:signal.pidfd_send_signal(fd,signal.SIGKILL);os.waitpid(pid,0)
                    finally:os.close(fd)
        self.addCleanup(cleanup)
        o=failure=None;t=time.monotonic()
        with patch.object(snap._Trace,'run',run),patch.object(snap,'_sys_proc_listdir',listdir),\
             patch.object(snap.subprocess,'Popen',side_effect=popen),patch.object(snap,'GROUP_EMPTY_TIMEOUT',0.5),\
             patch.object(snap,'REAP_TIMEOUT',0.5),patch.object(snap,'READER_GRACE',0.5,create=True):
            try:o=snap.observe_snapshot(c,env,task='t11s2b2',user_home=str(s.home),probes={'pi':[['--version']]})
            except Exception as e:failure=e
        return {'result':o,'failure':failure,'took':time.monotonic()-t,'raised':raised,'listed':len(listed),'roots':roots}
    def assert_ended(self, x: dict) -> None:
        """Every probe root reaped (gone, or its pid another process's) and the staging area empty."""
        self.assertEqual(len(x['roots']),1,x['roots'])
        for pid,st in x['roots']:
            now=proc_stat(pid);self.assertTrue(now is None or st is None or now[2]!=st[2],f'root {pid} left: {now}')
        self.assertEqual(self.staging_children(),[])
    def assert_named(self, e: BaseException|None) -> str:
        """A MakeFailed with no OSError in flight under it or in its message: the text."""
        self.assertIsInstance(e,snap.MakeFailed,f'{type(e).__name__}: {e}')
        chain=[];at=e
        while at is not None and len(chain)<8:chain.append(at);at=at.__cause__ or at.__context__
        self.assertEqual([f'{type(x).__name__}: {x}' for x in chain if isinstance(x,OSError)],[],'an OSError was in flight')
        self.assertNotIn('[Errno',str(e));return str(e)
    def test_flake68_fix4c_r500_one_transient_listing_error_in_the_run_is_retried_and_observe_ends_as_without_it(self):
        # The run's first listing fails once (EMFILE): that scan is incomplete, proves nothing, and the next pass lists
        # again (C2). The observe then ends as the same observe without the fault. Before: a bare OSError.
        s,c,env=self.standin();control=self.observed(s,c,env,lambda n:None)
        x=self.observed(s,c,env,lambda n:errno.EMFILE if n==1 else None)
        self.assertIsNone(control['failure'],control['failure']);self.assertEqual(control['raised'],[])
        self.assertIsNone(x['failure'],f'{type(x["failure"]).__name__}: {x["failure"]}')
        self.assertEqual(x['raised'],[errno.EMFILE]);self.assertGreaterEqual(x['listed'],2,'the run did not list /proc again')
        summary=lambda o:(o['status'],[(p['agent'],p['argv'],p['status'],p['exit_code'],p['failures']) for p in o['probes']])
        self.assertEqual(summary(x['result']),summary(control['result']));self.assertEqual(x['result']['status'],'PASS')
        self.assert_ended(x)
    def test_flake68_fix4c_r500_a_permanent_listing_error_in_the_run_fails_named_never_as_a_bare_oserror(self):
        # EIO from the run's first listing on, finish()'s listings included: no pid is known, so the failure is the
        # listing's, named with its errno (D1), by the run's own failure and first (D4); the root is ended and reaped
        # inside the bound. Before: a bare OSError in flight, the outcome 'OSError: [Errno 5] ...' without the probe.
        s,c,env=self.standin();x=self.observed(s,c,env,lambda n:errno.EIO,sticky=True);text=self.assert_named(x['failure'])
        self.assertEqual(x['listed'],1,'the run ended at its first listing');self.assertEqual(set(x['raised']),{errno.EIO})
        self.assertRegex(text,rf'^(MakeFailed: )?bin/pi --version: /proc listing failed: errno={errno.EIO} \({os.strerror(errno.EIO)}\)')
        self.assertLess(x['took'],15,'the drains spend 0.5 s each; the rest ends at its first success');self.assert_ended(x)
    def test_flake68_fix4c_r500_a_listing_error_at_the_runs_deadline_keeps_the_timeout_diagnosis(self):
        # Every listing inside the run fails (EMFILE) and its deadline has passed when it starts: the first pass reaches
        # the deadline branch, whose own scan fails too. The failure is the timeout with its tracees, and the listing that
        # could not be read is named after them (C2: at the bound the step fails naming the errno). Before: a bare
        # OSError from either scan.
        s,c,env=self.standin();x=self.observed(s,c,env,lambda n:errno.EMFILE,at_the_deadline=True);text=self.assert_named(x['failure'])
        self.assertGreaterEqual(x['listed'],1);self.assertEqual(len(x['raised']),x['listed'])
        listing=f'/proc listing failed: errno={errno.EMFILE} ({os.strerror(errno.EMFILE)})'
        self.assertIn('bin/pi --version: did not exit within 0 s; tracees: [',text);self.assertIn(listing,text)
        self.assertLess(text.index('tracees: ['),text.index(listing),text);self.assert_ended(x)
    def test_flake68_fix4c_r500_a_listing_that_fails_when_every_tracee_has_gone_never_ends_the_run(self):
        # The scan that would end the run, every tracee gone, cannot list /proc once (EMFILE). An incomplete scan never
        # counts as an empty one (C2): the run lists again before it ends, and observe ends as ever. A run that took the
        # failed listing for an empty scan would end there, one listing short. Before: a bare OSError.
        s,c,env=self.standin();x=self.observed(s,c,env,lambda n:errno.EMFILE if n==1 else None,once_gone=True)
        self.assertIsNone(x['failure'],f'{type(x["failure"]).__name__}: {x["failure"]}')
        self.assertEqual(x['raised'],[errno.EMFILE]);self.assertGreaterEqual(x['listed'],2,'the run ended on the failed listing')
        self.assertEqual((x['result']['status'],[p['status'] for p in x['result']['probes']]),('PASS',['PASS']));self.assert_ended(x)

class Flake51CleanupKill(unittest.TestCase):
    """FLAKE-51: a cleanup checks alive() and then sends SIGKILL; the process can exit in between (T10 client run 2's
    bundle: ProcessLookupError from test_record.BoundedStop's cleanup). A process already gone is what the cleanup
    wants; every other error of the signal still raises."""
    def test_flake51_a_process_gone_before_the_cleanup_signal_is_not_an_error(self):
        with patch.object(os,'kill',side_effect=ProcessLookupError(errno.ESRCH,'No such process')) as kill:
            sigkill_gone_ok(4242)
        kill.assert_called_once_with(4242,signal.SIGKILL)
    def test_flake51_any_other_signal_error_still_raises(self):
        with patch.object(os,'kill',side_effect=PermissionError(errno.EPERM,'Operation not permitted')):
            with self.assertRaises(PermissionError):sigkill_gone_ok(4242)
    def test_flake51_no_test_signals_a_process_its_own_liveness_check_found_without_tolerating_it_gone(self):
        # FLK5152-R-103: over every Python file of tests/bundle and tests/fixtures, by syntax (comments and strings
        # do not count, a call split over lines does).
        hits=[f'{path.relative_to(ROOT)}:{n}' for d in ('tests/bundle','tests/fixtures')
              for path in sorted((ROOT/d).rglob('*.py')) for n in check_then_signal_lines(path.read_text())]
        self.assertEqual(hits,[],'tolerate ESRCH (sigkill_gone_ok, or a ProcessLookupError handler) after a liveness check')
    def assert_lines(self,source,lines):
        self.assertEqual(check_then_signal_lines(textwrap.dedent(source)),lines,source)
    def test_flake51_check_then_signal_cases(self):
        # The patterns round 1 named: a check kept in a name, a kill(pid, 0) probe, an early return on ended(), a
        # killpg, a call split over lines, a check in a lambda's `and`, signal_owned (it asserts the identity again).
        self.assert_lines('''
            def f(pid):
                still=alive(pid)
                if still:os.kill(pid,signal.SIGKILL)
            ''',[4])
        self.assert_lines('''
            try:os.kill(pid,0);up=True
            except ProcessLookupError:up=False
            if up:os.kill(pid,signal.SIGKILL)
            ''',[4])
        self.assert_lines('''
            def end(self):
                if self.ended(pid,start):return
                os.kill(pid,
                        signal.SIGTERM)
            ''',[4])
        self.assert_lines('''
            def f(pid):
                if alive_as(pid,start):os.killpg(pid,signal.SIGKILL)
            ''',[3])
        self.assert_lines('self.addCleanup(lambda:alive(pid) and os.kill(pid,signal.SIGKILL))\n',[1])
        self.assert_lines('''
            def f(self,record):
                if self.same_process(record):
                    try:self.signal_owned(record,signal.SIGKILL)
                    except ProcessLookupError:pass
            ''',[4])
    def test_flk5152_r301_only_the_protected_body_tolerates_a_signal_error(self):
        self.assert_lines("""
            if alive(pid):
                try:work()
                except ProcessLookupError:os.kill(pid,sig)
                else:os.kill(pid,sig)
                finally:os.kill(pid,sig)
            """,[4,5,6])
        self.assert_lines('if alive(pid):\n    with suppress(ProcessLookupError,os.kill(pid,sig)):pass\n',[2])
        self.assert_lines('''
            try:
                def later():
                    if alive(pid):os.kill(pid,sig)
            except ProcessLookupError:pass
            later()
            ''',[4])
        self.assert_lines('''
            with suppress(ProcessLookupError):
                later=lambda:alive(pid) and os.kill(pid,sig)
            later()
            ''',[3])
    def test_flk5152_r301_reraising_does_not_tolerate_the_signal_error(self):
        self.assert_lines('''
            if alive(pid):
                try:os.kill(pid,sig)
                except ProcessLookupError:raise
            ''',[3])
    def test_flk5152_r301_a_check_in_a_lambda_does_not_belong_to_an_outer_assertion(self):
        self.assert_lines('self.assertTrue((lambda:alive(pid) and os.kill(pid,sig))())\n',[1])
    def test_flake51_tolerated_or_unchecked_signals_are_not_hits(self):
        self.assert_lines('''
            def f(pid):
                if alive(pid):sigkill_gone_ok(pid)
                if alive(pid):
                    try:os.kill(pid,signal.SIGKILL)
                    except ProcessLookupError:pass
                if ended(pid,start):return
                with contextlib.suppress(ProcessLookupError):os.kill(pid,signal.SIGTERM)
            ''',[])
        # A kill that is the test's own step after an assertion that the process is alive: an ESRCH there is a
        # finding. A check that only appears in a comment or a string, a thread's is_alive, a signal before the
        # check, and a probe with signal 0 are not hits either.
        self.assert_lines('''
            def g(self,pid,t):
                os.kill(pid,signal.SIGTERM)  # if alive(pid)
                self.assertTrue(alive(pid));os.kill(pid,signal.SIGKILL)
                assert same_process(r);os.kill(pid,signal.SIGKILL)
                if t.is_alive():os.kill(pid,signal.SIGKILL)
                if 'alive(pid)':os.kill(pid,signal.SIGKILL)
                os.kill(pid,0)
            ''',[])
        self.assert_lines('''
            def h(self,record):
                if self.same_process(record):
                    try:self.signal_owned(record,signal.SIGKILL)
                    except (ProcessLookupError,AssertionError):pass
            ''',[])

class Flake52ProcNameText(unittest.TestCase):
    """FLAKE-52: no Python file of the repository decodes another process's /proc stat, comm or status as UTF-8 text:
    the kernel copies a process's self-chosen name into all three unescaped, and a name need not be UTF-8. Reads of
    /proc/self/ are the reader's own interpreter's name and stay as they are. A text read of these files through a
    variable path is not visible here; the m4measure proc helpers have behavioural tests (Flake52ProcNames)."""
    def test_flake52_no_python_file_reads_a_proc_name_file_as_text(self):
        hits=[]
        for path in sorted(ROOT.rglob('*.py')):
            rel=path.relative_to(ROOT)
            if any(part.startswith('.') or part in ('target','node_modules') for part in rel.parts[:-1]):continue
            hits+=[f'{rel}:{n}' for n in proc_name_text_lines(path.read_text(errors='replace'))]
        self.assertEqual(hits,[],'read /proc/<pid>/{stat,comm,status} as bytes (FLAKE-52)')
    def test_flake52_the_own_process_exemption_does_not_cover_a_path_that_leaves_proc_self(self):
        # FLK5152-R-202: /proc/self/../<pid>/ names another process. (The file names are joined in so that this
        # file's own source holds no such read.)
        stat,status,comm='stat','stat'+'us','comm'
        self.assertEqual(proc_name_text_lines(f"open('/proc/self/../42/{stat}')\nPath('/proc/self/./../42/{status}').read_text()\n"),[1,2])
        self.assertEqual(proc_name_text_lines(f"open('/proc/self/{stat}')\nPath('/proc/self/task/7/{comm}').read_text()\n"),[])
        self.assertEqual(proc_name_text_lines(f"open(f'/proc/{{pid}}/{stat}')\nPath(f'/proc/{{pid}}/{comm}').read_text()\n"),[1,2])

class Flake77ExitDead(unittest.TestCase):
    def test_flake77_alive_treats_exit_dead_as_gone(self):
        """State X is EXIT_DEAD, the same as a zombie: `alive` is false (rss_poll.py accepts Z and X)."""
        line = b'1 (cmd) X 1 0 0 0 -1 0 0 0 0 0 0 0 0 0 0 0 0 0 7\n'
        with patch.object(Path, 'read_bytes', return_value=line):
            self.assertFalse(alive(123), 'state X is exit-dead, the same as a zombie')


if __name__=='__main__':unittest.main()
