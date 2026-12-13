//! A macOS-flavoured look for the studio: system font, light and dark
//! palettes that follow the system appearance, accent blue, rounded controls,
//! and a few helpers for Mac-style forms (right-aligned labels, grouped
//! sections, segmented controls).

use crate::icons::{self, Icon};
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Pos2, Rect,
    Response, Sense, Shadow, Stroke, TextStyle, Theme, Vec2, Visuals,
};
use std::sync::Arc;

/// Colors for custom painting, matching the active appearance.
#[derive(Clone, Copy, Debug)]
pub struct Pal {
    pub dark: bool,
    /// Title bar / toolbar.
    pub toolbar: Color32,
    /// Docks and the tool strip.
    pub dock: Color32,
    /// Panel headers inside docks.
    pub header: Color32,
    /// Around the hoop.
    pub desk: Color32,
    pub separator: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub tertiary: Color32,
    pub accent: Color32,
    /// Hover wash for rows and icon buttons.
    pub hover: Color32,
    /// Pressed / selected-but-unfocused wash.
    pub pressed: Color32,
    pub control: Color32,
    pub control_border: Color32,
    pub warning: Color32,
    pub error: Color32,
    /// Floating HUD capsules on the canvas.
    pub hud: Color32,
}

pub const LIGHT: Pal = Pal {
    dark: false,
    toolbar: Color32::from_rgb(246, 246, 246),
    dock: Color32::from_rgb(242, 242, 242),
    header: Color32::from_rgb(234, 234, 234),
    desk: Color32::from_rgb(222, 222, 222),
    separator: Color32::from_rgb(214, 214, 214),
    text: Color32::from_rgb(29, 29, 31),
    secondary: Color32::from_rgb(110, 110, 115),
    tertiary: Color32::from_rgb(160, 160, 165),
    accent: Color32::from_rgb(0, 122, 255),
    hover: Color32::from_rgba_premultiplied(0, 0, 0, 13),
    pressed: Color32::from_rgba_premultiplied(0, 0, 0, 26),
    control: Color32::WHITE,
    control_border: Color32::from_rgb(204, 204, 204),
    warning: Color32::from_rgb(255, 149, 0),
    error: Color32::from_rgb(255, 59, 48),
    hud: Color32::from_rgba_premultiplied(30, 30, 30, 215),
};

pub const DARK: Pal = Pal {
    dark: true,
    toolbar: Color32::from_rgb(44, 44, 46),
    dock: Color32::from_rgb(36, 36, 38),
    header: Color32::from_rgb(44, 44, 46),
    desk: Color32::from_rgb(24, 24, 26),
    separator: Color32::from_rgb(58, 58, 60),
    text: Color32::from_rgb(235, 235, 240),
    secondary: Color32::from_rgb(152, 152, 157),
    tertiary: Color32::from_rgb(99, 99, 102),
    accent: Color32::from_rgb(10, 132, 255),
    hover: Color32::from_rgba_premultiplied(16, 16, 16, 16),
    pressed: Color32::from_rgba_premultiplied(28, 28, 28, 28),
    control: Color32::from_rgb(64, 64, 68),
    control_border: Color32::from_rgb(78, 78, 82),
    warning: Color32::from_rgb(255, 159, 10),
    error: Color32::from_rgb(255, 69, 58),
    hud: Color32::from_rgba_premultiplied(20, 20, 22, 225),
};

pub fn pal(ctx: &egui::Context) -> Pal {
    if ctx.theme() == Theme::Dark {
        DARK
    } else {
        LIGHT
    }
}

pub fn pal_ui(ui: &egui::Ui) -> Pal {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

/// System UI font: San Francisco on macOS, else Inter or another clean sans.
fn system_font() -> Option<(String, Vec<u8>, u32)> {
    for path in [
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/SFNSText.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(("system-ui".into(), bytes, 0));
        }
    }
    let db = zigzag::svg::fontdb();
    for family in [
        "Inter",
        "Segoe UI",
        "Cantarell",
        "Helvetica Neue",
        "Helvetica",
        "Arial",
        "DejaVu Sans",
    ] {
        let query = usvg::fontdb::Query {
            families: &[usvg::fontdb::Family::Name(family)],
            ..Default::default()
        };
        if let Some(id) = db.query(&query)
            && let Some((bytes, index)) = db.with_face_data(id, |d, i| (d.to_vec(), i))
        {
            return Some(("system-ui".into(), bytes, index));
        }
    }
    None
}

