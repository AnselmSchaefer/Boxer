//! The console: runs Cypher and answers with a table and a graph.
//!
//! The text may hold several statements separated by `;`. They run in order on one connection, and
//! the answer shows the last one, with the write counters of all of them. Every value of its
//! result is walked (lists, maps and paths too): nodes, relationships and paths become the graph,
//! and every row also becomes a line of the table, cells as Neo4j-style display strings. Two extra
//! reads may follow:
//!
//! - **endpoints**: a relationship whose start or end node is not in the result (`MATCH ()-[r]->()
//!   RETURN r`) fetches those nodes, so every drawn edge has both ends;
//! - **connect** (on by default, like Neo4j Browser's "connect result nodes"): the relationships
//!   among the result's nodes, so `MATCH (n:Person) RETURN n LIMIT 50` shows how they link.
//!
//! These are conveniences: if one fails, the statement's own result still stands and `notes` says
//! what is missing.
//!
//! Statements run as written, including writes, schema changes, `EXPLAIN` and `PROFILE`, unless
//! the server is read-only (`BOXER_READ_ONLY`). Each statement commits on its own; relate has no
//! `BEGIN` in Cypher.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use base64::prelude::*;
use relate::{Connection, QueryResult, QueryType, Value};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{Map, Value as Json, json};

/// How much one run may return.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Rows kept from a statement (relate stops reading past it and marks the result truncated).
    pub max_rows: usize,
    /// Rows sent as table lines.
    pub table_rows: usize,
    /// Nodes in the graph; relationships are capped at four times this.
    pub max_nodes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_rows: 20_000_000, table_rows: 1_000, max_nodes: 10_000_000 }
    }
}

/// Binary wire magic for compact Cypher answers (`BXG1` + `u32` meta len + JSON meta + packed columns).
pub const BINARY_GRAPH_MAGIC: &[u8; 4] = b"BXG1";

/// The encoded answer plus what the handler reports in `Server-Timing`.
#[derive(Debug)]
pub struct Answer {
    pub json: String,
    /// Present when `binary: true` and compact columnar encoding was selected.
    pub binary: Option<Vec<u8>>,
    /// The user's statements.
    pub query_ms: f64,
    /// The endpoint and connect reads.
    pub extra_ms: f64,
    /// Server-side force-directed layout for large compact graphs (0 for small graphs).
    pub layout_ms: f64,
    pub encode_ms: f64,
}

/// Nodes and relationships in first-seen order, each once.
#[derive(Default)]
struct Collected<'a> {
    nodes: Vec<&'a relate::Node>,
    node_ids: HashSet<i64>,
    rels: Vec<&'a relate::Relationship>,
    rel_ids: HashSet<i64>,
    truncated: bool,
    max_nodes: usize,
}

impl<'a> Collected<'a> {
    fn node(&mut self, n: &'a relate::Node) {
        if self.node_ids.contains(&n.id) {
            return;
        }
        if self.nodes.len() >= self.max_nodes {
            self.truncated = true;
            return;
        }
        self.node_ids.insert(n.id);
        self.nodes.push(n);
    }

    fn rel(&mut self, r: &'a relate::Relationship) {
        if self.rel_ids.contains(&r.id) {
            return;
        }
        if self.rels.len() >= self.max_nodes * 4 {
            self.truncated = true;
            return;
        }
        self.rel_ids.insert(r.id);
        self.rels.push(r);
    }

    fn walk(&mut self, v: &'a Value) {
        match v {
            Value::Node(n) => self.node(n),
            Value::Relationship(r) => self.rel(r),
            Value::Path(p) => {
                p.nodes.iter().for_each(|n| self.node(n));
                p.rels.iter().for_each(|r| self.rel(r));
            }
            Value::List(xs) => xs.iter().for_each(|x| self.walk(x)),
            Value::Map(m) => m.iter().for_each(|(_, x)| self.walk(x)),
            _ => {}
        }
    }

    fn walk_all(&mut self, r: &'a QueryResult) {
        r.rows.iter().flatten().for_each(|v| self.walk(v));
    }

    fn has_both_ends(&self, r: &relate::Relationship) -> bool {
        self.node_ids.contains(&r.start) && self.node_ids.contains(&r.end)
    }

    /// Node ids that relationships point at but the result does not contain.
    fn missing_endpoints(&self) -> Vec<i64> {
        let ids: HashSet<i64> =
            self.rels.iter().flat_map(|r| [r.start, r.end]).filter(|id| !self.node_ids.contains(id)).collect();
        ids.into_iter().collect()
    }
}

/// JSON parameters -> relate values.
fn param(v: &Json) -> Value {
    match v {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n.as_i64().map_or_else(|| Value::Float(n.as_f64().unwrap_or(f64::NAN)), Value::Int),
        Json::String(s) => Value::String(s.as_str().into()),
        Json::Array(xs) => Value::List(xs.iter().map(param).collect::<Vec<_>>().into()),
        Json::Object(m) => Value::map(m.iter().map(|(k, v)| (k.clone(), param(v))).collect::<BTreeMap<_, _>>()),
    }
}

// ---------- encoding, written straight from relate's values (a result can be 100 000 nodes) ----------

/// A property value: numbers, strings, booleans and lists of them stay typed; anything else
/// (dates, points) becomes its display string.
struct Prop<'a>(&'a Value);

impl Serialize for Prop<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Null => s.serialize_unit(),
            Value::Bool(b) => s.serialize_bool(*b),
            Value::Int(i) => s.serialize_i64(*i),
            Value::Float(f) if f.is_finite() => s.serialize_f64(*f),
            Value::String(t) => s.serialize_str(t),
            Value::List(xs) => {
                let mut seq = s.serialize_seq(Some(xs.len()))?;
                for x in xs.iter() {
                    seq.serialize_element(&Prop(x))?;
                }
                seq.end()
            }
            other => s.serialize_str(&other.to_display_string()),
        }
    }
}

struct Props<'a>(&'a relate::PropertyMap);

impl Serialize for Props<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in self.0.iter() {
            m.serialize_entry(k, &Prop(v))?;
        }
        m.end()
    }
}

#[derive(serde::Serialize)]
struct NodeOut<'a> {
    id: i64,
    labels: &'a [String],
    props: Props<'a>,
}

