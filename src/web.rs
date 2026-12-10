//! Browser adapter for the same document, planner and export writers as Studio.

use crate::design::Design;
use crate::document::Document;
use crate::formats::{
    dst::write_dst_with,
    pes::write_pes_with,
    preview::{PreviewOptions, write_svg},
};
use crate::params::{Fabric, MIN_LEN, MIN_SPACING};
use crate::svg::{Part, shapes_bounds};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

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

    pub fn preview(&self) -> String {
        let options = PreviewOptions {
            hoop_mm: None,
            show_jumps: false,
            background: self.doc.settings.cloth,
            ..PreviewOptions::default()
        };
        write_svg(&self.design, &options)
    }

    pub fn summary(&self) -> String {
        let bounds = self.design.bounds();
        let objects: Vec<_> = self
            .doc
            .shapes
            .iter()
            .map(|shape| {
                json!({
                    "label": shape.label,
                    "part": if shape.part == Part::Fill { "fill" } else { "stroke" },
                        "spacing": shape.params.spacing,
                    "angle": shape.params.angle,
                    "length": shape.params.len,
                })
            })
            .collect();
        json!({
            "width": bounds.width() / 10.0,
            "height": bounds.height() / 10.0,
            "stitches": self.design.stitch_count(),
            "colors": self.design.blocks.len(),
            "fabric": self.doc.settings.fabric,
            "objects": objects,
            "hasText": self.has_text,
            "hasImages": self.has_images,
        })
        .to_string()
    }

    pub fn download(&self, format: &str) -> Result<Vec<u8>, JsError> {
        if format == "svg" {
            return self
                .doc
                .to_svg()
                .map(String::into_bytes)
                .map_err(|error| JsError::new(&format!("{error:#}")));
        }
        if self.design.stitch_count() == 0 {
            return Err(JsError::new("No stitches to export."));
        }
        let options = self.doc.settings.export_options();
        match format {
            "pes" => Ok(write_pes_with(&self.design, &options)),
            "dst" => Ok(write_dst_with(&self.design, &options)),
            _ => Err(JsError::new("Unknown export format.")),
        }
    }
}

impl WebDesign {
    fn plan(svg: &str, name: &str, edits: &str) -> Result<Self> {
        let xml = roxmltree::Document::parse(svg).context("Invalid SVG file")?;
        ensure!(xml.root_element().has_tag_name("svg"), "Choose an SVG file");
        let has_text = xml.descendants().any(|node| node.has_tag_name("text"));
        let has_images = xml.descendants().any(|node| node.has_tag_name("image"));
        let mut doc = Document::from_svg(svg, name, None)?;
        if doc.shapes.is_empty() {
            bail!("No stitchable paths found. Convert text to paths or use a vector drawing.");
        }
        let bounds = shapes_bounds(&doc.shapes);
        ensure!(
            bounds.width() <= 5000.0 && bounds.height() <= 5000.0,
            "Artwork exceeds 500 mm. Resize it and import again."
        );

        let edits: Value = serde_json::from_str(edits)?;
        if let Some(fabric) = edits["fabric"].as_str() {
            doc.settings.fabric = Fabric::by_id(fabric).context("Unknown fabric")?.id.into();
        }
        if let Some(objects) = edits["objects"].as_object() {
            for (index, settings) in objects {
                let shape = doc
                    .shapes
                    .get_mut(index.parse::<usize>()?)
                    .context("Unknown object")?;
                shape.params.spacing = number(&settings["spacing"], MIN_SPACING, 5.0)?;
                shape.params.angle = number(&settings["angle"], -360.0, 360.0)?;
                shape.params.len = number(&settings["length"], MIN_LEN, 12.0)?;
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
    let n = value.as_f64().context("Enter a number")?;
    ensure!(
        (min..=max).contains(&n),
        "Enter a value from {min} to {max}"
    );
    Ok(Some(n))
}
