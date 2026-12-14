//! Browser adapter for the same document, planner and export writers as Studio.

use crate::design::Design;
use crate::document::{Document, parse_hoop};
use crate::formats::{MACHINE_FORMATS, write_format_with};
use crate::geom::{FillRule, P, translation};
use crate::machine::profile::{builtin, same_hoop};
use crate::params::{FABRICS, Fabric, Kind, MIN_LEN, MIN_SPACING};
use crate::svg::{Geometry, Part, shapes_bounds};
use crate::trace::{CleanupLevel, TraceMode, TraceOptions, trace_bytes_with_texture};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fmt::Write;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn trace_image(bytes: &[u8], options_json: &str) -> Result<String, JsError> {
    trace_image_inner(bytes, None, options_json)
        .map_err(|error| JsError::new(&format!("{error:#}")))
}

#[wasm_bindgen]
pub fn trace_image_with_texture(
    bytes: &[u8],
    texture_bytes: Option<Vec<u8>>,
    options_json: &str,
) -> Result<String, JsError> {
    trace_image_inner(bytes, texture_bytes.as_deref(), options_json)
        .map_err(|error| JsError::new(&format!("{error:#}")))
}

fn trace_image_inner(
    bytes: &[u8],
    texture_bytes: Option<&[u8]>,
    options_json: &str,
) -> Result<String> {
    let raw: Value = if options_json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(options_json).context("矢量化参数格式无效")?
    };
    let mut opts = TraceOptions::default();
    if let Some(m) = raw.get("mode").and_then(Value::as_str) {
        opts.mode = match m {
            "layered" => TraceMode::Layered,
            "streamline" => TraceMode::Streamline,
            "contour" => TraceMode::Contour,
            "directional" => TraceMode::Directional,
            "regions" => TraceMode::Regions,
            "preview" => TraceMode::Preview,
            _ => TraceMode::Layered,
        };
    } else {
        opts.mode = TraceMode::Layered;
    }
    if let Some(n) = raw.get("colors").and_then(Value::as_u64) {
        opts.colors = (n as u32).min(10);
    }
    if let Some(w) = raw.get("widthMm").and_then(Value::as_f64)
        && w.is_finite()
        && w >= 5.0
    {
        opts.width_mm = w.clamp(5.0, 400.0);
    }
    if let Some(d) = raw.get("detail").and_then(Value::as_f64)
        && d.is_finite()
    {
        opts.detail = d.clamp(0.0, 100.0);
    }
    if let Some(s) = raw.get("speckleMm").and_then(Value::as_f64)
        && s.is_finite()
    {
        opts.speckle_mm = s.clamp(0.0, 10.0);
    }
    if let Some(c) = raw.get("cleanup").and_then(Value::as_str)
        && let Some(lvl) = CleanupLevel::from_str_loose(c)
    {
        opts.cleanup = lvl;
    }
    if let Some(b) = raw.get("removeBackground").and_then(Value::as_bool) {
        opts.remove_background = b;
    }
    if let Some(b) = raw.get("lines").and_then(Value::as_bool) {
        opts.lines = b;
    }
    if let Some(lw) = raw.get("lineWidthMm").and_then(Value::as_f64)
        && lw.is_finite()
    {
        opts.line_width_mm = lw.clamp(0.3, 5.0);
    }

    let traced = trace_bytes_with_texture(bytes, texture_bytes, &opts)?;
    Ok(json!({
        "svg": traced.svg,
        "colors": traced.colors,
        "shapes": traced.shapes,
        "lines": traced.lines,
        "method": traced.method,
        "textureGuided": traced.texture_guided,
    })
    .to_string())
}

#[wasm_bindgen]
pub fn editor_options() -> String {
    let machines: Vec<_> = builtin()
        .iter()
        .map(|machine| {
            json!({
                "id": machine.id,
                "name": machine.name,
                "hoops": machine.hoops,
                "format": machine.format,
            })
        })
        .collect();
    json!({
        "machines": machines,
        "formats": MACHINE_FORMATS,
        "fabrics": FABRICS.iter().map(|fabric| fabric.id).collect::<Vec<_>>(),
    })
    .to_string()
}

