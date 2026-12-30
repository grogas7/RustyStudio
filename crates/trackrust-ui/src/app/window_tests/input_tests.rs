//! The settings of the audio input.

use trackrust_core::input::{InputDeviceInfo, InputStatus, LatencyCompensation};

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
