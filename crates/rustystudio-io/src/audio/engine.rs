//! Plays an arrangement through an [`AudioBackend`].
//!
//! The engine lives on the control thread. While a stream is open it talks to the audio
//! callback only through rtrb queues, and the callback reports back through the
//! telemetry triple buffer.
//!
//! What to play comes as an [`ArrangementSnapshot`]. The [`mixer`](rustystudio_core::mixer)
//! module explains how snapshots are exchanged and why the audio thread never drops one.
//!
//! # Audio input
//!
//! The samples of the audio input come through a queue as well, see [`input`](super::input). The
//! callback takes as many as it needs for each block, whether any track wants to hear them or not, so
//! that the level is always known and nothing piles up. The end of the queue belongs to what the
//! callback borrows from the engine, so it survives when only the output is opened again. When there is
//! another input, the engine sends the new end to the callback, which sends the old one back. It is
//! dropped here, because that frees memory.
//!
//! # Recording audio
//!
//! While recording, everything that the callback takes from the audio input also goes into the queue to
//! the thread that writes the file, see [`recorder`](super::recorder). These are exactly the blocks that
//! the playhead moves on by, and silence takes the place of what is missing. So the samples of a
//! recording always fit to the beats at which it began and ended. If the output stumbles, neither goes
//! on.
//!
//! The recording begins with a block, like that of MIDI. What tracks do with the input does not matter:
//! it is recorded as it comes from the device.
//!
//! # Recording MIDI
//!
//! The callback takes what the MIDI input has sent since its last run, plays it, and passes it
//! on to the control thread while recording, together with the beat of the playhead at the
//! beginning of the buffer. So the timing of a recording is as exact as a buffer is long. The
//! control thread also learns from the same queue at which beats the recording began and ended.
//!
//! Everything that moves the playhead to another beat ends a recording: stopping, seeking, and
//! changes of tempo. The loop would do so as well, so it is ignored while recording.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use rustystudio_core::message::{
    BusLevels, DeviceInfo, MidiInputReceiver, Recorded, RecordingReceiver, RecordingSender,
    RtCommand, RtCommandReceiver, RtCommandSender, Telemetry, TelemetryWriter, TrackLevels,
    recording_channel, rt_command_channel,
};
use rustystudio_core::midi::MidiEvent;
use rustystudio_core::mixer::{ArrangementSnapshot, MAX_BLOCK_FRAMES, PluginPlace, Transport};
use rustystudio_core::plugin::PluginProcessor;

use super::recorder::{RecordReceiver, RecordSender, record_channel};
use super::{AudioBackend, AudioError, InputCallback, InputReceiver};

/// How long to wait for a closed stream to hand back what it was lent.
const RETURN_TIMEOUT: Duration = Duration::from_secs(2);

/// Only the latest snapshot matters, so there is no point in sending more than one ahead.
const NEW_SNAPSHOTS: usize = 1;

/// Room for the one that a new snapshot replaces, and for another one that is replaced when
/// the stream closes.
const RETIRED_SNAPSHOTS: usize = 2;

/// How much of the queue to the control thread is kept free of notes, so that there is always
/// room for the end of a recording.
const RESERVED_FOR_MARKS: usize = 16;

/// How long the level display of the audio input takes to fall from full scale to zero.
const LEVEL_FALL_SECONDS: f32 = 0.4;

type Snapshot = Arc<ArrangementSnapshot>;

/// Plays an arrangement at the device sample rate.
pub struct PlaybackEngine {
    device: Box<dyn AudioBackend>,
    state: Arc<State>,
    /// With the audio callback while a stream is open.
    loan: Option<Loan>,
    stream: Option<StreamLink>,
    /// Snapshots that are not in use any more. They wait here for the owner of the plugins
    /// that are in them.
    retired: Vec<Snapshot>,
    /// The next audio input, or that there is to be none any more, until the audio callback has room
    /// for it.
    next_input: Option<Option<InputReceiver>>,
    recorded: RecordingReceiver,
    /// What is recorded from the audio input. While that happens, somebody else has it.
    audio_recorded: Option<RecordReceiver>,
}

/// The engine's connection to the callback of an open stream.
struct StreamLink {
    commands: RtCommandSender,
    new_snapshots: rtrb::Producer<Snapshot>,
    retired_snapshots: rtrb::Consumer<Snapshot>,
    new_inputs: rtrb::Producer<Option<InputReceiver>>,
    retired_inputs: rtrb::Consumer<Option<InputReceiver>>,
    returned: mpsc::Receiver<Loan>,
}

/// What a stream's callback borrows from the engine and gives back when it ends.
struct Loan {
    telemetry: TelemetryWriter,
    snapshot: Snapshot,
    midi: MidiInputReceiver,
    /// What the audio input sends, if there is one.
    input: Option<InputReceiver>,
    /// Its level, for display.
    input_level: f32,
    recorded: RecordingSender,
    audio_recorded: RecordSender,
    /// The track or bus whose plugin is part of the telemetry. Not a part of the snapshot, so
    /// that choosing another one does not take a new one.
    selected: Option<PluginPlace>,
}

