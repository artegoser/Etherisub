#!/usr/bin/env bash
set -euo pipefail

if (( $# == 0 )); then
    printf 'Usage: %s COMMAND [ARGUMENTS...]\n' "$0" >&2
    exit 2
fi

test_root=$(mktemp -d /tmp/etherisub-desktop.XXXXXXXX)
cleanup_test_desktop() {
    # The portal can take a moment to release its private mount after D-Bus exits.
    for _ in {1..50}; do
        mountpoint -q "$test_root/runtime/doc" || break
        sleep 0.1
    done
    rm -rf --one-file-system -- "$test_root"
}
trap cleanup_test_desktop EXIT
mkdir -m 700 -- "$test_root"/{runtime,config,data,cache,state}

# D-Bus-activated services inherit the daemon's environment. Set these before
# starting the bus so the document portal can only mount in the test runtime.
export XDG_RUNTIME_DIR="$test_root/runtime"
export XDG_CONFIG_HOME="$test_root/config"
export XDG_DATA_HOME="$test_root/data"
export XDG_CACHE_HOME="$test_root/cache"
export XDG_STATE_HOME="$test_root/state"
export WAYLAND_DISPLAY=etherisub-test
unset DISPLAY XAUTHORITY WAYLAND_SOCKET PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR
unset PULSE_SERVER PULSE_RUNTIME_PATH

dbus-run-session -- "$@"
