import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

MODULE_PATH = Path(__file__).resolve().parents[1] / "measurement_from_log.py"
SPEC = importlib.util.spec_from_file_location("measurement_from_log", MODULE_PATH)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class MeasurementTests(unittest.TestCase):
    def test_sequential_frames(self):
        samples, errors = MODULE.parse_frames("ASTERION_FRAME index=0 frame_ns=16000000 render_ns=1000000\nASTERION_FRAME index=1 frame_ns=17000000 render_ns=2000000 present_ns=15000000\n")
        self.assertEqual(errors, [])
        self.assertEqual(samples[1]["render_ms"], 2.0)
        self.assertEqual(samples[1]["present_call_ms"], 15.0)

    def test_duplicate_or_missing_index_is_failure(self):
        for second in (0, 2):
            with self.subTest(second=second):
                _, errors = MODULE.parse_frames(f"ASTERION_FRAME index=0 frame_ns=1 render_ns=1\nASTERION_FRAME index={second} frame_ns=1 render_ns=1\n")
                self.assertTrue(errors)

    def test_invalid_resource_values_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "resources.tsv"
            for row in ("0\tnan\t1\t100\t70\t-", "0\t1\t1\t100\t101\t-", "-1\t1\t1\t100\t70\t-"):
                path.write_text(row + "\n")
                with self.assertRaises(ValueError):
                    MODULE.parse_host_samples(path)

    def test_power_absence_is_null_not_zero(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "resources.tsv"
            path.write_text("0.125\t2\t3\t100\t70\t-\n")
            sample = MODULE.parse_host_samples(path)[0]
            self.assertIsNone(sample["package_power_watts"])
            self.assertEqual(sample["elapsed_ms"], 0.125)

    def test_crlf_complete_run_and_failure_status(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            log = directory / "run.log"
            output = directory / "run.json"
            host_log = directory / "host.log"
            host_log.write_text(
                "presentation completed: flush_to_present_callback_us=1234\n"
            )
            lines = ["ASTERION_DXVK_VARIANT:2.6.2-experimental-depth-clip-fallback", "ASTERION_D3D11_LOOP_BEGIN frames=600 width=640 height=360 target_fps=60 feature_level=0xb000"]
            lines += [f"ASTERION_FRAME index={i} frame_ns=16666667 render_ns=1000000" for i in range(600)]
            lines += ["ASTERION_D3D11_LOOP_END hash=1", "ASTERION_PROTON_BENCHMARK_OK", "ASTERION_RUNTIME_COMPLETE"]
            log.write_bytes(("\r\n".join(lines) + "\r\n").encode())
            command = [sys.executable, str(MODULE_PATH), "--log", str(log), "--host-log", str(host_log), "--output", str(output), "--run-id", "test", "--runtime-bundle", "test-bundle", "--profile-id", "compat-test", "--cache-state", "cold", "--exit-status"]
            result = subprocess.run([*command, "0"], capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 0, result.stderr)
            value = json.loads(output.read_text())
            self.assertEqual(value["profile_id"], "compat-test")
            self.assertEqual(len(value["frame_times_ms"]), 600)
            self.assertEqual(value["execution_architectures"], {})
            self.assertTrue(any("2.6.2" in note for note in value["notes"]))
            self.assertEqual(value["presentation_latencies_ms"], [1.234])
            result = subprocess.run([*command, "124"], capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 1)
            failures = json.loads(output.read_text())["failures"]
            self.assertTrue(any("VMM exited with status 124" in failure["message"] for failure in failures))


if __name__ == "__main__":
    unittest.main()
