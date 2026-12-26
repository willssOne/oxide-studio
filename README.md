<img src="assets/icon.svg" width="64" height="64" alt="">

# oxide studio

A remake of FL Studio in Rust, built with [GPUI](https://gpui.rs): a barebones pattern-based DAW with audio through `cpal`. AI was used to speed up the process.

```sh
cargo run --release
```

## What's in it

- **Smooth UI**: redraws every display frame while playing (vsync, not a timer). The playhead is interpolated between audio callbacks, and dense grids are drawn on a canvas. The UI sleeps when idle.
- **Transport**: record, play/stop, pattern/song mode, tempo (drag or scroll), swing, bar:beat:step readout, pattern selector, metronome, oscilloscope, CPU meter and master meter.
- **Channel Rack** (F6): step sequencer with 1–8 bar patterns, drag-painting and a velocity view. Each channel has mute, solo, volume and pan, mixer routing, and a right-click menu (clone, delete, move, rename).
- **Piano Roll** (F7): draw and select tools, move, resize, marquee select, snap (1/16 to bar), quantize, zoom, ghost notes and a velocity lane.
- **Playlist** (F5): 12 tracks × 64 bars. Paint clips, drag to move, Shift-drag to duplicate, click the ruler to seek, and mute or rename tracks.
- **Mixer** (F9): master plus 10 inserts with faders, pan, mute, peak-hold meters and a 4-slot FX rack per track.
- **Channel Settings** (F10): instrument picker, ADSR and filter curves, tone knobs, routing and a mini keyboard.
- **Browser** (F8): instruments by category, patterns, channels, saved projects and effects.
- **23 instruments**:
  - Drums: kick, 808, snare, clap, closed and open hats with choke, crash, tom, rimshot, cowbell and shaker.
  - Melodic: sub bass, Reese, saw/square/sine/triangle leads, supersaw, chip, FM keys, pluck, organ and pad.
- **8 effects**: filter, 3-band EQ, tempo-synced delay, reverb, distortion, bitcrusher, chorus and compressor.
- **Typing keyboard**: play notes with Z–M and Q–P. `-` and `=` change octave. With record on, notes are written into the pattern.
- **Projects**: undo/redo, save/open as JSON in `~/OxideStudio/Projects`, and WAV export of the song to `~/OxideStudio/Exports`.

### Keys

| Key | Action |
| --- | --- |
| `Space` / `Ctrl+Space` | Play/pause / stop |
| `L` | Pattern/song mode |
| `F5` `F6` `F7` | Playlist / Channel Rack / Piano Roll |
| `F8` `F9` `F10` | Toggle browser / mixer / channel settings |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `Ctrl+N` `Ctrl+O` `Ctrl+S` `Ctrl+Shift+S` | New / open / save / save as |
| `Ctrl+E` | Export WAV |
| `Ctrl+R` `Ctrl+M` `Ctrl+T` | Record / metronome / typing keyboard |
| `Ctrl+Q` | Quit |

Knobs and faders: drag or scroll to change, double-click to reset.

## Layout

| File | Contents |
| --- | --- |
| `src/project.rs` | Data model (instruments, params, FX, patterns, clips, mixer) and the demo song |
| `src/audio/mod.rs` | cpal stream, sequencer, mixer, offline render, WAV export and engine tests |
| `src/audio/{dsp,instruments,fx}.rs` | DSP building blocks, instrument voices and effects |
| `src/ui/studio.rs` | Root view, actions, undo, file I/O, typing keyboard, menus |
| `src/ui/*.rs` | One file per panel; `theme.rs` and `widgets.rs` are shared |

## Testing

- `cargo test` renders the engine offline. It checks drums, piano roll, song mode, swing, every instrument and every effect (finite, non-silent output), plus silence when stopped.
- `OXIDE_AUDIO=null` runs the engine without opening the sound card, for headless runs.
- `OXIDE_AUDIO_DUMP=out.wav` also records the output to a WAV file.

`vendor/xattr` patches a gpui transitive dependency so it builds against current `libc`.
