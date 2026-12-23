#!/usr/bin/env python3
"""Print the one executable cargo names for the measurer: the example `terminal-width` of the build on stdin.

stdin is `cargo build ... --message-format=json-render-diagnostics`. CARGO_TARGET_DIR moves the binary, and an older one
may lie under target/, so the path is never assumed (as scripts/product/release-exe.sh does for the hoh binary)."""
import json
import os
import sys


def built_example(lines) -> str | None:
    executables = []
    for line in lines:
        artifact = json.loads(line)
        if artifact.get('reason') != 'compiler-artifact':
            continue
        target = artifact['target']
        if target['name'] == 'terminal-width' and target['kind'] == ['example']:
            executables.append(artifact.get('executable'))
    if len(executables) != 1:
        return None
    executable = executables[0]
    if not isinstance(executable, str) or not os.path.isabs(executable) or not os.path.isfile(executable):
        return None
    return executable


if __name__ == '__main__':
    try:
        path = built_example(sys.stdin)
    except (ValueError, KeyError, TypeError, AttributeError, OSError):
        path = None
    if path is None:
        sys.exit('terminal-width: the build must name exactly one existing absolute executable for example terminal-width')
    print(path)
