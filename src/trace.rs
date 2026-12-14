//! Raster logos (PNG, JPEG, WebP, GIF, BMP, TIFF) traced into SVG artwork for
//! stitching, with VectorCraft's Image Trace (vendor/vectorcraft-trace).
//!
//! Embroidery wants a few flat colours, clean closed regions without specks,
//! smooth outlines, and thin lines as single lines (run or satin stitches),
//! so the options here are said in those terms and mapped onto the tracer's:
//! flat art goes through its Flat Logo mode (edges placed to a fraction of a
//! pixel, corners restored, lines and circles exact); anything else, or a
//! request for centre lines, through its Color mode.

use anyhow::{Result, anyhow};
use vectorcraft_trace::{Mode, Palette, Raster, TraceError, TraceParams, TraceResult};

/// File extensions that open as traced images.
pub const IMAGE_FORMATS: [&str; 7] = ["png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TraceMode {
    #[default]
    Preview,
    Regions,
    Directional,
    Contour,
    Layered,
    Streamline,
}

impl TraceMode {
    fn id(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Regions => "regions",
            Self::Directional => "directional",
            Self::Contour => "contour",
            Self::Layered => "layered",
            Self::Streamline => "streamline",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        [
            Self::Preview,
            Self::Regions,
            Self::Directional,
            Self::Contour,
            Self::Layered,
            Self::Streamline,
        ]
        .into_iter()
        .find(|mode| mode.id() == id)
    }

    fn tag_svg(self, mut svg: String) -> String {
        if let Some(start) = svg.find("<svg ") {
            svg.insert_str(
                start + "<svg".len(),
                &format!(" data-zigzag-trace-mode=\"{}\"", self.id()),
            );
        }
        svg
    }
}

/// Whether `ext` (no dot, any case) is an image this module traces.
pub fn is_image(ext: &str) -> bool {
    let e = ext.to_ascii_lowercase();
    IMAGE_FORMATS.contains(&e.as_str()) || e == "tif"
}

/// Discrete speckle and transition-fragment cleanup level for embroidery digitizing.
/// Separating high-contrast fine details from low-contrast transition speckles avoids
/// the classic single-threshold trade-off between preserving fine veins and preventing
/// hundreds of tiny multi-color patches / thread trims.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CleanupLevel {
    /// Keep fine high-contrast veins, lines, and delicate details down to ~0.18 mm².
    PreserveFine,
    /// Contrast-aware balanced cleanup: keeps high-contrast details while merging
    /// low-contrast transition speckles and anti-aliasing fringes.
    #[default]
    Balanced,
    /// Aggressively merge small speckles and narrow slivers to minimize trims and sew time.
    SimplifySpeckles,
}

impl CleanupLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            CleanupLevel::PreserveFine => "preserve_fine",
            CleanupLevel::Balanced => "balanced",
            CleanupLevel::SimplifySpeckles => "simplify_speckles",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "preserve_fine" | "preserve_fine_lines" | "fine" | "low" => {
                Some(CleanupLevel::PreserveFine)
            }
            "balanced" | "medium" | "auto" => Some(CleanupLevel::Balanced),
            "simplify_speckles" | "simplify" | "strong" | "high" => {
                Some(CleanupLevel::SimplifySpeckles)
            }
            _ => None,
        }
    }
}

/// How to trace an image for embroidery.
#[derive(Clone, Debug, PartialEq)]
pub struct TraceOptions {
    /// Preview follows the existing vector tracer; Regions retains a pixel
    /// ownership map and emits one editable compound path per connected area.
    pub mode: TraceMode,
    /// How many thread colours, 2–10; 0 finds them.
    pub colors: u32,
    /// Leave out the white background (and other white areas).
    pub remove_background: bool,
    /// Trace lines no wider than `line_width_mm` as single lines (run or
    /// satin stitches) instead of thin filled shapes.
    pub lines: bool,
    pub line_width_mm: f64,
    /// 0–100: how closely outlines follow the pixels (more detail, more points).
    pub detail: f64,
    /// Areas smaller than this across (mm) are dropped as specks.
    pub speckle_mm: f64,
    /// Contrast-aware speckle and fragment cleanup preset.
    pub cleanup: CleanupLevel,
    /// Width of the traced artwork (mm).
    pub width_mm: f64,
    /// Thread colours to use: each traced colour becomes the nearest of these.
    /// Empty keeps the image's own colours.
    pub threads: Vec<[u8; 3]>,
    /// Threads already in use (a design's own): a traced colour within
    /// `palette_reach` of one becomes it, before `threads` are looked at.
    pub palette: Vec<[u8; 3]>,
    /// How far (CIEDE2000) a colour may be from a palette thread and still
    /// become it.
    pub palette_reach: f64,
}

