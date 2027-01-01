//! A colour scheme: the few values that the user chooses, from which all colours [follow](super::derive).

use std::fs;
use std::path::Path;

use egui::Color32;
use rustystudio_core::files::{read_ron, write_ron};
use serde_derive::{Deserialize, Serialize};

/// How many colours there are for tracks.
pub(crate) const SWATCHES: usize = 16;

/// The largest value of [`Scheme::hue`]. It is the same colour as 0.
pub(crate) const MAX_HUE: u16 = 360;
/// The largest value of everything else, in percent.
pub(crate) const MAX_PERCENT: u16 = 100;

/// The scheme that is chosen: one of those that come with the program, or the user's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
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
///
/// They are in the settings, and can be [saved](Self::save) to a file of their own. What is missing there is as in
/// the default scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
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
    #[serde(with = "as_text")]
    pub primary: Color32,
    /// The active entries of menus, tabs and lists, and headings.
    #[serde(with = "as_text")]
    pub secondary: Color32,
    /// The colours for tracks that the user has chosen, in place of those that follow from the values above.
    #[serde(rename = "track_colors", with = "by_number")]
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

    /// Writes the scheme to a file of its own, for others or for later.
    pub fn save(self, path: &Path) -> Result<(), String> {
        let file = SchemeFile {
            rustyscheme: FILE_VERSION,
            scheme: self,
        };
        write_ron(path, &file).map_err(|error| format!("Could not save the colour scheme: {error}"))
    }

    /// Reads a scheme from a file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let problem = |reason: String| format!("Could not load {}: {reason}", path.display());
        let size = fs::metadata(path).map_err(|error| problem(error.to_string()))?;
        if size.len() > MAX_FILE_SIZE {
            return Err(problem("it is too large for a colour scheme".into()));
        }
        // The rest of a newer file may look different.
        let damaged = |_| problem("it is not a colour scheme, or it is damaged".into());
        let gone = || problem("there is no such file".into());
        let SchemeVersion { rustyscheme } = read_ron(path).map_err(damaged)?.ok_or_else(gone)?;
        if rustyscheme > FILE_VERSION {
            return Err(problem("it is from a newer version of RustyStudio".into()));
        }
        let file: SchemeFile = read_ron(path).map_err(damaged)?.ok_or_else(gone)?;
        Ok(file.scheme.limited())
    }
}

/// What the names of files with a scheme end with.
pub(crate) const SCHEME_EXTENSION: &str = "rustyscheme";

/// Increase it if older versions of the program could misunderstand a file.
const FILE_VERSION: u32 = 1;

/// Nobody has to wait for a file that was chosen by mistake.
const MAX_FILE_SIZE: u64 = 1_000_000;

/// A file with a scheme. The version has an unusual name, so that no other file is mistaken for one.
#[derive(Serialize, Deserialize)]
struct SchemeFile {
    rustyscheme: u32,
    scheme: Scheme,
}

#[derive(Deserialize)]
struct SchemeVersion {
    rustyscheme: u32,
}

/// Colours are written as on the web, such as `#a855f7`.
mod as_text {
    use egui::Color32;
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn to_text(color: Color32) -> String {
        format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
    }

    pub fn from_text(text: &str) -> Option<Color32> {
        let digits = text.strip_prefix('#')?;
        // A number could also have a sign.
        let is_hex = digits.len() == 6 && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
        let value = is_hex.then(|| u32::from_str_radix(digits, 16).ok())??;
        Some(super::rgb(value))
    }

    pub fn serialize<S: Serializer>(color: &Color32, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&to_text(*color))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Color32, D::Error> {
        let text = String::deserialize(deserializer)?;
        from_text(&text).ok_or_else(|| D::Error::custom(format!("{text} is not a colour")))
    }
}

/// Only the colours that were chosen, with their numbers, which begin with 1 as in the editor.
mod by_number {
    use std::collections::BTreeMap;

    use egui::Color32;
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::SWATCHES;
    use super::as_text::{from_text, to_text};

    pub fn serialize<S: Serializer>(
        colors: &[Option<Color32>; SWATCHES],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let chosen = (1_usize..).zip(colors);
        let chosen = chosen.filter_map(|(number, color)| Some((number, to_text((*color)?))));
        chosen
            .collect::<BTreeMap<usize, String>>()
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[Option<Color32>; SWATCHES], D::Error> {
        let mut colors = [None; SWATCHES];
        for (number, text) in BTreeMap::<usize, String>::deserialize(deserializer)? {
            let color = from_text(&text);
            let color = color.ok_or_else(|| D::Error::custom(format!("{text} is not a colour")))?;
            let place = number
                .checked_sub(1)
                .and_then(|index| colors.get_mut(index));
            if let Some(place) = place {
                *place = Some(color);
            }
        }
        Ok(colors)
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

    /// A file in an empty folder of its own.
    fn file(name: &str) -> std::path::PathBuf {
        let name = format!("rustystudio-scheme-{}-{name}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder.join("my own.rustyscheme")
    }

    #[test]
    fn schemes_survive_in_a_file() {
        let file = file("round-trip");
        let mut schemes = ColorScheme::PRESETS
            .map(|preset| preset.preset().unwrap())
            .to_vec();
        let mut own = Scheme {
            hue: 0,
            saturation: 1,
            background: 52,
            highlights: 3,
            vividness: 99,
            primary: rgb(0x000102),
            secondary: rgb(0xfedcba),
            edited: [None; SWATCHES],
        };
        own.edited[0] = Some(rgb(0x00ff7f));
        own.edited[SWATCHES - 1] = Some(rgb(0));
        schemes.push(own);
        own.edited = std::array::from_fn(|index| Some(rgb(index as u32)));
        schemes.push(own);
        for scheme in schemes {
            scheme.save(&file).unwrap();
            assert_eq!(Scheme::load(&file), Ok(scheme));
        }
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn files_can_be_written_by_hand() {
        let file = file("by-hand");
        let text = "(rustyscheme: 1, scheme: (hue: 999, primary: \"#FFd400\", new: [1], \
                    track_colors: {3: \"#112233\", 0: \"#000000\", 17: \"#000000\"}))";
        fs::write(&file, text).unwrap();
        let mut expected = Scheme {
            hue: 360,
            primary: rgb(0xffd400),
            ..Scheme::default()
        };
        expected.edited[2] = Some(rgb(0x112233));
        assert_eq!(Scheme::load(&file), Ok(expected));
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn other_files_are_refused_with_a_reason() {
        let file = file("others");
        let problem = || Scheme::load(&file).unwrap_err();
        assert!(problem().contains("my own.rustyscheme"), "{}", problem());
        for text in [
            "",
            "RIFF",
            "(hue: 5)",
            "(format_version: 2, arrangement: ())",
            "(rustyscheme: 1)",
            "(rustyscheme: 1, scheme: (primary: \"purple\"))",
            "(rustyscheme: 1, scheme: (primary: \"#+12345\"))",
        ] {
            fs::write(&file, text).unwrap();
            assert!(problem().contains("not a colour scheme"), "{text}");
        }
        fs::write(&file, "(rustyscheme: 2, scheme: [1, 2, 3])").unwrap();
        assert!(problem().contains("newer version"));
        fs::write(&file, vec![b' '; 2_000_000]).unwrap();
        assert!(problem().contains("too large"));
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }
}
