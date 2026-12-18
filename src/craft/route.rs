//! Zero-trim routing & industry under-cover sequencing ("先碎斑、后连通色藏底走线").
//!
//! Bridges ZigZag's multi-tier Rust route optimizer (`guarded_fill_graph` +
//! `optimize_region_order` with controlled same-thread retrace, satin auto-branching,
//! and inset edge-walk) directly into the end-to-end Master Digitizer pipeline and
//! Web/CLI exports, paired with lossless planarization and patch-first color ordering.

use crate::bezier;
use crate::boolean::{self, PathOp};
use crate::checks;
use crate::design::{self, Design};
use crate::document::{Document, Placement};
use crate::formats::perceptual_distance;
use crate::geom::{Bounds, FillRule, P, Polyline, point_inside};
use crate::params::Kind;
use crate::svg::{Geometry, Shape};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use super::inspect::{DensityGrid, luma_rgb};

/// Target embroidery machine class for trade-offs between color changes and trims.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MachineClass {
    /// Home single-needle machine (e.g. Brother M370M / PE800): human rethreads on
    /// every color change, so strictly favor `N colors = N color blocks`.
    #[default]
    SingleNeedle,
    /// Commercial multi-needle machine (e.g. Tajima / Melco / Brother PR): automatic
    /// needle switches take ~1.5 s, so allow splitting a covering color block when
    /// it saves >= 4 trims per extra color block.
    MultiNeedle,
}

/// Unified physical production overhead cost in seconds:
///   T_overhead = trims * 6.0 s + (color_blocks - 1) * T_color_change
/// where `T_color_change` is 35.0 s for a home single-needle machine (manual rethreading)
/// and 1.5 s for a commercial multi-needle machine (automatic needle switch).
pub fn production_overhead_secs(
    trims: usize,
    color_blocks: usize,
    machine_class: MachineClass,
) -> f64 {
    const TRIM_SECS: f64 = 6.0;
    let color_change_secs = match machine_class {
        MachineClass::SingleNeedle => 35.0,
        MachineClass::MultiNeedle => 1.5,
    };
    trims as f64 * TRIM_SECS + color_blocks.saturating_sub(1) as f64 * color_change_secs
}

impl MachineClass {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "multi" | "multi_needle" | "multineedle" | "commercial" | "industrial" | "pr"
            | "tajima" | "melco" => Self::MultiNeedle,
            _ => Self::SingleNeedle,
        }
    }

    pub fn infer_from_machine_id(machine_id: Option<&str>) -> Self {
        let Some(id) = machine_id else {
            return Self::SingleNeedle;
        };
        let low = id.to_ascii_lowercase();
        if low.contains("melco")
            || low.contains("tajima")
            || low.contains("barudan")
            || low.contains("ricoma")
            || low.contains("happy")
            || low.contains("_pr")
            || low.starts_with("pr")
            || low.contains("multi")
        {
            Self::MultiNeedle
        } else {
            Self::SingleNeedle
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SingleNeedle => "single",
            Self::MultiNeedle => "multi",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::SingleNeedle => "家用单针机（优先少换色）",
            Self::MultiNeedle => "商用多针机（极限少剪线）",
        }
    }
}

/// Plan a document using ZigZag's full multi-tier zero-trim router:
///   1. `guarded_fill_graph`: eliminates internal cuts inside multi-lobe Tatami fills.
///   2. `optimize_region_order`: Tier-1 fill tour, Tier-2 satin auto-branching,
///      Tier-3a stitched-graph same-thread retrace (`extra_running_mm`),
///      Tier-3b 0.25mm inset edge-walk, Tier-4 closest-join exits.
///
/// Fast screening planner (~30-50x faster than `plan_design_optimized`):
/// runs `guarded_fill_graph` (with under-cover travel & ±25° angle window) WITHOUT
/// the heavy multi-pass `optimize_region_order` search. Used to rank structural
/// candidates in milliseconds before running the full router once on the winner.
fn plan_design_fast(doc: &Document, extra_running_mm: f64) -> Design {
    if doc.shapes.is_empty() {
        return doc.plan();
    }
    let fill_ids: Vec<String> = doc
        .shapes
        .iter()
        .filter(|s| {
            matches!(s.geometry, Geometry::Fill { .. })
                && s.params.kind.unwrap_or(Kind::Fill) == Kind::Fill
                && !s.params.hidden()
        })
        .map(|s| s.id.clone())
        .collect();
    let mut options = doc.plan_options();
    options.allow_reorder_ordered = true;
    // Angles are already optimized once up-front by `optimize_internal_trim_angles`;
    // keeping `angle_route_window_deg = 0.0` avoids 5x redundant `tatami()` calls inside route trials.
    options.angle_route_window_deg = 0.0;
    if extra_running_mm.is_finite() && extra_running_mm > 0.0 {
        options.retrace_limit = extra_running_mm.clamp(0.0, 25.0) * 10.0;
        // Connected holed Tatami fills route internally with 0 trims via
        // multi-ring edge-walk in full optimization; enable it during fast
        // candidate ranking (without heavy iterative fill-graph replay) so
        // patch-first carved bases are scored accurately in milliseconds.
        options.fill_edge_walk_internal = (0..doc.shapes.len()).collect();
    }
    let _ = fill_ids;
    design::plan(&doc.name, &doc.shapes, &options)
}

/// Guarantees never returning more trims than a plain `doc.plan()`.
pub fn plan_design_optimized(doc: &Document, extra_running_mm: f64) -> Design {
    if doc.shapes.is_empty() {
        return doc.plan();
    }
    let fill_ids: Vec<String> = doc
        .shapes
        .iter()
        .filter(|s| {
            matches!(s.geometry, Geometry::Fill { .. })
                && s.params.kind.unwrap_or(Kind::Fill) == Kind::Fill
                && !s.params.hidden()
        })
        .map(|s| s.id.clone())
        .collect();
    let mut options = doc.plan_options();
    options.fill_graph_objects = fill_ids;
    options.record_fill_routes = true;
    // Unlock region_tour optimization on documents whose SVG IDs carry auto `_o=N` order tags.
    // Angles are persisted once up-front by `optimize_internal_trim_angles` so inner route trials stay fast.
    options.allow_reorder_ordered = true;
    options.angle_route_window_deg = 0.0;
    let (fg_plan, kept) = design::guarded_fill_graph(&doc.name, &doc.shapes, &options);
    let fg_trims = fg_plan.trim_count();
    options.fill_graph_objects = kept;
    if extra_running_mm.is_finite() && extra_running_mm > 0.0 {
        options.retrace_limit = extra_running_mm.clamp(0.0, 25.0) * 10.0;
    }
    let opt_plan = design::optimize_region_order(&doc.name, &doc.shapes, &options, fg_plan);
    if opt_plan.trim_count() <= fg_trims {
        opt_plan
    } else {
        let plain = doc.plan();
        if opt_plan.trim_count() <= plain.trim_count() {
            opt_plan
        } else {
            plain
        }
    }
}

/// Consolidate fragmented geometry before final routing to eliminate structural
/// trim explosions (redundant near-duplicate shades, meaningless micro-speckles,
/// and touching same-color fragments) while strictly protecting focal details
/// such as eyes, catchlights, stamens, and open stroke linework.
pub fn consolidate_for_low_trims(doc: &mut Document, aggressive: bool) -> Vec<String> {
    let mut notes = Vec::new();
    if doc.shapes.len() <= 6 {
        return notes;
    }

    // Pass 1: Merge redundant near-duplicate minor thread shades into dominant threads
    // (especially mottled/variegated intermediate greens/creams that multiply trims & difficulty
    // without improving real stitched appearance, while protecting unique dark eyes & white highlights).
    let color_thresh = if aggressive { 28.0 } else { 16.0 };
    let min_keep_colors = if aggressive { 3 } else { 4 };
    let mut color_areas: BTreeMap<[u8; 3], f64> = BTreeMap::new();
    let mut total_area = 0.0_f64;
    for s in &doc.shapes {
        if s.params.kind == Some(Kind::Skip) {
            continue;
        }
        let c = effective_color(s);
        let a = shape_area_mm2(s);
        *color_areas.entry(c).or_default() += a;
        total_area += a;
    }
    if color_areas.len() > min_keep_colors {
        let mut ranked: Vec<([u8; 3], f64)> = color_areas.into_iter().collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut remap: BTreeMap<[u8; 3], [u8; 3]> = BTreeMap::new();
        for i in (min_keep_colors..ranked.len()).rev() {
            let (minor_c, minor_area) = ranked[i];
            let minor_luma = luma_rgb(minor_c);
            let is_tiny_white_highlight =
                minor_luma > 235.0 && minor_area < total_area * 0.05;
            if is_tiny_white_highlight {
                continue;
            }
            // Protect unique dark eyes/ink outlines unless another dark shade is very close (<= 22).
            let max_dist = if minor_luma < 65.0 { 22.0 } else { color_thresh };
            if let Some(&(major_c, _major_area)) = ranked[..i]
                .iter()
                .filter(|&&(mc, ma)| {
                    let mc_luma = luma_rgb(mc);
                    let dark_safe = minor_luma >= 65.0 || mc_luma < 78.0;
                    dark_safe
                        && ma > minor_area * 1.25
                        && (mc_luma - minor_luma).abs() <= 45.0
                        && perceptual_distance(minor_c, mc) <= max_dist
                })
                .min_by(|a, b| {
                    perceptual_distance(minor_c, a.0)
                        .total_cmp(&perceptual_distance(minor_c, b.0))
                })
            {
                let target = remap.get(&major_c).copied().unwrap_or(major_c);
                remap.insert(minor_c, target);
            }
        }
        if !remap.is_empty() {
            let mut changed = 0usize;
            for s in &mut doc.shapes {
                let c = effective_color(s);
                if let Some(&to) = remap.get(&c) {
                    s.params.thread = Some(to);
                    changed += 1;
                }
            }
            if changed > 0 {
                let _ = doc.sync();
                notes.push(format!(
                    "归并 {} 组肉眼近同色线（涉及 {} 个对象），减少多余换色剪线",
                    remap.len(),
                    changed
                ));
            }
        }
    }

    // Pass 2: Absorb meaningless non-focal micro-speckles (strictly protecting
    // strokes, borders, and high-contrast eyes/catchlights).
    if doc.shapes.len() > 14 {
        let max_speck_mm2 = if aggressive { 3.5 } else { 1.6 };
        let boxes: Vec<Bounds> = doc.shapes.iter().map(shape_bounds).collect();
        let areas: Vec<f64> = doc.shapes.iter().map(shape_area_mm2).collect();
        let lumas: Vec<f64> = doc
            .shapes
            .iter()
            .map(|s| luma_rgb(effective_color(s)))
            .collect();
        let mut to_delete = Vec::new();
        for (i, s) in doc.shapes.iter().enumerate() {
            if s.params.kind == Some(Kind::Skip)
                || matches!(s.geometry, Geometry::Stroke { .. })
                || s.id.starts_with("edge_")
                || s.id.contains("border")
            {
                continue;
            }
            let a = areas[i];
            if a <= 0.0 || a >= max_speck_mm2 {
                continue;
            }
            let c_i = effective_color(s);
            let b_i = boxes[i];
            // Inspect nearest larger touching neighbor to test visual contrast.
            let mut best_neighbor: Option<(f64, f64)> = None; // (color_dist, |delta_luma|)
            for (j, b_j) in boxes.iter().enumerate() {
                if i == j || areas[j] < a * 2.0 || b_j.is_empty() || b_i.is_empty() {
                    continue;
                }
                if b_i.min.x <= b_j.max.x + 12.0
                    && b_j.min.x <= b_i.max.x + 12.0
                    && b_i.min.y <= b_j.max.y + 12.0
                    && b_j.min.y <= b_i.max.y + 12.0
                {
                    let d = perceptual_distance(c_i, effective_color(&doc.shapes[j]));
                    let dl = (lumas[i] - lumas[j]).abs();
                    if best_neighbor.is_none_or(|(bd, _)| d < bd) {
                        best_neighbor = Some((d, dl));
                    }
                }
            }
            let is_high_contrast_focal = best_neighbor
                .is_some_and(|(d, dl)| dl >= 110.0 || (d >= 75.0 && a >= 0.45));
            if is_high_contrast_focal {
                continue;
            }
            // NEVER delete a shape unless it is backed by another larger fill underneath
            // (or is a tiny < 0.5 mm² completely isolated stray speck); deleting an unbacked
            // edge patch punches a literal bare-cloth hole in the embroidery!
            let backed_by_fill = is_backed_by_other_fill(doc, i, &boxes, &areas);
            let is_low_contrast_speck = backed_by_fill
                && best_neighbor
                    .is_some_and(|(d, _)| d < if aggressive { 58.0 } else { 42.0 });
            let is_tiny_stray = best_neighbor.is_none() && a < if aggressive { 0.55 } else { 0.35 };
            if is_low_contrast_speck || is_tiny_stray {
                to_delete.push(i);
            }
        }
        // Keep at least 6 shapes so we never gut a minimal artwork.
        let max_rm = doc.shapes.len().saturating_sub(6);
        if to_delete.len() > max_rm {
            to_delete.truncate(max_rm);
        }
        if !to_delete.is_empty() && doc.delete_many(&to_delete).is_ok() {
            let _ = doc.sync();
            notes.push(format!("吸收 {} 个非焦点微碎斑点以消除碎跳线", to_delete.len()));
        }
    }

    // Pass 3: Unite touching/overlapping same-color fill fragments so they become
    // continuous shapes with zero inter-object trims.
    let merged_clusters = unite_touching_same_color_fills(doc, if aggressive { 6.0 } else { 3.5 });
    if merged_clusters > 0 {
        notes.push(format!("合并 {merged_clusters} 组相邻同色色块，消除块间剪线"));
    }

    notes
}

