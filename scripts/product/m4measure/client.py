"""Requests to the guardian's Unix socket: one JSON object per connection, one reply (guardian.py)."""
from __future__ import annotations
import json, os, socket
from pathlib import Path

import deadline
from deadline import Deadline

REPLY_S = 30.0    # one guardian request's reply (register, a phase message, the hello)


class GuardianError(Exception):
    pass


def request(sock_path: Path | str, msg: dict, fds: list[int] | None = None, timeout: float = REPLY_S,
            wait: float | None = None, on_wait=None) -> dict:
    """One request and its reply within `timeout` s. With `wait` and `on_wait`, the reply is awaited `wait` s at a
    time and on_wait(n) is called after the n-th slice without it (the cleanup's unproven waits, M4T03A-400).
    DC-R23b item 1 (M4T03R23-303): every wait is clamped to what is left, and a reply whose last byte arrived after
    the bound is no reply (TimeoutError)."""
    bound = Deadline.after(timeout)
    piece = min(timeout, wait) if wait else timeout
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        waits = 0
        s.settimeout(bound.remaining(piece))
        s.connect(str(sock_path))
        data = (json.dumps(msg) + '\n').encode()
        if fds:
            socket.send_fds(s, [data], fds)
        else:
            s.sendall(data)

        def receive():
            nonlocal waits
            buf = b''
            while not buf.endswith(b'\n'):
                # M4T03R23-100 pattern a: every wait is clamped to what is left of `timeout`.
                if bound.expired():
                    raise TimeoutError(f'no reply within {timeout} s')
                s.settimeout(bound.remaining(piece))
                try:
                    chunk = s.recv(1 << 16)
                except TimeoutError:
                    if on_wait is None or bound.expired():
                        raise
                    waits += 1
                    on_wait(waits)
                    continue
                if not chunk:
                    break
                buf += chunk
            return buf
        got = bound.call(receive)   # DC-R23c item 3: a reply completed after the bound is no reply
        buf = got.value
        if buf and not got.ok:
            raise TimeoutError(f'the reply completed after {timeout} s')
    except OSError as exc:
        raise GuardianError(f'guardian {sock_path}: {exc}') from None
    finally:
        s.close()
    if not buf:
        raise GuardianError(f'guardian {sock_path} closed without a reply')
    return json.loads(buf)


def from_env(msg: dict, timeout: float = REPLY_S) -> dict:
    sock = os.environ.get('HOH_M4_GUARDIAN')
    if not sock:
        raise GuardianError('HOH_M4_GUARDIAN is not set: not inside a measurement wrapper')
    return request(sock, msg, timeout=timeout)
