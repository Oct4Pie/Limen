
try:
    from tools.guest_test_env import protect_guest_tests
except ModuleNotFoundError:
    import sys as _test_sys
    from pathlib import Path as _TestPath
    _test_sys.path.insert(0, str(_TestPath(__file__).resolve().parents[1]))
    from guest_test_env import protect_guest_tests

protect_guest_tests()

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
    def setUp(self):
        self.environment = patch.object(audio, 'pipewire_environment', return_value=({}, 'limen-output'))
        self.environment.start()
        self.addCleanup(self.environment.stop)
        self.core_wait = patch.object(audio, 'wait_pipewire_core')
        self.core_wait.start()
        self.addCleanup(self.core_wait.stop)

    def test_peers_wait_for_a_live_native_core(self):
        self.core_wait.stop()
        child = Mock()
        child.poll.return_value = None
        with (patch.object(audio, 'query', side_effect=['', 'core']) as query,
              patch.object(audio.time, 'sleep') as sleep):
            audio.wait_pipewire_core(child, lambda: False)
        self.assertEqual(query.call_count, 2)
        query.assert_called_with('/usr/bin/pw-cli', 'info', '0')
        sleep.assert_called_once()
        child.poll.return_value = 1
        child.returncode = 1
        with self.assertRaisesRegex(RuntimeError, 'pipewire:exit=1'):
            audio.wait_pipewire_core(child, lambda: False)

    def test_audio_off_uses_explicit_silent_config_and_keeps_installed_files(self):
        self.environment.stop()
        with tempfile.TemporaryDirectory() as temporary:
            runtime = Path(temporary)
            base = runtime / 'vendor.conf'
            base.write_text('context.properties = { core.daemon = true }\n')
            sink = ROOT / 'guest/runtime/pipewire-limen.conf'
            original = sink.read_bytes()
            device = runtime / 'pcm'
            env, name = audio.pipewire_environment(runtime, device=device, base_config=base, sink_config=sink)
            self.assertEqual(name, 'limen-silent')
            config_dir = Path(env['PIPEWIRE_CONFIG_DIR'])
            self.assertEqual((config_dir / 'pipewire.conf').read_text(), base.read_text())
            config = (config_dir / 'pipewire.conf.d/90-limen.conf').read_text()
            self.assertIn('support.null-audio-sink', config)
            self.assertIn('node.name = limen-silent', config)
            self.assertNotIn('api.alsa.pcm.sink', config)
            self.assertEqual(sink.read_bytes(), original)
            device.touch()
            with patch.dict(os.environ, {}, clear=True):
                env, name = audio.pipewire_environment(runtime, device=device)
            self.assertEqual((env, name), ({}, 'limen-output'))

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
