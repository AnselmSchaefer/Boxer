// Adds a sample network (people, companies, projects, cities) to a running Boxer, whatever is in
// its database already. Existing nodes are not touched. Run it again for more.
//   node scripts/sample.mjs [nodes=100000] [http://127.0.0.1:8096]
// A second, temporary in-memory server generates the network (server/src/sample.rs).
import { startServer } from "./server.mjs";

const nodes = Number(process.argv[2] ?? 100_000);
const target = (process.argv[3] ?? "http://127.0.0.1:8096").replace(/\/$/, "");
if (!Number.isInteger(nodes) || nodes < 10 || nodes > 100_000) {
  console.error("Between 10 and 100,000 nodes at a time.");
  process.exit(2);
}

async function cypher(url, query, params = {}, connect = false) {
  const r = await fetch(url + "/api/cypher", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ query, params, connect }) });
  const answer = await r.json();
  if (!r.ok) throw new Error(`${query}: ${answer.error}`);
  return answer;
}

const schema = async () => (await fetch(target + "/api/schema")).json();
const before = await schema().catch(() => { console.error(`No Boxer at ${target}. Start it first: npm start`); process.exit(1); });

const source = await startServer({ db: ":memory:", sample: nodes, port: 0 });
const url = source.url.replace(/\/$/, "");
let graph;
try {
  // With the relationships among the nodes.
  graph = (await cypher(url, "MATCH (n) RETURN n LIMIT 100000", {}, true)).graph;
  const all = await (await fetch(url + "/api/schema")).json();
  if (graph.nodes.length !== all.nodes || graph.rels.length !== all.relationships) throw new Error("the sample did not arrive whole");
} finally {
  source.kill();
}

const batches = function* (rows) { for (let i = 0; i < rows.length; i += 5_000) yield rows.slice(i, i + 5_000); };
const groups = (items, key) => Map.groupBy(items, key);
const byId = new Map(graph.nodes.map((n) => [n.id, n]));
// The sample's own numbers go on after those that are there, so links never reach older nodes.
const first = {};
for (const [label, list] of groups(graph.nodes, (n) => n.labels[0])) {
  await cypher(target, `CREATE INDEX ${label.toLowerCase()}_id IF NOT EXISTS FOR (n:${label}) ON (n.id)`);
  const max = (await cypher(target, `MATCH (n:${label}) WHERE n.id IS NOT NULL RETURN max(toInteger(n.id))`)).rows[0]?.[0];
  first[label] = Number.isInteger(parseInt(max)) ? parseInt(max) + 1 : 0;
  const rows = list.map((n) => ({ ...n.props, id: n.props.id + first[label] }));
  for (const batch of batches(rows)) await cypher(target, `UNWIND $rows AS r CREATE (n:${label}) SET n = r`, { rows: batch });
  console.log(`${label}: ${rows.length}`);
}
const ends = (r) => [byId.get(r.start), byId.get(r.end)];
for (const [, list] of groups(graph.rels, (r) => `${ends(r)[0].labels[0]} ${r.type} ${ends(r)[1].labels[0]}`)) {
  const [from, to] = ends(list[0]).map((n) => n.labels[0]);
  const rows = list.map((r) => { const [s, t] = ends(r); return { s: s.props.id + first[from], t: t.props.id + first[to], since: r.props.since }; });
  for (const batch of batches(rows)) {
    await cypher(target, `UNWIND $rows AS r MATCH (a:${from} {id: r.s}), (b:${to} {id: r.t}) CREATE (a)-[:${list[0].type} {since: r.since}]->(b)`, { rows: batch });
  }
  console.log(`${list[0].type}: ${rows.length}`);
}
const after = await schema();
console.log(`${before.nodes} → ${after.nodes} nodes, ${before.relationships} → ${after.relationships} relationships in ${after.database}`);
if (after.nodes - before.nodes !== graph.nodes.length || after.relationships - before.relationships !== graph.rels.length) {
  console.error(`Expected ${graph.nodes.length} new nodes and ${graph.rels.length} new relationships.`);
  process.exit(1);
}
