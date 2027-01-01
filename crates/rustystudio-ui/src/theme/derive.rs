//! Makes all colours of the program from the few values of a [`Scheme`].
//!
//! # Lightness first
//!
//! A hue does not tell how bright a colour is: yellow is much brighter than blue. So every colour begins with its
//! *lightness*, which is the grey between black (0) and white (1) that looks as bright. [`tone`] then mixes that
//! much light from a hue. Whatever the hue, the contrast between two colours only depends on their lightness, and
//! text can be read with every position of the sliders.
//!
//! # What follows from what
//!
//! - **Background** is the lightness of panels. Up to 49, the scheme is dark: the panels are up to a third as
//!   bright as white, and text is bright. From 50 on, it is light: the panels have more than half of the
//!   brightness, and text is dark. There is nothing in between, because no text could be read on it.
//! - **Highlights** is the distance to that. Headers, buttons, the lines of the grid and everything else that is
//!   raised has a [step](Base::raised) from the panels towards the text, and the slider makes all of these steps
//!   longer or shorter. Text becomes clearer as well. What is sunken, such as lanes, displays and the space behind
//!   the tracks, is a [part of the way](Base::sunken) to black, or to white in a light scheme.
//! - **Hue** and **Saturation** are the tint of all of that, including text. The brighter something is, the less
//!   tint it has.
//! - **Primary Accent** is the colour of outlines, switches that are on, automation and selected clips. A darker
//!   version is behind selected text and pressed buttons, and a transparent one over the loop.
//! - **Secondary Accent** has the lightness that fits: dark enough for white text behind active tabs, entries of
//!   menus and lists, and bright or dark enough for headings.
//! - **Vividness** mixes the accents and the colours of tracks with grey. At 100, they are exactly as chosen.
//! - **Green and red** have a meaning (playing and levels, recording and errors), so their hue never changes. Their
//!   lightness depends on the background, and half of their colour on Vividness.
//! - **The colours of tracks** are 16 hues around the colour wheel, beginning a quarter of it after Hue. Saturation
//!   makes them a little stronger.

use egui::Color32;

use super::Palette;
use super::scheme::{SWATCHES, Scheme};

/// The lightness of panels at the ends of both halves of the slider for the background.
const DARK_PANELS: [f32; 2] = [0.0, 0.35];
const LIGHT_PANELS: [f32; 2] = [0.62, 1.0];

/// The longest step among the surfaces with text on them, see [`Base::raised`].
const LONGEST_STEP: f32 = 0.17;
/// No such surface is brighter than that in a dark scheme, or darker in a light one. With white and black text,
/// that leaves a contrast of 4.5, which is what accessibility guidelines ask for.
const BRIGHTEST_IN_DARK: f32 = 0.46;
const DARKEST_IN_LIGHT: f32 = 0.48;

/// The contrast that text has at least, and text that is less important.
pub(super) const TEXT_CONTRAST: f32 = 4.5;
pub(super) const WEAK_TEXT_CONTRAST: f32 = 3.0;