fn visuals(p: &Pal) -> Visuals {
    let mut v = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    let r = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.dock;
    w.noninteractive.weak_bg_fill = p.dock;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.separator);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = p.control;
    w.inactive.weak_bg_fill = p.control;
    w.inactive.bg_stroke = Stroke::new(1.0, p.control_border);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.corner_radius = r;
    let hover_bg = if p.dark {
        Color32::from_rgb(76, 76, 80)
    } else {
        Color32::from_rgb(247, 247, 247)
    };
    let active_bg = if p.dark {
        Color32::from_rgb(90, 90, 95)
    } else {
        Color32::from_rgb(232, 232, 232)
    };
    w.hovered.bg_fill = hover_bg;
    w.hovered.weak_bg_fill = hover_bg;
    w.hovered.bg_stroke = Stroke::new(1.0, p.control_border);
    w.hovered.fg_stroke = Stroke::new(1.0, p.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;
    w.active.bg_fill = active_bg;
    w.active.weak_bg_fill = active_bg;
    w.active.bg_stroke = Stroke::new(1.0, p.control_border);
    w.active.fg_stroke = Stroke::new(1.0, p.text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;
    w.open = w.hovered;
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = p.accent;
    v.faint_bg_color = p.header;
    v.extreme_bg_color = if p.dark {
        Color32::from_rgb(28, 28, 30)
    } else {
        Color32::WHITE
    };
    v.text_edit_bg_color = Some(v.extreme_bg_color);
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.error;
    v.panel_fill = p.dock;
    v.window_fill = if p.dark {
        Color32::from_rgb(40, 40, 42)
    } else {
        Color32::from_rgb(250, 250, 250)
    };
    v.window_stroke = Stroke::new(
        1.0,
        if p.dark {
            Color32::from_rgb(70, 70, 74)
        } else {
            Color32::from_rgb(208, 208, 208)
        },
    );
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    let shadow = Shadow {
        offset: [0, 6],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 110 } else { 45 }),
    };
    v.window_shadow = shadow;
    v.popup_shadow = shadow;
    v.slider_trailing_fill = true;
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = false;
    v.striped = false;
    v.weak_text_color = Some(p.secondary);
    v
}

fn style_for(p: &Pal, base: &egui::Style) -> egui::Style {
    let mut s = base.clone();
    s.visuals = visuals(p);
    s.text_styles = [
        (TextStyle::Heading, FontId::proportional(15.0)),
        (TextStyle::Body, FontId::proportional(13.0)),
        (TextStyle::Button, FontId::proportional(13.0)),
        (TextStyle::Small, FontId::proportional(11.0)),
        (TextStyle::Monospace, FontId::monospace(12.0)),
    ]
    .into();
    let sp = &mut s.spacing;
    sp.item_spacing = Vec2::new(space::S, space::S);
    sp.button_padding = Vec2::new(10.0, 3.0);
    sp.interact_size = Vec2::new(24.0, 22.0);
    sp.slider_width = 120.0;
    sp.combo_width = 140.0;
    sp.menu_margin = Margin::same(space::XS as i8 + 2);
    sp.window_margin = pad();
    sp.icon_width = 14.0;
    sp.icon_width_inner = 8.0;
    sp.scroll.floating = true;
    sp.scroll.bar_width = 7.0;
    s.interaction.tooltip_delay = 0.6;
    s
}

const SEMIBOLD: &str = "semibold";
static HAS_SEMIBOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The heading font: the system font a weight up. (The ordinary font until
/// [`install`] has run, as in tests.)
pub fn semibold(size: f32) -> FontId {
    if HAS_SEMIBOLD.load(std::sync::atomic::Ordering::Relaxed) {
        FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
    } else {
        FontId::proportional(size)
    }
}

/// A system CJK fallback font so Chinese UI labels render instead of tofu.
fn cjk_font() -> Option<(String, Vec<u8>, u32)> {
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, u32)] = &[
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
        ("/System/Library/Fonts/STHeiti Medium.ttc", 0),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0),
        ("/System/Library/Fonts/PingFang.ttc", 0),
    ];
    #[cfg(target_os = "windows")]
    let candidates: &[(&str, u32)] = &[
        ("C:\\Windows\\Fonts\\msyh.ttc", 0),
        ("C:\\Windows\\Fonts\\simhei.ttf", 0),
    ];
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let candidates: &[(&str, u32)] = &[
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
        ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
    ];
    for &(path, index) in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(("system-cjk".into(), bytes, index));
        }
    }
    None
}

