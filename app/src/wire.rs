//! What the server answers: `POST /api/cypher` and `GET /api/schema` (server/src/cypher.rs).

use base64::prelude::*;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub statements: u32,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// The node ids behind the cells of `rows`; empty if there are none.
    pub cell_nodes: Vec<Vec<Option<i64>>>,
    pub row_count: usize,
    pub truncated: bool,
    pub query_type: String,
    pub stats: BTreeMap<String, i64>,
    pub plan: Option<Vec<String>>,
    pub notes: Vec<String>,
    pub graph: Graph,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactGraph {
    pub nodes: usize,
    pub rels: usize,
    pub label_sets: Vec<Vec<String>>,
    pub node_ids: String,
    pub node_labels: String,
    pub rel_types: Vec<String>,
    pub rel_ids: String,
    pub rel_type: String,
    pub rel_ends: String,
    #[serde(default)]
    pub positions: Option<String>,
    #[serde(default)]
    pub prop_keys: Vec<String>,
    #[serde(default)]
    pub label_prop_keys: BTreeMap<String, Vec<String>>,
}

/// Pre-decoded binary columnar graph streamed directly from `BXG1` chunks without Base64/JSON spikes.
pub struct BinaryCompactGraph {
    pub nodes: usize,
    pub rels: usize,
    pub label_sets: Vec<Vec<String>>,
    pub node_ids: Vec<i64>,
    pub node_labels: Vec<u16>,
    pub rel_types: Vec<String>,
    pub rel_ids: Vec<i64>,
    pub rel_type: Vec<u16>,
    pub rel_src: Vec<u32>,
    pub rel_dst: Vec<u32>,
    pub positions: Option<(Vec<f64>, Vec<f64>)>,
    pub prop_keys: Vec<String>,
    pub label_prop_keys: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub rels: Vec<Rel>,
    pub truncated: bool,
    #[serde(default)]
    pub compact: Option<CompactGraph>,
    #[serde(skip)]
    pub binary: Option<BinaryCompactGraph>,
}

impl Graph {
    pub fn node_count(&self) -> usize {
        if let Some(b) = &self.binary {
            return b.nodes;
        }
        self.compact.as_ref().map_or(self.nodes.len(), |c| c.nodes)
    }

    pub fn rel_count(&self) -> usize {
        if let Some(b) = &self.binary {
            return b.rels;
        }
        self.compact.as_ref().map_or(self.rels.len(), |c| c.rels)
    }

    pub fn is_empty(&self) -> bool {
        self.node_count() == 0
    }
}

