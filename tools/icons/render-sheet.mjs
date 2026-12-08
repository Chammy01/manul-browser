// Renders the Manul SVG masters into a contact sheet + comparison PNGs (outside the repo).
// Usage: node tools/icons/render-sheet.mjs   (installs @resvg/resvg-js@2.6.2 into the out dir on first run)
import fs from 'node:fs';
import path from 'node:path';
import { execSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const OUT = 'E:\\cargo-target-w1';
const NM = path.join(OUT, 'node-resvg');
fs.mkdirSync(NM, { recursive: true });
if (!fs.existsSync(path.join(NM, 'node_modules', '@resvg', 'resvg-js'))) {
  execSync('npm i --no-save --no-package-lock --no-audit --no-fund @resvg/resvg-js@2.6.2', { cwd: NM, stdio: 'inherit' });
}
const { Resvg } = createRequire(path.join(NM, 'x.js'))('@resvg/resvg-js');

const A = (p) => path.join(repo, 'assets', p);
const render = (svgText, width) =>
  new Resvg(svgText, { fitTo: { mode: 'width', value: width }, font: { loadSystemFonts: true } }).render().asPng();
const rd = (p) => fs.readFileSync(p, 'utf8');
const b64 = (buf) => buf.toString('base64');

const SIZES = [16, 24, 32, 48, 64, 128, 256, 512];
const ROWS = [
  { name: 'manul.svg', file: 'manul.svg', optical: { 16: 'src/manul-16.svg', 24: 'src/manul-16.svg', 32: 'src/manul-32.svg' } },
  { name: 'manul-private.svg', file: 'manul-private.svg', optical: { 16: 'src/manul-private-16.svg', 24: 'src/manul-private-16.svg', 32: 'src/manul-private-32.svg' } },
  { name: 'manul-toolbar.svg', file: 'manul-toolbar.svg', optical: {} },
  { name: 'manul-mark.svg', file: 'manul-mark.svg', wide: true, optical: { 16: 'src/manul-mark-16.svg', 24: 'src/manul-mark-16.svg' } },
  { name: 'manul-mark-private.svg', file: 'manul-mark-private.svg', wide: true, optical: { 16: 'src/manul-mark-private-16.svg', 24: 'src/manul-mark-private-16.svg' } },
  { name: 'src/manul-16.svg', file: 'src/manul-16.svg', optical: {} },
  { name: 'src/manul-private-16.svg', file: 'src/manul-private-16.svg', optical: {} },
  { name: 'src/manul-32.svg', file: 'src/manul-32.svg', optical: {} },
  { name: 'src/manul-private-32.svg', file: 'src/manul-private-32.svg', optical: {} },
];

// contact sheet (composed as an SVG with embedded PNG renders, then rasterised)
const PAD = 24, LABEL = 22, ROWH = 512 + LABEL + PAD, ICOROW = 256 + LABEL + PAD + 40;
const W = PAD + SIZES.reduce((s, z) => s + z + PAD, 0) + 200;
const H = ROWS.length * ROWH + PAD + 2 * ICOROW;
let body = `<rect width="${W}" height="${H}" fill="#0f0e12"/>`;
ROWS.forEach((r, i) => {
  const y = PAD + i * ROWH;
  body += `<text x="${PAD}" y="${y + 14}" font-family="Inter, Segoe UI, sans-serif" font-size="14" fill="#dddddd">${r.name}</text>`;
  let x = PAD;
  for (const z of SIZES) {
    const src = r.optical[z] ?? r.file;
    const png = render(rd(A(src)), z);
    const hh = r.wide ? Math.round(z * 344 / 512) : z;
    body += `<image x="${x}" y="${y + LABEL}" width="${z}" height="${hh}" href="data:image/png;base64,${b64(png)}"/>`;
    body += `<text x="${x}" y="${y + LABEL + hh + 14}" font-family="Inter, Segoe UI, sans-serif" font-size="11" fill="#828286">${z}${r.optical[z] ? ' *' : ''}</text>`;
    x += z + PAD;
  }
});
// ICO entries (decoded straight from the PNG payloads)
['manul.ico', 'manul-private.ico'].forEach((n, i) => {
  const b = fs.readFileSync(A(n)), cnt = b.readUInt16LE(4), y = PAD + ROWS.length * ROWH + i * ICOROW;
  body += `<text x="${PAD}" y="${y + 14}" font-family="Inter, Segoe UI, sans-serif" font-size="14" fill="#dddddd">${n}</text>`;
  let x = PAD;
  for (let k = 0; k < cnt; k++) {
    const z = b[6 + 16 * k] || 256, len = b.readUInt32LE(6 + 16 * k + 8), off = b.readUInt32LE(6 + 16 * k + 12);
    body += `<image x="${x}" y="${y + LABEL}" width="${z}" height="${z}" href="data:image/png;base64,${b64(b.subarray(off, off + len))}"/>`;
    body += `<text x="${x}" y="${y + LABEL + z + 14}" font-family="Inter, Segoe UI, sans-serif" font-size="11" fill="#828286">${z}</text>`;
    x += z + PAD;
  }
});
const sheet = `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}" viewBox="0 0 ${W} ${H}">${body}</svg>`;
fs.writeFileSync(path.join(OUT, 'manul-sheet.png'), render(sheet, W));

// comparison vs the reference JPGs at 512
const REF = path.join(repo, 'reference', 'manul-brand');
for (const [svg, jpg, tag] of [['manul.svg', 'manul-noir-primary.jpg', 'primary'], ['manul-private.svg', 'manul-noir-private.jpg', 'private']]) {
  const mine = b64(render(rd(A(svg)), 512));
  const ref = b64(fs.readFileSync(path.join(REF, jpg)));
  const mk = (inner, w) => `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="512" viewBox="0 0 ${w} 512">${inner}</svg>`;
  const side = mk(`<image x="0" y="0" width="512" height="512" href="data:image/jpeg;base64,${ref}"/><image x="512" y="0" width="512" height="512" href="data:image/png;base64,${mine}"/>`, 1024);
  fs.writeFileSync(path.join(OUT, `manul-compare-${tag}.png`), render(side, 1024));
  const overlay = mk(`<image width="512" height="512" href="data:image/jpeg;base64,${ref}"/><image width="512" height="512" opacity="0.5" href="data:image/png;base64,${mine}"/>`, 512);
  fs.writeFileSync(path.join(OUT, `manul-overlay-${tag}.png`), render(overlay, 512));
}
console.log('wrote', OUT);
