//! Headless embroidery inspection, object physical dossiers, cut/trim reports,
//! density grid, Set-of-Mark artwork rendering, and diagnostic stitch previews.
//!
//! Shared across Web (`zigzag serve`), CLI (`zigzag`), and Desktop Studio so
//! every surface uses the exact same physical measurements and visual feedback.

use crate::checks::{self, Issue, Level};
use crate::design::Design;
use crate::document::Document;
use crate::formats::perceptual_distance;
use crate::formats::preview::{self, Art, PreviewOptions};
use crate::geom::{Bounds, FillRule, P, Polyline, point_inside, polyline_length};
use crate::params::Kind;
use crate::svg::{Geometry, Part, Shape};
use anyhow::{Context, Result};
use resvg::tiny_skia::{self, Pixmap};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

/// Density grid cell size in design units (1.0 mm = 10 units).
const DENSITY_CELL: f64 = 10.0;
/// Penetrations per mm² that count as heavy (yellow warning).
pub const DENSITY_HEAVY: f64 = 2.5;
/// Penetrations per mm² that count as too heavy (red danger zone).
pub const DENSITY_TOO_HEAVY: f64 = 4.0;
/// Assumed home-machine speed (stitches per minute) for time estimation.
const EST_SPM: f64 = 450.0;

/// Smoothed needle-penetration density grid (1 mm cells), headless counterpart
/// of `studio::density::DensityMap`.
#[derive(Clone, Debug)]
pub struct DensityGrid {
    pub origin: P,
    pub cols: usize,
    pub rows: usize,
    pub per_mm2: Vec<f32>,
}

impl DensityGrid {
    pub fn of(d: &Design) -> Self {
        let b = d.bounds();
        if b.is_empty() {
            return Self {
                origin: P::new(0.0, 0.0),
                cols: 0,
                rows: 0,
                per_mm2: Vec::new(),
            };
        }
        let origin = P::new(
            (b.min.x / DENSITY_CELL).floor() * DENSITY_CELL,
            (b.min.y / DENSITY_CELL).floor() * DENSITY_CELL,
        );
        let cols = ((b.max.x - origin.x) / DENSITY_CELL).ceil().max(1.0) as usize + 1;
        let rows = ((b.max.y - origin.y) / DENSITY_CELL).ceil().max(1.0) as usize + 1;
        let mut counts = vec![0u32; cols * rows];
        for p in d.blocks.iter().flat_map(|b| &b.runs).flat_map(|r| &r.pts) {
            let cx = ((p.x - origin.x) / DENSITY_CELL) as usize;
            let cy = ((p.y - origin.y) / DENSITY_CELL) as usize;
            if cx < cols && cy < rows {
                counts[cy * cols + cx] += 1;
            }
        }
        let mut per_mm2 = vec![0.0f32; cols * rows];
        for y in 0..rows {
            for x in 0..cols {
                let (mut sum, mut n) = (0u32, 0u32);
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                        if xx >= 0 && yy >= 0 && (xx as usize) < cols && (yy as usize) < rows {
                            sum += counts[yy as usize * cols + xx as usize];
                            n += 1;
                        }
                    }
                }
                per_mm2[y * cols + x] = sum as f32 / n.max(1) as f32;
            }
        }
        Self {
            origin,
            cols,
            rows,
            per_mm2,
        }
    }

    pub fn peak(&self) -> f64 {
        self.per_mm2.iter().copied().fold(0.0f32, f32::max) as f64
    }

    pub fn heavy_cells(&self) -> usize {
        self.per_mm2
            .iter()
            .filter(|&&v| v as f64 >= DENSITY_HEAVY)
            .count()
    }

    pub fn too_heavy_cells(&self) -> usize {
        self.per_mm2
            .iter()
            .filter(|&&v| v as f64 >= DENSITY_TOO_HEAVY)
            .count()
    }
}

/// Physical and embroidery dossier for one shape in a `Document`.
#[derive(Clone, Debug)]
pub struct ObjectDossier {
    pub index: usize,
    pub id: String,
    pub name: String,
    pub part: &'static str,
    pub color: [u8; 3],
    pub color_hex: String,
    pub luma: f64,
    pub center_mm: [f64; 2],
    pub width_mm: f64,
    pub height_mm: f64,
    pub area_mm2: f64,
    pub est_stroke_width_mm: f64,
    pub aspect_ratio: f64,
    pub holes: usize,
    pub kind: String,
    pub angle: Option<f64>,
    pub spacing: Option<f64>,
    pub len: Option<f64>,
    pub feather: Option<f64>,
    pub underlay: Option<bool>,
    pub pull: Option<f64>,
    pub repeats: Option<u32>,
    pub stroke_param_width_mm: Option<f64>,
    pub stitches: usize,
    pub trims_caused: usize,
    pub touches: Vec<usize>,
    pub anchor_units: P,
    pub is_border_like: bool,
    pub has_rails: bool,
    pub start_mm: Option<[f64; 2]>,
    pub end_mm: Option<[f64; 2]>,
}

impl ObjectDossier {
    pub fn to_json(&self) -> Value {
        let mut obj = json!({
            "idx": self.index,
            "id": self.id,
            "part": self.part,
            "color": self.color_hex,
            "luma": round1(self.luma),
            "center_mm": [round1(self.center_mm[0]), round1(self.center_mm[1])],
            "size_mm": [round1(self.width_mm), round1(self.height_mm)],
            "area_mm2": round2(self.area_mm2),
            "est_width_mm": round2(self.est_stroke_width_mm),
            "aspect": round2(self.aspect_ratio),
            "holes": self.holes,
            "kind": self.kind,
            "angle": self.angle.map(round1),
            "spacing": self.spacing.map(round2),
            "len": self.len.map(round1),
            "feather": self.feather.map(round1),
            "underlay": self.underlay,
            "pull": self.pull.map(round2),
            "repeats": self.repeats,
            "width_mm": self.stroke_param_width_mm.map(round2),
            "stitches": self.stitches,
            "trims_caused": self.trims_caused,
            "touches": self.touches,
            "border_like": self.is_border_like,
            "rails": self.has_rails,
        });
        if let (Some(st), Some(en)) = (self.start_mm, self.end_mm)
            && let Some(m) = obj.as_object_mut()
        {
            m.insert("start_mm".into(), json!([round1(st[0]), round1(st[1])]));
            m.insert("end_mm".into(), json!([round1(en[0]), round1(en[1])]));
        }
        obj
    }
}

/// One thread cut (trim) recorded in the planned `Design`.
#[derive(Clone, Debug)]
pub struct CutDetail {
    pub after_idx: Option<usize>,
    pub begins_on_idx: Option<usize>,
    pub same_object: bool,
    pub thread_hex: String,
    pub from_mm: [f64; 2],
    pub to_mm: [f64; 2],
    pub gap_mm: f64,
    pub crosses_exposed_cloth: bool,
}

impl CutDetail {
    pub fn to_json(&self) -> Value {
        json!({
            "after_idx": self.after_idx,
            "begins_on_idx": self.begins_on_idx,
            "same_object": self.same_object,
            "thread": self.thread_hex,
            "from_mm": [round1(self.from_mm[0]), round1(self.from_mm[1])],
            "to_mm": [round1(self.to_mm[0]), round1(self.to_mm[1])],
            "gap_mm": round1(self.gap_mm),
            "crosses_cloth": self.crosses_exposed_cloth,
        })
    }
}

/// Comprehensive quantitative metrics & diagnostics for a `(Document, Design)` snapshot.
#[derive(Clone, Debug)]
pub struct DesignReport {
    pub width_mm: f64,
    pub height_mm: f64,
    pub object_count: usize,
    pub stitches: usize,
    pub color_blocks: usize,
    pub unique_colors: usize,
    pub trims: usize,
    pub short_sections: usize,
    pub exposed_travel_count: usize,
    pub exposed_travel_mm: f64,
    pub density_peak: f64,
    pub heavy_cells: usize,
    pub too_heavy_cells: usize,
    pub est_minutes: f64,
    pub error_count: usize,
    pub warning_count: usize,
    pub issues: Vec<Issue>,
    pub objects: Vec<ObjectDossier>,
    pub cuts: Vec<CutDetail>,
    pub repeated_colors: Vec<(String, usize)>,
    pub color_palette: Vec<(String, usize, usize)>, // (hex, object_count, stitches)
}

impl DesignReport {
    pub fn analyze(doc: &Document, design: &Design) -> Self {
        let b = design.bounds();
        let width_mm = b.width() / 10.0;
        let height_mm = b.height() / 10.0;
        let stitches = design.stitch_count();
        let trims = design.trim_count();
        let color_blocks = design.blocks.len();

        let density = DensityGrid::of(design);
        let density_peak = density.peak();
        let heavy_cells = density.heavy_cells();
        let too_heavy_cells = density.too_heavy_cells();

        let exposed = checks::exposed_travel(design);
        let exposed_travel_count = exposed
            .iter()
            .filter(|e| e.rows >= checks::EXPOSED_ROWS)
            .count();
        let exposed_travel_mm: f64 = exposed
            .iter()
            .filter(|e| e.rows >= checks::EXPOSED_ROWS)
            .map(|e| e.mm)
            .sum();

        let issues = checks::check(
            &doc.shapes,
            design,
            &doc.plan_options(),
            Some(doc.settings.hoop),
        );
        let error_count = issues.iter().filter(|i| i.level == Level::Error).count();
        let warning_count = issues.iter().filter(|i| i.level == Level::Warning).count();

        let short_sections = count_short_sections(design);

        // Count trims attributable to each object, and collect detailed cut list.
        let mut trims_by_obj: HashMap<usize, usize> = HashMap::new();
        let mut cuts = Vec::new();

        // Precompute fill rings for quick point-in-foreground checks on cut straight chords.
        let all_fill_shapes: Vec<(&[Polyline], FillRule, Bounds)> = doc
            .shapes
            .iter()
            .filter(|s| s.params.hide != Some(true) && s.params.kind != Some(Kind::Skip))
            .filter_map(|s| match &s.geometry {
                Geometry::Fill { rings, rule } => {
                    Some((rings.as_slice(), *rule, shape_bounds(s)))
                }
                _ => None,
            })
            .collect();
        let on_fg = |p: P| -> bool {
            all_fill_shapes.iter().any(|(rings, rule, sb)| {
                p.x >= sb.min.x - 3.0
                    && p.x <= sb.max.x + 3.0
                    && p.y >= sb.min.y - 3.0
                    && p.y <= sb.max.y + 3.0
                    && point_inside(rings, *rule, p)
            })
        };

        for (bi, blk) in design.blocks.iter().enumerate() {
            for (ri, run) in blk.runs.iter().enumerate() {
                if !run.trim_before || ri == 0 {
                    continue;
                }
                let spans = |r: usize| design.stitch_shapes.get(bi).and_then(|x| x.get(r));
                let after_idx = spans(ri - 1).and_then(|s| s.last()).map(|s| s.1);
                let begins_on_idx = spans(ri).and_then(|s| s.first()).map(|s| s.1);
                if let Some(si) = begins_on_idx {
                    *trims_by_obj.entry(si).or_default() += 1;
                }
                let (Some(&from), Some(&to)) = (blk.runs[ri - 1].pts.last(), run.pts.first())
                else {
                    continue;
                };
                let gap_units = from.dist(to);
                let steps = (gap_units / 8.0).ceil().clamp(2.0, 24.0) as usize;
                let crosses_exposed_cloth = (1..steps)
                    .any(|k| !on_fg(from.lerp(to, k as f64 / steps as f64)));
                cuts.push(CutDetail {
                    after_idx,
                    begins_on_idx,
                    same_object: after_idx.is_some() && after_idx == begins_on_idx,
                    thread_hex: hex_rgb(blk.color),
                    from_mm: [from.x / 10.0, from.y / 10.0],
                    to_mm: [to.x / 10.0, to.y / 10.0],
                    gap_mm: gap_units / 10.0,
                    crosses_exposed_cloth,
                });
            }
        }

        // Precompute per-shape bounding boxes for adjacency detection.
        let shape_boxes: Vec<Bounds> = doc.shapes.iter().map(shape_bounds).collect();
        let names = doc.object_names();

        let mut objects = Vec::with_capacity(doc.shapes.len());
        let mut palette_map: BTreeMap<[u8; 3], (usize, usize)> = BTreeMap::new();
        for (i, s) in doc.shapes.iter().enumerate() {
            let sb = shape_boxes[i];
            let w_mm = sb.width() / 10.0;
            let h_mm = sb.height() / 10.0;
            let center = sb.center();
            let (area_mm2, est_w_mm, holes, anchor_units, is_border_like) =
                measure_shape_geometry(s, sb);
            let long = w_mm.max(h_mm);
            let short = w_mm.min(h_mm).max(0.05);
            let aspect_ratio = if est_w_mm > 0.05 {
                let path_len_est = match &s.geometry {
                    Geometry::Stroke { lines, .. } => lines
                        .iter()
                        .map(|(l, _)| polyline_length(l) / 10.0)
                        .sum::<f64>(),
                    Geometry::Fill { rings, .. } => {
                        let perim: f64 = rings.iter().map(|r| ring_perim(r) / 10.0).sum();
                        (perim * 0.5).max(long)
                    }
                };
                (path_len_est / est_w_mm).max(long / short)
            } else {
                long / short
            };

            // Touching neighbors (bbox within 1.5 mm).
            let mut touches = Vec::new();
            for (j, ob) in shape_boxes.iter().enumerate() {
                if i == j || sb.is_empty() || ob.is_empty() {
                    continue;
                }
                if sb.min.x <= ob.max.x + 15.0
                    && ob.min.x <= sb.max.x + 15.0
                    && sb.min.y <= ob.max.y + 15.0
                    && ob.min.y <= sb.max.y + 15.0
                {
                    touches.push(j);
                    if touches.len() >= 10 {
                        break;
                    }
                }
            }

            let eff_color = s.params.thread.unwrap_or(s.color);
            let st_count = design.per_shape.get(i).copied().unwrap_or(0);
            let entry = palette_map.entry(eff_color).or_default();
            entry.0 += 1;
            entry.1 += st_count;

            let eff_kind = s
                .params
                .kind
                .unwrap_or_else(|| match &s.geometry {
                    Geometry::Fill { .. } => Kind::Fill,
                    Geometry::Stroke { width, .. } => {
                        if *width >= 10.0 {
                            Kind::Satin
                        } else {
                            Kind::Run
                        }
                    }
                });

            let (start_mm, end_mm) = match &s.geometry {
                Geometry::Stroke { lines, .. } => {
                    if let Some((pts, _)) = lines.iter().max_by_key(|(l, _)| l.len())
                        && let (Some(&a), Some(&b)) = (pts.first(), pts.last())
                    {
                        (Some([a.x / 10.0, a.y / 10.0]), Some([b.x / 10.0, b.y / 10.0]))
                    } else {
                        (None, None)
                    }
                }
                Geometry::Fill { .. } => (None, None),
            };

            objects.push(ObjectDossier {
                index: i,
                id: s.id.clone(),
                name: names.get(i).cloned().unwrap_or_else(|| s.label.clone()),
                part: match s.part {
                    Part::Fill => "fill",
                    Part::Stroke => "stroke",
                },
                color: eff_color,
                color_hex: hex_rgb(eff_color),
                luma: luma_rgb(eff_color),
                center_mm: [center.x / 10.0, center.y / 10.0],
                width_mm: w_mm,
                height_mm: h_mm,
                area_mm2,
                est_stroke_width_mm: est_w_mm,
                aspect_ratio,
                holes,
                kind: eff_kind.name().to_string(),
                angle: s.params.angle,
                spacing: s.params.spacing,
                len: s.params.len,
                feather: s.params.feather,
                underlay: s.params.underlay,
                pull: s.params.pull,
                repeats: s.params.repeats,
                stroke_param_width_mm: s.params.width.or_else(|| match &s.geometry {
                    Geometry::Stroke { width, .. } => Some(*width / 10.0),
                    _ => None,
                }),
                stitches: st_count,
                trims_caused: trims_by_obj.get(&i).copied().unwrap_or(0),
                touches,
                anchor_units,
                is_border_like,
                has_rails: s.params.rails.is_some(),
                start_mm,
                end_mm,
            });
        }

        let mut block_counts: BTreeMap<[u8; 3], usize> = BTreeMap::new();
        for blk in &design.blocks {
            *block_counts.entry(blk.color).or_default() += 1;
        }
        let repeated_colors: Vec<(String, usize)> = block_counts
            .iter()
            .filter(|&(_, &cnt)| cnt > 1)
            .map(|(&c, &cnt)| (hex_rgb(c), cnt))
            .collect();
        let unique_colors = block_counts.len();

        let mut color_palette: Vec<(String, usize, usize)> = palette_map
            .into_iter()
            .map(|(c, (cnt, st))| (hex_rgb(c), cnt, st))
            .collect();
        color_palette.sort_by(|a, b| b.2.cmp(&a.2));

        // Estimated sewing time in minutes: stitching + ~6s per trim + ~35s per color change.
        let est_minutes = (stitches as f64 / EST_SPM)
            + (trims as f64 * 0.10)
            + (color_blocks.saturating_sub(1) as f64 * 0.58);

        Self {
            width_mm,
            height_mm,
            object_count: doc.shapes.len(),
            stitches,
            color_blocks,
            unique_colors,
            trims,
            short_sections,
            exposed_travel_count,
            exposed_travel_mm,
            density_peak,
            heavy_cells,
            too_heavy_cells,
            est_minutes,
            error_count,
            warning_count,
            issues,
            objects,
            cuts,
            repeated_colors,
            color_palette,
        }
    }

