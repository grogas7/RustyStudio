//! The automation lanes below tracks, buses and the master, and their editor.
//!
//! A lane shows one parameter at a time. A double click adds a point, dragging moves it, and a
//! right click deletes it. Which lanes are open, and which parameter they show, only matters to
//! the UI. The points themselves are in the [`Arrangement`], and every gesture is an
//! [`EditCommand`], so it can be undone.
//!
//! Each lane has a mode, which decides whether the movements of faders are recorded to it, see
//! [`rustystudio_core::automation`]. While that happens, the lane is red and shows what has been written so
//! far, which comes from the control thread. Nobody can work on its points in the meantime.

use std::collections::{BTreeMap, BTreeSet};

use egui::{
    Align2, Button, Color32, CursorIcon, FontId, Id, Popup, Pos2, Rangef, Rect, RichText, Role,
    ScrollArea, Sense, Shape, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use rustystudio_core::arrangement::{Arrangement, Track};
use rustystudio_core::automation::{
    AutomationLane, AutomationMode, AutomationPoint, AutomationTarget,
};
use rustystudio_core::edit::EditCommand;
use rustystudio_core::instrument::{InstrumentKind, plugin_param_id};
use rustystudio_core::message::AudioCommand;
use rustystudio_core::mixer::{PluginPlace, StripId, gain_to_db};
use rustystudio_core::plugin::ParamInfo;

use crate::action::Action;
use crate::app::ViewState;
use crate::instrument_panel;
use crate::plugin_rack;
use crate::theme::{self, colors, text_on};
use crate::timeline::{COLOR_STRIP, RECORDED_LANE, Scale, drag_origin, paint_grid};
use crate::widgets::icon;

pub(crate) const LANE_HEIGHT: f32 = 72.0;

/// That of the button for the mode.
const MODE_HEIGHT: f32 = 16.0;

/// Between the highest and lowest value and the edges of the lane.
const PADDING: f32 = 6.0;
const POINT_RADIUS: f32 = 4.0;
/// How close the pointer has to be to a point.
const POINT_REACH: f32 = 7.0;

/// What a lane belongs to: a track, a bus, or `None` for the master.
pub(crate) type Owner = Option<StripId>;

/// Which lanes are open, and what is being done to them.
#[derive(Default)]
pub(crate) struct AutomationLanes {
    open: BTreeSet<Owner>,
    /// The parameters that the user has chosen. They are kept while a lane is closed.
    chosen: BTreeMap<Owner, AutomationTarget>,
    drag: Option<PointDrag>,
}

/// A point that is being moved. The arrangement only changes when it is released.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PointDrag {
    target: AutomationTarget,
    index: usize,
    from: AutomationPoint,
    /// Where the pointer has grabbed it.
    origin: Pos2,
}

impl AutomationLanes {
    pub fn is_open(&self, owner: Owner) -> bool {
        self.open.contains(&owner)
    }

    pub fn toggle(&mut self, owner: Owner) {
        if !self.open.remove(&owner) {
            self.open.insert(owner);
        }
    }

    /// Opens the lane of a parameter.
    pub fn open(&mut self, target: AutomationTarget) {
        self.open.insert(target.strip());
        self.chosen.insert(target.strip(), target);
    }

    /// The parameter that a lane shows: the chosen one, or else the first one that is
    /// automated, or the gain.
    pub fn target(&self, owner: Owner, arrangement: &Arrangement) -> AutomationTarget {
        let chosen = self.chosen.get(&owner).copied();
        chosen
            .filter(|target| arrangement.has_target(*target))
            .or_else(|| {
                let mut lanes = arrangement.automation.iter().map(|lane| lane.target);
                lanes.find(|target| target.strip() == owner)
            })
            .unwrap_or_else(|| gain_of(owner))
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn cancel_drag(&mut self) {
        self.drag = None;
    }

    /// Shows a lane in `row`, which goes from the names on the left to the controls on the
    /// right, with the curve in between in `lanes`. Returns whether the user has clicked it.
    #[expect(clippy::too_many_arguments, reason = "the same as for a track")]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        row: Rect,
        lanes: Rangef,
        scale: &Scale,
        view: &ViewState,
        owner: Owner,
        color: egui::Color32,
        commands: &mut Vec<AudioCommand>,
    ) -> bool {
        // Has a layout of its own. What is put into it must not move the rows below.
        let ui = &mut ui.new_child(UiBuilder::new().max_rect(row));
        let arrangement = &view.arrangement;
        let target = self.target(owner, arrangement);
        let area = Rect::from_x_y_ranges(lanes, row.y_range());
        let header = row.with_max_x(lanes.min);
        let controls = row.with_min_x(lanes.max);
        let painter = ui.painter();
        let is_written = view.is_written(target);
        let background = match is_written {
            true => colors()
                .background
                .lerp_to_gamma(colors().red, RECORDED_LANE),
            false => colors().background,
        };
        painter.rect_filled(row, 0.0, colors().panel);
        painter.rect_filled(area, 0.0, background);
        for x in [row.left(), row.right() - COLOR_STRIP] {
            let size = vec2(COLOR_STRIP - 1.0, row.height());
            painter.rect_filled(Rect::from_min_size(pos2(x, row.top()), size), 1.0, color);
        }
        paint_grid(&painter.with_clip_rect(area), area, scale, arrangement);

        self.show_header(ui, header, view, owner, target, commands);
        let lane = view.lane(target);
        let axis = Axis::new(view.range(target), area);
        show_controls(ui, controls, view, target, lane, &axis, commands);
        if let (true, Some(lane)) = (is_written, lane) {
            self.drag = self.drag.filter(|drag| drag.target != target);
            show_written(ui, area, scale, view, lane, &axis);
            return false;
        }
        self.show_curve(ui, area, scale, view, target, lane, &axis, commands)
    }

