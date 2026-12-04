import http.server
import json
import os
import re
import subprocess
import sys
import threading
import unittest
from pathlib import Path
from urllib.parse import parse_qs, urlparse

from helpers import ROOT

SCRIPT = ROOT / 'scripts/dev/verify_ci_jobs.py'
WORKFLOW = ROOT / '.github/workflows/bundle-ci.yml'
CARGO_TOML = ROOT / 'Cargo.toml'
SHA = 'a' * 40
TOKEN = 'ghs_test_secret_token_never_print'


class FakeGitHubServer:
    """In-process HTTP stand-in for GitHub Actions' list-workflow-run-jobs endpoint."""

    def __init__(self, handler_fn):
        self.handler_fn = handler_fn
        self.requests = []
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                parsed = urlparse(self.path)
                params = {k: v[0] for k, v in parse_qs(parsed.query).items()}
                outer.requests.append((parsed.path, params, dict(self.headers)))
                status, body, extra_headers = outer.handler_fn(len(outer.requests), parsed.path, params, self.headers)
                payload = body.encode('utf-8') if isinstance(body, str) else json.dumps(body).encode('utf-8')
                self.send_response(status)
                self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', str(len(payload)))
                for k, v in (extra_headers or {}).items():
                    self.send_header(k, v)
                self.end_headers()
                self.wfile.write(payload)

            def log_message(self, format, *args):  # noqa: A002 - BaseHTTPRequestHandler signature
                pass

        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    @property
    def base_url(self):
        return f'http://127.0.0.1:{self.port}'

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)


def make_job(name, status='completed', conclusion='success', run_attempt=1, job_id=100, head_sha=SHA):
    return {
        'id': job_id,
        'name': name,
        'status': status,
        'conclusion': conclusion,
        'run_attempt': run_attempt,
        'head_sha': head_sha,
        'html_url': f'https://example.invalid/runs/1/job/{job_id}',
    }


def run_verifier(base_url, jobs, extra_args=(), env_overrides=None):
    env = os.environ.copy()
    env['PYTHONDONTWRITEBYTECODE'] = '1'
    env['GITHUB_TOKEN'] = TOKEN
    env['GITHUB_REPOSITORY'] = 'acme/hoh'
    env['GITHUB_RUN_ID'] = '424242'
    env['GITHUB_RUN_ATTEMPT'] = '1'
    env['GITHUB_SHA'] = SHA
    env['GITHUB_API_URL'] = base_url
    if env_overrides:
        for k, v in env_overrides.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
    argv = [sys.executable, str(SCRIPT), '--poll-seconds', '0.02', '--missing-grace-seconds', '0.1',
            '--timeout-seconds', '1.0', '--request-timeout-seconds', '2.0']
    for name in jobs:
        argv.extend(['--job', name])
    argv.extend(extra_args)
    return subprocess.run(argv, cwd=ROOT, env=env, capture_output=True, text=True, timeout=15)


