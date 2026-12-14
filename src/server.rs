//! Lightweight multi-threaded native HTTP backend for the ZigZag Web editor (`zigzag serve`).
//!
//! Serves static assets directly from `web/` (no WASM build step needed locally),
//! executes native Rust tracing, planning, design checks and format export with
//! schema parity to `src/web.rs`, and manages the local cleaned blueprint library
//! in `~/Documents/ZigZag/提纯库/`.

use crate::checks::{self, Level};
use crate::craft::{
    AiConfig, AutoDigitizeRequest, AutoDigitizeResult, IntakeDecision, MachineClass, ProgressEvent,
    PurifyOverride, RefineRequest, TrimGoal, analyze_artwork, auto_digitize,
    plan_design_optimized, refine_document,
};
use crate::design::Design;
use crate::document::{Document, parse_hoop};
use crate::formats::{MACHINE_FORMATS, write_format_with};
use crate::geom::{FillRule, P, translation};
use crate::machine::profile::{builtin, same_hoop};
use crate::params::{FABRICS, Fabric, Kind, MIN_LEN, MIN_SPACING};
use crate::svg::{Geometry, Part, shapes_bounds};
use crate::trace::{CleanupLevel, TraceMode, TraceOptions, trace_bytes_with_texture};
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

/// Maximum accepted HTTP request body size (64 MiB, generous for high-res base64 images).
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// LRU cache capacity for planned `(Document, Design)` results shared between `/api/plan` and `/api/export`.
const PLAN_CACHE_CAPACITY: usize = 8;

/// Dedicated folder where confirmed AI-cleaned flat blueprints are stored
/// (`~/Documents/ZigZag/提纯库`), matching Desktop Studio.
pub fn cleaned_library_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Documents").join("ZigZag").join("提纯库")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    hash_a: u64,
    hash_b: u64,
    svg_len: usize,
    name_len: usize,
    edits_len: usize,
}

impl CacheKey {
    fn new(svg: &str, name: &str, edits_json: &str) -> Self {
        let mut h1 = std::collections::hash_map::DefaultHasher::new();
        svg.hash(&mut h1);
        0xffu8.hash(&mut h1);
        name.hash(&mut h1);
        0xffu8.hash(&mut h1);
        edits_json.hash(&mut h1);

        // Second independent 64-bit FNV-1a hash so collisions are astronomically unlikely.
        let mut h2: u64 = 0xcbf29ce484222325;
        for chunk in [svg.as_bytes(), &[0], name.as_bytes(), &[0], edits_json.as_bytes()] {
            for &b in chunk {
                h2 ^= b as u64;
                h2 = h2.wrapping_mul(0x100000001b3);
            }
        }

        Self {
            hash_a: h1.finish(),
            hash_b: h2,
            svg_len: svg.len(),
            name_len: name.len(),
            edits_len: edits_json.len(),
        }
    }
}

struct PlannedDesign {
    doc: Document,
    design: Design,
    has_text: bool,
    has_images: bool,
}

/// Small thread-safe LRU cache (capacity 8) mapping plan inputs to `(Document, Design)`.
pub(crate) struct PlanCache {
    capacity: usize,
    entries: VecDeque<(CacheKey, Arc<PlannedDesign>)>,
}

impl PlanCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    fn get(&mut self, key: CacheKey) -> Option<Arc<PlannedDesign>> {
        let pos = self.entries.iter().position(|(k, _)| *k == key)?;
        let item = self.entries.remove(pos)?;
        let val = Arc::clone(&item.1);
        self.entries.push_back(item);
        Some(val)
    }

    fn insert(&mut self, key: CacheKey, value: Arc<PlannedDesign>) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back((key, value));
    }
}

struct AutoDigitizeJob {
    created_ms: u64,
    status: String, // "running" | "done" | "error"
    events: Vec<Value>,
    error: Option<String>,
    result: Option<Value>,
}

struct ServerState {
    web_dir: PathBuf,
    web_dir_canonical: PathBuf,
    plan_cache: Mutex<PlanCache>,
    auto_jobs: Arc<Mutex<HashMap<String, AutoDigitizeJob>>>,
}

#[derive(Debug)]
struct HttpError {
    status: u16,
    message: String,
}

impl HttpError {
    fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: 400,
            message: msg.into(),
        }
    }

    fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: 404,
            message: msg.into(),
        }
    }

    fn internal(msg: impl Into<String>) -> Self {
        Self {
            status: 500,
            message: msg.into(),
        }
    }
}

/// Start the local HTTP server serving `web/` and the native ZigZag API.
pub fn serve(bind: &str, port: u16, web_dir: Option<PathBuf>) -> Result<()> {
    let resolved = resolve_web_dir(web_dir)?;
    let canonical = std::fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
    let server = Server::http((bind, port))
        .map_err(|e| anyhow!("无法在 http://{bind}:{port} 启动服务：{e}"))?;

    println!(
        "ZigZag Web server listening on http://{bind}:{port} (serving {})",
        resolved.display()
    );

    let state = Arc::new(ServerState {
        web_dir: resolved,
        web_dir_canonical: canonical,
        plan_cache: Mutex::new(PlanCache::new(PLAN_CACHE_CAPACITY)),
        auto_jobs: Arc::new(Mutex::new(HashMap::new())),
    });

    for request in server.incoming_requests() {
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            handle_request(request, &state);
        });
    }
    Ok(())
}

fn resolve_web_dir(web_dir: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = web_dir {
        ensure!(
            dir.join("index.html").is_file(),
            "指定的 --web-dir 目录不包含 index.html：{}",
            dir.display()
        );
        return Ok(dir);
    }

    let cwd_web = PathBuf::from("web");
    if cwd_web.join("index.html").is_file() {
        return Ok(cwd_web);
    }

    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1) {
            let candidate = ancestor.join("web");
            if candidate.join("index.html").is_file() {
                return Ok(candidate);
            }
        }
    }

    bail!("未找到 web/index.html，请在项目根目录运行或通过 --web-dir 指定 web 目录");
}

