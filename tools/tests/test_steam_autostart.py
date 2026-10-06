"""Validate desktop launch requests without starting Steam or touching a prefix."""
from pathlib import Path
import subprocess
import tempfile
import unittest


HELPER = Path(__file__).resolve().parents[2] / "guest/runtime/asterion-steam-autostart"


class SteamAutostartTests(unittest.TestCase):
    def request(self, command_line):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "cmdline"
            path.write_text(command_line)
            return subprocess.run(
                ["/bin/sh", str(HELPER), "--print-request", str(path)],
                capture_output=True,
                text=True,
                check=False,
            )

    def test_selected_title_is_a_single_steam_uri(self):
        result = self.request("console=hvc0 asterion.launch_steam=1 asterion.steam_app_id=480")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "steam://rungameid/480\n")

    def test_plain_steam_start_has_no_title_argument(self):
        result = self.request("asterion.launch_steam=1")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), "")

    def test_duplicate_title_requests_are_rejected(self):
        result = self.request("asterion.steam_app_id=480 asterion.steam_app_id=730")
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")

    def test_invalid_title_requests_are_rejected(self):
        for app_id in ["", "0", "0480", "+480", "4294967296", "480;echo", "$(echo)"]:
            with self.subTest(app_id=app_id):
                result = self.request(f"asterion.steam_app_id={app_id}")
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, "")

    def test_largest_app_id_is_accepted(self):
        result = self.request("asterion.steam_app_id=4294967295")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "steam://rungameid/4294967295\n")
