//! Every menu command in one place. The same list drives the macOS menu bar,
//! the in-window menus on other systems, and keyboard shortcuts.

use crate::app::{History, Studio, Tool};
use crate::dock::PanelId;
use crate::shapes::ShapeKind;
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};
use zigzag::document::Pathfinder;
use zigzag::geom::{rotate_about, scale_about, translation};
use zigzag::params::Kind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// Object › Route Thread Along Path, Edit Thread Route, Clear Thread Route.
    RouteThread,
    /// Object › Use as Motif.
    UseAsMotif,
    EditRoute,
    ClearRoute,
    New,
    Open,
    /// File › Open Recent: the file at this place in the list (see
    /// `recent.rs`), and Clear Menu at its foot.
    OpenRecent(usize),
    ClearRecent,
    /// File › Close: the tab in front (asks first if it has unsaved changes).
    CloseTab,
    NextTab,
    PreviousTab,
    Place,
    Save,
    SaveAs,
    Export(&'static str),
    /// File › Print Worksheet: the worksheet opened in the browser, which
    /// prints it or saves it as a PDF.
    PrintWorksheet,
    /// File › Share…: a page for the design at zigzag.diy.
    Share,
    SendToSkitch,
    Undo,
    Redo,
    Copy,
    Paste,
    Duplicate,
    Delete,
    SelectAll,
    Deselect,
    Kind(Kind),
    FlipH,
    FlipV,
    RotateLeft,
    RotateRight,
    CenterInHoop,
    FitToHoop,
    BringToFront,
    BringForward,
    SendBackward,
    SendToBack,
    /// Object › Group / Ungroup: a group made of the selection, or the
    /// selection taken out of its group.
    Group,
    Ungroup,
    GroupColors,
    AddText,
    Tool(Tool),
    ToggleGrid,
    ToggleSmartGuides,
    /// Show lengths in this unit (View › Units).
    Units(crate::units::Unit),
    /// The contextual task bar under the selection.
    ToggleTaskBar,
    /// Collapse the right dock to icons (or expand it).
    IconicPanels,
    /// Put every panel back where it started.
    ResetPanels,
    /// Show the prompt bar and put the cursor in it.
    AskAgent,
    /// Open the issues list (in the status bar).
    ShowIssues,
    TransformAgain,
    /// Object › Rotate…: the Rotate tool's window, for an exact angle.
    RotateDialog,
    Pathfinder(zigzag::document::Pathfinder),
    /// Object › Pathfinder › Repeat: the last Pathfinder operation again.
    RepeatPathfinder,
    OffsetPath,
    OutlineStroke,
    /// Object › Path › Add Outline: a stroke along a filled shape's edge,
    /// an object of its own to sew.
    AddOutline,
    /// Object › Path › Remove Outline: a shape's outline, taken off.
    RemoveOutline,
    /// Object › Break into Columns: a satin shape as the columns it's sewn
    /// as, two-rail satins of their own to adjust.
    BreakIntoColumns,
    /// Object › Path › Release Compound Path: one object per separate shape.
    ReleaseCompound,
    SimplifyPath,
    /// Object › Simplify Design…: fewer threads, small details and trims.
    SimplifyDesign,
    RoundCorners,
    /// Edit › Copy / Paste Stitch Settings (Ink/Stitch's Duplicate Params).
    CopySettings,
    PasteSettings,
    /// Edit › Select Same Stitch Type.
    SelectSameKind,
    /// Object › Path › Reverse Direction: sew the selection's paths the
    /// other way (a satin from its other end).
    ReversePath,
    /// Object › Test Swatches….
    TestSwatches,
    /// Type › Create Outlines: lettering into plain paths.
    CreateOutlines,
    /// Type › Convert to Text: outlines made from text back into text.
    ConvertToText,
    /// Type › Change Case.
    ChangeCase(zigzag::document::Case),
    /// Type › Align.
    AlignText(zigzag::document::Align),
    /// Type › Type on a Path: the selected text onto the selected path.
    TypeOnPath,
    CleanUp,
    ToggleStitchLines,
    TogglePoints,
    ToggleJumps,
    /// Tint where stitches pile up (View › Density Map).
    ToggleDensity,
    /// Number the objects in sewing order on the canvas.
    ToggleOrder,
    /// Draw the stitches on the GPU (off: egui's painter, as before; for
    /// comparing the two, or a GL driver that gets the shader wrong).
    /// ZigZag › Settings… (in Edit where there's no app menu).
    Settings,
    /// Object › Lock, Unlock All, Hide, Show All (Illustrator's, with
    /// its ⌘2 and ⌘3): what's locked can't be selected on the canvas;
    /// what's hidden isn't shown or sewn.
    Lock,
    UnlockAll,
    Hide,
    ShowAll,
    /// ZigZag › Check for Updates… (in Help where there's no app menu).
    CheckForUpdates,
    /// Help › Report an Issue…: a new issue on GitHub, in the browser.
    ReportIssue,
    /// Help › Contact Support…: a message to ZigZag's people, by way of
    /// zigzag.diy (see `support.rs`).
    ContactSupport,
    /// Help › ZigZag on GitHub: its page there, in the browser.
    GitHub,
    /// Help › Show Crash Logs: the folder they're kept in.
    CrashLogs,
    /// About ZigZag (the app menu's on a Mac, Help's elsewhere).
    About,
    /// Quit ZigZag (the app menu's on a Mac, File's elsewhere): asks
    /// about unsaved changes first.
    Quit,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    PlayPause,
    Panel(PanelId),
    ToggleLeftDock,
    ToggleRightDock,
}

/// A keyboard shortcut. `cmd` is ⌘ on macOS and Ctrl elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sc {
    pub key: Key,
    pub cmd: bool,
    pub shift: bool,
}

const fn cmd(key: Key) -> Option<Sc> {
    Some(Sc {
        key,
        cmd: true,
        shift: false,
    })
}
const fn cmd_shift(key: Key) -> Option<Sc> {
    Some(Sc {
        key,
        cmd: true,
        shift: true,
    })
}
const fn shift(key: Key) -> Option<Sc> {
    Some(Sc {
        key,
        cmd: false,
        shift: true,
    })
}
const fn plain(key: Key) -> Option<Sc> {
    Some(Sc {
        key,
        cmd: false,
        shift: false,
    })
}

impl Sc {
    pub fn egui(&self) -> KeyboardShortcut {
        let mut m = Modifiers::NONE;
        if self.cmd {
            m |= Modifiers::COMMAND;
        }
        if self.shift {
            m |= Modifiers::SHIFT;
        }
        KeyboardShortcut::new(m, self.key)
    }
}

