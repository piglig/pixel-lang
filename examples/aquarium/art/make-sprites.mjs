// Draws the aquarium's pixel art and writes ../sprites.png and ../sprites.json.
// Usage: node examples/aquarium/art/make-sprites.mjs
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";

const palette = {
  ".": [0, 0, 0, 0],
  k: [20, 32, 44, 255],
  o: [255, 140, 40, 255],
  y: [255, 214, 90, 255],
  w: [244, 244, 240, 255],
  e: [10, 10, 14, 255],
  r: [232, 74, 60, 255],
  g: [70, 178, 96, 255],
  G: [30, 112, 62, 255],
  b: [150, 212, 255, 255],
  W: [255, 255, 255, 255],
};

const fishLeft = [
  ".....kkkkk......",
  "...kkoooookk..k.",
  "..koooyoooook.kk",
  ".kooooyoooooookk",
  "kooweooyooooook.",
  ".kooooyoooooookk",
  "..koooyoooook.kk",
  "...kkoooookk..k.",
  ".....kkkkk......",
];
const crab = [
  ".r.........r.",
  "rr.........rr",
  ".r..rrrrr..r.",
  "..rrrwrwrrr..",
  "...rrrrrrr...",
  "..r.r.r.r.r..",
  ".r..r...r..r.",
  ".............",
];
const weed = [
  "...g...", "..gG...", "..gG.g.", "...gGg.", "...gG..", "..gG...", ".gG....", ".gG..g.",
  "..gGgG.", "...gG..", "...gG..", "..gG...", ".gG....", ".gG....", "..gG...", "..gG...",
];
const bubble = [".bbb.", "bW..b", "b...b", "b...b", ".bbb."];

const sprites = {
  "fish-left": fishLeft,
  "fish-right": fishLeft.map((row) => [...row].reverse().join("")),
  crab,
  weed,
  bubble,
};

// Lay the sprites out left to right on one sheet.
const names = {};
let x = 0;
let height = 0;
for (const [name, rows] of Object.entries(sprites)) {
  names[name] = [x, 0, rows[0].length, rows.length];
  x += rows[0].length;
  height = Math.max(height, rows.length);
}
const width = x;
const rgba = Buffer.alloc(width * height * 4);
for (const [name, rows] of Object.entries(sprites)) {
  const [sx] = names[name];
  rows.forEach((row, ry) => {
    if (row.length !== rows[0].length) throw new Error(`${name} row ${ry} has the wrong width`);
    [...row].forEach((ch, rx) => {
      const c = palette[ch];
      if (!c) throw new Error(`${name}: unknown colour ${ch}`);
      rgba.set(c, ((ry * width) + sx + rx) * 4);
    });
  });
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(zlib.crc32(body) >>> 0);
  return Buffer.concat([len, body, crc]);
}
const header = Buffer.alloc(13);
header.writeUInt32BE(width, 0);
header.writeUInt32BE(height, 4);
header.set([8, 6, 0, 0, 0], 8); // 8-bit RGBA, no interlace
const raw = Buffer.concat(Array.from({ length: height }, (_, y) => Buffer.concat([Buffer.from([0]), rgba.subarray(y * width * 4, (y + 1) * width * 4)])));
const png = Buffer.concat([
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
  chunk("IHDR", header),
  chunk("IDAT", zlib.deflateSync(raw, { level: 9 })),
  chunk("IEND", Buffer.alloc(0)),
]);
const out = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
fs.writeFileSync(path.join(out, "sprites.png"), png);
fs.writeFileSync(path.join(out, "sprites.json"), JSON.stringify(names, null, 2) + "\n");
console.log(`sprites.png ${width}x${height}, ${Object.keys(names).length} sprites`);
