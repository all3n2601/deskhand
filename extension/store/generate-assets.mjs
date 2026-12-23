#!/usr/bin/env node
// Generates the extension's icons and the store listing graphics, deterministically, with no dependencies and no
// third-party artwork: every pixel comes from the shapes and the 5x7 bitmap font in this file.
//
//   node extension/store/generate-assets.mjs [--out DIR]     write the files (default: the repository)
//
// Writes, under the output root (default: the repository root):
//   extension/icons/icon-{16,32,48,96,128}.png      shipped in the extension zips (RGBA; the 128 one has the 16 px
//                                                   transparent padding the Chrome Web Store asks for)
//   extension/store/assets/promo-small-440x280.png  Chrome Web Store small promo tile (opaque RGB)
//   extension/store/assets/how-it-works-1280x800.png an illustration at the screenshot size (opaque RGB); it is a
//                                                   diagram, not a screenshot of the extension's UI
//
// The mark is an original geometric one (an arch "bridge" over a dot); it imitates no brand. Rendering is a 4x4
// supersampled signed-distance fill; the PNG encoder writes filter-0 rows through zlib. The byte stream depends on
// the zlib build, so tests compare decoded pixels (renderIcon / decodePng below), never bytes.
import { deflateSync, inflateSync } from "node:zlib";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

// ---------- PNG ----------
const CRC = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();
const crc32 = (buf) => {
  let c = 0xffffffff;
  for (const b of buf) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
function chunk(type, data) {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(data.length, 0);
  head.write(type, 4, "ascii");
  const tail = Buffer.alloc(4);
  tail.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), data])), 0);
  return Buffer.concat([head, data, tail]);
}
/** pixels: Uint8Array of width*height*channels (3 = RGB, 4 = RGBA), top row first. */
export function encodePng(width, height, channels, pixels) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = channels === 4 ? 6 : 2;
  const stride = width * channels;
  const raw = Buffer.alloc((stride + 1) * height);
  for (let y = 0; y < height; y++) {
    raw[y * (stride + 1)] = 0;
    Buffer.from(pixels.buffer, pixels.byteOffset + y * stride, stride).copy(raw, y * (stride + 1) + 1);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}
/** Reads any 8-bit, non-interlaced RGB or RGBA PNG (all five row filters). Throws on anything else. */
export function decodePng(buf) {
  if (buf.length < 33 || buf.readUInt32BE(0) !== 0x89504e47 || buf.readUInt32BE(4) !== 0x0d0a1a0a) throw new Error("not a PNG");
  let pos = 8, width = 0, height = 0, colorType = -1;
  const idat = [];
  while (pos + 8 <= buf.length) {
    const len = buf.readUInt32BE(pos);
    const type = buf.toString("ascii", pos + 4, pos + 8);
    const data = buf.subarray(pos + 8, pos + 8 + len);
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      colorType = data[9];
      if (data[8] !== 8 || data[12] !== 0 || (colorType !== 2 && colorType !== 6)) throw new Error("PNG must be 8-bit RGB or RGBA, not interlaced");
    } else if (type === "IDAT") idat.push(data);
    else if (type === "IEND") break;
    pos += 12 + len;
  }
  const channels = colorType === 6 ? 4 : 3;
  const stride = width * channels;
  const raw = inflateSync(Buffer.concat(idat));
  if (raw.length !== (stride + 1) * height) throw new Error("PNG data has the wrong length");
  const out = new Uint8Array(stride * height);
  for (let y = 0; y < height; y++) {
    const f = raw[y * (stride + 1)];
    for (let x = 0; x < stride; x++) {
      const v = raw[y * (stride + 1) + 1 + x];
      const a = x >= channels ? out[y * stride + x - channels] : 0;
      const b = y > 0 ? out[(y - 1) * stride + x] : 0;
      const c = x >= channels && y > 0 ? out[(y - 1) * stride + x - channels] : 0;
      let p = 0;
      if (f === 0) p = 0;
      else if (f === 1) p = a;
      else if (f === 2) p = b;
      else if (f === 3) p = (a + b) >> 1;
      else if (f === 4) {
        const pa = Math.abs(b - c), pb = Math.abs(a - c), pc = Math.abs(a + b - 2 * c);
        p = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      } else throw new Error(`PNG row filter ${f}`);
      out[y * stride + x] = (v + p) & 0xff;
    }
  }
  return { width, height, channels, pixels: out };
}

// ---------- the mark (unit square, y down) ----------
const NAVY = [0x16, 0x2b, 0x4a];
const WHITE = [0xff, 0xff, 0xff];
const AMBER = [0xf2, 0xb2, 0x3a];
const SKY = [0x7f, 0xb8, 0xf0];

