//! First-principles geometric fields for general-purpose image-to-embroidery:
//! - Exact linear-time 2D Euclidean Distance Transform (Felzenszwalb & Huttenlocher)
//! - Exact Euclidean disk opening for local width decomposition (wide vs narrow)
//! - Structure Tensor / Edge Tangent Flow (ETF) 2-RoSy orientation field
//! - Medial-axis skeletonization with exact per-vertex local stroke widths

use crate::geom::P;
use std::collections::HashSet;

/// Exact 1D squared distance transform of `f` (Felzenszwalb & Huttenlocher, 2012).
fn edt_1d(f: &[f32], out: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        let fq = f[q];
        if !fq.is_finite() {
            continue;
        }
        loop {
            let vk = v[k];
            let fvk = f[vk];
            let s = if !fvk.is_finite() {
                f32::NEG_INFINITY
            } else {
                ((fq + (q * q) as f32) - (fvk + (vk * vk) as f32)) / (2.0 * (q as f32 - vk as f32))
            };
            if s <= z[k] {
                if k == 0 {
                    v[0] = q;
                    z[0] = f32::NEG_INFINITY;
                    z[1] = f32::INFINITY;
                    break;
                }
                k -= 1;
            } else {
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = f32::INFINITY;
                break;
            }
        }
    }
    k = 0;
    for q in 0..n {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let vk = v[k];
        let d = q as f32 - vk as f32;
        out[q] = d * d + f[vk];
    }
}

/// Exact 2D squared Euclidean distance from every `true` pixel to the nearest
/// `false` pixel (or outside the image boundary). `false` pixels have value `0.0`.
pub(super) fn edt_sq(mask: &[bool], w: usize, h: usize) -> Vec<f32> {
    const INF: f32 = 1e15;
    let mut g = vec![0.0f32; w * h];
    let max_dim = w.max(h);
    let mut f = vec![0.0f32; max_dim + 2];
    let mut d = vec![0.0f32; max_dim + 2];
    let mut v = vec![0usize; max_dim + 2];
    let mut z = vec![0.0f32; max_dim + 3];

    // Pass 1: along columns (pad top/bottom by 1 background cell so border pixels have dist >= 1).
    for x in 0..w {
        f[0] = 0.0;
        for y in 0..h {
            f[y + 1] = if mask[y * w + x] { INF } else { 0.0 };
        }
        f[h + 1] = 0.0;
        edt_1d(&f[..h + 2], &mut d[..h + 2], &mut v[..h + 2], &mut z[..h + 3]);
        for y in 0..h {
            g[y * w + x] = d[y + 1];
        }
    }
    // Pass 2: along rows.
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        let row = y * w;
        f[0] = 0.0;
        for x in 0..w {
            f[x + 1] = g[row + x];
        }
        f[w + 1] = 0.0;
        edt_1d(&f[..w + 2], &mut d[..w + 2], &mut v[..w + 2], &mut z[..w + 3]);
        for x in 0..w {
            out[row + x] = if mask[row + x] { d[x + 1] } else { 0.0 };
        }
    }
    out
}

/// Exact Euclidean disk opening of `mask` by radius `radius_px`:
/// keeps every pixel belonging to a disk of radius >= `radius_px` contained inside `mask`.
/// Runs in O(w * h) using `edt_sq` on the core seeds.
pub(super) fn morph_open_disk(
    mask: &[bool],
    dt_sq: &[f32],
    w: usize,
    h: usize,
    radius_px: f64,
) -> Vec<bool> {
    if radius_px <= 0.5 {
        return mask.to_vec();
    }
    let r2 = (radius_px * radius_px) as f32;
    let mut not_core = vec![true; w * h];
    let mut any_core = false;
    for i in 0..w * h {
        if mask[i] && dt_sq[i] >= r2 {
            not_core[i] = false;
            any_core = true;
        }
    }
    if !any_core {
        return vec![false; w * h];
    }
    // Distance from each pixel to the nearest core seed (`false` pixel in `not_core`).
    let dist_to_core_sq = edt_sq(&not_core, w, h);
    let dilate_r2 = ((radius_px + 0.35) * (radius_px + 0.35)) as f32;
    (0..w * h)
        .map(|i| mask[i] && dist_to_core_sq[i] <= dilate_r2)
        .collect()
}

