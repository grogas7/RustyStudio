use super::*;
use rustystudio_core::arrangement::Clip;
use rustystudio_core::edit::EditCommand;
use rustystudio_core::message::{
    CommandReceiver, EventSender, ParamSnapshot, TelemetryWriter, command_channel, event_channel,
    telemetry_channel,
};
use rustystudio_core::plugin::PluginFormat;
use std::sync::Arc;

pub(super) fn app() -> (
    RustyStudioApp,
    CommandReceiver,
    EventSender,
    TelemetryWriter,
) {
    app_with(Settings::default())
}

/// The same with the settings of an earlier session.
pub(super) fn app_with(
    settings: Settings,
) -> (
    RustyStudioApp,
    CommandReceiver,
    EventSender,
    TelemetryWriter,
) {
    let (commands, receiver) = command_channel();
    let (events, event_receiver) = event_channel();
    let (writer, reader) = telemetry_channel();
    let app = RustyStudioApp::new(commands, event_receiver, reader, settings, None);
    (app, receiver, events, writer)
}

fn arrangement(tracks: &[u64]) -> Arrangement {
    let mut arrangement = Arrangement::default();
    for id in tracks {
        arrangement.add_track(*id);
    }
    arrangement
}

#[test]
fn shows_the_latest_telemetry_and_events() {
    let (mut app, _receiver, events, mut writer) = app();
    writer.write(Telemetry {
        position: 5,
        ..Telemetry::default()
    });
    events.send(AudioEvent::Error("first".into())).unwrap();
    events.send(AudioEvent::Error("second".into())).unwrap();
    app.receive();
    assert_eq!(app.view.telemetry.position, 5);
    assert_eq!(app.view.error.as_deref(), Some("second"));

    // A new command clears the error of an earlier one.
    app.send(vec![AudioCommand::Play]);
    assert_eq!(app.view.error, None);
}

#[test]
fn there_is_always_a_selected_track() {
    let (mut app, receiver, events, _writer) = app();
    app.receive();
    assert_eq!(app.selected_track, None);
    let changed = |tracks: &[u64]| {
        let event = AudioEvent::ArrangementChanged(arrangement(tracks));
        events.send(event).unwrap();
    };
    changed(&[1, 2, 3]);
    app.receive();
    assert_eq!(app.selected_track, Some(1));
    app.selected_track = Some(3);
    app.receive();
    assert_eq!(app.selected_track, Some(3));
    // It has been removed.
    changed(&[2]);
    app.receive();
    assert_eq!(app.selected_track, Some(2));
    changed(&[]);
    app.receive();
    assert_eq!(app.selected_track, None);
    let sent: Vec<_> = receiver.try_iter().collect();
    let select = |track_id| AudioCommand::SelectPlugin {
        place: StripId::Track(track_id).into(),
    };
    assert_eq!(sent, [select(1), select(3), select(2)]);
}

#[test]
fn changes_show_at_once_but_the_control_thread_decides() {
    let (mut app, receiver, events, _writer) = app();
    app.view.arrangement = arrangement(&[1]);
    let command = AudioCommand::SetTrackGain {
        track_id: 1,
        gain: 0.5,
    };
    let tempo = AudioCommand::Edit(EditCommand::SetBpm { bpm: 90.0 });
    app.send(vec![command.clone(), tempo]);
    assert_eq!(app.view.arrangement.tracks[0].gain, 0.5);
    assert_eq!(app.view.arrangement.bpm, 90.0);
    assert_eq!(receiver.try_recv(), Ok(command));

    let confirmed = arrangement(&[1]);
    events
        .send(AudioEvent::ArrangementChanged(confirmed.clone()))
        .unwrap();
    app.receive();
    assert_eq!(app.view.arrangement, confirmed);
}

#[test]
fn edits_show_at_once_unless_they_create_clips() {
    let (mut app, _receiver, events, _writer) = app();
    let mut state = arrangement(&[1, 2]);
    state.clips.push(Clip {
        id: 1,
        track_id: 1,
        start_beat: 0.0,
        length_beats: 4.0,
        source_path: "a.wav".into(),
        source_id: 1,
        source_samples: 96_000,
        offset_samples: 0,
        sample_rate: 48_000,
        peak: Arc::default(),
        missing: false,
    });
    let changed = |state: &Arrangement| {
        events
            .send(AudioEvent::ArrangementChanged(state.clone()))
            .unwrap();
    };
    changed(&state);
    app.receive();
    assert!(app.timeline.editor.is_selected(1));

    let edit = |command| vec![AudioCommand::Edit(command)];
    app.send(edit(EditCommand::MoveClip {
        clip_id: 1,
        track_id: 2,
        start_beat: 8.0,
    }));
    assert_eq!(app.view.arrangement.clips[0].start_beat, 8.0);
    let split = EditCommand::SplitClip {
        clip_id: 1,
        at_beat: 9.0,
    };
    app.send(edit(split));
    assert_eq!(app.view.arrangement.clips.len(), 1);
    // The control thread does not agree, so nothing has changed.
    changed(&state);
    events
        .send(AudioEvent::HistoryChanged {
            can_undo: true,
            can_redo: false,
        })
        .unwrap();
    app.receive();
    assert_eq!(app.view.arrangement, state);
    assert!(app.view.can_undo && !app.view.can_redo);
}

#[test]
fn parameters_follow_the_audio_thread() {
    let param = |id, current| ParamInfo {
        id,
        name: "p".into(),
        min: 0.0,
        max: 1.0,
        default: 0.0,
        current,
        stepped: false,
    };
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        id: "p".into(),
        name: "P".into(),
        vendor: String::new(),
        version: String::new(),
        path: "p.clap".into(),
        is_instrument: false,
    };
    let mut view = ViewState::default();
    // A track and a bus with the same ID.
    let strips = [StripId::Track(1), StripId::Bus(1)];
    for strip in strips {
        view.apply(AudioEvent::PluginLoaded {
            place: strip.into(),
            descriptor: descriptor.clone(),
            params: vec![param(1, 0.1), param(2, 0.2)],
            editor: EditorState::Closed,
            latency: Some(7),
        });
    }
    view.telemetry.params = ParamSnapshot::new([0.7]);
    view.telemetry.plugin_place = Some(StripId::Bus(1).into());
    view.update_params();
    let current = |view: &ViewState, place: PluginPlace| {
        let params = &view.loaded_plugins[&place].params;
        (params[0].current, params[1].current)
    };
    assert_eq!(current(&view, strips[0].into()), (0.1, 0.2));
    assert_eq!(current(&view, strips[1].into()), (0.7, 0.2));

    view.apply(AudioEvent::PluginUnloaded {
        place: strips[1].into(),
    });
    assert_eq!(view.loaded_plugins.len(), 1);
}

#[test]
fn scan_progress_ends_with_the_result() {
    let mut view = ViewState::default();
    view.apply(AudioEvent::PluginScanProgress { done: 1, total: 3 });
    assert_eq!(view.scan, Some((1, 3)));
    view.apply(AudioEvent::PluginsScanned {
        plugins: Vec::new(),
        skipped: Vec::new(),
        missing: 0,
    });
    assert_eq!(view.scan, None);
    assert!(view.plugins.is_some());
}

#[test]
fn reports_a_stopped_control_thread() {
    let (mut app, receiver, _events, _writer) = app();
    drop(receiver);
    app.send(vec![AudioCommand::Play]);
    assert!(app.view.error.is_some());
}
