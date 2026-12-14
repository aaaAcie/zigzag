//! The Trace Image window: open, drop or place a PNG/JPEG logo and it is
//! traced into stitchable shapes (VectorCraft's Image Trace), with a live
//! preview while you choose colours, size and how lines are sewn.

use crate::app::Studio;
use crate::theme::{self, space};
use eframe::egui::{self, Color32, Key, Vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use zigzag::trace::{CleanupLevel, Image, TraceMode, TraceOptions, Traced};

/// Per-mode embroidery parameter suggestion produced by AI vision diagnosis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiModePreset {
    pub colors: u32,
    pub cleanup: CleanupLevel,
    pub note_zh: String,
}

impl AiModePreset {
    fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "colors": self.colors,
            "cleanup": self.cleanup.as_str(),
            "note_zh": self.note_zh,
        })
    }

    fn from_json_value(v: &serde_json::Value) -> Option<Self> {
        let colors = v
            .get("colors")
            .and_then(|x| x.as_u64())
            .map(|n| (n as u32).clamp(2, 8))
            .unwrap_or(0);
        let cleanup = v
            .get("cleanup")
            .and_then(|x| x.as_str())
            .and_then(CleanupLevel::from_str_loose)
            .unwrap_or(CleanupLevel::Balanced);
        let note_zh = v
            .get("note_zh")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        Some(Self {
            colors,
            cleanup,
            note_zh,
        })
    }
}

/// Structured embroidery diagnosis stored alongside a cleaned PNG (`{stem}.json`)
/// in `~/Documents/ZigZag/提纯库/` so subsequent imports reuse both the purified
/// blueprint and its per-mode stitch recommendations without re-running AI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiImageAdvice {
    /// "realistic_textured" | "flat_linework" | "bold_graphic"
    pub image_type: String,
    pub style_reason_zh: String,
    pub recommended_mode: TraceMode,
    pub mode_reason_zh: String,
    /// Image-specific first-principles purification guidance tailored to this image.
    pub purify_guidance: String,
    pub layered: Option<AiModePreset>,
    pub streamline: Option<AiModePreset>,
    pub contour: Option<AiModePreset>,
}

fn mode_to_key(mode: TraceMode) -> &'static str {
    match mode {
        TraceMode::Layered => "layered",
        TraceMode::Streamline => "streamline",
        TraceMode::Contour => "contour",
        TraceMode::Directional => "directional",
        TraceMode::Preview => "preview",
        TraceMode::Regions => "regions",
    }
}

fn mode_from_key(s: &str) -> Option<TraceMode> {
    match s.trim().to_ascii_lowercase().as_str() {
        "layered" => Some(TraceMode::Layered),
        "streamline" => Some(TraceMode::Streamline),
        "contour" => Some(TraceMode::Contour),
        "directional" => Some(TraceMode::Directional),
        "preview" => Some(TraceMode::Preview),
        "regions" => Some(TraceMode::Regions),
        _ => None,
    }
}

impl AiImageAdvice {
    pub fn preset_for(&self, mode: TraceMode) -> Option<&AiModePreset> {
        match mode {
            TraceMode::Layered => self.layered.as_ref(),
            TraceMode::Streamline => self.streamline.as_ref(),
            TraceMode::Contour | TraceMode::Directional => self.contour.as_ref(),
            _ => None,
        }
    }

    pub fn apply_to_opts(&self, opts: &mut TraceOptions, mode: TraceMode) {
        if let Some(p) = self.preset_for(mode) {
            if (2..=8).contains(&p.colors) {
                opts.colors = p.colors;
            }
            opts.cleanup = p.cleanup;
        }
    }

    pub fn image_type_label(&self) -> &'static str {
        match self.image_type.as_str() {
            "realistic_textured" => "写实 / 斑纹纹理",
            "flat_linework" => "扁平线稿 / 细脉",
            "bold_graphic" => "粗色块 / 徽章图案",
            _ => "综合风格",
        }
    }

    fn to_json_value(&self) -> serde_json::Value {
        let mut modes = serde_json::Map::new();
        if let Some(p) = &self.layered {
            modes.insert("layered".to_string(), p.to_json_value());
        }
        if let Some(p) = &self.streamline {
            modes.insert("streamline".to_string(), p.to_json_value());
        }
        if let Some(p) = &self.contour {
            modes.insert("contour".to_string(), p.to_json_value());
        }
        serde_json::json!({
            "image_type": self.image_type,
            "style_reason_zh": self.style_reason_zh,
            "recommended_mode": mode_to_key(self.recommended_mode),
            "mode_reason_zh": self.mode_reason_zh,
            "purify_guidance": self.purify_guidance,
            "modes": modes,
        })
    }

    fn from_json_value(v: &serde_json::Value) -> Option<Self> {
        let image_type = v
            .get("image_type")
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "realistic_textured".to_string());
        let style_reason_zh = v
            .get("style_reason_zh")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let recommended_mode = v
            .get("recommended_mode")
            .and_then(|x| x.as_str())
            .and_then(mode_from_key)
            .unwrap_or(TraceMode::Layered);
        let mode_reason_zh = v
            .get("mode_reason_zh")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let purify_guidance = v
            .get("purify_guidance")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let modes = v.get("modes");
        let layered = modes
            .and_then(|m| m.get("layered"))
            .and_then(AiModePreset::from_json_value);
        let streamline = modes
            .and_then(|m| m.get("streamline"))
            .and_then(AiModePreset::from_json_value);
        let contour = modes
            .and_then(|m| m.get("contour"))
            .and_then(AiModePreset::from_json_value);
        Some(Self {
            image_type,
            style_reason_zh,
            recommended_mode,
            mode_reason_zh,
            purify_guidance,
            layered,
            streamline,
            contour,
        })
    }

    fn sidecar_path(png_path: &Path) -> PathBuf {
        png_path.with_extension("json")
    }

    fn load_sidecar(png_path: &Path) -> Option<Self> {
        let bytes = std::fs::read(Self::sidecar_path(png_path)).ok()?;
        let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        Self::from_json_value(&v)
    }

    fn save_sidecar(png_path: &Path, advice: &Self) {
        if let Ok(bytes) = serde_json::to_vec_pretty(&advice.to_json_value()) {
            let _ = std::fs::write(Self::sidecar_path(png_path), bytes);
        }
    }
}

fn cleanup_level_label(level: CleanupLevel) -> &'static str {
    match level {
        CleanupLevel::PreserveFine => "保细脉",
        CleanupLevel::Balanced => "均衡",
        CleanupLevel::SimplifySpeckles => "强去碎块",
    }
}

fn cleanup_level_desc(level: CleanupLevel) -> &'static str {
    match level {
        CleanupLevel::PreserveFine => "保护极细叶脉、细描边与小高光（适合 2 色细脉图、线稿）",
        CleanupLevel::Balanced => "按色差自动区分：保留高对比细节，合并低对比过渡碎斑与抗锯齿假边",
        CleanupLevel::SimplifySpeckles => "强力合并小碎块与窄过渡条，大幅减少剪线和耗时（适合多色图切榻榻米模式）",
    }
}

/// Open the trace as a new design, place it in this one, or replace the current tab's shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Open,
    Place,
    Replace,
}

/// Source image and options remembered per tab so the user can switch trace modes
/// directly from the main toolbar without re-importing the image.
#[derive(Clone)]
pub struct TraceSource {
    pub path: PathBuf,
    pub name: String,
    pub image: Arc<Image>,
    pub raw_image: Arc<Image>,
    pub ai_cleaned: bool,
    pub ai_cleaned_png: Option<Vec<u8>>,
    pub ai_advice: Option<AiImageAdvice>,
    pub opts: TraceOptions,
    pub use_threads: bool,
}

/// Which image stage is shown in the Trace Image preview pane (single-view mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewTab {
    Vector,
    Cleaned,
    Original,
}

/// Explicit left-vs-right pairing when side-by-side comparison is enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComparePair {
    OrigVsCleaned,
    CleanedVsVector,
    VersionVsVersion,
}

/// One in-memory AI purification draft version so the user can switch versions
/// non-destructively or compare two drafts side-by-side.
struct AiDraftVersion {
    label: String,
    image: Arc<Image>,
    png_bytes: Vec<u8>,
    advice: Option<AiImageAdvice>,
    tex: Option<egui::TextureHandle>,
}

/// Image generation quality tier for local GPT Image 2 cleaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AiQuality {
    Medium,
    High,
}

impl AiQuality {
    fn api_str(self) -> &'static str {
        match self {
            AiQuality::Medium => "medium",
            AiQuality::High => "high",
        }
    }
    fn label(self) -> &'static str {
        match self {
            AiQuality::Medium => "标准 (medium)",
            AiQuality::High => "高清 (high)",
        }
    }
}

/// Purification style strategy for AI image cleaning so realistic/painterly
/// sources are not forcibly flattened into cartoon vector clipart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AiCleanStyle {
    /// Inspect and faithfully follow the original image's own art style.
    Auto,
    /// Preserve realistic forms, organic transitions, and multi-tone shading layers.
    Realistic,
    /// Convert into crisp flat solid-color vector blocks (best for logos/cartoons).
    Flat,
}

impl AiCleanStyle {
    fn label(self) -> &'static str {
        match self {
            AiCleanStyle::Auto => "自动（跟随原图）",
            AiCleanStyle::Realistic => "写实分层",
            AiCleanStyle::Flat => "扁平色块",
        }
    }

    fn description(self) -> &'static str {
        match self {
            AiCleanStyle::Auto => "自动识别并忠实保持原图风格（写实保留层次，扁平保持锐利色块），仅去除背景杂物与噪点",
            AiCleanStyle::Realistic => "保留写实造型、自然色彩与多层明暗过渡，不强行卡通化或加粗描边，适合自然叠绣与流线针绘",
            AiCleanStyle::Flat => "提纯为纯平实色块与锐利矢量边缘，去除渐变与光影，适合 Logo、徽章与扁平图案",
        }
    }
}

/// Background quick-retrace job triggered from the main toolbar mode switcher.
pub struct RetraceJob {
    pub rec: u32,
    pub mode: TraceMode,
    pub opts: TraceOptions,
    pub rx: Receiver<Result<Traced, String>>,
}

/// Human-readable Chinese label for a `TraceMode`.
pub fn trace_mode_label(mode: TraceMode) -> &'static str {
    match mode {
        TraceMode::Layered => "自然叠绣（距离场通用）",
        TraceMode::Streamline => "流线针绘（方向场）",
        TraceMode::Contour => "榻榻米 + 平包针包边",
        TraceMode::Directional => "定向榻榻米",
        TraceMode::Preview => "简洁图案",
        TraceMode::Regions => "色块区域",
    }
}

/// All trace modes offered in the main toolbar quick-switcher, ordered with the
/// primary general-purpose modes first.
pub const QUICK_TRACE_MODES: &[TraceMode] = &[
    TraceMode::Layered,
    TraceMode::Streamline,
    TraceMode::Contour,
    TraceMode::Directional,
    TraceMode::Preview,
    TraceMode::Regions,
];

/// Floating reference image preview state on the main canvas editor.
#[derive(Default)]
pub struct RefPreviewState {
    pub open: bool,
    pub show_cleaned: bool,
    pub side_by_side: bool,
    cached_key: (usize, usize),
    raw_tex: Option<egui::TextureHandle>,
    cleaned_tex: Option<egui::TextureHandle>,
}

/// Dedicated folder where confirmed AI-cleaned flat blueprints & SVGs are stored
/// (`~/Documents/ZigZag/提纯库`) so the user can reuse them without re-cleaning.
pub fn cleaned_library_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Documents").join("ZigZag").join("提纯库")
}

