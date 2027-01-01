//! The windows with the parameters of instruments, and the automation of those.

use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::instrument::synth::{ATTACK, CUTOFF, GAIN, WAVEFORM};
use rustystudio_core::instrument::{InstrumentKind, SynthParams, Waveform};

use super::*;

const TITLE: &str = "Track 1 — RustyStudio Synth";

fn target(track_id: u64, param_id: u32) -> AutomationTarget {
    AutomationTarget::InstrumentParam { track_id, param_id }
}

fn set(track_id: u64, param_id: u32, value: f64) -> AudioCommand {
    AudioCommand::SetInstrumentParam {
        track_id,
        param_id,
        value,
    }
}

impl Window {
    /// The first two tracks have the synthesizer.
    fn with_synths() -> Self {
        let mut window = Window::new();
        for track_id in [1, 2] {
            let synth = Some(InstrumentKind::Synth);
            window.arrangement.set_instrument(track_id, synth);
        }
        window.report();
        window.frame(Vec::new());
        window
    }

    fn params(&self, track_id: u64) -> SynthParams {
        let track = self.arrangement.track(track_id).unwrap();
        track.instrument_params
    }

    /// Clicks the instrument in the row of a track.
    fn open_instrument(&mut self, track_id: u64) {
        let chips = self.places("Synth");
        self.click_at(chips[track_id as usize - 1]);
    }

    /// The slider with this name begins right after it.
    fn slider(&self, name: &str) -> Pos2 {
        let names = self.places(name);
        // The window is above everything else, so it is drawn last.
        let name = names.last().unwrap();
        egui::pos2(self.find("Waveform").x.max(name.x) + 60.0, name.y)
    }
}

#[test]
fn a_click_on_the_instrument_opens_its_window() {
    let mut window = Window::with_synths();
    assert!(!window.shows(TITLE));
    window.open_instrument(1);
    assert!(window.shows(TITLE));
    // All parameters with their values.
    for text in [
        "Waveform",
        "Sine",
        "Attack",
        "5.0 ms",
        "Decay",
        "100 ms",
        "Sustain",
        "0.70",
        "Release",
        "Cutoff",
        "20.00 kHz",
        "Resonance",
        "0.00",
        "Gain",
        "0.80",
    ] {
        assert!(window.shows(text), "{text}");
    }
    // Opening it again does not open another one. Those of other tracks are separate.
    window.open_instrument(1);
    assert_eq!(window.places(TITLE).len(), 1);
    window.open_instrument(2);
    let second = "Track 2 — RustyStudio Synth";
    assert!(window.shows(TITLE) && window.shows(second));
    assert_eq!(window.app.selected_track, Some(2));
    // The one that was opened last is in front, and opening it again brings the other one back.
    let on_top = |window: &Window| {
        let order: Vec<&str> = window.texts.iter().map(|(text, _)| &**text).collect();
        let place = |title| order.iter().position(|text| *text == title).unwrap();
        place(TITLE) > place(second)
    };
    assert!(!on_top(&window));
    window.open_instrument(1);
    window.frame(Vec::new());
    assert!(on_top(&window));

    // They get along with the mixer and the notes, and go with their instrument or track.
    window.key(Modifiers::NONE, Key::M);
    assert!(window.shows(TITLE) && window.shows("Buses"));
    window.sent_commands();
    window.arrangement.set_instrument(1, None);
    window.report();
    window.frame(Vec::new());
    assert!(!window.shows(TITLE) && window.shows(second));
    window.arrangement.remove_track(2);
    window.report();
    window.frame(Vec::new());
    assert!(!window.shows(second));
    assert!(!window.app.instrument_panels.is_open(1) && !window.app.instrument_panels.is_open(2));
}

#[test]
fn sliders_change_the_parameters() {
    let mut window = Window::with_synths();
    window.open_instrument(1);
    window.sent_commands();
    let slider = window.slider("Gain");
    window.drag(slider, vec2(40.0, 0.0));
    let target = AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: GAIN,
    };
    let commands = dragged(target, window.carry_out());
    assert!(
        commands.iter().all(|command| matches!(
            command,
            AudioCommand::SetInstrumentParam {
                track_id: 1,
                param_id: GAIN,
                ..
            }
        )),
        "{commands:?}"
    );
    let gain = window.params(1).gain;
    assert!(commands.len() > 1 && gain < 0.75, "{gain}");
    assert!(window.shows(&format!("{gain:.2}")));
    assert!(window.app.view.can_undo && window.title.ends_with('*'));
    assert!(window.params(2).is_default());
    // All of it is one step.
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert!(window.params(1).is_default() && !window.app.view.can_undo);

    // The middle of the cutoff is the middle of the octaves, at 632 Hz.
    let slider = window.slider("Cutoff");
    window.click_at(slider + vec2(60.0, 0.0));
    window.carry_out();
    let cutoff = window.params(1).cutoff;
    assert!((200.0..3_000.0).contains(&cutoff), "{cutoff}");

    // A value with a unit.
    window.click("5.0 ms");
    window.key(CTRL, Key::A);
    window.type_text("250 ms");
    window.key(Modifiers::NONE, Key::Enter);
    assert_eq!(window.carry_out().last(), Some(&set(1, ATTACK, 0.25)));

    window.click("Sine");
    window.click("Square");
    assert_eq!(window.carry_out(), [set(1, WAVEFORM, 2.0)]);
    assert_eq!(window.params(1).waveform, Waveform::Square);
    assert!(window.shows("Square"));
}

