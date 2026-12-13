export function colorHex(rgb) {
  return "#" + rgb.map(value => value.toString(16).padStart(2, "0")).join("");
}

// ── Desktop Studio GLSL ES 3.00 stitch shaders (ported directly from src/studio/gpu.rs) ──

const SEG_VERT = `#version 300 es
precision highp float;
uniform mat2 u_lin;
uniform vec2 u_origin;
uniform vec2 u_size;
uniform float u_half;
uniform float u_px;
uniform float u_shade;
uniform vec2 u_offset;
in vec2 a_corner;
in vec2 a_a;
in vec2 a_b;
out float v_t;
out float v_s;
flat out float v_len;
flat out float v_hi;
flat out float v_sheen;
void main() {
    float end = a_corner.x;
    float side = a_corner.y;
    vec2 sa = u_lin * a_a + u_origin + u_offset;
    vec2 sb = u_lin * a_b + u_origin + u_offset;
    vec2 d = sb - sa;
    float len = length(d);
    vec2 dir = len > 1e-5 ? d / len : vec2(1.0, 0.0);
    vec2 n = vec2(-dir.y, dir.x);
    // Each stitch slightly inset so needle entry holes show between stitches.
    float inset = u_shade * min((u_half - 0.5 * u_px) * 0.6, len * 0.2);
    float along = end * 2.0 - 1.0;
    vec2 p = mix(sa, sb, end) + dir * (along * (0.5 * u_px - inset)) + n * (u_half * side);
    gl_Position = vec4(p.x / u_size.x * 2.0 - 1.0, 1.0 - p.y / u_size.y * 2.0, 0.0, 1.0);
    v_t = side;
    v_len = max(len - 2.0 * inset, 1e-3);
    v_s = end * (v_len + u_px) - 0.5 * u_px;
    // Light from top-left: highlight sits on that side; sheen varies with thread angle.
    v_hi = (n.x + n.y > 0.0) ? -0.28 : 0.28;
    float light_dot = abs(dot(n, normalize(vec2(-0.7, -0.7))));
    v_sheen = 0.72 + 0.56 * light_dot;
}
`;

const SEG_FRAG = `#version 300 es
precision highp float;
uniform vec4 u_color;
uniform float u_aa;
uniform float u_px;
uniform float u_half;
uniform float u_shade;
uniform float u_finished;
in float v_t;
in float v_s;
flat in float v_len;
flat in float v_hi;
flat in float v_sheen;
out vec4 f_color;
void main() {
    float t = abs(v_t);
    float a = (1.0 - smoothstep(1.0 - u_aa, 1.0, t)) * u_color.a;
    a *= smoothstep(-0.5 * u_px, 0.5 * u_px, v_s) * smoothstep(-0.5 * u_px, 0.5 * u_px, v_len - v_s);
    vec3 c = u_color.rgb;
    float edge = smoothstep(0.76 - u_aa, 0.76 + u_aa, t);
    // Cylindrical thread rim darkening + subtle dip darkening near stitch endpoints.
    float along = v_s / max(v_len, 1e-3);
    float dip = 1.0 - 0.16 * u_finished * (1.0 - smoothstep(0.0, 0.18, along) * (1.0 - smoothstep(0.82, 1.0, along)));
    c = mix(c * dip, c * 0.72, edge * u_shade);
    float hw = max(0.24, 0.45 / max(u_half, 0.5));
    float hi = 1.0 - smoothstep(hw - u_aa, hw + u_aa, abs(v_t - v_hi));
    hi *= smoothstep(0.12 - u_px / v_len, 0.12, along) * (1.0 - smoothstep(0.88, 0.88 + u_px / v_len, along));
    float hi_strength = mix(0.50, 0.62 * v_sheen, u_finished);
    c = mix(c, mix(u_color.rgb, vec3(1.0), clamp(hi_strength, 0.0, 0.85)), hi * u_shade * (1.0 - edge));
    f_color = vec4(c * a, a);
}
`;

