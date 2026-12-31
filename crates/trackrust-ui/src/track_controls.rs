//! The controls of a track in its row. At the right end: plugin, instrument, pan, gain, level, mute, solo
//! and automation. Below its name: whether it is armed, and for what. The [mixer](crate::mixer) consists
//! of the same controls.

use egui::text::LayoutJob;
use egui::{
    Align2, Button, Color32, CursorIcon, DragValue, FontId, Id, Popup, Rangef, Rect, Response,
    Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, accesskit, pos2,
    vec2,
};
use trackrust_core::arrangement::{MAX_GAIN, MIN_TRACK_HEIGHT, Track};
use trackrust_core::automation::AutomationTarget;
use trackrust_core::input::InputSource;
use trackrust_core::instrument::{InstrumentKind, Sample};
use trackrust_core::message::AudioCommand;
use trackrust_core::mixer::{MAX_DB, SILENCE_DB, StripId, db_to_gain, gain_to_db};
use trackrust_core::plugin::{EditorState, PluginDescriptor};

use crate::action::Action;
use crate::app::ViewState;
use crate::icons;
use crate::instrument_panel::choose_instrument;
use crate::theme::{self, colors};
use crate::widgets::icon;

pub(crate) const WIDTH: f32 = 268.0;

const MARGIN: f32 = 3.0;
const CHIP_WIDTH: f32 = 88.0;
const GAIN_WIDTH: f32 = 91.0;
const TOGGLE_WIDTH: f32 = 35.0;
const ARM_WIDTH: f32 = 22.0;
const PAN_HEIGHT: f32 = 9.0;
/// Both sides together.
const LEVELS_HEIGHT: f32 = 7.0;
/// In a row that is higher than this, the controls stay at the top.
const MAX_HEIGHT: f32 = 76.0;

/// Where the controls are. The master has the same columns, so that they line up.
pub(crate) struct Columns {
    pub plugin: Rect,
    /// For the gain and the levels, see [`gain_and_levels`].
    pub gain: Rect,
    pub toggles: Rect,
    pub more_toggles: Rect,
}

impl Columns {
    pub fn new(rect: Rect) -> Self {
        let area = rect.shrink(MARGIN);
        let mut left = area.left();
        let mut next = |width: f32| {
            let part = Rect::from_min_size(pos2(left, area.top()), vec2(width, area.height()));
            left += width + MARGIN;
            part
        };
        Self {
            plugin: next(CHIP_WIDTH),
            gain: next(GAIN_WIDTH),
            toggles: next(TOGGLE_WIDTH),
            more_toggles: next(TOGGLE_WIDTH),
        }
    }
}

/// What a track's controls ask for, apart from the commands.
pub(crate) enum Request {
    Do(Action),
    ShowInstrument,
    ToggleAutomation,
}

/// The gain that applies right now: from automation while that is playing, or else the one
/// that the user has set.
pub(crate) fn gain_now(view: &ViewState, target: AutomationTarget, manual: f32) -> f32 {
    let automated = view.automated_value(target);
    automated.map_or(manual, |db| db_to_gain(db as f32))
}

/// The same for a pan.
pub(crate) fn pan_now(view: &ViewState, target: AutomationTarget, manual: f32) -> f32 {
    let automated = view.automated_value(target);
    automated.map_or(manual, |pan| pan as f32)
}

/// Shows that a control follows automation while playing: a dot in its corner.
pub(crate) fn mark_automated(ui: &Ui, control: Rect) {
    let center = control.right_top() + vec2(-4.0, 4.0);
    let outline = Stroke::new(1.0, colors().display);
    ui.painter().circle(center, 3.0, colors().accent, outline);
}

