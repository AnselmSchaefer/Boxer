use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Instant;

use laravel::prelude::*;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::cypher::{self, Limits};
use crate::graph::Graph;

#[derive(Deserialize)]
struct Statement {
    query: String,
    #[serde(default)]
    params: Map<String, Value>,
    /// Add the relationships among the nodes in the result.
    #[serde(default = "yes")]
    connect: bool,
    /// Allow compact columnar graph encoding above the threshold (used by the browser console).
    #[serde(default)]
    compact: bool,
    /// Allow binary `BXG1` framing for compact graphs (`application/octet-stream`, zero Base64).
    #[serde(default)]
    binary: bool,
    /// A name to stop it by (`/api/stop`).
    #[serde(default)]
    run: Option<String>,
}

/// Stops the request when the client goes away: Laravel then drops the handler, and this with it.
struct StopOnDrop(Graph, Option<String>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some(name) = &self.1 {
            self.0.running().stop(name);
        }
    }
}

fn yes() -> bool {
    true
}

fn refuse(message: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": message.into() }))).into_response()
}

/// Runs one or more statements and answers with the table and the graph of the last one (see
/// `cypher.rs`). A failing statement is a 400 with `{"error": "..."}`.
///
/// relate is synchronous, so the work runs on Laravel's blocking pool.
pub async fn cypher(graph: Inject<Graph>, request: Request) -> laravel::Result<Response> {
    let t = Instant::now();
    // The raw body, not `request.json()`: Laravel's TrimStrings would trim string parameters.
    let body: Statement = match serde_json::from_slice(request.content().map_or(&[], |raw| raw.as_ref())) {
        Ok(body) => body,
        Err(e) => return Ok(refuse(format!("expected a JSON body with a \"query\": {e}"))),
    };
    let graph = Graph::clone(&graph);
    let _stop = StopOnDrop(graph.clone(), body.run.clone());
    let answer = laravel::task::spawn_blocking(move || {
        graph.with_ticket(body.run, |c, ticket| {
            let stopped = || ticket.stopped().map(|why| why.message());
            Ok(cypher::run_with_readers(
                c,
                &body.query,
                &body.params,
                body.connect,
                body.compact,
                body.binary,
                Limits::default(),
                &stopped,
                Some((&graph, ticket)),
            ))
        })
    })
    .await??;
    let total = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
    Ok(match answer {
        Ok(a) => {
            let timing = format!(
                "db;dur={:.3}, extra;dur={:.3}, layout;dur={:.3}, enc;dur={:.3}, total;dur={:.3}",
                a.query_ms,
                a.extra_ms,
                a.layout_ms,
                a.encode_ms,
                total(t)
            );
            if let Some(bytes) = a.binary {
                bytes.with_headers([
                    ("content-type", "application/octet-stream".to_string()),
                    ("server-timing", timing),
                ])
            } else {
                a.json.with_headers([
                    ("content-type", "application/json".to_string()),
                    ("server-timing", timing),
                ])
            }
        }
        Err(message) => refuse(message).with_header("server-timing", format!("total;dur={:.3}", total(t))),
    })
}

/// `{"run": "..."}` stops the statement sent with that name; `{"stopped": 0}` if there is none.
pub async fn stop(graph: Inject<Graph>, request: Request) -> laravel::Result<Response> {
    let body: Option<Value> = request
        .content()
        .and_then(|raw| serde_json::from_slice(raw.as_ref()).ok());
    Ok(match body.as_ref().and_then(|b| b["run"].as_str()) {
        Some(name) => Json(json!({ "stopped": graph.running().stop(name) })).into_response(),
        None => refuse("expected a JSON body with a \"run\""),
    })
}

/// What is in the database, and how the server is set up.
pub async fn schema(graph: Inject<Graph>) -> laravel::Result<Response> {
    let graph = Graph::clone(&graph);
    let graph_page = graph.page();
    let (mut schema, config) = laravel::task::spawn_blocking(move || {
        graph
            .with_connection(cypher::schema)
            .map(|s| (s, graph.config().clone()))
    })
    .await??;
    schema["page"] = json!(graph_page);
    schema["database"] = json!(config.db);
    schema["readOnly"] = json!(config.read_only);
    Ok(Json(schema).into_response())
}

/// Only the topology of the displayed snapshot crosses the wire. A single base64
/// string avoids millions of JSON numbers in Laravel's request middleware.
#[derive(Deserialize)]
struct Topology<'a> {
    nodes: usize,
    edges: &'a str,
    #[serde(default)]
    compact: bool,
}

