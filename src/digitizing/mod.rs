//! Source image regions for embroidery digitizing, before vectorization and
//! stitch planning.

use anyhow::{Result, ensure};
use std::collections::BTreeMap;

mod axis;
mod contours;
mod field;
mod mat_layered;
pub use mat_layered::{MatLayeredConfig, mat_layered_config_path};
mod streamline;
mod foreground;
pub(crate) fn detect_foreground_mask(width: usize, height: usize, rgba: &[u8]) -> Vec<bool> {
    foreground::detect_foreground(width, height, rgba)
}
pub mod guides;
pub mod quality;
mod stitching;

/// Identifies one connected region within a digitized image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegionId(usize);

/// A color region. Its coverage is defined by the image's region map.
#[derive(Clone, Debug)]
pub struct ColorRegion {
    pub id: RegionId,
    pub source_color: [u8; 3],
    pub pixel_count: usize,
}

/// The visible coverage of a segmented image, in source pixel coordinates.
/// Every foreground pixel has one owner. Background pixels and openings
/// are unassigned. Stitch overlap can be derived separately from this map.
#[derive(Clone, Debug)]
pub struct DigitizedImage {
    width: usize,
    height: usize,
    owners: Vec<Option<RegionId>>,
    regions: Vec<ColorRegion>,
}

impl DigitizedImage {
    /// Build one object per edge-connected component of a segmentation label.
    /// `labels` is in row-major order. `None` marks exposed fabric; remaining
    /// labels index `colors`. Different labels can have the same color.
    pub fn from_labels(
        width: usize,
        height: usize,
        labels: &[Option<usize>],
        colors: &[[u8; 3]],
    ) -> Result<Self> {
        ensure!(
            width > 0 && height > 0 && width.checked_mul(height) == Some(labels.len()),
            "segmentation dimensions do not match the label map"
        );
        ensure!(
            labels.iter().flatten().all(|&label| label < colors.len()),
            "segmentation contains a label without a color"
        );

        let mut owners = vec![None; labels.len()];
        let mut regions = Vec::new();
        let mut pending = Vec::new();
        for (start, &label) in labels.iter().enumerate() {
            let Some(label) = label else { continue };
            if owners[start].is_some() {
                continue;
            }

            let id = RegionId(regions.len());
            owners[start] = Some(id);
            pending.push(start);
            let mut pixel_count = 0;
            while let Some(pixel) = pending.pop() {
                pixel_count += 1;
                let x = pixel % width;
                let y = pixel / width;
                let neighbors = [
                    (x > 0).then(|| pixel - 1),
                    (x < width - 1).then(|| pixel + 1),
                    (y > 0).then(|| pixel - width),
                    (y < height - 1).then(|| pixel + width),
                ];
                for neighbor in neighbors.into_iter().flatten() {
                    if labels[neighbor] == Some(label) && owners[neighbor].is_none() {
                        owners[neighbor] = Some(id);
                        pending.push(neighbor);
                    }
                }
            }
            regions.push(ColorRegion {
                id,
                source_color: colors[label],
                pixel_count,
            });
        }

        Ok(Self {
            width,
            height,
            owners,
            regions,
        })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn regions(&self) -> &[ColorRegion] {
        &self.regions
    }

    pub fn region_at(&self, x: usize, y: usize) -> Option<&ColorRegion> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.owners[y * self.width + x].map(|id| &self.regions[id.0])
    }

    /// Editable SVG with one compound path per connected region. Pixel edges
    /// are shared exactly; holes become opposite-winding subpaths.
    pub fn to_svg(&self, width_mm: f64) -> String {
        self.to_svg_with_colors(width_mm, &[])
    }

    pub fn to_svg_with_colors(&self, width_mm: f64, mapped: &[[u8; 3]]) -> String {
        self.stitch_svg(width_mm, mapped, &stitching::Advice::default())
    }

    /// Align a raw textured RGBA source image to this segmented image's
    /// foreground silhouette once so downstream stitch planners can read a 1:1
    /// aligned texture buffer regardless of resolution or slight crop drift.
    pub(crate) fn align_texture(
        &self,
        raw_rgba: &[u8],
        raw_w: usize,
        raw_h: usize,
    ) -> Option<Vec<u8>> {
        let fg: Vec<bool> = self.owners.iter().map(Option::is_some).collect();
        if raw_w == self.width
            && raw_h == self.height
            && raw_rgba.len() == raw_w.checked_mul(raw_h)?.checked_mul(4)?
        {
            let raw_fg = foreground::detect_foreground(raw_w, raw_h, raw_rgba);
            let raw_bbox = field::mask_bbox(&raw_fg, raw_w, raw_h)?;
            let target_bbox = field::mask_bbox(&fg, self.width, self.height)?;
            let raw_area = (raw_bbox.1 - raw_bbox.0 + 1) * (raw_bbox.3 - raw_bbox.2 + 1);
            let target_area =
                (target_bbox.1 - target_bbox.0 + 1) * (target_bbox.3 - target_bbox.2 + 1);
            let total = raw_w * raw_h;
            let bboxes_match = raw_bbox.0.abs_diff(target_bbox.0) <= 2
                && raw_bbox.1.abs_diff(target_bbox.1) <= 2
                && raw_bbox.2.abs_diff(target_bbox.2) <= 2
                && raw_bbox.3.abs_diff(target_bbox.3) <= 2;
            let raw_full_bleed = raw_area * 100 >= total * 95 && target_area * 100 < total * 85;
            if bboxes_match || raw_full_bleed {
                return Some(raw_rgba.to_vec());
            }
        }
        field::align_texture_to_mask(raw_rgba, raw_w, raw_h, &fg, self.width, self.height)
    }

