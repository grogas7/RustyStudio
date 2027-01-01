//! Tests of the whole window, which use the same input as a real one.

use std::path::Path;

use egui::{
    Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, ViewportEvent, vec2,
};
use rustystudio_core::arrangement::{Clip, TimeSelection};
use rustystudio_core::edit::EditCommand;
use rustystudio_core::message::{CommandReceiver, EventSender, TelemetryWriter};
use rustystudio_core::plugin::{PluginError, PluginFormat};
use rustystudio_core::undo::UndoStack;

use super::tests::app;
use super::*;
use crate::theme::{ColorScheme, text_on};
use crate::timeline::Zoom;

const SIZE: egui::Vec2 = vec2(1440.0, 800.0);
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};

/// The application without an actual window. [`carry_out`](Self::carry_out) stands in for the
/// control thread.
struct Window {
    ctx: Context,
    app: RustyStudioApp,
    commands: CommandReceiver,
    events: EventSender,
    telemetry: TelemetryWriter,
    history: UndoStack,
    arrangement: Arrangement,
    next_bus_id: u64,
    size: egui::Vec2,
    time: f64,
    /// The texts of the last frame, with their places.
    texts: Vec<(String, Rect)>,
    /// The colours of the same texts.
    text_colors: Vec<Color32>,
    /// The filled rectangles of the last frame.
    fills: Vec<(Color32, Rect)>,
    /// The same for polygons, as far as they are visible.
    polygons: Vec<(Color32, Rect)>,
    /// Those that have an outline.
    strokes: Vec<(Color32, Rect)>,
    /// The colours and centres of its circles.
    circles: Vec<(Color32, Pos2)>,
    /// The last dialog that the window has asked for.
    dialog: Option<Dialog>,
    closing: bool,
    title: String,
    /// Whether the user closes the window in the next frame.
    close: bool,
}

impl Window {
    /// Four tracks, with clips of 8 beats: 1 at beat 4 on the first and 2 at beat 20 on the
    /// second one.
    fn new() -> Self {
        let (app, commands, events, telemetry) = app();
        let mut arrangement = Arrangement::default();
        for id in 1..=4 {
            arrangement.add_track(id);
        }
        let mut window = Self {
            ctx: Context::default(),
            app,
            commands,
            events,
            telemetry,
            history: UndoStack::default(),
            arrangement,
            next_bus_id: 1,
            size: SIZE,
            time: 0.0,
            texts: Vec::new(),
            text_colors: Vec::new(),
            fills: Vec::new(),
            polygons: Vec::new(),
            strokes: Vec::new(),
            circles: Vec::new(),
            dialog: None,
            closing: false,
            title: String::new(),
            close: false,
        };
        window.app.set_up(&window.ctx);
        for (id, track_id, start_beat) in [(1, 1, 4.0), (2, 2, 20.0)] {
            window.arrangement.clips.push(Clip {
                id,
                track_id,
                start_beat,
                length_beats: 8.0,
                source_path: format!("clip{id}.wav").into(),
                source_id: id,
                source_samples: 8 * 24_000,
                offset_samples: 0,
                sample_rate: 48_000,
                peak: std::sync::Arc::new(vec![(-0.5, 0.5); 750]),
                missing: false,
            });
        }
        window.report();
        window.playing(false);
        window.frame(Vec::new());
        window.app.timeline.editor.clear_selection();
        window.frame(Vec::new());
        // Selects the first track.
        assert_eq!(window.commands.try_iter().count(), 1);
        window
    }

    fn playing(&mut self, playing: bool) {
        self.telemetry.write(Telemetry {
            sample_rate: 48_000,
            playing,
            ..Telemetry::default()
        });
    }