/// Chunk size (4 MiB) when streaming binary columns from JS `ArrayBuffer` into Wasm linear memory.
pub const STREAM_CHUNK: usize = 4 * 1024 * 1024;
pub const BINARY_GRAPH_MAGIC: &[u8; 4] = b"BXG1";
pub const BINARY_LAYOUT_MAGIC: &[u8; 4] = b"BXL1";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BinaryCompactMeta {
    nodes: usize,
    rels: usize,
    label_sets: Vec<Vec<String>>,
    rel_types: Vec<String>,
    #[serde(default)]
    has_positions: bool,
    #[serde(default)]
    prop_keys: Vec<String>,
    #[serde(default)]
    label_prop_keys: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct BinaryGraphMeta {
    truncated: bool,
    compact: BinaryCompactMeta,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BinaryAnswerMeta {
    statements: u32,
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    cell_nodes: Vec<Vec<Option<i64>>>,
    row_count: usize,
    truncated: bool,
    query_type: String,
    stats: BTreeMap<String, i64>,
    plan: Option<Vec<String>>,
    notes: Vec<String>,
    graph: BinaryGraphMeta,
}

fn stream_chunks(
    offset: &mut usize,
    byte_len: usize,
    align: usize,
    read_slice: &mut impl FnMut(usize, usize) -> Vec<u8>,
    mut on_chunk: impl FnMut(&[u8]),
) {
    let chunk_cap = (STREAM_CHUNK / align).max(1) * align;
    let mut rem = byte_len;
    while rem > 0 {
        let take = rem.min(chunk_cap);
        let bytes = read_slice(*offset, take);
        on_chunk(&bytes);
        *offset += take;
        rem -= take;
    }
}

/// Streams a `BXG1` binary Cypher answer in bounded 4 MiB chunks directly into typed columns.
pub fn decode_bxg1(total_len: usize, mut read_slice: impl FnMut(usize, usize) -> Vec<u8>) -> Result<Answer, String> {
    if total_len < 8 {
        return Err("truncated binary header".into());
    }
    let header = read_slice(0, 8);
    if header.len() < 8 || &header[..4] != BINARY_GRAPH_MAGIC {
        return Err("invalid binary magic".into());
    }
    let meta_len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
    if 8 + meta_len > total_len {
        return Err("truncated binary metadata".into());
    }
    let meta_bytes = read_slice(8, meta_len);
    let meta: BinaryAnswerMeta = serde_json::from_slice(&meta_bytes).map_err(|e| e.to_string())?;
    drop(meta_bytes);

    let c = meta.graph.compact;
    let (n, m) = (c.nodes, c.rels);
    let expected = 8
        + meta_len
        + n.saturating_mul(10)
        + m.saturating_mul(18)
        + if c.has_positions { n.saturating_mul(8) } else { 0 };
    if total_len < expected {
        return Err(format!("truncated binary columns: expected {expected} bytes, got {total_len}"));
    }

    let mut off = 8 + meta_len;
    let mut node_ids = Vec::with_capacity(n);
    stream_chunks(&mut off, n * 8, 8, &mut read_slice, |chunk| {
        for b in chunk.chunks_exact(8) {
            node_ids.push(i64::from_le_bytes(b.try_into().unwrap()));
        }
    });

    let mut node_labels = Vec::with_capacity(n);
    stream_chunks(&mut off, n * 2, 2, &mut read_slice, |chunk| {
        for b in chunk.chunks_exact(2) {
            node_labels.push(u16::from_le_bytes(b.try_into().unwrap()));
        }
    });

    let mut rel_ids = Vec::with_capacity(m);
    stream_chunks(&mut off, m * 8, 8, &mut read_slice, |chunk| {
        for b in chunk.chunks_exact(8) {
            rel_ids.push(i64::from_le_bytes(b.try_into().unwrap()));
        }
    });

    let mut rel_type = Vec::with_capacity(m);
    stream_chunks(&mut off, m * 2, 2, &mut read_slice, |chunk| {
        for b in chunk.chunks_exact(2) {
            rel_type.push(u16::from_le_bytes(b.try_into().unwrap()));
        }
    });

    let mut rel_src = Vec::with_capacity(m);
    let mut rel_dst = Vec::with_capacity(m);
    stream_chunks(&mut off, m * 8, 8, &mut read_slice, |chunk| {
        for b in chunk.chunks_exact(8) {
            rel_src.push(u32::from_le_bytes(b[..4].try_into().unwrap()));
            rel_dst.push(u32::from_le_bytes(b[4..].try_into().unwrap()));
        }
    });

    let positions = if c.has_positions {
        let (x, y) = decode_f32_pairs_stream(off, n, &mut read_slice);
        Some((x, y))
    } else {
        None
    };

    Ok(Answer {
        statements: meta.statements,
        columns: meta.columns,
        rows: meta.rows,
        cell_nodes: meta.cell_nodes,
        row_count: meta.row_count,
        truncated: meta.truncated,
        query_type: meta.query_type,
        stats: meta.stats,
        plan: meta.plan,
        notes: meta.notes,
        graph: Graph {
            nodes: Vec::new(),
            rels: Vec::new(),
            truncated: meta.graph.truncated,
            compact: None,
            binary: Some(BinaryCompactGraph {
                nodes: n,
                rels: m,
                label_sets: c.label_sets,
                node_ids,
                node_labels,
                rel_types: c.rel_types,
                rel_ids,
                rel_type,
                rel_src,
                rel_dst,
                positions,
                prop_keys: c.prop_keys,
                label_prop_keys: c.label_prop_keys,
            }),
        },
    })
}

/// Streams `count` packed `(f32, f32)` LE coordinate pairs in bounded chunks into `(Vec<f64>, Vec<f64>)`.
pub fn decode_f32_pairs_stream(
    start_offset: usize,
    count: usize,
    mut read_slice: impl FnMut(usize, usize) -> Vec<u8>,
) -> (Vec<f64>, Vec<f64>) {
    let mut off = start_offset;
    let (mut x, mut y) = (Vec::with_capacity(count), Vec::with_capacity(count));
    stream_chunks(&mut off, count * 8, 8, &mut read_slice, |chunk| {
        for b in chunk.chunks_exact(8) {
            x.push(f32::from_le_bytes(b[..4].try_into().unwrap()) as f64);
            y.push(f32::from_le_bytes(b[4..].try_into().unwrap()) as f64);
        }
    });
    (x, y)
}

pub fn decode_i64s(b64: &str) -> Vec<i64> {
    let bytes = BASE64_STANDARD.decode(b64).unwrap_or_default();
    bytes.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap())).collect()
}