/// Unite same-color fills whose bounding boxes and vertices touch within `tol_units`
/// (1/10 mm), inheriting the dominant (largest-area) shape's clean stitch angle and
/// sealing sub-millimeter micro-cracks between fused fragments.
pub(crate) fn unite_touching_same_color_fills(doc: &mut Document, tol_units: f64) -> usize {
    let mut merged_count = 0usize;
    for _pass in 0..3 {
        let boxes: Vec<Bounds> = doc.shapes.iter().map(shape_bounds).collect();
        let n = doc.shapes.len();
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for i in 0..n {
            if !is_mergeable_fill(&doc.shapes[i]) || boxes[i].is_empty() {
                continue;
            }
            let ci = effective_color(&doc.shapes[i]);
            for j in (i + 1)..n {
                if !is_mergeable_fill(&doc.shapes[j]) || boxes[j].is_empty() {
                    continue;
                }
                if effective_color(&doc.shapes[j]) != ci {
                    continue;
                }
                if !bboxes_within(boxes[i], boxes[j], tol_units) {
                    continue;
                }
                if shapes_nearly_touch(&doc.shapes[i], &doc.shapes[j], tol_units) {
                    adj[i].push(j);
                    adj[j].push(i);
                }
            }
        }
        let mut visited = vec![false; n];
        let mut clusters: Vec<Vec<usize>> = Vec::new();
        for i in 0..n {
            if visited[i] || adj[i].is_empty() {
                continue;
            }
            let mut stack = vec![i];
            let mut comp = Vec::new();
            visited[i] = true;
            while let Some(u) = stack.pop() {
                comp.push(u);
                for &v in &adj[u] {
                    if !visited[v] {
                        visited[v] = true;
                        stack.push(v);
                    }
                }
            }
            if comp.len() >= 2 {
                let total_verts: usize = comp.iter().map(|&idx| shape_verts(&doc.shapes[idx])).sum();
                if total_verts <= 12000 {
                    comp.sort_unstable();
                    clusters.push(comp);
                }
            }
        }
        if clusters.is_empty() {
            break;
        }
        // Apply cluster merges via stable UIDs so earlier merges don't invalidate later indices.
        let uids: Vec<usize> = doc.shapes.iter().map(|s| s.uid).collect();
        let mut did_any = false;
        for comp in clusters {
            let mut resolved: Vec<usize> = comp
                .iter()
                .filter_map(|&orig| {
                    let uid = uids[orig];
                    doc.shapes.iter().position(|s| s.uid == uid)
                })
                .collect();
            resolved.sort_unstable();
            resolved.dedup();
            if resolved.len() < 2 {
                continue;
            }
            // Put the largest-area fill first so the unified Tatami block inherits
            // the dominant region's clean stitch angle & parameters (not a tiny speck's).
            if let Some((best_pos, _)) = resolved
                .iter()
                .enumerate()
                .max_by(|&(_, &a), &(_, &b)| {
                    shape_area_mm2(&doc.shapes[a]).total_cmp(&shape_area_mm2(&doc.shapes[b]))
                })
                && best_pos > 0
            {
                resolved.swap(0, best_pos);
            }
            let survivor_uid = doc.shapes[resolved[0]].uid;
            if doc.pathfinder(&resolved, PathOp::Unite).is_ok() {
                merged_count += 1;
                did_any = true;
                // Physical-resolution morphological closing & pinhole sealing:
                // A 40wt thread is 0.40 mm wide, so crevices <= 1.1 mm wide or interior
                // pinholes < 2.0 mm² cannot resolve cleanly in Tatami—seal them into one
                // smooth unified region while preserving real > 1.5 mm clefts & spots!
                if tol_units >= 3.0
                    && let Some(si) = doc.shapes.iter().position(|s| s.uid == survivor_uid)
                    && let Geometry::Fill { rings, rule } = &doc.shapes[si].geometry
                {
                    let close_u = 5.5; // 0.55 mm radius -> seals crevices <= 1.1 mm wide
                    let grown = boolean::offset(rings, *rule, close_u);
                    if !grown.is_empty() {
                        let mut closed = boolean::offset(&grown, FillRule::EvenOdd, -close_u);
                        // Also drop tiny sub-resolvable interior pinholes (< 2.0 mm² = 200 u²),
                        // keeping all outer rings (positive/largest) and real holes >= 2.0 mm².
                        if closed.len() >= 2 {
                            let max_area = closed
                                .iter()
                                .map(|r| boolean::ring_area(r))
                                .fold(0.0f64, f64::max);
                            closed.retain(|r| {
                                let a = boolean::ring_area(r);
                                a >= 200.0 || a >= max_area * 0.5
                            });
                        }
                        if !closed.is_empty() && closed.len() < rings.len() {
                            let bp = bezier::from_rings(&closed, 0.45);
                            if !bp.is_empty() {
                                let _ = doc.set_paths(&[(si, bp)]);
                            }
                        }
                    }
                }
            }
        }
        if !did_any {
            break;
        }
        let _ = doc.sync();
    }
    merged_count
}