impl Loan {
    /// Applies a command to the state, and reports if a recording begins or ends with it.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    fn apply(&mut self, state: &State, command: RtCommand) {
        let before = state.playhead.get();
        let was_recording = state.recording.load(Ordering::Relaxed);
        state.apply(command);
        if command == RtCommand::Stop && state.looping.load(Ordering::Relaxed) {
            let start = self.snapshot.loop_start().unwrap_or(0);
            state.playhead.jump(start);
        }
        match (was_recording, state.recording.load(Ordering::Relaxed)) {
            (false, true) => {
                let beat = self.snapshot.beat_at(state.playhead.get());
                self.report(Recorded::Started { beat });
            }
            (true, false) => {
                let beat = self.snapshot.beat_at(before);
                self.report(Recorded::Stopped { beat });
            }
            _ => {}
        }
        match command {
            RtCommand::SelectPlugin(place) => self.selected = Some(place),
            RtCommand::ReleaseNotes => {
                if let Some(snapshot) = Arc::get_mut(&mut self.snapshot) {
                    snapshot.release_notes();
                }
            }
            _ => {}
        }
    }

    /// Plays what the MIDI input has sent, and passes it on while recording. To be called once
    /// before each buffer.
    fn receive_midi(&mut self, state: &State) {
        let transport = state.transport();
        let beat = self.snapshot.beat_at(transport.position);
        while let Some(event) = self.midi.receive() {
            if let Some(snapshot) = Arc::get_mut(&mut self.snapshot) {
                snapshot.play_live(transport, event);
            }
            if state.recording.load(Ordering::Relaxed) {
                self.record(beat, event);
            }
        }
    }

    fn record(&mut self, beat: f64, event: MidiEvent) {
        if self.recorded.slots() > RESERVED_FOR_MARKS {
            self.report(Recorded::Event { beat, event });
        } else {
            self.midi.count_dropped();
        }
    }

    /// Fills a block with what the audio input has sent, and measures it. Returns nothing if there is no
    /// input.
    fn receive_input<'a>(&mut self, block: &'a mut [f32], state: &State) -> &'a [f32] {
        let sample_rate = state.sample_rate.load(Ordering::Relaxed);
        let is_recording = state.recording_audio.load(Ordering::Relaxed);
        let Some(input) = &mut self.input else {
            self.input_level = 0.0;
            if is_recording {
                // It may have been unplugged.
                block.fill(0.0);
                self.audio_recorded.send(block);
            }
            return &[];
        };
        input.receive(block);
        if is_recording {
            self.audio_recorded.send(block);
        }
        let fall = block.len() as f32 / (LEVEL_FALL_SECONDS * sample_rate.max(1) as f32);
        let level = (self.input_level - fall).max(0.0);
        self.input_level = block.iter().fold(level, |peak, s| peak.max(s.abs()));
        block
    }

    fn telemetry(&mut self, state: &State, peak: f32) {
        let Some(snapshot) = Arc::get_mut(&mut self.snapshot) else {
            return;
        };
        let input = self.input.as_ref();
        self.telemetry.write(Telemetry {
            midi_events_dropped: self.midi.dropped(),
            input_active: input.is_some_and(InputReceiver::is_connected),
            input_peak: self.input_level,
            input_underruns: input.map_or(0, InputReceiver::underruns),
            input_dropped: input.map_or(0, InputReceiver::dropped),
            ..state.telemetry(peak, snapshot, self.selected)
        });
    }

    fn report(&mut self, recorded: Recorded) {
        if self.recorded.push(recorded).is_err() {
            self.midi.count_dropped();
        }
    }
}

/// The position of playback, together with how often it has been moved somewhere else. Both are a single
/// number, so nobody ever sees the one without the other.
#[derive(Default)]
struct Playhead(AtomicU64);

/// The rest counts. At 48 kHz, this is enough for centuries.
const POSITION_BITS: u32 = 48;

impl Playhead {
    const MAX: u64 = (1 << POSITION_BITS) - 1;

    fn get(&self) -> usize {
        self.read().0
    }

    /// The position, and a number that is another one after each jump. It begins again at some point.
    fn read(&self) -> (usize, u16) {
        let both = self.0.load(Ordering::Relaxed);
        let position = usize::try_from(both & Self::MAX).unwrap_or(usize::MAX);
        (position, (both >> POSITION_BITS) as u16)
    }

    /// Goes on by playing, which includes starting over with the loop.
    fn go_on(&self, position: usize) {
        let (_, jumps) = self.read();
        self.write(position, jumps);
    }

    /// Goes somewhere else.
    fn jump(&self, position: usize) {
        let (_, jumps) = self.read();
        self.write(position, jumps.wrapping_add(1));
    }

    /// Nobody else writes at the same time, see [`State`].
    fn write(&self, position: usize, jumps: u16) {
        let position = u64::try_from(position).unwrap_or(Self::MAX).min(Self::MAX);
        let both = position | u64::from(jumps) << POSITION_BITS;
        self.0.store(both, Ordering::Relaxed);
    }
}

/// Playback state that outlives individual streams. Only the audio callback changes
/// the playback fields while a stream is open, and only the engine does otherwise.
#[derive(Default)]
struct State {
    playhead: Playhead,
    looping: AtomicBool,
    playing: AtomicBool,
    recording: AtomicBool,
    /// Whether the recording includes the audio input.
    recording_audio: AtomicBool,
    recorded_samples: AtomicUsize,
    /// Whether a MIDI input is open, which only matters to the telemetry.
    midi_open: AtomicBool,
    /// The bits of an `f32`.
    latency_ms: AtomicU32,
    buffer_frames: AtomicU32,
    sample_rate: AtomicU32,
}

impl State {
    /// To be called through [`Loan::apply`], which does the rest.
    fn apply(&self, command: RtCommand) {
        match command {
            RtCommand::Play => self.playing.store(true, Ordering::Relaxed),
            RtCommand::Pause => {
                self.playing.store(false, Ordering::Relaxed);
                self.end_recording();
            }
            RtCommand::Stop => {
                self.playing.store(false, Ordering::Relaxed);
                self.end_recording();
                self.playhead.jump(0);
            }
            RtCommand::Record { audio } => {
                self.playing.store(true, Ordering::Relaxed);
                // One that runs already goes on as it is.
                if !self.recording.swap(true, Ordering::Relaxed) {
                    self.recording_audio.store(audio, Ordering::Relaxed);
                }
            }
            RtCommand::StopRecord => self.end_recording(),
            RtCommand::SetLoop(looping) => self.looping.store(looping, Ordering::Relaxed),
            RtCommand::Seek(sample) => {
                let sample = usize::try_from(sample).unwrap_or(usize::MAX);
                self.end_recording();
                self.playhead.jump(sample);
            }
            RtCommand::ReleaseNotes | RtCommand::SelectPlugin(_) => {}
        }
    }

