from unittest import TestCase, mock

import profiling_input


class ProfilingKeyTests(TestCase):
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
