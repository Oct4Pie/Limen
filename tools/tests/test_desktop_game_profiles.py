import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


class DesktopGameProfileTests(unittest.TestCase):
    def test_app_zink_desktop_rejects_a_game_only_guest_component(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = (ROOT / 'guest/runtime/graphics-profile-env').read_text()
            profile = root / 'graphics-profile-env'
            profile.write_text(source.replace('/opt/asterion', str(root)))
            result = subprocess.run(
                ['sh', '-c', '. "$1"', 'profile-test', str(profile)],
                capture_output=True,
                text=True,
                env={
                    'PATH': os.environ['PATH'],
                    'ASTERION_GRAPHICS_PROFILE': 'opengl-zink-kosmickrisp',
                    'ASTERION_VULKAN_LANE': 'kosmickrisp',
                    'ASTERION_VULKAN_LANE_QUALIFIED': '1',
                    'ASTERION_REQUIRE_ZINK_DESKTOP': '1',
                },
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn('desktop-zink-artifacts-required', result.stderr)
            self.assertNotIn('ASTERION_ZINK_COMPONENT:', result.stdout)

    def test_game_child_clears_desktop_renderer_without_mutating_parent(self):
        result = subprocess.run(
            ["sh", "-c", '''
                ASTERION_GRAPHICS_PROFILE=opengl-virgl
                . "$1" >/dev/null
                export GALLIUM_DRIVER MESA_LOADER_DRIVER_OVERRIDE
                (
                    ASTERION_GRAPHICS_PROFILE=dxvk-moltenvk
                    . "$1" >/dev/null
                    test "${GALLIUM_DRIVER-unset}" = unset
                    test "${MESA_LOADER_DRIVER_OVERRIDE-unset}" = unset
                    test "$WINEDLLOVERRIDES" = 'd3d11=n;dxgi=n'
                ) || exit 1
                test "$GALLIUM_DRIVER" = virgl
                test "${WINEDLLOVERRIDES-unset}" = unset
            ''', "profile-test", str(ROOT / "guest/runtime/graphics-profile-env")],
            capture_output=True, text=True,
            env={"PATH": os.environ["PATH"], "ASTERION_VULKAN_LANE": "moltenvk"},
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_game_helper_never_borrows_d3d11_policy_for_unconfigured_api(self):
        with tempfile.TemporaryDirectory() as temporary:
            program = Path(temporary) / "game.exe"
            program.write_bytes(b"fixture")
            result = subprocess.run(
                ["sh", str(ROOT / "guest/runtime/proton-run"), str(program)],
                env={"PATH": os.environ["PATH"], "HOME": temporary,
                     "ASTERION_GAME_API": "d3d12", "ASTERION_GAME_GRAPHICS_PROFILE": "dxvk-moltenvk"},
                capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn("no-policy-for-api", result.stderr)
            self.assertFalse((Path(temporary) / "build").exists())