/// `automation` is whether the automation of the track is open.
pub(crate) fn show(
    ui: &mut Ui,
    rect: Rect,
    view: &ViewState,
    track: &Track,
    levels: [f32; 2],
    automation: bool,
    commands: &mut Vec<AudioCommand>,
) -> Option<Request> {
    let strip = StripId::Track(track.id);
    ui.painter().rect_filled(rect, 0.0, colors().header);
    let Columns {
        plugin,
        gain,
        toggles,
        more_toggles,
    } = Columns::new(rect.with_max_y(rect.bottom().min(rect.top() + MAX_HEIGHT)));
    let id = Id::unique("track controls").with(track.id);
    let (plugin, instrument) = plugin.split_top_bottom_at_fraction(0.5);
    let plugin = plugin.with_max_y(plugin.bottom() - 1.0);
    let instrument = instrument.with_min_y(instrument.top() + 1.0);

    let name = track.plugin.as_ref().map(|plugin| &*plugin.name);
    let chip = id.with("plugin");
    let mut request =
        plugin_chip(ui, plugin, chip, view, strip, &track.name, name).map(Request::Do);
    let id_of_chip = id.with("instrument");
    if instrument_chip(ui, instrument, id_of_chip, view, track, commands) {
        request = Some(Request::ShowInstrument);
    }

    let (pan_rect, gain_rect) =
        gain.split_top_bottom_at_y(gain.top() + PAN_HEIGHT.min(gain.height() * 0.22));
    let target = AutomationTarget::pan(strip);
    let pan = pan_now(view, target, track.pan);
    if let Some(pan) = pan_slider(ui, pan_rect, id.with("pan"), &track.name, pan) {
        commands.push(AudioCommand::SetTrackPan {
            track_id: track.id,
            pan,
        });
    }
    if view.is_automated(target) {
        mark_automated(ui, pan_rect);
    }
    let gain_rect = gain_rect.with_min_y(gain_rect.top() + 2.0);
    let name = format!("Gain of {}", track.name);
    let target = AutomationTarget::gain(strip);
    let gain = gain_now(view, target, track.gain);
    if let Some(gain) = gain_and_levels(ui, gain_rect, id.with("gain"), &name, gain, levels) {
        commands.push(AudioCommand::SetTrackGain {
            track_id: track.id,
            gain,
        });
    }
    if view.is_automated(target) {
        mark_automated(ui, gain_rect);
    }

    let (mute, solo) = toggles.split_top_bottom_at_fraction(0.5);
    let name = format!("Mute {}", track.name);
    if toggle(ui, mute, id.with("mute"), "M", &name, track.mute) {
        commands.push(AudioCommand::SetTrackMute {
            track_id: track.id,
            mute: !track.mute,
        });
    }
    let name = format!("Solo {}", track.name);
    if toggle(ui, solo, id.with("solo"), "S", &name, track.solo) {
        commands.push(AudioCommand::SetTrackSolo {
            track_id: track.id,
            solo: !track.solo,
        });
    }

    let (button, loudspeaker) = more_toggles.split_top_bottom_at_fraction(0.5);
    let name = format!("Automation of {}", track.name);
    if toggle(ui, button, id.with("automation"), "A", &name, automation) {
        request = Some(Request::ToggleAutomation);
    }
    if view.settings.show_track_outputs {
        let audible = view.arrangement.is_audible(track);
        let id = id.with("speaker");
        speaker(ui, loudspeaker, id, "track", audible, track.mute);
    }
    request
}

/// The buttons of [`show_name_and_input`].
pub(crate) fn input_buttons(track_id: u64) -> [Id; 2] {
    let id = Id::unique("track input").with(track_id);
    [id.with("arm"), id.with("source")]
}

/// The name of a track, and everything about its input below it: the button to arm it, its source, and
/// the level while it is armed for audio. All of it moves closer together in a row that is lower than
/// `usual`, and stays at the top of a higher one.
pub(crate) fn show_name_and_input(
    ui: &Ui,
    header: Rect,
    usual: f32,
    view: &ViewState,
    track: &Track,
    commands: &mut Vec<AudioCommand>,
) {
    let room = egui::remap_clamp(header.height(), MIN_TRACK_HEIGHT..=usual, 0.0..=1.0);
    let between = |low: f32, usual: f32| egui::lerp(low..=usual, room);
    let name = header.left_top() + vec2(2.0, between(1.0, 5.0));
    let font = FontId::proportional(between(10.5, 13.0));
    let anchor = Align2::LEFT_TOP;
    let painter = ui.painter_at(header);
    painter.text(name, anchor, &track.name, font, colors().text);

    let area = header.with_max_x(header.right() - 4.0);
    let part = |top: f32, height: f32| {
        let top = area.top() + top;
        Rect::from_x_y_ranges(area.x_range(), top..=top + height)
    };
    let buttons = part(between(14.0, 23.0), between(12.0, 19.0));
    let meter = part(between(26.5, 44.0), between(2.5, 4.0));
    let (arm, source) = buttons.split_left_right_at_x(buttons.left() + ARM_WIDTH);
    let source = source.with_min_x(source.left() + MARGIN);
    let [arm_id, source_id] = input_buttons(track.id);
    commands.extend(arm_button(ui, arm, arm_id, track));
    if !track.armed {
        // The name of a selected track is on the same colour as the button.
        let outline = Stroke::new(1.0, colors().button);
        let edge = arm.shrink2(vec2(0.0, 1.0));
        painter.rect_stroke(edge, 3.0, outline, StrokeKind::Inside);
    }
    commands.extend(source_chip(ui, source, source_id, track));
    if track.takes_audio() {
        let id = Id::unique("input level").with(track.id);
        input_meter(ui, meter, id, view, track);
    }
}