pub(super) fn derive(scheme: &Scheme) -> Palette {
    let base = Base::new(scheme);
    let vividness = part(scheme.vividness);
    let raised = |step| base.surface(base.raised(step));
    let sunken = |dark, light| base.surface(base.sunken(base.either(dark, light)));

    // Text, which has to be read on everything that is raised.
    let (button, highest) = (base.raised(0.1), base.raised(LONGEST_STEP));
    let clear = (base.highlights - 0.75) * 0.4;
    let text = base.either(0.835 + clear, 0.11 - 0.75 * clear);
    let weak_text = base.either(0.54 + clear, 0.40 - clear);
    let text = base.surface(base.readable(text, highest, TEXT_CONTRAST));
    let weak_text = base.surface(base.readable(weak_text, button, WEAK_TEXT_CONTRAST));
    let strong_text = base.either(Color32::WHITE, Color32::BLACK);

    let accent = muted(scheme.primary, vividness);
    let secondary = Hsv::of(muted(scheme.secondary, vividness));
    let second = |part, lightness| tone(secondary.hue, secondary.saturation * part, lightness);
    let heading = base.either(0.72, 0.34);

    // The meaning of these colours has to be seen without any vividness.
    let signal = |hue, saturation: f32, dark, light| {
        let lightness = base.readable(base.either(dark, light), button, 2.0);
        tone(hue, saturation * (0.5 + 0.5 * vividness), lightness)
    };
    // The same for what is not on a button.
    let level = |saturation: f32, lightness| {
        tone(LEVEL_HUE, saturation * (0.5 + 0.5 * vividness), lightness)
    };
    let error = |saturation, lightness| tone(RED_HUE, saturation, lightness);

    Palette {
        is_dark: base.is_dark,
        shell: sunken(0.75, 0.25),
        background: sunken(0.4, 0.6),
        timeline: base.surface(base.either(base.sunken(0.58), base.raised(0.01))),
        panel: base.surface(base.panel),
        header: raised(0.065),
        lane: base.surface(base.either(base.raised(0.025), base.sunken(0.7))),
        global_header: raised(0.155),
        global_lane: base.surface(base.either(base.raised(0.08), base.sunken(0.08))),
        button: raised(0.1),
        raised: raised(LONGEST_STEP),
        display: sunken(0.77, 0.88),
        grid_bar: raised(0.145),
        grid_beat: raised(base.either(0.066, 0.02)),
        separator: raised(0.235),
        text,
        weak_text,
        strong_text,
        heading: second(0.9, base.readable(heading, base.panel, TEXT_CONTRAST)),
        playhead: base.surface(base.either(0.955, 0.08)),
        accent,
        accent_dark: no_brighter(accent, 0.366),
        accent_tint: veil(accent, base.either(0x50, 0x40)),
        highlight: second(1.0, base.either(0.4_f32.max(base.panel + 0.1), 0.4)),
        selection_tint: veil(strong_text, base.either(0x12, 0x18)),
        green: signal(140.0, 0.75, 0.655, 0.53),
        check: level(0.6, base.either(0.755, 0.64)),
        fader_fill: level(base.either(0.56, 0.22), base.either(0.246, 0.84)),
        fader_line: level(base.either(0.3, 0.68), base.either(0.89, 0.435)),
        red: signal(RED_HUE, 0.66, 0.496, 0.418),
        warning: signal(36.0, 0.8, 0.66, 0.45),
        error_fill: error(base.either(0.6, 0.18), base.either(0.168, 0.84)),
        error_text: error(base.either(0.35, 0.86), base.either(0.78, 0.24)),
        white_key: base.surface(base.either(0.81, 0.985)),
        black_key: base.surface(base.either(0.1, 0.215)),
        swatches: swatches(scheme),
    }
}

const RED_HUE: f32 = 356.0;
/// Of faders, sliders and what is ticked.
const LEVEL_HUE: f32 = 107.0;

/// The colours for tracks.
fn swatches(scheme: &Scheme) -> [Color32; SWATCHES] {
    let saturation = 0.66 + 0.24 * part(scheme.saturation);
    std::array::from_fn(|index| {
        scheme.edited[index].unwrap_or_else(|| {
            let hue = f32::from(scheme.hue) + 90.0 + index as f32 * 360.0 / SWATCHES as f32;
            // Yellow stays brighter than blue, as people expect, but not by as much as it is.
            let pure = luminance(Hsv::new(hue, saturation, 1.0).color());
            let color = tone(hue, saturation, lightness_of(0.2 + 0.46 * pure));
            muted(color, part(scheme.vividness))
        })
    })
}

/// What all surfaces have in common.
struct Base {
    is_dark: bool,
    hue: f32,
    saturation: f32,
    highlights: f32,
    /// The lightness of panels.
    panel: f32,
    /// By how much all steps are longer.
    stretch: f32,
}