    /// The name of the parameter, which opens a menu with all others, its value, and the mode of the lane.
    fn show_header(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        view: &ViewState,
        owner: Owner,
        target: AutomationTarget,
        commands: &mut Vec<AudioCommand>,
    ) {
        let area = rect.with_min_x(rect.left() + COLOR_STRIP + 4.0);
        let area = area.shrink2(vec2(0.0, 4.0)).with_max_x(area.right() - 4.0);
        // There is room for everything in the lowest lane. In higher ones, it stays at the top.
        let area = area.with_max_y(area.top() + LANE_HEIGHT - 8.0);
        let mode = area.with_min_y(area.bottom() - MODE_HEIGHT);
        show_mode(ui, mode, view, target, commands);
        let mut top = area.top();
        let painter = ui.painter_at(area);
        let mut line = |text: &str, height: f32| {
            let font = FontId::proportional(11.0);
            let position = pos2(area.left() + 2.0, top + height / 2.0);
            painter.text(
                position,
                Align2::LEFT_CENTER,
                text,
                font,
                colors().weak_text,
            );
            top += height;
        };
        // A track has its own row right above, but a bus does not.
        if let Some(StripId::Bus(_)) = owner {
            line(&owner_name(view, owner), 14.0);
        }
        let selector = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), 18.0));
        top += 19.0;
        let value = view.value_now(target);
        let text = value.map(|value| view.format_value(target, value));
        let font = FontId::proportional(11.0);
        // In the middle of what is left.
        let position = pos2(area.left() + 2.0, (top + mode.top()) / 2.0);
        let anchor = Align2::LEFT_CENTER;
        painter.text(
            position,
            anchor,
            text.unwrap_or_default(),
            font,
            colors().text,
        );

        let name = view.target_name(target);
        let label = RichText::new(format!("{name} {}", icon::OPEN)).size(11.0);
        let button = Button::new(label).truncate().corner_radius(2.0);
        let owner_name = owner_name(view, owner);
        let response = ui
            .put(selector, button)
            .accessible_name(format!("Automated parameter of {owner_name}: {name}"))
            .on_hover_text("Choose the parameter that this lane shows");
        Popup::menu(&response).style(theme::menu_style).show(|ui| {
            if let Some(chosen) = show_parameters(ui, view, owner, Some(target)) {
                self.open(chosen);
            }
        });
    }

    #[expect(clippy::too_many_arguments, reason = "the same as for a track")]
    fn show_curve(
        &mut self,
        ui: &Ui,
        area: Rect,
        scale: &Scale,
        view: &ViewState,
        target: AutomationTarget,
        lane: Option<&AutomationLane>,
        axis: &Axis,
        commands: &mut Vec<AudioCommand>,
    ) -> bool {
        let id = Id::unique("automation").with(target);
        // Catches drags as well, which do nothing here.
        let response = ui.interact(area, id, Sense::click_and_drag());
        let name = format!(
            "Automation of {} of {}",
            view.target_name(target),
            owner_name(view, target.strip())
        );
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
        let mut touched = response.clicked();
        let painter = ui.painter_at(area);
        let Some(lane) = lane.filter(|lane| !lane.points.is_empty()) else {
            show_empty(&painter, area, view, target, axis);
            add_point(&response, scale, view, target, axis, commands);
            return touched;
        };

        // The point that is being moved is already shown in its new place.
        let mut lane = lane.clone();
        let mut dragged = None;
        if let Some(drag) = self.drag.filter(|drag| drag.target == target) {
            let moved = self.moved_point(ui, scale, view, &lane, axis, drag, commands);
            match (moved, lane.points.get_mut(drag.index)) {
                (Some(moved), Some(point)) => {
                    *point = moved;
                    dragged = Some(drag.index);
                }
                // It has been deleted in the meantime.
                _ => self.drag = None,
            }
        }
        let at = |point: &AutomationPoint| pos2(scale.x(point.beat), axis.y(point.value));
        let is_on = lane.mode != AutomationMode::Off;
        let color = match is_on {
            true => colors().accent,
            false => colors().weak_text,
        };
        paint_curve(&painter, area, &lane, color, &at);

        let reach = area.x_range().expand(POINT_REACH);
        for (index, point) in lane.points.iter().enumerate() {
            let center = at(point);
            if !reach.contains(center.x) {
                continue;
            }
            let place = Rect::from_center_size(center, vec2(1.0, 1.0) * 2.0 * POINT_REACH);
            let response = ui
                .interact(place, id.with(index), Sense::click_and_drag())
                .on_hover_and_drag_cursor(CursorIcon::Grab);
            let text = format!(
                "{}, {}",
                format_beat(&view.arrangement, point.beat),
                view.format_value(target, point.value)
            );
            let label = format!("Point {} of {name}: {text}", index + 1);
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
            if let Some(origin) = drag_origin(ui, &response) {
                self.drag = Some(PointDrag {
                    target,
                    index,
                    from: *point,
                    origin,
                });
            }
            let is_dragged = dragged == Some(index);
            paint_point(&painter, center, is_on, is_dragged || response.hovered());
            touched |= response.clicked() || is_dragged;
            if response.secondary_clicked() {
                let command = EditCommand::DeleteAutomationPoint { target, index };
                commands.push(AudioCommand::Edit(command));
            }
            if is_dragged {
                response.show_tooltip_text(text);
            } else {
                response.on_hover_text(format!("{text}\nDrag to move, right-click to delete"));
            }
        }
        add_point(&response, scale, view, target, axis, commands);
        touched
    }

    /// Where the point is that is being moved. Sends the command once it is released.
    #[expect(clippy::too_many_arguments, reason = "all of these say where")]
    fn moved_point(
        &mut self,
        ui: &Ui,
        scale: &Scale,
        view: &ViewState,
        lane: &AutomationLane,
        axis: &Axis,
        drag: PointDrag,
        commands: &mut Vec<AudioCommand>,
    ) -> Option<AutomationPoint> {
        lane.points.get(drag.index)?;
        let (pointer, released) = ui.input(|input| {
            let pointer = &input.pointer;
            (pointer.latest_pos(), !pointer.primary_down())
        });
        let pointer = pointer?;
        let distance = scale.beat(pointer.x) - scale.beat(drag.origin.x);
        let beat = if (pointer.x - drag.origin.x).abs() < 1.0 {
            drag.from.beat
        } else {
            let arrangement = &view.arrangement;
            arrangement.snapped_from(drag.from.beat, drag.from.beat + distance)
        };
        // Moving it sideways leaves the value exactly as it is.
        let value = if (pointer.y - drag.origin.y).abs() < 1.0 {
            drag.from.value
        } else {
            axis.value(axis.y(drag.from.value) + pointer.y - drag.origin.y)
        };
        let moved = AutomationPoint {
            beat: lane.limited_beat(drag.index, beat.max(0.0)),
            value,
        };
        if released {
            self.drag = None;
            if moved != drag.from {
                commands.push(AudioCommand::Edit(EditCommand::MoveAutomationPoint {
                    target: drag.target,
                    index: drag.index,
                    beat: moved.beat,
                    value: moved.value,
                }));
            }
        }
        Some(moved)
    }
}

