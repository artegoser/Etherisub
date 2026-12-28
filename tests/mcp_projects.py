"""Run from mcp-projects.sh after a local debug build."""

import array
import atexit
import base64
import json
import os
from pathlib import Path
import subprocess
import time

temp = Path(os.environ["TMPDIR"])
binary = "target/debug/etherisub"
app = subprocess.Popen([binary])
atexit.register(app.terminate)
endpoint = Path(os.environ["XDG_CONFIG_HOME"]) / "etherisub/mcp.json"


def wait(check):
    for _ in range(300):
        if check():
            return
        assert app.poll() is None
        time.sleep(0.05)
    raise TimeoutError(check)


wait(endpoint.exists)
client = subprocess.Popen(
    [binary, "mcp"], text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE
)


def call(name, **args):
    message = dict(
        jsonrpc="2.0", id=1, method="tools/call", params=dict(name=name, arguments=args)
    )
    client.stdin.write(json.dumps(message) + "\n")
    client.stdin.flush()
    return json.loads(client.stdout.readline())["result"]


def run(name, **args):
    result = call(name, **args)
    assert not result.get("isError"), (name, result)
    return json.loads(result["content"][0]["text"])


def project():
    return run("project")


def edit(name, **args):
    result = run(name, revision=project()["revision"], **args)
    if result.get("loading"):
        wait(lambda: not project()["loading"])
    return result


def projects():
    source = str(temp / "multi.mkv")
    blank = temp / "new.ether"
    edit("new_project", fps=30, width=1280, height=720)
    p = project()
    assert [p["width"], p["height"], p["fps"], p["total"]] == [1280, 720, 30, 0]
    for w, h in [(1280, 720), (1920, 1080)]:
        custom = temp / f"canvas-{w}.ether"
        edit("new_project", media=source, width=w, height=h, fps=30)
        edit("save_as", path=str(custom))
        edit("close_project")
        edit("open_project", path=str(custom))
        state = project()
        assert not state["dirty"] and not state["loading"]
        assert (state["width"], state["height"], state["fps"]) == (w, h, 30), state
        assert state["media"]["width"] == 320
        print("Custom canvas after reopen", w, h, state["fps"])
    edit("new_project", media=source)
    assert project()["media"]["width"] == 320
    edit("edit_subtitles", operations=[dict(op="add", start=1, end=3, text="Original")])
    blank.write_bytes(b"untouched")
    assert call("save_as", revision=project()["revision"], path=str(blank))["isError"]
    assert blank.read_bytes() == b"untouched"
    edit("save_as", path=str(blank), overwrite=True)
    p = project()
    assert not p["dirty"] and p["path"] == str(blank)
    edit("close_project")
    state = project()
    assert state["path"] is None and not state["cues"] and state["media"] is None
    edit("open_project", path=str(blank))
    assert (
        project()["cues"][0]["text"] == "Original" and project()["media_path"] == source
    )
    assert [project()[key] for key in ("width", "height", "fps")] == [320, 180, 25]
    edit("edit_subtitles", operations=[dict(op="update", id=1, text="Edited")])
    current = project()
    for name, args in [
        ("new_project", {}),
        ("open_project", dict(path=str(blank))),
        ("close_project", {}),
        ("switch_track", dict(kind="subtitle", index=4)),
        ("load_media", dict(path="/missing")),
        ("open_project", dict(path="/missing", discard=True)),
    ]:
        assert call(name, revision=current["revision"], **args)["isError"], name
        assert project() == current
    assert call("import_subtitles", revision=p["revision"], path=str(temp / "a.srt"))[
        "isError"
    ]
    edit("import_subtitles", path=str(temp / "a.srt"))
    added = project()
    assert [c["text"] for c in added["cues"]] == ["Embedded line", "Edited"]
    assert added["media_path"] == source and added["path"] == str(blank)
    edit("undo")
    assert project()["cues"] == current["cues"]
    print(
        "New, close, save as, overwrite, open, unsaved protection and additive import passed"
    )
    tracks = run("list_tracks")
    assert [
        [t["index"] for t in tracks[k]] for k in ("video", "audio", "subtitle")
    ] == [[0, 1], [2, 3], [4]]
    edit("switch_track", kind="video", index=1)
    assert project()["media"]["width"] == 240
    frame = run("video_frame", time=1)
    rgb = subprocess.check_output(
        [
            "ffmpeg",
            "-v",
            "error",
            "-i",
            frame["path"],
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "-",
        ]
    )
    assert len(rgb) == 240 * 240 * 3 and rgb[0] > 240 and rgb[1] < 10

    def peak():
        def wave():
            return run("get_ui_state")["waveform"]

        wait(lambda: wave()["complete"])
        return wave()["peak"]

    original_peak = peak()
    edit("switch_track", kind="audio", index=3)
    new_peak = peak()
    print("Waveform before and after audio switch", original_peak, new_peak)
    assert 0 < original_peak * 3 < new_peak
    sound = run("audio_clip", start=1, duration=1, inline=False)
    pcm = array.array("h", Path(sound["path"]).read_bytes()[44:])
    assert abs(sum(a < 0 <= b for a, b in zip(pcm, pcm[1:])) - 880) < 5
    edit("switch_track", kind="subtitle", index=4, discard=True)
    assert (
        project()["cues"][0]["text"] == "Embedded line"
        and run("list_tracks")["subtitle"][0]["selected"]
    )
    edit("load_media", path=sound["path"])
    assert project()["media"]["audio"] and not project()["media"]["video"]
    edit("load_media", path=source)
    assert (
        project()["media"]["width"] == 320
        and project()["cues"][0]["text"] == "Embedded line"
    )
    print(
        "Media replacement, inventory, video, audio and embedded subtitle switches passed"
    )


