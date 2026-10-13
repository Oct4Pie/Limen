from pathlib import Path
import struct
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / 'guest/runtime/limen-pe-apis'


class PeApiHintTests(unittest.TestCase):
    def test_dynamic_dll_references_are_hints_and_explicit_renderer_wins(self):
        payload = bytearray(512)
        payload[:2] = b'MZ'
        struct.pack_into('<I', payload, 0x3c, 0x80)
        payload[0x80:0x84] = b'PE\0\0'
        struct.pack_into('<H', payload, 0x80+24, 0x20b)
        payload += b'd3d8.dll\0myd3d12.dll\0'
        with tempfile.TemporaryDirectory() as temporary:
            exe = Path(temporary) / 'dynamic.exe'
            exe.write_bytes(payload)
            result = subprocess.check_output(['python3', str(SCRIPT), str(exe)], text=True)
            self.assertEqual(result.splitlines(), ['d3d8'])
            result = subprocess.check_output(['python3', str(SCRIPT), str(exe), '-force-d3d11'], text=True)
            self.assertEqual(result.splitlines(), ['d3d11'])
            exe.write_bytes(payload + b'\0' + 'd3d9.dll\0'.encode('utf-16le'))
            result = subprocess.run(['python3', str(SCRIPT), str(exe)], capture_output=True, text=True)
            self.assertEqual(result.stdout.strip(), '')
            self.assertIn('LIMEN_GRAPHICS_ROUTE_UNRESOLVED:', result.stderr)

    def test_non_pe_dll_text_does_not_select_a_windows_route(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'readme'
            path.write_bytes(b'd3d12.dll\0')
            self.assertEqual(subprocess.check_output(['python3', str(SCRIPT), str(path)], text=True).strip(), '')
