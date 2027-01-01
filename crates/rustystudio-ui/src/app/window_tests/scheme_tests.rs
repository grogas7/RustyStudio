//! The colour scheme: choosing one, and making one in its editor.

use super::project_tests::TestFolder;
use super::*;
use crate::scheme_editor::TILE_HEIGHT;
use crate::theme::{SWATCHES, Scheme, readable, text_on};

/// Where the sliders of the editor are, counted from the left end of their labels, and how long they are.
const SLIDER: [f32; 2] = [210.0, 370.0];
const ACCENT: [f32; 2] = [116.0, 464.0];

impl Window {
    /// Opens the editor from the settings.
    fn with_editor() -> Self {
        let mut window = Self::new();
        window.click("Settings");
        window.click("Show editor…");
        assert!(window.shows("Colour Scheme"));
        // It has faded in by then.
        window.frame(Vec::new());
        window
    }

    /// Enters how much red there is where all colours are shown.
    fn type_red(&mut self, red: &str) {
        self.click_at(self.find("R ") + vec2(18.0, 0.0));
        self.key(CTRL, Key::A);
        self.type_text(red);
        self.key(Modifiers::NONE, Key::Enter);
    }

    fn scheme(&self) -> Scheme {
        self.app.view.settings.scheme()
    }

    /// The left edge and the middle of the row with this name in the editor.
    #[track_caller]
    fn editor_row(&self, name: &str) -> Pos2 {
        let text = format!("{name}:");
        let row = self.texts.iter().find(|(shown, _)| *shown == text);
        row.unwrap_or_else(|| panic!("{name}")).1.left_center()
    }

    /// Where the knob is at a part of the way.
    fn knob(&self, name: &str, [left, length]: [f32; 2], part: f32) -> Pos2 {
        self.editor_row(name) + vec2(left + 6.0 + (length - 12.0) * part, 0.0)
    }

    fn swatch(&self, index: usize) -> Pos2 {
        let width = ACCENT[1] / SWATCHES as f32;
        self.editor_row("Tracks") + vec2(ACCENT[0] + (index as f32 + 0.5) * width, 0.0)
    }

    /// Where the moon, the sun and the palette are on the Welcome page.
    #[track_caller]
    fn tiles(&self) -> [Pos2; 3] {
        let strip = self.fills.iter().find(|(color, rect)| {
            *color == colors().shell && (rect.height() - TILE_HEIGHT).abs() < 0.1
        });
        let strip = strip.expect("the page has it").1;
        [1.0, 3.0, 5.0].map(|sixth| strip.lerp_inside(vec2(sixth / 6.0, 0.5)))
    }

    /// Which of them has an outline.
    #[track_caller]
    fn active_tile(&self) -> usize {
        let outlines = self.strokes.iter().filter(|(color, rect)| {
            *color == colors().accent && (rect.height() - TILE_HEIGHT).abs() < 0.1
        });
        let outlines: Vec<&Rect> = outlines.map(|(_, rect)| rect).collect();
        let [outline] = outlines[..] else {
            panic!("{outlines:?}");
        };
        let mut tiles = self.tiles().into_iter();
        tiles.position(|tile| outline.contains(tile)).unwrap()
    }

    /// The colour of the largest area at a place.
    fn fill_at(&self, pos: Pos2) -> Color32 {
        let fills = self.fills.iter().rev();
        let fill = fills
            .filter(|(color, rect)| color.a() == 255 && rect.contains(pos))
            .max_by(|a, b| a.1.area().total_cmp(&b.1.area()));
        fill.expect("something is painted there").0
    }
}

#[test]
fn moving_the_sliders_changes_the_whole_window_at_once() {
    let mut window = Window::with_editor();
    // The page with the settings, far away from the editor.
    let page = Pos2::new(1400.0, 780.0);
    let before = Scheme::default();
    assert_eq!(window.fill_at(page), colors().panel);
    let dark = colors().panel;

    let (from, to) = (
        window.knob("Hue", SLIDER, 266.0 / 360.0),
        window.knob("Hue", SLIDER, 1.0 / 3.0),
    );
    window.drag(from, to - from);
    let hue = window.scheme().hue;
    assert!(hue.abs_diff(120) <= 1, "{hue}");
    assert_eq!(window.app.view.settings.color_scheme, ColorScheme::Custom);
    assert_eq!(
        Scheme {
            hue: 266,
            ..window.scheme()
        },
        before
    );
    assert_ne!(colors().panel, dark);
    assert_eq!(window.fill_at(page), colors().panel);
    assert_eq!(window.ctx.global_style().visuals.panel_fill, colors().panel);

    // A click is enough as well, and the other values stay.
    window.click_at(window.knob("Background", SLIDER, 0.9));
    assert_eq!((window.scheme().background, window.scheme().hue), (90, hue));
    assert!(!window.ctx.global_style().visuals.dark_mode);
    assert_eq!(window.fill_at(page), colors().panel);
    for (name, value) in [
        (
            "Saturation",
            (|scheme| scheme.saturation) as fn(Scheme) -> u16,
        ),
        ("Highlights", |scheme| scheme.highlights),
        ("Vividness", |scheme| scheme.vividness),
    ] {
        for (part, expected) in [(0.0, 0), (1.0, 100), (0.5, 50)] {
            let last = colors();
            window.click_at(window.knob(name, SLIDER, part));
            assert_eq!(value(window.scheme()), expected, "{name}");
            if expected == 50 {
                assert_ne!(colors(), last, "{name}");
            }
        }
    }
    // None of this is any business of the control thread.
    assert!(window.commands.try_iter().next().is_none());
}

