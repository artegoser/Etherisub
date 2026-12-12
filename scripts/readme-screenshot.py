"""Sample project and capture helper for update-readme-screenshot.sh."""

import json
from math import exp, hypot, pi
from pathlib import Path
import sys
import time


def write_project(path):
    # Times below are seconds relative to the Spring excerpt.
    playhead = 18.0

    def track(value):
        return {"value": value}

    def animated(*keys):
        return {"keys": [{"at": at, "value": value} for at, value in keys]}

    def caption(start, end, text, actor="Narrator"):
        return {
            "start": start, "end": end, "text": text, "font": "DejaVu Sans",
            "layout": {"alignment": "bottom", "actor": actor},
            "tracks": {"y": track(0.90), "size": track(44), "outline": track(2)},
        }

    def title(start, end, text):
        return {
            "start": start, "end": end, "text": text, "layer": 2,
            "font": "DejaVu Sans", "bold": True, "layout": {"alignment": "left"},
            "tracks": {
                "x": animated((0, 0.075), (1.25, 0.085), (4.5, 0.085), (6, 0.10)),
                "y": track(0.225),
                "width": track(0.36),
                "size": track(72),
                "outline": track(0),
                "fill_color": track([252, 240, 216]),
                "opacity": animated((0, 0), (1.0, 1), (5.0, 1), (6.0, 0)),
            },
        }

    def accent(start, end):
        return {
            "start": start, "end": end, "text": "", "layer": 1,
            "layout": {"alignment": "top_left"},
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
                "scale_x": animated((0, 0.1), (1.25, 1.0), (5.0, 1.0), (6.0, 0.1)),
                "opacity": animated((0, 0), (0.75, 1), (5.0, 1), (6.0, 0)),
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
        "media": "Spring.mkv", "playhead": playhead, "cues": cues,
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
    inset, radius = 82, 22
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

    # Sample actual screen colors, favoring colorful pixels over dark chrome.
    pixels = screenshot.get_data()
    stride, order = screenshot.get_stride(), sys.byteorder

    def screen_color(x0, y0, x1, y1):
        totals = [0.0, 0.0, 0.0]
        weight = 0.0
        for y in range(int(y0 * height), int(y1 * height), 12):
            for x in range(int(x0 * width), int(x1 * width), 12):
                index = y * stride + x * 4
                pixel = int.from_bytes(pixels[index:index + 4], order)
                rgb = [(pixel >> shift) & 255 for shift in (16, 8, 0)]
                saturation = (max(rgb) - min(rgb)) / 255
                contribution = saturation ** 2
                for channel, value in enumerate(rgb):
                    totals[channel] += value * contribution
                weight += contribution
        if weight == 0:
            return 0.34, 0.44, 0.56
        return tuple(min(1.0, total / (weight * 208)) for total in totals)

    positions = (0.0, 0.2, 0.4, 0.6, 0.8, 1.0)
    top_colors, bottom_colors, left_colors, right_colors = [], [], [], []
    for position in positions:
        start, end = max(0, position - 0.16), min(1, position + 0.16)
        top_colors.append(screen_color(start, 0.08, end, 0.45))
        bottom_colors.append(screen_color(start, 0.59, end, 0.97))
        left_colors.append(screen_color(0.03, start, 0.40, end))
        right_colors.append(screen_color(0.53, start, 0.96, end))

    for horizontal, x, vertical, y in (
        (top_colors, 0, left_colors, 0),
        (top_colors, -1, right_colors, 0),
        (bottom_colors, 0, left_colors, -1),
        (bottom_colors, -1, right_colors, -1),
    ):
        corner = tuple((a + b) / 2 for a, b in zip(horizontal[x], vertical[y]))
        horizontal[x] = vertical[y] = corner

    def interpolate(colors, position):
        position = min(1, max(0, position)) * (len(colors) - 1)
        index = min(int(position), len(colors) - 2)
        fraction = position - index
        fraction = fraction * fraction * (3 - 2 * fraction)
        return [a + (b - a) * fraction for a, b in zip(colors[index], colors[index + 1])]

    # Paint the color of the nearest screen edge and fade out with distance.
    # Near the corners the adjacent edges contribute to the same glow.
    step = 3
    glow_width, glow_height = ((size + step - 1) // step for size in (outer_width, outer_height))
    glow = cairo.ImageSurface(cairo.FORMAT_ARGB32, glow_width, glow_height)
    glow_pixels = glow.get_data()
    for row in range(glow_height):
        y = (row + 0.5) * step - inset
        edge_y = abs(y - height * 0.5) - (height * 0.5 - radius)
        horizontal = top_colors if y < height * 0.5 else bottom_colors
        for column in range(glow_width):
            x = (column + 0.5) * step - inset
            edge_x = abs(x - width * 0.5) - (width * 0.5 - radius)
            dx, dy = max(edge_x, 0), max(edge_y, 0)
            # Signed distance from the same rounded rectangle used to crop the window.
            distance = hypot(dx, dy) + min(max(edge_x, edge_y), 0) - radius
            if distance <= 0:
                continue
            edge = max(0, 1 - (distance / (inset - step)) ** 4)
            alpha = round(82 * exp(-distance / 24) * edge**2)
            if alpha == 0:
                continue
            vertical = left_colors if x < width * 0.5 else right_colors
            across = interpolate(horizontal, x / width)
            down = interpolate(vertical, y / height)
            weight = dx * dx / (dx * dx + dy * dy)
            red, green, blue = [round((a + (b - a) * weight) * alpha) for a, b in zip(across, down)]
            pixel = (alpha << 24) | (red << 16) | (green << 8) | blue
            index = row * glow.get_stride() + column * 4
            glow_pixels[index:index + 4] = pixel.to_bytes(4, order)
    glow.mark_dirty()
    ctx.save()
    ctx.scale(step, step)
    ctx.set_source_surface(glow, 0, 0)
    ctx.paint()
    ctx.restore()

    ctx.save()
    rounded_rect(inset, inset, width, height, radius)
    ctx.clip()
    ctx.set_source_surface(screenshot, inset, inset)
    ctx.paint()
    ctx.restore()
    rounded_rect(inset, inset, width, height, radius)
    ctx.set_line_width(1)
    ctx.set_source_rgba(0.85, 0.92, 0.96, 0.18)
    ctx.stroke()
    canvas.write_to_png(str(destination))


if __name__ == "__main__":
    command, *args = sys.argv[1:]
    {"project": write_project, "capture": capture, "frame": frame}[command](
        *map(Path, args)
    )