fn handle_request(request: Request, state: &ServerState) {
    let url = request.url().to_string();
    let (raw_path, query) = match url.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (url.as_str(), None),
    };
    let method = request.method().clone();

    if method == Method::Options {
        let mut resp = Response::empty(StatusCode(204));
        add_common_headers(&mut resp);
        let _ = request.respond(resp);
        return;
    }

    if raw_path.starts_with("/api/") {
        handle_api(request, method, raw_path, query, state);
    } else if method == Method::Get || method == Method::Head {
        handle_static(request, raw_path, state);
    } else {
        respond_json_error(request, 405, "Method not allowed");
    }
}

fn handle_api(
    mut request: Request,
    method: Method,
    path: &str,
    query: Option<&str>,
    state: &ServerState,
) {
    match (method, path) {
        (Method::Get, "/api/options") => {
            respond_json(request, 200, &options_value());
        }
        (Method::Post, "/api/trace") => {
            let res = read_json_body(&mut request).and_then(|body| {
                trace_json(&body).map_err(|e| HttpError::bad_request(format!("{e:#}")))
            });
            match res {
                Ok(val) => respond_json(request, 200, &val),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Post, "/api/craft/analyze") => {
            let res = read_json_body(&mut request).and_then(|body| handle_craft_analyze(&body));
            match res {
                Ok(val) => respond_json(request, 200, &val),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Post, "/api/craft/refine") => {
            let res = read_json_body(&mut request).and_then(|body| handle_craft_refine(&body));
            match res {
                Ok(val) => respond_json(request, 200, &val),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Post, "/api/auto-digitize") => {
            let res = read_json_body(&mut request)
                .and_then(|body| start_auto_digitize_job(&body, &state.auto_jobs));
            match res {
                Ok(val) => respond_json(request, 200, &val),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Get, "/api/auto-digitize") => {
            match poll_auto_digitize_job(query, &state.auto_jobs) {
                Ok(val) => respond_json(request, 200, &val),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Post, "/api/plan") => {
            let res = read_json_body(&mut request).and_then(|body| {
                plan_json(&body, Some(&state.plan_cache))
                    .map_err(|e| HttpError::bad_request(format!("{e:#}")))
            });
            match res {
                Ok(val) => respond_json(request, 200, &val),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Post, "/api/export") => {
            let res = read_json_body(&mut request)
                .and_then(|body| export_bytes(&body, &state.plan_cache));
            match res {
                Ok(bytes) => respond_binary(request, 200, bytes, "application/octet-stream"),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Get, "/api/library") => match list_library_entries(&cleaned_library_dir()) {
            Ok(entries) => respond_json(request, 200, &json!({ "entries": entries })),
            Err(err) => respond_json_error(request, err.status, &err.message),
        },
        (Method::Get, "/api/library/file") => {
            match serve_library_file(&cleaned_library_dir(), query) {
                Ok((bytes, content_type)) => respond_binary(request, 200, bytes, content_type),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Post, "/api/library") => {
            let res = read_json_body(&mut request)
                .and_then(|body| save_library_entry(&cleaned_library_dir(), &body));
            match res {
                Ok(entry) => respond_json(request, 200, &entry),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        (Method::Delete, "/api/library") => {
            match delete_library_entry(&cleaned_library_dir(), query) {
                Ok(()) => respond_json(request, 200, &json!({ "ok": true })),
                Err(err) => respond_json_error(request, err.status, &err.message),
            }
        }
        _ => respond_json_error(request, 404, "API endpoint not found"),
    }
}

fn handle_static(request: Request, raw_path: &str, state: &ServerState) {
    let decoded = match percent_decode(raw_path) {
        Ok(s) => s,
        Err(msg) => {
            respond_json_error(request, 400, &msg);
            return;
        }
    };

    let rel = if decoded == "/" || decoded.is_empty() {
        "index.html"
    } else {
        match decoded.strip_prefix('/') {
            Some(rest) if !rest.is_empty() => rest,
            _ => {
                respond_json_error(request, 400, "Invalid path");
                return;
            }
        }
    };

    if !is_safe_rel_path(rel) {
        respond_json_error(request, 400, "Forbidden path");
        return;
    }

    let file_path = state.web_dir.join(rel);
    if !file_path.is_file() {
        respond_json_error(request, 404, "File not found");
        return;
    }

    // Defense-in-depth: ensure resolved canonical path stays inside `web_dir`.
    if let Ok(canonical) = std::fs::canonicalize(&file_path)
        && !canonical.starts_with(&state.web_dir_canonical)
    {
        respond_json_error(request, 400, "Forbidden path");
        return;
    }

    match std::fs::read(&file_path) {
        Ok(bytes) => {
            let content_type = content_type_for_path(&file_path);
            respond_binary(request, 200, bytes, content_type);
        }
        Err(e) => respond_json_error(request, 500, &format!("读取文件失败：{e}")),
    }
}

fn is_safe_rel_path(rel: &str) -> bool {
    if rel.is_empty() || rel.contains('\\') || rel.contains('\0') {
        return false;
    }
    if rel.starts_with('/') {
        return false;
    }
    let mut has_component = false;
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        has_component = true;
    }
    if !has_component {
        return false;
    }
    Path::new(rel)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
}

/// Validates that `name` is a single safe basename (no `/`, `\`, `..`, NUL, or empty string).
pub(crate) fn is_safe_filename(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains("..")
    {
        return false;
    }
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

fn content_type_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "json" => "application/json; charset=utf-8",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn add_common_headers<R: std::io::Read>(resp: &mut Response<R>) {
    if let Ok(h) = Header::from_bytes("Cache-Control", "no-store") {
        resp.add_header(h);
    }
}

fn respond_json(request: Request, status: u16, value: &Value) {
    let body = value.to_string();
    let mut resp = Response::from_string(body).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes("Content-Type", "application/json; charset=utf-8") {
        resp.add_header(h);
    }
    add_common_headers(&mut resp);
    let _ = request.respond(resp);
}

fn respond_json_error(request: Request, status: u16, message: &str) {
    respond_json(request, status, &json!({ "error": message }));
}

fn respond_binary(request: Request, status: u16, bytes: Vec<u8>, content_type: &str) {
    let mut resp = Response::from_data(bytes).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes("Content-Type", content_type) {
        resp.add_header(h);
    }
    add_common_headers(&mut resp);
    let _ = request.respond(resp);
}

fn read_json_body(request: &mut Request) -> std::result::Result<Value, HttpError> {
    let mut buf = Vec::new();
    request
        .as_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| HttpError::bad_request(format!("读取请求体失败：{e}")))?;
    if buf.len() as u64 > MAX_BODY_BYTES {
        return Err(HttpError::bad_request("请求体过大"));
    }
    serde_json::from_slice(&buf)
        .map_err(|e| HttpError::bad_request(format!("请求 JSON 格式无效：{e}")))
}

fn decode_base64_payload(input: &str) -> Result<Vec<u8>> {
    let trimmed = input.trim();
    // Accept raw base64 as well as data URLs (`data:image/png;base64,...`).
    let payload = if let Some((_, rest)) = trimmed.split_once(";base64,") {
        rest.trim()
    } else {
        trimmed
    };
    if payload.is_empty() {
        bail!("Base64 数据为空");
    }
    STANDARD
        .decode(payload)
        .or_else(|_| {
            // Fall back to stripping embedded whitespace/newlines if present.
            let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
            STANDARD.decode(compact)
        })
        .context("Base64 解码失败")
}

/// Options JSON matching `src/web.rs::editor_options()` plus `serverMode` and `libraryDir`.
pub(crate) fn options_value() -> Value {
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
        "serverMode": true,
        "autoDigitize": true,
        "libraryDir": cleaned_library_dir().to_string_lossy(),
        "simpleStudio": true,
        "machines": machines,
        "formats": MACHINE_FORMATS,
        "fabrics": FABRICS.iter().map(|fabric| fabric.id).collect::<Vec<_>>(),
    })
}

/// Execute `/api/trace` logic with exact option parsing parity to `src/web.rs::trace_image_inner`.
pub(crate) fn trace_json(req: &Value) -> Result<Value> {
    let image_b64 = req
        .get("imageBase64")
        .and_then(Value::as_str)
        .context("缺少 imageBase64 字段")?;
    let bytes = decode_base64_payload(image_b64).context("主图 imageBase64 解码失败")?;

    let texture_bytes = match req.get("textureBase64").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => {
            Some(decode_base64_payload(s).context("纹理图 textureBase64 解码失败")?)
        }
        _ => None,
    };

    let options_val: Value = match req.get("options") {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(s)) if s.trim().is_empty() => json!({}),
        Some(Value::String(s)) => serde_json::from_str(s).context("矢量化参数格式无效")?,
        Some(other) => other.clone(),
    };

    let opts = parse_trace_options(&options_val);
    let traced = trace_bytes_with_texture(&bytes, texture_bytes.as_deref(), &opts)?;
    Ok(json!({
        "svg": traced.svg,
        "colors": traced.colors,
        "shapes": traced.shapes,
        "lines": traced.lines,
        "method": traced.method,
        "textureGuided": traced.texture_guided,
    }))
}

fn parse_trace_options(raw: &Value) -> TraceOptions {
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
    opts
}

fn extract_plan_inputs(req: &Value) -> Result<(&str, &str, Value, String)> {
    let svg = req
        .get("svg")
        .and_then(Value::as_str)
        .context("缺少 svg 字段")?;
    let name = req.get("name").and_then(Value::as_str).unwrap_or("");
    let edits: Value = match req.get("edits") {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(s)) if s.trim().is_empty() => json!({}),
        Some(Value::String(s)) => serde_json::from_str(s).context("edits 参数格式无效")?,
        Some(other) => other.clone(),
    };
    let edits_json = serde_json::to_string(&edits)?;
    Ok((svg, name, edits, edits_json))
}

fn get_or_plan(
    svg: &str,
    name: &str,
    edits: &Value,
    edits_json: &str,
    cache: Option<&Mutex<PlanCache>>,
) -> Result<Arc<PlannedDesign>> {
    let key = CacheKey::new(svg, name, edits_json);
    if let Some(cache) = cache
        && let Ok(mut guard) = cache.lock()
        && let Some(hit) = guard.get(key)
    {
        return Ok(hit);
    }

    let planned = Arc::new(plan_document(svg, name, edits)?);
    if let Some(cache) = cache
        && let Ok(mut guard) = cache.lock()
    {
        guard.insert(key, Arc::clone(&planned));
    }
    Ok(planned)
}

/// Execute `/api/plan` logic with exact edit application and scene schema parity to `src/web.rs`.
pub(crate) fn plan_json(req: &Value, cache: Option<&Mutex<PlanCache>>) -> Result<Value> {
    let (svg, name, edits, edits_json) = extract_plan_inputs(req)?;
    let planned = get_or_plan(svg, name, &edits, &edits_json, cache)?;
    let scene = scene_value(&planned);
    let issues: Vec<Value> = checks::check(
        &planned.doc.shapes,
        &planned.design,
        &planned.doc.plan_options(),
        Some(planned.doc.settings.hoop),
    )
    .into_iter()
    .map(|issue| {
        let level = match issue.level {
            Level::Error => "error",
            Level::Warning => "warning",
            Level::Info => "info",
        };
        json!({
            "level": level,
            "message": issue.message,
            "shape": issue.shape,
        })
    })
    .collect();

    Ok(json!({
        "scene": scene,
        "options": options_value(),
        "issues": issues,
    }))
}

fn export_bytes(
    req: &Value,
    cache: &Mutex<PlanCache>,
) -> std::result::Result<Vec<u8>, HttpError> {
    let (svg, name, edits, edits_json) =
        extract_plan_inputs(req).map_err(|e| HttpError::bad_request(format!("{e:#}")))?;
    let format = req
        .get("format")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| HttpError::bad_request("缺少导出格式 format"))?;

    let planned = get_or_plan(svg, name, &edits, &edits_json, Some(cache))
        .map_err(|e| HttpError::bad_request(format!("{e:#}")))?;

    if format == "svg" {
        planned
            .doc
            .to_svg()
            .map(String::into_bytes)
            .map_err(|e| HttpError::internal(format!("{e:#}")))
    } else if planned.design.stitch_count() == 0 {
        Err(HttpError::bad_request("当前图案没有可导出的针迹。"))
    } else {
        let use_zero_trim = req
            .get("optimizeRoutes")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let export_design = if use_zero_trim {
            Some(plan_design_optimized(&planned.doc, 16.0))
        } else {
            None
        };
        let target_design = export_design.as_ref().unwrap_or(&planned.design);
        write_format_with(
            target_design,
            &format,
            &planned.doc.settings.export_options(),
        )
        .map_err(|e| HttpError::bad_request(format!("{e:#}")))
    }
}

/// Applies edits identically to `src/web.rs::WebDesign::plan` and generates the stitch plan.
fn plan_document(svg: &str, name: &str, edits: &Value) -> Result<PlannedDesign> {
    let xml = roxmltree::Document::parse(svg).context("SVG 文件格式无效")?;
    ensure!(xml.root_element().has_tag_name("svg"), "请选择 SVG 文件");
    let has_text = xml.descendants().any(|node| node.has_tag_name("text"));
    let has_images = xml.descendants().any(|node| node.has_tag_name("image"));
    let mut doc = Document::from_svg(svg, name, None)?;
    ensure!(
        !doc.shapes.is_empty(),
        "未找到可刺绣的路径。请先将文字或位图转换为矢量路径。"
    );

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
    Ok(PlannedDesign {
        doc,
        design,
        has_text,
        has_images,
    })
}

/// Serializes the scene identically to `src/web.rs::WebDesign::scene()`.
fn scene_value(planned: &PlannedDesign) -> Value {
    let bounds = planned.design.bounds();
    let objects: Vec<_> = planned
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
    let blocks: Vec<_> = planned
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
    let (w, h) = planned.doc.settings.hoop;
    json!({
        "width": bounds.width() / 10.0,
        "height": bounds.height() / 10.0,
        "outsideHoop": !bounds.is_empty() && (bounds.min.x < -w * 5.0 || bounds.max.x > w * 5.0
            || bounds.min.y < -h * 5.0 || bounds.max.y > h * 5.0),
        "stitches": planned.design.stitch_count(),
        "trims": planned.design.trim_count(),
        "cloth": planned.doc.settings.cloth,
        "fabric": planned.doc.settings.fabric,
        "machine": planned.doc.settings.machine,
        "hoop": [w, h],
        "removeOverlaps": planned.doc.settings.remove_overlaps,
        "objects": objects,
        "blocks": blocks,
        "hasText": planned.has_text,
        "hasImages": planned.has_images,
    })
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

fn number(value: &Value, min: f64, max: f64) -> Result<Option<f64>> {
    if value.is_null() {
        return Ok(None);
    }
    let n = value.as_f64().context("请输入数字")?;
    ensure!((min..=max).contains(&n), "请输入 {min} 到 {max} 之间的数值");
    Ok(Some(n))
}

// ---------------------------------------------------------------------------
// Background Master Digitizer Agent Jobs (`/api/auto-digitize`)
// ---------------------------------------------------------------------------

fn parse_auto_digitize_request(body: &Value) -> std::result::Result<AutoDigitizeRequest, HttpError> {
    let image_b64 = body
        .get("imageBase64")
        .and_then(Value::as_str)
        .ok_or_else(|| HttpError::bad_request("缺少 imageBase64 字段"))?;
    let raw_bytes = decode_base64_payload(image_b64)
        .map_err(|e| HttpError::bad_request(format!("图片解码失败：{e:#}")))?;
    let mime = body
        .get("mime")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("image/png")
        .to_string();
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("design")
        .to_string();
    let width_mm = body
        .get("widthMm")
        .and_then(Value::as_f64)
        .filter(|w| w.is_finite() && *w >= 5.0);
    let hoop = body
        .get("hoop")
        .and_then(Value::as_str)
        .and_then(parse_hoop)
        .unwrap_or(crate::document::DEFAULT_HOOP);
    let fabric = body
        .get("fabric")
        .and_then(Value::as_str)
        .and_then(Fabric::by_id)
        .map(|f| f.id.to_string())
        .unwrap_or_else(|| "standard".to_string());
    let machine = body
        .get("machine")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let cloth = body
        .get("cloth")
        .and_then(Value::as_str)
        .and_then(crate::params::parse_hex)
        .unwrap_or(crate::document::DEFAULT_CLOTH);
    let max_rounds = body
        .get("maxRounds")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 3))
        .unwrap_or(2);
    let purify_override = match body
        .get("purifyMode")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_ascii_lowercase()
        .as_str()
    {
        "skip" | "none" => PurifyOverride::Skip,
        "force" => PurifyOverride::Force,
        _ => PurifyOverride::Auto,
    };
    let trim_goal = body
        .get("trimGoal")
        .and_then(Value::as_str)
        .map(TrimGoal::from_str_loose)
        .unwrap_or(TrimGoal::SingleDigit);
    let machine_class = body
        .get("machineClass")
        .and_then(Value::as_str)
        .map(MachineClass::from_str_loose)
        .unwrap_or_else(|| MachineClass::infer_from_machine_id(machine.as_deref()));
    let precomputed_intake = body
        .get("precomputedIntake")
        .filter(|v| v.is_object())
        .map(IntakeDecision::from_json);
    let mut user_choices = BTreeMap::new();
    if let Some(obj) = body.get("choices").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                user_choices.insert(k.clone(), s.to_string());
            }
        }
    }
    let user_notes = body
        .get("userNotes")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let ai = AiConfig::from_json_override(body.get("ai"));

    Ok(AutoDigitizeRequest {
        raw_bytes,
        mime,
        name,
        width_mm,
        hoop,
        fabric,
        machine,
        machine_class,
        cloth,
        max_rounds,
        purify_override,
        trim_goal,
        precomputed_intake,
        user_choices,
        user_notes,
        ai,
    })
}

