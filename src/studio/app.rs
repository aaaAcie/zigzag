//! Studio app state and panels.

use crate::canvas::{self, DrawOptions, View, color32};
use crate::widgets::*;
use eframe::egui::{self, Color32, Key, Pos2, Rect, Sense, Stroke, Vec2};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zigzag::checks::{self, Issue, Level};
use zigzag::design::{self, Design};
use zigzag::document::{Document, Settings};
use zigzag::geom::{Bounds, P};
use zigzag::params::{Kind, Params};
use zigzag::svg::{Geometry, Shape};

/// The standard hoops, smallest first; any other size is a custom hoop.
/// (id, label, width mm, height mm). The id is the size as files and
/// agents write it.
pub const HOOPS: [(&str, &str, f64, f64); 10] = [
    ("20x60", "1×2.5 in (20 × 60 mm)", 20.0, 60.0),
    ("70x70", "70 × 70 mm · Skitch small frame", 70.0, 70.0),
    (
        "100x100",
        "4×4 in (100 × 100 mm) · Skitch / PE",
        100.0,
        100.0,
    ),
    ("110x110", "110 × 110 mm · Janome A", 110.0, 110.0),
    ("130x180", "5×7 in (130 × 180 mm) · PE800", 130.0, 180.0),
    ("140x200", "140 × 200 mm · Janome B", 140.0, 200.0),
    ("160x260", "6×10 in (160 × 260 mm)", 160.0, 260.0),
    ("200x200", "8×8 in (200 × 200 mm)", 200.0, 200.0),
    ("200x300", "8×12 in (200 × 300 mm)", 200.0, 300.0),
    ("240x360", "9.5×14 in (240 × 360 mm)", 240.0, 360.0),
];

/// The standard hoop of this size, if it is one.
pub fn standard_hoop(
    (w, h): (f64, f64),
) -> Option<&'static (&'static str, &'static str, f64, f64)> {
    HOOPS
        .iter()
        .find(|x| (x.2 - w).abs() < 0.005 && (x.3 - h).abs() < 0.005)
}

/// Typical single-needle home machine speed, for time estimates.
pub const SPM: f64 = 400.0;

/// A way the thread goes from one object to the next: the object it
/// leads to (its uid), the way (from where the thread was to where that
/// object begins), whether it's a route kept with the object (or one the
/// planner made), and whether it's sewn in the open.
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub uid: usize,
    pub way: Vec<P>,
    pub kept: bool,
    pub open: bool,
}

/// A point of an object's thread route in hand: the object (its uid),
/// which of the route's points (or, pulled out of the middle of a stretch
/// to add one, the place it goes in at), and where it's been dragged to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteDrag {
    pub uid: usize,
    pub k: usize,
    pub insert: bool,
    pub at: P,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Tool {
    Select,
    /// Illustrator's Direct Selection: points, handles and segments.
    Direct,
    /// Lasso (Q): draw a loop round points, or round objects, to select
    /// them.
    Lasso,
    /// Drag to pan the view.
    Hand,
    Angle,
    /// Draw shapes, lines or manual stitches point by point.
    Pen,
    /// Curvature (Shift+`): click points and the curve runs smoothly
    /// through them, with no handles to drag.
    Curvature,
    /// Illustrator's Anchor Point tool (Shift+C): convert points, pull out
    /// or take in handles, bend segments.
    Anchor,
    /// Add Anchor Point (+): click a path's outline to add a point there.
    AddAnchor,
    /// Delete Anchor Point (-): click a point to take it out.
    DeleteAnchor,
    /// Paint a smoothed line (satin or run).
    Brush,
    /// Blob Brush (Shift+B): paint a filled shape, which joins the fills
    /// in the same thread that it touches.
    Blob,
    /// Smooth: drag along a selected path to take the wobble out of it.
    Smooth,
    /// Path Eraser: drag across a selected path to cut that part away.
    PathEraser,
    /// Join: scrub between two open ends to join them.
    Join,
    /// Shape Builder (Shift+M): drag across the parts of overlapping
    /// shapes to make one shape of them; Alt takes a part away.
    ShapeBuilder,
    /// Knife (K): draw a cut across filled shapes.
    Knife,
    /// Rectangle, Ellipse, Polygon, Star and Line.
    Shape,
    /// Rotate (Shift+R): turn the selection about a point you place.
    Rotate,
    Measure,
    /// Eyedropper (E): click an object to give the selection its thread
    /// and stitch settings.
    Eyedropper,
    /// Not a mode: opens the Add Text window.
    Text,
}

#[derive(Clone, Copy)]
pub enum History {
    Undo,
    Redo,
}

/// Cheap fingerprint of everything editable, compared every frame to detect edits.
pub(crate) type Snap = (Vec<(usize, Params, [u8; 3])>, Settings);

/// How many steps Undo can go back.
pub const UNDO_STEPS: usize = 200;

pub struct Studio {
    pub doc: Document,
    /// The document as of the last completed edit (what undo returns to).
    pub(crate) stable: Document,
    pub design: Design,
    pub issues: Vec<Issue>,
    /// The names of objects delete_object took (outlines with their
    /// shapes): an agent naming one of them again is told it's gone.
    pub deleted_names: Vec<String>,
    /// The line Edit Thread Route made, and the object whose route it is
    /// (their uids): Route Thread Along Path puts it back from that alone.
    pub(crate) route_edit: Option<(usize, usize)>,
    /// A point of a thread route being dragged on the canvas.
    pub(crate) route_drag: Option<RouteDrag>,
    /// The connection in hand (the uid of the object it leads to): shown
    /// in yellow with its points, till something else is clicked.
    pub(crate) route_active: Option<usize>,
    /// What `review_design` found other settings would come to, for the
    /// design as it stood (document, revision, trims): see `trim_what_ifs`.
    pub(crate) what_ifs: std::cell::RefCell<Option<((u32, u64, usize), Vec<serde_json::Value>)>>,
    /// The trim settings (over_sewn, connect_mm, blend_mm) the agent turned
    /// on itself, per document (its recovery number): review_design asks it
    /// to undo those where their thread shows, and leaves the person's own
    /// choices (from a card of choices, or the Document panel) alone.
    pub(crate) agent_set: std::collections::HashMap<u32, std::collections::HashSet<&'static str>>,
    /// A card of choices is being applied: what it sets is the person's.
    pub(crate) person_choosing: bool,
    pub names: Vec<String>,
    pub(crate) dirty: bool,
    pub(crate) plan_ms: f64,
    pub modified: bool,

    pub selected: Option<usize>,       // uid
    pub(crate) hovered: Option<usize>, // index
    pub view: View,
    pub canvas_rect: Rect,
    pub(crate) fit_pending: bool,
    pub tool: Tool,
    pub(crate) angle_drag: Option<Pos2>,
    /// Move / scale / rotate gesture in progress.
    pub(crate) drag: Option<crate::layout::Drag>,
    /// Pan instead of moving objects (drag started on empty canvas).
    pub(crate) panning: bool,
    /// The Selection tool's box, dragged out over empty canvas: where it
    /// began and where the pointer is (design units). Let go, what it
    /// touches is selected.
    pub(crate) marquee: Option<(P, P)>,
    /// The last scrolling came from a wheel (which zooms), not a trackpad
    /// (which pans).
    pub(crate) wheel: bool,
    /// Space held (Illustrator's temporary Hand): Some(true) once it panned.
    /// A tap without dragging plays the stitch-out instead.
    pub(crate) space_pan: Option<bool>,
    pub(crate) layout: crate::layout::LayoutState,
    pub(crate) path_edit: crate::path_edit::PathEdit,
    pub(crate) shapes: crate::shapes::ShapeState,
    pub(crate) brush: crate::brush::BrushState,
    pub(crate) trace: Option<crate::trace_ui::TraceUi>,
    /// Source image & trace options for the active tab (if traced from an image).
    pub(crate) trace_source: Option<crate::trace_ui::TraceSource>,
    /// Background quick-retrace job triggered from the main toolbar mode switcher.
    pub(crate) retrace_job: Option<crate::trace_ui::RetraceJob>,
    /// Floating reference image preview window on the main canvas editor.
    pub(crate) ref_preview: crate::trace_ui::RefPreviewState,
    pub(crate) snap: crate::snap::SnapState,
    pub(crate) cursor: crate::cursors::CursorState,
    /// Tool group flyouts and torn-off toolbars.
    pub(crate) flyouts: crate::flyout::Flyouts,
    /// A drag with Smooth, Path Eraser or Join.
    pub(crate) gesture: crate::path_tools::Gesture,
    pub(crate) palettes: crate::palettes::Palettes,
    /// File › Open Recent (see `recent.rs`).
    pub(crate) recent: crate::recent::Recent,
    /// The machines to choose from, and the one new documents start with.
    pub(crate) machines: crate::machines::Machines,
    /// Settings kept for this computer, and the Settings window.
    pub(crate) prefs: crate::settings::Prefs,
    pub(crate) settings_ui: crate::settings::SettingsUi,
    /// The in-app agent (Claude Code or Codex) and its prompt bar.
    pub(crate) agent: crate::agent::AgentState,
    /// Notes pinned for the agent, its turns' before and after, and the
    /// versions it tries (see `review`).
    pub(crate) review: crate::review::Review,
    /// Room taken from the bottom of the canvas for its HUD (none now).
    pub(crate) hud_lift: f32,
    /// Open the issues list (Window › Issues) next frame.
    pub(crate) open_issues: bool,
    /// How many times the stitches were planned (tests check gestures
    /// don't re-plan every frame).
    pub(crate) replans: u64,
    /// The plan on show has had the stitches of objects that went (or are
    /// hidden) taken out of it (`drop_planned`): good to look at until the
    /// next plan, not to sew.
    pub(crate) plan_cut: bool,
    /// What shows under the objects a gesture carries, until their
    /// stitches are planned again (see `backing`).
    pub(crate) backing: Option<crate::backing::Backing>,
    /// What the last plan can lend the next (see `PlanCache`).
    pub(crate) plan_cache: zigzag::design::PlanCache,
    /// An MCP batch is running: edits re-plan once at its end (or before a
    /// step that reads the stitches), not after every step.
    pub(crate) batching: bool,
    /// Planning on a worker thread, for big designs.
    pub(crate) planner: crate::planner::Planner,
    /// An MCP call whose edit is made, its answer waiting for the worker's
    /// plan (see `handle_mcp`).
    pub(crate) mcp_waiting: Option<WaitingCall>,
    /// When the menu bar's states were last brought up to date (egui time).
    pub(crate) menu_synced: f64,
    /// The stitches, tessellated (see `canvas::draw_design_cached`).
    pub(crate) stitch_mesh: std::cell::RefCell<Option<canvas::StitchMesh>>,
    /// The stitches drawn by the GPU (None: by the painter, as in tests).
    pub(crate) gpu: Option<std::cell::RefCell<crate::gpu::StitchGpu>>,
    /// Screenshots and recordings for the README (`ZIGZAG_CAPTURE`).
    pub(crate) capture: Option<crate::capture::Capture>,
    /// The design's bounds, by the plan they were measured on (the title
    /// bar and the Skitch window ask every frame).
    pub(crate) bounds_memo: std::cell::Cell<Option<(u64, Bounds)>>,
    /// The selected satin's rails, rungs and mean width, worked out once
    /// per version of it rather than every frame.
    pub(crate) satin_memo: std::cell::RefCell<Option<(u64, std::rc::Rc<SatinInfo>)>>,
    /// The thread color picker is open, anchored at this point.
    pub(crate) picker: Option<Pos2>,
    /// The picker is for this object (its uid) rather than the selection:
    /// a shape's outline, opened from the outline's row of the task bar.
    /// Set by [`Studio::open_picker`] alone, which every way of opening
    /// the picker goes through, so one opened for the selection is never
    /// left pointing at an outline; and it holds only while that outline's
    /// shape is what's selected.
    pub(crate) picker_for: Option<usize>,
    pub(crate) lettering: crate::lettering::LetteringState,
    /// Fonts beyond the computer's: the catalogue, downloads, and the
    /// lettering waiting on them.
    pub(crate) font_store: crate::fonts::FontStore,
    pub(crate) view_tools: crate::view_tools::ViewTools,
    pub(crate) dock: crate::dock::DockState,
    /// The panel layout as last written to disk.
    pub(crate) dock_saved: crate::dock::DockState,
    pub(crate) dock_ui: crate::dock::DockUi,
    /// The macOS menu bar (None elsewhere, and in tests).
    pub(crate) native_menu: Option<crate::native_menu::NativeMenu>,
    /// The gaps Connect sews across are lit up on the canvas until then
    /// (while its bar is being dragged, and a moment after).
    pub(crate) bridges_peek: Option<Instant>,
    /// The Document panel shows the hoop's width and height fields: Custom
    /// was chosen (a hoop that isn't a standard one shows them anyway).
    pub(crate) hoop_custom: bool,
    /// An object being renamed in the Layers list: its uid, the name as
    /// typed so far, and whether the field has just appeared (to be given
    /// the keyboard, its text selected).
    pub(crate) renaming: Option<(usize, String, bool)>,

    pub(crate) player: Option<usize>,
    pub(crate) playing: bool,
    pub(crate) speed: f32,
    pub(crate) player_acc: f32,

    pub undo: Vec<Document>,
    pub redo: Vec<Document>,
    pub(crate) editing: bool,
    pub(crate) pending_history: Option<History>,
    /// An Open / Save As / Export panel on screen (a sheet on macOS).
    pub(crate) file_dialog: Option<crate::file_dialog::Pending>,
    pub(crate) emb_export: Option<crate::file_dialog::EmbExportJob>,

    pub status: String,
    pub(crate) title: String,
    pub mcp: Option<crate::mcp::Server>,
    /// The status bar's MCP chip: recent calls, and why the server is off.
    pub(crate) mcp_ui: crate::mcp_chip::McpUi,
    /// Updates: the latest release, and installing it.
    pub(crate) updater: crate::update::Updater,
    /// Looking for updates by itself (not in tests, nor headless).
    pub(crate) updates_on: bool,
    /// The log of a crash last time that nobody has been told about yet:
    /// the window offering to report it is up.
    pub(crate) crash: Option<std::path::PathBuf>,
    /// The About window is open.
    pub(crate) about: bool,
    /// Keeping the interface at the size Settings says (see `ui_scale`).
    pub(crate) ui_scale: crate::ui_scale::UiScale,
    /// The file agents' tool calls are logged to (none in tests).
    pub(crate) agent_log: crate::agent_log::AgentLog,
    /// The UI context, for waking the window from background work.
    pub egui_ctx: Option<egui::Context>,
    /// The Skitch: the connection, and what was sent to it.
    pub machine: crate::machine::Machine,
    /// The stitches as the machine is sewing them, tessellated.
    pub(crate) sew_mesh: std::cell::RefCell<Option<canvas::StitchMesh>>,
    /// Stitches drawn up to a limit (the player, a sew in progress).
    pub(crate) limited_mesh: std::cell::RefCell<Option<canvas::StitchMesh>>,
    /// The Sew window's preview of what's sewn so far.
    pub(crate) preview_sewn_mesh: std::cell::RefCell<Option<canvas::StitchMesh>>,
    /// The Skitch window's picture of the design, tessellated.
    pub(crate) preview_mesh: std::cell::RefCell<Option<canvas::StitchMesh>>,
    /// What's open, kept for next time (see `session.rs`).
    pub(crate) session: crate::session::SessionState,
    /// The documents open in tabs (the one in front is `doc` and the rest
    /// of these fields; see `tabs.rs`).
    pub(crate) tabs: crate::tabs::Tabs,
    /// The density map of the current plan (by plan number).
    pub(crate) density: std::cell::RefCell<Option<(u64, std::rc::Rc<crate::density::DensityMap>)>>,
    /// Files that later launches of ZigZag hand to this window (see
    /// `instance.rs`).
    pub(crate) inbox: Option<crate::instance::Inbox>,
    /// Bring the window to the front again next frame (it may only just
    /// have been restored from the taskbar or Dock).
    pub(crate) focus_again: bool,
    /// File › Share… (see `share.rs`).
    pub(crate) share: crate::share::ShareUi,
    /// Help › Contact Support… (see `support.rs`).
    pub(crate) support: crate::support::SupportUi,
    /// Settings › Account: signed in to zigzag.diy (see `account.rs`).
    pub(crate) account: crate::account::AccountUi,
    /// Settings that follow you between computers (see `sync.rs`).
    pub(crate) sync: crate::sync::Sync,
}