/// Build up to `max_finalists` top distinct planarized + color-ordered candidate
/// documents (ranked in milliseconds via `plan_design_fast`), preserving Tier-B
/// focal details and outer borders on top.
fn build_planar_finalists(
    doc: &Document,
    extra_running_mm: f64,
    allow_layered_conversion: bool,
    max_finalists: usize,
) -> Vec<(Document, &'static str)> {
    if doc.shapes.len() < 4 || max_finalists == 0 {
        return Vec::new();
    }
    let has_heavy_feathering = doc
        .shapes
        .iter()
        .filter(|s| s.params.feather.unwrap_or(0.0) >= 0.4)
        .count()
        >= 3;
    if has_heavy_feathering && !allow_layered_conversion {
        return Vec::new();
    }

    let mut planar = doc.clone();
    // CRITICAL: `build_planar_finalists` already carves lower fills with exact
    // pull-comp overlap rims! Leave `remove_overlaps = false` so `doc.plan()`
    // NEVER double-carves shapes in the reverse order after topological reordering
    // (double-carving opens bare-cloth moats between adjacent fills!).
    planar.settings.remove_overlaps = false;
    // Planarized shapes have NO solid base underneath after carving, so inward
    // row-end `feather` shrinkage would expose bare cloth — zero `feather` on
    // carved planar finalists so every fill seals 100% onto its overlap rim!
    if has_heavy_feathering {
        for s in &mut planar.shapes {
            if matches!(s.geometry, Geometry::Fill { .. }) {
                s.params.feather = Some(0.0);
            }
        }
    }

    let n = planar.shapes.len();
    let boxes: Vec<Bounds> = planar.shapes.iter().map(shape_bounds).collect();
    let is_carvable_fill: Vec<bool> = planar
        .shapes
        .iter()
        .map(|s| {
            s.params.kind != Some(Kind::Skip)
                && matches!(s.geometry, Geometry::Fill { .. })
                && !s.id.starts_with("edge_")
                && !s.id.contains("border")
        })
        .collect();

    // First-principles physical seam overlap: derived directly from pull compensation
    // + thread radius margin (~0.45 mm per side). Thin ribbons/veins naturally shrink to
    // empty under this offset and therefore do NOT carve lower fills; the post-carve
    // occlusion DAG below automatically preserves their exact z-order!
    let mut inset_above: Vec<Option<Vec<Polyline>>> = vec![None; n];
    for i in 0..n {
        if !is_carvable_fill[i] {
            continue;
        }
        if let Geometry::Fill { rings, rule } = &planar.shapes[i].geometry {
            // Only carve lower fills under patches >= ~0.70 mm wide (so thin fill veins
            // stay uncarved on top). Inset the carved hole by 0.25 mm isotropically:
            // pull compensation only expands ALONG the stitch angle (0.0 mm perpendicular),
            // so a 0.25 mm isotropic overlap guarantees zero bare-cloth cracks at 3-way
            // corners and edges parallel to stitch rows, without swallowing small spots.
            let core_check = boolean::offset(rings, *rule, -3.5);
            if !core_check.is_empty() {
                let shrunk = boolean::offset(rings, *rule, -2.5);
                if !shrunk.is_empty() {
                    inset_above[i] = Some(shrunk);
                }
            }
        }
    }

    let mut path_edits: Vec<(usize, bezier::BezPath)> = Vec::new();
    let mut dead_indices: Vec<usize> = Vec::new();
    for i in 0..n {
        if !is_carvable_fill[i] {
            continue;
        }
        let mut blockers: Vec<Vec<Polyline>> = Vec::new();
        for j in (i + 1)..n {
            if !is_carvable_fill[j] || !bboxes_within(boxes[i], boxes[j], 0.5) {
                continue;
            }
            if let Some(ref poly) = inset_above[j] {
                blockers.push(poly.clone());
            }
        }
        if blockers.is_empty() {
            continue;
        }
        let blocker_union = boolean::union_normalized(&blockers);
        if blocker_union.is_empty() {
            continue;
        }
        if let Geometry::Fill { rings, rule } = &planar.shapes[i].geometry {
            let carved = boolean::difference(rings, *rule, &blocker_union);
            let kept_rings: Vec<Polyline> = carved
                .into_iter()
                // Keep narrow perimeter rims down to 0.12 mm² so carving never leaves bare-cloth gaps
                // inside outer borders or along leaf silhouettes.
                .filter(|r| r.len() >= 3 && boolean::ring_area(r) >= 12.0)
                .collect();
            if kept_rings.is_empty() {
                dead_indices.push(i);
            } else {
                let bp = bezier::from_rings(&kept_rings, 0.45);
                if !bp.is_empty() {
                    path_edits.push((i, bp));
                }
            }
        }
    }

    if !path_edits.is_empty() {
        let _ = planar.set_paths(&path_edits);
    }
    if !dead_indices.is_empty() {
        let _ = planar.delete_many(&dead_indices);
    }
    // First-principles bare-cloth coverage invariant: once lower fills have been
    // carved away beneath upper fills, those upper fills now sit DIRECTLY on bare
    // cloth! A 40wt thread is ~0.40 mm wide, so any fill on bare cloth with
    // spacing > 0.40 mm or no underlay will expose bare-cloth slivers between rows.
    // Tighten spacing to <= 0.40 mm and enable underlay on broad carved fills.
    if !path_edits.is_empty() || !dead_indices.is_empty() {
        for s in &mut planar.shapes {
            if matches!(s.geometry, Geometry::Fill { .. })
                && s.params.kind != Some(Kind::Skip)
                && !s.id.starts_with("edge_")
                && !s.id.contains("border")
            {
                if s.params.spacing.is_some_and(|sp| sp > 0.40) {
                    s.params.spacing = Some(0.40);
                }
                if shape_area_mm2(s) >= 4.0 && s.params.underlay == Some(false) {
                    s.params.underlay = Some(true);
                }
            }
        }
    }
    let _ = planar.sync();
    let _ = unite_touching_same_color_fills(&mut planar, 6.0);

    // Build the exact post-carve occlusion DAG:
    // Axiom: Two shapes (i < j) may swap sewing order IFF their post-carve visible
    // footprints are disjoint. Any pair where `i` still significantly overlaps `j`
    // (uncarved veins, narrow details, strokes, or stacked layers) gets a hard
    // directed edge `i -> j` that NO color ordering is allowed to violate!
    let (adj, in_deg, is_border) = build_post_carve_occlusion_dag(&planar);

    // Measure per-color island count & area BEFORE planar carving so punching 30+ holes
    // into a single connected `base_fill` doesn't fool the sorter into mistaking the
    // carved base for a fragmented patch color!
    let mut orig_islands: BTreeMap<[u8; 3], usize> = BTreeMap::new();
    let mut orig_area: BTreeMap<[u8; 3], f64> = BTreeMap::new();
    for s in &doc.shapes {
        if s.params.kind == Some(Kind::Skip)
            || s.id.starts_with("edge_")
            || s.id.contains("border")
        {
            continue;
        }
        let c = effective_color(s);
        *orig_islands.entry(c).or_default() += shape_outer_island_count(s);
        *orig_area.entry(c).or_default() += shape_area_mm2(s);
    }

    let mut color_first_pos: BTreeMap<[u8; 3], usize> = BTreeMap::new();
    let mut color_total_area: BTreeMap<[u8; 3], f64> = BTreeMap::new();
    for (i, s) in planar.shapes.iter().enumerate() {
        if s.params.kind == Some(Kind::Skip) || is_border[i] {
            continue;
        }
        let c = effective_color(s);
        color_first_pos.entry(c).or_insert(i);
        *color_total_area.entry(c).or_default() += shape_area_mm2(s);
    }
    if color_total_area.len() < 2 {
        return Vec::new();
    }

    let colors_vec: Vec<[u8; 3]> = color_total_area.keys().copied().collect();
    let island_count = |c: &[u8; 3]| -> usize { orig_islands.get(c).copied().unwrap_or(1) };
    let pre_area = |c: &[u8; 3]| -> f64 { orig_area.get(c).copied().unwrap_or(0.0) };

    // First-principles Patch-First ordering:
    // 1. Multi-island scattered patch colors (orig_islands >= 2) sew FIRST so their
    //    cross-island travel hides cleanly under the connected base sewn after them.
    // 2. Single-island connected colors (orig_islands <= 1) sew AFTER patches, largest
    //    base first and smaller outer rims/accents on top (never burying thin rims!).
    let mut order_patch_first = colors_vec.clone();
    order_patch_first.sort_by(|a, b| {
        let ca = island_count(a);
        let cb = island_count(b);
        let a_multi = ca >= 2;
        let b_multi = cb >= 2;
        b_multi
            .cmp(&a_multi)
            .then_with(|| {
                if a_multi {
                    cb.cmp(&ca)
                        .then_with(|| luma_rgb(*b).total_cmp(&luma_rgb(*a)))
                        .then_with(|| pre_area(a).total_cmp(&pre_area(b)))
                } else {
                    pre_area(b).total_cmp(&pre_area(a))
                }
            })
    });

    let mut order_pure_conn = colors_vec.clone();
    order_pure_conn.sort_by(|a, b| {
        island_count(b)
            .cmp(&island_count(a))
            .then_with(|| pre_area(a).total_cmp(&pre_area(b)))
    });

    let mut order_light_to_dark = colors_vec.clone();
    order_light_to_dark.sort_by(|a, b| luma_rgb(*b).total_cmp(&luma_rgb(*a)));

    let mut order_grouped_orig = colors_vec;
    order_grouped_orig.sort_by_key(|c| color_first_pos[c]);

    let candidates: [(&'static str, Vec<[u8; 3]>); 4] = [
        ("先碎斑后连通色藏底走线", order_patch_first),
        ("按连通度排层藏底走线", order_pure_conn),
        ("先浅后深藏底走线", order_light_to_dark),
        ("平面分区按色归并", order_grouped_orig),
    ];

    let mut seen_perms: HashSet<Vec<usize>> = HashSet::new();
    let mut scored: Vec<(usize, usize, Document, &'static str)> = Vec::new();

    for (label, col_order) in candidates {
        let color_rank: HashMap<[u8; 3], usize> = col_order
            .iter()
            .enumerate()
            .map(|(r, &c)| (c, r))
            .collect();
        let perm = topo_sort_by_color_preference(&planar, &adj, &in_deg, &is_border, &color_rank);
        if !seen_perms.insert(perm.clone()) {
            continue;
        }

        let mut cand = planar.clone();
        reorder_shapes_by_perm(&mut cand, &perm);
        let _ = cand.sync();
        let fast = plan_design_fast(&cand, extra_running_mm);
        scored.push((fast.trim_count(), fast.blocks.len(), cand, label));
    }

    scored.sort_by_key(|(t, b, _, _)| (*t, *b));
    scored
        .into_iter()
        .take(max_finalists)
        .map(|(_, _, doc, label)| (doc, label))
        .collect()
}

/// Exact post-carve occlusion DAG: adds directed edge `i -> j` (for `i < j`)
/// whenever shape `i` still physically overlaps shape `j` after carving, or
/// whenever `j` is an outer border wrapping interior shape `i`.
/// Guaranteed acyclic because every edge goes strictly from lower index to higher index.
fn build_post_carve_occlusion_dag(doc: &Document) -> (Vec<Vec<usize>>, Vec<usize>, Vec<bool>) {
    let m = doc.shapes.len();
    let boxes: Vec<Bounds> = doc.shapes.iter().map(shape_bounds).collect();
    let areas: Vec<f64> = doc.shapes.iter().map(shape_area_mm2).collect();
    let is_border: Vec<bool> = doc
        .shapes
        .iter()
        .map(|s| s.id.starts_with("edge_") || s.id.contains("border"))
        .collect();

    let mut adj = vec![Vec::new(); m];
    let mut in_deg = vec![0usize; m];

    for i in 0..m {
        if doc.shapes[i].params.kind == Some(Kind::Skip) {
            continue;
        }
        for j in (i + 1)..m {
            if doc.shapes[j].params.kind == Some(Kind::Skip) {
                continue;
            }
            let must_precede = if is_border[j] && !is_border[i] {
                true
            } else if !bboxes_within(boxes[i], boxes[j], 0.5) {
                false
            } else {
                shapes_still_occlude(&doc.shapes[i], &doc.shapes[j], areas[j])
            };
            if must_precede {
                adj[i].push(j);
                in_deg[j] += 1;
            }
        }
    }
    (adj, in_deg, is_border)
}

/// True if earlier shape `lower` still significantly overlaps later shape `upper`'s
/// visible interior core after planar carving, meaning swapping them would bury
/// `upper` under `lower`.
///
/// First-principles check:
/// - Compute `upper_core = offset(upper, -seam_margin)` (the interior strictly inside
///   the deliberate pull-comp seam overlap rim).
/// - If `upper_core` is non-empty, `lower` only occludes `upper` when `lower` still
///   covers `upper_core` (a cleanly carved patch has 0 core overlap even if its
///   0.5 mm perimeter rim is 30–40% of its total area!).
/// - If `upper_core` is empty (a thin vein or hairline < ~1.1 mm wide that could NOT
///   be safely carved), any significant overlap with `upper` itself creates a hard
///   occlusion edge `lower -> upper` so thin veins are NEVER buried!
fn shapes_still_occlude(lower: &Shape, upper: &Shape, upper_area_mm2: f64) -> bool {
    match (&lower.geometry, &upper.geometry) {
        (
            Geometry::Fill {
                rings: lr,
                rule: lrule,
            },
            Geometry::Fill {
                rings: ur,
                rule: urule,
            },
        ) => {
            if lr.is_empty() || ur.is_empty() || upper_area_mm2 <= 1e-4 {
                return false;
            }
            let seam_margin_u = -3.5;
            let core = boolean::offset(ur, *urule, seam_margin_u);
            let core_area_mm2: f64 = core.iter().map(|r| boolean::ring_area(r) / 100.0).sum();
            if core_area_mm2 >= 0.4 {
                let shared = boolean::pathfinder(
                    &[(lr.clone(), *lrule), (core, FillRule::EvenOdd)],
                    PathOp::Intersect,
                );
                let overlap_mm2: f64 = shared.iter().map(|r| boolean::ring_area(r) / 100.0).sum();
                overlap_mm2 >= 0.25 && (overlap_mm2 / core_area_mm2) >= 0.15
            } else {
                let shared = boolean::pathfinder(
                    &[(lr.clone(), *lrule), (ur.clone(), *urule)],
                    PathOp::Intersect,
                );
                let overlap_mm2: f64 = shared.iter().map(|r| boolean::ring_area(r) / 100.0).sum();
                overlap_mm2 >= 0.20 && (overlap_mm2 / upper_area_mm2) >= 0.25
            }
        }
        (Geometry::Fill { rings, rule }, Geometry::Stroke { lines, .. }) => {
            stroke_hits_fill(lines, rings, *rule)
        }
        (Geometry::Stroke { lines, .. }, Geometry::Fill { rings, rule }) => {
            stroke_hits_fill(lines, rings, *rule)
        }
        (Geometry::Stroke { lines: la, .. }, Geometry::Stroke { lines: lb, .. }) => {
            strokes_near_each_other(la, lb, 6.0)
        }
    }
}

fn stroke_hits_fill(lines: &[(Polyline, bool)], rings: &[Polyline], rule: FillRule) -> bool {
    for (pts, _) in lines {
        if pts.is_empty() {
            continue;
        }
        let step = (pts.len() / 24).max(1);
        for (k, &p) in pts.iter().enumerate() {
            if k % step == 0 && point_inside(rings, rule, p) {
                return true;
            }
            if k + 1 < pts.len() && k % step == 0 {
                let mid = P::new(0.5 * (p.x + pts[k + 1].x), 0.5 * (p.y + pts[k + 1].y));
                if point_inside(rings, rule, mid) {
                    return true;
                }
            }
        }
    }
    false
}

fn strokes_near_each_other(
    la: &[(Polyline, bool)],
    lb: &[(Polyline, bool)],
    tol_u: f64,
) -> bool {
    let tol2 = tol_u * tol_u;
    for (pa, _) in la {
        let sa = (pa.len() / 20).max(1);
        for &a in pa.iter().step_by(sa) {
            for (pb, _) in lb {
                let sb = (pb.len() / 20).max(1);
                for &b in pb.iter().step_by(sb) {
                    let dx = a.x - b.x;
                    let dy = a.y - b.y;
                    if dx * dx + dy * dy <= tol2 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Kahn priority topological sort: emits a permutation strictly respecting every
/// occlusion edge `i -> j` while greedily keeping same-color blocks contiguous
/// and following the candidate's `color_rank` preference.
fn topo_sort_by_color_preference(
    doc: &Document,
    adj: &[Vec<usize>],
    initial_in_deg: &[usize],
    is_border: &[bool],
    color_rank: &HashMap<[u8; 3], usize>,
) -> Vec<usize> {
    let m = doc.shapes.len();
    let mut in_deg = initial_in_deg.to_vec();
    let mut ready: Vec<usize> = (0..m).filter(|&i| in_deg[i] == 0).collect();
    let mut perm = Vec::with_capacity(m);
    let mut last_color: Option<[u8; 3]> = None;

    while !ready.is_empty() {
        let best_pos = ready
            .iter()
            .enumerate()
            .min_by_key(|&(_, &u)| {
                let c = effective_color(&doc.shapes[u]);
                let same_color_pen = if last_color == Some(c) { 0usize } else { 1usize };
                let rank = color_rank.get(&c).copied().unwrap_or(usize::MAX / 2);
                (is_border[u], same_color_pen, rank, u)
            })
            .map(|(pos, _)| pos)
            .unwrap();
        let u = ready.swap_remove(best_pos);
        perm.push(u);
        if doc.shapes[u].params.kind != Some(Kind::Skip) {
            last_color = Some(effective_color(&doc.shapes[u]));
        }
        for &v in &adj[u] {
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                ready.push(v);
            }
        }
    }
    perm
}

/// Ultra-fast (~0.2 ms) top-surface visible color rasterizer over final stitched
/// `Design.blocks` in exact sewing order. Used as a first-principles physical
/// conservation gate so NO route/reorder optimization can silently bury an
/// existing thread color underneath a later-sewn fill.
pub fn visible_color_pixels(design: &Design, grid_size: usize) -> BTreeMap<[u8; 3], usize> {
    let b = design.bounds();
    if b.is_empty() || grid_size < 16 {
        return BTreeMap::new();
    }
    let span = b.width().max(b.height()).max(1.0);
    let scale = (grid_size as f64 - 2.0) / span;
    let mm_per_px = (span / 10.0) / (grid_size as f64 - 2.0);
    // Physical 40wt thread radius (~0.20 mm) in raster pixels (rounded to nearest
    // pixel so a 0.40 mm stitch isn't inflated to a 1.9 mm 3x3 block on 100 mm designs).
    let rad = ((0.20 / mm_per_px).round() as isize).clamp(0, 2);
    let w = grid_size;
    let h = grid_size;
    let mut canvas: Vec<Option<[u8; 3]>> = vec![None; w * h];

    let to_px = |p: P| -> (isize, isize) {
        (
            ((p.x - b.min.x) * scale).round() as isize + 1,
            ((p.y - b.min.y) * scale).round() as isize + 1,
        )
    };
    let mut stamp = |cx: isize, cy: isize, col: [u8; 3]| {
        for dy in -rad..=rad {
            let yy = cy + dy;
            if yy < 0 || yy >= h as isize {
                continue;
            }
            let row = (yy as usize) * w;
            for dx in -rad..=rad {
                let xx = cx + dx;
                if xx >= 0 && xx < w as isize {
                    canvas[row + xx as usize] = Some(col);
                }
            }
        }
    };

    for blk in &design.blocks {
        let col = blk.color;
        for run in &blk.runs {
            if run.pts.len() < 2 {
                continue;
            }
            for seg in run.pts.windows(2) {
                let (x0, y0) = to_px(seg[0]);
                let (x1, y1) = to_px(seg[1]);
                let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
                for s in 0..=steps {
                    let t = s as f64 / steps as f64;
                    let cx = (x0 as f64 + (x1 - x0) as f64 * t).round() as isize;
                    let cy = (y0 as f64 + (y1 - y0) as f64 * t).round() as isize;
                    stamp(cx, cy, col);
                }
            }
        }
    }

    let mut counts: BTreeMap<[u8; 3], usize> = BTreeMap::new();
    for px in canvas.into_iter().flatten() {
        *counts.entry(px).or_default() += 1;
    }
    counts
}

/// First-principles visual conservation gate: every distinct thread color that
/// accounted for >= 0.5% of the visible stitched surface in `base` must retain
/// at least 78% of its top-surface visible pixel coverage in `cand` — unless it
/// was explicitly consolidated into a near-duplicate shade (`ΔE <= 32`) that is
/// still visibly present in `cand`.
pub fn preserves_visible_colors(base: &Design, cand: &Design) -> bool {
    let base_cov = visible_color_pixels(base, 240);
    let cand_cov = visible_color_pixels(cand, 240);
    let base_tot: usize = base_cov.values().sum();
    if base_tot < 20 {
        return true;
    }
    let cand_present: HashSet<[u8; 3]> = cand.blocks.iter().map(|b| b.color).collect();
    for (col, &base_px) in &base_cov {
        if base_px < 10 || (base_px as f64 / base_tot as f64) < 0.005 {
            continue;
        }
        if cand_present.contains(col) {
            let cand_px = cand_cov.get(col).copied().unwrap_or(0);
            if cand_px * 100 < base_px * 78 {
                if std::env::var_os("ZIGZAG_DEBUG_ROUTE").is_some() {
                    eprintln!(
                        "[vis-debug] color #{:02x}{:02x}{:02x} dropped: base_px={base_px} cand_px={cand_px} ({:.1}%)",
                        col[0],
                        col[1],
                        col[2],
                        100.0 * cand_px as f64 / base_px as f64
                    );
                }
                return false;
            }
        } else {
            // If a color vanished completely (0 stitches / 0 visible pixels), only
            // allow it when a near-duplicate shade exists in `cand` (legitimate
            // `consolidate_for_low_trims` color merge). A distinct color disappearing
            // means it was completely buried or carved away -> hard veto!
            let merged_into_near_shade = cand_present.iter().any(|other| {
                perceptual_distance(*col, *other) <= 32.0
                    && (luma_rgb(*col) - luma_rgb(*other)).abs() <= 50.0
                    && cand_cov.get(other).copied().unwrap_or(0) >= base_px / 2
            });
            if !merged_into_near_shade {
                return false;
            }
        }
    }
    true
}

/// Lossless Planarization + Industry "Patch-First Underpathing" (`先碎斑、后连通色藏底走线`):
///
/// 1. Separates Tier-A body/patch fills (`area >= 2.5 mm²`) from Tier-B tiny focal
///    details (`< 2.5 mm²`, open strokes, outer borders).
/// 2. Subtracts overlapping later Tier-A fills (inset by 0.3 mm for pull-comp seam
///    overlap) from earlier Tier-A fills so all Tier-A color layers become strictly
///    non-overlapping in visible area — enabling arbitrary color-block reordering
///    with ZERO hidden double-layer bulk and ZERO broken occlusion!
/// 3. Fast-screens all 4 physical color orders and runs full `plan_design_optimized`
///    in parallel across CPU cores on the top 2 finalists + baseline.
/// 4. Adopts the winner ONLY if it strictly reduces trims (or cuts color blocks
///    at equal trims) with zero exposed-travel regression and safe density.
pub fn planarize_and_patch_first(
    doc: &mut Document,
    extra_running_mm: f64,
    allow_layered_conversion: bool,
) -> Option<String> {
    let finalists = build_planar_finalists(doc, extra_running_mm, allow_layered_conversion, 2);
    if finalists.is_empty() {
        return None;
    }

    // Evaluate baseline + top 2 planar finalists concurrently with full `plan_design_optimized`.
    let (base_plan, results) = std::thread::scope(|s| {
        let base_h = s.spawn(|| plan_design_optimized(doc, extra_running_mm));
        let handles: Vec<_> = finalists
            .iter()
            .map(|(cand, label)| {
                let lbl = *label;
                s.spawn(move || (plan_design_optimized(cand, extra_running_mm), lbl))
            })
            .collect();
        let base_plan = base_h.join().expect("base plan thread");
        let results: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().expect("planar candidate thread"))
            .collect();
        (base_plan, results)
    });

    let base_trims = base_plan.trim_count();
    let base_blocks = base_plan.blocks.len();
    let base_stitches = base_plan.stitch_count();
    let base_exposed = exposed_count(&base_plan);
    let base_peak = DensityGrid::of(&base_plan).peak();

    let mut best_win: Option<(usize, usize, usize, &'static str)> = None;
    for (idx, (cand_plan, label)) in results.into_iter().enumerate() {
        let c_trims = cand_plan.trim_count();
        let c_blocks = cand_plan.blocks.len();
        let c_stitches = cand_plan.stitch_count();
        let c_exposed = exposed_count(&cand_plan);
        let c_peak = DensityGrid::of(&cand_plan).peak();

        if c_stitches < (base_stitches as f64 * 0.55) as usize
            || c_exposed > base_exposed
            || (c_peak >= 16.0 && c_peak > base_peak + 1.0)
            || !preserves_visible_colors(&base_plan, &cand_plan)
        {
            continue;
        }
        let strictly_better =
            c_trims < base_trims || (c_trims == base_trims && c_blocks + 1 < base_blocks);
        if !strictly_better {
            continue;
        }
        if best_win
            .as_ref()
            .is_none_or(|&(_, bt, bb, _)| (c_trims, c_blocks) < (bt, bb))
        {
            best_win = Some((idx, c_trims, c_blocks, label));
        }
    }

    if let Some((win_idx, new_trims, new_blocks, label)) = best_win {
        *doc = finalists.into_iter().nth(win_idx).unwrap().0;
        Some(format!(
            "{label}：剪线 {base_trims} → {new_trims} 次，色段 {base_blocks} → {new_blocks} 段"
        ))
    } else {
        None
    }
}

/// Persist split-eliminating ±25° fill angles directly into `doc.shapes` so both
/// plain `doc.plan()` and SVG exports inherit the lower-trim stitch orientation.
pub fn optimize_internal_trim_angles(doc: &mut Document) -> Option<String> {
    let opt = doc.plan_options();
    let f = &opt.fabric;
    let mut adjusted = 0usize;
    let mut saved_sections = 0usize;
    for shape in &mut doc.shapes {
        if shape.params.hidden()
            || shape.params.kind.unwrap_or(Kind::Fill) != Kind::Fill
            || shape.params.motif.is_some()
        {
            continue;
        }
        let Geometry::Fill { rings, rule } = &shape.geometry else {
            continue;
        };
        let base_deg = shape.params.fill_angle();
        let make_params = |deg: f64| crate::stitch::fill::FillParams {
            angle: deg.to_radians(),
            spacing: shape.params.fill_spacing(f) * 10.0,
            len: shape.params.fill_len(f) * 10.0,
            inset: 0.0,
            pull: shape.params.fill_pull(f) * 10.0,
            stagger: 4,
            bottom_up: opt.hat_order,
            min_stitch: opt.min_stitch,
            origin: shape.origin,
            pattern: None,
            entry_target: None,
            exit_target: None,
            feather: shape.params.fill_feather() * 10.0,
        };
        let base_secs = crate::stitch::fill::tatami(rings, *rule, &make_params(base_deg)).len();
        if base_secs <= 1 {
            continue;
        }
        let mut best_deg = base_deg;
        let mut best_secs = base_secs;
        for delta in [-24.0_f64, -16.0, -8.0, 8.0, 16.0, 24.0] {
            let cand_deg = (base_deg + delta).rem_euclid(180.0);
            let secs = crate::stitch::fill::tatami(rings, *rule, &make_params(cand_deg)).len();
            if secs > 0 && secs < best_secs {
                best_secs = secs;
                best_deg = cand_deg;
            }
        }
        if best_secs < base_secs {
            shape.params.angle = Some((best_deg * 10.0).round() / 10.0);
            adjusted += 1;
            saved_sections += base_secs - best_secs;
        }
    }
    if adjusted > 0 {
        let _ = doc.sync();
        Some(format!(
            "动态针角消分叉（±25°）：优化 {adjusted} 个凹面色块，消除 {saved_sections} 处内部断段"
        ))
    } else {
        None
    }
}

/// Cartoon Thin-Outline Skeletonization + Eulerian Single-Stroke Walk:
///
/// Detects fragmented thin outline `Geometry::Fill` ribbons (`est_w <= 1.15..1.45 mm`,
/// slender perimeter-to-width ratio, non-solid footprint — e.g. cartoon ink linework)
/// of the same thread color, extracts their 1-px centerline via Zhang-Suen thinning,
/// joins branching T/Y-junctions into continuous Eulerian paths via `stitch::stroke::joined`,
/// and replaces the fragmented fills with one unified bean-stitch (`r=3`) stroke ONLY when
/// it strictly cuts trims with safe density and zero extra exposed travel.
pub fn skeletonize_thin_outlines_to_strokes(
    doc: &mut Document,
    extra_running_mm: f64,
    aggressive: bool,
) -> Option<String> {
    let mut by_color: BTreeMap<[u8; 3], Vec<usize>> = BTreeMap::new();
    for (i, s) in doc.shapes.iter().enumerate() {
        if is_thin_outline_fill(s, aggressive) {
            by_color.entry(effective_color(s)).or_default().push(i);
        }
    }
    if by_color.is_empty() {
        return None;
    }

    let mut total_replaced = 0usize;
    let mut total_groups = 0usize;
    let mut before_trims_total: Option<usize> = None;
    let mut after_trims_total = 0usize;

    let color_keys: Vec<[u8; 3]> = by_color.keys().copied().collect();
    for color in color_keys {
        // Re-scan indices for this color because an earlier group may have mutated `doc.shapes`.
        let indices: Vec<usize> = doc
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, s)| effective_color(s) == color && is_thin_outline_fill(s, aggressive))
            .map(|(i, _)| i)
            .collect();
        if indices.is_empty() || indices.len() >= doc.shapes.len() {
            continue;
        }
        let total_perim_mm: f64 = indices
            .iter()
            .map(|&i| shape_perimeter_mm(&doc.shapes[i]))
            .sum();
        if indices.len() < 2 && total_perim_mm < 35.0 {
            continue;
        }
        let total_area_mm2: f64 = indices.iter().map(|&i| shape_area_mm2(&doc.shapes[i])).sum();
        let avg_w_mm = (2.0 * total_area_mm2 / total_perim_mm.max(0.1)).clamp(0.35, 1.5);

        let fills: Vec<(&[Polyline], FillRule)> = indices
            .iter()
            .filter_map(|&i| match &doc.shapes[i].geometry {
                Geometry::Fill { rings, rule } => Some((rings.as_slice(), *rule)),
                _ => None,
            })
            .collect();
        let raw_chains = extract_skeleton_polylines(&fills);
        if raw_chains.is_empty() {
            continue;
        }
        // Eulerian single-stroke walk over the entire outline graph (merges T/Y-junctions).
        let joined = crate::stitch::stroke::joined(&raw_chains, 4.5);
        let kept: Vec<Polyline> = joined
            .into_iter()
            .filter(|l| l.len() >= 2 && crate::geom::polyline_length(l) >= 4.0)
            .collect();
        if kept.is_empty() {
            continue;
        }

        // Per-shape physical coverage conservation: a 40wt triple-run stroke has
        // effective visual width ~0.65 mm. If replacing these specific Fill shapes
        // with a centerline stroke loses > 30% of their own area, they are SOLID
        // color patches (e.g. mottled white leaf spots), NOT hairline ink outlines!
        let kept_len_mm: f64 = kept
            .iter()
            .map(|l| crate::geom::polyline_length(l) / 10.0)
            .sum();
        let stroke_cover_mm2 = kept_len_mm * 0.65;
        if stroke_cover_mm2 < total_area_mm2 * 0.70 {
            continue;
        }

        let base_plan = plan_design_fast(doc, extra_running_mm);
        let base_trims = base_plan.trim_count();
        let base_exp = exposed_count(&base_plan);
        let base_peak = DensityGrid::of(&base_plan).peak();
        let base_stitches = base_plan.stitch_count();

        let mut trial = doc.clone();
        let insert_pos = *indices.last().unwrap() + 1 - indices.len();
        if trial.delete_many(&indices).is_err() {
            continue;
        }
        let repeats = if avg_w_mm >= 0.55 { 3 } else { 2 };
        let stroke_w = avg_w_mm.clamp(0.45, 1.25);
        let path_id = format!(
            "skel_outline_{total_groups}_run_l=2.2_r={repeats}_t={:02x}{:02x}{:02x}",
            color[0], color[1], color[2]
        );
        if add_stroke_polylines(&mut trial, &path_id, &kept, color, stroke_w).is_err() {
            continue;
        }
        // Move newly added skeleton stroke back to the original z-order slot.
        let new_len = trial.shapes.len();
        if new_len > 1 && insert_pos < new_len - 1 {
            let mut perm: Vec<usize> = (0..new_len - 1).collect();
            perm.insert(insert_pos, new_len - 1);
            reorder_shapes_by_perm(&mut trial, &perm);
            let _ = trial.sync();
        }

        let trial_plan = plan_design_fast(&trial, extra_running_mm);
        let t_trims = trial_plan.trim_count();
        let t_exp = exposed_count(&trial_plan);
        let t_peak = DensityGrid::of(&trial_plan).peak();
        let t_stitches = trial_plan.stitch_count();

        if t_trims < base_trims
            && t_exp <= base_exp
            && t_peak <= base_peak.max(8.5) + 1.8
            && t_stitches >= (base_stitches as f64 * 0.45) as usize
            && preserves_visible_colors(&base_plan, &trial_plan)
        {
            if before_trims_total.is_none() {
                before_trims_total = Some(base_trims);
            }
            after_trims_total = t_trims;
            total_replaced += indices.len();
            total_groups += 1;
            *doc = trial;
        }
    }

    if total_groups > 0 {
        let bt = before_trims_total.unwrap_or(after_trims_total);
        Some(format!(
            "细描边骨架化欧拉一笔画：转换 {total_groups} 组（{total_replaced} 个细轮廓块），剪线 {bt} → {after_trims_total} 次"
        ))
    } else {
        None
    }
}

/// Dense Dot-Cluster Chaining (e.g. flower stamens / French-knot clusters):
///
/// Finds dense clusters of short disconnected running strokes sitting strictly inside
/// filled backgrounds (either as one multi-subpath `Geometry::Stroke` or several
/// same-color short stroke shapes), orders them via Nearest-Neighbor TSP, preserves
/// bold multi-ply plumpness (`fwd -> rev -> fwd`) on each dot/stamen, and links
/// adjacent dots (`<= 4.5..6.5 mm`, strictly inside visible fills) with delicate
/// 1-ply running stitches — eliminating 10–15 stamen trims in one pass.
pub fn chain_dense_dot_clusters(
    doc: &mut Document,
    extra_running_mm: f64,
    aggressive: bool,
) -> Option<String> {
    let max_gap_units = if aggressive { 65.0 } else { 45.0 }; // 4.5–6.5 mm
    let fill_polys: Vec<(Vec<Polyline>, FillRule)> = doc
        .shapes
        .iter()
        .filter(|s| !s.params.hidden() && s.params.kind != Some(Kind::Skip))
        .filter_map(|s| match &s.geometry {
            Geometry::Fill { rings, rule } => Some((rings.clone(), *rule)),
            _ => None,
        })
        .collect();
    if fill_polys.is_empty() {
        return None;
    }

    let mut total_chained_clusters = 0usize;
    let mut total_subpaths = 0usize;
    let mut before_trims_total: Option<usize> = None;
    let mut after_trims_total = 0usize;

    // Part A: Multi-subpath short stroke shapes (e.g. `stream_3_run_l=1.6_r=3` with 17 stamens).
    let uids: Vec<usize> = doc.shapes.iter().map(|s| s.uid).collect();
    for uid in uids {
        let Some(idx) = doc.shapes.iter().position(|s| s.uid == uid) else {
            continue;
        };
        let shape = &doc.shapes[idx];
        if shape.params.hidden()
            || shape.params.kind == Some(Kind::Skip)
            || shape.params.kind == Some(Kind::Satin)
            || shape.id.starts_with("edge_")
            || shape.id.contains("border")
            || shape.id.starts_with("skel_outline_")
            || shape.id.starts_with("dot_chain_")
        {
            continue;
        }
        let Geometry::Stroke { lines, width } = &shape.geometry else {
            continue;
        };
        if lines.len() < 3 {
            continue;
        }
        let mut lengths: Vec<f64> = lines
            .iter()
            .map(|(l, _)| crate::geom::polyline_length(l))
            .collect();
        lengths.sort_by(f64::total_cmp);
        let median_len = lengths[lengths.len() / 2];
        if median_len > 140.0 {
            continue;
        }
        let segs: Vec<Polyline> = lines
            .iter()
            .filter(|(l, _)| l.len() >= 2)
            .map(|(l, closed)| {
                let mut v = l.clone();
                if *closed && v.first() != v.last() {
                    v.push(v[0]);
                }
                v
            })
            .collect();
        let orig_count = segs.len();
        if orig_count < 3 {
            continue;
        }
        let repeats = shape.params.run_repeats();
        let run_len_mm = shape.params.len.unwrap_or(1.6).clamp(1.2, 2.5);
        let color = effective_color(shape);
        let stroke_w = shape.params.width.unwrap_or(*width / 10.0).max(0.35);

        let chained =
            build_chained_dot_paths(&segs, repeats as usize, max_gap_units, &fill_polys);
        if chained.is_empty() || chained.len() >= orig_count {
            continue;
        }

        let base_plan = plan_design_fast(doc, extra_running_mm);
        let base_trims = base_plan.trim_count();
        let base_exp = exposed_count(&base_plan);

        let mut trial = doc.clone();
        if trial.delete_many(&[idx]).is_err() {
            continue;
        }
        let path_id = format!(
            "dot_chain_{total_chained_clusters}_run_l={run_len_mm:.1}_r=1_t={:02x}{:02x}{:02x}",
            color[0], color[1], color[2]
        );
        if add_stroke_polylines(&mut trial, &path_id, &chained, color, stroke_w).is_err() {
            continue;
        }
        let new_len = trial.shapes.len();
        if new_len > 1 && idx < new_len - 1 {
            let mut perm: Vec<usize> = (0..new_len - 1).collect();
            perm.insert(idx, new_len - 1);
            reorder_shapes_by_perm(&mut trial, &perm);
            let _ = trial.sync();
        }
        let trial_plan = plan_design_fast(&trial, extra_running_mm);
        if trial_plan.trim_count() < base_trims && exposed_count(&trial_plan) <= base_exp {
            if before_trims_total.is_none() {
                before_trims_total = Some(base_trims);
            }
            after_trims_total = trial_plan.trim_count();
            total_chained_clusters += 1;
            total_subpaths += orig_count;
            *doc = trial;
        }
    }

    // Part B: Multiple separate short same-color stroke shapes clustered inside fills.
    let mut stroke_groups: BTreeMap<[u8; 3], Vec<usize>> = BTreeMap::new();
    for (i, s) in doc.shapes.iter().enumerate() {
        if s.params.hidden()
            || s.params.kind == Some(Kind::Skip)
            || s.params.kind == Some(Kind::Satin)
            || s.id.starts_with("edge_")
            || s.id.contains("border")
            || s.id.starts_with("skel_outline_")
            || s.id.starts_with("dot_chain_")
        {
            continue;
        }
        if let Geometry::Stroke { lines, .. } = &s.geometry {
            let total_l: f64 = lines
                .iter()
                .map(|(l, _)| crate::geom::polyline_length(l))
                .sum();
            if lines.len() <= 2 && total_l > 0.5 && total_l <= 140.0 {
                stroke_groups.entry(effective_color(s)).or_default().push(i);
            }
        }
    }
    for (color, _) in stroke_groups {
        let indices: Vec<usize> = doc
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                effective_color(s) == color
                    && !s.params.hidden()
                    && s.params.kind != Some(Kind::Skip)
                    && s.params.kind != Some(Kind::Satin)
                    && !s.id.starts_with("edge_")
                    && !s.id.contains("border")
                    && !s.id.starts_with("skel_outline_")
                    && !s.id.starts_with("dot_chain_")
                    && matches!(&s.geometry, Geometry::Stroke { lines, .. } if {
                        let tl: f64 = lines.iter().map(|(l, _)| crate::geom::polyline_length(l)).sum();
                        lines.len() <= 2 && tl > 0.5 && tl <= 140.0
                    })
            })
            .map(|(i, _)| i)
            .collect();
        if indices.len() < 3 || indices.len() >= doc.shapes.len() {
            continue;
        }
        let mut segs: Vec<Polyline> = Vec::new();
        let mut max_rep = 1usize;
        let mut run_len_mm = 1.6_f64;
        let mut stroke_w = 0.45_f64;
        for &i in &indices {
            let s = &doc.shapes[i];
            max_rep = max_rep.max(s.params.run_repeats() as usize);
            if let Some(l) = s.params.len {
                run_len_mm = l.clamp(1.2, 2.5);
            }
            if let Geometry::Stroke { lines, width } = &s.geometry {
                stroke_w = s.params.width.unwrap_or(*width / 10.0).max(0.35);
                for (l, closed) in lines {
                    if l.len() >= 2 {
                        let mut v = l.clone();
                        if *closed && v.first() != v.last() {
                            v.push(v[0]);
                        }
                        segs.push(v);
                    }
                }
            }
        }
        let orig_count = segs.len();
        let chained = build_chained_dot_paths(&segs, max_rep, max_gap_units, &fill_polys);
        if chained.is_empty() || chained.len() >= orig_count {
            continue;
        }

        let base_plan = plan_design_fast(doc, extra_running_mm);
        let base_trims = base_plan.trim_count();
        let base_exp = exposed_count(&base_plan);

        let mut trial = doc.clone();
        let insert_pos = *indices.last().unwrap() + 1 - indices.len();
        if trial.delete_many(&indices).is_err() {
            continue;
        }
        let path_id = format!(
            "dot_chain_{total_chained_clusters}_run_l={run_len_mm:.1}_r=1_t={:02x}{:02x}{:02x}",
            color[0], color[1], color[2]
        );
        if add_stroke_polylines(&mut trial, &path_id, &chained, color, stroke_w).is_err() {
            continue;
        }
        let new_len = trial.shapes.len();
        if new_len > 1 && insert_pos < new_len - 1 {
            let mut perm: Vec<usize> = (0..new_len - 1).collect();
            perm.insert(insert_pos, new_len - 1);
            reorder_shapes_by_perm(&mut trial, &perm);
            let _ = trial.sync();
        }
        let trial_plan = plan_design_fast(&trial, extra_running_mm);
        if trial_plan.trim_count() < base_trims && exposed_count(&trial_plan) <= base_exp {
            if before_trims_total.is_none() {
                before_trims_total = Some(base_trims);
            }
            after_trims_total = trial_plan.trim_count();
            total_chained_clusters += 1;
            total_subpaths += orig_count;
            *doc = trial;
        }
    }

    if total_chained_clusters > 0 {
        let bt = before_trims_total.unwrap_or(after_trims_total);
        Some(format!(
            "密集点簇连续串联（{total_chained_clusters} 组共 {total_subpaths} 处花蕊/短线）：剪线 {bt} → {after_trims_total} 次"
        ))
    } else {
        None
    }
}

/// Commercial Multi-Needle Machine Strategy (`MachineClass::MultiNeedle`):
///
/// Breaks mutual-cover cycles between fragmented colors (`A_early -> B -> A_late`)
/// by moving 1..=3 spatially-adjacent non-overlapping shapes of a neighbor color `A`
/// to sew after a heavily fragmented color `B`, so `B`'s islands can underpath beneath
/// `A_late`. Accepted ONLY when it saves >= 4 trims per extra color block with zero
/// exposed-travel regression and safe stitch density.
pub fn split_base_for_multineedle(
    doc: &mut Document,
    extra_running_mm: f64,
) -> Option<String> {
    if doc.shapes.len() < 5 {
        return None;
    }
    let base_plan = plan_design_fast(doc, extra_running_mm);
    let base_trims = base_plan.trim_count();
    if base_trims <= 5 {
        return None;
    }
    let base_blocks = base_plan.blocks.len();
    let base_exp = exposed_count(&base_plan);
    let base_peak = DensityGrid::of(&base_plan).peak();
    let base_stitches = base_plan.stitch_count();

    // Count trims per thread color in current plan.
    let mut trims_by_color: BTreeMap<[u8; 3], usize> = BTreeMap::new();
    for block in &base_plan.blocks {
        let t = block.runs.iter().filter(|r| r.trim_before).count();
        *trims_by_color.entry(block.color).or_default() += t;
    }
    let mut frag_colors: Vec<([u8; 3], usize)> = trims_by_color
        .into_iter()
        .filter(|&(_, t)| t >= 3)
        .collect();
    frag_colors.sort_by(|a, b| b.1.cmp(&a.1));
    if frag_colors.is_empty() {
        return None;
    }

    let boxes: Vec<Bounds> = doc.shapes.iter().map(shape_bounds).collect();
    let mut best: Option<(Document, usize, usize)> = None;

    // Inspect top 2 most fragmented colors `b_col`.
    for &(b_col, _) in frag_colors.iter().take(2) {
        let b_indices: Vec<usize> = doc
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, s)| effective_color(s) == b_col && !s.params.hidden())
            .map(|(i, _)| i)
            .collect();
        if b_indices.is_empty() {
            continue;
        }
        let b_last = *b_indices.last().unwrap();
        let mut b_union_box = Bounds::empty();
        for &bi in &b_indices {
            if !boxes[bi].is_empty() {
                b_union_box.add(boxes[bi].min);
                b_union_box.add(boxes[bi].max);
            }
        }
        // Candidate cover colors `a_col` that currently sew BEFORE `b_last` and are Tier-A fills.
        let mut a_candidates_by_color: BTreeMap<[u8; 3], Vec<usize>> = BTreeMap::new();
        for (i, s) in doc.shapes.iter().enumerate() {
            if i >= b_last || s.params.hidden() {
                continue;
            }
            let c = effective_color(s);
            if c == b_col {
                continue;
            }
            if matches!(s.geometry, Geometry::Fill { .. })
                && shape_area_mm2(s) >= 2.2
                && !s.id.starts_with("edge_")
                && !s.id.contains("border")
                && bboxes_within(boxes[i], b_union_box, 18.0)
            {
                a_candidates_by_color.entry(c).or_default().push(i);
            }
        }

        for (_a_col, mut a_idxs) in a_candidates_by_color {
            // Rank shapes of A by overlap/proximity to B's bounding box and area (largest bridges first).
            a_idxs.sort_by(|&i, &j| shape_area_mm2(&doc.shapes[j]).total_cmp(&shape_area_mm2(&doc.shapes[i])));
            let max_move = a_idxs.len().min(3);
            for k in 1..=max_move {
                let move_set: HashSet<usize> = a_idxs[..k].iter().copied().collect();
                // Safety: only move shapes of A that do NOT physically overlap any intermediate
                // fill shape (except possibly B if planarized/non-overlapping). Check true area
                // overlap against intermediate shapes so we never bury visible foreground details!
                let safe_order = a_idxs[..k].iter().all(|&ai| {
                    ((ai + 1)..=b_last).all(|mid| {
                        if move_set.contains(&mid) || doc.shapes[mid].params.hidden() {
                            return true;
                        }
                        if !bboxes_within(boxes[ai], boxes[mid], 0.5) {
                            return true;
                        }
                        !shapes_still_occlude(
                            &doc.shapes[ai],
                            &doc.shapes[mid],
                            shape_area_mm2(&doc.shapes[mid]),
                        )
                    })
                });
                if !safe_order {
                    continue;
                }

                // Construct permutation placing `move_set` right after `b_last`.
                let mut perm: Vec<usize> = Vec::with_capacity(doc.shapes.len());
                for idx in 0..doc.shapes.len() {
                    if move_set.contains(&idx) {
                        continue;
                    }
                    perm.push(idx);
                    if idx == b_last {
                        for &ai in &a_idxs[..k] {
                            perm.push(ai);
                        }
                    }
                }
                let mut cand = doc.clone();
                reorder_shapes_by_perm(&mut cand, &perm);
                let _ = cand.sync();
                let cand_plan = plan_design_fast(&cand, extra_running_mm);
                let c_trims = cand_plan.trim_count();
                let c_blocks = cand_plan.blocks.len();
                let base_cost =
                    production_overhead_secs(base_trims, base_blocks, MachineClass::MultiNeedle);
                let cand_cost =
                    production_overhead_secs(c_trims, c_blocks, MachineClass::MultiNeedle);
                if cand_cost >= base_cost - 1.0 {
                    continue;
                }
                if exposed_count(&cand_plan) > base_exp {
                    continue;
                }
                if DensityGrid::of(&cand_plan).peak() > base_peak.max(8.5) + 1.5 {
                    continue;
                }
                if cand_plan.stitch_count() < (base_stitches as f64 * 0.90) as usize {
                    continue;
                }
                if best.as_ref().is_none_or(|(_, bt, bb)| {
                    production_overhead_secs(c_trims, c_blocks, MachineClass::MultiNeedle)
                        < production_overhead_secs(*bt, *bb, MachineClass::MultiNeedle)
                }) {
                    best = Some((cand, c_trims, c_blocks));
                }
            }
        }
    }

    if let Some((winning_doc, new_trims, new_blocks)) = best {
        *doc = winning_doc;
        Some(format!(
            "多针商用机分块插层藏线：色段 {base_blocks} → {new_blocks} 段，剪线 {base_trims} → {new_trims} 次"
        ))
    } else {
        None
    }
}

