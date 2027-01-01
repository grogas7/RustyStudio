//! Two measurements for developers, whose results are in `docs/PERFORMANCE.md`:
//!
//! - `--bench-callback [seconds] [plugin]` tells how long the audio callback takes for a small
//!   but complete project.
//! - `--soak [minutes] [plugin]` plays the same project while it is edited all the time, and tells
//!   whether the program needs more and more memory.
//!
//! Both go through the real control thread, with the same commands as the window. Only the device
//! is another one: it makes no sound and measures the callback, see [`CallbackMeter`].
//!
//! `plugin` is a plugin file, or a part of the name of the installed plugins to use. Without it, the
//! first ones are used that are found, and those in the CLAP format come first. If there is nothing
//! installed, a copy of `examples/test_vst3` with the extension `vst3` will do.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustystudio_core::arrangement::Arrangement;
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::edit::EditCommand;
use rustystudio_core::error::{AudioError, RustyStudioError};
use rustystudio_core::instrument::InstrumentKind;
use rustystudio_core::instrument::synth;
use rustystudio_core::message::{
    AudioCommand, AudioEvent, CommandSender, EventReceiver, Preferences, TelemetryReader,
    command_channel, event_channel, telemetry_channel,
};
use rustystudio_core::midi::MidiNote;
use rustystudio_core::mixer::StripId;
use rustystudio_core::plugin::{self, PluginDescriptor, PluginFormat};
use rustystudio_io::audio::{
    CallbackMeter, CallbackStats, MemoryUse, StartOptions, spawn_control_thread,
};

const TRACKS: usize = 8;
const BUSES: usize = 2;
/// The indices of the tracks. The last two are empty.
const AUDIO: [usize; 2] = [0, 1];
const MIDI: [usize; 2] = [2, 3];
const WITH_PLUGIN: [usize; 2] = [4, 5];

/// The length of all clips, which are repeated.
const BEATS: f64 = 16.0;
const BPM: f64 = 120.0;

/// How long the control thread may take for anything, such as loading a plugin.
const TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(2);
/// What happens in the first moments is not measured, such as the first use of all memory.
const WARM_UP: Duration = Duration::from_secs(2);
/// Between two steps of the soak, so that the callback runs a few dozen times with each.
const PAUSE: Duration = Duration::from_millis(100);
/// How often the memory is looked at.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// `--bench-callback`, with the arguments that follow it.
pub fn run_benchmark(args: &[String]) -> Result<(), RustyStudioError> {
    let (seconds, plugin) = arguments(args, 30.0);
    let duration = Duration::from_secs_f64(seconds);
    println!(
        "Each buffer of {} frames at {} Hz has {:.3} ms. This takes twice {seconds:.0} s.",
        CallbackMeter::FRAMES,
        CallbackMeter::SAMPLE_RATE,
        milliseconds(CallbackMeter::BUDGET),
    );
    let folder = Folder::new("bench")?;
    let mut rig = Rig::start(&folder, false)?;
    let plugins = rig.find_plugins(plugin.as_deref())?;
    rig.build_scene(&[])?;
    print_stats("without plugins", rig.measure(duration)?);
    if plugins.is_empty() {
        println!("No plugin was found.");
    } else {
        rig.load_plugins(&plugins)?;
        let names: Vec<_> = plugins.iter().map(describe).collect();
        let name = format!("with {}", names.join(" and "));
        print_stats(&name, rig.measure(duration)?);
    }
    rig.finish()
}

/// `--soak`, with the arguments that follow it.
pub fn run_soak(args: &[String]) -> Result<(), RustyStudioError> {
    let (minutes, plugin) = arguments(args, 30.0);
    let folder = Folder::new("soak")?;
    let mut rig = Rig::start(&folder, true)?;
    let plugins = rig.find_plugins(plugin.as_deref())?;
    let names: Vec<_> = plugins.iter().map(describe).collect();
    println!(
        "Plugins: {}",
        if names.is_empty() {
            "none found".into()
        } else {
            names.join(", ")
        }
    );
    rig.build_scene(&plugins)?;
    let duration = Duration::from_secs_f64(minutes * 60.0);
    let result = soak(&mut rig, &plugins, duration, |line| println!("{line}"))?;
    rig.finish()?;
    println!("{result}");
    Ok(())
}

