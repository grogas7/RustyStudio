//! The chips with plugins, and the panel with their parameters.

use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::message::{ParamSnapshot, PluginName};

use super::*;

const TRACK: StripId = StripId::Track(2);
const OPEN: AudioCommand = AudioCommand::OpenPluginEditor {
    place: PluginPlace {
        strip: TRACK,
        slot: 0,
    },
};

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
                place: TRACK.into(),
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
    let select = AudioCommand::SelectPlugin {
        place: TRACK.into(),
    };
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
        [AudioCommand::RemoveEffect {
            place: StripId::Track(2).into()
        }]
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
    let select = AudioCommand::SelectPlugin { place: bus.into() };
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
    let open = AudioCommand::OpenPluginEditor { place: bus.into() };
    assert_eq!(window.carry_out(), [open]);
    assert_eq!(window.app.selected_strip(), Some(TRACK));
    let unload = egui::pos2(editors[0].x + 34.0, editors[0].y);
    window.click_at(unload);
    assert_eq!(
        window.carry_out(),
        [AudioCommand::RemoveEffect {
            place: StripId::Track(2).into()
        }]
    );
    window
        .events
        .send(AudioEvent::PluginUnloaded {
            place: TRACK.into(),
        })
        .unwrap();
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.shows("1 loaded") && !window.shows("Drive"));
}

#[test]
fn latencies_are_shown_for_plugins_tracks_and_everything() {
    let mut window = Window::with_plugin(EditorState::Closed);
    window.key(Modifiers::NONE, Key::V);
    let telemetry = Telemetry {
        sample_rate: 48_000,
        latency_ms: 20.0,
        ..Telemetry::default()
    };
    window.telemetry.write(telemetry);
    window.loaded(EditorState::Closed, Some(480));
    assert!(window.shows("Plugin delay: 480 samples (10.0 ms)"));
    assert!(window.shows("Whole track: 480 samples (10.0 ms)"));
    // The audio thread has not got to know about it yet.
    assert!(window.shows("WASAPI   48000 Hz   20.00 ms"));
    assert!(!window.shows_part("All wait"));

    // A second one on the same track, and something slower elsewhere.
    let second = PluginPlace::new(TRACK, 1);
    let descriptor = window.scan().remove(0);
    window
        .arrangement
        .add_effect(TRACK, descriptor.clone())
        .unwrap();
    window.report();
    window
        .events
        .send(AudioEvent::PluginLoaded {
            place: second,
            descriptor,
            params: Vec::new(),
            editor: EditorState::Closed,
            latency: Some(240),
        })
        .unwrap();
    let late = Telemetry {
        plugin_latency: 1_200,
        longest_latency: 1_200,
        ..telemetry
    };
    window.telemetry.write(late);
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.shows("Plugin delay: 240 samples (5.0 ms)"));
    assert_eq!(window.places("Whole track: 720 samples (15.0 ms)").len(), 2);
    assert!(window.shows("WASAPI   48000 Hz   45.00 ms") && window.shows("All wait 25.0 ms"));
    window.click("WASAPI   48000 Hz   45.00 ms");
    assert!(window.shows("20.0 ms device + 25.0 ms plugins = 45.0 ms"));
    assert!(!window.shows_part("heard too late"));

    // More than can be made up for.
    window.telemetry.write(Telemetry {
        plugin_latency: 12_000,
        longest_latency: 24_000,
        ..telemetry
    });
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.shows("20.0 ms device + 250.0 ms plugins = 270.0 ms"));
    assert!(window.shows_part("take 500 ms") && window.shows_part("heard too late"));
    window.loaded(EditorState::Closed, None);
    assert!(window.shows("Plugin delay: unknown"));
}

#[test]
fn the_latency_of_a_plugin_can_be_refreshed() {
    let mut window = Window::with_plugin(EditorState::Closed);
    window.key(Modifiers::NONE, Key::V);
    window.loaded(EditorState::Closed, Some(480));
    window.sent_commands();
    window.click(crate::widgets::icon::RELOAD);
    let place = TRACK.into();
    assert_eq!(
        window.sent_commands(),
        [AudioCommand::RefreshLatency { place }]
    );
    // That is the answer.
    window.loaded(EditorState::Closed, Some(96));
    assert!(window.shows("Plugin delay: 96 samples (2.0 ms)"));
}

