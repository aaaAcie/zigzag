use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zigzag::checks::{self, Level};
use zigzag::design::Design;
use zigzag::document::Document;
use zigzag::formats::preview;
use zigzag::params::FABRICS;

#[derive(Parser)]
#[command(
    name = "zigzag",
    version,
    about = "SVG → embroidery (PES, DST, Brother Skitch)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Trace a raster into editable source SVG paths (unlike `convert -o svg`, which writes a stitch preview).
    Trace {
        input: PathBuf,
        #[arg(short, long = "out", required = true)]
        out: PathBuf,
        #[arg(long, default_value_t = 6, value_parser = clap::value_parser!(u32).range(2..=10))]
        colors: u32,
        #[arg(long, default_value_t = 80.0)]
        width: f64,
        /// Merge foreground details smaller than this area across the trace.
        #[arg(long, default_value_t = 1.0)]
        speckle: f64,
        /// Preserve finer region boundaries at higher values (0–100).
        #[arg(long, default_value_t = 60.0)]
        detail: f64,
        /// JSON with source-pixel mask corrections and optional main-vein points.
        #[arg(long)]
        guides: Option<PathBuf>,
        /// Save editable guidance, including a proposed axis if none was supplied.
        #[arg(long)]
        write_guides: Option<PathBuf>,
        /// Write an inspection PNG of the corrected foreground on the source.
        #[arg(long)]
        mask_overlay: Option<PathBuf>,
        /// Write an inspection PNG of the axis and directions measured from the source.
        #[arg(long)]
        direction_overlay: Option<PathBuf>,
        /// Assign stitches from the automatically measured direction and axis.
        #[arg(long)]
        directional: bool,
        /// Use contour fills, satin borders and satin for a detected main ridge.
        #[arg(long, requires = "directional")]
        contour: bool,
        /// First-principles MAT + ETF layered embroidery (wide Tatami + narrow Satin + fine Triple-Run).
        #[arg(long)]
        layered: bool,
        /// Directionality-aware streamline needle-painting (Liu et al. 2023 ETF streamlines).
        #[arg(long)]
        streamline: bool,
        /// Contrast-aware speckle cleanup preset: preserve_fine, balanced, or simplify_speckles.
        #[arg(long, default_value = "balanced")]
        cleanup: String,
        /// Compare safer short-stitch and color-aware travel settings for the generated design.
        #[arg(long, requires = "directional")]
        optimize_routes: bool,
    },
    /// Convert an SVG (or a PNG, JPEG, WebP, GIF, BMP or TIFF logo, traced first). Output format comes from each file extension:
    /// .pes .dst .exp .jef .vp3 .pec .pen (Skitch stream), .emb (Wilcom),
    /// .svg or .png (stitch preview), .html (worksheet).
    Convert {
        input: PathBuf,
        #[arg(short, long = "out", required = true)]
        out: Vec<PathBuf>,
        /// The hoop for previews and checks, in mm: WIDTHxHEIGHT (130x180)
        /// or one number for a square. Default: the hoop saved in the file
        /// (100 × 100 if none).
        #[arg(long, value_parser = parse_hoop)]
        hoop: Option<(f64, f64)>,
        /// Beside each machine file, write FILE.objects.json: which object
        /// each stitch, jump and trim in it is for.
        #[arg(long)]
        objects: bool,
        /// Place another file in the design, as File › Place does: a
        /// machine file (PES, PEC, DST, EXP, JEF or VP3) at the size it was
        /// digitized, or an SVG or image. Centered in the hoop, or FILE@X,Y
        /// for a center X mm right of and Y mm below the hoop's. Repeat for
        /// more; each is sewn after the ones before.
        #[arg(long, value_name = "FILE[@X,Y]", value_parser = parse_place)]
        place: Vec<(PathBuf, Option<(f64, f64)>)>,
        #[command(flatten)]
        settings: SettingsArgs,
    },
    /// Print stitch statistics and design checks for an SVG.
    Info {
        input: PathBuf,
        #[command(flatten)]
        settings: SettingsArgs,
    },
    /// List fabric presets.
    Fabrics,
    /// List the machines a design can be set up for (`--machine`).
    Machines,
    /// List the Skitch conversation in a Bluetooth recording of Artspira
    /// (iPhone PacketLogger .pklg, or Android btsnoop_hci.log), to work out
    /// undocumented commands such as the machine settings.
    Capture {
        file: PathBuf,
        /// Also the upload's data chunks and the status polling.
        #[arg(long)]
        all: bool,
        /// Every ATT write, read and notification, not just the Skitch's.
        #[arg(long)]
        raw: bool,
    },
    /// Talk to a Brother Skitch (PP1) over Bluetooth.
    Skitch {
        #[command(subcommand)]
        cmd: SkitchCmd,
        /// Only connect to a machine whose Bluetooth name contains this.
        #[arg(long, global = true)]
        name: Option<String>,
        /// Seconds to scan for the machine.
        #[arg(long, global = true, default_value_t = 10)]
        scan: u64,
    },
    /// Serve the Web editor locally with native Rust tracing, planning, export and disk library.
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        #[arg(short, long, default_value_t = 8080)]
        port: u16,
        #[arg(long)]
        web_dir: Option<PathBuf>,
    },
    /// End-to-end Master Digitizer Agent: target image -> conditional purification ->
    /// object-level stitch planning -> multi-round visual/density/trim refinement -> embroidery files.
    AutoDigitize {
        /// Target reference artwork or photo (PNG, JPG, WebP, etc.).
        input: PathBuf,
        /// Output file(s): .pes .dst .exp .jef .vp3 .emb .html, or .svg (editable stitch-plan SVG).
        #[arg(short, long = "out", required = true)]
        out: Vec<PathBuf>,
        /// Target artwork width in mm (defaults to 80% of hoop).
        #[arg(long)]
        width: Option<f64>,
        /// Hoop size WIDTHxHEIGHT in mm (default 100x100).
        #[arg(long, value_parser = parse_hoop, default_value = "100x100")]
        hoop: (f64, f64),
        /// Fabric preset (standard, thin-cap, structured-cap, knit).
        #[arg(long, default_value = "standard")]
        fabric: String,
        /// Optional machine profile id (see `zigzag machines`).
        #[arg(long)]
        machine: Option<String>,
        /// Optimize for commercial multi-needle machines (allow splitting a covering
        /// color block when it saves >= 4 trims per extra needle switch).
        #[arg(long)]
        multi_needle: bool,
        /// Max LLM craft refinement rounds (1..=3).
        #[arg(long, default_value_t = 2)]
        rounds: usize,
        /// Purification policy: auto (default), skip, or force.
        #[arg(long, default_value = "auto")]
        purify: String,
        /// Optional extra craft notes for the Master Digitizer Agent.
        #[arg(long, default_value = "")]
        notes: String,
        /// Write final stitch preview PNG.
        #[arg(long)]
        preview: Option<PathBuf>,
        /// Write baseline (pre-refinement) stitch preview PNG for A/B comparison.
        #[arg(long)]
        baseline_preview: Option<PathBuf>,
        /// Write density + trim hotspot overlay PNG.
        #[arg(long)]
        density_preview: Option<PathBuf>,
        /// Write full JSON craft report (intake, baseline vs final metrics, per-round decisions).
        #[arg(long)]
        report: Option<PathBuf>,
        /// Override OpenAI-compatible proxy base URL (default http://127.0.0.1:8317).
        #[arg(long)]
        base_url: Option<String>,
        /// Override vision chat model (default gpt-6.1-sol).
        #[arg(long)]
        chat_model: Option<String>,
    },
}

