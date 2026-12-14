// Web Trace Image Modal, AI Vision Diagnosis & Purification, and IndexedDB Cleaned Library.
// Mirrors the desktop Studio workflow (`src/studio/trace_ui.rs`) so Web and Desktop share the exact same UX.

export const TRACE_MODES = [
  {
    id: "layered",
    title: "自然叠绣（距离场通用）",
    desc: "按局部宽度自动分流：宽面羽化榻榻米 + 窄带平包针 + 细脉走针",
  },
  {
    id: "streamline",
    title: "流线针绘（方向场）",
    desc: "沿图像纹理流场生成连续弯曲流线，呈现手工针绘质感",
  },
  {
    id: "contour",
    title: "榻榻米 + 平包针包边",
    desc: "对称针角和立体平包针包边，适合色块分明的徽章与扁平图案",
  },
  {
    id: "directional",
    title: "定向榻榻米",
    desc: "自动识别榻榻米方向，并保留中心纹理细节，效果平整",
  },
  {
    id: "preview",
    title: "简洁图案",
    desc: "为扁平图标和标志生成清晰的色块与线条",
  },
  {
    id: "regions",
    title: "色块区域",
    desc: "把相连色块保留成可编辑填充对象",
  },
];

export const CLEANUP_LEVELS = [
  {
    id: "preserve_fine",
    label: "保细脉",
    desc: "保护极细叶脉、细描边与小高光（适合 2 色细脉图、线稿）",
  },
  {
    id: "balanced",
    label: "均衡",
    desc: "按色差自动区分：保留高对比细节，合并低对比过渡碎斑与抗锯齿假边",
  },
  {
    id: "simplify_speckles",
    label: "强去碎块",
    desc: "强力合并小碎块与窄过渡条，大幅减少剪线和耗时（适合多色图切榻榻米模式）",
  },
];

export function traceModeLabel(id) {
  return TRACE_MODES.find(m => m.id === id)?.title ?? id;
}

export function cleanupLabel(id) {
  return CLEANUP_LEVELS.find(c => c.id === id)?.label ?? id;
}

const IMAGE_TYPE_LABELS = {
  realistic_textured: "写实 / 斑纹纹理",
  flat_linework: "扁平线稿 / 细脉",
  bold_graphic: "粗色块 / 徽章图案",
};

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

function saveAiConfig(cfg) {
  localStorage.setItem(AI_CONFIG_KEY, JSON.stringify(cfg));
}

const DIAGNOSE_PROMPT = [
  "You are an expert machine-embroidery digitizer analyzing a source image before purification and stitch planning (home embroidery machine, ~100x100 mm hoop, ~0.4 mm physical thread width).",
  "Think from the first principles of physical thread on fabric:",
  "1. Thread is a physical ~0.4 mm filament, NOT a pixel. Isolated tiny specks or thin anti-aliased transition fringes force slow jumps, thread trims, and lock-stitch knots.",
  "2. Coherent main thread tones stitch far cleaner than noisy micro-shades.",
  "3. Strictly preserve the source image's native artistic style, authentic hues, and dark-to-light balance. Remove only background clutter, cast shadows, camera/compression noise, glare, and physical stitch/fabric grain if it is a photo of an existing embroidered piece.",
  "4. Our engine offers three primary embroidery modes:",
  '   - "layered" (自然叠绣): solid dark base Tatami + feathered organic upper patches + narrow Satin + single-run fine lines. Ideal for realistic, painterly, multi-tone textured subjects AND fine-linework artwork.',
  '   - "streamline" (流线针绘): continuous curved directional flow stitches following image flow fields. Ideal for painterly, fur/feather, organic, or flowing linework subjects.',
  '   - "contour" (榻榻米+平包针包边): crisp non-overlapping Tatami color blocks + smooth Satin outer border. Ideal for flat logos, badges, cartoons, and bold clean regions; on complex multi-tone images it needs aggressive speckle cleanup ("simplify_speckles") to avoid excessive trims.',
  "5. Our engine offers three discrete speckle-cleanup levels:",
  '   - "preserve_fine": protects thin high-contrast lines, outlines, and small highlights (~0.2 mm² floor).',
  '   - "balanced": keeps high-contrast structures while merging low/medium-contrast transition speckles and anti-aliasing fringes.',
  '   - "simplify_speckles": aggressively merges small mottling patches and narrow (<2 mm) transition slivers to keep trims and sew time low.',
  "",
  "Inspect the attached image carefully and reply with STRICT JSON ONLY (no markdown fences, no extra prose) matching this schema:",
  "{",
  '  "image_type": "realistic_textured" | "flat_linework" | "bold_graphic",',
  '  "style_reason_zh": "一句话说明原图风格与关键视觉特征（简体中文，不超过28字）",',
  '  "recommended_mode": "layered" | "streamline" | "contour",',
  '  "mode_reason_zh": "一句话从刺绣针法与剪线工艺角度说明为何最推荐该模式（简体中文，不超过36字）",',
  '  "purify_guidance": "Concise English note for a flat matte silk-screen color-separation plate: list the 4-7 exact solid thread colors, key silhouette/structural details, and organic vs crisp block-edge character to preserve (never ask for smooth gradients, glossy highlights, or 3D shading).",',
  '  "modes": {',
  '    "layered":    {"colors": 4, "cleanup": "balanced",          "note_zh": "简短参数理由（<=18字）"},',
  '    "streamline": {"colors": 4, "cleanup": "balanced",          "note_zh": "简短参数理由（<=18字）"},',
  '    "contour":    {"colors": 4, "cleanup": "simplify_speckles", "note_zh": "简短参数理由（<=18字）"}',
  "  }",
  "}",
].join("\n");

const STYLE_PROMPTS = {
  auto: "Recreate this exact image as a clean flat 2D vector-style illustration on a transparent background. Faithfully preserve the exact silhouette, proportions, outer border, natural original colors, and intricate layered color shapes, while completely removing any physical stitch/fabric texture, 3D relief, lighting, shadows, and tiny stray highlight dots.",
  realistic: "Recreate this exact image as a detailed flat 2D botanical/editorial illustration with clean solid color fills on a transparent background. Faithfully preserve the exact silhouette, proportions, outer border, rich natural color hierarchy, and intricate organic feathered color shapes, while removing physical stitch/fabric texture, 3D shading, glare, shadows, and tiny stray highlight dots.",
  flat: "Recreate this exact image as an ultra-clean flat 2D vector graphic on a transparent background. Preserve the exact silhouette, proportions, borders, colors, and clean lines using crisp smooth solid color fills only—removing all shading, gradients, surface texture, glare, and shadows.",
};

// ── IndexedDB Cleaned Library (`zigzag-cleaned-library`) ──