pub enum Entry {
    Item(Action, &'static str, Option<Sc>),
    Sep,
    Sub(&'static str, Vec<Entry>),
    /// File › Open Recent: a submenu of the files in `Studio::recent`,
    /// filled in when it's shown (its labels aren't known here).
    Recent,
}

/// The Open Recent submenu's title, and the item that empties it.
pub const RECENT_TITLE: &str = "最近打开";
pub const CLEAR_RECENT: &str = "清空列表";

use Entry::{Item, Sep, Sub};
use Entry::Recent as RecentMenu;

pub fn menus() -> Vec<(&'static str, Vec<Entry>)> {
    let mut export: Vec<Entry> = zigzag::formats::MACHINE_FORMATS
        .iter()
        .map(|&(ext, label)| Item(Action::Export(ext), label, None))
        .collect();
    export.push(Sep);
    export.push(Item(Action::Export("emb"), "EMB (Wilcom)", None));
    export.push(Item(
        Action::Export("html"),
        "生产工艺单（HTML）…",
        None,
    ));
    let kinds = vec![
        Item(Action::Kind(Kind::Fill), "榻榻米", plain(Key::F)),
        Item(Action::Kind(Kind::Satin), "平包针", plain(Key::S)),
        Item(Action::Kind(Kind::Run), "单针", plain(Key::R)),
        Item(Action::Kind(Kind::Contour), "轮廓榻榻米", plain(Key::C)),
        Item(Action::Kind(Kind::Blanket), "锁边针", None),
        Item(Action::Kind(Kind::Applique), "贴布绣", None),
        Item(Action::Kind(Kind::Meander), "曲线填针", None),
        Item(Action::Kind(Kind::Ripple), "波纹针", None),
        Item(Action::Kind(Kind::Cross), "十字绣", None),
        Item(Action::Kind(Kind::Tartan), "格纹针", None),
        Item(Action::Kind(Kind::Motif), "图案填针", None),
        Item(Action::Kind(Kind::Manual), "手动针迹", None),
        Sep,
        Item(Action::Kind(Kind::Skip), "不绣此对象", plain(Key::X)),
    ];
    vec![
        (
            "文件",
            vec![
                Item(Action::New, "新建", cmd(Key::N)),
                Item(Action::Open, "打开…", cmd(Key::O)),
                RecentMenu,
                Item(Action::Place, "导入并放置…", cmd_shift(Key::P)),
                Sep,
                Item(Action::CloseTab, "关闭", cmd(Key::W)),
                Item(Action::Save, "保存", cmd(Key::S)),
                Item(Action::SaveAs, "另存为…", cmd_shift(Key::S)),
                Sep,
                Item(Action::Share, "分享…", None),
                Sub("导出", export),
                Item(Action::PrintWorksheet, "打印工艺单…", cmd(Key::P)),
                Item(Action::SendToSkitch, "发送到 Skitch…", None),
            ]
            .into_iter()
            // (On a Mac, Quit is in the ZigZag menu: see `native_menu`.)
            .chain(if cfg!(target_os = "macos") {
                vec![]
            } else {
                vec![Sep, QUIT_ITEM]
            })
            .collect(),
        ),
        (
            "编辑",
            vec![
                Item(Action::Undo, "撤销", cmd(Key::Z)),
                Item(Action::Redo, "重做", cmd_shift(Key::Z)),
                Sep,
                Item(Action::Copy, "复制", cmd(Key::C)),
                Item(Action::Paste, "粘贴", cmd(Key::V)),
                Item(Action::Duplicate, "创建副本", None),
                Item(Action::Delete, "删除", plain(Key::Backspace)),
                Sep,
                Item(Action::CopySettings, "复制针法设置", None),
                Item(Action::PasteSettings, "粘贴针法设置", None),
                Sep,
                Item(Action::SelectAll, "全选", cmd(Key::A)),
                Item(Action::Deselect, "取消全选", cmd_shift(Key::A)),
                Item(Action::SelectSameKind, "选择相同针法", None),
            ]
            .into_iter()
            // (On a Mac, Settings is in the ZigZag menu: see `native_menu`.)
            .chain(if cfg!(target_os = "macos") {
                vec![]
            } else {
                vec![Sep, SETTINGS_ITEM]
            })
            .collect(),
        ),
        (
            "对象",
            vec![
                Sub("针法", kinds),
                Sep,
                Item(Action::TransformAgain, "重复上次变换", cmd(Key::D)),
                // (R alone is the Run stitch.)
                Item(Action::Tool(Tool::Rotate), "旋转工具", shift(Key::R)),
                Item(Action::RotateDialog, "旋转…", None),
                Item(Action::FlipH, "水平翻转", None),
                Item(Action::FlipV, "垂直翻转", None),
                Item(Action::RotateLeft, "向左旋转 90°", None),
                Item(Action::RotateRight, "向右旋转 90°", None),
                Item(Action::CenterInHoop, "居中到绣框", None),
                Item(Action::FitToHoop, "适配绣框", None),
                Sep,
                Item(Action::Lock, "锁定", cmd(Key::Num2)),
                Item(Action::UnlockAll, "全部解锁", None),
                Item(Action::Hide, "隐藏", cmd(Key::Num3)),
                Item(Action::ShowAll, "全部显示", None),
                Sep,
                Item(Action::BreakIntoColumns, "拆分为缎面针柱", None),
                Item(Action::UseAsMotif, "设为图案", None),
                Sub(
                    "路径",
                    vec![
                        Item(Action::OffsetPath, "偏移路径…", None),
                        Item(Action::AddOutline, "添加轮廓线", None),
                        Item(Action::RemoveOutline, "移除轮廓线", None),
                        Item(Action::OutlineStroke, "描边转轮廓", None),
                        Item(Action::ReleaseCompound, "拆分复合路径", None),
                        Item(Action::SimplifyPath, "简化…", None),
                        Item(Action::RoundCorners, "圆角…", None),
                        Item(Action::ReversePath, "反转方向", None),
                        Sep,
                        Item(Action::CleanUp, "清理…", None),
                    ],
                ),
                Sub(
                    "路径运算",
                    Pathfinder::SHAPE_MODES
                        .iter()
                        .map(|&op| Item(Action::Pathfinder(op), op.label(), None))
                        .chain([Sep])
                        .chain(
                            Pathfinder::PATHFINDERS
                                .iter()
                                .map(|&op| Item(Action::Pathfinder(op), op.label(), None)),
                        )
                        .chain([
                            Sep,
                            Item(
                                Action::RepeatPathfinder,
                                "重复上次路径运算",
                                cmd(Key::Num4),
                            ),
                        ])
                        .collect(),
                ),
                Sep,
                Item(Action::Group, "编组", cmd(Key::G)),
                Item(Action::Ungroup, "取消编组", cmd_shift(Key::G)),
                Sep,
                Sub(
                    "刺绣顺序",
                    vec![
                        Item(
                            Action::BringToFront,
                            "最后绣（最上层）",
                            cmd_shift(Key::CloseBracket),
                        ),
                        Item(Action::BringForward, "向后绣", cmd(Key::CloseBracket)),
                        Item(Action::SendBackward, "向前绣", cmd(Key::OpenBracket)),
                        Item(Action::SendToBack, "最先绣", cmd_shift(Key::OpenBracket)),
                        Sep,
                        Item(Action::GroupColors, "按线色编组", None),
                    ],
                ),
                Sub(
                    "走线路径",
                    vec![
                        Item(Action::RouteThread, "沿路径规划走线", None),
                        Item(Action::EditRoute, "编辑走线路径", None),
                        Item(Action::ClearRoute, "清除走线路径", None),
                    ],
                ),
                Item(Action::SimplifyDesign, "简化图案…", None),
                Sep,
                Item(Action::TestSwatches, "测试色样…", None),
            ],
        ),
        (
            "文字",
            vec![
                Item(Action::AddText, "添加文字…", None),
                Item(Action::TypeOnPath, "沿路径排列文字", None),
                Sep,
                Sub(
                    "更改大小写",
                    vec![
                        Item(
                            Action::ChangeCase(zigzag::document::Case::Upper),
                            "全部大写",
                            None,
                        ),
                        Item(
                            Action::ChangeCase(zigzag::document::Case::Lower),
                            "全部小写",
                            None,
                        ),
                        Item(
                            Action::ChangeCase(zigzag::document::Case::Title),
                            "首字母大写",
                            None,
                        ),
                        Item(
                            Action::ChangeCase(zigzag::document::Case::AsTyped),
                            "保持原样",
                            None,
                        ),
                    ],
                ),
                Sub(
                    "对齐",
                    vec![
                        Item(
                            Action::AlignText(zigzag::document::Align::Left),
                            "左对齐",
                            None,
                        ),
                        Item(
                            Action::AlignText(zigzag::document::Align::Center),
                            "居中",
                            None,
                        ),
                        Item(
                            Action::AlignText(zigzag::document::Align::Right),
                            "右对齐",
                            None,
                        ),
                    ],
                ),
                Sep,
                Item(Action::CreateOutlines, "转为轮廓路径", cmd_shift(Key::O)),
                Item(Action::ConvertToText, "转回文字", None),
            ],
        ),
        (
            "视图",
            vec![
                Item(Action::ZoomIn, "放大", cmd(Key::Equals)),
                Item(Action::ZoomOut, "缩小", cmd(Key::Minus)),
                Item(Action::ZoomFit, "适合窗口", cmd(Key::Num0)),
                Sep,
                Item(Action::ToggleStitchLines, "针迹线", cmd(Key::Y)),
                Item(Action::ToggleGrid, "网格", cmd(Key::Quote)),
                Item(Action::ToggleSmartGuides, "智能参考线", cmd(Key::U)),
                Sub(
                    "单位",
                    crate::units::Unit::ALL
                        .iter()
                        .map(|&u| Item(Action::Units(u), u.label(), None))
                        .collect(),
                ),
                Item(Action::ToggleTaskBar, "上下文工具栏", None),
                Item(Action::TogglePoints, "落针点", None),
                Item(Action::ToggleJumps, "跳针", None),
                Item(Action::ToggleDensity, "针迹密度图", None),
                Item(Action::ToggleOrder, "刺绣顺序", None),
                Sep,
                Item(Action::PlayPause, "播放刺绣过程", plain(Key::Space)),
            ],
        ),
        (
            "窗口",
            vec![
                Item(Action::ToggleLeftDock, "左侧工具栏", None),
                Item(Action::ToggleRightDock, "面板", None),
                Item(Action::IconicPanels, "折叠为图标", None),
                Item(Action::ResetPanels, "重置面板布局", None),
                Item(Action::AskAgent, "询问 AI 助手…", cmd(Key::K)),
                Sep,
                // (Also ⌃Tab and ⌃⇧Tab.)
                Item(Action::NextTab, "下一个文档", None),
                Item(Action::PreviousTab, "上一个文档", None),
                Sep,
                Item(Action::Panel(PanelId::Objects), "图层", None),
                Item(Action::ShowIssues, "问题检查", None),
                Item(Action::Panel(PanelId::Stitch), "针法", None),
                Item(Action::Panel(PanelId::Transform), "变换", None),
                Item(Action::Panel(PanelId::Lettering), "文字", None),
                Item(Action::Panel(PanelId::Threads), "线色", None),
                Item(Action::Panel(PanelId::Document), "文档", None),
                Item(Action::Panel(PanelId::Agent), "AI 助手", None),
            ],
        ),
        (
            "帮助",
            // (On a Mac, Check for Updates is in the ZigZag menu: see
            // `native_menu`.)
            {
                let mut help = if cfg!(target_os = "macos") {
                    Vec::new()
                } else {
                    vec![UPDATES_ITEM, Sep]
                };
                help.extend([
                    Item(Action::GitHub, "ZigZag 项目主页", None),
                    Item(Action::ReportIssue, "报告问题…", None),
                    Item(Action::ContactSupport, "联系支持…", None),
                    Item(Action::CrashLogs, "查看崩溃日志", None),
                ]);
                // (On a Mac, About is in the ZigZag menu too.)
                if !cfg!(target_os = "macos") {
                    help.extend([Sep, ABOUT_ITEM]);
                }
                help
            },
        ),
    ]
}

/// Where Help › Report an Issue… goes: a new issue on GitHub, started with
/// headings to write under and which ZigZag on what this is (the two
/// things every report gets asked for).
pub fn issue_url() -> String {
    let body = format!(
        "**What happened**\n\n\n**What you expected**\n\n\n**Steps, and the design if you can share it**\n\n\n---\nZigZag {} on {} ({})\n",
        env!("CARGO_PKG_VERSION"),
        match std::env::consts::OS {
            "macos" => "macOS",
            "windows" => "Windows",
            "linux" => "Linux",
            other => other,
        },
        std::env::consts::ARCH,
    );
    let mut url = String::from("https://github.com/simpsoka/zigzag/issues/new?body=");
    for b in body.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                url.push(b as char)
            }
            _ => url.push_str(&format!("%{b:02X}")),
        }
    }
    url
}

