import json
from pathlib import Path
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parents[1]
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

from validation_interaction import (  # noqa: E402
    INPUT_KEY_TARGET_WINDOW_RE,
    INPUT_TARGET_WINDOW_RE,
    INPUT_WINDOW_RE,
    InteractionExecutionError,
    InteractionScriptError,
    JsonlRecorder,
    MAX_ACTIONS,
    MacOSInteractionBackend,
    execute_script,
    load_script,
    parse_script,
)


class MockBackend:
    def __init__(self, *, window=True, transition_after_key=False):
        self.window = window
        self.transition_after_key = transition_after_key
        self.changed = False
        self.focused = False
        self.moves = []
        self.clicks = []
        self.keys = []
        self.checkpoints = {}

    def wait_window(self, _title_contains, _timeout_ms):
        return self.window

    def focus_window(self):
        self.focused = True

    def pointer_move(self, x_milli, y_milli):
        self.moves.append((x_milli, y_milli))

    def pointer_move_relative(self, dx, dy):
        self.moves.append(("relative", dx, dy))

    def pointer_move_guest(self, x_milli, y_milli, _timeout_ms, _tolerance_px):
        self.moves.append(("guest", x_milli, y_milli))
        return (733, 548)

    def pointer_click(self, button, count):
        self.clicks.append((button, count))

    def key_event(self, key, pressed):
        self.keys.append((key, pressed))
        if self.transition_after_key and key == "return" and not pressed:
            self.changed = True

    def text_input(self, text):
        self.keys.append((text, True))

    def capture(self, checkpoint):
        self.checkpoints[checkpoint] = self.changed
        return Path(f"/{checkpoint}.png"), "0" * 64

    def wait_visual_transition(self, checkpoint, _timeout_ms, _min_changed_milli):
        if checkpoint not in self.checkpoints:
            raise AssertionError(checkpoint)
        return 250 if self.changed != self.checkpoints[checkpoint] else None

    def wait_visual_state(
        self,
        checkpoint,
        expected_dhash,
        _timeout_ms,
        _max_distance,
        expected_ahash=None,
        _max_ahash_distance=64,
    ):
        self.checkpoints[checkpoint] = self.changed
        return ("1" * 64, 0, 0 if expected_ahash is not None else None) if expected_dhash == "0123456789abcdef" else None

    def observe_visual_activity(
        self,
        duration_ms,
        _sample_interval_ms,
        _min_changed_milli,
        min_active_samples,
    ):
        return {
            "duration_ms": duration_ms,
            "observed_ms": duration_ms,
            "samples": max(min_active_samples, 2),
            "active_samples": min_active_samples,
            "max_changed_milli": 125,
        }


