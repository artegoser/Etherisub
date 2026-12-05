"""Sample project and capture helper for update-readme-screenshot.sh."""

import json
from math import pi
from pathlib import Path
import sys
import time


def write_project(path):
    def track(value, *keys):
        return {"value": value, "keys": [{"at": at, "value": v} for at, v in keys]}

    def caption(start, end, text, actor="Narrator"):
        return {
            "start": start, "end": end, "text": text, "font": "DejaVu Sans",
            "layout": {"alignment": 2, "actor": actor},
            "tracks": {"y": track(0.90), "size": track(44), "outline": track(2)},
        }

    def title(start, end, text):
        return {
            "start": start, "end": end, "text": text, "layer": 2,
            "font": "DejaVu Sans", "bold": True, "layout": {"alignment": 4},
            "tracks": {
                "x": track(0.085, (0, 0.075), (1.25, 0.085), (4.5, 0.085), (6, 0.10)),
                "y": track(0.225),
                "width": track(0.36),
                "size": track(72),
                "outline": track(0),
                "fill_color": track([252, 240, 216]),
                "opacity": track(1.0, (0, 0), (1.0, 1), (5.0, 1), (6.0, 0)),
            },
        }

    def accent(start, end):
        return {
            "start": start, "end": end, "text": "", "layer": 1,
            "layout": {"alignment": 7},
            "shape": {
                "kind": "rectangle",
                "path": [
                    {"command": "move", "points": [[0, 0]]},
                    {"command": "line", "points": [[90, 0], [90, 5], [0, 5]]},
                ],
            },
            "tracks": {
                "x": track(0.086), "y": track(0.302), "outline": track(0),
                "fill_color": track([245, 180, 103]),
                "scale_x": track(1.0, (0, 0.1), (1.25, 1.0), (5.0, 1.0), (6.0, 0.1)),
                "opacity": track(1.0, (0, 0), (0.75, 1), (5.0, 1), (6.0, 0)),
            },
        }

    cues = [
        caption(0.75, 4.25, "[Wind. No release notes.]", "Ambience"),
        caption(5.25, 8.0, "Objective: reboot spring."),
        caption(9.25, 13.25, "Found a stick. Probably not cursed."),
        caption(16.125, 19.875, "Plot twist: the stick has admin access."),
        caption(20.167, 24.0, "[Dog installs an update.]", "Ambience"),
        caption(25.0, 28.0, "That sound wasn't in the changelog."),
        caption(29.0, 33.25, "Spring deployed successfully."),
        caption(34.0, 37.25, "[Dog requests treats.]", "Ambience"),
        title(4.0, 10.0, "NEW QUEST"),
        title(16.0, 22.0, "SPRING PATCH"),
        title(28.0, 34.0, "PATCH NOTES"),
        accent(4.0, 10.0),
        accent(16.0, 22.0),
        accent(28.0, 34.0),
    ]
    for index, cue in enumerate(cues, start=1):
        cue["id"] = index

    path.write_text(json.dumps({
        "version": 1, "width": 1920, "height": 804, "fps": 24.0,
        "media": "Spring.mkv", "playhead": 18.0, "cues": cues,
        "layers": {"2": "Titles", "1": "Motion graphics", "0": "Captions"},
        "speakers": ["Narrator", "Ambience"],
    }), encoding="utf-8")