/// Fast 64-bit FNV-1a content fingerprint (16 hex chars) for matching an original
/// image to a previously confirmed AI-cleaned blueprint.
fn hash_bytes(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn library_index_path() -> PathBuf {
    cleaned_library_dir().join("index.json")
}

fn lookup_cached_cleaned(raw_hash: &str) -> Option<PathBuf> {
    let data = std::fs::read(library_index_path()).ok()?;
    let map: std::collections::BTreeMap<String, String> = serde_json::from_slice(&data).ok()?;
    let rel = map.get(raw_hash)?;
    let p = cleaned_library_dir().join(rel);
    p.is_file().then_some(p)
}

fn save_to_cleaned_library(
    stem: &str,
    raw_hash: &str,
    png_bytes: &[u8],
    advice: Option<&AiImageAdvice>,
) -> Result<PathBuf, String> {
    let dir = cleaned_library_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建提纯库目录失败：{e}"))?;
    let safe_stem: String = stem
        .chars()
        .map(|c| if c == '/' || c == '\\' || c == ':' { '_' } else { c })
        .collect();
    let base = if safe_stem.is_empty() {
        format!("cleaned_{}", &raw_hash[..8.min(raw_hash.len())])
    } else if safe_stem.ends_with("_clean") {
        safe_stem
    } else {
        format!("{safe_stem}_clean")
    };
    let png_name = format!("{base}.png");
    let png_path = dir.join(&png_name);
    std::fs::write(&png_path, png_bytes).map_err(|e| format!("保存提纯 PNG 失败：{e}"))?;
    if let Some(adv) = advice {
        AiImageAdvice::save_sidecar(&png_path, adv);
    }
    let idx_path = library_index_path();
    let mut map: std::collections::BTreeMap<String, String> = std::fs::read(&idx_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if !raw_hash.is_empty() {
        map.insert(raw_hash.to_string(), png_name);
        if let Ok(json) = serde_json::to_vec_pretty(&map) {
            let _ = std::fs::write(&idx_path, json);
        }
    }
    Ok(png_path)
}

fn reveal_in_finder(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
}

type Done = (u64, Result<(Traced, egui::ColorImage), String>);

pub struct TraceUi {
    pub path: PathBuf,
    pub name: String,
    pub target: Target,
    image: Arc<Image>,
    /// Original uncleaned image kept so the user can toggle back after AI flat-blueprint cleaning.
    raw_image: Arc<Image>,
    /// Content hash of the original file for automatic cleaned-library reuse.
    raw_hash: String,
    /// True when `image` is currently the AI-cleaned flat blueprint.
    ai_cleaned: bool,
    /// True once the user has confirmed & saved this cleaned blueprint to the library (or loaded it from there).
    ai_confirmed: bool,
    /// True when this cleaned blueprint was automatically loaded from the confirmed library cache.
    ai_reused: bool,
    /// Saved path inside `~/Documents/ZigZag/提纯库/` when confirmed.
    ai_saved_path: Option<PathBuf>,
    /// Raw PNG bytes of the current AI-cleaned flat blueprint (passed alongside the original on refinement turns).
    ai_cleaned_png: Option<Vec<u8>>,
    /// All AI-cleaned draft versions generated/loaded in this session (non-destructive version history).
    ai_versions: Vec<AiDraftVersion>,
    /// Index of the currently active version in `ai_versions`.
    ai_active_idx: usize,
    /// Index of the comparison baseline version in `ai_versions` (for `ComparePair::VersionVsVersion`).
    ai_compare_idx: usize,
    /// Pending human-readable tag for the in-flight AI generation job.
    ai_pending_tag: String,
    /// User's custom refinement prompt for regenerating/improving the flat blueprint.
    ai_prompt: String,
    /// Quality tier (`medium` default, `high` optional) for `gpt-image-2`.
    ai_quality: AiQuality,
    /// Style preservation / purification strategy (`Auto` by default to match the source image).
    ai_style: AiCleanStyle,
    /// Structured AI vision diagnosis + per-mode stitch suggestions (also cached as `{stem}.json`).
    ai_advice: Option<AiImageAdvice>,
    /// True once the user manually changes colors/cleanup so mode switching doesn't overwrite them.
    user_customized_params: bool,
    /// Background AI vision-diagnosis + purification job.
    ai_running: Option<Receiver<Result<(Arc<Image>, Vec<u8>, Option<AiImageAdvice>), String>>>,
    /// Last AI cleaning error message, if any.
    ai_error: Option<String>,
    pub opts: TraceOptions,
    /// Use the active palette's threads.
    pub use_threads: bool,
    /// Lock the height to the width (aspect kept): height from width.
    aspect: f64,
    pub result: Option<Result<Traced, String>>,
    preview: Option<egui::TextureHandle>,
    raw_tex: Option<egui::TextureHandle>,
    cleaned_tex: Option<egui::TextureHandle>,
    preview_tab: PreviewTab,
    compare_pair: ComparePair,
    compare_side_by_side: bool,
    /// The options of the trace running now, and how far the request count is.
    running: Option<(u64, Receiver<Done>)>,
    asked: u64,
    shown: u64,
    traced: Option<(TraceOptions, bool)>,
}

const PREVIEW: Vec2 = Vec2::new(520.0, 440.0);

/// Draw SVG text into an image that fits `max` (for the preview).
fn rasterize(svg: &str, max: Vec2) -> Option<egui::ColorImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let size = tree.size();
    // Twice the window size, so it's sharp on a Retina screen.
    let s = ((max.x * 2.0) / size.width()).min((max.y * 2.0) / size.height());
    let (w, h) = (
        (size.width() * s).ceil().max(1.0) as u32,
        (size.height() * s).ceil().max(1.0) as u32,
    );
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(s, s),
        &mut pm.as_mut(),
    );
    Some(egui::ColorImage::from_rgba_premultiplied(
        [w as usize, h as usize],
        pm.data(),
    ))
}

/// A smaller copy of the image for showing it (box-filtered).
pub(crate) fn thumbnail(img: &Image, max: Vec2) -> egui::ColorImage {
    let (w, h) = img.size();
    let s = ((max.x * 2.0) / w as f32)
        .min((max.y * 2.0) / h as f32)
        .min(1.0);
    let (tw, th) = (
        ((w as f32 * s).round() as usize).max(1),
        ((h as f32 * s).round() as usize).max(1),
    );
    let rgba = img.rgba();
    let mut out = Vec::with_capacity(tw * th * 4);
    for ty in 0..th {
        let (y0, y1) = (
            ty * h as usize / th,
            ((ty + 1) * h as usize / th).max(ty * h as usize / th + 1),
        );
        for tx in 0..tw {
            let (x0, x1) = (
                tx * w as usize / tw,
                ((tx + 1) * w as usize / tw).max(tx * w as usize / tw + 1),
            );
            let mut acc = [0u32; 4];
            let mut n = 0;
            for y in y0..y1.min(h as usize) {
                for x in x0..x1.min(w as usize) {
                    let i = (y * w as usize + x) * 4;
                    for k in 0..4 {
                        acc[k] += rgba[i + k] as u32;
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            out.extend(acc.iter().map(|v| (v / n) as u8));
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([tw, th], &out)
}

/// Hot-reloaded prompt templates for AI embroidery diagnosis and image purification,
/// read on every run from `~/Library/Application Support/ZigZag/ai_clean_prompts.json`
/// (or `ZIGZAG_AI_PROMPTS_CONFIG`) so prompt engineering never requires recompiling.
#[derive(Clone, Debug)]
struct AiPromptTemplates {
    diagnose: String,
    auto: String,
    realistic: String,
    flat: String,
    refine_default: String,
    refine_with_note: String,
}

const AI_PROMPTS_SCHEMA_VERSION: u64 = 7;

impl Default for AiPromptTemplates {
    fn default() -> Self {
        Self {
            diagnose: concat!(
                "You are an expert machine-embroidery digitizer analyzing a source image before purification and stitch planning (home embroidery machine, ~100x100 mm hoop, ~0.4 mm physical thread width).\n",
                "Think from the first principles of physical thread on fabric:\n",
                "1. Thread is a physical ~0.4 mm filament, NOT a pixel. Isolated tiny specks or thin anti-aliased transition fringes force slow jumps, thread trims, and lock-stitch knots.\n",
                "2. Coherent main thread tones stitch far cleaner than noisy micro-shades.\n",
                "3. Strictly preserve the source image's native artistic style, authentic hues, and dark-to-light balance. Remove only background clutter, cast shadows, camera/compression noise, glare, and physical stitch/fabric grain if it is a photo of an existing embroidered piece.\n",
                "4. Our engine offers three primary embroidery modes:\n",
                "   - \"layered\" (自然叠绣): solid dark base Tatami + feathered organic upper patches + narrow Satin + single-run fine lines. Ideal for realistic, painterly, multi-tone textured subjects AND fine-linework artwork.\n",
                "   - \"streamline\" (流线针绘): continuous curved directional flow stitches following image flow fields. Ideal for painterly, fur/feather, organic, or flowing linework subjects.\n",
                "   - \"contour\" (榻榻米+平包针包边): crisp non-overlapping Tatami color blocks + smooth Satin outer border. Ideal for flat logos, badges, cartoons, and bold clean regions; on complex multi-tone images it needs aggressive speckle cleanup (\"simplify_speckles\") to avoid excessive trims.\n",
                "5. Our engine offers three discrete speckle-cleanup levels:\n",
                "   - \"preserve_fine\": protects thin high-contrast lines, outlines, and small highlights (~0.2 mm² floor).\n",
                "   - \"balanced\": keeps high-contrast structures while merging low/medium-contrast transition speckles and anti-aliasing fringes.\n",
                "   - \"simplify_speckles\": aggressively merges small mottling patches and narrow (<2 mm) transition slivers to keep trims and sew time low.\n\n",
                "Inspect the attached image carefully and reply with STRICT JSON ONLY (no markdown fences, no extra prose) matching this schema:\n",
                "{\n",
                "  \"image_type\": \"realistic_textured\" | \"flat_linework\" | \"bold_graphic\",\n",
                "  \"style_reason_zh\": \"一句话说明原图风格与关键视觉特征（简体中文，不超过28字）\",\n",
                "  \"recommended_mode\": \"layered\" | \"streamline\" | \"contour\",\n",
                "  \"mode_reason_zh\": \"一句话从刺绣针法与剪线工艺角度说明为何最推荐该模式（简体中文，不超过36字）\",\n",
                "  \"purify_guidance\": \"Concise English note for a flat matte silk-screen color-separation plate: list the 4-7 exact solid thread colors, key silhouette/structural details, and organic vs crisp block-edge character to preserve (never ask for smooth gradients, glossy highlights, or 3D shading).\",\n",
                "  \"modes\": {\n",
                "    \"layered\":    {\"colors\": 4, \"cleanup\": \"balanced\",          \"note_zh\": \"简短参数理由（<=18字）\"},\n",
                "    \"streamline\": {\"colors\": 4, \"cleanup\": \"balanced\",          \"note_zh\": \"简短参数理由（<=18字）\"},\n",
                "    \"contour\":    {\"colors\": 4, \"cleanup\": \"simplify_speckles\", \"note_zh\": \"简短参数理由（<=18字）\"}\n",
                "  }\n",
                "}"
            )
            .to_string(),
            auto: concat!(
                "You are preparing a clean, flat, matte silk-screen print / gouache color-separation plate of Image 1 for machine embroidery digitizing.\n",
                "First analyze Image 1 to understand its subject, silhouette, native color palette, and boundary character.\n",
                "CRITICAL RULES:\n",
                "1. EXACT SHAPE & PLACEMENT: Preserve Image 1's exact silhouette, proportions, framing, and the exact placement of every color region, marking, and structural line 1:1. Do not invent new elements, frames, or text.\n",
                "2. FAITHFUL COLORIMETRIC THREAD PALETTE (4-7 FLAT MATTE COLORS): Sample 4-7 uniform, flat, matte solid thread colors directly from Image 1's own native hues, saturation, color temperature, and dark-to-light value balance. Do NOT artificially boost contrast or saturation, do NOT shift Image 1's color temperature, and do NOT promote transient photographic glare or rim specular reflections into stray bright dots along edges. Every region must be 100% flat solid color.\n",
                "3. STRICTLY FORBIDDEN: ZERO smooth gradients or airbrush blending; ZERO glossy highlights, 3D embossing, bevels, or lighting/shading; ZERO drop shadows on the background; ZERO fine oil-painting brush fibers, hair-like streaks, or over-sharpened micro-textures; ZERO embroidery stitch grain or photo noise.\n",
                "4. DELICATE FAITHFUL BOUNDARIES (NO BLOBBY POSTERIZATION OR STIFF CLIPART): Match Image 1's natural edge character using clean, crisp solid-color shapes—where Image 1 has organic, variegated, feathery, or painterly transitions, preserve their fine directional rhythm and delicate interlocking feathered edges (like a master screen-print color plate), avoiding both coarse rounded blobs and stiff geometric curves; where Image 1 is a flat graphic or logo, keep edges crisp and smooth. Merge only tiny isolated confetti specks into cohesive stitchable shapes.\n",
                "5. BACKGROUND: Fully transparent background (alpha = 0 outside the subject) with a clean, smooth outer silhouette."
            )
            .to_string(),
            realistic: concat!(
                "You are preparing a clean, flat, matte silk-screen print / gouache color-separation plate of Image 1 for realistic layered or streamline machine embroidery.\n",
                "1. EXACT SHAPE & PLACEMENT: Preserve Image 1's exact silhouette, proportions, internal structures, and the exact placement of every tonal area and marking 1:1.\n",
                "2. FAITHFUL COLORIMETRIC THREAD PALETTE (5-8 FLAT MATTE COLORS): Sample 5-8 uniform, flat matte solid thread colors directly from Image 1's own native hues, saturation, color temperature, and dark-to-light value balance. Do NOT exaggerate contrast or saturation, and ignore photographic glare/rim reflections so they do not become stray bright dots. Every region must be 100% flat solid color.\n",
                "3. STRICTLY FORBIDDEN: ZERO smooth gradients or airbrush blending; ZERO glossy highlights, 3D embossing, bevels, or lighting/shading; ZERO drop shadows on the background; ZERO fine painted brush fibers, hair-like streaks, or over-sharpened micro-textures; ZERO stitch grain or photo noise.\n",
                "4. DELICATE ORGANIC FEATHERED BOUNDARIES: Translate natural organic, variegated, or painterly transitions into cohesive solid-color shapes with fine directional interlocking feathered screen-print boundaries (avoid coarse rounded blobs, avoid stiff generic clipart, and do NOT invent thick outlines). Merge only tiny isolated confetti dots into stitchable shapes.\n",
                "5. BACKGROUND: Fully transparent background (alpha = 0 outside the subject) with a clean, smooth outer silhouette."
            )
            .to_string(),
            flat: concat!(
                "Convert Image 1 into an ultra-clean, flat matte silk-screen / graphic emblem color-separation plate for machine embroidery digitizing on a transparent background (alpha = 0 outside the subject). ",
                "Preserve the exact silhouette, proportions, native color palette (matching Image 1's own hues, saturation, and value balance), and all key lines and color regions faithfully using 2-6 strictly flat solid colors only with crisp smooth geometric/graphic edges—ZERO shading, ZERO gradients, ZERO stitch/fabric texture, ZERO glossy highlights, ZERO drop shadows, ZERO anti-aliased blur."
            )
            .to_string(),
            refine_default: "Image 1 is the original reference image (strict anchor for geometry, style, and color palette). Image 2 is a previous purified draft that still has imperfections. Regenerate a cleaner, more faithful purified image based on Image 1 while fixing any blotches, style drift, stray colors, lost details, or noise seen in Image 2.\nStyle & purification rules: {style_rules}".to_string(),
            refine_with_note: "Image 1 is the original reference image (strict anchor for geometry, style, and color palette). Image 2 is a previous purified draft. Produce an improved purified image that faithfully preserves Image 1's silhouette and layout while applying the user's specific refinement instructions to fix Image 2:\nUser refinement instructions: {user_note}\nStyle & purification rules: {style_rules}".to_string(),
        }
    }
}

fn ai_prompts_config_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ZIGZAG_AI_PROMPTS_CONFIG") {
        let pb = PathBuf::from(p);
        if !pb.as_os_str().is_empty() {
            return Some(pb);
        }
    }
    crate::dock::config_file("ai_clean_prompts.json")
}

impl AiPromptTemplates {
    fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "_version": AI_PROMPTS_SCHEMA_VERSION,
            "_comment": "AI 视觉诊断与图像提纯 Prompt 热加载模板（改完保存即可生效，无需重新编译）。refine_* 支持 {style_rules} 和 {user_note} 占位符。",
            "diagnose": self.diagnose,
            "auto": self.auto,
            "realistic": self.realistic,
            "flat": self.flat,
            "refine_default": self.refine_default,
            "refine_with_note": self.refine_with_note,
        })
    }

    fn from_json_value(v: &serde_json::Value) -> Self {
        let d = Self::default();
        let text = |k: &str, fallback: String| -> String {
            v.get(k)
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or(fallback)
        };
        Self {
            diagnose: text("diagnose", d.diagnose),
            auto: text("auto", d.auto),
            realistic: text("realistic", d.realistic),
            flat: text("flat", d.flat),
            refine_default: text("refine_default", d.refine_default),
            refine_with_note: text("refine_with_note", d.refine_with_note),
        }
    }

    fn ensure_file() -> Option<PathBuf> {
        let path = ai_prompts_config_path()?;
        let needs_write = if !path.is_file() {
            true
        } else {
            // Upgrade legacy v1 auto-generated template file (lacking `_version` >= 2 / `diagnose`)
            // to the first-principles v2 templates automatically.
            std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .is_none_or(|v| {
                    v.get("_version")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(1)
                        < AI_PROMPTS_SCHEMA_VERSION
                })
        };
        if needs_write {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(bytes) = serde_json::to_vec_pretty(&Self::default().to_json_value()) {
                let _ = std::fs::write(&path, bytes);
            }
        }
        Some(path)
    }

    fn load_live() -> Self {
        let Some(path) = Self::ensure_file() else {
            return Self::default();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return Self::default();
        };
        serde_json::from_slice::<serde_json::Value>(&bytes)
            .map(|v| Self::from_json_value(&v))
            .unwrap_or_default()
    }
}

