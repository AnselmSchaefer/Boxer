//! The page's state, and what happens to a statement from Run to the finished picture.

use crate::graph::{Graph, Pick};
use crate::hit::Grid;
use crate::host::{self, El};
use crate::layout::Sim;
use crate::panels::{Styles, Table};
use crate::render::Frame;
use crate::scene::{Data, Drag, Start};
use crate::syntax::Vocabulary;
use crate::wire::{self, count, thousands};
use polder_runtime::{DomElement, DomHost};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// Relationships loaded at once around a node.
pub const EXPAND: usize = 200;

/// Elements the app writes to directly.
pub struct Out {
    pub main: El,
    pub result: El,
    pub plot: El,
    pub canvas: El,
    pub message: El,
    pub summary: El,
    pub timing: El,
    pub table: El,
    pub plan: El,
    pub inspector: El,
    pub database: El,
    pub labels: El,
    pub types: El,
    pub indexes: El,
    pub history: El,
    pub query: El,
    pub paint: El,
    pub suggest: El,
    pub pause: El,
    pub find: El,
    pub zoom_mode: El,
}

pub struct App {
    pub dom: host::BrowserDom,
    pub out: Out,
    pub screen: host::Screen,
    pub frame: Frame,
    /// Canvas pixels per CSS pixel.
    pub scale: f64,
    pub data: Data,
    pub g: Graph,
    pub sim: Option<Sim>,
    pub rearrange_req: Option<host::Request>,
    pub layout_revision: u64,
    pub paused: bool,
    /// None while nodes have moved since it was built.
    pub grid: Option<Grid>,
    /// Zoom and pan: canvas = model * k + (ox, oy).
    pub k: f64,
    pub ox: f64,
    pub oy: f64,
    /// Keep the whole graph in view while it settles; ends when the user zooms, pans or drags.
    pub follow: bool,
    pub hovered: i32,
    pub drag: Option<Drag>,
    pub dirty: bool,
    pub frame_pending: bool,
    pub frames: u32,
    /// `(k, ox, oy)` of the currently presented canvas pixels, for CSS-transform zoom/pan preview.
    pub drawn_view: Option<(f64, f64, f64)>,
    pub last_render_ms: f64,
    /// Deadline to restore the complete picture after either wheel preview.
    pub zoom_until: Option<f64>,
    /// True for fast CSS-transform preview while scrolling; false for crisp redraw on every wheel step.
    pub fast_zoom: bool,

    pub styles: Styles,
    /// The label whose style is being edited in the legend.
    pub styling: Option<String>,
    pub hidden_labels: HashSet<String>,
    pub hidden_types: HashSet<String>,
    pub caption_pending: HashSet<i64>,
    pub find_hits: (String, Vec<i64>, usize),
    pub table: Table,

    pub known: Vocabulary,
    /// What the editor offers: where the word starts, the words, and which one is marked.
    pub offers: (usize, Vec<String>, usize),
    /// Height of the editor in lines.
    pub lines: usize,
    pub history: Vec<String>,
    /// Position in the history while stepping through it.
    pub step: Option<usize>,