/// The number and the name, or the default for the number.
fn arguments(args: &[String], default: f64) -> (f64, Option<String>) {
    let (number, name) = match args {
        [] => (None, None),
        [first, rest @ ..] => match first.parse::<f64>() {
            Ok(number) => (Some(number), rest.first().cloned()),
            Err(_) => (None, Some(first.clone())),
        },
    };
    let number = number.filter(|number| (0.01..=100_000.0).contains(number));
    (number.unwrap_or(default), name)
}

fn describe(plugin: &PluginDescriptor) -> String {
    format!("{} ({})", plugin.name, plugin.format.label())
}

fn milliseconds(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn print_stats(what: &str, stats: CallbackStats) {
    let time = |time: Duration| {
        let share = time.as_secs_f64() / CallbackMeter::BUDGET.as_secs_f64() * 100.0;
        format!("{:.3} ms ({share:.1} %)", milliseconds(time))
    };
    println!(
        "{what}: {} callbacks, average {}, 99.9 % within {}, max {}, {} too slow",
        stats.callbacks,
        time(stats.average),
        time(stats.usual_max),
        time(stats.max),
        stats.too_slow,
    );
}

/// A folder for temporary files, which goes with its value.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Result<Self, RustyStudioError> {
        let name = format!("rustystudio-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn recovery(&self) -> PathBuf {
        self.0.join("recovery")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // What is left in the folder for temporary files does no harm.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The program without its window.
struct Rig {
    commands: CommandSender,
    events: EventReceiver,
    /// Keeps the callback writing, and is read once in a while, as the window would.
    telemetry: TelemetryReader,
    control: JoinHandle<()>,
    meter: CallbackMeter,
    files: [PathBuf; 2],
    /// What the control thread has reported last.
    arrangement: Arrangement,
    scanned: Option<Vec<PluginDescriptor>>,
    /// The parameters of the plugin that was loaded last, with a value in the middle of the range.
    params: Vec<(u32, f64)>,
    /// All errors that nobody has asked for.
    errors: Vec<String>,
    fences: u32,
}

impl Rig {
    fn start(folder: &Folder, autosave: bool) -> Result<Self, RustyStudioError> {
        let files = ["one", "two"].map(|name| folder.0.join(name).with_extension("wav"));
        for (file, frequency) in files.iter().zip([110.0, 164.8]) {
            write_tone(file, frequency)?;
        }
        let meter = CallbackMeter::default();
        let options = StartOptions {
            preferences: Preferences {
                autosave,
                autosave_seconds: 1,
                ..Preferences::default()
            },
            recovery: Some(folder.recovery()),
            meter: Some(meter.clone()),
            ..StartOptions::default()
        };
        let (commands, command_receiver) = command_channel();
        let (event_sender, events) = event_channel();
        let (telemetry_writer, telemetry) = telemetry_channel();
        let control =
            spawn_control_thread(options, command_receiver, event_sender, telemetry_writer)?;
        let mut rig = Self {
            commands,
            events,
            telemetry,
            control,
            meter,
            files,
            arrangement: Arrangement::default(),
            scanned: None,
            params: Vec::new(),
            errors: Vec::new(),
            fences: 0,
        };
        rig.sync()?;
        Ok(rig)
    }

    fn finish(self) -> Result<(), RustyStudioError> {
        let _ = self.commands.send(AudioCommand::CloseProject);
        drop(self.commands);
        let result = self.control.join();
        result.map_err(|_| RustyStudioError::Stopped("the audio control thread"))?;
        match self.errors.first() {
            Some(error) => Err(RustyStudioError::Unexpected(format!(
                "{} errors, the first one: {error}",
                self.errors.len()
            ))),
            None => Ok(()),
        }
    }

    fn send(&self, commands: impl IntoIterator<Item = AudioCommand>) {
        for command in commands {
            // If the control thread has ended, `sync` notices.
            let _ = self.commands.send(command);
        }
    }

    fn edit(&self, commands: impl IntoIterator<Item = EditCommand>) {
        self.send(commands.into_iter().map(AudioCommand::Edit));
    }

    /// Waits until everything has been carried out that was sent so far.
    ///
    /// Commands have no answers. But the device never changes its buffer size, and the error for
    /// that contains the number. So a number that is always another one makes a good mark.
    fn sync(&mut self) -> Result<(), RustyStudioError> {
        self.fences += 1;
        let frames = 1_000_000 + self.fences;
        self.send([AudioCommand::SetBufferSize(frames)]);
        let mark = AudioError::BufferSizeNotSupported { frames }.to_string();
        self.wait(|event| matches!(event, AudioEvent::Error(text) if *text == mark))
    }

    /// Takes in what the control thread reports, up to a certain event.
    fn wait(&mut self, is_last: impl Fn(&AudioEvent) -> bool) -> Result<(), RustyStudioError> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let event = self.events.recv_deadline(deadline);
            let event = event.map_err(|_| RustyStudioError::Stopped("the audio control thread"))?;
            if is_last(&event) {
                return Ok(());
            }
            match event {
                AudioEvent::ArrangementChanged(arrangement) => self.arrangement = arrangement,
                AudioEvent::PluginsScanned { plugins, .. } => self.scanned = Some(plugins),
                AudioEvent::PluginLoaded { params, .. } => {
                    let middle = |min: f64, max: f64| min + (max - min) / 2.0;
                    let params = params.iter();
                    self.params = params.map(|p| (p.id, middle(p.min, p.max))).collect();
                }
                AudioEvent::Error(error) | AudioEvent::ProjectFailed(error) => {
                    self.errors.push(error);
                }
                AudioEvent::ProjectOpened { warnings } => self.errors.extend(warnings),
                _ => {}
            }
        }
    }

    /// Looks for plugins like the window does.
    fn installed_plugins(&mut self) -> Result<Vec<PluginDescriptor>, RustyStudioError> {
        self.send([AudioCommand::ScanPlugins]);
        let deadline = Instant::now() + TIMEOUT;
        while self.scanned.is_none() && Instant::now() < deadline {
            std::thread::sleep(POLL_INTERVAL);
            self.sync()?;
        }
        Ok(self.scanned.take().unwrap_or_default())
    }

    /// One plugin for each track that is to have one.
    fn find_plugins(
        &mut self,
        name: Option<&str>,
    ) -> Result<Vec<PluginDescriptor>, RustyStudioError> {
        let mut plugins = match name.map(Path::new).filter(|path| path.exists()) {
            Some(file) => plugin::scan_file(file).plugins,
            None => self.installed_plugins()?,
        };
        if let Some(name) = name.filter(|name| !Path::new(name).exists()) {
            let name = name.to_lowercase();
            plugins.retain(|plugin| plugin.name.to_lowercase().contains(&name));
        }
        plugins.sort_by_key(|plugin| (plugin.format != PluginFormat::Clap, plugin.name.clone()));
        let count = WITH_PLUGIN.len();
        Ok(plugins.iter().cycle().take(count).cloned().collect())
    }

    /// The ID of a track, or 0, which no track has.
    fn track(&self, index: usize) -> u64 {
        let track = self.arrangement.tracks.get(index);
        track.map_or(0, |track| track.id)
    }

    fn bus(&self, index: usize) -> u64 {
        self.arrangement.buses.get(index).map_or(0, |bus| bus.id)
    }

    /// The ID of the newest clip on a track, or 0.
    fn clip(&self, index: usize) -> u64 {
        let track_id = self.track(index);
        let clips = self.arrangement.all_clips();
        let ids = clips.filter(|clip| clip.track_id() == track_id);
        ids.map(|clip| clip.id()).max().unwrap_or(0)
    }

    /// Makes the project that is measured out of an empty one, and plays it: tracks with audio,
    /// with notes, with plugins (which get audio as well, or they would have nothing to do) and
    /// without anything, all of them with sends to two buses, and with automation.
    fn build_scene(&mut self, plugins: &[PluginDescriptor]) -> Result<(), RustyStudioError> {
        let missing = TRACKS.saturating_sub(self.arrangement.tracks.len());
        self.send((0..missing).map(|_| AudioCommand::AddTrack));
        self.send((0..BUSES).map(|number| AudioCommand::AddBus {
            name: format!("Bus {}", number + 1),
        }));
        self.sync()?;
        for index in 0..WITH_PLUGIN[1] + 1 {
            let track_id = self.track(index);
            self.send((0..BUSES).flat_map(|bus| {
                let bus_id = self.bus(bus);
                [
                    AudioCommand::AddSend { track_id, bus_id },
                    AudioCommand::SetSend {
                        track_id,
                        bus_id,
                        level_db: -12.0,
                        enabled: true,
                    },
                ]
            }));
        }
        for (index, file) in AUDIO
            .iter()
            .chain(&WITH_PLUGIN)
            .zip(self.files.iter().cycle())
        {
            self.send([AudioCommand::ImportClip {
                track_id: self.track(*index),
                path: file.clone(),
                start_beat: 0.0,
            }]);
        }
        for index in MIDI {
            let track_id = self.track(index);
            self.send([
                AudioCommand::SetTrackInstrument {
                    track_id,
                    instrument: Some(InstrumentKind::Synth),
                },
                AudioCommand::SetInstrumentParam {
                    track_id,
                    param_id: synth::WAVEFORM,
                    value: 1.0,
                },
                AudioCommand::SetInstrumentParam {
                    track_id,
                    param_id: synth::RELEASE,
                    value: 0.6,
                },
                AudioCommand::SetInstrumentParam {
                    track_id,
                    param_id: synth::RESONANCE,
                    value: 0.4,
                },
            ]);
            self.edit([EditCommand::AddMidiClip {
                track_id,
                start_beat: 0.0,
                length_beats: BEATS,
                name: "Chords".into(),
            }]);
        }
        self.sync()?;
        for index in MIDI {
            let clip_id = self.clip(index);
            self.edit([EditCommand::Batch {
                commands: chords()
                    .map(|note| EditCommand::AddNote { clip_id, note })
                    .collect(),
            }]);
            self.edit([EditCommand::Batch {
                commands: curves(self.track(index), self.track(AUDIO[0])),
            }]);
        }
        self.send([
            AudioCommand::SetMasterGain(1.5),
            AudioCommand::SetLimiter(true),
            AudioCommand::SelectPlugin {
                place: StripId::Track(self.track(WITH_PLUGIN[0])).into(),
            },
            AudioCommand::SetLoop(true),
            AudioCommand::Play,
        ]);
        self.load_plugins(plugins)
    }

    fn load_plugins(&mut self, plugins: &[PluginDescriptor]) -> Result<(), RustyStudioError> {
        for (index, plugin) in WITH_PLUGIN.iter().zip(plugins) {
            self.send([AudioCommand::AddEffect {
                strip: StripId::Track(self.track(*index)),
                plugin: plugin.clone(),
            }]);
        }
        self.sync()
    }

    fn measure(&mut self, duration: Duration) -> Result<CallbackStats, RustyStudioError> {
        std::thread::sleep(WARM_UP.min(duration));
        self.meter.reset();
        std::thread::sleep(duration);
        let stats = self.meter.stats();
        self.sync()?;
        let telemetry = self.telemetry.read();
        if !telemetry.playing || telemetry.peak == 0.0 {
            let what = "the project does not play".to_owned();
            return Err(RustyStudioError::Unexpected(what));
        }
        Ok(stats)
    }
}

