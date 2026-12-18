//! End-to-end Master Digitizer Agent pipeline:
//!   Target Image
//!     -> Stage 1: Vision Intake & Conditional Purification Gatekeeper
//!     -> Stage 2: Conditional Purification (cached) + Rust Geometry & Texture Extraction (Iter 0)
//!     -> Stage 3: Master Digitizer Round 1 (Object-level stitch mix, angles, layering, borders)
//!     -> Stage 4: Master Digitizer Round 2..3 (Visual fidelity × Density × Trim optimization)
//!     -> Stage 5: Final Safe Route Polish + Production Embroidery Deliverable

use super::inspect::{
    self, DesignReport, compose_side_by_side_png, edge_preserving_denoise_png,
    normalize_image_to_png, render_pixel_diff_overlay_png, render_som_artwork_png,
    render_stitch_diagnostic_png,
};
use super::llm::{self, AiConfig, VisionImage};
use super::ops::{self, ApplySummary};
use super::playbook::{
    CRAFT_OPS_SCHEMA_DESC, CRAFT_PLAYBOOK, INTAKE_PLAYBOOK, INTAKE_SCHEMA_DESC,
    REFINE_SYSTEM_PLAYBOOK,
};
use super::route::{self, MachineClass};
use crate::design::{Design, PlanCache};
use crate::document::{DEFAULT_CLOTH, DEFAULT_HOOP, Document};
use crate::machine::profile::builtin;
use crate::params::Fabric;
use crate::trace::{CleanupLevel, Image, TraceMode, TraceOptions, trace_bytes_with_texture};
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

/// Optional override for conditional image purification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PurifyOverride {
    /// Let Stage 1 vision intake decide automatically (recommended).
    #[default]
    Auto,
    /// Never run AI redrawing; trace directly from the raw target image.
    Skip,
    /// Always run AI purification (cached by raw image hash).
    Force,
}

/// Target balance between single-digit thread trims and preserving micro-speckle texture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrimGoal {
    /// Aggressively target single-digit trims (<= 9) via consolidation, patch-first underpathing,
    /// and multi-tier zero-trim routing while protecting focal details.
    #[default]
    SingleDigit,
    /// Balanced trim reduction and fine texture preservation.
    Balanced,
    /// Preserve speckled/dry-brush texture even if bare-cloth gaps require extra trims.
    PreserveDetail,
}

impl TrimGoal {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "preserve_detail" | "preserve" | "detail" | "fidelity" => Self::PreserveDetail,
            "balanced" | "normal" => Self::Balanced,
            _ => Self::SingleDigit,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SingleDigit => "single_digit",
            Self::Balanced => "balanced",
            Self::PreserveDetail => "preserve_detail",
        }
    }
}

/// One user-facing choice inside a clarification card (plain Chinese, zero jargon).
#[derive(Clone, Debug)]
pub struct ClarifyOption {
    pub value: String,
    pub label_zh: String,
    pub desc_zh: String,
    pub recommended: bool,
}

impl ClarifyOption {
    pub fn to_json(&self) -> Value {
        json!({
            "value": self.value,
            "label_zh": self.label_zh,
            "desc_zh": self.desc_zh,
            "recommended": self.recommended,
        })
    }
}

/// One genuine subjective style/trade-off question surfaced only when ambiguous.
#[derive(Clone, Debug)]
pub struct ClarifyQuestion {
    pub key: String, // "texture_style" | "outer_border" | "trim_vs_detail"
    pub title_zh: String,
    pub reason_zh: String,
    pub options: Vec<ClarifyOption>,
}

