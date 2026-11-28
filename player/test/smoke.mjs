// Headless check of the player: loads player.js (minus the page wiring) and drives the real
// WebAssembly runtime. Usage: node player/test/smoke.mjs <pxweb.wasm> <cartridge.png>
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const [wasmPath, cartPath] = process.argv.slice(2);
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
