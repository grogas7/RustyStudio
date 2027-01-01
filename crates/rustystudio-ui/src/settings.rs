//! What the user prefers. All of it is saved in one file for all projects, and is there again when
//! the program starts the next time.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use egui::Color32;
use rustystudio_core::arrangement::{Snap, Track};
use rustystudio_core::files::{is_same_path, read_ron, write_ron};
use rustystudio_core::input::LatencyCompensation;
use rustystudio_core::message::{DEFAULT_AUTOSAVE_SECONDS, Preferences};
use serde_derive::{Deserialize, Serialize};

use crate::theme::{self, ColorScheme, Scheme, colors};

/// The scales to choose from, in percent.
pub(crate) const DISPLAY_SCALES: [u32; 6] = [75, 90, 100, 110, 125, 150];

/// The times between a change and its autosaved copy to choose from, in seconds.
pub(crate) const AUTOSAVE_SECONDS: [u32; 5] = [30, 60, DEFAULT_AUTOSAVE_SECONDS, 300, 600];

const MAX_RECENT_PROJECTS: usize = 10;

/// The settings. Anything that is missing in the file has its default value, and anything that is
/// unknown is ignored, so that files of older and newer versions of the program can be read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub(crate) color_scheme: ColorScheme,
    /// The user's own scheme. It stays while one of the others is chosen.
    pub(crate) custom_scheme: Option<Scheme>,
    /// The size of everything, in percent.
    pub(crate) display_scale: u32,
    pub(crate) show_waveforms: bool,
    pub(crate) show_clip_names: bool,
    /// Clips have the colour of their track, or else all of them have the same.
    pub(crate) link_clip_colors: bool,
    /// New tracks get different colours, or else none.
    pub(crate) auto_track_colors: bool,
    /// The lanes of tracks have a touch of the track's colour.
    pub(crate) colored_lanes: bool,
    pub(crate) show_track_outputs: bool,
    /// The range of the loop is visible in all lanes, not only in the ruler.
    pub(crate) loop_over_tracks: bool,
    /// How new projects begin.
    pub(crate) snap: Snap,
    /// Whether the timeline follows the playhead when the program starts.
    pub(crate) follow: bool,
    pub(crate) autosave: bool,
    pub(crate) autosave_seconds: u32,
    /// The files of the projects that were open last, beginning with the latest.
    pub(crate) recent_projects: Vec<PathBuf>,
    /// By how much recordings of the audio input are moved.
    pub(crate) input_latency: LatencyCompensation,
    /// What the user has chosen last. The next six are for the control thread, which does
    /// without if one of them is not available when the program starts. They stay the same then.
    ///
    /// This is the [label](rustystudio_core::message::BackendKind::label) of a backend, which may
    /// not be a part of this build.
    pub audio_backend: Option<String>,
    /// An output of this backend, or `None` for its default one.
    pub output_device: Option<String>,
    pub buffer_frames: Option<u32>,
    /// Only for backends that leave the choice, which is ASIO.
    pub sample_rate: Option<u32>,
    pub midi_input: Option<String>,
    /// An audio input. By default there is none, because the microphone is a private matter.
    pub input_device: Option<String>,
    pub(crate) updates: UpdateSettings,
}

/// What the program remembers about its updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct UpdateSettings {
    pub check_on_startup: bool,
    /// When GitHub has told the latest version for the last time, in seconds since 1970. Until a day later, the
    /// program does not ask again by itself, see [`updater`](rustystudio_core::updater).
    pub last_check: Option<u64>,
    /// The latest version at that time, which may be the one that is running.
    pub last_seen_version: Option<String>,
    /// The user does not want to hear of this version again.
    pub skipped_version: Option<String>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_on_startup: true,
            last_check: None,
            last_seen_version: None,
            skipped_version: None,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            color_scheme: ColorScheme::default(),
            custom_scheme: None,
            display_scale: 100,
            show_waveforms: true,
            show_clip_names: true,
            link_clip_colors: true,
            auto_track_colors: true,
            colored_lanes: false,
            show_track_outputs: true,
            loop_over_tracks: false,
            snap: Snap::default(),
            follow: true,
            autosave: true,
            autosave_seconds: DEFAULT_AUTOSAVE_SECONDS,
            recent_projects: Vec::new(),
            input_latency: LatencyCompensation::default(),
            audio_backend: None,
            output_device: None,
            buffer_frames: None,
            sample_rate: None,
            midi_input: None,
            input_device: None,
            updates: UpdateSettings::default(),
        }
    }
}

