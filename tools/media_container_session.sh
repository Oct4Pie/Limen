#!/bin/sh
# Isolated display/audio for build-time media controls, never the host desktop.
set -eu
session=$(mktemp -d /tmp/limen-media-session.XXXXXX)
export XDG_RUNTIME_DIR="$session" DISPLAY=:99
Xvfb "$DISPLAY" -screen 0 1024x768x24 >"$session/xvfb.log" 2>&1 &
display_pid=$!
trap 'kill -TERM "$display_pid" 2>/dev/null || true; wait "$display_pid" 2>/dev/null || true; rm -rf "$session"' EXIT
dbus-run-session sh -ec '
    # The guest launcher uses its null sink when there is no sound device.
    # Its PipeWire settings keep the data loop on the same schedule as a guest.
    XDG_CACHE_HOME="$XDG_RUNTIME_DIR" python3 /limen-audio-session &
    audio_pid=$!
    trap '\''kill -TERM "$audio_pid" 2>/dev/null || true; wait "$audio_pid" || true'\'' EXIT
    for attempt in $(seq 1 100); do
        if test -s "$XDG_RUNTIME_DIR/limen-audio.ready"; then break; fi
        if ! kill -0 "$audio_pid" 2>/dev/null; then break; fi
        sleep .1
    done
    if ! grep -qx silent "$XDG_RUNTIME_DIR/limen-audio.ready"; then
        echo "The media test audio session did not start its null sink" >&2
        tail -n 20 "$XDG_RUNTIME_DIR"/limen/log/*.log >&2 || true
        exit 1
    fi
    PYTHONPATH=/opt/limen/media python3 -c "
import json, os, sys
from media_audio_monitor import desktop_scheduling
scheduling = desktop_scheduling(os.environ)
print(json.dumps(scheduling), flush=True)
sys.exit(0 if scheduling[\"passed\"] else 1)
"
    "$@"
' sh "$@"
