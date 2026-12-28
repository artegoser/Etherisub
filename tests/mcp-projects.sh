#!/usr/bin/env bash
# Native project and export tools, using a disposable editor and nested compositor.
set -euo pipefail
cd "$(dirname "$0")/.."
tests/run-isolated-desktop.sh bash -seu <<'DESKTOP'
export TMPDIR="$XDG_RUNTIME_DIR" HOME="$XDG_RUNTIME_DIR/home" LIBGL_ALWAYS_SOFTWARE=1 GIO_USE_VFS=local
mkdir -p "$HOME" "$XDG_CONFIG_HOME/etherisub"
printf '{"mcp_on_startup":true}' >"$XDG_CONFIG_HOME/etherisub/settings.json"
mutter --headless --wayland --no-x11 --virtual-monitor 1440x960 \
    --wayland-display "$WAYLAND_DISPLAY" >"$TMPDIR/mutter.log" 2>&1 &
compositor=$!
trap 'kill "$compositor" ${nested:+"$nested"} 2>/dev/null || true; wait || true' EXIT
for _ in {1..100}; do
    [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
    sleep 0.1
done
if [[ -n "${TEST_X11:-}" ]]; then
    Xwayland -displayfd 3 -geometry 1360x860 -nolisten tcp 3>"$TMPDIR/display" &
    nested=$!
    for _ in {1..100}; do
        [[ -s "$TMPDIR/display" ]] && break
        sleep 0.1
    done
    export DISPLAY=":$(cat "$TMPDIR/display")"
    unset WAYLAND_DISPLAY
fi
printf '1\n00:00:00,000 --> 00:00:02,000\nEmbedded line\n\n' >"$TMPDIR/a.srt"
ffmpeg -nostdin -v error -f lavfi -i testsrc2=s=320x180:d=8 -f lavfi -i color=red:s=240x240:d=8 \
    -f lavfi -i sine=frequency=550:duration=8 -f lavfi -i sine=frequency=880:duration=8 \
    -i "$TMPDIR/a.srt" -map 0:v -map 1:v -map 2:a -map 3:a -map 4:s \
    -c:v mpeg4 -c:a pcm_s16le -c:s srt "$TMPDIR/multi.mkv"
python3 -u tests/mcp_projects.py
DESKTOP
