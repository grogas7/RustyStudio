//! The browser on the right: plugins, audio files and tracks. A double click uses an entry for
//! the selected track, or for plugins also the selected bus. All of that happens through the same commands as elsewhere.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use egui::{Align2, Button, FontId, Frame, Margin, Panel, ScrollArea, Sense, TextEdit, Ui, vec2};
use rustystudio_core::mixer::StripId;
use rustystudio_core::plugin::{PluginDescriptor, PluginFormat};

use crate::action::Action;
use crate::app::ViewState;
use crate::shell::{Pane, Shell};
use crate::theme::colors;
use crate::track_controls::decibels;
use crate::widgets::{Row, icon};

pub(crate) const WIDTH: f32 = 288.0;

const TAB_HEIGHT: f32 = 15.0;
const SIDEBAR_WIDTH: f32 = 98.0;
const ROW_HEIGHT: f32 = 16.0;
const INDENT: f32 = 14.0;

/// For what is only there for the layout. The roadmap has no milestone for it.
const LATER: &str = "Not available yet";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BrowserTab {
    #[default]
    Plugin,
    Files,
    Search,
    Tracks,
}

/// Something in the browser that can be selected and used.
#[derive(Debug, Clone, PartialEq)]
enum Item {
    Plugin(PluginDescriptor),
    File(PathBuf),
    Track(u64),
}

impl Item {
    /// What a double click does.
    fn action(&self) -> Action {
        match self {
            Self::Plugin(plugin) => Action::LoadPlugin(plugin.clone()),
            Self::File(path) => Action::ImportFile(path.clone()),
            Self::Track(id) => Action::Select(StripId::Track(*id)),
        }
    }

    /// The name of the button that does the same.
    fn verb(&self) -> &'static str {
        match self {
            Self::Plugin(_) => "Load",
            Self::File(_) => "Import",
            Self::Track(_) => "Select",
        }
    }

    fn name(&self, view: &ViewState) -> String {
        match self {
            Self::Plugin(plugin) => plugin.name.clone(),
            Self::File(path) => file_name(path),
            Self::Track(id) => {
                let track = view.arrangement.track(*id);
                track.map(|track| track.name.clone()).unwrap_or_default()
            }
        }
    }
}

pub(crate) struct Browser {
    pub tab: BrowserTab,
    /// What to search for. It stays the same from one tab to another.
    pub query: String,
    /// Plugins are grouped, or else they are one long list.
    show_folders: bool,
    /// The groups of plugins that are folded up.
    folded: BTreeSet<String>,
    selected: Option<Item>,
    /// Where the last imported file came from, or the user's music before that.
    folder: Option<PathBuf>,
    /// The WAV files in a folder, as they were when they were last looked up.
    files: Option<(PathBuf, Vec<PathBuf>)>,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            tab: BrowserTab::default(),
            query: String::new(),
            show_folders: true,
            folded: BTreeSet::new(),
            selected: None,
            folder: music_folder(),
            files: None,
        }
    }
}

impl Browser {
    /// Remembers the folder of a file that has been imported.
    pub fn file_imported(&mut self, path: &Path) {
        // The test tone does not come from any folder.
        let folder = path.parent().filter(|folder| folder.is_absolute());
        if let Some(folder) = folder {
            self.folder = Some(folder.to_owned());
        }
    }

