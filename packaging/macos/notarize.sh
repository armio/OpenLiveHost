#!/bin/bash
# Notarize OpenLiveHost.app and package it as a disk image anyone can open.
#
#   packaging/macos/notarize.sh APP "Developer ID Application: …"
#
# APP must already be signed with that Developer ID (build-app.sh --sign).
# This has Apple notarize it and staples the ticket to it, so it opens on a
# Mac that is offline; puts it in a disk image beside a link to
# Applications; and signs, notarizes and staples the disk image too. The
# disk image is written to target/dist/OpenLiveHost-VERSION.dmg.
#
# Apple is asked with one of (see docs/RELEASING.md):
#   NOTARY_PROFILE                              a profile saved with
#                                               `xcrun notarytool store-credentials`
#   APPLE_API_KEY_PATH, APPLE_API_KEY_ID,       an App Store Connect API key
#   APPLE_API_ISSUER_ID
#   APPLE_ID, APPLE_APP_PASSWORD, APPLE_TEAM_ID an Apple ID and an
#                                               app-specific password
set -euo pipefail

if [[ $# -ne 2 ]]; then
    sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
fi
app=$1
identity=$2

if [[ -n ${NOTARY_PROFILE:-} ]]; then
    auth=(--keychain-profile "$NOTARY_PROFILE")
elif [[ -n ${APPLE_API_KEY_PATH:-} ]]; then
    auth=(--key "$APPLE_API_KEY_PATH" --key-id "${APPLE_API_KEY_ID:?}" --issuer "${APPLE_API_ISSUER_ID:?}")
elif [[ -n ${APPLE_ID:-} ]]; then
    auth=(--apple-id "$APPLE_ID" --password "${APPLE_APP_PASSWORD:?}" --team-id "${APPLE_TEAM_ID:?}")
else
    echo "No way to ask Apple: set NOTARY_PROFILE, APPLE_API_KEY_*, or APPLE_ID (see docs/RELEASING.md)." >&2
    exit 1
fi

cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Send a file to Apple, wait for the answer, and print what was wrong if
# it was not accepted.
notarize() {
    local file=$1 result=$work/result.json id status
    echo "Notarizing $(basename "$file")…"
    xcrun notarytool submit "$file" "${auth[@]}" --wait --output-format json > "$result" || true
    id=$(plutil -extract id raw "$result" 2> /dev/null || true)
    status=$(plutil -extract status raw "$result" 2> /dev/null || true)
    if [[ $status != Accepted ]]; then
        echo "Apple did not accept $(basename "$file") (status: ${status:-none})." >&2
        cat "$result" >&2 || true
        if [[ -n $id ]]; then
            xcrun notarytool log "$id" "${auth[@]}" >&2 || true
        fi
        exit 1
    fi
    echo "Accepted ($id)"
}

codesign --verify --strict --deep "$app"

# The app first: its own ticket travels with it out of the disk image.
ditto -c -k --keepParent "$app" "$work/OpenLiveHost.zip"
notarize "$work/OpenLiveHost.zip"
xcrun stapler staple "$app"
spctl --assess --type execute --verbose=2 "$app"

# Then the disk image it is handed out in.
mkdir -p target/dist "$work/image"
ditto "$app" "$work/image/OpenLiveHost.app"
ln -s /Applications "$work/image/Applications"
dmg=target/dist/OpenLiveHost-$version.dmg
rm -f "$dmg"
# hdiutil now and then finds the volume busy on a fresh machine: try again.
for attempt in 1 2 3; do
    if hdiutil create -volname "OpenLiveHost $version" -srcfolder "$work/image" \
        -fs HFS+ -format UDZO -ov "$dmg"; then
        break
    fi
    [[ $attempt == 3 ]] && exit 1
    sleep 5
done
codesign --force --timestamp --sign "$identity" "$dmg"
notarize "$dmg"
xcrun stapler staple "$dmg"
spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"

echo "Ready to hand out: $dmg"
