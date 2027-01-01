//! Plugins as instruments: how to find, choose and use them.

use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::input::InputSource;
use rustystudio_core::instrument::{InstrumentKind, plugin_param_id};

use super::*;

const PLACE: StripId = StripId::Instrument(1);
const TITLE: &str = "Track 1 — Dexed";

fn plugin(format: PluginFormat, vendor: &str, name: &str, is_instrument: bool) -> PluginDescriptor {
    PluginDescriptor {
        format,
        id: format!("{name} {}", format.label()),
        name: name.into(),
        vendor: vendor.into(),
        version: "1.1".into(),
        path: "p".into(),
        is_instrument,
    }
}

fn dexed() -> PluginDescriptor {
    plugin(PluginFormat::Vst3, "Digital Suburban", "Dexed", true)
}

/// With IDs that have nothing to do with their places.
fn param(id: u32, name: &str, current: f64) -> ParamInfo {
    ParamInfo {
        id,
        name: name.into(),
        min: 0.0,
        max: 1.0,
        default: 0.0,
        current,
        stepped: false,
    }
}

fn target(place: usize) -> AutomationTarget {
    AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: plugin_param_id(place).unwrap(),
    }
}

impl Window {
    /// Two instruments and two effects are installed, and there is a device.
    fn with_plugins() -> Self {
        let mut window = Window::new();
        window.open_device();
        let plugins = vec![
            plugin(PluginFormat::Vst3, "IK Multimedia", "AmpliTube 5", false),
            dexed(),
            plugin(PluginFormat::Clap, "Digital Suburban", "Dexed", true),
            plugin(PluginFormat::Clap, "Airwindows", "Consolidated", false),
        ];
        window
            .events
            .send(AudioEvent::PluginsScanned {
                plugins,
                skipped: Vec::new(),
                missing: 0,
            })
            .unwrap();
        window.frame(Vec::new());
        window.sent_commands();
        window
    }

