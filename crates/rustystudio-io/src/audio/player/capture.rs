//! Turns recordings of the audio input into clips.
//!
//! The [`recorder`](crate::audio::recorder) module explains how the samples get into a file. This is
//! about when that begins, and what becomes of the file.
//!
//! - The tracks that are armed for audio when the recording begins get a clip, no matter what is armed
//!   in the meantime. All of these clips play the same file. This is different from MIDI, where tracks
//!   can be armed and disarmed at any time.
//! - The clips begin at the beat where the recording did, and are as long as the file. As the latency is
//!   already left out of the file, they play it from its beginning.
//! - They are added together with those of the MIDI input, as a single edit. Undoing it leaves the file
//!   where it is, because redoing needs it again.
//!
//! The file is next to the project if that has been saved, in the folder [`FOLDER`]. Otherwise, it is in
//! a folder of the program, and stays there when the project is saved later.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use rustystudio_core::arrangement::{AnyClip, Clip, Track, samples_to_beats};
use rustystudio_core::edit::EditCommand;
use rustystudio_core::message::RtCommand;

use super::Player;
use super::recording::Take;
use crate::audio::{AudioError, Recorder, Recording};

/// Where recordings are, next to the file of a project.
const FOLDER: &str = "Recordings";

/// A recording of the audio input that has not ended yet.
pub(super) struct Capture {
    recorder: Recorder,
    info: CaptureInfo,
}

/// What there is to know about a recording apart from its file.
pub(super) struct CaptureInfo {
    /// The tracks that get a clip.
    tracks: Vec<u64>,
    sample_rate: u32,
    /// How many samples are left out because of the latency.
    latency: usize,
}

impl Player {
    /// Where the recordings of projects go that have never been saved. Without this, audio can only be
    /// recorded once the project is saved.
    pub fn set_recordings(&mut self, folder: PathBuf) {
        self.recordings = Some(folder);
    }

    /// Whether something is being recorded, or was until a moment ago and is no clip yet.
    pub fn is_recording(&self) -> bool {
        self.take.is_some() || self.capture.is_some()
    }

    /// Plays from the playhead, and records MIDI and audio to all tracks that are armed for it. If only
    /// one of them is possible, the other one is left out.
    ///
    /// An error does not always mean that there is no recording: that of the MIDI input goes on even if
    /// no file can be created for the audio.
    pub fn start_recording(&mut self) -> Result<(), AudioError> {
        // The last one may have ended just now.
        let last = self.update_recording();
        if self.is_recording() {
            return last;
        }
        let tracks = &self.arrangement.tracks;
        let takes_midi = tracks.iter().any(Track::takes_midi);
        let takes_audio = tracks.iter().filter(|track| track.takes_audio());
        let targets: Vec<u64> = takes_audio.map(|track| track.id).collect();
        let mut result = Ok(());
        if !targets.is_empty() {
            result = self.begin_capture(targets);
        } else if !takes_midi {
            result = Err(AudioError::NothingArmed);
        }
        let audio = self.capture.is_some();
        if !audio && !takes_midi {
            return result.and(last);
        }
        if let Err(error) = self.engine.send(RtCommand::Record { audio }) {
            self.discard_capture();
            return Err(error);
        }
        // Without an input, the user already knows that there will be no audio.
        let is_known = takes_midi && result == Err(AudioError::InputNotFound);
        if is_known { last } else { result.and(last) }
    }

    fn begin_capture(&mut self, tracks: Vec<u64>) -> Result<(), AudioError> {
        if self.input_status().is_none() {
            return Err(AudioError::InputNotFound);
        }
        let project = self.project_status().path.as_deref();
        let folder = match project.and_then(|path| path.parent()) {
            Some(folder) => folder.join(FOLDER),
            None => self.recordings.clone().ok_or_else(|| {
                let reason = "save the project first, there is no folder for recordings";
                AudioError::RecordingError(reason.into())
            })?,
        };
        let sample_rate = self.engine.device_info().sample_rate;
        // Whatever the user changes from here on is for the next recording.
        let latency = self.input_latency();
        let queue = self.engine.audio_recorded();
        let recorder = Recorder::start(&folder, sample_rate, latency, queue)?;
        let info = CaptureInfo {
            tracks,
            sample_rate,
            latency,
        };
        self.capture = Some(Capture { recorder, info });
        Ok(())
    }

