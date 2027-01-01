//! The window of a sampler, and the automation of its parameters.

use std::sync::Arc;

use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::input::InputSource;
use rustystudio_core::instrument::sampler::{GAIN, RELEASE, ROOT_NOTE};
use rustystudio_core::instrument::{InstrumentKind, Sample, SampleAudio};

use super::*;

const TITLE: &str = "Track 1 — Sampler";
const MISSING: &str = "The sample is missing, so this track is silent. Load it again.";

fn set(param_id: u32, value: f64) -> AudioCommand {
    AudioCommand::SetInstrumentParam {
        track_id: 1,
        param_id,
        value,
    }
}

impl Window {
    /// The first track has a sampler, whose window is open.
    fn with_sampler(sample: Option<Sample>) -> Self {
        let mut window = Window::new();
        let sampler = Some(InstrumentKind::Sampler);
        window.arrangement.set_instrument(1, sampler);
        window.set_sample(sample);
        window.click("Sampler");
        window.sent_commands();
        assert!(window.shows(TITLE));
        window
    }

    fn set_sample(&mut self, sample: Option<Sample>) {
        self.arrangement.tracks[0].sampler.sample = sample;
        self.report();
        self.frame(Vec::new());
        self.frame(Vec::new());
    }
}

fn sample(name: &str, is_there: bool) -> Option<Sample> {
    let audio = SampleAudio {
        frames: vec![[0.0; 2]; 22_050],
        sample_rate: 44_100,
        channels: 2,
    };
    Some(Sample {
        path: std::path::Path::new("C:/samples").join(name),
        audio: is_there.then(|| Arc::new(audio)),
    })
}

#[test]
fn choosing_a_sampler_listens_to_midi() {
    let mut window = Window::new();
    let chip = window.places("♪")[0];
    window.click_at(chip);
    window.click("Sampler");
    let choose = AudioCommand::SetTrackInstrument {
        track_id: 1,
        instrument: Some(InstrumentKind::Sampler),
    };
    assert_eq!(window.sent_commands().last(), Some(&choose));
    // Shown at once.
    let track = &window.app.view.arrangement.tracks[0];
    assert_eq!(track.instrument, Some(InstrumentKind::Sampler));
    assert_eq!(track.input_source, InputSource::Midi);
}

#[test]
fn the_window_shows_the_sample_and_the_parameters() {
    let mut window = Window::with_sampler(None);
    assert!(window.shows("No sample loaded") && !window.shows("Clear"));
    window.set_sample(sample("kick.wav", true));
    for text in [
        "Load sample…",
        "kick.wav",
        "Clear",
        "Gain",
        "0.80",
        "Root note",
        "C4",
        "Release",
        "50 ms",
        "Reset to defaults",
    ] {
        assert!(window.shows(text), "{text}");
    }
    assert!(!window.shows("No sample loaded") && !window.shows(MISSING));
    assert!(!window.shows("Cutoff"));
    // More about the file.
    let name = window.find("kick.wav");
    window.frame(vec![Event::PointerMoved(name)]);
    for _ in 0..90 {
        window.frame(Vec::new());
    }
    let mut texts = window.texts.iter().map(|(text, _)| text);
    assert!(texts.any(|text| text.ends_with("stereo, 44100 Hz, 0.50 s")));

    // A long name does not make the window any wider.
    let place = window.find("Clear");
    window.set_sample(sample(&format!("{}.wav", "long ".repeat(40)), true));
    assert!((window.find("Clear").x - place.x).abs() < 1.0);
}

#[test]
fn a_sample_is_chosen_with_a_dialog() {
    let mut window = Window::with_sampler(None);
    window.click("Load sample…");
    let dialog = Dialog::LoadSample(1);
    assert_eq!(window.dialog, Some(dialog));
    // Closed without a choice.
    window.app.file_chosen(dialog, None);
    assert!(window.sent_commands().is_empty());
    window.app.file_chosen(dialog, Some("kick.wav".into()));
    let load = AudioCommand::LoadSample {
        track_id: 1,
        path: "kick.wav".into(),
    };
    assert_eq!(window.sent_commands(), [load]);

    window.set_sample(sample("kick.wav", true));
    window.click("Clear");
    let clear = AudioCommand::ClearSample { track_id: 1 };
    assert_eq!(window.sent_commands(), [clear]);
}

#[test]
fn a_missing_sample_is_pointed_out() {
    let mut window = Window::with_sampler(sample("kick.wav", false));
    assert!(window.shows(MISSING) && window.shows("kick.wav"));
    // The parameters are still there.
    assert!(window.shows("Root note"));
    window.set_sample(sample("kick.wav", true));
    assert!(!window.shows(MISSING));
}

#[test]
fn the_parameters_can_be_changed_and_reset() {
    let mut window = Window::with_sampler(sample("kick.wav", true));
    window.click("C4");
    window.key(CTRL, Key::A);
    window.type_text("a3");
    window.key(Modifiers::NONE, Key::Enter);
    assert_eq!(window.carry_out().last(), Some(&set(ROOT_NOTE, 57.0)));
    assert!(window.shows("A3"));
    // The slider only knows whole notes.
    let slider = window.places("Root note").pop().unwrap() + vec2(120.0, 0.0);
    window.drag(slider, vec2(33.0, 0.0));
    let target = AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: ROOT_NOTE,
    };
    let commands = dragged(target, window.carry_out());
    assert!(!commands.is_empty());
    for command in commands {
        let AudioCommand::SetInstrumentParam {
            param_id: ROOT_NOTE,
            value,
            ..
        } = command
        else {
            panic!("{command:?}");
        };
        assert_eq!(value, value.round());
    }

    window.click("Reset to defaults");
    let reset = MixerEdit::SetInstrumentParam {
        track_id: 1,
        param_id: ROOT_NOTE,
        value: 60.0,
    };
    assert_eq!(window.sent_commands(), [AudioCommand::Edit(reset.into())]);
    // The sample stays.
    assert!(window.shows("kick.wav") && window.shows("C4"));
}

#[test]
fn lanes_offer_the_parameters_of_the_sampler() {
    let mut window = Window::new();
    let sampler = Some(InstrumentKind::Sampler);
    window.arrangement.set_instrument(1, sampler);
    window.report();
    let lanes = &mut window.app.timeline.automation;
    lanes.toggle(Some(StripId::Track(1)));
    window.frame(Vec::new());
    window.click("Gain ⏷");
    for name in ["Sampler Gain", "Sampler Root note", "Sampler Release"] {
        assert!(window.shows(name), "{name}");
    }
    assert!(!window.shows("Synth Gain") && !window.shows("Synth Cutoff"));
    window.click("Sampler Root note");
    // From the lowest to the highest note.
    assert!(window.shows("Sampler Root note ⏷"));
    assert!(window.shows("G9") && window.shows("C-1"));

    window.click("Sampler Root note ⏷");
    window.click("Sampler Gain");
    let place = window.find("Double-click to add a point");
    window.double_click_at(place);
    let commands = window.carry_out();
    let Some(AudioCommand::Edit(EditCommand::AddAutomationPoint { target, value, .. })) =
        commands.last()
    else {
        panic!("{commands:?}");
    };
    let expected = |param_id| AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id,
    };
    assert_eq!(*target, expected(GAIN));
    assert!((0.3..0.7).contains(value), "{value}");
    assert_eq!(expected(RELEASE).range(), Some((0.001, 2.0)));
}
