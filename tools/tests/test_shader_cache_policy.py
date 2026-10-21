"""Shared replay/game policy, persistence, eviction and real exec inheritance."""
import contextlib
import fcntl
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import struct
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / 'guest/runtime/limen-shader-cache'
CACHE = runpy.run_path(str(HELPER))


class ShaderCacheTests(unittest.TestCase):
    def test_replay_recovers_only_zero_filled_record_tail_without_editing_source(self):
        magic = b'\x81FOSSILIZEDB\0\0\0\x06'
        record = b'0' * 39 + b'1' + struct.pack('<IIII', 2, 1, 0, 2) + b'{}'
        valid = magic + record
        with tempfile.TemporaryDirectory() as home:
            source = Path(home) / 'steamapprun_recorded.foz'
            env = self.env(home)
            env['LIMEN_SHADER_CACHE_ROOT'] = str(Path(home) / 'namespace')
            for suffix, recover in [(b'', False), (b'\0' * 1502, True),
                                    (b'\0' * 56 + b'bad' + b'\0' * 56, False)]:
                original = valid + suffix
                source.write_bytes(original)
                with contextlib.redirect_stderr(io.StringIO()):
                    selected = CACHE['replay_cache_input'](str(source), env)
                self.assertEqual(source.read_bytes(), original)
                self.assertEqual(selected != str(source), recover)
                if recover:
                    self.assertEqual(Path(selected).read_bytes(), valid)

    def test_replay_keeps_valid_payload_that_ends_in_zeros(self):
        magic = b'\x81FOSSILIZEDB\0\0\0\x06'
        record = b'0' * 40 + struct.pack('<IIII', 128, 1, 0, 128) + b'\0' * 128
        with tempfile.TemporaryDirectory() as home:
            source = Path(home) / 'steamapprun_recorded.foz'
            source.write_bytes(magic + record)
            self.assertEqual(CACHE['replay_cache_input'](str(source), self.env(home)), str(source))

    def test_explicit_byte_budget_has_no_512m_namespace_cliff(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            env['LIMEN_SHADER_CACHE_BUDGET_MB'] = '32768'
            game = CACHE['environment'](env, '230410', '/game.exe', False)
            self.assertEqual(game['MESA_SHADER_CACHE_MAX_SIZE'], '32768M')
            self.assertEqual(CACHE['cache_budget'](env), 32 * 1024**3)
            self.assertEqual(CACHE['cache_budget']({}), 16 * 1024**3)
            for value in ('0', '-1', '2G', 'invalid'):
                with self.assertRaises(ValueError):
                    CACHE['cache_budget']({'LIMEN_SHADER_CACHE_BUDGET_MB': value})

    def env(self, home, lane='kosmickrisp'):
        return dict(HOME=str(home), LIMEN_VULKAN_LANE=lane,
                    VN_LIMEN_HOST_LANE=lane, LIMEN_GRAPHICS_PROFILE='composed',
                    LIMEN_API_D3D11_PROFILE='dxvk-'+lane,
                    LIMEN_DESKTOP_PROFILE='opengl-virgl', LIMEN_PROCESS_APIS='d3d11')

    def test_game_and_replay_share_persistent_backend_isolated_path(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            env = self.env(home)
            game = CACHE['environment'](env, '230410', '/game.exe', False)
            marker = Path(game['MESA_SHADER_CACHE_DIR']) / 'pipeline'
            marker.write_bytes(b'cached')
            replay = CACHE['environment'](env, '230410', '/fossilize_replay', True)
            self.assertEqual(game, replay)
            self.assertEqual(marker.read_bytes(), b'cached')
            self.assertIn('previously_seen=1', log.getvalue())
            other = CACHE['environment'](self.env(home, 'moltenvk'), '230410', '/game.exe', False)
            self.assertNotEqual(game['MESA_SHADER_CACHE_DIR'], other['MESA_SHADER_CACHE_DIR'])
            self.assertNotIn('prefix', game['MESA_SHADER_CACHE_DIR'])

    def test_route_receipt_restores_imported_api_and_invalidates_on_policy_change(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            env.update(LIMEN_API_D3D11_PROFILE='dxmt', LIMEN_PROCESS_APIS='d3d12')
            CACHE['environment'](env, '42', '/game.exe', False)
            self.assertEqual(CACHE['replay_apis'](env, '42'), 'd3d12')
            env['LIMEN_API_D3D9_PROFILE'] = 'dxvk-moltenvk'
            with self.assertRaisesRegex(ValueError, 'needs-game-route-receipt'):
                CACHE['replay_apis'](env, '42')

    def test_first_replay_requires_unambiguous_lane(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            self.assertEqual(CACHE['replay_apis'](env, '42'), '')
            env['LIMEN_API_D3D12_PROFILE'] = 'vkd3d-proton-moltenvk'
            with self.assertRaisesRegex(ValueError, 'multiple-API-lanes'):
                CACHE['replay_apis'](env, '42')

    def test_explicit_diagnostics_keep_disabled_and_boot_local_paths(self):
        with tempfile.TemporaryDirectory() as home:
            for explicit in ({'MESA_SHADER_CACHE_DISABLE': 'true'}, {'MESA_SHADER_CACHE_DIR': '/run/test'}):
                self.assertEqual(CACHE['environment'](self.env(home) | explicit, '42', '/x', False), {})

    def test_non_vulkan_profiles_do_not_require_or_invent_a_lane(self):
        with tempfile.TemporaryDirectory() as home:
            for profile in ('dxmt', 'opengl-virgl', 'wined3d', 'opengl-software'):
                env = dict(HOME=home, LIMEN_GRAPHICS_PROFILE=profile)
                self.assertEqual(CACHE['environment'](env, '42', '/x', False), {})

    def test_steam_probe_preserves_discovery_cache_and_does_not_record_a_game_route(self):
        with tempfile.TemporaryDirectory() as home, contextlib.redirect_stderr(io.StringIO()) as log:
            directory = str(Path(home) / 'Steam/shader_cache_temp_dir_d3d11_64')
            env = self.env(home) | dict(LIMEN_STEAM_DRIVER_PROBE='1', MESA_SHADER_CACHE_DIR=directory)
            self.assertEqual(CACHE['environment'](env, '', '/Steam/bin/d3ddriverquery64.exe', False), {})
            self.assertEqual(env['MESA_SHADER_CACHE_DIR'], directory)
            self.assertFalse(CACHE['root'](env).exists())
            self.assertIn('preserve-discovery-directory', log.getvalue())

    def test_real_launcher_distinguishes_steam_probe_from_game_and_skips_probe_precompile(self):
        with tempfile.TemporaryDirectory() as home:
            tool = Path(home) / 'tool'; tool.mkdir()
            for name in ('limen-shader-cache', 'limen-game-diagnostics'):
                (tool / name).write_text((ROOT / 'guest/runtime' / name).read_text())
            (tool / 'limen-title-routes').write_text('')
            (tool / 'graphics-profile-env').write_text('export VN_LIMEN_HOST_LANE=kosmickrisp\necho PROFILE_NOTICE\n')
            cmdline = Path(home) / 'cmdline'
            cmdline.write_text('limen.vulkan_lane=kosmickrisp limen.api_profile_d3d11=dxvk-kosmickrisp')
            source = (ROOT / 'guest/runtime/proton-run').read_text()
            source = source[:source.index('# A crashing game')]
            source = source.replace('/proc/cmdline', str(cmdline)).replace(
                '/mnt/mac/Shared/LimenSettings/graphics-routes.env', str(Path(home) / 'no-live-routes'))
            source += '\npython3 - <<\'PY\'\nimport os,json\nprint(json.dumps({k:os.environ.get(k) for k in ["MESA_SHADER_CACHE_DIR", "LIMEN_STEAM_DRIVER_PROBE", "LIMEN_SHADER_CACHE_ROOT", "SteamAppId", "SteamGameId", "PROTON_LOG", "LIMEN_CRASH_DIAGNOSTICS"]}))\nPY\n'
            launcher = tool / 'proton-run'; launcher.write_text(source)
            discovery = str(Path(home) / 'Steam/shader_cache_temp_dir_d3d11_64')
            for name, probe in [('d3ddriverquery64.exe', True), ('game.exe', False)]:
                program = Path(home) / name; program.touch()
                env = self.env(home) | dict(
                    PATH=os.environ['PATH'], LIMEN_STEAM_TOOL_ROOT=str(tool),
                    MESA_SHADER_CACHE_DIR=discovery, LIMEN_STEAM_DRIVER_PROBE='1',
                    PROTON_LOG='1', LIMEN_CRASH_DIAGNOSTICS='1',
                    LIMEN_SHADER_PRECOMPILE='available' if probe else 'off')
                result = subprocess.run(['sh', str(launcher), '--steam', 'run', str(program)],
                                        env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                value = json.loads(result.stdout.splitlines()[-1])
                self.assertEqual(value['LIMEN_STEAM_DRIVER_PROBE'], '1' if probe else None)
                self.assertEqual(value['SteamAppId'], None if probe else '480')
                self.assertEqual(value['SteamGameId'], None if probe else '480')
                if probe:
                    self.assertNotIn('PROFILE_NOTICE', result.stdout)
                    self.assertIn('PROFILE_NOTICE', result.stderr)
                    self.assertEqual(value['PROTON_LOG'], '0')
                    self.assertEqual(value['LIMEN_CRASH_DIAGNOSTICS'], '0')
                    self.assertEqual(value['MESA_SHADER_CACHE_DIR'], discovery)
                    self.assertIsNone(value['LIMEN_SHADER_CACHE_ROOT'])
                else:
                    self.assertNotEqual(value['MESA_SHADER_CACHE_DIR'], discovery)
                    self.assertIsNotNone(value['LIMEN_SHADER_CACHE_ROOT'])

    def test_steam_restores_trusted_boot_cache_policy_after_sanitization(self):
        policy = runpy.run_path(str(ROOT / 'guest/runtime/limen-steam-policy'))
        for mode in ('disabled', 'ephemeral-bounded'):
            cmdline = f'limen.graphics_cache={mode} limen.cache_key=sha256-{"a"*64}'
            with tempfile.TemporaryDirectory() as home, \
                 mock.patch.dict(os.environ, {'HOME': home}, clear=True), \
                 mock.patch.object(sys, 'argv', ['policy', 'run', 'run', '/game.exe']), \
                 mock.patch.object(Path, 'read_text', return_value=cmdline), \
                 mock.patch.object(os, 'execve') as execute:
                policy['main']()
                env = execute.call_args.args[2]
                if mode == 'disabled':
                    self.assertEqual(env['DXVK_SHADER_CACHE'], '0')
                    self.assertEqual(env['VKD3D_SHADER_CACHE_PATH'], '0')
                else:
                    self.assertEqual(env['DXVK_SHADER_CACHE_PATH'], '/run/limen/graphics-cache/'+('a'*64)+'/dxvk')

    def test_cleanup_preserves_leased_namespace_and_outside_symlink(self):
        with tempfile.TemporaryDirectory() as home:
            base = CACHE['root'](self.env(home))
            old = base / 'steam-1/moltenvk'
            busy = base / 'steam-2/kosmickrisp'
            outside = Path(home) / 'save'
            outside.mkdir(); (outside / 'save.dat').write_bytes(b'SAVE')
            for directory in (old, busy):
                directory.mkdir(parents=True); (directory / 'data').write_bytes(b'x'*100)
            (base / 'steam-3').symlink_to(outside, target_is_directory=True)
            with (busy / '.lease').open('a') as lease:
                fcntl.flock(lease, fcntl.LOCK_SH)
                CACHE['prune'](base, 1)
                self.assertFalse(old.exists())
                self.assertTrue(busy.exists())
                self.assertEqual((outside / 'save.dat').read_bytes(), b'SAVE')

    def test_exec_retains_ipc_fd_and_replay_replaces_thread_limit(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            env.update(CACHE['environment'](env, '42', '/x', True))
            program = Path(home) / 'replayer'
            program.write_text('#!'+sys.executable+'\nimport os,sys,json\nprint(json.dumps(dict(args=sys.argv[1:],ipc=os.read(int(os.environ["IPC"]),4).decode(),wrappers={k:v for k,v in os.environ.items() if k.startswith(("FOSSILIZE_REPLAY_WRAP", "STEAM_FOSSILIZE_REPLAY_WRAP"))})))\n')
            program.chmod(0o755)
            read_fd, write_fd = os.pipe()
            try:
                os.write(write_fd, b'IPC!')
                env['IPC'] = str(read_fd)
                env.update(FOSSILIZE_REPLAY_WRAPPER='/must-not-reenter',
                           FOSSILIZE_REPLAY_WRAPPER_ORIGINAL_APP='/original',
                           STEAM_FOSSILIZE_REPLAY_WRAP='1')
                command = [sys.executable, '-I', str(HELPER), 'execute', sys.executable, '-I', str(HELPER), 'replay', str(program), '--num-threads', '18', '--num-threads=9', '--control-fd', str(read_fd)]
                result = subprocess.run(command, env=env, pass_fds=(read_fd,), capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                value = json.loads(result.stdout)
                self.assertEqual(value['ipc'], 'IPC!')
                self.assertEqual(value['wrappers'], {})
                threads = str(len(os.sched_getaffinity(0)) if hasattr(os, 'sched_getaffinity') else os.cpu_count())
                self.assertEqual(value['args'], ['--control-fd', str(read_fd), '--num-threads', threads])
                self.assertIn('LIMEN_SHADER_REPLAY:jobs=1:threads=' + threads, result.stderr)
            finally:
                os.close(read_fd); os.close(write_fd)

    def test_replay_keeps_downloads_by_default_and_recorded_scope_is_explicit(self):
        with tempfile.TemporaryDirectory() as home:
            env = self.env(home)
            env.update(CACHE['environment'](env, '42', '/x', True))
            program = Path(home) / 'replayer'
            program.write_text('#!'+sys.executable+'\nimport sys,json\nprint(json.dumps(sys.argv[1:]))\n')
            program.chmod(0o755)
            cache = home + '/steamapps/shadercache/42/fozpipelinesv6/'
            own = cache + 'steamapprun_pipeline_cache.1/steamapp_pipeline_cache.foz'
            downloaded = cache + 'steam_pipeline_cache.foz'
            run = lambda *databases: subprocess.run(
                [sys.executable, '-I', str(HELPER), 'replay', str(program), *databases, '--master-process'],
                env=env, capture_output=True, text=True)
            mixed = run(downloaded, own)
            self.assertEqual(mixed.returncode, 0, mixed.stderr)
            self.assertEqual(json.loads(mixed.stdout)[:3], [downloaded, own, '--master-process'])
            only = run(downloaded)
            self.assertEqual(only.returncode, 0, only.stderr)
            self.assertEqual(json.loads(only.stdout)[:2], [downloaded, '--master-process'])
            env['LIMEN_SHADER_REPLAY_SCOPE'] = 'recorded'
            mixed = run(downloaded, own)
            self.assertEqual(json.loads(mixed.stdout)[:2], [own, '--master-process'])
            only = run(downloaded)
            self.assertEqual((only.returncode, only.stdout), (0, ''))
            self.assertIn('skipped=no-recorded-databases', only.stderr)
            env['LIMEN_SHADER_REPLAY_SCOPE'] = 'unknown'
            self.assertNotEqual(run(downloaded).returncode, 0)

    def test_precompile_uses_title_library_and_stops_on_replay_failure(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home)
            client = root / 'Steam'
            replayer = client / 'steamrtarm64/fossilize_replay'
            replayer.parent.mkdir(parents=True)
            replayer.write_text('#!/bin/sh\nexit 0\n'); replayer.chmod(0o755)
            install = root / 'external/steamapps/common/Game'
            install.mkdir(parents=True)
            cache = install.parent.parent / 'shadercache/42/fozpipelinesv6'
            cache.mkdir(parents=True)
            own = cache / 'steamapprun_test.foz'; own.write_bytes(b'x' * 72)
            downloaded = cache / 'steam_pipeline_cache.foz'; downloaded.write_bytes(b'x' * 72)
            (cache / 'unrelated.foz').write_bytes(b'x' * 72)
            tool = root / 'tool'; tool.mkdir()
            result = root / 'called.json'
            (tool / 'limen-steam-policy').write_text(
                'import os,sys,json\nfrom pathlib import Path\n'
                'Path(os.environ["RESULT"]).write_text(json.dumps(dict(args=sys.argv[1:],'
                'scope=os.environ["LIMEN_SHADER_REPLAY_SCOPE"],'
                'nested=os.environ["LIMEN_SHADER_PRECOMPILE"],'
                'wrappers={k:v for k,v in os.environ.items() if k.startswith(("FOSSILIZE_REPLAY_WRAP", "STEAM_FOSSILIZE_REPLAY_WRAP"))})))\n'
                'sys.exit(int(os.environ.get("FAIL", "0")))\n')
            env = self.env(home) | dict(
                STEAM_COMPAT_CLIENT_INSTALL_PATH=str(client),
                STEAM_COMPAT_INSTALL_PATH=str(install), LIMEN_STEAM_TOOL_ROOT=str(tool),
                LIMEN_SHADER_PRECOMPILE='available', RESULT=str(result),
                FOSSILIZE_REPLAY_WRAPPER='/must-not-reenter',
                FOSSILIZE_REPLAY_WRAPPER_ORIGINAL_APP='/original', STEAM_FOSSILIZE_REPLAY_WRAP='1')
            with contextlib.redirect_stderr(io.StringIO()):
                CACHE['precompile']('42', env)
                call = json.loads(result.read_text())
                self.assertEqual(call['args'], ['replay', '42', str(replayer), str(downloaded), str(own)])
                self.assertEqual((call['scope'], call['nested']), ('available', 'off'))
                self.assertEqual(call['wrappers'], {})
                env['LIMEN_SHADER_PRECOMPILE'] = 'recorded'
                CACHE['precompile']('42', env)
                self.assertEqual(json.loads(result.read_text())['args'][3:], [str(own)])
                env['FAIL'] = '7'
                with self.assertRaises(subprocess.CalledProcessError):
                    CACHE['precompile']('42', env)
                env['LIMEN_SHADER_PRECOMPILE'] = 'off'
                result.unlink()
                CACHE['precompile']('42', env)
                self.assertFalse(result.exists())

    def test_precompile_reports_missing_downloads_without_claiming_coverage(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home)
            replayer = root / 'steamrtarm64/fossilize_replay'
            replayer.parent.mkdir(); replayer.touch(); replayer.chmod(0o755)
            env = self.env(home) | dict(STEAM_COMPAT_CLIENT_INSTALL_PATH=home,
                                       LIMEN_SHADER_PRECOMPILE='available')
            with contextlib.redirect_stderr(io.StringIO()) as log:
                CACHE['precompile']('42', env)
            self.assertIn('databases=0:downloaded=0', log.getvalue())
            self.assertIn('no-available-databases:first-use-compilation-remains', log.getvalue())


if __name__ == '__main__':
    unittest.main()
