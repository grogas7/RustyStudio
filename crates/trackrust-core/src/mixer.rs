//! The mixer: tracks, buses and the sends between them, and how they are rendered.
//!
//! ```text
//!  clips ─▶ track plugin ─▶ gain ─▶ pan ─▶ meter ──┬─────────────────────────▶ master
//!                                                  └▶ send level ─▶ bus         ▲
//!                                                                    │          │
//!                                    bus plugin ◀────────────────────┘          │
//!                                        └─▶ gain ─▶ pan ─▶ meter ──────────────┘
//! ```
//!
//! Every track and every bus goes to the master, whose gain and limiter are in
//! [`master`](crate::master). Buses do not send to each other, so it is enough to render all
//! tracks first and then all buses. [`model`] has the rules for mute and solo, and the limits.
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
//!   see [`ArrangementSnapshot::take_over`]: plugins, which keep their sound, the current
//!   gains, which fade to the new ones, and the state of the limiter. A plugin that the new
//!   snapshot does not want stays in the old one and so finds its way back to the control
//!   thread, which closes it.
//!
//! So a plugin is never created again because something else has changed: whatever happens to
//! faders, sends or other strips, the same instance goes along from one snapshot to the next.
//!
//! The queues are in `trackrust-io`, together with the audio device.

pub mod model;

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_4, SQRT_2};
use std::fmt;
use std::sync::Arc;

use crate::arrangement::{Arrangement, Clip, DEFAULT_BPM, Track, beats_to_samples};
use crate::master::{Master, MasterChain};
use crate::plugin::PluginProcessor;

pub use model::{
    Bus, MAX_BUSES, MAX_DB, MAX_SENDS_PER_TRACK, MAX_SENDS_TOTAL, MAX_TRACKS, MixerError,
    SILENCE_DB, Send, StripId, db_to_gain, gain_to_db,
};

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

