//! What the menus, panels and keys ask for. All of them share these actions, so that the same
//! thing works in the same way everywhere. Working on clips with the pointer is up to the
//! [editor](crate::editor).

use std::path::PathBuf;

use egui::{Event, Key, Ui};
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::mixer::{PluginPlace, StripId};
use rustystudio_core::plugin::PluginDescriptor;

use crate::app::ViewState;
use crate::automation::Owner;
use crate::shell::{Pane, Shell, Tab};
use crate::timeline::Zoom;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    Quit,
    /// Everything that replaces the project asks first if there are unsaved changes.
    NewProject,
    /// Asks for a project file.
    OpenProject,
    OpenRecent(PathBuf),
    /// Removes a project from the list of recent ones. Its file stays.
    ForgetProject(PathBuf),
    SaveProject,
    /// Asks for a new place.
    SaveProjectAs,
    ShowAbout,
    /// Opens the window for the colour scheme.
    ShowSchemeEditor,
    /// Asks for a file with a colour scheme.
    LoadScheme,
    /// Asks where to save the colour scheme.
    SaveScheme,
    /// Looks for a new version of the program, and tells the result in a window.
    CheckForUpdates,
    OpenTab(Tab),
    /// Closes the tab of the edit. The edit itself stays as it is, and goes on playing.
    CloseEdit,
    /// Shows or hides a part of the window.
    Toggle(Pane),
    PlayPause,
    Undo,
    Redo,
    SelectAllClips,
    ClearSelection,
    Zoom(Zoom),
    /// Moves the playhead to where the selected clips begin, or to the start without any.
    JumpToStart,
    /// The same for where the selected clips or all clips end.
    JumpToEnd,
    AddTrack,
    /// Selects a track or bus. What is imported or inserted still goes to the last track.
    Select(StripId),
    /// Adds an empty clip for notes to the selected track, at the playhead, and opens it.
    InsertMidiClip,
    /// Arms all tracks, or disarms them if all are armed already.
    ArmAll,
    /// Asks for a WAV file.
    ImportWav,
    /// Puts a WAV file on the selected track, at the playhead.
    ImportFile(PathBuf),
    ScanPlugins,
    /// Adds a plugin to the effects of the selected track or bus, or makes it the instrument.
    LoadPlugin(PluginDescriptor),
    /// The same for this one.
    LoadPluginOn(StripId, PluginDescriptor),
    UnloadPlugin(PluginPlace),
    /// Whether the sound goes past an effect.
    BypassEffect(PluginPlace, bool),
    /// Moves an effect to another index among those of its track or bus.
    MoveEffect(PluginPlace, usize),
    /// Opens the own window of a plugin, or brings it to the front. If it has none, its parameters are
    /// shown.
    OpenPlugin(PluginPlace),
    /// Closes the window of a plugin, which stays loaded.
    ClosePlugin(PluginPlace),
    /// Shows the parameters of a plugin in the panel with all plugins.
    ShowPluginParams(PluginPlace),
    /// Opens the window for the instrument of a track, or brings it to the front.
    ShowInstrument(u64),
    /// Asks for a WAV file for the sampler of a track.
    LoadSample(u64),
    /// Shows or hides the automation lane of a track, a bus or the master.
    ToggleAutomation(Owner),
    /// Shows the automation of a parameter.
    ShowAutomation(AutomationTarget),
}

impl Action {
    /// Whether the action can be carried out at the moment. `has_selection` is whether any
    /// clip is selected.
    pub fn is_available(&self, shell: &Shell, view: &ViewState, has_selection: bool) -> bool {
        let editing = shell.tab == Tab::Edit;
        let arrangement = &view.arrangement;
        match self {
            Self::Undo => view.can_undo,
            Self::Redo => view.can_redo,
            Self::SelectAllClips => editing && arrangement.all_clips().next().is_some(),
            Self::ClearSelection => editing && has_selection,
            Self::Zoom(_) | Self::JumpToStart | Self::JumpToEnd => editing,
            Self::Toggle(Pane::Left | Pane::Browser | Pane::Mixer | Pane::Plugins) => editing,
            Self::LoadPlugin(_) => !(arrangement.tracks.is_empty() && arrangement.buses.is_empty()),
            Self::ImportWav | Self::ImportFile(_) | Self::InsertMidiClip | Self::ArmAll => {
                !arrangement.tracks.is_empty()
            }
            Self::ScanPlugins => view.scan.is_none(),
            // The result would be in front of the button that stops the recording.
            Self::CheckForUpdates => !view.telemetry.recording,
            _ => true,
        }
    }

    /// The keys that do the same, for display.
    pub fn keys(&self) -> &'static str {
        match self {
            Self::Quit => "Ctrl+Q",
            Self::NewProject => "Ctrl+N",
            Self::OpenProject => "Ctrl+O",
            Self::SaveProject => "Ctrl+S",
            Self::SaveProjectAs => "Ctrl+Shift+S",
            Self::PlayPause => "Space",
            Self::Undo => "Ctrl+Z",
            Self::Redo => "Ctrl+Shift+Z",
            Self::SelectAllClips => "Ctrl+A",
            Self::ClearSelection => "Esc",
            Self::Zoom(Zoom::In) => "+",
            Self::Zoom(Zoom::Out) => "-",
            Self::Zoom(Zoom::Fit) => "F5",
            Self::Toggle(Pane::Browser) => "B",
            Self::Toggle(Pane::Mixer) => "M",
            Self::Toggle(Pane::Plugins) => "V",
            Self::JumpToStart => "W",
            Self::JumpToEnd => "End",
            Self::AddTrack => "T",
            Self::InsertMidiClip => "G",
            Self::ArmAll => "Alt+R",
            _ => "",
        }
    }
}

