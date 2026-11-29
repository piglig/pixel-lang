// PixelLang player: runs a cartridge in WebAssembly and draws its view with WebGL2.
// Visual only: everything that affects the world happens in the deterministic runtime.
"use strict";

const SIZE = 640;            // scene units: the same 640x640 space as the reference renderer
const MARK_WORDS = 23;
const EFFECT_WORDS = 9;
const ORBIT_FOV = 50;
const FADE = 0.12;           // seconds for marks to fade in or out
const MAX_STEPS_PER_FRAME = 8;

const $ = (id) => document.getElementById(id);
const b64 = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));

// ---------- runtime ----------

class Runtime {
  constructor(instance) {
    this.x = instance.exports;
    this.dec = new TextDecoder();
  }
  bytes(ptrFn, lenFn) {
    return new Uint8Array(this.x.memory.buffer, ptrFn(), lenFn()).slice();
  }
  out() { return this.bytes(this.x.out_ptr, this.x.out_len); }
  text() { return this.dec.decode(this.out()); }
  call(name, ...args) {
    const code = this.x[name](...args);
    if (code !== 0) throw new Error(this.text());
  }
  json(name, ...args) { this.call(name, ...args); return JSON.parse(this.text()); }
  withBytes(name, bytes) {
    const p = this.x.alloc(bytes.length);
    new Uint8Array(this.x.memory.buffer, p, bytes.length).set(bytes);
    try { this.call(name, p, bytes.length); } finally { this.x.dealloc(p, bytes.length); }
  }
  load(bytes) { this.withBytes("load", bytes); }
  /// Sets the event for the current tick; returns it as the runtime printed it.
  sendEvent(text) { this.withBytes("send_event", new TextEncoder().encode(text)); return this.text(); }
  save() { this.call("save"); return this.out(); }
  /// The sprite sheet as { width, height, rects, rgba }, or null when there is none.
  spriteSheet() {
    if (this.x.sprites() !== 0) return null;
    const rgba = this.out();
    return { ...JSON.parse(this.dec.decode(this.bytes(this.x.out2_ptr, this.x.out2_len))), rgba };
  }
  scene(name = "scene", ...args) {
    this.call(name, ...args);
    const words = this.out();
    const text = JSON.parse(this.dec.decode(this.bytes(this.x.out2_ptr, this.x.out2_len)));
    return decodeScene(words.buffer, text);
  }
}

function decodeScene(buffer, text) {
  const u = new Uint32Array(buffer), f = new Float32Array(buffer);
  let i = 1;
  const camera = { kind: u[i], a: [f[i + 1], f[i + 2], f[i + 3]], b: [f[i + 4], f[i + 5], f[i + 6]] };
  i += 7;
  const background = [f[i], f[i + 1], f[i + 2]];
  i += 3;
  const n = u[i++];
  const marks = new Map();
  for (let k = 0; k < n; k++, i += MARK_WORDS) {
    const m = {
      key: u[i], shape: u[i + 1],
      at: [f[i + 2], f[i + 3], f[i + 4]],
      heading: u[i + 5] ? [f[i + 6], f[i + 7], f[i + 8]] : null,
      p: [f[i + 9], f[i + 10], f[i + 11], f[i + 12]],
      fill: [f[i + 13], f[i + 14], f[i + 15]], opacity: f[i + 16],
      stroke: u[i + 17] ? [f[i + 18], f[i + 19], f[i + 20]] : null,
      glow: f[i + 21],
      text: u[i + 22] === 0xffffffff ? null : text.texts[u[i + 22]],
      order: k,
    };
    marks.set(m.key, m);
  }
  const ne = u[i++];
  const effects = [];
  for (let k = 0; k < ne; k++, i += EFFECT_WORDS) {
    effects.push({ kind: u[i], key: u[i + 1], at: [f[i + 2], f[i + 3], f[i + 4]], color: [f[i + 5], f[i + 6], f[i + 7]], count: f[i + 8] });
  }
  return { camera, background, marks, effects, labels: text.labels };
}

// ---------- camera and interpolation ----------

