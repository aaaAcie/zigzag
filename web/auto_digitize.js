// Master Digitizer Agent modal for Web (`POST/GET /api/auto-digitize`).
// Gives users a dead-simple "drop target artwork -> production embroidery file" flow
// while transparently showing purification routing, stitch mix, trim reduction, and
// density diagnostics.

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

function detectMime(filename) {
  const ext = (filename.split(".").pop() || "").toLowerCase();
  if (ext === "png") return "image/png";
  if (ext === "webp") return "image/webp";
  if (ext === "gif") return "image/gif";
  return "image/jpeg";
}

function getImageDimensions(bytes, mime = "image/png") {
  return new Promise((resolve, reject) => {
    const blob = new Blob([bytes], {type: mime});
    const url = URL.createObjectURL(blob);
    const img = new Image();
    img.onload = () => {
      const dims = {width: img.naturalWidth || 1, height: img.naturalHeight || 1};
      URL.revokeObjectURL(url);
      resolve(dims);
    };
    img.onerror = () => {
      URL.revokeObjectURL(url);
      reject(new Error("无法解析图片尺寸。"));
    };
    img.src = url;
  });
}

function base64PngToUrl(b64, trackUrl) {
  if (!b64) return "";
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return trackUrl(new Blob([bytes], {type: "image/png"}));
}

const STYLE_LABELS = {
  flat_logo: "扁平矢量 Logo",
  badge_emblem: "徽章 / 贴片",
  cartoon_bold: "明快卡通色块",
  fine_linework: "精细线稿 / 细脉",
  botanical_organic: "植物 / 有机纹理",
  realistic_textured: "写实光影质感",
  embroidery_photo: "实拍刺绣翻拍",
};

const BASE_LABELS = {
  preview: "精准矢量描摹",
  regions: "自由色块分层",
  layered: "自然叠绣（距离场）",
  streamline: "流线针绘（方向场）",
  contour: "轮廓榻榻米+包边",
  directional: "定向榻榻米",
};

const fmtNum = new Intl.NumberFormat("zh-CN");

export class AutoDigitizeModal {
  constructor({getHoop, getFabric, getMachine, onCommit, onSwitchManual, onOpenAiSettings}) {
    this.getHoop = getHoop;
    this.getFabric = getFabric;
    this.getMachine = getMachine;
    this.onCommit = onCommit;
    this.onSwitchManual = onSwitchManual;
    this.onOpenAiSettings = onOpenAiSettings;

    this.dialog = document.getElementById("auto-digitize-dialog");
    this.state = null;
    this.pollTimer = null;
    this.objectUrls = new Set();

    this.bindEvents();
  }

  trackUrl(blob) {
    const url = URL.createObjectURL(blob);
    this.objectUrls.add(url);
    return url;
  }

  revokeAllUrls() {
    for (const u of this.objectUrls) URL.revokeObjectURL(u);
    this.objectUrls.clear();
  }

  bindEvents() {
    const byId = id => document.getElementById(id);
    byId("ad-close").addEventListener("click", () => this.close());
    byId("ad-cancel").addEventListener("click", () => this.close());
    this.dialog.addEventListener("cancel", e => {
      e.preventDefault();
      if (this.state?.busy) return;
      this.close();
    });

    byId("ad-switch-manual").addEventListener("click", () => {
      if (!this.state || this.state.busy) return;
      const snap = {
        rawBytes: this.state.rawBytes,
        mime: this.state.mime,
        name: this.state.name,
        filename: this.state.filename,
        target: this.state.target,
      };
      this.close();
      this.onSwitchManual?.(snap);
    });

    byId("ad-ai-settings").addEventListener("click", () => {
      this.onOpenAiSettings?.();
    });

    byId("ad-fit-hoop").addEventListener("click", () => {
      if (!this.state || this.state.busy) return;
      const [hw, hh] = this.getHoop();
      const fit = Math.round(Math.max(8, Math.min(hw * 0.8, (hh * 0.8) / this.state.aspect)) * 2) / 2;
      this.state.widthMm = fit;
      byId("ad-width").value = fit.toFixed(1);
      byId("ad-height-label").textContent = `× ${(fit * this.state.aspect).toFixed(1)} mm`;
    });

    byId("ad-width").addEventListener("change", e => {
      if (!this.state) return;
      const v = Number(e.target.value);
      if (Number.isFinite(v) && v >= 5) {
        this.state.widthMm = Math.min(400, Math.max(5, v));
        byId("ad-height-label").textContent = `× ${(this.state.widthMm * this.state.aspect).toFixed(1)} mm`;
      }
    });

    for (const btn of this.dialog.querySelectorAll("[data-ad-view]")) {
      btn.addEventListener("click", () => {
        if (!this.state) return;
        this.state.view = btn.dataset.adView;
        this.renderStage();
      });
    }

    byId("ad-start").addEventListener("click", () => {
      if (!this.state || this.state.busy) return;
      this.startJob();
    });

    byId("ad-confirm").addEventListener("click", () => this.commit());
  }