/// Sixteen seconds of voices: a chord of four notes on every beat, whose ends overlap.
fn chords() -> impl Iterator<Item = MidiNote> {
    let beats = (0..BEATS as u8).map(|beat| (beat, 45 + (beat / 4 % 3) * 5));
    beats.flat_map(|(beat, root)| {
        [0, 7, 12, 16].map(|interval| MidiNote {
            pitch: root + interval,
            velocity: 90,
            start_beat: f64::from(beat),
            length_beats: 0.9,
            channel: 0,
        })
    })
}

/// Automation of the cutoff of a synthesizer and of the gain of a track, up and down on every bar.
fn curves(synth_track: u64, gain_track: u64) -> Vec<EditCommand> {
    let cutoff = AutomationTarget::InstrumentParam {
        track_id: synth_track,
        param_id: synth::CUTOFF,
    };
    let targets = [
        (cutoff, 300.0, 6000.0),
        (AutomationTarget::TrackGain(gain_track), -12.0, 0.0),
    ];
    let points = targets.into_iter().flat_map(|(target, low, high)| {
        (0..=8).map(move |number| EditCommand::AddAutomationPoint {
            target,
            beat: f64::from(number) * 2.0,
            value: if number % 2 == 0 { low } else { high },
        })
    });
    points.collect()
}

