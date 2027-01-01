# Performance of 0.1.0

How much of the time the audio callback needs, whether it allocates memory, and whether the program
grows when it runs for long. Measured on 2026-12-29 with an AMD Ryzen 5 5500 and 32 GB of memory,
Windows 11, Rust 1.101.0, and a release build with the feature `asio`.

## The callback

With 256 frames at 48 kHz, the audio device asks for the next buffer every 5.333 ms. That is the
budget. A callback that takes longer is heard as a gap.

| Scene | Average | 99.9 % within | Maximum | Too slow |
|---|---|---|---|---|
| Without plugins | 0.076 ms (1.4 %) | 0.126 ms (2.4 %) | 0.137 ms (2.6 %) | 0 of 11,250 |
| Two plugins: Airwindows Consolidated twice (CLAP) | 0.138 ms (2.6 %) | 0.232 ms (4.4 %) | 0.255 ms (4.8 %) | 0 of 2,813 |
| Two plugins: Airwindows Consolidated (CLAP) and AmpliTube 5 (VST3) | 0.366 ms (6.9 %) | 0.564 ms (10.6 %) | 0.592 ms (11.1 %) | 0 of 11,250 |

```sh
cargo run --release --features asio -- --bench-callback 30
```

The scene, which `src/measure.rs` builds with the same commands as the window:

- 8 tracks: two with audio clips, two with MIDI clips (a chord of four notes on every beat) through the
  RustyStudio Synth, two with a plugin, and two that are empty. The tracks with plugins have audio clips
  as well, or the plugins would have nothing to do.
- 2 buses, with sends from each of the six tracks to both.
- Automation of the cutoff of both synthesizers and of the gain of a track, and the limiter on the
  master, which has work to do.

What the numbers mean:

- They are the time from the beginning to the end of the callback, not the time on the processor. If
  the system interrupts the thread, that is included.
- The device makes no sound. It asks for buffers in the rhythm of a real one, from a thread with the
  priority that cpal asks for on Windows. The time that a driver needs is not included.
- The plugins do most of the work. RustyStudio itself never needs more than 3 % of the budget in this
  scene.

## No memory on the audio thread

`crates/rustystudio-io/tests/rt_safety.rs` runs the callback with an allocator that ends the process if
the audio thread allocates or frees memory (`assert_no_alloc`). It covers the mixer, automation, notes
and the synthesizer, CLAP and VST3 plugins, new snapshots, edits during playback, saving the states of
plugins, and the conversion of samples.

| Build | Result |
|---|---|
| Debug, `cargo test -p rustystudio-io` | passed, no allocation |
| Release, `cargo test --release -p rustystudio-io` | passed, no allocation |

By default, that allocator does nothing in release builds. RustyStudio switches this off, and one of the
tests, `a_violation_is_noticed`, allocates and frees memory on purpose in another process to make sure
that the check works in both builds.

`crates/rustystudio-io/tests/audio_path_audit.rs` looks for code on the audio thread that could panic, and
lists what is left.

## Running for long

`--soak` plays the same scene and works on it without a break: moving, splitting and duplicating clips,
editing notes and automation, changing the tempo, all kinds of settings, undo and redo, adding and
removing tracks, buses, sends, synthesizers and files, loading and unloading plugins, recording, saving,
opening the project again (every 5th round), starting over (every 20th round), and an autosaved copy
every second. After each round, everything is as before, so what grows is a leak.

| | Without plugins | Airwindows Consolidated | AmpliTube 5 |
|---|---|---|---|
| Duration | 10 min | 30 min | 30 min |
| Rounds, commands that failed | 246, none | 674, none | 166, none |
| Resident memory (RSS) after the warm-up | 23.4 MiB | 39.6 MiB | 1588 MiB |
| Resident memory at the end | 24.0 MiB | 40.7 MiB | 1658 MiB |
| **Growth** | **+0.6 MiB** | **+1.1 MiB** | **+70 MiB** |
| Lowest and highest value while it ran | 19.7 to 29.7 MiB | 35.9 to 45.4 MiB | 1239 to 1987 MiB |
| Callbacks, average | 0.063 ms | 0.150 ms | 0.548 ms |
| Callbacks, maximum | 0.281 ms | 1.209 ms | 11.479 ms |
| Too slow | 0 of 112,881 | 0 of 337,543 | 129 of 338,122 |

```sh
cargo run --release -- --soak 30 Airwindows
```

- "After the warm-up" is the average of the second tenth of the time, and "at the end" that of the last
  tenth.
- **RustyStudio does not leak.** The growth is smaller than the ups and downs within a few minutes, which
  come from the history of edits that fills up and is emptied when a project is opened.
- **AmpliTube 5** goes up and down by hundreds of MiB. It needs several hundred for each instance and
  gives them back late. A steady growth cannot be seen, but a small one cannot be ruled out either.
  Loaded and unloaded 24 times in a row on its own, it did not grow.
- Callbacks were only too slow with AmpliTube 5. The first block of a new instance takes it more than
  3 ms, and here, two instances begin at the same time. While it plays, it is fast, see above.
- The soaks ran next to each other and next to compilers, so their times are worse than those of the
  benchmark.
- The window is not a part of this. It keeps a copy of the arrangement, but no history of its own.

No allocation, lock or leak of RustyStudio was found, so nothing had to be changed.