/// Fonts and both appearances; the system setting picks between them.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut heavy = false;
    let mut cjk_insert_at = 0usize;
    if let Some((name, bytes, index)) = system_font() {
        let mut data = FontData::from_owned(bytes);
        data.index = index;
        // The same font a weight up, for headings (where the font has a
        // weight axis, as the system's does; elsewhere it's the same face).
        let mut bold = data.clone();
        bold.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", 600.0)]);
        fonts.font_data.insert(SEMIBOLD.into(), Arc::new(bold));
        heavy = true;
        fonts.font_data.insert(name.clone(), Arc::new(data));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, name);
        cjk_insert_at = 1;
    }
    if let Some((cjk_name, bytes, index)) = cjk_font() {
        let mut data = FontData::from_owned(bytes);
        data.index = index;
        // Align CJK glyphs with the visual center of buttons and mixed Latin labels.
        data.tweak.scale = 0.94;
        data.tweak.y_offset_factor = 0.20;
        fonts.font_data.insert(cjk_name.clone(), Arc::new(data));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(cjk_insert_at, cjk_name.clone());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push(cjk_name);
    }
    let mut family = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if heavy {
        family.insert(0, SEMIBOLD.into());
    }
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), family);
    ctx.set_fonts(fonts);
    HAS_SEMIBOLD.store(true, std::sync::atomic::Ordering::Relaxed);
    let base = (*ctx.global_style()).clone();
    ctx.set_style_of(Theme::Light, style_for(&LIGHT, &base));
    ctx.set_style_of(Theme::Dark, style_for(&DARK, &base));
    // Follow the system appearance; ZIGZAG_THEME=light|dark overrides it
    // (THREADLINE_THEME still works, from before the rename).
    let forced = std::env::var("ZIGZAG_THEME").or_else(|_| std::env::var("THREADLINE_THEME"));
    ctx.set_theme(match forced.as_deref() {
        Ok("light") => egui::ThemePreference::Light,
        Ok("dark") => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    });
}

// ---------------------------------------------------------------- spacing

/// The spacing scale (points). Every gap and margin in the app is one of
/// these, so things line up the same way everywhere.
pub mod space {
    /// Between tightly related things: swatches, icons in a row, a label
    /// and its caption.
    pub const XS: f32 = 4.0;
    /// Between items: form rows, buttons, list entries.
    pub const S: f32 = 8.0;
    /// Padding inside panels, popovers and windows; between sections.
    pub const M: f32 = 12.0;
}

/// Height of a row in a list (objects, threads, sewing order).
pub const ROW_H: f32 = 24.0;
/// An icon button in a panel (Transform's, the Layers list's…): an icon
/// about 15 points, drawn with the toolbar's and the tool strip's stroke.
/// (A smaller one rounds to a thinner stroke: see `icons::line_width`.)
pub const PANEL_ICON: f32 = 26.0;
/// An icon on its own, not in a button (the status bar's issues, machine
/// and agent connection): as big, and drawn with the same stroke, as a
/// panel's.
pub const STATUS_ICON: f32 = 15.0;
/// A color swatch in a list row.
pub const LIST_SWATCH: f32 = 16.0;

/// How wide a bar floating on the canvas may be (a tool's options, the
/// selection's task bar): the canvas less a margin each side. What doesn't
/// fit goes on to another row.
pub fn canvas_bar_width(canvas: egui::Rect) -> f32 {
    (canvas.width() - 2.0 * space::M).max(120.0)
}

