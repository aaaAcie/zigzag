//! Route B: Directionality-Aware Streamline Embroidery (inspired by Liu et al.,
//! Eurographics 2023, `embroidery-streamlines`).
//!
//! Instead of hard polygon segmentation into Tatami/Satin, covers the foreground
//! with evenly-spaced curved streamlines traced via Jobard–Lefer RK2 integration
//! along the image's continuous Structure Tensor / Edge Tangent Flow (ETF):
//!   1. Every streamline hugs veins, lobes, fur, and color contours naturally.
//!   2. Streamline points sample the quantized image color (with 1 mm flicker
//!      smoothing) and split into clean single-color segments.
//!   3. Same-color segments are greedily chained serpentine-style across <= 1.5 mm
//!      steps inside foreground and emitted as flowing single-pass needle-painting
//!      runs (`l=3.6 mm`), framed by one unbroken slim satin border.

use super::field::OrientationField;
use super::guides::Guides;
use super::stitching;
use super::DigitizedImage;
use crate::geom::P;
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

fn luma(c: [u8; 3]) -> f64 {
    0.299 * c[0] as f64 + 0.587 * c[1] as f64 + 0.114 * c[2] as f64
}

/// Spatial hash grid for O(1) Jobard–Lefer streamline separation checks.
struct OccupancyGrid {
    cell: f64,
    gw: usize,
    gh: usize,
    buckets: Vec<Vec<P>>,
}

impl OccupancyGrid {
    fn new(w: usize, h: usize, cell: f64) -> Self {
        let cell = cell.max(1.0);
        let gw = ((w as f64 / cell).ceil() as usize).max(1);
        let gh = ((h as f64 / cell).ceil() as usize).max(1);
        Self {
            cell,
            gw,
            gh,
            buckets: vec![Vec::new(); gw * gh],
        }
    }

    fn cell_xy(&self, p: P) -> (usize, usize) {
        let cx = ((p.x / self.cell).floor() as isize).clamp(0, self.gw as isize - 1) as usize;
        let cy = ((p.y / self.cell).floor() as isize).clamp(0, self.gh as isize - 1) as usize;
        (cx, cy)
    }

    fn nearest(&self, p: P, min_dist: f64) -> Option<P> {
        let (cx, cy) = self.cell_xy(p);
        let d2 = min_dist * min_dist;
        let y0 = cy.saturating_sub(1);
        let y1 = (cy + 1).min(self.gh - 1);
        let x0 = cx.saturating_sub(1);
        let x1 = (cx + 1).min(self.gw - 1);
        let mut best: Option<(f64, P)> = None;
        for y in y0..=y1 {
            let row = y * self.gw;
            for x in x0..=x1 {
                for &q in &self.buckets[row + x] {
                    let dx = p.x - q.x;
                    let dy = p.y - q.y;
                    let dd = dx * dx + dy * dy;
                    if dd < d2 && best.is_none_or(|b| dd < b.0) {
                        best = Some((dd, q));
                    }
                }
            }
        }
        best.map(|(_, q)| q)
    }

    fn too_close(&self, p: P, min_dist: f64) -> bool {
        self.nearest(p, min_dist).is_some()
    }

    fn insert(&mut self, p: P) {
        let (cx, cy) = self.cell_xy(p);
        self.buckets[cy * self.gw + cx].push(p);
    }
}

