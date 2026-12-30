//! Runs every installed CLAP and VST3 plugin.
//!
//! Ignored by default because it needs real plugins and executes their code. Run with
//! `cargo test -p trackrust-core --test installed_plugins -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use trackrust_core::plugin::{
    PluginFormat, PluginProcessor, PluginSlot, PluginStateData, find_plugin_files, scan_file,
    shut_down,
};

const SAMPLE_RATE: u32 = 48_000;
const BLOCK: usize = 256;

/// Enough to see that parameters work. Some plugins have thousands.
const MAX_PARAMS: usize = 20;

/// Handles window messages for a while, which plugins need to finish loading.
fn idle(slot: &mut PluginSlot, time: Duration) {
    let start = Instant::now();
    while start.elapsed() < time {
        #[cfg(windows)]
        // SAFETY: `message` is valid for writes, and is only read once it is filled in.
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
            };
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0
                && start.elapsed() < time
            {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        slot.update();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "needs installed CLAP or VST3 plugins"]
fn installed_plugins_process_audio_and_change_parameters() {
    let mut plugins = Vec::new();
    for file in find_plugin_files() {
        let report = scan_file(&file);
        for skipped in &report.skipped {
            println!("skipped {}: {}", skipped.name, skipped.reason);
        }
        plugins.extend(report.plugins);
    }
    assert!(!plugins.is_empty(), "no usable plugins installed");

    for descriptor in &plugins {
        println!("{descriptor:?}");
        let (mut slot, mut processor) = PluginSlot::new(descriptor, SAMPLE_RATE, BLOCK).unwrap();
        idle(&mut slot, Duration::from_secs(1));
        let params = slot.params();
        println!("  {} parameters", params.len());
        println!("  latency: {:?} samples", slot.latency());

        let input: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.06).sin() * 0.25).collect();
        let mut output = vec![0.0; BLOCK * 2];
        let mut run = |processor: &mut PluginProcessor| {
            let mut energy = 0.0;
            for _ in 0..50 {
                processor.process(&input, &mut output);
                assert!(output.iter().all(|sample| sample.is_finite()));
                energy = output.iter().map(|sample| sample * sample).sum::<f32>();
            }
            energy
        };
        println!("  output energy, defaults: {:.4}", run(&mut processor));

        for param in params.iter().take(MAX_PARAMS) {
            for value in [param.min, param.max, param.current] {
                slot.set_param(param.id, value).unwrap();
                let energy = run(&mut processor);
                slot.update();
                let now = slot.params();
                let now = now.iter().find(|other| other.id == param.id).unwrap();
                println!(
                    "  {} = {value}: reads {}, energy {energy:.4}",
                    param.name, now.current
                );
                // VST3 plugins may reject a value, such as the bypass of some.
                if descriptor.format == PluginFormat::Clap {
                    assert!((now.current - value).abs() < 0.01 * (param.max - param.min).max(0.01));
                }
            }
        }

        let mut processor = slot.set_sample_rate(processor, 44_100).unwrap();
        run(&mut processor);

        // Another instance gets the state, as when a project is opened.
        for param in params.iter().filter(|param| !param.stepped).take(3) {
            let value = param.min + 0.3 * (param.max - param.min);
            slot.set_param(param.id, value).unwrap();
        }
        run(&mut processor);
        slot.update();
        let start = Instant::now();
        let state = slot.save_state(true);
        let time = start.elapsed();
        let size = match &state.data {
            PluginStateData::Native(data) => format!("{} bytes", data.len()),
            PluginStateData::Params(params) => format!("{} parameters only", params.len()),
        };
        println!("  state: {size} in {time:.1?}");
        let (mut other, processor2) = PluginSlot::new(descriptor, 44_100, BLOCK).unwrap();
        idle(&mut other, Duration::from_millis(500));
        let (mut processor2, result) = other.restore_state(processor2, &state).unwrap();
        println!("  restored: {result:?}");
        assert_eq!(result, Ok(()));
        run(&mut processor2);
        idle(&mut other, Duration::from_millis(500));
        println!("  edited by itself: {}", other.take_edited());
        let (before, after) = (slot.params(), other.params());
        let mut different = 0;
        for (before, after) in before.iter().zip(&after) {
            let tolerance = 0.01 * (before.max - before.min).max(0.01);
            if (before.current - after.current).abs() > tolerance {
                different += 1;
                println!("  {}: {} -> {}", before.name, before.current, after.current);
            }
        }
        println!("  {different} of {} parameters differ", before.len());
        processor2.stop();
        other.close(processor2);

        slot.open_editor().unwrap();
        println!("  editor: {:?}", slot.editor_state());
        idle(&mut slot, Duration::from_secs(2));
        run(&mut processor);
        processor.stop();
        slot.close(processor);
    }
    shut_down();
}
