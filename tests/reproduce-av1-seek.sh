#!/usr/bin/env bash
set -euo pipefail

if (( $# != 1 )); then
    printf 'Usage: bash %s OUTPUT.mkv\n' "$0" >&2
    exit 2
fi

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

ffmpeg -hide_banner -loglevel error -f lavfi -i testsrc2=size=480x270:rate=24 \
    -t 25 -c:v libsvtav1 -preset 10 -g 240 -svtav1-params 'irefresh-type=1:lp=4' \
    -crf 38 "$work/open-gop.mkv"

# The first stream supplies frequent keyframes. The second stream is the
# default for playback but has forward keyframes that aren't indexed as seeks.
ffmpeg -hide_banner -loglevel error -n -f lavfi -i testsrc2=size=1280x720:rate=24 \
    -i "$work/open-gop.mkv" -t 25 -map 0:v -map 1:v \
    -c:v:0 libx264 -preset:v:0 ultrafast -g:v:0 24 -c:v:1 copy \
    -disposition:v:0 0 -disposition:v:1 default "$1"

printf 'Open %s in Etherisub and click the time ruler around 10 seconds.\n' "$1"
printf 'The decoder log may report a missing reference for show_existing_frame.\n'