/// Final end-to-end zero-trim polish pass run at Stage 5 of `auto_digitize`
/// (and on user request like "把剪线压到个位数"):
///   1. Evaluates `plan_design_optimized` (guarded_fill_graph + unlocked region_tour +
///      Two-Pass Entry/Exit + ±25° dynamic angle routing + outline ring-road corridors).
///   2. Persists split-eliminating ±25° fill angles (`optimize_internal_trim_angles`).
///   3. Chains dense short dot/stamen clusters strictly inside fills (`chain_dense_dot_clusters`).
///   4. Skeletonizes thin fragmented cartoon outlines into Eulerian single-stroke runs
///      (`skeletonize_thin_outlines_to_strokes`).
///   5. If trims > 9, applies planarization + patch-first underpathing ("先碎斑、后连通色")
///      and low-trim consolidation on safe clones.
///   6. For `MachineClass::MultiNeedle`, tries breaking mutual-cover cycles via block splitting.
///   7. Finally searches safe `blend_mm` strictly inside visible fills.
pub fn polish_zero_trim_routes(
    doc: &mut Document,
    target_single_digit: bool,
    machine_class: MachineClass,
) -> (Design, Option<String>) {
    let extra_mm = if target_single_digit { 16.0 } else { 12.0 };
    let plain_trims = doc.plan().trim_count();
    let mut notes = Vec::new();

    // =========================================================================
    // Phase 1: Millisecond-level local structural passes (lossless / locally exact)
    // =========================================================================
    // Pass A: Persist ±25° split-eliminating angles on fragmented concave fills.
    if plain_trims > 2
        && let Some(n) = optimize_internal_trim_angles(doc)
    {
        notes.push(n);
    }

    // Pass B: Chain dense short dot/stamen stroke clusters strictly inside visible fills.
    if plain_trims > 3
        && let Some(n) = chain_dense_dot_clusters(doc, extra_mm, target_single_digit)
    {
        notes.push(n);
    }

    // Pass C: Skeletonize fragmented thin cartoon outline fills into Eulerian runs.
    if plain_trims > 5
        && let Some(n) = skeletonize_thin_outlines_to_strokes(doc, extra_mm, target_single_digit)
    {
        notes.push(n);
    }

    // =========================================================================
    // Phase 2: Build tournament bracket & evaluate ALL finalists CONCURRENTLY
    // across CPU cores with FULL `plan_design_optimized` (100% exact verification,
    // wall-clock time = 1 single `plan_design_optimized` call!).
    // =========================================================================
    struct BracketEntry {
        doc: Document,
        label: String,
    }
    // Ensure large surface `blend_mm` (3-7 mm) NEVER short-circuits true buried
    // underpathing (`fill_from_far_end` / `underpath_first`): cap pre-route blend to 0.0
    // so the router walks a buried running stitch first and sews Tatami back over it!
    if doc.settings.blend_mm > 1.5 {
        doc.settings.blend_mm = 0.0;
        let _ = doc.sync();
    }

    let mut bracket: Vec<BracketEntry> = vec![BracketEntry {
        doc: doc.clone(),
        label: String::new(),
    }];

    // First-principles separation of concerns:
    // Stage 5 is a PURE physical routing & lossless geometry optimizer. It NEVER
    // silently merges thread colors, deletes speckles, or flattens feathered
    // layered blends (`allow_layered_conversion = false`) behind the Chief
    // Digitizer's back! Semantic color/style decisions belong strictly to Stage 3/4.
    let fast_base_trims = plan_design_fast(doc, extra_mm).trim_count();
    if fast_base_trims > 3 {
        let mut united_doc = doc.clone();
        let united_count = unite_touching_same_color_fills(&mut united_doc, 6.0);
        // Enable DAG-safe Patch-First Underpathing while preserving soft feathering
        // (never wipes feather to 0, never merges colors or deletes speckles, and
        // strictly guarded by the post-carve occlusion DAG + visible color conservation gate).
        let planar_finalists = build_planar_finalists(&united_doc, extra_mm, true, 2);
        // NEVER run `skeletonize_thin_outlines_to_strokes` on carved planar finalists:
        // once the supporting base_fill has been carved away beneath a patch, thinning
        // that patch into a 0.6 mm run wire opens bare-cloth holes!
        for (fdoc, flabel) in planar_finalists {
            bracket.push(BracketEntry {
                doc: fdoc,
                label: flabel.to_string(),
            });
        }
        if united_count > 0 {
            let _ = skeletonize_thin_outlines_to_strokes(&mut united_doc, extra_mm, target_single_digit);
            bracket.push(BracketEntry {
                doc: united_doc,
                label: format!("合并 {united_count} 组相邻同色色块"),
            });
        }
    }

    if machine_class == MachineClass::MultiNeedle && fast_base_trims > 5 {
        let seed_idx = if bracket.len() > 1 { 1 } else { 0 };
        let mut mn_doc = bracket[seed_idx].doc.clone();
        if let Some(n) = split_base_for_multineedle(&mut mn_doc, extra_mm) {
            bracket.push(BracketEntry {
                doc: mn_doc,
                label: n,
            });
        }
    }

    // Run full `plan_design_optimized` on all bracket finalists in parallel!
    let plans: Vec<Design> = if bracket.len() == 1 {
        vec![plan_design_optimized(&bracket[0].doc, extra_mm)]
    } else {
        std::thread::scope(|s| {
            let t_phase = std::time::Instant::now();
            let handles: Vec<_> = bracket
                .iter()
                .enumerate()
                .map(|(bi, entry)| {
                    s.spawn(move || {
                        let ts = std::time::Instant::now();
                        let res = plan_design_optimized(&entry.doc, extra_mm);
                        if std::env::var_os("ZIGZAG_DEBUG_ROUTE").is_some() {
                            eprintln!(
                                "[route-timing] bracket[{bi}] ({}) took {:.2}s",
                                entry.label,
                                ts.elapsed().as_secs_f64()
                            );
                        }
                        res
                    })
                })
                .collect();
            let out = handles
                .into_iter()
                .map(|h| h.join().expect("route tournament thread"))
                .collect();
            if std::env::var_os("ZIGZAG_DEBUG_ROUTE").is_some() {
                eprintln!(
                    "[route-timing] tournament total {:.2}s",
                    t_phase.elapsed().as_secs_f64()
                );
            }
            out
        })
    };

    // Slot 0 is the exact verified baseline; adopt a finalist ONLY if it passes ALL
    // physical guardrails (stitches, zero exposed regression, density, visible color
    // conservation) AND strictly improves total physical production overhead time!
    let base_trims = plans[0].trim_count();
    let base_blocks = plans[0].blocks.len();
    let base_exp = exposed_count(&plans[0]);
    let base_peak = DensityGrid::of(&plans[0]).peak();
    let base_stitches = plans[0].stitch_count();

    let mut winner_idx = 0usize;
    let mut best_cost = production_overhead_secs(base_trims, base_blocks, machine_class);
    let mut best_trims = base_trims;
    let debug_route = std::env::var_os("ZIGZAG_DEBUG_ROUTE").is_some();
    if debug_route {
        eprintln!(
            "[route-debug] BASE: trims={base_trims} blocks={base_blocks} exp={base_exp} peak={base_peak:.2} st={base_stitches} cost={best_cost:.1}"
        );
    }
    for idx in 1..bracket.len() {
        let p = &plans[idx];
        let c_trims = p.trim_count();
        let c_blocks = p.blocks.len();
        let c_exp = exposed_count(p);
        let c_peak = DensityGrid::of(p).peak();
        let c_st = p.stitch_count();
        let c_vis = preserves_visible_colors(&plans[0], p);
        let c_cost = production_overhead_secs(c_trims, c_blocks, machine_class);
        if debug_route {
            eprintln!(
                "[route-debug] CAND[{idx}] ({}): trims={c_trims} blocks={c_blocks} exp={c_exp} peak={c_peak:.2} st={c_st} vis={c_vis} cost={c_cost:.1}",
                bracket[idx].label
            );
        }
        if c_st < (base_stitches as f64 * 0.55) as usize {
            continue;
        }
        if c_exp > base_exp {
            continue;
        }
        if c_peak >= 16.0 && c_peak > base_peak + 1.0 {
            continue;
        }
        if !c_vis {
            continue;
        }
        if c_cost + 0.1 < best_cost || ((c_cost - best_cost).abs() <= 0.1 && c_trims < best_trims) {
            winner_idx = idx;
            best_cost = c_cost;
            best_trims = c_trims;
        }
    }

    let winner_label = bracket[winner_idx].label.clone();
    let mut best_design = plans.into_iter().nth(winner_idx).unwrap();
    if winner_idx != 0 {
        *doc = bracket.into_iter().nth(winner_idx).unwrap().doc;
        if !winner_label.is_empty() {
            notes.push(format!(
                "{winner_label}（剪线 {base_trims} → {} 次，色段 {base_blocks} → {} 段）",
                best_design.trim_count(),
                best_design.blocks.len()
            ));
        }
    }
    if best_design.trim_count() < plain_trims {
        notes.insert(
            0,
            format!(
                "多级零剪线路由引擎（区域图+双半程进出针+环城走廊+回走）：剪线 {} → {} 次",
                plain_trims,
                best_design.trim_count()
            ),
        );
    }

    // =========================================================================
    // Phase 3: Instant (~80 ms) Fixed-Route `blend_mm` Replay on the final winner!
    // Reuses `best_design.sew_order` + `best_design.fill_routes` so it evaluates
    // the exact post-router residual trims without re-running `region_tour`.
    // =========================================================================
    if best_design.trim_count() > 2 {
        let base_exposed = exposed_count(&best_design);
        let fill_rings: Vec<(&[Vec<P>], FillRule)> = doc
            .shapes
            .iter()
            .filter(|s| s.params.hide != Some(true) && s.params.kind != Some(Kind::Skip))
            .filter_map(|s| match &s.geometry {
                Geometry::Fill { rings, rule } => Some((rings.as_slice(), *rule)),
                _ => None,
            })
            .collect();
        let inside_any_fill = |p: P| -> bool {
            fill_rings
                .iter()
                .any(|(rings, rule)| crate::geom::point_inside(rings, *rule, p))
        };

        let orig_blend = doc.settings.blend_mm;
        // First-principles cap: NEVER run 4–7 mm surface running stitches across
        // diagonal Tatami rows! Only allow <= 1.5 mm micro-blends (indistinguishable
        // from a single Tatami stitch); all longer travel must use buried underpathing.
        let cands: &[f64] = &[1.5];
        let mut winning_blend: Option<(f64, Design)> = None;
        for &cand_b in cands {
            if (cand_b - orig_blend).abs() < 0.2 {
                continue;
            }
            let mut opt = doc.plan_options();
            opt.blend = cand_b * 10.0;
            opt.retrace_limit = extra_mm.clamp(0.0, 25.0) * 10.0;
            opt.travel_route = opt.travel_route.max(opt.retrace_limit);
            opt.region_order = Some(best_design.sew_order.clone());
            opt.fixed_fill_routes.clone_from(&best_design.fill_routes);
            opt.record_fill_routes = true;
            let plan = design::plan(&doc.name, &doc.shapes, &opt);
            let cur_best_t = winning_blend
                .as_ref()
                .map_or(best_design.trim_count(), |(_, d)| d.trim_count());
            if plan.trim_count() >= cur_best_t || exposed_count(&plan) > base_exposed {
                continue;
            }
            let blends_safe = plan.blends.iter().all(|path| {
                path.windows(2).all(|seg| {
                    let steps = (seg[0].dist(seg[1]) / 6.0).ceil().clamp(1.0, 20.0) as usize;
                    (0..=steps).all(|k| {
                        let q = seg[0].lerp(seg[1], k as f64 / steps as f64);
                        inside_any_fill(q)
                    })
                })
            });
            if blends_safe {
                winning_blend = Some((cand_b, plan));
            }
        }
        if let Some((b, plan)) = winning_blend {
            let before_t = best_design.trim_count();
            let after_t = plan.trim_count();
            doc.settings.blend_mm = b;
            let _ = doc.sync();
            best_design = plan;
            notes.push(format!(
                "安全藏线融合（blend={b:.1}mm，零外露跳线）：剪线 {before_t} → {after_t} 次"
            ));
        }
    }

    let summary = (!notes.is_empty()).then(|| notes.join("；"));
    (best_design, summary)
}

