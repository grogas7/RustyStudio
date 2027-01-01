//! Records the audio input to WAV files.
//!
//! ```text
//!  audio callback                         writer thread                    control thread
//!  ──────────────                         ─────────────                    ──────────────
//!  RecordSender ──rtrb, mono samples──▶ RecordReceiver ─▶ WAV file ──▶ Recording ─▶ clips
//! ```
//!
//! While a recording runs, the audio callback puts everything into the queue that it takes from the
//! input, see [`input`](super::input). It never waits: what does not fit is dropped and counted. The
//! queue belongs to the engine and lasts as long as that, so nothing has to be created for a recording
//! that the callback would get to see.
//!
//! Every recording has a thread of its own, the [`Recorder`]. It owns the file, writes what is in the
//! queue several times per second, and keeps the samples, because the clips play them from memory. When
//! the control thread knows that the callback has put the last sample into the queue, it ends the
//! thread, which empties the queue, completes the file and gives back a [`Recording`] together with the
//! queue.
//!
//! # The file
//!
//! A mono WAV file with 32-bit floating-point samples, at the sample rate of the engine. That is
//! exactly what the callback has, so nothing gets lost, not even if the input is too loud. Its header is
//! brought up to date every second. If the program crashes, the file can be played up to there, but no
//! clip refers to it.
//!
//! # Latency
//!
//! Someone who plays along with what they hear is late by the latency of the output, and arrives in the
//! computer later still by that of the input. So the thread leaves out as many samples at the beginning.
//! What was played on the first beat is on the first beat of the clip then.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hound::{SampleFormat, WavSpec, WavWriter};
use rustystudio_core::arrangement::peaks;

use super::AudioError;

/// Room for more than 20 seconds at 48 kHz, in case that the disk is busy.
const QUEUE_SAMPLES: usize = 1 << 20;

/// How often the queue is emptied.
const WRITE_INTERVAL: Duration = Duration::from_millis(20);

/// The number of these intervals between two updates of the header.
const INTERVALS_PER_FLUSH: u32 = 50;

/// A WAV file cannot be larger than 4 GiB. This is more than six hours at 48 kHz.
const MAX_SAMPLES: usize = (u32::MAX as usize - 1_024) / size_of::<f32>();

/// The queue from the audio callback to the writer thread.
pub fn record_channel() -> (RecordSender, RecordReceiver) {
    with_capacity(QUEUE_SAMPLES)
}

fn with_capacity(samples: usize) -> (RecordSender, RecordReceiver) {
    let (sender, receiver) = rtrb::RingBuffer::new(samples);
    let dropped = Arc::new(AtomicU32::new(0));
    (
        RecordSender {
            samples: sender,
            dropped: Arc::clone(&dropped),
        },
        RecordReceiver {
            samples: receiver,
            dropped,
        },
    )
}

/// The end of the queue in the audio callback. Its method does not allocate, lock, wait or panic.
pub struct RecordSender {
    samples: rtrb::Producer<f32>,
    dropped: Arc<AtomicU32>,
}

impl RecordSender {
    /// Sends a block. What does not fit is dropped and counted.
    pub fn send(&mut self, block: &[f32]) {
        let (_, lost) = self.samples.push_partial_slice(block);
        if !lost.is_empty() {
            let lost = u32::try_from(lost.len()).unwrap_or(u32::MAX);
            self.dropped.fetch_add(lost, Ordering::Relaxed);
        }
    }
}

/// The end of the queue for whoever writes the samples to a file.
pub struct RecordReceiver {
    samples: rtrb::Consumer<f32>,
    dropped: Arc<AtomicU32>,
}

impl RecordReceiver {
    /// Appends everything that is in the queue.
    pub fn receive(&mut self, to: &mut Vec<f32>) {
        if let Ok(chunk) = self.samples.read_chunk(self.samples.slots()) {
            let (first, second) = chunk.as_slices();
            to.extend_from_slice(first);
            to.extend_from_slice(second);
            chunk.commit_all();
        }
    }

    /// How many samples got lost since the last call.
    pub fn take_dropped(&self) -> u32 {
        self.dropped.swap(0, Ordering::Relaxed)
    }

    /// Forgets what is left of a recording that nobody has written.
    fn clear(&mut self) {
        if let Ok(chunk) = self.samples.read_chunk(self.samples.slots()) {
            chunk.commit_all();
        }
        self.take_dropped();
    }
}