    /// The folder whose files are listed.
    pub fn audio_folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        shell: &Shell,
        view: &ViewState,
        selected_track: Option<u64>,
        actions: &mut Vec<Action>,
    ) {
        ui.spacing_mut().item_spacing.y = 0.0;
        self.show_tabs(ui, actions);
        ui.add_space(4.0);
        Row::new("Tags").icon(icon::CLOSED).later(LATER).show(ui);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(icon::SEARCH);
            let search = TextEdit::singleline(&mut self.query)
                .hint_text("Search")
                .desired_width(ui.available_width() - 14.0);
            ui.add(search).accessible_name("Search the browser");
        });
        ui.add_space(4.0);

        let frame = Frame::new().fill(colors().panel);
        Panel::bottom("browser footer")
            .exact_size(28.0)
            .frame(frame.inner_margin(Margin::symmetric(6, 0)))
            .show_separator_line(false)
            .show(ui, |ui| self.show_footer(ui, shell, view, actions));
        Panel::left("browser sidebar")
            .exact_size(SIDEBAR_WIDTH)
            .resizable(false)
            .frame(frame)
            .show_separator_line(false)
            .show(ui, |ui| self.show_sidebar(ui));
        let frame = Frame::new().fill(colors().shell);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            Row::new("Name").title().show(ui);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                self.show_list(ui, view, selected_track, actions);
            });
        });
    }

    fn open(&mut self, tab: BrowserTab) {
        self.tab = tab;
        // Shows files that have been added in the meantime.
        self.files = None;
    }

    fn show_tabs(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        const CLOSE_WIDTH: f32 = 16.0;
        use BrowserTab::{Files, Plugin, Search, Tracks};
        let rows: [&[(&str, Option<BrowserTab>)]; 2] = [
            &[
                ("Actions", None),
                ("Files", Some(Files)),
                ("Search", Some(Search)),
                ("Tracks", Some(Tracks)),
            ],
            &[
                ("Markers", None),
                ("Plugin", Some(Plugin)),
                ("Assistant", None),
            ],
        ];
        ui.spacing_mut().item_spacing.x = 1.0;
        for (row, end) in rows.into_iter().zip([icon::CLOSE, "+"]) {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - CLOSE_WIDTH) / row.len() as f32 - 1.0;
                for (name, tab) in row {
                    let active = *tab == Some(self.tab);
                    if tab_cell(ui, name, width, active, tab.is_some()) {
                        self.open(tab.unwrap_or_default());
                    }
                }
                let is_close = end == icon::CLOSE;
                if tab_cell(ui, end, CLOSE_WIDTH - 1.0, false, is_close) {
                    actions.push(Action::Toggle(Pane::Browser));
                }
            });
            ui.add_space(1.0);
        }
    }

    /// The categories do the same as the tabs.
    fn show_sidebar(&mut self, ui: &mut Ui) {
        let title = |ui: &mut Ui, text: &str| {
            ui.add_space(8.0);
            Row::new(text).title().size(17.0, 11.5).show(ui);
        };
        Panel::bottom("browser options")
            .exact_size(22.0)
            .frame(Frame::new())
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.style_mut().override_font_id = Some(FontId::proportional(10.5));
                ui.spacing_mut().icon_width = 11.0;
                ui.spacing_mut().icon_spacing = 3.0;
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                ui.checkbox(&mut self.show_folders, "Show Folders")
                    .on_hover_text(
                        "Groups plugins by format and vendor, and instruments apart from effects",
                    );
            });
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            Row::new("Favourites:")
                .right("+")
                .size(17.0, 11.5)
                .later(LATER)
                .show(ui);
            Row::new("None set").indent(14.0).title().show(ui);
            title(ui, "Categories:");
            for (icon, name, tab) in [
                (icon::PLUGIN, "Plugins", Some(BrowserTab::Plugin)),
                (icon::PRESET, "Presets", None),
                (icon::RACK, "Racks", None),
                (icon::AUDIO, "Samples", Some(BrowserTab::Files)),
                (icon::CLIP, "Clips", None),
                (icon::TRACK, "Tracks", Some(BrowserTab::Tracks)),
                (icon::SEARCH, "All results", Some(BrowserTab::Search)),
            ] {
                let row = Row::new(name).icon(icon);
                match tab {
                    Some(tab) => {
                        if row.active(tab == self.tab).show(ui).clicked() {
                            self.open(tab);
                        }
                    }
                    None => {
                        row.later(LATER).show(ui);
                    }
                }
            }
            title(ui, "Smart Lists:");
            for (icon, name) in [
                (icon::LIST, "Packs"),
                (icon::EDIT, "Edit"),
                (icon::FOLDER, "Project"),
                (icon::RECENT, "Recent"),
            ] {
                Row::new(name).icon(icon).later(LATER).show(ui);
            }
            title(ui, "Bookmarks:");
            let row = Row::new("Add folder…").icon("+").size(18.0, 11.5);
            row.later(LATER).show(ui);
        });
    }

    fn show_list(
        &mut self,
        ui: &mut Ui,
        view: &ViewState,
        selected_track: Option<u64>,
        actions: &mut Vec<Action>,
    ) {
        match self.tab {
            BrowserTab::Plugin => {
                if view.plugins.is_none() || view.scan.is_some() {
                    show_scan(ui, view, actions);
                } else {
                    self.show_plugins(ui, view, actions);
                    show_missing(ui, view);
                    ui.add_space(6.0);
                    show_scan(ui, view, actions);
                }
            }
            BrowserTab::Files => self.show_files(ui, view, actions),
            BrowserTab::Tracks => self.show_tracks(ui, view, selected_track, actions),
            BrowserTab::Search => {
                if self.query.trim().is_empty() {
                    note(ui, "Type to search plugins, files and tracks");
                    return;
                }
                group(ui, "Plugins");
                let plugins: Vec<PluginDescriptor> = matching_plugins(plugins(view), &self.query)
                    .cloned()
                    .collect();
                for plugin in plugins {
                    self.show_plugin(ui, plugin, 0.0, actions);
                }
                if view.plugins.is_none() {
                    show_scan(ui, view, actions);
                }
                group(ui, "Files");
                self.show_matching_files(ui, actions);
                group(ui, "Tracks");
                self.show_tracks(ui, view, selected_track, actions);
            }
        }
    }

    fn show_plugins(&mut self, ui: &mut Ui, view: &ViewState, actions: &mut Vec<Action>) {
        let plugins = plugins(view);
        if !self.show_folders {
            let mut plugins: Vec<_> = matching_plugins(plugins, &self.query).cloned().collect();
            plugins.sort_by_key(|plugin| plugin.name.to_lowercase());
            for plugin in plugins {
                self.show_plugin(ui, plugin, 0.0, actions);
            }
            return;
        }
        let instruments = plugin_tree(plugins, &self.query, true);
        let effects = plugin_tree(plugins, &self.query, false);
        if instruments.is_empty() && effects.is_empty() {
            note(ui, "No plugins found");
        }
        const INSTRUMENTS: &str = "Instruments";
        if !instruments.is_empty() && self.show_folder(ui, INSTRUMENTS, INSTRUMENTS, 0.0) {
            self.show_tree(ui, instruments, INSTRUMENTS, INDENT, actions);
        }
        self.show_tree(ui, effects, "", 0.0, actions);
    }

    /// Shows the folders for formats, and in these the ones for vendors. `parent` is the folder that all
    /// of them are in, if any.
    fn show_tree(
        &mut self,
        ui: &mut Ui,
        tree: Vec<FormatFolder>,
        parent: &str,
        indent: f32,
        actions: &mut Vec<Action>,
    ) {
        for format in tree {
            let name = format.format.label();
            let path = format!("{parent}/{name}");
            if !self.show_folder(ui, name, &path, indent) {
                continue;
            }
            for vendor in format.vendors {
                let path = format!("{path}/{}", vendor.name);
                if !self.show_folder(ui, &vendor.name, &path, indent + INDENT) {
                    continue;
                }
                for plugin in vendor.plugins {
                    let indent = indent + 2.0 * INDENT + 6.0;
                    self.show_plugin(ui, plugin.clone(), indent, actions);
                }
            }
        }
    }

    /// Returns whether the folder is open. All of them are while searching.
    fn show_folder(&mut self, ui: &mut Ui, name: &str, path: &str, indent: f32) -> bool {
        let searching = !self.query.trim().is_empty();
        let open = searching || !self.folded.contains(path);
        let arrow = if open { icon::OPEN } else { icon::CLOSED };
        let label = format!("{}  {name}", icon::FOLDER);
        let row = Row::new(&label).icon(arrow).indent(indent);
        if row.size(ROW_HEIGHT, 11.5).show(ui).clicked() && !searching {
            if open {
                self.folded.insert(path.to_owned());
            } else {
                self.folded.remove(path);
            }
        }
        open
    }

    fn show_plugin(
        &mut self,
        ui: &mut Ui,
        plugin: PluginDescriptor,
        indent: f32,
        actions: &mut Vec<Action>,
    ) {
        let name = plugin.name.clone();
        let (icon, use_it) = match plugin.is_instrument {
            true => (icon::NOTE, "as the instrument of the selected track"),
            false => (icon::PLUGIN, "on the selected track or bus"),
        };
        let hint = format!(
            "{} {}\n{}, {}\nDouble-click to load it {use_it}",
            plugin.name,
            plugin.version,
            plugin.format.label(),
            plugin.vendor
        );
        let row = Row::new(&name).icon(icon).indent(indent).hint(&hint);
        self.show_item(ui, row, Item::Plugin(plugin), actions);
    }

    /// A click selects the item, and a double click uses it.
    fn show_item(&mut self, ui: &mut Ui, row: Row, item: Item, actions: &mut Vec<Action>) {
        let active = self.selected.as_ref() == Some(&item);
        let response = row.size(ROW_HEIGHT, 11.5).active(active).show(ui);
        if response.double_clicked() {
            actions.push(item.action());
        }
        if response.clicked() {
            self.selected = Some(item);
        }
    }

    fn show_files(&mut self, ui: &mut Ui, view: &ViewState, actions: &mut Vec<Action>) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            let enabled = !view.arrangement.tracks.is_empty();
            if ui
                .add_enabled(enabled, Button::new("Import WAV…"))
                .clicked()
            {
                actions.push(Action::ImportWav);
            }
            let reload = Button::new(icon::RELOAD);
            if ui
                .add(reload)
                .accessible_name("Reload the list")
                .on_hover_text("Looks for new files")
                .clicked()
            {
                self.files = None;
            }
        });
        ui.add_space(4.0);
        if let Some(folder) = self.audio_folder() {
            let path = folder.display().to_string();
            Row::new(&path)
                .icon(icon::FOLDER)
                .size(ROW_HEIGHT, 11.0)
                .hint(&path)
                .show(ui);
        }
        self.show_matching_files(ui, actions);
    }

    fn show_matching_files(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.look_up_files();
        let files = self.files.iter().flat_map(|(_, files)| files);
        let files: Vec<PathBuf> = files
            .filter(|path| matches(&file_name(path), &self.query))
            .cloned()
            .collect();
        if files.is_empty() {
            note(ui, "No WAV files");
        }
        for path in files {
            let name = file_name(&path);
            let hint = "Double-click to put it on the selected track, at the playhead";
            let row = Row::new(&name).icon(icon::AUDIO).hint(hint);
            self.show_item(ui, row, Item::File(path), actions);
        }
    }

    /// Reads the folder if it has changed. Only this once, not in every frame.
    fn look_up_files(&mut self) {
        let Some(folder) = &self.folder else {
            return;
        };
        if self.files.as_ref().is_none_or(|(known, _)| known != folder) {
            // A folder that cannot be read is shown like an empty one.
            let files = wav_files(folder).unwrap_or_default();
            self.files = Some((folder.clone(), files));
        }
    }

    fn show_tracks(
        &self,
        ui: &mut Ui,
        view: &ViewState,
        selected_track: Option<u64>,
        actions: &mut Vec<Action>,
    ) {
        let tracks = view.arrangement.tracks.iter();
        for track in tracks.filter(|track| matches(&track.name, &self.query)) {
            let mut state = decibels(track.gain);
            for (on, letter) in [(track.mute, " M"), (track.solo, " S")] {
                if on {
                    state.push_str(letter);
                }
            }
            let row = Row::new(&track.name)
                .icon(icon::TRACK)
                .right(&state)
                .size(ROW_HEIGHT, 11.5)
                .active(selected_track == Some(track.id));
            if row.show(ui).clicked() {
                actions.push(Item::Track(track.id).action());
            }
        }
    }

    /// The selected item, with a button for those who do not know about the double click.
    fn show_footer(
        &mut self,
        ui: &mut Ui,
        shell: &Shell,
        view: &ViewState,
        actions: &mut Vec<Action>,
    ) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add_enabled(false, Button::new(icon::CLOSED).small())
                .on_disabled_hover_text(LATER);
            let (text, item) = match &self.selected {
                Some(item) => (item.name(view), Some(item)),
                None => ("No File Selected".into(), None),
            };
            let verb = item.map_or("Load", Item::verb);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let action = item.map(Item::action);
                let available = action.filter(|action| action.is_available(shell, view, false));
                let button = ui.add_enabled(available.is_some(), Button::new(verb));
                if button
                    .on_hover_text(
                        "Uses it for the selected track, or a plugin for the selected bus",
                    )
                    .clicked()
                {
                    actions.extend(available);
                }
                ui.add(egui::Label::new(text).truncate());
            });
        });
    }
}

