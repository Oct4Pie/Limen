"""Exercise Steam verbs against a fake Valve session, without Wine or an account."""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest
import shutil
import platform

ROOT = Path(__file__).resolve().parents[2]


class SteamCompatRoutingTests(unittest.TestCase):
    @unittest.skipUnless(platform.machine() == 'aarch64' and
                        os.environ.get('LIMEN_DESKTOP_LAUNCHER_TESTS') == '1',
                        'requires disposable ARM64 container; no host /opt writes')
    def test_tool_entry_runs_with_usr_local_helpers_absent(self):
        # Model the boundary the old fixture missed: Steam Runtime's /usr
        # does not contain the guest's launcher scripts. All Limen helpers
        # must resolve inside the selected compatibility tool instead.
        tool = Path('/opt/limen/steam-compat')
        valve = Path('/opt/limen/proton')
        tool.mkdir(parents=True, exist_ok=True)
        valve.mkdir(parents=True, exist_ok=True)
        for name in ('proton-run', 'limen-steam-policy', 'limen-proton-steam'):
            shutil.copy2(ROOT / 'guest/runtime' / name, tool / name)
            (tool / name).chmod(0o755)
        shutil.copy2(ROOT / 'guest/runtime/steam-compat/proton', tool / 'proton')
        (tool / 'proton').chmod(0o755)
        (tool / 'graphics-profile-env').write_text('export WINEDLLOVERRIDES="d3d11=n;dxgi=n"\n')
        (valve / 'proton').write_text('''import os,sys
class Proton:
 def __init__(self,path):self.wineserver_bin='wineserver'
 def cleanup_legacy_dist(self):pass
 def do_steampipe_fixups(self):pass
 def missing_default_prefix(self):return False
class CompatData:
 def __init__(self,path):pass
class Session:
 def __init__(self):self.env=dict(os.environ)
 def init_wine(self):pass
 def init_session(self,update):pass
 def run(self):
  print('TOOL_ROOT='+self.env['LIMEN_STEAM_TOOL_ROOT'],flush=True)
  print('ARGS='+repr(sys.argv[2:]),flush=True)
  return 17
def setup_game_dir_drive():pass
def setup_steam_dir_drive():pass
''')
        for name in ('proton-run', 'limen-proton-steam', 'limen-pe-apis'):
            Path('/usr/local/bin', name).unlink(missing_ok=True)
        Path('/usr/local/lib/limen/graphics-profile-env').unlink(missing_ok=True)
        with tempfile.TemporaryDirectory() as directory:
            game = Path(directory) / 'game.exe'
            game.write_bytes(b'fixture')
            result = subprocess.run([str(tool / 'proton'), 'run', str(game), 'space argument'],
                env=dict(os.environ, HOME=directory, STEAM_COMPAT_DATA_PATH=directory+'/prefix',
                         STEAM_COMPAT_CLIENT_INSTALL_PATH=directory+'/Steam', SteamAppId='123'),
                capture_output=True, text=True)
            self.assertEqual(result.returncode, 17, result.stderr)
            self.assertIn('TOOL_ROOT=/opt/limen/steam-compat', result.stdout)
            self.assertIn("'space argument'", result.stdout)
            self.assertIn('LIMEN_STEAM_GAME_EXIT:appid=123:status=17', result.stdout)

    def test_valve_prefix_update_precedes_dxmt_install_and_verbs_keep_their_semantics(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            trace = root / 'trace'
            valve = root / 'proton'
            valve.write_text('''import os,sys
def record(text):
 with open(os.environ['TRACE'],'a') as f:f.write(text+'\\n')
class Proton:
 def __init__(self,path):self.wineserver_bin='wineserver'
 def cleanup_legacy_dist(self):pass
 def do_steampipe_fixups(self):pass
 def missing_default_prefix(self):return False
class CompatData:
 def __init__(self,path):record('prefix='+path)
class Session:
 def __init__(self):self.env=dict(os.environ)
 def init_wine(self):pass
 def init_session(self,update):record('update='+str(update))
 def run_proc(self,args):record('proc='+repr(args))
 def run(self):
  record('args='+repr(sys.argv[2:]))
  record('dlls='+self.env['WINEDLLOVERRIDES'])
  return 17
def setup_game_dir_drive():record('game-drive')
def setup_steam_dir_drive():record('steam-drive')
''')
            profile = root / 'profile'
            profile.write_text('limen_install_dxmt_prefix() { echo install >> "$TRACE"; }\n')
            adapter = root / 'adapter'
            adapter.write_text((ROOT / 'guest/runtime/limen-proton-steam').read_text()
                              .replace('/opt/limen/proton/proton', str(valve))
                              .replace('/usr/local/lib/limen/graphics-profile-env', str(profile)))
            for verb in ('run', 'waitforexitandrun'):
                trace.write_text('')
                result = subprocess.run(['python3', str(adapter), verb, '/game.exe', 'space argument'],
                    env=dict(os.environ, TRACE=str(trace), STEAM_COMPAT_DATA_PATH='/steam/compatdata/123',
                             LIMEN_GRAPHICS_PROFILE='composed', LIMEN_COMPOSED_D3D11='dxmt',
                             LIMEN_COMPOSED_DXMT_OVERRIDES='d3d9,d3d11,dxgi=n;nptunix=b'), capture_output=True, text=True)
                self.assertEqual(result.returncode, 17, result.stderr)
                lines = trace.read_text().splitlines()
                self.assertEqual(lines[:3], ['prefix=/steam/compatdata/123', 'update=True', 'install'])
                self.assertIn("args=['/game.exe', 'space argument']", lines)
                self.assertIn('dlls=d3d9,d3d11,dxgi=n;nptunix=b;winedbg.exe=d', lines)
                if verb == 'run':
                    self.assertIn('game-drive', lines)
                    self.assertIn('steam-drive', lines)
                else:
                    self.assertIn("proc=['wineserver', '-w']", lines)
