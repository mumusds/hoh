"""Requests to the guardian's Unix socket: one JSON object per connection, one reply (guardian.py)."""
from __future__ import annotations
import json, os, socket
from pathlib import Path


class GuardianError(Exception):
    pass


def request(sock_path: Path | str, msg: dict, fds: list[int] | None = None, timeout: float = 30.0) -> dict:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(timeout)
    try:
        s.connect(str(sock_path))
        data = (json.dumps(msg) + '\n').encode()
        if fds:
            socket.send_fds(s, [data], fds)
        else:
            s.sendall(data)
        buf = b''
        while not buf.endswith(b'\n'):
            chunk = s.recv(1 << 16)
            if not chunk:
                break
            buf += chunk
    except OSError as exc:
        raise GuardianError(f'guardian {sock_path}: {exc}') from None
    finally:
        s.close()
    if not buf:
        raise GuardianError(f'guardian {sock_path} closed without a reply')
    return json.loads(buf)


def from_env(msg: dict, timeout: float = 30.0) -> dict:
    sock = os.environ.get('HOH_M4_GUARDIAN')
    if not sock:
        raise GuardianError('HOH_M4_GUARDIAN is not set: not inside a measurement wrapper')
    return request(sock, msg, timeout=timeout)
