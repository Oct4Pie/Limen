import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


class DesktopGameProfileTests(unittest.TestCase):
    def test_heaven_uses_upstream_driconf_profile_on_mesa_gl_routes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            proton = root / 'proton'
            proton.mkdir()
            (proton / 'proton').write_text(
                'import os,sys\n'
                'if sys.argv[1] == "runinprefix":\n'
                ' print(os.environ.get("MESA_DRICONF_EXECUTABLE_OVERRIDE", "unset"))\n')
            profile = root / 'profile'
            profile.write_text('asterion_install_dxmt_prefix() { :; }\n')
            # The closed-game watcher only supervises; run its command directly.
            watch = root / 'proton-loader-watch'
            watch.write_text('import os,sys\nos.execvp(sys.argv[1], sys.argv[1:])\n')
            helper = root / 'proton-run'
            helper.write_text((ROOT / 'guest/runtime/proton-run').read_text()
                .replace('/opt/asterion/proton', str(proton))
                .replace('/usr/local/bin/proton-loader-watch', str(watch))
                .replace('/usr/local/lib/asterion/graphics-profile-env', str(profile)))
            for name, stack, override, expected, *api in [
                ('Heaven.exe', 'wined3d-zink-kosmickrisp', None, 'heaven.exe'),
                ('heaven.exe', 'wined3d-zink-moltenvk', None, 'heaven.exe'),
                ('other.exe', 'wined3d-zink-kosmickrisp', None, 'unset'),
                # Debian's Mesa also has the heaven.exe entry; the VirGL
                # routes failed Heaven's mid-shader #extension without it.
                ('Heaven.exe', 'wined3d-gl', None, 'heaven.exe'),
                ('Heaven.exe', 'virgl-cgl', None, 'heaven.exe'),
                ('Heaven.exe', 'dxvk-kosmickrisp', None, 'unset'),
                ('Heaven.exe', 'wined3d-zink-kosmickrisp', 'diagnostic', 'diagnostic'),
                # A desktop launch composes routes; its OpenGL route is Zink.
                ('Heaven.exe', 'wined3d-zink-kosmickrisp', None, 'heaven.exe', 'auto'),
            ]:
                with self.subTest(name=name, stack=stack, override=override):
                    program = root / name
                    program.touch()
                    env = {'PATH': os.environ['PATH'], 'HOME': temporary,
                           'ASTERION_API_OPENGL_PROFILE': stack,
                           'ASTERION_DESKTOP_PROFILE': 'opengl-zink-kosmickrisp',
                           'STEAM_COMPAT_DATA_PATH': str(root / 'prefix'),
                           'STEAM_COMPAT_CLIENT_INSTALL_PATH': str(root / 'steam')}
                    if override is not None:
                        env['MESA_DRICONF_EXECUTABLE_OVERRIDE'] = override
                    if not api:
                        env['ASTERION_GAME_API'] = 'opengl'
                    result = subprocess.run(['sh', str(helper), str(program)],
                                            env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout.strip(), expected)

    def test_routes_saved_while_running_reach_the_next_launch(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            proton = root / 'proton'
            proton.mkdir()
            (proton / 'proton').write_text(
                'import os,sys\n'
                'if sys.argv[1] == "runinprefix":\n'
                ' print(os.environ.get("ASTERION_GRAPHICS_PROFILE", "unset"))\n')
            profile = root / 'profile'
            profile.write_text('asterion_install_dxmt_prefix() { :; }\n')
            watch = root / 'proton-loader-watch'
            watch.write_text('import os,sys\nos.execvp(sys.argv[1], sys.argv[1:])\n')
            routes = root / 'graphics-routes.env'
            cmdline = root / 'cmdline'
            cmdline.write_text('root=/dev/vda asterion.api_profile_d3d11=dxvk-kosmickrisp\n')
            helper = root / 'proton-run'
            helper.write_text((ROOT / 'guest/runtime/proton-run').read_text()
                .replace('/opt/asterion/proton', str(proton))
                .replace('/usr/local/bin/proton-loader-watch', str(watch))
                .replace('/usr/local/lib/asterion/graphics-profile-env', str(profile))
                .replace('/mnt/mac/Shared/LimenSettings/graphics-routes.env', str(routes))
                .replace('/proc/cmdline', str(cmdline)))
            program = root / 'game.exe'
            program.touch()
            for contents, launch, expected in [
                # No file: the boot route.
                (None, 'dxvk-kosmickrisp', 'dxvk-kosmickrisp'),
                # Settings switched D3D11 to DXMT while the VM ran.
                ('# desktop=ZinkVenusKosmickrisp\nASTERION_API_D3D11_PROFILE=dxmt\n',
                 'dxvk-kosmickrisp', 'dxmt'),
                # A route the launch chose itself wins over the file.
                ('ASTERION_API_D3D11_PROFILE=dxmt\n', 'dxvk-moltenvk', 'dxvk-moltenvk'),
                # Malformed values are ignored.
                ('ASTERION_API_D3D11_PROFILE=dx;mt\n', 'dxvk-kosmickrisp', 'dxvk-kosmickrisp'),
            ]:
                with self.subTest(contents=contents, launch=launch):
                    if contents is None:
                        routes.unlink(missing_ok=True)
                    else:
                        routes.write_text(contents)
                    env = {'PATH': os.environ['PATH'], 'HOME': temporary,
                           'ASTERION_GAME_API': 'd3d11',
                           'ASTERION_API_D3D11_PROFILE': launch,
                           'STEAM_COMPAT_DATA_PATH': str(root / 'prefix'),
                           'STEAM_COMPAT_CLIENT_INSTALL_PATH': str(root / 'steam')}
                    result = subprocess.run(['sh', str(helper), str(program)],
                                            env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout.strip(), expected)
            # An empty value removes a route, as a missing boot parameter does.
            cmdline.write_text('asterion.api_profile_d3d12=vkd3d-proton\n')
            routes.write_text('ASTERION_API_D3D12_PROFILE=\n')
            result = subprocess.run(
                ['sh', str(helper), str(program)],
                env={'PATH': os.environ['PATH'], 'HOME': temporary,
                     'ASTERION_GAME_API': 'd3d12', 'ASTERION_API_D3D12_PROFILE': 'vkd3d-proton',
                     'STEAM_COMPAT_DATA_PATH': str(root / 'prefix'),
                     'STEAM_COMPAT_CLIENT_INSTALL_PATH': str(root / 'steam')},
                capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn('no-policy-for-api', result.stderr)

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
