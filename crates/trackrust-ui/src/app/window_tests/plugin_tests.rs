//! The chips with plugins, and the panel with their parameters.

use trackrust_core::automation::AutomationTarget;
use trackrust_core::message::{ParamSnapshot, PluginName};

use super::*;

const TRACK: StripId = StripId::Track(2);
const OPEN: AudioCommand = AudioCommand::OpenPluginEditor { strip: TRACK };

fn param(id: u32, name: &str) -> ParamInfo {
    ParamInfo {
        id,
        name: name.into(),
        min: 0.0,
        max: 1.0,
        default: 0.0,
        current: 0.25,
        stepped: false,
    }
}

impl Window {
    /// The last text with this name in the timeline, where the chip of the plugin is.
    #[track_caller]
    fn chip(&self) -> Pos2 {
        let controls = SIZE.x - browser::WIDTH - crate::track_controls::WIDTH - 20.0;
        let mut places = self.places("AmpliTube 5").into_iter();
        places
            .find(|place| (controls..SIZE.x - browser::WIDTH).contains(&place.x))
            .expect("a chip")
    }

    fn loaded(&mut self, editor: EditorState, latency: Option<u32>) {
        let descriptor = self.scan().remove(0);
        self.events
            .send(AudioEvent::PluginLoaded {
                strip: TRACK,
                descriptor,
                params: vec![param(1, "Drive"), param(2, "Tone")],
                editor,
                latency,
            })
            .unwrap();
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    /// With a plugin on the second track that has two parameters.
    fn with_plugin(editor: EditorState) -> Self {
        let mut window = Self::new();
        window.open_device();
        let params = vec![param(1, "Drive"), param(2, "Tone")];
        window.load_plugin(TRACK, params, editor);
        window.sent_commands();
        window
    }

    /// The value of a parameter, which is the first text to the right of its name.
    fn field_of(&self, name: &str) -> Rect {
        let label = self.find(name);
        let texts = self.texts.iter().map(|(_, rect)| *rect);
        texts
            .filter(|rect| (rect.center().y - label.y).abs() < 4.0 && rect.left() > label.x + 60.0)
            .min_by(|a, b| a.left().total_cmp(&b.left()))
            .expect("a value")
    }

    /// The right edge of the slider of a parameter, which is where its value is the largest.
    fn slider_end(&self, name: &str) -> Pos2 {
        let field = self.field_of(name);
        egui::pos2(field.left() - 26.0, field.center().y)
    }
}

#[test]
fn a_click_on_the_chip_opens_the_window_of_the_plugin() {
    let mut window = Window::with_plugin(EditorState::Closed);
    let windows = |window: &Window| {
        let is_visible = |id: egui::Id| window.ctx.memory(|memory| memory.area_rect(id).is_some());
        is_visible(egui::Id::unique("plugin window"))
    };
    let chip = window.chip();
    window.click_at(chip);
    let select = AudioCommand::SelectStrip { strip: TRACK };
    let commands = window.carry_out();
    assert!(commands.contains(&OPEN) && commands.contains(&select));
    assert_eq!(commands.len(), 2);
    // Nothing else opens, neither the panel nor the window that there once was.
    window.loaded(EditorState::Open, Some(7));
    assert!(!window.app.shell.plugins && !windows(&window));
    assert!(
        !window
            .texts
            .iter()
            .any(|(text, _)| text.starts_with("Plugin on"))
    );
    // Brings it to the front.
    window.click_at(chip);
    assert_eq!(window.carry_out(), [OPEN]);
}

#[test]
fn plugins_without_a_window_show_their_parameters() {
    let mut window = Window::with_plugin(EditorState::Unavailable);
    let chip = window.chip();
    window.click_at(chip);
    assert!(!window.carry_out().contains(&OPEN));
    assert!(window.shows("AmpliTube 5: 2 parameters") && window.shows("Drive"));
    window.click("Editor");
    assert!(window.carry_out().is_empty());

    // With VST3, it only turns out while the window opens.
    let mut window = Window::with_plugin(EditorState::Closed);
    window.click_at(chip);
    assert!(window.carry_out().contains(&OPEN) && !window.app.shell.plugins);
    window.loaded(EditorState::Unavailable, Some(7));
    assert!(window.app.shell.plugins && window.shows("Drive"));
    // This was the answer to the click, and only that.
    window.key(Modifiers::NONE, Key::V);
    window.loaded(EditorState::Unavailable, Some(7));
    assert!(!window.app.shell.plugins);
}

#[test]
fn a_right_click_on_the_chip_offers_the_rest() {
    let mut window = Window::with_plugin(EditorState::Closed);
    let chip = window.chip();
    let choose = |window: &mut Window, entry: &str| {
        window.click_with(PointerButton::Secondary, chip);
        window.click(entry);
        window.carry_out()
    };
    assert!(choose(&mut window, "Open Editor").contains(&OPEN));
    assert!(!window.app.shell.plugins);
    assert!(!choose(&mut window, "Show Parameters").contains(&OPEN));
    assert!(window.app.shell.plugins && window.shows("Drive"));
    window.key(Modifiers::NONE, Key::V);
    assert_eq!(
        choose(&mut window, "Unload Plugin"),
        [AudioCommand::ClearTrackPlugin { track_id: 2 }]
    );
}

#[test]
fn the_panel_shows_a_card_for_every_plugin() {
    let mut window = Window::with_plugin(EditorState::Closed);
    window.arrangement.add_bus(1, "Reverb").unwrap();
    let bus = StripId::Bus(1);
    window.load_plugin(bus, vec![param(5, "Size")], EditorState::Closed);
    window.key(Modifiers::NONE, Key::V);
    assert!(window.shows("2 loaded") && window.shows("Reverb"));
    // The first track is selected, and has none.
    assert!(!window.shows("Drive") && !window.shows("Size"));
    window.click("Reverb");
    assert_eq!(window.app.selected_strip(), Some(bus));
    let select = AudioCommand::SelectStrip { strip: bus };
    assert_eq!(window.carry_out(), [select]);
    assert!(window.shows("AmpliTube 5: 1 parameter") && window.shows("Size"));
    // The card of the track is the first one, and its owner is above its name.
    let card = window
        .places("Track 2")
        .into_iter()
        .max_by(|a, b| a.x.total_cmp(&b.x));
    window.click_at(card.unwrap());
    assert_eq!(window.app.selected_track, Some(2));
    assert!(window.shows("Drive") && !window.shows("Size"));
    window.carry_out();

    // The buttons do not select anything.
    let editors = window.places("Editor");
    assert_eq!(editors.len(), 2);
    window.click_at(editors[1]);
    let open = AudioCommand::OpenPluginEditor { strip: bus };
    assert_eq!(window.carry_out(), [open]);
    assert_eq!(window.app.selected_strip(), Some(TRACK));
    let unload = egui::pos2(editors[0].x + 34.0, editors[0].y);
    window.click_at(unload);
    assert_eq!(
        window.carry_out(),
        [AudioCommand::ClearTrackPlugin { track_id: 2 }]
    );
    window
        .events
        .send(AudioEvent::PluginUnloaded { strip: TRACK })
        .unwrap();
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.shows("1 loaded") && !window.shows("Drive"));
}

