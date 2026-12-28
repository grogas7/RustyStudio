//! Runs every installed CLAP plugin.
//!
//! Ignored by default because it needs real plugins and executes their code. Run with
//! `cargo test -p trackrust-core --test installed_plugins -- --ignored --nocapture`.

use trackrust_core::plugin::{PluginSlot, scan};

const SAMPLE_RATE: u32 = 48_000;
const BLOCK: usize = 256;

#[test]
#[ignore = "needs installed CLAP plugins"]
fn installed_plugins_process_audio_and_change_parameters() {
    let report = scan();
    for skipped in &report.skipped {
        println!("skipped {}: {}", skipped.name, skipped.reason);
    }
    assert!(!report.plugins.is_empty(), "no usable plugins installed");

    for descriptor in &report.plugins {
        println!("{descriptor:?}");
        let (mut slot, mut processor) = PluginSlot::new(descriptor, SAMPLE_RATE, BLOCK).unwrap();
        let params = slot.params();
        for param in &params {
            println!("  {param:?}");
        }

        let input: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.06).sin() * 0.25).collect();
        let mut output = vec![0.0; BLOCK * 2];
        let mut run = |processor: &mut trackrust_core::plugin::PluginProcessor| {
            let mut energy = 0.0;
            for _ in 0..200 {
                processor.process(&input, &mut output);
                assert!(output.iter().all(|sample| sample.is_finite()));
                energy = output.iter().map(|sample| sample * sample).sum::<f32>();
            }
            energy
        };
        println!("  output energy, defaults: {:.4}", run(&mut processor));

        for param in &params {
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
                assert!((now.current - value).abs() < 0.01 * (param.max - param.min).max(0.01));
            }
        }

        let mut processor = slot.set_sample_rate(processor, 44_100).unwrap();
        run(&mut processor);
        processor.stop();
        slot.close(processor);
    }
}