fn music_folder() -> Option<PathBuf> {
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let music = PathBuf::from(std::env::var_os(home)?).join("Music");
    music.is_dir().then_some(music)
}

/// Returns whether it was clicked.
fn tab_cell(ui: &mut Ui, name: &str, width: f32, active: bool, enabled: bool) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, TAB_HEIGHT), sense);
    response.widget_info(|| {
        let label = match name {
            icon::CLOSE => "Close the browser".to_owned(),
            name => format!("{name} tab"),
        };
        egui::WidgetInfo::selected(egui::Role::Tab, enabled, active, label)
    });
    let colors = colors();
    let (fill, text) = match (active, enabled) {
        (true, _) => (colors.text, colors.shell),
        (false, true) if response.hovered() => (colors.raised, colors.strong_text),
        (false, true) => (colors.panel, colors.text),
        (false, false) => (colors.panel, colors.weak_text),
    };
    ui.painter().rect_filled(rect, 0.0, fill);
    let font = FontId::proportional(11.0);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, name, font, text);
    if enabled {
        response.clicked()
    } else {
        response.on_hover_text(LATER);
        false
    }
}

fn show_scan(ui: &mut Ui, view: &ViewState, actions: &mut Vec<Action>) {
    ui.vertical_centered(|ui| {
        ui.add_space(6.0);
        if scan_button(ui, view, "Rescan") {
            actions.push(Action::ScanPlugins);
        }
    });
}