/// The level of the audio input, below the controls of a track that is armed for it. It is that before
/// the track, so it moves whether the track monitors the input or not.
fn input_meter(ui: &Ui, rect: Rect, id: Id, view: &ViewState, track: &Track) {
    let level = view.telemetry.input_peak;
    paint_level_across(ui, rect.shrink2(vec2(0.0, 0.5)), level);
    let response = ui.interact(rect, id, Sense::hover());
    response.widget_info(|| {
        let name = format!("Input level of {}", track.name);
        WidgetInfo::slider(true, f64::from(level), name)
    });
    response.on_hover_text(match view.input {
        Some(_) => "Level of the audio input",
        None => "No audio input is selected. Choose one in Settings > Audio Devices.",
    });
}

/// What a track gets while it is armed. A click opens a menu to choose it.
fn source_chip(ui: &Ui, rect: Rect, id: Id, track: &Track) -> Option<AudioCommand> {
    let rect = rect.shrink2(vec2(0.0, 1.0));
    let source = track.input_source;
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| {
        let label = format!("Input source of {}: {}", track.name, source.label());
        WidgetInfo::labeled(Role::Button, true, label)
    });
    let (fill, text) = match source {
        InputSource::None => (colors().lane, colors().weak_text),
        InputSource::Audio | InputSource::Midi => (colors().raised, colors().strong_text),
    };
    let stroke = if response.hovered() || response.has_focus() {
        Stroke::new(1.0, colors().accent)
    } else {
        Stroke::new(1.0, colors().button)
    };
    let painter = ui.painter();
    painter.rect(rect, 3.0, fill, stroke, StrokeKind::Inside);
    let font = FontId::proportional(10.5_f32.min(rect.height() * 0.95));
    let center = rect.center();
    painter.text(center, Align2::CENTER_CENTER, source.label(), font, text);
    let mut command = None;
    Popup::menu(&response)
        .id(id.with("menu"))
        .style(theme::menu_style)
        .show(|ui| {
            ui.set_min_width(130.0);
            for (option, name) in [
                (InputSource::Audio, "Audio Input"),
                (InputSource::Midi, "MIDI Input"),
                (InputSource::None, "No Input"),
            ] {
                if ui.selectable_label(option == source, name).clicked() {
                    ui.close();
                    command = (option != source).then_some(AudioCommand::SetTrackInputSource {
                        track_id: track.id,
                        source: option,
                    });
                }
            }
        });
    response.on_hover_text("Input source: what this track gets while it is armed");
    command
}

/// Shows whether a track or a bus can be heard, and explains why not. `kind` is what to call it.
pub(crate) fn speaker(ui: &Ui, rect: Rect, id: Id, kind: &str, audible: bool, muted: bool) {
    let color = if audible {
        colors().text
    } else {
        colors().raised
    };
    let radius = (rect.height() / 2.0 - 1.0).min(8.0);
    icons::speaker(ui.painter(), rect.center(), radius, color, audible);
    let hint = match (audible, muted) {
        (true, _) => format!("This {kind} can be heard"),
        (false, true) => "Silent because it is muted".into(),
        (false, false) => format!("Silent because another {kind} is soloed"),
    };
    ui.interact(rect, id, Sense::hover()).on_hover_text(hint);
}

/// Shows the name of the plugin of the track or bus with the name `owner`, if there is one. A click
/// opens its window, and a right click a menu with the rest. Without a plugin, a click opens a menu
/// to choose one.
pub(crate) fn plugin_chip(
    ui: &Ui,
    rect: Rect,
    id: Id,
    view: &ViewState,
    strip: StripId,
    owner: &str,
    plugin: Option<&str>,
) -> Option<Action> {
    let response = paint_plugin_chip(ui, rect, id, owner, plugin);
    if view.has_automated_params(strip) {
        mark_automated(ui, rect);
    }
    if plugin.is_none() {
        let mut action = response.clicked().then_some(Action::Select(strip));
        Popup::menu(&response)
            .id(id.with("menu"))
            .style(theme::menu_style)
            .show(|ui| {
                if let Some(plugin) = choose_plugin(ui, view) {
                    action = Some(Action::LoadPluginOn(strip, plugin));
                }
            });
        response.on_hover_text("Choose a plugin");
        return action;
    }

    let mut action = response.clicked().then_some(Action::OpenPlugin(strip));
    let loaded = view.loaded_plugins.get(&strip);
    let has_editor = loaded.is_some_and(|plugin| plugin.editor != EditorState::Unavailable);
    response.context_menu(|ui| {
        let open = Button::new("Open Editor");
        if ui.add_enabled(has_editor, open).clicked() {
            action = Some(Action::OpenPlugin(strip));
        }
        if ui.button("Show Parameters").clicked() {
            action = Some(Action::ShowPluginParams(strip));
        }
        ui.separator();
        if ui.button("Unload Plugin").clicked() {
            action = Some(Action::UnloadPlugin(strip));
        }
    });
    response.on_hover_text(if has_editor {
        "Open the window of this plugin. Right-click for more."
    } else {
        "Show the parameters of this plugin. Right-click for more."
    });
    action
}

