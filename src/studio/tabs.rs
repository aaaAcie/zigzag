//! Document tabs: several files open at once, one strip of tabs over the
//! canvas, as in VectorCraft and Illustrator.
//!
//! The document in front lives in `Studio`'s own fields (`doc`, `design`,
//! `undo`, `view`…), so everything else in the studio works on it unchanged.
//! The others are parked in [`Tab`]s. Switching swaps the two: the one in
//! front goes into its slot and the chosen one comes out of its own, leaving
//! a small husk in the slot of whichever is in front.
//!
//! Closing a tab with unsaved changes asks first. So does quitting (as
//! VectorCraft does), though nothing is lost by not saving then: every tab
//! comes back next time, unsaved changes and all (see `session.rs`). The
//! question is whether the files should have them.

use crate::app::{Snap, Studio};
use crate::canvas::View;
use crate::icons::{self, Icon};
use crate::theme::pal_ui;
use eframe::egui::{self, Key, Modifiers, Pos2, Rect, Sense, Stroke, Vec2};
use std::collections::HashSet;
use std::path::Path;
use zigzag::checks::Issue;
use zigzag::design::{Design, PlanCache};
use zigzag::document::Document;

/// The height of the tab strip: a panel header's, so the strip and the
/// docks' first headers line up.
pub const STRIP_H: f32 = crate::dock::HEADER_H;
/// A tab's width bounds.
const TAB_MIN: f32 = 96.0;
const TAB_MAX: f32 = 220.0;
/// The » and + buttons.
const BUTTON_W: f32 = 30.0;

/// Whether a tab's × comes before its title (macOS) or after it.
const CLOSE_BEFORE_TITLE: bool = cfg!(target_os = "macos");

/// A document that isn't in front: everything that belongs to it.
pub struct Tab {
    pub(crate) doc: Document,
    stable: Document,
    design: Design,
    issues: Vec<Issue>,
    names: Vec<String>,
    dirty: bool,
    plan_ms: f64,
    pub(crate) modified: bool,
    pub(crate) selected: Option<usize>,
    multi: Vec<usize>,
    isolated: Vec<String>,
    expanded: HashSet<String>,
    open_runs: std::collections::HashMap<String, HashSet<usize>>,
    pub(crate) view: View,
    fit_pending: bool,
    undo: Vec<Document>,
    redo: Vec<Document>,
    player: Option<usize>,
    plan_cache: PlanCache,
    /// The document as last written to its recovery file.
    pub(crate) saved: Option<(u64, Snap)>,
    /// Which recovery file is its (see `session::recovery_file`).
    pub(crate) rec: u32,
    /// Its plan as kept beside its recovery file.
    pub(crate) plan: crate::session::KeptPlan,
    /// Its conversation with the agent (each document has its own).
    pub(crate) chat: crate::agent::Chat,
    /// What the agent deleted from it (see `Studio::deleted_names`).
    deleted_names: Vec<String>,
    /// Source image & trace options if this tab was traced from an image.
    trace_source: Option<crate::trace_ui::TraceSource>,
}

impl Tab {
    fn blank(rec: u32) -> Tab {
        let doc = Document::empty();
        Tab {
            stable: doc.clone(),
            doc,
            design: Design::default(),
            issues: Vec::new(),
            names: Vec::new(),
            dirty: true,
            plan_ms: 0.0,
            modified: false,
            selected: None,
            multi: Vec::new(),
            isolated: Vec::new(),
            expanded: HashSet::new(),
            open_runs: Default::default(),
            view: View::default(),
            fit_pending: true,
            undo: Vec::new(),
            redo: Vec::new(),
            player: None,
            plan_cache: PlanCache::default(),
            saved: None,
            rec,
            plan: Default::default(),
            chat: Default::default(),
            deleted_names: Vec::new(),
            trace_source: None,
        }
    }

    /// Its plan is of the document as it is (it was planned when it was
    /// last in front, and hasn't changed since).
    pub(crate) fn plan_is_current(&self) -> bool {
        !self.dirty
    }

    /// The plan it shows, and what the checks found in it.
    pub(crate) fn plan_shown(&self) -> (&Design, &[Issue]) {
        (&self.design, &self.issues)
    }

    /// The selected object's index.
    pub(crate) fn sel_index(&self) -> Option<usize> {
        self.selected
            .and_then(|uid| self.doc.shapes.iter().position(|s| s.uid == uid))
    }
}

/// Something done to the tabs from the strip, applied at the start of the
/// next frame (not halfway through one, where the frame's edit tracking
/// would take the switch for an edit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabOp {
    Switch(usize),
    Close(usize),
    CloseOthers(usize),
    New,
    Move { from: usize, to: usize },
}

pub struct Tabs {
    /// One per open document, in order. The one at `active` is a husk:
    /// that document is in `Studio`'s own fields.
    pub(crate) list: Vec<Tab>,
    pub(crate) active: usize,
    /// The next recovery file number.
    pub(crate) next_rec: u32,
    pub(crate) pending: Option<TabOp>,
    /// Asking whether to save the tab in front before closing it.
    pub(crate) asking: bool,
    /// Quitting: asking about unsaved changes first, or going.
    pub(crate) quit: Quit,
    /// A tab being dragged to another place: (its index, the pointer's x
    /// offset from the tab's left edge).
    drag: Option<(usize, f32)>,
}

impl Default for Tabs {
    fn default() -> Self {
        Tabs {
            list: vec![Tab::blank(0)],
            active: 0,
            next_rec: 1,
            pending: None,
            asking: false,
            quit: Quit::No,
            drag: None,
        }
    }
}

/// What the strip shows for one tab.
#[derive(Clone, Debug)]
pub struct TabInfo {
    pub name: String,
    pub modified: bool,
    pub path: Option<std::path::PathBuf>,
}

fn display_name(doc: &Document) -> String {
    if doc.name.is_empty() {
        "Untitled".into()
    } else {
        doc.name.clone()
    }
}

impl Studio {
    pub fn tab_count(&self) -> usize {
        self.tabs.list.len()
    }

    pub fn active_tab(&self) -> usize {
        self.tabs.active
    }

