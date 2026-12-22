#!/usr/bin/env python3
"""Run one check of the frozen candidate's check plan, recording raw evidence.

The command, mode, cwd and expected artifacts come ONLY from the check plan
(contracts/check-plan.schema.json) that the candidate froze as its test plan.
A command given after `--` is accepted only if it equals the planned argv, so
evidence cannot silently claim a different mode or command than was reviewed.
"""
from __future__ import annotations
import argparse,contextlib,errno,json,os,select,stat,sys,tempfile,time,uuid
from pathlib import Path
from jsonschema import Draft202012Validator
from common import ROOT,GroupNotProved,Terminated,atomic_json,execute,install_interrupt_handlers,load_json,ref_for,restore_handlers,running_as_root,safe_path,utcnow
# Longer than agent_task's own 2 s child grace, so a nested bridge can stop its agent and write its record first.
CHILD_GRACE=15.0
# How long all of run_check's own messages after an unproved group may wait for its stderr (DC-PK10-RECORD A3).
STDERR_LIMIT=5.0
from candidate import verify
PLAN_SCHEMA=Path(__file__).resolve().parents[1]/'contracts/check-plan.schema.json'

def load_plan(root:Path,candidate:dict)->dict:
    path=safe_path(root,candidate['test_plan']['path'])
    try:plan=load_json(path)
    except ValueError as exc:raise ValueError('candidate test plan must be a check-plan JSON file: '+str(exc)) from None
    errors=list(Draft202012Validator(load_json(PLAN_SCHEMA)).iter_errors(plan))
    if errors:raise ValueError('invalid check plan: '+errors[0].message)
    return plan

UNPROVED='GroupNotProved:'

def text_of(value)->str:
    """str(value) as a plain str, or a fixed text when that raises (an int over CPython's digit limit does): the text of an
    exception must never cost the outcome it belongs to (DC-PK10-RECORD D1)."""
    try:return ''.join(('',str(value)))
    except BaseException:return 'message unavailable'

def exc_text(exc:BaseException)->str:
    """Type name and message; a fixed text when the type name cannot be read either (DC-PK10-RECORD A2)."""
    try:return ''.join((type(exc).__name__,': ',text_of(exc)))
    except BaseException:return 'exception text unavailable'

def group_state(exc:BaseException,started:bool)->tuple[bool,list[str]]:
    """Whether `exc` from execute leaves the command's group unproved, and the notes execute attached to it: an unproved
    group, signals recorded during the cleanup (CR-069). The only read of the notes, before any of them or the message
    becomes text, which may change them (DC-PK10-RECORD A1). It fails closed: once the command `started`, notes that cannot
    be read mean an unproved group. The object's own list is read, whatever code its classes put in front of it. An exception
    that took no note makes execute's add_note fail: what escapes instead has the GroupNotProved as its context, whose text
    then becomes the note (PK10-F3-1)."""
    raw,unproved=['notes unavailable'],started
    try:
        try:raw=[*list.__iter__(object.__getattribute__(exc,'__notes__'))]
        except AttributeError:raw=[]
        unproved=any([str.startswith(n,UNPROVED) for n in raw])
        if not unproved and isinstance(exc.__context__,GroupNotProved):unproved=True;raw.append(f'{UNPROVED} {text_of(exc.__context__)}')
    except BaseException:pass
    return unproved or isinstance(exc,GroupNotProved),[text_of(n) for n in raw]

def note_bytes(tail:bytes,notes:list[str])->bytes:
    """`notes` on lines of their own after content whose last byte is `tail` (b'' when there is none)."""
    return (b'\n' if tail not in (b'',b'\n') else b'')+''.join(n+'\n' for n in notes).encode('utf-8','backslashreplace')

def append_notes(path:Path,notes:list[str])->None:
    """CR-070: what execute's exception says about the cleanup goes into the check's stderr.log, which the record
    references, on lines of its own after whatever was written there."""
    with path.open('a+b') as f:
        f.seek(0,os.SEEK_END);size=f.tell();tail=b''
        if size:f.seek(size-1);tail=f.read(1)
        f.write(note_bytes(tail,notes))

