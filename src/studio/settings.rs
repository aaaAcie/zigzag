//! Settings (ZigZag › Settings…, ⌘,): what's set once for this computer and
//! then left alone. Your machines and which one new documents start on;
//! units, appearance and how stitches are drawn; which agent the Agent
//! panel runs and the server other agents connect to. What changes from
//! design to design (fabric, hoop, the layers' stitches) is in the panels;
//! what's flipped while working (the grid, the density map) in View.

use crate::app::Studio;
use crate::dialog;
use crate::icons::Icon;
use crate::machines::hoop_name;
use crate::theme::{ROW_H, caption, hline, icon_button, pal_ui, section_break, semibold, space};
use eframe::egui::{self, Vec2};
use std::path::PathBuf;
use zigzag::document::{DEFAULT_MIN_STITCH_MM, HOOP_SIDE_MM, MIN_STITCH_MM};
use zigzag::formats::{Lock, LockStyle, MACHINE_FORMATS};
use zigzag::machine::profile::{self, Profile};

/// Light, dark, or whichever the system is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "跟随系统",
            Appearance::Light => "浅色",
            Appearance::Dark => "深色",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }

    pub fn theme(self) -> egui::ThemePreference {
        match self {
            Appearance::System => egui::ThemePreference::System,
            Appearance::Light => egui::ThemePreference::Light,
            Appearance::Dark => egui::ThemePreference::Dark,
        }
    }
}

/// The settings that aren't kept anywhere else (`settings.json` in
/// ZigZag's settings folder). Machines, units and the agent keep their own
/// files, as before there was a Settings window.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub appearance: Appearance,
    /// How large the interface is drawn, in percent (see `ui_scale`).
    pub ui_size: u32,
    /// Draw stitches on the GPU when there is one.
    pub gpu: bool,
    /// Run the server agents connect to (MCP), on this port. Read when the
    /// app starts; `--mcp-port`, `--no-mcp` and `ZIGZAG_MCP_PORT` win.
    pub agent_server: bool,
    pub agent_port: u16,
    /// The sections that fold away (the machine window's Before You Sew
    /// and Machine Details, the MCP chip's Tools), by name: whether each
    /// was left open. One that isn't here is as it comes.
    pub folds: std::collections::BTreeMap<String, bool>,
    /// Keep a log of the tool calls agents make (see `agent_log`).
    pub agent_log: bool,
    /// Keep the prompt the Agent panel's agent was given with each object
    /// it makes, in the design (see `Document::set_prompt`).
    pub agent_prompts: bool,
    /// Keep each document's chats with the agent on this computer (see
    /// `history`).
    pub agent_history: bool,
    /// Look for a newer ZigZag when it opens (and once a day).
    pub auto_update: bool,
    /// The font text was last set in: what new text starts in.
    pub last_font: Option<String>,
    /// The thread chart colors are named from (Brother or Janome).
    pub thread_chart: crate::threads::Brand,
    /// How the last design was shared (license, editable, who can see it,
    /// how long a link lasts): what the next share starts with.
    pub share_defaults: Option<serde_json::Value>,
    /// The Stitch and Document panels show every setting (Advanced), or
    /// the few that change how a design looks, leaving the rest to the
    /// fabric (Basic). Advanced unless it's turned off in Settings ›
    /// General: most people keep what they're given, and Basic is for
    /// someone who asks for less.
    pub advanced: bool,
    /// Draw the jump stitches between parts of a design (View › Jump
    /// Stitches): for every document, and kept from one launch to the next.
    pub show_jumps: bool,
    /// Snap to other objects and the hoop while dragging (View › Smart
    /// Guides, ⌘U): kept the same way.
    pub smart_guides: bool,
    /// Run full trim-minimization routing (fill section graph, region tour,
    /// and retracing) when planning stitches.
    pub minimal_trims: bool,
    path: Option<PathBuf>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            appearance: Appearance::System,
            ui_size: crate::ui_scale::USUAL,
            gpu: true,
            agent_server: true,
            agent_port: crate::mcp::DEFAULT_PORT,
            folds: Default::default(),
            agent_log: true,
            agent_prompts: true,
            agent_history: true,
            auto_update: true,
            last_font: None,
            thread_chart: Default::default(),
            share_defaults: None,
            advanced: cfg!(test),
            show_jumps: true,
            smart_guides: true,
            minimal_trims: !cfg!(test),
            path: None,
        }
    }
}

impl Prefs {
    /// The settings from last time; saved from now on.
    pub fn load() -> Prefs {
        Self::load_from(crate::dock::config_file("settings.json"))
    }

