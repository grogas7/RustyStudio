//! What the user can change about the look of the application. It lasts for the session: there
//! is nowhere to save it before milestone M6. Nothing here has any effect on the audio.

use std::collections::BTreeMap;

use egui::Color32;
use trackrust_core::arrangement::Track;

use crate::theme::{self, ColorScheme, colors};

/// The scales to choose from, in percent.
pub(crate) const DISPLAY_SCALES: [u32; 6] = [75, 90, 100, 110, 125, 150];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Settings {
    pub color_scheme: ColorScheme,
    /// The size of everything, in percent.
    pub display_scale: u32,
    pub show_waveforms: bool,
    pub show_clip_names: bool,
    /// Clips have the colour of their track, or else all of them have the same.
    pub link_clip_colors: bool,
    /// New tracks get different colours, or else none.
    pub auto_track_colors: bool,
    /// The lanes of tracks have a touch of the track's colour.
    pub colored_lanes: bool,
    pub show_track_outputs: bool,
    /// The range of the loop is visible in all lanes, not only in the ruler.
    pub loop_over_tracks: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            color_scheme: ColorScheme::default(),
            display_scale: 100,
            show_waveforms: true,
            show_clip_names: true,
            link_clip_colors: true,
            auto_track_colors: true,
            colored_lanes: false,
            show_track_outputs: true,
            loop_over_tracks: false,
        }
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

    #[test]
    fn new_tracks_go_through_the_colors() {
        let track = |id| Track::new(id, "");
        let mut colors = TrackColors::default();
        let mut tracks: Vec<Track> = (1..=8).map(track).collect();
        colors.update(&tracks, true);
        colors.update(&tracks, true);
        let first = colors.get(1);
        assert_ne!(first, colors.get(2));

        // After a removed track, the next one still gets the next colour. After the last
        // colour, that is the first one again.
        tracks.remove(1);
        tracks.push(track(9));
        colors.update(&tracks, true);
        assert_eq!(colors.get(9), first);
        // The removed track comes back.
        let second = colors.get(2);
        tracks.insert(1, track(2));
        colors.update(&tracks, true);
        assert_eq!(colors.get(2), second);

        // Without colours, tracks look alike, and the others keep theirs.
        tracks.extend([track(10), track(11)]);
        colors.update(&tracks, false);
        assert_eq!(colors.get(10), colors.get(11));
        assert_ne!(colors.get(10), first);
        assert_eq!(colors.get(9), first);
        tracks.push(track(12));
        colors.update(&tracks, true);
        assert_eq!(colors.get(12), second);
    }
}
