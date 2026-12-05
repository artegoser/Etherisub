#!/usr/bin/env bash
set -euo pipefail

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
repo="$GITHUB_REPOSITORY"
endpoint="repos/$repo/releases/$RELEASE_ID"
assets_dir="${1:?Pass the directory containing the release packages}"
files=(
    Etherisub-linux-x86_64.AppImage
    Etherisub-linux-aarch64.AppImage
    Etherisub-macos-x86_64.dmg
    Etherisub-macos-arm64.dmg
    Etherisub-windows-x64-setup.exe
    Etherisub-windows-arm64-setup.exe
)
labels=(
    'Linux x86_64 AppImage'
    'Linux ARM64 AppImage'
    'macOS Intel DMG'
    'macOS Apple Silicon DMG'
    'Windows x64 installer'
    'Windows ARM64 installer'
)
gh api "$endpoint" > "$work/release.json"
jq -e --arg tag "$RELEASE_TAG" '.tag_name == $tag' "$work/release.json" > /dev/null

missing=()
for file in "${files[@]}"; do
    if [[ ! -s "$assets_dir/$file" ]]; then
        printf 'Missing release package: %s\n' "$file" >&2
        exit 1
    fi
    if ! jq -e --arg file "$file" 'any(.assets[]; .name == $file and .state == "uploaded")' "$work/release.json" > /dev/null; then
        missing+=("$assets_dir/$file")
    fi
done
if (( ${#missing[@]} )); then
    if jq -e '.immutable == true' "$work/release.json" > /dev/null; then
        printf 'This release is immutable. GitHub requires its packages to be uploaded before publication.\n' >&2
        exit 1
    fi
    gh release upload --repo "$repo" -- "$RELEASE_TAG" "${missing[@]}"
fi

# Read the current body again to keep edits made while the builds were running.
gh api "$endpoint" > "$work/release.json"
begin='<!-- etherisub-release:begin -->'
end='<!-- etherisub-release:end -->'
jq -r '.body // ""' "$work/release.json" |
    awk -v begin="$begin" -v end="$end" '
        $0 == begin { managed = 1; next }
        $0 == end { managed = 0; next }
        !managed && /^[[:space:]]*$/ { if (seen) blank = blank $0 "\n"; next }
        !managed { printf "%s", blank; print; blank = ""; seen = 1 }
    ' > "$work/custom-notes"

repo_url="${GITHUB_SERVER_URL:-https://github.com}/$repo"
tag_url="$(jq -rn --arg tag "$RELEASE_TAG" '$tag | @uri')"
{
    printf '%s\n## Downloads\n\n' "$begin"
    for i in "${!files[@]}"; do
        jq -e --arg file "${files[i]}" 'any(.assets[]; .name == $file and .state == "uploaded")' \
            "$work/release.json" > /dev/null
        printf -- '- [%s](<%s/releases/download/%s/%s>)\n' "${labels[i]}" "$repo_url" "$tag_url" "${files[i]}"
    done
    if previous="$(git describe --tags --abbrev=0 --first-parent --match 'v[0-9]*' "${GITHUB_SHA}^" 2>/dev/null)"; then
        previous_url="$(jq -rn --arg tag "$previous" '$tag | @uri')"
        printf '\n[Full changelog](<%s/compare/%s...%s>)\n' "$repo_url" "$previous_url" "$tag_url"
    fi
    printf '\n%s\n' "$end"
    if [[ -s "$work/custom-notes" ]]; then
        printf '\n'
        cat "$work/custom-notes"
    fi
} > "$work/notes"

jq --rawfile body "$work/notes" -n '{body: $body}' |
    gh api --method PATCH "$endpoint" --input - --silent