/// Smooth 2-RoSy orientation field (Edge Tangent Flow / Structure Tensor)
/// computed directly from the image's visual structure & foreground silhouette.
/// Stored as `(c2, s2)` representing `magnitude * (cos 2θ, sin 2θ)` so line
/// directions (`θ ≡ θ + π`) interpolate without wrap-around discontinuities.
pub(super) struct OrientationField {
    w: usize,
    h: usize,
    c2: Vec<f32>,
    s2: Vec<f32>,
}

impl OrientationField {
    pub(super) fn from_rgba(
        rgba: &[u8],
        fg: &[bool],
        w: usize,
        h: usize,
        px_per_mm: f64,
    ) -> Self {
        let n = w * h;
        let mut luma = vec![0.0f32; n];
        for i in 0..n {
            let p = i * 4;
            if p + 2 < rgba.len() {
                luma[i] = 0.299 * rgba[p] as f32
                    + 0.587 * rgba[p + 1] as f32
                    + 0.114 * rgba[p + 2] as f32;
            }
        }
        // Build structure tensor 2-RoSy vector `(J_yy - J_xx, -2 J_xy)` from Scharr
        // luminance gradients inside foreground + boundary tangent constraints on
        // silhouette edges so flat regions smoothly inherit boundary flow.
        let mut c2 = vec![0.0f32; n];
        let mut s2 = vec![0.0f32; n];
        let at_luma = |x: isize, y: isize| -> f32 {
            let cx = x.clamp(0, w as isize - 1) as usize;
            let cy = y.clamp(0, h as isize - 1) as usize;
            luma[cy * w + cx]
        };
        let at_fg = |x: isize, y: isize| -> f32 {
            if x < 0 || y < 0 || x >= w as isize || y >= h as isize {
                0.0
            } else if fg[y as usize * w + x as usize] {
                1.0
            } else {
                0.0
            }
        };
        for y in 0..h {
            let yi = y as isize;
            for x in 0..w {
                let idx = y * w + x;
                if !fg[idx] {
                    continue;
                }
                let xi = x as isize;
                // Scharr 3x3 luminance gradient (normalized).
                let gx = (-3.0 * at_luma(xi - 1, yi - 1) + 3.0 * at_luma(xi + 1, yi - 1)
                    - 10.0 * at_luma(xi - 1, yi)
                    + 10.0 * at_luma(xi + 1, yi)
                    - 3.0 * at_luma(xi - 1, yi + 1)
                    + 3.0 * at_luma(xi + 1, yi + 1))
                    / (32.0 * 255.0);
                let gy = (-3.0 * at_luma(xi - 1, yi - 1) - 10.0 * at_luma(xi, yi - 1)
                    - 3.0 * at_luma(xi + 1, yi - 1)
                    + 3.0 * at_luma(xi - 1, yi + 1)
                    + 10.0 * at_luma(xi, yi + 1)
                    + 3.0 * at_luma(xi + 1, yi + 1))
                    / (32.0 * 255.0);
                // Foreground silhouette gradient (strong boundary tangent guidance).
                let bx = (-3.0 * at_fg(xi - 1, yi - 1) + 3.0 * at_fg(xi + 1, yi - 1)
                    - 10.0 * at_fg(xi - 1, yi)
                    + 10.0 * at_fg(xi + 1, yi)
                    - 3.0 * at_fg(xi - 1, yi + 1)
                    + 3.0 * at_fg(xi + 1, yi + 1))
                    / 32.0;
                let by = (-3.0 * at_fg(xi - 1, yi - 1) - 10.0 * at_fg(xi, yi - 1)
                    - 3.0 * at_fg(xi + 1, yi - 1)
                    + 3.0 * at_fg(xi - 1, yi + 1)
                    + 10.0 * at_fg(xi, yi + 1)
                    + 3.0 * at_fg(xi + 1, yi + 1))
                    / 32.0;
                // Tangent vector `t = (-gy, gx)`: doubled-angle vector is
                // `(tx^2 - ty^2, 2 tx ty) = (gy^2 - gx^2, -2 gx gy)`.
                // Weight luminance edges strongly inside the image and silhouette
                // edges along the boundary.
                let l_mag = gx.hypot(gy);
                let b_mag = bx.hypot(by);
                let mut vx = 0.0f32;
                let mut vy = 0.0f32;
                if l_mag > 0.015 {
                    let w_l = l_mag.min(0.45);
                    let tx = -gy / l_mag;
                    let ty = gx / l_mag;
                    vx += w_l * (tx * tx - ty * ty);
                    vy += w_l * (2.0 * tx * ty);
                }
                if b_mag > 0.05 {
                    let w_b = b_mag * 0.65;
                    let tx = -by / b_mag;
                    let ty = bx / b_mag;
                    vx += w_b * (tx * tx - ty * ty);
                    vy += w_b * (2.0 * tx * ty);
                }
                c2[idx] = vx;
                s2[idx] = vy;
            }
        }
        // Two-scale edge-preserving diffusion:
        // - Fine scale (~0.45 mm) keeps tight curved veins & hairpin arches razor-sharp.
        // - Coarse scale (~1.6 mm) smoothly fills flat, textureless interiors.
        // Wherever fine edge energy is present, keep the sharp fine tangent so
        // nearby vertical boundaries never overwrite curved thin veins!
        let mut fine_c2 = c2.clone();
        let mut fine_s2 = s2.clone();
        let rad_fine = (0.45 * px_per_mm).round().clamp(1.0, 5.0) as usize;
        for _ in 0..2 {
            box_blur_fg(&mut fine_c2, fg, w, h, rad_fine);
            box_blur_fg(&mut fine_s2, fg, w, h, rad_fine);
        }

        let rad_coarse = (1.6 * px_per_mm).round().clamp(3.0, 16.0) as usize;
        for _ in 0..2 {
            box_blur_fg(&mut c2, fg, w, h, rad_coarse);
            box_blur_fg(&mut s2, fg, w, h, rad_coarse);
        }

        for i in 0..w * h {
            if !fg[i] {
                continue;
            }
            let fmag = fine_c2[i].hypot(fine_s2[i]);
            let cmag = c2[i].hypot(s2[i]);
            if fmag > 0.015 {
                // Smoothly favor the sharp fine-scale tangent near any real edge/vein.
                let alpha = ((fmag - 0.015) / 0.045).clamp(0.0, 1.0);
                let (fnx, fny) = (fine_c2[i] / fmag, fine_s2[i] / fmag);
                if cmag > 1e-5 {
                    let (cnx, cny) = (c2[i] / cmag, s2[i] / cmag);
                    c2[i] = fnx * alpha + cnx * (1.0 - alpha);
                    s2[i] = fny * alpha + cny * (1.0 - alpha);
                } else {
                    c2[i] = fnx;
                    s2[i] = fny;
                }
            } else if cmag > 1e-5 {
                c2[i] /= cmag;
                s2[i] /= cmag;
            }
        }
        Self { w, h, c2, s2 }
    }

