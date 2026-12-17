//! Master Digitizer Agent craft engine: industry playbook, headless physical
//! & visual diagnostics (Set-of-Mark, density map, cut report), atomic document
//! craft operations, and end-to-end auto-digitizing pipeline shared by Web, CLI,
//! and Desktop Studio.

pub mod inspect;
pub mod llm;
pub mod ops;
pub mod pipeline;
pub mod playbook;
pub mod route;

pub use llm::AiConfig;
pub use pipeline::{
    AnalyzeResult, AutoDigitizeRequest, AutoDigitizeResult, ClarifyOption, ClarifyQuestion,
    IntakeDecision, ProgressEvent, PurifyOverride, RefineRequest, RefineResult, RoundRecord,
    TrimGoal, analyze_artwork, auto_digitize, refine_document,
};
pub use route::{MachineClass, plan_design_optimized};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::params::Kind;
    use serde_json::json;

    fn sample_craft_svg() -> &'static str {
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="60mm" viewBox="0 0 60 60">
  <path id="wide_fill" d="M2,2 L26,2 L26,26 L2,26 Z" fill="#1e3a5f"/>
  <path id="narrow_bar" d="M30,4 L54,4 L54,7 L30,7 Z" fill="#d94826"/>
  <path id="holed_frame" d="M30,12 L54,12 L54,36 L30,36 Z M35,17 L49,17 L49,31 L35,31 Z" fill="#1e3a5f" fill-rule="evenodd"/>
  <path id="rail_satin_rails=1+2" d="M4,34 L24,34 M4,37 L24,37" fill="none" stroke="#f2c94c" stroke-width="0.5"/>
  <path id="fine_vein" d="M4,46 L24,46 L24,54" fill="none" stroke="#f2efd6" stroke-width="0.4"/>