#[derive(serde::Serialize)]
struct RelOut<'a> {
    id: i64,
    r#type: &'a str,
    start: i64,
    end: i64,
    props: Props<'a>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CompactGraph {
    nodes: usize,
    rels: usize,
    label_sets: Vec<Vec<String>>,
    node_ids: String,
    node_labels: String,
    rel_types: Vec<String>,
    rel_ids: String,
    rel_type: String,
    rel_ends: String,
    /// Base64 of `nodes` little-endian `(f32, f32)` force-directed `(x, y)` coordinates.
    positions: String,
    prop_keys: Vec<String>,
    label_prop_keys: BTreeMap<String, Vec<String>>,
}

#[derive(serde::Serialize)]
struct GraphOut<'a> {
    nodes: Vec<NodeOut<'a>>,
    rels: Vec<RelOut<'a>>,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    compact: Option<CompactGraph>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AnswerOut<'a> {
    /// How many statements ran.
    statements: usize,
    columns: &'a [String],
    rows: Vec<Vec<String>>,
    /// The node ids behind the cells of `rows` (null for other cells); empty if there are none.
    cell_nodes: Vec<Vec<Option<i64>>>,
    row_count: usize,
    truncated: bool,
    query_type: &'static str,
    stats: Json,
    /// `EXPLAIN` / `PROFILE`: the operator tree, one line per operator.
    plan: Option<Vec<String>>,
    notes: Vec<String>,
    graph: GraphOut<'a>,
}

const CELL_CHARS: usize = 2_000;

fn node_id(v: &Value) -> Option<i64> {
    match v {
        Value::Node(n) => Some(n.id),
        _ => None,
    }
}

/// A table cell: strings bare, everything else as Cypher writes it.
fn cell(v: &Value) -> String {
    let mut s = String::new();
    match v {
        Value::String(t) => s.push_str(t),
        other => write_value(other, &mut s),
    }
    if s.len() > CELL_CHARS {
        s.truncate(s.floor_char_boundary(CELL_CHARS));
        s.push('…');
    }
    s
}

/// relate's display string leaves out the properties of nodes and relationships.
fn write_value(v: &Value, out: &mut String) {
    // The caller cuts the text here anyway.
    if out.len() > CELL_CHARS {
        return;
    }
    match v {
        Value::Node(n) => write_node(n, out),
        Value::Relationship(r) => write_rel(r, out),
        Value::Path(p) => {
            for (i, n) in p.nodes.iter().enumerate() {
                write_node(n, out);
                if let Some(r) = p.rels.get(i) {
                    let forward = r.start == n.id;
                    out.push_str(if forward { "-" } else { "<-" });
                    write_rel(r, out);
                    out.push_str(if forward { "->" } else { "-" });
                }
            }
        }
        Value::List(xs) => {
            out.push('[');
            for (i, x) in xs.iter().enumerate() {
                out.push_str(if i > 0 { ", " } else { "" });
                write_value(x, out);
            }
            out.push(']');
        }
        Value::Map(m) => write_props(m.iter(), out),
        Value::String(t) => {
            out.push('\'');
            out.push_str(&t.replace('\\', "\\\\").replace('\'', "\\'"));
            out.push('\'');
        }
        other => out.push_str(&other.to_display_string()),
    }
}

fn write_node(n: &relate::Node, out: &mut String) {
    out.push('(');
    n.labels().iter().for_each(|l| out.extend([":", l]));
    if n.properties().len() > 0 {
        out.push(' ');
        write_props(n.properties().iter(), out);
    }
    out.push(')');
}

fn write_rel(r: &relate::Relationship, out: &mut String) {
    out.extend(["[:", r.rel_type()]);
    if r.properties().len() > 0 {
        out.push(' ');
        write_props(r.properties().iter(), out);
    }
    out.push(']');
}

fn write_props<'a, K: AsRef<str> + 'a>(props: impl Iterator<Item = (K, &'a Value)>, out: &mut String) {
    out.push('{');
    for (i, (k, v)) in props.enumerate() {
        out.extend([if i > 0 { ", " } else { "" }, k.as_ref(), ": "]);
        write_value(v, out);
    }
    out.push('}');
}

fn query_type(t: QueryType) -> &'static str {
    match t {
        QueryType::Read => "r",
        QueryType::Write => "w",
        QueryType::ReadWrite => "rw",
        QueryType::Schema => "s",
    }
}

/// Counters that are not zero, camelCase like Neo4j's.
fn stats_json(s: &relate::QueryStats) -> Json {
    let all = [
        ("nodesCreated", s.nodes_created),
        ("nodesDeleted", s.nodes_deleted),
        ("relationshipsCreated", s.relationships_created),
        ("relationshipsDeleted", s.relationships_deleted),
        ("propertiesSet", s.properties_set),
        ("propertiesRemoved", s.properties_removed),
        // Labels put on / taken off nodes, as Neo4j counts them (relate's `labels_added` counts
        // label names new to the store).
        ("labelsAdded", s.node_labels_added),
        ("labelsRemoved", s.node_labels_removed),
        ("indexesAdded", s.indexes_added),
        ("indexesRemoved", s.indexes_removed),
        ("constraintsAdded", s.constraints_added),
        ("constraintsRemoved", s.constraints_removed),
    ];
    Json::Object(all.into_iter().filter(|(_, v)| *v != 0).map(|(k, v)| (k.to_string(), json!(v))).collect())
}

fn plan_lines(node: &relate::PlanNode, depth: usize, out: &mut Vec<String>) {
    let mut line = format!("{}{}", "  ".repeat(depth), node.operator);
    if !node.details.is_empty() {
        line.push_str(&format!("  {}", node.details));
    }
    if let Some(rows) = node.estimated_rows() {
        line.push_str(&format!("  · est. {rows} rows"));
    }
    if let Some(m) = &node.metrics {
        if let Some(rows) = m.rows {
            line.push_str(&format!("  · {rows} rows"));
        }
        line.push_str(&format!("  · {} db hits  · {:.2} ms", m.db_hits, m.time_ns as f64 / 1e6));
    }
    out.push(line);
    for child in &node.children {
        plan_lines(child, depth + 1, out);
    }
}

// ---------- running ----------