/// Lists the installed effects. Returns one if the user chooses it.
fn choose_plugin(ui: &mut Ui, view: &ViewState) -> Option<PluginDescriptor> {
    ui.set_min_width(190.0);
    let mut plugins = view.plugins_of_kind(false);
    if plugins.is_empty() {
        ui.weak(match view.scan {
            Some(_) => "Still scanning for plugins",
            None => "No plugins found",
        });
        return None;
    }
    if view.device.is_none() {
        ui.weak("Plugins need an audio device");
        return None;
    }
    plugins.sort_by_key(|plugin| plugin.name.to_lowercase());
    let mut chosen = None;
    ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
        for plugin in plugins {
            // Some plugins are there in both formats.
            let button = Button::new(&plugin.name).shortcut_text(plugin.format.label());
            if ui
                .add(button)
                .on_hover_text(format!("{} {}", plugin.vendor, plugin.version))
                .clicked()
            {
                chosen = Some(plugin.clone());
            }
        }
    });
    if chosen.is_some() {
        ui.close();
    }
    chosen
}

fn paint_plugin_chip(ui: &Ui, rect: Rect, id: Id, owner: &str, plugin: Option<&str>) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| {
        let label = format!("Plugin of {owner}: {}", plugin.unwrap_or("None"));
        WidgetInfo::labeled(Role::Button, true, label)
    });
    let (fill, text) = match plugin {
        Some(_) => (colors().raised, colors().strong_text),
        None => (colors().lane, colors().weak_text),
    };
    let stroke = if response.hovered() || response.has_focus() {
        Stroke::new(1.0, colors().accent)
    } else {
        Stroke::new(1.0, colors().raised)
    };
    let painter = ui.painter();
    painter.rect(rect, 6.0, fill, stroke, StrokeKind::Inside);
    let name = plugin.unwrap_or("None").to_owned();
    let font = FontId::proportional(11.5_f32.min(rect.height() * 0.9));
    let mut job = LayoutJob::simple(name, font, text, rect.width() - 10.0);
    // Ends with dots if there is not enough room, such as in the mixer.
    job.wrap.max_rows = (rect.height() / 15.0).max(1.0) as usize;
    job.wrap.break_anywhere = job.wrap.max_rows == 1;
    let galley = painter.layout_job(job);
    let position = Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(position.min, galley, text);
    response
}

/// Shows the instrument of a track. Without one, a click opens a menu to choose one. Otherwise this
/// returns whether the user wants to see its parameters.
pub(crate) fn instrument_chip(
    ui: &Ui,
    rect: Rect,
    id: Id,
    view: &ViewState,
    track: &Track,
    commands: &mut Vec<AudioCommand>,
) -> bool {
    let name = track.instrument_name().unwrap_or("None");
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| {
        let label = format!("Instrument of {}: {name}", track.name);
        WidgetInfo::labeled(Role::Button, true, label)
    });
    let is_silent = track
        .sampler
        .sample
        .as_ref()
        .is_some_and(Sample::is_missing);
    let (fill, text) = match track.instrument {
        Some(_) if is_silent => (colors().raised, colors().red),
        Some(_) => (colors().raised, colors().strong_text),
        None => (colors().lane, colors().weak_text),
    };
    let stroke = if response.hovered() || response.has_focus() {
        Stroke::new(1.0, colors().accent)
    } else {
        Stroke::new(1.0, colors().raised)
    };
    let painter = ui.painter();
    painter.rect(rect, 6.0, fill, stroke, StrokeKind::Inside);
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let font = FontId::proportional(11.0_f32.min(rect.height() * 0.9));
    // The note tells it apart from the plugin.
    let left = rect.left_center() + vec2(6.0, 0.0);
    painter.text(left, Align2::LEFT_CENTER, icon::NOTE, font.clone(), text);
    let left = left + vec2(12.0, 0.0);
    let name = match (track.instrument, &track.instrument_plugin) {
        (_, Some(plugin)) => &plugin.name,
        (kind, None) => kind.map_or("None", InstrumentKind::short_name),
    };
    painter.text(left, Align2::LEFT_CENTER, name, font, text);
    if view.has_automated_instrument(track.id) {
        mark_automated(ui, rect);
    }

    if track.instrument.is_some() {
        let hint = match is_silent {
            true => "Silent, because the sample is missing",
            false => "Show the parameters of this instrument, or choose another one",
        };
        return response.on_hover_text(hint).clicked();
    }
    Popup::menu(&response)
        .id(id.with("menu"))
        .style(theme::menu_style)
        .show(|ui| {
            ui.set_min_width(100.0);
            commands.extend(choose_instrument(ui, view, track));
        });
    response.on_hover_text("Choose what plays the MIDI clips of this track");
    false
}

