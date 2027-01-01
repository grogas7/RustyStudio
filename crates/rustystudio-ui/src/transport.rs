//! The bar at the bottom: play or pause, record, stop, loop, tempo and position, and the mode of automation.

use egui::{
    Align, Align2, Area, Color32, ComboBox, DragValue, FontId, Frame, Id, Label, Layout, Margin,
    Order, Rect, Response, RichText, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo,
    vec2,
};
use rustystudio_core::arrangement::{
    Arrangement, MAX_BPM, MIN_BPM, TimeSelection, Track, samples_to_beats,
};
use rustystudio_core::edit::EditCommand;
use rustystudio_core::message::AudioCommand;

use crate::app::ViewState;
use crate::automation::{choose_mode, describe};
use crate::editor::set_loop_range;
use crate::icons::{self, Icon};
use crate::theme::{colors, text_on};

pub(crate) const HEIGHT: f32 = 44.0;

const BUTTON_WIDTH: f32 = 52.0;
const BUTTON_HEIGHT: f32 = 32.0;
const DISPLAY_WIDTH: f32 = 216.0;

/// How long a hint stays, in seconds. Enough to read it twice.
const HINT_TIME: f64 = 6.0;

/// What recording needs.
const NO_PORTS: &str = "No MIDI input ports found on this system.";
const NO_INPUT: &str = "No MIDI input selected. Choose a port in Settings > MIDI Devices.";
const NOTHING_ARMED: &str = "No track is armed with audio or MIDI input. \
    Choose the input next to R, below the name of a track, and click R to arm it.";
const NO_AUDIO_INPUT: &str =
    "No audio input selected. Choose a device in Settings > Audio Devices.";
const NO_DRIVER_INPUT: &str = "The ASIO driver has no audio input, see Settings > Audio Devices.";

/// The place for how long the recording is, to the left of the buttons.
const ELAPSED_WIDTH: f32 = 120.0;

/// Tells the user for a while what is missing for recording.
#[derive(Default)]
pub(crate) struct RecordHint {
    text: String,
    /// In the time of egui.
    until: f64,
}

/// `selection` is the time that is selected in the timeline.
pub(crate) fn show(
    ui: &mut Ui,
    view: &ViewState,
    selection: Option<TimeSelection>,
    hint: &mut RecordHint,
    commands: &mut Vec<AudioCommand>,
) {
    let telemetry = &view.telemetry;
    let spacing = ui.spacing().item_spacing.x;
    let width = 4.0 * (BUTTON_WIDTH + spacing) + 12.0 + DISPLAY_WIDTH;
    ui.horizontal_centered(|ui| {
        let room = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.add_space(room);
        if telemetry.recording && room >= ELAPSED_WIDTH {
            show_elapsed(ui, telemetry.recorded_samples, telemetry.sample_rate);
        }
        commands.extend(play_button(ui, telemetry.playing));
        commands.extend(record_button(ui, view, hint));
        let stop = button(ui, "Stop", icons::stop, colors().text, None);
        let hint = "Goes back to the start, or to that of the loop if it is on";
        if stop.on_hover_text(hint).clicked() {
            commands.push(AudioCommand::Stop);
        }
        let looping = Some((telemetry.looping, colors().accent));
        if button(ui, "Loop", icons::repeat, colors().text, looping).clicked() {
            let range = view.arrangement.loop_range;
            commands.extend(toggle_loop(telemetry.looping, range, selection));
        }
        ui.add_space(12.0);
        let display = display(ui, view, commands);
        // To the right of everything that is in the middle of the bar.
        let rest = ui.max_rect().with_min_x(display.right() + 14.0);
        let layout = Layout::left_to_right(Align::Center);
        ui.scope_builder(UiBuilder::new().max_rect(rest).layout(layout), |ui| {
            show_automation_mode(ui, view, commands);
        });
    });
}