const LIB_DB_NAME = "zigzag-cleaned-library";
const LIB_STORE = "blueprints";

function openLibraryDb() {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(LIB_DB_NAME, 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(LIB_STORE)) {
        const store = db.createObjectStore(LIB_STORE, {keyPath: "id"});
        store.createIndex("rawHash", "rawHash", {unique: false});
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

export async function listCleanedLibrary() {
  const db = await openLibraryDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(LIB_STORE, "readonly");
    const req = tx.objectStore(LIB_STORE).getAll();
    req.onsuccess = () => {
      const items = req.result || [];
      items.sort((a, b) => (b.savedAt || 0) - (a.savedAt || 0));
      resolve(items);
    };
    req.onerror = () => reject(req.error);
  });
}

export async function lookupCleanedByHash(rawHash) {
  if (!rawHash) return null;
  const db = await openLibraryDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(LIB_STORE, "readonly");
    const req = tx.objectStore(LIB_STORE).index("rawHash").getAll(rawHash);
    req.onsuccess = () => {
      const list = req.result || [];
      list.sort((a, b) => (b.savedAt || 0) - (a.savedAt || 0));
      resolve(list[0] || null);
    };
    req.onerror = () => reject(req.error);
  });
}

const MAX_RAW_LIBRARY_BYTES = 8 * 1024 * 1024;

export async function saveCleanedToLibrary({stem, rawHash, pngBytes, rawBytes, rawMime, advice}) {
  const db = await openLibraryDb();
  const safeStem = (stem || "cleaned").replace(/[\/\\:]/g, "_").replace(/_clean$/i, "");
  const id = `${safeStem}_clean.png`;
  const entry = {
    id,
    name: `${safeStem}_clean`,
    filename: id,
    rawHash: rawHash || "",
    pngBytes: pngBytes instanceof Uint8Array ? pngBytes : new Uint8Array(pngBytes),
    advice: advice || null,
    savedAt: Date.now(),
  };
  if (rawBytes?.length > 0 && rawBytes.length <= MAX_RAW_LIBRARY_BYTES) {
    const rawUint8 = rawBytes instanceof Uint8Array ? rawBytes : new Uint8Array(rawBytes);
    entry.rawBase64 = bytesToBase64(rawUint8);
    entry.rawMime = rawMime || "image/png";
  }
  return new Promise((resolve, reject) => {
    const tx = db.transaction(LIB_STORE, "readwrite");
    tx.objectStore(LIB_STORE).put(entry);
    tx.oncomplete = () => resolve(entry);
    tx.onerror = () => reject(tx.error);
  });
}

export async function deleteCleanedFromLibrary(id) {
  const db = await openLibraryDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(LIB_STORE, "readwrite");
    tx.objectStore(LIB_STORE).delete(id);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

// ── Helpers ──

async function hashBytes(bytes) {
  // Fast FNV-1a 64-bit hex fingerprint matching desktop Studio.
  let h = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (let i = 0; i < bytes.length; i++) {
    h ^= BigInt(bytes[i]);
    h = (h * prime) & mask;
  }
  return h.toString(16).padStart(16, "0");
}

function bytesToBase64(bytes) {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function base64ToBytes(b64) {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
  return out;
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

function extractJsonObject(raw) {
  if (!raw) return null;
  const trimmed = raw.trim();
  try {
    const v = JSON.parse(trimmed);
    if (v && typeof v === "object" && !Array.isArray(v)) return v;
  } catch { /* fall through */ }
  const start = trimmed.indexOf("{");
  const end = trimmed.lastIndexOf("}");
  if (start < 0 || end <= start) return null;
  try {
    const v = JSON.parse(trimmed.slice(start, end + 1));
    return v && typeof v === "object" && !Array.isArray(v) ? v : null;
  } catch {
    return null;
  }
}

function normalizeAdvice(raw) {
  if (!raw || typeof raw !== "object") return null;
  const validMode = m => ["layered", "streamline", "contour", "directional", "preview", "regions"].includes(m) ? m : "layered";
  const validCleanup = c => {
    const k = String(c || "").toLowerCase().trim();
    if (k === "preserve_fine" || k === "preserve_fine_lines" || k === "fine") return "preserve_fine";
    if (k === "simplify_speckles" || k === "simplify" || k === "strong") return "simplify_speckles";
    return "balanced";
  };
  const parsePreset = p => {
    if (!p || typeof p !== "object") return null;
    const n = Number(p.colors);
    return {
      colors: Number.isFinite(n) ? Math.min(8, Math.max(2, Math.round(n))) : 0,
      cleanup: validCleanup(p.cleanup),
      note_zh: String(p.note_zh || "").trim(),
    };
  };
  const modes = raw.modes || {};
  return {
    image_type: String(raw.image_type || "realistic_textured").toLowerCase().trim(),
    style_reason_zh: String(raw.style_reason_zh || "").trim(),
    recommended_mode: validMode(String(raw.recommended_mode || "layered").toLowerCase().trim()),
    mode_reason_zh: String(raw.mode_reason_zh || "").trim(),
    purify_guidance: String(raw.purify_guidance || "").trim(),
    modes: {
      layered: parsePreset(modes.layered),
      streamline: parsePreset(modes.streamline),
      contour: parsePreset(modes.contour),
    },
  };
}

export function presetForMode(advice, mode) {
  if (!advice?.modes) return null;
  if (mode === "layered") return advice.modes.layered;
  if (mode === "streamline") return advice.modes.streamline;
  if (mode === "contour" || mode === "directional") return advice.modes.contour;
  return null;
}

export function applyAdviceToOptions(advice, opts, mode) {
  const preset = presetForMode(advice, mode);
  if (!preset) return;
  if (preset.colors >= 2 && preset.colors <= 8) opts.colors = preset.colors;
  if (preset.cleanup) opts.cleanup = preset.cleanup;
}

async function diagnoseImageViaProxy(mime, b64Raw, cfg) {
  try {
    const resp = await fetch(`${cfg.baseUrl}/v1/chat/completions`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${cfg.apiKey}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        model: cfg.chatModel,
        messages: [{
          role: "user",
          content: [
            {type: "text", text: DIAGNOSE_PROMPT},
            {type: "image_url", image_url: {url: `data:${mime};base64,${b64Raw}`}},
          ],
        }],
        max_tokens: 700,
        temperature: 0.2,
      }),
    });
    if (!resp.ok) return null;
    const data = await resp.json();
    const content = data?.choices?.[0]?.message?.content;
    return normalizeAdvice(extractJsonObject(content));
  } catch {
    return null;
  }
}