#[test]
fn the_defaults_can_be_brought_back() {
    let mut window = Window::with_synths();
    window.open_instrument(1);
    window.sent_commands();
    // There is nothing to do yet.
    window.click("Reset to defaults");
    assert!(window.carry_out().is_empty());
    let track = window.arrangement.track_mut(1).unwrap();
    for (param_id, value) in [(WAVEFORM, 3.0), (CUTOFF, 500.0)] {
        track.instrument_params.set(param_id, value);
    }
    window.report();
    window.frame(Vec::new());
    assert!(window.shows("Triangle") && window.shows("500 Hz"));
    window.click("Reset to defaults");
    // Only what is different, and as one step.
    let set = |param_id, value| {
        EditCommand::from(MixerEdit::SetInstrumentParam {
            track_id: 1,
            param_id,
            value,
        })
    };
    let expected = EditCommand::batch(vec![set(WAVEFORM, 0.0), set(CUTOFF, 20_000.0)]);
    assert_eq!(window.carry_out(), [AudioCommand::Edit(expected)]);
    assert!(window.params(1).is_default() && window.shows("20.00 kHz"));
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert!(window.shows("Triangle") && window.shows("500 Hz"));
}

#[test]
fn a_track_without_an_instrument_offers_a_choice() {
    let mut window = Window::new();
    let chip = window.places("♪")[0];
    window.click_at(chip);
    assert!(window.shows("No Instrument") && !window.shows(TITLE));
    window.click("RustyStudio Synth");
    let choose = AudioCommand::SetTrackInstrument {
        track_id: 1,
        instrument: Some(InstrumentKind::Synth),
    };
    assert_eq!(window.carry_out().last(), Some(&choose));
    window.open_instrument(1);
    assert!(window.shows(TITLE));
}

#[test]
fn lanes_offer_the_parameters_of_the_instrument() {
    let mut window = Window::with_synths();
    window
        .app
        .timeline
        .automation
        .toggle(Some(StripId::Track(1)));
    window
        .app
        .timeline
        .automation
        .toggle(Some(StripId::Track(3)));
    window.frame(Vec::new());
    let menus = window.places("Gain ⏷");
    assert_eq!(menus.len(), 2);
    // The third track has no instrument.
    window.click_at(menus[1]);
    assert!(window.shows("Pan") && !window.shows("Synth Cutoff"));
    window.key(Modifiers::NONE, Key::Escape);
    window.click_at(menus[0]);
    for name in ["Waveform", "Attack", "Cutoff", "Gain"] {
        assert!(window.shows(&format!("Synth {name}")), "{name}");
    }
    window.click("Synth Cutoff");
    assert!(window.shows("Synth Cutoff ⏷"));
    assert!(window.shows("20.00 kHz") && window.shows("20 Hz"));

    // A double click in the lane adds a point. Its middle is the middle of the octaves.
    let place = window.find("Double-click to add a point");
    window.double_click_at(place);
    let commands = window.carry_out();
    let Some(AudioCommand::Edit(EditCommand::AddAutomationPoint {
        target: added,
        value,
        ..
    })) = commands.last()
    else {
        panic!("{commands:?}");
    };
    assert_eq!(*added, target(1, CUTOFF));
    assert!((500.0..800.0).contains(value), "{value}");
    assert!(window.app.view.can_undo);

    // The button in front of a parameter leads there as well.
    window.open_instrument(1);
    let resonance = window.places("Resonance").pop().unwrap();
    let mut buttons = window.places("A").into_iter();
    let button =
        buttons.rfind(|button| button.x < resonance.x && (button.y - resonance.y).abs() < 4.0);
    window.click_at(button.unwrap());
    assert!(window.shows("Synth Resonance ⏷"));
}

/// The window shows what is heard. Moving a slider meanwhile sets what returns afterwards.
#[test]
fn the_window_follows_automation_while_playing() {
    let mut window = Window::with_synths();
    window.open_instrument(1);
    for (beat, value) in [(0.0, 200.0), (4.0, 3_200.0)] {
        let add = EditCommand::AddAutomationPoint {
            target: target(1, CUTOFF),
            beat,
            value,
        };
        add.apply(&mut window.arrangement).unwrap();
    }
    window.report();
    window.sent_commands();
    window.frame(Vec::new());
    assert!(window.shows("20.00 kHz"));
    let play = |window: &mut Window, beat: usize| {
        window.telemetry.write(Telemetry {
            sample_rate: 48_000,
            playing: true,
            position: beat * 24_000,
            ..Telemetry::default()
        });
        window.frame(Vec::new());
        window.frame(Vec::new());
    };
    // Two octaves in two beats.
    for (beat, text) in [(0, "200 Hz"), (2, "800 Hz"), (4, "3.20 kHz")] {
        play(&mut window, beat);
        assert!(window.shows(text), "{text}");
    }
    // Showing it is not a change.
    assert!(window.sent_commands().is_empty());
    let slider = window.slider("Cutoff");
    window.click_at(slider);
    window.carry_out();
    let manual = window.params(1).cutoff;
    assert!(manual < 5_000.0);
    assert!(window.shows("3.20 kHz"));
    window.playing(false);
    window.frame(Vec::new());
    let info = SynthParams::info(CUTOFF).unwrap();
    assert!(window.shows(&crate::instrument_panel::format(info, manual)));
}

#[test]
fn another_project_closes_the_windows() {
    let mut window = Window::with_synths();
    window.open_instrument(1);
    let opened = AudioEvent::ProjectOpened { warnings: vec![] };
    window.events.send(opened).unwrap();
    window.report();
    window.frame(Vec::new());
    assert!(!window.shows(TITLE) && window.shows("Synth"));
}