    fn report(&mut self) {
        let changed = AudioEvent::ArrangementChanged(self.arrangement.clone());
        self.events.send(changed).unwrap();
        self.events
            .send(AudioEvent::HistoryChanged {
                can_undo: self.history.can_undo(),
                can_redo: self.history.can_redo(),
            })
            .unwrap();
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        if std::mem::take(&mut self.close) {
            let viewport = input.viewports.entry(input.viewport_id).or_default();
            viewport.events.push(ViewportEvent::Close);
        }
        let (app, dialog) = (&mut self.app, &mut self.dialog);
        let mut output = self
            .ctx
            .run_ui(input, |ui| *dialog = app.show(ui).or(*dialog));
        output.textures_delta.clear();
        for command in output
            .viewport_output
            .values()
            .flat_map(|viewport| &viewport.commands)
        {
            match command {
                ViewportCommand::Close => self.closing = true,
                ViewportCommand::Title(title) => self.title.clone_from(title),
                _ => {}
            }
        }
        self.texts.clear();
        self.text_colors.clear();
        self.fills.clear();
        self.polygons.clear();
        self.strokes.clear();
        self.circles.clear();
        for shape in output.shapes {
            match &shape.shape {
                Shape::Text(text) => {
                    let rect = text.visual_bounding_rect().intersect(shape.clip_rect);
                    if rect.is_positive() {
                        self.texts.push((text.galley.text().to_owned(), rect));
                        let sections = &text.galley.job.sections;
                        let own = sections.first().map(|section| section.format.color);
                        let own = own.filter(|color| *color != Color32::PLACEHOLDER);
                        let color = text.override_text_color.or(own);
                        self.text_colors.push(color.unwrap_or(text.fallback_color));
                    }
                }
                Shape::Rect(rect) => {
                    let visible = rect.rect.intersect(shape.clip_rect);
                    self.fills.push((rect.fill, visible));
                    if rect.stroke.width > 0.0 {
                        self.strokes.push((rect.stroke.color, visible));
                    }
                }
                Shape::Path(path) => {
                    let visible = path.visual_bounding_rect().intersect(shape.clip_rect);
                    self.polygons.push((path.fill, visible));
                }
                Shape::Circle(circle) => self.circles.push((circle.fill, circle.center)),
                _ => {}
            }
        }
    }

    /// Where a text is, from the top to the bottom. An icon in front of it does not matter.
    fn places(&self, text: &str) -> Vec<Pos2> {
        let is_it = |shown: &str| {
            let after_icon = shown.split_once("  ").map(|(_, name)| name);
            shown == text || after_icon == Some(text)
        };
        let found = self.texts.iter().filter(|(shown, _)| is_it(shown));
        let mut places: Vec<Pos2> = found.map(|(_, rect)| rect.center()).collect();
        places.sort_by(|a, b| a.y.total_cmp(&b.y));
        places
    }

    fn shows(&self, text: &str) -> bool {
        !self.places(text).is_empty()
    }

    /// The first place of a text.
    #[track_caller]
    fn find(&self, text: &str) -> Pos2 {
        *self.places(text).first().unwrap_or_else(|| {
            let all: Vec<&str> = self.texts.iter().map(|(text, _)| &**text).collect();
            panic!("{text} is not among {all:?}")
        })
    }

    fn click_at(&mut self, pos: Pos2) {
        self.click_with(PointerButton::Primary, pos);
    }

    fn click_with(&mut self, button: PointerButton, pos: Pos2) {
        self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        // New menus and windows are measured before they are shown.
        self.frame(Vec::new());
        self.frame(Vec::new());
        self.time += 1.0;
    }

    #[track_caller]
    fn click(&mut self, text: &str) {
        let pos = self.find(text);
        self.click_at(pos);
    }

    #[track_caller]
    fn double_click(&mut self, text: &str) {
        let pos = self.find(text);
        self.double_click_at(pos);
    }

    fn double_click_at(&mut self, pos: Pos2) {
        self.click_at(pos);
        self.time -= 1.0;
        self.click_at(pos);
    }

    /// Opens a menu and chooses an entry.
    #[track_caller]
    fn menu(&mut self, menu: &str, entry: &str) {
        self.click(menu);
        self.click(entry);
    }