  async openFromFile(file, {target = "open"} = {}) {
    const buf = await file.arrayBuffer();
    const rawBytes = new Uint8Array(buf);
    const mime = file.type || detectMime(file.name);
    const name = file.name.replace(/\.[^.]+$/, "") || "design";
    await this.openImage({rawBytes, mime, name, filename: file.name, target});
  }

  async openFromExisting(doc) {
    const src = doc?.traceSource;
    if (!src?.rawBytes) return;
    await this.openImage({
      rawBytes: src.rawBytes,
      mime: src.mime || "image/png",
      name: src.name || doc.name || "design",
      filename: src.filename || doc.filename || "design.png",
      target: "replace",
      existingAutoResult: doc.autoResult || null,
    });
  }

  async openImage({rawBytes, mime, name, filename, target = "open", existingAutoResult = null}) {
    this.cleanup();
    const dims = await getImageDimensions(rawBytes, mime);
    const aspect = dims.height / Math.max(1, dims.width);
    const [hw, hh] = this.getHoop();
    const fitWidth = Math.round(Math.max(10, Math.min(hw * 0.8, (hh * 0.8) / aspect)) * 2) / 2;
    const rawUrl = this.trackUrl(new Blob([rawBytes], {type: mime}));

    this.state = {
      rawBytes,
      mime,
      name,
      filename,
      target,
      width: dims.width,
      height: dims.height,
      aspect,
      widthMm: fitWidth,
      rawUrl,
      finalUrl: "",
      baselineUrl: "",
      densityUrl: "",
      purifiedUrl: "",
      view: "orig_vs_final",
      busy: false,
      jobId: null,
      events: [],
      error: "",
      result: null,
    };

    const byId = id => document.getElementById(id);
    byId("ad-width").value = fitWidth.toFixed(1);
    byId("ad-height-label").textContent = `× ${(fitWidth * aspect).toFixed(1)} mm`;
    byId("ad-fabric").value = this.getFabric?.() || "standard";
    byId("ad-rounds").value = "2";
    byId("ad-purify").value = "auto";
    byId("ad-notes").value = "";

    if (existingAutoResult) {
      this.hydrateResult(existingAutoResult);
    }

    this.renderAll();
    if (!this.dialog.open) this.dialog.showModal();
  }

  hydrateResult(res) {
    const s = this.state;
    if (!s || !res) return;
    s.result = res;
    s.finalUrl = base64PngToUrl(res.finalPreviewBase64, b => this.trackUrl(b));
    s.baselineUrl = base64PngToUrl(res.baselinePreviewBase64, b => this.trackUrl(b));
    s.densityUrl = base64PngToUrl(res.densityPreviewBase64, b => this.trackUrl(b));
    s.purifiedUrl = base64PngToUrl(res.purifiedBase64, b => this.trackUrl(b));
    s.view = "orig_vs_final";
  }

