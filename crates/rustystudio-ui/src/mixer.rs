//! The mixer at the bottom of the edit: a strip for every track and every bus, which scroll
//! sideways, and the master, which stays at the right end.
//!
//! The strips have no state of their own. They show the same [`Arrangement`] as the rows of
//! the timeline and send the same commands, so both always agree.

use egui::{
    Align2, Button, Color32, FontId, Id, Key, Popup, Rect, Role, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use rustystudio_core::arrangement::{Arrangement, Track};
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::message::AudioCommand;
use rustystudio_core::mixer::{Bus, MAX_BUSES, Send, StripId, db_to_gain, gain_to_db};

use crate::action::Action;
use crate::app::ViewState;
use crate::automation::AutomationLanes;
use crate::effect_chips::{self, LINE};
use crate::theme::{self, colors};
use crate::track_controls::{
    arm_button, gain_fader, gain_field, gain_now, instrument_chip, limiter, mark_automated,
    paint_levels, pan_now, pan_slider, send_slider, speaker, toggle,
};
use crate::widgets::icon;

const HEIGHT: f32 = 304.0;
/// The faders are still usable at this height, and almost everything else is as high as ever.
const MIN_HEIGHT: f32 = 250.0;
/// What the mixer leaves for the timeline, if there is any choice.
const TIMELINE_HEIGHT: f32 = 240.0;

const MARGIN: f32 = 4.0;
const SPACING: f32 = 2.0;
const STRIP_WIDTH: f32 = 94.0;
const MASTER_WIDTH: f32 = 104.0;
/// The area for adding buses.
const BUSES_WIDTH: f32 = 58.0;
/// The scroll bar is below the strips.
const SCROLL_BAR_HEIGHT: f32 = 9.0;

const COLOR_HEIGHT: f32 = 3.0;
const HEADER_HEIGHT: f32 = 18.0;
const CHIP_HEIGHT: f32 = 20.0;
const INSTRUMENT_HEIGHT: f32 = 17.0;
const SEND_HEIGHT: f32 = 14.0;
/// Room for all sends that a track can have, and for the button to add one.
const SENDS_HEIGHT: f32 = 4.0 * (SEND_HEIGHT + 1.0) + 14.0;
const PAN_HEIGHT: f32 = 10.0;
const FIELD_HEIGHT: f32 = 16.0;
const OUTPUT_HEIGHT: f32 = 13.0;

/// How high the mixer is if there is room for `available`. Long chains of effects make it higher.
pub(crate) fn height(available: f32, arrangement: &Arrangement) -> f32 {
    let wanted = HEIGHT + Shares::missing(arrangement);
    (available - TIMELINE_HEIGHT).clamp(MIN_HEIGHT, wanted)
}

/// How the effects and the sends share the place between the names and the faders. It is the same for all
/// strips, so that they line up.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shares {
    effects: f32,
    sends: f32,
}

impl Shares {
    /// What all effects of the longest chain need, and all sends of the track with the most of them.
    fn wanted(arrangement: &Arrangement) -> Self {
        let tracks = arrangement.tracks.iter();
        let sends = tracks.clone().map(|track| track.sends.len()).max();
        let buses = arrangement.buses.iter().map(|bus| bus.effects.len());
        let effects = tracks.map(|track| track.effects.len()).chain(buses).max();
        Self {
            effects: match effects.unwrap_or(0) {
                0 | 1 => CHIP_HEIGHT,
                count => count as f32 * LINE,
            },
            // With the button to add one.
            sends: sends.unwrap_or(0) as f32 * (SEND_HEIGHT + 1.0) + SEND_HEIGHT,
        }
    }

    /// How much is missing at the usual height.
    fn missing(arrangement: &Arrangement) -> f32 {
        let wanted = Self::wanted(arrangement);
        (wanted.effects + wanted.sends - CHIP_HEIGHT - SENDS_HEIGHT).max(0.0)
    }

    /// `height` is that of the whole mixer.
    fn new(arrangement: &Arrangement, height: f32) -> Self {
        let all = CHIP_HEIGHT + SENDS_HEIGHT + (height - HEIGHT).max(0.0);
        let Self { effects, sends } = Self::wanted(arrangement);
        let effects = effects.min(all - sends).max(CHIP_HEIGHT);
        Self {
            effects,
            sends: all - effects,
        }
    }
}