pub fn decode_u16s(b64: &str) -> Vec<u16> {
    let bytes = BASE64_STANDARD.decode(b64).unwrap_or_default();
    bytes.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect()
}

pub fn decode_u32_pairs(b64: &str) -> (Vec<u32>, Vec<u32>) {
    let bytes = BASE64_STANDARD.decode(b64).unwrap_or_default();
    let n = bytes.len() / 8;
    let (mut src, mut dst) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for c in bytes.chunks_exact(8) {
        src.push(u32::from_le_bytes(c[..4].try_into().unwrap()));
        dst.push(u32::from_le_bytes(c[4..].try_into().unwrap()));
    }
    (src, dst)
}

pub fn decode_f32_pairs(b64: &str) -> (Vec<f64>, Vec<f64>) {
    let bytes = BASE64_STANDARD.decode(b64).unwrap_or_default();
    let n = bytes.len() / 8;
    let (mut x, mut y) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for c in bytes.chunks_exact(8) {
        x.push(f32::from_le_bytes(c[..4].try_into().unwrap()) as f64);
        y.push(f32::from_le_bytes(c[4..].try_into().unwrap()) as f64);
    }
    (x, y)
}

/// Properties stay JSON text until a node is looked at.
#[derive(Deserialize)]
pub struct Node {
    pub id: i64,
    pub labels: Vec<String>,
    pub props: Box<RawValue>,
}

#[derive(Deserialize)]
pub struct Rel {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub start: i64,
    pub end: i64,
    pub props: Box<RawValue>,
}

