#!/bin/sh
set -eu

if [ "$#" -ne 2 ]; then
    printf 'Usage: %s <built clex binary> <output directory>\n' "$0" >&2
    exit 2
fi

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
app="$2/Clex.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$1" "$app/Contents/MacOS/clex"
install -m 644 "$script_dir/Info.plist" "$app/Contents/Info.plist"
install -m 644 "$script_dir/icon.icns" "$app/Contents/Resources/icon.icns"
codesign --force --sign - "$app"