    fn key(&mut self, modifiers: Modifiers, key: Key) {
        for pressed in [true, false] {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
        self.frame(Vec::new());
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.into())]);
        self.frame(Vec::new());
    }

    /// The filled parts of the gain sliders in the timeline: that of the master, and those of the
    /// tracks from the top.
    fn arrows(&self) -> Vec<Rect> {
        let polygons = self.polygons.iter();
        let arrows = polygons.filter(|(color, _)| *color == crate::track_controls::arrow_fill());
        arrows.map(|(_, rect)| *rect).collect()
    }

    /// Presses the button at a place, moves the pointer and releases it.
    fn drag(&mut self, from: Pos2, by: egui::Vec2) {
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![button(from, true)]);
        for step in 1..=4 {
            let pos = from + by * (step as f32 / 4.0);
            self.frame(vec![Event::PointerMoved(pos)]);
        }
        self.frame(vec![button(from + by, false)]);
        self.frame(Vec::new());
        self.time += 1.0;
    }

    /// Carries out all commands like the control thread, and returns them.
    fn carry_out(&mut self) -> Vec<AudioCommand> {
        let commands: Vec<AudioCommand> = self.commands.try_iter().collect();
        for command in &commands {
            let arrangement = &mut self.arrangement;
            let result = match command {
                AudioCommand::AddBus { name } => {
                    self.next_bus_id += 1;
                    arrangement.add_bus(self.next_bus_id - 1, name)
                }
                AudioCommand::AddSend { track_id, bus_id } => {
                    arrangement.add_send(*track_id, *bus_id)
                }
                _ => Ok(()),
            };
            if let Err(error) = result {
                let error = AudioEvent::Error(error.to_string());
                self.events.send(error).unwrap();
            }
            match command {
                AudioCommand::Edit(command) => self.history.push(command, arrangement).unwrap(),
                AudioCommand::Undo => {
                    self.history.undo(arrangement).unwrap();
                }
                AudioCommand::Redo => {
                    self.history.redo(arrangement).unwrap();
                }
                AudioCommand::AddTrack => {
                    let id = arrangement.tracks.last().map_or(1, |track| track.id + 1);
                    let insert = EditCommand::InsertTrack {
                        index: arrangement.tracks.len(),
                        track: Box::new(arrangement.new_track(id)),
                        clips: Vec::new(),
                        automation: Vec::new(),
                    };
                    self.history.push(&insert, arrangement).unwrap();
                }
                AudioCommand::SetMasterGain(gain) => arrangement.master.set_gain(*gain),
                AudioCommand::SetLimiter(on) => arrangement.master.limiter = *on,
                AudioCommand::SetTrackGain { track_id, gain } => {
                    arrangement.track_mut(*track_id).unwrap().set_gain(*gain);
                }
                AudioCommand::SetTrackPan { track_id, pan } => {
                    arrangement.track_mut(*track_id).unwrap().set_pan(*pan);
                }
                AudioCommand::SetTrackMute { track_id, mute } => {
                    arrangement.track_mut(*track_id).unwrap().mute = *mute;
                }
                AudioCommand::SetTrackSolo { track_id, solo } => {
                    arrangement.track_mut(*track_id).unwrap().solo = *solo;
                }
                AudioCommand::SetTrackArmed { track_id, armed } => {
                    arrangement.track_mut(*track_id).unwrap().set_armed(*armed);
                }
                AudioCommand::SetTrackInputSource { track_id, source } => {
                    let track = arrangement.track_mut(*track_id).unwrap();
                    track.set_input_source(*source);
                }
                AudioCommand::SetTrackMonitor { track_id, monitor } => {
                    arrangement.track_mut(*track_id).unwrap().monitor = *monitor;
                }
                AudioCommand::SetTrackHeight { track_id, height } => {
                    arrangement
                        .track_mut(*track_id)
                        .unwrap()
                        .set_height(*height);
                }
                AudioCommand::SetTrackInstrument {
                    track_id,
                    instrument,
                } => {
                    arrangement.set_instrument(*track_id, *instrument);
                }
                AudioCommand::SetInstrumentParam {
                    track_id,
                    param_id,
                    value,
                } => {
                    let track = arrangement.track_mut(*track_id).unwrap();
                    assert!(track.set_instrument_param(*param_id, *value));
                }
                AudioCommand::RemoveEffect { place } => {
                    arrangement.remove_effect(*place).unwrap();
                }
                AudioCommand::BypassEffect { place, bypass } => {
                    assert!(arrangement.set_bypass(*place, *bypass));
                }
                AudioCommand::MoveEffect { place, index } => {
                    assert!(arrangement.move_effect(*place, *index));
                }
                AudioCommand::RemoveBus { bus_id } => {
                    arrangement.remove_bus(*bus_id).unwrap();
                }
                AudioCommand::RenameBus { bus_id, name } => {
                    arrangement.bus_mut(*bus_id).unwrap().set_name(name);
                }
                AudioCommand::SetBusGain { bus_id, gain_db } => {
                    arrangement.bus_mut(*bus_id).unwrap().set_gain_db(*gain_db);
                }
                AudioCommand::SetBusPan { bus_id, pan } => {
                    arrangement.bus_mut(*bus_id).unwrap().set_pan(*pan);
                }
                AudioCommand::SetBusMute { bus_id, mute } => {
                    arrangement.bus_mut(*bus_id).unwrap().mute = *mute;
                }
                AudioCommand::SetBusSolo { bus_id, solo } => {
                    arrangement.bus_mut(*bus_id).unwrap().solo = *solo;
                }
                AudioCommand::SetSend {
                    track_id,
                    bus_id,
                    level_db,
                    enabled,
                } => arrangement.set_send(*track_id, *bus_id, *level_db, *enabled),
                AudioCommand::RemoveSend { track_id, bus_id } => {
                    arrangement.remove_send(*track_id, *bus_id).unwrap();
                }
                _ => {}
            }
        }
        self.report();
        self.frame(Vec::new());
        self.frame(Vec::new());
        commands
    }

    /// The commands since the last call, without carrying them out.
    fn sent_commands(&mut self) -> Vec<AudioCommand> {
        self.commands.try_iter().collect()
    }

    fn open_device(&mut self) {
        self.events
            .send(AudioEvent::DeviceOpened {
                backend: BackendKind::Wasapi,
                info: DeviceInfo {
                    name: "test".into(),
                    sample_rate: 48_000,
                    channels: 2,
                    buffer_size: 480,
                    backend_name: "test".into(),
                    ..DeviceInfo::default()
                },
                output: None,
            })
            .unwrap();
        self.frame(Vec::new());
    }

    /// Puts the first plugin of [`scan`](Self::scan) on a track or bus.
    fn load_plugin(&mut self, strip: StripId, params: Vec<ParamInfo>, editor: EditorState) {
        let descriptor = self.scan().remove(0);
        if self.arrangement.plugin_at(strip.into()).is_none() {
            let added = self.arrangement.add_effect(strip, descriptor.clone());
            assert_eq!(added, Ok(strip.into()));
        }
        self.report();
        self.events
            .send(AudioEvent::PluginLoaded {
                place: strip.into(),
                descriptor,
                params,
                editor,
                latency: Some(7),
            })
            .unwrap();
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    fn scan(&mut self) -> Vec<PluginDescriptor> {
        let plugin = |format, vendor: &str, name: &str| PluginDescriptor {
            format,
            id: name.into(),
            name: name.into(),
            vendor: vendor.into(),
            version: "1".into(),
            path: "p".into(),
            is_instrument: false,
        };
        let plugins = vec![
            plugin(PluginFormat::Vst3, "IK Multimedia", "AmpliTube 5"),
            plugin(PluginFormat::Vst3, "Native Instruments", "Guitar Rig 7"),
            plugin(PluginFormat::Clap, "Airwindows", "Consolidated"),
        ];
        self.events
            .send(AudioEvent::PluginsScanned {
                plugins: plugins.clone(),
                skipped: Vec::new(),
                missing: 0,
            })
            .unwrap();
        self.frame(Vec::new());
        plugins
    }
}

