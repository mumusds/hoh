"""AC-015-05 R5. Key events in each closed interval of P1's verified load.
The reference supplies its own projection. The client supplies the digest of its projection
(proxy.rs), as well as P1's identity and digest of the entire data line.
"""
import hashlib
import json
import re

import judge
from tui_chain import same

FILES = ('t10-control.jsonl', 't10-answers.jsonl', 't10-review.jsonl')
START, END = 'public.tool_started', 'public.tool_completed'
TOOLS = (START, END)
DECISION = 'decision.applied'
ACCEPTED = ('candidate.accepted', 'task.accepted')
BOUNDARIES = (*TOOLS, DECISION, *ACCEPTED)
TOOL = 'task_id role_epoch spec_id native_stream block_id stream complete'
FIELDS = {
    START: TOOL, END: TOOL,
    'input.accepted': 'command_id input_id',
    'input.queued': 'input_id target_role role_epoch',
    'supervisor.allocated': 'input_id wake task_id attempt_id role_epoch run_revision nonce_sha256',
    DECISION: 'decision_id causation_id',
    'plan.imported': 'decision_id',
    'spec.changed': 'spec_id spec_sha256 spec_revision cause',
    'candidate.frozen': 'candidate_id spec_sha256',
    'verification.round_opened': 'candidate_id round_id source_task_ids',
    'verification.attempt_started': 'candidate_id check_id attempt_id',
    'evidence.recorded': 'candidate_id check_id attempt_id outcome',
    'verification.report': 'round_id role attempt_id status state',
    'verification.round_closed': 'candidate_id round_id class',
    'verification.joined': 'candidate_id join_id outcome rounds tasks',
    'candidate.accepted': 'candidate_id join_id',
    'task.accepted': 'candidate_id join_id task_id by',
}


def project(event):
    """Only fields read below, at the independent stream's one decode. Never copy arbitrary payloads."""
    kind = event.get('kind')
    if kind not in FIELDS:
        return None
    p = event.get('payload') or {}
    key = dict(project_id=event.get('project_id'), event_id=event.get('event_id'))
    key.update((k, p.get(k)) for k in FIELDS[kind].split())
    if kind in ('input.accepted', 'input.queued'):
        key['kind_input'] = p.get('kind')
    elif kind == DECISION:
        key['action'] = p.get('kind')
        tasks = p.get('payload', {}).get('plan', {}).get('tasks', [])
        key['tasks'] = [[t.get(k) for k in ('task_id', 'role', 'writer', 'depends_on', 'requirement_ids')] for t in tasks]
    elif kind == 'plan.imported':
        key['tasks'] = [[t.get('task_id'), t.get('state')] for t in p.get('tasks', [])]
    return key


def _digest(values):
    return hashlib.sha256(json.dumps(values, ensure_ascii=False, separators=(',', ':')).encode()).hexdigest()


class Invalid(Exception):
    pass


def _need(ok, code, reason='OBSERVATION_INVALID', **details):
    if not ok:
        raise Invalid(judge.result('FAIL', reason, code=code, **details))


def _tools(rows, n, count, plan, run, attempt):
    """The script restarts its numbering at each size. Line 1300 (400 in a short run) has no completion."""
    tools = [r for r in rows if r['event'] in TOOLS]
    expected = [(k, start) for start in range(1, count + 1, 3) for k in (start, start + 1) if k <= count]
    for i, (r, (k, start)) in enumerate(zip(tools, expected), 1):
        item = f'00000000-{n:04}-4000-8000-{k:012}'
        key = dict(project_id=plan['project_id'], event_id=f'{attempt}/public-part/claude/{item}/0',
                   task_id=run + '-append', role_epoch=plan['role_epoch'], spec_id=plan['spec_id'], native_stream='claude',
                   block_id=f'{attempt}/public/claude/tool/toolu_m4_{n}_{start}',
                   stream='input' if k == start else 'output', complete=k != start)
        _need(r['event'] == (START if k == start else END) and r['native'] == item and r['attempt'] == attempt
              and r['marker'] and r['marker'][0] == k and same(r['key'], key), 'TOOL', 'KEY_EVENT_COUNT',
              burst=n, ordinal=i, seq=r['seq'], count=len(tools))
    _need(len(tools) == len(expected), 'TOOL', 'KEY_EVENT_COUNT', burst=n, count=len(tools), expected=len(expected))
    return dict(started=sum(r['event'] == START for r in tools), completed=sum(r['event'] == END for r in tools))


def _one(rows, kind, code, **fields):
    found = [r for r in rows if r['event'] == kind and all(same(r['key'].get(k), v) for k, v in fields.items())]
    _need(len(found) == 1, code, 'KEY_EVENT_COUNT', event=kind, count=len(found))
    return found[0]


def _integer(value):
    return type(value) is int and 0 < value < 2 ** 63


