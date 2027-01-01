//! The page to begin with: a new project or a recent one, the settings of the audio device, which are the
//! [same](crate::device_panel) as everywhere else, and the colour scheme.

use egui::{Align, Button, Frame, Layout, Margin, RichText, ScrollArea, Ui, vec2};
use rustystudio_core::message::{AudioCommand, ProjectStatus};

use crate::action::Action;
use crate::app::ViewState;
use crate::device_panel;
use crate::recent::{self, RecentFiles};
use crate::scheme_editor;
use crate::shell::Tab;
use crate::theme::colors;
use crate::widgets::{main_button, section};

/// In wider windows, there is space on both sides.
const MAX_WIDTH: f32 = 1240.0;
/// What the settings of the device need. Those of the colours are as wide.
const SETTINGS_WIDTH: f32 = 592.0;
const GAP: f32 = 28.0;
/// Less than that for the list, and the settings go below it.
const MIN_LIST_WIDTH: f32 = 300.0;

pub(crate) fn show(
    ui: &mut Ui,
    status: &ProjectStatus,
    files: &RecentFiles,
    view: &mut ViewState,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let width = (ui.available_width() - 2.0 * 16.0).clamp(0.0, MAX_WIDTH);
        let side = (ui.available_width() - width) / 2.0;
        ui.add_space(16.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.x = 8.0;
                show_header(ui, status, actions);
                ui.add_space(10.0);
                let list_width = width - SETTINGS_WIDTH - GAP;
                let is_wide = list_width >= MIN_LIST_WIDTH;
                let column = |ui: &mut Ui, width: f32, contents: &mut dyn FnMut(&mut Ui)| {
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        contents(ui);
                    });
                };
                let paths = view.settings.recent_projects.clone();
                let projects = |ui: &mut Ui, actions: &mut Vec<Action>| {
                    section(ui, "Recent Projects");
                    ui.add_space(6.0);
                    recent::show_list(ui, &paths, files, actions);
                };
                let mut settings = |ui: &mut Ui, actions: &mut Vec<Action>| {
                    device_panel::show_on_page(ui, view, commands);
                    ui.add_space(12.0);
                    scheme_editor::show_on_page(ui, &mut view.settings, actions);
                };
                if is_wide {
                    ui.horizontal_top(|ui| {
                        column(ui, list_width, &mut |ui| projects(ui, actions));
                        ui.add_space(GAP - 8.0);
                        column(ui, SETTINGS_WIDTH - 8.0, &mut |ui| settings(ui, actions));
                    });
                } else {
                    column(ui, width, &mut |ui| projects(ui, actions));
                    ui.add_space(12.0);
                    column(ui, width, &mut |ui| settings(ui, actions));
                }
                ui.add_space(16.0);
            });
        });
    });
}

/// The name of the program, and what to begin with.
fn show_header(ui: &mut Ui, status: &ProjectStatus, actions: &mut Vec<Action>) {
    let frame = Frame::new()
        .fill(colors().shell)
        .corner_radius(6.0)
        .inner_margin(Margin::symmetric(20, 14));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    let name = RichText::new("RustyStudio").size(28.0);
                    ui.label(name.color(colors().heading));
                    ui.add_space(4.0);
                    ui.weak(concat!("Version ", env!("CARGO_PKG_VERSION")));
                });
                let changes = if status.dirty { " (not saved)" } else { "" };
                ui.label(format!("Open now: {}{changes}", status.name()));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // From the right.
                for (name, action) in [
                    ("Open Project…", Action::OpenProject),
                    ("New Project", Action::NewProject),
                    ("Open Edit", Action::OpenTab(Tab::Edit)),
                ] {
                    let text = RichText::new(name).size(14.0);
                    let button = if matches!(action, Action::OpenTab(_)) {
                        main_button(text)
                    } else {
                        Button::new(text)
                    };
                    if ui.add(button.min_size(vec2(128.0, 32.0))).clicked() {
                        actions.push(action);
                    }
                }
            });
        });
    });
}
