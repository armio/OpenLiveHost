# Sparkle, the updater in OpenLiveHost.app (crates/olh-app/src/updates.rs):
# which release, where updates are published, and how to fetch it. Sourced
# by build-app.sh and make-appcast.sh.

sparkle_version=2.10.1
# The SHA-256 of Sparkle-$sparkle_version.tar.xz, as first downloaded. A
# download that differs is refused.
sparkle_sha256=

# Where updates are published: a public repository, so the app can fetch
# them without signing in (docs/RELEASING.md).
releases_repo=armio/OpenLiveHost-releases
sparkle_feed_url=https://github.com/$releases_repo/releases/latest/download/appcast.xml

# The public half of the key updates are signed with, from the environment
# (CI tests) or packaging/macos/sparkle-public-key.txt. Without one the app
# is built without Sparkle and cannot update itself.
sparkle_public_key() {
    if [[ -n ${SPARKLE_PUBLIC_ED_KEY:-} ]]; then
        printf '%s' "$SPARKLE_PUBLIC_ED_KEY"
    elif [[ -s packaging/macos/sparkle-public-key.txt ]]; then
        tr -d ' \n\r' < packaging/macos/sparkle-public-key.txt
    fi
}

# Download and unpack Sparkle into target/sparkle/VERSION once; print the
# folder (it holds Sparkle.framework and bin/sign_update).
fetch_sparkle() {
    local folder=target/sparkle/$sparkle_version
    if [[ ! -d $folder/Sparkle.framework ]]; then
        local archive=target/sparkle/Sparkle-$sparkle_version.tar.xz
        mkdir -p "$folder"
        curl -fsSL --retry 3 -o "$archive" \
            "https://github.com/sparkle-project/Sparkle/releases/download/$sparkle_version/Sparkle-$sparkle_version.tar.xz"
        local sum
        sum=$(shasum -a 256 "$archive" | cut -d ' ' -f 1)
        if [[ $sum != "$sparkle_sha256" ]]; then
            echo "Sparkle-$sparkle_version.tar.xz has SHA-256 $sum, but packaging/macos/sparkle.sh expects '$sparkle_sha256'." >&2
            rm -f "$archive"
            return 1
        fi
        tar -xJf "$archive" -C "$folder"
        rm -f "$archive"
    fi
    printf '%s' "$folder"
}