impl ClarifyQuestion {
    pub fn to_json(&self) -> Value {
        json!({
            "key": self.key,
            "title_zh": self.title_zh,
            "reason_zh": self.reason_zh,
            "options": self.options.iter().map(ClarifyOption::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Fast Stage-1 artwork analysis result returned before full digitizing so the UI
/// can surface 0–2 genuine style decisions (or jump straight in if unambiguous).
pub struct AnalyzeResult {
    pub intake: IntakeDecision,
    pub questions: Vec<ClarifyQuestion>,
    pub width_mm: f64,
    pub height_mm: f64,
    pub did_crop: bool,
    pub preview_png: Vec<u8>,
    pub elapsed_ms: u64,
}

impl AnalyzeResult {
    pub fn to_json_without_preview(&self) -> Value {
        json!({
            "intake": self.intake.to_json(),
            "questions": self.questions.iter().map(ClarifyQuestion::to_json).collect::<Vec<_>>(),
            "needs_clarification": !self.questions.is_empty(),
            "width_mm": (self.width_mm * 10.0).round() / 10.0,
            "height_mm": (self.height_mm * 10.0).round() / 10.0,
            "did_crop": self.did_crop,
            "recommended_style_zh": style_label_for_user(self.intake.base_strategy),
            "elapsed_ms": self.elapsed_ms,
        })
    }
}

/// Input parameters for one conversational refinement turn on an existing SVG document.
#[derive(Clone, Debug)]
pub struct RefineRequest {
    pub svg: String,
    pub name: String,
    pub raw_bytes: Option<Vec<u8>>,
    pub instruction: String,
    pub history: Vec<(String, String)>, // (role, text)
    pub hoop: (f64, f64),
    pub fabric: String,
    pub machine_class: MachineClass,
    pub cloth: [u8; 3],
    pub ai: AiConfig,
}

/// Output of one conversational refinement turn.
pub struct RefineResult {
    pub svg: String,
    pub reply_zh: String,
    pub op_logs: Vec<String>,
    pub route_note: Option<String>,
    pub accepted: bool,
    pub metrics_before: Value,
    pub metrics_after: Value,
    pub final_preview_png: Vec<u8>,
    pub density_preview_png: Vec<u8>,
    pub elapsed_ms: u64,
}

/// Input parameters for one full auto-digitizing job.
#[derive(Clone, Debug)]
pub struct AutoDigitizeRequest {
    pub raw_bytes: Vec<u8>,
    pub mime: String,
    pub name: String,
    /// Desired target design width in mm (`None` fits 80% of hoop automatically).
    pub width_mm: Option<f64>,
    pub hoop: (f64, f64),
    pub fabric: String,
    pub machine: Option<String>,
    pub machine_class: MachineClass,
    pub cloth: [u8; 3],
    /// Maximum LLM refinement rounds after initial base generation (1..=3, default 2).
    pub max_rounds: usize,
    pub purify_override: PurifyOverride,
    pub trim_goal: TrimGoal,
    /// Optional precomputed Stage-1 intake (from `/api/craft/analyze`) to avoid duplicate LLM calls.
    pub precomputed_intake: Option<IntakeDecision>,
    /// Optional user choices from clarification cards (`texture_style`, `outer_border`, `trim_vs_detail`).
    pub user_choices: BTreeMap<String, String>,
    pub user_notes: String,
    pub ai: AiConfig,
}

impl Default for AutoDigitizeRequest {
    fn default() -> Self {
        Self {
            raw_bytes: Vec::new(),
            mime: "image/png".to_string(),
            name: "design".to_string(),
            width_mm: None,
            hoop: DEFAULT_HOOP,
            fabric: "standard".to_string(),
            machine: None,
            machine_class: MachineClass::SingleNeedle,
            cloth: DEFAULT_CLOTH,
            max_rounds: 2,
            purify_override: PurifyOverride::Auto,
            trim_goal: TrimGoal::SingleDigit,
            precomputed_intake: None,
            user_choices: BTreeMap::new(),
            user_notes: String::new(),
            ai: AiConfig::default(),
        }
    }
}

/// Stage 1 structured intake & routing decision produced by the vision model.
#[derive(Clone, Debug)]
pub struct IntakeDecision {
    pub subject_summary_zh: String,
    pub art_style: String,
    pub purify_strategy: String, // "none" | "purify_flat" | "purify_realistic"
    pub purify_reason_zh: String,
    pub purify_guidance: String,
    pub base_strategy: TraceMode,
    pub base_reason_zh: String,
    pub target_colors: u32,
    pub cleanup: CleanupLevel,
    pub wants_outer_border: bool,
    pub border_width_mm: f64,
    pub border_reason_zh: String,
    pub preserve_focal_areas_zh: String,
    pub craft_plan_summary_zh: String,
}

impl IntakeDecision {
    pub fn from_json(v: &Value) -> Self {
        let str_field = |k: &str, def: &str| -> String {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(def)
                .to_string()
        };
        let purify_raw = str_field("purify_strategy", "none").to_ascii_lowercase();
        let purify_strategy = match purify_raw.as_str() {
            "purify_flat" | "flat" => "purify_flat".to_string(),
            "purify_realistic" | "realistic" | "full_purify" => "purify_realistic".to_string(),
            _ => "none".to_string(),
        };
        let base_strategy = match str_field("base_strategy", "preview")
            .to_ascii_lowercase()
            .as_str()
        {
            "preview" | "flat" | "emblem" => TraceMode::Preview,
            "layered" | "silk" | "botanical" => TraceMode::Layered,
            "streamline" | "needle_painting" | "painterly" => TraceMode::Streamline,
            // Map legacy modes cleanly into the 3 specialized cores.
            "contour" | "directional" | "regions" => TraceMode::Preview,
            _ => TraceMode::Preview,
        };
        let target_colors = v
            .get("target_colors")
            .and_then(Value::as_u64)
            .map(|n| (n as u32).clamp(2, 8))
            .unwrap_or(5);
        let cleanup = v
            .get("cleanup")
            .and_then(Value::as_str)
            .and_then(CleanupLevel::from_str_loose)
            .unwrap_or(CleanupLevel::Balanced);
        let wants_outer_border = v
            .get("wants_outer_border")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let border_width_mm = v
            .get("border_width_mm")
            .and_then(Value::as_f64)
            .filter(|x| x.is_finite())
            .unwrap_or(1.6)
            .clamp(1.0, 4.5);

        Self {
            subject_summary_zh: str_field("subject_summary_zh", "输入图稿"),
            art_style: str_field("art_style", "cartoon_bold"),
            purify_strategy,
            purify_reason_zh: str_field("purify_reason_zh", "根据画面洁净度自动决策"),
            purify_guidance: str_field("purify_guidance", ""),
            base_strategy,
            base_reason_zh: str_field("base_reason_zh", "平衡视觉还原与对象级可编辑性"),
            target_colors,
            cleanup,
            wants_outer_border,
            border_width_mm,
            border_reason_zh: str_field("border_reason_zh", "依据原图风格决定包边策略"),
            preserve_focal_areas_zh: str_field("preserve_focal_areas_zh", "主体轮廓与高对比核心细节"),
            craft_plan_summary_zh: str_field("craft_plan_summary_zh", "按部件结构混搭针法并压降剪线"),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "subject_summary_zh": self.subject_summary_zh,
            "art_style": self.art_style,
            "purify_strategy": self.purify_strategy,
            "purify_reason_zh": self.purify_reason_zh,
            "base_strategy": trace_mode_id(self.base_strategy),
            "base_reason_zh": self.base_reason_zh,
            "target_colors": self.target_colors,
            "cleanup": self.cleanup.as_str(),
            "wants_outer_border": self.wants_outer_border,
            "border_width_mm": self.border_width_mm,
            "border_reason_zh": self.border_reason_zh,
            "preserve_focal_areas_zh": self.preserve_focal_areas_zh,
            "craft_plan_summary_zh": self.craft_plan_summary_zh,
        })
    }
}

/// Record of one Master Digitizer refinement round.
#[derive(Clone, Debug)]
pub struct RoundRecord {
    pub round: usize,
    pub focus_zh: String,
    pub assessment_zh: String,
    pub tradeoffs_zh: String,
    pub applied_ops: usize,
    pub skipped_ops: usize,
    pub op_logs: Vec<String>,
    pub accepted: bool,
    pub rollback_reason: Option<String>,
    pub metrics_after: Value,
    pub elapsed_ms: u64,
}

impl RoundRecord {
    pub fn to_json(&self) -> Value {
        json!({
            "round": self.round,
            "focus_zh": self.focus_zh,
            "assessment_zh": self.assessment_zh,
            "tradeoffs_zh": self.tradeoffs_zh,
            "applied_ops": self.applied_ops,
            "skipped_ops": self.skipped_ops,
            "op_logs": self.op_logs,
            "accepted": self.accepted,
            "rollback_reason": self.rollback_reason,
            "metrics_after": self.metrics_after,
            "elapsed_ms": self.elapsed_ms,
        })
    }
}

/// Live progress notification emitted during execution (for Web UI & CLI logging).
#[derive(Clone, Debug)]
pub struct ProgressEvent {
    pub stage: String,
    pub step: usize,
    pub total_steps: usize,
    pub title_zh: String,
    pub detail_zh: String,
    pub metrics: Option<Value>,
}

impl ProgressEvent {
    pub fn to_json(&self) -> Value {
        json!({
            "stage": self.stage,
            "step": self.step,
            "total_steps": self.total_steps,
            "title_zh": self.title_zh,
            "detail_zh": self.detail_zh,
            "metrics": self.metrics,
        })
    }
}

/// Complete production output of `auto_digitize`.
pub struct AutoDigitizeResult {
    pub svg: String,
    pub doc: Document,
    pub design: Design,
    pub intake: IntakeDecision,
    pub used_purification: bool,
    pub reused_purified_cache: bool,
    pub texture_guided: bool,
    pub purified_png: Option<Vec<u8>>,
    pub baseline_metrics: Value,
    pub final_metrics: Value,
    pub rounds: Vec<RoundRecord>,
    pub route_polish_note: Option<String>,
    pub final_preview_png: Vec<u8>,
    pub density_preview_png: Vec<u8>,
    pub baseline_preview_png: Vec<u8>,
    pub summary_zh: String,
    pub elapsed_ms: u64,
}

impl AutoDigitizeResult {
    /// JSON representation of the craft report & metrics (without duplicating large binary PNGs).
    pub fn report_json(&self) -> Value {
        json!({
            "intake": self.intake.to_json(),
            "used_purification": self.used_purification,
            "reused_purified_cache": self.reused_purified_cache,
            "texture_guided": self.texture_guided,
            "baseline_metrics": self.baseline_metrics,
            "final_metrics": self.final_metrics,
            "rounds": self.rounds.iter().map(RoundRecord::to_json).collect::<Vec<_>>(),
            "route_polish_note": self.route_polish_note,
            "summary_zh": self.summary_zh,
            "elapsed_ms": self.elapsed_ms,
        })
    }
}

/// Execute the full Master Digitizer Agent workflow from raw image bytes to a
/// production-ready, visually verified, trim-optimized embroidery document.
pub fn auto_digitize(
    req: &AutoDigitizeRequest,
    mut on_progress: impl FnMut(&ProgressEvent),
) -> Result<AutoDigitizeResult> {
    let t_start = Instant::now();
    if req.raw_bytes.is_empty() {
        return Err(anyhow!("输入图片数据为空"));
    }
    // Tight-crop excessive uniform margin/whitespace around the foreground subject
    // so `target_width_mm` always governs the ACTUAL embroidered subject size rather
    // than blank canvas padding (preserving tiny eyes, catchlights, and fine lines!).
    let (cropped_raw_bytes, cropped_mime, did_crop) =
        tight_crop_foreground_if_padded(&req.raw_bytes, &req.mime);
    let working_raw: &[u8] = if did_crop {
        &cropped_raw_bytes
    } else {
        &req.raw_bytes
    };
    let working_mime: &str = if did_crop { &cropped_mime } else { &req.mime };

    let decoded_raw = Image::decode(working_raw).context("无法解码输入图片")?;
    let (raw_w, raw_h) = decoded_raw.size();
    let aspect = raw_h as f64 / raw_w.max(1) as f64;
    let target_width_mm = req
        .width_mm
        .filter(|w| w.is_finite() && *w >= 5.0)
        .unwrap_or_else(|| {
            let (hw, hh) = req.hoop;
            ((hw * 0.80).min(hh * 0.80 / aspect).max(10.0) * 2.0).round() / 2.0
        })
        .clamp(8.0, req.hoop.0.min(400.0));
    let target_height_mm = target_width_mm * aspect;
    let max_rounds = req.max_rounds.clamp(1, 3);
    let total_steps = 4 + max_rounds;

    // Normalized reference PNG (capped at 768 px) for fast, crisp vision reasoning.
    let ref_png = normalize_image_to_png(working_raw, 768)?;

    // -----------------------------------------------------------------------
    // Stage 1: Vision Intake & Conditional Purification Gatekeeper
    // -----------------------------------------------------------------------
    let mut intake = if let Some(pre) = req.precomputed_intake.clone() {
        on_progress(&ProgressEvent {
            stage: "intake".into(),
            step: 1,
            total_steps,
            title_zh: "沿用已确认的审稿与风格方案".into(),
            detail_zh: format!(
                "{} · 目标 {:.1}×{:.1} mm",
                pre.subject_summary_zh, target_width_mm, target_height_mm
            ),
            metrics: None,
        });
        pre
    } else {
        on_progress(&ProgressEvent {
            stage: "intake".into(),
            step: 1,
            total_steps,
            title_zh: "AI 打版师正在审稿与分流…".into(),
            detail_zh: format!(
                "分析原图风格、视觉焦点、是否需要提纯分色，并规划 {:.1}×{:.1} mm 刺绣工艺",
                target_width_mm, target_height_mm
            ),
            metrics: None,
        });
        let (parsed, _) = run_stage1_intake(
            req,
            &ref_png,
            target_width_mm,
            target_height_mm,
        )?;
        parsed
    };

    // Apply user's clarification card choices (if any).
    let mut effective_trim_goal = req.trim_goal;
    apply_user_choices(&mut intake, &mut effective_trim_goal, &req.user_choices);

    // Apply any explicit user purification override.
    match req.purify_override {
        PurifyOverride::Skip => {
            intake.purify_strategy = "none".to_string();
            intake.purify_reason_zh = "按用户设置跳过图像提纯，保留原图几何精度".to_string();
        }
        PurifyOverride::Force => {
            if intake.purify_strategy == "none" {
                intake.purify_strategy = if matches!(
                    intake.art_style.as_str(),
                    "realistic_textured" | "botanical_organic" | "embroidery_photo"
                ) {
                    "purify_realistic".to_string()
                } else {
                    "purify_flat".to_string()
                };
                intake.purify_reason_zh = "按用户设置启用图像提纯分色".to_string();
            }
        }
        PurifyOverride::Auto => {}
    }

    // -----------------------------------------------------------------------
    // Stage 2: Conditional Purification (Cache-Aware) + Base Geometry Build
    // -----------------------------------------------------------------------
    let mut used_purification = false;
    let mut reused_purified_cache = false;
    let mut purified_png: Option<Vec<u8>> = None;

    if intake.purify_strategy != "none" && req.purify_override == PurifyOverride::Force {
        let raw_hash = fnv1a_hex(working_raw);
        if let Some(cached) = load_cached_purified(&raw_hash) {
            used_purification = true;
            reused_purified_cache = true;
            purified_png = Some(cached);
            on_progress(&ProgressEvent {
                stage: "purify".into(),
                step: 2,
                total_steps,
                title_zh: "复用提纯库分色底稿".into(),
                detail_zh: format!("{}（命中缓存，同时保留原图引导针向）", intake.purify_reason_zh),
                metrics: None,
            });
        } else {
            on_progress(&ProgressEvent {
                stage: "purify".into(),
                step: 2,
                total_steps,
                title_zh: "按需执行语义分色提纯…".into(),
                detail_zh: format!("{}（同时保留原图纹理与视觉对照）", intake.purify_reason_zh),
                metrics: None,
            });
            let realistic = intake.purify_strategy == "purify_realistic";
            match llm::purify_image(
                &req.ai,
                working_raw,
                working_mime,
                raw_w,
                raw_h,
                realistic,
                &intake.purify_guidance,
            ) {
                Ok(png) => {
                    save_cached_purified(&req.name, &raw_hash, &png);
                    used_purification = true;
                    purified_png = Some(png);
                }
                Err(err) => {
                    // Graceful degradation: continue from raw image if image-edit proxy is unavailable.
                    on_progress(&ProgressEvent {
                        stage: "purify".into(),
                        step: 2,
                        total_steps,
                        title_zh: "提纯接口暂不可用，自动切换原图直出".into(),
                        detail_zh: format!("原因：{err}"),
                        metrics: None,
                    });
                }
            }
        }
    } else if intake.purify_strategy != "none" {
        // Default Wilcom 1:1 workflow: deterministic edge-preserving bilateral denoise
        // smooths photo/stitch micro-noise into clean regions with 0% geometry distortion
        // and 0% color drift, while keeping raw original texture for stitch angle guidance.
        on_progress(&ProgressEvent {
            stage: "purify".into(),
            step: 2,
            total_steps,
            title_zh: "原图 1:1 保边去噪（零走形、零偏色）".into(),
            detail_zh: "锁死原图 1:1 轮廓与真实配色，平滑针脚反光与纹理噪点，同时保留原图引导针向".into(),
            metrics: None,
        });
        if let Ok(denoised) = edge_preserving_denoise_png(working_raw) {
            used_purification = true;
            purified_png = Some(denoised);
        }
    } else {
        on_progress(&ProgressEvent {
            stage: "purify".into(),
            step: 2,
            total_steps,
            title_zh: "原图 1:1 直出（画面干净无需去噪）".into(),
            detail_zh: intake.purify_reason_zh.clone(),
            metrics: None,
        });
    }

    on_progress(&ProgressEvent {
        stage: "base_trace".into(),
        step: 3,
        total_steps,
        title_zh: "1:1 语义分层提取几何底板…".into(),
        detail_zh: format!(
            "基础策略「{}」· {} 色 · {}",
            trace_mode_label_zh(intake.base_strategy),
            intake.target_colors,
            intake.base_reason_zh
        ),
        metrics: None,
    });

    let active_bytes: &[u8] = purified_png.as_deref().unwrap_or(working_raw);
    let texture_bytes: Option<&[u8]> = used_purification.then_some(working_raw);

    let mut trace_opts = TraceOptions {
        mode: intake.base_strategy,
        colors: intake.target_colors,
        remove_background: true,
        lines: intake.art_style == "fine_linework",
        line_width_mm: 1.5,
        detail: 62.0,
        speckle_mm: match intake.cleanup {
            CleanupLevel::PreserveFine => 0.35,
            CleanupLevel::Balanced => 0.65,
            CleanupLevel::SimplifySpeckles => 1.0,
        },
        cleanup: intake.cleanup,
        width_mm: target_width_mm,
        threads: Vec::new(),
        palette: Vec::new(),
        palette_reach: 10.0,
    };

    // Trace with graceful fallback if flat-logo `Preview` refuses a complex raster.
    let traced = match trace_bytes_with_texture(active_bytes, texture_bytes, &trace_opts) {
        Ok(t) => t,
        Err(_) if trace_opts.mode == TraceMode::Preview => {
            trace_opts.mode = TraceMode::Regions;
            intake.base_strategy = TraceMode::Regions;
            trace_bytes_with_texture(active_bytes, texture_bytes, &trace_opts)
                .context("基础几何矢量化失败")?
        }
        Err(e) => return Err(e).context("基础几何矢量化失败"),
    };
    let texture_guided = traced.texture_guided;

    let mut doc = Document::from_svg(&traced.svg, &req.name, None)
        .context("解析基础几何 SVG 为刺绣文档失败")?;
    apply_document_target_settings(&mut doc, req);

    // Respect Stage 1 outer-border judgment cleanly:
    // - If Stage 1 says `wants_outer_border == false`, strip any auto-generated borders.
    // - If Stage 1 says `wants_outer_border == true`, do NOT blindly inject a generic
    //   dark-color border here (which would double-stack on artworks that already have
    //   their own colored scalloped rim traced as a Fill!). Stage 3 Round 1 Chief Digitizer
    //   sees the rendered preview + `intake.wants_outer_border` and adds `add_border_satin`
    //   with the exact right color only when an outer border is genuinely missing.
    let has_border = doc
        .shapes
        .iter()
        .any(|s| s.id.starts_with("edge_") || s.id.contains("border"));
    if !intake.wants_outer_border && has_border {
        let _ = ops::apply_ops(&mut doc, &[json!({ "op": "remove_outer_borders" })]);
    }

    // Deterministic silhouette-coverage safety net: if an organic/distance-field strategy
    // (`layered` / `streamline` / `contour`) dropped > 28% of the foreground artwork
    // (for example on fragmented brush-stroke / dry-brush / woodcut silhouettes),
    // automatically compare `preview` and `regions` and upgrade to the higher-fidelity trace.
    if matches!(
        intake.base_strategy,
        TraceMode::Layered | TraceMode::Streamline | TraceMode::Contour
    ) && let Some(cov) = estimate_foreground_coverage(active_bytes, &doc, target_width_mm)
        && cov < 0.72
    {
        let mut best_cov = cov;
        let mut best_mode = intake.base_strategy;
        let mut best_doc: Option<Document> = None;
        for cand_mode in [TraceMode::Preview, TraceMode::Regions] {
            let mut cand_opts = trace_opts.clone();
            cand_opts.mode = cand_mode;
            cand_opts.cleanup = CleanupLevel::PreserveFine;
            cand_opts.speckle_mm = 0.45;
            if let Ok(cand_traced) =
                trace_bytes_with_texture(active_bytes, texture_bytes, &cand_opts)
                && let Ok(mut cand_doc) = Document::from_svg(&cand_traced.svg, &req.name, None)
            {
                apply_document_target_settings(&mut cand_doc, req);
                if let Some(cand_cov) =
                    estimate_foreground_coverage(active_bytes, &cand_doc, target_width_mm)
                    && cand_cov > best_cov + 0.10
                {
                    best_cov = cand_cov;
                    best_mode = cand_mode;
                    best_doc = Some(cand_doc);
                }
            }
        }
        if let Some(upgraded) = best_doc {
            let old_label = trace_mode_label_zh(intake.base_strategy);
            let new_label = trace_mode_label_zh(best_mode);
            intake.base_strategy = best_mode;
            intake.base_reason_zh = format!(
                "检测到{old_label}主体覆盖率仅 {:.0}%，自动切换「{new_label}」（覆盖率 {:.0}%）以完整保留主体与碎斑",
                cov * 100.0,
                best_cov * 100.0
            );
            doc = upgraded;
            on_progress(&ProgressEvent {
                stage: "base_trace".into(),
                step: 3,
                total_steps,
                title_zh: format!("主体完整性兜底：自动切换为「{new_label}」"),
                detail_zh: intake.base_reason_zh.clone(),
                metrics: None,
            });
        }
    }

    // Early structural trim consolidation for fragmented flat/vector traces so the
    // Master Digitizer starts with clean coherent shapes instead of 80–120 micro-fragments.
    if intake.base_strategy == TraceMode::Preview && doc.shapes.len() > 24 {
        let aggressive = effective_trim_goal == TrimGoal::SingleDigit;
        let _ = route::consolidate_for_low_trims(&mut doc, aggressive);
    }

    let mut plan_cache = PlanCache::default();
    let mut cur_design = doc.plan_cached(&mut plan_cache);
    let mut cur_report = DesignReport::analyze(&doc, &cur_design);
    let baseline_metrics = cur_report.summary_json();
    let baseline_preview_png = render_stitch_diagnostic_png(&doc, &cur_design, 720, false, false)?;

    on_progress(&ProgressEvent {
        stage: "base_trace".into(),
        step: 3,
        total_steps,
        title_zh: "基础候选版已生成".into(),
        detail_zh: format!(
            "基线：{} 针 · {} 色段 · {} 次剪线 · 密度峰值 {:.1}/mm²",
            cur_report.stitches,
            cur_report.color_blocks,
            cur_report.trims,
            cur_report.density_peak
        ),
        metrics: Some(baseline_metrics.clone()),
    });

    // -----------------------------------------------------------------------
    // Stage 3 & 4: Master Digitizer Multi-Round Visual × Trim Self-Critique Loop
    // -----------------------------------------------------------------------
    let mut rounds: Vec<RoundRecord> = Vec::new();

    for round in 1..=max_rounds {
        let round_start = Instant::now();
        let (focus_zh, round_prompt_role) = if round == 1 {
            (
                "首席打版师审图：并色定调、同类针法统一与光泽工艺",
                "ROUND 1 FOCUS (CHIEF DIGITIZER GLOBAL AUDIT — COLORS, SEMANTIC STITCH CONSISTENCY & CRAFT):\n\
                 Remember: Rust's initial trace ONLY generated a geometric draft using pixel clustering and absolute width thresholds. YOU are the Chief Digitizer—audit every color and stitch choice against the target artwork and override the draft decisively!\n\
                 1. Inspect Image 1 (Left = Original Target Artwork, Right = Set-of-Mark numbered object map), Image 2 (Left = Original Target Artwork, Right = Current Stitch Simulation), AND the 3 audit tables in the diagnostics JSON: `color_groups`, `near_duplicate_colors`, and `mixed_stitch_groups`.\n\
                 2. MANDATORY COLOR AUDIT (`near_duplicate_colors`): Review every flagged near-duplicate pair (`delta_e <= 34`). If subtle shade splits (e.g. 2–3 similar greens/silvers on spots, foliage, petals, or fur) are image-lighting variance rather than truly separate thread cones, proactively call `recolor_merge` to consolidate into clean anchor thread colors, unite touching same-color fragments (`merge_objects`), and run `group_colors`.\n\
                 3. MANDATORY SEMANTIC STITCH-FAMILY AUDIT (`mixed_stitch_groups`): Review EVERY entry where same/near-color objects were split across different stitch types (e.g. `fill` vs `satin`/`run`). Check the SoM indices against the target artwork: if the outliers belong to the SAME visual family (e.g. smaller leaf spots, petals, or letters), UNIFY their stitch type & texture via `set_object` (setting `kind: \"fill\"` on closed strokes or 2-rail satins automatically converts them to solid fills!). Keep distinct stitch types ONLY when the visual roles genuinely differ (e.g. crisp glossy `satin` leaf midrib/stem vs soft `fill` background patches).\n\
                 4. CRAFT, STRUCTURAL LINES, ANGLES & BORDER DIRECTION: Set intentional anatomical stitch `angle` per object (separate touching/layered fills by >= 30°–45° for rich thread luster), tune `feather` (1.4–2.2 mm for needle-painting blends)/`underlay`/`spacing`, and enforce `wants_outer_border` (`segmented: true` if the reference edge changes color across lobes!). If the reference image has a raised same-color structural line (e.g. a leaf central midrib, stem, whisker, or crease) that color segmentation merged into flat fill, read its `(x_mm, y_mm)` path from the blue 10 mm SoM coordinate grid and author it cleanly with `add_stroke_path`!\n\
                 5. TRIM & SPECKLE CLEANUP: Delete meaningless non-focal micro-specks (< 1.2 mm², NEVER delete focal features) and merge adjacent same-color fragments (`merge_objects`). Be decisive—emit concrete `ops` whenever `near_duplicate_colors`, `mixed_stitch_groups`, angles, or speckles can be improved!"
            )
        } else {
            (
                "视觉保真复核、堆线消红与剪线精细取舍",
                "ROUND 2+ FOCUS (VISUAL FIDELITY × CONSISTENCY × DENSITY × TRIM OPTIMIZATION):\n\
                 1. Inspect Image 1 (Left = Original Target Artwork, Right = Current Stitch Simulation) and Image 2 (Diagnostic Overlay: Yellow/Red = heavy needle density >=2.5/4.0 per mm², Magenta dashed lines + dots = exact thread trim locations).\n\
                 2. Double-check `near_duplicate_colors` and `mixed_stitch_groups`: fix any remaining inconsistent sibling stitch types or redundant transition shades that still look unnatural or waste trims.\n\
                 3. Fix genuine density hazards (broad stacked interior fills or needle-break spikes >= 14.0/mm²) by disabling redundant upper-layer `underlay`, opening upper `spacing` (0.45–0.50mm), or enabling `remove_overlaps: true` where blocks don't need full under-base. Normal satin outer borders naturally read 5–11/mm² along the 1 mm rim—do NOT strip or thin a requested border just because its rim shows yellow/red.\n\
                 4. Attack the worst trim hotspots shown in magenta and `cuts_sample`: reorder objects so travel hides under later shapes, merge remaining adjacent same-color fragments, adjust `start`/`end`, use `via` (`route_mm`) along same-color edges, or run `optimize_routes` / safe `blend_mm` (3–6mm) ONLY where travel stays invisible inside foreground and NEVER across focal areas.\n\
                 5. Compare closely against the Original Target Artwork on the left: fix any dull/clashing stitch angles, missing border, harsh seams, or color mismatches.\n\
                 6. If visual fidelity & semantic consistency are high, density has no needle-break spikes (< 14.0/mm²), and trims are already lean, set `\"satisfied\": true` and emit `\"ops\": []`."
            )
        };

        on_progress(&ProgressEvent {
            stage: "craft_round".into(),
            step: 3 + round,
            total_steps,
            title_zh: format!("AI 打版师第 {round}/{max_rounds} 轮精修：{focus_zh}…"),
            detail_zh: format!(
                "对照 1:1 叠底差异图、Set-of-Mark/密度热力图与 {} 处剪线明细调用针法工具",
                cur_report.trims
            ),
            metrics: Some(cur_report.summary_json()),
        });

        // Build crisp visual examination sheets for the vision model.
        let cur_stitch_png = render_stitch_diagnostic_png(&doc, &cur_design, 680, false, false)?;
        let side_by_side_stitch = compose_side_by_side_png(&ref_png, &cur_stitch_png, 560)?;

        let second_sheet = if round == 1 {
            let som_png = render_som_artwork_png(&doc, &cur_report, 680)?;
            compose_side_by_side_png(&ref_png, &som_png, 560)?
        } else {
            render_stitch_diagnostic_png(&doc, &cur_design, 760, true, true)?
        };

        let wilcom_overlay = std::env::var_os("ZIGZAG_NO_WILCOM_OVERLAY").is_none();
        let diff_overlay_data = if wilcom_overlay {
            render_pixel_diff_overlay_png(working_raw, &cur_design, 560).ok()
        } else {
            None
        };
        let overlay_prompt_block = if let Some((_, ref pf)) = diff_overlay_data {
            format!(
                "\n\n=== 1:1 WILCOM PIXEL-ALIGNED OVERLAY DIAGNOSTICS (IMAGE 3) ===\n\
                 Image 3 is a 1:1 pixel-aligned overlay of the Original Artwork directly under the current Embroidery (like Wilcom's D-key underlay view) with a 10 mm blue grid:\n\
                 - BRIGHT RED = missing foreground (bare cloth where the original artwork had thread — expand/fill/add border to cover!)\n\
                 - BRIGHT CYAN = spilled outside original silhouette (trim/shrink/tighten)\n\
                 - BRIGHT YELLOW = major color mismatch inside foreground (e.g. buried vein or wrong-color patch — fix color or draw missing structural line with `add_stroke_path`!)\n\
                 Quantitative 1:1 Fidelity Metrics: {}\n",
                serde_json::to_string(&pf.to_json()).unwrap_or_default()
            )
        } else {
            String::new()
        };

        let context_json = cur_report.prompt_context_json(&doc);
        let prev_rounds_summary: Vec<Value> = rounds.iter().map(RoundRecord::to_json).collect();
        let user_prompt = format!(
            "{round_prompt_role}{overlay_prompt_block}\n\n\
             === STAGE 1 INTAKE PLAN ===\n{}\n\n\
             === USER EXTRA NOTES ===\n{}\n\n\
             === PREVIOUS ROUNDS ===\n{}\n\n\
             === CURRENT DOCUMENT & PHYSICAL DIAGNOSTICS ===\n{}\n\n\
             {CRAFT_OPS_SCHEMA_DESC}",
            serde_json::to_string_pretty(&intake.to_json()).unwrap_or_default(),
            if req.user_notes.trim().is_empty() {
                "none"
            } else {
                req.user_notes.trim()
            },
            serde_json::to_string(&prev_rounds_summary).unwrap_or_default(),
            serde_json::to_string(&context_json).unwrap_or_default(),
        );

        let mut images = if round == 1 {
            // Image 1: Original vs SoM object map; Image 2: Original vs current stitches.
            vec![
                VisionImage {
                    mime: "image/png",
                    bytes: &second_sheet,
                },
                VisionImage {
                    mime: "image/png",
                    bytes: &side_by_side_stitch,
                },
            ]
        } else {
            // Image 1: Original vs current stitches; Image 2: Density + Cut hotspot overlay.
            vec![
                VisionImage {
                    mime: "image/png",
                    bytes: &side_by_side_stitch,
                },
                VisionImage {
                    mime: "image/png",
                    bytes: &second_sheet,
                },
            ]
        };
        if let Some((ref diff_png, _)) = diff_overlay_data
            && !diff_png.is_empty()
        {
            images.push(VisionImage {
                mime: "image/png",
                bytes: diff_png,
            });
        }

        let reply = match llm::vision_chat_json(&req.ai, CRAFT_PLAYBOOK, &user_prompt, &images, 2400) {
            Ok(v) => v,
            Err(err) => {
                rounds.push(RoundRecord {
                    round,
                    focus_zh: focus_zh.to_string(),
                    assessment_zh: format!("本轮 AI 调用中断：{err}"),
                    tradeoffs_zh: "保持上一轮稳定成果".to_string(),
                    applied_ops: 0,
                    skipped_ops: 0,
                    op_logs: Vec::new(),
                    accepted: false,
                    rollback_reason: Some(format!("{err}")),
                    metrics_after: cur_report.summary_json(),
                    elapsed_ms: round_start.elapsed().as_millis() as u64,
                });
                break;
            }
        };

        let assessment_zh = reply
            .get("assessment_zh")
            .and_then(Value::as_str)
            .unwrap_or("完成本轮工艺审查")
            .trim()
            .to_string();
        let tradeoffs_zh = reply
            .get("tradeoffs_zh")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let satisfied = reply
            .get("satisfied")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ops_arr = reply
            .get("ops")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        if ops_arr.is_empty() {
            rounds.push(RoundRecord {
                round,
                focus_zh: focus_zh.to_string(),
                assessment_zh,
                tradeoffs_zh,
                applied_ops: 0,
                skipped_ops: 0,
                op_logs: vec!["打版师确认当前状态无需进一步改动".into()],
                accepted: true,
                rollback_reason: None,
                metrics_after: cur_report.summary_json(),
                elapsed_ms: round_start.elapsed().as_millis() as u64,
            });
            if satisfied {
                break;
            }
            continue;
        }

        // Execute candidate operations on a clone and validate with Rust planner + guardrails.
        // Snap any AI-authored `add_stroke_path` corridor onto the 1:1 original image's
        // true pixel ridge/color spine so midribs and veins never drift from the artwork.
        let mut snapped_ops = ops_arr.clone();
        for op in &mut snapped_ops {
            if op.get("op").and_then(Value::as_str) == Some("add_stroke_path")
                && let Some(arr) = op.get("points_mm").and_then(Value::as_array)
            {
                let pts: Vec<[f64; 2]> = arr
                    .iter()
                    .filter_map(|p| {
                        let a = p.as_array()?;
                        if a.len() == 2 {
                            Some([a[0].as_f64()?, a[1].as_f64()?])
                        } else {
                            None
                        }
                    })
                    .collect();
                let target_rgb = op.get("color").and_then(Value::as_str).and_then(|s| {
                    let h = s.trim().trim_start_matches('#');
                    if h.len() == 6 {
                        Some([
                            u8::from_str_radix(&h[0..2], 16).ok()?,
                            u8::from_str_radix(&h[2..4], 16).ok()?,
                            u8::from_str_radix(&h[4..6], 16).ok()?,
                        ])
                    } else {
                        None
                    }
                });
                if let Some(snapped) =
                    inspect::snap_stroke_path_to_image(working_raw, &doc, &pts, target_rgb)
                    && let Some(obj) = op.as_object_mut()
                {
                    obj.insert(
                        "points_mm".into(),
                        Value::Array(
                            snapped
                                .into_iter()
                                .map(|[x, y]| json!([x, y]))
                                .collect(),
                        ),
                    );
                    obj.insert("smooth".into(), Value::Bool(false));
                }
            }
        }
        let mut trial_doc = doc.clone();
        let apply_summary: ApplySummary = ops::apply_ops(&mut trial_doc, &snapped_ops);
        if apply_summary.applied == 0 {
            rounds.push(RoundRecord {
                round,
                focus_zh: focus_zh.to_string(),
                assessment_zh,
                tradeoffs_zh,
                applied_ops: 0,
                skipped_ops: apply_summary.skipped,
                op_logs: apply_summary.logs,
                accepted: false,
                rollback_reason: Some("本轮操作均未命中可修改对象".into()),
                metrics_after: cur_report.summary_json(),
                elapsed_ms: round_start.elapsed().as_millis() as u64,
            });
            continue;
        }

        let trial_design = trial_doc.plan_cached(&mut plan_cache);
        let trial_report = DesignReport::analyze(&trial_doc, &trial_design);
        if let Some(reason) = inspect::regression_reason(&cur_report, &trial_report, round) {
            rounds.push(RoundRecord {
                round,
                focus_zh: focus_zh.to_string(),
                assessment_zh,
                tradeoffs_zh,
                applied_ops: apply_summary.applied,
                skipped_ops: apply_summary.skipped,
                op_logs: apply_summary.logs,
                accepted: false,
                rollback_reason: Some(reason),
                metrics_after: cur_report.summary_json(),
                elapsed_ms: round_start.elapsed().as_millis() as u64,
            });
        } else {
            doc = trial_doc;
            cur_design = trial_design;
            cur_report = trial_report;
            rounds.push(RoundRecord {
                round,
                focus_zh: focus_zh.to_string(),
                assessment_zh: assessment_zh.clone(),
                tradeoffs_zh,
                applied_ops: apply_summary.applied,
                skipped_ops: apply_summary.skipped,
                op_logs: apply_summary.logs,
                accepted: true,
                rollback_reason: None,
                metrics_after: cur_report.summary_json(),
                elapsed_ms: round_start.elapsed().as_millis() as u64,
            });
            on_progress(&ProgressEvent {
                stage: "craft_round".into(),
                step: 3 + round,
                total_steps,
                title_zh: format!("第 {round} 轮精修已生效"),
                detail_zh: format!(
                    "{assessment_zh}（当前：{} 针 · {} 色段 · {} 次剪线 · 峰值密度 {:.1}/mm²）",
                    cur_report.stitches,
                    cur_report.color_blocks,
                    cur_report.trims,
                    cur_report.density_peak
                ),
                metrics: Some(cur_report.summary_json()),
            });
            if satisfied && round >= 2 {
                break;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Stage 5: Final Deterministic Zero-Trim Route Polish + Deliverables
    // -----------------------------------------------------------------------
    on_progress(&ProgressEvent {
        stage: "route_polish".into(),
        step: total_steps,
        total_steps,
        title_zh: "执行多级零剪线路由引擎与藏底走线优化…".into(),
        detail_zh: "启用区域图填充、缎面自动分支、同色回走与先碎后整藏底走线，冲刺个位数剪线".into(),
        metrics: Some(cur_report.summary_json()),
    });

    let target_single_digit = effective_trim_goal == TrimGoal::SingleDigit;
    let effective_machine_class = if req.machine_class == MachineClass::MultiNeedle {
        MachineClass::MultiNeedle
    } else {
        MachineClass::infer_from_machine_id(req.machine.as_deref())
    };
    let (opt_design, route_polish_note) =
        route::polish_zero_trim_routes(&mut doc, target_single_digit, effective_machine_class);
    cur_design = opt_design;
    cur_report = DesignReport::analyze(&doc, &cur_design);

    // -----------------------------------------------------------------------
    // Stage 5b: Post-Route Final Visual QA (Chief Digitizer inspects the ACTUAL
    // final routed 3D embroidery + 1:1 diff overlay before delivery!)
    // -----------------------------------------------------------------------
    if std::env::var_os("ZIGZAG_SKIP_FINAL_QA").is_none()
        && let Ok(qa_stitch_png) = render_stitch_diagnostic_png(&doc, &cur_design, 680, false, false)
        && let Ok(qa_side_by_side) = compose_side_by_side_png(&ref_png, &qa_stitch_png, 560)
        && let Ok((qa_diff_png, qa_pf)) =
            render_pixel_diff_overlay_png(working_raw, &cur_design, 560)
    {
        on_progress(&ProgressEvent {
            stage: "final_qa".into(),
            step: total_steps,
            total_steps,
            title_zh: "终审视觉验收：对照最终 3D 绣稿与 1:1 叠底图复核…".into(),
            detail_zh: format!(
                "检验平面挖孔与零剪线走线后的最终画面（漏底布 {:.1}% · 颜色吻合 {:.1}% · {} 次剪线）",
                qa_pf.missing_fg_pct, qa_pf.color_match_pct, cur_report.trims
            ),
            metrics: Some(cur_report.summary_json()),
        });
        let qa_start = Instant::now();
        let qa_ctx = cur_report.prompt_context_json(&doc);
        let qa_prompt = format!(
            "FINAL POST-ROUTE VISUAL QA (LAST CHECK BEFORE DELIVERY):\n\
             Image 1 = Original Target Artwork (left) vs Final Post-Route 3D Embroidery (right).\n\
             Image 2 = 1:1 Pixel-Aligned Diff Overlay (Red = bare cloth/missing foreground, Cyan = overflow, Yellow = color mismatch) with 10 mm blue grid.\n\
             1:1 Fidelity Metrics: {}\n\n\
             Inspect carefully for ANY remaining visual defect introduced by routing/carving or earlier rounds:\n\
             - Short/disconnected structural lines (check `start_mm`/`end_mm` in `objects` and use `add_stroke_path` with `replace_index` to fix cleanly in-place without duplicating!)\n\
             - Any red bare-cloth seam gap (use `offset_objects` +0.3 mm on an adjacent fill, or tighten `spacing` / enable `underlay`)\n\
             - Any clipped/shifted border or clashing stitch angle.\n\
             If the final embroidery already looks clean and faithful, return `{{\"satisfied\": true, \"assessment_zh\": \"...\", \"tradeoffs_zh\": \"\", \"ops\": []}}`.\n\
             Only emit 1–4 high-impact surgical fixes if a clear visual defect exists.\n\n\
             === CURRENT DOCUMENT & OBJECTS ===\n{}\n\n\
             {CRAFT_OPS_SCHEMA_DESC}",
            serde_json::to_string(&qa_pf.to_json()).unwrap_or_default(),
            serde_json::to_string(&qa_ctx).unwrap_or_default(),
        );
        let qa_images = vec![
            VisionImage {
                mime: "image/png",
                bytes: &qa_side_by_side,
            },
            VisionImage {
                mime: "image/png",
                bytes: &qa_diff_png,
            },
        ];
        if let Ok(qa_resp) = llm::vision_chat_json(
            &req.ai,
            CRAFT_PLAYBOOK,
            &qa_prompt,
            &qa_images,
            2400,
        ) {
            let qa_ops = qa_resp
                .get("ops")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let qa_assess = qa_resp
                .get("assessment_zh")
                .and_then(Value::as_str)
                .unwrap_or("终审验收通过")
                .to_string();
            let qa_tradeoffs = qa_resp
                .get("tradeoffs_zh")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !qa_ops.is_empty() {
                let mut snapped_qa = qa_ops.clone();
                for op in &mut snapped_qa {
                    if op.get("op").and_then(Value::as_str) == Some("add_stroke_path")
                        && let Some(arr) = op.get("points_mm").and_then(Value::as_array)
                    {
                        let pts: Vec<[f64; 2]> = arr
                            .iter()
                            .filter_map(|p| {
                                let a = p.as_array()?;
                                if a.len() == 2 {
                                    Some([a[0].as_f64()?, a[1].as_f64()?])
                                } else {
                                    None
                                }
                            })
                            .collect();
                        let target_rgb =
                            op.get("color").and_then(Value::as_str).and_then(|s| {
                                let h = s.trim().trim_start_matches('#');
                                if h.len() == 6 {
                                    Some([
                                        u8::from_str_radix(&h[0..2], 16).ok()?,
                                        u8::from_str_radix(&h[2..4], 16).ok()?,
                                        u8::from_str_radix(&h[4..6], 16).ok()?,
                                    ])
                                } else {
                                    None
                                }
                            });
                        if let Some(snapped) =
                            inspect::snap_stroke_path_to_image(working_raw, &doc, &pts, target_rgb)
                            && let Some(obj) = op.as_object_mut()
                        {
                            obj.insert(
                                "points_mm".into(),
                                Value::Array(
                                    snapped.into_iter().map(|[x, y]| json!([x, y])).collect(),
                                ),
                            );
                            obj.insert("smooth".into(), Value::Bool(false));
                        }
                    }
                }
                let mut trial_doc = doc.clone();
                let qa_summary = ops::apply_ops(&mut trial_doc, &snapped_qa);
                if qa_summary.applied > 0 {
                    let extra_mm = if target_single_digit { 18.0 } else { 12.0 };
                    let trial_design = route::plan_design_optimized(&trial_doc, extra_mm);
                    let trial_report = DesignReport::analyze(&trial_doc, &trial_design);
                    let rb = inspect::regression_reason(&cur_report, &trial_report, max_rounds + 1);
                    let trims_ok = trial_report.trims <= cur_report.trims + 4
                        || render_pixel_diff_overlay_png(working_raw, &trial_design, 400)
                            .map(|(_, tpf)| tpf.missing_fg_pct + 0.3 < qa_pf.missing_fg_pct)
                            .unwrap_or(false);
                    if rb.is_none() && trims_ok {
                        doc = trial_doc;
                        cur_design = trial_design;
                        cur_report = trial_report;
                        rounds.push(RoundRecord {
                            round: max_rounds + 1,
                            focus_zh: "终审视觉验收与局部修补".into(),
                            assessment_zh: qa_assess,
                            tradeoffs_zh: qa_tradeoffs,
                            applied_ops: qa_summary.applied,
                            skipped_ops: qa_summary.skipped,
                            op_logs: qa_summary.logs,
                            accepted: true,
                            rollback_reason: None,
                            metrics_after: cur_report.summary_json(),
                            elapsed_ms: qa_start.elapsed().as_millis() as u64,
                        });
                    }
                }
            }
        }
    }

    let final_svg = doc.to_svg().context("序列化最终刺绣 SVG 失败")?;
    let mut final_metrics = cur_report.summary_json();
    if let Ok((diff_png, pf)) = render_pixel_diff_overlay_png(working_raw, &cur_design, 560) {
        if let Some(obj) = final_metrics.as_object_mut() {
            obj.insert("pixel_fidelity".into(), pf.to_json());
        }
        if let Some(save_path) = std::env::var_os("ZIGZAG_SAVE_DIFF_PNG")
            && !diff_png.is_empty()
        {
            let _ = std::fs::write(save_path, &diff_png);
        }
    }
    let final_preview_png = render_stitch_diagnostic_png(&doc, &cur_design, 1100, false, false)?;
    let density_preview_png = render_stitch_diagnostic_png(&doc, &cur_design, 900, true, true)?;

    let base_trims = baseline_metrics["trims"].as_u64().unwrap_or(0);
    let final_trims = cur_report.trims as u64;
    let purify_tag = if used_purification {
        if reused_purified_cache {
            "复用提纯底稿+原图纹理"
        } else {
            "语义分色提纯+原图纹理"
        }
    } else {
        "跳过提纯原图直出"
    };
    let summary_zh = format!(
        "已完成「{}」全自动刺绣打版（{} · 基础策略：{}）：最终 {} 针、{} 色段、{} 次剪线（基线 {} 次）、峰值密度 {:.1}/mm²，预计绣时 {:.1} 分钟。",
        intake.subject_summary_zh,
        purify_tag,
        trace_mode_label_zh(intake.base_strategy),
        cur_report.stitches,
        cur_report.color_blocks,
        final_trims,
        base_trims,
        cur_report.density_peak,
        cur_report.est_minutes,
    );

    let elapsed_ms = t_start.elapsed().as_millis() as u64;
    on_progress(&ProgressEvent {
        stage: "done".into(),
        step: total_steps,
        total_steps,
        title_zh: "智能打版完成".into(),
        detail_zh: summary_zh.clone(),
        metrics: Some(final_metrics.clone()),
    });

    Ok(AutoDigitizeResult {
        svg: final_svg,
        doc,
        design: cur_design,
        intake,
        used_purification,
        reused_purified_cache,
        texture_guided,
        purified_png,
        baseline_metrics,
        final_metrics,
        rounds,
        route_polish_note,
        final_preview_png,
        density_preview_png,
        baseline_preview_png,
        summary_zh,
        elapsed_ms,
    })
}

/// Fast Stage-1 artwork analysis (`POST /api/craft/analyze`):
/// tight-crops padding, computes exact subject dimensions, determines the optimal
/// digitizing plan, and returns 0–2 plain-Chinese clarification questions ONLY when
/// there is a genuine subjective style or trim-vs-detail preference to confirm.
pub fn analyze_artwork(req: &AutoDigitizeRequest) -> Result<AnalyzeResult> {
    let t_start = Instant::now();
    if req.raw_bytes.is_empty() {
        return Err(anyhow!("输入图片数据为空"));
    }
    let (cropped_raw_bytes, _cropped_mime, did_crop) =
        tight_crop_foreground_if_padded(&req.raw_bytes, &req.mime);
    let working_raw: &[u8] = if did_crop {
        &cropped_raw_bytes
    } else {
        &req.raw_bytes
    };
    let decoded_raw = Image::decode(working_raw).context("无法解码输入图片")?;
    let (raw_w, raw_h) = decoded_raw.size();
    let aspect = raw_h as f64 / raw_w.max(1) as f64;
    let target_width_mm = req
        .width_mm
        .filter(|w| w.is_finite() && *w >= 5.0)
        .unwrap_or_else(|| {
            let (hw, hh) = req.hoop;
            ((hw * 0.80).min(hh * 0.80 / aspect).max(10.0) * 2.0).round() / 2.0
        })
        .clamp(8.0, req.hoop.0.min(400.0));
    let target_height_mm = target_width_mm * aspect;

    let preview_png = normalize_image_to_png(working_raw, 768)?;
    let (intake, questions) = run_stage1_intake(req, &preview_png, target_width_mm, target_height_mm)?;

    Ok(AnalyzeResult {
        intake,
        questions,
        width_mm: target_width_mm,
        height_mm: target_height_mm,
        did_crop,
        preview_png,
        elapsed_ms: t_start.elapsed().as_millis() as u64,
    })
}

/// Conversational incremental refinement (`POST /api/craft/refine`):
/// lets the user describe desired changes in plain Chinese ("把剪线压到个位数",
/// "外圈加2mm深绿包边", "针感更柔和") and executes validated atomic operations +
/// zero-trim routing on the live `Document`.
pub fn refine_document(req: &RefineRequest) -> Result<RefineResult> {
    let t_start = Instant::now();
    if req.svg.trim().is_empty() {
        return Err(anyhow!("当前画布没有可修改的刺绣文档"));
    }
    if req.instruction.trim().is_empty() {
        return Err(anyhow!("请输入希望修改的内容"));
    }

    let mut doc = Document::from_svg(&req.svg, &req.name, None).context("无法解析当前刺绣 SVG")?;
    doc.settings.hoop = req.hoop;
    if let Some(fab) = Fabric::by_id(&req.fabric) {
        doc.settings.fabric = fab.id.to_string();
    }
    doc.settings.cloth = req.cloth;
    // Physical 40wt thread diameter is ~0.40 mm; default minimum stitch floor 0.5 mm
    // prevents needle-hole stacking, thread breaks, and fabric tearing.
    doc.settings.min_stitch_mm = doc.settings.min_stitch_mm.max(0.5);
    let _ = doc.sync();

    let before_design = route::plan_design_optimized(&doc, 14.0);
    let before_report = DesignReport::analyze(&doc, &before_design);
    let metrics_before = before_report.summary_json();

    // Build visual context sheets for the conversational digitizer.
    let cur_stitch_png = render_stitch_diagnostic_png(&doc, &before_design, 640, false, false)?;
    let density_png = render_stitch_diagnostic_png(&doc, &before_design, 680, true, true)?;
    let som_png = render_som_artwork_png(&doc, &before_report, 640)?;

    let primary_sheet = if let Some(ref raw) = req.raw_bytes {
        if let Ok(ref_png) = normalize_image_to_png(raw, 640) {
            compose_side_by_side_png(&ref_png, &cur_stitch_png, 520).unwrap_or(cur_stitch_png)
        } else {
            cur_stitch_png
        }
    } else {
        cur_stitch_png
    };
    let diag_sheet = compose_side_by_side_png(&som_png, &density_png, 520).unwrap_or(density_png);

    let history_text = if req.history.is_empty() {
        "none".to_string()
    } else {
        req.history
            .iter()
            .rev()
            .take(6)
            .rev()
            .map(|(role, text)| format!("[{role}]: {text}"))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let context_json = before_report.prompt_context_json(&doc);
    let user_prompt = format!(
        "=== USER REQUEST ===\n{}\n\n\
         === RECENT CONVERSATION ===\n{}\n\n\
         === CURRENT DOCUMENT & PHYSICAL DIAGNOSTICS ===\n{}\n\n\
         Image 1: Reference (if provided) & Current Stitch Preview.\n\
         Image 2: Left = Set-of-Mark object indices (`idx`), Right = Density Heatmap & Magenta Trim Hotspots.\n\n\
         {CRAFT_OPS_SCHEMA_DESC}",
        req.instruction.trim(),
        history_text,
        serde_json::to_string(&context_json).unwrap_or_default(),
    );

    let system_prompt = format!("{CRAFT_PLAYBOOK}\n\n{REFINE_SYSTEM_PLAYBOOK}");
    let reply = llm::vision_chat_json(
        &req.ai,
        &system_prompt,
        &user_prompt,
        &[
            VisionImage {
                mime: "image/png",
                bytes: &primary_sheet,
            },
            VisionImage {
                mime: "image/png",
                bytes: &diag_sheet,
            },
        ],
        1600,
    )
    .context("AI 对话改稿调用失败")?;

    let mut reply_zh = reply
        .get("reply_zh")
        .or_else(|| reply.get("assessment_zh"))
        .and_then(Value::as_str)
        .unwrap_or("已按你的要求完成刺绣工艺调整。")
        .trim()
        .to_string();
    let ops_arr = reply
        .get("ops")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let user_wants_low_trims = reply
        .get("target_single_digit_trims")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || req.instruction.contains("剪线")
        || req.instruction.contains("个位")
        || req.instruction.contains("跳线")
        || req.instruction.contains("碎");

    let mut trial_doc = doc.clone();
    let apply_summary = ops::apply_ops(&mut trial_doc, &ops_arr);

    // Always run zero-trim route polish after user edits so trims stay as low as physically possible.
    let (mut final_design, route_note) =
        route::polish_zero_trim_routes(&mut trial_doc, user_wants_low_trims, req.machine_class);
    let mut after_report = DesignReport::analyze(&trial_doc, &final_design);

    // Safety guardrail: prevent catastrophic zero-stitch or severe error regressions,
    // while honoring explicit user requests (e.g., adding a border naturally adds stitches).
    let accepted = if after_report.stitches < 50 && before_report.stitches >= 50 {
        reply_zh = format!("{reply_zh}（检测到修改后针迹异常缺失，已自动保留上一版）");
        final_design = before_design;
        after_report = before_report;
        false
    } else if after_report.error_count > before_report.error_count + 2 {
        reply_zh = format!("{reply_zh}（检测到修改引入严重工艺错误，已自动保留上一版）");
        final_design = before_design;
        after_report = before_report;
        false
    } else {
        doc = trial_doc;
        true
    };

    let final_svg = doc.to_svg().context("序列化修改后的 SVG 失败")?;
    let final_preview_png = render_stitch_diagnostic_png(&doc, &final_design, 1100, false, false)?;
    let density_preview_png = render_stitch_diagnostic_png(&doc, &final_design, 900, true, true)?;

    Ok(RefineResult {
        svg: final_svg,
        reply_zh,
        op_logs: apply_summary.logs,
        route_note,
        accepted,
        metrics_before,
        metrics_after: after_report.summary_json(),
        final_preview_png,
        density_preview_png,
        elapsed_ms: t_start.elapsed().as_millis() as u64,
    })
}

fn run_stage1_intake(
    req: &AutoDigitizeRequest,
    ref_png: &[u8],
    target_width_mm: f64,
    target_height_mm: f64,
) -> Result<(IntakeDecision, Vec<ClarifyQuestion>)> {
    let intake_user = format!(
        "Target embroidery job:\n- Target size: {target_width_mm:.1} × {target_height_mm:.1} mm (Hoop: {:.0} × {:.0} mm)\n- Fabric preset: {}\n- Machine: {}\n- Trim goal: {}\n- Extra user request: {}\n\nInspect the attached target image carefully and decide:\n1. Whether AI purification is truly needed or should be SKIPPED (`none`) to preserve clean geometry.\n2. Which of the 3 clean core engines (`preview` | `layered` | `streamline`), color count (2-7), cleanup level, and outer border policy fit this artwork best.\n3. ONLY emit 0–2 `clarify_questions` if there is a GENUINE subjective aesthetic preference or bare-cloth speckle vs single-digit-trim trade-off that the user should decide (leave `clarify_questions: []` when the best choice is obvious!).\n\n{INTAKE_SCHEMA_DESC}",
        req.hoop.0,
        req.hoop.1,
        req.fabric,
        req.machine.as_deref().unwrap_or("generic"),
        req.trim_goal.as_str(),
        if req.user_notes.trim().is_empty() {
            "none (maximize visual fidelity while keeping trims in single digits <= 9 wherever physically possible)"
        } else {
            req.user_notes.trim()
        },
    );
    let intake_json = llm::vision_chat_json(
        &req.ai,
        INTAKE_PLAYBOOK,
        &intake_user,
        &[VisionImage {
            mime: "image/png",
            bytes: ref_png,
        }],
        1100,
    )
    .context("Stage 1 视觉审稿失败")?;
    let intake = IntakeDecision::from_json(&intake_json);
    let questions = parse_clarify_questions(&intake_json);
    Ok((intake, questions))
}

fn parse_clarify_questions(v: &Value) -> Vec<ClarifyQuestion> {
    let Some(arr) = v.get("clarify_questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(2) {
        let Some(key) = item.get("key").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(key, "texture_style" | "outer_border" | "trim_vs_detail") {
            continue;
        }
        let title_zh = item
            .get("title_zh")
            .and_then(Value::as_str)
            .unwrap_or("风格偏好")
            .trim()
            .to_string();
        let reason_zh = item
            .get("reason_zh")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut options = Vec::new();
        if let Some(opts) = item.get("options").and_then(Value::as_array) {
            for o in opts.iter().take(3) {
                let Some(val) = o.get("value").and_then(Value::as_str) else {
                    continue;
                };
                let label_zh = o
                    .get("label_zh")
                    .and_then(Value::as_str)
                    .unwrap_or(val)
                    .trim()
                    .to_string();
                let desc_zh = o
                    .get("desc_zh")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let recommended = o.get("recommended").and_then(Value::as_bool).unwrap_or(false);
                options.push(ClarifyOption {
                    value: val.trim().to_string(),
                    label_zh,
                    desc_zh,
                    recommended,
                });
            }
        }
        if options.len() >= 2 {
            if !options.iter().any(|o| o.recommended) {
                options[0].recommended = true;
            }
            out.push(ClarifyQuestion {
                key: key.to_string(),
                title_zh,
                reason_zh,
                options,
            });
        }
    }
    out
}

fn apply_user_choices(
    intake: &mut IntakeDecision,
    trim_goal: &mut TrimGoal,
    choices: &BTreeMap<String, String>,
) {
    if let Some(style) = choices.get("texture_style") {
        match style.to_ascii_lowercase().as_str() {
            "flat" | "preview" | "emblem" => {
                intake.base_strategy = TraceMode::Preview;
                intake.base_reason_zh = "按用户偏好采用平整商业精绣质感".to_string();
            }
            "layered" | "silk" | "botanical" => {
                intake.base_strategy = TraceMode::Layered;
                intake.base_reason_zh = "按用户偏好采用自然叠绣层次质感".to_string();
            }
            "streamline" | "needle_painting" | "painterly" => {
                intake.base_strategy = TraceMode::Streamline;
                intake.base_reason_zh = "按用户偏好采用流线手工针绘质感".to_string();
            }
            _ => {}
        }
    }
    if let Some(border) = choices.get("outer_border") {
        match border.to_ascii_lowercase().as_str() {
            "none" | "false" | "off" | "natural" => {
                intake.wants_outer_border = false;
                intake.border_reason_zh = "按用户选择保留自然无包边轮廓".to_string();
            }
            "satin_border" | "true" | "on" | "border" | "patch" => {
                intake.wants_outer_border = true;
                if intake.border_width_mm < 1.4 {
                    intake.border_width_mm = 1.8;
                }
                intake.border_reason_zh = "按用户选择添加立体平包针外包边".to_string();
            }
            _ => {}
        }
    }
    if let Some(td) = choices.get("trim_vs_detail") {
        match td.to_ascii_lowercase().as_str() {
            "single_digit" | "low_trim" | "clean" => {
                *trim_goal = TrimGoal::SingleDigit;
                intake.cleanup = CleanupLevel::SimplifySpeckles;
            }
            "preserve_detail" | "fidelity" | "detail" => {
                *trim_goal = TrimGoal::PreserveDetail;
                intake.cleanup = CleanupLevel::PreserveFine;
            }
            "balanced" => {
                *trim_goal = TrimGoal::Balanced;
                intake.cleanup = CleanupLevel::Balanced;
            }
            _ => {}
        }
    }
}

fn style_label_for_user(m: TraceMode) -> &'static str {
    match m {
        TraceMode::Preview | TraceMode::Regions | TraceMode::Directional | TraceMode::Contour => {
            "商业平整精绣"
        }
        TraceMode::Layered => "自然层次叠绣",
        TraceMode::Streamline => "丝线流线针绘",
    }
}

/// Detect foreground bounding box; if uniform background margin shrinks the
/// actual subject below 86% of canvas width/height, tight-crop to the subject
/// with a 4% breathing border so `target_width_mm` sizes the real artwork.
/// Estimate what fraction of the source image's foreground area is covered by
/// the traced `Document`'s shapes (union-rasterized so overlapping layers never
/// double-count). Used as a fast deterministic safety gate to catch strategies
/// like `layered` dropping fragmented brush-stroke / woodcut artwork.
fn estimate_foreground_coverage(
    source_bytes: &[u8],
    doc: &Document,
    target_width_mm: f64,
) -> Option<f64> {
    let img = Image::decode(source_bytes).ok()?;
    let (w, h) = img.size();
    let (wu, hu) = (w as usize, h as usize);
    if wu < 16 || hu < 16 || doc.shapes.is_empty() {
        return None;
    }
    let fg = crate::digitizing::detect_foreground_mask(wu, hu, img.rgba());
    let fg_pixels = fg.iter().filter(|&&b| b).count();
    if fg_pixels < 16 {
        return None;
    }
    let mm_per_px = target_width_mm / wu as f64;
    let src_fg_area_mm2 = fg_pixels as f64 * mm_per_px * mm_per_px;
    if src_fg_area_mm2 <= 1.0 {
        return None;
    }

    // Compute union bounding box of all non-skip shapes in doc (1/10 mm units).
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for s in &doc.shapes {
        if s.params.kind == Some(crate::params::Kind::Skip) {
            continue;
        }
        match &s.geometry {
            crate::svg::Geometry::Fill { rings, .. } => {
                for p in rings.iter().flatten() {
                    min_x = min_x.min(p.x);
                    max_x = max_x.max(p.x);
                    min_y = min_y.min(p.y);
                    max_y = max_y.max(p.y);
                }
            }
            crate::svg::Geometry::Stroke { lines, .. } => {
                for p in lines.iter().flat_map(|(l, _)| l) {
                    min_x = min_x.min(p.x);
                    max_x = max_x.max(p.x);
                    min_y = min_y.min(p.y);
                    max_y = max_y.max(p.y);
                }
            }
        }
    }
    if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
        return Some(0.0);
    }

    let doc_w_mm = (max_x - min_x) / 10.0;
    let doc_h_mm = (max_y - min_y) / 10.0;
    let pad_mm = 1.0;
    let vb_w = doc_w_mm + 2.0 * pad_mm;
    let vb_h = doc_h_mm + 2.0 * pad_mm;
    let scale = (160.0 / vb_w.max(vb_h)).clamp(0.5, 8.0);
    let pw = ((vb_w * scale).ceil() as u32).clamp(16, 256);
    let ph = ((vb_h * scale).ceil() as u32).clamp(16, 256);

    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{pw}" height="{ph}" viewBox="{:.3} {:.3} {:.3} {:.3}">"##,
        min_x / 10.0 - pad_mm,
        min_y / 10.0 - pad_mm,
        vb_w,
        vb_h
    );
    for s in &doc.shapes {
        if s.params.kind == Some(crate::params::Kind::Skip) {
            continue;
        }
        match &s.geometry {
            crate::svg::Geometry::Fill { rings, rule } => {
                let mut d = String::new();
                for r in rings {
                    if r.len() < 3 {
                        continue;
                    }
                    let _ = std::fmt::Write::write_fmt(
                        &mut d,
                        format_args!("M{:.2},{:.2}", r[0].x / 10.0, r[0].y / 10.0),
                    );
                    for p in &r[1..] {
                        let _ = std::fmt::Write::write_fmt(
                            &mut d,
                            format_args!(" L{:.2},{:.2}", p.x / 10.0, p.y / 10.0),
                        );
                    }
                    d.push('Z');
                }
                if !d.is_empty() {
                    let fr = match rule {
                        crate::geom::FillRule::EvenOdd => "evenodd",
                        crate::geom::FillRule::NonZero => "nonzero",
                    };
                    let _ = std::fmt::Write::write_fmt(
                        &mut svg,
                        format_args!(r##"<path d="{d}" fill="#000" fill-rule="{fr}"/>"##),
                    );
                }
            }
            crate::svg::Geometry::Stroke { lines, width } => {
                let mut d = String::new();
                for (pts, closed) in lines {
                    if pts.len() < 2 {
                        continue;
                    }
                    let _ = std::fmt::Write::write_fmt(
                        &mut d,
                        format_args!("M{:.2},{:.2}", pts[0].x / 10.0, pts[0].y / 10.0),
                    );
                    for p in &pts[1..] {
                        let _ = std::fmt::Write::write_fmt(
                            &mut d,
                            format_args!(" L{:.2},{:.2}", p.x / 10.0, p.y / 10.0),
                        );
                    }
                    if *closed {
                        d.push('Z');
                    }
                }
                if !d.is_empty() {
                    let sw = s.params.width.unwrap_or(*width / 10.0).clamp(0.6, 5.0);
                    let _ = std::fmt::Write::write_fmt(
                        &mut svg,
                        format_args!(
                            r##"<path d="{d}" fill="none" stroke="#000" stroke-width="{sw:.2}" stroke-linecap="round" stroke-linejoin="round"/>"##
                        ),
                    );
                }
            }
        }
    }
    svg.push_str("</svg>");

    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(&svg, &opt).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(pw, ph)?;
    let sx = pw as f32 / tree.size().width();
    let sy = ph as f32 / tree.size().height();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );
    let covered_px = pixmap
        .data()
        .chunks_exact(4)
        .filter(|px| px[3] >= 64)
        .count();
    let px_area_mm2 = (vb_w / pw as f64) * (vb_h / ph as f64);
    let doc_covered_mm2 = covered_px as f64 * px_area_mm2;
    Some((doc_covered_mm2 / src_fg_area_mm2).clamp(0.0, 2.0))
}

fn tight_crop_foreground_if_padded(raw_bytes: &[u8], raw_mime: &str) -> (Vec<u8>, String, bool) {
    let Ok(img) = Image::decode(raw_bytes) else {
        return (Vec::new(), raw_mime.to_string(), false);
    };
    let (w, h) = img.size();
    let (wu, hu) = (w as usize, h as usize);
    if wu < 32 || hu < 32 {
        return (Vec::new(), raw_mime.to_string(), false);
    }
    let rgba = img.rgba();
    let fg = crate::digitizing::detect_foreground_mask(wu, hu, rgba);
    let mut min_x = wu;
    let mut max_x = 0usize;
    let mut min_y = hu;
    let mut max_y = 0usize;
    let mut any = false;
    for y in 0..hu {
        let row = y * wu;
        for x in 0..wu {
            if fg[row + x] {
                any = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if !any || max_x <= min_x + 8 || max_y <= min_y + 8 {
        return (Vec::new(), raw_mime.to_string(), false);
    }
    let fw = max_x - min_x + 1;
    let fh = max_y - min_y + 1;
    // Skip cropping if subject already fills >= 88% of both dimensions.
    if fw * 100 >= wu * 88 && fh * 100 >= hu * 88 {
        return (Vec::new(), raw_mime.to_string(), false);
    }
    let pad = (fw.max(fh) / 25).clamp(4, 24);
    let x0 = min_x.saturating_sub(pad);
    let y0 = min_y.saturating_sub(pad);
    let x1 = (max_x + pad).min(wu - 1);
    let y1 = (max_y + pad).min(hu - 1);
    let cw = (x1 - x0 + 1) as u32;
    let ch = (y1 - y0 + 1) as u32;
    let mut premul = Vec::with_capacity((cw * ch * 4) as usize);
    for y in y0..=y1 {
        let row = y * wu;
        for x in x0..=x1 {
            let i = (row + x) * 4;
            let a = rgba[i + 3] as u16;
            if a == 255 {
                premul.extend_from_slice(&rgba[i..i + 4]);
            } else if a == 0 {
                premul.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                premul.push(((rgba[i] as u16 * a + 127) / 255) as u8);
                premul.push(((rgba[i + 1] as u16 * a + 127) / 255) as u8);
                premul.push(((rgba[i + 2] as u16 * a + 127) / 255) as u8);
                premul.push(rgba[i + 3]);
            }
        }
    }
    let Some(size) = resvg::tiny_skia::IntSize::from_wh(cw, ch) else {
        return (Vec::new(), raw_mime.to_string(), false);
    };
    let Some(pm) = resvg::tiny_skia::Pixmap::from_vec(premul, size) else {
        return (Vec::new(), raw_mime.to_string(), false);
    };
    match pm.encode_png() {
        Ok(png) => (png, "image/png".to_string(), true),
        Err(_) => (Vec::new(), raw_mime.to_string(), false),
    }
}

fn apply_document_target_settings(doc: &mut Document, req: &AutoDigitizeRequest) {
    if let Some(m_id) = req.machine.as_deref().filter(|s| !s.trim().is_empty())
        && let Some(profile) = builtin().iter().find(|p| p.id == m_id)
    {
        profile.apply(&mut doc.settings, false);
    }
    doc.settings.hoop = req.hoop;
    if let Some(fab) = Fabric::by_id(&req.fabric) {
        doc.settings.fabric = fab.id.to_string();
    }
    doc.settings.cloth = req.cloth;
    // Physical 40wt thread diameter is ~0.40 mm; default minimum stitch floor 0.5 mm
    // prevents needle-hole stacking, thread breaks, and fabric tearing.
    doc.settings.min_stitch_mm = doc.settings.min_stitch_mm.max(0.5);
    let _ = doc.sync();
}

fn trace_mode_id(m: TraceMode) -> &'static str {
    match m {
        TraceMode::Preview => "preview",
        TraceMode::Regions => "regions",
        TraceMode::Directional => "directional",
        TraceMode::Contour => "contour",
        TraceMode::Layered => "layered",
        TraceMode::Streamline => "streamline",
    }
}

fn trace_mode_label_zh(m: TraceMode) -> &'static str {
    match m {
        TraceMode::Preview => "精准矢量描摹",
        TraceMode::Regions => "自由色块分层",
        TraceMode::Directional => "定向榻榻米",
        TraceMode::Contour => "轮廓榻榻米+包边",
        TraceMode::Layered => "自然叠绣（距离场）",
        TraceMode::Streamline => "流线针绘（方向场）",
    }
}

// ---------------------------------------------------------------------------
// Cleaned Blueprint Cache Helpers (shared with ~/Documents/ZigZag/提纯库/)
// ---------------------------------------------------------------------------

fn cleaned_library_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Documents").join("ZigZag").join("提纯库")
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn load_cached_purified(raw_hash: &str) -> Option<Vec<u8>> {
    let dir = cleaned_library_dir();
    let idx_bytes = std::fs::read(dir.join("index.json")).ok()?;
    let map: BTreeMap<String, String> = serde_json::from_slice(&idx_bytes).ok()?;
    let rel = map.get(raw_hash)?;
    std::fs::read(dir.join(rel)).ok()
}

fn save_cached_purified(stem: &str, raw_hash: &str, png_bytes: &[u8]) {
    let dir = cleaned_library_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let safe: String = stem
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    let base = if safe.is_empty() {
        format!("auto_{}", &raw_hash[..8.min(raw_hash.len())])
    } else if safe.ends_with("_clean") {
        safe
    } else {
        format!("{safe}_clean")
    };
    let short_hash = &raw_hash[..8.min(raw_hash.len())];
    let mut png_name = format!("{base}.png");
    // Never overwrite an existing library file with a different raw image hash
    // (protects pre-existing `*_clean.png` user assets in ~/Documents/ZigZag/提纯库/).
    if dir.join(&png_name).exists() {
        png_name = format!("{base}_{short_hash}.png");
    }
    if std::fs::write(dir.join(&png_name), png_bytes).is_ok() {
        let idx_path = dir.join("index.json");
        let mut map: BTreeMap<String, String> = std::fs::read(&idx_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        map.insert(raw_hash.to_string(), png_name);
        if let Ok(json) = serde_json::to_vec_pretty(&map) {
            let _ = std::fs::write(idx_path, json);
        }
    }
}