// ---------------------------------------------------------------------------
// Internal geometry helpers
// ---------------------------------------------------------------------------

fn effective_color(s: &Shape) -> [u8; 3] {
    s.params.thread.unwrap_or(s.color)
}

fn exposed_count(design: &Design) -> usize {
    checks::exposed_travel(design)
        .iter()
        .filter(|e| e.rows >= checks::EXPOSED_ROWS)
        .count()
}

fn shape_bounds(s: &Shape) -> Bounds {
    let mut b = Bounds::empty();
    match &s.geometry {
        Geometry::Fill { rings, .. } => rings.iter().flatten().for_each(|&p| b.add(p)),
        Geometry::Stroke { lines, .. } => {
            lines.iter().flat_map(|(l, _)| l).for_each(|&p| b.add(p))
        }
    }
    b
}

fn shape_area_mm2(s: &Shape) -> f64 {
    match &s.geometry {
        Geometry::Fill { rings, .. } => {
            let mut areas: Vec<f64> = rings
                .iter()
                .map(|r| boolean::ring_area(r) / 100.0)
                .collect();
            areas.sort_by(|a, b| b.total_cmp(a));
            if areas.is_empty() {
                0.0
            } else {
                let mut net = areas[0];
                for &h in &areas[1..] {
                    net = (net - h).max(0.0);
                }
                net.max(areas[0] * 0.1)
            }
        }
        Geometry::Stroke { lines, width } => {
            let len_mm: f64 = lines
                .iter()
                .map(|(l, _)| crate::geom::polyline_length(l) / 10.0)
                .sum();
            len_mm * s.params.width.unwrap_or(*width / 10.0).max(0.35)
        }
    }
}