/// What stays the same from one frame to the next.
#[derive(Default)]
pub(crate) struct Mixer {
    /// The bus whose name is being edited, and the text so far.
    renaming: Option<(u64, String)>,
}

/// What a track and a bus have in common.
struct Strip<'a> {
    id: StripId,
    name: &'a str,
    color: Color32,
    gain: f32,
    pan: f32,
    mute: bool,
    solo: bool,
    audible: bool,
    levels: [f32; 2],
    /// Whether its automation is open in the timeline.
    automation: bool,
}

impl<'a> Strip<'a> {
    fn of_track(
        view: &ViewState,
        index: usize,
        track: &'a Track,
        automation: &AutomationLanes,
    ) -> Self {
        let id = StripId::Track(track.id);
        Self {
            id,
            name: &track.name,
            color: view.track_colors.get(track.id),
            gain: gain_now(view, AutomationTarget::gain(id), track.gain),
            pan: pan_now(view, AutomationTarget::pan(id), track.pan),
            mute: track.mute,
            solo: track.solo,
            audible: view.arrangement.is_audible(track),
            levels: view.telemetry.levels.get(index),
            automation: automation.is_open(Some(id)),
        }
    }

    fn of_bus(view: &ViewState, index: usize, bus: &'a Bus, automation: &AutomationLanes) -> Self {
        let id = StripId::Bus(bus.id);
        Self {
            id,
            name: &bus.name,
            color: colors().accent,
            gain: gain_now(view, AutomationTarget::gain(id), db_to_gain(bus.gain_db)),
            pan: pan_now(view, AutomationTarget::pan(id), bus.pan),
            mute: bus.mute,
            solo: bus.solo,
            audible: view.arrangement.is_bus_audible(bus),
            levels: view.telemetry.bus_levels.get(index),
            automation: automation.is_open(Some(id)),
        }
    }

    fn set_gain(&self, gain: f32) -> AudioCommand {
        match self.id {
            StripId::Track(track_id) | StripId::Instrument(track_id) => {
                AudioCommand::SetTrackGain { track_id, gain }
            }
            StripId::Bus(bus_id) => AudioCommand::SetBusGain {
                bus_id,
                gain_db: gain_to_db(gain),
            },
        }
    }

    fn set_pan(&self, pan: f32) -> AudioCommand {
        match self.id {
            StripId::Track(track_id) | StripId::Instrument(track_id) => {
                AudioCommand::SetTrackPan { track_id, pan }
            }
            StripId::Bus(bus_id) => AudioCommand::SetBusPan { bus_id, pan },
        }
    }

    fn toggle_mute(&self) -> AudioCommand {
        let mute = !self.mute;
        match self.id {
            StripId::Track(track_id) | StripId::Instrument(track_id) => {
                AudioCommand::SetTrackMute { track_id, mute }
            }
            StripId::Bus(bus_id) => AudioCommand::SetBusMute { bus_id, mute },
        }
    }

    fn toggle_solo(&self) -> AudioCommand {
        let solo = !self.solo;
        match self.id {
            StripId::Track(track_id) | StripId::Instrument(track_id) => {
                AudioCommand::SetTrackSolo { track_id, solo }
            }
            StripId::Bus(bus_id) => AudioCommand::SetBusSolo { bus_id, solo },
        }
    }

    fn egui_id(&self) -> Id {
        Id::unique("mixer strip").with(self.id)
    }
}

/// Where the parts of a strip are. All strips have the same rows, so that they line up.
struct Rows {
    color: Rect,
    header: Rect,
    /// For the chips of all effects. The master has its limiter there.
    plugin: Rect,
    /// Buses only have the button to add an effect there.
    instrument: Rect,
    sends: Rect,
    pan: Rect,
    fader: Rect,
    levels: Rect,
    /// To the right of the levels.
    side: Rect,
    field: Rect,
    output: Rect,
}

