# Etherisub

Etherisub is a native desktop editor for subtitle timing, styling, and animation. It uses Rust, GPUI, FFmpeg, and libass.

## Run on Linux

Launch [Etherisub](target/dist/Etherisub/Etherisub) from the portable build directory. Keep the launcher, executable, and lib directory together. The build includes its runtime, FFmpeg, and subtitle libraries. It uses the host desktop session, Vulkan driver, fonts, and audio output.

Develop with a Rust toolchain, FFmpeg development headers, libclang, pkg-config, and the Linux GPUI and ALSA development packages. Run the development build with `cargo run --locked`. Run scripts/build-linux.sh on a build machine with a compiler, make, curl, readelf, and libass to produce the portable build. The script statically links FFmpeg and checks the result for shared FFmpeg dependencies. NASM enables extra x86 optimizations when available. Compatible Vulkan headers enable FFmpeg’s Vulkan hardware decode support in the build.

## Collect a debug log

Run `ETHERISUB_DEBUG=1 cargo run --locked` and reproduce the issue. The terminal prints the per-session log path when the app starts. For a release or portable build, set `ETHERISUB_DEBUG=1` before launching it.

## Edit a cue

- Open media and subtitles from the toolbar, or add a cue at the playhead.
- Use Text or press T, then click in the preview to place a subtitle. Double-click an existing subtitle to edit it in place. Click outside or press Ctrl+Enter to finish. Escape cancels the edit.
- Drag a subtitle in the preview to reposition it. With Auto-key off, dragging keeps existing position keys and handles intact. Drag either side handle to change the text wrapping width.
- Edit text and styling in Properties. Drag the unit or handle beside a numeric value to adjust it. Use a property’s curve icon to show its animation and its diamond to add or remove a key at the playhead. Fill and stroke color each use one RGB track.
- Double-click a subtitle in the preview and select characters to format just that selection. Apply emphasis in the preview or choose **Style selection** to edit the selected text’s font, size, spacing, and paint in Properties.
- The left preview toolbar groups selection, pan, text, rectangle, ellipse, triangle, and polygon tools. To close a polygon, double-click the final point, click the first point, or press Enter. Selected shapes have **Shape**, **Paint**, and **Layout** tabs. Drag a shape to move it or use its points and side handles to reshape it. Use **Layout → Clipping** to draw a polygon mask and edit its points.
- Timeline rows are layers, with the highest layer on top. Drag a clip to another row, or drag a layer header to reorder the whole layer. Double-click a header to rename it. Add a layer with **Alt+L** or the **+** button beside the timeline zoom controls. **Alt+↑/↓** moves the selected clip, and **Alt+Shift+↑/↓** moves the layer. The editor rejects drops and timing edits that would overlap another clip on the same layer.
- Select a key to show its Bézier handles. Drag a numeric key to change its time or value. Drag a color key horizontally and use the color picker to change its value. Ctrl+Shift-scroll (Cmd+Shift-scroll on macOS) zooms the curve’s values around the pointer.
- Enable Auto-key to record edits at the playhead. With it off, editing between keys shifts the existing animation.
- Drag a cue bar to move the cue and its keys. Drag an end of the bar to trim the cue.
- Drag the ruler above the waveform to scrub. The ruler’s zoom and Fit controls apply to both panels. Playback resumes from the new position if it was already playing.
- Drag the divider beside Properties or above the timeline ruler to resize the workspace.
- Scroll over the video to zoom at the pointer. Middle-drag or use Pan to move the video. The preview’s Fit button centers and resets the framing.
- Drag the timeline scrollbars or middle-drag to pan. Scroll moves vertically, Ctrl-scroll (Cmd-scroll on macOS) moves through time, Alt-scroll zooms time at the pointer, and Shift-scroll adjusts track height. Shift+Z switches between Fit and the previous time view.
- Drag across the waveform to create a cue. Drag a selected cue’s blue handles to trim it. Click empty space to clear the selection. The audio mode button switches between waveform and spectrogram.
- Right-click a cue for Properties, Duplicate, and Delete. Ctrl+Z undoes an edit. Ctrl+Shift+Z or Ctrl+Y redoes it.
- Switch to Cue list to see timings and frame numbers. Click a cue to seek to its start. Space plays or pauses. Left and Right step by a frame.
- Selection follows the current cue during playback. Scrolling the cue list pauses its automatic scrolling. Click the target icon to resume following. Use the repeat button beside Play to loop the selected cue.
- Choose a font family from the searchable list in Properties.

## Convert subtitles

Use the Export menu or the convert command.

    ./Etherisub convert input.ass output.ether
    ./Etherisub convert input.ass output.eths
    ./Etherisub convert input.eths output.ass
    ./Etherisub convert input.ether output.vtt

`.ether` is the project format. It saves the media path, editable tracks, and editing data. The video and audio files stay separate. Use **Project → Edit ASS source** to edit with ASS syntax. The preview and video export use libass.

`.eths` is the binary subtitle format. It stores subtitle timing, text, inline formatting, vector paths, styles, subtitle resources, and animation tracks in CBOR. It carries no project media path. Open it like any subtitle file or choose **File → Export → Etherisub subtitles (.eths)**.

An `.eths` file starts with the four bytes `ETHS` and a little-endian 16-bit version. The version 2 payload is a CBOR map with named fields. Readers skip unknown fields and use defaults for omitted optional fields. Changes to required fields or variants need a new format version. To migrate a version 1 file, convert it to `.ether` with an earlier Etherisub build, then export it as `.eths` with the current build.

The converter reads and writes ASS, WebVTT, and SubRip. ASS export preserves authored animation and samples edited Etherisub tracks at the project frame rate, subject to ASS timing precision. WebVTT and SubRip exports report when they omit styling, animation, or drawings.

## Matroska and video export

Opening an MKV in an empty project loads its first editable text track. Use Tracks to switch tracks. Save Track replaces that stream in the same MKV. Export lets you choose ASS, SubRip, or WebVTT for the replacement. The remux copies the other streams and writes the new file before replacing the original.

Choose Render video in Export to set MP4 or MKV, output height, quality, and whether to retain the audio tracks. This produces a separate MPEG-4 video with the subtitles rendered into the picture.

    ./Etherisub tracks source.mkv
    ./Etherisub extract-track source.mkv 2 track.ether
    ./Etherisub replace-track source.mkv 2 track.ether --format ass
    ./Etherisub render track.ether subtitled.mp4 --height 720 --quality 4

Toolbar icons use the [Tabler collection on Iconify](https://icon-sets.iconify.design/tabler/).