#[test]
fn the_panel_shows_the_delay_without_adding_it_anywhere() {
    let mut window = Window::with_plugin(EditorState::Closed);
    window.key(Modifiers::NONE, Key::V);
    let telemetry = Telemetry {
        sample_rate: 48_000,
        latency_ms: 20.0,
        ..Telemetry::default()
    };
    window.telemetry.write(telemetry);
    window.loaded(EditorState::Closed, Some(480));
    assert!(window.shows("Plugin delay: 480 samples"));
    assert!(window.shows("Total round trip: 30.0 ms"));
    // The latency at the top is still that of the device.
    assert!(window.shows("WASAPI   48000 Hz   20.00 ms"));
    window.telemetry.write(telemetry);
    window.loaded(EditorState::Closed, None);
    assert!(window.shows("Plugin delay: unknown"));
    assert!(window.shows("Audio device only: 20.0 ms"));
}

#[test]
fn parameters_can_be_changed_and_automated() {
    let mut window = Window::with_plugin(EditorState::Closed);
    window.click("Track 2");
    window.key(Modifiers::NONE, Key::V);
    window.sent_commands();
    let end = window.slider_end("Tone");
    window.click_at(end);
    let commands = window.carry_out();
    let Some(AudioCommand::SetPluginParam {
        strip: TRACK,
        param_id: 2,
        value,
    }) = commands.last()
    else {
        panic!("{commands:?}");
    };
    assert!(*value > 0.8, "{value}");
    // Values can be typed as well.
    let tone = window.find("Tone").y;
    let field = window.field_of("Tone").center();
    window.click_at(field);
    window.key(CTRL, Key::A);
    window.type_text("0.5");
    window.key(Modifiers::NONE, Key::Enter);
    let set = |value| AudioCommand::SetPluginParam {
        strip: TRACK,
        param_id: 2,
        value,
    };
    assert_eq!(window.carry_out().last(), Some(&set(0.5)));

    // What the audio thread reports is shown, such as automation or changes in the own window.
    window.telemetry.write(Telemetry {
        sample_rate: 48_000,
        plugin_strip: Some(TRACK),
        loaded_plugin: Some(PluginName::new("AmpliTube 5")),
        params: ParamSnapshot::new([0.125, 0.875]),
        ..Telemetry::default()
    });
    window.frame(Vec::new());
    assert!(window.shows("0.125") && window.shows("0.875"));

    let mut buttons = window.places("A");
    buttons.retain(|place| (place.y - tone).abs() < 4.0);
    let [button] = buttons[..] else {
        panic!("{buttons:?}");
    };
    window.click_at(button);
    let lanes = &window.app.timeline.automation;
    assert!(lanes.is_open(Some(TRACK)));
    let target = lanes.target(Some(TRACK), &window.app.view.arrangement);
    assert_eq!(target, AutomationTarget::param(TRACK, 2));
}