/// Override settings saved in the file.
#[derive(clap::Args)]
struct SettingsArgs {
    /// Fabric preset (see `zigzag fabrics`).
    #[arg(long)]
    fabric: Option<String>,
    /// The machine the design is for (see `zigzag machines`): the design
    /// goes in the machine's default hoop unless it's already in one of
    /// its hoops.
    #[arg(long)]
    machine: Option<String>,
    /// No stitch shorter than this, mm (0.1 to 1): for machines that drop
    /// short stitches. Default: what the file or the machine says.
    #[arg(long, value_name = "MM")]
    min_stitch: Option<f64>,
    /// Lock stitches: none, or STYLE:MM:COUNT with style back or triangle
    /// (back:0.4:4 is the usual). Default: what the file or the machine says.
    #[arg(long, value_name = "LOCK")]
    lock: Option<String>,
    /// Warn about satins narrower than this on average, mm (0 to 3; 0
    /// never warns). Default: what the file says, or 1.
    #[arg(long, value_name = "MM")]
    narrow_satin: Option<f64>,
    /// Cap sewing order: center-out, bottom-up.
    #[arg(long)]
    hat: bool,
    /// Where the thread can't get from one part of an object to the next
    /// out of sight, sew it over the fill already there instead of
    /// cutting it: fewer cuts, and running stitch on top of the fill.
    #[arg(long)]
    over_sewn: bool,
    /// Keep fill stitches underneath overlapping objects.
    #[arg(long)]
    keep_overlaps: bool,
    /// Stitch settings for every object that doesn't set its own, written
    /// as in layer names: pc=0.3 (pull compensation, mm per side),
    /// ul=center (satin underlay), s=0.4 (spacing), l=2.5 (stitch length),
    /// lean=8, even=0, split=6, u=0 and the rest. Several in one quoted
    /// value, or the option again: --set "pc=0.3 ul=center".
    #[arg(long = "set", value_name = "SETTINGS")]
    set: Vec<String>,
    /// Try experimental graph routing on a named SVG fill object. Repeat for multiple objects.
    #[arg(long, value_name = "SVG_ID")]
    fill_graph: Vec<String>,
    /// Try graph routing on every tatami fill object in the design.
    #[arg(long, conflicts_with = "fill_graph")]
    fill_graph_all: bool,
    /// Compare fill orders and repair cuts within and between fills.
    #[arg(long, requires = "fill_graph_all")]
    region_route: bool,
    /// Try CP-SAT on all eligible fills with remaining trims. Supply a Python environment with OR-Tools.
    #[arg(long, requires = "region_route", value_name = "PYTHON")]
    postman_python: Option<PathBuf>,
    /// Allow returning along same-thread stitches and their intersections, with this connection limit in mm.
    #[arg(long, requires = "region_route", value_name = "MM")]
    extra_running_mm: Option<f64>,
}

