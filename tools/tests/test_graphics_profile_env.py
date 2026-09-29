import os
from pathlib import Path
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[2]
PROFILE_ENV = ROOT / "guest/runtime/graphics-profile-env"


def run_profile(lane: str, qualified: str) -> subprocess.CompletedProcess[str]:
    script = f"""
set -eu
ASTERION_GRAPHICS_PROFILE=vkd3d-moltenvk-candidate
ASTERION_VULKAN_LANE={lane}
ASTERION_VULKAN_LANE_QUALIFIED={qualified}
export ASTERION_GRAPHICS_PROFILE ASTERION_VULKAN_LANE ASTERION_VULKAN_LANE_QUALIFIED
. {PROFILE_ENV}
printf 'VK_DRIVER_FILES=%s\n' "$VK_DRIVER_FILES"
printf 'WINEDLLOVERRIDES=%s\n' "${{WINEDLLOVERRIDES-}}"
"""
    return subprocess.run(
        ("/bin/sh", "-c", script),
        text=True,
        capture_output=True,
        check=False,
        env={"PATH": os.environ.get("PATH", "/usr/bin:/bin")},
    )


class GraphicsProfileEnvironmentTests(unittest.TestCase):
    def test_vkd3d_candidate_owns_only_the_explicit_vulkan_route(self):
        result = run_profile("moltenvk", "1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "VK_DRIVER_FILES=/usr/share/vulkan/icd.d/virtio_icd.json",
            result.stdout,
        )
        self.assertIn("WINEDLLOVERRIDES=\n", result.stdout)

    def test_vkd3d_candidate_rejects_unqualified_host_lane(self):
        result = run_profile("moltenvk", "0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(
            "ASTERION_GRAPHICS_PROFILE_REJECTED:"
            "vkd3d-moltenvk-candidate:vulkan-lane-unqualified",
            result.stderr,
        )

    def test_vkd3d_candidate_rejects_other_driver_lane(self):
        result = run_profile("kosmickrisp", "1")
        self.assertNotEqual(result.returncode, 0)


if __name__ == "__main__":
    unittest.main()
