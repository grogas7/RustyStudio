//! Runs every installed CLAP and VST3 plugin.
//!
//! Ignored by default because it needs real plugins and executes their code. Run with
//! `cargo test -p rustystudio-core --test installed_plugins -- --ignored --nocapture`. With
//! `RUSTYSTUDIO_TEST_PLUGIN=Dexed`, only plugins with that in their name are loaded.

use std::time::{Duration, Instant};

use rustystudio_core::plugin::{
    PARAM_INTERVAL, PluginDescriptor, PluginFormat, PluginProcessor, PluginSlot, PluginStateData,
    find_plugin_files, scan_file, shut_down,
};

const SAMPLE_RATE: u32 = 48_000;
const BLOCK: usize = 256;

/// Enough to see that parameters work. Some plugins have thousands.
const MAX_PARAMS: usize = 20;

/// The installed plugins, or those with the wanted name.
fn plugins() -> Vec<PluginDescriptor> {
    let mut plugins = Vec::new();
    for file in find_plugin_files() {
        let report = scan_file(&file);
        for skipped in &report.skipped {
            println!("skipped {}: {}", skipped.name, skipped.reason);
        }
        plugins.extend(report.plugins);
    }
    if let Ok(wanted) = std::env::var("RUSTYSTUDIO_TEST_PLUGIN") {
        plugins.retain(|plugin| plugin.name.contains(&wanted));
    }
    assert!(!plugins.is_empty(), "no usable plugins installed");
    plugins
}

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

/// How many parameters of a plugin [`curves_within_a_block_are_smooth`] looks at.
const MAX_CURVES: usize = 12;

/// Moves parameters from one end to the other while a slow tone plays, once with a single value per block and
/// once with one for every [`PARAM_INTERVAL`] samples. Whoever makes use of the latter has smaller steps in the
/// sound. Nothing is wrong with a plugin that does not, so this only prints what it finds.
#[test]
#[ignore = "needs installed CLAP or VST3 plugins"]
fn curves_within_a_block_are_smooth() {
    const BLOCK: usize = 480;
    const BLOCKS: usize = 20;
    for descriptor in plugins().iter().filter(|plugin| !plugin.is_instrument) {
        let (mut slot, mut processor) = PluginSlot::new(descriptor, SAMPLE_RATE, BLOCK).unwrap();
        idle(&mut slot, Duration::from_secs(1));
        println!("{} ({})", descriptor.name, descriptor.format.label());
        println!("  latency: {:?} samples", slot.latency());
        let params = slot.params();
        for param in params.iter().filter(|p| !p.stepped).take(MAX_CURVES) {
            let steps = [BLOCK, PARAM_INTERVAL].map(|interval| {
                let mut output = [0.0; BLOCK * 2];
                let (mut last, mut largest) = (0.0_f32, 0.0_f32);
                // The first ones are for the plugin to settle at the beginning of the line.
                for block in 0..3 * BLOCKS {
                    let at = |frame: usize| block * BLOCK + frame;
                    let value = |frame: usize| {
                        let passed = at(frame).saturating_sub(BLOCKS * BLOCK) as f64;
                        let part = (passed / (BLOCKS * BLOCK) as f64).min(1.0);
                        param.max + (param.min - param.max) * part
                    };
                    for offset in (0..BLOCK).step_by(interval) {
                        processor.automate(param.id, offset, Some(value(offset)));
                    }
                    let tone = |frame: usize| (at(frame) as f32 * 0.006).sin() * 0.25;
                    let input: Vec<f32> = (0..BLOCK).map(tone).collect();
                    processor.process(&input, &mut output);
                    for sides in output.chunks(2) {
                        if (BLOCKS..2 * BLOCKS + 1).contains(&block) {
                            largest = largest.max((sides[0] - last).abs());
                        }
                        last = sides[0];
                    }
                }
                // Back to what it was.
                processor.process(&[0.0; BLOCK], &mut output);
                largest
            });
            println!(
                "  {}: the largest step is {:.5} with one value per block, and {:.5} with {}",
                param.name,
                steps[0],
                steps[1],
                BLOCK / PARAM_INTERVAL
            );
        }
        processor.stop();
        slot.close(processor);
    }
    shut_down();
}

