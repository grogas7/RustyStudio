//! What surrounds the edit: the menu bar, the tabs, and the pages without any content of
//! their own.

use egui::containers::menu::MenuConfig;
use egui::{
    Align, Align2, Button, Color32, CornerRadius, FontId, Id, Layout, MenuBar, Modal, Response,
    RichText, Role, Sense, Ui, WidgetInfo, pos2, vec2,
};

use crate::action::Action;
use crate::app::ViewState;
use crate::projects::name_of;
use crate::theme::{self, colors};
use crate::timeline::Zoom;
use crate::widgets::icon;

pub(crate) const MENU_HEIGHT: f32 = 24.0;
pub(crate) const TABS_HEIGHT: f32 = 25.0;

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// The most important parts of the program that others have made.
const CREDITS: [&str; 6] = [
    "egui and eframe: the window",
    "cpal: audio devices",
    "clack: CLAP plugins",
    "vst3 (coupler-rs): VST3 plugins",
    "ASIO SDK by Steinberg, under its GPLv3 option: ASIO devices, in builds for Windows",
    "ASIO and VST are trademarks of Steinberg Media Technologies GmbH.",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Welcome,
    Projects,
    Settings,
    Edit,
}

/// A part of the window that can be hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    Left,
    Browser,
    Mixer,
    /// The panel with the plugins of all tracks and buses.
    Plugins,
    /// The window with the settings of the audio device.
    Device,
}

/// Which parts of the window are visible. All of this lasts for the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shell {
    pub tab: Tab,
    /// Whether there is a tab for the edit.
    pub edit_open: bool,
    pub left: bool,
    pub browser: bool,
    pub mixer: bool,
    pub plugins: bool,
    pub device: bool,
    pub about: bool,
}

impl Default for Shell {
    fn default() -> Self {
        Self {
            tab: Tab::Edit,
            edit_open: true,
            left: true,
            browser: true,
            mixer: false,
            plugins: false,
            device: false,
            about: false,
        }
    }
}

impl Shell {
    /// Carries out the actions that only have to do with the window, and ignores the others.
    pub fn perform(&mut self, action: &Action) {
        match action {
            Action::ShowAbout => self.about = true,
            Action::OpenTab(tab) => {
                self.tab = *tab;
                self.edit_open |= *tab == Tab::Edit;
            }
            Action::CloseEdit => {
                self.edit_open = false;
                if self.tab == Tab::Edit {
                    self.tab = Tab::Welcome;
                }
            }
            Action::Toggle(pane) => {
                let visible = match pane {
                    Pane::Left => &mut self.left,
                    Pane::Browser => &mut self.browser,
                    Pane::Mixer => &mut self.mixer,
                    Pane::Plugins => &mut self.plugins,
                    Pane::Device => &mut self.device,
                };
                *visible = !*visible;
            }
            _ => {}
        }
    }
}

