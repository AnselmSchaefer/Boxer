//! The picture: the graph on screen, its layout from frame to frame, captions, and the pointer.

use crate::app::{App, Expand, with_app};
use crate::graph::{Graph, HIDDEN, NODE_RADIUS, PINNED, Pick, Shape};
use crate::hit::Grid;
use crate::host;
use crate::layout::Sim;
use crate::panels::Styles;
use crate::render::Frame;
use crate::wire;
use polder_runtime::DomElement;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Graphs above this size run the force-directed layout in parallel on the server instead of
/// single-threaded in the browser. Matches `COMPACT_NODES` / `COMPACT_RELS` in `server/src/cypher.rs`.
fn large_graph(nodes: usize, edges: usize) -> bool {
    nodes > 20_000 || edges > 40_000
}

/// At most this many captions are placed, none over another, best connected nodes first; and only
/// this many nodes or relationships in view are considered.
const CAPTIONS: usize = 200;
const CANDIDATES: usize = 5_000;
/// Layout time per frame, and before the first frame of a new result.
const STEP_MS: f64 = 12.0;
const FIRST_MS: f64 = 30.0;
/// The canvas gets no more pixels than this, however large and sharp the screen is.
const MAX_PIXELS: f64 = 4_000_000.0;
/// The pointer shows that it is over a relationship in graphs of up to this many.
const HOVER_EDGES: usize = 20_000;

pub enum Drag {
    Pan { x: f64, y: f64, dx: f64, dy: f64, moved: bool },
    Node { node: usize, x: f64, y: f64, moved: bool },
}

/// How the layout begins after the data has changed.
pub enum Start {
    Fresh,
    /// What is on screen stays, and new nodes begin around this one.
    Around(u32),
    /// Everything stays; there are no new nodes.
    Keep,
}

/// Above this node count, omit the `HashMap<i64, u32>` lookup index (~256 MB at 10M nodes)
/// and rely on O(log N) binary search over `node_ids` (which relate returns in ascending ID order).
const MAX_HASH_INDEX_NODES: usize = 200_000;

/// The graph on screen, stored in flat columns so up to 10M nodes fit comfortably in 32-bit Wasm.
/// Indices match `App::g`. Properties are stored per DB id, either upfront or loaded on demand.
#[derive(Default)]
pub struct Data {
    pub node_ids: Vec<i64>,
    node_ids_sorted: bool,
    pub label_sets: Vec<Vec<String>>,
    pub node_label_set: Vec<u16>,
    pub node_props: HashMap<i64, Box<RawValue>>,
    pub lazy_props: bool,
    pub label_prop_keys: BTreeMap<String, Vec<String>>,
    /// Settled force-directed positions computed on the server for a fresh large graph.
    pub server_positions: Option<(Vec<f64>, Vec<f64>)>,

    pub rel_ids: Vec<i64>,
    pub rel_src: Vec<u32>,
    pub rel_dst: Vec<u32>,
    pub rel_types: Vec<String>,
    pub rel_type: Vec<u16>,
    pub rel_props: HashMap<i64, Box<RawValue>>,

    index: HashMap<i64, u32>,
    pub captions: HashMap<u32, String>,
    /// The label each node is coloured by, as an index into `kinds`. The empty label stands for
    /// nodes without one.
    pub kind: Vec<u16>,
    pub kinds: Vec<String>,
}

impl Data {
    pub fn node_count(&self) -> usize {
        self.node_ids.len()
    }

    pub fn rel_count(&self) -> usize {
        self.rel_ids.len()
    }

    /// Maps a database node ID to its dense row index without keeping a huge HashMap at 1M–10M nodes.
    pub fn lookup(&self, id: i64) -> Option<u32> {
        if !self.index.is_empty() {
            return self.index.get(&id).copied();
        }
        if self.node_ids.is_empty() {
            return None;
        }
        if self.node_ids_sorted {
            self.node_ids.binary_search(&id).ok().map(|i| i as u32)
        } else {
            self.node_ids.iter().position(|&x| x == id).map(|i| i as u32)
        }
    }

    pub fn contains(&self, id: i64) -> bool {
        self.lookup(id).is_some()
    }

    fn rebuild_index(&mut self) {
        self.node_ids_sorted = self.node_ids.windows(2).all(|w| w[0] < w[1]);
        if self.node_ids.len() <= MAX_HASH_INDEX_NODES {
            self.index = HashMap::with_capacity(self.node_ids.len());
            for (i, &id) in self.node_ids.iter().enumerate() {
                self.index.insert(id, i as u32);
            }
        } else {
            self.index = HashMap::new();
        }
    }

    pub fn node_labels(&self, i: usize) -> &[String] {
        &self.label_sets[self.node_label_set[i] as usize]
    }

    pub fn rel_kind(&self, e: usize) -> &str {
        &self.rel_types[self.rel_type[e] as usize]
    }

    fn intern_label_set(&mut self, labels: Vec<String>) -> u16 {
        if let Some(i) = self.label_sets.iter().position(|ls| *ls == labels) {
            return i as u16;
        }
        let i = self.label_sets.len().min(u16::MAX as usize) as u16;
        if (i as usize) == self.label_sets.len() {
            self.label_sets.push(labels);
        }
        i
    }

    fn intern_rel_type(&mut self, kind: String) -> u16 {
        if let Some(i) = self.rel_types.iter().position(|t| *t == kind) {
            return i as u16;
        }
        let i = self.rel_types.len().min(u16::MAX as usize) as u16;
        if (i as usize) == self.rel_types.len() {
            self.rel_types.push(kind);
        }
        i
    }

