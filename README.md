# Etherisub

Etherisub is a desktop subtitle editor for timing, typesetting, and animation. Edit captions directly over the video, line them up with the audio waveform, and build titles or signs with text, vector shapes, masks, and keyframes.

## Run from source

You’ll need a recent stable Rust toolchain with Cargo. If you use rustup, run `rustup update stable`.

On Fedora, install the build dependencies and runtime libraries.

```sh
sudo dnf install gcc clang-devel pkgconf-pkg-config alsa-lib-devel \
  wayland-devel libX11-devel libxcb-devel libxkbcommon-devel \
  libxkbcommon-x11-devel libass fontconfig vulkan-loader \
  'pkgconfig(libavformat)' 'pkgconfig(libavcodec)' 'pkgconfig(libavutil)' \
  'pkgconfig(libswscale)' 'pkgconfig(libswresample)'
```

The FFmpeg entries select a development package from your configured repositories. Run the app from a Wayland or X11 desktop with a Vulkan-capable graphics driver.

From the directory containing `Cargo.toml`, run the editor.

```sh
cargo run --release --locked
```

## Build

Build the executable with Cargo.

```sh
cargo build --release --locked
```

Launch the resulting binary with `./target/release/etherisub`.

## Start editing

1. Open a video or audio file. Open an existing subtitle file or select the **Text** tool and click in the video to place a new caption.
2. Drag clips along the timeline to adjust timing. Use the ends of a clip to trim it. Double-click a caption in the video to edit its text.
3. Use **Properties** to change styling and placement. Select part of a caption and choose **Style selection** to format those characters. Enable **Auto-key** to animate changes.
4. Drag clips between layers or beyond the top or bottom row to create a layer. Drag a layer header to reorder the whole layer. The timeline and video preview update during the drag. Double-click a layer header to name it.
5. Save your project or use **File → Export** to save subtitles or render them into a new video.

## Files

- **Etherisub project** `(.ether)` saves the editing session and the path to its media files.
- **Etherisub subtitles** `(.eths)` carry timing, styling, shapes, layers, and animation in a standalone subtitle file.
- **ASS, SubRip, and WebVTT** can be imported and exported. Etherisub can also open and replace editable subtitle tracks in Matroska files.

Use the conversion command to export a standalone subtitle file.

```sh
cargo run --release --locked -- convert input.ass output.eths
```

## License

Etherisub is licensed under the [GNU Affero General Public License v3.0](LICENSE). Toolbar icons are based on the [Tabler icon collection](assets/tabler/LICENSE).
