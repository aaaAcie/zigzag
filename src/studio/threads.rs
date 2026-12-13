//! The Threads panel: the design's threads in sewing order (with its color
//! changes and trims) or once each by color (edit one and every object in
//! that thread follows), and real thread charts to pick from.

pub use zigzag::formats::charts::brother_number;
use zigzag::formats::charts::BROTHER_NUMBERS;
use crate::app::Studio;
use crate::theme::{caption, pal_ui};
use crate::widgets::fmt_int;
use eframe::egui::{self, Color32, Sense, Stroke, Vec2};
use zigzag::formats::jef_data::JEF_PALETTE;
use zigzag::formats::pec_data::PEC_PALETTE;
use zigzag::params::Kind;

/// Thread charts we have real data for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Brand {
    #[default]
    Brother,
    Janome,
}

/// A chart's threads: (color, name, catalog number if known).
pub fn chart(b: Brand) -> Vec<([u8; 3], &'static str, Option<&'static str>)> {
    match b {
        Brand::Brother => PEC_PALETTE
            .iter()
            .skip(1)
            .map(|&(r, g, bl, n)| ([r, g, bl], n, brother_number([r, g, bl])))
            .collect(),
        Brand::Janome => JEF_PALETTE
            .iter()
            .skip(1)
            .map(|&(r, g, bl, n, k)| ([r, g, bl], n, Some(k)))
            .collect(),
    }
}


/// Brother Embroidery thread names by number, as Brother prints them
/// (Brother's "Thread Color List (BROTHER EMBROIDERY)" for Artspira).
const BROTHER_NAMES: [(&str, &str); 61] = [
    ("001", "White"),
    ("005", "Silver"),
    ("007", "Prussian Blue"),
    ("010", "Cream Brown"),
    ("017", "Light Blue"),
    ("019", "Sky Blue"),
    ("027", "Fresh Green"),
    ("030", "Vermilion"),
    ("058", "Dark Brown"),
    ("070", "Cornflower Blue"),
    ("079", "Salmon Pink"),
    ("085", "Pink"),
    ("086", "Deep Rose"),
    ("107", "Dark Fuchsia"),
    ("124", "Flesh Pink"),
    ("126", "Pumpkin"),
    ("202", "Lemon Yellow"),
    ("205", "Yellow"),
    ("206", "Harvest Gold"),
    ("208", "Orange"),
    ("209", "Tangerine"),
    ("214", "Deep Gold"),
    ("307", "Linen"),
    ("323", "Light Brown"),
    ("328", "Brass"),
    ("330", "Russet Brown"),
    ("333", "Amber Red"),
    ("337", "Reddish Brown"),
    ("339", "Clay Brown"),
    ("348", "Khaki"),
    ("399", "Warm Gray"),
    ("405", "Blue"),
    ("406", "Ultra Marine"),
    ("415", "Peacock Blue"),
    ("420", "Electric Blue"),
    ("502", "Mint Green"),
    ("507", "Emerald Green"),
    ("509", "Leaf Green"),
    ("513", "Lime Green"),
    ("515", "Moss Green"),
    ("517", "Dark Olive"),
    ("519", "Olive Green"),
    ("534", "Teal Green"),
    ("542", "Seacrest"),
    ("607", "Wisteria Violet"),
    ("612", "Lilac"),
    ("613", "Violet"),
    ("614", "Purple"),
    ("620", "Magenta"),
    ("704", "Pewter"),
    ("707", "Dark Gray"),
    ("800", "Red"),
    ("804", "Lavender"),
    ("807", "Carmine"),
    ("808", "Deep Green"),
    ("810", "Light Lilac"),
    ("812", "Cream Yellow"),
    ("817", "Gray"),
    ("843", "Beige"),
    ("869", "Royal Purple"),
    ("900", "Black"),
];

/// A Brother Embroidery thread by number: its color and name.
pub fn brother_thread(number: &str) -> Option<([u8; 3], &'static str)> {
    let c = BROTHER_NUMBERS.iter().find(|(_, n)| *n == number)?.0;
    let name = BROTHER_NAMES.iter().find(|(n, _)| *n == number)?.1;
    Some((c, name))
}

