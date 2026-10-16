"""Archive hit checks use real offscreen GPU results, without timing claims."""
import os
from pathlib import Path
import platform
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


@unittest.skipUnless(platform.system() == 'Darwin' and platform.machine() == 'arm64', 'native Apple Metal 4 control')
class Metal4CacheTests(unittest.TestCase):
    def test_fresh_process_reuses_compute_and_render_binaries(self):
        with tempfile.TemporaryDirectory() as temporary:
            binary = Path(temporary) / 'metal-cache'
            subprocess.run(['cc', '-Wall', '-Wextra', '-Werror', '-I', str(ROOT / 'tools'),
                            str(ROOT / 'tools/tests/metal4_persistent_cache.m'), '-framework',
                            'Metal', '-framework', 'Foundation', '-o', str(binary)], check=True)
            for phase in ('cold', 'warm'):
                result = subprocess.run([str(binary), str(Path(temporary) / 'cache'), phase],
                    env=dict(os.environ, MTL_DEBUG_LAYER='1'), capture_output=True, text=True, check=True)
                self.assertIn('values=16:pixels=16', result.stdout)
                for kind in ('compute', 'render'):
                    self.assertIn(f'kind={kind}:archive-hit={int(phase == "warm")}', result.stderr)
                if phase == 'warm':
                    self.assertNotIn('pipeline-compile-required=1', result.stderr)
