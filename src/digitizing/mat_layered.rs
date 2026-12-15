//! Route A: First-principles Distance-Transform (MAT) + Structure Tensor (ETF)
//! general-purpose image-to-embroidery digitizer.
//!
//! Works uniformly across any image type (fine-vein botanicals, variegated leaves,
//! florals, cartoons, emblems) with zero image-type heuristics:
//!   1. Exact 2D Euclidean Distance Transform + disk opening decomposes every
//!      color mask locally into:
//!        - Wide regions (> 3.8 mm): Feathered Tatami Fill guided by the image's
//!          Structure Tensor / Edge Tangent Flow (ETF).
//!        - Narrow ribbons (0.95–3.8 mm): Smooth centerline Satin columns.
//!        - Fine linework (< 0.95 mm): Unified multi-subpath Triple-Run (Bean
//!          stitch) so the stroke router sews connected networks in near-0 trims.
//!   2. Anti-aliased 1-px JPEG transition halos around brighter strokes are
//!      automatically absorbed back into their parent stroke.
//!   3. Fills clip strictly inside `advice.borders` so a single unbroken 1.20 mm
//!      satin border frames the design with zero protruding stitches.

use super::contours;
use super::field::{self, OrientationField};
use super::guides::Guides;
use super::stitching;
use super::DigitizedImage;
use crate::geom::P;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

/// Hot-reloaded parameters for `mat_layered_svg`, read on every run from
/// `~/Library/Application Support/ZigZag/mat_layered.json` (or `ZIGZAG_MAT_LAYERED_CONFIG`)
/// so embroidery parameters can be tuned without recompiling.
#[derive(Clone, Debug)]
pub struct MatLayeredConfig {
    pub base_spacing: f64,
    pub base_len: f64,
    pub base_pull: f64,
    pub base_underlay: bool,
    pub upper_spacing: f64,
    pub upper_light_spacing: f64,
    pub upper_len: f64,
    pub upper_pull: f64,
    pub upper_underlay: bool,
    pub upper_feather: f64,
    pub satin_spacing: f64,
    pub border_width_mm: f64,
    pub border_spacing: f64,
}

impl Default for MatLayeredConfig {
    fn default() -> Self {
        Self {
            base_spacing: 0.38,
            base_len: 4.0,
            base_pull: 0.20,
            base_underlay: true,
            upper_spacing: 0.44,
            upper_light_spacing: 0.45,
            upper_len: 4.2,
            upper_pull: 0.22,
            upper_underlay: false,
            upper_feather: 1.1,
            satin_spacing: 0.44,
            border_width_mm: 1.45,
            border_spacing: 0.40,
        }
    }
}

/// Default location of the hot-reloaded `mat_layered.json` config file.
pub fn mat_layered_config_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ZIGZAG_MAT_LAYERED_CONFIG") {
        let pb = PathBuf::from(p);
        if !pb.as_os_str().is_empty() {
            return Some(pb);
        }
    }
    if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("ZigZag")
                .join("mat_layered.json"),
        )
    } else if cfg!(windows) {
        let appdata = std::env::var_os("APPDATA")?;
        Some(PathBuf::from(appdata).join("ZigZag").join("mat_layered.json"))
    } else {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("ZigZag").join("mat_layered.json"))
    }
}

impl MatLayeredConfig {
    fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "_comment": "自然叠绣热加载参数（改完保存即可生效，无需重新编译）。单位均为 mm。",
            "base_spacing": self.base_spacing,
            "base_len": self.base_len,
            "base_pull": self.base_pull,
            "base_underlay": self.base_underlay,
            "upper_spacing": self.upper_spacing,
            "upper_light_spacing": self.upper_light_spacing,
            "upper_len": self.upper_len,
            "upper_pull": self.upper_pull,
            "upper_underlay": self.upper_underlay,
            "upper_feather": self.upper_feather,
            "satin_spacing": self.satin_spacing,
            "border_width_mm": self.border_width_mm,
            "border_spacing": self.border_spacing,
        })
    }

    fn from_json_value(v: &serde_json::Value) -> Self {
        let d = Self::default();
        let num = |k: &str, fallback: f64, lo: f64, hi: f64| -> f64 {
            v.get(k)
                .and_then(|x| x.as_f64())
                .filter(|x| x.is_finite())
                .map(|x| x.clamp(lo, hi))
                .unwrap_or(fallback)
        };
        let flag = |k: &str, fallback: bool| -> bool {
            v.get(k).and_then(|x| x.as_bool()).unwrap_or(fallback)
        };
        Self {
            base_spacing: num("base_spacing", d.base_spacing, 0.20, 1.50),
            base_len: num("base_len", d.base_len, 1.5, 10.0),
            base_pull: num("base_pull", d.base_pull, 0.0, 0.8),
            base_underlay: flag("base_underlay", d.base_underlay),
            upper_spacing: num("upper_spacing", d.upper_spacing, 0.20, 1.50),
            upper_light_spacing: num("upper_light_spacing", d.upper_light_spacing, 0.20, 1.50),
            upper_len: num("upper_len", d.upper_len, 1.5, 10.0),
            upper_pull: num("upper_pull", d.upper_pull, 0.0, 0.8),
            upper_underlay: flag("upper_underlay", d.upper_underlay),
            upper_feather: num("upper_feather", d.upper_feather, 0.0, 5.0),
            satin_spacing: num("satin_spacing", d.satin_spacing, 0.25, 1.20),
            border_width_mm: num("border_width_mm", d.border_width_mm, 0.5, 4.0),
            border_spacing: num("border_spacing", d.border_spacing, 0.25, 1.20),
        }
    }

    /// Ensure the config file exists on disk (writing defaults on first run) and
    /// return its path so the UI can open it in the user's editor.
    pub fn ensure_file() -> Option<PathBuf> {
        let path = mat_layered_config_path()?;
        if !path.is_file() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(bytes) = serde_json::to_vec_pretty(&Self::default().to_json_value()) {
                let _ = std::fs::write(&path, bytes);
            }
        }
        Some(path)
    }

    /// Load the latest config from disk (auto-creating with defaults if missing).
    pub fn load_live() -> Self {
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

fn luma(c: [u8; 3]) -> f64 {
    0.299 * c[0] as f64 + 0.587 * c[1] as f64 + 0.114 * c[2] as f64
}

fn mask_to_rings(mask: &[bool], w: usize, h: usize) -> Vec<Vec<P>> {
    let mut edges = Vec::new();
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            if !mask[row + x] {
                continue;
            }
            if y == 0 || !mask[row - w + x] {
                edges.push(((x, y), (x + 1, y)));
            }
            if x + 1 == w || !mask[row + x + 1] {
                edges.push(((x + 1, y), (x + 1, y + 1)));
            }
            if y + 1 == h || !mask[row + w + x] {
                edges.push(((x + 1, y + 1), (x, y + 1)));
            }
            if x == 0 || !mask[row + x - 1] {
                edges.push(((x, y + 1), (x, y)));
            }
        }
    }
    contours::rings(edges)
}