impl Base {
    fn new(scheme: &Scheme) -> Self {
        let background = f32::from(scheme.background);
        let is_dark = scheme.background < 50;
        let between = |[from, to]: [f32; 2], part: f32| from + (to - from) * part;
        let panel = if is_dark {
            between(DARK_PANELS, background / 50.0)
        } else {
            between(LIGHT_PANELS, (background - 50.0) / 50.0)
        };
        let highlights = part(scheme.highlights);
        // 1 at 75, and never so little that nothing can be told apart.
        let wanted = 0.3 + 0.7 * (highlights / 0.75).powi(2);
        let room = if is_dark {
            BRIGHTEST_IN_DARK - panel
        } else {
            panel - DARKEST_IN_LIGHT
        };
        Self {
            is_dark,
            hue: f32::from(scheme.hue),
            saturation: part(scheme.saturation),
            highlights,
            panel,
            stretch: wanted.min(room / LONGEST_STEP),
        }
    }

    /// The value that fits to a dark or to a light scheme.
    fn either<T>(&self, dark: T, light: T) -> T {
        if self.is_dark { dark } else { light }
    }

    /// The lightness that is this much closer to the text than the panels.
    fn raised(&self, step: f32) -> f32 {
        let step = step * self.stretch;
        if self.is_dark {
            self.panel + step
        } else {
            self.panel - step
        }
    }

    /// The lightness after this part of the way from the panels to black, or to white in a light scheme.
    fn sunken(&self, part: f32) -> f32 {
        let end = self.either(0.0, 1.0);
        self.panel + (end - self.panel) * part
    }

    fn surface(&self, lightness: f32) -> Color32 {
        tone(
            self.hue,
            self.saturation * (1.0 - 0.9 * lightness),
            lightness,
        )
    }

    /// The lightness that is wanted, or one with enough contrast to what is behind it.
    fn readable(&self, lightness: f32, behind: f32, contrast: f32) -> f32 {
        let behind = linear(behind) + GLARE;
        if self.is_dark {
            lightness.max(lightness_of(contrast * behind - GLARE))
        } else {
            lightness.min(lightness_of(behind / contrast - GLARE))
        }
    }
}

/// The light that every screen reflects, as the accessibility guidelines assume it.
const GLARE: f32 = 0.05;

/// The contrast of two colours, from 1 to 21, as in the accessibility guidelines for the web (WCAG).
pub(super) fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a) + GLARE, luminance(b) + GLARE);
    a.max(b) / a.min(b)
}

/// The colour with this hue that is as bright as the grey of this lightness. If it has to be brighter than the
/// hue can be, it is mixed with white.
fn tone(hue: f32, saturation: f32, lightness: f32) -> Color32 {
    let pure = Hsv::new(hue, saturation, 1.0).rgb().map(linear);
    let brightest = luminance_of(pure);
    let wanted = linear(lightness.clamp(0.0, 1.0));
    let light = if wanted <= brightest {
        pure.map(|channel| channel * wanted / brightest)
    } else {
        let white = (wanted - brightest) / (1.0 - brightest).max(f32::EPSILON);
        pure.map(|channel| channel + (1.0 - channel) * white)
    };
    color(light.map(lightness_of))
}

/// The same colour, or a darker version of it that is as bright as the grey of this lightness.
fn no_brighter(color: Color32, lightness: f32) -> Color32 {
    let hsv = Hsv::of(color);
    if luminance(color) > linear(lightness) {
        tone(hsv.hue, hsv.saturation, lightness)
    } else {
        color
    }
}

/// Mixes a colour with the grey that is as bright. Exactly the same colour with a vividness of 1.
fn muted(color: Color32, vividness: f32) -> Color32 {
    let gray = lightness_of(luminance(color));
    self::color(channels(color).map(|channel| gray + (channel - gray) * vividness))
}

fn veil(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// A percentage as a part of 1.
fn part(percent: u16) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

/// A colour by its hue from 0 to 360, and its saturation and value from 0 to 1, as in most programs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Hsv {
    pub hue: f32,
    pub saturation: f32,
    pub value: f32,
}

impl Hsv {
    pub fn new(hue: f32, saturation: f32, value: f32) -> Self {
        Self {
            hue: hue.rem_euclid(360.0),
            saturation,
            value,
        }
    }

