import { readFileSync, writeFileSync, readdirSync } from 'node:fs';
import { inflateSync, deflateSync } from 'node:zlib';
import { Resvg } from '@resvg/resvg-js';

const [flagsDir, codesFile, outPng] = process.argv.slice(2);
const TILE = 64, COLS = 16, SS = 3, SIZE = TILE * SS;
const RADIUS = 8; // at 64px tile scale

// --- codes in atlas order, parsed from flags_gen.rs FLAG_CODES ---
const gen = readFileSync(codesFile, 'utf8');
const m = gen.match(/FLAG_CODES[^=]*=\s*\[([\s\S]*?)\];/);
const codes = [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
console.log(`codes=${codes.length}`);

// --- minimal PNG decode (8-bit RGBA/RGB) ---
function decodePng(buf) {
  let off = 8, ihdr = null; const idat = [];
  while (off < buf.length) {
    const len = buf.readUInt32BE(off);
    const type = buf.toString('latin1', off + 4, off + 8);
    const data = buf.subarray(off + 8, off + 8 + len);
    if (type === 'IHDR') ihdr = data;
    else if (type === 'IDAT') idat.push(data);
    else if (type === 'IEND') break;
    off += 12 + len;
  }
  const w = ihdr.readUInt32BE(0), h = ihdr.readUInt32BE(4);
  const colorType = ihdr[9];
  const channels = { 6: 4, 2: 3, 4: 2, 0: 1 }[colorType];
  const raw = inflateSync(Buffer.concat(idat));
  const stride = w * channels;
  const px = Buffer.alloc(w * h * 4);
  let prev = Buffer.alloc(stride);
  const rowBuf = Buffer.alloc(stride);
  for (let y = 0; y < h; y++) {
    const filter = raw[y * (stride + 1)];
    const src = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let x = 0; x < stride; x++) {
      const a = x >= channels ? rowBuf[x - channels] : 0;
      const b = prev[x];
      const c = x >= channels ? prev[x - channels] : 0;
      let v = src[x];
      if (filter === 1) v = (v + a) & 0xff;
      else if (filter === 2) v = (v + b) & 0xff;
      else if (filter === 3) v = (v + ((a + b) >> 1)) & 0xff;
      else if (filter === 4) {
        const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
        v = (v + (pa <= pb && pa <= pc ? a : pb <= pc ? b : c)) & 0xff;
      }
      rowBuf[x] = v;
    }
    for (let x = 0; x < w; x++) {
      const s = x * channels, d = (y * w + x) * 4;
      px[d] = rowBuf[s]; px[d + 1] = rowBuf[s + 1]; px[d + 2] = rowBuf[s + 2];
      px[d + 3] = channels === 4 ? rowBuf[s + 3] : 255;
    }
    prev = Buffer.from(rowBuf);
  }
  return { w, h, px };
}

// --- minimal PNG encode (RGBA8) ---
const crcTable = [];
for (let n = 0; n < 256; n++) {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  crcTable[n] = c >>> 0;
}
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4); len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type, 'latin1'), data]);
  const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}
function encodePng(w, h, px) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8; ihdr[9] = 6;
  const stride = w * 4;
  const raw = Buffer.alloc((stride + 1) * h);
  for (let y = 0; y < h; y++) {
    raw[y * (stride + 1)] = 0;
    px.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(raw, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

// --- rounded-rect alpha (0..1), 1px AA band ---
function roundedAlpha(x, y) {
  const r = RADIUS;
  const cx = Math.min(Math.max(x, r), TILE - 1 - r);
  const cy = Math.min(Math.max(y, r), TILE - 1 - r);
  const dx = x - cx, dy = y - cy;
  const d = Math.sqrt(dx * dx + dy * dy);
  if (d <= r - 0.5) return 1;
  if (d >= r + 0.5) return 0;
  return r + 0.5 - d;
}

// --- bake ---
const rows = Math.ceil(codes.length / COLS);
const atlas = Buffer.alloc(COLS * TILE * rows * TILE * 4);
let failures = 0;
codes.forEach((code, idx) => {
  const svgPath = `${flagsDir}/${code}.svg`;
  let svg;
  try {
    svg = readFileSync(svgPath);
  } catch {
    console.log(`missing ${code}.svg`);
    failures++;
    return;
  }
  // Strip the legacy circular mask/clip baked into the source SVGs; the
  // atlas shaping is the rounded-rect alpha applied below.
  const cleaned = svg
    .toString('utf8')
    .replace(/<mask[\s\S]*?<\/mask>/g, '')
    .replace(/<clipPath[\s\S]*?<\/clipPath>/g, '')
    .replace(/\s(?:mask|clip-path)="[^"]*"/g, '');
  const renderer = new Resvg(cleaned, { fitTo: { mode: 'value', width: SIZE, height: SIZE } });
  const png = renderer.render().asPng();
  const { w, h, px } = decodePng(png);
  const col = idx % COLS, row = Math.floor(idx / COLS);
  for (let ty = 0; ty < TILE; ty++) {
    for (let tx = 0; tx < TILE; tx++) {
      // box average over the source rect for this tile (premultiplied)
      let r = 0, g = 0, b = 0, a = 0, n = 0;
      const x0 = Math.floor((tx * w) / TILE), x1 = Math.max(x0 + 1, Math.floor(((tx + 1) * w) / TILE));
      const y0 = Math.floor((ty * h) / TILE), y1 = Math.max(y0 + 1, Math.floor(((ty + 1) * h) / TILE));
      for (let Y = y0; Y < Math.min(y1, h); Y++) {
        for (let X = x0; X < Math.min(x1, w); X++) {
          const o = (Y * w + X) * 4;
          const al = px[o + 3] / 255;
          r += px[o] * al; g += px[o + 1] * al; b += px[o + 2] * al; a += al; n++;
        }
      }
      const alpha = (a / n) * roundedAlpha(tx, ty);
      const o = (((row * TILE + ty) * COLS * TILE + col * TILE + tx)) * 4;
      atlas[o] = a > 0 ? Math.round(r / a) : 0;
      atlas[o + 1] = a > 0 ? Math.round(g / a) : 0;
      atlas[o + 2] = a > 0 ? Math.round(b / a) : 0;
      atlas[o + 3] = Math.round(alpha * 255);
    }
  }
  if ((idx + 1) % 64 === 0) console.log(`  ${idx + 1}/${codes.length}`);
});
writeFileSync(outPng, encodePng(COLS * TILE, rows * TILE, atlas));
console.log(`wrote ${outPng} codes=${codes.length} failures=${failures}`);
