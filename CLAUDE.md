# RustyStudio

RustyStudio is a GPLv3 digital audio workstation written from scratch in Rust,
independent of JUCE and Tracktion. It is a Cargo workspace: `rustystudio-core`
(audio graph, DSP, plugin hosting, session model, updates), `rustystudio-io` (cpal audio,
midir/wmidi MIDI, file read/write), `rustystudio-ui` (egui/eframe shell, timeline,
mixer), and the root binary `src/main.rs`, which wires the layers together.

Until version 0.5.0, the program was called TrackRust. Nothing of that is taken over: neither projects
(`.trackrust`) nor the folder with the settings. Only the `UpgradeCode` of the installer is the same, and has to stay
so, because it removes the old program.

## Threads and messages

The UI and the engine are strictly separated. All messages and channels are defined
in `rustystudio-core/src/message.rs`:

- The **UI** sends `AudioCommand`s to the control thread (crossbeam) and displays
  `Telemetry` and `AudioEvent`s. `rustystudio-ui` must never depend on `rustystudio-io`.
- The **control thread** (`rustystudio-io/src/audio/control.rs`) owns the
  `PlaybackEngine`. It loads files and rebuilds streams itself, and forwards the rest
  to the audio callback as `RtCommand`s (`rtrb`).
- The **audio callback** drains its commands first, renders, then writes `Telemetry`
  (`triple_buffer`).

The audio input has a queue as well (`rtrb`), from the callback of the input device to that of the output,
see `rustystudio-io/src/audio/input.rs`. MIDI has two queues of its own (`rtrb`): from the device's thread to the callback, and, while
recording, from the callback to the control thread. If one is full, events are dropped and counted.

The control thread owns the `Arrangement` (`rustystudio-core/src/arrangement.rs`) through
`Player`. After every change it builds a complete `ArrangementSnapshot`
(`rustystudio-core/src/mixer.rs`) and sends it as an `Arc` over `rtrb`. The callback swaps it
in, takes the plugins over from the old snapshot, and sends that back through a second
queue. **The audio thread never drops a snapshot**, and nobody keeps a second reference to
one that was sent. Read the documentation of the `mixer` module before changing this. The UI
has a copy of the arrangement: it shows changes at once, but the control thread's
`ArrangementChanged` event has the last word.

Everything that edits the arrangement is an `EditCommand` (`rustystudio-core/src/edit.rs`):
serializable, and with an exact inverse. `Player` carries it out through its `UndoStack`
(`rustystudio-core/src/undo.rs`), which stores inverses rather than copies, and then sends a
snapshot as after any other change. The audio thread knows nothing of edits or undo. The commands for the
mixer, plugins and instruments are in `edit/mixer.rs`. `player/edits.rs` carries all of them out, and lets plugins,
fades and recordings follow.

- **Do not change anything past the history that is an edit**, or its inverses no longer fit. What is none:
  arming, monitoring and the height of tracks. Undoing must never open a microphone.
- **A drag is one step.** The UI sends `TouchControl` and `ReleaseControl` around it (`touch.rs`), and `Player` keeps the
  inverse until then. Every new fader or slider has to send its `Movement`. What is typed or clicked is a step at once.
- **Most `AudioCommand`s are edits**, see `AudioCommand::as_edit`. The UI shows them with the same code.
- **Clips with audio and with notes share their IDs and commands.** `ClipRef` and `AnyClip` stand
  for either. Notes are referred to by their index, so new ones are added at the end, and nothing
  may sort them.
- **Clip IDs are never reused.** The UI shows edits at once by applying them to its copy, except
  those that create clips, because the control thread gives out the IDs.
- **A plugin stays loaded while undoing can bring it back** (`parked`), and returns as the same instance. Too many of
  them are `put_away`: shut down, with their state. `Arrangement::plugin_identity` tells them apart, because
  instruments come one after the other at the same place. Slots are never reused (`Player::new_slot`). Imported
  audio stays as long as any clip refers to it, including those in the history and the clipboard.

Outputs are found and opened by `Backends` (`rustystudio-io/src/audio/backend.rs`), by their names.
`Player::switch` changes the backend or the output: it closes the old stream first, because only one ASIO
driver can be loaded, and restores it if the new one does not work.