#[test]
fn parameters_can_be_changed_and_automated() {
    let mut window = Window::with_plugin(EditorState::Closed);
    window.click("Track 2");
    window.key(Modifiers::NONE, Key::V);
    window.sent_commands();
    let end = window.slider_end("Tone");
    window.click_at(end);
    // This kind of slider is moved by pressing the button already.
    let target = AutomationTarget::param(TRACK, 2);
    let commands = dragged(target, window.carry_out());
    let Some(AudioCommand::SetPluginParam {
        place: PluginPlace {
            strip: TRACK,
            slot: 0,
        },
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
        place: TRACK.into(),
        param_id: 2,
        value,
    };
    assert_eq!(window.carry_out().last(), Some(&set(0.5)));

    // What the audio thread reports is shown, such as automation or changes in the own window.
    window.telemetry.write(Telemetry {
        sample_rate: 48_000,
        plugin_place: Some(TRACK.into()),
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
    fn editor_is(&mut self, place: impl Into<PluginPlace>, editor: EditorState) {
        let place = place.into();
        let plugin = &self.app.view.loaded_plugins[&place];
        let descriptor = plugin.descriptor.clone();
        self.tell(AudioEvent::PluginLoaded {
            place,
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
    AudioCommand::OpenPluginEditor {
        place: strip.into(),
    }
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
    let close = AudioCommand::ClosePluginEditor {
        place: FIRST.into(),
    };
    assert_eq!(window.sent_commands(), [close]);
    assert_eq!(window.app.view.loaded_plugins.len(), 2);
    assert!(window.arrangement.tracks[0].effects.len() == 1 && !window.app.view.can_undo);
    // The user has closed the other one by its own button.
    window.editor_is(TRACK, EditorState::Closed);
    assert!(!window.shows("Open plugins"));
}

#[test]
fn plugins_that_are_gone_are_not_open() {
    let mut window = with_two_plugins();
    window.tell(AudioEvent::PluginUnloaded {
        place: FIRST.into(),
    });
    window.arrangement.add_bus(1, "Bus 1").unwrap();
    let bus = StripId::Bus(1);
    window.load_plugin(bus, Vec::new(), EditorState::Open);
    window.editor_is(TRACK, EditorState::Open);
    // Buses come after the tracks.
    assert_eq!(window.owners(), ["Track 2", "Bus 1"]);
    window.tell(AudioEvent::PluginUnloaded {
        place: TRACK.into(),
    });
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

/// Chains of effects.
impl Window {
    /// Adds an effect to those of a track or bus, and reports it like the control thread.
    fn add_effect(&mut self, strip: StripId, name: &str) -> PluginPlace {
        let mut descriptor = self.scan().remove(0);
        descriptor.name = name.into();
        descriptor.id = name.into();
        let place = self.arrangement.add_effect(strip, descriptor.clone());
        let place = place.unwrap();
        self.report();
        self.tell(AudioEvent::PluginLoaded {
            place,
            descriptor,
            params: vec![param(1, "Drive")],
            editor: EditorState::Closed,
            latency: Some(0),
        });
        self.frame(Vec::new());
        place
    }

    /// The names of the effects of a track or bus in the window.
    fn effects(&self, strip: StripId) -> String {
        let effects = self.app.view.arrangement.effects(strip).iter();
        effects.map(|effect| &*effect.plugin.name).collect()
    }

    /// Chooses an entry of the menu of a right click.
    fn choose_for(&mut self, chip: Pos2, entry: &str) -> Vec<AudioCommand> {
        self.click_with(PointerButton::Secondary, chip);
        self.click(entry);
        let sent = self.carry_out().into_iter();
        sent.filter(|command| !matches!(command, AudioCommand::SelectPlugin { .. }))
            .collect()
    }
}

impl Window {
    /// The crosses on the chips from `left` to `right`, from the top to the bottom.
    fn crosses(&self, left: f32, right: f32) -> Vec<Pos2> {
        let mut crosses = self.places(crate::widgets::icon::CLOSE);
        // Not those in the bar with the open plugins, nor those of tabs and panels.
        crosses.retain(|cross| (left..right).contains(&cross.x) && cross.y > 200.0);
        let bar = self
            .places("Open plugins")
            .first()
            .map_or(SIZE.y, |bar| bar.y);
        crosses.retain(|cross| (cross.y - bar).abs() > 20.0);
        crosses
    }

    /// Those in the timeline.
    fn crosses_of_tracks(&self) -> Vec<Pos2> {
        let right = SIZE.x - browser::WIDTH;
        self.crosses(right - crate::track_controls::WIDTH - 12.0, right)
    }

    /// Clicks like a hand: the pointer rests for a while, and the button stays down for some frames.
    fn click_slowly(&mut self, pos: Pos2) {
        self.frame(vec![Event::PointerMoved(pos - vec2(9.0, 4.0))]);
        self.frame(vec![Event::PointerMoved(pos)]);
        for _ in 0..50 {
            self.frame(Vec::new());
        }
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
            for _ in 0..5 {
                self.frame(Vec::new());
            }
        }
        self.time += 1.0;
    }
}

#[test]
fn another_plugin_joins_the_first_one() {
    let mut window = Window::new();
    window.open_device();
    let first = window.add_effect(TRACK, "Aa");
    window.click("Track 2");
    window.sent_commands();
    // From the browser, for the selected track.
    let plugin = window.scan().remove(0);
    window.double_click("AmpliTube 5");
    let add = AudioCommand::AddEffect {
        strip: TRACK,
        plugin,
    };
    assert!(window.carry_out().contains(&add));
    let second = window.add_effect(TRACK, "Bb");
    assert_eq!((first.slot, second.slot), (0, 1));
    // Both chips are there, in their order, right above the instrument.
    let (a, b) = (window.find("Aa"), window.find("Bb"));
    assert!((b.y - a.y - 15.0).abs() < 1.0 && (a.x - b.x).abs() < 2.0);
    assert_eq!(window.effects(TRACK), "AaBb");
    // The new one is what the panel shows.
    let select = AudioCommand::SelectPlugin { place: second };
    assert_eq!(window.sent_commands(), [select]);

    // Each opens its own window, and neither closes the other one.
    for (chip, place) in [(a, first), (b, second)] {
        window.click_at(chip);
        let sent = window.carry_out();
        assert!(
            sent.contains(&AudioCommand::OpenPluginEditor { place }),
            "{sent:?}"
        );
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, AudioCommand::ClosePluginEditor { .. }))
        );
        window.editor_is(place, EditorState::Open);
    }
    assert_eq!(window.owners(), ["Track 2", "Track 2"]);
    // Again, to bring it to the front.
    window.click_at(a);
    let open = AudioCommand::OpenPluginEditor { place: first };
    assert!(window.carry_out().contains(&open));
}

/// In the timeline and in the mixer, wherever the cross is hit, and with other windows open.
#[test]
fn the_cross_on_a_chip_only_closes_its_window() {
    for in_mixer in [false, true] {
        let mut window = Window::new();
        window.open_device();
        let names = ["Aa", "Bb", "Cc"];
        let places = names.map(|name| window.add_effect(TRACK, name));
        if in_mixer {
            window.key(Modifiers::NONE, Key::M);
            window.frame(Vec::new());
        }
        let crosses = |window: &Window| match in_mixer {
            true => window.crosses(0.0, 400.0),
            false => window.crosses_of_tracks(),
        };
        // Without a window there is nothing to close, and no cross that would do nothing.
        assert!(crosses(&window).is_empty());

        let offsets = [(0.0, 0.0), (-9.0, 0.0), (8.0, 0.0), (0.0, -6.0), (0.0, 6.0)];
        for (index, offset) in offsets.into_iter().enumerate() {
            for place in places {
                window.editor_is(place, EditorState::Open);
            }
            window.sent_commands();
            assert_eq!(
                (crosses(&window).len(), window.open_plugins().len()),
                (3, 3)
            );
            let closed = index % 3;
            let cross = crosses(&window)[closed] + egui::Vec2::from(offset);
            window.click_slowly(cross);
            // Nothing but that: the chip below it has not noticed.
            let close = AudioCommand::ClosePluginEditor {
                place: places[closed],
            };
            assert_eq!(window.sent_commands(), [close], "{in_mixer} {offset:?}");
            assert_eq!(
                (crosses(&window).len(), window.open_plugins().len()),
                (2, 2)
            );
            assert_eq!(window.effects(TRACK), "AaBbCc");
            assert_eq!(window.app.view.loaded_plugins.len(), 3);

            // The chip opens it again, also where the cross was.
            let chip = window.places(names[closed]);
            let chip = if in_mixer {
                chip[chip.len() - 1]
            } else {
                chip[0]
            };
            window.click_slowly(if index % 2 == 0 { chip } else { cross });
            let open = AudioCommand::OpenPluginEditor {
                place: places[closed],
            };
            assert!(window.sent_commands().contains(&open));
        }
    }
}

/// Everybody can see that it is a button.
#[test]
fn the_cross_lights_up_under_the_pointer() {
    let mut window = Window::new();
    window.open_device();
    let place = window.add_effect(TRACK, "Aa");
    window.editor_is(place, EditorState::Open);
    let cross = window.crosses_of_tracks()[0];
    let is_lit = |window: &Window| {
        let mut fills = window.fills.iter();
        fills.any(|(color, rect)| *color == colors().accent && rect.contains(cross))
    };
    window.frame(vec![Event::PointerMoved(cross - vec2(40.0, 0.0))]);
    window.frame(Vec::new());
    assert!(!is_lit(&window));
    window.frame(vec![Event::PointerMoved(cross)]);
    window.frame(Vec::new());
    assert!(is_lit(&window));
}

#[test]
fn the_menu_of_a_chip_changes_the_chain() {
    let mut window = Window::new();
    window.open_device();
    let [a, b, c] = ["Aa", "Bb", "Cc"].map(|name| window.add_effect(TRACK, name));
    let at = |window: &Window, name: &str| window.find(name);
    let chip = at(&window, "Cc");
    let up = AudioCommand::MoveEffect { place: c, index: 1 };
    assert_eq!(window.choose_for(chip, "Move Up"), [up]);
    assert_eq!(window.effects(TRACK), "AaCcBb");
    assert!(at(&window, "Cc").y < at(&window, "Bb").y);
    let chip = at(&window, "Aa");
    let down = AudioCommand::MoveEffect { place: a, index: 1 };
    assert_eq!(window.choose_for(chip, "Move Down"), [down]);
    assert_eq!(window.effects(TRACK), "CcAaBb");
    // There is nothing above the first one, or below the last one.
    let chip = at(&window, "Cc");
    assert!(window.choose_for(chip, "Move Up").is_empty());
    window.key(Modifiers::NONE, Key::Escape);
    let chip = at(&window, "Bb");
    assert!(window.choose_for(chip, "Move Down").is_empty());
    window.key(Modifiers::NONE, Key::Escape);

    let bypass = |bypass| AudioCommand::BypassEffect { place: b, bypass };
    assert_eq!(window.choose_for(chip, "Bypass"), [bypass(true)]);
    assert!(window.arrangement.effect(b).unwrap().bypass);
    assert_eq!(window.choose_for(chip, "Turn Bypass Off"), [bypass(false)]);
    let chip = at(&window, "Aa");
    let unload = AudioCommand::RemoveEffect { place: a };
    assert_eq!(window.choose_for(chip, "Unload Plugin"), [unload]);
    // At once, and the others stay.
    assert_eq!(window.effects(TRACK), "CcBb");
    assert!(!window.shows("Aa") && window.shows("Bb"));
    // One step after the other.
    for chain in ["CcAaBb", "CcAaBb", "CcAaBb", "AaCcBb", "AaBbCc"] {
        window.key(CTRL, Key::Z);
        window.carry_out();
        assert_eq!(window.effects(TRACK), chain);
    }
    assert!(!window.app.view.can_undo && window.app.view.can_redo);
}

/// The button next to the instrument, and the bus, which has no instrument.
#[test]
fn effects_can_be_added_until_there_is_no_room() {
    let mut window = Window::new();
    window.open_device();
    window.scan();
    let add_button = |window: &Window| {
        let mut places = window.places("+").into_iter();
        let controls = SIZE.x - browser::WIDTH - crate::track_controls::WIDTH - 20.0;
        places.rfind(|place| place.x > controls && place.x < SIZE.x - browser::WIDTH)
    };
    // Without any, there is the chip that says so.
    assert_eq!(add_button(&window), None);
    window.add_effect(TRACK, "Aa");
    let button = add_button(&window).expect("a button");
    window.click_at(button);
    window.sent_commands();
    // The browser has it as well.
    let entry = |window: &Window| {
        let mut places = window.places("Consolidated").into_iter();
        places.find(|place| place.x < SIZE.x - browser::WIDTH)
    };
    let consolidated = entry(&window).expect("an entry in the menu");
    window.click_at(consolidated);
    let sent = window.sent_commands();
    let is_added = |command: &AudioCommand| {
        matches!(command, AudioCommand::AddEffect { strip, plugin }
            if *strip == TRACK && plugin.name == "Consolidated")
    };
    assert!(sent.iter().any(is_added), "{sent:?}");
    for _ in 0..7 {
        window.add_effect(TRACK, "Bb");
    }
    window.sent_commands();
    window.click_at(add_button(&window).expect("a button"));
    assert!(entry(&window).is_none() && window.sent_commands().is_empty());
}

/// A track is as high as its effects need, unless the user has chosen another height. Then the last chip has
/// the rest.
#[test]
fn all_effects_of_a_track_can_be_seen() {
    let mut window = Window::new();
    window.open_device();
    let track_3 = window.find("Track 3").y;
    for name in ["E1", "E2"] {
        window.add_effect(TRACK, name);
    }
    assert_eq!(window.find("Track 3").y, track_3);
    let mut places = Vec::new();
    for name in ["E3", "E4", "E5", "E6", "E7", "E8"] {
        places.push(window.add_effect(TRACK, name));
    }
    let row = window.find("Track 3").y - track_3;
    assert_eq!(row, 9.0 * 15.0 + 6.0 - 52.0);
    let chips = [1, 2, 3, 4, 5, 6, 7, 8].map(|n| window.find(&format!("E{n}")).y);
    assert!(chips.is_sorted() && (chips[7] - chips[0] - 105.0).abs() < 1.0);

    window.arrangement.tracks[1].set_height(Some(52.0));
    window.report();
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.shows("E1") && !window.shows("E2"));
    window.click("+7 more");
    window.click("8. E8");
    window.click("Unload Plugin");
    let place = places[5];
    assert!(
        window
            .carry_out()
            .contains(&AudioCommand::RemoveEffect { place })
    );
    assert!(window.shows("+6 more"));
}

#[test]
fn parameters_say_which_effect_they_belong_to() {
    let mut window = Window::new();
    window.open_device();
    let first = window.add_effect(TRACK, "Aa");
    let target = AutomationTarget::param(first, 1);
    window.app.timeline.automation.open(target);
    window.frame(Vec::new());
    let shows =
        |window: &Window, name: &str| window.texts.iter().any(|(text, _)| text.starts_with(name));
    assert!(shows(&window, "Drive") && !shows(&window, "Drive ("));
    let second = window.add_effect(TRACK, "Aa");
    assert!(shows(&window, "Drive (1. Aa)"));
    window
        .app
        .timeline
        .automation
        .open(AutomationTarget::param(second, 1));
    window.frame(Vec::new());
    assert!(shows(&window, "Drive (2. Aa)"));
}