fn handle_craft_analyze(body: &Value) -> std::result::Result<Value, HttpError> {
    let req = parse_auto_digitize_request(body)?;
    let res = analyze_artwork(&req)
        .map_err(|e| HttpError::bad_request(format!("AI 审稿分析失败：{e:#}")))?;
    let mut out = res.to_json_without_preview();
    if let Some(map) = out.as_object_mut() {
        map.insert(
            "previewBase64".to_string(),
            json!(STANDARD.encode(&res.preview_png)),
        );
    }
    Ok(out)
}

fn handle_craft_refine(body: &Value) -> std::result::Result<Value, HttpError> {
    let svg = body
        .get("svg")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| HttpError::bad_request("缺少当前刺绣 svg 字段"))?
        .to_string();
    let instruction = body
        .get("instruction")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| HttpError::bad_request("请输入要修改的要求"))?
        .to_string();
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("design")
        .to_string();
    let raw_bytes = match body.get("imageBase64").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => decode_base64_payload(s).ok(),
        _ => None,
    };
    let hoop = body
        .get("hoop")
        .and_then(Value::as_str)
        .and_then(parse_hoop)
        .unwrap_or(crate::document::DEFAULT_HOOP);
    let fabric = body
        .get("fabric")
        .and_then(Value::as_str)
        .and_then(Fabric::by_id)
        .map(|f| f.id.to_string())
        .unwrap_or_else(|| "standard".to_string());
    let machine_class = body
        .get("machineClass")
        .and_then(Value::as_str)
        .map(MachineClass::from_str_loose)
        .unwrap_or(MachineClass::SingleNeedle);
    let cloth = body
        .get("cloth")
        .and_then(Value::as_str)
        .and_then(crate::params::parse_hex)
        .unwrap_or(crate::document::DEFAULT_CLOTH);
    let mut history = Vec::new();
    if let Some(arr) = body.get("history").and_then(Value::as_array) {
        for item in arr {
            if let (Some(role), Some(text)) = (
                item.get("role").and_then(Value::as_str),
                item.get("text").and_then(Value::as_str),
            ) {
                history.push((role.to_string(), text.to_string()));
            }
        }
    }
    let ai = AiConfig::from_json_override(body.get("ai"));

    let req = RefineRequest {
        svg,
        name,
        raw_bytes,
        instruction,
        history,
        hoop,
        fabric,
        machine_class,
        cloth,
        ai,
    };
    let res = refine_document(&req)
        .map_err(|e| HttpError::bad_request(format!("AI 改稿失败：{e:#}")))?;

    Ok(json!({
        "svg": res.svg,
        "replyZh": res.reply_zh,
        "opLogs": res.op_logs,
        "routeNote": res.route_note,
        "accepted": res.accepted,
        "metricsBefore": res.metrics_before,
        "metricsAfter": res.metrics_after,
        "finalPreviewBase64": STANDARD.encode(&res.final_preview_png),
        "densityPreviewBase64": STANDARD.encode(&res.density_preview_png),
        "elapsedMs": res.elapsed_ms,
    }))
}

