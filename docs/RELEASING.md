# Releasing OpenLiveHost

A release is one app for Apple silicon and Intel Macs, signed with the
Developer ID, notarized by Apple, in a disk image. It opens like any other
app on any Mac running macOS 11 or later, wherever it was downloaded from.
The [Release workflow](../.github/workflows/release.yml) makes it; it needs
the Developer ID certificate and a way to reach Apple's notary service,
stored once as GitHub secrets.

## Once: the secrets

Set these in the repository on GitHub, under *Settings → Secrets and
variables → Actions → New repository secret*, or with `gh secret set` as
shown. They are only ever read by the Release workflow, and never leave
GitHub.

### The Developer ID certificate

1. **Make the certificate**, if you have not already: in Xcode, *Settings →
   Accounts*, pick the team, *Manage Certificates…*, then *+* → **Developer ID
   Application**. (Only the team's Account Holder can.) The certificate and
   its private key land in your login keychain.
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

### Try it

*Actions → Release → Run workflow*. It takes 20–30 minutes (two builds,
two rounds with the notary service); the disk image is kept with the run,
under *Artifacts*.

## Each time: a release

1. Set the new version in `Cargo.toml` (`[workspace.package] version`) and
   merge that to `main`.
2. Tag it with the same version and push the tag:

   ```bash
   git tag v0.2.0
   ```

   ```bash
   git push origin v0.2.0
   ```

3. The workflow drafts a GitHub release with the disk image. Write what is
   new under *What's new* (the install steps are already there, from
   `packaging/macos/release-notes.md`) and press *Publish*.

The workflow refuses a tag that does not match the version in `Cargo.toml`,
so the app never says one version and the download another.

## Who can download it

While the repository is private, a release can only be downloaded by people
with access to it. To hand the app out, either make the repository public,
or send people the disk image any way you like (a link, AirDrop, a USB
stick): it is notarized, so it opens on any Mac however it arrives.

OpenLiveHost is GPL-licensed: whoever gets the app may also have its source.

## On your own Mac

`build-app.sh` can sign with your Developer ID too, when the certificate is
in your keychain. macOS then keeps the microphone permission from one build
to the next:

```bash
packaging/macos/build-app.sh --developer-id --install
```

To notarize a build of your own, save the notary credentials in your
keychain once (it asks for the app-specific password):

```bash
xcrun notarytool store-credentials openlivehost --apple-id YOUR_APPLE_ID --team-id YOUR_TEAM_ID
```

then build and notarize:

```bash
packaging/macos/build-app.sh --universal --developer-id
```

```bash
NOTARY_PROFILE=openlivehost packaging/macos/notarize.sh target/universal-apple-darwin/release/OpenLiveHost.app "$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application:.*\)"/\1/p' | head -n 1)"
```

The disk image is written to `target/dist/`.

## What the signature allows

Apple requires a notarized app to run under the *hardened runtime*, whose
defaults suit an app that runs only its own code. A plugin host runs
everyone's, so `packaging/macos/OpenLiveHost.entitlements` makes the
exceptions DAWs make:

- **Loading plugins signed by others** (`disable-library-validation`):
  otherwise only code signed with this Developer ID could load.
- **Plugins that compile code as they run** (`allow-jit`,
  `allow-unsigned-executable-memory`): scripting, some synthesizers.
- **Audio input** (`device.audio-input`): without it, inputs stay silent
  whatever the user answers when asked about the microphone.
