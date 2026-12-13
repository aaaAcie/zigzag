import {colorHex, StitchCanvas} from "./canvas.js";
import {
  TRACE_MODES,
  TraceModal,
  applyAdviceToOptions,
  traceModeLabel,
} from "./trace_modal.js";

const byId = id => document.getElementById(id);
const file = byId("file");
const board = byId("board");
const layers = byId("layers");
const status = byId("status");
const progress = byId("progress");
const play = byId("play");
const tabs = byId("tabs");
const fileLimit = 5 * 1024 * 1024;
const imageLimit = 20 * 1024 * 1024;
const imageFileRe = /\.(png|jpe?g|webp|gif|bmp)$/i;
const numbers = new Set(["spacing", "length", "angle"]);
const kinds = {
  fill: "榻榻米", satin: "平包针", run: "单针", contour: "轮廓榻榻米",
  blanket: "锁边针", applique: "贴布绣", meander: "曲线填针", ripple: "波纹针",
  cross: "十字绣", tartan: "格纹针", motif: "图案填针", manual: "手动针迹", skip: "不绣",
};
const fabricNames = {
  standard: "标准织物 / 斜纹布", "thin-cap": "软帽 / 薄棉布",
  "structured-cap": "硬挺帽面", knit: "针织 / 绒布",
};
const formatCount = new Intl.NumberFormat("zh-CN");
const openDocs = [];
const canvas = new StitchCanvas(byId("canvas"), selectObject, moveObject);
let worker;
let traceWorker;
let traceQueue = Promise.resolve();
let busy = false;
let synced = false;
let active;
let scene;
let options;
let playing = false;
let lastFrame;
let position = 0;
let refShowCleaned = true;
let refObjectUrl = "";

for (const m of TRACE_MODES) {
  byId("toolbar-trace-mode").add(new Option(m.title, m.id));
}

for (const [id, label] of Object.entries(kinds)) {
  byId("kind").add(new Option(label, id));
  const item = document.createElement("button");
  item.dataset.kind = id;
  item.textContent = label;
  item.disabled = true;
  byId("kind-menu").append(item);
}

function setStatus(message, error = false) {
  status.textContent = message;
  status.classList.toggle("error", error);
}

function updateControls() {
  for (const action of ["open", "sample", "library", "retrace-modal", "ref-preview", "undo", "redo", "play"]) {
    const disabled = busy || (action === "undo" && !active?.undo.length)
      || (action === "redo" && !active?.redo.length) || (action === "play" && !scene?.stitches)
      || ((action === "retrace-modal" || action === "ref-preview") && !active?.traceSource);
    for (const button of document.querySelectorAll('[data-action="' + action + '"]')) {
      button.disabled = disabled;
    }
  }
  const hasTrace = Boolean(active?.traceSource);
  byId("trace-mode-bar").hidden = !hasTrace;
  if (hasTrace) {
    byId("toolbar-trace-mode").value = active.traceSource.opts.mode;
    byId("toolbar-trace-mode").disabled = busy;
  } else {
    hideRefOverlay();
  }
  for (const button of document.querySelectorAll("[data-download]")) {
    button.disabled = busy || !synced || (button.dataset.download !== "svg" && !scene?.stitches);
  }
  for (const button of document.querySelectorAll("[data-kind]")) {
    button.disabled = busy || !synced || !(active?.selected >= 0);
  }
  for (const button of tabs.querySelectorAll("button")) button.disabled = busy;
  byId("stitch-fields").disabled = busy || !synced;
  byId("document-fields").disabled = busy || !scene;
  progress.disabled = busy || !scene?.stitches;
}

