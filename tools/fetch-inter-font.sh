#!/bin/sh
# Fetches assets/fonts/InterVariable.ttf and InterVariable-Italic.ttf, the
# variable fonts (wght 100-900, opsz 14-32) that Ycode embeds as its
# stand-in for Apple's system font, plus Inter's license. Inter is by
# Rasmus Andersson and the Inter Project Authors, under the SIL Open Font
# License 1.1 (https://github.com/rsms/inter). The files are copied from the
# official release unchanged.
set -eu
VERSION=4.1
# SHA-256 of Inter-4.1.zip from the GitHub release, which publishes no hash
# of its own: recorded when the font was first added to Ycode.
SHA256=9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e
REPO=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL -o "$work/inter.zip" \
  "https://github.com/rsms/inter/releases/download/v$VERSION/Inter-$VERSION.zip"
python3 -c 'import hashlib, sys; sys.exit(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest() != sys.argv[2])' \
  "$work/inter.zip" "$SHA256" || { echo "Inter-$VERSION.zip doesn't match its recorded hash" >&2; exit 1; }
unzip -q "$work/inter.zip" InterVariable.ttf InterVariable-Italic.ttf LICENSE.txt -d "$work"
mkdir -p "$REPO/assets/fonts"
install -m 644 "$work/InterVariable.ttf" "$work/InterVariable-Italic.ttf" "$REPO/assets/fonts/"
install -m 644 "$work/LICENSE.txt" "$REPO/assets/fonts/Inter-LICENSE.txt"
ls -l "$REPO/assets/fonts"