impl Rows {
    fn new(strip: Rect, shares: Shares) -> Self {
        let (color, rest) = strip.split_top_bottom_at_y(strip.top() + COLOR_HEIGHT);
        let area = rest.shrink2(vec2(MARGIN, 1.0));
        let mut top = area.top();
        let mut next = |height: f32| {
            let row = Rect::from_x_y_ranges(area.x_range(), top..=top + height);
            top += height + 3.0;
            row
        };
        let header = next(HEADER_HEIGHT);
        let plugin = next(shares.effects);
        let instrument = next(INSTRUMENT_HEIGHT);
        let sends = next(shares.sends);
        let pan = next(PAN_HEIGHT);
        let output = area.with_min_y(area.bottom() - OUTPUT_HEIGHT);
        let field = Rect::from_x_y_ranges(
            area.x_range(),
            output.top() - FIELD_HEIGHT - 1.0..=output.top() - 1.0,
        );
        let middle = Rect::from_x_y_ranges(area.x_range(), top..=field.top() - 3.0);
        let (fader, rest) = middle.split_left_right_at_x(middle.left() + middle.width() * 0.34);
        let (levels, side) = rest.split_left_right_at_x(rest.left() + 24.0);
        Self {
            color,
            header,
            plugin,
            instrument,
            sends,
            pan,
            fader,
            levels: levels.with_min_x(levels.left() + 4.0),
            side: side.with_min_x(side.left() + 4.0),
            field,
            output,
        }
    }

    /// The places for the buttons next to the levels: mute, solo, automation and arm, and for the
    /// loudspeaker below them. There may be no room for that one.
    fn buttons(&self) -> ([Rect; 4], Option<Rect>) {
        let height = (self.side.height() / 3.0).min(21.0);
        let row = |index: f32| {
            let top = self.side.top() + index * height;
            Rect::from_x_y_ranges(self.side.x_range(), top..=top + height - 1.0)
        };
        let (automation, arm) = row(2.0).split_left_right_at_fraction(0.5);
        let buttons = [
            row(0.0),
            row(1.0),
            automation.with_max_x(automation.right() - 0.5),
            arm.with_min_x(arm.left() + 0.5),
        ];
        let speaker = Some(row(3.0)).filter(|row| row.bottom() <= self.side.bottom());
        (buttons, speaker)
    }
}

