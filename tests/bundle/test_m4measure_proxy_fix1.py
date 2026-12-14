"""M4-T10 S2-B r6 phase A fix 1: the consumer side of DC-T10S2B-OBS r6 Amendment 3 C2.5 (R-1200). An ended
response's last `body` offset is its `decoded_bytes` (relation (iv), scripts/product/m4measure/proxy_checks.py), and
the request byte count `tui_path` reports (`Request.bytes`, the last body offset) must equal that fact: Codex's
converter probe (crosscheck.py test_terminal_consumer: a `body` of 300000 inserted into a valid run's artifact
response, its body_end still 1024 decoded bytes) is OBSERVATION_INVALID, never a page-bytes verdict on 300000.
Synthetic logs (test_m4measure_tui's generator), converter evidence only."""
import sys, unittest
from helpers import ROOT

sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import tui_path  # noqa: E402
import test_m4measure_tui as t  # noqa: E402


class T10S2BR6Fix1Consumer(unittest.TestCase):
    """C2.5: the consumer's request byte count is bound to the ended response's decoded bytes."""

    def test_s2b_r6_fix1_r1200_an_extra_body_offset_makes_the_observation_invalid(self):
        proxy, driver = t.valid_run()
        body = t.nth(proxy, 'body', 1)
        end = t.nth(proxy, 'body_end', 1)
        self.assertEqual((end['of'], end['decoded_bytes']), (body['of'], 1024))
        self.assertEqual(tui_path.cache_verdict(t.model(proxy, driver))['status'], 'PASS')
        extra = t.insert(proxy, body['seq'], {'kind': 'body', 'of': body['of'], 'offset': 300000})
        m = t.model(extra, driver)
        self.assertEqual(tui_path.cache_verdict(m).get('reason'), 'OBSERVATION_INVALID')
        t.is_invalid(self, m, 'decoded')

    def test_s2b_r6_fix1_r1200_a_body_end_short_of_its_body_offset_is_invalid(self):
        # The other direction: the body_end's decoded_bytes below the last offset (the relations' sums kept: only the
        # decoded count moved) is refused by the consumer's own binding, whatever (iv) says.
        proxy, driver = t.valid_run()
        end = t.nth(proxy, 'body_end', 1)
        lines = [dict(x, decoded_bytes=1000) if x['seq'] == end['seq'] else x for x in proxy]
        t.is_invalid(self, t.model(lines, driver), 'decoded')


if __name__ == '__main__':
    unittest.main()
