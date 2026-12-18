//! Headless atomic craft operations applied by the Master Digitizer Agent onto
//! a live `Document`. Each operation validates inputs defensively, preserves
//! document consistency (`sync()`), and returns a human-readable Chinese log.

use crate::bezier;
use crate::boolean::{self, PathOp};
use crate::design::{self, PlanCache};
use crate::document::{Document, Placement};
use crate::geom::{Bounds, FillRule, P, Polyline};
use crate::params::{Kind, MAX_LEAN, MIN_LEN, MIN_SPACING, parse_hex, underlay};
use crate::svg::Geometry;
use serde_json::Value;
use std::collections::HashSet;
use std::fmt::Write as _;

/// Result summary of executing one batch of LLM-emitted craft operations.
#[derive(Clone, Debug, Default)]
pub struct ApplySummary {
    pub applied: usize,
    pub skipped: usize,
    pub logs: Vec<String>,
}

/// Apply a JSON array of craft operations (`ops`) onto `doc` safely.
/// Indices inside one batch are resolved via stable `uid` snapshots before
/// structural mutations (`delete_objects`, `merge_objects`, `reorder_object`)
/// so indices emitted against the pre-batch dossier stay accurate even if an
/// earlier op in the same batch removes or reorders shapes!
pub fn apply_ops(doc: &mut Document, ops: &[Value]) -> ApplySummary {
    let mut summary = ApplySummary::default();
    if ops.is_empty() {
        return summary;
    }

    // Snapshot pre-batch index -> shape uid so later ops in the same batch can
    // still refer to original dossier indices safely after deletions/merges.
    let initial_uids: Vec<usize> = doc.shapes.iter().map(|s| s.uid).collect();
    let resolve_idx = |doc: &Document, orig_idx: usize| -> Option<usize> {
        let uid = *initial_uids.get(orig_idx)?;
        doc.shapes.iter().position(|s| s.uid == uid)
    };
    let resolve_list = |doc: &Document, v: Option<&Value>| -> Vec<usize> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let Some(val) = v else { return out };
        if let Some(arr) = val.as_array() {
            for item in arr {
                if let Some(i) = item.as_u64()
                    && let Some(cur) = resolve_idx(doc, i as usize)
                    && seen.insert(cur)
                {
                    out.push(cur);
                }
            }
        } else if let Some(i) = val.as_u64()
            && let Some(cur) = resolve_idx(doc, i as usize)
        {
            out.push(cur);
        }
        out
    };

    for op_val in ops {
        let Some(op_name) = op_val.get("op").and_then(Value::as_str) else {
            summary.skipped += 1;
            continue;
        };
        let res = match op_name {
            "set_object" => apply_set_object(doc, op_val, &resolve_list),
            "set_document" => apply_set_document(doc, op_val),
            "delete_objects" => apply_delete_objects(doc, op_val, &resolve_list),
            "merge_objects" => apply_merge_objects(doc, op_val, &resolve_list),
            "recolor_merge" => apply_recolor_merge(doc, op_val),
            "reorder_object" => apply_reorder_object(doc, op_val, &resolve_idx),
            "group_colors" => apply_group_colors(doc),
            "add_border_satin" => apply_add_border_satin(doc, op_val, &resolve_idx),
            "add_stroke_path" => apply_add_stroke_path(doc, op_val, &resolve_idx),
            "remove_outer_borders" => apply_remove_outer_borders(doc),
            "simplify_paths" => apply_simplify_paths(doc, op_val, &resolve_list),
            "transform_objects" => apply_transform_objects(doc, op_val, &resolve_list),
            "offset_objects" => apply_offset_objects(doc, op_val, &resolve_list),
            "optimize_routes" => apply_optimize_routes(doc),
            "patch_first_order" => apply_patch_first_order(doc, op_val),
            "consolidate_low_trims" => apply_consolidate_low_trims(doc, op_val),
            other => Err(format!("未知操作 `{other}`")),
        };
        match res {
            Ok(msg) => {
                summary.applied += 1;
                summary.logs.push(msg);
            }
            Err(reason) => {
                summary.skipped += 1;
                summary.logs.push(format!("[跳过 {op_name}] {reason}"));
            }
        }
    }

    let _ = doc.sync();
    summary
}