    /// Adds what is new in `more`; returns how many nodes that is.
    pub fn merge(&mut self, more: wire::Graph) -> usize {
        let before = self.node_ids.len();
        if let Some(b) = more.binary {
            self.lazy_props = true;
            for (k, v) in b.label_prop_keys {
                let entry = self.label_prop_keys.entry(k).or_default();
                for key in v {
                    if !entry.contains(&key) {
                        entry.push(key);
                    }
                }
            }
            if before == 0 {
                self.node_ids = b.node_ids;
                self.label_sets = b.label_sets;
                self.node_label_set = b.node_labels;
                self.rel_types = b.rel_types;
                self.rel_ids = b.rel_ids;
                self.rel_type = b.rel_type;
                self.rel_src = b.rel_src;
                self.rel_dst = b.rel_dst;
                self.server_positions = b.positions.filter(|(x, y)| {
                    x.len() == self.node_ids.len()
                        && y.len() == self.node_ids.len()
                        && x.iter().chain(y).all(|v| v.is_finite())
                });
                self.rebuild_index();
                self.classify();
                return self.node_ids.len();
            }
            let ls_map: Vec<u16> = b.label_sets.into_iter().map(|ls| self.intern_label_set(ls)).collect();
            let rt_map: Vec<u16> = b.rel_types.into_iter().map(|rt| self.intern_rel_type(rt)).collect();
            let mut remap = Vec::with_capacity(b.node_ids.len());
            for (id, ls) in b.node_ids.into_iter().zip(b.node_labels) {
                let idx = match self.lookup(id) {
                    Some(i) => i,
                    None => {
                        let i = self.node_ids.len() as u32;
                        if self.node_ids_sorted && self.node_ids.last().is_some_and(|&last| id <= last) {
                            self.node_ids_sorted = false;
                        }
                        self.node_ids.push(id);
                        self.node_label_set.push(ls_map[ls as usize]);
                        if !self.index.is_empty() || self.node_ids.len() <= MAX_HASH_INDEX_NODES {
                            self.index.insert(id, i);
                        }
                        i
                    }
                };
                remap.push(idx);
            }
            let known: HashSet<i64> = self.rel_ids.iter().copied().collect();
            for (((rid, rt), s), t) in b.rel_ids.into_iter().zip(b.rel_type).zip(b.rel_src).zip(b.rel_dst) {
                if !known.contains(&rid) {
                    self.rel_ids.push(rid);
                    self.rel_type.push(rt_map[rt as usize]);
                    self.rel_src.push(remap[s as usize]);
                    self.rel_dst.push(remap[t as usize]);
                }
            }
            if self.node_ids.len() > MAX_HASH_INDEX_NODES {
                self.index = HashMap::new();
            }
            self.classify();
            return self.node_ids.len() - before;
        }
        if let Some(c) = more.compact {
            let ids = wire::decode_i64s(&c.node_ids);
            let labels = wire::decode_u16s(&c.node_labels);
            let r_ids = wire::decode_i64s(&c.rel_ids);
            let r_type = wire::decode_u16s(&c.rel_type);
            let (r_src, r_dst) = wire::decode_u32_pairs(&c.rel_ends);
            self.lazy_props = true;
            for (k, v) in c.label_prop_keys {
                let entry = self.label_prop_keys.entry(k).or_default();
                for key in v {
                    if !entry.contains(&key) {
                        entry.push(key);
                    }
                }
            }
            if before == 0 {
                self.node_ids = ids;
                self.label_sets = c.label_sets;
                self.node_label_set = labels;
                self.rel_types = c.rel_types;
                self.rel_ids = r_ids;
                self.rel_type = r_type;
                self.rel_src = r_src;
                self.rel_dst = r_dst;
                self.server_positions = c.positions.as_deref().map(wire::decode_f32_pairs).filter(|(x, y)| {
                    x.len() == self.node_ids.len()
                        && y.len() == self.node_ids.len()
                        && x.iter().chain(y).all(|v| v.is_finite())
                });
                self.rebuild_index();
                self.classify();
                return self.node_ids.len();
            }
            let ls_map: Vec<u16> = c.label_sets.into_iter().map(|ls| self.intern_label_set(ls)).collect();
            let rt_map: Vec<u16> = c.rel_types.into_iter().map(|rt| self.intern_rel_type(rt)).collect();
            let mut remap = Vec::with_capacity(ids.len());
            for (id, ls) in ids.into_iter().zip(labels) {
                let idx = match self.lookup(id) {
                    Some(i) => i,
                    None => {
                        let i = self.node_ids.len() as u32;
                        if self.node_ids_sorted && self.node_ids.last().is_some_and(|&last| id <= last) {
                            self.node_ids_sorted = false;
                        }
                        self.node_ids.push(id);
                        self.node_label_set.push(ls_map[ls as usize]);
                        if !self.index.is_empty() || self.node_ids.len() <= MAX_HASH_INDEX_NODES {
                            self.index.insert(id, i);
                        }
                        i
                    }
                };
                remap.push(idx);
            }
            let known: HashSet<i64> = self.rel_ids.iter().copied().collect();
            for (((rid, rt), s), t) in r_ids.into_iter().zip(r_type).zip(r_src).zip(r_dst) {
                if !known.contains(&rid) {
                    self.rel_ids.push(rid);
                    self.rel_type.push(rt_map[rt as usize]);
                    self.rel_src.push(remap[s as usize]);
                    self.rel_dst.push(remap[t as usize]);
                }
            }
            if self.node_ids.len() > MAX_HASH_INDEX_NODES {
                self.index = HashMap::new();
            }
            self.classify();
            return self.node_ids.len() - before;
        }

        for n in more.nodes {
            self.node_props.insert(n.id, n.props);
            if !self.contains(n.id) {
                let ls = self.intern_label_set(n.labels);
                let idx = self.node_ids.len() as u32;
                if self.node_ids_sorted && self.node_ids.last().is_some_and(|&last| n.id <= last) {
                    self.node_ids_sorted = false;
                }
                if !self.index.is_empty() || self.node_ids.len() < MAX_HASH_INDEX_NODES {
                    self.index.insert(n.id, idx);
                }
                self.node_ids.push(n.id);
                self.node_label_set.push(ls);
            }
        }
        let known: HashSet<i64> = if self.rel_ids.is_empty() {
            HashSet::new()
        } else {
            self.rel_ids.iter().copied().collect()
        };
        for r in more.rels {
            self.rel_props.insert(r.id, r.props);
            if !known.contains(&r.id)
                && let (Some(s), Some(t)) = (self.lookup(r.start), self.lookup(r.end))
            {
                let rt = self.intern_rel_type(r.kind);
                self.rel_ids.push(r.id);
                self.rel_src.push(s);
                self.rel_dst.push(t);
                self.rel_type.push(rt);
            }
        }
        if before == 0 {
            self.rebuild_index();
        }
        self.classify();
        self.node_ids.len() - before
    }