async function cleanImageViaProxy({rawBytes, mime, width, height, style, quality, userNote, prevPngBytes, existingAdvice}) {
  const cfg = loadAiConfig();
  const b64Raw = bytesToBase64(rawBytes);

  // Keep the image-edit prompt short, image-anchored, and decoupled from verbose text diagnosis.
  const styleRules = STYLE_PROMPTS[style] || STYLE_PROMPTS.auto;
  const note = (userNote || "").trim();
  let prompt;
  if (prevPngBytes) {
    prompt = note
      ? `Image 1 is the original reference (preserve exact silhouette, outer border, and natural colors 1:1). Image 2 is a previous draft. Redraw from Image 1 to fix Image 2 according to: ${note}. ${styleRules}`
      : `Image 1 is the original reference (preserve exact silhouette, outer border, and natural colors 1:1). Image 2 is a previous draft with remaining flaws. Redraw cleanly from Image 1 while fixing imperfections seen in Image 2. ${styleRules}`;
  } else {
    prompt = note ? `${styleRules} Additional user instructions: ${note}` : styleRules;
  }

  const images = [{image_url: `data:${mime};base64,${b64Raw}`}];
  if (prevPngBytes) {
    images.push({image_url: `data:image/png;base64,${bytesToBase64(prevPngBytes)}`});
  }
  const size = height > width * 1.15 ? "1024x1536" : width > height * 1.15 ? "1536x1024" : "1024x1024";

  // Run vision diagnosis (for UI mode/parameter recommendations) in parallel with image editing.
  const advicePromise = (prevPngBytes && existingAdvice)
    ? Promise.resolve(existingAdvice)
    : diagnoseImageViaProxy(mime, b64Raw, cfg);

  const editPromise = (async () => {
    let resp;
    try {
      resp = await fetch(`${cfg.baseUrl}/v1/images/edits`, {
        method: "POST",
        headers: {
          Authorization: `Bearer ${cfg.apiKey}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({
          model: cfg.imageModel,
          prompt,
          images,
          quality,
          size,
          background: "transparent",
          output_format: "png",
        }),
      });
    } catch (err) {
      throw new Error(`无法连接本地 AI 代理（${cfg.baseUrl}）：${err.message || err}`);
    }
    const data = await resp.json().catch(() => ({}));
    if (!resp.ok || data?.error?.message) {
      throw new Error(`AI 提纯失败：${data?.error?.message || `HTTP ${resp.status}`}`);
    }
    const b64Out = data?.data?.[0]?.b64_json;
    if (!b64Out) throw new Error("AI 接口未返回图像数据 (data[0].b64_json)。");
    return base64ToBytes(b64Out);
  })();

  const [pngBytes, advice] = await Promise.all([editPromise, advicePromise]);
  return {pngBytes, advice};
}

// ── Trace Modal Controller ──

export class TraceModal {
  constructor({requestTrace, getHoop, onCommit, onOpenLibrary, isBackendMode, waitForBackend}) {
    this.requestTrace = requestTrace;
    this.getHoop = getHoop;
    this.onCommit = onCommit;
    this.onOpenLibrary = onOpenLibrary;
    this.isBackendMode = isBackendMode;
    this.waitForBackend = waitForBackend;

    this.dialog = document.getElementById("trace-dialog");
    this.libDialog = document.getElementById("library-dialog");
    this.aiCfgDialog = document.getElementById("ai-config-dialog");
    this.state = null;
    this.traceSeq = 0;
    this.objectUrls = new Set();

    this.bindEvents();
    this.renderModeCardsStatic();
  }

  trackUrl(blob) {
    const url = URL.createObjectURL(blob);
    this.objectUrls.add(url);
    return url;
  }

  revokeAllUrls() {
    for (const url of this.objectUrls) URL.revokeObjectURL(url);
    this.objectUrls.clear();
  }

  renderModeCardsStatic() {
    const container = document.getElementById("trace-mode-cards");
    container.replaceChildren();
    for (const m of TRACE_MODES) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "mode-card";
      btn.dataset.traceMode = m.id;
      btn.innerHTML = `<div class="mode-card-title"><span>${m.title}</span><span class="ai-badge" hidden>AI 推荐</span></div><div class="mode-card-desc">${m.desc}</div>`;
      btn.addEventListener("click", () => {
        if (!this.state) return;
        this.state.opts.mode = m.id;
        if (!this.state.userCustomizedParams && this.state.aiAdvice) {
          applyAdviceToOptions(this.state.aiAdvice, this.state.opts, m.id);
        }
        this.syncControls();
        this.scheduleTrace();
      });
      container.append(btn);
    }

    const cleanupSel = document.getElementById("trace-cleanup");
    cleanupSel.replaceChildren();
    for (const c of CLEANUP_LEVELS) {
      const opt = new Option(c.label, c.id);
      opt.title = c.desc;
      cleanupSel.add(opt);
    }
  }

  bindEvents() {
    const byId = id => document.getElementById(id);

    byId("trace-close").addEventListener("click", () => this.close());
    byId("trace-cancel").addEventListener("click", () => this.close());
    byId("trace-confirm").addEventListener("click", () => this.commit());
    this.dialog.addEventListener("cancel", () => this.cleanupState());

    // View tabs (single view)
    for (const btn of this.dialog.querySelectorAll("[data-trace-tab]")) {
      btn.addEventListener("click", () => {
        if (!this.state) return;
        this.state.previewTab = btn.dataset.traceTab;
        this.renderPreview();
      });
    }
    // Comparison pair tabs (side-by-side)
    for (const btn of this.dialog.querySelectorAll("[data-compare-pair]")) {
      btn.addEventListener("click", () => {
        if (!this.state) return;
        this.state.comparePair = btn.dataset.comparePair;
        this.renderPreview();
      });
    }
    byId("trace-compare-left-ver").addEventListener("change", e => {
      if (!this.state) return;
      this.state.aiCompareIdx = Number(e.target.value) || 0;
      this.renderPreview();
    });
    byId("trace-side-by-side").addEventListener("change", e => {
      if (!this.state) return;
      this.state.compareSideBySide = e.target.checked;
      this.renderPreview();
    });

    // Options
    byId("trace-colors").addEventListener("change", e => {
      if (!this.state) return;
      this.state.opts.colors = Number(e.target.value) || 0;
      this.state.userCustomizedParams = true;
      this.syncControls();
      this.scheduleTrace();
    });
    byId("trace-cleanup").addEventListener("change", e => {
      if (!this.state) return;
      this.state.opts.cleanup = e.target.value;
      this.state.userCustomizedParams = true;
      this.syncControls();
      this.scheduleTrace();
    });
    byId("trace-width").addEventListener("change", e => {
      if (!this.state) return;
      const v = Math.min(400, Math.max(5, Number(e.target.value) || 80));
      this.state.opts.widthMm = Math.round(v * 2) / 2;
      this.syncControls();
      this.scheduleTrace();
    });
    byId("trace-fit-hoop").addEventListener("click", () => {
      if (!this.state) return;
      const [hw, hh] = this.getHoop();
      const fit = Math.max(5, Math.min(hw * 0.8, (hh * 0.8) / this.state.aspect));
      this.state.opts.widthMm = Math.round(fit * 2) / 2;
      this.syncControls();
      this.scheduleTrace();
    });
    byId("trace-detail").addEventListener("input", e => {
      if (!this.state) return;
      this.state.opts.detail = Number(e.target.value) || 60;
      this.scheduleTrace();
    });
    byId("trace-speckle").addEventListener("change", e => {
      if (!this.state) return;
      this.state.opts.speckleMm = Math.min(10, Math.max(0, Number(e.target.value) || 0));
      this.scheduleTrace();
    });
    byId("trace-remove-bg").addEventListener("change", e => {
      if (!this.state) return;
      this.state.opts.removeBackground = e.target.checked;
      this.scheduleTrace();
    });
    byId("trace-lines").addEventListener("change", e => {
      if (!this.state) return;
      this.state.opts.lines = e.target.checked;
      this.scheduleTrace();
    });
    byId("trace-use-raw-texture").addEventListener("change", e => {
      if (!this.state) return;
      this.state.useRawTexture = e.target.checked;
      this.scheduleTrace();
    });
    byId("trace-restore-ai-params").addEventListener("click", () => {
      if (!this.state?.aiAdvice) return;
      applyAdviceToOptions(this.state.aiAdvice, this.state.opts, this.state.opts.mode);
      this.state.userCustomizedParams = false;
      this.syncControls();
      this.scheduleTrace();
    });

    // AI Cleaning Controls
    byId("trace-ai-run").addEventListener("click", () => {
      if (!this.state || this.state.aiBusy) return;
      this.runAiClean(this.state.aiCleaned);
    });
    byId("trace-ai-prompt").addEventListener("keydown", e => {
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        if (this.state && !this.state.aiBusy) this.runAiClean(this.state.aiCleaned);
      }
    });
    byId("trace-ai-regen").addEventListener("click", () => {
      if (!this.state || this.state.aiBusy) return;
      this.runAiClean(false);
    });
    byId("trace-ai-save-lib").addEventListener("click", async () => {
      if (!this.state || !this.state.activeBytes) return;
      try {
        const distinctRaw = this.state.aiCleaned
          && this.state.rawBytes
          && this.state.rawBytes !== this.state.activeBytes
          ? this.state.rawBytes
          : null;
        await this.saveCleanedToLibrary({
          stem: this.state.name,
          rawHash: this.state.rawHash,
          pngBytes: this.state.activeBytes,
          rawBytes: distinctRaw,
          rawMime: this.state.mime,
          advice: this.state.aiAdvice,
        });
        this.state.aiConfirmed = true;
        this.state.aiReused = false;
        this.state.aiError = "";
        this.renderAiPanel();
      } catch (err) {
        this.state.aiError = `保存到提纯库失败：${err.message || err}`;
        this.renderAiPanel();
      }
    });
    byId("trace-ai-edit-again").addEventListener("click", () => {
      if (!this.state) return;
      this.state.aiConfirmed = false;
      this.renderAiPanel();
    });
    byId("trace-ai-version-select").addEventListener("change", e => {
      if (!this.state) return;
      const idx = Number(e.target.value);
      const ver = this.state.aiVersions[idx];
      if (!ver) return;
      this.state.aiCompareIdx = this.state.aiActiveIdx;
      this.state.aiActiveIdx = idx;
      this.state.activeBytes = ver.pngBytes;
      this.state.cleanedUrl = ver.url;
      this.state.aiAdvice = ver.advice || this.state.aiAdvice;
      this.syncControls();
      this.renderPreview();
      this.renderAiPanel();
      this.scheduleTrace();
    });
    const restoreRaw = () => {
      if (!this.state) return;
      this.state.activeBytes = this.state.rawBytes;
      this.state.aiCleaned = false;
      this.state.aiConfirmed = false;
      this.state.aiReused = false;
      this.state.aiVersions = [];
      this.state.aiActiveIdx = 0;
      this.state.aiCompareIdx = 0;
      this.state.cleanedUrl = "";
      this.state.aiError = "";
      this.state.previewTab = "vector";
      this.syncControls();
      this.renderAiPanel();
      this.renderPreview();
      this.scheduleTrace();
    };
    byId("trace-ai-restore-raw").addEventListener("click", restoreRaw);
    byId("trace-ai-restore-raw-confirmed").addEventListener("click", restoreRaw);

    byId("trace-open-library").addEventListener("click", () => {
      this.close();
      this.onOpenLibrary?.();
    });
    byId("trace-ai-settings").addEventListener("click", () => {
      const cfg = loadAiConfig();
      byId("ai-cfg-url").value = cfg.baseUrl;
      byId("ai-cfg-key").value = cfg.apiKey;
      byId("ai-cfg-chat-model").value = cfg.chatModel;
      byId("ai-cfg-image-model").value = cfg.imageModel;
      this.aiCfgDialog.showModal();
    });
    byId("ai-cfg-cancel").addEventListener("click", () => this.aiCfgDialog.close());
    byId("ai-cfg-form").addEventListener("submit", e => {
      e.preventDefault();
      saveAiConfig({
        baseUrl: byId("ai-cfg-url").value.trim().replace(/\/+$/, "") || "http://127.0.0.1:8317",
        apiKey: byId("ai-cfg-key").value.trim() || "local-dev-key",
        chatModel: byId("ai-cfg-chat-model").value.trim() || "gpt-6.1-sol",
        imageModel: byId("ai-cfg-image-model").value.trim() || "gpt-image-2",
      });
      this.aiCfgDialog.close();
    });

    // Cleaned Library dialog close
    byId("library-close").addEventListener("click", () => this.libDialog.close());
  }

  async listLibraryEntries() {
    await this.waitForBackend?.();
    if (this.isBackendMode?.()) {
      const resp = await fetch("/api/library", {cache: "no-store"});
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || data.error) {
        throw new Error(data.error || `读取提纯库失败（HTTP ${resp.status}）`);
      }
      const list = Array.isArray(data?.entries) ? data.entries : [];
      return list.map(e => ({
        ...e,
        id: e.filename || e.id,
        name: e.stem || (e.filename ? e.filename.replace(/\.png$/i, "") : "cleaned"),
        previewUrl: e.url,
        fromServer: true,
      }));
    }
    return listCleanedLibrary();
  }

  async findLibraryByRawHash(hash) {
    if (!hash) return null;
    await this.waitForBackend?.();
    if (this.isBackendMode?.()) {
      const entries = await this.listLibraryEntries();
      return entries.find(e => e.rawHash && e.rawHash === hash) || null;
    }
    return lookupCleanedByHash(hash);
  }

  async saveCleanedToLibrary({stem, rawHash, pngBytes, rawBytes, rawMime, advice}) {
    await this.waitForBackend?.();
    if (this.isBackendMode?.()) {
      const pngUint8 = pngBytes instanceof Uint8Array ? pngBytes : new Uint8Array(pngBytes);
      const rawUint8 = rawBytes?.length
        ? (rawBytes instanceof Uint8Array ? rawBytes : new Uint8Array(rawBytes))
        : null;
      const resp = await fetch("/api/library", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify({
          stem: stem || "cleaned",
          rawHash: rawHash || "",
          cleanedBase64: bytesToBase64(pngUint8),
          rawBase64: rawUint8 ? bytesToBase64(rawUint8) : null,
          rawMime: rawUint8 ? (rawMime || "image/png") : null,
          advice: advice || null,
        }),
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || data.error) {
        throw new Error(data.error || `保存提纯底稿失败（HTTP ${resp.status}）`);
      }
      return data;
    }
    return saveCleanedToLibrary({stem, rawHash, pngBytes, rawBytes, rawMime, advice});
  }

  async deleteLibraryEntry(id) {
    await this.waitForBackend?.();
    if (this.isBackendMode?.()) {
      const resp = await fetch(`/api/library?name=${encodeURIComponent(id)}`, {
        method: "DELETE",
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || data.error) {
        throw new Error(data.error || `删除提纯底稿失败（HTTP ${resp.status}）`);
      }
      return data;
    }
    return deleteCleanedFromLibrary(id);
  }

  async openFromFile(file, {target = "open"} = {}) {
    const buf = await file.arrayBuffer();
    const rawBytes = new Uint8Array(buf);
    const mime = file.type || detectMime(file.name);
    const name = file.name.replace(/\.[^.]+$/, "") || "image";
    await this.openImage({rawBytes, mime, name, filename: file.name, target, fromLibrary: false});
  }

  async openFromLibraryEntry(entry) {
    let rawBytes = entry.pngBytes;
    let mime = "image/png";
    let initialCleanedBytes = null;
    if (entry.fromServer) {
      const cleanedResp = await fetch(entry.url, {cache: "no-store"});
      if (!cleanedResp.ok) {
        throw new Error(`无法加载提纯底稿（HTTP ${cleanedResp.status}）`);
      }
      const cleanedBytes = new Uint8Array(await cleanedResp.arrayBuffer());
      rawBytes = cleanedBytes;
      if (entry.hasRaw && entry.rawUrl) {
        try {
          const rawResp = await fetch(entry.rawUrl, {cache: "no-store"});
          if (rawResp.ok) {
            const fetchedRaw = new Uint8Array(await rawResp.arrayBuffer());
            if (fetchedRaw.length > 0) {
              rawBytes = fetchedRaw;
              mime = rawResp.headers.get("content-type") || detectMime(entry.rawFile || entry.rawUrl) || "image/png";
              initialCleanedBytes = cleanedBytes;
            }
          }
        } catch {
          // Fall back to cleanedBytes directly if raw texture fetch fails.
        }
      }
    } else if (entry.rawBase64) {
      try {
        const decoded = base64ToBytes(entry.rawBase64);
        if (decoded.length > 0) {
          rawBytes = decoded;
          mime = entry.rawMime || "image/png";
          initialCleanedBytes = entry.pngBytes;
        }
      } catch {
        // Legacy or malformed rawBase64 falls back to pngBytes directly.
      }
    }
    await this.openImage({
      rawBytes,
      mime,
      name: entry.name || entry.stem || "cleaned",
      filename: entry.filename,
      target: "open",
      fromLibrary: true,
      initialCleanedBytes,
      initialUseRawTexture: true,
      initialAdvice: entry.advice || null,
    });
  }

  async openForRetrace(traceSource) {
    await this.openImage({
      rawBytes: traceSource.rawBytes,
      mime: traceSource.mime,
      name: traceSource.name,
      filename: traceSource.filename,
      target: "replace",
      fromLibrary: traceSource.fromLibrary,
      initialCleanedBytes: traceSource.aiCleaned ? traceSource.activeBytes : null,
      initialUseRawTexture: traceSource.useRawTexture ?? true,
      initialAdvice: traceSource.aiAdvice || null,
      initialOpts: structuredClone(traceSource.opts),
    });
  }

  async openImage({
    rawBytes,
    mime,
    name,
    filename,
    target = "open",
    fromLibrary = false,
    initialCleanedBytes = null,
    initialUseRawTexture = true,
    initialAdvice = null,
    initialOpts = null,
  }) {
    this.cleanupState();
    await this.waitForBackend?.();
    const dims = await getImageDimensions(rawBytes, mime);
    const aspect = dims.height / Math.max(1, dims.width);
    const [hw, hh] = this.getHoop();
    const fitWidth = Math.round(Math.max(5, Math.min(hw * 0.8, (hh * 0.8) / aspect)) * 2) / 2;
    const rawHash = await hashBytes(rawBytes);

    let activeBytes = rawBytes;
    let aiCleaned = false;
    let aiConfirmed = fromLibrary;
    let aiReused = false;
    let aiAdvice = initialAdvice;
    const aiVersions = [];

    if (initialCleanedBytes) {
      activeBytes = initialCleanedBytes;
      aiCleaned = true;
      aiVersions.push({
        label: "v1 · 当前提纯稿",
        pngBytes: initialCleanedBytes,
        advice: aiAdvice,
        url: this.trackUrl(new Blob([initialCleanedBytes], {type: "image/png"})),
      });
    } else if (!fromLibrary) {
      const cached = await this.findLibraryByRawHash(rawHash).catch(() => null);
      let cachedPngBytes = cached?.pngBytes;
      if (cached?.fromServer && cached.url) {
        const resp = await fetch(cached.url, {cache: "no-store"}).catch(() => null);
        if (resp?.ok) {
          cachedPngBytes = new Uint8Array(await resp.arrayBuffer());
        }
      }
      if (cachedPngBytes?.length) {
        activeBytes = cachedPngBytes;
        aiCleaned = true;
        aiConfirmed = true;
        aiReused = true;
        aiAdvice = cached.advice || aiAdvice;
        aiVersions.push({
          label: "v1 · 提纯库缓存",
          pngBytes: cachedPngBytes,
          advice: aiAdvice,
          url: this.trackUrl(new Blob([cachedPngBytes], {type: "image/png"})),
        });
      }
    }

    const opts = initialOpts || {
      mode: aiAdvice?.recommended_mode || "layered",
      colors: 0,
      widthMm: fitWidth,
      detail: 60,
      speckleMm: 0.5,
      cleanup: "balanced",
      removeBackground: true,
      lines: false,
      lineWidthMm: 1.5,
    };
    if (!initialOpts && aiAdvice) {
      applyAdviceToOptions(aiAdvice, opts, opts.mode);
    }

    const rawUrl = this.trackUrl(new Blob([rawBytes], {type: mime}));
    const cleanedUrl = aiVersions[0]?.url || "";

    this.state = {
      name,
      filename,
      mime,
      target,
      fromLibrary,
      rawBytes,
      rawHash,
      rawUrl,
      width: dims.width,
      height: dims.height,
      aspect,
      activeBytes,
      cleanedUrl,
      vectorUrl: "",
      aiCleaned,
      aiConfirmed,
      aiReused,
      aiVersions,
      aiActiveIdx: 0,
      aiCompareIdx: 0,
      aiAdvice,
      aiBusy: false,
      aiError: "",
      useRawTexture: initialUseRawTexture,
      userCustomizedParams: false,
      opts,
      previewTab: "vector",
      comparePair: "cleaned_vs_vector",
      compareSideBySide: aiCleaned || fromLibrary,
      traceBusy: false,
      result: null,
      traceError: "",
    };

    document.getElementById("trace-confirm").textContent =
      target === "replace" ? "应用到当前画布" : "打开图案";
    document.getElementById("trace-ai-prompt").value = "";
    this.syncControls();
    this.renderAiPanel();
    this.renderPreview();
    if (!this.dialog.open) this.dialog.showModal();
    this.scheduleTrace();
  }

  async runAiClean(usePrev) {
    const s = this.state;
    if (!s || s.aiBusy) return;
    const style = document.getElementById("trace-ai-style").value;
    const quality = document.getElementById("trace-ai-quality").value;
    const userNote = document.getElementById("trace-ai-prompt").value.trim();
    const tag = !s.aiCleaned
      ? "首次提纯"
      : !usePrev
        ? "原图重生成"
        : userNote
          ? `优化:${userNote.slice(0, 8)}`
          : "再次优化";

    s.aiBusy = true;
    s.aiError = "";
    this.renderAiPanel();
    this.renderPreview();
    this.syncConfirmButton();

    try {
      const {pngBytes, advice} = await cleanImageViaProxy({
        rawBytes: s.rawBytes,
        mime: s.mime,
        width: s.width,
        height: s.height,
        style,
        quality,
        userNote,
        prevPngBytes: usePrev ? s.activeBytes : null,
        existingAdvice: usePrev ? s.aiAdvice : null,
      });
      if (this.state !== s) return;
      const firstClean = !s.aiCleaned;
      const prevActive = s.aiActiveIdx;
      const verNum = s.aiVersions.length + 1;
      const url = this.trackUrl(new Blob([pngBytes], {type: "image/png"}));
      s.aiVersions.push({
        label: `v${verNum} · ${tag}`,
        pngBytes,
        advice,
        url,
      });
      s.aiActiveIdx = s.aiVersions.length - 1;
      if (s.aiVersions.length >= 2) {
        s.aiCompareIdx = Math.min(prevActive, s.aiVersions.length - 2);
      }
      s.aiCleaned = true;
      s.aiConfirmed = false;
      s.aiReused = false;
      s.activeBytes = pngBytes;
      s.cleanedUrl = url;
      if (advice) {
        s.aiAdvice = advice;
        if (firstClean && !s.userCustomizedParams) {
          s.opts.mode = advice.recommended_mode;
          applyAdviceToOptions(advice, s.opts, advice.recommended_mode);
        }
      }
      s.compareSideBySide = true;
      s.comparePair = s.aiVersions.length >= 2 ? "version_vs_version" : "orig_vs_cleaned";
      s.previewTab = "cleaned";
      this.syncControls();
      this.renderAiPanel();
      this.renderPreview();
      this.scheduleTrace();
    } catch (err) {
      if (this.state !== s) return;
      s.aiError = err.message || String(err);
      this.renderAiPanel();
      this.renderPreview();
    } finally {
      if (this.state === s) {
        s.aiBusy = false;
        this.renderAiPanel();
        this.renderPreview();
        this.syncConfirmButton();
      }
    }
  }

  activeTextureBytes() {
    const s = this.state;
    if (!s || !s.useRawTexture || !s.aiCleaned || !s.rawBytes || !s.activeBytes) return null;
    if (s.rawBytes === s.activeBytes) return null;
    return s.rawBytes;
  }

  scheduleTrace() {
    const s = this.state;
    if (!s) return;
    const seq = ++this.traceSeq;
    s.traceBusy = true;
    s.traceError = "";
    this.renderPreview();
    this.renderStats();
    this.syncConfirmButton();

    const bytesCopy = new Uint8Array(s.activeBytes);
    const tex = this.activeTextureBytes();
    const textureCopy = tex ? new Uint8Array(tex) : null;
    const optsCopy = structuredClone(s.opts);
    this.requestTrace(bytesCopy, optsCopy, textureCopy)
      .then(traced => {
        if (this.state !== s || seq !== this.traceSeq) return;
        s.traceBusy = false;
        s.result = traced;
        s.vectorUrl = this.trackUrl(new Blob([traced.svg], {type: "image/svg+xml"}));
        this.renderPreview();
        this.renderStats();
        this.syncConfirmButton();
      })
      .catch(err => {
        if (this.state !== s || seq !== this.traceSeq) return;
        s.traceBusy = false;
        s.result = null;
        s.traceError = err.message || String(err);
        this.renderPreview();
        this.renderStats();
        this.syncConfirmButton();
      });
  }

  syncControls() {
    const s = this.state;
    if (!s) return;
    const byId = id => document.getElementById(id);
    const o = s.opts;

    // AI diagnosis card
    const card = byId("trace-ai-diagnosis");
    if (s.aiAdvice) {
      card.hidden = false;
      const typeLbl = IMAGE_TYPE_LABELS[s.aiAdvice.image_type] || "综合风格";
      byId("trace-ai-diag-title").textContent = `AI 工艺诊断 · ${typeLbl}`;
      byId("trace-ai-diag-style").textContent = s.aiAdvice.style_reason_zh || "";
      byId("trace-ai-diag-mode").textContent = s.aiAdvice.mode_reason_zh
        ? `推荐「${traceModeLabel(s.aiAdvice.recommended_mode)}」：${s.aiAdvice.mode_reason_zh}`
        : `推荐模式：${traceModeLabel(s.aiAdvice.recommended_mode)}`;
    } else {
      card.hidden = true;
    }

    // Mode cards
    for (const btn of this.dialog.querySelectorAll("[data-trace-mode]")) {
      const m = btn.dataset.traceMode;
      const selected = o.mode === m;
      const isRec = s.aiAdvice?.recommended_mode === m;
      btn.setAttribute("aria-pressed", String(selected));
      btn.classList.toggle("ai-recommended", Boolean(isRec));
      btn.querySelector(".ai-badge").hidden = !isRec;
    }

    byId("trace-colors").value = String(o.colors);
    byId("trace-cleanup").value = o.cleanup;
    byId("trace-width").value = o.widthMm.toFixed(1);
    byId("trace-height-label").textContent = `× ${(o.widthMm * s.aspect).toFixed(1)} mm`;
    byId("trace-detail").value = String(o.detail);
    byId("trace-speckle").value = String(o.speckleMm);
    byId("trace-remove-bg").checked = o.removeBackground;
    byId("trace-lines").checked = o.lines;
    byId("trace-preview-only-opts").hidden = o.mode !== "preview";

    const hasDistinctRaw = Boolean(s.aiCleaned && s.rawBytes && s.activeBytes && s.rawBytes !== s.activeBytes);
    byId("trace-texture-wrap").hidden = !hasDistinctRaw;
    byId("trace-use-raw-texture").checked = Boolean(s.useRawTexture);

    // AI per-mode note
    const preset = presetForMode(s.aiAdvice, o.mode);
    const noteWrap = byId("trace-ai-mode-note-wrap");
    if (preset) {
      noteWrap.hidden = false;
      byId("trace-ai-mode-note").textContent = preset.note_zh
        ? `AI 建议：${preset.colors} 色 · ${cleanupLabel(preset.cleanup)}（${preset.note_zh}）`
        : `AI 建议：${preset.colors} 色 · ${cleanupLabel(preset.cleanup)}`;
      byId("trace-restore-ai-params").hidden =
        o.colors === preset.colors && o.cleanup === preset.cleanup;
    } else {
      noteWrap.hidden = true;
    }
  }

  renderAiPanel() {
    const s = this.state;
    if (!s) return;
    const byId = id => document.getElementById(id);

    byId("trace-ai-selectors").hidden = s.aiConfirmed;
    byId("trace-ai-confirmed-box").hidden = !s.aiConfirmed;
    byId("trace-ai-edit-box").hidden = s.aiConfirmed;

    if (s.aiConfirmed) {
      byId("trace-ai-confirmed-badge").textContent = s.aiReused
        ? "已自动复用上次确认的提纯底稿（免重复消耗 AI 额度）"
        : s.fromLibrary
          ? (s.aiCleaned
            ? "已从提纯库加载底稿与原图纹理（免重跑 AI），请直接选择刺绣模式"
            : "已从提纯库加载底稿（免重跑 AI），请直接选择刺绣模式")
          : "已确认并保存到提纯库（PNG 底稿 + AI 建议），下次可直接复用";
      byId("trace-ai-restore-raw-confirmed").hidden = !s.aiCleaned;
    } else {
      const promptInput = byId("trace-ai-prompt");
      promptInput.disabled = s.aiBusy;
      promptInput.placeholder = s.aiCleaned
        ? "输入优化意见（将携带原图+当前提纯稿一起优化），例如：不要粗描边、保留更多细节…"
        : "可选：补充提纯要求（留空则按所选风格自动提纯，默认跟随原图风格）";
      const runBtn = byId("trace-ai-run");
      runBtn.disabled = s.aiBusy;
      runBtn.textContent = s.aiBusy ? "生成中…" : s.aiCleaned ? "按意见优化" : "开始提纯";

      const actionsRow = byId("trace-ai-version-actions");
      actionsRow.hidden = !s.aiCleaned || s.aiBusy;
      const verSelect = byId("trace-ai-version-select");
      verSelect.hidden = s.aiVersions.length < 2;
      if (s.aiVersions.length >= 2) {
        verSelect.replaceChildren();
        s.aiVersions.forEach((v, i) => verSelect.add(new Option(v.label, String(i))));
        verSelect.value = String(s.aiActiveIdx);
      }
    }

    const errEl = byId("trace-ai-error");
    errEl.hidden = !s.aiError;
    errEl.textContent = s.aiError;
  }

  renderPreview() {
    const s = this.state;
    if (!s) return;
    const byId = id => document.getElementById(id);

    const sideBySide = s.compareSideBySide;
    byId("trace-side-by-side").checked = sideBySide;

    const cmpBar = byId("trace-compare-tabs");
    const singleBar = byId("trace-single-tabs");
    const leftVerSel = byId("trace-compare-left-ver");
    const verPairBtn = this.dialog.querySelector('[data-compare-pair="version_vs_version"]');

    if (sideBySide && s.aiCleaned) {
      cmpBar.hidden = false;
      singleBar.hidden = true;
      verPairBtn.hidden = s.aiVersions.length < 2;
      if (s.aiVersions.length < 2 && s.comparePair === "version_vs_version") {
        s.comparePair = "orig_vs_cleaned";
      }
      for (const b of cmpBar.querySelectorAll("[data-compare-pair]")) {
        b.setAttribute("aria-pressed", String(b.dataset.comparePair === s.comparePair));
      }
      leftVerSel.hidden = !(s.comparePair === "version_vs_version" && s.aiVersions.length >= 2);
      if (!leftVerSel.hidden) {
        leftVerSel.replaceChildren();
        s.aiVersions.forEach((v, i) => leftVerSel.add(new Option(`左: ${v.label}`, String(i))));
        leftVerSel.value = String(s.aiCompareIdx);
      }
    } else {
      cmpBar.hidden = true;
      singleBar.hidden = false;
      leftVerSel.hidden = true;
      const cleanedTabBtn = singleBar.querySelector('[data-trace-tab="cleaned"]');
      const origTabBtn = singleBar.querySelector('[data-trace-tab="original"]');
      cleanedTabBtn.hidden = !s.aiCleaned;
      origTabBtn.textContent = !s.aiCleaned && s.aiConfirmed ? "提纯底稿" : "原图";
      if (!s.aiCleaned && s.previewTab === "cleaned") s.previewTab = "vector";
      for (const b of singleBar.querySelectorAll("[data-trace-tab]")) {
        b.setAttribute("aria-pressed", String(b.dataset.traceTab === s.previewTab));
      }
    }

    const stage = byId("trace-stage");
    stage.classList.toggle("split", sideBySide);
    const leftPane = byId("trace-pane-left");
    const rightPane = byId("trace-pane-right");

    const fillPane = (pane, url, badge, spinning) => {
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

    const curVerLbl = s.aiVersions[s.aiActiveIdx]?.label || "提纯稿";

    if (sideBySide) {
      rightPane.hidden = false;
      if (s.aiCleaned) {
        if (s.comparePair === "orig_vs_cleaned") {
          fillPane(leftPane, s.rawUrl, "原图", false);
          fillPane(rightPane, s.cleanedUrl, curVerLbl, s.aiBusy);
        } else if (s.comparePair === "version_vs_version") {
          const cmpVer = s.aiVersions[s.aiCompareIdx];
          fillPane(leftPane, cmpVer?.url || s.rawUrl, cmpVer?.label || "上一版", false);
          fillPane(rightPane, s.cleanedUrl, curVerLbl, s.aiBusy);
        } else {
          fillPane(leftPane, s.cleanedUrl, curVerLbl, s.aiBusy);
          fillPane(rightPane, s.vectorUrl, "矢量结果", s.traceBusy);
        }
      } else {
        const srcBadge = s.aiConfirmed ? "提纯底稿" : "原图";
        fillPane(leftPane, s.rawUrl, srcBadge, false);
        fillPane(rightPane, s.vectorUrl, "矢量结果", s.traceBusy);
      }
    } else {
      rightPane.hidden = true;
      if (s.previewTab === "cleaned") {
        fillPane(leftPane, s.cleanedUrl, curVerLbl, s.aiBusy);
      } else if (s.previewTab === "original") {
        fillPane(leftPane, s.rawUrl, !s.aiCleaned && s.aiConfirmed ? "提纯底稿" : "原图", false);
      } else {
        fillPane(leftPane, s.vectorUrl, "", s.traceBusy);
      }
    }
  }

  renderStats() {
    const s = this.state;
    if (!s) return;
    const statsEl = document.getElementById("trace-stats");
    const swatchesEl = document.getElementById("trace-swatches");
    if (s.traceError) {
      statsEl.textContent = s.traceError;
      statsEl.classList.add("error");
      swatchesEl.replaceChildren();
    } else if (s.result) {
      statsEl.classList.remove("error");
      const r = s.result;
      const linesPart = r.lines > 0 ? ` · ${r.lines} 条线稿` : "";
      const texturePart = r.textureGuided ? " · 原图纹理导向" : "";
      statsEl.textContent = `${r.colors.length} 种颜色 · ${r.shapes} shapes${linesPart} · ${r.method}${texturePart}`;
      swatchesEl.replaceChildren(...r.colors.map(([r8, g8, b8]) => {
        const sw = document.createElement("span");
        sw.className = "swatch";
        sw.style.backgroundColor = `rgb(${r8}, ${g8}, ${b8})`;
        return sw;
      }));
    } else {
      statsEl.classList.remove("error");
      statsEl.textContent = "正在识别…";
      swatchesEl.replaceChildren();
    }
  }

  syncConfirmButton() {
    const s = this.state;
    document.getElementById("trace-confirm").disabled =
      !s || s.traceBusy || s.aiBusy || !s.result;
  }

  commit() {
    const s = this.state;
    if (!s || !s.result || s.traceBusy || s.aiBusy) return;
    const payload = {
      traced: s.result,
      target: s.target,
      traceSource: {
        name: s.name,
        filename: s.filename,
        mime: s.mime,
        rawBytes: s.rawBytes,
        activeBytes: s.activeBytes,
        aiCleaned: s.aiCleaned,
        useRawTexture: s.useRawTexture,
        fromLibrary: s.fromLibrary,
        aiAdvice: s.aiAdvice,
        opts: structuredClone(s.opts),
      },
    };
    this.close();
    this.onCommit(payload);
  }

  close() {
    if (this.dialog.open) this.dialog.close();
    this.cleanupState();
  }

  cleanupState() {
    this.traceSeq++;
    this.state = null;
    this.revokeAllUrls();
  }

  async openLibraryModal() {
    await this.waitForBackend?.();
    const titleEl = this.libDialog.querySelector(".modal-head strong");
    if (titleEl) {
      titleEl.textContent = this.isBackendMode?.()
        ? "提纯库（本机 ~/Documents/ZigZag/提纯库）"
        : "提纯库（浏览器本地存储）";
    }
    const listEl = document.getElementById("library-list");
    listEl.innerHTML = "<p class='panel-note'>正在读取提纯库…</p>";
    this.libDialog.showModal();
    try {
      const items = await this.listLibraryEntries();
      if (!items.length) {
        listEl.innerHTML = "<p class='panel-note'>提纯库还是空的。打开一张图片并点击「开始提纯 → 确认并保存到提纯库」后，就会出现在这里（免重跑 AI 直接选模式）。</p>";
        return;
      }
      const frag = document.createDocumentFragment();
      for (const item of items) {
        const card = document.createElement("div");
        card.className = "lib-card";
        const img = document.createElement("img");
        if (item.previewUrl) {
          img.src = item.previewUrl;
        } else {
          const imgUrl = URL.createObjectURL(new Blob([item.pngBytes], {type: "image/png"}));
          img.src = imgUrl;
          img.onload = () => URL.revokeObjectURL(imgUrl);
        }
        img.alt = item.name;

        const meta = document.createElement("div");
        meta.className = "lib-meta";
        const recText = item.advice
          ? `AI 推荐：${traceModeLabel(item.advice.recommended_mode)}`
          : "PNG 提纯底稿";
        const titleNode = document.createElement("strong");
        titleNode.title = item.filename || item.name;
        titleNode.textContent = item.name;
        const subNode = document.createElement("small");
        subNode.textContent = recText;
        meta.append(titleNode, subNode);

        const actions = document.createElement("div");
        actions.className = "lib-actions";
        const useBtn = document.createElement("button");
        useBtn.type = "button";
        useBtn.className = "primary";
        useBtn.textContent = "选择模式导入";
        useBtn.addEventListener("click", async () => {
          this.libDialog.close();
          try {
            await this.openFromLibraryEntry(item);
          } catch (err) {
            if (!this.libDialog.open) this.libDialog.showModal();
            const errEl = document.createElement("p");
            errEl.className = "panel-note error";
            errEl.textContent = `加载提纯底稿失败：${err.message || err}`;
            listEl.replaceChildren(errEl);
          }
        });
        const delBtn = document.createElement("button");
        delBtn.type = "button";
        delBtn.textContent = "删除";
        delBtn.addEventListener("click", async () => {
          try {
            await this.deleteLibraryEntry(item.id);
            this.openLibraryModal();
          } catch (err) {
            const errEl = document.createElement("p");
            errEl.className = "panel-note error";
            errEl.textContent = `删除提纯底稿失败：${err.message || err}`;
            listEl.replaceChildren(errEl);
          }
        });
        actions.append(useBtn, delBtn);
        card.append(img, meta, actions);
        frag.append(card);
      }
      listEl.replaceChildren(frag);
    } catch (err) {
      const errEl = document.createElement("p");
      errEl.className = "panel-note error";
      errEl.textContent = `读取提纯库失败：${err.message || err}`;
      listEl.replaceChildren(errEl);
    }
  }
}