    pub(crate) fn directional_svg(
        &self,
        width_mm: f64,
        mapped: &[[u8; 3]],
        rgba: &[u8],
        texture_rgba: Option<&[u8]>,
        guides: &guides::Guides,
        contour: bool,
    ) -> (String, usize, bool) {
        let advice = stitching::advise(
            self,
            rgba,
            texture_rgba,
            guides.axis(),
            mapped,
            width_mm / self.width as f64,
            contour,
        );
        let lines = advice.borders.len() + usize::from(advice.axis.is_some());
        let guided = advice.texture_guided;
        (self.stitch_svg(width_mm, mapped, &advice), lines, guided)
    }

    /// Natural layered embroidery inspired by hand-digitized botanical work:
    /// one solid dark base layer over the whole foreground (no fragmented holes,
    /// zero fabric gaps), lighter color patches layered on top with long silky
    /// stitches and harmonious angles (no redundant underlay), plus a slim
    /// satin border and central vein.
    pub(crate) fn layered_svg(
        &self,
        width_mm: f64,
        mapped: &[[u8; 3]],
        rgba: &[u8],
        texture_rgba: Option<&[u8]>,
        guides: &guides::Guides,
    ) -> (String, usize, bool) {
        mat_layered::mat_layered_svg(self, width_mm, mapped, rgba, texture_rgba, guides)
    }

    /// Directionality-aware streamline needle painting (Route B, Liu et al. 2023).
    pub(crate) fn streamline_svg(
        &self,
        width_mm: f64,
        mapped: &[[u8; 3]],
        rgba: &[u8],
        texture_rgba: Option<&[u8]>,
        guides: &guides::Guides,
    ) -> (String, usize, bool) {
        streamline::streamline_svg(self, width_mm, mapped, rgba, texture_rgba, guides)
    }