/// Whether a track gets what arrives from its source. There is no other button for hearing the audio input.
pub(crate) fn arm_button(ui: &Ui, rect: Rect, id: Id, track: &Track) -> Option<AudioCommand> {
    let name = format!("Arm {} for its input", track.name);
    let source = track.input_source.label();
    let mut hint = format!("Arm track for input recording (source: {source})\n");
    hint += match track.input_source {
        InputSource::Audio if track.takes_audio() && !track.monitor => {
            "The input cannot be heard, because the project was opened like this. \
             Disarm and arm the track to hear it. Use headphones to avoid feedback."
        }
        InputSource::Audio => {
            "While it is armed, the input can be heard through this track. \
             Use headphones to avoid feedback."
        }
        InputSource::Midi => "While it is armed, it plays and records what the MIDI input sends.",
        InputSource::None => "It has no input. Choose audio or MIDI first.",
    };
    let clicked = toggle_in(ui, rect, id, "R", &name, &hint, track.armed, colors().red);
    clicked.then_some(AudioCommand::SetTrackArmed {
        track_id: track.id,
        armed: !track.armed,
    })
}

/// Returns a new pan if the user changes it. `owner` is the name of the track or bus.
pub(crate) fn pan_slider(ui: &Ui, rect: Rect, id: Id, owner: &str, pan: f32) -> Option<f32> {
    let response = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
    let name = format!("Pan of {owner}");
    response.widget_info(|| WidgetInfo::slider(true, pan.into(), &name));

    let range = rect.x_range().shrink(4.0);
    let dragged = dragged_to(&response).map(|pointer| {
        let pan = egui::remap(pointer.x, range, -1.0..=1.0).clamp(-1.0, 1.0);
        // Makes the centre easy to hit.
        if pan.abs() < 0.06 { 0.0 } else { pan }
    });
    let new = slider_change(ui, &response, pan, dragged, 0.0);
    let pan = new.unwrap_or(pan);

    ui.painter().rect_filled(rect, 2.0, colors().display);
    let x = egui::lerp(range, (pan + 1.0) / 2.0);
    let marker = Rect::from_center_size(pos2(x, rect.center().y), vec2(3.0, rect.height() - 3.0));
    ui.painter().rect_filled(marker, 1.0, colors().fader_line);
    let percent = (pan.abs() * 100.0).round();
    let position = match pan {
        pan if pan < 0.0 => format!("{percent}% left"),
        pan if pan > 0.0 => format!("{percent}% right"),
        _ => "centre".into(),
    };
    show_slider_value(response, &format!("Pan: {position}"));
    new
}

/// Returns a new gain if the user changes it.
pub(crate) fn gain_fader(ui: &Ui, rect: Rect, id: Id, name: &str, gain: f32) -> Option<f32> {
    let response = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_and_drag_cursor(CursorIcon::ResizeVertical);
    response.widget_info(|| WidgetInfo::slider(true, gain.into(), name));

    let inside = rect.shrink(2.0);
    let dragged = dragged_to(&response).map(|pointer| {
        let position = egui::remap(pointer.y, inside.bottom()..=inside.top(), 0.0..=1.0);
        fader_gain(position)
    });
    let new = slider_change(ui, &response, gain, dragged, 1.0);
    let gain = new.unwrap_or(gain);

    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, colors().display);
    let y = egui::lerp(inside.bottom()..=inside.top(), fader_position(gain));
    painter.rect_filled(inside.with_min_y(y), 1.0, colors().fader_fill);
    painter.hline(
        inside.x_range(),
        y.max(inside.top() + 1.0),
        (2.0, colors().fader_line),
    );
    show_slider_value(response, &format!("Gain: {}", decibels(gain)));
    new
}

