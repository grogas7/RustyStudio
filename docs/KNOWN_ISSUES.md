# Known issues and limitations of 0.1.0

What does not work, or not in the way you may expect. Most of this is planned for later, see
"Post-0.1" in the [roadmap](ROADMAP.md). Please report anything else as an
[issue](https://github.com/grogas7/TrackRust/issues).

## Installation

- **The installer is not signed.** Windows SmartScreen warns about it. The
  [README](../README.md#install) tells how to go on.
- **There is no package for macOS yet:** macOS packaging pending runner availability. GitHub had no
  machines with macOS for it. The program compiles there and its automatic tests have passed, but nobody
  has used it on a real Mac.
- There are no packages for Linux.

## Audio devices

- Only output. There is **no recording of audio** and no choice between several devices: TrackRust
  uses the first ASIO driver, or the default output of the system.
- **ASIO** needs the driver of your audio interface, or a general one such as ASIO4ALL. Without one,
  TrackRust uses WASAPI, where Windows fixes the buffer at about 10 ms.
- Changes in the control panel of an ASIO driver may need a restart of TrackRust. Requests of the
  driver to be reset are ignored.
- **There is no resampling.** Files must have the sample rate of the device to be imported. The rate
  cannot be changed while there are clips, and a project does not change it either. If a project is
  opened with a device that does not fit, its clips are silent, with a warning.
- The latency that is shown does not include the latency of plugins.
- The libraries for ASIO and for audio devices take two brief locks of their own around every audio
  callback. TrackRust itself takes none.

## Plugins

- **A plugin that crashes takes TrackRust down with it.** Only the scan runs in processes of its own.
- **VST3 plugins and the windows of plugins need Windows.** Elsewhere there are CLAP plugins, with
  sliders for their parameters.
- Only effects with one mono or stereo input and output. **There are no instrument plugins.**
- There is one plugin for each track and bus, not several in a row.
- The latency of plugins is not compensated. A bus with a plugin that delays the sound is heard later
  than the tracks that send to it.
- Loading some plugins blocks the window for a few seconds, such as AmpliTube 5. The first block of
  audio of AmpliTube 5 takes about 3 ms, so loading it during playback can be heard as a click with
  small buffers.
- AmpliTube 5 needs several hundred MB for each track, and gives them back late. See
  [PERFORMANCE.md](PERFORMANCE.md).
- Dragging the window of a plugin may block TrackRust until it is let go (not tested).
- Plugins have to be scanned once per session.
- Plugins are found by their full path. If one is missing, the project opens without it and says so.
  Saving it like that loses the settings of the plugin and the automation of its parameters.
- Plugins are silent for a moment, with a short fade, while their settings are saved. That includes
  the copy in the background, and can be heard during playback.
- Changes that a plugin makes by itself, not through its parameters or its window, do not count as
  unsaved.

## Editing and undo

- Undo covers clips, notes, tracks, automation, tempo, loop range and snapping. It does **not** cover
  gain, pan, mute, solo, arming, buses, sends, the master, plugins and instruments.
- Undoing "Insert new MIDI clip" leaves the instrument on the track.
- Removing a plugin, an instrument, a bus or a send also removes its automation, and that cannot be
  undone. A track that is restored by undo only gets its sends to buses that still exist.
- **Undo does not remove the star for unsaved changes**, not even back to the state that was saved.
- Where clips overlap, all of them are heard, but only the newest one is seen.
- Copying clips also writes their names to the clipboard of the system.
- The time signature is always 4/4.
- Step clips, folder tracks, markers, macros, and the panels for inputs and plugins are greyed out.
  They do not exist yet.

## Mixer

- At most 64 tracks, 16 buses, 4 sends per track and 64 sends in total.
- All tracks and buses go to the master. Sends are always taken after the fader, and buses cannot
  send to other buses.
- The limiter keeps the output from clipping. It has no lookahead, and is not a tool for mastering.

## Automation

- **Automation is drawn, not recorded.** The movements of faders and knobs are not written.
- **The parameters of plugins change once per block of audio.** Fast curves are heard as small steps
  with plugins that do not smooth their parameters, such as Airwindows. Gain, pan, sends and the
  master are smooth.
- At most 128 parameters, with 1024 points each, connected by straight lines.
- Automation stays where it is when clips are moved, copied or deleted.

## MIDI and the synthesizer

- **MIDI input and recording are as exact as a block of audio is long.** Notes in clips are played
  exactly to the sample.
- Recording was only tested with simulated input, not with a real keyboard.
- Only notes and their velocity count. Controllers, pitch bend and the sustain pedal are ignored.
- There is no quantization, and no recording in a loop. Moving the playhead or changing the tempo ends
  a recording.
- Editing the clips of a track while playing ends the notes that sound on it. Changing the tempo does
  so on all tracks.
- A note that begins before the playhead is not heard when playback starts in the middle of it.
- Only one of the MIDI editor and the mixer is visible at a time.
- The TrackRust Synth is the only instrument. It has 16 voices with one oscillator each, a filter
  without an envelope of its own, and no presets.

## Projects

- Audio files are not copied into the project, which only refers to them. A missing file cannot be
  replaced: its clips stay, silent and with a red outline, until the file is back and the project is
  opened again.
- All projects that were never saved share a single copy for the case of a crash.
- There are no templates. Settings are for the whole program, not for each project.
