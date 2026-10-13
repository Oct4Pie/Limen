import importlib.util
import json
from pathlib import Path
import runpy
import struct
import tempfile
import subprocess
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
deps = runpy.run_path(str(ROOT / 'guest/runtime/limen-deps'))
spec = importlib.util.spec_from_file_location('payload', ROOT / 'tools/build_dependency_payload.py')
payload = importlib.util.module_from_spec(spec)
spec.loader.exec_module(payload)


def pe(dlls, machine=0x8664, delay=False):
    data = bytearray(2048)
    data[:2] = b'MZ'
    struct.pack_into('<I', data, 60, 128)
    data[128:132] = b'PE\0\0'
    struct.pack_into('<HH', data, 132, machine, 1)
    size = 224 if machine == 0x14c else 240
    directories = 248 if machine == 0x14c else 264
    struct.pack_into('<H', data, 148, size)
    struct.pack_into('<H', data, 152, 0x10b if machine == 0x14c else 0x20b)
    struct.pack_into('<I', data, directories - 4, 16)
    struct.pack_into('<II', data, directories + (13 if delay else 1) * 8, 0x1000, 128)
    struct.pack_into('<IIII', data, 152 + size + 8, 1536, 0x1000, 1536, 512)
    for index, name in enumerate(dlls):
        name_at = 1024 + index * 100
        data[name_at:name_at + len(name) + 1] = name.encode() + b'\0'
        if delay:
            struct.pack_into('<II', data, 512 + index * 32, 1, 0x1000 + name_at - 512)
        else:
            struct.pack_into('<I', data, 512 + index * 20 + 12, 0x1000 + name_at - 512)
    return data