    fn stitch_svg(&self, width_mm: f64, mapped: &[[u8; 3]], advice: &stitching::Advice) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let mut all_edges =
            vec![Vec::<((usize, usize), (usize, usize))>::new(); self.regions.len()];
        for y in 0..self.height {
            for x in 0..self.width {
                let Some(id) = self.owners[y * self.width + x] else {
                    continue;
                };
                let same = |xx: usize, yy: usize| self.owners[yy * self.width + xx] == Some(id);
                let e = &mut all_edges[id.0];
                if y == 0 || !same(x, y - 1) {
                    e.push(((x, y), (x + 1, y)));
                }
                if x + 1 == self.width || !same(x + 1, y) {
                    e.push(((x + 1, y), (x + 1, y + 1)));
                }
                if y + 1 == self.height || !same(x, y + 1) {
                    e.push(((x + 1, y + 1), (x, y + 1)));
                }
                if x == 0 || !same(x - 1, y) {
                    e.push(((x, y + 1), (x, y)));
                }
            }
        }
        let px_per_mm = self.width as f64 / width_mm;
        // For embroidery modes (directional / contour), build the foreground
        // silhouette so adjacent color regions can bleed slightly (0.35 mm)
        // across shared internal seams without spilling into fabric cutouts.
        let silhouette = (!advice.regions.is_empty()).then(|| {
            let fg = |x: usize, y: usize| self.owners[y * self.width + x].is_some();
            let mut fg_edges = Vec::new();
            for y in 0..self.height {
                for x in 0..self.width {
                    if !fg(x, y) {
                        continue;
                    }
                    if y == 0 || !fg(x, y - 1) {
                        fg_edges.push(((x, y), (x + 1, y)));
                    }
                    if x + 1 == self.width || !fg(x + 1, y) {
                        fg_edges.push(((x + 1, y), (x + 1, y + 1)));
                    }
                    if y + 1 == self.height || !fg(x, y + 1) {
                        fg_edges.push(((x + 1, y + 1), (x, y + 1)));
                    }
                    if x == 0 || !fg(x - 1, y) {
                        fg_edges.push(((x, y + 1), (x, y)));
                    }
                }
            }
            contours::rings(fg_edges)
        });
        let bleed_px = 0.22 * px_per_mm;
        let mut order: Vec<usize> = (0..self.regions.len()).collect();
        order.sort_by_key(|&i| {
            (
                mapped
                    .get(i)
                    .copied()
                    .unwrap_or(self.regions[i].source_color),
                i,
            )
        });
        for (rank, i) in order.into_iter().enumerate() {
            let region = &self.regions[i];
            let edges = std::mem::take(&mut all_edges[i]);
            let mut rings = contours::rings(edges);
            // Only let earlier/darker base regions bleed slightly underneath later layers;
            // do NOT bloat the topmost bright/thin detail layer outward (which would
            // double the apparent width of thin white veins in Contour mode!).
            let is_top_bright = rank > 0
                && {
                    let c = mapped.get(i).copied().unwrap_or(region.source_color);
                    (0.299 * c[0] as f64 + 0.587 * c[1] as f64 + 0.114 * c[2] as f64) >= 165.0
                };
            if let Some(fg) = &silhouette
                && !is_top_bright
            {
                let grown = crate::boolean::offset(&rings, crate::geom::FillRule::EvenOdd, bleed_px);
                if !grown.is_empty() {
                    let mut clipped = crate::boolean::pathfinder(
                        &[
                            (grown, crate::geom::FillRule::EvenOdd),
                            (fg.clone(), crate::geom::FillRule::EvenOdd),
                        ],
                        crate::boolean::PathOp::Intersect,
                    );
                    // Drop degenerate sub-millimetre sliver islands and pinhole
                    // rings created by offsetting jagged pixel staircases against
                    // the silhouette; keep the largest ring if all are tiny.
                    let min_ring_area = 0.8 * px_per_mm * px_per_mm;
                    let largest_idx = clipped
                        .iter()
                        .enumerate()
                        .max_by(|(_, a), (_, b)| {
                            crate::boolean::ring_area(a).total_cmp(&crate::boolean::ring_area(b))
                        })
                        .map(|(idx, _)| idx);
                    let mut filtered = Vec::with_capacity(clipped.len());
                    for (idx, ring) in clipped.into_iter().enumerate() {
                        if Some(idx) == largest_idx
                            || crate::boolean::ring_area(&ring) >= min_ring_area
                        {
                            filtered.push(ring);
                        }
                    }
                    clipped = filtered;
                    let tol = (0.14 * px_per_mm).min(0.75);
                    let simplified = crate::boolean::simplify_rings(&clipped, tol);
                    if !simplified.is_empty() {
                        clipped = simplified;
                    }
                    if !clipped.is_empty() {
                        rings = clipped;
                    }
                }
            }
            let mut region_params = advice.regions.get(i).cloned();
            // Smooth pixel-staircase outlines in pure Regions mode on real-sized images
            // so downstream boolean unions and stitch planning run fast with clean edges.
            if advice.regions.is_empty() && self.width > 16 && self.height > 16 {
                let tol = (0.10 * px_per_mm).min(0.65);
                let simplified = crate::boolean::simplify_rings(&rings, tol);
                if !simplified.is_empty() {
                    rings = simplified;
                }
            }
            if region_params
                .as_ref()
                .is_some_and(|p| p.kind == Some(crate::params::Kind::Contour))
            {
                if rings.len() > 2 {
                    // Bleed intersection broke this region into many sub-rings;
                    // directional tatami covers it solidly with far fewer trims.
                    if let Some(p) = &mut region_params {
                        p.kind = Some(crate::params::Kind::Fill);
                        p.spacing = None;
                        p.len = None;
                    }
                } else {
                    let tol = (0.12 * self.width as f64 / width_mm).min(0.8);
                    let simplified = crate::boolean::simplify_rings(&rings, tol);
                    if !simplified.is_empty() {
                        rings = simplified;
                    }
                }
            }
            let mut d = String::new();
            for ring in &rings {
                contours::write_ring(&mut d, ring);
            }
            let source = region.source_color;
            let c = mapped.get(region.id.0).copied().unwrap_or(source);
            let params = region_params
                .as_ref()
                .map(|p| {
                    let tokens = p.tokens().join("_");
                    if tokens.is_empty() {
                        tokens
                    } else {
                        format!("_{tokens}")
                    }
                })
                .unwrap_or_default();
            out.push_str(&format!("<path id=\"region_{}{params}_t={:02x}{:02x}{:02x}\" data-source=\"#{:02x}{:02x}{:02x}\" fill=\"#{:02x}{:02x}{:02x}\" fill-rule=\"evenodd\" d=\"{}\"/>\n",region.id.0,c[0],c[1],c[2],source[0],source[1],source[2],source[0],source[1],source[2],d));
        }
        for (i, border) in advice.borders.iter().enumerate() {
            let mut d = String::new();
            contours::write_ring(&mut d, &border.points);
            let [r, g, b] = border.color;
            let width = border.width * px_per_mm;
            writeln!(out, "<path id=\"edge_{i}_satin_s=0.50_pc=0_ul=center\" d=\"{d}\" fill=\"none\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"{width:.3}\"/>").unwrap();
        }
        if let Some(axis) = &advice.axis {
            let [r, g, b] = axis.color;
            let (kind, stroke_width) =
                axis.width.map_or(("run_r=3_l=1.6", 0.3 * px_per_mm), |mm| {
                    ("satin_pc=0_ul=center", mm * px_per_mm)
                });
            let mut d = String::new();
            for (i, &[x, y]) in axis.points.iter().enumerate() {
                let command = if i == 0 { 'M' } else { 'L' };
                write!(d, "{command}{x:.2} {y:.2} ").unwrap();
            }
            writeln!(out, "<path id=\"main_vein_{kind}\" d=\"{d}\" fill=\"none\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"{stroke_width:.3}\" stroke-linecap=\"round\"/>").unwrap();
        }
        let h = self.height as f64 * width_mm / self.width as f64;
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width_mm:.2}mm\" height=\"{h:.2}mm\" viewBox=\"0 0 {} {}\">\n{out}</svg>\n",
            self.width, self.height
        )
    }
}

/// Segment a raster into a few spatially coherent, editable color regions.
/// Transparent pixels and pixels close to the sampled border backdrop are
/// treated as fabric. Border matching is intentionally conservative: enclosed
/// background-colored holes cannot be distinguished from painted highlights.
pub fn from_rgba(
    width: usize,
    height: usize,
    rgba: &[u8],
    requested_colors: usize,
) -> Result<DigitizedImage> {
    from_rgba_with_minimum(width, height, rgba, requested_colors, 0)
}

pub fn from_rgba_with_minimum(
    width: usize,
    height: usize,
    rgba: &[u8],
    requested_colors: usize,
    min_component: usize,
) -> Result<DigitizedImage> {
    from_rgba_with_edits(width, height, rgba, requested_colors, min_component, &[])
}