impl Default for TraceOptions {
    fn default() -> Self {
        TraceOptions {
            mode: TraceMode::Preview,
            colors: 0,
            remove_background: true,
            lines: false,
            line_width_mm: 1.5,
            detail: 60.0,
            speckle_mm: 0.5,
            cleanup: CleanupLevel::Balanced,
            width_mm: 80.0,
            threads: Vec::new(),
            palette: Vec::new(),
            palette_reach: 10.0,
        }
    }
}

/// A decoded image, ready to trace (decode once, trace many times).
#[derive(Clone)]
pub struct Image {
    raster: Raster,
}

impl Image {
    pub fn decode(bytes: &[u8]) -> Result<Image> {
        let raster = Raster::decode_to_fit(bytes).map_err(|e| anyhow!("{e}"))?;
        Ok(Image { raster })
    }
    pub fn size(&self) -> (u32, u32) {
        (self.raster.width, self.raster.height)
    }
    /// The image as RGBA bytes (for showing it).
    pub fn rgba(&self) -> &[u8] {
        &self.raster.rgba
    }
}

/// A trace, as SVG text in millimetres.
#[derive(Clone, Debug)]
pub struct Traced {
    pub svg: String,
    /// The thread colours used, most area first.
    pub colors: Vec<[u8; 3]>,
    pub shapes: usize,
    pub lines: usize,
    /// How it was traced, for the person: "flat logo" or "posterized".
    pub method: &'static str,
    /// Whether an aligned raw texture image guided stitch directions.
    pub texture_guided: bool,
}

/// The most anchor points a trace may have before it is refused (a photo
/// traced in detail makes far more stitch-objects than anyone could sew).
const MAX_ANCHORS: usize = 60_000;

/// Trace an image file's bytes.
pub fn trace_bytes(bytes: &[u8], o: &TraceOptions) -> Result<Traced> {
    trace_bytes_with_texture(bytes, None, o)
}

/// Trace an image file's bytes, optionally extracting stitch-direction flow from
/// a separate raw textured source image (e.g. original photo before AI purification).
pub fn trace_bytes_with_texture(
    bytes: &[u8],
    texture_bytes: Option<&[u8]>,
    o: &TraceOptions,
) -> Result<Traced> {
    let img = Image::decode(bytes)?;
    let texture = match texture_bytes {
        Some(tb) if !tb.is_empty() => Some(Image::decode(tb)?),
        _ => None,
    };
    trace_with_texture(&img, texture.as_ref(), o)
}

/// Trace `img` with `o`.
pub fn trace(img: &Image, o: &TraceOptions) -> Result<Traced> {
    trace_with_texture(img, None, o)
}