  async startJob() {
    const s = this.state;
    if (!s || s.busy) return;
    const byId = id => document.getElementById(id);
    const widthMm = Number(byId("ad-width").value) || s.widthMm;
    const fabric = byId("ad-fabric").value || "standard";
    const maxRounds = Number(byId("ad-rounds").value) || 2;
    const purifyMode = byId("ad-purify").value || "auto";
    const userNotes = byId("ad-notes").value.trim();
    const [hw, hh] = this.getHoop();
    const machine = this.getMachine?.() || "";
    const ai = loadAiConfig();

    s.widthMm = widthMm;
    s.busy = true;
    s.error = "";
    s.result = null;
    s.events = [{
      stage: "queued",
      step: 0,
      total_steps: 4 + maxRounds,
      title_zh: "正在提交给经验打版师 Agent…",
      detail_zh: "上传原图并加载 Wilcom/Tajima 刺绣工艺规范",
    }];
    this.renderAll();

    try {
      const resp = await fetch("/api/auto-digitize", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify({
          imageBase64: bytesToBase64(s.rawBytes),
          mime: s.mime,
          name: s.name,
          widthMm,
          hoop: `${hw}x${hh}`,
          fabric,
          machine,
          maxRounds,
          purifyMode,
          userNotes,
          ai,
        }),
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || data.error || !data.jobId) {
        throw new Error(data.error || `提交智能打版失败（HTTP ${resp.status}）`);
      }
      if (this.state !== s) return;
      s.jobId = data.jobId;
      this.schedulePoll(s);
    } catch (err) {
      if (this.state !== s) return;
      s.busy = false;
      s.error = err.message || String(err);
      this.renderAll();
    }
  }

  schedulePoll(s) {
    clearTimeout(this.pollTimer);
    this.pollTimer = setTimeout(async () => {
      if (this.state !== s || !s.busy || !s.jobId) return;
      try {
        const resp = await fetch(`/api/auto-digitize?id=${encodeURIComponent(s.jobId)}`, {cache: "no-store"});
        const data = await resp.json().catch(() => ({}));
        if (this.state !== s) return;
        if (!resp.ok) {
          throw new Error(data.error || `查询进度失败（HTTP ${resp.status}）`);
        }
        if (Array.isArray(data.events) && data.events.length) {
          s.events = data.events;
        }
        if (data.status === "done" && data.result) {
          s.busy = false;
          this.hydrateResult(data.result);
          this.renderAll();
          return;
        }
        if (data.status === "error") {
          s.busy = false;
          s.error = data.error || "智能打版执行失败。";
          this.renderAll();
          return;
        }
        this.renderTimeline();
        this.renderControls();
        this.schedulePoll(s);
      } catch (err) {
        if (this.state !== s) return;
        s.busy = false;
        s.error = err.message || String(err);
        this.renderAll();
      }
    }, 650);
  }

  renderAll() {
    this.renderControls();
    this.renderStage();
    this.renderTimeline();
    this.renderReport();
  }

  renderControls() {
    const s = this.state;
    if (!s) return;
    const byId = id => document.getElementById(id);
    const startBtn = byId("ad-start");
    startBtn.disabled = s.busy;
    startBtn.textContent = s.busy
      ? "AI 打版师正在审图与精修…"
      : s.result
        ? "✦ 重新智能打版"
        : "✦ 一键 AI 智能打版";

    for (const id of ["ad-width", "ad-fit-hoop", "ad-fabric", "ad-rounds", "ad-purify", "ad-notes", "ad-switch-manual"]) {
      byId(id).disabled = s.busy;
    }

    const confirmBtn = byId("ad-confirm");
    confirmBtn.disabled = s.busy || !s.result?.svg;
    confirmBtn.textContent = s.target === "replace" ? "✓ 应用到当前画布" : "✓ 打开成品到画布并导出";

    const errEl = byId("ad-error");
    errEl.hidden = !s.error;
    errEl.textContent = s.error;
  }