/// A stereo file that is as long as the project, at the rate of the device.
fn write_tone(path: &Path, frequency: f64) -> Result<(), RustyStudioError> {
    let error = |error| match error {
        hound::Error::IoError(error) => RustyStudioError::System(error),
        error => RustyStudioError::Unexpected(error.to_string()),
    };
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: CallbackMeter::SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let rate = f64::from(spec.sample_rate);
    let mut writer = hound::WavWriter::create(path, spec).map_err(error)?;
    for frame in 0..(BEATS * 60.0 / BPM * rate) as u32 {
        let phase = f64::from(frame) / rate * frequency * std::f64::consts::TAU;
        for sample in [phase.sin(), (phase * 1.5).sin()] {
            let sample = (sample * 0.3 * f64::from(i16::MAX)) as i16;
            writer.write_sample(sample).map_err(error)?;
        }
    }
    writer.finalize().map_err(error)
}

/// What a soak has found out.
struct Soaked {
    cycles: u64,
    stats: CallbackStats,
    /// The resident and the private memory over time, in MiB.
    memory: Vec<(f64, [f64; 2])>,
    autosaves: u64,
}

impl Soaked {
    /// The averages of the first tenth after the warm-up, and of the last one, and the growth per
    /// hour of the line that fits best to everything after the warm-up.
    ///
    /// The warm-up is the first tenth. In that time the history fills up, for example.
    fn growth(&self, column: usize) -> (f64, f64, f64) {
        let tenth = (self.memory.len() / 10).max(1);
        let values: Vec<(f64, f64)> = self
            .memory
            .iter()
            .skip(tenth)
            .filter_map(|(hours, memory)| Some((*hours, *memory.get(column)?)))
            .collect();
        let average = |values: &mut dyn Iterator<Item = f64>| {
            let (count, sum) = values.fold((0.0, 0.0), |(count, sum), v| (count + 1.0, sum + v));
            if count == 0.0 { 0.0 } else { sum / count }
        };
        let first = average(&mut values.iter().take(tenth).map(|(_, value)| *value));
        let last = average(&mut values.iter().rev().take(tenth).map(|(_, value)| *value));
        let middle = average(&mut values.iter().map(|(hours, _)| *hours));
        let mean = average(&mut values.iter().map(|(_, value)| *value));
        let along = values
            .iter()
            .map(|(hours, value)| (hours - middle) * (value - mean));
        let across = values.iter().map(|(hours, _)| (hours - middle).powi(2));
        let across: f64 = across.sum();
        let slope = if across == 0.0 {
            0.0
        } else {
            along.sum::<f64>() / across
        };
        (first, last, slope)
    }
}