#[test]
fn starts_with_the_edit_and_everything_around_it() {
    let window = Window::new();
    for text in [
        "File",
        "View",
        "Insert new track",
        "Marker",
        "Tempo",
        "Master",
        "Track 1",
        "Categories:",
        "No File Selected",
    ] {
        assert!(window.shows(text), "{text}");
    }
    // The rows come in this order, above the tracks.
    let y = |text| window.find(text).y;
    assert!(y("Marker") < y("Tempo") && y("Tempo") < y("Master"));
    assert!(y("Master") < y("Track 1"));
}

#[test]
fn the_menus_work_and_know_what_is_possible() {
    let mut window = Window::new();
    // Nothing to undo yet.
    window.menu("Edit", "Undo");
    window.key(Modifiers::NONE, Key::Escape);
    assert!(window.carry_out().is_empty());

    window.menu("Edit", "Select All Clips");
    assert!(window.app.timeline.editor.is_selected(1));
    assert!(window.app.timeline.editor.is_selected(2));
    window.menu("Edit", "Clear Selection");
    assert!(!window.app.timeline.editor.is_selected(1));

    window.key(Modifiers::NONE, Key::T);
    assert_eq!(window.carry_out().last(), Some(&AudioCommand::AddTrack));
    assert!(window.shows("Track 5"));
    window.menu("Edit", "Undo");
    assert_eq!(window.carry_out(), [AudioCommand::Undo]);
    assert!(!window.shows("Track 5"));
    window.menu("Edit", "Redo");
    window.carry_out();
    assert!(window.shows("Track 5"));

    window.menu("Help", "About RustyStudio");
    assert!(window.shows(env!("CARGO_PKG_REPOSITORY")));
    assert!(window.shows(concat!("Version ", env!("CARGO_PKG_VERSION"))));
    assert!(window.shows("egui and eframe: the window"));
    // Keys do nothing behind it.
    window.key(Modifiers::NONE, Key::T);
    assert!(window.carry_out().is_empty());
    window.click("Close");
    assert!(!window.app.shell.about);

    window.menu("File", "Quit");
    assert!(!window.closing);
    // Because of the new track.
    window.click("Discard");
    assert!(window.closing);
}

