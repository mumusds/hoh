"""The fault rule table and the allowed-terminal table of docs/adr/ADR-045.md decision 6 (DC-S2-EVIDENCE rev 3 (1)),
for adapter-live.sh's doctor post-assertion (decision 7 (b)/(e)). The same table as the driver's
crates/hoh-app/tests/public_streams_live/faults.rs; tests/bundle/test_live_adapter.py checks both against the recordings
the table cites (every cited positive line, every cited negative line), so the two cannot drift apart.

Only recorded shapes are rules: codex's `unauthorized`, `rateLimitExceeded`, the spend-limit values and
`responseTooManyFailedAttempts{5xx}` have no recording on the snapshot version and match nothing (S2B2-R-202)."""
from __future__ import annotations
import json

AUTH, QUOTA, SERVICE = 'auth', 'quota', 'service'
CODEX_TOO_MANY_429 = 'codex.app.responseTooManyFailedAttempts.429'
CODEX_INTERNAL = 'codex.app.internalServerError'
CODEX_CONNECTION_5XX = 'codex.app.httpConnectionFailed.5xx'

# family of a raw log file name (the adapters' names: claude.rs:589, pi.rs:699, codex/app_server.rs:1040, codex.rs:485)
def family_of(agent: str, name: str) -> str | None:
    if agent == 'codex':
        if name.endswith('app-server.stdout.jsonl'):
            return 'codex-app-server'
        if name.endswith('exec.stdout.jsonl'):
            return 'codex-exec'
        return None
    if agent in ('claude', 'pi') and name.endswith('stdout.jsonl'):
        return agent
    return None

def frames_of(text: str) -> list:
    """One value per physical line; a line that is not JSON is None."""
    out = []
    for line in text.split('\n')[:-1] if text.endswith('\n') else text.split('\n'):
        try:
            out.append(json.loads(line))
        except ValueError:
            out.append(None)
    return out

def _get(value, *keys):
    for k in keys:
        if not isinstance(value, dict):
            return None
        value = value.get(k)
    return value

def _int(value):
    return value if isinstance(value, int) and not isinstance(value, bool) else None

def _status_of(info, key):
    if not isinstance(info, dict) or len(info) != 1:
        return None
    return _int(_get(info, key, 'httpStatusCode'))

def _codex_info(info):
    if isinstance(info, str):
        return {'usageLimitExceeded': ('codex.app.usageLimitExceeded', QUOTA),
                'serverOverloaded': ('codex.app.serverOverloaded', SERVICE),
                'internalServerError': (CODEX_INTERNAL, SERVICE)}.get(info)
    if _status_of(info, 'responseTooManyFailedAttempts') == 429:
        return (CODEX_TOO_MANY_429, QUOTA)
    code = _status_of(info, 'httpConnectionFailed')
    if code in (401, 403):
        return ('codex.app.httpConnectionFailed.401_403', AUTH)
    if code is not None and 500 <= code <= 599:
        return (CODEX_CONNECTION_5XX, SERVICE)
    return None

def _pi_last_assistant(frames, i):
    for f in reversed(frames[:i]):
        if isinstance(f, dict) and f.get('type') in ('message_end', 'turn_end') and _get(f, 'message', 'role') == 'assistant':
            return f['message']
    return None

def _pi_status(text):
    if not isinstance(text, str) or len(text) < 5 or not text[:3].isdigit() or not text[:3].isascii() or text[3] != ' ':
        return None
    body = text[4:]
    if not (body.startswith('{') and body.endswith('}')):
        return None
    try:
        return int(text[:3]), json.loads(body)
    except ValueError:
        return None

