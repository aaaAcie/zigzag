//! Translate image evidence into editable stitch settings.
use super::{DigitizedImage, contours, guides};
use crate::params::{Kind, Params};

#[derive(Default)]
pub(super) struct Advice {
    pub regions: Vec<Params>,
    pub axis: Option<AxisStitch>,
    pub borders: Vec<contours::Border>,
    pub texture_guided: bool,
}

pub(super) struct AxisStitch {
    pub points: Vec<[f64; 2]>,
    pub color: [u8; 3],
    pub width: Option<f64>,
}

#[derive(Default)]
struct RegionStats {
    x: f64,
    y: f64,
    xx: f64,
    yy: f64,
    xy: f64,
    direction: [f64; 2],
    weight: f64,
}

impl RegionStats {
    fn widths(&self, n: f64, mm: f64) -> (f64, f64) {
        let xx = self.xx / n - (self.x / n).powi(2);
        let yy = self.yy / n - (self.y / n).powi(2);
        let xy = self.xy / n - self.x * self.y / n.powi(2);
        let difference = (xx - yy).hypot(2.0 * xy);
        // Variance of a uniform interval of width w is w²/12.
        let width = |variance: f64| ((variance.max(0.0) + 1.0 / 12.0) * 12.0).sqrt() * mm;
        (
            width((xx + yy + difference) / 2.0),
            width((xx + yy - difference) / 2.0),
        )
    }
}

