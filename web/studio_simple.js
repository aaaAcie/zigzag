// Foolproof "AI 刺绣打版台" (Simple Studio):
//   1. Drop artwork (+ target width / hoop / fabric)
//   2. Fast AI intake -> surface ONLY genuine subjective style/trade-off decisions (0–2 cards)
//   3. Zero-trim automated digitizing -> crisp visual inspection + plain-Chinese conversational
//      refinement with undo + 1-click production file export (.pes/.dst/.jef/.exp/.vp3/.emb/.svg).
// Pro CAD editor remains 1 click away ("专业画布") without cluttering the main workflow.

import {StitchCanvas} from "./canvas.js";

const AI_CONFIG_KEY = "zigzag.web.ai.config.v1";

function loadAiConfig() {
  try {
    const raw = JSON.parse(localStorage.getItem(AI_CONFIG_KEY) || "{}");
    return {
      baseUrl: (raw.baseUrl || "http://127.0.0.1:8317").replace(/\/+$/, ""),
      apiKey: raw.apiKey || "local-dev-key",
      chatModel: raw.chatModel || "gpt-6.1-sol",
      imageModel: raw.imageModel || "gpt-image-2",
    };
  } catch {
    return {
      baseUrl: "http://127.0.0.1:8317",
      apiKey: "local-dev-key",
      chatModel: "gpt-6.1-sol",
      imageModel: "gpt-image-2",
    };
  }
}