    fn end_recording(&self) {
        self.recording.store(false, Ordering::Relaxed);
        self.recording_audio.store(false, Ordering::Relaxed);
        self.recorded_samples.store(0, Ordering::Relaxed);
    }

    /// Counts the frames of a block that was just rendered.
    fn count_recorded(&self, frames: usize) {
        if self.recording.load(Ordering::Relaxed) {
            self.recorded_samples.fetch_add(frames, Ordering::Relaxed);
        }
    }

    /// What to render. The loop is ignored while recording.
    fn transport(&self) -> Transport {
        let recording = self.recording.load(Ordering::Relaxed);
        Transport {
            position: self.playhead.get(),
            playing: self.playing.load(Ordering::Relaxed),
            looping: self.looping.load(Ordering::Relaxed) && !recording,
        }
    }

    /// All but what is about the inputs, see [`Loan::telemetry`].
    fn telemetry(
        &self,
        peak: f32,
        snapshot: &mut ArrangementSnapshot,
        selected: Option<PluginPlace>,
    ) -> Telemetry {
        let (bpm, track_count) = (snapshot.bpm(), snapshot.track_count());
        let bus_count = snapshot.bus_count();
        let levels = TrackLevels::new(snapshot.levels());
        let bus_levels = BusLevels::new(snapshot.bus_levels());
        let master = *snapshot.master();
        let latency = snapshot.latency();
        let samples = |latency: usize| u32::try_from(latency).unwrap_or(u32::MAX);
        let plugin = selected.and_then(|place| Some((place, snapshot.plugin(place)?)));
        Telemetry {
            position: self.playhead.get(),
            latency_ms: f32::from_bits(self.latency_ms.load(Ordering::Relaxed)),
            plugin_latency: samples(latency.total),
            longest_latency: samples(latency.longest),
            playing: self.playing.load(Ordering::Relaxed),
            looping: self.looping.load(Ordering::Relaxed),
            recording: self.recording.load(Ordering::Relaxed),
            recorded_samples: self.recorded_samples.load(Ordering::Relaxed),
            midi_input_active: self.midi_open.load(Ordering::Relaxed),
            buffer_frames: self.buffer_frames.load(Ordering::Relaxed),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            peak,
            bpm,
            track_count,
            bus_count,
            levels,
            bus_levels,
            master_levels: master.levels(),
            gain_reduction_db: master.gain_reduction_db(),
            plugin_place: plugin.map(|(place, _)| place),
            loaded_plugin: plugin.map(|(_, plugin)| plugin.name()),
            params: plugin
                .map(|(_, plugin)| plugin.params())
                .unwrap_or_default(),
            ..Telemetry::default()
        }
    }
}

impl PlaybackEngine {
    /// Creates a paused engine. The snapshot has to be for the device's sample rate, like
    /// all that follow. `midi` is what the MIDI input sends.
    pub fn new(
        device: Box<dyn AudioBackend>,
        snapshot: ArrangementSnapshot,
        telemetry: TelemetryWriter,
        midi: MidiInputReceiver,
    ) -> Self {
        let (recording, recorded) = recording_channel();
        let (audio_recording, audio_recorded) = record_channel();
        let mut engine = Self {
            device,
            state: Arc::default(),
            loan: Some(Loan {
                telemetry,
                snapshot: Arc::new(snapshot),
                midi,
                input: None,
                input_level: 0.0,
                recorded: recording,
                audio_recorded: audio_recording,
                selected: None,
            }),
            stream: None,
            retired: Vec::new(),
            next_input: None,
            recorded,
            audio_recorded: Some(audio_recorded),
        };
        engine.device_changed();
        engine
    }

    /// Opens the audio stream, which continues in the current playback state.
    pub fn start(&mut self) -> Result<(), AudioError> {
        if self.stream.is_some() {
            self.stop()?;
        }
        let mut loan = self.loan.take().ok_or_else(|| {
            AudioError::StreamError("the previous audio stream did not shut down".into())
        })?;
        // Forgets what was played while nobody could hear it. That may include the end of a note.
        while loan.midi.receive().is_some() {}
        if let Some(input) = &mut loan.input {
            input.clear();
        }
        loan.apply(&self.state, RtCommand::ReleaseNotes);
        let (commands, command_receiver) = rt_command_channel();
        let (new_snapshots, new_receiver) = rtrb::RingBuffer::new(NEW_SNAPSHOTS);
        let (retired_sender, retired_snapshots) = rtrb::RingBuffer::new(RETIRED_SNAPSHOTS);
        let (new_inputs, input_receiver) = rtrb::RingBuffer::new(1);
        let (retired_input_sender, retired_inputs) = rtrb::RingBuffer::new(1);
        let (return_to, returned) = mpsc::channel();
        let mut callback = EngineCallback {
            state: Arc::clone(&self.state),
            commands: command_receiver,
            new_snapshots: new_receiver,
            retired_snapshots: retired_sender,
            new_inputs: input_receiver,
            retired_inputs: retired_input_sender,
            loan: Some(loan),
            return_to,
            channels: usize::from(self.device.device_info().channels).max(1),
            input: vec![0.0; MAX_BLOCK_FRAMES],
            master: vec![0.0; MAX_BLOCK_FRAMES * 2],
        };

        let result = self
            .device
            .start(Box::new(move |out| callback.process(out)));
        self.stream = Some(StreamLink {
            commands,
            new_snapshots,
            retired_snapshots,
            new_inputs,
            retired_inputs,
            returned,
        });
        if result.is_err() {
            self.close_link();
        }
        self.device_changed();
        result
    }

