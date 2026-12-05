# Etherisub

Etherisub is a desktop subtitle editor for timing, typesetting, and animation. Edit captions directly over the video, line them up with the audio waveform, and build titles or signs with text, vector shapes, masks, and keyframes.

## Downloads

Get the package for your OS and architecture from [GitHub Releases](https://github.com/artegoser/Etherisub/releases).

- **Linux x86_64 or ARM64**. Make the AppImage executable and launch it. You can also launch it with `--appimage-extract-and-run` on a system without FUSE.
- **macOS Intel or Apple Silicon**. Unzip the download and open Etherisub.app. These builds are ad-hoc signed.
- **Windows x64 or ARM64**. Extract the whole ZIP and start `Etherisub\etherisub.exe`.

The packages include FFmpeg, libass, and their runtime libraries. Video and audio use the operating system's graphics and audio drivers.

Publishing a release builds the six packages from its tagged commit. The workflow attaches them under **Assets** and appends the commit list and download links to the release notes. To check the builds without updating a release, run **Release packages** from the **Actions** tab and download the workflow artifacts.

## Run from source

Install [stable Rust with Cargo](https://rustup.rs/), then follow the setup for your OS. The macOS and Windows instructions are experimental.

### Linux

Use a Wayland or X11 desktop with a Vulkan-capable graphics driver. File dialogs use `xdg-desktop-portal` with the backend for your desktop.

**Debian and Ubuntu**

```sh
sudo apt install build-essential pkg-config libclang-dev libasound2-dev \
  libwayland-dev libx11-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libass9 fontconfig libvulkan1 libavformat-dev libavcodec-dev libavutil-dev \
  libavfilter-dev libswscale-dev libswresample-dev
```

**Fedora**

```sh
sudo dnf install gcc clang-devel pkgconf-pkg-config alsa-lib-devel \
  wayland-devel libX11-devel libxcb-devel libxkbcommon-devel \
  libxkbcommon-x11-devel libass fontconfig vulkan-loader \
  'pkgconfig(libavformat)' 'pkgconfig(libavcodec)' 'pkgconfig(libavutil)' \
  'pkgconfig(libavfilter)' 'pkgconfig(libswscale)' 'pkgconfig(libswresample)'
```

**Arch Linux**

```sh
sudo pacman -S --needed base-devel clang pkgconf alsa-lib wayland libx11 libxcb \
  libxkbcommon libxkbcommon-x11 libass fontconfig vulkan-icd-loader ffmpeg
```

### macOS

Install full [Xcode](https://developer.apple.com/xcode/) and open it once to finish setup. Then select it, install its Metal toolchain, and use [Homebrew](https://brew.sh/) to install the media libraries.

```sh
sudo xcode-select --switch /Applications/Xcode.app/Contents/Developer
xcodebuild -downloadComponent metalToolchain
brew install pkgconf ffmpeg libass
export PKG_CONFIG_PATH="$(brew --prefix ffmpeg)/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export DYLD_LIBRARY_PATH="$(brew --prefix libass)/lib${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
```

### Windows (x64)

Use the x64 MSVC Rust toolchain. Install Visual Studio Build Tools with **Desktop development with C++** and a Windows SDK that includes `fxc.exe`. Install [LLVM](https://github.com/llvm/llvm-project/releases) with `libclang.dll` and set `LIBCLANG_PATH` to its `bin` folder if it differs from the default below.

Bootstrap [vcpkg](https://learn.microsoft.com/en-us/vcpkg/consume/classic-mode), then install the shared media libraries from an x64 Developer PowerShell. Use your vcpkg location for `VCPKG_ROOT`.

```powershell
$env:VCPKG_ROOT = "$env:USERPROFILE\vcpkg"
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
& "$env:VCPKG_ROOT\vcpkg.exe" install ffmpeg:x64-windows libass:x64-windows
$env:FFMPEG_DIR = "$env:VCPKG_ROOT\installed\x64-windows"
$env:Path = "$env:FFMPEG_DIR\bin;$env:Path"
```

If the build can’t find `fxc.exe`, set `GPUI_FXC_PATH` to its full path in the Windows SDK.

### Launch

From the directory containing `Cargo.toml`, run the editor.

```sh
cargo run --release --locked
```

## Build

Build the executable with Cargo.

```sh
cargo build --release --locked
```

Launch `./target/release/etherisub` on Linux or macOS, or `.\target\release\etherisub.exe` on Windows. Use the same terminal session so the library paths are available.

## Tests

Run the Rust tests with `cargo test --locked`. On Linux, use `./tests/desktop-isolation.sh` to check desktop test isolation with `dbus-run-session` and `gdbus`. Start Wayland test commands through `./tests/run-isolated-desktop.sh` so D-Bus services use a private runtime directory.

## Start editing

1. Open a video or audio file. Open an existing subtitle file or select the **Text** tool and click in the video to place a new caption.
2. Drag clips along the timeline to adjust timing. Use the ends of a clip to trim it. Double-click a caption in the video to edit its text.
3. Use **Properties** to change styling and placement. Select part of a caption and choose **Style selection** to format those characters. Enable **Auto-key** to animate changes.
4. Drag clips between layers or beyond the top or bottom row to create a layer. Drag a layer header to reorder the whole layer. The timeline and video preview update during the drag. Double-click a layer header to name it.
5. Save your project or use **File → Export** to save subtitles or render them into a new video.

Use **Cue list → Find / Replace** to search dialogue or filter by speaker and layer. In **Batch edit**, use Ctrl-click (Cmd-click on macOS) or Shift-click to select multiple cues. Enter a signed offset in milliseconds and choose whether to shift the selection, the entire track, or cues starting from the playhead.

Open the **Speaker** field in **Properties → Caption** to choose a project speaker. Choose **Add speaker…** to enter a new name. To share typography and appearance across cues, name the current cue’s style in **Batch edit**, choose **Save / update style**, and apply that style to other cues. Saving the same style name updates linked cues while preserving their keyframed properties.

Before export, choose **Project → Check subtitles** to review timing, overlaps, and readability. Etherisub keeps a local recovery draft of unsaved changes and offers to recover it after an unexpected exit.

### Embedded subtitle tracks

Switch subtitle and audio tracks beside the timecode. Use the settings icon beside each selector to edit the selected track’s title, language, and default flag. Matroska and WebM also support the forced subtitle flag.

Use **Project → New subtitle track** to start a fresh track. **Project → Add current as new … track** embeds the current subtitles, even when the file has no subtitle tracks. **Project → Add audio track** copies audio from a second file. Etherisub offers to save a copy if the media folder is read-only.

Use **File → Export with embedded subtitles…** to keep the source file and write new media with a selectable track. MKV supports ASS, SubRip, and WebVTT tracks. MP4 and MOV use Timed Text, and WebM uses WebVTT. The destination must support the source audio and video codecs. Use MKV with ASS to carry rich subtitle styling.

### Burned-in subtitles

Use **File → Export → Render video…** to burn subtitles into the video. **GPU when available** uses H.264 hardware encoding if FFmpeg and the driver support it. It tries VA-API then NVENC on Linux, Media Foundation then NVENC on Windows, and VideoToolbox on macOS. The render dialog shows the active encoder, and **CPU** is available as a manual choice. Subtitle drawing still uses libass.

## Files

Start a blank project with **File → New project**. Use **File → Save project** or **Save project as…** to write a `.ether` file, including when you opened an embedded subtitle track. Use **File → Save embedded subtitle track** to write edits back to that media file.

- **Etherisub project** `(.ether)` saves the editing session and the media path in a binary format. Older JSON projects can still be opened.
- **Etherisub subtitles** `(.eths)` carry timing, styling, shapes, layers, and animation in a standalone subtitle file.
- **ASS, SubRip, and WebVTT** can be imported and exported as standalone files.

Use the conversion command to export a standalone subtitle file.

```sh
cargo run --release --locked -- convert input.ass output.eths
```

Add a track in place or export a copy with a new track from the command line.

```sh
cargo run --release --locked -- append-track video.mkv captions.ass --title Dialogue
cargo run --release --locked -- mux-subtitles video.mp4 captions.srt subtitled.mp4 --title Dialogue
```

## License

Etherisub is licensed under the [GNU Affero General Public License v3.0](LICENSE). Toolbar icons are based on the [Tabler icon collection](assets/tabler/LICENSE).
