# Etherisub

A desktop subtitle editor for frame-accurate timing, typesetting, and animation.

## Download

The release packages include FFmpeg and libass. Linux AppImages, macOS apps, and Windows ZIPs are available for x86-64 and ARM64. [GitHub Releases](https://github.com/artegoser/Etherisub/releases)

## Features

- Edit subtitles over the video or on a timeline with an audio waveform.
- Style and animate text, vector shapes, and masks with keyframes.
- Import and export ASS, SRT, and WebVTT. Save editable projects as `.ether`.
- Manage embedded audio and subtitle tracks, or render subtitles into the video.

## Build from source

You’ll need stable Rust, FFmpeg development libraries, and libass. See the [release workflow](.github/workflows/release.yml) for platform-specific setup.

```sh
cargo build --release --locked
```

## License

Etherisub is licensed under the [GNU Affero General Public License v3.0](LICENSE). Toolbar icons are from [Tabler Icons](assets/tabler/LICENSE).