impl SettingsArgs {
    fn plan(&self, doc: &Document) -> Result<Design> {
        if self.fill_graph.is_empty() && !self.fill_graph_all {
            return Ok(doc.plan());
        }
        let fill_ids: Vec<_> = doc
            .shapes
            .iter()
            .filter(|s| {
                matches!(s.geometry, zigzag::svg::Geometry::Fill { .. })
                    && s.params.kind.unwrap_or(zigzag::params::Kind::Fill)
                        == zigzag::params::Kind::Fill
                    && !s.params.hidden()
            })
            .map(|s| s.id.clone())
            .collect();
        for id in &self.fill_graph {
            if !fill_ids.contains(id) {
                bail!("no tatami fill object with SVG ID {id:?}");
            }
        }
        let requested = if self.fill_graph_all {
            fill_ids
        } else {
            self.fill_graph.clone()
        };
        let mut options = doc.plan_options();
        options.fill_graph_objects.clone_from(&requested);
        options.record_fill_routes = self.region_route;
        if let Some(python) = &self.postman_python {
            let status = std::process::Command::new(python)
                .args(["-c", "from ortools.sat.python import cp_model"])
                .status()
                .with_context(|| format!("could not start Python at {}", python.display()))?;
            if !status.success() {
                bail!("{} needs the Python ortools package", python.display());
            }
            options.postman_python.clone_from(&self.postman_python);
            options.postman_budget_ms = Some(std::sync::Arc::new(
                std::sync::atomic::AtomicU64::new(15_000),
            ));
        }
        let plan = if self.fill_graph_all {
            let (plan, kept) = zigzag::design::guarded_fill_graph(&doc.name, &doc.shapes, &options);
            for id in requested.iter().filter(|id| !kept.contains(id)) {
                eprintln!("fill graph {id}: using original routing after plan comparison");
            }
            if self.region_route {
                options.fill_graph_objects.clone_from(&kept);
                if let Some(mm) = self.extra_running_mm {
                    if !mm.is_finite() || mm <= 0.0 || !(mm * 10.0).is_finite() {
                        bail!("--extra-running-mm must be a finite positive distance");
                    }
                    options.retrace_limit = mm * 10.0;
                }
                let before = plan.trim_count();
                let within_before: usize = plan.internal_trim_counts().iter().sum();
                let plan =
                    zigzag::design::optimize_region_order(&doc.name, &doc.shapes, &options, plan);
                let after = plan.trim_count();
                let within_after: usize = plan.internal_trim_counts().iter().sum();
                eprintln!(
                    "region route: {before} → {after} trims (within objects: {within_before} → \
                     {within_after}, between objects: {} → {})",
                    before - within_before,
                    after - within_after
                );
                if self.extra_running_mm.is_some() {
                    eprintln!(
                        "extra running over existing stitches: {:.1} mm",
                        plan.retraced_mm
                    );
                    eprintln!(
                        "connections using the stitched graph: {}",
                        plan.network_retraces
                    );
                    eprintln!("changed fill entries: {}", plan.reconnected_entries);
                }
                plan
            } else {
                plan
            }
        } else {
            zigzag::design::plan(&doc.name, &doc.shapes, &options)
        };
        let within = plan.internal_trim_counts();
        for (i, shape) in doc.shapes.iter().enumerate() {
            if requested.contains(&shape.id) && shape.part == zigzag::svg::Part::Fill {
                eprintln!(
                    "fill graph {}: {} trims within the object",
                    shape.id, within[i]
                );
            }
        }
        Ok(plan)
    }

