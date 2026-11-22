#!/bin/bash
# Put OpenLiveHost.app in a disk image, beside a link to Applications.
#
#   packaging/macos/make-dmg.sh APP [IDENTITY]
#
# Writes target/dist/OpenLiveHost-VERSION.dmg and prints its path last.
# With IDENTITY (a Developer ID) the disk image is signed too; notarize.sh
# does that. Without one, the app inside is what build-app.sh made: people
# who download it open it once with Open Anyway (see release-notes.md).
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
    sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
fi
app=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
identity=${2:-}

cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir -p target/dist "$work/image"
ditto "$app" "$work/image/OpenLiveHost.app"
ln -s /Applications "$work/image/Applications"
dmg=$PWD/target/dist/OpenLiveHost-$version.dmg
rm -f "$dmg"
# hdiutil now and then finds the volume busy on a fresh machine: try again.
for attempt in 1 2 3; do
    if hdiutil create -volname "OpenLiveHost $version" -srcfolder "$work/image" \
        -fs HFS+ -format UDZO -ov "$dmg" > /dev/null; then
        break
    fi
    [[ $attempt == 3 ]] && exit 1
    sleep 5
done
if [[ -n $identity ]]; then
    codesign --force --timestamp --sign "$identity" "$dmg"
fi
echo "$dmg"