    /// Closes the audio stream. The playback state is kept for the next one.
    pub fn stop(&mut self) -> Result<(), AudioError> {
        let result = self.device.stop();
        self.close_link();
        result
    }

    /// Forwards a command to the audio callback, which applies it at the start of its
    /// next run. Without an open stream it is applied directly.
    pub fn send(&mut self, command: RtCommand) -> Result<(), AudioError> {
        match &mut self.stream {
            Some(stream) => stream
                .commands
                .push(command)
                .map_err(|_| AudioError::StreamError("the audio thread is not responding".into())),
            None if matches!(command, RtCommand::Play | RtCommand::Record { .. }) => {
                Err(AudioError::StreamError("no audio stream is open".into()))
            }
            None => {
                self.apply(command);
                self.publish();
                Ok(())
            }
        }
    }

    /// Applies a command without a stream.
    fn apply(&mut self, command: RtCommand) {
        match &mut self.loan {
            Some(loan) => loan.apply(&self.state, command),
            None => self.state.apply(command),
        }
    }

    /// The next thing that the audio callback has reported about a recording.
    pub fn take_recorded(&mut self) -> Option<Recorded> {
        self.recorded.pop().ok()
    }

    /// The other end of the queue for recording audio. [`Recorder::start`](super::Recorder::start)
    /// takes it from here, and it has to come back afterwards.
    pub fn audio_recorded(&mut self) -> &mut Option<RecordReceiver> {
        &mut self.audio_recorded
    }

    /// Makes telemetry say whether a MIDI input is open.
    pub fn set_midi_open(&mut self, open: bool) {
        self.state.midi_open.store(open, Ordering::Relaxed);
        self.publish();
    }

    /// Plays what another audio input sends from now on, or `None`. The stream of the previous one should
    /// be closed already. Playback is not interrupted.
    ///
    /// Tests can keep the other end of the queue, and [inject](super::InputSender::inject) samples in
    /// place of a device.
    pub fn set_input(&mut self, input: Option<InputReceiver>) {
        self.next_input = Some(input);
        self.update_input();
    }

    /// Goes on with the exchange of the audio input. To be called regularly.
    pub fn update_input(&mut self) {
        if let Some(stream) = &mut self.stream {
            // Dropped here, and not on the audio thread.
            while stream.retired_inputs.pop().is_ok() {}
        }
        let Some(input) = self.next_input.take() else {
            return;
        };
        match (&mut self.stream, &mut self.loan) {
            (Some(stream), _) => {
                if let Err(rtrb::PushError::Full(input)) = stream.new_inputs.push(input) {
                    self.next_input = Some(input);
                }
            }
            (None, Some(loan)) => {
                loan.input = input;
                self.publish();
            }
            (None, None) => self.next_input = Some(input),
        }
    }

    /// Whether the audio callback has picked up the last snapshot, so that
    /// [`set_snapshot`](Self::set_snapshot) can be called.
    pub fn is_ready_for_snapshot(&mut self) -> bool {
        // The callback is gone, so nobody would pick it up.
        if matches!(&self.stream, Some(stream) if stream.new_snapshots.is_abandoned()) {
            self.close_link();
        }
        match &self.stream {
            Some(stream) => !stream.new_snapshots.is_full(),
            None => self.loan.is_some(),
        }
    }

    /// Replaces what is played, from the next audio callback on. The old snapshot becomes
    /// available from [`take_retired`](Self::take_retired) after that.
    pub fn set_snapshot(&mut self, snapshot: ArrangementSnapshot) {
        // Makes room for the snapshot that this one replaces.
        self.collect_retired();
        let snapshot = Arc::new(snapshot);
        match (&mut self.stream, &mut self.loan) {
            (Some(stream), _) => {
                if let Err(rtrb::PushError::Full(snapshot)) = stream.new_snapshots.push(snapshot) {
                    self.retired.push(snapshot);
                }
            }
            (None, Some(loan)) => {
                self.retired.push(swap(&mut loan.snapshot, snapshot));
                self.publish();
            }
            (None, None) => self.retired.push(snapshot),
        }
    }

    /// The snapshots that are not used any more. The caller has to close the plugins in them.
    pub fn take_retired(&mut self) -> Vec<Snapshot> {
        self.collect_retired();
        std::mem::take(&mut self.retired)
    }

    fn collect_retired(&mut self) {
        if let Some(stream) = &mut self.stream {
            while let Ok(snapshot) = stream.retired_snapshots.pop() {
                self.retired.push(snapshot);
            }
        }
    }

    /// Takes all plugins out of the current snapshot, with their instance numbers. Returns
    /// none while a stream is open, because the audio callback has them.
    pub fn take_plugins(&mut self) -> Vec<(u64, Box<PluginProcessor>)> {
        self.loan
            .as_mut()
            .and_then(|loan| Arc::get_mut(&mut loan.snapshot))
            .map(ArrangementSnapshot::take_plugins)
            .unwrap_or_default()
    }

