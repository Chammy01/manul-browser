#!/usr/bin/env node
// Synthesizes the promo's UI sound-effects bed: 48 kHz stereo 16-bit WAV, exactly 34.0 s,
// peak-normalized to -18 dBFS so it sits under a voiceover. Pure Node, no dependencies,
// seeded noise -> byte-identical output on every run.
//
//   node tools/promo/sfx.js [out.wav]      (default E:\cargo-target\promo\sfx.wav)
//
// Event times mirror the timeline in scene.html; keep them in sync if you retime a scene.
'use strict';
const fs = require('fs');
const path = require('path');

const SR = 48000, DURATION = 34, N = SR * DURATION;
const PEAK_DBFS = -18;
const OUT = path.resolve(process.argv[2] || 'E:\\cargo-target\\promo\\sfx.wav');
const L = new Float64Array(N), R = new Float64Array(N);

let seed = 0x5eed1234;
const rnd = () => { seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0; return seed / 4294967296 * 2 - 1; };

function add(t0, len, fn, pan = 0) {            // pan -1..1, equal-power
  const s0 = Math.round(t0 * SR), n = Math.round(len * SR);
  const gl = Math.cos((pan + 1) * Math.PI / 4), gr = Math.sin((pan + 1) * Math.PI / 4);
  for (let i = 0; i < n; i++) {
    const k = s0 + i; if (k < 0 || k >= N) continue;
    const v = fn(i / SR, i / n);
    L[k] += v * gl; R[k] += v * gr;
  }
}

// Soft whoosh: noise through a swept state-variable bandpass, hann envelope, pan drifts L->R.
function whoosh(tCenter, { len = 0.75, f0 = 350, f1 = 2200, amp = 1.0 } = {}) {
  const t0 = tCenter - len * 0.6;
  let lp = 0, bp = 0;
  const s0 = Math.round(t0 * SR), n = Math.round(len * SR);
  for (let i = 0; i < n; i++) {
    const p = i / n, k = s0 + i; if (k < 0 || k >= N) continue;
    const fc = f0 * Math.pow(f1 / f0, Math.sin(p * Math.PI / 2));
    const f = 2 * Math.sin(Math.PI * fc / SR), q = 0.55;
    const x = rnd();
    lp += f * bp; const hp = x - lp - q * bp; bp += f * hp;
    const env = Math.pow(Math.sin(Math.PI * Math.pow(p, 0.8)), 2);
    const v = bp * env * 0.9 * amp;
    const pan = -0.5 + p;
    L[k] += v * Math.cos((pan + 1) * Math.PI / 4); R[k] += v * Math.sin((pan + 1) * Math.PI / 4);
  }
}
// Click: short pitched blip + tiny noise transient.
function click(t, { f = 2000, amp = 0.55, decay = 0.022, pan = 0 } = {}) {
  add(t, 0.09, (s) => amp * (Math.sin(2 * Math.PI * f * s) * Math.exp(-s / decay) + 0.35 * rnd() * Math.exp(-s / 0.003)), pan);
}
// Tick: quieter, higher, shorter.
const tick = (t, amp = 0.22, pan = 0) => click(t, { f: 3100, amp, decay: 0.009, pan });
// Chime: a few sine partials with soft attack and long exponential decay.
function chime(t, freqs, { amp = 0.28, decay = 0.9, len = 2.2, pan = 0 } = {}) {
  add(t, len, (s) => {
    const a = Math.min(1, s / 0.012);
    let v = 0; freqs.forEach((f, j) => { v += Math.sin(2 * Math.PI * f * s) * Math.exp(-s / (decay / (1 + j * 0.6))) / (1 + j); });
    return amp * a * v;
  }, pan);
}
// Pop: descending sine sweep (element removed).
function pop(t, { f0 = 900, f1 = 380, len = 0.16, amp = 0.4 } = {}) {
  let ph = 0;
  add(t, len, (s, p) => { const f = f0 * Math.pow(f1 / f0, p); ph += 2 * Math.PI * f / SR; return amp * Math.sin(ph) * Math.sin(Math.PI * p) * Math.exp(-p * 2); });
}