const FIN_VERT = `#version 300 es
precision highp float;
uniform mat2 u_lin;
uniform vec2 u_origin;
uniform vec2 u_size;
uniform float u_w;
uniform float u_px;
in vec2 a_corner;
in vec2 a_a;
in vec2 a_b;
out float v_along;
out float v_across;
flat out float v_len;
flat out float v_radius;
flat out float v_phase;
flat out float v_bow;
flat out float v_jitter;
flat out float v_side_light;
flat out float v_gloss;

float hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

void main() {
    // Canonicalize endpoint order like Desktop finished_segment so lighting never flips.
    bool swap = (a_a.x > a_b.x) || (a_a.x == a_b.x && a_a.y > a_b.y);
    vec2 da = swap ? a_b : a_a;
    vec2 db = swap ? a_a : a_b;

    vec2 sa = u_lin * da + u_origin;
    vec2 sb = u_lin * db + u_origin;
    vec2 d = sb - sa;
    float len = length(d);
    vec2 dir = len > 1e-4 ? d / len : vec2(1.0, 0.0);
    vec2 n = vec2(-dir.y, dir.x);

    // Deterministic per-stitch seed from design coordinates (no shimmer on zoom/pan).
    vec2 seed_base = da * 0.137 + db * 0.293;
    float r1 = hash12(seed_base + vec2(1.7, 9.2));
    float r2 = hash12(seed_base + vec2(8.3, 2.8));
    float r3 = hash12(seed_base + vec2(4.1, 6.5));
    float r4 = hash12(seed_base + vec2(2.9, 5.4));

    float radius = u_w * (0.55 + 0.06 * r4);
    float quad_half = radius * 1.40 + u_px;

    float end = a_corner.x;
    float side = a_corner.y;
    float along_pad = 0.5 * u_px;
    vec2 p = mix(sa, sb, end) + dir * ((end * 2.0 - 1.0) * along_pad) + n * (quad_half * side);

    gl_Position = vec4(p.x / u_size.x * 2.0 - 1.0, 1.0 - p.y / u_size.y * 2.0, 0.0, 1.0);
    v_along = (end * (len + 2.0 * along_pad) - along_pad) / max(len, 1e-3);
    v_across = side * (quad_half / max(radius, 1e-3));
    v_len = max(len, 1e-3);
    v_radius = max(radius, 0.5);
    v_phase = r1 * 6.2831853;
    v_bow = (r2 - 0.5) * 0.13;
    v_jitter = 0.94 + 0.12 * r3;
    v_side_light = dot(n, vec2(-0.65, -0.76));
    v_gloss = 0.45 + 0.55 * abs(v_side_light);
}
`;