impl std::fmt::Display for Soaked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (column, name) in ["Resident", "Private"].iter().enumerate() {
            let (first, last, slope) = self.growth(column);
            writeln!(
                f,
                "{name} memory: {first:.1} MiB after the warm-up, {last:.1} MiB at the end \
                 ({:+.1} MiB, trend {slope:+.1} MiB per hour)",
                last - first
            )?;
        }
        write!(
            f,
            "{} rounds, autosaved copies seen {} times, {} callbacks: average {:.3} ms, \
             99.9 % within {:.3} ms, max {:.3} ms, {} too slow",
            self.cycles,
            self.autosaves,
            self.stats.callbacks,
            milliseconds(self.stats.average),
            milliseconds(self.stats.usual_max),
            milliseconds(self.stats.max),
            self.stats.too_slow,
        )
    }
}

/// Works on the project until the time is over. Everything that one round changes is as before at
/// its end, so that whatever grows is a leak.
fn soak(
    rig: &mut Rig,
    plugins: &[PluginDescriptor],
    duration: Duration,
    mut print: impl FnMut(String),
) -> Result<Soaked, RustyStudioError> {
    const MIB: f64 = 1024.0 * 1024.0;
    let project = rig.files[0].with_file_name("soak.trackrust");
    let recovery = project.with_file_name("recovery");
    let start = Instant::now();
    let mut next_sample = start;
    let mut next_line = start;
    let mut result = Soaked {
        cycles: 0,
        stats: CallbackStats::default(),
        memory: Vec::new(),
        autosaves: 0,
    };
    rig.meter.reset();
    while start.elapsed() < duration {
        for step in STEPS {
            step(rig, result.cycles, plugins, &project)?;
            rig.sync()?;
            // The window reads it as well.
            rig.telemetry.read();
            std::thread::sleep(PAUSE);
            if Instant::now() < next_sample {
                continue;
            }
            next_sample += SAMPLE_INTERVAL;
            let Some(memory) = MemoryUse::now() else {
                continue;
            };
            let resident = memory.resident as f64 / MIB;
            let private = memory.private.map_or(resident, |bytes| bytes as f64 / MIB);
            let hours = start.elapsed().as_secs_f64() / 3600.0;
            result.memory.push((hours, [resident, private]));
            let files = fs::read_dir(&recovery).into_iter().flatten().count();
            result.autosaves += u64::from(files > 0);
            if Instant::now() >= next_line {
                next_line += Duration::from_secs(60);
                print(format!(
                    "{:5.1} min: resident {resident:.1} MiB, private {private:.1} MiB, \
                     {} rounds, {} errors",
                    hours * 60.0,
                    result.cycles,
                    rig.errors.len(),
                ));
            }
        }
        result.cycles += 1;
    }
    result.stats = rig.meter.stats();
    Ok(result)
}

