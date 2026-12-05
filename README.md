<h1 align="center">Etherisub</h1>

<p align="center">Frame-accurate subtitle editing, typesetting, and animation.</p>

<p align="center">
  <strong><a href="https://github.com/artegoser/Etherisub/releases">Download Etherisub</a></strong>
  · Linux, macOS, and Windows · x86-64 and ARM64
</p>

![Etherisub editing Spring with styled subtitles, a waveform, layered clips, and animation keyframes](assets/readme/editor.webp)

<sub>Footage from <a href="https://studio.blender.org/projects/spring/">Spring © Blender Foundation</a> under <a href="https://creativecommons.org/licenses/by/4.0/">CC BY 4.0</a>. Demo captions and graphics added in Etherisub.</sub>

## Features

- Edit captions over the video or on a timeline with an audio waveform.
- Style and animate text, vector shapes, and masks with keyframes.
- Import and export ASS, SRT, and WebVTT. Save editable projects as `.ether`.
- Manage embedded audio and subtitle tracks, or render subtitles into the video.

Release packages include FFmpeg and libass.

## Build from source

You’ll need stable Rust, FFmpeg development libraries, and libass. Platform setup is in the [release workflow](.github/workflows/release.yml).

```sh
cargo build --release --locked
```

<details>
<summary>Refresh the README screenshot</summary>

On Linux, this uses Mutter, PipeWire, WirePlumber, FFmpeg, GStreamer with its PipeWire plugin, and Python with PyGObject and Pycairo.

```sh
./scripts/update-readme-screenshot.sh
```

The script caches the film under `target/`, builds Etherisub, and captures the demo in a private desktop session. It adds the rounded corners and screen-colored glow automatically.
The captions, keyframes, and capture time are defined in the [demo fixture](scripts/readme-screenshot.py).

</details>

## License

Etherisub is licensed under the [GNU Affero General Public License v3.0](LICENSE). Toolbar icons are from [Tabler Icons](assets/tabler/LICENSE).
