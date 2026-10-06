"""Execute the actual failed-desktop branches with mount/process stubs."""
from pathlib import Path
import subprocess
import unittest

INIT = (Path(__file__).resolve().parents[2] / "guest/runtime/asterion-runtime-init").read_text()
STUBS = """
stop_desktop_account() { echo stopped-whole-account; }
kill() { :; }
wait() { :; }
sync() { echo synced; }
busybox() { echo powered-off; }
desktop_session_pid=123
display_pid=
seatd_pid=
desktop_ready=0
controlled_shutdown=0
"""


class FailedDesktopShutdownTests(unittest.TestCase):
    def run_branch(self, source, mount_ok):
        return subprocess.run(["sh", "-eu"], input=STUBS +
                              ("mount() { return 0; }\n" if mount_ok else "mount() { return 1; }\n") +
                              source.replace("/bin/busybox", "busybox"),
                              text=True, capture_output=True)

    def test_startup_failure_stops_all_clients_and_attempts_remount(self):
        source = INIT.split('    if test "$desktop_ready" != 1; then', 1)[1].split(
            "    echo ASTERION_LINUX_SHELL_READY", 1)[0]
        source = 'if test "$desktop_ready" != 1; then' + source
        for ok in [True, False]:
            result = self.run_branch(source, ok)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("stopped-whole-account", result.stdout)
            self.assertIn("powered-off", result.stdout)
            self.assertIn("ASTERION_RUNTIME_ROOT_READONLY" if ok else "root-remount-failed", result.stdout)
            self.assertNotIn("ASTERION_RUNTIME_COMPLETE", result.stdout)

    def test_failed_workload_still_remounts_without_claiming_success(self):
        source = INIT.split('    stop_desktop_account\n    wait "$desktop_session_pid"', 1)[1].split(
            "\nfi\n\nif grep -qw asterion.vulkan_window", 1)[0]
        source = 'status=7\nwait "$desktop_session_pid"' + source
        for ok in [True, False]:
            result = self.run_branch(source, ok)
            self.assertEqual(result.returncode, 7 if ok else 1, result.stderr)
            self.assertIn("powered-off", result.stdout)
            self.assertIn("ASTERION_RUNTIME_ROOT_READONLY" if ok else "root-remount-failed", result.stdout)
            self.assertNotIn("ASTERION_RUNTIME_COMPLETE", result.stdout)

    def test_shutdown_during_startup_stops_clients_and_powers_off_cleanly(self):
        branch = INIT.split('    if test "$desktop_ready" != 1; then', 1)[1].split(
            '    echo ASTERION_LINUX_SHELL_READY', 1)[0]
        source = 'controlled_shutdown=1\nif test "$desktop_ready" != 1; then' + branch

        result = self.run_branch(source, mount_ok=True)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('ASTERION_CONTROL_SHUTDOWN_REQUESTED', result.stdout)
        self.assertIn('stopped-whole-account', result.stdout)
        self.assertIn('ASTERION_RUNTIME_ROOT_READONLY', result.stdout)
        self.assertIn('ASTERION_RUNTIME_COMPLETE', result.stdout)
        self.assertIn('powered-off', result.stdout)
        self.assertNotIn('desktop-startup', result.stdout)

    def test_startup_shutdown_does_not_hide_a_failed_remount(self):
        branch = INIT.split('    if test "$desktop_ready" != 1; then', 1)[1].split(
            '    echo ASTERION_LINUX_SHELL_READY', 1)[0]
        source = 'controlled_shutdown=1\nif test "$desktop_ready" != 1; then' + branch

        result = self.run_branch(source, mount_ok=False)

        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn('root-remount-failed', result.stdout)
        self.assertNotIn('ASTERION_RUNTIME_COMPLETE', result.stdout)
