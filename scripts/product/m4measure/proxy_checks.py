"""RED STUB (M4-T10 S2-B r6 phase A red commit): the interface of the proxy's write-out invariants and terminal
relations (DC-T10S2B-OBS r6 A1.2, A1.3 (c), B4, B5 (b)) with no check behind it: every write-out and every journal
passes. The green commit replaces it."""
from __future__ import annotations

CALLS = 'proxy-calls.jsonl'
FILES = (('c2h', 'proxy-c2h.bin'), ('h2c', 'proxy-h2c.bin'))


def primitive_problems(d) -> list:
    return []


def relation_problems(journal) -> list:
    return []
