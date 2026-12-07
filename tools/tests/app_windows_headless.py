"""Drive two real labwc toplevels through the guest app-window controls."""

import argparse
import array
from contextlib import ExitStack
import ctypes as C
from errno import ENXIO
import fcntl
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time
from unittest.mock import patch

GUEST_RUNTIME = Path(__file__).resolve().parents[2] / 'guest/runtime'


def wait_for(observe):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        result = observe()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError('Timed out waiting for the compositor state')


def stop(child):
    if child.poll() is None:
        child.terminate()
    child.wait(timeout=5)


def send_dmabuf_plane(connection, params, index, plane, modifier):
    fd, offset, stride = plane
    # Wayland sends the fd as ancillary data, with no inline placeholder.
    message = struct.pack('=7I', params, 28 << 16 | 1, index, offset,
                          stride, modifier >> 32, modifier & 0xffffffff)
    written = connection.sendmsg([message], [
        (socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array('i', [fd]))])
    if written < len(message):
        connection.sendall(message[written:])


# Linux AArch64 UAPI: DRM_IOWR(0x2e, drm_prime_handle) and
# DRM_IOWR(DRM_COMMAND_BASE + 0x05, drm_virtgpu_resource_info).
DRM_IOCTL_PRIME_FD_TO_HANDLE = 0xc00c642e
DRM_IOCTL_VIRTGPU_RESOURCE_INFO = 0xc0106445


def virtgpu_resource(drm_fd, dmabuf_fd):
    prime = bytearray(struct.pack('=IIi', 0, 0, dmabuf_fd))
    fcntl.ioctl(drm_fd, DRM_IOCTL_PRIME_FD_TO_HANDLE, prime)
    gem, _, _ = struct.unpack('=IIi', prime)
    info = bytearray(struct.pack('=4I', gem, 0, 0, 0))
    fcntl.ioctl(drm_fd, DRM_IOCTL_VIRTGPU_RESOURCE_INFO, info)
    _, resource, size, blob_mem = struct.unpack('=4I', info)
    if not resource:
        raise RuntimeError('virtio-gpu returned no host resource ID for a DMA-BUF')
    return resource, size, blob_mem


class GbmCaptureBuffers:
    """Render targets for the GPU fixture. Keep the BOs and their fds until disconnect."""

    INVALID_MODIFIER = (1 << 56) - 1
    FORMATS = [int.from_bytes(code, 'little') for code in (b'XR24', b'AR24', b'XB24', b'AB24')]
    RENDERING = 1 << 2
    SIGNATURES = {
        'create_device': (C.c_void_p, [C.c_int]),
        'device_destroy': (None, [C.c_void_p]),
        'bo_create': (C.c_void_p, [C.c_void_p, C.c_uint32, C.c_uint32, C.c_uint32, C.c_uint32]),
        'bo_create_with_modifiers2': (C.c_void_p, [
            C.c_void_p, C.c_uint32, C.c_uint32, C.c_uint32,
            C.POINTER(C.c_uint64), C.c_uint, C.c_uint32]),
        'bo_destroy': (None, [C.c_void_p]),
        'bo_get_modifier': (C.c_uint64, [C.c_void_p]),
        'bo_get_plane_count': (C.c_int, [C.c_void_p]),
        'bo_get_fd_for_plane': (C.c_int, [C.c_void_p, C.c_int]),
        'bo_get_offset': (C.c_uint32, [C.c_void_p, C.c_int]),
        'bo_get_stride_for_plane': (C.c_uint32, [C.c_void_p, C.c_int]),
    }

    def __init__(self, node, owned):
        self.owned = owned
        self.lib = C.CDLL('libgbm.so.1')
        for name, (restype, argtypes) in self.SIGNATURES.items():
            function = getattr(self.lib, 'gbm_' + name)
            function.restype, function.argtypes = restype, argtypes
        fd = os.open(node, os.O_RDWR | os.O_CLOEXEC)
        owned.callback(os.close, fd)
        self.device = self.lib.gbm_create_device(fd)
        if not self.device:
            raise RuntimeError(f'GBM could not open {node}')
        owned.callback(self.lib.gbm_device_destroy, self.device)

    def allocate(self, width, height, formats):
        if not (0 < width <= 8192 and 0 < height <= 8192):
            raise ValueError(f'Capture dimensions out of bounds: {width}x{height}')
        for fmt in self.FORMATS:
            modifiers = formats.get(fmt, ())
            explicit = [modifier for modifier in modifiers if modifier != self.INVALID_MODIFIER]
            if explicit:
                bo = self.lib.gbm_bo_create_with_modifiers2(
                    self.device, width, height, fmt, (C.c_uint64 * len(explicit))(*explicit),
                    len(explicit), self.RENDERING)
                if bo:
                    return self.planes(bo, fmt, self.lib.gbm_bo_get_modifier(bo))
            if self.INVALID_MODIFIER in modifiers:
                bo = self.lib.gbm_bo_create(self.device, width, height, fmt, self.RENDERING)
                if bo:
                    return self.planes(bo, fmt, self.INVALID_MODIFIER)
        raise RuntimeError('No advertised DMA-BUF format/modifier could be allocated with GBM')

    def planes(self, bo, fmt, modifier):
        self.owned.callback(self.lib.gbm_bo_destroy, bo)
        count = self.lib.gbm_bo_get_plane_count(bo)
        if not 1 <= count <= 4:
            raise RuntimeError(f'Unexpected GBM plane count: {count}')
        planes = []
        for index in range(count):
            fd = self.lib.gbm_bo_get_fd_for_plane(bo, index)
            if fd < 0:
                raise RuntimeError(f'GBM could not export plane {index}')
            self.owned.callback(os.close, fd)
            planes.append((fd, self.lib.gbm_bo_get_offset(bo, index),
                           self.lib.gbm_bo_get_stride_for_plane(bo, index)))
        return fmt, modifier, planes