    /// Takes a node and its relationships out of the picture.
    pub fn remove(&mut self, node: usize) {
        let id = self.node_ids.remove(node);
        self.node_label_set.remove(node);
        self.node_props.remove(&id);
        let node32 = node as u32;
        let mut keep = 0usize;
        for e in 0..self.rel_ids.len() {
            let (s, t) = (self.rel_src[e], self.rel_dst[e]);
            if s == node32 || t == node32 {
                self.rel_props.remove(&self.rel_ids[e]);
                continue;
            }
            self.rel_ids[keep] = self.rel_ids[e];
            self.rel_type[keep] = self.rel_type[e];
            self.rel_src[keep] = if s > node32 { s - 1 } else { s };
            self.rel_dst[keep] = if t > node32 { t - 1 } else { t };
            keep += 1;
        }
        self.rel_ids.truncate(keep);
        self.rel_type.truncate(keep);
        self.rel_src.truncate(keep);
        self.rel_dst.truncate(keep);
        self.rebuild_index();
        self.captions.clear();
        self.classify();
    }

    pub fn edges(&self) -> (Vec<u32>, Vec<u32>) {
        (self.rel_src.clone(), self.rel_dst.clone())
    }

    /// Finds the label to colour each node by: its most specific one, which the fewest nodes here
    /// have. (With `:Person` on everyone and `:Manager` on some, managers stand out.)
    fn classify(&mut self) {
        let mut set_counts = vec![0usize; self.label_sets.len()];
        for &ls in &self.node_label_set {
            set_counts[ls as usize] += 1;
        }
        let mut uses: HashMap<&str, usize> = HashMap::new();
        for (ls, &cnt) in self.label_sets.iter().zip(&set_counts) {
            if cnt > 0 {
                for l in ls {
                    *uses.entry(l.as_str()).or_default() += cnt;
                }
            }
        }
        self.kinds.clear();
        let mut set_to_kind = vec![0u16; self.label_sets.len()];
        for (i, (ls, &cnt)) in self.label_sets.iter().zip(&set_counts).enumerate() {
            if cnt == 0 {
                continue;
            }
            let label = ls.iter().min_by_key(|l| uses[l.as_str()]).map_or("", |l| l.as_str());
            let at = self.kinds.iter().position(|k| k == label).unwrap_or_else(|| {
                self.kinds.push(label.to_string());
                self.kinds.len() - 1
            });
            set_to_kind[i] = at as u16;
        }
        self.kind.clear();
        self.kind.reserve(self.node_label_set.len());
        for &ls in &self.node_label_set {
            self.kind.push(set_to_kind[ls as usize]);
        }
    }

    pub fn label(&self, node: usize) -> &str {
        &self.kinds[self.kind[node] as usize]
    }

    pub fn caption(&mut self, node: usize, styles: &Styles) -> &str {
        let choice = styles.caption(&self.kinds[self.kind[node] as usize]);
        let id = self.node_ids[node];
        let labels = &self.label_sets[self.node_label_set[node] as usize];
        let props = self.node_props.get(&id).map(|p| p.as_ref());
        self.captions.entry(node as u32).or_insert_with(|| wire::caption_from(id, labels, props, choice))
    }

    /// A name for lists and headings: the caption, or something in its place if that is empty.
    pub fn title(&mut self, node: usize, styles: &Styles) -> String {
        match self.caption(node, styles) {
            "" => format!("node {}", self.node_ids[node]),
            c => c.to_string(),
        }
    }

    /// The next node after `from` with `text` (lower case) in its labels or properties.
    pub fn find(&self, text: &str, from: Option<usize>, shown: impl Fn(usize) -> bool) -> Option<usize> {
        let n = self.node_ids.len();
        let first = from.map_or(0, |i| i + 1);
        let has = |i: usize| {
            let id = self.node_ids[i];
            let prop_match = self.node_props.get(&id).is_some_and(|raw| {
                raw.get().to_lowercase().contains(text)
                    && wire::props(raw).values().any(|v| wire::show(v).to_lowercase().contains(text))
            });
            prop_match || self.node_labels(i).iter().any(|l| l.to_lowercase().contains(text))
        };
        (first..first + n).map(|i| i % n).find(|&i| shown(i) && has(i))
    }

    /// Nodes and relationships as JSON, in the shape the server sends them (for small graphs).
    pub fn to_json(&self) -> String {
        let text = |s: &str| serde_json::Value::from(s).to_string();
        let nodes = (0..self.node_ids.len())
            .map(|i| {
                let id = self.node_ids[i];
                let props = self.node_props.get(&id).map_or("{}", |p| p.get());
                format!("{{\"id\":{id},\"labels\":{},\"props\":{props}}}", serde_json::json!(self.node_labels(i)))
            })
            .collect::<Vec<_>>()
            .join(",\n");
        let rels = (0..self.rel_ids.len())
            .map(|e| {
                let id = self.rel_ids[e];
                let start = self.node_ids[self.rel_src[e] as usize];
                let end = self.node_ids[self.rel_dst[e] as usize];
                let props = self.rel_props.get(&id).map_or("{}", |p| p.get());
                format!(
                    "{{\"id\":{id},\"type\":{},\"start\":{start},\"end\":{end},\"props\":{props}}}",
                    text(self.rel_kind(e))
                )
            })
            .collect::<Vec<_>>()
            .join(",\n");
        format!("{{\"nodes\":[\n{nodes}\n],\"rels\":[\n{rels}\n]}}\n")
    }
}

/// The boxes of the captions placed so far.
#[derive(Default)]
struct Boxes(Vec<[f64; 4]>);

impl Boxes {
    /// Takes the space for `text`, centred on x with its baseline at y, if it is free.
    fn place(&mut self, x: f64, y: f64, text: &str, size: f64) -> bool {
        // Letters are about 0.56 of the font size wide.
        let half = text.chars().count() as f64 * size * 0.28;
        let b = [x - half, y - size, x + half, y + 0.25 * size];
        let free = self.0.iter().all(|o| b[2] < o[0] || o[2] < b[0] || b[3] < o[1] || o[3] < b[1]);
        if free {
            self.0.push(b);
        }
        free
    }
}

impl App {
    /// Inner content box of `#plot` (untransformed, inside its 1 px border).
    fn plot_inner_rect(&self) -> (f64, f64, f64, f64) {
        let r = host::rect(&self.out.plot);
        (r.left() + 1.0, r.top() + 1.0, (r.width() - 2.0).max(0.0), (r.height() - 2.0).max(0.0))
    }