    fn open(&self, input: &Path) -> Result<Document> {
        let mut doc = Document::open(input)?;
        if let Some(f) = &self.fabric {
            if zigzag::params::Fabric::by_id(f).is_none() {
                bail!("unknown fabric '{f}' (see `zigzag fabrics`)");
            }
            doc.settings.fabric = f.clone();
        }
        if let Some(m) = &self.machine {
            let Some(p) = zigzag::machine::profile::builtin_named(m) else {
                bail!("unknown machine '{m}' (see `zigzag machines`)");
            };
            p.apply(&mut doc.settings, true);
        }
        if let Some(m) = self.min_stitch {
            if !zigzag::document::MIN_STITCH_MM.contains(&m) {
                bail!("--min-stitch must be from 0.1 to 1 (mm)");
            }
            doc.settings.min_stitch_mm = m;
        }
        if let Some(l) = &self.lock {
            let Some(lock) = zigzag::formats::Lock::parse(l) else {
                bail!(
                    "--lock must be none, back, triangle, or STYLE:MM:COUNT (e.g. triangle:0.5:3)"
                );
            };
            doc.settings.lock = lock;
        }
        if let Some(m) = self.narrow_satin {
            if !zigzag::document::NARROW_SATIN_MM.contains(&m) {
                bail!("--narrow-satin must be from 0 to 3 (mm)");
            }
            doc.settings.narrow_satin_mm = m;
        }
        if self.hat {
            doc.settings.hat_order = true;
        }
        if self.over_sewn {
            doc.settings.over_sewn = true;
        }
        if self.keep_overlaps {
            doc.settings.remove_overlaps = false;
        }
        if !self.set.is_empty() {
            let all = self.set.join(" ");
            for tok in all.split([' ', ',', ';']).filter(|t| !t.is_empty()) {
                if zigzag::params::Params::parse(tok) == zigzag::params::Params::default() {
                    bail!(
                        "--set: '{tok}' isn't a stitch setting (e.g. pc=0.3, ul=center, s=0.4, lean=8)"
                    );
                }
            }
            // Under every object's own settings, like a layer they're all in.
            let base = zigzag::params::Params::parse(&all);
            for shape in &mut doc.shapes {
                shape.params = base.merged(&shape.params);
            }
        }
        Ok(doc)
    }
}