/// Things kept together on one row of a row that wraps (a label and its
/// slider, in a bar on the canvas): the group goes on to the next row whole.
/// (A slider is a row of its own inside, which wouldn't move on by itself:
/// the group is placed at the size it was last frame.)
pub fn keep_together<R>(
    ui: &mut egui::Ui,
    id_salt: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let id = ui.make_persistent_id(("keep-together", id_salt));
    let was = ui.data(|d| d.get_temp::<Vec2>(id));
    if was.is_none() {
        // Not drawn till its size is known (no row jumping under it).
        ui.ctx().request_discard("a group's size");
    }
    let size = was.unwrap_or(Vec2::new(0.0, ui.spacing().interact_size.y));
    let r = ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), add);
    let now = r.response.rect.size();
    // (Past a rounding's difference: the same group at another x can come
    // out a hair wider, and would have it drawn again for nothing.)
    if was.is_none_or(|w| (w - now).abs().max_elem() > 0.5) {
        ui.data_mut(|d| d.insert_temp(id, now));
        ui.ctx().request_repaint();
    }
    r.inner
}

/// Inner margin for panels, popovers and windows.
pub fn pad() -> Margin {
    Margin::same(space::M as i8)
}

/// A window's title bar: the window's own frame, but only a little taller
/// than the title (egui's default pads it as much as the window's content).
pub fn title_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::window(&ctx.global_style()).inner_margin(Margin::symmetric(space::M as i8, 6))
}

/// A gap between sections: space, a hairline, space.
pub fn section_break(ui: &mut egui::Ui) {
    ui.add_space(space::M - ui.spacing().item_spacing.y);
    hline(ui);
    ui.add_space(space::M - ui.spacing().item_spacing.y);
}

// ---------------------------------------------------------------- widgets

/// Secondary-colored small caption (section titles, units, hints).
pub fn caption(ui: &mut egui::Ui, text: impl Into<String>) -> Response {
    let p = pal_ui(ui);
    let text = text.into();
    let text = crate::locale::tr(&text);
    ui.label(
        egui::RichText::new(text.as_ref())
            .size(11.0)
            .color(p.secondary),
    )
}

/// A two-column form: labels right-aligned in a fixed column, controls after.
pub fn form(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut Form)) {
    form_with(ui, id, true, None, add);
}

/// A form in a dock's panel whose advanced rows show only when `advanced`
/// (or when they've been changed: see [`Form::advanced`]). Returns how many
/// it left out. Like [`panel_form`], its rows wrap at the panel's edge.
pub fn form_for(ui: &mut egui::Ui, id: &str, advanced: bool, add: impl FnOnce(&mut Form)) -> usize {
    let right = ui.max_rect().right();
    form_with(ui, id, advanced, Some(right), add)
}

/// A form in a dock's panel: a row's controls that don't fit beside its
/// label go on under it, rather than past the panel's edge.
pub fn panel_form(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut Form)) {
    form_for(ui, id, true, add);
}

fn form_with(
    ui: &mut egui::Ui,
    id: &str,
    advanced: bool,
    wrap_at: Option<f32>,
    add: impl FnOnce(&mut Form),
) -> usize {
    // (The changed rows Basic showed last frame, and whether something is
    // in hand: see [`Form::advanced`].)
    let rows = ui.make_persistent_id(("form-rows-shown", id));
    let was: Vec<usize> = ui.data(|d| d.get_temp(rows)).unwrap_or_default();
    let in_hand = ui.ctx().egui_is_using_pointer() || ui.memory(|m| m.focused().is_some());
    let (left_out, shown) = form_rows(ui, id, advanced, was, in_hand, wrap_at, add);
    ui.data_mut(|d| d.insert_temp(rows, shown));
    left_out
}

fn form_rows(
    ui: &mut egui::Ui,
    id: &str,
    advanced: bool,
    was: Vec<usize>,
    in_hand: bool,
    wrap_at: Option<f32>,
    add: impl FnOnce(&mut Form),
) -> (usize, Vec<usize>) {
    let cell_ids = ui.make_persistent_id(("form-cell-heights", id));
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([space::S, space::S])
        .min_col_width(LABEL_W)
        .show(ui, |ui| {
            let mut f = Form {
                ui,
                all: advanced,
                mark: false,
                left_out: 0,
                asked: 0,
                was,
                in_hand,
                shown: Vec::new(),
                wrap_at,
                cells: Vec::new(),
                last_label: egui::Id::unique("form-top"),
                cell_ids,
            };
            add(&mut f);
            (f.left_out, f.shown)
        })
        .inner
}

pub const LABEL_W: f32 = 84.0;