/// Starts playback, or pauses it where it is, like the space key. Which of them depends on what the
/// engine does, so it is right as well if that was started in another way.
fn play_button(ui: &mut Ui, playing: bool) -> Option<AudioCommand> {
    let (name, icon, command, hint): (_, Icon, _, _) = if playing {
        let hint = "Stays where it is, and ends any recording (Space)";
        ("Pause", icons::pause, AudioCommand::Pause, hint)
    } else {
        let hint = "Plays from the playhead (Space)";
        ("Play", icons::play, AudioCommand::Play, hint)
    };
    let state = Some((playing, colors().green));
    let response = button(ui, name, icon, colors().green, state);
    response.on_hover_text(hint).clicked().then_some(command)
}

/// What happens when the user moves a control that has no automation yet.
fn show_automation_mode(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    let mode = view.automation_mode;
    let mut text = RichText::new(mode.label());
    if mode.writes() {
        text = text.color(colors().red);
    }
    ui.label("Automation");
    let hint = format!(
        "{}: {}.\nThis is for parameters without automation, and for new lanes. Each lane has a mode of \
         its own.",
        mode.label(),
        describe(mode)
    );
    ComboBox::from_id_salt("automation mode")
        .selected_text(text)
        .width(64.0)
        .show_ui(ui, |ui| {
            if let Some(chosen) = choose_mode(ui, mode).filter(|chosen| *chosen != mode) {
                commands.push(AudioCommand::SetAutomationMode(chosen));
            }
        })
        .response
        .accessible_name("Automation mode")
        .on_hover_text(hint);
}

/// How long the recording is so far. Takes no space, so that the buttons stay where they are.
fn show_elapsed(ui: &Ui, samples: usize, sample_rate: u32) {
    let right = ui.next_widget_position() - vec2(14.0, 0.0);
    let time = format_time(samples, sample_rate);
    // Tenths of a second are enough.
    let time = time.get(..time.len() - 2).unwrap_or_default();
    let font = FontId::monospace(14.0);
    let anchor = Align2::RIGHT_CENTER;
    let text = format!("REC {time}");
    let drawn = ui.painter().text(right, anchor, &text, font, colors().red);
    let dot = drawn.left_center() - vec2(10.0, 0.0);
    ui.painter().circle_filled(dot, 4.0, colors().red);
    ui.interact(drawn, ui.scope_id().with("elapsed"), Sense::hover())
        .on_hover_text("How long the recording is")
        .widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
}

/// Whether anything can be recorded, and what to tell the user about what cannot. A track that is armed
/// for something that is not there is left out, and the others are recorded.
fn check_recording(view: &ViewState) -> (bool, String) {
    let tracks = &view.arrangement.tracks;
    let takes_midi = tracks.iter().any(Track::takes_midi);
    let takes_audio = tracks.iter().any(Track::takes_audio);
    let (has_port, has_input) = (view.open_midi_port.is_some(), view.input.is_some());
    let no_ports = view.midi_ports.is_empty();
    if !takes_midi && !takes_audio {
        return (false, NOTHING_ARMED.into());
    }
    let mut hints = Vec::new();
    if takes_midi && !has_port {
        hints.push(if no_ports { NO_PORTS } else { NO_INPUT });
    }
    if takes_audio && !has_input {
        hints.push(match view.driver_inputs() {
            None => NO_AUDIO_INPUT,
            Some(_) => NO_DRIVER_INPUT,
        });
    }
    let (midi, audio) = (takes_midi && has_port, takes_audio && has_input);
    match (midi, audio) {
        (true, false) if takes_audio => hints.push("Only MIDI is recorded."),
        (false, true) if takes_midi => hints.push("Only audio is recorded."),
        _ => {}
    }
    (midi || audio, hints.join(" "))
}