function bytesToBase64(bytes) {
  const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < u8.length; i += chunk) {
    binary += String.fromCharCode(...u8.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function base64PngToUrl(b64, track) {
  if (!b64) return "";
  const bin = atob(b64);
  const arr = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
  const url = URL.createObjectURL(new Blob([arr], {type: "image/png"}));
  track?.(url);
  return url;
}

function escapeHtml(s) {
  return String(s ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

const FORMAT_LABELS = {
  pes: "Brother / Babylock (.PES)",
  dst: "Tajima 工业通用 (.DST)",
  jef: "Janome 车乐美 (.JEF)",
  exp: "Melco / Bernina (.EXP)",
  vp3: "Pfaff / Husqvarna (.VP3)",
  emb: "Wilcom 绣花版 (.EMB)",
  svg: "可编辑刺绣源文件 (.SVG)",
};

const QUICK_PROMPTS = [
  "把剪线再压到个位数",
  "外圈加一圈立体平包针包边",
  "去掉外圈包边，保持自然边缘",
  "合并相近颜色，减少换线",
  "让针向更有丝线光泽层次",
];

export class SimpleStudio {
  constructor({onOpenPro, onOpenAiSettings}) {
    this.onOpenPro = onOpenPro;
    this.onOpenAiSettings = onOpenAiSettings;
    this.root = document.getElementById("simple-studio");
    this.proRoot = document.getElementById("pro-workspace");
    this.fileInput = document.getElementById("ss-file-input");

    this.urls = [];
    this.pollTimer = 0;
    this.state = null; // { phase, rawBytes, rawBase64, mime, name, origUrl, widthMm, hoop, fabric, analysis, choices, jobId, events, svg, finalUrl, densityUrl, metrics, report, chat, versions, view, busy, error }
    this.exportFormats = ["pes", "dst", "jef", "exp", "vp3", "emb", "svg"];

    this.bindEvents();
    this.renderExportSelect();
    this.renderQuickChips();
  }

  trackUrl(url) {
    if (url) this.urls.push(url);
    return url;
  }

  revokeUrls() {
    for (const u of this.urls) URL.revokeObjectURL(u);
    this.urls = [];
  }

  stopPolling() {
    if (this.pollTimer) {
      clearTimeout(this.pollTimer);
      this.pollTimer = 0;
    }
  }

  setServerFormats(formats) {
    if (!Array.isArray(formats) || !formats.length) return;
    const exts = formats.map(f => (Array.isArray(f) ? f[0] : f)).filter(Boolean);
    const merged = [...new Set([...exts, "svg"])];
    this.exportFormats = merged;
    this.renderExportSelect();
  }

  renderExportSelect() {
    const sel = document.getElementById("ss-export-format");
    if (!sel) return;
    const prev = sel.value || "pes";
    sel.replaceChildren();
    for (const ext of this.exportFormats) {
      sel.add(new Option(FORMAT_LABELS[ext] || `.${ext.toUpperCase()}`, ext));
    }
    if (this.exportFormats.includes(prev)) sel.value = prev;
  }

  renderQuickChips() {
    const wrap = document.getElementById("ss-quick-chips");
    if (!wrap) return;
    wrap.replaceChildren();
    for (const text of QUICK_PROMPTS) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "ss-chip";
      btn.textContent = text;
      btn.addEventListener("click", () => {
        if (!this.state || this.state.busy || this.state.phase !== "ready") return;
        const input = document.getElementById("ss-chat-input");
        if (input) input.value = text;
        this.sendRefine(text);
      });
      wrap.append(btn);
    }
  }

  show() {
    if (this.root) this.root.hidden = false;
    if (this.proRoot) this.proRoot.hidden = true;
    document.body.classList.add("simple-mode");
    this.render();
  }

  hideToPro() {
    this.stopPolling();
    this.stopSim();
    if (this.root) this.root.hidden = true;
    if (this.proRoot) this.proRoot.hidden = false;
    document.body.classList.remove("simple-mode");
  }

  isVisible() {
    return Boolean(this.root && !this.root.hidden);
  }

  bindEvents() {
    const byId = id => document.getElementById(id);

    byId("ss-btn-new")?.addEventListener("click", () => this.resetToUpload());
    byId("ss-btn-ai")?.addEventListener("click", () => this.onOpenAiSettings?.());
    byId("ss-btn-pro")?.addEventListener("click", () => {
      const s = this.state;
      this.hideToPro();
      this.onOpenPro?.(s?.svg ? {
        svg: s.svg,
        name: s.name,
        rawBytes: s.rawBytes,
        mime: s.mime,
        report: s.report,
      } : null);
    });

    // Dropzone click + drag/drop + clipboard paste
    const dz = byId("ss-dropzone");
    dz?.addEventListener("click", () => this.fileInput?.click());
    dz?.addEventListener("keydown", e => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        this.fileInput?.click();
      }
    });
    dz?.addEventListener("dragover", e => {
      e.preventDefault();
      dz.classList.add("is-dragover");
    });
    dz?.addEventListener("dragleave", e => {
      if (!dz.contains(e.relatedTarget)) dz.classList.remove("is-dragover");
    });
    dz?.addEventListener("drop", e => {
      e.preventDefault();
      dz.classList.remove("is-dragover");
      const f = e.dataTransfer?.files?.[0];
      if (f) this.handleFile(f);
    });
    this.fileInput?.addEventListener("change", () => {
      const f = this.fileInput.files?.[0];
      this.fileInput.value = "";
      if (f) this.handleFile(f);
    });

    // Paste screenshot anywhere while in Simple Studio upload/clarify phase
    document.addEventListener("paste", e => {
      if (!this.isVisible()) return;
      if (e.target?.matches?.("input, textarea")) return;
      const items = e.clipboardData?.items;
      if (!items) return;
      for (const item of items) {
        if (item.type.startsWith("image/")) {
          const f = item.getAsFile();
          if (f) {
            e.preventDefault();
            this.handleFile(f);
            return;
          }
        }
      }
    });

    // Sync hoop change -> default width to 80% of hoop
    byId("ss-hoop")?.addEventListener("change", () => {
      const hoopStr = byId("ss-hoop").value || "100x100";
      const [hw] = hoopStr.split("x").map(Number);
      const wInput = byId("ss-width");
      if (wInput && Number.isFinite(hw) && hw > 0) {
        wInput.value = String(Math.round(hw * 0.8));
      }
    });

    byId("ss-clarify-back")?.addEventListener("click", () => this.resetToUpload());
    byId("ss-clarify-go")?.addEventListener("click", () => this.startDigitize());

    // View mode tabs on Result stage
    for (const btn of document.querySelectorAll("[data-ss-view]")) {
      btn.addEventListener("click", () => {
        if (!this.state) return;
        const nextView = btn.dataset.ssView;
        this.state.view = nextView;
        if (nextView !== "simulate") this.stopSim();
        this.renderStage();
        if (nextView === "simulate") this.openSimulator();
      });
    }

    // Built-in Stitch Simulator Player controls
    byId("ss-sim-play")?.addEventListener("click", () => this.toggleSimPlay());
    byId("ss-sim-restart")?.addEventListener("click", () => {
      if (!this.simScene) return;
      this.simPos = 0;
      this.updateSimUi();
      this.startSim();
    });
    byId("ss-sim-progress")?.addEventListener("input", e => {
      if (!this.simScene) return;
      this.stopSim();
      this.simPos = Number(e.target.value) || 0;
      this.updateSimUi();
    });
    byId("ss-sim-speed")?.addEventListener("change", e => {
      this.simSpeed = Number(e.target.value) || 5;
    });
    byId("ss-sim-mode")?.addEventListener("click", () => {
      if (!this.simCanvas) return;
      this.simCanvas.view = this.simCanvas.view === "finished" ? "lines" : "finished";
      const btn = byId("ss-sim-mode");
      if (btn) btn.textContent = this.simCanvas.view === "finished" ? "3D" : "线迹";
      this.simCanvas.draw();
    });
    document.addEventListener("keydown", e => {
      if (!this.isVisible() || this.state?.view !== "simulate") return;
      if (e.target?.matches?.("input, textarea, select, button")) return;
      if (e.key === " ") {
        e.preventDefault();
        this.toggleSimPlay();
      }
    });

    // Export button
    byId("ss-btn-export")?.addEventListener("click", () => this.exportCurrent());

    // Conversational refine
    const chatInput = byId("ss-chat-input");
    byId("ss-chat-send")?.addEventListener("click", () => {
      const text = chatInput?.value.trim() || "";
      if (text) this.sendRefine(text);
    });
    chatInput?.addEventListener("keydown", e => {
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        const text = chatInput.value.trim();
        if (text) this.sendRefine(text);
      }
    });

    byId("ss-btn-undo")?.addEventListener("click", () => this.undoVersion());
  }

  resetToUpload() {
    this.stopPolling();
    this.revokeUrls();
    this.state = null;
    this.render();
  }

  async handleFile(file) {
    if (!file) return;
    const isSvg = /\.svg$/i.test(file.name) || file.type === "image/svg+xml";
    if (isSvg) {
      // Directly hand off SVG files to Pro Canvas Editor
      const svgText = await file.text();
      this.hideToPro();
      this.onOpenPro?.({svg: svgText, name: file.name});
      return;
    }
    if (!file.type.startsWith("image/") && !/\.(png|jpe?g|webp|gif|bmp)$/i.test(file.name)) {
      this.showUploadError("请上传 PNG / JPG / WebP 等常见图片，或 SVG 矢量文件。");
      return;
    }
    if (file.size > 20 * 1024 * 1024) {
      this.showUploadError("图片大小不能超过 20 MB。");
      return;
    }

    this.stopPolling();
    this.revokeUrls();

    const buf = await file.arrayBuffer();
    const rawBytes = new Uint8Array(buf);
    const mime = file.type || (/\.jpe?g$/i.test(file.name) ? "image/jpeg" : "image/png");
    const origUrl = this.trackUrl(URL.createObjectURL(new Blob([rawBytes], {type: mime})));
    const widthMm = Number(document.getElementById("ss-width")?.value) || 80;
    const hoop = document.getElementById("ss-hoop")?.value || "100x100";
    const fabric = document.getElementById("ss-fabric")?.value || "standard";
    const machineClass = document.getElementById("ss-machine-class")?.value || "single";

    this.state = {
      phase: "clarify",
      rawBytes,
      rawBase64: bytesToBase64(rawBytes),
      mime,
      name: file.name || "artwork.png",
      origUrl,
      croppedPreviewUrl: origUrl,
      widthMm,
      hoop,
      fabric,
      machineClass,
      analysis: null,
      choices: {},
      jobId: null,
      events: [],
      svg: "",
      finalUrl: "",
      densityUrl: "",
      metrics: null,
      report: null,
      chat: [],
      versions: [],
      view: "final",
      busy: true,
      error: "",
    };

    this.render();
    await this.runAnalyze();
  }

  showUploadError(msg) {
    const el = document.getElementById("ss-upload-error");
    if (!el) return;
    el.textContent = msg;
    el.hidden = !msg;
  }

  async runAnalyze() {
    const s = this.state;
    if (!s) return;
    s.busy = true;
    s.error = "";
    this.renderClarify();

    try {
      const resp = await fetch("/api/craft/analyze", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify({
          imageBase64: s.rawBase64,
          mime: s.mime,
          name: s.name,
          widthMm: s.widthMm,
          hoop: s.hoop,
          fabric: s.fabric,
          machineClass: s.machineClass,
          trimGoal: "single_digit",
          ai: loadAiConfig(),
        }),
      });
      const data = await resp.json().catch(() => ({}));
      if (this.state !== s) return;
      if (!resp.ok || data.error) {
        throw new Error(data.error || `审稿分析失败（HTTP ${resp.status}）`);
      }
      s.analysis = data;
      s.busy = false;
      if (data.previewBase64) {
        s.croppedPreviewUrl = base64PngToUrl(data.previewBase64, u => this.trackUrl(u));
      }
      // Pre-select recommended options for each clarification card
      s.choices = {};
      for (const q of data.questions || []) {
        const rec = (q.options || []).find(o => o.recommended) || q.options?.[0];
        if (rec) s.choices[q.key] = rec.value;
      }
      this.renderClarify();
    } catch (err) {
      if (this.state !== s) return;
      s.busy = false;
      s.error = err.message || String(err);
      this.renderClarify();
    }
  }

  async startDigitize() {
    const s = this.state;
    if (!s || s.busy) return;
    const notesInput = document.getElementById("ss-clarify-notes");
    const userNotes = notesInput?.value.trim() || "";

    s.phase = "working";
    s.busy = true;
    s.error = "";
    s.events = [{
      step: 1,
      total_steps: 6,
      title_zh: "正在启动零剪线智能打版…",
      detail_zh: "根据已确认的风格方案构建刺绣工艺并执行多轮自审",
    }];
    this.render();

    try {
      const resp = await fetch("/api/auto-digitize", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify({
          imageBase64: s.rawBase64,
          mime: s.mime,
          name: s.name,
          widthMm: s.widthMm,
          hoop: s.hoop,
          fabric: s.fabric,
          machineClass: s.machineClass,
          maxRounds: 2,
          purifyMode: "auto",
          trimGoal: s.choices.trim_vs_detail === "preserve_detail" ? "preserve_detail" : "single_digit",
          precomputedIntake: s.analysis?.intake || null,
          choices: s.choices,
          userNotes,
          ai: loadAiConfig(),
        }),
      });
      const data = await resp.json().catch(() => ({}));
      if (this.state !== s) return;
      if (!resp.ok || data.error || !data.jobId) {
        throw new Error(data.error || `提交打版任务失败（HTTP ${resp.status}）`);
      }
      s.jobId = data.jobId;
      this.schedulePoll(s);
    } catch (err) {
      if (this.state !== s) return;
      s.busy = false;
      s.error = err.message || String(err);
      this.renderWorkspace();
    }
  }

  schedulePoll(s) {
    this.stopPolling();
    this.pollTimer = setTimeout(async () => {
      if (this.state !== s || !s.jobId) return;
      try {
        const resp = await fetch(`/api/auto-digitize?id=${encodeURIComponent(s.jobId)}`, {cache: "no-store"});
        const data = await resp.json().catch(() => ({}));
        if (this.state !== s) return;
        if (!resp.ok) throw new Error(data.error || `查询进度失败（HTTP ${resp.status}）`);
        if (Array.isArray(data.events) && data.events.length) {
          s.events = data.events;
        }
        if (data.status === "done" && data.result) {
          this.applyAutoResult(s, data.result);
          return;
        }
        if (data.status === "error") {
          s.busy = false;
          s.error = data.error || "智能打版失败";
          this.renderWorkspace();
          return;
        }
        this.renderWorkingOverlay();
        this.schedulePoll(s);
      } catch (err) {
        if (this.state !== s) return;
        s.busy = false;
        s.error = err.message || String(err);
        this.renderWorkspace();
      }
    }, 650);
  }

  applyAutoResult(s, res) {
    s.busy = false;
    s.phase = "ready";
    s.svg = res.svg;
    s.report = res.report;
    s.metrics = res.report?.final_metrics || null;
    s.finalUrl = base64PngToUrl(res.finalPreviewBase64, u => this.trackUrl(u));
    s.densityUrl = base64PngToUrl(res.densityPreviewBase64, u => this.trackUrl(u));
    s.view = "final";
    s.versions = [];

    const intake = res.report?.intake || {};
    const fm = s.metrics || {};
    const bm = res.report?.baseline_metrics || {};
    const purifyNote = res.report?.used_purification
      ? "原图含纹理/光影，已先做语义分色提纯并保留原图引导走针。"
      : "原图清晰，已跳过重绘直接保留原始细节。";
    const trimDelta = bm.trims != null && fm.trims != null
      ? `剪线从基线 ${bm.trims} 次压至 ${fm.trims} 次${fm.trims <= 9 ? "（已达个位数！）" : ""}。`
      : "";
    const routeNote = res.report?.route_polish_note ? `\n走线优化：${res.report.route_polish_note}` : "";

    s.chat = [{
      role: "assistant",
      text: `已完成「${intake.subject_summary_zh || s.name}」的刺绣打版！${purifyNote}${trimDelta}${routeNote}\n\n如果有任何不满意的地方（比如想再降剪线、加/去包边、调柔和针感、合色），直接在这里告诉我即可。`,
      meta: res.report?.rounds || [],
    }];
    this.render();
  }

  async sendRefine(instruction) {
    const s = this.state;
    if (!s || s.busy || !s.svg) return;
    const chatInput = document.getElementById("ss-chat-input");
    if (chatInput) chatInput.value = "";

    // Push current snapshot onto undo stack before modifying
    const prevSnapshot = {
      svg: s.svg,
      finalUrl: s.finalUrl,
      densityUrl: s.densityUrl,
      metrics: s.metrics,
    };

    s.chat.push({role: "user", text: instruction});
    s.busy = true;
    s.error = "";
    this.renderWorkspace();

    try {
      const resp = await fetch("/api/craft/refine", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify({
          svg: s.svg,
          name: s.name,
          imageBase64: s.rawBase64,
          instruction,
          history: s.chat.slice(-6).map(m => ({role: m.role, text: m.text})),
          hoop: s.hoop,
          fabric: s.fabric,
          machineClass: s.machineClass,
          ai: loadAiConfig(),
        }),
      });
      const data = await resp.json().catch(() => ({}));
      if (this.state !== s) return;
      if (!resp.ok || data.error) {
        throw new Error(data.error || `改稿失败（HTTP ${resp.status}）`);
      }

      if (data.accepted && data.svg) {
        s.versions.push(prevSnapshot);
        s.svg = data.svg;
        s.metrics = data.metricsAfter || s.metrics;
        s.finalUrl = base64PngToUrl(data.finalPreviewBase64, u => this.trackUrl(u));
        s.densityUrl = base64PngToUrl(data.densityPreviewBase64, u => this.trackUrl(u));
      }

      const deltaParts = [];
      if (data.metricsBefore && data.metricsAfter) {
        const b = data.metricsBefore;
        const a = data.metricsAfter;
        if (b.trims !== a.trims) deltaParts.push(`剪线 ${b.trims} → ${a.trims}`);
        if (b.color_blocks !== a.color_blocks) deltaParts.push(`换色 ${b.color_blocks} → ${a.color_blocks}`);
        if (b.stitches !== a.stitches) deltaParts.push(`针数 ${b.stitches} → ${a.stitches}`);
      }

      s.chat.push({
        role: "assistant",
        text: data.replyZh || "已按你的要求更新刺绣方案。",
        delta: deltaParts.join(" · "),
        logs: [...(data.opLogs || []), ...(data.routeNote ? [data.routeNote] : [])],
      });
      s.busy = false;
      this.renderWorkspace();
    } catch (err) {
      if (this.state !== s) return;
      s.busy = false;
      s.chat.push({
        role: "assistant",
        text: `这次改稿遇到了一点问题：${err.message || err}。当前版面未受影响，你可以换个说法重试。`,
      });
      this.renderWorkspace();
    }
  }

  undoVersion() {
    const s = this.state;
    if (!s || s.busy || !s.versions.length) return;
    const prev = s.versions.pop();
    s.svg = prev.svg;
    s.finalUrl = prev.finalUrl;
    s.densityUrl = prev.densityUrl;
    s.metrics = prev.metrics;
    s.chat.push({role: "assistant", text: "已撤回到上一版刺绣方案。"});
    this.renderWorkspace();
  }

  async exportCurrent() {
    const s = this.state;
    if (!s || !s.svg) return;
    const fmt = document.getElementById("ss-export-format")?.value || "pes";
    const btn = document.getElementById("ss-btn-export");
    const origText = btn?.textContent || "";
    if (btn) {
      btn.disabled = true;
      btn.textContent = `正在生成 .${fmt.toUpperCase()}…`;
    }
    try {
      const resp = await fetch("/api/export", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify({
          svg: s.svg,
          name: s.name.replace(/\.[^.]+$/, ""),
          format: fmt,
          optimizeRoutes: true,
        }),
      });
      if (!resp.ok) {
        const err = await resp.json().catch(() => ({}));
        throw new Error(err.error || `导出失败（HTTP ${resp.status}）`);
      }
      const blob = await resp.blob();
      const stem = (s.name || "zigzag_design").replace(/\.[^.]+$/, "");
      const a = document.createElement("a");
      a.href = URL.createObjectURL(blob);
      a.download = `${stem}.${fmt}`;
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 2000);
    } catch (err) {
      s.error = err.message || String(err);
      this.renderWorkspace();
    } finally {
      if (btn) {
        btn.disabled = false;
        btn.textContent = origText;
      }
    }
  }

  // -------------------------------------------------------------------------
  // Rendering
  // -------------------------------------------------------------------------

  render() {
    const s = this.state;
    const byId = id => document.getElementById(id);
    const phase = s?.phase || "upload";

    byId("ss-upload").hidden = phase !== "upload";
    byId("ss-clarify").hidden = phase !== "clarify";
    byId("ss-workspace").hidden = phase !== "working" && phase !== "ready";
    byId("ss-btn-new").hidden = phase === "upload";

    if (phase === "clarify") this.renderClarify();
    if (phase === "working" || phase === "ready") this.renderWorkspace();
  }

  renderClarify() {
    const s = this.state;
    if (!s) return;
    const byId = id => document.getElementById(id);
    const img = byId("ss-clarify-img");
    if (img) img.src = s.croppedPreviewUrl || s.origUrl;

    const sizeBadge = byId("ss-clarify-size");
    const loadingBox = byId("ss-clarify-loading");
    const contentBox = byId("ss-clarify-content");
    const errEl = byId("ss-clarify-error");
    const goBtn = byId("ss-clarify-go");

    if (errEl) {
      errEl.textContent = s.error || "";
      errEl.hidden = !s.error;
    }

    if (s.busy && !s.analysis) {
      loadingBox.hidden = false;
      contentBox.hidden = true;
      if (sizeBadge) sizeBadge.textContent = `目标宽度 ${s.widthMm} mm`;
      return;
    }

    loadingBox.hidden = true;
    contentBox.hidden = !s.analysis;
    if (!s.analysis) return;

    const a = s.analysis;
    const intake = a.intake || {};
    if (sizeBadge) {
      sizeBadge.textContent = `${a.width_mm} × ${a.height_mm} mm${a.did_crop ? " · 已自动去白边" : ""}`;
    }
    byId("ss-clarify-summary").textContent = intake.subject_summary_zh || "已完成原图审稿";
    byId("ss-clarify-pills").innerHTML = [
      `<span class="ss-tag is-blue">推荐工艺：${escapeHtml(a.recommended_style_zh || "智能混搭")}</span>`,
      `<span class="ss-tag">${intake.purify_strategy === "none" ? "原图清晰 · 自动跳过提纯" : "自动分色提纯 + 原图引导"}</span>`,
      `<span class="ss-tag is-green">目标：个位数剪线（≤ 9 次）</span>`,
    ].join("");
    byId("ss-clarify-plan").textContent = intake.craft_plan_summary_zh || "";

    const qWrap = byId("ss-clarify-questions");
    qWrap.replaceChildren();
    const questions = a.questions || [];
    if (!questions.length) {
      const note = document.createElement("div");
      note.className = "ss-clear-note";
      note.textContent = "✓ 画面风格清晰明确，没有需要纠结的分歧，点下方按钮直接开始打版。";
      qWrap.append(note);
    } else {
      for (const q of questions) {
        const block = document.createElement("div");
        block.className = "ss-q-block";
        block.innerHTML = `<div class="ss-q-head"><strong>${escapeHtml(q.title_zh)}</strong><span>${escapeHtml(q.reason_zh)}</span></div>`;
        const grid = document.createElement("div");
        grid.className = "ss-q-options";
        for (const opt of q.options || []) {
          const card = document.createElement("button");
          card.type = "button";
          card.className = "ss-opt-card" + (s.choices[q.key] === opt.value ? " is-selected" : "");
          card.innerHTML = `
            <div class="ss-opt-top">
              <strong>${escapeHtml(opt.label_zh)}</strong>
              ${opt.recommended ? '<span class="ss-rec-badge">推荐</span>' : ""}
            </div>
            <p>${escapeHtml(opt.desc_zh)}</p>
          `;
          card.addEventListener("click", () => {
            s.choices[q.key] = opt.value;
            this.renderClarify();
          });
          grid.append(card);
        }
        block.append(grid);
        qWrap.append(block);
      }
    }

    if (goBtn) {
      goBtn.disabled = s.busy;
      goBtn.textContent = questions.length ? "✦ 按我的选择开始打版" : "✦ 一键开始智能打版";
    }
  }

  renderWorkspace() {
    const s = this.state;
    if (!s) return;
    const byId = id => document.getElementById(id);

    this.renderStage();
    this.renderWorkingOverlay();
    this.renderMetrics();
    this.renderChat();

    const exportBtn = byId("ss-btn-export");
    if (exportBtn) exportBtn.disabled = s.busy || !s.svg;
    const undoBtn = byId("ss-btn-undo");
    if (undoBtn) {
      undoBtn.disabled = s.busy || !s.versions.length;
      undoBtn.hidden = !s.versions.length;
    }
    const sendBtn = byId("ss-chat-send");
    const chatInput = byId("ss-chat-input");
    if (sendBtn) sendBtn.disabled = s.busy || !s.svg;
    if (chatInput) chatInput.disabled = s.busy || !s.svg;

    const errEl = byId("ss-ws-error");
    if (errEl) {
      errEl.textContent = s.error || "";
      errEl.hidden = !s.error;
    }
  }

  renderWorkingOverlay() {
    const s = this.state;
    const overlay = document.getElementById("ss-working-overlay");
    if (!overlay || !s) return;
    if (s.phase !== "working" && !s.busy) {
      overlay.hidden = true;
      return;
    }
    overlay.hidden = false;
    const latest = s.events[s.events.length - 1];
    const stepBadge = s.phase === "working" && latest?.step && latest?.total_steps
      ? `（第 ${latest.step}/${latest.total_steps} 步）`
      : "";
    const title = s.phase === "working"
      ? `${latest?.title_zh || "正在智能打版…"}${stepBadge}`
      : "AI 打版师正在按你的要求微调针法与走线…";
    const detail = s.phase === "working"
      ? (latest?.detail_zh || "")
      : "自动校验密度安全与零剪线路由";
    const listHtml = s.phase === "working"
      ? `<ol class="ss-step-list">${s.events.map((ev, i) => `
          <li class="${i === s.events.length - 1 ? "is-cur" : "is-done"}">
            <span>${escapeHtml(ev.title_zh)}</span>
          </li>`).join("")}</ol>`
      : "";
    overlay.innerHTML = `
      <div class="ss-working-card">
        <span class="spinner"></span>
        <strong>${escapeHtml(title)}</strong>
        <p>${escapeHtml(detail)}</p>
        ${listHtml}
      </div>
    `;
  }

  renderStage() {
    const s = this.state;
    if (!s) return;
    for (const btn of document.querySelectorAll("[data-ss-view]")) {
      btn.setAttribute("aria-pressed", String(btn.dataset.ssView === s.view));
      btn.disabled = s.phase !== "ready";
    }
    const leftPane = document.getElementById("ss-pane-a");
    const rightPane = document.getElementById("ss-pane-b");
    const simWrap = document.getElementById("ss-sim-wrap");
    const imgA = leftPane?.querySelector("img");
    const badgeA = leftPane?.querySelector(".ss-pane-label");
    const imgB = rightPane?.querySelector("img");
    const badgeB = rightPane?.querySelector(".ss-pane-label");

    if (s.phase === "working" || !s.finalUrl) {
      if (simWrap) simWrap.hidden = true;
      leftPane.hidden = false;
      rightPane.hidden = true;
      imgA.src = s.croppedPreviewUrl || s.origUrl;
      imgA.hidden = false;
      badgeA.textContent = "参考原图";
      badgeA.hidden = false;
      return;
    }

    if (s.view === "simulate") {
      leftPane.hidden = true;
      rightPane.hidden = true;
      if (simWrap) simWrap.hidden = false;
      return;
    }

    if (simWrap) simWrap.hidden = true;
    leftPane.hidden = false;
    if (s.view === "compare") {
      rightPane.hidden = false;
      imgA.src = s.croppedPreviewUrl || s.origUrl;
      imgA.hidden = false;
      badgeA.textContent = "参考原图";
      badgeA.hidden = false;
      imgB.src = s.finalUrl;
      imgB.hidden = false;
      badgeB.textContent = "刺绣成品仿真";
      badgeB.hidden = false;
    } else if (s.view === "density") {
      rightPane.hidden = true;
      imgA.src = s.densityUrl || s.finalUrl;
      imgA.hidden = false;
      badgeA.textContent = "品红点=剪线位置 · 黄/红=局部高密度";
      badgeA.hidden = false;
    } else {
      rightPane.hidden = true;
      imgA.src = s.finalUrl;
      imgA.hidden = false;
      badgeA.textContent = "刺绣成品仿真";
      badgeA.hidden = false;
    }
  }

  // -------------------------------------------------------------------------
  // Built-in WebGL2 Stitch Simulator Player
  // -------------------------------------------------------------------------

  ensureSimCanvas() {
    if (this.simCanvas) return this.simCanvas;
    const el = document.getElementById("ss-sim-canvas");
    if (!el) return null;
    this.simCanvas = new StitchCanvas(el, () => false, () => {});
    this.simCanvas.view = "finished";
    this.simCanvas.grid = false;
    this.simCanvas.tool = "pan";
    this.simSpeed = Number(document.getElementById("ss-sim-speed")?.value) || 5;
    this.simPos = 0;
    this.simPlaying = false;
    this.simRaf = 0;
    this.simScene = null;
    this.simSvg = "";
    return this.simCanvas;
  }

  async openSimulator() {
    const s = this.state;
    if (!s || !s.svg) return;
    const canvas = this.ensureSimCanvas();
    if (!canvas) return;
    const loading = document.getElementById("ss-sim-loading");
    if (this.simSvg === s.svg && this.simScene) {
      canvas.fit();
      this.updateSimUi();
      if (this.simPos >= this.simScene.stitches) this.simPos = 0;
      this.startSim();
      return;
    }
    if (loading) loading.hidden = false;
    this.stopSim();
    try {
      const resp = await fetch("/api/plan", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify({svg: s.svg, name: s.name || "design"}),
      });
      const data = await resp.json().catch(() => ({}));
      if (this.state !== s) return;
      if (!resp.ok || !data.scene) {
        throw new Error(data.error || "加载走针数据失败");
      }
      this.simSvg = s.svg;
      this.simScene = data.scene;
      canvas.setScene(data.scene, true);
      const slider = document.getElementById("ss-sim-progress");
      if (slider) slider.max = String(Math.max(1, data.scene.stitches || 1));
      this.simPos = 0;
      this.updateSimUi();
      this.startSim();
    } catch (err) {
      s.error = err.message || String(err);
      this.renderWorkspace();
    } finally {
      if (loading) loading.hidden = true;
    }
  }

  toggleSimPlay() {
    if (!this.simScene) {
      this.openSimulator();
      return;
    }
    if (this.simPlaying) {
      this.stopSim();
    } else {
      if (this.simPos >= this.simScene.stitches) this.simPos = 0;
      this.startSim();
    }
  }

  startSim() {
    if (!this.simScene || this.simPlaying) return;
    this.simPlaying = true;
    this.simLastTs = performance.now();
    this.updateSimUi();
    const tick = now => {
      if (!this.simPlaying || !this.simScene) return;
      const dt = Math.min(0.1, (now - this.simLastTs) / 1000);
      this.simLastTs = now;
      const speed = this.simSpeed || 5;
      this.simPos = Math.min(this.simScene.stitches, this.simPos + dt * 180 * speed);
      this.updateSimUi();
      if (this.simPos >= this.simScene.stitches) {
        this.stopSim();
        return;
      }
      this.simRaf = requestAnimationFrame(tick);
    };
    this.simRaf = requestAnimationFrame(tick);
  }

  stopSim() {
    this.simPlaying = false;
    if (this.simRaf) {
      cancelAnimationFrame(this.simRaf);
      this.simRaf = 0;
    }
    const btn = document.getElementById("ss-sim-play");
    if (btn) btn.textContent = "▶";
  }

  updateSimUi() {
    const sc = this.simScene;
    if (!sc || !this.simCanvas) return;
    const pos = Math.floor(this.simPos || 0);
    this.simCanvas.progress = pos;
    this.simCanvas.draw();
    const slider = document.getElementById("ss-sim-progress");
    if (slider) slider.value = String(pos);
    const playBtn = document.getElementById("ss-sim-play");
    if (playBtn) playBtn.textContent = this.simPlaying ? "⏸" : "▶";
    const status = document.getElementById("ss-sim-status");
    if (status) {
      // Determine current color block index from stitch count.
      let acc = 0;
      let curBlk = 1;
      const blocks = sc.blocks || [];
      for (let i = 0; i < blocks.length; i++) {
        let blkPts = 0;
        for (const r of blocks[i].runs || []) blkPts += Math.floor(r.length / 2);
        acc += blkPts;
        if (pos <= acc) {
          curBlk = i + 1;
          break;
        }
        curBlk = i + 1;
      }
      status.textContent = `${pos.toLocaleString()} / ${(sc.stitches || 0).toLocaleString()} 针 · 第 ${curBlk}/${Math.max(1, blocks.length)} 色`;
    }
  }

  renderMetrics() {
    const s = this.state;
    const bar = document.getElementById("ss-metrics-bar");
    if (!bar) return;
    const m = s?.metrics;
    if (!m) {
      bar.hidden = true;
      return;
    }
    bar.hidden = false;
    const trimsGood = m.trims <= 9;
    bar.innerHTML = `
      <div class="ss-metric ${trimsGood ? "is-star" : ""}">
        <span>剪线次数</span>
        <strong>${m.trims} 次 ${trimsGood ? '<em class="ss-star-tag">个位数</em>' : ""}</strong>
      </div>
      <div class="ss-metric">
        <span>换色次数</span>
        <strong>${m.color_blocks} 色</strong>
      </div>
      <div class="ss-metric">
        <span>总针数</span>
        <strong>${Number(m.stitches || 0).toLocaleString("zh-CN")} 针</strong>
      </div>
      <div class="ss-metric">
        <span>预计绣时</span>
        <strong>${m.est_minutes} 分钟</strong>
      </div>
    `;
  }

  renderChat() {
    const s = this.state;
    const box = document.getElementById("ss-chat-log");
    if (!box || !s) return;
    box.replaceChildren();
    for (const msg of s.chat) {
      const el = document.createElement("div");
      el.className = `ss-msg is-${msg.role}`;
      const body = document.createElement("div");
      body.className = "ss-msg-bubble";
      body.innerHTML = escapeHtml(msg.text).replace(/\n/g, "<br>");
      if (msg.delta) {
        const d = document.createElement("div");
        d.className = "ss-msg-delta";
        d.textContent = msg.delta;
        body.append(d);
      }
      if (Array.isArray(msg.logs) && msg.logs.length) {
        const det = document.createElement("details");
        det.className = "ss-msg-logs";
        det.innerHTML = `<summary>查看执行细节（${msg.logs.length} 项）</summary><ul>${msg.logs.map(l => `<li>${escapeHtml(l)}</li>`).join("")}</ul>`;
        body.append(det);
      }
      el.append(body);
      box.append(el);
    }
    box.scrollTop = box.scrollHeight;
  }
}