pub struct Form<'a> {
    pub ui: &'a mut egui::Ui,
    /// Every row shows (Advanced), not only the basic ones.
    all: bool,
    /// The next row is an advanced one shown in Basic because it's been
    /// changed: its label says so.
    mark: bool,
    /// Advanced rows left out.
    left_out: usize,
    /// How many times [`Form::advanced`] has been asked, this frame.
    asked: usize,
    /// Which of those askings Basic showed a row for last frame, whether
    /// a control is in hand (the pointer down on one, or one typed in),
    /// and which it shows this frame.
    was: Vec<usize>,
    in_hand: bool,
    shown: Vec<usize>,
    /// Where rows wrap (a panel's edge), or nowhere.
    wrap_at: Option<f32>,
    /// The wrapping cells there have been, this frame: each one's name (its
    /// row's label; a wide row's, the label before it) and how many of that
    /// name. A cell's height is remembered by these, not by how far down
    /// the form it is: rows coming and going (another stitch type, Advanced)
    /// leave the others' where they were.
    cells: Vec<(egui::Id, usize)>,
    /// The last row's label, naming the wide rows after it.
    last_label: egui::Id,
    /// Where they're remembered: this form's, by its own id.
    cell_ids: egui::Id,
}

impl Form<'_> {
    /// Whether to show an advanced row (or rows): always in Advanced; in
    /// Basic only when `changed` from what the fabric would do, so that
    /// nothing out of sight changes the stitches (an agent's change
    /// included). Such a row's label is marked.
    ///
    /// A row that's showing stays while a control is in hand: dragged
    /// through the value it had before it was changed (a slider across
    /// its default), it would otherwise go from under the pointer.
    pub fn advanced(&mut self, changed: bool) -> bool {
        if self.all {
            return true;
        }
        let k = self.asked;
        self.asked += 1;
        let show = changed || (self.in_hand && self.was.contains(&k));
        self.mark = show;
        if show {
            self.shown.push(k);
        } else {
            self.left_out += 1;
        }
        show
    }

    /// One row: a right-aligned label and whatever `add` puts next to it.
    /// Returns the label's id so controls can be `labelled_by` it.
    pub fn row<R>(&mut self, label: &str, add: impl FnOnce(&mut egui::Ui, egui::Id) -> R) -> R {
        let p = pal_ui(self.ui);
        let shown_label = crate::locale::tr(label);
        let marked = std::mem::take(&mut self.mark);
        let put_label = |ui: &mut egui::Ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(LABEL_W, 22.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let l = ui.label(egui::RichText::new(shown_label.as_ref()).color(p.secondary));
                    if marked {
                        // (A dot before the label: an advanced setting,
                        // changed.)
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 2.5, p.accent);
                        l.on_hover_text(
                            crate::locale::tr("An advanced setting, shown because it's been changed. Reset to Defaults puts it back.").into_owned(),
                        )
                    } else {
                        l
                    }
                },
            )
            .inner
        };
        // A row whose controls wrap to more lines: its label level with the
        // first of them, not halfway down.
        self.last_label = egui::Id::unique(label);
        let key = self.cell_key(egui::Id::unique(("row", label)));
        let tall = self
            .wrap_at
            .and_then(|_| self.ui.data(|d| d.get_temp::<f32>(key)))
            .filter(|&h| h > 22.0 + 1.0);
        let l = match tall {
            Some(h) => {
                self.ui
                    .allocate_ui_with_layout(
                        Vec2::new(LABEL_W, h),
                        egui::Layout::top_down(egui::Align::Max),
                        put_label,
                    )
                    .inner
            }
            None => put_label(self.ui),
        };
        let r = match self.wrap_at {
            Some(right) => self.wrapping_cell(right, key, |ui| add(ui, l.id)),
            None => self.ui.horizontal(|ui| add(ui, l.id)).inner,
        };
        self.ui.end_row();
        r
    }

    /// A full-width row without a label (notes, checkbox groups).
    pub fn wide(&mut self, add: impl FnOnce(&mut egui::Ui)) {
        self.ui.label(crate::locale::tr("").into_owned());
        match self.wrap_at {
            Some(right) => {
                let key = self.cell_key(egui::Id::unique(("wide", self.last_label)));
                self.wrapping_cell(right, key, add);
            }
            None => {
                self.ui.horizontal_wrapped(add);
            }
        }
        self.ui.end_row();
    }

    /// Where a wrapping cell's height is remembered: by its name, and how
    /// many of that name came before it in the form (two rows with one
    /// label are two cells).
    fn cell_key(&mut self, name: egui::Id) -> egui::Id {
        let nth = match self.cells.iter_mut().find(|(n, _)| *n == name) {
            Some((_, count)) => {
                *count += 1;
                *count
            }
            None => {
                self.cells.push((name, 0));
                0
            }
        };
        self.cell_ids.with((name, nth))
    }

    /// A row's controls, wrapping at `right` (a panel's edge). Placed as
    /// wide as the rest of the panel and as tall as they were last frame,
    /// said outright: a grid lays a cell out at its first line's height,
    /// centred in the row, and a cell that wraps to more lines would start
    /// low and run into the row under it. (On a grid's first frame its
    /// column is narrower than the panel, too.)
    fn wrapping_cell<R>(
        &mut self,
        right: f32,
        key: egui::Id,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        let w = (right - self.ui.cursor().left()).max(0.0);
        let line = self.ui.spacing().interact_size.y;
        let was = self.ui.data(|d| d.get_temp::<f32>(key));
        let (inner, content) = self
            .ui
            .allocate_ui_with_layout(
                Vec2::new(w, was.unwrap_or(line)),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    // (Measured on its own, in a line's height: the cell is
                    // as tall as asked, and what's centred in it would move
                    // down with it.)
                    let first = Rect::from_min_size(ui.max_rect().min, Vec2::new(w, line));
                    let r = ui.scope_builder(egui::UiBuilder::new().max_rect(first), add);
                    (r.inner, r.response.rect.height())
                },
            )
            .inner;
        let now = content.max(line);
        if was.is_none_or(|h| (h - now).abs() > 0.5) {
            // (Not shown at the wrong height: laid out again.)
            self.ui.data_mut(|d| d.insert_temp(key, now));
            self.ui.ctx().request_discard("a form row's height");
        }
        inner
    }
}