const inRoundRect = (x, y, x0, y0, x1, y1, r) => {
  if (x < x0 || x > x1 || y < y0 || y > y1) return false;
  const cx = x < x0 + r ? x0 + r : x > x1 - r ? x1 - r : x;
  const cy = y < y0 + r ? y0 + r : y > y1 - r ? y1 - r : y;
  return (x - cx) ** 2 + (y - cy) ** 2 <= r * r;
};
/** The colour of the mark at (x, y), or null where it is transparent. */
function markAt(x, y) {
  if (!inRoundRect(x, y, 0, 0, 1, 1, 0.22)) return null;
  const d = Math.hypot(x - 0.5, y - 0.66);
  if (y <= 0.66 && d <= 0.32 && d >= 0.2) return WHITE; // the arch
  if (y > 0.66 && y <= 0.8 && ((x >= 0.18 && x <= 0.3) || (x >= 0.7 && x <= 0.82))) return WHITE; // its two piers
  if (y >= 0.78 && y <= 0.85 && x >= 0.12 && x <= 0.88) return SKY; // the deck
  if (Math.hypot(x - 0.5, y - 0.6) <= 0.065) return AMBER; // what crosses
  return NAVY;
}

const SS = 4;
/** Renders the mark into an RGBA buffer of size x size; `pad` pixels of transparent border on each side. */
export function renderIcon(size, pad = 0) {
  const px = new Uint8Array(size * size * 4);
  const art = size - 2 * pad;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      let r = 0, g = 0, b = 0, a = 0;
      for (let sy = 0; sy < SS; sy++) {
        for (let sx = 0; sx < SS; sx++) {
          const c = markAt((x - pad + (sx + 0.5) / SS) / art, (y - pad + (sy + 0.5) / SS) / art);
          if (c) { r += c[0]; g += c[1]; b += c[2]; a++; }
        }
      }
      const o = (y * size + x) * 4;
      if (a) {
        px[o] = Math.round(r / a);
        px[o + 1] = Math.round(g / a);
        px[o + 2] = Math.round(b / a);
        px[o + 3] = Math.round((a * 255) / (SS * SS));
      }
    }
  }
  return px;
}

// ---------- 5x7 lowercase bitmap font ----------
const GLYPHS = {
  a: "00000 00000 01110 00001 01111 10001 01111", b: "10000 10000 10110 11001 10001 10001 11110",
  c: "00000 00000 01110 10000 10000 10001 01110", d: "00001 00001 01101 10011 10001 10001 01111",
  e: "00000 00000 01110 10001 11111 10000 01110", f: "00110 01001 01000 11100 01000 01000 01000",
  g: "00000 00000 01111 10001 10001 01111 00001 10001 01110", h: "10000 10000 10110 11001 10001 10001 10001",
  i: "00100 00000 01100 00100 00100 00100 01110", j: "00010 00000 00110 00010 00010 00010 00010 10010 01100",
  k: "10000 10000 10010 10100 11000 10100 10010", l: "01100 00100 00100 00100 00100 00100 01110",
  m: "00000 00000 11010 10101 10101 10001 10001", n: "00000 00000 10110 11001 10001 10001 10001",
  o: "00000 00000 01110 10001 10001 10001 01110", p: "00000 00000 10110 11001 10001 11110 10000 10000 10000",
  q: "00000 00000 01101 10011 10001 01111 00001 00001 00001", r: "00000 00000 10110 11001 10000 10000 10000",
  s: "00000 00000 01110 10000 01110 00001 11110", t: "01000 01000 11100 01000 01000 01001 00110",
  u: "00000 00000 10001 10001 10001 10011 01101", v: "00000 00000 10001 10001 10001 01010 00100",
  w: "00000 00000 10001 10001 10101 10101 01010", x: "00000 00000 10001 01010 00100 01010 10001",
  y: "00000 00000 10001 10001 10001 01111 00001 10001 01110", z: "00000 00000 11111 00010 00100 01000 11111",
  "-": "00000 00000 00000 11111 00000 00000 00000", ",": "00000 00000 00000 00000 00110 00100 01000", ".": "00000 00000 00000 00000 00000 00000 00100",
  " ": "00000 00000 00000 00000 00000 00000 00000",
};
const textWidth = (s, scale) => (s.length * 6 - 1) * scale;