    /// See [`AudioBackend::set_buffer_size`].
    pub fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
        let result = self.device.set_buffer_size(frames);
        // The rebuild failed so badly that the callback is gone.
        if matches!(&self.stream, Some(stream) if stream.commands.is_abandoned()) {
            self.close_link();
            self.apply(RtCommand::Pause);
        }
        self.device_changed();
        result
    }

    /// Closes the stream and swaps the device, returning the old one. The new one is used
    /// from the next [`start`](Self::start), which needs a snapshot for its sample rate.
    pub(super) fn replace_device(
        &mut self,
        device: Box<dyn AudioBackend>,
        position: usize,
        playing: bool,
    ) -> Box<dyn AudioBackend> {
        // A device being replaced may well have failed already.
        let _ = self.stop();
        self.state.playhead.jump(position);
        self.state.playing.store(playing, Ordering::Relaxed);
        let old = std::mem::replace(&mut self.device, device);
        self.device_changed();
        old
    }

    /// Whether an audio stream is open, and so the callback has what it needs to play.
    pub fn is_open(&self) -> bool {
        self.stream.is_some()
    }

    /// The next sample of the arrangement to be rendered.
    pub fn position(&self) -> usize {
        self.state.playhead.get()
    }

    /// The same together with a number that is another one after each jump of the playhead. The loop is no
    /// jump.
    pub fn playhead(&self) -> (usize, u16) {
        self.state.playhead.read()
    }

    pub fn is_playing(&self) -> bool {
        self.state.playing.load(Ordering::Relaxed)
    }

    pub fn reported_latency(&self) -> Duration {
        self.device.reported_latency()
    }

    pub fn device_info(&self) -> DeviceInfo {
        self.device.device_info()
    }

    /// See [`AudioBackend::set_input_callback`].
    pub fn set_input_callback(&mut self, callback: InputCallback) {
        self.device.set_input_callback(callback);
    }

    /// See [`AudioBackend::input_problem`].
    pub fn input_problem(&self) -> Option<AudioError> {
        self.device.input_problem()
    }

    /// Waits for the callback of a closed stream to be dropped and takes back what it
    /// was lent.
    fn close_link(&mut self) {
        if let Some(stream) = &self.stream
            && let Ok(loan) = stream.returned.recv_timeout(RETURN_TIMEOUT)
        {
            self.loan = Some(loan);
        }
        self.collect_retired();
        self.stream = None;
        self.update_input();
        self.publish();
    }

    /// Makes the current device settings available to telemetry.
    fn device_changed(&mut self) {
        let info = self.device.device_info();
        let latency_ms = self.device.reported_latency().as_secs_f32() * 1000.0;
        let state = &self.state;
        state
            .latency_ms
            .store(latency_ms.to_bits(), Ordering::Relaxed);
        state
            .buffer_frames
            .store(info.buffer_size, Ordering::Relaxed);
        state.sample_rate.store(info.sample_rate, Ordering::Relaxed);
        self.publish();
    }

    /// Publishes telemetry, unless a stream is open and its callback does so.
    fn publish(&mut self) {
        if let Some(loan) = &mut self.loan {
            loan.input_level = 0.0;
            loan.telemetry(&self.state, 0.0);
        }
    }
}

/// Puts a new snapshot in the place of the current one, which it continues. Returns the old
/// one.
///
/// Runs on the audio thread: it does not allocate, free, lock, perform I/O or panic.
fn swap(current: &mut Snapshot, mut new: Snapshot) -> Snapshot {
    // Always succeeds: nobody else has a reference.
    if let (Some(new), Some(old)) = (Arc::get_mut(&mut new), Arc::get_mut(current)) {
        new.take_over(old);
    }
    std::mem::replace(current, new)
}

/// The audio callback and everything it needs. All of its memory is allocated before
/// the stream starts and freed after it has ended.
struct EngineCallback {
    state: Arc<State>,
    commands: RtCommandReceiver,
    new_snapshots: rtrb::Consumer<Snapshot>,
    retired_snapshots: rtrb::Producer<Snapshot>,
    new_inputs: rtrb::Consumer<Option<InputReceiver>>,
    retired_inputs: rtrb::Producer<Option<InputReceiver>>,
    /// Only `None` while being dropped.
    loan: Option<Loan>,
    return_to: mpsc::Sender<Loan>,
    channels: usize,
    /// The current block of the audio input. Mono.
    input: Vec<f32>,
    /// The sum of all tracks. Interleaved stereo.
    master: Vec<f32>,
}

impl EngineCallback {
    /// Applies pending commands, snapshots, inputs and MIDI events, renders the arrangement to `out`
    /// and publishes telemetry.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    fn process(&mut self, out: &mut [f32]) {
        self.drain_commands();
        self.swap_snapshot(false);
        self.swap_input();
        let state = &*self.state;
        let Some(loan) = &mut self.loan else {
            return out.fill(0.0);
        };
        loan.receive_midi(state);
        if let Some(input) = &mut loan.input {
            input.skip_old(out.len() / self.channels);
        }
        let mut peak = 0.0_f32;

