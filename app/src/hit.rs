//! Hit testing with a uniform grid over node centres. Cytoscape's findNearestElements visits every
//! element on every pointer move; the grid visits the nodes near the pointer. Same rule for nodes:
//! the circle of radius 4 + 2/zoom (an 8 px node plus a 2 px margin), topmost
//! (latest) node first. Hidden nodes are not in the grid.

use crate::graph::HIDDEN;

#[derive(Default)]
pub struct Grid {
    x0: f64,
    y0: f64,
    cell: f64,
    cols: usize,
    rows: usize,
    off: Vec<u32>,
    ids: Vec<u32>,
}

impl Grid {
    /// `class`: the nodes' class bytes come first.
    pub fn build(x: &[f64], y: &[f64], class: &[u8]) -> Grid {
        let n = x.len();
        let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for i in 0..n {
            x0 = x0.min(x[i]);
            x1 = x1.max(x[i]);
            y0 = y0.min(y[i]);
            y1 = y1.max(y[i]);
        }
        if n == 0 {
            return Grid::default();
        }
        // About two nodes per cell, and never smaller than a node.
        let area = ((x1 - x0) * (y1 - y0)).max(1.0);
        let cell = (2.0 * area / n as f64).sqrt().max(8.0);
        let cols = (((x1 - x0) / cell).floor() as usize + 1).max(1);
        let rows = (((y1 - y0) / cell).floor() as usize + 1).max(1);
        let mut g = Grid { x0, y0, cell, cols, rows, off: vec![0; cols * rows + 1], ids: Vec::new() };
        let shown = |i: &usize| class[*i] & HIDDEN == 0;
        let mut cell_of = vec![0u32; n];
        for i in (0..n).filter(shown) {
            let c = g.cell_index(x[i], y[i]);
            cell_of[i] = c as u32;
            g.off[c + 1] += 1;
        }
        for k in 0..cols * rows {
            g.off[k + 1] += g.off[k];
        }
        let mut fill = g.off.clone();
        g.ids = vec![0; g.off[cols * rows] as usize];
        for i in (0..n).filter(shown) {
            let c = cell_of[i] as usize;
            g.ids[fill[c] as usize] = i as u32;
            fill[c] += 1;
        }
        g
    }

    fn cell_index(&self, x: f64, y: f64) -> usize {
        let c = ((x - self.x0) / self.cell).floor().clamp(0.0, (self.cols - 1) as f64) as usize;
        let r = ((y - self.y0) / self.cell).floor().clamp(0.0, (self.rows - 1) as f64) as usize;
        r * self.cols + c
    }

    /// The topmost node whose hit circle contains model point (px, py), or -1.
    pub fn find(&self, x: &[f64], y: &[f64], px: f64, py: f64, zoom: f64) -> i32 {
        if self.ids.is_empty() {
            return -1;
        }
        let r = 4.0 + 2.0 / zoom;
        let cell = |v: f64, o: f64, max: usize| ((v - o) / self.cell).floor().clamp(0.0, (max - 1) as f64) as usize;
        let (c0, c1) = (cell(px - r, self.x0, self.cols), cell(px + r, self.x0, self.cols));
        let (r0, r1) = (cell(py - r, self.y0, self.rows), cell(py + r, self.y0, self.rows));
        let mut best = -1i32;
        for row in r0..=r1 {
            for col in c0..=c1 {
                let k = row * self.cols + col;
                for &i in &self.ids[self.off[k] as usize..self.off[k + 1] as usize] {
                    if (i as i32) > best {
                        let (dx, dy) = (px - x[i as usize], py - y[i as usize]);
                        if dx * dx + dy * dy <= r * r {
                            best = i as i32;
                        }
                    }
                }
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_topmost_visible_node() {
        let (x, y) = ([0.0, 1.0, 50.0], [0.0, 0.0, 50.0]);
        assert_eq!(Grid::build(&x, &y, &[0, 0, 0]).find(&x, &y, 0.5, 0.0, 1.0), 1);
        assert_eq!(Grid::build(&x, &y, &[0, HIDDEN, 0]).find(&x, &y, 0.5, 0.0, 1.0), 0);
        assert_eq!(Grid::build(&x, &y, &[HIDDEN; 3]).find(&x, &y, 0.5, 0.0, 1.0), -1);
        assert_eq!(Grid::build(&x, &y, &[0; 3]).find(&x, &y, 25.0, 25.0, 1.0), -1);
    }
}