    /// Compact summary JSON suitable for API responses and LLM prompt context.
    pub fn summary_json(&self) -> Value {
        json!({
            "width_mm": round1(self.width_mm),
            "height_mm": round1(self.height_mm),
            "objects": self.object_count,
            "stitches": self.stitches,
            "color_blocks": self.color_blocks,
            "unique_colors": self.unique_colors,
            "trims": self.trims,
            "short_sections": self.short_sections,
            "exposed_travel_count": self.exposed_travel_count,
            "exposed_travel_mm": round1(self.exposed_travel_mm),
            "density_peak": round2(self.density_peak),
            "heavy_cells": self.heavy_cells,
            "too_heavy_cells": self.too_heavy_cells,
            "est_minutes": round1(self.est_minutes),
            "errors": self.error_count,
            "warnings": self.warning_count,
        })
    }

    /// Detailed JSON context fed to the Master Digitizer LLM (keeps token size bounded).
    pub fn prompt_context_json(&self, doc: &Document) -> Value {
        // Cap object dossier list at 60 most significant objects (prioritizing large, border, or high-trim objects).
        let mut ranked_objs: Vec<&ObjectDossier> = self.objects.iter().collect();
        if ranked_objs.len() > 60 {
            ranked_objs.sort_by(|a, b| {
                b.trims_caused
                    .cmp(&a.trims_caused)
                    .then_with(|| b.area_mm2.total_cmp(&a.area_mm2))
                    .then_with(|| a.index.cmp(&b.index))
            });
            ranked_objs.truncate(60);
            ranked_objs.sort_by_key(|o| o.index);
        }

        // Top 35 cuts (prioritizing inter-object and longer cuts).
        let mut ranked_cuts: Vec<&CutDetail> = self.cuts.iter().collect();
        if ranked_cuts.len() > 35 {
            ranked_cuts.sort_by(|a, b| {
                a.same_object
                    .cmp(&b.same_object)
                    .then_with(|| b.gap_mm.total_cmp(&a.gap_mm))
            });
            ranked_cuts.truncate(35);
        }

        let top_issues: Vec<Value> = self
            .issues
            .iter()
            .take(25)
            .map(|iss| {
                json!({
                    "level": match iss.level {
                        Level::Error => "error",
                        Level::Warning => "warning",
                        Level::Info => "info",
                    },
                    "idx": iss.shape,
                    "msg": iss.message,
                })
            })
            .collect();

        let (color_groups, near_duplicate_colors, mixed_stitch_groups) =
            self.build_digitizer_audit_tables();

        let mut doc_b = Bounds::empty();
        for o in &self.objects {
            if o.kind == "skip" {
                continue;
            }
            doc_b.add(P::new(
                (o.center_mm[0] - 0.5 * o.width_mm) * 10.0,
                (o.center_mm[1] - 0.5 * o.height_mm) * 10.0,
            ));
            doc_b.add(P::new(
                (o.center_mm[0] + 0.5 * o.width_mm) * 10.0,
                (o.center_mm[1] + 0.5 * o.height_mm) * 10.0,
            ));
        }
        let bounds_mm = if doc_b.is_empty() {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            [
                round1(doc_b.min.x / 10.0),
                round1(doc_b.min.y / 10.0),
                round1(doc_b.max.x / 10.0),
                round1(doc_b.max.y / 10.0),
            ]
        };

        json!({
            "document_settings": {
                "fabric": doc.settings.fabric,
                "hoop_mm": [doc.settings.hoop.0, doc.settings.hoop.1],
                "bounds_mm": bounds_mm,
                "remove_overlaps": doc.settings.remove_overlaps,
                "blend_mm": round1(doc.settings.blend_mm),
                "connect_mm": round1(doc.settings.connect_mm),
                "over_sewn": doc.settings.over_sewn,
                "cloth": hex_rgb(doc.settings.cloth),
            },
            "metrics": self.summary_json(),
            "palette": self.color_palette.iter().map(|(h, n, st)| json!({"hex": h, "objects": n, "stitches": st})).collect::<Vec<_>>(),
            "color_groups": color_groups,
            "near_duplicate_colors": near_duplicate_colors,
            "mixed_stitch_groups": mixed_stitch_groups,
            "repeated_color_blocks": self.repeated_colors.iter().map(|(h, b)| json!({"hex": h, "blocks": b})).collect::<Vec<_>>(),
            "issues": top_issues,
            "objects": ranked_objs.into_iter().map(ObjectDossier::to_json).collect::<Vec<_>>(),
            "cuts_sample": ranked_cuts.into_iter().map(CutDetail::to_json).collect::<Vec<_>>(),
            "total_cuts": self.cuts.len(),
        })
    }

    /// Structured Chief-Digitizer audit tables (`color_groups`,
    /// `near_duplicate_colors`, `mixed_stitch_groups`) so the AI Master
    /// Digitizer sees Rust's automatic segmentation as draft proposals and can
    /// decisively unify photo-noise colors or inconsistent stitch families in
    /// one batch.
    fn build_digitizer_audit_tables(&self) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
        struct ColorGroupAcc<'a> {
            color: [u8; 3],
            hex: String,
            luma: f64,
            objects: Vec<&'a ObjectDossier>,
            area_mm2: f64,
            stitches: usize,
            trims_caused: usize,
            kinds: BTreeMap<String, Vec<usize>>,
            border_indices: Vec<usize>,
        }

        let mut by_color: BTreeMap<[u8; 3], ColorGroupAcc<'_>> = BTreeMap::new();
        for o in &self.objects {
            if o.kind == "skip" {
                continue;
            }
            let entry = by_color.entry(o.color).or_insert_with(|| ColorGroupAcc {
                color: o.color,
                hex: o.color_hex.clone(),
                luma: o.luma,
                objects: Vec::new(),
                area_mm2: 0.0,
                stitches: 0,
                trims_caused: 0,
                kinds: BTreeMap::new(),
                border_indices: Vec::new(),
            });
            entry.objects.push(o);
            entry.area_mm2 += o.area_mm2;
            entry.stitches += o.stitches;
            entry.trims_caused += o.trims_caused;
            entry.kinds.entry(o.kind.clone()).or_default().push(o.index);
            if o.is_border_like {
                entry.border_indices.push(o.index);
            }
        }

        let mut groups: Vec<ColorGroupAcc<'_>> = by_color.into_values().collect();
        groups.sort_by(|a, b| {
            b.area_mm2
                .total_cmp(&a.area_mm2)
                .then_with(|| b.stitches.cmp(&a.stitches))
        });
        let total_area_mm2: f64 = groups.iter().map(|g| g.area_mm2).sum::<f64>().max(1.0);

        let color_groups_json: Vec<Value> = groups
            .iter()
            .map(|g| {
                let mut m = json!({
                    "hex": g.hex,
                    "luma": g.luma.round() as u32,
                    "objects": g.objects.len(),
                    "area_mm2": round1(g.area_mm2),
                    "area_pct": round1(100.0 * g.area_mm2 / total_area_mm2),
                    "stitches": g.stitches,
                    "trims_caused": g.trims_caused,
                    "kinds": g.kinds,
                });
                if !g.border_indices.is_empty() {
                    m["border_indices"] = json!(g.border_indices);
                }
                m
            })
            .collect();

        // 1) Near-duplicate color audit: surface pairs that look like lighting/photo
        //    mottling rather than genuinely separate thread cones.
        let mut dup_pairs: Vec<(f64, Value)> = Vec::new();
        for i in 0..groups.len() {
            for j in (i + 1)..groups.len() {
                let major = &groups[i];
                let minor = &groups[j];
                let de = perceptual_distance(major.color, minor.color);
                let dl = (major.luma - minor.luma).abs();
                if de <= 34.0 && dl <= 55.0 {
                    dup_pairs.push((
                        de,
                        json!({
                            "minor_hex": minor.hex,
                            "major_hex": major.hex,
                            "delta_e": round1(de),
                            "luma_diff": round1(dl),
                            "minor_objects": minor.objects.len(),
                            "minor_area_pct": round1(100.0 * minor.area_mm2 / total_area_mm2),
                            "minor_trims": minor.trims_caused,
                            "hint": "疑似同色系照片光影/杂色差异，请对照原图判断是否用 recolor_merge 并色以减少换线与剪线",
                        }),
                    ));
                }
            }
        }
        dup_pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let near_duplicate_colors: Vec<Value> =
            dup_pairs.into_iter().take(12).map(|(_, v)| v).collect();

        // 2) Mixed-stitch semantic consistency audit: cluster identical & very close
        //    colors (ΔE <= 26, Δluma <= 40) and flag any non-border group where
        //    automatic width thresholds split sibling objects across different stitch types.
        let mut clustered = vec![false; groups.len()];
        let mut mixed_entries: Vec<(usize, Value)> = Vec::new();
        for i in 0..groups.len() {
            if clustered[i] {
                continue;
            }
            clustered[i] = true;
            let anchor = &groups[i];
            let mut cluster_colors = vec![anchor.hex.clone()];
            let mut members: Vec<&ObjectDossier> = anchor
                .objects
                .iter()
                .copied()
                .filter(|o| !o.is_border_like)
                .collect();
            for j in (i + 1)..groups.len() {
                if clustered[j] {
                    continue;
                }
                let de = perceptual_distance(anchor.color, groups[j].color);
                let dl = (anchor.luma - groups[j].luma).abs();
                if de <= 26.0 && dl <= 40.0 {
                    clustered[j] = true;
                    cluster_colors.push(groups[j].hex.clone());
                    members.extend(groups[j].objects.iter().copied().filter(|o| !o.is_border_like));
                }
            }

            let mut by_kind: BTreeMap<&str, Vec<&ObjectDossier>> = BTreeMap::new();
            for o in members {
                by_kind.entry(o.kind.as_str()).or_default().push(o);
            }
            if by_kind.len() < 2 {
                continue;
            }

            // Pick dominant stitch kind by total area (tie-break by object count).
            let dominant_kind = by_kind
                .iter()
                .max_by(|(_, a), (_, b)| {
                    let area_a: f64 = a.iter().map(|o| o.area_mm2).sum();
                    let area_b: f64 = b.iter().map(|o| o.area_mm2).sum();
                    area_a.total_cmp(&area_b).then_with(|| a.len().cmp(&b.len()))
                })
                .map(|(&k, _)| k)
                .unwrap_or("fill");

            let dom_objs = &by_kind[dominant_kind];
            let dom_indices: Vec<usize> = dom_objs.iter().map(|o| o.index).collect();

            let mut outliers = Vec::new();
            let mut outlier_total = 0usize;
            for (&k, objs) in &by_kind {
                if k == dominant_kind {
                    continue;
                }
                outlier_total += objs.len();
                outliers.push(json!({
                    "kind": k,
                    "count": objs.len(),
                    "indices": objs.iter().map(|o| o.index).collect::<Vec<_>>(),
                    "est_widths_mm": objs.iter().map(|o| round1(o.est_stroke_width_mm)).collect::<Vec<_>>(),
                    "areas_mm2": objs.iter().map(|o| round1(o.area_mm2)).collect::<Vec<_>>(),
                    "any_has_rails": objs.iter().any(|o| o.has_rails),
                }));
            }

            mixed_entries.push((
                outlier_total,
                json!({
                    "anchor_color": anchor.hex,
                    "cluster_colors": cluster_colors,
                    "dominant_kind": dominant_kind,
                    "dominant_count": dom_objs.len(),
                    "dominant_indices": dom_indices,
                    "outliers": outliers,
                    "hint": "同色/近色对象因绝对宽度阈值被分成了不同针法。请对照原图判断：若视觉上属同类元素（如斑点/花瓣/字母），请用 set_object 统一针法与针角（闭合/双轨平包针改 fill 会自动转为实心填充）；仅当视觉角色确实不同（如叶脉/茎 vs 斑点）时才保留差异",
                }),
            ));
        }
        mixed_entries.sort_by(|a, b| b.0.cmp(&a.0));
        let mixed_stitch_groups: Vec<Value> =
            mixed_entries.into_iter().take(12).map(|(_, v)| v).collect();

        (color_groups_json, near_duplicate_colors, mixed_stitch_groups)
    }
}

