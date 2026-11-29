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

1. Set the new version in `Cargo.toml` (`[workspace.package] version`).
   Write what is new in `packaging/macos/whats-new.md`, and make its first
   line name the version: `<!-- What's new in 0.2.0. -->`. Merge that to
   `main`.
2. Tag it with the same version and push the tag:

   ```bash
   git tag v0.2.0
   ```

   ```bash
   git push origin v0.2.0
   ```

3. In 15–20 minutes the workflow publishes the GitHub release: the disk
   image, what is new, and how to install it. Nothing more to press.

The workflow refuses a tag that does not match the version in `Cargo.toml`,
so the app never says one version and the download another, and one whose
version `whats-new.md` does not name, so a release never goes out with the
last one's notes. Run again for a tag that already has a release (or a
draft), it replaces the disk image and the notes and publishes it.

To get a disk image without making a release, use *Actions → Release → Run
workflow*: it is kept with the run, under *Artifacts*, for 30 days.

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
