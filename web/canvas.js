export function colorHex(rgb) {
  return "#" + rgb.map(value => value.toString(16).padStart(2, "0")).join("");
}

export class StitchCanvas {
  constructor(element, onSelect, onMove) {
    this.element = element;
    this.ctx = element.getContext("2d");
    this.scene = null;
    this.selected = -1;
    this.tool = "select";
    this.view = "thread";
    this.grid = true;
    this.zoom = 1;
    this.pan = [0, 0];
    this.progress = 0;
    this.drag = null;
    new ResizeObserver(() => this.draw()).observe(element);
    element.addEventListener("wheel", event => {
      if (!this.scene) return;
      event.preventDefault();
      const rect = element.getBoundingClientRect();
      this.scaleBy(Math.exp(-event.deltaY * 0.002), event.clientX - rect.left, event.clientY - rect.top);
    }, {passive: false});
    element.addEventListener("pointerdown", event => {
      if (!this.scene || (event.button !== 0 && event.button !== 1)) return;
      event.preventDefault();
      const pan = this.tool === "pan" || event.button === 1;
      const index = pan ? -1 : this.pick(event.offsetX, event.offsetY);
      if (!pan && onSelect(index) === false) return;
      if (!pan && index < 0) return;
      this.drag = {id: event.pointerId, x: event.clientX, y: event.clientY, dx: 0, dy: 0, pan};
      element.setPointerCapture(event.pointerId);
    });
    element.addEventListener("pointermove", event => {
      const drag = this.drag;
      if (drag?.id !== event.pointerId) return;
      const dx = event.clientX - drag.x;
      const dy = event.clientY - drag.y;
      if (drag.pan) {
        this.pan[0] += dx;
        this.pan[1] += dy;
        drag.x = event.clientX;
        drag.y = event.clientY;
      } else {
        drag.dx = dx;
        drag.dy = dy;
      }
      this.draw();
    });
    element.addEventListener("pointerup", event => {
      const drag = this.drag;
      if (drag?.id !== event.pointerId || drag.pan || Math.hypot(drag.dx, drag.dy) < 3) return;
      const {scale} = this.viewport();
      onMove(this.selected, drag.dx / scale, drag.dy / scale);
    });
    element.addEventListener("lostpointercapture", () => {
      this.drag = null;
      this.draw();
    });
  }

  setScene(scene, reset) {
    this.scene = scene;
    this.objects = scene.objects.map(object => ({
      ...object, outline: new Path2D(object.path),
    }));
    this.blocks = scene.blocks.map(block => ({
      color: colorHex(block.color),
      runs: block.runs.map(points => {
        const path = new Path2D();
        if (points.length) path.moveTo(points[0], points[1]);
        for (let i = 2; i < points.length; i += 2) path.lineTo(points[i], points[i + 1]);
        return {points, path};
      }),
    }));
    this.progress = scene.stitches;
    if (reset) this.fit();
    else this.draw();
  }

  viewport() {
    const {clientWidth: width, clientHeight: height} = this.element;
    const [hoopW, hoopH] = this.scene?.hoop ?? [100, 100];
    const fitW = Math.max(hoopW, this.scene?.width || 0);
    const fitH = Math.max(hoopH, this.scene?.height || 0);
    const scale = Math.min(width / (fitW * 11.4), height / (fitH * 11.4)) * this.zoom;
    return {width, height, scale, x: width / 2 + this.pan[0], y: height / 2 + this.pan[1]};
  }

  fit() {
    this.zoom = 1;
    this.pan = [0, 0];
    this.draw();
  }

  scaleBy(factor, atX, atY) {
    const old = this.viewport();
    const next = Math.max(0.2, Math.min(20, this.zoom * factor));
    const ratio = next / this.zoom;
    this.zoom = next;
    this.pan[0] += ((atX ?? old.width / 2) - old.x) * (1 - ratio);
    this.pan[1] += ((atY ?? old.height / 2) - old.y) * (1 - ratio);
    this.draw();
  }

  pick(atX, atY) {
    const {ctx, objects} = this;
    const {scale, x, y} = this.viewport();
    const u = (atX - x) / scale;
    const v = (atY - y) / scale;
    ctx.save();
    ctx.resetTransform();
    const index = objects.findLastIndex(shape => {
      if (shape.hidden || shape.locked) return false;
      if (shape.strokeWidth === null) return ctx.isPointInPath(shape.outline, u, v, shape.rule);
      ctx.lineWidth = Math.max(shape.strokeWidth, 9 / scale);
      return ctx.isPointInStroke(shape.outline, u, v);
    });
    ctx.restore();
    return index;
  }

  draw() {
    const {ctx, element, scene} = this;
    const {width, height, scale, x, y} = this.viewport();
    if (!scale) return;
    const dpr = window.devicePixelRatio || 1;
    const bitmapW = Math.round(width * dpr);
    const bitmapH = Math.round(height * dpr);
    if (element.width !== bitmapW || element.height !== bitmapH) {
      element.width = bitmapW;
      element.height = bitmapH;
    }
    ctx.resetTransform();
    ctx.clearRect(0, 0, bitmapW, bitmapH);
    if (!scene) return;

    ctx.setTransform(scale * dpr, 0, 0, scale * dpr, x * dpr, y * dpr);
    const halfW = scene.hoop[0] * 5;
    const halfH = scene.hoop[1] * 5;
    ctx.fillStyle = colorHex(scene.cloth);
    ctx.fillRect(-halfW, -halfH, halfW * 2, halfH * 2);
    if (this.view !== "finished") {
      if (this.grid && scale >= 0.15) {
        ctx.beginPath();
        for (let u = Math.ceil(-halfW / 100) * 100; u <= halfW; u += 100) {
          ctx.moveTo(u, -halfH);
          ctx.lineTo(u, halfH);
        }
        for (let v = Math.ceil(-halfH / 100) * 100; v <= halfH; v += 100) {
          ctx.moveTo(-halfW, v);
          ctx.lineTo(halfW, v);
        }
        ctx.lineWidth = 0.65 / scale;
        ctx.strokeStyle = "#34435c25";
        ctx.stroke();
      }
      ctx.lineWidth = 1 / scale;
      ctx.strokeStyle = "#6b7890";
      ctx.strokeRect(-halfW, -halfH, halfW * 2, halfH * 2);
    }

    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    ctx.lineWidth = this.view === "lines" ? 0.8 / scale : 3.2;
    let remaining = this.progress;
    for (const block of this.blocks) {
      ctx.strokeStyle = block.color;
      for (const {points, path} of block.runs) {
        if (remaining <= 0) break;
        const limit = Math.min(remaining * 2, points.length);
        if (limit === points.length) {
          ctx.stroke(path);
        } else {
          ctx.beginPath();
          ctx.moveTo(points[0], points[1]);
          for (let i = 2; i < limit; i += 2) ctx.lineTo(points[i], points[i + 1]);
          ctx.stroke();
        }
        remaining -= limit / 2;
      }
    }

    const shape = this.objects[this.selected];
    if (shape && !shape.hidden && this.view !== "finished") {
      ctx.save();
      if (this.drag && !this.drag.pan) ctx.translate(this.drag.dx / scale, this.drag.dy / scale);
      ctx.strokeStyle = "#2775dc";
      ctx.lineWidth = 1.5 / scale;
      ctx.setLineDash([4 / scale, 3 / scale]);
      ctx.stroke(shape.outline);
      ctx.restore();
    }
  }
}