impl Studio {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        paths: Vec<PathBuf>,
        select: Option<usize>,
        mcp_port: Option<u16>,
        inbox: Option<crate::instance::Inbox>,
    ) -> Self {
        crate::theme::install(&cc.egui_ctx);
        // (A script taking pictures of a file shows just that file.)
        let reopen = paths.is_empty() || std::env::var_os("ZIGZAG_CAPTURE").is_none();
        let mut s = Self::with_file(None, None);
        s.load_machines();
        // Kept from now on: what was open comes back, and a file asked for
        // opens on top of it.
        s.session = crate::session::SessionState::in_config();
        s.start_with(&paths, select, reopen);
        // What a later launch hands over wakes the window to open it.
        if let Some(i) = &inbox {
            let ctx = cc.egui_ctx.clone();
            i.on_arrival(move || ctx.request_repaint());
        }
        s.inbox = inbox;
        // And so does a `zigzag://` link's download, when it's done.
        let ctx = cc.egui_ctx.clone();
        crate::link::on_news(move || ctx.request_repaint());
        // A job on the Skitch outlives the app: pick it up too.
        let resume = s.restore_sent() && s.session.resume_skitch;
        s.dock = crate::dock::DockState::load();
        s.palettes = crate::palettes::Palettes::load();
        // (Read after the session's tabs came back, which aren't newly
        // opened; the files this launch asked for are.)
        s.recent = crate::recent::Recent::load();
        for p in &paths {
            if s.tab_with_path(p).is_some() {
                s.recent.note(p);
            }
        }
        s.agent = crate::agent::AgentState::load();
        s.dock_saved = s.dock.clone();
        s.egui_ctx = Some(cc.egui_ctx.clone());
        s.prefs = crate::settings::Prefs::load();
        crate::ui_scale::install(&cc.egui_ctx, s.prefs.ui_size);
        s.apply_prefs();
        s.apply_agent_log();
        // (Not while a script is taking pictures.)
        s.updates_on = std::env::var_os("ZIGZAG_CAPTURE").is_none();
        if s.updates_on {
            s.crash = crate::crash::dir().and_then(|d| crate::crash::unreported(&d));
        }
        s.capture = crate::capture::Capture::from_env();
        // (For screenshots taken by a script: see `capture`.)
        if s.capture.is_some() {
            use crate::settings::Section;
            match std::env::var("ZIGZAG_CAPTURE_SHOW").as_deref() {
                Ok("settings") => s.open_settings(Section::Machines),
                Ok("settings-general") => s.open_settings(Section::General),
                Ok("settings-agent") => s.open_settings(Section::Agent),
                Ok("settings-account") => s.open_settings(Section::Account),
                // Changing the screen name.
                Ok("settings-account-name") => {
                    s.open_settings(Section::Account);
                    s.account.editing = true;
                }
                // Signing in, a code on its way.
                Ok("settings-account-code") => {
                    s.open_settings(Section::Account);
                    s.account.step = crate::account::Step::Code("you@example.com".into());
                }
                Ok("select") => s.select_index(Some(0)),
                Ok("finished") => s.view_tools.stitch_view = canvas::StitchView::Finished,
                Ok("issues") => s.open_issues = true,
                // (A selection box, part way through being dragged out.)
                Ok("marquee") => s.marquee = Some((P::new(-220.0, -120.0), P::new(60.0, 90.0))),
                // The windows about ZigZag itself.
                Ok("about") => s.about = true,
                // The floating Agent panel with its menu open.
                Ok("agent-menu") => {
                    use crate::dock::{PanelId, Place};
                    s.dock.move_panel(PanelId::Agent, Place::Float, None);
                    s.dock.reveal(PanelId::Agent);
                    s.dock_ui.peek_menu = Some(PanelId::Agent);
                }
                // File › Share… on the design.
                Ok("share") => {
                    s.open_share();
                    s.share.from_menu = false;
                }
                // File › Share…: the popover at the left.
                Ok("share-menu") => s.open_share(),
                // Its menus, open.
                Ok(show @ ("share-who" | "share-license" | "share-downloads" | "share-length")) => {
                    s.open_share();
                    s.share.from_menu = false;
                    s.share.peek = Some(match show {
                        "share-who" => "who",
                        "share-license" => "license",
                        "share-length" => "length",
                        _ => "downloads",
                    });
                }
                Ok("share-export") => {
                    s.open_share();
                    s.share.from_menu = false;
                    s.share.tab = crate::share::Tab::Export;
                }
                Ok("crash") => s.crash = Some(std::path::PathBuf::from("crash.txt")),
                // Simplify Design, part way: half the threads, no small details.
                Ok(
                    show
                    @ ("simplify-design" | "simplify-design-similar" | "simplify-design-unite"),
                ) => {
                    s.open_design_dialog();
                    let half = s.doc.threads().len().div_ceil(2).max(1);
                    if let Some(d) = &mut s.layout.design_dialog {
                        d.opt.threads = Some(half);
                        d.opt.min_size_mm = 1.5;
                        d.opt.connect_mm = 2.0;
                        d.opt.unite = match show {
                            "simplify-design-unite" => zigzag::document::Unite::All,
                            "simplify-design-similar" => zigzag::document::Unite::Similar,
                            _ => zigzag::document::Unite::Off,
                        };
                    }
                }
                // An agent at work: on everything, selected (as it is when
                // a prompt is sent with it all selected), or (`agent-one`)
                // on the last object alone.
                Ok(show @ ("agent" | "agent-one")) => {
                    let n = if show == "agent" { usize::MAX } else { 1 };
                    let uids: Vec<usize> =
                        s.doc.shapes.iter().rev().map(|x| x.uid).take(n).collect();
                    s.agent.work.pose(&uids);
                    if show == "agent" {
                        let all: Vec<usize> = (0..s.doc.shapes.len()).collect();
                        s.set_selection(&all);
                    }
                }
                // The Agent panel's slash command menu: the commands, or
                // (`agent-slash-model`) the models after /model.
                Ok(show @ ("agent-slash" | "agent-slash-model")) => {
                    s.dock.reveal(crate::dock::PanelId::Agent);
                    s.agent.prompt = if show == "agent-slash" {
                        "/"
                    } else {
                        "/model "
                    }
                    .into();
                    s.agent.focus = true;
                }
                // Messages written while it works, waiting for its turn to end.
                Ok("agent-queued") => {
                    use crate::agent::Entry;
                    s.dock.reveal(crate::dock::PanelId::Agent);
                    s.agent.log = vec![
                        Entry::You("make the sun satin".into()),
                        Entry::Said("Changing the sun to satin and checking the trims.".into()),
                    ];
                    s.agent.queued = vec![
                        "can you make the surrounding box a little less wide".into(),
                        "and use a darker blue for the ring".into(),
                        "then check it for problems before I sew, and if anything\nlooks off, tell me what you'd change".into(),
                        "one more thing".into(),
                    ];
                    s.agent.start_fake_run();
                }
                // The panel put away: the Agent button's spinner while it
                // works, or its dot for a reply not read yet.
                Ok(away @ ("agent-away-working" | "agent-away-unread")) => {
                    if s.dock.visible(crate::dock::PanelId::Agent) {
                        s.dock.toggle(crate::dock::PanelId::Agent);
                    }
                    if away.ends_with("working") {
                        s.agent.start_fake_run();
                    } else {
                        s.agent.unread = true;
                    }
                }
                // One change on offer: a question and two buttons.
                Ok("agent-choice") => {
                    use crate::agent::{Choice, Entry};
                    s.dock.reveal(crate::dock::PanelId::Agent);
                    s.agent.log = vec![
                        Entry::You("can you clean up the trims".into()),
                        Entry::Said("I joined the sun's stray pieces and sewed the swoosh in one pass: 4 trims now, down from 9.".into()),
                        Entry::Choices {
                            title: "Fewer trims".into(),
                            question: "Let the thread run over the disc, so it sews faster?".into(),
                            choices: vec![
                                Choice {
                                    label: "Yes, do it".into(),
                                    detail: "Cuts the thread once instead of 4 times; a short thread line shows on the ring.".into(),
                                    steps: serde_json::json!([{ "tool": "set_document", "arguments": { "over_sewn": true } }]),
                                    picked: false,
                                },
                                Choice {
                                    label: "Keep it as it is".into(),
                                    detail: String::new(),
                                    steps: serde_json::json!([]),
                                    picked: false,
                                },
                            ],
                            applied: None,
                        },
                        Entry::Done("1 turn · 41 s".into()),
                    ];
                }
                // The Agent panel with a card of choices (`offer_choices`),
                // as an agent leaves one after a review.
                Ok("agent-choices") => {
                    use crate::agent::{Choice, Entry};
                    s.dock.reveal(crate::dock::PanelId::Agent);
                    let set = |k: &str, v: serde_json::Value| serde_json::json!([{ "tool": "set_document", "arguments": { k: v } }]);
                    s.agent.log = vec![
                        Entry::You("can you clean up the trims".into()),
                        Entry::Said("I joined the sun's stray pieces and sewed the swoosh in one pass. The review found two more ways to cut trims, but each changes how the badge looks a little, so they're yours to choose.".into()),
                        Entry::Choices {
                            title: "Fewer trims".into(),
                            question: "These make the badge quicker to sew, but each changes the look a little. Which should I do?".into(),
                            choices: vec![
                                Choice {
                                    label: "Let the thread run over the disc".into(),
                                    detail: "Cuts the thread once instead of 4 times; a short thread line shows on the ring.".into(),
                                    steps: set("over_sewn", serde_json::json!(true)),
                                    picked: false,
                                },
                                Choice {
                                    label: "Stitch across tiny gaps".into(),
                                    detail: "One fewer cut; two tiny stitches show near the sun.".into(),
                                    steps: set("connect_mm", serde_json::json!(3.0)),
                                    picked: false,
                                },
                                Choice {
                                    label: "Make the swoosh smooth and shiny".into(),
                                    detail: "Long side-to-side stitches that catch the light; same sewing time.".into(),
                                    steps: serde_json::json!([{ "tool": "set_object", "arguments": { "object": "swoosh", "kind": "satin" } }]),
                                    picked: false,
                                },
                                Choice {
                                    label: "Do all of these".into(),
                                    detail: String::new(),
                                    steps: serde_json::json!([]),
                                    picked: false,
                                },
                                Choice {
                                    label: "Keep it as it is".into(),
                                    detail: String::new(),
                                    steps: serde_json::json!([]),
                                    picked: false,
                                },
                            ],
                            applied: None,
                        },
                        Entry::Done("1 turn · 48 s".into()),
                    ];
                }
                // (The update window, offering a release that isn't out.)
                Ok("update") => {
                    let mut v = crate::update::this_version();
                    v[2] += 1;
                    s.updater
                        .show(crate::update::Status::Available(crate::update::Release {
                            version: v,
                            notes: std::env::var("ZIGZAG_CAPTURE_NOTES")
                                .ok()
                                .and_then(|f| std::fs::read_to_string(f).ok())
                                .unwrap_or_default(),
                            page: crate::update::DOWNLOAD_PAGE.into(),
                            asset: Some(crate::update::Asset {
                                name: "ZigZag.dmg".into(),
                                url: String::new(),
                                size: 25_000_000,
                            }),
                            sums: None,
                        }));
                    s.updater.open = true;
                }
                // (The machine window, on a simulated machine.)
                Ok("skitch") => {
                    s.machine.open = true;
                    s.machine.connect(true, &cc.egui_ctx);
                }
                _ => {}
            }
        }
        if std::env::var_os("TL_NO_GPU").is_none()
            && let Some(gl) = cc.gl.clone()
        {
            match crate::gpu::StitchGpu::new(gl) {
                Ok(g) => s.gpu = Some(std::cell::RefCell::new(g)),
                Err(e) => s.status = format!("Stitches drawn by the CPU ({e}).",),
            }
        }
        if resume && !s.machine.open {
            // Reopens the Skitch window, which reconnects; once the machine
            // reports the design, its progress shows on it again.
            s.toggle_machine_window();
            let name = s
                .machine
                .sent
                .as_ref()
                .map(|x| x.design.name.clone())
                .unwrap_or_default();
            s.status = format!("{} · Picking up the job on the Skitch: {name}.", s.status);
        }
        #[cfg(target_os = "macos")]
        match crate::native_menu::NativeMenu::new(cc.egui_ctx.clone(), &s) {
            Ok(m) => s.native_menu = Some(m),
            Err(e) => s.status = format!("Menu bar unavailable: {e}"),
        }
        s.mcp_ui.port = mcp_port;
        if let Some(port) = mcp_port {
            let ctx = cc.egui_ctx.clone();
            // (Where to connect, and who has, is under the MCP chip in the
            // status bar.)
            match crate::mcp::start(
                port,
                crate::tools::tool_specs(),
                crate::tools::INSTRUCTIONS.into(),
                move || ctx.request_repaint(),
            ) {
                Ok(server) => s.mcp = Some(server),
                Err(e) => {
                    s.status = format!(
                        "{} · MCP server couldn't start on port {port}: {e}",
                        s.status
                    );
                    s.mcp_ui.start_error = Some(e.to_string());
                }
            }
        }
        s
    }

    /// Construct without an eframe context (used by tests).
    pub fn with_file(path: Option<PathBuf>, select: Option<usize>) -> Self {
        let doc = Document::empty();
        let mut s = Studio {
            stable: doc.clone(),
            doc,
            design: Design::default(),
            issues: Vec::new(),
            deleted_names: Vec::new(),
            route_edit: None,
            route_drag: None,
            route_active: None,
            what_ifs: Default::default(),
            agent_set: Default::default(),
            person_choosing: false,
            names: Vec::new(),
            dirty: true,
            plan_ms: 0.0,
            modified: false,
            selected: None,
            hovered: None,
            view: View::default(),
            canvas_rect: Rect::NOTHING,
            fit_pending: true,
            tool: Tool::Select,
            angle_drag: None,
            drag: None,
            panning: false,
            marquee: None,
            wheel: false,
            space_pan: None,
            layout: Default::default(),
            path_edit: Default::default(),
            shapes: Default::default(),
            brush: Default::default(),
            trace: None,
            trace_source: None,
            retrace_job: None,
            ref_preview: Default::default(),
            snap: Default::default(),
            cursor: Default::default(),
            flyouts: Default::default(),
            gesture: Default::default(),
            palettes: Default::default(),
            recent: Default::default(),
            machines: Default::default(),
            prefs: Default::default(),
            settings_ui: Default::default(),
            picker: None,
            picker_for: None,
            agent: Default::default(),
            review: Default::default(),
            hud_lift: 0.0,
            open_issues: false,
            replans: 0,
            plan_cut: false,
            backing: None,
            plan_cache: Default::default(),
            batching: false,
            planner: Default::default(),
            mcp_waiting: None,
            menu_synced: f64::NEG_INFINITY,
            stitch_mesh: Default::default(),
            gpu: None,
            capture: None,
            bounds_memo: Default::default(),
            satin_memo: Default::default(),
            lettering: Default::default(),
            font_store: Default::default(),
            view_tools: Default::default(),
            dock: Default::default(),
            dock_saved: Default::default(),
            dock_ui: Default::default(),
            native_menu: None,
            bridges_peek: None,
            hoop_custom: false,
            renaming: None,
            player: None,
            playing: false,
            speed: 400.0,
            player_acc: 0.0,
            undo: Vec::new(),
            redo: Vec::new(),
            editing: false,
            pending_history: None,
            file_dialog: None,
            emb_export: None,
            status: "Open an SVG (or drop one on the window).".into(),
            title: String::new(),
            mcp: None,
            mcp_ui: Default::default(),
            agent_log: Default::default(),
            updater: Default::default(),
            updates_on: false,
            crash: None,
            about: false,
            ui_scale: Default::default(),
            egui_ctx: None,
            machine: Default::default(),
            sew_mesh: Default::default(),
            limited_mesh: Default::default(),
            preview_sewn_mesh: Default::default(),
            preview_mesh: Default::default(),
            session: Default::default(),
            tabs: Default::default(),
            density: Default::default(),
            inbox: None,
            focus_again: false,
            share: Default::default(),
            support: Default::default(),
            account: Default::default(),
            sync: Default::default(),
        };
        if let Some(p) = path {
            s.load(&p);
        }
        if let Some(i) = select.filter(|&i| i < s.doc.shapes.len()) {
            s.select_index(Some(i));
        }
        s.replan();
        s
    }

    pub fn load(&mut self, path: &Path) {
        if path
            .extension()
            .is_some_and(|e| zigzag::trace::is_image(&e.to_string_lossy()))
        {
            self.open_image(path, crate::trace_ui::Target::Open);
            return;
        }
        // Open in another tab already: that one comes forward.
        if let Some(i) = self.tab_with_path(path)
            && i != self.active_tab()
        {
            self.switch_tab(i);
            self.recent.note(path);
            self.status = format!("{} is open in this tab.", path.display());
            return;
        }
        match Document::open(path) {
            Ok(doc) => {
                let n = doc.shapes.len();
                if !self.open_document(doc) {
                    self.status = format!(
                        "{} is already open, with unsaved changes (kept).",
                        path.display()
                    );
                    return;
                }
                self.recent.note(path);
                self.status = format!("Opened {} ({n} objects).", path.display());
                // Artwork too big for the hoop is scaled down to fit (one
                // undo step). Stitch files keep their size.
                let svg = path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
                if svg && let Some(s) = self.fit_to_hoop(true) {
                    self.status = format!(
                        "Opened {}. It was bigger than the hoop, so it's scaled to {:.0}%. Undo puts it back to full size.",
                        path.display(),
                        s * 100.0
                    );
                }
            }
            Err(e) => self.status = format!("Couldn't open {}: {e:#}", path.display()),
        }
    }

    /// Replace the whole document (open, new). Clears history.
    pub fn set_document(&mut self, doc: Document) {
        self.hoop_custom = false;
        self.trace_source = None;
        // (A point drag was on the document this replaces.)
        self.path_edit.drag = None;
        self.doc = doc;
        self.stable = self.doc.clone();
        self.selected = None;
        self.layout.multi.clear();
        // Which groups are open in Layers was the last document's.
        self.layout.expanded.clear();
        self.layout.open_runs.clear();
        self.open_lone_groups();
        self.drag = None;
        self.backing = None;
        // (And what a tool was part way through was on it too.)
        self.view_tools.curve = Default::default();
        self.view_tools.lasso.clear();
        self.view_tools.build.cancel();
        self.undo.clear();
        self.redo.clear();
        self.player = None;
        self.playing = false;
        self.dirty = true;
        self.fit_pending = true;
        self.modified = false;
        // A document opened into this tab: its own chats are looked for
        // (unless a conversation is already under way here).
        if self.agent.log.is_empty() && !self.agent.running() {
            self.agent.forget_document();
        }
        // Lettering in fonts that aren't here: downloaded, or said so.
        self.check_document_fonts();
    }

    /// The plan shown is of the document as it is now.
    pub(crate) fn plan_is_current(&self) -> bool {
        !self.dirty && !self.planner.pending && !self.plan_cut
    }

    pub fn replan(&mut self) {
        let t = Instant::now();
        // An internal error planning (a panic on some odd geometry) keeps
        // the last plan on screen and says so, rather than ending the app
        // (and then again on the next launch, when the document comes back).
        let minimal_trims = self.prefs.minimal_trims;
        let planned = zigzag::design::caught(|| {
            let opt = self.doc.plan_options();
            let design = crate::planner::plan_design(
                &self.doc.name,
                &self.doc.shapes,
                &opt,
                minimal_trims,
                &mut self.plan_cache,
            );
            let issues = checks::check(&self.doc.shapes, &design, &opt, Some(self.hoop_dims()));
            (design, issues)
        });
        match planned {
            Ok((design, issues)) => {
                let was = self.design.stitch_count();
                self.design = design;
                self.issues = issues;
                self.follow_plan(was);
            }
            Err(e) => {
                self.status = format!(
                    "Couldn't update the stitches ({}); showing the last plan.",
                    crate::planner::panic_text(&e)
                );
                self.dirty = false;
                self.planner.superseded();
                return;
            }
        }
        self.plan_ms = t.elapsed().as_secs_f64() * 1000.0;
        self.replans += 1;
        self.plan_cut = false;
        self.hide_planned_text();
        // A slow plan sends the next ones to the worker; one made here
        // supersedes any still out.
        self.planner.took(self.plan_ms);
        self.planner.superseded();
        self.names = self.doc.object_names();
        self.dirty = false;
    }

    /// The stitch position after a new plan, whose last had `was`
    /// stitches. Played to the end, it stays at the end, so stitches the
    /// edit added (a paste, a duplicate) show; part way through, it stays
    /// where it is, or goes to the end if the plan is now shorter than that.
    pub(crate) fn follow_plan(&mut self, was: usize) {
        let now = self.design.stitch_count();
        self.player = self.player.filter(|&p| p < was && p < now);
    }

    fn snapshot(&self) -> Snap {
        snapshot_of(&self.doc)
    }

    /// Draw a design's stitches: on the GPU, or by the painter (tests, or
    /// a GL context that can't). `slot` and `generation`: see
    /// [`crate::gpu::StitchGpu::draw`].
    fn paint_stitches(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        d: &Design,
        opt: &DrawOptions,
        slot: usize,
        generation: u64,
    ) -> Option<Pos2> {
        self.paint_stitches_in(painter, rect, &self.view, d, opt, slot, generation)
    }

    /// [`Studio::paint_stitches`] through any view. Slots from 2 are the
    /// panes of a comparison (see `review`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_stitches_in(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        view: &crate::canvas::View,
        d: &Design,
        opt: &DrawOptions,
        slot: usize,
        generation: u64,
    ) -> Option<Pos2> {
        if let Some(gpu) = &self.gpu
            && self.view_tools.gpu_stitches
            && opt.view != canvas::StitchView::Finished
        {
            return gpu
                .borrow_mut()
                .draw(painter, rect, view, d, opt, slot, generation);
        }
        if slot >= 2 && opt.limit == usize::MAX {
            let mut panes = self.review.meshes.borrow_mut();
            if panes.len() <= slot - 2 {
                panes.resize_with(slot - 1, || None);
            }
            return canvas::draw_design_cached(
                painter,
                rect,
                view,
                d,
                opt,
                generation,
                &mut panes[slot - 2],
            );
        }
        let cache = if opt.limit != usize::MAX {
            // The player, or what's sewn so far: kept apart from the whole
            // design's meshes, which are drawn in the same frame.
            &self.limited_mesh
        } else if slot == 0 {
            &self.stitch_mesh
        } else {
            &self.sew_mesh
        };
        canvas::draw_design_cached(
            painter,
            rect,
            view,
            d,
            opt,
            generation,
            &mut cache.borrow_mut(),
        )
    }

    /// Object `i` is the text being typed on the canvas.
    pub(crate) fn typing_into(&self, i: usize) -> bool {
        match (&self.lettering.typing, self.doc.shapes.get(i)) {
            (Some(t), Some(s)) => t.uid == s.uid,
            _ => false,
        }
    }

    /// Take the stitches of the objects at `indices` (as the plan on show
    /// numbers them) out of it, there and then: something deleted, or text
    /// with every letter typed away, is gone from the canvas in the frame
    /// it goes, not when the next plan arrives (a frame later; longer
    /// when planning is the worker's, or the computer is busy).
    pub(crate) fn drop_planned(&mut self, indices: &[usize]) {
        if self.design.drop_shapes(indices) {
            self.replans += 1;
            self.plan_cut = true;
        }
    }

    /// [`Studio::drop_planned`] for the objects of `before` (the document
    /// the plan on show was made of) that the document no longer has.
    pub(crate) fn drop_planned_gone(&mut self, before: &Document) {
        if before.shapes.len() != self.design.per_shape.len() {
            return;
        }
        let still: std::collections::HashSet<usize> =
            self.doc.shapes.iter().map(|s| s.uid).collect();
        let gone: Vec<usize> = (0..before.shapes.len())
            .filter(|&i| !still.contains(&before.shapes[i].uid))
            .collect();
        self.drop_planned(&gone);
    }

    /// Move the planned stitches of the blocks made only of `indices` by
    /// `m`, as a stand-in until they're planned again (a drop while the
    /// worker is still planning: the stitches stay with their objects).
    pub(crate) fn shift_planned(&mut self, indices: &[usize], m: zigzag::geom::Affine) {
        let mut any = false;
        for (k, blk) in self.design.blocks.iter_mut().enumerate() {
            let shapes = self
                .design
                .block_shapes
                .get(k)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if shapes.is_empty() || !shapes.iter().all(|i| indices.contains(i)) {
                continue;
            }
            for r in &mut blk.runs {
                for p in &mut r.pts {
                    *p = zigzag::geom::affine_apply(m, *p);
                }
            }
            any = true;
        }
        if any {
            self.replans += 1;
        }
    }

    /// The current plan's bounds (units): measured once per plan, not every
    /// frame (a scan of every stitch).
    pub(crate) fn design_bounds(&self) -> Bounds {
        if let Some((plan, b)) = self.bounds_memo.get()
            && plan == self.replans
        {
            return b;
        }
        let b = self.design.bounds();
        self.bounds_memo.set(Some((self.replans, b)));
        b
    }

    /// Keep `doc` as an undo step. The history keeps the last [`UNDO_STEPS`]
    /// (each is a whole document: half a megabyte for a traced logo).
    pub(crate) fn push_undo(&mut self, doc: Document) {
        self.undo.push(doc);
        // (A batch counts on its steps' places in the history: trimmed after.)
        if !self.batching && self.undo.len() > UNDO_STEPS {
            let extra = self.undo.len() - UNDO_STEPS;
            self.undo.drain(..extra);
        }
    }

    /// Apply a structural change (add, delete, replace…) as one undo step.
    pub fn structural(
        &mut self,
        f: impl FnOnce(&mut Document) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        // (An edit made under a corner drag ends the drag: the undo step
        // keeps the shapes as they are in the file, not as the drag shows.)
        self.cancel_point_drag();
        let before = self.doc.clone();
        match f(&mut self.doc) {
            Ok(()) => {
                self.drop_planned_gone(&before);
                self.push_undo(before);
                self.redo.clear();
                self.stable = self.doc.clone();
                self.dirty = true;
                self.modified = true;
                Ok(())
            }
            Err(e) => {
                self.doc = before;
                Err(e)
            }
        }
    }

    pub fn apply_history(&mut self, h: History) -> bool {
        // (A corner being rounded shows in the shapes; the document kept
        // for the way back is the one without that.)
        self.cancel_point_drag();
        let from = match h {
            History::Undo => &mut self.undo,
            History::Redo => &mut self.redo,
        };
        let Some(doc) = from.pop() else { return false };
        let before = std::mem::replace(&mut self.doc, doc);
        // (What the step takes away is off the canvas at once.)
        self.drop_planned_gone(&before);
        match h {
            History::Undo => self.redo.push(before),
            History::Redo => self.undo.push(before),
        }
        self.stable = self.doc.clone();
        if self.sel_index().is_none() {
            self.selected = None;
        }
        self.dirty = true;
        self.modified = true;
        self.status = match h {
            History::Undo => "Undone.".into(),
            History::Redo => "Redone.".into(),
        };
        true
    }

    pub fn sel_index(&self) -> Option<usize> {
        self.selected
            .and_then(|uid| self.doc.shapes.iter().position(|s| s.uid == uid))
    }

    pub fn select_index(&mut self, i: Option<usize>) {
        self.selected = i.and_then(|i| self.doc.shapes.get(i)).map(|s| s.uid);
    }

    /// Show lengths in `u` (View › Units).
    pub fn set_units(&mut self, u: crate::units::Unit) {
        self.dock.units = u;
        crate::units::set_current(u);
        self.status = format!("Showing lengths in {}.", u.label().to_lowercase());
    }

    /// The density map of the current plan, worked out once per plan.
    pub(crate) fn density_map(&self) -> std::rc::Rc<crate::density::DensityMap> {
        let mut slot = self.density.borrow_mut();
        if let Some((k, m)) = slot.as_ref()
            && *k == self.replans
        {
            return m.clone();
        }
        let m = std::rc::Rc::new(crate::density::DensityMap::of(&self.design));
        *slot = Some((self.replans, m.clone()));
        m
    }

    /// Number each object at its center, in sewing order (View › Sewing
    /// Order), like Ink/Stitch's stacking-order labels.
    fn draw_order_labels(&self, painter: &egui::Painter, rect: Rect) {
        let p = crate::theme::pal(painter.ctx());
        let font = egui::FontId::proportional(11.0);
        // Objects with the same center (a ring round a disc) would hide
        // each other's numbers: later ones step down.
        let mut placed: Vec<Rect> = Vec::new();
        for (k, &i) in self.design.sew_order.iter().enumerate() {
            let Some(s) = self.doc.shapes.get(i) else {
                continue;
            };
            if s.params.kind == Some(zigzag::params::Kind::Skip)
                || self.design.per_shape.get(i).copied().unwrap_or(0) == 0
            {
                continue;
            }
            let at = self.view.to_screen(rect, shape_bounds(s).center());
            if !rect.contains(at) {
                continue;
            }
            let g = painter.layout_no_wrap((k + 1).to_string(), font.clone(), Color32::WHITE);
            let size = Vec2::new(g.size().x.max(g.size().y) + 8.0, g.size().y + 4.0);
            let mut r = Rect::from_center_size(at, size);
            while placed.iter().any(|q| q.intersects(r)) {
                r = r.translate(Vec2::new(0.0, size.y + 2.0));
            }
            placed.push(r);
            painter.rect_filled(r, size.y / 2.0, p.accent);
            painter.galley(r.min + (size - g.size()) / 2.0, g, Color32::WHITE);
        }
    }

    pub fn request_fit(&mut self) {
        self.fit_pending = true;
    }

    pub fn hoop_dims(&self) -> (f64, f64) {
        self.doc.settings.hoop
    }

    /// The hoop's name: a standard hoop's, one of the machine's by its
    /// size and the machine, or a custom one's size.
    pub fn hoop_label(&self) -> String {
        let (w, h) = self.doc.settings.hoop;
        let size = || crate::units::fmt_size(w * 10.0, h * 10.0);
        match (standard_hoop((w, h)), self.machine()) {
            (Some(x), _) => x.1.to_string(),
            (None, Some(p)) if p.has_hoop((w, h)) => format!("{} · {}", size(), p.name),
            _ => format!("Custom · {}", size()),
        }
    }

    pub(crate) fn design_over_hoop(&self) -> bool {
        self.issues
            .iter()
            .any(|i| i.shape.is_none() && i.level == Level::Error)
    }

    /// Save the document; false if it couldn't be written (the status says why).
    pub fn save(&mut self, path: Option<&Path>) -> bool {
        // (What's kept as saved is the document, not a corner drag's preview.)
        self.cancel_point_drag();
        match self.doc.save(path) {
            Ok(p) => {
                self.recent.note(&p);
                self.stable = self.doc.clone();
                self.modified = false;
                self.status = format!(
                    "Saved {} (settings are stored in the object names)",
                    p.display()
                );
                self.dirty = true;
                true
            }
            Err(e) => {
                self.status = format!("Couldn't save: {e:#}");
                false
            }
        }
    }

    pub(crate) fn save_as_dialog(&mut self) {
        let name = format!(
            "{}.svg",
            if self.doc.name.is_empty() {
                "design"
            } else {
                &self.doc.name
            }
        );
        let req = crate::file_dialog::Request::save()
            .filter("SVG", &["svg"])
            .file_name(name)
            .directory(self.doc_dir());
        self.file_dialog(req, crate::file_dialog::Then::SaveAs);
    }

    /// The open document's folder, where its panels start.
    pub(crate) fn doc_dir(&self) -> Option<PathBuf> {
        self.doc
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
    }

    pub fn export_to(&mut self, ext: &str, path: &Path) -> anyhow::Result<()> {
        self.plan_now();
        let bytes = if ext == "html" {
            self.worksheet_html()?.into_bytes()
        } else {
            zigzag::formats::write_format_with(
                &self.design,
                ext,
                &self.doc.settings.export_options(),
            )?
        };
        std::fs::write(path, bytes)?;
        Ok(())
    }

    /// File › Print Worksheet: write the worksheet where temporary files go
    /// and open it in the browser, whose Print button (or the browser's own
    /// print) prints it or saves it as a PDF.
    pub(crate) fn print_worksheet(&mut self) {
        self.plan_now();
        let name: String = match self.doc.name.as_str() {
            "" => "design".into(),
            n => n
                .chars()
                .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                .collect(),
        };
        let path = std::env::temp_dir()
            .join("zigzag-worksheets")
            .join(format!("{name}.html"));
        let written = self.worksheet_html().and_then(|html| {
            std::fs::create_dir_all(path.parent().expect("a folder"))?;
            std::fs::write(&path, html)?;
            Ok(())
        });
        self.status = match written {
            Ok(()) => {
                crate::sew::open_url(&path.to_string_lossy());
                "Opened the worksheet in your browser to print".into()
            }
            Err(e) => format!("Couldn't make the worksheet: {e}"),
        };
    }

    pub(crate) fn export_dialog(&mut self, ext: &'static str) {
        let default = format!(
            "{}.{ext}",
            if self.doc.name.is_empty() {
                "design"
            } else {
                &self.doc.name
            }
        );
        let req = crate::file_dialog::Request::save()
            .filter(ext.to_uppercase(), &[ext])
            .file_name(default)
            .directory(self.doc_dir());
        self.file_dialog(req, crate::file_dialog::Then::Export(ext));
    }

    /// Set the stitch type of every selected object that can take it.
    pub fn set_kind_selected(&mut self, kind: Kind) {
        // (Not an outline selected along with its shape: its stitch type is
        // its own.)
        let idx: Vec<usize> = self
            .subjects()
            .into_iter()
            .filter(|&i| {
                let s = &self.doc.shapes[i];
                s.params.kind != Some(kind) && allowed_kinds(s).contains(&kind)
            })
            .collect();
        if idx.is_empty() {
            return;
        }
        // An edit of its own (undo step, unsaved, re-planned) wherever it's
        // called from: a key or the menu bar runs outside the frame's own
        // tracking of edits made in the panels.
        let _ = self.structural(|d| {
            for i in idx {
                d.shapes[i].params.kind = Some(kind);
            }
            Ok(())
        });
    }

    /// Edit › Paste Stitch Settings: the copied object's stitch type and
    /// settings onto the selection. Each object keeps its own thread, order
    /// and start/end points.
    pub fn paste_settings(&mut self) {
        let Some(src) = self.layout.settings_clip.clone() else {
            return;
        };
        // (Not onto an outline selected along with its shape: its settings
        // are its own.)
        let idx = self.subjects();
        if idx.is_empty() {
            return;
        }
        let mut n = 0;
        let _ = self.structural(|d| {
            for &i in &idx {
                give_settings(&mut d.shapes[i], &src);
                n += 1;
            }
            Ok(())
        });
        self.status = format!("Pasted stitch settings onto {n} object(s).");
    }

    /// Edit › Select Same Stitch Type.
    pub fn select_same_kind(&mut self) {
        let Some(i) = self.sel_index() else { return };
        let kind = self.doc.shapes[i].params.kind.unwrap_or(Kind::Fill);
        let same: Vec<usize> = (0..self.doc.shapes.len())
            .filter(|&j| self.doc.shapes[j].params.kind.unwrap_or(Kind::Fill) == kind)
            .collect();
        let n = same.len();
        self.set_selection(&same);
        self.status = format!(
            "{n} {} object(s) selected.",
            crate::widgets::kind_name(kind).to_lowercase()
        );
    }

    /// Object › Path › Reverse Direction: each selected path the other way
    /// round, so a satin or run sews from its other end.
    pub fn reverse_paths(&mut self) {
        let idx = self.sel_indices();
        if idx.is_empty() {
            return;
        }
        let r = self.structural(|d| {
            d.edit_paths_with(&idx, |p| {
                Some(p.iter().map(zigzag::bezier::reversed).collect())
            })?;
            Ok(())
        });
        self.status = match r {
            Ok(()) => "Reversed: it sews from the other end now.".into(),
            Err(e) => format!("Couldn't reverse: {e:#}"),
        };
    }

    /// Where the objects with these uids are among the objects now.
    pub(crate) fn uid_indices(&self, uids: &[usize]) -> Vec<usize> {
        (0..self.doc.shapes.len())
            .filter(|&i| uids.contains(&self.doc.shapes[i].uid))
            .collect()
    }

    /// The objects with `uids` moved to just before the one with uid
    /// `before` (none: to the end) in `d`'s sewing order, keeping their own
    /// order among themselves.
    pub(crate) fn reorder(d: &mut Document, uids: &[usize], before: Option<usize>) {
        let (moving, stays): (Vec<_>, Vec<_>) = std::mem::take(&mut d.shapes)
            .into_iter()
            .partition(|s| uids.contains(&s.uid));
        let at = before
            .and_then(|u| stays.iter().position(|s| s.uid == u))
            .unwrap_or(stays.len());
        let mut stays = stays;
        let rest = stays.split_off(at);
        d.shapes = stays.into_iter().chain(moving).chain(rest).collect();
    }

    /// Layers dropped in the Layers list: the objects at `moving` put into
    /// the group `group` (None: out of every group) and sewn just before
    /// the one at `before` (past the last: at the end). One undo step.
    /// False when nothing came of it.
    pub(crate) fn drop_layers(
        &mut self,
        moving: &[usize],
        before: usize,
        group: Option<&str>,
    ) -> bool {
        let uids: Vec<usize> = moving
            .iter()
            .filter_map(|&i| self.doc.shapes.get(i))
            .map(|s| s.uid)
            .collect();
        // (The first that isn't moving, from there on: where they go.)
        let before = (before..self.doc.shapes.len())
            .find(|i| !moving.contains(i))
            .map(|i| self.doc.shapes[i].uid);
        let label = match moving {
            [i] => self.names.get(*i).cloned().unwrap_or_default(),
            many => format!("{} layers", many.len()),
        };
        let moving = moving.to_vec();
        let done = self.structural(|d| {
            d.regroup(&moving, group)?;
            Self::reorder(d, &uids, before);
            Ok(())
        });
        match done {
            Ok(()) => {
                self.status = match group {
                    Some(g) => format!("Moved {label} into {}.", self.group_label(g)),
                    None => format!("Moved {label} out of its group."),
                };
                true
            }
            Err(e) => {
                self.status = format!("Couldn't move {label}: {e}");
                false
            }
        }
    }

    /// Object › Group: the selected objects made one group, sewn together
    /// where the last of them is.
    pub fn group_selected(&mut self) {
        let sel = self.sel_indices();
        if self.subjects().len() < 2 {
            self.status = "Select two or more layers to group.".into();
            return;
        }
        let uids: Vec<usize> = sel.iter().map(|&i| self.doc.shapes[i].uid).collect();
        let last = sel.iter().copied().max().unwrap_or(0);
        let before = self.doc.shapes.get(last + 1).map(|s| s.uid);
        let mut made = None;
        let done = self.structural(|d| {
            made = Some(d.group(&sel)?);
            Self::reorder(d, &uids, before);
            Ok(())
        });
        match done {
            Ok(()) => {
                // (Shown shut, as one thing, and selected as that.)
                let members = made.map(|g| self.group_members(&g)).unwrap_or_default();
                self.set_selection(&members);
                self.status = format!("Grouped {} layers.", members.len());
            }
            Err(e) => self.status = format!("Couldn't group: {e}"),
        }
    }

    /// Object › Ungroup: the selected objects taken out of the group each
    /// is in (a group left empty is gone).
    pub fn ungroup_selected(&mut self) {
        let sel = self.sel_indices();
        let uids: Vec<usize> = sel.iter().map(|&i| self.doc.shapes[i].uid).collect();
        let mut out = 0;
        let done = self.structural(|d| {
            out = d.ungroup(&sel)?;
            if out == 0 {
                anyhow::bail!("nothing selected is in a group");
            }
            Ok(())
        });
        match done {
            Ok(()) => {
                let now = self.uid_indices(&uids);
                self.set_selection(&now);
                self.status = format!(
                    "Took {out} {} out of {} group.",
                    if out == 1 { "layer" } else { "layers" },
                    if out == 1 { "its" } else { "their" }
                );
            }
            Err(e) => self.status = format!("Couldn't ungroup: {e}"),
        }
    }

    /// Move the objects at `moving` to just before the one at `before`
    /// (as they're numbered now; past the last: to the end) in the sewing
    /// order, keeping their own order among themselves. One undo step;
    /// nothing, and false, when that's where they are already.
    pub(crate) fn move_layers(&mut self, moving: &[usize], before: usize) -> bool {
        let n = self.doc.shapes.len();
        let mut moving: Vec<usize> = moving.iter().copied().filter(|i| *i < n).collect();
        moving.sort_unstable();
        moving.dedup();
        if moving.is_empty() {
            return false;
        }
        let before = before.min(n);
        let stays = |i: &usize| !moving.contains(i);
        let mut order: Vec<usize> = (0..before).filter(stays).collect();
        order.extend(&moving);
        order.extend((before..n).filter(stays));
        if order.iter().enumerate().all(|(k, i)| k == *i) {
            return false;
        }
        let label = match moving.as_slice() {
            [i] => self.names.get(*i).cloned().unwrap_or_default(),
            many => format!("{} layers", many.len()),
        };
        let done = self.structural(|d| {
            let mut old: Vec<Option<zigzag::svg::Shape>> = std::mem::take(&mut d.shapes)
                .into_iter()
                .map(Some)
                .collect();
            d.shapes = order.iter().filter_map(|&i| old[i].take()).collect();
            Ok(())
        });
        if done.is_ok() {
            self.status = format!("Moved {label} in the sewing order.");
        }
        done.is_ok()
    }

    pub(crate) fn move_selected(&mut self, delta: isize) {
        if let Some(i) = self.sel_index() {
            let j = i as isize + delta;
            if j >= 0 && (j as usize) < self.doc.shapes.len() {
                let _ = self.structural(|d| {
                    d.shapes.swap(i, j as usize);
                    Ok(())
                });
            }
        }
    }

    /// Add a file's artwork to the document (Illustrator's Place): an SVG,
    /// an image to trace, or a machine file, whose stitches come in as
    /// manual-stitch objects at the size they were digitized.
    pub fn place_svg(&mut self, path: &Path) {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if zigzag::trace::is_image(&ext) {
            self.open_image(path, crate::trace_ui::Target::Place);
            return;
        }
        if zigzag::formats::READABLE_FORMATS.contains(&ext.as_str()) {
            self.place_stitches(path, &ext);
            return;
        }
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                self.status = format!("Couldn't read {}: {e}", path.display());
                return;
            }
        };
        let mut added = Vec::new();
        match self.structural(|d| {
            added = d.add_svg(&text, zigzag::document::Placement::default())?;
            Ok(())
        }) {
            Ok(()) => {
                self.set_selection(&added);
                self.status = format!("Placed {} ({} objects).", path.display(), added.len());
                if let Some(s) = self.fit_to_hoop(true) {
                    self.status = format!(
                        "Placed {}. It was bigger than the hoop, so it's scaled to {:.0}%. Undo puts it back to full size.",
                        path.display(),
                        s * 100.0
                    );
                }
            }
            Err(e) => self.status = format!("Couldn't place {}: {e:#}", path.display()),
        }
    }
}

