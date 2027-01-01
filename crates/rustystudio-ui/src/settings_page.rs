//! The page with the settings, see [`Settings`]. Every change is saved at once.

use std::path::Path;

use egui::{
    Align2, Button, CentralPanel, Color32, ComboBox, FontId, Frame, Id, Label, Margin, Panel, Rect,
    Role, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use rustystudio_core::arrangement::SnapGrid;
use rustystudio_core::files::AppFolders;
use rustystudio_core::message::AudioCommand;

use crate::action::SHORTCUTS;
use crate::app::ViewState;
use crate::browser::scan_button;
use crate::device_panel;
use crate::settings::{AUTOSAVE_SECONDS, DISPLAY_SCALES, Settings};
use crate::theme::{ColorScheme, colors};
use crate::updates::Updates;
use crate::widgets::{Row, icon};

const NAVIGATION_WIDTH: f32 = 192.0;
const ROW_HEIGHT: f32 = 31.0;
/// Where the fields begin.
const FIELD_LEFT: f32 = 240.0;
const FIELD_WIDTH: f32 = 176.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Category {
    #[default]
    Appearance,
    AudioDevices,
    FileLocations,
    General,
    KeyboardShortcuts,
    MidiDevices,
    Plugins,
}

impl Category {
    const ALL: [Self; 7] = [
        Self::Appearance,
        Self::AudioDevices,
        Self::FileLocations,
        Self::General,
        Self::KeyboardShortcuts,
        Self::MidiDevices,
        Self::Plugins,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::AudioDevices => "Audio Devices",
            Self::FileLocations => "File Locations",
            Self::General => "General",
            Self::KeyboardShortcuts => "Keyboard Shortcuts",
            Self::MidiDevices => "MIDI Devices",
            Self::Plugins => "Plugins",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Appearance => icon::LOOK,
            Self::AudioDevices => icon::SPEAKER,
            Self::FileLocations => icon::FOLDER,
            Self::General => icon::SETTINGS,
            Self::KeyboardShortcuts => icon::KEYS,
            Self::MidiDevices => icon::MIDI,
            Self::Plugins => icon::PLUGIN,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Appearance => {
                "Set the overall look of RustyStudio. Tweak the look of tracks and clips to your \
                 preferences."
            }
            Self::AudioDevices => {
                "Choose how audio is played, how long the delay is, and which input tracks listen to."
            }
            Self::FileLocations => {
                "Where RustyStudio looks for audio files, and where it keeps its own files."
            }
            Self::General => {
                "Copies of unsaved changes are made in the background. If RustyStudio is not closed \
                 properly, it offers them when it starts. New versions are looked for once a day."
            }
            Self::KeyboardShortcuts => "The keys that work in the edit.",
            Self::MidiDevices => {
                "Choose the keyboard that plays and records. Its notes go to all tracks that are \
                 armed with R."
            }
            Self::Plugins => {
                "Where RustyStudio looks for plugins. It remembers what it has found, so scan again \
                 after installing or updating some."
            }
        }
    }
}

/// Where things are, for the page about that.
pub(crate) struct Folders<'a> {
    /// The one with WAV files that the browser shows.
    pub audio: Option<&'a Path>,
    /// The file of the project.
    pub project: Option<&'a Path>,
    /// Those that the program keeps its own files in.
    pub program: Option<&'a AppFolders>,
}