def rule_of(family: str, frames: list, i: int):
    """(rule id, tag) of frame i of one attempt's raw log, or None."""
    return None  # red
    if i >= len(frames) or not isinstance(frames[i], dict):
        return None
    f = frames[i]
    if family == 'claude':
        if f.get('type') == 'assistant':
            return {'rate_limit': ('claude.assistant.rate_limit', QUOTA), 'server_error': ('claude.assistant.server_error', SERVICE),
                    'authentication_failed': ('claude.assistant.authentication_failed', AUTH)}.get(f.get('error')) \
                if isinstance(f.get('error'), str) else None
        if f.get('type') == 'result':
            code = _int(f.get('api_error_status'))
            if code == 429:
                return ('claude.result.429', QUOTA)
            if code is not None and 500 <= code <= 599:
                return ('claude.result.5xx', SERVICE)
            if code in (401, 403):
                return ('claude.result.401_403', AUTH)
        return None
    if family == 'codex-app-server':
        if f.get('method') == 'error':
            if _get(f, 'params', 'willRetry') is not False:
                return None
            return _codex_info(_get(f, 'params', 'error', 'codexErrorInfo'))
        if f.get('method') == 'turn/completed' and _get(f, 'params', 'turn', 'status') == 'failed':
            return _codex_info(_get(f, 'params', 'turn', 'error', 'codexErrorInfo'))
        return None
    if family == 'codex-exec':
        message = f.get('message') if f.get('type') == 'error' else None
        if not isinstance(message, str):
            return None
        if message.startswith('You’ve hit your usage limit'):
            return ('codex.exec.usage_limit', QUOTA)
        if message.startswith('unexpected status 401 Unauthorized'):
            return ('codex.exec.401', AUTH)
        return None
    if family == 'pi':
        if f.get('type') == 'response' and f.get('command') == 'prompt' and f.get('success') is False \
                and isinstance(f.get('error'), str) and f['error'].startswith('No API key found'):
            return ('pi.prompt.no_api_key', AUTH)
        if f.get('type') != 'agent_end' or f.get('willRetry') is not False:
            return None
        message = _pi_last_assistant(frames, i)
        if not isinstance(message, dict) or message.get('stopReason') != 'error':
            return None
        parsed = _pi_status(message.get('errorMessage'))
        if parsed is None:
            return None
        code, body = parsed
        error = body.get('error') if isinstance(body, dict) else None
        error = error if isinstance(error, dict) else {}
        if code == 429 and error.get('type') == 'rate_limit_error':
            return ('pi.agent_end.429', QUOTA)
        if code == 400 and error.get('type') == 'invalid_request_error' and isinstance(error.get('message'), str) \
                and 'credit balance is too low' in error['message']:
            return ('pi.agent_end.400_credit', QUOTA)
        if 500 <= code <= 599:
            return ('pi.agent_end.5xx', SERVICE)
        if code in (401, 403):
            return ('pi.agent_end.401_403', AUTH)
        if code == 402:
            return ('pi.agent_end.402', QUOTA)
        return None
    raise ValueError(f'unknown family {family}')

def tagged(family: str, frames: list) -> list:
    """Every matching frame: (1-based line, rule id, tag)."""
    return [(i + 1,) + r for i in range(len(frames)) if (r := rule_of(family, frames, i)) is not None]

def allowed(family: str, rule: tuple, failure: str | None, state: str = 'FAILED') -> bool:
    """The allowed-terminal table: whether the product's end (`state`, `failure`) is one the family's fault handling
    gives for `rule` (id, tag). CANCELLED is always allowed; SETTLED never."""
    return False  # red
    if state == 'CANCELLED':
        return True
    if state != 'FAILED' or not isinstance(failure, str):
        return False
    rid, tag = rule
    if tag == AUTH:
        return failure == 'BLOCKED_AUTH'
    if family == 'claude':
        return failure == 'is_error'
    if family == 'codex-app-server' and tag == QUOTA:
        return failure in ('TRANSIENT_EXTERNAL', 'usageLimitExceeded') or (failure == 'turn failed' and rid == CODEX_TOO_MANY_429)
    if family == 'codex-app-server':
        return failure == 'TRANSIENT_EXTERNAL' or (failure == 'internalServerError' and rid == CODEX_INTERNAL) \
            or (failure == 'turn failed' and rid == CODEX_CONNECTION_5XX)
    if family == 'codex-exec':
        return tag == QUOTA and failure == 'turn failed'
    if family == 'pi':
        return failure == 'PERMANENT_EXTERNAL'
    return False