// ---------------- timeline ----------------
// 0-4 intro: soft bloom under the logo
chime(0.2, [220, 330, 440], { amp: 0.22, decay: 1.4, len: 3.0 });
// scene transitions
[4, 9, 16, 21, 26, 30].forEach(b => whoosh(b));
// 4-9 chrome assembles: tabs land, URL types, callouts
[4.55, 4.64, 4.73].forEach((t, i) => tick(t, 0.18, -0.3 + i * 0.3));
for (let c = 0; c < 14; c++) tick(5.25 + (c + 1) * (0.55 / 14), 0.09, 0.2);
click(6.05, { f: 1500, amp: 0.25 }); click(6.55, { f: 1300, amp: 0.25 });
// 9-16 RAM bars: click as each pair starts growing, tick as each delta chip lands
[9.75, 10.55, 11.35].forEach(t => { click(t, { f: 1700, amp: 0.45, pan: -0.15 }); click(t + 0.14, { f: 1400, amp: 0.3, pan: 0.15 }); tick(t + 1.0, 0.2); });
// 16-21 Shields: gentle ticks on the ads counter (inverse of quart-out) and on each list row
for (let k = 1; k <= 23; k++) tick(16.9 + 2.8 * (1 - Math.pow(1 - k / 23, 0.25)), 0.11, -0.2);
for (let i = 0; i < 5; i++) tick(17.2 + i * 0.42, 0.2, 0.35);
// 21-26 Zapper: keycap press, click on banner, element removed, toast
click(21.95, { f: 1100, amp: 0.45, decay: 0.03 });
click(23.5, { f: 1900, amp: 0.7, decay: 0.025 });
pop(23.6, { amp: 0.8 });
chime(24.1, [880, 1320], { amp: 0.16, decay: 0.35, len: 1.0 });
// 26-30 tabs: tabs land, drag pick-up and drop, private strip
for (let i = 0; i < 5; i++) tick(26.4 + i * 0.09, 0.14, -0.4 + i * 0.2);
click(27.5, { f: 1200, amp: 0.3 }); click(28.3, { f: 1600, amp: 0.35 });
whoosh(28.6, { len: 0.5, f0: 500, f1: 1800, amp: 0.5 });
// 30-34 outro: resolving chime, fully decayed before the end
chime(30.2, [329.6, 493.9, 659.3], { amp: 0.26, decay: 1.1, len: 3.4 });

// ---------------- normalize + fade guard + write ----------------
let peak = 0; for (let i = 0; i < N; i++) peak = Math.max(peak, Math.abs(L[i]), Math.abs(R[i]));
const g = Math.pow(10, PEAK_DBFS / 20) / peak;
const buf = Buffer.alloc(44 + N * 4);
buf.write('RIFF', 0); buf.writeUInt32LE(36 + N * 4, 4); buf.write('WAVE', 8);
buf.write('fmt ', 12); buf.writeUInt32LE(16, 16); buf.writeUInt16LE(1, 20); buf.writeUInt16LE(2, 22);
buf.writeUInt32LE(SR, 24); buf.writeUInt32LE(SR * 4, 28); buf.writeUInt16LE(4, 32); buf.writeUInt16LE(16, 34);
buf.write('data', 36); buf.writeUInt32LE(N * 4, 40);
for (let i = 0; i < N; i++) {
  const fade = Math.min(1, i / (0.01 * SR), (N - 1 - i) / (0.05 * SR));
  buf.writeInt16LE(Math.round(L[i] * g * fade * 32767), 44 + i * 4);
  buf.writeInt16LE(Math.round(R[i] * g * fade * 32767), 46 + i * 4);
}
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, buf);
console.log(`wrote ${OUT} (${DURATION}s, ${SR} Hz stereo, peak ${PEAK_DBFS} dBFS)`);