/// A double click next to all points adds one.
fn add_point(
    response: &egui::Response,
    scale: &Scale,
    view: &ViewState,
    target: AutomationTarget,
    axis: &Axis,
    commands: &mut Vec<AudioCommand>,
) {
    if response.double_clicked()
        && view.range(target).is_some()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let beat = view.arrangement.snapped(scale.beat(pointer.x).max(0.0));
        let value = axis.value(pointer.y);
        let is_new = view.arrangement.lane(target).is_none();
        let mode = view.automation_mode;
        commands.push(AudioCommand::Edit(match mode {
            // A new lane gets the mode that the user has chosen for these.
            mode if is_new && mode != AutomationMode::default() => EditCommand::PutAutomationLane {
                lane: AutomationLane {
                    points: vec![AutomationPoint { beat, value }],
                    mode,
                    ..AutomationLane::new(target)
                },
            },
            _ => EditCommand::AddAutomationPoint {
                target,
                beat,
                value,
            },
        }));
    }
}

fn gain_of(owner: Owner) -> AutomationTarget {
    owner.map_or(AutomationTarget::MasterGain, AutomationTarget::gain)
}

fn owner_name(view: &ViewState, owner: Owner) -> String {
    let name = owner.map(|strip| view.arrangement.strip_name(strip));
    name.map_or("Master", Option::unwrap_or_default).to_owned()
}

/// Which values are where in a lane.
struct Axis {
    min: f64,
    max: f64,
    top: f32,
    bottom: f32,
    /// Whether only whole numbers are valid.
    stepped: bool,
    logarithmic: bool,
}

impl Axis {
    fn new(range: Option<ParamRange>, area: Rect) -> Self {
        let ParamRange {
            min,
            max,
            stepped,
            logarithmic,
        } = range.unwrap_or_default();
        Self {
            min,
            // Some plugins have parameters with only one value.
            max: if max > min { max } else { min + 1.0 },
            top: area.top() + PADDING,
            bottom: area.bottom() - PADDING,
            stepped,
            logarithmic,
        }
    }

    fn y(&self, value: f64) -> f32 {
        let part = if self.logarithmic {
            (value / self.min).ln() / (self.max / self.min).ln()
        } else {
            (value - self.min) / (self.max - self.min)
        };
        egui::lerp(self.bottom..=self.top, (part as f32).clamp(0.0, 1.0))
    }

