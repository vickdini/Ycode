#!/bin/bash
# Prints the Homebrew formula for the packages tools/package-macos.sh made.
# Usage: tools/homebrew-formula.sh <version> <download-dir-url> <ycode-macos.tar.gz> <bottle.tar.gz>
# The download directory must serve both files under their own names.
set -euo pipefail
version=$1 url=${2%/} tarball=$3 bottle=$4
expected="ycode-$version.all.bottle.tar.gz"
[[ "$(basename "$bottle")" == "$expected" ]] || { echo "The bottle must be named $expected" >&2; exit 1; }
sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
sed -e "s|@VERSION@|$version|" -e "s|@URL@|$url|g" -e "s|@SHA256@|$(sha "$tarball")|" \
  -e "s|@BOTTLE_SHA256@|$(sha "$bottle")|" "$(dirname "$0")/../packaging/homebrew/ycode.rb.in"
