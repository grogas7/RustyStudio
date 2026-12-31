use super::synth::{CUTOFF, GAIN, WAVEFORM};
use super::*;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;

fn instrument(params: &SynthParams) -> (InstrumentControl, Box<InstrumentProcessor>) {
    InstrumentProcessor::new(&(*params).into(), RATE)
}

/// Renders a block and returns the left side.
fn block(processor: &mut InstrumentProcessor) -> Vec<f32> {
    let mut block = [[0.0; 2]; BLOCK];
    processor.begin_block(BLOCK);
    processor.process(&mut block);
    block.map(|[left, _]| left).to_vec()
}

fn values(processor: &InstrumentProcessor) -> SynthParams {
    let mut params = SynthParams::default();
    for (id, value) in processor.params.values() {
        assert!(params.set(id, value));
    }
    params
}

#[test]
fn processors_play_events() {
    let (_control, mut processor) = instrument(&SynthParams::default());
    assert!(processor.is_silent());
    processor.handle(MidiEvent::note_on(0, 60, 100));
    assert!(!processor.is_silent());
    processor.handle(MidiEvent {
        channel: 0,
        kind: MidiEventKind::Other,
        pitch: 60,
    });
    let mut block = [[0.5; 2]; 100];
    processor.process(&mut block);
    // Adds to what is there.
    assert_eq!(block[0], [0.5; 2]);
    assert!(block[50][0] > 0.5);
    processor.handle(MidiEvent::note_off(0, 60));
    assert!(processor.synth().held().is_empty() && !processor.is_silent());
    processor.reset();
    assert!(processor.is_silent());
}

#[test]
fn values_come_through_the_queue() {
    let mut params = SynthParams {
        waveform: Waveform::Saw,
        gain: 0.5,
        ..SynthParams::default()
    };
    let (mut control, mut processor) = instrument(&params);
    // It knows those from the beginning.
    assert_eq!(values(&processor), params);
    params.set(CUTOFF, 440.0);
    params.set(WAVEFORM, 2.0);
    control.send(&params.into());
    assert_ne!(values(&processor), params);
    block(&mut processor);
    assert_eq!(values(&processor), params);
    // Nothing is sent twice.
    control.send(&params.into());
    assert_eq!(processor.changes.slots(), 0);
}

/// While nobody empties the queue, such as without a device, it gets full.
#[test]
fn the_latest_value_arrives_after_a_full_queue() {
    let mut params = SynthParams::default();
    let (mut control, mut processor) = instrument(&params);
    for step in 0..PARAM_QUEUE_CAPACITY + 500 {
        params.set(GAIN, 0.9 * step as f64 / 2_000.0);
        params.set(CUTOFF, 1_000.0 + step as f64);
        control.send(&params.into());
    }
    block(&mut processor);
    assert_ne!(values(&processor), params);
    // The control thread tries again.
    control.send(&params.into());
    block(&mut processor);
    assert_eq!(values(&processor), params);
}

#[test]
fn automation_wins_and_the_manual_value_returns() {
    let mut params = SynthParams::default();
    let (mut control, mut processor) = instrument(&params);
    let gain = |processor: &InstrumentProcessor| values(processor).gain;
    processor.automate(GAIN, 0.2, None);
    block(&mut processor);
    assert_eq!(gain(&processor), 0.2);
    // What the user does in the meantime waits.
    params.set(GAIN, 0.6);
    control.send(&params.into());
    processor.automate(GAIN, 0.3, None);
    block(&mut processor);
    assert_eq!(gain(&processor), 0.3);
    block(&mut processor);
    assert_eq!(gain(&processor), 0.6);
    // Too large values and other parameters do no harm.
    processor.automate(GAIN, 7.0, None);
    processor.automate(99, 0.5, Some(0.5));
    processor.automate(WAVEFORM, 1.4, None);
    block(&mut processor);
    let now = values(&processor);
    assert_eq!((now.gain, now.waveform), (1.0, Waveform::Saw));
}

/// Goes on from where it is, unless the playhead has been moved.
#[test]
fn automation_is_a_line_from_block_to_block() {
    // The level of a note that is held, one value for each frame.
    let square = SynthParams {
        waveform: Waveform::Square,
        attack: 0.001,
        sustain: 1.0,
        gain: 0.0,
        ..SynthParams::default()
    };
    let (_control, mut processor) = instrument(&square);
    // So low that the wave stays up for a few blocks.
    processor.note_on(0, 127);
    for _ in 0..3 {
        processor.automate(GAIN, 0.0, None);
        block(&mut processor);
    }
    processor.automate(GAIN, 1.0, None);
    let rising = block(&mut processor);
    let steps: Vec<f32> = rising.windows(2).map(|pair| pair[1] - pair[0]).collect();
    // Evenly from 0 to 1.
    let expected = rising[BLOCK - 1] / BLOCK as f32;
    assert!((rising[BLOCK - 1].abs() - 0.3125).abs() < 1e-3);
    assert!(
        steps[20..]
            .iter()
            .all(|step| (step - expected).abs() < 1e-4)
    );

    processor.automate(GAIN, 0.5, Some(0.5));
    let jumped = block(&mut processor);
    let expected = 0.5 * 0.3125;
    assert!(
        jumped
            .iter()
            .all(|sample| (sample.abs() - expected).abs() < 1e-3)
    );
}