/// Some plugins have thousands of parameters.
#[test]
fn only_visible_parameters_are_laid_out() {
    let mut window = Window::new();
    window.click("Track 2");
    let params = (0..5_000).map(|id| param(id, &format!("Parameter {id}")));
    window.load_plugin(TRACK, params.collect(), EditorState::Closed);
    window.key(Modifiers::NONE, Key::V);
    let count = |window: &Window| {
        let texts = window.texts.iter();
        texts
            .filter(|(text, _)| text.starts_with("Parameter "))
            .count()
    };
    assert!(window.shows("AmpliTube 5: 5000 parameters"));
    assert!((10..40).contains(&count(&window)) && window.shows("Parameter 0"));
    let pointer = window.find("Parameter 5");
    window.frame(vec![Event::PointerMoved(pointer)]);
    for _ in 0..40 {
        window.frame(vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -100_000.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }]);
    }
    assert!(window.shows("Parameter 4999") && !window.shows("Parameter 0"));
    assert!((10..40).contains(&count(&window)));
}

/// There is not always room for both panels on the right. Nothing breaks in any case.
#[test]
fn small_windows_have_the_panel_too() {
    let mut window = Window::with_plugin(EditorState::Closed);
    window.click("Track 2");
    window.key(Modifiers::NONE, Key::V);
    assert!(window.shows("Categories:") && window.shows("Drive"));
    for size in [vec2(300.0, 200.0), vec2(640.0, 320.0), vec2(960.0, 480.0)] {
        window.size = size;
        window.frame(Vec::new());
        window.frame(Vec::new());
    }
    assert!(!window.shows("Categories:") && window.shows("Drive"));
    window.key(Modifiers::NONE, Key::V);
    assert!(window.shows("Categories:") && !window.shows("Drive"));
}