/// A recording that is being written. See the [module](self).
pub struct Recorder {
    path: PathBuf,
    /// The thread gets the queue through this, and ends when this is dropped.
    queue: mpsc::Sender<RecordReceiver>,
    thread: JoinHandle<Option<(Recording, RecordReceiver)>>,
}

/// A recording that is complete.
pub struct Recording {
    pub path: PathBuf,
    /// All that is in the file.
    pub samples: Vec<f32>,
    /// See [`peaks`].
    pub peaks: Vec<(f32, f32)>,
    /// How many samples got lost because the queue was full.
    pub dropped: u32,
    /// Why the file ends before the recording did, if so.
    pub problem: Option<String>,
}

impl Recorder {
    /// Creates a file in `folder`, which is created as well if necessary, and begins to write what
    /// arrives in the `queue`, apart from the first `skip` samples. The audio callback must not send
    /// anything before this. If this fails, the queue is still there.
    pub fn start(
        folder: &Path,
        sample_rate: u32,
        skip: usize,
        queue: &mut Option<RecordReceiver>,
    ) -> Result<Self, AudioError> {
        let mut receiver = queue.take().ok_or_else(|| {
            // Only if the thread of the last one has panicked.
            AudioError::RecordingError("the last recording did not end properly".into())
        })?;
        receiver.clear();
        let result = Self::spawn(folder, sample_rate, skip);
        match result {
            Ok(recorder) => match recorder.queue.send(receiver) {
                Ok(()) => Ok(recorder),
                Err(mpsc::SendError(receiver)) => {
                    *queue = Some(receiver);
                    let reason = "the thread that writes the file has ended".into();
                    Err(AudioError::RecordingError(reason))
                }
            },
            Err(error) => {
                *queue = Some(receiver);
                Err(AudioError::RecordingError(format!(
                    "could not record to {}: {error}",
                    folder.display()
                )))
            }
        }
    }