class VerifyCiJobsTest(unittest.TestCase):
    def start_server(self, handler_fn):
        srv = FakeGitHubServer(handler_fn)
        self.addCleanup(srv.close)
        return srv

    def test_all_sibling_jobs_succeed(self):
        jobs = [
            make_job('product-static', job_id=1),
            make_job('product-client', job_id=2),
            make_job('product-core-agents', job_id=3),
            make_job('product', status='in_progress', conclusion=None, job_id=4),
        ]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': len(jobs), 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-static', 'product-client', 'product-core-agents'])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(srv.requests[0][0], '/repos/acme/hoh/actions/runs/424242/jobs')
        self.assertEqual(srv.requests[0][1].get('filter'), 'all')
        self.assertEqual(srv.requests[0][2].get('Authorization'), f'Bearer {TOKEN}')
        self.assertNotIn(TOKEN, r.stdout + r.stderr)

    def test_waits_for_in_progress_sibling_then_succeeds(self):
        def handler(n, p, q, h):
            done = n >= 3
            jobs = [
                make_job('product-static', job_id=1),
                make_job('product-client', status='completed' if done else 'in_progress',
                         conclusion='success' if done else None, job_id=2),
            ]
            return 200, {'total_count': 2, 'jobs': jobs}, None

        srv = self.start_server(handler)
        r = run_verifier(srv.base_url, ['product-static', 'product-client'])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertGreaterEqual(len(srv.requests), 3)

    def test_non_success_conclusions_fail_closed(self):
        for conclusion in ('failure', 'cancelled', 'timed_out', 'skipped', 'neutral', 'action_required', 'stale', None):
            with self.subTest(conclusion=conclusion):
                jobs = [
                    make_job('product-static', job_id=1),
                    make_job('product-client', status='completed', conclusion=conclusion, job_id=2),
                ]
                srv = self.start_server(lambda n, p, q, h, js=jobs: (200, {'total_count': 2, 'jobs': js}, None))
                r = run_verifier(srv.base_url, ['product-static', 'product-client'])
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
                self.assertIn('product-client', r.stdout + r.stderr)

    def test_missing_job_fails_after_grace_bound(self):
        jobs = [make_job('product-static', job_id=1)]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': 1, 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-static', 'product-client'])
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn('missing', (r.stdout + r.stderr).lower())

    def test_in_progress_job_fails_after_wait_bound(self):
        jobs = [make_job('product-client', status='in_progress', conclusion=None, job_id=2)]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': 1, 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-client'], extra_args=['--timeout-seconds', '0.15'])
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn('timed out', (r.stdout + r.stderr).lower())

    def test_rerun_failed_jobs_accepts_sibling_passed_in_attempt_1(self):
        # Attempt 1: product-client passed, product failed. Attempt 2 (--failed): only product re-runs.
        jobs = [
            make_job('product-client', status='completed', conclusion='success', run_attempt=1, job_id=10),
            make_job('product', status='completed', conclusion='failure', run_attempt=1, job_id=11),
            make_job('product', status='in_progress', conclusion=None, run_attempt=2, job_id=21),
        ]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': len(jobs), 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-client'], env_overrides={'GITHUB_RUN_ATTEMPT': '2'})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_rerun_failed_jobs_waits_for_retried_sibling_attempt_2(self):
        # Attempt 1: product-client failed -> product failed. Attempt 2 (--failed): both re-run.
        def handler(n, p, q, h):
            done = n >= 3
            jobs = [
                make_job('product-client', status='completed', conclusion='failure', run_attempt=1, job_id=10),
                make_job('product-client', status='completed' if done else 'in_progress',
                         conclusion='success' if done else None, run_attempt=2, job_id=20),
            ]
            return 200, {'total_count': len(jobs), 'jobs': jobs}, None

        srv = self.start_server(handler)
        r = run_verifier(srv.base_url, ['product-client'], env_overrides={'GITHUB_RUN_ATTEMPT': '2'})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertGreaterEqual(len(srv.requests), 3)

    def test_single_job_rerun_of_product_cannot_bypass_failed_sibling(self):
        # Attempt 1: product-client failed. Attempt 2: only product re-ran; sibling still failed in attempt 1.
        jobs = [
            make_job('product-client', status='completed', conclusion='failure', run_attempt=1, job_id=10),
            make_job('product', status='in_progress', conclusion=None, run_attempt=2, job_id=21),
        ]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': len(jobs), 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-client'], env_overrides={'GITHUB_RUN_ATTEMPT': '2'})
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_rerun_all_jobs_uses_attempt_2_over_attempt_1_success(self):
        # Attempt 1: product-client succeeded. Attempt 2 (re-run all): product-client fails.
        jobs = [
            make_job('product-client', status='completed', conclusion='success', run_attempt=1, job_id=10),
            make_job('product-client', status='completed', conclusion='failure', run_attempt=2, job_id=20),
        ]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': len(jobs), 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-client'], env_overrides={'GITHUB_RUN_ATTEMPT': '2'})
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_ignores_future_attempt_above_current(self):
        jobs = [
            make_job('product-client', status='completed', conclusion='failure', run_attempt=1, job_id=10),
            make_job('product-client', status='completed', conclusion='success', run_attempt=2, job_id=20),
        ]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': len(jobs), 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-client'], env_overrides={'GITHUB_RUN_ATTEMPT': '1'})
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_pull_request_expected_head_sha_overrides_merge_sha(self):
        pr_head = 'c' * 40
        jobs = [make_job('product-client', head_sha=pr_head, job_id=10)]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': 1, 'jobs': jobs}, None))
        r = run_verifier(
            srv.base_url,
            ['product-client'],
            env_overrides={'GITHUB_SHA': SHA, 'HOH_EXPECTED_HEAD_SHA': pr_head},
        )
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_mismatched_head_sha_fails(self):
        jobs = [make_job('product-client', head_sha='b' * 40, job_id=10)]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': 1, 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-client'])
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn('sha', (r.stdout + r.stderr).lower())

    def test_duplicate_job_name_in_same_attempt_fails(self):
        jobs = [
            make_job('product-client', run_attempt=1, job_id=10),
            make_job('product-client', run_attempt=1, job_id=11),
        ]
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': 2, 'jobs': jobs}, None))
        r = run_verifier(srv.base_url, ['product-client'])
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn('ambiguous', (r.stdout + r.stderr).lower())

    def test_paginates_across_pages(self):
        page1 = [make_job(f'other-{i}', job_id=i) for i in range(1, 101)]
        page2 = [make_job('product-client', job_id=101)]

        def handler(n, p, q, h):
            page = int(q.get('page', '1'))
            return 200, {'total_count': 101, 'jobs': page1 if page == 1 else page2}, None

        srv = self.start_server(handler)
        r = run_verifier(srv.base_url, ['product-client'])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual([req[1].get('page') for req in srv.requests[:2]], ['1', '2'])

    def test_transient_503_retries_then_succeeds_and_403_fails_closed(self):
        jobs = [make_job('product-client', job_id=1)]

        def handler_503(n, p, q, h):
            if n == 1:
                return 503, {'message': 'service unavailable'}, None
            return 200, {'total_count': 1, 'jobs': jobs}, None

        srv = self.start_server(handler_503)
        r = run_verifier(srv.base_url, ['product-client'])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

        srv403 = self.start_server(lambda n, p, q, h: (403, {'message': 'Resource not accessible by integration'}, None))
        r403 = run_verifier(srv403.base_url, ['product-client'])
        self.assertEqual(r403.returncode, 1, r403.stdout + r403.stderr)
        self.assertEqual(len(srv403.requests), 1)
        self.assertNotIn(TOKEN, r403.stdout + r403.stderr)

    def test_missing_env_vars_fail_closed(self):
        srv = self.start_server(lambda n, p, q, h: (200, {'total_count': 0, 'jobs': []}, None))
        for var in ('GITHUB_TOKEN', 'GITHUB_REPOSITORY', 'GITHUB_RUN_ID', 'GITHUB_RUN_ATTEMPT', 'GITHUB_SHA'):
            with self.subTest(var=var):
                r = run_verifier(srv.base_url, ['product-client'], env_overrides={var: None})
                self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
                self.assertIn(var, r.stderr)