const FIN_FRAG = `#version 300 es
precision highp float;
uniform vec4 u_color;
uniform float u_w;
uniform float u_px;
in float v_along;
in float v_across;
flat in float v_len;
flat in float v_radius;
flat in float v_phase;
flat in float v_bow;
flat in float v_jitter;
flat in float v_side_light;
flat in float v_gloss;
out vec4 f_color;

void main() {
    if (v_len < 0.5) discard;
    float t = clamp(v_along, 0.0, 1.0);
    // Crisp needle-entry fade at endpoints.
    float end_px = v_along * v_len;
    float end_a = smoothstep(-0.4 * u_px, 0.4 * u_px, end_px)
                * smoothstep(-0.4 * u_px, 0.4 * u_px, v_len - end_px);

    float lift_len = min(0.62 * u_w, v_len * 0.34);
    float arch = sqrt(clamp(min(t, 1.0 - t) * v_len / max(lift_len, 1e-3), 0.0, 1.0));
    float twist = v_phase + t * v_len / max(u_w, 0.5) * 4.6;
    float slub = 1.0 + 0.055 * sin(twist * 0.58) + 0.030 * cos(twist * 1.31);

    // Yarn bows slightly across its span and pinches where it dives into the cloth.
    float center_off = 4.0 * t * (1.0 - t) * v_bow;
    float width_scale = slub * (0.70 + 0.34 * arch);
    float x = (v_across - center_off) / max(width_scale, 0.2);
    float ax = abs(x);
    if (ax > 1.36) discard;

    float clamped = clamp(x, -1.0, 1.0);
    float surface = sqrt(max(0.0, 1.0 - clamped * clamped));
    // Soft velvet / spun-yarn wrapped diffuse (avoids harsh plastic tube look).
    float wrap_light = clamp(0.64 * surface + v_side_light * clamped * 0.46 + 0.16, 0.0, 1.15);
    // Tactile multi-ply helical twist + fine counter-spun fiber grain.
    float strand = sin(twist + clamped * 2.55);
    float groove = 0.5 + 0.5 * strand;
    float micro = cos(twist * 2.45 - clamped * 5.2);
    float ply_shade = 0.78 + 0.30 * groove + 0.065 * micro;
    // Realistic needle-hole pinch & shadow where yarn dives into cloth.
    float hole_ao = 0.48 + 0.52 * arch;
    float diffuse = (0.60 + 0.48 * wrap_light) * ply_shade * hole_ao * v_jitter;
    vec3 base = clamp(u_color.rgb * diffuse, 0.0, 1.0);

    // Warm yarn-tinted highlight (matching Desktop tint_light, zero harsh white plastic glare).
    float peak = max(max(u_color.r, u_color.g), max(u_color.b, 0.004));
    vec3 tint_light = min(vec3(1.0), vec3(0.502, 0.486, 0.447) + vec3(0.498, 0.514, 0.553) * (u_color.rgb / peak));
    float rim_fuzz = pow(1.0 - surface, 1.5) * (0.20 + 0.08 * groove) * arch;
    float cross_light = max(0.0, 0.76 * surface + v_side_light * clamped * 0.46);
    float sheen = pow(cross_light, 1.8) * v_gloss * (0.14 + 0.12 * groove) * arch + rim_fuzz;
    vec3 lit = mix(base, tint_light, clamp(sheen, 0.0, 0.48));

    // Core coverage + soft woolly backlit fringe along the yarn contour (1.0 .. 1.36).
    float a;
    vec3 col;
    if (ax <= 1.0) {
        float coverage = mix(1.0, 0.90, smoothstep(0.78, 0.98, ax));
        a = coverage * (0.84 + 0.16 * arch);
        col = lit;
    } else {
        float dark_side = max(0.0, -v_side_light * clamped);
        vec3 fringe = dark_side > 0.25
            ? mix(base, vec3(0.0), 0.10 + 0.16 * dark_side)
            : mix(base, tint_light, 0.22);
        // Subtle procedural cotton fuzz modulation along the outer fringe.
        float wisp = 0.78 + 0.22 * sin(twist * 3.1 + ax * 14.0);
        float fringe_t = 1.0 - smoothstep(1.0, 1.36, ax);
        a = fringe_t * (0.40 * arch) * wisp;
        col = mix(lit, fringe, smoothstep(1.0, 1.12, ax));
    }

    a *= end_a * u_color.a;
    f_color = vec4(col * a, a);
}
`;

const PT_VERT = `#version 300 es
precision highp float;
uniform mat2 u_lin;
uniform vec2 u_origin;
uniform vec2 u_size;
uniform float u_half;
in vec2 a_corner;
in vec2 a_a;
out vec2 v_uv;
void main() {
    vec2 corner = vec2(a_corner.x * 2.0 - 1.0, a_corner.y);
    vec2 p = u_lin * a_a + u_origin + corner * u_half;
    gl_Position = vec4(p.x / u_size.x * 2.0 - 1.0, 1.0 - p.y / u_size.y * 2.0, 0.0, 1.0);
    v_uv = corner;
}
`;

const PT_FRAG = `#version 300 es
precision highp float;
uniform vec4 u_color;
uniform float u_aa;
in vec2 v_uv;
out vec4 f_color;
void main() {
    float d = length(v_uv);
    float a = (1.0 - smoothstep(1.0 - u_aa, 1.0, d)) * u_color.a;
    f_color = vec4(u_color.rgb * a, a);
}
`;

