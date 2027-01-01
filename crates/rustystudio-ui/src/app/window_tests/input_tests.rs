//! The audio input: the settings of the device, and what tracks do with it.

use rustystudio_core::input::{InputDeviceInfo, InputSource, InputStatus, LatencyCompensation};
use rustystudio_core::instrument::InstrumentKind;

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

    /// The places of a track's controls for its input in the timeline: the button to arm it, and its
    /// source. The first track has the number 0.
    fn input_controls(&self, index: usize) -> [Pos2; 2] {
        let arm = self.places("R")[index];
        [arm, arm + vec2(43.0, 0.0)]
    }

    /// Which source the button next to that for arming shows.
    fn source(&self, index: usize) -> String {
        let [_, source] = self.input_controls(index);
        let mut texts = self.texts.iter();
        let shown = texts.find(|(_, rect)| (rect.center() - source).length() < 4.0);
        shown.expect("a source").0.clone()
    }

    /// Clicks the button to arm a track.
    fn arm(&mut self, index: usize) -> Vec<AudioCommand> {
        let [arm, _] = self.input_controls(index);
        self.click_at(arm);
        self.carry_out()
    }

    /// Which tracks are armed, and which can be heard.
    fn monitored(&self) -> Vec<(bool, bool)> {
        let tracks = self.app.view.arrangement.tracks.iter();
        tracks.map(|t| (t.armed, t.monitors_input())).collect()
    }

    fn choose_source(&mut self, index: usize, name: &str) -> Vec<AudioCommand> {
        let [_, source] = self.input_controls(index);
        self.click_at(source);
        self.click(name);
        self.carry_out()
    }

    /// The filled parts of meters that are as high as those for the input of a track.
    fn input_meters(&self) -> Vec<Rect> {
        // They begin where the buttons to arm the tracks do.
        let arm = self.find("R").x;
        let fills = self.fills.iter();
        let fills = fills.filter(|(color, rect)| {
            let is_below = (rect.left() - arm).abs() < 14.0;
            *color == colors().green && (rect.height() - 3.0).abs() < 0.1 && is_below
        });
        fills.map(|(_, rect)| *rect).collect()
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

/// With ASIO, the driver of the output is that of the input as well. `channels` is how many it has for that.
pub(super) fn driver(sample_rate: u32, channels: u16) -> AudioEvent {
    AudioEvent::DeviceOpened {
        // Tests are also built without ASIO. What matters is what the device says about itself.
        backend: BackendKind::Wasapi,
        info: DeviceInfo {
            name: "ASIO4ALL v2".into(),
            sample_rate,
            channels: 2,
            buffer_size: 256,
            backend_name: "ASIO".into(),
            sample_rates: vec![44_100, 48_000, 96_000],
            driver_inputs: Some(channels),
        },
        output: None,
    }
}

impl Window {
    /// What the audio thread reports about the device.
    pub(super) fn runs_at(&mut self, sample_rate: u32, buffer_frames: u32) {
        self.telemetry.write(Telemetry {
            sample_rate,
            buffer_frames,
            ..Telemetry::default()
        });
        self.frame(Vec::new());
        self.frame(Vec::new());
    }
}

#[test]
fn an_asio_driver_is_its_own_input() {
    let mut window = Window::new();
    window.click("Settings");
    window.click("Audio Devices");
    window.open_device();
    window.runs_at(48_000, 480);
    assert!(window.shows("Input device") && window.shows("480 frames (10.0 ms)"));
    assert!(window.shows("48000 Hz"));

    window.tell(driver(44_100, 2));
    window.tell(AudioEvent::InputDeviceChanged {
        input: Some(InputStatus {
            name: "ASIO4ALL v2".into(),
            channels: 2,
            sample_rate: 44_100,
            buffer_frames: 256,
        }),
        problem: None,
    });
    window.runs_at(44_100, 256);
    // Nothing to choose, and the name of the driver without anything in front of it.
    assert!(!window.shows("Input device") && !window.shows("None"));
    assert!(window.shows("ASIO4ALL v2, the same driver as the output"));
    assert!(window.shows("2 channels mixed to one, 44100 Hz"));
    assert!(window.shows("ASIO4ALL v2") && !window.shows_part("First ASIO driver"));
    assert!(window.shows("256 frames (5.8 ms)"));
    window.click("256 frames (5.8 ms)");
    assert!(window.shows("512 frames (11.6 ms)"));
    window.key(Modifiers::NONE, Key::Escape);

    // Why there is no sound from it, although it has channels.
    let problem = "audio input error: in use";
    window.input_changed(None, Some(problem));
    assert!(window.shows(problem) && window.shows("Off"));
    window.input_changed(None, None);

    window.tell(driver(44_100, 0));
    assert!(window.shows("ASIO driver has no input channels") && window.shows("Off"));
    assert!(!window.shows("Input device") && !window.shows_part("the same driver"));
    // Choosing one in the settings would not help.
    window.click("Edit 1");
    window.arm(0);
    let record = window.record_button();
    window.click_at(record);
    assert!(window.shows_part("The ASIO driver has no audio input"));

    // Another backend has its own inputs again.
    window.click("Settings");
    window.open_device();
    assert!(window.shows("Input device") && window.shows("System default: test"));
}

#[test]
fn the_sample_rate_of_an_asio_driver_can_be_chosen() {
    let folder = TestFolder::new("rate");
    let mut window = Window::new();
    window.app.folders = Some(folder.folders());
    window.click("Settings");
    window.click("Audio Devices");
    let saved = || {
        let (settings, _) = Settings::load(&folder.folders().settings_file());
        settings.sample_rate
    };
    // Windows decides about this one.
    window.open_device();
    window.runs_at(48_000, 480);
    window.click("48000 Hz");
    assert!(window.sent_commands().is_empty() && !window.shows("96000 Hz"));

    window.tell(driver(44_100, 2));
    window.runs_at(44_100, 256);
    window.click("44100 Hz");
    assert!(window.shows("48000 Hz") && window.shows("96000 Hz"));
    window.click("48000 Hz");
    assert_eq!(
        window.sent_commands(),
        [AudioCommand::SetSampleRate(48_000)]
    );
    // Only once it works.
    assert_eq!(saved(), None);
    window.tell(driver(48_000, 2));
    window.runs_at(48_000, 256);
    assert_eq!(saved(), Some(48_000));
    assert!(window.shows("256 frames (5.3 ms)"));

    // The driver does not accept this one, and goes on as before.
    window.click("48000 Hz");
    window.click("96000 Hz");
    window.tell(driver(48_000, 2));
    const PROBLEM: &str = "the sample rate stays at 48000 Hz: the driver does not run at 96000 Hz";
    window.tell(AudioEvent::Error(PROBLEM.into()));
    assert!(window.shows(PROBLEM) && window.shows("48000 Hz"));
    assert_eq!(saved(), Some(48_000));
    // A rate that nobody has chosen, because of the clips in a project.
    window.app.send(vec![AudioCommand::SetBufferSize(512)]);
    window.tell(driver(44_100, 2));
    assert_eq!(saved(), Some(48_000));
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
    assert!(window.shows("20.0 ms") && window.shows("applied to audio recordings"));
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
fn the_estimated_latency_says_what_is_not_in_it() {
    let mut window = Window::new();
    window.open_device();
    window.click("Settings");
    window.click("Audio Devices");
    window.input_level(0.0);
    let estimate = window.find("10.0 ms");
    window.frame(vec![Event::PointerMoved(estimate)]);
    for _ in 0..90 {
        window.frame(Vec::new());
    }
    let mut texts = window.texts.iter().map(|(text, _)| text);
    let hint = texts.find(|text| text.contains("Auto only estimates"));
    assert!(
        hint.expect("a hint")
            .contains("Use Manual when recordings land late")
    );
}

#[test]
fn arming_a_track_for_audio_is_all_it_takes_to_hear_it() {
    let mut window = Window::new();
    let source = |track_id, source| AudioCommand::SetTrackInputSource { track_id, source };
    let armed = |track_id, armed| AudioCommand::SetTrackArmed { track_id, armed };
    // That is what a track listens to from the start, so there is no change.
    assert_eq!(window.source(1), "Audio");
    assert!(window.choose_source(1, "Audio Input").is_empty());
    assert_eq!(window.monitored()[1], (false, false));

    // A single command, and the window knows at once.
    let [arm, _] = window.input_controls(1);
    window.click_at(arm);
    assert_eq!(window.monitored()[1], (true, true));
    assert_eq!(window.carry_out(), [armed(2, true)]);
    assert_eq!(window.monitored()[1], (true, true));
    assert_eq!(window.arm(1), [armed(2, false)]);
    assert_eq!(window.monitored()[1], (false, false));

    // Notes are not audio. Neither is nothing.
    window.arm(1);
    assert_eq!(
        window.choose_source(1, "MIDI Input"),
        [source(2, InputSource::Midi)]
    );
    assert_eq!(window.monitored()[1], (true, false));
    window.choose_source(1, "Audio Input");
    assert_eq!(window.monitored()[1], (true, true));
    assert_eq!(
        window.choose_source(1, "No Input"),
        [source(2, InputSource::None)]
    );
    assert_eq!(window.monitored()[1], (true, false));
    // The other tracks are left alone.
    assert_eq!(window.monitored()[2], (false, false));
    // Only the sources can be undone, and undoing never lets the input be heard.
    assert!(window.app.view.can_undo);
    for (name, monitored) in [("Audio", false), ("MIDI", false), ("Audio", false)] {
        window.key(CTRL, Key::Z);
        window.carry_out();
        assert_eq!(window.source(1), name);
        assert_eq!(window.monitored()[1], (true, monitored));
    }
    assert!(!window.app.view.can_undo);
}

/// The loudspeakers only show what can be heard.
#[test]
fn there_is_no_button_for_monitoring() {
    let mut window = Window::new();
    window.arm(1);
    window.key(Modifiers::NONE, Key::M);
    window.frame(Vec::new());
    // In the timeline and in the mixer.
    let accents = |window: &Window| {
        let fills = window.fills.iter();
        fills.filter(|(color, _)| *color == colors().accent).count()
    };
    let before = accents(&window);
    let [_, automation, ..] = window.places("A")[..] else {
        panic!("{:?}", window.places("A"));
    };
    let mut in_mixer = window.places("R")[4..].to_vec();
    in_mixer.sort_by(|a, b| a.x.total_cmp(&b.x));
    for place in [
        automation + vec2(0.0, 23.0),
        in_mixer[1] + vec2(-10.0, 21.0),
    ] {
        window.click_at(place);
        let sent = window.sent_commands();
        let is_monitor = |command: &AudioCommand| {
            matches!(
                command,
                AudioCommand::SetTrackMonitor { .. } | AudioCommand::SetTrackArmed { .. }
            )
        };
        assert!(!sent.iter().any(is_monitor), "{sent:?}");
        assert_eq!(accents(&window), before);
    }
}

/// The window shows it at once, without waiting for the control thread.
#[test]
fn an_instrument_makes_a_track_listen_to_midi() {
    let mut window = Window::new();
    let set = |window: &mut Window, instrument| {
        window.app.send(vec![AudioCommand::SetTrackInstrument {
            track_id: 1,
            instrument,
        }]);
        window.frame(Vec::new());
        window.source(0)
    };
    assert_eq!(window.source(0), "Audio");
    assert_eq!(set(&mut window, Some(InstrumentKind::Synth)), "MIDI");
    assert_eq!(set(&mut window, None), "Audio");
    window.carry_out();

    // With MIDI, armed tracks are played and recorded, but not heard through the microphone.
    set(&mut window, Some(InstrumentKind::Synth));
    window.carry_out();
    window.arm(0);
    assert!(window.arrangement.tracks[0].takes_midi());
    assert_eq!(window.monitored()[0], (true, false));
    window.tell(AudioEvent::MidiInputsChanged {
        ports: vec!["Keys".into()],
        open: Some("Keys".into()),
    });
    let button = window.record_button();
    window.click_at(button);
    assert_eq!(window.carry_out(), [AudioCommand::StartRecord]);
}

#[test]
fn the_button_to_arm_a_track_is_below_its_name() {
    let mut window = Window::new();
    window.click("Insert new track");
    window.carry_out();
    let shown = window.places("R");
    assert_eq!(shown.len(), 5);
    for (index, arm) in shown.into_iter().enumerate() {
        let name = window.find(&format!("Track {}", index + 1));
        assert!(arm.x < 100.0 + name.x && (arm.y - name.y - 20.0).abs() < 4.0);
        assert_eq!(window.source(index), "Audio");
    }
    // Clicking it does not select the track, or whatever is below it.
    assert_eq!(window.arm(4).len(), 1);
    // There is some text left for a very low row.
    window.arrangement.tracks[0].set_height(Some(1.0));
    window.report();
    window.frame(Vec::new());
    let (name, [arm, _]) = (window.find("Track 1"), window.input_controls(0));
    assert!(arm.y - name.y > 10.0 && arm.y < window.find("Track 2").y - 12.0);
    assert_eq!(window.source(0), "Audio");
}

#[test]
fn the_level_of_the_input_is_next_to_the_tracks_that_are_armed_for_it() {
    let mut window = Window::new();
    window.input_changed(Some(MICROPHONE), None);
    window.input_level(0.5);
    assert!(window.input_meters().is_empty());
    window.arm(1);
    window.input_level(0.5);
    let [loud] = window.input_meters()[..] else {
        panic!("{:?}", window.input_meters());
    };
    let [_, source] = window.input_controls(1);
    assert!(loud.top() > source.y + 9.0 && loud.bottom() < source.y + 18.0);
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
fn the_arm_button_warns_about_feedback() {
    let mut window = Window::new();
    let hint = |window: &mut Window| -> String {
        let [arm, _] = window.input_controls(0);
        window.frame(vec![Event::PointerMoved(Pos2::ZERO)]);
        window.frame(vec![Event::PointerMoved(arm)]);
        for _ in 0..90 {
            window.frame(Vec::new());
        }
        let mut texts = window.texts.iter().map(|(text, _)| text);
        let hint = texts.find(|text| text.starts_with("Arm track for input"));
        hint.expect("a hint").clone()
    };
    let before = hint(&mut window);
    assert!(before.contains("(source: Audio)") && before.contains("can be heard through"));
    assert!(before.contains("Use headphones to avoid feedback"));

    // From an older project, in which the monitor was off.
    let track = &mut window.arrangement.tracks[0];
    (track.armed, track.monitor) = (true, false);
    window.report();
    window.frame(Vec::new());
    assert!(hint(&mut window).contains("Disarm and arm the track to hear it"));
}

#[test]
fn the_record_button_knows_what_tracks_listen_to() {
    const NO_AUDIO: &str = "No audio input selected. Choose a device in Settings > Audio Devices.";
    const NO_PORTS: &str = "No MIDI input ports found on this system.";
    const NO_PORT: &str = "No MIDI input selected. Choose a port in Settings > MIDI Devices.";
    let mut window = Window::new();
    let button = window.record_button();
    // What the button says, and whether the recording starts all the same.
    let press = |window: &mut Window, tracks: &[InputSource]| -> (String, bool) {
        for (track, source) in window.arrangement.tracks.iter_mut().zip(tracks) {
            (track.input_source, track.armed) = (*source, true);
        }
        window.report();
        // The last hint is gone.
        window.time += 10.0;
        window.frame(Vec::new());
        window.click_at(button);
        window.time -= 1.0;
        let starts = match &window.carry_out()[..] {
            [] => false,
            [AudioCommand::StartRecord] => true,
            commands => panic!("{commands:?}"),
        };
        let hints = window.texts.iter().filter(|(text, rect)| {
            text.ends_with('.') && rect.center().y > 650.0 && rect.width() > 200.0
        });
        let hints: Vec<&str> = hints.map(|(text, _)| &**text).collect();
        assert!(hints.len() <= 1, "{hints:?}");
        (hints.concat(), starts)
    };
    let midi_inputs = |window: &mut Window, open: Option<&str>| {
        window.tell(AudioEvent::MidiInputsChanged {
            ports: vec!["Keys".into()],
            open: open.map(str::to_owned),
        });
    };
    use InputSource::{Audio, Midi, None as Nothing};
    let says = |text: &str, starts| (text.to_owned(), starts);

    let (text, starts) = press(&mut window, &[]);
    assert!(text.starts_with("No track is armed with audio or MIDI input.") && !starts);
    assert!(text.contains("next to R, below the name"));
    assert_eq!(press(&mut window, &[Nothing; 4]), (text.clone(), false));
    assert_eq!(press(&mut window, &[Audio, Nothing]), says(NO_AUDIO, false));
    let both = format!("{NO_PORTS} {NO_AUDIO}");
    assert_eq!(press(&mut window, &[Audio, Midi]), (both, false));

    // Whatever is possible is recorded, with a hint about the rest.
    window.input_changed(Some(MICROPHONE), None);
    assert_eq!(press(&mut window, &[Audio, Nothing]), says("", true));
    let only_audio = |hint: &str| (format!("{hint} Only audio is recorded."), true);
    assert_eq!(press(&mut window, &[Audio, Midi]), only_audio(NO_PORTS));
    midi_inputs(&mut window, None);
    assert_eq!(press(&mut window, &[Audio, Midi]), only_audio(NO_PORT));
    assert_eq!(press(&mut window, &[Nothing, Midi]), says(NO_PORT, false));
    midi_inputs(&mut window, Some("Keys"));
    assert_eq!(press(&mut window, &[Audio, Midi]), says("", true));
    assert_eq!(press(&mut window, &[Audio, Audio]), says("", true));
    window.input_changed(None, None);
    let only_midi = (format!("{NO_AUDIO} Only MIDI is recorded."), true);
    assert_eq!(press(&mut window, &[Audio, Midi]), only_midi);
    assert_eq!(press(&mut window, &[Nothing; 4]), (text, false));
}

/// From the button to the clip, with the control thread played by the test.
#[test]
fn a_recording_is_seen_until_it_is_a_clip() {
    let mut window = Window::new();
    window.input_changed(Some(MICROPHONE), None);
    for (index, source) in [(1, InputSource::Audio), (2, InputSource::Midi)] {
        let track = &mut window.arrangement.tracks[index];
        (track.armed, track.input_source) = (true, source);
    }
    window.report();
    window.frame(Vec::new());
    let button = window.record_button();
    window.click_at(button);
    assert_eq!(window.carry_out(), [AudioCommand::StartRecord]);

    let telemetry = |window: &mut Window, recorded_samples: Option<usize>| {
        window.telemetry.write(Telemetry {
            sample_rate: 48_000,
            playing: true,
            recording: recorded_samples.is_some(),
            recorded_samples: recorded_samples.unwrap_or(0),
            input_active: true,
            input_peak: 0.5,
            ..Telemetry::default()
        });
        window.frame(Vec::new());
        window.frame(Vec::new());
    };
    let red_lanes = |window: &Window| {
        let color = colors()
            .lane
            .lerp_to_gamma(colors().red, crate::timeline::RECORDED_LANE);
        window
            .fills
            .iter()
            .filter(|(fill, _)| *fill == color)
            .count()
    };
    telemetry(&mut window, None);
    assert!(red_lanes(&window) == 0 && window.input_meters().len() == 1);
    telemetry(&mut window, Some(48_000 * 75 + 24_000));
    // Only the track with the microphone, because there is no port for the other one.
    assert!(window.shows("REC 01:15.5") && red_lanes(&window) == 1);
    let [meter] = window.input_meters()[..] else {
        panic!("{:?}", window.input_meters());
    };
    assert!(meter.width() > 10.0);

    // The button is still at the same place, and ends the recording.
    window.click_at(button);
    assert_eq!(window.carry_out(), [AudioCommand::StopRecord]);
    let clip = Clip {
        id: 9,
        track_id: 2,
        source_path: "Recordings/2026-12-30_123456.wav".into(),
        ..window.arrangement.clips[0].clone()
    };
    let clips = vec![clip.into()];
    let command = EditCommand::PutClips { clips };
    let history = &mut window.history;
    history.push(&command, &mut window.arrangement).unwrap();
    window.report();
    telemetry(&mut window, None);
    assert!(window.shows("2026-12-30_123456.wav") && window.app.view.can_undo);
    assert!(!window.texts.iter().any(|(text, _)| text.starts_with("REC")));
    assert_eq!(red_lanes(&window), 0);
}
