//! Source-space guidance for region tracing. These paths describe an image,
//! so they are reviewed separately from the objects that will be sewn.

use super::DigitizedImage;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fmt::Write as _;

type Point = [f64; 2];

#[derive(Debug)]
pub struct MaskEdit {
    keep: bool,
    polygon: Vec<Point>,
}

impl MaskEdit {
    pub(crate) fn apply(&self, mask: &mut [bool], width: usize, height: usize) {
        let bounds = |axis: usize, limit: usize| {
            let min = self
                .polygon
                .iter()
                .map(|p| p[axis])
                .fold(f64::INFINITY, f64::min);
            let max = self.polygon.iter().map(|p| p[axis]).fold(0.0, f64::max);
            min.floor() as usize..(max.ceil() as usize).min(limit)
        };
        for y in bounds(1, height) {
            for x in bounds(0, width) {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let mut inside = false;
                let mut a = *self.polygon.last().expect("validated polygon");
                for &b in &self.polygon {
                    if (a[1] > p[1]) != (b[1] > p[1]) {
                        let crossing = a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                        inside ^= p[0] < crossing;
                    }
                    a = b;
                }
                if inside {
                    mask[y * width + x] = self.keep;
                }
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct Guides {
    pub mask_edits: Vec<MaskEdit>,
    main_vein: Option<Vec<Point>>,
}

impl Guides {
    /// All coordinates refer to the decoded tracing image, with origin at its
    /// top left. A size check prevents using a guide on a differently sized image.
    pub fn from_json(data: &[u8], size: (u32, u32)) -> Result<Self> {
        let root: Value = serde_json::from_slice(data)?;
        ensure!(
            root["image_size"] == json!([size.0, size.1]),
            "guide image_size must match decoded image ({} × {})",
            size.0,
            size.1
        );
        let points = |value: &Value, min: usize| -> Result<Vec<Point>> {
            let pairs = value
                .as_array()
                .context("expected an array of [x, y] coordinates")?;
            ensure!(pairs.len() >= min, "expected at least {min} coordinates");
            pairs
                .iter()
                .map(|v| {
                    let pair = v
                        .as_array()
                        .filter(|p| p.len() == 2)
                        .context("expected [x, y]")?;
                    let x = pair[0].as_f64().context("invalid x coordinate")?;
                    let y = pair[1].as_f64().context("invalid y coordinate")?;
                    ensure!(
                        (0.0..=f64::from(size.0)).contains(&x)
                            && (0.0..=f64::from(size.1)).contains(&y),
                        "guide point outside the image"
                    );
                    Ok([x, y])
                })
                .collect()
        };
        let mut mask_edits = Vec::new();
        if let Some(edits) = root.get("mask_edits") {
            for edit in edits.as_array().context("mask_edits must be an array")? {
                let keep = match edit["action"].as_str() {
                    Some("keep") => true,
                    Some("cutout") => false,
                    _ => bail!("mask action must be keep or cutout"),
                };
                mask_edits.push(MaskEdit {
                    keep,
                    polygon: points(&edit["polygon"], 3)?,
                });
            }
        }
        let main_vein = root
            .get("main_vein")
            .filter(|v| !v.is_null())
            .map(|v| points(v, 2))
            .transpose()?;
        if let Some(vein) = &main_vein {
            ensure!(
                vein.windows(2).any(|p| p[0] != p[1]),
                "main_vein needs distinct points"
            );
        }
        Ok(Self {
            mask_edits,
            main_vein,
        })
    }

    /// Propose a longitudinal ridge from the source image and foreground.
    /// An explicit guide takes precedence when one was provided.
    pub fn with_axis(mut self, image: &DigitizedImage, rgba: &[u8]) -> Self {
        let (w, h) = image.size();
        if self.main_vein.is_none()
            && w.checked_mul(h).and_then(|n| n.checked_mul(4)) == Some(rgba.len())
        {
            self.main_vein = super::axis::propose(image, rgba);
        }
        self
    }

    pub(super) fn axis(&self) -> Option<&[Point]> {
        self.main_vein.as_deref()
    }

    pub fn to_json(&self, size: (u32, u32)) -> Result<String> {
        let edits: Vec<_> = self
            .mask_edits
            .iter()
            .map(|edit| {
                json!({
                    "action": if edit.keep { "keep" } else { "cutout" },
                    "polygon": edit.polygon,
                })
            })
            .collect();
        Ok(serde_json::to_string_pretty(&json!({
            "image_size": [size.0, size.1],
            "mask_edits": edits,
            "main_vein": self.main_vein,
        }))?)
    }

    /// Inspection PNG on top of the decoded source. Aqua denotes accepted
    /// coverage, magenta denotes a manual cutout, and yellow denotes direction.
    pub fn overlay_png(
        &self,
        image: &DigitizedImage,
        rgba: &[u8],
        directions: bool,
    ) -> Result<Vec<u8>> {
        use resvg::tiny_skia::{Color, Pixmap};
        let (w, h) = image.size();
        ensure!(
            w.checked_mul(h).and_then(|n| n.checked_mul(4)) == Some(rgba.len()),
            "guide preview does not match image dimensions"
        );
        let mut pixels = Pixmap::new(w as u32, h as u32).context("allocating guide preview")?;
        for (i, (pixel, p)) in pixels
            .pixels_mut()
            .iter_mut()
            .zip(rgba.chunks_exact(4))
            .enumerate()
        {
            let alpha = f64::from(p[3]) / 255.0;
            let mut rgb = [0u8; 3];
            let covered = image.region_at(i % w, i / w).is_some();
            for c in 0..3 {
                let source = f64::from(p[c]) * alpha + 255.0 * (1.0 - alpha);
                rgb[c] = if !directions && covered {
                    (source * 0.70 + [0.0, 210.0, 220.0][c] * 0.30).round() as u8
                } else {
                    source.round() as u8
                };
            }
            *pixel = Color::from_rgba8(rgb[0], rgb[1], rgb[2], 255)
                .premultiply()
                .to_color_u8();
        }
        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">"#
        );
        if directions {
            let scale = (w.min(h) as f64 / 440.0).max(0.15);
            draw_directions(
                &mut svg,
                image,
                rgba,
                self.main_vein.as_deref().unwrap_or_default(),
                scale,
            );
            if let Some(vein) = &self.main_vein {
                let points = point_list(vein);
                let width = 3.0 * scale;
                write!(svg, r##"<polyline points="{points}" fill="none" stroke="black" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round"/><polyline points="{points}" fill="none" stroke="#{color}" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round"/>"##, width * 1.7, color = "6effff").unwrap();
                for &[x, y] in vein {
                    write!(svg, r##"<circle cx="{x}" cy="{y}" r="{}" fill="#6effff" stroke="#05272b" stroke-width="{scale}"/>"##, 3.0 * scale).unwrap();
                }
            }
        } else {
            for edit in &self.mask_edits {
                let color = if edit.keep { "00e8b5" } else { "ff57bf" };
                let points = point_list(&edit.polygon);
                let stroke = (w.min(h) as f64 / 280.0).max(0.7);
                write!(svg, r##"<polygon points="{points}" fill="none" stroke="#{color}" stroke-width="{stroke}"/>"##).unwrap();
            }
        }
        svg.push_str("</svg>\n");
        let tree = usvg::Tree::from_str(&svg, &usvg::Options::default())?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::identity(),
            &mut pixels.as_mut(),
        );
        Ok(pixels.encode_png()?)
    }
}

fn point_list(points: &[Point]) -> String {
    points
        .iter()
        .map(|&[x, y]| format!("{x:.2},{y:.2}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Copy)]
pub(super) struct DirectionSample {
    pub x: usize,
    pub y: usize,
    pub radians: f64,
    pub confidence: f64,
}

pub(super) fn directions(image: &DigitizedImage, rgba: &[u8], step: usize) -> Vec<DirectionSample> {
    let (w, h) = image.size();
    let scale = (w.min(h) as f64 / 440.0).max(0.15);
    let mut samples = Vec::new();
    let radius = (7.0 * scale).round().max(2.0) as usize;
    let luminance = |x: usize, y: usize| {
        let p = &rgba[(y * w + x) * 4..];
        0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
    };
    for y in (step / 2..h).step_by(step) {
        for x in (step / 2..w).step_by(step) {
            if image.region_at(x, y).is_none() {
                continue;
            }
            // Gradient covariance favors directions supported by the source
            // texture. Ignore silhouette edges and ambiguous/isotropic texture.
            let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
            for sy in (y.saturating_sub(radius).max(1)..(y + radius + 1).min(h.saturating_sub(1)))
                .step_by(2)
            {
                for sx in (x.saturating_sub(radius).max(1)
                    ..(x + radius + 1).min(w.saturating_sub(1)))
                    .step_by(2)
                {
                    if [(sx - 1, sy), (sx + 1, sy), (sx, sy - 1), (sx, sy + 1)]
                        .iter()
                        .any(|&(x, y)| image.region_at(x, y).is_none())
                    {
                        continue;
                    }
                    let gx = luminance(sx + 1, sy) - luminance(sx - 1, sy);
                    let gy = luminance(sx, sy + 1) - luminance(sx, sy - 1);
                    xx += gx * gx;
                    yy += gy * gy;
                    xy += gx * gy;
                }
            }
            let energy = xx + yy;
            if energy < 100.0 || (xx - yy).hypot(2.0 * xy) < 0.22 * energy {
                continue;
            }
            let direction = 0.5 * (2.0 * xy).atan2(xx - yy) + std::f64::consts::FRAC_PI_2;
            samples.push(DirectionSample {
                x,
                y,
                radians: direction,
                confidence: (xx - yy).hypot(2.0 * xy) / energy,
            });
        }
    }
    samples
}

fn draw_directions(
    svg: &mut String,
    image: &DigitizedImage,
    rgba: &[u8],
    vein: &[Point],
    scale: f64,
) {
    let step = (24.0 * scale).round().max(4.0) as usize;
    for sample in directions(image, rgba, step) {
        let x = sample.x;
        let y = sample.y;
        let direction = sample.radians;
        let p = [x as f64, y as f64];
        let mut distance = f64::INFINITY;
        for segment in vein.windows(2) {
            let a = segment[0];
            let b = segment[1];
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let length = dx.hypot(dy);
            if length > 0.0 {
                let t =
                    (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length.powi(2)).clamp(0.0, 1.0);
                distance = distance.min((p[0] - a[0] - dx * t).hypot(p[1] - a[1] - dy * t));
            }
        }
        if distance < 11.0 * scale {
            continue;
        }
        let half = 6.0 * scale;
        let dx = direction.cos() * half;
        let dy = direction.sin() * half;
        let (x1, y1, x2, y2) = (p[0] - dx, p[1] - dy, p[0] + dx, p[1] + dy);
        if [(x1, y1), (x2, y2)]
            .iter()
            .any(|&(x, y)| x < 0.0 || y < 0.0 || image.region_at(x as usize, y as usize).is_none())
        {
            continue;
        }
        write!(svg, r##"<path d="M{x1:.2} {y1:.2}L{x2:.2} {y2:.2}" stroke="#15180a" stroke-width="{}" stroke-linecap="round"/><path d="M{x1:.2} {y1:.2}L{x2:.2} {y2:.2}" stroke="#ffdb56" stroke-width="{}" stroke-linecap="round"/>"##, 3.4 * scale, 1.8 * scale).unwrap();
    }
}