fn start_auto_digitize_job(
    body: &Value,
    jobs: &Arc<Mutex<HashMap<String, AutoDigitizeJob>>>,
) -> std::result::Result<Value, HttpError> {
    let req = parse_auto_digitize_request(body)?;
    let max_rounds = req.max_rounds;

    let now_ms = now_epoch_ms();
    let job_id = format!("ad_{now_ms:x}_{:04x}", (now_ms ^ 0x5a3c) & 0xffff);
    {
        let mut map = jobs
            .lock()
            .map_err(|_| HttpError::internal("任务状态锁异常"))?;
        // Prune oldest completed jobs if map grows past 12 entries.
        while map.len() >= 12 {
            let oldest_key = map
                .iter()
                .filter(|(_, j)| j.status != "running")
                .min_by_key(|(_, j)| j.created_ms)
                .map(|(k, _)| k.clone())
                .or_else(|| {
                    map.iter()
                        .min_by_key(|(_, j)| j.created_ms)
                        .map(|(k, _)| k.clone())
                });
            match oldest_key {
                Some(k) => {
                    map.remove(&k);
                }
                None => break,
            }
        }
        map.insert(
            job_id.clone(),
            AutoDigitizeJob {
                created_ms: now_ms,
                status: "running".to_string(),
                events: vec![json!({
                    "stage": "queued",
                    "step": 0,
                    "total_steps": 4 + max_rounds,
                    "title_zh": "已启动智能打版任务…",
                    "detail_zh": "正在准备原图与刺绣工艺规范",
                    "metrics": null,
                })],
                error: None,
                result: None,
            },
        );
    }

    let jobs_bg = Arc::clone(jobs);
    let id_bg = job_id.clone();
    std::thread::spawn(move || {
        let on_progress = |ev: &ProgressEvent| {
            if let Ok(mut map) = jobs_bg.lock()
                && let Some(job) = map.get_mut(&id_bg)
            {
                job.events.push(ev.to_json());
            }
        };
        let outcome = auto_digitize(&req, on_progress);
        if let Ok(mut map) = jobs_bg.lock()
            && let Some(job) = map.get_mut(&id_bg)
        {
            match outcome {
                Ok(res) => {
                    job.status = "done".to_string();
                    job.result = Some(auto_digitize_result_json(&res));
                }
                Err(err) => {
                    job.status = "error".to_string();
                    job.error = Some(format!("{err:#}"));
                }
            }
        }
    });

    Ok(json!({ "jobId": job_id, "status": "running" }))
}

