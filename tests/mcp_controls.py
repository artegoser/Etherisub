"""Checks shared by the isolated native MCP client."""
import time


def controls(invoke, tool, project):
    def ui():
        return invoke("get_ui_state")

    before = project()
    state = ui()
    assert state["dialogs"] == [] and state["selected"] == before["selected"]
    invoke("set_ui_state", tab="cues", panel="style", preview="pan")
    state = ui()
    assert (state["tab"], state["panel"], state["preview"]) == ("cues", "style", "pan")
    invoke("set_ui_state", tab="timeline", panel="caption", preview="select")
    assert invoke("timeline_view", start=1, end=5)["timeline"]["span"] == 4
    assert invoke("timeline_view", zoom=2, anchor=3)["timeline"] == dict(start=2, end=4, span=2)
    assert invoke("timeline_view", start=0)["timeline"]["start"] == 0
    invoke("focus_subtitle", revision=before["revision"], id=2)
    state = ui()
    assert state["selected"] == [2] and state["playhead"] == 7
    assert state["timeline"]["start"] <= 7 <= state["timeline"]["end"]
    invoke("timeline_view", fit=True)
    assert invoke("step_frame", frames=1)["playhead"] == 7.04
    assert invoke("step_frame", frames=-1)["playhead"] == 7
    invoke("playback", action="stop")
    started = time.monotonic()
    assert invoke("playback", action="play", speed=2)["playing"]
    time.sleep(0.45)
    paused = invoke("playback", action="pause")
    elapsed = time.monotonic() - started
    assert abs(paused["playhead"] - elapsed * 2) < 0.3, (elapsed, paused)
    time.sleep(0.12)
    assert not paused["playing"] and ui()["playhead"] == paused["playhead"]
    assert invoke("playback", action="stop", speed=1)["playhead"] == 0
    invoke("play_range", start=2.2, end=2.4)
    time.sleep(0.45)
    assert not ui()["playing"] and ui()["playhead"] == 2.4
    invoke("play_range", start=2.2, end=2.4, loop=True)
    time.sleep(0.6)
    assert ui()["playing"] and 2.2 <= ui()["playhead"] < 2.4
    assert invoke("playback", action="stop")["range"] is None
    for action, args, expected in [
            ("add", dict(time=2), [2]), ("move", dict(time=2, destination=3), [3]),
            ("remove", dict(time=3), [])]:
        state = invoke("edit_markers", action=action, revision=project()["revision"], **args)
        assert state["markers"] == expected
    assert tool("edit_markers", action="add", revision=before["revision"], time=1)["isError"]
    for expected in ([3], [2], []):
        invoke("undo", revision=project()["revision"])
        assert project()["markers"] == expected
    assert not project()["dirty"]
    print("Transport, range, timeline, UI and markers passed", flush=True)