fn shape_outer_island_count(s: &Shape) -> usize {
    match &s.geometry {
        Geometry::Fill { rings, rule } => {
            let comps = boolean::parts(rings, *rule);
            comps.len().max(1)
        }
        Geometry::Stroke { lines, .. } => lines.len().max(1),
    }
}

fn shape_verts(s: &Shape) -> usize {
    match &s.geometry {
        Geometry::Fill { rings, .. } => rings.iter().map(Vec::len).sum(),
        Geometry::Stroke { lines, .. } => lines.iter().map(|(l, _)| l.len()).sum(),
    }
}

fn is_mergeable_fill(s: &Shape) -> bool {
    s.params.kind != Some(Kind::Skip)
        && matches!(s.geometry, Geometry::Fill { .. })
        && !s.id.starts_with("edge_")
        && !s.id.contains("border")
}

fn bboxes_within(a: Bounds, b: Bounds, tol: f64) -> bool {
    a.min.x <= b.max.x + tol
        && b.min.x <= a.max.x + tol
        && a.min.y <= b.max.y + tol
        && b.min.y <= a.max.y + tol
}

/// Returns true iff shape `idx` is substantially backed (>= 75% of sampled vertices)
/// by at least one other larger visible fill shape, guaranteeing deleting `idx` will
/// never punch a bare-cloth hole.
fn is_backed_by_other_fill(
    doc: &Document,
    idx: usize,
    boxes: &[Bounds],
    areas: &[f64],
) -> bool {
    let b_i = boxes[idx];
    if b_i.is_empty() {
        return false;
    }
    let Geometry::Fill { rings, .. } = &doc.shapes[idx].geometry else {
        return false;
    };
    let mut samples: Vec<P> = Vec::new();
    for r in rings {
        let step = (r.len() / 8).max(1);
        for &p in r.iter().step_by(step) {
            samples.push(p);
        }
    }
    if samples.is_empty() {
        return false;
    }
    // Also add bbox center as an interior anchor.
    samples.push(P::new(
        0.5 * (b_i.min.x + b_i.max.x),
        0.5 * (b_i.min.y + b_i.max.y),
    ));

    let covering_fills: Vec<(&[Polyline], FillRule)> = doc
        .shapes
        .iter()
        .enumerate()
        .filter(|&(j, s)| {
            j != idx
                && areas[j] > areas[idx] * 1.5
                && !s.params.hidden()
                && s.params.kind != Some(Kind::Skip)
                && bboxes_within(b_i, boxes[j], 1.0)
        })
        .filter_map(|(_, s)| match &s.geometry {
            Geometry::Fill { rings, rule } => Some((rings.as_slice(), *rule)),
            _ => None,
        })
        .collect();
    if covering_fills.is_empty() {
        return false;
    }
    let covered = samples
        .iter()
        .filter(|&&q| {
            covering_fills
                .iter()
                .any(|(rings, rule)| crate::geom::point_inside(rings, *rule, q))
        })
        .count();
    covered * 4 >= samples.len() * 3
}

