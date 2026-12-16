"""Cancellation must preserve the measurer's ordered cleanup, including its raw compressor."""
import importlib.util
import json
from pathlib import Path
import signal
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

SOURCE = Path(__file__).resolve().parents[1] / 'regenerate.py'
spec = importlib.util.spec_from_file_location('regenerate', SOURCE)
regenerate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(regenerate)


def stat_bytes(comm: bytes, start: bytes) -> bytes:
    """`/proc/<pid>/stat` with field 22 (index 19 after the last `) `) set to `start`."""
    tail = b' '.join([b'S'] + [b'0'] * 18 + [start])
    return b'456 (' + comm + b') ' + tail


def stat_start(stat: bytes) -> bytes:
    return stat.rsplit(b') ', 1)[1].split()[19]


class Cancellation(unittest.TestCase):
    def test_active_measurer_gets_the_signal_before_its_compressor(self):
        # Fault seam: killpg would signal gzip at the same time, discarding completed raw rows.
        child = Mock(pid=123)
        owner = json.dumps({'pid': 456, 'start': '777'})
        stat = stat_bytes(b'measurer', b'777')
        self.assertEqual(stat_start(stat), b'777')
        with patch.object(Path, 'read_text', return_value=owner) as read_text, \
             patch.object(Path, 'read_bytes', return_value=stat) as read_bytes, \
             patch.object(regenerate.os, 'kill') as kill, \
             patch.object(regenerate.os, 'killpg') as killpg:
            regenerate.stop_child(child, Path('evidence'), 'ssh')
        read_text.assert_called_once()
        read_bytes.assert_called_once()
        kill.assert_called_once_with(456, signal.SIGTERM)
        killpg.assert_not_called()

    def test_queued_wrapper_without_a_measurer_is_stopped_as_its_owned_group(self):
        child = Mock(pid=123)
        with patch.object(Path, 'read_text', side_effect=FileNotFoundError), \
             patch.object(Path, 'read_bytes') as read_bytes, \
             patch.object(regenerate.os, 'kill') as kill, \
             patch.object(regenerate.os, 'killpg') as killpg:
            regenerate.stop_child(child, Path('evidence'), 'ssh')
        read_bytes.assert_not_called()
        kill.assert_not_called()
        killpg.assert_called_once_with(123, signal.SIGTERM)

    def test_reused_measurer_pid_is_never_signalled(self):
        child = Mock(pid=123)
        owner = json.dumps({'pid': 456, 'start': '777'})
        stat = stat_bytes(b'other', b'999')
        # The stat bytes that were actually read carry a different start time than the owner.
        self.assertEqual(stat_start(stat), b'999')
        self.assertNotEqual(stat_start(stat), b'777')
        with patch.object(Path, 'read_text', return_value=owner) as read_text, \
             patch.object(Path, 'read_bytes', return_value=stat) as read_bytes, \
             patch.object(regenerate.os, 'kill') as kill, \
             patch.object(regenerate.os, 'killpg') as killpg:
            regenerate.stop_child(child, Path('evidence'), 'ssh')
        read_text.assert_called_once()
        read_bytes.assert_called_once()
        kill.assert_not_called()
        killpg.assert_not_called()


class OutputIsolation(unittest.TestCase):
    def test_only_fresh_evidence_children_or_external_paths_are_allowed(self):
        for relative in ('.hoh-dev/self-tests/m4t07/run', '.hoh-dev/evidence/run'):
            self.assertTrue(regenerate.output_allowed(regenerate.ROOT / relative))
        for relative in ('', '.hoh-dev/self-tests', '.hoh-dev/evidence', 'tools',
                         '.hoh-dev/evidence/../../tools/new'):
            self.assertFalse(regenerate.output_allowed(regenerate.ROOT / relative))
        self.assertTrue(regenerate.output_allowed(regenerate.ROOT.parent / 's4af1-external'))

    def test_every_source_directory_is_refused_before_mkdir(self):
        for relative in ('tools/terminal-width/s4af1-forbidden', 'crates/s4af1-forbidden',
                         '.hoh-dev/s4af1-forbidden', 'tests/fixtures/s4af1-forbidden'):
            with self.subTest(path=relative), \
                 patch.object(Path, 'mkdir', side_effect=AssertionError('output creation reached source tree')):
                with self.assertRaises(SystemExit) as caught:
                    regenerate.main(['--out', str(regenerate.ROOT / relative)])
                self.assertEqual(caught.exception.code, 2)


class NonGitExport(unittest.TestCase):
    def test_without_a_git_checkout_or_slot_held_nothing_is_written(self):
        # M4T07S4A-302: the slot lookup precedes every output; before it, mkdir, the corpus rebuild and the
        # identity ran first and a non-Git export ended in a traceback beside a half-built directory.
        with tempfile.TemporaryDirectory() as parent:
            out = Path(parent) / 'run'
            with patch.object(regenerate.subprocess, 'check_output',
                              side_effect=subprocess.CalledProcessError(128, 'git')), \
                 patch.object(Path, 'mkdir', side_effect=AssertionError('output created before the slot check')):
                with self.assertRaisesRegex(RuntimeError, '--slot-held'):
                    regenerate.main(['--out', str(out), '--binary', str(SOURCE)])
            self.assertFalse(out.exists(), 'a failed slot lookup left an output directory')


if __name__ == '__main__':
    unittest.main()