class BundleCiWorkflowContractTest(unittest.TestCase):
    """Verify .github/workflows/bundle-ci.yml keeps the required check complete without coverage gaps."""

    def test_parallel_split_covers_every_excluded_member_and_verifies_all_siblings(self):
        text = WORKFLOW.read_text(encoding='utf-8')
        # Parse top-level job blocks under `jobs:`.
        jobs_section = text.split('\njobs:\n', 1)[1]
        job_blocks = {}
        cur = None
        for line in jobs_section.splitlines():
            m = re.match(r'^  ([a-zA-Z0-9_-]+):\s*$', line)
            if m:
                cur = m.group(1)
                job_blocks[cur] = []
            elif cur is not None:
                job_blocks[cur].append(line)

        self.assertIn('product', job_blocks)
        product_text = '\n'.join(job_blocks['product'])
        # Required check must have actions: read + contents: read, timeout >= 100, and no blocking needs:.
        self.assertRegex(product_text, r'(?m)^\s+contents:\s*read\s*$')
        self.assertRegex(product_text, r'(?m)^\s+actions:\s*read\s*$')
        self.assertIn('HOH_EXPECTED_HEAD_SHA: ${{ github.event.pull_request.head.sha || github.sha }}', product_text)
        self.assertNotRegex(product_text, r'(?m)^\s+needs:\s*')
        m_timeout = re.search(r'(?m)^\s+timeout-minutes:\s*(\d+)\s*$', product_text)
        self.assertIsNotNone(m_timeout)
        self.assertGreaterEqual(int(m_timeout.group(1)), 100)

        # Every sibling job verified by `product` must exist as a job in the workflow.
        verified = re.findall(r'--job\s+([a-zA-Z0-9_-]+)', product_text)
        self.assertTrue(verified, 'product must verify its parallel sibling jobs')
        self.assertEqual(len(verified), len(set(verified)), f'duplicate --job entries: {verified}')
        for sibling in verified:
            self.assertIn(sibling, job_blocks, f'verified sibling {sibling} is not defined in bundle-ci.yml')

        # Every crate excluded from `product`'s `cargo test --workspace` must be tested by one of the verified siblings.
        excluded = set(re.findall(r'--exclude\s+([a-zA-Z0-9_-]+)', product_text))
        sibling_tested = set()
        for sibling in verified:
            sib_text = '\n'.join(job_blocks[sibling])
            for cmd_line in sib_text.splitlines():
                if 'cargo test' in cmd_line and '--ignored' not in cmd_line:
                    sibling_tested.update(re.findall(r'-p\s+([a-zA-Z0-9_-]+)', cmd_line))
        self.assertEqual(
            excluded,
            sibling_tested,
            f'excluded crates {sorted(excluded)} must exactly match sibling-tested crates {sorted(sibling_tested)}',
        )
        # Workspace command in product must remain `cargo test --workspace` so new crates are automatically covered.
        self.assertIn('cargo test --workspace', product_text)
        # All original checks (static.sh, cargo deny, both fault-matrix --ignored tests) must run in product or a verified sibling.
        covered_text = '\n'.join(['\n'.join(job_blocks[j]) for j in ['product', *verified]])
        self.assertIn('bash scripts/product/static.sh', covered_text)
        self.assertIn('cargo deny --locked check', covered_text)
        self.assertIn('cargo test -p hoh-app --locked --test db_faults -- --ignored', covered_text)
        self.assertIn(
            'persistence::selftest::tests::a_file_system_that_fills_before_the_probes_commit_is_db_full',
            covered_text,
        )


if __name__ == '__main__':
    unittest.main()