def exercise_capture(request, windows, triggers, gpu, virtgpu_node):
    loader = SourceFileLoader('overview', str(GUEST_RUNTIME / 'limen-overview'))
    overview = module_from_spec(spec_from_loader(loader.name, loader))
    loader.exec_module(overview)

    class Capture(overview.Overview):
        def capture(self, handle):
            required = ('ext_foreign_toplevel_image_capture_source_manager_v1',
                        'ext_image_copy_capture_manager_v1')
            if all(interface in self.globals for interface in required):
                super().capture(handle)

        def dispatch(self, obj, opcode, data):
            kind = self.objects.get(obj)
            if gpu and kind == 'registry' and opcode == 0:
                name, = struct.unpack_from('=I', data)
                interface, offset = overview.read_string(data, 4)
                if interface == 'zwp_linux_dmabuf_v1':
                    version, = struct.unpack_from('=I', data, offset)
                    if version >= 3:
                        handle = self.alloc(interface)
                        self.globals[interface] = handle
                        self.send(2, 0, overview.uint(name) + overview.string(interface)
                                  + overview.uint(3) + overview.uint(handle))
            if gpu and kind == 'capture-session' and obj in self.captures:
                cap = self.captures[obj]
                if opcode == 2:
                    cap['dmabuf_device'] = True
                elif opcode == 3:
                    fmt, size = struct.unpack_from('=II', data)
                    cap.setdefault('dmabuf_formats', {})[fmt] = struct.unpack_from(
                        f'={size // 8}Q', data, 8)
                elif opcode == 4:
                    if 'buffer' not in cap and 'params' not in cap:
                        self.create_dmabuf(cap)
                    return obj, kind  # never allow the overview's SHM allocation
                elif opcode == 5:
                    raise RuntimeError('Compositor stopped a DMA-BUF capture session')
            if kind == 'capture-params':
                if opcode == 1:
                    raise RuntimeError('Compositor rejected the DMA-BUF render target')
                if opcode == 0:
                    cap = next(candidate for candidate in self.captures.values()
                               if candidate.get('params') == obj)
                    cap['buffer'], = struct.unpack('=I', data)
                    self.send(obj, 0)
                    self.capture_next(cap, initialize=True)
            if opcode == 1 and obj in self.frames:
                self.captures[self.frames[obj]].setdefault('damage', []).append(struct.unpack('=iiii', data))
            if gpu and obj in self.frames:
                cap = self.captures[self.frames[obj]]
                if opcode == 0:
                    cap['transform'], = struct.unpack('=I', data)
                elif opcode == 3:
                    assert cap['transform'] == 0
                    for fd, _, _ in cap['planes']:
                        ready = select.poll()
                        ready.register(fd, select.POLLIN)
                        assert ready.poll(1000) == [(fd, select.POLLIN)], 'DMA-BUF did not become readable'
                    cap['ready'] = True
                    self.send(obj, 0)
                    self.frames.pop(obj)
                elif opcode == 4:
                    reason, = struct.unpack('=I', data)
                    raise RuntimeError(f'Compositor failed to capture into DMA-BUF: reason {reason}')
                return obj, kind
            return super().dispatch(obj, opcode, data)

        def create_dmabuf(self, cap):
            manager = self.globals.get('zwp_linux_dmabuf_v1')
            if manager is None or not cap.get('dmabuf_device') or not cap.get('dmabuf_formats'):
                raise RuntimeError('Capture source did not advertise DMA-BUF targets')
            fmt, modifier, planes = gpu.allocate(cap['width'], cap['height'], cap['dmabuf_formats'])
            params = self.alloc('capture-params')
            cap.update(params=params, planes=planes, fourcc=fmt, modifier=modifier)
            self.send(manager, 1, overview.uint(params))
            for index, plane in enumerate(planes):
                send_dmabuf_plane(self.sock, params, index, plane, modifier)
            self.send(params, 2, struct.pack('=iiII', cap['width'], cap['height'], fmt, 0))

        def capture_next(self, cap, initialize=False):
            session = next(session for session, candidate in self.captures.items() if cap is candidate)
            frame = self.alloc('capture-frame')
            cap.update(frame=frame, ready=False, damage=[])
            self.frames[frame] = session
            self.send(session, 0, overview.uint(frame))
            self.send(frame, 1, overview.uint(cap['buffer']))
            if initialize:
                self.send(frame, 2, struct.pack('=iiii', 0, 0, cap['width'], cap['height']))
            self.send(frame, 3)

    client = Capture()
    try:
        def published_captures():
            client.roundtrip()
            report = request({'action': 'list'})
            ids = {w['id']: w['capture_id'] for w in report['app_window_controls']['windows']}
            views = {ids[w['id']]: w['app_id'] for w in windows.values() if ids.get(w['id'])}
            frames = {views.get(client.capture_ids.get(w['id'])): client.thumbnail(w)
                      for w in client.windows.values()}
            if all(frames.get(name) for name in windows):
                return frames

        frames = wait_for(published_captures)
        first, second = (frames[f'limen.{name}'] for name in ('first', 'second'))

        def pixel(cap):
            offset = (cap['height'] // 2 * cap['width'] + cap['width'] // 2) * 4
            return tuple(cap['memory'][offset:offset + 3])

        assert first['handle'] != second['handle']
        assert first['damage'] and second['damage']
        if not gpu:
            first_pixel, second_pixel = pixel(first), pixel(second)
            assert first_pixel[2] > first_pixel[0] and second_pixel[0] > second_pixel[2]
        assert first['buffer'] != second['buffer']
        if virtgpu_node:
            # This DRM file owns only the imported GEM handles. Closing it
            # releases them all without disturbing GBM's handles to the BOs.
            with open(virtgpu_node, 'r+b', buffering=0) as drm:
                resources = []
                for name, cap in (('first', first), ('second', second)):
                    ids = set()
                    for plane, (fd, offset, stride) in enumerate(cap['planes']):
                        resource, size, blob_mem = virtgpu_resource(drm.fileno(), fd)
                        ids.add(resource)
                        print(f'{name} plane={plane} virtgpu_resource={resource} '
                              f'size={size} blob_mem={blob_mem} fourcc={cap["fourcc"]:#010x} '
                              f'modifier={cap["modifier"]:#018x} offset={offset} stride={stride}')
                    resources.append(ids)
                assert resources[0].isdisjoint(resources[1]), 'The two targets alias a resource'
        client.capture_next(first)
        client.capture_next(second)
        if gpu:
            # Arm both sessions and wait for terminal startup damage to settle.
            # A queued idle capture must not itself trigger a continual repaint.
            def settle():
                client.roundtrip()
                had_frame = False
                for cap in (first, second):
                    if cap['ready']:
                        had_frame = True
                        client.capture_next(cap)
                return had_frame

            quiet_since = time.monotonic()

            def quiet():
                nonlocal quiet_since
                if settle():
                    quiet_since = time.monotonic()
                return time.monotonic() - quiet_since >= 0.5

            wait_for(quiet)

        def repaint(name):
            def open_trigger():
                try:
                    return os.fdopen(os.open(triggers[name], os.O_WRONLY | os.O_NONBLOCK), 'w')
                except OSError as error:
                    if error.errno != ENXIO:
                        raise
                    return None
            with wait_for(open_trigger) as stream:
                stream.write('paint\n')

        if gpu:
            counts = []
            for name, moving, idle in (('first', first, second), ('second', second, first)):
                repaint(name)

                def repainted():
                    client.roundtrip()
                    assert not idle['ready'], 'Idle sibling received a frame'
                    return moving['ready']

                wait_for(repainted)
                assert moving['damage'], 'Repaint had no damage'
                for x, y, w, h in moving['damage']:
                    assert x >= 0 and y >= 0 and w > 0 and h > 0
                    assert x + w <= moving['width'] and y + h <= moving['height']
                counts.append(len(moving['damage']))
                client.capture_next(moving)
                deadline = time.monotonic() + 0.25
                while time.monotonic() < deadline:
                    client.roundtrip()
                    assert not moving['ready'] and not idle['ready'], 'Unsolicited capture frame'
                    time.sleep(0.02)
            print(f'2 DMA-BUF targets, {counts} repaint rectangles by window, '
                  '0 idle sibling frames, 0 CPU mappings or pixel reads in client')
            return

        repaint('second')

        def changed_to_green():
            client.roundtrip()
            if not second['ready']:
                return False
            b, g, r = pixel(second)
            if g > max(b, r):
                return True
            client.capture_next(second)
            return False

        wait_for(changed_to_green)
        assert second['damage'] and pixel(first) == first_pixel
        print(f'2 independent capture buffers, {len(second["damage"])} damage rectangles on repaint')
    finally:
        client.sock.close()


def exercise_managed_transient(start, request, root):
    show_child = root / 'show-managed-child'
    start('env', 'GDK_BACKEND=wayland', sys.executable, '-c', '''
import gi
from pathlib import Path
import sys
gi.require_version('Gtk', '3.0')
from gi.repository import GLib, Gtk

parent = Gtk.Window(title='Managed parent')
child = Gtk.Window(title='Managed child')
child.connect('destroy', lambda _: Gtk.main_quit())
parent.show()

def show_child():
    if not Path(sys.argv[1]).exists():
        return True
    child.set_transient_for(parent)
    child.show()
    return False

GLib.timeout_add(20, show_child)
Gtk.main()
''', str(show_child))

    def managed_windows():
        report = request({'action': 'list'})
        return {w['title']: w['id'] for w in report['windows'] if w['title'].startswith('Managed ')}

    parent = wait_for(lambda: managed_windows().get('Managed parent'))
    show_child.touch()
    child = wait_for(lambda: managed_windows().get('Managed child'))

    def parent_matches():
        report = request({'action': 'list'})
        return any(w['id'] == child and w['parent_id'] == parent
                   for w in report['app_window_controls']['windows'])

    wait_for(parent_matches)
    request({'action': 'close', 'id': parent})
    wait_for(lambda: managed_windows() == {'Managed child': child})
    report = request({'action': 'list'})
    assert next(w for w in report['app_window_controls']['windows'] if w['id'] == child)['parent_id'] is None
    request({'action': 'close', 'id': child})
    wait_for(lambda: not managed_windows())
    print('1 managed Wayland parent resolved, 1 child survived parent close')


def exercise(labwc, capture=False, render_node=None, report_virtgpu_resources=False):
    with ExitStack() as resources:
        directory = resources.enter_context(tempfile.TemporaryDirectory(prefix='limen-app-windows-'))
        gpu = GbmCaptureBuffers(render_node, resources) if render_node else None
        root = Path(directory)
        config = root / 'config'
        config.mkdir()
        (config / 'rc.xml').write_text('<labwc_config/>')
        env = dict(XDG_RUNTIME_DIR=directory, XDG_CONFIG_HOME=directory,
                   XDG_CACHE_HOME=directory, WLR_BACKENDS='headless',
                   WLR_RENDERER='gles2' if gpu else 'pixman',
                   WLR_HEADLESS_OUTPUTS='1', WAYLAND_DISPLAY='wayland-0', LIMEN_APP_WINDOWS='always')
        if render_node:
            env['WLR_RENDER_DRM_DEVICE'] = render_node
        log_path = root / 'compositor.log'
        try:
            with patch.dict(os.environ, env), log_path.open('w') as log, ExitStack() as owned:
                def start(*args):
                    child = subprocess.Popen(args, stdout=log, stderr=log)
                    owned.callback(stop, child)

                start(labwc, '-C', str(config))
                wait_for((root / 'wayland-0').is_socket)
                triggers = {}
                for name in ('first', 'second'):
                    terminal = ['foot', f'--app-id=limen.{name}', '--title=Same title']
                    if capture:
                        paint = 'printf "\033[?25l\033[%sm\033[2J\033[H" "$1"; '
                        trigger = root / f'paint-{name}'
                        if gpu or name == 'second':
                            triggers[name] = trigger
                            os.mkfifo(trigger)
                            paint += 'read -r _ < "$2"; printf "\033[42m\033[2J\033[H"; '
                        terminal += ['sh', '-c', paint + 'sleep 30', 'paint',
                                     '41' if name == 'first' else '44', str(trigger)]
                    else:
                        terminal += ['sleep', '30']
                    start(*terminal)

                start(sys.executable, str(GUEST_RUNTIME / 'limen-window-control'))
                endpoint = root / 'limen-windows.sock'
                wait_for(endpoint.is_socket)

                def request(message):
                    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
                        connection.settimeout(3)
                        connection.connect(str(endpoint))
                        connection.sendall(json.dumps(message).encode() + b'\n')
                        with connection.makefile('rb') as stream:
                            response = json.load(stream)
                    assert not response.get('error'), response
                    return response

                def listed():
                    return request({'action': 'list'})

                def two_windows():
                    result = listed()
                    return result if len(result['windows']) == 2 else None

                report = wait_for(two_windows)
                windows = {w['app_id']: w for w in report['windows']}
                assert all(w['title'] == 'Same title' for w in windows.values()), windows
                first = windows['limen.first']['id']
                second = windows['limen.second']['id']
                assert first != second
                version = report['app_window_controls']['version']
                assert version == 1
                if capture:
                    exercise_capture(request, windows, triggers, gpu,
                                     render_node if report_virtgpu_resources else None)

                def states():
                    return {w['id']: (w['minimized'], w['maximized'])
                            for w in listed()['app_window_controls']['windows']}

                for operation, expected in [('maximize', (False, True)), ('unmaximize', (False, False)),
                                            ('minimize', (True, False)), ('unminimize', (False, False))]:
                    request(dict(action='app-window-operation', version=version,
                                 id=second, operation=operation))
                    wait_for(lambda: states() == {first: (False, False), second: expected})
                assert report['app_window_controls']['activation_supported']
                for serial, target in enumerate((first, second), start=1):
                    reply = request(dict(action='app-window-activate', version=version,
                                         id=target, request_id=serial))
                    assert reply['app_window_activation'] == dict(
                        id=target, request_id=serial, active=True), reply
                    wait_for(lambda: [w['id'] for w in listed()['windows'] if w['active']] == [target])
                request(dict(action='close', id=second))
                wait_for(lambda: [w['id'] for w in listed()['windows']] == [first])
                print('2 toplevels, 4 state operations, 2 correlated focus receipts, 1 close')
                exercise_managed_transient(start, request, root)
        except Exception:
            print(log_path.read_text(), file=sys.stderr)
            raise


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('labwc')
    captures = parser.add_mutually_exclusive_group()
    captures.add_argument('--capture', action='store_true', help='check SHM pixels and damage')
    captures.add_argument('--gpu-capture', metavar='RENDER_NODE',
                          help='require GLES2 and DMA-BUF with no client pixel readback')
    parser.add_argument('--report-virtgpu-resources', action='store_true',
                        help='require a virtio-gpu render node and print each captured plane resource')
    args = parser.parse_args()
    if args.report_virtgpu_resources and not args.gpu_capture:
        parser.error('--report-virtgpu-resources requires --gpu-capture')
    exercise(args.labwc, capture=args.capture or args.gpu_capture is not None,
             render_node=args.gpu_capture, report_virtgpu_resources=args.report_virtgpu_resources)
