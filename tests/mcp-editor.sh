#!/usr/bin/env bash
# Run after cargo build on a Linux host with Mutter, PipeWire, PyGObject and FFmpeg.
set -euo pipefail
cd "$(dirname "$0")/.."

export GIO_USE_VFS=local
tests/run-isolated-desktop.sh bash -seu <<'DESKTOP'
export TMPDIR="$XDG_RUNTIME_DIR" LIBGL_ALWAYS_SOFTWARE=1 ETHERISUB_DEBUG=1
export HOME="$TMPDIR/home" CODEX_HOME="$TMPDIR/home/.codex"
mkdir -p "$CODEX_HOME"
printf '# isolated test\n' >"$CODEX_HOME/config.toml"
ffmpeg -nostdin -v error -f lavfi -i color=red:s=240x240:d=16 \
    -f lavfi -i testsrc2=s=320x180:d=16 -f lavfi -i sine=frequency=550:duration=16 \
    -map 0:v -map 1:v -map 2:a -disposition:v:0 0 -disposition:v:1 default \
    -c:v mpeg4 -c:a aac "$TMPDIR/demo.mp4"
cat > "$TMPDIR/test.json" <<'JSON'
{"version":1,"fps":25,"media":"demo.mp4","cues":[
    {"id":1,"start":1,"end":3,"text":"First"},
    {"id":2,"start":7,"end":9,"text":"Second"}
]}
JSON
target/debug/etherisub convert "$TMPDIR/test.json" "$TMPDIR/test.ether"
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
target/debug/etherisub open "$TMPDIR/test.ether" &
app=$!
for _ in {1..450}; do
    kill -0 "$app"
    grep -q 'media.waveform.ready' "$TMPDIR"/etherisub-debug-*.log 2>/dev/null && break
    sleep 0.1
done
grep -q 'media.waveform.ready' "$TMPDIR"/etherisub-debug-*.log || {
    tail -20 "$TMPDIR"/etherisub-debug-*.log >&2
    exit 1
}

python3 - <<'PY'
import base64
import io
import json
import os
import subprocess
import time
import tomllib
import wave
from pathlib import Path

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


def key(code, down):
    send("NotifyKeyboardKeycode", "(ub)", code, down)
    time.sleep(0.1)


def tap(code, ctrl=False):
    if ctrl:
        key(29, True)
    key(code, True)
    key(code, False)
    if ctrl:
        key(29, False)
    time.sleep(0.5)


def click(x, y, modifier=None, end=None):
    if modifier:
        key(modifier, True)
    send("NotifyPointerMotionAbsolute", "(sdd)", stream, x, y)
    time.sleep(0.2)
    send("NotifyPointerButton", "(ib)", 272, True)
    if end is not None:
        time.sleep(0.2)
        send("NotifyPointerMotionAbsolute", "(sdd)", stream, end, y)
        time.sleep(0.2)
    send("NotifyPointerButton", "(ib)", 272, False)
    if modifier:
        key(modifier, False)
    time.sleep(0.5)


def wait_for(predicate, description):
    deadline = time.monotonic() + 8
    while not predicate():
        if time.monotonic() > deadline:
            raise TimeoutError(description)
        time.sleep(0.1)


def open_settings():
    tap(51, ctrl=True)
    # Mutter needs to map the separate Settings window before pointer input.
    time.sleep(1.5)


send("Start")
time.sleep(1)
click(310, 700)
tap(31, ctrl=True)  # Establish keyboard focus on the virtual desktop.
open_settings()
endpoint = Path(os.environ["XDG_CONFIG_HOME"]) / "etherisub/mcp.json"
assert not endpoint.exists()
click(545, 400)
wait_for(endpoint.exists, "MCP access did not start")
assert endpoint.stat().st_mode & 0o077 == 0
click(850, 473)
config_path = Path.home() / ".codex/config.toml"
wait_for(lambda: "etherisub" in config_path.read_text(), "MCP registration failed")
config = tomllib.loads(config_path.read_text())
server = config["mcp_servers"]["etherisub"]
tap(1)
temp = Path(os.environ["TMPDIR"])


def request(method, **params):
    message = dict(jsonrpc="2.0", id=1, method=method, params=params)
    client.stdin.write(json.dumps(message) + "\n")
    client.stdin.flush()
    return json.loads(client.stdout.readline())["result"]


def tool(name, **args):
    return request("tools/call", name=name, arguments=args)


def project():
    return json.loads(tool("project")["content"][0]["text"])


with subprocess.Popen([server["command"], *server["args"]], text=True,
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE) as client:
    request("initialize", protocolVersion="2025-11-25", capabilities={},
            clientInfo={"name": "test", "version": "1"})
    client.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
    assert {t["name"] for t in request("tools/list")["tools"]} >= {
        "project", "edit_subtitles", "audio_clip", "video_clip", "video_stream"
    }
    state = project()
    assert state["total"] == 2
    assert state["media"]["video_track"] == 1 and state["media"]["audio_track"] == 2
    click(310, 700)
    click(478, 702, 42, 566)  # Shift
    created = project()
    assert created["selected"] == [3]
    assert [(c["start"], c["end"]) for c in created["cues"]] == [(1, 3), (4, 5), (7, 9)]
    click(308, 700, 29, 126)  # Ctrl
    moved = project()
    assert [(c["start"], c["end"]) for c in moved["cues"]] == [(0, 2), (4, 5), (7, 9)]
    ops = [dict(op="update", id=3, text="New"), dict(op="merge", ids=[1, 3])]
    assert tool("edit_subtitles", revision=created["revision"], operations=ops)["isError"]
    tool("edit_subtitles", revision=moved["revision"], operations=ops)
    assert project()["cues"][0]["text"] == "First\nNew"
    tap(44, ctrl=True)
    assert project()["cues"] == moved["cues"]

    audio = tool("audio_clip", start=2, duration=1)["content"][1]
    with wave.open(io.BytesIO(base64.b64decode(audio["data"]))) as wav:
        assert wav.getframerate() == wav.getnframes() == 16000
        assert any(wav.readframes(16000))
    clip = tool("video_clip", start=3, duration=1)["content"][1]["resource"]
    assert clip["mimeType"] == "video/mp4"
    (temp / "clip.mp4").write_bytes(base64.b64decode(clip["blob"]))
    probe = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v",
                                     "-show_entries", "stream=width,height", "-of", "json",
                                     temp / "clip.mp4"])
    assert json.loads(probe)["streams"] == [{"width": 640, "height": 360}]
    subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-i", temp / "clip.mp4",
                    "-map", "0:v", "-map", "0:a", "-f", "null", "-"], check=True)
    data = bytearray()
    args = {"length": 65536}
    while True:
        info, part = tool("video_stream", **args)["content"]
        meta = json.loads(info["text"])
        assert meta["offset"] == len(data)
        data.extend(base64.b64decode(part["resource"]["blob"]))
        if meta["next_offset"] is None:
            break
        args = {"offset": meta["next_offset"], "stream": meta["stream"]}
    assert data == (temp / "demo.mp4").read_bytes()
    open_settings()
    click(545, 400)
    wait_for(lambda: not endpoint.exists(), "MCP access did not stop")
    assert tool("project")["isError"]
send("Stop")
PY
kill -0 "$app"
echo "MCP registration, waveform edits, undo, media and access revocation passed."
DESKTOP
