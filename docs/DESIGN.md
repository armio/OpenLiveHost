# Design

How OpenLiveHost looks, and why. The colours, type and spacing live in
[`crates/olh-app/src/ui/theme.rs`](../crates/olh-app/src/ui/theme.rs); the
parts built from them live in
[`kit.rs`](../crates/olh-app/src/ui/kit.rs). Screens are assembled from the
kit. If a screen needs something the kit lacks, it is added to the kit first.

The language is shared with two sibling projects: the neutral dark ground,
glass cards, white-at-fixed-strengths text and single green signal come from
[Amable](https://amable.chat); the titled status lights, sections and notices
come from [OpenVirtualSoundcard](https://github.com/armio/OpenVirtualSoundcard).
What is added here is what a show needs: meters, a red that means *now*, and
controls large enough to hit without looking twice.

## Who it is for

Someone running sound for a show: in a dim room, often an arm's length from
the screen, with their attention on the stage. They glance, they do not read.
Three things follow.

- **State before decoration.** What is live, what is muted and what is wrong
  must be readable in a glance. Everything else is quiet.
- **Nothing that cannot be undone happens on one click.** Removing a chain or
  a plugin, deleting a snapshot and discarding unsaved changes ask first.
- **It holds still.** Figures that change are set in fixed-width digits and
  refresh a few times a second. Nothing bounces, slides or blinks off.

## Colour

| Token | Value | Used for |
| --- | --- | --- |
| `GROUND` | `#191919` | The window |
| `CARD` | `#242424` | Panels, chain strips |
| `POPOVER` | `#2C2C2C` | Menus, tooltips, dialogs |
| `ROW` / `ROW_HOVER` / `ROW_QUIET` | `#2F2F2F` / `#3C3C3C` / `#282828` | Rows and controls on a card: at rest, lifted, out of play |
| `WELL` | `#111111` | Recessed: meters, graphs, fader tracks |
| `INK` … `INK_FAINT` | `#F8F8F8` at 95, 85, 72, 64, 58 % | Text, strongest to faintest |
| `INK_GHOST` | `#F8F8F8` at 38 % | Shapes and disabled states only |
| `SIGNAL` | `#1FF431` | Live, on, go |
| `CAUTION` | `#FFB020` | Worth a look |
| `ALERT` | `#FF453A` | Wrong now |

**One green.** It lights what is live: the GO button, the light of a plugin
in the signal path, the cue that is on, the snapshot recalled last, signal on
a meter, keyboard focus. There is one lit *button* on screen at a time. A
button that cannot be used yet is unlit glass, never a dimmed green.

**Amber and red are for trouble.** A level near the top, a busy processor, a
dropout, a plugin fault, a mute that is engaged. A screen with nothing wrong
has no amber or red on it apart from an engaged mute, which is why they are
seen when they appear.

**Red is a light and a fill, never a word.** It does not reach the contrast
words need on the lighter surfaces. An error is written in ink next to a red
light.

**Colour never carries the meaning alone.** Every light has its word beside
it; a bypassed plugin is a hollow ring, not a dimmer green; the selected
chain has a ring as well as a lighter card.

## Type

DM Sans for text and DM Mono for figures, bundled with the app (SIL Open Font
License; see `crates/olh-app/assets/fonts`).

| Style | Size | Used for |
| --- | --- | --- |
| Title | 19, SemiBold | The session name |
| Heading | 15, SemiBold | Chain names, dialog titles |
| Body | 13.5 | Everything else |
| Small | 12 | Hints, secondary figures |
| Caption | 11, SemiBold, capitals, spaced | Section labels: `CUES`, `IN`, `CPU` |

Nothing is set below 11. Figures that change (levels, percentages,
milliseconds, clock times) are in DM Mono so their width does not.

## Shape and space

- Cards have a 14 radius and a hairline edge; groups 10; rows and controls 8;
  buttons are pills.
- 8 between cards and between a card and the window edge; 12 inside a card.
- A row or button that can be clicked is at least 24 high. The controls that
  matter mid-show are larger: GO is 44, mute 28 by 68, a plugin's light sits
  in a 26 square.

## Parts

| Part | In `kit.rs` | Notes |
| --- | --- | --- |
| Card | `card`, `card_frame` | Every panel is ground with cards on it |
| Caption | `caption` | The label of a section or a status light |
| Status light | `status_light`, `status_block` | Caption, light, word. The word carries the meaning |
| Light | `led`, `Led` | On, off (a ring), pending (pulses), caution, alert |
| Button | `Pill`, `Kind` | Signal (the one lit action), glass, ink (a commit that cannot be undone), ghost, alert |
| Icon button | `icon_button` | Drawn symbols, so they look the same on every machine |
| Segmented control | `segmented` | A choice between a few visible options |
| Checkbox | `check` | A ringed box that fills with a tick |
| Search field | `search_field` | |
| Row | `row_frame` | Rests on its card, lifts under the pointer, keeps a ring when selected |
| Section | `section` | A titled group in a dialog |
| Notice | `notice`, `Tone` | A full ring where a card has a hairline: read this |
| Empty state | `empty_state` | What belongs here, and how to put it there |
| Confirmation | `confirm`, `Confirmation` | See below |

The audio widgets (fader, meter, plugin light, load bar) are in
`widgets.rs` and follow the same rules.

## Words

- Say what a control does, starting with a verb: *Add stereo chain*, *Store*,
  *Rescan*.
- An unset value says so in words: *Not connected*, *None*, not a dash.
- An empty list says what belongs in it and how to put it there.
- A confirmation names the thing and what is lost, and its button names the
  action: *Remove Lead Vox?* … *Remove chain*. Never *Are you sure?*, never
  *OK*. The questions are in `questions.rs`, with tests.
- An ellipsis on a menu item means a question or a dialog follows.
- The same thing has the same name everywhere: a *chain* is never a channel
  or a track; a *dropout* is never an xrun or a glitch.

## Access

These are checked by tests in `theme.rs`, so a change to a colour that breaks
one fails the build:

- Every strength of text reaches 4.5:1 on every surface it can sit on.
- The signal, caution and alert colours reach 3:1 on every surface, and the
  near-black label on a lit fill reaches 4.5:1.
- The selection ring reaches 3:1 against its card.

And by construction:

- Everything that can be clicked can be reached with Tab and pressed with
  Space or Enter, and shows a green ring while it has the keyboard. A fader
  that has been clicked moves with the arrow keys (Shift for tenths of a dB,
  Home for unity).
- Every custom control tells a screen reader what it is and what state it is
  in.
- The window can be zoomed with ⌘+ and ⌘− for a screen that is further away.

Not done yet: nothing has been tried with VoiceOver on a real Mac, and the
timeline graph itself answers only to the pointer (its range buttons cover
most of what dragging and scrolling do).