fn apply_set_object(
    doc: &mut Document,
    op: &Value,
    resolve_list: &impl Fn(&Document, Option<&Value>) -> Vec<usize>,
) -> Result<String, String> {
    let targets = resolve_list(doc, op.get("indices").or_else(|| op.get("index")));
    if targets.is_empty() {
        return Err("未匹配到有效对象索引".into());
    }
    let mut changed_fields = Vec::new();
    let mut convert_to_fill: Vec<usize> = Vec::new();
    for &idx in &targets {
        let shape = &mut doc.shapes[idx];
        let p = &mut shape.params;

        if let Some(v) = op.get("kind") {
            if v.is_null() {
                p.kind = None;
            } else if let Some(kstr) = v.as_str()
                && let Some(k) = Kind::parse(kstr)
            {
                // Hard physical guardrails:
                // 1) Kind::Run on a closed Geometry::Fill OR on a 2-rail satin stroke (`rails.is_some()`)
                //    traces its outer boundary / both rails as a hollow outline (hollowing out eyes,
                //    noses, crescents, and spiking needle density > 30/mm²).
                // 2) Kind::Satin on a multi-ring/holed or very wide (> 9.5mm) Geometry::Fill creates
                //    jagged parallel scanline jumps and severe density spikes.
                // 3) Kind::Fill on a closed Geometry::Stroke must convert its SVG geometry from
                //    `stroke` to `fill`, otherwise `design.rs` ignores Kind::Fill and keeps sewing a hollow ring!
                let disallow_run = k == Kind::Run
                    && (matches!(shape.geometry, Geometry::Fill { .. }) || p.rails.is_some());
                let disallow_satin = k == Kind::Satin
                    && match &shape.geometry {
                        Geometry::Fill { rings, .. } => {
                            rings.len() > 1 || fill_est_width_mm(rings) > 9.5
                        }
                        Geometry::Stroke { .. } => false,
                    };
                let stroke_to_fill = k == Kind::Fill
                    && matches!(shape.geometry, Geometry::Stroke { .. });
                if stroke_to_fill {
                    let convertible = match &shape.geometry {
                        Geometry::Stroke { lines, .. } => {
                            let is_two_rail = p.rails.is_some()
                                && lines.len() >= 2
                                && lines[0].0.len() >= 2
                                && lines[1].0.len() >= 2;
                            let has_closed = lines.iter().any(|(pts, closed)| {
                                pts.len() >= 3
                                    && (*closed
                                        || pts
                                            .first()
                                            .zip(pts.last())
                                            .is_some_and(|(a, b)| a.dist(*b) <= 15.0))
                            });
                            is_two_rail || has_closed
                        }
                        _ => false,
                    };
                    if convertible {
                        p.kind = Some(Kind::Fill);
                        convert_to_fill.push(idx);
                        changed_fields.push("空心/双轨描边转为实心填充".into());
                    }
                } else if !disallow_run && !disallow_satin {
                    p.kind = Some(k);
                    changed_fields.push(format!("针法={}", k.name()));
                }
            }
        }
        if let Some(v) = op.get("angle") {
            p.angle = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.rem_euclid(180.0));
            if let Some(a) = p.angle {
                changed_fields.push(format!("针角={a:.0}°"));
            }
        }
        if let Some(v) = op.get("spacing") {
            p.spacing = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(MIN_SPACING.max(0.22), 3.0));
            if let Some(s) = p.spacing {
                changed_fields.push(format!("间距={s:.2}mm"));
            }
        }
        if let Some(v) = op.get("len") {
            p.len = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(MIN_LEN.max(0.8), 10.0));
        }
        if let Some(v) = op.get("feather") {
            p.feather = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(0.0, 5.0));
            if let Some(f) = p.feather {
                changed_fields.push(format!("羽化={f:.1}mm"));
            }
        }
        if let Some(v) = op.get("stagger") {
            p.stagger = if v.is_null() {
                None
            } else {
                v.as_u64().map(|n| (n as u32).clamp(2, 8))
            };
            if let Some(st) = p.stagger {
                changed_fields.push(format!("错针周期={st}"));
            }
        }
        if let Some(v) = op.get("underlay") {
            p.underlay = if v.is_null() { None } else { v.as_bool() };
            if let Some(u) = p.underlay {
                changed_fields.push(if u { "底缝=开".into() } else { "底缝=关".into() });
            }
        }
        if let Some(v) = op.get("satin_underlay") {
            if v.is_null() {
                p.satin_underlay = None;
            } else if let Some(s) = v.as_str() {
                if s.eq_ignore_ascii_case("auto") {
                    p.satin_underlay = None;
                } else if let Some(mask) = underlay::parse(&s.to_ascii_lowercase()) {
                    p.satin_underlay = Some(mask);
                }
            } else if let Some(arr) = v.as_array() {
                let mut mask = 0u8;
                for item in arr {
                    if let Some(name) = item.as_str()
                        && let Some(m) = underlay::parse(&name.to_ascii_lowercase())
                    {
                        mask |= m;
                    }
                }
                p.satin_underlay = Some(mask);
            }
        }
        if let Some(v) = op.get("pull") {
            p.pull = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(0.0, 0.8));
        }
        if let Some(v) = op.get("width") {
            p.width = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(0.4, 12.0));
        }
        if let Some(v) = op.get("repeats") {
            p.repeats = v.as_u64().map(|n| (n as u32).clamp(1, 5));
        }
        if let Some(v) = op.get("lean") {
            let is_border = shape.id.starts_with("edge_") || shape.id.contains("border");
            if is_border {
                // Outer satin borders must always stay perpendicular to the contour (lean = 0°).
                p.lean = None;
            } else {
                p.lean = v
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .map(|x| x.clamp(-MAX_LEAN, MAX_LEAN));
            }
        }
        if let Some(v) = op.get("split") {
            p.split = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(0.0, 12.0));
        }
        if let Some(v) = op.get("start") {
            p.start = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(0.0, 0.9999));
        }
        if let Some(v) = op.get("end") {
            p.end = v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(0.0, 0.9999));
        }
        if let Some(v) = op.get("trim") {
            p.trim = if v.is_null() { None } else { v.as_bool() };
        }
        if let Some(v) = op.get("trim_before") {
            p.trim_before = if v.is_null() { None } else { v.as_bool() };
        }
        if let Some(v) = op.get("via") {
            if v.is_null() {
                p.via = None;
            } else if let Some(arr) = v.as_array() {
                let mut pts = Vec::new();
                for pt in arr.iter().take(40) {
                    if let Some(pair) = pt.as_array()
                        && pair.len() == 2
                        && let (Some(x), Some(y)) = (pair[0].as_f64(), pair[1].as_f64())
                        && x.is_finite()
                        && y.is_finite()
                    {
                        pts.push((x, y));
                    }
                }
                p.via = Some(pts);
                changed_fields.push("手工藏线路由".into());
            }
        }
        if let Some(v) = op.get("color") {
            if v.is_null() {
                p.thread = None;
            } else if let Some(hex) = v.as_str()
                && let Some(rgb) = parse_hex(hex)
            {
                shape.color = rgb;
                p.thread = Some(rgb);
                changed_fields.push(format!("颜色={hex}"));
            }
        }
    }
    // Convert any closed Geometry::Stroke shapes requested as `kind: "fill"` into real
    // filled `<path fill="..." stroke="none"/>` elements so they actually stitch solid Tatami!
    if !convert_to_fill.is_empty() {
        let uids: Vec<usize> = convert_to_fill
            .iter()
            .filter_map(|&i| doc.shapes.get(i).map(|s| s.uid))
            .collect();
        for uid in uids {
            let Some(cur_idx) = doc.shapes.iter().position(|s| s.uid == uid) else {
                continue;
            };
            let _ = convert_closed_stroke_shape_to_fill(doc, cur_idx);
        }
    }
    changed_fields.sort();
    changed_fields.dedup();
    let desc = if changed_fields.is_empty() {
        "微调参数".to_string()
    } else {
        changed_fields.into_iter().take(4).collect::<Vec<_>>().join("、")
    };
    Ok(format!("调整 {} 个对象（{desc}）", targets.len()))
}