/// Trace `img` with `o`, optionally guiding stitch directions with a raw `texture` image.
pub fn trace_with_texture(
    img: &Image,
    texture: Option<&Image>,
    o: &TraceOptions,
) -> Result<Traced> {
    if o.mode != TraceMode::Preview {
        return trace_regions_with_texture(
            img,
            texture,
            o,
            crate::digitizing::guides::Guides::default(),
        )
        .map(|(traced, _, _)| traced);
    }
    let r = &img.raster;
    let width_mm = if o.width_mm.is_finite() && o.width_mm > 1.0 {
        o.width_mm
    } else {
        80.0
    };
    // Millimetres per pixel.
    let mm = width_mm / f64::from(r.width.max(1));
    let px = |v_mm: f64| (v_mm / mm).max(0.0);
    let detail = if o.detail.is_finite() {
        o.detail.clamp(0.0, 100.0)
    } else {
        60.0
    };
    let speck_area = px(o.speckle_mm.max(0.0)).powi(2);
    let colors = if (2..=10).contains(&o.colors) {
        Some(o.colors)
    } else {
        None
    };

    let color_params = |method_colors: Option<u32>| TraceParams {
        mode: Mode::Color,
        palette: if method_colors.is_some() {
            Palette::Limited
        } else {
            Palette::Automatic
        },
        colors: method_colors.unwrap_or(6),
        color_detail: 85.0,
        paths: detail,
        corners: 60.0,
        noise: speck_area.round().clamp(0.0, 1e6) as u32,
        ignore_white: o.remove_background,
        snap_curves_to_lines: true,
        fills: true,
        strokes: o.lines,
        stroke_width: px(o.line_width_mm).max(1.0),
        ..TraceParams::default()
    };
    let logo_params = TraceParams {
        mode: Mode::Logo,
        colors: colors.unwrap_or(8),
        paths: detail,
        corners: 50.0,
        // Logo mode drops areas under noise/10 px².
        noise: (speck_area * 10.0).round().clamp(0.0, 1e7) as u32,
        ignore_white: o.remove_background,
        snap_curves_to_lines: true,
        ..TraceParams::default()
    };

    // Flat Logo first (it has no centre lines); anything that isn't flat art
    // is posterized instead.
    let (result, method) = if o.lines {
        (run(r, &color_params(colors))?, "posterized")
    } else {
        match vectorcraft_trace::trace_within(r, &logo_params, MAX_ANCHORS) {
            Ok(t) => (t, "flat logo"),
            Err(TraceError::NotFlat { .. }) => (run(r, &color_params(colors))?, "posterized"),
            Err(e) => return Err(explain(e)),
        }
    };
    let mut traced = to_svg(
        &result,
        r,
        mm,
        &o.threads,
        (&o.palette, o.palette_reach),
        o.remove_background,
        method,
    );
    traced.svg = o.mode.tag_svg(traced.svg);
    Ok(traced)
}

/// Trace into editable regions with optional source-space mask corrections.
pub fn trace_regions(
    img: &Image,
    o: &TraceOptions,
    guides: crate::digitizing::guides::Guides,
) -> Result<(
    Traced,
    crate::digitizing::DigitizedImage,
    crate::digitizing::guides::Guides,
)> {
    trace_regions_with_texture(img, None, o, guides)
}