    /// Matches the canvas to its place on the page, at the screen's own resolution.
    fn resize(&mut self) {
        let (_, _, w, h) = self.plot_inner_rect();
        if w < 1.0 || h < 1.0 {
            return; // another tab is shown
        }
        let scale = host::pixel_ratio().min((MAX_PIXELS / (w * h)).sqrt()).max(0.1);
        let size = ((w * scale).round() as usize, (h * scale).round() as usize);
        if size == (self.frame.w, self.frame.h) {
            return;
        }
        // The same things stay in the middle, at the same size.
        let zoom = scale / self.scale;
        self.ox = size.0 as f64 / 2.0 - (self.frame.w as f64 / 2.0 - self.ox) * zoom;
        self.oy = size.1 as f64 / 2.0 - (self.frame.h as f64 / 2.0 - self.oy) * zoom;
        self.k *= zoom;
        self.scale = scale;
        self.screen = host::Screen::new(&self.out.canvas, size.0 as u32, size.1 as u32);
        self.frame = Frame::new(size.0, size.1);
        if self.follow {
            self.fit();
        }
    }

    /// Rebuilds the columns after `data` changed.
    pub fn rebuild(&mut self, start: Start) {
        self.resize();
        self.cancel_rearrange();
        let (n, old) = (self.data.node_count(), self.g.n);
        let (src, dst) = self.data.edges();
        let keep = !matches!(start, Start::Fresh);
        let mut pinned = vec![false; n];
        self.styles.assign(&self.data.kinds);

        if !keep
            && let Some((x, y)) = self.data.server_positions.take()
            && x.len() == n
            && y.len() == n
        {
            self.g = Graph::new(x, y, self.colors(), src, dst);
            self.apply_hidden();
            self.set_sim(None);
            self.drag = None;
            self.hovered = -1;
            if self.follow {
                self.fit();
            }
            self.request_frame();
            return;
        }

        let positions = keep.then(|| {
            for (p, c) in pinned.iter_mut().zip(&self.g.class[..old]) {
                *p = c & PINNED != 0;
            }
            let (mut x, mut y) = (std::mem::take(&mut self.g.x), std::mem::take(&mut self.g.y));
            if let Start::Around(f) = start {
                let (fx, fy) = (x[f as usize], y[f as usize]);
                for i in old..n {
                    let (angle, r) = (i as f64 * 2.399_963, 20.0 + 6.0 * ((i - old) as f64).sqrt());
                    x.push(fx + r * angle.cos());
                    y.push(fy + r * angle.sin());
                }
            }
            (x, y)
        });
        if keep && large_graph(n, src.len()) {
            let (x, y) = positions.unwrap();
            self.g = Graph::new(x, y, self.colors(), src, dst);
            for (c, _) in self.g.class.iter_mut().zip(&pinned).filter(|(_, p)| **p) {
                *c |= PINNED;
            }
            self.apply_hidden();
            self.set_sim(None);
            self.drag = None;
            self.hovered = -1;
            if self.follow {
                self.fit();
            }
            self.request_frame();
            return;
        }
        let mut sim = Sim::new(n, &src, &dst, positions);
        let t = host::now();
        while !keep && !sim.settled() && host::now() - t < FIRST_MS {
            sim.step();
        }
        sim.pinned = pinned;
        let settled = sim.settled();
        let (x, y) = if settled {
            (std::mem::take(&mut sim.x), std::mem::take(&mut sim.y))
        } else {
            (sim.x.clone(), sim.y.clone())
        };
        self.g = Graph::new(x, y, self.colors(), src, dst);
        for (c, _) in self.g.class.iter_mut().zip(&sim.pinned).filter(|(_, p)| **p) {
            *c |= PINNED;
        }
        self.apply_hidden();
        self.set_sim((!settled).then_some(sim));
        self.drag = None;
        self.hovered = -1;
        if self.follow {
            self.fit();
        }
        self.request_frame();
    }

    fn set_sim(&mut self, sim: Option<Sim>) {
        self.out.result.set_attr("data-moving", if sim.is_some() { "on" } else { "off" });
        self.sim = sim;
    }

    pub fn colors(&self) -> Vec<u32> {
        let of_kind: Vec<u32> = self.data.kinds.iter().map(|k| self.styles.color(k)).collect();
        self.data.kind.iter().map(|&k| of_kind[k as usize]).collect()
    }

    pub fn apply_hidden(&mut self) {
        self.zoom_until = None;
        let hidden: Vec<bool> = self.data.kinds.iter().map(|k| self.hidden_labels.contains(k)).collect();
        let hidden_types: Vec<bool> = self.data.rel_types.iter().map(|t| self.hidden_types.contains(t)).collect();
        let (data, has_hidden_types) = (&self.data, !self.hidden_types.is_empty());
        self.g.hide(|i| hidden[data.kind[i] as usize], |e| has_hidden_types && hidden_types[data.rel_type[e] as usize]);
        self.grid = None;
        self.request_frame();
    }

    /// Lets the layout go on from what is on screen.
    fn warm(&mut self) -> &mut Sim {
        if self.sim.is_none() {
            let g = &self.g;
            let mut sim = Sim::new(g.n, &g.src, &g.dst, Some((g.x.clone(), g.y.clone())));
            sim.pinned = g.class[..g.n].iter().map(|c| c & PINNED != 0).collect();
            self.set_sim(Some(sim));
        }
        self.schedule();
        self.sim.as_mut().expect("just set")
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.out.pause.set_text(if self.paused { "Resume layout" } else { "Pause layout" });
        self.schedule();
    }

    pub fn cancel_rearrange(&mut self) {
        self.layout_revision += 1;
        if let Some(req) = self.rearrange_req.take() {
            req.abort();
        }
    }

    /// Lays everything out anew, pinned nodes included.
    pub fn rearrange(&mut self) {
        self.zoom_until = None;
        if self.paused {
            self.toggle_pause();
        }
        if large_graph(self.g.n, self.g.src.len()) {
            self.cancel_rearrange();
            let revision = self.layout_revision;
            let n = self.g.n;
            let mut bytes = Vec::with_capacity(8 + self.g.src.len() * 8);
            bytes.extend_from_slice(wire::BINARY_LAYOUT_MAGIC);
            bytes.extend_from_slice(&(n as u32).to_le_bytes());
            for (&s, &t) in self.g.src.iter().zip(&self.g.dst) {
                bytes.extend_from_slice(&s.to_le_bytes());
                bytes.extend_from_slice(&t.to_le_bytes());
            }
            let req = host::post_bytes("/api/layout", &bytes, move |r| {
                with_app(|a| {
                    if revision != a.layout_revision || r.status != 200 {
                        return;
                    }
                    a.rearrange_req = None;
                    let Some(body) = r.body else { return };
                    if body.len() != a.g.n * 8 {
                        return;
                    }
                    let (x, y) = wire::decode_f32_pairs_stream(0, a.g.n, |off, len| body.slice(off, len));
                    if x.len() != a.g.n || y.len() != a.g.n || !x.iter().chain(&y).all(|v| v.is_finite()) {
                        return;
                    }
                    for c in &mut a.g.class[..a.g.n] {
                        *c &= !PINNED;
                    }
                    (a.g.x, a.g.y) = (x, y);
                    a.g.refresh_ends();
                    a.grid = None;
                    a.hovered = -1;
                    a.refit();
                });
            });
            self.rearrange_req = Some(req);
            return;
        }
        let selected = self.g.selected;
        self.follow = true;
        self.rebuild(Start::Fresh);
        self.g.select(selected);
    }