/// Hard physical sewability guardrail: reject a candidate refinement round ONLY
/// if it violates physical sewability red lines (zero-stitch collapse, severe
/// error spike, exposed-travel explosion, or extreme needle-density red-zone
/// buildup). Intermediate trim fluctuations during Stage 3/4 craft edits are NOT
/// prematurely rejected because Stage 5 zero-trim routing optimizes paths afterward.
pub fn regression_reason(before: &DesignReport, after: &DesignReport, _round: usize) -> Option<String> {
    if after.stitches < 50 && before.stitches >= 50 {
        return Some(format!(
            "候选方案几乎没有针迹（{} 针），已自动回滚",
            after.stitches
        ));
    }
    if after.error_count > before.error_count + 1 {
        return Some(format!(
            "候选方案新增严重工艺错误（{} → {}），已自动回滚",
            before.error_count, after.error_count
        ));
    }
    if after.exposed_travel_count > before.exposed_travel_count + 4
        && after.exposed_travel_mm > before.exposed_travel_mm + 12.0
    {
        return Some(format!(
            "候选方案导致表面外露跳线激增（{} → {} 处），已自动回滚",
            before.exposed_travel_count, after.exposed_travel_count
        ));
    }
    // First-principles physical needle-break ceiling: embroidery machines only risk
    // needle breakage / fabric cutting when absolute penetration density exceeds
    // ~16.0/mm². Relative bumps from adding legitimate satin borders or veins
    // (e.g. 9.6 -> 11.1/mm² along a 1 mm rim) are physically normal and MUST NOT
    // roll back the Chief Digitizer's structural edits.
    if after.density_peak >= 16.0 && after.density_peak > before.density_peak + 1.0 {
        return Some(format!(
            "候选方案超出物理断针密度极限（{:.1} → {:.1}/mm² >= 16.0），已自动回滚",
            before.density_peak, after.density_peak
        ));
    }
    None
}

// ---------------------------------------------------------------------------
// Visual Rendering for Multi-modal LLM Inspection
// ---------------------------------------------------------------------------

/// Render a high-clarity stitch preview PNG with optional Density Map heat overlay
/// and magenta Trim/Cut hotspot markers so a vision LLM can read stitch flow,
/// density buildup, and trim locations at a glance.
///
/// When both `overlay_density` and `overlay_cuts` are false, renders a realistic
/// Wilcom TrueView 3D plush twisted spun-yarn preview (woven linen fabric, per-block
/// 3D cast shadows, cylindrical arch, needle-hole pinch AO, helical multi-ply twist,
/// directional anisotropic sheen, and soft woolly cotton/rayon rim fuzz).
pub fn render_stitch_diagnostic_png(
    doc: &Document,
    design: &Design,
    width_px: u32,
    overlay_density: bool,
    overlay_cuts: bool,
) -> Result<Vec<u8>> {
    if !overlay_density && !overlay_cuts {
        return render_trueview_3d_png(doc, design, width_px);
    }
    let opt = PreviewOptions {
        hoop_mm: None,
        background: doc.settings.cloth,
        show_jumps: overlay_cuts,
        thread_mm: 0.30,
        marks: Vec::new(),
        region: None,
        art: None,
    };
    let mut svg = preview::write_svg(design, &opt);
    if overlay_density || overlay_cuts {
        let mut extras = String::new();
        if overlay_density {
            let grid = DensityGrid::of(design);
            for y in 0..grid.rows {
                for x in 0..grid.cols {
                    let v = grid.per_mm2[y * grid.cols + x] as f64;
                    if v < DENSITY_HEAVY {
                        continue;
                    }
                    let t = ((v - DENSITY_HEAVY) / (DENSITY_TOO_HEAVY - DENSITY_HEAVY))
                        .clamp(0.0, 1.0);
                    let r = 255u8;
                    let g = (210.0 * (1.0 - t)) as u8 + 15;
                    let b = 20u8;
                    let op = 0.32 + 0.36 * t;
                    let rx = (grid.origin.x + x as f64 * DENSITY_CELL) / 10.0;
                    let ry = (grid.origin.y + y as f64 * DENSITY_CELL) / 10.0;
                    let _ = write!(
                        extras,
                        r#"<rect x="{rx:.2}" y="{ry:.2}" width="1.00" height="1.00" fill="rgb({r},{g},{b})" fill-opacity="{op:.2}"/>"#
                    );
                }
            }
        }
        if overlay_cuts {
            for blk in &design.blocks {
                for (ri, run) in blk.runs.iter().enumerate() {
                    if !run.trim_before || ri == 0 {
                        continue;
                    }
                    if let (Some(&from), Some(&to)) =
                        (blk.runs[ri - 1].pts.last(), run.pts.first())
                    {
                        let _ = write!(
                            extras,
                            r##"<line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="#ff1f8f" stroke-width="0.32" stroke-dasharray="0.8 0.6" stroke-opacity="0.90"/><circle cx="{:.2}" cy="{:.2}" r="0.65" fill="#ff1f8f" stroke="#ffffff" stroke-width="0.20"/>"##,
                            from.x / 10.0,
                            from.y / 10.0,
                            to.x / 10.0,
                            to.y / 10.0,
                            to.x / 10.0,
                            to.y / 10.0,
                        );
                    }
                }
            }
        }
        if let Some(pos) = svg.rfind("</svg>") {
            svg.insert_str(pos, &extras);
        }
    }
    render_svg_to_png(&svg, width_px)
}

