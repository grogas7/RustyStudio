RustyStudio — Roadmap

Target version: 0.1

License: GPLv3 or later

Foundation: Rust from scratch; independent of JUCE/Tracktion



Principles

Real-time safety comes first: No allocation, locking, I/O, or panics in the audio callback.



UI and engine are strictly separated: Communication happens only through lock-free channels (rtrb, triple\_buffer).



Every milestone is a vertical slice: It produces a working, testable output at the end and forms the basis for the next one.



Early validation: Risky parts (audio output, plugin hosting) are proven early; polish is left for the end.



Architectural Layers

Layer	Crate	Responsibility

Core	rustystudio-core	Audio graph, DSP, plugin hosting, session model

I/O	rustystudio-io	cpal (audio), midir/wmidi (MIDI), file read/write

UI	rustystudio-ui	egui/eframe-based shell, timeline, mixer

Binary	src/main.rs	Application entry point, wires the layers together

Milestones

M0 — Foundation and License

Depends on: none

Goal: A compiling workspace, an empty egui window, a clear license.

Scope:



Workspace layout (core, io, ui, main)



LICENSE (GPLv3), README.md, CLAUDE.md, docs/ROADMAP.md



Core dependencies and version pinning



Minimal main.rs that opens an empty window

Acceptance criteria: cargo build --workspace and cargo run succeed without errors; the window opens.



M1 — Audio Output and Latency Measurement

Depends on: M0

Goal: Play a WAV via cpal; log the reported latency.

Scope:



AudioBackend trait (start, stop, set\_buffer\_size, reported\_latency)



Platform backends: Windows ASIO, Linux JACK/PipeWire, macOS CoreAudio



PlaybackEngine — allocation-free playback inside the callback



Latency logging



Real-time safety test (no allocation/locking in the callback)

Acceptance criteria: The test tone plays; reported latency is under 10 ms.



M2 — Minimal UI Shell

Depends on: M1

Goal: Transport bar, device settings, single-track view; UI↔engine over lock-free channels.

Scope:



AudioCommand

&#x20;/ TelemetryEvent enums



UI→engine and engine→UI channels via rtrb



egui: transport bar (play/stop/loop/position), device settings, waveform



Commands flow from UI to engine; direct access is forbidden

Acceptance criteria: Playback can be started and stopped from the UI; buffer size changes are reflected in latency.



M3 — Plugin Hosting

Depends on: M2

Goal: Load a CLAP and VST3 plugin, process audio through it, change its parameters.

Scope:



CLAP host via clack-host



VST3 host built directly on the vst3 crate (bindings only)



Plugin scanning in a separate process (out-of-process) — this protects the scan step only; a loaded plugin still runs in-process, so a crash during playback still takes RustyStudio down



PluginSlot (add/remove/parameters)



Plugin process() runs in the audio callback; parameter updates arrive via lock-free channel



egui: plugin browser, parameter controls, editor window (if possible)

Acceptance criteria: A known CLAP/VST3 plugin loads, processes audio, and its parameters can be changed from the UI; latency stays within target.



M4 — Timeline and Editing

Depends on: M3

Goal: A working editing view and undo/redo.

Scope:



Arrangement model: Track, Clip, TimeSelection



egui timeline canvas: ruler, grid, waveform



Select, drag, trim, split (S), copy/paste



Undo/redo stack via an EditCommand enum (serializable with serde)



Auto-scroll during dragging

Acceptance criteria: Multiple clips can be imported and edited; undo/redo works.



M5 — Mixer, Routing, Automation, MIDI

Status: complete (M5a, M5b and M5c)

Depends on: M4

Goal: Multi-track mix, sends/returns, automation, MIDI recording and piano roll.

Scope:



MixerState: volume, pan, mute, solo; master and send/return buses



Audio graph: node/edge model, topological evaluation, allocation-free



AutomationLane / AutomationPoint; sampling in the audio thread



MIDI I/O via midir + wmidi; MidiClip recording



egui: piano roll (note editing), mixer panel (channel strips, VU meters)

Acceptance criteria: A multi-track mix can be built with automation and MIDI.

Note: M5 was done in three parts, all of them complete. M5a has the mixer panel, buses, sends and channel strips. M5b has parameter automation. M5c has MIDI input, MIDI clips, MIDI recording, the piano roll and a minimal built-in test synth.

Note: Automation is only read during playback in 0.1. Curves are drawn and edited by hand. Recording the movements of faders and knobs as automation (write, touch, latch) is out of scope.

Note: M5 covers MIDI recording and the piano roll. Audio input recording (input device selection, monitoring, latency compensation) is not in 0.1; it came with 0.2.0 as M9.



M6 — Project File and Session Management

Status: complete

Depends on: M5