fn auto_digitize_result_json(res: &AutoDigitizeResult) -> Value {
    json!({
        "svg": res.svg,
        "report": res.report_json(),
        "finalPreviewBase64": STANDARD.encode(&res.final_preview_png),
        "densityPreviewBase64": STANDARD.encode(&res.density_preview_png),
        "baselinePreviewBase64": STANDARD.encode(&res.baseline_preview_png),
        "purifiedBase64": res.purified_png.as_ref().map(|b| STANDARD.encode(b)),
    })
}

fn poll_auto_digitize_job(
    query: Option<&str>,
    jobs: &Arc<Mutex<HashMap<String, AutoDigitizeJob>>>,
) -> std::result::Result<Value, HttpError> {
    let job_id = query_param(query, "id")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| HttpError::bad_request("缺少任务参数 id"))?;
    let map = jobs
        .lock()
        .map_err(|_| HttpError::internal("任务状态锁异常"))?;
    let job = map
        .get(&job_id)
        .ok_or_else(|| HttpError::not_found("未找到该打版任务（可能已过期）"))?;
    Ok(json!({
        "jobId": job_id,
        "status": job.status,
        "events": job.events,
        "error": job.error,
        "result": job.result,
    }))
}

// ---------------------------------------------------------------------------
// Local Disk Cleaned Library (`~/Documents/ZigZag/提纯库/`)
// ---------------------------------------------------------------------------