/// Trace into editable regions with optional raw texture guidance and mask corrections.
pub fn trace_regions_with_texture(
    img: &Image,
    texture: Option<&Image>,
    o: &TraceOptions,
    mut guides: crate::digitizing::guides::Guides,
) -> Result<(
    Traced,
    crate::digitizing::DigitizedImage,
    crate::digitizing::guides::Guides,
)> {
    let r = &img.raster;
    let width_mm = if o.width_mm.is_finite() && o.width_mm > 1.0 {
        o.width_mm
    } else {
        80.0
    };
    // Millimetres per pixel.
    let mm = width_mm / f64::from(r.width.max(1));
    let px = |v_mm: f64| (v_mm / mm).max(0.0);
    let detail = if o.detail.is_finite() {
        o.detail.clamp(0.0, 100.0)
    } else {
        60.0
    };
    let colors = if (2..=10).contains(&o.colors) {
        Some(o.colors)
    } else {
        None
    };

    // Derive physical mm-based segmentation thresholds from cleanup preset and trace mode.
    // Block-based modes (Contour / Directional / Regions) turn every connected component into
    // an independent Tatami fill (so tiny low-contrast slivers cause ugly stitches and trims),
    // while Layered / Streamline natively route narrow widths to satin or single-run veins.
    let is_block_mode = matches!(
        o.mode,
        TraceMode::Contour | TraceMode::Directional | TraceMode::Regions
    );
    let px_per_mm = px(1.0);
    let px_per_mm2 = px_per_mm * px_per_mm;
    let detail_scale = (1.30 - 0.005 * detail).clamp(0.75, 1.35);
    let speckle_floor_mm2 = o.speckle_mm.max(0.0).powi(2) * 0.5;
    let (hard_mm2, soft_mm2, sliver_mm, contrast_de, de_fringe, disk_r) = match o.cleanup {
        CleanupLevel::PreserveFine => (
            0.18_f64.max(speckle_floor_mm2),
            (if is_block_mode { 1.6 } else { 1.0 }) * detail_scale,
            if is_block_mode { 0.65 } else { 0.45 },
            28.0,
            1usize,
            1isize,
        ),
        CleanupLevel::Balanced => (
            0.35_f64.max(speckle_floor_mm2),
            (if is_block_mode { 4.0 } else { 2.2 }) * detail_scale,
            if is_block_mode { 0.95 } else { 0.70 },
            34.0,
            2usize,
            if is_block_mode { 2 } else { 1 },
        ),
        CleanupLevel::SimplifySpeckles => (
            (if is_block_mode { 1.2_f64 } else { 0.7_f64 }).max(speckle_floor_mm2),
            (if is_block_mode { 9.0 } else { 5.0 }) * detail_scale,
            if is_block_mode { 1.30 } else { 1.00 },
            42.0,
            3usize,
            if is_block_mode { 3 } else { 2 },
        ),
    };
    let hard_min_px = (hard_mm2 * px_per_mm2).ceil().max(16.0) as usize;
    let soft_min_px = (soft_mm2 * px_per_mm2).ceil().max(hard_min_px as f64) as usize;
    let seg_cfg = crate::digitizing::SegmentConfig {
        hard_min_px,
        soft_min_px,
        narrow_sliver_px: sliver_mm * px_per_mm,
        contrast_delta_e: contrast_de,
        de_fringe_passes: de_fringe,
        disk_radius: disk_r,
        protect_high_contrast_in_disk: true,
        color_aware_merge: true,
    };
    let segmented = crate::digitizing::from_rgba_configured(
        r.width as usize,
        r.height as usize,
        &r.rgba,
        colors.unwrap_or(6) as usize,
        seg_cfg,
        &guides.mask_edits,
    )?;
    let mut used = Vec::<[u8; 3]>::new();
    let mut mapped = Vec::new();
    for region in segmented.regions() {
        let c = if let Some(n) = o
            .palette
            .iter()
            .copied()
            .min_by(|a, b| {
                crate::formats::perceptual_distance(region.source_color, *a).total_cmp(
                    &crate::formats::perceptual_distance(region.source_color, *b),
                )
            })
            .filter(|c| {
                crate::formats::perceptual_distance(region.source_color, *c) <= o.palette_reach
            }) {
            n
        } else {
            nearest(region.source_color, &o.threads)
        };
        mapped.push(c);
        if !used.contains(&c) {
            used.push(c);
        }
    }
    let aligned_texture: Option<Vec<u8>> = if matches!(
        o.mode,
        TraceMode::Layered | TraceMode::Streamline | TraceMode::Directional | TraceMode::Contour
    ) {
        texture.and_then(|tex| {
            let (tw, th) = tex.size();
            segmented.align_texture(tex.rgba(), tw as usize, th as usize)
        })
    } else {
        None
    };
    let tex_rgba = aligned_texture.as_deref();

    let (svg, lines, method, texture_guided) = if o.mode == TraceMode::Layered {
        guides = guides.with_axis(&segmented, img.rgba());
        let (svg, lines, guided) =
            segmented.layered_svg(width_mm, &mapped, img.rgba(), tex_rgba, &guides);
        (svg, lines, "layered", guided)
    } else if o.mode == TraceMode::Streamline {
        guides = guides.with_axis(&segmented, img.rgba());
        let (svg, lines, guided) =
            segmented.streamline_svg(width_mm, &mapped, img.rgba(), tex_rgba, &guides);
        (svg, lines, "streamline", guided)
    } else if matches!(o.mode, TraceMode::Directional | TraceMode::Contour) {
        guides = guides.with_axis(&segmented, img.rgba());
        let contour = o.mode == TraceMode::Contour;
        let (svg, lines, guided) =
            segmented.directional_svg(width_mm, &mapped, img.rgba(), tex_rgba, &guides, contour);
        (svg, lines, if contour { "contour" } else { "directional" }, guided)
    } else {
        (
            segmented.to_svg_with_colors(width_mm, &mapped),
            0,
            "regions",
            false,
        )
    };
    let traced = Traced {
        svg: o.mode.tag_svg(svg),
        colors: used,
        shapes: segmented.regions().len(),
        lines,
        method,
        texture_guided,
    };
    Ok((traced, segmented, guides))
}