/// Build the prompt for AI image purification from explicit templates, style strategy,
/// optional per-image vision diagnosis guidance, optional user refinement notes, and
/// whether a previous draft is being refined.
fn build_ai_clean_prompt_with(
    tpl: &AiPromptTemplates,
    style: AiCleanStyle,
    user_note: &str,
    has_prev: bool,
    diagnosed_guidance: Option<&str>,
) -> String {
    let base_rules = match style {
        AiCleanStyle::Auto => tpl.auto.as_str(),
        AiCleanStyle::Realistic => tpl.realistic.as_str(),
        AiCleanStyle::Flat => tpl.flat.as_str(),
    };
    let style_rules = match diagnosed_guidance.map(str::trim).filter(|s| !s.is_empty()) {
        Some(g) => format!("{base_rules}\nImage-specific embroidery analysis & guidance: {g}"),
        None => base_rules.to_string(),
    };

    if has_prev {
        if user_note.is_empty() {
            tpl.refine_default.replace("{style_rules}", &style_rules)
        } else {
            tpl.refine_with_note
                .replace("{user_note}", user_note)
                .replace("{style_rules}", &style_rules)
        }
    } else if user_note.is_empty() {
        style_rules
    } else {
        format!("{style_rules}\nAdditional user instructions: {user_note}")
    }
}

/// Extract a JSON object from an LLM text reply (handles optional ```json fences).
fn extract_json_object(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed)
        && v.is_object()
    {
        return Some(v);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(&trimmed[start..=end])
        .ok()
        .filter(|v| v.is_object())
}

/// Call local `gpt-6.1-sol` vision via `/v1/chat/completions` to analyze the source image
/// from machine-embroidery first principles and produce both tailored purification guidance
/// and per-mode stitch recommendations.
fn diagnose_image_via_local_proxy(
    mime: &str,
    b64_raw: &str,
    image_url: &str,
    api_key: &str,
    diagnose_prompt: &str,
) -> Option<AiImageAdvice> {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let chat_url = std::env::var("ZIGZAG_AI_CHAT_URL").unwrap_or_else(|_| {
        if let Some(prefix) = image_url.strip_suffix("/images/edits") {
            format!("{prefix}/chat/completions")
        } else {
            "http://127.0.0.1:8317/v1/chat/completions".to_string()
        }
    });
    let chat_model =
        std::env::var("ZIGZAG_AI_CHAT_MODEL").unwrap_or_else(|_| "gpt-6.1-sol".to_string());

    let payload = serde_json::json!({
        "model": chat_model,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": diagnose_prompt },
                { "type": "image_url", "image_url": { "url": format!("data:{mime};base64,{b64_raw}") } }
            ]
        }],
        "max_tokens": 700,
        "temperature": 0.2,
    });
    let body = serde_json::to_vec(&payload).ok()?;

    let mut child = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "45",
            "-X",
            "POST",
            &chat_url,
            "-H",
            &format!("Authorization: Bearer {api_key}"),
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&body);
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let resp: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let content = resp.pointer("/choices/0/message/content")?.as_str()?;
    let parsed = extract_json_object(content)?;
    AiImageAdvice::from_json_value(&parsed)
}

/// Call the local OpenAI-compatible proxy (`gpt-6.1-sol` vision diagnosis + `gpt-image-2` edit)
/// to diagnose the image's artistic style & stitch strategy, then purify it into an embroidery-ready
/// master PNG while strictly respecting its native style.
/// When `prev_cleaned_png` is provided, sends BOTH the original photo (Image 1, geometry/style anchor)
/// and the previous cleaned draft (Image 2, to be improved) along with `user_prompt`.
fn ai_clean_image_via_local_proxy(
    path: &Path,
    img_w: u32,
    img_h: u32,
    quality: AiQuality,
    style: AiCleanStyle,
    user_prompt: &str,
    prev_cleaned_png: Option<&[u8]>,
    existing_advice: Option<AiImageAdvice>,
) -> Result<(Arc<Image>, Vec<u8>, Option<AiImageAdvice>), String> {
    use base64::Engine as _;
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let bytes = std::fs::read(path).map_err(|e| format!("读取原图失败：{e}"))?;
    let mime = match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/jpeg",
    };
    let b64_raw = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let size = if (img_h as f64) > (img_w as f64) * 1.15 {
        "1024x1536"
    } else if (img_w as f64) > (img_h as f64) * 1.15 {
        "1536x1024"
    } else {
        "1024x1024"
    };
    let url = std::env::var("ZIGZAG_AI_IMAGE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:8317/v1/images/edits".to_string());
    let api_key =
        std::env::var("ZIGZAG_AI_API_KEY").unwrap_or_else(|_| "local-dev-key".to_string());

    let tpl = AiPromptTemplates::load_live();
    // Stage 1: Vision diagnosis (~2s) to understand the image's style, key structures, and
    // optimal embroidery parameters before generating the purified master PNG.
    // Reuses `existing_advice` on multi-turn refinements to avoid redundant calls.
    let advice = match existing_advice {
        Some(a) if prev_cleaned_png.is_some() => Some(a),
        _ => diagnose_image_via_local_proxy(mime, &b64_raw, &url, &api_key, &tpl.diagnose),
    };

    let user_note = user_prompt.trim();
    let mut images_arr = vec![serde_json::json!({
        "image_url": format!("data:{mime};base64,{b64_raw}")
    })];
    if let Some(prev_png) = prev_cleaned_png {
        let b64_prev = base64::engine::general_purpose::STANDARD.encode(prev_png);
        images_arr.push(serde_json::json!({
            "image_url": format!("data:image/png;base64,{b64_prev}")
        }));
    }
    let diagnosed_guidance = advice
        .as_ref()
        .map(|a| a.purify_guidance.as_str())
        .filter(|s| !s.is_empty());
    let prompt = build_ai_clean_prompt_with(
        &tpl,
        style,
        user_note,
        prev_cleaned_png.is_some(),
        diagnosed_guidance,
    );

    let payload = serde_json::json!({
        "model": "gpt-image-2",
        "prompt": prompt,
        "images": images_arr,
        "quality": quality.api_str(),
        "size": size,
        "background": "transparent",
        "output_format": "png",
    });
    let body = serde_json::to_vec(&payload).map_err(|e| format!("序列化请求失败：{e}"))?;

    let mut child = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "180",
            "-X",
            "POST",
            &url,
            "-H",
            &format!("Authorization: Bearer {api_key}"),
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动 curl：{e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&body)
            .map_err(|e| format!("发送请求数据失败：{e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("等待本地 AI 接口失败：{e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("本地 AI 接口调用失败：{}", err.trim()));
    }
    let resp: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("解析响应 JSON 失败：{e}"))?;
    if let Some(msg) = resp.pointer("/error/message").and_then(|v| v.as_str()) {
        return Err(format!("本地 AI 返回错误：{msg}"));
    }
    let b64_out = resp
        .pointer("/data/0/b64_json")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "响应中未找到生成的图像数据 (data[0].b64_json)".to_string())?;
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(b64_out)
        .map_err(|e| format!("解码生成图片失败：{e}"))?;
    let decoded = Image::decode(&png_bytes).map_err(|e| format!("解析生成图片失败：{e:#}"))?;
    Ok((Arc::new(decoded), png_bytes, advice))
}

impl Studio {
    /// Start tracing an image file (from Open, a drop or Place).
    pub fn open_image(&mut self, path: &Path, target: Target) {
        self.open_image_for_mode(path, target, None);
    }

