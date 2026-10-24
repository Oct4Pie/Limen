
try:
    from tools.guest_test_env import protect_guest_tests
except ModuleNotFoundError:
    import sys as _test_sys
    from pathlib import Path as _TestPath
    _test_sys.path.insert(0, str(_TestPath(__file__).resolve().parents[1]))
    from guest_test_env import protect_guest_tests

protect_guest_tests()

import contextlib
import importlib.machinery
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader('status_volume_fixture', str(ROOT / 'guest/runtime/limen-status'))
spec = importlib.util.spec_from_loader(loader.name, loader)
status = importlib.util.module_from_spec(spec)
loader.exec_module(status)


class VolumeTests(unittest.TestCase):
    def test_server_volume_reaches_panel(self):
        with (patch.object(status, 'run', return_value=subprocess.CompletedProcess([], 0, '75\n', '')) as run,
              contextlib.redirect_stdout(io.StringIO()) as output):
            status.volume()
        self.assertIn('75%', output.getvalue())
        run.assert_called_once_with('/usr/local/bin/limen-volume', 'get')

    def test_missing_server_stays_visible_without_opening_hardware(self):
        with (patch.object(status, 'run', return_value=subprocess.CompletedProcess([], 1, '', 'unavailable')) as run,
              contextlib.redirect_stdout(io.StringIO()) as output):
            status.volume()
        self.assertIn('Audio off', output.getvalue())
        self.assertEqual(run.call_count, 1)

    def test_muted_and_malformed_sink_volume(self):
        loader = importlib.machinery.SourceFileLoader('volume_fixture', str(ROOT / 'guest/runtime/limen-volume'))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        volume = importlib.util.module_from_spec(spec)
        loader.exec_module(volume)
        self.assertEqual(volume.level('Volume: 0.75'), 75)
        self.assertEqual(volume.level('Volume: 0.75 [MUTED]'), 0)
        self.assertEqual(volume.level('Volume: 1.50'), 100)
        with self.assertRaises(ValueError):
            volume.level('No default sink')

    def test_setting_slider_unmutes_sink_and_caps_gain(self):
        loader = importlib.machinery.SourceFileLoader('volume_set_fixture', str(ROOT / 'guest/runtime/limen-volume'))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        volume = importlib.util.module_from_spec(spec)
        loader.exec_module(volume)
        with (patch.object(sys, 'argv', ['limen-volume', 'set', '50']),
              patch.object(volume, 'command', return_value=subprocess.CompletedProcess([], 0, '', '')) as command,
              self.assertRaises(SystemExit) as exited):
            volume.main()
        self.assertEqual(exited.exception.code, 0)
        self.assertEqual(command.call_args_list, [
            unittest.mock.call('set-volume', '--limit', '1', '@DEFAULT_AUDIO_SINK@', '50%'),
            unittest.mock.call('set-mute', '@DEFAULT_AUDIO_SINK@', '0')])


if __name__ == '__main__':
    unittest.main()
