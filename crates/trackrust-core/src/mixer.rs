//! Renders an arrangement: every track's clips through its plugin, gain and pan, summed to
//! stereo, and the sum through the [master](crate::master).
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
//!   gains, which fade to the new ones, and the state of the limiter. A plugin that the new snapshot does not want stays in
//!   the old one and so finds its way back to the control thread, which closes it.
//!
//! The queues are in `trackrust-io`, together with the audio device.

use std::collections::HashMap;
use std::f32::consts::FRAC_PI_4;
use std::fmt;
use std::sync::Arc;

use crate::arrangement::{Arrangement, Clip, DEFAULT_BPM, Track, beats_to_samples};
use crate::master::{Master, MasterChain};
use crate::plugin::PluginProcessor;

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
    master: MasterChain,
    /// The first sample to repeat, and the one after the last.
    loop_range: Option<(usize, usize)>,
    bpm: f64,
    selected: Option<u64>,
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
                TrackState::new(track, arrangement.is_audible(track), clips)
            })
            .collect();
        Ok(Self {
            tracks,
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
            master: MasterChain::new(Master::default(), 0),
            loop_range: None,
            bpm: DEFAULT_BPM,
            selected: None,
            level_fall: 1.0,
        }
    }

    /// The track whose plugin [`selected_plugin`](Self::selected_plugin) returns.
    pub fn set_selected(&mut self, track_id: Option<u64>) {
        self.selected = track_id;
    }

    /// Puts a plugin on a track. `instance` tells loaded plugins apart. If the audio thread
    /// already has it from an earlier snapshot, there is no `processor` to pass.
    pub fn set_plugin(
        &mut self,
        track_id: u64,
        instance: u64,
        processor: Option<Box<PluginProcessor>>,
    ) {
        if let Some(track) = self.tracks.iter_mut().find(|track| track.id == track_id) {
            track.plugin = Some(PluginState {
                instance,
                processor: Exclusive(processor),
            });
        }
    }

    /// Takes out every plugin, with its instance number.
    pub fn take_plugins(&mut self) -> Vec<(u64, Box<PluginProcessor>)> {
        self.tracks
            .iter_mut()
            .filter_map(|track| track.plugin.as_mut())
            .filter_map(|plugin| Some((plugin.instance, plugin.processor.get_mut().take()?)))
            .collect()
    }

    /// Continues where `previous` left off. Moves the plugins over that this snapshot wants,
    /// and stops the others.
    ///
    /// Runs on the audio thread: it does not allocate, free, lock, perform I/O or panic.
    pub fn take_over(&mut self, previous: &mut Self) {
        for track in &mut self.tracks {
            let known = |old: &&mut TrackState| old.id == track.id;
            let Some(old) = previous.tracks.iter_mut().find(known) else {
                continue;
            };
            track.gains = old.gains;
            track.level = old.level;
            if let (Some(plugin), Some(old)) = (&mut track.plugin, &mut old.plugin)
                && plugin.instance == old.instance
                && plugin.processor.get_mut().is_none()
            {
                std::mem::swap(plugin.processor.get_mut(), old.processor.get_mut());
            }
        }
        self.master.take_over(&previous.master);
        previous.stop_plugins();
    }

    /// Tells the plugins that no more blocks will follow for now. To be called on the audio
    /// thread before giving the snapshot back.
    pub fn stop_plugins(&mut self) {
        for track in &mut self.tracks {
            if let Some(processor) = track.processor_mut() {
                processor.stop();
            }
        }
    }

    /// Renders the next block to `master`, which is interleaved stereo and holds at most
    /// [`MAX_BLOCK_FRAMES`]. Returns the position that follows.
    ///
    /// While not playing, tracks still run on silence, so that reverbs ring out and plugins
    /// respond to their parameters.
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
        for track in &mut self.tracks {
            track.render(segments, fall, master);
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

    /// The current level of each track, after its gain and pan.
    pub fn levels(&self) -> impl Iterator<Item = f32> {
        self.tracks.iter().map(|track| track.level)
    }

    /// The master with its levels and what its limiter does.
    pub fn master(&self) -> &MasterChain {
        &self.master
    }

    /// The selected track and its plugin, if it has one.
    pub fn selected_plugin(&mut self) -> Option<(u64, &PluginProcessor)> {
        let selected = self.selected?;
        let track = self.tracks.iter_mut().find(|track| track.id == selected)?;
        Some((selected, track.processor_mut()?))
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

struct TrackState {
    id: u64,
    clips: Vec<ClipState>,
    plugin: Option<PluginState>,
    /// The factors for the left and right side at the end of the last block.
    gains: (f32, f32),
    /// The factors to reach with the next block.
    target_gains: (f32, f32),
    level: f32,
    /// The sum of the clips. Mono, [`MAX_BLOCK_FRAMES`] long.
    input: Vec<f32>,
    /// The output of the plugin. Interleaved stereo, [`MAX_BLOCK_FRAMES`] long.
    output: Vec<f32>,
}

impl TrackState {
    fn new(track: &Track, audible: bool, clips: Vec<ClipState>) -> Self {
        let gains = if audible {
            side_gains(track.gain, track.pan)
        } else {
            (0.0, 0.0)
        };
        Self {
            id: track.id,
            clips,
            plugin: None,
            gains,
            target_gains: gains,
            level: 0.0,
            input: vec![0.0; MAX_BLOCK_FRAMES],
            output: vec![0.0; MAX_BLOCK_FRAMES * 2],
        }
    }

    fn processor_mut(&mut self) -> Option<&mut PluginProcessor> {
        self.plugin.as_mut()?.processor.get_mut().as_deref_mut()
    }

    /// Adds the track's next block to `master`.
    fn render(&mut self, segments: Segments, level_fall: f32, master: &mut [f32]) {
        let frames = master.len() / 2;
        let (Some(input), Some(output)) = (
            self.input.get_mut(..frames),
            self.output.get_mut(..frames * 2),
        ) else {
            return;
        };
        input.fill(0.0);
        for segment in segments {
            for clip in &self.clips {
                clip.add_to(segment, input);
            }
        }
        let plugin = self.plugin.as_mut();
        if let Some(processor) = plugin.and_then(|plugin| plugin.processor.get_mut().as_mut()) {
            processor.process(input, output);
        } else {
            for (sides, sample) in output.as_chunks_mut::<2>().0.iter_mut().zip(input.iter()) {
                sides.fill(*sample);
            }
        }

        // A sudden change would be heard as a click.
        let (mut left, mut right) = self.gains;
        let step = 1.0 / frames.max(1) as f32;
        let left_step = (self.target_gains.0 - left) * step;
        let right_step = (self.target_gains.1 - right) * step;
        let mut peak = 0.0_f32;
        let (master, _) = master.as_chunks_mut::<2>();
        for (sum, sides) in master.iter_mut().zip(output.as_chunks::<2>().0) {
            left += left_step;
            right += right_step;
            for ((sum, sample), gain) in sum.iter_mut().zip(sides).zip([left, right]) {
                let sample = sample * gain;
                *sum += sample;
                peak = peak.max(sample.abs());
            }
        }
        self.gains = self.target_gains;
        self.level = peak.max(self.level - level_fall);
    }
}

/// The factors for the left and right side. The pan has constant power: the squares of both
/// always add up to that of the gain, so a track sounds equally loud in every position. In
/// the centre, each side is 3 dB down.
fn side_gains(gain: f32, pan: f32) -> (f32, f32) {
    let angle = (pan + 1.0) * FRAC_PI_4;
    (gain * angle.cos(), gain * angle.sin())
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
mod tests {
    use super::*;
    use crate::arrangement::{TimeSelection, samples_to_beats};
    use crate::edit::EditCommand;
    use crate::master::LIMITER_CEILING;
    use crate::undo::UndoStack;

    /// At this rate and 120 bpm, a beat is 4 samples.
    const RATE: u32 = 8;
    const CENTRE: f32 = std::f32::consts::FRAC_1_SQRT_2;

    /// An arrangement with a track per entry of `tracks`, each with clips that are given as
    /// their start in beats and their samples.
    fn arrangement(tracks: &[&[(f64, &[f32])]]) -> (Arrangement, ClipSamples) {
        let mut arrangement = Arrangement::default();
        let mut samples = ClipSamples::new();
        for (track_id, clips) in (1..).zip(tracks) {
            arrangement.add_track(track_id);
            for (start_beat, audio) in *clips {
                let id = samples.len() as u64 + 1;
                arrangement.clips.push(Clip {
                    id,
                    track_id,
                    start_beat: *start_beat,
                    length_beats: audio.len() as f64 / 4.0,
                    source_path: format!("{id}.wav").into(),
                    source_id: id,
                    source_samples: audio.len(),
                    offset_samples: 0,
                    sample_rate: RATE,
                    peak: Arc::default(),
                });
                samples.insert(id, Arc::new(audio.to_vec()));
            }
        }
        (arrangement, samples)
    }

    fn snapshot((arrangement, samples): &(Arrangement, ClipSamples)) -> ArrangementSnapshot {
        ArrangementSnapshot::new(arrangement, samples, RATE).unwrap()
    }

    /// Renders `N` frames of the left side, divided by the pan's centre gain.
    fn left<const N: usize>(
        snapshot: &mut ArrangementSnapshot,
        position: usize,
        looping: bool,
    ) -> ([f32; N], usize) {
        let transport = Transport {
            position,
            playing: true,
            looping,
        };
        let mut master = vec![9.0; N * 2];
        let position = snapshot.render(transport, &mut master);
        let mut out = [0.0; N];
        for (out, sides) in out.iter_mut().zip(master.chunks(2)) {
            *out = (sides[0] / CENTRE * 1000.0).round() / 1000.0;
        }
        (out, position)
    }

    #[test]
    fn overlaps_are_what_both_have_in_common() {
        let found = |start, frames, start2, frames2| {
            overlap(start, frames, start2, frames2).map(|o| (o.in_first, o.in_second, o.frames))
        };
        // The clip begins inside the block, ends inside it, covers it, or lies within it.
        assert_eq!(found(10, 100, 0, 16), Some((0, 10, 6)));
        assert_eq!(found(10, 100, 100, 16), Some((90, 0, 10)));
        assert_eq!(found(10, 100, 50, 16), Some((40, 0, 16)));
        assert_eq!(found(10, 4, 8, 16), Some((0, 2, 4)));
        // They only touch, or are far apart.
        assert_eq!(found(16, 4, 0, 16), None);
        assert_eq!(found(0, 16, 16, 4), None);
        assert_eq!(found(0, 0, 0, 16), None);
        assert_eq!(found(usize::MAX - 1, 9, 0, 16), None);
    }

    #[test]
    fn segments_jump_back_at_the_end_of_the_loop() {
        let segments = |position, frames, loop_range| -> Vec<_> {
            Segments {
                position,
                offset: 0,
                remaining: frames,
                loop_range,
            }
            .map(|s| (s.start, s.offset, s.frames))
            .collect()
        };
        assert_eq!(segments(5, 10, None), [(5, 0, 10)]);
        assert_eq!(
            segments(6, 10, Some((4, 8))),
            [(6, 0, 2), (4, 2, 4), (4, 6, 4)]
        );
        // Before the loop, playback runs into it. After it, it starts over.
        assert_eq!(segments(0, 6, Some((4, 8))), [(0, 0, 6)]);
        assert_eq!(segments(20, 2, Some((4, 8))), [(4, 0, 2)]);
        assert!(segments(0, 0, Some((4, 8))).is_empty());
    }

    #[test]
    fn places_clips_and_adds_up_those_that_overlap() {
        let input = arrangement(&[
            &[(0.5, &[0.1, 0.2, 0.3]), (1.0, &[0.5, 0.5])],
            &[(0.0, &[0.01])],
        ]);
        let mut snapshot = snapshot(&input);
        let expected = [0.01, 0.0, 0.1, 0.2, 0.8, 0.5, 0.0, 0.0];
        assert_eq!(left(&mut snapshot, 0, false), (expected, 8));
        // Starting in the middle of a clip.
        assert_eq!(left(&mut snapshot, 3, false), ([0.2, 0.8], 5));
        // Playback goes on after the last clip.
        assert_eq!(left(&mut snapshot, 100, false), ([0.0; 4], 104));
    }

    #[test]
    fn clips_can_start_inside_their_file() {
        let mut input = arrangement(&[&[(0.0, &[0.1, 0.2, 0.3, 0.4])]]);
        input.0.clips[0].offset_samples = 1;
        input.0.clips[0].length_beats = 0.5;
        assert_eq!(left(&mut snapshot(&input), 0, false).0, [0.2, 0.3, 0.0]);
        // Longer than what is left of the file.
        input.0.clips[0].length_beats = 100.0;
        let expected = [0.2, 0.3, 0.4, 0.0];
        assert_eq!(left(&mut snapshot(&input), 0, false).0, expected);
        input.0.clips[0].offset_samples = 99;
        assert_eq!(left(&mut snapshot(&input), 0, false).0, [0.0; 2]);
    }

    /// Whatever the tempo is, the halves of a clip sound the same as the whole.
    #[test]
    fn split_clips_play_without_a_gap() {
        let audio: [f32; 40] = std::array::from_fn(|index| (index + 1) as f32 / 100.0);
        for bpm in [93.7, 111.1, 120.0, 173.9] {
            let mut input = arrangement(&[&[(0.0, &audio)]]);
            input.0.bpm = bpm;
            input.0.clips[0].start_beat = 0.3;
            input.0.clips[0].length_beats = samples_to_beats(audio.len(), bpm, RATE);
            let whole = left::<48>(&mut snapshot(&input), 0, false);
            for at_beat in [2.2, 1.1, 3.9] {
                let inside = |c: &&Clip| (c.start_beat..c.end_beat()).contains(&at_beat);
                let clip_id = input.0.clips.iter().find(inside).unwrap().id;
                let split = EditCommand::SplitClip { clip_id, at_beat };
                split.apply(&mut input.0).unwrap();
            }
            assert_eq!(input.0.clips.len(), 4);
            assert_eq!(left::<48>(&mut snapshot(&input), 0, false), whole);
        }
    }

    /// Every edit is heard as soon as a new snapshot is built from the arrangement.
    #[test]
    fn snapshots_reflect_edits() {
        let mut input = arrangement(&[&[(0.0, &[0.1, 0.2, 0.3, 0.4])], &[]]);
        let mut history = UndoStack::default();
        input.0.tracks[1].pan = -1.0;
        let beat = |samples: u32| f64::from(samples) / 4.0;
        // The second track is panned to the left, which makes it louder there.
        let loud = |samples: [f32; 8]| samples.map(|s| (s / CENTRE * 1000.0).round() / 1000.0);
        let original = [0.1, 0.2, 0.3, 0.4, 0.0, 0.0, 0.0, 0.0];
        let steps = [
            (
                EditCommand::TrimClipLeft {
                    clip_id: 1,
                    new_start_beat: beat(1),
                },
                [0.0, 0.2, 0.3, 0.4, 0.0, 0.0, 0.0, 0.0],
            ),
            (
                EditCommand::TrimClipRight {
                    clip_id: 1,
                    new_length_beats: beat(2),
                },
                [0.0, 0.2, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
            (
                EditCommand::SplitClip {
                    clip_id: 1,
                    at_beat: beat(2),
                },
                [0.0, 0.2, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
            (
                EditCommand::MoveClip {
                    clip_id: 2,
                    track_id: 1,
                    start_beat: beat(5),
                },
                [0.0, 0.2, 0.0, 0.0, 0.0, 0.3, 0.0, 0.0],
            ),
            (
                EditCommand::DuplicateClips { ids: vec![1] },
                [0.0, 0.2, 0.2, 0.0, 0.0, 0.3, 0.0, 0.0],
            ),
            (
                EditCommand::DeleteClips { ids: vec![1, 3] },
                [0.0, 0.0, 0.0, 0.0, 0.0, 0.3, 0.0, 0.0],
            ),
            (
                EditCommand::MoveClip {
                    clip_id: 2,
                    track_id: 2,
                    start_beat: 0.0,
                },
                loud([0.3, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            ),
        ];
        let mut heard = vec![left::<8>(&mut snapshot(&input), 0, false).0];
        assert_eq!(heard[0], original);
        for (command, expected) in &steps {
            history.push(command, &mut input.0).unwrap();
            let now = left::<8>(&mut snapshot(&input), 0, false).0;
            assert_eq!(now, *expected, "{command:?}");
            heard.push(now);
        }
        for expected in heard.iter().rev().skip(1) {
            history.undo(&mut input.0).unwrap();
            assert_eq!(left::<8>(&mut snapshot(&input), 0, false).0, *expected);
        }
    }

    #[test]
    fn loops_everything_or_the_given_range() {
        let mut input = arrangement(&[&[(0.0, &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6])]]);
        let mut whole = snapshot(&input);
        let expected = [0.5, 0.6, 0.1, 0.2];
        assert_eq!(left(&mut whole, 4, true), (expected, 2));
        assert_eq!(left(&mut whole, 4, false).0, [0.5, 0.6, 0.0, 0.0]);

        input.0.set_loop_range(Some(TimeSelection {
            start: 0.25,
            end: 0.75,
        }));
        let expected = [0.1, 0.2, 0.3, 0.2, 0.3, 0.2];
        assert_eq!(left(&mut snapshot(&input), 0, true), (expected, 2));

        // There is nothing to loop.
        let mut empty = snapshot(&arrangement(&[&[]]));
        assert_eq!(left(&mut empty, 7, true), ([0.0; 3], 10));
    }

    #[test]
    fn paused_is_silent_and_keeps_the_position() {
        let mut snapshot = snapshot(&arrangement(&[&[(0.0, &[0.5; 8])]]));
        let transport = Transport {
            position: 3,
            playing: false,
            looping: true,
        };
        let mut master = [9.0; 8];
        assert_eq!(snapshot.render(transport, &mut master), 3);
        assert_eq!(master, [0.0; 8]);
    }

    #[test]
    fn mute_and_solo_decide_which_tracks_are_mixed() {
        let mut input = arrangement(&[
            &[(0.0, &[0.1; 4])],
            &[(0.0, &[0.2; 4])],
            &[(0.0, &[0.4; 4])],
        ]);
        let mix = |input: &_| left::<1>(&mut snapshot(input), 0, false).0[0];
        assert_eq!(mix(&input), 0.7);
        input.0.tracks[0].mute = true;
        assert_eq!(mix(&input), 0.6);
        input.0.tracks[2].solo = true;
        assert_eq!(mix(&input), 0.4);
        input.0.tracks[2].mute = true;
        assert_eq!(mix(&input), 0.0);
    }

    #[test]
    fn the_master_comes_after_all_tracks() {
        let mut input = arrangement(&[&[(0.0, &[0.8; 8])], &[(0.0, &[0.8; 8])]]);
        input.0.master.gain = 0.5;
        let mut quiet = snapshot(&input);
        assert_eq!(left(&mut quiet, 0, false).0, [0.8; 4]);
        let level = 0.8 * CENTRE;
        assert!(
            quiet
                .master()
                .levels()
                .iter()
                .all(|l| (l - level).abs() < 1e-6)
        );

        // Too loud in total, though no single track is.
        input.0.master.gain = 1.0;
        input.0.master.limiter = true;
        let mut limited = snapshot(&input);
        limited.take_over(&mut quiet);
        let transport = Transport {
            position: 0,
            playing: true,
            looping: false,
        };
        let mut out = [0.0; 16];
        limited.render(transport, &mut out);
        // The gain rises from that of the previous snapshot.
        assert!(out[0] < 0.65 && out[14] == LIMITER_CEILING);
        assert!(limited.master().gain_reduction_db() > 1.0);
        // The level of the tracks is measured before.
        assert!(limited.levels().all(|l| (l - level).abs() < 1e-6));
    }

    #[test]
    fn panning_keeps_the_power_constant() {
        for pan in [-1.0, -0.5, 0.0, 0.3, 1.0] {
            let (left, right) = side_gains(0.5, pan);
            assert!((left * left + right * right - 0.25).abs() < 1e-6, "{pan}");
        }
        let near = |(a, b): (f32, f32), (c, d): (f32, f32)| {
            assert!((a - c).abs() < 1e-6 && (b - d).abs() < 1e-6, "{a} {b}");
        };
        near(side_gains(1.0, -1.0), (1.0, 0.0));
        near(side_gains(1.0, 0.0), (CENTRE, CENTRE));
        near(side_gains(1.0, 1.0), (0.0, 1.0));
    }

    #[test]
    fn gain_changes_fade_instead_of_jumping() {
        let mut input = arrangement(&[&[(0.0, &[1.0; 32])]]);
        let mut first = snapshot(&input);
        assert_eq!(left(&mut first, 0, false).0, [1.0; 4]);

        input.0.tracks[0].mute = true;
        let mut second = snapshot(&input);
        second.take_over(&mut first);
        assert_eq!(left(&mut second, 4, false).0, [0.75, 0.5, 0.25, 0.0]);
        assert_eq!(left(&mut second, 8, false).0, [0.0; 4]);
        // A new track starts at its gain.
        input.0.tracks[0].id = 9;
        input.0.tracks[0].mute = false;
        input.0.clips[0].track_id = 9;
        let mut third = snapshot(&input);
        third.take_over(&mut second);
        assert_eq!(left(&mut third, 0, false).0, [1.0; 4]);
    }

    #[test]
    fn levels_rise_at_once_and_fall_slowly() {
        let mut snapshot = snapshot(&arrangement(&[&[(0.0, &[0.8])], &[]]));
        left::<1>(&mut snapshot, 0, false);
        let levels = |snapshot: &ArrangementSnapshot| snapshot.levels().collect::<Vec<_>>();
        let loud = levels(&snapshot);
        assert!((loud[0] - 0.8 * CENTRE).abs() < 1e-6);
        assert_eq!(loud[1], 0.0);
        left::<1>(&mut snapshot, 1, false);
        let falling = levels(&snapshot)[0];
        assert!(0.0 < falling && falling < loud[0]);
        left::<8>(&mut snapshot, 1, false);
        assert_eq!(levels(&snapshot), [0.0, 0.0]);
    }

    #[test]
    fn refuses_clips_at_another_sample_rate() {
        let (arrangement, samples) = arrangement(&[&[(0.0, &[0.1])]]);
        let error = ArrangementSnapshot::new(&arrangement, &samples, 48_000)
            .err()
            .unwrap();
        let message = error.to_string();
        assert!(message.contains("1.wav is 8 Hz") && message.contains("48000 Hz"));
    }

    #[cfg(feature = "test-plugin")]
    mod plugins {
        use super::*;
        use crate::plugin::test_plugin::{self, GAIN_ID};

        fn with_plugin(
            input: &(Arrangement, ClipSamples),
            instance: u64,
            processor: Option<Box<PluginProcessor>>,
        ) -> ArrangementSnapshot {
            let mut snapshot = snapshot(input);
            snapshot.set_plugin(1, instance, processor);
            snapshot
        }

        #[test]
        fn plugins_only_affect_their_track_and_keep_their_state() {
            let input = arrangement(&[&[(0.0, &[0.4; 16])], &[(0.0, &[0.1; 16])]]);
            let (mut slot, processor) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
            let mut first = with_plugin(&input, 5, Some(processor));
            slot.set_param(GAIN_ID, 0.5).unwrap();
            assert_eq!(left(&mut first, 0, false).0, [0.3; 2]);

            // The same instance again: it moves over with its parameters.
            let mut second = with_plugin(&input, 5, None);
            second.set_selected(Some(1));
            second.take_over(&mut first);
            assert!(first.take_plugins().is_empty());
            assert_eq!(left(&mut second, 0, false).0, [0.3; 2]);
            let (track, plugin) = second.selected_plugin().unwrap();
            assert_eq!((track, plugin.params().values()[0]), (1, 0.5));

            // Another instance: the first one stays behind, to be closed.
            let (other_slot, processor) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
            let mut third = with_plugin(&input, 6, Some(processor));
            third.take_over(&mut second);
            assert_eq!(left(&mut third, 0, false).0, [0.5; 2]);
            let (instance, processor) = second.take_plugins().remove(0);
            assert_eq!(instance, 5);
            slot.close(processor);

            // No plugin at all.
            let mut fourth = snapshot(&input);
            fourth.take_over(&mut third);
            assert!(fourth.selected_plugin().is_none());
            other_slot.close(third.take_plugins().remove(0).1);
        }
    }
}