impl Studio {
    /// Place a machine file: its stitches come in as manual stitches at the
    /// size they were digitized (scaled, they'd be longer or shorter than
    /// they were made to be), in one group named after the file, selected.
    fn place_stitches(&mut self, path: &Path, ext: &str) {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                self.status = format!("Couldn't read {}: {e}", path.display());
                return;
            }
        };
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut added = Vec::new();
        match self.structural(|d| {
            added =
                d.place_stitch_file(&bytes, ext, &name, zigzag::document::Placement::default())?;
            Ok(())
        }) {
            Ok(()) => {
                self.set_selection(&added);
                self.status = format!("Placed {} ({} objects).", path.display(), added.len());
            }
            // (Not a file of the kind its name says, or one with no stitches.)
            Err(e) => self.status = format!("Couldn't read {}: {e:#}", path.display()),
        }
    }
}

impl eframe::App for Studio {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_file_dialog();
        self.poll_emb_export();
        if let Some(c) = &mut self.capture {
            c.frame(ctx);
        }
        let calls_done = self.handle_mcp(Some(ctx));
        let handed_done = self.take_handed_over(ctx);
        if !(calls_done && handed_done) {
            // Calls (or files from another launch) may be waiting on a
            // gesture or a dialog: look again soon (their arrival was the
            // only wake-up).
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if let Some(mut m) = self.native_menu.take() {
            for a in m.poll() {
                if !self.previewing() {
                    self.run_action(a);
                }
            }
            // The menu bar's enabled / checked states, ten times a second at
            // most (not every frame: each item asks about the selection).
            let now = ctx.input(|i| i.time);
            if now - self.menu_synced >= 0.1 || now < self.menu_synced {
                // While typing (a field, or text on the canvas), the Edit
                // menu's keys belong to the text.
                let typing = ctx.egui_wants_keyboard_input() || self.lettering.typing.is_some();
                m.sync(self, typing);
                self.menu_synced = now;
            }
            self.native_menu = Some(m);
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        immediate_scrolling(&mut raw_input.events);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // A launch from now on opens a window of its own once this one is
        // gone, rather than handing it files that would never open.
        if let Some(i) = &self.inbox {
            i.close();
        }
        // Agents still working stop with the app (they'd go on editing
        // nothing, holding their chats).
        self.agent.stop();
        for t in &mut self.tabs.list {
            if t.chat.running() {
                self.agent.stop_parked(&mut t.chat);
            }
        }
        // Quitting from the menu bar ends the app without a closing frame.
        self.flush_session();
        if let Some(g) = &self.gpu {
            g.borrow_mut().destroy();
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        crate::app_icon::sync(ui.ctx());
        crate::lights::sync(crate::chrome::TITLEBAR_H);
        crate::profile::whole_frame(frame.info().cpu_usage);
        self.frame(ui);
        // A copy from a panel button, this frame.
        self.flush_system_clipboard(ui.ctx());
        if crate::profile::enabled() {
            // Profiling: frame after frame, for steady readings.
            ui.ctx().request_repaint();
        }
    }
}

/// An MCP call made, its answer waiting for the worker's plan (see
/// [`Studio::handle_mcp`]): the answer so far, the design problems before
/// it, and the document it was made in.
pub(crate) struct WaitingCall {
    call: crate::mcp::Call,
    at: Instant,
    result: crate::mcp::ToolResult,
    before: Vec<(Option<String>, String)>,
    tab: usize,
    rec: u32,
}

impl Studio {
    /// Answer queued MCP tool calls (on the UI thread, between frames).
    /// False when they have to wait.
    ///
    /// With `ctx` (the app; tests may pass none), a big design's edit
    /// asked for a short answer is made here and its stitches planned on
    /// the worker, as the person's own edits are: the answer goes once the
    /// plan is back (it says what the edit broke), and the next call waits
    /// for it, so each still starts from the stitches as they are. The
    /// window keeps drawing meanwhile, where planning here would freeze it.
    pub fn handle_mcp(&mut self, ctx: Option<&egui::Context>) -> bool {
        if self.mcp.is_none() {
            return true;
        }
        if self.mcp_waiting.is_some() || self.planner.pending {
            // (The worker wakes the window when it's done.)
            self.take_plan();
            if self.planner.pending {
                return true;
            }
            if let Some(w) = self.mcp_waiting.take() {
                // The plan it waited for never came (set aside for a look
                // at another tab, or the worker failed): planned here, so
                // the answer isn't about the stitches from before the edit.
                if self.dirty && (self.tabs.active, self.session.rec) == (w.tab, w.rec) {
                    self.replan();
                }
                self.answer_waiting(w);
            }
        }
        if self.mid_gesture() {
            return false;
        }
        // One at a time: a call that leaves its answer waiting on the
        // worker holds the rest back, in order.
        while let Some(call) = self.mcp.as_ref().and_then(|s| s.rx.try_recv().ok()) {
            let at = Instant::now();
            // Its client gave up waiting (a dialog was open): it was told
            // the call failed, so running it now would surprise it.
            if at > call.deadline {
                continue;
            }
            if let Some(ctx) = ctx
                && self.plans_later(&call)
            {
                let before = self.problems();
                let (tab, rec) = (self.tabs.active, self.session.rec);
                self.batching = true;
                let result = self.answer_call(&call.name, &call.args, call.panel);
                self.batching = false;
                if self.undo.len() > UNDO_STEPS {
                    let extra = self.undo.len() - UNDO_STEPS;
                    self.undo.drain(..extra);
                }
                let w = WaitingCall {
                    call,
                    at,
                    result,
                    before,
                    tab,
                    rec,
                };
                if w.result.is_error || !(self.dirty || self.dirty_needs_plan()) {
                    // (A call that changed something and then failed: the
                    // next starts from the stitches as they are.)
                    if self.dirty || self.dirty_needs_plan() {
                        self.replan();
                    }
                    self.answer_waiting(w);
                    continue;
                }
                self.plan_changes(ctx);
                if self.planner.pending {
                    self.mcp_waiting = Some(w);
                    return true;
                }
                // (Planned here after all.)
                self.answer_waiting(w);
                continue;
            }
            let result = self.answer_call(&call.name, &call.args, call.panel);
            self.mcp_ui.note(&call.name, &call.args, at, &result);
            self.log_call(&call.name, &call.args, at, &result);
            let _ = call.reply.send(result);
        }
        true
    }

    /// Whether `call` is one [`handle_mcp`] answers once the worker has
    /// planned what it changed: a short answer asked for, on a design big
    /// enough to plan on the worker, in the document in front, by a tool
    /// that edits without reading the stitches (or switching documents).
    fn plans_later(&self, call: &crate::mcp::Call) -> bool {
        let tool = call.name.as_str();
        self.planner.slow
            && call.args.get("terse").and_then(serde_json::Value::as_bool) == Some(true)
            && !crate::tools::reads_stitches(tool)
            && !matches!(tool, "batch" | "trace_image" | "undo" | "redo")
            && !changes_tabs(tool, &call.args)
            && self
                .agent_tab()
                .filter(|_| call.panel)
                .is_none_or(|chat| {
                    self.agent.follow.and_then(|rec| self.tab_of(rec)).unwrap_or(chat)
                        == self.tabs.active
                })
    }

    /// Send a waiting call's answer, with the design problems its edit
    /// made (unless the document in front changed while it waited).
    fn answer_waiting(&mut self, w: WaitingCall) {
        let mut result = w.result;
        if !result.is_error
            && (self.tabs.active, self.session.rec) == (w.tab, w.rec)
            && let Some(crate::mcp::Content::Text(text)) = result.content.first_mut()
            && let Ok(mut v @ serde_json::Value::Object(_)) =
                serde_json::from_str::<serde_json::Value>(text)
        {
            if self.planner.failed {
                // (No plan of the edit to check: said, not passed off as
                // nothing new being wrong.)
                v["plan_failed"] = "The stitches couldn't be planned after this edit, so its problems aren't known. Undo it, or change the object and try again.".into();
            } else {
                v["new_problems"] = serde_json::Value::Array(self.new_problems(&w.before));
            }
            *text = v.to_string();
        }
        let call = w.call;
        self.mcp_ui.note(&call.name, &call.args, w.at, &result);
        self.log_call(&call.name, &call.args, w.at, &result);
        let _ = call.reply.send(result);
    }

    /// A dialog previews into the document, or something is dragged: an
    /// agent's call or another launch's file waits (the drag works from the
    /// document as it was when it began, and would drop an edit made under
    /// it).
    pub(crate) fn mid_gesture(&self) -> bool {
        self.previewing()
            || self.file_dialog_open()
            || self.drag.is_some()
            || self.path_edit.drag.is_some()
            || self.tabs.asking
    }

    /// Open what later launches of ZigZag handed over, each file in a tab,
    /// and bring the window to the front. False when they have to wait.
    pub(crate) fn take_handed_over(&mut self, ctx: &egui::Context) -> bool {
        use egui::ViewportCommand;
        if std::mem::take(&mut self.focus_again) {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        if self.mid_gesture() {
            return false;
        }
        self.take_links(ctx);
        let requests = match &self.inbox {
            Some(i) => i.take(),
            None => return true,
        };
        if requests.is_empty() {
            return true;
        }
        for r in &requests {
            self.open_handed_over(r);
        }
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.focus_again = true;
        ctx.request_repaint();
        true
    }

    /// What `zigzag://` links brought (see `link`): a downloaded design
    /// opens in a tab, in front, like a file opened with ZigZag.
    pub(crate) fn take_links(&mut self, ctx: &egui::Context) {
        use crate::link::Event;
        let mut opened = false;
        for e in crate::link::take() {
            match e {
                Event::Started(name) => self.status = format!("Downloading {name}…"),
                Event::Failed(why) => self.status = why,
                Event::Ready(path) => {
                    self.load(&path);
                    opened = true;
                }
            }
        }
        if opened {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.focus_again = true;
            ctx.request_repaint();
        }
    }

    /// Another launch's files, as if they'd been opened here.
    pub(crate) fn open_handed_over(&mut self, r: &crate::instance::Request) {
        for l in &r.links {
            crate::link::open(l);
        }
        for f in &r.files {
            self.load(f);
        }
        if !r.files.is_empty()
            && let Some(i) = r.select.filter(|&i| i < self.doc.shapes.len())
        {
            self.select_index(Some(i));
        }
    }

    /// One UI frame. Separate from `eframe::App::ui` so tests can drive it with plain egui.
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Settings that follow you, while signed in (see `sync`).
        self.take_account_news();
        self.sync_tick(&ctx);
        crate::units::set_current(self.dock.units);
        crate::profile::begin();
        self.sync_ui_scale(&ctx);

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        // Images dropped on the Agent panel go with the prompt (where it
        // was last frame: it's drawn again below).
        let agent_at = self.agent.panel_rect.take();
        let on_agent = agent_at.is_some_and(|r| {
            ctx.input(|i| i.pointer.latest_pos())
                .is_some_and(|p| r.contains(p))
        });
        let dropped: Vec<PathBuf> = if on_agent {
            let (images, rest): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| {
                p.extension().is_some_and(|e| {
                    zigzag::trace::is_image(&e.to_string_lossy().to_ascii_lowercase())
                })
            });
            for p in images {
                if !self.attach_file(&p) {
                    self.status = format!("Couldn't attach {}.", p.display());
                }
            }
            rest
        } else {
            dropped
        };
        let openable = |e: &std::ffi::OsStr| {
            let e = e.to_string_lossy().to_ascii_lowercase();
            e == "svg"
                || zigzag::formats::READABLE_FORMATS.contains(&e.as_str())
                || zigzag::trace::is_image(&e)
        };
        if let Some(p) = dropped
            .into_iter()
            .find(|p| p.extension().is_some_and(openable))
        {
            self.load(&p);
        }

        self.flush_system_clipboard(&ctx);
        self.shortcuts(&ctx);
        self.apply_tab_op(&ctx);
        self.tidy_isolation();
        if let Some(h) = self.pending_history.take() {
            self.apply_history(h);
        }
        self.tick_fonts(&ctx);
        self.take_plan();
        crate::profile::mark("input");
        // (A design just opened waits a moment for fonts it's downloading,
        // rather than being planned in a stand-in first.)
        if self.dirty && !self.fonts_hold_plan() {
            self.plan_changes(&ctx);
        }
        crate::profile::mark("plan");
        self.tick_player(&ctx);
        self.agent_tick(&ctx);
        self.update_title(&ctx);

        let before = self.snapshot();
        crate::profile::mark("snapshot");

        let pal = crate::theme::pal(&ctx);
        egui::Panel::top("titlebar")
            .exact_size(crate::chrome::TITLEBAR_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(pal.toolbar)
                    .inner_margin(egui::Margin::symmetric(crate::chrome::TITLEBAR_PAD, 0)),
            )
            .show(ui, |ui| self.titlebar(ui));
        egui::Panel::bottom("statusbar")
            .exact_size(30.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(pal.toolbar)
                    .inner_margin(egui::Margin::symmetric(10, 0)),
            )
            .show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("tools")
            .exact_size(crate::chrome::TOOLS_W)
            .resizable(false)
            .frame(egui::Frame::new().fill(pal.dock))
            .show(ui, |ui| self.tool_strip(ui));
        // The docks: full panels, or collapsed to a strip of icons.
        self.tidy_agent_dock();
        use crate::dock::Place;
        // The docks' resizable edges, for their grabbers (painted after the
        // canvas, which would cover the half of each over it).
        let mut grabbers = Vec::new();
        for side in [Place::Left, Place::Right] {
            if !self.dock_shown(side) {
                continue;
            }
            // Separate ids so each mode keeps its own width.
            let id = match (side, self.dock_iconic(side)) {
                (Place::Left, false) => "left-dock",
                (Place::Left, true) => "left-dock-icons",
                (_, false) => "right-dock",
                (_, true) => "right-dock-icons",
            };
            let mut panel = if side == Place::Left {
                egui::Panel::left(id)
            } else {
                egui::Panel::right(id)
            };
            let resizable = !self.dock_iconic(side);
            panel = if !resizable {
                panel.exact_size(crate::dock::ICON_STRIP_W).resizable(false)
            } else if side == Place::Left {
                panel.default_size(340.0).min_size(240.0).max_size(560.0)
            } else {
                // (Room for the stitch types in one row, and the Transform
                // panel's rows side by side; narrower, they wrap.)
                panel.default_size(364.0).min_size(270.0).max_size(460.0)
            };
            // A wider band to take hold of the edge in (a finger's, on a
            // touch screen) than egui's few points; the contents keep theirs.
            let grab = ui.style().interaction.resize_grab_radius_side;
            ui.style_mut().interaction.resize_grab_radius_side =
                crate::dock::grab_radius(&ctx, grab);
            let shown = panel
                .frame(egui::Frame::new().fill(pal.dock))
                .show(ui, |ui| {
                    ui.style_mut().interaction.resize_grab_radius_side = grab;
                    // The dock is as wide as it's been made, and what's in it
                    // is laid out in that width. (Not left to widen it: egui
                    // keeps a panel as wide as its contents have ever been,
                    // so a wider row, shown once, would widen it for good.)
                    let rect = ui.max_rect();
                    let mut inner =
                        ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
                    inner.set_clip_rect(rect.intersect(ui.clip_rect()));
                    self.dock_column(&mut inner, side);
                    ui.advance_cursor_after_rect(rect);
                });
            ui.style_mut().interaction.resize_grab_radius_side = grab;
            if resizable {
                let r = shown.response.rect;
                let edge = if side == Place::Left {
                    r.right()
                } else {
                    r.left()
                };
                // (egui's id for the panel's resize handle.)
                let handle = ui.scope_id().with(id).with("__resize");
                grabbers.push((edge, r.y_range(), handle));
            }
        }
        crate::profile::mark("chrome+docks");
        // The open documents' tabs, over the canvas between the docks.
        egui::Panel::top("doc-tabs")
            .exact_size(crate::tabs::STRIP_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.dock))
            .show(ui, |ui| self.doc_tabs(ui));
        self.ref_preview_panel(ui);
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if self.review.showing.is_some() {
                self.review_canvas(ui);
            } else {
                self.canvas(ui);
            }
        });
        for (x, ys, handle) in grabbers {
            crate::dock::paint_grabber(ui, x, ys, handle);
        }
        crate::profile::mark("canvas");
        self.floating_panels(&ctx);
        self.torn_toolbars(&ctx);
        self.panel_drag(&ctx);
        self.text_window(&ctx);
        self.typing_box(&ctx, self.canvas_rect);
        self.note_editor(&ctx);
        self.annotation_bar(&ctx);
        crate::profile::mark("typing_box");
        self.offset_window(&ctx);
        self.corner_window(&ctx);
        self.simplify_window(&ctx);
        self.design_window(&ctx);
        self.machine_window(&ctx);
        self.cleanup_window(&ctx);
        self.swatch_window(&ctx);
        self.share_window(&ctx);
        self.shape_window(&ctx);
        self.rotate_window(&ctx);
        self.trace_window(&ctx);
        self.close_prompt(&ctx);
        self.quit_prompt(&ctx);
        self.settings_window(&ctx);
        self.update_tick(&ctx);
        self.update_window(&ctx);
        self.crash_window(&ctx);
        self.about_window(&ctx);
        self.support_window(&ctx);
        self.font_warning_window(&ctx);

        // (Not on every frame of dragging a panel or a divider: when it's let go.)
        if self.dock != self.dock_saved && !ctx.input(|i| i.pointer.any_down()) {
            self.dock.save();
            self.dock_saved = self.dock.clone();
        }

        // Coalesce a slider drag (or any burst of edits) into one undo step.
        let after = self.snapshot();
        // Structural edits (delete, move, paste…) push their own undo step and
        // update `stable`; only in-place edits are coalesced here. (Not a
        // dialog's preview: that isn't an edit until it's kept.)
        let edited = after != before
            && after != snapshot_of(&self.stable)
            && self.drag.is_none()
            && !self.previewing();
        if edited {
            if !self.editing {
                self.push_undo(self.stable.clone());
                self.redo.clear();
                self.editing = true;
            }
            self.dirty = true;
            self.modified = true;
            ctx.request_repaint();
        } else if self.editing && !ctx.input(|i| i.pointer.any_down()) {
            self.editing = false;
            self.stable = self.doc.clone();
        }
        self.keep_session(&ctx);
        // Pinning comments ends with another tool or an edit of one's own.
        // (Settings changed in place don't make a new revision: those are
        // told by what the last undo step left.)
        let edited = edited || (self.review.annotating && after != snapshot_of(&self.stable));
        self.watch_annotating(edited);
        crate::profile::mark("undo+session");
        crate::profile::end();
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let name = if self.doc.name.is_empty() {
            "untitled"
        } else {
            &self.doc.name
        };
        let title = format!("{}{} — ZigZag", if self.modified { "• " } else { "" }, name);
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if (self.picker.is_some()
            || self.layout.offset_dialog.is_some()
            || self.previewing()
            || self.layout.cleanup_dialog.is_some()
            || self.shapes.dialog.is_some()
            || self.trace.is_some()
            || self.dock_ui.flyout.is_some())
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.close_picker();
            self.layout.offset_dialog = None;
            // Cancel any preview.
            self.cancel_previews();
            self.layout.cleanup_dialog = None;
            self.shapes.dialog = None;
            if self.trace.take().is_some() {
                self.status = "Trace canceled.".into();
            }
            self.dock_ui.flyout = None;
            return;
        }
        // A modal dialog with a live preview takes no other commands.
        if self.previewing() {
            return;
        }
        // Typing with the Type tool: every key is text (Escape ends it in
        // the typing box).
        if self.lettering.typing.is_some() {
            return;
        }
        // Reviewing an agent's work: its own keys (and while something
        // covers the canvas, nothing else).
        if self.review_keys(ctx) {
            return;
        }
        if self.pen_keys(ctx)
            || self.curvature_keys(ctx)
            || self.lasso_keys(ctx)
            || self.build_keys(ctx)
            || self.direct_keys(ctx)
            || self.shape_keys(ctx)
            || self.rotate_keys(ctx)
        {
            return;
        }
        self.action_shortcuts(ctx);
        self.layout_shortcuts(ctx);
        if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(Key::Escape)) {
            // A point or corner being dragged: Escape calls it off.
            if self.path_edit.drag.is_some() {
                self.cancel_point_drag();
                return;
            }
            if self.tool == Tool::Select && self.exit_group() {
                return;
            }
            self.set_selection(&[]);
            self.tool = Tool::Select;
            self.view_tools.measure = None;
        }
    }

    pub(crate) fn toggle_play(&mut self) {
        if self.playing {
            self.playing = false;
        } else {
            let total = self.design.stitch_count();
            if self.player.is_none_or(|p| p >= total) {
                self.player = Some(0);
            }
            self.playing = true;
        }
    }

    fn tick_player(&mut self, ctx: &egui::Context) {
        if !self.playing {
            return;
        }
        let total = self.design.stitch_count();
        self.player_acc += self.speed * ctx.input(|i| i.stable_dt).min(0.1);
        let step = self.player_acc.floor() as usize;
        self.player_acc -= step as f32;
        let p = (self.player.unwrap_or(0) + step).min(total);
        // (At the end it's the whole design again, not a stitch count that
        // the next edit's stitches would be past.)
        self.player = (p < total).then_some(p);
        if p >= total {
            self.playing = false;
        }
        ctx.request_repaint();
    }
}