        for block in out.chunks_mut(MAX_BLOCK_FRAMES * self.channels) {
            // At most MAX_BLOCK_FRAMES, so the slices are always there.
            let frames = block.len().div_ceil(self.channels);
            let (Some(input), Some(master)) = (
                self.input.get_mut(..frames),
                self.master.get_mut(..frames * 2),
            ) else {
                block.fill(0.0);
                continue;
            };
            let input = loan.receive_input(input, state);
            // The reference is always there, see `swap`.
            let Some(snapshot) = Arc::get_mut(&mut loan.snapshot) else {
                block.fill(0.0);
                continue;
            };
            let position = snapshot.render_live(state.transport(), input, master);
            state.playhead.go_on(position);
            state.count_recorded(frames);
            for (frame, sides) in block.chunks_mut(self.channels).zip(master.chunks(2)) {
                peak = sides.iter().fold(peak, |peak, side| peak.max(side.abs()));
                write_stereo(sides, frame);
            }
        }
        loan.telemetry(state, peak);
    }

    /// Listens to another audio input if there is one, and hands the previous one back in the same way
    /// as a snapshot.
    fn swap_input(&mut self) {
        let Some(loan) = &mut self.loan else {
            return;
        };
        if self.retired_inputs.is_full() {
            return;
        }
        if let Ok(new) = self.new_inputs.pop() {
            let old = std::mem::replace(&mut loan.input, new);
            // There is room, so this neither fails nor drops it.
            let _ = self.retired_inputs.push(old);
        }
    }

    /// Puts a waiting snapshot into use and hands the previous one back, so that the control
    /// thread can drop it. Only ownership moves here, nothing is created or freed.
    ///
    /// If that would click because of other latencies, it waits until the next run, and the sound that is
    /// about to change fades out in this one. Unless it is the `last` chance.
    fn swap_snapshot(&mut self, last: bool) {
        let Some(loan) = &mut self.loan else {
            return;
        };
        // Without room for the old snapshot, leave the new one waiting.
        if self.retired_snapshots.is_full() {
            return;
        }
        if !last
            && let Ok(new) = self.new_snapshots.peek()
            && let Some(current) = Arc::get_mut(&mut loan.snapshot)
            && !current.make_way_for(new)
        {
            return;
        }
        if let Ok(new) = self.new_snapshots.pop() {
            // The beats of a recording would not fit together any more.
            if new.bpm() != loan.snapshot.bpm() {
                loan.apply(&self.state, RtCommand::StopRecord);
            }
            let old = swap(&mut loan.snapshot, new);
            // There is room, so this neither fails nor drops the snapshot.
            let _ = self.retired_snapshots.push(old);
        }
    }

    fn drain_commands(&mut self) {
        // `pop` returns an error instead of waiting when the queue is empty.
        while let Ok(command) = self.commands.pop() {
            match &mut self.loan {
                Some(loan) => loan.apply(&self.state, command),
                None => self.state.apply(command),
            }
        }
    }
}

impl Drop for EngineCallback {
    // Runs during stream teardown, never inside the audio callback.
    fn drop(&mut self) {
        // Commands and snapshots sent just before the stream closed still count.
        self.drain_commands();
        self.swap_snapshot(true);
        self.swap_input();
        if let Some(mut loan) = self.loan.take() {
            if let Some(snapshot) = Arc::get_mut(&mut loan.snapshot) {
                snapshot.stop_plugins();
            }
            // Fails if the engine is gone, in which case nobody needs it.
            let _ = self.return_to.send(loan);
        }
    }
}

