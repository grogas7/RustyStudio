//! Plays a mono sample buffer through an [`AudioBackend`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use super::{AudioBackend, AudioCallback, AudioError, DeviceInfo};

/// The value of `seek_request` when no seek is pending.
const NO_SEEK: usize = usize::MAX;

/// Size of the preallocated mono buffer. Larger device buffers are rendered in
/// several blocks.
const BLOCK_FRAMES: usize = 1024;

/// Plays a mono source at the device sample rate. It is controlled through atomics
/// that the audio thread reads without locking.
pub struct PlaybackEngine {
    device: Box<dyn AudioBackend>,
    /// Shared with the audio callback, which outlives any borrow of the engine.
    source: Arc<Vec<f32>>,
    playhead: Arc<AtomicUsize>,
    looping: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    seek_request: Arc<AtomicUsize>,
}

impl PlaybackEngine {
    /// Creates a paused engine. `source` is mono, at the device sample rate.
    pub fn new(device: Box<dyn AudioBackend>, source: Vec<f32>) -> Self {
        Self {
            device,
            source: Arc::new(source),
            playhead: Arc::new(AtomicUsize::new(0)),
            looping: Arc::new(AtomicBool::new(false)),
            playing: Arc::new(AtomicBool::new(false)),
            seek_request: Arc::new(AtomicUsize::new(NO_SEEK)),
        }
    }

    /// Opens the audio stream. It outputs silence until [`play`](Self::play).
    pub fn start(&mut self) -> Result<(), AudioError> {
        let channels = self.device.device_info().channels;
        let callback = self.callback(channels);
        self.device.start(callback)
    }

    /// Closes the audio stream. The playhead keeps its position.
    pub fn stop(&mut self) -> Result<(), AudioError> {
        self.device.stop()
    }

    pub fn play(&self) {
        self.playing.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.playing.store(false, Ordering::Relaxed);
    }

    pub fn set_looping(&self, looping: bool) {
        self.looping.store(looping, Ordering::Relaxed);
    }

    /// Moves the playhead to `frame`, limited to the end of the source. Takes effect
    /// at the start of the next audio callback.
    pub fn seek(&self, frame: usize) {
        self.seek_request
            .store(frame.min(self.source.len()), Ordering::Relaxed);
    }

    /// The next frame of the source to be rendered.
    pub fn position(&self) -> usize {
        self.playhead.load(Ordering::Relaxed)
    }

    /// See [`AudioBackend::set_buffer_size`].
    pub fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
        self.device.set_buffer_size(frames)
    }

    pub fn reported_latency(&self) -> Duration {
        self.device.reported_latency()
    }

    pub fn device_info(&self) -> DeviceInfo {
        self.device.device_info()
    }

    /// Builds the audio callback: applies a pending seek, renders the mono source
    /// and copies it to every channel. All allocation happens here, not in the
    /// returned closure.
    fn callback(&self, channels: u16) -> AudioCallback {
        let source = Arc::clone(&self.source);
        let playhead = Arc::clone(&self.playhead);
        let looping = Arc::clone(&self.looping);
        let playing = Arc::clone(&self.playing);
        let seek_request = Arc::clone(&self.seek_request);
        let channels = usize::from(channels).max(1);
        let mut mono = vec![0.0; BLOCK_FRAMES];

        Box::new(move |out| {
            let seek = seek_request.swap(NO_SEEK, Ordering::Relaxed);
            if seek != NO_SEEK {
                playhead.store(seek, Ordering::Relaxed);
            }
            for block in out.chunks_mut(BLOCK_FRAMES * channels) {
                // At most BLOCK_FRAMES, so the slice is always there.
                let frames = block.len().div_ceil(channels);
                let Some(mono) = mono.get_mut(..frames) else {
                    block.fill(0.0);
                    continue;
                };
                render(&source, &playhead, &looping, &playing, mono);
                for (frame, sample) in block.chunks_mut(channels).zip(mono.iter()) {
                    frame.fill(*sample);
                }
            }
        })
    }
}

