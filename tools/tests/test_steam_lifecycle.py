"""Run the real Steam wrapper/observer on host-only disposable client stubs.

Architecture and process-query tools are fixture adapters. No Steam binary,
account, VM, network, or system directory is touched.
"""
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import unittest

RUNTIME = Path(__file__).resolve().parents[2] / 'guest/runtime'


class SteamLifecycleTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='limen-steam-lifecycle-')
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.helpers = self.root / 'bin'
        self.helpers.mkdir()
        self.home = self.root / 'home'
        self.home.mkdir()
        self.proc = self.root / 'proc'
        self.proc.mkdir()
        self.record = self.root / 'client-starts'
        self.steam = self.home / '.local/share/Steam'
        self.client = self.steam / 'steamrtarm64/steam'
        self.client.parent.mkdir(parents=True)
        wrapper = self.steam / 'linuxarm64/steam-launch-wrapper'
        wrapper.parent.mkdir(parents=True)
        self.script(wrapper, 'exit 0')
        for name, body in (
                ('file', "echo 'ELF 64-bit LSB executable, ARM aarch64'"),
                ('pgrep', 'exit 1'), ('pidof', 'exit 1'), ('flock', 'exit 0'), ('sleep', 'exit 0')):
            self.script(self.helpers / name, body)
        self.script(self.helpers / 'python3', 'exec ' + shlex.quote(sys.executable) + ' "$@"')
        (self.helpers / 'readlink').write_text(
            '#!' + sys.executable + '\nimport os,sys\nprint(os.path.realpath(sys.argv[-1]))\n')
        (self.helpers / 'readlink').chmod(0o755)
        for name in ('limen-steam', 'limen-steam-policy', 'limen-steam-observer'):
            source = (RUNTIME / name).read_text()
            source = source.replace('export PATH=/usr/local/bin:/usr/bin:/bin',
                                    'export PATH=' + shlex.quote(str(self.helpers)) + ':/usr/bin:/bin')
            source = source.replace('/usr/local/bin/', str(self.helpers) + '/')
            source = source.replace("Path('/proc')", 'Path(' + repr(str(self.proc)) + ')')
            (self.helpers / name).write_text(source)
        self.env = dict(HOME=str(self.home), PATH=str(self.helpers) + ':/usr/bin:/bin',
                        LIMEN_STEAM_CEF_GPU='1', FIXTURE_STARTS=str(self.record))

    @staticmethod
    def script(path, body):
        path.write_text('#!/bin/sh\nset -eu\n' + body + '\n')
        path.chmod(0o755)

    def launch(self, body):
        self.script(self.client, 'echo started >> "$FIXTURE_STARTS"\n' + body)
        return subprocess.run(['/bin/sh', str(self.helpers / 'limen-steam')], env=self.env,
                              cwd=self.root, capture_output=True, text=True, timeout=8)

    def test_normal_menu_style_exit_is_not_restarted(self):
        result = self.launch('exit 0')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.record.read_text().splitlines(), ['started'])
        self.assertIn(':status=0:', result.stderr)
        self.assertNotIn('LIMEN_STEAM_UPDATE_RESTART:', result.stderr)

    def test_native_failure_is_returned_without_restart(self):
        result = self.launch('exit 17')
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertEqual(self.record.read_text().splitlines(), ['started'])
        self.assertIn('LIMEN_STEAM_CLIENT_EXIT:17', result.stderr)
        self.assertNotIn('LIMEN_STEAM_UPDATE_RESTART:', result.stderr)

    def test_updater_42_restarts_once_and_then_cleanly_exits(self):
        result = self.launch('if test -e "$HOME/updated"; then exit 0; fi\n'
                             'touch "$HOME/updated"\nexit 42')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.record.read_text().splitlines()), 2)
        self.assertEqual(result.stderr.count('LIMEN_STEAM_UPDATE_RESTART:'), 1)
        self.assertIn(':status=42:', result.stderr)
        self.assertIn(':status=0:', result.stderr)

    def test_repeated_updater_restart_remains_bounded(self):
        result = self.launch('exit 42')
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(len(self.record.read_text().splitlines()), 4)
        self.assertIn('LIMEN_STEAM_RESTART_LIMIT:', result.stderr)


if __name__ == '__main__':
    unittest.main()