def probe(path):
    return json.loads(
        subprocess.check_output(
            [
                "ffprobe",
                "-v",
                "error",
                "-count_frames",
                "-show_entries",
                "stream=codec_type,codec_name,width,height,nb_read_frames,avg_frame_rate:format=duration",
                "-of",
                "json",
                path,
            ]
        )
    )


def raw(path, at=None):
    cmd = ["ffmpeg", "-v", "error", "-i", path]
    if at is None:
        cmd += ["-ac", "1", "-ar", "44100", "-f", "s16le"]
    else:
        cmd += ["-ss", str(at), "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo"]
    return subprocess.check_output(cmd + ["-"])


def hz(data):
    pcm = array.array("h", data)
    return sum(a < 0 <= b for a, b in zip(pcm, pcm[1:])) * 44100 / len(pcm)


def finish(job, expected="completed"):
    for _ in range(1200):
        status = run("export_status", job_id=job["job_id"])
        if status["status"] not in ("running", "canceling"):
            assert status["status"] == expected, status
            if expected == "completed":
                assert status["progress"] == 1 and Path(status["path"]).is_file(), (
                    status
                )
            return status
        time.sleep(0.05)
    raise TimeoutError(job)


def export(name, **args):
    job = run(name, **args)
    assert job["status"] == "running"
    assert project()["dirty"]
    return finish(job)


def replace(name, path, **args):
    path.write_bytes(b"untouched")
    assert call(name, path=str(path), **args)["isError"]
    assert path.read_bytes() == b"untouched"
    result = export(name, path=str(path), overwrite=True, **args)
    assert (
        not result["temporary"]
        and result["path"] == str(path)
        and path.read_bytes() != b"untouched"
    )
    return result


def exports():
    settings = dict(
        width=480,
        height=270,
        fps=20,
        codec="mpeg4",
        quality=3,
        hardware=False,
        audio_track=3,
    )
    before = finish(run("render_preview", **settings))
    edit(
        "edit_subtitles",
        operations=[dict(op="update", id=project()["cues"][0]["id"], text="UNSAVED")],
    )
    sub = temp / "final.srt"
    replace("export_subtitles", sub, format="srt")
    temporary = Path(run("export_subtitles", format="srt")["path"])
    assert "UNSAVED" in sub.read_text() and sub.read_bytes() == temporary.read_bytes()
    print("New temporary and permanent subtitles contain the unsaved edit")
    audio = temp / "final.wav"
    edit("switch_track", kind="audio", index=3)
    replace("export_audio", audio)
    data = raw(audio)
    assert abs(hz(data) - 880) < 1 and len(data) == 8 * 44100 * 2, (hz(data), len(data))
    cut = temp / "cut.flac"
    export("export_audio", path=str(cut), start=2.125, duration=1.5)
    original = array.array("h", data)
    interval = array.array("h", raw(cut))
    assert len(interval) == 66150, (len(interval), probe(cut), hz(raw(cut)))
    # Matroska timestamps round to milliseconds. Locate the exact cut in the source.
    offset = round(2.125 * 44100)
    assert any(
        interval == original[i : i + len(interval)]
        for i in range(offset - 45, offset + 46)
    )
    print(
        "Audio",
        hz(data),
        "Hz",
        len(data) // 88200,
        "seconds, cut samples",
        len(interval),
    )
    edit("switch_track", kind="audio", index=2)
    video = temp / "final.mkv"
    movie = replace("export_video", video, **settings)
    meta = probe(video)
    print("Video", movie["encoder"], meta)
    v, a = meta["streams"]
    assert v["codec_name"] == "mpeg4" and movie["encoder"].startswith("CPU")
    assert (v["width"], v["height"], v["avg_frame_rate"], v["nb_read_frames"]) == (
        480,
        270,
        "20/1",
        "160",
    )
    assert abs(float(meta["format"]["duration"]) - 8) < 0.06
    assert a["codec_type"] == "audio" and raw(video) == data
    preview = export("render_preview", **settings)
    assert preview["temporary"]
    frame = raw(video, 1)
    assert len(frame) == 480 * 270 * 3 and raw(preview["path"], 1) == frame
    assert raw(before["path"], 1) != frame
    clean = export("render_preview", subtitles=False, **settings)
    diff = sum(abs(x - y) > 30 for x, y in zip(frame, raw(clean["path"], 1)))
    assert diff > 100 and raw(video, 4) == raw(clean["path"], 4), diff
    low = export("render_preview", **{**settings, "quality": 18})
    print(
        "Subtitle RGB differences",
        diff,
        "sizes Q3 / Q18",
        video.stat().st_size,
        Path(low["path"]).stat().st_size,
    )
    assert Path(low["path"]).stat().st_size < video.stat().st_size
    other = export(
        "export_video",
        path=str(temp / "test.mp4"),
        codec="h264",
        hardware=False,
        audio=False,
    )
    info = probe(other["path"])
    print("H264", other["encoder"], info)
    assert (
        len(info["streams"]) == 1
        and info["streams"][0]["codec_name"] == "h264"
        and other["encoder"].startswith("CPU")
    )
    auto = export("render_preview")
    info = probe(auto["path"])
    print("Auto", auto["encoder"], info)
    assert info["streams"][0]["codec_name"] == (
        "h264" if auto["encoder"].startswith("GPU") else "mpeg4"
    )
    assert abs(hz(raw(auto["path"])) - 550) < 1
    return [temporary] + [Path(r["path"]) for r in (before, preview, clean, low, auto)]