    /// Bilinearly interpolated unit tangent `(tx, ty)` at floating-point pixel `(x, y)`.
    pub(super) fn tangent_at(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if x < 0.0 || y < 0.0 || x >= (self.w - 1) as f64 || y >= (self.h - 1) as f64 {
            let xi = x.round().clamp(0.0, self.w as f64 - 1.0) as usize;
            let yi = y.round().clamp(0.0, self.h as f64 - 1.0) as usize;
            let idx = yi * self.w + xi;
            let (vx, vy) = (self.c2[idx] as f64, self.s2[idx] as f64);
            let mag = vx.hypot(vy);
            if mag < 1e-6 {
                return None;
            }
            let theta = 0.5 * vy.atan2(vx);
            return Some((theta.cos(), theta.sin()));
        }
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let fx = (x - x0 as f64) as f32;
        let fy = (y - y0 as f64) as f32;
        let i00 = y0 * self.w + x0;
        let i10 = i00 + 1;
        let i01 = i00 + self.w;
        let i11 = i01 + 1;
        let vx = (self.c2[i00] * (1.0 - fx) + self.c2[i10] * fx) * (1.0 - fy)
            + (self.c2[i01] * (1.0 - fx) + self.c2[i11] * fx) * fy;
        let vy = (self.s2[i00] * (1.0 - fx) + self.s2[i10] * fx) * (1.0 - fy)
            + (self.s2[i01] * (1.0 - fx) + self.s2[i11] * fx) * fy;
        let mag = (vx as f64).hypot(vy as f64);
        if mag < 1e-6 {
            return None;
        }
        let theta = 0.5 * (vy as f64).atan2(vx as f64);
        Some((theta.cos(), theta.sin()))
    }

