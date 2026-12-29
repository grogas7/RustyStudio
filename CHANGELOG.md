# Changelog

What has changed in each version of TrackRust, for its users.

## 0.1.0 (2026-12-29)

The first release, for Windows and macOS. It covers the milestones M0 to M8 of the roadmap.

### What it can do

- **Audio output** through ASIO or WASAPI on Windows, and CoreAudio on macOS, with a choice of buffer
  sizes.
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

- VST3 plugins and the windows of plugins need Windows.
- There is no recording of audio, no hosting of instrument plugins, and no resampling: files need the
  sample rate of your audio device.
- A plugin that crashes takes TrackRust down with it.
- The packages are not signed, so Windows and macOS warn about them. The
  [README](https://github.com/grogas7/TrackRust#install) tells how to go on.
- The macOS version has not been tried out on a real Mac yet. Reports are welcome.

The full list is in
[Known issues](https://github.com/grogas7/TrackRust/blob/v0.1.0/docs/KNOWN_ISSUES.md).