/// Shows the progress instead of the `name` while there is a scan. Returns whether the user wants
/// one.
pub(crate) fn scan_button(ui: &mut Ui, view: &ViewState, name: &str) -> bool {
    let label = match view.scan {
        Some((done, total)) => format!("Scanning {} of {total}…", done + 1),
        None => name.into(),
    };
    ui.add_enabled(view.scan.is_none(), Button::new(label))
        .on_hover_text("Looks into every installed CLAP and VST3 plugin, in separate processes")
        .clicked()
}

/// Says how many plugins are not in the list any more, if there are some.
fn show_missing(ui: &mut Ui, view: &ViewState) {
    match view.plugins.as_ref().map_or(0, |found| found.missing) {
        0 => {}
        1 => note(ui, "1 plugin has been removed since the last scan"),
        count => {
            let text = format!("{count} plugins have been removed since the last scan");
            note(ui, &text);
        }
    }
}

fn note(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.add_space(6.0);
        ui.weak(text);
    });
}

fn group(ui: &mut Ui, name: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.strong(name);
    });
}

fn plugins(view: &ViewState) -> &[PluginDescriptor] {
    view.plugins.as_ref().map_or(&[], |found| &found.plugins)
}

/// Whether a name contains what is searched for, in capital letters or not.
fn matches(name: &str, query: &str) -> bool {
    name.to_lowercase().contains(&query.trim().to_lowercase())
}

