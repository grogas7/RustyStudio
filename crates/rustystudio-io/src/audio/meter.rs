//! A device without sound, which measures how long the audio callback takes. It is what
//! `--bench-callback` and `--soak` play to, see `src/measure.rs`.
//!
//! It asks for sound in the rhythm of a real device rather than as fast as possible. The processor
//! goes to sleep and forgets its caches between two buffers, and that is a part of the truth.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustystudio_core::message::DeviceInfo;

use super::{AudioBackend, AudioCallback, AudioError};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
const FRAMES: u32 = 256;

/// How many times are told apart for the percentiles.
const STEPS: usize = 4096;
const STEP: Duration = Duration::from_micros(2);

/// Measures the callbacks of the devices that are made of it. Clones are for the same numbers.
#[derive(Debug, Clone, Default)]
pub struct CallbackMeter(Arc<Times>);

#[derive(Debug)]
struct Times {
    count: AtomicU64,
    /// In nanoseconds, like `max`.
    total: AtomicU64,
    max: AtomicU64,
    late: AtomicU64,
    /// How many callbacks took how many [`STEP`]s. The last one has all that took longer.
    steps: Box<[AtomicU64]>,
}

/// What a [`CallbackMeter`] has measured.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CallbackStats {
    pub callbacks: u64,
    pub average: Duration,
    /// 99.9 % of all callbacks took no longer than this.
    pub usual_max: Duration,
    pub max: Duration,
    /// How many took longer than there is time for, which would be audible.
    pub too_slow: u64,
}

impl Default for Times {
    fn default() -> Self {
        Self {
            count: AtomicU64::new(0),
            total: AtomicU64::new(0),
            max: AtomicU64::new(0),
            late: AtomicU64::new(0),
            steps: (0..STEPS).map(|_| AtomicU64::new(0)).collect(),
        }
    }
}

impl CallbackMeter {
    /// The time that the callback has for one buffer.
    pub const BUDGET: Duration =
        Duration::from_nanos(FRAMES as u64 * 1_000_000_000 / SAMPLE_RATE as u64);
    pub const FRAMES: u32 = FRAMES;
    pub const SAMPLE_RATE: u32 = SAMPLE_RATE;

    /// Forgets everything so far.
    pub fn reset(&self) {
        let times = &self.0;
        let numbers = [&times.count, &times.total, &times.max, &times.late];
        for number in numbers.into_iter().chain(&times.steps) {
            number.store(0, Ordering::Relaxed);
        }
    }