#[derive(Subcommand)]
enum SkitchCmd {
    /// Show machine model, firmware, hoop size and status.
    Info,
    /// Show status and sewing progress.
    Status,
    /// Read the machine's settings bytes; with --log, add them to a file and
    /// show which bytes changed since the last line in it.
    Settings {
        /// What you changed in Artspira since the last read.
        #[arg(long, default_value = "")]
        label: String,
        #[arg(long)]
        log: Option<PathBuf>,
    },
    /// Convert an SVG and upload it.
    Send {
        input: PathBuf,
        /// Trace the design outline after upload.
        #[arg(long)]
        trace: bool,
        /// Start sewing after upload (and trace).
        #[arg(long)]
        sew: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Trace {
            input,
            out,
            colors,
            width,
            speckle,
            detail,
            guides,
            write_guides,
            mask_overlay,
            direction_overlay,
            directional,
            contour,
            layered,
            streamline,
            cleanup,
            optimize_routes,
        } => {
            let bytes = std::fs::read(&input)?;
            let image = zigzag::trace::Image::decode(&bytes)?;
            let cleanup_level = zigzag::trace::CleanupLevel::from_str_loose(&cleanup)
                .ok_or_else(|| anyhow::anyhow!("unknown --cleanup '{cleanup}' (use preserve_fine, balanced, or simplify_speckles)"))?;
            let opts = zigzag::trace::TraceOptions {
                mode: if streamline {
                    zigzag::trace::TraceMode::Streamline
                } else if layered {
                    zigzag::trace::TraceMode::Layered
                } else if contour {
                    zigzag::trace::TraceMode::Contour
                } else if directional {
                    zigzag::trace::TraceMode::Directional
                } else {
                    zigzag::trace::TraceMode::Regions
                },
                colors,
                width_mm: width,
                speckle_mm: speckle,
                cleanup: cleanup_level,
                detail,
                ..Default::default()
            };
            use zigzag::digitizing::guides::Guides;
            let guidance = match guides {
                Some(path) => Guides::from_json(&std::fs::read(&path)?, image.size())?,
                None => Guides::default(),
            };
            let (traced, model, guidance) = zigzag::trace::trace_regions(&image, &opts, guidance)?;
            let guidance = if write_guides.is_some() || direction_overlay.is_some() {
                guidance.with_axis(&model, image.rgba())
            } else {
                guidance
            };
            if let Some(path) = write_guides {
                std::fs::write(path, guidance.to_json(image.size())?)?;
            }
            if let Some(path) = mask_overlay {
                std::fs::write(path, guidance.overlay_png(&model, image.rgba(), false)?)?;
            }
            if let Some(path) = direction_overlay {
                std::fs::write(path, guidance.overlay_png(&model, image.rgba(), true)?)?;
            }
            let svg = if optimize_routes {
                zigzag::digitizing::quality::optimize_routes(&traced.svg, &model)?
            } else {
                traced.svg
            };
            std::fs::write(&out, svg)?;
            eprintln!(
                "wrote {} ({} connected regions, {} lines, {} colors)",
                out.display(),
                traced.shapes,
                traced.lines,
                traced.colors.len()
            );
        }
        Cmd::Convert {
            input,
            out,
            hoop,
            objects,
            place,
            settings,
        } => {
            let t0 = Instant::now();
            let mut doc = settings.open(&input)?;
            for (file, at) in &place {
                let at = zigzag::document::Placement {
                    center_mm: *at,
                    ..Default::default()
                };
                let added = doc
                    .place_file(file, at)
                    .with_context(|| format!("placing {}", file.display()))?;
                eprintln!("placed {} ({} objects)", file.display(), added.len());
            }
            let hoop = hoop.unwrap_or(doc.settings.hoop);
            let t_load = t0.elapsed();
            let d = settings.plan(&doc)?;
            let t_plan = t0.elapsed() - t_load;
            for path in &out {
                write_output(&doc, &d, path, hoop)?;
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                if objects && let Some(map) = doc.object_map(&d, ext, &file) {
                    let to = Document::object_map_path(path);
                    std::fs::write(&to, serde_json::to_string_pretty(&map)?)?;
                    eprintln!("wrote {}", to.display());
                }
            }
            summary(&d);
            print_checks(&doc, &d, hoop);
            eprintln!(
                "loaded in {:.1} ms, planned in {:.1} ms, total {:.1} ms",
                ms(t_load),
                ms(t_plan),
                ms(t0.elapsed())
            );
        }
        Cmd::Info { input, settings } => {
            let doc = settings.open(&input)?;
            let d = settings.plan(&doc)?;
            eprintln!(
                "fabric: {}{}{}{}",
                doc.settings.fabric().name,
                if doc.settings.hat_order {
                    ", cap order"
                } else {
                    ""
                },
                if doc.settings.remove_overlaps {
                    ""
                } else {
                    ", overlaps kept"
                },
                settings_note(&doc.settings)
            );
            summary(&d);
            print_checks(&doc, &d, doc.settings.hoop);
        }
        Cmd::Fabrics => {
            for f in FABRICS {
                println!("{:<15} {}\n{:<15} {}", f.id, f.name, "", f.about);
            }
        }
        Cmd::Machines => {
            for p in zigzag::machine::profile::builtin() {
                println!("{}", machine_lines(p));
            }
        }
        Cmd::Skitch { cmd, name, scan } => skitch(cmd, name, scan)?,
        Cmd::Capture { file, all, raw } => {
            use zigzag::machine::capture;
            let bytes = std::fs::read(&file)?;
            let atts = capture::read_att(&bytes)?;
            if raw {
                for a in &atts {
                    println!(
                        "{:9.3}  {:?} op 0x{:02x} handle 0x{:04x}  {}",
                        a.t,
                        a.dir,
                        a.op,
                        a.handle,
                        capture::hex(&a.value, &[])
                    );
                }
            } else {
                let msgs = capture::skitch_messages(&atts);
                if msgs.is_empty() {
                    bail!(
                        "no Skitch traffic found in {} ({} ATT operations); try --raw",
                        file.display(),
                        atts.len()
                    );
                }
                print!("{}", capture::listing(&msgs, all));
            }
        }
        Cmd::Serve {
            bind,
            port,
            web_dir,
        } => {
            zigzag::server::serve(&bind, port, web_dir)?;
        }
        Cmd::AutoDigitize {
            input,
            out,
            width,
            hoop,
            fabric,
            machine,
            multi_needle,
            rounds,
            purify,
            notes,
            preview,
            baseline_preview,
            density_preview,
            report,
            base_url,
            chat_model,
        } => {
            let raw_bytes = std::fs::read(&input)
                .with_context(|| format!("failed to read {}", input.display()))?;
            let mime = match input
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("jpg") | Some("jpeg") => "image/jpeg",
                Some("webp") => "image/webp",
                Some("gif") => "image/gif",
                _ => "image/png",
            }
            .to_string();
            let name = input
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "design".to_string());
            let purify_override = match purify.trim().to_ascii_lowercase().as_str() {
                "skip" | "none" => zigzag::craft::PurifyOverride::Skip,
                "force" => zigzag::craft::PurifyOverride::Force,
                _ => zigzag::craft::PurifyOverride::Auto,
            };
            let mut ai = zigzag::craft::AiConfig::default();
            if let Some(u) = base_url.filter(|s| !s.trim().is_empty()) {
                ai.base_url = u.trim_end_matches('/').to_string();
            }
            if let Some(m) = chat_model.filter(|s| !s.trim().is_empty()) {
                ai.chat_model = m;
            }
            let machine_class = if multi_needle {
                zigzag::craft::MachineClass::MultiNeedle
            } else {
                zigzag::craft::MachineClass::infer_from_machine_id(machine.as_deref())
            };
            let req = zigzag::craft::AutoDigitizeRequest {
                raw_bytes,
                mime,
                name,
                width_mm: width,
                hoop,
                fabric,
                machine,
                machine_class,
                max_rounds: rounds.clamp(1, 3),
                purify_override,
                user_notes: notes,
                ai,
                ..Default::default()
            };
            let res = zigzag::craft::auto_digitize(&req, |ev| {
                eprintln!("[{}/{}] {} — {}", ev.step, ev.total_steps, ev.title_zh, ev.detail_zh);
            })?;
            for path in &out {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext == "svg" {
                    std::fs::write(path, &res.svg)?;
                    eprintln!("wrote editable SVG {}", path.display());
                } else {
                    write_output(&res.doc, &res.design, path, res.doc.settings.hoop)?;
                }
            }
            if let Some(p) = preview {
                std::fs::write(&p, &res.final_preview_png)?;
                eprintln!("wrote preview {}", p.display());
            }
            if let Some(p) = baseline_preview {
                std::fs::write(&p, &res.baseline_preview_png)?;
                eprintln!("wrote baseline preview {}", p.display());
            }
            if let Some(p) = density_preview {
                std::fs::write(&p, &res.density_preview_png)?;
                eprintln!("wrote density/cuts diagnostic {}", p.display());
            }
            if let Some(p) = report {
                let text = serde_json::to_string_pretty(&res.report_json())?;
                std::fs::write(&p, text)?;
                eprintln!("wrote craft report {}", p.display());
            }
            eprintln!("\n{}", res.summary_zh);
        }
    }
    Ok(())
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// `--hoop`: `130x180`, or `100` for a square.
fn parse_hoop(v: &str) -> std::result::Result<(f64, f64), String> {
    let square = || v.parse::<f64>().ok().map(|s| format!("{s}x{s}"));
    zigzag::document::parse_hoop(v)
        .or_else(|| zigzag::document::parse_hoop(&square()?))
        .ok_or_else(|| "use WIDTHxHEIGHT in mm, e.g. 130x180, each side 10 to 1000".to_string())
}

