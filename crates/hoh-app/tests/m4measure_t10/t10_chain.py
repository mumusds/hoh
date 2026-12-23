"""A small project for the t10-block scenario, built by product commands only (M4-T10 S2-C C1): a debug host, one Tool
block of BYTES with the three markers of tool20.py's rule, and an appender that waits for its event bursts."""
import http.client
import json
from pathlib import Path
import shlex
import sys
import urllib.parse

import setup

HERE, FIXTURES = Path(__file__).resolve().parent, setup.PKG / 'fixtures'
sys.path.insert(0, str(FIXTURES))
import tool20  # noqa: E402

# Above the client's 4 MiB body cache, so the block is read by windows and searched by the host, as the 100 MiB one is;
# its middle row starts a part (2,621,440 = 10 * 262,144), as the 100 MiB block's does.
BYTES = 5 << 20
PART = 262144


def tool_wire(out, nonce):
    """The recorded 0.174.0 turn with a command output of BYTES by tool20's rule: the body."""
    markers = tool20._markers(nonce, BYTES)
    lines = tool20.RECORDING.read_bytes().splitlines(keepends=True)
    completion = json.loads(lines[26])
    body = ''.join(tool20._body(BYTES, markers))
    completion['params']['item']['aggregatedOutput'] = body
    lines[26] = json.dumps(completion, separators=(',', ':')).encode() + b'\n'
    tool20._verify(lines, markers[0][1], BYTES)
    Path(out).write_bytes(b''.join(lines))
    return body.encode('ascii')


class BlockChain(setup.Chain):
    def __init__(self, priv, hoh, m4_measure, *, helper, ledger):
        super().__init__(priv, 'scope', hoh, m4_measure, helper, ledger=ledger)
        self.nonce = '0123456789abcdef'

    def _launcher(self, name, *args):
        path = self.bin / name
        path.write_text('#!/bin/sh\nexec python3 -B ' + shlex.join([str(a) for a in args]) + ' "$@"\n')
        path.chmod(0o755)

    def prepare(self):
        super().prepare()
        self._launcher('claude', HERE / 't10_claude.py', FIXTURES / 'claude', self.agent, setup.RECORDINGS,
                       self.m4_measure, 'hold')
        self._launcher('codex', FIXTURES / 't05_codex', self.agent,
                       setup.REPO / 'tests/fixtures/protocol/codex/0.174.0')

    def build(self):
        """RUNNING with the block complete and the appender waiting: the block's facts as the host's stream gives them."""
        self.prepare()
        proof = self.prove()
        self.body = tool_wire(self.agent / 'tool.jsonl', self.nonce)
        rev = self.snapshot(proof['draft'])['projection']['team_revision']
        command = dict(schema_version='1.0', command_id='t10-team', idempotency_key='t10-team', run_id=None,
                       expected_revision=rev, kind='ConfigureTeam', payload=dict(
                           bindings={'t05reader': dict(agent='codex', prompt='builtin:reviewer')},
                           apply_at='checkpoint'))
        status, answer = self.http('POST', '/v1/commands', command)
        setup.check('team', status == 202, answer)
        run = self.run_id = self.cli(10, 'm4 load t10-block')['run_id']
        done = self.wait('tool', 'the Tool block', lambda: [
            e for e in self.matching('public.tool_completed', run) if e['payload']['complete']], 120)[0]
        parts = self.matching('public.tool_completed', run)
        block = done['payload']['block_id']
        setup.check('parts', len(parts) == BYTES // PART and all(
            e['payload']['block_id'] == block and e['payload']['first_offset'] == i * PART
            for i, e in enumerate(parts)), 'the block is not whole')
        self.parts = parts
        attempt = done['payload']['attempt_id']
        self.wait('reader', 'the reader settled', lambda: [e for e in self.matching('attempt.moved', run)
                  if e['payload']['attempt_id'] == attempt and e['payload']['to'] == 'SETTLED'])
        self.wait('appender', 'the appender', lambda: self.fixture_rows('t10-append.jsonl')
                  and self.matching('public.message', run))
        return dict(block_id=block, seq=done['seq'], bytes=BYTES, project_id=done['project_id'], run_id=run)

    def served(self, offset, length):
        """The block's bytes as the host serves them (its parts' artifacts)."""
        out = b''
        while length:
            i, at = divmod(offset, PART)
            [ref] = self.parts[i]['payload']['refs']
            raw = self.artifact(ref['artifact_id'])[at:at + length]
            out, offset, length = out + raw, offset + len(raw), length - len(raw)
        return out

    def artifact(self, artifact_id):
        conn = http.client.HTTPConnection('127.0.0.1', self.info['port'], timeout=30)
        try:
            conn.request('GET', '/v1/artifacts/' + urllib.parse.quote(artifact_id, safe=''), headers={
                'X-HoH-Token': self.info['token'], 'Host': f'127.0.0.1:{self.info["port"]}'})
            answer = conn.getresponse()
            raw = answer.read()
            setup.check('artifact', answer.status == 200, answer.status)
            return raw
        finally:
            conn.close()