def log_chunks(path:Path):
    """What the regular file at `path` holds now, up to the size it has at this moment (never waiting for a writer's EOF);
    nothing when `path` is missing. OSError for anything else: a symbolic link is not followed and a FIFO without a writer
    does not block the open (DC-PK10-RECORD D2)."""
    try:fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
    except FileNotFoundError:return
    try:
        seen=os.fstat(fd)
        if not stat.S_ISREG(seen.st_mode):raise OSError(errno.EINVAL,'not a regular file')
        left=seen.st_size
        while left>0 and (chunk:=os.read(fd,min(left,1<<20))):
            left-=len(chunk);yield chunk
    finally:os.close(fd)

def remove(path)->list[str]:
    """Removes the file, a second time when that fails; the diagnostic that names it when it stays (DC-PK10-RECORD A4)."""
    for _ in range(2):
        try:os.unlink(path);return []
        except FileNotFoundError:return []
        except OSError as exc:why=exc_text(exc)
    return [f'{path} not removed: {why}']

def write_snapshot(path:Path,notes:list[str],problems:list[str],copy:bool)->None:
    """One attempt of publish_log: a new file in the same directory with the log's content (`copy`), `notes` and
    `problems`, flushed and fsynced, which os.replace puts at `path`. Content that cannot be read is omitted as a whole and
    named in `problems`. Any other failure is raised; the temporary file is removed or, when the file system refuses that,
    named in `problems`."""
    fd,tmp=tempfile.mkstemp(prefix='.'+path.name+'.',dir=path.parent)
    try:
        with os.fdopen(fd,'wb') as dst:
            tail=b''
            with contextlib.closing(log_chunks(path)) as chunks:
                while copy:
                    try:chunk=next(chunks,None)
                    except OSError as exc:
                        dst.seek(0);dst.truncate();tail=b'';problems.append(f'{path.name}: content omitted: {exc_text(exc)}');break
                    if chunk is None:break
                    dst.write(chunk);tail=chunk[-1:]
            if notes or problems:dst.write(note_bytes(tail,[*notes,*problems]))
            dst.flush();os.fsync(dst.fileno())
        os.replace(tmp,path)
    except BaseException:problems+=remove(tmp);raise

def publish_log(path:Path,notes:list[str])->tuple[bool,list[str]]:
    """CR-070 (DC-PK10-RECORD D2, D4): after an unproved group a surviving member may still write `path` through the
    descriptor it inherited (opened 'wb': its own offset, so it can write over anything appended), so the record never
    references that file but a snapshot of it: a new file with its content and `notes`. A failed attempt is repeated once
    with the diagnostics alone. Never raises an Exception: returns whether the snapshot is at `path` (if not, the old file
    may still be, and no record may reference it) and what went wrong, which the snapshot itself says too.
    The limit (D4): this protects against writes through INHERITED descriptors only. A process of the same user that opens
    the log by name can change it, exactly as it can change execution.json; no tool of the same user prevents that. A
    change after the record's hash is caught by verify_ref, a change between publication and hash is not. The record is
    never a PASS either way."""
    problems=[]
    for copy in (True,False):
        try:write_snapshot(path,notes,problems,copy);return True,problems
        except Exception as exc:
            what='snapshot failed, content omitted' if copy else 'the diagnostics alone could not be published either'
            problems.append(f'{path.name}: {what}: {exc_text(exc)}')
    return False,problems

def tell(lines:list[str])->None:
    """run_check's own stderr after an unproved group (DC-PK10-RECORD A3): straight to descriptor 2, so that no buffered text
    is left whose flush at the interpreter's exit could fail and change the exit status; at most PIPE_BUF bytes at a time and
    only when poll says so, for STDERR_LIMIT in all. Then, or when the descriptor is closed or broken, it gives up: the exit
    status still says the outcome."""
    data=memoryview(''.join(f'{line}\n' for line in lines).encode('utf-8','backslashreplace'));end=time.monotonic()+STDERR_LIMIT
    poller=select.poll();poller.register(2,select.POLLOUT)
    try:
        while data and (left:=end-time.monotonic())>0 and poller.poll(left*1000):data=data[os.write(2,data[:select.PIPE_BUF]):]
    except OSError:pass