    /// The value at a height. Rounded to as many decimals as can be told apart, and to zero if
    /// that is close, because it is what one looks for the most.
    fn value(&self, y: f32) -> f64 {
        let part = f64::from((self.bottom - y) / (self.bottom - self.top)).clamp(0.0, 1.0);
        if part <= 0.0 {
            return self.min;
        } else if part >= 1.0 {
            return self.max;
        }
        if self.logarithmic {
            // Three digits are as many as can be told apart.
            let value = self.min * (self.max / self.min).powf(part);
            let digits = 10.0_f64.powf(2.0 - value.log10().floor());
            return ((value * digits).round() / digits).clamp(self.min, self.max);
        }
        let range = self.max - self.min;
        let value = self.min + part * range;
        if self.stepped {
            return value.round();
        }
        let per_point = range / f64::from(self.bottom - self.top);
        if value.abs() < 0.75 * per_point && self.min < 0.0 {
            return 0.0;
        }
        let digits = 10.0_f64.powf(-(range / 1000.0).log10().ceil());
        ((value * digits).round() / digits).clamp(self.min, self.max)
    }
}

/// The values that a parameter can have.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ParamRange {
    pub min: f64,
    pub max: f64,
    /// Whether only whole numbers are valid.
    pub stepped: bool,
    /// Whether equal ratios are equally far apart. All values are above zero then.
    pub logarithmic: bool,
}

impl Default for ParamRange {
    fn default() -> Self {
        Self {
            min: 0.0,
            max: 1.0,
            stepped: false,
            logarithmic: false,
        }
    }
}

/// Opens the lane of a parameter. For the windows with parameters, in front of each of them.
pub(crate) fn automation_button(
    ui: &mut Ui,
    view: &ViewState,
    target: AutomationTarget,
    name: &str,
    actions: &mut Vec<Action>,
) {
    let is_written = view.is_written(target);
    let text = match is_written {
        true => RichText::new("A").color(text_on(colors().red)),
        false => RichText::new("A"),
    };
    let mut button = Button::new(text).selected(view.is_automated(target));
    if is_written {
        button = button.fill(colors().red);
    }
    if ui
        .add(button)
        .accessible_name(format!("Automation of {name}"))
        .on_hover_text("Shows the automation of this parameter in the timeline")
        .clicked()
    {
        actions.push(Action::ShowAutomation(target));
    }
}

/// What the panels want to know about automation.
impl ViewState {
    /// The lane of a parameter as it is shown: while it is being written, with what is there so far.
    pub fn lane(&self, target: AutomationTarget) -> Option<&AutomationLane> {
        let mut written = self.written.iter();
        let written = written.find(|lane| lane.target == target);
        written.or_else(|| self.arrangement.lane(target))
    }

    /// The mode of a parameter, whether it has a lane or not.
    pub fn mode_of(&self, target: AutomationTarget) -> AutomationMode {
        let lane = self.lane(target);
        lane.map_or(self.automation_mode, |lane| lane.mode)
    }

    /// Whether a parameter is being written to its lane right now. Its value is the one that the user has set
    /// then.
    pub fn is_written(&self, target: AutomationTarget) -> bool {
        // The control thread takes a moment to say so.
        let begins =
            self.touched == Some(target) && self.telemetry.playing && self.mode_of(target).writes();
        begins || self.written.iter().any(|lane| lane.target == target)
    }

    /// Whether a parameter follows automation while playing.
    pub fn is_automated(&self, target: AutomationTarget) -> bool {
        let lane = self.arrangement.lane(target);
        lane.is_some_and(AutomationLane::is_active)
    }

    /// Whether any parameter of an effect does.
    pub fn has_automated_params(&self, place: PluginPlace) -> bool {
        let mut lanes = self.arrangement.automation.iter();
        lanes.any(|lane| lane.target.is_param_of(place) && lane.is_active())
    }

    /// Whether any parameter of the instrument of a track does.
    pub fn has_automated_instrument(&self, track_id: u64) -> bool {
        let mut lanes = self.arrangement.automation.iter();
        lanes.any(|lane| lane.target.is_of_instrument(track_id) && lane.is_active())
    }

    /// The value that automation gives a parameter right now. `None` if it does not, if nothing is playing,
    /// or if it is being written.
    pub fn automated_value(&self, target: AutomationTarget) -> Option<f64> {
        if self.is_written(target) {
            return None;
        }
        let lane = self.arrangement.lane(target)?;
        let applies = self.telemetry.playing && lane.is_active();
        applies.then(|| lane.value_at(self.playhead())).flatten()
    }

    /// The value from automation, or else the one that the user has set.
    fn value_now(&self, target: AutomationTarget) -> Option<f64> {
        self.automated_value(target)
            .or_else(|| self.manual_value(target))
    }

