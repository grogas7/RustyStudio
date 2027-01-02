//! The mixer: tracks, buses and the sends between them, and how they are rendered.
//!
//! ```text
//!  notes ─▶ instrument ─┐
//!  audio input ─────────┤
//!  clips ───────────────┴▶ effects ─▶ gain ─▶ pan ─▶ meter ─┬────────────────────────▶ master
//!                                                           └▶ send level ─▶ bus         ▲
//!                                                                             │          │
//!                          effects ◀──────────────────────────────────────────┘          │
//!                              └─▶ gain ─▶ pan ─▶ meter ─────────────────────────────────┘
//! ```
//!
//! On the way from the meters to the buses and the master, the sound waits for that of plugins which are
//! late, see [`compensation`]. Every track and every bus goes to the master, whose gain and limiter are in
//! [`master`](crate::master). Buses do not send to each other, so it is enough to render all
//! tracks first and then all buses. [`model`] has the rules for mute and solo, and the limits.
//!
//! # Effects
//!
//! A track or bus has up to [`MAX_EFFECTS_PER_STRIP`] effects. The sound goes through one after the other:
//! each of them gets what the one before it has made of it. One that is bypassed keeps running, so that it
//! answers to its parameters and can save its state, but what comes out of it is left out. Turning that on
//! or off fades within a block.
//!
//! # Automation
//!
//! A snapshot contains the [automation](crate::automation) lanes that are enabled and have
//! points. While playing, every block is rendered like this:
//!
//! - The playhead at the beginning and at the end of the block is converted to beats. Behind plugins that
//!   delay the sound, it is where the playhead was when that sound was played, see [`clock`].
//! - The value at the end is what the gain, pan or send reaches with the last sample of the
//!   block, on a straight line from where the previous block has ended. In continuous playback,
//!   that is the value at the beginning of this one. If the curve has changed in the meantime,
//!   or the loop starts over, this fades to the new value within the block, without a click.
//! - Only when playback starts, or the playhead has been moved, the block begins with the
//!   value at its beginning. A fade would let something of the old value through, such as the
//!   first moment of a sound that is to be faded in.
//! - A parameter of a plugin gets the values that the curve has within the block, one for every
//!   [`PARAM_INTERVAL`](crate::plugin::PARAM_INTERVAL) frames, together with the frame that each of them is
//!   for. Those that change nothing are left out. What the plugin makes of it is up to the plugin.
//! - A parameter of an [instrument](crate::instrument) of the program goes from one of these values to the next
//!   on a straight line.
//!
//! While not playing, the values that the user has set apply. The change from one to the other
//! is a fade as well.
//!
//! # Notes
//!
//! A track with an [instrument](crate::instrument) has a list of everything that happens in its
//! MIDI clips: the beginning and the end of each note, in the order of their samples. For each
//! block, the instrument plays up to the next entry, carries it out, and goes on. So notes are
//! exact to the sample. A track that is muted plays on in silence, as with audio, so it is right
//! in the middle of its notes when it can be heard again.
//!
//! What a MIDI device sends goes to the instruments of all tracks that are armed for MIDI, see
//! [`ArrangementSnapshot::play_live`]. It takes effect at the beginning of the next block, so
//! its timing is only as exact as a block is long.
//!
//! All instruments let go of all notes, wherever they come from, when playback stops, the
//! playhead is moved, or the loop starts over.
//!
//! What happens when a snapshot takes over from another one depends on the change, separately
//! for each track:
//!
//! - **Its clips have changed**, or its instrument. The end of a note that sounds may not be where
//!   it was, or not there at all, so the instrument lets go of its notes. This includes changes
//!   of the tempo, which move everything.
//! - **It is not armed for MIDI any more**, so it would not get to know when a key is let go of. The
//!   instrument lets go of the keys that are down on the MIDI device, but not of the notes of clips.
//! - **Anything else**, such as gains, mute, sends, buses, automation, or the clips of another
//!   track. The notes go on as if nothing had happened. The parameters of an instrument do not
//!   even take a new snapshot, see [`instrument`](crate::instrument).
//!
//! Every track has a fingerprint of its clips for this, which the control thread calculates with
//! the snapshot. So it does not matter which command has led to the change,
//! also when undoing, and the audio thread only has to compare two numbers.
//!
//! A note only begins at its start. If playback starts in the middle of it, or if it was let go,
//! it is not heard before the next time.
//!
//! # Audio input
//!
//! The audio callback gives each block of the audio input to [`ArrangementSnapshot::render_live`]. It
//! is mono, and the same for all tracks. A track that is armed for audio and has its monitor on adds it
//! to its clips, at the very beginning of its signal path. So everything applies to it that applies to
//! a clip: the effects, gain, pan, sends, mute, solo and automation. It does not matter whether playback
//! runs.
//!
//! Which tracks do so is nothing but a number in the snapshot. A change of that fades in or out within a
//! block, and does not affect anything else: the notes of clips go on, and plugins stay as they are.
//!
//! # How changes reach the audio thread
//!
//! The audio thread never sees the [`Arrangement`] itself. For every change, the control
//! thread builds a complete [`ArrangementSnapshot`]: positions in samples, references to the
//! decoded audio, and all the buffers that rendering needs. It travels like this:
//!
//! ```text
//!  control thread                                audio thread
//!  ──────────────                                ────────────
//!  build Arc<ArrangementSnapshot> ──rtrb "new"──▶ swap it in, take over the plugins
//!  drop it, close its plugins ◀──rtrb "retired"── hand back the previous one
//! ```
//!
//! - The audio thread only moves `Arc`s. It never creates or drops one, so it never frees
//!   memory, neither that of the snapshot nor of the audio in it. If the "retired" queue is
//!   full, it leaves the new snapshot waiting rather than having nowhere to put the old one.
//! - Nobody keeps a second reference to a snapshot that has been sent. That is what allows
//!   the audio thread to write to its buffers: `Arc::get_mut` succeeds without a lock.
//! - What has to outlive a snapshot moves from the old to the new one when they are swapped,
//!   see [`ArrangementSnapshot::take_over`]: plugins and instruments, which keep their sound,
//!   the current gains, which fade to the new ones, the sound that waits in delay lines, and the state of
//!   the limiter.
//!   A plugin or instrument that the new snapshot does not want stays in the old one and so finds
//!   its way back to the control thread, which closes it.
//!
//! So a plugin or instrument is never created again because something else has changed: whatever
//! happens to faders, sends or other strips, the same instance goes along from one snapshot to
//! the next.
//!
//! The queues are in `rustystudio-io`, together with the audio device.

