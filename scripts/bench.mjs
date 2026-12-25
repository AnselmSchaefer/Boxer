// End-to-end latency: Run -> relate -> JSON -> Wasm decode + layout -> first visible frame, and
// how long the layout then takes to come to rest. Then how quickly the picture reacts.
//   node scripts/bench.mjs [--sample 100000] [--rounds 10] [--json out.json] [--shots dir]
// Starts the release server with an in-memory sample graph on a free port, opens the page in
// headless Firefox components-v4 (frame rate uncapped) and runs each statement through the page's
// own editor. Timings come from #plot's data attributes; the server's from its Server-Timing header.
import { cpus, loadavg } from "node:os";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { open } from "./bidi.mjs";
import { binary as firefox } from "./firefox.mjs";
import { startServer } from "./server.mjs";

const args = process.argv.slice(2);
const arg = (name, dflt) => (args.includes(name) ? args[args.indexOf(name) + 1] : dflt);
const sample = Number(arg("--sample", 100_000));
const rounds = Number(arg("--rounds", 10));
const jsonOut = arg("--json", null);
const shots = arg("--shots", null);

const quantile = (a, q) => { const s = [...a].sort((x, y) => x - y); return s[Math.min(s.length - 1, Math.floor(q * s.length))]; };
const statements = [
  ["one person", "MATCH (n:Person) RETURN n LIMIT 1"],
  ["friends of friends", "MATCH p = (:Person {id: 7})-[:KNOWS*1..2]-(:Person) RETURN p LIMIT 500"],
  ["aggregation (table)", "MATCH (n:Person)-[:LIVES_IN]->(c:City) RETURN c.name, count(n) AS people ORDER BY people DESC LIMIT 100"],
  ...[300, 1_000, 10_000, 100_000].filter((n) => n <= sample).map((n) => [`${n.toLocaleString("en")} nodes`, `MATCH (n) RETURN n LIMIT ${n}`]),
];

const server = await startServer({ db: ":memory:", sample });
console.log(server.log());
const out = { date: new Date().toISOString(), firefox, cpu: cpus()[0].model, cores: cpus().length, loadavgBefore: loadavg(), sample, rounds, statements: [] };
let page;
try {
  page = await open(server.url, { "layout.frame_rate": 0 });
  const { evaluate, until } = page;
  const data = () => evaluate(`JSON.stringify(document.getElementById("plot").dataset)`).then(JSON.parse);
  await until(`document.getElementById("plot")?.dataset.booted === "1" && document.getElementById("plot").dataset.ready === "1"`, 120_000);
  const settled = () => until(`(({ settled, queries }) => settled === queries)(document.getElementById("plot").dataset)`, 300_000);

  async function run(query) {
    await evaluate(`document.getElementById("query").value = ${JSON.stringify(query)}; document.getElementById("run").click()`);
    await until(`document.getElementById("plot").dataset.ready === "1"`, 300_000);
    const d = await data();
    if (d.error) throw new Error(`${query}: ${d.error}`);
    return d;
  }

  /** Milliseconds until the picture has reacted, median of 10. Includes the way of the command to the browser and back. */
  async function interaction() {
    const reacts = (action) => evaluate(`(async () => {
      const plot = document.getElementById("plot"), times = [];
      for (let i = 0; i < 10; i++) {
        const frame = plot.dataset.frames, t = performance.now();
        (${action})(i);
        while (plot.dataset.frames === frame) await new Promise(requestAnimationFrame);
        times.push(performance.now() - t);
      }
      return times.sort((a, b) => a - b)[5];
    })()`);
    const zoom = await reacts(`(i) => { const c = document.getElementById("canvas"), r = c.getBoundingClientRect(); c.dispatchEvent(new WheelEvent("wheel", { deltaY: i % 2 ? 100 : -100, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2, bubbles: true, cancelable: true })); }`);
    const select = await reacts(`(i) => { const c = document.getElementById("canvas"), d = document.getElementById("plot").dataset, at = { clientX: +d.probeX, clientY: +d.probeY, bubbles: true }; for (const kind of ["mousedown", "mouseup"]) c.dispatchEvent(new MouseEvent(kind, i % 2 ? { ...at, clientX: 1e5 } : at)); }`);
    await evaluate(`document.getElementById("plot").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))`);
    const hide = await reacts(`() => document.querySelector("[data-hide-label]").click()`);
    return { zoom, select, hide };
  }

  const fields = ["visibleMs", "requestMs", "serverMs", "dbMs", "extraMs", "encodeMs", "networkMs", "parseMs", "tableMs", "layoutMs", "renderMs"];
  const f1 = (v) => v.toFixed(1).padStart(8);
  for (const [name, query] of statements) {
    await run(query); // warm-up
    const samples = [];
    for (let r = 0; r < rounds; r++) {
      await settled(); // so the layout of the previous result does not compete
      samples.push(await run(query));
    }
    const [t, frames] = [performance.now(), +(await data()).frames];
    await settled();
    const moving = performance.now() - t;
    const drawn = +(await data()).frames - frames;
    const row = { name, query, nodes: +samples[0].nodes, edges: +samples[0].edges, rows: +samples[0].rows, bytes: +samples[0].bytes, settleMs: moving, fps: drawn > 5 ? drawn / (moving / 1000) : null };
    for (const f of fields) row[f] = { median: quantile(samples.map((s) => +s[f]), 0.5), p90: quantile(samples.map((s) => +s[f]), 0.9) };
    out.statements.push(row);
    row.interaction = row.nodes > 1 ? await interaction() : null;
    if (shots) writeFileSync(join(shots, `${name.replace(/\W+/g, "-")}.png`), await page.screenshot());

    console.log(`\n${name} — ${row.rows} rows, ${row.nodes} nodes, ${row.edges} relationships, ${Math.round(row.bytes / 1024)} KB\n  ${query}`);
    console.log(`  stage                              median       p90  (ms)`);
    for (const [label, f] of [
      ["Run → visible frame", "visibleMs"], ["  request", "requestMs"], ["    server", "serverMs"], ["      the statement in relate", "dbMs"],
      ["      links between the nodes", "extraMs"], ["      JSON", "encodeMs"], ["    transfer", "networkMs"], ["  decode in Wasm", "parseMs"],
      ["  table", "tableMs"], ["  graph + first layout steps", "layoutMs"], ["  draw", "renderMs"],
    ]) console.log(`  ${label.padEnd(33)}${f1(row[f].median)}  ${f1(row[f].p90)}`);
    console.log(`  layout at rest after a further   ${f1(row.settleMs)}${row.fps ? `   at ${row.fps.toFixed(0)} pictures per second` : ""}`);
    if (row.interaction) console.log(`  zoom, select, hide a label       ${Object.values(row.interaction).map(f1).join("  ")}  (ms until drawn, median)`);
  }
  out.loadavgAfter = loadavg();
  console.log(`\nload average before ${out.loadavgBefore.map((v) => v.toFixed(1)).join(" ")}, after ${out.loadavgAfter.map((v) => v.toFixed(1)).join(" ")} (${out.cores} cores, ${out.cpu})`);
  if (jsonOut) writeFileSync(jsonOut, JSON.stringify(out, null, 1));
} finally {
  await page?.close();
  server.kill();
}
