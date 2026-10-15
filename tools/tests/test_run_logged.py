"""Flood the real launch collector; preserve status, late errors and game writes."""
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

D = runpy.run_path(str(Path(__file__).resolve().parents[2] / 'guest/runtime/limen-run-logged'))


class RunLogged(unittest.TestCase):
    def test_flood_keeps_header_tail_exit_and_unlimited_game_file(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = root / 'launch.log'
            log.write_bytes(b'original launch header\n')
            game = root / 'save'
            code = ('import os, pathlib, sys\n'
                    'pathlib.Path(sys.argv[1]).write_bytes(b"s" * 1000000)\n'
                    'os.write(1, b"verbose" * 200000)\n'
                    'os.write(2, b"\\nLIMEN_GAME_RECOVERY:late failure\\n")\n'
                    'raise SystemExit(37)\n')
            self.assertEqual(D['run'](log, [sys.executable, '-c', code, str(game)], limit=4096), 37)
            self.assertLessEqual(log.stat().st_size, 4096)
            self.assertTrue(log.read_bytes().startswith(b'original launch header\n'))
            self.assertIn(b'LIMEN_LAUNCHER_LOG_CAPPED', log.read_bytes())
            self.assertTrue(log.read_bytes().endswith(b'LIMEN_GAME_RECOVERY:late failure\n'))
            self.assertEqual(game.stat().st_size, 1000000)
            self.assertEqual(D['run'](log, [sys.executable, '-c', 'print("second run")'], limit=4096), 0)
            self.assertLessEqual(log.stat().st_size, 4096)
            self.assertTrue(log.read_bytes().endswith(b'second run\n'))

    def test_old_oversize_file_is_compacted_and_symlink_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / 'launch.log'
            log.write_bytes(b'h' * 1000000 + b'previous ending\n')
            self.assertEqual(D['run'](log, [sys.executable, '-c', 'print("done")'], limit=4096), 0)
            self.assertLessEqual(log.stat().st_size, 4096)
            self.assertIn(b'previous ending\n', log.read_bytes())
            alias = log.with_name('alias')
            alias.symlink_to(log)
            with self.assertRaises(OSError):
                D['run'](alias, [sys.executable, '-c', 'raise SystemExit(99)'], limit=4096)

    def test_completed_parent_does_not_wait_for_inherited_pipe(self):
        with tempfile.TemporaryDirectory() as directory:
            # A real inherited stdout, released by a private readiness pipe;
            # no orphan processes or timing baseline is left by this test.
            read_fd, write_fd = os.pipe()
            code = ('import os, sys\n'
                    'if os.fork() == 0:\n'
                    ' os.read(int(sys.argv[1]), 1); os._exit(0)\n'
                    'raise SystemExit(17)\n')
            original = D['run'].__globals__['subprocess'].Popen
            def spawn(*args, **kwargs):
                return original(*args, **kwargs, pass_fds=(read_fd,))
            from unittest.mock import patch
            try:
                with patch('subprocess.Popen', side_effect=spawn):
                    self.assertEqual(D['run'](Path(directory) / 'log',
                        [sys.executable, '-c', code, str(read_fd)], limit=4096), 17)
            finally:
                os.write(write_fd, b'x')
                os.close(write_fd)
                os.close(read_fd)


if __name__ == '__main__':
    unittest.main()
