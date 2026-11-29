#!/bin/bash
# Packs Ycode for macOS, for Homebrew and for unpacking by hand.
#   <out-dir>/ycode-macos.tar.gz                  bin/ycode, share/ycode/..., share/doc/ycode/...
#   <out-dir>/ycode-<version>.all.bottle.tar.gz  the same under ycode/<version>/
# share/ycode holds flutter-shells/flutter-shell-*.zip, which ycode finds in
# ../share/ycode/flutter-shells, and ycode.vsix when given.
# Usage: tools/package-macos.sh <ycode-binary> <flutter-shells-dir> <version> <out-dir> [ycode.vsix]
set -euo pipefail
binary=$1 shells=$2 version=$3 out=$4 vsix=${5:-}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
keg="$stage/ycode/$version"
install -d "$keg/bin" "$keg/share/ycode/flutter-shells"
install -m 755 "$binary" "$keg/bin/ycode"
shopt -s nullglob
zips=("$shells"/flutter-shell-*.zip)
(( ${#zips[@]} )) || { echo "No flutter-shell-*.zip in $shells" >&2; exit 1; }
install -m 644 "${zips[@]}" "$keg/share/ycode/flutter-shells/"
if [[ -n "$vsix" ]]; then install -m 644 "$vsix" "$keg/share/ycode/ycode.vsix"; fi
# GPL-3.0 and the notices of the code the binary contains.
repo=$(cd "$(dirname "$0")/.." && pwd)
install -d "$keg/share/doc/ycode"
install -m 644 "$repo/LICENSE" "$keg/share/doc/ycode/LICENSE"
python3 "$repo/tools/third-party-licenses.py" aarch64-apple-darwin "$keg/share/doc/ycode/THIRD-PARTY-LICENSES.txt" >/dev/null
# Apple silicon runs only signed code; the linker's ad-hoc signature doesn't
# survive lipo, so sign the final binary.
codesign --force --sign - "$keg/bin/ycode"
mkdir -p "$out"
tar -czf "$out/ycode-macos.tar.gz" -C "$keg" bin share
tar -czf "$out/ycode-$version.all.bottle.tar.gz" -C "$stage" ycode
ls "$out"