function requestTrace(bytes, traceOpts) {
  const runOne = () => {
    traceWorker ??= new Worker(new URL("./worker.js", import.meta.url), {type: "module"});
    return new Promise((resolve, reject) => {
      const stop = error => {
        clearTimeout(timer);
        traceWorker?.terminate();
        traceWorker = undefined;
        reject(error);
      };
      const timer = setTimeout(() => stop(new Error("图像矢量化超时，请缩小图片或减少颜色后重试。")), 60_000);
      traceWorker.onerror = () => stop(new Error("无法启动矢量化引擎，请刷新网页后重试。"));
      traceWorker.onmessage = ({data}) => {
        clearTimeout(timer);
        if (data.error) reject(new Error(data.error));
        else resolve(data.result);
      };
      traceWorker.postMessage({action: "trace", bytes, options: traceOpts});
    });
  };
  const next = traceQueue.then(runOne, runOne);
  traceQueue = next.catch(() => {});
  return next;
}

function hideRefOverlay() {
  byId("ref-overlay").hidden = true;
  document.querySelector('[data-action="ref-preview"]')?.setAttribute("aria-pressed", "false");
  if (refObjectUrl) {
    URL.revokeObjectURL(refObjectUrl);
    refObjectUrl = "";
  }
}

function renderRefOverlay() {
  const src = active?.traceSource;
  if (!src) {
    hideRefOverlay();
    return;
  }
  const showCleaned = src.aiCleaned && refShowCleaned;
  const bytes = showCleaned ? src.activeBytes : src.rawBytes;
  const mime = showCleaned ? "image/png" : src.mime;
  if (refObjectUrl) URL.revokeObjectURL(refObjectUrl);
  refObjectUrl = URL.createObjectURL(new Blob([bytes], {type: mime}));
  byId("ref-overlay-img").src = refObjectUrl;
  byId("ref-overlay-title").textContent = showCleaned
    ? "参考图 · 提纯稿"
    : src.fromLibrary
      ? "参考图 · 提纯底稿"
      : "参考图 · 原图";
  const toggleBtn = byId("ref-toggle-src");
  toggleBtn.hidden = !src.aiCleaned;
  toggleBtn.textContent = showCleaned ? "切到原图" : "切到提纯稿";
  byId("ref-overlay").hidden = false;
  document.querySelector('[data-action="ref-preview"]')?.setAttribute("aria-pressed", "true");
}

const traceModal = new TraceModal({
  requestTrace,
  getHoop: () => scene?.hoop ?? [100, 100],
  onOpenLibrary: () => traceModal.openLibraryModal(),
  onCommit: ({traced, target, traceSource}) => {
    run(`正在生成「${traceModeLabel(traceSource.opts.mode)}」线迹…`, async () => {
      if (target === "replace" && active) {
        active.svg = traced.svg;
        active.traceSource = traceSource;
        active.selected = -1;
        await plan(active, {objects: {}}, false);
      } else {
        const doc = {
          svg: traced.svg,
          name: traceSource.name,
          filename: traceSource.name + ".svg",
          undo: [],
          redo: [],
          selected: -1,
          traceSource,
        };
        await plan(doc, {objects: {}}, true);
      }
      if (!byId("ref-overlay").hidden) renderRefOverlay();
      setStatus(`已应用「${traceModeLabel(traceSource.opts.mode)}」（${traced.colors.length} 色，${traced.shapes + traced.lines} 个对象）`);
    });
  },
});

function requestEngine(message) {
  worker ??= new Worker(new URL("./worker.js", import.meta.url), {type: "module"});
  return new Promise((resolve, reject) => {
    const stop = error => {
      clearTimeout(timer);
      worker.terminate();
      worker = undefined;
      synced = false;
      reject(error);
    };
    const timer = setTimeout(() => stop(new Error("处理超时，请简化图稿后重试。")), 30_000);
    worker.onerror = () => stop(new Error("无法启动刺绣引擎，请刷新网页后重试。"));
    worker.onmessage = ({data}) => {
      clearTimeout(timer);
      if (data.error) reject(new Error(data.error));
      else resolve(data.result);
    };
    worker.postMessage(message);
  });
}

async function run(message, action) {
  if (busy) return;
  busy = true;
  setPlaying(false);
  updateControls();
  setStatus(message);
  try {
    await action();
  } catch (error) {
    setStatus(error.message, true);
  } finally {
    busy = false;
    updateControls();
  }
}

