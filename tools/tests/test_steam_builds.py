import importlib.util
import io
from importlib.machinery import SourceFileLoader
from pathlib import Path
import struct
import unittest

loader = SourceFileLoader('steam_builds', str(Path(__file__).resolve().parents[2] / 'guest/runtime/limen-steam-builds'))
builds = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(builds)


def metadata(version, platform='windows,linux'):
    names = ['appinfo', 'common', 'oslist']
    def key(name):
        return struct.pack('<I', names.index(name)) if version == 41 else name.encode() + b'\0'
    body = b'\0' + key('appinfo') + b'\0' + key('common') + b'\1' + key('oslist') + platform.encode() + b'\0\10\10\10'
    header = b'\0' * (60 if version >= 40 else 40)
    entry = struct.pack('<II', 380840, len(header) + len(body)) + header + body + struct.pack('<I', 0)
    start = struct.pack('<II', 0x07564400 + version, 1)
    if version == 41:
        start += struct.pack('<Q', 16 + len(entry))
        return start + entry + struct.pack('<I', len(names)) + b''.join(name.encode() + b'\0' for name in names)
    return start + entry


class SteamBuildsTests(unittest.TestCase):
    def test_platform_metadata_in_all_three_formats(self):
        for version in (39, 40, 41):
            with self.subTest(version=version):
                self.assertEqual(builds.read_platforms(metadata(version), {'380840'}), {'380840': True})
                self.assertEqual(builds.read_platforms(metadata(version, 'windows'), {'380840'}), {'380840': False})
                self.assertEqual(builds.read_platforms(metadata(version), {'440'}), {})

    def test_truncated_or_unknown_metadata_never_claims_linux(self):
        for data in (metadata(41)[:20], b'\0' * 16, metadata(40)[:-6]):
            with self.assertRaises((ValueError, struct.error, IndexError)):
                builds.read_platforms(data, {'380840'})


if __name__ == '__main__':
    unittest.main()