The audio input is a stream of its own, next to the output. `player/input.rs` keeps it open and opens it again
only if the output has another sample rate or buffer size.

With ASIO, it comes from the driver of the output instead (`DeviceInfo::driver_inputs`), and the sample rate can be
chosen (`DeviceInfo::sample_rates`).

- **The streams of an ASIO driver are opened and closed together**, by `CpalBackend`. As long as one is open, cpal
  keeps the buffers and the sample rate of the driver, and ignores what the other one asks for.
- **The code asks the device, not for `BackendKind::Asio`**, which most builds and tests do not have.
- **The audio thread gets another input through a queue and gives the old one back**, like a snapshot.
- **There is no resampling and nothing against drift**, so an input with another sample rate is an error.
- **What arming means is decided by the source of a track** (`rustystudio-core/src/input.rs`). Ask
  `Track::takes_midi` and the like, never `armed` alone. Source, arming and monitoring are plain values in the
  snapshot: they must not interrupt the notes of clips. Only the keys that are down are let go of.
- **Arming decides about monitoring**: change these with `Track::set_armed` and `Track::set_input_source`, never
  by their fields. Nothing but the user turns monitoring on, not even opening a project.
- **One buffer always waits in the queue** as a reserve (`InputReceiver::keep`). Without it, recordings have gaps.

While audio is recorded, the callback puts what it takes from the input into another queue, for a writer thread
(`rustystudio-io/src/audio/recorder.rs`). That thread owns the WAV file, leaves out the latency at its beginning, and
keeps the samples. `player/capture.rs` makes clips of them.

- **The samples of a recording are exactly the blocks that the playhead moved on by.** Whatever is missing is
  silence, never left out.
- **The control thread ends the writer only after `Recorded::Stopped`**, because everything is in the queue then. It
  has to give the queue back to the engine (`PlaybackEngine::audio_recorded`).
- **A recording is one edit**, with its audio and MIDI clips. Its file is never deleted, unless it is empty.

In the UI, `timeline.rs` finds out what the pointer is on, and `editor.rs` turns that into
commands. The lanes of `automation.rs` do the same for points. One gesture is one command, so
that it is one step to undo. `piano_roll.rs` edits the notes of a clip below the timeline, with
the same `Scale`. Tracks have different heights (`Track::height`, which only the UI cares about), so ask
`Rows` in `timeline.rs` where one is. The middle button only moves the view, so what is dragged has to look for
the primary button, see `drag_origin`. `Editor::keys_are_for_notes` tells which of the two gets the keys. Everything
else that the user can ask for, by menu, panel or key, is an `Action` (`action.rs`), which
`app.rs` carries out. `app/window_tests.rs` tests the whole window without opening one. The
strips in `mixer.rs` and the rows of the timeline use the same widgets (`track_controls.rs`) and
commands.

- **The selection** is a track, and for plugins possibly a bus instead (`RustyStudioApp::selected_strip`).
  The audio thread reports the parameters of one effect only (`RustyStudioApp::selected_place`), so `plugin_rack.rs` opens only its card.
- **Settings** (`settings.rs`) are for all projects, and are saved by the UI as soon as they change.
  The control thread gets what it needs of them from `main.rs` when it starts, and later as
  `Preferences`. New fields need a default value, because older files do not have them.
- **Whatever replaces the project** goes through `Projects::request` (`projects.rs`), which asks
  about unsaved changes first.
- **Colours** come from `theme::colors()`, never from constants, so that every colour scheme
  works. All of them are derived from the values of a `Scheme` in `theme/derive.rs`. Read its documentation before
  adding one. Text on a filled area gets its colour from `theme::text_on`.
- **The settings of the audio device are one panel** (`device_panel.rs`) for the Welcome page, the settings and the
  window at the top right. It keeps nothing of its own.
- **Only the user removes recent projects.** Missing files are marked. `recent.rs` looks for them on a thread, because
  a drive in the network can block for half a minute.

The mixer (`rustystudio-core/src/mixer.rs`) renders all tracks, then all buses, and then the
master. Sends copy a track's sound to buses after its fader. `mixer/model.rs` has buses, sends,
the rules for mute and solo, and the limits (`MAX_TRACKS` and so on). `StripId` is a track or a
bus: both have their own IDs, plugin and strip.