Goal: Save/open projects, autosave, crash recovery.

Scope:



Project model (serde), .rustudio extension, ron format, version field



Logic for reading older versions



Autosave (backup every N seconds) and post-crash recovery prompt



File menu: New, Open, Save, Save As



Test verifying plugin states are saved with and loaded from the project

Acceptance criteria: A project saved and reopened after an app restart comes back in the same state.



M7 — Built-in Instruments (optional)

Status: complete. M7a: subtractive synth with parameters, instrument window, automation, saved settings. M7b1: WAV sampler. M7b2: hosting of CLAP and VST3 instrument plugins. See 0.3 below for the last two

Depends on: M5

Goal: Turn RustyStudio into a full production tool.

Scope:



Instrument trait (note\_on, note\_off, process)



Subtractive synth: oscillator, ADSR, low-pass filter



Sampler: load WAV, pitch-shift by MIDI note



Attach to tracks via InstrumentSlot



egui instrument parameter panel

Acceptance criteria: A MIDI clip can be played through a built-in instrument.



M8 — Polish, Stability, Packaging (0.1.0)

Status: complete for Windows; macOS packaging pending runner availability

Depends on: M6 (M7 optional)

Goal: Release-ready 0.1.0.

Scope:



RustyStudioError (Result-based; no panics in the audio thread)



Callback audit (tests/audio\_path\_audit.rs); zero-allocation verification in debug and release builds (assert\_no\_alloc); benchmark and soak (docs/PERFORMANCE.md)



GitHub Actions: Windows .msi, macOS .dmg/.zip



Release tagging, release notes, user guide, known issues

Acceptance criteria: Windows and macOS packages work; no allocation in the audio thread.

Note: 0.1.0 was released with the Windows installer only. macOS packaging pending runner availability: GitHub had no macOS runner for the release, so its job is disabled for now. The program has not been tried out on a real Mac.



0.1.1 — Plugin Workflow and Output Devices

Status: released on 2026-12-30 with the tag v0.1.1, see https://github.com/grogas7/RustyStudio/releases/tag/v0.1.1. Windows installer only; macOS packaging still pending runner availability.

Depends on: M8

Goal: Fixes and changes to the window after the first release.

Released:

- Plugin scan cache: the results of the scan are kept in plugins.ron. The first start scans by itself.

- Output device selector, for WASAPI and ASIO. The choice is saved.

- Record hints: the record button says what is missing for recording MIDI.

- Direct editor: a click on the name of a plugin opens the plugin's own window. The window "Plugin on Track" is gone.

- Plugins panel, with the parameters and the delay of all plugins in use.

- Horizontal gain slider for tracks in the timeline, in the shape of an arrow.

This settles some of the limitations below: the empty plugin tree and the disabled panel for plugins (M4c). The latency of plugins (M3a) is displayed now, but still not compensated (M5a).



0.2 — Audio Input and Recording

Status: released on 2026-12-30 with the tag v0.2.0, with M9a and M9b, see https://github.com/grogas7/RustyStudio/releases/tag/v0.2.0. Windows installer only; macOS packaging still pending runner availability.

M9a — Audio Input and Monitoring

Status: complete on 2026-12-30, part of 0.2.0

Depends on: M5, M6

Goal: Hear a microphone or an instrument through a track.

Acceptance criteria: the input can be heard through a track with a plugin; it goes on when the output is changed; no allocation in either callback.

Scope:

- Selection of the input device in Settings, next to the output device. The choice is saved.

- Input source of each track (none, audio or MIDI), and what arming a track means for each of them.

- Monitoring: the input goes through the plugin, gain, pan and sends of a track, like its clips.

- Meters for the input, in Settings and on each track that is armed for audio.

- A setting for the compensation of the input latency.

- Hints of the record button for tracks that are armed for audio.

Not in scope: recording audio, which is M9b. The panels for big input meters (F12) and for inputs remain disabled placeholders: the meters in Settings and on the tracks are enough for now.



M9b — Audio Recording

Status: complete on 2026-12-30, part of 0.2.0

Depends on: M9a

Goal: Record a microphone or an instrument while the arrangement plays.

Scope:

- The record button writes the audio input to a WAV file (mono, 32-bit float, the sample rate of the engine), which becomes a clip on every track that is armed for audio.

- A lock-free queue from the audio callback to a writer thread. If it is full, samples are dropped and counted.

- Audio and MIDI are recorded at the same time, and are a single step to undo.

- Compensation of the latency from Settings: as much is left out at the beginning of the file.

- Files go to the folder Recordings next to the project, or to the data folder of the program if it has never been saved. They are saved with the project like all clips.

- The time of the recording and the tracks that are recorded are visible, and hints say what is missing.