/// `category` is the one that is open.
pub(crate) fn show(
    ui: &mut Ui,
    category: &mut Category,
    view: &mut ViewState,
    updates: &mut Updates,
    folders: Folders,
    commands: &mut Vec<AudioCommand>,
) {
    Panel::left("settings navigation")
        .exact_size(NAVIGATION_WIDTH)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(colors().shell))
        .show(ui, |ui| show_navigation(ui, category));
    let frame = Frame::new().fill(colors().panel).inner_margin(Margin {
        left: 10,
        right: 16,
        top: 6,
        bottom: 6,
    });
    CentralPanel::default().frame(frame).show(ui, |ui| {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            match category {
                Category::Appearance => show_appearance(ui, &mut view.settings),
                Category::AudioDevices => {
                    section(ui, "Audio Devices");
                    ui.add_space(8.0);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    device_panel::show(ui, view, commands);
                }
                Category::FileLocations => {
                    section(ui, "File Locations");
                    let folder = folders.audio.map(|folder| folder.display().to_string());
                    text_row(ui, "WAV files", folder.as_deref().unwrap_or("None yet"));
                    let folder = |path: Option<&Path>| match path {
                        Some(path) => path.display().to_string(),
                        None => "None".into(),
                    };
                    let project = folders.project.and_then(Path::parent);
                    let (config, recovery) = match folders.program {
                        Some(folders) => (Some(&*folders.config), Some(folders.recovery())),
                        None => (None, None),
                    };
                    text_row(ui, "Project", &folder(project));
                    text_row(ui, "Settings", &folder(config));
                    text_row(ui, "Autosaved projects", &folder(recovery.as_deref()));
                }
                Category::General => {
                    show_general(ui, &mut view.settings);
                    show_updates(ui, &mut view.settings, updates);
                }
                Category::KeyboardShortcuts => {
                    section(ui, "Keyboard Shortcuts");
                    for (keys, effect) in SHORTCUTS {
                        text_row(ui, effect, keys);
                    }
                }
                Category::MidiDevices => show_midi(ui, view, commands),
                Category::Plugins => show_plugins(ui, view, commands),
            }
        });
    });
}

fn show_navigation(ui: &mut Ui, category: &mut Category) {
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space(8.0);
    for option in Category::ALL {
        let row = Row::new(option.name())
            .icon(option.icon())
            .size(ROW_HEIGHT, 14.0)
            .active(*category == option);
        if row.show(ui).clicked() {
            *category = option;
        }
    }
    let frame = Frame::new().inner_margin(Margin::same(6));
    Panel::bottom("settings description")
        .frame(frame)
        .show_separator_line(false)
        .show(ui, |ui| {
            ui.small(format!("{}:", category.name()));
            ui.add_space(6.0);
            ui.small(category.description());
        });
}

fn show_appearance(ui: &mut Ui, settings: &mut Settings) {
    section(ui, "Look and Feel");
    let scheme = settings.color_scheme;
    choice(ui, "Colour scheme", scheme.label(), |ui| {
        for option in ColorScheme::ALL {
            ui.selectable_value(&mut settings.color_scheme, option, option.label());
        }
    });
    let scale = format!("{}%", settings.display_scale);
    choice(ui, "Display scale", &scale, |ui| {
        for option in DISPLAY_SCALES {
            ui.selectable_value(&mut settings.display_scale, option, format!("{option}%"));
        }
    });
    let font = line(ui);
    label(ui, font, 6.0, "Font", colors().text);
    label(ui, font, FIELD_LEFT + 8.0, "Default", colors().weak_text);

    section(ui, "Clips");
    check(ui, "Show waveforms", &mut settings.show_waveforms);
    check(ui, "Show clip names", &mut settings.show_clip_names);
    check_later(ui, "Show extra slip handles on clip headers");
    let link = &mut settings.link_clip_colors;
    check(ui, "Link clip colour to track colour", link);

    section(ui, "Tracks");
    let automatic = &mut settings.auto_track_colors;
    check(ui, "Automatically assign colours to new tracks", automatic);
    let lanes = &mut settings.colored_lanes;
    check(ui, "Show coloured backgrounds on tracks", lanes);
    check(ui, "Show track outputs", &mut settings.show_track_outputs);
    let markers = &mut settings.loop_over_tracks;
    check(ui, "Loop markers extend over tracks", markers);
}