</svg>"##
    }

    #[test]
    fn ops_physical_guardrails_for_run_and_satin() {
        let mut doc = Document::from_svg(sample_craft_svg(), "guardrail_test", None).unwrap();
        assert_eq!(doc.shapes.len(), 5);

        // Attempt invalid Kind::Run on closed fill (0) and 2-rail satin stroke (3),
        // alongside valid Kind::Run on open 1-line stroke (4), plus spacing update.
        let summary = ops::apply_ops(
            &mut doc,
            &[
                json!({"op": "set_object", "indices": [0, 3, 4], "kind": "run", "spacing": 0.46}),
                json!({"op": "set_object", "indices": [0, 1, 2], "kind": "satin"}),
            ],
        );
        assert_eq!(summary.applied, 2);

        // Wide fill (0): neither Run nor Satin allowed; spacing still applied.
        assert_ne!(doc.shapes[0].params.kind, Some(Kind::Run));
        assert_ne!(doc.shapes[0].params.kind, Some(Kind::Satin));
        assert_eq!(doc.shapes[0].params.spacing, Some(0.46));

        // Narrow 0-hole bar (1): Satin allowed!
        assert_eq!(doc.shapes[1].params.kind, Some(Kind::Satin));

        // Holed frame (2): Satin rejected!
        assert_ne!(doc.shapes[2].params.kind, Some(Kind::Satin));

        // Two-rail satin stroke (3): Run rejected; spacing still applied!
        assert!(doc.shapes[3].params.rails.is_some());
        assert_ne!(doc.shapes[3].params.kind, Some(Kind::Run));
        assert_eq!(doc.shapes[3].params.spacing, Some(0.46));

        // Open single-centerline stroke (4): Run allowed!
        assert_eq!(doc.shapes[4].params.kind, Some(Kind::Run));
    }

    #[test]
    fn ops_uid_stability_across_deletions_and_doc_settings() {
        let mut doc = Document::from_svg(sample_craft_svg(), "uid_test", None).unwrap();
        let target_uid = doc.shapes[2].uid;

        let summary = ops::apply_ops(
            &mut doc,
            &[
                json!({"op": "delete_objects", "indices": [0]}),
                json!({"op": "set_object", "indices": [2], "angle": 60.0, "underlay": false}),
                json!({"op": "set_document", "remove_overlaps": true, "blend_mm": 4.5}),
            ],
        );
        assert_eq!(summary.applied, 3);
        assert_eq!(doc.shapes.len(), 4);

        let moved = doc.shapes.iter().find(|s| s.uid == target_uid).unwrap();
        assert_eq!(moved.params.angle, Some(60.0));
        assert_eq!(moved.params.underlay, Some(false));
        assert!(doc.settings.remove_overlaps);
        assert!((doc.settings.blend_mm - 4.5).abs() < 1e-6);
    }

    #[test]
    fn ops_transform_and_offset_objects_scale_each_island_in_place() {
        // Two separate 10x10 mm spots merged inside ONE compound `<path>`:
        // spot A centered at (10, 10), spot B centered at (40, 10).
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="30mm" viewBox="0 0 60 30">
  <path id="spots" d="M5,5 L15,5 L15,15 L5,15 Z M35,5 L45,5 L45,15 L35,15 Z" fill="#d8e0d8"/>
</svg>"##;
        let mut doc = Document::from_svg(svg, "xform_test", None).unwrap();
        let before_boxes: Vec<crate::geom::Bounds> = match &doc.shapes[0].geometry {
            crate::svg::Geometry::Fill { rings, .. } => rings
                .iter()
                .map(|r| {
                    let mut b = crate::geom::Bounds::empty();
                    for &p in r {
                        b.add(p);
                    }
                    b
                })
                .collect(),
            _ => panic!("expected fill"),
        };
        let summary = ops::apply_ops(
            &mut doc,
            &[json!({"op": "transform_objects", "indices": [0], "scale": 0.8, "per_island": true})],
        );
        assert_eq!(summary.applied, 1);
        let crate::svg::Geometry::Fill { rings, .. } = &doc.shapes[0].geometry else {
            panic!("expected fill");
        };
        assert_eq!(rings.len(), 2, "both spot islands must remain intact");
        for (ring, bb) in rings.iter().zip(&before_boxes) {
            let mut b = crate::geom::Bounds::empty();
            for &p in ring {
                b.add(p);
            }
            let cx = 0.5 * (b.min.x + b.max.x);
            let cy = 0.5 * (b.min.y + b.max.y);
            let exp_cx = 0.5 * (bb.min.x + bb.max.x);
            let exp_cy = 0.5 * (bb.min.y + bb.max.y);
            assert!((cx - exp_cx).abs() < 1.5, "island center x should stay at {exp_cx}, got {cx}");
            assert!((cy - exp_cy).abs() < 1.5, "island center y should stay at {exp_cy}, got {cy}");
            assert!((b.width() - bb.width() * 0.8).abs() < 2.0, "island width should scale to 0.8x, got {}", b.width());
            assert!((b.height() - bb.height() * 0.8).abs() < 2.0, "island height should scale to 0.8x, got {}", b.height());
        }

        // Also test morphological offset_objects (-0.5 mm shrink -> 8mm -> 7mm = 70 units).
        let off = ops::apply_ops(
            &mut doc,
            &[json!({"op": "offset_objects", "indices": [0], "delta_mm": -0.5})],
        );
        assert_eq!(off.applied, 1);

        // Closed Geometry::Stroke requested as `kind: "fill"` must convert to real Geometry::Fill!
        let ring_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="30mm" viewBox="0 0 30 30">
  <path id="hollow_tip" d="M8,8 L22,8 L22,22 L8,22 Z" fill="none" stroke="#c8d8b0" stroke-width="0.6"/>
</svg>"##;
        let mut rdoc = Document::from_svg(ring_svg, "stroke_to_fill", None).unwrap();
        assert!(matches!(rdoc.shapes[0].geometry, crate::svg::Geometry::Stroke { .. }));
        let conv = ops::apply_ops(
            &mut rdoc,
            &[json!({"op": "set_object", "indices": [0], "kind": "fill"})],
        );
        assert_eq!(conv.applied, 1);
        assert!(
            matches!(rdoc.shapes[0].geometry, crate::svg::Geometry::Fill { .. }),
            "closed stroke set to kind=fill must become real solid Geometry::Fill"
        );

        // 2-rail Satin (`rails=1+2`) requested as `kind: "fill"` must stitch rails into real Geometry::Fill!
        let rail_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="30mm" viewBox="0 0 30 30">
  <path id="tip_spot_satin_rails=1+2" d="M6,10 L24,10 M6,14 L24,14" fill="none" stroke="#c8d8b0" stroke-width="0.5"/>
</svg>"##;
        let mut sdoc = Document::from_svg(rail_svg, "rail_to_fill", None).unwrap();
        assert!(sdoc.shapes[0].params.rails.is_some());
        let sconv = ops::apply_ops(
            &mut sdoc,
            &[json!({"op": "set_object", "indices": [0], "kind": "fill"})],
        );
        assert_eq!(sconv.applied, 1);
        assert!(
            matches!(sdoc.shapes[0].geometry, crate::svg::Geometry::Fill { .. }),
            "2-rail satin set to kind=fill must stitch into real solid Geometry::Fill"
        );
        assert!(sdoc.shapes[0].params.rails.is_none());
    }

    #[test]
    fn inspect_report_renderers_and_regression_guardrails() {
        let doc = Document::from_svg(sample_craft_svg(), "inspect_test", None).unwrap();
        let design = doc.plan();
        let report = inspect::DesignReport::analyze(&doc, &design);

        assert_eq!(report.object_count, 5);
        assert!(report.stitches > 100);
        assert!(report.objects[3].has_rails);
        assert!(!report.objects[4].has_rails);

        let som_png = inspect::render_som_artwork_png(&doc, &report, 320).unwrap();
        assert!(som_png.starts_with(b"\x89PNG"));
        let diag_png = inspect::render_stitch_diagnostic_png(&doc, &design, 320, true, true)
            .unwrap();
        assert!(diag_png.starts_with(b"\x89PNG"));

        // Verify TrueView 3D renderer produces zero NaN-black RGB(0,0,0) artifacts on bright thread!
        let white_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="30mm" viewBox="0 0 30 30">
  <path id="white_petal" d="M4,4 L26,4 L26,26 L4,26 Z" fill="#f9f6ee"/>
</svg>"##;
        let wdoc = Document::from_svg(white_svg, "white_3d", None).unwrap();
        let wdesign = wdoc.plan();
        let tv_png = inspect::render_trueview_3d_png(&wdoc, &wdesign, 360).unwrap();
        let pm = resvg::tiny_skia::Pixmap::decode_png(&tv_png).unwrap();
        let black_pixels = pm
            .pixels()
            .iter()
            .filter(|p| p.red() < 20 && p.green() < 20 && p.blue() < 20)
            .count();
        assert_eq!(
            black_pixels, 0,
            "TrueView 3D white embroidery must have 0 black NaN/shadow-buildup pixels"
        );

        // Regression guardrail checks.
        let mut better = report.clone();
        better.trims = report.trims.saturating_sub(1);
        assert!(inspect::regression_reason(&report, &better, 1).is_none());

        let mut empty = report.clone();
        empty.stitches = 10;
        assert!(inspect::regression_reason(&report, &empty, 1).is_some());

        let mut normal_border_bump = report.clone();
        normal_border_bump.density_peak = 11.1;
        assert!(
            inspect::regression_reason(&report, &normal_border_bump, 1).is_none(),
            "normal satin border rim density (11.1/mm²) must NOT trigger rollback"
        );
        let mut density_spike = report.clone();
        density_spike.density_peak = report.density_peak.max(15.5) + 2.0;
        assert!(inspect::regression_reason(&report, &density_spike, 1).is_some());

        // Intermediate trim fluctuations during Round 1/2 craft edits are NOT prematurely
        // rolled back before Stage 5 zero-trim routing runs.
        let mut trim_shift_r1 = report.clone();
        trim_shift_r1.trims = report.trims + 12;
        assert!(inspect::regression_reason(&report, &trim_shift_r1, 1).is_none());

        // Unified production overhead time cost function check:
        // Single-needle penalizes color changes heavily (35s vs 6s/trim),
        // while multi-needle prefers 1 extra needle switch (1.5s) to save even 1 trim (6s).
        assert!(
            route::production_overhead_secs(5, 4, route::MachineClass::MultiNeedle)
                < route::production_overhead_secs(6, 3, route::MachineClass::MultiNeedle)
        );
        assert!(
            route::production_overhead_secs(6, 3, route::MachineClass::SingleNeedle)
                < route::production_overhead_secs(5, 4, route::MachineClass::SingleNeedle)
        );
    }

    #[test]
    fn llm_extract_json_object_handles_fences_and_prose() {
        let plain = r#"{"satisfied": true, "ops": []}"#;
        assert_eq!(llm::extract_json_object(plain).unwrap()["satisfied"], true);

        let fenced = "Here is the plan:\n```json\n{\"target_colors\": 5}\n```\nDone.";
        assert_eq!(
            llm::extract_json_object(fenced).unwrap()["target_colors"],
            5
        );

        let wrapped = "Analysis first {\"assessment_zh\": \"ok\", \"ops\": [{\"op\": \"group_colors\"}]} trailing text";
        let v = llm::extract_json_object(wrapped).unwrap();
        assert_eq!(v["assessment_zh"], "ok");
        assert_eq!(v["ops"][0]["op"], "group_colors");
    }

    #[test]
    fn route_optimized_and_patch_first_reduce_or_preserve_trims() {
        // Multi-island light patches interleaved with a large connected dark base:
        // planarizing + patch-first underpathing should collapse color blocks cleanly
        // without dropping stitches or panicking.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="60mm" viewBox="0 0 60 60">
  <path id="base_dark" d="M2,2 L58,2 L58,58 L2,58 Z" fill="#183828"/>
  <path id="patch_a" d="M6,6 L20,6 L20,20 L6,20 Z" fill="#f2efd6"/>
  <path id="mid_green" d="M24,10 L36,10 L36,50 L24,50 Z" fill="#6ab02a"/>
  <path id="patch_b" d="M40,6 L54,6 L54,20 L40,20 Z" fill="#f2efd6"/>
  <path id="patch_c" d="M6,40 L20,40 L20,54 L6,54 Z" fill="#f2efd6"/>
  <path id="patch_d" d="M40,40 L54,40 L54,54 L40,54 Z" fill="#f2efd6"/>
</svg>"##;
        let mut doc = Document::from_svg(svg, "patch_first_test", None).unwrap();
        let before = doc.plan();
        let (after, _note) =
            route::polish_zero_trim_routes(&mut doc, true, route::MachineClass::SingleNeedle);
        assert!(after.stitch_count() > 200);
        assert!(
            after.trim_count() <= before.trim_count(),
            "optimized trims ({}) must not exceed plain trims ({})",
            after.trim_count(),
            before.trim_count()
        );
        assert!(
            after.blocks.len() <= 3,
            "3 unique colors should collapse to <= 3 color blocks, got {}",
            after.blocks.len()
        );
    }

    #[test]
    fn feature1_allow_reorder_ordered_unlocks_region_tour() {
        // Explicit `_o=0,1,2` order tags (as emitted by Document::sync after reordering):
        // without `allow_reorder_ordered`, region_tour skips reordering and leaves 1 trim;
        // with `plan_design_optimized` (`allow_reorder_ordered = true`), light islands sew
        // before the dark bridge and drop to 0 trims!
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="15mm" viewBox="0 0 30 15">
  <path id="center_o=0" fill="#0d3a0d" d="M10 0H20V15H10Z"/>
  <path id="left_o=1" fill="#b5d991" d="M0 0H10V15H0Z"/>
  <path id="right_o=2" fill="#b5d991" d="M20 0H30V15H20Z"/>
</svg>"##;
        let doc = Document::from_svg(svg, "ordered_unlock", None).unwrap();
        assert_eq!(doc.shapes[0].params.order, Some(0));
        let plain = doc.plan();
        assert_eq!(plain.trim_count(), 1, "plain plan keeps 1 cut across center");
        let opt = route::plan_design_optimized(&doc, 12.0);
        assert_eq!(
            opt.trim_count(),
            0,
            "unlocked region_tour must reorder _o=N blocks to achieve 0 trims"
        );
    }

    #[test]
    fn feature3_optimize_internal_trim_angles_eliminates_splits() {
        // A wide shallow V-dip (slope ~16°) at 0° splits into 3 horizontal scanline sections,
        // while tilting within ±25° (e.g. ±24°) makes the edge monotone and collapses to 1 section.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="30mm" viewBox="0 0 50 30">
  <path id="notch_a=0" fill="#2c5aa0" d="M4,4 L16,4 L25,6.5 L34,4 L46,4 L46,24 L4,24 Z"/>
</svg>"##;
        let mut doc = Document::from_svg(svg, "angle_opt", None).unwrap();
        let note = route::optimize_internal_trim_angles(&mut doc);
        assert!(
            note.is_some(),
            "dynamic ±25° angle optimizer should find a split-free tilt for notched fill"
        );
        let new_angle = doc.shapes[0].params.angle.unwrap();
        assert!(
            new_angle.abs() > 1.0,
            "angle should be nudged away from 0°, got {new_angle}"
        );
    }

    #[test]
    fn feature4_skeletonize_thin_outlines_converts_cartoon_ink_ribbon() {
        // Thin 0.9 mm dark-brown cartoon outline frame with an interior divider bar
        // (multiple holes -> Tatami splits into many sections and trims), sitting over
        // two solid body fills.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="50mm" viewBox="0 0 50 50">
  <path id="body_fill" fill="#e6b87d" d="M6,6 L44,6 L44,44 L6,44 Z"/>
  <path id="ink_frame" fill="#3b281c" fill-rule="evenodd" d="M5,5 L45,5 L45,45 L5,45 Z M6,6 L24.5,6 L24.5,44 L6,44 Z M25.5,6 L44,6 L44,44 L25.5,44 Z"/>
</svg>"##;
        let mut doc = Document::from_svg(svg, "skel_test", None).unwrap();
        let before = route::plan_design_optimized(&doc, 12.0).trim_count();
        let note = route::skeletonize_thin_outlines_to_strokes(&mut doc, 12.0, true);
        let after = route::plan_design_optimized(&doc, 12.0).trim_count();
        assert!(
            after <= before,
            "skeletonize must never worsen trims: before={before} after={after}"
        );
        if note.is_some() {
            assert!(
                doc.shapes
                    .iter()
                    .any(|s| s.id.starts_with("skel_outline_") && matches!(s.geometry, crate::svg::Geometry::Stroke { .. })),
                "accepted skeletonization should emit a unified skel_outline_ stroke"
            );
            assert!(after < before, "accepted skeletonization must strictly cut trims");
        }
    }

    #[test]
    fn feature6_chain_dense_dot_clusters_eliminates_stamen_trims() {
        // 10 tiny yellow r=3 stamen strokes packed inside a red flower center fill.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="40mm" viewBox="0 0 40 40">
  <path id="rose_petal" fill="#c92a2a" d="M4,4 L36,4 L36,36 L4,36 Z"/>
  <path id="stamens_run_l=1.6_r=3" fill="none" stroke="#f5c542" stroke-width="0.5"
        d="M12,12 L14,13 M16,12 L18,13 M20,12 L22,13 M24,12 L26,13 M12,16 L14,17 M16,16 L18,17 M20,16 L22,17 M24,16 L26,17 M15,20 L17,21 M21,20 L23,21"/>
</svg>"##;
        let mut doc = Document::from_svg(svg, "stamen_chain", None).unwrap();
        let before = doc.plan().trim_count();
        assert!(before >= 8, "un-chained 10 stamens should have >= 8 trims, got {before}");
        let note = route::chain_dense_dot_clusters(&mut doc, 12.0, true);
        assert!(note.is_some(), "dense stamen cluster inside fill must be chained");
        let after = route::plan_design_optimized(&doc, 12.0).trim_count();
        assert_eq!(
            after, 0,
            "chained stamen cluster inside fill must sew with 0 trims (was {before})"
        );
    }

    #[test]
    fn feature7_machine_class_parsing_and_inference() {
        assert_eq!(
            route::MachineClass::from_str_loose("single"),
            route::MachineClass::SingleNeedle
        );
        assert_eq!(
            route::MachineClass::from_str_loose("multi"),
            route::MachineClass::MultiNeedle
        );
        assert_eq!(
            route::MachineClass::from_str_loose("commercial"),
            route::MachineClass::MultiNeedle
        );
        assert_eq!(
            route::MachineClass::infer_from_machine_id(Some("brother_m370m")),
            route::MachineClass::SingleNeedle
        );
        assert_eq!(
            route::MachineClass::infer_from_machine_id(Some("melco_bravo")),
            route::MachineClass::MultiNeedle
        );
        assert_eq!(
            route::MachineClass::infer_from_machine_id(Some("tajima_sai")),
            route::MachineClass::MultiNeedle
        );
        assert_eq!(
            route::MachineClass::infer_from_machine_id(Some("brother_pr680w")),
            route::MachineClass::MultiNeedle
        );
    }

    #[test]
    fn audit_tables_detect_near_duplicate_colors_and_mixed_stitch_groups() {
        // Dark green base fill + dark green outer border (should NOT trigger mixed-stitch alarm!),
        // plus 2 light silver-green Fill spots and 1 near-duplicate 2-rail Satin tip spot (MUST trigger both!).
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="60mm" viewBox="0 0 60 60">
  <path id="leaf_base" fill="#235c2a" d="M5,5 L55,5 L55,55 L5,55 Z"/>
  <path id="spot_a" fill="#e1ece0" d="M12,12 L24,12 L24,22 L12,22 Z"/>
  <path id="spot_b" fill="#e1ece0" d="M32,12 L44,12 L44,22 L32,22 Z"/>
  <path id="tip_spot_satin_rails=1+2" fill="none" stroke="#cfdcd0" stroke-width="0.4"
        d="M14,40 L22,40 M14,43 L22,43"/>
  <path id="edge_border_satin" fill="none" stroke="#235c2a" stroke-width="2.0"
        d="M5,5 L55,5 L55,55 L5,55 Z"/>
</svg>"##;
        let doc = Document::from_svg(svg, "audit_test", None).unwrap();
        let design = doc.plan();
        let report = inspect::DesignReport::analyze(&doc, &design);
        let ctx = report.prompt_context_json(&doc);

        let groups = ctx["color_groups"].as_array().unwrap();
        assert_eq!(groups.len(), 3, "should group 3 distinct thread hexes");

        let near_dups = ctx["near_duplicate_colors"].as_array().unwrap();
        assert_eq!(near_dups.len(), 1, "should flag #cfdcd0 vs #e1ece0");
        assert_eq!(near_dups[0]["minor_hex"], "#cfdcd0");
        assert_eq!(near_dups[0]["major_hex"], "#e1ece0");

        let mixed = ctx["mixed_stitch_groups"].as_array().unwrap();
        assert_eq!(
            mixed.len(),
            1,
            "only the light-spot cluster should trigger mixed_stitch_groups (outer border excluded)"
        );
        assert_eq!(mixed[0]["anchor_color"], "#e1ece0");
        assert_eq!(mixed[0]["dominant_kind"], "fill");
        assert_eq!(mixed[0]["outliers"][0]["kind"], "satin");
        assert_eq!(mixed[0]["outliers"][0]["indices"], json!([3]));
        assert_eq!(mixed[0]["outliers"][0]["any_has_rails"], true);

        // Chained single-batch Chief Digitizer fix: recolor_merge + unify satin->fill + transform all spots.
        let mut doc2 = doc.clone();
        let batch = vec![
            json!({"op": "recolor_merge", "from_color": "#cfdcd0", "to_color": "#e1ece0"}),
            json!({"op": "set_object", "indices": [1, 2, 3], "kind": "fill", "angle": 45.0, "underlay": false}),
            json!({"op": "transform_objects", "indices": [1, 2, 3], "scale": 0.85, "per_island": true}),
        ];
        let summary = ops::apply_ops(&mut doc2, &batch);
        assert_eq!(summary.applied, 3, "all 3 chained ops must succeed: {:?}", summary.logs);
        assert!(
            matches!(doc2.shapes[3].geometry, crate::svg::Geometry::Fill { .. }),
            "2-rail tip spot must now be a real solid Geometry::Fill"
        );
        let report2 = inspect::DesignReport::analyze(&doc2, &doc2.plan());
        let ctx2 = report2.prompt_context_json(&doc2);
        assert_eq!(ctx2["near_duplicate_colors"].as_array().unwrap().len(), 0);
        assert_eq!(ctx2["mixed_stitch_groups"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn planarize_never_buries_thin_veins_under_dark_base_fill() {
        // Dark-green continuous leaf base + 4 light silver spots + 1.2 mm bright yellow-green
        // branching vein Fill on top + outer border. Planarization + patch-first reordering
        // must NEVER move the uncarved thin yellow-green veins underneath the dark-green base!
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="80mm" viewBox="0 0 60 80">
  <path id="leaf_base" fill="#235c2a" d="M5,5 L55,5 L55,75 L5,75 Z"/>
  <path id="spot_1" fill="#d8e6d0" d="M10,12 L22,12 L22,24 L10,24 Z"/>
  <path id="spot_2" fill="#d8e6d0" d="M38,12 L50,12 L50,24 L38,24 Z"/>
  <path id="spot_3" fill="#d8e6d0" d="M10,50 L22,50 L22,62 L10,62 Z"/>
  <path id="spot_4" fill="#d8e6d0" d="M38,50 L50,50 L50,62 L38,62 Z"/>
  <path id="yellow_midrib_vein" fill="#bed338" d="M29.4,8 L30.6,8 L30.6,72 L29.4,72 Z"/>
  <path id="edge_border_satin" fill="none" stroke="#bed338" stroke-width="1.8" d="M5,5 L55,5 L55,75 L5,75 Z"/>
</svg>"##;
        let mut doc = Document::from_svg(svg, "vein_occlusion_test", None).unwrap();
        let (design, _note) =
            route::polish_zero_trim_routes(&mut doc, true, route::MachineClass::SingleNeedle);

        let dark_green = [0x23, 0x5c, 0x2a];
        let yellow_vein = [0xbe, 0xd3, 0x38];
        let last_dark_block = design
            .blocks
            .iter()
            .rposition(|b| b.color == dark_green)
            .expect("dark base block must exist");
        let last_yellow_block = design
            .blocks
            .iter()
            .rposition(|b| b.color == yellow_vein)
            .expect("yellow vein block must exist");
        assert!(
            last_yellow_block > last_dark_block,
            "thin yellow-green veins must sew AFTER dark-green base fill (dark={last_dark_block}, yellow={last_yellow_block})"
        );
        // Also verify the vein shape itself is still present and sewn after leaf_base in doc order.
        let base_pos = doc.shapes.iter().position(|s| s.id.contains("leaf_base")).unwrap();
        let vein_pos = doc
            .shapes
            .iter()
            .position(|s| s.id.contains("yellow_midrib_vein") || s.id.starts_with("skel_outline_"))
            .expect("yellow vein shape must survive route polish");
        assert!(
            vein_pos > base_pos,
            "vein shape (idx={vein_pos}) must stay above leaf_base (idx={base_pos})"
        );
    }

    #[test]
    fn first_principles_dag_and_visible_color_conservation_gate() {
        // 3-layer stack: A (dark base) < B (1.2 mm middle stripe) < C (broad top white patch covering B's center).
        // Old Tier-A/Tier-B bucketing would wrongly flip B above C; DAG topological ordering must
        // preserve BOTH A < B and B < C, AND `preserves_visible_colors` must veto burying B under A.
        let svg_good = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="50mm" viewBox="0 0 50 50">
  <path id="base_a" fill="#1e4d2b" d="M4,4 L46,4 L46,46 L4,46 Z"/>
  <path id="mid_stripe_b" fill="#bed338" d="M24.4,6 L25.6,6 L25.6,44 L24.4,44 Z"/>
  <path id="top_badge_c" fill="#f0f4ee" d="M16,16 L34,16 L34,34 L16,34 Z"/>
</svg>"##;
        let svg_buried = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="50mm" viewBox="0 0 50 50">
  <path id="mid_stripe_b" fill="#bed338" d="M24.4,6 L25.6,6 L25.6,44 L24.4,44 Z"/>
  <path id="base_a" fill="#1e4d2b" d="M4,4 L46,4 L46,46 L4,46 Z"/>
  <path id="top_badge_c" fill="#f0f4ee" d="M16,16 L34,16 L34,34 L16,34 Z"/>
</svg>"##;
        let mut doc = Document::from_svg(svg_good, "dag_3layer", None).unwrap();
        let good_design = doc.plan();
        let buried_design = Document::from_svg(svg_buried, "dag_buried", None)
            .unwrap()
            .plan();

        // Conservation gate MUST reject the buried design where dark base hides the yellow stripe.
        assert!(
            !route::preserves_visible_colors(&good_design, &buried_design),
            "visible color conservation gate must veto designs that bury an existing color"
        );
        assert!(
            route::preserves_visible_colors(&good_design, &good_design),
            "identical design must pass visible color conservation gate"
        );

        // Full route polish must preserve top-surface visibility of ALL 3 colors.
        let (opt_design, _note) =
            route::polish_zero_trim_routes(&mut doc, true, route::MachineClass::SingleNeedle);
        assert!(
            route::preserves_visible_colors(&good_design, &opt_design),
            "optimized design must preserve visible color coverage of all 3 layers"
        );
    }

    #[test]
    fn ai_structural_brush_and_segmented_outer_border() {
        // Two-tone variegated leaf (left half dark green, right half bright lime).
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="60mm" viewBox="0 0 50 60">
  <path id="left_dark" fill="#1b4d24" d="M5,5 L25,5 L25,55 L5,55 Z"/>
  <path id="right_lime" fill="#a8d828" d="M25,5 L45,5 L45,55 L25,55 Z"/>
</svg>"##;
        let mut doc = Document::from_svg(svg, "brush_and_seg_border", None).unwrap();
        let batch = vec![
            json!({
                "op": "add_border_satin",
                "width_mm": 1.6,
                "segmented": true,
                "spacing": 0.40
            }),
            json!({
                "op": "add_stroke_path",
                "points_mm": [[0.0, -22.0], [1.0, 0.0], [0.0, 22.0]],
                "kind": "satin",
                "width_mm": 1.8,
                "taper_start": 0.65,
                "taper_end": 1.0,
                "color": "#a8d828",
                "spacing": 0.40,
                "smooth": true
            }),
        ];
        let summary = ops::apply_ops(&mut doc, &batch);
        assert_eq!(summary.applied, 2, "both ops must succeed: {:?}", summary.logs);

        // 1) Segmented border should produce >= 2 distinct-color `edge_craft_*` border arcs.
        let border_colors: std::collections::HashSet<[u8; 3]> = doc
            .shapes
            .iter()
            .filter(|s| s.id.starts_with("edge_craft_"))
            .map(|s| s.params.thread.unwrap_or(s.color))
            .collect();
        assert_eq!(
            border_colors.len(),
            2,
            "segmented border over 2-tone leaf must emit 2 distinct rim colors, got {:?}",
            border_colors
        );

        // 2) Tapered satin structural path must exist BEFORE the outer borders and stitch cleanly.
        let path_idx = doc
            .shapes
            .iter()
            .position(|s| s.id.starts_with("craft_path_"))
            .expect("add_stroke_path must add craft_path_*");
        let first_border_idx = doc
            .shapes
            .iter()
            .position(|s| s.id.starts_with("edge_craft_"))
            .unwrap();
        assert!(
            path_idx < first_border_idx,
            "structural path (idx={path_idx}) must tuck before outer border (idx={first_border_idx})"
        );
        let plan = doc.plan();
        assert!(
            plan.per_shape.get(path_idx).copied().unwrap_or(0) > 40,
            "tapered satin structural midrib must generate real stitches"
        );
    }
}