    pub fn unpin(&mut self, node: usize) {
        self.g.class[node] &= !PINNED;
        if !large_graph(self.g.n, self.g.src.len()) {
            self.warm().pinned[node] = false;
        }
        self.request_frame();
    }

    /// Takes a node out of the picture (not out of the database).
    pub fn take_out(&mut self, node: usize) {
        self.data.remove(node);
        for v in [&mut self.g.x, &mut self.g.y] {
            v.remove(node);
        }
        self.g.class.remove(node);
        self.g.n -= 1;
        self.rebuild(Start::Keep);
        self.inspect(None);
        self.report("nodes", self.g.n);
        self.report("edges", self.g.src.len());
    }

    pub fn layout_frame(&mut self) {
        let Some(sim) = &mut self.sim else { return };
        let t = host::now();
        loop {
            sim.step();
            if sim.settled() || host::now() - t > STEP_MS {
                break;
            }
        }
        self.g.x.copy_from_slice(&sim.x);
        self.g.y.copy_from_slice(&sim.y);
        let settled = sim.settled();
        self.g.refresh_ends();
        self.grid = None;
        if self.follow {
            self.fit();
        }
        self.dirty = true;
        if settled {
            self.set_sim(None);
            self.report("settled", self.queries);
        }
    }

    /// The whole graph into view.
    pub fn fit(&mut self) {
        let (w, h) = (self.frame.w as f64, self.frame.h as f64);
        let (mut x1, mut x2, mut y1, mut y2) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for i in (0..self.g.n).filter(|&i| self.g.class[i] & HIDDEN == 0) {
            let (x, y) = (self.g.x[i], self.g.y[i]);
            (x1, x2, y1, y2) = (x1.min(x), x2.max(x), y1.min(y), y2.max(y));
        }
        if x1 > x2 {
            (x1, x2, y1, y2) = (0.0, 0.0, 0.0, 0.0);
        }
        let room = |space: f64, size: f64| (space - 80.0 * self.scale).max(20.0) / (size + 2.0 * NODE_RADIUS);
        self.k = room(w, x2 - x1).min(room(h, y2 - y1)).clamp(0.001, 3.0 * self.scale);
        self.ox = (w - self.k * (x1 + x2)) / 2.0;
        self.oy = (h - self.k * (y1 + y2)) / 2.0;
        self.dirty = true;
    }

    /// Fit, and keep the whole graph in view from now on.
    pub fn refit(&mut self) {
        self.zoom_until = None;
        self.follow = true;
        self.fit();
        self.request_frame();
    }

    /// Brings a node to the middle, close enough to read its caption.
    pub fn center(&mut self, node: usize) {
        self.zoom_until = None;
        self.follow = false;
        self.k = self.k.max(1.5 * self.scale);
        self.ox = self.frame.w as f64 / 2.0 - self.g.x[node] * self.k;
        self.oy = self.frame.h as f64 / 2.0 - self.g.y[node] * self.k;
        self.request_frame();
    }

    pub fn draw(&mut self) {
        self.resize();
        let t = host::now();
        let moving = !self.fast_zoom && self.zoom_until.is_some();
        // Prepare the spatial index with the settled picture. Avoid rebuilding
        // during each drag event while the node is still moving.
        if large_graph(self.g.n, self.g.src.len()) && !matches!(self.drag, Some(Drag::Node { moved: true, .. })) {
            self.grid.get_or_insert_with(|| Grid::with_links(&self.g));
        }
        if moving {
            let grid = self.grid.get_or_insert_with(|| Grid::with_links(&self.g));
            self.frame.draw_zoom(&self.g, grid, self.k, self.ox, self.oy);
        } else {
            self.frame.draw_with_grid(&self.g, self.grid.as_ref(), self.k, self.ox, self.oy);
        }
        self.screen.present(self.frame.bytes());
        self.out.canvas.set_attr("style", "");
        self.drawn_view = Some((self.k, self.ox, self.oy));
        if !moving {
            self.draw_captions();
        }
        self.report("zoom-preview", u32::from(moving));
        self.report("zoom-links", self.frame.zoom_link_count());
        self.report("zoom-stride", if moving { self.frame.zoom_stride } else { 0 });
        let render_ms = host::now() - t;
        self.last_render_ms = render_ms;
        self.report("render-ms", render_ms);
        self.report("zoom", self.k / self.scale);
        // Client coordinates of the first node and relationship, so the scripts can point at them.
        let (left, top, _, _) = self.plot_inner_rect();
        let client = |(x, y): (f64, f64)| (left + (x * self.k + self.ox) / self.scale, top + (y * self.k + self.oy) / self.scale);
        if self.g.n > 0 {
            let (x, y) = client((self.g.x[0], self.g.y[0]));
            self.report("probe-x", x);
            self.report("probe-y", y);
        }
        if !self.g.src.is_empty() {
            let (x, y) = client(self.g.middle(0));
            self.report("edge-x", x);
            self.report("edge-y", y);
        }
    }

