"""CPU-only boundaries for the prepared-shader guest and curator inputs."""
from pathlib import Path
import datetime
import hashlib
import json
import runpy
import struct
import tempfile
import unittest
from unittest import mock
import shader_packages
import shader_prepare

ROOT=Path(__file__).resolve().parents[2]
GUEST=runpy.run_path(str(ROOT/'guest/runtime/limen-prepared-shaders'))

class PreparedShaders(unittest.TestCase):
    def test_zero_exit_with_skipped_pipelines_cannot_be_ready(self):
        import types
        checker=GUEST['replay_complete']
        helper=runpy.run_path(str(ROOT/'guest/runtime/limen-shader-cache'))
        with tempfile.TemporaryDirectory() as t:
            root=Path(t);recording=root/'recording.foz';log=root/'replay.log'
            data=bytearray(b'\x81FOSSILIZEDB\0\0\0\x06')
            for tag in (0,6,7):
                data.extend(f'{tag:024x}{1:016x}'.encode()+struct.pack('<4I',2,1,0,2)+b'{}')
            recording.write_bytes(data)
            native='Fossilize INFO:   graphics pipelines: 1\nFossilize INFO:   compute pipelines: 1\n'
            with mock.patch.dict(checker.__globals__,runpy=types.SimpleNamespace(run_path=lambda _:helper)):
                log.write_text(native);self.assertTrue(checker(log,recording))
                log.write_text(native.replace('graphics pipelines: 1','graphics pipelines: 0'))
                self.assertFalse(checker(log,recording))
                log.write_text(native+'Fossilize ERROR: shader rejected\n')
                self.assertFalse(checker(log,recording))

    def test_login_uses_current_response_not_cached_identity(self):
        with tempfile.TemporaryDirectory() as t:
            path=Path(t)/'connection.log'
            stamp=datetime.datetime(2026,11,3,12).timestamp()
            path.write_text("[2026-11-02 12:00:00] RecvMsgClientLogOnResponse() : 'OK'\n[2026-11-03 12:00:00] remembered account\n")
            self.assertIsNone(GUEST['steam_signed_in'](path,stamp-1))
            with path.open('a') as f:f.write("[2026-11-03 12:00:00] RecvMsgClientLogOnResponse() : 'OK'\n")
            self.assertIs(GUEST['steam_signed_in'](path,stamp-1),True)
            with path.open('a') as f:f.write("[2026-11-03 12:00:01] RecvMsgClientLogOnResponse() : 'Invalid Password'\n")
            self.assertIs(GUEST['steam_signed_in'](path,stamp-1),False)

    def test_saved_route_error_cannot_fall_back_to_global(self):
        with tempfile.TemporaryDirectory() as t:
            path=Path(t)/'routes.json'
            profiles={"LIMEN_API_D3D12_PROFILE":"vkd3d-proton-kosmickrisp"}
            path.write_text(json.dumps(dict(profiles=profiles,titles={})))
            with mock.patch.dict(GUEST['route_matches'].__globals__,SETTINGS=path):
                self.assertTrue(GUEST['route_matches'](570,'vkd3d-proton-kosmickrisp'))
                path.write_text(json.dumps(dict(profiles=profiles,titles={'570':{'error':'unavailable'}})))
                self.assertFalse(GUEST['route_matches'](570,'vkd3d-proton-kosmickrisp'))

    def test_running_vm_blocks_before_source_is_inspected(self):
        with mock.patch.object(shader_prepare,'vms',return_value='123 unowned VM'):
            with self.assertRaisesRegex(ValueError,'VM is running'):
                shader_prepare.preflight(Path('/does-not-exist'),Path('/also-does-not-exist'))

    def test_quarantine_is_scanned_bound_and_never_published(self):
        with tempfile.TemporaryDirectory() as t:
            root=Path(t);source=root/'input.upload'
            profile=dict(origin='limen-vkCreateDevice-capture-v2',synthetic=False,application={'name':'fixture.exe'})
            bodies=[json.dumps(profile).encode(),json.dumps(dict(origin='limen-fossilize-device-capture-v1',closed=True)).encode()]
            payload=b'{}'
            bodies.append(b'\x81FOSSILIZEDB\0\0\0\x06'+b'0'*40+struct.pack('<4I',len(payload),1,0,len(payload))+payload)
            files=[dict(path=n,size=len(b),sha256=hashlib.sha256(b).hexdigest()) for n,b in zip(('profile.json','complete.json','recording.foz'),bodies)]
            metadata=dict(schema_version=1,steam_app_id=570,build_id='123',route='dxvk-kosmickrisp',profile_sha256=files[0]['sha256'],files=files)
            def write():
                header=json.dumps(metadata).encode();source.write_bytes(b'LMNSUPL1'+struct.pack('<I',len(header))+header+b''.join(bodies))
            write();target=root/'imported'
            shader_packages.import_upload(source,target)
            self.assertTrue(json.loads((target/'quarantine.json').read_bytes())['needs_guest_rebuild'])
            metadata['files'][2]['path']='../../bad';write()
            with self.assertRaises(ValueError):shader_packages.import_upload(source,root/'bad')
            self.assertFalse((root/'bad').exists())

if __name__=='__main__':unittest.main()
