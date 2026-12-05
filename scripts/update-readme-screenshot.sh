#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

for command in cargo curl ffmpeg python3 mutter pipewire wireplumber dbus-run-session; do
    command -v "$command" >/dev/null || { printf 'Missing %s\n' "$command" >&2; exit 1; }
done
python3 - <<'PY'
import cairo
import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gst

Gst.init(None)
for name in ("pipewiresrc", "pngenc", "appsink", "videoconvert"):
    if Gst.ElementFactory.find(name) is None:
        raise SystemExit(f"Missing GStreamer element {name}")
PY

cache="$PWD/target/readme-screenshot"
mkdir -p "$cache"
source_file="$cache/Spring.webm"
if [[ ! -f "$source_file" ]]; then
    # Spring © Blender Foundation, CC BY 4.0.
    curl --fail --location --silent --show-error --retry 2 \
        --user-agent 'Etherisub README screenshot (https://github.com/artegoser/Etherisub)' \
        'https://upload.wikimedia.org/wikipedia/commons/a/a5/Spring_-_Blender_Open_Movie.webm' \
        -o "$source_file.part"
    mv "$source_file.part" "$source_file"
fi
sha256sum --check <<< "d691a199035cc7d295210b286f8f6734893c7d4358d228081af6f0da98a56343  $source_file"

work="$(mktemp -d "$cache/run.XXXXXXXX")"
trap 'rm -rf -- "$work"' EXIT
helper="$PWD/scripts/readme-screenshot.py"

cargo build --locked
editor="$PWD/target/debug/etherisub"
ffmpeg -v error -ss 296 -i "$source_file" -t 38 -vf 'scale=1920:804,fps=24' \
    -c:v libx264 -preset fast -crf 18 -c:a aac -ac 2 \
    -metadata:s:a:0 title=Soundtrack -metadata:s:a:0 language=zxx "$work/Spring.mkv"
# The fixture defines all demo captions, styles, keyframes, and the playhead.
python3 "$helper" project "$work/Spring.json"
"$editor" convert "$work/Spring.json" "$work/Spring.ether"

# Give the compositor and application a private session bus, config and runtime.
export GIO_USE_VFS=local
tests/run-isolated-desktop.sh bash -s -- "$editor" "$work" "$helper" <<'DESKTOP'
set -euo pipefail
editor="$1"
work="$2"
helper="$3"
export LIBGL_ALWAYS_SOFTWARE=1 ETHERISUB_DEBUG=1 TMPDIR="$XDG_RUNTIME_DIR"
pipewire >"$work/pipewire.log" 2>&1 &
audio=$!
wireplumber >"$work/wireplumber.log" 2>&1 &
audio_session=$!
mutter --headless --wayland --no-x11 --virtual-monitor 1440x960 \
    --wayland-display "$WAYLAND_DISPLAY" >"$work/compositor.log" 2>&1 &
compositor=$!
app=
stop_desktop() {
    if [[ -n "$app" ]]; then
        kill "$app" 2>/dev/null || true
        wait "$app" 2>/dev/null || true
    fi
    kill "$compositor" "$audio_session" "$audio" 2>/dev/null || true
    wait "$compositor" "$audio_session" "$audio" 2>/dev/null || true
}
trap stop_desktop EXIT
for _ in {1..100}; do
    [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
    kill -0 "$compositor" 2>/dev/null || { cat "$work/compositor.log" >&2; exit 1; }
    sleep 0.1
done
"$editor" open "$work/Spring.ether" >"$work/editor.log" 2>&1 &
app=$!
ready=false
for _ in {1..150}; do
    if grep -q 'media.first_frame' "$TMPDIR"/etherisub-debug-*.log 2>/dev/null &&
       grep -q 'media.waveform.ready' "$TMPDIR"/etherisub-debug-*.log 2>/dev/null; then
        ready=true
        break
    fi
    kill -0 "$app" 2>/dev/null || break
    sleep 0.1
done
if [[ "$ready" != true ]]; then
    cat "$work/editor.log" "$TMPDIR"/etherisub-debug-*.log >&2
    exit 1
fi
python3 "$helper" capture "$work/editor.png"
DESKTOP

mkdir -p assets/readme
python3 "$helper" frame "$work/editor.png" "$work/framed.png"
ffmpeg -v error -i "$work/framed.png" -frames:v 1 -c:v libwebp -lossless 1 \
    -compression_level 6 "$work/editor.webp"
install -m 644 "$work/editor.webp" assets/readme/editor.webp
printf 'Updated assets/readme/editor.webp\n'
