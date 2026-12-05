# Shared FFmpeg configuration for the Linux and macOS release builds.
version=9.1
checksum=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
vendor="${FFMPEG_VENDOR_DIR:-$PWD/target/vendor}"
archive="$vendor/ffmpeg-$version.tar.xz"
source="$vendor/ffmpeg-$version"
ffmpeg_linux_prefix="$vendor/ffmpeg-$version-render-filters"
ffmpeg_macos_prefix="$vendor/ffmpeg-$version-macos"

fetch_archive() {
    local path="$1" url="$2" hash="$3"
    mkdir -p "$vendor"

    if [[ ! -f "$path" ]]; then
        curl --fail --location --retry 2 "$url" -o "$path.part"
        mv "$path.part" "$path"
    fi
    if [[ "$(uname -s)" == Darwin ]]; then
        shasum -a 256 --check <<< "$hash  $path"
    else
        sha256sum --check <<< "$hash  $path"
    fi
}

prepare_ffmpeg() {
    fetch_archive "$archive" "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz" "$checksum"
}

build_ffmpeg() (
    local_prefix="$1"
    shift
    jobs="$(getconf _NPROCESSORS_ONLN 2>/dev/null || sysctl -n hw.ncpu)"
    tar -xf "$archive" -C "$vendor"
    cd "$source"
    ./configure --prefix="$local_prefix" --enable-static --disable-shared --enable-pic \
        --disable-programs --disable-doc --disable-autodetect --disable-network \
        --disable-avdevice --disable-filters \
        --disable-encoders --enable-encoder=mpeg4 --disable-muxers --enable-muxer=matroska,mp4,mov,webm,ass,srt,webvtt \
        --disable-bsfs --enable-bsf=aac_adtstoasc --disable-protocols \
        --enable-protocol=file --disable-demuxers \
        --enable-demuxer=mov,matroska,avi,mpegts,mpegps,mpegvideo,mp3,wav,flac,ogg,aac,ac3,aiff,asf,flv,ivf,ape,rawvideo,ass,srt,webvtt \
        --disable-decoders \
        --enable-decoder=h264,hevc,av1,vp8,vp9,mpeg1video,mpeg2video,mpeg4,h263,prores,dnxhd,mjpeg,rawvideo,ffv1,theora,wmv1,wmv2,wmv3,vc1,flv,aac,aac_latm,mp3,mp2,opus,vorbis,flac,alac,ac3,eac3,dca,ape,wavpack,wmalossless,wmapro,wmav1,wmav2,pcm_* \
        "$@"
    make -j "$jobs"
    make install
)

prepare_linux_hardware_headers() (
    prefix="$1"
    vulkan_version=1.4.350
    nvidia=nv-codec-headers-12.1.14.0
    vulkan="Vulkan-Headers-$vulkan_version"
    fetch_archive "$vendor/$nvidia.tar.gz" \
        "https://github.com/FFmpeg/nv-codec-headers/releases/download/n12.1.14.0/$nvidia.tar.gz" \
        62b30ab37e4e9be0d0c5b37b8fee4b094e38e570984d56e1135a6b6c2c164c9f
    fetch_archive "$vendor/$vulkan.tar.gz" \
        "https://codeload.github.com/KhronosGroup/Vulkan-Headers/tar.gz/refs/tags/v$vulkan_version" \
        6dd105e5cc7ddab6e7b611ae2c1872740d1727557cc8bf9daf13d6de1e4b3999
    tar -xf "$vendor/$nvidia.tar.gz" -C "$vendor"
    tar -xf "$vendor/$vulkan.tar.gz" -C "$vendor"
    make -C "$vendor/$nvidia" PREFIX="$prefix" install
    cp -R "$vendor/$vulkan/include/vulkan" "$vendor/$vulkan/include/vk_video" "$prefix/include/"
)