#[wasm_bindgen]
pub struct WebDesign {
    doc: Document,
    design: Design,
    has_text: bool,
    has_images: bool,
}

#[wasm_bindgen]
impl WebDesign {
    #[wasm_bindgen(constructor)]
    pub fn new(svg: &str, name: &str, edits: &str) -> Result<WebDesign, JsError> {
        Self::plan(svg, name, edits).map_err(|error| JsError::new(&format!("{error:#}")))
    }

    pub fn scene(&self) -> String {
        let bounds = self.design.bounds();
        let objects: Vec<_> = self
            .doc
            .shapes
            .iter()
            .map(|shape| {
                let mut path = String::new();
                let (rule, stroke_width) = match &shape.geometry {
                    Geometry::Fill { rings, rule } => {
                        for ring in rings {
                            push_path(&mut path, ring, true);
                        }
                        (
                            if *rule == FillRule::EvenOdd {
                                "evenodd"
                            } else {
                                "nonzero"
                            },
                            None,
                        )
                    }
                    Geometry::Stroke { lines, width } => {
                        for (line, closed) in lines {
                            push_path(&mut path, line, *closed);
                        }
                        ("nonzero", Some(width))
                    }
                };
                json!({
                    "element": shape.id,
                    "label": shape.label,
                    "part": if shape.part == Part::Fill { "fill" } else { "stroke" },
                    "color": shape.color,
                    "path": path,
                    "rule": rule,
                    "strokeWidth": stroke_width,
                    "kind": shape.params.kind.map(Kind::name),
                    "spacing": shape.params.spacing,
                    "angle": shape.params.angle,
                    "length": shape.params.len,
                    "underlay": shape.params.underlay,
                    "hidden": shape.params.hide == Some(true),
                    "locked": shape.params.lock == Some(true),
                })
            })
            .collect();
        let blocks: Vec<_> = self
            .design
            .blocks
            .iter()
            .map(|block| {
                json!({
                    "color": block.color,
                    "runs": block.runs.iter().map(|run| run.pts.iter()
                        .flat_map(|p| [p.x as f32, p.y as f32])
                        .collect::<Vec<_>>()).collect::<Vec<_>>(),
                })
            })
            .collect();
        let (w, h) = self.doc.settings.hoop;
        json!({
            "width": bounds.width() / 10.0,
            "height": bounds.height() / 10.0,
            "outsideHoop": !bounds.is_empty() && (bounds.min.x < -w * 5.0 || bounds.max.x > w * 5.0
                || bounds.min.y < -h * 5.0 || bounds.max.y > h * 5.0),
            "stitches": self.design.stitch_count(),
            "trims": self.design.trim_count(),
            "cloth": self.doc.settings.cloth,
            "fabric": self.doc.settings.fabric,
            "machine": self.doc.settings.machine,
            "hoop": [w, h],
            "removeOverlaps": self.doc.settings.remove_overlaps,
            "objects": objects,
            "blocks": blocks,
            "hasText": self.has_text,
            "hasImages": self.has_images,
        })
        .to_string()
    }

    pub fn download(&self, format: &str) -> Result<Vec<u8>, JsError> {
        let result = if format == "svg" {
            self.doc.to_svg().map(String::into_bytes)
        } else if self.design.stitch_count() == 0 {
            return Err(JsError::new("当前图案没有可导出的针迹。"));
        } else {
            write_format_with(&self.design, format, &self.doc.settings.export_options())
        };
        result.map_err(|error| JsError::new(&format!("{error:#}")))
    }
}

fn push_path(path: &mut String, points: &[P], close: bool) {
    if let Some((first, rest)) = points.split_first() {
        let _ = write!(path, "M{:.2} {:.2}", first.x, first.y);
        for p in rest {
            let _ = write!(path, "L{:.2} {:.2}", p.x, p.y);
        }
        if close {
            path.push('Z');
        }
    }
}

