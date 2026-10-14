import contextlib
import importlib.machinery
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader('status_volume_fixture', str(ROOT / 'guest/runtime/limen-status'))
spec = importlib.util.spec_from_loader(loader.name, loader)
status = importlib.util.module_from_spec(spec)
loader.exec_module(status)


class VolumeTests(unittest.TestCase):
    def test_previous_boot_success_does_not_hide_a_new_kernels_missing_control(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            old = root / 'cache/limen/audio-control-init'
            old.parent.mkdir(parents=True)
            old.write_text('1\n')
            ready = False
            plays = []
            def run(*args):
                nonlocal ready
                if args[0].endswith('/aplay'):
                    plays.append(args)
                    ready = True
                    return subprocess.CompletedProcess(args, 0, '', '')
                return subprocess.CompletedProcess(args, 0 if ready else 1,
                    'Playback [75%]' if ready else '', '')
            exists = Path.exists
            def device_exists(path):
                return path == Path('/dev/snd/pcmC0D0p') or exists(path)
            with (patch.dict(os.environ, XDG_CACHE_HOME=str(root / 'cache'), XDG_RUNTIME_DIR=str(root / 'run')),
                  patch.object(status, 'run', run), patch.object(Path, 'exists', device_exists),
                  contextlib.redirect_stdout(io.StringIO()) as output):
                status.volume()
                self.assertIn('75%', output.getvalue())
                self.assertEqual(len(plays), 1)
                status.volume()
                self.assertEqual(len(plays), 1)


if __name__ == '__main__':
    unittest.main()