- **The limits are checked where the arrangement is changed**, in `mixer/model.rs`, which
  returns a `MixerError`. The arrays in `Telemetry` rely on them.
- **What is removed fades out first.** `Player` keeps removed buses and sends in `Leaving`
  (`player/leaving.rs`) for one more snapshot, unless undoing brings them back before that.
- **Changing the mixer never creates a plugin again.** `ArrangementSnapshot::take_over` moves
  the processors from one snapshot to the next.

Plugins delay the sound, and the mixer makes up for that (`mixer/compensation.rs`, which has the math). Every track and
bus writes to a `DelayLine`, and each way from there reads it through a `Tap` with its own delay. `Player` keeps the
latency of each plugin (`player/latency.rs`) and passes them to `ArrangementSnapshot::compensate`.

- **The sound that waits outlives a snapshot**, like processors. So never create a `DelayLine` in `take_over`.
- **Delays change at the same time everywhere** (`settling`), and what begins or ends with another latency fades
  (`make_way_for`, which the callback asks before it swaps). A snapshot may take one callback longer because of that.
- **Anything that reads automation needs the delay of its place**, see `mixer/clock.rs`. Never use the playhead alone.
- **A bypassed effect keeps its latency**, and mute or the level of a send do not count either, so that they never
  change what everything waits for.
- **CLAP plugins only change their latency in a restart**, for which they have to come back from the audio thread
  (`LoadedPlugin::restarting`). Saving waits for that.
- **Recordings do not know about it.** They are placed by the playhead and the latency of the device.

Automation (`rustystudio-core/src/automation.rs`) can be drawn, or recorded while playing. A lane belongs to
an `AutomationTarget`, and its values are in the unit of the target, such as decibels. Snapshots
contain the active lanes, and `mixer.rs` explains how each block follows them. Parameters of plugins get values within
the block (`plugin/params.rs`), gains only for its end. The `AutomationMode` of a lane decides when it is
written. The control thread does that (`player/writing.rs`): it gives the value that the user has set to an
`AutomationPass` (`automation/write.rs`), which thins the points.

- **Lanes that are being written are not in the snapshot**, so the audio thread plays the value set by hand. It never
  writes automation itself.
- **A pass is one step to undo**, together with the movements of the control. The arrangement only changes at its
  end. The UI gets the lanes as `AutomationWritten` until then, and asks `ViewState::lane` for what to show.
- **The playhead counts its jumps** (`PlaybackEngine::playhead`), or a pass would write over what was skipped.
- **The control thread remembers the manual values of automated plugin parameters** (`manual_params`), because only the
  audio thread knows them otherwise. Ask `Player::param_value`.

- **Automation wins while playing, and the manual value returns afterwards.** Neither ever
  overwrites the other: the arrangement keeps what the user has set, and for plugins the
  `ParamTable` (`plugin/params.rs`) on the audio thread does.
- **Lanes go with their track, bus, send or plugin**, and come back with it. Only if a plugin cannot be loaded again,
  `Player::clear_place` removes everything about it from the history as well.

An instrument (`rustystudio-core/src/instrument.rs`) turns the notes of a track into sound, before
the track's effects. `InstrumentProcessor` moves from snapshot to snapshot like a plugin's
processor. All that the control thread has of it is the queue for its parameters
(`InstrumentControl`). `mixer/notes.rs` plays the notes, exact to the sample. The synthesizer itself
is in `instrument/synth.rs`, and the sampler in `instrument/sampler.rs`. A track has an
`InstrumentKind`, which is just a name, and a field with the settings of each kind. A plugin can be an
instrument as well, see below.

- **All notes are let go of** when playback stops, jumps or loops. With a new snapshot, only the
  tracks whose clips or instrument have changed do so. A track that does not get MIDI any more only lets go of
  the keys of the MIDI device. Each track has a hash of these, so it does
  not matter which command it was. Everything else, such as faders, must not interrupt a note.
- **The parameters of instruments are not a part of the snapshot either.** The values that the user
  has set are in the `Track` as `SynthParams` or `SamplerSettings`, and saved with it. Use
  `Track::instrument_param` and the like, which know the kind. `Player` sends changes through the
  queue. On the audio thread, `ParamTable` lets automation win, as for plugins.
