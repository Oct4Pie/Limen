"""ADR 0006: one launch composes every per-API route without a fallback."""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
ENV_SCRIPT = ROOT / "guest/runtime/graphics-profile-env"


def compose(apis="", diagnostic=False, descendant=False, **selected):
    env = {
        "LIMEN_PROCESS_APIS": apis,
        "PATH": os.environ["PATH"],
        "LIMEN_GRAPHICS_PROFILE": "composed",
        "LIMEN_VULKAN_LANE": "kosmickrisp",
        "LIMEN_VULKAN_LANE_QUALIFIED": "1",
    }
    env.update({f"LIMEN_API_{key.upper()}_PROFILE": value for key, value in selected.items()})
    if diagnostic:
        env['LIMEN_DXMT_DIAGNOSTIC'] = '1'
    # Host test machines lack the guest Zink tree; its provenance check is
    # covered by test_desktop_game_profiles.
    source = ENV_SCRIPT.read_text().replace(
        "limen_select_zink() {", "limen_select_zink() {\n    return 0")
    with tempfile.NamedTemporaryFile("w", suffix=".sh", delete=False) as handle:
        handle.write(source)
    script = (f'. "{handle.name}" || exit $?; '
              'printf "lane=%s\\n%s\\n" "$VN_LIMEN_HOST_LANE" "$WINEDLLOVERRIDES"')
    if descendant:
        script = f'. "{handle.name}" || exit $?; /bin/sh -c \'/bin/sh -c "/usr/bin/env"\''
    result = subprocess.run(["sh", "-c", script], env=env, capture_output=True, text=True)
    os.unlink(handle.name)
    return result.returncode, result.stdout.strip().splitlines(), result.stderr


def dll_modes(overrides: str) -> dict:
    modes = {}
    for group in overrides.split(";"):
        names, mode = group.split("=")
        for name in names.split(","):
            modes[name] = mode
    return modes


