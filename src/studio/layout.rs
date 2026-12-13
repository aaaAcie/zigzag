//! Object layout in the studio: multi-select, drag to move, scale/rotate
//! handles, numeric position and size, mirror, duplicate, copy/paste, nudge.
//! Every finished gesture is one undo step written into the SVG.
//!
//! The gestures follow Illustrator: corner handles scale freely and Shift
//! keeps proportions, Option scales from the center, Shift constrains moves
//! to 45°, Option-drag moves a copy, just outside a corner rotates, smart
//! guides snap to other objects and the hoop, and ⌘D repeats the last
//! transform (Transform Again).

use crate::app::{Studio, shape_bounds};
use eframe::egui::{self, Color32, Key, Pos2, Rect, Stroke, Vec2};
use zigzag::document::{Document, Fragment};
use zigzag::geom::{
    Affine, Bounds, IDENTITY, P, affine_mul, rotate_about, scale_about, translation,
};
use zigzag::svg::Geometry;

/// Grab handles on the selection box. Scale handles carry which sides move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Handle {
    /// (-1, 0, 1) per axis: the side being dragged.
    Scale(i8, i8),
    Rotate,
}

#[derive(Clone, Debug)]
pub enum DragMode {
    Move,
    Scale { handle: (i8, i8), bounds: Bounds },
    Rotate { center: P },
}

/// A canvas gesture in progress, previewed live and committed on release.
pub struct Drag {
    pub mode: DragMode,
    /// Pointer position where the drag started (design units).
    pub start: P,
    /// The document before the gesture.
    pub base: Document,
    pub indices: Vec<usize>,
    /// Every object the gesture carries: those, and the other half of
    /// each one's element (a shape's outline goes where the shape goes,
    /// selected with it or not).
    pub carried: Vec<usize>,
    /// The plan on show has been split so that what's carried is in
    /// blocks of its own (see `update_drag`).
    pub split: bool,
    pub m: Affine,
    /// The selection's bounds when the gesture started.
    pub bounds: Bounds,
    /// What smart guides snap to: other objects' bounds, and the hoop.
    pub targets: Vec<Bounds>,
    /// Smart guide lines to draw (design units).
    pub guides: Vec<(P, P)>,
    /// Option is held during a move (or the Rotate tool's turn): release
    /// drops a copy.
    pub copy: bool,
    /// The Rotate tool's gesture, not the selection box's rotate corner:
    /// Option leaves a turned copy, and Transform Again repeats it about
    /// the same point.
    pub tool: bool,
}

/// Modifier keys during a canvas gesture.
#[derive(Clone, Copy, Debug, Default)]
pub struct DragMods {
    /// Keep proportions (scale), 45° steps (move, rotate).
    pub shift: bool,
    /// Scale from the center; move a copy.
    pub alt: bool,
    /// Snap to smart guides.
    pub snap: bool,
    /// Snap distance (design units).
    pub tol: f64,
}

/// The last transform, for Transform Again (⌘D).
#[derive(Clone, Debug)]
pub struct LastTransform {
    pub m: Affine,
    /// Selection bounds it was applied to; replays follow the selection.
    pub from: Bounds,
    /// It made a copy (Option-drag, Duplicate).
    pub copy: bool,
    /// A turn about the Rotate tool's reference point: replays keep that
    /// point (as VectorCraft's Transform Again repeats the matrix) rather
    /// than following the selection, so copies go round it.
    pub fixed: bool,
}

/// Paste offset so a duplicate doesn't land exactly on its original (units).
pub const DUPLICATE_OFFSET: f64 = 30.0;

/// Room left on each side when fitting artwork to the hoop (mm).
pub const HOOP_MARGIN_MM: f64 = 2.0;

#[derive(Default, Clone)]
pub struct LayoutState {
    pub multi: Vec<usize>,
    /// The Pathfinder operation applied last, for Repeat Pathfinder.
    pub last_pathfinder: Option<zigzag::document::Pathfinder>,
    /// The task bar's outline row is tucked away (the outline itself is
    /// as it was: the bar's outline button shows its thread).
    pub outline_row_closed: bool,
    /// Where the task bar's grip moved it.
    pub task_bar_place: crate::taskbar::TaskBarPlace,
    pub clipboard: Vec<Fragment>,
    /// A copy's SVG, waiting to go on the system clipboard (it needs the
    /// egui context, so it's written at the next frame).
    pub system_clipboard: Option<String>,
    /// Numeric fields being edited: x, y, w, h (mm).
    pub fields: Option<[f64; 4]>,
    pub lock_aspect: bool,
    pub rotate_by: f64,
    /// Pastes since the last copy, to cascade them.
    pub pastes: usize,
    /// Groups shown open in the Layers panel.
    pub expanded: std::collections::HashSet<String>,
    /// Runs of a group shown open on their own (a group with other layers
    /// sewn between its own is listed as a row for each run): by group,
    /// the uids of the layers in its open runs. A run is open while any of
    /// its layers is here, so it stays open as they're reordered, and a
    /// layer that joins it is in an open run.
    pub open_runs: std::collections::HashMap<String, std::collections::HashSet<usize>>,
    /// Groups entered by double-clicking (Illustrator's isolation mode),
    /// outermost first. Clicks select inside the innermost one.
    pub isolated: Vec<String>,
    /// For Transform Again.
    pub last: Option<LastTransform>,
    /// The Offset Path window, when open: the distance (mm).
    pub offset_dialog: Option<f64>,
    /// The Round Corners window, when open.
    pub corner_dialog: Option<CornerDialog>,
    /// The Simplify window, when open.
    pub simplify_dialog: Option<crate::path_tools::SimplifyDialog>,
    /// The Simplify Design window, when open.
    pub design_dialog: Option<crate::simplify::DesignDialog>,
    /// The Clean Up window, when open.
    pub cleanup_dialog: Option<crate::path_tools::CleanUpDialog>,
    /// The Test Swatches window, when open.
    pub swatch_dialog: Option<crate::swatches::SwatchDialog>,
    /// Edit › Copy Stitch Settings.
    pub settings_clip: Option<zigzag::params::Params>,
    /// The Transform panel's reference point: (-1, 0, 1) per axis, as in
    /// Illustrator's 9-square locator. X/Y show this point; W/H scale about it.
    pub reference: (i8, i8),
}

/// The Round Corners window: radius (mm), kind, and the document before
/// the preview (Cancel puts it back; OK makes the change one undo step).
#[derive(Clone)]
pub struct CornerDialog {
    pub radius: f64,
    pub kind: zigzag::bezier::CornerKind,
    pub base: Document,
    pub indices: Vec<usize>,
    pub only: Vec<zigzag::bezier::AnchorRef>,
    pub shown: Option<(f64, zigzag::bezier::CornerKind)>,
    pub cut: usize,
}

/// Snap `vals` (positions on one axis that move together) to the nearest
/// target line within `tol`: (shift to apply, the line snapped to, target).
fn snap_axis(
    vals: [f64; 3],
    targets: &[Bounds],
    x_axis: bool,
    tol: f64,
) -> Option<(f64, f64, usize)> {
    let mut best: Option<(f64, f64, usize)> = None;
    for (k, t) in targets.iter().enumerate() {
        let lines = if x_axis {
            [t.min.x, t.center().x, t.max.x]
        } else {
            [t.min.y, t.center().y, t.max.y]
        };
        for l in lines {
            for v in vals {
                let d = l - v;
                if d.abs() <= tol && best.is_none_or(|(b, _, _)| d.abs() < b.abs()) {
                    best = Some((d, l, k));
                }
            }
        }
    }
    best
}

/// A guide line through `at` on one axis, spanning `a` and `b`.
fn guide(at: f64, x_axis: bool, a: &Bounds, b: &Bounds) -> (P, P) {
    if x_axis {
        let (lo, hi) = (a.min.y.min(b.min.y), a.max.y.max(b.max.y));
        (P::new(at, lo), P::new(at, hi))
    } else {
        let (lo, hi) = (a.min.x.min(b.min.x), a.max.x.max(b.max.x));
        (P::new(lo, at), P::new(hi, at))
    }
}

fn moved(b: &Bounds, m: Affine) -> Bounds {
    let mut out = Bounds::empty();
    for p in [
        b.min,
        b.max,
        P::new(b.min.x, b.max.y),
        P::new(b.max.x, b.min.y),
    ] {
        out.add(zigzag::geom::affine_apply(m, p));
    }
    out
}

/// The Transform panel's reference point of `b`.
pub fn reference_point(b: &Bounds, r: (i8, i8)) -> P {
    let pick = |lo: f64, hi: f64, k: i8| match k {
        -1 => lo,
        1 => hi,
        _ => (lo + hi) / 2.0,
    };
    P::new(pick(b.min.x, b.max.x, r.0), pick(b.min.y, b.max.y, r.1))
}

/// The width of the Transform panel's X, Y, W and H fields.
const FIELD_W: f32 = 88.0;

