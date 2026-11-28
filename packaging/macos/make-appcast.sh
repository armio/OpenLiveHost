#!/bin/bash
# Sign a release's disk image for Sparkle and write the update feed.
#
#   SPARKLE_ED_PRIVATE_KEY=… packaging/macos/make-appcast.sh DMG
#
# Writes target/dist/appcast.xml: one item, the version in DMG, to be
# downloaded from the public releases repository (sparkle.sh). The
# signature is checked against the public key the app carries
# (sparkle-public-key.txt), so a release can always be installed by the
# version before it. What's new comes from packaging/macos/whats-new.md.
set -euo pipefail

if [[ $# -ne 1 ]]; then
    sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
fi
dmg=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
cd "$(dirname "$0")/../.."
here=packaging/macos
source "$here/sparkle.sh"

if [[ -z ${SPARKLE_ED_PRIVATE_KEY:-} ]]; then
    echo "SPARKLE_ED_PRIVATE_KEY is not set: it is the private key from Sparkle's generate_keys -x (docs/RELEASING.md)." >&2
    exit 1
fi
public_key=$(sparkle_public_key)
if [[ -z $public_key ]]; then
    echo "No packaging/macos/sparkle-public-key.txt: the app would not take this update." >&2
    exit 1
fi
sparkle=$(fetch_sparkle)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)

# sparkle:edSignature="…" length="…"
attributes=$(printf '%s' "$SPARKLE_ED_PRIVATE_KEY" | "$sparkle/bin/sign_update" --ed-key-file - "$dmg")
signature=$(printf '%s' "$attributes" | sed -n 's/.*sparkle:edSignature="\([^"]*\)".*/\1/p')
length=$(printf '%s' "$attributes" | sed -n 's/.*length="\([^"]*\)".*/\1/p')
if [[ -z $signature || -z $length ]]; then
    echo "sign_update gave no signature: $attributes" >&2
    exit 1
fi
swift "$here/check-update-signature.swift" "$public_key" "$signature" "$dmg"

# What's new, as written, kept readable without a Markdown converter.
notes=$(perl -0pe 's/<!--.*?-->\s*//gs' "$here/whats-new.md" |
    sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g')
name=$(basename "$dmg")
mkdir -p target/dist
cat > target/dist/appcast.xml <<XML
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>OpenLiveHost</title>
    <link>https://github.com/$releases_repo/releases</link>
    <item>
      <title>OpenLiveHost $version</title>
      <pubDate>$(LC_ALL=C date -u '+%a, %d %b %Y %H:%M:%S +0000')</pubDate>
      <sparkle:version>$version</sparkle:version>
      <sparkle:shortVersionString>$version</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>11.0</sparkle:minimumSystemVersion>
      <link>https://github.com/$releases_repo/releases/tag/v$version</link>
      <description><![CDATA[<pre style="white-space: pre-wrap; font: -apple-system-body">$notes</pre>]]></description>
      <enclosure url="https://github.com/$releases_repo/releases/download/v$version/$name"
                 sparkle:edSignature="$signature" length="$length" type="application/octet-stream"/>
    </item>
  </channel>
</rss>
XML
xmllint --noout target/dist/appcast.xml
echo "target/dist/appcast.xml: OpenLiveHost $version, $length bytes, signed"
