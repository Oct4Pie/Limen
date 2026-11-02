"""Limen's in-container tool for Linux versions applies per-app choices."""
from pathlib import Path
import os
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'guest/runtime/limen-linux-run'
SETTINGS = '/mnt/mac/Shared/LimenSettings/linux-title-compilation.txt'


class LinuxToolTests(unittest.TestCase):
    def run_tool(self, settings, appid, inherited=None):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'settings.txt'
            script = Path(directory) / 'limen-linux-run'
            if settings is not None:
                path.write_text(settings)
            text = SCRIPT.read_text()
            self.assertIn(SETTINGS, text)
            script.write_text(text.replace(SETTINGS, str(path)))
            env = {'PATH': '/usr/bin:/bin', 'SteamAppId': appid, **(inherited or {})}
            result = subprocess.run(['/bin/sh', str(script), 'waitforexitandrun', '/usr/bin/env'],
                                    env=env, capture_output=True, text=True, check=True)
            return dict(line.split('=', 1) for line in result.stdout.splitlines()), result.stderr

    def test_app_lines_replace_defaults_and_the_desktop_choice(self):
        env, log = self.run_tool(
            'default LIMEN_COLD_DRAW_MODE=skip-until-ready\n'
            'default LIMEN_COLD_DRAW_WAIT_MS=10\n'
            '440 LIMEN_COLD_DRAW_MODE=off\n'
            '570 LIMEN_COLD_DRAW_MODE=bounded\n', '440', {'LIMEN_COLD_DRAW_MODE': 'off-from-desktop'})
        self.assertEqual(env['LIMEN_COLD_DRAW_MODE'], 'off')
        self.assertEqual(env['LIMEN_COLD_DRAW_WAIT_MS'], '10')
        self.assertIn('app_id=440:cold_draws=off', log)
        env, _ = self.run_tool('default LIMEN_COLD_DRAW_MODE=skip-until-ready\n', '730',
                               {'LIMEN_COLD_DRAW_MODE': 'off'})
        self.assertEqual(env['LIMEN_COLD_DRAW_MODE'], 'skip-until-ready')

    def test_unknown_keys_and_unsafe_values_are_ignored(self):
        env, _ = self.run_tool(
            'default LD_PRELOAD=evil\n'
            'default LIMEN_COLD_DRAW_MODE=$(touch_x)\n'
            'default LIMEN_COLD_DRAW_WAIT_MS=10\n', '440')
        self.assertNotIn('LD_PRELOAD', env)
        self.assertNotIn('LIMEN_COLD_DRAW_MODE', env)
        self.assertEqual(env['LIMEN_COLD_DRAW_WAIT_MS'], '10')

    def test_missing_settings_still_start_the_game(self):
        env, log = self.run_tool(None, '440', {'LIMEN_COLD_DRAW_MODE': 'off'})
        self.assertEqual(env['LIMEN_COLD_DRAW_MODE'], 'off')
        self.assertIn('source=none', log)

    def test_each_tool_requires_the_container_steam_chose(self):
        required = {'scout': '1070560', 'soldier': '1391110', 'sniper': '1628350'}
        for runtime, appid in required.items():
            folder = ROOT / 'guest/runtime/steam-linux' / ('limen-linux-' + runtime)
            manifest = (folder / 'toolmanifest.vdf').read_text()
            self.assertIn('"require_tool_appid" "' + appid + '"', manifest)
            self.assertIn('"/limen-linux-run %verb%"', manifest)
            self.assertIn('"limen-linux-' + runtime + '"', (folder / 'compatibilitytool.vdf').read_text())
        builder = (ROOT / 'scripts/build-runtime-guest').read_text()
        self.assertIn('for runtime in scout soldier sniper; do', builder)


if __name__ == '__main__':
    unittest.main()