    pub(crate) fn load_from(path: Option<PathBuf>) -> Prefs {
        let mut p = Prefs {
            path: path.clone(),
            ..Default::default()
        };
        let Some(v) = path
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        else {
            return p;
        };
        if let Some(on) = v["advanced"].as_bool() {
            p.advanced = on;
        }
        if let Some(on) = v["show_jumps"].as_bool() {
            p.show_jumps = on;
        }
        if let Some(on) = v["smart_guides"].as_bool() {
            p.smart_guides = on;
        }
        if let Some(on) = v["minimal_trims"].as_bool() {
            p.minimal_trims = on;
        }
        if let Some(a) = v["appearance"]
            .as_str()
            .and_then(|s| Appearance::ALL.into_iter().find(|a| a.id() == s))
        {
            p.appearance = a;
        }
        if let Some(size) = v["interface_size"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| crate::ui_scale::SIZES.contains(n))
        {
            p.ui_size = size;
        }
        if let Some(g) = v["gpu"].as_bool() {
            p.gpu = g;
        }
        if let Some(on) = v["agent_server"].as_bool() {
            p.agent_server = on;
        }
        for (name, open) in v["sections"].as_object().into_iter().flatten() {
            if let Some(open) = open.as_bool() {
                p.folds.insert(name.clone(), open);
            }
        }
        // (How Before You Sew alone was kept, for a few builds.)
        if let Some(open) = v["sew_checklist"].as_bool() {
            p.folds.entry("before-you-sew".into()).or_insert(open);
        }
        if let Some(on) = v["agent_log"].as_bool() {
            p.agent_log = on;
        }
        if let Some(on) = v["agent_prompts"].as_bool() {
            p.agent_prompts = on;
        }
        if let Some(on) = v["agent_history"].as_bool() {
            p.agent_history = on;
        }
        if let Some(on) = v["auto_update"].as_bool() {
            p.auto_update = on;
        }
        if let Some(font) = v["last_font"].as_str() {
            p.last_font = Some(font.to_string());
        }
        if v["thread_chart"].as_str() == Some("janome") {
            p.thread_chart = crate::threads::Brand::Janome;
        }
        if v["share_defaults"].is_object() {
            p.share_defaults = Some(v["share_defaults"].clone());
        }
        if let Some(port) = v["agent_port"]
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n >= 1024)
        {
            p.agent_port = port;
        }
        p
    }

    pub fn save(&self) {
        crate::sync::touched();
        let Some(path) = &self.path else { return };
        let v = serde_json::json!({
            "appearance": self.appearance.id(),
            "interface_size": self.ui_size,
            "gpu": self.gpu,
            "agent_server": self.agent_server,
            "agent_port": self.agent_port,
            "sections": self.folds,
            "agent_log": self.agent_log,
            "agent_prompts": self.agent_prompts,
            "agent_history": self.agent_history,
            "thread_chart": match self.thread_chart {
                crate::threads::Brand::Brother => "brother",
                crate::threads::Brand::Janome => "janome",
            },
            "share_defaults": self.share_defaults,
            "auto_update": self.auto_update,
            "last_font": self.last_font,
            "advanced": self.advanced,
            "show_jumps": self.show_jumps,
            "smart_guides": self.smart_guides,
            "minimal_trims": self.minimal_trims,
        });
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string_pretty(&v).unwrap_or_default());
    }

    /// Whether the section called `name` is open: as it was left, or
    /// `usual` if it hasn't been touched.
    pub fn fold_open(&self, name: &str, usual: bool) -> bool {
        self.folds.get(name).copied().unwrap_or(usual)
    }

    /// Open or fold the section called `name`, and keep it that way.
    pub fn set_fold(&mut self, name: &str, open: bool) {
        self.folds.insert(name.to_string(), open);
        self.save();
    }

    /// Whether these are kept in a file (not in tests): what else is kept
    /// beside them goes by it.
    pub fn kept(&self) -> bool {
        self.path.is_some()
    }

    /// The port the agent server starts on, or `None` for no server.
    pub fn agent_port(&self) -> Option<u16> {
        self.agent_server.then_some(self.agent_port)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Section {
    #[default]
    Machines,
    General,
    Agent,
    Account,
}

impl Section {
    const ALL: [Section; 4] = [
        Section::Machines,
        Section::General,
        Section::Agent,
        Section::Account,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Machines => "绣花机",
            Section::General => "常规",
            Section::Agent => "AI 助手",
            Section::Account => "账户",
        }
    }
}

/// The Settings window: whether it's open, and where in it you are.
#[derive(Clone, Debug, Default)]
pub struct SettingsUi {
    pub open: bool,
    pub section: Section,
    /// The machine shown in Machines (an id).
    pub machine: Option<String>,
    /// The hoop being typed in to add to it, mm.
    pub new_hoop: (f64, f64),
}

/// The window, laid out as Illustrator's Preferences are: the sections
/// listed down the left, the chosen one's settings to the right in named
/// groups with a rule between them, and every row's label in one column.
///
/// How wide its contents are, and how tall under the heading.
const WIDTH: f32 = 720.0;
const BODY_H: f32 = 480.0;
/// The settings beside the list: as tall as it, less the bar at the foot
/// (a rule and Done, whose bottom edge is level with the list's). They
/// scroll when there's more.
const PANE_H: f32 = BODY_H - dialog::BUTTON_H - 2.0 * space::M - 1.0;
/// The list of sections (and the padding inside its well), and the gap
/// between it and the settings.
const SIDE_W: f32 = 168.0;
const WELL: f32 = 6.0;
const GUTTER: f32 = 20.0;
const PANE_W: f32 = WIDTH - SIDE_W - GUTTER;
/// The column of row labels; a text field or menu; a hoop in a list.
const LABEL_W: f32 = 112.0;
const FIELD_W: f32 = 280.0;
const HOOP_W: f32 = 260.0;

/// One section in the list down the left.
fn section_row(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let p = pal_ui(ui);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, label));
    if on {
        ui.painter().rect_filled(rect, 6.0, p.accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, p.hover);
    }
    ui.painter().text(
        rect.left_center() + Vec2::new(space::S + 2.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        if on { egui::Color32::WHITE } else { p.text },
    );
    resp
}

/// A named group of settings, with a rule above it unless it's the first.
pub(crate) fn group(ui: &mut egui::Ui, title: &str, first: bool) {
    if !first {
        section_break(ui);
    }
    let p = pal_ui(ui);
    let title = crate::locale::tr(title);
    ui.label(
        egui::RichText::new(title.as_ref())
            .font(semibold(13.0))
            .color(p.text),
    );
}

