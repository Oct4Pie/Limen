"""Host-only check of the DMA-BUF fixture's Wayland wire layout."""

import array
import os
import socket
import struct
import tempfile
import unittest
from unittest.mock import patch

from tools.tests.app_windows_headless import send_dmabuf_plane, virtgpu_resource


class DmaBufWireTests(unittest.TestCase):
    def test_virtgpu_resource_uses_imported_gem_handle_and_reports_resource(self):
        def ioctl(fd, request, data):
            self.assertEqual(fd, 31)
            if request == 0xc00c642e:
                self.assertEqual(struct.unpack('=IIi', data), (0, 0, 52))
                data[:] = struct.pack('=IIi', 6, 0, 52)
            else:
                self.assertEqual(request, 0xc0106445)
                self.assertEqual(struct.unpack('=4I', data), (6, 0, 0, 0))
                data[:] = struct.pack('=4I', 6, 72, 4096, 3)

        with patch('fcntl.ioctl', side_effect=ioctl) as mocked:
            self.assertEqual(virtgpu_resource(31, 52), (72, 4096, 3))
        self.assertEqual(mocked.call_count, 2)

    def test_plane_add_sends_fd_out_of_band_and_modifier_as_two_words(self):
        with tempfile.TemporaryFile() as plane:
            client, server = socket.socketpair()
            with client, server:
                server.settimeout(1)
                send_dmabuf_plane(client, 19, 1, (plane.fileno(), 8192, 512),
                                  0x1020304050607080)
                data, ancillary, flags, _ = server.recvmsg(
                    28, socket.CMSG_SPACE(array.array('i').itemsize))
                self.assertEqual(flags & socket.MSG_CTRUNC, 0)
                [(level, kind, rights)] = ancillary
                self.assertEqual((level, kind), (socket.SOL_SOCKET, socket.SCM_RIGHTS))
                received, = struct.unpack('=i', rights)
                try:
                    self.assertEqual(os.fstat(received).st_ino, os.fstat(plane.fileno()).st_ino)
                    self.assertEqual(struct.unpack('=7I', data),
                                     (19, 28 << 16 | 1, 1, 8192, 512, 0x10203040, 0x50607080))
                finally:
                    os.close(received)
