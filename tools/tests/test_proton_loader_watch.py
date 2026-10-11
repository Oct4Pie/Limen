"""Only the observed suspended-owner loader deadlock can trigger recovery."""
import importlib.util
from importlib.machinery import SourceFileLoader
from pathlib import Path
import sys
import tempfile
import unittest

loader = SourceFileLoader('proton_loader_watch', str(
    Path(__file__).resolve().parents[2] / 'guest/runtime/proton-loader-watch'))
watch = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(watch)


class LoaderRecoveryTests(unittest.TestCase):
    def test_observed_heaven_deadlock(self):
        detector = watch.SuspendedLoaderLock()
        self.assertIsNone(detector.feed('D 24 Thread suspended: 15C'))
        wait = ('0024:err:sync:RtlpWaitForCriticalSection section 7BFDA1D0 '
                '"dlls\\ntdll\\loader.c: loader_section" wait timed out in thread 0024, '
                'blocked by 015c, retrying (60 sec)')
        self.assertIsNone(detector.feed(wait))
        self.assertEqual(detector.feed(wait), (0x24, 0x15c))

    def test_slow_or_other_waits_are_not_deadlocks(self):
        for suspend, section, owner in ((False, 'loader_section', '015c'),
                                        (True, 'heap', '015c'),
                                        (True, 'loader_section', '0158')):
            detector = watch.SuspendedLoaderLock()
            if suspend:
                detector.feed('D 24 Thread suspended: 15C')
            wait = f'{section} wait timed out in thread 0024, blocked by {owner}, retrying (60 sec)'
            for _ in range(3):
                self.assertIsNone(detector.feed(wait))

    def test_stale_log_does_not_kill_a_normal_launch(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / 'steam-480.log'
            log.write_text('D 24 Thread suspended: 15C\n' + (
                'loader_section wait timed out in thread 0024, blocked by 015c, retrying (60 sec)\n') * 2)
            self.assertEqual(watch.supervise([sys.executable, '-c', 'raise SystemExit(0)'],
                                             Path(directory), log, wineserver='/must/not/run',
                                             poll_interval=0.01), 0)

    def test_recovery_reports_failure_and_targets_only_this_prefix(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log, pidfile, proof = (root / name for name in ('steam-480.log', 'pid', 'proof'))
            child = root / 'child.py'
            child.write_text('import os, time\nfrom pathlib import Path\n'
                f'Path({str(pidfile)!r}).write_text(str(os.getpid()))\n'
                f'Path({str(log)!r}).write_text(' + repr('D 24 Thread suspended: 15C\n' + (
                    'loader_section wait timed out in thread 0024, blocked by 015c, retrying (60 sec)\n') * 2) + ')\n'
                'time.sleep(30)\n')
            server = root / 'wineserver'
            server.write_text(f'#!{sys.executable}\nimport os, signal, sys\nfrom pathlib import Path\n'
                f'Path({str(proof)!r}).write_text(os.environ["WINEPREFIX"] + "|" + sys.argv[1])\n'
                f'os.kill(int(Path({str(pidfile)!r}).read_text()), signal.SIGTERM)\n')
            server.chmod(0o755)
            self.assertEqual(watch.supervise([sys.executable, str(child)], root, log,
                                             str(server), poll_interval=0.01), 124)
            self.assertEqual(proof.read_text(), str(root / 'pfx') + '|-k')


if __name__ == '__main__':
    unittest.main()