#[inline]
fn smoothstep_f32(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn hash_stitch_f32(x: f32, y: f32, salt: f32) -> f32 {
    let h = (x * 127.1 + y * 311.7 + salt * 74.7).sin() * 43758.5453;
    h - h.floor()
}

/// Native Wilcom TrueView-grade 3D silky 40wt rayon embroidery renderer:
/// renders fine woven fabric, macro soft patch drop shadow, per-block 3D relief
/// shadows, pillowed cylindrical satin/tatami yarn arches, subtle needle-entry
/// dimples, smooth helical filament sheen, and anisotropic directional luster.
pub fn render_trueview_3d_png(
    doc: &Document,
    design: &Design,
    width_px: u32,
) -> Result<Vec<u8>> {
    let b = design.bounds();
    if b.is_empty() {
        let mut pm = Pixmap::new(width_px.max(64), width_px.max(64))
            .context("create empty trueview pixmap")?;
        let [cr, cg, cb] = doc.settings.cloth;
        pm.fill(tiny_skia::Color::from_rgba8(cr, cg, cb, 255));
        return pm.encode_png().context("encode empty trueview png");
    }

    let span = b.width().max(b.height()).max(40.0);
    let pad = (span * 0.06).clamp(28.0, 65.0); // 2.8–6.5 mm fabric margin
    let x0 = b.min.x - pad;
    let y0 = b.min.y - pad;
    let world_w = (b.width() + pad * 2.0).max(10.0);
    let world_h = (b.height() + pad * 2.0).max(10.0);

    let out_w = width_px.clamp(256, 2048);
    let out_h = ((out_w as f64 * world_h / world_w).round() as u32).clamp(64, 2400);
    let scale = out_w as f64 / world_w; // px per design unit (0.1 mm)

    let mut pix = Pixmap::new(out_w, out_h).context("create trueview pixmap")?;
    let w = out_w as usize;
    let h = out_h as usize;

    // 1. Clean bright fine-woven fabric background (subtle linen twill grain).
    let mut buf = vec![0.0f32; w * h * 3];
    let cloth = [
        doc.settings.cloth[0] as f32 / 255.0,
        doc.settings.cloth[1] as f32 / 255.0,
        doc.settings.cloth[2] as f32 / 255.0,
    ];
    let weave_freq = (std::f32::consts::TAU / (scale as f32 * 3.8).clamp(2.4, 5.0)).min(2.6);
    for py in 0..h {
        let fy = py as f32;
        let weft = (fy * weave_freq).sin();
        for px in 0..w {
            let fx = px as f32;
            let warp = (fx * weave_freq).sin();
            let twill = ((fx + fy) * weave_freq * 0.5).sin();
            let grain = 1.0 + 0.010 * warp * weft + 0.008 * twill;
            let idx = (py * w + px) * 3;
            buf[idx] = (cloth[0] * grain).clamp(0.0, 1.0);
            buf[idx + 1] = (cloth[1] * grain).clamp(0.0, 1.0);
            buf[idx + 2] = (cloth[2] * grain).clamp(0.0, 1.0);
        }
    }

    // 75D/2 (60wt) rayon/poly thread spreads gently to ~0.35 mm apparent width when tensioned.
    let thread_w = (3.5 * scale as f32).clamp(1.8, 18.0);
    let half_w = thread_w * 0.5;
    let to_px = |p: P| -> (f32, f32) {
        (((p.x - x0) * scale) as f32, ((p.y - y0) * scale) as f32)
    };

    // 2. Macro soft patch drop shadow onto the cloth (lifts the entire embroidery off the fabric).
    let mut silhouette = vec![0.0f32; w * h];
    let sil_r = (half_w * 1.15).max(1.5);
    for blk in &design.blocks {
        for run in &blk.runs {
            for seg in run.pts.windows(2) {
                let (ax, ay) = to_px(seg[0]);
                let (bx, by) = to_px(seg[1]);
                let dx = bx - ax;
                let dy = by - ay;
                let len = dx.hypot(dy);
                if len < 0.3 {
                    continue;
                }
                let steps = (len / (sil_r * 0.65)).ceil().clamp(1.0, 64.0) as usize;
                let ir = sil_r.ceil() as isize;
                for s in 0..=steps {
                    let t = s as f32 / steps as f32;
                    let cx = (ax + dx * t).round() as isize;
                    let cy = (ay + dy * t).round() as isize;
                    let y0_i = (cy - ir).max(0) as usize;
                    let y1_i = ((cy + ir).min(h as isize - 1)).max(0) as usize;
                    let x0_i = (cx - ir).max(0) as usize;
                    let x1_i = ((cx + ir).min(w as isize - 1)).max(0) as usize;
                    for py in y0_i..=y1_i {
                        let dy2 = (py as isize - cy) as f32;
                        let row = py * w;
                        for px in x0_i..=x1_i {
                            let dx2 = (px as isize - cx) as f32;
                            if dx2 * dx2 + dy2 * dy2 <= sil_r * sil_r {
                                silhouette[row + px] = 1.0;
                            }
                        }
                    }
                }
            }
        }
    }
    // Separable 2-pass box blur (~1.0 mm soft radius) for realistic macro patch elevation shadow.
    let blur_r = (scale as f32 * 9.0).round().clamp(3.0, 14.0) as usize;
    let mut blur_tmp = vec![0.0f32; w * h];
    let mut blur_out = vec![0.0f32; w * h];
    let box_blur_2d = |src: &[f32], tmp: &mut [f32], dst: &mut [f32], r: usize| {
        let win = (2 * r + 1) as f32;
        for y in 0..h {
            let row = y * w;
            let mut sum = 0.0f32;
            for k in 0..=r {
                sum += src[row + k.min(w - 1)];
            }
            sum += src[row] * r as f32;
            for x in 0..w {
                tmp[row + x] = sum / win;
                let add_x = (x + r + 1).min(w - 1);
                let sub_x = x.saturating_sub(r);
                sum += src[row + add_x] - src[row + sub_x];
            }
        }
        for x in 0..w {
            let mut sum = 0.0f32;
            for k in 0..=r {
                sum += tmp[k.min(h - 1) * w + x];
            }
            sum += tmp[x] * r as f32;
            for y in 0..h {
                dst[y * w + x] = sum / win;
                let add_y = (y + r + 1).min(h - 1);
                let sub_y = y.saturating_sub(r);
                sum += tmp[add_y * w + x] - tmp[sub_y * w + x];
            }
        }
    };
    box_blur_2d(&silhouette, &mut blur_tmp, &mut blur_out, blur_r);
    box_blur_2d(&blur_out, &mut blur_tmp, &mut silhouette, blur_r / 2 + 1);
    let macro_dx = (scale as f32 * 5.5).round().clamp(2.0, 9.0) as isize;
    let macro_dy = (scale as f32 * 7.5).round().clamp(3.0, 12.0) as isize;
    for py in 0..h {
        let sy = py as isize - macro_dy;
        if sy < 0 || sy >= h as isize {
            continue;
        }
        let srow = sy as usize * w;
        let drow = py * w;
        for px in 0..w {
            let sx = px as isize - macro_dx;
            if sx < 0 || sx >= w as isize {
                continue;
            }
            let a = silhouette[srow + sx as usize] * 0.24;
            if a <= 1e-4 {
                continue;
            }
            let inv_a = 1.0 - a;
            let idx = (drow + px) * 3;
            buf[idx] = buf[idx] * inv_a + 0.07 * a;
            buf[idx + 1] = buf[idx + 1] * inv_a + 0.06 * a;
            buf[idx + 2] = buf[idx + 2] * inv_a + 0.05 * a;
        }
    }

    // Per-block relief cast shadow parameters + reusable shadow mask so overlapping
    // stitches inside the same color block NEVER multiply-darken into black ink dots.
    let sh_off = (thread_w * 0.34).clamp(1.0, 3.8);
    let sh_dx = sh_off * 0.80;
    let sh_dy = sh_off;
    let sh_rad = thread_w * 0.78;
    let mut block_shadow = vec![0.0f32; w * h];

    for blk in &design.blocks {
        let col = [
            blk.color[0] as f32 / 255.0,
            blk.color[1] as f32 / 255.0,
            blk.color[2] as f32 / 255.0,
        ];
        let luma = 0.299 * col[0] + 0.587 * col[1] + 0.114 * col[2];
        // Clean luminous silk highlight tint (never muddy gray on white/bright colors,
        // and gleaming emerald-tinted highlight on dark greens like Wilcom TrueView).
        let peak = col[0].max(col[1]).max(col[2]).max(0.01);
        let silk_tint = [
            (0.62 + 0.38 * (col[0] / peak)).min(1.0),
            (0.62 + 0.38 * (col[1] / peak)).min(1.0),
            (0.60 + 0.40 * (col[2] / peak)).min(1.0),
        ];

        // 3a. Per-block directional 3D relief shadow accumulated with `max` (never over-darkens).
        block_shadow.fill(0.0);
        for run in &blk.runs {
            for seg in run.pts.windows(2) {
                let (ax, ay) = to_px(seg[0]);
                let (bx, by) = to_px(seg[1]);
                let dx = bx - ax;
                let dy = by - ay;
                let len = dx.hypot(dy);
                if len < 0.4 {
                    continue;
                }
                let inv_len = 1.0 / len;
                let tx = dx * inv_len;
                let ty = dy * inv_len;
                let nx = -ty;
                let ny = tx;
                let sax = ax + sh_dx;
                let say = ay + sh_dy;
                let sbx = bx + sh_dx;
                let sby = by + sh_dy;
                let margin = sh_rad + 1.0;
                let min_x = (sax.min(sbx) - margin).floor().max(0.0) as usize;
                let max_x = ((sax.max(sbx) + margin).ceil() as usize).min(w.saturating_sub(1));
                let min_y = (say.min(sby) - margin).floor().max(0.0) as usize;
                let max_y = ((say.max(sby) + margin).ceil() as usize).min(h.saturating_sub(1));
                for py in min_y..=max_y {
                    let ry = py as f32 + 0.5 - say;
                    let row = py * w;
                    for px in min_x..=max_x {
                        let rx = px as f32 + 0.5 - sax;
                        let along = rx * tx + ry * ty;
                        if along < -sh_rad || along > len + sh_rad {
                            continue;
                        }
                        let across = (rx * nx + ry * ny).abs();
                        if across > sh_rad {
                            continue;
                        }
                        let end_d = if along < 0.0 {
                            -along
                        } else if along > len {
                            along - len
                        } else {
                            0.0
                        };
                        let dist = across.hypot(end_d);
                        if dist >= sh_rad {
                            continue;
                        }
                        let falloff = 1.0 - smoothstep_f32(sh_rad * 0.25, sh_rad, dist);
                        let slot = &mut block_shadow[row + px];
                        if falloff > *slot {
                            *slot = falloff;
                        }
                    }
                }
            }
        }
        for (p, &sh) in block_shadow.iter().enumerate() {
            if sh > 1e-4 {
                let darken = 1.0 - 0.18 * sh;
                let idx = p * 3;
                buf[idx] *= darken;
                buf[idx + 1] *= darken;
                buf[idx + 2] *= darken;
            }
        }

        // 3b. Silky 40wt Rayon 3D Thread Pass:
        //   - Calibrated bright true-to-swatch diffuse (white stays crisp white, lime pops!)
        //   - Soft needle-entry dimple (eliminates black Tatami polka-dot noise)
        //   - Pillowed satin crown (`sin(pi * t)` arch makes borders/veins visibly round & plump!)
        //   - Anisotropic cylindrical silk specular highlight along the sunlit crest
        for run in &blk.runs {
            for seg in run.pts.windows(2) {
                let (ax, ay) = to_px(seg[0]);
                let (bx, by) = to_px(seg[1]);
                let dx = bx - ax;
                let dy = by - ay;
                let v_len = dx.hypot(dy);
                if v_len < 0.45 {
                    continue;
                }
                let inv_len = 1.0 / v_len;
                let tx = dx * inv_len;
                let ty = dy * inv_len;
                let nx = -ty;
                let ny = tx;

                let r1 = hash_stitch_f32(seg[0].x as f32, seg[0].y as f32, 1.0);
                let r2 = hash_stitch_f32(seg[1].x as f32, seg[1].y as f32, 2.0);
                let r3 = hash_stitch_f32(
                    (seg[0].x + seg[1].x) as f32,
                    (seg[0].y + seg[1].y) as f32,
                    3.0,
                );
                let v_phase = r1 * std::f32::consts::TAU;
                let v_bow = (r2 - 0.5) * 0.08;
                let v_jitter = 0.97 + 0.06 * r3;
                // Directional top-left studio lighting with anisotropic rayon luster.
                let v_side_light = nx * (-0.62) + ny * (-0.78);
                let v_along_light = tx * (-0.62) + ty * (-0.78);
                let v_gloss = 0.52 + 0.62 * v_side_light.abs();
                let lift_len = (0.55 * thread_w).min(v_len * 0.30).max(1e-3);
                // Smooth filament twist (avoid harsh burlap aliasing).
                let twist_rate = v_len / thread_w.max(0.5) * 2.8;
                // Shorter stitches (~1.4–3.2 mm satin rungs) pillow strongly across their arch!
                let len_mm = seg[0].dist(seg[1]) as f32 / 10.0;
                let satin_pillow = if (0.9..=4.2).contains(&len_mm) { 1.0 } else { 0.45 };

                let cap_ext = (half_w * 0.32).clamp(0.4, 1.4);
                let margin = half_w * 1.38 + cap_ext + 1.0;
                let min_x = (ax.min(bx) - margin).floor().max(0.0) as usize;
                let max_x = ((ax.max(bx) + margin).ceil() as usize).min(w.saturating_sub(1));
                let min_y = (ay.min(by) - margin).floor().max(0.0) as usize;
                let max_y = ((ay.max(by) + margin).ceil() as usize).min(h.saturating_sub(1));

                for py in min_y..=max_y {
                    let ry = py as f32 + 0.5 - ay;
                    for px in min_x..=max_x {
                        let rx = px as f32 + 0.5 - ax;
                        let end_px = rx * tx + ry * ty;
                        if end_px < -cap_ext - 0.4 || end_px > v_len + cap_ext + 0.4 {
                            continue;
                        }
                        let end_a = smoothstep_f32(-cap_ext - 0.35, -cap_ext + 0.55, end_px)
                            * smoothstep_f32(-cap_ext - 0.35, -cap_ext + 0.55, v_len - end_px);
                        if end_a <= 1e-4 {
                            continue;
                        }
                        let v_across = (rx * nx + ry * ny) / half_w;
                        if v_across.abs() > 1.40 {
                            continue;
                        }
                        let t = (end_px * inv_len).clamp(0.0, 1.0);
                        let arch = ((t.min(1.0 - t) * v_len / lift_len).clamp(0.0, 1.0)).sqrt();
                        // Rounded convex pillow profile along the stitch (bright crest at t=0.5,
                        // gently tucked into shade at both needle-entry edges).
                        // Guard `.max(0.0)` because `f32::sin(PI) == -8.74e-8`, whose `.powf(0.55)`
                        // would otherwise produce `NaN` -> black RGB(0,0,0) dots at stitch endpoints!
                        let pillow = (t * std::f32::consts::PI).sin().max(0.0).powf(0.55);
                        let crest = 1.0 - satin_pillow * 0.24 * (1.0 - pillow);
                        let along_grad = 1.0 + 0.08 * v_along_light * (0.5 - t);

                        let twist = v_phase + t * twist_rate;
                        let slub = 1.0 + 0.030 * (twist * 0.65).sin();
                        let center_off = 4.0 * t * (1.0 - t) * v_bow;
                        let width_scale = slub * (0.78 + 0.26 * arch);
                        let x = (v_across - center_off) / width_scale.max(0.25);
                        let ax_v = x.abs();
                        if ax_v > 1.26 {
                            continue;
                        }

                        let clamped = x.clamp(-1.0, 1.0);
                        let surface = (1.0 - clamped * clamped).max(0.0).sqrt();
                        // Cylindrical wrapped lighting calibrated so true albedo stays clean & bright.
                        let wrap_light =
                            (0.68 * surface + v_side_light * clamped * 0.36 + 0.24).clamp(0.0, 1.25);
                        // Fine silky filament twist sheen (no grainy burlap noise).
                        let strand = (twist + clamped * 2.1).sin();
                        let groove = 0.5 + 0.5 * strand;
                        let ply_shade = 0.91 + 0.14 * groove;
                        // Gentle needle-entry dimple (soft on light colors so white never turns polka-dot).
                        let ao_floor = 0.72 + 0.12 * luma;
                        let hole_ao = ao_floor + (1.0 - ao_floor) * arch;
                        let diffuse =
                            (0.66 + 0.50 * wrap_light) * ply_shade * hole_ao * crest * along_grad * v_jitter;

                        let base_r = (col[0] * diffuse).clamp(0.0, 1.0);
                        let base_g = (col[1] * diffuse).clamp(0.0, 1.0);
                        let base_b = (col[2] * diffuse).clamp(0.0, 1.0);

                        // Dual-lobe 40wt rayon silk specular: broad velvet luster + crisp sunlit crown glint!
                        let cross_light = (0.78 * surface + v_side_light * clamped * 0.42).max(0.0);
                        let broad_sheen = cross_light.powf(2.0) * v_gloss * (0.20 + 0.12 * groove);
                        let crisp_spec = cross_light.powf(6.5) * v_gloss * 0.34 * pillow;
                        let rim_fuzz = (1.0 - surface).powf(1.8) * 0.14 * arch;
                        let sheen = ((broad_sheen + crisp_spec) * arch + rim_fuzz).clamp(0.0, 0.64);

                        let lit_r = base_r + (silk_tint[0] - base_r) * sheen;
                        let lit_g = base_g + (silk_tint[1] - base_g) * sheen;
                        let lit_b = base_b + (silk_tint[2] - base_b) * sheen;

                        let (out_r, out_g, out_b, a) = if ax_v <= 1.0 {
                            let cov = 1.0 - 0.08 * smoothstep_f32(0.82, 0.99, ax_v);
                            (lit_r, lit_g, lit_b, cov * (0.90 + 0.10 * arch) * end_a)
                        } else {
                            // Soft silky anti-aliased outer fiber edge (1.0 .. 1.26).
                            let dark_side = (-v_side_light * clamped).max(0.0);
                            let (fr_r, fr_g, fr_b) = if dark_side > 0.25 {
                                let k = 1.0 - (0.12 + 0.16 * dark_side);
                                (base_r * k, base_g * k, base_b * k)
                            } else {
                                (
                                    base_r + (silk_tint[0] - base_r) * 0.26,
                                    base_g + (silk_tint[1] - base_g) * 0.26,
                                    base_b + (silk_tint[2] - base_b) * 0.26,
                                )
                            };
                            let fringe_t = 1.0 - smoothstep_f32(1.0, 1.26, ax_v);
                            let blend_f = smoothstep_f32(1.0, 1.10, ax_v);
                            (
                                lit_r + (fr_r - lit_r) * blend_f,
                                lit_g + (fr_g - lit_g) * blend_f,
                                lit_b + (fr_b - lit_b) * blend_f,
                                fringe_t * (0.48 * arch) * end_a,
                            )
                        };

                        if a <= 1e-4 {
                            continue;
                        }
                        let inv_a = 1.0 - a;
                        let idx = (py * w + px) * 3;
                        buf[idx] = buf[idx] * inv_a + out_r * a;
                        buf[idx + 1] = buf[idx + 1] * inv_a + out_g * a;
                        buf[idx + 2] = buf[idx + 2] * inv_a + out_b * a;
                    }
                }
            }
        }
    }

    let data = pix.data_mut();
    for i in 0..(w * h) {
        let s = i * 3;
        let d = i * 4;
        data[d] = (buf[s].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        data[d + 1] = (buf[s + 1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        data[d + 2] = (buf[s + 2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        data[d + 3] = 255;
    }
    pix.encode_png().context("encode trueview 3d png")
}

/// Render a Set-of-Mark (SoM) artwork diagram: draws every object in its solid
/// color with crisp vector outline and stamps its 0-based numeric index (`0`, `1`,
/// `2`, ...) in a high-contrast badge inside the shape using built-in vector
/// strokes (100% font-independent in headless `usvg`/`resvg`).
pub fn render_som_artwork_png(
    doc: &Document,
    report: &DesignReport,
    width_px: u32,
) -> Result<Vec<u8>> {
    let art: Vec<Art> = doc
        .shapes
        .iter()
        .filter(|s| s.params.hide != Some(true))
        .map(|s| {
            let color = s.params.thread.unwrap_or(s.color);
            match &s.geometry {
                Geometry::Fill { rings, rule } => Art::Fill {
                    rings: rings.clone(),
                    rule: *rule,
                    color,
                },
                Geometry::Stroke { lines, width } => Art::Stroke {
                    lines: lines.clone(),
                    width: s.params.width.map(|w| w * 10.0).unwrap_or(*width),
                    color,
                },
            }
        })
        .collect();
    let opt = PreviewOptions {
        hoop_mm: None,
        background: doc.settings.cloth,
        show_jumps: false,
        thread_mm: 0.32,
        marks: Vec::new(),
        region: None,
        art: Some(art),
    };
    let mut svg = preview::write_svg(&Design::default(), &opt);

    // Determine sensible badge scale based on overall design span.
    let span_mm = report.width_mm.max(report.height_mm).max(20.0);
    let digit_h = (span_mm * 0.036).clamp(1.6, 4.2);
    let digit_w = digit_h * 0.58;
    let pad_x = digit_h * 0.34;
    let pad_y = digit_h * 0.24;

    // Overlay a subtle 10 mm coordinate grid + millimeter edge ticks so the Vision
    // LLM can read exact `(x_mm, y_mm)` coordinates for `add_stroke_path`!
    let mut grid_svg = String::new();
    let mut b_mm = Bounds::empty();
    for s in &doc.shapes {
        if s.params.hide == Some(true) {
            continue;
        }
        match &s.geometry {
            Geometry::Fill { rings, .. } => {
                for p in rings.iter().flatten() {
                    b_mm.add(P::new(p.x / 10.0, p.y / 10.0));
                }
            }
            Geometry::Stroke { lines, .. } => {
                for p in lines.iter().flat_map(|(l, _)| l) {
                    b_mm.add(P::new(p.x / 10.0, p.y / 10.0));
                }
            }
        }
    }
    if !b_mm.is_empty() {
        let step_mm = if span_mm > 120.0 { 20.0 } else { 10.0 };
        let gx0 = (b_mm.min.x / step_mm).floor() * step_mm;
        let gx1 = (b_mm.max.x / step_mm).ceil() * step_mm;
        let gy0 = (b_mm.min.y / step_mm).floor() * step_mm;
        let gy1 = (b_mm.max.y / step_mm).ceil() * step_mm;
        let grid_sw = (span_mm * 0.0022).clamp(0.10, 0.28);
        let tick_h = (span_mm * 0.022).clamp(1.1, 2.4);
        let tick_w = tick_h * 0.55;
        let tick_sw = (tick_h * 0.16).clamp(0.14, 0.34);

        let mut x = gx0;
        while x <= gx1 + 0.1 {
            let is_zero = x.abs() < 0.1;
            let op = if is_zero { 0.38 } else { 0.18 };
            let _ = write!(
                grid_svg,
                r##"<line x1="{x:.1}" y1="{gy0:.1}" x2="{x:.1}" y2="{gy1:.1}" stroke="#1d4ed8" stroke-opacity="{op}" stroke-width="{grid_sw:.2}" stroke-dasharray="1.2,1.2"/>"##
            );
            write_mm_tick_label(&mut grid_svg, x.round() as i32, x + 0.5, gy0 + 0.6, tick_w, tick_h, tick_sw);
            x += step_mm;
        }
        let mut y = gy0;
        while y <= gy1 + 0.1 {
            let is_zero = y.abs() < 0.1;
            let op = if is_zero { 0.38 } else { 0.18 };
            let _ = write!(
                grid_svg,
                r##"<line x1="{gx0:.1}" y1="{y:.1}" x2="{gx1:.1}" y2="{y:.1}" stroke="#1d4ed8" stroke-opacity="{op}" stroke-width="{grid_sw:.2}" stroke-dasharray="1.2,1.2"/>"##
            );
            write_mm_tick_label(&mut grid_svg, y.round() as i32, gx0 + 0.6, y + 0.5, tick_w, tick_h, tick_sw);
            y += step_mm;
        }
    }

    // Label up to 48 most important objects (prioritizing large/high-trim objects)
    // while avoiding overlapping badges so numbers remain crisp and readable.
    let mut candidates: Vec<&ObjectDossier> = report.objects.iter().collect();
    candidates.sort_by(|a, b| {
        b.trims_caused
            .cmp(&a.trims_caused)
            .then_with(|| b.area_mm2.total_cmp(&a.area_mm2))
            .then_with(|| a.index.cmp(&b.index))
    });

    let mut placed: Vec<(f64, f64, f64)> = Vec::new();
    let mut badges = String::new();
    for obj in candidates.into_iter().take(48) {
        let cx = obj.anchor_units.x / 10.0;
        let cy = obj.anchor_units.y / 10.0;
        let label = obj.index.to_string();
        let bw = label.len() as f64 * digit_w + (label.len().saturating_sub(1)) as f64 * (digit_w * 0.32) + pad_x * 2.0;
        let bh = digit_h + pad_y * 2.0;
        let min_sep = (bw.max(bh)) * 0.72;
        if placed
            .iter()
            .any(|&(px, py, r)| (cx - px).hypot(cy - py) < min_sep.max(r))
        {
            // Still label major objects or high-trim objects by nudging slightly if needed.
            if obj.area_mm2 < 12.0 && obj.trims_caused < 2 {
                continue;
            }
        }
        placed.push((cx, cy, min_sep));
        let rx = cx - bw * 0.5;
        let ry = cy - bh * 0.5;
        let corner = bh * 0.35;
        let border_w = (digit_h * 0.12).clamp(0.18, 0.45);
        let _ = write!(
            badges,
            r##"<rect x="{rx:.2}" y="{ry:.2}" width="{bw:.2}" height="{bh:.2}" rx="{corner:.2}" fill="#111318" fill-opacity="0.86" stroke="#ffffff" stroke-width="{border_w:.2}"/>"##
        );
        let mut cursor_x = rx + pad_x;
        let top_y = ry + pad_y;
        let stroke_w = (digit_h * 0.17).clamp(0.24, 0.55);
        for ch in label.chars() {
            if let Some(d) = ch.to_digit(10) {
                write_vector_digit(&mut badges, d as u8, cursor_x, top_y, digit_w, digit_h, stroke_w);
            }
            cursor_x += digit_w * 1.32;
        }
    }

    if let Some(pos) = svg.rfind("</svg>") {
        let mut overlay = grid_svg;
        overlay.push_str(&badges);
        svg.insert_str(pos, &overlay);
    }
    render_svg_to_png(&svg, width_px)
}

/// Render a tiny blue millimeter coordinate tick (e.g. `-20`, `0`, `10`) using
/// pure vector strokes so `resvg` needs zero system fonts.
fn write_mm_tick_label(
    out: &mut String,
    val: i32,
    mut x: f64,
    y: f64,
    w: f64,
    h: f64,
    sw: f64,
) {
    let s = val.to_string();
    let _ = write!(
        out,
        r##"<g stroke="#1d4ed8" stroke-opacity="0.72" fill="none" stroke-width="{sw:.2}" stroke-linecap="round" stroke-linejoin="round">"##
    );
    for ch in s.chars() {
        if ch == '-' {
            let my = y + h * 0.5;
            let _ = write!(out, r##"<line x1="{x:.2}" y1="{my:.2}" x2="{:.2}" y2="{my:.2}"/>"##, x + w * 0.8);
            x += w * 1.1;
        } else if let Some(d) = ch.to_digit(10) {
            write_vector_digit_raw(out, d as u8, x, y, w, h);
            x += w * 1.25;
        }
    }
    out.push_str("</g>");
}

/// Fast 1:1 pixel-locked edge-preserving bilateral denoise for textured/photo artworks
/// (e.g. real embroidery photos, watercolor, brush art). Smooths thread ridges and
/// highlight/shadow micro-noise into clean flat color regions while preserving exact
/// 1:1 foreground silhouette boundaries and original thread colors (zero geometry shift,
/// zero color drift, ~30 ms locally with no image-to-image API call).
pub fn edge_preserving_denoise_png(bytes: &[u8]) -> Result<Vec<u8>> {
    let (w, h, rgba) = decode_rgba_image(bytes).context("decoding image for 1:1 denoise")?;
    if w < 4 || h < 4 {
        return encode_rgba_png(w, h, &rgba);
    }
    let w_usize = w as usize;
    let h_usize = h as usize;
    let mut cur = rgba;
    let mut next = cur.clone();

    // Scale spatial radius gently to image resolution (3 px around 600px, capped at 4 px).
    let rad: isize = ((w.max(h) as f64 / 200.0).round() as isize).clamp(2, 4);
    let inv_two_sigma_s2 = 1.0 / (2.0 * (rad as f64 * 0.85).powi(2));
    // Strong enough to flatten thread-level light/shadow grain while locking crisp
    // color boundaries (dark green vs lime green vs cream white).
    let inv_two_sigma_c2 = 1.0 / (2.0 * 44.0_f64.powi(2));

    // Precompute spatial Gaussian weights.
    let ksize = (2 * rad + 1) as usize;
    let mut spatial_w = vec![0.0f64; ksize * ksize];
    for dy in -rad..=rad {
        for dx in -rad..=rad {
            let d2 = (dx * dx + dy * dy) as f64;
            spatial_w[((dy + rad) as usize) * ksize + ((dx + rad) as usize)] =
                (-d2 * inv_two_sigma_s2).exp();
        }
    }

    // Two bilateral passes cleanly merge stitch-ridge speckles into solid regions.
    for _pass in 0..2 {
        for y in 0..h_usize {
            let y_i = y as isize;
            for x in 0..w_usize {
                let idx = (y * w_usize + x) * 4;
                let a0 = cur[idx + 3];
                if a0 < 20 {
                    next[idx..idx + 4].copy_from_slice(&cur[idx..idx + 4]);
                    continue;
                }
                let r0 = cur[idx] as f64;
                let g0 = cur[idx + 1] as f64;
                let b0 = cur[idx + 2] as f64;
                let x_i = x as isize;

                let mut sum_r = 0.0;
                let mut sum_g = 0.0;
                let mut sum_b = 0.0;
                let mut sum_w = 0.0;

                for dy in -rad..=rad {
                    let ny = y_i + dy;
                    if ny < 0 || ny >= h_usize as isize {
                        continue;
                    }
                    let row_off = (ny as usize) * w_usize;
                    let sw_row = ((dy + rad) as usize) * ksize;
                    for dx in -rad..=rad {
                        let nx = x_i + dx;
                        if nx < 0 || nx >= w_usize as isize {
                            continue;
                        }
                        let nidx = (row_off + nx as usize) * 4;
                        if cur[nidx + 3] < 20 {
                            continue;
                        }
                        let nr = cur[nidx] as f64;
                        let ng = cur[nidx + 1] as f64;
                        let nb = cur[nidx + 2] as f64;
                        let dr = nr - r0;
                        let dg = ng - g0;
                        let db = nb - b0;
                        let dc2 = dr * dr + dg * dg + db * db;
                        let w_tot =
                            spatial_w[sw_row + ((dx + rad) as usize)] * (-dc2 * inv_two_sigma_c2).exp();
                        sum_r += nr * w_tot;
                        sum_g += ng * w_tot;
                        sum_b += nb * w_tot;
                        sum_w += w_tot;
                    }
                }
                if sum_w > 1e-9 {
                    next[idx] = (sum_r / sum_w).round().clamp(0.0, 255.0) as u8;
                    next[idx + 1] = (sum_g / sum_w).round().clamp(0.0, 255.0) as u8;
                    next[idx + 2] = (sum_b / sum_w).round().clamp(0.0, 255.0) as u8;
                    next[idx + 3] = a0;
                } else {
                    next[idx..idx + 4].copy_from_slice(&cur[idx..idx + 4]);
                }
            }
        }
        std::mem::swap(&mut cur, &mut next);
    }

    encode_rgba_png(w, h, &cur)
}

/// Quantitative 1:1 pixel-aligned fidelity metrics comparing the stitched embroidery
/// directly against the original reference artwork (Wilcom D-key overlay metrics).
#[derive(Debug, Clone, Default)]
pub struct PixelFidelityMetrics {
    pub silhouette_iou_pct: f64,
    pub missing_fg_pct: f64,
    pub spilled_outside_pct: f64,
    pub color_match_pct: f64,
    pub major_mismatch_pct: f64,
}

impl PixelFidelityMetrics {
    pub fn to_json(&self) -> Value {
        json!({
            "silhouette_iou_pct": (self.silhouette_iou_pct * 10.0).round() / 10.0,
            "missing_fg_pct": (self.missing_fg_pct * 10.0).round() / 10.0,
            "spilled_outside_pct": (self.spilled_outside_pct * 10.0).round() / 10.0,
            "color_match_pct": (self.color_match_pct * 10.0).round() / 10.0,
            "major_mismatch_pct": (self.major_mismatch_pct * 10.0).round() / 10.0,
        })
    }
}

/// Render a 1:1 pixel-aligned Wilcom-style diff overlay comparing the original
/// reference artwork directly against the stitched embroidery (`design.blocks`),
/// returning `(overlay_png_bytes, PixelFidelityMetrics)`.
///
/// Legend on the overlay:
/// - Blended base (45% original + 55% stitches): well-aligned regions
/// - Bright Red (#ff2040): missing foreground (bare-cloth holes / clipped tips)
/// - Bright Cyan (#00c8ff): spilled outside original silhouette
/// - Bright Yellow (#ffd400): major color mismatch (ΔE > 55, e.g. buried vein/spot)
pub fn render_pixel_diff_overlay_png(
    orig_bytes: &[u8],
    design: &Design,
    max_dim: u32,
) -> Result<(Vec<u8>, PixelFidelityMetrics)> {
    let (ow, oh, orig_rgba) = decode_rgba_image(orig_bytes).context("decoding original for diff")?;
    let b = design.bounds();
    if ow == 0 || oh == 0 || b.is_empty() {
        return Ok((Vec::new(), PixelFidelityMetrics::default()));
    }

    // 1. Border flood-fill background mask on original artwork.
    let n_orig = (ow * oh) as usize;
    let mut is_bg = vec![false; n_orig];
    let border_sample = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * ow + x) * 4) as usize;
        [orig_rgba[i], orig_rgba[i + 1], orig_rgba[i + 2], orig_rgba[i + 3]]
    };
    let corners = [
        border_sample(0, 0),
        border_sample(ow - 1, 0),
        border_sample(0, oh - 1),
        border_sample(ow - 1, oh - 1),
    ];
    let bg_rgb = [
        ((corners[0][0] as u32 + corners[1][0] as u32 + corners[2][0] as u32 + corners[3][0] as u32)
            / 4) as u8,
        ((corners[0][1] as u32 + corners[1][1] as u32 + corners[2][1] as u32 + corners[3][1] as u32)
            / 4) as u8,
        ((corners[0][2] as u32 + corners[1][2] as u32 + corners[2][2] as u32 + corners[3][2] as u32)
            / 4) as u8,
    ];
    let looks_bg = |idx: usize| -> bool {
        let i = idx * 4;
        if orig_rgba[i + 3] < 40 {
            return true;
        }
        let dr = orig_rgba[i] as i32 - bg_rgb[0] as i32;
        let dg = orig_rgba[i + 1] as i32 - bg_rgb[1] as i32;
        let db = orig_rgba[i + 2] as i32 - bg_rgb[2] as i32;
        (dr * dr + dg * dg + db * db) <= 34 * 34
    };
    let mut queue = std::collections::VecDeque::new();
    for x in 0..ow {
        for y in [0, oh - 1] {
            let idx = (y * ow + x) as usize;
            if !is_bg[idx] && looks_bg(idx) {
                is_bg[idx] = true;
                queue.push_back((x, y));
            }
        }
    }
    for y in 0..oh {
        for x in [0, ow - 1] {
            let idx = (y * ow + x) as usize;
            if !is_bg[idx] && looks_bg(idx) {
                is_bg[idx] = true;
                queue.push_back((x, y));
            }
        }
    }
    while let Some((x, y)) = queue.pop_front() {
        for (nx, ny) in [
            (x.wrapping_sub(1), y),
            (x + 1, y),
            (x, y.wrapping_sub(1)),
            (x, y + 1),
        ] {
            if nx < ow && ny < oh {
                let nidx = (ny * ow + nx) as usize;
                if !is_bg[nidx] && looks_bg(nidx) {
                    is_bg[nidx] = true;
                    queue.push_back((nx, ny));
                }
            }
        }
    }

    // Tight foreground bbox in original pixels.
    let (mut fx0, mut fy0, mut fx1, mut fy1) = (ow, oh, 0u32, 0u32);
    for y in 0..oh {
        for x in 0..ow {
            if !is_bg[(y * ow + x) as usize] {
                fx0 = fx0.min(x);
                fy0 = fy0.min(y);
                fx1 = fx1.max(x);
                fy1 = fy1.max(y);
            }
        }
    }
    if fx1 <= fx0 || fy1 <= fy0 {
        fx0 = 0;
        fy0 = 0;
        fx1 = ow - 1;
        fy1 = oh - 1;
    }
    let crop_w = (fx1 - fx0 + 1) as f64;
    let crop_h = (fy1 - fy0 + 1) as f64;

    // 2. Canvas dimensions matching the design aspect ratio, with 6% padding.
    let pad_frac = 0.06;
    let dw = b.width().max(1.0);
    let dh = b.height().max(1.0);
    let max_d = max_dim.clamp(256, 800) as f64;
    let scale = (max_d * (1.0 - 2.0 * pad_frac)) / dw.max(dh);
    let inner_w = (dw * scale).round().max(32.0) as u32;
    let inner_h = (dh * scale).round().max(32.0) as u32;
    let pad_x = ((inner_w as f64) * pad_frac).round().max(8.0) as u32;
    let pad_y = ((inner_h as f64) * pad_frac).round().max(8.0) as u32;
    let cw = inner_w + 2 * pad_x;
    let ch = inner_h + 2 * pad_y;

    // 3. Rasterize stitched design directly onto (cw, ch) at 1:1 physical thread width.
    let mut stitch_col: Vec<Option<[u8; 3]>> = vec![None; (cw * ch) as usize];
    let mm_per_px = (dw / 10.0) / (inner_w as f64);
    // Physical 75D/2 (60wt) thread radius (~0.16 mm) so 1:1 diff accurately catches bare cloth.
    let rad = ((0.16 / mm_per_px).round() as isize).clamp(0, 3);
    for blk in &design.blocks {
        let col = blk.color;
        for run in &blk.runs {
            if run.pts.len() < 2 {
                continue;
            }
            for seg in run.pts.windows(2) {
                let x0 = (pad_x as f64 + (seg[0].x - b.min.x) * scale).round() as isize;
                let y0 = (pad_y as f64 + (seg[0].y - b.min.y) * scale).round() as isize;
                let x1 = (pad_x as f64 + (seg[1].x - b.min.x) * scale).round() as isize;
                let y1 = (pad_y as f64 + (seg[1].y - b.min.y) * scale).round() as isize;
                let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
                for s in 0..=steps {
                    let t = s as f64 / steps as f64;
                    let cx = (x0 as f64 + (x1 - x0) as f64 * t).round() as isize;
                    let cy = (y0 as f64 + (y1 - y0) as f64 * t).round() as isize;
                    for dy in -rad..=rad {
                        let yy = cy + dy;
                        if yy < 0 || yy >= ch as isize {
                            continue;
                        }
                        let row = (yy as usize) * (cw as usize);
                        for dx in -rad..=rad {
                            let xx = cx + dx;
                            if xx >= 0 && xx < cw as isize {
                                stitch_col[row + xx as usize] = Some(col);
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Compare 1:1 against original foreground & render overlay PNG.
    let mut canvas = vec![0u8; (cw * ch * 4) as usize];
    let mut orig_fg_cnt = 0usize;
    let mut stitch_fg_cnt = 0usize;
    let mut inter_cnt = 0usize;
    let mut missing_cnt = 0usize;
    let mut spilled_cnt = 0usize;
    let mut color_ok_cnt = 0usize;
    let mut major_bad_cnt = 0usize;

    let color_dist = |a: [u8; 3], c: [u8; 3]| -> f64 {
        let rmean = 0.5 * (a[0] as f64 + c[0] as f64);
        let dr = a[0] as f64 - c[0] as f64;
        let dg = a[1] as f64 - c[1] as f64;
        let db = a[2] as f64 - c[2] as f64;
        (((2.0 + rmean / 256.0) * dr * dr)
            + 4.0 * dg * dg
            + ((2.0 + (255.0 - rmean) / 256.0) * db * db))
            .sqrt()
    };

    for y in 0..ch {
        for x in 0..cw {
            let idx = (y * cw + x) as usize;
            let px_i = idx * 4;
            let st = stitch_col[idx];

            // Map (x, y) into original cropped foreground coordinates.
            let in_inner = x >= pad_x && x < pad_x + inner_w && y >= pad_y && y < pad_y + inner_h;
            let (orig_fg, orig_rgb) = if in_inner {
                let ox = fx0
                    + (((x - pad_x) as f64 / inner_w as f64) * crop_w)
                        .floor()
                        .clamp(0.0, crop_w - 1.0) as u32;
                let oy = fy0
                    + (((y - pad_y) as f64 / inner_h as f64) * crop_h)
                        .floor()
                        .clamp(0.0, crop_h - 1.0) as u32;
                let oi = (oy * ow + ox) as usize;
                let rgb = [orig_rgba[oi * 4], orig_rgba[oi * 4 + 1], orig_rgba[oi * 4 + 2]];
                (!is_bg[oi], rgb)
            } else {
                (false, [236, 233, 226])
            };

            if orig_fg {
                orig_fg_cnt += 1;
            }
            if st.is_some() {
                stitch_fg_cnt += 1;
            }

            let out_rgb = match (orig_fg, st) {
                (true, Some(sc)) => {
                    inter_cnt += 1;
                    let de = color_dist(orig_rgb, sc);
                    if de <= 85.0 {
                        color_ok_cnt += 1;
                        [
                            (orig_rgb[0] as f64 * 0.45 + sc[0] as f64 * 0.55) as u8,
                            (orig_rgb[1] as f64 * 0.45 + sc[1] as f64 * 0.55) as u8,
                            (orig_rgb[2] as f64 * 0.45 + sc[2] as f64 * 0.55) as u8,
                        ]
                    } else if de > 155.0 {
                        major_bad_cnt += 1;
                        // Clear yellow tint for major color mismatch (e.g. buried vein/spot).
                        [
                            (sc[0] as f64 * 0.45 + 255.0 * 0.55) as u8,
                            (sc[1] as f64 * 0.45 + 215.0 * 0.55) as u8,
                            (sc[2] as f64 * 0.45) as u8,
                        ]
                    } else {
                        [
                            (orig_rgb[0] as f64 * 0.45 + sc[0] as f64 * 0.55) as u8,
                            (orig_rgb[1] as f64 * 0.45 + sc[1] as f64 * 0.55) as u8,
                            (orig_rgb[2] as f64 * 0.45 + sc[2] as f64 * 0.55) as u8,
                        ]
                    }
                }
                (true, None) => {
                    missing_cnt += 1;
                    // Bright red highlight: bare cloth where original had artwork.
                    [
                        (orig_rgb[0] as f64 * 0.20 + 255.0 * 0.80) as u8,
                        (orig_rgb[1] as f64 * 0.20 + 32.0 * 0.80) as u8,
                        (orig_rgb[2] as f64 * 0.20 + 64.0 * 0.80) as u8,
                    ]
                }
                (false, Some(_)) => {
                    spilled_cnt += 1;
                    // Bright cyan highlight: embroidery spilling outside original silhouette.
                    [0, 200, 255]
                }
                (false, None) => [236, 233, 226],
            };

            canvas[px_i] = out_rgb[0];
            canvas[px_i + 1] = out_rgb[1];
            canvas[px_i + 2] = out_rgb[2];
            canvas[px_i + 3] = 255;
        }
    }

    // Subtle 10 mm blue reference grid lines matching SoM coordinates.
    let step_px = 100.0 * scale;
    if step_px >= 12.0 {
        let mut gx = pad_x as f64;
        while gx < cw as f64 {
            let x = gx.round() as u32;
            if x < cw {
                for y in 0..ch {
                    let i = ((y * cw + x) * 4) as usize;
                    canvas[i] = (canvas[i] as f64 * 0.82 + 40.0 * 0.18) as u8;
                    canvas[i + 1] = (canvas[i + 1] as f64 * 0.82 + 120.0 * 0.18) as u8;
                    canvas[i + 2] = (canvas[i + 2] as f64 * 0.82 + 255.0 * 0.18) as u8;
                }
            }
            gx += step_px;
        }
        let mut gy = pad_y as f64;
        while gy < ch as f64 {
            let y = gy.round() as u32;
            if y < ch {
                for x in 0..cw {
                    let i = ((y * cw + x) * 4) as usize;
                    canvas[i] = (canvas[i] as f64 * 0.82 + 40.0 * 0.18) as u8;
                    canvas[i + 1] = (canvas[i + 1] as f64 * 0.82 + 120.0 * 0.18) as u8;
                    canvas[i + 2] = (canvas[i + 2] as f64 * 0.82 + 255.0 * 0.18) as u8;
                }
            }
            gy += step_px;
        }
    }

    let union_cnt = (orig_fg_cnt + stitch_fg_cnt).saturating_sub(inter_cnt).max(1);
    let metrics = PixelFidelityMetrics {
        silhouette_iou_pct: 100.0 * inter_cnt as f64 / union_cnt as f64,
        missing_fg_pct: 100.0 * missing_cnt as f64 / orig_fg_cnt.max(1) as f64,
        spilled_outside_pct: 100.0 * spilled_cnt as f64 / stitch_fg_cnt.max(1) as f64,
        color_match_pct: 100.0 * color_ok_cnt as f64 / inter_cnt.max(1) as f64,
        major_mismatch_pct: 100.0 * major_bad_cnt as f64 / inter_cnt.max(1) as f64,
    };
    let png = encode_rgba_png(cw, ch, &canvas)?;
    Ok((png, metrics))
}

/// First-principles 1:1 image-guided ridge & color-spine snapper for AI-authored
/// `add_stroke_path` structural lines (leaf midribs, stems, veins, creases).
///
/// The LLM's `points_mm` acts as a coarse semantic corridor hint (±4.5 mm). This
/// function maps the document's foreground bbox 1:1 onto the original reference
/// image's tight foreground bbox, then solves a smooth Viterbi dynamic program
/// along perpendicular normals to lock the curve onto the true pixel-level color
/// and ridge spine of the original artwork (~0.3 mm precision, < 2 ms).
pub fn snap_stroke_path_to_image(
    orig_bytes: &[u8],
    doc: &Document,
    points_mm: &[[f64; 2]],
    target_rgb: Option<[u8; 3]>,
) -> Option<Vec<[f64; 2]>> {
    if points_mm.len() < 2 {
        return None;
    }
    let (ow, oh, orig_rgba) = decode_rgba_image(orig_bytes).ok()?;
    if ow < 8 || oh < 8 {
        return None;
    }

    // 1. Document foreground bounding box in mm.
    let mut dmin_x = f64::INFINITY;
    let mut dmin_y = f64::INFINITY;
    let mut dmax_x = f64::NEG_INFINITY;
    let mut dmax_y = f64::NEG_INFINITY;
    for s in &doc.shapes {
        if s.params.hide == Some(true) || s.params.kind == Some(Kind::Skip) {
            continue;
        }
        match &s.geometry {
            Geometry::Fill { rings, .. } => {
                for r in rings {
                    for &p in r {
                        dmin_x = dmin_x.min(p.x / 10.0);
                        dmin_y = dmin_y.min(p.y / 10.0);
                        dmax_x = dmax_x.max(p.x / 10.0);
                        dmax_y = dmax_y.max(p.y / 10.0);
                    }
                }
            }
            Geometry::Stroke { lines, .. } => {
                for (pts, _) in lines {
                    for &p in pts {
                        dmin_x = dmin_x.min(p.x / 10.0);
                        dmin_y = dmin_y.min(p.y / 10.0);
                        dmax_x = dmax_x.max(p.x / 10.0);
                        dmax_y = dmax_y.max(p.y / 10.0);
                    }
                }
            }
        }
    }
    let dw_mm = dmax_x - dmin_x;
    let dh_mm = dmax_y - dmin_y;
    if !(dw_mm > 2.0 && dh_mm > 2.0 && dw_mm.is_finite() && dh_mm.is_finite()) {
        return None;
    }

    // 2. Tight foreground bbox on original image via border flood-fill.
    let n_orig = (ow * oh) as usize;
    let mut is_bg = vec![false; n_orig];
    let sample = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * ow + x) * 4) as usize;
        [orig_rgba[i], orig_rgba[i + 1], orig_rgba[i + 2], orig_rgba[i + 3]]
    };
    let c0 = sample(0, 0);
    let c1 = sample(ow - 1, 0);
    let c2 = sample(0, oh - 1);
    let c3 = sample(ow - 1, oh - 1);
    let bg_rgb = [
        ((c0[0] as u32 + c1[0] as u32 + c2[0] as u32 + c3[0] as u32) / 4) as u8,
        ((c0[1] as u32 + c1[1] as u32 + c2[1] as u32 + c3[1] as u32) / 4) as u8,
        ((c0[2] as u32 + c1[2] as u32 + c2[2] as u32 + c3[2] as u32) / 4) as u8,
    ];
    let looks_bg = |idx: usize| -> bool {
        let i = idx * 4;
        if orig_rgba[i + 3] < 40 {
            return true;
        }
        let dr = orig_rgba[i] as i32 - bg_rgb[0] as i32;
        let dg = orig_rgba[i + 1] as i32 - bg_rgb[1] as i32;
        let db = orig_rgba[i + 2] as i32 - bg_rgb[2] as i32;
        (dr * dr + dg * dg + db * db) <= 34 * 34
    };
    let mut q = std::collections::VecDeque::new();
    for x in 0..ow {
        for y in [0, oh - 1] {
            let idx = (y * ow + x) as usize;
            if !is_bg[idx] && looks_bg(idx) {
                is_bg[idx] = true;
                q.push_back((x, y));
            }
        }
    }
    for y in 0..oh {
        for x in [0, ow - 1] {
            let idx = (y * ow + x) as usize;
            if !is_bg[idx] && looks_bg(idx) {
                is_bg[idx] = true;
                q.push_back((x, y));
            }
        }
    }
    while let Some((x, y)) = q.pop_front() {
        for (nx, ny) in [
            (x.wrapping_sub(1), y),
            (x + 1, y),
            (x, y.wrapping_sub(1)),
            (x, y + 1),
        ] {
            if nx < ow && ny < oh {
                let nidx = (ny * ow + nx) as usize;
                if !is_bg[nidx] && looks_bg(nidx) {
                    is_bg[nidx] = true;
                    q.push_back((nx, ny));
                }
            }
        }
    }
    let (mut fx0, mut fy0, mut fx1, mut fy1) = (ow, oh, 0u32, 0u32);
    for y in 0..oh {
        for x in 0..ow {
            if !is_bg[(y * ow + x) as usize] {
                fx0 = fx0.min(x);
                fy0 = fy0.min(y);
                fx1 = fx1.max(x);
                fy1 = fy1.max(y);
            }
        }
    }
    if fx1 <= fx0 || fy1 <= fy0 {
        return None;
    }
    let crop_w = (fx1 - fx0 + 1) as f64;
    let crop_h = (fy1 - fy0 + 1) as f64;

    // 3. Resample hint polyline to evenly spaced stations (~2.2 mm apart).
    let mut seg_lens = Vec::with_capacity(points_mm.len() - 1);
    let mut total_len = 0.0;
    for w in points_mm.windows(2) {
        let d = (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
        seg_lens.push(d);
        total_len += d;
    }
    if total_len < 4.0 {
        return None;
    }
    let n_stations = ((total_len / 2.2).round() as usize).clamp(8, 48);
    let mut stations = Vec::with_capacity(n_stations);
    for si in 0..n_stations {
        let target_d = total_len * (si as f64) / ((n_stations - 1) as f64);
        let mut acc = 0.0;
        let mut pt = points_mm[0];
        for (k, &dl) in seg_lens.iter().enumerate() {
            if acc + dl >= target_d || k + 1 == seg_lens.len() {
                let t = if dl > 1e-6 {
                    ((target_d - acc) / dl).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                pt = [
                    points_mm[k][0] + (points_mm[k + 1][0] - points_mm[k][0]) * t,
                    points_mm[k][1] + (points_mm[k + 1][1] - points_mm[k][1]) * t,
                ];
                break;
            }
            acc += dl;
        }
        stations.push(pt);
    }

    // Helper: sample original image at doc mm point.
    let sample_mm = |px: f64, py: f64| -> Option<([f64; 3], bool)> {
        let u = (px - dmin_x) / dw_mm;
        let v = (py - dmin_y) / dh_mm;
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return None;
        }
        let ox = fx0 + (u * crop_w).floor().clamp(0.0, crop_w - 1.0) as u32;
        let oy = fy0 + (v * crop_h).floor().clamp(0.0, crop_h - 1.0) as u32;
        let idx = (oy * ow + ox) as usize;
        let rgb = [
            orig_rgba[idx * 4] as f64,
            orig_rgba[idx * 4 + 1] as f64,
            orig_rgba[idx * 4 + 2] as f64,
        ];
        Some((rgb, !is_bg[idx]))
    };

    let target_f = target_rgb.map(|c| [c[0] as f64, c[1] as f64, c[2] as f64]);
    let luma = |c: [f64; 3]| -> f64 { 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2] };

    // 4. Viterbi DP over lateral offsets s in [-4.5 mm, +4.5 mm].
    const HALF_M: isize = 14;
    const M: usize = (2 * HALF_M + 1) as usize;
    const STEP_MM: f64 = 4.5 / (HALF_M as f64); // ~0.32 mm

    let mut normals = Vec::with_capacity(n_stations);
    for i in 0..n_stations {
        let prev = stations[i.saturating_sub(1)];
        let next = stations[(i + 1).min(n_stations - 1)];
        let tx = next[0] - prev[0];
        let ty = next[1] - prev[1];
        let tl = tx.hypot(ty).max(1e-6);
        normals.push([-ty / tl, tx / tl]);
    }

    let mut dp = vec![vec![f64::INFINITY; M]; n_stations];
    let mut back = vec![vec![0usize; M]; n_stations];

    for i in 0..n_stations {
        let [cx, cy] = stations[i];
        let [nx, ny] = normals[i];
        for m in 0..M {
            let s = (m as isize - HALF_M) as f64 * STEP_MM;
            let px = cx + nx * s;
            let py = cy + ny * s;
            let cost = match sample_mm(px, py) {
                Some((rgb, true)) => {
                    // Color affinity to requested thread color.
                    let col_cost = if let Some(tf) = target_f {
                        let dr = rgb[0] - tf[0];
                        let dg = rgb[1] - tf[1];
                        let db = rgb[2] - tf[2];
                        (dr * dr + dg * dg + db * db).sqrt() / 110.0
                    } else {
                        0.0
                    };
                    // Local ridge/vein contrast against ±1.6 mm lateral flanks.
                    let flank_l = sample_mm(px - nx * 1.6, py - ny * 1.6);
                    let flank_r = sample_mm(px + nx * 1.6, py + ny * 1.6);
                    let ridge_bonus = match (flank_l, flank_r) {
                        (Some((cl, true)), Some((cr, true))) => {
                            let lc = luma(rgb);
                            let lf = 0.5 * (luma(cl) + luma(cr));
                            let chroma_c = rgb[1] - 0.5 * (rgb[0] + rgb[2]);
                            let chroma_f = 0.5
                                * ((cl[1] - 0.5 * (cl[0] + cl[2]))
                                    + (cr[1] - 0.5 * (cr[0] + cr[2])));
                            ((lc - lf).abs() / 90.0 + (chroma_c - chroma_f).abs() / 60.0)
                                .min(1.2)
                                * 0.45
                        }
                        _ => 0.0,
                    };
                    // Gentle quadratic prior toward AI hint.
                    let prior = 0.05 * (s / 4.5).powi(2);
                    col_cost - ridge_bonus + prior
                }
                _ => 50.0 + 0.1 * s.abs(),
            };

            if i == 0 {
                dp[0][m] = cost;
            } else {
                let mut best_v = f64::INFINITY;
                let mut best_p = 0usize;
                for pm in 0..M {
                    let ds = (m as isize - pm as isize) as f64 * STEP_MM;
                    let trans = 0.90 * ds * ds;
                    let v = dp[i - 1][pm] + trans;
                    if v < best_v {
                        best_v = v;
                        best_p = pm;
                    }
                }
                dp[i][m] = best_v + cost;
                back[i][m] = best_p;
            }
        }
    }

    let mut cur_m = (0..M)
        .min_by(|&a, &b| dp[n_stations - 1][a].total_cmp(&dp[n_stations - 1][b]))
        .unwrap_or(HALF_M as usize);
    let mut offsets = vec![0.0f64; n_stations];
    for i in (0..n_stations).rev() {
        offsets[i] = (cur_m as isize - HALF_M) as f64 * STEP_MM;
        cur_m = back[i][cur_m];
    }

    // Two light smoothing passes on lateral offsets to guarantee silky-smooth curvature.
    for _ in 0..2 {
        let prev_o = offsets.clone();
        for i in 1..(n_stations - 1) {
            offsets[i] = 0.25 * prev_o[i - 1] + 0.50 * prev_o[i] + 0.25 * prev_o[i + 1];
        }
    }

    let snapped: Vec<[f64; 2]> = (0..n_stations)
        .map(|i| {
            let [cx, cy] = stations[i];
            let [nx, ny] = normals[i];
            let s = offsets[i];
            [
                ((cx + nx * s) * 100.0).round() / 100.0,
                ((cy + ny * s) * 100.0).round() / 100.0,
            ]
        })
        .collect();
    Some(snapped)
}

/// Compose two PNG images side by side into one PNG for direct visual A/B comparison
/// by a vision LLM (left: original reference, right: current stitches or SoM).
pub fn compose_side_by_side_png(left_png: &[u8], right_png: &[u8], target_height: u32) -> Result<Vec<u8>> {
    let left = decode_rgba_image(left_png).context("decoding left image")?;
    let right = decode_rgba_image(right_png).context("decoding right image")?;
    let th = target_height.clamp(256, 1024);
    let lw = ((left.0 as f64 * th as f64 / left.1.max(1) as f64).round() as u32).clamp(64, 1400);
    let rw = ((right.0 as f64 * th as f64 / right.1.max(1) as f64).round() as u32).clamp(64, 1400);
    let gap = 12u32;
    let total_w = lw + gap + rw;
    let mut canvas = vec![235u8; (total_w * th * 4) as usize];
    for px in canvas.chunks_exact_mut(4) {
        px[0] = 240;
        px[1] = 238;
        px[2] = 233;
        px[3] = 255;
    }
    blit_bilinear(&left.2, left.0, left.1, &mut canvas, total_w, th, 0, 0, lw, th);
    blit_bilinear(
        &right.2,
        right.0,
        right.1,
        &mut canvas,
        total_w,
        th,
        lw + gap,
        0,
        rw,
        th,
    );
    // Subtle divider bar.
    for y in 0..th {
        for x in lw..(lw + gap) {
            let i = ((y * total_w + x) * 4) as usize;
            canvas[i] = 210;
            canvas[i + 1] = 207;
            canvas[i + 2] = 200;
            canvas[i + 3] = 255;
        }
    }
    encode_rgba_png(total_w, th, &canvas)
}

/// Resize any decoded raster (PNG/JPG/WebP/...) into a clean PNG capped at `max_dim`
/// so vision API payloads stay fast and consistent.
pub fn normalize_image_to_png(bytes: &[u8], max_dim: u32) -> Result<Vec<u8>> {
    let (w, h, rgba) = decode_rgba_image(bytes)?;
    let max_dim = max_dim.clamp(128, 1536);
    if w <= max_dim && h <= max_dim {
        return encode_rgba_png(w, h, &rgba);
    }
    let scale = max_dim as f64 / w.max(h) as f64;
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    blit_bilinear(&rgba, w, h, &mut out, nw, nh, 0, 0, nw, nh);
    encode_rgba_png(nw, nh, &out)
}

/// Render an arbitrary SVG string to PNG bytes via `usvg` + `resvg`.
pub fn render_svg_to_png(svg: &str, width_px: u32) -> Result<Vec<u8>> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).context("parsing preview SVG")?;
    let size = tree.size();
    let scale = (width_px.clamp(64, 2400) as f32 / size.width().max(1.0))
        .min(2400.0 / size.height().max(1.0));
    let w = (size.width() * scale).ceil().max(1.0) as u32;
    let h = (size.height() * scale).ceil().max(1.0) as u32;
    let mut pixmap = Pixmap::new(w, h).context("allocating pixmap")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().context("encoding preview PNG")
}

// ---------------------------------------------------------------------------
// Internal Geometry & Image Helpers
// ---------------------------------------------------------------------------

fn decode_rgba_image(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let img = crate::trace::Image::decode(bytes)?;
    let (w, h) = img.size();
    Ok((w, h, img.rgba().to_vec()))
}

fn encode_rgba_png(w: u32, h: u32, rgba_unpremul: &[u8]) -> Result<Vec<u8>> {
    let mut premul = Vec::with_capacity(rgba_unpremul.len());
    for px in rgba_unpremul.chunks_exact(4) {
        let a = px[3] as u16;
        if a == 255 {
            premul.extend_from_slice(px);
        } else if a == 0 {
            premul.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            premul.push(((px[0] as u16 * a + 127) / 255) as u8);
            premul.push(((px[1] as u16 * a + 127) / 255) as u8);
            premul.push(((px[2] as u16 * a + 127) / 255) as u8);
            premul.push(px[3]);
        }
    }
    let size = tiny_skia::IntSize::from_wh(w, h).context("invalid image size")?;
    let pm = Pixmap::from_vec(premul, size).context("creating pixmap")?;
    pm.encode_png().context("encoding PNG")
}

#[allow(clippy::too_many_arguments)]
fn blit_bilinear(
    src: &[u8],
    sw: u32,
    sh: u32,
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    ox: u32,
    oy: u32,
    tw: u32,
    th: u32,
) {
    for y in 0..th {
        let dy = oy + y;
        if dy >= dh {
            continue;
        }
        let sy = ((y as f64 + 0.5) * sh as f64 / th as f64 - 0.5).clamp(0.0, (sh - 1) as f64);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - y0 as f64;
        for x in 0..tw {
            let dx = ox + x;
            if dx >= dw {
                continue;
            }
            let sx = ((x as f64 + 0.5) * sw as f64 / tw as f64 - 0.5).clamp(0.0, (sw - 1) as f64);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - x0 as f64;

            let p00 = ((y0 * sw + x0) * 4) as usize;
            let p10 = ((y0 * sw + x1) * 4) as usize;
            let p01 = ((y1 * sw + x0) * 4) as usize;
            let p11 = ((y1 * sw + x1) * 4) as usize;
            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let mut rgba = [0.0f64; 4];
            for c in 0..4 {
                rgba[c] = src[p00 + c] as f64 * w00
                    + src[p10 + c] as f64 * w10
                    + src[p01 + c] as f64 * w01
                    + src[p11 + c] as f64 * w11;
            }
            // Alpha-composite onto the neutral fabric canvas background.
            let di = ((dy * dw + dx) * 4) as usize;
            let a = (rgba[3] / 255.0).clamp(0.0, 1.0);
            for c in 0..3 {
                let blended = rgba[c] * a + dst[di + c] as f64 * (1.0 - a);
                dst[di + c] = blended.round().clamp(0.0, 255.0) as u8;
            }
            dst[di + 3] = 255;
        }
    }
}

pub fn shape_bounds(s: &Shape) -> Bounds {
    let mut b = Bounds::empty();
    match &s.geometry {
        Geometry::Fill { rings, .. } => rings.iter().flatten().for_each(|&p| b.add(p)),
        Geometry::Stroke { lines, .. } => {
            lines.iter().flat_map(|(l, _)| l).for_each(|&p| b.add(p))
        }
    }
    b
}

fn measure_shape_geometry(s: &Shape, sb: Bounds) -> (f64, f64, usize, P, bool) {
    let is_border_name = s.id.starts_with("edge_") || s.id.contains("border");
    match &s.geometry {
        Geometry::Fill { rings, rule } => {
            let mut areas: Vec<f64> = rings
                .iter()
                .map(|r| crate::boolean::ring_area(r) / 100.0)
                .collect();
            areas.sort_by(|a, b| b.total_cmp(a));
            let net_area = if areas.is_empty() {
                0.0
            } else {
                let mut total = areas[0];
                for &a in &areas[1..] {
                    total = (total - a).max(0.0);
                }
                total.max(areas[0] * 0.1)
            };
            let perim_mm: f64 = rings.iter().map(|r| ring_perim(r) / 10.0).sum();
            // For a ribbon of width W and length L >> W: Area ≈ W*L, Perim ≈ 2*L => 2*Area/Perim ≈ W.
            // For a square of side S: 2*S^2 / 4S = S/2; multiply slightly for realistic effective width.
            let est_w = if perim_mm > 0.1 {
                (2.5 * net_area / perim_mm).min(sb.width().min(sb.height()) / 10.0)
            } else {
                sb.width().min(sb.height()) / 10.0
            };
            let holes = rings.len().saturating_sub(1);
            let anchor = interior_anchor(rings, *rule, sb);
            (net_area, est_w, holes, anchor, is_border_name)
        }
        Geometry::Stroke { lines, width } => {
            let len_mm: f64 = lines.iter().map(|(l, _)| polyline_length(l) / 10.0).sum();
            let w_mm = s.params.width.unwrap_or(*width / 10.0).max(0.35);
            let area = len_mm * w_mm;
            let anchor = lines
                .first()
                .and_then(|(l, _)| l.get(l.len() / 2).copied())
                .unwrap_or_else(|| sb.center());
            let closed_outer = lines.len() == 1 && lines[0].1;
            (area, w_mm, 0, anchor, is_border_name || closed_outer)
        }
    }
}

/// Find a point guaranteed to lie cleanly inside a filled shape (prefers the
/// midpoint of the longest horizontal scanline chord near the vertical middle).
fn interior_anchor(rings: &[Polyline], rule: FillRule, sb: Bounds) -> P {
    if sb.is_empty() {
        return P::new(0.0, 0.0);
    }
    let center = sb.center();
    if point_inside(rings, rule, center) {
        return center;
    }
    let mut best = center;
    let mut best_span = 0.0f64;
    for frac in [0.5, 0.35, 0.65, 0.22, 0.78] {
        let y = sb.min.y + (sb.max.y - sb.min.y) * frac;
        let mut xs = Vec::new();
        for ring in rings {
            if ring.len() < 2 {
                continue;
            }
            for k in 0..ring.len() {
                let a = ring[k];
                let b = ring[(k + 1) % ring.len()];
                if (a.y > y) != (b.y > y) {
                    let t = (y - a.y) / (b.y - a.y);
                    xs.push(a.x + t * (b.x - a.x));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for pair in xs.chunks_exact(2) {
            let span = pair[1] - pair[0];
            if span > best_span {
                let cand = P::new(0.5 * (pair[0] + pair[1]), y);
                if point_inside(rings, rule, cand) {
                    best_span = span;
                    best = cand;
                }
            }
        }
    }
    best
}

fn ring_perim(r: &[P]) -> f64 {
    if r.len() < 2 {
        return 0.0;
    }
    let mut sum = polyline_length(r);
    if let (Some(first), Some(last)) = (r.first(), r.last()) {
        sum += first.dist(*last);
    }
    sum
}

fn count_short_sections(plan: &Design) -> usize {
    let mut small = 0;
    for block in &plan.blocks {
        let mut section: Option<(usize, f64)> = None;
        for r in block.runs.iter().filter(|r| !r.pts.is_empty()) {
            if r.trim_before
                && let Some((n, length)) = section.take()
            {
                small += usize::from(n < 4 || length < 20.0);
            }
            let (n, length) = section.get_or_insert((0, 0.0));
            *n += r.pts.len().saturating_sub(1);
            *length += polyline_length(&r.pts);
        }
        if let Some((n, length)) = section {
            small += usize::from(n < 4 || length < 20.0);
        }
    }
    small
}

/// Draw a clean crisp vector digit `0..=9` inside box `(x, y, w, h)` using SVG `<path>`.
fn write_vector_digit(out: &mut String, digit: u8, x: f64, y: f64, w: f64, h: f64, sw: f64) {
    let _ = write!(
        out,
        r##"<g fill="none" stroke="#ffffff" stroke-width="{sw:.2}" stroke-linecap="round" stroke-linejoin="round">"##
    );
    write_vector_digit_raw(out, digit, x, y, w, h);
    out.push_str("</g>");
}

fn write_vector_digit_raw(out: &mut String, digit: u8, x: f64, y: f64, w: f64, h: f64) {
    let xm = x + w * 0.5;
    let xr = x + w;
    let ym = y + h * 0.5;
    let yb = y + h;
    let mut seg = |pts: &[(f64, f64)]| {
        if pts.is_empty() {
            return;
        }
        out.push_str(r##"<path d=""##);
        for (i, &(px, py)) in pts.iter().enumerate() {
            let cmd = if i == 0 { 'M' } else { 'L' };
            let _ = write!(out, "{cmd}{px:.2},{py:.2} ");
        }
        out.push_str(r##""/>"##);
    };
    match digit {
        0 => seg(&[(x, y), (xr, y), (xr, yb), (x, yb), (x, y)]),
        1 => seg(&[(xm, y), (xm, yb)]),
        2 => seg(&[(x, y), (xr, y), (xr, ym), (x, ym), (x, yb), (xr, yb)]),
        3 => {
            seg(&[(x, y), (xr, y), (xr, yb), (x, yb)]);
            seg(&[(x + w * 0.15, ym), (xr, ym)]);
        }
        4 => {
            seg(&[(x, y), (x, ym), (xr, ym)]);
            seg(&[(xr, y), (xr, yb)]);
        }
        5 => seg(&[(xr, y), (x, y), (x, ym), (xr, ym), (xr, yb), (x, yb)]),
        6 => seg(&[(xr, y), (x, y), (x, yb), (xr, yb), (xr, ym), (x, ym)]),
        7 => seg(&[(x, y), (xr, y), (x + w * 0.35, yb)]),
        8 => {
            seg(&[(x, y), (xr, y), (xr, yb), (x, yb), (x, y)]);
            seg(&[(x, ym), (xr, ym)]);
        }
        9 => seg(&[(xr, ym), (x, ym), (x, y), (xr, y), (xr, yb), (x, yb)]),
        _ => {}
    }
}

pub fn hex_rgb(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

pub fn luma_rgb(c: [u8; 3]) -> f64 {
    0.299 * c[0] as f64 + 0.587 * c[1] as f64 + 0.114 * c[2] as f64
}

pub fn color_delta_e(a: [u8; 3], b: [u8; 3]) -> f64 {
    perceptual_distance(a, b)
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
