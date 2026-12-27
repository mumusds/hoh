"""The small project's scripted Claude of the slow-client row (slow.py): t10_claude.py unchanged, but that a line of its load has
the bytes it is asked for. argv: t10_claude.py's path, then its own arguments."""
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import subprocess
import sys


def fixture(name, path):
    spec = spec_from_loader(name, SourceFileLoader(name, path))
    module = module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def burst(n, load, ident):
    """t10_claude.burst with `load`'s bytes."""
    sys.stdout.flush()
    base = agent.base
    argv = [str(base.M4_MEASURE), 'agent', '--mode', 'load', '--load-id', str(n), '--rate', str(load['rate']),
            '--count', str(load['events']), '--bytes', str(load['bytes']), '--session', base.SESSION,
            '--record', str(base.ROOT / 't10-load.jsonl'), '--ident', json.dumps(dict(ident, burst=n), ensure_ascii=False),
            '--release', str(base.ROOT / f't10-load-{n}.release'), '--ledger', str(base.ROOT / f't10-load-{n}.json')]
    code = subprocess.run(argv, stdin=subprocess.DEVNULL).returncode
    if code:
        raise SystemExit(f't10 load exited {code}')


agent = fixture('t10_agent', sys.argv.pop(1))
launcher, agent.REQUIREMENT = sys.argv.pop(1), sys.argv.pop(1)
agent.base = fixture('t10_base', launcher)
agent.original_turn = agent.base.turn
agent.base.turn, agent.base.commander, agent.burst = agent.turn, agent.decisions, burst
agent.base.main()
