# FreqEnforcer 3

![The editor with a vocal open](assets/screenshot.png)

A note editor for recorded voice: pitch, modulation, drift, vibrato, timing, formants and per-note effects.
Get the Windows setup or portable exe from the [releases page](https://github.com/composition-cassidy/FreqEnforcer/releases).

The Electron version, with multisample and SFZ export, is [v2.5](https://github.com/composition-cassidy/FreqEnforcer/tree/v2.5).

Pick the key (or press Find key), press **Enforce pitch**, then fix single notes by hand: drag them, use the controls
under them, or click a key on the keyboard to force them onto it. Blue notes are on the key, orange ones are off it.
The bar at the bottom explains whatever the pointer is on.

| Key | |
|---|---|
| F1 | help and every shortcut |
| V B C / P M D T / F A E S / Y H K | tools, as shown on the left |
| Space, L, O | play, loop the selection, hear the original |
| Arrows (Shift = fine) | move the selected notes |
| , and . | previous and next note |
| X, Z | mute, zoom to the selection |
| Alt while dragging | ignore the grid or the key |
| Ctrl+wheel, Alt+wheel, middle drag | zoom time, zoom pitch, pan |
| Ctrl+O, S, E, Z, Y, A | open, save, export, undo, redo, select all |

The look comes from the icon: ivory keys, ink edges, one blue (`src/theme.rs` has every colour, `src/art.rs` the drawings).

Engines: Lockstep (default), WORLD and PSOLA for pitch; Lockstep (default), Mono+, Speech+ and Rubber Band for time.

## Building

    cargo run --release -- voice.wav

Needs Rust and a C++ compiler (Visual Studio Build Tools on Windows). `packaging\build.ps1` makes the portable exe and
the setup in `release\`; it also needs Python and Inno Setup 6.

Tests: `cargo test`. With `FREQ_SHOTS=<folder>` the interface test also writes screenshots.

Licence: GPL-2.0-or-later, because Rubber Band is compiled in (`LICENSE`). See `vendor/README.md`.
