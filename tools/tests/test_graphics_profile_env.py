import os
import hashlib
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PROFILE_ENV = ROOT / "guest/runtime/graphics-profile-env"


def run_profile(
    lane: str, qualified: str, profile: str = "vkd3d-moltenvk-candidate"
) -> subprocess.CompletedProcess[str]:
    script = f"""
set -eu
LIMEN_GRAPHICS_PROFILE={profile}
LIMEN_VULKAN_LANE={lane}
LIMEN_VULKAN_LANE_QUALIFIED={qualified}
export LIMEN_GRAPHICS_PROFILE LIMEN_VULKAN_LANE LIMEN_VULKAN_LANE_QUALIFIED
. {PROFILE_ENV}
printf 'VK_DRIVER_FILES=%s\n' "$VK_DRIVER_FILES"
printf 'WINEDLLOVERRIDES=%s\n' "${{WINEDLLOVERRIDES-}}"
printf 'VN_LIMEN_HOST_LANE=%s\n' "${{VN_LIMEN_HOST_LANE-}}"
"""
    return subprocess.run(
        ("/bin/sh", "-c", script),
        text=True,
        capture_output=True,
        check=False,
        env={"PATH": os.environ.get("PATH", "/usr/bin:/bin")},
    )


class GraphicsProfileEnvironmentTests(unittest.TestCase):
    def test_composed_launch_without_any_configured_lane_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'cmdline').write_text('console=ttyAMA0\n')
            source = root / 'profile'
            source.write_text(PROFILE_ENV.read_text().replace('/proc/cmdline', str(root / 'cmdline')))
            result = subprocess.run(['sh', '-c', '. "$1"', 'profile-test', str(source)],
                env=dict(PATH=os.environ['PATH'], LIMEN_GRAPHICS_PROFILE='composed'),
                capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn('actual=none:reason=configured-vulkan-lane-missing-or-invalid', result.stderr)
            self.assertNotIn('LIMEN_GRAPHICS_ROUTES:', result.stderr)

    def test_bad_dxmt_marker_stops_install_even_in_an_or_list(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            neptune = root / 'neptune'
            modules = neptune / 'aarch64-windows'
            modules.mkdir(parents=True)
            dll = modules / 'nptunix.dll'
            dll.write_bytes(bytes(128))  # hash-valid, but not Wine builtin
            (neptune / 'artifacts.sha256').write_text(hashlib.sha256(dll.read_bytes()).hexdigest()+'  aarch64-windows/nptunix.dll\n')
            prefix = root / 'prefix'
            (prefix / 'pfx/drive_c/windows/system32').mkdir(parents=True)
            script = root / 'profile'
            script.write_text(PROFILE_ENV.read_text().replace('/opt/limen/neptune', str(neptune)))
            result = subprocess.run(['sh', '-c',
                '. "$1"; limen_install_dxmt_prefix || exit $?', 'profile-test', str(script)],
                env=dict(PATH=os.environ['PATH'], LIMEN_GRAPHICS_PROFILE='dxmt',
                         STEAM_COMPAT_DATA_PATH=str(prefix)), capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('actual=none:reason=nptunix-builtin-marker', result.stderr)
            self.assertNotIn('LIMEN_DXMT_PREFIX_READY:', result.stdout)

    def test_native_opengl_proof_does_not_require_direct3d_libraries(self):
        source = (ROOT / "guest/runtime/limen-runtime-init").read_text()
        start = source.index('    if test "$status" = 0 && {')
        end = source.index('    if test "$status" = 0 && test "$d3d12_candidate" = 1;', start)
        script = 'status=0; graphics_profile=wined3d-zink-kosmickrisp; workload_api=$1; proton_log=$2\n'
        script += source[start:end] + '\nexit "$status"\n'
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "proton.log"
            for api, dlls, expected in (
                ("opengl", ("opengl32",), 0),
                ("opengl", ("d3d11", "wined3d", "dxgi"), 125),
                ("d3d11", ("opengl32",), 125),
                ("d3d11", ("d3d11", "wined3d", "dxgi"), 0),
            ):
                for prefix_dir in ("system32", "syswow64"):
                    with self.subTest(api=api, dlls=dlls, prefix_dir=prefix_dir):
                        log.write_text('\n'.join(
                            f'0024:trace:loaddll:build_module Loaded L"C:\\\\windows\\\\{prefix_dir}\\\\{dll}.dll" at 12340000: builtin'
                            for dll in dlls
                        ))
                        result = subprocess.run(("/bin/sh", "-c", script, "proof", api, str(log)),
                                                capture_output=True, text=True, check=False)
                        self.assertEqual(result.returncode, expected, result.stdout + result.stderr)

    def test_candidate_observation_accepts_wine_paths_and_requires_native_pairing(self):
        source = (ROOT / "guest/runtime/limen-runtime-init").read_text()
        start = source.index('    if test "$status" = 0 && test "$d3d12_candidate" = 1; then')
        end = source.index('    if test "$status" = 0 && test "$wine_vkd3d" = 1;', start)
        script = 'status=0; d3d12_candidate=1; proton_log=$1\n' + source[start:end]
        script += '\nexit "$status"\n'
        native = '\n'.join(
            '0024:trace:loaddll:build_module Loaded L"C:\\\\windows\\\\system32\\\\'
            + dll + '.dll" at 00006FFFFB000000: native'
            for dll in ("d3d12", "d3d12core", "dxgi")
        ) + '\n'
        cases = (
            (native, True),
            (native.replace('\\\\', '\\'), True),
            (native.replace('dxgi.dll" at 00006FFFFB000000: native',
                            'dxgi.dll" at 00006FFFFB000000: builtin'), False),
            (native.replace('d3d12core.dll', 'other.dll'), False),
            (native.replace('d3d12.dll', 'faked3d12.dll'), False),
        )
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "proton.log"
            for content, accepted in cases:
                with self.subTest(accepted=accepted, content=content):
                    log.write_text(content)
                    result = subprocess.run(
                        ("/bin/sh", "-c", script, "observation-test", str(log)),
                        capture_output=True, text=True, check=False,
                    )
                    self.assertEqual(result.returncode, 0 if accepted else 125)
                    self.assertIn("LIMEN_VKD3D_CANDIDATE_LOADED:1" if accepted
                                  else "LIMEN_VKD3D_CANDIDATE_NOT_OBSERVED", result.stdout)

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
            "LIMEN_GRAPHICS_PROFILE_REJECTED:requested="
            "vkd3d-moltenvk-candidate:actual=none:reason=vulkan-lane-unqualified",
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

    def test_production_vulkan_profiles_choose_context_lane_independent_of_boot(self):
        for profile in ("dxvk", "wine-vkd3d"):
            for lane, boot in (("moltenvk", "kosmickrisp"), ("kosmickrisp", "moltenvk")):
                result = run_profile(boot, "0", f"{profile}-{lane}")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"VN_LIMEN_HOST_LANE={lane}\n", result.stdout)


if __name__ == "__main__":
    unittest.main()
