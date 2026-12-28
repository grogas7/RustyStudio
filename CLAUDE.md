# TrackRust

TrackRust is a GPLv3 digital audio workstation written from scratch in Rust,
independent of JUCE and Tracktion. It is a Cargo workspace: `trackrust-core`
(audio graph, DSP, plugin hosting, session model), `trackrust-io` (cpal audio,
midir/wmidi MIDI, file read/write), `trackrust-ui` (egui/eframe shell, timeline,
mixer), and the root binary `src/main.rs`, which wires the layers together. The
UI and the engine are strictly separated and communicate only through lock-free
channels (`rtrb`, `triple_buffer`).

**Read `docs/ROADMAP.md` before starting each milestone.** It defines the scope
and acceptance criteria.

## Real-time audio safety

These rules apply to the audio callback and everything it calls, including DSP
code and plugin `process()` calls:

- **No allocation.** No allocating or freeing: no `Box::new`, `Vec` growth,
  `String`, `format!`, or dropping of heap-owning values. Preallocate outside
  the callback and send retired objects back to another thread to be dropped.
- **No locking.** No `Mutex`, `RwLock`, `Condvar`, or blocking channels. Use
  `rtrb` for commands and events, `triple_buffer` for latest-value state, and
  atomics for simple flags.
- **No I/O.** No files, network, logging, or `println!`. Send telemetry over a
  lock-free channel and log it on another thread.
- **No panics.** No `unwrap`, `expect`, `panic!`, or indexing that can go out of
  bounds. Handle every failure, falling back to silence.

## Working method

- Work on one milestone at a time, in roadmap order. Each is a vertical slice
  that ends in working, testable output.
- Before a milestone starts, its scope and acceptance criteria are reviewed with
  the user, who provides the prompt for it based on the current code.
- Do not start the next milestone until the current one meets its acceptance
  criteria, and do not add work from later milestones early.

## Commands

```sh
cargo build --workspace
cargo test -p trackrust-io                # includes the real-time safety test
cargo test -p trackrust-io -- --ignored   # needs an audio output device
cargo run                                 # WASAPI on Windows
cargo run --features asio                 # ASIO, after scripts/setup-asio.ps1
```

The `asio` feature is opt-in and must stay out of the default features. Never commit
anything under `third_party/`.

Dependencies are pinned to exact versions in `[workspace.dependencies]` in the
root `Cargo.toml`; member crates reference them with `<name>.workspace = true`.