// ---------- a tiny opaque canvas ----------
class Canvas {
  constructor(w, h, bg) {
    this.w = w; this.h = h;
    this.px = new Uint8Array(w * h * 3);
    this.rect(0, 0, w, h, bg);
  }
  set(x, y, c) {
    if (x < 0 || y < 0 || x >= this.w || y >= this.h) return;
    const o = (y * this.w + x) * 3;
    this.px[o] = c[0]; this.px[o + 1] = c[1]; this.px[o + 2] = c[2];
  }
  rect(x, y, w, h, c) { for (let j = y; j < y + h; j++) for (let i = x; i < x + w; i++) this.set(i, j, c); }
  roundRect(x, y, w, h, r, c) {
    for (let j = y; j < y + h; j++) for (let i = x; i < x + w; i++) if (inRoundRect(i + 0.5, j + 0.5, x, y, x + w, y + h, r)) this.set(i, j, c);
  }
  text(s, x, y, scale, c) {
    for (const ch of s) {
      const g = GLYPHS[ch];
      if (!g) throw new Error(`no glyph for ${JSON.stringify(ch)}`);
      g.split(" ").forEach((row, j) => [...row].forEach((bit, i) => { if (bit === "1") this.rect(x + i * scale, y + j * scale, scale, scale, c); }));
      x += 6 * scale;
    }
  }
  centred(s, cx, y, scale, c) { this.text(s, Math.round(cx - textWidth(s, scale) / 2), y, scale, c); }
  /** Alpha-composites the mark (RGBA, size x size) with its top-left at (x, y). */
  blit(icon, size, x, y) {
    for (let j = 0; j < size; j++) for (let i = 0; i < size; i++) {
      const o = (j * size + i) * 4, a = icon[o + 3] / 255;
      if (!a) continue;
      const d = ((y + j) * this.w + x + i) * 3;
      for (let k = 0; k < 3; k++) this.px[d + k] = Math.round(icon[o + k] * a + this.px[d + k] * (1 - a));
    }
  }
  /** A horizontal arrow from (x0, y) to (x1, y). */
  arrow(x0, x1, y, c) {
    this.rect(x0, y - 3, x1 - x0 - 14, 6, c);
    for (let k = 0; k < 16; k++) this.rect(x1 - 16 + k, y - (15 - k), 1, 2 * (15 - k) + 1, c);
  }
}

const PAPER = [0xf4, 0xf7, 0xfb];
const INK = [0x16, 0x2b, 0x4a];
const MUTED = [0x4a, 0x5d, 0x78];

export function renderPromoSmall() {
  const c = new Canvas(440, 280, NAVY);
  c.blit(renderIcon(128), 128, 156, 20);
  c.centred("deskhand", 220, 160, 5, WHITE);
  c.centred("browser bridge", 220, 208, 3, SKY);
  c.centred("local only - you choose the sites", 220, 246, 2, [0xc9, 0xd8, 0xee]);
  return encodePng(c.w, c.h, 3, c.px);
}

export function renderHowItWorks() {
  const c = new Canvas(1280, 800, PAPER);
  c.blit(renderIcon(96), 96, 60, 48);
  c.text("deskhand browser bridge", 178, 58, 5, INK);
  c.text("how it reaches a page, and where it stops", 178, 108, 3, MUTED);

  const boxes = [
    ["ai client", "asks for an action"],
    ["daemon", "checks site policy"],
    ["native host", "local relay"],
    ["extension", "acts in allowed tabs"],
  ];
  const bw = 270, bh = 150, gap = 50, y = 230;
  const x0 = Math.round((1280 - (4 * bw + 3 * gap)) / 2);
  boxes.forEach(([title, sub], i) => {
    const x = x0 + i * (bw + gap);
    c.roundRect(x, y, bw, bh, 18, i === 3 ? NAVY : WHITE);
    c.centred(title, x + bw / 2, y + 40, 3, i === 3 ? WHITE : INK);
    c.centred(sub, x + bw / 2, y + 92, 2, i === 3 ? SKY : MUTED);
    if (i < 3) c.arrow(x + bw + 8, x + bw + gap - 8, y + bh / 2, AMBER);
  });

  c.roundRect(x0, 440, 4 * bw + 3 * gap, 4, 2, [0xc9, 0xd8, 0xee]);
  const notes = [
    "no network requests from the extension",
    "sites are blocked unless you allow them",
    "password fields are never read back",
    "the debugger switch is off until you turn it on",
  ];
  notes.forEach((n, i) => {
    const x = x0, yy = 485 + i * 58;
    c.roundRect(x, yy, 20, 20, 5, AMBER);
    c.text(n, x + 44, yy, 3, INK);
  });
  c.text("an illustration, not a screenshot of the extension", x0, 745, 2, MUTED);
  return encodePng(c.w, c.h, 3, c.px);
}

/** Every generated file: relative path -> PNG bytes. */
export function generate() {
  const files = {};
  for (const size of [16, 32, 48, 96]) files[`extension/icons/icon-${size}.png`] = encodePng(size, size, 4, renderIcon(size));
  files["extension/icons/icon-128.png"] = encodePng(128, 128, 4, renderIcon(128, 16)); // 96 px of artwork + 16 px padding per side
  files["extension/store/assets/promo-small-440x280.png"] = renderPromoSmall();
  files["extension/store/assets/how-it-works-1280x800.png"] = renderHowItWorks();
  return files;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const i = process.argv.indexOf("--out");
  const out = i > 0 && process.argv[i + 1] ? resolve(process.argv[i + 1]) : root;
  for (const [rel, bytes] of Object.entries(generate())) {
    mkdirSync(dirname(join(out, rel)), { recursive: true });
    writeFileSync(join(out, rel), bytes);
    console.log(`wrote ${rel} (${bytes.length} bytes)`);
  }
}