/// Sends a click through every effect, and prints when it
/// comes back, next to the latency that the plugin reports. That is all the mixer has to go by.
#[test]
#[ignore = "needs installed CLAP or VST3 plugins"]
fn plugins_say_the_truth_about_their_latency() {
    const AT: usize = 1_000;
    for descriptor in plugins().iter().filter(|plugin| !plugin.is_instrument) {
        let (mut slot, mut processor) = PluginSlot::new(descriptor, SAMPLE_RATE, BLOCK).unwrap();
        idle(&mut slot, Duration::from_secs(1));
        let mut play = |sound: &[f32]| -> Vec<f32> {
            let mut output = vec![0.0; sound.len() * 2];
            for (input, output) in sound.chunks(BLOCK).zip(output.chunks_mut(BLOCK * 2)) {
                processor.process(input, output);
            }
            output.chunks(2).map(|sides| sides[0]).collect()
        };
        // Long enough for what it does when it starts.
        play(&vec![0.0; 2 * SAMPLE_RATE as usize]);
        let mut click = vec![0.0; 40 * BLOCK];
        click[AT] = 0.5;
        let sound = play(&click);
        let loudest = |sound: &[f32]| {
            let sound = sound.iter().enumerate();
            sound
                .map(|(at, sample)| (at, sample.abs()))
                .fold((0, 0.0), |a, b| if b.1 > a.1 { b } else { a })
        };
        let (peak, level) = loudest(&sound);
        let first = sound.iter().position(|sample| sample.abs() > level / 10.0);
        println!(
            "{}: reports {:?} samples. The click begins {} and is loudest {} samples later, at {level:.4}",
            descriptor.name,
            slot.latency(),
            first.unwrap_or(0) as i64 - AT as i64,
            peak as i64 - AT as i64,
        );
        processor.stop();
        slot.close(processor);
    }
    shut_down();
}

/// Plays a note in the middle of a block, and lets go of it again.
fn play_a_note(processor: &mut PluginProcessor) {
    const START: usize = 100;
    let blocks = |processor: &mut PluginProcessor, count: usize| -> Vec<f32> {
        let mut sound = vec![0.0; count * BLOCK * 2];
        for block in sound.chunks_mut(BLOCK * 2) {
            processor.play(block);
        }
        sound.chunks(2).map(|sides| sides[0]).collect()
    };
    let peak = |sound: &[f32]| sound.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    println!("  before the note: {:.6}", peak(&blocks(processor, 20)));
    processor.advance(START);
    processor.note_on(69, 100);
    let sound = blocks(processor, 100);
    let first = sound.iter().position(|sample| sample.abs() > 1e-4);
    println!("  first sound at frame {first:?}, peak {:.4}", peak(&sound));
    assert!(first.is_some_and(|first| (START..START + BLOCK).contains(&first)));
    let steady = &sound[sound.len() / 2..];
    let crossings = steady.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
    let hertz = crossings.count() as f64 * f64::from(SAMPLE_RATE) / steady.len() as f64;
    println!("  about {hertz:.0} crossings of zero per second");
    processor.note_off(69);
    let end = blocks(processor, 1_000);
    println!("  long after the note: {:.6}", peak(&end[end.len() / 2..]));
}

#[test]
#[ignore = "needs installed CLAP or VST3 plugins"]
fn installed_plugins_process_audio_and_change_parameters() {
    for descriptor in &plugins() {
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
            for block in 0..50 {
                match (descriptor.is_instrument, block) {
                    (false, _) => processor.process(&input, &mut output),
                    (true, _) => {
                        if block == 1 {
                            processor.note_on(57, 100);
                        }
                        processor.play(&mut output);
                    }
                }
                assert!(output.iter().all(|sample| sample.is_finite()));
                energy = output.iter().map(|sample| sample * sample).sum::<f32>();
            }
            if descriptor.is_instrument {
                processor.note_off(57);
            }
            energy
        };
        if descriptor.is_instrument {
            play_a_note(&mut processor);
        }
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