mod clock;
pub mod compensation;
pub mod model;
mod notes;

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_4, SQRT_2};
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use crate::arrangement::{
    Arrangement, Clip, ClipRef, DEFAULT_BPM, Track, beats_to_samples, samples_to_beats,
};
use crate::automation::{AutomationLane, AutomationTarget};
use crate::instrument::InstrumentProcessor;
use crate::master::{Master, MasterChain};
use crate::midi::MidiEvent;
use crate::plugin::{PluginProcessor, event_interval};

use clock::Clock;
use compensation::{DelayLine, FADE_SECONDS, Paths, Tap, Timing};
pub use compensation::{MAX_COMPENSATION_MS, max_compensation};
pub use model::{
    Bus, Effect, MAX_BUSES, MAX_DB, MAX_EFFECTS_PER_STRIP, MAX_SENDS_PER_TRACK, MAX_SENDS_TOTAL,
    MAX_TRACKS, MixerError, PluginPlace, SILENCE_DB, Send, StripId, db_to_gain, gain_to_db,
};
use notes::{InstrumentState, NoteEvent, note_events};

/// The most frames that can be rendered at once, and the size of all buffers.
pub const MAX_BLOCK_FRAMES: usize = 1024;

/// How long the level display takes to fall from full scale to zero.
const LEVEL_FALL_SECONDS: f32 = 0.4;

/// Decoded audio for each [`Clip::source_id`]: mono, at the clip's sample rate.
pub type ClipSamples = HashMap<u64, Arc<Vec<f32>>>;

/// A clip cannot be played because there is no resampling yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleRateMismatch {
    /// The name of the file.
    pub name: String,
    pub file: u32,
    pub device: u32,
}

impl fmt::Display for SampleRateMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is {} Hz but the device runs at {} Hz (resampling is not supported yet)",
            self.name, self.file, self.device
        )
    }
}

impl std::error::Error for SampleRateMismatch {}

/// Checks that every clip can be played on a device with this sample rate, except for those that
/// are [silent anyway](Clip::missing).
pub fn check_sample_rate(clips: &[Clip], device: u32) -> Result<(), SampleRateMismatch> {
    let is_wrong = |clip: &&Clip| !clip.missing && clip.sample_rate != device;
    match clips.iter().find(is_wrong) {
        Some(clip) => Err(SampleRateMismatch {
            name: clip.name(),
            file: clip.sample_rate,
            device,
        }),
        None => Ok(()),
    }
}

/// An arrangement in the form that the audio thread renders. See the [module](self) for how
/// it gets there.
pub struct ArrangementSnapshot {
    tracks: Vec<TrackState>,
    buses: Vec<BusState>,
    master: MasterChain,
    /// What the user has set, for when automation does not apply.
    master_gain: f32,
    master_automation: Option<AutomationLane>,
    /// The first sample to repeat, and the one after the last.
    loop_range: Option<(usize, usize)>,
    bpm: f64,
    sample_rate: u32,
    clock: Clock,
    latency: Latency,
    /// How many frames it takes until delays may change, see [`compensation`].
    settling: usize,
    /// The position after the last block and whether that was played, for noticing when
    /// instruments have to let go of their notes. `None` before the first one.
    last_block: Option<(usize, bool)>,
    /// How much of a displayed level is lost per frame.
    level_fall: f32,
    /// What goes into an effect, while it writes over that. One after the other, all of them share it.
    /// Interleaved stereo, [`MAX_BLOCK_FRAMES`] long.
    dry: Vec<f32>,
}

/// By how much the whole mix is late because of plugins, in samples. See [`compensation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Latency {
    /// What everything waits for.
    pub total: usize,
    /// What it would be without the [limit](max_compensation). If this is more, something is too late.
    pub longest: usize,
}

/// What to render, apart from the arrangement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transport {
    /// The next sample of the arrangement.
    pub position: usize,
    pub playing: bool,
    pub looping: bool,
}

impl ArrangementSnapshot {
    /// Prepares an arrangement for a device. Allocates everything that rendering needs.
    pub fn new(
        arrangement: &Arrangement,
        samples: &ClipSamples,
        sample_rate: u32,
    ) -> Result<Self, SampleRateMismatch> {
        check_sample_rate(&arrangement.clips, sample_rate)?;
        let to_samples = |beats| beats_to_samples(beats, arrangement.bpm, sample_rate);
        let tracks = arrangement
            .tracks
            .iter()
            .map(|track| {
                let clips = arrangement
                    .clips
                    .iter()
                    .filter(|clip| clip.track_id == track.id && !clip.missing)
                    .filter_map(|clip| {
                        let samples = Arc::clone(samples.get(&clip.source_id)?);
                        let rest = samples.len().saturating_sub(clip.offset_samples);
                        let start = to_samples(clip.start_beat);
                        // Counted from the end rather than taken from the length, so that
                        // rounding never leaves a gap between two halves of a split clip.
                        let frames = to_samples(clip.end_beat()).saturating_sub(start);
                        Some(ClipState {
                            start,
                            frames: frames.min(rest),
                            offset: clip.offset_samples,
                            samples,
                        })
                    })
                    .collect();
                let sends = track.sends.iter().filter_map(|send| {
                    let mut buses = arrangement.buses.iter();
                    let bus = buses.position(|bus| bus.id == send.bus_id)?;
                    let target = AutomationTarget::TrackSendLevel {
                        track_id: track.id,
                        bus_id: send.bus_id,
                    };
                    Some(SendState::new(send, bus, active_lane(arrangement, target)))
                });
                let mut state = TrackState::new(track, arrangement, clips, sends.collect());
                if track.instrument.is_some() {
                    state.instrument_automation = instrument_lanes(arrangement, track.id);
                    state.notes = note_events(arrangement, track.id, to_samples);
                    state.contents = contents(arrangement, track.id, &state.notes, to_samples);
                }
                state
            })
            .collect();
        let buses = arrangement.buses.iter();
        let buses = buses.map(|bus| BusState::new(bus, arrangement));
        Ok(Self {
            tracks,
            buses: buses.collect(),
            master: MasterChain::new(arrangement.master, sample_rate),
            master_gain: arrangement.master.gain,
            master_automation: active_lane(arrangement, AutomationTarget::MasterGain),
            loop_range: arrangement
                .effective_loop()
                .map(|range| (to_samples(range.start), to_samples(range.end)))
                .filter(|(start, end)| start < end),
            bpm: arrangement.bpm,
            sample_rate,
            clock: Clock::new(arrangement.bpm, sample_rate),
            latency: Latency::default(),
            settling: 0,
            last_block: None,
            level_fall: 1.0 / (LEVEL_FALL_SECONDS * sample_rate.max(1) as f32),
            dry: vec![0.0; MAX_BLOCK_FRAMES * 2],
        })
    }