const lerp = (a, b, t) => a + (b - a) * t;
const lerp3 = (a, b, t) => [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)];
const sub = (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const norm = (a) => { const l = Math.hypot(a[0], a[1], a[2]); return l > 1e-12 ? [a[0] / l, a[1] / l, a[2] / l] : null; };

function projector(cam) {
  const half = SIZE / 2;
  if (cam.kind === 0) {
    const c = cam.a, s = SIZE / cam.b[0];
    return (p) => [half + (p[0] - c[0]) * s, half + (p[2] - c[2]) * s, -p[1], s];
  }
  const [dist, yaw, pitchRaw] = cam.b;
  const y = yaw * Math.PI / 180, pi = Math.max(-89.9, Math.min(89.9, pitchRaw)) * Math.PI / 180;
  const off = [Math.cos(pi) * Math.sin(y), Math.sin(pi), Math.cos(pi) * Math.cos(y)];
  const eye = [cam.a[0] + dist * off[0], cam.a[1] + dist * off[1], cam.a[2] + dist * off[2]];
  const fwd = norm(sub(cam.a, eye)), right = norm(cross(fwd, [0, 1, 0])), up = cross(right, fwd);
  const focal = half / Math.tan(ORBIT_FOV * Math.PI / 360);
  return (p) => {
    const v = sub(p, eye), z = dot(v, fwd);
    if (z < 1e-3) return null;
    const k = focal / z;
    return [half + dot(v, right) * k, half - dot(v, up) * k, z, k];
  };
}

function blendCamera(a, b, t) {
  if (!a || a.kind !== b.kind) return b;
  return { kind: b.kind, a: lerp3(a.a, b.a, t), b: lerp3(a.b, b.b, t) };
}

function blendMark(a, b, t) {
  if (!a || a.shape !== b.shape) return b;
  let heading = b.heading;
  if (a.heading && b.heading) heading = norm(lerp3(a.heading, b.heading, t)) || b.heading;
  return {
    ...b,
    at: lerp3(a.at, b.at, t),
    heading,
    p: b.p.map((v, i) => lerp(a.p[i], v, t)),
    fill: lerp3(a.fill, b.fill, t),
    opacity: lerp(a.opacity, b.opacity, t),
    stroke: a.stroke && b.stroke ? lerp3(a.stroke, b.stroke, t) : b.stroke,
    glow: lerp(a.glow, b.glow, t),
  };
}

function hull(pts) {
  pts = pts.slice().sort((p, q) => p[0] - q[0] || p[1] - q[1]);
  const turn = (o, a, b) => (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
  const build = (list) => {
    const h = [];
    for (const p of list) {
      while (h.length >= 2 && turn(h[h.length - 2], h[h.length - 1], p) <= 0) h.pop();
      h.push(p);
    }
    h.pop();
    return h;
  };
  return build(pts).concat(build(pts.slice().reverse()));
}

// ---------- WebGL renderer ----------

const VS = `#version 300 es
layout(location=0) in vec2 corner;
layout(location=1) in vec4 box;
layout(location=2) in vec4 p0;
layout(location=3) in vec4 p1;
layout(location=4) in vec4 q0;
layout(location=5) in vec4 q1;
layout(location=6) in vec4 q2;
layout(location=7) in vec4 q3;
layout(location=8) in vec4 fill;
layout(location=9) in vec4 stroke;
out vec2 px; flat out vec4 v_p0; flat out vec4 v_p1; flat out vec4 v_q0; flat out vec4 v_q1; flat out vec4 v_q2; flat out vec4 v_q3; flat out vec4 v_fill; flat out vec4 v_stroke;
void main(){
  px = mix(box.xy, box.zw, corner);
  v_p0=p0; v_p1=p1; v_q0=q0; v_q1=q1; v_q2=q2; v_q3=q3; v_fill=fill; v_stroke=stroke;
  gl_Position = vec4(px.x / 320.0 - 1.0, 1.0 - px.y / 320.0, 0.0, 1.0);
}`;

const FS = `#version 300 es
precision highp float;
in vec2 px; flat in vec4 v_p0; flat in vec4 v_p1; flat in vec4 v_q0; flat in vec4 v_q1; flat in vec4 v_q2; flat in vec4 v_q3; flat in vec4 v_fill; flat in vec4 v_stroke;
uniform sampler2D sprites;
out vec4 color;
float seg(vec2 p, vec2 a, vec2 b){ vec2 d=b-a; float l=dot(d,d); float t=l>0.0?clamp(dot(p-a,d)/l,0.0,1.0):0.0; return length(a+t*d-p); }
vec2 pt(int i){ vec4 q = i<2?v_q0:(i<4?v_q1:(i<6?v_q2:v_q3)); return (i%2==0)?q.xy:q.zw; }
void main(){
  float kind = v_p1.x; float d;
  if (kind > 2.5) {
    // A sprite: nearest texel of its rectangle, rotated so its +x follows the heading.
    vec2 l = px - v_p0.xy; vec2 dir = v_q0.xy; vec2 perp = vec2(-dir.y, dir.x);
    vec2 local = vec2(dot(l, dir), dot(l, perp));
    if (abs(local.x) >= v_p0.z || abs(local.y) >= v_p0.w) discard;
    vec2 t = min(floor((local + v_p0.zw) / (2.0 * v_p0.zw) * v_q1.zw), v_q1.zw - 1.0);
    vec4 c = texelFetch(sprites, ivec2(v_q1.xy + t), 0);
    float sa = c.a * v_fill.a;
    color = vec4(c.rgb * sa, sa);
    return;
  }
  if (kind < 0.5) d = length(px - v_p0.xy) - v_p0.z;
  else if (kind < 1.5) d = seg(px, v_p0.xy, v_p0.zw) - v_p1.y;
  else {
    int n = int(v_p1.y); d = 1e9; float s = 0.0; bool inside = true;
    for (int i=0;i<8;i++){ if(i>=n) break; vec2 a=pt(i), b=pt((i+1)%n);
      d = min(d, seg(px,a,b)); float c=(b.x-a.x)*(px.y-a.y)-(b.y-a.y)*(px.x-a.x);
      if (c!=0.0){ if(s==0.0) s=sign(c); else if(sign(c)!=s) inside=false; } }
    if (inside) d = -d;
  }
  float aa = max(fwidth(d), 1e-4);
  float cover = clamp(0.5 - d/aa, 0.0, 1.0);
  float a = cover * v_fill.a;
  vec3 rgb = v_fill.rgb * a;
  if (v_stroke.a > 0.0) {
    float edge = cover * clamp(0.5 + (d + 1.5)/aa, 0.0, 1.0) * v_stroke.a;
    rgb = mix(rgb, v_stroke.rgb * max(a, edge), edge);
    a = max(a, edge);
  }
  float glow = v_p1.w, extent = v_p1.z;
  if (glow > 0.0 && d > 0.0 && d < extent) { float k = 1.0 - d/extent; rgb += v_fill.rgb * glow * 0.55 * k * k * v_fill.a; }
  color = vec4(rgb, a);
}`;

const FLOATS = 40; // per instance: box4 p0 4 p1 4 q 16 fill4 stroke4 + pad
class Renderer {
  constructor(canvas) {
    const gl = canvas.getContext("webgl2", { antialias: false, premultipliedAlpha: true, alpha: false });
    if (!gl) throw new Error("This browser does not support WebGL2.");
    this.gl = gl; this.canvas = canvas;
    const sh = (type, src) => { const s = gl.createShader(type); gl.shaderSource(s, src); gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s)); return s; };
    const prog = gl.createProgram();
    gl.attachShader(prog, sh(gl.VERTEX_SHADER, VS)); gl.attachShader(prog, sh(gl.FRAGMENT_SHADER, FS)); gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(prog));
    this.prog = prog;
    this.vao = gl.createVertexArray(); gl.bindVertexArray(this.vao);
    const quad = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, quad);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0,0, 1,0, 0,1, 1,1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    this.inst = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, this.inst);
    const offsets = [0, 4, 8, 12, 16, 20, 24, 28, 32];
    offsets.forEach((o, k) => { gl.enableVertexAttribArray(k + 1); gl.vertexAttribPointer(k + 1, 4, gl.FLOAT, false, FLOATS * 4, o * 4); gl.vertexAttribDivisor(k + 1, 1); });
    this.data = new Float32Array(FLOATS * 1024);
    this.texture = gl.createTexture();
    this.setSprites(1, 1, new Uint8Array([255, 0, 255, 255]));
  }
  /// Uploads the sprite sheet: RGBA texels, drawn nearest-neighbour.
  setSprites(w, h, rgba) {
    const gl = this.gl;
    gl.bindTexture(gl.TEXTURE_2D, this.texture);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, rgba);
    for (const p of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, p, gl.NEAREST);
    for (const p of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T]) gl.texParameteri(gl.TEXTURE_2D, p, gl.CLAMP_TO_EDGE);
  }
  resize() {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.round(this.canvas.clientWidth * dpr);
    if (this.canvas.width !== w) { this.canvas.width = w; this.canvas.height = w; }
  }
  draw(bg, prims) {
    const gl = this.gl;
    this.resize();
    if (this.data.length < prims.length * FLOATS) this.data = new Float32Array(prims.length * FLOATS * 2);
    const d = this.data;
    prims.forEach((pr, i) => d.set(pr, i * FLOATS));
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.clearColor(bg[0], bg[1], bg[2], 1); gl.clear(gl.COLOR_BUFFER_BIT);
    if (!prims.length) return;
    gl.useProgram(this.prog); gl.bindVertexArray(this.vao);
    gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, this.texture);
    gl.uniform1i(gl.getUniformLocation(this.prog, "sprites"), 0);
    gl.enable(gl.BLEND); gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.inst);
    gl.bufferData(gl.ARRAY_BUFFER, d.subarray(0, prims.length * FLOATS), gl.DYNAMIC_DRAW);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, prims.length);
  }
}