    fn manual_value(&self, target: AutomationTarget) -> Option<f64> {
        let arrangement = &self.arrangement;
        Some(match target {
            AutomationTarget::MasterGain => gain_to_db(arrangement.master.gain).into(),
            AutomationTarget::TrackGain(id) => gain_to_db(arrangement.track(id)?.gain).into(),
            AutomationTarget::TrackPan(id) => arrangement.track(id)?.pan.into(),
            AutomationTarget::TrackSendLevel { track_id, bus_id } => {
                let send = arrangement.track(track_id)?.send(bus_id)?;
                send.level_db.into()
            }
            AutomationTarget::BusGain(id) => arrangement.bus(id)?.gain_db.into(),
            AutomationTarget::BusPan(id) => arrangement.bus(id)?.pan.into(),
            AutomationTarget::TrackPluginParam { .. } | AutomationTarget::BusPluginParam { .. } => {
                self.param_info(target)?.current
            }
            AutomationTarget::InstrumentParam { track_id, param_id } => {
                match self.param_info(target) {
                    Some(param) => param.current,
                    None => arrangement.track(track_id)?.instrument_param(param_id)?,
                }
            }
        })
    }

    /// What a plugin says about a parameter, whether it is an effect or an instrument.
    fn param_info(&self, target: AutomationTarget) -> Option<&ParamInfo> {
        if let Some((track_id, place)) = target.instrument_plugin_param() {
            let plugin = self
                .loaded_plugins
                .get(&StripId::Instrument(track_id).into())?;
            return plugin.params.get(place);
        }
        let (place, param_id) = target.plugin_param()?;
        let params = &self.loaded_plugins.get(&place)?.params;
        params.iter().find(|param| param.id == param_id)
    }

    /// `None` if the plugin does not have the parameter, or not yet.
    fn range(&self, target: AutomationTarget) -> Option<ParamRange> {
        if let Some((min, max)) = target.range() {
            let info = target.instrument_param();
            return Some(ParamRange {
                min,
                max,
                stepped: info.is_some_and(|info| info.stepped),
                logarithmic: info.is_some_and(|info| info.logarithmic),
            });
        }
        let info = self.param_info(target)?;
        Some(ParamRange {
            min: info.min,
            max: info.max,
            stepped: info.stepped,
            logarithmic: false,
        })
    }

    /// The name of a parameter, without the track or bus that it belongs to.
    fn target_name(&self, target: AutomationTarget) -> String {
        match target {
            AutomationTarget::MasterGain
            | AutomationTarget::TrackGain(_)
            | AutomationTarget::BusGain(_) => "Gain".into(),
            AutomationTarget::TrackPan(_) | AutomationTarget::BusPan(_) => "Pan".into(),
            AutomationTarget::TrackSendLevel { bus_id, .. } => {
                let name = self.arrangement.strip_name(StripId::Bus(bus_id));
                format!("Send to {}", name.unwrap_or_default())
            }
            AutomationTarget::TrackPluginParam { param_id, .. }
            | AutomationTarget::BusPluginParam { param_id, .. } => {
                let name = match self.param_info(target).map(|info| info.name.trim()) {
                    Some(name) if !name.is_empty() => name.to_owned(),
                    _ => format!("Parameter {param_id}"),
                };
                match target
                    .plugin_param()
                    .and_then(|(place, _)| self.which_effect(place))
                {
                    Some(effect) => format!("{name} ({effect})"),
                    None => name,
                }
            }
            // Tracks have a gain as well.
            AutomationTarget::InstrumentParam { track_id, param_id } => {
                if let Some((_, place)) = target.instrument_plugin_param() {
                    let track = self.arrangement.track(track_id);
                    let instrument = track.and_then(Track::instrument_name).unwrap_or_default();
                    return match self.param_info(target).map(|info| info.name.trim()) {
                        Some(name) if !name.is_empty() => format!("{instrument} {name}"),
                        _ => format!("{instrument} parameter {}", place + 1),
                    };
                }
                match InstrumentKind::of_param(param_id) {
                    Some((kind, info)) => format!("{} {}", kind.short_name(), info.name),
                    None => format!("Parameter {param_id}"),
                }
            }
        }
    }

    /// Tells an effect apart from the others on its track or bus, which can be the same plugin. `None` if
    /// there are no others.
    fn which_effect(&self, place: PluginPlace) -> Option<String> {
        let effects = self.arrangement.effects(place.strip);
        let index = effects
            .iter()
            .position(|effect| effect.slot == place.slot)?;
        let name = &effects[index].plugin.name;
        (effects.len() > 1).then(|| format!("{}. {name}", index + 1))
    }

    fn format_value(&self, target: AutomationTarget, value: f64) -> String {
        match target {
            AutomationTarget::MasterGain
            | AutomationTarget::TrackGain(_)
            | AutomationTarget::BusGain(_)
            | AutomationTarget::TrackSendLevel { .. } => {
                let silent = target.range().is_some_and(|(min, _)| value <= min);
                if silent {
                    "silent".into()
                } else {
                    format!("{value:+.1} dB")
                }
            }
            AutomationTarget::TrackPan(_) | AutomationTarget::BusPan(_) => {
                let percent = (value.abs() * 100.0).round();
                match value {
                    pan if pan < 0.0 => format!("{percent}% left"),
                    pan if pan > 0.0 => format!("{percent}% right"),
                    _ => "centre".into(),
                }
            }
            AutomationTarget::TrackPluginParam { .. } | AutomationTarget::BusPluginParam { .. } => {
                match self.range(target) {
                    Some(range) if range.stepped => format!("{value:.0}"),
                    _ => format!("{value:.3}"),
                }
            }
            AutomationTarget::InstrumentParam { .. } => {
                if let Some(param) = self.param_info(target) {
                    return plugin_rack::format_value(param, value);
                }
                let info = target.instrument_param();
                info.map_or(String::new(), |info| instrument_panel::format(info, value))
            }
        }
    }
}

