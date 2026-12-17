<h1 align="center">Etherisub</h1>

<p align="center">THE Visual subtitle editor with advanced styling and keyframe animation, shapes, and masks.</p>

<p align="center">
  <strong>Linux</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.4/Etherisub-linux-x86_64.AppImage">x86-64</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.4/Etherisub-linux-aarch64.AppImage">ARM64</a>
  &nbsp;·&nbsp;
  <strong>macOS</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.4/Etherisub-macos-arm64.dmg">Apple Silicon</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.4/Etherisub-macos-x86_64.dmg">Intel</a>
  &nbsp;·&nbsp;
  <strong>Windows</strong>&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.4/Etherisub-windows-x64-setup.exe">x64</a>&nbsp;/&nbsp;<a href="https://github.com/artegoser/Etherisub/releases/download/v0.1.0-alpha.4/Etherisub-windows-arm64-setup.exe">ARM64</a>
</p>

![Etherisub editing Spring with styled subtitles, a waveform, layered clips, and animation keyframes](assets/readme/editor.webp)

## Features

- Time captions and karaoke on the waveform with frame snapping and millisecond offsets.
- Sync subtitles and audio tracks locally with Subaligner AI or Classic.
- Share styles and animate text, vector shapes and masks with keyframes.
- Import and export ETHS, ASS, SSA, SRT, WebVTT, Enhanced LRC and TTML. Save editable projects as `.ether`.
- Preview exports, manage embedded tracks or render subtitles into the video.

## Editing a season

Select multiple files with **Project → Add videos**. Save once to keep every tab in one `.ether` project. Each tab keeps its own playhead and undo history while you work. Export uses the active tab.

Open the video sidebar with the top-left sidebar icon or `Ctrl+P`. Search by number, name or group and press Enter. Under **Organize**, click the first episode and Shift-click the last to group a range.

The top strip shows tabs from the active group. Click its name to collapse it, or click another group to return to its last active tab. `Ctrl+Tab` and `Ctrl+Shift+Tab` cycle within the group.

Double-click a tab or press `F2` to rename it. Right-click a group to rename the group. For multiple tabs, choose **Organize → Select all → Rename** and enter a pattern such as `Episode {n}`. The number follows the tab’s position in the project. Renaming leaves the media files unchanged.

Open **Project → Style library** to copy a video style into **Project** or **Global**. Both libraries support nested folders and copying in either direction. Add a copy to a video to edit it independently.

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