    pub fn of(color: Color32) -> Self {
        let [r, g, b] = channels(color);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let range = max - min;
        if range == 0.0 {
            return Self::new(0.0, 0.0, max);
        }
        let sixth = if max == r {
            (g - b) / range
        } else if max == g {
            (b - r) / range + 2.0
        } else {
            (r - g) / range + 4.0
        };
        Self::new(sixth * 60.0, range / max, max)
    }

    fn rgb(self) -> [f32; 3] {
        [5.0, 3.0, 1.0].map(|offset: f32| {
            let sixth = (offset + self.hue / 60.0) % 6.0;
            let missing = sixth.min(4.0 - sixth).clamp(0.0, 1.0);
            self.value * (1.0 - self.saturation * missing)
        })
    }

    pub fn color(self) -> Color32 {
        color(self.rgb())
    }
}

fn channels(color: Color32) -> [f32; 3] {
    [color.r(), color.g(), color.b()].map(|channel| f32::from(channel) / 255.0)
}

fn color(channels: [f32; 3]) -> Color32 {
    let [r, g, b] = channels.map(|channel| (channel * 255.0).round() as u8);
    Color32::from_rgb(r, g, b)
}

/// The amount of light of a channel, or of a grey with this lightness, as in the definition of sRGB.
fn linear(channel: f32) -> f32 {
    if channel <= 0.040_45 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// The opposite of [`linear`].
fn lightness_of(light: f32) -> f32 {
    let light = light.clamp(0.0, 1.0);
    if light <= 0.003_130_8 {
        light * 12.92
    } else {
        1.055 * light.powf(1.0 / 2.4) - 0.055
    }
}

fn luminance(color: Color32) -> f32 {
    luminance_of(channels(color).map(linear))
}

/// How bright people see these amounts of red, green and blue light.
fn luminance_of([r, g, b]: [f32; 3]) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ColorScheme;

    const WHITE: Color32 = Color32::WHITE;

    fn is_close(a: Color32, b: u32) -> bool {
        let [_, r, g, b] = b.to_be_bytes();
        let pairs = [(a.r(), r), (a.g(), g), (a.b(), b)];
        pairs.iter().all(|(a, b)| a.abs_diff(*b) <= 6)
    }

    /// The default scheme still has the colours that it had when each of them was chosen by hand.
    #[test]
    fn the_default_scheme_looks_like_before() {
        let colors = derive(&Scheme::default());
        for (color, before) in [
            (colors.shell, 0x070508),
            (colors.background, 0x120f14),
            (colors.timeline, 0x0c0a0e),
            (colors.panel, 0x1c191f),
            (colors.header, 0x2b2a2f),
            (colors.lane, 0x212025),
            (colors.button, 0x38353f),
            (colors.raised, 0x46434d),
            (colors.separator, 0x5c5860),
            (colors.text, 0xd6d3dc),
            (colors.weak_text, 0x8c8896),
            (colors.accent, 0xa855f7),
            (colors.accent_dark, 0x7a3fb5),
            (colors.highlight, 0x835884),
            (colors.green, 0x2fbf5f),
            (colors.red, 0xdc4c54),
        ] {
            assert!(is_close(color, before), "{color:?} is not {before:06x}");
        }
    }

    #[test]
    fn hue_and_saturation_are_the_tint_of_surfaces() {
        let scheme = |hue, saturation| {
            derive(&Scheme {
                hue,
                saturation,
                ..Scheme::default()
            })
        };
        let strongest = |color: Color32| {
            let [r, g, b, _] = color.to_array();
            (r > g && r > b, g > r && g > b, b > r && b > g)
        };
        let (red, green, blue) = (scheme(0, 80), scheme(120, 80), scheme(240, 80));
        let surfaces: [fn(&Palette) -> Color32; 4] =
            [|p| p.panel, |p| p.button, |p| p.lane, |p| p.text];
        for color in surfaces {
            assert!(strongest(color(&red)).0);
            assert!(strongest(color(&green)).1);
            assert!(strongest(color(&blue)).2);
            // As bright as each other, apart from rounding.
            let light = [&red, &green, &blue].map(|colors| lightness_of(luminance(color(colors))));
            assert!((light[0] - light[1]).abs() < 0.01 && (light[1] - light[2]).abs() < 0.01);
            let gray = color(&scheme(120, 0));
            assert!(gray.r() == gray.g() && gray.g() == gray.b());
        }
        assert_eq!(scheme(0, 80).panel, scheme(360, 80).panel);
        // Neither changes the accents, nor what has a meaning.
        assert_eq!((red.accent, red.green), (blue.accent, blue.green));
    }

    #[test]
    fn the_background_makes_a_scheme_dark_or_light() {
        let scheme = |background| {
            derive(&Scheme {
                background,
                ..Scheme::default()
            })
        };
        let mut last = -1.0;
        for background in 0..=100 {
            let colors = scheme(background);
            assert_eq!(colors.is_dark, background < 50);
            let panel = luminance(colors.panel);
            assert!(panel >= last, "{background}");
            last = panel;
            // Lanes are sunken in a light scheme, so that they look like paper.
            let [shell, panel, header, button, raised] = [
                colors.shell,
                colors.panel,
                colors.header,
                colors.button,
                colors.raised,
            ]
            .map(luminance);
            if colors.is_dark {
                assert!(shell <= panel && panel < header && header < button && button < raised);
            } else {
                assert!(shell >= panel && panel > header && header > button && button > raised);
            }
        }
        assert_eq!(
            (scheme(0).panel, scheme(100).panel),
            (Color32::BLACK, WHITE)
        );
    }

    #[test]
    fn highlights_stand_out_more_or_less() {
        for background in [10, 90] {
            let mut last = [0.0; 3];
            for highlights in [0, 25, 50, 75, 100] {
                let colors = derive(&Scheme {
                    background,
                    highlights,
                    ..Scheme::default()
                });
                let now = [colors.button, colors.separator, colors.text]
                    .map(|color| contrast(color, colors.panel));
                for (now, last) in now.iter().zip(last) {
                    assert!(*now >= last, "{highlights}: {now} after {last}");
                }
                last = now;
            }
        }
    }

    #[test]
    fn accents_are_exactly_as_chosen_unless_they_are_muted() {
        let (primary, secondary) = (Color32::from_rgb(10, 200, 90), Color32::from_rgb(1, 2, 250));
        let scheme = |vividness| {
            derive(&Scheme {
                primary,
                secondary,
                vividness,
                ..Scheme::default()
            })
        };
        assert_eq!(scheme(100).accent, primary);
        // The secondary accent keeps its hue, but white text has to be read on it.
        let hue = |color| Hsv::of(color).hue;
        assert!((hue(scheme(100).highlight) - hue(secondary)).abs() < 12.0);
        let gray = scheme(0);
        for color in [gray.accent, gray.highlight].iter().chain(&gray.swatches) {
            assert!(Hsv::of(*color).saturation < 0.02, "{color:?}");
        }
        // Playing and recording can still be told apart.
        assert!(Hsv::of(gray.green).saturation > 0.2 && Hsv::of(gray.red).saturation > 0.2);
        let half = Hsv::of(scheme(50).accent).saturation;
        assert!(half > 0.1 && half < Hsv::of(primary).saturation - 0.1);
    }

    #[test]
    fn swatches_follow_the_scheme_except_for_those_that_were_chosen() {
        let default = Scheme::default();
        let before = derive(&default).swatches;
        for (index, color) in before.iter().enumerate() {
            assert!(
                !before[..index].contains(color),
                "{index} is there twice: {color:?}"
            );
            let hue = Hsv::of(*color).hue;
            let expected = 266.0 + 90.0 + index as f32 * 22.5;
            let apart = (hue - expected).rem_euclid(360.0);
            assert!(!(12.0..348.0).contains(&apart), "{index}: {hue}");
        }
        // Each of these values makes new ones.
        for scheme in [
            Scheme {
                hue: 100,
                ..default
            },
            Scheme {
                saturation: 90,
                ..default
            },
            Scheme {
                vividness: 40,
                ..default
            },
        ] {
            let after = derive(&scheme).swatches;
            assert!(before.iter().zip(after).all(|(a, b)| *a != b));
        }
        // The background does not, so tracks look the same in the dark and in the light.
        let light = Scheme {
            background: 90,
            ..default
        };
        assert_eq!(derive(&light).swatches, before);

        let mut edited = Scheme {
            hue: 100,
            ..default
        };
        let chosen = Color32::from_rgb(1, 2, 3);
        edited.edited[4] = Some(chosen);
        let after = derive(&edited).swatches;
        assert_eq!(after[4], chosen);
        assert_ne!(after[5], before[5]);
    }

    /// Wherever the sliders are, nobody gets lost.
    #[test]
    fn text_can_be_read_in_every_scheme() {
        let presets = ColorScheme::PRESETS.map(|preset| preset.preset().unwrap());
        let mut schemes = presets.to_vec();
        for hue in (0..360).step_by(40) {
            for saturation in [0, 50, 100] {
                for background in [0, 8, 16, 30, 49, 50, 65, 83, 100] {
                    for highlights in [0, 40, 75, 100] {
                        for vividness in [0, 100] {
                            schemes.push(Scheme {
                                hue,
                                saturation,
                                background,
                                highlights,
                                vividness,
                                ..Scheme::default()
                            });
                        }
                    }
                }
            }
        }
        for scheme in schemes {
            let colors = derive(&scheme);
            let check = |text: Color32, behind: Color32, wanted: f32| {
                let contrast = contrast(text, behind);
                // Colours are rounded to 8 bits.
                assert!(
                    contrast > wanted - 0.15,
                    "{contrast}: {text:?} on {behind:?} in {scheme:?}"
                );
            };
            for behind in [
                colors.shell,
                colors.panel,
                colors.header,
                colors.lane,
                colors.global_header,
                colors.global_lane,
                colors.button,
                colors.raised,
                colors.display,
                colors.background,
            ] {
                check(colors.text, behind, TEXT_CONTRAST);
                check(colors.strong_text, behind, TEXT_CONTRAST);
            }
            for behind in [colors.shell, colors.panel, colors.header, colors.button] {
                check(colors.weak_text, behind, WEAK_TEXT_CONTRAST);
            }
            check(colors.heading, colors.panel, TEXT_CONTRAST);
            check(WHITE, colors.highlight, TEXT_CONTRAST);
            check(WHITE, colors.accent_dark, TEXT_CONTRAST);
            check(colors.error_text, colors.error_fill, TEXT_CONTRAST);
            for signal in [colors.green, colors.red] {
                check(signal, colors.button, 2.0);
                check(signal, colors.display, 2.0);
            }
        }
    }

    #[test]
    fn colors_survive_the_way_through_their_hue() {
        for color in [
            Color32::from_rgb(168, 85, 247),
            Color32::from_rgb(255, 212, 0),
            Color32::from_rgb(0, 1, 2),
            Color32::from_rgb(9, 200, 30),
            Color32::from_rgb(70, 70, 70),
            WHITE,
        ] {
            assert_eq!(Hsv::of(color).color(), color);
        }
        // As on the slider: red, yellow, green, blue.
        assert_eq!(
            Hsv::new(60.0, 1.0, 1.0).color(),
            Color32::from_rgb(255, 255, 0)
        );
        assert_eq!(
            Hsv::new(360.0, 1.0, 1.0).color(),
            Color32::from_rgb(255, 0, 0)
        );
        assert_eq!(Hsv::of(Color32::from_rgb(0, 0, 9)).hue, 240.0);
        // The same lightness, whatever the hue.
        for hue in [0.0, 60.0, 130.0, 240.0] {
            for lightness in [0.1, 0.4, 0.9] {
                let is = lightness_of(luminance(tone(hue, 0.9, lightness)));
                assert!((is - lightness).abs() < 0.006, "{hue}: {is}");
            }
        }
        // As defined for the web.
        assert!((contrast(WHITE, Color32::BLACK) - 21.0).abs() < 0.01);
    }
}
