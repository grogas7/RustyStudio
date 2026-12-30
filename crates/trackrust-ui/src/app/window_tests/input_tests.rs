//! The audio input: the settings of the device, and what tracks do with it.

use trackrust_core::input::{InputDeviceInfo, InputSource, InputStatus, LatencyCompensation};
use trackrust_core::instrument::InstrumentRef;

use super::project_tests::TestFolder;
use super::*;

const MICROPHONE: &str = "Microphone (USB)";
const LINE: &str = "Line In (Realtek)";

impl Window {
    /// Reports like the control thread that an input was opened or closed.
    fn input_changed(&mut self, name: Option<&str>, problem: Option<&str>) {
        self.tell(AudioEvent::InputDeviceChanged {
            input: name.map(|name| InputStatus {
                name: name.into(),
                channels: 2,
                sample_rate: 48_000,
                buffer_frames: 480,
            }),
            problem: problem.map(str::to_owned),
        });
    }

    fn input_level(&mut self, input_peak: f32) {
        self.telemetry.write(Telemetry {
            sample_rate: 48_000,
            buffer_frames: 480,
            input_active: true,
            input_peak,
            input_underruns: 7,
            ..Telemetry::default()
        });
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    /// The places of a track's controls for its input in the timeline: the button to arm it, its
    /// source, and its monitor. The first track has the number 0.
    fn input_controls(&self, index: usize) -> [Pos2; 3] {
        let arm = self.places("R")[index];
        [arm, arm + vec2(33.0, 0.0), arm + vec2(33.0, -25.0)]
    }

    fn choose_source(&mut self, index: usize, name: &str) -> Vec<AudioCommand> {
        let [_, source, _] = self.input_controls(index);
        self.click_at(source);
        self.click(name);
        self.carry_out()
    }

    /// The filled parts of meters that are as high as those for the input of a track.
    fn input_meters(&self) -> Vec<Rect> {
        let fills = self.fills.iter();
        let fills = fills.filter(|(color, rect)| {
            *color == colors().green && (rect.height() - 3.0).abs() < 0.1 && rect.width() < 36.0
        });
        fills.map(|(_, rect)| *rect).collect()
    }

    fn accents(&self) -> usize {
        let fills = self.fills.iter();
        fills.filter(|(color, _)| *color == colors().accent).count()
    }
}

#[test]
fn the_input_can_be_chosen_and_is_remembered() {
    let folder = TestFolder::new("input");
    let mut window = Window::new();
    window.app.folders = Some(folder.folders());
    window.open_device();
    let info = |name: &str| InputDeviceInfo {
        name: name.into(),
        channels: 2,
        default_sample_rate: 48_000,
    };
    window.tell(AudioEvent::InputDevicesListed(vec![
        info(MICROPHONE),
        info(LINE),
    ]));
    let saved = || {
        let (settings, _) = Settings::load(&folder.folders().settings_file());
        settings.input_device
    };
    let choose = |name: Option<&str>| AudioCommand::SetInputDevice {
        name: name.map(str::to_owned),
    };
    window.click("Settings");
    window.click("Audio Devices");
    assert!(window.shows("Input device") && window.shows("Off") && !window.shows(MICROPHONE));
    window.click("None");
    // Looks for what is there now.
    assert_eq!(window.carry_out(), [AudioCommand::ListInputDevices]);
    assert!(window.shows(LINE));
    window.click(MICROPHONE);
    assert_eq!(window.carry_out(), [choose(Some(MICROPHONE))]);
    // Only once it works.
    assert_eq!(saved(), None);
    window.input_changed(Some(MICROPHONE), None);
    assert!(window.shows(MICROPHONE) && window.shows("2 channels mixed to one, 48000 Hz"));
    assert_eq!(saved().as_deref(), Some(MICROPHONE));

    // With another output, it does not work any more. That does not mean that the user does not want
    // it.
    const PROBLEM: &str = "the audio input does not run at this rate";
    window.input_changed(None, Some(PROBLEM));
    assert!(window.shows(PROBLEM) && window.shows("None") && window.shows("Off"));
    assert_eq!(saved().as_deref(), Some(MICROPHONE));
    window.input_changed(Some(MICROPHONE), None);
    assert!(!window.shows(PROBLEM));

    // One that the user has chosen and that cannot be used.
    window.click(MICROPHONE);
    window.click(LINE);
    assert_eq!(window.carry_out().last(), Some(&choose(Some(LINE))));
    window.input_changed(None, Some(PROBLEM));
    assert!(window.shows(PROBLEM));
    assert_eq!(saved(), None);
    window.click("None");
    let none = window.places("None");
    window.click_at(none[none.len() - 1]);
    assert_eq!(window.carry_out().last(), Some(&choose(None)));
}

#[test]
fn the_latency_is_estimated_or_entered() {
    let folder = TestFolder::new("latency");
    let mut window = Window::new();
    window.app.folders = Some(folder.folders());
    window.open_device();
    window.click("Settings");
    window.click("Audio Devices");
    window.input_level(0.0);
    // Only the buffer of the output.
    assert!(window.shows("Auto") && window.shows("10.0 ms"));
    window.input_changed(Some(MICROPHONE), None);
    assert!(window.shows("20.0 ms"));
    window.sent_commands();
    window.click("Auto");
    window.click("Manual");
    window.frame(Vec::new());
    // Begins with the estimate.
    assert!(window.shows("Manual") && window.shows("20.0"));
    window.click("20.0");
    window.key(CTRL, Key::A);
    window.type_text("7.5");
    window.key(Modifiers::NONE, Key::Enter);
    assert!(window.shows("7.5"));
    let manual = LatencyCompensation::Manual(7.5);
    let (settings, _) = Settings::load(&folder.folders().settings_file());
    assert_eq!(settings.input_latency, manual);
    // The control thread knows as well.
    let sent = window.sent_commands();
    let last = sent.iter().rev().find_map(|command| match command {
        AudioCommand::SetPreferences(preferences) => Some(preferences.input_latency),
        _ => None,
    });
    assert_eq!(last, Some(manual));
}

#[test]
fn the_source_and_the_monitor_belong_to_the_track() {
    let mut window = Window::new();
    let source = |track_id, source| AudioCommand::SetTrackInputSource { track_id, source };
    let monitor = |track_id, monitor| AudioCommand::SetTrackMonitor { track_id, monitor };
    assert_eq!(
        window.choose_source(1, "Audio Input"),
        [source(2, InputSource::Audio)]
    );
    assert!(window.shows("Audio"));
    // The same again is no change.
    assert!(window.choose_source(1, "Audio Input").is_empty());

    let accents = window.accents();
    let [_, _, button] = window.input_controls(1);
    window.click_at(button);
    assert_eq!(window.carry_out(), [monitor(2, true)]);
    assert_eq!(window.accents(), accents + 1);
    // In the mixer as well, where it can be turned off again.
    window.key(Modifiers::NONE, Key::M);
    window.frame(Vec::new());
    let lit = |window: &Window| -> Vec<Rect> {
        let fills = window.fills.iter();
        let lit = fills.filter(|(color, rect)| *color == colors().accent && rect.top() > 450.0);
        lit.map(|(_, rect)| *rect).collect()
    };
    let buttons = lit(&window);
    assert_eq!(buttons.len(), 1);
    window.click_at(buttons[0].center());
    assert_eq!(window.carry_out(), [monitor(2, false)]);
    assert!(lit(&window).is_empty());
    window.key(Modifiers::NONE, Key::M);

    assert_eq!(
        window.choose_source(1, "MIDI Input"),
        [source(2, InputSource::Midi)]
    );
    assert_eq!(
        window.choose_source(1, "No Input"),
        [source(2, InputSource::None)]
    );
    // None of this can be undone.
    assert!(!window.app.view.can_undo);
}

/// The window shows it at once, without waiting for the control thread.
#[test]
fn an_instrument_makes_a_track_listen_to_midi() {
    let mut window = Window::new();
    assert!(!window.shows("MIDI"));
    window.app.send(vec![AudioCommand::SetTrackInstrument {
        track_id: 1,
        instrument: Some(InstrumentRef::Synth),
    }]);
    window.frame(Vec::new());
    assert!(window.shows("MIDI"));
}

#[test]
fn the_level_of_the_input_is_next_to_the_tracks_that_are_armed_for_it() {
    let mut window = Window::new();
    window.input_changed(Some(MICROPHONE), None);
    window.input_level(0.5);
    assert!(window.input_meters().is_empty());
    window.choose_source(1, "Audio Input");
    assert!(window.input_meters().is_empty());
    let [arm, _, _] = window.input_controls(1);
    window.click_at(arm);
    window.carry_out();
    window.input_level(0.5);
    // Without a monitor as well.
    let [loud] = window.input_meters()[..] else {
        panic!("{:?}", window.input_meters());
    };
    let [_, source, button] = window.input_controls(1);
    assert!(loud.top() > button.y && loud.bottom() < source.y);
    window.input_level(0.05);
    let quiet = window.input_meters()[0];
    assert!(quiet.width() > 5.0 && quiet.width() < loud.width() - 5.0);
    window.input_level(0.0);
    assert!(window.input_meters().is_empty());

    // It is in the settings as well.
    window.open_device();
    window.input_level(0.5);
    window.click("Settings");
    window.click("Audio Devices");
    let wide = |window: &Window| {
        let fills = window.fills.iter();
        let fills = fills.filter(|(color, _)| *color == colors().green);
        fills.map(|(_, rect)| rect.width()).fold(0.0, f32::max)
    };
    // -6 of 60 dB.
    assert!((wide(&window) - 180.0).abs() < 1.0);
    window.input_level(0.0);
    assert_eq!(wide(&window), 0.0);
}

#[test]
fn the_monitor_warns_about_feedback() {
    let mut window = Window::new();
    let [_, _, button] = window.input_controls(0);
    window.frame(vec![Event::PointerMoved(button)]);
    for _ in 0..90 {
        window.frame(Vec::new());
    }
    let hint = window
        .texts
        .iter()
        .find(|(text, _)| text.starts_with("Monitor input (use headphones to avoid feedback)"));
    let (hint, _) = hint.expect("a hint");
    assert!(hint.contains("armed with the source Audio"));
}

/// Recording audio is not possible yet, and nothing pretends that it is.
#[test]
fn the_record_button_knows_what_tracks_listen_to() {
    const LATER: &str =
        "Audio recording comes in the next update; audio input monitoring is available now.";
    const NO_AUDIO: &str = "No audio input selected. Choose a device in Settings > Audio Devices.";
    const NO_PORTS: &str = "No MIDI input ports found on this system.";
    let mut window = Window::new();
    let button = window.record_button();
    let hint = |window: &mut Window, tracks: &[InputSource]| -> Option<String> {
        for (track, source) in window.arrangement.tracks.iter_mut().zip(tracks) {
            (track.input_source, track.armed) = (*source, true);
        }
        window.report();
        window.frame(Vec::new());
        window.click_at(button);
        match &window.carry_out()[..] {
            [] => {}
            [AudioCommand::StartRecord] => return None,
            commands => panic!("{commands:?}"),
        }
        let hints = window.texts.iter().filter(|(text, rect)| {
            text.ends_with('.') && rect.center().y > 650.0 && rect.width() > 200.0
        });
        let hints: Vec<&String> = hints.map(|(text, _)| text).collect();
        assert_eq!(hints.len(), 1, "{hints:?}");
        Some(hints[0].clone())
    };
    use InputSource::{Audio, Midi, None as Nothing};

    let text = hint(&mut window, &[]).unwrap();
    assert!(text.starts_with(NO_PORTS) && text.contains("arm a track with MIDI or audio input"));
    assert_eq!(hint(&mut window, &[Nothing; 4]).unwrap(), text);
    assert_eq!(hint(&mut window, &[Audio, Nothing]).unwrap(), NO_AUDIO);
    window.input_changed(Some(MICROPHONE), None);
    assert_eq!(hint(&mut window, &[Audio, Nothing]).unwrap(), LATER);
    // MIDI goes first, and works as before.
    assert_eq!(hint(&mut window, &[Audio, Midi]).unwrap(), NO_PORTS);
    window.tell(AudioEvent::MidiInputsChanged {
        ports: vec!["Keys".into()],
        open: Some("Keys".into()),
    });
    assert_eq!(hint(&mut window, &[Audio, Midi]), None);
    assert_eq!(hint(&mut window, &[Audio, Audio]).unwrap(), LATER);
    let text = hint(&mut window, &[Nothing; 4]).unwrap();
    assert!(text.starts_with("No track is armed with MIDI or audio input."));
}