fn show_general(ui: &mut Ui, settings: &mut Settings) {
    section(ui, "Autosave");
    let on = &mut settings.autosave;
    check(ui, "Keep a copy of unsaved changes", on);
    let current = duration(settings.autosave_seconds);
    choice(ui, "Time after a change", &current, |ui| {
        for option in AUTOSAVE_SECONDS {
            let name = duration(option);
            ui.selectable_value(&mut settings.autosave_seconds, option, name);
        }
    });

    section(ui, "New Projects");
    let snap = &mut settings.snap;
    check(ui, "Snap to the grid", &mut snap.enabled);
    choice(ui, "Grid", snap.grid.label(), |ui| {
        for option in SnapGrid::ALL {
            ui.selectable_value(&mut snap.grid, option, option.label());
        }
    });

    section(ui, "At the Start");
    check(ui, "Follow the playhead", &mut settings.follow);
}

fn show_updates(ui: &mut Ui, settings: &mut Settings, updates: &mut Updates) {
    section(ui, "Updates");
    let settings = &mut settings.updates;
    check(
        ui,
        "Check for updates on startup",
        &mut settings.check_on_startup,
    );
    let rect = line(ui);
    let name = concat!("This is version ", env!("CARGO_PKG_VERSION"));
    label(ui, rect, 6.0, name, colors().text);
    let left = rect.left() + FIELD_LEFT;
    let button = Rect::from_x_y_ranges(left..=left + 96.0, rect.y_range().shrink(4.0));
    ui.add_enabled_ui(updates.can_check(), |ui| {
        if ui.put(button, Button::new("Check now")).clicked() {
            updates.check_now();
        }
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        // Wraps, because reasons can be long.
        ui.add(Label::new(updates.status(settings)).wrap());
    });
}