class StitchWebGL {
  constructor() {
    this.canvas = document.createElement("canvas");
    const gl = this.canvas.getContext("webgl2", {
      alpha: true,
      antialias: false,
      premultipliedAlpha: true,
      preserveDrawingBuffer: true,
    });
    if (!gl) {
      this.gl = null;
      return;
    }
    this.gl = gl;
    this.blocks = [];
    try {
      this.segProg = this.compile(SEG_VERT, SEG_FRAG);
      this.finProg = this.compile(FIN_VERT, FIN_FRAG);
      this.ptProg = this.compile(PT_VERT, PT_FRAG);
      this.vao = gl.createVertexArray();
      gl.bindVertexArray(this.vao);
      this.cornerBuf = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, this.cornerBuf);
      gl.bufferData(
        gl.ARRAY_BUFFER,
        new Float32Array([0, -1, 0, 1, 1, -1, 1, 1]),
        gl.STATIC_DRAW,
      );
      gl.bindVertexArray(null);
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    } catch (err) {
      console.warn("WebGL2 stitch shader init failed, falling back to 2D:", err);
      this.gl = null;
    }
  }

  compile(vertSrc, fragSrc) {
    const gl = this.gl;
    const mk = (type, src) => {
      const sh = gl.createShader(type);
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        const log = gl.getShaderInfoLog(sh);
        gl.deleteShader(sh);
        throw new Error(log || "shader compile error");
      }
      return sh;
    };
    const vs = mk(gl.VERTEX_SHADER, vertSrc);
    const fs = mk(gl.FRAGMENT_SHADER, fragSrc);
    const id = gl.createProgram();
    gl.attachShader(id, vs);
    gl.attachShader(id, fs);
    gl.linkProgram(id);
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    if (!gl.getProgramParameter(id, gl.LINK_STATUS)) {
      const log = gl.getProgramInfoLog(id);
      gl.deleteProgram(id);
      throw new Error(log || "program link error");
    }
    const u = name => gl.getUniformLocation(id, name);
    return {
      id,
      a_corner: gl.getAttribLocation(id, "a_corner"),
      a_a: gl.getAttribLocation(id, "a_a"),
      a_b: gl.getAttribLocation(id, "a_b"),
      u_lin: u("u_lin"),
      u_origin: u("u_origin"),
      u_size: u("u_size"),
      u_half: u("u_half"),
      u_w: u("u_w"),
      u_aa: u("u_aa"),
      u_px: u("u_px"),
      u_shade: u("u_shade"),
      u_finished: u("u_finished"),
      u_offset: u("u_offset"),
      u_color: u("u_color"),
    };
  }

  uploadBlocks(sceneBlocks) {
    const gl = this.gl;
    if (!gl) return;
    for (const b of this.blocks) {
      gl.deleteBuffer(b.segBuf);
      gl.deleteBuffer(b.ptBuf);
    }
    this.blocks = [];
    for (const block of sceneBlocks) {
      const segs = [];
      const pts = [];
      let totalPts = 0;
      for (const run of block.runs) {
        const n = Math.floor(run.length / 2);
        for (let i = 0; i < n; i++) {
          const x = run[i * 2];
          const y = run[i * 2 + 1];
          pts.push(x, y);
          if (i > 0) {
            segs.push(run[(i - 1) * 2], run[(i - 1) * 2 + 1], x, y);
          }
        }
        totalPts += n;
      }
      const segBuf = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, segBuf);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(segs), gl.STATIC_DRAW);

      const ptBuf = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, ptBuf);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(pts), gl.STATIC_DRAW);

      const [r, g, b] = block.color;
      this.blocks.push({
        color: [r / 255, g / 255, b / 255, 1.0],
        segBuf,
        nSegs: segs.length / 4,
        ptBuf,
        nPts: pts.length / 2,
        totalPts,
      });
    }
  }

  render({bitmapW, bitmapH, dpr, scale, x, y, view, progress}) {
    const gl = this.gl;
    if (!gl) return false;
    if (this.canvas.width !== bitmapW || this.canvas.height !== bitmapH) {
      this.canvas.width = bitmapW;
      this.canvas.height = bitmapH;
    }
    const cssW = bitmapW / dpr;
    const cssH = bitmapH / dpr;
    gl.viewport(0, 0, bitmapW, bitmapH);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);

    const isLines = view === "lines";
    const isFinished = view === "finished";
    const px = 1.0 / dpr;
    // Physical thread width ~0.38 mm (3.8 design units); half = 1.9 * scale CSS px.
    const half = isLines
      ? Math.max(0.55, 0.65 * px)
      : Math.max(0.9, (isFinished ? 2.05 : 1.85) * scale);
    const aa = Math.min(1.0, (1.15 * px) / Math.max(half, 0.25));
    const shade = !isLines && half * dpr >= 1.15 ? 1.0 : 0.0;
    const lin = new Float32Array([scale, 0, 0, scale]);

    gl.bindVertexArray(this.vao);

    const drawSegPass = (passBlocks, {colorOverride, offset, passHalf, passShade, passFinished}) => {
      const prog = this.segProg;
      gl.useProgram(prog.id);
      gl.uniformMatrix2fv(prog.u_lin, false, lin);
      gl.uniform2f(prog.u_origin, x, y);
      gl.uniform2f(prog.u_size, cssW, cssH);
      gl.uniform1f(prog.u_half, passHalf);
      gl.uniform1f(prog.u_aa, Math.min(1.0, (1.25 * px) / Math.max(passHalf, 0.25)));
      gl.uniform1f(prog.u_px, px);
      gl.uniform1f(prog.u_shade, passShade);
      gl.uniform1f(prog.u_finished, passFinished);
      gl.uniform2f(prog.u_offset, offset[0], offset[1]);

      gl.bindBuffer(gl.ARRAY_BUFFER, this.cornerBuf);
      gl.enableVertexAttribArray(prog.a_corner);
      gl.vertexAttribPointer(prog.a_corner, 2, gl.FLOAT, false, 0, 0);
      gl.vertexAttribDivisor(prog.a_corner, 0);

      for (const {blk, segCount} of passBlocks) {
        if (segCount <= 0) continue;
        const c = colorOverride || blk.color;
        gl.uniform4f(prog.u_color, c[0], c[1], c[2], c[3]);
        gl.bindBuffer(gl.ARRAY_BUFFER, blk.segBuf);
        gl.enableVertexAttribArray(prog.a_a);
        gl.vertexAttribPointer(prog.a_a, 2, gl.FLOAT, false, 16, 0);
        gl.vertexAttribDivisor(prog.a_a, 1);
        gl.enableVertexAttribArray(prog.a_b);
        gl.vertexAttribPointer(prog.a_b, 2, gl.FLOAT, false, 16, 8);
        gl.vertexAttribDivisor(prog.a_b, 1);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, segCount);
      }
    };

    // Determine how many segments/points to draw for current playback progress.
    let remaining = Math.floor(progress);
    const activeBlocks = [];
    for (const blk of this.blocks) {
      if (remaining <= 0) break;
      const ptCount = Math.min(remaining, blk.nPts);
      const segCount = Math.min(Math.max(0, ptCount - 1), blk.nSegs);
      activeBlocks.push({blk, ptCount, segCount});
      remaining -= blk.totalPts;
    }

    // In "finished" view, draw per-block cast shadow + plush twisted spun-yarn pass
    // matching Desktop Studio's `finished_segment` (so upper layers cast 3D relief shadows on lower layers).
    const threadW = Math.max(1.0, 4.0 * scale);
    if (isFinished && threadW * dpr >= 0.75) {
      const shOff = Math.min(2.6, Math.max(0.7, threadW * 0.25));
      for (const item of activeBlocks) {
        if (item.segCount <= 0) continue;
        // 1. Soft directional cast shadow onto cloth & lower layers.
        drawSegPass([item], {
          colorOverride: [0.071, 0.055, 0.039, 0.20],
          offset: [shOff * 0.85, shOff],
          passHalf: threadW * 0.68,
          passShade: 0.0,
          passFinished: 0.0,
        });
        // 2. Twisted spun-yarn core + velvet wrapped diffuse + needle-hole pinch + woolly fringe.
        const prog = this.finProg;
        gl.useProgram(prog.id);
        gl.uniformMatrix2fv(prog.u_lin, false, lin);
        gl.uniform2f(prog.u_origin, x, y);
        gl.uniform2f(prog.u_size, cssW, cssH);
        gl.uniform1f(prog.u_w, threadW);
        gl.uniform1f(prog.u_px, px);
        const c = item.blk.color;
        gl.uniform4f(prog.u_color, c[0], c[1], c[2], c[3]);

        gl.bindBuffer(gl.ARRAY_BUFFER, this.cornerBuf);
        gl.enableVertexAttribArray(prog.a_corner);
        gl.vertexAttribPointer(prog.a_corner, 2, gl.FLOAT, false, 0, 0);
        gl.vertexAttribDivisor(prog.a_corner, 0);

        gl.bindBuffer(gl.ARRAY_BUFFER, item.blk.segBuf);
        gl.enableVertexAttribArray(prog.a_a);
        gl.vertexAttribPointer(prog.a_a, 2, gl.FLOAT, false, 16, 0);
        gl.vertexAttribDivisor(prog.a_a, 1);
        gl.enableVertexAttribArray(prog.a_b);
        gl.vertexAttribPointer(prog.a_b, 2, gl.FLOAT, false, 16, 8);
        gl.vertexAttribDivisor(prog.a_b, 1);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, item.segCount);
      }
    } else {
      // Main thread / line pass.
      drawSegPass(activeBlocks, {
        colorOverride: null,
        offset: [0, 0],
        passHalf: half,
        passShade: shade,
        passFinished: 0.0,
      });
    }

    // In "lines" view when zoomed in, draw needle entry points cleanly.
    if (isLines && scale >= 0.45) {
      const prog = this.ptProg;
      const ptR = Math.min(2.4, Math.max(1.2, scale * 0.7));
      gl.useProgram(prog.id);
      gl.uniformMatrix2fv(prog.u_lin, false, lin);
      gl.uniform2f(prog.u_origin, x, y);
      gl.uniform2f(prog.u_size, cssW, cssH);
      gl.uniform1f(prog.u_half, ptR);
      gl.uniform1f(prog.u_aa, Math.min(1.0, (1.2 * px) / ptR));

      gl.bindBuffer(gl.ARRAY_BUFFER, this.cornerBuf);
      gl.enableVertexAttribArray(prog.a_corner);
      gl.vertexAttribPointer(prog.a_corner, 2, gl.FLOAT, false, 0, 0);
      gl.vertexAttribDivisor(prog.a_corner, 0);

      for (const {blk, ptCount} of activeBlocks) {
        if (ptCount <= 0) continue;
        gl.uniform4f(prog.u_color, blk.color[0], blk.color[1], blk.color[2], 1.0);
        gl.bindBuffer(gl.ARRAY_BUFFER, blk.ptBuf);
        gl.enableVertexAttribArray(prog.a_a);
        gl.vertexAttribPointer(prog.a_a, 2, gl.FLOAT, false, 8, 0);
        gl.vertexAttribDivisor(prog.a_a, 1);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, ptCount);
      }
    }

    gl.bindVertexArray(null);
    return true;
  }
}