/// A gain with the levels of both sides below it, for rows. Returns a new gain if the user changes
/// it.
pub(crate) fn gain_and_levels(
    ui: &Ui,
    rect: Rect,
    id: Id,
    name: &str,
    gain: f32,
    levels: [f32; 2],
) -> Option<f32> {
    // Leaves enough for the gain in low rows.
    let levels_height = LEVELS_HEIGHT.min(rect.height() * 0.3);
    let (arrow, meter) = rect.split_top_bottom_at_y(rect.bottom() - levels_height);
    let new = gain_arrow(ui, arrow.with_max_y(arrow.bottom() - 2.0), id, name, gain);
    let (left, right) = meter.split_top_bottom_at_fraction(0.5);
    for (side, level) in [left, right].into_iter().zip(levels) {
        paint_level_across(ui, side.shrink2(vec2(0.0, 0.25)), level);
    }
    new
}

/// The same as [`gain_fader`], but from left to right: an arrow that gets wider, and is filled up
/// to the gain.
fn gain_arrow(ui: &Ui, rect: Rect, id: Id, name: &str, gain: f32) -> Option<f32> {
    let response = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
    response.widget_info(|| WidgetInfo::slider(true, gain.into(), name));

    let inside = rect.shrink(1.0);
    let range = inside.x_range();
    let dragged = dragged_to(&response).map(|pointer| {
        let position = egui::remap(pointer.x, range, 0.0..=1.0);
        fader_gain(position)
    });
    let new = slider_change(ui, &response, gain, dragged, 1.0);
    let gain = new.unwrap_or(gain);

    // From the thin end to where the tip begins, and to the tip.
    const THIN: f32 = 1.5;
    let (middle, wide) = (inside.center().y, inside.height() / 2.0);
    let shoulder = inside.right() - wide * 0.9;
    let height_at = |x: f32| {
        if x < shoulder {
            egui::remap(x, inside.left()..=shoulder, THIN..=wide)
        } else {
            egui::remap(x, shoulder..=inside.right(), wide..=0.0)
        }
    };
    let arrow = |fill, stroke| {
        let points = vec![
            pos2(inside.left(), middle - THIN),
            pos2(shoulder, middle - wide),
            pos2(inside.right(), middle),
            pos2(shoulder, middle + wide),
            pos2(inside.left(), middle + THIN),
        ];
        Shape::convex_polygon(points, fill, stroke)
    };
    let line = |x: f32, height: f32, width: f32, color| {
        let line = Rangef::new(middle - height, middle + height);
        ui.painter().vline(x, line, (width, color));
    };
    let outline = if response.hovered() || response.dragged() || response.has_focus() {
        colors().accent
    } else {
        colors().raised
    };
    let painter = ui.painter();
    painter.add(arrow(colors().display, Stroke::new(1.0, outline)));
    let x = egui::lerp(range, fader_position(gain));
    let filled = rect.with_max_x(x).intersect(painter.clip_rect());
    painter
        .with_clip_rect(filled)
        .add(arrow(arrow_fill(), Stroke::NONE));
    // Where 0 dB is.
    let unity = egui::lerp(range, fader_position(1.0));
    line(unity, height_at(unity), 1.0, colors().weak_text);
    line(x, height_at(x).max(4.0), 2.0, colors().fader_line);
    show_slider_value(response, &format!("Gain: {}", decibels(gain)));
    new
}

/// Brighter than that of faders, because there is less of it.
pub(crate) fn arrow_fill() -> Color32 {
    colors().fader_fill.lerp_to_gamma(colors().green, 0.4)
}

/// The level of a send: like a fader, but from left to right and with `label` in it. Returns
/// a new gain if the user changes it.
pub(crate) fn send_slider(
    ui: &Ui,
    rect: Rect,
    id: Id,
    name: &str,
    label: &str,
    gain: f32,
    enabled: bool,
) -> Option<f32> {
    let response = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
    response.widget_info(|| WidgetInfo::slider(true, gain.into(), name));

    let inside = rect.shrink(1.0);
    let dragged = dragged_to(&response).map(|pointer| {
        let position = egui::remap(pointer.x, inside.left()..=inside.right(), 0.0..=1.0);
        fader_gain(position)
    });
    let new = slider_change(ui, &response, gain, dragged, 1.0);
    let gain = new.unwrap_or(gain);

    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, colors().display);
    let x = egui::lerp(inside.left()..=inside.right(), fader_position(gain));
    let (fill, text) = if enabled {
        (colors().fader_fill, colors().text)
    } else {
        (colors().raised.gamma_multiply(0.4), colors().weak_text)
    };
    painter.rect_filled(inside.with_max_x(x), 1.0, fill);
    if enabled {
        let x = x.clamp(inside.left() + 1.0, inside.right() - 1.0);
        painter.vline(x, inside.y_range(), (2.0, colors().fader_line));
    }
    painter
        .with_clip_rect(inside.intersect(painter.clip_rect()))
        .text(
            inside.left_center() + vec2(4.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(10.5),
            text,
        );
    show_slider_value(response, &format!("{label}: {}", decibels(gain)));
    new
}