/// Segmentation cleanup knobs separating absolute sub-stitch noise (`hard_min_px`)
/// from low/medium-contrast transition speckles (`soft_min_px`, `narrow_sliver_px`)
/// so fine high-contrast veins can stay crisp while multi-tone mottling doesn't explode
/// into hundreds of tiny fragments and thread trims.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentConfig {
    /// Absolute minimum component size in pixels (always merged regardless of contrast).
    pub hard_min_px: usize,
    /// Soft minimum component size in pixels for low/medium-contrast transition regions.
    pub soft_min_px: usize,
    /// Mean-width threshold in pixels below which low/medium-contrast thin ribbons are merged.
    pub narrow_sliver_px: f64,
    /// Perceptual color distance (CIEDE2000 ΔE) above which a region is treated as a
    /// high-contrast structural detail (fine vein, outline, highlight) and protected.
    pub contrast_delta_e: f64,
    /// Number of anti-aliasing bridge-removal passes before component merging.
    pub de_fringe_passes: usize,
    /// Radius (in pixels) of the circular-disk majority smoothing pass (0 disables).
    pub disk_radius: isize,
    /// When true, the disk majority pass does not overwrite high-contrast pixels.
    pub protect_high_contrast_in_disk: bool,
    /// When true, small components merge into their closest-color neighbor instead of largest.
    pub color_aware_merge: bool,
}

impl SegmentConfig {
    /// Backward-compatible configuration matching legacy `from_rgba_with_edits`.
    pub fn legacy(min_component: usize) -> Self {
        let min_px = min_component.max(16);
        let disk_radius = if min_component >= 32 {
            ((min_component as f64).sqrt() * 0.14)
                .round()
                .clamp(1.0, 3.0) as isize
        } else {
            0
        };
        Self {
            hard_min_px: min_px,
            soft_min_px: min_px,
            narrow_sliver_px: 0.0,
            contrast_delta_e: 34.0,
            de_fringe_passes: 0,
            disk_radius,
            protect_high_contrast_in_disk: false,
            color_aware_merge: false,
        }
    }
}

pub(crate) fn from_rgba_with_edits(
    width: usize,
    height: usize,
    rgba: &[u8],
    requested_colors: usize,
    min_component: usize,
    edits: &[guides::MaskEdit],
) -> Result<DigitizedImage> {
    from_rgba_configured(
        width,
        height,
        rgba,
        requested_colors,
        SegmentConfig::legacy(min_component),
        edits,
    )
}

