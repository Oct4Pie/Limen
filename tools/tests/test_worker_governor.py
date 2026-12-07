"""Exercise worker budget transitions without a cgroup or a Steam account."""

import json
from pathlib import Path
import runpy
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
GOVERNOR = runpy.run_path(str(ROOT / 'guest/runtime/limen-worker-governor'))


class WorkerGovernorTests(unittest.TestCase):
    def setUp(self):
        self.policy = GOVERNOR['Policy'](8)

    def sample(self, *, scene='still', cap=60, fps=60, p99=16.67, cpu_ms=18,
               pressure=0.001, queue=0.001, coverage=0.99, mode='apply'):
        return self.policy.update((1, (scene, cap), fps, p99), cpu_ms,
                                  pressure, queue, coverage, mode)

    def stabilize(self, **kwargs):
        for _ in range(4):
            decision = self.sample(**kwargs)
        return decision

    def test_stage_budgets_with_measured_guest_cpu_savings(self):
        self.assertEqual(self.stabilize(), (6, 'trial'))
        for _ in range(2):
            self.assertEqual(self.sample(cpu_ms=16), (6, 'hold'))
        self.assertEqual(self.sample(cpu_ms=16), (4, 'trial'))

    def test_shadow_projects_both_steps_from_full_width_observations(self):
        self.assertEqual(self.stabilize(mode='shadow'), (6, 'would-try'))
        for _ in range(3):
            decision = self.sample(mode='shadow')
        self.assertEqual(decision, (4, 'would-try'))

    def test_frame_loss_restores_and_suppresses_retry_in_current_scene(self):
        self.stabilize()
        self.assertEqual(self.sample(fps=57), (8, 'pressure-frame-tail-or-coverage'))
        self.assertEqual(self.stabilize(), (8, 'hold'))
        self.assertEqual(self.stabilize(scene='changed'), (6, 'trial'))

    def test_pressure_tail_or_missing_thread_coverage_restores(self):
        for observation in ({'pressure': 0.03}, {'queue': 0.07},
                            {'coverage': 0.82}, {'p99': 22}):
            with self.subTest(observation=observation):
                self.policy = GOVERNOR['Policy'](8)
                self.stabilize()
                self.assertEqual(self.sample(**observation),
                                 (8, 'pressure-frame-tail-or-coverage'))

    def test_scene_cap_and_stale_feed_restore(self):
        self.stabilize()
        self.assertEqual(self.sample(cap=120), (8, 'scene-change'))
        self.stabilize()
        self.assertEqual(self.policy.update(None, None, 0, 0, 1, 'apply'),
                         (8, 'delivery-unavailable'))

    def test_no_guest_cpu_saving_restores(self):
        self.stabilize()
        for _ in range(3):
            decision = self.sample(cpu_ms=17.5)
        self.assertEqual(decision, (8, 'no-guest-cpu-saving'))

    def test_feed_requires_fresh_matching_ready_scene(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'delivery.json'
            row = dict(token='trial', scene='still', cap=60, seconds=2, frames=120,
                       p99_ms=16.67, end_unix=100, ready=True)
            path.write_text(json.dumps(row))
            read = GOVERNOR['read_delivery']
            self.assertEqual(read(path, 'trial', 101), (100, ('still', 60), 60, 16.67))
            self.assertIsNone(read(path, 'other', 101))
            self.assertIsNone(read(path, 'trial', 104))
            path.write_text(json.dumps(dict(row, ready=False)))
            self.assertIsNone(read(path, 'trial', 101))