class ComposedRouteTests(unittest.TestCase):
    def test_both_software_d3d12_translators_own_their_dxgi(self):
        for profile, mode in (("wine-vkd3d-lavapipe", "b"), ("vkd3d-proton-lavapipe", "n")):
            status, out, err = compose(apis="d3d12", d3d11="dxmt", d3d12=profile)
            self.assertEqual(status, 0, err)
            self.assertTrue(any(":vulkan=lavapipe:" in line for line in err.splitlines()))
            modes = dll_modes(out[-1])
            self.assertEqual((modes["dxgi"], modes["d3d12"]), (mode, mode))
            if mode == "b":
                self.assertTrue(any("wine-d3d12-cpu-adapter-needs-software-gl" in line for line in err.splitlines()))

    def test_unshipped_gfxstream_never_runs_as_venus(self):
        for translator in ("wine-vkd3d", "vkd3d-proton"):
            status, _, err = compose(apis="d3d12", d3d12=translator+"-gfxstream-kosmickrisp")
            self.assertEqual(status, 2)
            self.assertIn("no-Venus-fallback", err)

    def test_pinned_vkd3d_route_owns_dxgi_and_host_lane(self):
        status, out, err = compose(apis="d3d12", d3d11="dxmt", d3d12="vkd3d-proton-moltenvk")
        self.assertEqual(status, 0, err)
        self.assertIn("lane=moltenvk", out)
        modes = dll_modes(out[-1])
        self.assertEqual((modes["d3d11"], modes["dxgi"], modes["d3d12"]), ("n", "n", "n"))
        self.assertTrue(any("d3d11=dxmt->dxvk-moltenvk" in line for line in err.splitlines()))

    def test_neptune_does_not_replace_an_imported_d3d9_lane(self):
        status, out, err = compose(apis="d3d9\nd3d11", diagnostic=True, d3d9="dxvk-moltenvk", d3d11="dxmt")
        self.assertEqual(status, 0, err)
        self.assertIn("lane=moltenvk", out)
        self.assertFalse(any("d3d9:host-lane=moltenvk->" in line for line in err.splitlines()))

    def test_software_d3d_route_is_named_as_lavapipe(self):
        status, out, err = compose(apis="d3d9", d3d9="vulkan-software", d3d11="dxvk-kosmickrisp")
        self.assertEqual(status, 0, err)
        self.assertTrue(any(":vulkan=lavapipe:" in line for line in err.splitlines()))
        self.assertEqual(dll_modes(out[-1])["d3d9"], "n")

    def test_hardware_software_conflicts_are_explicit_and_neptune_is_neutral(self):
        for d3d11, expected in [('dxvk-kosmickrisp', 'venus-kosmickrisp'), ('dxmt', 'lavapipe')]:
            status, out, err = compose(apis='d3d9\nd3d11', diagnostic=True, d3d9='vulkan-software', d3d11=d3d11)
            self.assertEqual(status, 0, err)
            self.assertTrue(any(f':vulkan={expected}:' in line for line in err.splitlines()))
            if d3d11 != 'dxmt':
                self.assertTrue(any('d3d9:vulkan-device=lavapipe->kosmickrisp' in line for line in err.splitlines()))

    def test_legacy_apis_follow_their_own_lane(self):
        for api, dll in (("d3d8", "d3d8"), ("d3d9", "d3d9"), ("d3d10", "d3d10core")):
            with self.subTest(api=api):
                status, out, err = compose(apis=api, d3d11="dxmt", **{api: "dxvk-moltenvk"})
                self.assertEqual(status, 0, err)
                self.assertIn("lane=moltenvk", out)
                self.assertEqual(dll_modes(out[-1])[dll], "n")
                if api == "d3d10":
                    self.assertTrue(any("d3d10-program-needs-matching-d3d11-dxgi" in line for line in err.splitlines()))

    def test_conflicting_imported_lanes_are_reported(self):
        status, out, err = compose(apis="d3d9\nd3d11", d3d9="dxvk-moltenvk", d3d11="dxvk-kosmickrisp")
        self.assertEqual(status, 0, err)
        self.assertIn("lane=kosmickrisp", out)
        self.assertTrue(any("LIMEN_GRAPHICS_ROUTE_ADJUSTED:d3d9:host-lane=moltenvk->kosmickrisp" in line for line in err.splitlines()))

    def test_dxvk_session_routes_every_d3d_version_and_d3d12(self):
        status, out, err = compose(d3d11="dxvk-kosmickrisp")
        self.assertEqual(status, 0, err)
        self.assertIn("LIMEN_GRAPHICS_ROUTES:d3d9=dxvk:d3d10=dxvk:d3d11=dxvk-kosmickrisp"
                      ":d3d12=vkd3d-proton:opengl=none:vulkan=venus-kosmickrisp:d3d8=dxvk", err)
        modes = dll_modes(out[-1])
        for dll in ("d3d9", "d3d10core", "d3d11", "dxgi", "d3d12", "d3d12core"):
            self.assertEqual(modes[dll], "n", dll)
        self.assertEqual(modes["d3d8"], "n")

    def test_explicit_wined3d_d3d9_keeps_dxvk_for_d3d11(self):
        status, out, err = compose(d3d11="dxvk-kosmickrisp", d3d9="wined3d-zink-kosmickrisp")
        self.assertEqual(status, 0, err)
        modes = dll_modes(out[-1])
        self.assertEqual(modes["d3d9"], "b")
        self.assertEqual(modes["d3d11"], "n")

    def test_explicit_dxmt_diagnostic_disables_d3d10_instead_of_loading_a_mismatched_pair(self):
        status, out, err = compose(diagnostic=True, d3d11="dxmt")
        self.assertEqual(status, 0, err)
        modes = dll_modes(out[-1])
        self.assertEqual((modes["d3d11"], modes["dxgi"], modes["d3d9"]), ("n", "n", "n"))
        self.assertEqual((modes["d3d10core"], modes["d3d10"], modes["d3d10_1"]), ("", "", ""))
        self.assertEqual(modes["d3d12"], "b")
        self.assertTrue(any('LIMEN_GRAPHICS_ROUTE_DISABLED:d3d10:' in line for line in err.splitlines()))
        # Wine's d3d12 can't use DXMT's DXGI; the route line says so.
        self.assertTrue(any(":d3d12=none-dxmt-dxgi:" in line for line in err.splitlines()), out)

    def test_dxmt_launcher_tree_preserves_d3d11_and_rejects_d3d10_visibly(self):
        for apis in ('', 'd3d9', 'd3d11'):
            for route in ('dxvk-moltenvk', 'wined3d-gl'):
                with self.subTest(apis=apis, route=route):
                    status, out, err = compose(apis=apis, d3d11='dxmt', d3d10=route)
                    self.assertEqual(status, 0, err)
                    modes = dll_modes(out[-1])
                    self.assertEqual((modes['d3d10core'], modes['d3d11'], modes['dxgi']), ('', 'n', 'n'))
                    self.assertIn('LIMEN_GRAPHICS_ROUTE_DISABLED:d3d10:requested='+route+':actual=disabled', err)
                    self.assertNotIn('d3d11=dxmt->', err)
                    self.assertNotIn('LIMEN_GRAPHICS_ROUTE_DISABLED', '\n'.join(out))

    def test_unscanned_grandchild_inherits_dxmt_and_disabled_d3d10(self):
        status, out, err = compose(apis='d3d11', descendant=True, d3d11='dxmt', d3d10='dxvk-moltenvk')
        self.assertEqual(status, 0, err)
        overrides = next(line.split('=', 1)[1] for line in out if line.startswith('WINEDLLOVERRIDES='))
        modes = dll_modes(overrides)
        self.assertEqual((modes['d3d10core'], modes['d3d10'], modes['d3d10_1']), ('', '', ''))
        self.assertEqual((modes['d3d11'], modes['dxgi']), ('n', 'n'))
        self.assertIn('neptune-has-no-d3d10-transport', err)

    def test_d3d10_never_inherits_a_different_d3d11_family(self):
        for d3d11, d3d10, mode in [('dxvk-kosmickrisp', 'wined3d-gl', 'n'),
                                  ('wined3d-gl', 'dxvk-moltenvk', 'b')]:
            status, out, err = compose(d3d11=d3d11, d3d10=d3d10)
            self.assertEqual(status, 0, err)
            modes = dll_modes(out[-1])
            self.assertEqual((modes['d3d10core'], modes['d3d11'], modes['dxgi']), (mode, mode, mode))
            self.assertTrue(any('all-children-need-matching-d3d11-dxgi' in line for line in err.splitlines()))

    def test_d3d12_program_keeps_dxvk_dxgi_when_d3d11_is_dxmt(self):
        status, out, err = compose(apis="d3d12", d3d11="dxmt")
        self.assertEqual(status, 0, err)
        self.assertIn("LIMEN_GRAPHICS_ROUTE_ADJUSTED:d3d11=dxmt->dxvk-kosmickrisp"
                      ":reason=d3d12-program-needs-dxvk-dxgi", err)
        self.assertTrue(any(":d3d11=dxvk-kosmickrisp:d3d12=vkd3d-proton:" in line
                            for line in err.splitlines()), out)
        modes = dll_modes(out[-1])
        for dll in ("d3d11", "dxgi", "d3d12", "d3d12core"):
            self.assertEqual(modes[dll], "n", dll)
        self.assertNotIn("nptunix", out[-1])

    def test_wine_vkd3d_program_gets_wines_own_dxgi(self):
        # Wine's d3d12 asks the adapter for IWineDXGIAdapter.
        for d3d11 in ("dxmt", "dxvk-kosmickrisp"):
            with self.subTest(d3d11=d3d11):
                status, out, err = compose(apis="d3d12", d3d11=d3d11,
                                           d3d12="wine-vkd3d-kosmickrisp")
                self.assertEqual(status, 0, err)
                self.assertIn(f"LIMEN_GRAPHICS_ROUTE_ADJUSTED:d3d11={d3d11}->wined3d"
                              ":reason=d3d12-program-needs-wined3d-dxgi", err)
                modes = dll_modes(out[-1])
                for dll in ("d3d11", "dxgi", "d3d12", "d3d12core"):
                    self.assertEqual(modes[dll], "b", dll)
                self.assertIn("lane=kosmickrisp", out)

    def test_route_line_says_when_d3d12_has_the_wrong_dxgi(self):
        status, out, err = compose(d3d11="dxvk-kosmickrisp", d3d12="wine-vkd3d-kosmickrisp")
        self.assertEqual(status, 0, err)
        self.assertTrue(any(":d3d12=none-dxvk-dxgi:" in line for line in err.splitlines()), out)

    def test_process_gets_its_own_host_driver_lane(self):
        # Session desktop on KosmicKrisp; D3D11 on MoltenVK; OpenGL on Zink/KK.
        selected = {"d3d11": "dxvk-moltenvk", "opengl": "wined3d-zink-kosmickrisp"}
        for apis, lane in [("d3d11", "moltenvk"), ("opengl", "kosmickrisp"),
                           ("d3d12", "moltenvk"), ("", "moltenvk")]:
            with self.subTest(apis=apis):
                status, out, err = compose(apis=apis, **selected)
                self.assertEqual(status, 0, err)
                self.assertIn(f"lane={lane}", out)

    def test_vulkan_program_follows_the_vulkan_choice_only(self):
        # The desktop runs on KosmicKrisp in compose().
        cases = [
            # No Vulkan choice: the desktop's driver, not D3D11's MoltenVK.
            ({"d3d11": "dxvk-moltenvk"}, "vulkan", "kosmickrisp"),
            ({"d3d11": "dxvk-kosmickrisp", "vulkan": "venus-moltenvk"}, "vulkan", "moltenvk"),
            ({"d3d11": "dxmt", "vulkan": "venus-moltenvk"}, "vulkan", "moltenvk"),
            # A renderer argument outranks an incidental opengl32 import.
            ({"opengl": "wined3d-zink-kosmickrisp", "vulkan": "venus-moltenvk"},
             "opengl\nvulkan", "moltenvk"),
            # A D3D11 program keeps D3D11's driver whatever Vulkan says.
            ({"d3d11": "dxvk-kosmickrisp", "vulkan": "venus-moltenvk"}, "d3d11", "kosmickrisp"),
        ]
        for selected, apis, lane in cases:
            with self.subTest(selected=selected, apis=apis):
                status, out, err = compose(apis=apis, **selected)
                self.assertEqual(status, 0, err)
                self.assertIn(f"lane={lane}", out)

    def test_declared_vulkan_launch_names_its_host_driver(self):
        source = ENV_SCRIPT.read_text()
        env = {"PATH": os.environ["PATH"], "LIMEN_GRAPHICS_PROFILE": "venus-moltenvk"}
        with tempfile.NamedTemporaryFile("w", suffix=".sh", delete=False) as handle:
            handle.write(source)
        result = subprocess.run(
            ["sh", "-c", f'. "{handle.name}" || exit $?; echo "$VN_LIMEN_HOST_LANE $VK_DRIVER_FILES"'],
            env=env, capture_output=True, text=True)
        os.unlink(handle.name)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.split()[-2:],
                         ["moltenvk", "/usr/share/vulkan/icd.d/virtio_icd.json"])


if __name__ == "__main__":
    unittest.main()
