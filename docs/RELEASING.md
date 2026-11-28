# Releasing OpenLiveHost

A release is one app for Apple silicon and Intel Macs (macOS 11 or later)
in a disk image. The [Release workflow](../.github/workflows/release.yml)
makes it; nothing has to be set up first.

The app is not signed by a registered Apple developer, so the first time
someone opens it, macOS stops it and they open it once with *Open Anyway*.
The release notes walk them through it (`packaging/macos/release-notes.md`).
With a Developer ID it can be signed and notarized instead, and then it
opens like any other app: see the last section.

## A release

1. Set the new version in `Cargo.toml` (`[workspace.package] version`),
   write what is new in `packaging/macos/whats-new.md` (it heads the release
   page and is what the update window shows), and merge that to `main`.
2. Tag it with the same version and push the tag:

   ```bash
   git tag v0.2.0
   ```

   ```bash
   git push origin v0.2.0
   ```

3. In 15–20 minutes the workflow drafts a GitHub release with the disk
   image (and, once updates are set up, the update feed) in the public
   releases repository. Look it over and press *Publish*: from then on,
   installed copies offer it.

The workflow refuses a tag that does not match the version in `Cargo.toml`,
so the app never says one version and the download another.

To get a disk image without making a release, use *Actions → Release → Run
workflow*: it is kept with the run, under *Artifacts*, for 30 days.

## Updates