/// A gain in decibels, for exact values. It can be dragged as well. Returns a new gain if the
/// user changes it.
pub(crate) fn gain_field(ui: &mut Ui, rect: Rect, name: &str, gain: f32) -> Option<f32> {
    let mut db = gain_to_db(gain);
    let value = DragValue::new(&mut db)
        .range(SILENCE_DB..=MAX_DB)
        .speed(0.1)
        .custom_formatter(|db, _| {
            if db <= f64::from(SILENCE_DB) {
                "silent".into()
            } else {
                format!("{db:+.1} dB")
            }
        })
        .custom_parser(|text| text.trim().trim_end_matches("dB").trim().parse().ok());
    let mut changed = false;
    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ui.style_mut().override_font_id = Some(FontId::proportional(11.0));
        ui.spacing_mut().button_padding.x = 1.0;
        // As high as it is given, even if that is less than usual.
        ui.spacing_mut().interact_size = rect.size();
        changed = ui
            .add_sized(rect.size(), value)
            .accessible_name(format!("{name} in decibels"))
            .on_hover_text("Drag or click to change the gain")
            .changed();
    });
    changed.then(|| db_to_gain(db))
}

/// Where the pointer is, if it is moving a slider.
fn dragged_to(response: &Response) -> Option<egui::Pos2> {
    (response.clicked() || response.dragged())
        .then(|| response.interact_pointer_pos())
        .flatten()
}

/// The new value of a slider: from dragging it, from a double click, which resets it, or from
/// assistive technology. `None` if it stays as it is.
fn slider_change(
    ui: &Ui,
    response: &Response,
    value: f32,
    dragged: Option<f32>,
    default: f32,
) -> Option<f32> {
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.add_action(accesskit::Action::SetValue);
    });
    let requested = ui.input(|input| {
        input
            .accesskit_action_requests(response.id, accesskit::Action::SetValue)
            .filter_map(|request| match request.data {
                Some(accesskit::ActionData::NumericValue(value)) => Some(value as f32),
                _ => None,
            })
            .last()
    });
    let reset = response.double_clicked().then_some(default);
    // Values that are converted to decibels and back are not exactly the same.
    let is_new = |new: &f32| (new - value).abs() > 1e-5;
    requested.or(reset).or(dragged).filter(is_new)
}

fn show_slider_value(response: Response, text: &str) {
    if response.dragged() {
        response.show_tooltip_text(text);
    } else {
        response.on_hover_text(format!("{text}\nDouble-click to reset"));
    }
}

/// How far up the fader is for a gain. The curve leaves most of the way to the range that is
/// used the most: 0 dB is at 70%.
fn fader_position(gain: f32) -> f32 {
    (gain / MAX_GAIN).clamp(0.0, 1.0).sqrt()
}

/// The opposite of [`fader_position`].
fn fader_gain(position: f32) -> f32 {
    let gain = position.clamp(0.0, 1.0).powi(2) * MAX_GAIN;
    // Makes 0 dB easy to hit.
    if (gain - 1.0).abs() < 0.04 { 1.0 } else { gain }
}

pub(crate) fn decibels(gain: f32) -> String {
    if gain <= 0.0 {
        "silent".into()
    } else {
        format!("{:+.1} dB", 20.0 * gain.log10())
    }
}

/// The levels of the left and right side next to each other.
pub(crate) fn paint_levels(ui: &Ui, rect: Rect, levels: [f32; 2]) {
    let (left, right) = rect.split_left_right_at_fraction(0.5);
    for (side, level) in [left, right].into_iter().zip(levels) {
        paint_level(ui, side.shrink2(vec2(0.5, 0.0)), level);
    }
}

/// Shows how loud something is right now, on a scale in decibels.
fn paint_level(ui: &Ui, rect: Rect, level: f32) {
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, colors().display);
    let inside = rect.shrink(2.0);
    let (height, color) = level_on_scale(level);
    if height > 0.0 {
        let y = egui::lerp(inside.bottom()..=inside.top(), height);
        painter.rect_filled(inside.with_min_y(y), 1.0, color);
    }
}