/// `--place`: `FILE`, or `FILE@X,Y` (mm from the hoop's center).
fn parse_place(v: &str) -> std::result::Result<(PathBuf, Option<(f64, f64)>), String> {
    if let Some((file, at)) = v.rsplit_once('@')
        && let Some((x, y)) = at.split_once(',')
        && let (Ok(x), Ok(y)) = (x.trim().parse::<f64>(), y.trim().parse::<f64>())
        && x.is_finite()
        && y.is_finite()
    {
        return Ok((PathBuf::from(file), Some((x, y))));
    }
    Ok((PathBuf::from(v), None))
}

fn write_output(doc: &Document, d: &Design, path: &Path, hoop: (f64, f64)) -> Result<()> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = match ext.as_str() {
        "emb" => {
            zigzag::wilcom::EmbExport::new(d, &doc.settings.export_options(), path)?.run()?;
            eprintln!("wrote {}", path.display());
            return Ok(());
        }
        "html" => {
            let info = zigzag::formats::worksheet::WorksheetInfo {
                title: doc.name.clone(),
                fabric: doc.settings.fabric().name.to_string(),
                hoop: Some((
                    format!(
                        "{} × {} mm",
                        zigzag::params::fmt_num(hoop.0),
                        zigzag::params::fmt_num(hoop.1)
                    ),
                    hoop.0,
                    hoop.1,
                )),
                background: [255, 255, 255],
                names: doc.object_names(),
                spm: 400.0,
                ..Default::default()
            };
            zigzag::formats::worksheet::html(d, &info)?.into_bytes()
        }
        "svg" => preview::write_svg(d, &preview::PreviewOptions { hoop_mm: Some(hoop), ..Default::default() }).into_bytes(),
        "png" => preview::render_png(d, &preview::PreviewOptions { hoop_mm: Some(hoop), ..Default::default() }, 1200)?,
        other => zigzag::formats::write_format_with(d, other, &doc.settings.export_options())
            .map_err(|_| anyhow::anyhow!("unknown output format '.{other}' (use .pes .dst .exp .jef .vp3 .pec .pen .emb .svg .png, or .html for a worksheet)"))?,
    };
    std::fs::write(path, bytes)?;
    eprintln!("wrote {}", path.display());
    Ok(())
}