/// One instance: kind 0 circle (c, r), 1 segment (a, b, r), 2 polygon (points).
function prim(kind, geom, fill, opacity, stroke, glow) {
  const a = new Float32Array(FLOATS);
  let size, bounds;
  if (kind === 0) {
    const [cx, cy, r] = geom; a.set([cx, cy, r, 0], 4); a[8] = 0;
    bounds = [cx - r, cy - r, cx + r, cy + r]; size = r;
  } else if (kind === 1) {
    const [ax, ay, bx, by, r] = geom; a.set([ax, ay, bx, by], 4); a[8] = 1; a[9] = r;
    bounds = [Math.min(ax, bx) - r, Math.min(ay, by) - r, Math.max(ax, bx) + r, Math.max(ay, by) + r];
    size = Math.hypot(bounds[2] - bounds[0], bounds[3] - bounds[1]) / 2;
  } else {
    a[8] = 2; a[9] = geom.length;
    geom.forEach((p, i) => { a[12 + i * 2] = p[0]; a[13 + i * 2] = p[1]; });
    bounds = geom.reduce((b, p) => [Math.min(b[0], p[0]), Math.min(b[1], p[1]), Math.max(b[2], p[0]), Math.max(b[3], p[1])], [1e9, 1e9, -1e9, -1e9]);
    size = Math.hypot(bounds[2] - bounds[0], bounds[3] - bounds[1]) / 2;
  }
  const extent = glow > 0 ? glow * 2 * Math.max(size, 6) : 0;
  const m = Math.max(extent, 2);
  a.set([bounds[0] - m, bounds[1] - m, bounds[2] + m, bounds[3] + m], 0);
  a[10] = extent; a[11] = glow;
  a.set([fill[0], fill[1], fill[2], opacity], 28);
  if (stroke) a.set([stroke[0], stroke[1], stroke[2], opacity], 32);
  return a;
}

/// A sprite instance: centre, half size in pixels, direction of its +x axis, texel rectangle.
function spritePrim(cx, cy, hx, hy, dir, rect, opacity) {
  const a = new Float32Array(FLOATS);
  const perp = [-dir[1], dir[0]];
  const xs = [], ys = [];
  for (const [lx, ly] of [[-hx, -hy], [hx, -hy], [hx, hy], [-hx, hy]]) { xs.push(cx + dir[0] * lx + perp[0] * ly); ys.push(cy + dir[1] * lx + perp[1] * ly); }
  a.set([Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)], 0);
  a.set([cx, cy, hx, hy], 4);
  a[8] = 3;
  a.set([dir[0], dir[1], 0, 0], 12);
  a.set(rect, 16);
  a.set([1, 1, 1, opacity], 28);
  return a;
}

