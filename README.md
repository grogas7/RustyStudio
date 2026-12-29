# TrackRust

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

TrackRust is a digital audio workstation (DAW) written from scratch in Rust,
with a real-time-safe audio engine and an [egui](https://github.com/emilk/egui)
interface. It is in early development: so far it plays a single WAV file, optionally
through a CLAP or VST3 effect plugin, with a transport bar, device settings, a waveform
view, a slider for each plugin parameter and the plugin's own editor window.

See the [roadmap](docs/ROADMAP.md) for the planned milestones.

## Build and run

Requires Rust 1.95 or newer.

```sh
cargo build --workspace
cargo run                             # opens the window with a test tone
cargo run -- file.wav                 # opens a WAV at the device sample rate
cargo run -- --headless [file.wav]    # measures latency without a window
```

### Plugins

Press Scan to list the CLAP and VST3 plugins in the system's plugin folders, and the CLAP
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