Acceptance criteria: a recording is in time with the entered latency (measured: 1.6 ms); undo removes all of its clips; no allocation in the audio callback.

Not in scope: punch-in, overdubbing, several takes, the inputs of ASIO drivers, compensation for drift, resampling.



0.3 — Instruments (M7b)

Status: released on 2026-12-31 with the tag v0.3.0, with M7b1 and M7b2, see https://github.com/grogas7/RustyStudio/releases/tag/v0.3.0. Windows installer only; macOS packaging still pending runner availability.

Depends on: M7a

M7b1 — Sampler

Status: complete on 2026-12-31, part of 0.3.0

Scope:

- A second built-in instrument, the Sampler. It plays one WAV file (mono or stereo) at the pitch of the note, with up to 16 notes at once.

- Parameters: gain, root note and release. They have sliders and automation, like those of the synth.

- Files with any sample rate are in tune: the speed is 2^((note - root note) / 12) × rate of the file / rate of the device.

- The path of the sample is saved with the project, relative to its folder if it is in there. If the file is missing, the sampler stays, silent, with a warning.

- Another sample, or another instrument, lets the old one fade out first. Everything else leaves the notes that sound alone.

Not in scope: loops, several samples or velocity layers, an envelope with attack and decay, start and end points.

M7b2 — Instrument Plugins

Status: complete on 2026-12-31, part of 0.3.0

Depends on: M3, M5, M6, M7b1

Goal: Play the notes of a track with a CLAP or VST3 instrument.

Scope:

- Instruments are told from effects by what they say about themselves (the feature "instrument" in CLAP, the category "Instrument" in VST3), or because they have no audio input but one for notes.

- A group for instruments in the browser, and all of them in the choice of the instrument of a track.

- Notes from clips reach the plugin at their sample, and those from a MIDI device with the next block. All notes end when playback stops, jumps or loops, when the clips of the track change, and when the instrument is replaced or removed. Changes of values do not end them.

- The plugin's own window, its parameters with sliders, and their automation.

- The state is saved with the project, next to those of effects. Parameters are found by their IDs.

Acceptance criteria: Dexed plays in both formats on WASAPI and ASIO; its preset, parameters and automation are the same after a restart; no allocation in the audio callback.

Not in scope: controllers and pitch bend, plugins with several outputs or channels, the tempo for plugins, isolation of plugins.



0.4 — Timeline and Recording Workflow

Status: released on 2026-12-31 with the tag v0.4.0, see https://github.com/grogas7/RustyStudio/releases/tag/v0.4.0. Windows installer only; macOS packaging still pending runner availability.

Depends on: 0.3

Goal: Get around in the timeline and start a recording with fewer clicks.

Scope:

- Dragging with the middle mouse button moves the timeline in both directions. The plain wheel scrolls through the tracks, or in time if all of them are in view.

- The height of each track can be changed by dragging its lower edge, from 30 to 300 points. It is saved with the project as an optional field, and is not a step to undo.

- One button to play and to pause in place. Another one stops and goes back to the start, or to that of the loop.

- Arming a track for audio turns monitoring on, and disarming it or choosing another input turns it off. The button for monitoring is gone, but its command remains, for other ways of monitoring later.

- The button to arm a track and the choice of its input are below its name. New tracks listen to audio. Tracks of older projects that have no input get audio, or MIDI with an instrument.

- Chains of up to 8 effects on each track and bus, in place of a single one: added from the browser, moved, bypassed and unloaded one by one. Each has its own window, state and automation.

- The windows of plugins stay in front of the program, any number at once, with a bar that lists them. The X on the chip of an effect closes its window.

Acceptance criteria: moving the view never selects, seeks or edits; heights and chains are the same after saving and opening; projects of version 1 open with one effect for each plugin; no allocation in the audio callback; MIDI is recorded as before.

Not in scope: other modes of monitoring, zooming in height, heights for buses and the master, parallel chains, compensation for the delay of effects.



0.5 — Updates (M10)

Status: released on 2026-12-31 with the tag v0.5.0, see https://github.com/grogas7/RustyStudio/releases/tag/v0.5.0. Windows only; macOS packaging still pending runner availability.

Depends on: 0.4

Goal: Get a new version without a browser.

Scope:

- When the program starts, it asks GitHub for the latest release, on a thread of its own and at most once in 24 hours. The time and the version of the last answer are in the settings. (Since 0.8.1, it asks with every start, because the limit of the API does not matter any more since 0.7.1.)

- A newer version is offered in a window: update now, skip this version, or later. It waits for the first seconds, the opening of a project, other questions and recordings.

- The installer is downloaded with its progress, can be cancelled, and is verified with SHA256SUMS.txt of the release.

