#!/usr/bin/env node
// Deterministic headless render of tools/promo/scene.html.
// Zero npm dependencies: drives headless Chrome over the DevTools protocol
// (Node >= 22 global WebSocket/fetch), screenshots seek(i/30) for every frame,
// then encodes with ffmpeg. Never opens a visible window.
//
//   node tools/promo/render.js                    # all 1020 frames + MP4 + poster
//   node tools/promo/render.js --stills 2,6.5,15  # just PNG stills (for review)
//   node tools/promo/render.js --out D:\dir       # output dir (default E:\cargo-target\promo)
'use strict';
const { spawn, spawnSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { pathToFileURL } = require('url');

const args = process.argv.slice(2);
const opt = (k, d) => { const i = args.indexOf(k); return i >= 0 ? args[i + 1] : d; };
const OUT = path.resolve(opt('--out', 'E:\\cargo-target\\promo'));
const CHROME = opt('--chrome', 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe');
const STILLS = opt('--stills', null);
const POSTER_T = parseFloat(opt('--poster', '15.0'));
const FPS = 30, DURATION = 34, FRAMES = FPS * DURATION; // 1020
const W = 1920, H = 1080;
const SCENE = pathToFileURL(path.join(__dirname, 'scene.html')).href;

const sleep = ms => new Promise(r => setTimeout(r, ms));

async function launch() {
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'manul-promo-'));
  const proc = spawn(CHROME, [
    '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
    `--window-size=${W},${H}`, '--force-device-scale-factor=1', '--hide-scrollbars',
    '--allow-file-access-from-files', '--disable-gpu', '--font-render-hinting=none',
    '--no-first-run', '--no-default-browser-check', '--disable-extensions', 'about:blank',
  ], { stdio: 'ignore' });
  const portFile = path.join(profile, 'DevToolsActivePort');
  let port = '';
  for (let i = 0; i < 200 && !port; i++) {
    try { port = fs.readFileSync(portFile, 'utf8').split('\n')[0].trim(); } catch { /* not written yet or locked */ }
    if (!port) await sleep(50);
  }
  if (!port) throw new Error('Chrome did not report a DevTools port');
  const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
  const page = targets.find(t => t.type === 'page');
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  let id = 0; const pending = new Map();
  ws.onmessage = ev => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) { const { res, rej } = pending.get(m.id); pending.delete(m.id); m.error ? rej(new Error(m.error.message)) : res(m.result); }
  };
  const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pending.set(i, { res, rej }); ws.send(JSON.stringify({ id: i, method, params })); });
  const close = () => new Promise(res => {
    try { ws.close(); } catch {}
    proc.once('exit', () => { setTimeout(() => { try { fs.rmSync(profile, { recursive: true, force: true }); } catch {} res(); }, 500); });
    proc.kill();
  });
  return { send, close };
}

async function evaluate(send, expr) {
  const r = await send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
  return r.result.value;
}

async function shot(send, t, file) {
  // seek, then wait two frames so style/layout/paint reflect the new state
  await evaluate(send, `(seek(${t}), new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(1)))))`);
  const { data } = await send('Page.captureScreenshot', { format: 'png', clip: { x: 0, y: 0, width: W, height: H, scale: 1 }, captureBeyondViewport: false });
  fs.writeFileSync(file, Buffer.from(data, 'base64'));
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const { send, close } = await launch();
  try {
    await send('Page.enable');
    await send('Emulation.setDeviceMetricsOverride', { width: W, height: H, deviceScaleFactor: 1, mobile: false });
    await send('Page.navigate', { url: SCENE });
    for (let i = 0; i < 100; i++) { if (await evaluate(send, 'document.readyState === "complete" && !!window.ready').catch(() => false)) break; await sleep(100); }
    await evaluate(send, 'window.ready');

    if (STILLS) {
      const dir = path.join(OUT, 'stills'); fs.mkdirSync(dir, { recursive: true });
      for (const s of STILLS.split(',')) { const f = path.join(dir, `t${parseFloat(s).toFixed(2)}.png`); await shot(send, parseFloat(s), f); console.log(f); }
      return;
    }

    const dir = path.join(OUT, 'frames');
    fs.rmSync(dir, { recursive: true, force: true }); fs.mkdirSync(dir, { recursive: true });
    const t0 = Date.now();
    for (let i = 0; i < FRAMES; i++) {
      await shot(send, i / FPS, path.join(dir, `f${String(i).padStart(4, '0')}.png`));
      if (i % 60 === 0) process.stdout.write(`frame ${i}/${FRAMES} (${((Date.now() - t0) / 1000).toFixed(0)}s)\n`);
    }
    await shot(send, POSTER_T, path.join(OUT, 'poster.png'));
  } finally { await close(); }

  const mp4 = path.join(OUT, 'manul-promo-silent.mp4');
  const r = spawnSync('ffmpeg', ['-y', '-hide_banner', '-loglevel', 'error',
    '-framerate', String(FPS), '-i', path.join(OUT, 'frames', 'f%04d.png'),
    '-frames:v', String(FRAMES), '-an',
    '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-crf', opt('--crf', '23'), '-preset', 'slow',
    '-r', String(FPS), '-movflags', '+faststart', mp4], { stdio: 'inherit' });
  if (r.status !== 0) { console.error('ffmpeg failed'); process.exit(1); }
  console.log(`wrote ${mp4} (${(fs.statSync(mp4).size / 1048576).toFixed(2)} MiB)`);
})().catch(e => { console.error(e); process.exit(1); });