def capture(path):
    import gi

    gi.require_version("Gst", "1.0")
    from gi.repository import Gio, GLib, Gst

    Gst.init(None)
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    cast = "org.gnome.Mutter.ScreenCast"

    def call(service, object_path, interface, method, signature=None, values=()):
        parameters = GLib.Variant(signature, values) if signature else None
        return bus.call_sync(service, object_path, interface, method, parameters,
                             None, Gio.DBusCallFlags.NONE, 5000, None).unpack()

    # Record the private virtual monitor created by the refresh script.
    for attempt in range(50):
        try:
            session, = call(cast, "/org/gnome/Mutter/ScreenCast", cast, "CreateSession",
                            "(a{sv})", ({"disable-animations": GLib.Variant("b", True)},))
            break
        except GLib.Error:
            if attempt == 49:
                raise
            time.sleep(0.1)

    interface = cast + ".Session"
    stream, = call(cast, session, interface, "RecordMonitor", "(sa{sv})", ("", {}))
    loop = GLib.MainLoop()
    nodes = []

    def node_added(_bus, _sender, _path, _interface, _member, parameters, _user_data):
        nodes.append(parameters.unpack()[0])
        loop.quit()

    bus.signal_subscribe(cast, cast + ".Stream", "PipeWireStreamAdded", stream, None,
                         Gio.DBusSignalFlags.NONE, node_added, None)
    GLib.timeout_add_seconds(8, lambda: loop.quit() or GLib.SOURCE_REMOVE)
    call(cast, session, interface, "Start")
    pipeline = None
    try:
        loop.run()
        if not nodes:
            raise RuntimeError("Mutter did not create a PipeWire capture stream")
        pipeline = Gst.parse_launch(
            f"pipewiresrc path={nodes[0]} ! videoconvert ! pngenc ! "
            "appsink name=screenshot max-buffers=1 drop=true sync=false"
        )
        pipeline.set_state(Gst.State.PLAYING)
        sink = pipeline.get_by_name("screenshot")
        sample = sink.emit("try-pull-sample", 8 * Gst.SECOND)
        if sample is None:
            raise RuntimeError("PipeWire did not deliver a screenshot frame")
        buffer = sample.get_buffer()
        path.write_bytes(bytes(buffer.extract_dup(0, buffer.get_size())))
    finally:
        if pipeline is not None:
            pipeline.set_state(Gst.State.NULL)
        call(cast, session, interface, "Stop")



def frame(source, destination):
    import cairo

    screenshot = cairo.ImageSurface.create_from_png(str(source))
    width, height = screenshot.get_width(), screenshot.get_height()
    inset = 52
    outer_width, outer_height = width + inset * 2, height + inset * 2
    canvas = cairo.ImageSurface(cairo.FORMAT_ARGB32, outer_width, outer_height)
    ctx = cairo.Context(canvas)

    def rounded_rect(x, y, w, h, radius):
        ctx.new_sub_path()
        for cx, cy, angle in (
            (x + w - radius, y + radius, -0.5),
            (x + w - radius, y + h - radius, 0),
            (x + radius, y + h - radius, 0.5),
            (x + radius, y + radius, 1),
        ):
            ctx.arc(cx, cy, radius, angle * pi, (angle + 0.5) * pi)
        ctx.close_path()

    rounded_rect(0, 0, outer_width, outer_height, 24)
    ctx.clip()
    gradient = cairo.LinearGradient(0, 0, outer_width, outer_height)
    gradient.add_color_stop_rgb(0, 0.08, 0.20, 0.25)
    gradient.add_color_stop_rgb(0.54, 0.11, 0.14, 0.20)
    gradient.add_color_stop_rgb(1, 0.22, 0.15, 0.16)
    ctx.set_source(gradient)
    ctx.paint()

    for x, y, radius, color in (
        (outer_width * 0.15, -20, 650, (0.25, 0.66, 0.68)),
        (outer_width * 0.92, outer_height, 600, (0.94, 0.57, 0.33)),
    ):
        glow = cairo.RadialGradient(x, y, 0, x, y, radius)
        glow.add_color_stop_rgba(0, *color, 0.32)
        glow.add_color_stop_rgba(1, *color, 0)
        ctx.set_source(glow)
        ctx.paint()

    for spread in range(28, 0, -2):
        rounded_rect(inset - spread, inset + 8 - spread,
                     width + 2 * spread, height + 2 * spread, 12 + spread)
        ctx.set_source_rgba(0.02, 0.03, 0.06, 0.04)
        ctx.fill()

    ctx.save()
    rounded_rect(inset, inset, width, height, 12)
    ctx.clip()
    ctx.set_source_surface(screenshot, inset, inset)
    ctx.paint()
    ctx.restore()
    rounded_rect(inset, inset, width, height, 12)
    ctx.set_line_width(1)
    ctx.set_source_rgba(0.85, 0.92, 0.96, 0.30)
    ctx.stroke()
    canvas.write_to_png(str(destination))


if __name__ == "__main__":
    command, *args = sys.argv[1:]
    {"project": write_project, "capture": capture, "frame": frame}[command](
        *map(Path, args)
    )
