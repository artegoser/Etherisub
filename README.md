<h1 align="center">Etherisub</h1>

<p align="center">THE Visual subtitle editor with advanced styling and keyframe animation, shapes, and masks.</p>

<p align="center">
  <strong>Linux</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.3/Etherisub-linux-x86_64.AppImage">x86-64</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.3/Etherisub-linux-aarch64.AppImage">ARM64</a>
  &nbsp;·&nbsp;
  <strong>macOS</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.3/Etherisub-macos-arm64.dmg">Apple Silicon</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.3/Etherisub-macos-x86_64.dmg">Intel</a>
  &nbsp;·&nbsp;
  <strong>Windows</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.3/Etherisub-windows-x64-setup.exe">x64</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.3/Etherisub-windows-arm64-setup.exe">ARM64</a>
</p>

![Etherisub editing Spring with styled subtitles, a waveform, layered clips, and animation keyframes](assets/readme/editor.webp)

## Features

- Time captions frame by frame on a timeline with an audio waveform.
- Style and animate text, vector shapes, and masks with keyframes.
- Import and export ETHS, ASS, SSA, SRT, WebVTT, Enhanced LRC and TTML. Save editable projects as `.ether`.
- Manage embedded audio and subtitle tracks, or render subtitles into the video.

### Timeline navigation

Scroll over the timeline, ruler or waveform to pan vertically. Hold **Ctrl** to pan along the time axis, **Alt** to zoom around the pointer or **Shift** to change track height. Drag with the **middle mouse button** to pan both axes. These gestures leave the playhead in place. During playback, panning or zooming along the time axis suspends automatic scrolling until you seek or restart playback.

### Editing in pixels or percentages

Position and size fields start in video pixels, independent of preview zoom. Click the unit to switch between `px` and `%` for related fields, or type either unit directly. For example, on a 1920 × 1080 video, `50%` for X is `960px` and `5%` for font size is `54px`. Drag the inspector unit to adjust a value and hold Shift for fine changes.

Without video, these fields use the project canvas, which defaults to 1920 × 1080. Unit choices are saved in editor settings. Switching units leaves the subtitle data and keys unchanged.

## Portable subtitles

The timeline preserves authored seconds, including edits between video frames. Drag clips and keys to move by frames. Nearby clip edges, the playhead, other keys and timeline markers attract the pointer in that order. Hold Shift during a drag to bypass snapping to those targets. Use **Edit → Toggle marker at playhead** to add or remove a marker. **Edit → Quantize selected cues to frames** and **Quantize project to frames** explicitly align stored times. The editor cancels the command if the frame grid cannot fit the keys.

In the style manager, **Save to library** makes a style available in other projects. **Load** creates a local copy with distances scaled to the current canvas. Use **Reset one style field** to restore a single cue override.

An `.ether` project wraps an editable `.eths` track with the media path, playhead, frame rate and optional editor canvas. The standalone track includes styles, embedded fonts, timings, animation and vector artwork. To use it in a player without ETHS support, export ASS.

The export review shows the original, exported subtitles and a difference image. The estimate uses up to seven samples at a maximum of 640 × 360. Each sample counts pixels where opacity or a premultiplied color channel changes by more than 8 out of 255, divided by the combined subtitle area. ASS and SSA use the prepared file directly in libass. Other formats are reimported for comparison. Click a diagnostic to return to its cue.

ASS and SSA use the video frame timestamps when available for animations that need sampling. Pick another sampling rate in the review, or use `etherisub convert input.ether output.ass --fps 30`. Compact animation tags are independent of this setting.

ETHS uses seconds for time and fractions of the displayed video frame for distances. Multiply horizontal coordinates by frame width and vertical coordinates by frame height. Font size, uniform outlines, blur and mask feather use frame height. A size of `0.05` renders at 36 px on a 720p video and 108 px on a 2160p video. The same rules apply to key values and their value tangents. The optional fixed-pixel outline and shadow setting preserves that choice for imported subtitles.

### Export choices

- ASS supports animation, masks and drawings. The exporter uses native ASS tags where possible and samples more complex animation. The export dialog shows the event count and affected cues before saving.
- SRT and WebVTT preserve text, timing and basic emphasis. WebVTT also carries speaker names, positioning and word timestamps.
- Enhanced LRC stores line and word timestamps. It flattens line breaks and approximates overlapping lyrics. Import gives a final line without an end marker three seconds.
- TTML supports paragraphs with clock or offset times, line breaks, alignment and basic text styles. Export samples styles at the start of each caption. Import merges timed spans into their paragraph and requires a finite end or duration.

## Build from source

You’ll need stable Rust, FFmpeg development libraries, and libass.

```sh
cargo build --release --locked
```

## License

Etherisub is licensed under the [GNU Affero General Public License v3.0](LICENSE).

## Credits

Footage on screenshot is from <a href="https://studio.blender.org/projects/spring/">Spring © Blender Foundation</a> under <a href="https://creativecommons.org/licenses/by/4.0/">CC BY 4.0</a>.

Toolbar icons are from [Tabler Icons](assets/tabler/LICENSE).