// ---------- the player ----------

const letter = (i) => String.fromCharCode(65 + i);

/// Builds the literal text of a value from controls, for the simplest types.
function controlFor(type) {
  if (type.k === "int" || type.k === "float") {
    const el = document.createElement("input");
    el.type = "number"; el.value = "0"; el.step = type.k === "int" ? "1" : "any";
    return { el, text: () => (type.k === "float" && !/[.e]/i.test(el.value) ? `${el.value || 0}.0` : `${el.value || 0}`) };
  }
  if (type.k === "bool") {
    const el = document.createElement("input");
    el.type = "checkbox";
    return { el, text: () => String(el.checked) };
  }
  const el = document.createElement("input");
  el.placeholder = type.k === "string" ? "text" : "value";
  return { el, text: () => (type.k === "string" ? JSON.stringify(el.value) : el.value) };
}

class Player {
  constructor(runtime) {
    this.rt = runtime;
    this.gl = new Renderer($("gl"));
    this.text = $("text").getContext("2d");
    this.speed = 1; this.playing = false; this.acc = 0; this.last = performance.now();
    this.prev = null; this.cur = null; this.other = null; this.compareWith = null;
    this.born = new Map(); this.gone = new Map();
    this.particles = []; this.rings = []; this.pulses = new Map();
    this.maxTick = 0; this.logCount = 0; this.logs = [];
    this.tab = "output"; this.file = 0;
    requestAnimationFrame((t) => this.frame(t));
  }

  load(bytes) {
    this.rt.load(bytes);
    this.info = this.rt.json("info");
    this.sources = this.rt.json("sources");
    this.playing = false; this.acc = 0; this.logs = []; this.logCount = 0;
    this.prev = this.cur = this.other = null; this.compareWith = null;
    this.born.clear(); this.gone.clear(); this.particles = []; this.rings = []; this.pulses.clear();
    this.fault(null);
    $("title").textContent = this.info.title;
    $("author").textContent = this.info.author ? "by " + this.info.author : "";
    $("meta").textContent = `${this.info.flow}${this.info.view ? " · " + this.info.view : ""} · ${this.info.tickRate} ticks/s · seed ${this.info.seed}`;
    $("badge").hidden = !this.info.replayTicks;
    $("badge").textContent = `replay · ${this.info.replayTicks} ticks`;
    $("drop").hidden = true;
    for (const id of ["play", "stepbtn", "timeline"]) $(id).disabled = false;
    $("eventcard").hidden = this.info.stepParams.length === 0;
    $("linecard").hidden = false;
    this.sheet = this.rt.spriteSheet();
    if (this.sheet) this.gl.setSprites(this.sheet.width, this.sheet.height, this.sheet.rgba);
    this.buildEvents();
    this.files();
    if (this.info.view) { this.step(); this.prev = this.cur; }
    this.update();
  }

  /// Shows or clears an error. A runtime fault pauses, since the next step would fail the same
  /// way; a failed rebuild does not, because the last good version keeps running.
  fault(msg, pause = true) {
    $("fault").style.display = msg ? "block" : "none";
    $("faulttext").textContent = msg || "";
    if (msg && pause) this.setPlaying(false);
  }

  setPlaying(on) {
    this.playing = on;
    $("play").textContent = on ? "Pause" : "Play";
    this.last = performance.now();
  }

  /// Advances one tick and takes the new scene. Returns false on a fault.
  step() {
    try {
      this.rt.call("step");
    } catch (e) { this.fault(e.message); return false; }
    const fresh = this.rt.json("logs", this.logCount);
    this.logCount += fresh.length; this.logs.push(...fresh);
    if (this.info.view) {
      try {
        this.take(this.rt.scene(), true);
        this.other = this.compareWith === null ? null : this.rt.scene("compare", this.compareWith);
      } catch (e) { this.fault(e.message); return false; }
    }
    return true;
  }

  take(scene, animate) {
    const now = performance.now() / 1000;
    this.prev = this.cur;
    if (this.prev) {
      for (const [k, m] of this.prev.marks) if (!scene.marks.has(k)) this.gone.set(k, { m, t: now });
    }
    for (const k of scene.marks.keys()) {
      if (!this.prev || !this.prev.marks.has(k)) this.born.set(k, now);
      this.gone.delete(k);
    }
    this.cur = scene;
    if (animate) this.spawn(scene.effects, now);
  }

  /// Takes the scene at the current tick without animating towards it.
  snap() {
    if (!this.info.view) return;
    try {
      const s = this.rt.scene();
      this.cur = null; this.gone.clear(); this.take(s, false); this.prev = this.cur;
      this.other = this.compareWith === null ? null : this.rt.scene("compare", this.compareWith);
    } catch (e) { if (this.rt.x.tick() > 0) this.fault(e.message); }
  }