// ---------------------------------------------------------------- canvas

impl Studio {
    /// Open or close the Skitch window (File › Send to Skitch, and the
    /// toolbar's Send button), connecting when it opens.
    pub fn send_action(&mut self) {
        self.toggle_machine_window();
    }

    /// The object under `p`: inside the entered group first, then anywhere.
    /// (Not a locked or hidden one: the pointer goes through those to what's
    /// under them.)
    ///
    /// A shape's outline is part of the shape: over it, the object is the
    /// shape (whose task bar has the outline's row), so there's one way to
    /// pick the two on the canvas. The outline by itself is picked from
    /// its row in Layers.
    pub(crate) fn pick(&self, p: P, tol: f64) -> Option<usize> {
        if self.scope().is_some()
            && let Some(i) = canvas::hit_test_where(&self.doc.shapes, p, tol, |i| {
                self.in_scope(i) && self.free(i)
            })
        {
            return Some(self.shape_of(i));
        }
        canvas::hit_test_where(&self.doc.shapes, p, tol, |i| self.free(i)).map(|i| self.shape_of(i))
    }

    /// The shape that object `i` is the outline of, or `i` itself: for
    /// anything else, and for an outline whose shape can't be picked
    /// (locked or hidden), which is then all there is to pick.
    pub(crate) fn shape_of(&self, i: usize) -> usize {
        let Some(s) = self.doc.shapes.get(i).filter(|s| s.outline) else {
            return i;
        };
        self.doc
            .shapes
            .iter()
            .position(|f| f.id == s.id && f.part == zigzag::svg::Part::Fill)
            .filter(|&f| self.free(f) && self.in_scope(f) == self.in_scope(i))
            .unwrap_or(i)
    }