/// One setting: its label, right-aligned in the label column, and what
/// `add` puts beside it. Gives `add` the label's id to be `labelled_by`.
pub(crate) fn row<R>(
    ui: &mut egui::Ui,
    label: &str,
    add: impl FnOnce(&mut egui::Ui, egui::Id) -> R,
) -> R {
    let p = pal_ui(ui);
    let shown_label = crate::locale::tr(label);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::M;
        let l = ui
            .allocate_ui_with_layout(
                Vec2::new(LABEL_W, ROW_H),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.set_min_width(LABEL_W);
                    ui.label(egui::RichText::new(shown_label.as_ref()).color(p.secondary))
                },
            )
            .inner;
        ui.horizontal(|ui| {
            ui.set_min_height(ROW_H);
            ui.spacing_mut().item_spacing.x = space::S;
            add(ui, l.id)
        })
        .inner
    })
    .inner
}

/// A line of explanation under a row, in the controls' column.
pub(crate) fn note(ui: &mut egui::Ui, text: &str) {
    ui.add_space(space::XS - ui.spacing().item_spacing.y);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::M;
        ui.allocate_exact_size(Vec2::new(LABEL_W, 0.0), egui::Sense::hover());
        ui.vertical(|ui| caption(ui, text));
    });
}

/// A value that's shown, not changed (one of ZigZag's machines).
fn value(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = pal_ui(ui);
    ui.label(egui::RichText::new(text).color(p.text))
}

fn lock_name(s: LockStyle) -> &'static str {
    match s {
        LockStyle::Back => "往返加固",
        LockStyle::Triangle => "三角加固",
        LockStyle::None => "无",
    }
}

impl Studio {
    /// Open Settings at `section`. In Machines, on the document's machine
    /// (or the one new documents start on).
    pub fn open_settings(&mut self, section: Section) {
        let ui = &mut self.settings_ui;
        ui.open = true;
        ui.section = section;
        let known = |id: &Option<String>| {
            id.as_deref()
                .filter(|id| self.machines.find(id).is_some())
                .map(str::to_string)
        };
        if known(&ui.machine).is_none() {
            ui.machine = known(&self.doc.settings.machine)
                .or_else(|| known(&self.machines.current))
                .or_else(|| profile::builtin().first().map(|p| p.id.clone()));
        }
        if ui.new_hoop == (0.0, 0.0) {
            ui.new_hoop = self.doc.settings.hoop;
        }
    }

    /// The thread chart colors are named from: kept, and it follows you
    /// to other computers when signed in (see `sync`).
    pub(crate) fn set_thread_chart(&mut self, b: crate::threads::Brand) {
        self.view_tools.brand = b;
        if self.prefs.thread_chart != b {
            self.prefs.thread_chart = b;
            self.prefs.save();
        }
    }

    /// Put how the app looks and draws to what the settings say.
    pub(crate) fn apply_prefs(&mut self) {
        self.view_tools.brand = self.prefs.thread_chart;
        self.view_tools.gpu_stitches = self.prefs.gpu;
        // (An appearance forced from outside, for screenshots, stays.)
        let forced = std::env::var_os("ZIGZAG_THEME").is_some()
            || std::env::var_os("THREADLINE_THEME").is_some();
        if let Some(ctx) = self.egui_ctx.as_ref().filter(|_| !forced) {
            ctx.set_theme(self.prefs.appearance.theme());
        }
    }

    /// One of your machines as it now is, from Settings: kept, and the
    /// document in front, if it's set up for that machine, takes on what
    /// changed (its hoop only if the machine no longer has it).
    pub(crate) fn update_machine(&mut self, p: Profile) {
        let id = p.id.clone();
        if !self.machines.replace(p) {
            return;
        }
        self.machines.save();
        if self.doc.settings.machine.as_deref() == Some(id.as_str())
            && let Some(p) = self.machines.find(&id).cloned()
        {
            p.apply(&mut self.doc.settings, true);
            self.hoop_custom = false;
        }
    }

