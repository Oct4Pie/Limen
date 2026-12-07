"""Drive the window exporter's wire handling with fake GBM and virtio-gpu."""

try:
    from tools.guest_test_env import protect_guest_tests
except ModuleNotFoundError:
    import sys as _test_sys
    from pathlib import Path as _TestPath
    _test_sys.path.insert(0, str(_TestPath(__file__).resolve().parents[1]))
    from guest_test_env import protect_guest_tests

protect_guest_tests()

import array
import errno
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import socket
import struct
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
LOADER = SourceFileLoader('window_export', str(ROOT / 'guest/runtime/limen-window-export'))
EXPORT = module_from_spec(spec_from_loader(LOADER.name, LOADER))
LOADER.exec_module(EXPORT)

XR24 = 0x34325258
HANDLE = 0xff000010


class FakeGbm:
    def __init__(self):
        self.live = {}
        self.next = 1

    def allocate(self, width, height, formats):
        if 0 not in formats.get(XR24, ()):
            return None
        read, write = os.pipe()
        os.close(write)
        bo = self.next
        self.next += 1
        self.live[bo] = (width, height)
        return bo, read, XR24, 0, 0, (width * 4 + 255) // 256 * 256

    def free(self, bo, fd):
        os.close(fd)
        del self.live[bo]


class FakeDoorbell:
    def __init__(self):
        self.rings = []
        self.busy = set()
        self.closed = []
        self.waited = []
        self.next = 1

    def import_fd(self, fd):
        gem = self.next
        self.next += 1
        return gem, 100 + gem

    def ring(self, handle, damage, stream, generation, sequence):
        self.rings.append((handle, damage, stream, generation, sequence))

    def idle(self, handle):
        return handle not in self.busy

    def wait(self, handle):
        self.waited.append(handle)

    def close_handle(self, handle):
        self.closed.append(handle)


class ExporterTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        environment = patch.dict(os.environ, XDG_RUNTIME_DIR=self.directory.name)
        environment.start()
        self.addCleanup(environment.stop)
        self.gbm, self.doorbell = FakeGbm(), FakeDoorbell()
        self.exporter = EXPORT.Exporter(gbm=self.gbm, doorbell=self.doorbell, connect=False)
        self.exporter.sock, self.peer = socket.socketpair()
        self.peer.setblocking(False)
        for name, interface, version in [
                (1, 'ext_foreign_toplevel_list_v1', 1),
                (2, 'ext_foreign_toplevel_image_capture_source_manager_v1', 1),
                (3, 'ext_image_copy_capture_manager_v1', 1),
                (4, 'zwp_linux_dmabuf_v1', 4)]:
            self.exporter.dispatch(2, 0, struct.pack('=I', name) + EXPORT.string(interface)
                                   + struct.pack('=I', version))
        self.globals = self.exporter.globals
        self.event(self.globals['ext_foreign_toplevel_list_v1'], 0, struct.pack('=I', HANDLE))
        self.event(HANDLE, 4, EXPORT.string('capture-a'))
        self.server_id = 0xff000100
        self.requests()

    def tearDown(self):
        for stream in list(self.exporter.streams.values()):
            self.exporter.drop(stream)
        self.exporter.sock.close()
        self.peer.close()
        self.directory.cleanup()

    def event(self, obj, opcode, body=b''):
        self.exporter.dispatch(obj, opcode, body)

    def requests(self):
        data = b''
        while True:
            try:
                chunk, fds, _, _ = socket.recv_fds(self.peer, 65536, 8)
            except BlockingIOError:
                break
            for fd in fds:
                os.close(fd)
            data += chunk
        result = []
        while data:
            obj, word = struct.unpack_from('=II', data)
            result.append((obj, word & 0xffff, data[8:word >> 16]))
            data = data[word >> 16:]
        return result

    def constraints(self, session, width, height, modifiers=(0,)):
        self.event(session, 0, struct.pack('=II', width, height))
        self.event(session, 2, struct.pack('=I', 8) + b'\0' * 8)
        self.event(session, 3, struct.pack('=II', XR24, 8 * len(modifiers))
                   + struct.pack(f'={len(modifiers)}Q', *modifiers))
        self.event(session, 4)

    def create_buffers(self, stream):
        for entry in stream.buffers:
            self.server_id += 1
            self.event(entry['params'], 0, struct.pack('=I', self.server_id))

    def frame(self, stream, damage=()):
        frame = stream.frame
        self.assertIsNotNone(frame)
        for rect in damage:
            self.event(frame, 1, struct.pack('=iiii', *rect))
        self.event(frame, 3)
        return frame

    def started(self, width=300, height=200):
        self.exporter.control({'export': 'capture-a', 'stream': 7})
        stream = self.exporter.streams['capture-a']
        sent = self.requests()
        self.assertIn((self.globals['ext_foreign_toplevel_image_capture_source_manager_v1'], 0,
                       struct.pack('=II', stream.source, HANDLE)), sent)
        self.assertIn((self.globals['ext_image_copy_capture_manager_v1'], 0,
                       struct.pack('=III', stream.session, stream.source, 0)), sent)
        self.constraints(stream.session, width, height)
        self.create_buffers(stream)
        return stream

    def state(self):
        self.exporter.write_state()
        return json.loads((Path(self.directory.name) / 'limen-window-export.json').read_text())

    def test_doorbell_layout_matches_the_vmm_contract(self):
        args = EXPORT.transfer_args(5, (1, 2, 30, 40), 7, 3, 0x1_0000_0009)
        self.assertEqual(struct.unpack('=11I', args),
                         (5, 1, 2, 0, 30, 40, 1, 0x4C57494E, 7, 3, 9))
        self.assertEqual(len(args), 44)
        self.assertEqual(EXPORT.DRM_IOCTL_VIRTGPU_TRANSFER_TO_HOST, 0xc02c6447)
        self.assertEqual(EXPORT.DRM_IOCTL_VIRTGPU_WAIT, 0xc0086448)
        self.assertEqual(EXPORT.union([(-5, 10, 20, 5), (100, 150, 500, 500)], 300, 200),
                         (0, 10, 300, 190))
        self.assertEqual(EXPORT.union([], 300, 200), (0, 0, 300, 200))

    def test_two_leased_buffers_ring_damage_and_wait_before_reuse(self):
        stream = self.started()
        sent = self.requests()
        first = [b for b in stream.buffers]
        self.assertEqual(len(first), 2)
        self.assertEqual(stream.layout, (300, 200, XR24, 1280))
        frame = stream.frame
        self.assertEqual([r for r in sent if r[0] in (stream.session, frame)], [
            (stream.session, 0, struct.pack('=I', frame)),
            (frame, 1, struct.pack('=I', first[0]['wl'])),
            (frame, 2, struct.pack('=iiii', 0, 0, 300, 200)),
            (frame, 3, b'')])
        # First ready after allocation is always full.
        self.frame(stream, [(10, 10, 5, 5)])
        self.assertEqual(self.doorbell.rings, [(first[0]['gem'], (0, 0, 300, 200), 7, 1, 1)])
        self.requests()
        self.frame(stream, [(10, 10, 5, 5), (40, 20, 10, 10)])
        self.assertEqual(self.doorbell.rings[-1], (first[1]['gem'], (10, 10, 40, 20), 7, 1, 2))
        # The host still holds buffer 1: buffer 0 fills, then capture pauses.
        self.doorbell.busy.add(first[1]['gem'])
        self.frame(stream, [(0, 0, 1, 1)])
        self.assertEqual(self.doorbell.rings[-1], (first[0]['gem'], (0, 0, 1, 1), 7, 1, 3))
        self.assertIsNone(stream.frame)
        self.assertIsNotNone(self.exporter.retry_at)
        self.doorbell.busy.clear()
        self.requests()
        self.exporter.capture(stream)
        frame = stream.frame
        # Buffer 1 only lacks what went into buffer 0 since it was written.
        self.assertEqual([r for r in self.requests() if r[0] == frame and r[1] == 2],
                         [(frame, 2, struct.pack('=iiii', 0, 0, 1, 1))])
        self.assertEqual(self.state()['streams'], [dict(
            capture_id='capture-a', stream=7, generation=1, width=300, height=200,
            stride=1280, format=XR24, resources=[101, 102], frames=3, drops=0)])

    def test_refresh_rerings_last_frame_with_full_damage(self):
        stream = self.started()
        self.frame(stream, [(0, 0, 3, 3)])
        self.frame(stream, [(1, 1, 2, 2)])
        last = stream.buffers[1]['gem']
        self.exporter.control({'refresh': 'capture-a'})
        self.assertEqual(self.doorbell.rings[-1], (last, (0, 0, 300, 200), 7, 1, 3))
        self.doorbell.busy.add(last)
        self.exporter.control({'refresh': 'capture-a'})
        self.assertEqual(len(self.doorbell.rings), 3)
        self.doorbell.busy.clear()
        self.exporter.refresh_now(stream)
        self.assertEqual(self.doorbell.rings[-1], (last, (0, 0, 300, 200), 7, 1, 4))

    def test_resize_reallocates_with_new_generation_after_pending_frame(self):
        stream = self.started()
        old = [b['gem'] for b in stream.buffers]
        self.frame(stream)
        self.constraints(stream.session, 640, 480)
        self.assertTrue(stream.realloc)
        self.assertEqual(stream.layout[0], 300)
        self.event(stream.frame, 4, struct.pack('=I', 1))  # buffer_constraints
        self.assertEqual(self.doorbell.waited, old)
        self.assertEqual(self.doorbell.closed, old)
        self.assertEqual(stream.generation, 2)
        self.assertEqual(self.state()['streams'], [])  # until the compositor accepts both
        self.create_buffers(stream)
        state = self.state()['streams'][0]
        self.assertEqual((state['generation'], state['width'], state['height'], state['stride']),
                         (2, 640, 480, 2560))
        self.frame(stream, [(5, 5, 5, 5)])
        self.assertEqual(self.doorbell.rings[-1][1:], ((0, 0, 640, 480), 7, 2, 2))
        self.assertEqual(len(self.gbm.live), 2)

    def test_unknown_failure_forces_full_damage_and_close_drops_stream(self):
        stream = self.started()
        self.frame(stream)
        self.event(stream.frame, 4, struct.pack('=I', 0))
        self.assertEqual(stream.drops, 1)
        self.assertTrue(stream.full)
        self.exporter.capture(stream)
        self.frame(stream, [(1, 1, 1, 1)])
        self.assertEqual(self.doorbell.rings[-1][1], (0, 0, 300, 200))
        self.event(HANDLE, 0)
        self.assertNotIn('capture-a', self.exporter.streams)
        self.assertEqual(self.gbm.live, {})
        self.assertEqual(self.state()['streams'], [])
        self.assertIn((HANDLE, 0, b''), self.requests())

    def test_export_waits_for_identifier_and_unexport_releases(self):
        self.exporter.control({'export': 'capture-late', 'stream': 9})
        stream = self.exporter.streams['capture-late']
        self.assertIsNone(stream.session)
        self.event(self.globals['ext_foreign_toplevel_list_v1'], 0, struct.pack('=I', HANDLE + 1))
        self.event(HANDLE + 1, 4, EXPORT.string('capture-late'))
        self.assertIsNotNone(stream.session)
        self.constraints(stream.session, 64, 64)
        self.create_buffers(stream)
        self.exporter.control({'unexport': 'capture-late'})
        self.assertEqual(self.gbm.live, {})
        sent = self.requests()
        self.assertIn((stream.session, 1, b''), sent)
        self.assertIn((stream.source, 0, b''), sent)
        for invalid in [{'export': 'x', 'stream': 0}, {'export': 'y', 'stream': True}]:
            with self.assertRaises(ValueError):
                self.exporter.control(invalid)

    def test_popups_capture_through_the_limen_manager(self):
        self.exporter.control({'export': 'popup:7', 'stream': 11})
        self.assertIsNone(self.exporter.streams['popup:7'].session)  # no v4 manager
        self.exporter.drop(self.exporter.streams['popup:7'])
        self.exporter.dispatch(2, 0, struct.pack('=I', 5) + EXPORT.string('limen_toplevel_capture_manager_v1')
                               + struct.pack('=I', 4))
        manager = self.globals['limen_toplevel_capture_manager_v1']
        self.requests()
        self.exporter.control({'export': 'popup:7', 'stream': 11})
        stream = self.exporter.streams['popup:7']
        sent = self.requests()
        self.assertIn((manager, 4, struct.pack('=II', stream.source, 7)), sent)
        self.assertIn((self.globals['ext_image_copy_capture_manager_v1'], 0,
                       struct.pack('=III', stream.session, stream.source, 0)), sent)
        self.constraints(stream.session, 120, 80)
        self.create_buffers(stream)
        self.assertEqual(self.state()['streams'][0]['capture_id'], 'popup:7')
        self.event(stream.session, 5)  # the popup unmapped
        self.assertNotIn('popup:7', self.exporter.streams)
        for invalid in ['popup:', 'popup:x', 'popup:0', f'popup:{2 ** 32}', 7, '']:
            with self.assertRaises(ValueError):
                self.exporter.control({'export': invalid, 'stream': 12})

    def test_unsupported_formats_and_rejected_buffers_end_the_stream(self):
        self.exporter.control({'export': 'capture-a', 'stream': 7})
        stream = self.exporter.streams['capture-a']
        self.constraints(stream.session, 64, 64, modifiers=(0x0100000000000001,))
        self.assertEqual(stream.buffers, [])
        self.assertEqual(self.state()['streams'], [])
        self.constraints(stream.session, 64, 32)
        self.event(stream.buffers[0]['params'], 1)
        self.assertNotIn('capture-a', self.exporter.streams)
        self.assertEqual(self.gbm.live, {})