impl Mixer {
    /// `selected` is the track or bus that gets plugins from the browser.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        view: &ViewState,
        selected: Option<StripId>,
        automation: &AutomationLanes,
        actions: &mut Vec<Action>,
        commands: &mut Vec<AudioCommand>,
    ) {
        let area = ui.available_rect_before_wrap();
        let shares = Shares::new(&view.arrangement, area.height());
        let area = area.shrink(MARGIN);
        let (rest, master) = area.split_left_right_at_x(area.right() - MASTER_WIDTH);
        // As high as the strips, which have a scroll bar below them.
        let master = master.with_max_y(master.bottom() - SCROLL_BAR_HEIGHT);
        let (strips, buses) = rest.split_left_right_at_x(rest.right() - BUSES_WIDTH);
        ui.scope_builder(UiBuilder::new().max_rect(strips), |ui| {
            ui.set_clip_rect(strips.intersect(ui.clip_rect()));
            self.show_strips(ui, view, shares, selected, automation, actions, commands);
        });
        show_buses_area(ui, buses, &view.arrangement, commands);
        show_master(ui, master, view, shares, commands);
    }

    #[expect(clippy::too_many_arguments, reason = "strips show a bit of everything")]
    fn show_strips(
        &mut self,
        ui: &mut Ui,
        view: &ViewState,
        shares: Shares,
        selected: Option<StripId>,
        automation: &AutomationLanes,
        actions: &mut Vec<Action>,
        commands: &mut Vec<AudioCommand>,
    ) {
        let arrangement = &view.arrangement;
        let height = ui.available_height() - SCROLL_BAR_HEIGHT;
        // The wheel scrolls sideways, as there is no other direction.
        ui.style_mut().always_scroll_the_only_direction = true;
        ui.spacing_mut().item_spacing.x = SPACING;
        ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                let next = |ui: &mut Ui| {
                    let (_, rect) = ui.allocate_space(vec2(STRIP_WIDTH, height));
                    Some(rect).filter(|rect| ui.is_rect_visible(*rect))
                };
                for (index, track) in arrangement.tracks.iter().enumerate() {
                    if let Some(rect) = next(ui) {
                        let strip = Strip::of_track(view, index, track, automation);
                        let selected = selected == Some(strip.id);
                        let rows = Rows::new(rect, shares);
                        show_strip(ui, rect, &rows, view, &strip, selected, actions, commands);
                        show_track_name(ui, rows.header, track, selected, actions);
                        let id = strip.egui_id();
                        let chip = id.with("instrument");
                        let (rect, _) =
                            effect_chips::with_add_button(rows.instrument, &track.effects);
                        if instrument_chip(ui, rect, chip, view, track, commands) {
                            actions.push(Action::ShowInstrument(track.id));
                        }
                        let ([.., arm], _) = rows.buttons();
                        commands.extend(arm_button(ui, arm, id.with("arm"), track));
                        show_sends(ui, rows.sends, view, track, commands);
                    }
                }
                for (index, bus) in arrangement.buses.iter().enumerate() {
                    if let Some(rect) = next(ui) {
                        let strip = Strip::of_bus(view, index, bus, automation);
                        let selected = selected == Some(strip.id);
                        let rows = Rows::new(rect, shares);
                        show_strip(ui, rect, &rows, view, &strip, selected, actions, commands);
                        self.show_bus_name(ui, rows.header, bus, selected, actions, commands);
                        show_senders(ui, rows.sends, arrangement, bus);
                    }
                }
            });
        });
    }

    /// The name of a bus, which can be selected by a click and changed by a double click, and a
    /// button to remove it.
    fn show_bus_name(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        bus: &Bus,
        selected: bool,
        actions: &mut Vec<Action>,
        commands: &mut Vec<AudioCommand>,
    ) {
        if let Some((_, text)) = self.renaming.as_mut().filter(|(id, _)| *id == bus.id) {
            let edit = TextEdit::singleline(text)
                .font(FontId::proportional(12.0))
                .margin(vec2(2.0, 1.0));
            let response = ui.put(rect, edit).accessible_name("New name of the bus");
            if response.lost_focus() {
                let name = text.trim().to_owned();
                self.renaming = None;
                let cancelled = ui.input(|input| input.key_pressed(Key::Escape));
                if !cancelled && !name.is_empty() && name != bus.name {
                    let bus_id = bus.id;
                    commands.push(AudioCommand::RenameBus { bus_id, name });
                }
            } else if !response.has_focus() {
                response.request_focus();
            }
            return;
        }

        let bus_id = bus.id;
        let id = Id::unique("bus").with(bus_id);
        let (name, cross) = rect.split_left_right_at_x(rect.right() - 14.0);
        let response = ui.interact(name, id, Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &bus.name));
        if selected || response.hovered() {
            ui.painter().rect_filled(name, 2.0, colors().raised);
        }
        paint_name(ui, name, &bus.name);
        if response.clicked() {
            actions.push(Action::Select(StripId::Bus(bus_id)));
        }
        let remove = ui.interact(cross, id.with("remove"), Sense::click());
        remove.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, format!("Remove {}", bus.name))
        });
        paint_cross(ui, cross, remove.hovered());

        let mut rename = response.double_clicked();
        let mut removed = remove
            .on_hover_text("Removes the bus with its plugin and all sends to it")
            .clicked();
        response.context_menu(|ui| {
            rename |= ui.button("Rename Bus").clicked();
            removed |= ui.button("Remove Bus").clicked();
        });
        response.on_hover_text("Double-click to rename");
        if rename {
            self.renaming = Some((bus_id, bus.name.clone()));
        }
        if removed {
            commands.push(AudioCommand::RemoveBus { bus_id });
        }
    }
}