// Generate a seamless linen/twill fabric weave tile matching desktop Studio's `fabric_texture`.
function makeFabricTile(clothRgb) {
  const tile = document.createElement("canvas");
  tile.width = 16;
  tile.height = 16;
  const c = tile.getContext("2d");
  const img = c.createImageData(16, 16);
  const [br, bg, bb] = clothRgb;
  for (let y = 0; y < 16; y++) {
    for (let x = 0; x < 16; x++) {
      // Crossed warp & weft linen threads (4x4 period per thread pair).
      const wx = x % 4;
      const wy = y % 4;
      const overWarp = ((Math.floor(x / 4) + Math.floor(y / 4)) & 1) === 0;
      let delta = 0;
      if (overWarp) {
        delta = wx === 1 || wx === 2 ? 7 : -6;
        if (wy === 0) delta -= 5;
      } else {
        delta = wy === 1 || wy === 2 ? 6 : -6;
        if (wx === 0) delta -= 5;
      }
      const idx = (y * 16 + x) * 4;
      img.data[idx] = Math.min(255, Math.max(0, br + delta));
      img.data[idx + 1] = Math.min(255, Math.max(0, bg + delta));
      img.data[idx + 2] = Math.min(255, Math.max(0, bb + delta));
      img.data[idx + 3] = 255;
    }
  }
  c.putImageData(img, 0, 0);
  return tile;
}