/// Tools, with their single-key shortcuts (handled with the rest).
pub const TOOLS: [(Tool, &str, Key); 12] = [
    (Tool::Select, "选择", Key::V),
    (Tool::Direct, "直接选择", Key::A),
    (Tool::Hand, "抓手", Key::H),
    (Tool::Pen, "钢笔", Key::P),
    (Tool::Brush, "画笔", Key::B),
    (Tool::Shape, "形状", Key::M),
    (Tool::Angle, "填针角度", Key::G),
    (Tool::Measure, "测量", Key::I),
    (Tool::Text, "文字", Key::T),
    // (In groups: the tool strip shows them in their group's slot.)
    (Tool::Lasso, "套索", Key::Q),
    (Tool::Knife, "切刀", Key::K),
    (Tool::Eyedropper, "吸管", Key::E),
];

fn walk(entries: &[Entry], out: &mut Vec<(Action, &'static str, Option<Sc>)>) {
    for e in entries {
        match e {
            Item(a, l, s) => out.push((*a, *l, *s)),
            Sub(_, v) => walk(v, out),
            Sep | RecentMenu => {}
        }
    }
}

/// Every action with its label and shortcut, flattened.
pub fn all_actions() -> Vec<(Action, &'static str, Option<Sc>)> {
    let mut out = Vec::new();
    for (_, v) in &menus() {
        walk(v, &mut out);
    }
    // (In the app menu on a Mac, not in the menus above.)
    if cfg!(target_os = "macos") {
        walk(
            &[ABOUT_ITEM, UPDATES_ITEM, SETTINGS_ITEM, QUIT_ITEM],
            &mut out,
        );
    }
    out
}

/// About ZigZag: the app menu's on a Mac, the foot of Help elsewhere.
pub const ABOUT_ITEM: Entry = Item(Action::About, "关于 ZigZag", None);

/// Check for Updates…: the app menu's on a Mac, the head of Help elsewhere.
pub const UPDATES_ITEM: Entry = Item(Action::CheckForUpdates, "检查更新…", None);

/// Settings…, ⌘, : the app menu's on a Mac, at the foot of Edit elsewhere.
pub const SETTINGS_ITEM: Entry = Item(Action::Settings, "设置…", cmd(Key::Comma));

/// Quit ZigZag, ⌘Q: the app menu's on a Mac, at the foot of File elsewhere.
pub const QUIT_ITEM: Entry = Item(Action::Quit, "退出 ZigZag", cmd(Key::Q));

/// Locked, or hidden: the Layers list's two columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Lock,
    Hide,
}