  spawn(effects, now) {
    const proj = projector(this.cur.camera);
    for (const e of effects) {
      if (e.kind === 1) { this.pulses.set(e.key, now); continue; }
      const p = proj(e.at);
      if (!p) continue;
      if (e.kind === 2) { this.rings.push({ x: p[0], y: p[1], color: e.color, t: now }); continue; }
      for (let i = 0; i < Math.min(e.count, 256); i++) {
        const a = Math.random() * Math.PI * 2, v = 40 + Math.random() * 110;
        this.particles.push({ x: p[0], y: p[1], vx: Math.cos(a) * v, vy: Math.sin(a) * v, color: e.color, t: now, life: 0.5 + Math.random() * 0.5 });
      }
    }
  }

  seek(tick) {
    try { this.rt.call("seek", tick); } catch (e) { this.fault(e.message); }
    this.logs = this.rt.json("logs", 0); this.logCount = this.logs.length;
    this.snap();
    this.acc = 0;
    this.update();
  }

  // ---- events ----

  buildEvents() {
    const box = $("evbuttons");
    box.innerHTML = "";
    const params = this.info.stepParams;
    $("evtext").placeholder = "event";
    // Buttons only when there is one parameter: an enum, possibly inside an Option.
    if (params.length !== 1) return;
    const p = params[0];
    const inner = p.type.k === "option" ? p.type.t : p.type;
    const wrap = (s) => (p.type.k === "option" ? `Some(${s})` : s);
    if (inner.k !== "enum") return;
    for (const v of inner.variants) {
      const row = document.createElement("div");
      row.className = "ev";
      const btn = document.createElement("button");
      btn.type = "button";
      btn.textContent = v.name;
      const controls = v.fields.map((f) => controlFor(f.type));
      // Each input carries its field name, so `Startle [x] [y] [z]` reads as such.
      const fields = controls.map((c, i) => {
        const label = document.createElement("label");
        const name = document.createElement("span");
        name.textContent = v.fields[i].name;
        label.append(name, c.el);
        return label;
      });
      const literal = () => wrap(controls.length ? `${v.name}(${controls.map((c) => c.text()).join(", ")})` : v.name);
      btn.onclick = () => this.send(literal());
      row.append(btn, ...fields);
      // The text box shows how the first event is written.
      if (v === inner.variants[0]) $("evtext").placeholder = literal();
      box.append(row);
    }
  }

  send(text) {
    try {
      const at = this.rt.x.tick();
      const printed = this.rt.sendEvent(text);
      $("evmsg").textContent = `${printed} sent at tick ${at}`;
      // Paused: apply it now so its effect shows.
      if (!this.playing) this.step();
    } catch (e) {
      $("evmsg").textContent = e.message;
    }
    this.update();
  }

  /// Swaps in a rebuilt cartridge and replays the active timeline's events up to the same
  /// tick, so editing code keeps your place in the world.
  reload(bytes) {
    const keep = this.info ? { tick: this.rt.x.tick(), events: this.rt.json("events"), playing: this.playing } : null;
    this.load(bytes);
    if (!keep) return;
    const skipped = [];
    for (const e of keep.events) {
      try {
        this.rt.call("seek", e.tick);
        this.rt.sendEvent(e.text);
      } catch (err) { skipped.push(`tick ${e.tick}: ${err.message}`); }
    }
    try { this.rt.call("seek", keep.tick); } catch (err) { this.fault(err.message); }
    this.logs = this.rt.json("logs", 0); this.logCount = this.logs.length;
    this.snap();
    this.update();
    this.setPlaying(keep.playing);
    $("evmsg").textContent = skipped.length ? `Some events no longer fit the new code:\n${skipped.join("\n")}` : "";
  }

  // ---- timelines ----

  fork() {
    const from = this.lines.active;
    try { this.rt.call("fork"); } catch (e) { $("evmsg").textContent = e.message; return; }
    this.compareWith = from;
    this.snap();
    this.update();
  }

  select(i) {
    try { this.rt.call("select_timeline", i); } catch (e) { this.fault(e.message); return; }
    if (this.compareWith === i) this.compareWith = null;
    this.logs = this.rt.json("logs", 0); this.logCount = this.logs.length;
    this.snap();
    this.update();
  }