function makeSwatch(rgb) {
  const box = document.createElement("span");
  box.className = "swatch";
  box.style.backgroundColor = colorHex(rgb);
  return box;
}

function showSelection() {
  const selected = active?.selected ?? -1;
  const shape = scene?.objects[selected];
  byId("selection-note").hidden = !!shape;
  byId("stitch-panel").hidden = !shape;
  for (const row of layers.querySelectorAll("button")) {
    row.setAttribute("aria-pressed", String(Number(row.dataset.index) === selected));
  }
  if (shape) {
    byId("kind").value = shape.kind ?? "";
    byId("color").value = colorHex(shape.color);
    byId("underlay").value = shape.underlay === null ? "" : shape.underlay ? "yes" : "no";
    for (const id of numbers) byId(id).value = shape[id] ?? "";
  }
  canvas.selected = selected;
  canvas.draw();
}

function selectObject(index) {
  if (!active || busy) return false;
  active.selected = index;
  showSelection();
  updateControls();
}

function renderLayers() {
  const rows = document.createDocumentFragment();
  for (let i = scene.objects.length - 1; i >= 0; i--) {
    const shape = scene.objects[i];
    const row = document.createElement("button");
    row.type = "button";
    row.className = "layer";
    row.dataset.index = i;
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = shape.label || "对象 " + (i + 1);
    const part = document.createElement("small");
    part.textContent = shape.hidden ? "隐藏" : shape.locked ? "锁定" : shape.part === "fill" ? "填充" : "描边";
    row.append(makeSwatch(shape.color), name, part);
    row.addEventListener("click", () => selectObject(i));
    rows.append(row);
  }
  layers.replaceChildren(rows);
}

function renderDocumentPanel() {
  const chosen = options.machines.find(machine => machine.id === scene.machine);
  const machine = byId("machine");
  machine.replaceChildren(new Option("未指定", ""));
  for (const profile of options.machines) machine.add(new Option(profile.name, profile.id));
  if (scene.machine && !chosen) machine.add(new Option(scene.machine, scene.machine));
  machine.value = scene.machine ?? "";

  const hoop = byId("hoop");
  hoop.replaceChildren();
  const commonHoops = [[100, 100], [70, 70], [130, 180], [160, 260], [200, 300]];
  const sizes = [...(chosen?.hoops ?? commonHoops)];
  const key = size => size.join("x");
  if (!sizes.some(size => key(size) === key(scene.hoop))) sizes.push(scene.hoop);
  for (const size of sizes) hoop.add(new Option(size.join(" × ") + " mm", key(size)));
  hoop.value = key(scene.hoop);

  const fabric = byId("fabric");
  fabric.replaceChildren(...options.fabrics.map(id => new Option(fabricNames[id] ?? id, id)));
  fabric.value = scene.fabric;
  byId("removeOverlaps").checked = scene.removeOverlaps;
}

function renderThreadsAndExport() {
  const entries = document.createDocumentFragment();
  for (const block of scene.blocks) {
    const row = document.createElement("li");
    const count = block.runs.reduce((sum, run) => sum + run.length / 2, 0);
    row.append(makeSwatch(block.color), formatCount.format(count) + " 针");
    entries.append(row);
  }
  if (!entries.childNodes.length) {
    const row = document.createElement("li");
    row.textContent = "尚无色段";
    entries.append(row);
  }
  byId("threads").replaceChildren(entries);

  const preferred = options.machines.find(machine => machine.id === scene.machine)?.format || "pes";
  const ordered = [...options.formats].sort(([left], [right]) => Number(right === preferred) - Number(left === preferred));
  const menu = byId("export-menu");
  menu.querySelectorAll("[data-machine-file]").forEach(button => button.remove());
  for (const [ext] of ordered) {
    const button = document.createElement("button");
    button.dataset.download = ext;
    button.dataset.machineFile = "";
    button.textContent = "导出 " + ext.toUpperCase() + "…";
    menu.insertBefore(button, menu.querySelector('[data-download="svg"]'));
  }
}