/// The menu bar. `has_selection` is whether any clip is selected.
pub(crate) fn show_menus(
    ui: &mut Ui,
    shell: &Shell,
    view: &ViewState,
    has_selection: bool,
    actions: &mut Vec<Action>,
) {
    let config = MenuConfig::new().style(theme::menu_style);
    MenuBar::new()
        .config(config)
        .style(theme::menu_style)
        .ui(ui, |ui| {
            ui.spacing_mut().button_padding = vec2(8.0, 3.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut menu = |name: &str, entries: &[Entry]| {
                ui.menu_button(name, |ui| {
                    ui.set_min_width(210.0);
                    ui.spacing_mut().button_padding = vec2(6.0, 3.0);
                    for entry in entries {
                        show_entry(ui, entry, shell, view, has_selection, actions);
                    }
                });
            };
            let show_or_hide = |visible, name| {
                let verb = if visible { "Hide" } else { "Show" };
                format!("{verb} {name}")
            };
            let left = show_or_hide(shell.left, "Left Panel");
            let browser = show_or_hide(shell.browser, "Browser");
            let mixer = show_or_hide(shell.mixer, "Mixer");
            let plugins = show_or_hide(shell.plugins, "Plugins");
            let device = show_or_hide(shell.device, "Device Settings");
            use Entry::{Do, RecentProjects, Separator};
            menu(
                "File",
                &[
                    Do("New", Action::NewProject),
                    Do("Open…", Action::OpenProject),
                    RecentProjects,
                    Separator,
                    Do("Save", Action::SaveProject),
                    Do("Save As…", Action::SaveProjectAs),
                    Separator,
                    Do("Quit", Action::Quit),
                ],
            );
            menu(
                "Edit",
                &[
                    Do("Undo", Action::Undo),
                    Do("Redo", Action::Redo),
                    Separator,
                    Do("Select All Clips", Action::SelectAllClips),
                    Do("Clear Selection", Action::ClearSelection),
                ],
            );
            menu(
                "View",
                &[
                    Do("Zoom In", Action::Zoom(Zoom::In)),
                    Do("Zoom Out", Action::Zoom(Zoom::Out)),
                    Do("Zoom to Fit", Action::Zoom(Zoom::Fit)),
                    Separator,
                    Do(&left, Action::Toggle(Pane::Left)),
                    Do(&browser, Action::Toggle(Pane::Browser)),
                    Do(&mixer, Action::Toggle(Pane::Mixer)),
                    Do(&plugins, Action::Toggle(Pane::Plugins)),
                    Do(&device, Action::Toggle(Pane::Device)),
                ],
            );
            menu(
                "Help",
                &[
                    Do("Check for Updates…", Action::CheckForUpdates),
                    Separator,
                    Do("About RustyStudio", Action::ShowAbout),
                ],
            );
        });
}

enum Entry<'a> {
    Do(&'a str, Action),
    /// A menu of its own.
    RecentProjects,
    Separator,
}

fn show_entry(
    ui: &mut Ui,
    entry: &Entry,
    shell: &Shell,
    view: &ViewState,
    has_selection: bool,
    actions: &mut Vec<Action>,
) {
    match entry {
        Entry::Do(name, action) => {
            let available = action.is_available(shell, view, has_selection);
            let button = Button::new(*name).shortcut_text(action.keys());
            if ui.add_enabled(available, button).clicked() {
                actions.push(action.clone());
            }
        }
        Entry::RecentProjects => {
            let recent = &view.settings.recent_projects;
            ui.add_enabled_ui(!recent.is_empty(), |ui| {
                ui.menu_button("Recent Projects", |ui| {
                    for path in recent {
                        let button = ui.button(name_of(path));
                        let button = button.on_hover_text(path.display().to_string());
                        if button.clicked() {
                            actions.push(Action::OpenRecent(path.clone()));
                        }
                    }
                });
            });
        }
        Entry::Separator => {
            ui.separator();
        }
    }
}

/// The tabs, and what the audio device is doing on the right.
pub(crate) fn show_tabs(ui: &mut Ui, shell: &Shell, view: &ViewState, actions: &mut Vec<Action>) {
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (tab, icon, name) in [
            (Tab::Welcome, icon::HOME, "Welcome"),
            (Tab::Projects, icon::FOLDER, "Projects"),
            (Tab::Settings, icon::SETTINGS, "Settings"),
        ] {
            if show_tab(ui, icon, name, shell.tab == tab, 0.0).clicked() {
                actions.push(Action::OpenTab(tab));
            }
        }
        if shell.edit_open {
            const CLOSE_WIDTH: f32 = 16.0;
            let active = shell.tab == Tab::Edit;
            let response = show_tab(ui, icon::EDIT, "Edit 1", active, CLOSE_WIDTH);
            let cross = response
                .rect
                .with_min_x(response.rect.right() - CLOSE_WIDTH - 3.0);
            let close = ui.interact(cross, Id::unique("close edit"), Sense::click());
            close.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Close Edit 1"));
            let color = match (active, close.hovered()) {
                (true, _) => Color32::WHITE,
                (false, true) => colors().strong_text,
                (false, false) => colors().weak_text,
            };
            let font = FontId::proportional(14.0);
            let center = cross.center();
            ui.painter()
                .text(center, Align2::CENTER_CENTER, icon::CLOSE, font, color);
            if close
                .on_hover_text("Closes the tab. The edit stays as it is.")
                .clicked()
            {
                actions.push(Action::CloseEdit);
            } else if response.clicked() {
                actions.push(Action::OpenTab(Tab::Edit));
            }
        }
        ui.add_enabled(false, Button::new("+").frame(false))
            .on_disabled_hover_text("Not available yet");

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let telemetry = &view.telemetry;
            let text = match &view.device {
                Some((backend, _)) => format!(
                    "{}   {} Hz   {:.2} ms",
                    backend.label(),
                    telemetry.sample_rate,
                    telemetry.latency_ms
                ),
                None => "No audio device".into(),
            };
            let button = Button::new(RichText::new(text).size(11.5)).selected(shell.device);
            if ui
                .add(button)
                .on_hover_text("Audio device settings")
                .clicked()
            {
                actions.push(Action::Toggle(Pane::Device));
            }
        });
    });
}

/// `extra` is additional space at the right end.
fn show_tab(ui: &mut Ui, icon: &str, name: &str, active: bool, extra: f32) -> Response {
    let color = if active {
        Color32::WHITE
    } else {
        colors().text
    };
    let font = FontId::proportional(13.0);
    let label = ui
        .painter()
        .layout_no_wrap(format!("{icon}  {name}"), font, color);
    let size = vec2(label.size().x + 20.0 + extra, ui.available_height() - 2.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, name));
    let fill = match (active, response.hovered() || response.has_focus()) {
        (true, _) => colors().highlight,
        (false, true) => colors().raised,
        (false, false) => colors().panel,
    };
    let corners = CornerRadius {
        nw: 3,
        ne: 3,
        ..CornerRadius::ZERO
    };
    ui.painter().rect_filled(rect, corners, fill);
    let position = pos2(rect.left() + 10.0, rect.center().y - label.size().y / 2.0);
    ui.painter().galley(position, label, color);
    response
}