    /// The Settings window, while it's open: its sections down the left,
    /// the chosen one's settings beside them, Done at the foot.
    pub(crate) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_ui.open {
            return;
        }
        let mut done = false;
        let modal = dialog::show(
            ctx,
            egui::Id::unique("settings"),
            dialog::Place::Center,
            |ui| {
                ui.set_width(WIDTH);
                dialog::heading(ui, "设置");
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = GUTTER;
                    let p = pal_ui(ui);
                    egui::Frame::new()
                        .fill(if p.dark { p.dock } else { p.header })
                        .corner_radius(8)
                        .inner_margin(egui::Margin::same(WELL as i8))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(SIDE_W - 2.0 * WELL);
                                ui.set_min_height(BODY_H - 2.0 * WELL);
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for s in Section::ALL {
                                    if section_row(ui, s.label(), self.settings_ui.section == s)
                                        .clicked()
                                    {
                                        self.settings_ui.section = s;
                                    }
                                }
                            });
                        });
                    // The chosen section, scrolling when it's taller than
                    // its room; under it, a rule and Done, the bar's foot
                    // level with the list's.
                    ui.vertical(|ui| {
                        ui.set_width(PANE_W);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        egui::ScrollArea::vertical()
                            .id_salt(("settings-pane", self.settings_ui.section))
                            .max_height(PANE_H)
                            .min_scrolled_height(PANE_H)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(PANE_W);
                                    ui.spacing_mut().item_spacing.y = space::S;
                                    match self.settings_ui.section {
                                        Section::Machines => self.settings_machines(ui),
                                        Section::General => self.settings_general(ui),
                                        Section::Agent => self.settings_agent(ui),
                                        Section::Account => self.settings_account(ui),
                                    }
                                    ui.add_space(space::S);
                                });
                            });
                        ui.add_space(space::M);
                        hline(ui);
                        ui.add_space(space::M);
                        ui.allocate_ui_with_layout(
                            Vec2::new(PANE_W, dialog::BUTTON_H),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| done = dialog::primary(ui, "完成", true).clicked(),
                        );
                    });
                });
            },
        );
        if done || modal.should_close() {
            self.settings_ui.open = false;
        }
    }

    /// Machines: which machine is shown (with making, copying and
    /// forgetting one), and under a rule, everything about it.
    fn settings_machines(&mut self, ui: &mut egui::Ui) {
        let top = ui.cursor().top();
        let selected = self.settings_ui.machine.clone();
        let shown = selected
            .as_deref()
            .and_then(|id| self.machines.find(id))
            .cloned();
        let mine = selected
            .as_deref()
            .is_some_and(|id| self.machines.is_mine(id));
        let mut select: Option<String> = None;
        let (mut add, mut copy, mut delete) = (false, false, false);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::XS;
            egui::ComboBox::from_id_salt("settings-machines")
                .selected_text(shown.as_ref().map_or("未选择绣花机", |p| p.name.as_str()))
                .width(FIELD_W)
                .height(360.0)
                .show_ui(ui, |ui| {
                    // ZigZag's, then yours.
                    for (k, p) in self.machines.all().enumerate() {
                        if k == 0 {
                            caption(ui, "软件预设");
                        }
                        if k == profile::builtin().len() {
                            ui.separator();
                            caption(ui, "自定义");
                        }
                        let on = selected.as_deref() == Some(p.id.as_str());
                        if ui.selectable_label(on, &p.name).clicked() {
                            select = Some(p.id.clone());
                        }
                    }
                })
                .response
                .on_hover_text(if mine {
                    "这是你添加的绣花机。修改后会同步到当前使用此机型的文档。"
                } else {
                    "这是 ZigZag 内置机型，不能直接修改；复制后即可自定义。"
                });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                copy = ui
                    .add_enabled(shown.is_some(), egui::Button::new(crate::locale::tr("复制机型").into_owned()))
                    .on_hover_text(crate::locale::tr("复制此机型并创建一份自定义配置").into_owned())
                    .clicked();
                ui.add_space(space::XS);
                delete = ui
                    .add_enabled_ui(mine, |ui| {
                        icon_button(ui, Icon::Minus, "删除机型", false, ROW_H)
                            .on_hover_text(
                                crate::locale::tr("删除此机型配置。已使用该机型的图案仍会保留原绣框尺寸。").into_owned(),
                            )
                            .clicked()
                    })
                    .inner;
                add = icon_button(ui, Icon::Plus, "添加机型", false, ROW_H)
                    .on_hover_text(crate::locale::tr("以当前文档的绣框尺寸创建自定义机型").into_owned())
                    .clicked();
            });
        });
        if shown.is_none() {
            caption(ui, "选择一台绣花机，或添加自定义机型。");
        }
        hline(ui);
        if let Some(p) = shown {
            let room = (PANE_H - (ui.cursor().top() - top)).max(ROW_H);
            egui::ScrollArea::vertical()
                .id_salt("settings-machine")
                .max_height(room)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(space::XS);
                    self.settings_machine(ui, p);
                    ui.add_space(space::XS);
                });
        }
        if let Some(id) = select {
            self.settings_ui.machine = Some(id);
        }
        if add {
            let id = self
                .machines
                .add_from("新建机型", &self.doc.settings.clone());
            self.settings_ui.machine = Some(id);
        }
        if copy && let Some(id) = selected.as_deref() {
            self.settings_ui.machine = self.machines.duplicate(id);
        }
        if delete && let Some(id) = selected.as_deref() {
            self.machines.remove(id);
            if self.doc.settings.machine.as_deref() == Some(id) {
                self.doc.settings.machine = None;
            }
            self.settings_ui.machine = self
                .machines
                .current
                .clone()
                .or_else(|| profile::builtin().first().map(|p| p.id.clone()));
        }
    }

    /// One machine: everything about it, to change if it's yours.
    fn settings_machine(&mut self, ui: &mut egui::Ui, was: Profile) {
        let mine = self.machines.is_mine(&was.id);
        let mut p = was.clone();
        let mut yours = self.machines.current.as_deref() == Some(p.id.as_str());
        let started_yours = yours;
        let mut new_hoop = self.settings_ui.new_hoop;
        let format_name = |f: Option<&'static str>| match f {
            Some(f) => MACHINE_FORMATS
                .iter()
                .find(|(ext, _)| *ext == f)
                .map_or_else(|| f.to_uppercase(), |(_, label)| label.to_string()),
            None => "未设置".to_string(),
        };

        group(ui, "机型", true);
        row(ui, "名称", |ui, lid| {
            if mine {
                ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(FIELD_W))
                    .labelled_by(lid)
                    .widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::TextInput, true, "机型名称")
                    });
            } else {
                value(ui, &p.name).labelled_by(lid);
            }
        });
        row(ui, "刺绣文件格式", |ui, lid| {
            if mine {
                egui::ComboBox::from_id_salt("settings-format")
                    .selected_text(format_name(p.format))
                    .width(FIELD_W)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut p.format, None, crate::locale::tr("未设置").into_owned());
                        for (ext, label) in MACHINE_FORMATS {
                            ui.selectable_value(&mut p.format, Some(ext), label);
                        }
                    })
                    .response
                    .labelled_by(lid)
                    .on_hover_text(crate::locale::tr("此绣花机可读取的文件格式；导出时会优先显示此格式。").into_owned() );
            } else {
                value(ui, &format_name(p.format)).labelled_by(lid);
            }
        });
        // How a design gets to it: by a file, or straight from ZigZag
        // (which is what puts Send in the toolbar and the File menu).
        let link_name = |l: Option<&'static str>| {
            l.and_then(|l| profile::LINKS.iter().find(|k| k.0 == l))
            .map_or("通过文件导入", |k| k.1)
        };
        row(ui, "连接方式", |ui, lid| {
            if mine {
                egui::ComboBox::from_id_salt("settings-link")
                    .selected_text(link_name(p.link))
                    .width(FIELD_W)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut p.link, None, link_name(None));
                        for (id, label) in profile::LINKS {
                            ui.selectable_value(&mut p.link, Some(id), label);
                        }
                    })
                    .response
                    .labelled_by(lid)
                    .on_hover_text(crate::locale::tr("选择如何将图案传输到绣花机。支持直连的机型会在工具栏和文件菜单中显示“发送”；其他机型通过导出文件使用。").into_owned() );
            } else {
                value(ui, link_name(p.link)).labelled_by(lid);
            }
        });
        row(ui, "新建文档", |ui, _| {
            ui.checkbox(&mut yours, crate::locale::tr("默认使用此机型").into_owned()).on_hover_text(
                crate::locale::tr("新建文档将使用此机型的绣框、最短针迹和加固针设置。").into_owned(),
            );
        });

        group(ui, "绣框", false);
        row(ui, "尺寸", |ui, _| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut drop: Option<usize> = None;
                for (k, &h) in p.hoops.clone().iter().enumerate() {
                    let first = profile::same_hoop(h, p.default_hoop);
                    ui.horizontal(|ui| {
                        ui.set_min_height(ROW_H);
                        if !mine {
                            value(ui, &hoop_name(h));
                            if first && p.hoops.len() > 1 {
                                caption(ui, "新建文档默认使用此尺寸");
                            }
                            return;
                        }
                        ui.allocate_ui_with_layout(
                            Vec2::new(HOOP_W, ROW_H),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(HOOP_W);
                                if ui
                                    .radio(first, hoop_name(h))
                                    .on_hover_text(crate::locale::tr("新建文档默认使用的绣框尺寸").into_owned())
                                    .clicked()
                                {
                                    p.default_hoop = h;
                                }
                            },
                        );
                        if p.hoops.len() > 1
                            && icon_button(ui, Icon::Close, "移除此绣框尺寸", false, 20.0).clicked()
                        {
                            drop = Some(k);
                        }
                    });
                }
                if let Some(k) = drop {
                    p.hoops.remove(k);
                    if !p.has_hoop(p.default_hoop) {
                        p.default_hoop = p.hoops[0];
                    }
                }
            });
        });
        if mine {
            if p.hoops.len() > 1 {
                note(ui, "新建文档将默认使用选中的绣框尺寸。");
            }
            row(ui, "添加尺寸", |ui, _| {
                ui.add(crate::units::drag_mm(&mut new_hoop.0, HOOP_SIDE_MM, 1.0))
                    .on_hover_text(crate::locale::tr("绣框刺绣区域的宽度").into_owned())
                    .widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::SpinButton, true, "新绣框宽度")
                    });
                ui.label(crate::locale::tr("×").into_owned());
                ui.add(crate::units::drag_mm(&mut new_hoop.1, HOOP_SIDE_MM, 1.0))
                    .on_hover_text(crate::locale::tr("绣框刺绣区域的高度").into_owned())
                    .widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::SpinButton, true, "新绣框高度")
                    });
                if ui
                    .add_enabled(!p.has_hoop(new_hoop), egui::Button::new(crate::locale::tr("添加绣框").into_owned()))
                    .clicked()
                {
                    p.hoops.push(new_hoop);
                }
            });
        }

        group(ui, "针迹", false);
        row(ui, "最短针迹", |ui, lid| {
            let mut v = p.min_stitch_mm.unwrap_or(DEFAULT_MIN_STITCH_MM);
            if mine {
                ui.add(crate::units::drag_mm(&mut v, MIN_STITCH_MM, 0.01))
                    .labelled_by(lid)
                    .on_hover_text(crate::locale::tr("避免生成短于此长度的针迹，适用于会漏掉过短针迹的绣花机。间距小于此值的填针行会交错绣制，其他短针迹会与相邻针迹合并。").into_owned() );
                p.min_stitch_mm = (v != DEFAULT_MIN_STITCH_MM).then_some(v);
            } else {
                value(ui, &format!("{} mm", zigzag::params::fmt_num(v))).labelled_by(lid);
            }
        });
        row(ui, "加固针", |ui, lid| {
            let mut lock = p.lock.unwrap_or_default();
            if mine {
                egui::ComboBox::from_id_salt("settings-lock")
                    .selected_text(lock_name(lock.style))
                    .width(132.0)
                    .show_ui(ui, |ui| {
                        for s in [LockStyle::Back, LockStyle::Triangle, LockStyle::None] {
                            ui.selectable_value(&mut lock.style, s, lock_name(s));
                        }
                    })
                    .response
                    .labelled_by(lid)
                    .on_hover_text(crate::locale::tr("在导出文件中，于起针处和每次剪线前添加短针以固定线头。（Skitch 机型有自己的加固针设置。）").into_owned() );
                if lock.style != LockStyle::None {
                    ui.add(crate::units::drag_mm(&mut lock.len_mm, Lock::LEN_MM, 0.01))
                        .on_hover_text(
                            crate::locale::tr("设置每针加固针的长度（不会短于最短针迹）").into_owned(),
                        )
                        .widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::SpinButton,
                                true,
                                "加固针长度",
                            )
                        });
                    ui.label(crate::locale::tr("×").into_owned());
                    ui.add(
                        egui::DragValue::new(&mut lock.count)
                            .range(2..=Lock::MAX_COUNT)
                            .speed(0.05),
                    )
                    .on_hover_text(
                        crate::locale::tr("加固针数量：两针往返，三针形成三角形").into_owned(),
                    )
                    .widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::SpinButton, true, "加固针数量")
                    });
                }
                let lock = Lock::new(lock.style, lock.len_mm, lock.count);
                p.lock = (lock != Lock::default()).then_some(lock);
            } else {
                value(
                    ui,
                    &match lock.style {
                        LockStyle::None => "无".to_string(),
                        s => format!(
                            "{}, {} × {} mm",
                            lock_name(s),
                            lock.count,
                            zigzag::params::fmt_num(lock.len_mm)
                        ),
                    },
                )
                .labelled_by(lid);
            }
        });

        self.settings_ui.new_hoop = new_hoop;
        if yours != started_yours {
            self.machines.current = yours.then(|| p.id.clone());
            self.machines.save();
        }
        // (A name can't be nothing: what was there stays until it's something.)
        if p.name.trim().is_empty() {
            p.name = was.name.clone();
        }
        if mine && p != was {
            self.update_machine(p);
        }
    }

    fn settings_general(&mut self, ui: &mut egui::Ui) {
        let mut prefs = self.prefs.clone();
        let mut units = self.dock.units;
        let gpu = self.gpu.is_some();

        group(ui, "尺寸单位", true);
        row(ui, "单位", |ui, lid| {
            egui::ComboBox::from_id_salt("settings-units")
                .selected_text(units.label())
                .width(160.0)
                .show_ui(ui, |ui| {
                    for u in crate::units::Unit::ALL {
                        ui.selectable_value(&mut units, u, u.label());
                    }
                })
                .response
                .labelled_by(lid)
                .on_hover_text(crate::locale::tr("设置尺寸的显示单位和输入单位").into_owned());
        });

        group(ui, "面板", false);
        row(ui, "设置项", |ui, _| {
            ui.checkbox(&mut prefs.advanced, crate::locale::tr("显示高级设置").into_owned());
        });
        note(
            ui,
            "关闭后，“针法”和“文档”面板只显示常用设置，其余设置由布料预设决定。已修改过的设置仍会显示。",
        );

        group(ui, "外观", false);
        row(ui, "主题", |ui, _| {
            let options = Appearance::ALL.map(|a| (a, a.label()));
            crate::theme::segmented(ui, "settings-appearance", &mut prefs.appearance, &options);
        });
        let monitor = self.ui_scale.monitor;
        row(ui, "界面大小", |ui, lid| {
            egui::ComboBox::from_id_salt("settings-interface-size")
                .selected_text(format!("{}%", prefs.ui_size))
                .width(160.0)
                .show_ui(ui, |ui| {
                    for size in crate::ui_scale::SIZES {
                        // (One that's in use stays choosable, wherever the
                        // window has since gone.)
                        let room = size <= crate::ui_scale::USUAL
                            || size == prefs.ui_size
                            || monitor.is_none_or(|m| crate::ui_scale::fits(size, m));
                        ui.add_enabled_ui(room, |ui| {
                            ui.selectable_value(&mut prefs.ui_size, size, format!("{size}%"))
                        })
                        .response
                        .on_disabled_hover_text(crate::locale::tr("当前屏幕空间不足，无法使用此尺寸。").into_owned());
                    }
                })
                .response
                .labelled_by(lid)
                .on_hover_text(crate::locale::tr("设置窗口内界面元素的显示大小").into_owned());
        });
        let in_use = self.ui_size_in_use();
        note(
            ui,
            &if in_use < prefs.ui_size {
                format!(
                    "当前屏幕最多可容纳 {in_use}% 的界面大小，现按此比例显示。此设置会缩放面板、文字、按钮和画布控制点，不会改变图案尺寸。"
                )
            } else {
                "缩放面板、文字、按钮和画布控制点，不会改变图案尺寸。".to_string()
            },
        );

        group(ui, "性能", false);
        row(ui, "针迹绘制", |ui, _| {
            ui.add_enabled(
                gpu,
                egui::Checkbox::new(&mut prefs.gpu, "使用显卡绘制针迹"),
            )
            .on_disabled_hover_text(
                crate::locale::tr("此电脑的显卡无法绘制针迹，将改由处理器绘制。").into_owned(),
            );
        });
        note(
            ui,
            "大型图案绘制速度更快。如果针迹未显示或显示异常，请关闭此选项。",
        );

        group(ui, "软件更新", false);
        let mut check = false;
        row(ui, "自动检查", |ui, _| {
            ui.checkbox(&mut prefs.auto_update, crate::locale::tr("启动时检查更新").into_owned())
                .on_hover_text(crate::locale::tr("启动时及之后每天向 GitHub 查询 ZigZag 是否有新版本；不会发送你的个人信息或图案。").into_owned() );
        });
        row(ui, "当前版本", |ui, lid| {
            value(ui, env!("CARGO_PKG_VERSION")).labelled_by(lid);
            check = ui.button(crate::locale::tr("立即检查").into_owned()).clicked();
        });
        if check {
            let ctx = ui.ctx().clone();
            self.updater.check(&ctx, true);
        }

        if units != self.dock.units {
            self.set_units(units);
        }
        if prefs != self.prefs {
            self.prefs = prefs;
            self.prefs.save();
            self.apply_prefs();
            // (The interface size is taken up at the start of a frame.)
            ui.ctx().request_repaint();
        }
    }

    fn settings_agent(&mut self, ui: &mut egui::Ui) {
        use crate::agent::AgentKind;
        let mut prefs = self.prefs.clone();
        let mut kind = self.agent.kind;

        group(ui, "AI 助手面板", true);
        row(ui, "运行环境", |ui, _| {
            let options = AgentKind::ALL.map(|k| (k, k.name()));
            crate::theme::segmented(ui, "settings-agent-kind", &mut kind, &options);
        });
        note(
            ui,
            "选择“AI 助手”面板使用的智能体。更改后会开始新的对话。",
        );
        // Its model and effort (also /model and /effort in its prompt).
        let ctx = ui.ctx().clone();
        let models = self.agent.models(&ctx);
        let efforts = self.agent.efforts(&ctx);
        let mut model = self.agent.model().map(str::to_string);
        let mut effort = self.agent.effort().map(str::to_string);
        let name_of = |m: &Option<String>| match m {
            None => "默认".to_string(),
            Some(id) => models
                .iter()
                .find(|x| x.id.eq_ignore_ascii_case(id))
                .map_or(id.clone(), |x| x.name.clone()),
        };
        row(ui, "模型", |ui, lid| {
            egui::ComboBox::from_id_salt("settings-agent-model")
                .selected_text(name_of(&model))
                .width(180.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut model, None, crate::locale::tr("默认").into_owned());
                    for m in &models {
                        ui.selectable_value(&mut model, Some(m.id.clone()), &m.name)
                            .on_hover_text(&m.about);
                    }
                })
                .response
                .labelled_by(lid);
        });
        row(ui, "推理强度", |ui, lid| {
            egui::ComboBox::from_id_salt("settings-agent-effort")
                .selected_text(effort.clone().unwrap_or_else(|| "默认".into()))
                .width(180.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut effort, None, crate::locale::tr("默认").into_owned());
                    for e in &efforts {
                        ui.selectable_value(&mut effort, Some(e.clone()), e);
                    }
                })
                .response
                .labelled_by(lid);
        });
        note(
            ui,
            "“默认”表示使用智能体自身的配置。更改会从下一条消息开始生效；每种智能体的设置彼此独立。",
        );
        row(ui, "提示词记录", |ui, _| {
            ui.checkbox(
                &mut prefs.agent_prompts,
                crate::locale::tr("将提示词保存在智能体创建的对象中").into_owned(),
            );
        });
        note(
            ui,
            "提示词会与智能体添加的对象一起保存，便于查看创建要求；分享的文件也会包含这些提示词。",
        );
        let mut clear = false;
        row(ui, "对话记录", |ui, _| {
            ui.checkbox(&mut prefs.agent_history, crate::locale::tr("在此电脑保存对话").into_owned());
            clear = ui
                .add_enabled(self.agent.store.kept(), egui::Button::new(crate::locale::tr("清除记录").into_owned()))
                .on_hover_text(crate::locale::tr("删除所有已保存的对话").into_owned())
                .clicked();
        });
        note(
            ui,
            "与智能体的对话保存在 ZigZag 设置目录中，不会写入图案文件。最近一天的对话会随图案保留；更早的记录可在“AI 助手”面板的时钟图标下查看。",
        );
        if clear {
            self.agent.store.clear();
            self.agent.forget_kept();
            for t in &mut self.tabs.list {
                t.chat.forget_kept();
            }
        }
        if model.as_deref() != self.agent.model() {
            self.agent.set_model(model, &ctx);
        }
        if effort.as_deref() != self.agent.effort() {
            self.agent.set_effort(effort);
        }

        group(ui, "智能体连接服务", false);
        row(ui, "服务状态", |ui, _| {
            ui.checkbox(&mut prefs.agent_server, crate::locale::tr("允许智能体连接").into_owned());
        });
        note(
            ui,
            "供本机上的 Claude Code、Claude Desktop、Codex 等智能体通过 MCP 连接。服务只监听本机。",
        );
        row(ui, "端口", |ui, lid| {
            ui.add_enabled(
                prefs.agent_server,
                egui::DragValue::new(&mut prefs.agent_port)
                    .range(1024..=u16::MAX)
                    .speed(1.0),
            )
            .labelled_by(lid);
        });
        row(ui, "运行状态", |ui, lid| {
            value(
                ui,
                &match (&self.mcp_ui.start_error, self.mcp_ui.port) {
                    (Some(e), _) => format!("未运行（{e}）"),
                    (None, Some(port)) => format!("正在监听端口 {port}"),
                    (None, None) => "已关闭".to_string(),
                },
            )
            .labelled_by(lid);
        });
        note(
            ui,
            "服务设置会在下次启动 ZigZag 时生效。",
        );

        group(ui, "操作日志", false);
        let mut show = false;
        row(ui, "工具调用", |ui, _| {
            ui.checkbox(&mut prefs.agent_log, crate::locale::tr("记录智能体操作").into_owned());
            let file = self.agent_log.file().is_some();
            show = ui
                .add_enabled(file, egui::Button::new(crate::locale::tr("查看日志").into_owned()))
                .on_disabled_hover_text(crate::locale::tr("目前还没有操作记录。").into_owned())
                .clicked();
        });
        note(
            ui,
            "记录每次工具调用的时间、工具名称、请求内容和返回结果。日志保存在此电脑的 ZigZag 设置目录中。",
        );
        if show && let Some(file) = self.agent_log.file() {
            crate::agent_log::open_text(file);
        }

        if kind != self.agent.kind {
            self.agent.set_kind(kind);
        }
        if prefs != self.prefs {
            let log = prefs.agent_log != self.prefs.agent_log;
            self.prefs = prefs;
            self.prefs.save();
            if log {
                self.apply_agent_log();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_remembered_and_odd_ones_ignored() {
        let file =
            std::env::temp_dir().join(format!("zigzag-settings-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut p = Prefs::load_from(Some(file.clone()));
        assert!(p.advanced, "every setting, unless it's turned off");
        assert_eq!(p.appearance, Appearance::System);
        assert!(p.gpu && p.agent_server && p.agent_log && p.auto_update);
        assert!(p.agent_prompts, "prompts kept unless it's turned off");
        assert!(p.fold_open("before-you-sew", true) && !p.fold_open("machine-details", false));
        assert_eq!(p.agent_port(), Some(crate::mcp::DEFAULT_PORT));
        assert_eq!(p.ui_size, 100);
        p.ui_size = 125;
        p.appearance = Appearance::Dark;
        p.gpu = false;
        p.agent_port = 9000;
        p.agent_log = false;
        p.agent_prompts = false;
        p.auto_update = false;
        assert!(p.show_jumps, "jump stitches drawn unless they're turned off");
        p.show_jumps = false;
        assert!(p.smart_guides, "smart guides on unless they're turned off");
        p.smart_guides = false;
        p.set_fold("before-you-sew", false);
        p.set_fold("machine-details", true);
        assert!(!p.fold_open("before-you-sew", true) && p.fold_open("machine-details", false));
        let back = Prefs::load_from(Some(file.clone()));
        assert_eq!(back, p);
        p.agent_server = false;
        p.save();
        assert_eq!(Prefs::load_from(Some(file.clone())).agent_port(), None);
        // A file someone else wrote: what's readable is read, the rest is
        // as it comes.
        std::fs::write(
            &file,
            r#"{"appearance":"plaid","gpu":"yes","agent_port":80,"interface_size":400}"#,
        )
        .unwrap();
        let odd = Prefs::load_from(Some(file.clone()));
        assert!(odd.folds.is_empty());
        assert!(odd.advanced, "settings that don't say: every setting");
        std::fs::write(
            &file,
            r#"{"sew_checklist":false,"sections":{"mcp-tools":true,"x":"open"}}"#,
        )
        .unwrap();
        let kept = Prefs::load_from(Some(file.clone()));
        assert!(!kept.fold_open("before-you-sew", true) && kept.fold_open("mcp-tools", false));
        assert_eq!(kept.folds.len(), 2);
        assert_eq!(odd.appearance, Appearance::System);
        assert_eq!(odd.ui_size, 100, "a size that isn't offered");
        assert!(odd.gpu);
        assert_eq!(odd.agent_port, crate::mcp::DEFAULT_PORT);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn a_machine_changed_in_settings_reaches_the_document_set_up_for_it() {
        let mut s = Studio::with_file(None, None);
        // One of your own, from the document as it is: its hoop.
        s.doc.settings.hoop = (150.0, 220.0);
        let id = s.machines.add_from("Shop Tajima", &s.doc.settings.clone());
        s.choose_machine(Some(&id));
        assert_eq!(s.doc.settings.hoop, (150.0, 220.0));
        assert_eq!(
            s.doc.settings.min_stitch_mm,
            profile::DEFAULT_MACHINE_MIN_STITCH_MM
        );
        // In Settings it's told it drops short stitches, wants triangle
        // locks and has another hoop: the document follows the first two,
        // and stays in the hoop it's in.
        let mut p = s.machines.find(&id).unwrap().clone();
        p.min_stitch_mm = Some(0.4);
        p.lock = Some(Lock::new(LockStyle::Triangle, 0.5, 3));
        p.hoops.push((300.0, 200.0));
        p.format = profile::machine_format("dst");
        s.update_machine(p);
        assert_eq!(s.doc.settings.min_stitch_mm, 0.4);
        assert_eq!(s.doc.settings.lock.style, LockStyle::Triangle);
        assert_eq!(s.doc.settings.hoop, (150.0, 220.0));
        assert_eq!(s.machine().and_then(|m| m.format), Some("dst"));
        // The hoop it's in taken away: it moves to the machine's default.
        let mut p = s.machines.find(&id).unwrap().clone();
        p.hoops.retain(|&h| !profile::same_hoop(h, (150.0, 220.0)));
        p.default_hoop = p.hoops[0];
        s.update_machine(p);
        assert_eq!(s.doc.settings.hoop, (300.0, 200.0));
        // A document on another machine is left alone; and ZigZag's own
        // machines aren't changed from here.
        s.choose_machine(Some("brother-5x7"));
        let mut p = s.machines.find(&id).unwrap().clone();
        p.min_stitch_mm = Some(0.6);
        s.update_machine(p);
        assert_eq!(
            s.doc.settings.min_stitch_mm,
            profile::DEFAULT_MACHINE_MIN_STITCH_MM
        );
        let mut builtin = s.machines.find("melco-summit").unwrap().clone();
        builtin.min_stitch_mm = Some(0.9);
        s.update_machine(builtin);
        assert_eq!(
            s.machines.find("melco-summit").unwrap().min_stitch_mm,
            Some(profile::DEFAULT_MACHINE_MIN_STITCH_MM)
        );
        // A copy of one of ZigZag's is yours to change.
        let copy = s.machines.duplicate("melco-summit").unwrap();
        assert!(s.machines.is_mine(&copy));
        let c = s.machines.find(&copy).unwrap();
        assert_eq!(
            (c.name.as_str(), c.min_stitch_mm, c.format),
            (
                "Melco Summit copy",
                Some(profile::DEFAULT_MACHINE_MIN_STITCH_MM),
                Some("exp")
            )
        );
        assert!(!c.tested && c.source.is_empty());
    }
}
