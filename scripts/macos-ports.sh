#!/usr/bin/env bash
# The DMG needs license notices even on a runner without a MacPorts registry.
collect_macports_notices() {
    local resources="$1" ports package files notice
    ports=$(port -q rdeps --no-build --no-test libass)
    for package in libass $ports; do
        files=$(port -q contents "$package")
        while IFS= read -r notice; do
            notice="${notice#"${notice%%[![:space:]]*}"}"
            case "${notice##*/}" in
                COPYING*|LICENSE*|COPYRIGHT*)
                    if [[ -f "$notice" ]]; then
                        install -m 644 "$notice" "$resources/LICENSE-$package-${notice##*/}"
                    fi
                    ;;
            esac
        done <<< "$files"
    done
}

install_macports_tools() {
    local package
    package="$RUNNER_TEMP/MacPorts-2.12.7-15-Sequoia.pkg"
    curl --fail --location --retry 2 \
      https://github.com/macports/macports-base/releases/download/v2.12.7/MacPorts-2.12.7-15-Sequoia.pkg \
      -o "$package"
    shasum -a 256 --check <<< "87b2e87ed7adc4aca947b42eb7ff991614cc0edfccb486237f2bbc75f28aae63  $package"
    sudo installer -pkg "$package" -target /
    sudo /opt/local/bin/port install pkgconfig libass dylibbundler nasm
}

cache_macports_tools() {
    local prefix="$1" cache="$2"
    mkdir -p "$cache/bin" "$cache/notices"
    collect_macports_notices "$cache/notices"
    cp -L "$prefix/bin/"{nasm,pkg-config,dylibbundler} "$cache/bin/"
    # Preserve dylib symlinks and subdirectories without caching ports trees,
    # package archives, build directories or the installation registry.
    (
        cd "$prefix"
        find lib \( -name '*.dylib' -o -name '*.pc' \) -print0 |
            tar -cf - --null -T -
    ) | tar -xf - -C "$cache"
}

prepare_macports() {
    local prefix="$1" cache="$2"
    if [[ -x "$cache/bin/pkg-config" && -x "$cache/bin/nasm" &&
          -x "$cache/bin/dylibbundler" && -d "$cache/notices" &&
          ( -f "$cache/lib/libass.9.dylib" || -L "$cache/lib/libass.9.dylib" ) &&
          ! -e "$prefix" ]]; then
        # The installed tools and their dylibs reference this absolute prefix.
        echo "Using cached Intel Mac dependencies"
        sudo ln -s "$cache" "$prefix"
    else
        install_macports_tools
        export PATH="$prefix/bin:$PATH"
        cache_macports_tools "$prefix" "$cache"
    fi
    "$prefix/bin/pkg-config" --version
    "$prefix/bin/nasm" -v
    test -x "$prefix/bin/dylibbundler"
    test -s "$prefix/lib/libass.9.dylib"
    echo "$prefix/bin" >> "$GITHUB_PATH"
    echo "MACPORTS_PREFIX=$prefix" >> "$GITHUB_ENV"
    echo "MACPORTS_NOTICES=$cache/notices" >> "$GITHUB_ENV"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    set -euo pipefail
    prepare_macports /opt/local "$RUNNER_TEMP/etherisub-macports"
fi