- After a last question, which also offers to save the project, a copy of the program with the rights of an administrator waits for the end of the program and runs msiexec. A second copy without these rights starts the program again.

- Entries in the Help menu and in the settings.

Acceptance criteria: nothing on the network or the disk blocks the window or the audio; without an answer or the permission of Windows, the program goes on as before; a wrong checksum is never installed; all of it is tested without network and without installing.

Not in scope: updates on macOS and Linux, pre-releases, going back to an older version, signed installers, updates in the background without a question.

Update trial on 2026-12-31: on a computer with Windows 11, an installed 0.5.0 updated itself to a trial version 0.5.1 from a local test server. It downloaded and verified the installer, closed after the permission of Windows was given, was replaced, and the new version started by itself. 0.5.1 was only built for this trial and was never released.

Not tested yet: an update from one published version to the next, because 0.5.0 is the first one that can do it.



0.6 — RustyStudio

Status: released on 2027-01-01 with the tag v0.6.0 (commit fd65205), see https://github.com/grogas7/RustyStudio/releases/tag/v0.6.0. Windows only; macOS packaging still pending runner availability.

Depends on: 0.5

Goal: The program has a new name. Until 0.5.0, it was called TrackRust.

Nothing is migrated: projects (.trackrust), settings, autosaved copies and the list of plugins of TrackRust are not taken over. Its old folder stays on the disk, and RustyStudio starts with a new one.

Scope:

- The crates, the program (rustystudio.exe), the repository and everything that the user sees are called RustyStudio.

- Project files end with .rustudio. The format inside is the same.

- Settings, plugins, autosaved copies, recordings and updates are in a folder of the name RustyStudio.

- The installer has a new name and a new folder, but the same UpgradeCode, so it removes an installed TrackRust.

Acceptance criteria: everything works as in 0.5; the old name is only left where it is about the past; the installer replaces TrackRust 0.5.0.

Not in scope: migrating anything from TrackRust, see above. An update from TrackRust 0.5.0 by itself, because that looks for an installer with the old name.

0.6.1 followed on 2027-01-01 with the tag v0.6.1 (commit 3cf73f4): with ASIO, the input comes from the driver of the output, and the sample rate can be chosen.



0.7 — Welcome page and colour schemes (M11)

Status: released on 2027-01-01 with the tag v0.7.0 (commit bd6956e), see https://github.com/grogas7/RustyStudio/releases/tag/v0.7.0. Windows only; macOS packaging still pending runner availability.

Depends on: 0.6

Goal: Begin with one click, and make the window look as one likes.

Scope:

- The Welcome page has the recent projects, buttons for a new project, an existing one and the edit, and the settings of the audio device. These are the same panel as in the settings.

- It also has a choice between a dark window, a light one and the editor for the colours.

- The list of recent projects is in the settings as before. Files that are gone are marked and stay, until the user removes them. A thread looks for the files, because that can block for a long time.

- All colours are derived from a few values: hue, saturation, background, highlights, vividness and two accents. 16 colours for tracks follow from them as well, and can be changed one by one.

- An editor for a colour scheme of one's own, with the controls of Waveform, which changes the whole window at once. Four schemes come with the program.

- The scheme is in the settings and is applied before the first frame. It can be saved to a file and loaded again.

Acceptance criteria: nothing in the window has a colour of its own; text can be read with every position of the sliders; the default scheme looks as before; a scheme survives a restart and the way through a file; the settings of the audio device work the same in all places.

Not in scope: several schemes of one's own in the list, colours for single tracks or projects, other fonts, sharing schemes online.

0.7.1 followed on 2027-01-01 with the tag v0.7.1 (commit e18e165), see https://github.com/grogas7/RustyStudio/releases/tag/v0.7.1. It changes how the program looks for updates: it reads the version from the redirect of the page releases/latest, which has no limit for requests like the API of GitHub. The API is the fallback, and is asked for what is new in a newer version. The message about that limit is clearer.



0.8 — Recording automation, and undo for the mixer (M12)

Status: released on 2027-01-02 with the tag v0.8.0 (commit c86026e), see https://github.com/grogas7/RustyStudio/releases/tag/v0.8.0. Windows only; macOS packaging still pending runner availability.

Depends on: 0.7

Goal: Mix with the hands on the faders, and without fear of a wrong click.

Scope:

- Each automation lane has a mode. Off ignores the curve, and Read follows it. Touch records the control of the parameter while it is dragged, Latch from the first movement until playback stops, and Write all the time while playing.

- Another mode applies to parameters without a lane. If it is one of the last three, they get a lane when they are moved.

- That goes for everything that can be automated: gain and pan of tracks and buses, sends, the gain of the master, and the parameters of effects, built-in instruments and plugins that are instruments.

