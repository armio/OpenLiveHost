## Installing

1. Download **OpenLiveHost-*.dmg** below and open it.
2. Drag **OpenLiveHost** onto **Applications**.
3. Open it from Applications. The first time, macOS stops it (see below);
   after that it opens like any other app.

It runs on macOS 11 or later, on Apple silicon and Intel Macs.

### The first time you open it

OpenLiveHost is not signed by a registered Apple developer, so macOS says
it can't check it for malware and won't open it. To open it anyway, once:

- **macOS 15 Sequoia and later:** press *Done* in the message. Open *System
  Settings → Privacy & Security*, scroll down to *Security*, where it says
  *"OpenLiveHost" was blocked*, and press **Open Anyway**. Confirm with your
  password or Touch ID, then press **Open Anyway** once more.
- **macOS 14 Sonoma and earlier:** in Applications, Control-click (or
  right-click) OpenLiveHost, choose **Open**, then **Open** again.

Or, in Terminal, once:

```bash
xattr -dr com.apple.quarantine /Applications/OpenLiveHost.app
```

### Then

The first time audio comes in, macOS asks whether OpenLiveHost may use the
microphone: say yes, or inputs stay silent (*System Settings → Privacy &
Security → Microphone* changes it later).

Hold **Shift** while it opens to start with an empty session. *Setup → Show
log file* shows what it has been doing.

## What's new

<!-- Fill in before publishing. -->