    /// The objects a selection box from `a` to `b` touches: any part of
    /// their outline or fill inside it, among those that can be selected
    /// (in the entered group, if one is; not locked, not hidden).
    pub(crate) fn in_box(&self, a: P, b: P) -> Vec<usize> {
        let (lo, hi) = (
            P::new(a.x.min(b.x), a.y.min(b.y)),
            P::new(a.x.max(b.x), a.y.max(b.y)),
        );
        (0..self.doc.shapes.len())
            .filter(|&i| {
                self.in_scope(i) && self.free(i) && touches_box(&self.doc.shapes[i], lo, hi)
            })
            .collect()
    }

    /// Whether object `i` can be selected and moved: not locked, not
    /// hidden.
    pub(crate) fn free(&self, i: usize) -> bool {
        self.doc
            .shapes
            .get(i)
            .is_some_and(|s| !s.params.locked() && !s.params.hidden())
    }

    /// The gaps Connect sews across in the open, lit up while its bar is
    /// in hand: these are the stitches that will show.
    /// The thread's connections between objects, to see and reshape like
    /// a path, with the Selection or Direct Selection tool. One under the
    /// pointer lights up yellow; a click on it takes it in hand, and it
    /// stays yellow with its points until something else is clicked (or
    /// Escape). So does the route of an object that's selected. In hand:
    /// drag a point to move it, drag the small dot in the middle of a
    /// stretch to add a point there, double-click a point (or right-click
    /// it) to take it out. The design changes only when the way does (one
    /// undo step each time): a connection the planner made becomes the
    /// object's own route with the first change to it.
    fn route_handles(&mut self, ui: &mut egui::Ui, painter: &egui::Painter, rect: Rect) {
        let [r, g, b] = crate::tools::ROUTE_RGB;
        let yellow = Color32::from_rgb(r, g, b);
        let edge = Color32::from_rgba_unmultiplied(0, 0, 0, 150);
        let editing = matches!(self.tool, Tool::Select | Tool::Direct)
            && !self.review.annotating
            && self.drag.is_none()
            && self.path_edit.drag.is_none();
        if !editing {
            self.route_drag = None;
            self.route_active = None;
            return;
        }
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            self.route_active = None;
            self.route_drag = None;
        }
        // (Whether the pointer is on any of it: a press anywhere else
        // lets go of the one in hand.)
        let mut on_it = false;
        // (What's to be done, once they've been gone through.)
        let mut set: Option<(usize, Vec<(f64, f64)>)> = None;
        let ways = self.connections();
        // One under the pointer: lit, and a click takes it in hand.
        if self.route_drag.is_none()
            && let Some(at) = ui.ctx().pointer_hover_pos().filter(|p| rect.contains(*p))
            && let Some(c) = self.connector_at(rect, at)
            && self.route_active != Some(c.uid)
        {
            let pts: Vec<Pos2> = c
                .way
                .iter()
                .map(|&q| self.view.to_screen(rect, q))
                .collect();
            painter.add(egui::Shape::line(pts.clone(), egui::Stroke::new(4.0, edge)));
            painter.add(egui::Shape::line(pts, egui::Stroke::new(2.0, yellow)));
            let resp = ui
                .interact(
                    Rect::from_center_size(at, Vec2::splat(16.0)),
                    ui.make_persistent_id("route-connector"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(crate::locale::tr("Click to reshape how the thread gets here").into_owned());
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Reshape this connection")
            });
            on_it |= resp.hovered();
            if resp.clicked() {
                self.route_active = Some(c.uid);
            }
        }
        // The ones in hand: clicked, or their object selected.
        let selected: Vec<usize> = self
            .sel_indices()
            .iter()
            .filter_map(|&i| self.doc.shapes.get(i).map(|s| s.uid))
            .collect();
        for c in &ways {
            let shown = self.route_active == Some(c.uid) || (c.kept && selected.contains(&c.uid));
            if !shown {
                continue;
            }
            let uid = c.uid;
            // The way as it is (a kept route's own points; one the planner
            // made, in as few as go the same way), or as the drag in hand
            // has it.
            let base = if c.kept {
                c.way.clone()
            } else {
                crate::tools::simplified(&c.way, 1.5)
            };
            let mut way = base.clone();
            let mut held = None;
            if let Some(d) = self.route_drag.filter(|d| d.uid == uid) {
                if d.insert {
                    way.insert((d.k + 1).min(way.len() - 1), d.at);
                } else if let Some(q) = way.get_mut(d.k + 1) {
                    *q = d.at;
                }
                held = Some(d.k + 1);
            }
            let pts: Vec<Pos2> = way.iter().map(|&q| self.view.to_screen(rect, q)).collect();
            painter.add(egui::Shape::line(pts.clone(), egui::Stroke::new(3.0, edge)));
            painter.extend(egui::Shape::dashed_line(
                &pts,
                egui::Stroke::new(1.5, yellow),
                6.0,
                3.0,
            ));
            let as_via = |way: &[P]| -> Vec<(f64, f64)> {
                way[1..way.len() - 1]
                    .iter()
                    .map(|q| ((q.x).round() / 10.0, (q.y).round() / 10.0))
                    .collect()
            };
            // Its points.
            for k in 0..way.len() - 2 {
                let at = pts[k + 1];
                let mut hot = held == Some(k + 1);
                let resp = ui
                    .interact(
                        Rect::from_center_size(at, Vec2::splat(14.0)),
                        ui.make_persistent_id(("route-point", uid, k)),
                        Sense::click_and_drag(),
                    )
                    .on_hover_cursor(egui::CursorIcon::Grab);
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        true,
                        format!("Thread route point {}", k + 1),
                    )
                });
                hot |= resp.hovered();
                on_it |= resp.hovered() || resp.dragged();
                if resp.double_clicked() || resp.secondary_clicked() {
                    let mut left = base.clone();
                    left.remove(k + 1);
                    set = Some((uid, as_via(&left)));
                } else if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
                    self.route_drag = Some(RouteDrag {
                        uid,
                        k,
                        insert: false,
                        at: self.view.to_design(rect, p),
                    });
                } else if resp.drag_stopped()
                    && self
                        .route_drag
                        .is_some_and(|d| d.uid == uid && !d.insert && d.k == k)
                {
                    set = Some((uid, as_via(&way)));
                }
                painter.circle_filled(at, if hot { 6.0 } else { 4.5 }, edge);
                painter.circle_filled(at, if hot { 5.0 } else { 3.5 }, yellow);
            }
            // And, in the middle of each stretch, where one can be added.
            if held.is_none() {
                for k in 0..base.len() - 1 {
                    let (a, b) = (pts[k], pts[k + 1]);
                    if a.distance(b) < 36.0 {
                        continue;
                    }
                    let at = a + (b - a) * 0.5;
                    let resp = ui
                        .interact(
                            Rect::from_center_size(at, Vec2::splat(12.0)),
                            ui.make_persistent_id(("route-add", uid, k)),
                            Sense::drag(),
                        )
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text(crate::locale::tr("Drag to add a point to the thread's route").into_owned());
                    on_it |= resp.hovered() || resp.dragged();
                    if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
                        self.route_drag = Some(RouteDrag {
                            uid,
                            k,
                            insert: true,
                            at: self.view.to_design(rect, p),
                        });
                    }
                    let big = resp.hovered();
                    painter.circle_filled(at, if big { 4.5 } else { 3.0 }, edge);
                    painter.circle_filled(at, if big { 3.5 } else { 2.0 }, Color32::WHITE);
                }
            } else if let Some(d) = self.route_drag.filter(|d| d.uid == uid && d.insert) {
                // (The new point is held by the dot it was pulled out of.)
                let resp = ui.interact(
                    Rect::from_center_size(pts[(d.k + 1).min(pts.len() - 1)], Vec2::splat(12.0)),
                    ui.make_persistent_id(("route-add", uid, d.k)),
                    Sense::drag(),
                );
                on_it = true;
                if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
                    self.route_drag = Some(RouteDrag {
                        at: self.view.to_design(rect, p),
                        ..d
                    });
                } else if !ui.input(|i| i.pointer.primary_down()) {
                    set = Some((uid, as_via(&way)));
                }
            }
        }
        if self.route_drag.is_some() {
            ui.ctx().request_repaint();
        } else if !on_it && ui.input(|i| i.pointer.primary_pressed()) {
            // A press on anything else: it's let go.
            self.route_active = None;
        }
        if let Some((uid, via)) = set {
            self.route_drag = None;
            self.route_active = Some(uid);
            self.set_route(uid, via);
        }
    }

    /// The thread's connections from one object to another, each with the
    /// object it leads to: the routes kept with objects (as sewn), and
    /// the ones the planner made by itself.
    fn connections(&self) -> Vec<Connection> {
        use zigzag::design::TravelHow;
        let d = &self.design;
        let mut out: Vec<Connection> = d
            .routes
            .iter()
            .filter_map(|(si, way)| {
                let s = self.doc.shapes.get(*si)?;
                // (A plan a step behind the document is left for next frame.)
                (s.params.via.as_ref()?.len() + 2 == way.len()).then(|| Connection {
                    uid: s.uid,
                    way: way.clone(),
                    kept: true,
                    open: true,
                })
            })
            .collect();
        for t in &d.travels {
            if t.how == TravelHow::Routed {
                continue;
            }
            let Some(pts) = d
                .blocks
                .get(t.block)
                .and_then(|b| b.runs.get(t.run))
                .map(|r| &r.pts)
            else {
                continue;
            };
            let (from, to) = (t.from, t.to.min(pts.len().saturating_sub(1)));
            if to <= from {
                continue;
            }
            // Between two objects: the stitch it leaves isn't the same
            // object's as the one it comes to.
            let whose = |k: usize| {
                d.stitch_shapes
                    .get(t.block)
                    .and_then(|b| b.get(t.run))
                    .and_then(|spans| spans.iter().rev().find(|s| s.0 <= k))
                    .map(|s| s.1)
            };
            if whose(from) == Some(t.shape) {
                continue;
            }
            let Some(shape) = self.doc.shapes.get(t.shape) else {
                continue;
            };
            if shape.params.via.is_some() || out.iter().any(|c| c.uid == shape.uid) {
                continue;
            }
            out.push(Connection {
                uid: shape.uid,
                way: pts[from..=to].to_vec(),
                kept: false,
                open: matches!(t.how, TravelHow::Open | TravelHow::Blend),
            });
        }
        out
    }

    /// The connection under screen point `at`, if one is. One sewn in
    /// the open (a kept route, or the document's Connect or Blend) with
    /// either selection tool; one out of sight under stitches with Direct
    /// Selection alone, where a click isn't taken from what's over it.
    pub(crate) fn connector_at(&self, rect: Rect, at: Pos2) -> Option<Connection> {
        self.connections().into_iter().find(|c| {
            (c.open || self.tool == Tool::Direct)
                && c.way.windows(2).any(|w| {
                    let (a, b) = (
                        self.view.to_screen(rect, w[0]),
                        self.view.to_screen(rect, w[1]),
                    );
                    let ab = b - a;
                    let t = if ab.length_sq() > 0.0 {
                        ((at - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    (a + ab * t).distance(at) <= 5.0
                })
        })
    }

    /// Give the object `uid` the thread route `via` (mm): one undo step.
    pub(crate) fn set_route(&mut self, uid: usize, via: Vec<(f64, f64)>) {
        let Some(i) = self.doc.shapes.iter().position(|s| s.uid == uid) else {
            return;
        };
        if self.doc.shapes[i].params.via.as_ref() == Some(&via) {
            return;
        }
        if self
            .structural(|d| {
                d.shapes[i].params.via = Some(via);
                Ok(())
            })
            .is_ok()
        {
            self.replan_soon();
        }
    }

    fn draw_bridges(&mut self, painter: &egui::Painter, rect: Rect) {
        let Some(until) = self.bridges_peek else {
            return;
        };
        let now = Instant::now();
        if now >= until {
            self.bridges_peek = None;
            return;
        }
        painter.ctx().request_repaint_after(until - now);
        let p = crate::theme::pal(painter.ctx());
        // Over any thread color: a dark edge, then the highlight.
        let edge = Color32::from_rgba_unmultiplied(0, 0, 0, 170);
        // (What shows, in the warning's color; what blends in, the accent.)
        let all = self
            .design
            .bridges
            .iter()
            .map(|&(a, b)| (vec![a, b], p.warning))
            .chain(self.design.blends.iter().map(|g| (g.clone(), p.accent)));
        for (way, color) in all {
            let pts: Vec<Pos2> = way.iter().map(|&q| self.view.to_screen(rect, q)).collect();
            let Some((&a, &b)) = pts.first().zip(pts.last()) else {
                continue;
            };
            painter.add(egui::Shape::line(pts.clone(), egui::Stroke::new(5.0, edge)));
            painter.add(egui::Shape::line(pts, egui::Stroke::new(2.5, color)));
            for q in [a, b] {
                painter.circle_filled(q, 4.5, edge);
                painter.circle_filled(q, 3.0, color);
            }
        }
    }

    /// Dim everything outside the entered group.
    fn draw_isolation(&self, painter: &egui::Painter, rect: Rect) {
        let Some(g) = self.scope() else {
            return;
        };
        let members = self.group_members(g);
        let mut b = Bounds::empty();
        for &i in &members {
            let sb = shape_bounds(&self.doc.shapes[i]);
            if !sb.is_empty() {
                b.add(sb.min);
                b.add(sb.max);
            }
        }
        if b.is_empty() {
            return;
        }
        let a = self.view.to_screen(rect, b.min);
        let z = self.view.to_screen(rect, b.max);
        let spot = Rect::from_two_pos(a, z).expand(10.0);
        let desk = crate::theme::pal(painter.ctx()).desk;
        let wash = Color32::from_rgba_unmultiplied(desk.r(), desk.g(), desk.b(), 185);
        for r in [
            Rect::from_min_max(rect.min, egui::pos2(rect.max.x, spot.min.y)),
            Rect::from_min_max(egui::pos2(rect.min.x, spot.max.y), rect.max),
            Rect::from_min_max(
                egui::pos2(rect.min.x, spot.min.y),
                egui::pos2(spot.min.x, spot.max.y),
            ),
            Rect::from_min_max(
                egui::pos2(spot.max.x, spot.min.y),
                egui::pos2(rect.max.x, spot.max.y),
            ),
        ] {
            let r = r.intersect(rect);
            if r.is_positive() {
                painter.rect_filled(r, 0.0, wash);
            }
        }
        painter.rect_stroke(
            spot,
            4.0,
            Stroke::new(1.0, Color32::from_gray(128).gamma_multiply(0.6)),
            egui::StrokeKind::Outside,
        );
    }

    /// The breadcrumb shown while inside a group: Document › flower › petals.
    fn isolation_bar(&mut self, ctx: &egui::Context, id: egui::Id, rect: Rect) {
        if self.layout.isolated.is_empty() {
            return;
        }
        let mut go_to: Option<usize> = None;
        egui::Area::new(id)
            .order(egui::Order::Foreground)
            .fixed_pos(rect.left_top() + Vec2::new(12.0, 10.0))
            .constrain_to(rect)
            .show(ctx, |ui| {
                ui.set_max_width(crate::theme::canvas_bar_width(rect));
                let p = crate::theme::pal_ui(ui);
                egui::Frame::new()
                    .fill(p.toolbar)
                    .stroke(Stroke::new(1.0, p.separator))
                    .corner_radius(7.0)
                    .inner_margin(egui::Margin::symmetric(
                        crate::theme::space::S as i8,
                        crate::theme::space::XS as i8,
                    ))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = crate::theme::space::XS;
                            if ui
                                .add(egui::Button::new(crate::locale::tr("Exit Group").into_owned()).small())
                                .on_hover_text(crate::locale::tr("Leave this group (Esc)").into_owned())
                                .clicked()
                            {
                                go_to = Some(self.layout.isolated.len() - 1);
                            }
                            ui.add_space(crate::theme::space::XS);
                            let n = self.layout.isolated.len();
                            let crumbs: Vec<String> = std::iter::once("Document".to_string())
                                .chain(self.layout.isolated.iter().map(|g| self.group_label(g)))
                                .collect();
                            for (k, name) in crumbs.iter().enumerate() {
                                if k > 0 {
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                                    crate::icons::paint(
                                        ui.painter(),
                                        r,
                                        crate::icons::Icon::ChevronRight,
                                        p.tertiary,
                                    );
                                }
                                let last = k == n;
                                let text = egui::RichText::new(name).size(12.0).color(if last {
                                    p.text
                                } else {
                                    p.secondary
                                });
                                if last {
                                    ui.label(text.strong());
                                } else if ui.add(egui::Button::new(text).frame(false)).clicked() {
                                    go_to = Some(k);
                                }
                            }
                        });
                    });
            });
        if let Some(k) = go_to {
            while self.layout.isolated.len() > k {
                self.exit_group();
            }
        }
    }

    /// Put the floating Agent panel away (its menu's Auto-Hide):
    /// when the canvas is clicked or another tool picked.
    pub(crate) fn auto_hide_agent(&mut self) {
        use crate::dock::{PanelId, Place};
        let p = PanelId::Agent;
        if self.dock.agent_auto_hide
            && self.dock.place_of(p) == Place::Float
            && self.dock.visible(p)
        {
            self.dock.toggle(p);
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let (resp, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let rect = resp.rect;
        // Working on the canvas puts a floating Agent panel away, if that's
        // asked for (not while pinning notes for it).
        if !self.review.annotating && (resp.clicked() || resp.drag_started()) {
            self.auto_hide_agent();
        }
        // Pinning notes: clicks and drags are for that, not the tools
        // (this sits over the canvas, so the tools' response sees none).
        let notes = self.review.annotating.then(|| {
            ui.interact(
                rect,
                ui.make_persistent_id("pin-notes"),
                Sense::click_and_drag(),
            )
        });
        let pointer = resp
            .hover_pos()
            .or_else(|| notes.as_ref().and_then(|n| n.hover_pos()));
        // (The panels beside the canvas find their widths over the first
        // frame or two: a fit made before then is made again.)
        let settled = self.canvas_rect == rect;
        self.canvas_rect = rect;
        let ctx = ui.ctx().clone();
        let pal = crate::theme::pal(&ctx);
        painter.rect_filled(rect, 0.0, pal.desk);

        let (hw, hh) = self.hoop_dims();
        if self.fit_pending && rect.width() > 10.0 {
            let b = self.design_bounds();
            if b.is_empty() {
                self.view.fit(rect, P::default(), hw, hh);
            } else {
                self.view.fit(
                    rect,
                    b.center(),
                    (b.width() / 10.0).max(20.0),
                    (b.height() / 10.0).max(20.0),
                );
            }
            self.fit_pending = !settled;
            if !settled {
                ctx.request_repaint();
            }
        }

        // Zoom: a mouse's wheel, a pinch, or ⌘ and a scroll. Pan: a
        // trackpad's two-finger scroll (as in Illustrator), the Hand tool,
        // Space and a drag, or a middle or right drag. (Dragging the
        // Selection tool over empty canvas is its selection box.)
        if let Some(hover) = pointer {
            let (scroll, zoom) = ctx.input(|i| {
                for e in &i.events {
                    if let egui::Event::MouseWheel { unit, .. } = e {
                        self.wheel = !matches!(unit, egui::MouseWheelUnit::Point);
                    }
                }
                (i.smooth_scroll_delta, i.zoom_delta())
            });
            let factor = if self.wheel {
                zoom * (scroll.y * 0.0015).exp()
            } else {
                zoom
            };
            if (factor - 1.0).abs() > 1e-4 {
                self.view.zoom_at(rect, hover, factor);
            }
            if !self.wheel && scroll != Vec2::ZERO {
                self.view.center = self.view.center
                    - P::new(scroll.x as f64, scroll.y as f64) * (10.0 / self.view.scale as f64);
            }
        }
        let tol = 6.0 * 10.0 / self.view.scale as f64;
        self.hovered = resp.hover_pos().and_then(|h| {
            let p = self.view.to_design(rect, h);
            self.pick(p, tol).or_else(|| {
                // Selecting: text is picked anywhere in its box, gaps
                // between the letters included.
                (self.tool == Tool::Select)
                    .then(|| self.text_at(p, tol))
                    .flatten()
            })
        });
        crate::profile::mark("c:pick");
        let (shift, alt) = ctx.input(|i| (i.modifiers.shift, i.modifiers.alt));

        // Space: hold and drag to pan (any tool); tap to play the stitch-out.
        let space_down = !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_down(Key::Space));
        // (Not while the pen is placing a point: there Space moves the point.)
        if space_down
            && self.space_pan.is_none()
            && self.drag.is_none()
            && self.path_edit.drag.is_none()
            && self.view_tools.pen_press.is_none()
        {
            self.space_pan = Some(false);
        }
        if !space_down {
            if self.space_pan == Some(false)
                && self.action_enabled(crate::commands::Action::PlayPause)
            {
                self.toggle_play();
            }
            self.space_pan = None;
        }
        let space = self.space_pan.is_some();
        if space {
            ctx.set_cursor_icon(if resp.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
            if resp.dragged_by(egui::PointerButton::Primary) {
                self.space_pan = Some(true);
            }
        }

        if self.tool == Tool::Direct && !space {
            let mods = crate::layout::DragMods {
                shift,
                alt,
                snap: self.prefs.smart_guides,
                tol,
            };
            self.direct_canvas(&ctx, &resp, rect, tol, mods);
        }
        if self.tool == Tool::Anchor && !space {
            let mods = crate::layout::DragMods {
                shift,
                alt,
                snap: self.prefs.smart_guides,
                tol,
            };
            self.anchor_canvas(&ctx, &resp, rect, tol, mods);
        }
        if matches!(self.tool, Tool::AddAnchor | Tool::DeleteAnchor) && !space {
            self.point_tool_canvas(&ctx, &resp, rect, tol, alt);
        }
        let marker_busy = !space && self.markers_canvas(&ctx, &resp, rect);
        if self.tool == Tool::Rotate && !space && !marker_busy {
            let mods = crate::layout::DragMods {
                shift,
                alt,
                snap: false,
                tol,
            };
            self.rotate_canvas(&ctx, &resp, rect, mods);
        }
        // A corner's widget takes the pointer before the selection box's
        // handles and the shape under it.
        let corner_busy = !space && !marker_busy && {
            let mods = crate::layout::DragMods {
                shift,
                alt,
                snap: false,
                tol,
            };
            self.corners_canvas(&ctx, &resp, rect, mods)
        };
        if self.tool == Tool::Select && !space && !marker_busy && !corner_busy {
            if self.drag.is_none()
                && let Some(hp) = resp.hover_pos()
                && let Some(h) = self.handle_at(rect, hp)
            {
                match h {
                    // A curved arrow facing out from the corner.
                    crate::layout::Handle::Rotate => {
                        let c = self.view.to_screen(rect, self.selection_bounds().center());
                        let d = hp - c;
                        self.want_cursor(crate::cursors::Glyph::Rotate(d.y.atan2(d.x)));
                    }
                    _ => ctx.set_cursor_icon(Self::handle_cursor(h)),
                }
            }
            if let Some(d) = &self.drag
                && let crate::layout::DragMode::Rotate { center } = d.mode
                && let Some(hp) = resp.interact_pointer_pos()
            {
                let v = hp - self.view.to_screen(rect, center);
                self.want_cursor(crate::cursors::Glyph::Rotate(v.y.atan2(v.x)));
            }
            // Option over something that can be dragged: a drag from here
            // takes a copy of it (Illustrator's doubled arrow says so).
            if alt
                && self.drag.is_none()
                && self.marquee.is_none()
                && self.hovered.is_some()
                && resp
                    .hover_pos()
                    .is_some_and(|hp| self.handle_at(rect, hp).is_none())
            {
                self.want_cursor(crate::cursors::Glyph::Copy);
            }
            if resp.drag_started_by(egui::PointerButton::Primary) {
                let start = ctx
                    .input(|i| i.pointer.press_origin())
                    .or(resp.interact_pointer_pos())
                    .unwrap_or(rect.center());
                let p = self.view.to_design(rect, start);
                let handle = self.handle_at(rect, start);
                if handle.is_some() {
                    self.begin_drag(handle, p);
                } else if let Some(i) = self.pick(p, tol).or_else(|| self.text_at(p, tol)) {
                    if !self.sel_indices().contains(&i) {
                        let direct = ctx.input(|inp| inp.modifiers.command);
                        self.click_select(i, shift, direct);
                    }
                    self.begin_drag(None, p);
                } else {
                    // Over nothing: a box to select with.
                    self.marquee = Some((p, p));
                }
            }
            if let Some((_, to)) = &mut self.marquee
                && resp.dragged_by(egui::PointerButton::Primary)
                && let Some(pos) = resp.interact_pointer_pos()
            {
                *to = self.view.to_design(rect, pos);
                ctx.request_repaint();
            }
            if self.drag.is_some()
                && resp.dragged_by(egui::PointerButton::Primary)
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let mods = crate::layout::DragMods {
                    shift,
                    alt,
                    snap: self.prefs.smart_guides,
                    tol,
                };
                self.update_drag(self.view.to_design(rect, pos), mods);
                if self.drag.as_ref().is_some_and(|d| d.copy) {
                    self.want_cursor(crate::cursors::Glyph::Copy);
                }
                ctx.request_repaint();
            }
            if resp.drag_stopped() {
                self.end_drag();
                self.panning = false;
                if let Some((a, b)) = self.marquee.take() {
                    // Everything the box touches that can be selected;
                    // with Shift, as well as what already is.
                    let mut hit: Vec<usize> = if shift {
                        self.sel_indices()
                    } else {
                        Vec::new()
                    };
                    for i in self.in_box(a, b) {
                        if !hit.contains(&i) {
                            hit.push(i);
                        }
                    }
                    self.set_selection(&hit);
                }
            }
            let text_under = self.hovered.filter(|&i| self.doc.lettering(i).is_some());
            if let Some(i) = text_under
                && (resp.double_clicked() || resp.triple_clicked())
            {
                // Double-click on text edits the text (the Type tool, caret
                // at the click), as in Illustrator.
                let p = resp
                    .interact_pointer_pos()
                    .map(|hp| self.view.to_design(rect, hp))
                    .unwrap_or_default();
                self.edit_text_at(i, p);
            } else if resp.double_clicked() {
                // Double-click goes into the group (Illustrator's isolation
                // mode); on empty canvas it comes back out.
                match self.hovered {
                    Some(i) => self.enter_group(i),
                    None => self.exit_isolation(),
                }
            } else if resp.clicked() {
                let direct = ctx.input(|inp| inp.modifiers.command);
                match self.hovered {
                    Some(i) => self.click_select(i, shift, direct),
                    None => self.set_selection(&[]),
                }
            }
        }
        if resp.secondary_clicked()
            && let Some(i) = self.hovered
            && !self.sel_indices().contains(&i)
        {
            self.click_select(i, false, false);
        }
        let pan = resp.dragged_by(egui::PointerButton::Middle)
            || resp.dragged_by(egui::PointerButton::Secondary)
            || (resp.dragged_by(egui::PointerButton::Primary)
                && (self.panning || self.tool == Tool::Hand || space));
        if self.tool == Tool::Hand {
            ctx.set_cursor_icon(if resp.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        if pan {
            let d = resp.drag_delta();
            self.view.center =
                self.view.center - P::new(d.x as f64, d.y as f64) * (10.0 / self.view.scale as f64);
        }

        if self.tool == Tool::Angle {
            self.want_cursor(crate::cursors::Glyph::Cross(Some(
                crate::icons::Icon::Angle,
            )));
            if resp.drag_started_by(egui::PointerButton::Primary) {
                if self.selected_fill().is_none() {
                    self.select_index(self.hovered);
                }
                self.angle_drag = resp.interact_pointer_pos();
            }
            if let (Some(a), Some(b), Some(i)) = (
                self.angle_drag,
                resp.interact_pointer_pos(),
                self.selected_fill(),
            ) {
                let d = b - a;
                if d.length() > 8.0 {
                    let deg = normalize_angle(d.y.atan2(d.x).to_degrees() as f64);
                    let snap = ctx.input(|i| i.modifiers.shift);
                    let deg = if snap {
                        (deg / 15.0).round() * 15.0
                    } else {
                        deg.round()
                    };
                    self.doc.shapes[i].params.angle = Some(deg);
                    let accent = Color32::from_rgb(255, 200, 60);
                    painter.arrow(a, d, Stroke::new(2.0, accent));
                    painter.text(
                        b + Vec2::new(10.0, -10.0),
                        egui::Align2::LEFT_BOTTOM,
                        format!("{deg:.0}°"),
                        egui::FontId::proportional(14.0),
                        accent,
                    );
                }
            }
            if resp.drag_stopped() {
                self.angle_drag = None;
            }
        }

        resp.context_menu(|ui| {
            ui.set_min_width(240.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.sel_index().is_some() {
                self.object_menu_items(ui);
            } else {
                use crate::commands::Action as A;
                use crate::flyout::RowIcon;
                use crate::icons::Icon;
                for (a, label, icon) in [
                    (A::Paste, "Paste", RowIcon::None),
                    (A::SelectAll, "Select All", RowIcon::Icon(Icon::Select)),
                    (A::AddText, "Add Text…", RowIcon::Icon(Icon::Text)),
                    (A::Place, "Place…", RowIcon::Icon(Icon::Plus)),
                    (A::ZoomFit, "Zoom to Fit", RowIcon::Icon(Icon::ZoomFit)),
                ] {
                    self.action_row(ui, a, label, icon);
                }
            }
        });

        crate::profile::mark("c:tools");
        // Draw.
        let over = self.design_over_hoop();
        let finished = self.view_tools.stitch_view == canvas::StitchView::Finished;
        canvas::draw_hoop(
            &painter,
            rect,
            &self.view,
            hw,
            hh,
            &self.hoop_label(),
            over,
            color32(self.doc.settings.cloth),
            finished,
        );
        if self.view_tools.grid && !finished {
            crate::view_tools::draw_grid(&painter, rect, &self.view);
        }
        let opts = DrawOptions {
            show_jumps: self.prefs.show_jumps && self.drag.is_none() && !self.plan_cut && !finished,
            limit: self.player.unwrap_or(usize::MAX),
            thread_mm: 0.4,
            view: self.view_tools.stitch_view,
            background: self.doc.settings.cloth,
            hidden: self.hidden_text(),
            // (Text being typed needs nothing special: its block's mesh is
            // keyed by its stitches, so a keystroke re-tessellates just
            // that block, once, and the frames between keystrokes reuse it.)
            moving: self.moving_blocks(),
            copy: self.drag.as_ref().is_some_and(|d| d.copy),
        };
        // While the Skitch sews: the design as sent, faded, and what's
        // sewn so far over it.
        let sewing = self.sewing_view();
        let needle = if let Some((sent, sewn)) = &sewing {
            let d = &sent.design;
            let generation = self
                .machine
                .sent
                .as_ref()
                .map(|s| u64::from_le_bytes(s.uuid[..8].try_into().unwrap_or([0; 8])))
                .unwrap_or(0);
            let full = DrawOptions {
                limit: usize::MAX,
                moving: None,
                hidden: None,
                ..opts.clone()
            };
            self.paint_stitches(&painter, rect, d, &full, 1, generation);
            let b = sent.bounds;
            let r = Rect::from_two_pos(
                self.view.to_screen(rect, b.min),
                self.view.to_screen(rect, b.max),
            )
            .expand(6.0);
            crate::sew::fade_rect(&painter, r, self.doc.settings.cloth);
            let sewn_opts = DrawOptions {
                limit: (*sewn).max(1),
                moving: None,
                hidden: None,
                ..opts.clone()
            };
            self.paint_stitches(&painter, rect, d, &sewn_opts, 1, generation)
        } else {
            // (Under the stitches: the color of what a moved object was over.)
            self.draw_backing(&painter, rect);
            self.paint_stitches(&painter, rect, &self.design, &opts, 0, self.replans)
        };
        crate::profile::mark("c:stitches");
        if !finished && sewing.is_none() && self.plan_is_current() && self.drag.is_none() {
            self.draw_bridges(&painter, rect);
            self.route_handles(ui, &painter, rect);
        }
        self.draw_isolation(&painter, rect);
        if self.view_tools.density {
            self.density_map().draw(&painter, rect, &self.view);
        }
        if self.view_tools.order_labels {
            self.draw_order_labels(&painter, rect);
        }
        if self.view_tools.points {
            crate::view_tools::draw_points(&painter, rect, &self.view, &self.design, opts.limit);
        }
        if !finished {
            if let Some(i) = self.hovered.filter(|&h| Some(h) != self.sel_index()) {
                canvas::draw_outline(
                    &painter,
                    rect,
                    &self.view,
                    &self.doc.shapes[i],
                    Stroke::new(1.0, Color32::from_gray(60)),
                );
            }
            for j in self.sel_indices().into_iter().skip(1) {
                canvas::draw_outline(
                    &painter,
                    rect,
                    &self.view,
                    &self.doc.shapes[j],
                    Stroke::new(1.2, pal.accent),
                );
            }
            if self.tool == Tool::Select && !self.playing {
                self.draw_selection_box(&painter, rect);
                self.draw_guides(&painter, rect);
            }
        }
        // The selection box being dragged out, and what it would select.
        if let Some((a, b)) = self.marquee {
            for i in self.in_box(a, b) {
                canvas::draw_outline(
                    &painter,
                    rect,
                    &self.view,
                    &self.doc.shapes[i],
                    Stroke::new(1.2, pal.accent),
                );
            }
            let r = Rect::from_two_pos(self.view.to_screen(rect, a), self.view.to_screen(rect, b));
            painter.rect_filled(r, 0.0, pal.accent.gamma_multiply(0.12));
            painter.rect_stroke(
                r,
                0.0,
                Stroke::new(1.0, pal.accent),
                egui::StrokeKind::Inside,
            );
        }
        if let (Some(label), Some(pos)) = (self.drag_label(), resp.interact_pointer_pos()) {
            let galley =
                painter.layout_no_wrap(label, egui::FontId::proportional(12.0), Color32::WHITE);
            let bg = Rect::from_min_size(
                pos + Vec2::new(14.0, 14.0),
                galley.size() + Vec2::new(10.0, 6.0),
            );
            painter.rect_filled(bg, 4.0, Color32::from_black_alpha(190));
            painter.galley(bg.min + Vec2::new(5.0, 3.0), galley, Color32::WHITE);
        }
        // The Selection tool shows the selected paths' points too (filled,
        // like Illustrator's and VectorCraft's), not while they're moving.
        crate::profile::mark("c:overlays");
        if !finished
            && self.tool == Tool::Select
            && self.drag.is_none()
            && self.path_edit.drag.is_none()
        {
            self.draw_selected_points(&painter, rect, pal.accent);
        }
        crate::profile::mark("c:sel_points");
        if !finished
            && let Some(i) = self.sel_index()
            && self.hidden_text() != Some(i)
        {
            let s = &self.doc.shapes[i];
            canvas::draw_outline(&painter, rect, &self.view, s, Stroke::new(1.5, pal.accent));
            match s.params.kind.unwrap_or(Kind::Fill) {
                Kind::Fill if matches!(s.geometry, Geometry::Fill { .. }) => {
                    self.draw_angle_indicator(&painter, rect, i)
                }
                // (Not while typing into it: the rails of every letter
                // would be found again at each keystroke.)
                Kind::Satin if !self.typing_into(i) => {
                    if let Some(info) = self.satin_info_shown(i) {
                        canvas::draw_rails(&painter, rect, &self.view, &info);
                    }
                }
                _ => {}
            }
        }
        crate::profile::mark("c:selected");
        self.draw_agent_work(&painter, rect);
        if let Some(n) = &notes {
            self.annotate_canvas(&ctx, n, &painter, rect);
        }
        self.draw_notes(&painter, rect, pointer);
        if !finished {
            if matches!(
                self.tool,
                Tool::Direct | Tool::Lasso | Tool::Anchor | Tool::AddAnchor | Tool::DeleteAnchor
            ) || (self.tool == Tool::Pen && self.view_tools.pen.is_empty())
            {
                self.draw_path_edit(&painter, rect);
            } else if self.tool == Tool::Select {
                self.draw_select_corners(&painter, rect);
            }
        }
        if matches!(self.tool, Tool::AddAnchor | Tool::DeleteAnchor) {
            let add = (self.tool == Tool::AddAnchor) != ctx.input(|i| i.modifiers.alt);
            self.hud(
                &painter,
                rect,
                match (self.sel_index().is_some(), add) {
                    (_, true) => {
                        "Click a path's outline to add a point · Option deletes points instead"
                    }
                    (_, false) => "Click a point to delete it · Option adds points instead",
                },
            );
        }
        if self.tool == Tool::Anchor {
            self.hud(
                &painter,
                rect,
                if self.sel_index().is_none() {
                    "Click a shape to edit its points"
                } else {
                    "Click a smooth point for a corner · drag from a point for smooth handles · drag a handle to move it alone, click its end to take it in · drag a curve to bend it"
                },
            );
        }
        if self.tool == Tool::Direct {
            self.draw_guides(&painter, rect);
            // Lettering can't be edited point by point: say so (no hint otherwise).
            if self.sel_index().is_some() && self.editable_path().is_none() {
                self.hud(
                    &painter,
                    rect,
                    "Lettering is edited with its text settings, not point by point.",
                );
            }
        }
        if self.view_tools.grid {
            crate::view_tools::draw_grid_labels(&painter, rect, &self.view);
        }
        self.view_tools_canvas(ui, &resp, &painter, rect);
        self.draw_markers(&painter, rect);
        self.draw_snap(&painter, rect);
        self.isolation_bar(&ctx, ui.make_persistent_id("isolation-bar"), rect);
        self.task_bar(&ctx, ui.make_persistent_id("task-bar"), rect);
        if !space {
            self.paint_cursor(&ctx, &resp);
        }
        if (self.player.is_some() || sewing.is_some())
            && let Some(n) = needle
        {
            painter.circle_stroke(n, 6.0, Stroke::new(2.0, Color32::from_rgb(255, 60, 60)));
            painter.circle_filled(n, 2.0, Color32::from_rgb(255, 60, 60));
        }
        if self.tool == Tool::Angle {
            let msg = if self.selected_fill().is_some() {
                "Drag across the fill to set the stitch direction · Shift snaps to 15° · Esc to finish"
            } else {
                "Select a Fill object, then drag to set its stitch direction"
            };
            self.hud(&painter, rect, msg);
        }
        // (What was under the pointer when the frame began may be gone by
        // now: a tool has cut it up, or joined it to another.)
        if let Some(i) = self.hovered
            && let Some(shape) = self.doc.shapes.get(i)
            && self.angle_drag.is_none()
            && self.drag.is_none()
        {
            resp.on_hover_text_at_pointer(format!(
                "{} · {}",
                self.names.get(i).cloned().unwrap_or_default(),
                kind_name(shape.params.kind.unwrap_or(Kind::Fill))
            ));
        }
    }

    fn selected_fill(&self) -> Option<usize> {
        self.sel_index().filter(|&i| {
            self.doc.shapes[i].params.kind.unwrap_or(Kind::Fill) == Kind::Fill
                && matches!(self.doc.shapes[i].geometry, Geometry::Fill { .. })
        })
    }

    /// Double-headed line through the shape showing its fill direction.
    fn draw_angle_indicator(&self, painter: &egui::Painter, rect: Rect, i: usize) {
        let b = shape_bounds(&self.doc.shapes[i]);
        let c = self.view.to_screen(rect, b.center());
        let len = ((b.width().hypot(b.height()) / 10.0) as f32 * self.view.scale * 0.3)
            .clamp(24.0, 160.0);
        let a = self.doc.shapes[i].params.fill_angle().to_radians() as f32;
        let d = Vec2::new(a.cos(), a.sin()) * len;
        let col = Color32::from_rgb(255, 200, 60);
        let s = Stroke::new(2.0, col);
        painter.line_segment([c - d, c + d], s);
        painter.arrow(c, d, s);
        painter.arrow(c, -d, s);
        painter.circle_filled(c, 3.0, col);
    }
}

pub(crate) fn snapshot_of(d: &Document) -> Snap {
    (
        d.shapes
            .iter()
            .map(|s| (s.uid, s.params.clone(), s.color))
            .collect(),
        d.settings.clone(),
    )
}

/// `src`'s stitch type and settings onto `shape` (the type only if a shape
/// like it can be sewn that way). It keeps its own thread, its place in
/// the sewing order, where it starts and ends, its trim and stop, and
/// whether it's locked or hidden (which say nothing of how it's sewn).
pub(crate) fn give_settings(shape: &mut Shape, src: &Params) {
    let own = shape.params.clone();
    let kind = src
        .kind
        .filter(|k| allowed_kinds(shape).contains(k))
        .or(own.kind);
    shape.params = Params {
        kind,
        thread: own.thread,
        order: own.order,
        start: own.start,
        end: own.end,
        trim: own.trim,
        trim_before: own.trim_before,
        stop: own.stop,
        lock: own.lock,
        hide: own.hide,
        ..src.clone()
    };
}

/// Whether any of a shape is inside the box from `lo` to `hi`: a stretch of
/// its outline, or (the box being inside a filled shape) its fill.
pub fn touches_box(s: &Shape, lo: P, hi: P) -> bool {
    let b = shape_bounds(s);
    if b.is_empty() || b.max.x < lo.x || b.min.x > hi.x || b.max.y < lo.y || b.min.y > hi.y {
        return false;
    }
    let corners = [lo, P::new(hi.x, lo.y), hi, P::new(lo.x, hi.y)];
    let side = |a: P, b: P, c: P| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    let within = |q: P, by: f64| {
        q.x >= lo.x - by && q.x <= hi.x + by && q.y >= lo.y - by && q.y <= hi.y + by
    };
    // (A line as wide as `by` reaches that much further.)
    let crosses = |a: P, b: P, by: f64| {
        within(a, by)
            || within(b, by)
            || (0..4).any(|k| {
                let (c, d) = (corners[k], corners[(k + 1) % 4]);
                side(a, b, c) * side(a, b, d) <= 0.0 && side(c, d, a) * side(c, d, b) <= 0.0
            })
    };
    match &s.geometry {
        Geometry::Fill { rings, rule } => {
            rings
                .iter()
                .any(|r| (0..r.len()).any(|k| crosses(r[k], r[(k + 1) % r.len()], 0.0)))
                || zigzag::geom::point_inside(rings, *rule, lo)
        }
        Geometry::Stroke { lines, width } => lines
            .iter()
            .any(|(l, _)| l.windows(2).any(|w| crosses(w[0], w[1], width / 2.0))),
    }
}

pub fn shape_bounds(s: &Shape) -> Bounds {
    let mut b = Bounds::empty();
    match &s.geometry {
        Geometry::Fill { rings, .. } => rings.iter().flatten().for_each(|&p| b.add(p)),
        Geometry::Stroke { lines, .. } => lines.iter().flat_map(|(l, _)| l).for_each(|&p| b.add(p)),
    }
    b
}

/// A satin's rails (as found for planning), the rungs drawn between them,
/// and its mean column width (mm).
pub struct SatinInfo {
    pub rails: Vec<(Vec<P>, Vec<P>)>,
    pub rungs: Vec<(P, P)>,
    pub mean_width: f64,
}

impl SatinInfo {
    /// The same columns moved, turned or scaled by `m`.
    fn through(&self, m: zigzag::geom::Affine) -> SatinInfo {
        let at = |p: &P| zigzag::geom::affine_apply(m, *p);
        SatinInfo {
            rails: self
                .rails
                .iter()
                .map(|(a, b)| (a.iter().map(at).collect(), b.iter().map(at).collect()))
                .collect(),
            rungs: self.rungs.iter().map(|(a, b)| (at(a), at(b))).collect(),
            mean_width: self.mean_width * (m[0] * m[3] - m[1] * m[2]).abs().sqrt(),
        }
    }
}

impl Studio {
    /// Object `i`'s [`SatinInfo`] for showing (its rails on the canvas,
    /// its width in the Stitch panel), unless the stitches for the
    /// document as it is are still to come. Finding a satin's columns is
    /// most of the work of planning it (seconds, for a line of text in an
    /// ornate font), and the plan finds them too, on the worker when it's
    /// slow, and keeps what it finds where this looks first: so this waits
    /// for the plan, and then costs next to nothing, rather than stop the
    /// window to find them before it.
    pub fn satin_info_shown(&self, i: usize) -> Option<std::rc::Rc<SatinInfo>> {
        (!self.dirty && !self.planner.pending).then(|| self.satin_info(i))
    }

    /// Object `i`'s [`SatinInfo`], from the memo when it hasn't changed.
    ///
    /// An object a gesture is carrying has the columns it had when the
    /// gesture began, gone through the gesture's transform, as its
    /// stitches have (see `Studio::update_drag`): found again for where
    /// the pointer has taken it, a line of text would stop the window at
    /// every frame of the drag. They're found for where it lands when
    /// it's dropped and planned.
    pub fn satin_info(&self, i: usize) -> std::rc::Rc<SatinInfo> {
        let carried = self.drag.as_ref().filter(|d| {
            d.carried.contains(&i)
                && d.base
                    .shapes
                    .get(i)
                    .is_some_and(|b| b.uid == self.doc.shapes[i].uid)
        });
        match carried {
            Some(d) => {
                let was = self.satin_info_of(&d.base.shapes[i], d.base.rev());
                if d.m == zigzag::geom::IDENTITY {
                    was
                } else {
                    std::rc::Rc::new(was.through(d.m))
                }
            }
            None => self.satin_info_of(&self.doc.shapes[i], self.doc.rev()),
        }
    }

    /// [`SatinInfo`] for `s`, an object of the document at revision `rev`.
    fn satin_info_of(&self, s: &Shape, rev: u64) -> std::rc::Rc<SatinInfo> {
        use std::hash::{Hash, Hasher};
        let key = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (s.uid, rev).hash(&mut h);
            format!("{:?}", s.params).hash(&mut h);
            // Moved without the SVG changing (a drag): the first point says so.
            let first = match &s.geometry {
                Geometry::Fill { rings, .. } => rings.first().and_then(|r| r.first()).copied(),
                Geometry::Stroke { lines, .. } => lines.first().and_then(|l| l.0.first()).copied(),
            };
            first.map(|p| (p.x.to_bits(), p.y.to_bits())).hash(&mut h);
            h.finish()
        };
        if let Some((k, v)) = &*self.satin_memo.borrow()
            && *k == key
        {
            return v.clone();
        }
        let mut rails = Vec::new();
        let mut rungs = Vec::new();
        let mut widths = Vec::new();
        for r in design::satin_rails(s)
            .iter()
            .filter_map(|r| r.as_ref().ok())
        {
            rails.push((r.a.clone(), r.b.clone()));
            rungs.extend(zigzag::stitch::satin::pairs(r, 25.0));
            widths.extend(
                zigzag::stitch::satin::pairs(r, 10.0)
                    .into_iter()
                    .map(|(a, b)| a.dist(b)),
            );
        }
        let mean_width = if widths.is_empty() {
            0.0
        } else {
            widths.iter().sum::<f64>() / widths.len() as f64 / 10.0
        };
        let info = std::rc::Rc::new(SatinInfo {
            rails,
            rungs,
            mean_width,
        });
        *self.satin_memo.borrow_mut() = Some((key, info.clone()));
        info
    }
}

/// Average satin column width (mm) for a shape, for the automatic underlay choice.
pub fn mean_satin_width(s: &Shape) -> f64 {
    let ws: Vec<f64> = design::satin_rails(s)
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .flat_map(|r| {
            zigzag::stitch::satin::pairs(r, 10.0)
                .into_iter()
                .map(|(a, b)| a.dist(b))
        })
        .collect();
    if ws.is_empty() {
        0.0
    } else {
        ws.iter().sum::<f64>() / ws.len() as f64 / 10.0
    }
}

/// Precise scrolling (a trackpad, its momentum after the fingers lift, a
/// Magic Mouse) moves the content at once, as the system's own apps do.
/// egui eases a step of 8 points or more in over a tenth of a second,
/// which is right for a wheel's big notches but makes a trackpad's quick
/// flicks and its momentum lag and float: those steps are split into
/// pieces under that, which egui applies in the frame they come in. (A
/// wheel's notches, in lines, keep their easing.)
pub(crate) fn immediate_scrolling(events: &mut Vec<egui::Event>) {
    /// Under egui's threshold for easing (8 points).
    const PIECE: f32 = 7.5;
    if !events.iter().any(|e| {
        matches!(e, egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, .. } if delta.length() >= PIECE)
    }) {
        return;
    }
    let mut out = Vec::with_capacity(events.len() + 8);
    for e in events.drain(..) {
        match e {
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                phase: egui::TouchPhase::Move,
                source,
                modifiers,
            } if delta.length() >= PIECE => {
                let n = (delta.length() / PIECE).ceil();
                for _ in 0..n as usize {
                    out.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: delta / n,
                        phase: egui::TouchPhase::Move,
                        source,
                        modifiers,
                    });
                }
            }
            e => out.push(e),
        }
    }
    *events = out;
}