/// Writes a left and right sample to a frame of any number of channels. Alternates
/// between them, or mixes them for a mono device.
fn write_stereo(sides: &[f32], frame: &mut [f32]) {
    if let [mono] = frame {
        *mono = sides.iter().sum::<f32>() / 2.0;
        return;
    }
    for (sample, side) in frame.iter_mut().zip(sides.iter().cycle()) {
        *sample = *side;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioCallback, input_channel};
    use rustystudio_core::arrangement::{Arrangement, Clip, samples_to_beats};
    use rustystudio_core::message::{TelemetryReader, midi_input_channel, telemetry_channel};
    use rustystudio_core::mixer::ClipSamples;
    use rustystudio_core::mixer::StripId;
    use rustystudio_core::plugin::test_plugin::{self, GAIN_ID};
    use std::sync::Mutex;
    use std::thread;

    const RATE: u32 = 48_000;
    const SOURCE: [f32; 3] = [0.1, 0.2, 0.3];

    /// A snapshot with one track, panned hard left so that it is played at full level there.
    fn snapshot(source: &[f32]) -> ArrangementSnapshot {
        let mut arrangement = Arrangement::default();
        arrangement.add_track(1);
        arrangement.tracks[0].pan = -1.0;
        arrangement.clips.push(Clip {
            id: 1,
            track_id: 1,
            start_beat: 0.0,
            length_beats: samples_to_beats(source.len(), arrangement.bpm, RATE),
            source_path: "a.wav".into(),
            source_id: 1,
            source_samples: source.len(),
            offset_samples: 0,
            sample_rate: RATE,
            peak: Arc::default(),
            missing: false,
        });
        let samples = ClipSamples::from([(1, Arc::new(source.to_vec()))]);
        ArrangementSnapshot::new(&arrangement, &samples, RATE).unwrap()
    }

    /// Lets a test run the callback in place of an audio device.
    #[derive(Clone, Default)]
    struct ManualDevice {
        callback: Arc<Mutex<Option<AudioCallback>>>,
        channels: u16,
    }

    impl ManualDevice {
        /// Returns the left side.
        fn run<const N: usize>(&self) -> [f32; N] {
            let channels = usize::from(self.channels);
            let mut out = vec![9.0; N * channels];
            let mut callback = self.callback.lock().unwrap();
            callback.as_mut().expect("stream is open")(&mut out);
            std::array::from_fn(|frame| out[frame * channels])
        }
    }

    impl AudioBackend for ManualDevice {
        fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
            *self.callback.lock().unwrap() = Some(callback);
            Ok(())
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            *self.callback.lock().unwrap() = None;
            Ok(())
        }
        fn set_buffer_size(&mut self, _: u32) -> Result<(), AudioError> {
            // A rebuild that loses the stream.
            *self.callback.lock().unwrap() = None;
            Err(AudioError::DeviceNotFound)
        }
        fn reported_latency(&self) -> Duration {
            Duration::from_millis(4)
        }
        fn device_info(&self) -> DeviceInfo {
            DeviceInfo {
                name: "manual".into(),
                sample_rate: RATE,
                channels: self.channels,
                buffer_size: 192,
                backend_name: "test".into(),
                ..DeviceInfo::default()
            }
        }
    }

    fn started(source: &[f32]) -> (PlaybackEngine, ManualDevice, TelemetryReader) {
        let device = ManualDevice {
            channels: 2,
            ..ManualDevice::default()
        };
        let (writer, reader) = telemetry_channel();
        let (_, midi) = midi_input_channel();
        let snapshot = snapshot(source);
        let mut engine = PlaybackEngine::new(Box::new(device.clone()), snapshot, writer, midi);
        engine
            .send(RtCommand::SelectPlugin(StripId::Track(1).into()))
            .unwrap();
        engine.start().unwrap();
        (engine, device, reader)
    }

    #[test]
    fn applies_commands_and_reports_telemetry() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        engine.send(RtCommand::Seek(1)).unwrap();
        engine.send(RtCommand::SetLoop(true)).unwrap();
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.2, 0.3, 0.1]);
        let expected = Telemetry {
            position: 1,
            latency_ms: 4.0,
            playing: true,
            looping: true,
            buffer_frames: 192,
            sample_rate: RATE,
            peak: 0.3,
            bpm: 120.0,
            track_count: 1,
            levels: TrackLevels::new([[0.3, 0.0]]),
            master_levels: [0.3, 0.0],
            ..Telemetry::default()
        };
        assert_eq!(*telemetry.read(), expected);

        engine.send(RtCommand::Pause).unwrap();
        assert_eq!(device.run(), [0.0; 2]);
        assert_eq!(telemetry.read().position, 1);

        engine.send(RtCommand::Stop).unwrap();
        assert_eq!(device.run(), [0.0; 2]);
        assert_eq!(telemetry.read().position, 0);
    }

    #[test]
    fn pausing_stays_in_place_and_stopping_goes_back() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        engine.send(RtCommand::Play).unwrap();
        device.run::<2>();
        engine.send(RtCommand::Pause).unwrap();
        device.run::<2>();
        let now = *telemetry.read();
        assert_eq!((now.position, now.playing), (2, false));
        // It goes on from there.
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.3]);
        // Stopping goes back, also a second time, and after a pause.
        for before in [RtCommand::Play, RtCommand::Pause, RtCommand::Stop] {
            engine.send(before).unwrap();
            engine.send(RtCommand::Stop).unwrap();
            assert_eq!(device.run(), [0.0; 2]);
            let now = *telemetry.read();
            assert_eq!((now.position, now.playing), (0, false));
        }
    }

    #[test]
    fn playback_goes_on_after_the_last_clip() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1, 0.2, 0.3, 0.0]);
        let end = *telemetry.read();
        assert_eq!((end.position, end.playing), (4, true));
    }

    #[test]
    fn playback_state_survives_a_restart() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1]);
        // Not picked up by the callback before the stream closes.
        engine.send(RtCommand::SetLoop(true)).unwrap();
        engine.stop().unwrap();
        assert!(telemetry.read().looping);

        engine.start().unwrap();
        assert_eq!(device.run(), [0.2, 0.3, 0.1]);
        assert_eq!(telemetry.read().position, 1);
    }

    /// The old snapshot has to come back to this thread before anything of it is freed.
    #[test]
    fn swaps_snapshots_while_the_stream_runs() {
        let (mut engine, device, _telemetry) = started(&[0.1; 8]);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1]);

        assert!(engine.is_ready_for_snapshot());
        engine.set_snapshot(snapshot(&[0.5; 8]));
        // The callback has not run yet.
        assert!(!engine.is_ready_for_snapshot());
        assert!(engine.take_retired().is_empty());
        assert_eq!(device.run(), [0.5]);
        assert!(engine.is_ready_for_snapshot());
        let mut retired = engine.take_retired();
        assert_eq!(retired.len(), 1);
        assert!(Arc::get_mut(&mut retired[0]).is_some());

        // One that is still waiting when the stream closes counts as well.
        engine.set_snapshot(snapshot(&[0.7; 8]));
        engine.stop().unwrap();
        assert_eq!(engine.take_retired().len(), 1);
        engine.start().unwrap();
        assert_eq!(device.run(), [0.7]);

        // Without a stream, there is nobody to wait for.
        engine.stop().unwrap();
        engine.set_snapshot(snapshot(&[0.9; 8]));
        assert_eq!(engine.take_retired().len(), 1);
        assert!(engine.is_ready_for_snapshot());
    }

    /// If the control thread does not collect old snapshots, the audio thread keeps playing
    /// the current one instead of dropping any.
    #[test]
    fn new_snapshots_wait_while_the_old_ones_are_not_collected() {
        let (mut engine, device, _telemetry) = started(&[0.1; 8]);
        engine.send(RtCommand::Play).unwrap();
        let stream = engine.stream.as_mut().unwrap();
        for level in [0.2, 0.3, 0.4] {
            let new = Arc::new(snapshot(&[level; 8]));
            assert!(stream.new_snapshots.push(new).is_ok());
            device.run::<1>();
        }
        assert_eq!(device.run(), [0.3]);
        assert_eq!(engine.take_retired().len(), 2);
        assert_eq!(device.run(), [0.4]);
        assert_eq!(engine.take_retired().len(), 1);
    }

    #[test]
    fn plays_through_a_plugin_and_reports_it() {
        let (mut slot, plugin) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
        let (mut engine, device, mut telemetry) = started(&[0.1; 8]);
        let with_plugin = |processor| {
            let mut snapshot = snapshot(&[0.1; 8]);
            snapshot.set_plugin(StripId::Track(1), 5, processor);
            snapshot
        };
        engine.set_snapshot(with_plugin(Some(plugin)));
        engine.send(RtCommand::Play).unwrap();
        slot.set_param(GAIN_ID, 2.0).unwrap();
        assert_eq!(device.run(), [0.2]);
        let now = *telemetry.read();
        assert_eq!(now.plugin_place, Some(StripId::Track(1).into()));
        assert_eq!(now.loaded_plugin.unwrap().as_str(), "Test Gain");
        assert_eq!(now.params.values(), [2.0]);

        // It moves along to the next snapshot, and when the stream is reopened.
        engine.set_snapshot(with_plugin(None));
        assert_eq!(device.run(), [0.2]);
        engine.stop().unwrap();
        assert!(telemetry.read().loaded_plugin.is_some());
        engine.start().unwrap();
        assert_eq!(device.run(), [0.2]);

        // Without it, it comes back with the old snapshot.
        for mut snapshot in engine.take_retired() {
            assert!(
                Arc::get_mut(&mut snapshot)
                    .unwrap()
                    .take_plugins()
                    .is_empty()
            );
        }
        engine.set_snapshot(snapshot(&[0.1; 8]));
        assert_eq!(device.run(), [0.1]);
        assert!(telemetry.read().loaded_plugin.is_none());
        let mut retired = engine.take_retired().remove(0);
        let (instance, plugin) = Arc::get_mut(&mut retired).unwrap().take_plugins().remove(0);
        assert_eq!(instance, 5);
        slot.close(plugin);
    }

    /// The real thing: snapshots go back and forth between two threads.
    #[test]
    fn snapshots_cross_threads() {
        let (mut engine, device, _telemetry) = started(&[0.5; 8]);
        engine.send(RtCommand::SetLoop(true)).unwrap();
        engine.send(RtCommand::Play).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&done);
        let audio = thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                assert_eq!(device.run::<64>(), [0.5; 64]);
            }
        });
        let mut retired = 0;
        for _ in 0..200 {
            while !engine.is_ready_for_snapshot() {
                thread::yield_now();
            }
            engine.set_snapshot(snapshot(&[0.5; 8]));
            retired += engine.take_retired().len();
        }
        while !engine.is_ready_for_snapshot() {
            thread::yield_now();
        }
        done.store(true, Ordering::Relaxed);
        audio.join().unwrap();
        assert_eq!(retired + engine.take_retired().len(), 200);
    }

    /// Exactly the blocks that the playhead moves on by, whatever else happens.
    #[test]
    fn audio_is_recorded_as_long_as_the_recording_lasts() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        let mut queue = engine.audio_recorded().take().unwrap();
        let mut recorded = || {
            let mut samples = Vec::new();
            queue.receive(&mut samples);
            samples
        };
        let (mut microphone, receiver) = input_channel(4, 4);
        engine.set_input(Some(receiver));
        microphone.inject(&[0.9; 4]);
        device.run::<4>();
        // Only MIDI.
        engine.send(RtCommand::Record { audio: false }).unwrap();
        microphone.inject(&[0.9; 4]);
        device.run::<4>();
        engine.send(RtCommand::Stop).unwrap();
        assert_eq!(telemetry.read().recorded_samples, 4);
        microphone.inject(&[0.9; 4]);
        device.run::<4>();
        assert!(recorded().is_empty());

        engine.send(RtCommand::Record { audio: true }).unwrap();
        microphone.inject(&[0.1, 0.2, 0.3, 0.4]);
        device.run::<4>();
        // One that is running already is no other one.
        engine.send(RtCommand::Record { audio: false }).unwrap();
        // The device is late, and then it is gone.
        microphone.inject(&[0.5]);
        device.run::<2>();
        engine.set_input(None);
        device.run::<2>();
        let now = *telemetry.read();
        assert_eq!((now.position, now.recorded_samples), (8, 8));
        engine.send(RtCommand::StopRecord).unwrap();
        device.run::<4>();
        assert_eq!(recorded(), [0.1, 0.2, 0.3, 0.4, 0.5, 0.0, 0.0, 0.0]);
        let now = *telemetry.read();
        assert_eq!((now.recording, now.recorded_samples), (false, 0));
        assert!(now.playing);
    }

    /// Nobody empties the queue, as if the disk had stopped.
    #[test]
    fn playback_does_not_wait_for_the_recording() {
        const FRAMES: usize = MAX_BLOCK_FRAMES;
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        engine.send(RtCommand::Record { audio: true }).unwrap();
        let blocks = (1 << 20) / FRAMES + 3;
        for _ in 0..blocks {
            device.run::<FRAMES>();
        }
        let now = *telemetry.read();
        assert_eq!((now.position, now.playing), (blocks * FRAMES, true));
        let queue = engine.audio_recorded().as_ref().unwrap();
        assert_eq!(queue.take_dropped() as usize, 3 * FRAMES);
    }

    #[test]
    fn stereo_fits_any_number_of_channels() {
        let write = |channels| {
            let mut frame = vec![9.0; channels];
            write_stereo(&[1.0, 0.5], &mut frame);
            frame
        };
        assert_eq!(write(1), [0.75]);
        assert_eq!(write(2), [1.0, 0.5]);
        assert_eq!(write(5), [1.0, 0.5, 1.0, 0.5, 1.0]);
    }

    #[test]
    fn losing_the_stream_pauses_and_allows_a_restart() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1]);
        assert!(engine.set_buffer_size(64).is_err());
        assert!(!telemetry.read().playing);
        assert!(engine.send(RtCommand::Play).is_err());

        engine.start().unwrap();
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.2]);
    }

    #[test]
    fn renders_buffers_larger_than_one_block() {
        const FRAMES: usize = MAX_BLOCK_FRAMES * 2 + 10;
        let source: Vec<f32> = (0..FRAMES).map(|i| i as f32).collect();
        let (mut engine, device, _telemetry) = started(&source);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run::<FRAMES>().to_vec(), source);
    }
}