impl Studio {
    /// Lock or unlock, hide or show, the objects `of`. What's locked or
    /// hidden isn't selected any more: it can't be on the canvas.
    pub(crate) fn set_flag(&mut self, of: &[usize], flag: Flag, on: bool) {
        for &i in of {
            if let Some(s) = self.doc.shapes.get_mut(i) {
                let to = on.then_some(true);
                match flag {
                    Flag::Lock => s.params.lock = to,
                    Flag::Hide => s.params.hide = to,
                }
            }
        }
        if on {
            let keep: Vec<usize> = self
                .sel_indices()
                .into_iter()
                .filter(|&i| self.free(i))
                .collect();
            self.set_selection(&keep);
        }
    }

    /// Whether every one of `of` is locked (hidden).
    pub(crate) fn flagged(&self, of: &[usize], flag: Flag) -> bool {
        !of.is_empty()
            && of.iter().all(|&i| {
                self.doc.shapes.get(i).is_some_and(|s| match flag {
                    Flag::Lock => s.params.locked(),
                    Flag::Hide => s.params.hidden(),
                })
            })
    }

    pub fn action_enabled(&self, a: Action) -> bool {
        let has_sel = !self.sel_indices().is_empty();
        let has_design = !self.design.blocks.is_empty();
        match a {
            Action::Lock | Action::Hide => has_sel,
            Action::UnlockAll => self.doc.shapes.iter().any(|s| s.params.locked()),
            Action::ShowAll => self.doc.shapes.iter().any(|s| s.params.hidden()),
            Action::OpenRecent(i) => i < self.recent.files().len(),
            Action::ClearRecent => !self.recent.files().is_empty(),
            Action::Undo => !self.undo.is_empty(),
            Action::Redo => !self.redo.is_empty(),
            Action::Copy | Action::Duplicate | Action::Delete | Action::Deselect => has_sel,
            Action::CopySettings
            | Action::SelectSameKind
            | Action::ReversePath
            | Action::TestSwatches => has_sel,
            Action::PasteSettings => has_sel && self.layout.settings_clip.is_some(),
            Action::ConvertToText => self.sel_indices().iter().any(|&i| self.doc.records_text(i)),
            Action::CreateOutlines | Action::ChangeCase(_) | Action::AlignText(_) => self
                .sel_indices()
                .iter()
                .any(|&i| self.doc.lettering(i).is_some()),
            Action::TypeOnPath => {
                let sel = self.sel_indices();
                sel.len() == 2
                    && sel
                        .iter()
                        .filter(|&&i| self.doc.lettering(i).is_some())
                        .count()
                        == 1
            }
            Action::RouteThread => self.route_pair().is_some(),
            Action::UseAsMotif => self.motif_pair().is_some(),
            Action::EditRoute | Action::ClearRoute => self
                .sel_indices()
                .iter()
                .any(|&i| self.doc.shapes[i].params.via.is_some()),
            Action::Paste => !self.layout.clipboard.is_empty(),
            Action::SelectAll
            | Action::GroupColors
            | Action::FitToHoop
            | Action::CleanUp
            | Action::SimplifyDesign => !self.doc.shapes.is_empty(),
            Action::Export("emb") => has_design && self.emb_export.is_none(),
            Action::Export(_) | Action::PrintWorksheet | Action::PlayPause => has_design,
            Action::Share => !self.doc.shapes.is_empty(),
            // (Only for a machine ZigZag sends to.)
            Action::SendToSkitch => has_design && self.sends_direct(),
            Action::FlipH
            | Action::FlipV
            | Action::RotateLeft
            | Action::RotateRight
            | Action::CenterInHoop
            | Action::TransformAgain
            | Action::RotateDialog
            | Action::OffsetPath
            | Action::OutlineStroke
            | Action::AddOutline
            | Action::BreakIntoColumns
            | Action::ReleaseCompound
            | Action::SimplifyPath
            | Action::RoundCorners
            | Action::BringToFront
            | Action::BringForward
            | Action::SendBackward
            | Action::SendToBack => has_sel,
            Action::Pathfinder(op) => self.pathfinder_ready(op),
            Action::RepeatPathfinder => self
                .layout
                .last_pathfinder
                .is_some_and(|op| self.pathfinder_ready(op)),
            // (A shape and its own outline are one thing: not a group.)
            Action::Group => self.subjects().len() >= 2,
            Action::Ungroup => has_sel && self.any_grouped(&self.sel_indices()),
            Action::RemoveOutline => self
                .subjects()
                .iter()
                .any(|&i| self.outline_index(i).is_some()),
            Action::NextTab | Action::PreviousTab => self.tab_count() > 1,
            Action::Kind(k) => self
                .sel_indices()
                .iter()
                .any(|&i| crate::widgets::allowed_kinds(&self.doc.shapes[i]).contains(&k)),
            _ => true,
        }
    }