function renderTabs() {
  tabs.replaceChildren();
  for (const doc of openDocs) {
    const tab = document.createElement("button");
    tab.type = "button";
    tab.className = "tab";
    tab.textContent = doc.filename;
    tab.title = doc.filename;
    tab.setAttribute("aria-pressed", String(doc === active));
    tab.addEventListener("click", () => {
      if (active !== doc || !synced) run("正在切换图案…", () => plan(doc, doc.edits, true));
    });
    tabs.append(tab);
  }
}

async function plan(doc, edits, reset) {
  const result = await requestEngine({action: "plan", svg: doc.svg, name: doc.name, edits});
  if (!openDocs.includes(doc)) openDocs.push(doc);
  active = doc;
  active.edits = edits;
  scene = result.scene;
  options = result.options;
  synced = true;
  byId("placeholder").hidden = true;

  renderTabs();
  renderLayers();
  renderDocumentPanel();
  renderThreadsAndExport();
  canvas.setScene(scene, reset);
  showSelection();
  progress.max = Math.max(1, scene.stitches);
  setPosition(scene.stitches);
  const trims = scene.trims ?? 0;
  const estMin = Math.max(1, Math.round(scene.stitches / 400 + trims * 0.1 + Math.max(0, scene.blocks.length - 1) * 0.75));
  byId("metrics").textContent =
    `${formatCount.format(scene.stitches)} 针 · ${scene.blocks.length} 色段 · ${trims} 次剪线 · 约 ${estMin} 分钟`;
  byId("dimensions").textContent = scene.width.toFixed(1) + " × " + scene.height.toFixed(1) + " mm";

  const messages = [];
  if (scene.outsideHoop) messages.push("针迹超出绣框。");
  if (scene.hasText) messages.push("文字可能缺失，请先将文字转为轮廓。");
  if (scene.hasImages) messages.push("位图需转成矢量路径才会生成针迹。");
  if (!scene.stitches) messages.push("当前设置未生成针迹。");
  setStatus(messages.join(" "));
}

function applyEdit(mutate) {
  if (!active || busy) return;
  const previous = active.edits;
  const next = structuredClone(previous);
  mutate(next);
  return run("正在更新针迹…", async () => {
    try {
      await plan(active, next, false);
      active.undo.push(previous);
      active.redo.length = 0;
    } finally {
      renderDocumentPanel();
      showSelection();
    }
  });
}

function changeObject(key, value) {
  if (!(active?.selected >= 0)) return;
  return applyEdit(next => {
    const settings = next.objects[active.selected] ??= {};
    settings[key] = value;
  });
}

function moveObject(index, dx, dy) {
  const element = scene.objects[index].element;
  const key = scene.objects.findIndex(shape => shape.element === element);
  return applyEdit(next => {
    next.moves ??= {};
    const [x, y] = next.moves[key] ?? [0, 0];
    next.moves[key] = [x + dx, y + dy];
  });
}

function historyStep(from, to) {
  if (!active?.[from].length) return;
  const previous = active.edits;
  const next = active[from].at(-1);
  return run("正在更新针迹…", async () => {
    await plan(active, next, false);
    active[from].pop();
    active[to].push(previous);
  });
}

function importArtwork(filename, read) {
  return run("正在打开图案…", async () => {
    const svg = await read();
    const name = filename.replace(/\.svg$/i, "") || "design";
    await plan({svg, name, filename, undo: [], redo: [], selected: -1}, {objects: {}}, true);
  });
}

