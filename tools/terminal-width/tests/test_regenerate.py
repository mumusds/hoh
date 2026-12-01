"""Cancellation must preserve the measurer's ordered cleanup, including its raw compressor."""
import importlib.util
import json
from pathlib import Path
import signal
import unittest
from unittest.mock import Mock, patch

SOURCE = Path(__file__).resolve().parents[1] / 'regenerate.py'
spec = importlib.util.spec_from_file_location('regenerate', SOURCE)
regenerate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(regenerate)

class Cancellation(unittest.TestCase):
    def test_active_measurer_gets_the_signal_before_its_compressor(self):
        # Fault seam: killpg would signal gzip at the same time, discarding completed raw rows.
        child = Mock(pid=123)
        owner = json.dumps({'pid': 456, 'start': '777'})
        stat = '456 (measurer) ' + ' '.join(['S'] + ['0'] * 18 + ['777'])
        with patch.object(Path, 'read_text', side_effect=[owner, stat]), \
             patch.object(regenerate.os, 'kill') as kill, \
             patch.object(regenerate.os, 'killpg') as killpg:
            regenerate.stop_child(child, Path('evidence'), 'ssh')
        kill.assert_called_once_with(456, signal.SIGTERM)
        killpg.assert_not_called()

    def test_queued_wrapper_without_a_measurer_is_stopped_as_its_owned_group(self):
        child = Mock(pid=123)
        with patch.object(Path, 'read_text', side_effect=FileNotFoundError), \
             patch.object(regenerate.os, 'kill') as kill, \
             patch.object(regenerate.os, 'killpg') as killpg:
            regenerate.stop_child(child, Path('evidence'), 'ssh')
        kill.assert_not_called()
        killpg.assert_called_once_with(123, signal.SIGTERM)

    def test_reused_measurer_pid_is_never_signalled(self):
        child = Mock(pid=123)
        owner = json.dumps({'pid': 456, 'start': '777'})
        stat = '456 (other) ' + ' '.join(['S'] + ['0'] * 18 + ['999'])
        with patch.object(Path, 'read_text', side_effect=[owner, stat]), \
             patch.object(regenerate.os, 'kill') as kill, \
             patch.object(regenerate.os, 'killpg') as killpg:
            regenerate.stop_child(child, Path('evidence'), 'ssh')
        kill.assert_not_called()
        killpg.assert_not_called()

if __name__ == '__main__':
    unittest.main()
