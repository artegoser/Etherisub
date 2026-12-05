<h1 align="center">Etherisub</h1>

<p align="center">THE Visual subtitle editor with advanced styling and keyframe animation, shapes, and masks.</p>

<p align="center">
  <strong>Linux</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.1/Etherisub-linux-x86_64.AppImage">x86-64</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.1/Etherisub-linux-aarch64.AppImage">ARM64</a>
  &nbsp;·&nbsp;
  <strong>macOS</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.1/Etherisub-macos-arm64.dmg">Apple Silicon</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.1/Etherisub-macos-x86_64.dmg">Intel</a>
  &nbsp;·&nbsp;
  <strong>Windows</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.1/Etherisub-windows-x64-setup.exe">x64</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.1/Etherisub-windows-arm64-setup.exe">ARM64</a>
</p>

![Etherisub editing Spring with styled subtitles, a waveform, layered clips, and animation keyframes](assets/readme/editor.webp)

## Features

- Time captions frame by frame on a timeline with an audio waveform.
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

## Notes

<sub>Footage from <a href="https://studio.blender.org/projects/spring/">Spring © Blender Foundation</a> under <a href="https://creativecommons.org/licenses/by/4.0/">CC BY 4.0</a>. Demo captions and graphics added in Etherisub.</sub>
