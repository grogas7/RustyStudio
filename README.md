# TrackRust

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

TrackRust is a digital audio workstation (DAW) written from scratch in Rust,
with a real-time-safe audio engine and an [egui](https://github.com/emilk/egui)
interface. It is in early development: so far it arranges and edits WAV files and MIDI clips on
tracks in a zoomable timeline, with undo, and mixes them: tracks and buses with sends in between,
each with a gain, pan, mute, solo and one CLAP or VST3 effect plugin, and a master with a limiter.
All of that, and the parameters of plugins, can be automated. Notes are drawn in a piano roll or
recorded from a MIDI keyboard, and played by a built-in subtractive synthesizer. Projects can be saved,
including the settings of their plugins, and there is a copy to go back to after a crash.

See the [roadmap](docs/ROADMAP.md) for the planned milestones.

## Build and run

Requires Rust 1.95 or newer.

```sh
cargo build --workspace
cargo run                             # opens the window with four empty tracks
cargo run -- song.trackrust           # opens a project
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
- **Settings** has three colour schemes, options for clips and tracks, and more. They are saved at
  once, for all projects. Playback goes on while another tab is open.
- The **Master** row above the tracks has the gain, the levels and the limiter of the sum of
  all tracks. The limiter keeps it from clipping, and is on at first. "GR" shows by how many
  decibels it turns the sound down. It is a safety net, not a tool for mastering.
- Drag or click the tempo in the **Tempo** row or in the transport bar to change it.

### Projects

The **File** menu and the tab **Projects** open, save and create projects. A project file ends in
`.trackrust`. It is a text file that contains everything but the audio, to which it only refers.

- A star in the title of the window means that there are changes that have not been saved. Quitting,
  or opening something else, asks what to do with them. Undoing a change does not remove the star.
- Keep WAV files in the folder of the project or below it, and the whole folder can be moved or
  copied. Files somewhere else are found by their full path.
- If a file or a plugin is not there any more, the project opens without it and says so. A clip
  without its file has a red outline and is silent. Saving a project without one of its plugins
  loses the settings of that plugin.
- The device has to have the sample rate of the clips, as when importing files. Clips that do not
  fit are silent.
- Plugins stop for a moment while their settings are saved. That can be heard during playback, also
  when a copy is made in the background.

Two minutes after a change, TrackRust saves a copy in a folder of its own, and never touches the
project itself. After a crash, it offers this copy when it starts. The time can be changed in
**Settings**, **General**, and **File Locations** shows the folders.

### Mixer

Press M to show or hide the mixer. It has a strip for every track, then one for every bus, and
the master at the right end. The strips of tracks and the controls in the timeline are the same
thing in two places.

- **+ Bus** adds a bus, for example for a reverb that several tracks share. Click the plugin
  field of its strip to load one. Double-click its name to rename it.
- **+ Send** in the strip of a track sends its sound to a bus as well, after its fader. Drag the
  bar to change the level, click the box to turn the send off for a while, and the cross to
  remove it. The track itself always goes to the master.
- Soloing a track silences the other tracks, but not the buses, so it is heard with its reverb.
  Soloing a bus silences the other buses, but not the tracks.
- Drag or click the number below a fader for exact values.
- There can be up to 64 tracks and 16 buses, with 4 sends per track and 64 in total.

### Automation

**A** next to a track's mute and solo opens a lane below it, with a curve that changes a
parameter while playing. The master has one as well, and so do buses, whose button is in the
mixer. Their lanes are below all tracks.

- Double-click to add a point, drag it to move it, and right-click it to delete it. Points snap
  to the grid if **Snap** is on. Escape cancels a drag. All of this can be undone.
- The button at the left end chooses the parameter: gain, pan, the level of a send, or anything
  that the instrument or the plugin offers. The **A** in front of a parameter in their windows leads
  there too.
- A purple dot marks every control that is automated. While playing, it shows and follows the
  curve, whatever you have set. Your own setting returns when playback stops. Moving the fader
  in the meantime changes that setting.
- **On** turns the automation of a parameter off without losing it, and **Clear** removes it.

### MIDI

- **Insert new MIDI clip** in the panel on the left, or G, adds a clip of four bars to the
  selected track, at the playhead, and opens its notes in the MIDI editor below the timeline. A
  double click on a MIDI clip opens them again.
- The track needs an instrument to be heard. So far there is only the **TrackRust Synth**, which a
  new clip brings along. Its sound goes through the track's plugin, fader and sends, like that of a
  WAV file.
- The field with the ♪ in the row of the track and in the mixer opens the window of the instrument,
  or offers a choice if there is none. Every track has its own window.
- The synth has four waveforms, an envelope (attack, decay, sustain and release), a low-pass filter
  with cutoff and resonance, and a gain. Notes that sound already follow every change. Type a value
  such as `250 ms` or `1.2 kHz` for an exact one.
- In the MIDI editor, double-click to add a note. Drag it to move it, in time and to other
  pitches, and drag its right end to change its length. Click with Ctrl or Shift to select several.
  The bar above has the velocity of the selected notes. Everything snaps to the same grid as clips,
  and the lines are right below those of the timeline.
- Delete, Ctrl+C, X, V and A, and Escape are for notes after a click into the MIDI editor, and for
  clips after a click into the timeline. Pasted notes begin where the pointer is, or at the
  playhead if it is somewhere else.
- MIDI clips can be moved, trimmed, split, copied and so on like any other. Trimming only hides
  notes. Splitting divides a note that goes on across the split.

To play and record with a keyboard, choose it in **Settings**, **MIDI Devices**. Then arm a track
with **R**: it plays what comes from the keyboard. The record button in the transport bar plays
from the playhead and records to all armed tracks. Press it again, or stop, to end the recording,
which becomes a clip on each of them.

- The timing of what is played and recorded is as exact as a buffer of the audio device is long.
- Only notes and their velocity count, no controllers, pitch bend or sustain pedal.
- The loop is ignored while recording. Moving the playhead or changing the tempo ends a recording.
- Editing the clips of a track while playing ends the notes that sound on it, and so does changing
  the tempo. Other tracks go on, and nothing in the mixer interrupts a note.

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
- At the right end of each track are its plugin and instrument, pan, gain, level, mute, solo,
  automation, and whether it is armed for MIDI.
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
| G | Insert a MIDI clip |
| Alt+R | Arm or disarm all tracks |
| W, End | Jump to the start or end of the selected clips, or of everything |
| F5 | Zoom to fit |
| B | Show or hide the browser |
| M | Show or hide the mixer |
| Ctrl+N, Ctrl+O | New project, open a project |
| Ctrl+S, Ctrl+Shift+S | Save the project, or save it somewhere else |
| Ctrl+Q | Quit |

The same commands are in the menu of a clip. Right-click an empty lane to paste there. Undo
covers clips, notes, tracks, automation, tempo, loop range and snapping, but nothing in the mixer:
neither the settings of tracks, buses and the master, nor sends, plugins and instruments. Taking an
instrument away also removes its settings and its automation for good.

### Plugins

Click the plugin field of a track or bus and press Scan, or scan in the browser, to list the CLAP and VST3 plugins in the system's plugin folders, and the CLAP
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
