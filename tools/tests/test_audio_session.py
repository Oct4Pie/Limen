import importlib.machinery
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader('audio_session_fixture', str(ROOT / 'guest/runtime/limen-audio-session'))
spec = importlib.util.spec_from_loader(loader.name, loader)
audio = importlib.util.module_from_spec(spec)
loader.exec_module(audio)


class AudioSessionTests(unittest.TestCase):
    def test_runtime_directory_is_private_and_symlink_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary) / 'run'
            with patch.dict(os.environ, XDG_RUNTIME_DIR=str(runtime)):
                self.assertEqual(audio.check_runtime(), runtime)
                self.assertEqual(runtime.stat().st_mode & 0o777, 0o700)
            link = Path(temporary) / 'link'
            link.symlink_to(runtime)
            with patch.dict(os.environ, XDG_RUNTIME_DIR=str(link)), self.assertRaises(ValueError):
                audio.check_runtime()

    def test_daemon_exit_stops_peers_and_clears_readiness(self):
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary)
            ready = runtime / 'limen-audio.ready'
            ready.touch()
            children = [Mock(), Mock(), Mock()]
            for child in children:
                child.poll.return_value = None
            children[1].poll.return_value = 7
            children[1].returncode = 7
            with (patch.dict(os.environ, XDG_CACHE_HOME=temporary),
                  patch.object(audio.signal, 'signal'),
                  patch.object(audio.subprocess, 'Popen', side_effect=children),
                  self.assertRaisesRegex(RuntimeError, 'wireplumber:exit=7')):
                audio.serve(runtime)
            self.assertFalse(ready.exists())
            children[0].terminate.assert_called_once()
            children[2].terminate.assert_called_once()
            children[1].terminate.assert_not_called()

    def test_dummy_sink_never_announces_ready(self):
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary)
            child = Mock()
            child.poll.return_value = None
            with (patch.dict(os.environ, XDG_CACHE_HOME=temporary),
                  patch.object(audio.signal, 'signal'),
                  patch.object(audio.subprocess, 'Popen', return_value=child),
                  patch.object(audio, 'query', return_value='auto_null'),
                  patch.object(audio.time, 'monotonic', side_effect=[0, 11]),
                  self.assertRaisesRegex(RuntimeError, 'sink-or-pulse-unavailable')):
                audio.serve(runtime)
            self.assertFalse((runtime / 'limen-audio.ready').exists())
