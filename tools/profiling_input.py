"""Profiling controls through the existing host input path, window-only capture."""
from __future__ import annotations
import ctypes
import json
from pathlib import Path
import subprocess
import time
from validation_interaction import MacOSInteractionBackend, KEY_CODES


class NoWindowCapture:
    """Explicit nonvisual diagnostic; never manufactures a capture or input."""

    allow_capture_focus = False

    def __init__(self, directory: Path):
        self.directory = directory
        directory.mkdir(parents=True, exist_ok=True)

    def capture(self, name: str) -> None:
        with (self.directory / 'skipped-window-captures.jsonl').open('a') as stream:
            stream.write(json.dumps(dict(name=name, captured=False,
                                         reason='explicit background nonvisual diagnostic')) + '\n')


def backend(pid: int, directory: Path) -> MacOSInteractionBackend:
    directory.mkdir(parents=True, exist_ok=True)
    query = '''import CoreGraphics
for w in CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as! [[String:Any]] {
 if w[kCGWindowOwnerPID as String] as? Int == %d,
    w[kCGWindowName as String] as? String == "Limen" {
  print(w[kCGWindowNumber as String]!); break
 }
}''' % pid
    window = subprocess.check_output(["swift", "-e", query], text=True).strip()
    if not window.isdecimal():
        raise RuntimeError("no named Limen window belonging to the owned VMM")
    identity = directory / "window.txt"
    identity.write_text("target_window=" + window + "\n")
    return MacOSInteractionBackend(pid, directory, identity)


def key(b: MacOSInteractionBackend, name: str) -> None:
    KEY_CODES["f1"] = 122
    KEY_CODES["f2"] = 120
    KEY_CODES["f9"] = 101
    b.focus_window()
    try:
        b.key_event(name, True)
        time.sleep(.1)
    finally:
        # Focus can change during the hold. Reacquire the owned window before
        # releasing, rather than leaving its key held or sending to another app.
        b.focus_window()
        b.key_event(name, False)


def check_input_resize(b: MacOSInteractionBackend, key_name: str) -> None:
    """Capture input and host-window resize after the timing windows.

    Images still need human review: successful event delivery or an AX resize
    alone does not prove that the game handled either correctly.
    """
    original = b._native_window_bounds()
    if original is None:
        raise RuntimeError('owned window disappeared before interaction check')
    key(b, key_name)
    time.sleep(2)
    b.capture('input-response')
    key(b, key_name)

    def resize(width: int, height: int) -> None:
        b.focus_window()
        b._applescript(f'''tell application "System Events"
set matches to every process whose unix id is {b.pid}
if (count of matches) is not 1 then error "owned process missing"
tell item 1 of matches
set targets to every window whose name is "Limen"
if (count of targets) is not 1 then error "ambiguous owned window"
set size of item 1 of targets to {{{width}, {height}}}
end tell
end tell''')
        time.sleep(3)

    try:
        resize(1024, 640)
        b.capture('resized')
    finally:
        resize(original[2], original[3])
    b.capture('resize-restored')


def close(b: MacOSInteractionBackend) -> None:
    """Alt-F4 needs FlagsChanged; putting an Option flag on F4 is insufficient."""
    _guest_alt_chord(b, 118)


def cycle_guest_window(b: MacOSInteractionBackend) -> None:
    """Send Alt-Tab inside the owned guest for an explicit occlusion probe."""
    _guest_alt_chord(b, 48)


def _guest_alt_chord(b: MacOSInteractionBackend, code: int) -> None:
    b.focus_window()
    b._require_frontmost()
    b.wait_for_clean_modifiers()
    b.cg.CGEventSetType.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
    b.cg.CGEventSetType.restype = None
    source = b.cg.CGEventSourceCreate(-1)
    if not source:
        raise RuntimeError("could not create private input source")
    def post(code: int, down: bool, flags: int, event_type: int) -> None:
        b.focus_window()
        b._require_frontmost()
        event = b.cg.CGEventCreateKeyboardEvent(source, code, down)
        if not event:
            raise RuntimeError("could not create keyboard event")
        try:
            b.cg.CGEventSetType(event, event_type)
            b.cg.CGEventSetFlags(event, flags)
            b.cg.CGEventPost(b._HID_EVENT_TAP, event)
        finally:
            b.cf.CFRelease(event)
        time.sleep(.15)
    try:
        post(58, True, 1 << 19, 12)
        post(code, True, 1 << 19, 10)
        post(code, False, 1 << 19, 11)
    finally:
        try:
            post(58, False, 0, 12)
        finally:
            b.cf.CFRelease(source)