class ValidationInteractionTests(unittest.TestCase):
    def test_key_target_feedback_binds_to_exact_native_window(self):
        self.assertEqual(
            INPUT_KEY_TARGET_WINDOW_RE.findall(
                "ASTERION_INPUT_STAGE:appkit-received:event=NSEventType(2):"
                "event_window=23900:target_window=23900:target_key=true"
            ),
            ["23900"],
        )

        backend = object.__new__(MacOSInteractionBackend)
        backend._native_window_number = lambda: 23900
        backend._trace_text = lambda: (
            "target_window=23899:target_key=true\n"
            "target_window=23900:target_key=true\n"
        )
        self.assertTrue(backend._trace_reports_key_window())

    def test_window_lookup_falls_back_to_exact_logged_native_window(self):
        backend = object.__new__(MacOSInteractionBackend)
        backend.pid = 123
        backend._applescript = lambda _body: ""
        backend._native_window_bounds = lambda: (10, 20, 1280, 720)
        self.assertEqual(backend._window(), (10, 20, 1280, 720, ""))
        self.assertIsNone(backend._window("Limen"))

    def test_ksl_scenario_encodes_semantic_gameplay_progression(self):
        scenario_path = TOOLS / "validation-scenarios/ksl-first-run.json"
        duplicate_path = TOOLS / "validation-scripts/ksl-first-run.json"
        self.assertEqual(scenario_path.read_text(), duplicate_path.read_text())

        script = load_script(scenario_path)
        checkpoint_actions = [
            (action.kind, action.parameters.get("checkpoint"))
            for action in script.actions
            if "checkpoint" in action.parameters
        ]
        self.assertEqual(
            checkpoint_actions,
            [
                ("wait-visual-state", "configuration"),
                ("wait-visual-transition", "configuration"),
                ("capture", "eux-splash"),
                ("wait-visual-state", "start-game"),
                ("wait-visual-transition", "start-game"),
                ("wait-visual-state", "taxi-tutorial"),
                ("wait-visual-transition", "taxi-tutorial"),
                ("wait-visual-state", "tutorial-dismissed"),
                ("capture", "driving-start"),
                ("wait-visual-transition", "driving-start"),
                ("capture", "driving"),
                ("capture", "sustained-driving"),
            ],
        )
        roles = set()
        for action in script.actions:
            role = action.parameters.get("qualification_role")
            if role is not None:
                roles.add(role)
            roles.update(action.parameters.get("qualification_roles", []))
        self.assertEqual(
            roles,
            {"configuration-completed", "gameplay-scene", "gameplay-input-response", "rendering-correct"},
        )
        action_kinds = [action.kind for action in script.actions]
        semantic_pointer_targets = [
            index
            for index, action in enumerate(script.actions)
            if action.kind == "pointer-move-guest"
        ]
        self.assertEqual(len(semantic_pointer_targets), 2)
        for pointer_index in semantic_pointer_targets:
            self.assertEqual(script.actions[pointer_index + 1].kind, "pointer-click")
        start_game_pointer = semantic_pointer_targets[1]
        self.assertEqual(script.actions[start_game_pointer].parameters["y_milli"], 680)
        self.assertEqual(
            script.actions[start_game_pointer + 2].parameters["checkpoint"], "start-game"
        )
        tutorial_return = next(
            index
            for index, action in enumerate(script.actions)
            if action.kind == "key-press" and action.parameters.get("key") == "return"
        )
        self.assertEqual(script.actions[tutorial_return - 1].kind, "focus-window")
        self.assertEqual(script.actions[tutorial_return + 1].parameters["duration_ms"], 100)
        self.assertEqual(script.actions[tutorial_return + 2].kind, "key-release")
        self.assertEqual(
            script.actions[tutorial_return + 3].parameters["checkpoint"], "taxi-tutorial"
        )
        w_down = next(
            index
            for index, action in enumerate(script.actions)
            if action.kind == "key-press" and action.parameters.get("key") == "w"
        )
        self.assertEqual(script.actions[w_down + 1].kind, "delay")
        self.assertEqual(script.actions[w_down + 1].parameters["duration_ms"], 2000)
        self.assertEqual(script.actions[w_down + 2].kind, "key-release")
        activity = next(
            action for action in script.actions if action.kind == "observe-visual-activity"
        )
        self.assertGreaterEqual(activity.parameters["duration_ms"], 10_000)
        self.assertIn("pointer-move-guest", action_kinds)
        self.assertLessEqual(script.declared_wait_ms, 120_000)

    def test_native_window_trace_prefers_explicit_window_marker(self):
        text = "\n".join(
            [
                "ASTERION_INPUT_STAGE:appkit-received:event=x:target_window=41:target_key=true",
                "ASTERION_INPUT_WINDOW:number=73",
            ]
        )
        self.assertEqual(INPUT_WINDOW_RE.findall(text), ["73"])
        self.assertEqual(INPUT_TARGET_WINDOW_RE.findall(text), ["41"])

    def test_parser_is_bounded_and_rejects_generic_or_unsafe_actions(self):
        with self.assertRaises(InteractionScriptError):
            parse_script({"schema_version": 1, "actions": [{"action": "shell", "cmd": "id"}]})
        with self.assertRaises(InteractionScriptError):
            parse_script(
                {
                    "schema_version": 1,
                    "actions": [{"action": "delay", "duration_ms": 1}] * (MAX_ACTIONS + 1),
                }
            )
        with self.assertRaises(InteractionScriptError):
            parse_script(
                {"schema_version": 1, "actions": [{"action": "text-input", "text": "ok\nrm"}]}
            )
        with self.assertRaises(InteractionScriptError):
            parse_script(
                {
                    "schema_version": 1,
                    "actions": [
                        {"action": "wait-window", "timeout_ms": 30_000},
                        {"action": "wait-window", "timeout_ms": 30_000},
                        {"action": "wait-window", "timeout_ms": 60_000},
                        {"action": "delay", "duration_ms": 1},
                    ],
                }
            )

    def test_timeout_is_a_failed_action_with_timestamped_trace(self):
        script = parse_script(
            {"schema_version": 1, "actions": [{"action": "wait-window", "timeout_ms": 10}]}
        )
        with tempfile.TemporaryDirectory() as temporary:
            trace = Path(temporary) / "trace.jsonl"
            with self.assertRaisesRegex(InteractionExecutionError, "timed out"):
                execute_script(script, MockBackend(window=False), JsonlRecorder(trace))
            records = [json.loads(line) for line in trace.read_text().splitlines()]
        self.assertEqual([record["status"] for record in records], ["started", "failed"])
        self.assertTrue(all(record["timestamp_utc"].endswith("Z") for record in records))

    def test_mock_ksl_dialog_transition_uses_bounded_native_input_sequence(self):
        script = parse_script(
            {
                "schema_version": 1,
                "actions": [
                    {"action": "wait-window", "timeout_ms": 1000},
                    {"action": "focus-window"},
                    {"action": "capture", "checkpoint": "configuration"},
                    {"action": "pointer-move", "x_milli": 500, "y_milli": 700},
                    {"action": "pointer-click", "button": "left"},
                    {"action": "pointer-move-relative", "dx": -100, "dy": 200},
                    {
                        "action": "pointer-move-guest",
                        "x_milli": 573,
                        "y_milli": 763,
                        "timeout_ms": 1000,
                        "tolerance_px": 4,
                    },
                    {"action": "key-press", "key": "return"},
                    {"action": "key-release", "key": "return"},
                    {
                        "action": "wait-visual-transition",
                        "checkpoint": "configuration",
                        "timeout_ms": 1000,
                        "min_changed_milli": 50,
                    },
                ],
            }
        )
        backend = MockBackend(transition_after_key=True)
        with tempfile.TemporaryDirectory() as temporary:
            summary = execute_script(
                script,
                backend,
                JsonlRecorder(Path(temporary) / "trace.jsonl"),
                sleep=lambda _seconds: None,
            )
        self.assertTrue(summary.window_observed)
        self.assertTrue(summary.application_state_changed)
        self.assertTrue(backend.focused)
        self.assertEqual(
            backend.moves,
            [(500, 700), ("relative", -100, 200), ("guest", 573, 763)],
        )
        self.assertEqual(backend.clicks, [("left", 1)])
        self.assertEqual(backend.keys, [("return", True), ("return", False)])
        self.assertEqual(summary.attempted, summary.completed)

    def test_relative_pointer_move_is_bounded_and_nonzero(self):
        for action in (
            {"action": "pointer-move-relative", "dx": 4097, "dy": 0},
            {"action": "pointer-move-relative", "dx": 0, "dy": 0},
        ):
            with self.assertRaises(InteractionScriptError):
                parse_script({"schema_version": 1, "actions": [action]})

    def test_guest_pointer_move_has_bounded_feedback_wait(self):
        with self.assertRaises(InteractionScriptError):
            parse_script(
                {
                    "schema_version": 1,
                    "actions": [
                        {
                            "action": "pointer-move-guest",
                            "x_milli": 500,
                            "y_milli": 500,
                            "timeout_ms": 10_001,
                        }
                    ],
                }
            )

    def test_visual_state_and_activity_actions_are_bounded_and_traced(self):
        script = parse_script(
            {
                "schema_version": 1,
                "actions": [
                    {
                        "action": "wait-visual-state",
                        "checkpoint": "gameplay",
                        "dhash": "0123456789abcdef",
                        "max_distance": 4,
                        "timeout_ms": 1000,
                        "qualification_roles": ["gameplay-scene", "rendering-correct"],
                    },
                    {
                        "action": "observe-visual-activity",
                        "duration_ms": 2000,
                        "sample_interval_ms": 500,
                        "min_changed_milli": 2,
                        "min_active_samples": 2,
                    },
                ],
            }
        )
        with tempfile.TemporaryDirectory() as temporary:
            trace = Path(temporary) / "trace.jsonl"
            summary = execute_script(
                script,
                MockBackend(),
                JsonlRecorder(trace),
                sleep=lambda _seconds: None,
            )
            records = [json.loads(line) for line in trace.read_text().splitlines()]
        completed = [record for record in records if record["status"] == "completed"]
        self.assertEqual(summary.completed, 2)
        self.assertEqual(
            completed[0]["detail"]["qualification_roles"],
            ["gameplay-scene", "rendering-correct"],
        )
        self.assertEqual(completed[0]["detail"]["distance"], 0)
        self.assertEqual(completed[1]["detail"]["observed_ms"], 2000)
        self.assertEqual(completed[1]["detail"]["active_samples"], 2)

    def test_visual_state_rejects_untrusted_role_or_hash(self):
        for action in (
            {
                "action": "wait-visual-state",
                "checkpoint": "gameplay",
                "dhash": "not-a-hash",
                "timeout_ms": 1000,
            },
            {
                "action": "wait-visual-state",
                "checkpoint": "gameplay",
                "dhash": "0123456789abcdef",
                "timeout_ms": 1000,
                "qualification_role": "anything-goes",
            },
            {
                "action": "wait-visual-state",
                "checkpoint": "gameplay",
                "dhash": "0123456789abcdef",
                "timeout_ms": 1000,
                "qualification_roles": ["gameplay-scene", "anything-goes"],
            },
        ):
            with self.assertRaises(InteractionScriptError):
                parse_script({"schema_version": 1, "actions": [action]})

    def test_visual_transition_role_is_limited_to_gameplay_input_response(self):
        with self.assertRaises(InteractionScriptError):
            parse_script(
                {
                    "schema_version": 1,
                    "actions": [
                        {"action": "capture", "checkpoint": "before"},
                        {
                            "action": "wait-visual-transition",
                            "checkpoint": "before",
                            "timeout_ms": 1000,
                            "qualification_role": "gameplay-scene",
                        },
                    ],
                }
            )


if __name__ == "__main__":
    unittest.main()