impl Settings {
    /// Reads the settings from a file. Without one, all of them have their default values. If the
    /// file cannot be read, this is the case as well, and there is a message about it.
    pub fn load(file: &Path) -> (Self, Option<String>) {
        let (mut settings, problem) = match read_ron::<Self>(file) {
            Ok(settings) => (settings.unwrap_or_default(), None),
            Err(error) => {
                let file = file.display();
                let problem = format!("Using the default settings, {file} is damaged: {error}");
                (Self::default(), Some(problem))
            }
        };
        // The file may have been edited, and nobody could read a window with a scale of 0%.
        if !DISPLAY_SCALES.contains(&settings.display_scale) {
            settings.display_scale = 100;
        }
        settings.autosave_seconds = settings.autosave_seconds.clamp(10, 3_600);
        settings.input_latency = settings.input_latency.limited();
        settings.recent_projects.truncate(MAX_RECENT_PROJECTS);
        settings.custom_scheme = settings.custom_scheme.map(Scheme::limited);
        if settings.color_scheme == ColorScheme::Custom && settings.custom_scheme.is_none() {
            settings.color_scheme = ColorScheme::default();
        }
        (settings, problem)
    }

    pub(crate) fn save(&self, file: &Path) -> io::Result<()> {
        write_ron(file, self)
    }

    /// The part that the control thread needs to know about all the time.
    pub fn preferences(&self) -> Preferences {
        Preferences {
            snap: self.snap,
            autosave: self.autosave,
            autosave_seconds: self.autosave_seconds,
            input_latency: self.input_latency,
        }
    }

    /// The values of the colour scheme that is chosen.
    pub(crate) fn scheme(&self) -> Scheme {
        let preset = self.color_scheme.preset();
        preset.or(self.custom_scheme).unwrap_or_default()
    }

    /// Chooses the user's own scheme, which gets these values.
    pub(crate) fn customize(&mut self, scheme: Scheme) {
        self.color_scheme = ColorScheme::Custom;
        self.custom_scheme = Some(scheme.limited());
    }

    /// Puts a project at the beginning of the list.
    pub(crate) fn remember_project(&mut self, path: &Path) {
        let recent = &mut self.recent_projects;
        recent.retain(|other| !is_same_path(other, path));
        recent.insert(0, path.to_owned());
        recent.truncate(MAX_RECENT_PROJECTS);
    }

    /// Removes a project from the list, which only the user does. Those whose files are gone stay, see
    /// [`recent`](crate::recent).
    pub(crate) fn forget_project(&mut self, path: &Path) {
        self.recent_projects
            .retain(|other| !is_same_path(other, path));
    }
}

/// Remembers the colour of every track. A track that comes back by undoing still has its own.
#[derive(Debug, Default)]
pub(crate) struct TrackColors {
    /// `None` for tracks that were created without a colour.
    assigned: BTreeMap<u64, Option<usize>>,
    /// How many tracks have got a colour so far.
    count: usize,
}

impl TrackColors {
    /// Gives a colour to the tracks that are new, if that is wanted.
    pub fn update(&mut self, tracks: &[Track], automatic: bool) {
        for track in tracks {
            self.assigned.entry(track.id).or_insert_with(|| {
                automatic.then(|| {
                    self.count += 1;
                    self.count - 1
                })
            });
        }
    }

