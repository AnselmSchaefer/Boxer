//! The graph as columns (structure of arrays) plus a CSR index of incident edges, and the style
//! state as one class byte per element: a class change is a byte write. Each node carries a
//! colour, selection state, and shapes for relationships that a straight line cannot show:
//! several between the same two nodes, and from a node to itself.

/// Not selected, nor next to the selected element.
pub const FADED: u8 = 1;
/// Neither drawn nor found by the pointer.
pub const HIDDEN: u8 = 2;
/// Put in its place by the user; the layout leaves it there.
pub const PINNED: u8 = 4;

pub const NODE_RADIUS: f64 = 4.0;
/// Distance between parallel relationships where they are furthest apart.
const SPREAD: f64 = 9.0;

/// A selected node or edge.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pick {
    Node(usize),
    Edge(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    Line,
    /// A quadratic curve with this control point.
    Curve(f64, f64),
    /// A circle (centre, radius) that starts and ends at the node.
    Loop(f64, f64, f64),
}

#[derive(Default)]
pub struct Graph {
    pub n: usize,
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub src: Vec<u32>,
    pub dst: Vec<u32>,
    /// Both endpoints of every edge (x0, y0, x1, y1) in f32 (16 bytes/edge instead of 32),
    /// refreshed whenever positions change. Streaming these avoids random x[dst]/y[dst] cache
    /// misses while keeping 10M-node edge buffers comfortably inside 32-bit Wasm linear memory.
    pub ends: Vec<[f32; 4]>,
    /// Changes whenever anything the edge layer depends on changes (positions, edge classes),
    /// unique across graphs, so the renderer can reuse its edge layer for node-only changes.
    pub edge_version: u64,
    /// Incident edges of node i, in edge order: inc[inc_off[i]..inc_off[i + 1]].
    inc_off: Vec<u32>,
    inc: Vec<u32>,
    /// Class bits per element (nodes first, then edges) and a packed 0xRRGGBB per node.
    pub class: Vec<u8>,
    pub color: Vec<u32>,
    pub selected: Option<Pick>,
    /// Per edge: how far its middle is from the straight line (for a loop: how many loops the node
    /// has before this one). Empty if every edge is a straight line, as in most graphs.
    bend: Vec<f32>,
}

impl Graph {
    pub fn new(x: Vec<f64>, y: Vec<f64>, color: Vec<u32>, src: Vec<u32>, dst: Vec<u32>) -> Graph {
        let n = x.len();
        let (inc_off, inc) = incidence(n, &src, &dst);
        let class = vec![0; n + src.len()];
        let bend = bends(&src, &dst);
        let mut g =
            Graph { n, x, y, src, dst, ends: Vec::new(), edge_version: 0, inc_off, inc, class, color, selected: None, bend };
        g.refresh_ends();
        g
    }

    /// Call after moving nodes.
    pub fn refresh_ends(&mut self) {
        self.touch_edges();
        let (x, y) = (&self.x, &self.y);
        self.ends.clear();
        self.ends.extend(self.src.iter().zip(&self.dst).map(|(&s, &t)| {
            let (s, t) = (s as usize, t as usize);
            [x[s] as f32, y[s] as f32, x[t] as f32, y[t] as f32]
        }));
    }

    #[inline(always)]
    pub fn edge_ends(&self, e: usize) -> [f64; 4] {
        let [x0, y0, x1, y1] = self.ends[e];
        [x0 as f64, y0 as f64, x1 as f64, y1 as f64]
    }

    pub fn all_straight(&self) -> bool {
        self.bend.is_empty()
    }

    pub fn shape(&self, e: usize) -> Shape {
        let Some(&bend) = self.bend.get(e) else { return Shape::Line };
        let [x0, y0, x1, y1] = self.edge_ends(e);
        if self.src[e] == self.dst[e] {
            let r = 6.0 + 3.5 * bend as f64;
            return Shape::Loop(x0, y0 - 0.8 * NODE_RADIUS - r, r);
        }
        if bend == 0.0 {
            return Shape::Line;
        }
        // Edges in both directions count from the same side.
        let side = if self.src[e] < self.dst[e] { 1.0 } else { -1.0 };
        let (dx, dy) = ((x1 - x0) * side, (y1 - y0) * side);
        let by = 2.0 * bend as f64 / dx.hypot(dy).max(1e-9);
        Shape::Curve((x0 + x1) / 2.0 - dy * by, (y0 + y1) / 2.0 + dx * by)
    }

