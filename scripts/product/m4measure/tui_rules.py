"""The red commit's stub: no table names the lifecycle rules, a field's source or an output's fields (the old behaviour)."""
from __future__ import annotations

from dataclasses import dataclass


class Refused(Exception):
    pass


class Logs:
    def __init__(self, proxy, driver):
        self.proxy, self.driver = proxy, driver


@dataclass(frozen=True)
class Rule:
    name: str
    lines: tuple
    says: str
    check: object


@dataclass(frozen=True)
class From:
    class_: str
    of: tuple
    by: tuple = ()


R4 = ()
TRACE = {}
OUTPUTS = {}


def protocol(logs, of=('proxy', 'driver', 'run')):
    return None