/// Slider plus an editable value field, for a setting that falls back to a
/// default until changed. Returns the slider's response.
#[allow(clippy::too_many_arguments)]
pub fn value_row(
    f: &mut Form,
    label: &str,
    value: &mut Option<f64>,
    default: f64,
    range: std::ops::RangeInclusive<f64>,
    suffix: &str,
    step: f64,
    tip: &str,
) -> Response {
    f.row(label, |ui, lid| {
        let shown = value.unwrap_or((default / step).round() * step);
        let mut v = shown;
        // (Wide enough for what the value is now: a control narrower than
        // its value would pull the value in just by being shown.)
        let range = range.start().min(shown)..=range.end().max(shown);
        ui.spacing_mut().slider_width = 100.0;
        let r = ui
            .add(
                egui::Slider::new(&mut v, range.clone())
                    .show_value(false)
                    .step_by(step),
            )
            .labelled_by(lid);
        let r = if tip.is_empty() {
            r
        } else {
            r.on_hover_text(tip)
        };
        let decimals = if step >= 1.0 {
            0
        } else if step >= 0.1 {
            1
        } else {
            2
        };
        let field = ui.add(
            egui::DragValue::new(&mut v)
                .range(range)
                .speed(step)
                .fixed_decimals(decimals)
                .suffix(suffix),
        );
        // Only a change someone made counts: the slider snaps to its steps,
        // and a value that isn't on one would be moved by being shown.
        let touched = r.dragged()
            || r.clicked()
            || r.has_focus()
            || field.dragged()
            || field.has_focus()
            || field.lost_focus();
        if (r.changed() || field.changed()) && touched && v != shown {
            *value = Some(v);
        }
        r
    })
}

/// A borderless square icon button (toolbar / tool strip style).
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    selected: bool,
    size: f32,
) -> Response {
    let label = crate::locale::tr(label);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label.as_ref())
    });
    let p = pal_ui(ui);
    let enabled = ui.is_enabled();
    let bg = if selected {
        Some(if p.dark {
            Color32::from_rgb(70, 70, 74)
        } else {
            Color32::from_rgb(222, 222, 224)
        })
    } else if resp.is_pointer_button_down_on() {
        Some(p.pressed)
    } else if resp.hovered() && enabled {
        Some(p.hover)
    } else {
        None
    };
    if let Some(bg) = bg {
        ui.painter().rect_filled(rect, 6.0, bg);
    }
    let c = if !enabled {
        p.tertiary
    } else if selected {
        p.accent
    } else {
        p.secondary
    };
    icons::paint(ui.painter(), rect.shrink(size * 0.22), icon, c);
    resp.on_hover_text(label.as_ref())
}