/// Records to all armed tracks. If something is missing for that, it says what.
fn record_button(ui: &mut Ui, view: &ViewState, hint: &mut RecordHint) -> Option<AudioCommand> {
    let recording = view.telemetry.recording;
    let state = Some((recording, colors().red));
    let response = button(ui, "Record", icons::record, colors().red, state);
    let now = ui.input(|input| input.time);
    let mut command = None;
    if response.clicked() {
        hint.text.clear();
        if recording {
            command = Some(AudioCommand::StopRecord);
        } else {
            let (is_possible, text) = check_recording(view);
            command = is_possible.then_some(AudioCommand::StartRecord);
            *hint = RecordHint {
                text,
                until: now + HINT_TIME,
            };
        }
    }
    if !hint.text.is_empty() && now < hint.until {
        show_hint(ui, &hint.text);
    }
    response.on_hover_text(if recording {
        "Ends the recording, which becomes a clip on every track that is recorded. Playback goes on."
    } else {
        "Plays from the playhead, and records MIDI and audio to all armed tracks"
    });
    command
}

/// A message above the bar that is not in the way of anything.
fn show_hint(ui: &Ui, text: &str) {
    let frame = Frame::new()
        .fill(colors().panel)
        .stroke(Stroke::new(1.0, colors().accent))
        .corner_radius(4.0)
        .inner_margin(Margin::symmetric(14, 9));
    Area::new(Id::unique("record hint"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -HEIGHT - 12.0))
        .interactable(false)
        .show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                let text = RichText::new(text).size(14.0).color(colors().strong_text);
                ui.add(Label::new(text).extend());
            });
        });
    ui.ctx().request_repaint();
}

/// Turning the loop on repeats the selected time, or everything if nothing is selected.
/// Turning it off also forgets the range, but not the selection.
fn toggle_loop(
    looping: bool,
    range: Option<TimeSelection>,
    selection: Option<TimeSelection>,
) -> impl Iterator<Item = AudioCommand> {
    let change = if looping {
        range.map(|_| AudioCommand::Edit(EditCommand::ClearLoopRange))
    } else {
        selection.map(set_loop_range)
    };
    change.into_iter().chain([AudioCommand::SetLoop(!looping)])
}

/// A button with an icon in `color`. If it can be on, `state` says whether it is, and which
/// colour the button has then.
fn button(
    ui: &mut Ui,
    name: &str,
    icon: Icon,
    color: Color32,
    state: Option<(bool, Color32)>,
) -> Response {
    let size = vec2(BUTTON_WIDTH, BUTTON_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| match state {
        Some((on, _)) => WidgetInfo::selected(Role::Button, true, on, name),
        None => WidgetInfo::labeled(Role::Button, true, name),
    });
    let stroke = if response.hovered() || response.has_focus() {
        Stroke::new(1.0, colors().accent)
    } else {
        Stroke::NONE
    };
    let (fill, color) = match state {
        Some((true, fill)) => (fill, text_on(fill)),
        _ => (colors().button, color),
    };
    ui.painter()
        .rect(rect, 3.0, fill, stroke, StrokeKind::Inside);
    icon(ui.painter(), rect.center(), 7.0, color);
    response.on_hover_text(name)
}

/// Tempo and time signature on the left, the position in both units on the right. Returns where it is.
fn display(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) -> Rect {
    let arrangement = &view.arrangement;
    let telemetry = &view.telemetry;
    let size = vec2(DISPLAY_WIDTH, HEIGHT - 6.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 3.0, colors().display);
    let (upper, lower) = rect
        .shrink2(vec2(10.0, 3.0))
        .split_top_bottom_at_fraction(0.5);

    let small = FontId::proportional(12.0);
    ui.painter().text(
        upper.left_center(),
        Align2::LEFT_CENTER,
        "BPM",
        small.clone(),
        colors().weak_text,
    );
    let mut bpm = arrangement.bpm;
    let field = Rect::from_min_size(upper.min + vec2(28.0, 0.0), vec2(58.0, upper.height()));
    let response = ui
        .put(
            field,
            DragValue::new(&mut bpm)
                .range(MIN_BPM..=MAX_BPM)
                .speed(0.25)
                .fixed_decimals(2),
        )
        .accessible_name("Tempo")
        .on_hover_text("Drag or click to change the tempo");
    if response.changed() {
        commands.push(AudioCommand::Edit(EditCommand::SetBpm { bpm }));
    }
    let (count, note_value) = arrangement.time_sig;
    ui.painter().text(
        lower.left_center(),
        Align2::LEFT_CENTER,
        format!("{count}/{note_value}"),
        small,
        colors().text,
    );

    let bars = format_bars(telemetry.position, telemetry.sample_rate, arrangement);
    let time = format_time(telemetry.position, telemetry.sample_rate);
    let large = FontId::monospace(15.0);
    for (line, text, name) in [(upper, bars, "Position"), (lower, time, "Time")] {
        let anchor = Align2::RIGHT_CENTER;
        let color = colors().playhead;
        let drawn = ui
            .painter()
            .text(line.right_center(), anchor, &text, large.clone(), color);
        ui.interact(drawn, ui.scope_id().with(name), Sense::hover())
            .widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{name} {text}")));
    }
    rect
}