    /// An arrangement without anything in it.
    pub fn empty() -> Self {
        Self {
            tracks: Vec::new(),
            buses: Vec::new(),
            master: MasterChain::new(Master::default(), 0),
            master_gain: Master::default().gain,
            master_automation: None,
            loop_range: None,
            bpm: DEFAULT_BPM,
            sample_rate: 0,
            clock: Clock::new(DEFAULT_BPM, 0),
            latency: Latency::default(),
            settling: 0,
            last_block: None,
            level_fall: 1.0,
            dry: vec![0.0; MAX_BLOCK_FRAMES * 2],
        }
    }

    /// Puts a plugin in its place on a track or bus, or in that of the instrument of a track. `instance`
    /// tells loaded plugins apart. If the audio thread already has it from an earlier snapshot, there is no
    /// `processor` to pass.
    ///
    /// The arrangement says in which order effects come. One that it does not mention is the last.
    pub fn set_plugin(
        &mut self,
        place: impl Into<PluginPlace>,
        instance: u64,
        processor: Option<Box<PluginProcessor>>,
    ) {
        let place = place.into();
        if let StripId::Instrument(track_id) = place.strip {
            let processor = processor.map(InstrumentProcessor::for_plugin);
            self.set_instrument(track_id, instance, processor, false);
        } else if let Some(strip) = self.strip_mut(place.strip) {
            let plugin = Some(PluginState {
                instance,
                processor: Exclusive(processor),
            });
            match strip.effect_mut(place.slot) {
                Some(effect) => effect.plugin = plugin,
                None => strip.effects.push(EffectState {
                    plugin,
                    ..EffectState::new(place.slot, false)
                }),
            }
        }
    }

    /// Says that a plugin is being restarted and comes back with a later snapshot. Nothing can be heard of an
    /// effect until then, rather than what goes into it, and its delay stays the same.
    pub fn set_restarting(&mut self, place: impl Into<PluginPlace>) {
        let place = place.into();
        // An instrument that is not there is silent anyway.
        if let Some(effect) = self
            .strip_mut(place.strip)
            .and_then(|strip| strip.effect_mut(place.slot))
        {
            effect.is_restarting = true;
        }
    }

    /// Makes up for the latency of plugins, which is given in samples for each place, see [`compensation`]. To be
    /// called when all of them are there. Allocates the memory for that.
    pub fn compensate(&mut self, latency: impl Fn(PluginPlace) -> u32) {
        let max = max_compensation(self.sample_rate);
        for strip in self.strips_mut() {
            for effect in &mut strip.effects {
                effect.latency = latency(PluginPlace::new(strip.id, effect.slot)) as usize;
                effect.line = DelayLine::new(effect.latency.min(max));
            }
        }
        for track in &mut self.tracks {
            if let (StripId::Track(id), Some(_)) = (track.strip.id, &track.instrument) {
                track.instrument_latency = latency(StripId::Instrument(id).into()) as usize;
            }
        }
        let tracks = self.tracks.iter();
        let tracks: Vec<(usize, Vec<usize>)> = tracks
            .map(|track| {
                let buses = track.sends.iter().map(|send| send.bus);
                (track.latency(), buses.collect())
            })
            .collect();
        let buses = self.buses.iter();
        let buses: Vec<usize> = buses.map(|bus| bus.strip.effects_latency()).collect();
        let paths = Paths::new(&tracks, &buses, max);
        let arrival = |bus: usize| paths.arrivals.get(bus).copied().unwrap_or(0);

        for track in &mut self.tracks {
            let latency = track.latency();
            track.strip.latency_before = track.instrument_latency;
            let mut longest = track.strip.wait(paths.total.saturating_sub(latency));
            for send in &mut track.sends {
                let wait = arrival(send.bus).saturating_sub(latency);
                send.tap = Tap::new(wait);
                send.latency = latency.saturating_add(wait);
                longest = longest.max(wait);
            }
            track.strip.line = DelayLine::new(longest);
        }
        for (index, bus) in self.buses.iter_mut().enumerate() {
            bus.strip.latency_before = arrival(index);
            let latency = arrival(index).saturating_add(bus.strip.effects_latency());
            let wait = bus.strip.wait(paths.total.saturating_sub(latency));
            bus.strip.line = DelayLine::new(wait);
        }
        self.latency = Latency {
            total: paths.total,
            longest: paths.longest,
        };
    }

    /// By how much the mix is late because of plugins.
    pub fn latency(&self) -> Latency {
        self.latency
    }

    /// Takes out every plugin, with its instance number. That includes those that are instruments.
    pub fn take_plugins(&mut self) -> Vec<(u64, Box<PluginProcessor>)> {
        let mut plugins: Vec<_> = self
            .strips_mut()
            .flat_map(|strip| &mut strip.effects)
            .filter_map(|effect| effect.plugin.as_mut())
            .filter_map(|plugin| Some((plugin.instance, plugin.processor.get_mut().take()?)))
            .collect();
        let instruments = self.instruments_mut();
        plugins.extend(instruments.filter_map(InstrumentState::take_plugin));
        plugins
    }

    /// Puts an instrument on a track, in the same way as a plugin. If it is `leaving`, it fades
    /// out within one block and has to be missing from the next snapshot.
    pub fn set_instrument(
        &mut self,
        track_id: u64,
        instance: u64,
        processor: Option<Box<InstrumentProcessor>>,
        leaving: bool,
    ) {
        let id = StripId::Track(track_id);
        if let Some(track) = self.tracks.iter_mut().find(|track| track.strip.id == id) {
            track.instrument = Some(InstrumentState::new(instance, processor, leaving));
        }
    }

    /// Takes out every instrument that is not a plugin, with its instance number.
    pub fn take_instruments(&mut self) -> Vec<(u64, Box<InstrumentProcessor>)> {
        self.tracks
            .iter_mut()
            .filter_map(|track| {
                let is_own = |instrument: &mut InstrumentState| instrument.plugin_mut().is_none();
                track.instrument.take_if(is_own)?.into_processor()
            })
            .collect()
    }

    fn instruments_mut(&mut self) -> impl Iterator<Item = &mut InstrumentState> {
        let tracks = self.tracks.iter_mut();
        tracks.filter_map(|track| track.instrument.as_mut())
    }

    fn strips_mut(&mut self) -> impl Iterator<Item = &mut StripState> {
        let tracks = self.tracks.iter_mut().map(|track| &mut track.strip);
        tracks.chain(self.buses.iter_mut().map(|bus| &mut bus.strip))
    }

    fn strip_mut(&mut self, id: StripId) -> Option<&mut StripState> {
        self.strips_mut().find(|strip| strip.id == id)
    }