/// The bar with the open windows of plugins.
impl Window {
    /// Reports like the control thread that the window of a plugin was opened or closed.
    fn editor_is(&mut self, strip: StripId, editor: EditorState) {
        let plugin = &self.app.view.loaded_plugins[&strip];
        let descriptor = plugin.descriptor.clone();
        self.tell(AudioEvent::PluginLoaded {
            strip,
            descriptor,
            params: Vec::new(),
            editor,
            latency: Some(0),
        });
        self.frame(Vec::new());
    }

    /// The entries from left to right: the name of the track or bus, and where the cross is.
    fn open_plugins(&self) -> Vec<(String, Pos2)> {
        let Some(title) = self.places("Open plugins").first().copied() else {
            return Vec::new();
        };
        let mut entries: Vec<(String, Pos2)> = Vec::new();
        let on_line = |y: f32| (y - title.y).abs() < 14.0;
        let crosses = self
            .texts
            .iter()
            .filter(|(text, rect)| text == crate::widgets::icon::CLOSE && on_line(rect.center().y));
        for (_, cross) in crosses {
            let owners = self.texts.iter().filter(|(text, rect)| {
                (text.starts_with("Track ") || text.starts_with("Bus "))
                    && on_line(rect.center().y)
                    && rect.center().y > title.y
                    && rect.left() < cross.left()
            });
            let nearest = owners.max_by(|(_, a), (_, b)| a.left().total_cmp(&b.left()));
            entries.push((nearest.expect("an owner").0.clone(), cross.center()));
        }
        entries.sort_by(|(_, a), (_, b)| a.x.total_cmp(&b.x));
        entries
    }

    fn owners(&self) -> Vec<String> {
        let entries = self.open_plugins().into_iter();
        entries.map(|(owner, _)| owner).collect()
    }
}

const FIRST: StripId = StripId::Track(1);

/// Two plugins of the same kind, on the first two tracks.
fn with_two_plugins() -> Window {
    let mut window = Window::with_plugin(EditorState::Closed);
    window.load_plugin(FIRST, Vec::new(), EditorState::Closed);
    window.sent_commands();
    window
}

fn open(strip: StripId) -> AudioCommand {
    AudioCommand::OpenPluginEditor { strip }
}

fn is_about_windows(command: &AudioCommand) -> bool {
    matches!(
        command,
        AudioCommand::OpenPluginEditor { .. } | AudioCommand::ClosePluginEditor { .. }
    )
}

#[test]
fn several_windows_of_plugins_stay_open() {
    let mut window = with_two_plugins();
    assert!(window.open_plugins().is_empty() && !window.shows("Open plugins"));
    // The browser has the name as well, so by its place.
    let second = window.chip() + vec2(0.0, 54.0);
    let first = window.chip();
    let windows = |window: &mut Window| -> Vec<AudioCommand> {
        let sent = window.carry_out().into_iter();
        sent.filter(is_about_windows).collect()
    };
    window.click_at(first);
    assert_eq!(windows(&mut window), [open(FIRST)]);
    // Only once it is there.
    assert!(window.open_plugins().is_empty());
    window.editor_is(FIRST, EditorState::Open);
    assert_eq!(window.owners(), ["Track 1"]);

    // The other one is opened in addition: nothing closes the first one.
    window.click_at(second);
    assert_eq!(windows(&mut window), [OPEN]);
    window.editor_is(TRACK, EditorState::Open);
    assert_eq!(window.owners(), ["Track 1", "Track 2"]);

    // One that is open is asked to come to the front, and has a single entry.
    window.click_at(first);
    assert_eq!(windows(&mut window), [open(FIRST)]);
    window.editor_is(FIRST, EditorState::Open);
    assert_eq!(window.owners(), ["Track 1", "Track 2"]);
    // So does its entry, wherever it is clicked.
    let (_, cross) = window.open_plugins()[1].clone();
    window.click_at(cross + vec2(-40.0, 12.0));
    assert_eq!(windows(&mut window), [OPEN]);
}

