from pathlib import Path
import json
import os
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class BrowserLauncherTests(unittest.TestCase):
    def test_desktop_transport_and_local_crash_settings_reach_the_browser(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            probe = root / 'probe'
            probe.write_text('#!/bin/sh\nprintf "%s\\n" "$CHROME_HEADLESS" "$BREAKPAD_DUMP_LOCATION" "$@"\n')
            probe.chmod(0o755)
            launcher = root / 'browser'
            launcher.write_text((ROOT/'guest/runtime/limen-browser').read_text().replace('/usr/bin/chromium', str(probe)))
            for desktop, transport in [('wayland', 'wayland'), ('x11', 'x11')]:
                result = subprocess.check_output(['sh', str(launcher), 'https://example.com'],
                    env=dict(os.environ, HOME=str(root), XDG_CACHE_HOME=str(root/'cache'), XDG_SESSION_TYPE=desktop), text=True)
                lines = result.splitlines()
                self.assertEqual(lines[:2], ['1', str(root/'cache/limen/browser-crashes')])
                self.assertIn('--ozone-platform='+transport, lines)
                self.assertIn('--disable-background-networking', lines)
                self.assertEqual(lines[-1], 'https://example.com')
                self.assertTrue(Path(lines[1]).is_dir())

    def test_metrics_policy_and_url_handlers_use_the_product_launcher(self):
        policy = json.loads((ROOT/'guest/runtime/chromium-policy.json').read_text())
        self.assertFalse(policy['MetricsReportingEnabled'])
        self.assertFalse(policy['UrlKeyedAnonymizedDataCollectionEnabled'])
        self.assertIn('x-scheme-handler/https=limen-browser.desktop', (ROOT/'guest/runtime/mimeapps.list').read_text())