  renderStage() {
    const s = this.state;
    if (!s) return;
    const byId = id => document.getElementById(id);
    const viewBar = byId("ad-view-tabs");
    const hasResult = Boolean(s.result);
    viewBar.hidden = !hasResult;
    for (const b of viewBar.querySelectorAll("[data-ad-view]")) {
      b.setAttribute("aria-pressed", String(b.dataset.adView === s.view));
    }

    const stage = byId("ad-stage");
    const leftPane = byId("ad-pane-left");
    const rightPane = byId("ad-pane-right");

    const setPane = (pane, url, badge, spinning) => {
      const img = pane.querySelector("img");
      const badgeEl = pane.querySelector(".pane-badge");
      const spinEl = pane.querySelector(".pane-spinner");
      if (url) {
        img.src = url;
        img.hidden = false;
      } else {
        img.removeAttribute("src");
        img.hidden = true;
      }
      badgeEl.hidden = !badge;
      badgeEl.textContent = badge || "";
      spinEl.hidden = !spinning;
    };

    if (!hasResult) {
      stage.classList.remove("split");
      rightPane.hidden = true;
      setPane(leftPane, s.rawUrl, s.busy ? "原始样稿 · 打版中…" : "原始样稿", s.busy);
      return;
    }

    if (s.view === "density") {
      stage.classList.remove("split");
      rightPane.hidden = true;
      setPane(leftPane, s.densityUrl, "密度热力（黄≥2.5 / 红≥4.0）+ 洋红剪线点", false);
    } else if (s.view === "base_vs_final") {
      stage.classList.add("split");
      rightPane.hidden = false;
      setPane(leftPane, s.baselineUrl, "精修前（基础版）", false);
      setPane(rightPane, s.finalUrl, "精修后（AI 打版成品）", false);
    } else {
      stage.classList.add("split");
      rightPane.hidden = false;
      setPane(leftPane, s.rawUrl, "原始目标样稿", false);
      setPane(rightPane, s.finalUrl, "最终刺绣效果仿真", false);
    }
  }

  renderTimeline() {
    const s = this.state;
    const list = document.getElementById("ad-timeline");
    const wrap = document.getElementById("ad-timeline-wrap");
    if (!s || !s.events.length) {
      wrap.hidden = true;
      return;
    }
    wrap.hidden = false;
    const frag = document.createDocumentFragment();
    s.events.forEach((ev, idx) => {
      const isLast = idx === s.events.length - 1;
      const li = document.createElement("li");
      li.className = "ad-step" + (isLast && s.busy ? " active" : " done");
      const title = document.createElement("strong");
      title.textContent = ev.title_zh || ev.stage;
      const detail = document.createElement("p");
      detail.textContent = ev.detail_zh || "";
      li.append(title, detail);
      frag.append(li);
    });
    list.replaceChildren(frag);
    list.scrollTop = list.scrollHeight;
  }