#[test]
fn panels_open_and_close_by_menu_and_key() {
    let mut window = Window::new();
    window.key(Modifiers::NONE, Key::V);
    assert!(window.shows("0 loaded"));
    window.menu("View", "Hide Plugins");
    assert!(!window.shows("0 loaded"));
    window.click("Show or hide plugins");
    assert!(window.shows("0 loaded"));
    // Not while pasting.
    window.key(CTRL, Key::V);
    assert!(window.shows("0 loaded"));
    window.key(Modifiers::NONE, Key::V);
    assert!(!window.shows("0 loaded"));

    window.key(Modifiers::NONE, Key::B);
    assert!(!window.shows("Categories:"));
    window.menu("View", "Show Browser");
    assert!(window.shows("Categories:"));
    window.click("Show or hide Browser");
    assert!(!window.shows("Categories:"));
    window.key(Modifiers::NONE, Key::B);
    assert!(window.shows("Categories:"));

    window.menu("View", "Hide Left Panel");
    assert!(!window.shows("Insert new track"));
    window.menu("View", "Show Left Panel");
    assert!(window.shows("Insert new track"));

    window.click("Show or hide Device Settings");
    assert!(window.app.shell.device && window.shows("Audio device"));
    window.menu("View", "Hide Device Settings");
    assert!(!window.app.shell.device);
}

#[test]
fn keys_zoom_jump_and_quit() {
    let mut window = Window::new();
    let left = |window: &Window| window.find("clip1.wav").x;
    let before = left(&window);
    window.key(Modifiers::NONE, Key::Plus);
    assert_ne!(left(&window), before);
    // Everything is in view after zooming to fit.
    window.key(Modifiers::NONE, Key::F5);
    assert!(window.shows("clip1.wav") && window.shows("clip2.wav"));
    let fit = left(&window);
    let ctx = window.ctx.clone();
    window
        .app
        .perform(&ctx, Action::Zoom(Zoom::Out), &mut Vec::new());
    window.click("Zoom to fit");
    assert_eq!(left(&window), fit);
    window.carry_out();

    // Without a selection, W and End go to both ends. A beat is 24000 samples.
    let seek = |beat: u64| [AudioCommand::Seek(beat * 24_000)];
    window.key(Modifiers::NONE, Key::End);
    assert_eq!(window.carry_out(), seek(28));
    window.key(Modifiers::NONE, Key::W);
    assert_eq!(window.carry_out(), seek(0));
    window.click("clip1.wav");
    window.carry_out();
    window.key(Modifiers::NONE, Key::W);
    assert_eq!(window.carry_out(), seek(4));
    window.click("Jump to the end of selected clips");
    assert_eq!(window.carry_out(), seek(12));
    window.key(CTRL, Key::A);
    window.key(Modifiers::NONE, Key::End);
    assert_eq!(window.carry_out(), seek(28));

    window.key(CTRL, Key::Q);
    assert!(window.closing);
}

#[test]
fn other_tabs_leave_the_edit_as_it_is() {
    let mut window = Window::new();
    window.click("clip1.wav");
    window.key(Modifiers::NONE, Key::Plus);
    window.carry_out();
    let place = window.find("clip1.wav");
    window.click("Settings");
    assert!(window.shows("Colour scheme") && !window.shows("Track 1"));
    // Playback goes on, and can be paused from here.
    window.playing(true);
    window.frame(Vec::new());
    assert!(window.commands.try_iter().next().is_none());
    window.key(Modifiers::NONE, Key::Space);
    assert_eq!(window.carry_out(), [AudioCommand::Pause]);
    // Keys for the edit do nothing here.
    window.playing(false);
    for key in [Key::T, Key::B, Key::Delete, Key::S] {
        window.key(Modifiers::NONE, key);
    }
    assert!(window.carry_out().is_empty() && window.app.shell.browser);

    window.click("Projects");
    assert!(window.shows("Recent projects"));
    window.click("Edit 1");
    assert_eq!(window.find("clip1.wav"), place);
    assert!(window.app.timeline.editor.is_selected(1));

    // The tab can be closed, and opened again from the welcome page.
    window.click("×");
    assert!(!window.shows("Edit 1"));
    window.click("Open Edit");
    assert_eq!(window.find("clip1.wav"), place);
}