    fn plugin_loaded(&mut self, params: Vec<ParamInfo>, editor: EditorState) {
        self.events
            .send(AudioEvent::PluginLoaded {
                place: PLACE.into(),
                descriptor: dexed(),
                params,
                editor,
                latency: Some(0),
            })
            .unwrap();
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    /// Dexed is on the first track, and its window is open.
    fn with_dexed(editor: EditorState) -> Self {
        let mut window = Self::with_plugins();
        window.arrangement.set_instrument_plugin(1, dexed());
        window.report();
        let params = vec![param(900, "Tone", 0.25), param(20, "Level", 0.5)];
        window.plugin_loaded(params, editor);
        // Those in the browser are further to the right.
        let mut chips = window.places("♪").into_iter();
        let chip = chips.find(|chip| chip.x < SIZE.x - crate::browser::WIDTH);
        window.click_at(chip.unwrap());
        window.sent_commands();
        assert!(window.shows(TITLE));
        window
    }
}

fn load(track_id: u64, plugin: PluginDescriptor) -> AudioCommand {
    AudioCommand::SetInstrumentPlugin { track_id, plugin }
}

#[test]
fn the_browser_has_a_group_for_instruments() {
    let mut window = Window::with_plugins();
    let top = window.find("Instruments");
    let formats = window.places("VST3");
    assert_eq!(formats.len(), 2);
    // The group comes first, with formats and vendors of its own.
    assert!(top.y < formats[0].y && formats[0].y < window.find("IK Multimedia").y);
    assert!(formats[0].x > formats[1].x);
    assert_eq!(window.places("Digital Suburban").len(), 2);
    assert_eq!(window.places("Dexed").len(), 2);
    window.click("Instruments");
    assert!(!window.shows("Dexed") && window.shows("AmpliTube 5"));
    // The search finds both.
    window.app.browser.query = "d".into();
    window.frame(Vec::new());
    assert!(window.shows("Dexed") && window.shows("Consolidated"));
    window.app.browser.query = "dexed".into();
    window.frame(Vec::new());
    assert!(window.shows("Dexed") && !window.shows("AmpliTube 5"));
}

#[test]
fn a_double_click_loads_an_instrument_on_the_track() {
    let mut window = Window::with_plugins();
    window.click("Track 2");
    window.sent_commands();
    window.double_click("Dexed");
    assert_eq!(window.sent_commands(), [load(2, dexed())]);
    // A bus cannot play anything.
    window.arrangement.add_bus(1, "Hall").unwrap();
    window.report();
    window.app.select(StripId::Bus(1));
    window.frame(Vec::new());
    window.sent_commands();
    window.double_click("Dexed");
    assert!(window.sent_commands().is_empty());
    assert!(window.shows("Only tracks can have an instrument. Select a track first"));
}

#[test]
fn the_selector_lists_the_instruments_of_the_program_and_all_plugins() {
    let mut window = Window::with_plugins();
    window.key(Modifiers::NONE, Key::B);
    let chip = window.places("♪")[0];
    window.click_at(chip);
    for name in ["No Instrument", "RustyStudio Synth", "Sampler", "Dexed"] {
        assert!(window.shows(name), "{name}");
    }
    // In both formats, but no effects.
    assert_eq!(window.places("Dexed").len(), 2);
    assert!(!window.shows("AmpliTube 5"));
    window.click("Dexed");
    assert_eq!(window.sent_commands().last(), Some(&load(1, dexed())));

    // And the other way round.
    window.key(Modifiers::NONE, Key::Escape);
    let effect = window.places("None")[0];
    window.click_at(effect);
    assert!(window.shows("AmpliTube 5") && !window.shows("Dexed"));

    // The control thread has loaded it. A track that plays notes listens to MIDI.
    window.arrangement.set_instrument_plugin(1, dexed());
    window.report();
    window.key(Modifiers::NONE, Key::Escape);
    let track = &window.app.view.arrangement.tracks[0];
    assert_eq!(track.instrument, Some(InstrumentKind::Plugin));
    assert_eq!(track.input_source, InputSource::Midi);
    assert!(window.shows("Dexed"));
}

#[test]
fn the_window_of_a_plugin_has_its_parameters_and_buttons() {
    let mut window = Window::with_dexed(EditorState::Closed);
    for text in [
        "Tone",
        "0.250",
        "Level",
        "0.500",
        "VST3, Digital Suburban, 1.1",
    ] {
        assert!(window.shows(text), "{text}");
    }
    assert!(!window.shows("Reset to defaults") && !window.shows("Cutoff"));

    let editor = window.places("Editor").pop().unwrap();
    window.click_at(editor);
    let open = AudioCommand::OpenPluginEditor {
        place: PLACE.into(),
    };
    assert_eq!(window.sent_commands(), [open]);

    // By the plugin's own ID, and shown at once.
    window.click("0.500");
    window.key(CTRL, Key::A);
    window.type_text("0.75");
    window.key(Modifiers::NONE, Key::Enter);
    let set = AudioCommand::SetPluginParam {
        place: PLACE.into(),
        param_id: 20,
        value: 0.75,
    };
    assert_eq!(window.sent_commands().last(), Some(&set));
    assert!(window.shows("0.750") && window.title.ends_with('*'));

    window.click("Remove instrument");
    let remove = AudioCommand::SetTrackInstrument {
        track_id: 1,
        instrument: None,
    };
    assert_eq!(window.sent_commands(), [remove]);
    assert!(!window.shows(TITLE));
}

#[test]
fn a_plugin_without_a_window_has_no_use_for_the_button() {
    let mut window = Window::with_dexed(EditorState::Unavailable);
    let editor = window.places("Editor").pop().unwrap();
    window.click_at(editor);
    assert!(window.sent_commands().is_empty());
    // While it is being loaded, there is nothing to show yet.
    window
        .events
        .send(AudioEvent::PluginUnloaded {
            place: PLACE.into(),
        })
        .unwrap();
    window.frame(Vec::new());
    assert!(window.shows("Loading…"));
}

#[test]
fn lanes_offer_the_parameters_of_a_plugin() {
    let mut window = Window::with_dexed(EditorState::Closed);
    // The button in front of a parameter leads to its lane.
    let level = window.places("Level").pop().unwrap();
    let buttons = window.places("A").into_iter();
    let mut near = buttons.filter(|a| (a.y - level.y).abs() < 4.0 && a.x < level.x);
    let button = near.next().unwrap();
    window.click_at(button);
    let lanes = &window.app.timeline.automation;
    assert!(lanes.is_open(Some(StripId::Track(1))));
    assert!(window.shows("Dexed Level ⏷"));
    // Closes the window, which is in front of the lane.
    window.app.instrument_panels = Default::default();
    window.frame(Vec::new());
    window.click("Dexed Level ⏷");
    assert!(window.shows("Dexed Tone") && window.shows("Pan"));
    window.click("Dexed Tone");
    assert!(window.shows("1.000") && window.shows("0.000"));
    let place = window.find("Double-click to add a point");
    window.double_click_at(place);
    let commands = window.carry_out();
    let Some(AudioCommand::Edit(EditCommand::AddAutomationPoint { target: added, .. })) =
        commands.last()
    else {
        panic!("{commands:?}");
    };
    assert_eq!(*added, target(0));
    assert!(window.app.view.has_automated_instrument(1));
    assert!(
        !window
            .app
            .view
            .has_automated_params(StripId::Track(1).into())
    );
}

#[test]
fn the_plugins_panel_has_a_card_for_instruments() {
    let mut window = Window::with_dexed(EditorState::Closed);
    window.app.instrument_panels = Default::default();
    window.key(Modifiers::NONE, Key::B);
    window.key(Modifiers::NONE, Key::V);
    assert!(window.shows("1 loaded"));
    // Its parameters are in the window of the instrument.
    let name = window.places("Dexed").pop().unwrap();
    window.click_at(name);
    assert!(window.shows(TITLE) && window.shows("Tone"));
}
