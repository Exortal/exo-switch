// The light round the window while Exo works. Its look is adapted from Frame Border from
// React Bits (David Haz, MIT + Commons Clause), rewritten in plain WebGL. Only strips along
// the edges are drawn, and nothing runs while Exo has nothing to do.
const EdgeLight = {
  FPS: 30,
  REACH: 84,
  LIFE: 2.2,
  time: 0, born: 0, pulses: [], swells: [], raf: 0, last: 0,

  /* False when this computer has no graphics card for it. The classic ring is shown then. */
  start() {
    if (EdgeLight.running) {
      if (!EdgeLight.raf && !calm.matches) EdgeLight.next();
      return true;
    }
    if (EdgeLight.failed || (!EdgeLight.gl && !EdgeLight.build())) return false;
    EdgeLight.running = true;
    EdgeLight.born = EdgeLight.time;
    EdgeLight.pulses = [];
    EdgeLight.last = 0;
    EdgeLight.size();
    EdgeLight.next();
    return true;
  },
  stop() {
    EdgeLight.running = false;
    cancelAnimationFrame(EdgeLight.raf);
    EdgeLight.raf = 0;
  },
  next() {
    if (EdgeLight.raf || !EdgeLight.running || document.hidden || EdgeLight.lost) return;
    if (calm.matches) { EdgeLight.draw(true); return; }
    EdgeLight.raf = requestAnimationFrame(EdgeLight.tick);
  },
  tick(now) {
    EdgeLight.raf = 0;
    if (calm.matches) { EdgeLight.next(); return; }
    const gap = 1000 / EdgeLight.FPS;
    // A little early still counts, or a 60 Hz screen would skip every second turn.
    if (!EdgeLight.last || now - EdgeLight.last >= gap - 4) {
      EdgeLight.time += EdgeLight.last ? Math.min((now - EdgeLight.last) / 1000, 0.1) : 0;
      EdgeLight.last = now;
      EdgeLight.draw(false);
    }
    EdgeLight.next();
  },
  /* A new request sends two lights from the top, which meet at the bottom. */
  pulse() {
    if (EdgeLight.running && !calm.matches) EdgeLight.pulses = [...EdgeLight.pulses, EdgeLight.time].slice(-4);
  },

  build() {
    const canvas = byId('winEdge'), gl = canvas.getContext('webgl2', { alpha: true, premultipliedAlpha: false, antialias: false, depth: false, powerPreference: 'low-power', failIfMajorPerformanceCaveat: true });
    if (gl?.isContextLost()) return false;
    EdgeLight.failed = true;
    if (!gl) return false;
    const program = gl.createProgram();
    for (const [type, text] of [[gl.VERTEX_SHADER, EDGE_VERTEX], [gl.FRAGMENT_SHADER, EDGE_LIGHT]]) {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, text);
      gl.compileShader(shader);
      gl.attachShader(program, shader);
      gl.deleteShader(shader);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return false;
    gl.useProgram(program);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    EdgeLight.at = Object.fromEntries(['uSize', 'uDpr', 'uHalf', 'uRadius', 'uPath', 'uReach', 'uDrift', 'uPhase', 'uA', 'uB', 'uIntro', 'uPulses', 'uIdle'].map((name) => [name, gl.getUniformLocation(program, name)]));
    EdgeLight.gl = gl;
    EdgeLight.failed = false;
    if (!EdgeLight.watched) {
      EdgeLight.watched = true;
      canvas.addEventListener('webglcontextlost', (e) => { e.preventDefault(); EdgeLight.lost = true; EdgeLight.gl = null; EdgeLight.stop(); });
      canvas.addEventListener('webglcontextrestored', () => { EdgeLight.lost = false; });
      addEventListener('resize', () => { if (EdgeLight.running) { EdgeLight.size(); if (!EdgeLight.raf) EdgeLight.next(); } }, { passive: true });
      document.addEventListener('visibilitychange', () => { EdgeLight.last = 0; if (EdgeLight.running && !EdgeLight.raf) EdgeLight.next(); });
      reduced.addEventListener('change', () => { EdgeLight.last = 0; EdgeLight.next(); });
    }
    return true;
  },

  size() {
    const { gl } = EdgeLight, W = Math.max(innerWidth, 2), H = Math.max(innerHeight, 2), dpr = Math.min(devicePixelRatio || 1, 2);
    Object.assign(gl.canvas, { width: Math.round(W * dpr), height: Math.round(H * dpr) });
    gl.viewport(0, 0, gl.canvas.width, gl.canvas.height);
    // Four strips, without overlap, so the middle of the window costs nothing.
    const deep = Math.min(EdgeLight.REACH * 1.6, W / 2, H / 2), x = 1 - 2 * deep / W, y = 1 - 2 * deep / H;
    const box = (a, b, c, d) => [a, b, c, b, a, d, a, d, c, b, c, d];
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([...box(-1, y, 1, 1), ...box(-1, -1, 1, -y), ...box(-1, -y, -x, y), ...box(x, -y, 1, y)]), gl.STATIC_DRAW);
    const rounded = document.body.classList.contains('framed') && !document.body.classList.contains('maxed');
    const round = Number(getComputedStyle(document.documentElement).getPropertyValue('--round'));
    const radius = rounded ? 8 * (Number.isFinite(round) ? round : 1) : 0;
    const halfX = W / 2 - 0.75, halfY = H / 2 - 0.75, reach = Math.min(EdgeLight.REACH, halfX / 2, halfY / 2);
    const bend = Math.min(Math.max(radius, 1.75 * reach), halfX, halfY), hx = halfX - bend, hy = halfY - bend;
    EdgeLight.around = 4 * (hx + hy) + 2 * Math.PI * bend;
    EdgeLight.top = hx / EdgeLight.around;
    const { at } = EdgeLight;
    gl.uniform2f(at.uSize, W, H);
    gl.uniform1f(at.uDpr, gl.canvas.width / W);
    gl.uniform2f(at.uHalf, halfX, halfY);
    gl.uniform1f(at.uRadius, radius);
    gl.uniform4f(at.uPath, hx, hy, bend, EdgeLight.around);
    gl.uniform1f(at.uReach, reach);
    EdgeLight.colors();
  },
  /* The glow colour, and a neighbour of it. */
  colors() {
    if (!EdgeLight.gl) return;
    const linear = Look.color(Look.state.glow, '#8b5cf6').slice(1).match(/../g).map((n) => parseInt(n, 16) / 255).map((n) => (n <= 0.04045 ? n / 12.92 : ((n + 0.055) / 1.055) ** 2.4));
    const cone = (a, b, c) => Math.cbrt(a * linear[0] + b * linear[1] + c * linear[2]);
    const l = cone(0.4122214708, 0.5363325363, 0.0514459929), m = cone(0.2119034982, 0.6806995451, 0.1073969566), s = cone(0.0883024619, 0.2817188376, 0.6299787005);
    const a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, b = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
    const light = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, strong = Math.hypot(a, b), hue = Math.atan2(b, a);
    EdgeLight.gl.uniform3f(EdgeLight.at.uA, light, strong, hue);
    EdgeLight.gl.uniform3f(EdgeLight.at.uB, Math.min(light + 0.1, 0.95), strong * 0.85, hue + 0.75);
    if (EdgeLight.running && !EdgeLight.raf) EdgeLight.next();
  },

  /* Soft lights that wander along the edge, each for a few seconds. */
  wander() {
    const now = EdgeLight.time;
    EdgeLight.swells = EdgeLight.swells.filter((s) => now - s.born < s.life);
    if (EdgeLight.swells.length < 3 && now >= (EdgeLight.due || 0)) {
      EdgeLight.swells = [...EdgeLight.swells, { at: Math.random(), rate: 0.7 + Math.random() * 0.6, born: now, life: 8 + Math.random() * 4 }];
      EdgeLight.due = now + 3;
    }
    return [0, 1, 2].flatMap((i) => {
      const s = EdgeLight.swells[i], age = s ? now - s.born : 0;
      return s ? [(s.at + age * s.rate * 0.012) % 1, Math.sin(Math.PI * age / s.life) ** 2] : [0, 0];
    });
  },
  draw(still) {
    const { gl, at, time, around } = EdgeLight;
    if (!gl) return;
    const step = (a, b, x) => { const t = Math.min(1, Math.max(0, (x - a) / (b - a))); return t * t * (3 - 2 * t); };
    const t = still ? 14 : time, drift = 34 * t, age = still ? 9 : time - EdgeLight.born, half = around / 2;
    gl.uniform4f(at.uDrift, drift % around, (1.6 * drift) % around, 0.09 * t, (1.3 * drift) % around);
    gl.uniform1f(at.uPhase, (t * Math.PI * 2 / 70) % (Math.PI * 2));
    // Drawn in from the top, in under a second, then the glow follows.
    gl.uniform4f(at.uIntro, EdgeLight.top, step(0, 0.8, age) * (half + 60), step(0.1, 1.1, age) * half * 1.7, still ? 0 : step(0, 0.08, age) * (1 - step(0.6, 1, age)) * 0.9);
    EdgeLight.pulses = EdgeLight.pulses.filter((born) => time - born < EdgeLight.LIFE);
    gl.uniform4fv(at.uPulses, [0, 1, 2, 3].flatMap((i) => {
      const old = time - EdgeLight.pulses[i], done = Math.min(old / 1.4, 1);
      return still || Number.isNaN(old) ? [0, 0, 0, 0] : [EdgeLight.top, 1 - (1 - done) ** 1.7, step(0, 0.05, old) * (1 - 0.3 * done) * (1 - step(1.4, 2.1, old)), 0.9 * step(1, 1.4, old) * (1 - step(1.4, EdgeLight.LIFE, old))];
    }));
    gl.uniform2fv(at.uIdle, still ? [0, 0, 0, 0, 0, 0] : EdgeLight.wander());
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.drawArrays(gl.TRIANGLES, 0, 24);
  },
};