/// Everything that tracks and buses have in common.
#[expect(clippy::too_many_arguments, reason = "strips show a bit of everything")]
fn show_strip(
    ui: &mut Ui,
    rect: Rect,
    rows: &Rows,
    view: &ViewState,
    strip: &Strip,
    selected: bool,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    let id = strip.egui_id();
    ui.painter().rect_filled(rect, 2.0, colors().header);
    ui.painter().rect_filled(rows.color, 1.0, strip.color);
    if selected {
        let stroke = Stroke::new(1.0, colors().accent);
        let painter = ui.painter();
        painter.rect_stroke(rect, 2.0, stroke, StrokeKind::Inside);
    }

    let chips = id.with("effects");
    let action = effect_chips::show(ui, rows.plugin, chips, view, strip.id, strip.name);
    actions.extend(action);
    let effects = view.arrangement.effects(strip.id);
    if let (_, Some(add)) = effect_chips::with_add_button(rows.instrument, effects) {
        let id = id.with("add effect");
        actions.extend(effect_chips::add_button(ui, add, id, view, strip.id));
    }
    let pan = pan_slider(ui, rows.pan, id.with("pan"), strip.name, strip.pan);
    let target = AutomationTarget::pan(strip.id);
    pan.send(target, |pan| strip.set_pan(pan), commands);

    let name = format!("Gain of {}", strip.name);
    let gain = gain_fader(ui, rows.fader, id.with("gain"), &name, strip.gain);
    let typed = gain_field(ui, rows.field, &name, strip.gain);
    let target = AutomationTarget::gain(strip.id);
    gain.or(typed)
        .send(target, |gain| strip.set_gain(gain), commands);
    for (target, control) in [
        (AutomationTarget::pan(strip.id), rows.pan),
        (AutomationTarget::gain(strip.id), rows.fader),
    ] {
        if view.is_automated(target) {
            mark_automated(ui, control);
        }
    }
    paint_levels(ui, rows.levels, strip.levels);

    let ([mute, solo, automation, _], loudspeaker) = rows.buttons();
    let name = format!("Mute {}", strip.name);
    if toggle(ui, mute, id.with("mute"), "M", &name, strip.mute) {
        commands.push(strip.toggle_mute());
    }
    let name = format!("Solo {}", strip.name);
    if toggle(ui, solo, id.with("solo"), "S", &name, strip.solo) {
        commands.push(strip.toggle_solo());
    }
    let name = format!("Automation of {}", strip.name);
    let is_open = strip.automation;
    if toggle(ui, automation, id.with("automation"), "A", &name, is_open) {
        actions.push(Action::ToggleAutomation(Some(strip.id)));
    }
    if let Some(place) = loudspeaker {
        let id = id.with("speaker");
        let kind = match strip.id {
            StripId::Track(_) | StripId::Instrument(_) => "track",
            StripId::Bus(_) => "bus",
        };
        if kind == "bus" || view.settings.show_track_outputs {
            speaker(ui, place, id, kind, strip.audible, strip.mute);
        }
    }
    show_output(ui, rows.output, id, strip.name, "Master");
}

/// Where the sound goes. That cannot be chosen: everything goes to the master.
fn show_output(ui: &Ui, rect: Rect, id: Id, name: &str, output: &str) {
    let font = FontId::proportional(10.0);
    let center = rect.center();
    let text = format!("{} {output}", icon::CLOSED);
    let color = colors().weak_text;
    let painter = ui.painter();
    painter.text(center, Align2::CENTER_CENTER, text, font, color);
    ui.interact(rect, id.with("output"), Sense::hover())
        .widget_info(|| {
            WidgetInfo::labeled(Role::Label, true, format!("Output of {name}: {output}"))
        });
}

fn paint_name(ui: &Ui, rect: Rect, name: &str) {
    let painter = ui.painter();
    painter.with_clip_rect(rect.intersect(ui.clip_rect())).text(
        rect.left_center() + vec2(2.0, 0.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(12.5),
        colors().text,
    );
}

fn paint_cross(ui: &Ui, rect: Rect, lit: bool) {
    let color = if lit {
        colors().strong_text
    } else {
        colors().weak_text
    };
    let font = FontId::proportional(12.0);
    let anchor = Align2::CENTER_CENTER;
    ui.painter()
        .text(rect.center(), anchor, icon::CLOSE, font, color);
}

/// A click selects the track, as in the timeline.
fn show_track_name(ui: &Ui, rect: Rect, track: &Track, selected: bool, actions: &mut Vec<Action>) {
    let id = Id::unique("mixer track").with(track.id);
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &track.name));
    if selected || response.hovered() {
        ui.painter().rect_filled(rect, 2.0, colors().raised);
    }
    paint_name(ui, rect, &track.name);
    if response.clicked() {
        actions.push(Action::Select(StripId::Track(track.id)));
    }
}