/// Up to this many nodes, the connect read tests both ends in the database. `IN $ids` is a linear
/// scan per relationship in relate (100 000 ids took 40 s), so beyond it every relationship
/// leaving a result node is read and the other end is tested here.
const CONNECT_IN_DB: usize = 200;
/// Maximum node ids per `UNWIND $ids` batch, staying well below relate's 256 MB single-value limit.
const CONNECT_CHUNK: usize = 50_000;
/// Above this size, `compact: true` callers receive columnar base64 topology without inline props.
const COMPACT_NODES: usize = 20_000;
const COMPACT_RELS: usize = 40_000;
const SAMPLE_PROPS: usize = 2_000;

fn with_ids(c: &mut Connection, query: &str, ids: Vec<i64>) -> relate::Result<QueryResult> {
    let ids = Value::List(ids.into_iter().map(Value::Int).collect::<Vec<_>>().into());
    c.query_with_params(query, BTreeMap::from([("ids".to_string(), ids)]))
}

fn encode_i64s(xs: impl Iterator<Item = i64>, len: usize) -> String {
    let mut bytes = Vec::with_capacity(len * 8);
    for x in xs {
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    BASE64_STANDARD.encode(&bytes)
}

fn encode_u16s(xs: impl Iterator<Item = u16>, len: usize) -> String {
    let mut bytes = Vec::with_capacity(len * 2);
    for x in xs {
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    BASE64_STANDARD.encode(&bytes)
}

fn encode_u32s(xs: impl Iterator<Item = u32>, len: usize) -> String {
    let mut bytes = Vec::with_capacity(len * 4);
    for x in xs {
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    BASE64_STANDARD.encode(&bytes)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BinaryCompactMeta {
    nodes: usize,
    rels: usize,
    label_sets: Vec<Vec<String>>,
    rel_types: Vec<String>,
    has_positions: bool,
    prop_keys: Vec<String>,
    label_prop_keys: BTreeMap<String, Vec<String>>,
}

#[derive(serde::Serialize)]
struct BinaryGraphOut {
    truncated: bool,
    compact: BinaryCompactMeta,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BinaryAnswerMeta<'a> {
    statements: usize,
    columns: &'a [String],
    rows: Vec<Vec<String>>,
    cell_nodes: Vec<Vec<Option<i64>>>,
    row_count: usize,
    truncated: bool,
    query_type: &'static str,
    stats: Json,
    plan: Option<Vec<String>>,
    notes: Vec<String>,
    graph: BinaryGraphOut,
}

pub(crate) fn encode_f32_pairs_raw(x: &[f64], y: &[f64], out: &mut Vec<u8>) {
    out.reserve(x.len() * 8);
    for (&px, &py) in x.iter().zip(y) {
        out.extend_from_slice(&(px as f32).to_le_bytes());
        out.extend_from_slice(&(py as f32).to_le_bytes());
    }
}

pub(crate) fn encode_f32_pairs(x: &[f64], y: &[f64]) -> String {
    let mut bytes = Vec::with_capacity(x.len() * 8);
    encode_f32_pairs_raw(x, y, &mut bytes);
    BASE64_STANDARD.encode(&bytes)
}

/// Runs the statements in `text` with `params`. The error is what the user should read.
///
/// `stopped` says why the request has to end, once it has to.
pub fn run(
    c: &mut Connection,
    text: &str,
    params: &Map<String, Json>,
    connect: bool,
    compact: bool,
    limits: Limits,
    stopped: &dyn Fn() -> Option<String>,
) -> Result<Answer, String> {
    run_with_readers(c, text, params, connect, compact, false, limits, stopped, None)
}

type Readers<'a> = (&'a crate::graph::Graph, &'a crate::running::Ticket);

/// As in the serial path, these are supplementary reads after the original
/// statements commit. Only the server can supply extra connections to the same DB.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_with_readers(
    c: &mut Connection,
    text: &str,
    params: &Map<String, Json>,
    connect: bool,
    compact: bool,
    binary: bool,
    limits: Limits,
    stopped: &dyn Fn() -> Option<String>,
    readers: Option<Readers<'_>>,
) -> Result<Answer, String> {
    let statements = relate::split_executable_statements(text);
    let n = statements.len();
    let params: BTreeMap<String, Value> = params.iter().map(|(k, v)| (k.clone(), param(v))).collect();
    let t = Instant::now();
    let mut stats = relate::QueryStats::default();
    let mut last = None;
    let mut failed = None;
    c.set_max_rows(Some(limits.max_rows));
    for (i, statement) in statements.iter().enumerate() {
        if let Some(why) = stopped() {
            failed = Some(why);
            break;
        }
        match c.query_with_params(statement, params.clone()) {
            Ok(r) => {
                stats.merge(&r.stats);
                last = Some(r);
            }
            Err(e) if n > 1 => {
                failed = Some(format!("statement {} of {n}: {e}", i + 1));
                break;
            }
            Err(e) => {
                failed = Some(e.to_string());
                break;
            }
        }
    }
    c.set_max_rows(None);
    if let Some(mut message) = failed {
        message = stopped().unwrap_or(message);
        if stats != relate::QueryStats::default() {
            message.push_str("\nThe statements before it have been applied.");
        }
        return Err(message);
    }
    let result = last.ok_or("There is no statement to run.")?;
    let query_ms = t.elapsed().as_secs_f64() * 1e3;

    let t = Instant::now();
    let mut notes = Vec::new();
    // Declared before `g`, which borrows from both.
    let (mut endpoints, mut connected) = (Vec::new(), Vec::new());
    let mut g = Collected { max_nodes: limits.max_nodes, ..Collected::default() };
    g.walk_all(&result);
    let missing = g.missing_endpoints();
    if !missing.is_empty() {
        for chunk in missing.chunks(CONNECT_CHUNK) {
            if stopped().is_some() {
                break;
            }
            match with_ids(c, "UNWIND $ids AS i MATCH (n) WHERE id(n) = i RETURN n", chunk.to_vec()) {
                Ok(r) => endpoints.push(r),
                Err(e) => {
                    notes.push(format!("Some end nodes could not be read: {e}"));
                    break;
                }
            }
        }
        for r in &endpoints {
            g.walk_all(r);
        }
    }

    let use_compact = compact && (g.nodes.len() > COMPACT_NODES || g.rels.len() > COMPACT_RELS);
    struct BinaryCompactPayload {
        meta: BinaryCompactMeta,
        node_labels: Vec<u16>,
        rel_ids: Vec<i64>,
        rel_type: Vec<u16>,
        rel_ends: Vec<u32>,
        positions_raw: Vec<u8>,
    }
    let mut compact_graph = None;
    let mut binary_payload = None;
    let mut layout_ms = 0.0;

    if use_compact {
        let max_rels = limits.max_nodes * 4;
        let node_index: HashMap<i64, u32> =
            g.nodes.iter().enumerate().map(|(i, n)| (n.id, i as u32)).collect();
        let mut rel_types: Vec<String> = Vec::new();
        let mut rel_type_map: HashMap<String, u16> = HashMap::new();
        let mut rel_ids: Vec<i64> = Vec::new();
        let mut rel_type: Vec<u16> = Vec::new();
        let mut rel_src: Vec<u32> = Vec::new();
        let mut rel_dst: Vec<u32> = Vec::new();
        let mut rel_ends: Vec<u32> = Vec::new();
        let mut seen_rels: HashSet<i64> = HashSet::with_capacity(g.rels.len());

        let mut push_rel = |rid: i64, rtype: &str, start: i64, end: i64, truncated: &mut bool| -> bool {
            let (Some(&s), Some(&t)) = (node_index.get(&start), node_index.get(&end)) else {
                return true;
            };
            if !seen_rels.insert(rid) {
                return true;
            }
            if rel_ids.len() >= max_rels {
                *truncated = true;
                return false;
            }
            let ti = match rel_type_map.get(rtype) {
                Some(&i) => i,
                None => {
                    let i = rel_types.len().min(u16::MAX as usize) as u16;
                    if (i as usize) == rel_types.len() {
                        rel_types.push(rtype.to_string());
                        rel_type_map.insert(rtype.to_string(), i);
                    }
                    i
                }
            };
            rel_ids.push(rid);
            rel_type.push(ti);
            rel_src.push(s);
            rel_dst.push(t);
            rel_ends.push(s);
            rel_ends.push(t);
            true
        };

        let mut rels_full = false;
        for r in &g.rels {
            if !push_rel(r.id, r.rel_type(), r.start, r.end, &mut g.truncated) {
                rels_full = true;
                break;
            }
        }
        if connect && g.nodes.len() > 1 && !rels_full {
            const LINKS: &str = "UNWIND $ids AS i MATCH (a)-[r]->(b) WHERE id(a) = i RETURN id(r), type(r), id(a), id(b)";
            let mut accept = |result: relate::Result<QueryResult>| {
                let r = match result {
                    Ok(r) => r,
                    Err(e) => {
                        notes.push(format!("The relationships among the nodes could not be read: {e}"));
                        return false;
                    }
                };
                for row in &r.rows {
                    if let [Value::Int(rid), Value::String(rtype), Value::Int(start), Value::Int(end)] = &row[..] {
                        if !push_rel(*rid, rtype, *start, *end, &mut g.truncated) {
                            return false;
                        }
                    }
                }
                true
            };
            let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(6);
            let ids = |chunk: &[&relate::Node]| chunk.iter().map(|n| n.id).collect::<Vec<i64>>();
            if let Some((graph, ticket)) = readers.filter(|_| workers > 1 && g.nodes.len() > CONNECT_CHUNK) {
                // Bound the number of rows in flight. Join in input order because
                // changing adjacency order changes the radial start and force sums.
                const BATCH: usize = 12_500;
                for wave in g.nodes.chunks(workers * BATCH) {
                    if stopped().is_some() {
                        break;
                    }
                    let more = std::thread::scope(|scope| {
                        let jobs: Vec<_> = wave.chunks(BATCH).map(|chunk| {
                            let ids = ids(chunk);
                            scope.spawn(move || graph.with_connection(|reader| {
                                ticket.track_reader(reader.cancel_handle());
                                if ticket.stopped().is_some() {
                                    return Ok(None);
                                }
                                with_ids(reader, LINKS, ids).map(Some)
                            }))
                        }).collect();
                        jobs.into_iter().all(|job| match job.join().expect("link reader") {
                            Ok(Some(r)) => accept(Ok(r)),
                            Ok(None) => false,
                            Err(e) => accept(Err(e)),
                        })
                    });
                    if !more {
                        break;
                    }
                }
            } else {
                for chunk in g.nodes.chunks(CONNECT_CHUNK) {
                    if stopped().is_some() || !accept(with_ids(c, LINKS, ids(chunk))) {
                        break;
                    }
                }
            }
        }
        drop(seen_rels);
        drop(node_index);

        if let Some(why) = stopped() {
            return Err(if stats == relate::QueryStats::default() { why } else { format!("{why}\nThe statements have been applied.") });
        }

        let t_layout = Instant::now();
        let mut sim = boxer_layout::Sim::new(g.nodes.len(), &rel_src, &rel_dst, None);
        drop((rel_src, rel_dst));
        while !sim.settled() {
            if let Some(why) = stopped() {
                return Err(if stats == relate::QueryStats::default() { why } else { format!("{why}\nThe statements have been applied.") });
            }
            sim.step();
        }
        layout_ms = t_layout.elapsed().as_secs_f64() * 1e3;
        let mut positions_raw = Vec::new();
        let positions = if binary {
            encode_f32_pairs_raw(&sim.x, &sim.y, &mut positions_raw);
            String::new()
        } else {
            encode_f32_pairs(&sim.x, &sim.y)
        };
        drop(sim);

        let mut label_sets: Vec<Vec<String>> = Vec::new();
        let mut label_set_map: HashMap<&[String], u16> = HashMap::new();
        let mut node_labels: Vec<u16> = Vec::with_capacity(g.nodes.len());
        for n in &g.nodes {
            let ls = n.labels();
            let idx = match label_set_map.get(ls) {
                Some(&i) => i,
                None => {
                    let i = label_sets.len().min(u16::MAX as usize) as u16;
                    if (i as usize) == label_sets.len() {
                        label_sets.push(ls.to_vec());
                        label_set_map.insert(ls, i);
                    }
                    i
                }
            };
            node_labels.push(idx);
        }

        let mut prop_keys: BTreeSet<String> = BTreeSet::new();
        for n in g.nodes.iter().take(SAMPLE_PROPS) {
            for (k, _) in n.properties().iter() {
                prop_keys.insert(k.to_string());
            }
        }
        for r in g.rels.iter().take(SAMPLE_PROPS) {
            for (k, _) in r.properties().iter() {
                prop_keys.insert(k.to_string());
            }
        }
        let mut label_counts: HashMap<&str, usize> = HashMap::new();
        let mut label_keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for n in &g.nodes {
            for l in n.labels() {
                let count = label_counts.entry(l.as_str()).or_default();
                if *count < SAMPLE_PROPS {
                    *count += 1;
                    let set = label_keys.entry(l.clone()).or_default();
                    for (k, _) in n.properties().iter() {
                        set.insert(k.to_string());
                    }
                }
            }
        }
        let label_prop_keys: BTreeMap<String, Vec<String>> = label_keys
            .into_iter()
            .map(|(k, v)| {
                prop_keys.extend(v.iter().cloned());
                (k, v.into_iter().collect())
            })
            .collect();

        if binary {
            binary_payload = Some(BinaryCompactPayload {
                meta: BinaryCompactMeta {
                    nodes: g.nodes.len(),
                    rels: rel_ids.len(),
                    label_sets,
                    rel_types,
                    has_positions: !positions_raw.is_empty(),
                    prop_keys: prop_keys.into_iter().collect(),
                    label_prop_keys,
                },
                node_labels,
                rel_ids,
                rel_type,
                rel_ends,
                positions_raw,
            });
        } else {
            compact_graph = Some(CompactGraph {
                nodes: g.nodes.len(),
                rels: rel_ids.len(),
                label_sets,
                node_ids: encode_i64s(g.nodes.iter().map(|n| n.id), g.nodes.len()),
                node_labels: encode_u16s(node_labels.into_iter(), g.nodes.len()),
                rel_types,
                rel_ids: encode_i64s(rel_ids.iter().copied(), rel_ids.len()),
                rel_type: encode_u16s(rel_type.iter().copied(), rel_type.len()),
                rel_ends: encode_u32s(rel_ends.iter().copied(), rel_ends.len()),
                positions,
                prop_keys: prop_keys.into_iter().collect(),
                label_prop_keys,
            });
        }
    } else if connect && g.nodes.len() > 1 {
        let ids: Vec<i64> = g.nodes.iter().map(|n| n.id).collect();
        if ids.len() <= CONNECT_IN_DB {
            match with_ids(c, "UNWIND $ids AS i MATCH (a)-[r]->(b) WHERE id(a) = i AND id(b) IN $ids RETURN r", ids) {
                Ok(r) => connected.push(r),
                Err(e) => notes.push(format!("The relationships among the nodes could not be read: {e}")),
            }
        } else {
            for chunk in ids.chunks(CONNECT_CHUNK) {
                if stopped().is_some() {
                    break;
                }
                match with_ids(c, "UNWIND $ids AS i MATCH (a)-[r]->() WHERE id(a) = i RETURN r", chunk.to_vec()) {
                    Ok(r) => connected.push(r),
                    Err(e) => {
                        notes.push(format!("The relationships among the nodes could not be read: {e}"));
                        break;
                    }
                }
            }
        }
        for r in &connected {
            for v in r.rows.iter().flatten() {
                if let Value::Relationship(rel) = v
                    && g.has_both_ends(rel)
                {
                    g.rel(rel);
                }
            }
        }
    }
    if let Some(why) = stopped() {
        // Whatever the statements changed is done, only the picture is missing.
        return Err(if stats == relate::QueryStats::default() { why } else { format!("{why}\nThe statements have been applied.") });
    }
    let extra_ms = t.elapsed().as_secs_f64() * 1e3 - layout_ms;

    let t = Instant::now();
    if let Some(payload) = binary_payload {
        let meta = BinaryAnswerMeta {
            statements: n,
            columns: &result.header.columns,
            rows: result.rows.iter().take(limits.table_rows).map(|row| row.iter().map(cell).collect()).collect(),
            cell_nodes: if result.rows.iter().take(limits.table_rows).flatten().any(|v| node_id(v).is_some()) {
                result.rows.iter().take(limits.table_rows).map(|row| row.iter().map(node_id).collect()).collect()
            } else {
                Vec::new()
            },
            row_count: result.rows.len(),
            truncated: result.truncated(),
            query_type: query_type(result.header.query_type),
            stats: stats_json(&stats),
            plan: result.plan.as_ref().map(|p| {
                let mut lines = Vec::new();
                plan_lines(&p.root, 0, &mut lines);
                lines
            }),
            notes,
            graph: BinaryGraphOut { truncated: g.truncated, compact: payload.meta },
        };
        let meta_bytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
        let data_bytes = g.nodes.len() * (8 + 2)
            + payload.rel_ids.len() * (8 + 2 + 8)
            + payload.positions_raw.len();
        let mut buf = Vec::with_capacity(8 + meta_bytes.len() + data_bytes);
        buf.extend_from_slice(BINARY_GRAPH_MAGIC);
        buf.extend_from_slice(&(meta_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(&meta_bytes);
        for node in &g.nodes {
            buf.extend_from_slice(&node.id.to_le_bytes());
        }
        for label in payload.node_labels {
            buf.extend_from_slice(&label.to_le_bytes());
        }
        for rid in payload.rel_ids {
            buf.extend_from_slice(&rid.to_le_bytes());
        }
        for rt in payload.rel_type {
            buf.extend_from_slice(&rt.to_le_bytes());
        }
        for end in payload.rel_ends {
            buf.extend_from_slice(&end.to_le_bytes());
        }
        buf.extend_from_slice(&payload.positions_raw);
        return Ok(Answer {
            json: String::new(),
            binary: Some(buf),
            query_ms,
            extra_ms,
            layout_ms,
            encode_ms: t.elapsed().as_secs_f64() * 1e3,
        });
    }
    let graph = if let Some(compact) = compact_graph {
        GraphOut { nodes: Vec::new(), rels: Vec::new(), truncated: g.truncated, compact: Some(compact) }
    } else {
        GraphOut {
            nodes: g.nodes.iter().map(|n| NodeOut { id: n.id, labels: n.labels(), props: Props(n.properties()) }).collect(),
            rels: g
                .rels
                .iter()
                .filter(|r| g.has_both_ends(r))
                .map(|r| RelOut { id: r.id, r#type: r.rel_type(), start: r.start, end: r.end, props: Props(r.properties()) })
                .collect(),
            truncated: g.truncated,
            compact: None,
        }
    };
    let out = AnswerOut {
        statements: n,
        columns: &result.header.columns,
        rows: result.rows.iter().take(limits.table_rows).map(|row| row.iter().map(cell).collect()).collect(),
        cell_nodes: if result.rows.iter().take(limits.table_rows).flatten().any(|v| node_id(v).is_some()) {
            result.rows.iter().take(limits.table_rows).map(|row| row.iter().map(node_id).collect()).collect()
        } else {
            Vec::new()
        },
        row_count: result.rows.len(),
        truncated: result.truncated(),
        query_type: query_type(result.header.query_type),
        stats: stats_json(&stats),
        plan: result.plan.as_ref().map(|p| {
            let mut lines = Vec::new();
            plan_lines(&p.root, 0, &mut lines);
            lines
        }),
        notes,
        graph,
    };
    let json = serde_json::to_string(&out).map_err(|e| e.to_string())?;
    Ok(Answer { json, binary: None, query_ms, extra_ms, layout_ms, encode_ms: t.elapsed().as_secs_f64() * 1e3 })
}

/// Labels and relationship types with their counts, and the totals.
pub fn schema(c: &mut Connection) -> relate::Result<Json> {
    use crate::graph::count;
    let quote = |s: &str| format!("`{}`", s.replace('`', "``"));
    let mut counted = |list: &str, one: &dyn Fn(String) -> String| -> relate::Result<Vec<Json>> {
        let mut out = Vec::new();
        for row in c.query(list)?.rows {
            if let Some(Value::String(name)) = row.first() {
                let n = count(c, &one(quote(name)))?;
                // relate keeps the names of labels and types that are no longer used.
                if n > 0 {
                    out.push(json!({ "name": &**name, "count": n }));
                }
            }
        }
        Ok(out)
    };
    let labels = counted("CALL db.labels()", &|l| format!("MATCH (n:{l}) RETURN count(n)"))?;
    let types = counted("CALL db.relationshipTypes()", &|t| format!("MATCH ()-[r:{t}]->() RETURN count(r)"))?;
    // `Person(name)`, with what it is; the lookup indexes relate keeps for itself have no properties.
    let names = |v: &Value| -> Vec<String> {
        match v {
            Value::List(xs) => xs.iter().map(cell).collect(),
            _ => Vec::new(),
        }
    };
    let mut listed = |query: &str| -> relate::Result<Vec<Json>> {
        let rows = c.query(query)?.rows;
        Ok(rows
            .iter()
            .filter(|r| !names(&r[3]).is_empty())
            .map(|r| {
                let on = format!("{}({})", names(&r[2]).join("|"), names(&r[3]).join(", "));
                json!({ "name": cell(&r[0]), "kind": cell(&r[1]), "on": on })
            })
            .collect())
    };
    let indexes = listed("SHOW INDEXES YIELD name, type, labelsOrTypes, properties")?;
    let constraints = listed("SHOW CONSTRAINTS YIELD name, type, labelsOrTypes, properties")?;
    Ok(json!({
        "indexes": indexes,
        "constraints": constraints,
        "nodes": count(c, "MATCH (n) RETURN count(n)")?,
        "relationships": count(c, "MATCH ()-[r]->() RETURN count(r)")?,
        "labels": labels,
        "types": types,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A connection to a small graph: Ada -KNOWS-> Ben -WROTE-> Atlas, Ada -WROTE-> Notes.
    fn conn() -> Connection {
        let mut c = relate::Database::open(":memory:").unwrap().connect().unwrap();
        c.query(
            "CREATE (a:Person {name: 'Ada', born: 1815})-[:KNOWS {since: 1833}]->(b:Person {name: 'Ben'}), \
             (b)-[:WROTE]->(:Book {name: 'Atlas'}), (a)-[:WROTE]->(:Note {name: 'Notes'})",
        )
        .unwrap();
        c
    }

    fn ask(c: &mut Connection, q: &str, connect: bool) -> Json {
        serde_json::from_str(&run(c, q, &Map::new(), connect, false, Limits::default(), &|| None).unwrap().json).unwrap()
    }

    fn names(j: &Json) -> Vec<&str> {
        let mut v: Vec<&str> =
            j["graph"]["nodes"].as_array().unwrap().iter().map(|n| n["props"]["name"].as_str().unwrap()).collect();
        v.sort();
        v
    }

    fn rels(j: &Json) -> usize {
        j["graph"]["rels"].as_array().unwrap().len()
    }

    #[test]
    fn cells_know_their_nodes_and_the_schema_its_indexes() {
        let mut c = conn();
        let j = ask(&mut c, "MATCH (a {name: 'Ada'}) RETURN a.name, a", false);
        assert_eq!(j["cellNodes"], json!([[null, j["graph"]["nodes"][0]["id"]]]));
        assert_eq!(ask(&mut c, "RETURN 1", false)["cellNodes"], json!([]));
        c.query("CREATE INDEX by_name FOR (p:Person) ON (p.name)").unwrap();
        c.query("CREATE CONSTRAINT one_title FOR (b:Book) REQUIRE b.title IS UNIQUE").unwrap();
        let s = schema(&mut c).unwrap();
        assert!(s["indexes"].as_array().unwrap().contains(&json!({"name": "by_name", "kind": "RANGE", "on": "Person(name)"})), "{s}");
        assert_eq!(s["constraints"][0]["on"], "Book(title)");
    }

    #[test]
    fn a_stopped_request_runs_nothing_more() {
        let mut c = conn();
        let e = run(&mut c, "CREATE (:Y)", &Map::new(), true, false, Limits::default(), &|| Some("Stopped.".into())).unwrap_err();
        assert_eq!(e, "Stopped.");
        assert_eq!(ask(&mut c, "MATCH (y:Y) RETURN y", false)["rowCount"], 0);
    }

    #[test]
    fn cells_show_properties() {
        let mut c = conn();
        let j = ask(&mut c, "MATCH p = (b {name: 'Ben'})<-[r]-(a) RETURN a.name, a, r, p, [1, 'it\\'s'], {k: 2.5}, null", false);
        let row: Vec<&str> = j["rows"][0].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        let ada = "(:Person {born: 1815, name: 'Ada'})";
        assert_eq!(row[0], "Ada");
        assert_eq!(row[1..3], [ada, "[:KNOWS {since: 1833}]"]);
        assert_eq!(row[3], format!("(:Person {{name: 'Ben'}})<-[:KNOWS {{since: 1833}}]-{ada}"));
        assert_eq!(row[4..6], ["[1, 'it\\'s']", "{k: 2.5}"]);
        let plan = ask(&mut c, "PROFILE MATCH (n) RETURN n", false);
        assert!(!plan["plan"].as_array().unwrap().is_empty());
    }

    #[test]
    fn paths_lists_and_maps_become_the_graph() {
        let mut c = conn();
        let j = ask(&mut c, "MATCH p = (:Person {name: 'Ada'})-[:KNOWS]->()-[:WROTE]->() RETURN p", false);
        assert_eq!((names(&j), rels(&j)), (vec!["Ada", "Atlas", "Ben"], 2));
        assert_eq!((&j["columns"], &j["rowCount"], &j["queryType"]), (&json!(["p"]), &json!(1), &json!("r")));
        assert_eq!(j["graph"]["rels"][0]["type"], "KNOWS");
        assert_eq!(j["graph"]["rels"][0]["props"]["since"], 1833);

        let j = ask(&mut c, "MATCH (a)-[r]->(b) RETURN [a, {to: b}] AS x, r", false);
        assert_eq!((names(&j), rels(&j)), (vec!["Ada", "Atlas", "Ben", "Notes"], 3));
    }

    #[test]
    fn missing_ends_are_fetched_and_result_nodes_connected() {
        let mut c = conn();
        assert_eq!(names(&ask(&mut c, "MATCH ()-[r:KNOWS]->() RETURN r", false)), ["Ada", "Ben"]);
        assert_eq!(rels(&ask(&mut c, "MATCH (n:Person) RETURN n", false)), 0);
        // Only the relationship between the two, not the ones to the book and the note.
        assert_eq!(rels(&ask(&mut c, "MATCH (n:Person) RETURN n", true)), 1);
    }

    /// Both ways of connecting (in the database, and here past CONNECT_IN_DB) find every
    /// relationship among the result's nodes.
    #[test]
    fn connecting_agrees_with_the_database_at_any_size() {
        let mut c = relate::Database::open(":memory:").unwrap().connect().unwrap();
        crate::sample::load(&mut c, 2_000).unwrap();
        for limit in [CONNECT_IN_DB, CONNECT_IN_DB + 1, 1_000] {
            let j = ask(&mut c, &format!("MATCH (n:Person) WHERE n.id < {limit} RETURN n"), true);
            let q = format!("MATCH (a:Person)-[r]->(b:Person) WHERE a.id < {limit} AND b.id < {limit} RETURN count(r)");
            assert_eq!(rels(&j) as i64, crate::graph::count(&mut c, &q).unwrap(), "{limit} people");
        }
    }

    #[test]
    fn scalars_are_a_table_and_writes_report_counters() {
        let mut c = conn();
        let j = ask(&mut c, "MATCH (p:Person) RETURN p.name AS name, p.born AS born ORDER BY name", true);
        assert_eq!(j["rows"], json!([["Ada", "1815"], ["Ben", "null"]]));
        assert!(names(&j).is_empty());
        let j = ask(&mut c, "CREATE (:Person {name: 'Mary'})", true);
        assert_eq!(j["queryType"], "w");
        assert_eq!(j["stats"], json!({ "nodesCreated": 1, "propertiesSet": 1, "labelsAdded": 1 }));
    }

    #[test]
    fn several_statements_run_in_order() {
        let mut c = conn();
        let j = ask(&mut c, "CREATE (:X {name: 'a;b'}); // a comment\nCREATE (:X {name: 'c'});\nMATCH (x:X) RETURN x;", true);
        assert_eq!((names(&j), &j["statements"]), (vec!["a;b", "c"], &json!(3)));
        assert_eq!(j["stats"]["nodesCreated"], 2);

        let e = run(&mut c, "CREATE (:Y); MATCH (n RETURN n", &Map::new(), true, false, Limits::default(), &|| None).unwrap_err();
        assert!(e.starts_with("statement 2 of 2: ") && e.ends_with("have been applied."), "{e}");
        assert_eq!(ask(&mut c, "MATCH (y:Y) RETURN count(y)", true)["rows"], json!([["1"]]));
        assert!(run(&mut c, " ; // nothing", &Map::new(), true, false, Limits::default(), &|| None).is_err());
    }

    #[test]
    fn params_limits_and_errors() {
        let mut c = conn();
        let params = serde_json::from_str(r#"{"name": "Ada", "xs": [1, 2.5, "s"]}"#).unwrap();
        let a = run(&mut c, "MATCH (p {name: $name}) RETURN p, $xs AS xs", &params, false, false, Limits::default(), &|| None).unwrap();
        let j: Json = serde_json::from_str(&a.json).unwrap();
        assert_eq!((names(&j), &j["rows"][0][1]), (vec!["Ada"], &json!("[1, 2.5, 's']")));

        let limits = Limits { max_rows: 10, table_rows: 3, max_nodes: 2 };
        let limited = |c: &mut Connection, q| -> Json {
            serde_json::from_str(&run(c, q, &Map::new(), true, false, limits, &|| None).unwrap().json).unwrap()
        };
        let j = limited(&mut c, "UNWIND range(1, 100) AS i RETURN i");
        assert_eq!((&j["rowCount"], &j["truncated"], j["rows"].as_array().unwrap().len()), (&json!(10), &json!(true), 3));
        let j = limited(&mut c, "MATCH (a)-[r]->(b) RETURN a, r, b");
        assert_eq!((names(&j).len(), &j["graph"]["truncated"]), (2, &json!(true)));

        assert!(run(&mut c, "MATCH (n RETURN n", &Map::new(), false, false, Limits::default(), &|| None).is_err());
    }

    #[test]
    fn explain_and_profile_return_the_plan() {
        let mut c = conn();
        let plan = |j: &Json| j["plan"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect::<Vec<_>>().join("\n");
        assert!(plan(&ask(&mut c, "EXPLAIN MATCH (p:Person) RETURN p", false)).contains("Person"));
        assert!(plan(&ask(&mut c, "PROFILE MATCH (p:Person) RETURN p", false)).contains("db hits"));
    }

    #[test]
    fn compact_graph_encodes_topology_and_sampled_keys() {
        let mut c = relate::Database::open(":memory:").unwrap().connect().unwrap();
        crate::sample::load(&mut c, COMPACT_NODES + 200).unwrap();
        let a = run(&mut c, "MATCH (n) RETURN n", &Map::new(), true, true, Limits::default(), &|| None).unwrap();
        let j: Json = serde_json::from_str(&a.json).unwrap();
        let compact = &j["graph"]["compact"];
        assert!(compact.is_object(), "expected compact graph");
        assert!(j["graph"]["nodes"].as_array().unwrap().is_empty());
        assert!(j["graph"]["rels"].as_array().unwrap().is_empty());
        let n = compact["nodes"].as_u64().unwrap() as usize;
        let m = compact["rels"].as_u64().unwrap() as usize;
        assert!(n > COMPACT_NODES && m > 0);
        assert_eq!(BASE64_STANDARD.decode(compact["nodeIds"].as_str().unwrap()).unwrap().len(), n * 8);
        assert_eq!(BASE64_STANDARD.decode(compact["nodeLabels"].as_str().unwrap()).unwrap().len(), n * 2);
        assert_eq!(BASE64_STANDARD.decode(compact["relIds"].as_str().unwrap()).unwrap().len(), m * 8);
        assert_eq!(BASE64_STANDARD.decode(compact["relType"].as_str().unwrap()).unwrap().len(), m * 2);
        assert_eq!(BASE64_STANDARD.decode(compact["relEnds"].as_str().unwrap()).unwrap().len(), m * 8);
        assert_eq!(BASE64_STANDARD.decode(compact["positions"].as_str().unwrap()).unwrap().len(), n * 8);
        let keys: Vec<&str> = compact["propKeys"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert!(keys.contains(&"name") && keys.contains(&"age"), "{keys:?}");

        // Binary BXG1 mode returns exact packed little-endian bytes matching the base64 JSON columns.
        let bin_ans = run_with_readers(&mut c, "MATCH (n) RETURN n", &Map::new(), true, true, true, Limits::default(), &|| None, None).unwrap();
        let bytes = bin_ans.binary.expect("expected BXG1 binary response");
        assert_eq!(&bytes[..4], BINARY_GRAPH_MAGIC);
        let meta_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let meta: Json = serde_json::from_slice(&bytes[8..8 + meta_len]).unwrap();
        assert_eq!(meta["graph"]["compact"]["nodes"].as_u64().unwrap() as usize, n);
        assert_eq!(meta["graph"]["compact"]["rels"].as_u64().unwrap() as usize, m);
        assert_eq!(meta["graph"]["compact"]["hasPositions"].as_bool(), Some(true));
        let expected_payload = n * 8 + n * 2 + m * 8 + m * 2 + m * 8 + n * 8;
        assert_eq!(bytes.len(), 8 + meta_len + expected_payload);
        let mut off = 8 + meta_len;
        assert_eq!(&bytes[off..off + n * 8], BASE64_STANDARD.decode(compact["nodeIds"].as_str().unwrap()).unwrap().as_slice());
        off += n * 8;
        assert_eq!(&bytes[off..off + n * 2], BASE64_STANDARD.decode(compact["nodeLabels"].as_str().unwrap()).unwrap().as_slice());
        off += n * 2;
        assert_eq!(&bytes[off..off + m * 8], BASE64_STANDARD.decode(compact["relIds"].as_str().unwrap()).unwrap().as_slice());
        off += m * 8;
        assert_eq!(&bytes[off..off + m * 2], BASE64_STANDARD.decode(compact["relType"].as_str().unwrap()).unwrap().as_slice());
        off += m * 2;
        assert_eq!(&bytes[off..off + m * 8], BASE64_STANDARD.decode(compact["relEnds"].as_str().unwrap()).unwrap().as_slice());
        off += m * 8;
        assert_eq!(&bytes[off..off + n * 8], BASE64_STANDARD.decode(compact["positions"].as_str().unwrap()).unwrap().as_slice());
    }

    #[test]
    fn parallel_links_preserve_serial_column_order_and_positions() {
        let graph = crate::graph::Graph::open(crate::graph::BoxerConfig {
            db: ":memory:".into(),
            sample: CONNECT_CHUNK + 1,
            read_only: false,
            query_timeout: 30,
            query_memory: 0,
        }).unwrap();
        graph.with_ticket(None, |c, ticket| {
            let query = "MATCH (n) RETURN n ORDER BY id(n) DESC";
            let read = |c: &mut Connection, readers| {
                let answer = run_with_readers(c, query, &Map::new(), true, true, false, Limits::default(), &|| None, readers).unwrap();
                let mut json: Json = serde_json::from_str(&answer.json).unwrap();
                assert!(json["notes"].as_array().unwrap().is_empty());
                let columns = json["graph"]["compact"].take();
                assert!(columns["rels"].as_u64().unwrap() > 0);
                columns
            };
            let serial = read(c, None);
            let parallel = read(c, Some((&graph, ticket)));
            for key in ["relIds", "relType", "relTypes", "relEnds", "positions"] {
                assert!(!serial[key].is_null() && serial[key] == parallel[key], "different {key}");
            }
            Ok(())
        }).unwrap();
    }

    #[test]
    fn schema_counts_what_is_in_use() {
        let mut c = conn();
        c.query("CREATE (:`My Label`)-[:Gone]->(:Gone)").unwrap();
        c.query("MATCH (g:Gone) DETACH DELETE g").unwrap();
        let s = schema(&mut c).unwrap();
        assert_eq!((&s["nodes"], &s["relationships"]), (&json!(5), &json!(3)));
        let has = |list: &str, name: &str, n: i64| s[list].as_array().unwrap().contains(&json!({ "name": name, "count": n }));
        assert!(has("labels", "Person", 2) && has("labels", "My Label", 1) && has("types", "WROTE", 2), "{s}");
        assert!(!s.to_string().contains("Gone"), "{s}");
    }
}
