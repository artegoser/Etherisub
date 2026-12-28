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
client = subprocess.Popen([binary, "mcp"], text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE)


def call(name, **args):
    message = dict(jsonrpc="2.0", id=1, method="tools/call", params=dict(name=name, arguments=args))
    client.stdin.write(json.dumps(message)+"\n")
    client.stdin.flush()
    return json.loads(client.stdout.readline())["result"]


def run(name, **args):
    result = call(name, **args)
    assert not result.get("isError"), (name,result)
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
    assert [p["width"],p["height"],p["fps"],p["total"]] == [1280,720,30,0]
    edit("new_project", media=source)
    assert project()["media"]["width"] == 320
    edit("edit_subtitles", operations=[dict(op="add",start=1,end=3,text="Original")])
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
    assert project()["cues"][0]["text"] == "Original" and project()["media_path"] == source
    edit("edit_subtitles", operations=[dict(op="update",id=1,text="Edited")])
    current = project()
    for name,args in [("new_project",{}),("open_project",dict(path=str(blank))),("close_project",{}),
                      ("switch_track",dict(kind="subtitle",index=4)),("load_media",dict(path="/missing")),
                      ("open_project",dict(path="/missing",discard=True))]:
        assert call(name, revision=current["revision"], **args)["isError"], name
        assert project() == current
    assert call("import_subtitles", revision=p["revision"], path=str(temp/"a.srt"))["isError"]
    edit("import_subtitles", path=str(temp/"a.srt"))
    added = project()
    assert [c["text"] for c in added["cues"]] == ["Embedded line","Edited"]
    assert added["media_path"] == source and added["path"] == str(blank)
    edit("undo")
    assert project()["cues"] == current["cues"]
    print("New, close, save as, overwrite, open, unsaved protection and additive import passed")
    tracks = run("list_tracks")
    assert [[t["index"] for t in tracks[k]] for k in ("video","audio","subtitle")] == [[0,1],[2,3],[4]]
    edit("switch_track",kind="video",index=1)
    assert project()["media"]["width"] == 240
    frame = run("video_frame",time=1)
    rgb = subprocess.check_output(["ffmpeg","-v","error","-i",frame["path"],"-pix_fmt","rgb24","-f","rawvideo","-"])
    assert len(rgb)==240*240*3 and rgb[0]>240 and rgb[1]<10
    edit("switch_track",kind="audio",index=3)
    sound = run("audio_clip",start=1,duration=1,inline=False)
    pcm = array.array("h", Path(sound["path"]).read_bytes()[44:])
    assert abs(sum(a < 0 <= b for a,b in zip(pcm,pcm[1:]))-880)<5
    edit("switch_track",kind="subtitle",index=4,discard=True)
    assert project()["cues"][0]["text"]=="Embedded line" and run("list_tracks")["subtitle"][0]["selected"]
    edit("load_media",path=sound["path"])
    assert project()["media"]["audio"] and not project()["media"]["video"]
    edit("load_media",path=source)
    assert project()["media"]["width"]==320 and project()["cues"][0]["text"]=="Embedded line"
    print("Media replacement, inventory, video, audio and embedded subtitle switches passed")


with client:
    projects()
    if os.getenv("TEST_X11"):
        time.sleep(2)
        shot = call("screenshot")
        assert not shot.get("isError"),shot
        metadata,image = shot["content"]
        path = Path(json.loads(metadata["text"])["path"])
        assert path.read_bytes() == base64.b64decode(image["data"])
        rgb = subprocess.check_output(["ffmpeg","-v","error","-i",path,"-pix_fmt","rgb24","-f","rawvideo","-"])
        assert len(set(rgb)) > 128, "Window capture was blank"
        print("Window capture",metadata["text"])
        if os.getenv("TEST_CAPTURE"):
            Path(os.environ["TEST_CAPTURE"]).write_bytes(path.read_bytes())
if os.getenv("TEST_X11"):
    wait(lambda: not path.exists())
app.terminate()
app.wait(timeout=10)