    /// Ends the recording of audio, if there is one, and completes its file. The audio thread must have
    /// ended it already.
    pub(super) fn end_capture(&mut self) -> Option<(CaptureInfo, Recording)> {
        let Capture { recorder, info } = self.capture.take()?;
        let (recording, queue) = recorder.finish()?;
        *self.engine.audio_recorded() = Some(queue);
        Some((info, recording))
    }

    /// Deletes a recording that has not even begun.
    fn discard_capture(&mut self) {
        if let Some((_, recording)) = self.end_capture()
            && recording.samples.is_empty()
        {
            let _ = fs::remove_file(&recording.path);
        }
    }

    /// Makes clips of what was recorded, which is one step to undo. Whatever was wrong with it is an
    /// error, but does not keep the rest from becoming clips.
    pub(super) fn finish_recording(
        &mut self,
        take: Take,
        stop_beat: f64,
    ) -> Result<(), AudioError> {
        let mut problems: Vec<String> = take.problem().into_iter().collect();
        let start_beat = take.start_beat();
        let mut commands = Vec::new();
        if let Some((info, recording)) = self.end_capture() {
            let clips = self.recorded_clips(&info, recording, start_beat, &mut problems);
            if !clips.is_empty() {
                commands.push(EditCommand::PutClips { clips });
            }
        }
        let clips = take.finish(stop_beat, &mut self.arrangement);
        if !clips.is_empty() {
            commands.push(EditCommand::AddMidiClips { clips });
        }
        if !commands.is_empty() {
            self.edit(&EditCommand::batch(commands))?;
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(AudioError::RecordingError(problems.join(". ")))
        }
    }

    /// One clip for each track that is still there. All of them play the same audio.
    fn recorded_clips(
        &mut self,
        info: &CaptureInfo,
        recording: Recording,
        start_beat: f64,
        problems: &mut Vec<String>,
    ) -> Vec<AnyClip> {
        let Recording {
            path,
            samples,
            peaks,
            dropped,
            problem,
        } = recording;
        let rate = f64::from(info.sample_rate.max(1));
        if let Some(problem) = problem {
            let seconds = samples.len() as f64 / rate;
            problems.push(format!(
                "The recording ends after {seconds:.1} seconds: {problem}"
            ));
        }
        if dropped > 0 {
            let seconds = f64::from(dropped) / rate;
            problems.push(format!(
                "{seconds:.2} seconds of the recording are missing, because the disk was too slow"
            ));
        }
        if samples.is_empty() {
            // There is nothing in the file, either.
            let _ = fs::remove_file(&path);
            if problems.is_empty() {
                let latency = info.latency as f64 / rate * 1_000.0;
                problems.push(format!(
                    "No audio was recorded, because that was shorter than the input latency of \
                     {latency:.0} ms"
                ));
            }
            return Vec::new();
        }
        let tracks = info.tracks.iter().copied();
        let tracks: Vec<u64> = tracks
            .filter(|id| self.arrangement.track(*id).is_some())
            .collect();
        if tracks.is_empty() {
            let path = path.display();
            problems.push(format!(
                "The tracks of the recording are gone, but it is in {path}"
            ));
            return Vec::new();
        }

        let source_id = self.next_source_id;
        self.next_source_id += 1;
        let peak = Arc::new(peaks);
        let length_beats = samples_to_beats(samples.len(), self.arrangement.bpm, info.sample_rate);
        let clips = tracks.into_iter().map(|track_id| {
            let clip = Clip {
                id: self.arrangement.new_clip_id(),
                track_id,
                start_beat,
                length_beats,
                source_path: path.clone(),
                source_id,
                source_samples: samples.len(),
                offset_samples: 0,
                sample_rate: info.sample_rate,
                peak: Arc::clone(&peak),
                missing: false,
            };
            clip.into()
        });
        let clips = clips.collect();
        self.users.insert(source_id, Arc::downgrade(&peak));
        self.samples.insert(source_id, Arc::new(samples));
        clips
    }
}