    fn draw_captions(&mut self) {
        let (k, ox, oy, s) = (self.k, self.ox, self.oy, self.scale);
        let r = NODE_RADIUS * k;
        let (w, h) = (self.frame.w as f64, self.frame.h as f64);
        let place = |x: f64, y: f64| {
            let (x, y) = (x * k + ox, y * k + oy);
            ((0.0..w).contains(&x) && (0.0..h).contains(&y)).then_some((x, y))
        };
        let g = &self.g;
        let full = |class: u8| class & !PINNED == 0;
        let mut nodes: Vec<(usize, f64, f64)> = Vec::new();
        if r >= 2.5 * s {
            let near = (0..g.n).filter(|&i| full(g.class[i]));
            nodes.extend(near.filter_map(|i| place(g.x[i], g.y[i]).map(|(x, y)| (i, x, y))).take(CANDIDATES));
            nodes.sort_by_key(|&(i, ..)| std::cmp::Reverse(g.incident(i).len()));
        }
        // The node under the pointer and the selected one always have their caption.
        let selected = g.selected.and_then(|p| if let Pick::Node(i) = p { Some(i) } else { None });
        for i in [selected, usize::try_from(self.hovered).ok()].into_iter().flatten() {
            if let Some((x, y)) = g.x.get(i).and_then(|&x| place(x, g.y[i])) {
                nodes.retain(|&(j, ..)| i != j);
                nodes.insert(0, (i, x, y));
            }
        }
        let mut boxes = Boxes::default();
        let mut texts = Vec::new();
        let mut missing_props = Vec::new();
        for (i, x, y) in nodes {
            if texts.len() >= CAPTIONS {
                break;
            }
            if self.data.lazy_props {
                let id = self.data.node_ids[i];
                if !self.data.node_props.contains_key(&id) && self.caption_pending.insert(id) {
                    missing_props.push(id);
                }
            }
            let y = y + r + 13.0 * s;
            let text = self.data.caption(i, &self.styles);
            if !text.is_empty() && boxes.place(x, y, text, 12.0 * s) {
                texts.push((x, y, text.to_string()));
            }
        }
        if !missing_props.is_empty() {
            self.fetch_captions(missing_props);
        }
        let mut types = Vec::new();
        if r >= 5.0 * s {
            for (e, &[x0, y0, x1, y1]) in self.g.ends.iter().enumerate().take(CANDIDATES) {
                let (x0, y0, x1, y1) = (x0 as f64, y0 as f64, x1 as f64, y1 as f64);
                // Room for the text between the two nodes.
                let long = matches!(self.g.shape(e), Shape::Loop(..)) || (x1 - x0).hypot(y1 - y0) * k >= 90.0 * s;
                if !full(self.g.class[self.g.n + e]) || !long {
                    continue;
                }
                let (mx, my) = self.g.middle(e);
                let Some((x, y)) = place(mx, my) else { continue };
                let (y, text) = (y + 3.0 * s, self.data.rel_kind(e));
                if types.len() < CAPTIONS && boxes.place(x, y, text, 10.0 * s) {
                    types.push((x, y, text.to_string()));
                }
            }
        }
        self.screen.captions(&format!("{}px system-ui, sans-serif", 10.0 * s), 3.0 * s, "#77777c", &types);
        self.screen.captions(&format!("{}px system-ui, sans-serif", 12.0 * s), 3.0 * s, "#1d1d1f", &texts);
    }

    // ---------- pointer ----------

    /// Client -> canvas pixels.
    fn canvas_point(&self, cx: f64, cy: f64) -> (f64, f64) {
        let (left, top, _, _) = self.plot_inner_rect();
        ((cx - left) * self.scale, (cy - top) * self.scale)
    }

    /// Previews `(k, ox, oy)` by GPU-transforming the already-drawn canvas frame.
    fn preview_transform(&self, k: f64, ox: f64, oy: f64) {
        if let Some((dk, dox, doy)) = self.drawn_view {
            let ratio = k / dk;
            let tx = (ox - dox * ratio) / self.scale;
            let ty = (oy - doy * ratio) / self.scale;
            self.out.canvas.set_attr(
                "style",
                &format!("transform-origin:0 0;transform:translate({tx}px,{ty}px) scale({ratio})"),
            );
        }
    }

    fn model_point(&self, cx: f64, cy: f64) -> (f64, f64) {
        let (x, y) = self.canvas_point(cx, cy);
        ((x - self.ox) / self.k, (y - self.oy) / self.k)
    }

    pub fn hit(&mut self, cx: f64, cy: f64) -> Option<usize> {
        let (x, y) = self.model_point(cx, cy);
        let grid = self.grid.get_or_insert_with(|| {
            if large_graph(self.g.n, self.g.src.len()) {
                Grid::with_links(&self.g)
            } else {
                Grid::build(&self.g.x, &self.g.y, &self.g.class)
            }
        });
        usize::try_from(grid.find(&self.g.x, &self.g.y, x, y, self.k / self.scale)).ok()
    }

    fn hit_edge(&self, cx: f64, cy: f64) -> Option<usize> {
        let (x, y) = self.model_point(cx, cy);
        self.g.edge_at(x, y, 5.0 * self.scale / self.k)
    }

    pub fn pointer_down(&mut self, x: f64, y: f64) {
        self.drag = Some(match self.hit(x, y) {
            Some(node) => Drag::Node { node, x, y, moved: false },
            None => Drag::Pan { x, y, dx: 0.0, dy: 0.0, moved: false },
        });
    }

    pub fn pointer_move(&mut self, cx: f64, cy: f64) {
        let far = |x: f64, y: f64| (cx - x).abs() + (cy - y).abs() > 3.0;
        match &mut self.drag {
            // Panning moves the finished frame with a CSS transform and redraws once where it lands.
            Some(Drag::Pan { x, y, dx, dy, moved }) => {
                *moved |= far(*x, *y);
                if *moved {
                    (*dx, *dy) = (cx - *x, cy - *y);
                    self.follow = false;
                    let (k, ox, oy) = (self.k, self.ox + *dx * self.scale, self.oy + *dy * self.scale);
                    self.preview_transform(k, ox, oy);
                }
            }
            Some(Drag::Node { node, x, y, moved }) => {
                *moved |= far(*x, *y);
                if *moved {
                    let node = *node;
                    let (x, y) = self.model_point(cx, cy);
                    self.follow = false;
                    self.g.class[node] |= PINNED;
                    let large = large_graph(self.g.n, self.g.src.len());
                    if !large {
                        self.warm().hold(node, x, y);
                    }
                    if self.paused || large {
                        // Only this node moves.
                        (self.g.x[node], self.g.y[node]) = (x, y);
                        self.g.refresh_ends();
                        self.grid = None;
                        self.request_frame();
                    }
                }
            }
            None => {
                let node = self.hit(cx, cy).map_or(-1, |i| i as i32);
                let over = node >= 0 || self.g.src.len() <= HOVER_EDGES && self.hit_edge(cx, cy).is_some();
                self.out.canvas.set_class(if over { "over" } else { "" });
                if node != self.hovered {
                    self.hovered = node;
                    self.report("hovered", node);
                    self.request_frame();
                }
            }
        }
    }

