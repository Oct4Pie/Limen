"""Steam title route selection reads one host JSON snapshot at each launch."""
import contextlib
import io
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / 'guest/runtime/limen-title-routes'
MODULE = runpy.run_path(str(HELPER))


class TitleRoutes(unittest.TestCase):
    def test_override_live_revert_and_unknown_shortcut_keep_complete_global_policy(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            global_profiles = dict.fromkeys(MODULE['KEYS'], '')
            global_profiles['LIMEN_API_D3D11_PROFILE'] = 'dxvk-moltenvk'
            title_profiles = dict(global_profiles, LIMEN_API_D3D11_PROFILE='dxmt')
            snapshot = dict(schema_version=1, profiles=global_profiles, titles={'12210': {'profiles': title_profiles}})
            path.write_text(json.dumps(snapshot))
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(MODULE['selection'](path, '12210'), title_profiles)
                self.assertEqual(MODULE['selection'](path, '7'), global_profiles)
                self.assertEqual(MODULE['selection'](path, '0'), global_profiles)
                self.assertEqual(MODULE['selection'](path, ''), global_profiles)
                snapshot['titles'].clear()
                path.write_text(json.dumps(snapshot))
                self.assertEqual(MODULE['selection'](path, '12210'), global_profiles)

    def test_rejected_malformed_and_shell_payload_records_never_produce_exports(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            values = [
                {},
                dict(schema_version=1, profiles={}, titles={}),
                dict(schema_version=1, profiles=profiles, titles={'7': {'error': 'saved route is unavailable'}}),
                dict(schema_version=1, profiles=dict(profiles, LIMEN_API_D3D11_PROFILE='$(touch /tmp/bad)'), titles={}),
            ]
            for snapshot in values:
                path.write_text(json.dumps(snapshot))
                result = subprocess.run(['python3', '-I', str(HELPER), str(path), '7'], text=True, capture_output=True)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertEqual(result.stdout, '')
                self.assertIn('LIMEN_GAME_PROFILE_REJECTED:', result.stderr)
            self.assertIn('requested=host-title-route:actual=none:reason=', result.stderr)

    def test_host_records_are_logged_without_eval_and_missing_snapshot_keeps_legacy_policy(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'missing'
            result = subprocess.run(['python3', '-I', str(HELPER), str(path), '7'], text=True, capture_output=True)
            self.assertEqual(result.returncode, 0)
            self.assertEqual(result.stdout, '')
            self.assertIn('source=global:reason=no-host-snapshot', result.stderr)


if __name__ == '__main__':
    unittest.main()