    /// This page's number at the server, to name its requests.
    pub page: u32,
    /// Numbers the requests; an answer to an older one is ignored.
    seq: u32,
    pub queries: u32,
    /// When the current request started: until its answer arrives, until that is drawn, and until
    /// that is on screen.
    started: Option<f64>,
    pub arrived: Option<f64>,
    drawn: Option<f64>,
    timing: String,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app, if there is one and it is not busy (an event during another's handling).
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn start(app: App) {
    APP.with_borrow_mut(|a| *a = Some(app));
}

/// What to load around a node.
pub enum Expand {
    All,
    /// One relationship type, in one direction.
    Type { kind: String, out: bool },
}

/// `db;dur=1.2, enc;dur=0.4` -> {db: 1.2, enc: 0.4}
fn server_timing(header: Option<&str>) -> HashMap<&str, f64> {
    let entry = |part| {
        let (name, dur) = str::split_once(part, ";dur=")?;
        Some((name.trim(), dur.trim().parse().ok()?))
    };
    header.unwrap_or("").split(',').filter_map(entry).collect()
}

/// (2, "nodesCreated") -> "2 nodes created", (1, "indexesAdded") -> "1 index added"
fn counter(n: i64, camel: &str) -> String {
    let mut words: String = camel.chars().fold(String::new(), |mut s, c| {
        if c.is_uppercase() {
            s.push(' ');
        }
        s.extend(c.to_lowercase());
        s
    });
    if n == 1 {
        for (many, one) in [("indexes", "index"), ("properties", "property"), ("nodes", "node"), ("labels", "label"), ("relationships", "relationship"), ("constraints", "constraint")] {
            if let Some(rest) = words.strip_prefix(many) {
                words = format!("{one}{rest}");
                break;
            }
        }
    }
    format!("{} {words}", thousands(n as usize))
}

impl App {
    pub fn new(dom: host::BrowserDom, out: Out, screen: host::Screen, styles: Styles, history: Vec<String>) -> App {
        App {
            dom,
            out,
            screen,
            frame: Frame::new(1, 1),
            scale: 1.0,
            data: Data::default(),
            g: Graph::default(),
            sim: None,
            rearrange_req: None,
            layout_revision: 0,
            paused: false,
            grid: None,
            k: 1.0,
            ox: 0.0,
            oy: 0.0,
            follow: true,
            hovered: -1,
            drag: None,
            dirty: false,
            frame_pending: false,
            frames: 0,
            drawn_view: None,
            last_render_ms: 0.0,
            zoom_until: None,
            fast_zoom: host::stored("boxer.zoom").as_deref() == Some("fast"),
            styles,
            styling: None,
            hidden_labels: HashSet::new(),
            hidden_types: HashSet::new(),
            caption_pending: HashSet::new(),
            find_hits: Default::default(),
            table: Table::default(),
            known: Vocabulary::default(),
            offers: Default::default(),
            lines: 0,
            history,
            step: None,
            page: 0,
            seq: 0,
            queries: 0,
            started: None,
            arrived: None,
            drawn: None,
            timing: String::new(),
        }
    }

    /// A measurement or state for the scripts, on #plot.
    pub fn report(&self, name: &str, value: impl std::fmt::Display) {
        self.out.plot.set_attr(&format!("data-{name}"), &value.to_string());
    }

    pub fn el(&self, tag: &str, class: &str, text: &str) -> El {
        let e = self.dom.create_element(tag);
        if !class.is_empty() {
            e.set_class(class);
        }
        if !text.is_empty() {
            e.set_text(text);
        }
        e
    }

    /// A button that carries `value` in the attribute the click listeners look for.
    pub fn button(&self, class: &str, text: &str, attribute: &str, value: &str) -> El {
        let b = self.el("button", class, text);
        b.set_attr("type", "button");
        b.set_attr(attribute, value);
        b
    }

    /// graph, table or plan
    pub fn show(&mut self, tab: &str) {
        self.out.result.set_attr("data-tab", tab);
        self.request_frame();
    }

    pub fn message(&self, text: &str, error: bool) {
        self.out.message.set_class(if error { "error" } else { "" });
        self.out.message.set_text(text);
    }

    /// Runs what is in the editor.
    pub fn run_editor(&mut self, connect: bool) {
        self.close_offers();
        // Its own text is transparent: what is run must be what is seen, however it got there.
        self.paint();
        let text = host::text_area("query").value();
        if text.trim().is_empty() {
            return self.message("Write a Cypher statement first.", true);
        }
        let params = host::text_area("params").value();
        let params = if params.trim().is_empty() { "{}" } else { params.trim() };
        let params: wire::Props = match serde_json::from_str(params) {
            Ok(p) => p,
            Err(e) => {
                return self.message(&format!("The parameters must be a JSON object such as {{\"name\": \"Ada\"}}: {e}"), true);
            }
        };
        if self.send(&text, params, connect, None) {
            self.remember(&text);
        }
    }

    fn set_running(&self, on: bool) {
        self.out.main.set_attr("data-running", if on { "on" } else { "off" });
    }

    /// `around`: the node whose neighbours are asked for; they join the graph on screen. False if
    /// another statement is still running: the page runs one at a time.
    pub fn send(&mut self, query: &str, params: wire::Props, connect: bool, around: Option<i64>) -> bool {
        if self.started.is_some() {
            self.message("The previous statement is still running. Wait for it, or press Stop.", true);
            return false;
        }
        self.cancel_rearrange();
        self.seq += 1;
        let seq = self.seq;
        self.report("ready", 0);
        self.report("error", "");
        self.message("", false);
        self.out.summary.set_text("Running …");
        self.set_running(true);
        let run = self.run_name();
        let body = serde_json::json!({ "query": query, "params": params, "connect": connect, "compact": true, "binary": true, "run": run }).to_string();
        self.started = Some(host::now());
        host::post_binary("/api/cypher", &body, move |r| {
            let changed = with_app(|a| a.seq == seq && a.received_binary(r, around)).unwrap_or(false);
            if changed {
                crate::load_schema(false);
            }
        });
        true
    }

    fn run_name(&self) -> String {
        format!("{}-{}", self.page, self.seq)
    }

    /// Asks the server to stop the running statement. Its answer then says so.
    pub fn stop(&self) {
        if self.started.is_some() {
            self.out.summary.set_text("Stopping …");
            host::post("/api/stop", &serde_json::json!({ "run": self.run_name() }).to_string(), |_| {});
        }
    }

    fn fail(&mut self, text: &str) {
        self.message(text, true);
        let kept = if self.queries > 0 { "The previous result is still shown." } else { "" };
        self.out.summary.set_text(kept);
        self.report("error", text);
        self.report("ready", 1);
    }

    /// Shows a binary (`BXG1`) or JSON answer; true if the statement changed the database.
    fn received_binary(&mut self, r: host::BinaryResponse, around: Option<i64>) -> bool {
        let Some(start) = self.started.take() else { return false };
        self.set_running(false);
        let request = r.loaded_at - start;
        if r.status != 200 {
            let body_text = r.body.as_ref().map(host::BinaryBody::to_string_lossy).unwrap_or_default();
            let text = match serde_json::from_str::<wire::Failure>(&body_text) {
                Ok(f) => f.error,
                Err(_) if r.status == 0 => "The server cannot be reached. Is it still running?".to_string(),
                Err(_) => format!("The server answered with HTTP {}.", r.status),
            };
            self.fail(&text);
            // One of several statements may have been applied before.
            return text.contains("have been applied");
        }
        let Some(body) = r.body else {
            self.fail("The server returned an empty response.");
            return false;
        };
        let server = server_timing(r.server_timing.as_deref());
        let ms = |name| server.get(name).copied().unwrap_or(0.0);
        let bytes = body.len();
        let t = host::now();
        let is_bxg1 = bytes >= 4 && body.slice(0, 4) == wire::BINARY_GRAPH_MAGIC;
        let answer: wire::Answer = if is_bxg1 {
            match wire::decode_bxg1(bytes, |off, len| body.slice(off, len)) {
                Ok(a) => a,
                Err(e) => {
                    self.fail(&format!("The server's binary answer cannot be read: {e}"));
                    return false;
                }
            }
        } else {
            let text = body.to_string_lossy();
            match serde_json::from_str(&text) {
                Ok(a) => a,
                Err(e) => {
                    self.fail(&format!("The server's answer cannot be read: {e}"));
                    return false;
                }
            }
        };
        drop(body);
        let parse = host::now() - t;
        let changed = answer.query_type != "r" || !answer.stats.is_empty();

        let t = host::now();
        self.summarize(&answer, around);
        self.learn(&answer.graph);
        let (rows, plan) = (answer.row_count, answer.plan.is_some());
        if around.is_none() {
            self.table = Table::new(answer.columns, answer.rows, answer.cell_nodes, rows);
            self.fill_table();
            self.out.plan.set_text(&answer.plan.map_or("EXPLAIN or PROFILE in front of a statement shows its plan here.".into(), |p| p.join("\n")));
        }
        let table = host::now() - t;

        let t = host::now();
        if around.is_none() {
            self.data = Data::default();
            self.caption_pending.clear();
            self.find_hits = Default::default();
            self.zoom_until = None;
            self.drawn_view = None;
            self.out.canvas.set_attr("style", "");
            self.show(if plan { "plan" } else if !answer.graph.is_empty() { "graph" } else { "table" });
            self.follow = true;
            self.paused = false;
        }
        let from = around.and_then(|id| self.data.lookup(id));
        self.data.merge(answer.graph);
        self.rebuild(from.map_or(Start::Fresh, Start::Around));
        self.inspect(from.map(|i| Pick::Node(i as usize)));
        let layout = host::now() - t;

        for (name, value) in [
            ("request-ms", request),
            ("server-ms", ms("app")),
            ("db-ms", ms("db")),
            ("extra-ms", ms("extra")),
            ("encode-ms", ms("enc")),
            ("network-ms", request - ms("app")),
            ("parse-ms", parse),
            ("table-ms", table),
            ("layout-ms", layout),
            ("force-ms", ms("layout")),
        ] {
            self.report(name, value);
        }
        self.report("bytes", bytes);
        self.report("rows", rows);
        self.report("nodes", self.g.n);
        self.report("edges", self.g.src.len());
        let server_layout = ms("layout");
        self.timing = if server_layout > 0.0 {
            format!(
                "query {:.1} ms · links {:.1} ms · layout {:.1} ms · transfer {:.1} ms · decode {:.1} ms",
                ms("db"),
                ms("extra"),
                server_layout,
                request - ms("db") - ms("extra") - server_layout,
                parse + table + layout
            )
        } else {
            format!(
                "query {:.1} ms · links {:.1} ms · transfer {:.1} ms · decode and layout {:.1} ms",
                ms("db"),
                ms("extra"),
                request - ms("db") - ms("extra"),
                parse + table + layout
            )
        };
        self.arrived = Some(start);
        self.request_frame();
        changed
    }

    /// The line above the result, e.g. "300 rows · 300 nodes · 12 relationships".
    fn summarize(&self, a: &wire::Answer, around: Option<i64>) {
        let mut parts = Vec::new();
        if a.statements > 1 {
            parts.push(format!("{} statements", a.statements));
        }
        parts.extend(a.stats.iter().map(|(k, v)| counter(*v, k)));
        if around.is_some() {
            let new = a.graph.nodes.iter().filter(|n| !self.data.contains(n.id)).count();
            parts.push(format!("{} added", count(new, "node")));
        } else if !a.columns.is_empty() {
            parts.push(count(a.row_count, "row"));
            if !a.graph.is_empty() {
                parts.push(count(a.graph.node_count(), "node"));
                parts.push(count(a.graph.rel_count(), "relationship"));
            }
        } else if a.stats.is_empty() && a.plan.is_none() {
            parts.push("Done, nothing changed".to_string());
        }
        self.out.summary.set_text(&parts.join(" · "));
        let mut notes = a.notes.clone();
        if around.is_some() && a.row_count >= EXPAND {
            notes.push(format!("Only the first {EXPAND} relationships were loaded. A query of your own can get more."));
        }
        if a.truncated {
            notes.push(format!("Only the first {} were read.", count(a.row_count, "row")));
        }
        if a.graph.truncated {
            notes.push(format!("Only the first {} are drawn.", count(a.graph.node_count(), "node")));
        }
        self.message(&notes.join("\n"), false);
    }

    /// Loads a node's neighbours into the picture.
    pub fn expand(&mut self, node: usize, what: Expand) {
        let Some(&id) = self.data.node_ids.get(node) else { return };
        let pattern = match what {
            Expand::All => "-[r]-(m)".to_string(),
            Expand::Type { kind, out: true } => format!("-[r:{}]->(m)", wire::cypher_name(&kind)),
            Expand::Type { kind, out: false } => format!("<-[r:{}]-(m)", wire::cypher_name(&kind)),
        };
        let mut params = wire::Props::new();
        params.insert("id".to_string(), id.into());
        let query = format!("MATCH (n) WHERE id(n) = $id OPTIONAL MATCH (n){pattern} RETURN n, r, m LIMIT {EXPAND}");
        self.send(&query, params, true, Some(id));
    }

    pub fn request_frame(&mut self) {
        self.dirty = true;
        self.schedule();
    }

    pub fn schedule(&mut self) {
        if !self.frame_pending {
            self.frame_pending = true;
            host::request_frame();
        }
    }

    /// One animation frame: move the layout on and draw. The frame after the one that draws a new
    /// result ends its clock: by then the browser has put it on screen.
    pub fn on_frame(&mut self) {
        self.frame_pending = false;
        if let Some(start) = self.drawn.take() {
            let visible = host::now() - start;
            self.report("visible-ms", visible);
            self.report("ready", 1);
            self.out.timing.set_text(&format!("{visible:.0} ms until visible ({})", self.timing));
        }
        if self.arrived.is_none() && !self.paused {
            self.layout_frame();
        }
        let panning = matches!(self.drag, Some(Drag::Pan { moved: true, .. }));
        let zooming = panning || self.zoom_until.is_some_and(|until| host::now() < until);
        if !panning && (!zooming || !self.fast_zoom) {
            if !zooming && self.zoom_until.take().is_some() {
                self.dirty = true;
            }
            if std::mem::take(&mut self.dirty) {
                self.draw();
                self.frames += 1;
                self.report("frames", self.frames);
            }
        }
        if let Some(start) = self.arrived.take() {
            self.queries += 1;
            self.report("queries", self.queries);
            if self.sim.is_none() {
                self.report("settled", self.queries);
            }
            self.drawn = Some(start);
        }
        if zooming || self.sim.is_some() && !self.paused || self.drawn.is_some() {
            self.schedule();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_and_counters() {
        let t = server_timing(Some("db;dur=1.5, enc;dur=0.4, x;desc=\"y\", app;dur=2"));
        assert_eq!((t["db"], t["enc"], t["app"], t.len()), (1.5, 0.4, 2.0, 3));
        assert_eq!(counter(2000, "nodesCreated"), "2,000 nodes created");
        assert_eq!((counter(1, "indexesAdded"), counter(1, "propertiesSet")), ("1 index added".into(), "1 property set".into()));
    }
}