/// The Brother Embroidery thread that is exactly this color, if any:
/// (name, number).
pub fn brother_exact(c: [u8; 3]) -> Option<(&'static str, &'static str)> {
    let n = BROTHER_NUMBERS.iter().find(|(k, _)| *k == c)?.1;
    Some((brother_thread(n)?.1, n))
}

/// Nearest thread in a chart.
pub fn nearest(b: Brand, c: [u8; 3]) -> ([u8; 3], &'static str, Option<&'static str>) {
    type Found = ([u8; 3], &'static str, Option<&'static str>);
    thread_local! {
        // Asked for every block every frame (the lists): remembered.
        static MEMO: std::cell::RefCell<std::collections::HashMap<(Brand, [u8; 3]), Found>> =
            Default::default();
    }
    if let Some(f) = MEMO.with(|m| m.borrow().get(&(b, c)).copied()) {
        return f;
    }
    let found = chart(b)
        .into_iter()
        .min_by(|(a, _, _), (b, _, _)| {
            zigzag::formats::perceptual_distance(c, *a)
                .total_cmp(&zigzag::formats::perceptual_distance(c, *b))
        })
        .expect("charts aren't empty");
    MEMO.with(|m| m.borrow_mut().insert((b, c), found));
    found
}

pub(crate) fn label(name: &str, number: Option<&str>) -> String {
    let name = crate::locale::tr(name);
    match number {
        Some(k) => format!("{} ({k})", name),
        None => name.into_owned(),
    }
}

/// The thread of what's selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelThread {
    /// Nothing is selected.
    None,
    /// One thread, whether one layer has it or all of several do.
    One([u8; 3]),
    /// Several layers in different threads.
    Mixed,
}

impl Studio {
    /// The one object the thread picker was opened for, if it wasn't
    /// opened for the selection (see `picker_for`): a shape's outline.
    pub fn picker_outline(&self) -> Option<usize> {
        self.picker?;
        let uid = self.picker_for?;
        let o = self.doc.shapes.iter().position(|s| s.uid == uid)?;
        // (Still the outline of the one shape selected: not after the
        // selection moved on, or in another document.)
        match self.subjects()[..] {
            [shape] if self.outline_index(shape) == Some(o) => Some(o),
            _ => None,
        }
    }

    /// Open the thread picker at `at`: for the selection, or for the one
    /// object `outline` names (its uid).
    pub fn open_picker(&mut self, at: egui::Pos2, outline: Option<usize>) {
        self.picker = Some(at);
        self.picker_for = outline;
    }

    /// Close the thread picker.
    pub fn close_picker(&mut self) {
        self.picker = None;
        self.picker_for = None;
    }

    /// The objects the thread picker colors: the outline it was opened
    /// for, or the selection (but for an outline selected along with its
    /// shape, whose thread is its own).
    pub fn picker_targets(&self) -> Vec<usize> {
        match self.picker_outline() {
            Some(o) => vec![o],
            None => self.subjects(),
        }
    }

    /// The selection's thread: one color only when every selected layer
    /// has it (showing the first one's would say they all do).
    pub fn selection_thread(&self) -> SelThread {
        let mut colors = self
            .subjects()
            .into_iter()
            .filter_map(|i| self.doc.shapes.get(i).map(|s| s.color));
        match colors.next() {
            None => SelThread::None,
            Some(c) if colors.all(|d| d == c) => SelThread::One(c),
            Some(_) => SelThread::Mixed,
        }
    }
}

/// A swatch for a selection in several threads: no color of its own, and
/// a question mark (as Illustrator's fill swatch has for mixed fills).
pub fn paint_mixed(painter: &egui::Painter, r: egui::Rect, rounding: f32, p: &crate::theme::Pal) {
    painter.rect_filled(r, rounding, p.control);
    painter.rect_stroke(
        r,
        rounding,
        Stroke::new(1.0, p.control_border),
        egui::StrokeKind::Inside,
    );
    painter.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        "?",
        crate::theme::semibold((r.height() * 0.66).clamp(9.0, 22.0)),
        p.text,
    );
}