    /// Dominant fill angle in degrees `[0, 180)`, rounded to 5°, averaged over all
    /// foreground pixels inside `mask` (or over a polygon's bounding sample grid).
    pub(super) fn angle_for_polygon(&self, rings: &[Vec<P>], fallback_deg: f64) -> f64 {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for &pt in rings.iter().flatten() {
            min_x = min_x.min(pt.x);
            max_x = max_x.max(pt.x);
            min_y = min_y.min(pt.y);
            max_y = max_y.max(pt.y);
        }
        if !min_x.is_finite() {
            return fallback_deg;
        }
        let x0 = (min_x.floor().max(0.0) as usize).min(self.w.saturating_sub(1));
        let x1 = (max_x.ceil().max(0.0) as usize).min(self.w.saturating_sub(1));
        let y0 = (min_y.floor().max(0.0) as usize).min(self.h.saturating_sub(1));
        let y1 = (max_y.ceil().max(0.0) as usize).min(self.h.saturating_sub(1));
        let step = (((x1 - x0).max(y1 - y0)) / 32).max(1);
        let mut sx = 0.0f64;
        let mut sy = 0.0f64;
        let mut count = 0usize;
        for y in (y0..=y1).step_by(step) {
            for x in (x0..=x1).step_by(step) {
                let p = P::new(x as f64 + 0.5, y as f64 + 0.5);
                if crate::geom::point_inside(rings, crate::geom::FillRule::EvenOdd, p) {
                    let idx = y * self.w + x;
                    sx += self.c2[idx] as f64;
                    sy += self.s2[idx] as f64;
                    count += 1;
                }
            }
        }
        if count == 0 || sx.hypot(sy) < 1e-4 {
            return fallback_deg;
        }
        let deg = (0.5 * sy.atan2(sx).to_degrees()).rem_euclid(180.0);
        ((deg / 5.0).round() * 5.0).rem_euclid(180.0)
    }

    /// Dominant fill angle in degrees `[0, 180)` over a boolean mask.
    pub(super) fn angle_for_mask(&self, mask: &[bool], fallback_deg: f64) -> f64 {
        let mut sx = 0.0f64;
        let mut sy = 0.0f64;
        for i in 0..mask.len().min(self.c2.len()) {
            if mask[i] {
                sx += self.c2[i] as f64;
                sy += self.s2[i] as f64;
            }
        }
        if sx.hypot(sy) < 1e-4 {
            return fallback_deg;
        }
        let deg = (0.5 * sy.atan2(sx).to_degrees()).rem_euclid(180.0);
        ((deg / 5.0).round() * 5.0).rem_euclid(180.0)
    }
}

/// Fast separable box blur restricted to foreground pixels (prevents background
/// zeros from diluting interior orientation energy).
fn box_blur_fg(data: &mut [f32], fg: &[bool], w: usize, h: usize, r: usize) {
    if r == 0 || w == 0 || h == 0 {
        return;
    }
    let mut tmp = vec![0.0f32; w * h];
    // Horizontal pass.
    for y in 0..h {
        let row = y * w;
        let mut sum = 0.0f32;
        let mut cnt = 0u32;
        for x in 0..=r.min(w - 1) {
            if fg[row + x] {
                sum += data[row + x];
                cnt += 1;
            }
        }
        for x in 0..w {
            if fg[row + x] && cnt > 0 {
                tmp[row + x] = sum / cnt as f32;
            }
            if x + r + 1 < w && fg[row + x + r + 1] {
                sum += data[row + x + r + 1];
                cnt += 1;
            }
            if x >= r && fg[row + x - r] {
                sum -= data[row + x - r];
                cnt -= 1;
            }
        }
    }
    // Vertical pass.
    for x in 0..w {
        let mut sum = 0.0f32;
        let mut cnt = 0u32;
        for y in 0..=r.min(h - 1) {
            if fg[y * w + x] {
                sum += tmp[y * w + x];
                cnt += 1;
            }
        }
        for y in 0..h {
            let idx = y * w + x;
            if fg[idx] && cnt > 0 {
                data[idx] = sum / cnt as f32;
            }
            if y + r + 1 < h && fg[(y + r + 1) * w + x] {
                sum += tmp[(y + r + 1) * w + x];
                cnt += 1;
            }
            if y >= r && fg[(y - r) * w + x] {
                sum -= tmp[(y - r) * w + x];
                cnt -= 1;
            }
        }
    }
}