fn print_checks(doc: &Document, d: &Design, hoop: (f64, f64)) {
    let names = doc.object_names();
    for issue in checks::check(&doc.shapes, d, &doc.plan_options(), Some(hoop)) {
        let level = match issue.level {
            Level::Error => "error",
            Level::Warning => "warning",
            Level::Info => "note",
        };
        match issue.shape {
            Some(i) => eprintln!("{level}: {}: {}", names[i], issue.message),
            None => eprintln!("{level}: {}", issue.message),
        }
    }
}

/// `zigzag machines`'s two lines for one profile: name and hoops, then what
/// choosing it (`--machine`) changes besides the hoop (`Profile::apply`) -
/// easy to miss otherwise, since picking a machine doesn't ask for them.
fn machine_lines(p: &zigzag::machine::profile::Profile) -> String {
    let hoops: Vec<String> = p
        .hoops
        .iter()
        .map(|&h| zigzag::document::format_hoop(h))
        .collect();
    let min_stitch = p
        .min_stitch_mm
        .map(|m| format!("; min stitch {} mm", zigzag::params::fmt_num(m)))
        .unwrap_or_default();
    let lock = p
        .lock
        .map(|l| format!("; lock {}", l.format()))
        .unwrap_or_default();
    let link = p
        .link
        .and_then(|id| zigzag::machine::profile::LINKS.iter().find(|l| l.0 == id))
        .map(|l| format!("; sends over {}", l.1))
        .unwrap_or_default();
    format!(
        "{:<15} {}\n{:<15} hoops {} mm{}{}{}{}{}",
        p.id,
        p.name,
        "",
        hoops.join(", "),
        p.format
            .map(|f| format!("; reads .{f}"))
            .unwrap_or_default(),
        min_stitch,
        lock,
        link,
        if p.tested { "; sewn from ZigZag" } else { "" }
    )
}

/// What `--machine`, or a saved file, set besides the fabric, cap order and
/// overlaps (already shown next to this): easy to miss otherwise, since it
/// isn't asked for on this run of `zigzag info` or `zigzag convert`.
fn settings_note(s: &zigzag::document::Settings) -> String {
    let mut note = String::new();
    if let Some(m) = s.machine.as_deref() {
        note.push_str(&format!(", machine {m}"));
    }
    if s.min_stitch_mm != zigzag::document::DEFAULT_MIN_STITCH_MM {
        note.push_str(&format!(
            ", min stitch {} mm",
            zigzag::params::fmt_num(s.min_stitch_mm)
        ));
    }
    if s.lock != zigzag::formats::Lock::default() {
        note.push_str(&format!(", lock {}", s.lock.format()));
    }
    note
}

fn summary(d: &Design) {
    let b = d.bounds();
    eprintln!(
        "{:.1} × {:.1} mm, {} stitches, {} colors, {} trims",
        b.width() / 10.0,
        b.height() / 10.0,
        d.stitch_count(),
        d.blocks.len(),
        d.trim_count()
    );
    for (i, blk) in d.blocks.iter().enumerate() {
        let n: usize = blk.runs.iter().map(|r| r.pts.len()).sum();
        eprintln!(
            "  color {}: #{:02x}{:02x}{:02x}, {} stitches",
            i + 1,
            blk.color[0],
            blk.color[1],
            blk.color[2],
            n
        );
    }
}

#[cfg(not(feature = "ble"))]
fn skitch(_cmd: SkitchCmd, _name: Option<String>, _scan: u64) -> Result<()> {
    bail!(
        "this build has no Bluetooth support; rebuild with `cargo build --release --features ble`"
    )
}