pub fn swatch(ui: &mut egui::Ui, c: [u8; 3], size: f32, selected: bool) -> egui::Response {
    let p = pal_ui(ui);
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let painter = ui.painter();
    painter.rect_filled(r, 3.0, Color32::from_rgb(c[0], c[1], c[2]));
    let border = if selected {
        Stroke::new(2.0, p.accent)
    } else {
        Stroke::new(1.0, Color32::from_black_alpha(45))
    };
    painter.rect_stroke(r, 3.0, border, egui::StrokeKind::Inside);
    if resp.hovered() {
        painter.rect_stroke(
            r.expand(1.0),
            4.0,
            Stroke::new(1.5, p.text),
            egui::StrokeKind::Outside,
        );
    }
    resp
}

/// Content width of the thread color picker.
pub(crate) const PICKER_W: f32 = 252.0;

impl Studio {
    /// Illustrator-style color picker for the selection's thread: the
    /// nearest real threads, a palette to pick from, and a small custom
    /// color field. Edits apply to every selected object.
    pub fn thread_picker(&mut self, ui: &mut egui::Ui) {
        use crate::theme::space;
        let sel = self.picker_targets();
        let for_outline = self.picker_outline().is_some();
        let p = pal_ui(ui);
        ui.set_width(PICKER_W);
        ui.spacing_mut().item_spacing.y = space::S;
        // Space between sections, on top of the usual item spacing.
        let section = |ui: &mut egui::Ui| ui.add_space(space::M - space::S);

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(if for_outline {
                    "Outline Thread Color"
                } else {
                    "Thread Color"
                })
                .size(13.0)
                .strong()
                .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::theme::icon_button(ui, crate::icons::Icon::Close, "Close", false, 20.0)
                    .on_hover_text(crate::locale::tr("Close (Esc)").into_owned())
                    .clicked()
                {
                    self.close_picker();
                }
            });
        });
        let Some(&first) = sel.first() else {
            crate::theme::caption(ui, "Select objects to choose their thread.");
            return;
        };
        let mut c = self.doc.shapes[first].color;
        let before = c;
        // Several threads selected: there's no one color to show, and
        // whatever is picked goes to them all.
        let mixed = !for_outline && self.selection_thread() == SelThread::Mixed;
        let brand = self.view_tools.brand;
        section(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            if mixed {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                paint_mixed(ui.painter(), r, 3.0, &p);
            } else {
                swatch(ui, c, 36.0, false);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = space::XS / 2.0;
                ui.add_space(space::XS / 2.0);
                if mixed {
                    ui.label(
                        egui::RichText::new(crate::locale::tr("Several threads").into_owned())
                            .size(13.0)
                            .color(p.text),
                    );
                    caption(
                        ui,
                        format!("Pick one for all {} selected layers", sel.len()),
                    );
                    return;
                }
                let (_, name, number) = nearest(brand, c);
                let b = if brand == Brand::Brother {
                    "Brother"
                } else {
                    "Janome"
                };
                ui.label(
                    egui::RichText::new(format!("{b} {}", label(name, number)))
                        .size(13.0)
                        .color(p.text),
                );
                caption(ui, format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]));
            });
        });
        section(ui);
        let mut picked = false;
        if let Some(t) = self.palette_section(ui, (!mixed).then_some(c), "picker") {
            c = t;
            picked = true;
        }
        section(ui);
        // Custom color: a disclosure row, flush with everything else.
        let open = self.palettes.custom_open;
        let (r, resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Custom Color"));
        let chev = egui::Rect::from_center_size(
            egui::pos2(r.left() + 5.0, r.center().y),
            Vec2::splat(9.0),
        );
        crate::icons::paint(
            ui.painter(),
            chev,
            if open {
                crate::icons::Icon::ChevronDown
            } else {
                crate::icons::Icon::ChevronRight
            },
            p.secondary,
        );
        ui.painter().text(
            egui::pos2(r.left() + 16.0, r.center().y),
            egui::Align2::LEFT_CENTER,
            "Custom Color",
            egui::FontId::proportional(12.0),
            if resp.hovered() { p.text } else { p.secondary },
        );
        if resp.clicked() {
            self.palettes.custom_open = !open;
        }
        if open {
            crate::widgets::compact_color_picker(ui, &mut c);
        }
        // (Picking the first layer's own thread still changes the others.)
        if c != before || (mixed && picked) {
            for &i in &sel {
                self.doc.shapes[i].color = c;
            }
        }
        // Each object back to its own color in the SVG.
        if sel
            .iter()
            .any(|&i| self.doc.shapes[i].color != self.doc.shapes[i].paint)
        {
            section(ui);
            if ui.button(crate::locale::tr("Use the SVG's Color").into_owned()).clicked() {
                for &i in &sel {
                    self.doc.shapes[i].color = self.doc.shapes[i].paint;
                }
            }
        }
    }

    /// Distinct thread colors in sewing order: (color, objects using it, stitches).
    pub fn design_threads(&self) -> Vec<([u8; 3], Vec<usize>, usize)> {
        let mut out: Vec<([u8; 3], Vec<usize>, usize)> = Vec::new();
        for (i, s) in self.doc.shapes.iter().enumerate() {
            if s.params.kind == Some(Kind::Skip) {
                continue;
            }
            let n = self.design.per_shape.get(i).copied().unwrap_or(0);
            match out.iter_mut().find(|(c, _, _)| *c == s.color) {
                Some(e) => {
                    e.1.push(i);
                    e.2 += n;
                }
                None => out.push((s.color, vec![i], n)),
            }
        }
        out
    }

    /// Snap every thread in the design to the nearest color in `palette`.
    pub fn match_to_palette(&mut self, palette: &[[u8; 3]]) -> usize {
        let mut changed = 0;
        for s in &mut self.doc.shapes {
            let Some(&c) = palette.iter().min_by(|a, b| {
                zigzag::formats::perceptual_distance(s.color, **a)
                    .total_cmp(&zigzag::formats::perceptual_distance(s.color, **b))
            }) else {
                continue;
            };
            if c != s.color {
                s.color = c;
                changed += 1;
            }
        }
        changed
    }

    /// Each thread the design uses, once: how many objects and stitches.
    /// Click a row to select its objects, its swatch to change the thread
    /// everywhere it's used.
    fn color_list(&mut self, ui: &mut egui::Ui) {
        let p = pal_ui(ui);
        let brand = self.view_tools.brand;
        let threads = self.design_threads();
        if threads.is_empty() {
            caption(ui, "No threads yet.");
        }
        let selected: Vec<usize> = self.sel_indices();
        let mut select = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut open_picker = None;
        for (c, objects, stitches) in &threads {
            use crate::theme::{LIST_SWATCH, ROW_H, space};
            // Same row layout as the sewing-order list.
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
            let on = !selected.is_empty()
                && objects.iter().all(|i| selected.contains(i))
                && selected.len() == objects.len();
            if on {
                ui.painter()
                    .rect_filled(rect, 5.0, p.accent.gamma_multiply(0.18));
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, 5.0, p.hover);
            }
            let sw = egui::Rect::from_min_size(
                egui::pos2(rect.left() + space::XS, rect.center().y - LIST_SWATCH / 2.0),
                Vec2::splat(LIST_SWATCH),
            );
            let swr = ui.interact(
                sw,
                ui.make_persistent_id(("thread-swatch", *c)),
                Sense::click(),
            );
            let painter = ui.painter();
            painter.rect_filled(sw, 3.0, Color32::from_rgb(c[0], c[1], c[2]));
            painter.rect_stroke(
                sw,
                3.0,
                Stroke::new(
                    if swr.hovered() { 1.5 } else { 1.0 },
                    if swr.hovered() {
                        p.text
                    } else {
                        Color32::from_black_alpha(40)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            let (_, name, number) = nearest(brand, *c);
            painter.text(
                egui::pos2(sw.right() + space::S, rect.center().y),
                egui::Align2::LEFT_CENTER,
                label(name, number),
                egui::FontId::proportional(12.0),
                if on { p.accent } else { p.text },
            );
            painter.text(
                egui::pos2(rect.right() - space::XS, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                format!("{} · {}", objects.len(), fmt_int(*stitches)),
                egui::FontId::proportional(11.0),
                p.secondary,
            );
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, label(name, number))
            });
            if swr
                .on_hover_text(crate::locale::tr("Change this thread everywhere it's used").into_owned())
                .clicked()
            {
                select = Some(objects.clone());
                // Just left of the dock, level with the row.
                let w = PICKER_W + 2.0 * space::M;
                open_picker = Some(egui::pos2(
                    rect.left() - space::M - space::S - w,
                    rect.top() - space::M,
                ));
            } else if resp
                .on_hover_text(format!(
                    "Select the {} object(s) sewn in this thread",
                    objects.len()
                ))
                .clicked()
            {
                select = Some(objects.clone());
            }
        }
        if let Some(at) = open_picker {
            // The picker edits the selection: every object in this thread.
            self.open_picker(at, None);
        }
        if let Some(v) = select {
            self.set_selection(&v);
        }
    }

    pub fn threads_body(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = crate::theme::space::S;

        // ---- The design's threads: in sewing order, or once each by color.
        crate::theme::segmented(
            ui,
            "thread-view",
            &mut self.view_tools.thread_order,
            &[(true, "Sewing Order"), (false, "By Color")],
        );
        ui.add_space(crate::theme::space::XS);
        if self.view_tools.thread_order {
            self.sequence_list(ui);
        } else {
            self.color_list(ui);
        }
        ui.spacing_mut().item_spacing.y = crate::theme::space::S;
        ui.add_space(crate::theme::space::S);
        // (Wrapped: in a narrow dock the counts go under the buttons.)
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(crate::locale::tr("Group Colors").into_owned())
                .on_hover_text(crate::locale::tr("Fewer thread changes, without breaking layering").into_owned())
                .clicked()
            {
                self.group_colors();
            }
            if ui
                .button(crate::locale::tr("Simplify…").into_owned())
                .on_hover_text(crate::locale::tr("Fewer threads, small details and trims (Object › Simplify Design…)").into_owned())
                .clicked()
            {
                self.open_design_dialog();
            }
            caption(
                ui,
                format!(
                    "{} changes · {} trims",
                    self.design.blocks.len().saturating_sub(1),
                    self.design.trim_count()
                ),
            );
        });
        // ---- A palette to pick from (off by default: the thread picker
        // has the same palettes; the panel's menu shows it).
        if !self.dock.show_palette {
            return;
        }
        let selected: Vec<usize> = self.sel_indices();
        ui.spacing_mut().item_spacing.y = crate::theme::space::S;
        crate::theme::section_break(ui);
        let has_sel = !selected.is_empty();
        let current = selected.first().map(|&i| self.doc.shapes[i].color);
        if let Some(c) = self.palette_section(ui, current, "threads") {
            if has_sel {
                for &i in &selected {
                    self.doc.shapes[i].color = c;
                }
            } else {
                self.status = "Select objects first, then click a thread to use it.".into();
            }
        }
        if ui
            .add(egui::Button::new(crate::locale::tr("Match All to Palette").into_owned()).small())
            .on_hover_text(crate::locale::tr("Change every color in the design to the nearest one in this palette").into_owned())
            .clicked()
        {
            self.match_all_to_palette();
        }
    }

    /// Every color in the design to the nearest in the chosen palette.
    pub fn match_all_to_palette(&mut self) {
        let src = self.palettes.source;
        let colors: Vec<[u8; 3]> = self
            .palettes
            .colors(src, self.view_tools.brand)
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let n = self.match_to_palette(&colors);
        let name = self.palettes.name(src);
        self.status = if colors.is_empty() {
            format!("{name} has no colors yet.")
        } else if n == 0 {
            format!("Every color is already in {name}.")
        } else {
            format!("Matched {n} object(s) to {name}.")
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use std::path::PathBuf;

    fn studio() -> Harness<'static, Studio> {
        let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/badge.svg"));
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 1500.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(Some(path), None),
            );
        h.run_steps(4);
        h
    }

    #[test]
    fn the_threads_panel_lists_sewing_order_or_colors() {
        let mut h = studio();
        assert!(h.state().view_tools.thread_order, "sewing order first");
        // Four blocks, Ultramarine twice; a row selects what it sews.
        assert!(h.query_by_label(crate::locale::tr("1 Ultramarine (406)").as_ref()).is_some());
        assert!(h.query_by_label(crate::locale::tr("4 Ultramarine (406)").as_ref()).is_some());
        h.get_by_label(crate::locale::tr("2 Pumpkin (126)").as_ref()).click();
        h.run_steps(2);
        let sun = h.state().names.iter().position(|n| n == "sun").unwrap();
        assert_eq!(h.state().sel_indices(), vec![sun]);
        // By color: each thread once.
        h.get_by_label(crate::locale::tr("By Color").as_ref()).click();
        h.run_steps(2);
        assert!(!h.state().view_tools.thread_order);
        assert!(h.query_by_label(crate::locale::tr("1 Ultramarine (406)").as_ref()).is_none());
        assert!(h.query_all_by_label(crate::locale::tr("Ultramarine (406)").as_ref()).count() > 0);
        // Group Colors is there either way.
        assert!(h.query_by_label(crate::locale::tr("Group Colors").as_ref()).is_some());
    }

    #[test]
    fn dark_navy_is_named_blue_not_green() {
        let (_, name, _) = nearest(Brand::Brother, [8, 8, 72]);
        assert!(!name.contains("Green"), "{name}");
    }

    #[test]
    fn the_tool_strip_swatch_opens_a_color_picker_for_the_selection() {
        let mut h = studio();
        // Just the picker's swatches (the Threads panel shows the same ones).
        h.state_mut().dock.toggle(crate::dock::PanelId::Threads);
        h.state_mut().set_selection(&[0, 1]);
        h.run_steps(2);
        // (The two are in different threads.)
        h.get_by_label(crate::locale::tr("Thread Color: several").as_ref()).click();
        h.run_steps(2);
        let (c, name, number) = chart(Brand::Brother)[10];
        h.get_by_label(&label(name, number)).click();
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes[0].color, c);
        assert_eq!(
            h.state().doc.shapes[1].color,
            c,
            "applies to the whole selection"
        );
        assert_eq!(h.state().undo.len(), 1);
        h.get_by_label(crate::locale::tr("Use the SVG's Color").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes[0].color, h.state().doc.shapes[0].paint);

        // Make a palette from the design, add the current thread with +.
        h.get_by_label(crate::locale::tr("Palette menu").as_ref()).click();
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("New Palette from This Design").as_ref()).click();
        h.run_steps(2);
        assert_eq!(h.state().palettes.mine.len(), 1);
        let n = h.state().palettes.mine[0].colors.len();
        assert_eq!(n, 3, "the design's three threads");
        // (One layer, so there is a current thread to add.)
        h.state_mut().set_selection(&[0]);
        h.state_mut().doc.shapes[0].color = [1, 2, 3];
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("Add Color").as_ref()).click();
        h.run_steps(2);
        assert_eq!(h.state().palettes.mine[0].colors.len(), n + 1);
        // The close button closes the picker.
        h.get_by_label(crate::locale::tr("Close").as_ref()).click();
        h.run_steps(2);
        assert!(h.query_by_label(crate::locale::tr("Add Color").as_ref()).is_none());
    }

    #[test]
    fn a_selection_in_several_threads_shows_no_one_color() {
        let mut h = studio();
        h.state_mut().dock.toggle(crate::dock::PanelId::Threads);
        let at = |h: &Harness<'_, Studio>, name: &str| {
            h.state().names.iter().position(|n| n == name).unwrap()
        };
        let (disc, sun, ring) = (at(&h, "disc"), at(&h, "sun"), at(&h, "ring"));
        assert_eq!(h.state().selection_thread(), SelThread::None);
        // The disc and the ring are one thread: that's the color shown.
        h.state_mut().set_selection(&[disc, ring]);
        h.run_steps(2);
        let navy = h.state().doc.shapes[disc].color;
        assert_eq!(h.state().selection_thread(), SelThread::One(navy));
        assert!(h.query_by_label(crate::locale::tr("Thread Color").as_ref()).is_some());
        assert!(h.query_by_label(crate::locale::tr("Thread Color: several").as_ref()).is_none());
        // The disc and the sun aren't: a question mark, not the disc's
        // color, in the tool strip and in the bar under the design.
        let (c, name, number) = chart(Brand::Brother)[10];
        h.state_mut().doc.shapes[disc].color = c;
        h.state_mut().set_selection(&[disc, sun]);
        h.run_steps(2);
        assert_eq!(h.state().selection_thread(), SelThread::Mixed);
        assert!(h.query_by_label(crate::locale::tr("Thread Color").as_ref()).is_none());
        assert!(h.query_by_label(crate::locale::tr("Thread color: several").as_ref()).is_some());
        // Its picker says so, and marks no thread as the current one.
        h.get_by_label(crate::locale::tr("Thread Color: several").as_ref()).click();
        h.run_steps(2);
        assert!(h.query_by_label(crate::locale::tr("Several threads").as_ref()).is_some());
        assert!(
            h.query_by_label(crate::locale::tr("Pick one for all 2 selected layers").as_ref())
                .is_some()
        );
        // Picking the thread the first layer already has still gives it
        // to the other.
        h.get_by_label(&label(name, number)).click();
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes[sun].color, c);
        assert_eq!(h.state().selection_thread(), SelThread::One(c));
        assert!(h.query_by_label(crate::locale::tr("Several threads").as_ref()).is_none());
    }

    /// A palette made from a thread kit holds just that kit's threads,
    /// named as the maker names them, and Match All keeps the design to
    /// them.
    #[test]
    fn a_palette_from_a_thread_kit() {
        let mut h = studio();
        h.state_mut().dock.toggle(crate::dock::PanelId::Threads);
        h.state_mut().set_selection(&[0]);
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("Thread Color").as_ref()).click();
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("Palette menu").as_ref()).click();
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("New Palette from Thread Kit").as_ref()).click();
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("Brother 12 Colors").as_ref()).click();
        h.run_steps(3);
        let p = &h.state().palettes;
        assert_eq!(p.mine.len(), 1);
        assert_eq!(p.mine[0].name, "Brother 12 Colors");
        assert_eq!(p.mine[0].colors.len(), 12);
        assert_eq!(p.source, crate::palettes::Source::Mine(0));
        // Swatches are named as threads, not hex codes.
        assert!(h.query_by_label(crate::locale::tr("Flesh Pink (124)").as_ref()).is_some());
        assert!(h.query_by_label(crate::locale::tr("Clay Brown (339)").as_ref()).is_some());

        // Linen is in Brother's 40 set though not in the PEC chart.
        let forty = crate::kits::KITS
            .iter()
            .find(|k| k.name == "Brother 40 Colors")
            .unwrap();
        let linen = crate::threads::brother_thread("307").unwrap().0;
        assert!(forty.colors().contains(&linen));

        // Match All: every object sews in a thread from the kit.
        h.state_mut().match_all_to_palette();
        h.run_steps(2);
        let kit = h.state().palettes.mine[0].colors.clone();
        assert!(
            h.state().doc.shapes.iter().all(|s| kit.contains(&s.color)),
            "every thread is one you have"
        );
    }

    #[test]
    fn threads_group_objects_by_color_and_match_to_a_chart() {
        let mut h = studio();
        let threads = h.state().design_threads();
        // disc and ring share #2f4858.
        assert_eq!(threads.len(), 3);
        assert_eq!(threads[0].1.len(), 2);

        h.state_mut().palettes.source = crate::palettes::Source::Chart(Brand::Janome);
        h.run_steps(1);
        // The palette is off in the panel by default; its menu shows it.
        assert!(h.query_by_label(crate::locale::tr("Match All to Palette").as_ref()).is_none());
        h.state_mut().dock.show_palette = true;
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("Match All to Palette").as_ref()).click();
        h.run_steps(3);
        assert!(h.state().status.contains("Matched"), "{}", h.state().status);
        for s in &h.state().doc.shapes {
            assert!(
                chart(Brand::Janome).iter().any(|(c, _, _)| *c == s.color),
                "{:?} is a Janome thread",
                s.color
            );
        }
        assert_eq!(h.state().undo.len(), 1, "one undo step");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run_steps(3);
        assert_eq!(h.state().design_threads().len(), 3);
        assert_eq!(h.state().doc.shapes[0].color, [0x2f, 0x48, 0x58]);
    }
}