fn shapes_nearly_touch(a: &Shape, b: &Shape, tol: f64) -> bool {
    let (Geometry::Fill { rings: ra, .. }, Geometry::Fill { rings: rb, .. }) =
        (&a.geometry, &b.geometry)
    else {
        return false;
    };
    let tol2 = tol * tol;
    // Subsample large rings so proximity check stays sub-millisecond.
    let pts_a: Vec<P> = ra
        .iter()
        .flat_map(|r| {
            let step = (r.len() / 80).max(1);
            r.iter().step_by(step).copied()
        })
        .collect();
    let pts_b: Vec<P> = rb
        .iter()
        .flat_map(|r| {
            let step = (r.len() / 80).max(1);
            r.iter().step_by(step).copied()
        })
        .collect();
    for &pa in &pts_a {
        for &pb in &pts_b {
            let dx = pa.x - pb.x;
            let dy = pa.y - pb.y;
            if dx * dx + dy * dy <= tol2 {
                return true;
            }
        }
    }
    false
}

fn reorder_shapes_by_perm(doc: &mut Document, perm: &[usize]) {
    if perm.len() != doc.shapes.len() {
        return;
    }
    let shapes = std::mem::take(&mut doc.shapes);
    let mut slots: Vec<Option<Shape>> = shapes.into_iter().map(Some).collect();
    doc.shapes = perm
        .iter()
        .map(|&i| slots[i].take().expect("valid shape permutation"))
        .collect();
}

// ---------------------------------------------------------------------------
// Skeletonization, Zhang-Suen Thinning & Dot-Cluster Chaining Helpers
// ---------------------------------------------------------------------------

fn shape_perimeter_mm(s: &Shape) -> f64 {
    match &s.geometry {
        Geometry::Fill { rings, .. } => {
            rings
                .iter()
                .map(|r| crate::geom::polyline_length(r))
                .sum::<f64>()
                / 10.0
        }
        Geometry::Stroke { lines, .. } => {
            lines
                .iter()
                .map(|(l, _)| crate::geom::polyline_length(l))
                .sum::<f64>()
                / 10.0
        }
    }
}

/// Detect thin outline fill ribbons (e.g. cartoon ink linework) while strictly
/// excluding solid areas, small eyes/pupils, and explicit borders.
fn is_thin_outline_fill(s: &Shape, aggressive: bool) -> bool {
    if s.params.hidden()
        || s.params.kind.unwrap_or(Kind::Fill) != Kind::Fill
        || s.id.starts_with("edge_")
        || s.id.contains("border")
        || s.params.feather.unwrap_or(0.0) > 0.05
        || luma_rgb(effective_color(s)) > 95.0
    {
        return false;
    }
    if !matches!(s.geometry, Geometry::Fill { .. }) {
        return false;
    }
    let b = shape_bounds(s);
    if b.is_empty() {
        return false;
    }
    let span_mm = b.width().max(b.height()) / 10.0;
    if span_mm < 8.0 {
        return false;
    }
    let perim_mm = shape_perimeter_mm(s);
    let area_mm2 = shape_area_mm2(s);
    if perim_mm < 14.0 || area_mm2 <= 0.1 {
        return false;
    }
    let est_w_mm = 2.0 * area_mm2 / perim_mm;
    // Coarse compute pre-filter only (skip broad fills > 4× thread diameter so Zhang-Suen
    // isn't wasted on wide bodies). Actual acceptance is decided strictly by the physical
    // `preserves_visible_colors` top-surface coverage conservation gate!
    let _ = aggressive;
    if est_w_mm < 0.20 || est_w_mm > 1.60 {
        return false;
    }
    // Slender elongation check: a circle has perim/w = 2*pi ≈ 6.28; true outline ribbons >= 14.
    if perim_mm / est_w_mm < 14.0 {
        return false;
    }
    let bbox_area_mm2 = (b.width() * b.height() / 100.0).max(0.1);
    area_mm2 / bbox_area_mm2 <= 0.45
}

/// Add a single `<path>` element containing one or more open stroke polylines to `doc`
/// with exact coordinate alignment (sub-0.01 mm precision even on thin horizontal/vertical spans).
fn add_stroke_polylines(
    doc: &mut Document,
    path_id: &str,
    polylines: &[Polyline],
    color: [u8; 3],
    stroke_w_mm: f64,
) -> anyhow::Result<()> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for pl in polylines {
        for &p in pl {
            min_x = min_x.min(p.x / 10.0);
            min_y = min_y.min(p.y / 10.0);
            max_x = max_x.max(p.x / 10.0);
            max_y = max_y.max(p.y / 10.0);
        }
    }
    if !min_x.is_finite() {
        anyhow::bail!("empty polylines");
    }
    let cx = 0.5 * (min_x + max_x);
    let cy = 0.5 * (min_y + max_y);
    let w_mm = (max_x - min_x).max(1.0);
    let h_mm = (max_y - min_y).max(1.0);
    let ox = cx - 0.5 * w_mm;
    let oy = cy - 0.5 * h_mm;

    let mut d = String::new();
    for pl in polylines {
        if pl.len() < 2 {
            continue;
        }
        for (i, &p) in pl.iter().enumerate() {
            let cmd = if i == 0 { 'M' } else { 'L' };
            let _ = write!(d, "{cmd}{:.2} {:.2} ", p.x / 10.0 - ox, p.y / 10.0 - oy);
        }
    }
    if d.is_empty() {
        anyhow::bail!("empty svg path data");
    }
    let [r, g, b] = color;
    let frag = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w_mm:.2}mm" height="{h_mm:.2}mm" viewBox="0 0 {w_mm:.2} {h_mm:.2}"><path id="{path_id}" d="{d}" fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="{stroke_w_mm:.2}" stroke-linecap="round" stroke-linejoin="round"/></svg>"##
    );
    let place = Placement {
        center_mm: Some((cx, cy)),
        width_mm: Some(w_mm),
        height_mm: Some(h_mm),
    };
    doc.add_svg(&frag, place)?;
    let _ = doc.sync();
    Ok(())
}