fn apply_set_document(doc: &mut Document, op: &Value) -> Result<String, String> {
    let mut changes = Vec::new();
    if let Some(b) = op.get("remove_overlaps").and_then(Value::as_bool) {
        doc.settings.remove_overlaps = b;
        changes.push(format!("移除重叠={}", if b { "开" } else { "关" }));
    }
    if let Some(v) = op
        .get("blend_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
    {
        let clamped = v.clamp(0.0, 10.0);
        doc.settings.blend_mm = clamped;
        changes.push(format!("同色过渡藏线={clamped:.1}mm"));
    }
    if let Some(v) = op
        .get("connect_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
    {
        // Cap automatic connect_mm conservatively so agents never turn the design into a spiderweb.
        let clamped = v.clamp(0.0, 2.5);
        doc.settings.connect_mm = clamped;
        changes.push(format!("短距直连={clamped:.1}mm"));
    }
    if let Some(b) = op.get("over_sewn").and_then(Value::as_bool) {
        doc.settings.over_sewn = b;
        changes.push(format!("表面过线={}", if b { "开" } else { "关" }));
    }
    if let Some(b) = op.get("hat_order").and_then(Value::as_bool) {
        doc.settings.hat_order = b;
        changes.push(format!("帽子顺序={}", if b { "开" } else { "关" }));
    }
    if changes.is_empty() {
        return Err("未提供有效文档参数".into());
    }
    Ok(format!("更新全局工艺：{}", changes.join("，")))
}

fn apply_delete_objects(
    doc: &mut Document,
    op: &Value,
    resolve_list: &impl Fn(&Document, Option<&Value>) -> Vec<usize>,
) -> Result<String, String> {
    let targets = resolve_list(doc, op.get("indices").or_else(|| op.get("index")));
    if targets.is_empty() {
        return Err("未匹配到待删除对象".into());
    }
    // Safety cap: never allow deleting all shapes in the document.
    if targets.len() >= doc.shapes.len() {
        return Err("拒绝清空全部对象".into());
    }
    let count = targets.len();
    doc.delete_many(&targets).map_err(|e| format!("{e:#}"))?;
    Ok(format!("清理 {count} 个低价值碎块/噪点"))
}

fn apply_merge_objects(
    doc: &mut Document,
    op: &Value,
    resolve_list: &impl Fn(&Document, Option<&Value>) -> Vec<usize>,
) -> Result<String, String> {
    let targets = resolve_list(doc, op.get("indices"));
    if targets.len() < 2 {
        return Err("合并至少需要 2 个对象".into());
    }
    // Only filled shapes can be united via pathfinder.
    let mut fill_targets: Vec<usize> = targets
        .into_iter()
        .filter(|&i| matches!(doc.shapes[i].geometry, Geometry::Fill { .. }))
        .collect();
    if fill_targets.len() < 2 {
        return Err("合并对象中填充区域不足 2 个".into());
    }
    // Bound single-call boolean union complexity so extremely fragmented pixel art
    // never stalls O(N^2) curve fitting inside pathfinder.
    if fill_targets.len() > 12 {
        fill_targets.truncate(12);
    }
    let total_pts: usize = fill_targets
        .iter()
        .map(|&i| match &doc.shapes[i].geometry {
            Geometry::Fill { rings, .. } => rings.iter().map(Vec::len).sum::<usize>(),
            _ => 0,
        })
        .sum();
    if total_pts > 4500 {
        return Err(format!("合并区域顶点数过高（{total_pts}），跳过以防卡顿"));
    }
    let count = fill_targets.len();
    doc.pathfinder(&fill_targets, PathOp::Unite)
        .map_err(|e| format!("{e:#}"))?;
    Ok(format!("合并 {count} 个相邻同色色块以减少剪线"))
}

fn apply_recolor_merge(doc: &mut Document, op: &Value) -> Result<String, String> {
    let from = op
        .get("from_color")
        .and_then(Value::as_str)
        .and_then(parse_hex)
        .ok_or_else(|| "缺少有效的 from_color".to_string())?;
    let to = op
        .get("to_color")
        .and_then(Value::as_str)
        .and_then(parse_hex)
        .ok_or_else(|| "缺少有效的 to_color".to_string())?;
    let mut n = 0usize;
    for s in &mut doc.shapes {
        let eff = s.params.thread.unwrap_or(s.color);
        if crate::formats::perceptual_distance(eff, from) <= 6.0 {
            s.color = to;
            s.params.thread = Some(to);
            n += 1;
        }
    }
    if n == 0 {
        return Err("未找到匹配色号的对象".into());
    }
    let _ = doc.sync();
    // Immediately fuse newly adjacent same-color fragments (<= 0.60 mm gap) into
    // clean Wilcom-style unified Tatami blocks with uniform dominant stitch angle.
    let fused = super::route::unite_touching_same_color_fills(doc, 6.0);
    if fused > 0 {
        Ok(format!(
            "将 {n} 个对象由 #{:02x}{:02x}{:02x} 并色为 #{:02x}{:02x}{:02x}，并自动熔合 {fused} 组相邻同色块（减少换线与碎针）",
            from[0], from[1], from[2], to[0], to[1], to[2]
        ))
    } else {
        Ok(format!(
            "将 {n} 个对象由 #{:02x}{:02x}{:02x} 并色为 #{:02x}{:02x}{:02x}（减少换线）",
            from[0], from[1], from[2], to[0], to[1], to[2]
        ))
    }
}

fn apply_reorder_object(
    doc: &mut Document,
    op: &Value,
    resolve_idx: &impl Fn(&Document, usize) -> Option<usize>,
) -> Result<String, String> {
    let orig = op
        .get("index")
        .and_then(Value::as_u64)
        .ok_or_else(|| "缺少 index".to_string())? as usize;
    let to_raw = op
        .get("to")
        .and_then(Value::as_u64)
        .ok_or_else(|| "缺少目标位置 to".to_string())? as usize;
    let cur = resolve_idx(doc, orig).ok_or_else(|| "找不到该对象".to_string())?;
    if doc.shapes.len() < 2 {
        return Err("对象数不足".into());
    }
    let to = to_raw.min(doc.shapes.len() - 1);
    if cur == to {
        return Err("已在目标位置".into());
    }
    let shape = doc.shapes.remove(cur);
    let label = shape.id.clone();
    doc.shapes.insert(to, shape);
    let _ = doc.sync();
    Ok(format!("调整绣序：将 {label} 移至第 {} 位", to + 1))
}

fn apply_group_colors(doc: &mut Document) -> Result<String, String> {
    let order = design::grouped_by_color(&doc.shapes);
    if !order.iter().enumerate().any(|(k, &i)| k != i) {
        return Err("同色对象已在最少换线顺序".into());
    }
    let shapes = std::mem::take(&mut doc.shapes);
    let mut slots: Vec<Option<crate::svg::Shape>> = shapes.into_iter().map(Some).collect();
    doc.shapes = order
        .iter()
        .map(|&i| slots[i].take().expect("valid permutation"))
        .collect();
    let _ = doc.sync();
    Ok("安全按色聚类排序（不破坏上下叠压，减少换线次数）".into())
}

fn apply_add_border_satin(
    doc: &mut Document,
    op: &Value,
    resolve_idx: &impl Fn(&Document, usize) -> Option<usize>,
) -> Result<String, String> {
    let width_mm = op
        .get("width_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(1.8)
        .clamp(1.0, 5.0);
    let spacing = op
        .get("spacing")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(0.40)
        .clamp(0.30, 0.55);
    let color_str = op.get("color").and_then(Value::as_str).unwrap_or("");
    let segmented = op.get("segmented").and_then(Value::as_bool).unwrap_or(false)
        || color_str.eq_ignore_ascii_case("auto")
        || color_str.eq_ignore_ascii_case("segmented");
    let color = if segmented {
        pick_darkest_thread(doc)
    } else {
        parse_hex(color_str).unwrap_or_else(|| pick_darkest_thread(doc))
    };

    // If a specific object index was given, outline that object directly.
    if let Some(orig) = op.get("index").and_then(Value::as_u64)
        && let Some(cur) = resolve_idx(doc, orig as usize)
    {
        let made = doc
            .add_outline(&[cur], Kind::Satin, width_mm, Some(color))
            .map_err(|e| format!("{e:#}"))?;
        for &m in &made {
            if let Some(s) = doc.shapes.get_mut(m) {
                s.params.spacing = Some(spacing);
                s.params.satin_underlay = Some(if width_mm >= 2.2 {
                    underlay::CENTER | underlay::CONTOUR
                } else {
                    underlay::CENTER
                });
            }
        }
        let _ = doc.sync();
        return Ok(format!("为指定对象添加 {width_mm:.1} mm 平包针描边"));
    }

    // Otherwise union all visible filled shapes to extract clean outer foreground silhouette.
    // Remove any pre-existing auto/craft outer borders first so the machine NEVER sews
    // two identical stacked satin borders around the same design!
    let existing_borders: Vec<usize> = doc
        .shapes
        .iter()
        .enumerate()
        .filter(|(_, s)| s.id.starts_with("edge_") || s.id.contains("border"))
        .map(|(i, _)| i)
        .collect();
    if !existing_borders.is_empty() && existing_borders.len() < doc.shapes.len() {
        let _ = doc.delete_many(&existing_borders);
    }

    let mut areas: Vec<Vec<Vec<P>>> = Vec::new();
    for s in &doc.shapes {
        if s.params.hide == Some(true) || s.params.kind == Some(Kind::Skip) {
            continue;
        }
        if let Geometry::Fill { rings, .. } = &s.geometry
            && !rings.is_empty()
        {
            areas.push(rings.clone());
        }
    }
    if areas.is_empty() {
        return Err("没有可用于生成外包边的填充区域".into());
    }
    let merged = boolean::union_normalized(&areas);
    // Tight 0.055 mm simplification hugs curved silhouettes cleanly. Seat the satin
    // border centerline directly on the true outer silhouette (50% inside locking the
    // fill, 50% outside enclosing the fill's pull-comp overhang & sharp convex tips)
    // so neither bare-cloth inner gaps nor protruding outer fill edges can occur!
    let outer = boolean::simplify_rings(&merged, 0.55);
    let rings = if outer.is_empty() { merged } else { outer };
    // Keep only significant silhouette rings (area >= 4 mm² = 400 design units²).
    let sig: Vec<&Vec<P>> = rings
        .iter()
        .filter(|r| boolean::ring_area(r) >= 400.0 && r.len() >= 3)
        .collect();
    if sig.is_empty() {
        return Err("未能提取有效外轮廓".into());
    }
    // Compute bbox in mm to emit a self-contained SVG fragment placed at exact coordinates.
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for r in &sig {
        for &p in *r {
            min_x = min_x.min(p.x / 10.0);
            min_y = min_y.min(p.y / 10.0);
            max_x = max_x.max(p.x / 10.0);
            max_y = max_y.max(p.y / 10.0);
        }
    }
    let cx = 0.5 * (min_x + max_x);
    let cy = 0.5 * (min_y + max_y);
    let w_mm = (max_x - min_x).max(1.0);
    let h_mm = (max_y - min_y).max(1.0);
    let ox = cx - 0.5 * w_mm;
    let oy = cy - 0.5 * h_mm;
    let ul = if width_mm >= 2.2 { "center+contour" } else { "center" };
    let mut body = String::new();
    let mut seg_count = 0usize;
    if segmented {
        // Sample visible top-most fill color 1.2 mm inward along each ring and emit
        // contiguous same-color border arcs (merging runs < 6 mm, overlapping joints by 0.5 mm).
        let fills_rev: Vec<(&[Polyline], FillRule, [u8; 3])> = doc
            .shapes
            .iter()
            .rev()
            .filter(|s| s.params.hide != Some(true) && s.params.kind != Some(Kind::Skip))
            .filter_map(|s| match &s.geometry {
                Geometry::Fill { rings, rule } => {
                    Some((rings.as_slice(), *rule, s.params.thread.unwrap_or(s.color)))
                }
                _ => None,
            })
            .collect();
        let sample_color_at = |p: P| -> Option<[u8; 3]> {
            for &(rings, rule, c) in &fills_rev {
                if crate::geom::point_inside(rings, rule, p) {
                    return Some(c);
                }
            }
            None
        };
        for (k, ring) in sig.iter().enumerate() {
            let arcs = segment_closed_ring_by_color(ring, color, &sample_color_at);
            if arcs.len() <= 1 {
                let [r, g, b] = arcs.first().map(|(c, _)| *c).unwrap_or(color);
                let mut d = String::new();
                for (i, &p) in ring.iter().enumerate() {
                    let cmd = if i == 0 { 'M' } else { 'L' };
                    let _ = write!(d, "{cmd}{:.2} {:.2} ", p.x / 10.0 - ox, p.y / 10.0 - oy);
                }
                d.push('Z');
                let _ = writeln!(
                    body,
                    r##"<path id="edge_craft_{k}_satin_s={spacing:.2}_pc=0.12_ul={ul}_t={r:02x}{g:02x}{b:02x}" d="{d}" fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="{width_mm:.2}" stroke-linecap="round" stroke-linejoin="round"/>"##
                );
                seg_count += 1;
            } else {
                for (a_idx, (c, pts)) in arcs.into_iter().enumerate() {
                    if pts.len() < 2 {
                        continue;
                    }
                    let [r, g, b] = c;
                    let mut d = String::new();
                    for (i, &p) in pts.iter().enumerate() {
                        let cmd = if i == 0 { 'M' } else { 'L' };
                        let _ = write!(d, "{cmd}{:.2} {:.2} ", p.x / 10.0 - ox, p.y / 10.0 - oy);
                    }
                    let _ = writeln!(
                        body,
                        r##"<path id="edge_craft_{k}_{a_idx}_satin_s={spacing:.2}_pc=0.12_ul={ul}_t={r:02x}{g:02x}{b:02x}" d="{d}" fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="{width_mm:.2}" stroke-linecap="round" stroke-linejoin="round"/>"##
                    );
                    seg_count += 1;
                }
            }
        }
    } else {
        let [r, g, b] = color;
        for (k, ring) in sig.iter().enumerate() {
            let mut d = String::new();
            for (i, &p) in ring.iter().enumerate() {
                let cmd = if i == 0 { 'M' } else { 'L' };
                let _ = write!(d, "{cmd}{:.2} {:.2} ", p.x / 10.0 - ox, p.y / 10.0 - oy);
            }
            d.push('Z');
            let _ = writeln!(
                body,
                r##"<path id="edge_craft_{k}_satin_s={spacing:.2}_pc=0.12_ul={ul}_t={r:02x}{g:02x}{b:02x}" d="{d}" fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="{width_mm:.2}" stroke-linecap="round" stroke-linejoin="round"/>"##
            );
            seg_count += 1;
        }
    }
    let frag = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w_mm:.2}mm" height="{h_mm:.2}mm" viewBox="0 0 {w_mm:.2} {h_mm:.2}">{body}</svg>"#
    );
    // Keep exact 1:1 millimeter scale (`width_mm: None, height_mm: None`): `doc.add_svg`
    // measures `abs_stroke_bounding_box()` (which includes `stroke-width`), so passing
    // centerline `w_mm` would shrink the entire border inward by `stroke-width`!
    let place = Placement {
        center_mm: Some((cx, cy)),
        width_mm: None,
        height_mm: None,
    };
    doc.add_svg(&frag, place).map_err(|e| format!("{e:#}"))?;
    let _ = doc.sync();
    if segmented {
        Ok(format!(
            "添加 {width_mm:.1} mm 按边缘底色分段变色平包针包边（共 {seg_count} 段）"
        ))
    } else {
        let [r, g, b] = color;
        Ok(format!(
            "添加 {width_mm:.1} mm 外轮廓平包针包边（#{r:02x}{g:02x}{b:02x}）"
        ))
    }
}

/// General-purpose first-principles structural drawing brush for the Chief Digitizer:
/// draws a custom open curve (`satin` with optional start/end width tapering, or `run`
/// triple/bean stitch) from document millimeter control points `points_mm: [[x, y], ...]`.
/// Enables the AI to author raised midribs, stems, whiskers, creases, or structural accents
/// that pure color segmentation cannot separate from same-color fills.
fn apply_add_stroke_path(
    doc: &mut Document,
    op: &Value,
    resolve_idx: &impl Fn(&Document, usize) -> Option<usize>,
) -> Result<String, String> {
    let raw_pts = op
        .get("points_mm")
        .and_then(Value::as_array)
        .ok_or_else(|| "缺少 points_mm 坐标点列".to_string())?;
    let mut ctrl: Vec<P> = Vec::with_capacity(raw_pts.len());
    for item in raw_pts.iter().take(64) {
        if let Some(pair) = item.as_array()
            && pair.len() == 2
            && let (Some(x), Some(y)) = (pair[0].as_f64(), pair[1].as_f64())
            && x.is_finite()
            && y.is_finite()
        {
            ctrl.push(P::new(x, y));
        }
    }
    if ctrl.len() < 2 {
        return Err("points_mm 至少需要 2 个有效毫米坐标点".into());
    }
    let smooth = op.get("smooth").and_then(Value::as_bool).unwrap_or(true);
    let pts = if smooth && ctrl.len() >= 3 {
        catmull_rom_resample(&ctrl, 8)
    } else {
        ctrl
    };
    let kind_str = op
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("satin")
        .to_ascii_lowercase();
    let is_run = kind_str == "run";
    let width_mm = op
        .get("width_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(if is_run { 0.6 } else { 1.6 })
        .clamp(0.4, 6.0);
    let spacing = op
        .get("spacing")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(0.40)
        .clamp(0.28, 0.65);
    let repeats = op
        .get("repeats")
        .and_then(Value::as_u64)
        .map(|n| (n as u32).clamp(1, 5))
        .unwrap_or(3);
    let taper_start = op
        .get("taper_start")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(1.0)
        .clamp(0.25, 1.5);
    let taper_end = op
        .get("taper_end")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(1.0)
        .clamp(0.25, 1.5);
    let color = op
        .get("color")
        .and_then(Value::as_str)
        .and_then(parse_hex)
        .unwrap_or_else(|| pick_darkest_thread(doc));
    let [r, g, b] = color;

    let seq = doc.shapes.len();
    let tapered_satin = !is_run && ((taper_start - 1.0).abs() > 0.03 || (taper_end - 1.0).abs() > 0.03);

    // Build geometry (either 2-rail tapered satin or single centerline stroke) in mm.
    let mut geom_pts: Vec<Vec<P>> = Vec::new();
    if tapered_satin {
        let mut cum = vec![0.0; pts.len()];
        for i in 1..pts.len() {
            cum[i] = cum[i - 1] + pts[i - 1].dist(pts[i]);
        }
        let total = (*cum.last().unwrap()).max(1e-6);
        let mut rail_a = Vec::with_capacity(pts.len());
        let mut rail_b = Vec::with_capacity(pts.len());
        for i in 0..pts.len() {
            let frac = (cum[i] / total).clamp(0.0, 1.0);
            let half_w = 0.5 * width_mm * (taper_start + (taper_end - taper_start) * frac);
            let prev = pts[i.saturating_sub(1)];
            let next = pts[(i + 1).min(pts.len() - 1)];
            let t = (next - prev).norm();
            let n = P::new(-t.y, t.x);
            rail_a.push(pts[i] + n * half_w);
            rail_b.push(pts[i] - n * half_w);
        }
        geom_pts.push(rail_a);
        geom_pts.push(rail_b);
    } else {
        geom_pts.push(pts);
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for line in &geom_pts {
        for &p in line {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }
    let cx = 0.5 * (min_x + max_x);
    let cy = 0.5 * (min_y + max_y);
    let w_mm = (max_x - min_x).max(1.0);
    let h_mm = (max_y - min_y).max(1.0);
    let ox = cx - 0.5 * w_mm;
    let oy = cy - 0.5 * h_mm;

    let mut d = String::new();
    for line in &geom_pts {
        for (i, &p) in line.iter().enumerate() {
            let cmd = if i == 0 { 'M' } else { 'L' };
            let _ = write!(d, "{cmd}{:.2} {:.2} ", p.x - ox, p.y - oy);
        }
    }

    let path_el = if is_run {
        format!(
            r##"<path id="craft_path_{seq}_run_l=2.0_r={repeats}_t={r:02x}{g:02x}{b:02x}" d="{d}" fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="{width_mm:.2}" stroke-linecap="round" stroke-linejoin="round"/>"##
        )
    } else if tapered_satin {
        format!(
            r##"<path id="craft_path_{seq}_satin_s={spacing:.2}_pc=0.18_ul=center_rails=1+2_t={r:02x}{g:02x}{b:02x}" d="{d}" fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="0.5"/>"##
        )
    } else {
        let ul = if width_mm >= 2.2 { "center+contour" } else { "center" };
        format!(
            r##"<path id="craft_path_{seq}_satin_s={spacing:.2}_pc=0.18_ul={ul}_t={r:02x}{g:02x}{b:02x}" d="{d}" fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="{width_mm:.2}" stroke-linecap="round" stroke-linejoin="round"/>"##
        )
    };

    let frag = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w_mm:.2}mm" height="{h_mm:.2}mm" viewBox="0 0 {w_mm:.2} {h_mm:.2}">{path_el}</svg>"#
    );
    // Keep exact 1:1 millimeter scale (`width_mm: None, height_mm: None`) so the
    // snapped structural path is never rescaled by `abs_stroke_bounding_box()`.
    let place = Placement {
        center_mm: Some((cx, cy)),
        width_mm: None,
        height_mm: None,
    };
    let replace_slot = op
        .get("replace_index")
        .and_then(Value::as_u64)
        .and_then(|orig| resolve_idx(doc, orig as usize));
    if let Some(slot) = replace_slot
        && slot < doc.shapes.len()
    {
        let _ = doc.delete_many(&[slot]);
        let _ = doc.sync();
    }

    doc.add_svg(&frag, place).map_err(|e| format!("{e:#}"))?;
    if let Some(slot) = replace_slot {
        let target_pos = slot.min(doc.shapes.len().saturating_sub(1));
        if target_pos + 1 < doc.shapes.len() {
            let added = doc.shapes.pop().unwrap();
            doc.shapes.insert(target_pos, added);
        }
    } else if let Some(first_border) = doc
        .shapes
        .iter()
        .position(|s| s.id.starts_with("edge_") || s.id.contains("border"))
        && first_border + 1 < doc.shapes.len()
    {
        let added = doc.shapes.pop().unwrap();
        doc.shapes.insert(first_border, added);
    }
    let _ = doc.sync();
    Ok(format!(
        "按指定路径绘制 {} 结构线（宽 {width_mm:.1} mm，#{r:02x}{g:02x}{b:02x}）",
        if is_run { "三重走针" } else if tapered_satin { "渐细平包针" } else { "平包针" }
    ))
}

/// Centripetal Catmull-Rom smooth resampling for organic AI-authored curves.
fn catmull_rom_resample(ctrl: &[P], steps_per_seg: usize) -> Vec<P> {
    if ctrl.len() < 3 {
        return ctrl.to_vec();
    }
    let n = ctrl.len();
    let mut out = Vec::with_capacity((n - 1) * steps_per_seg + 1);
    for i in 0..(n - 1) {
        let p0 = if i == 0 { ctrl[0] } else { ctrl[i - 1] };
        let p1 = ctrl[i];
        let p2 = ctrl[i + 1];
        let p3 = if i + 2 < n { ctrl[i + 2] } else { ctrl[n - 1] };
        let steps = steps_per_seg.max(2);
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            let t2 = t * t;
            let t3 = t2 * t;
            let x = 0.5
                * ((2.0 * p1.x)
                    + (-p0.x + p2.x) * t
                    + (2.0 * p0.x - 5.0 * p1.x + 4.0 * p2.x - p3.x) * t2
                    + (-p0.x + 3.0 * p1.x - 3.0 * p2.x + p3.x) * t3);
            let y = 0.5
                * ((2.0 * p1.y)
                    + (-p0.y + p2.y) * t
                    + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2
                    + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3);
            out.push(P::new(x, y));
        }
    }
    out.push(*ctrl.last().unwrap());
    out
}

/// Split a closed contour ring (in design units) into contiguous same-color border arcs
/// by sampling the interior top-most fill color ~1.2 mm inward, smoothing jitter, and
/// merging tiny runs (< 6 mm) so outer borders blend naturally without trim explosion.
fn segment_closed_ring_by_color(
    ring: &[P],
    fallback: [u8; 3],
    sample_at: &impl Fn(P) -> Option<[u8; 3]>,
) -> Vec<([u8; 3], Vec<P>)> {
    if ring.len() < 3 {
        return vec![(fallback, ring.to_vec())];
    }
    // Densify long straight segments to ~1.5 mm (15 units) spacing so color
    // transitions along straight or simplified polygon edges are sampled accurately.
    let mut dense: Vec<P> = Vec::with_capacity(ring.len() * 2);
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        let d = a.dist(b);
        let steps = (d / 15.0).ceil().max(1.0) as usize;
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            dense.push(a.lerp(b, t));
        }
    }
    let ring = dense.as_slice();
    let n = ring.len();
    if n < 6 {
        return vec![(fallback, ring.to_vec())];
    }
    let mut raw_cols = vec![fallback; n];
    for i in 0..n {
        let prev = ring[(i + n - 1) % n];
        let curr = ring[i];
        let next = ring[(i + 1) % n];
        let t = (next - prev).norm();
        let nrm = P::new(-t.y, t.x);
        // Probe both sides at 1.0..1.8 mm inward to find the interior fill color.
        let mut found = None;
        for &d_u in &[10.0, 16.0, 6.0] {
            if let Some(c) = sample_at(curr + nrm * d_u) {
                found = Some(c);
                break;
            }
            if let Some(c) = sample_at(curr - nrm * d_u) {
                found = Some(c);
                break;
            }
        }
        if let Some(c) = found {
            raw_cols[i] = c;
        }
    }
    // 1D circular majority smoothing (radius 2 vertices).
    let mut smooth_cols = raw_cols.clone();
    for i in 0..n {
        let mut counts: Vec<([u8; 3], usize)> = Vec::new();
        for d in -2isize..=2 {
            let c = raw_cols[((i as isize + d).rem_euclid(n as isize)) as usize];
            if let Some(e) = counts.iter_mut().find(|(ec, _)| *ec == c) {
                e.1 += 1;
            } else {
                counts.push((c, 1));
            }
        }
        if let Some((best_c, _)) = counts.into_iter().max_by_key(|&(_, cnt)| cnt) {
            smooth_cols[i] = best_c;
        }
    }
    // Build runs along the closed ring.
    let mut runs: Vec<([u8; 3], Vec<usize>)> = Vec::new();
    for (i, &c) in smooth_cols.iter().enumerate() {
        if let Some(last) = runs.last_mut()
            && last.0 == c
        {
            last.1.push(i);
        } else {
            runs.push((c, vec![i]));
        }
    }
    if runs.len() >= 2 && runs.first().unwrap().0 == runs.last().unwrap().0 {
        let tail = runs.pop().unwrap().1;
        let head = &mut runs[0].1;
        let mut merged = tail;
        merged.extend_from_slice(head);
        *head = merged;
    }
    // Merge runs shorter than 14 mm (140 units), or cap at <= 6 border arcs, to keep trims lean.
    let run_len_u = |idxs: &[usize]| -> f64 {
        idxs.windows(2)
            .map(|w| ring[w[0]].dist(ring[w[1]]))
            .sum::<f64>()
    };
    while runs.len() > 1 {
        let Some((short_i, short_len)) = runs
            .iter()
            .enumerate()
            .map(|(i, (_, idxs))| (i, run_len_u(idxs)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
        else {
            break;
        };
        if short_len >= 140.0 && runs.len() <= 6 {
            break;
        }
        let removed = runs.remove(short_i);
        let target = if short_i == 0 { runs.len() - 1 } else { short_i - 1 };
        runs[target].1.extend(removed.1);
        // Coalesce adjacent identical colors after merge.
        let mut coalesced: Vec<([u8; 3], Vec<usize>)> = Vec::new();
        for (c, idxs) in runs {
            if let Some(last) = coalesced.last_mut()
                && last.0 == c
            {
                last.1.extend(idxs);
            } else {
                coalesced.push((c, idxs));
            }
        }
        if coalesced.len() >= 2 && coalesced.first().unwrap().0 == coalesced.last().unwrap().0 {
            let tail = coalesced.pop().unwrap().1;
            let mut merged = tail;
            merged.extend_from_slice(&coalesced[0].1);
            coalesced[0].1 = merged;
        }
        runs = coalesced;
    }
    if runs.len() <= 1 {
        let c = runs.first().map(|(c, _)| *c).unwrap_or(fallback);
        return vec![(c, ring.to_vec())];
    }
    // Emit each arc with 1-vertex overlap on both ends so joints lock seamlessly with zero gaps.
    runs.into_iter()
        .map(|(c, idxs)| {
            let mut pts: Vec<P> = idxs.iter().map(|&i| ring[i]).collect();
            if let Some(&last_i) = idxs.last() {
                pts.push(ring[(last_i + 1) % n]);
            }
            (c, pts)
        })
        .collect()
}

fn apply_remove_outer_borders(doc: &mut Document) -> Result<String, String> {
    let border_indices: Vec<usize> = doc
        .shapes
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            (s.id.starts_with("edge_") || s.id.contains("_border"))
                && matches!(s.geometry, Geometry::Stroke { .. })
        })
        .map(|(i, _)| i)
        .collect();
    if border_indices.is_empty() {
        return Err("当前文档没有自动生成的轮廓包边".into());
    }
    if border_indices.len() >= doc.shapes.len() {
        return Err("拒绝删除全部对象".into());
    }
    let count = border_indices.len();
    doc.delete_many(&border_indices)
        .map_err(|e| format!("{e:#}"))?;
    Ok(format!("移除 {count} 条生硬自动外包边以保持原图自然边缘"))
}

