"""ADR-045 S2-b: tools/agent_snapshot.py (make / verify / delete, root rule, snapshot.json) and preflight
--agent-snapshot, with stand-in installation trees. Synthetic: no real agent installation is read or run."""
import fcntl,hashlib,json,os,re,signal,stat,subprocess,sys,tempfile,unittest
from pathlib import Path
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

def make_writable(path: Path) -> None:
    """Test cleanup of a read-only tree the tool left on purpose."""
    if not path.exists():return
    for d,dirs,files in os.walk(path):os.chmod(d,0o755)

class Base(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix='hoh-snap-test-');self.addCleanup(self.cleanup)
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
        with tempfile.TemporaryDirectory(prefix='hoh-snap-root-') as d:
            dev=Path(d).resolve();main=dev/'hoh';wt=dev/'hoh-wt/x'
            self.git('init','-q',str(main));self.git('-C',str(main),'-c','user.email=t@invalid.example','-c','user.name=t','commit','-q','--allow-empty','-m','x')
            self.git('-C',str(main),'worktree','add','-q',str(wt))
            want=dev/'hoh-agent-snapshots'
            self.assertEqual(snap.snapshot_root({},main),want)
            self.assertEqual(snap.snapshot_root({},wt),want)
    def test_t11s2b_no_git_and_no_env_is_blocked(self):
        with tempfile.TemporaryDirectory(prefix='hoh-snap-root-') as d:
            with self.assertRaises(snap.Blocked) as c:snap.snapshot_root({},Path(d))
            self.assertIn('HOH_AGENT_SNAPSHOT_ROOT',str(c.exception))
    def test_t11s2b_make_refuses_a_root_in_a_checkout_or_under_tmp(self):
        self.assertTrue(snap.root_problems(ROOT/'snaps'))
        self.assertTrue(snap.root_problems(Path('/tmp/hoh-agent-snapshots')))
        self.assertTrue(snap.root_problems(Path('relative')))
        self.assertEqual(snap.root_problems(ROOT.parent/'hoh-agent-snapshots-test-only'),[])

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
        def stray(fd):
            write(Path(f'/proc/self/fd/{fd}').resolve()/'stray','not registered');real(fd)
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
    def test_t11s2b_modified(self):
        cases={
            'entry point missing':('bin/claude',lambda p:os.unlink(p)),
            'link retargeted':('bin/codex',lambda p:(os.unlink(p),os.symlink('../node/bin/node',p))),
            'bytes changed':('node/bin/node',lambda p:(os.chmod(p,0o755),p.write_text('#!/bin/sh\n'),os.chmod(p,0o555))),
            'write bit restored':('node/bin/node',lambda p:os.chmod(p,0o755)),
            'extra entry':('bin/extra',lambda p:write(p,'x',0o444)),
            'snapshot.json writable':('snapshot.json',lambda p:os.chmod(p,0o644)),
            'snapshot.json hard link':('snapshot.json',lambda p:os.link(p,p.parent/'node/bin/../../sj-twin')),
            'agent missing from the registration':('snapshot.json',lambda p:(os.unlink(p),write(p,json.dumps(drop_agent(json.loads(Path(str(self.c)+'.json-orig').read_text()))),0o444))),
            'snapshot.json id':('snapshot.json',lambda p:(os.unlink(p),write(p,json.dumps({**json.loads(Path(str(self.c)+'.json-orig').read_text()),'snapshot_id':'snap-20260101-'+self.r['closure_sha256'][:12]}),0o444))),
        }
        Path(str(self.c)+'.json-orig').write_text((self.c/'snapshot.json').read_text())
        for i,(name,(rel,fn)) in enumerate(cases.items()):
            with self.subTest(name):
                c=Path(snap.make(self.root,self.s.environ,task='t11s2b',now='2026-02-%02d'%(i+1))['path'])
                self.c=c;Path(str(c)+'.json-orig').write_text((c/'snapshot.json').read_text())
                self.edit(rel,fn)
                v=snap.verify(c);self.assertEqual(v['result'],'MODIFIED',(name,v))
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
    def test_t11s2b_a_new_entry_during_deletion_stops_with_counts_and_keeps_snapshot_json(self):
        def stray(path):
            d=path/'pi';os.chmod(d,0o755);write(d/'stray','x',0o444)
        r=snap.delete(self.c,self.root,on_prescanned=stray)
        self.assertEqual(r['status'],'PARTIAL',r);self.assertIn('pi/stray',r['reason'])
        self.assertTrue((self.c/'snapshot.json').exists());self.assertGreater(r['remaining'],0)
        self.assertEqual(r['deleted']+r['remaining'],len(json.loads((self.c/'snapshot.json').read_text())['manifest'])+1)
        self.assertNotEqual(snap.verify(self.c)['result'],'OK')
    def test_t11s2b_a_locks_symlink_is_refused_not_a_crash(self):
        os.rmdir(self.root/'.locks');os.symlink(str(self.base),self.root/'.locks')
        self.assertIn('.locks',self.refused(self.c)['reason'])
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

if __name__=='__main__':unittest.main()
