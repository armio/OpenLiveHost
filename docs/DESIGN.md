# Design

How OpenLiveHost looks, and why. The interface is drawn with
[GPUI](https://www.gpui.rs). The colours, type and spacing live in
[`crates/olh-app/src/ui/theme.rs`](../crates/olh-app/src/ui/theme.rs); the
parts built from them live in
[`kit.rs`](../crates/olh-app/src/ui/kit.rs). Screens are assembled from the
kit. If a screen needs something the kit lacks, it is added to the kit first.

The language is shared with two sibling projects: the neutral dark ground,
glass cards, white-at-fixed-strengths text and single green signal come from
[Amable](https://amable.chat); the titled status lights, sections and notices
come from [OpenVirtualSoundcard](https://github.com/armio/OpenVirtualSoundcard).
What is added here is what a show needs: meters, a red that means *now*, and
controls large enough to hit with a finger without looking twice.

## Who it is for

Someone running sound for a show: in a dim room, often an arm's length from
a touch screen, with their attention on the stage. They glance, they do not
read. Five things follow.

- **State before decoration.** What is live, what is muted and what is wrong
  must be readable in a glance. Everything else is quiet.
- **Nothing that cannot be undone happens on one click.** Removing a chain or
  a plugin, deleting a snapshot and discarding unsaved changes ask first.
- **A copy is never heard twice by surprise.** A duplicated chain starts
  muted, and the status bar says so, so making one never doubles a sound.
- **It holds still.** Figures that change are set in fixed-width digits and
  refresh a few times a second. Nothing bounces, slides or blinks off.
- **A finger is enough.** Everything that is pressed is a fingertip across,
  and nothing needs a hover, a right-click or a double-click. See *Touch*.

## Colour

| Token | Value | Used for |
| --- | --- | --- |
| `GROUND` | `#191919` | The window |
| `CARD` | `#242424` | Panels, chain strips |
| `POPOVER` | `#2C2C2C` | Menus, tooltips, dialogs |
| `ROW` / `ROW_HOVER` / `ROW_QUIET` | `#2F2F2F` / `#3C3C3C` / `#282828` | Rows and controls on a card: at rest, lifted, out of play |
| `TILE` / `TILE_QUIET` / `TILE_EDGE` | `#3A3A3A` / `#2D2D2D` / `#4C4C4C` | A plugin on a chain: a card on a card, lighter than the strip and edged; quieter out of play |
| `WELL` | `#111111` | Recessed: meters, graphs |
| `INK` … `INK_FAINT` | `#F8F8F8` at 95, 85, 72, 64, 58 % | Text, strongest to faintest |
| `INK_GHOST` | `#F8F8F8` at 38 % | Shapes and disabled states only |
| `SIGNAL` | `#1FF431` | Live, on, go |
| `CAUTION` | `#FFB020` | Worth a look |
| `ALERT` | `#FF453A` | Wrong now |

**One green.** It lights what is live: the GO button, the light of a plugin
in the signal path, the cue that is on, the snapshot recalled last, signal on
a meter, a MIDI route that MIDI is getting through, keyboard focus. There is one lit *button* on screen at a time. A
button that cannot be used yet is unlit glass, never a dimmed green.

**Amber and red are for trouble.** A level near the top, a busy processor, a
dropout, a plugin fault, audio that ran on an efficiency core (amber marks
along the floor of the CPU timeline), a chain whose plugins add 10 ms or more
(its plugin latency figure), a chain that is bypassed (amber), a mute that
is engaged (red). A screen with nothing wrong has no amber or red on it apart
from those two switches, which is why they are seen when they appear.

**Red is a light and a fill, never a word.** It does not reach the contrast
words need on the lighter surfaces. An error is written in ink next to a red
light.

**Colour never carries the meaning alone.** Every light has its word beside
it; a bypassed plugin is a hollow ring, not a dimmer green; the selected
chain has a ring as well as a lighter card.

**Chains have colours of their own, and they are names, not states.** A
chain can be blue, teal, indigo, violet, pink, sand, sage or slate, or have
none: muted hues kept away from the signal green, the caution amber and
the alert red, so a colour is never read as something live or wrong. It is
a band across the top of the strip, inside its edge, and never a fill
behind words. A new chain takes the colour fewest chains have; a duplicate
keeps its chain's. The *Colour* menu writes each colour's name beside its
swatch.

**A plugin stands apart from its strip.** Each plugin on a chain is a card
on the strip's card: lighter (`TILE`), with an edge of its own, so the
plugins of a chain read as separate things at a glance, on the selected
strip too. Out of play it is quieter (`TILE_QUIET`) but keeps its edge.

## Type

DM Sans for text and DM Mono for figures, bundled with the app (SIL Open Font
License; see `crates/olh-app/assets/fonts`).

| Style | Size | Used for |
| --- | --- | --- |
| Title | 20, SemiBold | The session name |
| Heading | 16, SemiBold | Chain names, dialog titles |
| Body | 14 | Everything else |
| Small | 12 | Hints, secondary figures |
| Caption | 11, SemiBold, capitals, spaced | Section labels: `CUES`, `IN`, `CPU` |

Five sizes, no others. Nothing is set below 11. Figures that change (levels,
gains, percentages, milliseconds, clock times) are in DM Mono so their width
does not, and a negative gain is written with a minus sign as wide as the
plus (`−6.0`, not `-6.0`) so the figures of neighbouring chains line up.

## Shape and space

- Cards have a 14 radius and a hairline edge; groups 10; rows and controls 8;
  buttons are pills.
- Spacing is in steps of 4: 8 between cards, between a card and the window
  edge, and between the parts of a card; 12 inside a card; 4 between the rows
  of one list.

## Touch

The sizes are tokens in `theme.rs` (`TOUCH`, `TOUCH_GAP`), and the ones that
matter are checked when the app is built: a change that takes them below the
platform guidelines does not compile.

- **A fingertip.** Everything that is pressed is at least 44 by 44, with at
  least 8 between it and the next thing. That is every button, row, menu
  item, field and matrix cell, and the default for anything added later. GO
  is larger: 52.
- **Drawn smaller, pressed larger.** A plugin's light is 12 across and the
  three dots of a menu are smaller still, but each is pressed over a 44
  square. What lights up under the pointer is the size of what is drawn, so
  the screen does not look as if it were made of slabs.
- **Rows of one list sit closer** than separate controls (4 apart, 2 in a
  menu): each is already a full fingertip high.
- **Nothing is hidden behind a hover.** The `+` that adds a plugin from the
  list is always there. Tooltips explain; they never hold the only way to do
  something.
- **Nothing needs a second button or a second click.** A right-click and a
  double-click are shortcuts for something that also has a menu or a button:
  recall a snapshot (select it, press *Recall*), fire a cue (its menu),
  assign a MIDI control (the menu of the thing, or the panel of a gain),
  rename a chain (its menu).
- **A drag has a way around it.** A gain is dragged, and can also be stepped
  with buttons or the arrow keys; the timeline is dragged, and has range
  buttons; chains and plugins are dragged by their names to rearrange them,
  and their menus move them too. Picked up, a thing dims where it was, its
  name follows the finger, and a white bar shows where it will land.
  Letting go anywhere else, or Escape, puts it back. Over a place it
  cannot go (a plugin onto a chain of a width it cannot take) the bar is
  red and the reason is under the name; letting go there is refused, and
  the status bar says why. With Option (Alt) held, a plugin is copied
  instead of moved, and the name says *Copy*.
- **What cannot be chosen is still shown.** A plugin a chain cannot take
  stays in its *Add plugin* list, greyed, with what it takes instead
  (*Stereo only*); a width a chain's plugins cannot run at stays in its
  *Width* menu, greyed, naming the plugin.
- **A swipe is not a drag.** On a touch screen, something that can be moved
  is only picked up once a finger has rested on it for a moment
  (`drag::HOLD_SECONDS`), so a swipe to scroll never rearranges a show.
- **A press is answered at once.** What is pressed darkens or lifts while
  the finger is on it, without moving anything around it. Nothing acts until
  the finger is lifted, so a press that turns into a scroll does nothing.

Words and lights that are not pressed stay as tall as their text
(`kit::text_row`): a caption is not a button and does not take a button's
room.

## Parts

| Part | In `kit.rs` | Notes |
| --- | --- | --- |
| Card | `card`, `card_frame` | Every panel is ground with cards on it |
| Card heading | `card_heading` | The card's name, a quiet note, and the button for its menu |
| Caption | `caption` | The label of a section or a status light |
| Status light | `status_light`, `status_block` | Caption, light, word. The word carries the meaning |
| Light | `led`, `Led` | On, off (a ring), pending (pulses), caution, alert |
| Button | `Pill`, `Kind` | Signal (the one lit action), glass, ink (a commit that cannot be undone), ghost, alert |
| Icon button | `icon_button` | Drawn symbols, so they look the same on every machine. A small disc, pressed over a fingertip |
| Menu | `menu`, `menu_spacing` | Hangs on a button. Items are a fingertip high and sit close |
| Segmented control | `segmented` | A choice between a few visible options |
| Checkbox | `check` | A ringed box that fills with a tick |
| Toggle chip | `toggle_chip` | One of a row of on/off choices (the sixteen MIDI channels): raised when on, ringed when off |
| Stepper | `stepper` | A whole number: − and + a fingertip each, the figure between dragged sideways or typed into |
| Search field | `search_field` | |
| Row | `row_frame` | Rests on its card, lifts under the pointer, keeps a ring when selected |
| Section | `section` | A titled group in a dialog |
| Notice | `notice`, `Tone` | A full ring where a card has a hairline: read this |
| Empty state | `empty_state` | What belongs here, and how to put it there |
| Confirmation | `confirm`, `Confirmation` | See below |
| Edge | `edge_handle`, `Edge` | The gap between the chains and the timeline or a side column, dragged to resize it: a resize pointer, a line under it, double-click for the first size. Least sizes: timeline 132, plugin list 246, cues and snapshots 232 |

The audio widgets (the gain module, meter, power button, load bar) are in
`widgets.rs` and follow the same rules.

### A plugin row

A fingertip-high line that is pressed, over a line that is read.

- **The power button** is the bypass: the power symbol in a recessed disc,
  so it reads as something to press. Lit green while the plugin is in the
  signal path, unlit while it is bypassed, red when it is missing or not
  running. *Bypass* in the plugin's menu does the same, as words.
- **The name** opens the editor. Under it, a word when something is
  unusual (*Bypassed*, *Not running*, *Missing*, *Restarting…*), otherwise
  where its sidechain comes from, if anywhere. The word is in ink; the
  power symbol carries the colour.
- **IN and OUT** are the level going into the plugin and the level it hands
  on, a bar per channel (the loudest channel on a chain wider than stereo),
  on the same scale and colours as every other meter. Side by side, so gain
  reduction or a drop in level reads at a glance.
- **The latency** it adds, right-aligned in a column: faint when it is
  nothing, struck through only when the plugin is not running. A bypassed
  plugin keeps its latency (bypass delays what it passes on by as much), so
  its figure still counts.

While the whole chain is bypassed, every row says *Chain bypassed* and its
power button is shown as a ghost that cannot be pressed: the chain's bypass
overrides it. Each plugin's own setting is kept and applies again when the
chain is put back in.

### The foot of a strip

**Bypass** and **Mute**, side by side, each half the strip wide. Engaged,
the bypass is an amber fill (*Bypassed*) and the mute a red one (*Muted*);
the chain's name also gets an amber light and *Bypassed* beside its width,
so a bypassed chain reads from the top of the strip too.

Under the last plugin, a rule and two figures in the same place on every
strip: the chain's **plugin latency**, the sum of that column, and **from
the input**, how late the chain's output is after the hardware inputs:
what feeds it, any delay latency compensation adds at its input, and its own
plugins. Milliseconds, with hundredths below 10 ms where a fraction of a
millisecond is what an alignment is made of; samples, and where the chain
is held back to line up, are in the tooltip.

In the routing matrix, a route that latency compensation holds back has the
delay written under its light, in milliseconds (`+0.35`).

The audio interface's own latency is a readout in the header, **Latency**,
beside the audio device: its round trip in milliseconds, or *None* with no
device open. Its tooltip and the audio settings break it down each way in a
table of figures (as tall as their text, not as tall as controls); the
settings work it out for the buffer size chosen before it is applied.

### The gain module

Each end of a chain is one block: what it is patched to, its gain, and the
level after that gain. A chain has no fader; it has one of these before its
plugins and one after.

- The **patch** (top left) and the **figure** (top right) are buttons. The
  patch opens the list of hardware channels; the figure opens steps of 1 dB
  and 0.1 dB, a button for 0 dB, and MIDI learn.
- The **line** under them shows where the gain stands, with unity in the
  middle: a cut reaches left of the tick, a boost right of it. Dragging
  sideways anywhere on the block moves it. The whole range is 320 across
  whatever the width of the strip, so a decibel near unity is several pixels
  and Shift makes it five times finer. A dragged gain lands on tenths and
  catches on 0 dB.
- The **meter** under the line is the level after this gain: one bar per
  channel, green to −12 dBFS, amber to full scale, red above, with the peak
  held as a tick.

## Words

- Say what a control does, starting with a verb: *Add stereo chain*, *Store*,
  *Rescan*.
- An unset value says so in words: *Not connected*, *None*, not a dash.
- An empty list says what belongs in it and how to put it there.
- A confirmation names the thing and what is lost, and its button names the
  action: *Remove Lead Vox?* … *Remove Lead Vox*. Never *Are you sure?*,
  never *OK*. What else goes with it is counted first (*Removing Main affects
  3 routes and 1 MIDI control*), and a change that interrupts the sound says
  so before it happens (*Restart audio*, with what changes). The questions
  are in `questions.rs`, with tests.
- A button that writes or fires says where: verb and destination, *Update
  Verse*, *Fire previous · 02 Song 1*, *Mute Main*. A keyboard shortcut acts
  on the same thing its button names (⌘U updates the snapshot *Update*
  names: the one selected, else the last recall).
- What happened last is a light and words, *Last recall · 01 Verse*; what is
  chosen is an outline, *Selected*. Neither is green fill: the one green
  button is GO.
- Cue names and destinations are 15 px or more, with their number in a column
  of its own and a second line for a long name; 11 px is for labels and
  figures only.
- Leaving a session with unsaved changes (New, Open, Quit, the close button,
  ⌘Q) asks *Save*, *Don’t save* or *Cancel*. Nothing closes until it is
  answered, and a save that is cancelled or fails closes nothing.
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

- Text fields, the gain figures and menus take the keyboard. A gain whose
  figure has the keyboard moves with the arrow keys (Shift for tenths of a
  dB, Home for unity). A press anywhere else takes the keyboard back from
  a text field, so Space plays and stops again as soon as typing is done.
- Every menu opens from a button: nothing needs a right-click.
- Buttons (`Pill`, `IconButton`) give the accessibility tree their role and
  their name, and their tooltip as the description; GO, the cue rows, the
  recall status, the chain kept in view and the issue count name what they
  are about and their state (*Last*, *Muted*).
- A question takes the keyboard when it opens, with the ring on *Cancel*,
  keeps it (Tab and Shift-Tab go round its buttons, Return presses the
  ringed one, Escape cancels) and gives it back to what had it once it is
  answered. While it is open nothing behind it can be pressed and GO, ⌘U
  and the other shortcuts wait; ⌘⎋ and its own *Stop cues* (shown while cues
  run) still stop the cues.
- The Issues window (⌘⇧I, or the count in the status line) is worked the
  same way: Tab goes through every fix, Return presses it, Escape closes.

Not done: apart from questions and the Issues window, the app's own controls
have no Tab focus, and the window cannot be zoomed as a whole; the show is
run by sight, on a touch screen or with a mouse. None of this has been tried
with VoiceOver. Nothing has been tried
on a touch screen on a real Mac (the sizes are measured, the feel is not),
and the timeline graph itself answers only to the pointer (its range
buttons cover most of what dragging and scrolling do).

## Where the rules come from

The touch sizes are Apple's (44 points) and the spacing and feedback rules
are the common ground of Apple's and Google's guidelines, as collected in
the checklists of
[ui-ux-pro-max](https://github.com/nextlevelbuilder/ui-ux-pro-max-skill):
targets of 44 with 8 between them, no path that needs a hover, a right-click
or a drag alone, feedback on press without layout shift, one type scale, a
4/8 spacing rhythm, and fixed-width figures for values that change.