    /// Continues where `previous` left off. Moves the plugins and instruments over that this
    /// snapshot wants, and stops the other plugins. The [module](self) explains which
    /// instruments let go of their notes.
    ///
    /// Runs on the audio thread: it does not allocate, free, lock, perform I/O or panic.
    pub fn take_over(&mut self, previous: &mut Self) {
        // Whether any delay is about to change.
        let mut has_changed = false;
        for track in &mut self.tracks {
            let known = |old: &&mut TrackState| old.strip.id == track.strip.id;
            if let Some(old) = previous.tracks.iter_mut().find(known) {
                let is_new = !old.leads_to(track);
                for send in &mut track.sends {
                    if let Some(old) = old.sends.iter().find(|old| old.bus_id == send.bus_id) {
                        has_changed |= send.tap.take_over(&old.tap, is_new);
                    }
                }
                let reads = track.sends.iter().any(|send| send.tap.waits());
                has_changed |= track.strip.take_over(&mut old.strip, is_new, reads);
                if let (Some(new), Some(instrument)) = (&mut track.instrument, &mut old.instrument)
                {
                    let unplugged = old.takes_midi && !track.takes_midi;
                    new.take_over(instrument, track.contents != old.contents, unplugged);
                }
                track.monitor_gain = old.monitor_gain;
                for send in &mut track.sends {
                    let known = |old: &&SendState| old.bus_id == send.bus_id;
                    // A new send begins in silence, so that it does not click.
                    send.gain = old.sends.iter().find(known).map_or(0.0, |old| old.gain);
                }
            }
        }
        for bus in &mut self.buses {
            let known = |old: &&mut BusState| old.strip.id == bus.strip.id;
            if let Some(old) = previous.buses.iter_mut().find(known) {
                let is_new = !old.strip.has_same_delays(&bus.strip);
                has_changed |= bus.strip.take_over(&mut old.strip, is_new, false);
            }
        }
        self.settling = match has_changed {
            true => self.latency.total,
            false => previous.settling,
        };
        if self.settling > 0 {
            self.hold_new_paths(previous);
        }
        self.master.take_over(&previous.master);
        self.clock.take_over(&previous.clock);
        self.last_block = previous.last_block;
        previous.stop_plugins();
    }

    /// What was not there before begins together with everything that waits.
    fn hold_new_paths(&mut self, previous: &Self) {
        for track in &mut self.tracks {
            let old = previous.tracks.iter();
            let old = old.clone().find(|old| old.strip.id == track.strip.id);
            if old.is_none() {
                track.strip.tap.hold();
            }
            for send in &mut track.sends {
                let is_known = |old: &TrackState| {
                    let mut sends = old.sends.iter();
                    sends.any(|old| old.bus_id == send.bus_id)
                };
                if !old.is_some_and(is_known) {
                    send.tap.hold();
                }
            }
        }
        for bus in &mut self.buses {
            let mut old = previous.buses.iter();
            if !old.any(|old| old.strip.id == bus.strip.id) {
                bus.strip.tap.hold();
            }
        }
    }

    /// Whether `next` can [take over](Self::take_over) without a click. If not, the paths that are about to
    /// change or go away fade out within the next block, and after that, it can. See [`compensation`].
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    pub fn make_way_for(&mut self, next: &Self) -> bool {
        let mut is_ready = true;
        for track in &mut self.tracks {
            let mut new = next.tracks.iter();
            let goes_on = match new.find(|new| new.strip.id == track.strip.id) {
                Some(new) => track.leads_to(new),
                None => !track.strip.tap.waits(),
            };
            if !goes_on {
                is_ready &= track.strip.tap.close();
                for send in &mut track.sends {
                    is_ready &= send.tap.close();
                }
            }
        }
        for BusState { strip, .. } in &mut self.buses {
            let mut new = next.buses.iter();
            let goes_on = match new.find(|new| new.strip.id == strip.id) {
                Some(new) => strip.has_same_delays(&new.strip),
                None => !strip.tap.waits(),
            };
            if !goes_on {
                is_ready &= strip.tap.close();
            }
        }
        is_ready
    }

    /// Tells the plugins that no more blocks will follow for now. To be called on the audio
    /// thread before giving the snapshot back.
    pub fn stop_plugins(&mut self) {
        for strip in self.strips_mut() {
            for effect in &mut strip.effects {
                if let Some(processor) = effect.processor_mut() {
                    processor.stop();
                }
            }
        }
        for instrument in self.instruments_mut() {
            if let Some(processor) = instrument.plugin_mut() {
                processor.stop();
            }
        }
    }

    /// Plays an event from a MIDI device on the instruments of all tracks that are armed for it, right
    /// before the next block, which will be rendered with the same `transport`.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    pub fn play_live(&mut self, transport: Transport, event: MidiEvent) {
        // Otherwise this would end notes that have just begun.
        self.follow(transport);
        for track in self.tracks.iter_mut().filter(|track| track.takes_midi) {
            if let Some(instrument) = &mut track.instrument {
                instrument.play(event);
            }
        }
    }

    /// Lets go of all notes if playback has stopped or the playhead has been moved since the
    /// last block.
    fn follow(&mut self, transport: Transport) {
        let Transport {
            position, playing, ..
        } = transport;
        if let Some((expected, was_playing)) = self.last_block
            && (position != expected || was_playing && !playing)
        {
            self.release_notes();
        }
        self.last_block = Some((position, playing));
    }

    /// Lets all instruments go of all notes.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    pub fn release_notes(&mut self) {
        for track in &mut self.tracks {
            if let Some(instrument) = &mut track.instrument {
                instrument.release();
            }
        }
    }

    /// Renders the next block to `master`, which is interleaved stereo and holds at most
    /// [`MAX_BLOCK_FRAMES`]. Returns the position that follows.
    ///
    /// While not playing, tracks and buses still run on silence, so that reverbs ring out and
    /// plugins respond to their parameters.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    pub fn render(&mut self, transport: Transport, master: &mut [f32]) -> usize {
        self.render_live(transport, &[], master)
    }

    /// The same with a block of the audio `input` for the tracks that monitor it. It is mono, and may
    /// be empty if there is none.
    pub fn render_live(
        &mut self,
        transport: Transport,
        input: &[f32],
        master: &mut [f32],
    ) -> usize {
        self.follow(transport);
        master.fill(0.0);
        let frames = master.len() / 2;
        let mut segments = Segments {
            position: transport.position,
            offset: 0,
            remaining: if transport.playing { frames } else { 0 },
            loop_range: self.loop_range.filter(|_| transport.looping),
        };
        self.clock.begin_block(transport, segments, frames);
        let fall = self.level_fall * frames as f32;
        let timing = Timing {
            ready: self.settling,
            fade: (self.sample_rate as f32 * FADE_SECONDS) as usize,
        };
        self.settling = self.settling.saturating_sub(frames);
        for bus in &mut self.buses {
            bus.input.fill(0.0);
        }
        for track in &mut self.tracks {
            let (clock, dry) = (&self.clock, &mut self.dry);
            let buses = &mut self.buses;
            track.render(segments, clock, input, fall, timing, dry, buses, master);
        }
        for bus in &mut self.buses {
            bus.render(&self.clock, fall, timing, &mut self.dry, master);
        }
        self.automate_master();
        self.master.process(master, fall);
        // Goes through the segments once more to see where they end.
        while segments.next().is_some() {}
        self.last_block = Some((segments.position, transport.playing));
        segments.position
    }

    fn automate_master(&mut self) {
        let Some(lane) = &self.master_automation else {
            return;
        };
        let time = self.clock.block(self.latency.total);
        let gain = |beat: Option<f64>| match beat.and_then(|beat| lane.value_at(beat)) {
            Some(db) => db_to_gain(db as f32),
            None => self.master_gain,
        };
        self.master.set_target_gain(gain(time.end));
        if time.jumped {
            self.master.start_at_gain(gain(time.start));
        }
    }

    pub fn bpm(&self) -> f64 {
        self.bpm
    }

    /// Where the range begins that is repeated while looping, in samples.
    pub fn loop_start(&self) -> Option<usize> {
        self.loop_range.map(|(start, _)| start)
    }

    /// The beat that a sample of the arrangement falls on.
    pub fn beat_at(&self, position: usize) -> f64 {
        samples_to_beats(position, self.bpm, self.sample_rate)
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    pub fn bus_count(&self) -> usize {
        self.buses.len()
    }

    /// The current level of each track on both sides, after its gain and pan.
    pub fn levels(&self) -> impl Iterator<Item = [f32; 2]> {
        self.tracks.iter().map(|track| track.strip.levels)
    }

    /// The same for buses.
    pub fn bus_levels(&self) -> impl Iterator<Item = [f32; 2]> {
        self.buses.iter().map(|bus| bus.strip.levels)
    }

    /// The master with its levels and what its limiter does.
    pub fn master(&self) -> &MasterChain {
        &self.master
    }

    /// The plugin at a place, if there is one.
    pub fn plugin(&mut self, place: impl Into<PluginPlace>) -> Option<&PluginProcessor> {
        let place = place.into();
        if let StripId::Instrument(track_id) = place.strip {
            let id = StripId::Track(track_id);
            let track = self.tracks.iter_mut().find(|track| track.strip.id == id)?;
            return track
                .instrument
                .as_mut()?
                .plugin_mut()
                .map(|plugin| &*plugin);
        }
        self.strip_mut(place.strip)?
            .effect_mut(place.slot)?
            .processor_mut()
            .map(|plugin| &*plugin)
    }
}