- The control thread takes the value every 20 ms at most, and writes a point only where a straight line would miss it. The rest of the curve stays as it was. A loop overwrites its last round.

- The snapshots for the audio thread leave out lanes that are being written, so it plays what the user has set. Nothing else has changed there.

- Undo covers the mixer as well: gain, pan, mute, solo and the input source of tracks, buses and sends with everything on them, and the gain and limiter of the master.

- The same goes for loading, unloading, moving and bypassing effects, for the choice of instruments and samples, and for all parameters that are changed in RustyStudio itself. Unloaded plugins stay loaded as long as undoing can bring them back, and come back as the same instance.

- One drag is one step to undo, together with the automation that it has recorded. A pass with Latch or Write is one step as well.

Acceptance criteria: each mode writes what it should and nothing else, also with a loop and when the playhead is moved; a recorded curve has few points and stays close to the movement; every new command is undone exactly; neither undoing nor recording ends a note or loads a plugin again; the audio thread still does not allocate, lock or panic.

Not in scope: recording from the own windows of plugins, automation of mute, solo and bypass, curves other than straight lines, compensation of the output latency while recording, and undo for arming and monitoring.



0.9 — Delay compensation and sample-accurate parameters (M13)

Status: released on 2027-01-02 with the tag v0.9.0 (commit c5c5326), see https://github.com/grogas7/RustyStudio/releases/tag/v0.9.0. Windows only; macOS packaging still pending runner availability.

Depends on: 0.8

Goal: Any plugin can be used anywhere, without tracks that drift apart or curves that sound like stairs.

It has two parts: plugin delay compensation (PDC) for tracks, sends and buses, and sample-accurate events for the parameters of plugins.

Scope:

- The control thread reads the latency of each plugin when it starts, and again when it reports a change. CLAP plugins are restarted for that, as their format demands. A command, with a button in the panel, does the same for plugins that say nothing.

- Every track, send and bus waits for the slowest path. The latency of a path is that of all plugins on it, and the compensation is the longest of these, but at most 250 ms. The math is in the documentation of mixer/compensation.rs.

- The sound that waits is in delay lines that move from one snapshot to the next, like the processors of plugins.

- When latencies change while playing, what is about to change fades out, and all delays change at the same moment, with a fade, once everything has got ready.

- Automation follows the sound where that is late: the mixer remembers where the playhead was.

- A bypassed effect keeps its delay.

- Plugins get the values of a curve every 32 samples, with the sample that each of them is for: as CLAP events, or as points of VST3 parameter queues. At most 128 per block and plugin. The synthesizer and the sampler follow curves within a block as well.

- The latency of each plugin, of its track or bus, and of everything is shown.

Acceptance criteria: an impulse on parallel paths with different latencies arrives in one sample; nothing clicks when a latency changes; a fader that moves does not interrupt what waits; a plugin gets the values of a known curve at the right samples; recordings have the same samples as before; the audio thread still does not allocate, lock or panic.

Not in scope: making up for the latency of plugins when recording or monitoring, a mode with less delay for monitoring, more than 250 ms, and checking what plugins say about themselves.



Also planned next

- The macOS package (scripts/package-macos.sh) and testing it on real hardware, as soon as GitHub has macOS runners available.

- Other items from the list below, as far as there is time for them.



Post-0.1

What else is planned, in no particular order. Each item becomes a milestone of its own, with its own scope and acceptance criteria.

- Recording automation from the own windows of plugins, as far as they tell what the user changes there.

- Linux packaging.

- Full plugin isolation (optional): running loaded plugins out-of-process, so that a crash does not take RustyStudio down.

- The placeholders in the window: step clips, folder tracks, a marker system, macros, and the panel for inputs.



Risk Register

Risk	Impact	Mitigation

clack maturity level	M3 may slip	Prove M3 as a vertical slice with one known plugin, then expand. For VST3, truce-rack was tried and dropped: it allocated in every audio block and never sent parameter changes to the audio processor

Audio graph complexity	M5 may bloat	Use a linear chain until M5; add routing in the mixer

egui timeline performance	Stutter in M4	Consider a wgpu-based custom draw layer as an option for thousands of clips

Platform differences (ASIO, CoreAudio)	M1/M8	Run CI on Windows + macOS from day one

Loaded plugin crashes	RustyStudio goes down with the plugin	Accepted for 0.1: full plugin isolation (running loaded plugins out-of-process) is not planned and would be a separate milestone if ever pursued

Architectural baggage from TrackNest	Misguided porting	Carry over DSP algorithms and test scenarios, not code

Known Limitations

Recorded milestone by milestone. docs/KNOWN\_ISSUES.md has the same for users, by topic.

As of M1, all in the opt-in ASIO backend:

- Locks in cpal: cpal's ASIO path takes two brief locks per audio callback, and a third one since the driver's input is used as well. RustyStudio's own callback code takes none.

- Driver reset requests: ASIO4ALL's reset requests are ignored. Changes made in the driver's control panel during playback may need a restart to take effect.

- 48 kHz WAV files: on the development machine ASIO4ALL is configured at 44.1 kHz and there is no resampling yet, so 48 kHz files cannot be imported while ASIO is in use. Since 0.6.1, the sample rate of the driver can be chosen instead, and a file given on the command line decides about it.

As of M3a, in plugin hosting:

- Plugin-added latency is not included in the displayed latency figure. (It is since 0.9.)

- Plugin crashes take RustyStudio down. Since M3b, out-of-process scanning prevents this during scans, but not for a loaded plugin.

As of M3b, in VST3 hosting and editor windows:

- VST3 hosting and editor windows are Windows-only; Linux and macOS builds are not yet tested.

- Loading some VST3 plugins (AmpliTube 5) blocks the UI for 3-5 seconds.

- Dragging an editor window by its title bar may block the UI until released (untested).

As of M4a, in arrangement and mixing:

- The audio device sample rate cannot be changed while clips are loaded; 48 kHz WAV import is blocked while ASIO runs at 44.1 kHz. Without clips, the sample rate of an ASIO driver can be chosen since 0.6.1.

As of M4b, in clip editing:

- Gain, pan, mute, solo and plugin changes are not undoable; arrangement edits are. (They are since 0.8.)

- Overlapping clips all play, but the newest clip visually hides those underneath.

- Copying clips also writes clip names to the Windows clipboard.

As of M4c, in the application shell, settings and master:

- The limiter is a safety peak limiter without lookahead, not a mastering-grade limiter.

- The plugin tree in the browser is empty until "Scan for plugins" is pressed, once per session.

- The time signature is read-only 4/4.

- Step clips, folder tracks, macros and the panels for inputs and plugins are disabled placeholders.

As of M5a, in the mixer:

- Every track and every bus has a single plugin slot. Several plugins in a row are not planned for 0.1. (There are chains since 0.4.)

- There can be at most 64 tracks, 16 buses, 4 sends per track and 64 sends in total.

- Changes to buses and sends are not undoable. Removing a bus also removes its plugin and all sends to it. A track that is restored by undo only gets its sends to buses that still exist. (Since 0.8, all of this can be undone.)

- All tracks and buses go to the master. Sends are always taken after the fader, and buses cannot send to other buses.

- There is no compensation for the latency of plugins, so a bus with such a plugin is heard later than the tracks that send to it. (There is since 0.9.)

As of M5b, in automation:

- Automation is read-only in 0.1: it can be drawn and played back. Recording fader movements (write, touch) is out of scope. (It came with 0.8.)

- There can be at most 128 automated parameters, with 1024 points each. Points are connected by straight lines only.

- Plugin parameter automation updates once per audio block. Fast moves of plugin parameters that do not smooth internally (e.g. Airwindows Dry/Wet, Input Level) are heard as small steps. Gain, pan, send and master automation are ramped per sample and smooth. Sub-block (sample-accurate) plugin parameter events are a possible future improvement, not planned for 0.1. (They came with 0.9. Plugins that only look at the last value of a block still have these steps.)

- Automation stays where it is when clips are moved, copied or deleted.

- Removing a plugin, bus or send also removes its automation, and that removal is not undoable. (It is since 0.8.)

As of M5c, in MIDI:

- The timing resolution of MIDI input and recording is one audio block. Notes in clips are played exactly to the sample.

- Notes and velocity only: controllers (CC), pitch bend and the sustain pedal are ignored.

- Quantization and loop or overdub recording are not supported. The loop is bypassed while recording, and moving the playhead or changing the tempo ends the recording.

- Structural edits during playback release the notes that sound, but only on the affected tracks: clips and notes that are added, removed, moved, trimmed or split, and instruments. A change of tempo affects every track with clips. Disarming a track released its notes as well until M9a; since then, only the keys that are down on the MIDI device are let go of. Parameter-only snapshot swaps preserve all voices: gain, pan, mute, solo, sends, buses, the master, plugin parameters and automation. Selecting a track does not touch the snapshot at all.

- A note that begins before the playhead is not heard when playback starts in the middle of it.

- Choosing an instrument and arming a track are not undoable, like all settings of a track. Undoing "Insert new MIDI clip" leaves the instrument on the track. (Since 0.8, only arming is not undoable, and the clip takes its instrument along.)

- Only the MIDI editor or the mixer can be open at a time.

- Recording was tested with simulated input only. There was no MIDI device or loopback port on the development machine, so opening a real device is untested.