def _decision(rows, marks, n, post, proposal, plan, run):
    """The second client's one submission. Only the queued input's own wake can answer it."""
    _need(any(r['event'] == DECISION for r in rows), 'STIMULUS_MISSED', burst=n)
    _need(set(post) == {'command_id', 'run_id', 'tag', 'revision', 'status', 'start', 'end'}, 'POST', burst=n)
    _need(proposal is not None, 'PROPOSAL', burst=n)
    tag = f'P4STEER{n:04}'
    command, iid = 'p4-' + tag, 'p4-' + tag + '/input'
    start, end = post['start'], post['end']
    _need(post['command_id'] == command and post['run_id'] == run and post['tag'] == tag and _integer(post['revision'])
          and type(post['status']) is int and post['status'] == 202 and _integer(start) and _integer(end)
          and marks[99]['read_mono_ns'] <= start <= end <= marks[-1]['read_mono_ns'], 'POST', burst=n)
    accepted = _one(rows, 'input.accepted', 'SUBMIT', kind_input='STEER')
    queued = _one(rows, 'input.queued', 'SUBMIT', kind_input='STEER')
    allocated = _one(rows, 'supervisor.allocated', 'WAKE', input_id=iid)
    applied = _one(rows, DECISION, 'DECISION')
    effect = _one(rows, 'plan.imported', 'EFFECT')
    a, q, turn, decision = (r['key'] for r in (accepted, queued, allocated, applied))
    _need(a['command_id'] == command and a['input_id'] == q['input_id'] == iid and q['target_role'] == 'commander'
          and start <= accepted['read_mono_ns'] and marks[99]['seq'] < accepted['seq'] < queued['seq'] < allocated['seq']
          < applied['seq'] < effect['seq'], 'SUBMIT', burst=n)
    wake = f"{run}/trigger/{queued['seq']}"
    task, attempt = turn['task_id'], turn['attempt_id']
    _need(turn['wake'] == wake and re.fullmatch(re.escape(wake) + r'/turn/[1-9][0-9]*', task)
          and attempt == task + '/attempt-1' and _integer(q['role_epoch']) and same(turn['role_epoch'], q['role_epoch'])
          and same(turn['run_revision'], post['revision'] + 1) and re.fullmatch('[0-9a-f]{64}', turn['nonce_sha256']),
          'WAKE', burst=n)
    mid = 't10-' + hashlib.sha256(attempt.encode()).hexdigest()[:20] + '-0'
    did = attempt + '/' + mid
    at = proposal['at']
    _need(_integer(at) and start <= at <= applied['read_mono_ns'] and same(proposal, dict(
        input_id=iid, wake=wake, task_id=task, attempt_id=attempt, role_epoch=turn['role_epoch'], revision=turn['run_revision'],
        nonce_sha256=turn['nonce_sha256'], spec_sha256=plan['spec_sha256'], message_id=mid, at=at)), 'PROPOSAL', burst=n)
    follow = run + '-follow-' + tag
    _need(decision['decision_id'] == did and decision['event_id'] == did + '/applied' and decision['causation_id'] == wake
          and decision['action'] == 'create_tasks' and same(decision['tasks'], [
              [follow, 'researcher', False, [run + '-append'], [plan['requirement']]]]),
          'DECISION', 'KEY_EVENT_COUNT', seq=applied['seq'])
    _need(effect['key']['decision_id'] == did and effect['key']['tasks'] == [[follow, 'PENDING']],
          'EFFECT', 'KEY_EVENT_COUNT', seq=effect['seq'])
    return applied['seq']


def _acceptance(rows, marks, sizes, plan, run, release, review):
    """One writer, its actual two verifications and the product's one join, both acceptance events in one burst."""
    def event(kind, **fields):
        return _one(rows, kind, 'ACCEPTANCE', **fields)

    spec = event('spec.changed', cause='adopted', spec_revision=1, spec_id=plan['spec_id'], spec_sha256=plan['spec_sha256'])
    frozen = event('candidate.frozen', spec_sha256=plan['spec_sha256'])
    candidate = frozen['key']['candidate_id']
    _need(re.fullmatch('CAND-[0-9a-f]{64}', candidate), 'CANDIDATE')
    rid, join, writer = candidate + '/round/1', candidate + '/join/1', run + '-work'
    opened = event('verification.round_opened', round_id=rid, candidate_id=candidate, source_task_ids=[writer])
    closed = event('verification.round_closed', round_id=rid, candidate_id=candidate, **{'class': 'passable'})
    _need(spec['seq'] < frozen['seq'] < opened['seq'], 'CANDIDATE')
    for role, check in [('qa', 'independent-qa'), ('reviewer', 'independent-review')]:
        attempt = f'{rid}/task/{role}/attempt-1'
        started = event('verification.attempt_started', candidate_id=candidate, attempt_id=attempt, check_id=check)
        evidence = event('evidence.recorded', candidate_id=candidate, attempt_id=attempt, outcome='PASS',
                         check_id='integration' if plan['requirement'] == 'REQ-900' else 'm4-check')
        report = event('verification.report', round_id=rid, role=role, attempt_id=attempt, state='CURRENT', status='PASS')
        _need(opened['seq'] < started['seq'] < evidence['seq'] < report['seq'] < closed['seq']
              and evidence['seq'] < marks[0]['seq'], 'VERIFICATION', role=role)
        if role == 'qa':
            _need(report['seq'] < marks[0]['seq'], 'VERIFICATION', role=role)
        else:
            ready, returned = review
            at, end = release['at'], release['end']
            _need(all(_integer(t) for t in (ready['at'], returned['at'], at, end))
                  and ready['attempt_id'] == release['attempt_id'] == returned['attempt_id'] == attempt
                  and ready['at'] < marks[0]['marker'][1] < marks[9]['read_mono_ns'] <= at <= end
                  and at <= returned['at'] <= report['read_mono_ns'], 'HOLD')
    joined = event('verification.joined', event_id=join + '/joined', candidate_id=candidate, join_id=join,
                   outcome='accepted', rounds=[rid], tasks=[writer])
    accepted = event('candidate.accepted', event_id=candidate + '/accepted', candidate_id=candidate, join_id=join)
    task = event('task.accepted', event_id=join + '/accepted/' + writer, candidate_id=candidate, join_id=join,
                 task_id=writer, by='runtime')
    _need(closed['seq'] < joined['seq'] < accepted['seq'] < task['seq']
          and sum(s['accepted'] for s in sizes.values()) == 2
          and any(s['first'] <= accepted['seq'] < task['seq'] <= s['last'] for s in sizes.values()),
          'ACCEPTANCE', 'KEY_EVENT_COUNT', seq=task['seq'])
    return dict(joins=1, candidate_seq=accepted['seq'], task_seq=task['seq'])