fn is_library_image(filename: &str) -> bool {
    let lower = filename.to_ascii_lowercase();
    let valid_ext = lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg");
    if !valid_ext {
        return false;
    }
    let is_raw = lower.ends_with("_raw.png")
        || lower.ends_with("_raw.jpg")
        || lower.ends_with("_raw.jpeg");
    !is_raw
}

fn sanitize_stem(stem: &str) -> String {
    let filtered: String = stem
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .take(120)
        .collect();
    let trimmed = filtered.trim_end_matches("_clean");
    if trimmed.is_empty() {
        "blueprint".to_string()
    } else {
        trimmed.to_string()
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn file_mtime_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn library_file_url(filename: &str) -> String {
    format!("/api/library/file?name={}", percent_encode(filename))
}

fn build_library_entry_json(
    filename: &str,
    stem: &str,
    raw_hash: Option<&str>,
    saved_at: u64,
    advice: Option<&Value>,
    raw_file: Option<&str>,
) -> Value {
    json!({
        "id": filename,
        "filename": filename,
        "stem": stem,
        "rawHash": raw_hash,
        "savedAt": saved_at,
        "advice": advice,
        "hasRaw": raw_file.is_some(),
        "rawFile": raw_file,
        "url": library_file_url(filename),
        "rawUrl": raw_file.map(library_file_url),
    })
}

fn find_companion_raw(dir: &Path, filename: &str) -> Option<String> {
    let file_stem = Path::new(filename).file_stem()?.to_str()?;
    let base = file_stem.strip_suffix("_clean").unwrap_or(file_stem);
    for ext in ["png", "jpg", "jpeg"] {
        let candidate = format!("{base}_raw.{ext}");
        if dir.join(&candidate).is_file() {
            return Some(candidate);
        }
    }
    None
}

fn list_library_entries(dir: &Path) -> std::result::Result<Vec<Value>, HttpError> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }

    // Also inspect Desktop Studio's `index.json` (`rawHash -> filename`) for reverse lookup.
    let mut hash_by_file: HashMap<String, String> = HashMap::new();
    if let Ok(bytes) = std::fs::read(dir.join("index.json"))
        && let Ok(map) = serde_json::from_slice::<BTreeMap<String, String>>(&bytes)
    {
        for (hash, fname) in map {
            hash_by_file.insert(fname, hash);
        }
    }

    let read_dir = std::fs::read_dir(dir)
        .map_err(|e| HttpError::internal(format!("读取提纯库目录失败：{e}")))?;

    let mut rows: Vec<(u64, String, Value)> = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(filename) = path.file_name().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        if !is_library_image(&filename) {
            continue;
        }

        let default_stem = Path::new(&filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.strip_suffix("_clean").unwrap_or(s).to_string())
            .unwrap_or_else(|| filename.clone());
        let mut stem = default_stem;
        let mut raw_hash: Option<String> = hash_by_file.get(&filename).cloned();
        let mut saved_at = file_mtime_ms(&path);
        let mut advice: Option<Value> = None;
        let mut raw_file: Option<String> = None;

        let sidecar_path = path.with_extension("json");
        if let Ok(sidecar_bytes) = std::fs::read(&sidecar_path)
            && let Ok(sidecar) = serde_json::from_slice::<Value>(&sidecar_bytes)
            && let Some(obj) = sidecar.as_object()
        {
            let is_wrapper = obj.contains_key("rawHash")
                || obj.contains_key("savedAt")
                || obj.contains_key("rawFile")
                || obj.contains_key("advice")
                || obj.contains_key("stem");
            if is_wrapper {
                if let Some(s) = obj.get("stem").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    stem = s.to_string();
                }
                if let Some(h) = obj
                    .get("rawHash")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    raw_hash = Some(h.to_string());
                }
                if let Some(ts) = obj.get("savedAt").and_then(Value::as_u64) {
                    saved_at = ts;
                }
                if let Some(adv) = obj.get("advice")
                    && !adv.is_null()
                {
                    advice = Some(adv.clone());
                }
                if let Some(rf) = obj
                    .get("rawFile")
                    .and_then(Value::as_str)
                    .filter(|s| is_safe_filename(s))
                    && dir.join(rf).is_file()
                {
                    raw_file = Some(rf.to_string());
                }
            } else if obj.contains_key("recommended_mode")
                || obj.contains_key("image_type")
                || obj.contains_key("modes")
            {
                // Desktop Studio stores `AiImageAdvice` directly in `<stem>_clean.json`.
                advice = Some(sidecar);
            }
        }

        if raw_file.is_none() {
            raw_file = find_companion_raw(dir, &filename);
        }

        let item = build_library_entry_json(
            &filename,
            &stem,
            raw_hash.as_deref(),
            saved_at,
            advice.as_ref(),
            raw_file.as_deref(),
        );
        rows.push((saved_at, filename, item));
    }

    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Ok(rows.into_iter().map(|(_, _, v)| v).collect())
}