#[cfg(feature = "ble")]
fn skitch(cmd: SkitchCmd, name: Option<String>, scan: u64) -> Result<()> {
    use zigzag::machine::skitch::Skitch;
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        // Convert before connecting so design errors show up immediately.
        let design = match &cmd {
            SkitchCmd::Send { input, .. } => Some(zigzag::design_from_svg(input)?),
            _ => None,
        };
        eprintln!("scanning for Skitch…");
        let m = Skitch::connect(std::time::Duration::from_secs(scan), name.as_deref()).await?;
        let result = async {
            match cmd {
                SkitchCmd::Info => {
                    let i = m.info().await?;
                    let (status, err) = m.state().await?;
                    println!("model:    {}", i.model);
                    println!("serial:   {}", i.serial);
                    println!("firmware: {}", i.software_version);
                    println!(
                        "area:     {} × {} mm",
                        i.max_width as f64 / 10.0,
                        i.max_height as f64 / 10.0
                    );
                    println!("status:   {status:?} (error 0x{err:02x})");
                }
                SkitchCmd::Settings { label, log } => {
                    use zigzag::machine::capture;
                    let now = m.settings().await?;
                    let last = log
                        .as_ref()
                        .and_then(|f| std::fs::read_to_string(f).ok())
                        .and_then(|t| t.lines().last().map(str::to_string))
                        .and_then(|l| l.rsplit('\t').next().map(str::to_string))
                        .map(|h| {
                            h.split_whitespace()
                                .filter_map(|b| {
                                    u8::from_str_radix(b.trim_matches(['[', ']']), 16).ok()
                                })
                                .collect::<Vec<u8>>()
                        });
                    let marks = last
                        .as_ref()
                        .map(|l| capture::changed(l, &now))
                        .unwrap_or_default();
                    println!("{}", capture::hex(&now, &marks));
                    if !marks.is_empty() {
                        println!("changed: bytes {marks:?}");
                    }
                    if let Some(f) = log {
                        use std::io::Write;
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&f)?;
                        writeln!(file, "{label}\t{}", capture::hex(&now, &[]))?;
                    }
                }
                SkitchCmd::Status => {
                    let (status, err) = m.state().await?;
                    let p = m.progress().await?;
                    println!(
                        "status: {status:?} (error 0x{err:02x}), stitch {}, {}s",
                        p.current_stitch, p.current_time_s
                    );
                }
                SkitchCmd::Send { trace, sew, .. } => {
                    let d = design.unwrap();
                    summary(&d);
                    let info = m.info().await?;
                    let b = d.bounds();
                    if b.width() > info.max_width as f64 || b.height() > info.max_height as f64 {
                        bail!(
                            "design is {:.1} × {:.1} mm but the machine's area is {:.1} × {:.1} mm",
                            b.width() / 10.0,
                            b.height() / 10.0,
                            info.max_width as f64 / 10.0,
                            info.max_height as f64 / 10.0
                        );
                    }
                    let pen = zigzag::formats::pen::encode(&d);
                    eprintln!("uploading {} bytes…", pen.bytes.len());
                    m.upload(&pen, |f| eprint!("\r  {:3.0}%", f * 100.0))
                        .await?;
                    eprintln!("\nuploaded");
                    if trace {
                        m.mask_trace().await?;
                        eprintln!("tracing outline");
                    }
                    if sew {
                        m.start_sewing().await?;
                        eprintln!("sewing started");
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let _ = m.disconnect().await;
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_lines_shows_the_minimum_for_a_plain_profile() {
        let p = zigzag::machine::profile::builtin_named("brother-4x4").unwrap();
        let s = machine_lines(p);
        assert!(s.contains("brother-4x4"));
        assert!(s.contains("hoops 100x100 mm"));
        assert!(s.contains("; reads .pes"));
        assert!(s.contains("; min stitch 0.3 mm"), "{s}");
        assert!(!s.contains("lock"));
        assert!(!s.contains("sends over"));
        assert!(!s.contains("sewn from ZigZag"));
    }

    #[test]
    fn machine_lines_says_what_the_machine_changes() {
        let p = zigzag::machine::profile::builtin_named("melco-summit").unwrap();
        let s = machine_lines(p);
        assert!(s.contains("; min stitch 0.3 mm"), "{s}");
        assert!(!s.contains("; lock"), "{s}");
        assert!(!s.contains("sends over"), "{s}");
    }

    #[test]
    fn machine_lines_says_how_a_linked_machine_is_reached() {
        let p = zigzag::machine::profile::builtin_named("brother-skitch").unwrap();
        let s = machine_lines(p);
        assert!(s.contains("; sends over Bluetooth (Brother Skitch)"), "{s}");
        assert!(s.contains("; sewn from ZigZag"), "{s}");
    }

    #[test]
    fn settings_note_is_empty_for_the_usual_settings() {
        assert_eq!(settings_note(&zigzag::document::Settings::default()), "");
    }

    #[test]
    fn settings_note_names_a_non_default_min_stitch() {
        let mut s = zigzag::document::Settings::default();
        s.min_stitch_mm = 0.4;
        assert_eq!(settings_note(&s), ", min stitch 0.4 mm");
    }

    #[test]
    fn settings_note_names_the_machine_and_a_custom_lock() {
        let mut s = zigzag::document::Settings::default();
        s.machine = Some("melco-summit".into());
        s.lock = zigzag::formats::Lock::new(zigzag::formats::LockStyle::Triangle, 0.5, 6);
        let note = settings_note(&s);
        assert!(note.contains(", machine melco-summit"), "{note}");
        assert!(note.contains(", lock triangle:0.5:6"), "{note}");
    }
}