prepare_linux_ffmpeg() (
    local prefix="$ffmpeg_linux_prefix"
    local release_acceleration="${FFMPEG_RELEASE_ACCELERATION:-false}"
    local vaapi=false nvidia=false vulkan=false
    prepare_ffmpeg

    local options=()
    if [[ "$release_acceleration" == true ]]; then
        if [[ ! -f "$prefix/lib/pkgconfig/ffnvcodec.pc" || ! -f "$prefix/include/vk_video/vulkan_video_codec_vp9std_decode.h" ]]; then
            prepare_linux_hardware_headers "$prefix"
        fi
        export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
        options+=("--extra-cflags=-I$prefix/include")
        vulkan=true
    # FFmpeg's Vulkan decoder includes the VP9 structures introduced in 1.4.317.
    elif pkg-config --atleast-version=1.4.317 vulkan; then
        vulkan=true
    fi

    if pkg-config --exists libva libva-drm; then
        vaapi=true
    fi

    if pkg-config --exists 'ffnvcodec >= 12.1.14.0' ||
       pkg-config --exists 'ffnvcodec >= 12.0.16.1' 'ffnvcodec < 12.1' ||
       pkg-config --exists 'ffnvcodec >= 11.1.5.3' 'ffnvcodec < 12.0'; then
        nvidia=true
    fi

    if [[ ! -f "$prefix/lib/pkgconfig/libavformat.pc" || ! -f "$prefix/.etherisub-subtitle-muxers" ||
          ( "$vaapi" == true && ! -f "$prefix/.etherisub-vaapi" ) ||
          ( "$nvidia" == true && ! -f "$prefix/.etherisub-nvidia-codecs" ) ||
          ( "$vulkan" == true && ! -f "$prefix/.etherisub-vulkan" ) ]]; then
        if ! command -v nasm >/dev/null; then
            options+=(--disable-x86asm)
        fi
        if "$vulkan"; then
            options+=(--enable-vulkan)
        fi
        if "$vaapi"; then
            options+=(--enable-vaapi --enable-encoder=h264_vaapi --enable-filter=scale_vaapi)
        fi
        if "$nvidia"; then
            options+=(--enable-ffnvcodec --enable-cuda --enable-nvdec --enable-nvenc --enable-encoder=h264_nvenc)
        fi
        build_ffmpeg "$prefix" "${options[@]}"
        touch "$prefix/.etherisub-subtitle-muxers"
        rm -f -- "$prefix"/.etherisub-{vaapi,nvidia-codecs,vulkan}
        if "$vaapi"; then touch "$prefix/.etherisub-vaapi"; fi
        if "$nvidia"; then touch "$prefix/.etherisub-nvidia-codecs"; fi
        if "$vulkan"; then touch "$prefix/.etherisub-vulkan"; fi
    fi

    if [[ "$release_acceleration" == true ]]; then
        local symbols
        symbols="$(nm --defined-only "$prefix/lib/libavcodec.a")"
        for symbol in ff_h264_vaapi_hwaccel ff_h264_vulkan_hwaccel ff_h264_nvdec_hwaccel ff_h264_nvenc_encoder; do
            if ! grep -q " $symbol\$" <<< "$symbols"; then
                printf 'Missing FFmpeg hardware backend: %s\n' "$symbol" >&2
                return 1
            fi
        done
    fi
)

prepare_macos_ffmpeg() {
    prepare_ffmpeg
    if [[ "${FFMPEG_CACHE_HIT:-false}" == true && -f "$ffmpeg_macos_prefix/lib/pkgconfig/libavformat.pc" ]]; then
        return
    fi

    local options=(--enable-videotoolbox --enable-encoder=h264_videotoolbox)
    if ! command -v nasm >/dev/null; then
        options+=(--disable-x86asm)
    fi
    build_ffmpeg "$ffmpeg_macos_prefix" "${options[@]}"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    set -euo pipefail
    case "${1:-}" in
        linux) prepare_linux_ffmpeg ;;
        macos) prepare_macos_ffmpeg ;;
        *) printf 'Usage: bash scripts/ffmpeg.sh {linux|macos}\n' >&2; exit 2 ;;
    esac
fi