pub(crate) fn show_welcome(ui: &mut Ui, actions: &mut Vec<Action>) {
    page_center(ui, |ui| {
        ui.label(
            RichText::new("RustyStudio")
                .size(42.0)
                .color(colors().heading),
        );
        ui.add_space(6.0);
        ui.label(RichText::new("A digital audio workstation written in Rust").size(15.0));
        ui.weak(concat!("Version ", env!("CARGO_PKG_VERSION")));
        ui.add_space(22.0);
        let button = Button::new(RichText::new("Open Edit").size(15.0))
            .fill(colors().highlight)
            .min_size(vec2(150.0, 34.0));
        if ui.add(button).clicked() {
            actions.push(Action::OpenTab(Tab::Edit));
        }
    });
}

fn page_center(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.3);
        contents(ui);
    });
}

/// Shows who made this and under which terms. Returns whether it stays open.
pub(crate) fn show_about(ui: &Ui) -> bool {
    let modal = Modal::new(Id::unique("about")).show(ui.ctx(), |ui| {
        ui.set_width(400.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("RustyStudio")
                    .size(24.0)
                    .color(colors().heading),
            );
            ui.label(concat!("Version ", env!("CARGO_PKG_VERSION")));
            ui.add_space(8.0);
            ui.label(
                "This program is free software: you can redistribute it and modify it under the \
                 terms of the GNU General Public License, version 3 or any later version. It comes \
                 with absolutely no warranty.",
            );
            ui.add_space(8.0);
            ui.hyperlink(REPOSITORY);
            ui.add_space(12.0);
            ui.label(RichText::new("Made with").color(colors().heading));
            for credit in CREDITS {
                ui.weak(credit);
            }
            ui.add_space(12.0);
            ui.button("Close").clicked()
        })
        .inner
    });
    !modal.should_close() && !modal.inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_can_be_switched_closed_and_opened_again() {
        let mut shell = Shell::default();
        assert!(shell.tab == Tab::Edit && shell.edit_open);
        shell.perform(&Action::OpenTab(Tab::Settings));
        assert!(shell.tab == Tab::Settings && shell.edit_open);
        // Closing a tab in the background does not change the current one.
        shell.perform(&Action::CloseEdit);
        assert!(shell.tab == Tab::Settings && !shell.edit_open);
        shell.perform(&Action::OpenTab(Tab::Edit));
        assert!(shell.tab == Tab::Edit && shell.edit_open);
        shell.perform(&Action::CloseEdit);
        assert!(shell.tab == Tab::Welcome && !shell.edit_open);
    }

    #[test]
    fn panes_can_be_shown_and_hidden() {
        let mut shell = Shell::default();
        for pane in [
            Pane::Left,
            Pane::Browser,
            Pane::Mixer,
            Pane::Plugins,
            Pane::Device,
        ] {
            shell.perform(&Action::Toggle(pane));
        }
        assert!(!shell.left && !shell.browser);
        assert!(shell.mixer && shell.plugins && shell.device);
        shell.perform(&Action::Toggle(Pane::Browser));
        assert!(shell.browser);
        shell.perform(&Action::ShowAbout);
        assert!(shell.about);
        // The rest is not up to the shell.
        let before = shell.clone();
        shell.perform(&Action::AddTrack);
        assert_eq!(shell, before);
    }

    #[test]
    fn actions_are_only_available_when_they_make_sense() {
        let mut shell = Shell::default();
        let mut view = ViewState::default();
        let available = |action: Action, shell: &Shell, view: &ViewState| {
            action.is_available(shell, view, false)
        };
        assert!(!available(Action::Undo, &shell, &view));
        view.can_undo = true;
        assert!(available(Action::Undo, &shell, &view));
        assert!(!available(Action::Redo, &shell, &view));
        assert!(!available(Action::SelectAllClips, &shell, &view));
        assert!(!available(Action::ImportWav, &shell, &view));
        view.arrangement.add_track(1);
        assert!(available(Action::ImportWav, &shell, &view));
        assert!(!available(Action::ClearSelection, &shell, &view));
        assert!(Action::ClearSelection.is_available(&shell, &view, true));
        assert!(available(Action::Zoom(Zoom::Fit), &shell, &view));
        shell.tab = Tab::Settings;
        assert!(!available(Action::Zoom(Zoom::Fit), &shell, &view));
        assert!(available(Action::Quit, &shell, &view));
    }
}
