"""Exercise the actual bridge against a socket compositor; no VM or guest writes."""

try:
    from tools.guest_test_env import protect_guest_tests
except ModuleNotFoundError:
    import sys as _test_sys
    from pathlib import Path as _TestPath
    _test_sys.path.insert(0, str(_TestPath(__file__).resolve().parents[1]))
    from guest_test_env import protect_guest_tests

protect_guest_tests()

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import contextlib
import io
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
LOADER = SourceFileLoader('window_control', str(ROOT / 'guest/runtime/limen-window-control'))
CONTROL = module_from_spec(spec_from_loader(LOADER.name, LOADER))
LOADER.exec_module(CONTROL)


class Compositor:
    """Two identically titled windows. The first deliberately ignores close."""
    def __init__(self, directory, metadata=False, capture=False, capture_version=1):
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(Path(directory) / 'wayland-test'))
        self.server.listen(1)
        self.requests = []
        self.alive = {0xff000001, 0xff000002}
        self.active = 0xff000001
        self.minimized = set()
        self.metadata_enabled = metadata
        self.metadata = {}
        self.metadata_manager = None
        self.capture_enabled = capture
        self.capture_manager = None
        self.capture_version = capture_version
        self.capture_bound = 0
        self.moves = []
        self.resizes = []
        self.repaints = 0
        self.stall_next_sync = False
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
                    if self.metadata_enabled:
                        self.event(registry, 0, struct.pack('=I', 12) + self.string('limen_toplevel_process_manager_v1') + struct.pack('=I', 1))
                    if self.capture_enabled:
                        self.event(registry, 0, struct.pack('=I', 13) + self.string('limen_toplevel_capture_manager_v1') + struct.pack('=I', self.capture_version))
                elif obj == 2 and opcode == 0:
                    name, = struct.unpack_from('=I', body)
                    handle, = struct.unpack_from('=I', body, len(body) - 4)
                    if name == 12:
                        self.metadata_manager = handle
                    if name == 13:
                        self.capture_manager = handle
                        self.capture_bound, = struct.unpack_from('=I', body, len(body) - 8)
                        if self.capture_bound >= 4:
                            # A menu of 0xff000002 and a tooltip with no parent.
                            self.event(handle, 2, struct.pack('=I', 7) + self.string('capture-ff000002')
                                       + struct.pack('=iiii', 40, 30, 100, 60))
                            self.event(handle, 2, struct.pack('=I', 8) + self.string('')
                                       + struct.pack('=iiii', 0, 0, 10, 10))
                    if name == 10:
                        for window in sorted(self.alive):
                            self.event(handle, 0, struct.pack('=I', window))
                            self.event(window, 0, self.string('Same title'))
                            self.event(window, 1, self.string('game.exe'))
                            self.event(window, 4, struct.pack('=II', 4, 2) if window == self.active else struct.pack('=I', 0))
                            self.event(window, 5)
                        if self.capture_enabled and len(self.alive) == 2:
                            self.event(0xff000001, 7, struct.pack('=I', 0xff000002))
                            self.event(0xff000001, 5)
                elif obj == self.metadata_manager and opcode == 0:
                    handle, = struct.unpack('=I', body)
                    pid, xid = self.metadata.get(handle, (0, 0))
                    self.event(obj, 0, struct.pack('=III', handle, pid, xid))
                elif obj == self.capture_manager and opcode == 0:
                    handle, = struct.unpack('=I', body)
                    self.event(obj, 0, struct.pack('=I', handle) + self.string(f'capture-{handle:x}'))
                    if self.capture_bound >= 2:
                        self.event(obj, 1, struct.pack('=Iiiii', handle, handle & 0xff, -4, 300, 200))
                elif obj == self.capture_manager and opcode == 2:
                    self.moves.append(struct.unpack('=Iii', body))
                elif obj == self.capture_manager and opcode == 3:
                    self.resizes.append(struct.unpack('=Iii', body))
                elif obj == self.capture_manager and opcode == 5:
                    self.repaints += 1
                elif obj == 1 and opcode == 0:
                    callback, = struct.unpack('=I', body)
                    if self.stall_next_sync:
                        # A timeout after a partial header cannot be recovered
                        # by just catching the exception and reading again.
                        self.client.sendall(struct.pack('=I', callback))
                        time.sleep(1)
                        self.client.sendall(struct.pack('=II', 12 << 16, 1))
                        self.stall_next_sync = False
                        continue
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


class AppChooserTests(unittest.TestCase):
    def test_link_chooser_requires_current_identity_and_only_passes_that_identity(self):
        catalogue = unittest.mock.Mock()
        chooser = CONTROL.AppChooser(catalogue)
        identity = 'discovery-' + 'd' * 64
        child = unittest.mock.Mock(returncode=0)
        child.poll.return_value = None
        request = dict(action='link-app', discovery_id=identity, request_id=43)
        with patch.object(CONTROL.os, 'getuid', return_value=1000), \
             patch.object(CONTROL.subprocess, 'Popen', return_value=child) as spawn:
            catalogue.can_link.return_value = False
            with self.assertRaisesRegex(ValueError, 'Restart Limen'):
                chooser.choose(request)
            spawn.assert_not_called()
            catalogue.can_link.return_value = True
            for bad in [None, '../prefix', 'exe-' + 'e' * 64]:
                with self.assertRaises(ValueError):
                    chooser.choose(dict(request, discovery_id=bad))
            chooser.choose(request)
            self.assertEqual(spawn.call_args.args[0],
                [sys.executable, '-I', str(chooser.helper), '--link-app', identity])
            with self.assertRaisesRegex(ValueError, 'reused'):
                chooser.choose(dict(action='add-app', request_id=43))
            chooser.output.write(CONTROL.json.dumps(dict(title_id='exe-' + 'e' * 64, cancelled=False)).encode())
            child.poll.return_value = 0
            chooser.poll()
            self.assertEqual(chooser.result['message'], 'App linked. Refreshing the Library…')
            self.assertFalse(chooser.result['error'])
            catalogue.can_link.return_value = False
            chooser.choose(request)  # The same completed handoff is idempotent.
            self.assertEqual(spawn.call_count, 1)

    def test_chooser_only_runs_the_chooser_and_accepts_a_bounded_identity_reply(self):
        catalogue = unittest.mock.Mock()
        chooser = CONTROL.AppChooser(catalogue)
        child = unittest.mock.Mock(returncode=0)
        child.poll.return_value = None
        with patch.object(CONTROL.os, 'getuid', return_value=1000), \
             patch.object(CONTROL.subprocess, 'Popen', return_value=child) as spawn:
            chooser.choose(dict(request_id=41))
            self.assertEqual(spawn.call_args.args[0],
                             [sys.executable, '-I', str(chooser.helper)])
            chooser.choose(dict(request_id=41))
            self.assertEqual(spawn.call_count, 1)
            with self.assertRaisesRegex(ValueError, 'Finish choosing'):
                chooser.choose(dict(request_id=42))
            title_id = 'exe-' + 'a' * 64
            chooser.output.write(CONTROL.json.dumps(dict(title_id=title_id, cancelled=False)).encode())
            child.poll.return_value = 0
            chooser.poll()
            self.assertEqual(chooser.result['title_id'], title_id)
            self.assertFalse(chooser.result['error'])
            self.assertIsNone(chooser.child)
            catalogue.refresh.assert_called_once()
            chooser.choose(dict(request_id=41))
            self.assertEqual(spawn.call_count, 1)

    def test_cancel_failure_and_malformed_replies_do_not_add_an_app(self):
        for raw, status, error in [
            (b'{"title_id":null,"cancelled":true}', 0, False),
            (b'[]', 0, True), (b'x' * 4097, 0, True),
            (b'{"title_id":"exe-../../bad","cancelled":false}', 0, True),
            (b'', 1, True),
        ]:
            with self.subTest(raw=raw[:40], status=status):
                catalogue = unittest.mock.Mock()
                chooser = CONTROL.AppChooser(catalogue)
                child = unittest.mock.Mock(returncode=status)
                child.poll.return_value = None
                with patch.object(CONTROL.os, 'getuid', return_value=1000), \
                     patch.object(CONTROL.subprocess, 'Popen', return_value=child):
                    chooser.choose(dict(request_id=1))
                    chooser.output.write(raw)
                    child.poll.return_value = status
                    chooser.poll()
                self.assertEqual(chooser.result['error'], error)
                self.assertIsNone(chooser.result['title_id'])
                catalogue.refresh.assert_not_called()

    def test_inventory_and_chooser_survive_a_missing_compositor(self):
        with tempfile.TemporaryDirectory() as directory:
            service = CONTROL.WindowService(home=Path(directory))
            catalogue = unittest.mock.Mock()
            app = dict(title_id='exe-' + 'b' * 64, display_name='App',
                       installation_state='missing', sources=['windows-installer'])
            unresolved = dict(discovery_id='discovery-' + 'c' * 64,
                              display_name='Installed app', sources=['ea'])
            catalogue.snapshot.return_value = dict(ready=True, apps=[app],
                unresolved_apps=[unresolved], unresolved=1, errors=0)
            service.catalogue = catalogue
            service.chooser.catalogue = catalogue
            with patch.object(CONTROL.os, 'getuid', return_value=1000), \
                 patch.object(CONTROL, 'Bridge', side_effect=OSError('missing')), \
                 patch('sys.stderr'):
                report = service.request(dict(action='refresh-library'))
            self.assertTrue(report['error'])
            self.assertTrue(report['app_add_supported'])
            self.assertTrue(report['app_link_supported'])
            self.assertFalse(report['app_launch_supported'])
            self.assertEqual(report['apps'], [app])
            self.assertEqual(report['unresolved_apps'], [unresolved])
            catalogue.refresh.assert_called_once()
            catalogue.poll.assert_called_once()