fn serve_library_file(
    dir: &Path,
    query: Option<&str>,
) -> std::result::Result<(Vec<u8>, &'static str), HttpError> {
    let name = query_param(query, "name")
        .ok_or_else(|| HttpError::bad_request("缺少 name 参数"))?;
    if !is_safe_filename(&name) {
        return Err(HttpError::bad_request("非法文件名"));
    }
    let path = dir.join(&name);
    if !path.is_file() {
        return Err(HttpError::not_found("提纯库文件不存在"));
    }
    let bytes =
        std::fs::read(&path).map_err(|e| HttpError::internal(format!("读取文件失败：{e}")))?;
    Ok((bytes, content_type_for_path(&path)))
}

fn save_library_entry(dir: &Path, body: &Value) -> std::result::Result<Value, HttpError> {
    let raw_stem = body.get("stem").and_then(Value::as_str).unwrap_or("");
    let stem = sanitize_stem(raw_stem);
    let raw_hash = body
        .get("rawHash")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let cleaned_b64 = body
        .get("cleanedBase64")
        .and_then(Value::as_str)
        .ok_or_else(|| HttpError::bad_request("缺少 cleanedBase64 字段"))?;
    let cleaned_bytes = decode_base64_payload(cleaned_b64)
        .map_err(|e| HttpError::bad_request(format!("cleanedBase64 解码失败：{e:#}")))?;

    let raw_bytes = match body.get("rawBase64").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Some(
            decode_base64_payload(s)
                .map_err(|e| HttpError::bad_request(format!("rawBase64 解码失败：{e:#}")))?,
        ),
        _ => None,
    };

    let raw_ext = match body
        .get("rawMime")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("image/jpeg") | Some("image/jpg") => "jpg",
        _ => "png",
    };

    let advice = body.get("advice").filter(|v| !v.is_null()).cloned();

    std::fs::create_dir_all(dir)
        .map_err(|e| HttpError::internal(format!("创建提纯库目录失败：{e}")))?;

    let filename = format!("{stem}_clean.png");
    std::fs::write(dir.join(&filename), &cleaned_bytes)
        .map_err(|e| HttpError::internal(format!("写入提纯 PNG 失败：{e}")))?;

    let raw_file = if let Some(bytes) = raw_bytes {
        let rf = format!("{stem}_raw.{raw_ext}");
        std::fs::write(dir.join(&rf), &bytes)
            .map_err(|e| HttpError::internal(format!("写入原图文件失败：{e}")))?;
        Some(rf)
    } else {
        None
    };

    let saved_at = now_epoch_ms();
    let sidecar = json!({
        "stem": stem,
        "rawHash": raw_hash,
        "savedAt": saved_at,
        "rawFile": raw_file,
        "advice": advice,
    });
    let sidecar_bytes = serde_json::to_vec_pretty(&sidecar)
        .map_err(|e| HttpError::internal(format!("序列化元数据失败：{e}")))?;
    std::fs::write(dir.join(format!("{stem}_clean.json")), sidecar_bytes)
        .map_err(|e| HttpError::internal(format!("写入元数据文件失败：{e}")))?;

    // Keep Desktop Studio's `index.json` in sync when a rawHash is provided.
    if let Some(ref hash) = raw_hash {
        let idx_path = dir.join("index.json");
        let mut map: BTreeMap<String, String> = std::fs::read(&idx_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        map.insert(hash.clone(), filename.clone());
        if let Ok(bytes) = serde_json::to_vec_pretty(&map) {
            let _ = std::fs::write(&idx_path, bytes);
        }
    }

    Ok(build_library_entry_json(
        &filename,
        &stem,
        raw_hash.as_deref(),
        saved_at,
        advice.as_ref(),
        raw_file.as_deref(),
    ))
}

