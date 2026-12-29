// Smoke test: an empty in-memory database and the page in headless Firefox, driven with real
// keys and clicks. Every feature of the console once: editor, results, picture, details, styles,
// stopping, downloads, and what survives a reload.
//   SHOTS=dir node scripts/test.mjs   also saves screenshots
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { open } from "./bidi.mjs";
import { startServer } from "./server.mjs";

const server = await startServer({ db: ":memory:", sample: 0 });
let page;
let failed = 0, passed = 0;
const check = (ok, msg) => { console.log(`${ok ? "ok  " : "FAIL"} ${msg}`); ok ? passed++ : failed++; };
const section = (name) => console.log(`\n${name}`);
try {
  page = await open(server.url, { "layout.frame_rate": 0 });
  const { evaluate, until, perform } = page;
  const js = JSON.stringify;
  const shot = async (name) => process.env.SHOTS && writeFileSync(join(process.env.SHOTS, name + ".png"), await page.screenshot());
  const data = () => evaluate(`JSON.stringify(document.getElementById("plot").dataset)`).then(JSON.parse);
  const plot = (condition, ms) => until(`(d => ${condition})(document.getElementById("plot").dataset)`, ms);
  const text = (id) => evaluate(`document.getElementById("${id}").textContent`);
  const count = (selector) => evaluate(`document.querySelectorAll(${js(selector)}).length`);
  const tab = () => evaluate(`document.getElementById("result").dataset.tab`);
  const click = (selector) => evaluate(`document.querySelector(${js(selector)}).click()`);
  /** Clicks the button with this text in an element. */
  const press = (id, label) => evaluate(`[...document.querySelectorAll("#${id} button")].find((b) => b.textContent.startsWith(${js(label)})).click()`);
  const at = (x, y) => ({ type: "pointerMove", x: Math.round(x), y: Math.round(y), duration: 0 });
  const mouse = (...actions) => perform([{ type: "pointer", id: "mouse", parameters: { pointerType: "mouse" }, actions }]);
  const [down, up] = [{ type: "pointerDown", button: 0 }, { type: "pointerUp", button: 0 }];
  const special = { Ctrl: "", Enter: "", Tab: "", Escape: "", Delete: "", Up: "", Down: "", Left: "", Right: "" };
  /** Types text, or presses the named keys together. */
  const keys = (...names) => perform([{ type: "key", id: "keys", actions: [...names.map((k) => ({ type: "keyDown", value: special[k] ?? k })), ...names.toReversed().map((k) => ({ type: "keyUp", value: special[k] ?? k }))] }]);
  const type = async (s) => { for (const c of s) await keys(c); };
  const focus = (id) => evaluate(`document.getElementById("${id}").focus()`);
  const editor = () => evaluate(`document.getElementById("query").value`);
  const setEditor = (query, params = "") => evaluate(`(() => {
    const q = document.getElementById("query");
    q.value = ${js(query)}; q.dispatchEvent(new Event("input", { bubbles: true }));
    document.getElementById("params").value = ${js(params)}; })()`);
  const finished = (ms) => plot(`d.ready === "1"`, ms);
  const settled = () => plot(`d.settled === d.queries && document.getElementById("result").dataset.moving === "off"`);
  const run = async (query, params) => {
    await setEditor(query, params);
    await click("#run");
    await finished();
    return data();
  };
  let d;

  section("Start and editor");
  await until(`document.getElementById("plot")?.dataset.booted === "1"`);
  check((await text("message")).includes("database is empty"), "an empty database offers an example");
  check(await count("#paint .k") >= 3 && await count("#paint .l") >= 13 && await count("#paint .s") >= 9, "Cypher is coloured");
  check((await text("paint")).trimEnd() === (await editor()).trimEnd(), "the coloured text is the text in the editor");
  await focus("query");
  await keys("Ctrl", "Enter");
  await plot(`d.queries === "1"`);
  await finished();
  d = await data();
  const { signals, effects } = d;
  check(d.nodes === "6" && d.edges === "7" && await tab() === "graph", `Ctrl+Enter runs it: ${await text("summary")}`);
  await until(`document.querySelectorAll("#labels button").length === 3`);
  check((await text("labels")).includes("Person3") && (await text("types")).includes("WORKS_ON3"), "the sidebar lists the new labels and types");
  await settled();
  await page.resize(1896, 960, 1);
  await new Promise((r) => setTimeout(r, 200));
  const [bottom, below] = JSON.parse(await evaluate(`JSON.stringify([innerHeight - document.getElementById("plot").getBoundingClientRect().bottom, document.documentElement.scrollHeight - innerHeight])`));
  check(bottom >= 24 && below <= 0, `the whole graph is in the window, with ${bottom.toFixed(0)} px below it, even under a long statement`);
  await shot("example");
  await page.resize(1366, 768, 1);

  await setEditor("");
  await focus("query");
  await type("mat");
  await until(`document.getElementById("suggest").textContent.startsWith("MATCH")`);
  await keys("Tab");
  await type(" (n:Pe");
  await until(`document.getElementById("suggest").textContent.startsWith("Person")`);
  await shot("completion");
  await keys("Tab");
  await type(") WHERE n.r");
  await until(`document.getElementById("suggest").textContent.startsWith("role")`);
  await keys("Tab");
  check(await editor() === "MATCH (n:Person) WHERE n.role", "Tab completes keywords, labels and properties");
  await type(" = 'Designer' RETURN n.name");
  await keys("Escape");
  await keys("Ctrl", "Enter");
  await plot(`d.queries === "2"`);
  await finished();
  check((await text("table")).includes("Ben"), "what was typed runs");
  await focus("query");
  await keys("Ctrl", "Up");
  await keys("Ctrl", "Up");
  check((await editor()).startsWith("CREATE (ada"), "Ctrl+Up goes back in the history");
  await keys("Ctrl", "Down");
  check((await editor()).startsWith("MATCH (n:Person) WHERE"), "Ctrl+Down returns");

  section("Results");
  await click(`#labels [data-run*="Person"]`);
  await finished();
  d = await data();
  check(d.nodes === "3" && d.edges === "2", "a click on a label draws its nodes and the links between them");
  await click("#connect");
  d = await run("MATCH (n:Person) RETURN n");
  check(d.nodes === "3" && d.edges === "0", "without the links on request");
  await click("#connect");
  await run("MATCH (n:Person) WHERE n.name = $name RETURN n.name AS name, n.role", `{"name": "Ada"}`);
  check(await tab() === "table" && (await text("table")) === "namen.roleAdaEngineer", "values become a table, with parameters");
  await run("UNWIND [10, 9, 100, 'b', 'A'] AS x RETURN x");
  const column = () => evaluate(`[...document.querySelectorAll("#table td")].map((c) => c.textContent).join(" ")`);
  await evaluate(`void (window.firstCell = document.querySelector("#table td"))`);
  await click("#table .sort");
  const rising = await column();
  await click("#table .sort");
  check(rising === "9 10 100 A b" && await column() === "b A 100 10 9", "the table sorts by column, up and down");
  check(await evaluate(`window.firstCell === document.querySelectorAll("#table td")[3]`), "sorting moves existing result rows");
  await click("#table .sort");
  check(await column() === "10 9 100 b A" && await text("table") === "x109100bA", "third click restores original rows and heading");
  await run("RETURN '<img src=x onerror=alert(1)>' AS html");
  check((await text("table")).includes("<img") && await count("#table img") === 0, "text from the database stays text");
  await run("EXPLAIN MATCH (n:Person) RETURN n");
  check(await tab() === "plan" && (await text("plan")).includes("ProduceResults"), "EXPLAIN shows the plan");
  d = await run("MATCH (n RETURN n");
  check(d.error && await evaluate(`document.getElementById("message").className`) === "error", `a mistake is explained: ${d.error.split("\n")[0]}`);
  await evaluate(`document.getElementById("query").value = "RETURN 'set by a script'"`);
  await click("#run");
  await finished();
  check((await text("paint")).startsWith("RETURN 'set by a script'"), "what is run is what is seen");
  await run("RETURN 1", "{oops");
  check((await text("message")).includes("JSON object"), "so are broken parameters");
  await click('#history .past[data-edit="MATCH (n RETURN n"]');
  check(await editor() === "MATCH (n RETURN n", "a click in the history only fills the editor");

  section("Stopping");
  await run("UNWIND range(1, 5000) AS i CREATE (:Slow {i: i})");
  await setEditor("MATCH (a:Slow), (b:Slow), (c:Slow) WHERE a.i + b.i + c.i = -1 RETURN count(*)");
  await click("#run");
  await until(`document.querySelector("main").dataset.running === "on"`);
  await click("#run");
  check((await text("message")).includes("still running"), "one statement at a time");
  check(await text("summary") === "Running …", "a rejected second run leaves the query running");
  const t = performance.now();
  const stopping = await evaluate(`(() => {
    document.getElementById("stop").click();
    return document.querySelector("main").dataset.running === "on" &&
      document.getElementById("summary").textContent === "Stopping …";
  })()`);
  check(stopping, "Stop keeps the query active until the response");
  await finished();
  check(await evaluate(`document.querySelector("main").dataset.running === "off"`) &&
    (await text("summary")).includes("previous result"), "failed queries restore Run and keep the result");
  check((await text("message")) === "Stopped.", `Stop ends a long statement after ${(performance.now() - t).toFixed(0)} ms`);
  await run("MATCH (n:Slow) DELETE n");

  section("The picture");
  d = await run("MATCH (n:Person {name: 'Ada'}) RETURN n");
  await settled();
  d = await data();
  await mouse(at(+d.probeX, +d.probeY));
  await plot(`d.hovered === "0"`);
  await mouse(at(+d.probeX, +d.probeY), down, up);
  await plot(`d.selected === "0" && d.counted === "0"`);
  const details = await text("inspector");
  check(details.startsWith("Ada:Person") && details.includes("Engineer"), "a click shows a node's properties");
  check(details.includes("KNOWS →1") && details.includes("WORKS_ON →1"), "and how many relationships it has in the database");
  await press("inspector", "KNOWS →");
  await plot(`d.nodes === "2"`);
  await finished();
  check((await text("inspector")).includes("→ KNOWS Ben"), "relationships of one type can be loaded");
  await settled();
  d = await data();
  await mouse(at(+d.probeX, +d.probeY), down, up, down, up);
  await plot(`d.nodes === "4"`);
  await finished();
  check((await text("summary")).startsWith("2 nodes added"), "a double click loads all neighbours");
  await settled();
  await shot("expanded");
  await keys("Escape");
  await plot(`d.selected === "-1"`);
  d = await data();
  await mouse(at(+d.edgeX, +d.edgeY), down, up);
  await plot(`d.selected === "edge 0"`);
  const relationship = await text("inspector");
  check(relationship.startsWith("KNOWS") && relationship.includes("2019") && relationship.includes("from Ada"), "a click on a relationship shows its properties and ends");

  d = await data();
  const [x, y] = [+d.probeX, +d.probeY];
  await mouse(at(x, y), down, at(x + 60, y + 40), at(x + 120, y + 60), up);
  await settled();
  d = await data();
  check(Math.abs(d.probeX - x - 120) < 3 && Math.abs(d.probeY - y - 60) < 3, "a dragged node stays where it is dropped");
  await mouse(at(+d.probeX, +d.probeY), down, up);
  await plot(`d.selected === "0"`);
  await press("inspector", "Unpin");
  await settled();
  d = await data();
  check(Math.hypot(d.probeX - x - 120, d.probeY - y - 60) > 5, "and goes its own way once unpinned");
  let before = +d.zoom;
  await perform([{ type: "wheel", id: "wheel", actions: [{ type: "scroll", x: Math.round(x), y: Math.round(y), deltaX: 0, deltaY: -200 }] }]);
  await plot(`d.zoom > ${before * 1.5}`);
  await keys("0");
  await plot(`d.zoom < ${before * 1.5}`);
  check(true, "the wheel zooms, 0 fits everything again");
  before = +(await data()).probeX;
  await keys("Left");
  await plot(`Math.abs(d.probeX - ${before} - 60) < 1`);
  check(true, "arrow keys move the picture");
  await keys("Delete");
  await plot(`d.nodes === "3"`);
  check((await text("database")).startsWith("6 nodes"), "Delete takes a node out of the picture, not out of the database");
  await click("#rearrange");
  await settled();

  await run("CREATE (a:Twin {name: 'a'})-[:R {n: 1}]->(b:Twin {name: 'b'}), (a)-[:R {n: 2}]->(b), (b)-[:R {n: 3}]->(a), (a)-[:SELF]->(a) RETURN a, b");
  await settled();
  await shot("parallel");
  d = await data();
  check(d.edges === "4", "parallel relationships and a loop");
  const seen = new Set();
  // Straight down through the middle between the two nodes there are three relationships.
  const middle = await evaluate(`(r => r.top + r.height / 2)(document.getElementById("canvas").getBoundingClientRect())`);
  for (let dy = -90; dy <= 90; dy += 5) {
    await mouse(at(+d.edgeX, middle + dy), down, up);
    const s = (await data()).selected;
    if (s.startsWith("edge")) seen.add(s);
  }
  check(seen.size === 3, `each of the parallel ones can be clicked (${seen.size})`);

  section("Styles");
  d = await run("MATCH (n) WHERE NOT n:Twin RETURN n");
  await settled();
  const pixels = (rgb) => evaluate(`(() => { const c = document.getElementById("canvas"); const p = c.getContext("2d").getImageData(0, 0, c.width, c.height).data; let n = 0; for (let i = 0; i < p.length; i += 4) n += p[i] === ${rgb[0]} && p[i+1] === ${rgb[1]} && p[i+2] === ${rgb[2]}; return n; })()`);
  await evaluate(`(() => { const c = document.querySelector('[data-color="Person"]'); c.value = "#010203"; c.dispatchEvent(new Event("input", { bubbles: true })); })()`);
  await plot(`d.frames > ${(await data()).frames - 1}`);
  await new Promise((r) => setTimeout(r, 100));
  const person = await pixels([1, 2, 3]);
  check(person > 100, `a label's colour can be chosen (${person} pixels)`);
  await evaluate(`void (window.personEye = document.querySelector('[data-hide-label="Person"]'))`);
  await press("inspector", "Person");
  await press("inspector", "role");
  check(await evaluate(`document.querySelector(".choice .on").textContent`) === "role", "and its caption");
  await shot("styles");
  await click(`[data-hide-label="Person"]`);
  await new Promise((r) => setTimeout(r, 100));
  check(await pixels([1, 2, 3]) === 0, "a label can be hidden");
  check(await evaluate(`window.personEye.isConnected && window.personEye.textContent === "show" &&
    window.personEye.closest(".legend").classList.contains("off")`), "editing and hiding keep the same legend control");
  const typeToggle = await evaluate(`(() => {
    const eye = document.querySelector('[data-hide-type="KNOWS"]');
    eye.click();
    const hidden = eye.isConnected && eye.textContent === "show";
    eye.click();
    return hidden && eye.textContent === "hide" && window.personEye.textContent === "show";
  })()`);
  check(typeToggle, "relationship filters are independent of node filters");
  await click(`[data-hide-label="Person"]`);

  await focus("find");
  await type("chiara");
  await keys("Enter");
  await until(`document.getElementById("inspector").textContent.includes("Chiara")`);
  check((await data()).selected !== "-1", "finding a node selects it");

  section("Downloads and the rest");
  const saved = (what) => evaluate(`(() => { const a = document.querySelector('[data-download="${what}"]'); const stop = (e) => { e.preventDefault(); }; document.addEventListener("click", stop); a.click(); document.removeEventListener("click", stop); return a.href; })()`);
  const json = JSON.parse(decodeURIComponent((await saved("json")).split(",").slice(1).join(",")));
  check(json.nodes.length === 6 && json.rels.length === 7, "JSON has the whole graph");
  await run("MATCH (n:Person) RETURN n.name AS name, 'a,b' AS x ORDER BY name");
  check(decodeURIComponent((await saved("csv")).split(",").slice(1).join(",")) === 'name,x\r\nAda,"a,b"\r\nBen,"a,b"\r\nChiara,"a,b"\r\n', "CSV has the table");
  check((await saved("png")).startsWith("data:image/png;base64,"), "PNG has the picture");
  await run("MATCH (n:Project) RETURN n.name, n");
  await click("#tab-table");
  await click("#table .node");
  check(await tab() === "graph" && (await text("inspector")).includes("Project"), "a node in the table leads to the graph");
  await run("CREATE INDEX by_name FOR (p:Person) ON (p.name)");
  await until(`document.getElementById("indexes").textContent.includes("Person(name)")`);
  check(true, "the sidebar lists indexes");
  await click("#tab-graph");
  const [w, h] = await evaluate(`(c => c.width + " " + c.height)(document.getElementById("canvas"))`).then((s) => s.split(" ").map(Number));
  await page.resize(900, 1000, 2);
  await until(`document.getElementById("canvas").width !== ${w}`);
  const sharp = await evaluate(`(c => c.width / c.getBoundingClientRect().width)(document.getElementById("canvas"))`);
  check(Math.abs(sharp - 2) < 0.02, `the picture follows the window and the screen's resolution (${w} × ${h} before)`);
  await page.resize(1366, 768, 1);

  await page.reload();
  await until(`document.getElementById("plot")?.dataset.queries === "1"`);
  await finished();
  check((await text("history")).includes("CREATE INDEX") && await evaluate(`document.querySelector('[data-color="Person"]').value`) === "#010203", "history and styles survive a reload");

  d = await run("MATCH (n) DETACH DELETE n");
  await until(`document.getElementById("database").textContent.startsWith("0 nodes")`);
  check(!d.error && (await text("labels")).includes("none"), `deleting everything: ${await text("summary")}`);
  d = await run("UNWIND range(1, 3000) AS i CREATE (a:A {id: i})-[:R]->(b:B {id: i}) RETURN a, b");
  check(d.nodes === "6000" && d.edges === "3000", `6,000 nodes visible after ${(+d.visibleMs).toFixed(0)} ms`);
  await click("#pause");
  await new Promise((r) => setTimeout(r, 100));
  before = (await data()).frames;
  await new Promise((r) => setTimeout(r, 300));
  check((await data()).frames === before && await text("pause") === "Resume layout", "the layout can be paused");
  await click("#pause");
  check(await text("pause") === "Pause layout", "resuming restores the pause label");
  await click("#pause");
  check(await text("pause") === "Resume layout", "layout paused again before the next query");
  d = await run("MATCH (a:A)-[:R]->(b:B) RETURN a, b");
  check(d.nodes === "6000" && await text("pause") === "Pause layout", "a fresh query clears the previous pause state and label");
  await settled();

  section("Large force-directed layout");
  check(await evaluate('document.querySelector("#refine") === null'), "no hybrid layout offer overlay");
  d = await run("UNWIND range(1, 25000) AS i CREATE (a:LeftSide {id: i})-[:PAIR]->(b:RightSide {id: i}) RETURN a, b");
  check(d.nodes === "50000" && d.edges === "25000" && d.queries === d.settled, "50,000 nodes arrive settled from the server force layout");
  const px = +d.probeX, py = +d.probeY;
  // Zoom until the probe has its own hit target, testing both fast and crisp zoom modes.
  check((await text("zoom-mode")) === "Zoom: crisp", "zoom defaults to crisp mode");
  await click("#zoom-mode");
  check(await evaluate(`document.querySelector("#zoom-mode").classList.contains("on") && localStorage.getItem("boxer.zoom") === "fast"`) &&
    (await text("zoom-mode")) === "Zoom: fast", "zoom switches to fast preview mode");
  await perform([{ type: "wheel", id: "wheel", actions: Array(3).fill({ type: "scroll", x: Math.round(px), y: Math.round(py), deltaX: 0, deltaY: -200 }) }]);
  await plot(`d.zoom > ${+d.zoom * 5}`);
  // Wait for debounced crisp redraw after CSS zoom preview.
  await new Promise((r) => setTimeout(r, 250));
  const probe = await data();
  await mouse(at(+probe.probeX, +probe.probeY), down, at(px + 70, py + 40), up);
  await plot(`Math.abs(d.probeX - ${px + 70}) < 2`);
  check(true, "large force layout supports smooth zoom and node dragging");
  await click("#zoom-mode");
  check((await text("zoom-mode")) === "Zoom: crisp", "zoom switches back to crisp mode");
  const crisp = await evaluate(`(async () => {
    const canvas = document.querySelector("#canvas"), d = document.querySelector("#plot").dataset;
    const frame = +d.frames;
    canvas.dispatchEvent(new WheelEvent("wheel", {bubbles:true, cancelable:true, deltaY:60, clientX:400, clientY:300}));
    await new Promise(requestAnimationFrame);
    return +d.frames > frame && d.zoomPreview === "1" && +d.zoomLinks > 0 && !canvas.style.transform;
  })()`);
  check(crisp, "crisp zoom redraws local relationships at the current scale");
  await plot('d.zoomPreview === "0"');
  await click("#rearrange");
  await plot(`Math.abs(d.probeX - ${px}) < 2 && Math.abs(d.probeY - ${py}) < 2`, 30_000);
  check(true, "Rearrange recomputes the force layout on the server");
  await run("MATCH (n:LeftSide) RETURN n LIMIT 2");
  await settled();
  check((await data()).nodes === "2", "a new query replaces the large graph cleanly");
  const small = await data();
  check(+signals > 0 && +effects > 0 && [d, small].every(result =>
    result.signals === signals && result.effects === effects),
    `Polder stays at ${signals} signals and ${effects} effects across small and large results`);
} catch (e) {
  check(false, e.message);
} finally {
  await page?.close();
  server.kill();
}
console.log(`\n${passed} passed, ${failed} failed`);
process.exit(failed ? 1 : 0);
