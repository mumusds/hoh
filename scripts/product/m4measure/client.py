"""Requests to the guardian's Unix socket: one JSON object per connection, one reply (guardian.py)."""
from __future__ import annotations
import json, os, socket, time
from pathlib import Path


class GuardianError(Exception):
    pass


def request(sock_path: Path | str, msg: dict, fds: list[int] | None = None, timeout: float = 30.0,
            wait: float | None = None, on_wait=None) -> dict:
    """One request and its reply within `timeout` s. With `wait` and `on_wait`, the reply is awaited `wait` s at a
    time and on_wait(n) is called after the n-th slice without it (the cleanup's unproven waits, M4T03A-400)."""
    end = time.monotonic() + timeout
    piece = min(timeout, wait) if wait else timeout
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(piece)
    waits = 0
    try:
        s.connect(str(sock_path))
        data = (json.dumps(msg) + '\n').encode()
        if fds:
            socket.send_fds(s, [data], fds)
        else:
            s.sendall(data)
        buf = b''
        while not buf.endswith(b'\n'):
            # M4T03R23-100 pattern a: every wait is clamped to what is left of `timeout`.
            left = end - time.monotonic()
            if left <= 0:
                raise TimeoutError(f'no reply within {timeout} s')
            s.settimeout(min(piece, left))
            try:
                chunk = s.recv(1 << 16)
            except TimeoutError:
                if on_wait is None or end - time.monotonic() <= 0:
                    raise
                waits += 1
                on_wait(waits)
                continue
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