fn duration(seconds: u32) -> String {
    let (count, unit) = match seconds {
        0..60 => (seconds, "second"),
        _ if seconds % 60 != 0 => (seconds, "second"),
        _ => (seconds / 60, "minute"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// The input to choose, and what is known about it. The list follows what is connected.
fn show_midi(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    section(ui, "MIDI Devices");
    let open = view.open_midi_port.as_deref();
    choice(ui, "MIDI input", open.unwrap_or("None"), |ui| {
        let ports = view.midi_ports.iter().map(|port| Some(&**port));
        for option in [None].into_iter().chain(ports) {
            let name = option.unwrap_or("None");
            if ui.selectable_label(option == open, name).clicked() && option != open {
                commands.push(AudioCommand::SetMidiInputPort {
                    port: option.map(str::to_owned),
                });
            }
        }
    });
    let state = if view.telemetry.midi_input_active {
        "Open"
    } else {
        "Closed"
    };
    text_row(ui, "State", state);
    let dropped = view.telemetry.midi_events_dropped;
    text_row(ui, "Lost events", &dropped.to_string());

    // Always there, so that nobody has to look for the ports in the field.
    section(ui, "MIDI Input Ports");
    if view.midi_ports.is_empty() {
        text_row(ui, "No MIDI input ports found", "");
    }
    for port in &view.midi_ports {
        let in_use = open == Some(&**port);
        text_row(ui, port, if in_use { "In use" } else { "" });
    }
}

/// Where plugins come from, and which of them cannot be used.
fn show_plugins(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    section(ui, "Plugins");
    let found = view.plugins.as_ref();
    let count = found.map_or(0, |found| found.plugins.len());
    text_row(ui, "Plugins found", &count.to_string());
    ui.add_space(6.0);
    if scan_button(ui, view, "Rescan plugins") {
        commands.push(AudioCommand::ScanPlugins);
    }

    section(ui, "Plugin Folders");
    for folder in &view.plugin_folders {
        text_row(ui, &folder.display().to_string(), "");
    }

    let skipped = found.map_or(&[][..], |found| &found.skipped);
    if !skipped.is_empty() {
        section(ui, "Cannot Be Used");
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add_space(6.0);
        for plugin in skipped {
            // Lines of their own, because reasons can be long.
            ui.label(&plugin.name)
                .on_hover_text(plugin.path.display().to_string());
            ui.weak(plugin.reason.to_string());
        }
    }
}

/// A heading with a line below.
fn section(ui: &mut Ui, title: &str) {
    ui.add_space(8.0);
    let size = vec2(ui.available_width(), 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Heading, true, title));
    // Letters with some space in between.
    let mut text = String::new();
    for letter in title.to_uppercase().chars() {
        text.push(letter);
        text.push('\u{200a}');
    }
    let color = colors().heading;
    let position = rect.left_center() + vec2(8.0, -2.0);
    let font = FontId::proportional(11.5);
    ui.painter()
        .text(position, Align2::LEFT_CENTER, text, font, color);
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 1.0, (1.0, color));
}

/// A line of the page with a thin line below. Returns where it is.
fn line(ui: &mut Ui) -> Rect {
    let size = vec2(ui.available_width(), ROW_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let stroke = (1.0, colors().separator.gamma_multiply(0.45));
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, stroke);
    rect
}

fn label(ui: &Ui, rect: Rect, left: f32, text: &str, color: Color32) {
    let position = pos2(rect.left() + left, rect.center().y);
    let font = FontId::proportional(13.0);
    ui.painter()
        .text(position, Align2::LEFT_CENTER, text, font, color);
}

/// Something that can only be read.
fn text_row(ui: &mut Ui, name: &str, value: &str) {
    let rect = line(ui);
    label(ui, rect, 6.0, name, colors().text);
    let position = pos2(rect.right() - 8.0, rect.center().y);
    let font = FontId::proportional(13.0);
    let color = colors().weak_text;
    ui.painter()
        .text(position, Align2::RIGHT_CENTER, value, font, color);
}

fn choice(ui: &mut Ui, name: &str, current: &str, options: impl FnOnce(&mut Ui)) {
    let rect = line(ui);
    label(ui, rect, 6.0, name, colors().text);
    let left = rect.left() + FIELD_LEFT;
    let field = Rect::from_x_y_ranges(left..=left + FIELD_WIDTH, rect.y_range().shrink(5.0));
    // Not a part of the layout, which the line takes care of.
    let mut ui = ui.new_child(UiBuilder::new().max_rect(field));
    ui.style_mut().visuals.widgets.inactive.weak_bg_fill = colors().display;
    ComboBox::from_id_salt(name)
        .selected_text(current)
        .width(FIELD_WIDTH)
        .show_ui(&mut ui, options)
        .response
        .accessible_name(name);
}

fn check(ui: &mut Ui, name: &str, on: &mut bool) {
    let rect = line(ui);
    let id = Id::unique("setting").with(name);
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *on, name));
    if response.clicked() {
        *on = !*on;
    }
    let color = if response.hovered() || response.has_focus() {
        colors().strong_text
    } else {
        colors().text
    };
    paint_box(ui, rect, *on, 1.0);
    label(ui, rect, 28.0, name, color);
}

fn check_later(ui: &mut Ui, name: &str) {
    let rect = line(ui);
    paint_box(ui, rect, false, 0.5);
    label(ui, rect, 28.0, name, colors().weak_text);
    ui.interact(rect, Id::unique("setting").with(name), Sense::hover())
        .on_hover_text("Not available yet");
}

fn paint_box(ui: &Ui, row: Rect, on: bool, opacity: f32) {
    let center = pos2(row.left() + 13.0, row.center().y);
    let rect = Rect::from_center_size(center, vec2(14.0, 14.0));
    let fill = if on { colors().check } else { colors().display };
    ui.painter()
        .rect_filled(rect, 1.0, fill.gamma_multiply(opacity));
    if on {
        let font = FontId::proportional(11.0);
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            icon::CHECK,
            font,
            Color32::BLACK,
        );
    }
}