fn angle_diff_deg(a: f64, b: f64) -> f64 {
    let mut d = (a - b).abs().rem_euclid(180.0);
    if d > 90.0 {
        d = 180.0 - d;
    }
    d
}

/// First-principles MAT + ETF layered SVG generator (Route A).
pub(super) fn mat_layered_svg(
    img: &DigitizedImage,
    width_mm: f64,
    mapped: &[[u8; 3]],
    rgba: &[u8],
    texture_rgba: Option<&[u8]>,
    guides: &Guides,
) -> (String, usize, bool) {
    let w = img.width;
    let h = img.height;
    let px_per_mm = w as f64 / width_mm;
    let cfg = MatLayeredConfig::load_live();
    let base_u = if cfg.base_underlay { 1 } else { 0 };
    let upper_u = if cfg.upper_underlay { 1 } else { 0 };

    let advice = stitching::advise(img, rgba, None, guides.axis(), mapped, width_mm / w as f64, true);

    // 1. Build foreground mask and continuous Structure Tensor orientation field (ETF).
    let fg: Vec<bool> = img.owners.iter().map(Option::is_some).collect();
    let etf = OrientationField::from_rgba_with_texture(rgba, texture_rgba, &fg, w, h, px_per_mm);
    let textured = etf.has_strong_texture();

    // 2. Pick base color (darkest substantial color >= 12% of foreground).
    let total_px: usize = img.regions.iter().map(|r| r.pixel_count).sum();
    let mut color_pixels = BTreeMap::<[u8; 3], usize>::new();
    for (i, region) in img.regions.iter().enumerate() {
        let c = mapped.get(i).copied().unwrap_or(region.source_color);
        *color_pixels.entry(c).or_default() += region.pixel_count;
    }
    let base_color = color_pixels
        .iter()
        .filter(|&(_, &px)| px * 100 >= total_px * 12)
        .min_by(|a, b| luma(*a.0).total_cmp(&luma(*b.0)))
        .or_else(|| color_pixels.iter().max_by_key(|&(_, &px)| px))
        .map(|(&c, _)| c)
        .unwrap_or([30, 80, 30]);

    // 3. Clean fill silhouette: inset `advice.borders` by -0.25 mm so every interior
    // fill stitch (including pull compensation) stays strictly tucked underneath the
    // 1.20 mm satin rim (inner rail at -0.60 mm, outer rail at +0.60 mm) with ZERO
    // protrusion outside the border and ZERO gap inside it.
    let border_rings: Vec<Vec<P>> = advice.borders.iter().map(|b| b.points.clone()).collect();
    let silhouette: Vec<Vec<P>> = if !border_rings.is_empty() {
        let inset =
            crate::boolean::offset(&border_rings, crate::geom::FillRule::EvenOdd, -0.25 * px_per_mm);
        if inset.is_empty() {
            border_rings.clone()
        } else {
            inset
        }
    } else {
        mask_to_rings(&fg, w, h)
    };

    // 4. Optional curved axis split: ONLY split the base/wide layers along a
    // detected symmetry axis if the left and right halves actually have diverging
    // ETF orientations (e.g. symmetric two-lobe leaves), never blindly.
    let curved_axis: Option<Vec<P>> = advice
        .axis
        .as_ref()
        .map(|a| a.points.as_slice())
        .or_else(|| guides.axis())
        .filter(|a| a.len() >= 2)
        .map(|a| {
            let mut pts: Vec<P> = a.iter().map(|&[x, y]| P::new(x, y)).collect();
            if pts.last().unwrap().y < pts[0].y {
                pts.reverse();
            }
            pts
        });

    let make_half_masks = |overlap_mm: f64| -> Option<[(Vec<P>, bool); 2]> {
        let pts = curved_axis.as_ref()?;
        let n = pts.len();
        let d = pts[n - 1] - pts[0];
        let len = d.x.hypot(d.y).max(1e-6);
        let axis_dir = P::new(d.x / len, d.y / len);
        let shift = P::new(-axis_dir.y, axis_dir.x);
        let pad = (w.max(h) as f64) * 2.0;
        let overlap_px = overlap_mm * px_per_mm;
        let offset_curve = |sign: f64| -> Vec<P> {
            let mut out = Vec::with_capacity(n + 2);
            out.push(pts[0] - axis_dir * pad + shift * (sign * overlap_px));
            for i in 0..n {
                let prev = pts[i.saturating_sub(1)];
                let next = pts[(i + 1).min(n - 1)];
                let t = (next - prev).norm();
                let n_left = P::new(-t.y, t.x);
                out.push(pts[i] + n_left * (sign * overlap_px));
            }
            out.push(pts[n - 1] + axis_dir * pad + shift * (sign * overlap_px));
            out
        };
        let mut left_mask = offset_curve(-1.0);
        left_mask.push(pts[n - 1] + axis_dir * pad + shift * pad);
        left_mask.push(pts[0] - axis_dir * pad + shift * pad);

        let mut right_mask = offset_curve(1.0);
        right_mask.reverse();
        right_mask.push(pts[0] - axis_dir * pad - shift * pad);
        right_mask.push(pts[n - 1] + axis_dir * pad - shift * pad);

        Some([(left_mask, true), (right_mask, false)])
    };

    let global_etf_angle = etf.angle_for_mask(&fg, 45.0);
    // Verify that the proposed axis is a genuine bilateral symmetry axis of the
    // foreground silhouette (mirror-reflection IoU >= 0.72) before splitting the
    // base and upper patches into left/right halves. Without this check, a
    // diagonal or asymmetric subject (e.g. a tilted begonia leaf) gets sliced
    // straight down a bogus vertical seam.
    let axis_is_symmetric = curved_axis.as_ref().is_some_and(|pts| {
        if pts.len() < 2 {
            return false;
        }
        let p0 = pts[0];
        let p1 = pts[pts.len() - 1];
        let d = (p1 - p0).norm();
        if d.len() < 0.5 {
            return false;
        }
        let stride = ((w.max(h)) / 96).max(1);
        let mut fg_samples = 0usize;
        let mut mirrored_hits = 0usize;
        for y in (0..h).step_by(stride) {
            for x in (0..w).step_by(stride) {
                if !fg[y * w + x] {
                    continue;
                }
                fg_samples += 1;
                let v = P::new(x as f64 - p0.x, y as f64 - p0.y);
                let proj = v.x * d.x + v.y * d.y;
                let foot = P::new(p0.x + d.x * proj, p0.y + d.y * proj);
                let mx = (2.0 * foot.x - x as f64).round() as isize;
                let my = (2.0 * foot.y - y as f64).round() as isize;
                if mx >= 0
                    && my >= 0
                    && (mx as usize) < w
                    && (my as usize) < h
                    && fg[my as usize * w + mx as usize]
                {
                    mirrored_hits += 1;
                }
            }
        }
        fg_samples > 0 && (mirrored_hits as f64 / fg_samples as f64) >= 0.72
    });

    // Measure ETF angles on the left and right halves of the silhouette to decide
    // organically whether a two-half split is warranted.
    let mut split_halves = false;
    let mut left_base_angle = global_etf_angle;
    let mut right_base_angle = global_etf_angle;
    if axis_is_symmetric
        && let Some(masks) = make_half_masks(0.0)
    {
        let clip_half = |mask: &[P]| {
            crate::boolean::pathfinder(
                &[
                    (silhouette.clone(), crate::geom::FillRule::EvenOdd),
                    (vec![mask.to_vec()], crate::geom::FillRule::EvenOdd),
                ],
                crate::boolean::PathOp::Intersect,
            )
        };
        let l_rings = clip_half(&masks[0].0);
        let r_rings = clip_half(&masks[1].0);
        if !l_rings.is_empty() && !r_rings.is_empty() {
            let la = etf.angle_for_polygon(&l_rings, global_etf_angle);
            let ra = etf.angle_for_polygon(&r_rings, global_etf_angle);
            if angle_diff_deg(la, ra) >= 18.0 {
                split_halves = true;
                left_base_angle = la;
                right_base_angle = ra;
            }
        }
    }

    let mut out = String::new();
    let base_masks = if split_halves {
        make_half_masks(0.30)
    } else {
        None
    };
    let upper_masks = if split_halves {
        make_half_masks(0.0)
    } else {
        None
    };

    // Emit solid continuous base layer.
    let [br, bg, bb] = base_color;
    if let Some(masks) = &base_masks {
        for ((mask, _), (name, angle)) in masks
            .iter()
            .zip([("base_left", left_base_angle), ("base_right", right_base_angle)])
        {
            let mut clipped = crate::boolean::pathfinder(
                &[
                    (silhouette.clone(), crate::geom::FillRule::EvenOdd),
                    (vec![mask.clone()], crate::geom::FillRule::EvenOdd),
                ],
                crate::boolean::PathOp::Intersect,
            );
            let min_area = 0.8 * px_per_mm * px_per_mm;
            clipped.retain(|r| crate::boolean::ring_area(r) >= min_area);
            let tol = (0.14 * px_per_mm).min(0.75);
            let simplified = crate::boolean::simplify_rings(&clipped, tol);
            if !simplified.is_empty() {
                clipped = simplified;
            }
            if clipped.is_empty() {
                continue;
            }
            let mut d = String::new();
            for ring in &clipped {
                contours::write_ring(&mut d, ring);
            }
            writeln!(
                out,
                "<path id=\"{name}_fill_a={angle:.0}_s={:.2}_l={:.1}_pc={:.2}_u={base_u}_t={br:02x}{bg:02x}{bb:02x}\" fill=\"#{br:02x}{bg:02x}{bb:02x}\" fill-rule=\"evenodd\" d=\"{d}\"/>",
                cfg.base_spacing, cfg.base_len, cfg.base_pull
            )
            .unwrap();
        }
    } else {
        let mut d = String::new();
        for ring in &silhouette {
            contours::write_ring(&mut d, ring);
        }
        writeln!(
            out,
            "<path id=\"base_fill_a={global_etf_angle:.0}_s={:.2}_l={:.1}_pc={:.2}_u={base_u}_t={br:02x}{bg:02x}{bb:02x}\" fill=\"#{br:02x}{bg:02x}{bb:02x}\" fill-rule=\"evenodd\" d=\"{d}\"/>",
            cfg.base_spacing, cfg.base_len, cfg.base_pull
        )
        .unwrap();
    }

    // 5. Build exact raw pixel masks per upper color (dark -> light).
    let mut color_masks: BTreeMap<[u8; 3], Vec<bool>> = BTreeMap::new();
    let mut color_counts: BTreeMap<[u8; 3], usize> = BTreeMap::new();
    for idx in 0..w * h {
        let Some(id) = img.owners[idx] else {
            continue;
        };
        let c = mapped
            .get(id.0)
            .copied()
            .unwrap_or(img.regions[id.0].source_color);
        if c == base_color {
            continue;
        }
        let m = color_masks.entry(c).or_insert_with(|| vec![false; w * h]);
        m[idx] = true;
        *color_counts.entry(c).or_default() += 1;
    }

    let min_color_px = (1.5 * px_per_mm * px_per_mm).round() as usize;
    let mut upper_colors: Vec<[u8; 3]> = color_counts
        .iter()
        .filter(|&(_, &cnt)| cnt >= min_color_px)
        .map(|(&c, _)| c)
        .collect();
    upper_colors.sort_by(|&a, &b| (luma(a).round() as i64, a).cmp(&(luma(b).round() as i64, b)));

    // Precompute exact EDT per upper color and measure each color's true width
    // using the 95th-percentile local diameter (`p95_w_mm`), NOT all-pixel median
    // (which is biased toward boundary pixels). Use this to reunite 1-px JPEG
    // anti-aliased transition fringes with their parent bright thin stroke.
    let mut p95_w_mm: BTreeMap<[u8; 3], f64> = BTreeMap::new();
    for &c in &upper_colors {
        let dt = field::edt_sq(&color_masks[&c], w, h);
        let mut vals: Vec<f32> = dt.iter().copied().filter(|&v| v > 0.0).collect();
        vals.sort_by(|a, b| a.total_cmp(b));
        let p95_sq = vals
            .get((vals.len() * 95) / 100)
            .copied()
            .unwrap_or(0.0);
        p95_w_mm.insert(c, 2.0 * (p95_sq as f64).sqrt() / px_per_mm);
    }

    let mut absorbed: BTreeSet<[u8; 3]> = BTreeSet::new();
    for wi in (0..upper_colors.len()).rev() {
        let bright = upper_colors[wi];
        if p95_w_mm[&bright] > 1.65 || luma(bright) - luma(base_color) < 40.0 {
            continue;
        }
        let bmask = &color_masks[&bright];
        let mut not_b = vec![true; w * h];
        for i in 0..w * h {
            if bmask[i] {
                not_b[i] = false;
            }
        }
        let dist_b_sq = field::edt_sq(&not_b, w, h);
        let near_thresh_sq = ((1.0 * px_per_mm).max(2.5)).powi(2) as f32;
        for &cand in &upper_colors[..wi] {
            if absorbed.contains(&cand)
                || p95_w_mm[&cand] > 1.5
                || luma(bright) - luma(cand) > 65.0
            {
                continue;
            }
            let cmask = &color_masks[&cand];
            let mut total = 0usize;
            let mut near_bright = 0usize;
            for i in 0..w * h {
                if cmask[i] {
                    total += 1;
                    if dist_b_sq[i] <= near_thresh_sq {
                        near_bright += 1;
                    }
                }
            }
            if total > 0 && near_bright * 100 >= total * 50 {
                let cmask_clone = cmask.clone();
                if let Some(bm) = color_masks.get_mut(&bright) {
                    for i in 0..w * h {
                        if cmask_clone[i] {
                            bm[i] = true;
                        }
                    }
                }
                absorbed.insert(cand);
            }
        }
    }

    // 6. Exact EDT Width Classification for every surviving upper color:
    //    Compute the 95th-percentile local stroke diameter `w95_mm` directly from
    //    the color's Euclidean Distance Transform:
    //    - Broad organic patch layer (`w95_mm >= 2.6 mm`): preserve the exact
    //      organic contour (no circular disk-opening artifacts, no stray hairline
    //      twigs), using 2-rail Satin for sleek uniform ribbons and ETF-guided
    //      Feathered Tatami for wider areas.
    //    - Fine linework / vein layer (`w95_mm < 2.6 mm`): trace continuous
    //      ETF-guided streamlines inside the closed vein mask, chained smoothly
    //      into unified Double-Run (`run_r=2_l=2.2`) so curved veins stay 100%
    //      unbroken with natural width variation and minimal trims.
    let mut emitted_colors: Vec<[u8; 3]> = vec![base_color];
    let mut layer_seq = 0usize;
    let mut stroke_seq = 0usize;
    // Physical stitchable area floor for 40wt embroidery thread (~1.0 mm² ≈ 2–3 stitches).
    let min_wide_area = 1.0 * px_per_mm * px_per_mm;
    let min_hole_area = 1.2 * px_per_mm * px_per_mm;
    let simp_tol = (if textured { 0.45 } else { 0.38 } * px_per_mm).min(if textured {
        2.2
    } else {
        1.8
    });
    let upper_len = if textured {
        cfg.upper_len.max(4.8)
    } else {
        cfg.upper_len
    };
    // Needle-painting long-short feathering: textured real embroidery / organic blends
    // interlock smoothly across color boundaries instead of looking like cut-out stickers.
    let upper_feather = if textured {
        (cfg.upper_feather * 1.6).clamp(1.6, 2.2)
    } else {
        cfg.upper_feather
    };

    for c in upper_colors {
        if absorbed.contains(&c) {
            continue;
        }
        let Some(mask) = color_masks.remove(&c) else {
            continue;
        };
        let dt_sq = field::edt_sq(&mask, w, h);
        // Recompute 95th-percentile local diameter in mm (after any halo absorption).
        let mut radii_sq: Vec<f32> = dt_sq.iter().copied().filter(|&v| v > 0.0).collect();
        if radii_sq.is_empty() {
            continue;
        }
        radii_sq.sort_by(|a, b| a.total_cmp(b));
        let p50_sq = radii_sq[radii_sq.len() / 2];
        let p95_sq = radii_sq[(radii_sq.len() * 95) / 100];
        let w50_mm = 2.0 * (p50_sq as f64).sqrt() / px_per_mm;
        let w95_mm = 2.0 * (p95_sq as f64).sqrt() / px_per_mm;
        // Only treat an entire color layer as a fine single-run linework/vein
        // network when it is genuinely thin (median <= 1.05 mm and p95 <= 1.65 mm).
        // Wider variegated blotches (1.8-2.8 mm) must stay in the organic Feathered
        // Tatami / 2-rail Satin path instead of turning into squiggly 0.5 mm runs.
        let is_linework_layer = w50_mm <= 1.05 && w95_mm <= 1.65;

        let [r, g, b] = c;
        let mut any_emitted = false;

        // 6a. Broad organic patch layer (>= 2.6 mm wide): preserve exact organic contour.
        // Sleek uniform ribbons (<= 3.8 mm, aspect >= 2.8, smooth angle) ->
        // explicit 2-rail Satin; wider/irregular patches -> ETF Feathered Tatami.
        if !is_linework_layer {
            let raw_wide = mask_to_rings(&mask, w, h);
            // Gently fuse near-touching wide blobs (<= 0.65 mm), clip to border
            // centerline, then apply a light post-clip opening to remove < 0.5 mm slivers.
            let fused =
                crate::boolean::offset(&raw_wide, crate::geom::FillRule::EvenOdd, 0.32 * px_per_mm);
            let clipped_wide = if fused.is_empty() {
                raw_wide.clone()
            } else {
                let c_rings = crate::boolean::pathfinder(
                    &[
                        (fused, crate::geom::FillRule::NonZero),
                        (silhouette.clone(), crate::geom::FillRule::EvenOdd),
                    ],
                    crate::boolean::PathOp::Intersect,
                );
                if c_rings.is_empty() { raw_wide.clone() } else { c_rings }
            };
            let wide_rings = {
                let open_px = 0.25 * px_per_mm;
                let eroded =
                    crate::boolean::offset(&clipped_wide, crate::geom::FillRule::EvenOdd, -open_px);
                let reopened = if eroded.is_empty() {
                    Vec::new()
                } else {
                    crate::boolean::offset(&eroded, crate::geom::FillRule::NonZero, open_px)
                };
                if reopened.is_empty() {
                    clipped_wide
                } else {
                    let reclipped = crate::boolean::pathfinder(
                        &[
                            (reopened, crate::geom::FillRule::NonZero),
                            (silhouette.clone(), crate::geom::FillRule::EvenOdd),
                        ],
                        crate::boolean::PathOp::Intersect,
                    );
                    if reclipped.is_empty() { clipped_wide } else { reclipped }
                }
            };
            let side_slices: Vec<(Vec<Vec<P>>, f64)> = if let Some(masks) = &upper_masks {
                masks
                    .iter()
                    .zip([left_base_angle, right_base_angle])
                    .filter_map(|((half_mask, _), fallback)| {
                        let half = crate::boolean::pathfinder(
                            &[
                                (wide_rings.clone(), crate::geom::FillRule::EvenOdd),
                                (vec![half_mask.clone()], crate::geom::FillRule::EvenOdd),
                            ],
                            crate::boolean::PathOp::Intersect,
                        );
                        (!half.is_empty()).then_some((half, fallback))
                    })
                    .collect()
            } else {
                vec![(wide_rings, global_etf_angle)]
            };

            let spacing = if luma(c) >= 175.0 {
                cfg.upper_light_spacing
            } else {
                cfg.upper_spacing
            };
            for (slice, fallback_ang) in side_slices {
                for mut part in crate::boolean::parts(&slice, crate::geom::FillRule::EvenOdd) {
                    let area: f64 = part
                        .iter()
                        .enumerate()
                        .map(|(k, ring)| {
                            let a = crate::boolean::ring_area(ring);
                            if k == 0 { a } else { -a }
                        })
                        .sum();
                    if area < min_wide_area {
                        continue;
                    }
                    if part.len() > 1 {
                        let outer = part.remove(0);
                        part.retain(|hole| crate::boolean::ring_area(hole) >= min_hole_area);
                        part.insert(0, outer);
                    }
                    let simplified = crate::boolean::simplify_rings(&part, simp_tol);
                    if !simplified.is_empty() {
                        part = simplified;
                    }
                    let poly_tex = etf.polygon_texture_angle(&part);
                    // Check if this organic part qualifies as a sleek, smooth 2-rail Satin ribbon.
                    let satin_rails = if part.len() == 1 {
                        let to_units = 10.0 / px_per_mm;
                        let to_px = px_per_mm / 10.0;
                        let scaled: Vec<Vec<P>> = part
                            .iter()
                            .map(|ring| {
                                ring.iter()
                                    .map(|&pt| P::new(pt.x * to_units, pt.y * to_units))
                                    .collect()
                            })
                            .collect();
                        crate::stitch::satin::auto_rails(&scaled)
                            .ok()
                            .and_then(|rails| {
                                if rails.closed || rails.a.len() < 2 || rails.b.len() < 2 {
                                    return None;
                                }
                                let ps = crate::stitch::satin::pairs(&rails, 5.0);
                                if ps.len() < 5 {
                                    return None;
                                }
                                let mut sum_w = 0.0;
                                let mut max_w: f64 = 0.0;
                                let mut narrow_cnt = 0usize;
                                let mut max_ang_step: f64 = 0.0;
                                let mut prev_ang: Option<f64> = None;
                                let mut satin_c2 = 0.0f64;
                                let mut satin_s2 = 0.0f64;
                                for &(a, b) in &ps {
                                    let w_mm = a.dist(b) / 10.0;
                                    sum_w += w_mm;
                                    max_w = max_w.max(w_mm);
                                    if w_mm < 1.05 {
                                        narrow_cnt += 1;
                                    }
                                    if w_mm >= 0.8 {
                                        let ang_rad = (b.y - a.y).atan2(b.x - a.x);
                                        let ang = ang_rad.to_degrees().rem_euclid(180.0);
                                        let (s2, c2) = (2.0 * ang_rad).sin_cos();
                                        satin_c2 += c2 * w_mm;
                                        satin_s2 += s2 * w_mm;
                                        if let Some(pa) = prev_ang {
                                            max_ang_step =
                                                max_ang_step.max(angle_diff_deg(ang, pa));
                                        }
                                        prev_ang = Some(ang);
                                    }
                                }
                                // If strong raw texture exists on this stripe, reject cross-grain
                                // 2-rail Satin whose stitches would run perpendicular to the real
                                // thread flow (> 38 deg mismatch); fall back to texture-angled fill.
                                let satin_aligned_with_tex = if let Some((tex_ang, coh)) = poly_tex
                                    && coh >= 0.32
                                    && satin_c2.hypot(satin_s2) > 1e-6
                                {
                                    let mean_satin_ang = (0.5
                                        * satin_s2.atan2(satin_c2).to_degrees())
                                    .rem_euclid(180.0);
                                    angle_diff_deg(mean_satin_ang, tex_ang) <= 38.0
                                } else {
                                    true
                                };
                                let mean_w = sum_w / ps.len() as f64;
                                let narrow_frac = narrow_cnt as f64 / ps.len() as f64;
                                let rail_len_mm = 0.5
                                    * (crate::geom::polyline_length(&rails.a)
                                        + crate::geom::polyline_length(&rails.b))
                                    / 10.0;
                                let aspect = rail_len_mm / mean_w.max(0.1);
                                if satin_aligned_with_tex
                                    && mean_w >= 1.6
                                    && mean_w <= 3.8
                                    && max_w <= 4.2
                                    && max_w <= mean_w * 1.55
                                    // Require true ribbon elongation (>= 3.8x) so compact/oval
                                    // spots near leaf tips stay uniform Fill like sibling spots.
                                    && aspect >= 3.8
                                    && narrow_frac <= 0.10
                                    && max_ang_step <= 20.0
                                {
                                    let ra = rails
                                        .a
                                        .iter()
                                        .map(|&q| P::new(q.x * to_px, q.y * to_px))
                                        .collect::<Vec<_>>();
                                    let rb = rails
                                        .b
                                        .iter()
                                        .map(|&q| P::new(q.x * to_px, q.y * to_px))
                                        .collect::<Vec<_>>();
                                    Some((ra, rb))
                                } else {
                                    None
                                }
                            })
                    } else {
                        None
                    };
                    if let Some((ra, rb)) = satin_rails {
                        let mut d = String::new();
                        for (i, pt) in ra.iter().enumerate() {
                            let cmd = if i == 0 { 'M' } else { 'L' };
                            write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
                        }
                        for (i, pt) in rb.iter().enumerate() {
                            let cmd = if i == 0 { 'M' } else { 'L' };
                            write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
                        }
                        writeln!(
                            out,
                            "<path id=\"layer_{layer_seq}_satin_s={:.2}_pc=0.15_ul=none_rails=1+2_t={r:02x}{g:02x}{b:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"0.5\"/>",
                            cfg.satin_spacing
                        )
                        .unwrap();
                    } else {
                        // When strong local texture coherence is present from the raw source,
                        // let each upper region/lobe adopt its true local texture angle so
                        // lobes radiate naturally along the real flow. Otherwise keep upper
                        // stitch angles tightly harmonized with the half-leaf base flow
                        // (<= 8 deg deviation) so layered colors comb cleanly in one unified
                        // direction instead of clashing across adjacent blobs.
                        let angle = if let Some((tex_ang, coh)) = poly_tex
                            && coh >= 0.30
                        {
                            ((tex_ang / 5.0).round() * 5.0).rem_euclid(180.0)
                        } else {
                            let etf_ang = etf.angle_for_polygon(&part, fallback_ang);
                            if angle_diff_deg(etf_ang, fallback_ang) <= 8.0 {
                                etf_ang
                            } else {
                                fallback_ang
                            }
                        };
                        let mut d = String::new();
                        for ring in &part {
                            contours::write_ring(&mut d, ring);
                        }
                        writeln!(
                            out,
                            "<path id=\"layer_{layer_seq}_fill_a={angle:.0}_s={spacing:.2}_l={:.1}_pc={:.2}_u={upper_u}_feather={:.1}_t={r:02x}{g:02x}{b:02x}\" fill=\"#{r:02x}{g:02x}{b:02x}\" fill-rule=\"evenodd\" d=\"{d}\"/>",
                            upper_len, cfg.upper_pull, upper_feather
                        )
                        .unwrap();
                    }
                    layer_seq += 1;
                    any_emitted = true;
                }
            }
        } else {
            // 6b. Fine linework / vein network (< 2.8 mm wide):
            //     Trace silky-smooth curves directly along the sharp two-scale ETF
            //     seeded from EDT medial-ridge maxima inside `mask`. Unlike 8-connected
            //     pixel thinning (which breaks at diagonal staircase junctions), RK2
            //     integration along the sharp fine-scale ETF hugs curved veins and
            //     hairpin ear arches smoothly with zero breaks or cross-green jumps!
            let in_vein = |p: P| -> bool {
                let xi = p.x.floor() as isize;
                let yi = p.y.floor() as isize;
                if xi < 0 || yi < 0 || (xi as usize) >= w || (yi as usize) >= h {
                    return false;
                }
                if !mask[yi as usize * w + xi as usize] {
                    return false;
                }
                if !silhouette.is_empty() {
                    crate::geom::point_inside(&silhouette, crate::geom::FillRule::EvenOdd, p)
                } else {
                    true
                }
            };
            // Exact 1-pixel ray visibility check: EVERY pixel along `a -> b` must lie
            // inside `mask` (never allow a false bridge across even a 1-px dark gap!).
            let ray_in_mask = |a: P, b: P| -> bool {
                let d = a.dist(b);
                let steps = (d.ceil() as usize).max(2);
                for s in 1..steps {
                    let q = a.lerp(b, s as f64 / steps as f64);
                    if !in_vein(q) {
                        return false;
                    }
                }
                true
            };

            // Lock `d_sep` to at least the vein layer's own width (`w95_mm`) so every
            // fine vein gets EXACTLY ONE centered track — never randomly 1 track on one
            // side and 2 parallel tracks on the other!
            let d_sep = w95_mm.clamp(0.95, 1.45) * px_per_mm;
            let d_test = d_sep * 0.62;
            let step = (0.28 * px_per_mm).max(0.8);
            let max_steps = ((w.max(h) as f64) * 1.5 / step).ceil() as usize;

            let cell = d_sep.max(1.0);
            let gw = ((w as f64 / cell).ceil() as usize).max(1);
            let gh = ((h as f64 / cell).ceil() as usize).max(1);
            let mut buckets: Vec<Vec<P>> = vec![Vec::new(); gw * gh];
            let cell_xy = |p: P| -> (usize, usize) {
                (
                    ((p.x / cell).floor() as isize).clamp(0, gw as isize - 1) as usize,
                    ((p.y / cell).floor() as isize).clamp(0, gh as isize - 1) as usize,
                )
            };
            let nearest_pt = |buckets: &[Vec<P>], p: P, md: f64| -> Option<P> {
                let (cx, cy) = cell_xy(p);
                let mut best: Option<(f64, P)> = None;
                let max_d2 = md * md;
                for y in cy.saturating_sub(1)..=(cy + 1).min(gh - 1) {
                    let row = y * gw;
                    for x in cx.saturating_sub(1)..=(cx + 1).min(gw - 1) {
                        for &q in &buckets[row + x] {
                            let d2 = (p.x - q.x).powi(2) + (p.y - q.y).powi(2);
                            if d2 < max_d2 && best.is_none_or(|b| d2 < b.0) {
                                best = Some((d2, q));
                            }
                        }
                    }
                }
                best.map(|(_, q)| q)
            };
            let too_close = |buckets: &[Vec<P>], p: P, md: f64| -> bool {
                nearest_pt(buckets, p, md).is_some()
            };

            // Seed from medial-ridge maxima first, and nudge each seed to the exact
            // local EDT ridge peak so every single vein track runs dead-center.
            let mut seeds: Vec<(f32, P)> = Vec::new();
            let stride = (0.30 * px_per_mm).round().max(1.0) as usize;
            for y in (1..h - 1).step_by(stride) {
                for x in (1..w - 1).step_by(stride) {
                    let idx = y * w + x;
                    if mask[idx] {
                        let (mut bx, mut by) = (x, y);
                        let mut bval = dt_sq[idx];
                        for _ in 0..3 {
                            let mut moved = false;
                            for dy in -1isize..=1 {
                                for dx in -1isize..=1 {
                                    let nx = (bx as isize + dx).clamp(0, (w - 1) as isize) as usize;
                                    let ny = (by as isize + dy).clamp(0, (h - 1) as isize) as usize;
                                    let v = dt_sq[ny * w + nx];
                                    if v > bval {
                                        bval = v;
                                        bx = nx;
                                        by = ny;
                                        moved = true;
                                    }
                                }
                            }
                            if !moved {
                                break;
                            }
                        }
                        seeds.push((bval, P::new(bx as f64 + 0.5, by as f64 + 0.5)));
                    }
                }
            }
            seeds.sort_by(|a, b| b.0.total_cmp(&a.0));

            let mut segs: Vec<Vec<P>> = Vec::new();
            let rdp_tol = (0.10 * px_per_mm).max(0.30);
            for (_, seed) in seeds {
                if too_close(&buckets, seed, d_sep * 0.80) {
                    continue;
                }
                let Some((tx0, ty0)) = etf.tangent_at(seed.x, seed.y) else {
                    continue;
                };
                let integrate = |dir_sign: f64| -> Vec<P> {
                    let mut pts: Vec<P> = Vec::new();
                    let mut cur = seed;
                    let mut vx = tx0 * dir_sign;
                    let mut vy = ty0 * dir_sign;
                    for k in 0..max_steps {
                        let mid = P::new(cur.x + 0.5 * step * vx, cur.y + 0.5 * step * vy);
                        let Some((mx, my)) = etf.tangent_at(mid.x, mid.y) else {
                            break;
                        };
                        let (nx, ny) = if mx * vx + my * vy < 0.0 {
                            (-mx, -my)
                        } else {
                            (mx, my)
                        };
                        let next = P::new(cur.x + step * nx, cur.y + step * ny);
                        if !in_vein(next) {
                            // Before stopping at a vein boundary, check if an existing vein
                            // junction is directly visible through solid mask pixels.
                            if let Some(hit) = nearest_pt(&buckets, cur, d_sep * 1.35)
                                && cur.dist(hit) <= d_sep * 1.35
                                && ray_in_mask(cur, hit)
                            {
                                pts.push(hit);
                            }
                            break;
                        }
                        if let Some(hit) = nearest_pt(&buckets, next, d_test) {
                            // T-junction snap ONLY when every pixel on the ray is inside `mask`!
                            if cur.dist(hit) <= d_test * 1.6 && ray_in_mask(cur, hit) {
                                pts.push(hit);
                            }
                            break;
                        }
                        if k > 6
                            && pts
                                .iter()
                                .take(pts.len().saturating_sub(5))
                                .any(|&q| q.dist(next) < d_test)
                        {
                            break;
                        }
                        pts.push(next);
                        cur = next;
                        vx = nx;
                        vy = ny;
                    }
                    pts
                };
                let mut back = integrate(-1.0);
                back.reverse();
                let fwd = integrate(1.0);
                let mut full = Vec::with_capacity(back.len() + 1 + fwd.len());
                full.extend(back);
                full.push(seed);
                full.extend(fwd);
                if crate::geom::polyline_length(&full) < 1.4 * px_per_mm {
                    continue;
                }
                for &pt in &full {
                    let (cx, cy) = cell_xy(pt);
                    buckets[cy * gw + cx].push(pt);
                }
                if let Some(ax) = &curved_axis {
                    let near_ax = full
                        .iter()
                        .filter(|&&pt| ax.iter().any(|&ap| pt.dist(ap) <= 1.05 * px_per_mm))
                        .count();
                    if near_ax * 5 >= full.len() * 4 {
                        continue;
                    }
                }
                let simp = field::simplify_open_rdp(&full, rdp_tol);
                if simp.len() >= 2 {
                    segs.push(simp);
                }
            }

            // Post-pass exact T-junction snapping: for every open endpoint of every vein,
            // if a vertex on another vein (or the central midrib) is within 1.5 mm AND
            // 100% visible through solid `mask` pixels (`ray_in_mask`), extend cleanly to it.
            let snap_reach = 1.5 * px_per_mm;
            let seg_count = segs.len();
            for i in 0..seg_count {
                for &at_end in &[false, true] {
                    if segs[i].len() < 2 {
                        continue;
                    }
                    let ep = if at_end {
                        *segs[i].last().unwrap()
                    } else {
                        segs[i][0]
                    };
                    let mut best: Option<(f64, P)> = None;
                    for (j, other) in segs.iter().enumerate() {
                        if i == j {
                            continue;
                        }
                        for &q in other {
                            let d = ep.dist(q);
                            if d > 0.15 * px_per_mm
                                && d <= snap_reach
                                && best.is_none_or(|b| d < b.0)
                                && ray_in_mask(ep, q)
                            {
                                best = Some((d, q));
                            }
                        }
                    }
                    if let Some(ax) = &curved_axis {
                        for &q in ax {
                            let d = ep.dist(q);
                            if d > 0.15 * px_per_mm
                                && d <= snap_reach
                                && best.is_none_or(|b| d < b.0)
                                && ray_in_mask(ep, q)
                            {
                                best = Some((d, q));
                            }
                        }
                    }
                    if let Some((_, q)) = best {
                        if at_end {
                            segs[i].push(q);
                        } else {
                            segs[i].insert(0, q);
                        }
                    }
                }
            }

            // Only chain endpoints whose ENTIRE 1-pixel ray stays strictly inside `mask`
            // (zero jagged or false bridges across dark green!).
            let max_gap = 1.8 * px_per_mm;
            let bridge_inside = |a: P, b: P| -> bool { a.dist(b) <= max_gap && ray_in_mask(a, b) };
            let mut chains: Vec<Vec<P>> = Vec::new();
            let mut used = vec![false; segs.len()];
            for si in 0..segs.len() {
                if used[si] {
                    continue;
                }
                used[si] = true;
                let mut chain = std::mem::take(&mut segs[si]);
                loop {
                    let tail = *chain.last().unwrap();
                    let mut best: Option<(f64, usize, bool)> = None;
                    for j in 0..segs.len() {
                        if used[j] || segs[j].is_empty() {
                            continue;
                        }
                        let d0 = tail.dist(segs[j][0]);
                        if d0 <= max_gap
                            && best.is_none_or(|b| d0 < b.0)
                            && bridge_inside(tail, segs[j][0])
                        {
                            best = Some((d0, j, false));
                        }
                        let d1 = tail.dist(*segs[j].last().unwrap());
                        if d1 <= max_gap
                            && best.is_none_or(|b| d1 < b.0)
                            && bridge_inside(tail, *segs[j].last().unwrap())
                        {
                            best = Some((d1, j, true));
                        }
                    }
                    let Some((_, j, rev)) = best else {
                        break;
                    };
                    used[j] = true;
                    let mut nxt = std::mem::take(&mut segs[j]);
                    if rev {
                        nxt.reverse();
                    }
                    chain.extend(nxt);
                }
                if crate::geom::polyline_length(&chain) >= 2.2 * px_per_mm {
                    chains.push(chain);
                }
            }

            if !chains.is_empty() {
                let mut d = String::new();
                for ch in &chains {
                    for (k, pt) in ch.iter().enumerate() {
                        let cmd = if k == 0 { 'M' } else { 'L' };
                        write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
                    }
                }
                let sw = (w95_mm * 0.65).clamp(0.42, 0.72) * px_per_mm;
                writeln!(
                    out,
                    "<path id=\"veins_{stroke_seq}_run_r=3_l=1.6_t={r:02x}{g:02x}{b:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"{sw:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
                )
                .unwrap();
                stroke_seq += 1;
                any_emitted = true;
            }
        }

        if any_emitted {
            emitted_colors.push(c);
        }
    }

    // 7. Continuous fine outer framing border — automatically color-segmented along
    //    the real interior rim colors when the artwork edge spans multiple thread
    //    colors (e.g. variegated Monstera deep-green lobes + lime-green tips), while
    //    staying a single 0-trim closed loop on monochrome-rim artwork!
    let fallback_edge_color = emitted_colors
        .iter()
        .copied()
        .filter(|&c| c != base_color && luma(c) < 130.0)
        .min_by(|&a, &b| luma(a).total_cmp(&luma(b)))
        .unwrap_or(base_color);
    let edge_width = cfg.border_width_mm * px_per_mm;
    let mut edge_seq = 0usize;
    let sample_rim_color = |px: f64, py: f64| -> Option<[u8; 3]> {
        let xi = px.round() as isize;
        let yi = py.round() as isize;
        if xi < 0 || yi < 0 || (xi as usize) >= w || (yi as usize) >= h {
            return None;
        }
        let owner = img.owners[yi as usize * w + xi as usize]?;
        let raw_c = img.regions[owner.0].source_color;
        // Snap sampled pixel color to the nearest actually emitted thread color.
        emitted_colors
            .iter()
            .copied()
            .min_by(|&a, &b| {
                crate::formats::perceptual_distance(raw_c, a)
                    .total_cmp(&crate::formats::perceptual_distance(raw_c, b))
            })
    };

    for border in &advice.borders {
        let pts = &border.points;
        let n = pts.len();
        if n < 3 {
            continue;
        }
        let mut raw_cols = vec![fallback_edge_color; n];
        for i in 0..n {
            let prev = pts[(i + n - 1) % n];
            let curr = pts[i];
            let next = pts[(i + 1) % n];
            let t = (next - prev).norm();
            let nrm = P::new(-t.y, t.x);
            let mut found = None;
            // Probe closest to the real outer rim first (0.45 mm) so a ~1 mm colored
            // rim (like a yellow-green leaf edge) is sampled accurately instead of
            // jumping straight past it into the darker leaf interior!
            for &d_mm in &[0.45, 0.85, 1.3] {
                let d_px = d_mm * px_per_mm;
                if let Some(c) = sample_rim_color(curr.x + nrm.x * d_px, curr.y + nrm.y * d_px) {
                    found = Some(c);
                    break;
                }
                if let Some(c) = sample_rim_color(curr.x - nrm.x * d_px, curr.y - nrm.y * d_px) {
                    found = Some(c);
                    break;
                }
            }
            if let Some(c) = found {
                raw_cols[i] = c;
            }
        }
        // Snap sampled pixel color to distinct rim anchor colors (merging close shades
        // with ΔE <= 36 such as two dark greens so the border never shatters into 20+ fragments).
        let mut rim_anchors: Vec<[u8; 3]> = Vec::new();
        for &c in &emitted_colors {
            if rim_anchors
                .iter()
                .all(|&a| crate::formats::perceptual_distance(c, a) > 36.0)
            {
                rim_anchors.push(c);
            }
        }
        if rim_anchors.is_empty() {
            rim_anchors.push(fallback_edge_color);
        }
        for c in &mut raw_cols {
            if let Some(best) = rim_anchors.iter().copied().min_by(|&a, &b| {
                crate::formats::perceptual_distance(*c, a)
                    .total_cmp(&crate::formats::perceptual_distance(*c, b))
            }) {
                *c = best;
            }
        }
        // Circular majority smoothing (radius 5 vertices).
        let mut smooth_cols = raw_cols.clone();
        for i in 0..n {
            let mut counts: Vec<([u8; 3], usize)> = Vec::new();
            for d in -5isize..=5 {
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
        // Group contiguous same-color runs and merge short segments (< 16 mm, or > 6 total
        // arcs) so variegated borders stay sleek and low-trim instead of shattering!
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
            let mut merged = tail;
            merged.extend_from_slice(&runs[0].1);
            runs[0].1 = merged;
        }
        let min_seg_px = 16.0 * px_per_mm;
        let run_len_px = |idxs: &[usize]| -> f64 {
            idxs.windows(2)
                .map(|w| pts[w[0]].dist(pts[w[1]]))
                .sum::<f64>()
        };
        while runs.len() > 1 {
            let shortest = runs
                .iter()
                .enumerate()
                .map(|(i, (_, idxs))| (i, run_len_px(idxs)))
                .min_by(|a, b| a.1.total_cmp(&b.1));
            let Some((short_i, short_len)) = shortest else {
                break;
            };
            if short_len >= min_seg_px && runs.len() <= 6 {
                break;
            }
            let removed = runs.remove(short_i);
            let target = if short_i == 0 { runs.len() - 1 } else { short_i - 1 };
            runs[target].1.extend(removed.1);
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
            let [er, eg, eb] = runs.first().map(|(c, _)| *c).unwrap_or(fallback_edge_color);
            let mut d = String::new();
            for (k, pt) in pts.iter().enumerate() {
                let cmd = if k == 0 { 'M' } else { 'L' };
                write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
            }
            d.push('Z');
            writeln!(
                out,
                "<path id=\"edge_{edge_seq}_satin_s={:.2}_pc=0_ul=none_t={er:02x}{eg:02x}{eb:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{er:02x}{eg:02x}{eb:02x}\" stroke-width=\"{edge_width:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
                cfg.border_spacing
            )
            .unwrap();
            edge_seq += 1;
        } else {
            // Group same-color border arcs together so segmented borders add at most
            // 1 color block per distinct rim color instead of alternating every segment!
            runs.sort_by_key(|(c, _)| {
                (
                    emitted_colors
                        .iter()
                        .position(|ec| ec == c)
                        .unwrap_or(usize::MAX),
                    *c,
                )
            });
            for (c, idxs) in runs {
                if idxs.len() < 2 {
                    continue;
                }
                let [er, eg, eb] = c;
                let mut d = String::new();
                for (k, &idx) in idxs.iter().enumerate() {
                    let pt = pts[idx];
                    let cmd = if k == 0 { 'M' } else { 'L' };
                    write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
                }
                // Overlap 1 vertex into next segment so color-segmented joints never gap.
                if let Some(&last_idx) = idxs.last() {
                    let pt = pts[(last_idx + 1) % n];
                    write!(d, "L{:.2} {:.2} ", pt.x, pt.y).unwrap();
                }
                writeln!(
                    out,
                    "<path id=\"edge_{edge_seq}_satin_s={:.2}_pc=0_ul=none_t={er:02x}{eg:02x}{eb:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{er:02x}{eg:02x}{eb:02x}\" stroke-width=\"{edge_width:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
                    cfg.border_spacing
                )
                .unwrap();
                edge_seq += 1;
            }
        }
    }

    // Real veins/stems are traced directly from image pixels & skeletons above;
    // do NOT synthesize a speculative central `main_vein_satin` bar that can
    // hallucinate a fake vertical stripe across non-symmetric subjects.
    let lines = stroke_seq + edge_seq;
    let h_mm = h as f64 * width_mm / w as f64;
    (
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width_mm:.2}mm\" height=\"{h_mm:.2}mm\" viewBox=\"0 0 {w} {h}\" data-zigzag=\"fabric=standard overlaps=0 hat=0 hoop=0\">\n{out}</svg>\n"
        ),
        lines,
        textured,
    )
}
