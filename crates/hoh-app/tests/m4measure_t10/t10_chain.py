"""A small clone for the t10-block round (M4-T10 S2-C): a project another host prepared to an approved specification, by
product commands only, and the round's own chain on it with a block of BYTES by tool20.py's rule."""
import json
from pathlib import Path
import sys

import owned
import setup
import tui_setup

sys.path.insert(0, str(tui_setup.HERE))
import tool20  # noqa: E402

# Above the client's 4 MiB body cache, so the block is read by windows and searched by the host, as the 100 MiB one is;
# its middle row starts a part (2,621,440 = 10 * 262,144), as the 100 MiB block's does.
BYTES = 5 << 20


def tool_wire(out, nonce):
    """The recorded 0.174.0 turn with a command output of BYTES by tool20's rule: the body."""
    markers = tool20._markers(nonce, BYTES)
    lines = tool20.RECORDING.read_bytes().splitlines(keepends=True)
    completion = json.loads(lines[26])
    body = ''.join(tool20._body(BYTES, markers))
    completion['params']['item']['aggregatedOutput'] = body
    lines[26] = json.dumps(completion, separators=(',', ':')).encode() + b'\n'
    verified = tool20._verify(lines, markers[0][1], BYTES)
    Path(out).write_bytes(b''.join(lines))
    return dict(bytes=BYTES, sha256=verified['body_sha256'])


def seeded(p, hoh, exe, root):
    """(a project whose approved specification an ended host left, its Run): what the clone is to the round. The
    installation is another project's, as the round finds it."""
    with owned.Owned('t10-seed') as ledger:
        chain = setup.Chain(p, 'scope', hoh, exe, root / 'no-helper', ledger=ledger)
        chain.host_duty = ledger.register('host', 'seed', stop=chain.stop_host, ended=chain.host_ended)
        try:
            chain.prepare()
            run = chain.prove()['draft']
        finally:
            chain.close()
    setup.check('seed', ledger.ended(), 'the seed host is not proven ended')
    first = root / 'first'
    first.mkdir()
    p.install(hoh, first)
    return chain.project, run


class SmallChain(tui_setup.CloneChain):
    def __init__(self, *args, size=BYTES, **kw):
        super().__init__(*args, **kw)
        self.size = size

    def produce(self):
        if self.size != BYTES:
            return super().produce()
        self.producer = tool_wire(self.agent / 'tool.jsonl', self.nonce)