#[derive(Deserialize)]
pub struct Failure {
    pub error: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schema {
    pub nodes: usize,
    pub relationships: usize,
    pub labels: Vec<Counted>,
    pub types: Vec<Counted>,
    pub indexes: Vec<Indexed>,
    pub constraints: Vec<Indexed>,
    /// A number no other open page has.
    pub page: u32,
    pub database: String,
    pub read_only: bool,
}

#[derive(Deserialize)]
pub struct Counted {
    pub name: String,
    pub count: usize,
}

/// An index or constraint, e.g. `Person(name)`.
#[derive(Deserialize)]
pub struct Indexed {
    pub name: String,
    pub kind: String,
    pub on: String,
}

/// The rows of a query, without anything else of the answer.
#[derive(Deserialize)]
pub struct Rows {
    pub rows: Vec<Vec<String>>,
}

pub type Props = serde_json::Map<String, serde_json::Value>;

pub fn props(raw: &RawValue) -> Props {
    serde_json::from_str(raw.get()).unwrap_or_default()
}

/// A property value as the inspector shows it: strings without quotes.
pub fn show(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `choice` values that are not a property. No property is called that unless someone tries hard.
pub const BY_LABEL: &str = ":label";
pub const BY_ID: &str = ":id";

/// What to write under a node: what the user chose for its label, else a naming property, else any
/// short text, else its label.
pub fn caption(node: &Node, choice: Option<&str>) -> String {
    caption_from(node.id, &node.labels, Some(&node.props), choice)
}

pub fn caption_from(id: i64, labels: &[String], raw_props: Option<&RawValue>, choice: Option<&str>) -> String {
    match choice {
        Some(BY_LABEL) => return labels.join(":"),
        Some(BY_ID) => return id.to_string(),
        Some(k) => {
            return raw_props
                .and_then(|r| props(r).get(k).map(show).map(short))
                .unwrap_or_default();
        }
        None => {}
    }
    let props = raw_props.map(props).unwrap_or_default();
    let named = ["name", "title", "caption", "label", "id"].iter().find_map(|k| props.get(*k));
    let text = named.or_else(|| props.values().find(|v| v.is_string())).map(show);
    let text = text.or_else(|| labels.first().cloned()).unwrap_or_else(|| id.to_string());
    short(text)
}

fn short(text: String) -> String {
    let mut chars = text.chars();
    let start: String = chars.by_ref().take(22).collect();
    if chars.next().is_some() { start + "…" } else { start }
}

/// Rows as CSV (RFC 4180).
pub fn csv(columns: &[String], rows: &[Vec<String>]) -> String {
    let line = |cells: &[String]| {
        let quoted = cells.iter().map(|c| {
            if c.contains([',', '"', '\n', '\r']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.clone() }
        });
        quoted.collect::<Vec<_>>().join(",") + "\r\n"
    };
    line(columns) + &rows.iter().map(|r| line(r)).collect::<String>()
}

/// Nodes and relationships as JSON, in the shape the server sends them.
pub fn json(nodes: &[Node], rels: &[Rel]) -> String {
    let text = |s: &str| serde_json::Value::from(s).to_string();
    let nodes = nodes.iter().map(|n| {
        format!("{{\"id\":{},\"labels\":{},\"props\":{}}}", n.id, serde_json::json!(n.labels), n.props.get())
    });
    let nodes = nodes.collect::<Vec<_>>().join(",\n");
    let rels = rels.iter().map(|r| {
        let (id, start, end) = (r.id, r.start, r.end);
        format!("{{\"id\":{id},\"type\":{},\"start\":{start},\"end\":{end},\"props\":{}}}", text(&r.kind), r.props.get())
    });
    let rels = rels.collect::<Vec<_>>().join(",\n");
    format!("{{\"nodes\":[\n{nodes}\n],\"rels\":[\n{rels}\n]}}\n")
}

/// A `data:` URL for a download.
pub fn data_url(mime: &str, text: &str) -> String {
    use std::fmt::Write;
    let mut out = format!("data:{mime};charset=utf-8,");
    for &b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~,:;/()[]{}=".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Table order: numbers by size and before text, text without regard to case.
pub fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(a), Ok(b)) => a.total_cmp(&b),
        (Ok(_), _) => std::cmp::Ordering::Less,
        (_, Ok(_)) => std::cmp::Ordering::Greater,
        _ => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

/// 50000 -> "50,000"
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "1 node", "2,000 nodes"
pub fn count(n: usize, one: &str) -> String {
    format!("{} {one}{}", thousands(n), if n == 1 { "" } else { "s" })
}

/// `` `My Label` ``, or the name itself when it needs no quotes.
pub fn cypher_name(name: &str) -> String {
    let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_numeric());
    if plain && !name.is_empty() { name.to_string() } else { format!("`{}`", name.replace('`', "``")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(labels: &str, props: &str) -> Node {
        serde_json::from_str(&format!(r#"{{"id": 7, "labels": {labels}, "props": {props}}}"#)).unwrap()
    }

    #[test]
    fn captions() {
        let ada = node(r#"["P", "Q"]"#, r#"{"age": 3, "name": "Ada"}"#);
        assert_eq!(caption(&ada, None), "Ada");
        assert_eq!(caption(&node(r#"["P"]"#, r#"{"age": 3, "city": "Bonn"}"#), None), "Bonn");
        assert_eq!(caption(&node(r#"["P"]"#, r#"{"age": 3}"#), None), "P");
        assert_eq!(caption(&node("[]", "{}"), None), "7");
        assert_eq!(caption(&node("[]", r#"{"title": "ääääääääääääääääääääääää"}"#), None).chars().count(), 23);
        let chosen = ["age", BY_LABEL, BY_ID, "missing"].map(|c| caption(&ada, Some(c)));
        assert_eq!(chosen, ["3", "P:Q", "7", ""]);
    }

    #[test]
    fn downloads() {
        let row = |cells: &[&str]| cells.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        assert_eq!(csv(&row(&["a", "b"]), &[row(&["1,5", "say \"hi\""])]), "a,b\r\n\"1,5\",\"say \"\"hi\"\"\"\r\n");
        let text = json(&[node(r#"["P"]"#, r#"{"name": "A\"b"}"#)], &[]);
        let back: Graph = serde_json::from_str(&text.replacen('{', "{\"truncated\":false,", 1)).unwrap();
        assert_eq!(props(&back.nodes[0].props)["name"], "A\"b");
        assert_eq!(data_url("text/csv", "a b,ä\n#%"), "data:text/csv;charset=utf-8,a%20b,%C3%A4%0A%23%25");
    }

    #[test]
    fn table_order() {
        let mut v = ["b", "10", "A", "9", "-1.5"];
        v.sort_by(|a, b| compare(a, b));
        assert_eq!(v, ["-1.5", "9", "10", "A", "b"]);
    }

    #[test]
    fn names_and_numbers() {
        assert_eq!((cypher_name("Person"), cypher_name("My Label")), ("Person".into(), "`My Label`".into()));
        assert_eq!((count(1, "node"), count(1_234_567, "node")), ("1 node".into(), "1,234,567 nodes".into()));
    }

    #[test]
    fn bxg1_binary_stream_round_trips_columns_and_positions() {
        let meta = serde_json::json!({
            "statements": 1,
            "columns": ["n"],
            "rows": [],
            "cellNodes": [],
            "rowCount": 3,
            "truncated": false,
            "queryType": "r",
            "stats": {},
            "plan": null,
            "notes": [],
            "graph": {
                "truncated": false,
                "compact": {
                    "nodes": 3,
                    "rels": 2,
                    "labelSets": [["A"], ["B"]],
                    "relTypes": ["R"],
                    "hasPositions": true,
                    "propKeys": ["name"],
                    "labelPropKeys": {"A": ["name"]}
                }
            }
        });
        let meta_bytes = serde_json::to_vec(&meta).unwrap();
        let mut raw = Vec::new();
        raw.extend_from_slice(BINARY_GRAPH_MAGIC);
        raw.extend_from_slice(&(meta_bytes.len() as u32).to_le_bytes());
        raw.extend_from_slice(&meta_bytes);
        for id in [10i64, 20, 30] { raw.extend_from_slice(&id.to_le_bytes()); }
        for l in [0u16, 1, 0] { raw.extend_from_slice(&l.to_le_bytes()); }
        for rid in [100i64, 101] { raw.extend_from_slice(&rid.to_le_bytes()); }
        for rt in [0u16, 0] { raw.extend_from_slice(&rt.to_le_bytes()); }
        for end in [0u32, 1, 1, 2] { raw.extend_from_slice(&end.to_le_bytes()); }
        for p in [1.5f32, -2.5, 3.0, 4.0, -5.0, 6.25] { raw.extend_from_slice(&p.to_le_bytes()); }

        let ans = decode_bxg1(raw.len(), |off, len| raw[off..off + len].to_vec()).unwrap();
        let bin = ans.graph.binary.expect("binary compact graph");
        assert_eq!(bin.node_ids, [10, 20, 30]);
        assert_eq!(bin.node_labels, [0, 1, 0]);
        assert_eq!(bin.rel_ids, [100, 101]);
        assert_eq!((bin.rel_src, bin.rel_dst), (vec![0, 1], vec![1, 2]));
        assert_eq!(bin.positions, Some((vec![1.5, 3.0, -5.0], vec![-2.5, 4.0, 6.25])));
    }
}