/// Directionality-aware Streamline Needle-Painting SVG generator (Route B).
pub(super) fn streamline_svg(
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

    let advice = stitching::advise(img, rgba, None, guides.axis(), mapped, width_mm / w as f64, true);
    let fg: Vec<bool> = img.owners.iter().map(Option::is_some).collect();
    let etf = OrientationField::from_rgba_with_texture(rgba, texture_rgba, &fg, w, h, px_per_mm);
    let textured = etf.has_strong_texture();

    // Clip streamlines & base veil strictly inside `advice.borders` inset by -0.25 mm
    // so the continuous 1.15 mm satin border covers every interior stitch with ZERO protrusion.
    let border_rings: Vec<Vec<P>> = advice.borders.iter().map(|b| b.points.clone()).collect();
    let inner_rings: Vec<Vec<P>> = if !border_rings.is_empty() {
        let inset =
            crate::boolean::offset(&border_rings, crate::geom::FillRule::EvenOdd, -0.25 * px_per_mm);
        if inset.is_empty() { border_rings.clone() } else { inset }
    } else {
        Vec::new()
    };
    let in_domain = |p: P| -> bool {
        let xi = p.x.floor() as isize;
        let yi = p.y.floor() as isize;
        if xi < 0 || yi < 0 || (xi as usize) >= w || (yi as usize) >= h {
            return false;
        }
        if !fg[yi as usize * w + xi as usize] {
            return false;
        }
        if !inner_rings.is_empty() {
            crate::geom::point_inside(&inner_rings, crate::geom::FillRule::EvenOdd, p)
        } else {
            true
        }
    };

    // Jobard–Lefer evenly-spaced streamline parameters:
    // ~0.38 mm pitch packs curved streamlines tightly while leaving room for thread loft;
    // when guided by a strong real texture field, keep tight silky coverage (`0.37 mm`)
    // so the base veil never peeks through as cross-hatched gaps between curving lobes.
    let d_sep = (if textured { 0.37 } else { 0.38 }) * px_per_mm;
    let d_test = (if textured { 0.23 } else { 0.24 }) * px_per_mm;
    let step = (if textured { 0.38 } else { 0.35 } * px_per_mm).max(0.8);
    let max_steps = ((w.max(h) as f64) * 1.5 / step).ceil() as usize;

    let mut grid = OccupancyGrid::new(w, h, d_sep);
    let mut streamlines: Vec<Vec<P>> = Vec::new();
    let mut seed_queue: VecDeque<P> = VecDeque::new();

    // Seed priority 1: when strong texture guidance is present, seed from the
    // highest-coherence interior texture locations first so main strokes glide
    // smoothly across subtle color transitions; otherwise seed slightly inside
    // silhouette & high-contrast color boundaries so streamlines align with veins
    // and outer contours first.
    if textured {
        let sweep_step = (d_sep * 1.0).round().max(1.0) as usize;
        let mut ranked: Vec<(f32, P)> = Vec::new();
        for y in (0..h).step_by(sweep_step) {
            for x in (0..w).step_by(sweep_step) {
                let p = P::new(x as f64 + 0.5, y as f64 + 0.5);
                if in_domain(p) {
                    ranked.push((etf.texture_strength_at(p.x, p.y), p));
                }
            }
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, p) in ranked {
            seed_queue.push_back(p);
        }
    } else {
        let stride = (d_sep * 2.0).round().max(2.0) as usize;
        for y in (1..h - 1).step_by(stride) {
            for x in (1..w - 1).step_by(stride) {
                let idx = y * w + x;
                let Some(oid) = img.owners[idx] else {
                    continue;
                };
                let is_edge = img.owners[idx - 1] != Some(oid)
                    || img.owners[idx + 1] != Some(oid)
                    || img.owners[idx - w] != Some(oid)
                    || img.owners[idx + w] != Some(oid);
                if is_edge {
                    let p = P::new(x as f64 + 0.5, y as f64 + 0.5);
                    if in_domain(p) {
                        seed_queue.push_back(p);
                    }
                }
            }
        }
    }

    let trace_one = |seed: P, grid: &OccupancyGrid| -> Option<Vec<P>> {
        if !in_domain(seed) || grid.too_close(seed, d_sep * 0.82) {
            return None;
        }
        let (tx0, ty0) = etf.tangent_at(seed.x, seed.y).unwrap_or((1.0, 0.0));
        let integrate = |dir_sign: f64| -> Vec<P> {
            let mut pts: Vec<P> = Vec::new();
            let mut cur = seed;
            let mut vx = tx0 * dir_sign;
            let mut vy = ty0 * dir_sign;
            let mut self_grid_skip = 0usize;
            for _ in 0..max_steps {
                // RK2 midpoint integration along 2-RoSy tangent field.
                let mid = P::new(cur.x + 0.5 * step * vx, cur.y + 0.5 * step * vy);
                let Some((mx, my)) = etf.tangent_at(mid.x, mid.y) else {
                    break;
                };
                let (nx, ny) = if mx * vx + my * vy < 0.0 {
                    (-mx, -my)
                } else {
                    (mx, my)
                };
                if textured && nx * vx + ny * vy < 0.50 {
                    // Stop cleanly before sharp singularity turns (> 60 deg) to avoid chaotic knots
                    // while allowing smooth lobe curves to flow continuously.
                    break;
                }
                let next = P::new(cur.x + step * nx, cur.y + step * ny);
                if !in_domain(next) || grid.too_close(next, d_test) {
                    break;
                }
                // Prevent self-looping on tight curls.
                if self_grid_skip > 6 && pts.iter().take(pts.len().saturating_sub(5)).any(|&q| q.dist(next) < d_test) {
                    break;
                }
                pts.push(next);
                cur = next;
                vx = nx;
                vy = ny;
                self_grid_skip += 1;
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
        if crate::geom::polyline_length(&full) < 1.2 * px_per_mm {
            return None;
        }
        Some(full)
    };

    let push_neighbors = |line: &[P], queue: &mut VecDeque<P>| {
        let sample_every = ((d_sep * 2.5) / step).round().max(2.0) as usize;
        for i in (1..line.len().saturating_sub(1)).step_by(sample_every) {
            let t = (line[i + 1] - line[i - 1]).norm();
            let perp = P::new(-t.y, t.x);
            for side in [-1.0, 1.0] {
                let cand = line[i] + perp * (side * d_sep);
                if in_domain(cand) {
                    queue.push_back(cand);
                }
            }
        }
    };

    // Process Jobard–Lefer queue until saturated, then sweep any remaining uncovered pockets.
    if !textured {
        let sweep_step = (d_sep * 1.4).round().max(2.0) as usize;
        for y in (0..h).step_by(sweep_step) {
            for x in (0..w).step_by(sweep_step) {
                let p = P::new(x as f64 + 0.5, y as f64 + 0.5);
                if in_domain(p) {
                    seed_queue.push_back(p);
                }
            }
        }
    }
    while let Some(seed) = seed_queue.pop_front() {
        if let Some(line) = trace_one(seed, &grid) {
            for &p in &line {
                grid.insert(p);
            }
            push_neighbors(&line, &mut seed_queue);
            streamlines.push(line);
        }
    }
    // Fine pocket-filling sweep when texture-guided so diverging lobe streamlines
    // never leave bare slits that expose the straight cross-angled base veil.
    if textured {
        let pocket_step = (d_sep * 0.75).round().max(1.0) as usize;
        for y in (0..h).step_by(pocket_step) {
            for x in (0..w).step_by(pocket_step) {
                let p = P::new(x as f64 + 0.5, y as f64 + 0.5);
                if in_domain(p) && !grid.too_close(p, d_sep * 0.82) {
                    seed_queue.push_back(p);
                    while let Some(seed) = seed_queue.pop_front() {
                        if let Some(line) = trace_one(seed, &grid) {
                            for &q in &line {
                                grid.insert(q);
                            }
                            push_neighbors(&line, &mut seed_queue);
                            streamlines.push(line);
                        }
                    }
                }
            }
        }
    }

    // Color-sample each streamline, smooth out < 1 mm noise flickers, and split
    // into contiguous single-color segments grouped by thread color.
    let color_at = |p: P| -> Option<[u8; 3]> {
        let xi = p.x.floor().clamp(0.0, w as f64 - 1.0) as usize;
        let yi = p.y.floor().clamp(0.0, h as f64 - 1.0) as usize;
        let id = img.owners[yi * w + xi]?;
        Some(mapped.get(id.0).copied().unwrap_or(img.regions[id.0].source_color))
    };

    let mut by_color: BTreeMap<[u8; 3], Vec<Vec<P>>> = BTreeMap::new();
    let smooth_win = if textured {
        (1.5 * px_per_mm / step).round().clamp(3.0, 7.0) as isize
    } else {
        (1.1 * px_per_mm / step).round().clamp(2.0, 6.0) as isize
    };
    let rdp_tol = if textured {
        (0.19 * px_per_mm).max(0.40)
    } else {
        (0.14 * px_per_mm).max(0.35)
    };
    let min_seg_len = 1.8 * px_per_mm;

    for line in &streamlines {
        let raw_cols: Vec<Option<[u8; 3]>> = line.iter().map(|&p| color_at(p)).collect();
        let n = raw_cols.len();
        if n < 2 {
            continue;
        }
        // 1D majority filter along the streamline suppresses tiny color flickers.
        let mut cols: Vec<Option<[u8; 3]>> = Vec::with_capacity(n);
        for i in 0..n {
            let mut votes: BTreeMap<[u8; 3], usize> = BTreeMap::new();
            for off in -smooth_win..=smooth_win {
                let idx = (i as isize + off).clamp(0, n as isize - 1) as usize;
                if let Some(c) = raw_cols[idx] {
                    *votes.entry(c).or_default() += 1;
                }
            }
            cols.push(
                votes
                    .into_iter()
                    .max_by_key(|&(_, cnt)| cnt)
                    .map(|(c, _)| c),
            );
        }
        let mut i = 0;
        while i < n {
            let Some(c) = cols[i] else {
                i += 1;
                continue;
            };
            let start = i;
            while i < n && cols[i] == Some(c) {
                i += 1;
            }
            let end = i.min(n - 1);
            let seg = &line[start..=end];
            if seg.len() >= 2 && crate::geom::polyline_length(seg) >= min_seg_len {
                let simp = if textured && seg.len() >= 3 {
                    // Single endpoint-preserving Laplacian pass yields silky curves.
                    let mut smoothed = seg.to_vec();
                    for k in 1..seg.len() - 1 {
                        smoothed[k] = seg[k] * 0.5 + (seg[k - 1] + seg[k + 1]) * 0.25;
                    }
                    super::field::simplify_open_rdp(&smoothed, rdp_tol)
                } else {
                    super::field::simplify_open_rdp(seg, rdp_tol)
                };
                if simp.len() >= 2 {
                    by_color.entry(c).or_default().push(simp);
                }
            }
        }
    }

    // Order colors dark -> light so bright highlights & veins sit crisply on top.
    let mut colors: Vec<[u8; 3]> = by_color.keys().copied().collect();
    colors.sort_by(|&a, &b| (luma(a).round() as i64, a).cmp(&(luma(b).round() as i64, b)));

    let mut out = String::new();
    // Subtle light base veil in the darkest base color (`s=0.72`, `u=0`) prevents
    // bare white canvas from peeking through diverging curved streamlines while
    // adding minimal stitches and keeping the fabric soft and supple.
    let base_color = colors.first().copied().unwrap_or([30, 80, 30]);
    if !inner_rings.is_empty() {
        let base_ang = etf.angle_for_mask(&fg, 45.0);
        let [br, bg, bb] = base_color;
        let mut d = String::new();
        for ring in &inner_rings {
            super::contours::write_ring(&mut d, ring);
        }
        writeln!(
            out,
            "<path id=\"base_veil_fill_a={base_ang:.0}_s=0.72_l=6.0_pc=0.10_u=0_t={br:02x}{bg:02x}{bb:02x}\" fill=\"#{br:02x}{bg:02x}{bb:02x}\" fill-rule=\"evenodd\" d=\"{d}\"/>"
        )
        .unwrap();
    }

    let mut stream_seq = 0usize;
    let direct_gap = 2.2 * px_per_mm;
    let min_chain_len = 2.6 * px_per_mm; // guarantees >= 2.6 mm per trimmed piece (0 short-piece warnings)
    let sw = 0.38 * px_per_mm;

    // Coarse ~0.6 mm grid for fast hidden-travel BFS inside (same_color ∪ later_colors).
    let cell_px = (0.6 * px_per_mm).max(1.5);
    let gw = ((w as f64 / cell_px).ceil() as usize).max(1);
    let gh = ((h as f64 / cell_px).ceil() as usize).max(1);
    let max_travel_steps = ((16.0 * px_per_mm) / cell_px).round().max(4.0) as u32;

    // Precompute per-cell color index (in `colors` dark->light order) inside `in_domain`.
    let color_rank: BTreeMap<[u8; 3], usize> =
        colors.iter().enumerate().map(|(i, &c)| (c, i)).collect();
    let mut cell_rank: Vec<Option<usize>> = vec![None; gw * gh];
    for gy in 0..gh {
        let py = ((gy as f64 + 0.5) * cell_px).min(h as f64 - 0.5);
        for gx in 0..gw {
            let px = ((gx as f64 + 0.5) * cell_px).min(w as f64 - 0.5);
            let p = P::new(px, py);
            if in_domain(p)
                && let Some(c) = color_at(p)
                && let Some(&rk) = color_rank.get(&c)
            {
                cell_rank[gy * gw + gx] = Some(rk);
            }
        }
    }

    let to_cell = |p: P| -> (usize, usize) {
        let gx = ((p.x / cell_px).floor() as isize).clamp(0, gw as isize - 1) as usize;
        let gy = ((p.y / cell_px).floor() as isize).clamp(0, gh as isize - 1) as usize;
        (gx, gy)
    };
    let cell_center = |gx: usize, gy: usize| -> P {
        P::new(
            ((gx as f64 + 0.5) * cell_px).min(w as f64 - 0.5),
            ((gy as f64 + 0.5) * cell_px).min(h as f64 - 0.5),
        )
    };

    // Compute exact per-color EDT 95th-percentile width so fine vein/linework colors
    // (`w95_mm < 2.2 mm`) get clean, single-track ridge-centered curves instead of
    // messy multi-pass scribbles or coarse BFS loops.
    let mut color_masks: BTreeMap<[u8; 3], Vec<bool>> = BTreeMap::new();
    for idx in 0..w * h {
        if let Some(id) = img.owners[idx] {
            let c = mapped
                .get(id.0)
                .copied()
                .unwrap_or(img.regions[id.0].source_color);
            let m = color_masks.entry(c).or_insert_with(|| vec![false; w * h]);
            m[idx] = true;
        }
    }
    let mut color_w50_mm: BTreeMap<[u8; 3], f64> = BTreeMap::new();
    let mut color_w95_mm: BTreeMap<[u8; 3], f64> = BTreeMap::new();
    let mut color_dt_sq: BTreeMap<[u8; 3], Vec<f32>> = BTreeMap::new();
    for (&c, mask) in &color_masks {
        let dt = super::field::edt_sq(mask, w, h);
        let mut vals: Vec<f32> = dt.iter().copied().filter(|&v| v > 0.0).collect();
        vals.sort_by(|a, b| a.total_cmp(b));
        let p50_sq = vals.get(vals.len() / 2).copied().unwrap_or(0.0);
        let p95_sq = vals.get((vals.len() * 95) / 100).copied().unwrap_or(0.0);
        color_w50_mm.insert(c, 2.0 * (p50_sq as f64).sqrt() / px_per_mm);
        color_w95_mm.insert(c, 2.0 * (p95_sq as f64).sqrt() / px_per_mm);
        color_dt_sq.insert(c, dt);
    }
    let curved_axis: Option<Vec<P>> = advice
        .axis
        .as_ref()
        .filter(|a| a.points.len() >= 2)
        .map(|a| a.points.iter().map(|&[x, y]| P::new(x, y)).collect());

    for (ci, c) in colors.iter().enumerate() {
        let w50 = color_w50_mm.get(c).copied().unwrap_or(9.9);
        let w95 = color_w95_mm.get(c).copied().unwrap_or(9.9);
        if ci > 0
            && w50 <= 1.05
            && w95 <= 1.65
            && let (Some(mask), Some(dt_sq)) = (color_masks.get(c), color_dt_sq.get(c))
        {
            // Fine vein / linework color: trace 1 crisp, ridge-centered curve per vein
            // with zero cross-background scribbles or BFS loops!
            let _ = by_color.remove(c);
            let in_vein = |p: P| -> bool {
                let xi = p.x.floor() as isize;
                let yi = p.y.floor() as isize;
                if xi < 0 || yi < 0 || (xi as usize) >= w || (yi as usize) >= h {
                    return false;
                }
                if !mask[yi as usize * w + xi as usize] {
                    return false;
                }
                if !inner_rings.is_empty() {
                    crate::geom::point_inside(&inner_rings, crate::geom::FillRule::EvenOdd, p)
                } else {
                    true
                }
            };
            let ray_in_mask = |a: P, b: P| -> bool {
                let d = a.dist(b);
                let steps = (d.ceil() as usize).max(2);
                for s in 1..steps {
                    if !in_vein(a.lerp(b, s as f64 / steps as f64)) {
                        return false;
                    }
                }
                true
            };
            let vd_sep = w95.clamp(0.95, 1.45) * px_per_mm;
            let vd_test = vd_sep * 0.62;
            let vstep = (0.28 * px_per_mm).max(0.8);
            let vmax_steps = ((w.max(h) as f64) * 1.5 / vstep).ceil() as usize;
            let mut vgrid = OccupancyGrid::new(w, h, vd_sep);

            let mut seeds: Vec<(f32, P)> = Vec::new();
            let vstride = (0.30 * px_per_mm).round().max(1.0) as usize;
            for y in (1..h - 1).step_by(vstride) {
                for x in (1..w - 1).step_by(vstride) {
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

            let mut vchains: Vec<Vec<P>> = Vec::new();
            let vrdp = (0.10 * px_per_mm).max(0.30);
            for (_, seed) in seeds {
                if vgrid.too_close(seed, vd_sep * 0.80) {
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
                    for k in 0..vmax_steps {
                        let mid = P::new(cur.x + 0.5 * vstep * vx, cur.y + 0.5 * vstep * vy);
                        let Some((mx, my)) = etf.tangent_at(mid.x, mid.y) else {
                            break;
                        };
                        let (nx, ny) = if mx * vx + my * vy < 0.0 {
                            (-mx, -my)
                        } else {
                            (mx, my)
                        };
                        let next = P::new(cur.x + vstep * nx, cur.y + vstep * ny);
                        if !in_vein(next) {
                            if let Some(hit) = vgrid.nearest(cur, vd_sep * 1.35)
                                && cur.dist(hit) <= vd_sep * 1.35
                                && ray_in_mask(cur, hit)
                            {
                                pts.push(hit);
                            }
                            break;
                        }
                        if let Some(hit) = vgrid.nearest(next, vd_test) {
                            if cur.dist(hit) <= vd_test * 1.6 && ray_in_mask(cur, hit) {
                                pts.push(hit);
                            }
                            break;
                        }
                        if k > 6
                            && pts
                                .iter()
                                .take(pts.len().saturating_sub(5))
                                .any(|&q| q.dist(next) < vd_test)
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
                    vgrid.insert(pt);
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
                let simp = super::field::simplify_open_rdp(&full, vrdp);
                if simp.len() >= 2 {
                    vchains.push(simp);
                }
            }
            let [r, g, b] = *c;
            let mut d = String::new();
            for ch in &vchains {
                for (k, pt) in ch.iter().enumerate() {
                    let cmd = if k == 0 { 'M' } else { 'L' };
                    write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
                }
            }
            if !d.is_empty() {
                let vsw = (w95 * 0.65).clamp(0.42, 0.72) * px_per_mm;
                writeln!(
                    out,
                    "<path id=\"stream_{stream_seq}_run_r=3_l=1.6_t={r:02x}{g:02x}{b:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"{vsw:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
                )
                .unwrap();
                stream_seq += 1;
            }
            continue;
        }

        let Some(mut segs) = by_color.remove(c) else {
            continue;
        };
        if segs.is_empty() {
            continue;
        }
        // Walkable corridor: pixels of the same color OR lighter colors sewn later
        // (which will cover any travel stitch underneath).
        let walkable: Vec<bool> = cell_rank
            .iter()
            .map(|r| r.is_some_and(|rk| rk >= ci))
            .collect();

        // Check whether a short direct bridge stays inside walkable (never jump
        // across contrasting darker colors on bright fine veins!).
        let direct_ok = |a: P, b: P| -> bool {
            let d = a.dist(b);
            if d > direct_gap {
                return false;
            }
            let samples = (d / (0.40 * px_per_mm)).ceil().max(2.0) as usize;
            let short_any = ci == 0 && d <= 1.25 * px_per_mm;
            for s in 1..samples {
                let q = a.lerp(b, s as f64 / samples as f64);
                if !in_domain(q) {
                    return false;
                }
                if !short_any {
                    let (gx, gy) = to_cell(q);
                    if !walkable[gy * gw + gx] {
                        return false;
                    }
                }
            }
            true
        };

        // Pass 1: Bidirectional serpentine chaining across short walkable hops.
        let mut chains: Vec<Vec<P>> = Vec::new();
        let mut used = vec![false; segs.len()];
        for start_i in 0..segs.len() {
            if used[start_i] {
                continue;
            }
            used[start_i] = true;
            let mut chain = std::mem::take(&mut segs[start_i]);
            loop {
                let tail = *chain.last().unwrap();
                let mut best: Option<(f64, usize, bool)> = None;
                for j in 0..segs.len() {
                    if used[j] || segs[j].is_empty() {
                        continue;
                    }
                    let d_fwd = tail.dist(segs[j][0]);
                    if d_fwd <= direct_gap
                        && best.is_none_or(|b| d_fwd < b.0)
                        && direct_ok(tail, segs[j][0])
                    {
                        best = Some((d_fwd, j, false));
                    }
                    let d_rev = tail.dist(*segs[j].last().unwrap());
                    if d_rev <= direct_gap
                        && best.is_none_or(|b| d_rev < b.0)
                        && direct_ok(tail, *segs[j].last().unwrap())
                    {
                        best = Some((d_rev, j, true));
                    }
                }
                if let Some((_, j, rev)) = best {
                    used[j] = true;
                    let mut next = std::mem::take(&mut segs[j]);
                    if rev {
                        next.reverse();
                    }
                    chain.extend(next);
                    continue;
                }
                // Try extending from the head as well.
                let head = chain[0];
                let mut best_head: Option<(f64, usize, bool)> = None;
                for j in 0..segs.len() {
                    if used[j] || segs[j].is_empty() {
                        continue;
                    }
                    let d_end = head.dist(*segs[j].last().unwrap());
                    if d_end <= direct_gap
                        && best_head.is_none_or(|b| d_end < b.0)
                        && direct_ok(head, *segs[j].last().unwrap())
                    {
                        best_head = Some((d_end, j, false));
                    }
                    let d_start = head.dist(segs[j][0]);
                    if d_start <= direct_gap
                        && best_head.is_none_or(|b| d_start < b.0)
                        && direct_ok(head, segs[j][0])
                    {
                        best_head = Some((d_start, j, true));
                    }
                }
                if let Some((_, j, rev)) = best_head {
                    used[j] = true;
                    let mut prev = std::mem::take(&mut segs[j]);
                    if rev {
                        prev.reverse();
                    }
                    prev.extend(chain);
                    chain = prev;
                    continue;
                }
                break;
            }
            if crate::geom::polyline_length(&chain) >= min_chain_len {
                chains.push(chain);
            }
        }

        // Pass 2: Connect remaining chains via bounded BFS hidden travel inside `walkable`
        // (`same_color ∪ later_colors`), eliminating unnecessary trims while keeping
        // zero visible jump stitches across contrasting colors or cutouts.
        let mut merged: Vec<Vec<P>> = Vec::new();
        let mut c_used = vec![false; chains.len()];
        let mut dist_buf = vec![u32::MAX; gw * gh];
        let mut parent_buf = vec![usize::MAX; gw * gh];
        let mut visited_cells: Vec<usize> = Vec::new();
        let mut queue: VecDeque<usize> = VecDeque::new();
        let dirs: [(isize, isize); 8] = [
            (-1, 0),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (1, -1),
            (-1, 1),
            (1, 1),
        ];

        // Start from longer chains first for cleaner macro routing.
        let mut order: Vec<usize> = (0..chains.len()).collect();
        order.sort_by(|&a, &b| {
            crate::geom::polyline_length(&chains[b])
                .total_cmp(&crate::geom::polyline_length(&chains[a]))
        });

        for start_idx in order {
            if c_used[start_idx] {
                continue;
            }
            c_used[start_idx] = true;
            let mut cur = std::mem::take(&mut chains[start_idx]);

            loop {
                let tail = *cur.last().unwrap();
                // Fast check: any unused chain endpoint directly reachable?
                let mut direct_hit: Option<(f64, usize, bool)> = None;
                for j in 0..chains.len() {
                    if c_used[j] || chains[j].is_empty() {
                        continue;
                    }
                    let d0 = tail.dist(chains[j][0]);
                    if d0 <= direct_gap
                        && direct_hit.is_none_or(|b| d0 < b.0)
                        && direct_ok(tail, chains[j][0])
                    {
                        direct_hit = Some((d0, j, false));
                    }
                    let d1 = tail.dist(*chains[j].last().unwrap());
                    if d1 <= direct_gap
                        && direct_hit.is_none_or(|b| d1 < b.0)
                        && direct_ok(tail, *chains[j].last().unwrap())
                    {
                        direct_hit = Some((d1, j, true));
                    }
                }
                if let Some((_, j, rev)) = direct_hit {
                    c_used[j] = true;
                    let mut nxt = std::mem::take(&mut chains[j]);
                    if rev {
                        nxt.reverse();
                    }
                    cur.extend(nxt);
                    continue;
                }

                // Multi-target BFS from tail's walkable cell to the closest unused chain endpoint.
                let (sx, sy) = to_cell(tail);
                let mut start_cell = None;
                if walkable[sy * gw + sx] {
                    start_cell = Some(sy * gw + sx);
                } else {
                    for &(dx, dy) in &dirs {
                        let nx = sx as isize + dx;
                        let ny = sy as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < gw && (ny as usize) < gh {
                            let ni = ny as usize * gw + nx as usize;
                            if walkable[ni] {
                                start_cell = Some(ni);
                                break;
                            }
                        }
                    }
                }
                let Some(sc) = start_cell else {
                    break;
                };

                // Map target cells -> (chain_idx, reversed) for all remaining unused chains.
                let mut target_map: BTreeMap<usize, (usize, bool)> = BTreeMap::new();
                for j in 0..chains.len() {
                    if c_used[j] || chains[j].is_empty() {
                        continue;
                    }
                    for &(pt, rev) in &[(chains[j][0], false), (*chains[j].last().unwrap(), true)] {
                        let (tx, ty) = to_cell(pt);
                        let ti = ty * gw + tx;
                        if walkable[ti] {
                            target_map.entry(ti).or_insert((j, rev));
                        } else {
                            for &(dx, dy) in &dirs {
                                let nx = tx as isize + dx;
                                let ny = ty as isize + dy;
                                if nx >= 0 && ny >= 0 && (nx as usize) < gw && (ny as usize) < gh {
                                    let ni = ny as usize * gw + nx as usize;
                                    if walkable[ni] {
                                        target_map.entry(ni).or_insert((j, rev));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                if target_map.is_empty() {
                    break;
                }

                for &v in &visited_cells {
                    dist_buf[v] = u32::MAX;
                    parent_buf[v] = usize::MAX;
                }
                visited_cells.clear();
                queue.clear();

                dist_buf[sc] = 0;
                visited_cells.push(sc);
                queue.push_back(sc);

                let mut hit: Option<(usize, usize, bool)> = None;
                while let Some(u) = queue.pop_front() {
                    if let Some(&(j, rev)) = target_map.get(&u) {
                        hit = Some((u, j, rev));
                        break;
                    }
                    let d = dist_buf[u];
                    if d >= max_travel_steps {
                        continue;
                    }
                    let ux = (u % gw) as isize;
                    let uy = (u / gw) as isize;
                    for &(dx, dy) in &dirs {
                        let nx = ux + dx;
                        let ny = uy + dy;
                        if nx < 0 || ny < 0 || (nx as usize) >= gw || (ny as usize) >= gh {
                            continue;
                        }
                        let v = ny as usize * gw + nx as usize;
                        if walkable[v] && dist_buf[v] == u32::MAX {
                            dist_buf[v] = d + 1;
                            parent_buf[v] = u;
                            visited_cells.push(v);
                            queue.push_back(v);
                        }
                    }
                }

                let Some((goal_cell, j, rev)) = hit else {
                    break;
                };
                // Reconstruct smooth travel polyline from tail -> goal_cell -> next chain start.
                let mut raw_path: Vec<P> = Vec::new();
                let mut cur_c = goal_cell;
                while cur_c != usize::MAX {
                    raw_path.push(cell_center(cur_c % gw, cur_c / gw));
                    if cur_c == sc {
                        break;
                    }
                    cur_c = parent_buf[cur_c];
                }
                raw_path.reverse();
                let mut travel = Vec::with_capacity(raw_path.len() + 2);
                travel.push(tail);
                travel.extend(raw_path);
                c_used[j] = true;
                let mut nxt = std::mem::take(&mut chains[j]);
                if rev {
                    nxt.reverse();
                }
                travel.push(nxt[0]);
                let simp_travel = super::field::simplify_open_rdp(&travel, (0.35 * px_per_mm).max(0.8));
                if simp_travel.len() > 2 {
                    cur.extend_from_slice(&simp_travel[1..simp_travel.len() - 1]);
                }
                cur.extend(nxt);
            }
            merged.push(cur);
        }

        // Drop tiny isolated orphan ribbons (< 8.5 mm, < 4 stitches at l=2.8 mm) that
        // could not connect to any neighbor — eliminates short-piece trimmer warnings
        // and pointless trims for 2-stitch specks.
        let min_orphan_len = 8.5 * px_per_mm;
        merged.retain(|ch| crate::geom::polyline_length(ch) >= min_orphan_len);

        // Emit all merged ribbons of color `c` as ONE multi-subpath needle-painting
        // run (`l=2.8 mm`, or longer smoother `l=4.6 mm` when guided by strong texture,
        // single pass `r=1`) so the stroke planner routes them cleanly.
        let run_len_mm = if textured { 4.6 } else { 2.8 };
        let [r, g, b] = *c;
        let mut d = String::new();
        for ch in &merged {
            if ch.len() < 2 {
                continue;
            }
            for (k, pt) in ch.iter().enumerate() {
                let cmd = if k == 0 { 'M' } else { 'L' };
                write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
            }
        }
        if !d.is_empty() {
            writeln!(
                out,
                "<path id=\"stream_{stream_seq}_run_r=1_l={run_len_mm:.1}_t={r:02x}{g:02x}{b:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"{sw:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
            )
            .unwrap();
            stream_seq += 1;
        }
    }

    // Continuous fine framing border (~1.15 mm slim satin) around the outer contour.
    let edge_color = colors
        .iter()
        .copied()
        .filter(|&c| c != base_color && luma(c) < 130.0)
        .min_by(|&a, &b| luma(a).total_cmp(&luma(b)))
        .unwrap_or(base_color);
    let [er, eg, eb] = edge_color;
    let edge_width = 1.15 * px_per_mm;
    let mut edge_seq = 0usize;
    for border in &advice.borders {
        if border.points.len() < 3 {
            continue;
        }
        let mut d = String::new();
        for (k, pt) in border.points.iter().enumerate() {
            let cmd = if k == 0 { 'M' } else { 'L' };
            write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
        }
        d.push('Z');
        writeln!(
            out,
            "<path id=\"edge_{edge_seq}_satin_s=0.46_pc=0_ul=none_t={er:02x}{eg:02x}{eb:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{er:02x}{eg:02x}{eb:02x}\" stroke-width=\"{edge_width:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
        )
        .unwrap();
        edge_seq += 1;
    }

    // Tapered central main vein / stem on top when detected by `advice.axis`.
    let mut axis_emitted = 0usize;
    if let Some(axis) = &advice.axis
        && axis.points.len() >= 2
    {
        let [r, g, b] = axis.color;
        let pts: Vec<P> = axis.points.iter().map(|&[x, y]| P::new(x, y)).collect();
        if axis.width.is_some() {
            let mut cum = vec![0.0; pts.len()];
            for i in 1..pts.len() {
                cum[i] = cum[i - 1] + pts[i - 1].dist(pts[i]);
            }
            let total_len = (*cum.last().unwrap()).max(1e-6);
            let fg_span_at = |frac: f64| -> usize {
                let target = total_len * frac;
                let idx = cum.partition_point(|&c| c < target).min(pts.len() - 1);
                let p = pts[idx];
                let prev = pts[idx.saturating_sub(1)];
                let next = pts[(idx + 1).min(pts.len() - 1)];
                let t = (next - prev).norm();
                let perp = P::new(-t.y, t.x);
                let mut count = 0usize;
                for s in -80..=80 {
                    let q = p + perp * (s as f64 * 0.5 * px_per_mm);
                    let xi = q.x.round() as isize;
                    let yi = q.y.round() as isize;
                    if xi >= 0
                        && yi >= 0
                        && (xi as usize) < w
                        && (yi as usize) < h
                        && img.owners[yi as usize * w + xi as usize].is_some()
                    {
                        count += 1;
                    }
                }
                count
            };
            let base_at_start = fg_span_at(0.15) >= fg_span_at(0.85);
            let w_base = axis.width.unwrap_or(1.5).clamp(1.35, 1.95) * px_per_mm;
            let w_tip = 1.02 * px_per_mm;
            let mut rail_a = Vec::with_capacity(pts.len());
            let mut rail_b = Vec::with_capacity(pts.len());
            for i in 0..pts.len() {
                let frac = (cum[i] / total_len).clamp(0.0, 1.0);
                let taper_t = if base_at_start { frac } else { 1.0 - frac };
                let half_w = 0.5 * (w_base + (w_tip - w_base) * taper_t);
                let prev = pts[i.saturating_sub(1)];
                let next = pts[(i + 1).min(pts.len() - 1)];
                let t = (next - prev).norm();
                let n = P::new(-t.y, t.x);
                rail_a.push(pts[i] + n * half_w);
                rail_b.push(pts[i] - n * half_w);
            }
            let mut d = String::new();
            for (i, pt) in rail_a.iter().enumerate() {
                let cmd = if i == 0 { 'M' } else { 'L' };
                write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
            }
            for (i, pt) in rail_b.iter().enumerate() {
                let cmd = if i == 0 { 'M' } else { 'L' };
                write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
            }
            writeln!(
                out,
                "<path id=\"main_vein_satin_pc=0_ul=none_rails=1+2_t={r:02x}{g:02x}{b:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"0.5\"/>"
            )
            .unwrap();
        } else {
            let mut d = String::new();
            for (i, pt) in pts.iter().enumerate() {
                let cmd = if i == 0 { 'M' } else { 'L' };
                write!(d, "{cmd}{:.2} {:.2} ", pt.x, pt.y).unwrap();
            }
            writeln!(
                out,
                "<path id=\"main_vein_run_r=3_l=2.4_t={r:02x}{g:02x}{b:02x}\" d=\"{d}\" fill=\"none\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"{sw:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
            )
            .unwrap();
        }
        axis_emitted = 1;
    }

    let lines = stream_seq + edge_seq + axis_emitted;
    let h_mm = h as f64 * width_mm / w as f64;
    (
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width_mm:.2}mm\" height=\"{h_mm:.2}mm\" viewBox=\"0 0 {w} {h}\" data-zigzag=\"fabric=standard overlaps=0 hat=0 hoop=0\">\n{out}</svg>\n"
        ),
        lines,
        textured,
    )
}