pub(super) fn advise(
    image: &DigitizedImage,
    rgba: &[u8],
    texture_rgba: Option<&[u8]>,
    axis: Option<&[[f64; 2]]>,
    mapped: &[[u8; 3]],
    mm: f64,
    contour: bool,
) -> Advice {
    let (w, h) = image.size();
    let fg: Vec<bool> = image.owners.iter().map(Option::is_some).collect();
    let tex_etf = texture_rgba.map(|tex| {
        super::field::OrientationField::from_rgba_with_texture(
            rgba,
            Some(tex),
            &fg,
            w,
            h,
            (1.0 / mm).max(0.1),
        )
    });
    let texture_guided = tex_etf
        .as_ref()
        .is_some_and(super::field::OrientationField::has_strong_texture);
    let region_tex_angles = if texture_guided {
        tex_etf
            .as_ref()
            .map(|etf| etf.region_texture_angles(&image.owners, image.regions().len()))
    } else {
        None
    };

    let mut stats: Vec<_> = image
        .regions()
        .iter()
        .map(|_| RegionStats::default())
        .collect();
    for (i, owner) in image.owners.iter().enumerate() {
        if let Some(id) = owner {
            let s = &mut stats[id.0];
            let x = (i % w) as f64;
            let y = (i / w) as f64;
            s.x += x;
            s.y += y;
            s.xx += x * x;
            s.yy += y * y;
            s.xy += x * y;
        }
    }

    let step = (w.min(h) / 110).max(2);
    let dir_rgba = texture_rgba.unwrap_or(rgba);
    for sample in guides::directions(image, dir_rgba, step) {
        if let Some(region) = image.region_at(sample.x, sample.y) {
            let s = &mut stats[region.id.0];
            let (sin, cos) = (2.0 * sample.radians).sin_cos();
            s.direction[0] += cos * sample.confidence;
            s.direction[1] += sin * sample.confidence;
            s.weight += sample.confidence;
        }
    }
    // Count boundary rings per region (1 outer + holes) so heavily perforated
    // regions stay on directional tatami instead of losing coverage in contour.
    let mut region_edges = vec![Vec::<contours::Edge>::new(); image.regions().len()];
    if contour {
        for y in 0..h {
            for x in 0..w {
                let Some(id) = image.owners[y * w + x] else {
                    continue;
                };
                let same = |xx: usize, yy: usize| image.owners[yy * w + xx] == Some(id);
                let e = &mut region_edges[id.0];
                if y == 0 || !same(x, y - 1) {
                    e.push(((x, y), (x + 1, y)));
                }
                if x + 1 == w || !same(x + 1, y) {
                    e.push(((x + 1, y), (x + 1, y + 1)));
                }
                if y + 1 == h || !same(x, y + 1) {
                    e.push(((x + 1, y + 1), (x, y + 1)));
                }
                if x == 0 || !same(x - 1, y) {
                    e.push(((x, y + 1), (x, y)));
                }
            }
        }
    }
    let ring_counts: Vec<usize> = region_edges
        .into_iter()
        .map(|edges| if edges.is_empty() { 0 } else { contours::rings(edges).len() })
        .collect();

    // For multi-region artwork, keep top-layer stitch texture globally harmonious:
    // - Use one coherent fill family (tatami) instead of mixing sporadic contour
    //   patches beside parallel tatami rows.
    // - When a central axis is detected (e.g. leaf midrib), align all left-side
    //   regions to one smooth diagonal angle and right-side regions symmetrically;
    //   otherwise share one global dominant angle across the design.
    let multi_region = image.regions().len() > 4;
    let axis_frame = axis.filter(|a| a.len() >= 2).map(|a| {
        let p0 = a[0];
        let p1 = a[a.len() - 1];
        let dx = p1[0] - p0[0];
        let dy = p1[1] - p0[1];
        let len = dx.hypot(dy).max(1e-6);
        let ux = dx / len;
        let uy = dy / len;
        // Make axis vector point downward (+y) so left/right sides are consistent.
        let (ux, uy, p0) = if uy < 0.0 { (-ux, -uy, p1) } else { (ux, uy, p0) };
        let axis_deg = uy.atan2(ux).to_degrees();
        // Symmetric leaf-vein angles flowing outward and upward from the midrib.
        let left_angle = (((axis_deg + 50.0) / 5.0).round() * 5.0).rem_euclid(180.0);
        let right_angle = (((axis_deg - 50.0) / 5.0).round() * 5.0).rem_euclid(180.0);
        (p0, ux, uy, left_angle, right_angle)
    });
    let global_angle = {
        let mut gx = 0.0;
        let mut gy = 0.0;
        let mut gw = 0.0;
        for s in &stats {
            gx += s.direction[0];
            gy += s.direction[1];
            gw += s.weight;
        }
        if gw >= 4.0 && gx.hypot(gy) >= 0.20 * gw {
            ((0.5 * gy.atan2(gx).to_degrees() / 15.0).round() * 15.0).rem_euclid(180.0)
        } else {
            45.0
        }
    };

    let regions = image
        .regions()
        .iter()
        .zip(&stats)
        .enumerate()
        .map(|(idx, (region, s))| {
            let (length, width) = s.widths(region.pixel_count as f64, mm);
            let area = region.pixel_count as f64 * mm * mm;
            let packed = area / (length * width);
            // Keep flat or irregular regions as fills. Satin is reserved for
            // narrow, elongated, solid bands in simple artwork; on multi-region
            // artwork keep patches in coherent tatami so color chains stay intact.
            if !multi_region && (1.2..=3.5).contains(&width) && length >= 2.6 * width && packed >= 0.90 {
                return Params {
                    kind: Some(Kind::Satin),
                    ..Params::default()
                };
            }
            // Reserve contour fill for simple few-region artwork where every
            // main patch can share the same curved texture; on multi-region
            // artwork keep all patches in coherent tatami so the top surface
            // reads as one harmonious stitch texture.
            if contour
                && !multi_region
                && ring_counts[idx] <= 2
                && area >= 32.0
                && width >= 3.8
                && packed >= 0.62
            {
                return Params {
                    kind: Some(Kind::Contour),
                    spacing: Some(0.27),
                    len: Some(2.2),
                    ..Params::default()
                };
            }
            let angle = if let Some(Some((tex_ang, coh))) =
                region_tex_angles.as_ref().and_then(|v| v.get(idx))
                && *coh >= 0.30
            {
                Some(((tex_ang / 5.0).round() * 5.0).rem_euclid(180.0))
            } else if let Some((p0, ux, uy, left_angle, right_angle)) = axis_frame {
                let cx = s.x / region.pixel_count.max(1) as f64;
                let cy = s.y / region.pixel_count.max(1) as f64;
                // Cross product with downward axis vector: > 0 is left side (smaller x).
                let side = ux * (cy - p0[1]) - uy * (cx - p0[0]);
                Some(if side >= 0.0 { left_angle } else { right_angle })
            } else if multi_region {
                Some(global_angle)
            } else {
                let [x, y] = s.direction;
                (s.weight >= 2.0 && x.hypot(y) >= 0.27 * s.weight).then(|| {
                    ((0.5 * y.atan2(x).to_degrees() / 15.0).round() * 15.0).rem_euclid(180.0)
                })
            };
            Params {
                kind: Some(Kind::Fill),
                angle,
                // Only very tiny slivers lack room for an underlay pass; medium
                // patches keep underlay so fabric does not peek through.
                underlay: (area < 8.0 && width < 1.8).then_some(false),
                ..Params::default()
            }
        })
        .collect();

    let axis = axis.and_then(|axis| {
        contour
            .then(|| axis_stitch(image, rgba, axis, mapped, mm, Some(1.25)))
            .flatten()
            .or_else(|| axis_stitch(image, rgba, axis, mapped, mm, None))
    });
    let borders = if contour {
        contours::borders(image, mapped, mm)
    } else {
        Vec::new()
    };
    Advice {
        regions,
        axis,
        borders,
        texture_guided,
    }
}

