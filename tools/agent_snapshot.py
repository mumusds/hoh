#!/usr/bin/env python3
"""Check-only agent installation snapshot C' (docs/adr/ADR-045.md decisions 1-3, 9). Stub: not implemented yet."""
from __future__ import annotations
import sys
from pathlib import Path
from common import Terminated

TMP_ROOTS=(Path('/tmp'),)
class Blocked(Exception):pass
class MakeFailed(Exception):pass
def snapshot_root(environ,checkout):raise NotImplementedError
def root_problems(root):raise NotImplementedError
def scan_tree(path):raise NotImplementedError
def closure_of(lines):raise NotImplementedError
def file_sha256(x):raise NotImplementedError
def copied_sha256(path):raise NotImplementedError
def finalize_modes(fd):raise NotImplementedError
def tool_sha256():raise NotImplementedError
def make(root,environ,task='agent-snapshot',now=None):raise NotImplementedError
def verify(path):raise NotImplementedError
def delete(path,root,on_prescanned=None):raise NotImplementedError
def main(argv=None):raise NotImplementedError
if __name__=='__main__':sys.exit(main())