/// The sends of a track, and a button to add one.
fn show_sends(
    ui: &mut Ui,
    rect: Rect,
    view: &ViewState,
    track: &Track,
    commands: &mut Vec<AudioCommand>,
) {
    let arrangement = &view.arrangement;
    let mut top = rect.top();
    for send in &track.sends {
        let row = Rect::from_x_y_ranges(rect.x_range(), top..=top + SEND_HEIGHT);
        top += SEND_HEIGHT + 1.0;
        if let Some(bus) = arrangement.bus(send.bus_id) {
            show_send(ui, row, view, track, bus, send, commands);
        }
    }

    let place = rect.with_min_y(rect.bottom() - 14.0);
    let button = Button::new("+ Send").corner_radius(2.0);
    let response = ui
        .scope_builder(UiBuilder::new().max_rect(place), |ui| {
            ui.style_mut().override_font_id = Some(FontId::proportional(10.5));
            ui.spacing_mut().button_padding = vec2(2.0, 0.0);
            ui.spacing_mut().interact_size.y = place.height();
            ui.add_sized(place.size(), button)
        })
        .inner
        .accessible_name(format!("Add a send to {}", track.name))
        .on_hover_text("Also sends this track to a bus, after its fader");
    Popup::menu(&response)
        .style(theme::menu_style)
        .show(|ui| show_send_menu(ui, arrangement, track, commands));
}

/// One line: whether it is on, a slider for the level with the name of the bus in it, and a
/// button to remove it.
fn show_send(
    ui: &mut Ui,
    row: Rect,
    view: &ViewState,
    track: &Track,
    bus: &Bus,
    send: &Send,
    commands: &mut Vec<AudioCommand>,
) {
    let (track_id, bus_id) = (track.id, bus.id);
    let id = Id::unique("send").with((track_id, bus_id));
    let (check, rest) = row.split_left_right_at_x(row.left() + 12.0);
    let (slider, cross) = rest.split_left_right_at_x(rest.right() - 12.0);
    let set = |level_db, enabled| AudioCommand::SetSend {
        track_id,
        bus_id,
        level_db,
        enabled,
    };
    let name = format!("Send of {} to {}", track.name, bus.name);

    let response = ui.interact(check, id.with("on"), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, send.enabled, &name));
    let square = Rect::from_center_size(check.center(), vec2(9.0, 9.0));
    let fill = if send.enabled {
        colors().check
    } else {
        colors().display
    };
    let stroke = Stroke::new(1.0, colors().weak_text);
    let painter = ui.painter();
    painter.rect(square, 2.0, fill, stroke, StrokeKind::Inside);
    if response.on_hover_text("Turns the send on or off").clicked() {
        commands.push(set(send.level_db, !send.enabled));
    }

    let target = AutomationTarget::TrackSendLevel { track_id, bus_id };
    let gain = gain_now(view, target, db_to_gain(send.level_db));
    let level = format!("Level of the send of {} to {}", track.name, bus.name);
    let slider = slider.shrink2(vec2(1.0, 0.0));
    let new = send_slider(
        ui,
        slider,
        id.with("level"),
        &level,
        &bus.name,
        gain,
        send.enabled,
    );
    new.send(target, |gain| set(gain_to_db(gain), send.enabled), commands);
    if view.is_automated(target) {
        mark_automated(ui, slider);
    }

    let remove = ui.interact(cross, id.with("remove"), Sense::click());
    remove.widget_info(|| {
        let label = format!("Remove the send of {} to {}", track.name, bus.name);
        WidgetInfo::labeled(Role::Button, true, label)
    });
    paint_cross(ui, cross, remove.hovered());
    if remove.on_hover_text("Removes the send").clicked() {
        commands.push(AudioCommand::RemoveSend { track_id, bus_id });
    }
}