#[test]
fn settings_change_how_clips_and_tracks_look() {
    let mut window = Window::new();
    let set = |window: &mut Window, name: &str| {
        window.click("Settings");
        window.click(name);
        window.click("Edit 1");
    };
    assert!(window.shows("clip1.wav"));
    set(&mut window, "Show clip names");
    assert!(!window.shows("clip1.wav"));
    set(&mut window, "Show waveforms");
    let look = crate::clip::Look::new(&window.app.view.settings);
    assert!(!look.name && !look.waveform);

    let track_color = window.app.view.track_colors.get(1);
    assert_eq!(window.app.view.clip_color(1), track_color);
    set(&mut window, "Link clip colour to track colour");
    assert_eq!(window.app.view.clip_color(1), window.app.view.clip_color(2));

    assert_eq!(window.app.view.lane_color(1), colors().lane);
    set(&mut window, "Show coloured backgrounds on tracks");
    assert_ne!(window.app.view.lane_color(1), colors().lane);
    assert_ne!(window.app.view.lane_color(1), window.app.view.lane_color(2));

    set(&mut window, "Automatically assign colours to new tracks");
    for _ in 0..2 {
        window.key(Modifiers::NONE, Key::T);
        window.carry_out();
    }
    let color = |track| window.app.view.track_colors.get(track);
    assert_eq!(color(5), color(6));
    assert_eq!(color(1), track_color);
    // None of this is any business of the control thread.
    assert!(window.commands.try_iter().next().is_none());
}

#[test]
fn the_color_scheme_and_the_scale_change_at_once() {
    let mut window = Window::new();
    window.click("Settings");
    window.click("Waveform Dark");
    window.click("Light");
    assert_eq!(window.app.view.settings.color_scheme, ColorScheme::Light);
    assert!(!window.ctx.global_style().visuals.dark_mode);
    assert!(window.commands.try_iter().next().is_none());
    window.click("100%");
    window.click("125%");
    window.frame(Vec::new());
    assert_eq!(window.ctx.zoom_factor(), 1.25);
}

#[test]
fn the_browser_finds_and_loads_plugins() {
    let mut window = Window::new();
    // The control thread does this by itself if it does not know any plugins yet.
    let scan = AudioEvent::PluginScanProgress { done: 1, total: 3 };
    window.events.send(scan).unwrap();
    window.frame(Vec::new());
    window.click("Scanning 2 of 3…");
    assert!(window.carry_out().is_empty());
    let plugins = window.scan();
    for text in ["VST3", "IK Multimedia", "Guitar Rig 7", "CLAP"] {
        assert!(window.shows(text), "{text}");
    }
    // Folders can be folded up.
    window.click("VST3");
    assert!(!window.shows("Guitar Rig 7") && window.shows("Consolidated"));
    window.click("VST3");

    window.app.browser.query = "ampli".into();
    window.frame(Vec::new());
    assert!(window.shows("AmpliTube 5") && !window.shows("Guitar Rig 7"));
    assert!(!window.shows("CLAP"));

    // It goes to the selected track.
    window.click("Track 3");
    window.carry_out();
    window.click("AmpliTube 5");
    assert!(window.carry_out().is_empty());
    window.double_click("AmpliTube 5");
    let load = AudioCommand::AddEffect {
        strip: StripId::Track(3),
        plugin: plugins[0].clone(),
    };
    assert_eq!(window.carry_out(), std::slice::from_ref(&load));
    // The button does the same.
    window.click("Load");
    assert_eq!(window.carry_out(), [load]);
}

#[test]
fn plugins_can_be_scanned_again() {
    let mut window = Window::new();
    window.scan();
    window.click("Rescan");
    assert_eq!(window.carry_out(), [AudioCommand::ScanPlugins]);
    window.click("Settings");
    window.click("Plugins");
    window.click("Rescan plugins");
    assert_eq!(window.carry_out(), [AudioCommand::ScanPlugins]);

    // What cannot be used is only listed in the settings, with the reason.
    let removed = "2 plugins have been removed since the last scan";
    window
        .events
        .send(AudioEvent::PluginsScanned {
            plugins: Vec::new(),
            skipped: vec![SkippedPlugin {
                name: "Surround".into(),
                path: "p".into(),
                reason: PluginError::ScanFailed("it crashed".into()),
            }],
            missing: 2,
        })
        .unwrap();
    window.frame(Vec::new());
    assert!(window.shows("Surround"));
    assert!(window.shows("could not scan the plugin: it crashed"));
    window.click("Edit 1");
    assert!(window.shows(removed) && !window.shows("Surround"));
    window.scan();
    assert!(!window.shows(removed));
}

