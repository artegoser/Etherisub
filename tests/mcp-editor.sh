#!/usr/bin/env bash
# Run after cargo build on a Linux host with Mutter, PipeWire, PyGObject, espeak-ng and FFmpeg.
set -euo pipefail
cd "$(dirname "$0")/.."

export GIO_USE_VFS=local
tests/run-isolated-desktop.sh bash -seu <<'DESKTOP'
export TMPDIR="$XDG_RUNTIME_DIR" LIBGL_ALWAYS_SOFTWARE=1 ETHERISUB_DEBUG=1
export HOME="$TMPDIR/home" CODEX_HOME="$TMPDIR/home/.codex"
mkdir -p "$CODEX_HOME"
printf '# isolated test\n' >"$CODEX_HOME/config.toml"
espeak-ng -w "$TMPDIR/voice.wav" "This is a recording for testing the subtitle editor."
ffmpeg -nostdin -v error -f lavfi -i color=red:s=240x240:d=16 \
    -f lavfi -i "testsrc2=s=320x180:d=16,drawbox=color=black:t=fill:enable='gte(t,12)'" \
    -f lavfi -i sine=frequency=550:duration=7 -i "$TMPDIR/voice.wav" \
    -filter_complex "[3:a]adelay=10000,apad=whole_dur=16[voice];[2:a][voice]amix[a]" \
    -map 0:v -map 1:v -map "[a]" -disposition:v:0 0 -disposition:v:1 default \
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
trap 'kill "$compositor" "$session" "$audio" 2>/dev/null || true; wait || true' EXIT
for _ in {1..100}; do
    [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
    sleep 0.1
done
gdbus wait --session --timeout 10 org.gnome.Mutter.RemoteDesktop
python3 - <<'PY'
import atexit
import array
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
    deadline = time.monotonic() + 20
    while not predicate():
        if time.monotonic() > deadline:
            raise TimeoutError(description)
        time.sleep(0.1)


def open_settings():
    tap(51, ctrl=True)
    # Mutter needs to map the separate Settings window before pointer input.
    time.sleep(1.5)


temp = Path(os.environ["TMPDIR"])
endpoint = Path(os.environ["XDG_CONFIG_HOME"]) / "etherisub/mcp.json"


def launch(name="test.ether"):
    existing = set(temp.glob("etherisub-debug-*.log"))
    app = subprocess.Popen(["target/debug/etherisub", "open", temp / name])
    atexit.register(app.terminate)
    wait_for(lambda: any("media.waveform.ready" in log.read_text()
                         for log in set(temp.glob("etherisub-debug-*.log")) - existing),
             "Editor did not load test media")
    time.sleep(1)
    return app


def close_editor():
    click(1423, 17)
    assert app.wait(timeout=10) == 0
    assert not endpoint.exists()


send("Start")
app = launch()
click(310, 700)
tap(31, ctrl=True)  # Establish keyboard focus on the virtual desktop.
open_settings()
assert not endpoint.exists()
click(545, 425)
wait_for(endpoint.exists, "MCP access did not start")
assert endpoint.stat().st_mode & 0o077 == 0
click(850, 498)
config_path = Path.home() / ".codex/config.toml"
wait_for(lambda: "etherisub" in config_path.read_text(), "MCP registration failed")
config = tomllib.loads(config_path.read_text())
server = config["mcp_servers"]["etherisub"]
assert server["env"]["XDG_CONFIG_HOME"] == os.environ["XDG_CONFIG_HOME"]
tap(1)


def request(method, **params):
    message = dict(jsonrpc="2.0", id=1, method=method, params=params)
    client.stdin.write(json.dumps(message) + "\n")
    client.stdin.flush()
    return json.loads(client.stdout.readline())["result"]


def tool(tool_name, **args):
    return request("tools/call", name=tool_name, arguments=args)


def project():
    result = tool("project")
    assert not result.get("isError"), result
    return json.loads(result["content"][0]["text"])


def invoke(tool_name, **args):
    result = tool(tool_name, **args)
    assert not result.get("isError"), result
    return json.loads(result["content"][0]["text"])


def rendered(blocks, suffix):
    info = json.loads(blocks[0]["text"])
    path = Path(info["path"])
    assert path.is_absolute() and path.is_relative_to(temp)
    assert path.suffix == suffix and path.is_file()
    assert path.parent.stat().st_mode & 0o077 == 0
    return path


def pixels(source, at, track):
    return subprocess.check_output(["ffmpeg", "-v", "error", "-ss", str(at), "-i", source,
                                    "-map", track, "-frames:v", "1", "-pix_fmt", "rgb24",
                                    "-f", "rawvideo", "-"])


with subprocess.Popen([server["command"], *server["args"]], text=True,
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE) as client:
    request("initialize", protocolVersion="2025-11-25", capabilities={},
            clientInfo={"name": "test", "version": "1"})
    client.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
    schemas = {t["name"]: t["inputSchema"] for t in request("tools/list")["tools"]}
    assert schemas.keys() >= {
        "project", "edit_subtitles", "audio_clip", "video_clip", "video_stream", "video_frame",
        "get_subtitles", "seek", "select", "undo", "redo", "save"
    }
    assert schemas["video_clip"]["properties"]["duration"]["maximum"] >= 15
    for name in ("video_clip", "video_frame"):
        assert schemas[name]["properties"]["subtitles"]["default"] is False
        assert schemas[name]["properties"]["tiled"]["default"] is False
    state = project()
    assert state["total"] == 2
    assert set(state["capabilities"]) == schemas.keys()
    assert [(t["index"],t["codec"].lower()) for t in state["media"]["audio_tracks"]] == [(2,"aac")], state
    assert state["markers"] == []
    assert invoke("get_context", id=2)["cues"] == state["cues"]
    assert invoke("analyze_subtitles", max_gap=3)["results"][0]["issues"] == ["Long gap"]
    assert state["media"]["video_track"] == 1 and state["media"]["audio_track"] == 2
    click(310, 700)
    click(478, 702, 42, 566)  # Shift
    created = project()
    assert created["selected"] == [3]
    assert [(c["start"], c["end"]) for c in created["cues"]] == [(1, 3), (4, 5), (7, 9)], created
    click(308, 700, 29, 126)  # Ctrl
    moved = project()
    assert [(c["start"], c["end"]) for c in moved["cues"]] == [(0, 2), (4, 5), (7, 9)]
    ops = [dict(op="update", id=3, text="New"), dict(op="merge", ids=[1, 3])]
    assert tool("edit_subtitles", revision=created["revision"], operations=ops)["isError"]
    baseline = moved["revision"]
    preview = invoke("edit_subtitles", revision=baseline, dry_run=True, operations=ops)
    assert tool("edit_subtitles", revision=baseline, dry_run=True,
                operations=ops + [dict(op="delete", ids=[999])])["isError"]
    assert project() == moved
    actual = invoke("edit_subtitles", revision=baseline, operations=ops)
    assert actual["ids"] == preview["ids"]
    assert invoke("project_diff", since=baseline) == dict(preview["diff"],revision=actual["revision"])
    assert tool("project_diff", since="missing")["isError"]
    assert project()["cues"][0]["text"] == "First\nNew"
    tap(44, ctrl=True)
    undone = project()
    assert undone["cues"] == moved["cues"] and undone["revision"] != moved["revision"]
    rev = undone["revision"]
    for action in ["undo", "redo", "save"]:
        assert tool(action, revision=created["revision"])["isError"]
    redone = invoke("redo", revision=rev)
    assert project()["cues"][0]["text"] == "First\nNew"
    rev = invoke("undo", revision=redone["revision"])["revision"]
    assert project()["cues"] == moved["cues"]
    assert invoke("seek", time=1.2)["playhead"] == project()["playhead"] == 1.2
    assert tool("seek", time=-2)["isError"]
    assert invoke("select", ids=[1], revision=rev)["selected"] == [1]
    invoke("select", ids=[1, 2], revision=rev)
    assert project()["selected"] == [1, 2]
    assert tool("select", ids=[1, 999], revision=rev)["isError"]
    assert invoke("get_subtitles", selected=True)["total"] == 2
    found = invoke("get_subtitles", start=6, end=8, selected=True, ids=[2], text="SeCoNd")
    assert found["cues"] == [moved["cues"][-1]] and found["revision"] == rev
    assert invoke("select", ids=[], revision=rev)["selected"] == []
    assert project()["revision"] == rev
    # Open File once, then cross the menu bar using only pointer motion.
    click(143, 17)
    for x in (190, 252, 320, 190):  # Edit, Project, View, Edit
        send("NotifyPointerMotionAbsolute", "(sdd)", stream, x, 17)
        time.sleep(0.15)
    click(246, 113)  # Edit > Toggle marker at playhead
    marked = project()
    assert marked["markers"] == [1.2], marked
    assert invoke("project_diff", since=rev)["markers"]["after"] == [1.2]
    assert marked["revision"] != rev and marked["cues"] == moved["cues"]
    for action in ["undo", "redo", "save"]:
        stale = tool(action, revision=rev)
        assert stale["isError"] and "changed" in stale["content"][0]["text"], stale
    assert project()["revision"] == marked["revision"]
    rev = invoke("undo", revision=marked["revision"])["revision"]
    assert tool("redo", revision=marked["revision"])["isError"]
    rev = invoke("redo", revision=rev)["revision"]
    rev = invoke("undo", revision=rev)["revision"]
    original = invoke("get_styles", id=1)["cue"]
    invoke("select", ids=[2, 3], revision=rev)
    rev = invoke("edit_styles", revision=rev, name="Review", from_id=1)["revision"]
    rev = invoke("edit_subtitles", revision=rev,
                 operations=[dict(op="update", id=1, style="Review")])["revision"]
    assert project()["selected"] == [2, 3]
    assert tool("edit_styles", revision=rev, name="Review", font="Bad",
                values=dict(opacity=2))["isError"]
    assert invoke("get_styles", id=1)["cue"]["effective"] == original["effective"]
    rev = invoke("edit_styles", revision=rev, name="Review", font="Serif", alignment="top_right",
                 margins=[5,7,9], values=dict(outline=5,fill_color=[1,2,3]))["revision"]
    assert project()["selected"] == [2, 3]
    styles = invoke("get_styles", id=1)
    assert styles["cue"]["effective"] == styles["styles"]["Review"]
    assert styles["cue"]["effective"]["alignment"] == "top_right"
    keys = [dict(property="x",at=0,value=0.25),dict(property="x",at=1,value=0.75)]
    assert tool("edit_keyframes", revision=rev, id=1, keys=keys+[dict(property="x",at=9)])["isError"]
    updated = invoke("edit_keyframes", revision=rev, id=1, keys=keys)
    assert project()["selected"] == [2, 3]
    assert invoke("project_diff", since=rev)["changed"][0]["tracks_changed"]
    assert len(invoke("get_styles", id=1)["cue"]["tracks"]["x"]["keys"]) == 2
    rev = updated["revision"]
    for _ in range(4):
        rev = invoke("undo", revision=rev)["revision"]
    assert invoke("get_styles", id=1)["cue"] == original
    assert "Review" not in project()["styles"]
    print("Atomic styles, animated tracks and undo passed",flush=True)
    pin = invoke("checkpoint", revision=rev)["checkpoint"]
    for text in ("One","Two"):
        invoke("edit_subtitles", revision=project()["revision"],
               operations=[dict(op="update", id=1, text=text)])
    changed_rev = project()["revision"]
    assert tool("restore_checkpoint", revision=rev, checkpoint=pin)["isError"]
    assert tool("restore_checkpoint", revision=changed_rev, checkpoint="foreign")["isError"]
    rev = invoke("restore_checkpoint", revision=changed_rev, checkpoint=pin)["revision"]
    assert project()["cues"] == moved["cues"]
    rev = invoke("undo", revision=rev)["revision"]
    assert project()["cues"][0]["text"] == "Two"
    rev = invoke("redo", revision=rev)["revision"]
    assert project()["cues"] == moved["cues"]
    assert tool("save", revision=rev, path="/bad")["isError"]
    assert invoke("save", revision=rev)["saved"]
    assert not project()["dirty"] and project()["revision"] != rev
    before_exit = rendered(tool("audio_clip", start=0, duration=1, inline=False)["content"], ".wav")
    close_editor()
    assert not before_exit.exists()
    assert tool("project")["isError"]
    # Different phrase lengths and pauses make a single common offset identifiable.
    phrases = ["Can you hear this?", "Yes.", "Well then, let us begin.",
               "Good morning everyone.", "Welcome to the meeting.", "Here we go!",
               "Follow me down the road.", "Wait.", "That was the last one."]
    cues = []
    rate = 22050
    pcm = bytearray(3 * rate * 2)
    for i, phrase in enumerate(phrases):
        subprocess.run(["espeak-ng", "-w", temp / "line.wav", phrase],check=True)
        with wave.open(str(temp / "line.wav")) as source:
            assert source.getframerate() == rate and source.getnchannels() == 1
            start = len(pcm) / (rate * 2)
            line = source.readframes(source.getnframes())
            pcm.extend(line)
            end = len(pcm) / (rate * 2) - 0.25
            cues.append(dict(id=i+1,start=start-1,end=end-1,text=phrase))
        pcm.extend(bytes(int([1.3,0.6,2.4,1.8,0.7][i%5]*rate)*2))
    with wave.open(str(temp / "sync.wav"), "wb") as track:
        track.setparams((1,2,rate,0,"NONE",""))
        track.writeframes(pcm)
    (temp / "sync.json").write_text(json.dumps(dict(version=1,fps=25,media="sync.wav",cues=cues)))
    subprocess.run(["target/debug/etherisub","convert",temp / "sync.json",temp / "sync.ether"],check=True)
    app = launch("sync.ether")
    for method in ("classic", "subaligner"):
        invoke("select", ids=[2, 3], revision=project()["revision"])
        before = project()
        rev = before["revision"]
        view = invoke("get_ui_state")
        preview = invoke("sync_subtitles", revision=rev, method=method)
        print(method, preview, flush=True)
        assert abs(preview["offset_ms"]-1000) <= 150 and not preview["applied"]
        assert project() == before
        actual = invoke("sync_subtitles",revision=rev,method=method,apply=True)
        assert actual["applied"] and actual["offset_ms"] == preview["offset_ms"]
        current_view = invoke("get_ui_state")
        assert current_view["selected"] == [2, 3]
        for field in ("tab", "panel", "preview", "playhead", "timeline", "playing"):
            assert view[field] == current_view[field], (field, view, current_view)
        assert tool("sync_subtitles",revision=rev,method=method,apply=True)["isError"]
        for previous, current in zip(before["cues"],project()["cues"],strict=True):
            for boundary in ("start","end"):
                assert abs(current[boundary]-previous[boundary]-preview["offset_ms"]/1000)<1e-6
        invoke("undo",revision=actual["revision"])
        assert project()["cues"] == before["cues"] and not project()["dirty"]
    close_editor()
    app = launch()
    assert project()["cues"] == moved["cues"]
    assert tool("restore_checkpoint", revision=project()["revision"], checkpoint=pin)["isError"]
    print("Restart, query, seek, selection, undo, redo, save and reopen passed", flush=True)
    import sys
    sys.path.insert(0,"tests")
    sys.dont_write_bytecode = True
    import mcp_controls
    mcp_controls.controls(invoke, tool, project)

    blocks = tool("audio_clip", start=2, duration=1)["content"]
    sound = rendered(blocks, ".wav")
    audio = blocks[1]
    assert audio["type"] == "audio" and audio["mimeType"] == "audio/wav"
    assert sound.read_bytes() == base64.b64decode(audio["data"])
    with wave.open(io.BytesIO(base64.b64decode(audio["data"]))) as wav:
        assert wav.getframerate() == wav.getnframes() == 16000
        assert any(wav.readframes(16000))
    blocks = tool("audio_clip", start=2, duration=1, inline=False)["content"]
    assert len(blocks) == 1 and rendered(blocks, ".wav").read_bytes() == sound.read_bytes()
    assert tool("video_frame", time=-1)["isError"]
    blocks = tool("video_frame", time=3)["content"]
    frame = rendered(blocks, ".png")
    assert blocks[1]["type"] == "image" and blocks[1]["mimeType"] == "image/png"
    assert base64.b64decode(blocks[1]["data"]) == frame.read_bytes()
    expected = pixels(temp / "demo.mp4", 3, "0:1")
    assert len(expected) == 320 * 180 * 3 and pixels(frame, 0, "0:v") == expected

    batch = tool("video_frame", times=[5, 1])["content"]
    assert len(batch) == 4
    for i, t in enumerate([5, 1]):
        still = rendered(batch[2*i:], ".png")
        assert json.loads(batch[2*i]["text"])["start"] == t
        assert pixels(still, 0, "0:v") == pixels(temp / "demo.mp4", t, "0:1")
    for args in (dict(times=[]), dict(times=[0]*13), dict(times=[1, 17]), dict(times=[1], time=1)):
        assert tool("video_frame", **args)["isError"]
    activity = tool("audio_activity", start=8, duration=7)["content"]
    assert len(activity) == 1 and activity[0]["type"] == "text"
    info = json.loads(activity[0]["text"])
    assert info["audio_track"] == 2 and "path" not in info
    intervals = info["intervals"]
    assert intervals[0]["kind"] == "silence" and intervals[0]["start"] == 8
    assert 9.9 <= intervals[0]["end"] <= 10.1 and intervals[-1]["end"] == 15
    assert sum(i["end"]-i["start"] for i in intervals if i["kind"] == "speech") > 0.5, intervals
    assert invoke("detect_scene_changes", start=11, duration=3)["cuts"] == [12]
    assert invoke("detect_scene_changes", start=13, duration=2)["cuts"] == []
    print("Ordered frames, voice and silence intervals and 12s cut passed", flush=True)

    assert tool("video_clip", start=0, duration=1, path="/bad")["isError"]
    blocks = tool("video_clip", start=1, duration=15)["content"]
    assert len(blocks) == 1 and len(blocks[0]["text"]) < 1024
    clip = rendered(blocks, ".mp4")
    probe = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v",
                                     "-show_entries", "stream=width,height:format=duration",
                                     "-of", "json", clip])
    assert json.loads(probe)["streams"] == [{"width": 640, "height": 360}]
    assert abs(float(json.loads(probe)["format"]["duration"]) - 15) < 0.1
    subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-i", clip,
                    "-map", "0:v", "-map", "0:a", "-f", "null", "-"], check=True)
    samples = array.array("h", subprocess.check_output(
        ["ffmpeg", "-v", "error", "-i", clip, "-t", "1", "-map", "0:a", "-f", "s16le", "-"]))
    assert abs(sum(a < 0 <= b for a, b in zip(samples, samples[1:])) - 550) < 5
    print("Selected MP4 tracks, full PNG and WAV paths verified", flush=True)

    def streams(path):
        return json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-show_entries",
            "stream=codec_type,width,height,r_frame_rate", "-of", "json", path]))["streams"]

    assert streams(clip)[0]["r_frame_rate"] == "24/1"
    options = dict(start=1, duration=2, width=320, height=240, fps=12, audio=False)
    high, low = [rendered(tool("video_clip", quality=q, **options)["content"], ".mp4")
                 for q in (10, 40)]
    assert high.stat().st_size > 2 * low.stat().st_size
    assert streams(high) == [dict(codec_type="video", width=320, height=180, r_frame_rate="12/1")]
    for invalid in (dict(quality=52),dict(width=9999),dict(fps=0),dict(height=0)):
        assert tool("video_clip", start=1, duration=2, **invalid)["isError"]
    print("Custom aspect, fps, CRF and audio exclusion passed", flush=True)

    # Cue 3 is empty on disk. A render must use its unsaved text from the editor.
    invoke("edit_subtitles", revision=project()["revision"],
           operations=[dict(op="update", id=3, text="UNSAVED SUBTITLE")])
    tap(49, ctrl=True)  # Ctrl+N on a dirty document
    assert "unsaved" in invoke("get_ui_state")["dialogs"]
    assert tool("playback", action="play")["isError"]
    tap(1)
    assert invoke("get_ui_state")["dialogs"] == []
    assert tool("video_frame", time=4.5, subtitles="false")["isError"]
    raw = rendered(tool("video_frame", time=4.5, subtitles=False)["content"], ".png")
    burned = rendered(tool("video_frame", time=4.5, subtitles=True)["content"], ".png")
    blank = rendered(tool("video_frame", time=3, subtitles=True)["content"], ".png")
    assert pixels(raw, 0, "0:v") == pixels(temp / "demo.mp4", 4.5, "0:1")
    assert pixels(blank, 0, "0:v") == expected

    def changed(first, second, at):
        a = pixels(first, at, "0:v")
        b = pixels(second, at, "0:v")
        assert len(a) == len(b) > 0
        return sum(abs(x - y) > 64 for x, y in zip(a, b))

    assert changed(raw, burned, 0) > 100
    started = time.monotonic()
    rendered_clips = []
    for enabled in (False, True):
        blocks = tool("video_clip", start=3, duration=3, subtitles=enabled)["content"]
        rendered_clips.append(rendered(blocks, ".mp4"))
        assert len(blocks) == 1
        assert json.loads(blocks[0]["text"])["subtitles"] is enabled
        print(f"3 second clip, subtitles={enabled}: {time.monotonic()-started:.3f}s", flush=True)
        started = time.monotonic()
    assert changed(*rendered_clips, 0.5) == 0
    assert changed(*rendered_clips, 1.5) > 300
    assert changed(*rendered_clips, 2.5) < 100
    subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-i", rendered_clips[1],
                    "-map", "0:v", "-map", "0:a", "-f", "null", "-"], check=True)
    for name, args, times in [
        ("video_frame", dict(times=[4.5, 3, 4.5]), [4.5, 3, 4.5]),
        ("video_clip", dict(start=3.5, duration=3), [3.5, 4.5, 5.5]),
    ]:
        assert tool(name, **args, tiled="false")["isError"]
        sheets = []
        for enabled in (False, True):
            blocks = tool(name, **args, tiled=True, subtitles=enabled)["content"]
            if name == "video_clip":
                movie = rendered(blocks, ".mp4")
                assert streams(movie) == streams(clip)
                blocks = blocks[1:]
            assert len(blocks) == 2
            info = json.loads(blocks[0]["text"])
            assert info["times"] == times and info["rows"] == info["columns"] == 2
            assert info["tiled"] and info["subtitles"] is enabled
            sheet = rendered(blocks, ".png")
            assert sheet.read_bytes() == base64.b64decode(blocks[1]["data"])
            rgb = pixels(sheet, 0, "0:v")
            assert len(rgb) == 640 * 360 * 3

            def tile(i):
                offset = 3 * (i // 2 * 180 * 640 + i % 2 * 320)
                return b"".join(rgb[x:x + 960] for x in range(offset, offset + 180 * 1920, 1920))

            assert not any(tile(3))
            if name == "video_frame":
                assert tile(0) == tile(2) == pixels(burned if enabled else raw, 0, "0:v")
                assert tile(1) == expected
            sheets.append([tile(i) for i in range(3)])
        if name == "video_clip":
            assert [a != b for a, b in zip(*sheets)] == [False, True, False]
    print("Tiled frame order, clip audio, sampling and unsaved subtitles passed", flush=True)
    assert not list(clip.parent.rglob("*.ass"))
    invoke("undo", revision=project()["revision"])
    assert not project()["dirty"]

    export = rendered(tool("export_subtitles", format="srt")["content"], ".srt")
    assert "First" in export.read_text()
    assert tool("export_subtitles", format="ether")["isError"]
    assert not project()["dirty"]

    additions = [dict(op="add", start=i, end=i + 1, text=f"Original {i}") for i in range(20, 182)]
    added = invoke("edit_subtitles", revision=project()["revision"], operations=additions)
    ids = [cue_id for [cue_id] in added["ids"]]
    before = invoke("get_subtitles", limit=200)["cues"]
    assert len(set(ids)) == 162 and set(ids) <= {c["id"] for c in before}
    rewrite = [dict(op="update", id=i, text=f"Rewritten {i}") for i in ids]
    edited = invoke("edit_subtitles", revision=added["revision"], operations=rewrite)
    assert edited["ids"] == added["ids"]
    assert invoke("get_subtitles", limit=200)["cues"] == [
        dict(c, text=f"Rewritten {c['id']}") if c["id"] in ids else c for c in before
    ]
    restored = invoke("undo", revision=edited["revision"])
    assert invoke("get_subtitles", limit=200)["cues"] == before
    invoke("undo", revision=restored["revision"])  # Remove the fixture cues.
    assert not project()["dirty"]
    print("162 subtitle updates reverted in a single undo step", flush=True)

    other = subprocess.Popen([server["command"], *server["args"]], text=True,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    with other:
        message = dict(jsonrpc="2.0", id=1, method="tools/call",
                       params=dict(name="audio_clip", arguments=dict(start=1, duration=1, inline=False)))
        other.stdin.write(json.dumps(message) + "\n")
        other.stdin.flush()
        second = rendered(json.loads(other.stdout.readline())["result"]["content"], ".wav")
    wait_for(lambda: not second.exists(), "Client disconnect left a file")
    assert all(p.exists() for p in (frame, sound, clip))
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
    click(545, 425)
    wait_for(lambda: not endpoint.exists(), "MCP access did not stop")
    wait_for(lambda: not clip.parent.exists(), "Access revocation left files")
    assert tool("project")["isError"] and not export.exists()
    tap(1)
    close_editor()
    # High-entropy RGB exercises 4K PNGs larger than the normal RPC envelope.
    rgb = os.urandom(3840 * 2160 * 3)
    subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24",
                    "-s", "3840x2160", "-framerate", "1", "-i", "pipe:0",
                    "-f", "lavfi", "-i", "sine=duration=1", "-c:v", "png", "-threads:v", "2",
                    "-c:a", "pcm_s16le", temp / "large.mkv"], input=rgb, check=True)
    app = launch("large.mkv")
    assert not endpoint.exists() and tool("project")["isError"]
    open_settings()
    click(545, 400)
    wait_for(endpoint.exists, "Session-only access did not start")
    unbound = tool("save", revision=project()["revision"])
    assert unbound["isError"] and "Save As" in unbound["content"][0]["text"], unbound
    blocks = tool("video_frame", time=0)["content"]
    large = rendered(blocks, ".png")
    assert large.stat().st_size > 16 * 1024 * 1024
    assert base64.b64decode(blocks[1]["data"]) == large.read_bytes()
    assert pixels(large, 0, "0:v") == rgb
    print("4K native image and file matched original pixels", flush=True)
    click(545, 400)
    wait_for(lambda: not endpoint.exists(), "Session-only access did not stop")
    # The untitled project has no destination and would prompt on normal close.
    app.terminate()
    app.wait(timeout=10)
send("Stop")
PY
echo "MCP registration, waveform edits, undo, media and access revocation passed."
DESKTOP
