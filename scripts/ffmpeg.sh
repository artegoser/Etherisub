# Shared FFmpeg configuration for the Linux and macOS release builds.
version=9.1
checksum=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
vendor="${FFMPEG_VENDOR_DIR:-$PWD/target/vendor}"
archive="$vendor/ffmpeg-$version.tar.xz"
source="$vendor/ffmpeg-$version"
ffmpeg_linux_prefix="$vendor/ffmpeg-$version-render-filters"
ffmpeg_macos_prefix="$vendor/ffmpeg-$version-macos"

prepare_ffmpeg() {
    mkdir -p "$vendor"

    if [[ ! -f "$archive" ]]; then
        curl --fail --location --retry 2 \
            "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz" -o "$archive.part"
        mv "$archive.part" "$archive"
    fi
    if [[ "$(uname -s)" == Darwin ]]; then
        shasum -a 256 --check <<< "$checksum  $archive"
    else
        sha256sum --check <<< "$checksum  $archive"
    fi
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

prepare_linux_ffmpeg() {
    local prefix="$ffmpeg_linux_prefix"
    local vaapi=false nvenc=false
    prepare_ffmpeg

    if pkg-config --exists libva libva-drm; then
        vaapi=true
    fi

    if pkg-config --exists 'ffnvcodec >= 12.1.14.0' ||
       pkg-config --exists 'ffnvcodec >= 12.0.16.1' 'ffnvcodec < 12.1' ||
       pkg-config --exists 'ffnvcodec >= 11.1.5.3' 'ffnvcodec < 12.0'; then
        nvenc=true
    fi

    if [[ ! -f "$prefix/lib/pkgconfig/libavformat.pc" || ! -f "$prefix/.etherisub-subtitle-muxers" ||
          ( "$vaapi" == true && ! -f "$prefix/.etherisub-vaapi" ) ||
          ( "$nvenc" == true && ! -f "$prefix/.etherisub-nvenc" ) ]]; then
        local options=()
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
        build_ffmpeg "$prefix" "${options[@]}"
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
}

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