    pub fn action_checked(&self, a: Action) -> Option<bool> {
        Some(match a {
            Action::ToggleGrid => self.view_tools.grid,
            Action::ToggleSmartGuides => self.prefs.smart_guides,
            Action::Units(u) => self.dock.units == u,
            Action::ChangeCase(c) => {
                let i = self.sel_index()?;
                self.doc.lettering(i)?.case == c
            }
            Action::AlignText(a) => {
                let i = self.sel_index()?;
                self.doc.lettering(i)?.align == a
            }
            Action::ToggleTaskBar => self.dock.task_bar,
            Action::IconicPanels => self.dock.iconic[1],
            Action::ToggleStitchLines => {
                self.view_tools.stitch_view == crate::canvas::StitchView::Lines
            }
            Action::TogglePoints => self.view_tools.points,
            Action::ToggleJumps => self.prefs.show_jumps,
            Action::ToggleDensity => self.view_tools.density,
            Action::ToggleOrder => self.view_tools.order_labels,
            Action::Panel(p) => self.dock.visible(p),
            Action::ToggleLeftDock => self.dock.left,
            Action::ToggleRightDock => self.dock.right,
            Action::Tool(t) => self.tool == t,
            Action::Kind(k) => self
                .sel_index()
                .is_some_and(|i| self.doc.shapes[i].params.kind.unwrap_or(Kind::Fill) == k),
            _ => return None,
        })
    }