/// The lane for a parameter, if it does anything.
fn active_lane(arrangement: &Arrangement, target: AutomationTarget) -> Option<AutomationLane> {
    let lane = arrangement.lane(target);
    lane.filter(|lane| lane.is_active()).cloned()
}

/// The lanes for the instrument of a track that do anything, with the IDs of the parameters.
fn instrument_lanes(arrangement: &Arrangement, id: u64) -> Vec<(u32, AutomationLane)> {
    let lanes = arrangement.automation.iter();
    let lanes = lanes.filter(|lane| lane.is_active());
    let lanes = lanes.filter_map(|lane| match lane.target {
        AutomationTarget::InstrumentParam { track_id, param_id } if track_id == id => {
            Some((param_id, lane.clone()))
        }
        _ => None,
    });
    lanes.collect()
}

struct PluginState {
    instance: u64,
    /// `None` until the snapshot has taken it over from the previous one.
    processor: Exclusive<Option<Box<PluginProcessor>>>,
}

/// A value that can only be reached by whoever has exclusive access to it.
///
/// An `Arc` may only move to another thread if its contents can be shared between threads.
/// The processors of plugins and instruments cannot, but there is nothing that a shared reference to this would allow.
struct Exclusive<T>(T);

// SAFETY: `&Exclusive` gives no access to the value at all.
unsafe impl<T> Sync for Exclusive<T> {}

impl<T> Exclusive<T> {
    fn get_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

struct EffectState {
    /// See [`Effect::slot`].
    slot: u32,
    /// `None` if it could not be loaded.
    plugin: Option<PluginState>,
    /// See [`ArrangementSnapshot::set_restarting`].
    is_restarting: bool,
    bypass: bool,
    /// How much of the plugin can be heard at the end of the last block, from 0 to 1. The rest is what goes
    /// into it.
    wet: f32,
    /// By how many samples the plugin delays the sound.
    latency: usize,
    /// What goes into it, for as long as the plugin takes. Needed when it is bypassed.
    line: DelayLine,
}

impl EffectState {
    fn new(slot: u32, bypass: bool) -> Self {
        Self {
            slot,
            plugin: None,
            is_restarting: false,
            bypass,
            wet: if bypass { 0.0 } else { 1.0 },
            latency: 0,
            line: DelayLine::default(),
        }
    }

    fn processor_mut(&mut self) -> Option<&mut PluginProcessor> {
        self.plugin.as_mut()?.processor.get_mut().as_deref_mut()
    }

    /// See [`ArrangementSnapshot::take_over`].
    fn take_over(&mut self, old: &mut [Self]) {
        let Some(plugin) = &mut self.plugin else {
            return;
        };
        // It may have been moved to another index.
        for old in old {
            if let Some(known) = &mut old.plugin
                && known.instance == plugin.instance
                && plugin.processor.get_mut().is_none()
            {
                std::mem::swap(plugin.processor.get_mut(), known.processor.get_mut());
                self.wet = old.wet;
                if self.latency == old.latency {
                    self.line.take_over(&mut old.line, true);
                }
            }
        }
    }