impl WebDesign {
    fn plan(svg: &str, name: &str, edits: &str) -> Result<Self> {
        let xml = roxmltree::Document::parse(svg).context("SVG 文件格式无效")?;
        ensure!(xml.root_element().has_tag_name("svg"), "请选择 SVG 文件");
        let has_text = xml.descendants().any(|node| node.has_tag_name("text"));
        let has_images = xml.descendants().any(|node| node.has_tag_name("image"));
        let mut doc = Document::from_svg(svg, name, None)?;
        ensure!(
            !doc.shapes.is_empty(),
            "未找到可刺绣的路径。请先将文字或位图转换为矢量路径。"
        );
        let edits: Value = serde_json::from_str(edits)?;
        if let Some(moves) = edits["moves"].as_object() {
            for (index, offset) in moves {
                let index: usize = index.parse()?;
                ensure!(index < doc.shapes.len(), "未找到对象");
                let x = number(&offset[0], -5000.0, 5000.0)?.context("缺少横向位移")?;
                let y = number(&offset[1], -5000.0, 5000.0)?.context("缺少纵向位移")?;
                doc.transform(&[index], translation(P::new(x, y)))?;
            }
        }
        let bounds = shapes_bounds(&doc.shapes);
        ensure!(
            bounds.width() <= 5000.0 && bounds.height() <= 5000.0,
            "图稿宽高不能超过 500 mm"
        );

        if let Some(machine) = edits["machine"].as_str() {
            if machine.is_empty() {
                doc.settings.machine = None;
            } else {
                let profile = builtin()
                    .iter()
                    .find(|profile| profile.id == machine)
                    .context("未知机型")?;
                profile.apply(&mut doc.settings, false);
            }
        }
        if let Some(hoop) = edits["hoop"].as_str() {
            let hoop = parse_hoop(hoop).context("无效绣框尺寸")?;
            if let Some(profile) = builtin()
                .iter()
                .find(|profile| Some(&profile.id) == doc.settings.machine.as_ref())
            {
                ensure!(
                    profile.hoops.iter().any(|&size| same_hoop(size, hoop)),
                    "该机型不支持此绣框"
                );
            }
            doc.settings.hoop = hoop;
        }
        if let Some(fabric) = edits["fabric"].as_str() {
            doc.settings.fabric = Fabric::by_id(fabric).context("未知面料")?.id.into();
        }
        if let Some(enabled) = edits["removeOverlaps"].as_bool() {
            doc.settings.remove_overlaps = enabled;
        }
        if let Some(objects) = edits["objects"].as_object() {
            for (index, settings) in objects {
                let shape = doc
                    .shapes
                    .get_mut(index.parse::<usize>()?)
                    .context("未找到对象")?;
                let params = &mut shape.params;
                if let Some(kind) = settings.get("kind") {
                    params.kind = kind
                        .as_str()
                        .map(|text| Kind::parse(text).context("未知针法"))
                        .transpose()?;
                }
                if let Some(value) = settings.get("spacing") {
                    params.spacing = number(value, MIN_SPACING, 5.0)?;
                }
                if let Some(value) = settings.get("angle") {
                    params.angle = number(value, -360.0, 360.0)?;
                }
                if let Some(value) = settings.get("length") {
                    params.len = number(value, MIN_LEN, 12.0)?;
                }
                if let Some(value) = settings.get("underlay") {
                    params.underlay = value.as_bool();
                }
                if let Some(value) = settings.get("color").and_then(Value::as_str) {
                    let rgb = u32::from_str_radix(value.strip_prefix('#').unwrap_or(value), 16)?;
                    let color = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8];
                    shape.color = color;
                    params.thread = Some(color);
                }
            }
        }

        let design = doc.plan();
        Ok(Self {
            doc,
            design,
            has_text,
            has_images,
        })
    }
}

fn number(value: &Value, min: f64, max: f64) -> Result<Option<f64>> {
    if value.is_null() {
        return Ok(None);
    }
    let n = value.as_f64().context("请输入数字")?;
    ensure!((min..=max).contains(&n), "请输入 {min} 到 {max} 之间的数值");
    Ok(Some(n))
}