    pub fn run_action(&mut self, a: Action) {
        // An Open / Save panel is up (a sheet, on macOS, which leaves the
        // menu bar live): the window waits for it.
        if self.file_dialog_open() || !self.action_enabled(a) {
            return;
        }
        let c = self.selection_bounds().center();
        match a {
            Action::New => {
                self.new_tab();
                self.status = "New document.".into();
            }
            Action::CloseTab => {
                // The last, empty tab: ⌘W closes the window, as on macOS.
                if self.tab_count() == 1 && self.tab_is_blank() {
                    if let Some(ctx) = &self.egui_ctx {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                } else {
                    self.close_tab(self.active_tab());
                }
            }
            Action::NextTab => {
                let n = self.tab_count();
                self.tabs.pending = Some(crate::tabs::TabOp::Switch((self.active_tab() + 1) % n));
            }
            Action::PreviousTab => {
                let n = self.tab_count();
                self.tabs.pending =
                    Some(crate::tabs::TabOp::Switch((self.active_tab() + n - 1) % n));
            }
            Action::Open => {
                let mut exts = vec!["svg"];
                exts.extend(zigzag::formats::READABLE_FORMATS);
                exts.extend(zigzag::trace::IMAGE_FORMATS);
                let req = crate::file_dialog::Request::open()
                    .filter("Designs", &exts)
                    .filter("SVG artwork", &["svg"])
                    .filter("Images to trace", &zigzag::trace::IMAGE_FORMATS)
                    .filter("Machine files", &zigzag::formats::READABLE_FORMATS);
                self.file_dialog(req, crate::file_dialog::Then::Open);
            }
            Action::OpenRecent(i) => {
                let Some(path) = self.recent.files().get(i).cloned() else {
                    return;
                };
                if path.exists() {
                    self.load(&path);
                } else {
                    // Moved or deleted since: not offered again.
                    self.recent.forget(&path);
                    self.status = format!("{} isn't there any more.", path.display());
                }
            }
            Action::ClearRecent => self.recent.clear(),
            Action::Place => {
                let mut exts = vec!["svg"];
                exts.extend(zigzag::trace::IMAGE_FORMATS);
                let mut all = exts.clone();
                all.extend(zigzag::formats::READABLE_FORMATS);
                let req = crate::file_dialog::Request::open()
                    .filter("Artwork and machine files", &all)
                    .filter("Artwork", &exts)
                    .filter("Machine files", &zigzag::formats::READABLE_FORMATS);
                self.file_dialog(req, crate::file_dialog::Then::Place);
            }
            Action::Save => {
                if self.doc.path.is_some() {
                    self.save(None);
                } else {
                    self.save_as_dialog()
                }
            }
            Action::SaveAs => self.save_as_dialog(),
            Action::Export(ext) => self.export_dialog(ext),
            Action::PrintWorksheet => self.print_worksheet(),
            Action::Share => self.open_share(),
            Action::SendToSkitch => self.send_action(),
            Action::Undo => self.pending_history = Some(History::Undo),
            Action::Redo => self.pending_history = Some(History::Redo),
            Action::Copy => self.copy_selected(),
            Action::Paste => self.paste(),
            Action::Duplicate => self.duplicate_selected(),
            Action::Delete => self.delete_selection(),
            Action::SelectAll => {
                // Inside a group, Select All means everything in it.
                // (Not what's locked or hidden.)
                let idx: Vec<usize> = (0..self.doc.shapes.len())
                    .filter(|&i| self.in_scope(i) && self.free(i))
                    .collect();
                self.set_selection(&idx);
            }
            Action::Deselect => self.set_selection(&[]),
            Action::Kind(k) => self.set_kind_selected(k),
            Action::FlipH => {
                self.transform_selected(scale_about(c, -1.0, 1.0), "Flipped");
            }
            Action::FlipV => {
                self.transform_selected(scale_about(c, 1.0, -1.0), "Flipped");
            }
            Action::RotateLeft => {
                self.transform_selected(rotate_about(c, -90.0), "Rotated");
            }
            Action::RotateRight => {
                self.transform_selected(rotate_about(c, 90.0), "Rotated");
            }
            Action::FitToHoop => {
                self.fit_to_hoop(false);
            }
            Action::CenterInHoop => {
                self.transform_selected(translation(zigzag::geom::P::default() - c), "Centered");
            }
            Action::Group => self.group_selected(),
            Action::Ungroup => self.ungroup_selected(),
            Action::BringToFront => self.move_selected_to(false),
            Action::SendToBack => self.move_selected_to(true),
            Action::BringForward => self.move_selected(1),
            Action::SendBackward => self.move_selected(-1),
            Action::GroupColors => self.group_colors(),
            Action::RouteThread => self.route_along_selected(),
            Action::UseAsMotif => self.use_as_motif(),
            Action::EditRoute => self.edit_route_as_path(),
            Action::ClearRoute => self.clear_routes(),
            Action::AddText => self.open_text_window(),
            Action::Tool(t) => self.set_tool(t),
            Action::ToggleGrid => self.view_tools.grid = !self.view_tools.grid,
            Action::Units(u) => self.set_units(u),
            Action::ToggleSmartGuides => {
                self.prefs.smart_guides = !self.prefs.smart_guides;
                self.prefs.save();
            }
            Action::TransformAgain => self.transform_again(),
            Action::RotateDialog => self.open_rotate_dialog(None),
            Action::ToggleTaskBar => self.dock.task_bar = !self.dock.task_bar,
            Action::IconicPanels => {
                self.dock.iconic[1] = !self.dock.iconic[1];
                self.dock_ui.flyout = None;
            }
            Action::ResetPanels => {
                self.dock.reset_layout();
                self.dock_ui.flyout = None;
            }
            Action::AskAgent => self.ask_agent(),
            Action::ShowIssues => self.open_issues = true,
            Action::Pathfinder(op) => self.pathfinder_selected(op),
            Action::RepeatPathfinder => {
                if let Some(op) = self.layout.last_pathfinder {
                    self.pathfinder_selected(op);
                }
            }
            Action::OffsetPath => self.layout.offset_dialog = Some(1.0),
            Action::OutlineStroke => self.outline_stroke_selected(),
            Action::AddOutline => self.add_outline_selected(),
            Action::BreakIntoColumns => self.break_into_columns_selected(),
            Action::RemoveOutline => self.remove_outline_selected(),
            Action::ReleaseCompound => self.release_compound_selected(),
            Action::SimplifyPath => self.open_simplify_dialog(),
            Action::CleanUp => self.open_cleanup_dialog(),
            Action::SimplifyDesign => self.open_design_dialog(),
            Action::CopySettings => {
                if let Some(i) = self.sel_index() {
                    self.layout.settings_clip = Some(self.doc.shapes[i].params.clone());
                    self.status =
                        "Stitch settings copied. Select other objects and Paste Stitch Settings."
                            .into();
                }
            }
            Action::PasteSettings => self.paste_settings(),
            Action::SelectSameKind => self.select_same_kind(),
            Action::ReversePath => self.reverse_paths(),
            Action::TestSwatches => self.open_swatch_dialog(),
            Action::CreateOutlines => self.create_outlines(),
            Action::ConvertToText => self.convert_to_text(),
            Action::ChangeCase(c) => self.edit_selected_text(|t| t.case = c),
            Action::AlignText(a) => self.edit_selected_text(|t| t.align = a),
            Action::TypeOnPath => self.type_on_selected_path(),
            Action::RoundCorners => self.open_corner_dialog(),
            Action::ToggleStitchLines => {
                use crate::canvas::StitchView;
                self.view_tools.stitch_view = if self.view_tools.stitch_view == StitchView::Lines {
                    StitchView::Thread
                } else {
                    StitchView::Lines
                };
            }
            Action::TogglePoints => self.view_tools.points = !self.view_tools.points,
            Action::ToggleJumps => {
                self.prefs.show_jumps = !self.prefs.show_jumps;
                self.prefs.save();
            }
            Action::Settings => self.open_settings(self.settings_ui.section),
            Action::ReportIssue => crate::sew::open_url(&issue_url()),
            Action::ContactSupport => self.open_support(),
            Action::GitHub => crate::sew::open_url(crate::about::GITHUB_URL),
            Action::CrashLogs => self.show_crash_logs(),
            Action::About => self.about = true,
            Action::Quit => self.request_quit(),
            Action::Lock => {
                let sel = self.sel_indices();
                self.set_flag(&sel, Flag::Lock, true);
            }
            Action::Hide => {
                let sel = self.sel_indices();
                self.set_flag(&sel, Flag::Hide, true);
            }
            Action::UnlockAll => {
                let all: Vec<usize> = (0..self.doc.shapes.len()).collect();
                self.set_flag(&all, Flag::Lock, false);
            }
            Action::ShowAll => {
                let all: Vec<usize> = (0..self.doc.shapes.len()).collect();
                self.set_flag(&all, Flag::Hide, false);
            }
            Action::CheckForUpdates => {
                let ctx = self.egui_ctx.clone().unwrap_or_default();
                self.updater.check(&ctx, true);
            }
            Action::ToggleDensity => {
                self.view_tools.density = !self.view_tools.density;
                if self.view_tools.density {
                    let m = self.density_map();
                    self.status = if m.heavy_cells() == 0 {
                        format!("No heavy spots: at most {:.1} stitches per mm².", m.peak())
                    } else {
                        format!(
                            "Yellow to red: {} to {} stitches per mm² and up (peak {:.1}). Two fills on top of each other, or dense satin over fill, get there.",
                            crate::density::HEAVY,
                            crate::density::TOO_HEAVY,
                            m.peak()
                        )
                    };
                }
            }
            Action::ToggleOrder => self.view_tools.order_labels = !self.view_tools.order_labels,
            Action::ZoomIn => self.zoom_by(1.25),
            Action::ZoomOut => self.zoom_by(0.8),
            Action::ZoomFit => self.request_fit(),
            Action::PlayPause => self.toggle_play(),
            Action::Panel(p) => self.dock.toggle(p),
            Action::ToggleLeftDock => self.dock.left = !self.dock.left,
            Action::ToggleRightDock => self.dock.right = !self.dock.right,
        }
    }

    pub fn set_tool(&mut self, t: Tool) {
        if t != self.tool {
            self.auto_hide_agent();
        }
        if self.tool == Tool::Text && t != Tool::Text {
            self.finish_typing();
        }
        // Another tool ends the path being drawn, keeping it (Illustrator).
        if self.tool == Tool::Pen && t != Tool::Pen && !self.view_tools.pen.is_empty() {
            self.finish_pen(false);
        }
        if self.tool == Tool::Curvature && t != Tool::Curvature {
            self.finish_curvature(false);
        }
        if let Some(slot) = crate::flyout::Group::of(t).and_then(|g| self.view_tools.slot(g)) {
            *slot = t;
        }
        // (The points the Lasso selected are Direct Selection's to move,
        // and the other way round.)
        let keep_points = matches!(
            (self.tool, t),
            (Tool::Lasso, Tool::Direct) | (Tool::Direct, Tool::Lasso)
        );
        self.tool = t;
        self.view_tools.pen.clear();
        if !keep_points {
            self.path_edit.selected.clear();
        }
        self.cancel_point_drag();
        self.path_edit.show_all = false;
    }

    /// Keyboard shortcuts for every action. With the macOS menu bar active,
    /// ⌘-shortcuts arrive as menu events instead and are skipped here.
    pub fn action_shortcuts(&mut self, ctx: &egui::Context) {
        // Typing with the Type tool: every key is text.
        if self.lettering.typing.is_some() {
            return;
        }
        let typing = ctx.egui_wants_keyboard_input();
        let native = self.native_menu_active();
        let mut todo = Vec::new();
        let mut shape = None;
        // Shift+C is the Anchor Point tool: taken before the plain C (Contour)
        // shortcut, which would match it too.
        if !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::C))
        {
            self.set_tool(Tool::Anchor);
            return;
        }
        // Shift+M, Shift+B and Shift+` are the Shape Builder, the Blob Brush
        // and Curvature, as in Illustrator: taken before M and B alone.
        if !ctx.egui_wants_keyboard_input() {
            let t = ctx.input_mut(|i| {
                [
                    (Key::M, Tool::ShapeBuilder),
                    (Key::B, Tool::Blob),
                    (Key::Backtick, Tool::Curvature),
                ]
                .into_iter()
                .find(|(k, _)| i.consume_key(Modifiers::SHIFT, *k))
                .map(|(_, t)| t)
            });
            if let Some(t) = t {
                self.set_tool(t);
                return;
            }
        }
        // + (or =) and - : Add and Delete Anchor Point, as in Illustrator.
        if !ctx.egui_wants_keyboard_input() {
            let (add, del) = ctx.input_mut(|i| {
                let add = i.consume_key(Modifiers::NONE, Key::Plus)
                    || i.consume_key(Modifiers::SHIFT, Key::Plus)
                    || i.consume_key(Modifiers::NONE, Key::Equals)
                    || i.consume_key(Modifiers::SHIFT, Key::Equals);
                let del = i.consume_key(Modifiers::NONE, Key::Minus);
                (add, del)
            });
            if add {
                self.set_tool(Tool::AddAnchor);
                return;
            }
            if del {
                self.set_tool(Tool::DeleteAnchor);
                return;
            }
        }
        let mut all = all_actions();
        // ⇧ variants first: egui matches ⌘Z inside ⌘⇧Z otherwise.
        all.sort_by_key(|(_, _, s)| std::cmp::Reverse(s.is_some_and(|s| s.shift)));
        ctx.input_mut(|i| {
            for (a, _, sc) in &all {
                let Some(sc) = sc else { continue };
                // Space is handled by the canvas: hold to pan, tap to play.
                if *a == Action::PlayPause {
                    continue;
                }
                if (native && sc.cmd)
                    || (typing
                        && !matches!(
                            a,
                            Action::Save
                                | Action::SaveAs
                                | Action::Open
                                | Action::New
                                | Action::CloseTab
                        ))
                {
                    continue;
                }
                if !sc.cmd && (i.modifiers.command || i.modifiers.alt) {
                    continue;
                }
                if i.consume_shortcut(&sc.egui()) {
                    todo.push(*a);
                }
            }
            // (Copy / paste arrive as clipboard events on most platforms:
            // `layout_shortcuts` takes those. Taking them here as well
            // pasted twice.)
            if !typing {
                for (t, _, key) in TOOLS {
                    if !i.modifiers.command && i.key_pressed(key) {
                        todo.push(Action::Tool(t));
                    }
                }
                // Shape tools, as in Illustrator: M rectangle, L ellipse, \ line.
                for (k, key) in [
                    (ShapeKind::Rect, Key::M),
                    (ShapeKind::Ellipse, Key::L),
                    (ShapeKind::Line, Key::Backslash),
                ] {
                    if !i.modifiers.command && i.key_pressed(key) {
                        shape = Some(k);
                    }
                }
                if i.key_pressed(Key::Delete) && !i.modifiers.command {
                    todo.push(Action::Delete);
                }
            }
        });
        todo.dedup();
        if let Some(k) = shape {
            self.shapes.kind = k;
            todo.retain(|a| *a != Action::Tool(Tool::Shape));
            self.set_tool(Tool::Shape);
        }
        for a in todo {
            self.run_action(a);
        }
    }

    /// In-window menus (Linux, Windows). macOS uses the real menu bar.
    pub fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Plain menu buttons (not a MenuBar, which claims the whole row).
        ui.scope(|ui| {
            ui.visuals_mut().button_frame = false;
            ui.spacing_mut().item_spacing.x = 12.0;
            for (title, entries) in menus() {
                ui.menu_button(title, |ui| self.menu_entries(ui, &ctx, &entries));
            }
        });
    }

    fn menu_entries(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, entries: &[Entry]) {
        ui.set_min_width(220.0);
        // A column for check marks, only in a menu that has something to
        // check, and the same width on every row of it (submenus too), so
        // the labels line up. Not spaces: their width is the font's, and
        // a submenu's title had none.
        let checks = entries
            .iter()
            .any(|e| matches!(e, Item(a, _, _) if self.action_checked(*a).is_some()));
        let row = |checked: bool, label: &'static str| -> egui::Atoms<'static> {
            let mut atoms = egui::Atoms::default();
            if checks {
                atoms.push_right(egui::Atom::paint(
                    egui::Vec2::splat(MENU_CHECK),
                    move |ui, args| {
                        if checked {
                            crate::icons::paint(
                                ui.painter(),
                                args.rect,
                                crate::icons::Icon::Check,
                                args.fallback_text_color,
                            );
                        }
                    },
                ));
            }
            atoms.push_right(label);
            atoms
        };
        for e in entries {
            match e {
                Sep => {
                    ui.separator();
                }
                Sub(title, v) => {
                    ui.menu_button(row(false, title), |ui| {
                        self.menu_entries(ui, ctx, v)
                    });
                }
                RecentMenu => {
                    ui.menu_button(row(false, RECENT_TITLE), |ui| {
                        ui.set_min_width(220.0);
                        for (i, label) in self.recent.labels().into_iter().enumerate() {
                            let full = self.recent.files()[i].display().to_string();
                            if ui.button(label).on_hover_text(full).clicked() {
                                self.run_action(Action::OpenRecent(i));
                                ui.close();
                            }
                        }
                        if !self.recent.files().is_empty() {
                            ui.separator();
                        }
                        let clear = egui::Button::new(CLEAR_RECENT);
                        if ui
                            .add_enabled(self.action_enabled(Action::ClearRecent), clear)
                            .clicked()
                        {
                            self.run_action(Action::ClearRecent);
                            ui.close();
                        }
                    });
                }
                Item(a, label, sc) => {
                    // The check is drawn, not typed: the fallback UI fonts
                    // (Arial on Windows) have no ✓ and show a box instead.
                    let checked = self.action_checked(*a).unwrap_or(false);
                    let mut b = egui::Button::new(row(checked, label));
                    if let Some(sc) = sc {
                        b = b.shortcut_text(ctx.format_shortcut(&sc.egui()));
                    }
                    let resp = ui.add_enabled(self.action_enabled(*a), b);
                    if resp.clicked() {
                        self.run_action(*a);
                        ui.close();
                    }
                }
            }
        }
    }

    pub fn zoom_by(&mut self, f: f32) {
        let rect = self.canvas_rect;
        if rect.width() > 0.0 {
            self.view.zoom_at(rect, rect.center(), f);
        }
    }

    pub fn native_menu_active(&self) -> bool {
        self.native_menu.is_some()
    }
}