- Step clips and folder tracks remain disabled placeholders.

What to Carry Over from TrackNest

DSP algorithms (filters, dynamics processors, time stretching)



Product requirements and UX decisions



Manual test checklists → inspiration for acceptance criteria



Known issues

&#x20;list → guidance on which bugs not to repeat



Working Method

Before moving to each milestone, we review its scope and acceptance criteria and I generate the Claude Code prompts based on the code state at that point. We don't move to the next milestone until the current one meets its acceptance criteria.

As of M6, in projects and settings:

- Plugins are found by their absolute path only. If one is missing, the project opens with an empty slot and a warning, and saving it like that loses the settings of the plugin and the automation of its parameters.

- Audio files are only referred to. Their paths are relative to the folder of the project if they are in it or below it, and absolute otherwise. A missing file cannot be replaced: its clips stay, silent and with a red outline, and play again once the file is back and the project is opened again.

- Undo does not clear the mark for unsaved changes, not even back to the state that was saved.

- A project does not force the sample rate of the device. As there is no resampling yet, clips with another rate than the device are silent, with a warning, until the project is opened again with a device that fits.

- Each plugin is silent for a few audio buffers while its state is saved, with a short fade. That can be heard during playback, also when autosaving.

- The state of a plugin is what the plugin itself saves. Without a state of its own, only the values of its parameters are saved. Changes in a plugin's own window count as unsaved changes, but others that a plugin makes by itself do not.

- Settings are for the whole application, not for each project.

- The autosave interval is 120 seconds by default and can be changed in Settings. All projects that were never saved share a single autosaved copy.

- There are no project templates, and no migration of older versions, because version 1 is the first one.

As of M7a, in instruments:

- The synth has one oscillator for each of its 16 voices: no unison, no sub-oscillator, and no control over the polyphony. Both sides are the same.

- The waveform is discrete, without a continuous morph. Automation between two waveforms goes through those in between, one after the other.

- The filter is a simple low-pass for each voice (12 dB per octave). It has no envelope of its own and does not follow the pitch.

- The parameters of instruments are not undoable, like the settings of tracks and plugins. Removing an instrument also removes its settings and its automation, and that removal is not undoable either. (Both are since 0.8.)

- There is no preset system yet.

As of M7b1, in the sampler:

- One sample for all notes, played once. There is no loop: a note that is longer than the sample is silent in the end.

- The pitch changes by playing faster or slower, with straight lines between the samples of the file. A sample is shorter the higher it is played, and far above the root note, there are wrong frequencies (aliasing).

- Files with more than two channels are averaged to one.

- The file is kept in memory as a whole, in stereo, which takes 23 MB per minute at 48 kHz. A sample is loaded on the control thread, so a very long file delays other commands.

- Loading and clearing a sample, the choice of the instrument and its parameters are not undoable. A missing file is only looked for again when the project is opened, or with "Load sample". (All of these are undoable since 0.8.)

- 0.2.0 and older versions cannot open projects with a sampler. They say that the project is damaged.

As of M7b2, in instrument plugins:

- Only notes and their velocity are sent, all on the first channel. Controllers, pitch bend and pressure are not.

- Notes from a MIDI device begin with the next block, like for all instruments. This was only tested with simulated input, because there was no MIDI port.

- Parameters change once per block, at its start, also with automation (see M5b). There are no ramps.

- Automation refers to a parameter by its place in the plugin's own order, and project files have its ID in addition. If an ID is gone, the parameter at the same place takes over, with a warning.

- The audio thread reports the values of the first 64 parameters of one plugin at a time, as for effects. The window of an instrument has all of its parameters, and gets the values from the plugin on the control thread instead.

- One mono or stereo output. Additional outputs of VST3 plugins are not heard. CLAP plugins with several outputs are skipped. An audio input gets silence.

- Plugins do not get the tempo or the position (the same for effects).

- At most 1024 notes and ends of notes per block and plugin. Further notes are left out, never their ends.

- While the state of a plugin is saved, it is silent for a few buffers. Notes that would begin then are not played.

- Without its plugin, a track has no instrument after the project is opened, as with effects. Saving it like that loses the state.

- Loaded plugins run in the process of RustyStudio. A crash takes it down.

As of M9a, in audio input:

- The input and the output are separate streams. With different devices, their clocks drift apart. Samples that are missing are replaced by silence, those that are too many are dropped, and both are counted. There is no resampling and no compensation for drift in 0.2. The same device for both is recommended.

- The input has to run at the sample rate of the output. Otherwise it is refused, with a message.

- With WASAPI, the input is a device of its own in shared mode. With ASIO, it is that of the driver that plays, with the same sample rate and buffer size (since 0.6.1). Both streams are opened and closed together.