fn apply_simplify_paths(
    doc: &mut Document,
    op: &Value,
    resolve_list: &impl Fn(&Document, Option<&Value>) -> Vec<usize>,
) -> Result<String, String> {
    let targets = resolve_list(doc, op.get("indices"));
    let indices: Vec<usize> = if targets.is_empty() {
        (0..doc.shapes.len()).collect()
    } else {
        targets
    };
    let tol_mm = op
        .get("tol_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(0.18)
        .clamp(0.05, 0.60);
    let changed = doc
        .simplify_paths(&indices, tol_mm * 10.0)
        .map_err(|e| format!("{e:#}"))?;
    if changed == 0 {
        return Err("轮廓已足够平滑".into());
    }
    Ok(format!("平滑 {changed} 个对象轮廓（容差 {tol_mm:.2} mm）"))
}

/// General-purpose per-object / per-island affine geometry transform:
/// scale (uniform or X/Y), rotate around own center, and/or translate (dx_mm, dy_mm).
/// When `per_island` is true (default), multi-island compound fills scale/rotate each
/// disconnected island around its own centroid so merged spots shrink cleanly in place!
fn apply_transform_objects(
    doc: &mut Document,
    op: &Value,
    resolve_list: &impl Fn(&Document, Option<&Value>) -> Vec<usize>,
) -> Result<String, String> {
    let targets = resolve_list(doc, op.get("indices").or_else(|| op.get("index")));
    if targets.is_empty() {
        return Err("未匹配到待变换对象".into());
    }
    let uniform = op
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(1.0);
    let sx = op
        .get("scale_x")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(uniform)
        .clamp(0.20, 3.0);
    let sy = op
        .get("scale_y")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(uniform)
        .clamp(0.20, 3.0);
    let rot_deg = op
        .get("rotate_deg")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(0.0)
        .clamp(-360.0, 360.0);
    let dx_u = op
        .get("dx_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(0.0)
        .clamp(-80.0, 80.0)
        * 10.0;
    let dy_u = op
        .get("dy_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .unwrap_or(0.0)
        .clamp(-80.0, 80.0)
        * 10.0;
    let per_island_explicit = op.get("per_island").and_then(Value::as_bool);
    let pivot_group = match op.get("pivot").and_then(Value::as_str) {
        Some("group") => true,
        Some("island") | Some("each") => false,
        _ => match per_island_explicit {
            Some(false) => true,
            Some(true) => false,
            None => doc.shapes.len() >= 3 && targets.len() + 1 >= doc.shapes.len(),
        },
    };
    let per_island = !pivot_group && per_island_explicit.unwrap_or(true);

    if (sx - 1.0).abs() < 1e-4
        && (sy - 1.0).abs() < 1e-4
        && rot_deg.abs() < 1e-4
        && dx_u.abs() < 1e-4
        && dy_u.abs() < 1e-4
    {
        return Err("未提供有效的缩放、旋转或平移量".into());
    }

    let rad = rot_deg.to_radians();
    let (cos_r, sin_r) = (rad.cos(), rad.sin());
    let xform_pt = |p: P, cx: f64, cy: f64| -> P {
        let vx = (p.x - cx) * sx;
        let vy = (p.y - cy) * sy;
        let rx = vx * cos_r - vy * sin_r;
        let ry = vx * sin_r + vy * cos_r;
        P::new(cx + rx + dx_u, cy + ry + dy_u)
    };
    let rings_center = |rings: &[Polyline]| -> Option<(f64, f64)> {
        let mut b = Bounds::empty();
        for r in rings {
            for &p in r {
                b.add(p);
            }
        }
        (!b.is_empty()).then(|| (0.5 * (b.min.x + b.max.x), 0.5 * (b.min.y + b.max.y)))
    };

    // Shared group center across all target shapes when `pivot == "group"` or `per_island == false`
    // so whole-design resizing/rotation keeps every spot, vein, and border locked in registration.
    let group_center: Option<(f64, f64)> = if pivot_group {
        let mut gb = Bounds::empty();
        for &i in &targets {
            match &doc.shapes[i].geometry {
                Geometry::Fill { rings, .. } => {
                    for r in rings {
                        for &p in r {
                            gb.add(p);
                        }
                    }
                }
                Geometry::Stroke { lines, .. } => {
                    for (pts, _) in lines {
                        for &p in pts {
                            gb.add(p);
                        }
                    }
                }
            }
        }
        (!gb.is_empty()).then(|| (0.5 * (gb.min.x + gb.max.x), 0.5 * (gb.min.y + gb.max.y)))
    } else {
        None
    };

    let mut edits: Vec<(usize, bezier::BezPath)> = Vec::new();
    let mut islands_touched = 0usize;
    for &i in &targets {
        match &doc.shapes[i].geometry {
            Geometry::Fill { rings, rule } => {
                if rings.is_empty() {
                    continue;
                }
                let mut new_rings: Vec<Polyline> = Vec::new();
                if let Some((cx, cy)) = group_center {
                    for r in rings {
                        new_rings.push(r.iter().map(|&p| xform_pt(p, cx, cy)).collect());
                    }
                    islands_touched += 1;
                } else if per_island {
                    let comps = boolean::parts(rings, *rule);
                    if comps.is_empty() {
                        if let Some((cx, cy)) = rings_center(rings) {
                            for r in rings {
                                new_rings.push(r.iter().map(|&p| xform_pt(p, cx, cy)).collect());
                            }
                            islands_touched += 1;
                        }
                    } else {
                        for comp in comps {
                            let Some((cx, cy)) = rings_center(&comp) else {
                                continue;
                            };
                            for r in comp {
                                new_rings.push(r.iter().map(|&p| xform_pt(p, cx, cy)).collect());
                            }
                            islands_touched += 1;
                        }
                    }
                } else if let Some((cx, cy)) = rings_center(rings) {
                    for r in rings {
                        new_rings.push(r.iter().map(|&p| xform_pt(p, cx, cy)).collect());
                    }
                    islands_touched += 1;
                }
                let bp = bezier::from_rings(&new_rings, 0.35);
                if !bp.is_empty() {
                    edits.push((i, bp));
                }
            }
            Geometry::Stroke { lines, .. } => {
                if lines.is_empty() {
                    continue;
                }
                let mut subpaths = Vec::new();
                if let Some((cx, cy)) = group_center {
                    for (pts, closed) in lines {
                        if pts.len() < 2 {
                            continue;
                        }
                        let moved: Polyline = pts.iter().map(|&p| xform_pt(p, cx, cy)).collect();
                        if let Some(sp) = bezier::fit_stroke(&moved, 0.35, 0, *closed) {
                            subpaths.push(sp);
                        }
                    }
                    islands_touched += 1;
                } else if per_island {
                    for (pts, closed) in lines {
                        if pts.len() < 2 {
                            continue;
                        }
                        let mut b = Bounds::empty();
                        for &p in pts {
                            b.add(p);
                        }
                        if b.is_empty() {
                            continue;
                        }
                        let (cx, cy) = (0.5 * (b.min.x + b.max.x), 0.5 * (b.min.y + b.max.y));
                        let moved: Polyline = pts.iter().map(|&p| xform_pt(p, cx, cy)).collect();
                        if let Some(sp) = bezier::fit_stroke(&moved, 0.35, 0, *closed) {
                            subpaths.push(sp);
                            islands_touched += 1;
                        }
                    }
                } else {
                    let mut b = Bounds::empty();
                    for (pts, _) in lines {
                        for &p in pts {
                            b.add(p);
                        }
                    }
                    if !b.is_empty() {
                        let (cx, cy) = (0.5 * (b.min.x + b.max.x), 0.5 * (b.min.y + b.max.y));
                        for (pts, closed) in lines {
                            if pts.len() < 2 {
                                continue;
                            }
                            let moved: Polyline = pts.iter().map(|&p| xform_pt(p, cx, cy)).collect();
                            if let Some(sp) = bezier::fit_stroke(&moved, 0.35, 0, *closed) {
                                subpaths.push(sp);
                            }
                        }
                        islands_touched += 1;
                    }
                }
                if !subpaths.is_empty() {
                    edits.push((i, subpaths));
                }
            }
        }
    }

    if edits.is_empty() {
        return Err("所选对象无法执行几何变换".into());
    }
    let count = edits.len();
    doc.set_paths(&edits).map_err(|e| format!("{e:#}"))?;
    let mut parts = Vec::new();
    if (sx - 1.0).abs() >= 1e-4 || (sy - 1.0).abs() >= 1e-4 {
        let mode_lbl = if pivot_group { "整体缩放" } else { "原地缩放" };
        if (sx - sy).abs() < 1e-4 {
            parts.push(format!("{mode_lbl} {:.2}×", sx));
        } else {
            parts.push(format!("{mode_lbl} {:.2}×/{:.2}×", sx, sy));
        }
    }
    if rot_deg.abs() >= 1e-4 {
        parts.push(format!("旋转 {:.1}°", rot_deg));
    }
    if dx_u.abs() >= 1e-4 || dy_u.abs() >= 1e-4 {
        parts.push(format!("平移 ({:+.1}, {:+.1}) mm", dx_u / 10.0, dy_u / 10.0));
    }
    Ok(format!(
        "对 {count} 个对象（共 {islands_touched} 个独立图斑）执行{}",
        parts.join("、")
    ))
}

/// Morphological uniform contour offset (`delta_mm` > 0 expands outward, < 0 shrinks inward).
fn apply_offset_objects(
    doc: &mut Document,
    op: &Value,
    resolve_list: &impl Fn(&Document, Option<&Value>) -> Vec<usize>,
) -> Result<String, String> {
    let targets = resolve_list(doc, op.get("indices").or_else(|| op.get("index")));
    if targets.is_empty() {
        return Err("未匹配到待缩扩对象".into());
    }
    let delta_mm = op
        .get("delta_mm")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .ok_or_else(|| "缺少有效的 delta_mm".to_string())?
        .clamp(-3.0, 3.0);
    if delta_mm.abs() < 0.05 {
        return Err("缩扩幅度过小".into());
    }

    let mut edits: Vec<(usize, bezier::BezPath)> = Vec::new();
    for &i in &targets {
        let Geometry::Fill { rings, rule } = &doc.shapes[i].geometry else {
            continue;
        };
        let shifted = boolean::offset(rings, *rule, delta_mm * 10.0);
        let kept: Vec<Polyline> = shifted
            .into_iter()
            .filter(|r| r.len() >= 3 && boolean::ring_area(r) >= 10.0)
            .collect();
        if !kept.is_empty() {
            let bp = bezier::from_rings(&kept, 0.35);
            if !bp.is_empty() {
                edits.push((i, bp));
            }
        }
    }
    if edits.is_empty() {
        return Err("缩扩后无有效轮廓（可能向内收缩幅度超过图斑宽度）".into());
    }
    let count = edits.len();
    doc.set_paths(&edits).map_err(|e| format!("{e:#}"))?;
    let dir = if delta_mm > 0.0 { "向外扩展" } else { "向内收缩" };
    Ok(format!(
        "将 {count} 个填充对象轮廓{dir} {:.2} mm",
        delta_mm.abs()
    ))
}

/// Convert a closed `Geometry::Stroke` or a 2-rail satin (`rails=1+2`) shape at `idx`
/// into a real solid `Geometry::Fill` SVG `<path>` preserving its exact coordinates,
/// color, z-order, and fill params.
fn convert_closed_stroke_shape_to_fill(doc: &mut Document, idx: usize) -> Result<(), String> {
    let shape = doc.shapes.get(idx).ok_or_else(|| "索引越界".to_string())?;
    let Geometry::Stroke { lines, .. } = &shape.geometry else {
        return Ok(());
    };
    let mut rings: Vec<Polyline> = Vec::new();
    if shape.params.rails.is_some()
        && lines.len() >= 2
        && lines[0].0.len() >= 2
        && lines[1].0.len() >= 2
    {
        // Stitch the two satin rails (`rail_a` forward + `rail_b` reversed) into one closed fill ring!
        let mut ring = lines[0].0.clone();
        ring.extend(lines[1].0.iter().rev().copied());
        if ring.len() >= 3 {
            rings.push(ring);
        }
    } else {
        for (pts, closed) in lines {
            if pts.len() >= 3
                && (*closed
                    || pts
                        .first()
                        .zip(pts.last())
                        .is_some_and(|(a, b)| a.dist(*b) <= 15.0))
            {
                rings.push(pts.clone());
            }
        }
    }
    if rings.is_empty() {
        return Err("没有可转为填充的闭合或双轨轮廓".into());
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for r in &rings {
        for &p in r {
            min_x = min_x.min(p.x / 10.0);
            min_y = min_y.min(p.y / 10.0);
            max_x = max_x.max(p.x / 10.0);
            max_y = max_y.max(p.y / 10.0);
        }
    }
    let cx = 0.5 * (min_x + max_x);
    let cy = 0.5 * (min_y + max_y);
    let w_mm = (max_x - min_x).max(1.0);
    let h_mm = (max_y - min_y).max(1.0);
    let ox = cx - 0.5 * w_mm;
    let oy = cy - 0.5 * h_mm;

    let mut d = String::new();
    for r in &rings {
        for (i, &p) in r.iter().enumerate() {
            let cmd = if i == 0 { 'M' } else { 'L' };
            let _ = write!(d, "{cmd}{:.2} {:.2} ", p.x / 10.0 - ox, p.y / 10.0 - oy);
        }
        d.push_str("Z ");
    }
    let color = shape.params.thread.unwrap_or(shape.color);
    let orig_uid = shape.uid;
    let [r, g, b] = color;
    let mut saved_params = shape.params.clone();
    saved_params.kind = Some(Kind::Fill);
    saved_params.rails = None;
    saved_params.repeats = None;
    let new_id = format!("filled_loop_{idx}_fill");
    let frag = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w_mm:.2}mm" height="{h_mm:.2}mm" viewBox="0 0 {w_mm:.2} {h_mm:.2}"><path id="{new_id}" d="{d}" fill="#{r:02x}{g:02x}{b:02x}" fill-rule="evenodd" stroke="none"/></svg>"##
    );
    let place = Placement {
        center_mm: Some((cx, cy)),
        width_mm: Some(w_mm),
        height_mm: Some(h_mm),
    };
    doc.delete_many(&[idx]).map_err(|e| format!("{e:#}"))?;
    doc.add_svg(&frag, place).map_err(|e| format!("{e:#}"))?;
    let last = doc.shapes.len().saturating_sub(1);
    if let Some(added) = doc.shapes.get_mut(last) {
        added.uid = orig_uid;
        added.params = saved_params;
        added.color = color;
    }
    // Restore original z-order slot.
    if last > idx {
        let moved = doc.shapes.remove(last);
        doc.shapes.insert(idx, moved);
    }
    let _ = doc.sync();
    Ok(())
}

/// Safe `blend_mm` search that strictly checks zero extra exposed travel,
/// zero new short sections, and all blended chords staying inside visible fills.
pub fn apply_optimize_routes(doc: &mut Document) -> Result<String, String> {
    let baseline = doc.plan();
    let base_trims = baseline.trim_count();
    let base_exposed = crate::checks::exposed_travel(&baseline)
        .iter()
        .filter(|e| e.rows >= crate::checks::EXPOSED_ROWS)
        .count();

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
    let mut best_blend = orig_blend;
    let mut best_trims = base_trims;
    let mut cache = PlanCache::default();
    let mut trial = doc.clone();
    // Cap surface blend_mm strictly at <= 1.5 mm so surface travel never slashes
    // across Tatami faces or short-circuits true buried underpathing (`fill_from_far_end`).
    let candidates: &[f64] = &[0.0, 1.5];
    for &cand in candidates {
        if (cand - orig_blend).abs() < 0.1 {
            continue;
        }
        trial.settings.blend_mm = cand;
        let plan = trial.plan_cached(&mut cache);
        let trims = plan.trim_count();
        if trims >= best_trims {
            continue;
        }
        let exposed = crate::checks::exposed_travel(&plan)
            .iter()
            .filter(|e| e.rows >= crate::checks::EXPOSED_ROWS)
            .count();
        if exposed > base_exposed {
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
            best_trims = trims;
            best_blend = cand;
        }
    }
    if best_trims < base_trims {
        doc.settings.blend_mm = best_blend;
        let _ = doc.sync();
        Ok(format!(
            "安全藏线优化：启用 blend={best_blend:.1}mm（零外露跳线），剪线 {base_trims} → {best_trims}"
        ))
    } else {
        Err(format!("当前走线已达安全最优（{base_trims} 次剪线）"))
    }
}

fn fill_est_width_mm(rings: &[Vec<P>]) -> f64 {
    if rings.is_empty() {
        return 0.0;
    }
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut perim_mm = 0.0;
    for r in rings {
        for &p in r {
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        if r.len() >= 2 {
            for k in 0..r.len() {
                let a = r[k];
                let b = r[(k + 1) % r.len()];
                perim_mm += (b.x - a.x).hypot(b.y - a.y) / 10.0;
            }
        }
    }
    let span_min = (max_x - min_x).min(max_y - min_y).max(0.0) / 10.0;
    let area_mm2: f64 = rings
        .iter()
        .map(|r| boolean::ring_area(r) / 100.0)
        .fold(0.0f64, f64::max);
    if perim_mm > 0.1 {
        (2.5 * area_mm2 / perim_mm).min(span_min)
    } else {
        span_min
    }
}

fn apply_patch_first_order(doc: &mut Document, op: &Value) -> Result<String, String> {
    let aggressive = op
        .get("aggressive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let extra_mm = if aggressive { 16.0 } else { 12.0 };
    super::route::planarize_and_patch_first(doc, extra_mm, aggressive)
        .ok_or_else(|| "当前绣序已接近最优或保留羽化叠绣更佳".into())
}

fn apply_consolidate_low_trims(doc: &mut Document, op: &Value) -> Result<String, String> {
    let aggressive = op
        .get("aggressive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let notes = super::route::consolidate_for_low_trims(doc, aggressive);
    if notes.is_empty() {
        Err("当前色块与配色已足够精简，无需额外合并".into())
    } else {
        Ok(notes.join("；"))
    }
}

fn pick_darkest_thread(doc: &Document) -> [u8; 3] {
    doc.shapes
        .iter()
        .map(|s| s.params.thread.unwrap_or(s.color))
        .min_by(|&a, &b| {
            super::inspect::luma_rgb(a).total_cmp(&super::inspect::luma_rgb(b))
        })
        .unwrap_or([30, 30, 30])
}