fn on_foreground(image: &DigitizedImage, p: [f64; 2], radius: f64) -> bool {
    let inside =
        |x: f64, y: f64| x >= 0.0 && y >= 0.0 && image.region_at(x as usize, y as usize).is_some();
    inside(p[0], p[1])
        && (radius == 0.0
            || (0..8).all(|i| {
                let angle = f64::from(i) * std::f64::consts::FRAC_PI_4;
                inside(p[0] + radius * angle.cos(), p[1] + radius * angle.sin())
            }))
}

fn axis_stitch(
    image: &DigitizedImage,
    rgba: &[u8],
    axis: &[[f64; 2]],
    mapped: &[[u8; 3]],
    mm: f64,
    width: Option<f64>,
) -> Option<AxisStitch> {
    let radius = width.map_or(0.0, |w| w * 0.55 / mm);
    let (w, _) = image.size();
    let mut best = Vec::new();
    let mut section = Vec::new();
    let mut total: f64 = 0.0;
    for segment in axis.windows(2) {
        let [a, b] = [segment[0], segment[1]];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let distance = dx.hypot(dy);
        total += distance;
        let steps = (distance * 2.0).ceil().max(1.0) as usize;
        for i in 0..steps {
            let t = i as f64 / steps as f64;
            let p = [a[0] + t * dx, a[1] + t * dy];
            if on_foreground(image, p, radius) {
                section.push(p);
            } else {
                if section.len() > best.len() {
                    std::mem::swap(&mut best, &mut section);
                }
                section.clear();
            }
        }
    }
    if section.len() > best.len() {
        best = section;
    }
    if total * mm < 6.0 || (best.len() as f64) < 1.65 * total {
        return None;
    }

    // Match the visible axis to an existing thread. This avoids an extra
    // color spool and preserves the source tone as closely as the trace can.
    let mut sums = [0.0; 3];
    for &[x, y] in &best {
        let p = (y as usize * w + x as usize) * 4;
        for c in 0..3 {
            sums[c] += f64::from(rgba[p + c]);
        }
    }
    let color = sums.map(|v| (v / best.len() as f64).round() as u8);
    let color = mapped.iter().copied().min_by(|a, b| {
        crate::formats::perceptual_distance(color, *a)
            .total_cmp(&crate::formats::perceptual_distance(color, *b))
    })?;
    let points = simplify_axis(image, &best, 0.32 / mm, radius);
    Some(AxisStitch {
        points,
        color,
        width,
    })
}