pub(crate) fn from_rgba_configured(
    width: usize,
    height: usize,
    rgba: &[u8],
    requested_colors: usize,
    cfg: SegmentConfig,
    edits: &[guides::MaskEdit],
) -> Result<DigitizedImage> {
    ensure!(
        width > 0
            && height > 0
            && width.checked_mul(height).and_then(|n| n.checked_mul(4)) == Some(rgba.len()),
        "RGBA dimensions do not match"
    );
    let n = width * height;
    // Detect foreground mask via transparency or border-connected backdrop
    // flood-fill + narrow slit extension (shared with raw texture alignment).
    let mut foreground: Vec<bool> = foreground::detect_foreground(width, height, rgba);
    for edit in edits {
        edit.apply(&mut foreground, width, height);
    }
    let mut samples = Vec::new();
    for (p, &inside) in rgba.chunks_exact(4).zip(&foreground) {
        if inside {
            samples.push([p[0], p[1], p[2]]);
        }
    }
    ensure!(
        !samples.is_empty(),
        "no foreground found; disable region tracing for a full-bleed image"
    );
    let k = requested_colors.clamp(2, 10).min(samples.len());
    // Deterministic perceptual-distance initialization seeded from the dominant
    // quantized color bucket (avoiding edge anti-aliasing outliers at samples[0]),
    // followed by perceptual-weighted k-means refinement.
    let mut bucket_counts: BTreeMap<[u8; 3], (usize, [u64; 3])> = BTreeMap::new();
    let stride = (samples.len() / 24_000).max(1);
    for p in samples.iter().step_by(stride) {
        let key = [p[0] >> 3, p[1] >> 3, p[2] >> 3];
        let e = bucket_counts.entry(key).or_insert((0, [0; 3]));
        e.0 += 1;
        e.1[0] += p[0] as u64;
        e.1[1] += p[1] as u64;
        e.1[2] += p[2] as u64;
    }
    let first_center = bucket_counts
        .into_values()
        .max_by_key(|(cnt, _)| *cnt)
        .map(|(cnt, sum)| {
            [
                (sum[0] / cnt as u64) as u8,
                (sum[1] / cnt as u64) as u8,
                (sum[2] / cnt as u64) as u8,
            ]
        })
        .unwrap_or(samples[0]);
    let mut centers = vec![first_center];
    while centers.len() < k {
        let next = samples
            .iter()
            .step_by(stride)
            .max_by_key(|p| {
                centers
                    .iter()
                    .map(|c| perceptual_rgb_dist(**p, *c))
                    .min()
                    .unwrap_or(0)
            })
            .copied()
            .unwrap();
        if centers.contains(&next) {
            break;
        }
        centers.push(next);
    }
    for _ in 0..10 {
        let mut sums = vec![[0u64; 4]; centers.len()];
        for p in &samples {
            let j = nearest_perceptual_rgb(*p, &centers);
            for c in 0..3 {
                sums[j][c] += p[c] as u64;
            }
            sums[j][3] += 1;
        }
        for (c, s) in centers.iter_mut().zip(sums) {
            if s[3] > 0 {
                for i in 0..3 {
                    c[i] = (s[i] / s[3]) as u8;
                }
            }
        }
    }
    let mut labels = vec![None; n];
    for i in 0..n {
        if foreground[i] {
            labels[i] = Some(nearest_perceptual_rgb(
                [rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2]],
                &centers,
            ));
        }
    }
    // A single neighborhood pass suppresses isolated color noise while keeping
    // thin connected details. The final map still assigns every foreground pixel.
    let original = labels.clone();
    for i in 0..n {
        if !foreground[i] {
            continue;
        }
        let x = i % width;
        let y = i / width;
        let mut counts = BTreeMap::<usize, usize>::new();
        for j in [
            i.checked_sub(1).filter(|_| x > 0),
            i.checked_add(1).filter(|_| x + 1 < width),
            i.checked_sub(width).filter(|_| y > 0),
            i.checked_add(width).filter(|_| y + 1 < height),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(l) = original[j] {
                *counts.entry(l).or_default() += 1;
            }
        }
        if let Some((&l, &c)) = counts
            .iter()
            .max_by_key(|(l, c)| (**c, std::cmp::Reverse(**l)))
        {
            if c >= 3 {
                labels[i] = Some(l);
            }
        }
    }
    // Precompute pairwise perceptual color distances (CIEDE2000 ΔE) between
    // quantized palette centers (k <= 10) for anti-aliasing de-fringing and
    // contrast-aware speckle cleanup.
    let num_colors = centers.len();
    let mut de_table = [[0.0_f64; 16]; 16];
    for a in 0..num_colors {
        for b in 0..num_colors {
            if a != b {
                de_table[a][b] = crate::formats::perceptual_distance(centers[a], centers[b]);
            }
        }
    }
    // Remove 1-2px anti-aliasing transition fringes where an intermediate color
    // is sandwiched between two other colors whose RGB interpolation line passes
    // right through it. High-contrast details (e.g. white veins on dark green)
    // are never between two different flanking colors and remain untouched.
    if cfg.de_fringe_passes > 0 && num_colors >= 3 {
        let mut is_interp = [[[false; 16]; 16]; 16];
        for m in 0..num_colors {
            for a in 0..num_colors {
                if a == m {
                    continue;
                }
                for b in (a + 1)..num_colors {
                    if b == m {
                        continue;
                    }
                    let ca = centers[a];
                    let cb = centers[b];
                    let cm = centers[m];
                    let ab = [
                        cb[0] as f64 - ca[0] as f64,
                        cb[1] as f64 - ca[1] as f64,
                        cb[2] as f64 - ca[2] as f64,
                    ];
                    let ab2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
                    if ab2 < 900.0 {
                        continue;
                    }
                    let am = [
                        cm[0] as f64 - ca[0] as f64,
                        cm[1] as f64 - ca[1] as f64,
                        cm[2] as f64 - ca[2] as f64,
                    ];
                    let t = (am[0] * ab[0] + am[1] * ab[1] + am[2] * ab[2]) / ab2;
                    if !(0.08..=0.92).contains(&t) {
                        continue;
                    }
                    let px_err = [am[0] - t * ab[0], am[1] - t * ab[1], am[2] - t * ab[2]];
                    let perp2 =
                        px_err[0] * px_err[0] + px_err[1] * px_err[1] + px_err[2] * px_err[2];
                    if perp2 <= 38.0 * 38.0
                        && de_table[m][a] < de_table[a][b] * 0.92
                        && de_table[m][b] < de_table[a][b] * 0.92
                    {
                        is_interp[m][a][b] = true;
                        is_interp[m][b][a] = true;
                    }
                }
            }
        }
        const AXES: [(isize, isize); 4] = [(1, 0), (0, 1), (1, 1), (1, -1)];
        for _ in 0..cfg.de_fringe_passes {
            let prev = labels.clone();
            for y in 0..height {
                for x in 0..width {
                    let i = y * width + x;
                    let Some(cur) = prev[i] else { continue };
                    let sample = |dx: isize, dy: isize| -> Option<usize> {
                        let nx = x as isize + dx;
                        let ny = y as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < width && (ny as usize) < height {
                            prev[ny as usize * width + nx as usize]
                        } else {
                            None
                        }
                    };
                    let mut snapped = None;
                    'axes: for &(ax, ay) in &AXES {
                        // Look up to 2px on each opposite side so 1-3px AA ribbons collapse cleanly.
                        let mut pos = None;
                        for step in 1..=2 {
                            if let Some(l) = sample(ax * step, ay * step)
                                && l != cur
                            {
                                pos = Some(l);
                                break;
                            }
                        }
                        let Some(la) = pos else { continue };
                        let mut neg = None;
                        for step in 1..=2 {
                            if let Some(l) = sample(-ax * step, -ay * step)
                                && l != cur
                            {
                                neg = Some(l);
                                break;
                            }
                        }
                        let Some(lb) = neg else { continue };
                        if la != lb && is_interp[cur][la][lb] {
                            let orig = [rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2]];
                            let da = rgb_dist(orig, centers[la]);
                            let db = rgb_dist(orig, centers[lb]);
                            snapped = Some(if da <= db { la } else { lb });
                            break 'axes;
                        }
                    }
                    if let Some(new_l) = snapped {
                        labels[i] = Some(new_l);
                    }
                }
            }
        }
    }
    // Absorb razor-thin (< ~1.1 mm wide) color cracks and jagged peninsulas
    // into their surrounding foreground color via a circular-disk majority
    // filter. Because only foreground pixels are updated and every foreground
    // pixel keeps a valid label, no fabric gaps can ever be introduced.
    if cfg.disk_radius > 0 {
        let radius = cfg.disk_radius.clamp(1, 3);
        let r2 = radius * radius;
        let mut offsets = Vec::new();
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy <= r2 {
                    offsets.push((dx, dy));
                }
            }
        }
        for _ in 0..2 {
            let prev = labels.clone();
            for y in 0..height {
                for x in 0..width {
                    let i = y * width + x;
                    if !foreground[i] {
                        continue;
                    }
                    let mut counts = [0u16; 16];
                    let mut total = 0u16;
                    for &(dx, dy) in &offsets {
                        let nx = x as isize + dx;
                        let ny = y as isize + dy;
                        if nx >= 0
                            && ny >= 0
                            && (nx as usize) < width
                            && (ny as usize) < height
                            && let Some(l) = prev[ny as usize * width + nx as usize]
                        {
                            counts[l] += 1;
                            total += 1;
                        }
                    }
                    let cur = prev[i].unwrap_or(0);
                    let mut best_l = cur;
                    let mut best_c = counts[cur];
                    for (l, &c) in counts[..num_colors].iter().enumerate() {
                        if c > best_c {
                            best_c = c;
                            best_l = l;
                        }
                    }
                    // Switch only on a clear majority inside the disk so smooth
                    // two-color boundaries stay crisp while thin slivers dissolve.
                    // In contrast-aware mode, protect high-contrast details (such as
                    // fine white veins) from disk erosion.
                    let contrast_protected = cfg.protect_high_contrast_in_disk
                        && best_l != cur
                        && de_table[cur][best_l] >= cfg.contrast_delta_e;
                    if best_l != cur && !contrast_protected && best_c * 2 > total {
                        labels[i] = Some(best_l);
                    }
                }
            }
        }
    }
    // Merge small connected islands into a larger neighboring component. A
    // component graph avoids label swaps: every merge strictly grows its
    // destination, and every foreground pixel keeps an owner.
    let hard_min = cfg.hard_min_px.max(16);
    let soft_min = cfg.soft_min_px.max(hard_min);
    let total_fg_px = foreground.iter().filter(|&&f| f).count().max(1);
    // Narrow-sliver merging is strictly for small/medium transition ribbons,
    // never for major structural color zones (e.g. a leaf's outer border).
    let max_sliver_px = (soft_min * 3).min(total_fg_px / 30);
    for _ in 0..24 {
        let snapshot = labels.clone();
        let mut component_of = vec![usize::MAX; n];
        let mut components: Vec<Vec<usize>> = Vec::new();
        let mut component_labels = Vec::new();
        for start in 0..n {
            let Some(label) = snapshot[start] else {
                continue;
            };
            if component_of[start] != usize::MAX {
                continue;
            }
            let id = components.len();
            let mut pixels = Vec::new();
            let mut todo = vec![start];
            component_of[start] = id;
            while let Some(i) = todo.pop() {
                pixels.push(i);
                let x = i % width;
                let y = i / width;
                for j in [
                    i.checked_sub(1).filter(|_| x > 0),
                    i.checked_add(1).filter(|_| x + 1 < width),
                    i.checked_sub(width).filter(|_| y > 0),
                    i.checked_add(width).filter(|_| y + 1 < height),
                ]
                .into_iter()
                .flatten()
                {
                    if snapshot[j] == Some(label) && component_of[j] == usize::MAX {
                        component_of[j] = id;
                        todo.push(j);
                    }
                }
            }
            components.push(pixels);
            component_labels.push(label);
        }
        let mut adjacency = vec![BTreeMap::<usize, usize>::new(); components.len()];
        let mut perimeters = vec![0usize; components.len()];
        for i in 0..n {
            let a = component_of[i];
            if a == usize::MAX {
                continue;
            }
            let x = i % width;
            let y = i / width;
            // Count 4-connected perimeter edges for mean-width estimation (2 * area / perimeter).
            if x == 0 || component_of[i - 1] != a {
                perimeters[a] += 1;
            }
            if x + 1 == width || component_of[i + 1] != a {
                perimeters[a] += 1;
            }
            if y == 0 || component_of[i - width] != a {
                perimeters[a] += 1;
            }
            if y + 1 == height || component_of[i + width] != a {
                perimeters[a] += 1;
            }
            for j in [
                i.checked_add(1).filter(|_| x + 1 < width),
                i.checked_add(width).filter(|_| y + 1 < height),
            ]
            .into_iter()
            .flatten()
            {
                let b = component_of[j];
                if b != usize::MAX && a != b {
                    *adjacency[a].entry(b).or_default() += 1;
                    *adjacency[b].entry(a).or_default() += 1;
                }
            }
        }
        let mut parent: Vec<usize> = (0..components.len()).collect();
        let mut sizes: Vec<usize> = components.iter().map(Vec::len).collect();
        fn root(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                let p = parent[i];
                parent[i] = parent[p];
                i = parent[i];
            }
            i
        }
        let mut order: Vec<usize> = (0..components.len()).collect();
        order.sort_by_key(|&i| (sizes[i], i));
        let mut merged = false;
        for id in order {
            let src = root(&mut parent, id);
            // Compute minimum perceptual contrast against adjacent foreground components.
            let src_label = component_labels[src];
            let min_neighbor_de = adjacency[id]
                .keys()
                .map(|&nb| {
                    let nb_label = component_labels[root(&mut parent, nb)];
                    de_table[src_label][nb_label]
                })
                .fold(f64::INFINITY, f64::min);
            let mean_width_px = 2.0 * components[id].len() as f64 / perimeters[id].max(1) as f64;
            let low_contrast = min_neighbor_de < cfg.contrast_delta_e;
            let should_merge = sizes[src] < hard_min
                || (low_contrast
                    && (sizes[src] < soft_min
                        || (cfg.narrow_sliver_px > 0.0
                            && sizes[src] < max_sliver_px
                            && mean_width_px < cfg.narrow_sliver_px)));
            if !should_merge {
                continue;
            }
            if cfg.color_aware_merge {
                let perim = perimeters[id].max(1) as f64;
                let mut best: Option<(f64, usize, usize)> = None;
                for (&neighbor, &shared) in &adjacency[id] {
                    let dst = root(&mut parent, neighbor);
                    if src == dst
                        || sizes[dst] < sizes[src]
                        || (sizes[dst] == sizes[src] && dst > src)
                    {
                        continue;
                    }
                    let de = de_table[src_label][component_labels[dst]];
                    let contact_ratio = shared as f64 / perim;
                    let cost = de - 10.0 * contact_ratio;
                    let better = match best {
                        None => true,
                        Some((best_cost, best_size, best_dst)) => {
                            cost < best_cost - 1e-6
                                || ((cost - best_cost).abs() <= 1e-6
                                    && (sizes[dst] > best_size
                                        || (sizes[dst] == best_size && dst < best_dst)))
                        }
                    };
                    if better {
                        best = Some((cost, sizes[dst], dst));
                    }
                }
                if let Some((_, _, dst)) = best {
                    parent[src] = dst;
                    sizes[dst] += sizes[src];
                    merged = true;
                }
            } else {
                let mut best = None;
                for (&neighbor, &shared) in &adjacency[id] {
                    let dst = root(&mut parent, neighbor);
                    if src == dst
                        || sizes[dst] < sizes[src]
                        || (sizes[dst] == sizes[src] && dst > src)
                    {
                        continue;
                    }
                    let key = (sizes[dst], shared, std::cmp::Reverse(dst));
                    if best.as_ref().is_none_or(|(k, _)| key > *k) {
                        best = Some((key, dst));
                    }
                }
                if let Some((_, dst)) = best {
                    parent[src] = dst;
                    sizes[dst] += sizes[src];
                    merged = true;
                }
            }
        }
        if !merged {
            break;
        }
        for (id, pixels) in components.iter().enumerate() {
            let dst = root(&mut parent, id);
            for &i in pixels {
                labels[i] = Some(component_labels[dst]);
            }
        }
    }
    DigitizedImage::from_labels(width, height, &labels, &centers)
}