class DoorbellTests(unittest.TestCase):
    def test_import_ring_and_lease_ioctls(self):
        calls = []

        def ioctl(fd, request, data):
            calls.append((request, bytes(data)))
            if request == EXPORT.DRM_IOCTL_PRIME_FD_TO_HANDLE:
                data[:] = struct.pack('=IIi', 9, 0, 52)
            elif request == EXPORT.DRM_IOCTL_VIRTGPU_RESOURCE_INFO:
                data[:] = struct.pack('=4I', 9, 77, 4096, 2)
            elif request == EXPORT.DRM_IOCTL_VIRTGPU_WAIT and busy:
                raise OSError(errno.EBUSY, 'busy')

        busy = False
        with patch('os.open', return_value=-1):
            doorbell = EXPORT.Doorbell('/dev/null', ioctl=ioctl)
        self.assertEqual(doorbell.import_fd(52), (9, 77))
        doorbell.ring(9, (0, 0, 8, 8), 3, 1, 5)
        self.assertTrue(doorbell.idle(9))
        busy = True
        self.assertFalse(doorbell.idle(9))
        doorbell.wait(9)
        self.assertEqual([c[0] for c in calls], [
            0xc00c642e, 0xc0106445, 0xc02c6447, 0xc0086448, 0xc0086448, 0xc0086448])
        self.assertEqual(calls[3][1], struct.pack('=II', 9, 1))
        self.assertEqual(calls[5][1], struct.pack('=II', 9, 0))


if __name__ == '__main__':
    unittest.main()