  save() {
    let bytes;
    try { bytes = this.rt.save(); } catch (e) { $("evmsg").textContent = e.message; return; }
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([bytes], { type: "image/png" }));
    a.download = `${this.info.title.replace(/[^\w-]+/g, "-").toLowerCase()}-${letter(this.lines.active)}.png`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  }

  // ---- panels ----

  update() {
    this.lines = this.rt.json("timelines");
    const active = this.lines.timelines[this.lines.active];
    const t = this.rt.x.tick();
    const recorded = this.lines.active === 0 ? this.info.replayTicks : 0;
    this.maxTick = Math.max(active.maxTick, recorded, t);
    $("timeline").max = String(this.maxTick);
    $("timeline").value = String(t);
    $("tick").textContent = `${letter(this.lines.active)} · tick ${t}`;
    $("evtick").textContent = `· next tick ${t}`;

    const list = $("lines");
    list.innerHTML = "";
    for (const l of this.lines.timelines) {
      const li = document.createElement("li");
      const from = l.parent ? ` from ${letter(l.parent.timeline)} @ ${l.parent.tick}` : "";
      li.textContent = `${letter(l.id)}${from} · ${l.events} event(s) · up to ${l.maxTick}`;
      li.setAttribute("aria-current", String(l.id === this.lines.active));
      li.onclick = () => this.select(l.id);
      list.append(li);
    }
    const cmp = $("compare");
    cmp.innerHTML = "<option value=\"\">Compare with…</option>";
    for (const l of this.lines.timelines) {
      if (l.id === this.lines.active) continue;
      const o = document.createElement("option");
      o.value = String(l.id); o.textContent = `Compare with ${letter(l.id)}`;
      if (l.id === this.compareWith) o.selected = true;
      cmp.append(o);
    }
    $("legend").hidden = this.compareWith === null;

    const ev = $("evlist");
    ev.innerHTML = "";
    for (const e of this.rt.json("events")) {
      const li = document.createElement("li");
      li.textContent = `tick ${e.tick}: ${e.text}`;
      li.onclick = () => { this.setPlaying(false); this.seek(e.tick); };
      ev.append(li);
    }

    const panel = $("panel");
    panel.classList.remove("empty");
    if (this.tab === "output") {
      this.rt.call("output");
      panel.textContent = this.rt.text() || "No output yet.";
    } else if (this.tab === "log") {
      panel.textContent = this.logs.length ? this.logs.join("\n") : "Nothing logged yet.";
      panel.scrollTop = panel.scrollHeight;
    } else {
      const f = this.sources[this.file];
      panel.textContent = f ? f.text : "";
    }
  }

  files() {
    const box = $("files");
    box.innerHTML = "";
    this.sources.forEach((f, i) => {
      const b = document.createElement("button");
      b.textContent = f.path;
      b.setAttribute("aria-pressed", String(i === this.file));
      b.onclick = () => { this.file = i; this.files(); this.update(); };
      box.append(b);
    });
    box.hidden = this.tab !== "source";
  }

  // ---- drawing ----

  frame(ms) {
    requestAnimationFrame((t) => this.frame(t));
    const now = ms / 1000, dt = Math.min(0.25, (ms - this.last) / 1000);
    this.last = ms;
    if (!this.info) return;
    const tickLen = 1 / this.info.tickRate;
    if (this.playing) {
      this.acc += dt * this.speed;
      let steps = 0;
      while (this.acc >= tickLen && steps < MAX_STEPS_PER_FRAME) {
        if (!this.step()) break;
        this.acc -= tickLen; steps++;
      }
      if (steps === MAX_STEPS_PER_FRAME) this.acc = 0;
      if (steps) this.update();
    }
    if (this.info.view && this.cur) this.draw(now, this.playing ? Math.min(1, this.acc / tickLen) : 1);
  }

  /// Screen primitives for one mark. `tint` replaces its colours, for comparison ghosts.
  markPrims(m, p, proj, now, alpha, tint) {
    const out = [];
    const pulse = this.pulses.has(m.key) ? 1 + 0.35 * Math.max(0, 1 - (now - this.pulses.get(m.key)) / 0.3) : 1;
    const s = p[3] * pulse;
    const fill = tint ? tint.fill : m.fill, stroke = tint ? tint.stroke : m.stroke, glow = tint ? 0 : m.glow;
    const opacity = tint ? tint.opacity : m.opacity * alpha;
    const r = Math.max(0, m.p[0]) * s;
    if (m.shape === 4 && !tint) {
      const rect = this.sheet && this.sheet.rects[m.text];
      if (!rect) {
        // A name the sheet lacks: a magenta square, as in the reference renderer.
        out.push(prim(2, [[p[0] - 6, p[1] - 6], [p[0] + 6, p[1] - 6], [p[0] + 6, p[1] + 6], [p[0] - 6, p[1] + 6]], [1, 0, 1], 1, [0.08, 0, 0.08], 0));
        return out;
      }
      let dir = [1, 0];
      if (m.heading) {
        const tip = proj([m.at[0] + m.heading[0], m.at[1] + m.heading[1], m.at[2] + m.heading[2]]);
        if (tip) { const dx = tip[0] - p[0], dy = tip[1] - p[1], l = Math.hypot(dx, dy); if (l > 1e-9) dir = [dx / l, dy / l]; }
      }
      const k = Math.max(0, m.p[0]) * s;
      out.push(spritePrim(p[0], p[1], rect[2] * k / 2, rect[3] * k / 2, dir, rect, opacity));
    } else if (m.shape === 0 || m.shape === 4) out.push(prim(0, [p[0], p[1], r], fill, opacity, stroke, glow));
    else if (m.shape === 2) {
      let dir = [1, 0];
      if (m.heading) {
        const tip = proj([m.at[0] + m.heading[0], m.at[1] + m.heading[1], m.at[2] + m.heading[2]]);
        if (tip) { const dx = tip[0] - p[0], dy = tip[1] - p[1], l = Math.hypot(dx, dy); if (l > 1e-9) dir = [dx / l, dy / l]; }
      }
      const h = Math.max(0, m.p[1]) * s / 2;
      out.push(prim(1, [p[0] - dir[0] * h, p[1] - dir[1] * h, p[0] + dir[0] * h, p[1] + dir[1] * h, r], fill, opacity, stroke, glow));
    } else if (m.shape === 3) {
      const b = proj([m.p[0], m.p[1], m.p[2]]);
      if (b) out.push(prim(1, [p[0], p[1], b[0], b[1], Math.max(Math.max(0, m.p[3]) * s / 2, 0.5)], fill, opacity, stroke, glow));
    } else if (m.shape === 1) {
      const pts = [];
      for (const sx of [-1, 1]) for (const sy of [-1, 1]) for (const sz of [-1, 1]) {
        const q = proj([m.at[0] + sx * Math.max(0, m.p[0]) * pulse / 2, m.at[1] + sy * Math.max(0, m.p[1]) * pulse / 2, m.at[2] + sz * Math.max(0, m.p[2]) * pulse / 2]);
        if (q) pts.push([q[0], q[1]]);
      }
      if (pts.length === 8) { const h = hull(pts); if (h.length >= 3) out.push(prim(2, h, fill, opacity, stroke, glow)); }
    }
    return out;
  }

  draw(now, t) {
    const cur = this.cur, prev = this.prev;
    const cam = blendCamera(prev && prev.camera, cur.camera, t);
    const proj = projector(cam);
    const fadeIn = (k) => { const b = this.born.get(k); return b === undefined ? 1 : Math.min(1, (now - b) / FADE); };
    const list = [];
    for (const [k, m] of cur.marks) list.push({ m: blendMark(prev && prev.marks.get(k), m, t), alpha: fadeIn(k) });
    for (const [k, g] of this.gone) {
      const a = 1 - (now - g.t) / FADE;
      if (a <= 0) this.gone.delete(k); else list.push({ m: g.m, alpha: a });
    }
    const projected = [];
    for (const it of list) {
      const p = proj(it.m.at);
      if (p) projected.push({ ...it, p });
    }
    // Far to near like the reference renderer; ties by key hash (the player is not bit-exact).
    projected.sort((a, b) => b.p[2] - a.p[2] || a.m.key - b.m.key);
    const prims = [], glyphs = [];
    for (const { m, alpha, p } of projected) {
      if (m.shape === 5) glyphs.push({ text: m.text || "", x: p[0], y: p[1], px: Math.max(0, m.p[0]) * p[3], fill: m.fill, op: m.opacity * alpha });
      else prims.push(...this.markPrims(m, p, proj, now, alpha, null));
    }
    // Comparison: the other timeline as cyan ghosts, moved marks joined by magenta lines,
    // and marks that exist only here ringed in red.
    if (this.other) {
      const ghost = { fill: [0.37, 0.83, 0.91], stroke: [0.37, 0.83, 0.91], opacity: 0.28 };
      for (const [k, m] of this.other.marks) {
        const p = proj(m.at);
        if (!p) continue;
        prims.push(...this.markPrims(m, p, proj, now, 1, ghost));
        const mine = cur.marks.get(k);
        const q = mine && proj(mine.at);
        if (q && Math.hypot(q[0] - p[0], q[1] - p[1]) > 0.5) prims.push(prim(1, [p[0], p[1], q[0], q[1], 0.9], [1, 0.37, 0.64], 0.9, null, 0));
      }
      for (const [k, m] of cur.marks) {
        if (this.other.marks.has(k)) continue;
        const p = proj(m.at);
        if (!p) continue;
        const ring = prim(0, [p[0], p[1], Math.max(6, Math.max(0, m.p[0]) * p[3] + 4)], [0, 0, 0], 0, [1, 0.42, 0.42], 0);
        ring[35] = 0.9;
        prims.push(ring);
      }
    }
    // Effects: rings and particles, drawn last.
    this.rings = this.rings.filter((g) => now - g.t < 0.6);
    for (const g of this.rings) {
      const k = (now - g.t) / 0.6;
      const ring = prim(0, [g.x, g.y, 6 + 70 * k], g.color, 0, g.color, 0);
      ring[35] = 1 - k;
      prims.push(ring);
    }
    this.particles = this.particles.filter((q) => now - q.t < q.life);
    for (const q of this.particles) {
      const age = now - q.t, k = 1 - age / q.life;
      prims.push(prim(0, [q.x + q.vx * age, q.y + q.vy * age, 2.2], q.color, k, null, 1));
    }
    this.gl.draw(cur.background, prims);
    this.drawText(glyphs, cur.labels);
  }

  drawText(glyphs, labels) {
    const c = $("text"), ctx = this.text;
    const w = this.gl.canvas.width;
    if (c.width !== w) { c.width = w; c.height = w; }
    const k = w / SIZE;
    ctx.setTransform(k, 0, 0, k, 0, 0);
    ctx.clearRect(0, 0, SIZE, SIZE);
    ctx.textBaseline = "top";
    for (const g of glyphs) {
      ctx.font = `600 ${g.px}px ui-monospace, Consolas, monospace`;
      ctx.globalAlpha = g.op;
      ctx.fillStyle = `rgb(${g.fill.map((v) => Math.round(v * 255)).join(",")})`;
      ctx.textAlign = "center";
      ctx.fillText(g.text, g.x, g.y - g.px / 2);
    }
    ctx.globalAlpha = 1;
    const offsets = { TopLeft: 0, TopRight: 0, BottomLeft: 0, BottomRight: 0 };
    for (const l of labels) {
      const size = l.size, m = 14;
      ctx.font = `600 ${size}px ui-monospace, Consolas, monospace`;
      const right = l.corner.endsWith("Right"), bottom = l.corner.startsWith("Bottom");
      ctx.textAlign = right ? "right" : "left";
      const x = right ? SIZE - m : m;
      const y = bottom ? SIZE - m - size - offsets[l.corner] : m + offsets[l.corner];
      offsets[l.corner] += size + 6;
      ctx.fillStyle = "rgba(0,0,0,.6)"; ctx.fillText(l.text, x + 1, y + 1);
      ctx.fillStyle = "#e8f0ee"; ctx.fillText(l.text, x, y);
    }
  }
}

