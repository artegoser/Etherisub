#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

source scripts/ffmpeg.sh
prefix="$vendor/ffmpeg-$version-macos"
prepare_ffmpeg
options=(--enable-videotoolbox --enable-encoder=h264_videotoolbox)
if ! command -v nasm >/dev/null; then
    options+=(--disable-x86asm)
fi
build_ffmpeg "$prefix" "${options[@]}"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
cargo build --release --locked --features static-ffmpeg

arch="$(uname -m)"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
app="$work/Etherisub.app"
macos="$app/Contents/MacOS"
resources="$app/Contents/Resources"
mkdir -p "$macos/lib" "$resources" target/dist
install -m 755 target/release/etherisub "$macos/etherisub"
install -m 755 "$(brew --prefix libass)/lib/libass.9.dylib" "$macos/lib/libass.9.dylib"
install -m 644 LICENSE "$resources/LICENSE"
install -m 644 assets/tabler/LICENSE "$resources/LICENSE-Tabler"
install -m 644 "$source/COPYING.LGPLv2.1" "$resources/LICENSE-FFmpeg"
for formula in libass $(brew deps --installed libass); do
    for notice in "$(brew --prefix "$formula")"/{COPYING,LICENSE,LICENSE.txt}; do
        if [[ -f "$notice" ]]; then
            install -m 644 "$notice" "$resources/LICENSE-${formula##*/}-${notice##*/}"
        fi
    done
done

# libass is loaded at runtime, so it must also be an explicit bundler input.
dylibbundler -b -of -x "$macos/etherisub" -x "$macos/lib/libass.9.dylib" \
    -d "$macos/lib/" -p '@executable_path/lib/' -s "$(brew --prefix)/lib"
if otool -L "$macos/etherisub" "$macos"/lib/*.dylib | awk '/^[[:space:]]+\// && $1 !~ /^\/(usr\/lib|System\/Library)\// { print; found=1 } END { exit !found }'; then
    printf 'The app references libraries outside the bundle.\n' >&2
    exit 1
fi

app_version="$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Etherisub</string>
    <key>CFBundleExecutable</key><string>etherisub</string>
    <key>CFBundleIdentifier</key><string>io.github.artegoser.Etherisub</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>$app_version</string>
    <key>CFBundleShortVersionString</key><string>$app_version</string>
    <key>LSMinimumSystemVersion</key><string>15.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
for library in "$macos"/lib/*.dylib; do
    codesign --force --sign - "$library"
done
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
"$macos/etherisub" --version
ditto -c -k --sequesterRsrc --keepParent "$app" "target/dist/Etherisub-macos-$arch.zip"
