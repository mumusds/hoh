#!/usr/bin/env python3
"""Probe versions/help without claiming auth or executing model requests by default.

With --agent-snapshot <C'> (or HOH_AGENT_SNAPSHOT) the claude/codex/pi and node probes come from the snapshot's
registration after `tools/agent_snapshot.py verify` says OK; none of those CLIs and neither grok nor agy runs
(docs/adr/ADR-045.md decision 9)."""
from __future__ import annotations
import argparse,json,os,platform,shutil,subprocess,sys
from pathlib import Path
from common import ROOT,atomic_json,flag_supported,sha256,utcnow
from agent_task import REQUIRED
from agent_snapshot import AGENTS as SNAPSHOT_AGENTS,verify_registration

# Which checks and agents the C' environment block describes (ADR-045 decision 9, S2D-F-205).
SNAPSHOT_SCOPE={'checks':['adapter-live','independent-qa','independent-review'],'agents':list(SNAPSHOT_AGENTS),
                'out_of_scope':{'grok':'bootstrap helper, not a product agent','agy':'bootstrap helper, not a product agent'}}

def probe(name,args=None):
    path=shutil.which(name)
    if not path:return {'available':False,'error':'NOT_INSTALLED'}
    try:
        p=subprocess.run([name]+(args or ['--version']),stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=20)
        return {'available':p.returncode==0,'path':path,'exit_code':p.returncode,'text':p.stdout.decode('utf-8','replace').strip()}
    except (OSError,subprocess.TimeoutExpired) as e:return {'available':False,'path':path,'error':str(e)}

def from_snapshot(verified: dict, reg: dict) -> dict:
    """The probes a run on the snapshot's PATH would record, read from its registration; nothing is executed."""
    base=Path(verified['path']);out={}
    for a in SNAPSHOT_AGENTS:
        ag=reg['agents'][a];pr=reg['probes'][a];code=pr['version']['exit_code']
        out[a]={'available':code==0,'path':str(base/ag['launcher_relpath']),'exit_code':code,'text':ag['version_line']}
        h=pr['help']['exec_help' if a=='codex' else 'help']
        out[a+'_capabilities']={'available':h['exit_code']==0 and not pr['missing_flags'],'path':str(base/ag['launcher_relpath']),
                                'exit_code':h['exit_code'],'text':h['help_text'],'missing_flags':list(pr['missing_flags'])}
    node=reg['node']
    out['node']={'available':node['exit_code']==0,'path':str(base/node['relpath']),'exit_code':node['exit_code'],'text':node['version_line']}
    out['agent_snapshot']={k:verified[k] for k in ('snapshot_id','closure_sha256','path','snapshot_json_sha256')}|{'scope':SNAPSHOT_SCOPE}
    return out

def report(snapshot=None):
    result={'schema_version':'1.0','at':utcnow(),'system':platform.platform(),'python':platform.python_version(),'non_root':not hasattr(os,'geteuid') or os.geteuid()!=0,'probes':{},'authentication':'NOT_CHECKED','live_integration':'NOT_RUN','product_acceptance':False}
    for name in ['git','node','npm','cargo','rustc','codex','claude','pi']:
        result['probes'][name]=snapshot[name] if snapshot and name in snapshot else probe(name)
    for name in REQUIRED:
        if snapshot:
            # grok and agy are bootstrap helpers outside the snapshot: neither run nor recorded.
            if name in SNAPSHOT_AGENTS:result['probes'][name+'_capabilities']=snapshot[name+'_capabilities']
            continue
        cap=probe(name,['exec','--help'] if name=='codex' else ['--help'])
        text=cap.get('text','');cap['missing_flags']=[f for f in REQUIRED[name] if not flag_supported(text,f)]
        cap['available']=cap['available'] and not cap['missing_flags'];result['probes'][name+'_capabilities']=cap
    node=result['probes']['node']
    try:
        major,minor,*_=map(int,node.get('text','').strip().lstrip('v').split('.'))
        node['supported']=major>22 or (major==22 and minor>=19)
    except ValueError:node['supported']=False
    plugin_lock=ROOT/'.hoh-dev/plugin-lock.json'
    result['plugin_installation_records']=json.loads(plugin_lock.read_text()).get('plugins',{}) if plugin_lock.exists() else {}
    result['plugin_runtime_compatibility']='NOT_VERIFIED_BY_PREFLIGHT'
    if snapshot:result['probes']['agent_snapshot']=snapshot['agent_snapshot']
    result['ready_for_native_smoke']=all(x['available'] for k,x in result['probes'].items() if k!='agent_snapshot') and node['supported'] and result['non_root']
    return result