/// Fills `out` with mono samples from `source`, starting at `playhead`, and advances
/// it. Outputs silence when not playing, and past the end of the source unless
/// looping.
///
/// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
pub fn render(
    source: &[f32],
    playhead: &AtomicUsize,
    looping: &AtomicBool,
    playing: &AtomicBool,
    out: &mut [f32],
) {
    if !playing.load(Ordering::Relaxed) {
        out.fill(0.0);
        return;
    }
    let looping = looping.load(Ordering::Relaxed);
    let mut position = playhead.load(Ordering::Relaxed);
    for sample in out.iter_mut() {
        if looping && position >= source.len() {
            position = 0;
        }
        *sample = match source.get(position) {
            Some(value) => {
                position += 1;
                *value
            }
            None => 0.0,
        };
    }
    playhead.store(position, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: [f32; 3] = [0.1, 0.2, 0.3];

    /// Renders `N` samples and returns them with the resulting playhead.
    fn run<const N: usize>(
        source: &[f32],
        start: usize,
        looping: bool,
        playing: bool,
    ) -> ([f32; N], usize) {
        let playhead = AtomicUsize::new(start);
        let mut out = [9.0; N];
        render(
            source,
            &playhead,
            &AtomicBool::new(looping),
            &AtomicBool::new(playing),
            &mut out,
        );
        (out, playhead.into_inner())
    }

    #[test]
    fn paused_is_silent_and_keeps_position() {
        assert_eq!(run(&SOURCE, 1, false, false), ([0.0; 4], 1));
    }

    #[test]
    fn copies_and_advances() {
        assert_eq!(run(&SOURCE, 0, false, true), ([0.1, 0.2], 2));
    }

    #[test]
    fn zero_fills_after_the_end() {
        assert_eq!(run(&SOURCE, 1, false, true), ([0.2, 0.3, 0.0, 0.0], 3));
    }

    #[test]
    fn wraps_when_looping() {
        let expected = [0.3, 0.1, 0.2, 0.3, 0.1];
        assert_eq!(run(&SOURCE, 2, true, true), (expected, 1));
    }

    #[test]
    fn handles_empty_source_and_out_of_range_playhead() {
        assert_eq!(run(&[], 0, true, true), ([0.0; 4], 0));
        assert_eq!(run(&SOURCE, usize::MAX, false, true).0, [0.0; 4]);
        assert_eq!(run(&SOURCE, usize::MAX, true, true), ([0.1, 0.2], 2));
    }

    struct NoDevice;

    impl AudioBackend for NoDevice {
        fn start(&mut self, _: AudioCallback) -> Result<(), AudioError> {
            Ok(())
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            Ok(())
        }
        fn set_buffer_size(&mut self, _: u32) -> Result<(), AudioError> {
            Ok(())
        }
        fn reported_latency(&self) -> Duration {
            Duration::ZERO
        }
        fn device_info(&self) -> DeviceInfo {
            DeviceInfo {
                name: "none".into(),
                sample_rate: 48_000,
                channels: 2,
                buffer_size: 0,
                backend_name: "test".into(),
            }
        }
    }

    #[test]
    fn callback_copies_mono_to_every_channel_and_applies_seek() {
        let engine = PlaybackEngine::new(Box::new(NoDevice), SOURCE.to_vec());
        let mut callback = engine.callback(2);
        engine.play();
        engine.seek(1);

        let mut out = [9.0; 6];
        callback(&mut out);
        assert_eq!(out, [0.2, 0.2, 0.3, 0.3, 0.0, 0.0]);

        // The seek was consumed, so it is not applied again.
        callback(&mut out);
        assert_eq!(out, [0.0; 6]);
    }

    #[test]
    fn callback_renders_buffers_larger_than_one_block() {
        let source: Vec<f32> = (0..BLOCK_FRAMES * 2 + 10).map(|i| i as f32).collect();
        let engine = PlaybackEngine::new(Box::new(NoDevice), source.clone());
        let mut callback = engine.callback(1);
        engine.play();

        let mut out = vec![0.0; source.len()];
        callback(&mut out);
        assert_eq!(out, source);
    }
}