#[test]
fn the_cross_closes_one_window_and_nothing_else() {
    let mut window = with_two_plugins();
    window.editor_is(FIRST, EditorState::Open);
    window.editor_is(TRACK, EditorState::Open);
    let (_, cross) = window.open_plugins()[0].clone();
    window.click_at(cross);
    // At once, and the plugin is still there.
    assert_eq!(window.owners(), ["Track 2"]);
    let close = AudioCommand::ClosePluginEditor { strip: FIRST };
    assert_eq!(window.sent_commands(), [close]);
    assert_eq!(window.app.view.loaded_plugins.len(), 2);
    assert!(window.arrangement.tracks[0].plugin.is_some() && !window.app.view.can_undo);
    // The user has closed the other one by its own button.
    window.editor_is(TRACK, EditorState::Closed);
    assert!(!window.shows("Open plugins"));
}

#[test]
fn plugins_that_are_gone_are_not_open() {
    let mut window = with_two_plugins();
    window.tell(AudioEvent::PluginUnloaded { strip: FIRST });
    window.arrangement.add_bus(1, "Bus 1").unwrap();
    let bus = StripId::Bus(1);
    window.load_plugin(bus, Vec::new(), EditorState::Open);
    window.editor_is(TRACK, EditorState::Open);
    // Buses come after the tracks.
    assert_eq!(window.owners(), ["Track 2", "Bus 1"]);
    window.tell(AudioEvent::PluginUnloaded { strip: TRACK });
    assert_eq!(window.owners(), ["Bus 1"]);
    // As soon as the user removes the bus.
    window.app.send(vec![AudioCommand::RemoveBus { bus_id: 1 }]);
    window.frame(Vec::new());
    assert!(!window.shows("Open plugins"));

    // Another project has none.
    let mut window = with_two_plugins();
    window.editor_is(FIRST, EditorState::Open);
    window.editor_is(TRACK, EditorState::Open);
    window.tell(AudioEvent::ProjectOpened {
        warnings: Vec::new(),
    });
    assert!(!window.shows("Open plugins"));
}

/// The button in the panel does the same as the chip, and closes nothing.
#[test]
fn the_editor_button_brings_an_open_window_to_the_front() {
    let mut window = Window::with_plugin(EditorState::Open);
    window.key(Modifiers::NONE, Key::V);
    window.sent_commands();
    window.click("Editor");
    let sent = window.sent_commands();
    assert_eq!(sent.iter().filter(|c| is_about_windows(c)).count(), 1);
    assert!(sent.contains(&OPEN));
}

/// With many of them, there are more lines, but never so many that they fill the window.
#[test]
fn many_open_plugins_need_more_lines() {
    let mut window = Window::new();
    window.open_device();
    for id in 5..=40 {
        window.arrangement.add_track(id);
    }
    window.report();
    let transport = SIZE.y - transport::HEIGHT;
    let top = |window: &Window| window.find("Open plugins").y;
    window.load_plugin(FIRST, Vec::new(), EditorState::Open);
    let single = top(&window);
    assert!(single > transport - 45.0 && single < transport);
    for id in 2..=40 {
        window.load_plugin(StripId::Track(id), Vec::new(), EditorState::Open);
    }
    window.frame(Vec::new());
    let many = top(&window);
    assert!(
        many < single - 50.0 && many > transport - 140.0,
        "{single} {many}"
    );
}

/// A question is in this window, which editors could cover.
#[test]
fn windows_of_plugins_make_way_for_a_question() {
    let mut window = Window::with_plugin(EditorState::Open);
    window.app.view.settings.recent_projects.clear();
    window.app.send(vec![AudioCommand::SetMasterGain(0.5)]);
    window.sent_commands();
    window.key(CTRL, Key::N);
    window.frame(Vec::new());
    assert!(window.shows("Save changes?"));
    let in_front = AudioCommand::KeepEditorsInFront;
    assert_eq!(window.sent_commands(), [in_front(false)]);
    window.click("Cancel");
    assert_eq!(window.sent_commands(), [in_front(true)]);

    // Without any, there is nothing to do.
    window.editor_is(TRACK, EditorState::Closed);
    window.key(CTRL, Key::N);
    window.frame(Vec::new());
    assert!(window.shows("Save changes?") && window.sent_commands().is_empty());
}