    /// Mixes what the plugin has made of a block with what went into it, `dry`. Both are interleaved
    /// stereo.
    fn mix(&mut self, dry: &[f32], output: &mut [f32]) {
        let (output, _) = output.as_chunks_mut::<2>();
        let (dry, _) = dry.as_chunks::<2>();
        self.line.write(dry);
        let target = if self.bypass { 0.0 } else { 1.0 };
        if self.wet == target && !self.bypass {
            return;
        }
        let delay = self.latency.min(self.line.max_delay());
        // A sudden change would be heard as a click.
        let step = (target - self.wet) / output.len().max(1) as f32;
        for (frame, sides) in output.iter_mut().enumerate() {
            self.wet += step;
            let dry = self.line.at(dry, frame, delay);
            if self.wet == 0.0 {
                // Whatever the plugin does, even if that is no number.
                *sides = dry;
                continue;
            }
            for (sample, dry) in sides.iter_mut().zip(dry) {
                *sample = dry + (*sample - dry) * self.wet;
            }
        }
        self.wet = target;
    }
}

/// The sound of a track or bus before its effects.
#[derive(Clone, Copy)]
enum Sound<'a> {
    Mono(&'a [f32]),
    /// Interleaved.
    Stereo(&'a [f32]),
}

/// What tracks and buses have in common: effects, gain and pan, and the way to the master.
struct StripState {
    id: StripId,
    /// In the order that the sound goes through them.
    effects: Vec<EffectState>,
    /// The factor and the pan that the user has set.
    gain: f32,
    pan: f32,
    audible: bool,
    gain_automation: Option<AutomationLane>,
    pan_automation: Option<AutomationLane>,
    /// With the slots of effects and the IDs of their parameters.
    param_automation: Vec<(u32, u32, AutomationLane)>,
    /// The factors for the left and right side at the end of the last block.
    gains: [f32; 2],
    /// The factors to reach with the next block.
    target_gains: [f32; 2],
    levels: [f32; 2],
    /// The output of the effects, and later that of the whole strip. Interleaved stereo,
    /// [`MAX_BLOCK_FRAMES`] long.
    output: Vec<f32>,
    /// By how many samples the sound is late when it gets to the first effect.
    latency_before: usize,
    /// Where `output` waits for other paths, and the way from there to the master. See [`compensation`].
    line: DelayLine,
    tap: Tap,
}

impl StripState {
    fn new(id: StripId, gain: f32, pan: f32, audible: bool, arrangement: &Arrangement) -> Self {
        let lanes = arrangement.automation.iter();
        let params = lanes.filter(|lane| lane.is_active()).filter_map(|lane| {
            let (place, param_id) = lane.target.plugin_param()?;
            (place.strip == id).then(|| (place.slot, param_id, lane.clone()))
        });
        let effects = arrangement.effects(id).iter();
        let effects = effects.map(|effect| EffectState::new(effect.slot, effect.bypass));
        let mut strip = Self {
            id,
            effects: effects.collect(),
            gain,
            pan,
            audible,
            gain_automation: active_lane(arrangement, AutomationTarget::gain(id)),
            pan_automation: active_lane(arrangement, AutomationTarget::pan(id)),
            param_automation: params.collect(),
            gains: [0.0; 2],
            target_gains: [0.0; 2],
            levels: [0.0; 2],
            output: vec![0.0; MAX_BLOCK_FRAMES * 2],
            latency_before: 0,
            line: DelayLine::default(),
            tap: Tap::new(0),
        };
        strip.gains = strip.gains_at(None);
        strip.target_gains = strip.gains;
        strip
    }

    /// The factors for the left and right side at a beat, or those that the user has set.
    fn gains_at(&self, beat: Option<f64>) -> [f32; 2] {
        if !self.audible {
            return [0.0; 2];
        }
        let value = |lane: &Option<AutomationLane>| lane.as_ref()?.value_at(beat?);
        let gain = value(&self.gain_automation).map_or(self.gain, |db| db_to_gain(db as f32));
        let pan = value(&self.pan_automation).map_or(self.pan, |pan| pan as f32);
        match self.id {
            StripId::Track(_) | StripId::Instrument(_) => side_gains(gain, pan),
            StripId::Bus(_) => balance_gains(gain, pan),
        }
    }

    /// By how many samples all effects together delay the sound, also those that are bypassed.
    fn effects_latency(&self) -> usize {
        let latencies = self.effects.iter().map(|effect| effect.latency);
        latencies.fold(0, usize::saturating_add)
    }

    /// Lets the sound wait on its way to the master. Returns for how long.
    fn wait(&mut self, delay: usize) -> usize {
        self.tap = Tap::new(delay);
        delay
    }

    /// Whether the same plugins delay the sound, in the same order. Otherwise, it goes on somewhere else.
    fn has_same_delays(&self, other: &Self) -> bool {
        self.delays().eq(other.delays())
    }

    /// The instances and latencies of all plugins that matter to that.
    fn delays(&self) -> impl Iterator<Item = (Option<u64>, usize)> {
        let effects = self.effects.iter();
        let effects = effects.filter(|effect| effect.latency > 0 || effect.is_restarting);
        effects.map(|effect| {
            let instance = effect.plugin.as_ref().map(|plugin| plugin.instance);
            (instance, effect.latency)
        })
    }

    /// Evaluates the automation for the next block. See the [module](self).
    fn automate(&mut self, clock: &Clock, frames: usize) {
        if self.gain_automation.is_some() || self.pan_automation.is_some() {
            let latency = self.latency_before.saturating_add(self.effects_latency());
            let time = clock.block(latency);
            self.target_gains = self.gains_at(time.end);
            if time.jumped {
                self.gains = self.gains_at(time.start);
            }
        }
        let mut latency = self.latency_before;
        for effect in &mut self.effects {
            let delay = latency;
            latency = latency.saturating_add(effect.latency);
            let slot = effect.slot;
            let lanes = self.param_automation.iter();
            let lanes = lanes.filter(|(of, ..)| *of == slot);
            let count = lanes.clone().count();
            let Some(processor) = effect.processor_mut().filter(|_| count > 0) else {
                continue;
            };
            if !clock.is_playing(delay) {
                continue;
            }
            let interval = event_interval(count, frames);
            let mut offset = 0;
            while offset < frames {
                let beat = clock.beat_at(offset, delay);
                for (_, param_id, lane) in lanes.clone() {
                    let value = beat.and_then(|beat| lane.value_at(beat));
                    processor.automate(*param_id, offset, value);
                }
                offset += interval;
            }
        }
    }

    /// See [`ArrangementSnapshot::take_over`]. `is_new` is whether the sound is another one because of its
    /// delays, and `reads` whether somebody else needs what waits. Returns whether the delay is about to
    /// change.
    fn take_over(&mut self, old: &mut Self, is_new: bool, reads: bool) -> bool {
        self.gains = old.gains;
        self.levels = old.levels;
        for effect in &mut self.effects {
            effect.take_over(&mut old.effects);
        }
        let has_changed = self.tap.take_over(&old.tap, is_new);
        self.line
            .take_over(&mut old.line, reads || self.tap.waits());
        has_changed
    }

    fn effect_mut(&mut self, slot: u32) -> Option<&mut EffectState> {
        self.effects.iter_mut().find(|effect| effect.slot == slot)
    }

    /// Sends the next block through all effects, to `output`. `dry` is room for as much as `output`.
    fn process(&mut self, sound: Sound, frames: usize, dry: &mut [f32]) {
        let (Some(output), Some(dry)) =
            (self.output.get_mut(..frames * 2), dry.get_mut(..frames * 2))
        else {
            return;
        };
        match sound {
            Sound::Stereo(sound) => copy(sound, output),
            Sound::Mono(sound) => {
                for (sides, sample) in output.as_chunks_mut::<2>().0.iter_mut().zip(sound) {
                    sides.fill(*sample);
                }
            }
        }
        // What the first one gets may have a single side, which it can make use of.
        let mut first = Some(sound);
        for effect in &mut self.effects {
            let is_silent = effect.is_restarting && !effect.bypass;
            let Some(processor) = effect.processor_mut() else {
                if is_silent {
                    output.fill(0.0);
                    first = None;
                }
                continue;
            };
            copy(output, dry);
            match first.take() {
                Some(Sound::Mono(sound)) => processor.process(sound, output),
                _ => processor.process_stereo(dry, output),
            }
            effect.mix(dry, output);
        }
    }

    /// Applies gain and pan to `output`, lets it wait, measures it, and adds it to `master`.
    fn finish(&mut self, level_fall: f32, timing: Timing, master: &mut [f32]) {
        let (master, _) = master.as_chunks_mut::<2>();
        let output = self.output.get_mut(..master.len() * 2);
        let (output, _) = output.unwrap_or_default().as_chunks_mut::<2>();
        // A sudden change would be heard as a click.
        let [mut left, mut right] = self.gains;
        let step = 1.0 / master.len().max(1) as f32;
        let [left_target, right_target] = self.target_gains;
        let left_step = (left_target - left) * step;
        let right_step = (right_target - right) * step;
        for sides in output.iter_mut() {
            left += left_step;
            right += right_step;
            for (sample, gain) in sides.iter_mut().zip([left, right]) {
                *sample *= gain;
            }
        }
        self.gains = self.target_gains;
        self.line.write(output);
        let mut peaks = [0.0_f32; 2];
        self.tap.read(&self.line, output, timing, |frame, sides| {
            let Some(sums) = master.get_mut(frame) else {
                return;
            };
            for ((sum, sample), peak) in sums.iter_mut().zip(sides).zip(&mut peaks) {
                *sum += sample;
                *peak = peak.max(sample.abs());
            }
        });
        for (level, peak) in self.levels.iter_mut().zip(peaks) {
            *level = peak.max(*level - level_fall);
        }
    }
}

/// A number that changes if the clips of a track do in any way that matters for playing: which
/// ones there are, when they begin and end, what they play, and their notes. Everything is
/// counted in samples, so this includes the tempo.
fn contents(
    arrangement: &Arrangement,
    track_id: u64,
    notes: &[NoteEvent],
    to_samples: impl Fn(f64) -> usize,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    let clips = arrangement.all_clips();
    for clip in clips.filter(|clip| clip.track_id() == track_id) {
        let audio = match clip {
            ClipRef::Audio(clip) => Some((clip.source_id, clip.offset_samples)),
            ClipRef::Midi(_) => None,
        };
        let ends = [clip.start_beat(), clip.end_beat()].map(&to_samples);
        (clip.id(), ends, audio).hash(&mut hasher);
    }
    notes.hash(&mut hasher);
    hasher.finish()
}

struct TrackState {
    strip: StripState,
    clips: Vec<ClipState>,
    /// Whether it gets what MIDI devices send.
    takes_midi: bool,
    /// Whether the audio input can be heard through it.
    monitors: bool,
    /// The factor for the audio input at the end of the last block.
    monitor_gain: f32,
    instrument: Option<InstrumentState>,
    /// By how many samples its sound comes later than its notes.
    instrument_latency: usize,
    /// With the IDs of the instrument's parameters.
    instrument_automation: Vec<(u32, AutomationLane)>,
    /// What the instrument plays, in the order of samples.
    notes: Vec<NoteEvent>,
    /// See [`contents`]. Only for tracks with an instrument.
    contents: u64,
    sends: Vec<SendState>,
    /// The sum of the clips and the audio input. Mono, [`MAX_BLOCK_FRAMES`] long.
    input: Vec<f32>,
}

impl TrackState {
    fn new(
        track: &Track,
        arrangement: &Arrangement,
        clips: Vec<ClipState>,
        sends: Vec<SendState>,
    ) -> Self {
        let id = StripId::Track(track.id);
        let audible = arrangement.is_audible(track);
        Self {
            strip: StripState::new(id, track.gain, track.pan, audible, arrangement),
            clips,
            takes_midi: track.takes_midi(),
            monitors: track.monitors_input(),
            // The first block fades in.
            monitor_gain: 0.0,
            instrument: None,
            instrument_latency: 0,
            instrument_automation: Vec::new(),
            notes: Vec::new(),
            contents: 0,
            sends,
            input: vec![0.0; MAX_BLOCK_FRAMES],
        }
    }

    /// By how many samples the sound is late after all effects.
    fn latency(&self) -> usize {
        self.instrument_latency
            .saturating_add(self.strip.effects_latency())
    }

    /// Whether the sound goes on in the same way in the next snapshot, as far as delays are concerned.
    fn leads_to(&self, next: &Self) -> bool {
        let late = |track: &Self| {
            let instrument = track.instrument.as_ref().map(InstrumentState::instance);
            instrument.filter(|_| track.instrument_latency > 0)
        };
        self.instrument_latency == next.instrument_latency
            && late(self) == late(next)
            && self.strip.has_same_delays(&next.strip)
    }

    /// Adds the track's next block to `master`, and to the inputs of the `buses` that it sends
    /// to. `live` is the audio input. See [`StripState::process`] for `dry`.
    #[expect(
        clippy::too_many_arguments,
        reason = "all of these are part of a block"
    )]
    fn render(
        &mut self,
        segments: Segments,
        clock: &Clock,
        live: &[f32],
        level_fall: f32,
        timing: Timing,
        dry: &mut [f32],
        buses: &mut [BusState],
        master: &mut [f32],
    ) {
        let frames = master.len() / 2;
        self.strip.automate(clock, frames);
        let Some(input) = self.input.get_mut(..frames) else {
            return;
        };
        input.fill(0.0);
        for segment in segments {
            for clip in &self.clips {
                clip.add_to(segment, input);
            }
        }
        // A sudden change would be heard as a click.
        let target = if self.monitors { 1.0 } else { 0.0 };
        if self.monitor_gain != 0.0 || self.monitors {
            let step = (target - self.monitor_gain) / frames.max(1) as f32;
            let mut gain = self.monitor_gain;
            for (sum, sample) in input.iter_mut().zip(live) {
                gain += step;
                *sum += sample * gain;
            }
            self.monitor_gain = target;
        }
        let sound = self.instrument.as_mut().and_then(|instrument| {
            instrument.automate(clock, frames, &self.instrument_automation);
            instrument.render(input, segments, &self.notes)
        });
        // An instrument has both sides, unlike clips.
        let sound = sound.map_or(Sound::Mono(input), Sound::Stereo);
        self.strip.process(sound, frames, dry);
        self.strip.finish(level_fall, timing, master);

        let StripState { output, line, .. } = &self.strip;
        let output = output.get(..frames * 2).unwrap_or_default();
        for send in &mut self.sends {
            send.automate(clock);
            if let Some(bus) = buses.get_mut(send.bus) {
                send.add_to(line, output, timing, &mut bus.input);
            }
        }
    }
}

