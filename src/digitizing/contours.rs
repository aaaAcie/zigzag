//! Extract stitchable borders from the union of foreground pixels.
use super::DigitizedImage;
use crate::boolean;
use crate::geom::{FillRule, P, Polyline, polyline_length, resample_keep_corners};
use std::collections::BTreeMap;
use std::fmt::Write as _;

type Corner = (usize, usize);
pub(super) type Edge = (Corner, Corner);

pub(super) fn rings(edges: Vec<Edge>) -> Vec<Polyline> {
    let mut starts = BTreeMap::<Corner, Vec<Corner>>::new();
    for (a, b) in edges {
        starts.entry(a).or_default().push(b);
    }
    let mut rings = Vec::new();
    while let Some((&start, _)) = starts.iter().next() {
        let mut loop_points = Vec::new();
        let mut at = start;
        while let Some(next) = starts.get_mut(&at) {
            loop_points.push(P::new(at.0 as f64, at.1 as f64));
            let b = next.pop().expect("remaining boundary edge");
            if next.is_empty() {
                starts.remove(&at);
            }
            if b == start {
                rings.push(loop_points);
                break;
            }
            at = b;
        }
    }
    rings
}

pub(super) fn write_ring(d: &mut String, ring: &[P]) {
    for (i, p) in ring.iter().enumerate() {
        // Preserve the original integral coordinates on raster region paths.
        let command = if i == 0 { 'M' } else { 'L' };
        let x = (p.x * 100.0).round() / 100.0;
        let y = (p.y * 100.0).round() / 100.0;
        write!(d, "{command}{x} {y} ").unwrap();
    }
    d.push_str("Z ");
}

pub(super) struct Border {
    pub points: Polyline,
    pub color: [u8; 3],
    pub width: f64,
}

pub(super) fn borders(image: &DigitizedImage, mapped: &[[u8; 3]], mm: f64) -> Vec<Border> {
    let (w, h) = image.size();
    let foreground = |x, y| image.region_at(x, y).is_some();
    let mut edges = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if !foreground(x, y) {
                continue;
            }
            if y == 0 || !foreground(x, y - 1) {
                edges.push(((x, y), (x + 1, y)));
            }
            if x == w - 1 || !foreground(x + 1, y) {
                edges.push(((x + 1, y), (x + 1, y + 1)));
            }
            if y == h - 1 || !foreground(x, y + 1) {
                edges.push(((x + 1, y + 1), (x, y + 1)));
            }
            if x == 0 || !foreground(x - 1, y) {
                edges.push(((x, y + 1), (x, y)));
            }
        }
    }

    const WIDTH: f64 = 1.15;
    // With the rails on the fabric side of the silhouette, both the outer
    // boundary and the edge of a hole receive satin over the existing fill.
    // Do NOT apply a morphological closing (outward then inward offset) here,
    // because outward offsetting bridges and seals narrow leaf notches.
    let silhouette = boolean::simplify_rings(&rings(edges), (0.20 / mm).min(0.9));
    let inset = boolean::offset(&silhouette, FillRule::EvenOdd, -0.55 / mm);
    boolean::simplify_rings(&inset, 0.16 / mm)
        .into_iter()
        .filter_map(|mut points| {
            points.push(points[0]);
            if polyline_length(&points) * mm < 10.0 || boolean::ring_area(&points) * mm * mm < 5.0 {
                return None;
            }
            let mut samples = resample_keep_corners(&points, 0.50 / mm);
            samples.pop();
            let n = samples.len();
            if n < 3 {
                return None;
            }
            // Taubin smoothing (alternating +lambda / -mu) flattens local pixel
            // bumps and wavy edges into a silky-smooth border without shrinking
            // or bridging narrow cutouts shut.
            let mut smoothed = samples;
            for _ in 0..24 {
                for factor in [0.5_f64, -0.52_f64] {
                    let prev = smoothed.clone();
                    for i in 0..n {
                        let avg = (prev[(i + n - 1) % n] + prev[(i + 1) % n]) * 0.5;
                        smoothed[i] = prev[i] + (avg - prev[i]) * factor;
                    }
                }
            }
            let mut weights = BTreeMap::<[u8; 3], f64>::new();
            for i in 0..n {
                let p = smoothed[i];
                if p.x >= 0.0
                    && p.y >= 0.0
                    && let Some(region) = image.region_at(p.x as usize, p.y as usize)
                {
                    let color = mapped
                        .get(region.id.0)
                        .copied()
                        .unwrap_or(region.source_color);
                    *weights.entry(color).or_default() += p.dist(smoothed[(i + 1) % n]);
                }
            }
            let (color, _) = weights.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
            Some(Border {
                points: smoothed,
                color,
                width: WIDTH,
            })
        })
        .collect()
}