const EDGE_VERTEX = `#version 300 es
layout(location = 0) in vec2 position;
void main() { gl_Position = vec4(position, 0.0, 1.0); }`;

const EDGE_LIGHT = `#version 300 es
precision highp float;
precision highp int;
uniform vec2 uSize, uHalf;
uniform float uDpr, uRadius, uReach, uPhase;
uniform vec4 uPath, uDrift, uIntro, uPulses[4];
uniform vec3 uA, uB;
uniform vec2 uIdle[3];
out vec4 color;
const float TAU = 6.28318530718, QUARTER = 1.57079632679, LINE = 1.5;

float spot(ivec2 c) {
  uvec2 q = uvec2(c) * uvec2(1597334673u, 3812015801u);
  return float((q.x ^ q.y) * 1597334673u) * (TAU / 4294967296.0);
}
/* Noise that closes on itself after going round the window once. */
float ribbon(vec2 p, int period) {
  vec2 i = floor(p), f = p - i, w = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  ivec2 c = ivec2(i);
  int x0 = (c.x + period * 64) % period, x1 = (x0 + 1) % period;
  float a = spot(ivec2(x0, c.y)), b = spot(ivec2(x1, c.y)), e = spot(ivec2(x0, c.y + 1)), g = spot(ivec2(x1, c.y + 1));
  float va = dot(vec2(cos(a), sin(a)), f), vb = dot(vec2(cos(b), sin(b)), f - vec2(1.0, 0.0));
  float ve = dot(vec2(cos(e), sin(e)), f - vec2(0.0, 1.0)), vg = dot(vec2(cos(g), sin(g)), f - vec2(1.0, 1.0));
  return mix(mix(va, vb, w.x), mix(ve, vg, w.x), w.y) * 1.414;
}
float roundBox(vec2 p, vec2 b, float r) {
  vec2 q = abs(p) - b + r;
  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}
/* How far along the edge a point is, clockwise from the top left. */
float along(vec2 p) {
  vec2 h = uPath.xy, q = abs(p) - h;
  float r = uPath.z, arc = QUARTER * r;
  if (q.x > 0.0 && q.y > 0.0) {
    float a = atan(q.y, q.x);
    if (p.x >= 0.0 && p.y >= 0.0) return 2.0 * h.x + (QUARTER - a) * r;
    if (p.x >= 0.0) return 2.0 * h.x + arc + 2.0 * h.y + a * r;
    if (p.y < 0.0) return 4.0 * h.x + 2.0 * arc + 2.0 * h.y + (QUARTER - a) * r;
    return 4.0 * h.x + 3.0 * arc + 4.0 * h.y + a * r;
  }
  if (q.y >= q.x) return p.y >= 0.0 ? p.x + h.x : 3.0 * h.x + 2.0 * arc + 2.0 * h.y - p.x;
  return p.x >= 0.0 ? 2.0 * h.x + arc + h.y - p.y : 4.0 * h.x + 3.0 * arc + 3.0 * h.y + p.y;
}
float apart(float s, float at) { return abs(mod(s - at * uPath.w + 0.5 * uPath.w, uPath.w) - 0.5 * uPath.w); }
float fall(float x, float reach) {
  float t = max(x, 0.0);
  return (0.4 * exp(-t / (0.07 * reach)) + 0.6 * exp(-t / (0.28 * reach))) * (1.0 - smoothstep(0.35 * reach, reach, t));
}
float both(vec2 edge, float reach) { float x = fall(edge.x, reach), y = fall(edge.y, reach); return x + y - x * y; }
vec3 shown(vec3 lch) {
  vec3 lab = vec3(lch.x, lch.y * cos(lch.z), lch.y * sin(lch.z));
  vec3 lms = mat3(1.0, 1.0, 1.0, 0.3963377774, -0.1055613458, -0.0894841775, 0.2158037573, -0.0638541728, -1.291485548) * lab;
  vec3 c = clamp(mat3(4.0767416621, -1.2684380046, -0.0041960863, -3.3077115913, 2.6097574011, -0.7034186147, 0.2309699292, -0.3413193965, 1.707614701) * (lms * lms * lms), 0.0, 1.0);
  c = mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(0.0031308, c));
  return c / max(max(c.r, max(c.g, c.b)), 0.45);
}
void main() {
  vec2 p = gl_FragCoord.xy / uDpr - 0.5 * uSize;
  float fw = 1.0 / uDpr, d = roundBox(p, uHalf, uRadius), around = uPath.w, halfway = 0.5 * around, s = along(p);
  int cells = max(2, int(around / 600.0 + 0.5)), grains = max(3, int(around / (1.3 * uReach) + 0.5));
  float n = ribbon(vec2((s - uDrift.x) / around * float(cells), uDrift.z), cells);
  n = (n + 0.45 * ribbon(vec2((s - uDrift.y) / around * float(cells * 2) + 3.0, uDrift.z * 1.7 + 11.0), cells * 2)) / 1.45;
  float v = smoothstep(-0.55, 0.55, n) * 2.0 - 1.0;
  float deep = max(-roundBox(p, uHalf, uPath.z), 0.0);
  float tex = ribbon(vec2(s - uDrift.w, deep * 2.4) / around * float(grains) + vec2(0.0, uDrift.z * 0.8), grains);

  float from = apart(s, uIntro.x);
  float drawn = 1.0 - smoothstep(uIntro.y - 4.0, uIntro.y + 4.0, from);
  float reveal = 1.0 - smoothstep(uIntro.z - 0.6 * halfway, uIntro.z, from);
  float swell = 0.0, wide = 0.022 * around;
  for (int i = 0; i < 3; i++) {
    float gap = apart(s, uIdle[i].x);
    swell += uIdle[i].y * exp(-gap * gap / (2.0 * wide * wide));
  }
  swell = min(swell, 1.5) * reveal;

  float headW = 17.0, pulseLine = 0.0, pulseGlow = 0.0;
  for (int i = 0; i < 4; i++) {
    vec4 pulse = uPulses[i];
    if (pulse.z + pulse.w <= 0.0) continue;
    float gap = apart(s, pulse.x), delta = gap - pulse.y * halfway, meet = halfway - gap;
    float tail = exp(min(delta, 0.0) / (0.16 * halfway)) * (1.0 - smoothstep(-headW, headW, delta));
    pulseLine += pulse.z * (exp(-delta * delta / (headW * headW)) + 0.55 * tail);
    pulseGlow += pulse.z * (0.9 * exp(-delta * delta / (25.0 * headW * headW)) + 0.35 * tail) + pulse.w * exp(-meet * meet / (0.0036 * around * around));
  }
  float lead = from - uIntro.y;
  pulseLine += uIntro.w * exp(-lead * lead / (headW * headW));
  pulseGlow += uIntro.w * 0.7 * exp(-lead * lead / (25.0 * headW * headW));

  float inner = max(-d - 0.5 * LINE, 0.0), amp = 1.0 + 0.24 * v;
  float grain = max(1.0 + 0.6 * tex * (0.45 + 0.55 * smoothstep(0.0, 0.4 * uReach, inner)), 0.0);
  float reach = uReach * (1.0 + 0.15 * v) * (1.0 + 0.09 * tex) * (1.0 + 0.2 * min(swell, 1.0));
  float line = clamp((0.5 * LINE - abs(d)) / fw + 0.5, 0.0, 1.0);
  float off = max(abs(d) - 0.5 * LINE, 0.0), halo = exp(-off / 3.3) * (1.0 - smoothstep(13.0, 33.0, off));
  vec2 edge = uHalf - 0.5 * LINE - abs(p);
  float inside = clamp(-d / fw + 0.5, 0.0, 1.0);

  float lineLight = line * ((1.25 * amp + 0.9 * swell) * drawn + 2.2 * pulseLine) + halo * ((0.25 * amp + 0.3 * swell) * drawn + 0.7 * pulseLine);
  float glowLight = inside * (both(edge, reach) * 0.3 * (max(1.0 + 0.6 * v, 0.0) + 0.8 * swell) * grain * reveal + both(edge, reach * 0.32) * pulseGlow);
  vec3 lch = mix(uA, uB, 0.5 + 0.5 * cos(TAU * s / around - uPhase + 0.54 * v));
  vec3 light = 1.0 - exp(-1.5 * (shown(lch) * lineLight + shown(vec3(lch.x * 0.86, lch.y * 1.3 + 0.02, lch.z)) * glowLight));
  float alpha = max(light.r, max(light.g, light.b));
  if (alpha < 0.002) { color = vec4(0.0); return; }
  // A touch of noise, or the soft glow would show bands.
  float dust = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
  color = clamp(vec4(light * 0.96 / alpha + 0.04 + (dust - 0.5) / 255.0, alpha + (fract(dust + 0.618034) - 0.5) / 255.0), 0.0, 1.0);
}`;