export class StitchCanvas {
  constructor(element, onSelect, onMove) {
    this.element = element;
    this.ctx = element.getContext("2d");
    this.gpu = new StitchWebGL();
    this.fabricCache = {key: "", pattern: null};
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
    this.gpu.uploadBlocks(scene.blocks);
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

  getFabricPattern(clothRgb) {
    const key = clothRgb.join(",");
    if (this.fabricCache.key !== key) {
      const tile = makeFabricTile(clothRgb);
      this.fabricCache = {key, pattern: this.ctx.createPattern(tile, "repeat")};
    }
    return this.fabricCache.pattern;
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

    // Hoop cloth (subtle drop shadow + woven linen texture in Finished view).
    if (this.view === "finished") {
      ctx.save();
      ctx.shadowColor = "rgba(0, 0, 0, 0.16)";
      ctx.shadowBlur = 16 * dpr;
      ctx.shadowOffsetY = 4 * dpr;
      ctx.fillStyle = colorHex(scene.cloth);
      ctx.fillRect(-halfW, -halfH, halfW * 2, halfH * 2);
      ctx.restore();

      const pattern = this.getFabricPattern(scene.cloth);
      if (pattern) {
        // Tile 16px weave to ~1.76 mm (17.6 design units) so weave zooms with the hoop.
        const m = new DOMMatrix().scale(17.6 / 16, 17.6 / 16);
        pattern.setTransform(m);
        ctx.fillStyle = pattern;
        ctx.fillRect(-halfW, -halfH, halfW * 2, halfH * 2);
      }
    } else {
      ctx.fillStyle = colorHex(scene.cloth);
      ctx.fillRect(-halfW, -halfH, halfW * 2, halfH * 2);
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

    // In "lines" view, draw subtle dashed jump lines between consecutive runs.
    if (this.view === "lines") {
      ctx.save();
      ctx.strokeStyle = "rgba(90, 102, 122, 0.45)";
      ctx.lineWidth = 0.7 / scale;
      ctx.setLineDash([3 / scale, 2.5 / scale]);
      let prevEnd = null;
      let rem = this.progress;
      for (const block of this.blocks) {
        for (const {points} of block.runs) {
          if (rem <= 0 || points.length < 2) break;
          if (prevEnd) {
            const dx = points[0] - prevEnd[0];
            const dy = points[1] - prevEnd[1];
            if (dx * dx + dy * dy > 100) {
              ctx.beginPath();
              ctx.moveTo(prevEnd[0], prevEnd[1]);
              ctx.lineTo(points[0], points[1]);
              ctx.stroke();
            }
          }
          const n = Math.min(Math.floor(rem), points.length / 2);
          if (n > 0) prevEnd = [points[(n - 1) * 2], points[(n - 1) * 2 + 1]];
          rem -= points.length / 2;
        }
      }
      ctx.restore();
    }

    // Render 3D shaded threads via WebGL2 (exact desktop Studio shader); fall back to 2D if unavailable.
    const gpuDrawn = this.gpu.render({
      bitmapW,
      bitmapH,
      dpr,
      scale,
      x,
      y,
      view: this.view,
      progress: this.progress,
    });
    if (gpuDrawn) {
      ctx.save();
      ctx.resetTransform();
      ctx.drawImage(this.gpu.canvas, 0, 0);
      ctx.restore();
    } else {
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
