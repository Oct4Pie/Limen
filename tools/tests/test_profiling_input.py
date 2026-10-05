from pathlib import Path
import sys
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import profiling_input


class ProfilingKeyTests(unittest.TestCase):
    def test_release_reacquires_focus_after_the_hold(self):
        controls = mock.Mock()

        with mock.patch.object(profiling_input.time, "sleep") as sleep:
            profiling_input.key(controls, "f9")

        self.assertEqual(
            controls.mock_calls,
            [
                mock.call.focus_window(),
                mock.call.key_event("f9", True),
                mock.call.focus_window(),
                mock.call.key_event("f9", False),
            ],
        )
        sleep.assert_called_once_with(0.1)

    def test_failed_focus_recovery_does_not_release_into_another_app(self):
        controls = mock.Mock()
        controls.focus_window.side_effect = [None, RuntimeError("lost focus")]

        with mock.patch.object(profiling_input.time, "sleep"):
            with self.assertRaisesRegex(RuntimeError, "lost focus"):
                profiling_input.key(controls, "f9")

        controls.key_event.assert_called_once_with("f9", True)


class ProfilingCloseTests(unittest.TestCase):
    def test_each_close_event_checks_the_owned_foreground(self):
        controls = mock.Mock()
        controls.cg.CGEventSourceFlagsState.return_value = 0
        controls.cg.CGEventSourceCreate.return_value = 1
        controls.cg.CGEventCreateKeyboardEvent.return_value = 2

        with mock.patch.object(profiling_input.time, "sleep"):
            profiling_input.close(controls)

        calls = controls.mock_calls
        creations = [
            index for index, call in enumerate(calls)
            if call[0] == "cg.CGEventCreateKeyboardEvent"
        ]
        self.assertEqual(len(creations), 4)
        for index in creations:
            self.assertEqual(
                calls[index - 2:index],
                [mock.call.focus_window(), mock.call._require_frontmost()],
            )


if __name__ == "__main__":
    unittest.main()
