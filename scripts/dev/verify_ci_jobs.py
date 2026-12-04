#!/usr/bin/env python3
"""Verify that parallel sibling jobs of the current GitHub Actions workflow run succeeded.

Branch protection requires only `bundle (3.11..3.14)` and `product`. When `product` splits heavy Rust checks
(static checks, client/inventory tests, core/agents tests) onto parallel runners to stay well under the job
timeout without sharing one 4-vCPU runner, `product` runs this verifier as its final step using the workflow's
`GITHUB_TOKEN` (`permissions: actions: read`).

Fail-closed semantics:
- Queries `GET /repos/{owner}/{repo}/actions/runs/{run_id}/jobs?filter=all&per_page=100` (paginated).
- For each required sibling job name, considers only records with `1 <= run_attempt <= GITHUB_RUN_ATTEMPT`,
  taking the highest `run_attempt` present (so a `rerun-failed-jobs` that did not re-run an already-green sibling
  accepts its green prior attempt, a `rerun-failed-jobs` or `rerun-all` that did re-run the sibling waits for and
  judges the new attempt, and a single-job rerun of `product` cannot bypass a failed sibling).
- Fails closed on any non-`success` conclusion (`failure`, `cancelled`, `timed_out`, `skipped`, `neutral`,
  `action_required`, `stale`, `None`), missing job past `--missing-grace-seconds`, in-progress job past
  `--timeout-seconds`, `head_sha` mismatch, duplicate job names in the same attempt, missing environment
  variables, or non-retryable / repeated GitHub API errors.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

REPO_RE = re.compile(r'^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$')
SHA_RE = re.compile(r'^[0-9a-fA-F]{40,64}$')
PER_PAGE = 100
MAX_PAGES = 50


class NonRetryableApiError(RuntimeError):
    pass


class TransientApiError(RuntimeError):
    def __init__(self, message: str, retry_after: float | None = None):
        super().__init__(message)
        self.retry_after = retry_after


def parse_args(argv: list[str]) -> argparse.Namespace:
    p = argparse.ArgumentParser(description='Verify parallel sibling GitHub Actions jobs succeeded.')
    p.add_argument('--job', action='append', dest='jobs', required=True, help='Exact sibling job name (repeatable)')
    p.add_argument('--timeout-seconds', type=float, default=1200.0, help='Max wall time to wait for pending jobs')
    p.add_argument('--missing-grace-seconds', type=float, default=60.0, help='Max wait before a missing job fails')
    p.add_argument('--poll-seconds', type=float, default=15.0, help='Seconds between API polls')
    p.add_argument('--request-timeout-seconds', type=float, default=20.0, help='Per-HTTP-request timeout')
    p.add_argument('--max-api-errors', type=int, default=5, help='Consecutive transient API errors before failing')
    p.add_argument('--api-base', default=None, help='Override GitHub API base URL (default: GITHUB_API_URL)')
    args = p.parse_args(argv)
    if args.timeout_seconds <= 0 or args.missing_grace_seconds < 0 or args.poll_seconds <= 0:
        p.error('timeout-seconds and poll-seconds must be > 0, missing-grace-seconds must be >= 0')
    if args.request_timeout_seconds <= 0 or args.max_api_errors < 1:
        p.error('request-timeout-seconds must be > 0 and max-api-errors must be >= 1')
    seen: set[str] = set()
    unique_jobs: list[str] = []
    for name in args.jobs:
        if not name or name in seen:
            p.error(f'invalid or duplicate --job: {name!r}')
        seen.add(name)
        unique_jobs.append(name)
    args.jobs = unique_jobs
    return args


def load_env(api_base_override: str | None) -> tuple[str, str, int, int, str, str]:
    missing = [k for k in ('GITHUB_TOKEN', 'GITHUB_REPOSITORY', 'GITHUB_RUN_ID', 'GITHUB_RUN_ATTEMPT', 'GITHUB_SHA')
               if not os.environ.get(k, '').strip()]
    if missing:
        raise ValueError(f'missing required environment variable(s): {", ".join(missing)}')
    token = os.environ['GITHUB_TOKEN'].strip()
    repo = os.environ['GITHUB_REPOSITORY'].strip()
    run_id_s = os.environ['GITHUB_RUN_ID'].strip()
    attempt_s = os.environ['GITHUB_RUN_ATTEMPT'].strip()
    # On `pull_request`, GITHUB_SHA is the ephemeral merge commit while the Jobs API reports `head_sha` as the PR
    # branch head (`github.event.pull_request.head.sha`). The workflow passes HOH_EXPECTED_HEAD_SHA for both events.
    sha = os.environ.get('HOH_EXPECTED_HEAD_SHA', '').strip() or os.environ['GITHUB_SHA'].strip()
    if not REPO_RE.match(repo):
        raise ValueError(f'invalid GITHUB_REPOSITORY: {repo!r}')
    if not run_id_s.isdigit() or int(run_id_s) <= 0:
        raise ValueError(f'invalid GITHUB_RUN_ID: {run_id_s!r}')
    if not attempt_s.isdigit() or int(attempt_s) <= 0:
        raise ValueError(f'invalid GITHUB_RUN_ATTEMPT: {attempt_s!r}')
    if not SHA_RE.match(sha):
        raise ValueError(f'invalid GITHUB_SHA: {sha!r}')
    api_base = (api_base_override or os.environ.get('GITHUB_API_URL') or 'https://api.github.com').rstrip('/')
    return token, repo, int(run_id_s), int(attempt_s), sha, api_base


def fetch_page(url: str, token: str, timeout: float) -> dict:
    req = urllib.request.Request(
        url,
        headers={
            'Accept': 'application/vnd.github+json',
            'Authorization': f'Bearer {token}',
            'X-GitHub-Api-Version': '2022-11-28',
            'User-Agent': 'hoh-ci-verify',
        },
        method='GET',
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read()
    except urllib.error.HTTPError as e:
        code = e.code
        retry_after = None
        ra_header = e.headers.get('Retry-After') if e.headers else None
        if ra_header and ra_header.strip().isdigit():
            retry_after = float(ra_header.strip())
        snippet = ''
        try:
            snippet = e.read(300).decode('utf-8', errors='replace').strip()
        except OSError:
            pass
        msg = f'GitHub API HTTP {code}: {snippet or e.reason}'
        if code == 429 or 500 <= code < 600:
            raise TransientApiError(msg, retry_after=retry_after) from None
        raise NonRetryableApiError(msg) from None
    except (urllib.error.URLError, TimeoutError, OSError) as e:
        raise TransientApiError(f'GitHub API request error: {e}') from None
    try:
        data = json.loads(raw.decode('utf-8'))
    except (UnicodeDecodeError, json.JSONDecodeError) as e:
        raise TransientApiError(f'GitHub API invalid JSON: {e}') from None
    if not isinstance(data, dict) or not isinstance(data.get('jobs'), list):
        raise TransientApiError('GitHub API response missing jobs list')
    return data


def list_run_jobs(api_base: str, repo: str, run_id: int, token: str, timeout: float) -> list[dict]:
    all_jobs: list[dict] = []
    total_count: int | None = None
    for page in range(1, MAX_PAGES + 1):
        query = urllib.parse.urlencode({'filter': 'all', 'per_page': PER_PAGE, 'page': page})
        url = f'{api_base}/repos/{repo}/actions/runs/{run_id}/jobs?{query}'
        data = fetch_page(url, token, timeout)
        if isinstance(data.get('total_count'), int):
            total_count = data['total_count']
        batch = data['jobs']
        all_jobs.extend(batch)
        if len(batch) < PER_PAGE:
            return all_jobs
        if total_count is not None and len(all_jobs) >= total_count:
            return all_jobs
    raise NonRetryableApiError(f'exceeded {MAX_PAGES} pages ({len(all_jobs)} jobs) listing run {run_id}')


def evaluate_job(
    name: str,
    jobs: list[dict],
    run_id: int,
    current_attempt: int,
    expected_sha: str,
) -> tuple[str, dict | None, str]:
    matches = [
        j for j in jobs
        if isinstance(j, dict)
        and j.get('name') == name
        and isinstance(j.get('run_attempt'), int)
        and 1 <= j['run_attempt'] <= current_attempt
    ]
    if not matches:
        return 'missing', None, f'missing from run (attempts <= {current_attempt})'
    max_attempt = max(j['run_attempt'] for j in matches)
    latest = [j for j in matches if j['run_attempt'] == max_attempt]
    if len(latest) != 1:
        ids = [j.get('id') for j in latest]
        return 'failed', latest[0], f'ambiguous: {len(latest)} jobs in attempt {max_attempt} (ids={ids})'
    job = latest[0]
    got_run_id = job.get('run_id')
    if got_run_id is not None and got_run_id != run_id:
        return 'failed', job, f'run_id mismatch: got {got_run_id!r}, expected {run_id!r}'
    got_sha = job.get('head_sha')
    if got_sha != expected_sha:
        return 'failed', job, f'head_sha mismatch: got {got_sha!r}, expected {expected_sha!r}'
    status = job.get('status')
    conclusion = job.get('conclusion')
    if status == 'completed':
        if conclusion == 'success':
            return 'ok', job, f'attempt {max_attempt} completed/success'
        return 'failed', job, f'attempt {max_attempt} completed with conclusion={conclusion!r}'
    return 'pending', job, f'attempt {max_attempt} status={status!r}'


def format_report(results: list[tuple[str, str, dict | None, str]]) -> str:
    lines = []
    for name, state, job, detail in results:
        url = job.get('html_url', '') if isinstance(job, dict) else ''
        suffix = f' ({url})' if url else ''
        lines.append(f'  - {name}: {state.upper()} — {detail}{suffix}')
    return '\n'.join(lines)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    try:
        token, repo, run_id, current_attempt, expected_sha, api_base = load_env(args.api_base)
    except ValueError as e:
        print(f'verify_ci_jobs: {e}', file=sys.stderr)
        return 2

    start = time.monotonic()
    consecutive_errors = 0
    last_states: dict[str, tuple[str, str]] = {}

    while True:
        try:
            jobs = list_run_jobs(api_base, repo, run_id, token, args.request_timeout_seconds)
            consecutive_errors = 0
        except NonRetryableApiError as e:
            print(f'verify_ci_jobs: FAILED: {e}', file=sys.stderr)
            return 1
        except TransientApiError as e:
            consecutive_errors += 1
            elapsed = time.monotonic() - start
            remaining = args.timeout_seconds - elapsed
            print(f'verify_ci_jobs: transient API error ({consecutive_errors}/{args.max_api_errors}): {e}',
                  file=sys.stderr, flush=True)
            if consecutive_errors >= args.max_api_errors or remaining <= 0:
                print('verify_ci_jobs: FAILED: giving up after transient API errors', file=sys.stderr)
                return 1
            sleep_for = args.poll_seconds if e.retry_after is None else max(args.poll_seconds, e.retry_after)
            time.sleep(min(sleep_for, remaining))
            continue

        results = [(name, *evaluate_job(name, jobs, run_id, current_attempt, expected_sha)) for name in args.jobs]
        cur_states = {name: (state, detail) for name, state, _, detail in results}
        if cur_states != last_states:
            print(f'verify_ci_jobs (run={run_id} attempt={current_attempt}):\n{format_report(results)}', flush=True)
            last_states = cur_states

        failed = [r for r in results if r[1] == 'failed']
        if failed:
            print(f'verify_ci_jobs: FAILED: sibling job check failed:\n{format_report(results)}', file=sys.stderr)
            return 1

        if all(r[1] == 'ok' for r in results):
            print('verify_ci_jobs: PASS: all sibling jobs succeeded.', flush=True)
            return 0

        elapsed = time.monotonic() - start
        missing = [r for r in results if r[1] == 'missing']
        if missing and elapsed >= args.missing_grace_seconds:
            names = ', '.join(r[0] for r in missing)
            print(f'verify_ci_jobs: FAILED: missing sibling job(s) after {elapsed:.1f}s: {names}\n'
                  f'{format_report(results)}', file=sys.stderr)
            return 1

        remaining = args.timeout_seconds - elapsed
        if remaining <= 0:
            print(f'verify_ci_jobs: FAILED: timed out after {elapsed:.1f}s waiting for sibling jobs:\n'
                  f'{format_report(results)}', file=sys.stderr)
            return 1

        next_wait = min(args.poll_seconds, remaining)
        if missing:
            next_wait = min(next_wait, max(0.01, args.missing_grace_seconds - elapsed))
        time.sleep(next_wait)


if __name__ == '__main__':
    raise SystemExit(main())
