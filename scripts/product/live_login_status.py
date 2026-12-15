#!/usr/bin/env python3
"""The run-before login-status records of TEST-014-05 (docs/adr/ADR-045.md decision 6, "运行前登录状态探针与原始帧").

    live_login_status.py --snapshot <C'> --out <dir>

runs each snapshot agent's status command once, in the environment it is given (adapter-live.sh's E-live), and writes
<dir>/login-status/<agent>.{json,stdout,stderr}: the argv, the launcher, the exit code, the redacted outputs and their
sha256 (stdout_sha256/stderr_sha256), the raw outputs' sha256 (raw_stdout_sha256/raw_stderr_sha256), redacted: true,
the rule used and the conclusion LOGGED_IN | MISSING | UNKNOWN (computed from raw outputs in memory; raw outputs never
reach disk):

    codex   <C'>/bin/codex login status
    claude  <C'>/bin/claude auth status --json
    pi      <C'>/bin/pi auth check --provider <defaultProvider> --json --no-refresh

The rules are the test side's own (S2D-R-355): they parallel the product's `login.rs` conclusions but never call it.
pi's provider is the `defaultProvider` of settings.json in $PI_CODING_AGENT_DIR (else ~/.pi/agent), a setting, not a
credential; without one pi is not run and its conclusion is UNKNOWN. No credential file is read, and no environment
value is written (names only). Exit 0 always once the records are written; 2 on usage errors."""
from __future__ import annotations
import argparse, hashlib, json, os, re, subprocess, sys
from pathlib import Path

AGENTS = ('claude', 'codex', 'pi')
TIMEOUT = 60
# Non-identifying top-level JSON keys whose string values `conclude()` reads (`loggedIn` is a boolean, not a string).
KEEP_JSON_KEYS = frozenset({'status', 'reason'})
_EMAIL_RE = re.compile(r'[A-Za-z0-9._%+-]+@(?:[A-Za-z0-9-]+\.)+[A-Za-z]{2,}')

def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()

def _mask_emails(text: str) -> str:
    return _EMAIL_RE.sub(lambda m: '*' * len(m.group(0)), text)

def _redact_json_value(value, *, top_level: bool = False):
    if isinstance(value, str):
        return '*' * len(value)
    if isinstance(value, list):
        return [_redact_json_value(item) for item in value]
    if isinstance(value, dict):
        out = {}
        for k, v in value.items():
            key = _mask_emails(k)
            if top_level and k in KEEP_JSON_KEYS and isinstance(v, str):
                out[key] = _mask_emails(v)
            else:
                out[key] = _redact_json_value(v)
        return out
    return value

def _parse_json_split(text: str) -> tuple[str, object] | None:
    """Parse `text` as JSON (whole, else from its first `{`, as _json_of does); return (prefix, value) or None."""
    candidates = [('', text)]
    idx = text.find('{')
    if idx > 0:
        candidates.append((text[:idx], text[idx:]))
    for prefix, body in candidates:
        try:
            return prefix, json.loads(body)
        except ValueError:
            continue
    return None

def redact_text(text: str) -> str:
    """Redact JSON string values (except top-level KEEP_JSON_KEYS) and every e-mail-like substring."""
    parsed = _parse_json_split(text)
    if parsed is not None:
        prefix, value = parsed
        trail = '\n' if text.endswith('\n') else ''
        return _mask_emails(prefix) + json.dumps(_redact_json_value(value, top_level=True), ensure_ascii=False) + trail
    return _mask_emails(text)

def _json_of(text: str):
    """The JSON value of `text` as a whole, else from its first `{`; None when neither parses."""
    for candidate in (text, text[text.find('{'):] if '{' in text else ''):
        try:
            return json.loads(candidate)
        except ValueError:
            continue
    return None

def conclude(agent: str, exit_code: int | None, stdout: str, stderr: str) -> tuple[str, str]:
    """(conclusion, rule) of one status command's outputs."""
    if agent == 'codex':
        if 'Not logged in' in stdout + stderr:
            return 'MISSING', 'codex: stdout or stderr contains "Not logged in"'
        if exit_code == 0 and any(line.lstrip().startswith('Logged in') for line in (stdout + '\n' + stderr).splitlines()):
            return 'LOGGED_IN', 'codex: exit 0 and a line starting "Logged in"'
        return 'UNKNOWN', 'codex: neither "Not logged in" nor exit 0 with a "Logged in" line'
    if agent == 'claude':
        data = _json_of(stdout)
        logged = data.get('loggedIn') if isinstance(data, dict) else None
        if logged is False:
            return 'MISSING', 'claude: stdout JSON loggedIn false'
        if logged is True and exit_code == 0:
            return 'LOGGED_IN', 'claude: stdout JSON loggedIn true and exit 0'
        return 'UNKNOWN', 'claude: no stdout JSON with a boolean loggedIn (or loggedIn true without exit 0)'
    if agent == 'pi':
        data = _json_of(stdout)
        status = data.get('status') if isinstance(data, dict) else None
        if status == 'not_ready' and data.get('reason') == 'credentials_not_configured':
            return 'MISSING', 'pi: JSON status not_ready, reason credentials_not_configured'
        if status == 'ready' and exit_code == 0:
            return 'LOGGED_IN', 'pi: JSON status ready and exit 0'
        return 'UNKNOWN', 'pi: neither not_ready/credentials_not_configured nor ready with exit 0'
    raise ValueError(f'unknown agent {agent}')