    /// `released`: the button went up, rather than the pointer leaving the canvas.
    pub fn pointer_up(&mut self, released: bool) {
        match self.drag.take() {
            Some(Drag::Pan { dx, dy, moved: true, .. }) => {
                self.zoom_until = None;
                self.pan(dx, dy);
                self.draw();
            }
            Some(Drag::Node { node, moved: true, .. }) => {
                if let Some(sim) = &mut self.sim {
                    sim.release();
                }
                self.schedule();
                // Its pin can now be taken out in the inspector.
                if self.g.selected == Some(Pick::Node(node)) {
                    self.inspect(Some(Pick::Node(node)));
                }
            }
            Some(Drag::Node { node, .. }) if released => self.inspect(Some(Pick::Node(node))),
            Some(Drag::Pan { x, y, .. }) if released => {
                let edge = self.hit_edge(x, y).map(Pick::Edge);
                self.inspect(edge);
            }
            _ => {}
        }
    }

    pub fn double_click(&mut self, x: f64, y: f64) {
        if let Some(node) = self.hit(x, y) {
            self.expand(node, Expand::All);
        }
    }

    /// Moves the picture by CSS pixels.
    pub fn pan(&mut self, dx: f64, dy: f64) {
        self.follow = false;
        self.ox += dx * self.scale;
        self.oy += dy * self.scale;
        self.request_frame();
    }

    /// Wheel: zoom by 2^(-deltaY / 200), at most 2x per event, around the pointer.
    pub fn zoom_at(&mut self, cx: f64, cy: f64, delta_y: f64) {
        let (px, py) = self.canvas_point(cx, cy);
        self.zoom(px, py, 2f64.powf((-delta_y / 200.0).clamp(-1.0, 1.0)));
    }

    pub fn zoom_middle(&mut self, by: f64) {
        self.zoom(self.frame.w as f64 / 2.0, self.frame.h as f64 / 2.0, by);
    }

    pub fn sync_zoom_mode(&self) {
        self.out.zoom_mode.set_text(if self.fast_zoom { "Zoom: fast" } else { "Zoom: crisp" });
        self.out.zoom_mode.set_class(if self.fast_zoom { "on" } else { "" });
    }

    pub fn toggle_zoom_mode(&mut self) {
        self.fast_zoom = !self.fast_zoom;
        host::store("boxer.zoom", if self.fast_zoom { "fast" } else { "crisp" });
        self.sync_zoom_mode();
        if self.zoom_until.take().is_some() {
            self.request_frame();
        }
    }

    fn zoom(&mut self, px: f64, py: f64, by: f64) {
        let k = (self.k * by).clamp(0.001, 20.0 * self.scale);
        self.ox = px - (px - self.ox) * k / self.k;
        self.oy = py - (py - self.oy) * k / self.k;
        self.k = k;
        self.follow = false;
        self.report("zoom", self.k / self.scale);
        let preview = if self.fast_zoom {
            self.last_render_ms > 25.0 && self.drawn_view.is_some()
        } else {
            large_graph(self.g.n, self.g.src.len())
        };
        if preview {
            if self.fast_zoom {
                self.preview_transform(self.k, self.ox, self.oy);
            }
            self.zoom_until = Some(host::now() + 140.0);
            self.dirty = true;
            self.schedule();
        } else {
            self.zoom_until = None;
            self.request_frame();
        }
    }

    /// A key pressed on the graph; true if it meant something.
    pub fn graph_key(&mut self, key: &str) -> bool {
        const STEP: f64 = 60.0;
        match key {
            "ArrowLeft" => self.pan(STEP, 0.0),
            "ArrowRight" => self.pan(-STEP, 0.0),
            "ArrowUp" => self.pan(0.0, STEP),
            "ArrowDown" => self.pan(0.0, -STEP),
            "+" | "=" => self.zoom_middle(1.4),
            "-" => self.zoom_middle(1.0 / 1.4),
            "0" => self.refit(),
            "Escape" => self.inspect(None),
            "Enter" | "Delete" | "Backspace" => {
                let Some(Pick::Node(i)) = self.g.selected else { return false };
                if key == "Enter" { self.expand(i, Expand::All) } else { self.take_out(i) }
            }
            _ => return false,
        }
        true
    }

    fn fetch_captions(&self, ids: Vec<i64>) {
        let query = "UNWIND $ids AS i MATCH (n) WHERE id(n) = i RETURN n";
        let body = serde_json::json!({ "query": query, "params": { "ids": ids }, "connect": false, "compact": false }).to_string();
        let queries = self.queries;
        host::post("/api/cypher", &body, move |r| {
            with_app(|a| {
                if a.queries != queries || r.status != 200 {
                    return;
                }
                let Ok(ans) = serde_json::from_str::<wire::Answer>(&r.body) else { return };
                let mut updated = false;
                for n in ans.graph.nodes {
                    a.caption_pending.remove(&n.id);
                    if let Some(idx) = a.data.lookup(n.id) {
                        a.data.node_props.insert(n.id, n.props);
                        a.data.captions.remove(&idx);
                        updated = true;
                    }
                }
                if updated {
                    a.request_frame();
                }
            });
        });
    }

    /// Selects the next node with this text and brings it into view.
    pub fn find_next(&mut self, text: &str) {
        let text = text.trim().to_lowercase();
        if text.is_empty() || self.g.n == 0 {
            return;
        }
        if self.data.lazy_props {
            self.find_remote(&text);
            return;
        }
        let from = if let Some(Pick::Node(i)) = self.g.selected { Some(i) } else { None };
        match self.data.find(&text, from, |i| self.g.class[i] & HIDDEN == 0) {
            Some(i) => {
                self.out.find.set_class("");
                self.show("graph");
                self.center(i);
                self.inspect(Some(Pick::Node(i)));
            }
            None => self.out.find.set_class("none"),
        }
    }