    fn add(&self, time: Duration) {
        let times = &self.0;
        let nanos = time.as_nanos() as u64;
        times.count.fetch_add(1, Ordering::Relaxed);
        times.total.fetch_add(nanos, Ordering::Relaxed);
        times.max.fetch_max(nanos, Ordering::Relaxed);
        if time > Self::BUDGET {
            times.late.fetch_add(1, Ordering::Relaxed);
        }
        let step = (nanos / STEP.as_nanos() as u64) as usize;
        if let Some(step) = times.steps.get(step.min(STEPS - 1)) {
            step.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn stats(&self) -> CallbackStats {
        let times = &self.0;
        let callbacks = times.count.load(Ordering::Relaxed);
        let max = Duration::from_nanos(times.max.load(Ordering::Relaxed));
        let mut left = callbacks - callbacks / 1000;
        let mut usual_max = Duration::ZERO;
        for step in &times.steps {
            left = left.saturating_sub(step.load(Ordering::Relaxed));
            usual_max += STEP;
            if left == 0 {
                break;
            }
        }
        CallbackStats {
            callbacks,
            average: Duration::from_nanos(times.total.load(Ordering::Relaxed) / callbacks.max(1)),
            usual_max: usual_max.min(max),
            max,
            too_slow: times.late.load(Ordering::Relaxed),
        }
    }

    pub(super) fn device(&self) -> MeteredDevice {
        MeteredDevice {
            meter: self.clone(),
            running: None,
        }
    }
}

/// The device of a [`CallbackMeter`].
pub(super) struct MeteredDevice {
    meter: CallbackMeter,
    running: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
}

impl AudioBackend for MeteredDevice {
    fn start(&mut self, mut callback: AudioCallback) -> Result<(), AudioError> {
        self.stop()?;
        let meter = self.meter.clone();
        let playing = Arc::new(AtomicBool::new(true));
        let still_playing = Arc::clone(&playing);
        let thread = thread::Builder::new().name("audio-meter".into());
        let thread = thread.spawn(move || {
            hurry();
            let mut output = vec![0.0; FRAMES as usize * usize::from(CHANNELS)];
            let mut next = Instant::now();
            while still_playing.load(Ordering::Relaxed) {
                let start = Instant::now();
                callback(&mut output);
                meter.add(start.elapsed());
                next += CallbackMeter::BUDGET;
                match next.checked_duration_since(Instant::now()) {
                    Some(time) => thread::sleep(time),
                    // Like a device that has run out of sound, this does not make up for it.
                    None => next = Instant::now(),
                }
            }
        });
        let thread = thread.map_err(|error| AudioError::StreamError(error.to_string()))?;
        self.running = Some((playing, thread));
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioError> {
        let Some((playing, thread)) = self.running.take() else {
            return Ok(());
        };
        playing.store(false, Ordering::Relaxed);
        let result = thread.join();
        result.map_err(|_| AudioError::StreamError("the audio callback panicked".into()))
    }

    fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
        Err(AudioError::BufferSizeNotSupported { frames })
    }

    fn reported_latency(&self) -> Duration {
        CallbackMeter::BUDGET
    }

    fn device_info(&self) -> DeviceInfo {
        DeviceInfo {
            name: "callback meter".into(),
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS,
            buffer_size: FRAMES,
            backend_name: "none".into(),
            ..DeviceInfo::default()
        }
    }
}

impl Drop for MeteredDevice {
    fn drop(&mut self) {
        // There is nobody left who could be told about an error.
        let _ = self.stop();
    }
}

/// Gives the thread the priority that `cpal` asks for on Windows. Without it, this would mostly
/// measure what else is going on.
fn hurry() {
    #[cfg(windows)]
    // SAFETY: Only about the thread itself. If it fails, the measurement is less exact.
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
}

/// How much memory this process uses, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryUse {
    /// What is in physical memory, which is known as RSS or working set. The system may take some
    /// of it away at any time.
    pub resident: u64,
    /// What the process has asked for, wherever it is. Only on Windows.
    pub private: Option<u64>,
}

impl MemoryUse {
    #[cfg(windows)]
    pub fn now() -> Option<Self> {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: Consists of numbers. The function gets its size, and only writes to it.
        let counters = unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            counters.cb = size;
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) == 0 {
                return None;
            }
            counters
        };
        Some(Self {
            resident: counters.WorkingSetSize as u64,
            private: Some(counters.PagefileUsage as u64),
        })
    }

    #[cfg(not(windows))]
    pub fn now() -> Option<Self> {
        let mut ps = std::process::Command::new("ps");
        ps.args(["-o", "rss=", "-p", &std::process::id().to_string()]);
        let output = String::from_utf8(ps.output().ok()?.stdout).ok()?;
        let kibibytes: u64 = output.trim().parse().ok()?;
        Some(Self {
            resident: kibibytes * 1024,
            private: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_measures_its_callback() {
        let meter = CallbackMeter::default();
        let mut device = meter.device();
        let mut runs = 0;
        let (sender, receiver) = std::sync::mpsc::channel();
        let callback = move |output: &mut [f32]| {
            assert_eq!(output.len(), 512);
            runs += 1;
            let is_slow = runs == 3;
            thread::sleep(Duration::from_millis(if is_slow { 12 } else { 1 }));
            let _ = sender.send(runs);
        };
        device.start(Box::new(callback)).unwrap();
        while receiver.recv().unwrap() < 20 {}
        device.stop().unwrap();

        let stats = meter.stats();
        assert!(stats.callbacks >= 20, "{stats:?}");
        assert!(stats.max >= Duration::from_millis(12), "{stats:?}");
        assert!(stats.average >= Duration::from_millis(1), "{stats:?}");
        assert!(stats.average < stats.max, "{stats:?}");
        assert!(stats.too_slow >= 1, "{stats:?}");
        meter.reset();
        assert_eq!(meter.stats(), CallbackStats::default());
        // It can be started again, and stops on its own at the end.
        device.start(Box::new(|_| {})).unwrap();
    }

    #[test]
    fn rare_exceptions_do_not_count_as_usual() {
        let meter = CallbackMeter::default();
        assert_eq!(meter.stats(), CallbackStats::default());
        for number in 0..2000 {
            let is_exception = number == 7;
            meter.add(Duration::from_micros(if is_exception { 900 } else { 99 }));
        }
        let stats = meter.stats();
        assert_eq!(stats.usual_max, Duration::from_micros(100));
        assert_eq!(stats.max, Duration::from_micros(900));
        assert_eq!(stats.too_slow, 0);
        // Slower than all steps.
        meter.add(Duration::from_secs(1));
        assert_eq!(meter.stats().max, Duration::from_secs(1));
    }

    #[test]
    fn memory_can_be_measured() {
        let before = MemoryUse::now().unwrap();
        let block = std::hint::black_box(vec![1_u8; 64 << 20]);
        let after = MemoryUse::now().unwrap();
        assert!(after.resident > before.resident + (32 << 20));
        drop(block);
    }
}