/// Every shortcut that works, for the settings page.
pub(crate) const SHORTCUTS: [(&str, &str); 32] = [
    ("Ctrl+N", "New project"),
    ("Ctrl+O", "Open a project"),
    ("Ctrl+S", "Save the project"),
    ("Ctrl+Shift+S", "Save the project somewhere else"),
    ("Space", "Play or pause"),
    ("S", "Split the clip under the pointer, or at the playhead"),
    ("Delete, Backspace", "Delete the selected clips"),
    ("Ctrl+C", "Copy the selected clips"),
    ("Ctrl+X", "Cut the selected clips"),
    ("Ctrl+V", "Paste at the playhead, on the selected track"),
    ("Ctrl+D", "Duplicate the selected clips"),
    ("Ctrl+A", "Select all clips"),
    ("Esc", "Cancel a drag, or select nothing"),
    ("Ctrl+Z", "Undo"),
    ("Ctrl+Shift+Z, Ctrl+Y", "Redo"),
    ("T", "Insert a new track"),
    (
        "G",
        "Insert a MIDI clip at the playhead, on the selected track",
    ),
    ("Alt+R", "Arm or disarm all tracks"),
    (
        "In the MIDI editor",
        "Delete, Ctrl+C, X, V and A, and Esc are for notes",
    ),
    (
        "W",
        "Jump to the start of the selected clips, or to the start",
    ),
    (
        "End",
        "Jump to the end of the selected clips, or to the end",
    ),
    ("+", "Zoom in"),
    ("-", "Zoom out"),
    ("F5", "Zoom to fit"),
    ("Ctrl+wheel", "Zoom around the pointer"),
    ("Shift+wheel", "Scroll in time"),
    (
        "Wheel",
        "Scroll through the tracks, or in time if all are in view",
    ),
    ("Middle button", "Drag to move the view of the timeline"),
    ("B", "Show or hide the browser"),
    ("M", "Show or hide the mixer"),
    ("V", "Show or hide the plugins"),
    ("Ctrl+Q", "Quit"),
];

/// Whether keys can be shortcuts. Otherwise they are for a text field, or a button that was
/// reached with the tab key, or there is a question on the screen.
pub(crate) fn keys_are_free(ui: &Ui) -> bool {
    !has_question(ui) && !ui.ctx().egui_wants_keyboard_input()
}

/// Whether there is a question on the screen that has to be answered first.
pub(crate) fn has_question(ui: &Ui) -> bool {
    ui.memory(|memory| memory.top_modal_layer().is_some())
}

/// The actions of the keys that were pressed, apart from those that the timeline and its
/// editor handle themselves.
pub(crate) fn pressed_keys(ui: &Ui, shell: &Shell) -> Vec<Action> {
    let free = if has_question(ui) {
        Free::OnlyQuit
    } else if ui.ctx().egui_wants_keyboard_input() {
        Free::Projects
    } else {
        Free::All
    };
    let editing = shell.tab == Tab::Edit;
    let events = ui.input(|input| input.events.clone());
    events
        .into_iter()
        .filter_map(|event| match event {
            Event::Key {
                key,
                modifiers,
                pressed: true,
                repeat: false,
                ..
            } => Some((key, modifiers)),
            _ => None,
        })
        .filter_map(|(key, modifiers)| {
            if modifiers.alt {
                let only_alt = !modifiers.command && !modifiers.shift;
                let wanted = key == Key::R && only_alt && editing && free == Free::All;
                return wanted.then_some(Action::ArmAll);
            }
            Some((key, modifiers.command, modifiers.shift))
                .and_then(|keys| plain_key(keys, editing, free))
        })
        .collect()
}

/// Which keys work at the moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Free {
    /// There is a question on the screen.
    OnlyQuit,
    /// Also those for projects, which no text field needs. The user is typing.
    Projects,
    All,
}

/// The action of a key without Alt. The other values are whether Ctrl and Shift are down.
fn plain_key(keys: (Key, bool, bool), editing: bool, free: Free) -> Option<Action> {
    match keys {
        (Key::Q, true, false) => Some(Action::Quit),
        _ if free == Free::OnlyQuit => None,
        (Key::N, true, false) => Some(Action::NewProject),
        (Key::O, true, false) => Some(Action::OpenProject),
        (Key::S, true, false) => Some(Action::SaveProject),
        (Key::S, true, true) => Some(Action::SaveProjectAs),
        _ if free == Free::Projects => None,
        (Key::A, true, false) if editing => Some(Action::SelectAllClips),
        (Key::B, false, false) if editing => Some(Action::Toggle(Pane::Browser)),
        (Key::M, false, false) if editing => Some(Action::Toggle(Pane::Mixer)),
        (Key::V, false, false) if editing => Some(Action::Toggle(Pane::Plugins)),
        (Key::F5, false, false) if editing => Some(Action::Zoom(Zoom::Fit)),
        (Key::W, false, false) if editing => Some(Action::JumpToStart),
        (Key::End, false, false) if editing => Some(Action::JumpToEnd),
        (Key::T, false, false) if editing => Some(Action::AddTrack),
        (Key::G, false, false) if editing => Some(Action::InsertMidiClip),
        // The timeline does this while it is visible. Playback goes on without it.
        (Key::Space, false, _) if !editing => Some(Action::PlayPause),
        _ => None,
    }
}
