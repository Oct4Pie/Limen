#!/usr/bin/env python3
"""Reject diagnostic graphics profiles that the running guest cannot prove.

This runs inside the guest after Xorg is ready.  It deliberately checks the
resolved Mesa renderer and Vulkan device instead of trusting an installed
package or a host-side Vulkan version string.
"""

from __future__ import annotations

import argparse
import ctypes as c
import glob
import os
import pathlib
import subprocess
import sys


DRI_DIRECTORY = pathlib.Path("/usr/lib/aarch64-linux-gnu/dri")
VIRTIO_ICD = pathlib.Path("/usr/share/vulkan/icd.d/virtio_icd.json")
LAVAPIPE_ICD = pathlib.Path("/usr/share/vulkan/icd.d/lvp_icd.json")
WINE_D3D = "/opt/asterion/proton/files/lib/wine/*-windows/wined3d.dll"

PROFILE_REQUIREMENTS = {
    "wined3d-gl": ("virtio_gpu_dri.so", "wined3d.dll"),
    "wined3d-llvmpipe": ("swrast_dri.so", "wined3d.dll"),
    "opengl-virgl": ("virtio_gpu_dri.so",),
    "opengl-software": ("swrast_dri.so",),
    "vulkan-software": ("lvp_icd.json",),
    "opengl-zink-moltenvk": ("zink_dri.so", "virtio_icd.json"),
    "opengl-zink-kosmickrisp": ("zink_dri.so", "virtio_icd.json"),
}


def fail(reason: str) -> None:
    print(f"ASTERION_GRAPHICS_PREFLIGHT_REJECTED:{reason}")
    raise SystemExit(1)


def require_static(profile: str, qualified_lane: str | None) -> None:
    missing: list[str] = []
    for requirement in PROFILE_REQUIREMENTS[profile]:
        if requirement == "wined3d.dll":
            if not glob.glob(WINE_D3D):
                missing.append(requirement)
        elif requirement == "lvp_icd.json":
            if not LAVAPIPE_ICD.is_file():
                missing.append(requirement)
        elif requirement == "virtio_icd.json":
            if not VIRTIO_ICD.is_file():
                missing.append(requirement)
        elif not (DRI_DIRECTORY / requirement).is_file():
            missing.append(requirement)
    if missing:
        fail(f"{profile}:missing:" + ",".join(missing))

    if profile.startswith("opengl-zink-"):
        expected_lane = profile.removeprefix("opengl-zink-")
        if qualified_lane != expected_lane:
            fail(f"{profile}:vulkan-lane-unqualified")


class XVisualInfo(c.Structure):
    _fields_ = [
        ("visual", c.c_void_p),
        ("visualid", c.c_ulong),
        ("screen", c.c_int),
        ("depth", c.c_int),
        ("class_", c.c_int),
        ("red_mask", c.c_ulong),
        ("green_mask", c.c_ulong),
        ("blue_mask", c.c_ulong),
        ("colormap_size", c.c_int),
        ("bits_per_rgb", c.c_int),
    ]


class XSetWindowAttributes(c.Structure):
    _fields_ = [
        ("background_pixmap", c.c_ulong),
        ("background_pixel", c.c_ulong),
        ("border_pixmap", c.c_ulong),
        ("border_pixel", c.c_ulong),
        ("bit_gravity", c.c_int),
        ("win_gravity", c.c_int),
        ("backing_store", c.c_int),
        ("backing_planes", c.c_ulong),
        ("backing_pixel", c.c_ulong),
        ("save_under", c.c_int),
        ("event_mask", c.c_long),
        ("do_not_propagate_mask", c.c_long),
        ("override_redirect", c.c_int),
        ("colormap", c.c_ulong),
        ("cursor", c.c_ulong),
    ]


def gl_string(lib_gl: c.CDLL, token: int) -> str:
    lib_gl.glGetString.argtypes = [c.c_uint]
    lib_gl.glGetString.restype = c.c_char_p
    value = lib_gl.glGetString(token)
    if not value:
        return ""
    return value.decode("utf-8", errors="replace")


