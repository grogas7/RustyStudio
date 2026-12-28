//! Proves that the audio callback path never touches the heap.
//!
//! This is an integration test so that its global allocator does not affect the unit
//! tests. `assert_no_alloc` aborts the test process on a violation. It is inactive in
//! release builds, so run this without `--release`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use trackrust_io::audio::{
    AudioBackend, AudioCallback, AudioError, DeviceInfo, PlaybackEngine, render, render_converted,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const FRAMES: usize = 512;
const CALLS: usize = 100;

#[test]
fn render_does_not_allocate() {
    // Not a multiple of the buffer size, so looping wraps in the middle of a buffer.
    let source = vec![0.25_f32; 1_000];
    let playhead = AtomicUsize::new(0);
    let looping = AtomicBool::new(true);
    let playing = AtomicBool::new(true);
    let mut out = [0.0_f32; FRAMES];

    assert_no_alloc(|| {
        for _ in 0..CALLS {
            render(&source, &playhead, &looping, &playing, &mut out);
        }
    });

    assert_eq!(out, [0.25; FRAMES]);
    assert_eq!(playhead.load(Ordering::Relaxed), CALLS * FRAMES % 1_000);
}

/// Covers devices that do not take `f32`, which includes most ASIO drivers.
#[test]
fn sample_conversion_does_not_allocate() {
    let source = vec![0.25_f32; 1_000];
    let playhead = AtomicUsize::new(0);
    let looping = AtomicBool::new(true);
    let playing = AtomicBool::new(true);
    // Smaller than the output, so that every buffer takes several blocks.
    let mut scratch = [0.0_f32; 200];
    let mut out = [0_i32; FRAMES];

    assert_no_alloc(|| {
        for _ in 0..CALLS {
            let render = |block: &mut [f32]| render(&source, &playhead, &looping, &playing, block);
            render_converted(render, &mut scratch, &mut out);
        }
    });

    assert_eq!(out, [i32::MAX / 4 + 1; FRAMES]);
}

/// Hands the engine's callback to the test instead of an audio device.
struct CapturingBackend(Arc<Mutex<Option<AudioCallback>>>);

impl AudioBackend for CapturingBackend {
    fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
        *self.0.lock().unwrap() = Some(callback);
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
            name: "capture".into(),
            sample_rate: 48_000,
            channels: 2,
            buffer_size: FRAMES as u32,
            backend_name: "test".into(),
        }
    }
}

/// Covers what surrounds `render` in the real callback: seeking and channel mapping.
#[test]
fn engine_callback_does_not_allocate() {
    let captured = Arc::new(Mutex::new(None));
    let backend = CapturingBackend(Arc::clone(&captured));
    let mut engine = PlaybackEngine::new(Box::new(backend), vec![0.25; 1_000]);
    engine.start().unwrap();
    let mut callback = captured.lock().unwrap().take().expect("engine started");
    let mut out = [0.0_f32; FRAMES * 2];

    assert_no_alloc(|| {
        for call in 0..CALLS {
            engine.set_looping(call % 2 == 0);
            engine.seek(call * 10);
            if call % 10 == 0 {
                engine.pause();
            } else {
                engine.play();
            }
            callback(&mut out);
        }
    });

    // The last call played 10 samples from frame 990, then ran past the end.
    assert_eq!(out[..20], [0.25; 20]);
    assert_eq!(out[20..], [0.0; FRAMES * 2 - 20]);
}