/// A part of a round, which gets the number of the round, the plugins and the project file.
type Step = fn(&mut Rig, u64, &[PluginDescriptor], &Path) -> Result<(), RustyStudioError>;

const STEPS: [Step; 14] = [
    // Clips.
    |rig, round, _, _| {
        let clip_id = rig.clip(AUDIO[0]);
        let other = rig.clip(MIDI[0]);
        rig.edit([
            EditCommand::MoveClip {
                clip_id,
                track_id: rig.track(AUDIO[1]),
                start_beat: (round % 8) as f64,
            },
            EditCommand::SplitClip {
                clip_id: other,
                at_beat: 6.5,
            },
            EditCommand::TrimClipRight {
                clip_id: other,
                new_length_beats: 3.0,
            },
            EditCommand::DuplicateClips {
                ids: vec![clip_id, other],
            },
        ]);
        rig.send([AudioCommand::Undo, AudioCommand::Redo]);
        rig.sync()?;
        std::thread::sleep(PAUSE);
        rig.send((0..4).map(|_| AudioCommand::Undo));
        Ok(())
    },
    // Notes.
    |rig, round, _, _| {
        let clip_id = rig.clip(MIDI[1]);
        let clips = &rig.arrangement.midi_clips;
        let clip = clips.iter().find(|clip| clip.id == clip_id);
        let note_index = clip.map_or(0, |clip| clip.notes.len());
        let note = MidiNote {
            pitch: 80,
            velocity: 100,
            start_beat: (round % 16) as f64 * 0.5,
            length_beats: 0.5,
            channel: 0,
        };
        rig.edit([
            EditCommand::AddNote { clip_id, note },
            EditCommand::MoveNote {
                clip_id,
                note_index,
                start_beat: 2.25,
                pitch: 82,
            },
            EditCommand::ResizeNote {
                clip_id,
                note_index,
                length_beats: 2.0,
            },
            EditCommand::SetNotesVelocity {
                clip_id,
                note_indices: vec![0, note_index],
                velocity: 90,
            },
            EditCommand::DeleteNotes {
                clip_id,
                note_indices: vec![note_index],
            },
        ]);
        Ok(())
    },
    // Automation and tempo.
    |rig, _, _, _| {
        let target = AutomationTarget::MasterGain;
        let add = |beat, value| EditCommand::AddAutomationPoint {
            target,
            beat,
            value,
        };
        rig.edit([
            add(0.0, 0.0),
            add(3.3, -6.0),
            EditCommand::SetBpm { bpm: BPM + 7.0 },
            EditCommand::SetLoopRange {
                start: 2.0,
                end: 6.0,
            },
        ]);
        rig.sync()?;
        std::thread::sleep(PAUSE);
        rig.edit([
            EditCommand::SetBpm { bpm: BPM },
            EditCommand::ClearLoopRange,
            EditCommand::ClearAutomationLane { target },
        ]);
        Ok(())
    },
    // Settings of tracks, of the synthesizer and of a plugin.
    |rig, round, _, _| {
        let track_id = rig.track(MIDI[0]);
        let share = (round % 10) as f32 / 10.0;
        let plugin = StripId::Track(rig.track(WITH_PLUGIN[0]));
        rig.send([
            AudioCommand::SetTrackGain {
                track_id,
                gain: 0.5 + share / 2.0,
            },
            AudioCommand::SetTrackPan {
                track_id,
                pan: share - 0.5,
            },
            AudioCommand::SetInstrumentParam {
                track_id,
                param_id: synth::RESONANCE,
                value: f64::from(share),
            },
            AudioCommand::SetInstrumentParam {
                track_id: rig.track(MIDI[1]),
                param_id: synth::WAVEFORM,
                value: (round % 4) as f64,
            },
            AudioCommand::SetMasterGain(1.0 + share),
        ]);
        let params = rig.params.iter().take(4);
        rig.send(
            params.map(|(param_id, value)| AudioCommand::SetPluginParam {
                place: plugin.into(),
                param_id: *param_id,
                value: *value,
            }),
        );
        Ok(())
    },
    // Mute and solo.
    |rig, _, _, _| {
        let mute = |track_id, mute| AudioCommand::SetTrackMute { track_id, mute };
        let solo = |track_id, solo| AudioCommand::SetTrackSolo { track_id, solo };
        let (one, other) = (rig.track(AUDIO[0]), rig.track(MIDI[1]));
        rig.send([mute(one, true), solo(other, true)]);
        rig.sync()?;
        std::thread::sleep(PAUSE);
        rig.send([mute(one, false), solo(other, false)]);
        Ok(())
    },
    // Another synthesizer. The automation goes with the old one, and is put back.
    |rig, _, _, _| {
        let track_id = rig.track(MIDI[0]);
        let is_lost = |target| matches!(target, AutomationTarget::InstrumentParam { track_id: id, .. } if id == track_id);
        let lanes = rig.arrangement.automation.iter();
        let lost: Vec<_> = lanes.filter(|lane| is_lost(lane.target)).cloned().collect();
        for instrument in [None, Some(InstrumentKind::Synth)] {
            rig.send([AudioCommand::SetTrackInstrument {
                track_id,
                instrument,
            }]);
            rig.sync()?;
            std::thread::sleep(PAUSE);
        }
        rig.edit(
            lost.into_iter()
                .map(|lane| EditCommand::PutAutomationLane { lane }),
        );
        Ok(())
    },
    // A bus that comes and goes, with a plugin.
    |rig, _, plugins, _| {
        let track_id = rig.track(AUDIO[1]);
        rig.send([AudioCommand::AddBus {
            name: "Extra".into(),
        }]);
        rig.sync()?;
        let bus_id = rig.bus(BUSES);
        rig.send([AudioCommand::AddSend { track_id, bus_id }]);
        rig.send(plugins.first().map(|plugin| AudioCommand::AddEffect {
            strip: StripId::Bus(bus_id),
            plugin: plugin.clone(),
        }));
        rig.sync()?;
        std::thread::sleep(PAUSE);
        rig.send([
            AudioCommand::RemoveSend { track_id, bus_id },
            AudioCommand::RemoveBus { bus_id },
        ]);
        Ok(())
    },
    // A track that comes and goes. Its plugin stays loaded as long as it can be restored.
    |rig, _, plugins, _| {
        rig.send([AudioCommand::AddTrack]);
        rig.sync()?;
        let track_id = rig.track(TRACKS);
        rig.send(plugins.last().map(|plugin| AudioCommand::AddEffect {
            strip: StripId::Track(track_id),
            plugin: plugin.clone(),
        }));
        rig.edit([EditCommand::RemoveTrack { track_id }]);
        rig.send([AudioCommand::Undo, AudioCommand::Redo]);
        rig.sync()?;
        std::thread::sleep(PAUSE);
        // Otherwise there would be one more plugin after each round, up to the end of the history.
        rig.send([AudioCommand::Undo]);
        rig.send([AudioCommand::RemoveEffect {
            place: StripId::Track(track_id).into(),
        }]);
        rig.edit([EditCommand::RemoveTrack { track_id }]);
        Ok(())
    },
    // An imported file.
    |rig, _, _, _| {
        rig.send([AudioCommand::ImportClip {
            track_id: rig.track(TRACKS - 1),
            path: rig.files[1].clone(),
            start_beat: 4.0,
        }]);
        rig.sync()?;
        std::thread::sleep(PAUSE);
        rig.edit([EditCommand::DeleteClips {
            ids: vec![rig.clip(TRACKS - 1)],
        }]);
        Ok(())
    },
    // Plugins that are unloaded and loaded again.
    |rig, _, plugins, _| {
        for index in WITH_PLUGIN {
            let track_id = rig.track(index);
            rig.send([AudioCommand::RemoveEffect {
                place: StripId::Track(track_id).into(),
            }]);
        }
        rig.sync()?;
        std::thread::sleep(PAUSE);
        rig.load_plugins(plugins)
    },
    // Transport.
    |rig, round, _, _| {
        rig.send([
            AudioCommand::Seek(round % 7 * 48_000),
            AudioCommand::SelectPlugin {
                place: StripId::Track(rig.track((round % 8) as usize)).into(),
            },
            AudioCommand::Pause,
            AudioCommand::Play,
            AudioCommand::Stop,
            AudioCommand::Play,
        ]);
        Ok(())
    },
    // A recording without any notes.
    |rig, _, _, _| {
        let track_id = rig.track(MIDI[0]);
        let arm = |armed| AudioCommand::SetTrackArmed { track_id, armed };
        rig.send([arm(true), AudioCommand::StartRecord]);
        rig.sync()?;
        std::thread::sleep(PAUSE);
        rig.send([AudioCommand::StopRecord, arm(false)]);
        Ok(())
    },
    // The project is saved, and opened again once in a while.
    |rig, round, _, project| {
        let path = project.to_owned();
        rig.send([AudioCommand::SaveProject { path: path.clone() }]);
        if round % 5 == 4 {
            rig.send([
                AudioCommand::OpenProject { path },
                AudioCommand::SetLoop(true),
                AudioCommand::Play,
            ]);
        }
        Ok(())
    },
    // It is made from scratch even less often.
    |rig, round, plugins, _| {
        if round % 20 == 19 {
            rig.send([AudioCommand::NewProject]);
            rig.sync()?;
            rig.build_scene(plugins)?;
        }
        Ok(())
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_optional() {
        let arguments = |args: &[&str]| {
            let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
            arguments(&args, 30.0)
        };
        assert_eq!(arguments(&[]), (30.0, None));
        assert_eq!(arguments(&["0.5"]), (0.5, None));
        assert_eq!(arguments(&["Air"]), (30.0, Some("Air".into())));
        assert_eq!(arguments(&["2", "Air"]), (2.0, Some("Air".into())));
        assert_eq!(arguments(&["-1"]), (30.0, None));
        assert_eq!(arguments(&["NaN"]), (30.0, None));
    }

    /// All steps work, several times in a row and also with a project that was opened. Without
    /// plugins, because it is not known what is installed.
    #[test]
    fn a_short_soak_works() {
        let folder = Folder::new("soak-test").unwrap();
        let mut rig = Rig::start(&folder, true).unwrap();
        rig.build_scene(&[]).unwrap();
        let before = rig.arrangement.clone();
        for round in [0, 4, 19] {
            for step in STEPS {
                let project = folder.0.join("soak.trackrust");
                step(&mut rig, round, &[], &project).unwrap();
                rig.sync().unwrap();
                assert_eq!(rig.errors, Vec::<String>::new());
            }
            let after = &rig.arrangement;
            assert_eq!(after.tracks.len(), before.tracks.len());
            assert_eq!(after.buses.len(), before.buses.len());
            assert_eq!(after.all_clips().count(), before.all_clips().count());
            assert_eq!(after.automation.len(), before.automation.len());
            assert_eq!(after.bpm, before.bpm);
            let notes = |arrangement: &Arrangement| -> Vec<usize> {
                let clips = arrangement.midi_clips.iter();
                clips.map(|clip| clip.notes.len()).collect()
            };
            assert_eq!(notes(after), notes(&before));
        }
        let stats = rig.measure(Duration::from_millis(100)).unwrap();
        assert!(stats.callbacks > 5, "{stats:?}");
        rig.finish().unwrap();
    }

    #[test]
    fn growth_ignores_the_warm_up() {
        let memory = |value: fn(f64) -> f64| Soaked {
            cycles: 1,
            stats: CallbackStats::default(),
            memory: (0..100)
                .map(|minute| (f64::from(minute) / 60.0, [value(f64::from(minute)); 2]))
                .collect(),
            autosaves: 0,
        };
        let steady = memory(|minute| if minute < 10.0 { minute } else { 50.0 });
        assert_eq!(steady.growth(0), (50.0, 50.0, 0.0));
        let (first, last, slope) = memory(|minute| minute).growth(1);
        assert_eq!((first, last), (14.5, 94.5));
        assert!((slope - 60.0).abs() < 1e-6);
        let nothing = Soaked {
            memory: Vec::new(),
            ..steady
        };
        assert_eq!(nothing.growth(0), (0.0, 0.0, 0.0));
    }
}