def query_gl() -> dict[str, str]:
    """Create a tiny legacy GLX context and report the guest-visible driver."""
    lib_x11 = c.CDLL("libX11.so.6")
    lib_gl = c.CDLL("libGL.so.1")
    lib_x11.XOpenDisplay.argtypes = [c.c_char_p]
    lib_x11.XOpenDisplay.restype = c.c_void_p
    display = lib_x11.XOpenDisplay(None)
    if not display:
        raise RuntimeError("cannot open DISPLAY")

    visual = window = context = None
    try:
        lib_x11.XDefaultScreen.argtypes = [c.c_void_p]
        lib_x11.XDefaultScreen.restype = c.c_int
        screen = lib_x11.XDefaultScreen(display)
        attributes = (c.c_int * 2)(4, 0)  # GLX_RGBA; no presentation requirement.
        lib_gl.glXChooseVisual.argtypes = [c.c_void_p, c.c_int, c.POINTER(c.c_int)]
        lib_gl.glXChooseVisual.restype = c.POINTER(XVisualInfo)
        visual = lib_gl.glXChooseVisual(display, screen, attributes)
        if not visual:
            raise RuntimeError("glXChooseVisual failed")

        lib_x11.XRootWindow.argtypes = [c.c_void_p, c.c_int]
        lib_x11.XRootWindow.restype = c.c_ulong
        root = lib_x11.XRootWindow(display, screen)
        lib_x11.XCreateColormap.argtypes = [c.c_void_p, c.c_ulong, c.c_void_p, c.c_int]
        lib_x11.XCreateColormap.restype = c.c_ulong
        colormap = lib_x11.XCreateColormap(display, root, visual.contents.visual, 0)
        window_attributes = XSetWindowAttributes(colormap=colormap)
        lib_x11.XCreateWindow.argtypes = [
            c.c_void_p, c.c_ulong, c.c_int, c.c_int, c.c_uint, c.c_uint, c.c_uint,
            c.c_int, c.c_uint, c.c_void_p, c.c_ulong, c.POINTER(XSetWindowAttributes),
        ]
        lib_x11.XCreateWindow.restype = c.c_ulong
        window = lib_x11.XCreateWindow(
            display, root, 0, 0, 1, 1, 0, visual.contents.depth, 1,
            visual.contents.visual, 1 << 13, c.byref(window_attributes),
        )
        if not window:
            raise RuntimeError("XCreateWindow failed")

        lib_gl.glXCreateContext.argtypes = [c.c_void_p, c.POINTER(XVisualInfo), c.c_void_p, c.c_int]
        lib_gl.glXCreateContext.restype = c.c_void_p
        context = lib_gl.glXCreateContext(display, visual, None, True)
        if not context:
            raise RuntimeError("glXCreateContext failed")
        lib_gl.glXMakeCurrent.argtypes = [c.c_void_p, c.c_ulong, c.c_void_p]
        lib_gl.glXMakeCurrent.restype = c.c_int
        if not lib_gl.glXMakeCurrent(display, window, context):
            raise RuntimeError("glXMakeCurrent failed")
        return {
            "vendor": gl_string(lib_gl, 0x1F00),
            "renderer": gl_string(lib_gl, 0x1F01),
            "version": gl_string(lib_gl, 0x1F02),
            "extensions": gl_string(lib_gl, 0x1F03),
        }
    finally:
        if context:
            lib_gl.glXMakeCurrent(display, 0, None)
            lib_gl.glXDestroyContext.argtypes = [c.c_void_p, c.c_void_p]
            lib_gl.glXDestroyContext(display, context)
        if window:
            lib_x11.XDestroyWindow.argtypes = [c.c_void_p, c.c_ulong]
            lib_x11.XDestroyWindow(display, window)
        if visual:
            lib_x11.XFree.argtypes = [c.c_void_p]
            lib_x11.XFree(visual)
        lib_x11.XCloseDisplay.argtypes = [c.c_void_p]
        lib_x11.XCloseDisplay(display)


def expected_renderer(profile: str) -> str | None:
    if profile in {"wined3d-gl", "opengl-virgl"}:
        return "virgl"
    if profile in {"opengl-software", "wined3d-llvmpipe"}:
        return "llvmpipe"
    if profile.startswith("opengl-zink-"):
        return "zink"
    return None


def query_lavapipe() -> None:
    result = subprocess.run(
        ("vulkaninfo", "--summary"),
        check=False,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=15,
    )
    if result.returncode:
        fail(f"vulkan-software:vulkaninfo:{result.returncode}")
    summary = result.stdout
    device_lines = [line.strip() for line in summary.splitlines() if "GPU" in line]
    for line in device_lines:
        print(f"ASTERION_VULKAN_SOFTWARE_DEVICE:{line}")
    if "llvmpipe" not in summary.lower() or "cpu" not in summary.lower():
        fail("vulkan-software:unexpected-device")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--profile", required=True, choices=PROFILE_REQUIREMENTS)
    parser.add_argument(
        "--qualified-vulkan-lane",
        choices=("moltenvk", "kosmickrisp"),
        help="host-selected lane that has independently passed its guest capability gate",
    )
    parser.add_argument(
        "--check-gl",
        action="store_true",
        help="create a guest GLX context and verify the selected renderer",
    )
    args = parser.parse_args()

    require_static(args.profile, args.qualified_vulkan_lane)
    if args.profile == "vulkan-software":
        query_lavapipe()
    renderer = expected_renderer(args.profile)
    if args.check_gl and renderer:
        try:
            observed = query_gl()
        except OSError as error:
            fail(f"{args.profile}:gl-loader:{error}")
        except RuntimeError as error:
            fail(f"{args.profile}:gl-context:{error}")
        print(f"ASTERION_GL_VENDOR:{observed['vendor']}")
        print(f"ASTERION_GL_RENDERER:{observed['renderer']}")
        print(f"ASTERION_GL_VERSION:{observed['version']}")
        print(f"ASTERION_GL_EXTENSIONS:{observed['extensions']}")
        if renderer not in observed["renderer"].lower():
            fail(f"{args.profile}:unexpected-renderer:{observed['renderer']}")
    print(f"ASTERION_GRAPHICS_PREFLIGHT_OK:{args.profile}")


if __name__ == "__main__":
    main()
