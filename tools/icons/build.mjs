// Builds assets/manul.ico and assets/manul-private.ico (PNG-compressed entries).
// Sizes 16/24 from src/*-16, 32 from src/*-32, 48+ from the masters.
// Usage: node tools/icons/build.mjs   (resvg is installed outside the repo, see render-sheet.mjs)
// The square masters/src icons have a transparent background: the cat paths sit in a
// `scale(1.12)` group about (256, 341) inside a 640x640 viewBox ("-64 21 640 640"),
// leaving ~5% transparent padding at the sides and more above/below (square canvas).
import fs from 'node:fs';
import path from 'node:path';
import { execSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const NM = 'E:/cargo-target-w1/node-resvg';
fs.mkdirSync(NM, { recursive: true });
if (!fs.existsSync(path.join(NM, 'node_modules', '@resvg', 'resvg-js'))) {
  execSync('npm i --no-save --no-package-lock --no-audit --no-fund @resvg/resvg-js@2.6.2', { cwd: NM, stdio: 'inherit' });
}
const { Resvg } = createRequire(path.join(NM, 'x.js'))('@resvg/resvg-js');
const SIZES = [16, 24, 32, 48, 64, 128, 256];
const png = (file, z) => new Resvg(fs.readFileSync(path.join(repo, 'assets', file), 'utf8'), { fitTo: { mode: 'width', value: z } }).render().asPng();

function ico(base) {
  const imgs = SIZES.map((z) => png(z <= 24 ? `src/${base}-16.svg` : z === 32 ? `src/${base}-32.svg` : `${base}.svg`, z));
  const head = Buffer.alloc(6 + 16 * imgs.length);
  head.writeUInt16LE(1, 2); head.writeUInt16LE(imgs.length, 4);
  let off = head.length;
  imgs.forEach((b, i) => {
    const z = SIZES[i], o = 6 + 16 * i;
    head[o] = z === 256 ? 0 : z; head[o + 1] = z === 256 ? 0 : z;
    head.writeUInt16LE(1, o + 4); head.writeUInt16LE(32, o + 6);
    head.writeUInt32LE(b.length, o + 8); head.writeUInt32LE(off, o + 12);
    off += b.length;
  });
  return Buffer.concat([head, ...imgs]);
}
for (const base of ['manul', 'manul-private']) {
  const out = path.join(repo, 'assets', `${base}.ico`);
  fs.writeFileSync(out, ico(base));
  console.log(base + '.ico', listIco(out).join(','));
}
export function listIco(file) {
  const b = fs.readFileSync(file), n = b.readUInt16LE(4), s = [];
  for (let i = 0; i < n; i++) s.push(b[6 + 16 * i] || 256);
  return s;
}
