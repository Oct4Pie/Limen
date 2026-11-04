"""A decoder's successful-looking report must not hide a crash or timeout."""
import contextlib
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import media_native_probe as probe


class NativeMediaProbeTests(unittest.TestCase):
    def run_control(self, outcome, *, file='pcm.wav', steam=False):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixtures = root / 'fixtures'; fixtures.mkdir()
            (fixtures / 'manifest.json').write_text(json.dumps({'cases': [{'file': file}]}))
            argv = ['media_native_probe', '--fixtures', str(fixtures), '--probes', str(root),
                    '--libraries', str(root), '--output', str(root / 'out'), '--major', '58']
            if steam:
                argv.append('--steam-baseline')
            with patch('sys.argv', argv), patch.object(probe.subprocess, 'run', side_effect=outcome), contextlib.redirect_stdout(io.StringIO()):
                result = probe.main()
            rows = json.loads((root / 'out/results.json').read_text())
            return result, rows[0]

    def test_nonzero_exit_rejects_successful_content_report(self):
        report = json.dumps(dict(passed=True, avcodec_major=58, annex_b_h264=True, annex_b_hevc=True))
        result, row = self.run_control([subprocess.CompletedProcess([], 7, report, '')])
        self.assertEqual(result, 1)
        self.assertFalse(row['passed'])
        self.assertFalse(row['regression_passed'])
        self.assertEqual(row['exit'], 7)

    def test_unsupported_format_cannot_hide_a_crash_or_timeout(self):
        for outcome in [subprocess.CompletedProcess([], -11, '{}', ''),
                        subprocess.TimeoutExpired([], 20, output=b'{}', stderr=b'partial')]:
            side_effect = [outcome] if not isinstance(outcome, Exception) else outcome
            result, row = self.run_control(side_effect, file='wmv.asf', steam=True)
            self.assertEqual(result, 1)
            self.assertFalse(row['regression_passed'])
        self.assertTrue(row['timed_out'])

    def test_expected_unsupported_exit_stays_visible(self):
        result, row = self.run_control([subprocess.CompletedProcess([], 3, '', 'demux unavailable')],
                                       file='wmv.asf', steam=True)
        self.assertEqual(result, 0)
        self.assertFalse(row['passed'])
        self.assertTrue(row['regression_passed'])


if __name__ == '__main__':
    unittest.main()