function importFile(selected) {
  if (!selected || busy) return;
  const isImage = imageFileRe.test(selected.name)
    || (selected.type && selected.type.startsWith("image/") && selected.type !== "image/svg+xml");
  if (isImage) {
    if (selected.size > imageLimit) {
      setStatus("图片文件不能超过 20 MiB。", true);
      return;
    }
    traceModal.openFromFile(selected, {target: "open"}).catch(err => {
      setStatus(err.message || String(err), true);
    });
    return;
  }
  if (!/\.svg$/i.test(selected.name) && selected.type !== "image/svg+xml") {
    setStatus("请选择 SVG 或图片文件（PNG / JPG / WebP）。", true);
    return;
  }
  if (selected.size > fileLimit) {
    setStatus("SVG 文件不能超过 5 MiB。", true);
    return;
  }
  return importArtwork(selected.name, async () => {
    const bytes = await selected.arrayBuffer();
    try {
      return new TextDecoder("utf-8", {fatal: true}).decode(bytes);
    } catch {
      throw new Error("请将 SVG 另存为 UTF-8 编码后重试。");
    }
  });
}

function download(format) {
  if (!synced || (format !== "svg" && !scene?.stitches)) return;
  return run("正在生成文件…", async () => {
    const bytes = await requestEngine({action: "download", format});
    const type = format === "svg" ? "image/svg+xml" : "application/octet-stream";
    const url = URL.createObjectURL(new Blob([bytes], {type}));
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = active.name + "." + format;
    document.body.append(anchor);
    anchor.click();
    anchor.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    setStatus("已生成 " + format.toUpperCase() + " 文件。");
  });
}

function setPosition(next) {
  position = next;
  progress.value = Math.floor(position);
  canvas.progress = Math.floor(position);
  canvas.draw();
  byId("position").textContent = formatCount.format(Math.floor(position)) + " / " + formatCount.format(scene.stitches);
}

function tick(now) {
  if (!playing) return;
  const elapsed = lastFrame === undefined ? 0 : Math.min(now - lastFrame, 100);
  lastFrame = now;
  setPosition(Math.min(scene.stitches, position + elapsed * Number(byId("speed").value) / 1000));
  if (position >= scene.stitches) setPlaying(false);
  else requestAnimationFrame(tick);
}

function setPlaying(next) {
  if (next === playing) return;
  playing = next;
  lastFrame = undefined;
  play.textContent = playing ? "⏸" : "▶";
  play.setAttribute("aria-label", playing ? "暂停" : "播放");
  if (playing) {
    if (position >= scene.stitches) setPosition(0);
    requestAnimationFrame(tick);
  }
}

function setTool(tool) {
  canvas.tool = tool;
  board.dataset.tool = tool;
  for (const button of document.querySelectorAll("[data-tool]")) {
    button.setAttribute("aria-pressed", String(button.dataset.tool === tool));
  }
}

const actions = {
  open: () => file.click(),
  library: () => traceModal.openLibraryModal(),
  "retrace-modal": () => {
    if (active?.traceSource) {
      traceModal.openForRetrace(active.traceSource).catch(err => setStatus(err.message || String(err), true));
    }
  },
  "ref-preview": () => {
    if (!active?.traceSource) return;
    if (byId("ref-overlay").hidden) renderRefOverlay();
    else hideRefOverlay();
  },
  sample: () => importArtwork("森林徽章.svg", async () => {
    const response = await fetch("./sample.svg");
    if (!response.ok) throw new Error("示例加载失败。");
    return response.text();
  }),
  undo: () => historyStep("undo", "redo"),
  redo: () => historyStep("redo", "undo"),
  play: () => { if (scene?.stitches) setPlaying(!playing); },
  fit: () => canvas.fit(),
  "zoom-in": () => canvas.scaleBy(1.25),
  "zoom-out": () => canvas.scaleBy(0.8),
  grid: () => {
    canvas.grid = !canvas.grid;
    document.querySelector('[data-action="grid"]').setAttribute("aria-pressed", String(canvas.grid));
    canvas.draw();
  },
};

