"""Exercise the actual bridge against a socket compositor; no VM or guest writes."""
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import os
from pathlib import Path
import socket
import struct
import tempfile
import threading
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
LOADER = SourceFileLoader('window_control', str(ROOT / 'guest/runtime/limen-window-control'))
CONTROL = module_from_spec(spec_from_loader(LOADER.name, LOADER))
LOADER.exec_module(CONTROL)


class Compositor:
    """Two identically titled windows. The first deliberately ignores close."""
    def __init__(self, directory):
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(Path(directory) / 'wayland-test'))
        self.server.listen(1)
        self.requests = []
        self.alive = {0xff000001, 0xff000002}
        self.active = 0xff000001
        self.minimized = set()
        self.thread = threading.Thread(target=self.run)
        self.thread.start()

    @staticmethod
    def string(text):
        data = text.encode() + b'\0'
        return struct.pack('=I', len(data)) + data + b'\0' * (-len(data) % 4)

    def event(self, obj, opcode, data=b''):
        self.client.sendall(struct.pack('=II', obj, ((len(data) + 8) << 16) | opcode) + data)

    def exact(self, size):
        data = b''
        while len(data) < size:
            chunk = self.client.recv(size - len(data))
            if not chunk:
                raise EOFError()
            data += chunk
        return data

    def run(self):
        self.client = self.server.accept()[0]
        try:
            while True:
                obj, word = struct.unpack('=II', self.exact(8))
                opcode = word & 65535
                body = self.exact((word >> 16) - 8)
                self.requests.append((obj, opcode, body))
                if obj == 1 and opcode == 1:
                    registry, = struct.unpack('=I', body)
                    for name, interface, version in [(10, 'zwlr_foreign_toplevel_manager_v1', 3), (11, 'wl_seat', 8)]:
                        self.event(registry, 0, struct.pack('=I', name) + self.string(interface) + struct.pack('=I', version))
                elif obj == 2 and opcode == 0:
                    name, = struct.unpack_from('=I', body)
                    handle, = struct.unpack_from('=I', body, len(body) - 4)
                    if name == 10:
                        for window in sorted(self.alive):
                            self.event(handle, 0, struct.pack('=I', window))
                            self.event(window, 0, self.string('Same title'))
                            self.event(window, 1, self.string('game.exe'))
                            self.event(window, 4, struct.pack('=II', 4, 2) if window == self.active else struct.pack('=I', 0))
                            self.event(window, 5)
                elif obj == 1 and opcode == 0:
                    callback, = struct.unpack('=I', body)
                    self.event(callback, 0, struct.pack('=I', 1))
                    self.event(1, 1, struct.pack('=I', callback))
                elif obj in self.alive:
                    if opcode == 4:
                        self.active = obj
                        self.event(obj, 4, struct.pack('=II', 4, 2))
                    elif opcode == 2:
                        self.minimized.add(obj)
                    elif opcode == 3:
                        self.minimized.discard(obj)
                    elif opcode == 5 and obj == 0xff000002:
                        self.alive.remove(obj)
                        self.event(obj, 6)
        except (EOFError, OSError):
            pass
        finally:
            self.client.close()

    def close(self):
        self.thread.join(timeout=2)
        self.server.close()
        assert not self.thread.is_alive()


class WindowControlTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.compositor = Compositor(self.directory.name)
        with patch.dict(os.environ, XDG_RUNTIME_DIR=self.directory.name, WAYLAND_DISPLAY='wayland-test'):
            self.bridge = CONTROL.Bridge()

    def tearDown(self):
        self.bridge.sock.close()
        self.compositor.close()
        self.directory.cleanup()

    def test_switch_away_and_show_desktop_when_close_is_ignored(self):
        windows = self.bridge.request({'action': 'list'})['windows']
        self.assertEqual(len(windows), 2)
        self.assertNotEqual(windows[0]['id'], windows[1]['id'])
        with patch.object(CONTROL, 'resolve_pid', return_value=None):
            self.bridge.request({'action': 'close', 'id': windows[0]['id']})
        self.assertEqual(len(self.bridge.windows), 2)
        self.bridge.request({'action': 'activate', 'id': windows[1]['id']})
        self.assertEqual(self.compositor.active, 0xff000002)
        self.bridge.request({'action': 'show-desktop'})
        self.assertEqual(self.compositor.minimized, {0xff000001, 0xff000002})
        with self.assertRaisesRegex(ValueError, 'five seconds'):
            self.bridge.request({'action': 'terminate', 'id': windows[0]['id']})

    def test_closed_and_previous_session_handles_are_rejected(self):
        windows = self.bridge.request({'action': 'list'})['windows']
        with patch.object(CONTROL, 'resolve_pid', return_value=None):
            self.bridge.request({'action': 'close', 'id': windows[1]['id']})
        self.assertEqual(len(self.bridge.windows), 1)
        for identifier in (windows[1]['id'], 'old-session:4278190081'):
            with self.assertRaisesRegex(ValueError, 'has closed'):
                self.bridge.request({'action': 'activate', 'id': identifier})

    def test_termination_needs_timeout_and_unchanged_process_identity(self):
        window = self.bridge.request({'action': 'list'})['windows'][0]
        self.bridge.windows[0xff000002]['title'] = 'Different window'
        target = {'pid': 42, 'start': '123', 'xid': '0x100001'}
        with patch.object(CONTROL, 'resolve_pid', return_value=target):
            self.bridge.request({'action': 'close', 'id': window['id']})
            with self.assertRaisesRegex(ValueError, 'five seconds'):
                self.bridge.request({'action': 'terminate', 'id': window['id']})
        handle = next(iter(self.bridge.closing))
        self.bridge.closing[handle] = (CONTROL.time.monotonic() - 6, target)
        with patch.object(CONTROL, 'resolve_pid', return_value={**target, 'start': '456'}):
            with self.assertRaisesRegex(ValueError, 'process changed'):
                self.bridge.request({'action': 'terminate', 'id': window['id']})

    def test_xlib_timeout_cannot_block_compositor_management(self):
        with patch.object(CONTROL.subprocess, 'run', side_effect=CONTROL.subprocess.TimeoutExpired('XRes', 1)):
            self.assertIsNone(CONTROL.resolve_pid('title', 'app'))
        self.assertEqual(len(self.bridge.request({'action': 'list'})['windows']), 2)

    def test_duplicate_foreign_titles_do_not_offer_a_process_signal(self):
        window = self.bridge.request({'action': 'list'})['windows'][0]
        with patch.object(CONTROL, 'resolve_pid') as resolver:
            self.bridge.request({'action': 'close', 'id': window['id']})
            resolver.assert_not_called()
        report = self.bridge.request({'action': 'list'})
        self.assertFalse(any(w['can_terminate'] for w in report['windows']))

    def test_confirmed_termination_signals_only_the_pinned_process(self):
        window = self.bridge.request({'action': 'list'})['windows'][0]
        self.bridge.windows[0xff000002]['title'] = 'Different window'
        target = {'pid': 42, 'start': '123', 'xid': '0x100001'}
        with patch.object(CONTROL, 'resolve_pid', return_value=target):
            self.bridge.request({'action': 'close', 'id': window['id']})
            handle = next(iter(self.bridge.closing))
            self.bridge.closing[handle] = (CONTROL.time.monotonic() - 6, target)
            fields = ['S'] + ['0'] * 18 + ['123']
            with patch.object(CONTROL.os, 'pidfd_open', return_value=91, create=True) as opened, \
                 patch.object(CONTROL.signal, 'pidfd_send_signal', create=True) as sent, \
                 patch.object(CONTROL.os, 'close') as closed, \
                 patch.object(CONTROL.Path, 'read_text', return_value='42 (game) ' + ' '.join(fields)):
                self.bridge.request({'action': 'terminate', 'id': window['id']})
                opened.assert_called_once_with(42)
                sent.assert_called_once_with(91, CONTROL.signal.SIGKILL)
                closed.assert_called_once_with(91)

    def test_x11_class_matching_preserves_dots_in_wine_names(self):
        listing = '0x05200001 0 7 warframe.x64.exe.Warframe.x64.exe limen Warframe\n'
        fields = ['S'] + ['0'] * 18 + ['123']
        with patch.object(CONTROL.subprocess, 'run', return_value=CONTROL.subprocess.CompletedProcess([], 0, listing)), \
             patch.object(CONTROL, 'xres_pid', return_value=42) as xres, \
             patch.object(CONTROL.Path, 'stat', return_value=type('Stat', (), {'st_uid': os.getuid()})()), \
             patch.object(CONTROL.Path, 'read_text', return_value='42 (game) ' + ' '.join(fields)):
            result = CONTROL.x11_pid('Warframe', 'Warframe.x64.exe')
        self.assertEqual(result, {'pid': 42, 'start': '123', 'xid': '0x05200001'})
        xres.assert_called_once_with(0x05200001)


if __name__ == '__main__':
    unittest.main()
