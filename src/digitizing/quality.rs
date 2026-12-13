//! Bounded trials of the existing planner settings for a traced image.
use super::DigitizedImage;
use crate::{checks, design::Design, document::Document, geom::P};
use anyhow::Result;

/// Choose a setting only when it reduces machine costs without increasing
/// visible travel, short cut sections, or moving a blend across exposed cloth.
/// Ordinary Connect remains off, so it cannot create a new visible bridge.
pub fn optimize_routes(svg: &str, image: &DigitizedImage) -> Result<String> {
    let mut document = Document::from_svg(svg, "directional trace", None)?;
    let baseline = document.plan();
    let exposure = visible_travel(&baseline);
    let short = short_sections(&baseline);
    let mut best = (
        baseline.trim_count(),
        short,
        small_stitches(&baseline),
        baseline.stitch_count(),
    );
    let mut chosen = None;

    // The source width was rounded to hundredths of a millimetre on export.
    // usvg exposes that same width in pixels at 96 dpi.
    let tree = crate::svg::parse_tree(svg.as_bytes())?;
    let scale = f64::from(tree.size().width()) * (254.0 / 96.0) / image.size().0 as f64;
    let offset = document.offset;
    let on_image = |q: P| -> bool {
        let x = (q.x + offset.x) / scale;
        let y = (q.y + offset.y) / scale;
        // A narrow tolerance allows pull compensation at a region's edge.
        [(0.0, 0.0), (-0.8, 0.0), (0.8, 0.0), (0.0, -0.8), (0.0, 0.8)]
            .into_iter()
            .any(|(dx, dy)| {
                let (x, y) = (x + dx, y + dy);
                x >= 0.0 && y >= 0.0 && image.region_at(x as usize, y as usize).is_some()
            })
    };
    let blends_stay_inside = |design: &Design| {
        design.blends.iter().all(|path| {
            path.windows(2).all(|p| {
                let steps = (p[0].dist(p[1]) / scale).ceil().max(1.0) as usize;
                (0..=steps).all(|k| on_image(p[0].lerp(p[1], k as f64 / steps as f64)))
            })
        })
    };
    document.settings.min_stitch_mm = 0.25;
    let mut cache = crate::design::PlanCache::default();
    for blend in [0.0, 3.0, 5.0, 7.0] {
        document.settings.blend_mm = blend;
        let plan = document.plan_cached(&mut cache);
        let candidate = (
            plan.trim_count(),
            short_sections(&plan),
            small_stitches(&plan),
            plan.stitch_count(),
        );
        if candidate < best
            && candidate.1 <= short
            && candidate.2 <= small_stitches(&baseline)
            && blends_stay_inside(&plan)
            && visible_travel(&plan) <= exposure
        {
            (best, chosen) = (candidate, Some(blend));
        }
    }
    match chosen {
        Some(blend) => {
            document.settings.blend_mm = blend;
            document.to_svg()
        }
        None => Ok(svg.to_owned()),
    }
}

fn visible_travel(plan: &Design) -> usize {
    checks::exposed_travel(plan)
        .iter()
        .filter(|e| e.rows >= checks::EXPOSED_ROWS)
        .count()
}

fn small_stitches(plan: &Design) -> usize {
    plan.blocks
        .iter()
        .flat_map(|b| &b.runs)
        .flat_map(|r| r.pts.windows(2))
        .filter(|p| p[0].dist(p[1]) < 2.5 - 1e-3)
        .count()
}

fn short_sections(plan: &Design) -> usize {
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
            *n += r.pts.len() - 1;
            *length += crate::geom::polyline_length(&r.pts);
        }
        if let Some((n, length)) = section {
            small += usize::from(n < 4 || length < 20.0);
        }
    }
    small
}