/// The plugins whose name or vendor matches.
fn matching_plugins<'a>(
    plugins: &'a [PluginDescriptor],
    query: &str,
) -> impl Iterator<Item = &'a PluginDescriptor> {
    plugins
        .iter()
        .filter(move |plugin| matches(&plugin.name, query) || matches(&plugin.vendor, query))
}

/// The plugins of a format.
#[derive(Debug, PartialEq)]
struct FormatFolder<'a> {
    format: PluginFormat,
    vendors: Vec<VendorFolder<'a>>,
}

#[derive(Debug, PartialEq)]
struct VendorFolder<'a> {
    name: String,
    plugins: Vec<&'a PluginDescriptor>,
}

/// Groups the plugins that match by format and vendor, all in alphabetical order: either the
/// instruments or the effects. Leaves out what would be empty.
fn plugin_tree<'a>(
    plugins: &'a [PluginDescriptor],
    query: &str,
    instruments: bool,
) -> Vec<FormatFolder<'a>> {
    let mut tree = Vec::new();
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut found: Vec<&PluginDescriptor> = matching_plugins(plugins, query)
            .filter(|plugin| plugin.format == format && plugin.is_instrument == instruments)
            .collect();
        found.sort_by_key(|plugin| (vendor(plugin).to_lowercase(), plugin.name.to_lowercase()));
        let mut vendors: Vec<VendorFolder> = Vec::new();
        for plugin in found {
            let name = vendor(plugin);
            match vendors.last_mut() {
                Some(last) if last.name.eq_ignore_ascii_case(name) => last.plugins.push(plugin),
                _ => vendors.push(VendorFolder {
                    name: name.to_owned(),
                    plugins: vec![plugin],
                }),
            }
        }
        if !vendors.is_empty() {
            tree.push(FormatFolder { format, vendors });
        }
    }
    tree
}

