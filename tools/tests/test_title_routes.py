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

    def test_title_compatibility_options_are_typed_and_do_not_follow_another_title(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / 'routes.json'
            profiles = dict.fromkeys(MODULE['KEYS'], '')
            title = dict(profiles=profiles, compatibility_options={
                'reported-gpu': 'nvidia-rtx-3070',
                'd3d12-shader-model-66': True,
                'd3d12-claimed-feature-level': '12_1',
            })
            snapshot = dict(schema_version=2, profiles=profiles, titles={'7': title})
            path.write_text(json.dumps(snapshot))
            with contextlib.redirect_stderr(io.StringIO()):
                selected = MODULE['selection'](path, '7')
                self.assertEqual(selected['LIMEN_TITLE_REPORTED_GPU'], '10de:2484')
                self.assertEqual(selected['LIMEN_TITLE_D3D12_SHADER_MODEL'], '6_6')
                self.assertEqual(selected['LIMEN_TITLE_D3D12_FEATURE_LEVEL'], '12_1')
                self.assertEqual(MODULE['selection'](path, '8'), profiles)
                title['compatibility_options'] = {
                    'reported-gpu': 'actual',
                    'd3d12-shader-model-66': False,
                    'd3d12-claimed-feature-level': 'actual',
                }
                path.write_text(json.dumps(snapshot))
                selected = MODULE['selection'](path, '7')
                for key in ('LIMEN_TITLE_REPORTED_GPU', 'LIMEN_TITLE_D3D12_SHADER_MODEL',
                            'LIMEN_TITLE_D3D12_FEATURE_LEVEL'):
                    self.assertIn(key, selected)
                    self.assertEqual(selected[key], '')

            for invalid in [
                {'reported-gpu': '$(touch /tmp/bad)'},
                {'reported-gpu': '1002:73bf'},
                {'d3d12-shader-model-66': 1},
                {'d3d12-shader-model-66': 'false'},
                {'d3d12-claimed-feature-level': '12_2'},
                {'drawable-count': 3},
                [],
            ]:
                with self.subTest(invalid=invalid):
                    title['compatibility_options'] = invalid
                    path.write_text(json.dumps(snapshot))
                    result = subprocess.run(['python3', '-I', str(HELPER), str(path), '7'],
                                            text=True, capture_output=True)
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertEqual(result.stdout, '')
                    self.assertIn('LIMEN_GAME_PROFILE_REJECTED:', result.stderr)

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