#[test]
fn typing_in_the_search_field_does_not_trigger_shortcuts() {
    let mut window = Window::new();
    let plugins = window.scan();
    assert_eq!(plugins.len(), 3);
    // The hint of the field is below the tab with the same name.
    let field = window.places("Search")[1];
    window.click_at(field);
    window.key(Modifiers::NONE, Key::B);
    window.key(Modifiers::NONE, Key::T);
    window.type_text("guitar");
    assert_eq!(window.app.browser.query, "guitar");
    assert!(window.app.shell.browser && window.carry_out().is_empty());
    assert!(window.shows("Guitar Rig 7") && !window.shows("AmpliTube 5"));
    // After a click into the timeline, the keys work again.
    window.click("Track 2");
    window.carry_out();
    window.key(Modifiers::NONE, Key::T);
    assert_eq!(window.carry_out(), [AudioCommand::AddTrack]);
}

#[test]
fn the_browser_imports_files_and_selects_tracks() {
    let folder = std::env::temp_dir().join(format!("rustystudio-{}-window", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("kick.wav"), "").unwrap();
    let mut window = Window::new();
    window.app.browser.file_imported(&folder.join("kick.wav"));

    window.click("Files");
    window.click("Import WAV…");
    assert_eq!(window.dialog, Some(Dialog::ImportWav));
    window.click("Track 2");
    window.carry_out();
    window.double_click("kick.wav");
    let import = AudioCommand::ImportClip {
        track_id: 2,
        path: folder.join("kick.wav"),
        start_beat: 0.0,
    };
    assert_eq!(window.carry_out(), std::slice::from_ref(&import));

    // All of it together.
    window.scan();
    window.click("All results");
    window.app.browser.query = "i".into();
    window.frame(Vec::new());
    for text in ["AmpliTube 5", "kick.wav"] {
        assert!(window.shows(text), "{text}");
    }
    window.double_click("kick.wav");
    assert_eq!(window.carry_out(), [import]);
    window.app.browser.query = "track 4".into();
    window.frame(Vec::new());
    window.click("Track 4");
    assert_eq!(window.app.selected_track, Some(4));

    std::fs::remove_dir_all(&folder).unwrap();
    // Where the last import came from.
    window.click("Audio File Paths");
    let shown = folder.display().to_string();
    assert!(window.shows(&shown));
}

#[test]
fn imports_change_the_folder_of_the_browser() {
    let mut window = Window::new();
    let path = if cfg!(windows) {
        "C:/sounds/snare.wav"
    } else {
        "/sounds/snare.wav"
    };
    let mut clip = window.arrangement.clips[0].clone();
    clip.id = 9;
    clip.source_path = path.into();
    window.arrangement.clips.push(clip);
    window.report();
    window.frame(Vec::new());
    let folder = window.app.browser.audio_folder();
    assert_eq!(folder, Path::new(path).parent());
}

#[test]
fn the_master_row_controls_gain_and_limiter() {
    let mut window = Window::new();
    window.click("LIM");
    assert_eq!(window.carry_out(), [AudioCommand::SetLimiter(true)]);
    window.telemetry.write(Telemetry {
        sample_rate: 48_000,
        gain_reduction_db: 3.24,
        ..Telemetry::default()
    });
    window.frame(Vec::new());
    assert!(window.shows("GR 3.2"));
    window.click("LIM");
    assert_eq!(window.carry_out(), [AudioCommand::SetLimiter(false)]);
    assert!(!window.shows("GR 3.2"));

    // A new value for the field next to the fader.
    window.click("+0.0 dB");
    window.key(CTRL, Key::A);
    window.type_text("-6.02");
    window.key(Modifiers::NONE, Key::Enter);
    let commands = window.carry_out();
    let Some(AudioCommand::SetMasterGain(gain)) = commands.last() else {
        panic!("{commands:?}");
    };
    // The field keeps as many decimals as it shows.
    assert!((gain - 0.5).abs() < 2e-3, "{commands:?}");
    assert!(window.shows("-6.0 dB"));
    // Not something to undo.
    assert!(!window.app.view.can_undo);
}

#[test]
fn the_tempo_row_changes_the_tempo_everywhere() {
    let mut window = Window::new();
    // The field in the row is above the one of the transport bar.
    let fields = window.places("120.00");
    assert_eq!(fields.len(), 2);
    window.click_at(fields[0]);
    window.key(CTRL, Key::A);
    window.type_text("93.5");
    window.key(Modifiers::NONE, Key::Enter);
    let tempo = AudioCommand::Edit(EditCommand::SetBpm { bpm: 93.5 });
    assert_eq!(window.carry_out().last(), Some(&tempo));
    assert_eq!(window.places("93.50").len(), 2);
}

#[test]
fn the_loop_can_extend_over_the_tracks() {
    let mut window = Window::new();
    window.arrangement.loop_range = Some(TimeSelection {
        start: 4.0,
        end: 8.0,
    });
    window.report();
    window.frame(Vec::new());
    let track = window.find("Track 4").y;
    // Something in the colour of the loop that reaches from the top to the last track.
    let reaches = |window: &Window| {
        let tint = colors().accent_tint;
        window
            .fills
            .iter()
            .any(|(color, rect)| color.a() < tint.a() && is_purple(*color) && rect.bottom() > track)
    };
    assert!(!reaches(&window));
    window.click("Settings");
    window.click("Loop markers extend over tracks");
    window.click("Edit 1");
    assert!(reaches(&window));
}

/// Everything below a track moves with its edge at once, without waiting for the control thread.
#[test]
fn tracks_are_resized_live() {
    let mut window = Window::new();
    let [track_1, track_2] = ["Track 1", "Track 2"].map(|name| window.find(name));
    let owner = Some(StripId::Track(1));
    window.app.timeline.automation.toggle(owner);
    window.frame(Vec::new());
    let lane = window.find("Track 2").y - track_2.y;
    // As far from the name as the next track is, without the space in between.
    let edge = track_2 - vec2(0.0, 16.0);
    window.drag(edge, vec2(0.0, 40.0));
    assert_eq!(window.find("Track 1"), track_1);
    assert_eq!(window.find("Track 2").y, track_2.y + 40.0 + lane + 20.0);
    let last = window.carry_out().pop();
    let height = Some(92.0);
    assert_eq!(
        last,
        Some(AudioCommand::SetTrackHeight {
            track_id: 1,
            height
        })
    );
    assert_eq!(window.app.view.arrangement.tracks[0].height, height);
    assert!(!window.app.view.can_undo);
}

/// The transport bar has a button to play and pause, one to record, one to stop, and one for the loop.
#[test]
fn one_button_plays_and_pauses_and_another_one_stops() {
    let mut window = Window::new();
    let record = window.record_button();
    let next = vec2(52.0 + 8.0, 0.0);
    let (play, stop, looping) = (record - next, record + next, record + 2.0 * next);
    // How often a colour is on a button, as a polygon or a filled rectangle that is smaller than that.
    let icons = |window: &Window, button: Pos2, wanted: Color32| {
        let shapes = window.polygons.iter().chain(&window.fills);
        let on_button = Rect::from_center_size(button, vec2(30.0, 30.0));
        let shapes =
            shapes.filter(|(color, rect)| *color == wanted && on_button.contains_rect(*rect));
        shapes.count()
    };
    // Whether the first button shows a triangle, or the two bars.
    let shows_play = |window: &Window| {
        let play = icons(window, play, colors().green) == 1;
        let pause = icons(window, record - next, text_on(colors().green)) == 2;
        assert_ne!(play, pause);
        play
    };
    let set_playing = |window: &mut Window, playing| {
        window.playing(playing);
        window.frame(Vec::new());
    };
    assert!(shows_play(&window));
    // The square is always there.
    assert_eq!(icons(&window, stop, colors().text), 1);
    window.click_at(play);
    assert_eq!(window.carry_out(), [AudioCommand::Play]);
    // Only once it really plays.
    assert!(shows_play(&window));
    set_playing(&mut window, true);
    assert!(!shows_play(&window));
    assert_eq!(icons(&window, stop, colors().text), 1);

    // It never rewinds, and plays on afterwards.
    window.click_at(play);
    assert_eq!(window.carry_out(), [AudioCommand::Pause]);
    set_playing(&mut window, false);
    assert!(shows_play(&window));
    window.click_at(play);
    assert_eq!(window.carry_out(), [AudioCommand::Play]);
    // The space key does the same.
    window.key(Modifiers::NONE, Key::Space);
    assert_eq!(window.carry_out(), [AudioCommand::Play]);
    set_playing(&mut window, true);
    window.key(Modifiers::NONE, Key::Space);
    assert_eq!(window.carry_out(), [AudioCommand::Pause]);

    // Stopping works while playing, and after a pause to go back to the start.
    for playing in [true, false] {
        set_playing(&mut window, playing);
        window.click_at(stop);
        assert_eq!(window.carry_out(), [AudioCommand::Stop]);
    }
    window.click_at(looping);
    assert_eq!(window.carry_out(), [AudioCommand::SetLoop(true)]);
}

fn is_purple(color: Color32) -> bool {
    let [r, g, b, _] = color.to_array();
    b > r && r > g
}

mod automation_tests;
mod input_tests;
mod instrument_plugin_tests;
mod instrument_tests;
mod midi_tests;
mod mixer_tests;
mod plugin_tests;
mod project_tests;
mod sampler_tests;
mod scheme_tests;
mod update_tests;
mod welcome_tests;
