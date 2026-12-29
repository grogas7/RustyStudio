# TrackRust

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

TrackRust is a digital audio workstation (DAW) written from scratch in Rust,
with a real-time-safe audio engine and an [egui](https://github.com/emilk/egui)
interface. It is in early development: so far it arranges WAV files on tracks in a zoomable
timeline and plays them with a gain, pan, mute, solo and one CLAP or VST3 effect plugin per
track. Clips cannot be edited yet, and projects cannot be saved.

See the [roadmap](docs/ROADMAP.md) for the planned milestones.

## Build and run

Requires Rust 1.95 or newer.

```sh
cargo build --workspace
cargo run                             # opens the window with four empty tracks
cargo run -- file.wav                 # puts a WAV file on the first track
cargo run -- --headless [file.wav]    # measures latency without a window
```

### Timeline

- **Import WAV** adds a file to the selected track, at the playhead. The file has to have
  the sample rate of the audio device, because there is no resampling yet.
- Click the ruler to move the playhead. Zoom with Ctrl and the mouse wheel, with + and -, or
  with the buttons, and scroll in time with Shift and the wheel.
- At the right end of each track are its plugin, pan, gain, level, mute and solo.
  Double-click pan or gain to reset it. Right-click a track to remove it.
- The button at the top right opens the settings of the audio device.

### Plugins

Click a track's plugin field and press Scan to list the CLAP and VST3 plugins in the system's plugin folders, and the CLAP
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