// ---------- page wiring ----------

async function main() {
  const { instance } = await WebAssembly.instantiate(b64(PIXEL_WASM), {});
  const player = new Player(new Runtime(instance));
  const open = (bytes) => {
    try { player.load(bytes); } catch (e) {
      $("drop").hidden = false;
      $("drop").querySelector("span").textContent = e.message.split("\n")[0];
    }
  };
  const readFile = async (file) => {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const img = $("cover"); img.src = URL.createObjectURL(file); img.hidden = false;
    open(bytes);
  };
  $("file").onchange = (e) => e.target.files[0] && readFile(e.target.files[0]);
  const stage = $("stage");
  stage.addEventListener("dragover", (e) => { e.preventDefault(); $("drop").classList.add("over"); });
  stage.addEventListener("dragleave", () => $("drop").classList.remove("over"));
  stage.addEventListener("drop", (e) => {
    e.preventDefault(); $("drop").classList.remove("over");
    if (e.dataTransfer.files[0]) { $("drop").hidden = false; readFile(e.dataTransfer.files[0]); }
  });
  const stepOnce = () => { player.setPlaying(false); if (player.step()) { player.prev = player.cur; player.update(); } };
  $("play").onclick = () => player.setPlaying(!player.playing);
  $("stepbtn").onclick = stepOnce;
  $("speed").onchange = (e) => { player.speed = Number(e.target.value); };
  $("timeline").oninput = (e) => { player.setPlaying(false); player.seek(Number(e.target.value)); };
  $("evform").onsubmit = (e) => { e.preventDefault(); if ($("evtext").value.trim()) player.send($("evtext").value); };
  $("fork").onclick = () => player.fork();
  $("save").onclick = () => player.save();
  $("compare").onchange = (e) => { player.compareWith = e.target.value === "" ? null : Number(e.target.value); player.snap(); player.update(); };
  document.querySelectorAll(".tabs button").forEach((b) => b.onclick = () => {
    document.querySelectorAll(".tabs button").forEach((x) => x.setAttribute("aria-selected", String(x === b)));
    player.tab = b.dataset.tab; $("files").hidden = player.tab !== "source"; player.update();
  });
  document.addEventListener("keydown", (e) => {
    // Text fields and menus keep their keys. On a button, Space would click it again (after
    // clicking an event button, Space would resend the event), so the shortcuts win there.
    if (!player.info || ["SELECT", "INPUT", "TEXTAREA"].includes(e.target.tagName)) return;
    if (e.code === "Space") { e.preventDefault(); if (!e.repeat) player.setPlaying(!player.playing); }
    if (e.code === "ArrowRight") { e.preventDefault(); stepOnce(); }
  });
  document.addEventListener("keyup", (e) => {
    if (e.code === "Space" && e.target.tagName === "BUTTON") e.preventDefault();
  });
  if (PIXEL_CART && !PIXEL_CART.startsWith("%%")) open(b64(PIXEL_CART));
  if (PIXEL_WATCH === "1") watch(player);
  const gallery = $("gallerydata").textContent.trim();
  if (gallery && !gallery.startsWith("%%")) shelf(player, JSON.parse(gallery));
}