def lifecycle():
    sentinel = temp / "cancel.mkv"
    sentinel.write_bytes(b"keep")
    heavy = dict(width=1280, height=720, fps=60, codec="mpeg4", hardware=False)
    movie = run("export_video", path=str(sentinel), overwrite=True, **heavy)
    assert project()["dirty"]
    assert call("render_preview")["isError"]

    def progress():
        status = run("export_status", job_id=movie["job_id"])
        assert status["status"] == "running", status
        if status["progress"] > 0:
            assert (
                status["progress"] < 1
                and status["eta_seconds"] > 0
                and status["path"] is None
            )
            print("Jobs progress", status)
            return True

    wait(progress)
    assert sentinel.read_bytes() == b"keep"
    assert run("cancel_export", job_id=movie["job_id"])["status"] == "canceling"
    canceled = finish(movie, "canceled")
    assert canceled["path"] is None and sentinel.read_bytes() == b"keep"
    assert not list(temp.glob(".etherisub-*-*"))
    source = temp / "multi.mkv"
    assert call("export_video", path=str(source), overwrite=True)["isError"]
    moved = source.rename(temp / "moved.mkv")
    try:
        job = run("export_video", path=str(sentinel), overwrite=True)
        failed = finish(job, "failed")
        assert (
            failed["error"]
            and failed["path"] is None
            and sentinel.read_bytes() == b"keep"
        )
        print("Jobs failed as expected", failed["error"])
    finally:
        moved.rename(source)
    assert not list(temp.glob(".etherisub-*-*"))
    # Simulate another writer creating the destination during a render.
    race = temp / "race.mkv"
    job = run("export_video", path=str(race), codec="mpeg4", width=640)
    with race.open("xb") as file:
        file.write(b"created")
    assert "Publish" in finish(job, "failed")["error"]
    assert race.read_bytes() == b"created" and not list(temp.glob(".etherisub-*-*"))
    print("Jobs cancellation, failure, no-clobber race and cleanup passed")


with client:
    projects()
    clips = exports()
    lifecycle()
    if os.getenv("TEST_X11"):
        time.sleep(2)
        shot = call("screenshot")
        assert not shot.get("isError"), shot
        metadata, image = shot["content"]
        path = Path(json.loads(metadata["text"])["path"])
        assert path.read_bytes() == base64.b64decode(image["data"])
        rgb = subprocess.check_output(
            [
                "ffmpeg",
                "-v",
                "error",
                "-i",
                path,
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "-",
            ]
        )
        assert len(set(rgb)) > 128, "Window capture was blank"
        print("Window capture", metadata["text"])
        if os.getenv("TEST_CAPTURE"):
            Path(os.environ["TEST_CAPTURE"]).write_bytes(path.read_bytes())
if os.getenv("TEST_X11"):
    wait(lambda: not path.exists())
wait(lambda: all(not clip.exists() for clip in clips))
assert (
    "UNSAVED" in (temp / "final.srt").read_text()
    and (temp / "final.wav").exists()
    and (temp / "final.mkv").exists()
)
print("Permanent exports survived disconnect, temporary files removed")
app.terminate()
app.wait(timeout=10)