impl Studio {
    /// Answer one of the panel agent's tool calls (see [`Studio::answer_call`]).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn answer_mcp_call(
        &mut self,
        name: &str,
        args: &serde_json::Value,
    ) -> crate::mcp::ToolResult {
        self.answer_call(name, args, true)
    }

    /// Answer one tool call. The panel's agent's (`panel`) go to the
    /// document it's working on, in front or not: the one its prompt was
    /// sent from, or one it has opened or switched to since. An agent
    /// connected from outside works on the one in front.
    pub(crate) fn answer_call(
        &mut self,
        name: &str,
        args: &serde_json::Value,
        panel: bool,
    ) -> crate::mcp::ToolResult {
        let Some(chat) = self.agent_tab().filter(|_| panel) else {
            return self.run_mcp_call(name, args);
        };
        let target = self
            .agent
            .follow
            .and_then(|rec| self.tab_of(rec))
            .unwrap_or(chat);
        let moves = changes_tabs(name, args);
        if target != self.tabs.active && moves {
            return crate::mcp::ToolResult::error(
                "The person is looking at another document while you work on this one: open, switch or make documents when they're back on it.",
            );
        }
        if !moves {
            return self.visit(target, |s| s.run_mcp_call(name, args));
        }
        // It opens, makes or switches documents itself: the one that
        // comes forward is the one it's working on from here (its chat
        // stays with the document it was asked in).
        let (before, asked_in) = (self.session.rec, self.tab_infos()[chat].name.clone());
        let r = self.run_mcp_call(name, args);
        if self.session.rec != before {
            self.agent.follow = Some(self.session.rec);
            if !self.agent.running() {
                self.agent.log.push(crate::agent::Entry::Info(format!(
                    "{} is working here, from the chat in “{asked_in}”.",
                    self.agent.kind.name()
                )));
            }
        }
        r
    }
}