/// The buses that a track can send to.
fn show_send_menu(
    ui: &mut Ui,
    arrangement: &Arrangement,
    track: &Track,
    commands: &mut Vec<AudioCommand>,
) {
    ui.set_min_width(110.0);
    for bus in &arrangement.buses {
        let is_new = track.send(bus.id).is_none();
        let entry = ui.add_enabled(is_new, Button::new(&bus.name));
        if entry
            .on_disabled_hover_text("The track already sends to this bus")
            .clicked()
        {
            commands.push(AudioCommand::AddSend {
                track_id: track.id,
                bus_id: bus.id,
            });
        }
    }
    if arrangement.buses.is_empty() {
        ui.weak("There is no bus yet");
        if ui.button("Add Bus").clicked() {
            commands.push(add_bus(arrangement));
        }
    }
}

/// How many tracks send to a bus, in the place where tracks have their sends.
fn show_senders(ui: &Ui, rect: Rect, arrangement: &Arrangement, bus: &Bus) {
    let senders = arrangement.tracks.iter();
    let count = senders.filter(|track| track.send(bus.id).is_some()).count();
    let text = match count {
        0 => "no sends yet".into(),
        1 => "from 1 track".into(),
        count => format!("from {count} tracks"),
    };
    let font = FontId::proportional(10.5);
    let anchor = Align2::CENTER_CENTER;
    ui.painter()
        .text(rect.center(), anchor, text, font, colors().weak_text);
}

fn add_bus(arrangement: &Arrangement) -> AudioCommand {
    AudioCommand::AddBus {
        name: arrangement.new_bus_name(),
    }
}

/// The button to add a bus. It works even if there are too many, and the answer is an error
/// message that says so.
fn show_buses_area(
    ui: &mut Ui,
    rect: Rect,
    arrangement: &Arrangement,
    commands: &mut Vec<AudioCommand>,
) {
    let painter = ui.painter();
    let center = rect.center().x;
    let text = |y: f32, text: &str, color| {
        let font = FontId::proportional(11.5);
        painter.text(pos2(center, y), Align2::CENTER_CENTER, text, font, color);
    };
    text(rect.top() + 12.0, "Buses", colors().text);
    let count = format!("{} of {MAX_BUSES}", arrangement.buses.len());
    text(rect.top() + 56.0, &count, colors().weak_text);
    let place = Rect::from_center_size(pos2(center, rect.top() + 34.0), vec2(48.0, 20.0));
    if ui
        .put(place, Button::new("+ Bus"))
        .accessible_name("Add a bus")
        .on_hover_text("Adds a bus that tracks can send to, for example for a reverb")
        .clicked()
    {
        commands.push(add_bus(arrangement));
    }
}

fn show_master(
    ui: &mut Ui,
    rect: Rect,
    view: &ViewState,
    shares: Shares,
    commands: &mut Vec<AudioCommand>,
) {
    let master = view.arrangement.master;
    let telemetry = &view.telemetry;
    let rows = Rows::new(rect, shares);
    let id = Id::unique("mixer master");
    ui.painter().rect_filled(rect, 2.0, colors().global_header);
    ui.painter().rect_filled(rows.color, 1.0, colors().text);
    paint_name(ui, rows.header, "Master");

    let reduction = telemetry.gain_reduction_db;
    let place = rows.plugin.with_max_y(rows.plugin.top() + CHIP_HEIGHT);
    let on = limiter(ui, place, id, master.limiter, reduction);
    commands.extend(on.map(AudioCommand::SetLimiter));

    let name = "Gain of Master";
    let target = AutomationTarget::MasterGain;
    let now = gain_now(view, target, master.gain);
    let gain = gain_fader(ui, rows.fader, id.with("gain"), name, now);
    let typed = gain_field(ui, rows.field, name, now);
    if view.is_automated(target) {
        mark_automated(ui, rows.fader);
    }
    gain.or(typed)
        .send(target, AudioCommand::SetMasterGain, commands);
    paint_levels(ui, rows.levels, telemetry.master_levels);
    if master.limiter {
        paint_reduction(ui, rows.side, reduction);
    }
    show_output(ui, rows.output, id, "the master", "Device");
}