    fn find_remote(&mut self, text: &str) {
        if self.find_hits.0 == text && !self.find_hits.1.is_empty() {
            let len = self.find_hits.1.len();
            for step in 0..len {
                let pos = (self.find_hits.2 + step) % len;
                let id = self.find_hits.1[pos];
                if let Some(idx) = self.data.lookup(id)
                    && self.g.class[idx as usize] & HIDDEN == 0
                {
                    self.find_hits.2 = (pos + 1) % len;
                    self.out.find.set_class("");
                    self.show("graph");
                    self.center(idx as usize);
                    self.inspect(Some(Pick::Node(idx as usize)));
                    return;
                }
            }
            self.out.find.set_class("none");
            return;
        }
        let query = "MATCH (n) WHERE any(l IN labels(n) WHERE toLower(l) CONTAINS $q) \
                     OR any(k IN keys(n) WHERE toLower(toString(n[k])) CONTAINS $q) RETURN n LIMIT 50";
        let body = serde_json::json!({ "query": query, "params": { "q": text }, "connect": false, "compact": false }).to_string();
        let needle = text.to_string();
        let queries = self.queries;
        host::post("/api/cypher", &body, move |r| {
            with_app(|a| {
                if a.queries != queries || r.status != 200 {
                    return;
                }
                let Ok(ans) = serde_json::from_str::<wire::Answer>(&r.body) else {
                    a.out.find.set_class("none");
                    return;
                };
                let mut hits = Vec::new();
                for n in ans.graph.nodes {
                    if a.data.contains(n.id) {
                        hits.push(n.id);
                        a.data.node_props.insert(n.id, n.props);
                    }
                }
                a.find_hits = (needle.clone(), hits, 0);
                if a.find_hits.1.is_empty() {
                    a.out.find.set_class("none");
                } else {
                    a.find_remote(&needle);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(json: &str) -> wire::Graph {
        serde_json::from_str(json).unwrap()
    }

    const FIRST: &str = r#"{"truncated":false,"nodes":[{"id":5,"labels":["A"],"props":{"name":"Zoë"}},{"id":9,"labels":["A","B"],"props":{"n":17}},{"id":2,"labels":[],"props":{}}],
                        "rels":[{"id":1,"type":"R","start":9,"end":5,"props":{}},{"id":2,"type":"R","start":2,"end":5,"props":{}}]}"#;

    #[test]
    fn merging_adds_only_what_is_new() {
        let mut d = Data::default();
        assert_eq!(d.merge(graph(FIRST)), 3);
        assert_eq!(d.merge(graph(FIRST)), 0);
        assert_eq!(d.edges(), (vec![1, 2], vec![0, 0]));
        // Coloured by the rarer label.
        assert_eq!((0..3).map(|i| d.label(i)).collect::<Vec<_>>(), ["A", "B", ""]);
    }

    #[test]
    fn removing_keeps_the_rest_in_order() {
        let mut d = Data::default();
        d.merge(graph(FIRST));
        d.remove(1);
        assert_eq!(d.node_ids, [5, 2]);
        assert_eq!((d.edges(), d.label(1)), ((vec![1], vec![0]), ""));
    }

    #[test]
    fn finding_goes_round() {
        let mut d = Data::default();
        d.merge(graph(FIRST));
        let find = |t, from| d.find(t, from, |_| true);
        assert_eq!((find("zoë", None), find("17", None), find("b", None), find("nothing", None)), (Some(0), Some(1), Some(1), None));
        assert_eq!((find("a", None), find("a", Some(0)), find("a", Some(1))), (Some(0), Some(1), Some(0)));
        // A property's name is not its value, and hidden nodes are passed over.
        assert_eq!((find("name", None), d.find("a", None, |i| i != 0)), (None, Some(1)));
    }

    #[test]
    fn compact_merge_decodes_columns_and_indices() {
        use base64::prelude::*;
        let i64s = |xs: &[i64]| BASE64_STANDARD.encode(xs.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        let u16s = |xs: &[u16]| BASE64_STANDARD.encode(xs.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        let u32s = |xs: &[u32]| BASE64_STANDARD.encode(xs.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        let compact = wire::CompactGraph {
            nodes: 3,
            rels: 2,
            label_sets: vec![vec!["A".into()], vec!["A".into(), "B".into()], vec![]],
            node_ids: i64s(&[5, 9, 2]),
            node_labels: u16s(&[0, 1, 2]),
            rel_types: vec!["R".into()],
            rel_ids: i64s(&[1, 2]),
            rel_type: u16s(&[0, 0]),
            rel_ends: u32s(&[1, 0, 2, 0]),
            positions: None,
            prop_keys: vec!["name".into()],
            label_prop_keys: BTreeMap::from([("A".into(), vec!["name".into()])]),
        };
        let mut d = Data::default();
        assert_eq!(
            d.merge(wire::Graph { nodes: Vec::new(), rels: Vec::new(), truncated: false, compact: Some(compact), binary: None }),
            3
        );
        assert!(d.lazy_props);
        assert_eq!(d.node_ids, [5, 9, 2]);
        assert_eq!(d.edges(), (vec![1, 2], vec![0, 0]));
        assert_eq!((0..3).map(|i| d.label(i)).collect::<Vec<_>>(), ["A", "B", ""]);
        assert_eq!(d.rel_kind(0), "R");
        d.remove(1);
        assert_eq!(d.node_ids, [5, 2]);
        assert_eq!(d.edges(), (vec![1], vec![0]));
    }

    #[test]
    fn captions_do_not_overlap() {
        let mut l = Boxes::default();
        assert!(l.place(100.0, 100.0, "Ada", 12.0));
        assert!(!l.place(105.0, 104.0, "Ben", 12.0));
        assert!(l.place(105.0, 116.0, "Ben", 12.0) && l.place(140.0, 100.0, "Cleo", 12.0));
    }

    #[test]
    fn large_sorted_binary_merge_omits_hashmap_and_uses_binary_search() {
        let n = MAX_HASH_INDEX_NODES + 5;
        let node_ids: Vec<i64> = (1..=n as i64).map(|i| i * 3).collect();
        let node_labels = vec![0u16; n];
        let bin = wire::BinaryCompactGraph {
            nodes: n,
            rels: 1,
            label_sets: vec![vec!["A".into()]],
            node_ids,
            node_labels,
            rel_types: vec!["R".into()],
            rel_ids: vec![99],
            rel_type: vec![0],
            rel_src: vec![0],
            rel_dst: vec![(n - 1) as u32],
            positions: None,
            prop_keys: Vec::new(),
            label_prop_keys: BTreeMap::new(),
        };
        let mut d = Data::default();
        assert_eq!(d.merge(wire::Graph { nodes: Vec::new(), rels: Vec::new(), truncated: false, compact: None, binary: Some(bin) }), n);
        assert!(d.index.is_empty(), "large graphs should not allocate a HashMap index");
        assert!(d.node_ids_sorted);
        assert_eq!(d.lookup(3), Some(0));
        assert_eq!(d.lookup((n as i64) * 3), Some((n - 1) as u32));
        assert_eq!(d.lookup(4), None);
    }
}
