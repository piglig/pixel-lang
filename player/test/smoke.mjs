// Headless check of the player: loads player.js (minus the page wiring) and drives the real
// WebAssembly runtime.
// Usage: node player/test/smoke.mjs <pxweb.wasm> <tidepool.png> [elevator.png [saved.png [aquarium.png]]]
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const [wasmPath, cartPath, eventsCartPath, savePath] = process.argv.slice(2);
const src = fs.readFileSync(path.join(here, "..", "player.js"), "utf8").replace(/\nmain\(\)\.catch[\s\S]*$/, "\n");
const api = new Function("PIXEL_WASM", "PIXEL_CART", "atob", src + "\nreturn { Runtime, decodeScene, projector, blendMark, prim, hull };")(
  "", "", (s) => Buffer.from(s, "base64").toString("binary"));

const fail = (m) => { console.error("FAIL", m); process.exit(1); };
const { instance } = await WebAssembly.instantiate(fs.readFileSync(wasmPath), {});
const rt = new api.Runtime(instance);
try { rt.load(new Uint8Array([1, 2, 3])); fail("garbage loaded"); } catch (e) { if (!/PNG|png/.test(e.message)) fail("odd error: " + e.message); }
rt.load(new Uint8Array(fs.readFileSync(cartPath)));
const info = rt.json("info");
if (info.title !== "Tide pool" || info.view !== "PondView") fail(JSON.stringify(info));
if (!rt.json("sources")[0].text.includes("record Fish")) fail("sources");

const t0 = Date.now();
for (let i = 0; i < 200; i++) rt.call("step");
const stepMs = (Date.now() - t0) / 200;
const a = rt.scene();
rt.call("step");
const b = rt.scene();
if (a.marks.size !== 24 || b.marks.size !== 24) fail("marks " + a.marks.size);
if (a.labels[0].text !== "fish 24") fail("label " + JSON.stringify(a.labels));
const [key, ma] = a.marks.entries().next().value;
const mb = b.marks.get(key);
if (!mb || ma.shape !== 2 || !ma.heading) fail("capsule fish expected");
const mid = api.blendMark(ma, mb, 0.5);
if (Math.abs(mid.at[0] - (ma.at[0] + mb.at[0]) / 2) > 1e-6) fail("interpolation");
const proj = api.projector(a.camera);
const p = proj(ma.at);
if (!(p[0] >= 0 && p[0] <= 640 && p[1] >= 0 && p[1] <= 640)) fail("projection " + p);
const inst = api.prim(1, [10, 10, 50, 50, 3], ma.fill, 1, null, 0.6);
if (inst.length !== 40 || inst[8] !== 1 || inst[10] <= 0) fail("instance layout");
if (api.hull([[0, 0], [1, 0], [1, 1], [0, 1], [0.5, 0.5]]).length !== 4) fail("hull");

// Seeking back replays exactly.
rt.call("seek", 50);
const back = rt.scene();
rt.call("seek", 201);
const again = rt.scene();
for (const [k, m] of b.marks) if (again.marks.get(k).at.join() !== m.at.join()) fail("seek mismatch");
if (back.marks.size !== 24) fail("seek scene");
console.log(`ok: ${a.marks.size} marks, ${stepMs.toFixed(3)} ms per step (debug-free wasm)`);

// Events, forks, comparison and saving, on a cartridge that takes input.
if (eventsCartPath) {
  rt.load(new Uint8Array(fs.readFileSync(eventsCartPath)));
  const info = rt.json("info");
  const param = info.stepParams[0];
  if (param.type.k !== "option" || param.type.t.k !== "enum") fail("event schema " + JSON.stringify(param));
  if (!param.type.t.variants.some((v) => v.name === "Request" && v.fields[0].type.k === "int")) fail("Request(floor: int)");
  if (info.replayTicks !== 120) fail("replay ticks " + info.replayTicks);
  rt.call("step");
  if (rt.sendEvent("Some(.Request(2))") !== "Some(Request(2))") fail("send");
  try { rt.sendEvent("Some(Fly)"); fail("bad event accepted"); } catch (e) { if (!/no variant Fly/.test(e.message)) fail(e.message); }
  for (let i = 0; i < 4; i++) rt.call("step");
  rt.call("output");
  if (!rt.text().includes("floor: 2, target: 2, doorsOpen: true")) fail("event had no effect: " + rt.text());
  rt.call("fork");
  rt.sendEvent("Some(Request(0))");
  for (let i = 0; i < 3; i++) rt.call("step");
  const lines = rt.json("timelines");
  if (lines.active !== 1 || lines.timelines[1].parent.tick !== 5) fail("timelines " + JSON.stringify(lines));
  const mine = rt.scene(), theirs = rt.scene("compare", 0);
  const cabin = (s) => [...s.marks.values()].find((m) => m.shape === 1).at[1];
  if (cabin(mine) === cabin(theirs)) fail("comparison shows no difference");
  const png = rt.save();
  if (savePath) fs.writeFileSync(savePath, png);
  if (png[1] !== 0x50 || png[2] !== 0x4e || png[3] !== 0x47) fail("save is not a PNG");
  rt.load(png);
  if (rt.json("info").replayTicks !== 8) fail("saved replay");
  console.log("ok: events, forks, comparison and saved replays");
}

// What a hot reload does: reload the cartridge, re-send the timeline's events at their
// ticks, and return to the same tick. The world must come back exactly as it was.
if (eventsCartPath) {
  const cart = new Uint8Array(fs.readFileSync(eventsCartPath));
  rt.load(cart);
  rt.call("step");
  rt.sendEvent("Some(Request(2))");
  for (let i = 0; i < 6; i++) rt.call("step");
  const tick = rt.x.tick(), events = rt.json("events");
  rt.call("output");
  const before = rt.text();
  rt.load(cart);
  for (const e of events) { rt.call("seek", e.tick); rt.sendEvent(e.text); }
  rt.call("seek", tick);
  rt.call("output");
  if (rt.text() !== before || rt.x.tick() !== tick) fail("reload did not restore the world");
  console.log("ok: reload restores the world at tick " + tick);
}

// Sprite sheets reach the player as RGBA texels with named rectangles.
if (process.argv[6]) {
  rt.load(new Uint8Array(fs.readFileSync(process.argv[6])));
  const sheet = rt.spriteSheet();
  if (!sheet || sheet.rgba.length !== sheet.width * sheet.height * 4 || !sheet.rects["fish-left"]) fail("sprite sheet");
  rt.call("step");
  const s = rt.scene();
  const fish = [...s.marks.values()].filter((m) => m.shape === 4 && m.text.startsWith("fish"));
  if (fish.length !== 7) fail("sprite marks " + fish.length);
  console.log(`ok: ${sheet.width}x${sheet.height} sprite sheet, ${Object.keys(sheet.rects).length} sprites`);
}