class DependenciesTests(unittest.TestCase):
    def test_selection_merges_conflicting_shared_crt_and_directx_verbs(self):
        result = deps['combine']({'vcrun2019': 'title recipe', 'vcrun2022': 'missing vcruntime140',
                                  'vcrun2012': 'older ABI', 'd3dx9': 'title recipe', 'd3dx9_43': 'missing DLL'})
        self.assertEqual(set(result), {'vcrun2022', 'vcrun2012', 'd3dx9'})
        self.assertIn('title recipe', result['vcrun2022'])
        self.assertIn('d3dx9_43', result['d3dx9'])
    def test_hardened_checksum_cannot_be_forced_or_accepted(self):
        script = payload.harden((ROOT / 'vendor/windows-dependencies/winetricks').read_text())
        function = script[script.index('w_verify_sha256sum()'):script.index('# verify any kind')]
        harness = ('w_die() { echo "$*"; exit 19; }\n'
                   'w_get_sha256sum() { _W_gotsha256sum=bad; }\n'
                   'w_askpermission() { exit 0; }\n' + function +
                   '\nWINETRICKS_FORCE=1\nw_verify_sha256sum expected cached.exe\n')
        result = subprocess.run(['/bin/sh'], input=harness, capture_output=True, text=True)
        self.assertEqual(result.returncode, 19)
        self.assertIn('LIMEN_DEPS_CHECKSUM_REJECTED', result.stdout)

    def test_classifier_requires_actual_failures_and_versions(self):
        classify = deps['classify']
        verbs, unknown = classify('err:module:import_dll Library VCRUNTIME140_1.dll (which is needed by x) not found\n'
                                  'err:mscoree:CLRRuntimeInfo_GetRuntime v4.0.30319 not installed\n'
                                  'Could not load Microsoft.Xna.Framework, Version=4.0.0.0\n'
                                  'err:module:import_dll Library PhysXLoader.dll not found\n'
                                  'codec initialization failed')
        self.assertEqual(set(verbs), {'vcrun2022', 'dotnet48', 'xna40', 'physx'})
        self.assertTrue(unknown)
        self.assertFalse(classify('trace:mscoree:loaded version v4.0\nXNA 4.0\nPhysX initialized')[0])
        verbs, unknown = classify('err:mscoree:v2.0 not installed\nCould not load Microsoft.Xna.Framework, Version=3.1.0.0')
        self.assertFalse(verbs)
        self.assertEqual(len(unknown), 2)
        self.assertIsNone(deps['dll_verb']('myphysx.dll'))

    def test_scan_local_builtin_namespace_delay_import_and_bad_pe(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            game = root / 'game'
            game.mkdir()
            prefix, proton = root / 'prefix', root / 'proton'
            builtins = proton / 'files/lib/wine/aarch64-windows'
            builtins.mkdir(parents=True)
            (builtins / 'msvcp140.dll').touch()
            (game / 'LOCAL.DLL').touch()
            (game / 'game.exe').write_bytes(pe(['local.dll', 'msvcp140.dll', 'd3dx9_43.dll']))
            (game / 'plugin.dll').write_bytes(pe(['PhysXLoader.dll'], delay=True))
            (game / 'wow.exe').write_bytes(pe(['msvcp140.dll'], machine=0x14c))
            (game / 'broken.dll').write_bytes(b'MZ')
            (game / 'outside.dll').symlink_to('/does/not/exist')
            proposals, missing, errors = deps['scan'](game / 'game.exe', prefix, proton)
            self.assertEqual(set(proposals), {'d3dx9_43', 'physx', 'vcrun2022'})
            self.assertFalse(any('game.exe imports msvcp' in row for row in missing))
            self.assertTrue(any('broken.dll' in row for row in errors))

    def test_umu_lookup_never_executes_or_flattens_conditions(self):
        recipe = payload.recipe("""
from protonfixes import util
raise Exception('must never execute')
def main():
    util.protontricks('physx')
    util.protontricks('renderer=gdi')
""")
        self.assertEqual(recipe['verbs'], ['physx'])
        self.assertEqual(len(recipe['skipped']), 1)
        branching = payload.recipe("def main():\n    if skip():\n        return\n    util.protontricks('dotnet48')\n")
        self.assertEqual(branching['verbs'], [])
        self.assertEqual(len(branching['skipped']), 1)
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp)
            payload.build(ROOT / 'vendor/windows-dependencies', output)
            table = json.loads((output / 'dependency-table.json').read_text())
            self.assertIn('physx', table['steam']['49520']['verbs'])
            self.assertEqual(table['direct']['gtaiv.exe']['verbs'], ['vcrun2012', 'd3dx9'])
            self.assertEqual(table['prerequisites']['dotnet48'], ['dotnet40', 'remove_mono', 'winxp'])
            self.assertEqual(table['prerequisites']['xna40'], ['dotnet40', 'remove_mono', 'winxp'])
            script = (output / 'winetricks').read_text()
            self.assertIn('LIMEN_DEPS_CHECKSUM_REJECTED', script)
            self.assertIn('LIMEN_DEPS_CHECKSUM_REQUIRED', script)
            self.assertNotIn('Continue anyway?', script[script.index('w_verify_sha256sum()'):script.index('# verify any kind')])

    def test_selection_skips_installed_and_unknown_title(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            payload.build(ROOT / 'vendor/windows-dependencies', root / 'payload')
            (root / 'prefix/pfx').mkdir(parents=True)
            (root / 'prefix/pfx/winetricks.log').write_text('physx\n')
            globals_ = deps['selection'].__globals__
            with patch.dict(globals_, PAYLOAD=root / 'payload', scan=lambda *a: ({}, [], [])):
                self.assertEqual(deps['selection'](root / 'prefix', root / 'game.exe', appid='49520')['proposals'], {})
                self.assertEqual(deps['selection'](root / 'prefix', root / 'game.exe', appid='999999999')['proposals'], {})
                direct = deps['selection'](root / 'prefix', root / 'GTAIV.exe', appid='480')
                self.assertEqual(set(direct['proposals']), {'vcrun2012', 'd3dx9'})
            with patch.dict(os_environ(), {}, clear=True):
                self.assertFalse(deps['confirm']('headless does not consent'))


def os_environ():
    import os
    return os.environ