fn delete_library_entry(dir: &Path, query: Option<&str>) -> std::result::Result<(), HttpError> {
    let name = query_param(query, "name")
        .ok_or_else(|| HttpError::bad_request("缺少 name 参数"))?;
    if !is_safe_filename(&name) {
        return Err(HttpError::bad_request("非法文件名"));
    }

    let file_path = dir.join(&name);
    if !file_path.is_file() {
        return Err(HttpError::not_found("提纯库文件不存在"));
    }

    let sidecar_path = file_path.with_extension("json");
    let mut recorded_raw_file: Option<String> = None;
    if let Ok(bytes) = std::fs::read(&sidecar_path)
        && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
        && let Some(rf) = val
            .get("rawFile")
            .and_then(Value::as_str)
            .filter(|s| is_safe_filename(s))
    {
        recorded_raw_file = Some(rf.to_string());
    }

    std::fs::remove_file(&file_path)
        .map_err(|e| HttpError::internal(format!("删除提纯文件失败：{e}")))?;
    let _ = std::fs::remove_file(&sidecar_path);
    if let Some(rf) = recorded_raw_file {
        let _ = std::fs::remove_file(dir.join(rf));
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal URL query / percent-encoding helpers (no extra crates needed)
// ---------------------------------------------------------------------------

fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    let query = query?;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode_query(k).ok().as_deref() == Some(key) {
            return percent_decode_query(v).ok();
        }
    }
    None
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn percent_decode(input: &str) -> std::result::Result<String, String> {
    percent_decode_inner(input, false)
}

fn percent_decode_query(input: &str) -> std::result::Result<String, String> {
    percent_decode_inner(input, true)
}

fn percent_decode_inner(input: &str, plus_as_space: bool) -> std::result::Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err("URL 编码格式无效".into());
                }
                let hi = hex_val(bytes[i + 1]).ok_or_else(|| "URL 编码格式无效".to_string())?;
                let lo = hex_val(bytes[i + 2]).ok_or_else(|| "URL 编码格式无效".to_string())?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "URL 包含无效的 UTF-8 字节".into())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_filename_validation() {
        assert!(!is_safe_filename("../etc/passwd"));
        assert!(!is_safe_filename("a/b.png"));
        assert!(!is_safe_filename("a\\b.png"));
        assert!(!is_safe_filename(""));
        assert!(!is_safe_filename("."));
        assert!(!is_safe_filename(".."));
        assert!(!is_safe_filename("foo..bar.png"));
        assert!(!is_safe_filename("bad\0name.png"));

        assert!(is_safe_filename("龟背竹_clean.png"));
        assert!(is_safe_filename("monstera-01_clean.png"));
        assert!(is_safe_filename("blueprint_raw.jpg"));
    }

    #[test]
    fn plan_json_matches_web_schema() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="40mm" viewBox="0 0 40 40">
            <rect id="patch" x="5" y="5" width="30" height="30" fill="#2e7d32"/>
        </svg>"##;
        let req = json!({
            "svg": svg,
            "name": "test_patch",
            "edits": {
                "fabric": "knit",
                "removeOverlaps": true,
                "objects": {
                    "0": {
                        "kind": "fill",
                        "spacing": 0.4,
                        "angle": 45.0,
                        "underlay": true
                    }
                }
            }
        });

        let cache = Mutex::new(PlanCache::new(PLAN_CACHE_CAPACITY));
        let res = plan_json(&req, Some(&cache)).expect("plan_json should succeed");

        let scene = res.get("scene").expect("scene missing");
        assert!(scene["stitches"].as_u64().unwrap_or(0) > 0);
        assert_eq!(scene["fabric"].as_str(), Some("knit"));
        assert_eq!(scene["removeOverlaps"].as_bool(), Some(true));
        assert!(scene["hoop"].is_array());
        assert!(scene["objects"].is_array());
        assert_eq!(scene["objects"].as_array().unwrap().len(), 1);
        assert_eq!(scene["objects"][0]["element"].as_str(), Some("patch"));
        assert_eq!(scene["objects"][0]["kind"].as_str(), Some("fill"));
        assert!(scene["blocks"].is_array());
        assert!(!scene["blocks"].as_array().unwrap().is_empty());
        assert_eq!(scene["hasText"].as_bool(), Some(false));
        assert_eq!(scene["hasImages"].as_bool(), Some(false));

        let opts = res.get("options").expect("options missing");
        assert_eq!(opts["serverMode"].as_bool(), Some(true));
        assert!(opts["machines"].is_array());
        assert!(opts["formats"].is_array());
        assert!(opts["fabrics"].is_array());
        assert!(res["issues"].is_array());

        // Export should hit the cached plan and emit non-empty PES bytes.
        let export_req = json!({
            "svg": svg,
            "name": "test_patch",
            "edits": req["edits"],
            "format": "pes"
        });
        let pes = export_bytes(&export_req, &cache).expect("pes export should succeed");
        assert!(pes.len() > 100);
    }

    #[test]
    fn trace_json_produces_valid_svg() {
        // Create a small synthetic 32x32 PNG (white background with a green center square).
        let (w, h) = (32u32, 32u32);
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        for y in 6..26 {
            for x in 6..26 {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = 40;
                rgba[idx + 1] = 140;
                rgba[idx + 2] = 60;
                rgba[idx + 3] = 255;
            }
        }
        let png = encode_test_png(w, h, &rgba);
        let req = json!({
            "imageBase64": STANDARD.encode(&png),
            "textureBase64": null,
            "options": {
                "mode": "layered",
                "colors": 3,
                "widthMm": 50.0,
                "removeBackground": true
            }
        });

        let res = trace_json(&req).expect("trace_json should succeed");
        let svg = res["svg"].as_str().expect("svg string missing");
        assert!(svg.contains("<svg"), "expected valid SVG output");
        assert!(res["colors"].is_array());
        assert!(res["shapes"].as_u64().unwrap_or(0) >= 1);
        assert!(res["method"].is_string());
        assert_eq!(res["textureGuided"].as_bool(), Some(false));
    }

    #[test]
    fn library_crud_roundtrip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();

        let png = encode_test_png(4, 4, &vec![200u8; 4 * 4 * 4]);
        let b64 = STANDARD.encode(&png);
        let saved = save_library_entry(
            dir,
            &json!({
                "stem": "龟背竹/测试",
                "rawHash": "0123456789abcdef",
                "cleanedBase64": b64,
                "rawBase64": b64,
                "rawMime": "image/jpeg",
                "advice": { "recommended_mode": "layered" }
            }),
        )
        .expect("save should succeed");

        assert_eq!(saved["filename"].as_str(), Some("龟背竹测试_clean.png"));
        assert_eq!(saved["rawFile"].as_str(), Some("龟背竹测试_raw.jpg"));
        assert_eq!(saved["hasRaw"].as_bool(), Some(true));

        let listed = list_library_entries(dir).expect("list should succeed");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["filename"], saved["filename"]);
        assert_eq!(listed[0]["rawHash"].as_str(), Some("0123456789abcdef"));
        assert_eq!(listed[0]["advice"]["recommended_mode"].as_str(), Some("layered"));

        let q = format!("name={}", percent_encode("龟背竹测试_clean.png"));
        let (bytes, mime) = serve_library_file(dir, Some(&q)).expect("file serve should succeed");
        assert_eq!(bytes, png);
        assert_eq!(mime, "image/png");

        delete_library_entry(dir, Some(&q)).expect("delete should succeed");
        assert!(list_library_entries(dir).expect("list after delete").is_empty());
        assert!(!dir.join("龟背竹测试_raw.jpg").exists());
    }

    /// Tiny uncompressed PNG encoder for unit tests (uses `resvg::tiny_skia` via `crate::formats::preview` or raw PNG).
    fn encode_test_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).expect("pixmap");
        pixmap.data_mut().copy_from_slice(rgba);
        pixmap.encode_png().expect("encode_png")
    }
}
