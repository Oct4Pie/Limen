from importlib.machinery import SourceFileLoader
import importlib.util
import io
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

loader = SourceFileLoader('steam_policy', str(Path(__file__).resolve().parents[2] / 'guest/runtime/limen-steam-policy'))
policy = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(policy)


class SteamPolicyTests(unittest.TestCase):
    def test_mapping_preserves_unrelated_bytes_and_other_app_metadata(self):
        text = '// untouched comment\n"InstallConfigStore" { "Software" { "Valve" { "Steam" {\n' \
            '"AccountSecret" "never logged"\n"CompatToolMapping" { "0" { "name" "other" } ' \
            '"2938050" { "name" "old" "config" "wined3d" "priority" "1" "extra" "kept" } ' \
            '"999" { "name" "uninstalled" } }\n"tail" "stay"\n} } } }\n'
        updated = policy.enforce_text(text, {'2938050', '2249600'})
        self.assertEqual(updated.split('"CompatToolMapping"')[0], text.split('"CompatToolMapping"')[0])
        self.assertEqual(updated.split('"tail"')[1], text.split('"tail"')[1])
        self.assertIn('"extra"\t"kept"', updated)
        self.assertIn('"name"\t"uninstalled"', updated)
        self.assertEqual(updated.count(policy.TOOL), 3)
        self.assertEqual(policy.enforce_text(updated, {'2938050', '2249600'}), updated)
        policy.parse(updated)

    def test_missing_nested_objects_and_invalid_config(self):
        for text in ('', '"InstallConfigStore" { "Other" "kept" }'):
            updated = policy.enforce_text(text, {'123'})
            policy.parse(updated)
            self.assertEqual(updated.count(policy.TOOL), 2)
        for text in ('"a" {', '"a" "x" "A" "y"', '"InstallConfigStore" "scalar"'):
            with self.assertRaises(ValueError):
                policy.enforce_text(text, {'123'})

    def test_installed_external_library_and_atomic_backup(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'Steam'
            external = Path(directory) / 'Library'
            (root / 'steamapps').mkdir(parents=True)
            (external / 'steamapps').mkdir(parents=True)
            (root / 'steamapps/appmanifest_2938050.acf').touch()
            (external / 'steamapps/appmanifest_2249600.acf').touch()
            (root / 'steamapps/libraryfolders.vdf').write_text('"libraryfolders" { "1" { "path" "' + str(external) + '" } }')
            self.assertEqual(policy.installed_ids(root), {'2938050', '2249600'})
            config = root / 'config/config.vdf'
            config.parent.mkdir()
            config.write_text('// retained\n')
            config.chmod(0o600)
            with patch.object(policy.subprocess, 'run') as run:
                run.return_value.returncode = 1
                policy.enforce(root)
                updated = config.read_bytes()
                policy.enforce(root)
                self.assertEqual(config.read_bytes(), updated)
                backup, = config.parent.glob('*.bak')
                self.assertEqual(backup.read_text(), '// retained\n')
                self.assertEqual(config.stat().st_mode & 0o777, 0o600)
                run.return_value.returncode = 0
                policy.enforce(root)
                self.assertEqual(config.read_bytes(), updated)
                config.unlink()
                config.symlink_to(backup)
                run.return_value.returncode = 1
                with self.assertRaises(ValueError):
                    policy.enforce(root)

    def test_malformed_title_is_skipped_without_losing_valid_title_settings(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'steamapps').mkdir()
            broken = root / 'steamapps/appmanifest_111.acf'
            broken_bytes = b'"AppState" { "name" "manifest-content-must-not-be-logged"'
            broken.write_bytes(broken_bytes)
            (root / 'steamapps/appmanifest_222.acf').write_text(
                '"AppState" { "appid" "222" "installdir" "Valid title" }')
            config = root / 'config/config.vdf'
            config.parent.mkdir()
            config.write_text('"InstallConfigStore" { "Software" { "Valve" { "Steam" {'
                              '"AccountSecret" "account-content-must-not-be-logged"'
                              '"CompatToolMapping" {'
                              '"111" { "name" "existing-tool" "config" "unchanged" }'
                              '"222" { "name" "' + policy.DIAGNOSTICS_TOOL + '" '
                              '"config" "saved-config" "priority" "250" "extra" "saved-setting" }'
                              '} "LaunchOptions" "saved-launch-options" } } } }')
            original = config.read_text()
            with patch.object(policy.subprocess, 'run') as run, patch('sys.stderr', new_callable=io.StringIO) as stderr:
                run.return_value.returncode = 1
                policy.enforce(root)
            warning = stderr.getvalue()
            self.assertEqual(warning.count('LIMEN_STEAM_POLICY_SKIPPED_TITLE:'), 1)
            self.assertIn('appid=111:', warning)
            self.assertIn(str(broken), warning)
            self.assertIn('repair or restore this title manifest, then restart Steam', warning)
            self.assertIn(':installed=1', warning)
            self.assertNotIn('manifest-content-must-not-be-logged', warning)
            self.assertNotIn('account-content-must-not-be-logged', warning)
            self.assertEqual(broken.read_bytes(), broken_bytes)
            updated = config.read_text()
            self.assertIn('"LaunchOptions" "saved-launch-options"', updated)
            before, after = policy.parse(original), policy.parse(updated)
            for key in policy.PATH:
                before, after = policy.find(before, key)[1], policy.find(after, key)[1]
            fields = lambda tree, appid: [(key, value) for key, value, *_ in policy.find(tree, appid)[1]]
            self.assertEqual(fields(after, '222'), fields(before, '222'))
            self.assertEqual(fields(after, '111'), fields(before, '111'))
            self.assertEqual(policy.find(policy.find(after, '0')[1], 'name')[1], policy.TOOL)

    def test_malformed_global_config_still_prevents_policy_update(self):
        for invalid in ('config/config.vdf', 'steamapps/libraryfolders.vdf'):
            with self.subTest(invalid=invalid), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'steamapps').mkdir()
                (root / 'steamapps/appmanifest_222.acf').write_text('"AppState" { "appid" "222" }')
                config = root / 'config/config.vdf'
                config.parent.mkdir()
                config.write_text('// preserve global config\n')
                (root / invalid).write_text('"unclosed-global-object" {')
                original = config.read_bytes()
                with patch.object(policy.subprocess, 'run') as run:
                    run.return_value.returncode = 1
                    with self.assertRaises(ValueError):
                        policy.enforce(root)
                self.assertEqual(config.read_bytes(), original)
                self.assertEqual(list(config.parent.glob('*.bak')), [])

    def test_environment_wrappers_cannot_select_a_translator(self):
        environment = dict(PROTON_USE_WINED3D='1', PROTON_DXVK_D3D8='0', WINEDLLOVERRIDES='d3d11=b',
                           LIMEN_API_D3D11_PROFILE='dxmt', VN_LIMEN_HOST_LANE='moltenvk',
                           LD_PRELOAD='bad.so', NPT_BACKEND='metal', NPT_D3D11_LIBRARY_PATH='/bad.so',
                           VKD3D_SHADER_CACHE_PATH='/shared', DXVK_STATE_CACHE_PATH='/shared',
                           PROTON_LOG='1', DXVK_HUD='fps', PROTON_NO_FSYNC='1',
                           STEAM_COMPAT_CONFIG='wined3d,nod3d11,nofsync')
        tuning = dict(DXVK_CONFIG='dxgi.customVendorId = 1002', DXVK_CONFIG_FILE='/game/dxvk.conf',
                      VKD3D_CONFIG='dxr', VKD3D_FEATURE_LEVEL='12_0', VN_DEBUG='init', NPT_DEBUG='profile')
        result = policy.sanitize(environment | tuning)
        notices = result.pop('LIMEN_GRAPHICS_ROUTE_NOTICES')
        self.assertIn('requested=external-environment:actual=saved-route-policy', notices)
        self.assertIn('LIMEN_GRAPHICS_USER_TUNING:variable=DXVK_CONFIG\n', notices)
        self.assertNotIn('USER_TUNING:variable=PROTON_LOG', notices)
        self.assertEqual(result, dict(PROTON_LOG='1', DXVK_HUD='fps', PROTON_NO_FSYNC='1',
                                      STEAM_COMPAT_CONFIG='nofsync', **tuning))

    def test_native_runtime_tools_are_not_reconfigured_as_windows_games(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'steamapps').mkdir()
            for appid in ('2938050', '4185400', '1493710'):
                (root / f'steamapps/appmanifest_{appid}.acf').write_text('"AppState" { "appid" "'+appid+'" }')
            self.assertEqual(policy.installed_ids(root), {'2938050'})
            self.assertEqual(policy.installed_ids(root, tools=True), {'4185400', '1493710'})
            text = '"InstallConfigStore" { "Software" { "Valve" { "Steam" { "CompatToolMapping" {' \
                '"4185400" { "name" "'+policy.TOOL+'" } "1493710" { "name" "user-tool" } } } } } }'
            updated = policy.enforce_text(text, {'2938050'}, policy.NATIVE_TOOLS)
            self.assertNotIn('4185400', updated)
            self.assertIn('"name"\t"user-tool"', updated)
            self.assertEqual(updated.count(policy.TOOL), 2)  # global + game
            tree = policy.parse(updated)
            for key in policy.PATH:
                tree = policy.find(tree, key)[1]
            self.assertEqual(policy.find(policy.find(tree, '0')[1], 'priority')[1], '75')
            self.assertEqual(policy.find(policy.find(tree, '2938050')[1], 'priority')[1], '250')

    def test_a_games_diagnostics_choice_survives_and_is_undone_for_tools(self):
        text = '"InstallConfigStore" { "Software" { "Valve" { "Steam" { "CompatToolMapping" {' \
            '"0" { "name" "'+policy.DIAGNOSTICS_TOOL+'" } ' \
            '"2231770" { "name" "'+policy.DIAGNOSTICS_TOOL+'" "config" "" "priority" "250" } ' \
            '"4185400" { "name" "'+policy.DIAGNOSTICS_TOOL+'" } } } } } }'
        updated = policy.enforce_text(text, {'2231770', '2738000'}, policy.NATIVE_TOOLS)
        tree = policy.parse(updated)
        for key in policy.PATH:
            tree = policy.find(tree, key)[1]
        name = lambda appid: policy.find(policy.find(tree, appid)[1], 'name')[1]
        self.assertEqual(name('2231770'), policy.DIAGNOSTICS_TOOL)
        self.assertEqual(name('2738000'), policy.TOOL)
        self.assertEqual(name('0'), policy.TOOL)  # never a session-wide default
        self.assertIsNone(policy.find(tree, '4185400'))
        self.assertEqual(policy.enforce_text(updated, {'2231770', '2738000'}, policy.NATIVE_TOOLS), updated)


if __name__ == '__main__':
    unittest.main()