  renderReport() {
    const s = this.state;
    const box = document.getElementById("ad-report");
    if (!s?.result?.report) {
      box.hidden = true;
      return;
    }
    box.hidden = false;
    const rep = s.result.report;
    const base = rep.baseline_metrics || {};
    const fin = rep.final_metrics || {};
    const intake = rep.intake || {};

    // Strategy pills
    const pills = document.getElementById("ad-report-pills");
    const pillTexts = [
      STYLE_LABELS[intake.art_style] || intake.art_style || "综合图稿",
      rep.used_purification
        ? (rep.reused_purified_cache ? "复用提纯底稿" : "按需语义提纯")
        : "跳过提纯 · 原图直出",
      `基底：${BASE_LABELS[intake.base_strategy] || intake.base_strategy || ""}`,
      rep.texture_guided ? "原图纹理导向" : null,
      intake.wants_outer_border ? `外包边 ${intake.border_width_mm}mm` : "无强加外包边",
    ].filter(Boolean);
    pills.replaceChildren(...pillTexts.map(txt => {
      const span = document.createElement("span");
      span.className = "ad-pill";
      span.textContent = txt;
      return span;
    }));

    document.getElementById("ad-report-summary").textContent = rep.summary_zh || "";

    // Before -> After metrics grid
    const trimsBefore = base.trims ?? 0;
    const trimsAfter = fin.trims ?? 0;
    const trimDelta = trimsAfter - trimsBefore;
    const trimDeltaTxt = trimsBefore > 0 && trimDelta < 0
      ? `（省 ${Math.abs(trimDelta)} 刀 · -${Math.round(Math.abs(trimDelta) * 100 / trimsBefore)}%）`
      : trimDelta === 0 ? "（保持最优）" : `（+${trimDelta}）`;

    const peak = fin.density_peak ?? 0;
    const densityTag = peak >= 4.0 ? "偏密" : peak >= 2.8 ? "适中" : "轻松安全";

    const grid = document.getElementById("ad-metrics-grid");
    const cards = [
      {label: "总针数", val: fmtNum.format(fin.stitches ?? 0), sub: `基线 ${fmtNum.format(base.stitches ?? 0)}`},
      {label: "剪线次数", val: `${trimsAfter} 次`, sub: `基线 ${trimsBefore} ${trimDeltaTxt}`, good: trimDelta <= 0},
      {label: "换线色段", val: `${fin.color_blocks ?? 0} 段`, sub: `${fin.unique_colors ?? 0} 色（基线 ${base.color_blocks ?? 0} 段）`},
      {label: "密度峰值", val: `${peak.toFixed(1)}/mm²`, sub: `${densityTag} · 约 ${fin.est_minutes ?? 1} 分钟`, warn: peak >= 4.0},
    ];
    grid.replaceChildren(...cards.map(c => {
      const div = document.createElement("div");
      div.className = "ad-metric" + (c.good ? " good" : "") + (c.warn ? " warn" : "");
      const l = document.createElement("span");
      l.textContent = c.label;
      const v = document.createElement("strong");
      v.textContent = c.val;
      const sub = document.createElement("small");
      sub.textContent = c.sub;
      div.append(l, v, sub);
      return div;
    }));

    // Per-round craft decisions
    const roundsEl = document.getElementById("ad-rounds-list");
    const frag = document.createDocumentFragment();
    for (const r of (rep.rounds || [])) {
      const item = document.createElement("div");
      item.className = "ad-round-item" + (r.accepted ? "" : " rolled-back");
      const head = document.createElement("strong");
      head.textContent = `第 ${r.round} 轮 · ${r.focus_zh}${r.accepted ? "" : "（已自动回滚保护）"}`;
      const p1 = document.createElement("p");
      p1.textContent = r.assessment_zh || "";
      item.append(head, p1);
      if (r.tradeoffs_zh) {
        const p2 = document.createElement("p");
        p2.className = "ad-tradeoff";
        p2.textContent = `取舍：${r.tradeoffs_zh}`;
        item.append(p2);
      }
      if (Array.isArray(r.op_logs) && r.op_logs.length) {
        const ul = document.createElement("ul");
        for (const log of r.op_logs.slice(0, 8)) {
          const li = document.createElement("li");
          li.textContent = log;
          ul.append(li);
        }
        item.append(ul);
      }
      if (r.rollback_reason) {
        const rb = document.createElement("p");
        rb.className = "ai-error";
        rb.textContent = r.rollback_reason;
        item.append(rb);
      }
      frag.append(item);
    }
    if (rep.route_polish_note) {
      const note = document.createElement("p");
      note.className = "ad-tradeoff";
      note.textContent = `收尾：${rep.route_polish_note}`;
      frag.append(note);
    }
    roundsEl.replaceChildren(frag);
  }

  commit() {
    const s = this.state;
    if (!s || s.busy || !s.result?.svg) return;
    const payload = {
      svg: s.result.svg,
      target: s.target,
      autoResult: s.result,
      traceSource: {
        name: s.name,
        filename: s.filename,
        mime: s.mime,
        rawBytes: s.rawBytes,
        activeBytes: s.rawBytes,
        aiCleaned: false,
        useRawTexture: true,
        fromLibrary: false,
        aiAdvice: null,
        opts: {
          mode: s.result.report?.intake?.base_strategy || "regions",
          colors: s.result.report?.intake?.target_colors || 0,
          cleanup: s.result.report?.intake?.cleanup || "balanced",
          widthMm: s.widthMm,
          detail: 60,
          speckleMm: 0.5,
          removeBackground: true,
          lines: false,
          lineWidthMm: 1.5,
        },
      },
    };
    this.close();
    this.onCommit?.(payload);
  }

  close() {
    clearTimeout(this.pollTimer);
    if (this.dialog.open) this.dialog.close();
    this.cleanup();
  }

  cleanup() {
    clearTimeout(this.pollTimer);
    this.pollTimer = null;
    this.state = null;
    this.revokeAllUrls();
  }
}
