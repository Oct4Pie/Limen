"""Apply the real selector patch even when assembly is inside a Git checkout."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
ORIGINAL = '''            # add Steam ffmpeg libraries to path
            prepend_to_env_str(g_session.env, ld_path_var, steamdir + "/ubuntu12_64/video/:" + steamdir + "/ubuntu12_32/video/:" + steamdir + "/steamrtarm64/video/", ":")

'''


class MediaSelectorTests(unittest.TestCase):
    def test_selector_is_applied_inside_and_outside_a_repository(self):
        builder = (ROOT / 'scripts/build-runtime-guest').read_text()
        start = builder.index('GIT_CEILING_DIRECTORIES="$stage"')
        command = builder[start:builder.index('\nproton_build_lock=', start)]
        with tempfile.TemporaryDirectory() as directory:
            parent = Path(directory)
            for inside in (False, True):
                with self.subTest(inside_repository=inside):
                    if inside:
                        subprocess.run(['git', 'init', '-q', str(parent)], check=True)
                    stage = parent / ('inside' if inside else 'outside')
                    proton = stage / 'opt/limen/proton/proton'
                    proton.parent.mkdir(parents=True)
                    proton.write_text(ORIGINAL)
                    result = subprocess.run(['sh', '-ec', command], capture_output=True, text=True,
                        env=dict(os.environ, stage=str(stage), project_dir=str(ROOT)), timeout=5)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn('g_proton.path("files/lib/limen-media")', proton.read_text())


if __name__ == '__main__':
    unittest.main()