#[test]
fn numbers_can_be_typed_and_arrow_keys_work() {
    let mut window = Window::with_editor();
    let field = |window: &Window| window.editor_row("Background") + vec2(156.0, 0.0);
    window.click_at(field(&window));
    window.key(CTRL, Key::A);
    window.type_text("70");
    window.key(Modifiers::NONE, Key::Enter);
    assert_eq!(window.scheme().background, 70);
    // More than there is.
    window.click_at(field(&window));
    window.key(CTRL, Key::A);
    window.type_text("700");
    window.key(Modifiers::NONE, Key::Enter);
    assert_eq!(window.scheme().background, 100);
    // Letters that are typed do not work as shortcuts, and nothing else has happened.
    assert!(window.commands.try_iter().next().is_none());

    // From the field to its slider.
    window.click_at(field(&window));
    window.key(Modifiers::NONE, Key::Tab);
    window.key(Modifiers::NONE, Key::ArrowLeft);
    window.key(Modifiers::NONE, Key::ArrowLeft);
    window.key(Modifiers::NONE, Key::ArrowRight);
    assert_eq!(window.scheme().background, 99);
}

#[test]
fn accents_are_dragged_or_picked() {
    let mut window = Window::with_editor();
    window.click("Edit 1");
    window.click("clip1.wav");
    window.sent_commands();
    let outline = |window: &Window, color: Color32| {
        let strokes = window.strokes.iter();
        strokes.filter(|(stroke, _)| *stroke == color).count()
    };
    let purple = colors().accent;
    assert!(outline(&window, purple) > 0);

    // To green.
    let from = window.knob("Primary Accent", ACCENT, 0.75);
    window.drag(
        from,
        window.knob("Primary Accent", ACCENT, 1.0 / 3.0) - from,
    );
    let green = window.scheme().primary;
    assert!(
        green.g() > 200 && green.r() < 120 && green.b() < 120,
        "{green:?}"
    );
    assert_eq!(colors().accent, green);
    assert!(outline(&window, purple) == 0 && outline(&window, green) > 0);

    // A click shows all colours instead. The numbers are in the order red, green and blue.
    let bar = window.knob("Secondary Accent", ACCENT, 0.5);
    let before = window.scheme();
    window.click_at(bar);
    assert_eq!(window.scheme(), before);
    window.type_red("10");
    let after = window.scheme();
    assert_eq!(after.secondary.r(), 10);
    assert_eq!(after.secondary.g(), before.secondary.g());
    assert_ne!(after, before);
    assert_eq!(after.primary, green);
}

#[test]
fn swatches_color_the_tracks_and_can_be_edited() {
    let mut window = Window::with_editor();
    let clip = |window: &Window| window.app.view.clip_color(1);
    // The first track has the ninth one.
    let first = colors().swatches[8];
    assert_eq!(clip(&window), first);
    assert!(window.fills.iter().any(|(color, _)| *color == first));
    window.click_at(window.swatch(8));
    window.type_red("255");
    window.key(Modifiers::NONE, Key::Escape);
    let edited = Color32::from_rgb(255, first.g(), first.b());
    assert_eq!(window.scheme().edited[8], Some(edited));
    assert_eq!(clip(&window), edited);

    // Another hue makes new ones, apart from that.
    let other = window.app.view.clip_color(2);
    window.click_at(window.knob("Hue", SLIDER, 0.1));
    assert_eq!(clip(&window), edited);
    assert_ne!(window.app.view.clip_color(2), other);
    assert_eq!(window.app.view.clip_color(2), colors().swatches[11]);

    // It can follow the scheme again.
    window.click_with(PointerButton::Secondary, window.swatch(8));
    window.click("Use the Colour of the Scheme");
    assert_eq!(window.scheme().edited, [None; SWATCHES]);
    assert_ne!(clip(&window), edited);
    // The names of clips can be read on all of them.
    for color in colors().swatches {
        let title = colors().lane.lerp_to_gamma(color, 0.5);
        assert_ne!(readable(colors().text, title), title);
    }
}

