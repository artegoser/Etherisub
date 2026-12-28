#!/usr/bin/env bash
# Native project and export tools, using a disposable editor and nested compositor.
set -euo pipefail
cd "$(dirname "$0")/.."
tests/run-isolated-desktop.sh bash -seu <<'DESKTOP'
export TMPDIR="$XDG_RUNTIME_DIR" HOME="$XDG_RUNTIME_DIR/home" LIBGL_ALWAYS_SOFTWARE=1 GIO_USE_VFS=local
mkdir -p "$HOME" "$XDG_CONFIG_HOME/etherisub"
printf '{"mcp_on_startup":true}' >"$XDG_CONFIG_HOME/etherisub/settings.json"
printf '1\n00:00:00,000 --> 00:00:02,000\nEmbedded line\n\n' >"$TMPDIR/a.srt"
ffmpeg -nostdin -v error -f lavfi -i testsrc2=s=320x180:d=8 -f lavfi -i color=red:s=240x240:d=8 \
    -f lavfi -i sine=frequency=550:duration=8,volume=0.25 -f lavfi -i sine=frequency=880:duration=8 \
    -i "$TMPDIR/a.srt" -map 0:v -map 1:v -map 2:a -map 3:a -map 4:s \
    -c:v mpeg4 -c:a pcm_s16le -c:s srt "$TMPDIR/multi.mkv"
if [[ -n "${TEST_X11:-}" ]]; then
    mutter --headless --wayland --virtual-monitor 1800x1150 --wayland-display "$WAYLAND_DISPLAY" \
        -- env -u WAYLAND_DISPLAY python3 -u tests/mcp_projects.py
else
    mutter --headless --wayland --no-x11 --virtual-monitor 1440x960 --wayland-display "$WAYLAND_DISPLAY" \
        -- python3 -u tests/mcp_projects.py
fi
DESKTOP
