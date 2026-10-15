import importlib.machinery
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'guest/runtime/limen-steam-observer'
loader = importlib.machinery.SourceFileLoader('steam_observer', str(SCRIPT))
observer = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(observer)


class SteamObserverTests(unittest.TestCase):
    def test_only_the_x86_tool_without_rootfs_needs_notice(self):
        with tempfile.TemporaryDirectory() as directory:
            rootfs = Path(directory) / 'absent'
            self.assertTrue(observer.needs_rootfs('/Steam/steamapps/common/FEX-Emu/fex-compat-tool run', rootfs))
            self.assertFalse(observer.needs_rootfs('/opt/limen/steam-compat/proton', rootfs))
            self.assertFalse(observer.needs_rootfs('Proton 11 (ARM64)', rootfs))
            self.assertTrue(observer.needs_rootfs("AppID 123 adding PID 12 '/Steam/FEX-Emu'/fex-compat-tool", rootfs))
            provider = Path(directory) / 'provider'
            (provider / 'usr/lib').mkdir(parents=True)
            (provider / 'usr/lib/ld-linux-x86-64.so.2').touch()
            (provider / 'graphics_provider.json').write_text('{}')
            self.assertFalse(observer.needs_rootfs('STEAM_COMPAT_GRAPHICS_PROVIDER=' + str(provider / 'graphics_provider.json') + ' /FEX-Emu/fex-compat-tool', rootfs))
            rootfs.mkdir()
            self.assertTrue(observer.needs_rootfs('/FEX-Emu/fex-compat-tool', rootfs))
            (rootfs / 'lib64').mkdir()
            (rootfs / 'lib64/ld-linux-x86-64.so.2').touch()
            self.assertFalse(observer.needs_rootfs('/FEX-Emu/fex-compat-tool', rootfs))

    def test_fast_exit_is_detected_from_output_and_status_is_preserved(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            proof = root / 'notice'
            # Run the real supervisor; the launch can exit before proc polling.
            code = ("import runpy; from pathlib import Path; m=runpy.run_path(" + repr(str(SCRIPT)) + "); "
                    "raise SystemExit(m['observe']([" + repr(sys.executable) + ", '-c', "
                    "\"print(\\\"AppID 123 adding PID 12 '/Steam/FEX-Emu'/fex-compat-tool run\\\", flush=True); raise SystemExit(7)\"], "
                    "notice=lambda: Path(" + repr(str(proof)) + ").write_text('shown'), proc=Path(" + repr(directory) + "), "
                    "rootfs=Path(" + repr(str(root / 'missing')) + ")))" )
            result = subprocess.run([sys.executable, '-c', code], capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 7, result.stderr)
            self.assertEqual(proof.read_text(), 'shown')
            self.assertEqual(result.stdout.count('LIMEN_STEAM_TOOL_UNAVAILABLE'), 1)


if __name__ == '__main__':
    unittest.main()
