# Shared FFmpeg configuration for the Linux and macOS release builds.
version=9.1
checksum=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
vendor="${FFMPEG_VENDOR_DIR:-$PWD/target/vendor}"
archive="$vendor/ffmpeg-$version.tar.xz"
source="$vendor/ffmpeg-$version"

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