    /// Every tab's name, unsaved state and file, in order.
    pub fn tab_infos(&self) -> Vec<TabInfo> {
        (0..self.tab_count())
            .map(|i| {
                if i == self.tabs.active {
                    TabInfo {
                        name: display_name(&self.doc),
                        modified: self.modified,
                        path: self.doc.path.clone(),
                    }
                } else {
                    let t = &self.tabs.list[i];
                    TabInfo {
                        name: display_name(&t.doc),
                        modified: t.modified,
                        path: t.doc.path.clone(),
                    }
                }
            })
            .collect()
    }

    /// The tab with `path` open, if one has it.
    pub fn tab_with_path(&self, path: &Path) -> Option<usize> {
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let want = canon(path);
        self.tab_infos().iter().position(|t| {
            t.path
                .as_deref()
                .is_some_and(|p| p == path || canon(p) == want)
        })
    }

    /// The tab in front has nothing in it worth keeping: no file, no
    /// objects, no history.
    pub fn tab_is_blank(&self) -> bool {
        self.doc.path.is_none()
            && !self.modified
            && self.doc.shapes.is_empty()
            && self.undo.is_empty()
    }

    /// Swap the document in front with tab `i`'s.
    fn swap_live(&mut self, i: usize) {
        use std::mem::swap;
        let t = &mut self.tabs.list[i];
        swap(&mut self.doc, &mut t.doc);
        swap(&mut self.stable, &mut t.stable);
        swap(&mut self.design, &mut t.design);
        swap(&mut self.issues, &mut t.issues);
        swap(&mut self.names, &mut t.names);
        swap(&mut self.dirty, &mut t.dirty);
        swap(&mut self.plan_ms, &mut t.plan_ms);
        swap(&mut self.modified, &mut t.modified);
        swap(&mut self.selected, &mut t.selected);
        swap(&mut self.layout.multi, &mut t.multi);
        swap(&mut self.layout.isolated, &mut t.isolated);
        swap(&mut self.layout.expanded, &mut t.expanded);
        swap(&mut self.layout.open_runs, &mut t.open_runs);
        swap(&mut self.view, &mut t.view);
        swap(&mut self.fit_pending, &mut t.fit_pending);
        swap(&mut self.undo, &mut t.undo);
        swap(&mut self.redo, &mut t.redo);
        swap(&mut self.player, &mut t.player);
        swap(&mut self.plan_cache, &mut t.plan_cache);
        swap(&mut self.deleted_names, &mut t.deleted_names);
        swap(&mut self.trace_source, &mut t.trace_source);
        self.session.swap_doc(&mut t.saved, &mut t.rec, &mut t.plan);
        self.agent.swap_chat(&mut t.chat);
    }

    /// The tab holding the document with recovery number `rec`.
    pub(crate) fn tab_of(&self, rec: u32) -> Option<usize> {
        if self.session.rec == rec {
            return Some(self.tabs.active);
        }
        (0..self.tab_count()).find(|&i| i != self.tabs.active && self.tabs.list[i].rec == rec)
    }

    /// The tab whose agent is working, if one is (only one works at a time).
    pub fn agent_tab(&self) -> Option<usize> {
        if self.agent.running() {
            return Some(self.tabs.active);
        }
        (0..self.tab_count()).find(|&i| i != self.tabs.active && self.tabs.list[i].chat.running())
    }

    /// Do `f` with tab `i`'s document in front, without showing it: the
    /// agent working on a document that isn't in front still edits that
    /// one. Nothing under way in the one in front is let go (calls wait
    /// while it is, see `handle_mcp`); a plan out on the worker for either
    /// is made again when it's back in front.
    pub(crate) fn visit<R>(&mut self, i: usize, f: impl FnOnce(&mut Studio) -> R) -> R {
        let a = self.tabs.active;
        if i == a || i >= self.tab_count() {
            return f(self);
        }
        let park = |s: &mut Studio| {
            if s.planner.pending {
                s.dirty = true;
            }
            s.planner.superseded();
        };
        park(self);
        // (What's being watched while comments are pinned is the document
        // in front, which this doesn't change.)
        let watch = self.review.watch_kept();
        self.swap_live(a);
        self.swap_live(i);
        self.tabs.active = i;
        let r = f(self);
        self.review.watch_put(watch);
        // (Its changes are kept for recovery like any other's.)
        self.session.behind = true;
        park(self);
        self.swap_live(i);
        self.swap_live(a);
        self.tabs.active = a;
        // (What's kept by plan number was the other document's a moment ago.)
        self.replans += 1;
        *self.satin_memo.borrow_mut() = None;
        r
    }

    /// Before the document in front goes away: finish what's under way on
    /// it (typing, a preview, a drag) so nothing carries over to the next.
    fn leave_tab(&mut self) {
        // (Its chat written down while its document is still in front.)
        self.keep_chat();
        self.finish_typing();
        // (A path the Curvature tool is part way through is kept, in the
        // document it was drawn in; a loop or a drag in hand is let go.)
        self.finish_curvature(false);
        self.view_tools.lasso.clear();
        self.view_tools.build.cancel();
        self.cancel_previews();
        // (The share panel is this document's.)
        self.share.open = None;
        self.layout.offset_dialog = None;
        self.layout.cleanup_dialog = None;
        self.layout.swatch_dialog = None;
        self.shapes.dialog = None;
        self.view_tools.rotate = Default::default();
        self.lettering.edit = None;
        self.close_picker();
        self.drag = None;
        self.backing = None;
        self.panning = false;
        self.gesture = Default::default();
        // (A corner being rounded shows in the shapes: put them back.)
        self.cancel_point_drag();
        self.path_edit = Default::default();
        self.playing = false;
        self.pending_history = None;
        if self.editing {
            // A slider drag in progress: what it did so far is the edit.
            self.stable = self.doc.clone();
            self.editing = false;
        }
        // A plan still out on the worker is for this document: plan again
        // when it's back in front.
        if self.planner.pending {
            self.dirty = true;
        }
        self.planner.superseded();
    }

