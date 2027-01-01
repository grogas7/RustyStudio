//! A colour scheme: the few values that the user chooses, from which all colours [follow](super::derive).

use egui::Color32;

/// How many colours there are for tracks.
pub(crate) const SWATCHES: usize = 16;

/// The largest value of [`Scheme::hue`]. It is the same colour as 0.
pub(crate) const MAX_HUE: u16 = 360;
/// The largest value of everything else, in percent.
pub(crate) const MAX_PERCENT: u16 = 100;

/// The scheme that is chosen: one of those that come with the program, or the user's own.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, serde_derive::Serialize, serde_derive::Deserialize,
)]
pub(crate) enum ColorScheme {
    #[default]
    WaveformDark,
    MidnightBlue,
    Light,
    HighContrast,
    /// The one that is kept next to this choice in the settings.
    Custom,
}

impl ColorScheme {
    /// Those that come with the program.
    pub const PRESETS: [Self; 4] = [
        Self::WaveformDark,
        Self::MidnightBlue,
        Self::Light,
        Self::HighContrast,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::WaveformDark => "Waveform Dark",
            Self::MidnightBlue => "Midnight Blue",
            Self::Light => "Light",
            Self::HighContrast => "High Contrast",
            Self::Custom => "Custom",
        }
    }

    /// The values of a preset. `None` for the user's own scheme, which is kept elsewhere.
    pub fn preset(self) -> Option<Scheme> {
        let scheme = |values: [u16; 4], primary, secondary| {
            let [hue, saturation, background, highlights] = values;
            Scheme {
                hue,
                saturation,
                background,
                highlights,
                vividness: 100,
                primary,
                secondary,
                edited: [None; SWATCHES],
            }
        };
        Some(match self {
            Self::WaveformDark => scheme([266, 15, 15, 75], rgb(0xa855f7), rgb(0xb87cbb)),
            Self::MidnightBlue => scheme([220, 60, 16, 75], rgb(0x4d8dff), rgb(0x6c9bef)),
            Self::Light => scheme([264, 20, 83, 75], rgb(0x8a3fe0), rgb(0x8d5592)),
            Self::HighContrast => scheme([220, 0, 0, 100], rgb(0xffd400), rgb(0x4ba3ff)),
            Self::Custom => return None,
        })
    }
}

/// The values that the user chooses. What they mean is explained in [`derive`](super::derive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scheme {
    /// The tint of everything that is not an accent, from 0 to [`MAX_HUE`]: red, yellow, green, blue, red.
    pub hue: u16,
    /// How much of that tint there is.
    pub saturation: u16,
    /// How bright the surfaces are. In the upper half, text is dark.
    pub background: u16,
    /// How far buttons, lines and text stand out from the surfaces.
    pub highlights: u16,
    /// How colourful accents, meters and tracks are.
    pub vividness: u16,
    /// Outlines, switches that are on, and what is selected.
    pub primary: Color32,
    /// The active entries of menus, tabs and lists, and headings.
    pub secondary: Color32,
    /// The colours for tracks that the user has chosen, in place of those that follow from the values above.
    pub edited: [Option<Color32>; SWATCHES],
}

impl Default for Scheme {
    fn default() -> Self {
        ColorScheme::default().preset().expect("it is a preset")
    }
}

impl Scheme {
    /// The same scheme with values that exist. Files may have been edited by hand.
    pub fn limited(self) -> Self {
        let opaque = |color: Color32| color.to_opaque();
        Self {
            hue: self.hue.min(MAX_HUE),
            saturation: self.saturation.min(MAX_PERCENT),
            background: self.background.min(MAX_PERCENT),
            highlights: self.highlights.min(MAX_PERCENT),
            vividness: self.vividness.min(MAX_PERCENT),
            primary: opaque(self.primary),
            secondary: opaque(self.secondary),
            edited: self.edited.map(|color| color.map(opaque)),
        }
    }
}

const fn rgb(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_values_that_exist() {
        for preset in ColorScheme::PRESETS {
            let scheme = preset.preset().unwrap();
            assert_eq!(scheme, scheme.limited(), "{}", preset.label());
        }
        assert_eq!(ColorScheme::Custom.preset(), None);
        let wild = Scheme {
            hue: 999,
            background: 101,
            ..Scheme::default()
        };
        let limited = wild.limited();
        assert_eq!((limited.hue, limited.background), (360, 100));
    }
}
