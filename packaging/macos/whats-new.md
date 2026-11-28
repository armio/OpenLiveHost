<!-- What is new in this version: the release page and the update window
     show it. Write it before tagging (docs/RELEASING.md). -->

The first release of OpenLiveHost: a host for running plugins live on a Mac.

- **Chains of plugins** with a gain before and after, bypass and mute, and per-plugin meters and latency. Latency is compensated where chains meet. Mono-in, stereo-out chains, sidechains, and drag to rearrange or (with ⌥) copy.
- **Audio Units and VST3**, scanned out of process, so a bad plugin can't take the show down. Each plugin shows a thumbnail of its editor in its chain.
- **Snapshots and cue lists**: store everything and recall it, with filters, folders and a big *GO* button.
- **MIDI**: routing with filters and scaling, MIDI mute, named devices, MIDI outputs and thru, MIDI clock in, and a tempo and transport.
- **Control** by MIDI learn (scale, invert, encoders, toggle), hardware controllers (Mackie Control too), OSC, and AI agents through `olh`.
- **Built for a show**: chains run in parallel on the performance cores. A CPU timeline records the whole session, and the processing time is always in view.
- **A new interface** made with GPUI, sized for a touch screen. The CPU timeline, the plugin list and the cues and snapshots column can be resized by dragging their edges, and the sizes are remembered.
- **A proper Mac menu bar**: Session (⌘N, ⌘O, ⌘S), Edit, and Window with full screen (⌃⌘F). In full screen it comes down from the top of the screen.
- **Updates**: OpenLiveHost looks for a new version as it opens (never during a show) and offers to install it. *OpenLiveHost → Check for Updates…* looks at any time.