    /// After a document comes to the front.
    fn enter_tab(&mut self) {
        self.hovered = None;
        // A different plan on screen: what's kept by plan number (bounds,
        // density, the stitch meshes) is out of date.
        self.replans += 1;
        *self.satin_memo.borrow_mut() = None;
        self.leave_review();
        // Planned here or on the worker as this document's own plans go,
        // not the last one's. One with stitches to show while it's planned
        // again (kept from last time, or from before an edit an agent made
        // at the back) shows them, rather than holding the window up.
        let slow = self.plan_ms > crate::planner::SLOW_MS
            || (self.dirty && self.design.stitch_count() > 0);
        self.planner.entered(slow);
        // (Fonts that came while it was at the back, or that it lacks.)
        self.check_document_fonts();
    }

    /// Bring tab `j` to the front.
    pub fn switch_tab(&mut self, j: usize) {
        if j == self.tabs.active || j >= self.tab_count() {
            return;
        }
        self.leave_tab();
        let a = self.tabs.active;
        self.swap_live(a);
        self.swap_live(j);
        self.tabs.active = j;
        self.enter_tab();
    }

    /// Open a new, empty tab after the one in front and bring it forward.
    pub fn new_tab(&mut self) {
        self.leave_tab();
        let a = self.tabs.active;
        self.swap_live(a);
        // What came out of the slot is the husk: replace it with the new,
        // empty document, and give the new slot a husk of its own.
        let rec = self.tabs.next_rec;
        self.tabs.next_rec += 1;
        let mut fresh = Tab::blank(rec);
        let at = a + 1;
        self.tabs.list.insert(at, Tab::blank(0));
        self.tabs.active = at;
        // (Swapping with `fresh` puts the empty document in front.)
        std::mem::swap(&mut self.tabs.list[at], &mut fresh);
        self.swap_live(at);
        self.enter_tab();
        self.start_on_machine();
    }

    /// Before opening a document: use the tab in front if it's blank, else
    /// open a new one.
    pub fn make_room_for_document(&mut self) {
        if !self.tab_is_blank() {
            self.new_tab();
        }
    }

    /// Open `doc`: in a new tab (or the blank one in front). A file that's
    /// already open comes to the front instead, keeping its changes; the
    /// one in front is read again from disk only if it has none. False if
    /// `doc` wasn't used.
    pub fn open_document(&mut self, doc: Document) -> bool {
        if let Some(i) = doc.path.as_deref().and_then(|p| self.tab_with_path(p)) {
            if i != self.tabs.active {
                self.switch_tab(i);
                return false;
            }
            if self.modified {
                return false;
            }
        } else {
            self.make_room_for_document();
        }
        self.set_document(doc);
        true
    }