class RunningSteamGameTests(unittest.TestCase):
    def test_repeat_launch_restores_minimized_game_without_another_uri(self):
        bridge = unittest.mock.Mock()
        bridge.windows = {17: dict(id='epoch:17', app_id='steam_app_2231770',
                                  active=False, minimized=True)}
        launcher = CONTROL.SteamLauncher()
        with patch.object(CONTROL.os, 'getuid', return_value=1000), \
             patch.object(CONTROL.subprocess, 'Popen') as spawn:
            launcher.launch(dict(app_id=2231770, request_id=1), bridge)
        bridge.request.assert_called_once_with(dict(action='activate', id='epoch:17'))
        spawn.assert_not_called()
        self.assertFalse(launcher.result['error'])
        self.assertEqual(launcher.result['app_id'], 2231770)

    def test_running_window_cannot_bypass_launch_validation(self):
        bridge = unittest.mock.Mock()
        bridge.windows = {17: dict(id='epoch:17', app_id='steam_app_2231770')}
        with patch.object(CONTROL.os, 'getuid', return_value=1000):
            for app_id, request_id in [(True, 1), (2231770, 0), (2231770, True)]:
                with self.assertRaises(ValueError):
                    CONTROL.SteamLauncher().launch(dict(app_id=app_id, request_id=request_id), bridge)
        bridge.request.assert_not_called()


class WindowControlTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.compositor = Compositor(self.directory.name, getattr(self, 'metadata_enabled', False))
        with patch.dict(os.environ, XDG_RUNTIME_DIR=self.directory.name, WAYLAND_DISPLAY='wayland-test'):
            self.bridge = CONTROL.Bridge()

    def tearDown(self):
        self.bridge.sock.close()
        self.compositor.close()
        self.directory.cleanup()

    def test_app_window_activation_acknowledges_the_exact_window_and_serial(self):
        home = Path(self.directory.name) / 'home'
        with patch.dict(os.environ, LIMEN_APP_WINDOWS=''):
            off = CONTROL.WindowService(home=home)
        with patch.dict(os.environ, LIMEN_APP_WINDOWS='always'):
            service = CONTROL.WindowService(home=home)
        service.bridge = self.bridge
        report = service.request({'action': 'list'})
        self.assertTrue(report['app_window_controls']['activation_supported'])
        first, second = report['windows']
        self.assertEqual(first['title'], second['title'])
        request = dict(action='app-window-activate', version=1, id=second['id'], request_id=7)
        with self.assertRaisesRegex(ValueError, 'controls are off'):
            off.request(request)
        for invalid in [dict(version=2), dict(request_id=True), dict(request_id=0),
                        dict(id='stale:2')]:
            with self.assertRaises(ValueError):
                service.request(dict(request, **invalid))
        report = service.request(request)
        self.assertEqual(report['app_window_activation'],
                         dict(request_id=7, id=second['id'], active=True))
        self.assertNotIn('app_window_activation', service.request({'action': 'list'}))

    def test_app_window_operations_validate_version_and_target_exact_handles(self):
        home = Path(self.directory.name) / 'home'
        with patch.dict(os.environ, LIMEN_APP_WINDOWS=''):
            service = CONTROL.WindowService(home=home)
        service.bridge = self.bridge
        request = dict(action='app-window-operation', version=1, operation='maximize')
        self.assertNotIn('app_window_controls', service.request({'action': 'list'}))
        with self.assertRaisesRegex(ValueError, 'controls are off'):
            service.request(request)
        with patch.dict(os.environ, LIMEN_APP_WINDOWS='drag-out'):
            service = CONTROL.WindowService(home=home)
        service.bridge = self.bridge
        report = service.request({'action': 'list'})
        self.assertEqual(report['app_window_controls']['version'], 1)
        first, second = report['windows']
        self.assertEqual(first['title'], second['title'])
        request['id'] = second['id']
        for invalid in [dict(version=True), dict(version=2), dict(operation=[]),
                        dict(operation='close'), dict(id='old-session:2')]:
            with self.assertRaises(ValueError):
                service.request(dict(request, **invalid))
        for operation, opcode in [('maximize', 0), ('unmaximize', 1),
                                  ('minimize', 2), ('unminimize', 3)]:
            service.request(dict(request, operation=operation))
            self.assertIn((0xff000002, opcode, b''), self.compositor.requests)
            self.assertNotIn((0xff000001, opcode, b''), self.compositor.requests)

    def test_background_pacing_capability_and_datagrams(self):
        service = CONTROL.WindowService(home=Path(self.directory.name) / 'home')
        service.bridge = self.bridge
        action = 'set-background-frame-rate'
        with patch.dict(os.environ, XDG_RUNTIME_DIR=self.directory.name):
            self.assertNotIn('background_frame_rate_supported', service.request({'action': 'list'}))
            with self.assertRaisesRegex(ValueError, 'unavailable'):
                service.request({'action': action, 'rate': 10})
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as compositor:
                compositor.bind(str(Path(self.directory.name) / 'limen-pacing.sock'))
                compositor.settimeout(1)
                for rate in (10, 0):
                    reply = service.request({'action': action, 'rate': rate})
                    self.assertTrue(reply['background_frame_rate_supported'])
                    self.assertEqual(compositor.recv(2), bytes([rate]))
                for rate in (-1, 31, True, '10'):
                    with self.assertRaisesRegex(ValueError, 'Invalid'):
                        service.request({'action': action, 'rate': rate})

    def test_fullscreen_ownership_survives_focus_loss_and_clears_on_minimize_or_close(self):
        service = CONTROL.WindowService(home=Path(self.directory.name) / 'home')
        service.bridge = self.bridge
        handle = 0xff000001
        for states, owned in [([2, 3], True), ([3], True), ([1, 3], False), ([], False)]:
            data = struct.pack('=I', len(states) * 4) + b''.join(struct.pack('=I', s) for s in states)
            self.bridge.dispatch(handle, 4, data)
            self.assertEqual(service.request({'action': 'list'})['display_mode_owned'], owned)
        self.bridge.dispatch(handle, 4, struct.pack('=II', 4, 3))
        self.assertTrue(service.request({'action': 'list'})['display_mode_owned'])
        self.bridge.dispatch(handle, 6, b'')
        self.assertFalse(service.request({'action': 'list'})['display_mode_owned'])

    def test_screen_sized_borderless_game_is_made_fullscreen_once(self):
        handle = 0xff000001
        self.bridge.windows[handle]['app_id'] = 'steam_app_974630'
        self.bridge.windows[0xff000002]['app_id'] = 'steam'
        checked = []
        def fills(xid, title, app_id):
            checked.append(app_id)
            return app_id == 'steam_app_974630'
        with patch.dict(os.environ, DISPLAY=':0'), patch.object(CONTROL, 'game_needs_fullscreen', side_effect=fills):
            self.bridge.request({'action': 'list'})
            self.bridge.request({'action': 'list'})
        self.assertEqual(checked, ['steam_app_974630'])
        self.assertIn((handle, 8, struct.pack('=I', 0)), self.compositor.requests)
        self.assertEqual(sum(1 for r in self.compositor.requests if r[:2] == (handle, 8)), 1)

    def test_windowed_or_unknown_game_window_is_left_alone_after_retries(self):
        handle = 0xff000001
        self.bridge.windows[handle]['app_id'] = 'game.exe'
        self.bridge.windows[0xff000002]['app_id'] = 'steamwebhelper'
        with patch.dict(os.environ, DISPLAY=':0'), patch.object(CONTROL, 'game_needs_fullscreen', return_value=False) as fills:
            for _ in range(8):
                self.bridge.request({'action': 'list'})
        self.assertEqual(fills.call_count, CONTROL.Bridge.FULLSCREEN_ATTEMPTS)
        self.assertFalse(any(r[:2] == (handle, 8) for r in self.compositor.requests))

    def test_game_window_is_rechecked_slowly_and_caught_after_a_late_resize(self):
        handle = 0xff000001
        self.bridge.windows[handle]['app_id'] = 'TmForever.exe'
        self.bridge.windows[0xff000002]['app_id'] = 'steam'
        attempts, recheck = CONTROL.Bridge.FULLSCREEN_ATTEMPTS, CONTROL.Bridge.FULLSCREEN_RECHECK
        with patch.dict(os.environ, DISPLAY=':0'), \
             patch.object(CONTROL, 'game_needs_fullscreen', return_value=False) as fits:
            for _ in range(attempts + 3 * recheck):
                self.bridge.request({'action': 'list'})
        self.assertEqual(fits.call_count, attempts + 3)
        # The game applies its saved 1280x720 resolution later: the next
        # slow recheck makes it fullscreen, exactly once.
        with patch.dict(os.environ, DISPLAY=':0'), \
             patch.object(CONTROL, 'game_needs_fullscreen', return_value=True) as grows:
            for _ in range(3 * recheck):
                self.bridge.request({'action': 'list'})
        self.assertEqual(grows.call_count, 1)
        self.assertEqual(sum(1 for r in self.compositor.requests if r[:2] == (handle, 8)), 1)

    def test_maximized_or_once_fullscreen_game_window_is_never_forced(self):
        handle = 0xff000001
        self.bridge.windows[handle]['app_id'] = 'steam_app_418370'
        self.bridge.windows[0xff000002]['app_id'] = 'game.exe'
        self.bridge.dispatch(handle, 4, struct.pack('=II', 4, 0))        # maximized
        self.bridge.dispatch(0xff000002, 4, struct.pack('=II', 4, 3))    # fullscreen
        with patch.dict(os.environ, DISPLAY=':0'), \
             patch.object(CONTROL, 'game_needs_fullscreen', return_value=True) as checks:
            self.bridge.request({'action': 'list'})
            # The player leaves fullscreen and unmaximizes: the windowed
            # choice stays; only the never-fullscreen window is checked.
            self.bridge.dispatch(0xff000002, 4, struct.pack('=I', 0))
            self.bridge.dispatch(handle, 4, struct.pack('=I', 0))
            self.bridge.request({'action': 'list'})
        self.bridge.roundtrip()
        self.assertEqual(checks.call_count, 1)
        self.assertEqual([r[0] for r in self.compositor.requests if r[1] == 8], [handle])

    def test_no_display_or_old_compositor_skips_fullscreen_checks(self):
        with patch.object(CONTROL, 'game_needs_fullscreen') as fills:
            with patch.dict(os.environ, {}, clear=False):
                os.environ.pop('DISPLAY', None)
                self.bridge.request({'action': 'list'})
            self.bridge.manager_version = 1
            with patch.dict(os.environ, DISPLAY=':0'):
                self.bridge.request({'action': 'list'})
        fills.assert_not_called()

    def test_fullscreen_beyond_ui_list_still_owns_the_display(self):
        service = CONTROL.WindowService(home=Path(self.directory.name) / 'home')
        service.bridge = self.bridge
        for handle in range(129):
            self.bridge.windows[handle] = dict(id=str(handle), title='', app_id='',
                active=False, fullscreen=handle == 128, minimized=False, can_terminate=False)
        report = service.request({'action': 'list'})
        self.assertEqual(len(report['windows']), 128)
        self.assertTrue(report['display_mode_owned'])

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

    def test_overview_requires_explicitly_installed_capture_lane(self):
        with patch.object(CONTROL.Path, 'is_file', return_value=False), \
                patch.object(CONTROL.subprocess, 'Popen') as spawn:
            with self.assertRaisesRegex(ValueError, 'previews aren’t available'):
                self.bridge.request({'action': 'overview'})
            spawn.assert_not_called()

    def test_partial_wayland_timeout_reports_error_and_reconnects_with_new_ids(self):
        service = CONTROL.WindowService(home=Path(self.directory.name) / 'home')
        service.bridge = self.bridge
        old = service.request({'action': 'list'})['windows'][0]['id']
        self.compositor.stall_next_sync = True
        with patch('sys.stderr') as log:
            response = service.request({'action': 'activate', 'id': old})
        self.assertTrue(response['error'])
        self.assertIn('Refresh to reconnect', response['message'])
        self.assertIsNone(service.bridge)
        self.assertTrue(log.write.called)
        # A replacement compositor deliberately reuses every protocol handle.
        with tempfile.TemporaryDirectory() as directory:
            replacement = Compositor(directory)
            try:
                with patch.dict(os.environ, XDG_RUNTIME_DIR=directory, WAYLAND_DISPLAY='wayland-test'):
                    new = service.request({'action': 'list'})['windows'][0]['id']
                self.assertNotEqual(old, new)
                with self.assertRaisesRegex(ValueError, 'has closed'):
                    service.request({'action': 'activate', 'id': old})
                service.request({'action': 'show-desktop'})
                self.assertEqual(replacement.minimized, replacement.alive)
                self.assertEqual(service.bridge.closing, {})
            finally:
                if service.bridge is not None:
                    service.bridge.sock.close()
                replacement.close()

    def test_missing_compositor_does_not_disable_future_requests(self):
        service = CONTROL.WindowService(home=Path(self.directory.name) / 'home')
        with tempfile.TemporaryDirectory() as directory, \
             patch.dict(os.environ, XDG_RUNTIME_DIR=directory, WAYLAND_DISPLAY='missing'), \
             patch('sys.stderr'):
            self.assertTrue(service.request({'action': 'list'})['error'])
        service.bridge = self.bridge
        self.assertEqual(len(service.request({'action': 'list'})['windows']), 2)

    def test_server_survives_a_client_read_timeout_and_disconnected_reply(self):
        with tempfile.TemporaryDirectory() as directory:
            compositor = Compositor(directory)
            env = {**os.environ, 'HOME': directory, 'XDG_RUNTIME_DIR': directory, 'WAYLAND_DISPLAY': 'wayland-test'}
            child = subprocess.Popen([sys.executable, LOADER.path], env=env,
                                     stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            try:
                endpoint = str(Path(directory) / 'limen-windows.sock')
                deadline = time.monotonic() + 5
                while not Path(endpoint).exists():
                    self.assertIsNone(child.poll())
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(.01)
                with socket.socket(socket.AF_UNIX) as client:
                    client.connect(endpoint)
                    client.sendall(b'{')
                    # The helper must close this incomplete request on timeout.
                    client.settimeout(3)
                    self.assertEqual(client.recv(1), b'')
                with socket.socket(socket.AF_UNIX) as client:
                    client.connect(endpoint)
                    client.sendall(b'{"action":"list"}\n')
                    client.shutdown(socket.SHUT_RDWR)
                with socket.socket(socket.AF_UNIX) as client:
                    client.settimeout(3)
                    client.connect(endpoint)
                    client.sendall(b'{"action":"list"}\n')
                    import json
                    self.assertEqual(len(json.loads(client.makefile('rb').readline())['windows']), 2)
                self.assertIsNone(child.poll())
            finally:
                child.terminate()
                _, log = child.communicate(timeout=5)
                compositor.close()
            self.assertIn(b'client read failed', log)
            self.assertIn(b'client reply failed', log)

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
            with self.assertRaisesRegex(ValueError, 'app changed'):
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

    def test_borderless_fullscreen_intent_from_hints(self):
        borderless, decorated = [2, 0, 0, 0, 0], [2, 0, 1, 0, 0]
        fixed = lambda w, h: [48, 0, 0, w, h, w, h, w, h]
        screen = (1280, 720)
        cases = [
            (fixed(1280, 720), borderless, (1280, 720), True),     # borderless fullscreen (SotTR)
            (None, borderless, (1280, 720), True),                 # resizable, screen-sized
            (fixed(1920, 1080), borderless, (1920, 1080), True),   # render size above the output
            (fixed(800, 600), borderless, (800, 600), False),      # small borderless window
            (fixed(1280, 720), decorated, (1280, 720), False),     # decorated: needs_fullscreen's case
            (fixed(1280, 720), None, (1280, 720), False),          # no Motif hints
            ([0, 0, 0, 0, 0, 0, 0, 0, 0], borderless, (1920, 1080), False),  # large but resizable
            (fixed(1920, 600), borderless, (1920, 600), False),    # wider, not taller
        ]
        for hints, motif, size, expected in cases:
            self.assertEqual(CONTROL.covers_screen(hints, motif, size, screen), expected, (hints, motif, size))

    def test_game_window_that_cannot_fit_the_work_area_needs_fullscreen(self):
        borderless, decorated, wine = [2, 0, 0, 0, 0], [2, 0, 1, 0, 0], [3, 0x24, 0x3a, 0, 0]
        fixed = lambda w, h: [48, 0, 0, w, h, w, h, w, h]
        resizable = [0] * 9
        screen, workarea = (1280, 720), [0, 24, 1280, 658]  # 24 px bar, 38 px dock
        cases = [
            # Decorated game windows (labwc adds a 27-row titlebar inside the work area).
            (fixed(1280, 720), decorated, (1280, 720), False, True),   # TrackMania windowed 1280x720
            (resizable, wine, (1280, 720), False, True),               # Wine WS_OVERLAPPEDWINDOW
            (None, None, (1280, 720), False, True),                    # no Motif hints: decorated
            (fixed(1024, 768), decorated, (1024, 768), False, True),   # taller than the screen
            (fixed(1280, 640), decorated, (1280, 640), False, True),   # fits the screen, not the work area
            (fixed(1920, 1080), decorated, (1920, 1080), False, True),  # above the output size
            (fixed(1280, 631), decorated, (1280, 631), False, False),  # largest that fits: keeps its titlebar
            (fixed(800, 600), decorated, (800, 600), False, False),    # ordinary windowed play
            (fixed(1280, 720), decorated, (1280, 720), True, False),   # a dialog (WM_TRANSIENT_FOR)
            # Undecorated windows: the borderless rule plus the same fit test.
            (fixed(1280, 720), borderless, (1280, 720), False, True),
            (resizable, borderless, (1280, 700), False, True),         # under the bar, rows behind the dock
            (resizable, borderless, (1920, 1080), False, True),        # large resizable borderless
            (fixed(1280, 658), borderless, (1280, 658), False, False),  # exactly the work area
            (fixed(800, 600), borderless, (800, 600), False, False),   # splash or launcher
            (fixed(1280, 720), borderless, (1280, 720), True, False),  # transient popup
        ]
        for hints, motif, size, transient, expected in cases:
            self.assertEqual(CONTROL.needs_fullscreen(hints, motif, size, screen, workarea, transient),
                             expected, (hints, motif, size, transient))
        # Without _NET_WORKAREA the screen is the limit; decorations still count.
        self.assertTrue(CONTROL.needs_fullscreen(None, decorated, (1280, 700), screen))
        self.assertFalse(CONTROL.needs_fullscreen(None, decorated, (1280, 690), screen))
        # A larger guest output (the Mac window grew) lets the same window fit.
        self.assertFalse(CONTROL.needs_fullscreen(None, decorated, (1280, 720), (1920, 1080),
                                                  [0, 24, 1920, 1018]))

    def test_game_windows_are_proton_and_wine_programs_only(self):
        for app_id in ('steam_app_480', 'steam_proton', 'TmForever.exe', 'heaven.EXE'):
            self.assertTrue(CONTROL.is_game_window(app_id), app_id)
        for app_id in ('steam', 'steamwebhelper', 'steam_protontricks', 'chromium', 'sfwbar', ''):
            self.assertFalse(CONTROL.is_game_window(app_id), app_id)

    def test_x11_class_matching_preserves_dots_in_wine_names(self):
        listing = [(0x05200001, 'Warframe', ('warframe.x64.exe', 'Warframe.x64.exe'))]
        fields = ['S'] + ['0'] * 18 + ['123']
        with patch.object(CONTROL, 'x11_windows', return_value=listing), \
             patch.object(CONTROL, 'xres_pid', return_value=42) as xres, \
             patch.object(CONTROL.Path, 'stat', return_value=type('Stat', (), {'st_uid': os.getuid()})()), \
             patch.object(CONTROL.Path, 'read_text', return_value='42 (game) ' + ' '.join(fields)):
            result = CONTROL.x11_pid('Warframe', 'Warframe.x64.exe')
        self.assertEqual(result, {'pid': 42, 'start': '123', 'xid': '0x05200001'})
        xres.assert_called_once_with(0x05200001)

    def test_x11_lookup_refuses_duplicates_and_partial_class_matches(self):
        one = (0x100001, 'Game', ('game', 'Game'))
        for listing in ([one, (0x200001, 'Game', ('game', 'Game'))],
                        [(0x100001, 'Game', ('other', 'prefix.Game'))]):
            with patch.object(CONTROL, 'x11_windows', return_value=listing), \
                 patch.object(CONTROL, 'xres_pid') as xres:
                self.assertIsNone(CONTROL.x11_pid('Game', 'Game'))
                xres.assert_not_called()


class AppWindowCaptureTests(unittest.TestCase):
    def test_capture_metadata_uses_exact_handle_and_retires_on_close(self):
        with tempfile.TemporaryDirectory() as directory, patch.dict(
                os.environ, XDG_RUNTIME_DIR=directory, WAYLAND_DISPLAY='wayland-test',
                LIMEN_APP_WINDOWS='always'):
            compositor = Compositor(directory, capture=True)
            service = CONTROL.WindowService(home=Path(directory) / 'home')
            try:
                report = service.request({'action': 'list'})
                first, second = report['windows']
                self.assertEqual(first['title'], second['title'])
                self.assertEqual(first['app_id'], second['app_id'])
                states = report['app_window_controls']['windows']
                self.assertEqual({w['id']: w['capture_id'] for w in states},
                                 {first['id']: 'capture-ff000001', second['id']: 'capture-ff000002'})
                self.assertEqual({w['id']: w['parent_id'] for w in states},
                                 {first['id']: second['id'], second['id']: None})
                report = service.request({'action': 'close', 'id': second['id']})
                self.assertEqual([w['id'] for w in report['app_window_controls']['windows']],
                                 [first['id']])
                self.assertIsNone(report['app_window_controls']['windows'][0]['parent_id'])
                self.assertNotIn('capture-ff000002', service.bridge.app_window_capture_ids.values())
            finally:
                if service.bridge is not None:
                    service.bridge.sock.close()
                compositor.close()


class AppWindowStreamTests(unittest.TestCase):
    class Exports(CONTROL.ExportManager):
        def __init__(self, always):
            super().__init__(always)
            self.sent = []

        def ensure(self):
            return True

        def alive(self):
            return True

        def send(self, message):
            self.sent.append(message)
            return True

    def run_service(self, mode, capture_version, body):
        with tempfile.TemporaryDirectory() as directory, patch.dict(
                os.environ, XDG_RUNTIME_DIR=directory, WAYLAND_DISPLAY='wayland-test',
                LIMEN_APP_WINDOWS=mode):
            compositor = Compositor(directory, capture=True, capture_version=capture_version)
            service = CONTROL.WindowService(home=Path(directory) / 'home')
            if service.exports is not None:
                service.exports = self.Exports(mode == 'always')
            if service.stranded is not None:
                service.stranded = CONTROL.StrandedWindows(probe=lambda remap=0: [])
            try:
                body(service, compositor, Path(directory))
            finally:
                if service.bridge is not None:
                    service.bridge.sock.close()
                compositor.close()

    def test_always_exports_parents_reports_streams_and_follows_requests(self):
        def body(service, compositor, directory):
            report = service.request({'action': 'list'})
            exports = service.exports
            self.assertEqual(compositor.capture_bound, 2)
            # 0xff000001 is a managed child of 0xff000002; it follows its parent.
            self.assertEqual(exports.sent, [{'export': 'capture-ff000001', 'stream': 1},
                                            {'export': 'capture-ff000002', 'stream': 2}])
            controls = report['app_window_controls']
            self.assertEqual(controls['stream_version'], 1)
            self.assertEqual(controls['streams'], [])
            child, parent = report['windows']
            (directory / 'limen-window-export.json').write_text(json.dumps({'pid': 1, 'streams': [
                dict(capture_id='capture-ff000002', stream=1, generation=3, width=300, height=200,
                     stride=1216, format=0x34325258, resources=[46, 48], frames=2, drops=0),
                dict(capture_id='capture-gone', stream=9, generation=1, width=1, height=1,
                     stride=64, format=0x34325258, resources=[1, 2], frames=0, drops=0)]}))
            report = service.request({'action': 'list'})
            self.assertEqual(report['app_window_controls']['streams'], [dict(
                id=parent['id'], stream=1, generation=3, width=300, height=200, stride=1216,
                format=0x34325258, resources=[46, 48], x=2, y=-4,
                layout_width=300, layout_height=200)])
            request = dict(action='app-window-stream', version=1, id=parent['id'])
            for invalid in [dict(version=2), dict(stream_action='close'), dict(id='old:1')]:
                with self.assertRaises(ValueError):
                    service.request({**request, 'stream_action': 'refresh', **invalid})
            service.request(dict(request, stream_action='refresh'))
            self.assertEqual(exports.sent[-1], {'refresh': 'capture-ff000002'})
            move = dict(action='app-window-move', version=1, id=parent['id'], x=0, y=24)
            for invalid in [dict(x=1.5), dict(y=2 ** 31), dict(version=0)]:
                with self.assertRaises(ValueError):
                    service.request(dict(move, **invalid))
            service.request(move)
            self.assertEqual(compositor.moves, [(0xff000002, 0, 24)])
            resize = dict(action='app-window-resize', version=1, id=parent['id'], width=640, height=480)
            with self.assertRaisesRegex(ValueError, 'isn’t available'):
                service.request(resize)
            self.assertNotIn('resize_supported', report['app_window_controls'])
            service.request(dict(request, stream_action='unexport'))
            self.assertEqual(exports.sent[-1], {'unexport': 'capture-ff000002'})
            self.assertEqual(service.request({'action': 'list'})['app_window_controls']['streams'], [])
            used = {message['stream'] for message in exports.sent if 'stream' in message}
            service.request(dict(request, stream_action='export'))
            self.assertEqual(exports.sent[-1]['export'], 'capture-ff000002')
            self.assertNotIn(exports.sent[-1]['stream'], used)
            service.request({'action': 'close', 'id': parent['id']})
            self.assertEqual(exports.sent[-1], {'unexport': 'capture-ff000002'})
        self.run_service('always', 2, body)

    def test_v3_compositor_resizes_app_windows(self):
        def body(service, compositor, directory):
            report = service.request({'action': 'list'})
            self.assertEqual(compositor.capture_bound, 3)
            self.assertTrue(report['app_window_controls']['resize_supported'])
            parent = report['windows'][1]
            resize = dict(action='app-window-resize', version=1, id=parent['id'], width=640, height=480)
            for invalid in [dict(width=0), dict(height=8193), dict(width=1.5), dict(version=2)]:
                with self.assertRaises(ValueError):
                    service.request(dict(resize, **invalid))
            service.request(resize)
            self.assertEqual(compositor.resizes, [(0xff000002, 640, 480)])
        self.run_service('always', 3, body)

    def test_v4_exports_dialogs_and_popups_with_their_parent_and_repaints(self):
        def body(service, compositor, directory):
            report = service.request({'action': 'list'})
            exports = service.exports
            self.assertEqual(compositor.capture_bound, 4)
            self.assertEqual(exports.sent, [{'export': 'capture-ff000001', 'stream': 1},
                                            {'export': 'capture-ff000002', 'stream': 2},
                                            {'export': 'popup:7', 'stream': 3}])
            child, parent = report['windows']
            frame = dict(generation=1, width=200, height=120, stride=800, format=0x34325258,
                         resources=[5, 6], frames=1, drops=0)
            (directory / 'limen-window-export.json').write_text(json.dumps({'pid': 1, 'streams': [
                dict(capture_id='capture-ff000001', stream=1, **frame),
                dict(capture_id='popup:7', stream=3, **frame)]}))
            streams = service.request({'action': 'list'})['app_window_controls']['streams']
            self.assertEqual([(s['id'], s.get('parent_id'), s.get('popup'), s['x'], s['y'],
                               s['layout_width'], s['layout_height']) for s in streams],
                             [(child['id'], parent['id'], None, 1, -4, 300, 200),
                              (f"{parent['id']}/popup:7", parent['id'], True, 40, 30, 100, 60)])
            popup = dict(action='app-window-stream', version=1, id=streams[1]['id'])
            service.request(dict(popup, stream_action='refresh'))
            self.assertEqual(exports.sent[-1], {'refresh': 'popup:7'})
            for invalid in [dict(stream_action='unexport'), dict(id=parent['id'] + '/popup:x')]:
                with self.assertRaises(ValueError):
                    service.request({**popup, 'stream_action': 'refresh', **invalid})
            service.request(dict(action='desktop-repaint', version=1))
            service.request({'action': 'list'})
            self.assertEqual(compositor.repaints, 1)
            with self.assertRaises(ValueError):
                service.request(dict(action='desktop-repaint', version=2))
            service.request(dict(action='app-window-stream', version=1, id=parent['id'],
                                 stream_action='unexport'))
            self.assertEqual(sorted(m['unexport'] for m in exports.sent[-3:]),
                             ['capture-ff000001', 'capture-ff000002', 'popup:7'])
        self.run_service('always', 4, body)

    def test_stranded_x_windows_are_remapped_once_after_grace(self):
        now = [0.0]
        stranded = {0x400004}
        calls = []

        def probe(remap=0):
            calls.append(remap)
            return [remap] if remap else sorted(stranded)

        windows = CONTROL.StrandedWindows(probe=probe, clock=lambda: now[0])
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(windows.poll(), [])
            now[0] = 0.5
            self.assertEqual(windows.poll(), [])  # throttled
            now[0] = 1.0
            self.assertEqual(windows.poll(), [0x400004])
            now[0] = 2.0
            self.assertEqual(windows.poll(), [])  # once per window
            stranded.clear()
            now[0] = 3.0
            self.assertEqual(windows.poll(), [])
            stranded.add(0x400004)  # stranded again after mapping: new chance
            now[0] = 4.0
            windows.poll()
            now[0] = 5.0
            self.assertEqual(windows.poll(), [0x400004])
        self.assertEqual(calls, [0, 0, 0x400004, 0, 0, 0, 0, 0x400004])

    def test_drag_out_exports_only_on_request_and_v1_compositor_has_no_streams(self):
        def body(service, compositor, directory):
            report = service.request({'action': 'list'})
            self.assertEqual(service.exports.sent, [])
            child, _ = report['windows']
            service.request(dict(action='app-window-stream', version=1, id=child['id'],
                                 stream_action='export'))
            self.assertEqual(service.exports.sent, [{'export': 'capture-ff000001', 'stream': 1}])
        self.run_service('drag-out', 2, body)

        def old(service, compositor, directory):
            report = service.request({'action': 'list'})
            self.assertEqual(compositor.capture_bound, 1)
            self.assertNotIn('streams', report['app_window_controls'])
            self.assertNotIn('stream_version', report['app_window_controls'])
            self.assertEqual(service.exports.sent, [])
        self.run_service('always', 1, old)

    def test_drag_reports_moves_ends_them_and_conceals_until_unexport(self):
        def body(service, compositor, directory):
            report = service.request({'action': 'list'})
            self.assertEqual(compositor.capture_bound, 5)
            self.assertTrue(report['app_window_controls']['drag_supported'])
            child, parent = report['windows']
            manager = compositor.capture_manager
            compositor.event(manager, 4, compositor.string('capture-ff000002')
                             + struct.pack('=Iii', 1, 30, -12))
            states = service.request({'action': 'list'})['app_window_controls']['windows']
            self.assertEqual({w['id']: w.get('moving') for w in states},
                             {child['id']: None, parent['id']: [30, -12]})
            service.request(dict(action='app-window-end-move', version=1))
            self.assertIn((manager, 6, b''), compositor.requests)
            states = service.request({'action': 'list'})['app_window_controls']['windows']
            self.assertFalse(any('moving' in w for w in states))

            def conceals():
                return [struct.unpack('=II', body) for obj, opcode, body in compositor.requests
                        if obj == manager and opcode == 7]
            with self.assertRaises(ValueError):
                service.request(dict(action='app-window-conceal', version=1, id=parent['id'],
                                     hidden=1))
            service.request(dict(action='app-window-conceal', version=1, id=parent['id'],
                                 hidden=True))
            service.request({'action': 'list'})
            # Repeated, for surfaces the window maps later.
            self.assertEqual(conceals(), [(0xff000002, 1), (0xff000002, 1)])
            service.request(dict(action='app-window-stream', version=1, id=parent['id'],
                                 stream_action='unexport'))
            service.request({'action': 'list'})
            self.assertEqual(conceals()[2:], [(0xff000002, 0)])
        self.run_service('drag-out', 5, body)

        def old(service, compositor, directory):
            report = service.request({'action': 'list'})
            self.assertNotIn('drag_supported', report['app_window_controls'])
            service.request(dict(action='app-window-end-move', version=1))
            self.assertFalse(any(opcode == 6 for obj, opcode, _ in compositor.requests
                                 if obj == compositor.capture_manager))
        self.run_service('drag-out', 4, old)

    def test_policy_moves_every_window_in_and_out(self):
        def body(service, compositor, directory):
            report = service.request({'action': 'list'})
            self.assertTrue(report['app_window_controls']['policy_supported'])
            exports = service.exports
            windows = {'capture-ff000001', 'capture-ff000002'}
            self.assertLessEqual(windows, exports.exported)
            child, parent = report['windows']
            with self.assertRaises(ValueError):
                service.request(dict(action='app-window-policy', version=1, policy='off'))
            # A docked window comes back out when Always on Mac starts again.
            service.request(dict(action='app-window-stream', version=1, id=parent['id'],
                                 stream_action='unexport'))
            service.request(dict(action='app-window-policy', version=1, policy='requested'))
            self.assertEqual(exports.exported, set())
            service.request(dict(action='app-window-policy', version=1, policy='always'))
            self.assertLessEqual(windows, exports.exported)
            # Exported again, a window gets a stream key never used before:
            # Home and the VMM cache surfaces by key and generation.
            streams = {}
            for message in exports.sent:
                if 'export' in message:
                    streams.setdefault(message['export'], []).append(message['stream'])
            keys = [key for values in streams.values() for key in values]
            self.assertEqual(len(keys), len(set(keys)))
            self.assertTrue(all(len(values) == 2 for values in streams.values()))
        self.run_service('always', 5, body)

        def off(service, compositor, directory):
            # In the Limen window: nothing leaves the desktop until asked.
            controls = service.request({'action': 'list'})['app_window_controls']
            self.assertTrue(controls['policy_supported'])
            self.assertEqual(controls['streams'], [])
            self.assertEqual(service.exports.sent, [])
            service.request(dict(action='app-window-policy', version=1, policy='always'))
            self.assertIn('capture-ff000002', service.exports.exported)
        self.run_service('off', 5, off)

    def test_pop_out_and_back_in_the_limen_window_mode(self):
        def body(service, compositor, directory):
            report = service.request({'action': 'list'})
            self.assertEqual(service.exports.sent, [])
            child, parent = report['windows']
            manager = compositor.capture_manager

            def conceals():
                return [struct.unpack('=II', body) for obj, opcode, body in compositor.requests
                        if obj == manager and opcode == 7]
            # Pop Out: Home asks for the export, then hides the guest copy.
            def window_messages():
                return [m for m in service.exports.sent if 'capture-ff000002' in m.values()]
            service.request(dict(action='app-window-stream', version=1, id=parent['id'],
                                 stream_action='export'))
            # Its menu follows it; the other window stays.
            self.assertEqual(service.exports.exported, {'capture-ff000002', 'popup:7'})
            self.assertEqual(window_messages(), [{'export': 'capture-ff000002', 'stream': 1}])
            service.request(dict(action='app-window-conceal', version=1, id=parent['id'],
                                 hidden=True))
            self.assertEqual(conceals(), [(0xff000002, 1)])
            # Pop Back: unexported, shown again in place, and focused.
            service.request(dict(action='app-window-stream', version=1, id=parent['id'],
                                 stream_action='unexport'))
            self.assertEqual(window_messages()[-1], {'unexport': 'capture-ff000002'})
            self.assertEqual(conceals()[-1], (0xff000002, 0))
            self.assertEqual(service.exports.exported, set())
            service.request(dict(action='activate', id=parent['id']))
            # Popped out again: a stream key never used before.
            service.request(dict(action='app-window-stream', version=1, id=parent['id'],
                                 stream_action='export'))
            again = window_messages()[-1]
            self.assertEqual(again['export'], 'capture-ff000002')
            self.assertNotIn(again['stream'], [m.get('stream') for m in service.exports.sent[:-2]])
            self.assertNotIn('capture-ff000001', service.exports.exported)
        self.run_service('off', 5, body)

    def test_outside_a_session_has_no_exporter_or_stream_actions(self):
        def body(service, compositor, directory):
            self.assertIsNone(service.exports)
            report = service.request({'action': 'list'})
            self.assertNotIn('app_window_controls', report)
            self.assertEqual(compositor.capture_bound, 0)
            for request in [dict(action='app-window-stream', version=1, id='x', stream_action='export'),
                            dict(action='app-window-move', version=1, id='x', x=0, y=0),
                            dict(action='app-window-resize', version=1, id='x', width=1, height=1)]:
                with self.assertRaisesRegex(ValueError, 'controls are off'):
                    service.request(request)
        self.run_service('', 2, body)


class WindowControlMetadataTests(unittest.TestCase):
    metadata_enabled = True
    setUp = WindowControlTests.setUp
    tearDown = WindowControlTests.tearDown

    def ignored_window(self):
        return self.bridge.request({'action': 'list'})['windows'][0]

    def expire(self):
        started, target = self.bridge.closing[0xff000001]
        self.bridge.closing[0xff000001] = (started - 6, target)

    def test_native_wayland_duplicate_titles_use_socket_peer_and_pidfd(self):
        window = self.ignored_window()
        self.compositor.metadata[0xff000001] = (42, 0)
        fields = ['S'] + ['0'] * 18 + ['123']
        with patch.object(CONTROL.Path, 'stat', return_value=type('Stat', (), {'st_uid': os.getuid()})()), \
             patch.object(CONTROL.Path, 'read_text', return_value='42 (native) ' + ' '.join(fields)), \
             patch.object(CONTROL, 'resolve_pid') as legacy, \
             patch.object(CONTROL.os, 'pidfd_open', return_value=91, create=True) as opened, \
             patch.object(CONTROL.signal, 'pidfd_send_signal', create=True) as sent, \
             patch.object(CONTROL.os, 'close'):
            self.bridge.request({'action': 'close', 'id': window['id']})
            self.expire()
            self.assertTrue(self.bridge.request({'action': 'list'})['windows'][0]['can_terminate'])
            self.bridge.request({'action': 'terminate', 'id': window['id']})
            opened.assert_called_once_with(42)
            sent.assert_called_once_with(91, CONTROL.signal.SIGKILL)
            legacy.assert_not_called()

    def test_ambiguous_x11_uses_exact_compositor_xid(self):
        window = self.ignored_window()
        self.compositor.metadata[0xff000001] = (0, 0x100001)
        self.compositor.metadata[0xff000002] = (0, 0x200001)
        target = {'pid': 42, 'start': '123', 'xid': 0x100001}
        with patch.object(CONTROL, 'resolve_xid', return_value=target) as exact, \
             patch.object(CONTROL, 'resolve_pid') as legacy:
            self.bridge.request({'action': 'close', 'id': window['id']})
            exact.assert_called_once_with(0x100001)
            legacy.assert_not_called()
            self.assertEqual(self.bridge.closing[0xff000001][1], target)

    def test_missing_or_unsafe_metadata_refuses_without_title_fallback(self):
        window = self.ignored_window()
        for metadata in [(0, 0), (1, 0), (42, 9), (os.getpid(), 0)]:
            self.compositor.metadata[0xff000001] = metadata
            self.bridge.closing.clear()
            with patch.object(CONTROL, 'resolve_pid') as legacy, \
                 patch.object(CONTROL.os, 'pidfd_open', create=True) as opened:
                self.bridge.request({'action': 'close', 'id': window['id']})
                self.expire()
                self.assertFalse(self.bridge.request({'action': 'list'})['windows'][0]['can_terminate'])
                with self.assertRaisesRegex(ValueError, 'force this window to quit'):
                    self.bridge.request({'action': 'terminate', 'id': window['id']})
                legacy.assert_not_called()
                opened.assert_not_called()

    def test_native_changed_pid_and_disappearing_peer_refuse(self):
        window = self.ignored_window()
        target = {'pid': 42, 'start': '123', 'source': 'wayland-peer'}
        self.compositor.metadata[0xff000001] = (42, 0)
        with patch.object(CONTROL, 'process_identity', return_value=target):
            self.bridge.request({'action': 'close', 'id': window['id']})
        self.expire()
        for metadata in [(43, 0), (0, 0)]:
            self.compositor.metadata[0xff000001] = metadata
            with patch.object(CONTROL, 'process_identity', return_value={**target, 'pid': 43}), \
                 patch.object(CONTROL.os, 'pidfd_open', create=True) as opened:
                with self.assertRaisesRegex(ValueError, 'app changed'):
                    self.bridge.request({'action': 'terminate', 'id': window['id']})
                opened.assert_not_called()

    def test_native_other_user_refuses(self):
        self.compositor.metadata[0xff000001] = (42, 0)
        with patch.object(CONTROL.Path, 'stat', return_value=type('Stat', (), {'st_uid': os.getuid() + 1})()):
            self.assertIsNone(self.bridge.process_target(0xff000001))

    def test_exact_xres_timeout_refuses(self):
        with patch.object(CONTROL.subprocess, 'run', side_effect=CONTROL.subprocess.TimeoutExpired('XRes', 1)):
            self.assertIsNone(CONTROL.resolve_xid(0x100001))

    def test_exact_x11_unresolved_and_changed_processes_never_signal(self):
        window = self.ignored_window()
        self.compositor.metadata[0xff000001] = (0, 0x100001)
        target = {'pid': 42, 'start': '123', 'xid': 0x100001}
        with patch.object(CONTROL, 'resolve_xid', return_value=target):
            self.bridge.request({'action': 'close', 'id': window['id']})
        self.expire()
        for result in [None, {**target, 'pid': 43}, {**target, 'start': '456'}]:
            with patch.object(CONTROL, 'resolve_xid', return_value=result), \
                 patch.object(CONTROL.os, 'pidfd_open', create=True) as opened:
                with self.assertRaisesRegex(ValueError, 'app changed'):
                    self.bridge.request({'action': 'terminate', 'id': window['id']})
                opened.assert_not_called()
        self.bridge.closing.clear()
        with patch.object(CONTROL, 'resolve_xid', return_value=None):
            self.bridge.request({'action': 'close', 'id': window['id']})
        self.assertFalse(self.bridge.request({'action': 'list'})['windows'][0]['can_terminate'])


@unittest.skipUnless(sys.platform == 'linux' and os.environ.get('LIMEN_TEST_LABWC'),
                     'opt-in Linux container smoke; never connects to a user desktop')
class LabwcMetadataIntegrationTests(unittest.TestCase):
    def test_real_compositor_associates_duplicate_native_windows_with_their_peers(self):
        with tempfile.TemporaryDirectory(prefix='limen-window-test-') as directory:
            env = {**os.environ, 'XDG_RUNTIME_DIR': directory,
                   'XDG_CONFIG_HOME': directory, 'XDG_CACHE_HOME': directory,
                   'WLR_BACKENDS': 'headless', 'WLR_RENDERER': 'pixman',
                   'WLR_HEADLESS_OUTPUTS': '1', 'WAYLAND_DISPLAY': 'wayland-0'}
            config = Path(directory) / 'config'
            config.mkdir()
            (config / 'rc.xml').write_text('<labwc_config/>')
            children = []
            bridge = None
            with open(Path(directory) / 'compositor.log', 'w+') as log:
                try:
                    compositor = subprocess.Popen([env['LIMEN_TEST_LABWC'], '-C', str(config)],
                                                  env=env, stdout=log, stderr=log)
                    children.append(compositor)
                    deadline = time.monotonic() + 10
                    while not (Path(directory) / 'wayland-0').exists():
                        if compositor.poll() is not None or time.monotonic() > deadline:
                            log.seek(0)
                            self.fail(log.read())
                        time.sleep(0.05)
                    globals_seen = {}
                    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as registry:
                        registry.settimeout(1)
                        registry.connect(str(Path(directory) / 'wayland-0'))
                        registry.sendall(struct.pack('=III', 1, (12 << 16) | 1, 2))
                        registry.sendall(struct.pack('=III', 1, 12 << 16, 3))

                        def exact(count):
                            data = b''
                            while len(data) < count:
                                chunk = registry.recv(count - len(data))
                                if not chunk:
                                    raise EOFError('Compositor closed registry connection')
                                data += chunk
                            return data

                        while True:
                            obj, word = struct.unpack('=II', exact(8))
                            body = exact((word >> 16) - 8)
                            if obj == 3:
                                break
                            if obj == 2 and word & 65535 == 0:
                                interface, offset = CONTROL.read_string(body, 4)
                                globals_seen[interface] = struct.unpack_from('=I', body, offset)[0]
                    self.assertEqual(globals_seen.get('limen_toplevel_process_manager_v1'), 1)
                    capture = 'ext_foreign_toplevel_image_capture_source_manager_v1'
                    if os.environ.get('LIMEN_TEST_CAPTURE') == '1':
                        self.assertEqual(globals_seen.get(capture), 1)
                    print('Compositor registry:', {key: version for key, version in globals_seen.items()
                                                  if 'toplevel' in key or 'capture' in key}, flush=True)
                    for _ in range(2):
                        children.append(subprocess.Popen(
                            ['foot', '--app-id=limen.test', '--title=Same title', 'sleep', '30'],
                            env=env, stdout=log, stderr=log))
                    with patch.dict(os.environ, env):
                        bridge = CONTROL.Bridge()
                    deadline = time.monotonic() + 10
                    while len(bridge.request({'action': 'list'})['windows']) < 2:
                        if time.monotonic() > deadline:
                            log.seek(0)
                            self.fail(log.read())
                        time.sleep(0.05)
                    self.assertIsNotNone(bridge.process_manager)
                    targets = [bridge.process_target(handle) for handle in bridge.windows]
                    self.assertTrue(all(target is not None for target in targets), targets)
                    self.assertEqual({target['pid'] for target in targets},
                                     {child.pid for child in children[1:]})
                    self.assertEqual({target['source'] for target in targets}, {'wayland-peer'})
                    print('Real labwc duplicate-title native peer mapping:', targets, flush=True)
                finally:
                    if bridge is not None:
                        bridge.sock.close()
                    for child in reversed(children):
                        if child.poll() is None:
                            child.terminate()
                        child.wait(timeout=5)



class AppIdentityTest(unittest.TestCase):
    def test_icon_rides_in_the_first_reports_one_per_report(self):
        identities = CONTROL.AppIdentities()
        resolved = []

        def resolve(app_id, title):
            resolved.append(app_id)
            return {'name': app_id.title(), 'icon': 'aWNvbg=='}

        identities.resolve = resolve
        bridge = type('Bridge', (), {})()
        bridge.windows = {1: {'id': 'a', 'app_id': 'foot', 'title': 'x'},
                          2: {'id': 'b', 'app_id': 'notepad.exe', 'title': 'y'},
                          3: {'id': 'c', 'app_id': 'foot', 'title': 'z'}}
        streams = [{'id': 'a'}, {'id': 'b'}, {'id': 'c'}, {'id': 'a/popup:1', 'parent_id': 'a'}]
        reports = [identities.apps(bridge, streams) for _ in range(7)]
        self.assertEqual(resolved, ['foot', 'notepad.exe'])
        self.assertEqual([app['app_id'] for app in reports[0]], ['foot', 'notepad.exe'])
        with_icon = [[app['app_id'] for app in report if 'icon' in app] for report in reports]
        self.assertEqual(with_icon, [['foot'], ['notepad.exe'], ['foot'], ['notepad.exe'],
                                     ['foot'], ['notepad.exe'], []])



IDENTITY_LOADER = SourceFileLoader('app_identity', str(ROOT / 'guest/runtime/limen-app-identity'))
IDENTITY = module_from_spec(spec_from_loader(IDENTITY_LOADER.name, IDENTITY_LOADER))
IDENTITY_LOADER.exec_module(IDENTITY)


class AppNameTest(unittest.TestCase):
    def test_proton_apps_are_named_from_steam_then_the_exe(self):
        with tempfile.TemporaryDirectory() as home:
            library = Path(home) / 'games'
            steamapps = Path(home) / '.local/share/Steam/steamapps'
            steamapps.mkdir(parents=True)
            (library / 'steamapps').mkdir(parents=True)
            (steamapps / 'libraryfolders.vdf').write_text(f'"libraryfolders" {{ "1" {{ "path" "{library}" }} }}')
            (library / 'steamapps/appmanifest_12210.acf').write_text('"AppState" { "appid" "12210" "name" "Some Game" }')
            proc = Path(home) / 'cmdline'
            proc.write_bytes(b'C:\\windows\\system32\\notepad.exe\0')
            with patch.object(IDENTITY.Path, 'home', return_value=Path(home)):
                self.assertEqual(IDENTITY.steam_name('steam_app_12210'), 'Some Game')
                self.assertIsNone(IDENTITY.steam_name('steam_app_480'))
                self.assertIsNone(IDENTITY.steam_name('foot'))
            real_path = IDENTITY.Path
            with patch.object(IDENTITY, 'Path',
                              side_effect=lambda text: proc if text.startswith('/proc/') else real_path(text)):
                self.assertEqual(IDENTITY.process_name(1693), 'Notepad')
        self.assertIsNone(IDENTITY.process_name(None))

    def test_steam_games_use_the_library_cache_icon(self):
        with tempfile.TemporaryDirectory() as home:
            cache = Path(home) / '.local/share/Steam/appcache/librarycache'
            (cache / '12210').mkdir(parents=True)
            (cache / '12210/header.jpg').write_bytes(b'header')
            (cache / '12210' / ('a' * 40 + '.jpg')).write_bytes(b'icon')
            (cache / '480_icon.jpg').write_bytes(b'old')
            with patch.object(IDENTITY.Path, 'home', return_value=Path(home)):
                self.assertEqual(IDENTITY.steam_icon('steam_app_12210'), b'icon')
                self.assertEqual(IDENTITY.steam_icon('steam_app_480'), b'old')
                self.assertIsNone(IDENTITY.steam_icon('steam_app_1'))
                self.assertIsNone(IDENTITY.steam_icon('foot'))


if __name__ == '__main__':
    unittest.main()


class OpenFilesTest(unittest.TestCase):
    def test_exec_lines_take_the_files_their_field_codes_ask_for(self):
        paths = ['/mnt/mac/Docs/a b.txt', '/mnt/mac/Docs/c.txt']
        self.assertEqual(CONTROL.exec_command('gedit %U', paths), [['gedit', *paths]])
        self.assertEqual(CONTROL.exec_command('foot -e vi %f', paths),
                         [['foot', '-e', 'vi', paths[0]], ['foot', '-e', 'vi', paths[1]]])
        self.assertEqual(CONTROL.exec_command('app --icon %i --name=%c', paths),
                         [['app', '--icon', '--name=', *paths]])
        self.assertEqual(CONTROL.exec_command('"unterminated', paths), [])

    def test_opening_waits_for_a_newly_shared_folder(self):
        with tempfile.TemporaryDirectory() as folder:
            path = os.path.join(folder, 'a.txt')
            started, now = [], [0.0]

            def sleep(seconds):
                now[0] += seconds
                if now[0] >= 1:
                    Path(path).write_text('x')
            CONTROL.launch_when_present([['app', path]], {}, [path], clock=lambda: now[0],
                                        sleep=sleep, popen=lambda command, **_: started.append(command))
            self.assertEqual(started, [['app', path]])
            self.assertGreaterEqual(now[0], 1)
            started.clear()
            CONTROL.launch_when_present([['app', 'x']], {}, [path + '.gone'], clock=lambda: now[0],
                                        sleep=sleep, popen=lambda command, **_: started.append(command))
            self.assertEqual(started, [])

    def test_only_shared_folder_paths_are_opened(self):
        self.assertEqual(CONTROL.open_file_paths(['/mnt/mac/Docs/a.txt']), ['/mnt/mac/Docs/a.txt'])
        for paths in ([], ['/etc/passwd'], ['/mnt/mac/Docs/../../etc/passwd'], ['/mnt/mac/x'] * 9, 'x'):
            with self.assertRaises(ValueError):
                CONTROL.open_file_paths(paths)

    @unittest.skipUnless(Path('/proc/self/exe').exists(), 'needs Linux /proc')
    def test_linux_apps_open_files_through_their_desktop_entry(self):
        identity = types.SimpleNamespace(desktop_entry=lambda app_id: {'Exec': f'{app_id} %F'})
        commands, environ = CONTROL.open_files_commands(os.getpid(), 'gedit', ['/mnt/mac/D/a'], identity)
        self.assertEqual(commands, [['gedit', '/mnt/mac/D/a']])
        self.assertIn('PATH', environ)  # The process's own start environment.
        none = types.SimpleNamespace(desktop_entry=lambda app_id: None)
        commands, _ = CONTROL.open_files_commands(os.getpid(), 'x', ['/mnt/mac/D/a'], none)
        self.assertEqual(commands, [[os.readlink(f'/proc/{os.getpid()}/exe'), '/mnt/mac/D/a']])


class TrayStateTest(unittest.TestCase):
    def test_icons_are_sent_a_few_times_and_actions_reach_the_tray(self):
        with tempfile.TemporaryDirectory() as directory:
            tray = CONTROL.TrayState(directory)
            self.assertIsNone(tray.report())
            state = Path(directory) / 'limen-tray.json'
            item = dict(key=':1.5/StatusNotifierItem', title='Steam', status='Active',
                        icon='aWNvbg==', icon_id='a', menu=[dict(id=3, label='Exit', enabled=True)])
            state.write_text(json.dumps({'items': [item, 'junk']}))
            reports = [tray.report()['items'] for _ in range(4)]
            self.assertEqual([len(r) for r in reports], [1, 1, 1, 1])
            self.assertEqual(['icon' in r[0] for r in reports], [True, True, True, False])
            self.assertEqual(reports[3][0]['menu'][0]['label'], 'Exit')
            state.write_text(json.dumps({'items': [dict(item, icon='bmV3', icon_id='b')]}))
            os.utime(state, ns=(1, 1))
            self.assertEqual(tray.report()['items'][0]['icon'], 'bmV3')

            now = time.time()
            state.write_text(json.dumps({'items': [], 'notifications': [
                dict(serial=1, id=1, app='Steam', desktop_entry='steam', summary='Old', body='',
                     time=now - 60),
                dict(serial=2, id=2, app='Steam', desktop_entry='steam', summary='Friend online',
                     body='Alex', time=now)]}))
            os.utime(state, ns=(2, 2))
            self.assertEqual(tray.report()['notifications'], [dict(
                serial=2, app='Steam', desktop_entry='steam', summary='Friend online', body='Alex')])

            receiver = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
            receiver.bind(str(Path(directory) / 'limen-tray.sock'))
            try:
                tray.action(dict(key=item['key'], menu=3))
                self.assertEqual(json.loads(receiver.recv(4096)), dict(key=item['key'], menu=3))
                tray.action(dict(key=item['key'], activate=True))
                self.assertEqual(json.loads(receiver.recv(4096)), dict(key=item['key'], activate=True))
            finally:
                receiver.close()

    def test_tray_menu_layout_and_pixmaps(self):
        loader = SourceFileLoader('limen_tray', str(ROOT / 'guest/runtime/limen-tray'))
        tray = module_from_spec(spec_from_loader(loader.name, loader))
        loader.exec_module(tray)
        self.assertEqual(tray.label('_Open__file'), 'Open_file')
        entries = tray.menu_entries([
            (1, {'label': '_Show'}, []), (2, {'type': 'separator'}, []),
            (3, {'label': 'Hidden', 'visible': False}, []),
            (4, {'label': 'Mode', 'toggle-type': 'radio', 'toggle-state': 1}, []),
            (5, {'label': 'More'}, [(6, {'label': 'x', 'enabled': False}, [])])])
        self.assertEqual(entries, [
            {'id': 1, 'label': 'Show', 'enabled': True}, {'id': 2, 'separator': True},
            {'id': 4, 'label': 'Mode', 'enabled': True, 'check': True, 'radio': True},
            {'id': 5, 'label': 'More', 'enabled': True,
             'children': [{'id': 6, 'label': 'x', 'enabled': False}]}])
        png = tray.pixmap_png([(2, 1, bytes([255, 255, 0, 0, 128, 0, 255, 0])),
                               (1, 1, bytes(3))])
        self.assertTrue(png.startswith(b'\x89PNG'))
        self.assertIsNone(tray.pixmap_png([(1, 1, bytes(3))]))
        shown = tray.notification(4, 2, 'Steam', '<b>Friend</b> online', 'a &amp; b',
                                  {'desktop-entry': 'steam'}, 10.0)
        self.assertEqual(shown, dict(serial=4, id=2, app='Steam', desktop_entry='steam',
                                     summary='Friend online', body='a & b', time=10.0))