fn run(r: &Raster, p: &TraceParams) -> Result<TraceResult> {
    vectorcraft_trace::trace_within(r, p, MAX_ANCHORS).map_err(explain)
}

fn explain(e: TraceError) -> anyhow::Error {
    match e {
        TraceError::TooComplex { .. } => anyhow!(
            "this image has too much detail to stitch. Try fewer colours, less detail or a bigger speck size, or start from a simpler logo"
        ),
        e => anyhow!("{e}"),
    }
}

fn nearest(c: [u8; 3], threads: &[[u8; 3]]) -> [u8; 3] {
    threads
        .iter()
        .copied()
        .min_by(|a, b| {
            crate::formats::perceptual_distance(c, *a)
                .total_cmp(&crate::formats::perceptual_distance(c, *b))
        })
        .unwrap_or(c)
}

/// SVG path data for a kurbo path, numbers to 3 decimal places.
fn svg_d(path: &kurbo::BezPath) -> String {
    use crate::bezier::write_num;
    use kurbo::PathEl;
    let mut d = String::new();
    let pt = |d: &mut String, p: kurbo::Point| {
        write_num(d, p.x);
        d.push(' ');
        write_num(d, p.y);
    };
    for el in path.elements() {
        if !d.is_empty() {
            d.push(' ');
        }
        match *el {
            PathEl::MoveTo(p) => {
                d.push('M');
                pt(&mut d, p);
            }
            PathEl::LineTo(p) => {
                d.push('L');
                pt(&mut d, p);
            }
            PathEl::QuadTo(a, p) => {
                d.push('Q');
                pt(&mut d, a);
                d.push(' ');
                pt(&mut d, p);
            }
            PathEl::CurveTo(a, b, p) => {
                d.push('C');
                pt(&mut d, a);
                d.push(' ');
                pt(&mut d, b);
                d.push(' ');
                pt(&mut d, p);
            }
            PathEl::ClosePath => d.push('Z'),
        }
    }
    d
}