    /// Close tab `i`, asking first if it has unsaved changes.
    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tab_count() {
            return;
        }
        let modified = if i == self.tabs.active {
            self.modified
        } else {
            self.tabs.list[i].modified
        };
        if modified {
            // Ask with it in front, so it's clear what's being closed.
            self.switch_tab(i);
            self.tabs.asking = true;
        } else {
            self.discard_tab(i);
        }
    }

    /// Close tab `i` without asking. The last tab closed leaves an empty
    /// document.
    pub fn discard_tab(&mut self, i: usize) {
        if i >= self.tab_count() {
            return;
        }
        let rec = if i == self.tabs.active {
            self.session.rec
        } else {
            self.tabs.list[i].rec
        };
        if self.tab_count() == 1 {
            self.leave_tab();
            // (Its chat goes with it.)
            self.agent.new_chat();
            self.set_document(self.blank_document());
            self.forget_review(rec);
            self.agent.forget_document();
            self.session.forget_recovery(rec);
            self.status = "Closed.".into();
            return;
        }
        let name = self.tab_infos()[i].name.clone();
        if i == self.tabs.active {
            // The next tab to the right comes forward (the left one at the end).
            let next = if i + 1 < self.tab_count() {
                i + 1
            } else {
                i - 1
            };
            self.switch_tab(next);
        }
        // Its chat goes with it, and an agent working on it stops.
        // (And its notes and versions: nothing is left to pin them to.)
        self.review.notes.retain(|n| n.tab != rec);
        self.review.turns.retain(|t| t.tab != rec);
        let mut gone = self.tabs.list.remove(i);
        if gone.chat.running() {
            self.agent.stop_parked(&mut gone.chat);
        }
        if self.tabs.active > i {
            self.tabs.active -= 1;
        }
        self.session.forget_recovery(rec);
        self.status = format!("Closed {name}.");
    }

    /// Move tab `from` to `to` (both in the order as it is now).
    pub fn move_tab(&mut self, from: usize, to: usize) {
        let n = self.tab_count();
        if from >= n || to >= n || from == to {
            return;
        }
        let t = self.tabs.list.remove(from);
        self.tabs.list.insert(to, t);
        let a = self.tabs.active;
        self.tabs.active = if a == from {
            to
        } else if from < a && to >= a {
            a - 1
        } else if from > a && to <= a {
            a + 1
        } else {
            a
        };
    }

    /// Apply what the strip asked for last frame. Called at the start of a
    /// frame, with the keyboard's tab shortcuts.
    pub fn apply_tab_op(&mut self, ctx: &egui::Context) {
        // ⌃Tab / ⌃⇧Tab: the next and previous tab (as in Illustrator).
        let (next, prev) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::CTRL, Key::Tab),
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab),
            )
        });
        let n = self.tab_count();
        if self.pending_tab_op_none() && n > 1 {
            if next {
                self.tabs.pending = Some(TabOp::Switch((self.tabs.active + 1) % n));
            } else if prev {
                self.tabs.pending = Some(TabOp::Switch((self.tabs.active + n - 1) % n));
            }
        }
        let Some(op) = self.tabs.pending.take() else {
            return;
        };
        match op {
            TabOp::Switch(i) => self.switch_tab(i),
            TabOp::Close(i) => self.close_tab(i),
            TabOp::CloseOthers(i) => {
                // Unsaved ones stay (their changes are worth a question each).
                self.switch_tab(i);
                let mut k = self.tab_count();
                while k > 0 {
                    k -= 1;
                    if k != self.tabs.active && !self.tabs.list[k].modified {
                        self.discard_tab(k);
                    }
                }
                let left = self.tab_count() - 1;
                if left > 0 {
                    self.status = format!(
                        "Kept {left} {} with unsaved changes open.",
                        if left == 1 { "tab" } else { "tabs" }
                    );
                }
            }
            TabOp::New => {
                self.new_tab();
                self.status = "New document.".into();
            }
            TabOp::Move { from, to } => self.move_tab(from, to),
        }
        ctx.request_repaint();
    }

    fn pending_tab_op_none(&self) -> bool {
        self.tabs.pending.is_none()
    }

    /// The tab strip over the canvas.
    pub fn doc_tabs(&mut self, ui: &mut egui::Ui) {
        let p = pal_ui(ui);
        let strip = ui.max_rect();
        let painter = ui.painter().clone();
        painter.rect_filled(strip, 0.0, p.dock);
        let infos = self.tab_infos();
        let active = self.tabs.active;
        // The tab whose agent is working shows it (wherever it is).
        let working = self.agent_tab();
        let time = ui.input(|i| i.time);
        let font = egui::FontId::proportional(12.0);
        // Each tab sized to its name, within bounds.
        let galleys: Vec<_> = infos
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let color = if i == active { p.text } else { p.secondary };
                painter.layout_no_wrap(t.name.clone(), font.clone(), color)
            })
            .collect();
        let widths: Vec<f32> = galleys
            .iter()
            .map(|g| (g.size().x + 46.0).clamp(TAB_MIN, TAB_MAX))
            .collect();
        let room = strip.width() - BUTTON_W;
        let overflow = widths.iter().sum::<f32>() > room;
        let room = room - if overflow { BUTTON_W } else { 0.0 };
        let first = if overflow {
            first_tab_shown(&widths, active, room)
        } else {
            0
        };
        // The strip's bottom edge, broken under the tab in front.
        let base = strip.bottom() - 0.5;
        let mut x = strip.left();
        let mut shown: Vec<(usize, Rect)> = Vec::new();
        let mut op = None;
        let pointer = ui.input(|i| i.pointer.interact_pos());
        for (i, w) in widths.iter().enumerate().skip(first) {
            if x + w > strip.left() + room && i != active && !shown.is_empty() {
                break;
            }
            let r = Rect::from_min_size(Pos2::new(x, strip.top()), Vec2::new(*w, STRIP_H));
            shown.push((i, r));
            x += w;
        }
        let dragging = self.tabs.drag;
        for &(i, r) in &shown {
            let is_active = i == active;
            let id = ui.scope_id().with(("doc-tab", i));
            let resp = ui.interact(r, id, Sense::click_and_drag());
            let name = &infos[i].name;
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Tab, true, is_active, format!("{name} tab"))
            });
            // The tab being dragged is drawn under the pointer.
            let draw = match (dragging, pointer) {
                (Some((d, grab)), Some(pt)) if d == i => r.translate(Vec2::new(
                    (pt.x - grab - r.left())
                        .clamp(strip.left() - r.left(), strip.left() + room - r.right()),
                    0.0,
                )),
                _ => r,
            };
            if is_active {
                painter.rect_filled(draw, 0.0, p.desk);
            } else if resp.hovered() {
                painter.rect_filled(draw, 0.0, p.hover);
            }
            painter.line_segment(
                [draw.right_top(), draw.right_bottom()],
                Stroke::new(1.0, p.separator),
            );
            if !is_active {
                painter.line_segment(
                    [Pos2::new(draw.left(), base), Pos2::new(draw.right(), base)],
                    Stroke::new(1.0, p.separator),
                );
            }
            let (x_center, title_left) = if CLOSE_BEFORE_TITLE {
                (draw.left() + 15.0, draw.left() + 28.0)
            } else {
                (draw.right() - 15.0, draw.left() + 12.0)
            };
            let xr =
                Rect::from_center_size(Pos2::new(x_center, draw.center().y), Vec2::splat(16.0));
            let xresp = ui.interact(xr, ui.scope_id().with(("doc-tab-x", i)), Sense::click());
            let xresp = xresp.on_hover_text(crate::locale::tr("Close Tab").into_owned());
            xresp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Close {name}"))
            });
            // The × shows on the tab in front and under the pointer; an
            // unsaved tab shows a dot there otherwise (as macOS does).
            let hot = resp.hovered() || xresp.hovered() || is_active;
            if xresp.hovered() {
                painter.rect_filled(xr, 4.0, p.pressed);
            }
            if working == Some(i) && !(resp.hovered() || xresp.hovered()) {
                crate::agent::spinner(&painter, xr.center(), 4.0, p.accent, time);
                ui.ctx().request_repaint();
            } else if infos[i].modified && !(resp.hovered() || xresp.hovered()) {
                painter.circle_filled(
                    xr.center(),
                    3.5,
                    if is_active { p.text } else { p.secondary },
                );
            } else if hot {
                icons::paint(
                    &painter,
                    xr.shrink(3.0),
                    Icon::Close,
                    if xresp.hovered() { p.text } else { p.secondary },
                );
            }
            // The name, cut short with an ellipsis if the tab is too narrow.
            let title_w = if CLOSE_BEFORE_TITLE {
                draw.right() - 10.0 - title_left
            } else {
                xr.left() - 4.0 - title_left
            };
            let g = if galleys[i].size().x > title_w {
                let mut job = egui::text::LayoutJob::simple_singleline(
                    name.clone(),
                    font.clone(),
                    if is_active { p.text } else { p.secondary },
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(title_w);
                painter.layout_job(job)
            } else {
                galleys[i].clone()
            };
            painter.galley(
                Pos2::new(title_left, draw.center().y - g.size().y / 2.0),
                g,
                p.text,
            );
            let resp = match &infos[i].path {
                Some(path) => resp.on_hover_text(path.display().to_string()),
                None => resp,
            };
            if xresp.clicked() || resp.middle_clicked() {
                op = Some(TabOp::Close(i));
            } else if (resp.clicked() || resp.drag_started()) && !is_active {
                op = Some(TabOp::Switch(i));
            }
            if resp.drag_started()
                && let Some(pt) = pointer
            {
                self.tabs.drag = Some((i, pt.x - r.left()));
            }
            resp.context_menu(|ui| {
                if ui.button(crate::locale::tr("Close Tab").into_owned()).clicked() {
                    op = Some(TabOp::Close(i));
                    ui.close();
                }
                if ui
                    .add_enabled(infos.len() > 1, egui::Button::new(crate::locale::tr("Close Other Tabs").into_owned()))
                    .clicked()
                {
                    op = Some(TabOp::CloseOthers(i));
                    ui.close();
                }
                if let Some(path) = &infos[i].path {
                    ui.separator();
                    if ui.button(crate::locale::tr("Copy Path").into_owned()).clicked() {
                        ui.ctx().copy_text(path.display().to_string());
                        ui.close();
                    }
                }
            });
        }
        // Dragging a tab: dropped where the pointer is.
        if let Some((d, _)) = self.tabs.drag {
            let released = ui.input(|i| !i.pointer.primary_down());
            if released {
                self.tabs.drag = None;
                if let Some(pt) = pointer {
                    let to = shown
                        .iter()
                        .rev()
                        .find(|(_, r)| pt.x >= r.left())
                        .map(|(i, _)| *i)
                        .or(shown.first().map(|(i, _)| *i))
                        .unwrap_or(d);
                    if to != d {
                        op = Some(TabOp::Move { from: d, to });
                    }
                }
            } else {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        }
        // The rest of the strip's bottom edge, after the tabs.
        let end = shown.last().map(|(_, r)| r.right()).unwrap_or(strip.left());
        painter.line_segment(
            [Pos2::new(end, base), Pos2::new(strip.right(), base)],
            Stroke::new(1.0, p.separator),
        );
        // + : a new document.
        let plus = Rect::from_min_size(Pos2::new(end, strip.top()), Vec2::new(BUTTON_W, STRIP_H))
            .shrink2(Vec2::new(3.0, 4.0));
        let presp = ui
            .interact(plus, ui.scope_id().with("doc-tab-new"), Sense::click())
            .on_hover_text(crate::locale::tr("New Document (⌘N)").into_owned());
        presp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "New Tab"));
        if presp.hovered() {
            painter.rect_filled(plus, 5.0, p.hover);
        }
        icons::paint(
            &painter,
            Rect::from_center_size(plus.center(), Vec2::splat(15.0)),
            Icon::Plus,
            p.secondary,
        );
        if presp.clicked() {
            op = Some(TabOp::New);
        }
        // » : every open document, when they don't all fit.
        if overflow {
            let more = Rect::from_min_max(
                Pos2::new(strip.right() - BUTTON_W, strip.top()),
                Pos2::new(strip.right(), strip.bottom()),
            )
            .shrink2(Vec2::new(3.0, 4.0));
            let mresp = ui
                .interact(more, ui.scope_id().with("doc-tabs-more"), Sense::click())
                .on_hover_text(crate::locale::tr("Show All Open Documents").into_owned());
            mresp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "All open documents")
            });
            if mresp.hovered() {
                painter.rect_filled(more, 5.0, p.hover);
            }
            icons::paint(
                &painter,
                Rect::from_center_size(more.center(), Vec2::splat(15.0)),
                Icon::ChevronsRight,
                p.secondary,
            );
            egui::Popup::menu(&mresp).show(|ui| {
                egui::ScrollArea::vertical()
                    .max_height(420.0)
                    .show(ui, |ui| {
                        for (i, t) in infos.iter().enumerate() {
                            let label = format!("{}{}", if t.modified { "• " } else { "" }, t.name);
                            if ui.selectable_label(i == active, label).clicked() {
                                op = Some(TabOp::Switch(i));
                                ui.close();
                            }
                        }
                    });
            });
        }
        if op.is_some() {
            self.tabs.pending = op;
            ui.ctx().request_repaint();
        }
    }

    /// The open documents with unsaved changes, by tab.
    pub(crate) fn unsaved_tabs(&self) -> Vec<usize> {
        (0..self.tab_count())
            .filter(|&i| {
                if i == self.tabs.active {
                    self.modified
                } else {
                    self.tabs.list[i].modified
                }
            })
            .collect()
    }

    /// Quit ZigZag (⌘Q, the menu): at once when every document is saved;
    /// otherwise the question comes first (see [`Studio::quit_prompt`]).
    pub fn request_quit(&mut self) {
        // What's being typed is part of what there is to save.
        self.finish_typing();
        if self.unsaved_tabs().is_empty() {
            self.quit_now();
        } else {
            self.tabs.asking = false;
            self.tabs.quit = Quit::Asking;
        }
    }

    /// Close the window, no more questions.
    fn quit_now(&mut self) {
        self.tabs.quit = Quit::Go;
        if let Some(ctx) = &self.egui_ctx {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The window was asked to close (its close button, or a quit that
    /// came some other way): true when it may, false when the question
    /// about unsaved changes is asked first.
    pub(crate) fn may_close(&mut self) -> bool {
        // (A script taking pictures quits by itself; an update restarts.)
        if self.tabs.quit == Quit::Go || self.capture.is_some() {
            return true;
        }
        self.finish_typing();
        if self.unsaved_tabs().is_empty() {
            return true;
        }
        self.tabs.asking = false;
        self.tabs.quit = Quit::Asking;
        false
    }

    /// Save every document with unsaved changes to its file (one that has
    /// none yet asks where). False as soon as one isn't saved (its Save
    /// As… was canceled, or it couldn't be written): that one's in front.
    fn save_all_unsaved(&mut self) -> bool {
        for i in self.unsaved_tabs() {
            self.switch_tab(i);
            self.run_action(crate::commands::Action::Save);
            if self.modified {
                return false;
            }
        }
        true
    }

    /// Quitting with unsaved changes asks first, as VectorCraft does:
    /// save them (all of them), don't, or don't quit after all. Not saving
    /// loses nothing: the documents come back next time as they are, and
    /// their files stay as they were.
    pub fn quit_prompt(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.may_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if self.tabs.quit != Quit::Asking {
            return;
        }
        let unsaved = self.unsaved_tabs();
        if unsaved.is_empty() {
            // (Saved meanwhile.)
            self.quit_now();
            return;
        }
        let heading = match unsaved.as_slice() {
            [i] => {
                let name = if *i == self.tabs.active {
                    display_name(&self.doc)
                } else {
                    display_name(&self.tabs.list[*i].doc)
                };
                format!("Do you want to save the changes you made to “{name}”?")
            }
            many => format!(
                "{} documents have changes that aren't saved. Save them before quitting?",
                many.len()
            ),
        };
        let save = if unsaved.len() == 1 {
            "Save"
        } else {
            "Save All"
        };
        let mut choice = None;
        use crate::dialog;
        let modal = dialog::show(
            ctx,
            egui::Id::unique("quit-prompt"),
            dialog::Place::Center,
            |ui| {
                dialog::heading(ui, &heading);
                dialog::body(
                    ui,
                    "If you don't, nothing is lost: they come back as they are the next time you open ZigZag. Their files stay as they were until you save.",
                );
                dialog::buttons(ui, |ui| {
                    if dialog::primary(ui, save, true).clicked() {
                        choice = Some(Close::Save);
                    }
                    if dialog::secondary(ui, "Cancel").clicked() {
                        choice = Some(Close::Cancel);
                    }
                    dialog::apart(ui, |ui| {
                        if dialog::secondary(ui, "Don't Save").clicked() {
                            choice = Some(Close::Discard);
                        }
                    });
                });
            },
        );
        if modal.should_close() {
            choice = choice.or(Some(Close::Cancel));
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            choice = Some(Close::Save);
        }
        match choice {
            Some(Close::Cancel) => self.tabs.quit = Quit::No,
            Some(Close::Discard) => self.quit_now(),
            Some(Close::Save) => {
                if self.save_all_unsaved() {
                    self.quit_now();
                } else {
                    self.tabs.quit = Quit::No;
                }
            }
            None => {}
        }
    }

    /// "Save changes to … before closing?" for the tab in front.
    pub fn close_prompt(&mut self, ctx: &egui::Context) {
        if !self.tabs.asking {
            return;
        }
        let name = display_name(&self.doc);
        let mut choice = None;
        use crate::dialog;
        let modal = dialog::show(
            ctx,
            egui::Id::unique("close-tab-prompt"),
            dialog::Place::Center,
            |ui| {
                dialog::heading(
                    ui,
                    &format!("Do you want to save the changes you made to “{name}”?"),
                );
                dialog::body(ui, "Your changes will be lost if you don't save them.");
                dialog::buttons(ui, |ui| {
                    if dialog::primary(ui, "Save", true).clicked() {
                        choice = Some(Close::Save);
                    }
                    if dialog::secondary(ui, "Cancel").clicked() {
                        choice = Some(Close::Cancel);
                    }
                    dialog::apart(ui, |ui| {
                        if dialog::secondary(ui, "Don't Save").clicked() {
                            choice = Some(Close::Discard);
                        }
                    });
                });
            },
        );
        if modal.should_close() {
            choice = choice.or(Some(Close::Cancel));
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            choice = Some(Close::Save);
        }
        match choice {
            Some(Close::Cancel) => self.tabs.asking = false,
            Some(Close::Discard) => {
                self.tabs.asking = false;
                self.discard_tab(self.tabs.active);
            }
            Some(Close::Save) => {
                self.tabs.asking = false;
                self.run_action(crate::commands::Action::Save);
                // (Save As… canceled: it stays open.)
                if !self.modified {
                    self.discard_tab(self.tabs.active);
                }
            }
            None => {}
        }
    }
}

enum Close {
    Save,
    Discard,
    Cancel,
}

/// Where quitting has got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Quit {
    #[default]
    No,
    /// Asking whether to save the documents with unsaved changes first.
    Asking,
    /// Answered (or nothing to ask): the window closes.
    Go,
}

/// The first of tabs `widths` wide that the strip shows in `room`: the first
/// one, or a later one so that the `active` tab fits.
fn first_tab_shown(widths: &[f32], active: usize, room: f32) -> usize {
    let mut first = 0;
    while first < active && widths[first..=active].iter().sum::<f32>() > room {
        first += 1;
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use std::path::PathBuf;

    fn example(name: &str) -> PathBuf {
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/")).join(name)
    }

    fn svg_file(dir: &str, name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tl-tabs-{dir}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        let f = d.join(name);
        std::fs::write(
            &f,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="40mm" viewBox="0 0 40 40"><rect id="a" x="2" y="2" width="20" height="20" fill="#c0392b"/><circle id="b" cx="30" cy="30" r="6" fill="#2c3e50"/></svg>"##,
        )
        .unwrap();
        f
    }

    #[test]
    fn quitting_asks_about_unsaved_changes_first() {
        let a = svg_file("quit", "a.svg");
        let b = svg_file("quit", "b.svg");
        let c = svg_file("quit", "c.svg");
        let mut h = Harness::builder()
            .with_size(egui::Vec2::new(1400.0, 900.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(Some(a.clone()), None),
            );
        h.state_mut().load(&b);
        h.state_mut().load(&c);
        h.run_steps(3);
        assert_eq!(h.state().tab_count(), 3);
        // Nothing unsaved: it just quits.
        h.state_mut().request_quit();
        assert_eq!(h.state().tabs.quit, Quit::Go);
        assert!(h.state_mut().may_close());
        h.state_mut().tabs.quit = Quit::No;

        // One document changed (the one at the back): asked about, by name.
        h.state_mut().switch_tab(0);
        h.state_mut().structural(|d| d.delete(0)).unwrap();
        h.state_mut().switch_tab(2);
        assert_eq!(h.state().unsaved_tabs(), [0]);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Q);
        h.run_steps(3);
        assert_eq!(h.state().tabs.quit, Quit::Asking);
        h.get_by_label(crate::locale::tr("Do you want to save the changes you made to “a”?").as_ref());
        // Cancel: still here, nothing saved.
        h.get_by_label(crate::locale::tr("Cancel").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().tabs.quit, Quit::No);
        assert_eq!(h.state().unsaved_tabs(), [0]);
        let on_disk = std::fs::read_to_string(&a).unwrap();

        // The window's close button asks the same.
        assert!(!h.state_mut().may_close());
        assert_eq!(h.state().tabs.quit, Quit::Asking);
        h.run_steps(2);
        // Don't Save: it quits; the file is as it was, and the changes
        // are the session's to bring back.
        h.get_by_label(crate::locale::tr("Don't Save").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().tabs.quit, Quit::Go);
        assert!(h.state_mut().may_close(), "no second question");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), on_disk);
        assert_eq!(h.state().unsaved_tabs(), [0]);
        h.state_mut().tabs.quit = Quit::No;

        // Two changed: Save All writes both files, then it quits.
        h.state_mut().structural(|d| d.delete(0)).unwrap();
        assert_eq!(h.state().unsaved_tabs(), [0, 2]);
        h.state_mut().request_quit();
        h.run_steps(3);
        h.get_by_label(crate::locale::tr("2 documents have changes that aren't saved. Save them before quitting?").as_ref());
        let c_before = std::fs::read_to_string(&c).unwrap();
        h.get_by_label(crate::locale::tr("Save All").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().tabs.quit, Quit::Go);
        assert!(h.state().unsaved_tabs().is_empty());
        assert_ne!(std::fs::read_to_string(&a).unwrap(), on_disk);
        assert_ne!(std::fs::read_to_string(&c).unwrap(), c_before);
        // Each saved as itself (one object gone from each, b untouched).
        for (file, objects) in [(&a, 1), (&b, 2), (&c, 1)] {
            let doc = zigzag::document::Document::open(file).unwrap();
            assert_eq!(doc.shapes.len(), objects, "{}", file.display());
        }
    }

    #[test]
    fn the_agent_goes_on_in_a_document_it_opens_and_outside_agents_work_in_front() {
        use serde_json::json;
        let a = svg_file("follow", "a.svg");
        let b = svg_file("follow", "b.svg");
        let mut s = Studio::with_file(Some(a.clone()), None);
        s.agent.config = None;
        s.load(&b);
        s.switch_tab(0);
        s.agent.start_fake_run();
        // An agent connected from outside works on the one in front,
        // whatever the panel's is doing behind.
        s.switch_tab(1);
        let front = s.doc.name.clone();
        let r = s.answer_call("get_design", &json!({}), false);
        let v: serde_json::Value = serde_json::from_str(match &r.content[0] {
            crate::mcp::Content::Text(t) => t,
            _ => "",
        })
        .unwrap();
        assert_eq!(v["document"]["name"], front);
        // The panel's agent makes a document of its own: what it does
        // next is done there, and the one it was asked in is left alone.
        s.switch_tab(0);
        let a_shapes = s.doc.shapes.len();
        assert!(!s.answer_mcp_call("new_document", &json!({})).is_error);
        assert_eq!(s.tab_count(), 3);
        assert_eq!(s.agent_tab(), Some(0), "its chat stays where it was asked");
        let new = s.active_tab();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect id="fox" width="10" height="10" fill="#c60"/></svg>"##;
        assert!(
            !s.answer_mcp_call("add_svg", &json!({ "svg": svg }))
                .is_error
        );
        assert_eq!(s.active_tab(), new);
        assert_eq!(s.doc.shapes.len(), 1, "drawn in the new document");
        assert_eq!(
            s.tabs.list[0].doc.shapes.len(),
            a_shapes,
            "the first untouched"
        );
        // And still there with another brought forward by the person.
        let other = s.tab_with_path(&b).unwrap();
        assert_ne!(other, new);
        s.switch_tab(other);
        let b_before = s.doc.to_svg().unwrap();
        assert!(
            !s.answer_mcp_call("set_object", &json!({ "object": "fox", "kind": "satin" }))
                .is_error
        );
        assert_eq!(s.doc.to_svg().unwrap(), b_before);
        s.agent
            .stop_parked(&mut std::mem::take(&mut s.tabs.list[0].chat));
    }

    #[test]
    fn each_document_has_its_own_agent_chat_and_a_working_agent_keeps_to_its_own() {
        use crate::agent::Entry;
        use serde_json::json;
        let a = svg_file("chat", "a.svg");
        let b = svg_file("chat", "b.svg");
        let mut s = Studio::with_file(Some(a.clone()), None);
        s.agent.config = None;
        s.agent.log.push(Entry::You("make A green".into()));
        s.agent.session = Some("session-a".into());
        s.agent.prompt = "half-written for A".into();

        // B has a chat of its own; A's comes back with A.
        s.load(&b);
        assert!(s.agent.log.is_empty(), "B starts its own chat");
        assert!(s.agent.session.is_none());
        assert!(s.agent.prompt.is_empty());
        s.agent.log.push(Entry::You("make B blue".into()));
        s.switch_tab(0);
        assert_eq!(s.agent.log, [Entry::You("make A green".into())]);
        assert_eq!(s.agent.session.as_deref(), Some("session-a"));
        assert_eq!(s.agent.prompt, "half-written for A");
        s.switch_tab(1);
        assert_eq!(s.agent.log, [Entry::You("make B blue".into())]);

        // A's agent at work while B is in front: its calls change A.
        s.switch_tab(0);
        s.agent.start_fake_run();
        s.switch_tab(1);
        assert!(!s.agent.running(), "B's chat isn't the one working");
        assert_eq!(s.agent_tab(), Some(0));
        let b_before = s.doc.to_svg().unwrap();
        let a_count = s.tabs.list[0].doc.shapes.len();
        let r = s.answer_mcp_call("delete_object", &json!({ "object": "a" }));
        assert!(!r.is_error);
        assert_eq!(s.active_tab(), 1, "B stays in front");
        assert_eq!(s.doc.to_svg().unwrap(), b_before, "B untouched");
        assert_eq!(s.tabs.list[0].doc.shapes.len(), a_count - 1, "A changed");
        // It can't open or bring forward documents from behind.
        assert!(
            s.answer_mcp_call("switch_document", &json!({ "index": 1 }))
                .is_error
        );
        assert!(
            s.answer_mcp_call(
                "batch",
                &json!({ "atomic": false, "steps": [{ "tool": "new_document" }] })
            )
            .is_error
        );
        assert_eq!(s.tab_count(), 2);
        // A prompt in B waits: one document at a time.
        s.agent.prompt = "make B blue".into();
        s.agent_send(&egui::Context::default());
        assert!(
            matches!(s.agent.log.last(), Some(Entry::Info(t)) if t.contains("working on a")),
            "{:?}",
            s.agent.log.last()
        );
        assert!(!s.agent.running());
        // Closing A stops its agent.
        s.discard_tab(0);
        assert_eq!(s.agent_tab(), None);
        assert_eq!(s.agent.log.first(), Some(&Entry::You("make B blue".into())));
    }

    #[test]
    fn opening_files_opens_tabs_and_each_keeps_its_own_state() {
        let a = svg_file("own", "a.svg");
        let b = svg_file("own", "b.svg");
        let mut s = Studio::with_file(Some(a.clone()), None);
        assert_eq!(s.tab_count(), 1);
        // Edit A: delete an object, zoom in.
        s.structural(|d| d.delete(0)).unwrap();
        s.view.scale = 4.5;
        s.select_index(Some(0));
        let a_shapes = s.doc.shapes.len();

        s.load(&b);
        assert_eq!(s.tab_count(), 2, "B in a new tab");
        assert_eq!(s.active_tab(), 1);
        assert_eq!(s.doc.name, "b");
        assert!(!s.modified);
        assert!(s.undo.is_empty(), "B's own history");
        assert_eq!(s.sel_index(), None);

        s.switch_tab(0);
        assert_eq!(s.doc.name, "a");
        assert_eq!(s.doc.shapes.len(), a_shapes);
        assert!(s.modified, "A's changes are still there");
        assert_eq!(s.view.scale, 4.5);
        assert_eq!(s.sel_index(), Some(0));
        assert!(s.apply_history(crate::app::History::Undo), "and its undo");
        assert_eq!(s.doc.shapes.len(), a_shapes + 1);

        // Opening A again brings its tab forward; nothing new opens.
        s.switch_tab(1);
        s.load(&a);
        assert_eq!(s.tab_count(), 2);
        assert_eq!(s.active_tab(), 0);
        assert!(s.modified, "kept, not read again from disk");
    }

    #[test]
    fn a_blank_tab_is_used_for_the_next_file() {
        let a = svg_file("blank", "a.svg");
        let mut s = Studio::with_file(None, None);
        assert!(s.tab_is_blank());
        s.load(&a);
        assert_eq!(s.tab_count(), 1, "the empty document makes way");
        s.new_tab();
        assert_eq!(s.tab_count(), 2);
        assert!(s.tab_is_blank());
        assert_eq!(s.doc.shapes.len(), 0);
    }

    #[test]
    fn closing_asks_only_about_unsaved_changes() {
        let a = svg_file("close", "a.svg");
        let b = svg_file("close", "b.svg");
        let mut s = Studio::with_file(Some(a), None);
        s.load(&b);
        s.load(&example("badge.svg"));
        assert_eq!(s.tab_count(), 3);
        // Unchanged: closes at once; the tab to its right comes forward
        // (or the left one, at the end).
        s.close_tab(2);
        assert_eq!(s.tab_count(), 2);
        assert_eq!(s.doc.name, "b");
        // Unsaved: brought forward and asked about.
        s.switch_tab(0);
        s.structural(|d| d.delete(0)).unwrap();
        s.switch_tab(1);
        s.close_tab(0);
        assert_eq!(s.tab_count(), 2, "not closed yet");
        assert!(s.tabs.asking);
        assert_eq!(s.doc.name, "a", "the one asked about is in front");
        s.tabs.asking = false;
        s.discard_tab(0);
        assert_eq!(s.tab_count(), 1);
        assert_eq!(s.doc.name, "b");
        // The last tab closed leaves an empty document.
        s.close_tab(0);
        assert_eq!(s.tab_count(), 1);
        assert!(s.tab_is_blank());
    }

    #[test]
    fn tabs_move_and_the_one_in_front_follows() {
        let mut s = Studio::with_file(Some(example("badge.svg")), None);
        for n in ["a.svg", "b.svg", "c.svg"] {
            s.load(&svg_file("move", n));
        }
        // badge, a, b, c — c in front.
        s.switch_tab(1);
        s.move_tab(1, 3);
        let names: Vec<String> = s.tab_infos().into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["badge", "b", "c", "a"]);
        assert_eq!(s.active_tab(), 3);
        assert_eq!(s.doc.name, "a");
        s.move_tab(0, 2);
        let names: Vec<String> = s.tab_infos().into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["b", "c", "badge", "a"]);
        assert_eq!(s.doc.name, "a");
        s.switch_tab(2);
        assert_eq!(s.doc.name, "badge");
    }

    #[test]
    fn switching_shows_the_other_design_without_counting_as_an_edit() {
        let a = svg_file("edit", "a.svg");
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 900.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(Some(example("badge.svg")), None),
            );
        h.run_steps(3);
        let badge = h.state().design.stitch_count();
        h.state_mut().load(&a);
        h.run_steps(3);
        assert_ne!(h.state().design.stitch_count(), badge);
        // Click the badge's tab.
        h.get_by_label(crate::locale::tr("badge tab").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().doc.name, "badge");
        assert_eq!(h.state().design.stitch_count(), badge, "its own stitches");
        assert!(!h.state().modified, "a switch isn't an edit");
        assert!(h.state().undo.is_empty());
        // ⌃Tab: the next one.
        h.key_press_modifiers(Modifiers::CTRL, Key::Tab);
        h.run_steps(3);
        assert_eq!(h.state().doc.name, "a");
        // Its ×.
        h.get_by_label(crate::locale::tr("Close a").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().tab_count(), 1);
        assert_eq!(h.state().doc.name, "badge");
        // + opens an empty one.
        h.get_by_label(crate::locale::tr("New Tab").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().tab_count(), 2);
        assert!(h.state().tab_is_blank());
    }
}