/// The same from left to right, for bars that are only a few points high.
pub(crate) fn paint_level_across(ui: &Ui, rect: Rect, level: f32) {
    let painter = ui.painter();
    painter.rect_filled(rect, 1.0, colors().display);
    let (width, color) = level_on_scale(level);
    if width > 0.0 {
        let x = egui::lerp(rect.x_range(), width);
        painter.rect_filled(rect.with_max_x(x), 1.0, color);
    }
}

/// How much of a bar is filled for a level, from 0 to 1, and its colour.
fn level_on_scale(level: f32) -> (f32, Color32) {
    const LOWEST: f32 = -60.0;
    let filled = 1.0 - (20.0 * level.max(1e-6).log10() / LOWEST).clamp(0.0, 1.0);
    let color = if level >= 1.0 {
        colors().red
    } else {
        colors().green
    };
    (filled, color)
}

/// Returns whether it was clicked.
pub(crate) fn toggle(ui: &Ui, rect: Rect, id: Id, letter: &str, name: &str, on: bool) -> bool {
    toggle_in(ui, rect, id, letter, name, name, on, colors().accent)
}

/// The same with another text for the pointer, and another colour for when it is on.
#[expect(clippy::too_many_arguments)]
fn toggle_in(
    ui: &Ui,
    rect: Rect,
    id: Id,
    letter: &str,
    name: &str,
    hint: &str,
    on: bool,
    color: Color32,
) -> bool {
    let rect = rect.shrink2(vec2(0.0, 1.0));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, name));
    let fill = match (on, response.hovered()) {
        (true, _) => color,
        (false, true) => colors().raised.lerp_to_gamma(colors().text, 0.15),
        (false, false) => colors().raised,
    };
    ui.painter().rect_filled(rect, 3.0, fill);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        letter,
        FontId::proportional(if letter.len() > 1 {
            11.0
        } else {
            // Fits into low rows as well.
            13.0_f32.min(rect.height() * 0.95)
        }),
        if on { Color32::WHITE } else { colors().text },
    );
    response.on_hover_text(hint).clicked()
}

/// The switch for the limiter of the master, and by how much it turns the sound down at the
/// moment. Returns whether it is to be on, if the user changes that.
pub(crate) fn limiter(ui: &mut Ui, rect: Rect, id: Id, on: bool, reduction: f32) -> Option<bool> {
    let (switch, rest) = rect.split_left_right_at_x(rect.left() + 34.0);
    let name = "Limiter of the master";
    let clicked = toggle(ui, switch, id.with("limiter"), "LIM", name, on);
    if on {
        let text = format!("GR {reduction:.1}");
        let color = if reduction >= 0.05 {
            colors().red
        } else {
            colors().weak_text
        };
        let font = FontId::proportional(11.0);
        let anchor = Align2::CENTER_CENTER;
        let drawn = ui.painter().text(rest.center(), anchor, &text, font, color);
        let label = format!("Gain reduction {reduction:.1}");
        ui.interact(drawn, id.with("gain reduction"), Sense::hover())
            .on_hover_text("Gain reduction: how many decibels the limiter takes away right now")
            .widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
    }
    clicked.then_some(!on)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fader_positions_convert_both_ways() {
        for gain in [0.0, 0.1, 0.5, 1.0, 1.5, MAX_GAIN] {
            assert!((fader_gain(fader_position(gain)) - gain).abs() < 1e-5);
        }
        assert_eq!(fader_gain(-1.0), 0.0);
        assert_eq!(fader_gain(9.0), MAX_GAIN);
        // Close to 0 dB counts as 0 dB.
        assert_eq!(fader_gain(0.71), 1.0);
    }

    #[test]
    fn levels_are_shown_in_decibels_as_well() {
        let filled = |level| level_on_scale(level).0;
        assert_eq!((filled(0.0), filled(1.0), filled(4.0)), (0.0, 1.0, 1.0));
        assert!((filled(0.001) - 0.0).abs() < 1e-5 && (filled(0.031_623) - 0.5).abs() < 1e-3);
        assert_ne!(level_on_scale(1.0).1, level_on_scale(0.99).1);
    }

    #[test]
    fn gains_are_shown_in_decibels() {
        assert_eq!(decibels(1.0), "+0.0 dB");
        assert_eq!(decibels(0.5), "-6.0 dB");
        assert_eq!(decibels(0.0), "silent");
    }
}