fn to_svg(
    t: &TraceResult,
    r: &Raster,
    mm: f64,
    threads: &[[u8; 3]],
    palette: (&[[u8; 3]], f64),
    remove_white: bool,
    method: &'static str,
) -> Traced {
    let (w, h) = (f64::from(r.width), f64::from(r.height));
    let mut body = String::new();
    let mut used: Vec<([u8; 3], usize)> = Vec::new();
    let (mut shapes, mut lines) = (0, 0);
    for (k, p) in t.paths.iter().enumerate() {
        // Thousandths of a pixel: plenty, and a third the size of kurbo's
        // full-precision numbers (every parse, undo step and save is faster).
        let d = svg_d(&p.path.to_bezpath());
        // White parts of lines (inside lettering, say) are background too.
        // (Within 30 levels of white, as the tracer's own Ignore White.)
        let white = p
            .color
            .iter()
            .map(|&v| (255.0 - f64::from(v)).powi(2))
            .sum::<f64>()
            <= 900.0;
        if d.is_empty() || (remove_white && white && p.stroke.is_some()) {
            continue;
        }
        // A thread already in use if one is near, else the chart's nearest.
        let c = match palette.0.first() {
            Some(_) => {
                let n = nearest(p.color, palette.0);
                if crate::formats::perceptual_distance(p.color, n) <= palette.1 {
                    n
                } else {
                    nearest(p.color, threads)
                }
            }
            None => nearest(p.color, threads),
        };
        match used.iter_mut().find(|(u, _)| *u == c) {
            Some(u) => u.1 += p.pixels,
            None => used.push((c, p.pixels)),
        }
        let hex = format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
        match p.stroke {
            Some(sw) => {
                lines += 1;
                let cap = if p.square_caps { "square" } else { "round" };
                body.push_str(&format!(
                    "  <path id=\"trace_line_{k}\" d=\"{d}\" fill=\"none\" stroke=\"{hex}\" stroke-width=\"{sw:.2}\" stroke-linecap=\"{cap}\" stroke-linejoin=\"round\"/>\n"
                ));
            }
            None => {
                shapes += 1;
                body.push_str(&format!(
                    "  <path id=\"trace_{k}\" d=\"{d}\" fill=\"{hex}\"/>\n"
                ));
            }
        }
    }
    used.sort_by_key(|u| std::cmp::Reverse(u.1));
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{:.2}mm\" height=\"{:.2}mm\" viewBox=\"0 0 {w} {h}\">\n{body}</svg>\n",
        w * mm,
        h * mm,
    );
    Traced {
        svg,
        colors: used.into_iter().map(|u| u.0).collect(),
        shapes,
        lines,
        method,
        texture_guided: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A red disc and a blue bar on white, drawn in code.
    fn logo(w: u32, h: u32) -> Image {
        let raster = Raster::from_fn(w, h, |x, y| {
            let (fx, fy) = (x as f64 - w as f64 * 0.35, y as f64 - h as f64 * 0.5);
            if fx * fx + fy * fy < (h as f64 * 0.3).powi(2) {
                [220, 30, 40, 255]
            } else if x > w * 7 / 10 && x < w * 9 / 10 && y > h / 5 && y < h * 4 / 5 {
                [20, 60, 200, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        Image { raster }
    }

    #[test]
    fn a_colour_near_a_palette_thread_becomes_it_and_a_far_one_stays_its_own() {
        // The logo's red is a shade off the palette's; its blue is far from it.
        let o = TraceOptions {
            palette: vec![[200, 20, 35]],
            ..Default::default()
        };
        let t = trace(&logo(200, 100), &o).unwrap();
        assert!(t.colors.contains(&[200, 20, 35]), "{:?}", t.colors);
        assert!(!t.colors.contains(&[220, 30, 40]));
        assert!(
            t.colors.iter().any(|c| c[2] > 150),
            "the blue is kept: {:?}",
            t.colors
        );
        // Out of reach: the red keeps its own colour.
        let near = TraceOptions {
            palette_reach: 0.5,
            ..o
        };
        let t = trace(&logo(200, 100), &near).unwrap();
        assert!(!t.colors.contains(&[200, 20, 35]), "{:?}", t.colors);
    }

    #[test]
    fn a_flat_logo_traces_to_its_colours_at_the_asked_size() {
        let t = trace(&logo(200, 100), &TraceOptions::default()).unwrap();
        assert_eq!(t.method, "flat logo");
        assert_eq!(t.colors.len(), 2, "{:?}", t.colors);
        assert_eq!(t.shapes, 2);
        assert!(
            t.svg.contains("width=\"80.00mm\" height=\"40.00mm\""),
            "{}",
            t.svg
        );
        // It opens as a document with two filled objects.
        let d = crate::document::Document::from_svg(&t.svg, "logo", None).unwrap();
        assert_eq!(d.shapes.len(), 2);
        let b = crate::svg::shapes_bounds(&d.shapes);
        assert!(b.width() > 400.0 && b.width() < 800.0, "{b:?}");
    }

    #[test]
    fn colours_snap_to_the_threads_given() {
        let threads = vec![[0, 0, 0], [200, 0, 0], [0, 0, 180]];
        let o = TraceOptions {
            threads: threads.clone(),
            ..TraceOptions::default()
        };
        let t = trace(&logo(200, 100), &o).unwrap();
        assert!(
            t.colors.iter().all(|c| threads.contains(c)),
            "{:?}",
            t.colors
        );
        assert!(t.svg.contains("#c80000") && t.svg.contains("#0000b4"));
    }

    #[test]
    fn keeping_the_background_traces_white_too() {
        let o = TraceOptions {
            remove_background: false,
            ..TraceOptions::default()
        };
        let t = trace(&logo(200, 100), &o).unwrap();
        assert!(t.colors.contains(&[255, 255, 255]), "{:?}", t.colors);
    }

    #[test]
    fn thin_lines_become_stroked_lines() {
        // A 3 px black line on white, with a solid block.
        let raster = Raster::from_fn(200, 100, |x, y| {
            if (48..51).contains(&y) && (10..120).contains(&x) {
                [0, 0, 0, 255]
            } else if (160..164).contains(&x) && (30..70).contains(&y) {
                // A thin white bar cut into the block: background, not a line.
                [255, 255, 255, 255]
            } else if x > 140 && x < 190 && y > 20 && y < 80 {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        let o = TraceOptions {
            lines: true,
            // 200 px = 80 mm: 3 px is 1.2 mm.
            line_width_mm: 2.0,
            ..TraceOptions::default()
        };
        let t = trace(&Image { raster }, &o).unwrap();
        assert!(t.lines >= 1, "{}", t.svg);
        assert!(
            !t.colors.iter().any(|c| c.iter().all(|&v| v > 200)),
            "no white lines: {:?}",
            t.colors
        );
        assert!(t.shapes >= 1, "{}", t.svg);
        let d = crate::document::Document::from_svg(&t.svg, "lines", None).unwrap();
        assert!(
            d.shapes
                .iter()
                .any(|s| matches!(s.geometry, crate::svg::Geometry::Stroke { .. }))
        );
    }

    #[test]
    fn a_photo_is_posterized_not_refused() {
        let raster = Raster::from_fn(96, 64, |x, y| {
            [(x * 2) as u8, (255 - y * 3) as u8, ((x + y) * 2) as u8, 255]
        });
        let o = TraceOptions {
            colors: 4,
            remove_background: false,
            ..TraceOptions::default()
        };
        let t = trace(&Image { raster }, &o).unwrap();
        assert_eq!(t.method, "posterized");
        assert!(
            !t.colors.is_empty() && t.colors.len() <= 4,
            "{:?}",
            t.colors
        );
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(trace_bytes(b"not an image", &TraceOptions::default()).is_err());
    }

    #[test]
    fn dual_input_texture_guides_layered_streamline_and_directional_modes() {
        // Purified clean 2-color subject (120x100) on white backdrop.
        let purified = Image {
            raster: Raster::from_fn(120, 100, |x, y| {
                if (12..108).contains(&x) && (10..90).contains(&y) {
                    if x < 60 {
                        [34, 92, 46, 255]
                    } else {
                        [116, 178, 84, 255]
                    }
                } else {
                    [255, 255, 255, 255]
                }
            }),
        };
        // Different-sized raw textured image (150x120) with 45° ridges on the left
        // half and 135° ridges on the right half.
        let raw_textured = Image {
            raster: Raster::from_fn(150, 120, |x, y| {
                if (18..132).contains(&x) && (14..106).contains(&y) {
                    let left = x < 75;
                    let coord = if left {
                        x as f64 - y as f64
                    } else {
                        x as f64 + y as f64
                    };
                    let delta = (36.0 * (2.0 * std::f64::consts::PI * coord / 6.0).sin()).round();
                    let base = if left { [34.0, 92.0, 46.0] } else { [116.0, 178.0, 84.0] };
                    [
                        (base[0] + delta).clamp(0.0, 255.0) as u8,
                        (base[1] + delta).clamp(0.0, 255.0) as u8,
                        (base[2] + delta).clamp(0.0, 255.0) as u8,
                        255,
                    ]
                } else {
                    [255, 255, 255, 255]
                }
            }),
        };

        // 1. Layered mode: texture_guided = true and smoother upper_len >= 4.8 mm.
        let layered_opts = TraceOptions {
            mode: TraceMode::Layered,
            colors: 2,
            width_mm: 40.0,
            ..TraceOptions::default()
        };
        let layered = trace_with_texture(&purified, Some(&raw_textured), &layered_opts).unwrap();
        assert!(layered.texture_guided);
        assert!(
            layered.svg.contains("_l=4.8_") || layered.svg.contains("_l=5."),
            "expected smoother upper stitch length in layered SVG: {}",
            layered.svg
        );
        let layered_flat = trace_with_texture(&purified, Some(&purified), &layered_opts).unwrap();
        assert!(!layered_flat.texture_guided);

        // 2. Streamline mode: texture_guided = true, longer l=4.6 runs, valid stitchable SVG.
        let stream_opts = TraceOptions {
            mode: TraceMode::Streamline,
            colors: 2,
            width_mm: 40.0,
            ..TraceOptions::default()
        };
        let stream = trace_with_texture(&purified, Some(&raw_textured), &stream_opts).unwrap();
        assert!(stream.texture_guided);
        assert!(
            stream.svg.contains("_run_r=1_l=4.6_"),
            "expected l=4.6 smooth streamline runs: {}",
            stream.svg
        );
        let doc = crate::document::Document::from_svg(&stream.svg, "stream_tex", None).unwrap();
        assert!(doc.plan().stitch_count() > 100);

        // 3. Directional mode: texture_guided = true and opposing 45° / 135° fill angles.
        let dir_opts = TraceOptions {
            mode: TraceMode::Directional,
            colors: 2,
            width_mm: 40.0,
            ..TraceOptions::default()
        };
        let dir = trace_with_texture(&purified, Some(&raw_textured), &dir_opts).unwrap();
        assert!(dir.texture_guided);
        let dir_doc = crate::document::Document::from_svg(&dir.svg, "dir_tex", None).unwrap();
        let angles: Vec<f64> = dir_doc
            .shapes
            .iter()
            .filter_map(|s| s.params.angle)
            .collect();
        assert!(
            angles.iter().any(|&a| (a - 45.0).abs() <= 6.0)
                && angles.iter().any(|&a| (a - 135.0).abs() <= 6.0),
            "expected ~45° and ~135° region angles, got {angles:?}"
        );
    }

    #[test]
    fn layered_mode_skips_cross_grain_satin_when_texture_runs_along_stripe() {
        // 160x120 image at width_mm = 40.0 (4 px/mm):
        // Dark green leaf body (x=12..148, y=12..108) with one sleek horizontal light-green
        // stripe (x=36..124 -> 22 mm long, y=54..65 -> 2.75 mm tall), whose 2-rail Satin
        // stitches would run vertically (~90°).
        let purified = Image {
            raster: Raster::from_fn(160, 120, |x, y| {
                if (12..148).contains(&x) && (12..108).contains(&y) {
                    if (36..124).contains(&x) && (54..65).contains(&y) {
                        [145, 210, 110, 255]
                    } else {
                        [32, 90, 44, 255]
                    }
                } else {
                    [255, 255, 255, 255]
                }
            }),
        };
        // Raw texture with strong HORIZONTAL (0°) embroidery stitches — perpendicular to
        // the stripe's 90° candidate 2-rail Satin.
        let horiz_tex = Image {
            raster: Raster::from_fn(160, 120, |x, y| {
                if (12..148).contains(&x) && (12..108).contains(&y) {
                    let delta = (30.0 * (2.0 * std::f64::consts::PI * y as f64 / 5.0).sin()).round();
                    let base = if (36..124).contains(&x) && (54..65).contains(&y) {
                        [145.0, 210.0, 110.0]
                    } else {
                        [32.0, 90.0, 44.0]
                    };
                    [
                        (base[0] + delta).clamp(0.0, 255.0) as u8,
                        (base[1] + delta).clamp(0.0, 255.0) as u8,
                        (base[2] + delta).clamp(0.0, 255.0) as u8,
                        255,
                    ]
                } else {
                    [255, 255, 255, 255]
                }
            }),
        };
        let opts = TraceOptions {
            mode: TraceMode::Layered,
            colors: 2,
            width_mm: 40.0,
            ..TraceOptions::default()
        };
        let untextured = trace_with_texture(&purified, None, &opts).unwrap();
        assert!(
            untextured.svg.contains("_satin_"),
            "without conflicting texture, sleek stripe should emit 2-rail satin: {}",
            untextured.svg
        );
        let textured = trace_with_texture(&purified, Some(&horiz_tex), &opts).unwrap();
        assert!(textured.texture_guided);
        assert!(
            !textured.svg.contains("layer_0_satin_"),
            "cross-grain 90° satin must be skipped when raw texture runs horizontally (0°): {}",
            textured.svg
        );
        assert!(
            textured.svg.contains("layer_0_fill_a=0_"),
            "skipped cross-grain satin should emit 0° texture-angled feathered fill: {}",
            textured.svg
        );
    }
}