struct SendState {
    bus_id: u64,
    /// Where the bus is among those of the same snapshot.
    bus: usize,
    /// The factor that the user has set.
    manual_gain: f32,
    /// `None` if the send is turned off as well.
    automation: Option<AutomationLane>,
    /// The factor at the end of the last block.
    gain: f32,
    /// The factor to reach with the next block.
    target_gain: f32,
    /// Where the sound of the track is taken, after it has waited for that of others. By how many samples it
    /// is late then.
    tap: Tap,
    latency: usize,
}

impl SendState {
    fn new(send: &Send, bus: usize, automation: Option<AutomationLane>) -> Self {
        Self {
            bus_id: send.bus_id,
            bus,
            manual_gain: send.gain(),
            automation: automation.filter(|_| send.enabled),
            gain: send.gain(),
            target_gain: send.gain(),
            tap: Tap::new(0),
            latency: 0,
        }
    }

    /// Evaluates the automation for the next block. See the [module](self).
    fn automate(&mut self, clock: &Clock) {
        let Some(lane) = &self.automation else {
            return;
        };
        let gain = |beat: Option<f64>| match beat.and_then(|beat| lane.value_at(beat)) {
            Some(db) => db_to_gain(db as f32),
            None => self.manual_gain,
        };
        let time = clock.block(self.latency);
        self.target_gain = gain(time.end);
        if time.jumped {
            self.gain = gain(time.start);
        }
    }