const menus = [...document.querySelectorAll(".menubar details, .toolbar details")];
document.addEventListener("click", event => {
  const button = event.target.closest("button");
  for (const menu of menus) {
    if (button || !menu.contains(event.target)) menu.open = false;
  }
  if (!button || button.disabled) return;
  const {action, download: format, kind, tool, view} = button.dataset;
  if (action) actions[action]();
  if (format) download(format);
  if (kind) changeObject("kind", kind);
  if (tool) setTool(tool);
  if (view) {
    canvas.view = view;
    for (const mode of document.querySelectorAll("[data-view]")) {
      mode.setAttribute("aria-pressed", String(mode.dataset.view === view));
    }
    canvas.draw();
  }
});

file.addEventListener("change", () => {
  importFile(file.files[0]);
  file.value = "";
});
byId("toolbar-trace-mode").addEventListener("change", event => {
  const mode = event.target.value;
  if (!active?.traceSource || busy) return;
  const src = active.traceSource;
  const nextOpts = structuredClone(src.opts);
  nextOpts.mode = mode;
  if (src.aiAdvice) applyAdviceToOptions(src.aiAdvice, nextOpts, mode);
  run(`正在切换到「${traceModeLabel(mode)}」…`, async () => {
    const traced = await requestTrace(new Uint8Array(src.activeBytes), nextOpts);
    src.opts = nextOpts;
    active.svg = traced.svg;
    active.selected = -1;
    await plan(active, {objects: {}}, false);
    setStatus(`已切换为「${traceModeLabel(mode)}」（${traced.colors.length} 色，${traced.shapes + traced.lines} 个对象）`);
  });
});
byId("ref-close").addEventListener("click", hideRefOverlay);
byId("ref-toggle-src").addEventListener("click", () => {
  refShowCleaned = !refShowCleaned;
  renderRefOverlay();
});
board.addEventListener("dragover", event => {
  event.preventDefault();
  if (!busy) board.classList.add("dragging");
});
board.addEventListener("dragleave", event => {
  if (!board.contains(event.relatedTarget)) board.classList.remove("dragging");
});
board.addEventListener("drop", event => {
  event.preventDefault();
  board.classList.remove("dragging");
  importFile(event.dataTransfer.files[0]);
});
progress.addEventListener("input", () => {
  setPlaying(false);
  setPosition(Number(progress.value));
});

byId("stitch-panel").addEventListener("change", event => {
  const input = event.target;
  if (!input.reportValidity()) return;
  let value = input.value || null;
  if (numbers.has(input.id) && value !== null) value = input.valueAsNumber;
  if (input.id === "underlay" && value !== null) value = value === "yes";
  changeObject(input.id, value);
});
byId("document-panel").addEventListener("change", event => {
  const input = event.target;
  applyEdit(next => {
    next[input.id] = input.type === "checkbox" ? input.checked : input.value;
    if (input.id === "machine") delete next.hoop;
  });
});
for (const form of document.querySelectorAll("form")) {
  form.addEventListener("submit", event => {
    event.preventDefault();
    document.activeElement.blur();
  });
}
document.addEventListener("keydown", event => {
  if (busy || event.defaultPrevented) return;
  const key = event.key.toLowerCase();
  if (key === "escape") {
    for (const menu of menus) menu.open = false;
    selectObject(-1);
    return;
  }
  if (event.target.matches("input, select, textarea, [contenteditable]")) {
    if (numbers.has(event.target.id) && key === "enter" && event.target.reportValidity()) {
      event.target.blur();
    }
    return;
  }
  if (event.metaKey || event.ctrlKey) {
    if (key === "o") actions.open();
    else if (key === "s") download("svg");
    else if (key === "z") (event.shiftKey ? actions.redo : actions.undo)();
    else return;
  } else if (key === "v") setTool("select");
  else if (key === "h") setTool("pan");
  else if (key === " " && !event.target.closest("button, summary")) actions.play();
  else {
    const kind = {f: "fill", s: "satin", r: "run", c: "contour", x: "skip"}[key];
    if (!kind || !(active?.selected >= 0)) return;
    changeObject("kind", kind);
  }
  event.preventDefault();
});