/// Rasterize thin fill shapes onto a 2D binary grid, apply Zhang-Suen 1-px thinning,
/// trace the skeleton graph into polylines, prune tiny spurs, and simplify via RDP.
fn extract_skeleton_polylines(fills: &[(&[Polyline], FillRule)]) -> Vec<Polyline> {
    let mut b = Bounds::empty();
    for &(rings, _) in fills {
        for r in rings {
            for &p in r {
                b.add(p);
            }
        }
    }
    if b.is_empty() {
        return Vec::new();
    }
    // 0.20 mm/px default resolution; cap total pixels at 300k for fast <20 ms execution.
    let mut cell = 2.0_f64;
    let pad = 3usize;
    let mut gw = ((b.width() / cell).ceil() as usize) + pad * 2 + 1;
    let mut gh = ((b.height() / cell).ceil() as usize) + pad * 2 + 1;
    if gw * gh > 300_000 {
        let scale = ((gw * gh) as f64 / 300_000.0).sqrt();
        cell *= scale;
        gw = ((b.width() / cell).ceil() as usize) + pad * 2 + 1;
        gh = ((b.height() / cell).ceil() as usize) + pad * 2 + 1;
    }
    if gw < 5 || gh < 5 {
        return Vec::new();
    }
    let ox = b.min.x - pad as f64 * cell;
    let oy = b.min.y - pad as f64 * cell;
    let mut mask = vec![0u8; gw * gh];

    // Scanline rasterization + boundary edge burn so razor-thin outlines never break.
    for &(rings, rule) in fills {
        struct SEdge {
            y0: f64,
            y1: f64,
            x0: f64,
            dxdy: f64,
            dir: i32,
        }
        let mut edges = Vec::new();
        for ring in rings {
            if ring.len() < 3 {
                continue;
            }
            for i in 0..ring.len() {
                let a = ring[i];
                let c = ring[(i + 1) % ring.len()];
                // Burn boundary pixels into the mask so <0.35 mm ribbons stay connected.
                let steps = (a.dist(c) / (cell * 0.5)).ceil().max(1.0) as usize;
                for s in 0..=steps {
                    let q = a.lerp(c, s as f64 / steps as f64);
                    let gx = ((q.x - ox) / cell).floor() as isize;
                    let gy = ((q.y - oy) / cell).floor() as isize;
                    if gx >= 1 && gx < (gw - 1) as isize && gy >= 1 && gy < (gh - 1) as isize {
                        mask[gy as usize * gw + gx as usize] = 1;
                    }
                }
                if (a.y - c.y).abs() < 1e-9 {
                    continue;
                }
                let (top, bot, dir) = if a.y < c.y { (a, c, 1) } else { (c, a, -1) };
                edges.push(SEdge {
                    y0: top.y,
                    y1: bot.y,
                    x0: top.x,
                    dxdy: (bot.x - top.x) / (bot.y - top.y),
                    dir,
                });
            }
        }
        let mut xs: Vec<(f64, i32)> = Vec::new();
        for gy in 1..(gh - 1) {
            let y = oy + (gy as f64 + 0.5) * cell;
            xs.clear();
            for e in &edges {
                if y >= e.y0 && y < e.y1 {
                    xs.push((e.x0 + (y - e.y0) * e.dxdy, e.dir));
                }
            }
            if xs.len() < 2 {
                continue;
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            match rule {
                FillRule::EvenOdd => {
                    for pair in xs.chunks_exact(2) {
                        let x0 = (((pair[0].0 - ox) / cell).floor() as isize).clamp(1, (gw - 2) as isize) as usize;
                        let x1 = (((pair[1].0 - ox) / cell).ceil() as isize).clamp(1, (gw - 2) as isize) as usize;
                        for gx in x0..=x1 {
                            mask[gy * gw + gx] = 1;
                        }
                    }
                }
                FillRule::NonZero => {
                    let mut wind = 0i32;
                    let mut span_start = 0.0;
                    for &(x, dir) in &xs {
                        let was = wind != 0;
                        wind += dir;
                        let now = wind != 0;
                        if !was && now {
                            span_start = x;
                        } else if was && !now {
                            let x0 = (((span_start - ox) / cell).floor() as isize).clamp(1, (gw - 2) as isize) as usize;
                            let x1 = (((x - ox) / cell).ceil() as isize).clamp(1, (gw - 2) as isize) as usize;
                            for gx in x0..=x1 {
                                mask[gy * gw + gx] = 1;
                            }
                        }
                    }
                }
            }
        }
    }

    // Zhang-Suen thinning: 2 sub-iterations per pass until convergence.
    let mut to_remove = Vec::new();
    for _pass in 0..32 {
        let mut changed = false;
        for step in 0..2 {
            to_remove.clear();
            for y in 1..(gh - 1) {
                let row = y * gw;
                for x in 1..(gw - 1) {
                    if mask[row + x] == 0 {
                        continue;
                    }
                    let p2 = mask[row - gw + x];
                    let p3 = mask[row - gw + x + 1];
                    let p4 = mask[row + x + 1];
                    let p5 = mask[row + gw + x + 1];
                    let p6 = mask[row + gw + x];
                    let p7 = mask[row + gw + x - 1];
                    let p8 = mask[row + x - 1];
                    let p9 = mask[row - gw + x - 1];
                    let b_cnt = p2 + p3 + p4 + p5 + p6 + p7 + p8 + p9;
                    if !(2..=6).contains(&b_cnt) {
                        continue;
                    }
                    let nb = [p2, p3, p4, p5, p6, p7, p8, p9, p2];
                    let a_cnt: u8 = nb
                        .windows(2)
                        .map(|w| u8::from(w[0] == 0 && w[1] == 1))
                        .sum();
                    if a_cnt != 1 {
                        continue;
                    }
                    let cond = if step == 0 {
                        (p2 & p4 & p6) == 0 && (p4 & p6 & p8) == 0
                    } else {
                        (p2 & p4 & p8) == 0 && (p2 & p6 & p8) == 0
                    };
                    if cond {
                        to_remove.push(row + x);
                    }
                }
            }
            if !to_remove.is_empty() {
                changed = true;
                for &idx in &to_remove {
                    mask[idx] = 0;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Build 8-connected adjacency over skeleton pixels.
    let dirs: [(isize, isize); 8] = [
        (0, -1),
        (1, -1),
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
    ];
    let mut pix_id = vec![usize::MAX; gw * gh];
    let mut coords: Vec<(usize, usize)> = Vec::new();
    for y in 1..(gh - 1) {
        for x in 1..(gw - 1) {
            if mask[y * gw + x] == 1 {
                pix_id[y * gw + x] = coords.len();
                coords.push((x, y));
            }
        }
    }
    if coords.len() < 2 {
        return Vec::new();
    }
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); coords.len()];
    for (u, &(x, y)) in coords.iter().enumerate() {
        for &(dx, dy) in &dirs {
            let nx = (x as isize + dx) as usize;
            let ny = (y as isize + dy) as usize;
            let v = pix_id[ny * gw + nx];
            if v != usize::MAX {
                // Skip redundant diagonal edge if both adjacent orthogonal pixels are also present
                // (prevents tiny 3-pixel triangle loops at 90° corners).
                if dx != 0 && dy != 0 {
                    let o1 = pix_id[y * gw + nx];
                    let o2 = pix_id[ny * gw + x];
                    if o1 != usize::MAX || o2 != usize::MAX {
                        continue;
                    }
                }
                adj[u].push(v);
            }
        }
    }

    // Trace all undirected skeleton edges into maximal polylines.
    let mut visited_edges: HashSet<(usize, usize)> = HashSet::new();
    let edge_key = |a: usize, b: usize| if a < b { (a, b) } else { (b, a) };
    let to_pt = |u: usize| {
        let (x, y) = coords[u];
        P::new(ox + (x as f64 + 0.5) * cell, oy + (y as f64 + 0.5) * cell)
    };

    let mut raw_chains: Vec<(Vec<usize>, bool)> = Vec::new(); // (node_seq, is_spur_candidate)
    // First start from endpoints (deg == 1) and junctions (deg >= 3).
    for u in 0..coords.len() {
        if adj[u].len() == 2 || adj[u].is_empty() {
            continue;
        }
        for &v in &adj[u] {
            if !visited_edges.insert(edge_key(u, v)) {
                continue;
            }
            let mut chain = vec![u, v];
            let mut cur = v;
            while adj[cur].len() == 2 {
                let next = adj[cur]
                    .iter()
                    .copied()
                    .find(|&n| !visited_edges.contains(&edge_key(cur, n)));
                let Some(nxt) = next else { break };
                visited_edges.insert(edge_key(cur, nxt));
                chain.push(nxt);
                cur = nxt;
            }
            let end_a_deg = adj[chain[0]].len();
            let end_b_deg = adj[*chain.last().unwrap()].len();
            let is_spur = (end_a_deg == 1 && end_b_deg >= 3) || (end_b_deg == 1 && end_a_deg >= 3);
            raw_chains.push((chain, is_spur));
        }
    }
    // Then trace any remaining closed degree-2 loops.
    for u in 0..coords.len() {
        if adj[u].len() != 2 {
            continue;
        }
        for &v in &adj[u] {
            if !visited_edges.insert(edge_key(u, v)) {
                continue;
            }
            let mut chain = vec![u, v];
            let mut cur = v;
            while let Some(nxt) = adj[cur]
                .iter()
                .copied()
                .find(|&n| !visited_edges.contains(&edge_key(cur, n)))
            {
                visited_edges.insert(edge_key(cur, nxt));
                chain.push(nxt);
                cur = nxt;
            }
            raw_chains.push((chain, false));
        }
    }

    // Prune tiny hair spurs (< 4 px ≈ 0.8 mm) attached to junctions and RDP-simplify.
    let mut out = Vec::new();
    for (chain, is_spur) in raw_chains {
        if is_spur && chain.len() <= 4 {
            continue;
        }
        let pts: Polyline = chain.into_iter().map(to_pt).collect();
        let simp = rdp_simplify(&pts, 2.2);
        if simp.len() >= 2 && crate::geom::polyline_length(&simp) >= 3.5 {
            out.push(simp);
        }
    }
    out
}

fn rdp_simplify(pts: &[P], eps: f64) -> Polyline {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let a = pts[0];
    let b = *pts.last().unwrap();
    let ab = b - a;
    let ab_len2 = ab.x * ab.x + ab.y * ab.y;
    let mut max_d = 0.0_f64;
    let mut max_i = 0usize;
    for (i, &p) in pts.iter().enumerate().skip(1).take(pts.len() - 2) {
        let d = if ab_len2 < 1e-12 {
            p.dist(a)
        } else {
            let t = (((p - a).x * ab.x + (p - a).y * ab.y) / ab_len2).clamp(0.0, 1.0);
            p.dist(a + P::new(ab.x * t, ab.y * t))
        };
        if d > max_d {
            max_d = d;
            max_i = i;
        }
    }
    if max_d > eps {
        let mut left = rdp_simplify(&pts[..=max_i], eps);
        let right = rdp_simplify(&pts[max_i..], eps);
        left.pop();
        left.extend(right);
        left
    } else {
        vec![a, b]
    }
}

/// Chain short dot/stamen subpaths via Nearest-Neighbor TSP, preserving multi-ply
/// thickness (`fwd -> rev -> fwd`) on each dot while bridging gaps `<= max_gap_units`
/// that stay 100% inside filled shapes with a single 1-ply micro-running stitch.
fn build_chained_dot_paths(
    segs: &[Polyline],
    orig_repeats: usize,
    max_gap_units: f64,
    fill_polys: &[(Vec<Polyline>, FillRule)],
) -> Vec<Polyline> {
    if segs.is_empty() {
        return Vec::new();
    }
    let inside_any_fill = |q: P| -> bool {
        fill_polys
            .iter()
            .any(|(rings, rule)| crate::geom::point_inside(rings, *rule, q))
    };
    let chord_safe = |a: P, b: P| -> bool {
        let d = a.dist(b);
        if d > max_gap_units {
            return false;
        }
        let steps = (d / 5.0).ceil().clamp(2.0, 20.0) as usize;
        (0..=steps).all(|k| inside_any_fill(a.lerp(b, k as f64 / steps as f64)))
    };

    // Order via Nearest-Neighbor TSP starting from the leftmost subpath.
    let n = segs.len();
    let mut used = vec![false; n];
    let first = (0..n)
        .min_by(|&a, &b| segs[a][0].x.total_cmp(&segs[b][0].x))
        .unwrap_or(0);
    let mut ordered: Vec<(usize, bool)> = Vec::with_capacity(n); // (idx, reversed)
    used[first] = true;
    ordered.push((first, false));
    let mut cur_end = *segs[first].last().unwrap();

    for _ in 1..n {
        let mut best: Option<(usize, bool, f64)> = None;
        for j in 0..n {
            if used[j] {
                continue;
            }
            let s0 = segs[j][0];
            let s1 = *segs[j].last().unwrap();
            let d0 = cur_end.dist(s0);
            let d1 = cur_end.dist(s1);
            let (rev, d) = if d0 <= d1 { (false, d0) } else { (true, d1) };
            if best.is_none_or(|(_, _, bd)| d < bd) {
                best = Some((j, rev, d));
            }
        }
        let Some((j, rev, _)) = best else { break };
        used[j] = true;
        ordered.push((j, rev));
        cur_end = if rev {
            segs[j][0]
        } else {
            *segs[j].last().unwrap()
        };
    }

    let push_stamen = |out: &mut Polyline, seg: &Polyline, rev: bool| {
        let oriented: Vec<P> = if rev {
            seg.iter().rev().copied().collect()
        } else {
            seg.clone()
        };
        let append_pts = |dst: &mut Polyline, pts: &[P]| {
            for &p in pts {
                if dst.last().is_none_or(|l| l.dist(p) > 0.5) {
                    dst.push(p);
                }
            }
        };
        append_pts(out, &oriented);
        if orig_repeats >= 2 && oriented.len() >= 2 {
            // 3-ply bean/triple stitch on the stamen itself: fwd -> rev -> fwd!
            let back: Vec<P> = oriented.iter().rev().copied().collect();
            append_pts(out, &back);
            append_pts(out, &oriented);
        }
    };

    let mut chains: Vec<Polyline> = Vec::new();
    let mut cur: Polyline = Vec::new();
    for (idx, rev) in ordered {
        let seg = &segs[idx];
        let entry = if rev { *seg.last().unwrap() } else { seg[0] };
        if let Some(&prev_end) = cur.last()
            && !chord_safe(prev_end, entry)
        {
            if cur.len() >= 2 {
                chains.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
        push_stamen(&mut cur, seg, rev);
    }
    if cur.len() >= 2 {
        chains.push(cur);
    }
    chains
}