/// A place in time as `bar.beat`, both counted from 1, with a fraction if there is one.
pub(crate) fn format_beat(arrangement: &Arrangement, beat: f64) -> String {
    let per_bar = arrangement.beats_per_bar();
    // Without the small addition, rounding could show the end of the bar before.
    let bar = ((beat + 1e-6) / per_bar).floor();
    let rest = (beat - bar * per_bar).max(0.0) + 1.0;
    let rest = format!("{rest:.2}");
    let rest = rest.trim_end_matches('0').trim_end_matches('.');
    format!("Bar {}.{rest}", bar as u64 + 1)
}

/// The parameters of a track, a bus or the master to choose from. Returns the one that the
/// user has clicked.
pub(crate) fn show_parameters(
    ui: &mut Ui,
    view: &ViewState,
    owner: Owner,
    current: Option<AutomationTarget>,
) -> Option<AutomationTarget> {
    ui.set_min_width(150.0);
    let mut chosen = None;
    let mut entry = |ui: &mut Ui, target: AutomationTarget| {
        let mark = if view.is_automated(target) {
            icon::DOT
        } else {
            ""
        };
        let name = view.target_name(target);
        let button = Button::new(name).shortcut_text(mark);
        if ui.add(button.selected(current == Some(target))).clicked() {
            chosen = Some(target);
        }
    };
    entry(ui, gain_of(owner));
    let strip = owner?;
    entry(ui, AutomationTarget::pan(strip));
    if let StripId::Track(track_id) = strip
        && let Some(track) = view.arrangement.track(track_id)
    {
        for send in &track.sends {
            let bus_id = send.bus_id;
            entry(ui, AutomationTarget::TrackSendLevel { track_id, bus_id });
        }
    }
    if let StripId::Track(track_id) = strip
        && let Some(track) = view.arrangement.track(track_id)
        && let Some(instrument) = track.instrument
    {
        ui.separator();
        ui.weak(track.instrument_name().unwrap_or_default());
        if let Some(plugin) = view
            .loaded_plugins
            .get(&StripId::Instrument(track_id).into())
        {
            list_params(ui, plugin.params.len(), |ui, place| {
                if let Some(param_id) = plugin_param_id(place) {
                    entry(ui, AutomationTarget::InstrumentParam { track_id, param_id });
                }
            });
        }
        for info in instrument.params() {
            let param_id = info.id;
            entry(ui, AutomationTarget::InstrumentParam { track_id, param_id });
        }
    }
    for effect in view.arrangement.effects(strip) {
        let place = PluginPlace::new(strip, effect.slot);
        if let Some(plugin) = view.loaded_plugins.get(&place) {
            ui.separator();
            ui.weak(&plugin.descriptor.name);
            list_params(ui, plugin.params.len(), |ui, index| {
                if let Some(param) = plugin.params.get(index) {
                    entry(ui, AutomationTarget::param(place, param.id));
                }
            });
        }
    }
    chosen
}

/// Lists the parameters of a plugin, given their places. Some plugins have thousands of them, so only
/// the visible ones are laid out.
fn list_params(ui: &mut Ui, count: usize, mut show: impl FnMut(&mut Ui, usize)) {
    let height = ui.spacing().interact_size.y;
    let list = ScrollArea::vertical()
        .id_salt(ui.next_auto_id())
        .max_height(12.0 * height);
    list.show_rows(ui, height, count, |ui, places| {
        for place in places {
            ui.push_id(place, |ui| show(ui, place));
        }
    });
}

/// On the right: the range of the values, whether the lane is being written, and a button to clear it.
fn show_controls(
    ui: &mut Ui,
    rect: Rect,
    view: &ViewState,
    target: AutomationTarget,
    lane: Option<&AutomationLane>,
    axis: &Axis,
    commands: &mut Vec<AudioCommand>,
) {
    let painter = ui.painter();
    for (value, y, anchor) in [
        (axis.max, rect.top() + 3.0, Align2::LEFT_TOP),
        (axis.min, rect.bottom() - 3.0, Align2::LEFT_BOTTOM),
    ] {
        let text = view.format_value(target, value);
        let position = pos2(rect.left() + 6.0, y);
        let font = FontId::proportional(10.0);
        painter.text(position, anchor, text, font, colors().weak_text);
    }
    let Some(lane) = lane else {
        return;
    };
    let name = format!(
        "{} of {}",
        view.target_name(target),
        owner_name(view, target.strip())
    );
    let left = rect.left() + 84.0;
    let middle = rect.center().y;
    if view.is_written(target) {
        let center = pos2(left + 5.0, middle);
        painter.circle_filled(center, 4.0, colors().red);
        let font = FontId::proportional(11.0);
        let position = center + vec2(9.0, 0.0);
        let anchor = Align2::LEFT_CENTER;
        painter.text(position, anchor, "Writing", font, colors().red);
        return;
    }
    let clear = Rect::from_min_size(pos2(left, middle - 10.0), vec2(48.0, 20.0));
    let button = Button::new(RichText::new("Clear").size(11.0));
    if ui
        .put(clear, button)
        .accessible_name(format!("Clear the automation of {name}"))
        .on_hover_text(match lane.points.is_empty() {
            true => "Forgets the mode of this lane",
            false => "Removes all points",
        })
        .clicked()
    {
        commands.push(AudioCommand::Edit(match lane.mode.writes() {
            // Ready to be written again. Without any points, the lane goes as a whole.
            true if !lane.points.is_empty() => EditCommand::PutAutomationLane {
                lane: AutomationLane {
                    points: Vec::new(),
                    ..lane.clone()
                },
            },
            _ => EditCommand::ClearAutomationLane { target },
        }));
    }
}