- **IDs and defaults of these parameters never change.** Projects refer to the IDs, and leave out
  what has its default value. No two kinds share an ID, because automation knows nothing else.
- **The audio of a sample is shared with an `Arc`**: by the track, wherever it is (also in the history),
  and by the instrument. So the last reference is never dropped on the audio thread. Another sample
  takes another instrument (`InstrumentSettings::is_same_sound`).
- **A track has room for one instrument in a snapshot.** One that takes the place of another waits for
  the snapshot after the one in which that fades out, see `Player::send_snapshot`.
- **The selected track is not a part of the snapshot.** It only matters to the telemetry, so it goes
  to the callback as an `RtCommand`.
- **MIDI input is only as exact as a block**, and so is recording. The callback plays an event at
  the start of the next block and reports it with that beat, see `engine.rs`.
  `player/recording.rs` makes clips of it, which are an edit like any other.
- **Whatever moves the playhead ends a recording**, and the loop is ignored in the meantime.

The sum goes through the `MasterChain` (`rustystudio-core/src/master.rs`): gain, safety limiter and
levels. It is a plain value inside the snapshot, whose state is carried over like the gains of
tracks.

A project file (`rustystudio-core/src/project.rs`) is a `Project` in RON: the `Arrangement`, and the
states of the plugins. `rustystudio-io/src/audio/player/project.rs` saves and opens it on the control
thread. `recovery.rs` keeps autosaved copies in a folder of the program.

- **The format has a version.** A change that older versions could misunderstand needs a new
  `FORMAT_VERSION` and an arm in `migrate`. Everything read from a file is checked in `tidy`,
  because the audio thread relies on the limits.
- **What only matters while the program runs is not saved**, such as peaks and `Clip::missing`.
- **Everything that is lost without saving marks the project as changed**: `Player::changed` for
  the arrangement, and otherwise `OpenProject::touch`. The UI assumes the same with
  `AudioCommand::changes_project`.
- **Files are only written with `files::write_atomically`.**

A plugin (`rustystudio-core/src/plugin`) is split between threads as well. Every track and
every bus has a chain of them, its `effects` (`mixer/model.rs`). `PluginSlot` stays on the control thread, which is CLAP's "main thread" and VST3's
"UI thread": it creates, restarts and destroys the plugin and owns its editor window.
`PluginProcessor` is lent to the audio callback as part of a snapshot and always comes back
to be shut down. Parameter changes go through a queue of their own. Both are enums over the
two backends: `clap.rs` (clack-host) and `vst3/` (our own host on the bindings of the `vst3`
crate). The UI may use only `PluginDescriptor`, `ParamInfo`, `EditorState`, `SkippedPlugin`
and `plugin_folders`.

- **A plugin never saves its state while it processes audio.** The control thread suspends it first,
  see `plugin/suspension.rs`. The audio thread goes on with silence in the meantime.
- **`PluginPlace` tells plugins apart**: a track or bus and the slot of the effect. The slot stays the same when
  effects are moved, so it says nothing about the order, which is that of `effects`, and it is not used again. Only
  files number them in order, see `Project::save`.
- **A bypassed effect is still processed**, or it could not save its state. The mixer leaves its sound out.
- **An instrument is a plugin in another place**: `StripId::Instrument(track)`, next to the effects
  of the track. So loading, editor windows, saving, parking for undo and closing are the same for both. In
  a snapshot, `InstrumentProcessor` wraps its `PluginProcessor`.
- **Notes for a plugin are collected first** (`plugin/notes.rs`), because it gets a whole block at once, with
  the offset of each note. `NoteQueue` knows which notes the plugin has begun, and always has room for their
  ends. Never lose an end, or a note goes on forever.
- **Automation of an instrument plugin refers to places**, not to IDs: `PLUGIN_PARAMS` plus the place in the
  plugin's own order. Projects have the IDs in addition (`SavedPluginState::param_ids`), and opening one finds
  the places again.
- **VST3 parameters** have to reach both halves of a plugin: the controller, and the audio
  processor through the queue. That includes edits made in the plugin's own editor.
- **Each plugin has an editor window of its own**, as many as the user wants. They must not belong to the window
  of the program (no owner or parent), or a slow plugin blocks the UI thread. `plugin::arrange_editors` keeps
  them in front of it instead. The UI lists them in `open_plugins.rs`.