fn vendor(plugin: &PluginDescriptor) -> &str {
    match plugin.vendor.trim() {
        "" => "Unknown vendor",
        vendor => vendor,
    }
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The WAV files that are directly in a folder, in alphabetical order.
fn wav_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let is_wav = |path: &PathBuf| {
        let extension = path.extension();
        extension.is_some_and(|e| e.eq_ignore_ascii_case("wav")) && path.is_file()
    };
    let entries = std::fs::read_dir(folder)?.flatten();
    let mut files: Vec<PathBuf> = entries.map(|entry| entry.path()).filter(is_wav).collect();
    files.sort_by_key(|path| file_name(path).to_lowercase());
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(format: PluginFormat, vendor: &str, name: &str) -> PluginDescriptor {
        PluginDescriptor {
            format,
            id: name.into(),
            name: name.into(),
            vendor: vendor.into(),
            version: "1.0".into(),
            path: "p".into(),
            is_instrument: false,
        }
    }

    fn installed() -> Vec<PluginDescriptor> {
        use PluginFormat::{Clap, Vst3};
        vec![
            plugin(Clap, "Airwindows", "Airwindows Consolidated"),
            plugin(Vst3, "Native Instruments", "Guitar Rig 7"),
            plugin(Vst3, "IK Multimedia", "TONEX"),
            plugin(Vst3, "", "Nameless"),
            plugin(Vst3, "IK Multimedia", "AmpliTube 5"),
        ]
    }

    fn outline(tree: &[FormatFolder]) -> Vec<String> {
        tree.iter()
            .flat_map(|format| {
                let label = format.format.label();
                format.vendors.iter().map(move |vendor| {
                    let names: Vec<&str> = vendor.plugins.iter().map(|p| &*p.name).collect();
                    format!("{label} > {} > {}", vendor.name, names.join(", "))
                })
            })
            .collect()
    }

    #[test]
    fn groups_plugins_by_format_and_vendor() {
        assert_eq!(
            outline(&plugin_tree(&installed(), "", false)),
            [
                "VST3 > IK Multimedia > AmpliTube 5, TONEX",
                "VST3 > Native Instruments > Guitar Rig 7",
                "VST3 > Unknown vendor > Nameless",
                "CLAP > Airwindows > Airwindows Consolidated",
            ]
        );
        assert!(plugin_tree(&[], "", false).is_empty());
    }

    #[test]
    fn searching_leaves_only_what_matches() {
        let search = |query| outline(&plugin_tree(&installed(), query, false));
        assert_eq!(search("AMPLI"), ["VST3 > IK Multimedia > AmpliTube 5"]);
        // By vendor, and with spaces around.
        assert_eq!(
            search(" multimedia "),
            ["VST3 > IK Multimedia > AmpliTube 5, TONEX"]
        );
        assert_eq!(
            search("airwin"),
            ["CLAP > Airwindows > Airwindows Consolidated"]
        );
        assert!(search("reverb").is_empty());
    }

    #[test]
    fn lists_the_wav_files_of_a_folder() {
        let folder =
            std::env::temp_dir().join(format!("rustystudio-{}-browser", std::process::id()));
        std::fs::create_dir_all(folder.join("folder.wav")).unwrap();
        for name in ["b.wav", "A.WAV", "notes.txt", "wav"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let mut browser = Browser::default();
        browser.file_imported(&folder.join("b.wav"));
        assert_eq!(browser.audio_folder(), Some(&*folder));
        browser.look_up_files();
        let names = |browser: &Browser| -> Vec<String> {
            let (_, files) = browser.files.as_ref().unwrap();
            files.iter().map(|path| file_name(path)).collect()
        };
        assert_eq!(names(&browser), ["A.WAV", "b.wav"]);
        // A name without a folder does not change it.
        browser.file_imported(Path::new("440 Hz test tone"));
        assert_eq!(browser.audio_folder(), Some(&*folder));

        // New files show up when the tab is opened again.
        std::fs::write(folder.join("c.wav"), "").unwrap();
        browser.look_up_files();
        assert_eq!(names(&browser).len(), 2);
        browser.open(BrowserTab::Files);
        browser.look_up_files();
        assert_eq!(names(&browser).len(), 3);

        std::fs::remove_dir_all(&folder).unwrap();
        browser.open(BrowserTab::Files);
        browser.look_up_files();
        assert!(names(&browser).is_empty());
    }
}