    /// The points of an edge that is not a straight line, as a polyline.
    pub fn polyline(&self, e: usize, out: &mut Vec<(f64, f64)>) {
        const STEPS: usize = 14;
        let [x0, y0, x1, y1] = self.edge_ends(e);
        out.clear();
        let t = |i: usize| i as f64 / STEPS as f64;
        match self.shape(e) {
            Shape::Line => out.extend([(x0, y0), (x1, y1)]),
            Shape::Curve(cx, cy) => out.extend((0..=STEPS).map(|i| {
                let (t, u) = (t(i), 1.0 - t(i));
                (u * u * x0 + 2.0 * u * t * cx + t * t * x1, u * u * y0 + 2.0 * u * t * cy + t * t * y1)
            })),
            Shape::Loop(cx, cy, r) => out.extend((0..=STEPS).map(|i| {
                let a = std::f64::consts::TAU * t(i);
                (cx + r * a.sin(), cy + r * a.cos())
            })),
        }
    }

    /// The middle of an edge, where its caption goes.
    pub fn middle(&self, e: usize) -> (f64, f64) {
        let [x0, y0, x1, y1] = self.edge_ends(e);
        let (mx, my) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        match self.shape(e) {
            Shape::Line => (mx, my),
            Shape::Curve(cx, cy) => ((mx + cx) / 2.0, (my + cy) / 2.0),
            Shape::Loop(cx, cy, r) => (cx, cy - r),
        }
    }

    /// The visible edge nearest to a point, if one is within `reach`.
    pub fn edge_at(&self, x: f64, y: f64, reach: f64) -> Option<usize> {
        let mut best = (reach * reach, None);
        let mut points = Vec::new();
        for (e, &[x0, y0, x1, y1]) in self.ends.iter().enumerate() {
            if self.class[self.n + e] & HIDDEN != 0 {
                continue;
            }
            let (x0, y0, x1, y1) = (x0 as f64, y0 as f64, x1 as f64, y1 as f64);
            let d = if self.all_straight() || self.shape(e) == Shape::Line {
                if x < x0.min(x1) - reach || x > x0.max(x1) + reach || y < y0.min(y1) - reach || y > y0.max(y1) + reach {
                    continue;
                }
                distance2(x, y, (x0, y0), (x1, y1))
            } else {
                self.polyline(e, &mut points);
                points.windows(2).map(|p| distance2(x, y, p[0], p[1])).fold(f64::MAX, f64::min)
            };
            if d < best.0 {
                best = (d, Some(e));
            }
        }
        best.1
    }

    /// Sets which elements are hidden. A selected element that is now hidden is no longer selected.
    pub fn hide(&mut self, node: impl Fn(usize) -> bool, edge: impl Fn(usize) -> bool) {
        for i in 0..self.n {
            self.class[i] = self.class[i] & !HIDDEN | if node(i) { HIDDEN } else { 0 };
        }
        for e in 0..self.src.len() {
            let ends = self.class[self.src[e] as usize] | self.class[self.dst[e] as usize];
            let hidden = ends & HIDDEN != 0 || edge(e);
            self.class[self.n + e] = self.class[self.n + e] & !HIDDEN | if hidden { HIDDEN } else { 0 };
        }
        self.touch_edges();
        let gone = |p| self.class[match p {
            Pick::Node(i) => i,
            Pick::Edge(e) => self.n + e,
        }] & HIDDEN != 0;
        if self.selected.is_some_and(gone) {
            self.select(None);
        }
    }

    fn touch_edges(&mut self) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.edge_version = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// The edges touching node `i`; a self-loop once.
    pub fn incident(&self, i: usize) -> &[u32] {
        &self.inc[self.inc_off[i] as usize..self.inc_off[i + 1] as usize]
    }

    /// Selects an element and fades everything but it and its neighbours, or clears both.
    pub fn select(&mut self, pick: Option<Pick>) {
        if self.selected == pick {
            return;
        }
        self.selected = pick;
        self.touch_edges();
        let faded = if pick.is_some() { FADED } else { 0 };
        self.class.iter_mut().for_each(|c| *c = *c & !FADED | faded);
        let edges = match pick {
            None => return,
            Some(Pick::Node(v)) => {
                self.class[v] &= !FADED;
                self.incident(v).to_vec()
            }
            Some(Pick::Edge(e)) => vec![e as u32],
        };
        for e in edges.into_iter().map(|e| e as usize) {
            for i in [self.n + e, self.src[e] as usize, self.dst[e] as usize] {
                self.class[i] &= !FADED;
            }
        }
    }
}

