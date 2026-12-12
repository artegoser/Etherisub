#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

source scripts/ffmpeg.sh
if [[ "${FFMPEG_PREPARED:-false}" != true ]]; then
    prepare_macos_ffmpeg
fi
export PKG_CONFIG_PATH="$ffmpeg_macos_prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
cargo build --release --locked --features static-ffmpeg

arch="$(uname -m)"
work="$(mktemp -d)"
mounted=
cleanup() {
    if [[ -n "$mounted" ]]; then
        hdiutil detach "$mounted" || return
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
volume="$work/volume"
app="$volume/Etherisub.app"
macos="$app/Contents/MacOS"
resources="$app/Contents/Resources"
mkdir -p "$macos/lib" "$resources" target/dist
install -m 755 target/release/etherisub "$macos/etherisub"
if [[ -n "${MACPORTS_PREFIX:-}" ]]; then
    library_dir="$MACPORTS_PREFIX/lib"
    libass_dir="$library_dir"
else
    library_dir="$(brew --prefix)/lib"
    libass_dir="$(brew --prefix libass)/lib"
fi
install -m 755 "$libass_dir/libass.9.dylib" "$macos/lib/libass.9.dylib"
install -m 644 LICENSE "$resources/LICENSE"
install -m 644 assets/tabler/LICENSE "$resources/LICENSE-Tabler"
install -m 644 crates/track-sync/model/LICENSE "$resources/LICENSE-Subaligner"
tar -xOf "$archive" "ffmpeg-$version/COPYING.LGPLv2.1" > "$resources/LICENSE-FFmpeg"

iconset="$work/Etherisub.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" assets/etherisub.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
    retina=$((size * 2))
    sips -z "$retina" "$retina" assets/etherisub.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$resources/Etherisub.icns"

if [[ -n "${MACPORTS_PREFIX:-}" ]]; then
    ports=$(port -q rdeps --no-build --no-test libass)
    for package in libass $ports; do
        files=$(port -q contents "$package")
        while IFS= read -r notice; do
            notice="${notice#"${notice%%[![:space:]]*}"}"
            case "${notice##*/}" in
                COPYING*|LICENSE*|COPYRIGHT*)
                    if [[ -f "$notice" ]]; then
                        install -m 644 "$notice" "$resources/LICENSE-$package-${notice##*/}"
                    fi
                    ;;
            esac
        done <<< "$files"
    done
else
    for formula in libass $(brew deps --installed libass); do
        for notice in "$(brew --prefix "$formula")"/{COPYING,LICENSE,LICENSE.txt}; do
            if [[ -f "$notice" ]]; then
                install -m 644 "$notice" "$resources/LICENSE-${formula##*/}-${notice##*/}"
            fi
        done
    done
fi

# libass is loaded at runtime, so it must also be an explicit bundler input.
dylibbundler -b -of -x "$macos/etherisub" -x "$macos/lib/libass.9.dylib" \
    -d "$macos/lib/" -p '@executable_path/lib/' -s "$library_dir"
# dylibbundler rewrites IDs for libraries it copies, so set the ID of our input too.
install_name_tool -id '@executable_path/lib/libass.9.dylib' "$macos/lib/libass.9.dylib"
if otool -L "$macos/etherisub" "$macos"/lib/*.dylib | awk '/^[[:space:]]+\// && $1 !~ /^\/(usr\/lib|System\/Library)\// { print; found=1 } END { exit !found }'; then
    printf 'The app references libraries outside the bundle.\n' >&2
    exit 1
fi

app_version="$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)"
bundle_version="${app_version%%[-+]*}"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Etherisub</string>
    <key>CFBundleExecutable</key><string>etherisub</string>
    <key>CFBundleIconFile</key><string>Etherisub.icns</string>
    <key>CFBundleIdentifier</key><string>io.github.artegoser.Etherisub</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>$bundle_version</string>
    <key>CFBundleShortVersionString</key><string>$bundle_version</string>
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

ln -s /Applications "$volume/Applications"
image="$work/Etherisub-macos-$arch.dmg"
# Background services on macOS runners can temporarily hold the disk image open.
for attempt in 1 2 3 4 5; do
    if output=$(hdiutil create -srcfolder "$volume" -volname Etherisub -fs HFS+ -format UDZO "$image" 2>&1); then
        printf '%s\n' "$output"
        break
    fi
    printf '%s\n' "$output" >&2
    if [[ "$attempt" == 5 || "$output" != *"Resource busy"* ]]; then
        exit 1
    fi
    rm -f -- "$image"
    sleep "$((attempt * 3))"
done
mount="$work/mount"
mkdir "$mount"
hdiutil attach -readonly -nobrowse -mountpoint "$mount" "$image"
mounted="$mount"
test "$(readlink "$mounted/Applications")" = /Applications
codesign --verify --deep --strict "$mounted/Etherisub.app"
"$mounted/Etherisub.app/Contents/MacOS/etherisub" --version
hdiutil detach "$mounted"
mounted=
mv "$image" target/dist/