/// What a mode does, for the menus that offer them.
pub(crate) fn describe(mode: AutomationMode) -> &'static str {
    match mode {
        AutomationMode::Off => "The curve does nothing",
        AutomationMode::Read => "The parameter follows the curve while playing",
        AutomationMode::Touch => {
            "Like Read, but records the control while you drag it. The curve takes over again when you \
             let go"
        }
        AutomationMode::Latch => {
            "Records from the first movement of the control on, until playback stops"
        }
        AutomationMode::Write => {
            "Records all the time while playing, even if you do not move the control. This replaces what \
             was there"
        }
    }
}

/// Lists all modes. Returns the one that the user has clicked.
pub(crate) fn choose_mode(ui: &mut Ui, current: AutomationMode) -> Option<AutomationMode> {
    let mut chosen = None;
    for mode in AutomationMode::ALL {
        let button = Button::new(mode.label()).selected(mode == current);
        if ui.add(button).on_hover_text(describe(mode)).clicked() {
            chosen = Some(mode);
        }
    }
    chosen
}

/// The mode of a lane, which opens a menu with all others.
fn show_mode(
    ui: &mut Ui,
    rect: Rect,
    view: &ViewState,
    target: AutomationTarget,
    commands: &mut Vec<AudioCommand>,
) {
    let mode = view.mode_of(target);
    let mut text = RichText::new(format!("{} {}", mode.label(), icon::OPEN)).size(10.5);
    let mut fill = None;
    if view.is_written(target) {
        text = text.color(text_on(colors().red));
        fill = Some(colors().red);
    } else if view.lane(target).is_none() {
        // It is only the one that new lanes get.
        text = text.color(colors().weak_text);
    }
    let mut button = Button::new(text).corner_radius(2.0);
    if let Some(fill) = fill {
        button = button.fill(fill);
    }
    let name = view.target_name(target);
    let owner = owner_name(view, target.strip());
    let label = mode.label();
    ui.spacing_mut().interact_size.y = rect.height();
    let response = ui
        .put(rect, button)
        .accessible_name(format!("Automation mode of {name} of {owner}: {label}"))
        .on_hover_text(format!("Automation mode: {label}\n{}", describe(mode)));
    Popup::menu(&response).style(theme::menu_style).show(|ui| {
        ui.set_min_width(90.0);
        if let Some(mode) = choose_mode(ui, mode) {
            let command = EditCommand::SetAutomationMode { target, mode };
            commands.push(AudioCommand::Edit(command));
        }
    });
}

/// The curve while it is being written. There is nothing to click on.
fn show_written(
    ui: &Ui,
    area: Rect,
    scale: &Scale,
    view: &ViewState,
    lane: &AutomationLane,
    axis: &Axis,
) {
    let name = format!(
        "Automation of {} of {}, being written",
        view.target_name(lane.target),
        owner_name(view, lane.target.strip())
    );
    let id = Id::unique("automation").with(lane.target);
    ui.interact(area, id, Sense::hover())
        .widget_info(|| WidgetInfo::labeled(Role::Label, true, &name));
    let at = |point: &AutomationPoint| pos2(scale.x(point.beat), axis.y(point.value));
    paint_curve(&ui.painter_at(area), area, lane, colors().red, &at);
}

/// What a lane shows that does not have any points yet.
fn show_empty(
    painter: &egui::Painter,
    area: Rect,
    view: &ViewState,
    target: AutomationTarget,
    axis: &Axis,
) {
    let text = match view.range(target) {
        Some(_) => match view.mode_of(target) {
            AutomationMode::Off | AutomationMode::Read => "Double-click to add a point",
            AutomationMode::Touch | AutomationMode::Latch => {
                "Play and move the control to record it"
            }
            // Only once there is a lane, like for all others.
            AutomationMode::Write if view.lane(target).is_some() => "Play to record it",
            AutomationMode::Write => "Play and move the control to record it",
        },
        None => "The plugin does not have this parameter",
    };
    if let Some(value) = view.manual_value(target) {
        let color = colors().weak_text.gamma_multiply(0.6);
        painter.hline(area.x_range(), axis.y(value), (1.0, color));
    }
    let font = FontId::proportional(11.0);
    let anchor = Align2::CENTER_CENTER;
    painter.text(area.center(), anchor, text, font, colors().weak_text);
}

