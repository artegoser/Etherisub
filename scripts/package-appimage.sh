#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

arch="$(uname -m)"
case "$arch" in
    x86_64) checksum=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 ;;
    aarch64) checksum=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158 ;;
    *) printf 'Unsupported AppImage architecture: %s\n' "$arch" >&2; exit 1 ;;
esac

portable="$PWD/target/dist/Etherisub"
output="$PWD/target/dist/Etherisub-linux-$arch.AppImage"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
appdir="$work/Etherisub.AppDir"
mkdir -p "$appdir/lib"

install -m 755 "$portable/etherisub" "$appdir/etherisub"
install -m 644 "$portable"/LICENSE* "$appdir/"
# Use the host loader and C/C++ runtimes so the app can load host graphics drivers.
for library in "$portable"/lib/*; do
    case "${library##*/}" in
        loader|ld-*.so*|libc.so.*|libdl.so.*|libm.so.*|libpthread.so.*|librt.so.*|libresolv.so.*|libstdc++.so.*|libgcc_s.so.*)
            continue ;;
    esac
    install -m 644 "$library" "$appdir/lib/"
done

cat > "$appdir/AppRun" <<'APP_RUN'
#!/bin/sh
set -eu
dir=${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}
export LD_LIBRARY_PATH="$dir/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$dir/etherisub" "$@"
APP_RUN
chmod +x "$appdir/AppRun"

cat > "$appdir/etherisub.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Etherisub
Comment=Subtitle and motion editor
Exec=etherisub
Icon=etherisub
Terminal=false
Categories=AudioVideo;Video;
DESKTOP
install -m 644 assets/tabler/typography.svg "$appdir/etherisub.svg"
desktop-file-validate "$appdir/etherisub.desktop"

tool="$work/appimagetool"
curl --fail --location --retry 2 \
    "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$arch.AppImage" -o "$tool"
sha256sum --check <<< "$checksum  $tool"
chmod +x "$tool"
# The verified tool already embeds the runtime for this architecture.
head -c "$("$tool" --appimage-offset)" "$tool" > "$work/runtime"
ARCH="$arch" "$tool" --appimage-extract-and-run --no-appstream --runtime-file "$work/runtime" "$appdir" "$output"
"$output" --appimage-extract-and-run --version
