#!/usr/bin/env bash
# Run after cargo build --release. Uses the same private Mutter desktop as the screenshot script.
set -euo pipefail
cd "$(dirname "$0")/.."

tests/run-isolated-desktop.sh bash -seu <<'DESKTOP'
export TMPDIR="$XDG_RUNTIME_DIR" LIBGL_ALWAYS_SOFTWARE=1 ETHERISUB_DEBUG=1
printf '1\n00:00:00,000 --> 00:00:04,000\nCaption\n' >"$TMPDIR/caption.srt"
ffmpeg -v error -f lavfi -i color=blue:s=640x360:d=5 -i "$TMPDIR/caption.srt" \
    -map 0:v -map 1:s -map 1:s -c:v mpeg4 -c:s srt \
    -metadata:s:s:0 title=Alpha -metadata:s:s:1 title=Bravo "$TMPDIR/demo.mkv"
echo '{"version":1,"fps":25,"media":"demo.mkv","cues":[]}' >"$TMPDIR/check.json"

pipewire >"$TMPDIR/pipewire.log" 2>&1 &
audio=$!
wireplumber >"$TMPDIR/wireplumber.log" 2>&1 &
session=$!
mutter --headless --wayland --no-x11 --virtual-monitor 1440x960 \
    --wayland-display "$WAYLAND_DISPLAY" >"$TMPDIR/mutter.log" 2>&1 &
compositor=$!
trap 'kill ${app:-} "$compositor" "$session" "$audio" 2>/dev/null || true; wait || true' EXIT
for _ in {1..100}; do
    [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
    sleep 0.1
done
target/release/etherisub open "$TMPDIR/check.json" &
app=$!
for _ in {1..150}; do
    kill -0 "$app"
    grep -q 'media.first_frame' "$TMPDIR"/etherisub-debug-*.log 2>/dev/null && break
    sleep 0.1
done

python3 - <<'PY'
import os
import subprocess
import time
from pathlib import Path

import cairo
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
remote = "org.gnome.Mutter.RemoteDesktop"
cast = "org.gnome.Mutter.ScreenCast"


def call(service, path, interface, method, signature=None, *args):
    params = GLib.Variant(signature, args) if signature else None
    return bus.call_sync(service, path, interface, method, params, None, 0, 5000, None).unpack()


session, = call(remote, "/org/gnome/Mutter/RemoteDesktop", remote, "CreateSession")
sid, = call(remote, session, "org.freedesktop.DBus.Properties", "Get",
            "(ss)", remote + ".Session", "SessionId")
screen, = call(cast, "/org/gnome/Mutter/ScreenCast", cast, "CreateSession",
               "(a{sv})", {"remote-desktop-session-id": GLib.Variant("s", sid)})
stream, = call(cast, screen, cast + ".Session", "RecordMonitor", "(sa{sv})", "", {})


def send(method, *args):
    call(remote, session, remote + ".Session", method, *args)


def click(x, y, button):
    send("NotifyPointerMotionAbsolute", "(sdd)", stream, x, y)
    time.sleep(0.15)
    for pressed in (True, False):
        send("NotifyPointerButton", "(ib)", button, pressed)
    time.sleep(0.4)


def menu_region():
    # The Select All row extends below the two tracks, clear of the blinking caret.
    path = Path(os.environ["TMPDIR"]) / "frame.png"
    subprocess.run(["python3", "scripts/readme-screenshot.py", "capture", path], check=True)
    image = cairo.ImageSurface.create_from_png(str(path))
    data = image.get_data()
    stride = image.get_stride()
    return b"".join(data[y * stride + 564 * 4:y * stride + 686 * 4] for y in range(738, 760))


send("Start")
time.sleep(1)
click(510, 606, 273)  # Activate the editor.
click(514, 606, 272)  # Open Subtitles.
before = menu_region()
click(556, 640, 273)  # Search field.
menu = menu_region()
assert menu != before, "Right-click did not open the text menu"
click(580, 670, 272)  # Disabled Copy overlaps the first track.
assert menu_region() == menu, "Click reached the underlying track"
click(601, 748, 272)  # Select All, outside the track popup.
assert menu_region() == before, "Text menu did not close"
click(556, 640, 273)
assert menu_region() == menu, "Search field was dismissed with its menu"
send("Stop")
PY
kill -0 "$app"
printf 'Subtitle search menu opened, handled clicks and reopened.\n'
DESKTOP