/// Formats a position as `bar.beat`, both counted from 1.
fn format_bars(samples: usize, sample_rate: u32, arrangement: &Arrangement) -> String {
    // A beat in the display is the note value of the time signature.
    let (count, note_value) = arrangement.time_sig;
    let quarters = samples_to_beats(samples, arrangement.bpm, sample_rate);
    // Without the small addition, rounding would show the last moment of the beat before.
    let beats = (quarters * f64::from(note_value) / 4.0 + 1e-6) as u64;
    let count = u64::from(count.max(1));
    format!("{}.{}", beats / count + 1, beats % count + 1)
}

/// Formats a position as `mm:ss.mmm`.
fn format_time(samples: usize, sample_rate: u32) -> String {
    let millis = match sample_rate {
        0 => 0,
        rate => samples as u128 * 1000 / u128::from(rate),
    };
    let (minutes, seconds) = (millis / 60_000, millis / 1000 % 60);
    format!("{minutes:02}:{seconds:02}.{:03}", millis % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loop_repeats_the_selected_time() {
        let range = |start, end| Some(TimeSelection { start, end });
        let toggle = |looping, range, selection| -> Vec<_> {
            toggle_loop(looping, range, selection).collect()
        };
        let on = AudioCommand::SetLoop(true);
        let off = AudioCommand::SetLoop(false);
        let set = AudioCommand::Edit(EditCommand::SetLoopRange {
            start: 1.0,
            end: 3.0,
        });
        let clear = AudioCommand::Edit(EditCommand::ClearLoopRange);
        assert_eq!(toggle(false, None, range(1.0, 3.0)), [set, on.clone()]);
        assert_eq!(
            toggle(true, range(1.0, 3.0), range(1.0, 3.0)),
            [clear, off.clone()]
        );
        assert_eq!(toggle(false, None, None), [on]);
        assert_eq!(toggle(true, None, range(1.0, 3.0)), [off]);
    }

    #[test]
    fn formats_times() {
        assert_eq!(format_time(0, 0), "00:00.000");
        assert_eq!(format_time(72_024, 48_000), "00:01.500");
        assert_eq!(format_time(44_100 * 754, 44_100), "12:34.000");
    }

    #[test]
    fn formats_bars_and_beats() {
        let mut arrangement = Arrangement::default();
        // At 120 bpm, a beat is 24000 samples.
        let show = |samples, arrangement: &Arrangement| format_bars(samples, 48_000, arrangement);
        assert_eq!(show(0, &arrangement), "1.1");
        assert_eq!(show(23_999, &arrangement), "1.1");
        assert_eq!(show(24_000, &arrangement), "1.2");
        assert_eq!(show(24_000 * 6, &arrangement), "2.3");
        arrangement.time_sig = (6, 8);
        assert_eq!(show(24_000, &arrangement), "1.3");
        assert_eq!(show(24_000 * 3, &arrangement), "2.1");
        assert_eq!(format_bars(100, 0, &arrangement), "1.1");
    }
}