- **VST3 libraries are never unloaded** while the program runs, and `plugin::shut_down()`
  has to be called before it exits. Guitar Rig 7 crashes otherwise.
- **Scanning** happens in separate processes: this same program with `--scan-plugin <path>`.
  It protects the scan only. A loaded plugin runs in-process.
- **The results of a scan are kept** in `plugins.ron` (`plugin/cache.rs`). The control thread reads it
  when it starts, and only scans by itself without it. Increase `CACHE_VERSION` when descriptors change.
- **New values come with the sample that they are for**, as `ParamEvent`s. Both formats want them in the order of their
  samples. There is a limit per block, which `event_interval` keeps by making the steps longer.
- **The latency of plugins is not a part of `Telemetry::latency_ms`**, which is that of the device. See
  `Telemetry::latencies_ms`.

**Read `docs/ROADMAP.md` before starting each milestone.** It defines the scope
and acceptance criteria.

Updates (`rustystudio-core/src/updater.rs`) come from the releases on GitHub. The UI (`updates.rs`) runs each step
on a thread of its own through the trait `UpdateService`, which the tests replace. Read `updater/install.rs`
before changing how an update is installed.

- **GitHub is asked once with every start**, unless the user has turned that off, and whenever the user wants it.
- **The redirect of `releases/latest` is asked first**, because the API limits requests per network. The API is the
  fallback, and has the details of a newer version. Without them, `Updater::usual_release` makes them from the tag.
- **Nothing is installed while the program runs.** A copy of it waits for its end. So `main.rs` has to keep the
  options `--install-update`, `--restart-after-update` and `--update-failed`.
- **The names of the installer and of `SHA256SUMS.txt` are how older versions find them**, and `usual_release` has them
  as well. Never change them in `build-msi.ps1` or `release.yml`. That happened once, with the new name of the program,
  and TrackRust 0.5.0 cannot update itself since then.
- **The repository is in `Cargo.toml`, `RELEASES` and `LATEST_RELEASE_API`.** A test fails if they differ.
- **Tests use neither the network nor the installer.**

Errors (`rustystudio-core/src/error.rs`): every module has its own type, and `RustyStudioError` wraps them
where they leave the program's modules, in `main` and in what the control thread reports. A failed
command becomes a message in the window. Nothing panics because of a file, a device or a command.

`src/measure.rs` measures the audio callback and looks for leaks, with the real control thread but a
silent device (`audio/meter.rs`). The results are in `docs/PERFORMANCE.md`.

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

`rustystudio-io/tests/audio_path_audit.rs` reads the source of these files and fails if there is anything
that can panic. Add new files of the audio path to it, and exceptions only with a reason.
`rt_safety.rs` aborts if the callback allocates or frees memory, in debug and release builds.

Known exception: cpal's ASIO host takes two brief locks of its own around every
callback, and a third one for the input. They are only contended while a stream is opened or closed. Our own code
takes none.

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
cargo test --workspace                    # includes the real-time safety test
cargo test --release -p rustystudio-io      # the same with optimizations
cargo test -p rustystudio-io -- --ignored   # needs an audio output device
cargo test -p rustystudio-core -- --ignored # runs every installed CLAP and VST3 plugin
cargo run                                 # WASAPI on Windows
cargo run -- --headless                   # latency measurement without a window
cargo run --features asio                 # ASIO, after scripts/setup-asio.ps1
cargo run --release -- --bench-callback   # see src/measure.rs
cargo run --release -- --soak 30          # 30 minutes
```

The `asio` feature is opt-in and must stay out of the default features. Never commit
anything under `third_party/`.

Releases: `CHANGELOG.md` needs a section for the version in `Cargo.toml`. Pushing a tag such as `v0.1.0`
makes `.github/workflows/release.yml` build the packages (`scripts/build-msi.ps1`,
`scripts/package-macos.sh`) and publish them. Started by hand, it only builds them. The macOS jobs of
both workflows are disabled until GitHub has runners for them; comments there tell how to enable them.

Dependencies are pinned to exact versions in `[workspace.dependencies]` in the
root `Cargo.toml`; member crates reference them with `<name>.workspace = true`.