fn rgb_dist(a: [u8; 3], b: [u8; 3]) -> u32 {
    (0..3)
        .map(|i| (a[i] as i32 - b[i] as i32).unsigned_abs().pow(2))
        .sum()
}
/// Fast redmean perceptual RGB distance squared (closer to human vision than raw RGB
/// while remaining integer-fast for per-pixel k-means assignment).
fn perceptual_rgb_dist(a: [u8; 3], b: [u8; 3]) -> u64 {
    let rmean = ((a[0] as i64) + (b[0] as i64)) / 2;
    let dr = (a[0] as i64) - (b[0] as i64);
    let dg = (a[1] as i64) - (b[1] as i64);
    let db = (a[2] as i64) - (b[2] as i64);
    let wr = ((512 + rmean) * dr * dr) >> 8;
    let wg = 4 * dg * dg;
    let wb = ((767 - rmean) * db * db) >> 8;
    (wr + wg + wb) as u64
}
fn nearest_perceptual_rgb(p: [u8; 3], cs: &[[u8; 3]]) -> usize {
    cs.iter()
        .enumerate()
        .min_by_key(|(_, c)| perceptual_rgb_dist(p, **c))
        .map(|(i, _)| i)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_map_keeps_enclosed_openings_and_emits_editable_compound_paths() {
        let labels = [
            None,
            None,
            None,
            None,
            None,
            None,
            Some(0),
            Some(0),
            Some(0),
            None,
            None,
            Some(0),
            None,
            Some(0),
            None,
            None,
            Some(0),
            Some(0),
            Some(0),
            None,
            None,
            None,
            None,
            None,
            None,
        ];
        let map = DigitizedImage::from_labels(5, 5, &labels, &[[80, 120, 40]]).unwrap();
        assert_eq!(map.regions().len(), 1);
        assert!(map.region_at(2, 2).is_none());
        let svg = map.to_svg_with_colors(40.0, &[[20, 30, 40]]);
        assert!(svg.contains("id=\"region_0_t=141e28\""));
        assert!(svg.contains("data-source=\"#507828\""));
        assert!(svg.contains("fill=\"#507828\""));
        assert!(svg.contains("fill-rule=\"evenodd\""));
        let doc = crate::document::Document::from_svg(&svg, "regions", None).unwrap();
        assert_eq!(doc.shapes[0].params.thread, Some([20, 30, 40]));
    }

    #[test]
    fn contour_digitizing_keeps_the_notch_and_hole_and_adds_editable_satins() {
        use crate::geom::{FillRule, P, point_inside};
        use crate::params::Kind;
        let (w, h) = (96, 80);
        let colors = [[54, 108, 66], [113, 171, 82]];
        let mut labels = vec![None; w * h];
        let mut rgba = vec![0; w * h * 4];
        for y in 5..75 {
            for x in 5..91 {
                if (x < 17 && (30..46).contains(&y))
                    || ((65..82).contains(&x) && (27..48).contains(&y))
                {
                    continue;
                }
                let c = usize::from(x >= 50);
                let p = y * w + x;
                labels[p] = Some(c);
                let [r, g, b] = colors[c];
                rgba[4 * p..4 * p + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
        let image = DigitizedImage::from_labels(w, h, &labels, &colors).unwrap();
        let axis = [[31.0, 10.0], [34.0, 36.0], [30.0, 70.0]];
        let advice = stitching::advise(&image, &rgba, None, Some(&axis), &colors, 0.25, true);
        assert_eq!(advice.borders.len(), 2, "one outer edge and one hole edge");
        let inside = |x, y| {
            advice
                .borders
                .iter()
                .filter(|border| {
                    point_inside(
                        std::slice::from_ref(&border.points),
                        FillRule::EvenOdd,
                        P::new(x, y),
                    )
                })
                .count()
                % 2
                != 0
        };
        assert!(!inside(10.0, 38.0));
        assert!(!inside(72.0, 35.0));
        assert!(inside(30.0, 35.0));
        let svg = image.stitch_svg(24.0, &colors, &advice);
        let doc = crate::document::Document::from_svg(&svg, "contour", None).unwrap();
        assert_eq!(doc.shapes.len(), 5);
        assert!(
            doc.shapes[..2]
                .iter()
                .all(|s| s.params.kind == Some(Kind::Contour))
        );
        assert!(
            doc.shapes[2..]
                .iter()
                .all(|s| s.params.kind == Some(Kind::Satin))
        );
        let plan = doc.plan();
        assert!(plan.stitch_count() > 200);
    }

    #[test]
    fn raster_segmentation_assigns_every_opaque_foreground_pixel() {
        let rgba = (0..9)
            .flat_map(|y| {
                (0..9).flat_map(move |x| {
                    if (2..7).contains(&x) && (2..7).contains(&y) {
                        if (x, y) == (4, 4) {
                            [245, 245, 240, 255]
                        } else {
                            [30, 120, 50, 255]
                        }
                    } else {
                        [250, 250, 248, 255]
                    }
                })
            })
            .collect::<Vec<_>>();
        let map = from_rgba(9, 9, &rgba, 3).unwrap();
        assert!(map.region_at(3, 3).is_some());
        // The enclosed near-background highlight is not connected to the border flood.
        assert!(map.region_at(4, 4).is_some());
        assert!(map.region_at(0, 0).is_none());
        let assigned: usize = map.regions().iter().map(|r| r.pixel_count).sum();
        assert_eq!(assigned, 25);
    }

    #[test]
    fn alpha_mask_keeps_near_white_regions_and_enclosed_holes() {
        let mut rgba = vec![0u8; 48 * 36 * 4];
        for y in 5..31 {
            for x in 8..47 {
                let i = (y * 48 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[35, 100, 48, 255]);
            }
        }
        for x in 9..47 {
            let i = (20 * 48 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[227, 240, 222, 255]);
        }
        let hole = (20 * 48 + 24) * 4;
        rgba[hole..hole + 4].copy_from_slice(&[0, 0, 0, 0]);
        let map = from_rgba(48, 36, &rgba, 4).unwrap();
        assert!(map.region_at(0, 0).is_none());
        assert!(map.region_at(24, 20).is_none());
        assert!(map.region_at(43, 20).is_some());
        assert!(map.region_at(14, 25).is_some());
    }

    #[test]
    fn opaque_background_flood_follows_a_cutout_open_to_the_edge() {
        let rgba = (0..12)
            .flat_map(|y| {
                (0..12).flat_map(move |x| {
                    if (x, y) == (2, 5) {
                        // A gray pixel at the entrance represents the shadow
                        // between two closely spaced edges.
                        [214, 214, 212, 255]
                    } else if (2..10).contains(&x) && (2..10).contains(&y) && !(x < 6 && y == 5) {
                        [30, 100, 45, 255]
                    } else {
                        [250, 250, 248, 255]
                    }
                })
            })
            .collect::<Vec<_>>();
        let map = from_rgba(12, 12, &rgba, 3).unwrap();
        assert!(map.region_at(2, 5).is_none());
        assert!(map.region_at(4, 5).is_none());
        assert!(map.region_at(8, 5).is_some());
    }

    #[test]
    fn slit_extension_preserves_saturated_highlights_next_to_notch() {
        let (w, h) = (40, 40);
        let mut rgba = vec![255u8; w * h * 4];
        for y in 6..34 {
            for x in 6..34 {
                let i = (y * w + x) * 4;
                // Dark green leaf body.
                rgba[i..i + 4].copy_from_slice(&[15, 70, 30, 255]);
            }
        }
        // Open white notch on the left side at y=16..20, x=6..20.
        for y in 16..20 {
            for x in 6..20 {
                let i = (y * w + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        // Saturated bright-green leaf highlight touching the notch bottom
        // (flanked by dark green on left and right, NOT a background slit).
        for y in 20..27 {
            for x in 14..18 {
                let i = (y * w + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[198, 246, 131, 255]);
            }
        }
        let map = from_rgba(w, h, &rgba, 3).unwrap();
        assert!(map.region_at(12, 18).is_none(), "open notch stays background");
        assert!(
            map.region_at(16, 23).is_some(),
            "saturated green highlight must not be eaten as a background slit"
        );
    }
}