/// Illustrator's reference point locator: nine squares, the chosen one
/// filled. Returns a newly clicked point.
fn reference_locator(ui: &mut egui::Ui, current: (i8, i8)) -> Option<(i8, i8)> {
    let p = crate::theme::pal_ui(ui);
    // (In a slot as wide as the proportions lock under it.)
    let (slot, resp) =
        ui.allocate_exact_size(Vec2::splat(crate::theme::PANEL_ICON), egui::Sense::click());
    let r = Rect::from_center_size(slot.center(), Vec2::splat(22.0));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Reference point"));
    let resp =
        resp.on_hover_text(crate::locale::tr("Reference point: X and Y show this point; resizing keeps it in place").into_owned());
    let painter = ui.painter();
    let cell = |k: i8| (k + 1) as f32 * 8.0 + 3.0;
    let mut picked = None;
    painter.rect_stroke(
        r.shrink(3.0),
        1.0,
        Stroke::new(1.0, p.tertiary),
        egui::StrokeKind::Inside,
    );
    for x in [-1i8, 0, 1] {
        for y in [-1i8, 0, 1] {
            let c = r.min + Vec2::new(cell(x), cell(y));
            let on = (x, y) == current;
            let sq = Rect::from_center_size(c, Vec2::splat(if on { 5.0 } else { 4.0 }));
            if on {
                painter.rect_filled(sq, 0.5, p.accent);
            } else {
                painter.rect_filled(sq, 0.5, p.control);
                painter.rect_stroke(
                    sq,
                    0.5,
                    Stroke::new(1.0, p.secondary),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let k = |v: f32| ((v - 11.0) / 8.0).round().clamp(-1.0, 1.0) as i8;
        picked = Some((k(pos.x - r.min.x), k(pos.y - r.min.y)));
    }
    picked.filter(|&v| v != current)
}

/// The transform the panel applies: scale about the reference point to
/// `w`×`h`, then move the reference point to `at` (all design units).
pub fn panel_transform(b: &Bounds, r: (i8, i8), at: P, w: f64, h: f64) -> Affine {
    let rp = reference_point(b, r);
    let sx = if b.width() > 0.0 { w / b.width() } else { 1.0 };
    let sy = if b.height() > 0.0 {
        h / b.height()
    } else {
        1.0
    };
    affine_mul(translation(at - rp), scale_about(rp, sx, sy))
}

/// Whether the objects at `members` are one thing drawn: a single object,
/// or a shape and its outline (one element of the artwork, sewn as two).
/// A group holding only that is "a group of one".
pub fn one_thing(shapes: &[zigzag::svg::Shape], members: &[usize]) -> bool {
    match members {
        [] | [_] => true,
        [first, rest @ ..] => {
            let id = &shapes[*first].id;
            !id.is_empty() && rest.iter().all(|&i| shapes[i].id == *id)
        }
    }
}

impl Studio {
    /// Open the groups that a document just opened would show in Layers as
    /// one closed row: a level's only group starts open, and so on down
    /// while a group holds nothing but another. (A design that is one group
    /// is otherwise a list of one row, with every layer a click away.)
    pub fn open_lone_groups(&mut self) {
        let shapes = &self.doc.shapes;
        let mut members: std::collections::HashMap<&str, Vec<usize>> =
            std::collections::HashMap::new();
        for (i, s) in shapes.iter().enumerate() {
            for g in &s.groups {
                members.entry(g.as_str()).or_default().push(i);
            }
        }
        // The groups each object is listed under, outermost first (a group
        // of one isn't listed: see `object_rows`).
        let listed: Vec<Vec<&String>> = shapes
            .iter()
            .map(|s| {
                s.groups
                    .iter()
                    .filter(|g| !one_thing(shapes, &members[g.as_str()]))
                    .collect()
            })
            .collect();
        let mut open = Vec::new();
        'levels: for depth in 0.. {
            let mut only: Option<&String> = None;
            let mut loose = false;
            for gs in &listed {
                match (gs.get(depth), only) {
                    (None, _) => loose = true,
                    (Some(g), None) => only = Some(g),
                    (Some(g), Some(o)) if *g == o => {}
                    _ => break 'levels,
                }
            }
            let Some(g) = only else { break };
            open.push(g.clone());
            // Something beside it: what's in it isn't the only thing here.
            if loose {
                break;
            }
        }
        self.layout.expanded.extend(open);
    }

    /// Objects in group `g`, in sewing order.
    pub fn group_members(&self, g: &str) -> Vec<usize> {
        (0..self.doc.shapes.len())
            .filter(|&i| self.doc.shapes[i].groups.iter().any(|x| x == g))
            .collect()
    }

    /// The objects of group `g` sewn one after another with object `i`
    /// among them: all of the group, unless other objects are sewn between
    /// its own. Then it's listed in Layers as a group for each such run,
    /// and a run is what a click selects, as it's what the list shows: a
    /// background sewn first doesn't take with it waves sewn last, for
    /// having been added to the design together.
    pub fn group_run(&self, g: &str, i: usize) -> Vec<usize> {
        let shapes = &self.doc.shapes;
        let within = |j: usize| shapes[j].groups.iter().any(|x| x == g);
        if i >= shapes.len() || !within(i) {
            return Vec::new();
        }
        let (mut lo, mut hi) = (i, i);
        while lo > 0 && within(lo - 1) {
            lo -= 1;
        }
        while hi + 1 < shapes.len() && within(hi + 1) {
            hi += 1;
        }
        (lo..=hi).collect()
    }

    /// The group object `i` shows in, in Layers: the innermost it's in that
    /// isn't a group of one (which is listed as its object).
    pub fn shown_group(&self, i: usize) -> Option<String> {
        self.doc
            .shapes
            .get(i)?
            .groups
            .iter()
            .rev()
            .find(|g| !one_thing(&self.doc.shapes, &self.group_members(g)))
            .cloned()
    }

    /// Whether the Layers row of group `g` over object `i` is open: the
    /// whole group is (`layout.expanded`: an entered group, a document's
    /// only one), or that run of it (`layout.open_runs`).
    pub fn run_open(&self, g: &str, i: usize) -> bool {
        if self.layout.expanded.contains(g) {
            return true;
        }
        let Some(open) = self.layout.open_runs.get(g).filter(|o| !o.is_empty()) else {
            return false;
        };
        self.group_run(g, i)
            .iter()
            .any(|&m| open.contains(&self.doc.shapes[m].uid))
    }

    /// Open or close the Layers row of group `g` over object `i`: that
    /// row, not the group's other runs (each stays as it was).
    pub fn toggle_run(&mut self, g: &str, i: usize) {
        let was = self.run_open(g, i);
        let uids = |s: &Studio, of: Vec<usize>| -> Vec<usize> {
            of.into_iter().map(|m| s.doc.shapes[m].uid).collect()
        };
        // Open as a whole till now: each run on its own from here.
        if self.layout.expanded.remove(g) {
            let all = uids(self, self.group_members(g));
            self.layout.open_runs.entry(g.to_string()).or_default().extend(all);
        }
        let run = uids(self, self.group_run(g, i));
        let open = self.layout.open_runs.entry(g.to_string()).or_default();
        if was {
            open.retain(|u| !run.contains(u));
        } else {
            open.extend(run);
        }
    }

    /// Whether any of the objects at `of` is in a group that shows as one
    /// (in one pass over the design, however many are asked about).
    pub fn any_grouped(&self, of: &[usize]) -> bool {
        // Each group's first element, and whether it has another.
        let mut seen: std::collections::HashMap<&str, (&str, bool)> =
            std::collections::HashMap::new();
        for s in &self.doc.shapes {
            for g in &s.groups {
                let e = seen.entry(g.as_str()).or_insert((s.id.as_str(), false));
                e.1 |= e.0 != s.id || s.id.is_empty();
            }
        }
        of.iter().filter_map(|&i| self.doc.shapes.get(i)).any(|s| {
            s.groups
                .iter()
                .any(|g| seen.get(g.as_str()).is_some_and(|e| e.1))
        })
    }

    /// The entered group, if any.
    pub fn scope(&self) -> Option<&str> {
        self.layout.isolated.last().map(String::as_str)
    }

    /// Whether object `i` is inside the entered group (always, if none).
    pub fn in_scope(&self, i: usize) -> bool {
        match self.scope() {
            None => i < self.doc.shapes.len(),
            Some(g) => self
                .doc
                .shapes
                .get(i)
                .is_some_and(|s| s.groups.iter().any(|x| x == g)),
        }
    }

    /// The group a click on object `i` selects: its outermost group inside
    /// the entered group (or at the top level). None: the object stands alone.
    pub fn click_group(&self, i: usize) -> Option<String> {
        let groups = &self.doc.shapes.get(i)?.groups;
        let start = match self.scope() {
            None => 0,
            Some(g) => groups.iter().position(|x| x == g)? + 1,
        };
        // A group of one (Illustrator often wraps each object, and names it
        // with stitch settings) is just the object.
        groups[start..]
            .iter()
            .find(|g| !one_thing(&self.doc.shapes, &self.group_members(g)))
            .cloned()
    }

    /// [`Studio::click_group`] for each of `idx`, the groups looked through
    /// once for them all (a Select All is hundreds of objects, asked about
    /// whenever the menus are brought up to date).
    pub fn click_groups(&self, idx: &[usize]) -> Vec<Option<String>> {
        let shapes = &self.doc.shapes;
        // Each group: its first member's id, how many members, and whether
        // they're one thing (see `one_thing`).
        let mut seen: std::collections::HashMap<&str, (&str, usize, bool)> = Default::default();
        for s in shapes {
            for g in &s.groups {
                let e = seen.entry(g.as_str()).or_insert((s.id.as_str(), 0, true));
                e.1 += 1;
                if e.1 > 1 && (e.0.is_empty() || e.0 != s.id) {
                    e.2 = false;
                }
            }
        }
        let scope = self.scope();
        idx.iter()
            .map(|&i| {
                let groups = &shapes.get(i)?.groups;
                let start = match scope {
                    None => 0,
                    Some(g) => groups.iter().position(|x| x == g)? + 1,
                };
                groups[start..]
                    .iter()
                    .find(|g| seen.get(g.as_str()).is_some_and(|e| !e.2))
                    .cloned()
            })
            .collect()
    }

    /// The selection as what its settings are for: every selected object
    /// but an outline whose own shape is selected too (clicked as one
    /// group, or caught in one selection box). Such an outline goes where
    /// its shape goes, but the stitch type and thread shown and set are the
    /// shape's; the outline's are its own, in the task bar's second row.
    pub fn subjects(&self) -> Vec<usize> {
        let sel = self.sel_indices();
        if sel.len() < 2 {
            return sel;
        }
        // (One pass, whatever is selected: a Select All is hundreds.)
        let shapes = &self.doc.shapes;
        let filled: std::collections::HashSet<&str> = sel
            .iter()
            .filter(|&&i| self.takes_outline(i))
            .map(|&i| shapes[i].id.as_str())
            .collect();
        sel.iter()
            .copied()
            .filter(|&i| {
                !(shapes[i].part == zigzag::svg::Part::Stroke
                    && filled.contains(shapes[i].id.as_str()))
            })
            .collect()
    }

    /// Select object `i` the way a click does: its whole group (the run of
    /// it that `i` is sewn in: see `group_run`), unless `direct`
    /// (⌘-click). `add` (Shift) adds to or removes from the selection.
    /// Clicking outside the entered group leaves it.
    pub fn click_select(&mut self, i: usize, add: bool, direct: bool) {
        if !self.in_scope(i) {
            self.exit_isolation();
        }
        let pick = match (direct, self.click_group(i)) {
            (false, Some(g)) => self.group_run(&g, i),
            _ => vec![i],
        };
        if !add {
            self.set_selection(&pick);
            return;
        }
        let mut sel = self.sel_indices();
        if pick.iter().all(|j| sel.contains(j)) {
            sel.retain(|j| !pick.contains(j));
        } else {
            sel.extend(
                pick.into_iter()
                    .filter(|j| !sel.contains(j))
                    .collect::<Vec<_>>(),
            );
        }
        self.set_selection(&sel);
    }

    /// Double-click on object `i`: go one level into its group, so clicks
    /// and drags work on the pieces inside, and select the piece clicked.
    pub fn enter_group(&mut self, i: usize) {
        if !self.in_scope(i) {
            self.exit_isolation();
        }
        if let Some(g) = self.click_group(i) {
            self.layout.expanded.insert(g.clone());
            self.status = format!(
                "Editing group \"{}\". Press Esc or double-click empty canvas to leave it.",
                self.group_label(&g)
            );
            self.layout.isolated.push(g);
        }
        self.click_select(i, false, false);
    }

    /// Leave the innermost entered group, selecting it. False if none.
    pub fn exit_group(&mut self) -> bool {
        let Some(g) = self.layout.isolated.pop() else {
            return false;
        };
        let members = self.group_members(&g);
        self.set_selection(&members);
        match self.scope() {
            Some(outer) => self.status = format!("Editing group \"{}\".", self.group_label(outer)),
            None => self.clear_group_status(),
        }
        true
    }

    /// Leave every entered group.
    pub fn exit_isolation(&mut self) {
        if !self.layout.isolated.is_empty() {
            self.layout.isolated.clear();
            self.clear_group_status();
        }
    }

    fn clear_group_status(&mut self) {
        if self.status.starts_with("Editing group") {
            self.status.clear();
        }
    }

    /// Drop entered groups that no longer exist (deleted, undone) and leave
    /// isolation when the selection moved outside it (e.g. from the Objects
    /// panel).
    pub fn tidy_isolation(&mut self) {
        if self.layout.isolated.is_empty() {
            return;
        }
        if let Some(k) = self
            .layout
            .isolated
            .iter()
            .position(|g| !self.doc.shapes.iter().any(|s| s.groups.contains(g)))
        {
            self.layout.isolated.truncate(k);
        }
        if self.sel_indices().iter().any(|&i| !self.in_scope(i)) {
            self.exit_isolation();
        }
    }

    /// Readable name for a group id.
    pub fn group_label(&self, g: &str) -> String {
        if let Some(name) = self.doc.group_name(g) {
            return name.to_string();
        }
        let words = zigzag::svg::name_words(g);
        if words.is_empty() {
            "Group".into()
        } else {
            words.join(" ")
        }
    }

    /// Every selected object (primary first, then the rest), as indices.
    pub fn sel_indices(&self) -> Vec<usize> {
        let mut out: Vec<usize> = self.sel_index().into_iter().collect();
        if self.layout.multi.is_empty() {
            return out;
        }
        // One pass over the objects (a Select All of a traced design is
        // hundreds of them), not one per selected object.
        let at: std::collections::HashMap<usize, usize> = self
            .doc
            .shapes
            .iter()
            .enumerate()
            .map(|(i, s)| (s.uid, i))
            .collect();
        let mut seen: std::collections::HashSet<usize> = out.iter().copied().collect();
        for uid in &self.layout.multi {
            if let Some(&i) = at.get(uid)
                && seen.insert(i)
            {
                out.push(i);
            }
        }
        out
    }

    pub fn set_selection(&mut self, indices: &[usize]) {
        self.select_index(indices.first().copied());
        self.layout.multi = indices
            .iter()
            .skip(1)
            .filter_map(|&i| self.doc.shapes.get(i))
            .map(|s| s.uid)
            .collect();
    }

    /// Shift-click: add or remove an object from the selection.
    pub fn toggle_selected(&mut self, i: usize) {
        let mut sel = self.sel_indices();
        if let Some(k) = sel.iter().position(|&j| j == i) {
            sel.remove(k);
        } else {
            sel.push(i);
        }
        self.set_selection(&sel);
    }

    pub fn selection_bounds(&self) -> Bounds {
        let mut b = Bounds::empty();
        for i in self.sel_indices() {
            let sb = shape_bounds(&self.doc.shapes[i]);
            if !sb.is_empty() {
                b.add(sb.min);
                b.add(sb.max);
            }
        }
        b
    }

    /// Bounds of objects as sewn: stroke widths included.
    pub fn art_bounds(&self, idx: &[usize]) -> Bounds {
        let mut b = Bounds::empty();
        for &i in idx {
            let s = &self.doc.shapes[i];
            let sb = shape_bounds(s);
            if sb.is_empty() {
                continue;
            }
            let r = match &s.geometry {
                Geometry::Stroke { width, .. } => width / 2.0,
                Geometry::Fill { .. } => 0.0,
            };
            b.add(sb.min - P::new(r, r));
            b.add(sb.max + P::new(r, r));
        }
        b
    }

    /// Scale the selection (everything, if nothing is selected) to fill the
    /// hoop, less a small margin, and center it. With `only_shrink`, artwork
    /// that already fits is left alone. Returns the scale applied.
    pub fn fit_to_hoop(&mut self, only_shrink: bool) -> Option<f64> {
        let had_sel = !self.sel_indices().is_empty();
        if !had_sel {
            let all: Vec<usize> = (0..self.doc.shapes.len()).collect();
            self.set_selection(&all);
        }
        let idx = self.sel_indices();
        let b = self.art_bounds(&idx);
        let (hw, hh) = self.hoop_dims();
        let room = |mm: f64| (mm - 2.0 * HOOP_MARGIN_MM) * 10.0;
        let s = (room(hw) / b.width().max(1e-9)).min(room(hh) / b.height().max(1e-9));
        let done = |me: &mut Studio| {
            if !had_sel {
                me.set_selection(&[]);
            }
        };
        if b.is_empty() || !s.is_finite() || (only_shrink && s >= 1.0) {
            done(self);
            return None;
        }
        let c = b.center();
        let m = affine_mul(translation(P::default() - c), scale_about(c, s, s));
        let ok = self.transform_selected(m, "Fitted");
        done(self);
        if !ok {
            return None;
        }
        self.status = format!(
            "Scaled {} to {:.0}% ({}) to fit the {} hoop.",
            if had_sel {
                "the selection"
            } else {
                "the design"
            },
            s * 100.0,
            crate::units::fmt_size(b.width() * s, b.height() * s),
            crate::units::fmt_size(hw * 10.0, hh * 10.0),
        );
        Some(s)
    }

    /// Transform the selection by `m` (design units) as one undo step.
    pub fn transform_selected(&mut self, m: Affine, what: &str) -> bool {
        let idx = self.sel_indices();
        if idx.is_empty() || m == IDENTITY {
            return false;
        }
        let uids: Vec<usize> = idx.iter().map(|&i| self.doc.shapes[i].uid).collect();
        let from = self.selection_bounds();
        match self.structural(|d| d.transform(&idx, m)) {
            Ok(()) => {
                self.status = format!("{what} {}.", self.selection_label(idx.len()));
                self.restore_selection(&uids);
                self.layout.last = Some(LastTransform {
                    m,
                    from,
                    copy: false,
                    fixed: false,
                });
                true
            }
            Err(e) => {
                self.status = format!("Couldn't {}: {e:#}", what.to_lowercase());
                false
            }
        }
    }

    pub(crate) fn restore_selection(&mut self, uids: &[usize]) {
        let idx: Vec<usize> = uids
            .iter()
            .filter_map(|u| self.doc.shapes.iter().position(|s| s.uid == *u))
            .collect();
        self.set_selection(&idx);
    }

    fn selection_label(&self, n: usize) -> String {
        match (n, self.sel_index()) {
            (1, Some(i)) => self
                .names
                .get(i)
                .cloned()
                .unwrap_or_else(|| "object".into()),
            _ => format!("{n} objects"),
        }
    }

    pub fn duplicate_selected(&mut self) {
        self.copy_selection_by(P::new(DUPLICATE_OFFSET, DUPLICATE_OFFSET), "Duplicated");
    }

    /// Copy the selection, shifted by `d` (design units), and select the copy.
    pub fn copy_selection_by(&mut self, d: P, what: &str) -> bool {
        let idx = self.sel_indices();
        if idx.is_empty() {
            return false;
        }
        let from = self.selection_bounds();
        let label = self.selection_label(idx.len());
        let mut new = Vec::new();
        match self.structural(|doc| {
            new = doc.duplicate(&idx, d)?;
            Ok(())
        }) {
            Ok(()) => {
                self.status = format!("{what} {label}.");
                self.set_selection(&new);
                self.layout.last = Some(LastTransform {
                    m: translation(d),
                    from,
                    copy: true,
                    fixed: false,
                });
                true
            }
            Err(e) => {
                self.status = format!("Couldn't duplicate: {e:#}");
                false
            }
        }
    }

    /// Leave the selection where it is and add a copy of it transformed by
    /// `m` (design units), selected: one undo step. (A rotated copy; a
    /// copy that only moves is [`Self::copy_selection_by`].)
    pub fn copy_selection_with(&mut self, m: Affine, what: &str) -> bool {
        let idx = self.sel_indices();
        if idx.is_empty() {
            return false;
        }
        let from = self.selection_bounds();
        let label = self.selection_label(idx.len());
        let mut new = Vec::new();
        match self.structural(|doc| {
            let made = doc.duplicate(&idx, P::default())?;
            let uids: Vec<usize> = made.iter().map(|&i| doc.shapes[i].uid).collect();
            // (Lettering, live corners and fill angles turn as they do
            // for any transform.)
            doc.transform(&made, m)?;
            new = uids
                .iter()
                .filter_map(|u| doc.shapes.iter().position(|s| s.uid == *u))
                .collect();
            Ok(())
        }) {
            Ok(()) => {
                self.status = format!("{what} {label}.");
                self.set_selection(&new);
                self.layout.last = Some(LastTransform {
                    m,
                    from,
                    copy: true,
                    fixed: false,
                });
                true
            }
            Err(e) => {
                self.status = format!("Couldn't copy: {e:#}");
                false
            }
        }
    }

    /// The transform just made was a turn about the Rotate tool's
    /// reference point: Transform Again repeats it about that point.
    pub(crate) fn keep_last_fixed(&mut self) {
        if let Some(l) = &mut self.layout.last {
            l.fixed = true;
        }
    }

    /// What a Pathfinder operation takes from the selection: each object,
    /// or for a Shape Mode, each group selected among other objects as one
    /// shape (a group selected alone is its members, as in Illustrator).
    pub fn pathfinder_operands(&self, op: zigzag::document::Pathfinder) -> Vec<Vec<usize>> {
        // (The shapes: an outline selected along with its shape isn't one
        // of the things combined, and goes with the shape.)
        let idx = self.subjects();
        if op.shape_op().is_none() {
            return idx.into_iter().map(|i| vec![i]).collect();
        }
        let groups = self.click_groups(&idx);
        if groups.iter().all(|g| g.is_some() && *g == groups[0]) {
            return idx.into_iter().map(|i| vec![i]).collect();
        }
        let mut out: Vec<Vec<usize>> = Vec::new();
        let mut at: std::collections::HashMap<String, usize> = Default::default();
        for (i, g) in idx.into_iter().zip(groups) {
            match g {
                Some(g) => match at.get(&g) {
                    Some(&k) => out[k].push(i),
                    None => {
                        at.insert(g, out.len());
                        out.push(vec![i]);
                    }
                },
                None => out.push(vec![i]),
            }
        }
        out
    }

    /// Whether the selection is enough for Pathfinder operation `op`.
    pub fn pathfinder_ready(&self, op: zigzag::document::Pathfinder) -> bool {
        // (Two objects or more are always two operands or more for a Shape
        // Mode: of one group they're its members, each one; otherwise two
        // groups, or a group and an object, or two objects. So the count
        // answers it, without working the operands out for every menu item.)
        self.subjects().len() >= op.min_objects()
    }

    /// Apply a Pathfinder operation to the selection.
    pub fn pathfinder_selected(&mut self, op: zigzag::document::Pathfinder) {
        let operands = self.pathfinder_operands(op);
        let n: usize = operands.iter().map(Vec::len).sum();
        let mut made = Vec::new();
        match self.structural(|d| {
            made = d.run_pathfinder(&operands, op)?;
            Ok(())
        }) {
            Ok(()) => {
                self.layout.last_pathfinder = Some(op);
                self.set_selection(&made);
                let objects = |k: usize| {
                    if k == 1 {
                        "1 object".to_string()
                    } else {
                        format!("{k} objects")
                    }
                };
                self.status = match op.shape_op() {
                    Some(_) => format!("{}: {} into one shape.", op.label(), objects(n)),
                    None => format!(
                        "{}: {} from {}.",
                        op.label(),
                        objects(made.len()),
                        objects(n)
                    ),
                };
            }
            Err(e) => self.status = format!("Couldn't {}: {e:#}", op.label().to_lowercase()),
        }
    }

    pub fn offset_selected(&mut self, mm: f64) {
        // (Each shape once: not its outline as well, selected with it.)
        let idx = self.subjects();
        let mut new = Vec::new();
        match self.structural(|d| {
            new = d.offset_path(&idx, mm * 10.0)?;
            Ok(())
        }) {
            Ok(()) => {
                self.set_selection(&new);
                self.status = format!("Offset by {mm:+.1} mm (the new shape is behind).");
            }
            Err(e) => self.status = format!("Couldn't offset: {e:#}"),
        }
    }

    /// Object › Path › Release Compound Path: the new group opens in the
    /// Layers list so its pieces show.
    pub fn release_compound_selected(&mut self) {
        let idx = self.sel_indices();
        let mut new = Vec::new();
        let mut groups = Vec::new();
        match self.structural(|d| {
            (new, groups) = d.release_compound(&idx)?;
            Ok(())
        }) {
            Ok(()) => {
                for g in groups {
                    self.layout.expanded.insert(g);
                }
                self.set_selection(&new);
                self.status = format!(
                    "Released into {} objects, grouped. Each one has its own stitch settings now.",
                    new.len()
                );
            }
            Err(e) => self.status = format!("Couldn't release: {e:#}"),
        }
    }

    pub fn outline_stroke_selected(&mut self) {
        let idx = self.sel_indices();
        let mut new = Vec::new();
        match self.structural(|d| {
            new = d.outline_stroke(&idx)?;
            Ok(())
        }) {
            Ok(()) => {
                self.set_selection(&new);
                self.status = format!("Outlined {} line(s) into shapes.", new.len());
            }
            Err(e) => self.status = format!("Couldn't outline: {e:#}"),
        }
    }

    /// Object › Break into Columns, on the selection.
    pub fn break_into_columns_selected(&mut self) {
        let idx = self.sel_indices();
        let mut new = Vec::new();
        match self.structural(|d| {
            new = d.break_into_columns(&idx)?;
            Ok(())
        }) {
            Ok(()) => {
                self.set_selection(&new);
                self.status = format!(
                    "Broke it into {} satin columns, sewn as before. Reorder them in Layers or reshape their rails; they stay one piece of thread while they're in one group with the same settings.",
                    new.len()
                );
            }
            Err(e) => self.status = format!("Couldn't break into columns: {e:#}"),
        }
    }

    /// Whether object `i` is a shape that can have an outline: a filled
    /// shape, not a line (one already) and not text.
    pub fn takes_outline(&self, i: usize) -> bool {
        use zigzag::svg::{Geometry, Part};
        self.doc.shapes.get(i).is_some_and(|s| {
            s.part == Part::Fill && !s.id.is_empty() && matches!(s.geometry, Geometry::Fill { .. })
        }) && self.doc.lettering(i).is_none()
    }

    /// Shape `i`'s outline (its index among the objects), if it has one:
    /// sewn, or switched off for now (hidden, keeping its settings).
    pub fn outline_index(&self, i: usize) -> Option<usize> {
        if !self.takes_outline(i) {
            return None;
        }
        let id = &self.doc.shapes[i].id;
        self.doc.shapes.iter().position(|o| {
            o.id == *id
                && o.part == zigzag::svg::Part::Stroke
                && o.params.kind != Some(zigzag::params::Kind::Skip)
        })
    }

    /// Whether shape `i` has an outline that's sewn.
    pub fn outline_on(&self, i: usize) -> bool {
        self.outline_index(i)
            .is_some_and(|o| !self.doc.shapes[o].params.hidden())
    }

    /// Of the objects at `indices`, whether any is a shape that can have an
    /// outline, and whether all of those have one that's sewn (in one pass
    /// over the design, for the task bar's button on a big selection).
    pub fn outline_state(&self, indices: &[usize]) -> (bool, bool) {
        let shapes: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| self.takes_outline(i))
            .collect();
        if shapes.is_empty() {
            return (false, false);
        }
        let sewn: std::collections::HashSet<&str> = self
            .doc
            .shapes
            .iter()
            .filter(|o| {
                o.part == zigzag::svg::Part::Stroke
                    && o.params.kind != Some(zigzag::params::Kind::Skip)
                    && !o.params.hidden()
            })
            .map(|o| o.id.as_str())
            .collect();
        let all = shapes
            .iter()
            .all(|&i| sewn.contains(self.doc.shapes[i].id.as_str()));
        (true, all)
    }

    /// Whether Add Outline has something to add to object `i`: a shape
    /// that can have an outline and isn't sewn with one.
    pub fn can_outline(&self, i: usize) -> bool {
        self.takes_outline(i) && !self.outline_on(i)
    }

    /// Give the shapes among `indices` an outline (`on`), or take theirs
    /// away, as one undo step. On: a running stitch round the edge, or the
    /// outline a shape has that's hidden, shown again as it was. Off: the
    /// outline is removed (undo brings it back). The selection stays on
    /// the shapes: an outline is set up in their task bar's second row.
    /// Returns how many changed.
    pub fn set_outline(&mut self, indices: &[usize], on: bool) -> anyhow::Result<usize> {
        let selected: Vec<usize> = self
            .sel_indices()
            .iter()
            .filter_map(|&i| self.doc.shapes.get(i).map(|s| s.uid))
            .collect();
        let (mut show, mut gone, mut add) = (Vec::new(), Vec::new(), Vec::new());
        for &i in indices.iter().filter(|&&i| self.takes_outline(i)) {
            match (on, self.outline_index(i)) {
                (true, None) => add.push(i),
                (true, Some(o)) if self.doc.shapes[o].params.hidden() => show.push(o),
                (false, Some(o)) => gone.push(o),
                _ => {}
            }
        }
        let changed = show.len() + gone.len() + add.len();
        if changed == 0 && !on {
            return Ok(0);
        }
        // (Nothing to add: the document says why, for the status bar.)
        let add = if changed == 0 { indices.to_vec() } else { add };
        let width = zigzag::params::defaults::OUTLINE_SATIN_WIDTH;
        self.structural(|d| {
            for &o in &show {
                d.shapes[o].params.hide = None;
            }
            if !gone.is_empty() {
                d.delete_many(&gone)?;
            }
            if !add.is_empty() {
                d.add_outline(&add, zigzag::params::Kind::Run, width, None)?;
            }
            Ok(())
        })?;
        let back: Vec<usize> = self
            .doc
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, s)| selected.contains(&s.uid))
            .map(|(i, _)| i)
            .collect();
        self.set_selection(&back);
        if on {
            // (Its row is there to set it up in.)
            self.layout.outline_row_closed = false;
        }
        Ok(changed)
    }

    /// Object › Path › Remove Outline (and the struck-through outline in
    /// the outline's row of the task bar).
    pub fn remove_outline_selected(&mut self) {
        let idx = self.subjects();
        match self.set_outline(&idx, false) {
            Ok(0) => self.status = "No outline to remove.".into(),
            Ok(n) => {
                self.status = format!(
                    "Removed {}.",
                    if n == 1 {
                        "the outline".to_string()
                    } else {
                        format!("{n} outlines")
                    }
                );
            }
            Err(e) => self.status = format!("Couldn't remove the outline: {e:#}"),
        }
    }

    /// Object › Path › Add Outline.
    pub fn add_outline_selected(&mut self) {
        let idx = self.sel_indices();
        match self.set_outline(&idx, true) {
            Ok(n) => {
                self.status = format!(
                    "Added {}: a running stitch round the edge. Its stitch, thread and width are in the task bar's second row.",
                    if n == 1 {
                        "an outline".to_string()
                    } else {
                        format!("{n} outlines")
                    }
                );
            }
            Err(e) => self.status = format!("Couldn't add an outline: {e:#}"),
        }
    }

    /// Open Round Corners for the selection (or, in Direct Selection, the
    /// selected points of the object).
    pub fn open_corner_dialog(&mut self) {
        let indices = self.sel_indices();
        if indices.is_empty() {
            return;
        }
        let only = if self.tool == crate::app::Tool::Direct && indices.len() == 1 {
            self.path_edit.selected.clone()
        } else {
            Vec::new()
        };
        // The radius the corners have (from their handles, or from here
        // last time), to a tenth of a millimetre; 2 mm for sharp ones.
        let has = self.doc.corner_radius(&indices);
        let radius = has.map_or(2.0, |r| (r / 10.0 * 100.0).round() / 100.0);
        // Corners rounded already are shown as they are until the radius
        // (or the kind) is changed: opening the window and OK is no edit.
        // (How many there are, from a trial on a copy.)
        let (shown, cut) = match has {
            Some(_) => {
                let kind = zigzag::bezier::CornerKind::default();
                let n = self
                    .doc
                    .clone()
                    .round_corners(&indices, radius * 10.0, kind, &only)
                    .unwrap_or(0);
                (Some((radius, kind)), n)
            }
            None => (None, 0),
        };
        self.layout.corner_dialog = Some(CornerDialog {
            radius,
            kind: Default::default(),
            base: self.doc.clone(),
            indices,
            only,
            shown,
            cut,
        });
    }

    /// The Round Corners window, previewing on the canvas as you go.
    pub fn corner_window(&mut self, ctx: &egui::Context) {
        use zigzag::bezier::CornerKind;
        let Some(mut d) = self.layout.corner_dialog.take() else {
            return;
        };
        let open = true;
        let (mut ok, mut cancel) = (false, false);
        // Modal: the preview lives in the document, so nothing else may edit
        // it until OK or Cancel (the canvas, shortcuts, menus and agent calls
        // wait). No dimming: the preview is the point.
        use crate::dialog;
        let id = egui::Id::unique("round-corners");
        dialog::show(ctx, id, dialog::Place::Top, |ui| {
            dialog::heading(ui, "Round Corners");
            crate::theme::form(ui, "corner-form", |f| {
                f.row("Radius", |ui, l| {
                    ui.add(crate::units::drag_mm(&mut d.radius, 0.0..=50.0, 0.05))
                        .labelled_by(l);
                });
                f.row("Corners", |ui, _| {
                    crate::theme::segmented(
                        ui,
                        "corner-kind",
                        &mut d.kind,
                        &[
                            (CornerKind::Round, "Round"),
                            (CornerKind::Inverted, "Inverted"),
                            (CornerKind::Chamfer, "Chamfer"),
                        ],
                    );
                });
            });
            crate::theme::caption(
                ui,
                match (d.cut, d.only.is_empty()) {
                    (0, _) => "No corners to round here.".to_string(),
                    (n, true) => format!("{n} corners. Each rounds as far as its sides allow."),
                    (n, false) => {
                        format!("{n} selected corners. Each rounds as far as its sides allow.")
                    }
                },
            );
            dialog::buttons(ui, |ui| {
                ok = dialog::primary(ui, "OK", true).clicked()
                    || ui.input(|i| i.key_pressed(Key::Enter));
                cancel = dialog::secondary(ui, "Cancel").clicked()
                    || ui.input(|i| i.key_pressed(Key::Escape));
            });
        });
        // Preview: the corners cut from the document as it was.
        if d.shown != Some((d.radius, d.kind)) {
            let mut doc = d.base.clone();
            d.cut = doc
                .round_corners(&d.indices, d.radius * 10.0, d.kind, &d.only)
                .unwrap_or(0);
            self.doc = doc;
            self.dirty = true;
            d.shown = Some((d.radius, d.kind));
        }
        let uids: Vec<usize> = d
            .indices
            .iter()
            .filter_map(|&i| d.base.shapes.get(i))
            .map(|s| s.uid)
            .collect();
        if ok {
            let after = std::mem::replace(&mut self.doc, d.base.clone());
            // (Nothing changed, the radius the corners had: no undo step.)
            let changed = d.cut > 0 && after.to_svg().ok() != d.base.to_svg().ok();
            if changed {
                let _ = self.structural(|doc| {
                    *doc = after;
                    Ok(())
                });
                self.status = if d.radius > 0.0 {
                    format!("Rounded {} corners.", d.cut)
                } else {
                    format!("Made {} corners sharp.", d.cut)
                };
            }
            self.path_edit.selected.clear();
            self.restore_selection(&uids);
            self.dirty = true;
        } else if cancel || !open {
            self.doc = d.base;
            self.restore_selection(&uids);
            self.dirty = true;
        } else {
            self.layout.corner_dialog = Some(d);
        }
    }

    /// The Offset Path window.
    pub fn offset_window(&mut self, ctx: &egui::Context) {
        let Some(mut mm) = self.layout.offset_dialog else {
            return;
        };
        let mut open = true;
        let (mut ok, mut cancel) = (false, false);
        egui::Window::new(crate::locale::tr("Offset Path").into_owned())
            .title_frame(crate::theme::title_frame(ctx))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 90.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(crate::locale::tr("Offset").into_owned());
                    let r = ui.add(
                        crate::units::drag_mm(&mut mm, -20.0..=20.0, 0.1),
                    );
                    r.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::SpinButton, true, "Offset distance")
                    });
                });
                crate::theme::caption(
                    ui,
                    "A new shape around each selected object (inside, if negative), sewn just before it.",
                );
                ui.add_space(crate::theme::space::S);
                // A button row (right-aligned), only as tall as its buttons.
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 24.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                    let accent = crate::theme::pal_ui(ui).accent;
                    ok = ui
                        .add(egui::Button::new(egui::RichText::new(crate::locale::tr("OK").into_owned()).color(egui::Color32::WHITE)).fill(accent))
                        .clicked()
                        || ui.input(|i| i.key_pressed(Key::Enter));
                    cancel = ui.button(crate::locale::tr("Cancel").into_owned()).clicked() || ui.input(|i| i.key_pressed(Key::Escape));
                });
            });
        self.layout.offset_dialog = Some(mm);
        if ok {
            self.layout.offset_dialog = None;
            if mm.abs() >= 0.05 {
                self.offset_selected(mm);
            }
        } else if cancel || !open {
            self.layout.offset_dialog = None;
        }
    }

    /// Repeat the last transform on the selection (Illustrator's Transform
    /// Again, ⌘D): after Option-dragging a copy, each ⌘D makes another one
    /// the same distance on. With nothing to repeat it duplicates.
    pub fn transform_again(&mut self) {
        if self.sel_indices().is_empty() {
            return;
        }
        let Some(last) = self.layout.last.clone() else {
            self.duplicate_selected();
            return;
        };
        // Follow the selection: the same transform, relative to where it is
        // now. (Not a turn about the Rotate tool's point: that goes round
        // the same point again, each copy a step further on.)
        let m = if last.fixed {
            last.m
        } else {
            let d = self.selection_bounds().center() - last.from.center();
            affine_mul(
                translation(d),
                affine_mul(last.m, translation(P::default() - d)),
            )
        };
        let moves_only = (m[0] - 1.0).abs() < 1e-9
            && (m[3] - 1.0).abs() < 1e-9
            && m[1].abs() < 1e-9
            && m[2].abs() < 1e-9;
        let done = match (last.copy, moves_only) {
            (true, true) => self.copy_selection_by(P::new(m[4], m[5]), "Copied"),
            (true, false) => self.copy_selection_with(m, "Copied"),
            (false, _) => self.transform_selected(m, "Transformed again:"),
        };
        if done && last.fixed {
            self.keep_last_fixed();
        }
    }

    pub fn copy_selected(&mut self) {
        let idx = self.sel_indices();
        if idx.is_empty() {
            return;
        }
        let mut doc = self.doc.clone();
        match doc.copy(&idx) {
            Ok(frags) => {
                self.status = format!("Copied {}.", self.selection_label(idx.len()));
                self.layout.system_clipboard = Some(doc.fragments_svg(&frags));
                self.layout.clipboard = frags;
                self.layout.pastes = 0;
            }
            Err(e) => self.status = format!("Couldn't copy: {e:#}"),
        }
    }

    /// Put a pending copy on the system clipboard.
    pub fn flush_system_clipboard(&mut self, ctx: &egui::Context) {
        if let Some(svg) = self.layout.system_clipboard.take() {
            ctx.copy_text(svg);
        }
    }

    pub fn paste(&mut self) {
        if self.layout.clipboard.is_empty() {
            return;
        }
        let frags = self.layout.clipboard.clone();
        self.layout.pastes += 1;
        let off = DUPLICATE_OFFSET * self.layout.pastes as f64;
        let mut new = Vec::new();
        match self.structural(|d| {
            new = d.paste(&frags, P::new(off, off))?;
            Ok(())
        }) {
            Ok(()) => {
                self.status = format!("Pasted {} object(s).", new.len());
                self.set_selection(&new);
            }
            Err(e) => self.status = format!("Couldn't paste: {e:#}"),
        }
    }

    pub fn delete_selection(&mut self) {
        let idx = self.sel_indices();
        if idx.is_empty() {
            return;
        }
        // (A shape's outline goes with it: named for the shapes alone.)
        let label = self.selection_label(self.subjects().len());
        let idx = self.doc.with_outlines(&idx);
        match self.structural(|d| d.delete_many(&idx)) {
            Ok(()) => self.status = format!("Deleted {label}."),
            Err(e) => self.status = format!("Couldn't delete: {e:#}"),
        }
        self.set_selection(&[]);
    }

    /// Keyboard layout shortcuts. Call before panels draw.
    pub fn layout_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let (copy, paste, nudge) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            let step = if i.modifiers.shift { 50.0 } else { 5.0 };
            let mut d = P::default();
            for (k, v) in [
                (Key::ArrowLeft, P::new(-step, 0.0)),
                (Key::ArrowRight, P::new(step, 0.0)),
                (Key::ArrowUp, P::new(0.0, -step)),
                (Key::ArrowDown, P::new(0.0, step)),
            ] {
                if i.key_pressed(k) && !cmd {
                    d = d + v;
                }
            }
            (
                cmd && i.key_pressed(Key::C)
                    || i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                cmd && i.key_pressed(Key::V)
                    || i.events
                        .iter()
                        .any(|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_))),
                d,
            )
        });
        if copy {
            self.copy_selected();
        }
        if paste {
            self.paste();
        }
        if nudge.len() > 0.0 {
            self.transform_selected(translation(nudge), "Nudged");
        }
    }

    // ------------------------------------------------------------ canvas

    /// Screen rect of the selection box (with a little margin).
    pub fn selection_screen_rect(&self, rect: Rect) -> Option<Rect> {
        let b = self.selection_bounds();
        if b.is_empty() {
            return None;
        }
        let a = self.view.to_screen(rect, b.min);
        let c = self.view.to_screen(rect, b.max);
        Some(Rect::from_two_pos(a, c).expand(4.0))
    }

    fn handle_positions(r: Rect) -> Vec<(Handle, Pos2)> {
        let mut v = Vec::new();
        for sx in [-1i8, 0, 1] {
            for sy in [-1i8, 0, 1] {
                if sx == 0 && sy == 0 {
                    continue;
                }
                let x = match sx {
                    -1 => r.left(),
                    0 => r.center().x,
                    _ => r.right(),
                };
                let y = match sy {
                    -1 => r.top(),
                    0 => r.center().y,
                    _ => r.bottom(),
                };
                v.push((Handle::Scale(sx, sy), Pos2::new(x, y)));
            }
        }
        v
    }

    /// The handle under `pos`: a scale handle, or (as in Illustrator) the
    /// rotate zone just outside a corner of the selection box.
    pub fn handle_at(&self, rect: Rect, pos: Pos2) -> Option<Handle> {
        let r = self.selection_screen_rect(rect)?;
        if r.width() < 6.0 && r.height() < 6.0 {
            return None;
        }
        if let Some(h) = Self::handle_positions(r)
            .into_iter()
            .find(|(_, p)| p.distance(pos) <= 7.0)
            .map(|(h, _)| h)
        {
            return Some(h);
        }
        let near_corner = [
            r.left_top(),
            r.right_top(),
            r.left_bottom(),
            r.right_bottom(),
        ]
        .iter()
        .any(|c| c.distance(pos) <= 22.0);
        (near_corner && !r.contains(pos)).then_some(Handle::Rotate)
    }

    pub fn draw_selection_box(&self, painter: &egui::Painter, rect: Rect) {
        let Some(r) = self.selection_screen_rect(rect) else {
            return;
        };
        let accent = Color32::from_rgb(40, 140, 255);
        painter.rect_stroke(
            r,
            0.0,
            Stroke::new(1.0, accent.gamma_multiply(0.7)),
            egui::StrokeKind::Middle,
        );
        for (_, p) in Self::handle_positions(r) {
            let sq = Rect::from_center_size(p, Vec2::splat(8.0));
            painter.rect_filled(sq, 1.0, Color32::WHITE);
            painter.rect_stroke(sq, 1.0, Stroke::new(1.2, accent), egui::StrokeKind::Middle);
        }
    }

    /// Smart guides for the gesture in progress.
    pub fn draw_guides(&self, painter: &egui::Painter, rect: Rect) {
        let Some(d) = &self.drag else { return };
        let magenta = Color32::from_rgb(236, 0, 140);
        for (a, b) in &d.guides {
            let (a, b) = (self.view.to_screen(rect, *a), self.view.to_screen(rect, *b));
            painter.line_segment([a, b], Stroke::new(1.0, magenta));
            for q in [a, b] {
                painter.line_segment(
                    [q - Vec2::new(3.0, 3.0), q + Vec2::new(3.0, 3.0)],
                    Stroke::new(1.0, magenta),
                );
                painter.line_segment(
                    [q + Vec2::new(-3.0, 3.0), q + Vec2::new(3.0, -3.0)],
                    Stroke::new(1.0, magenta),
                );
            }
        }
    }

    pub fn handle_cursor(h: Handle) -> egui::CursorIcon {
        match h {
            Handle::Rotate => egui::CursorIcon::Alias,
            Handle::Scale(0, _) => egui::CursorIcon::ResizeVertical,
            Handle::Scale(_, 0) => egui::CursorIcon::ResizeHorizontal,
            Handle::Scale(x, y) if x == y => egui::CursorIcon::ResizeNwSe,
            Handle::Scale(..) => egui::CursorIcon::ResizeNeSw,
        }
    }

    /// Start a move/scale/rotate gesture at design point `p`.
    pub fn begin_drag(&mut self, handle: Option<Handle>, p: P) {
        let indices = self.sel_indices();
        if indices.is_empty() {
            return;
        }
        let b = self.selection_bounds();
        let mode = match handle {
            Some(Handle::Rotate) => DragMode::Rotate { center: b.center() },
            Some(Handle::Scale(x, y)) => DragMode::Scale {
                handle: (x, y),
                bounds: b,
            },
            None => DragMode::Move,
        };
        // Smart guide targets: every other object, and the hoop (its edges
        // and center lines).
        let (hw, hh) = self.hoop_dims();
        let mut targets = vec![Bounds {
            min: P::new(-hw * 5.0, -hh * 5.0),
            max: P::new(hw * 5.0, hh * 5.0),
        }];
        targets.extend(
            (0..self.doc.shapes.len())
                .filter(|i| !indices.contains(i))
                .map(|i| self.art_bounds(&[i]))
                .filter(|t| !t.is_empty()),
        );
        let mut carried = indices.clone();
        for &i in &indices {
            let id = &self.doc.shapes[i].id;
            if id.is_empty() {
                continue;
            }
            for (j, s) in self.doc.shapes.iter().enumerate() {
                if s.id == *id && !carried.contains(&j) {
                    carried.push(j);
                }
            }
        }
        self.drag = Some(Drag {
            mode,
            start: p,
            base: self.doc.clone(),
            indices,
            carried,
            split: false,
            m: IDENTITY,
            bounds: b,
            targets,
            guides: Vec::new(),
            copy: false,
            tool: false,
        });
    }

    /// Start the Rotate tool's gesture at design point `p`: a turn about
    /// `center` (the selection's center, or a point placed by hand).
    pub fn begin_rotate(&mut self, center: P, p: P) {
        self.begin_drag(Some(Handle::Rotate), p);
        if let Some(d) = &mut self.drag {
            d.mode = DragMode::Rotate { center };
            d.tool = true;
        }
    }

    /// Update the live preview for pointer at `p`.
    pub fn update_drag(&mut self, p: P, mods: DragMods) {
        let lock = self.layout.lock_aspect;
        let Some(drag) = &mut self.drag else { return };
        let mut guides = Vec::new();
        let b0 = drag.bounds;
        let m = match &drag.mode {
            DragMode::Move => {
                let mut d = p - drag.start;
                // Shift: the nearest 45° direction.
                let (mut free_x, mut free_y) = (true, true);
                if mods.shift && d.len() > 0.0 {
                    let a = (d.y.atan2(d.x) / std::f64::consts::FRAC_PI_4).round()
                        * std::f64::consts::FRAC_PI_4;
                    let u = P::new(a.cos(), a.sin());
                    d = u * d.dot(u);
                    if u.x.abs() < 1e-9 {
                        d.x = 0.0;
                        free_x = false;
                    } else if u.y.abs() < 1e-9 {
                        d.y = 0.0;
                        free_y = false;
                    } else {
                        (free_x, free_y) = (false, false);
                    }
                }
                if mods.snap {
                    let c = b0.center();
                    if free_x
                        && let Some((dx, _, _)) = snap_axis(
                            [b0.min.x + d.x, c.x + d.x, b0.max.x + d.x],
                            &drag.targets,
                            true,
                            mods.tol,
                        )
                    {
                        d.x += dx;
                    }
                    if free_y
                        && let Some((dy, _, _)) = snap_axis(
                            [b0.min.y + d.y, c.y + d.y, b0.max.y + d.y],
                            &drag.targets,
                            false,
                            mods.tol,
                        )
                    {
                        d.y += dy;
                    }
                }
                translation(d)
            }
            DragMode::Scale {
                handle: (hx, hy),
                bounds: b,
            } => {
                let side = |h: i8, lo: f64, hi: f64, far: bool| match (h, far) {
                    (-1, false) | (1, true) => hi,
                    (1, false) | (-1, true) => lo,
                    _ => (lo + hi) / 2.0,
                };
                let c = b.center();
                // Option: from the center. Otherwise the opposite side stays put.
                let anchor = if mods.alt {
                    c
                } else {
                    P::new(
                        side(*hx, b.min.x, b.max.x, false),
                        side(*hy, b.min.y, b.max.y, false),
                    )
                };
                let grab = P::new(
                    side(*hx, b.min.x, b.max.x, true),
                    side(*hy, b.min.y, b.max.y, true),
                );
                let mut q = p;
                if mods.snap {
                    if *hx != 0
                        && let Some((dx, _, _)) = snap_axis([q.x; 3], &drag.targets, true, mods.tol)
                    {
                        q.x += dx;
                    }
                    if *hy != 0
                        && let Some((dy, _, _)) =
                            snap_axis([q.y; 3], &drag.targets, false, mods.tol)
                    {
                        q.y += dy;
                    }
                }
                // Dragging past the far side flips, as in Illustrator.
                let keep = |r: f64| {
                    if r.abs() < 0.02 {
                        0.02 * if r < 0.0 { -1.0 } else { 1.0 }
                    } else {
                        r
                    }
                };
                let ratio = |a: f64, g: f64, v: f64| {
                    if (g - a).abs() > 1e-6 {
                        keep((v - a) / (g - a))
                    } else {
                        1.0
                    }
                };
                let mut sx = if *hx == 0 {
                    1.0
                } else {
                    ratio(anchor.x, grab.x, q.x)
                };
                let mut sy = if *hy == 0 {
                    1.0
                } else {
                    ratio(anchor.y, grab.y, q.y)
                };
                if mods.shift || lock {
                    // Keep proportions.
                    if *hx != 0 && *hy != 0 {
                        let g = grab - anchor;
                        let s = keep((q - anchor).dot(g) / g.dot(g));
                        (sx, sy) = (s, s);
                    } else if *hx != 0 {
                        sy = sx.abs();
                    } else {
                        sx = sy.abs();
                    }
                }
                scale_about(anchor, sx, sy)
            }
            DragMode::Rotate { center } => {
                let a0 = (drag.start - *center).y.atan2((drag.start - *center).x);
                let a1 = (p - *center).y.atan2((p - *center).x);
                let mut deg = (a1 - a0).to_degrees();
                deg = if mods.shift {
                    (deg / 45.0).round() * 45.0
                } else {
                    deg.round()
                };
                rotate_about(*center, deg)
            }
        };
        // Guides: every line the moved selection now sits on.
        if mods.snap && !matches!(drag.mode, DragMode::Rotate { .. }) {
            let nb = moved(&b0, m);
            let nc = nb.center();
            for t in &drag.targets {
                let tc = t.center();
                for (lines, mine) in [([t.min.x, tc.x, t.max.x], [nb.min.x, nc.x, nb.max.x])] {
                    for l in lines {
                        if mine.iter().any(|v| (v - l).abs() < 0.05) {
                            guides.push(guide(l, true, &nb, t));
                        }
                    }
                }
                for l in [t.min.y, tc.y, t.max.y] {
                    if [nb.min.y, nc.y, nb.max.y]
                        .iter()
                        .any(|v| (v - l).abs() < 0.05)
                    {
                        guides.push(guide(l, false, &nb, t));
                    }
                }
            }
        }
        drag.m = m;
        drag.guides = guides;
        drag.copy = mods.alt && (matches!(drag.mode, DragMode::Move) || drag.tool);
        // The outlines follow the pointer (only the moved shapes' points
        // are rewritten, from the document as it was when the gesture
        // began); the stitches are drawn through the transform (see
        // `DrawOptions::moving`) and planned once, when the gesture ends.
        self.doc
            .preview_transform_from(&drag.base, &drag.indices, m);
        // The stitches of what's carried are drawn through the transform a
        // block at a time: any that share a block with stitches staying
        // put (one thread, sewn one after another) get blocks of their own
        // on show, or they'd stay where they were until the drop.
        if !drag.split && m != IDENTITY {
            drag.split = true;
            if self.design.per_shape.len() == self.doc.shapes.len() {
                let removed = !self.plan_cut && !self.planner.pending && !self.dirty
                    && self.design.hide_crossing_travel(&drag.carried);
                let split = self.design.split_shapes(&drag.carried);
                if removed || split {
                    self.replans += 1;
                    self.plan_cut = true;
                }
            }
        }
    }

    /// The blocks of the plan on show that the gesture under way carries
    /// (a flag for each), and its transform so far: their stitches are
    /// drawn through it.
    pub(crate) fn moving_blocks(&self) -> Option<(Vec<bool>, Affine)> {
        let d = self.drag.as_ref()?;
        let on = self
            .design
            .block_shapes
            .iter()
            .map(|v| !v.is_empty() && v.iter().all(|i| d.carried.contains(i)))
            .collect();
        Some((on, d.m))
    }

    /// Finish the gesture: one undo step with the transform written to the SVG.
    pub fn end_drag(&mut self) {
        let Some(drag) = self.drag.take() else { return };
        // (A plan split for show is planned again, whatever comes of this.)
        if drag.split {
            self.dirty = true;
        }
        let tiny = (drag.m[4].abs() + drag.m[5].abs()) < 0.5
            && (drag.m[0] - 1.0).abs() < 1e-3
            && (drag.m[3] - 1.0).abs() < 1e-3
            && drag.m[1].abs() < 1e-3
            && drag.m[2].abs() < 1e-3;
        if drag.copy && drag.tool {
            // The Rotate tool with Option held: the original stays, a
            // turned copy lands.
            self.doc = drag.base;
            if !tiny {
                if self.copy_selection_with(drag.m, "Copied") {
                    self.keep_last_fixed();
                }
                self.plan_after_gesture();
            }
            return;
        }
        if drag.copy {
            // Option-drag: the original stays, a copy lands where you let go.
            self.doc = drag.base;
            if drag.m[4].abs() + drag.m[5].abs() >= 0.5 {
                self.copy_selection_by(P::new(drag.m[4], drag.m[5]), "Copied");
                self.plan_after_gesture();
            }
            return;
        }
        self.doc = drag.base;
        if tiny {
            return;
        }
        let what = match drag.mode {
            DragMode::Move => "Moved",
            DragMode::Scale { .. } => "Resized",
            DragMode::Rotate { .. } => "Rotated",
        };
        if self.transform_selected(drag.m, what) {
            if drag.tool {
                self.keep_last_fixed();
            }
            if self.planner.slow {
                // A big design's new plan comes from the worker a moment
                // later: until then the stitches as planned follow the
                // objects, rather than jumping back to where they were.
                self.shift_planned(&drag.carried, drag.m);
            } else {
                self.plan_after_gesture();
            }
        }
    }

    /// The stitches for the document as a gesture left it, planned before
    /// the frame it ended in is drawn. While the gesture lasted the
    /// stitches were drawn through its transform; left to the next frame's
    /// plan, the one frame between would draw them back where they
    /// started (a flicker each time something is let go of). Only where
    /// planning is quick: a big design's plan is the worker's to make.
    pub(crate) fn plan_after_gesture(&mut self) {
        if self.dirty && !self.planner.slow {
            self.replan();
        }
    }

    pub fn drag_label(&self) -> Option<String> {
        let d = self.drag.as_ref()?;
        Some(match &d.mode {
            DragMode::Move => {
                let u = crate::units::current();
                let sign = |v: f64| {
                    let n = u.number(u.amount(v));
                    if n.starts_with('-') {
                        n
                    } else {
                        format!("+{n}")
                    }
                };
                format!("{}, {} {}", sign(d.m[4]), sign(d.m[5]), u.suffix())
            }
            DragMode::Scale { bounds, .. } => crate::units::fmt_size(
                bounds.width() * d.m[0].abs(),
                bounds.height() * d.m[3].abs(),
            ),
            DragMode::Rotate { .. } => format!(
                "{:.0}°{}",
                d.m[1].atan2(d.m[0]).to_degrees(),
                if d.copy { " copy" } else { "" }
            ),
        })
    }

    // ------------------------------------------------------------ panel

    /// Position, size, rotation and mirror for the selection (Transform panel).
    pub fn layout_panel(&mut self, ui: &mut egui::Ui) {
        use crate::icons::Icon;
        use crate::theme::{PANEL_ICON, icon_button, panel_form};
        let b = self.selection_bounds();
        if b.is_empty() {
            return;
        }
        let refp = self.layout.reference;
        let rp = reference_point(&b, refp);
        let now = [
            rp.x / 10.0,
            rp.y / 10.0,
            b.width() / 10.0,
            b.height() / 10.0,
        ];
        let mut f = self.layout.fields.unwrap_or(now);
        let mut commit: Option<[f64; 4]> = None;
        let mut interacting = false;
        let lock = self.layout.lock_aspect;
        let mut toggle_lock = false;
        let field = |ui: &mut egui::Ui, label: &str, v: &mut f64, min: f64| {
            // (All four as wide, so W and H line up under X and Y.)
            let size = Vec2::new(FIELD_W, ui.spacing().interact_size.y);
            let r = ui.add(
                crate::units::drag_mm(v, min..=500.0, 0.1)
                    .prefix(format!("{label}  "))
                    .min_size(size),
            );
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, label));
            (
                r.changed(),
                r.dragged() || r.has_focus(),
                r.drag_stopped() || r.lost_focus(),
            )
        };
        let c = b.center();
        let mut new_ref: Option<(i8, i8)> = None;
        let mut path_op: Option<zigzag::document::Pathfinder> = None;
        let mut rotate: Option<f64> = None;
        let mut flip: Option<(f64, f64)> = None;
        let mut center = false;
        panel_form(ui, "transform-form", |fm| {
            // The fields first, in line with the labels; after them the
            // reference point, over the proportions lock.
            let (x, y) = fm.row("Position", |ui, _| {
                let xy = (
                    field(ui, "X", &mut f[0], -500.0),
                    field(ui, "Y", &mut f[1], -500.0),
                );
                if let Some(r) = reference_locator(ui, refp) {
                    new_ref = Some(r);
                }
                xy
            });
            let (old_w, old_h) = (f[2], f[3]);
            let (w, h) = fm.row("Size", |ui, _| {
                let w = field(ui, "W", &mut f[2], 0.5);
                let h = field(ui, "H", &mut f[3], 0.5);
                if icon_button(
                    ui,
                    Icon::Link,
                    if lock {
                        "Proportions locked"
                    } else {
                        "Keep proportions"
                    },
                    lock,
                    PANEL_ICON,
                )
                .clicked()
                {
                    toggle_lock = true;
                }
                (w, h)
            });
            if lock {
                if w.0 && old_w > 0.0 {
                    f[3] = old_h * f[2] / old_w;
                } else if h.0 && old_h > 0.0 {
                    f[2] = old_w * f[3] / old_h;
                }
            }
            for (changed, active, done) in [x, y, w, h] {
                interacting |= active;
                if done || (changed && !active) {
                    commit = Some(f);
                }
            }
            fm.row("Rotate", |ui, _| {
                let r = ui.add(
                    egui::DragValue::new(&mut self.layout.rotate_by)
                        .speed(1.0)
                        .range(-180.0..=180.0)
                        .suffix("°"),
                );
                r.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::SpinButton, true, "Rotation angle")
                });
                if (r.lost_focus() || ui.add(egui::Button::new(crate::locale::tr("Apply").into_owned()).small()).clicked())
                    && self.layout.rotate_by != 0.0
                {
                    rotate = Some(self.layout.rotate_by);
                }
                if icon_button(ui, Icon::RotateLeft, "Rotate Left 90°", false, PANEL_ICON).clicked()
                {
                    rotate = Some(-90.0);
                }
                if icon_button(ui, Icon::RotateRight, "Rotate Right 90°", false, PANEL_ICON)
                    .clicked()
                {
                    rotate = Some(90.0);
                }
            });
            fm.row("Flip", |ui, _| {
                if icon_button(ui, Icon::FlipH, "Flip Horizontal", false, PANEL_ICON).clicked() {
                    flip = Some((-1.0, 1.0));
                }
                if icon_button(ui, Icon::FlipV, "Flip Vertical", false, PANEL_ICON).clicked() {
                    flip = Some((1.0, -1.0));
                }
                ui.add_space(8.0);
                if icon_button(ui, Icon::Target, "Center in Hoop", false, PANEL_ICON).clicked() {
                    center = true;
                }
                if icon_button(ui, Icon::ZoomFit, "Fit to Hoop", false, PANEL_ICON).clicked() {
                    self.fit_to_hoop(false);
                }
                if icon_button(ui, Icon::Duplicate, "Duplicate", false, PANEL_ICON).clicked() {
                    self.duplicate_selected();
                }
            });
            if self.subjects().len() >= 2 {
                use zigzag::document::Pathfinder;
                for (row, ops) in [
                    ("Shape Modes", &Pathfinder::SHAPE_MODES[..]),
                    ("Pathfinders", &Pathfinder::PATHFINDERS[..]),
                ] {
                    fm.row(row, |ui, _| {
                        for &op in ops {
                            if icon_button(ui, pathfinder_icon(op), op.label(), false, PANEL_ICON)
                                .on_hover_text(op.help())
                                .clicked()
                            {
                                path_op = Some(op);
                            }
                        }
                    });
                }
            }
        });
        if let Some(op) = path_op {
            self.pathfinder_selected(op);
            return;
        }
        if toggle_lock {
            self.layout.lock_aspect = !self.layout.lock_aspect;
        }
        if let Some(r) = new_ref {
            self.layout.reference = r;
            self.layout.fields = None;
            return;
        }
        self.layout.fields = if interacting { Some(f) } else { None };
        if let Some(t) = commit {
            let m = panel_transform(
                &b,
                refp,
                P::new(t[0] * 10.0, t[1] * 10.0),
                t[2] * 10.0,
                t[3] * 10.0,
            );
            let resized = (m[0] - 1.0).abs() > 1e-4 || (m[3] - 1.0).abs() > 1e-4;
            if resized || (t[0] - now[0]).abs() > 1e-3 || (t[1] - now[1]).abs() > 1e-3 {
                self.transform_selected(m, if resized { "Resized" } else { "Moved" });
            }
            self.layout.fields = None;
        }
        if let Some(deg) = rotate {
            self.transform_selected(rotate_about(c, deg), "Rotated");
        }
        if let Some((sx, sy)) = flip {
            self.transform_selected(scale_about(c, sx, sy), "Flipped");
        }
        if center {
            self.transform_selected(translation(P::default() - c), "Centered");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use std::path::PathBuf;

    fn studio() -> Harness<'static, Studio> {
        let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/badge.svg"));
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 1000.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(Some(path), None),
            );
        h.run_steps(4);
        h
    }

    fn index_of(h: &Harness<'_, Studio>, name: &str) -> usize {
        h.state().names.iter().position(|n| n == name).unwrap()
    }

    fn drag(h: &mut Harness<'_, Studio>, from: Pos2, to: Pos2) {
        h.hover_at(from);
        h.run_steps(1);
        h.drag_at(from);
        h.run_steps(1);
        for k in 1..=4 {
            h.hover_at(from + (to - from) * (k as f32 / 4.0));
            h.run_steps(1);
        }
        h.drop_at(to);
        h.run_steps(3);
    }

    /// The stitches of a dropped object, while a big design's new plan is
    /// still being made on the worker: where the object is, not where it was.
    #[test]
    fn dropped_stitches_follow_the_object_while_the_worker_plans() {
        let mut h = studio();
        // (A startup plan slow enough for the worker, on a busy machine,
        // would answer in the middle of this and reset `slow`: let it.)
        for _ in 0..400 {
            if !h.state().planner.pending {
                break;
            }
            h.run_steps(1);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let sun = index_of(&h, "sun");
        let c = shape_bounds(&h.state().doc.shapes[sun]).center();
        let rect = h.state().canvas_rect;
        let at = h.state().view.to_screen(rect, c);
        let scale = h.state().view.scale;
        // The sun's stitches before.
        let block_of = |h: &Harness<'_, Studio>, i: usize| {
            h.state()
                .design
                .block_shapes
                .iter()
                .position(|v| v == &[i])
                .expect("the sun has a block of its own")
        };
        // (Its center: a fresh plan may well start at another stitch.)
        let first_pt = |h: &Harness<'_, Studio>, i: usize| {
            let mut b = Bounds::empty();
            for r in &h.state().design.blocks[block_of(h, i)].runs {
                r.pts.iter().for_each(|&p| b.add(p));
            }
            b.center()
        };
        let p0 = first_pt(&h, sun);
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        h.hover_at(at + Vec2::new(10.0 * scale, 0.0));
        h.run_steps(1);
        // A big design: the drop's plan goes to the worker.
        h.state_mut().planner.slow = true;
        let planned = h.state().replans;
        h.drop_at(at + Vec2::new(10.0 * scale, 0.0));
        // From the drop on, frame after frame, the stitches are where
        // the object is: the old plan's, moved along, while the worker
        // plans; the new plan's once it answers.
        let mut answered = false;
        for _ in 0..400 {
            h.run_steps(1);
            let sun = index_of(&h, "sun");
            let p1 = first_pt(&h, sun);
            assert!(
                (p1.x - p0.x - 100.0).abs() < 2.0 && (p1.y - p0.y).abs() < 2.0,
                "stitches 10 mm right with the object (worker pending: {}): {p0:?} → {p1:?}",
                h.state().planner.pending
            );
            // Planned again (on the worker, or here if it turned out quick).
            let st = h.state();
            if st.replans > planned && !st.dirty && !st.planner.pending {
                answered = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(answered, "the worker answered");
    }

    #[test]
    fn dragging_an_object_moves_it_as_one_undo_step() {
        let mut h = studio();
        let sun = index_of(&h, "sun");
        let c = shape_bounds(&h.state().doc.shapes[sun]).center();
        let rect = h.state().canvas_rect;
        let at = h.state().view.to_screen(rect, c);
        let scale = h.state().view.scale;
        drag(&mut h, at, at + Vec2::new(10.0 * scale, 0.0));
        let sun = index_of(&h, "sun");
        let c2 = shape_bounds(&h.state().doc.shapes[sun]).center();
        assert!(
            (c2.x - c.x - 100.0).abs() < 2.0,
            "moved 10 mm right: {} → {}",
            c.x,
            c2.x
        );
        assert!((c2.y - c.y).abs() < 2.0);
        assert_eq!(h.state().undo.len(), 1);
        assert!(
            h.state()
                .doc
                .to_svg()
                .unwrap()
                .contains("transform=\"matrix(")
        );
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        h.run_steps(3);
        let c3 = shape_bounds(&h.state().doc.shapes[index_of(&h, "sun")]).center();
        assert!((c3.x - c.x).abs() < 0.5);
    }

    use super::{DragMods, panel_transform, reference_point};

    fn mods(shift: bool, alt: bool, snap: bool) -> DragMods {
        DragMods {
            shift,
            alt,
            snap,
            tol: 10.0,
        }
    }

    /// A whole gesture through the same calls the canvas makes.
    fn gesture(h: &mut Harness<'_, Studio>, handle: Option<Handle>, from: P, to: P, m: DragMods) {
        h.state_mut().begin_drag(handle, from);
        h.state_mut().update_drag(to, m);
        h.state_mut().end_drag();
        h.run_steps(2);
    }

    fn select(h: &mut Harness<'_, Studio>, name: &str) -> Bounds {
        let i = index_of(h, name);
        h.state_mut().set_selection(&[i]);
        h.run_steps(1);
        h.state().selection_bounds()
    }

    /// Where the planned stitches are: their bounds.
    fn stitched(h: &Harness<'_, Studio>) -> Bounds {
        let mut b = Bounds::empty();
        for blk in &h.state().design.blocks {
            for r in &blk.runs {
                r.pts.iter().for_each(|&p| b.add(p));
            }
        }
        b
    }

    #[test]
    fn the_stitches_are_where_the_object_is_the_moment_its_let_go() {
        // The frame a drag ends in is drawn straight after `end_drag`,
        // with no gesture left to draw the stitches through: the plan
        // must already be the moved object's, not the one from before
        // (which showed for a frame, back where the object started).
        for alt in [false, true] {
            let mut h = studio();
            let all: Vec<usize> = (0..h.state().doc.shapes.len()).collect();
            h.state_mut().set_selection(&all);
            h.run_steps(2);
            let was = stitched(&h);
            let from = h.state().selection_bounds().center();
            h.state_mut().begin_drag(None, from);
            h.state_mut()
                .update_drag(from + P::new(150.0, 0.0), mods(false, alt, false));
            h.state_mut().end_drag();
            // (No frame has run since.)
            assert!(!h.state().dirty, "planned already (alt: {alt})");
            let now = stitched(&h);
            assert!(
                (now.max.x - was.max.x - 150.0).abs() < 1.0,
                "the stitches moved 15 mm with it: {} → {} (alt: {alt})",
                was.max.x,
                now.max.x
            );
            if alt {
                // (A copy: the original's are still where they were.)
                assert!((now.min.x - was.min.x).abs() < 1.0);
            } else {
                assert!((now.min.x - was.min.x - 150.0).abs() < 1.0);
            }
            assert_eq!(h.state().design.per_shape.len(), h.state().doc.shapes.len());
        }
    }

    #[test]
    fn corner_handle_scales_freely_and_shift_keeps_proportions() {
        let mut h = studio();
        let b = select(&mut h, "sun");
        let grab = b.max;
        gesture(
            &mut h,
            Some(Handle::Scale(1, 1)),
            grab,
            grab + P::new(b.width() * 0.5, 0.0),
            mods(false, false, false),
        );
        let b2 = h.state().selection_bounds();
        assert_eq!(
            h.state().undo.len(),
            1,
            "one step, even though the fill angle shears"
        );
        assert!((b2.width() / b.width() - 1.5).abs() < 0.02, "wider");
        assert!((b2.height() / b.height() - 1.0).abs() < 0.02, "same height");
        assert!(
            (b2.min.x - b.min.x).abs() < 0.5,
            "opposite corner stays put"
        );

        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        h.run_steps(2);
        gesture(
            &mut h,
            Some(Handle::Scale(1, 1)),
            grab,
            grab + P::new(b.width() * 0.5, 0.0),
            mods(true, false, false),
        );
        let b3 = h.state().selection_bounds();
        let (kx, ky) = (b3.width() / b.width(), b3.height() / b.height());
        assert!(
            kx > 1.1 && (kx - ky).abs() < 0.02,
            "Shift: proportional {kx} {ky}"
        );
    }

    #[test]
    fn option_scales_from_the_center() {
        let mut h = studio();
        let b = select(&mut h, "sun");
        gesture(
            &mut h,
            Some(Handle::Scale(1, 0)),
            P::new(b.max.x, b.center().y),
            P::new(b.max.x + b.width() * 0.5, b.center().y),
            mods(false, true, false),
        );
        let b2 = h.state().selection_bounds();
        assert!(
            (b2.center().x - b.center().x).abs() < 0.5,
            "center stays put"
        );
        assert!(
            (b2.width() / b.width() - 2.0).abs() < 0.02,
            "both sides moved"
        );
    }

    #[test]
    fn option_drag_leaves_a_copy_and_transform_again_repeats_it() {
        let mut h = studio();
        let n = h.state().doc.shapes.len();
        let b = select(&mut h, "sun");
        let c = b.center();
        gesture(
            &mut h,
            None,
            c,
            c + P::new(120.0, 0.0),
            mods(false, true, false),
        );
        assert_eq!(h.state().doc.shapes.len(), n + 1, "a copy");
        let orig = index_of(&h, "sun");
        let ob = shape_bounds(&h.state().doc.shapes[orig]);
        assert!(
            (ob.center().x - c.x).abs() < 0.5,
            "the original didn't move"
        );
        let copy = h.state().sel_index().unwrap();
        assert_ne!(copy, orig);
        let cb = shape_bounds(&h.state().doc.shapes[copy]);
        assert!((cb.center().x - c.x - 120.0).abs() < 0.5);
        assert_eq!(h.state().undo.len(), 1);

        // ⌘D: another copy, the same distance on.
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::D);
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n + 2);
        let third = shape_bounds(&h.state().doc.shapes[h.state().sel_index().unwrap()]);
        assert!(
            (third.center().x - c.x - 240.0).abs() < 0.5,
            "{}",
            third.center().x - c.x
        );

        // After a plain transform, ⌘D repeats it.
        h.state_mut()
            .transform_selected(zigzag::geom::rotate_about(third.center(), 30.0), "Rotated");
        h.run_steps(1);
        let before = h.state().selection_bounds();
        let steps = h.state().undo.len();
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::D);
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n + 2, "no new copy");
        assert_eq!(h.state().undo.len(), steps + 1, "{}", h.state().status);
        assert!(h.state().status.starts_with("Transformed again"));
        let after = h.state().selection_bounds();
        assert!(
            (after.center() - before.center()).len() < 0.5,
            "rotated in place again"
        );
    }

    #[test]
    fn shift_constrains_moves_to_45_degrees() {
        let mut h = studio();
        let b = select(&mut h, "sun");
        let c = b.center();
        gesture(
            &mut h,
            None,
            c,
            c + P::new(100.0, 12.0),
            mods(true, false, false),
        );
        let b2 = h.state().selection_bounds();
        assert!((b2.center().y - c.y).abs() < 0.01, "level");
        gesture(
            &mut h,
            None,
            b2.center(),
            b2.center() + P::new(50.0, 46.0),
            mods(true, false, false),
        );
        let b3 = h.state().selection_bounds();
        let d = b3.center() - b2.center();
        assert!((d.x - d.y).abs() < 0.01 && d.x > 40.0, "diagonal {d:?}");
    }

    #[test]
    fn smart_guides_snap_to_the_hoop_and_other_objects() {
        let mut h = studio();
        let b = select(&mut h, "sun");
        let c = b.center();
        // Drop the center 0.7 mm right of the hoop's center line: it snaps.
        let target = P::new(7.0, c.y);
        h.state_mut().begin_drag(None, c);
        h.state_mut().update_drag(target, mods(false, false, true));
        assert!(
            !h.state().drag.as_ref().unwrap().guides.is_empty(),
            "a guide shows"
        );
        h.state_mut().end_drag();
        h.run_steps(2);
        let snapped = h.state().selection_bounds().center().x;
        assert!(
            snapped.abs() < 1e-3,
            "snapped to the hoop center: {snapped}"
        );

        // With smart guides off, it lands where you let go.
        let b = h.state().selection_bounds();
        gesture(
            &mut h,
            None,
            b.center(),
            b.center() + P::new(7.0, 0.0),
            mods(false, false, false),
        );
        assert!((h.state().selection_bounds().center().x - 7.0).abs() < 1e-3);
    }

    #[test]
    fn rotate_zone_sits_just_outside_the_corners() {
        let mut h = studio();
        select(&mut h, "sun");
        let rect = h.state().canvas_rect;
        let r = h.state().selection_screen_rect(rect).unwrap();
        assert_eq!(
            h.state()
                .handle_at(rect, r.right_top() + Vec2::new(12.0, -10.0)),
            Some(Handle::Rotate)
        );
        assert_eq!(
            h.state().handle_at(rect, r.right_top()),
            Some(Handle::Scale(1, -1))
        );
        assert_eq!(h.state().handle_at(rect, r.center()), None);
        // Shift snaps rotation to 45°.
        let b = h.state().selection_bounds();
        let c = b.center();
        let from = c + P::new(100.0, 0.0);
        let to = c + P::new(100.0, 80.0); // ~38.7°
        h.state_mut().begin_drag(Some(Handle::Rotate), from);
        h.state_mut().update_drag(to, mods(true, false, false));
        let m = h.state().drag.as_ref().unwrap().m;
        assert!((m[1].atan2(m[0]).to_degrees() - 45.0).abs() < 1e-6);
        h.state_mut().end_drag();
    }

    #[test]
    fn pathfinder_buttons_and_offset_path() {
        let mut h = studio();
        let n = h.state().doc.shapes.len();
        let sun = index_of(&h, "sun");
        let disc = index_of(&h, "disc");
        h.state_mut().set_selection(&[sun, disc]);
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("Minus Front").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n - 1, "{}", h.state().status);
        assert_eq!(h.state().sel_indices().len(), 1);
        assert_eq!(h.state().undo.len(), 1);
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n);

        // Offset Path: a window for the distance, then a new shape.
        let sun = index_of(&h, "sun");
        h.state_mut().set_selection(&[sun]);
        h.state_mut()
            .run_action(crate::commands::Action::OffsetPath);
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("OK").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n + 1, "{}", h.state().status);
        assert!(h.state().layout.offset_dialog.is_none());
    }

    #[test]
    fn reference_point_sets_what_x_y_mean_and_what_stays_put() {
        let b = Bounds {
            min: P::new(-100.0, -50.0),
            max: P::new(100.0, 50.0),
        };
        assert_eq!(reference_point(&b, (-1, -1)), P::new(-100.0, -50.0));
        assert_eq!(reference_point(&b, (0, 0)), P::new(0.0, 0.0));
        // Twice as wide about the top-left: the top-left stays.
        let m = panel_transform(&b, (-1, -1), P::new(-100.0, -50.0), 400.0, 100.0);
        let tl = zigzag::geom::affine_apply(m, b.min);
        let br = zigzag::geom::affine_apply(m, b.max);
        assert!((tl - b.min).len() < 1e-9);
        assert!((br - P::new(300.0, 50.0)).len() < 1e-9);
        // Moving the reference point moves the box.
        let m = panel_transform(&b, (1, 1), P::new(0.0, 0.0), 200.0, 100.0);
        assert!((zigzag::geom::affine_apply(m, b.max)).len() < 1e-9);
    }

    #[test]
    fn space_drag_pans_and_a_tap_plays() {
        let mut h = studio();
        let c0 = h.state().view.center;
        let mid = h.state().canvas_rect.center();
        h.key_down(Key::Space);
        h.run_steps(1);
        drag(&mut h, mid, mid + Vec2::new(80.0, 0.0));
        h.key_up(Key::Space);
        h.run_steps(2);
        assert!((h.state().view.center - c0).len() > 1.0, "panned");
        assert!(!h.state().playing, "a pan doesn't play");
        assert_eq!(h.state().undo.len(), 0, "nothing moved");
        h.key_down(Key::Space);
        h.run_steps(1);
        h.key_up(Key::Space);
        h.run_steps(2);
        assert!(h.state().playing, "a tap plays");
    }

    #[test]
    fn corner_handle_drag_on_canvas() {
        let mut h = studio();
        let sun = index_of(&h, "sun");
        h.state_mut().select_index(Some(sun));
        h.run_steps(2);
        let b = shape_bounds(&h.state().doc.shapes[sun]);
        let r = h
            .state()
            .selection_screen_rect(h.state().canvas_rect)
            .unwrap();
        drag(
            &mut h,
            r.right_bottom(),
            r.right_bottom() + (r.right_bottom() - r.left_top()) * 0.5,
        );
        let sun = index_of(&h, "sun");
        let b2 = shape_bounds(&h.state().doc.shapes[sun]);
        let (kx, ky) = (b2.width() / b.width(), b2.height() / b.height());
        assert!(kx > 1.3 && ky > 1.3, "{kx} {ky}");
        assert!(
            (b2.min.x - b.min.x).abs() < 1.0,
            "top-left corner stays put"
        );
    }

    #[test]
    fn a_drag_hides_the_cross_object_route_until_replanning() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="30mm" viewBox="0 0 100 30">
            <rect id="a_fill" x="0" y="10" width="10" height="10" fill="#aa0000"/>
            <rect id="b_fill_via=direct" x="40" y="10" width="10" height="10" fill="#aa0000"/>
        </svg>"##;
        let mut h = studio();
        let doc = Document::from_svg(svg, "drag connection", None).unwrap();
        h.state_mut().set_document(doc);
        h.run_steps(5);
        let s = h.state_mut();
        assert_eq!(s.design.routes.len(), 1);
        let before = s.design.stitch_count();
        let route = s.design.travels.iter().find(|t| t.how == zigzag::design::TravelHow::Routed).unwrap();
        let travel_points = route.to - route.from - 1;
        assert!(travel_points > 0);
        s.set_selection(&[1]);
        let at = shape_bounds(&s.doc.shapes[1]).center();
        s.begin_drag(None, at);
        s.update_drag(at + P::new(0.0, 50.0), DragMods::default());
        assert!(s.plan_cut);
        assert_eq!(s.design.stitch_count(), before - travel_points);
        s.end_drag();
        assert!(!s.plan_cut);
        assert_eq!(s.design.routes.len(), 1);
        assert_eq!(s.design.trim_count(), 0);
        assert_eq!(s.undo.len(), 1);
    }

    #[test]
    fn pathfinder_takes_a_group_among_others_as_one_shape_and_repeats() {
        use crate::commands::Action;
        use zigzag::document::Pathfinder;
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
          <g id="pair"><rect id="a" x="10" y="10" width="10" height="10" fill="#c00"/>
          <rect id="b" x="20" y="10" width="10" height="10" fill="#c00"/></g>
          <rect id="c" x="15" y="10" width="10" height="10" fill="#080"/>
          <rect id="d" x="50" y="50" width="20" height="20" fill="#c00"/>
          <rect id="e" x="60" y="60" width="20" height="20" fill="#080"/>
        </svg>"##;
        let mut h = studio();
        h.state_mut()
            .set_document(zigzag::document::Document::from_svg(svg, "t", None).unwrap());
        h.run_steps(3);
        let at = |h: &Harness<'_, Studio>, id: &str| {
            h.state()
                .doc
                .shapes
                .iter()
                .position(|s| s.id == id || s.id.starts_with(&format!("{id}_")))
                .unwrap_or_else(|| {
                    panic!(
                        "{id}: {:?}",
                        h.state()
                            .doc
                            .shapes
                            .iter()
                            .map(|s| &s.id)
                            .collect::<Vec<_>>()
                    )
                })
        };
        let (a, b, c) = (at(&h, "a"), at(&h, "b"), at(&h, "c"));
        h.state_mut().set_selection(&[a, b, c]);
        assert_eq!(
            h.state().pathfinder_operands(Pathfinder::MinusFront),
            vec![vec![a, b], vec![c]],
            "the group is one shape"
        );
        assert_eq!(
            h.state().pathfinder_operands(Pathfinder::Trim).len(),
            3,
            "the Pathfinders take each object"
        );
        // The group alone: its members.
        h.state_mut().set_selection(&[a, b]);
        assert_eq!(h.state().pathfinder_operands(Pathfinder::Unite).len(), 2);
        assert!(
            !h.state().action_enabled(Action::RepeatPathfinder),
            "nothing to repeat yet"
        );

        h.state_mut().set_selection(&[a, b, c]);
        h.state_mut()
            .run_action(Action::Pathfinder(Pathfinder::MinusFront));
        h.run_steps(3);
        let made = h.state().sel_index().expect("the result is selected");
        let area: f64 = match &h.state().doc.shapes[made].geometry {
            zigzag::svg::Geometry::Fill { rings, .. } => {
                rings.iter().map(|r| zigzag::boolean::ring_area(r)).sum()
            }
            _ => 0.0,
        };
        // 20 × 10 less the 10 × 10 in front: two 5 × 10 ends.
        assert!(
            (area - 10_000.0).abs() < 50.0,
            "{area} ({})",
            h.state().status
        );
        assert_eq!(h.state().doc.shapes[made].color, [0xcc, 0, 0]);

        // Repeat Pathfinder (⌘4) does it again, to what's selected now.
        let (d, e) = (at(&h, "d"), at(&h, "e"));
        h.state_mut().set_selection(&[d, e]);
        assert!(h.state().action_enabled(Action::RepeatPathfinder));
        let n = h.state().doc.shapes.len();
        h.state_mut().run_action(Action::RepeatPathfinder);
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n - 1, "{}", h.state().status);

        h.state_mut().set_selection(&[]);
        assert!(
            !h.state()
                .action_enabled(Action::Pathfinder(Pathfinder::Divide))
        );
    }

    #[test]
    fn a_drag_carries_the_outline_and_stitches_that_share_a_thread() {
        // A shape with an outline in another thread, and two more shapes
        // in one thread, sewn one after the other: one block for the two.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
          <rect id="a" x="10" y="10" width="20" height="20" fill="#c00" stroke="#024" stroke-width="2"/>
          <rect id="b" x="40" y="10" width="20" height="20" fill="#080"/>
          <rect id="c" x="70" y="10" width="20" height="20" fill="#080"/>
        </svg>"##;
        let mut h = studio();
        h.state_mut()
            .set_document(zigzag::document::Document::from_svg(svg, "t", None).unwrap());
        h.run_steps(3);
        let s = h.state_mut();
        let find = |s: &Studio, id: &str, outline: bool| {
            s.doc
                .shapes
                .iter()
                .position(|x| x.id == id && x.outline == outline)
                .unwrap()
        };
        let (a, edge, b, c) = (
            find(s, "a", false),
            find(s, "a", true),
            find(s, "b", false),
            find(s, "c", false),
        );
        assert!(
            s.design
                .block_shapes
                .iter()
                .any(|v| v.contains(&b) && v.contains(&c)),
            "{:?}",
            s.design.block_shapes
        );
        let (blocks, stitches) = (s.design.blocks.len(), s.design.stitch_count());

        // The shape alone is selected (a click on it selects just that):
        // its outline's stitches are drawn moving with its own.
        s.set_selection(&[a]);
        let at = shape_bounds(&s.doc.shapes[a]).center();
        s.begin_drag(None, at);
        s.update_drag(at + P::new(40.0, 25.0), DragMods::default());
        let (on, m) = s.moving_blocks().unwrap();
        assert_eq!((m[4], m[5]), (40.0, 25.0));
        for (k, shapes) in s.design.block_shapes.iter().enumerate() {
            let carried = shapes.contains(&a) || shapes.contains(&edge);
            assert_eq!(on[k], carried, "block {k}: {shapes:?}");
        }
        assert_eq!(
            on.iter().filter(|x| **x).count(),
            2,
            "the shape, its outline"
        );
        s.end_drag();
        assert!(!s.dirty && !s.plan_cut);
        assert_eq!(s.undo.len(), 1);

        // One of the two that share a block: its stitches are apart from
        // the other's while it's dragged, and the only ones moving.
        s.set_selection(&[b]);
        let at = shape_bounds(&s.doc.shapes[b]).center();
        s.begin_drag(None, at);
        assert_eq!(s.design.blocks.len(), blocks, "a press changes nothing");
        s.update_drag(at + P::new(0.0, 60.0), DragMods::default());
        assert_eq!(s.design.blocks.len(), blocks + 1);
        assert_eq!(s.design.stitch_count(), stitches);
        let (on, _) = s.moving_blocks().unwrap();
        for (k, shapes) in s.design.block_shapes.iter().enumerate() {
            assert_eq!(on[k], shapes.as_slice() == [b], "block {k}: {shapes:?}");
        }
        assert_eq!(on.iter().filter(|x| **x).count(), 1);
        assert!(s.plan_cut, "a plan for show");
        // Dropped: planned afresh.
        s.end_drag();
        assert!(!s.dirty && !s.plan_cut);
        assert_eq!(s.undo.len(), 2);
        // A press and release without a move leaves the plan as it is.
        let plans = s.replans;
        s.begin_drag(None, at);
        s.end_drag();
        assert_eq!(s.replans, plans);
        let _ = c;
    }

    #[test]
    fn a_dragged_satin_shows_the_columns_it_had_moved_with_it() {
        // An L: two columns to find, which is the slow part (a line of
        // text took a third of a second at every frame of a drag).
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
          <path id="satin" d="M10 10 H16 V44 H40 V50 H10 Z" fill="#024"/>
        </svg>"##;
        let mut h = studio();
        h.state_mut()
            .set_document(zigzag::document::Document::from_svg(svg, "t", None).unwrap());
        h.run_steps(3);
        let s = h.state_mut();
        s.set_selection(&[0]);
        let was = s.satin_info_shown(0).expect("planned");
        assert_eq!(was.rails.len(), 2);
        let at = shape_bounds(&s.doc.shapes[0]).center();
        s.begin_drag(None, at);
        for k in 1..=3 {
            let by = P::new(40.0 * k as f64, 25.0);
            s.update_drag(at + by, DragMods::default());
            let now = s.satin_info_shown(0).expect("shown while it moves");
            // Where the shape is now, and not found again to be there.
            for (a, b) in was.rails.iter().zip(&now.rails) {
                assert!(a.0.iter().zip(&b.0).all(|(p, q)| (*p + by).dist(*q) < 1e-9));
                assert!(a.1.iter().zip(&b.1).all(|(p, q)| (*p + by).dist(*q) < 1e-9));
            }
            assert_eq!(was.rungs.len(), now.rungs.len());
            let kept = s.satin_memo.borrow();
            assert!(std::rc::Rc::ptr_eq(&kept.as_ref().unwrap().1, &was));
        }
        // Twice the size: columns twice as wide.
        s.end_drag();
        h.run_steps(3);
        let s = h.state_mut();
        let b = shape_bounds(&s.doc.shapes[0]);
        let was = s.satin_info_shown(0).expect("planned where it landed");
        s.begin_drag(Some(Handle::Scale(1, 1)), b.max);
        s.update_drag(
            b.max + P::new(b.width(), b.height()),
            DragMods {
                shift: true,
                ..DragMods::default()
            },
        );
        let now = s.satin_info_shown(0).unwrap();
        assert!((now.mean_width - was.mean_width * 2.0).abs() < 1e-6);
        s.end_drag();
    }

    #[test]
    fn duplicate_copy_paste_and_nudge() {
        let mut h = studio();
        let n = h.state().doc.shapes.len();
        let sun = index_of(&h, "sun");
        h.state_mut().select_index(Some(sun));
        h.run_steps(1);
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::D);
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n + 1);
        let copy = h.state().sel_index().unwrap();
        assert_eq!(h.state().names[copy], "sun (2)");
        let before = shape_bounds(&h.state().doc.shapes[copy]).center();
        h.key_press(Key::ArrowRight);
        h.run_steps(3);
        let copy = h.state().sel_index().unwrap();
        let after = shape_bounds(&h.state().doc.shapes[copy]).center();
        assert!((after.x - before.x - 5.0).abs() < 0.2, "nudged 0.5 mm");

        h.state_mut().copy_selected();
        h.state_mut().paste();
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n + 2);
    }

    #[test]
    fn stitches_added_after_a_stitch_out_show() {
        let mut h = studio();
        let planned = |h: &mut Harness<'_, Studio>| {
            for _ in 0..400 {
                h.run_steps(1);
                if !h.state().dirty && !h.state().planner.pending {
                    return;
                }
            }
            panic!("the plan never came in");
        };
        // Played through to the end: the whole design, not a stitch count.
        h.state_mut().speed = 1e7;
        h.state_mut().toggle_play();
        h.run_steps(3);
        assert!(!h.state().playing);
        assert_eq!(h.state().player, None);
        let before = h.state().design.stitch_count();
        // A duplicate's stitches are past the old end, and show.
        let sun = index_of(&h, "sun");
        h.state_mut().select_index(Some(sun));
        h.state_mut().duplicate_selected();
        planned(&mut h);
        let after = h.state().design.stitch_count();
        assert!(after > before);
        assert_eq!(h.state().player, None);
        // Left at the end of the old plan (as playing to the end used to):
        // still the end once a paste adds more.
        h.state_mut().player = Some(after);
        h.state_mut().copy_selected();
        h.state_mut().paste();
        planned(&mut h);
        assert!(h.state().design.stitch_count() > after);
        assert_eq!(h.state().player, None);
        // Scrubbed part way: it stays there.
        h.state_mut().player = Some(100);
        h.state_mut().duplicate_selected();
        planned(&mut h);
        assert_eq!(h.state().player, Some(100));
    }

    #[test]
    fn a_copy_goes_on_the_system_clipboard_so_the_os_sends_a_paste() {
        let mut h = studio();
        let n = h.state().doc.shapes.len();
        let sun = index_of(&h, "sun");
        h.state_mut().select_index(Some(sun));
        h.run_steps(1);
        h.state_mut().copy_selected();
        let svg = h.state().layout.system_clipboard.clone().expect("waiting");
        let copied = zigzag::document::Document::from_svg(&svg, "clip", None).unwrap();
        assert_eq!(copied.shapes.len(), 1, "the clipboard SVG holds the copy");
        h.run_steps(1);
        assert!(
            h.state().layout.system_clipboard.is_none(),
            "handed to egui"
        );
        // With an image on the OS clipboard, Cmd+V arrives as an image paste.
        let image = egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]);
        h.event(egui::Event::PasteImage(std::sync::Arc::new(image)));
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n + 1);
    }

    #[test]
    fn shift_click_multi_select_and_mirror_buttons() {
        let mut h = studio();
        let sun = index_of(&h, "sun");
        let swoosh = index_of(&h, "swoosh");
        h.state_mut().set_selection(&[sun, swoosh]);
        h.run_steps(2);
        assert_eq!(h.state().sel_indices().len(), 2);
        let b = h.state().selection_bounds();
        h.get_by_label(crate::locale::tr("Flip Horizontal").as_ref()).click();
        h.run_steps(3);
        let b2 = h.state().selection_bounds();
        assert!((b2.center().x - b.center().x).abs() < 1.0 && (b2.width() - b.width()).abs() < 1.0);
        assert_eq!(
            h.state().sel_indices().len(),
            2,
            "selection survives the edit"
        );
        assert_eq!(h.state().undo.len(), 1);
    }
}

/// The icon of a Pathfinder operation's button.
pub fn pathfinder_icon(op: zigzag::document::Pathfinder) -> crate::icons::Icon {
    use crate::icons::Icon;
    use zigzag::document::Pathfinder as P;
    match op {
        P::Unite => Icon::PathUnite,
        P::MinusFront => Icon::PathMinusFront,
        P::Intersect => Icon::PathIntersect,
        P::Exclude => Icon::PathExclude,
        P::Divide => Icon::PathDivide,
        P::Trim => Icon::PathTrim,
        P::Merge => Icon::PathMerge,
        P::Crop => Icon::PathCrop,
        P::Outline => Icon::PathOutline,
        P::MinusBack => Icon::PathMinusBack,
    }
}