#[test]
fn presets_replace_everything_but_keep_the_own_scheme() {
    let mut window = Window::with_editor();
    window.click_at(window.knob("Saturation", SLIDER, 0.5));
    let own = window.scheme();
    assert_eq!(own.saturation, 50);
    // Both the page and the editor show it.
    assert_eq!(window.places("Custom").len(), 2);
    for (from, preset) in [
        ("Custom", ColorScheme::HighContrast),
        ("High Contrast", ColorScheme::MidnightBlue),
        ("Midnight Blue", ColorScheme::Light),
    ] {
        window.click(from);
        // In the list, which is in front.
        let entries = window.places(preset.label());
        window.click_at(*entries.last().unwrap());
        assert_eq!(window.app.view.settings.color_scheme, preset);
        assert_eq!(Some(window.scheme()), preset.preset());
    }
    window.click("Light");
    window.click("Custom");
    assert_eq!(window.scheme(), own);

    // The editor closes with its cross, and opens again.
    window.app.shell.scheme_editor = false;
    window.frame(Vec::new());
    assert!(!window.shows("Colour Scheme"));
    window.click("Show editor…");
    window.click("Show editor…");
    assert!(window.shows("Colour Scheme"));
}

#[test]
fn the_welcome_page_has_the_moon_the_sun_and_the_palette() {
    let mut window = Window::new();
    window.click("Welcome");
    let is_dark = |window: &Window| window.ctx.global_style().visuals.dark_mode;
    let chosen = |window: &Window| window.app.view.settings.color_scheme;
    let [moon, sun, palette] = window.tiles();
    assert_eq!((window.active_tile(), is_dark(&window)), (0, true));
    window.click_at(sun);
    assert_eq!(chosen(&window), ColorScheme::Light);
    assert_eq!((window.active_tile(), is_dark(&window)), (1, false));
    // All of the page follows.
    assert_eq!(window.fill_at(Pos2::new(4.0, 790.0)), colors().panel);
    window.click_at(moon);
    assert_eq!(chosen(&window), ColorScheme::WaveformDark);
    assert_eq!((window.active_tile(), is_dark(&window)), (0, true));

    // There is no own scheme yet. The editor begins with the one that is chosen.
    window.click_at(palette);
    assert!(window.app.shell.scheme_editor && window.shows("Colour Scheme"));
    assert_eq!(
        (window.active_tile(), window.scheme()),
        (0, Scheme::default())
    );
    window.frame(Vec::new());
    window.click_at(window.knob("Hue", SLIDER, 0.5));
    let own = window.scheme();
    assert!(own.hue.abs_diff(180) <= 1, "{}", own.hue);
    assert_eq!(window.active_tile(), 2);
    window.app.shell.scheme_editor = false;
    window.frame(Vec::new());

    // It is there again with another click.
    window.click_at(sun);
    assert_eq!(window.active_tile(), 1);
    window.click_at(palette);
    assert_eq!((window.active_tile(), window.scheme()), (2, own));
    assert!(window.app.shell.scheme_editor);
    window.app.shell.scheme_editor = false;

    // The other presets are in the editor as well, so the palette does not replace them.
    for preset in [ColorScheme::MidnightBlue, ColorScheme::HighContrast] {
        window.app.view.settings.color_scheme = preset;
        window.frame(Vec::new());
        window.frame(Vec::new());
        assert_eq!(window.active_tile(), 2);
        window.click_at(palette);
        assert_eq!(chosen(&window), preset);
        window.app.shell.scheme_editor = false;
        window.frame(Vec::new());
    }
    assert_eq!(window.app.view.settings.custom_scheme, Some(own));
    assert!(window.commands.try_iter().next().is_none());
}

/// They have a fill of their own, which is dark in a light window as well.
#[test]
fn buttons_that_stand_out_can_be_read_in_every_scheme() {
    let folder = TestFolder::new("scheme-buttons");
    let mut window = Window::new();
    window.is_open(Some(&folder.project("song")), true);
    window.click("Welcome");
    let color = |window: &Window, text: &str| {
        let shown = window.texts.iter().zip(&window.text_colors);
        let mut shown = shown.filter(|((shown, _), _)| shown == text);
        *shown.next().unwrap_or_else(|| panic!("{text}")).1
    };
    for preset in ColorScheme::PRESETS {
        window.app.view.settings.color_scheme = preset;
        window.frame(Vec::new());
        window.frame(Vec::new());
        let expected = text_on(colors().highlight);
        assert_eq!(color(&window, "Open Edit"), expected, "{preset:?}");
        window.click("New Project");
        // It has faded in by then.
        for _ in 0..20 {
            window.frame(Vec::new());
        }
        assert_eq!(color(&window, "Save"), expected, "{preset:?}");
        window.click("Cancel");
    }
}

