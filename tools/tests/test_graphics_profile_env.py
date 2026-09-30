import os
from pathlib import Path
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[2]
PROFILE_ENV = ROOT / "guest/runtime/graphics-profile-env"


def run_profile(
    lane: str, qualified: str, profile: str = "vkd3d-moltenvk-candidate"
) -> subprocess.CompletedProcess[str]:
    script = f"""
set -eu
ASTERION_GRAPHICS_PROFILE={profile}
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
    def test_vkd3d_candidate_selects_native_dxgi_and_explicit_vulkan_route(self):
        result = run_profile("moltenvk", "1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "VK_DRIVER_FILES=/usr/share/vulkan/icd.d/virtio_icd.json",
            result.stdout,
        )
        self.assertIn("WINEDLLOVERRIDES=dxgi=n\n", result.stdout)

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

    def test_kosmickrisp_candidate_requires_its_qualified_host_lane(self):
        result = run_profile("kosmickrisp", "1", "vkd3d-kosmickrisp-candidate")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("WINEDLLOVERRIDES=dxgi=n\n", result.stdout)
        for lane, qualified in (("moltenvk", "1"), ("kosmickrisp", "0")):
            result = run_profile(lane, qualified, "vkd3d-kosmickrisp-candidate")
            self.assertNotEqual(result.returncode, 0)

    def test_wine_vkd3d_uses_builtin_dlls_on_matching_lane(self):
        result = run_profile("kosmickrisp", "1", "wine-vkd3d-kosmickrisp")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("WINEDLLOVERRIDES=d3d12,d3d12core,dxgi=b", result.stdout)
        self.assertIn(
            "VK_DRIVER_FILES=/usr/share/vulkan/icd.d/virtio_icd.json", result.stdout
        )

    def test_wine_vkd3d_rejects_mismatched_lane(self):
        result = run_profile("moltenvk", "1", "wine-vkd3d-kosmickrisp")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(
            "ASTERION_GRAPHICS_PROFILE_REJECTED:wine-vkd3d-kosmickrisp:vulkan-lane-unqualified",
            result.stderr,
        )


if __name__ == "__main__":
    unittest.main()