def main(argv=None):
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--output',type=Path);p.add_argument('--live',action='store_true',help='Opt-in: invokes authenticated native models and can incur charges.')
    p.add_argument('--agent-snapshot',type=Path,help="Registered snapshot C' (default: HOH_AGENT_SNAPSHOT); probes come from its snapshot.json.")
    a=p.parse_args(argv)
    if a.agent_snapshot is None and os.environ.get('HOH_AGENT_SNAPSHOT'):a.agent_snapshot=Path(os.environ['HOH_AGENT_SNAPSHOT'])
    if a.agent_snapshot is not None and a.live:p.error('--live runs the CLIs on PATH; it is not available with --agent-snapshot')
    snapshot=None
    if a.agent_snapshot is not None:
        verified,reg=verify_registration(a.agent_snapshot)
        if verified['result']!='OK':
            print(json.dumps({'agent_snapshot':verified},ensure_ascii=False,indent=2))
            print(f"preflight: agent snapshot {a.agent_snapshot} is {verified['result']}: no environment written",file=sys.stderr)
            return 3
        try:snapshot=from_snapshot(verified,reg)
        except (KeyError,TypeError,IndexError) as e:
            print(f'preflight: the registration of {a.agent_snapshot} lacks {e!r} (probes/agents/node): no environment written',file=sys.stderr)
            return 3
    result=report(snapshot)
    if a.live and result['ready_for_native_smoke']:
        import tempfile
        # Dedicated scratch repository avoids smoke requests editing the product.
        (ROOT/'.hoh-dev').mkdir(exist_ok=True)
        d=Path(tempfile.mkdtemp(prefix='native-smoke-',dir=ROOT/'.hoh-dev'))
        subprocess.run(['git','init','--quiet',str(d)],check=True)
        prompt=d/'smoke.md';prompt.write_text('Respond with HOH_NATIVE_SMOKE_OK. Do not edit files, call tools, or perform other tasks.\n')
        outcomes={}
        for agent in REQUIRED:
            rc=subprocess.run([sys.executable,str(ROOT/'tools/agent_task.py'),'--agent',agent,'--role','smoke','--prompt-file',str(prompt),'--cwd',str(d),'--output-dir',str(d/agent),'--timeout','180']).returncode
            record=json.loads((d/agent/'attempt.json').read_text()) if (d/agent/'attempt.json').is_file() else {}
            token='HOH_NATIVE_SMOKE_OK' in record.get('assistant_text_tail','')
            outcomes[agent]={'exit_code':rc if rc else (0 if token else 1),'native_turn_completed':rc==0,'expected_reply_observed':token}
        result['native_smoke']=outcomes;result['authentication']='SMOKE_REQUESTS_ATTEMPTED';result['live_integration']='SMOKE_ONLY_NOT_FULL_ACCEPTANCE'
    if a.output:atomic_json(a.output,result)
    print(json.dumps(result,ensure_ascii=False,indent=2))
    return 0 if result['ready_for_native_smoke'] and all(v['exit_code']==0 for v in result.get('native_smoke',{}).values()) else 3
if __name__=='__main__':sys.exit(main())