/// A tool call that opens, makes or brings forward a document (in a batch
/// too), which can't be done on one that isn't in front.
fn changes_tabs(name: &str, args: &serde_json::Value) -> bool {
    const TABS: [&str; 3] = ["open_file", "new_document", "switch_document"];
    TABS.contains(&name)
        || (name == "batch"
            && args["steps"].as_array().is_some_and(|steps| {
                steps
                    .iter()
                    .any(|st| st["tool"].as_str().is_some_and(|t| TABS.contains(&t)))
            }))
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_connection_the_planner_made_is_clicked_into_a_route() {
        use serde_json::json;
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 900.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(None, None),
            );
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20">
            <rect id="left" x="0" y="0" width="10" height="10" fill="#aa0000"/>
            <rect id="right" x="16" y="0" width="10" height="10" fill="#aa0000"/></svg>"##;
        let s = h.state_mut();
        assert!(
            !s.run_tool("add_svg", &json!({ "svg": svg, "replace": true }))
                .is_error
        );
        // Sewn across the 6 mm between them by the document's Connect.
        assert!(
            !s.run_tool("set_document", &json!({ "connect_mm": 20 }))
                .is_error
        );
        s.set_tool(Tool::Select);
        h.run_steps(4);
        assert_eq!(h.state().design.bridges.len(), 1);
        let (a, b) = h.state().design.bridges[0];
        let right = h.state().names.iter().position(|n| n == "right").unwrap();
        assert!(h.state().doc.shapes[right].params.via.is_none());
        // A click on it takes it in hand: yellow, with a dot to pull a
        // point out of, and the design as it was.
        let at = h
            .state()
            .view
            .to_screen(h.state().canvas_rect, a.lerp(b, 0.25));
        let (cuts, undo) = (h.state().design.trim_count(), h.state().undo.len());
        h.hover_at(at);
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("Reshape this connection").as_ref()).click();
        h.run_steps(3);
        let uid = h.state().doc.shapes[right].uid;
        assert_eq!(h.state().route_active, Some(uid));
        assert!(
            h.state().doc.shapes[right].params.via.is_none(),
            "not changed yet"
        );
        assert_eq!(h.state().undo.len(), undo);
        // Reshaped (a point pulled out of its middle): the object's own
        // route from here, in one step.
        let mid = h
            .state()
            .view
            .to_screen(h.state().canvas_rect, a.lerp(b, 0.5));
        h.hover_at(mid);
        h.run_steps(1);
        h.drag_at(mid);
        h.run_steps(1);
        h.hover_at(mid + Vec2::new(0.0, 15.0));
        h.run_steps(1);
        h.hover_at(mid + Vec2::new(0.0, 30.0));
        h.run_steps(1);
        h.drop_at(mid + Vec2::new(0.0, 30.0));
        h.run_steps(3);
        let s = h.state();
        let right = s.names.iter().position(|n| n == "right").unwrap();
        assert_eq!(
            s.doc.shapes[right].params.via.as_ref().map(Vec::len),
            Some(1)
        );
        assert_eq!(s.undo.len(), undo + 1);
        assert_eq!(s.design.routes.len(), 1);
        assert_eq!(s.design.trim_count(), cuts);
        // A press somewhere else lets it go: no yellow left behind.
        let away = s.canvas_rect.left_top() + Vec2::new(30.0, 30.0);
        h.hover_at(away);
        h.run_steps(1);
        h.drag_at(away);
        h.run_steps(1);
        h.drop_at(away);
        h.run_steps(2);
        assert_eq!(h.state().route_active, None);
        assert!(h.query_by_label(crate::locale::tr("Thread route point 1").as_ref()).is_none());
    }

    #[test]
    fn a_pending_plan_keeps_the_route_in_hand() {
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 900.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(None, None),
            );
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="30mm" viewBox="0 0 80 30">
            <rect id="left" x="0" y="0" width="10" height="10" fill="#aa0000"/>
            <rect id="right_via=0:20" x="60" y="0" width="10" height="10" fill="#aa0000"/>
        </svg>"##;
        h.state_mut()
            .set_document(zigzag::document::Document::from_svg(svg, "route", None).unwrap());
        h.state_mut().set_tool(Tool::Select);
        h.run_steps(4);
        let uid = h.state().doc.shapes[1].uid;
        assert_eq!(h.state().design.routes.len(), 1);
        let drag = RouteDrag {
            uid,
            k: 0,
            insert: false,
            at: P::new(0.0, 200.0),
        };
        let s = h.state_mut();
        s.route_active = Some(uid);
        s.route_drag = Some(drag);
        // Hold the pending flag for a frame, independent of worker timing.
        s.planner.pending = true;
        h.run_steps(1);
        assert!(!h.state().plan_is_current());
        assert_eq!(h.state().route_active, Some(uid));
        assert_eq!(h.state().route_drag, Some(drag));
        assert!(h.query_by_label(crate::locale::tr("Thread route point 1").as_ref()).is_none());
    }

    #[test]
    fn a_thread_route_is_reshaped_by_its_points_on_the_canvas() {
        use serde_json::json;
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 900.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(None, None),
            );
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="20mm" viewBox="0 0 80 20">
            <rect id="left" x="0" y="0" width="10" height="10" fill="#aa0000"/>
            <rect id="right" x="60" y="0" width="10" height="10" fill="#aa0000"/></svg>"##;
        let s = h.state_mut();
        assert!(
            !s.run_tool("add_svg", &json!({ "svg": svg, "replace": true }))
                .is_error
        );
        assert!(
            !s.run_tool(
                "set_object",
                &json!({ "object": "right", "route_mm": [[0.0, 20.0]] })
            )
            .is_error
        );
        s.set_tool(Tool::Select);
        h.run_steps(4);
        // Nothing in hand: no points to take hold of. Its object selected:
        // there they are.
        assert!(h.query_by_label(crate::locale::tr("Thread route point 1").as_ref()).is_none());
        let right = h.state().names.iter().position(|n| n == "right").unwrap();
        h.state_mut().set_selection(&[right]);
        h.run_steps(2);
        h.get_by_label(crate::locale::tr("Thread route point 1").as_ref());
        let via = |h: &Harness<'_, Studio>| {
            let s = h.state();
            let i = s.names.iter().position(|n| n == "right").unwrap();
            s.doc.shapes[i].params.via.clone().unwrap()
        };
        let screen =
            |h: &Harness<'_, Studio>, q: P| h.state().view.to_screen(h.state().canvas_rect, q);
        // Its one point, dragged 10 mm down: the route goes through there.
        let at = screen(&h, P::new(0.0, 200.0));
        let undo = h.state().undo.len();
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        let to = screen(&h, P::new(0.0, 300.0));
        h.hover_at(at + (to - at) * 0.5);
        h.run_steps(1);
        h.hover_at(to);
        h.run_steps(1);
        h.drop_at(to);
        h.run_steps(3);
        let v = via(&h);
        assert_eq!(v.len(), 1);
        assert!((v[0].0).abs() < 0.3 && (v[0].1 - 30.0).abs() < 0.3, "{v:?}");
        assert_eq!(h.state().undo.len(), undo + 1, "one step");
        // The dot in the middle of a stretch, pulled out: a point more.
        let (_, way) = h.state().design.routes[0].clone();
        let mid = way[1].lerp(way[2], 0.5);
        let at = screen(&h, mid);
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        let to = at + Vec2::new(0.0, 40.0);
        h.hover_at(at + Vec2::new(0.0, 20.0));
        h.run_steps(1);
        h.hover_at(to);
        h.run_steps(1);
        h.drop_at(to);
        h.run_steps(3);
        assert_eq!(via(&h).len(), 2, "{:?}", via(&h));
        // And a point right-clicked goes.
        h.get_by_label(crate::locale::tr("Thread route point 1").as_ref()).click_secondary();
        h.run_steps(3);
        assert_eq!(via(&h).len(), 1);
    }
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn a_trackpad_flick_moves_the_content_in_the_frame_it_comes_in() {
        use egui::{Event, MouseWheelSource, MouseWheelUnit, TouchPhase};
        let wheel = |unit, dy: f32| Event::MouseWheel {
            unit,
            delta: egui::vec2(0.0, dy),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        // How far egui scrolls in the frame a flick comes in.
        let first_frame = |events: Vec<Event>| {
            let ctx = egui::Context::default();
            let mut moved = egui::Vec2::ZERO;
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| moved = ui.input(|i| i.smooth_scroll_delta));
            out.textures_delta.clear();
            moved.y
        };
        let flick = vec![wheel(MouseWheelUnit::Point, 30.0)];
        let mut split = flick.clone();
        immediate_scrolling(&mut split);
        assert!(first_frame(flick) < 29.0, "egui on its own eases it in");
        assert!(
            (first_frame(split.clone()) - 30.0).abs() < 1e-3,
            "all of it, at once"
        );
        assert!(split.len() >= 4);
        // A wheel's notch keeps its easing; a small step is left as it is.
        let mut other = vec![
            wheel(MouseWheelUnit::Line, 1.0),
            wheel(MouseWheelUnit::Point, 5.0),
        ];
        immediate_scrolling(&mut other);
        assert_eq!(other.len(), 2);
    }

    fn studio(select: Option<usize>) -> Harness<'static, Studio> {
        let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/badge.svg"));
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 1500.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(Some(path), select),
            );
        h.run_steps(4);
        h
    }

    fn index_of(h: &Harness<'_, Studio>, name: &str) -> usize {
        h.state()
            .names
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("{name} not in {:?}", h.state().names))
    }

    fn kind(h: &Harness<'_, Studio>, i: usize) -> Option<Kind> {
        h.state().doc.shapes[i].params.kind
    }

    #[test]
    fn selecting_does_not_create_undo_steps() {
        for sel in 0..4 {
            let h = studio(Some(sel));
            assert!(
                h.state().undo.is_empty(),
                "selecting shape {sel} registered an edit"
            );
            assert!(!h.state().modified);
        }
    }

    #[test]
    fn type_buttons_change_stitch_type_and_undo_restores() {
        let mut h = studio(None);
        let sun = index_of(&h, "sun");
        h.state_mut().select_index(Some(sun));
        h.run_steps(2);
        assert_eq!(kind(&h, sun), Some(Kind::Fill));
        let before = h.state().design.stitch_count();

        h.get_by_label(crate::locale::tr("Run").as_ref()).click();
        h.run_steps(3);
        assert_eq!(kind(&h, sun), Some(Kind::Run));
        assert_ne!(
            h.state().design.stitch_count(),
            before,
            "design was re-planned"
        );
        assert!(h.state().modified);

        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        h.run_steps(3);
        assert_eq!(kind(&h, sun), Some(Kind::Fill));
        assert_eq!(h.state().design.stitch_count(), before);

        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::Z);
        h.run_steps(3);
        assert_eq!(kind(&h, sun), Some(Kind::Run));

        // An 11 mm disc is too wide for a satin column: it's filled, and the
        // checks say why.
        h.get_by_label(crate::locale::tr("Satin").as_ref()).click();
        h.run_steps(3);
        assert_eq!(kind(&h, sun), Some(Kind::Satin));
        assert!(
            h.state()
                .issues
                .iter()
                .any(|x| x.shape == Some(sun) && x.message.contains("filled instead"))
        );
    }

    #[test]
    fn keyboard_shortcuts_set_type() {
        let mut h = studio(None);
        let swoosh = index_of(&h, "swoosh");
        h.state_mut().select_index(Some(swoosh));
        h.run_steps(1);
        let (undo, stitches) = (h.state().undo.len(), h.state().design.stitch_count());
        h.key_press(Key::R);
        h.run_steps(2);
        assert_eq!(kind(&h, swoosh), Some(Kind::Run));
        // An edit like any other: undoable, unsaved, and re-planned.
        assert_eq!(h.state().undo.len(), undo + 1);
        assert!(h.state().modified);
        assert_ne!(h.state().design.stitch_count(), stitches);
        // Fill isn't offered for open strokes, so F does nothing.
        h.key_press(Key::F);
        h.run_steps(2);
        assert_eq!(kind(&h, swoosh), Some(Kind::Run));
    }

    #[test]
    fn list_and_canvas_clicks_select_objects() {
        let mut h = studio(None);
        h.get_by_label(crate::locale::tr("swoosh").as_ref()).click();
        h.run_steps(2);
        assert_eq!(h.state().sel_index(), Some(index_of(&h, "swoosh")));

        let sun = index_of(&h, "sun");
        let c = shape_bounds(&h.state().doc.shapes[sun]).center();
        let at = h.state().view.to_screen(h.state().canvas_rect, c);
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        h.drop_at(at);
        h.run_steps(2);
        assert_eq!(h.state().sel_index(), Some(sun));
    }

    #[test]
    fn angle_tool_drag_sets_fill_angle() {
        let mut h = studio(None);
        let sun = index_of(&h, "sun");
        h.state_mut().select_index(Some(sun));
        h.state_mut().tool = Tool::Angle;
        h.run_steps(2);
        let c = shape_bounds(&h.state().doc.shapes[sun]).center();
        let a = h.state().view.to_screen(h.state().canvas_rect, c);
        let steps = [a, a + Vec2::new(20.0, 20.0), a + Vec2::new(60.0, 60.0)];
        h.hover_at(steps[0]);
        h.run_steps(1);
        h.drag_at(steps[0]);
        h.run_steps(1);
        for &p in &steps[1..] {
            h.hover_at(p);
            h.run_steps(1);
        }
        h.drop_at(steps[2]);
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes[sun].params.angle, Some(45.0));
        assert_eq!(h.state().undo.len(), 1, "one drag = one undo step");
    }

    #[test]
    fn clicks_select_whole_groups_and_command_click_one_object() {
        let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/groups.svg"));
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 1500.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(Some(path), None),
            );
        h.run_steps(4);
        assert_eq!(h.state().doc.shapes.len(), 7);
        let petal = 0;
        let flower = h.state().group_members("flower");
        assert_eq!(flower.len(), 5);
        let at = h.state().view.to_screen(
            h.state().canvas_rect,
            shape_bounds(&h.state().doc.shapes[petal]).center(),
        );
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        h.drop_at(at);
        h.run_steps(2);
        let mut sel = h.state().sel_indices();
        sel.sort_unstable();
        assert_eq!(
            sel, flower,
            "a click selects the outermost group, not the whole layer"
        );

        h.key_down(Key::Escape);
        h.run_steps(1);
        h.state_mut().click_select(petal, false, true);
        h.run_steps(1);
        assert_eq!(
            h.state().sel_indices(),
            vec![petal],
            "⌘-click picks one object"
        );

        // The Layers panel lists the groups.
        h.get_by_label(crate::locale::tr("flower").as_ref());
        h.get_by_label(crate::locale::tr("Group").as_ref());
    }

    fn groups_studio() -> Harness<'static, Studio> {
        let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/groups.svg"));
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 1500.0))
            // Real frame times, so two clicks make a double-click.
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(Some(path), None),
            );
        h.run_steps(4);
        h
    }

    fn screen_center(h: &Harness<'_, Studio>, i: usize) -> Pos2 {
        h.state().view.to_screen(
            h.state().canvas_rect,
            shape_bounds(&h.state().doc.shapes[i]).center(),
        )
    }

    fn drag_by(h: &mut Harness<'_, Studio>, from: Pos2, by: Vec2) {
        h.hover_at(from);
        h.run_steps(1);
        h.drag_at(from);
        h.run_steps(1);
        for k in 1..=4 {
            h.hover_at(from + by * (k as f32 / 4.0));
            h.run_steps(1);
        }
        h.drop_at(from + by);
        h.run_steps(3);
    }

    fn double_click(h: &mut Harness<'_, Studio>, at: Pos2) {
        h.hover_at(at);
        // Long enough after any earlier click not to make a triple-click.
        h.run_steps(30);
        for _ in 0..2 {
            h.drag_at(at);
            h.run_steps(1);
            h.drop_at(at);
            h.run_steps(1);
        }
        h.run_steps(2);
    }

    fn sorted_sel(h: &Harness<'_, Studio>) -> Vec<usize> {
        let mut v = h.state().sel_indices();
        v.sort_unstable();
        v
    }

    #[test]
    fn dragging_moves_the_whole_group_until_you_go_into_it() {
        let mut h = groups_studio();
        // Clicks here land on art the task bar would cover.
        h.state_mut().dock.task_bar = false;
        let petal = 0;
        let flower = h.state().group_members("flower");
        let petals = h.state().group_members("petals");
        let center_of =
            |h: &Harness<'_, Studio>, i: usize| shape_bounds(&h.state().doc.shapes[i]).center();
        let before: Vec<P> = (0..7).map(|i| center_of(&h, i)).collect();

        // A plain drag on a petal moves the whole flower.
        let at = screen_center(&h, petal);
        drag_by(&mut h, at, Vec2::new(60.0, 0.0));
        assert_eq!(sorted_sel(&h), flower);
        for (i, b) in before.iter().enumerate() {
            let moved = (center_of(&h, i) - *b).len() > 1.0;
            assert_eq!(moved, flower.contains(&i), "object {i}");
        }
        assert_eq!(h.state().undo.len(), 1);

        // Double-click goes into the flower: a click now picks the petals group.
        let at = screen_center(&h, petal);
        double_click(&mut h, at);
        assert_eq!(h.state().layout.isolated, vec!["flower".to_string()]);
        assert_eq!(sorted_sel(&h), petals);
        h.get_by_label(crate::locale::tr("Exit Group").as_ref());

        // Again: into the petals, and a drag moves one petal.
        let at = screen_center(&h, petal);
        double_click(&mut h, at);
        assert_eq!(
            h.state().layout.isolated,
            vec!["flower".to_string(), "petals".to_string()]
        );
        assert_eq!(sorted_sel(&h), vec![petal]);
        let other = center_of(&h, 1);
        let mine = center_of(&h, petal);
        let at = screen_center(&h, petal);
        drag_by(&mut h, at, Vec2::new(0.0, 50.0));
        assert!((center_of(&h, petal) - mine).len() > 1.0, "the petal moved");
        assert!(
            (center_of(&h, 1) - other).len() < 1e-6,
            "its neighbour didn't"
        );

        // Esc backs out one level at a time, selecting the group it left.
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert_eq!(h.state().layout.isolated, vec!["flower".to_string()]);
        assert_eq!(sorted_sel(&h), petals);
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(h.state().layout.isolated.is_empty());
        assert_eq!(sorted_sel(&h), flower);

        // Select All inside a group means the group.
        let at = screen_center(&h, petal);
        double_click(&mut h, at);
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        h.run_steps(2);
        assert_eq!(sorted_sel(&h), flower);

        // Clicking art outside the group leaves it.
        let line = 5;
        assert!(!flower.contains(&line));
        let at = screen_center(&h, line);
        drag_by(&mut h, at, Vec2::ZERO);
        assert!(h.state().layout.isolated.is_empty());
        let lines = h
            .state()
            .group_members(&h.state().doc.shapes[line].groups[0]);
        assert_eq!(sorted_sel(&h), lines);
    }

    /// Every machine format on the Export menu also opens, and places into
    /// another design, with every stitch where the file has it.
    #[test]
    fn machine_files_open_and_place_stitch_for_stitch() {
        use std::collections::HashSet;
        use zigzag::formats::read::read_stitch_file;
        use zigzag::geom::Bounds;
        let dir = std::env::temp_dir().join(format!("tl-machine-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let badge = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/badge.svg"));
        let mut source = Studio::with_file(Some(badge.clone()), None);
        let bounds = |pts: &[P]| {
            let mut b = Bounds::empty();
            pts.iter().for_each(|p| b.add(*p));
            b
        };
        // Every stitch of the file is in the plan, the whole design moved
        // by one shift (a file's origin isn't the hoop's center).
        let same_stitches = |s: &mut Studio, file: &[P], what: &str| {
            s.plan_now();
            let plan: Vec<P> = s
                .design
                .blocks
                .iter()
                .flat_map(|b| b.runs.iter().flat_map(|r| r.pts.iter().copied()))
                .collect();
            let shift = bounds(&plan).min - bounds(file).min;
            let have: HashSet<(i64, i64)> = plan
                .iter()
                .map(|q| {
                    let q = *q - shift;
                    assert!(
                        (q.x - q.x.round()).abs() < 0.01 && (q.y - q.y.round()).abs() < 0.01,
                        "{what}: {q:?} is off the file's 0.1 mm grid"
                    );
                    (q.x.round() as i64, q.y.round() as i64)
                })
                .collect();
            for p in file {
                assert!(
                    have.contains(&(p.x.round() as i64, p.y.round() as i64)),
                    "{what}: the stitch at {p:?} moved or went missing"
                );
            }
        };
        for ext in ["pes", "dst", "exp", "jef", "vp3"] {
            let path = dir.join(format!("badge.{ext}"));
            source.export_to(ext, &path).unwrap();
            let file = read_stitch_file(&std::fs::read(&path).unwrap(), ext).unwrap();
            let runs: usize = file.blocks.iter().map(|b| b.runs.len()).sum();
            let pts: Vec<P> = file
                .blocks
                .iter()
                .flat_map(|b| b.runs.iter().flatten().copied())
                .collect();
            assert!(pts.len() > 1000, "{ext}: {} stitches read", pts.len());
            let size = bounds(&pts);
            let manual = |s: &Studio, idx: &[usize]| {
                idx.iter()
                    .all(|&i| s.doc.shapes[i].params.kind == Some(Kind::Manual))
            };

            // Open.
            let mut s = Studio::with_file(Some(path.clone()), None);
            assert!(s.status.starts_with("Opened"), "{ext}: {}", s.status);
            let all: Vec<usize> = (0..s.doc.shapes.len()).collect();
            assert_eq!(all.len(), runs, "{ext}: an object for each run");
            assert!(manual(&s, &all), "{ext}: opened as manual stitches");
            assert!(s.doc.path.is_none(), "{ext}: never saved over as SVG");
            same_stitches(&mut s, &pts, &format!("open {ext}"));

            // Place, into an empty design.
            let mut s = Studio::with_file(None, None);
            s.place_svg(&path);
            assert!(s.status.starts_with("Placed"), "{ext}: {}", s.status);
            let added = s.sel_indices();
            assert_eq!(added.len(), runs, "{ext}: every run placed and selected");
            assert!(manual(&s, &added), "{ext}: placed as manual stitches");
            same_stitches(&mut s, &pts, &format!("place {ext}"));

            // Place, beside artwork that's already there: at the size it
            // was digitized, the artwork untouched, one undo step.
            let mut s = Studio::with_file(Some(badge.clone()), None);
            let before = s.doc.shapes.len();
            s.place_svg(&path);
            assert!(s.status.starts_with("Placed"), "{ext}: {}", s.status);
            let added = s.sel_indices();
            assert_eq!(s.doc.shapes.len(), before + runs, "{ext}");
            assert!(added.iter().all(|&i| i >= before), "{ext}: {added:?}");
            assert!(manual(&s, &added), "{ext}");
            assert!(
                !manual(&s, &[0]),
                "{ext}: the artwork keeps its stitch type"
            );
            let b = s.art_bounds(&added);
            // (A manual run's 0.4 mm line: 0.2 mm past its points all round.)
            assert!(
                (b.width() - size.width() - 4.0).abs() < 0.5
                    && (b.height() - size.height() - 4.0).abs() < 0.5,
                "{ext}: placed {}x{}, the file is {}x{}",
                b.width(),
                b.height(),
                size.width(),
                size.height()
            );
            assert_eq!(s.undo.len(), 1, "{ext}");
        }
        // A file that isn't what its name says: an error, nothing added.
        let bad = dir.join("bad.vp3");
        std::fs::write(&bad, b"not a vp3").unwrap();
        let mut s = Studio::with_file(None, None);
        let before = s.doc.shapes.len();
        s.place_svg(&bad);
        assert!(s.status.starts_with("Couldn't read"), "{}", s.status);
        assert_eq!(s.doc.shapes.len(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_artwork_is_scaled_to_fit_the_hoop() {
        let dir = std::env::temp_dir().join(format!("tl-fit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.svg");
        std::fs::write(
            &path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="300mm" height="150mm" viewBox="0 0 300 150">
              <rect width="300" height="150" fill="#2f4858"/>
              <circle cx="150" cy="75" r="40" fill="#e76f51"/>
            </svg>"##,
        )
        .unwrap();
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 1500.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(Some(path.clone()), None),
            );
        h.run_steps(4);
        let all: Vec<usize> = (0..h.state().doc.shapes.len()).collect();
        let b = h.state().art_bounds(&all);
        assert!((b.width() - 960.0).abs() < 2.0, "96 mm wide: {}", b.width());
        assert!(b.center().len() < 1.0, "centered");
        assert!(
            h.state().status.contains("scaled to 32%"),
            "{}",
            h.state().status
        );
        assert!(h.state().sel_indices().is_empty(), "nothing left selected");
        assert!(!h.state().design_over_hoop());
        assert_eq!(h.state().undo.len(), 1);

        // ⌘Z: full size again.
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        h.run_steps(3);
        assert!((h.state().art_bounds(&all).width() - 3000.0).abs() < 2.0);

        // Fit to Hoop works on demand, and grows small art too.
        h.state_mut().set_selection(&[1]);
        assert!(h.state_mut().fit_to_hoop(false).is_some());
        h.run_steps(2);
        let c = h.state().art_bounds(&[1]);
        assert!((c.width() - 960.0).abs() < 2.0, "{}", c.width());

        // Artwork that already fits opens as it is.
        let mut h = groups_studio();
        assert!(h.state().undo.is_empty());
        h.run_steps(1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_and_undo() {
        let mut h = studio(None);
        let n = h.state().doc.shapes.len();
        let sun = index_of(&h, "sun");
        h.state_mut().select_index(Some(sun));
        h.run_steps(1);
        h.key_press(Key::Delete);
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n - 1);
        assert!(!h.state().names.contains(&"sun".to_string()));
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), n);
    }

    #[test]
    fn document_toggles_replan_and_are_undoable() {
        let mut h = studio(None);
        h.state_mut().prefs.advanced = true;
        h.run_steps(2);
        let before = h.state().design.stitch_count();
        h.get_by_label(crate::locale::tr("Remove overlaps").as_ref()).click();
        h.run_steps(3);
        assert!(!h.state().doc.settings.remove_overlaps);
        assert_ne!(
            h.state().design.stitch_count(),
            before,
            "re-planned with the hidden stitches back"
        );
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        h.run_steps(3);
        assert!(h.state().doc.settings.remove_overlaps);
    }

    #[test]
    fn angles_normalize_to_half_turn() {
        assert_eq!(normalize_angle(135.0), -45.0);
        assert_eq!(normalize_angle(-135.0), 45.0);
        assert_eq!(normalize_angle(90.0), 90.0);
        assert_eq!(normalize_angle(-90.0), 90.0);
        // (However far round: an agent can send anything.)
        assert_eq!(normalize_angle(1e300).abs() <= 90.0, true);
        assert_eq!(normalize_angle(360.0 + 30.0), 30.0);
    }
}
