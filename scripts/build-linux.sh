#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

version=9.1
checksum=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
vendor="$PWD/target/vendor"
prefix="$vendor/ffmpeg-$version-render-filters"
archive="$vendor/ffmpeg-$version.tar.xz"
source="$vendor/ffmpeg-$version"
jobs="$(getconf _NPROCESSORS_ONLN)"
mkdir -p "$vendor"

if [[ ! -f "$archive" ]]; then
    curl --fail --location --retry 2 \
        "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz" -o "$archive.part"
    mv "$archive.part" "$archive"
fi
sha256sum --check <<< "$checksum  $archive"

vaapi=false
if pkg-config --exists libva libva-drm; then
    vaapi=true
fi

nvenc=false
if pkg-config --exists 'ffnvcodec >= 12.1.14.0' ||
   pkg-config --exists 'ffnvcodec >= 12.0.16.1' 'ffnvcodec < 12.1' ||
   pkg-config --exists 'ffnvcodec >= 11.1.5.3' 'ffnvcodec < 12.0'; then
    nvenc=true
fi

if [[ ! -f "$prefix/lib/pkgconfig/libavformat.pc" || ! -f "$prefix/.etherisub-subtitle-muxers" ||
      ( "$vaapi" == true && ! -f "$prefix/.etherisub-vaapi" ) ||
      ( "$nvenc" == true && ! -f "$prefix/.etherisub-nvenc" ) ]]; then
    tar -xJf "$archive" -C "$vendor"
    options=()
    if ! command -v nasm >/dev/null; then
        options+=(--disable-x86asm)
    fi
    if pkg-config --atleast-version=1.3.277 vulkan; then
        options+=(--enable-vulkan)
    fi
    if "$vaapi"; then
        options+=(--enable-vaapi --enable-encoder=h264_vaapi --enable-filter=scale_vaapi)
    fi
    if "$nvenc"; then
        options+=(--enable-ffnvcodec --enable-nvenc --enable-encoder=h264_nvenc)
    fi
    (
        cd "$source"
        ./configure --prefix="$prefix" --enable-static --disable-shared --enable-pic \
            --disable-programs --disable-doc --disable-autodetect --disable-network \
            --disable-avdevice --disable-filters \
            --disable-encoders --enable-encoder=mpeg4 --disable-muxers --enable-muxer=matroska,mp4,mov,webm,ass,srt,webvtt \
            --disable-bsfs --enable-bsf=aac_adtstoasc --disable-protocols \
            --enable-protocol=file --disable-demuxers \
            --enable-demuxer=mov,matroska,avi,mpegts,mpegps,mpegvideo,mp3,wav,flac,ogg,aac,ac3,aiff,asf,flv,ivf,ape,rawvideo,ass,srt,webvtt \
            --disable-decoders \
            --enable-decoder=h264,hevc,av1,vp8,vp9,mpeg1video,mpeg2video,mpeg4,h263,prores,dnxhd,mjpeg,rawvideo,ffv1,theora,wmv1,wmv2,wmv3,vc1,flv,aac,aac_latm,mp3,mp2,opus,vorbis,flac,alac,ac3,eac3,dca,ape,wavpack,wmalossless,wmapro,wmav1,wmav2,pcm_* \
            "${options[@]}"
        make -j "$jobs"
        make install
    )
    touch "$prefix/.etherisub-subtitle-muxers"
    if "$vaapi"; then
        touch "$prefix/.etherisub-vaapi"
    else
        rm -f -- "$prefix/.etherisub-vaapi"
    fi
    if "$nvenc"; then
        touch "$prefix/.etherisub-nvenc"
    else
        rm -f -- "$prefix/.etherisub-nvenc"
    fi
fi

export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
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
printf 'Portable desktop application at %s\n' "$dist/Etherisub"
tar -C "$PWD/target/dist" -czf "$PWD/target/dist/Etherisub-linux-$(uname -m).tar.gz" Etherisub