    /// Adds the output of a track, which is also in its `line`, to the input of the bus. Both are interleaved
    /// stereo.
    fn add_to(&mut self, line: &DelayLine, output: &[f32], timing: Timing, input: &mut [f32]) {
        let (output, _) = output.as_chunks::<2>();
        let (input, _) = input.as_chunks_mut::<2>();
        let (mut gain, target) = (self.gain, self.target_gain);
        let step = (target - gain) / output.len().max(1) as f32;
        let is_silent = gain == 0.0 && target == 0.0;
        // Also if nothing can be heard, because its delay may be changing.
        self.tap.read(line, output, timing, |frame, sides| {
            let Some(sums) = input.get_mut(frame).filter(|_| !is_silent) else {
                return;
            };
            gain += step;
            for (sum, sample) in sums.iter_mut().zip(sides) {
                *sum += sample * gain;
            }
        });
        self.gain = target;
    }
}

struct BusState {
    strip: StripState,
    /// The sum of the sends. Interleaved stereo, [`MAX_BLOCK_FRAMES`] long.
    input: Vec<f32>,
}

impl BusState {
    fn new(bus: &Bus, arrangement: &Arrangement) -> Self {
        let (id, gain) = (StripId::Bus(bus.id), db_to_gain(bus.gain_db));
        let audible = arrangement.is_bus_audible(bus);
        Self {
            strip: StripState::new(id, gain, bus.pan, audible, arrangement),
            input: vec![0.0; MAX_BLOCK_FRAMES * 2],
        }
    }

    /// Adds the bus's next block to `master`, once all tracks have been rendered.
    fn render(
        &mut self,
        clock: &Clock,
        level_fall: f32,
        timing: Timing,
        dry: &mut [f32],
        master: &mut [f32],
    ) {
        self.strip.automate(clock, master.len() / 2);
        let Some(input) = self.input.get(..master.len()) else {
            return;
        };
        self.strip
            .process(Sound::Stereo(input), master.len() / 2, dry);
        self.strip.finish(level_fall, timing, master);
    }
}

/// Copies as much as there is room for. Both are equally long, but `copy_from_slice` would panic if
/// that ever changed.
fn copy(from: &[f32], to: &mut [f32]) {
    for (to, from) in to.iter_mut().zip(from) {
        *to = *from;
    }
}

/// The factors for the left and right side of a track. The pan has constant power: the squares
/// of both always add up to that of the gain, so a track sounds equally loud in every
/// position. In the centre, each side is 3 dB down.
fn side_gains(gain: f32, pan: f32) -> [f32; 2] {
    let angle = (pan + 1.0) * FRAC_PI_4;
    [gain * angle.cos(), gain * angle.sin()]
}

/// The same curve for a bus, but 3 dB higher. Its sound is stereo already and has gone through
/// the pan of a track, so in the centre it passes unchanged.
fn balance_gains(gain: f32, pan: f32) -> [f32; 2] {
    side_gains(gain * SQRT_2, pan)
}

struct ClipState {
    samples: Arc<Vec<f32>>,
    /// Where in `samples` it begins.
    offset: usize,
    /// Where in the arrangement it begins.
    start: usize,
    frames: usize,
}

impl ClipState {
    /// Adds the part of the clip that falls into `segment`.
    fn add_to(&self, segment: Segment, block: &mut [f32]) {
        let Some(overlap) = overlap(self.start, self.frames, segment.start, segment.frames) else {
            return;
        };
        let to = segment.offset + overlap.in_second;
        let from = self.offset + overlap.in_first;
        if let (Some(to), Some(from)) = (
            block.get_mut(to..to + overlap.frames),
            self.samples.get(from..from + overlap.frames),
        ) {
            for (to, from) in to.iter_mut().zip(from) {
                *to += from;
            }
        }
    }
}

/// The part that two stretches of time have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Overlap {
    /// Where it begins, counted from the beginning of either stretch.
    in_first: usize,
    in_second: usize,
    frames: usize,
}

fn overlap(start: usize, frames: usize, start2: usize, frames2: usize) -> Option<Overlap> {
    let from = start.max(start2);
    let to = start
        .saturating_add(frames)
        .min(start2.saturating_add(frames2));
    (from < to).then(|| Overlap {
        in_first: from - start,
        in_second: from - start2,
        frames: to - from,
    })
}

/// A stretch of the arrangement that is played without a jump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Segment {
    /// Where in the arrangement it begins.
    start: usize,
    /// Where in the block it begins.
    offset: usize,
    frames: usize,
}

/// Divides a block wherever the loop starts over.
#[derive(Debug, Clone, Copy)]
struct Segments {
    position: usize,
    offset: usize,
    remaining: usize,
    /// The end has to be after the start.
    loop_range: Option<(usize, usize)>,
}

impl Iterator for Segments {
    type Item = Segment;

    fn next(&mut self) -> Option<Segment> {
        if self.remaining == 0 {
            return None;
        }
        let mut frames = self.remaining;
        if let Some((start, end)) = self.loop_range {
            if self.position >= end {
                self.position = start;
            }
            frames = frames.min(end - self.position);
        }
        let segment = Segment {
            start: self.position,
            offset: self.offset,
            frames,
        };
        self.position = self.position.saturating_add(frames);
        self.offset += frames;
        self.remaining -= frames;
        Some(segment)
    }
}

#[cfg(test)]
mod latency_tests;
#[cfg(test)]
mod tests;
