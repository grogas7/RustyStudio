//! Proves that the audio callback path never touches the heap.
//!
//! This is an integration test so that its global allocator does not affect the unit
//! tests. `assert_no_alloc` aborts the test process on a violation. It is inactive in
//! release builds, so run this without `--release`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use trackrust_core::message::{RtCommand, telemetry_channel};
use trackrust_core::plugin::test_plugin::{self, GAIN_ID};
use trackrust_core::plugin::vst3_test_plugin;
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

/// Covers the complete callback of the engine: draining every kind of command from the
/// rtrb queue, rendering to all channels and writing telemetry to the triple buffer.
#[test]
fn engine_callback_does_not_allocate() {
    let captured = Arc::new(Mutex::new(None));
    let backend = CapturingBackend(Arc::clone(&captured));
    let (writer, mut telemetry) = telemetry_channel();
    let mut engine = PlaybackEngine::new(Box::new(backend), vec![0.25; 1_000], writer);
    engine.start().unwrap();
    let mut callback = captured.lock().unwrap().take().expect("engine started");
    let mut out = [0.0_f32; FRAMES * 2];
    let mut failed_sends = 0;

    assert_no_alloc(|| {
        for call in 0..CALLS as u64 {
            for command in [
                RtCommand::Pause,
                RtCommand::Stop,
                RtCommand::SetLoop(call % 2 == 0),
                RtCommand::Seek(call * 10),
                RtCommand::Play,
            ] {
                failed_sends += usize::from(engine.send(command).is_err());
            }
            callback(&mut out);
        }
    });

    assert_eq!(failed_sends, 0);
    // The last call played 10 frames from frame 990, then reached the end.
    assert_eq!(out[..20], [0.25; 20]);
    assert_eq!(out[20..], [0.0; FRAMES * 2 - 20]);
    let telemetry = *telemetry.read();
    assert_eq!((telemetry.position, telemetry.peak), (1_000, 0.25));
    assert!(!telemetry.playing && !telemetry.looping);
}

/// Uses the test plugin that is compiled into the tests, so that no installed plugin is
/// needed. It shares this allocator. A real plugin brings its own, which this could not
/// observe anyway.
#[test]
fn plugin_processor_does_not_allocate() {
    let (mut slot, mut processor) = test_plugin::slot::<2>(48_000, FRAMES);
    let input = [0.5_f32; FRAMES];
    let mut out = [0.0_f32; FRAMES * 2];

    for call in 0..CALLS {
        // More changes than fit into one block.
        for step in 0..200 {
            let value = if call == CALLS - 1 {
                0.5
            } else {
                f64::from(step) / 200.0
            };
            slot.set_param(GAIN_ID, value).unwrap();
        }
        assert_no_alloc(|| {
            processor.process(&input, &mut out);
            processor.process(&input, &mut out);
        });
    }

    assert_eq!(out[..2], [0.25, 0.125]);
    slot.close(processor);
}

#[test]
fn engine_callback_with_plugin_does_not_allocate() {
    let captured = Arc::new(Mutex::new(None));
    let backend = CapturingBackend(Arc::clone(&captured));
    let (writer, mut telemetry) = telemetry_channel();
    let mut engine = PlaybackEngine::new(Box::new(backend), vec![0.25; 1_000], writer);
    engine.start().unwrap();
    let mut callback = captured.lock().unwrap().take().expect("engine started");
    let mut out = [0.0_f32; FRAMES * 2];
    engine.send(RtCommand::SetLoop(true)).unwrap();
    engine.send(RtCommand::Play).unwrap();

    // Taking a plugin into use and playing through it.
    let (mut slot, processor) = test_plugin::slot::<2>(48_000, FRAMES);
    engine.set_plugin(Some(processor)).unwrap();
    slot.set_param(GAIN_ID, 2.0).unwrap();
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            callback(&mut out);
        }
    });
    assert_eq!(out[..2], [0.5, 0.25]);
    assert_eq!(telemetry.read().params.values(), [2.0]);

    // Giving it back.
    let audio = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        assert_no_alloc(|| callback(&mut out));
        // Keeps the callback, and with it the stream, alive.
        (callback, out)
    });
    let processor = engine.set_plugin(None).unwrap().expect("plugin returned");
    let (_callback, out) = audio.join().unwrap();
    assert_eq!(out[..2], [0.25, 0.25]);
    assert!(telemetry.read().loaded_plugin.is_none());
    slot.close(processor);
}

/// The same as for CLAP: more changes than fit into one block, in both directions, with
/// values that the plugin outputs.
#[test]
fn vst3_processor_does_not_allocate() {
    let (mut slot, mut processor) = vst3_test_plugin::slot(48_000, FRAMES);
    let input = [0.5_f32; FRAMES];
    let mut out = [0.0_f32; FRAMES * 2];

    for call in 0..CALLS {
        for step in 0..200 {
            let value = if call == CALLS - 1 {
                0.5
            } else {
                f64::from(step) / 200.0
            };
            slot.set_param(vst3_test_plugin::GAIN_ID, value).unwrap();
            slot.set_param(vst3_test_plugin::MODE_ID, 3.0 * value)
                .unwrap();
        }
        // The control thread is too busy to take the plugin's output values.
        assert_no_alloc(|| {
            for _ in 0..20 {
                processor.process(&input, &mut out);
            }
        });
    }

    assert_eq!(out[..2], [0.25, 0.125]);
    slot.close(processor);
}

#[test]
fn engine_callback_with_vst3_plugin_does_not_allocate() {
    let captured = Arc::new(Mutex::new(None));
    let backend = CapturingBackend(Arc::clone(&captured));
    let (writer, mut telemetry) = telemetry_channel();
    let mut engine = PlaybackEngine::new(Box::new(backend), vec![0.25; 1_000], writer);
    engine.start().unwrap();
    let mut callback = captured.lock().unwrap().take().expect("engine started");
    let mut out = [0.0_f32; FRAMES * 2];
    engine.send(RtCommand::SetLoop(true)).unwrap();
    engine.send(RtCommand::Play).unwrap();

    let (mut slot, processor) = vst3_test_plugin::slot(48_000, FRAMES);
    engine.set_plugin(Some(processor)).unwrap();
    slot.set_param(vst3_test_plugin::GAIN_ID, 0.5).unwrap();
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            callback(&mut out);
        }
    });
    assert_eq!(out[..2], [0.125, 0.0625]);
    assert_eq!(telemetry.read().params.values(), [0.5, 0.0]);

    let audio = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        assert_no_alloc(|| callback(&mut out));
        callback
    });
    let processor = engine.set_plugin(None).unwrap().expect("plugin returned");
    let _callback = audio.join().unwrap();
    slot.close(processor);
}
