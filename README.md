# TrackRust

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

TrackRust is a digital audio workstation (DAW) written from scratch in Rust,
with a real-time-safe audio engine and an [egui](https://github.com/emilk/egui)
interface. It is in early development: so far it arranges and edits WAV files on tracks in a
zoomable timeline, with undo, and plays them with a gain, pan, mute, solo and one CLAP or VST3
effect plugin per track, through a master gain and a limiter. Neither projects nor settings can
be saved yet.

See the [roadmap](docs/ROADMAP.md) for the planned milestones.

## Build and run

Requires Rust 1.95 or newer.

```sh
cargo build --workspace
cargo run                             # opens the window with four empty tracks
cargo run -- file.wav                 # puts a WAV file on the first track
cargo run -- --headless [file.wav]    # measures latency without a window
```

### Window

The tab **Edit 1** has the timeline in the middle, a panel with common actions on the left, and
the browser on the right. Both can be hidden in the View menu. Everything else is in the menus
and in the other tabs. Entries that are greyed out wait for a later milestone.

- The browser lists plugins, WAV files and tracks. Select a track, then double-click a plugin
  to load it there, or a file to put it at the playhead. Plugins have to be scanned once per
  session.
- **Settings** has three colour schemes and options for clips and tracks. They last until you
  quit. Playback goes on while another tab is open.
- The **Master** row above the tracks has the gain, the levels and the limiter of the sum of
  all tracks. The limiter keeps it from clipping, and is on at first. "GR" shows by how many
  decibels it turns the sound down. It is a safety net, not a tool for mastering.
- Drag or click the tempo in the **Tempo** row or in the transport bar to change it.

### Timeline

- **Import WAV** adds a file to the selected track, at the playhead. The file has to have
  the sample rate of the audio device, because there is no resampling yet.
- Click the ruler to move the playhead. Zoom with Ctrl and the mouse wheel, with + and -, or
  with the buttons, and scroll in time with Shift and the wheel. With **Follow** on, the
  timeline scrolls along with the playhead while playing.
- Click clips to select them, with Ctrl or Shift for several, or drag a rectangle around them
  in an empty lane. Drag them in time and to other tracks, and drag their edges to trim them.
  The files themselves are never changed. Where clips overlap, all of them are heard.
- With **Snap** on, all of this happens on the grid: bars, quarter notes or eighth notes.
- Drag in the ruler to select time. The loop button repeats it, or everything if nothing is
  selected.
- At the right end of each track are its plugin, pan, gain, level, mute and solo.
  Double-click pan or gain to reset it. Right-click the name of a track to remove it.
- The button at the top right, next to the tabs, opens the settings of the audio device.

| Key | Action |
|---|---|
| Space | Play or pause |
| S | Split the clip under the pointer, or at the playhead if there is none |
| Delete, Backspace | Delete the selected clips |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, and paste at the playhead on the selected track |
| Ctrl+D | Duplicate the selected clips right after themselves |
| Ctrl+A | Select all clips |
| Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y | Undo, redo |
| Escape | Cancel a drag, or select nothing |
| T | Insert a new track |
| W, End | Jump to the start or end of the selected clips, or of everything |
| F5 | Zoom to fit |
| B | Show or hide the browser |
| Ctrl+Q | Quit |

The same commands are in the menu of a clip. Right-click an empty lane to paste there. Undo
covers clips, tracks, tempo, loop range and snapping, but not the settings at the right end of
a track or of the master, nor plugins.

### Plugins

Click a track's plugin field and press Scan, or scan in the browser, to list the CLAP and VST3 plugins in the system's plugin folders, and the CLAP
plugins in the folders named by the `CLAP_PATH` environment variable. `cargo run` adds
`third_party/clap`, which is git-ignored, so plugins for testing can go there. Only
plugins with one mono or stereo main input and output are supported so far. VST3 plugins
and editor windows need Windows.

Each plugin file is scanned in a process of its own, so one that crashes or hangs only
ends up in the list of skipped plugins. This protects the scan only: a plugin that is
loaded runs inside TrackRust, and takes it down if it crashes.

### ASIO (Windows, optional)

By default TrackRust plays through WASAPI in shared mode, where Windows fixes the
buffer at about 10 ms. The `asio` feature adds lower-latency output through an
installed ASIO driver, and falls back to WASAPI if that fails. It needs Visual
Studio's C++ tools, plus the ASIO SDK and libclang, which this script downloads into
the git-ignored `third_party` folder:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/setup-asio.ps1
cargo run --features asio
```

The output device, sample rate and other settings come from the driver's own control
panel. The Steinberg ASIO SDK is used under its GPLv3 option.

## License

[GNU General Public License v3.0](LICENSE)
