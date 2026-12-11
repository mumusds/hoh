#!/usr/bin/python3
"""Scripted doctor CLI, writes environment names only; deliberately refuses every turn."""
import json
import os
from pathlib import Path
import sys

agent = Path(sys.argv[0]).name
args = sys.argv[1:]
turn = (agent == 'claude' and '-p' in args or agent == 'pi' and '--mode' in args
        or agent == 'codex' and args[:1] == ['exec'] and '--help' not in args)
record = {'agent': agent, 'phase': 'turn' if turn else 'probe',
          'hoh_names': sorted(k for k in os.environ if k.startswith('HOH_'))}
fd = os.open(os.environ['S2E_OBSERVATIONS'], os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
os.write(fd, (json.dumps(record) + '\n').encode())
os.close(fd)
if turn:
    sys.exit(2)
versions = {'claude': '2.1.333 (Claude Code)', 'codex': 'codex-cli 0.174.0',
            'pi': '1.8.0', 'git': 'git version 2.43.0', 'node': 'v22.20.0'}
if args == ['--version']:
    print(versions[agent])
elif agent == 'git':
    sys.exit(0)
elif '--help' in args:
    root = Path(os.environ['S2E_FIXTURES'])
    if agent == 'codex':
        if args == ['--help']:
            print('Usage: codex\nCommands:\n  exec  Run\n  login  Login\nOptions:\n  --help  Help')
        elif args[:2] == ['exec', 'resume']:
            print('Usage: codex exec resume\n      --json\n      --dangerously-bypass-approvals-and-sandbox\n  -m, --model <MODEL>')
        else:
            print((root / 'codex/0.174.0/help-exec.txt').read_text())
    else:
        relative = 'claude/2.1.333/help.txt' if agent == 'claude' else 'pi/1.8.0/help.txt'
        print((root / relative).read_text())
elif agent == 'claude' and args[:2] == ['auth', 'status']:
    print('{"loggedIn":true,"authMethod":"claude.ai"}')
elif agent == 'codex' and args == ['login', 'status']:
    print('Logged in using ChatGPT', file=sys.stderr)
elif agent == 'pi' and args[:1] == ['list']:
    print('No packages installed.')
else:
    sys.exit(2)