const MAX_LAYOUT_NODES: usize = 10_000_000;
const MAX_LAYOUT_EDGES: usize = 40_000_000;
const BINARY_LAYOUT_MAGIC: &[u8; 4] = b"BXL1";

fn unpack_endpoints(nodes: usize, bytes: &[u8]) -> Option<(Vec<u32>, Vec<u32>)> {
    if !(1..=MAX_LAYOUT_NODES).contains(&nodes) {
        return None;
    }
    if !bytes.len().is_multiple_of(8) || bytes.len() / 8 > MAX_LAYOUT_EDGES {
        return None;
    }
    let mut src = Vec::with_capacity(bytes.len() / 8);
    let mut dst = Vec::with_capacity(bytes.len() / 8);
    for pair in bytes.chunks_exact(8) {
        let s = u32::from_le_bytes(pair[..4].try_into().unwrap());
        let t = u32::from_le_bytes(pair[4..].try_into().unwrap());
        if s as usize >= nodes || t as usize >= nodes {
            return None;
        }
        src.push(s);
        dst.push(t);
    }
    Some((src, dst))
}

fn endpoints(body: Topology<'_>) -> Option<(Vec<u32>, Vec<u32>)> {
    use base64::prelude::*;
    let bytes = BASE64_STANDARD.decode(body.edges).ok()?;
    unpack_endpoints(body.nodes, &bytes)
}

enum LayoutReply {
    Json(String),
    Binary(Vec<u8>),
}

struct CancelLayout(Arc<AtomicBool>);
impl Drop for CancelLayout {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

// Bound CPU and scratch memory independently of the database connection pool.
// A replacement request can start while a cancelled step finishes.
static ACTIVE_LAYOUTS: AtomicUsize = AtomicUsize::new(0);
struct LayoutSlot;
impl Drop for LayoutSlot {
    fn drop(&mut self) {
        ACTIVE_LAYOUTS.fetch_sub(1, Ordering::Relaxed);
    }
}

pub async fn layout(request: Request) -> laravel::Result<Response> {
    if ACTIVE_LAYOUTS
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 2).then_some(n + 1))
        .is_err()
    {
        return Ok(StatusCode::TOO_MANY_REQUESTS.into_response());
    }
    let slot = LayoutSlot;
    let cancel = CancelLayout(Arc::new(AtomicBool::new(false)));
    let stopped = cancel.0.clone();
    let is_binary = request
        .header("content-type")
        .is_some_and(|t| t.starts_with("application/octet-stream"));
    let raw = request.content().cloned();
    drop(request);
    let result = laravel::task::spawn_blocking(move || {
        let _slot = slot;
        let raw = raw?;
        let (n, compact, src, dst) = if is_binary {
            if raw.len() < 8 || &raw[..4] != BINARY_LAYOUT_MAGIC {
                return None;
            }
            let n = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
            let (src, dst) = unpack_endpoints(n, &raw[8..])?;
            (n, true, src, dst)
        } else {
            let body: Topology = serde_json::from_slice(&raw).ok()?;
            let n = body.nodes;
            let compact = body.compact;
            let (src, dst) = endpoints(body)?;
            (n, compact, src, dst)
        };
        drop(raw);
        if stopped.load(Ordering::Relaxed) {
            return None;
        }
        let mut sim = boxer_layout::Sim::force(n, &src, &dst, None);
        drop((src, dst));
        while !sim.settled() {
            if stopped.load(Ordering::Relaxed) {
                return None;
            }
            sim.step();
        }
        if is_binary {
            let mut out = Vec::with_capacity(sim.x.len() * 8);
            cypher::encode_f32_pairs_raw(&sim.x, &sim.y, &mut out);
            Some(LayoutReply::Binary(out))
        } else if compact {
            serde_json::to_string(&cypher::encode_f32_pairs(&sim.x, &sim.y))
                .ok()
                .map(LayoutReply::Json)
        } else {
            serde_json::to_string(&(sim.x, sim.y)).ok().map(LayoutReply::Json)
        }
    })
    .await?;
    Ok(match result {
        Some(LayoutReply::Binary(bytes)) => bytes.with_header("content-type", "application/octet-stream"),
        Some(LayoutReply::Json(json)) => json.with_header("content-type", "application/json"),
        None => refuse("Invalid layout input"),
    })
}