/// One traced medial-axis skeleton curve carrying its exact median local stroke width.
#[allow(dead_code)]
pub(super) struct SkeletonBranch {
    pub(super) pts: Vec<P>,
    pub(super) median_width_mm: f64,
}

/// Extract smooth medial-axis curves with exact per-vertex local widths from
/// `narrow_mask`, sampling true local radius from the parent color's `dt_sq`.
#[allow(dead_code)]
pub(super) fn skeleton_branches(
    mask: &[bool],
    parent_dt_sq: &[f32],
    w: usize,
    h: usize,
    px_per_mm: f64,
) -> Vec<SkeletonBranch> {
    if w < 3 || h < 3 {
        return Vec::new();
    }
    // 1-pixel morphological closing bridges tiny 1–2 px JPEG pinches while
    // keeping original 1-pixel strokes intact.
    let mut dilated = mask.to_vec();
    for y in 1..h - 1 {
        let row = y * w;
        for x in 1..w - 1 {
            if mask[row + x] {
                continue;
            }
            if mask[row - w + x]
                || mask[row + w + x]
                || mask[row + x - 1]
                || mask[row + x + 1]
            {
                dilated[row + x] = true;
            }
        }
    }
    let mut img = dilated.clone();
    for y in 1..h - 1 {
        let row = y * w;
        for x in 1..w - 1 {
            if !dilated[row + x] {
                continue;
            }
            if !(dilated[row - w + x]
                && dilated[row + w + x]
                && dilated[row + x - 1]
                && dilated[row + x + 1])
            {
                img[row + x] = false;
            }
        }
    }
    for i in 0..img.len() {
        if mask[i] {
            img[i] = true;
        }
    }
    // Zhang-Suen binary thinning.
    let mut to_del = Vec::new();
    for _ in 0..32 {
        let mut changed = false;
        for step in 0..2 {
            to_del.clear();
            for y in 1..h - 1 {
                let row = y * w;
                for x in 1..w - 1 {
                    let idx = row + x;
                    if !img[idx] {
                        continue;
                    }
                    let p2 = img[idx - w];
                    let p3 = img[idx - w + 1];
                    let p4 = img[idx + 1];
                    let p5 = img[idx + w + 1];
                    let p6 = img[idx + w];
                    let p7 = img[idx + w - 1];
                    let p8 = img[idx - 1];
                    let p9 = img[idx - w - 1];
                    let nb = u8::from(p2)
                        + u8::from(p3)
                        + u8::from(p4)
                        + u8::from(p5)
                        + u8::from(p6)
                        + u8::from(p7)
                        + u8::from(p8)
                        + u8::from(p9);
                    if !(2..=6).contains(&nb) {
                        continue;
                    }
                    let seq = [p2, p3, p4, p5, p6, p7, p8, p9, p2];
                    let transitions = seq.windows(2).filter(|s| !s[0] && s[1]).count();
                    if transitions != 1 {
                        continue;
                    }
                    let ok = if step == 0 {
                        !(p2 && p4 && p6) && !(p4 && p6 && p8)
                    } else {
                        !(p2 && p4 && p8) && !(p2 && p6 && p8)
                    };
                    if ok {
                        to_del.push(idx);
                    }
                }
            }
            if !to_del.is_empty() {
                changed = true;
                for &idx in &to_del {
                    img[idx] = false;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let offsets: [(isize, isize); 8] = [
        (0, -1),
        (1, 0),
        (0, 1),
        (-1, 0),
        (1, -1),
        (1, 1),
        (-1, 1),
        (-1, -1),
    ];
    let neighbors = |idx: usize| -> Vec<usize> {
        let x = (idx % w) as isize;
        let y = (idx / w) as isize;
        let mut out = Vec::with_capacity(4);
        for &(dx, dy) in &offsets {
            let nx = x + dx;
            let ny = y + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let nidx = ny as usize * w + nx as usize;
                if img[nidx] {
                    out.push(nidx);
                }
            }
        }
        out
    };
    let mut deg = vec![0u8; w * h];
    for idx in 0..w * h {
        if img[idx] {
            deg[idx] = neighbors(idx).len() as u8;
        }
    }

    let mut used_edges = HashSet::<(usize, usize)>::new();
    let edge_key = |a: usize, b: usize| if a < b { (a, b) } else { (b, a) };
    let mut raw_chains: Vec<Vec<usize>> = Vec::new();
    for start in 0..w * h {
        if !img[start] || deg[start] == 2 || deg[start] == 0 {
            continue;
        }
        for nb in neighbors(start) {
            if !used_edges.insert(edge_key(start, nb)) {
                continue;
            }
            let mut chain = vec![start, nb];
            let mut cur = nb;
            let mut prev = start;
            while deg[cur] == 2 {
                let Some(n) = neighbors(cur).into_iter().find(|&n| n != prev) else {
                    break;
                };
                if !used_edges.insert(edge_key(cur, n)) {
                    break;
                }
                chain.push(n);
                prev = cur;
                cur = n;
                if cur == start {
                    break;
                }
            }
            raw_chains.push(chain);
        }
    }
    for start in 0..w * h {
        if !img[start] || deg[start] != 2 {
            continue;
        }
        for nb in neighbors(start) {
            if !used_edges.insert(edge_key(start, nb)) {
                continue;
            }
            let mut chain = vec![start, nb];
            let mut cur = nb;
            let mut prev = start;
            while let Some(n) = neighbors(cur).into_iter().find(|&n| n != prev) {
                if !used_edges.insert(edge_key(cur, n)) {
                    break;
                }
                chain.push(n);
                prev = cur;
                cur = n;
                if cur == start {
                    break;
                }
            }
            raw_chains.push(chain);
        }
    }

    /// Two passes of endpoint-preserving Chaikin corner-cutting for silky curves.
    fn chaikin_smooth(pts: &[P]) -> Vec<P> {
        if pts.len() < 3 {
            return pts.to_vec();
        }
        let mut cur = pts.to_vec();
        for _ in 0..2 {
            let mut nxt = Vec::with_capacity(cur.len() * 2);
            nxt.push(cur[0]);
            for w in cur.windows(2) {
                nxt.push(w[0].lerp(w[1], 0.25));
                nxt.push(w[0].lerp(w[1], 0.75));
            }
            nxt.push(*cur.last().unwrap());
            cur = nxt;
        }
        cur
    }

    let min_spur_px = 1.1 * px_per_mm;
    let min_keep_px = 1.0 * px_per_mm;
    let rdp_tol = (0.12 * px_per_mm).max(0.35);
    let mut polylines: Vec<Vec<P>> = Vec::new();
    for chain in raw_chains {
        if chain.len() < 2 {
            continue;
        }
        let mut pts: Vec<P> = chain
            .iter()
            .map(|&idx| P::new((idx % w) as f64 + 0.5, (idx / w) as f64 + 0.5))
            .collect();
        let len = crate::geom::polyline_length(&pts);
        let d0 = deg[*chain.first().unwrap()];
        let d1 = deg[*chain.last().unwrap()];
        let is_spur = (d0 == 1 && d1 >= 3) || (d1 == 1 && d0 >= 3);
        if (is_spur && len < min_spur_px) || len < min_keep_px {
            continue;
        }
        let closed = chain.first() == chain.last() && pts.len() >= 4;
        for _ in 0..2 {
            let prev = pts.clone();
            let n = prev.len();
            if closed {
                let m = n - 1;
                for i in 0..m {
                    pts[i] = prev[i] * 0.5 + (prev[(i + m - 1) % m] + prev[(i + 1) % m]) * 0.25;
                }
                pts[m] = pts[0];
            } else {
                for i in 1..n - 1 {
                    pts[i] = prev[i] * 0.5 + (prev[i - 1] + prev[i + 1]) * 0.25;
                }
            }
        }
        let simp = simplify_open_rdp(&pts, rdp_tol);
        if simp.len() >= 2 {
            polylines.push(simp);
        }
    }

    // Merge smooth-continuation chains meeting at shared endpoints (within 1.0 mm
    // and turning <= 45°) so curved strokes stay long and fluid.
    let snap_d = 1.0 * px_per_mm;
    loop {
        let mut did_merge = false;
        'outer: for i in 0..polylines.len() {
            for j in (i + 1)..polylines.len() {
                if polylines[i].len() < 2 || polylines[j].len() < 2 {
                    continue;
                }
                let a0 = polylines[i][0];
                let a1 = *polylines[i].last().unwrap();
                let b0 = polylines[j][0];
                let b1 = *polylines[j].last().unwrap();
                let dir_end = |p: &[P], at_end: bool| -> P {
                    if at_end {
                        (p[p.len() - 1] - p[p.len() - 2]).norm()
                    } else {
                        (p[0] - p[1]).norm()
                    }
                };
                let pairs = [
                    (
                        a1.dist(b0),
                        dir_end(&polylines[i], true).dot(-dir_end(&polylines[j], false)),
                        false,
                        false,
                    ),
                    (
                        a1.dist(b1),
                        dir_end(&polylines[i], true).dot(-dir_end(&polylines[j], true)),
                        false,
                        true,
                    ),
                    (
                        a0.dist(b0),
                        dir_end(&polylines[i], false).dot(-dir_end(&polylines[j], false)),
                        true,
                        false,
                    ),
                    (
                        a0.dist(b1),
                        dir_end(&polylines[i], false).dot(-dir_end(&polylines[j], true)),
                        true,
                        true,
                    ),
                ];
                if let Some(&(_, _, rev_a, rev_b)) = pairs
                    .iter()
                    .filter(|&&(d, cos_a, _, _)| d <= snap_d && cos_a >= 0.70)
                    .min_by(|x, y| x.0.total_cmp(&y.0))
                {
                    let mut cj = polylines.remove(j);
                    let ci = &mut polylines[i];
                    if rev_a {
                        ci.reverse();
                    }
                    if rev_b {
                        cj.reverse();
                    }
                    if ci.last().is_some_and(|l| l.dist(cj[0]) <= 0.5 * px_per_mm) {
                        cj.remove(0);
                    }
                    ci.extend(cj);
                    did_merge = true;
                    break 'outer;
                }
            }
        }
        if !did_merge {
            break;
        }
    }

    // Attach exact local widths from the parent Euclidean Distance Transform.
    let sample_width_mm = |pt: P| -> f64 {
        let xi = pt.x.round().clamp(0.0, w as f64 - 1.0) as usize;
        let yi = pt.y.round().clamp(0.0, h as f64 - 1.0) as usize;
        // Local 3x3 max of EDT picks the true medial ridge radius even after smoothing.
        let mut best_sq = 0.0f32;
        for dy in -1isize..=1 {
            for dx in -1isize..=1 {
                let xx = (xi as isize + dx).clamp(0, w as isize - 1) as usize;
                let yy = (yi as isize + dy).clamp(0, h as isize - 1) as usize;
                best_sq = best_sq.max(parent_dt_sq[yy * w + xx]);
            }
        }
        2.0 * (best_sq as f64).sqrt() / px_per_mm
    };

    polylines
        .into_iter()
        .filter_map(|pts| {
            if pts.len() < 2 {
                return None;
            }
            let smooth = chaikin_smooth(&pts);
            let final_pts = simplify_open_rdp(&smooth, (0.08 * px_per_mm).max(0.22));
            if final_pts.len() < 2 {
                return None;
            }
            let widths_mm: Vec<f64> = final_pts.iter().map(|&p| sample_width_mm(p)).collect();
            let mut sorted = widths_mm;
            sorted.sort_by(|a, b| a.total_cmp(b));
            let median_width_mm = sorted[sorted.len() / 2];
            Some(SkeletonBranch {
                pts: final_pts,
                median_width_mm,
            })
        })
        .collect()
}

pub(super) fn simplify_open_rdp(pts: &[P], tol: f64) -> Vec<P> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let a = pts[0];
    let b = *pts.last().unwrap();
    let ab = b - a;
    let ab2 = ab.x * ab.x + ab.y * ab.y;
    let mut best_i = 0;
    let mut best_d = -1.0;
    for (i, &p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d = if ab2 <= 1e-12 {
            p.dist(a)
        } else {
            let t = ((p - a).dot(ab) / ab2).clamp(0.0, 1.0);
            p.dist(a + ab * t)
        };
        if d > best_d {
            best_d = d;
            best_i = i;
        }
    }
    if best_d > tol {
        let mut left = simplify_open_rdp(&pts[..=best_i], tol);
        let right = simplify_open_rdp(&pts[best_i..], tol);
        left.pop();
        left.extend(right);
        left
    } else {
        vec![a, b]
    }
}