/// Checks that every clip can be played on a device with this sample rate.
pub fn check_sample_rate(clips: &[Clip], device: u32) -> Result<(), SampleRateMismatch> {
    match clips.iter().find(|clip| clip.sample_rate != device) {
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
    /// The first sample to repeat, and the one after the last.
    loop_range: Option<(usize, usize)>,
    bpm: f64,
    selected: Option<StripId>,
    /// How much of a displayed level is lost per frame.
    level_fall: f32,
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
                    .filter(|clip| clip.track_id == track.id)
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
                    Some(SendState::new(send, bus))
                });
                let audible = arrangement.is_audible(track);
                TrackState::new(track, audible, clips, sends.collect())
            })
            .collect();
        let buses = arrangement.buses.iter();
        let buses = buses.map(|bus| BusState::new(bus, arrangement.is_bus_audible(bus)));
        Ok(Self {
            tracks,
            buses: buses.collect(),
            master: MasterChain::new(arrangement.master, sample_rate),
            loop_range: arrangement
                .effective_loop()
                .map(|range| (to_samples(range.start), to_samples(range.end)))
                .filter(|(start, end)| start < end),
            bpm: arrangement.bpm,
            selected: None,
            level_fall: 1.0 / (LEVEL_FALL_SECONDS * sample_rate.max(1) as f32),
        })
    }

    /// An arrangement without anything in it.
    pub fn empty() -> Self {
        Self {
            tracks: Vec::new(),
            buses: Vec::new(),
            master: MasterChain::new(Master::default(), 0),
            loop_range: None,
            bpm: DEFAULT_BPM,
            selected: None,
            level_fall: 1.0,
        }
    }

    /// The track or bus whose plugin [`selected_plugin`](Self::selected_plugin) returns.
    pub fn set_selected(&mut self, strip: Option<StripId>) {
        self.selected = strip;
    }

    /// Puts a plugin on a track or bus. `instance` tells loaded plugins apart. If the audio
    /// thread already has it from an earlier snapshot, there is no `processor` to pass.
    pub fn set_plugin(
        &mut self,
        strip: StripId,
        instance: u64,
        processor: Option<Box<PluginProcessor>>,
    ) {
        if let Some(strip) = self.strip_mut(strip) {
            strip.plugin = Some(PluginState {
                instance,
                processor: Exclusive(processor),
            });
        }
    }

    /// Takes out every plugin, with its instance number.
    pub fn take_plugins(&mut self) -> Vec<(u64, Box<PluginProcessor>)> {
        self.strips_mut()
            .filter_map(|strip| strip.plugin.as_mut())
            .filter_map(|plugin| Some((plugin.instance, plugin.processor.get_mut().take()?)))
            .collect()
    }

    fn strips_mut(&mut self) -> impl Iterator<Item = &mut StripState> {
        let tracks = self.tracks.iter_mut().map(|track| &mut track.strip);
        tracks.chain(self.buses.iter_mut().map(|bus| &mut bus.strip))
    }

    fn strip_mut(&mut self, id: StripId) -> Option<&mut StripState> {
        self.strips_mut().find(|strip| strip.id == id)
    }

    /// Continues where `previous` left off. Moves the plugins over that this snapshot wants,
    /// and stops the others.
    ///
    /// Runs on the audio thread: it does not allocate, free, lock, perform I/O or panic.
    pub fn take_over(&mut self, previous: &mut Self) {
        for track in &mut self.tracks {
            let known = |old: &&mut TrackState| old.strip.id == track.strip.id;
            if let Some(old) = previous.tracks.iter_mut().find(known) {
                track.strip.take_over(&mut old.strip);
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
                bus.strip.take_over(&mut old.strip);
            }
        }
        self.master.take_over(&previous.master);
        previous.stop_plugins();
    }

    /// Tells the plugins that no more blocks will follow for now. To be called on the audio
    /// thread before giving the snapshot back.
    pub fn stop_plugins(&mut self) {
        for strip in self.strips_mut() {
            if let Some(processor) = strip.processor_mut() {
                processor.stop();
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
        master.fill(0.0);
        let frames = master.len() / 2;
        let mut segments = Segments {
            position: transport.position,
            offset: 0,
            remaining: if transport.playing { frames } else { 0 },
            loop_range: self.loop_range.filter(|_| transport.looping),
        };
        let fall = self.level_fall * frames as f32;
        for bus in &mut self.buses {
            bus.input.fill(0.0);
        }
        for track in &mut self.tracks {
            track.render(segments, fall, &mut self.buses, master);
        }
        for bus in &mut self.buses {
            bus.render(fall, master);
        }
        self.master.process(master, fall);
        // Goes through the segments once more to see where they end.
        while segments.next().is_some() {}
        segments.position
    }

    pub fn bpm(&self) -> f64 {
        self.bpm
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

    /// The selected track or bus and its plugin, if it has one.
    pub fn selected_plugin(&mut self) -> Option<(StripId, &PluginProcessor)> {
        let selected = self.selected?;
        Some((selected, self.strip_mut(selected)?.processor_mut()?))
    }
}

struct PluginState {
    instance: u64,
    /// `None` until the snapshot has taken it over from the previous one.
    processor: Exclusive<Option<Box<PluginProcessor>>>,
}

/// A value that can only be reached by whoever has exclusive access to it.
///
/// An `Arc` may only move to another thread if its contents can be shared between threads.
/// Plugin processors cannot, but there is nothing that a shared reference to this would allow.
struct Exclusive<T>(T);

// SAFETY: `&Exclusive` gives no access to the value at all.
unsafe impl<T> Sync for Exclusive<T> {}

impl<T> Exclusive<T> {
    fn get_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

/// What tracks and buses have in common: a plugin, gain and pan, and the way to the master.
struct StripState {
    id: StripId,
    plugin: Option<PluginState>,
    /// The factors for the left and right side at the end of the last block.
    gains: [f32; 2],
    /// The factors to reach with the next block.
    target_gains: [f32; 2],
    levels: [f32; 2],
    /// The output of the plugin, and later that of the whole strip. Interleaved stereo,
    /// [`MAX_BLOCK_FRAMES`] long.
    output: Vec<f32>,
}

impl StripState {
    fn new(id: StripId, gains: [f32; 2]) -> Self {
        Self {
            id,
            plugin: None,
            gains,
            target_gains: gains,
            levels: [0.0; 2],
            output: vec![0.0; MAX_BLOCK_FRAMES * 2],
        }
    }

    /// See [`ArrangementSnapshot::take_over`].
    fn take_over(&mut self, old: &mut Self) {
        self.gains = old.gains;
        self.levels = old.levels;
        if let (Some(plugin), Some(old)) = (&mut self.plugin, &mut old.plugin)
            && plugin.instance == old.instance
            && plugin.processor.get_mut().is_none()
        {
            std::mem::swap(plugin.processor.get_mut(), old.processor.get_mut());
        }
    }

    fn processor_mut(&mut self) -> Option<&mut PluginProcessor> {
        self.plugin.as_mut()?.processor.get_mut().as_deref_mut()
    }

    /// Applies gain and pan to `output`, measures it, and adds it to `master`.
    fn finish(&mut self, level_fall: f32, master: &mut [f32]) {
        let (master, _) = master.as_chunks_mut::<2>();
        let (output, _) = self.output.as_chunks_mut::<2>();
        // A sudden change would be heard as a click.
        let [mut left, mut right] = self.gains;
        let step = 1.0 / master.len().max(1) as f32;
        let left_step = (self.target_gains[0] - left) * step;
        let right_step = (self.target_gains[1] - right) * step;
        let mut peaks = [0.0_f32; 2];
        for (sum, sides) in master.iter_mut().zip(output) {
            left += left_step;
            right += right_step;
            let gains = [left, right];
            for (((sum, sample), gain), peak) in
                sum.iter_mut().zip(sides).zip(gains).zip(&mut peaks)
            {
                *sample *= gain;
                *sum += *sample;
                *peak = peak.max(sample.abs());
            }
        }
        self.gains = self.target_gains;
        for (level, peak) in self.levels.iter_mut().zip(peaks) {
            *level = peak.max(*level - level_fall);
        }
    }
}

struct TrackState {
    strip: StripState,
    clips: Vec<ClipState>,
    sends: Vec<SendState>,
    /// The sum of the clips. Mono, [`MAX_BLOCK_FRAMES`] long.
    input: Vec<f32>,
}

impl TrackState {
    fn new(track: &Track, audible: bool, clips: Vec<ClipState>, sends: Vec<SendState>) -> Self {
        let gain = if audible { track.gain } else { 0.0 };
        Self {
            strip: StripState::new(StripId::Track(track.id), side_gains(gain, track.pan)),
            clips,
            sends,
            input: vec![0.0; MAX_BLOCK_FRAMES],
        }
    }

    /// Adds the track's next block to `master`, and to the inputs of the `buses` that it sends
    /// to.
    fn render(
        &mut self,
        segments: Segments,
        level_fall: f32,
        buses: &mut [BusState],
        master: &mut [f32],
    ) {
        let frames = master.len() / 2;
        let (Some(input), Some(output)) = (
            self.input.get_mut(..frames),
            self.strip.output.get_mut(..frames * 2),
        ) else {
            return;
        };
        input.fill(0.0);
        for segment in segments {
            for clip in &self.clips {
                clip.add_to(segment, input);
            }
        }
        let plugin = self.strip.plugin.as_mut();
        if let Some(processor) = plugin.and_then(|plugin| plugin.processor.get_mut().as_mut()) {
            processor.process(input, output);
        } else {
            for (sides, sample) in output.as_chunks_mut::<2>().0.iter_mut().zip(input.iter()) {
                sides.fill(*sample);
            }
        }
        self.strip.finish(level_fall, master);

        let output = self.strip.output.get(..frames * 2).unwrap_or_default();
        for send in &mut self.sends {
            if let Some(bus) = buses.get_mut(send.bus) {
                send.add_to(output, &mut bus.input);
            }
        }
    }
}

struct SendState {
    bus_id: u64,
    /// Where the bus is among those of the same snapshot.
    bus: usize,
    /// The factor at the end of the last block.
    gain: f32,
    /// The factor to reach with the next block.
    target_gain: f32,
}

impl SendState {
    fn new(send: &Send, bus: usize) -> Self {
        Self {
            bus_id: send.bus_id,
            bus,
            gain: send.gain(),
            target_gain: send.gain(),
        }
    }

    /// Adds the output of a track to the input of the bus. Both are interleaved stereo.
    fn add_to(&mut self, output: &[f32], input: &mut [f32]) {
        if self.gain == 0.0 && self.target_gain == 0.0 {
            return;
        }
        let (output, _) = output.as_chunks::<2>();
        let (input, _) = input.as_chunks_mut::<2>();
        let step = (self.target_gain - self.gain) / output.len().max(1) as f32;
        for (sums, sides) in input.iter_mut().zip(output) {
            self.gain += step;
            for (sum, sample) in sums.iter_mut().zip(sides) {
                *sum += sample * self.gain;
            }
        }
        self.gain = self.target_gain;
    }
}

struct BusState {
    strip: StripState,
    /// The sum of the sends. Interleaved stereo, [`MAX_BLOCK_FRAMES`] long.
    input: Vec<f32>,
}

impl BusState {
    fn new(bus: &Bus, audible: bool) -> Self {
        let gain = if audible {
            db_to_gain(bus.gain_db)
        } else {
            0.0
        };
        Self {
            strip: StripState::new(StripId::Bus(bus.id), balance_gains(gain, bus.pan)),
            input: vec![0.0; MAX_BLOCK_FRAMES * 2],
        }
    }

    /// Adds the bus's next block to `master`, once all tracks have been rendered.
    fn render(&mut self, level_fall: f32, master: &mut [f32]) {
        let (Some(input), Some(output)) = (
            self.input.get(..master.len()),
            self.strip.output.get_mut(..master.len()),
        ) else {
            return;
        };
        let plugin = self.strip.plugin.as_mut();
        if let Some(processor) = plugin.and_then(|plugin| plugin.processor.get_mut().as_mut()) {
            processor.process_stereo(input, output);
        } else {
            output.copy_from_slice(input);
        }
        self.strip.finish(level_fall, master);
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
mod tests;
