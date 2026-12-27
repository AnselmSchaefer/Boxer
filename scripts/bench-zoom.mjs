// Use a private copy of an existing sample directory and a fresh Firefox profile.
// Run from Boxer with npm run bench:zoom -- /path/to/copy [node-count].
import { statSync } from "node:fs";
import { resolve } from "node:path";
import { startServer } from "./server.mjs";
import { open } from "./bidi.mjs";

const db = process.argv[2] && resolve(process.argv[2]);
const n = Number(process.argv[3] ?? 1_000_000);
if (!db || !statSync(db).isDirectory() || !Number.isInteger(n) || n <= 20_000 || n > 1_000_000) {
  throw new Error("Pass a sample directory and optionally a node count from 20001 to 1000000");
}
// The million-row result exceeds relate's default single-expression budget.
process.env.RELATE_EXPRESSION_MEMORY_LIMIT ??= "512MB";
const server = await startServer({ db, sample: 0, port: 0 });
let page;
try {
  page = await open(server.url);
  const { evaluate, until } = page;
  const ready = "document.querySelector('#plot')?.dataset.ready === '1'";
  await until(ready, 120_000);
  await evaluate(`document.querySelector("#query").value = "MATCH (n) RETURN n LIMIT ${n}"; document.querySelector("#run").click()`);
  await until(ready, 180_000);
  const data = JSON.parse(await evaluate("JSON.stringify(document.querySelector('#plot').dataset)"));
  console.log(data, await evaluate("document.querySelector('#timing').textContent"));
  if (+data.nodes !== n || !+data.edges || !+data.forceMs || data.error) throw new Error("Missing sample or query failed");
  if (n === 1_000_000 && +data.edges !== 2_635_512) throw new Error("Expected the full million-node Boxer sample");
  const count = 40;
  for (const mode of ["crisp", "fast"]) {
    const result = JSON.parse(await evaluate(`(async () => {
      const mode = document.querySelector('#zoom-mode'), c = document.querySelector('#canvas');
      if (!mode.textContent.endsWith("${mode}")) mode.click();
      const p = document.querySelector('#plot'), r = p.getBoundingClientRect();
      const pixels = () => c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
      const before = pixels(), raf = () => new Promise(requestAnimationFrame);
      const zoom = +p.dataset.zoom, times = [], links = [], strides = [], render = [];
      let draws = 0, last = await raf(), frame = +p.dataset.frames;
      for (let i = 0; i < ${count}; i++) {
        c.dispatchEvent(new WheelEvent("wheel", {
          deltaY: i < ${count / 2} ? -60 : 60, clientX: r.left + r.width / 2,
          clientY: r.top + r.height / 2, bubbles: true, cancelable: true
        }));
        await raf();
        const now = performance.now();
        times.push(now - last);
        last = now;
        if (+p.dataset.frames !== frame) draws++;
        frame = +p.dataset.frames;
        links.push(+p.dataset.zoomLinks);
        strides.push(+p.dataset.zoomStride);
        render.push(+p.dataset.renderMs);
        if ("${mode}" === "crisp" && (c.style.transform || p.dataset.zoomPreview !== "1")) {
          throw new Error("expected crisp redraw without CSS scaling");
        }
      }
      while (p.dataset.zoomPreview === "1" || c.style.transform) {
        if (performance.now() - last > 5000) throw new Error("zoom never settled");
        await raf();
      }
      const settled = performance.now() - last;
      const after = pixels();
      let changed = 0;
      for (let i = 0; i < before.length; i++) if (before[i] !== after[i]) changed++;
      return JSON.stringify({ times, links, strides, render, draws, settled, changed, zoom, end: +p.dataset.zoom });
    })()`));
    const sorted = result.times.toSorted((a, b) => a - b);
    console.log(mode, {
      median: (sorted[count / 2 - 1] + sorted[count / 2]) / 2,
      p95: sorted[Math.ceil(count * .95) - 1], worst: sorted.at(-1),
      draws: result.draws, settledMs: result.settled, changedBytes: result.changed,
    });
    if (mode === "crisp") {
      console.log("Links at 64x", result.links[count / 2 - 1], "stride", result.strides[count / 2 - 1]);
      if (n === 1_000_000 && (result.links.some(n => !n) || result.strides[count / 2 - 1] !== 1)) {
        throw new Error("expected links throughout and every local link at 64x on the million-node sample");
      }
      if (process.env.VERBOSE) console.log({ links: result.links, strides: result.strides, renderMs: result.render.map(Math.round) });
    }
    if (mode === "crisp" && result.draws !== count) throw new Error("missed crisp redraw");
    if (result.changed || Math.abs(result.zoom - result.end) > 1e-5) throw new Error("zoom did not restore the full frame");
  }
} finally {
  await page?.close();
  server.kill();
}
