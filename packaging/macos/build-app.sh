#!/bin/bash
# Build OpenLiveHost.app, the application as a regular Mac app: it opens
# from the Finder, the Dock, Launchpad or Spotlight, with no terminal.
#
#   packaging/macos/build-app.sh            # build target/release/OpenLiveHost.app
#   packaging/macos/build-app.sh --install  # ...and put it in Applications
#   packaging/macos/build-app.sh --debug    # a quicker debug build, in target/debug
#
# The app is signed for this Mac ("ad hoc"), which is all it needs to run
# here. It has no hardened runtime on purpose: that would stop plugins,
# signed by their own makers, from loading into it.
set -euo pipefail

usage() {
    sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
}

profile=release
install=no
for arg in "$@"; do
    case $arg in
        --install) install=yes ;;
        --debug) profile=debug ;;
        -h | --help) usage; exit 0 ;;
        *) echo "unknown option: $arg" >&2; usage >&2; exit 2 ;;
    esac
done

if [[ $(uname) != Darwin ]]; then
    echo "OpenLiveHost.app is a macOS app: build it on a Mac." >&2
    exit 1
fi

cd "$(dirname "$0")/../.."
here=packaging/macos

if [[ $profile == release ]]; then
    cargo build --release -p olh-app
else
    cargo build -p olh-app
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
app=target/$profile/OpenLiveHost.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$profile/openlivehost" "$app/Contents/MacOS/openlivehost"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
cp "$here/OpenLiveHost.icns" "$app/Contents/Resources/OpenLiveHost.icns"
printf 'APPL????' > "$app/Contents/PkgInfo"
plutil -lint -s "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "Built $app (version $version)"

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
