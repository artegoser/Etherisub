#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

source scripts/ffmpeg.sh
if [[ "${FFMPEG_PREPARED:-false}" != true ]]; then
    prepare_linux_ffmpeg
fi

export PKG_CONFIG_PATH="$ffmpeg_linux_prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
cargo build --release --locked --features static-ffmpeg
if readelf -d target/release/etherisub | grep -E 'NEEDED.*lib(av|sw)'; then
    echo "The release links to shared FFmpeg libraries" >&2
    exit 1
fi
printf 'Release binary at %s\n' "$PWD/target/release/etherisub"

ass_library="$(ldconfig -p | awk '$1 == "libass.so.9" && !seen { print $NF; seen = 1 }')"
if [[ ! -f "$ass_library" ]]; then
    echo "Install libass on the build machine to include the subtitle renderer in the release." >&2
    exit 1
fi

dist="$PWD/target/dist/Etherisub"
mkdir -p "$dist/lib"
install -m 755 target/release/etherisub "$dist/etherisub"
install -m 644 "$ass_library" "$dist/lib/libass.so.9"
while read -r name path; do
    if [[ -f "$path" ]]; then
        install -m 644 "$path" "$dist/lib/$name"
    fi
done < <(ldd "$dist/etherisub" "$ass_library" | awk '$2 == "=>" && $3 ~ /^\// { print $1, $3 }' | sort -u)

loader="$(readelf -l "$dist/etherisub" | sed -n 's/.*Requesting program interpreter: \(.*\)\]/\1/p')"
install -m 755 "$loader" "$dist/lib/loader"
install -m 755 scripts/etherisub-launcher "$dist/Etherisub"
install -m 644 LICENSE "$dist/LICENSE"
install -m 644 assets/tabler/LICENSE "$dist/LICENSE-Tabler"
install -m 644 crates/track-sync/model/LICENSE "$dist/LICENSE-Subaligner"
tar -xOf "$archive" "ffmpeg-$version/COPYING.LGPLv2.1" > "$dist/LICENSE-FFmpeg"
printf 'Portable desktop application at %s\n' "$dist/Etherisub"
tar -C "$PWD/target/dist" -czf "$PWD/target/dist/Etherisub-linux-$(uname -m).tar.gz" Etherisub
