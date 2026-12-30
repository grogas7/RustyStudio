# Changelog

What has changed in each version of TrackRust, for its users.

## 0.1.1 (2026-12-30)

Less clicking for plugins, a choice between audio outputs, and clearer controls. The installer for Windows
is available now, and the package for macOS follows later.

### New

- **Plugins are remembered.** TrackRust scans for them by itself when it starts for the first time. From
  then on, the browser shows them at once. **Rescan** in the browser, or **Rescan plugins** in the settings,
  finds new ones.
- **Choice of the audio output**, in the settings and in the window at the top right. Playback goes on at
  the same place, and TrackRust remembers the output.
- **The panel Plugins** (V, or the View menu) has all plugins in use, with their parameters and a button to
  automate each of them.
- **The delay of plugins is shown** in that panel, in samples and together with that of the audio device.
  It is not compensated.

### Changed

- A click on the name of a plugin, in the timeline or in the mixer, opens the window of the plugin itself.
  A right click offers its parameters and unloads it. The window "Plugin on Track" is gone.
- Without a plugin, the same click offers all plugins to choose from.
- Buses can be selected in the mixer, and then get the plugins from the browser.
- The gain of tracks and of the master in the timeline is an arrow from left to right, with the levels of
  both sides below it.
- The record button says what is missing: a MIDI input, or an armed track. Without an input, it does not
  start any more.
- The plugins that cannot be used, and the reasons, are now in **Settings**, **Plugins**.

## 0.1.0 (2026-12-29)

The first release. The installer for Windows is available now, and the package for macOS follows later.
This version covers the milestones M0 to M8 of the roadmap.

### What it can do

- **Audio output** through ASIO or WASAPI, with a choice of buffer sizes.
- **Timeline** with audio and MIDI clips on up to 64 tracks: move, trim, split, copy and duplicate
  clips, on a grid if you like. Tempo, loop range, and undo for everything in the timeline.
- **Mixer** with gain, pan, mute and solo, up to 16 buses, sends after the fader, level meters, and a
  limiter on the master.
- **Automation** of gain, pan and sends, and of the parameters of instruments and plugins.
- **MIDI**: a piano roll, and recording from a keyboard.
- **TrackRust Synth**, a subtractive synthesizer with four waveforms, an envelope and a low-pass
  filter.
- **Effect plugins** in the CLAP and VST3 formats, one for each track and bus. Plugins are scanned in
  processes of their own, so a broken one cannot crash TrackRust during the scan.
- **Projects** in readable text files, with the settings of all plugins. A copy is saved in the
  background, and offered after a crash.
- **Settings** with three colour schemes.

### What to know before you start

- There is no package for macOS yet.
- There is no recording of audio, no hosting of instrument plugins, and no resampling: files need the
  sample rate of your audio device.
- A plugin that crashes takes TrackRust down with it.
- The installer is not signed, so Windows warns about it. The
  [README](https://github.com/grogas7/TrackRust#install) tells how to go on.

The full list is in
[Known issues](https://github.com/grogas7/TrackRust/blob/main/docs/KNOWN_ISSUES.md).