/// Remove tiny turns without replacing a curved, interior path with a chord
/// across a cutout. The original endpoints always remain.
fn simplify_axis(
    image: &DigitizedImage,
    path: &[[f64; 2]],
    tolerance: f64,
    radius: f64,
) -> Vec<[f64; 2]> {
    let mut keep = vec![false; path.len()];
    keep[0] = true;
    keep[path.len() - 1] = true;
    let mut pending = vec![(0, path.len() - 1)];
    while let Some((first, last)) = pending.pop() {
        if last == first + 1 {
            continue;
        }
        let (a, b) = (path[first], path[last]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let length = dx.hypot(dy);
        let distance = |p: [f64; 2]| {
            if length == 0.0 {
                return (p[0] - a[0]).hypot(p[1] - a[1]);
            }
            let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length.powi(2)).clamp(0.0, 1.0);
            (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
        };
        let (index, farthest) = (first + 1..last)
            .map(|i| (i, distance(path[i])))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .expect("interval has interior points");
        let split = if farthest > tolerance {
            index
        } else {
            let samples = (length * 2.0).ceil().max(1.0) as usize;
            let stays_inside = (1..samples).all(|i| {
                let t = i as f64 / samples as f64;
                on_foreground(image, [a[0] + t * dx, a[1] + t * dy], radius)
            });
            if stays_inside {
                continue;
            }
            first + (last - first) / 2
        };
        keep[split] = true;
        pending.extend([(first, split), (split, last)]);
    }
    path.iter()
        .zip(keep)
        .filter_map(|(p, keep)| keep.then_some(*p))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opposing_textures_set_different_fill_angles() {
        let (w, h) = (96, 80);
        let colors = [[65, 135, 61], [118, 177, 73]];
        let mut labels = vec![None; w * h];
        let mut rgba = vec![0; w * h * 4];
        for y in 3..h - 3 {
            for x in 3..w - 3 {
                let left = x < w / 2;
                let i = y * w + x;
                labels[i] = Some(usize::from(!left));
                let band = if left { (x + y) % 10 } else { (w + y - x) % 10 };
                let tone = if band < 5 { 80 } else { 160 };
                rgba[i * 4..i * 4 + 4].copy_from_slice(&[tone, tone, tone, 255]);
            }
        }
        let image = DigitizedImage::from_labels(w, h, &labels, &colors).unwrap();
        let plan = advise(&image, &rgba, None, None, &colors, 0.20, false);
        assert_eq!(plan.regions[0].angle, Some(135.0));
        assert_eq!(plan.regions[1].angle, Some(45.0));
    }

    #[test]
    fn intact_axis_becomes_one_line_and_a_split_axis_stays_unsewn() {
        let (w, h) = (30, 100);
        let colors = [[80, 140, 70]];
        let labels = vec![Some(0); w * h];
        let rgba: Vec<_> = [80, 140, 70, 255].repeat(w * h);
        let image = DigitizedImage::from_labels(w, h, &labels, &colors).unwrap();
        let axis = [[15.5, 5.5], [15.5, 50.5], [15.5, 95.5]];
        let intact = axis_stitch(&image, &rgba, &axis, &colors, 0.2, None).unwrap();
        assert_eq!(intact.points.len(), 2);
        let mut split = labels;
        split[40 * w..60 * w].fill(None);
        let split = DigitizedImage::from_labels(w, h, &split, &colors).unwrap();
        assert!(axis_stitch(&split, &rgba, &axis, &colors, 0.2, None).is_none());
    }
}