/// What the limiter takes away, from the top downwards.
fn paint_reduction(ui: &Ui, rect: Rect, db: f32) {
    /// Fills the whole bar.
    const LARGEST: f32 = 12.0;
    let bar = rect.with_max_x(rect.left() + 8.0);
    ui.painter().rect_filled(bar, 2.0, colors().display);
    let inside = bar.shrink(2.0);
    let height = inside.height() * (db / LARGEST).clamp(0.0, 1.0);
    let filled = inside.with_max_y(inside.top() + height);
    ui.painter().rect_filled(filled, 1.0, colors().red);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeline_keeps_some_room() {
        let mut arrangement = Arrangement::default();
        assert_eq!(height(700.0, &arrangement), HEIGHT);
        assert_eq!(height(510.0, &arrangement), 270.0);
        // In a very small window, the timeline has to make do with less.
        assert_eq!(height(300.0, &arrangement), MIN_HEIGHT);
        // Long chains need more, if there is any.
        add_effects(&mut arrangement, 8, 4);
        assert_eq!(height(900.0, &arrangement), HEIGHT + 100.0);
        assert_eq!(height(510.0, &arrangement), 270.0);
    }

    /// Adds a track with effects and sends.
    fn add_effects(arrangement: &mut Arrangement, effects: usize, sends: u64) {
        arrangement.add_track(1);
        let plugin = rustystudio_core::plugin::PluginDescriptor {
            format: rustystudio_core::plugin::PluginFormat::Clap,
            id: "a".into(),
            name: "a".into(),
            vendor: String::new(),
            version: String::new(),
            path: "a".into(),
            is_instrument: false,
        };
        for _ in 0..effects {
            let track = StripId::Track(1);
            arrangement.add_effect(track, plugin.clone()).unwrap();
        }
        for bus_id in 1..=sends {
            arrangement.add_bus(bus_id, "").unwrap();
            arrangement.add_send(1, bus_id).unwrap();
        }
    }

    #[test]
    fn the_parts_of_a_strip_do_not_overlap() {
        let cases = [(0, 0), (1, 4), (3, 0), (5, 2), (8, 4)];
        for (height, (effects, sends)) in [MIN_HEIGHT, HEIGHT, HEIGHT + 100.0]
            .into_iter()
            .flat_map(|height| cases.map(|case| (height, case)))
        {
            let mut arrangement = Arrangement::default();
            add_effects(&mut arrangement, effects, sends);
            let shares = Shares::new(&arrangement, height);
            assert!(shares.effects >= CHIP_HEIGHT && shares.sends >= sends as f32 * 15.0 + 14.0);
            if (effects, sends) == (5, 0) || height > HEIGHT {
                assert!(shares.effects >= effects as f32 * LINE);
            }
            let height = height - 2.0 * MARGIN - SCROLL_BAR_HEIGHT;
            let strip = Rect::from_min_size(pos2(10.0, 20.0), vec2(STRIP_WIDTH, height));
            let rows = Rows::new(strip, shares);
            let parts = [
                rows.color,
                rows.header,
                rows.plugin,
                rows.instrument,
                rows.sends,
                rows.pan,
                rows.fader,
                rows.levels,
                rows.side,
                rows.field,
                rows.output,
            ];
            for (index, part) in parts.iter().enumerate() {
                assert!(part.is_positive() && strip.contains_rect(*part), "{index}");
                for other in &parts[..index] {
                    let common = part.intersect(*other);
                    assert!(!common.is_positive(), "{index}: {part} and {other}");
                }
            }
            let (buttons, speaker) = rows.buttons();
            assert!(speaker.is_some() || strip.height() < 260.0 || height > HEIGHT);
            for button in buttons {
                assert!(rows.side.contains_rect(button));
                // Still large enough to be hit.
                assert!(
                    button.width() >= 13.0 && button.height() >= 12.0,
                    "{button}"
                );
            }
        }
    }
}