    pub fn get(&self, track_id: u64) -> Color32 {
        match self.assigned.get(&track_id) {
            Some(Some(index)) => theme::track_color(*index),
            _ => colors().weak_text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SWATCHES;
    use rustystudio_core::arrangement::SnapGrid;
    use std::fs;

    /// A file in an empty folder of its own.
    fn file(name: &str) -> PathBuf {
        let name = format!("rustystudio-ui-{}-{name}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder.join("settings.ron")
    }

    #[test]
    fn settings_survive_in_a_file() {
        let file = file("settings");
        assert_eq!(Settings::load(&file), (Settings::default(), None));
        let project = file.with_file_name("song.rustudio");
        fs::write(&project, "").unwrap();
        let mut scheme = Scheme {
            hue: 30,
            background: 70,
            primary: Color32::from_rgb(1, 20, 255),
            ..Scheme::default()
        };
        scheme.edited[15] = Some(Color32::from_rgb(255, 0, 9));
        let settings = Settings {
            color_scheme: ColorScheme::Custom,
            custom_scheme: Some(scheme),
            display_scale: 125,
            show_waveforms: false,
            show_clip_names: false,
            link_clip_colors: false,
            auto_track_colors: false,
            colored_lanes: true,
            show_track_outputs: false,
            loop_over_tracks: true,
            snap: Snap {
                enabled: false,
                grid: SnapGrid::Bar,
            },
            follow: false,
            autosave: false,
            autosave_seconds: 600,
            recent_projects: vec![project],
            audio_backend: Some("ASIO".into()),
            output_device: Some("Köpfhörer (2- \"USB\")".into()),
            buffer_frames: Some(64),
            sample_rate: Some(96_000),
            midi_input: Some("Keyboard".into()),
            input_device: Some("Mikrofon (2- \"USB\")".into()),
            input_latency: LatencyCompensation::Manual(12.5),
            updates: UpdateSettings {
                check_on_startup: false,
                last_check: Some(1_798_722_000),
                last_seen_version: Some("0.6.0".into()),
                skipped_version: Some("0.5.1".into()),
            },
        };
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file), (settings.clone(), None));
        assert_eq!(settings.scheme(), scheme);
        // The own scheme stays while another one is chosen.
        for preset in ColorScheme::PRESETS {
            let settings = Settings {
                color_scheme: preset,
                ..settings.clone()
            };
            settings.save(&file).unwrap();
            let (loaded, _) = Settings::load(&file);
            assert_eq!(loaded, settings);
            assert_eq!(Some(loaded.scheme()), preset.preset());
        }
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn files_of_other_versions_can_be_read() {
        let file = file("other-versions");
        let text = "(show_waveforms: false, from_the_future: (a: [1, Some(X)]), follow: false)";
        fs::write(&file, text).unwrap();
        let expected = Settings {
            show_waveforms: false,
            follow: false,
            ..Settings::default()
        };
        assert_eq!(Settings::load(&file), (expected, None));
        // Only a part of the settings for updates is there.
        fs::write(&file, "(updates: (last_check: Some(5)))").unwrap();
        let (settings, problem) = Settings::load(&file);
        assert_eq!((settings.updates.last_check, problem), (Some(5), None));
        assert!(settings.updates.check_on_startup);

        // Values that make no sense do not make the window useless.
        let text = "(display_scale: 0, autosave_seconds: 0, input_latency: Manual(-5.0))";
        fs::write(&file, text).unwrap();
        let (settings, _) = Settings::load(&file);
        assert_eq!(
            (settings.display_scale, settings.autosave_seconds),
            (100, 10)
        );
        assert_eq!(settings.input_latency, LatencyCompensation::Manual(0.0));

        // A scheme that is not there, and one with a part of its values.
        fs::write(&file, "(color_scheme: Custom)").unwrap();
        assert_eq!(Settings::load(&file), (Settings::default(), None));
        let text = "(color_scheme: Custom, custom_scheme: Some((hue: 40, vividness: 900)))";
        fs::write(&file, text).unwrap();
        let (settings, _) = Settings::load(&file);
        let expected = Scheme {
            hue: 40,
            ..Scheme::default()
        };
        assert_eq!(settings.scheme(), expected);

        fs::write(&file, "(display_scale: ").unwrap();
        let (settings, problem) = Settings::load(&file);
        assert_eq!(settings, Settings::default());
        assert!(problem.unwrap().contains("settings.ron"));
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn recent_projects_begin_with_the_latest() {
        let file = file("recent");
        let path = |number: usize| file.with_file_name(format!("{number}.rustudio"));
        let mut settings = Settings::default();
        for number in 0..12 {
            fs::write(path(number), "").unwrap();
            settings.remember_project(&path(number));
        }
        settings.remember_project(&path(5));
        let expected = [5, 11, 10, 9, 8, 7, 6, 4, 3, 2].map(path);
        assert_eq!(settings.recent_projects, expected);

        // A file that is gone stays on the list until the user removes it.
        fs::remove_file(path(11)).unwrap();
        settings.save(&file).unwrap();
        let (mut settings, _) = Settings::load(&file);
        assert_eq!(settings.recent_projects, expected);
        settings.forget_project(&path(11));
        assert_eq!(settings.recent_projects.len(), 9);
        assert!(!settings.recent_projects.contains(&path(11)));
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn new_tracks_go_through_the_colors() {
        let track = |id| Track::new(id, "");
        let mut colors = TrackColors::default();
        let mut tracks: Vec<Track> = (1..=SWATCHES as u64).map(track).collect();
        colors.update(&tracks, true);
        colors.update(&tracks, true);
        let first = colors.get(1);
        assert_ne!(first, colors.get(2));

        // After a removed track, the next one still gets the next colour. After the last
        // colour, that is the first one again.
        tracks.remove(1);
        tracks.push(track(17));
        colors.update(&tracks, true);
        assert_eq!(colors.get(17), first);
        // The removed track comes back.
        let second = colors.get(2);
        tracks.insert(1, track(2));
        colors.update(&tracks, true);
        assert_eq!(colors.get(2), second);

        // Without colours, tracks look alike, and the others keep theirs.
        tracks.extend([track(18), track(19)]);
        colors.update(&tracks, false);
        assert_eq!(colors.get(18), colors.get(19));
        assert_ne!(colors.get(18), first);
        assert_eq!(colors.get(17), first);
        tracks.push(track(20));
        colors.update(&tracks, true);
        assert_eq!(colors.get(20), second);
    }
}