def pi_provider(env: dict) -> str | None:
    """Only a non-empty `defaultProvider` string from settings.json, or None.

    Pi 1.8.0's installed schema allows additional properties, and its legacy
    migration still reads `apiKeys` out of this file. Those values are dropped:
    this function returns the one string and writes nothing.
    """
    base = Path(env['PI_CODING_AGENT_DIR']) if env.get('PI_CODING_AGENT_DIR') else (
        Path(env['HOME']) / '.pi' / 'agent' if env.get('HOME') else None)
    if base is None:
        return None
    try:
        settings = json.loads((base / 'settings.json').read_text(encoding='utf-8'))
    except (OSError, ValueError):
        return None
    if not isinstance(settings, dict):
        return None
    # Allow-list: copy the one string into a fresh map and drop every other key.
    kept: dict[str, str] = {}
    provider = settings.get('defaultProvider')
    if isinstance(provider, str) and provider:
        kept['defaultProvider'] = provider
    return kept.get('defaultProvider')

def argv_of(agent: str, launcher: Path, env: dict) -> list[str] | None:
    if agent == 'codex':
        return [str(launcher), 'login', 'status']
    if agent == 'claude':
        return [str(launcher), 'auth', 'status', '--json']
    provider = pi_provider(env)
    return None if provider is None else [str(launcher), 'auth', 'check', '--provider', provider, '--json', '--no-refresh']

def record(agent: str, snapshot: Path, out: Path, env: dict) -> dict:
    """Run `agent`'s status command (unless it cannot be formed) and write its redacted files; the record."""
    base = out / 'login-status'
    base.mkdir(parents=True, exist_ok=True)
    launcher = snapshot / 'bin' / agent
    argv = argv_of(agent, launcher, env)
    rec = {'agent': agent, 'launcher': str(launcher), 'argv': argv, 'ran': argv is not None, 'exit_code': None,
           'stdout_sha256': None, 'stderr_sha256': None,
           'raw_stdout_sha256': None, 'raw_stderr_sha256': None, 'redacted': True}
    if argv is None:
        rec |= {'conclusion': 'UNKNOWN', 'rule': 'pi: no defaultProvider in settings.json: not run'}
    else:
        try:
            p = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, env=env, timeout=TIMEOUT)
            code, stdout, stderr = p.returncode, p.stdout, p.stderr
        except subprocess.TimeoutExpired as e:
            code, stdout, stderr = None, e.stdout or b'', (e.stderr or b'') + f'\n[timed out after {TIMEOUT} s]'.encode()
        except OSError as e:
            code, stdout, stderr = None, b'', f'[not run: {type(e).__name__}: {e.strerror or e}]'.encode()
        raw_stdout_text = stdout.decode('utf-8', 'replace')
        raw_stderr_text = stderr.decode('utf-8', 'replace')
        conclusion, rule = conclude(agent, code, raw_stdout_text, raw_stderr_text)
        redacted_stdout = redact_text(raw_stdout_text).encode('utf-8')
        redacted_stderr = redact_text(raw_stderr_text).encode('utf-8')
        (base / f'{agent}.stdout').write_bytes(redacted_stdout)
        (base / f'{agent}.stderr').write_bytes(redacted_stderr)
        rec |= {'exit_code': code,
                'stdout_sha256': sha256(redacted_stdout), 'stderr_sha256': sha256(redacted_stderr),
                'raw_stdout_sha256': sha256(stdout), 'raw_stderr_sha256': sha256(stderr),
                'redacted': True, 'conclusion': conclusion, 'rule': rule}
    staged = base / f'.{agent}.json.tmp'
    staged.write_text(json.dumps(rec, ensure_ascii=False, indent=1) + '\n', encoding='utf-8')
    os.replace(staged, base / f'{agent}.json')
    return rec

def main(argv=None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--snapshot', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args(argv)
    for agent in AGENTS:
        rec = record(agent, a.snapshot, a.out, dict(os.environ))
        print(f"live_login_status: {agent}: {rec['conclusion']} ({rec['rule']})", file=sys.stderr)
    return 0

if __name__ == '__main__':
    sys.exit(main())
