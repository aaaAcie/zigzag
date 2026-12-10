const byId = id => document.getElementById(id);
const file = byId("file");
const sample = byId("sample");
const open = byId("open");
const board = byId("board");
const preview = byId("preview");
const form = byId("settings");
const fields = byId("fields");
const object = byId("object");
const fabric = byId("fabric");
const status = byId("status");
const parameters = ["spacing", "length", "angle"];
const exportButtons = [...document.querySelectorAll("[data-format]")];
const fileLimit = 5 * 1024 * 1024;
let worker;
let busy = false;
let synced = false;
let source;
let summary;
let draft;
let dirty = false;
let previewUrl;

function setStatus(message, error = false) {
  status.textContent = message;
  status.classList.toggle("error", error);
}

function updateControls() {
  open.disabled = sample.disabled = busy;
  fields.disabled = busy || !summary;
  for (const button of exportButtons) {
    const needsStitches = button.dataset.format !== "svg";
    button.disabled = busy || dirty || !synced || (needsStitches && !summary?.stitches);
  }
}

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
    const timer = setTimeout(() => {
      stop(new Error("处理超时。请简化图稿后重试。"));
    }, 30_000);
    worker.onerror = () => stop(new Error("无法启动刺绣引擎。请刷新网页后重试。"));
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

function showObject() {
  const index = object.value;
  const settings = draft.objects[index] ?? summary.objects[index];
  for (const key of parameters) {
    byId(key).value = settings[key] ?? "";
  }
}

function showPlan(result, selected) {
  summary = result.summary;
  fabric.value = summary.fabric;
  object.replaceChildren(...summary.objects.map((item, index) => {
    const label = item.label || "对象 " + (index + 1);
    const part = item.part === "fill" ? "填充" : "描边";
    return new Option(label + " · " + part, String(index));
  }));
  object.selectedIndex = Math.min(selected, summary.objects.length - 1);
  showObject();

  byId("filename").textContent = source.filename;
  const dimensions = byId("dimensions");
  dimensions.textContent = summary.width.toFixed(1) + " × " + summary.height.toFixed(1) + " mm";
  dimensions.hidden = !summary.stitches;
  const metrics = byId("metrics");
  metrics.textContent = summary.stitches.toLocaleString("zh-CN") + " 针 · " + summary.colors + " 个色段";
  metrics.hidden = !summary.stitches;

  if (previewUrl) URL.revokeObjectURL(previewUrl);
  previewUrl = URL.createObjectURL(new Blob([result.preview], {type: "image/svg+xml"}));
  preview.src = previewUrl;
  preview.hidden = !summary.stitches;
  const placeholder = byId("placeholder");
  placeholder.textContent = "当前设置未生成针迹。";
  placeholder.hidden = !!summary.stitches;

  const notes = [];
  if (summary.hasText) notes.push("文字可能缺失，建议将文字转为轮廓后再导入。");
  if (summary.hasImages) notes.push("位图需先转为矢量路径才会生成针迹。");
  setStatus(notes.join(" "));
}

async function plan(nextSource, nextEdits, selected) {
  const result = await requestEngine({
    action: "plan", svg: nextSource.svg, name: nextSource.name, edits: nextEdits,
  });
  source = nextSource;
  draft = structuredClone(nextEdits);
  dirty = false;
  synced = true;
  showPlan(result, selected);
}

function importArtwork(filename, read) {
  return run("正在导入图稿并生成针迹…", async () => {
    const svg = await read();
    const name = filename.replace(/\.svg$/i, "") || "design";
    await plan({svg, name, filename}, {objects: {}}, 0);
  });
}

function importFile(selected) {
  if (!selected || busy) return;
  if (!/\.svg$/i.test(selected.name) && selected.type !== "image/svg+xml") {
    setStatus("请选择 SVG 文件。", true);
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

open.addEventListener("click", () => file.click());
file.addEventListener("change", () => {
  importFile(file.files[0]);
  file.value = "";
});
sample.addEventListener("click", () => importArtwork("森林徽章.svg", async () => {
  const response = await fetch("./sample.svg");
  if (!response.ok) throw new Error("示例加载失败。");
  return response.text();
}));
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

object.addEventListener("change", showObject);
form.addEventListener("input", event => {
  const id = event.target.id;
  if (id === "fabric") {
    draft.fabric = fabric.value;
  } else if (parameters.includes(id)) {
    const input = event.target;
    if (!input.validity.valid) return;
    const settings = draft.objects[object.value] ??= Object.fromEntries(
      parameters.map(key => [key, summary.objects[object.value][key]]),
    );
    settings[id] = input.value === "" ? null : input.valueAsNumber;
  } else {
    return;
  }
  dirty = true;
  updateControls();
  setStatus("应用参数后可导出更新后的针迹。");
});
form.addEventListener("submit", event => {
  event.preventDefault();
  run("正在更新针迹…", () => plan(source, draft, object.selectedIndex));
});

for (const button of exportButtons) {
  button.addEventListener("click", () => run("正在生成文件…", async () => {
    const format = button.dataset.format;
    const bytes = await requestEngine({action: "download", format});
    const type = format === "svg" ? "image/svg+xml" : "application/octet-stream";
    const url = URL.createObjectURL(new Blob([bytes], {type}));
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = source.name + "." + format;
    document.body.append(anchor);
    anchor.click();
    anchor.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    setStatus("已生成 " + format.toUpperCase() + " 文件。");
  }));
}