/// Squared distance from a point to a line segment.
fn distance2(x: f64, y: f64, (x0, y0): (f64, f64), (x1, y1): (f64, f64)) -> f64 {
    let (dx, dy) = (x1 - x0, y1 - y0);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((x - x0) * dx + (y - y0) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (ex, ey) = (x0 + t * dx - x, y0 + t * dy - y);
    ex * ex + ey * ey
}

/// See `Graph::bend`.
fn bends(src: &[u32], dst: &[u32]) -> Vec<f32> {
    let mut pairs: Vec<(u64, u32)> =
        src.iter().zip(dst).enumerate().map(|(e, (&s, &t))| ((s.min(t) as u64) << 32 | s.max(t) as u64, e as u32)).collect();
    pairs.sort_unstable();
    let mut bend = Vec::new();
    for group in pairs.chunk_by(|a, b| a.0 == b.0) {
        let is_loop = group[0].0 >> 32 == group[0].0 & 0xffff_ffff;
        if group.len() == 1 && !is_loop {
            continue;
        }
        bend.resize(src.len(), 0.0);
        for (i, &(_, e)) in group.iter().enumerate() {
            bend[e as usize] = if is_loop { i as f32 } else { (i as f32 - (group.len() - 1) as f32 / 2.0) * SPREAD as f32 };
        }
    }
    bend
}

pub use boxer_layout::incidence;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selecting_fades_everything_but_the_neighbourhood() {
        let mut g = Graph::new(vec![0.0; 4], vec![0.0; 4], vec![0; 4], vec![0, 1, 2, 0], vec![1, 2, 3, 0]);
        assert_eq!(g.incident(0), [0, 3]);
        g.select(Some(Pick::Node(0)));
        assert_eq!(g.class, [0, 0, FADED, FADED, 0, FADED, FADED, 0]);
        g.select(Some(Pick::Edge(2)));
        assert_eq!(g.class, [FADED, FADED, 0, 0, FADED, FADED, 0, FADED]);
        g.select(None);
        assert!(g.class.iter().all(|&c| c == 0));
    }

    #[test]
    fn hiding_a_node_hides_its_edges_and_its_selection() {
        let mut g = Graph::new(vec![0.0; 3], vec![0.0; 3], vec![0; 3], vec![0, 1], vec![1, 2]);
        g.select(Some(Pick::Edge(0)));
        g.hide(|i| i == 0, |_| false);
        assert_eq!((g.class.clone(), g.selected), (vec![HIDDEN, 0, 0, HIDDEN, 0], None));
        g.hide(|_| false, |e| e == 1);
        assert_eq!(g.class, [0, 0, 0, 0, HIDDEN]);
    }

    #[test]
    fn parallel_edges_and_loops_have_their_own_paths() {
        // Two edges 0 -> 1, one 1 -> 0, a single edge 1 -> 2, and two loops at 2.
        let (src, dst) = (vec![0, 0, 1, 1, 2, 2], vec![1, 1, 0, 2, 2, 2]);
        let g = Graph::new(vec![0.0, 100.0, 200.0], vec![0.0; 3], vec![0; 3], src, dst);
        let mut middles: Vec<f64> = (0..3).map(|e| g.middle(e).1).collect();
        middles.sort_by(f64::total_cmp);
        assert_eq!(middles, [-SPREAD, 0.0, SPREAD]);
        assert_eq!(g.shape(3), Shape::Line);
        assert!(matches!((g.shape(4), g.shape(5)), (Shape::Loop(_, _, a), Shape::Loop(_, _, b)) if b > a));
        // Each is found where it is drawn, and nothing is found where nothing is.
        for e in 0..6 {
            let (x, y) = g.middle(e);
            assert_eq!(g.edge_at(x, y, 1.0), Some(e));
        }
        assert_eq!(g.edge_at(50.0, 30.0, 5.0), None);
        assert!(Graph::new(vec![0.0; 2], vec![0.0; 2], vec![0; 2], vec![0], vec![1]).all_straight());
    }
}