def _totals(rows, first, sizes):
    """Nothing beside what the bursts hold: every key event of the Run from the first marker on, and the Run's acceptance."""
    steers = [f'p4-P4STEER{n:04}/input' for n in range(1, len(sizes) + 1)]
    since = [r for r in rows if r['seq'] >= first]
    wakes = [r for r in since if r['event'] == 'supervisor.allocated']
    for kind, found, expected in (
            *((kind, [r for r in since if r['event'] == kind], sum(s['tools'][k] for s in sizes.values()))
              for kind, k in ((START, 'started'), (END, 'completed'))),
            *((kind, [r for r in since if r['event'] == kind], len(sizes)) for kind in (DECISION, 'plan.imported')),
            ('input.accepted', [r for r in since if r['event'] == 'input.accepted' and r['key']['kind_input'] == 'STEER'], len(sizes)),
            *(('supervisor.allocated', [r for r in wakes if r['key']['input_id'] == iid], 1) for iid in steers),
            *((kind, [r for r in rows if r['event'] == kind], 1) for kind in ACCEPTED)):
        _need(len(found) == expected, 'TOTAL', 'KEY_EVENT_COUNT', event=kind, count=len(found), expected=expected)


def clause(witness, seen, marked, count):
    """Called only after P1 proved order, coverage and identity, including every marker and the attach's Run."""
    try:
        run, sizes = witness['run'], {}
        rows = [r for r in witness['rows'] if r['run'] == run]
        control, answers, review = witness['keys']
        plan = control[0]
        _need(set(plan) == {'role_epoch', 'project_id', 'spec_id', 'spec_sha256', 'requirement'}
              and _integer(plan['role_epoch']) and plan['project_id'] and plan['spec_id']
              and re.fullmatch('[0-9a-f]{64}', plan['spec_sha256']) and plan['requirement'] in ('REQ-900', 'REQ-901'), 'PLAN')
        _need(len(control) == 4, 'POST', count=len(control) - 2)
        _need(len(answers) <= 2, 'PROPOSAL', count=len(answers))
        _need(len(review) == 2 and all(set(r) == {'at', 'attempt_id'} for r in review)
              and set(control[1]) == {'at', 'end', 'attempt_id'}, 'HOLD')
        _need(all(r['key']['project_id'] == plan['project_id'] for r in rows if r['event'] in FIELDS), 'FOREIGN')
        previous = 0
        for n, size in enumerate(judge.TERMINAL_SIZES, 1):
            marks = marked[n]
            lo, hi = marks[0]['seq'], marks[-1]['seq']
            _need(previous < lo < hi, 'REORDERED', burst=n)
            previous = hi
            burst = [r for r in rows if lo <= r['seq'] <= hi]
            for r in burst:
                if r['event'] in BOUNDARIES:
                    _need(seen[r['seq']]['boundary'] == _digest(list(r['key'].values())), 'CONTENT_MISMATCH',
                          source='client', seq=r['seq'])
            sizes[size] = dict(first=lo, last=hi, tools=_tools(burst, n, count, plan, run, witness['attempt']))
            answer = answers[n - 1] if len(answers) >= n else None
            seq = _decision(burst, marks, n, control[n + 1], answer, plan, run)
            sizes[size].update(decisions=1, applied=seq, accepted=sum(r['event'] in ACCEPTED for r in burst))
        joined = _acceptance(rows, marked[1], sizes, plan, run, control[1], review)
        _totals(rows, marked[1][0]['seq'], sizes)
        return judge.result('PASS', sizes=sizes, **joined)
    except Invalid as exc:
        return exc.args[0]
    except (KeyError, TypeError, ValueError, IndexError, AttributeError, RecursionError):
        return judge.result('FAIL', 'OBSERVATION_INVALID', code='MALFORMED')