    fn spawn(folder: &Path, sample_rate: u32, skip: usize) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let (path, file) = create_file(folder, &timestamp())?;
        let spec = WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        let writer = WavWriter::new(BufWriter::new(file), spec).map_err(io::Error::other)?;
        let (queue, messages) = mpsc::channel();
        let output = Output {
            path: path.clone(),
            writer: Some(writer),
            skip,
            samples: Vec::new(),
            problem: None,
        };
        let thread = thread::Builder::new().name("audio-recorder".into());
        let thread = thread.spawn(move || output.run(&messages))?;
        Ok(Self {
            path,
            queue,
            thread,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Completes the file. The audio callback must not send anything any more. Waits until everything is
    /// written, and also gives back the queue for the next recording. `None` if the thread has panicked,
    /// which should never happen.
    pub fn finish(self) -> Option<(Recording, RecordReceiver)> {
        let Self { queue, thread, .. } = self;
        drop(queue);
        thread.join().ok().flatten()
    }
}

/// What the writer thread works with.
struct Output {
    path: PathBuf,
    /// `None` after an error.
    writer: Option<WavWriter<BufWriter<File>>>,
    /// How many samples are still to be left out.
    skip: usize,
    samples: Vec<f32>,
    problem: Option<String>,
}

impl Output {
    fn run(
        mut self,
        messages: &mpsc::Receiver<RecordReceiver>,
    ) -> Option<(Recording, RecordReceiver)> {
        let mut queue = messages.recv().ok()?;
        let mut block = Vec::new();
        let mut intervals = 0;
        loop {
            let ends = match messages.recv_timeout(WRITE_INTERVAL) {
                Err(RecvTimeoutError::Disconnected) => true,
                // There is no second queue.
                Err(RecvTimeoutError::Timeout) | Ok(_) => false,
            };
            queue.receive(&mut block);
            self.write(&block);
            block.clear();
            if ends {
                break;
            }
            intervals += 1;
            if intervals % INTERVALS_PER_FLUSH == 0
                && let Some(Err(error)) = self.writer.as_mut().map(WavWriter::flush)
            {
                self.fail(&error);
            }
        }
        if let Some(Err(error)) = self.writer.take().map(WavWriter::finalize) {
            self.fail(&error);
        }
        let recording = Recording {
            peaks: peaks(&self.samples),
            path: self.path,
            samples: self.samples,
            dropped: queue.take_dropped(),
            problem: self.problem,
        };
        Some((recording, queue))
    }

    fn write(&mut self, block: &[f32]) {
        let skipped = self.skip.min(block.len());
        self.skip -= skipped;
        for sample in block.iter().skip(skipped) {
            let Some(writer) = &mut self.writer else {
                return;
            };
            if self.samples.len() >= MAX_SAMPLES {
                let result = self.writer.take().map(WavWriter::finalize);
                self.problem = Some("a file cannot be any longer".into());
                if let Some(Err(error)) = result {
                    self.fail(&error);
                }
                return;
            }
            match writer.write_sample(*sample) {
                Ok(()) => self.samples.push(*sample),
                Err(error) => return self.fail(&error),
            }
        }
    }

    /// What is written until now is kept, and nothing is added.
    fn fail(&mut self, error: &hound::Error) {
        self.writer = None;
        self.problem = Some(error.to_string());
    }
}

/// Creates a new file with the name, or with a number after it if there is one already.
fn create_file(folder: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    let numbered = (2..).map(|number| format!("{name}_{number}.wav"));
    for name in std::iter::once(format!("{name}.wav")).chain(numbered) {
        // Relative paths would depend on where the program was started.
        let path = std::path::absolute(folder.join(name))?;
        let file = OpenOptions::new().write(true).create_new(true).open(&path);
        match file {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            result => return result.map(|file| (path, file)),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// The current time as the name of a file, such as `2026-12-30_123456`.
fn timestamp() -> String {
    let [year, month, day, hour, minute, second] = now();
    format!("{year:04}-{month:02}-{day:02}_{hour:02}{minute:02}{second:02}")
}

/// The local time, from the year to the second.
#[cfg(windows)]
fn now() -> [u32; 6] {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: The function only writes to the struct, all of whose values are valid.
    let time = unsafe {
        let mut time = std::mem::zeroed();
        GetLocalTime(&mut time);
        time
    };
    let windows_sys::Win32::Foundation::SYSTEMTIME {
        wYear,
        wMonth,
        wDay,
        wHour,
        wMinute,
        wSecond,
        ..
    } = time;
    [wYear, wMonth, wDay, wHour, wMinute, wSecond].map(u32::from)
}

/// The time in UTC, because the standard library does not know the time zone.
#[cfg(not(windows))]
fn now() -> [u32; 6] {
    date(rustystudio_core::files::unix_time())
}

/// Converts seconds since 1970. See <https://howardhinnant.github.io/date_algorithms.html>.
#[cfg(any(not(windows), test))]
fn date(seconds: u64) -> [u32; 6] {
    let (days, time) = (seconds / 86_400, seconds % 86_400);
    // Counted from March of the year 0, so that the day that is missing in most years is the last one.
    let days = days + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    [year, month, day, time / 3_600, time / 60 % 60, time % 60].map(|part| part as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::load_wav;
    use std::time::Instant;

    /// A new empty folder that is deleted in the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("rustystudio-recorder-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn record(folder: &Path, skip: usize, blocks: &[Vec<f32>]) -> Recording {
        let (mut sender, receiver) = record_channel();
        let mut queue = Some(receiver);
        let recorder = Recorder::start(folder, 8_000, skip, &mut queue).unwrap();
        assert!(queue.is_none() && recorder.path().is_file());
        for block in blocks {
            sender.send(block);
        }
        recorder.finish().unwrap().0
    }

    #[test]
    fn a_recording_can_be_loaded_again() {
        let folder = Folder::new("load");
        // Louder than full scale as well, and not a multiple of anything.
        let ramp: Vec<f32> = (0..10_007).map(|i| i as f32 / 5_000.0 - 1.0).collect();
        let blocks: Vec<Vec<f32>> = ramp.chunks(100).map(<[f32]>::to_vec).collect();
        let recording = record(&folder.0, 0, &blocks);
        assert_eq!(recording.samples, ramp);
        assert_eq!(recording.peaks, peaks(&ramp));
        assert_eq!((recording.dropped, recording.problem), (0, None));
        assert_eq!(recording.path.parent(), Some(&*folder.0));
        let wav = load_wav(&recording.path).unwrap();
        assert_eq!((wav.sample_rate, wav.channels), (8_000, 1));
        assert_eq!(wav.samples, ramp);
    }

    #[test]
    fn the_beginning_is_left_out() {
        let folder = Folder::new("skip");
        let blocks = [vec![0.1; 100], vec![0.2; 100], vec![0.3; 100]];
        let skip = |samples| record(&folder.0, samples, &blocks).samples;
        assert_eq!(skip(99).len(), 201);
        assert_eq!(skip(150), [vec![0.2; 50], vec![0.3; 100]].concat());
        assert_eq!(skip(299), [0.3]);
        // Shorter than the latency.
        let nothing = record(&folder.0, 300, &blocks);
        assert!(nothing.samples.is_empty() && nothing.peaks.is_empty());
        assert!(load_wav(&nothing.path).unwrap().samples.is_empty());
    }

    #[test]
    fn files_never_replace_each_other() {
        let folder = Folder::new("names");
        fs::create_dir_all(&folder.0).unwrap();
        let mut names = Vec::new();
        for _ in 0..3 {
            let (path, _) = create_file(&folder.0, "2026-12-30_123456").unwrap();
            assert!(path.is_absolute());
            names.push(path.file_name().unwrap().to_str().unwrap().to_owned());
        }
        let expected = [
            "2026-12-30_123456.wav",
            "2026-12-30_123456_2.wav",
            "2026-12-30_123456_3.wav",
        ];
        assert_eq!(names, expected);
    }

    #[test]
    fn names_are_made_of_the_time() {
        assert_eq!(date(0), [1970, 1, 1, 0, 0, 0]);
        assert_eq!(date(951_782_399), [2000, 2, 28, 23, 59, 59]);
        assert_eq!(date(951_782_400), [2000, 2, 29, 0, 0, 0]);
        assert_eq!(date(1_798_634_096), [2026, 12, 30, 12, 34, 56]);
        let name = timestamp();
        assert_eq!(name.len(), "2026-12-30_123456".len());
        let is_valid = |(index, letter): (usize, char)| match index {
            4 | 7 => letter == '-',
            10 => letter == '_',
            _ => letter.is_ascii_digit(),
        };
        assert!(name.chars().enumerate().all(is_valid), "{name}");
    }

    #[test]
    fn a_full_queue_drops_samples_and_counts_them() {
        let (mut sender, mut receiver) = with_capacity(10);
        sender.send(&[0.1; 8]);
        sender.send(&[0.2; 8]);
        sender.send(&[0.3; 8]);
        let mut samples = Vec::new();
        receiver.receive(&mut samples);
        assert_eq!(samples, [0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.2, 0.2]);
        assert_eq!(receiver.take_dropped(), 14);
        // There is room again.
        sender.send(&[0.4]);
        samples.clear();
        receiver.receive(&mut samples);
        assert_eq!((samples, receiver.take_dropped()), (vec![0.4], 0));
    }

    /// What is left in the queue belongs to nobody.
    #[test]
    fn every_recording_begins_with_an_empty_queue() {
        let folder = Folder::new("again");
        let (mut sender, receiver) = with_capacity(10);
        sender.send(&[0.9; 20]);
        let mut queue = Some(receiver);
        for level in [0.1, 0.2] {
            let recorder = Recorder::start(&folder.0, 8_000, 0, &mut queue).unwrap();
            sender.send(&[level; 5]);
            let (recording, returned) = recorder.finish().unwrap();
            assert_eq!((recording.samples, recording.dropped), (vec![level; 5], 0));
            queue = Some(returned);
        }
    }

    /// Otherwise, a crash would leave a file that nothing can read.
    #[test]
    fn a_file_can_be_played_before_it_is_complete() {
        let folder = Folder::new("crash");
        let (mut sender, receiver) = record_channel();
        let recorder = Recorder::start(&folder.0, 8_000, 0, &mut Some(receiver)).unwrap();
        sender.send(&[0.5; 1_000]);
        let start = Instant::now();
        let length = || load_wav(recorder.path()).map_or(0, |wav| wav.samples.len());
        while length() < 1_000 {
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(50));
        }
        recorder.finish().unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_created_is_an_error() {
        let folder = Folder::new("not-a-folder");
        fs::write(&folder.0, "a file").unwrap();
        let mut queue = Some(record_channel().1);
        let error = Recorder::start(&folder.0, 8_000, 0, &mut queue)
            .err()
            .unwrap();
        assert!(error.to_string().contains("not-a-folder"), "{error}");
        // The next attempt may work.
        assert!(queue.is_some());
        fs::remove_file(&folder.0).unwrap();
        assert!(Recorder::start(&folder.0, 8_000, 0, &mut queue).is_ok());
    }
}