def evidence_incomplete(check_id:str,outcome:dict,notes:list[str],error:str,execution:Path)->None:
    """DC-PK10-RECORD D3, A4: the evidence of an unproved group cannot be completed, so run_check's own stderr gets the
    outcome, every diagnostic and the error in one block. What atomic_json left (it can fail after its os.replace) is
    removed; a file that the file system does not let go is named."""
    notes=[*notes,*(n for path in (execution,*execution.parent.glob(f'.{execution.name}.*')) for n in remove(path))]
    tell(['EVIDENCE INCOMPLETE',f'check_id: {check_id}',*(f'{k}: {json.dumps(v)}' for k,v in outcome.items()),
          *(f'diagnostic: {n}' for n in notes),f'error: {error}',
          'an execution.json that is still here is not a complete record: do not use it'])

def boot_id()->str:
    try:return Path('/proc/sys/kernel/random/boot_id').read_text().strip()
    except OSError:return 'unknown'

def main(argv=None):
    # Install once, before parsing/verifying; handlers only append. Every return restores them, including refusals.
    previous=install_interrupt_handlers()
    try:return run(argv)
    finally:restore_handlers(previous)

def run(argv=None):
    p=argparse.ArgumentParser(description=__doc__,formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--check-id',required=True);p.add_argument('--candidate-file',type=Path,required=True)
    p.add_argument('--out',type=Path,required=True);p.add_argument('--timeout',type=float,help='Overrides the plan timeout_seconds.')
    p.add_argument('command',nargs=argparse.REMAINDER,help='Optional; must equal the planned argv.')
    a=p.parse_args(argv);cmd=a.command[1:] if a.command[:1]==['--'] else a.command
    if a.timeout is not None and a.timeout<=0:p.error('timeout must be positive')
    out=a.out.resolve()
    if not out.is_relative_to(ROOT/'.hoh-dev'):p.error('evidence must be inside ignored .hoh-dev/')
    if out.exists():p.error('evidence directory already exists; evidence is append-only, choose a new --out')
    try:
        candidate_file=a.candidate_file.resolve()
        if not candidate_file.is_relative_to(ROOT.resolve()):raise ValueError('candidate manifest must be inside the project (normally .hoh-dev/candidates/)')
        candidate=load_json(candidate_file)
        verify(ROOT,candidate);plan=load_plan(ROOT,candidate)
        entry=plan['checks'].get(a.check_id)
        if entry is None:raise ValueError(f'check {a.check_id!r} is not in the frozen check plan')
        if cmd and cmd!=entry['argv']:raise ValueError('command differs from the frozen check plan argv')
        cwd=safe_path(ROOT,entry.get('cwd','.'))
        if not cwd.is_dir():raise ValueError('planned cwd is not a directory')
    except (ValueError,KeyError,OSError) as e:print('Refusing to run check: '+str(e),file=sys.stderr);return 1
    timeout=a.timeout or float(entry.get('timeout_seconds',3600))
    record_id=str(uuid.uuid4());artifact_dir=out/'artifacts';artifact_dir.mkdir(parents=True)
    env=os.environ|{'HOH_EVIDENCE_DIR':str(artifact_dir),'HOH_CHECK_ID':a.check_id,'HOH_CANDIDATE_ID':candidate['candidate_id'],'HOH_SPEC_SHA256':candidate['spec_sha256'],
         'HOH_CANDIDATE_FILE':str(candidate_file),'HOH_CHECK_RECORD_ID':record_id}
    started=utcnow();command_started=False;interrupted=False;unproved=False;notes=[]
    def spawned():
        nonlocal command_started
        command_started=True
    begun=time.monotonic();failure=None
    # Each handler only holds outcome, group state and diagnostics: no I/O, no conversion that can raise (DC-PK10-RECORD D1, A1).
    try:rc,timed,duration=execute(entry['argv'],cwd,out/'stdout.log',out/'stderr.log',timeout,env=env,grace=CHILD_GRACE,on_spawn=spawned)
    except OSError as exc:rc,timed,duration=127,False,0;failure=exc;unproved,notes=group_state(exc,command_started)
    except (KeyboardInterrupt,Terminated) as exc:
        rc,timed,duration=130 if command_started else 127,False,0;interrupted=True;unproved,notes=group_state(exc,command_started)
    except GroupNotProved as exc:
        # CR-070: the cleanup could not prove the command's group empty; still a record, never a PASS. execute raises
        # one itself only from its timeout cleanup, at or after the deadline: 124, timed out. Any other is an execution
        # that failed after the spawn, recorded as an OSError there is (127, started).
        duration=time.monotonic()-begun;timed=command_started and duration>=timeout;rc=124 if timed else 127
        unproved,notes=group_state(exc,command_started);notes.insert(0,f'{UNPROVED} {text_of(exc)}')
    except Exception as exc:
        # CR-070 (PK10-R-101): any other exception after the spawn whose cleanup could not prove the group empty is an
        # execution that failed after the spawn (127, started), its type and message first. One without such a note
        # leaves run_check as before.
        unproved,notes=group_state(exc,command_started)
        if not (command_started and unproved):raise
        duration=time.monotonic()-begun;rc,timed=127,False;notes.insert(0,exc_text(exc))
    # After an unproved group run_check's own messages wait for one bounded write at the end (tell).
    said=[];say=said.append if unproved else lambda text:print(text,file=sys.stderr)
    code=130 if interrupted else rc if 1<=rc<=125 else 1
    def complete():
        """Verify the candidate again, collect the artifacts and write execution.json."""
        finished=utcnow();unchanged=True
        try:verify(ROOT,candidate)
        except Exception as exc:unchanged=False;say('Candidate changed: '+str(exc))
        artifacts=[];missing=[]
        for name in entry.get('artifacts',[]):
            f=artifact_dir/name
            if f.is_file() and not f.is_symlink():artifacts.append({'name':name}|ref_for(f))
            else:missing.append(name)
        record={'schema_version':'1.1','record_type':'command_execution','record_id':record_id,'producer_attempt_id':record_id,
                'check_id':a.check_id,'candidate_id':candidate['candidate_id'],'spec_sha256':candidate['spec_sha256'],'candidate_manifest':ref_for(candidate_file),
                'source_unchanged':unchanged,'environment_sha256':candidate['environment_sha256'],'test_plan_sha256':candidate['test_plan_sha256'],
                'mode':entry['mode'],'command':entry['argv'],'cwd':str(cwd.relative_to(ROOT.resolve())) or '.','started_at':started,'finished_at':finished,
                'duration_seconds':duration,'started':command_started,'exit_code':rc,'timed_out':timed,'stdout':ref_for(out/'stdout.log'),'stderr':ref_for(out/'stderr.log'),
                'artifacts':artifacts,'missing_artifacts':missing,'runner':{'tool':'tools/run_check.py','euid':os.geteuid() if hasattr(os,'geteuid') else -1,'boot_id':boot_id()}}
        atomic_json(out/'execution.json',record)
        return ref_for(out/'execution.json'),unchanged,missing
    if unproved:
        # CR-070 (PK10-R-100, DC-PK10-RECORD): the group was not proved empty, so both logs are published as snapshots
        # before any hash; stdout.log first, so that stderr.log says what went wrong with it.
        if failure is not None:notes.insert(0,exc_text(failure))
        error=None
        for name in ('stdout.log','stderr.log'):
            published,problems=publish_log(out/name,notes if name=='stderr.log' else [])
            notes+=problems
            if not published:error=problems[-1]
        if error is None:
            try:ref,unchanged,missing=complete()
            except Exception as exc:error=exc_text(exc)
        if error is not None:
            evidence_incomplete(a.check_id,{'exit_code':rc,'timed_out':timed,'started':command_started,'duration_seconds':duration},
                                [*notes,*said],error,out/'execution.json')
            return code
    else:
        if failure is not None:(out/'stdout.log').write_bytes(b'');(out/'stderr.log').write_text(str(failure))
        if notes:append_notes(out/'stderr.log',notes)
        for name in ('stdout.log','stderr.log'):
            if not (out/name).exists():(out/name).write_bytes(b'')
        ref,unchanged,missing=complete()
    print(json.dumps(ref,ensure_ascii=False))
    if missing:say('Declared artifacts missing: '+', '.join(missing))
    if running_as_root():say('WARNING: check ran as root; release evidence should come from the non-root development user.')
    if said:tell(said)
    return 0 if rc==0 and not interrupted and unchanged and not missing else code
if __name__=='__main__':sys.exit(main())