The app updates itself with [Sparkle](https://sparkle-project.org), the
updater most Mac apps outside the App Store use. As it opens (never while it
runs), it looks at the update feed, `appcast.xml` in the latest release of
the public repository `armio/OpenLiveHost-releases`; when there is a newer
version it shows what is new and offers to install it, which restarts the
app. *OpenLiveHost → Check for Updates…* looks at any time, and *Setup →
Check for updates when opening* turns the look at opening off. It never
installs anything without being asked.

Every update is signed with a private key whose public half the app
carries; the app installs nothing else. A release is checked against that
key before it is drafted, so a version can always be updated by the one
before it.

### Setting it up, once

1. **The public repository.** On GitHub, create
   `armio/OpenLiveHost-releases`, public, with a README (a release needs a
   commit to point at). It only ever holds releases: the source stays
   private.
2. **A token to publish there.** *GitHub → Settings → Developer settings →
   Fine-grained tokens → Generate new token*: resource owner `armio`, *Only
   select repositories* → `OpenLiveHost-releases`, permission *Contents:
   Read and write*. Store it:

   ```bash
   gh secret set RELEASES_REPO_TOKEN --repo armio/OpenLiveHost
   ```

3. **The signing key**, on your Mac. Download `Sparkle-2.10.1.tar.xz` from
   [Sparkle's releases](https://github.com/sparkle-project/Sparkle/releases/tag/2.10.1)
   and unpack it, then in that folder:

   ```bash
   ./bin/generate_keys
   ```

   It keeps the private key in your login keychain and prints the public
   key. Put the public key, alone, in `packaging/macos/sparkle-public-key.txt`
   and merge it to `main`. Then export the private key, store it, and delete
   the file:

   ```bash
   ./bin/generate_keys -x sparkle-private-key.txt
   ```

   ```bash
   gh secret set SPARKLE_ED_PRIVATE_KEY --repo armio/OpenLiveHost < sparkle-private-key.txt
   ```

   ```bash
   rm sparkle-private-key.txt
   ```

   Keep the key in your keychain: it is the only copy outside GitHub, and
   without it no installed copy would take another update.

Until `sparkle-public-key.txt` exists the app is built without Sparkle and
cannot update itself; a release made then has to be replaced by hand once.

### What goes where

- `packaging/macos/sparkle.sh`: the Sparkle release (and its checksum), the
  public repository and the feed's address.
- `build-app.sh` puts `Sparkle.framework` in the app with the feed and the
  public key in its Info.plist, and signs Sparkle's parts as it signs the
  app (they only talk to code signed by the same team).
- `make-appcast.sh` signs the disk image, checks the signature against the
  public key (`check-update-signature.swift`) and writes `appcast.xml`.
- The Release workflow does both for a tag and drafts the release in the
  public repository.

Without a Developer ID, macOS treats each version as a new app for the
microphone permission and asks again after an update. With one (below), it
keeps it.

## Who can download it

While the repository is private, a release can only be downloaded by people
with access to it. To hand the app out, either make the repository public,
or send people the disk image any way you like (a link, AirDrop, a USB
stick); the first-time steps in the release notes are the same.

OpenLiveHost is GPL-licensed: whoever gets the app may also have its source.

## Opening it the first time

macOS keeps apps from unregistered developers closed until the user says
otherwise, once per app:

- **macOS 15 Sequoia and later:** after the warning, *System Settings →
  Privacy & Security → Security → Open Anyway*, confirm, *Open Anyway*.
- **macOS 14 Sonoma and earlier:** Control-click the app → *Open* → *Open*.
- **Either:** `xattr -dr com.apple.quarantine /Applications/OpenLiveHost.app`
  in Terminal.

An app built on the Mac it runs on (`packaging/macos/build-app.sh`) is not
stopped: only downloaded files are checked.

## Optional: signed and notarized

With an Apple Developer ID the workflow signs the app, has Apple notarize
it, and the download opens like any other app. It switches over by itself
once these GitHub secrets exist (*Settings → Secrets and variables →
Actions*), and back if they are removed.

### The Developer ID certificate

1. **Make the certificate**: in Xcode, *Settings → Accounts*, pick the team,
   *Manage Certificates…*, then *+* → **Developer ID Application**. (Only the
   team's Account Holder can.)
2. **Export it**: in Keychain Access, *login → My Certificates*, right-click
   **Developer ID Application: …** (with its key under it) → *Export…*, as a
   `.p12` file, with a password.
3. **Store both**:

   ```bash
   base64 -i DeveloperID.p12 | gh secret set MACOS_CERTIFICATE_P12 --repo armio/OpenLiveHost
   ```

   ```bash
   gh secret set MACOS_CERTIFICATE_PASSWORD --repo armio/OpenLiveHost
   ```

   (`gh` asks for the password.) Delete the `.p12` file afterwards.

### Reaching the notary service

Either an app-specific password (simpler), or an App Store Connect API key.

**App-specific password.** Make one at [account.apple.com](https://account.apple.com)
→ *Sign-In and Security → App-Specific Passwords*, then:

| Secret | Value |
|---|---|
| `APPLE_ID` | The Apple ID of your developer account |
| `APPLE_APP_PASSWORD` | The app-specific password |
| `APPLE_TEAM_ID` | The team ID: [developer.apple.com](https://developer.apple.com/account) → *Membership details* |

**Or an API key.** In App Store Connect, *Users and Access → Integrations →
App Store Connect API → Team Keys*, generate a key with the *Developer* role
and download its `.p8` file, then:

| Secret | Value |
|---|---|
| `APPLE_API_KEY_P8` | The whole contents of the `.p8` file |
| `APPLE_API_KEY_ID` | The key's ID |
| `APPLE_API_ISSUER_ID` | The issuer ID shown above the keys |

### What changes

The app is then signed under the *hardened runtime* that notarization
requires. Its defaults suit an app that runs only its own code; a plugin
host runs everyone's, so `packaging/macos/OpenLiveHost.entitlements` makes
the exceptions DAWs make: loading plugins signed by others
(`disable-library-validation`), plugins that compile code as they run
(`allow-jit`, `allow-unsigned-executable-memory`), and audio input
(`device.audio-input`, without which inputs stay silent whatever the user
answers). The release notes switch to `release-notes-notarized.md`, which
has no first-time steps.

On your own Mac, with the certificate in your keychain,
`packaging/macos/build-app.sh --developer-id --install` signs a build the
same way (macOS then keeps the microphone permission from one build to the
next), and `packaging/macos/notarize.sh` notarizes one; see the comments at
the top of each.