/// Mac segmented control. Returns true when the value changed.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    id: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let p = pal_ui(ui);
    let font = FontId::proportional(12.0);
    let labels: Vec<_> = options.iter().map(|(_, l)| crate::locale::tr(l)).collect();
    let widths: Vec<f32> = options
        .iter()
        .zip(&labels)
        .map(|((_, _), l)| {
            ui.painter()
                .layout_no_wrap(l.to_string(), font.clone(), p.text)
                .size()
                .x
                + 22.0
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 4.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, 24.0), Sense::hover());
    let track = if p.dark {
        Color32::from_rgb(28, 28, 30)
    } else {
        Color32::from_rgb(227, 227, 229)
    };
    ui.painter().rect_filled(rect, 7.0, track);
    let mut x = rect.left() + 2.0;
    let mut changed = false;
    for (k, (((v, _), label), w)) in options.iter().zip(&labels).zip(&widths).enumerate() {
        let r = Rect::from_min_size(
            Pos2::new(x, rect.top() + 2.0),
            Vec2::new(*w, rect.height() - 4.0),
        );
        let resp = ui.interact(r, ui.make_persistent_id((id, k)), Sense::click());
        let on = *value == *v;
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, label.as_ref()));
        if on {
            let sel = if p.dark {
                Color32::from_rgb(99, 99, 102)
            } else {
                Color32::WHITE
            };
            ui.painter().rect_filled(r, 5.0, sel);
            if !p.dark {
                ui.painter().rect_stroke(
                    r,
                    5.0,
                    Stroke::new(0.5, Color32::from_black_alpha(30)),
                    egui::StrokeKind::Inside,
                );
            }
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 5.0, p.hover);
        }
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            label.as_ref(),
            font.clone(),
            p.text,
        );
        if resp.clicked() && !on {
            *value = *v;
            changed = true;
        }
        x += w;
    }
    changed
}

/// The heading of a section that folds away: a chevron and its name, the
/// whole row to click. `open` is how it stands; the caller keeps that
/// (in the settings, so it's the same next time: see `Prefs::fold_open`)
/// and draws what's under it when it's open.
pub fn fold_header(ui: &mut egui::Ui, title: &str, open: bool) -> Response {
    let p = pal_ui(ui);
    let title = crate::locale::tr(title);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, title.as_ref()));
    let ink = if resp.hovered() { p.text } else { p.secondary };
    let chevron = Rect::from_center_size(
        Pos2::new(rect.left() + 5.0, rect.center().y),
        Vec2::splat(9.0),
    );
    icons::paint(
        ui.painter(),
        chevron,
        if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
        ink,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 16.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        title.as_ref(),
        FontId::proportional(12.5),
        p.text,
    );
    resp
}

/// A thin horizontal separator line.
pub fn hline(ui: &mut egui::Ui) {
    let p = pal_ui(ui);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .hline(r.x_range(), r.center().y, Stroke::new(1.0, p.separator));
}

/// Rounded "callout" box (tips, issues inside a panel).
pub fn callout(ui: &mut egui::Ui, color: Color32, icon: Icon, text: &str) {
    let p = pal_ui(ui);
    egui::Frame::new()
        .fill(color.gamma_multiply(if p.dark { 0.18 } else { 0.12 }))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(space::S as i8, space::XS as i8 + 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                icons::paint(ui.painter(), r, icon, color);
                ui.add(egui::Label::new(egui::RichText::new(text).size(12.0).color(p.text)).wrap());
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_icons_have_the_toolbars_stroke() {
        // An icon button's glyph is its size less 22% each side.
        let stroke = |button: f32, ppp: f32| icons::line_width(button * 0.56, ppp);
        for ppp in [1.0, 2.0] {
            let panel = stroke(PANEL_ICON, ppp);
            assert_eq!(panel, stroke(28.0, ppp), "the toolbar's, at {ppp}×");
            assert_eq!(panel, stroke(30.0, ppp), "the tool strip's, at {ppp}×");
            assert_eq!(
                panel,
                icons::line_width(STATUS_ICON, ppp),
                "the status bar's, at {ppp}×"
            );
        }
    }
}