#[test]
fn there_is_no_own_scheme_at_first() {
    let mut window = Window::with_editor();
    window.click("Waveform Dark");
    assert!(window.shows("High Contrast") && !window.shows("Custom"));
}

/// Saved as soon as the button is released, and there again before the first frame of the next start.
#[test]
fn the_scheme_is_there_again_after_a_restart() {
    let folder = TestFolder::new("scheme");
    let file = folder.folders().settings_file();
    let mut window = Window::with_editor();
    window.app.folders = Some(folder.folders());
    let knob = window.knob("Hue", SLIDER, 0.0);
    let button = |pressed| Event::PointerButton {
        pos: knob,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![Event::PointerMoved(knob), button(true)]);
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.scheme().hue < 5);
    assert!(!file.exists(), "it may be moved further");
    window.frame(vec![button(false)]);
    window.frame(Vec::new());
    assert!(file.exists());
    window.click_at(window.swatch(2));
    window.type_red("7");
    window.app.view.settings.display_scale = 125;
    window.frame(Vec::new());
    let (scheme, look) = (window.scheme(), colors());
    assert_eq!(scheme.edited[2].unwrap().r(), 7);

    // Another window on this thread begins with the default scheme.
    drop(window);
    let window = Window::new();
    assert_ne!(colors(), look);
    drop(window);
    let (settings, problem) = Settings::load(&file);
    assert_eq!((settings.scheme(), problem), (scheme, None));
    let (mut app, ..) = super::super::tests::app_with(settings);
    let ctx = Context::default();
    app.set_up(&ctx);
    assert_eq!(colors(), look);
    assert_eq!(ctx.global_style().visuals.panel_fill, look.panel);
    let mut output = ctx.run_ui(RawInput::default(), |_| {});
    output.textures_delta.clear();
    assert_eq!(ctx.zoom_factor(), 1.25);
}

#[test]
fn schemes_are_saved_to_files_and_loaded_again() {
    let folder = TestFolder::new("scheme-files");
    let mut window = Window::with_editor();
    window.click_at(window.knob("Background", SLIDER, 0.3));
    let own = window.scheme();
    window.click("💾");
    assert_eq!(window.dialog.take(), Some(Dialog::SaveScheme));
    let file = folder.project("x").with_file_name("night.v2");
    window
        .app
        .file_chosen(Dialog::SaveScheme, Some(file.clone()));
    let file = file.with_file_name("night.v2.rustyscheme");
    assert_eq!(Scheme::load(&file), Ok(own));
    assert_eq!(window.app.view.error, None);

    window.app.view.settings.color_scheme = ColorScheme::Light;
    window.app.view.settings.custom_scheme = None;
    window.frame(Vec::new());
    // The page with the settings has the same icon.
    let save = window.find("💾");
    let icons = window.places("🗀");
    let load = icons.iter().find(|icon| (icon.y - save.y).abs() < 5.0);
    window.click_at(*load.unwrap());
    assert_eq!(window.dialog.take(), Some(Dialog::OpenScheme));
    // Without a file, nothing happens.
    window.app.file_chosen(Dialog::OpenScheme, None);
    assert_eq!(window.app.view.settings.color_scheme, ColorScheme::Light);
    window.app.file_chosen(Dialog::OpenScheme, Some(file));
    assert_eq!(window.scheme(), own);
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.ctx.global_style().visuals.dark_mode);
    assert_eq!(window.places("Custom").len(), 2);

    // Anything else leaves the scheme as it is.
    let project = folder.project("song");
    window.app.file_chosen(Dialog::OpenScheme, Some(project));
    window.frame(Vec::new());
    assert!(
        window
            .app
            .view
            .error
            .as_ref()
            .unwrap()
            .contains("not a colour scheme")
    );
    assert_eq!(window.scheme(), own);
    // Other files are not replaced without a question, which the dialog only asks about complete names.
    window.app.file_chosen(
        Dialog::SaveScheme,
        Some(folder.project("y").with_file_name("night.v2")),
    );
    assert!(
        window
            .app
            .view
            .error
            .as_ref()
            .unwrap()
            .contains("exists already")
    );
}