/// The width of the check-mark column in an in-window menu.
const MENU_CHECK: f32 = 12.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// Where `text` is drawn in the last frame, from its painted shapes.
    fn text_left(h: &egui_kittest::Harness<'_, crate::app::Studio>, text: &str) -> Option<f32> {
        fn find(shape: &egui::Shape, text: &str) -> Option<f32> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos.x),
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        h.output().shapes.iter().find_map(|c| find(&c.shape, text))
    }

    #[test]
    fn in_window_menu_labels_line_up_with_and_without_checks_and_submenus() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::Vec2::new(900.0, 700.0))
            .build_ui_state(
                |ui, s: &mut crate::app::Studio| s.menu_bar(ui),
                crate::app::Studio::with_file(None, None),
            );
        h.get_by_label(crate::locale::tr("View").as_ref()).click();
        h.run_steps(4);
        // A checked toggle, an unchecked one and a submenu: one column.
        let grid = text_left(&h, crate::locale::tr("Grid").as_ref()).expect("Grid is drawn");
        let guides = text_left(&h, crate::locale::tr("Smart Guides").as_ref()).expect("Smart Guides is drawn");
        let units = text_left(&h, crate::locale::tr("Units").as_ref()).expect("Units is drawn");
        assert!((grid - guides).abs() < 0.5, "Grid at {grid}, Smart Guides at {guides}");
        assert!((grid - units).abs() < 0.5, "Grid at {grid}, the Units submenu at {units}");
        // With room for the check mark before them.
        let left = h.get_by_label(crate::locale::tr("View").as_ref()).rect().left() as f32;
        assert!(grid > left + MENU_CHECK, "no room for a check: {grid} vs {left}");
    }

    #[test]
    fn open_recent_lists_what_was_opened_and_opens_it_again() {
        use egui_kittest::kittest::Queryable;
        let dir = std::env::temp_dir().join(format!("zigzag-open-recent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let svg = |name: &str| {
            let f = dir.join(name);
            std::fs::write(
                &f,
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="40mm" viewBox="0 0 40 40"><rect x="5" y="5" width="30" height="30" fill="#c33"/></svg>"##,
            )
            .unwrap();
            f
        };
        let (one, two) = (svg("one.svg"), svg("two.svg"));
        let mut s = crate::app::Studio::with_file(None, None);
        assert!(!s.action_enabled(Action::ClearRecent));
        s.load(&one);
        s.load(&two);
        assert_eq!(s.recent.labels(), ["two.svg", "one.svg"]);
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::Vec2::new(900.0, 700.0))
            .build_ui_state(|ui, s: &mut crate::app::Studio| s.menu_bar(ui), s);
        h.get_by_label(crate::locale::tr("File").as_ref()).click();
        h.run_steps(4);
        h.get_by_label(crate::locale::tr("Open Recent").as_ref()).click();
        h.run_steps(4);
        h.get_by_label(crate::locale::tr("Clear Menu").as_ref());
        h.get_by_label(crate::locale::tr("one.svg").as_ref()).click();
        h.run_steps(4);
        // Its tab is in front, and it's the newest on the list now.
        let s = h.state_mut();
        assert_eq!(s.doc.path.as_deref(), Some(one.as_path()));
        assert_eq!(s.recent.labels(), ["one.svg", "two.svg"]);
        // A file that's gone is taken off the list, not opened.
        std::fs::remove_file(&two).unwrap();
        s.run_action(Action::OpenRecent(1));
        assert_eq!(s.recent.labels(), ["one.svg"]);
        assert!(s.status.contains("isn't there any more"), "{}", s.status);
        s.run_action(Action::ClearRecent);
        assert!(s.recent.files().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn help_reports_an_issue_on_github_saying_which_zigzag() {
        let help = menus().pop().unwrap();
        assert_eq!(help.0, crate::locale::tr("Help"));
        let has = |a: Action| help.1.iter().any(|e| matches!(e, Item(x, _, _) if *x == a));
        assert!(has(Action::ReportIssue) && has(Action::GitHub) && has(Action::CrashLogs));
        assert!(has(Action::ContactSupport));
        // About is in Help where there's no app menu for it: once, anywhere.
        assert_eq!(has(Action::About), !cfg!(target_os = "macos"));
        assert_eq!(
            all_actions()
                .iter()
                .filter(|a| a.0 == Action::About)
                .count(),
            1
        );
        // Check for Updates is there too, where a Mac has it: once.
        assert_eq!(
            all_actions()
                .iter()
                .filter(|a| a.0 == Action::CheckForUpdates)
                .count(),
            1
        );
        let url = issue_url();
        let (page, body) = url.split_once("?body=").unwrap();
        assert_eq!(page, "https://github.com/simpsoka/zigzag/issues/new");
        // One word to the browser: nothing in it that ends or splits a URL.
        assert!(
            body.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.~%".contains(&b))
        );
        assert!(body.contains(&format!("ZigZag%20{}%20on", env!("CARGO_PKG_VERSION"))));
        assert!(body.starts_with("%2A%2AWhat%20happened%2A%2A%0A"));
    }
}
