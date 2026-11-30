#!/usr/bin/env bash
set -euo pipefail

tests_dir=$(cd -- "$(dirname -- "$0")" && pwd)
desktop_runtime=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
desktop_bus=${DBUS_SESSION_BUS_ADDRESS:-}

"$tests_dir/run-isolated-desktop.sh" bash -s -- "$desktop_runtime" "$desktop_bus" <<'CHECK'
set -euo pipefail

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

[[ $XDG_RUNTIME_DIR != "$1" && $DBUS_SESSION_BUS_ADDRESS != "$2" ]] ||
    fail 'The test reused the desktop runtime or bus.'
[[ $(stat -c '%a' "$XDG_RUNTIME_DIR") == 700 ]] ||
    fail 'The test runtime directory must be private.'

# Inspect the bus itself without activating any desktop services. Checking the
# test shell alone would miss a runtime directory set after the daemon starts.
reply=$(gdbus call --session --timeout 5 --dest org.freedesktop.DBus \
    --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.GetConnectionUnixProcessID org.freedesktop.DBus)
[[ $reply =~ ^\(uint32\ ([0-9]+),\)$ ]] || fail 'Could not identify the test bus.'
daemon_environment=/proc/${BASH_REMATCH[1]}/environ

for variable in XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME WAYLAND_DISPLAY; do
    grep -zFxq -- "$variable=${!variable}" "$daemon_environment" ||
        fail "The test bus did not inherit the isolated $variable."
done

printf '%s\n' 'Desktop test runtime and D-Bus activation environment are isolated.'
CHECK