- There is one input for all tracks, and all of its channels are averaged to a single one.

- The latency is only estimated: one buffer of the input and one of the output. The buffer that always waits between the two callbacks and what the devices add are not in it.

- One buffer of the input (about 10 ms) is always kept in reserve between the two callbacks. Without it, there are gaps in the sound. It adds about 10 ms to the latency of monitoring.

- Input source, arming and monitoring are not undoable, like all settings of a track. They are saved with the project. (Since 0.8, the source is undoable.)

- If the input is unplugged, it is turned off and has to be chosen again.

As of 0.4, in the timeline and in monitoring:

- A track that is armed for audio always plays the input, unless it is muted. Several armed tracks add up.

- Opening a project never turns monitoring on. A track that was armed for audio without it stays silent until it is armed again.

- Whether a track without an input is from an older project is decided by the version in the file (app_version): format_version 1 was there before and after inputs.

- Chains of effects took format_version 2, because older versions would have ignored all effects. They refuse to open such files.

- An effect has a slot that never changes while the program runs, so that automation, windows and the history find it wherever it is moved. Files number the slots in the order of the effects.

- A bypassed effect is still processed, so that it can save its state and answer to its parameters.

- With Follow on, the view returns to the playhead after it was moved during playback.

- Live monitoring was not heard with 0.4 on the development machine, because both microphones were muted there. The tests use a simulated device.

As of M9b, in audio recording:

- The automatic compensation is too small. On the development machine, with USB headphones and a wireless microphone, the latency was 98 ms, but the estimate is 20 ms: USB headsets and the shared mode of WASAPI can add 70 to 80 ms that are not in it. The value can be entered by hand. A better estimate could use the time stamps of the streams, or a measurement that the program does itself.

- No punch-in or overdubbing, no several takes, and no loop recording: the loop is bypassed.

- The tracks for audio are fixed when the recording begins, unlike those for MIDI. A recording begins with an audio block.

- Undo and deleting clips leave the WAV files on the disk. Nothing cleans them up.

- Recordings of a project that was never saved stay in the data folder of the program, with an absolute path. Files are not copied on Save As. A future "collect files" could do that.

- Recordings have the sample rate of the engine. With another device, their clips are silent by the same rule as for all clips.

- Recordings are kept in memory as a whole, like imported files.

- If the program crashes while recording, the file can be played up to the last second or so, but nothing refers to it.

- Choosing another output ends the recording. There are no autosaved copies while recording.

As of M11, in colours and on the Welcome page:

- The scheme is for the whole program, and so are the colours for tracks. Projects do not know them.

- There is one scheme of one's own in the settings. More of them have to be kept as files.

- Between 49 and 50, the background jumps from dark to light. With a medium grey, neither white nor black text has enough contrast on all surfaces.

- The title bar, the dialogs of the system and the windows of plugins do not follow the scheme, apart from dark or light in the title bar.

- Settings with one of the new schemes cannot be read by 0.6.1 and older versions.

As of M12, in recording automation and in undo:

- Arming and monitoring stay out of the history on purpose: undoing something else must not open a microphone or change what is recorded. Undoing the source of a track never turns monitoring on.

- Changes in the own window of a plugin are neither recorded nor undoable. VST3 plugins report them on the control thread, but CLAP plugins on the audio thread, which only tells that there was one.

- The time of a recorded value is that of the playhead, exact to a block. The latency of the output is not taken off.

- A lane still has at most 1024 points. If a pass does not fit, its tolerance is doubled until it does.

- Passes are divided by everything that changes the meaning of beats or parameters, such as the tempo, by edits of automation, and by saving.

- After undoing during playback, lanes in the mode Write wait for the next start, or for a movement of the control.

- At most 16 plugins stay loaded only for the history. Others are loaded again with their saved state, which depends on what the plugin saves.

- Undo still does not clear the mark for unsaved changes.

As of M13, in delay compensation and sub-block parameters:

- Recordings are placed as before. Whoever plays along to a mix that waits for plugins is late by the whole compensation, with audio, MIDI and automation. The compensation could be taken off when recording.

- Live monitoring waits like everything else. A mode that leaves out plugins with a latency while a track is armed would help.

- The change of a latency leaves the track or bus silent for as long as the compensation lasts, and a bus may be out of step with its tracks for that time afterwards.

- Gains, pans, sends and the master only know the value at the end of each block. Parameters of plugins are more exact than these now.

- On the development machine, Airwindows Consolidated (CLAP) makes use of the offsets: with a fade of 200 ms, the largest step in the sound is a quarter as large for Dry/Wet, and a twentieth for Output Level. AmpliTube 5 reports 7 samples of latency, and Guitar Rig 7 reports 16.
