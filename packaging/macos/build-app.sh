#!/bin/bash
# Build OpenLiveHost.app, the application as a regular Mac app: it opens
# from the Finder, the Dock, Launchpad or Spotlight, with no terminal.
#
#   packaging/macos/build-app.sh                 # target/release/OpenLiveHost.app
#   packaging/macos/build-app.sh --install       # ...and put it in Applications
#   packaging/macos/build-app.sh --debug         # a quicker debug build
#   packaging/macos/build-app.sh --universal     # for Apple silicon and Intel
#   packaging/macos/build-app.sh --developer-id  # signed with your Developer ID
#   packaging/macos/build-app.sh --sign "Developer ID Application: …"
#
# When the public half of the update-signing key is known
# (packaging/macos/sparkle-public-key.txt, see docs/RELEASING.md), the app
# carries Sparkle and can update itself; it is fetched once into
# target/sparkle.
#
# Without a Developer ID the app is signed for this Mac only ("ad hoc"),
# which is all it needs to run here. With one it is signed for any Mac,
# with the hardened runtime that notarization requires, and the exceptions
# a plugin host needs (OpenLiveHost.entitlements); macOS then also keeps
# the microphone permission from one build to the next. make-dmg.sh packs
# the app in a disk image; notarize.sh notarizes a signed one and packs it.
set -euo pipefail

usage() {
    sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'
}

profile=release
install=no
universal=no
identity=
while [[ $# -gt 0 ]]; do
    case $1 in
        --install) install=yes ;;
        --debug) profile=debug ;;
        --universal) universal=yes ;;
        --developer-id) identity=auto ;;
        --sign)
            [[ $# -ge 2 ]] || { echo "--sign needs the name of a signing identity" >&2; exit 2; }
            identity=$2
            shift
            ;;
        --sign=*) identity=${1#--sign=} ;;
        -h | --help) usage; exit 0 ;;
        *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

if [[ $(uname) != Darwin ]]; then
    echo "OpenLiveHost.app is a macOS app: build it on a Mac." >&2
    exit 1
fi

cd "$(dirname "$0")/../.."
here=packaging/macos

if [[ $identity == auto ]]; then
    identity=$(security find-identity -v -p codesigning |
        sed -n 's/.*"\(Developer ID Application:.*\)"/\1/p' | head -n 1)
    if [[ -z $identity ]]; then
        echo "No Developer ID Application certificate in the keychain (see docs/RELEASING.md)." >&2
        exit 1
    fi
fi

# Sparkle first: a download that fails stops the build before it starts.
source "$here/sparkle.sh"
sparkle_key=$(sparkle_public_key)
sparkle=
if [[ -n $sparkle_key ]]; then
    sparkle=$(fetch_sparkle)
fi

# One word, never an empty array: macOS's bash 3.2 calls that unset.
cargo_profile=--release
[[ $profile == debug ]] && cargo_profile=--profile=dev

if [[ $universal == yes ]]; then
    targets=(aarch64-apple-darwin x86_64-apple-darwin)
    if command -v rustup > /dev/null; then
        rustup target add "${targets[@]}" > /dev/null
    fi
    binaries=()
    tools=()
    for target in "${targets[@]}"; do
        cargo build "$cargo_profile" -p olh-app -p olh-cli --target "$target"
        binaries+=("target/$target/$profile/openlivehost")
        tools+=("target/$target/$profile/olh")
    done
    out=target/universal-apple-darwin/$profile
    mkdir -p "$out"
    lipo -create -output "$out/openlivehost" "${binaries[@]}"
    lipo -create -output "$out/olh" "${tools[@]}"
else
    cargo build "$cargo_profile" -p olh-app -p olh-cli
    out=target/$profile
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
app=$out/OpenLiveHost.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$out/openlivehost" "$app/Contents/MacOS/openlivehost"
# The command line tool, beside it: `olh mcp` connects AI agents to the app
# (docs/AGENTS.md).
cp "$out/olh" "$app/Contents/MacOS/olh"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
cp "$here/OpenLiveHost.icns" "$app/Contents/Resources/OpenLiveHost.icns"
printf 'APPL????' > "$app/Contents/PkgInfo"
if [[ -n $sparkle ]]; then
    mkdir -p "$app/Contents/Frameworks"
    ditto "$sparkle/Sparkle.framework" "$app/Contents/Frameworks/Sparkle.framework"
    # No scheduled checks (and no asking for them) and no installing
    # unasked: the app asks for one look as it opens, never during a show.
    /usr/libexec/PlistBuddy -c "Add :SUFeedURL string $sparkle_feed_url" \
        -c "Add :SUPublicEDKey string $sparkle_key" \
        -c "Add :SUEnableAutomaticChecks bool false" \
        -c "Add :SUAllowsAutomaticUpdates bool false" \
        "$app/Contents/Info.plist"
fi
plutil -lint -s "$app/Contents/Info.plist"

# What is inside is signed before the bundle around it. Sparkle's parts are
# signed as the app is: they talk only to code signed by the same team.
sign() {
    if [[ -n $identity ]]; then
        codesign --force --timestamp --options runtime --sign "$identity" "$@"
    else
        codesign --force --sign - "$@"
    fi
}
if [[ -n $sparkle ]]; then
    framework=$app/Contents/Frameworks/Sparkle.framework
    for service in Installer Downloader; do
        xpc=$framework/Versions/B/XPCServices/$service.xpc
        if [[ -e $xpc ]]; then
            sign --preserve-metadata=entitlements "$xpc"
        fi
    done
    sign "$framework/Versions/B/Autoupdate"
    sign "$framework/Versions/B/Updater.app"
    sign "$framework"
fi
if [[ -n $identity ]]; then
    for code in "$app/Contents/MacOS/olh" "$app"; do
        sign --entitlements "$here/OpenLiveHost.entitlements" "$code"
    done
    signed="signed by $identity"
else
    sign "$app/Contents/MacOS/olh"
    sign "$app"
    signed="signed for this Mac only"
fi
codesign --verify --strict "$app"
if [[ -n $sparkle ]]; then
    updates="updates through Sparkle $sparkle_version"
else
    updates="no updates: no packaging/macos/sparkle-public-key.txt"
fi
echo "Built $app (version $version, $(lipo -archs "$app/Contents/MacOS/openlivehost"), $signed, $updates)"

if [[ $install == yes ]]; then
    destination=/Applications
    if [[ ! -w $destination ]]; then
        destination=$HOME/Applications
        mkdir -p "$destination"
    fi
    if pgrep -xq openlivehost; then
        echo "OpenLiveHost is running: quit it and open it again to use the new version."
    fi
    rm -rf "$destination/OpenLiveHost.app"
    ditto "$app" "$destination/OpenLiveHost.app"
    echo "Installed $destination/OpenLiveHost.app"
    app=$destination/OpenLiveHost.app
fi

echo "Open it from the Finder, or with: open \"$app\""
