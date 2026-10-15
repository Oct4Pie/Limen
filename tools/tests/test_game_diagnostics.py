"""Environment composition and bounded pipes; no Wine, games or guest required."""
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'guest/runtime/limen-game-diagnostics'
D = runpy.run_path(str(SCRIPT))


class GameDiagnosticsTests(unittest.TestCase):
    def test_minimal_explicit_log_and_verbose_diagnostic_composition(self):
        for route in ('d3d11,dxgi=n;nptunix=b;d3d10core=', 'd3d11,dxgi=b', 'd3d9=n;dxgi=n'):
            for diagnostic in ('0', '1'):
                for log in ('0', '1', '+fex', '-fex'):
                    with self.subTest(route=route, diagnostic=diagnostic, log=log):
                        env = dict(WINEDLLOVERRIDES=route + ';winedbg.exe=d',
                                   LIMEN_CRASH_DIAGNOSTICS=diagnostic, PROTON_LOG=log)
                        result = D['environment'](env, Path('/MacLogs'))
                        mode = 'b' if diagnostic == '1' else 'd'
                        self.assertEqual(result['WINEDLLOVERRIDES'], route + ';winedbg.exe=' + mode)
                        if diagnostic == '1' or log != '0':
                            self.assertEqual(result['PROTON_LOG_DIR'], '/MacLogs/proton')
                        else:
                            self.assertNotIn('PROTON_LOG_DIR', result)
                        if log == '+fex' and diagnostic == '1':
                            self.assertEqual(result['PROTON_LOG'], '+fex')
        self.assertEqual(D['environment']({'PROTON_LOG': '1', 'PROTON_LOG_DIR': '/explicit'})['PROTON_LOG_DIR'], '/explicit')

    def test_pipe_drains_after_cap_without_limiting_the_child(self):
        with tempfile.TemporaryDirectory() as directory:
            log = D['CappedLog'](Path(directory) / 'log', limit=4096)
            child = subprocess.run([sys.executable, '-c', 'import os; os.write(1, b"x" * 1000000); print("done")'],
                                   stdout=log.stream, timeout=5)
            log.close()
            self.assertEqual(child.returncode, 0)
            self.assertEqual(log.path.stat().st_size, 4096)
            self.assertIn(b'LIMEN_PROTON_LOG_CAPPED', log.path.read_bytes())

    def test_only_this_prefix_debugger_gets_a_limit_and_timeout(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            for pid, name, prefix in [(12, 'winedbg.exe', '/game/pfx'), (13, 'game.exe', '/game/pfx'), (14, 'winedbg.exe', '/other/pfx')]:
                process = proc / str(pid)
                process.mkdir()
                (process / 'comm').write_text(name)
                (process / 'environ').write_bytes(('WINEPREFIX=' + prefix).encode() + b'\0')
            watch = D['CrashWatch'].__new__(D['CrashWatch'])
            watch.env, watch.proc, watch.started = {'STEAM_COMPAT_DATA_PATH': '/game'}, proc, {}
            with patch('resource.prlimit', create=True) as limit, patch('subprocess.run') as run:
                self.assertEqual(watch.poll(1), {12})
                self.assertEqual(limit.call_args.args[0], 12)
                self.assertFalse(run.called)
                watch.poll(32)
                self.assertEqual(run.call_count, 1)
                self.assertEqual(run.call_args.kwargs['env']['WINEPREFIX'], '/game/pfx')

    def test_prefix_configuration_has_both_views_and_no_dialog(self):
        calls = []
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scratch = root / 'scratch'
            scratch.mkdir()
            with patch('subprocess.run', side_effect=lambda args, **kwargs: calls.append(args)), \
                 patch('os.path.ismount', return_value=True), \
                 patch('os.statvfs', return_value=SimpleNamespace(f_blocks=D['DUMP_BYTES'], f_frsize=1)):
                D['configure_prefix']('/wine', {'LIMEN_CRASH_DIAGNOSTICS': '0'})
                self.assertFalse(calls)
                D['configure_prefix']('/wine', {'LIMEN_CRASH_DIAGNOSTICS': '1', 'STEAM_COMPAT_DATA_PATH': str(root)}, scratch=scratch)
            work = Path((root / 'limen-crash-workdir').read_text())
            commands = (work / 'commands.txt').read_text()
            self.assertIn('info reg\nbt\ndisas', commands)
            self.assertIn('minidump "Z:', commands)
            self.assertTrue(commands.endswith('kill\nquit\n'))
        self.assertEqual(len(calls), 6)
        self.assertEqual(sum('/reg:32' in call for call in calls), 3)
        self.assertTrue(any('ShowCrashDialog' in call and '0' in call for call in calls))
        self.assertTrue(any(any(value.startswith('winedbg --file "Z:') and value.endswith(' %ld %ld') for value in call) for call in calls))

    def test_valve_entry_point_keeps_verb_and_exit_code(self):
        with tempfile.TemporaryDirectory() as directory:
            proton = Path(directory) / 'proton'
            proton.write_text('import sys\nclass Session: pass\nif __name__ == "__main__":\n'
                              ' assert sys.argv[1:] == ["runinprefix", "test.exe"]\n raise SystemExit(7)\n')
            result = subprocess.run([sys.executable, str(SCRIPT), 'proton', str(proton), 'runinprefix', 'test.exe'],
                                    capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 7, result.stderr)


if __name__ == '__main__':
    unittest.main()