/// The curve goes on at the same height before the first and after the last point.
fn paint_curve(
    painter: &egui::Painter,
    area: Rect,
    lane: &AutomationLane,
    color: Color32,
    at: &impl Fn(&AutomationPoint) -> Pos2,
) {
    let (Some(first), Some(last)) = (lane.points.first(), lane.points.last()) else {
        return;
    };
    let mut line = vec![pos2(area.left().min(at(first).x), at(first).y)];
    line.extend(lane.points.iter().map(at));
    line.push(pos2(area.right().max(at(last).x), at(last).y));
    painter.add(Shape::line(line, Stroke::new(1.75, color)));
}

fn paint_point(painter: &egui::Painter, center: Pos2, enabled: bool, lit: bool) {
    let color = match (enabled, lit) {
        (_, true) => colors().strong_text,
        (true, false) => colors().accent,
        (false, false) => colors().weak_text,
    };
    let outline = if lit {
        colors().accent
    } else {
        colors().background
    };
    painter.circle(center, POINT_RADIUS, color, Stroke::new(1.5, outline));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heights_convert_to_values_and_back() {
        let area = Rect::from_min_size(pos2(0.0, 100.0), vec2(100.0, LANE_HEIGHT));
        let axis = |min, max, stepped| {
            let range = ParamRange {
                min,
                max,
                stepped,
                logarithmic: false,
            };
            Axis::new(Some(range), area)
        };
        let gain = axis(-60.0, 6.0206, false);
        assert_eq!(gain.y(-60.0), area.bottom() - PADDING);
        assert_eq!(gain.y(99.0), area.top() + PADDING);
        assert_eq!((gain.value(0.0), gain.value(999.0)), (6.0206, -60.0));
        for value in [-48.0, -12.0, -3.5, 0.0, 6.0] {
            assert!((gain.value(gain.y(value)) - value).abs() < 0.06);
        }
        // A tenth of a decibel is enough, and zero is easy to hit.
        let value = gain.value(gain.y(-20.0) + 0.3);
        assert!((value * 10.0 - (value * 10.0).round()).abs() < 1e-9);
        assert_eq!(gain.value(gain.y(0.0) + 0.7), 0.0);
        assert_eq!(axis(-1.0, 1.0, false).value(area.center().y - 0.5), 0.0);

        let mode = axis(0.0, 3.0, true);
        assert_eq!(mode.value(mode.y(1.8)), 2.0);
        // Close to zero, but that is nothing special here.
        let normal = axis(0.0, 1.0, false);
        assert!(normal.value(normal.y(0.01)) > 0.0);
        // A parameter with a single value.
        assert_eq!(axis(2.0, 2.0, false).value(area.bottom()), 2.0);

        // A frequency: every octave, and every factor of ten, has the same height.
        let cutoff = Axis::new(
            Some(ParamRange {
                min: 20.0,
                max: 20_000.0,
                stepped: false,
                logarithmic: true,
            }),
            area,
        );
        assert!((cutoff.y(200.0) - egui::lerp(cutoff.bottom..=cutoff.top, 1.0 / 3.0)).abs() < 1e-3);
        for value in [20.0, 55.5, 440.0, 2_000.0, 20_000.0] {
            let found = cutoff.value(cutoff.y(value));
            assert!((found / value - 1.0).abs() < 0.005, "{found}");
        }
        assert_eq!((cutoff.value(0.0), cutoff.value(999.0)), (20_000.0, 20.0));
    }

    #[test]
    fn beats_are_shown_with_their_bar() {
        let arrangement = Arrangement::default();
        for (beat, text) in [
            (0.0, "Bar 1.1"),
            (5.0, "Bar 2.2"),
            (5.5, "Bar 2.2.5"),
            (8.0 - 1e-9, "Bar 3.1"),
        ] {
            assert_eq!(format_beat(&arrangement, beat), text);
        }
    }

    #[test]
    fn lanes_remember_what_they_show() {
        use AutomationTarget::{MasterGain, TrackGain, TrackPan};
        let mut lanes = AutomationLanes::default();
        let mut arrangement = Arrangement::default();
        arrangement.add_track(1);
        arrangement.add_track(2);
        let track = |id| Some(StripId::Track(id));
        assert_eq!(lanes.target(None, &arrangement), MasterGain);
        assert_eq!(lanes.target(track(1), &arrangement), TrackGain(1));
        // The one that is automated already is the most interesting.
        let add = EditCommand::AddAutomationPoint {
            target: TrackPan(1),
            beat: 0.0,
            value: 0.0,
        };
        add.apply(&mut arrangement).unwrap();
        assert_eq!(lanes.target(track(1), &arrangement), TrackPan(1));
        lanes.toggle(track(1));
        lanes.open(TrackGain(1));
        assert!(lanes.is_open(track(1)) && !lanes.is_open(track(2)) && !lanes.is_open(None));
        lanes.toggle(track(1));
        assert!(!lanes.is_open(track(1)));
        assert_eq!(lanes.target(track(1), &arrangement), TrackGain(1));

        // Something that does not exist any more, like a send that has been removed.
        lanes.open(AutomationTarget::TrackSendLevel {
            track_id: 2,
            bus_id: 1,
        });
        assert!(lanes.is_open(track(2)));
        assert_eq!(lanes.target(track(2), &arrangement), TrackGain(2));
    }
}