/// Gallery mode (`pixel gallery`): a shelf of cartridges; each opens in the player.
function shelf(player, items) {
  const main = document.querySelector("main");
  const show = (on) => {
    $("gallery").hidden = !on;
    main.hidden = on;
    $("back").hidden = on;
    for (const id of ["author", "meta", "badge"]) $(id).hidden = on;
    if (on) {
      player.setPlaying(false);
      $("title").textContent = "PixelLang gallery";
      $("meta").textContent = "";
    }
  };
  const box = $("shelf");
  for (const item of items) {
    const b = document.createElement("button");
    b.className = "cart";
    const img = document.createElement("img");
    img.src = "data:image/png;base64," + item.cart;
    img.alt = `${item.title} cartridge`;
    const title = document.createElement("b");
    title.textContent = item.title;
    const by = document.createElement("span");
    by.textContent = item.author;
    b.append(img, title, by);
    b.onclick = () => { location.hash = String(items.indexOf(item) + 1); };
    b.play = () => {
      show(false);
      try { player.load(b64(item.cart)); } catch (e) { player.fault(e.message); }
      player.setPlaying(true);
      window.scrollTo(0, 0);
    };
    box.append(b);
  }
  $("back").onclick = () => { location.hash = ""; };
  const route = () => {
    const n = Number(location.hash.slice(1));
    const pick = Number.isInteger(n) && n >= 1 && n <= items.length ? box.children[n - 1] : null;
    if (pick) pick.play(); else show(true);
  };
  window.addEventListener("hashchange", route);
  route();
}

/// Live mode (`pixel play --watch`): rebuild on every save, keep the place in time.
function watch(player) {
  const status = $("meta");
  const fetchCart = async () => {
    const r = await fetch("/cart", { cache: "no-store" });
    if (!r.ok) {
      player.fault(`Build failed; still running the last version.\n\n${await r.text()}`, false);
      status.dataset.live = "error";
      return;
    }
    const bytes = new Uint8Array(await r.arrayBuffer());
    try {
      if (player.info) player.reload(bytes); else player.load(bytes);
      player.fault(null);
      $("badge").hidden = false;
      $("badge").textContent = `live · ${new Date().toLocaleTimeString()}`;
    } catch (e) { player.fault(e.message); }
  };
  fetchCart();
  const source = new EventSource("/events");
  source.onmessage = () => fetchCart();
  source.onerror = () => { $("badge").textContent = "live · disconnected"; };
}

main().catch((e) => { document.body.innerHTML = `<pre style="padding:20px;color:#ff8a8a">${e.message}</pre>`; });