    pub(crate) fn open_image_for_mode(
        &mut self,
        path: &Path,
        target: Target,
        mode: Option<TraceMode>,
    ) {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                self.status = format!("Couldn't read {}: {e}", path.display());
                return;
            }
        };
        let image = match Image::decode(&bytes) {
            Ok(i) => i,
            Err(e) => {
                self.status = format!("Couldn't open {}: {e:#}", path.display());
                return;
            }
        };
        let (w, h) = image.size();
        let aspect = h as f64 / w.max(1) as f64;
        // As big as fits 80% of the hoop.
        let (hw, hh) = self.hoop_dims();
        let width_mm = (hw * 0.8).min(hh * 0.8 / aspect).max(5.0);
        let mut opts = TraceOptions {
            width_mm: (width_mm * 2.0).round() / 2.0,
            ..TraceOptions::default()
        };
        if !self.prefs.advanced {
            opts.mode = TraceMode::Contour;
        }
        if let Some(mode) = mode {
            opts.mode = mode;
        }
        if target == Target::Replace {
            let bounds = zigzag::svg::shapes_bounds(&self.doc.shapes);
            if bounds.width() >= 10.0 {
                opts.width_mm = bounds.width() / 10.0;
            }
        }
        let raw_hash = hash_bytes(&bytes);
        let raw_arc = Arc::new(image);
        let lib_dir = cleaned_library_dir();
        let opened_from_lib = path.starts_with(&lib_dir);

        // If the user previously confirmed & saved a cleaned blueprint for this exact
        // original image, auto-load it (and its companion AI advice JSON) so they never
        // pay/wait to re-clean it.
        let mut active_image = raw_arc.clone();
        let mut ai_cleaned = false;
        let mut ai_confirmed = opened_from_lib;
        let mut ai_reused = false;
        let mut ai_saved_path = opened_from_lib.then(|| path.to_path_buf());
        let mut ai_cleaned_png = opened_from_lib.then(|| bytes.clone());
        let mut ai_advice = if opened_from_lib {
            AiImageAdvice::load_sidecar(path)
        } else {
            None
        };
        if !opened_from_lib
            && let Some(cached_path) = lookup_cached_cleaned(&raw_hash)
            && let Ok(c_bytes) = std::fs::read(&cached_path)
            && let Ok(c_img) = Image::decode(&c_bytes)
        {
            ai_advice = AiImageAdvice::load_sidecar(&cached_path);
            active_image = Arc::new(c_img);
            ai_cleaned = true;
            ai_confirmed = true;
            ai_reused = true;
            ai_saved_path = Some(cached_path);
            ai_cleaned_png = Some(c_bytes);
        }
        // Apply cached AI recommendations (mode + per-mode colors & cleanup level) unless
        // the caller explicitly requested a specific mode.
        if let Some(adv) = &ai_advice {
            if mode.is_none() && !self.prefs.advanced {
                opts.mode = adv.recommended_mode;
            }
            let cur_mode = opts.mode;
            adv.apply_to_opts(&mut opts, cur_mode);
        }

        let mut ai_versions = Vec::new();
        if ai_cleaned
            && let Some(png_b) = &ai_cleaned_png
        {
            ai_versions.push(AiDraftVersion {
                label: "v1 · 提纯库缓存".to_string(),
                image: active_image.clone(),
                png_bytes: png_b.clone(),
                advice: ai_advice.clone(),
                tex: None,
            });
        }
        self.trace = Some(TraceUi {
            path: path.to_path_buf(),
            name: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            target,
            raw_image: raw_arc,
            raw_hash,
            image: active_image,
            ai_cleaned,
            ai_confirmed,
            ai_reused,
            ai_saved_path,
            ai_cleaned_png,
            ai_versions,
            ai_active_idx: 0,
            ai_compare_idx: 0,
            ai_pending_tag: String::new(),
            ai_prompt: String::new(),
            ai_quality: AiQuality::Medium,
            ai_style: AiCleanStyle::Auto,
            ai_advice,
            user_customized_params: false,
            ai_running: None,
            ai_error: None,
            opts,
            use_threads: false,
            aspect,
            result: None,
            preview: None,
            raw_tex: None,
            cleaned_tex: None,
            preview_tab: PreviewTab::Vector,
            compare_pair: ComparePair::CleanedVsVector,
            compare_side_by_side: ai_cleaned || opened_from_lib,
            running: None,
            asked: 0,
            shown: 0,
            traced: None,
        });
        self.status = if opened_from_lib {
            format!("已从提纯库加载底稿，请选择刺绣模式：{}", path.display())
        } else if ai_reused {
            format!("已自动复用提纯库中确认过的版本：{}", path.display())
        } else {
            format!("Tracing {}…", path.display())
        };
    }

    /// Open the native file picker directly inside `~/Documents/ZigZag/提纯库/`.
    /// Filters to pure image blueprints (PNG/JPG) so importing from the library always
    /// opens the mode-selection Trace window instead of bypassing it with a mode-locked SVG.
    pub fn open_cleaned_library(&mut self) {
        let dir = cleaned_library_dir();
        let _ = std::fs::create_dir_all(&dir);
        self.file_dialog(
            crate::file_dialog::Request::open()
                .directory(Some(dir))
                .filter("提纯底稿 (PNG)", &["png", "jpg", "jpeg"]),
            crate::file_dialog::Then::Open,
        );
    }

    fn trace_threads(&self) -> Vec<[u8; 3]> {
        self.palettes
            .colors(self.palettes.source, crate::threads::Brand::Brother)
            .into_iter()
            .map(|(c, _)| c)
            .collect()
    }

    /// Keep the trace up to date with the options (one at a time, in the background).
    fn trace_work(&mut self, ctx: &egui::Context) {
        let threads = self.trace_threads();
        let Some(t) = self.trace.as_mut() else {
            return;
        };
        if let Some(rx) = &t.ai_running {
            match rx.try_recv() {
                Ok(Ok((cleaned, png_bytes, advice))) => {
                    t.ai_running = None;
                    t.ai_error = None;
                    let first_clean = !t.ai_cleaned;
                    let prev_active = t.ai_active_idx;
                    let ver_num = t.ai_versions.len() + 1;
                    let tag = if t.ai_pending_tag.is_empty() {
                        format!("v{ver_num} · 提纯稿")
                    } else {
                        format!("v{ver_num} · {}", t.ai_pending_tag)
                    };
                    t.ai_versions.push(AiDraftVersion {
                        label: tag,
                        image: cleaned.clone(),
                        png_bytes: png_bytes.clone(),
                        advice: advice.clone(),
                        tex: None,
                    });
                    t.ai_active_idx = t.ai_versions.len() - 1;
                    if t.ai_versions.len() >= 2 {
                        t.ai_compare_idx = prev_active.min(t.ai_versions.len() - 2);
                    }
                    t.ai_cleaned = true;
                    t.ai_confirmed = false;
                    t.ai_reused = false;
                    t.ai_cleaned_png = Some(png_bytes);
                    t.image = cleaned;
                    if let Some(adv) = advice {
                        if first_clean && !t.user_customized_params {
                            t.opts.mode = adv.recommended_mode;
                            adv.apply_to_opts(&mut t.opts, adv.recommended_mode);
                        }
                        self.status = format!(
                            "AI 提纯完成（{}），已推荐「{}」并预填参数…",
                            adv.image_type_label(),
                            trace_mode_label(adv.recommended_mode),
                        );
                        t.ai_advice = Some(adv);
                    } else {
                        self.status = "AI 提纯完成，正在重新矢量化…".into();
                    }
                    t.cleaned_tex = None;
                    t.traced = None;
                    t.running = None;
                    // Auto-show side-by-side comparison so the user immediately sees
                    // the AI-cleaned master blueprint next to the original (or previous version).
                    t.preview_tab = PreviewTab::Cleaned;
                    t.compare_pair = if t.ai_versions.len() >= 2 {
                        ComparePair::VersionVsVersion
                    } else {
                        ComparePair::OrigVsCleaned
                    };
                    t.compare_side_by_side = true;
                }
                Ok(Err(e)) => {
                    t.ai_running = None;
                    t.ai_error = Some(e.clone());
                    self.status = e;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(80));
                }
                Err(_) => {
                    t.ai_running = None;
                }
            }
        }
        if let Some((n, rx)) = &t.running {
            match rx.try_recv() {
                Ok((n, done)) => {
                    t.running = None;
                    t.shown = n;
                    match done {
                        Ok((traced, img)) => {
                            t.preview = Some(ctx.load_texture(
                                "trace-preview",
                                img,
                                egui::TextureOptions::LINEAR,
                            ));
                            t.result = Some(Ok(traced));
                        }
                        Err(e) => {
                            t.preview = None;
                            t.result = Some(Err(e));
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    let _ = n;
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return;
                }
                Err(_) => t.running = None,
            }
        }
        let want = (t.opts.clone(), t.use_threads);
        if t.traced.as_ref() == Some(&want) {
            return;
        }
        t.traced = Some(want);
        t.asked += 1;
        let n = t.asked;
        let mut opts = t.opts.clone();
        opts.threads = if t.use_threads { threads } else { Vec::new() };
        let image = t.image.clone();
        let raw_texture = t.ai_cleaned.then(|| t.raw_image.clone());
        let (tx, rx) = channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let r = zigzag::trace::trace_with_texture(&image, raw_texture.as_deref(), &opts)
                .map_err(|e| format!("{e:#}"))
                .and_then(|t| {
                    let img = rasterize(&t.svg, PREVIEW).ok_or("couldn't draw the preview")?;
                    Ok((t, img))
                });
            let _ = tx.send((n, r));
            repaint.request_repaint();
        });
        t.running = Some((n, rx));
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }

    /// Re-open the full Trace Image modal pre-loaded with this tab's source image and options.
    pub fn open_retrace_modal(&mut self) {
        let Some(src) = self.trace_source.clone() else {
            return;
        };
        let (w, h) = src.image.size();
        let aspect = h as f64 / w.max(1) as f64;
        let raw_hash = std::fs::read(&src.path)
            .map(|b| hash_bytes(&b))
            .unwrap_or_default();
        let mut opts = src.opts;
        if let Some(mode) = self.doc.trace_mode {
            opts.mode = mode;
        }
        let mut ai_versions = Vec::new();
        if src.ai_cleaned
            && let Some(png_b) = &src.ai_cleaned_png
        {
            ai_versions.push(AiDraftVersion {
                label: "v1 · 当前提纯稿".to_string(),
                image: src.image.clone(),
                png_bytes: png_b.clone(),
                advice: src.ai_advice.clone(),
                tex: None,
            });
        }
        self.trace = Some(TraceUi {
            path: src.path.clone(),
            name: src.name.clone(),
            target: Target::Replace,
            raw_image: src.raw_image,
            raw_hash,
            image: src.image,
            ai_cleaned: src.ai_cleaned,
            ai_confirmed: false,
            ai_reused: false,
            ai_saved_path: None,
            ai_cleaned_png: src.ai_cleaned_png,
            ai_versions,
            ai_active_idx: 0,
            ai_compare_idx: 0,
            ai_pending_tag: String::new(),
            ai_prompt: String::new(),
            ai_quality: AiQuality::Medium,
            ai_style: AiCleanStyle::Auto,
            ai_advice: src.ai_advice,
            user_customized_params: false,
            ai_running: None,
            ai_error: None,
            opts,
            use_threads: src.use_threads,
            aspect,
            result: None,
            preview: None,
            raw_tex: None,
            cleaned_tex: None,
            preview_tab: PreviewTab::Vector,
            compare_pair: ComparePair::CleanedVsVector,
            compare_side_by_side: src.ai_cleaned,
            running: None,
            asked: 0,
            shown: 0,
            traced: None,
        });
        self.status = format!("重新转换 {}…", src.path.display());
    }

    /// Immediately re-trace the active tab's source image in a new `TraceMode` in the background.
    pub fn quick_retrace_mode(&mut self, ctx: &egui::Context, mode: TraceMode) {
        let Some(src) = self.trace_source.clone() else {
            return;
        };
        if self.doc.trace_mode.unwrap_or(src.opts.mode) == mode && self.retrace_job.is_none() {
            return;
        }
        let mut opts = src.opts.clone();
        opts.mode = mode;
        // When switching modes from the main toolbar, adopt the AI-recommended cleanup
        // level and color count for the target mode if available (e.g. switching from
        // Layered to Contour automatically raises cleanup to avoid excessive trims).
        if let Some(adv) = &src.ai_advice {
            adv.apply_to_opts(&mut opts, mode);
        }
        let mut run_opts = opts.clone();
        run_opts.threads = if src.use_threads {
            self.trace_threads()
        } else {
            Vec::new()
        };
        let image = src.image.clone();
        let raw_texture = src.ai_cleaned.then(|| src.raw_image.clone());
        let (tx, rx) = channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let r = zigzag::trace::trace_with_texture(&image, raw_texture.as_deref(), &run_opts)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            repaint.request_repaint();
        });
        self.retrace_job = Some(RetraceJob {
            rec: self.session.rec,
            mode,
            opts,
            rx,
        });
        self.status = format!("正在切换到「{}」…", trace_mode_label(mode));
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }

    /// Poll a background toolbar quick-retrace job and apply it in place when finished.
    fn retrace_work(&mut self, ctx: &egui::Context) {
        let Some(job) = self.retrace_job.as_ref() else {
            return;
        };
        match job.rx.try_recv() {
            Ok(done) => {
                let job = self.retrace_job.take().unwrap();
                match done {
                    Ok(traced) => {
                        if let Some(tab_i) = self.tab_of(job.rec) {
                            let opts = job.opts;
                            let mode = job.mode;
                            self.visit(tab_i, |s| {
                                s.apply_retrace_in_place(&traced, opts, None);
                                s.status = format!(
                                    "已切换为「{}」（{} 色，{} 个对象）",
                                    trace_mode_label(mode),
                                    traced.colors.len(),
                                    traced.shapes + traced.lines
                                );
                            });
                        }
                    }
                    Err(e) => {
                        self.status = format!("切换模式失败：{e}");
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(_) => {
                self.retrace_job = None;
            }
        }
    }

    /// Replace the current tab's shapes with a freshly traced result while keeping
    /// the user's machine/hoop/cloth settings, viewport zoom/pan, and undo history.
    fn apply_retrace_in_place(
        &mut self,
        r: &Traced,
        opts: TraceOptions,
        use_threads: Option<bool>,
    ) {
        match zigzag::document::Document::from_svg(&r.svg, &self.doc.name, None) {
            Ok(mut new_doc) => {
                // Keep the user's current document settings (machine, hoop, cloth, etc.) and path.
                let remove_overlaps = new_doc.settings.remove_overlaps;
                new_doc.settings = self.doc.settings.clone();
                // Layered modes rely on the fill beneath other objects.
                new_doc.settings.remove_overlaps = remove_overlaps;
                new_doc.path = self.doc.path.clone();
                // Push previous state onto Undo so Cmd+Z can revert the mode switch.
                self.undo.push(self.doc.clone());
                if self.undo.len() > crate::app::UNDO_STEPS {
                    self.undo.remove(0);
                }
                self.redo.clear();
                self.path_edit.drag = None;
                self.doc = new_doc;
                self.stable = self.doc.clone();
                self.selected = None;
                self.layout.multi.clear();
                self.layout.expanded.clear();
                self.layout.open_runs.clear();
                self.open_lone_groups();
                self.drag = None;
                self.player = None;
                self.playing = false;
                self.dirty = true;
                self.modified = true;
                if let Some(src) = self.trace_source.as_mut() {
                    src.opts = opts;
                    if let Some(ut) = use_threads {
                        src.use_threads = ut;
                    }
                }
            }
            Err(e) => self.status = format!("Couldn't apply the trace: {e:#}"),
        }
    }

    pub(crate) fn choose_trace_source(&mut self, mode: TraceMode) {
        let request = crate::file_dialog::Request::open()
            .filter("图片", &zigzag::trace::IMAGE_FORMATS)
            .directory(self.doc_dir());
        self.file_dialog(request, crate::file_dialog::Then::TraceSource(mode));
    }

    /// Docked resizable side-by-side reference image panel next to the main stitch canvas
    /// so the user can inspect the original / AI-cleaned blueprint at full height alongside
    /// the 3D stitch preview without covering the canvas.
    pub(crate) fn ref_preview_panel(&mut self, ui: &mut egui::Ui) {
        if !self.ref_preview.open {
            return;
        }
        let Some(src) = self.trace_source.clone() else {
            self.ref_preview.open = false;
            return;
        };
        let ctx = ui.ctx().clone();
        let key = (
            Arc::as_ptr(&src.raw_image) as usize,
            Arc::as_ptr(&src.image) as usize,
        );
        if self.ref_preview.cached_key != key {
            self.ref_preview.cached_key = key;
            self.ref_preview.raw_tex = None;
            self.ref_preview.cleaned_tex = None;
            self.ref_preview.show_cleaned = src.ai_cleaned;
        }
        if self.ref_preview.raw_tex.is_none() {
            self.ref_preview.raw_tex = Some(ctx.load_texture(
                "main-ref-raw",
                thumbnail(&src.raw_image, Vec2::new(760.0, 760.0)),
                egui::TextureOptions::LINEAR,
            ));
        }
        if src.ai_cleaned && self.ref_preview.cleaned_tex.is_none() {
            self.ref_preview.cleaned_tex = Some(ctx.load_texture(
                "main-ref-cleaned",
                thumbnail(&src.image, Vec2::new(760.0, 760.0)),
                egui::TextureOptions::LINEAR,
            ));
        }

        let cloth = self.doc.settings.cloth;
        let pal = theme::pal_ui(ui);
        let avail_w = ui.available_width();
        let default_w = (avail_w * 0.42).clamp(320.0, 560.0);
        let max_w = (avail_w * 0.70).max(360.0);
        let mut close_clicked = false;

        egui::Panel::left("ref-preview-panel")
            .resizable(true)
            .default_size(default_w)
            .size_range(220.0..=max_w)
            .frame(
                egui::Frame::new()
                    .fill(pal.dock)
                    .inner_margin(egui::Margin::same(8)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("参考图对比").font(theme::semibold(12.0)));
                    ui.add_space(space::XS);
                    if src.ai_cleaned {
                        theme::segmented(
                            ui,
                            "main-ref-tab",
                            &mut self.ref_preview.show_cleaned,
                            &[(true, "提纯稿"), (false, "原图")],
                        );
                        ui.add_space(space::XS);
                        ui.checkbox(&mut self.ref_preview.side_by_side, "并排");
                    } else {
                        theme::caption(ui, "原图 / 提纯底稿");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("关闭参考图面板")
                            .clicked()
                        {
                            close_clicked = true;
                        }
                    });
                });
                ui.add_space(space::S);
                let avail = ui.available_size().max(Vec2::new(160.0, 180.0));
                let draw_img = |ui: &mut egui::Ui, rect: egui::Rect, tex: Option<&egui::TextureHandle>, badge: Option<&str>| {
                    ui.painter().rect_filled(rect, 6.0, Color32::from_rgb(cloth[0], cloth[1], cloth[2]));
                    if let Some(tex) = tex {
                        let sz = tex.size_vec2();
                        let s = (rect.width() / sz.x).min(rect.height() / sz.y);
                        let dst = egui::Rect::from_center_size(rect.center(), sz * s);
                        ui.painter().image(
                            tex.id(),
                            dst,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    if let Some(lbl) = badge {
                        let g = ui.painter().layout_no_wrap(lbl.to_string(), theme::semibold(11.0), Color32::WHITE);
                        let pad = Vec2::new(6.0, 2.0);
                        let bg = egui::Rect::from_min_size(rect.min + Vec2::new(6.0, 6.0), g.size() + pad * 2.0);
                        ui.painter().rect_filled(bg, 4.0, Color32::from_black_alpha(150));
                        ui.painter().galley(bg.min + pad, g, Color32::WHITE);
                    }
                };
                if src.ai_cleaned && self.ref_preview.side_by_side {
                    let gap = 6.0;
                    let half = ((avail.x - gap) * 0.5).max(80.0);
                    let (r, _) = ui.allocate_exact_size(avail, egui::Sense::hover());
                    let lr = egui::Rect::from_min_size(r.min, Vec2::new(half, avail.y));
                    let rr = egui::Rect::from_min_size(egui::pos2(r.min.x + half + gap, r.min.y), Vec2::new(half, avail.y));
                    draw_img(ui, lr, self.ref_preview.raw_tex.as_ref(), Some("原图"));
                    draw_img(ui, rr, self.ref_preview.cleaned_tex.as_ref(), Some("提纯稿"));
                } else {
                    let (r, _) = ui.allocate_exact_size(avail, egui::Sense::hover());
                    let (tex, badge) = if src.ai_cleaned && self.ref_preview.show_cleaned {
                        (self.ref_preview.cleaned_tex.as_ref(), Some("提纯稿"))
                    } else {
                        (self.ref_preview.raw_tex.as_ref(), Some("原图"))
                    };
                    draw_img(ui, r, tex, badge);
                }
            });
        if close_clicked {
            self.ref_preview.open = false;
        }
    }

    /// The Trace Image window.
    pub fn trace_window(&mut self, ctx: &egui::Context) {
        self.retrace_work(ctx);
        if self.trace.is_none() {
            return;
        }
        self.trace_work(ctx);
        let palette_name = self.palettes.name(self.palettes.source);
        let cloth = self.doc.settings.cloth;
        let advanced = self.prefs.advanced;
        let (hw, hh) = self.hoop_dims();
        let Some(t) = self.trace.as_mut() else {
            return;
        };
        if t.raw_tex.is_none() {
            t.raw_tex = Some(ctx.load_texture(
                "trace-raw",
                thumbnail(&t.raw_image, PREVIEW),
                egui::TextureOptions::LINEAR,
            ));
        }
        if t.ai_cleaned && t.cleaned_tex.is_none() {
            t.cleaned_tex = Some(ctx.load_texture(
                "trace-cleaned",
                thumbnail(&t.image, PREVIEW),
                egui::TextureOptions::LINEAR,
            ));
        }
        let mut open = true;
        let (mut ok, mut cancel, mut open_lib_after) = (false, false, false);
        let mut prompt_focused = false;
        let busy = t.running.is_some();
        let ai_busy = t.ai_running.is_some();
        let screen = ctx.content_rect();
        let safe_area = egui::Rect::from_min_max(
            egui::pos2(screen.min.x, (screen.min.y + 38.0).min(screen.max.y - 200.0)),
            screen.max,
        );
        egui::Window::new(crate::locale::tr("图片矢量化与刺绣").into_owned())
            .title_frame(crate::theme::title_frame(ctx))
            .open(&mut open)
            .resizable(true)
            .collapsible(false)
            .constrain_to(safe_area)
            .default_size(Vec2::new(980.0, 660.0))
            .min_size(Vec2::new(780.0, 540.0))
            .show(ctx, |ui| {
                let win_avail = ui.available_size();
                let opts_w = 290.0;
                let preview_w = (win_avail.x - opts_w - space::M - 8.0).max(420.0);
                // Reserve plenty of vertical room for the top tabs, AI panel, stats, swatches,
                // and bottom Confirm/Cancel footer so the footer is ALWAYS visible!
                let preview_h = (win_avail.y - 265.0).clamp(220.0, 560.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = space::M;
                    // Preview + AI flat-blueprint workflow.
                    ui.vertical(|ui| {
                        ui.set_width(preview_w);
                        ui.horizontal(|ui| {
                            if t.compare_side_by_side && t.ai_cleaned {
                                if t.ai_versions.len() >= 2 {
                                    theme::segmented(
                                        ui,
                                        "trace-cmp-3",
                                        &mut t.compare_pair,
                                        &[
                                            (ComparePair::OrigVsCleaned, "原图 ↔ 提纯稿"),
                                            (ComparePair::CleanedVsVector, "提纯稿 ↔ 矢量结果"),
                                            (ComparePair::VersionVsVersion, "版本对比"),
                                        ],
                                    );
                                    if t.compare_pair == ComparePair::VersionVsVersion {
                                        let cmp_lbl = t
                                            .ai_versions
                                            .get(t.ai_compare_idx)
                                            .map(|v| v.label.as_str())
                                            .unwrap_or("v1");
                                        egui::ComboBox::from_id_salt("trace-cmp-left-ver")
                                            .width(126.0)
                                            .selected_text(format!("左: {cmp_lbl}"))
                                            .show_ui(ui, |ui| {
                                                for (i, ver) in t.ai_versions.iter().enumerate() {
                                                    ui.selectable_value(
                                                        &mut t.ai_compare_idx,
                                                        i,
                                                        &ver.label,
                                                    );
                                                }
                                            });
                                    }
                                } else {
                                    if t.compare_pair == ComparePair::VersionVsVersion {
                                        t.compare_pair = ComparePair::OrigVsCleaned;
                                    }
                                    theme::segmented(
                                        ui,
                                        "trace-cmp-2",
                                        &mut t.compare_pair,
                                        &[
                                            (ComparePair::OrigVsCleaned, "原图 ↔ 提纯稿"),
                                            (ComparePair::CleanedVsVector, "提纯稿 ↔ 矢量结果"),
                                        ],
                                    );
                                }
                            } else if t.ai_cleaned {
                                theme::segmented(
                                    ui,
                                    "trace-view-3",
                                    &mut t.preview_tab,
                                    &[
                                        (PreviewTab::Vector, "矢量结果"),
                                        (PreviewTab::Cleaned, "提纯稿"),
                                        (PreviewTab::Original, "原图"),
                                    ],
                                );
                            } else {
                                if t.preview_tab == PreviewTab::Cleaned {
                                    t.preview_tab = PreviewTab::Vector;
                                }
                                let src_tab_lbl = if t.ai_confirmed { "提纯底稿" } else { "原图" };
                                theme::segmented(
                                    ui,
                                    "trace-view-2",
                                    &mut t.preview_tab,
                                    &[
                                        (PreviewTab::Vector, "矢量结果"),
                                        (PreviewTab::Original, src_tab_lbl),
                                    ],
                                );
                            }
                            ui.add_space(space::S);
                            ui.checkbox(&mut t.compare_side_by_side, "并排对比")
                                .on_hover_text("左右并排对比原图、提纯稿、矢量结果或不同提纯版本");
                        });
                        ui.add_space(space::S);

                        // Lazily upload texture for the selected comparison version when needed.
                        if t.compare_side_by_side
                            && t.compare_pair == ComparePair::VersionVsVersion
                            && let Some(ver) = t.ai_versions.get_mut(t.ai_compare_idx)
                            && ver.tex.is_none()
                        {
                            ver.tex = Some(ctx.load_texture(
                                format!("trace-ai-ver-{}", t.ai_compare_idx),
                                thumbnail(&ver.image, PREVIEW),
                                egui::TextureOptions::LINEAR,
                            ));
                        }

                        let p = theme::pal_ui(ui);
                        let draw_pane = |ui: &mut egui::Ui,
                                         rect: egui::Rect,
                                         tex: Option<&egui::TextureHandle>,
                                         badge: Option<&str>,
                                         show_spinner: bool| {
                            ui.painter().rect_filled(
                                rect,
                                6.0,
                                Color32::from_rgb(cloth[0], cloth[1], cloth[2]),
                            );
                            if let Some(tex) = tex {
                                let size = tex.size_vec2();
                                let s = (rect.width() / size.x).min(rect.height() / size.y);
                                let img = egui::Rect::from_center_size(rect.center(), size * s);
                                ui.painter().image(
                                    tex.id(),
                                    img,
                                    egui::Rect::from_min_max(
                                        egui::pos2(0.0, 0.0),
                                        egui::pos2(1.0, 1.0),
                                    ),
                                    Color32::WHITE,
                                );
                            }
                            if let Some(lbl) = badge {
                                let galley = ui.painter().layout_no_wrap(
                                    lbl.to_string(),
                                    theme::semibold(11.0),
                                    Color32::WHITE,
                                );
                                let pad = Vec2::new(6.0, 2.0);
                                let bg = egui::Rect::from_min_size(
                                    rect.min + Vec2::new(6.0, 6.0),
                                    galley.size() + pad * 2.0,
                                );
                                ui.painter().rect_filled(
                                    bg,
                                    4.0,
                                    Color32::from_black_alpha(150),
                                );
                                ui.painter().galley(bg.min + pad, galley, Color32::WHITE);
                            }
                            if show_spinner {
                                // Draw spinner purely via painter (never mutating `ui` cursor/layout!).
                                ui.ctx().request_repaint();
                                let center = rect.center();
                                let radius = 12.0_f32;
                                ui.painter().circle_filled(
                                    center,
                                    radius + 6.0,
                                    Color32::from_black_alpha(110),
                                );
                                let time = ui.input(|i| i.time) as f32;
                                let start_ang = time * 4.5;
                                let sweep = std::f32::consts::TAU * 0.72;
                                let segs = 20usize;
                                let pts: Vec<egui::Pos2> = (0..=segs)
                                    .map(|k| {
                                        let a = start_ang + sweep * (k as f32 / segs as f32);
                                        egui::pos2(
                                            center.x + radius * a.cos(),
                                            center.y + radius * a.sin(),
                                        )
                                    })
                                    .collect();
                                ui.painter().add(egui::Shape::line(
                                    pts,
                                    egui::Stroke::new(2.5, Color32::WHITE),
                                ));
                            }
                        };

                        if t.compare_side_by_side {
                            let gap = 8.0;
                            let half_w = (preview_w - gap) * 0.5;
                            let (full_r, _) =
                                ui.allocate_exact_size(Vec2::new(preview_w, preview_h), egui::Sense::hover());
                            let left_r = egui::Rect::from_min_size(full_r.min, Vec2::new(half_w, preview_h));
                            let right_r = egui::Rect::from_min_size(
                                egui::pos2(full_r.min.x + half_w + gap, full_r.min.y),
                                Vec2::new(half_w, preview_h),
                            );
                            if t.ai_cleaned {
                                let cur_ver_lbl = t
                                    .ai_versions
                                    .get(t.ai_active_idx)
                                    .map(|v| v.label.as_str())
                                    .unwrap_or("提纯稿");
                                match t.compare_pair {
                                    ComparePair::CleanedVsVector => {
                                        draw_pane(ui, left_r, t.cleaned_tex.as_ref(), Some(cur_ver_lbl), ai_busy);
                                        draw_pane(ui, right_r, t.preview.as_ref(), Some("矢量结果"), busy);
                                    }
                                    ComparePair::OrigVsCleaned => {
                                        draw_pane(ui, left_r, t.raw_tex.as_ref(), Some("原图"), false);
                                        draw_pane(ui, right_r, t.cleaned_tex.as_ref(), Some(cur_ver_lbl), ai_busy);
                                    }
                                    ComparePair::VersionVsVersion => {
                                        let left_ver = t.ai_versions.get(t.ai_compare_idx);
                                        let left_tex = left_ver.and_then(|v| v.tex.as_ref());
                                        let left_lbl = left_ver.map(|v| v.label.as_str()).unwrap_or("上一版");
                                        draw_pane(ui, left_r, left_tex, Some(left_lbl), false);
                                        draw_pane(ui, right_r, t.cleaned_tex.as_ref(), Some(cur_ver_lbl), ai_busy);
                                    }
                                }
                            } else {
                                let src_badge = if t.ai_confirmed { "提纯底稿" } else { "原图" };
                                draw_pane(ui, left_r, t.raw_tex.as_ref(), Some(src_badge), false);
                                draw_pane(ui, right_r, t.preview.as_ref(), Some("矢量结果"), busy);
                            }
                        } else {
                            let (r, _) = ui.allocate_exact_size(
                                Vec2::new(preview_w, preview_h),
                                egui::Sense::hover(),
                            );
                            let (tex, show_spin) = match t.preview_tab {
                                PreviewTab::Vector => (t.preview.as_ref(), busy),
                                PreviewTab::Cleaned => (t.cleaned_tex.as_ref(), ai_busy),
                                PreviewTab::Original => (t.raw_tex.as_ref(), false),
                            };
                            draw_pane(ui, r, tex, None, show_spin);
                        }

                        ui.add_space(space::S);
                        // AI flat-blueprint control strip (first-time clean + multi-turn refinement + library confirmation).
                        let mut trigger_ai: Option<bool> = None; // Some(true)=refine with prev, Some(false)=fresh from raw
                        let mut want_open_lib = false;
                        egui::Frame::group(ui.style())
                            .fill(p.dock)
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_width(preview_w - 18.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("AI 图像提纯")
                                            .font(theme::semibold(11.5)),
                                    )
                                    .on_hover_text("本地代理：gpt-6.1-sol + gpt-image-2");
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .small_button("打开提纯库…")
                                            .on_hover_text("从 ~/Documents/ZigZag/提纯库/ 选择已保存的提纯底稿 (PNG)，免重跑 AI 直接选模式")
                                            .clicked()
                                        {
                                            want_open_lib = true;
                                        }
                                        if ui
                                            .small_button("Prompt…")
                                            .on_hover_text("打开 ai_clean_prompts.json 热编辑提纯 Prompt（保存即生效，无需重编译）")
                                            .clicked()
                                            && let Some(p) = AiPromptTemplates::ensure_file()
                                        {
                                            reveal_in_finder(&p);
                                        }
                                        if !t.ai_confirmed {
                                            egui::ComboBox::from_id_salt("ai-clean-quality")
                                                .selected_text(t.ai_quality.label())
                                                .width(102.0)
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        &mut t.ai_quality,
                                                        AiQuality::Medium,
                                                        AiQuality::Medium.label(),
                                                    );
                                                    ui.selectable_value(
                                                        &mut t.ai_quality,
                                                        AiQuality::High,
                                                        AiQuality::High.label(),
                                                    );
                                                });
                                            egui::ComboBox::from_id_salt("ai-clean-style")
                                                .selected_text(t.ai_style.label())
                                                .width(118.0)
                                                .show_ui(ui, |ui| {
                                                    for style in [
                                                        AiCleanStyle::Auto,
                                                        AiCleanStyle::Realistic,
                                                        AiCleanStyle::Flat,
                                                    ] {
                                                        ui.selectable_value(
                                                            &mut t.ai_style,
                                                            style,
                                                            style.label(),
                                                        )
                                                        .on_hover_text(style.description());
                                                    }
                                                })
                                                .response
                                                .on_hover_text(t.ai_style.description());
                                        }
                                    });
                                });

                                if t.ai_confirmed {
                                    ui.add_space(space::XS);
                                    ui.horizontal(|ui| {
                                        let badge = if t.ai_reused {
                                            "已自动复用上次确认的提纯底稿（免重复消耗 AI 额度）"
                                        } else if !t.ai_cleaned {
                                            "已从提纯库加载底稿（免重跑 AI），请直接选择刺绣模式"
                                        } else {
                                            "已确认并保存到提纯库（PNG 底稿 + AI 建议），下次可直接复用"
                                        };
                                        ui.label(
                                            egui::RichText::new(badge)
                                                .size(11.5)
                                                .color(Color32::from_rgb(36, 130, 68)),
                                        );
                                    });
                                    ui.add_space(space::XS);
                                    ui.horizontal(|ui| {
                                        if let Some(saved) = &t.ai_saved_path
                                            && ui.small_button("在 Finder 中打开").clicked()
                                        {
                                            reveal_in_finder(saved.parent().unwrap_or(saved));
                                        }
                                        if ui.small_button("继续修改 / 重新提纯").clicked() {
                                            t.ai_confirmed = false;
                                        }
                                        if t.ai_cleaned
                                            && ui.small_button("还原原图").clicked()
                                        {
                                            t.image = t.raw_image.clone();
                                            t.ai_cleaned = false;
                                            t.ai_confirmed = false;
                                            t.ai_reused = false;
                                            t.ai_cleaned_png = None;
                                            t.ai_versions.clear();
                                            t.ai_active_idx = 0;
                                            t.ai_compare_idx = 0;
                                            t.ai_error = None;
                                            t.cleaned_tex = None;
                                            t.preview_tab = PreviewTab::Vector;
                                            t.traced = None;
                                            t.running = None;
                                        }
                                    });
                                } else {
                                    ui.add_space(space::XS);
                                    ui.horizontal(|ui| {
                                        let hint = if t.ai_cleaned {
                                            "输入优化意见（将携带原图+当前提纯稿一起优化），例如：保留更多写实过渡、不要粗描边…"
                                        } else {
                                            "可选：补充提纯要求（留空则按所选风格自动提纯，默认跟随原图风格）"
                                        };
                                        let te = ui.add_enabled(
                                            !ai_busy,
                                            egui::TextEdit::singleline(&mut t.ai_prompt)
                                                .hint_text(hint)
                                                .desired_width(preview_w - 130.0),
                                        );
                                        prompt_focused = te.has_focus();
                                        let submit_enter =
                                            te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                                        let btn_lbl = if t.ai_cleaned { "按意见优化" } else { "开始提纯" };
                                        if ai_busy {
                                            ui.spinner();
                                            theme::caption(ui, "生成中…");
                                        } else if ui.button(btn_lbl).clicked() || submit_enter {
                                            trigger_ai = Some(t.ai_cleaned);
                                        }
                                    });
                                    if t.ai_cleaned && !ai_busy {
                                        ui.add_space(space::XS);
                                        ui.horizontal(|ui| {
                                            let confirm_btn = ui.add(
                                                egui::Button::new(
                                                    egui::RichText::new("确认并保存到提纯库")
                                                        .size(11.5)
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(p.accent),
                                            );
                                            if confirm_btn.clicked()
                                                && let Some(png_bytes) = t.ai_cleaned_png.as_deref()
                                            {
                                                match save_to_cleaned_library(
                                                    &t.name,
                                                    &t.raw_hash,
                                                    png_bytes,
                                                    t.ai_advice.as_ref(),
                                                ) {
                                                    Ok(saved) => {
                                                        t.ai_confirmed = true;
                                                        t.ai_reused = false;
                                                        t.ai_saved_path = Some(saved);
                                                        t.ai_error = None;
                                                    }
                                                    Err(e) => {
                                                        t.ai_error = Some(e);
                                                    }
                                                }
                                            }
                                            if ui
                                                .small_button("从原图重生成")
                                                .on_hover_text("忽略当前提纯稿，直接基于原图重新生成一版")
                                                .clicked()
                                            {
                                                trigger_ai = Some(false);
                                            }
                                            if t.ai_versions.len() >= 2 {
                                                let cur_lbl = t
                                                    .ai_versions
                                                    .get(t.ai_active_idx)
                                                    .map(|v| v.label.clone())
                                                    .unwrap_or_else(|| "v1".to_string());
                                                let mut picked = t.ai_active_idx;
                                                egui::ComboBox::from_id_salt("ai-version-select")
                                                    .width(132.0)
                                                    .selected_text(cur_lbl)
                                                    .show_ui(ui, |ui| {
                                                        for (i, ver) in t.ai_versions.iter().enumerate() {
                                                            ui.selectable_value(&mut picked, i, &ver.label);
                                                        }
                                                    })
                                                    .response
                                                    .on_hover_text("在不同提纯版本间无损切换；上方勾选「并排对比 → 版本对比」可左右对比任意两版");
                                                if picked != t.ai_active_idx
                                                    && let Some(ver) = t.ai_versions.get(picked)
                                                {
                                                    t.ai_compare_idx = t.ai_active_idx;
                                                    t.ai_active_idx = picked;
                                                    t.image = ver.image.clone();
                                                    t.ai_cleaned_png = Some(ver.png_bytes.clone());
                                                    t.ai_advice = ver.advice.clone();
                                                    t.cleaned_tex = None;
                                                    t.traced = None;
                                                    t.running = None;
                                                }
                                            }
                                            if ui
                                                .small_button("还原原图")
                                                .on_hover_text("放弃提纯稿，恢复使用原始图片")
                                                .clicked()
                                            {
                                                t.image = t.raw_image.clone();
                                                t.ai_cleaned = false;
                                                t.ai_cleaned_png = None;
                                                t.ai_versions.clear();
                                                t.ai_active_idx = 0;
                                                t.ai_compare_idx = 0;
                                                t.ai_error = None;
                                                t.cleaned_tex = None;
                                                t.preview_tab = PreviewTab::Vector;
                                                t.traced = None;
                                                t.running = None;
                                            }
                                        });
                                    }
                                }
                                if let Some(err) = &t.ai_error {
                                    ui.add_space(space::XS);
                                    ui.label(
                                        egui::RichText::new(err)
                                            .size(11.0)
                                            .color(Color32::from_rgb(200, 60, 60)),
                                    );
                                }
                            });

                        if want_open_lib {
                            open_lib_after = true;
                            cancel = true;
                        }

                        if let Some(use_prev) = trigger_ai {
                            let path = t.path.clone();
                            let (iw, ih) = t.raw_image.size();
                            let quality = t.ai_quality;
                            let style = t.ai_style;
                            let user_prompt = t.ai_prompt.clone();
                            let note_trim = user_prompt.trim();
                            t.ai_pending_tag = if !t.ai_cleaned {
                                "首次提纯".to_string()
                            } else if !use_prev {
                                "原图重生成".to_string()
                            } else if !note_trim.is_empty() {
                                let short: String = note_trim.chars().take(8).collect();
                                format!("优化:{short}")
                            } else {
                                "再次优化".to_string()
                            };
                            let prev_png = if use_prev {
                                t.ai_cleaned_png.clone()
                            } else {
                                None
                            };
                            let existing_advice = if use_prev {
                                t.ai_advice.clone()
                            } else {
                                None
                            };
                            let (tx, rx) = channel();
                            let repaint = ctx.clone();
                            std::thread::spawn(move || {
                                let res = ai_clean_image_via_local_proxy(
                                    &path,
                                    iw,
                                    ih,
                                    quality,
                                    style,
                                    &user_prompt,
                                    prev_png.as_deref(),
                                    existing_advice,
                                );
                                let _ = tx.send(res);
                                repaint.request_repaint();
                            });
                            t.ai_running = Some(rx);
                            t.ai_error = None;
                        }
                        ui.add_space(space::S);
                        let line = match &t.result {
                            Some(Ok(r)) => format!(
                                "{} {} · {} shapes{} · {}",
                                r.colors.len(),
                                if r.colors.len() == 1 { "种颜色" } else { "种颜色" },
                                r.shapes,
                                if r.lines > 0 { format!(" · {} 条线稿", r.lines) } else { String::new() },
                                r.method
                            ),
                            Some(Err(e)) => e.clone(),
                            None => "正在识别…".into(),
                        };
                        theme::caption(ui, line);
                        // The thread colors (a row kept even while tracing, so nothing moves).
                        ui.horizontal(|ui| {
                            ui.set_min_height(theme::LIST_SWATCH);
                            ui.spacing_mut().item_spacing.x = space::XS;
                            if let Some(Ok(r)) = &t.result {
                                for c in &r.colors {
                                    let (sw, _) = ui.allocate_exact_size(Vec2::splat(theme::LIST_SWATCH), egui::Sense::hover());
                                    ui.painter().rect_filled(sw, 3.0, Color32::from_rgb(c[0], c[1], c[2]));
                                    ui.painter().rect_stroke(sw, 3.0, egui::Stroke::new(1.0, p.separator), egui::StrokeKind::Inside);
                                }
                            }
                        });
                    });
                    // Options (scrollable so the bottom Confirm/Cancel bar is always visible).
                    ui.vertical(|ui| {
                        ui.set_width(288.0);
                        egui::ScrollArea::vertical()
                            .id_salt("trace-options-scroll")
                            .max_height((win_avail.y - 44.0).max(320.0))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                        let o = &mut t.opts;
                        let advice_snapshot = t.ai_advice.clone();
                        if !advanced {
                            if let Some(adv) = &advice_snapshot {
                                let p = theme::pal_ui(ui);
                                egui::Frame::NONE
                                    .fill(p.accent.gamma_multiply(0.10))
                                    .stroke(egui::Stroke::new(1.0, p.accent.gamma_multiply(0.45)))
                                    .corner_radius(6.0)
                                    .inner_margin(egui::Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "AI 工艺诊断 · {}",
                                                adv.image_type_label()
                                            ))
                                            .strong()
                                            .size(11.5)
                                            .color(p.accent),
                                        );
                                        if !adv.style_reason_zh.is_empty() {
                                            theme::caption(ui, &adv.style_reason_zh);
                                        }
                                        let rec_line = if adv.mode_reason_zh.is_empty() {
                                            format!("推荐模式：{}", trace_mode_label(adv.recommended_mode))
                                        } else {
                                            format!(
                                                "推荐「{}」：{}",
                                                trace_mode_label(adv.recommended_mode),
                                                adv.mode_reason_zh
                                            )
                                        };
                                        theme::caption(ui, rec_line);
                                    });
                                ui.add_space(space::S);
                            }
                            ui.label(
                                egui::RichText::new(crate::locale::tr("1. 选择刺绣效果").into_owned()).font(theme::semibold(12.5)),
                            );
                            ui.add_space(space::XS);
                            let styles = [
                                (
                                    TraceMode::Layered,
                                    "自然叠绣（距离场通用）",
                                    "按局部宽度自动分流：宽面羽化榻榻米 + 窄带平包针 + 细脉走针",
                                ),
                                (
                                    TraceMode::Streamline,
                                    "流线针绘（方向场）",
                                    "沿图像纹理流场生成连续弯曲流线，呈现手工针绘质感",
                                ),
                                (
                                    TraceMode::Contour,
                                    "榻榻米 + 平包针包边",
                                    "对称针角和立体平包针包边，适合色块分明的徽章与扁平图案",
                                ),
                                (
                                    TraceMode::Directional,
                                    "定向榻榻米",
                                    "自动识别榻榻米方向，并保留中心纹理细节，效果平整",
                                ),
                                (
                                    TraceMode::Preview,
                                    "简洁图案",
                                    "为扁平图标和标志生成清晰的色块与线条",
                                ),
                                (
                                    TraceMode::Regions,
                                    "色块区域",
                                    "把相连色块保留成可编辑填充对象",
                                ),
                            ];
                            let p = theme::pal_ui(ui);
                            for (mode, base_title, desc) in styles {
                                let selected = o.mode == mode;
                                let is_ai_rec = advice_snapshot
                                    .as_ref()
                                    .is_some_and(|a| a.recommended_mode == mode);
                                let title = if is_ai_rec {
                                    format!("{base_title} [AI 推荐]")
                                } else {
                                    base_title.to_string()
                                };
                                let fill = if selected {
                                    p.accent.gamma_multiply(0.16)
                                } else {
                                    p.dock
                                };
                                let stroke = if selected {
                                    egui::Stroke::new(1.5, p.accent)
                                } else if is_ai_rec {
                                    egui::Stroke::new(1.0, p.accent.gamma_multiply(0.55))
                                } else {
                                    egui::Stroke::new(1.0, p.separator)
                                };
                                let resp = egui::Frame::NONE
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(6.0)
                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            egui::RichText::new(title)
                                                .strong()
                                                .size(12.5)
                                                .color(if selected { p.accent } else { p.text }),
                                        );
                                        theme::caption(ui, desc);
                                    })
                                    .response
                                    .interact(egui::Sense::click());
                                if resp.clicked() {
                                    o.mode = mode;
                                    if !t.user_customized_params
                                        && let Some(adv) = &advice_snapshot
                                    {
                                        adv.apply_to_opts(o, mode);
                                    }
                                }
                                ui.add_space(space::XS);
                            }
                            ui.add_space(space::S);
                            ui.label(
                                egui::RichText::new(crate::locale::tr("2. 设置颜色与尺寸").into_owned()).font(theme::semibold(12.5)),
                            );
                            ui.add_space(space::XS);
                            let prev_colors = o.colors;
                            let prev_cleanup = o.cleanup;
                            theme::form(ui, "trace-simple-form", |f| {
                                f.row("颜色数量", |ui, l| {
                                    let label = |n: u32| {
                                        if n == 0 {
                                            "自动".to_string()
                                        } else {
                                            n.to_string()
                                        }
                                    };
                                    egui::ComboBox::from_id_salt("trace-colors")
                                        .width(80.0)
                                        .selected_text(label(o.colors))
                                        .show_ui(ui, |ui| {
                                            for n in [0, 2, 3, 4, 5, 6, 7, 8, 10] {
                                                ui.selectable_value(&mut o.colors, n, label(n));
                                            }
                                        })
                                        .response
                                        .labelled_by(l);
                                });
                                f.row("碎块清理", |ui, l| {
                                    egui::ComboBox::from_id_salt("trace-cleanup")
                                        .width(96.0)
                                        .selected_text(cleanup_level_label(o.cleanup))
                                        .show_ui(ui, |ui| {
                                            for lvl in [
                                                CleanupLevel::PreserveFine,
                                                CleanupLevel::Balanced,
                                                CleanupLevel::SimplifySpeckles,
                                            ] {
                                                ui.selectable_value(
                                                    &mut o.cleanup,
                                                    lvl,
                                                    cleanup_level_label(lvl),
                                                )
                                                .on_hover_text(cleanup_level_desc(lvl));
                                            }
                                        })
                                        .response
                                        .labelled_by(l)
                                        .on_hover_text(cleanup_level_desc(o.cleanup));
                                });
                                f.row("图案宽度", |ui, l| {
                                    ui.add(crate::units::drag_mm(&mut o.width_mm, 5.0..=400.0, 0.5))
                                        .labelled_by(l);
                                    if ui
                                        .small_button("适配")
                                        .on_hover_text(crate::locale::tr("按当前绣框尺寸的 80% 自动设置图案宽度").into_owned())
                                        .clicked()
                                    {
                                        let fit = (hw * 0.8).min(hh * 0.8 / t.aspect).max(5.0);
                                        o.width_mm = (fit * 2.0).round() / 2.0;
                                    }
                                    theme::caption(
                                        ui,
                                        format!("× {}", crate::units::fmt_mm(o.width_mm * t.aspect)),
                                    );
                                });
                            });
                            if o.colors != prev_colors || o.cleanup != prev_cleanup {
                                t.user_customized_params = true;
                            }
                            if let Some(adv) = &advice_snapshot
                                && let Some(preset) = adv.preset_for(o.mode)
                            {
                                ui.add_space(space::XS);
                                let note = if preset.note_zh.is_empty() {
                                    format!(
                                        "AI 建议：{} 色 · {}",
                                        preset.colors,
                                        cleanup_level_label(preset.cleanup)
                                    )
                                } else {
                                    format!(
                                        "AI 建议：{} 色 · {}（{}）",
                                        preset.colors,
                                        cleanup_level_label(preset.cleanup),
                                        preset.note_zh
                                    )
                                };
                                theme::caption(ui, note);
                                if (o.colors != preset.colors || o.cleanup != preset.cleanup)
                                    && ui.small_button("恢复 AI 建议参数").clicked()
                                {
                                    adv.apply_to_opts(o, o.mode);
                                    t.user_customized_params = false;
                                }
                            }
                            ui.add_space(space::XS);
                            ui.checkbox(
                                &mut t.use_threads,
                                format!("匹配 {palette_name} 绣线色卡"),
                            );
                            ui.add_space(space::XS);
                            if o.mode == TraceMode::Layered {
                                ui.horizontal(|ui| {
                                    if ui
                                        .small_button("叠绣参数…")
                                        .on_hover_text("打开 mat_layered.json 热编辑自然叠绣底层/上层参数（保存后点右侧「热重载」立即生效，无需重编译）")
                                        .clicked()
                                        && let Some(p) = zigzag::digitizing::MatLayeredConfig::ensure_file()
                                    {
                                        reveal_in_finder(&p);
                                    }
                                    if ui
                                        .small_button("热重载")
                                        .on_hover_text("立即重新读取 mat_layered.json 并重新生成针迹预览")
                                        .clicked()
                                    {
                                        t.traced = None;
                                        t.running = None;
                                    }
                                });
                                ui.add_space(space::XS);
                            }
                            egui::CollapsingHeader::new(crate::locale::tr("更多选项").into_owned())
                                .id_salt("trace-more-options")
                                .default_open(false)
                                .show(ui, |ui| {
                                    theme::form(ui, "trace-more-form", |f| {
                                        f.row("细节程度", |ui, l| {
                                            ui.add(
                                                egui::Slider::new(&mut o.detail, 0.0..=100.0)
                                                    .show_value(false),
                                            )
                                            .labelled_by(l);
                                        });
                                        f.row("忽略小碎点", |ui, l| {
                                            ui.add(crate::units::drag_mm(
                                                &mut o.speckle_mm,
                                                0.0..=10.0,
                                                0.05,
                                            ))
                                            .labelled_by(l);
                                        });
                                    });
                                    ui.add_enabled_ui(o.mode == TraceMode::Preview, |ui| {
                                        ui.checkbox(
                                            &mut o.remove_background,
                                            crate::locale::tr("移除白色背景").into_owned(),
                                        );
                                        ui.checkbox(&mut o.lines, crate::locale::tr("将细线作为单针线迹绣出").into_owned());
                                    });
                                });
                        } else {
                            theme::form(ui, "trace-form", |f| {
                                f.row("转换模式", |ui, l| {
                                    egui::ComboBox::from_id_salt("trace-mode")
                                        .selected_text(match o.mode { TraceMode::Preview => "快速矢量化", TraceMode::Regions => "可编辑色块", TraceMode::Directional => "定向榻榻米", TraceMode::Contour => "榻榻米与平包针包边", TraceMode::Layered => "自然叠绣", TraceMode::Streamline => "流线针绘" })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut o.mode, TraceMode::Layered, crate::locale::tr("自然叠绣").into_owned());
                                            ui.selectable_value(&mut o.mode, TraceMode::Streamline, crate::locale::tr("流线针绘").into_owned());
                                            ui.selectable_value(&mut o.mode, TraceMode::Preview, crate::locale::tr("快速矢量化").into_owned());
                                            ui.selectable_value(&mut o.mode, TraceMode::Regions, crate::locale::tr("可编辑色块").into_owned());
                                            ui.selectable_value(&mut o.mode, TraceMode::Directional, crate::locale::tr("定向榻榻米").into_owned());
                                            ui.selectable_value(&mut o.mode, TraceMode::Contour, crate::locale::tr("榻榻米与平包针包边").into_owned());
                                        }).response.labelled_by(l);
                                });
                                f.row("Colors", |ui, l| {
                                    let label = |n: u32| if n == 0 { "自动".to_string() } else { n.to_string() };
                                    egui::ComboBox::from_id_salt("trace-colors")
                                        .width(80.0)
                                        .selected_text(label(o.colors))
                                        .show_ui(ui, |ui| {
                                            for n in [0, 2, 3, 4, 5, 6, 7, 8, 10] {
                                                ui.selectable_value(&mut o.colors, n, label(n));
                                            }
                                        })
                                        .response
                                        .labelled_by(l);
                                });
                                f.row("碎块清理", |ui, l| {
                                    egui::ComboBox::from_id_salt("trace-cleanup-adv")
                                        .width(96.0)
                                        .selected_text(cleanup_level_label(o.cleanup))
                                        .show_ui(ui, |ui| {
                                            for lvl in [
                                                CleanupLevel::PreserveFine,
                                                CleanupLevel::Balanced,
                                                CleanupLevel::SimplifySpeckles,
                                            ] {
                                                ui.selectable_value(
                                                    &mut o.cleanup,
                                                    lvl,
                                                    cleanup_level_label(lvl),
                                                )
                                                .on_hover_text(cleanup_level_desc(lvl));
                                            }
                                        })
                                        .response
                                        .labelled_by(l);
                                });
                                f.row("Width", |ui, l| {
                                    ui.add(crate::units::drag_mm(&mut o.width_mm, 5.0..=400.0, 0.5))
                                        .labelled_by(l);
                                    theme::caption(ui, format!("× {}", crate::units::fmt_mm(o.width_mm * t.aspect)));
                                });
                                f.row("Detail", |ui, l| {
                                    ui.add(egui::Slider::new(&mut o.detail, 0.0..=100.0).show_value(false)).labelled_by(l);
                                });
                                f.row("Ignore specks", |ui, l| {
                                    ui.add(crate::units::drag_mm(&mut o.speckle_mm, 0.0..=10.0, 0.05)).labelled_by(l);
                                });
                            });
                            ui.add_space(space::S);
                            ui.spacing_mut().item_spacing.y = space::S;
                            ui.add_enabled_ui(o.mode == TraceMode::Preview, |ui| { ui.checkbox(&mut o.remove_background, crate::locale::tr("移除白色背景").into_owned()); });
                            ui.checkbox(&mut t.use_threads, format!("使用 {palette_name} 绣线色卡"));
                            ui.add_enabled_ui(o.mode == TraceMode::Preview, |ui| { ui.checkbox(&mut o.lines, crate::locale::tr("将细线作为单针线迹绣出").into_owned()); });
                            ui.add_enabled_ui(o.mode == TraceMode::Preview, |ui| theme::form(ui, "trace-lines", |f| {
                                if o.lines {
                                    f.row("Up to", |ui, l| {
                                        ui.add(egui::DragValue::new(&mut o.line_width_mm).range(0.3..=5.0).speed(0.05).fixed_decimals(1).suffix(" mm 宽"))
                                            .labelled_by(l);
                                    });
                                }
                            }));
                            ui.add_space(space::S);
                            if o.mode == TraceMode::Layered {
                                ui.horizontal(|ui| {
                                    if ui
                                        .small_button("叠绣参数…")
                                        .on_hover_text("打开 mat_layered.json 热编辑自然叠绣底层/上层参数（保存后点右侧「热重载」立即生效，无需重编译）")
                                        .clicked()
                                        && let Some(p) = zigzag::digitizing::MatLayeredConfig::ensure_file()
                                    {
                                        reveal_in_finder(&p);
                                    }
                                    if ui
                                        .small_button("热重载")
                                        .on_hover_text("立即重新读取 mat_layered.json 并重新生成针迹预览")
                                        .clicked()
                                    {
                                        t.traced = None;
                                        t.running = None;
                                    }
                                });
                                ui.add_space(space::XS);
                            }
                            theme::caption(ui, if o.mode == TraceMode::Contour { "榻榻米沿色块轮廓排列，并沿外形添加平包针包边；识别到中心主脉时也会生成对应线迹。" } else if o.mode == TraceMode::Directional { "自动建议榻榻米方向；图像有明显主脉时，会保留为可编辑的单针线迹。" } else if o.mode == TraceMode::Regions { "将相连的颜色区域保留为可编辑的闭合填充对象。边缘色可指定布料背景，透明区域会保留为镂空。" } else { "此模式适合颜色较少、边缘清晰的扁平图案；照片会被简化为色块。" });
                        }
                        });
                    });
                });
                ui.add_space(space::M);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 24.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let accent = theme::pal_ui(ui).accent;
                        let ready = matches!(t.result, Some(Ok(_))) && !busy && !ai_busy;
                        let label = match t.target {
                            Target::Open => "打开图案",
                            Target::Place => "放置到画布",
                            Target::Replace => "应用到当前画布",
                        };
                        ok = ui
                            .add_enabled(
                                ready,
                                egui::Button::new(egui::RichText::new(label).color(Color32::WHITE)).fill(accent),
                            )
                            .clicked()
                            || (ready && !prompt_focused && ui.input(|i| i.key_pressed(Key::Enter)));
                        cancel = ui.button(crate::locale::tr("取消").into_owned()).clicked();
                    },
                );
            });
        if ok {
            let t = self.trace.take();
            if let Some(TraceUi {
                result: Some(Ok(r)),
                path,
                name,
                target,
                image,
                raw_image,
                ai_cleaned,
                ai_cleaned_png,
                ai_advice,
                opts,
                use_threads,
                ..
            }) = t
            {
                let src = TraceSource {
                    path: path.clone(),
                    name: name.clone(),
                    image,
                    raw_image,
                    ai_cleaned,
                    ai_cleaned_png,
                    ai_advice,
                    opts,
                    use_threads,
                };
                self.finish_trace(&r, src, target);
            }
        } else if cancel || !open {
            self.trace = None;
            if open_lib_after {
                self.open_cleaned_library();
            } else {
                self.status = "已取消图像识别。".into();
            }
        }
    }

    fn finish_trace(&mut self, r: &Traced, src: TraceSource, target: Target) {
        let what = format!(
            "{} ({} colors, {} objects)",
            src.path.display(),
            r.colors.len(),
            r.shapes + r.lines
        );
        match target {
            Target::Open => match zigzag::document::Document::from_svg(&r.svg, &src.name, None) {
                Ok(mut doc) => {
                    if doc.settings.machine.is_none()
                        && let Some(p) = self
                            .machines
                            .current
                            .as_deref()
                            .and_then(|id| self.machines.find(id))
                    {
                        p.apply(&mut doc.settings, true);
                    }
                    self.open_document(doc);
                    self.trace_source = Some(src);
                    if !self.prefs.advanced {
                        self.view_tools.stitch_view = crate::canvas::StitchView::Finished;
                    }
                    self.status = format!("Traced {what}. Save to keep it as SVG.");
                }
                Err(e) => self.status = format!("Couldn't open the trace: {e:#}"),
            },
            Target::Replace => {
                let mode = src.opts.mode;
                let opts = src.opts.clone();
                let use_threads = src.use_threads;
                self.trace_source = Some(src);
                self.apply_retrace_in_place(r, opts, Some(use_threads));
                self.status = format!(
                    "已应用「{}」（{} 色，{} 个对象）",
                    trace_mode_label(mode),
                    r.colors.len(),
                    r.shapes + r.lines
                );
            }
            Target::Place => {
                let mut added = Vec::new();
                match self.structural(|d| {
                    added = d.add_svg(&r.svg, zigzag::document::Placement::default())?;
                    Ok(())
                }) {
                    Ok(()) => {
                        self.set_selection(&added);
                        self.status = format!("Placed traced {what}.");
                    }
                    Err(e) => self.status = format!("Couldn't place the trace: {e:#}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn switching_to_layered_keeps_its_base_and_records_the_mode() {
        let raster = vectorcraft_trace::Raster::from_fn(120, 80, |x, y| {
            if !(10..110).contains(&x) || !(10..70).contains(&y) {
                [0, 0, 0, 0]
            } else if x < 60 {
                [20, 80, 40, 255]
            } else {
                [130, 180, 70, 255]
            }
        });
        let opts = TraceOptions {
            mode: TraceMode::Layered,
            width_mm: 50.0,
            colors: 2,
            ..TraceOptions::default()
        };
        let traced = zigzag::trace::trace_bytes(&raster.encode_png(), &opts).unwrap();
        let mut studio = Studio::with_file(None, None);
        assert!(studio.doc.settings.remove_overlaps);
        studio.doc.settings.min_stitch_mm = 0.3;
        studio.apply_retrace_in_place(&traced, opts, None);
        assert!(!studio.doc.settings.remove_overlaps);
        assert_eq!(studio.doc.settings.min_stitch_mm, 0.3);

        let saved = studio.doc.to_svg().unwrap();
        assert!(saved.contains("data-zigzag-trace-mode=\"layered\""));
        let reopened = zigzag::document::Document::from_svg(&saved, "test", None).unwrap();
        assert_eq!(reopened.trace_mode, Some(TraceMode::Layered));
        assert!(!reopened.settings.remove_overlaps);
        let bases: Vec<_> = reopened
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, shape)| shape.id.starts_with("base_"))
            .collect();
        for x in [-100.0, 0.0, 100.0] {
            use zigzag::{geom, svg::Geometry};
            assert!(
                bases.iter().any(|(_, shape)| {
                    matches!(&shape.geometry, Geometry::Fill { rings, rule }
                        if geom::point_inside(rings, *rule, geom::P::new(x, 0.0)))
                }),
                "base missing at x={x}"
            );
        }
        let plan = reopened.plan();
        assert!(bases.iter().all(|(i, _)| plan.per_shape[*i] > 0));

        let legacy = saved.replace(" data-zigzag-trace-mode=\"layered\"", "");
        let legacy = zigzag::document::Document::from_svg(&legacy, "legacy", None).unwrap();
        assert_eq!(legacy.trace_mode, Some(TraceMode::Layered));

        studio.set_document(reopened);
        assert!(studio.trace_source.is_none());
        let mut toolbar = Harness::builder()
            .with_size(Vec2::new(1500.0, 150.0))
            .with_context_setup(theme::install)
            .build_ui_state(|ui, studio: &mut Studio| studio.titlebar(ui), studio);
        toolbar.run_steps(2);
        assert!(toolbar.query_by_label("模式").is_some());
        assert!(toolbar.query_by_label("选择原图…").is_some());
    }

    fn logo_png(dir: &Path) -> PathBuf {
        let png = vectorcraft_trace::Raster::from_fn(160, 80, |x, y| {
            let (fx, fy) = (x as f64 - 56.0, y as f64 - 40.0);
            if fx * fx + fy * fy < 24.0 * 24.0 {
                [220, 30, 40, 255]
            } else if (110..140).contains(&x) && (16..64).contains(&y) {
                [20, 60, 200, 255]
            } else {
                [255, 255, 255, 255]
            }
        })
        .encode_png();
        let path = dir.join("logo.png");
        std::fs::write(&path, png).unwrap();
        path
    }

    fn wait_for_trace(h: &mut Harness<'_, Studio>) {
        for _ in 0..600 {
            h.run_steps(1);
            let t = h.state().trace.as_ref().unwrap();
            let current = t.traced.as_ref() == Some(&(t.opts.clone(), t.use_threads));
            if current && t.running.is_none() && t.shown == t.asked && t.result.is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the trace never finished");
    }

    #[test]
    fn opening_a_png_traces_it_into_a_design() {
        let dir = std::env::temp_dir().join(format!("tl-trace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = logo_png(&dir);
        let mut h = Harness::builder()
            .with_size(Vec2::new(1400.0, 1000.0))
            .build_ui_state(
                |ui, s: &mut Studio| s.frame(ui),
                Studio::with_file(None, None),
            );
        h.state_mut().open_image(&png, Target::Open);
        wait_for_trace(&mut h);
        let r = h
            .state()
            .trace
            .as_ref()
            .unwrap()
            .result
            .clone()
            .unwrap()
            .unwrap();
        assert_eq!(r.colors.len(), 2);
        // Snap to the Brother threads, then open it.
        h.get_by_label(crate::locale::tr("Use Brother thread colors").as_ref()).click();
        h.run_steps(2);
        wait_for_trace(&mut h);
        let r = h
            .state()
            .trace
            .as_ref()
            .unwrap()
            .result
            .clone()
            .unwrap()
            .unwrap();
        let brother: Vec<[u8; 3]> = crate::threads::chart(crate::threads::Brand::Brother)
            .into_iter()
            .map(|c| c.0)
            .collect();
        assert!(h.state().trace.as_ref().unwrap().use_threads, "checkbox");
        assert!(
            r.colors.iter().all(|c| brother.contains(c)),
            "{:?}",
            r.colors
        );
        h.get_by_label(crate::locale::tr("Open").as_ref()).click();
        h.run_steps(3);
        assert!(h.state().trace.is_none());
        assert_eq!(h.state().doc.shapes.len(), 2);
        assert_eq!(h.state().doc.name, "logo");
        // Placing it again adds two more, selected.
        h.state_mut().open_image(&png, Target::Place);
        wait_for_trace(&mut h);
        h.get_by_label(crate::locale::tr("Place").as_ref()).click();
        h.run_steps(3);
        assert_eq!(h.state().doc.shapes.len(), 4);
        assert_eq!(h.state().sel_indices().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ai_clean_prompt_adapts_to_selected_style() {
        let tpl = AiPromptTemplates::default();
        let auto = build_ai_clean_prompt_with(&tpl, AiCleanStyle::Auto, "", false, None);
        assert!(auto.contains("silk-screen print / gouache color-separation plate"));
        assert!(auto.contains("ZERO smooth gradients"));
        assert!(!auto.contains("2-6 strictly flat solid colors only"));

        let auto_guided = build_ai_clean_prompt_with(
            &tpl,
            AiCleanStyle::Auto,
            "",
            false,
            Some("Keep variegated monstera mottling in 4 natural green tones."),
        );
        assert!(auto_guided.contains("Image-specific embroidery analysis & guidance"));
        assert!(auto_guided.contains("4 natural green tones"));

        let realistic = build_ai_clean_prompt_with(&tpl, AiCleanStyle::Realistic, "", false, None);
        assert!(realistic.contains("DELICATE ORGANIC FEATHERED BOUNDARIES"));
        assert!(realistic.contains("5-8 FLAT MATTE COLORS"));
        assert!(!realistic.contains("2-6 strictly flat solid colors only"));

        let flat = build_ai_clean_prompt_with(&tpl, AiCleanStyle::Flat, "", false, None);
        assert!(flat.contains("2-6 strictly flat solid colors only"));

        let refined = build_ai_clean_prompt_with(
            &tpl,
            AiCleanStyle::Auto,
            "保留写实过渡",
            true,
            None,
        );
        assert!(refined.contains("Image 2 is a previous purified draft"));
        assert!(refined.contains("保留写实过渡"));
        assert!(refined.contains("silk-screen print / gouache color-separation plate"));

        let custom = AiPromptTemplates::from_json_value(&serde_json::json!({
            "auto": "CUSTOM_AUTO_PROMPT"
        }));
        assert_eq!(
            build_ai_clean_prompt_with(&custom, AiCleanStyle::Auto, "", false, None),
            "CUSTOM_AUTO_PROMPT"
        );

        let raw_advice = r#"```json
        {
          "image_type": "realistic_textured",
          "style_reason_zh": "写实斑纹龟背竹，明暗层次丰富",
          "recommended_mode": "layered",
          "mode_reason_zh": "自然叠绣羽化过渡更平滑且剪线极少",
          "purify_guidance": "Preserve organic variegated green layers in 4-5 tones.",
          "modes": {
            "layered": {"colors": 5, "cleanup": "balanced", "note_zh": "保留自然层次"},
            "streamline": {"colors": 5, "cleanup": "balanced", "note_zh": "流线质感自然"},
            "contour": {"colors": 4, "cleanup": "simplify_speckles", "note_zh": "合并碎斑控剪线"}
          }
        }
        ```"#;
        let parsed = extract_json_object(raw_advice).unwrap();
        let adv = AiImageAdvice::from_json_value(&parsed).unwrap();
        assert_eq!(adv.recommended_mode, TraceMode::Layered);
        assert_eq!(adv.contour.as_ref().unwrap().cleanup, CleanupLevel::SimplifySpeckles);
        assert_eq!(adv.contour.as_ref().unwrap().colors, 4);
    }
}
