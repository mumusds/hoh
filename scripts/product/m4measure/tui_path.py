"""The release TUI path: the driver's launch, the TUI's readback and registration, the proxy's facts (M4-T10 S2-B; plan
§4 P1 and P3; docs/adr/ADR-042.md decision 1, the TUI row). S2-B red: the interface only; every function raises."""
from __future__ import annotations

from pathlib import Path


def _red(*_args, **_kw):
    raise NotImplementedError('M4-T10 S2-B red')


def scope_duty(p, ledger, unit: str):
    return _red(p, ledger, unit)


def driver_argv(**kw) -> list[str]:
    return _red(**kw)


def ready_readback(p, rec: dict, d: Path, until=None) -> dict:
    return _red(p, rec, d, until)


def tty_device(tty_nr: int) -> tuple[int, int]:
    return _red(tty_nr)


def tui_readback(p, d: Path, hoh, until=None) -> dict:
    return _red(p, d, hoh, until)


def read_jsonl(path: Path) -> list[dict]:
    return _red(path)


def classify(method: str, path: str) -> str:
    return _red(method, path)


def cache_facts(lines: list[dict], attach: dict) -> dict:
    return _red(lines, attach)


def command_facts(lines: list[dict]) -> dict:
    return _red(lines)


def input_samples(d: Path, size: str) -> list[dict]:
    return _red(d, size)
