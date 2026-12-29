//! What surrounds the picture: legend with styles, details of the selected element, the table,
//! downloads and the sidebar. Everything from the database is set as text, never as HTML.

use crate::app::{App, Expand, with_app};
use crate::graph::{PINNED, Pick};
use crate::host::{self, El};
use crate::ui::{Hidden, Tab};
use crate::wire::{self, count, cypher_name, thousands};
use polder_runtime::DomElement;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const STYLES: &str = "boxer.styles";
/// Node colours by label, in order of first use.
const PALETTE: [u32; 10] =
    [0x4c78a8, 0xf58518, 0x54a24b, 0xe45756, 0x72b7b2, 0xb279a2, 0xeeca3b, 0x9d755d, 0xff9da6, 0x3d5a40];
const NO_LABEL: u32 = 0x8c8c8c;
/// Relationships listed for a node, and nodes or relationships looked at for property names.
const LISTED: usize = 100;
const LOOKED_AT: usize = 2_000;
/// Larger downloads do not fit in a `data:` URL.
const MAX_DOWNLOAD: usize = 8_000_000;

// ---------- styles ----------

#[derive(Serialize, Deserialize)]
struct Style {
    color: u32,
    /// A property, `:label` or `:id`; none for the automatic choice.
    caption: Option<String>,
}

/// How each label looks, kept in the browser.
#[derive(Default)]
pub struct Styles(BTreeMap<String, Style>);

impl Styles {
    pub fn load() -> Styles {
        Styles(host::stored(STYLES).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
    }

    fn save(&self) {
        host::store(STYLES, &serde_json::json!(self.0).to_string());
    }

    /// Gives labels seen for the first time a colour, which they then keep.
    pub fn assign(&mut self, labels: &[String]) {
        if self.add(labels) {
            self.save();
        }
    }

    fn add(&mut self, labels: &[String]) -> bool {
        let before = self.0.len();
        for l in labels.iter().filter(|l| !l.is_empty()) {
            let next = nth_color(self.0.len());
            self.0.entry(l.clone()).or_insert(Style { color: next, caption: None });
        }
        self.0.len() > before
    }

    pub fn color(&self, label: &str) -> u32 {
        self.0.get(label).map_or(NO_LABEL, |s| s.color)
    }

    pub fn caption(&self, label: &str) -> Option<&str> {
        self.0.get(label)?.caption.as_deref()
    }

    fn change(&mut self, label: &str, f: impl FnOnce(&mut Style)) {
        if let Some(s) = self.0.get_mut(label) {
            f(s);
            self.save();
        }
    }
}

/// The palette, and after it hues a golden angle apart.
fn nth_color(n: usize) -> u32 {
    if let Some(&c) = PALETTE.get(n) {
        return c;
    }
    let hue = (n as f64 * 0.618_034).fract() * 6.0;
    let channel = |shift: f64| {
        let x = ((hue + shift) % 6.0 - 3.0).abs() - 1.0;
        (80.0 + 120.0 * x.clamp(0.0, 1.0)) as u32
    };
    channel(0.0) << 16 | channel(4.0) << 8 | channel(2.0)
}

fn css(color: u32) -> String {
    format!("#{color:06x}")
}

/// Keep the legend mounted while changing visibility or choosing a caption.
/// A label has a slot for its caption choices, a relationship type does not.
pub struct LegendRow {
    name: String,
    row: El,
    eye: El,
    choices: Option<El>,
    off: bool,
}

impl LegendRow {
    fn sync(&mut self, hidden: &Hidden) {
        let names = if self.choices.is_some() { &hidden.labels } else { &hidden.types };
        let off = names.contains(&self.name);
        if self.off != off {
            self.off = off;
            self.row.set_class(if off { "legend off" } else { "legend" });
            self.eye.set_text(if off { "show" } else { "hide" });
        }
    }
}

// ---------- the table ----------

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Sort {
    #[default]
    Original,
    Ascending(usize),
    Descending(usize),
}

impl Sort {
    pub fn next(self, column: usize) -> Self {
        match self {
            Self::Ascending(c) if c == column => Self::Descending(c),
            Self::Descending(c) if c == column => Self::Original,
            _ => Self::Ascending(column),
        }
    }
}

struct TableView {
    root: El,
    headers: Vec<El>,
    /// Keyed by the original result index, even for duplicate values.
    rows: Vec<El>,
}

/// The rows as the server sent them, and the order they are shown in.
#[derive(Default)]
pub struct Table {
    pub columns: Vec<String>,
    rows: Vec<Vec<String>>,
    nodes: Vec<Vec<Option<i64>>>,
    /// Rows in the whole result; the server sends only the first of them.
    total: usize,
    order: Vec<usize>,
    view: Option<TableView>,
}

impl Table {
    pub fn new(columns: Vec<String>, rows: Vec<Vec<String>>, nodes: Vec<Vec<Option<i64>>>, total: usize) -> Table {
        let order = (0..rows.len()).collect();
        Table { columns, rows, nodes, total, order, view: None }
    }

    pub fn sort(&mut self, sort: Sort) {
        self.order.iter_mut().enumerate().for_each(|(i, r)| *r = i);
        if let Sort::Ascending(c) | Sort::Descending(c) = sort {
            let rows = &self.rows;
            self.order.sort_by(|&a, &b| {
                let o = wire::compare(&rows[a][c], &rows[b][c]);
                if sort == Sort::Descending(c) { o.reverse() } else { o }
            });
        }
        let Some(view) = &self.view else { return };
        for (i, header) in view.headers.iter().enumerate() {
            let mark = match sort {
                Sort::Ascending(c) if c == i => " ↑",
                Sort::Descending(c) if c == i => " ↓",
                _ => "",
            };
            header.set_text(&format!("{}{mark}", self.columns[i]));
        }
        for &r in &self.order {
            view.root.append_child(&view.rows[r]);
        }
    }

    fn csv(&self) -> String {
        let rows: Vec<Vec<String>> = self.order.iter().map(|&i| self.rows[i].clone()).collect();
        wire::csv(&self.columns, &rows)
    }
}

impl App {
    pub fn fill_table(&mut self) {
        self.ui.sort.set(Sort::Original);
        let (out, t) = (&self.out.table, &self.table);
        out.0.replace_children();
        if t.columns.is_empty() {
            out.append_child(&self.el("p", "muted", "This statement returns no rows."));
            return;
        }
        let table = self.el("table", "", "");
        let head = self.el("tr", "", "");
        let mut headers = Vec::with_capacity(t.columns.len());
        let mut rows = Vec::with_capacity(t.rows.len());
        for (i, c) in t.columns.iter().enumerate() {
            let th = self.el("th", "", "");
            let b = self.button("sort", c, "data-sort", &i.to_string());
            b.set_attr("title", "Sort by this column");
            th.append_child(&b);
            headers.push(b);
            head.append_child(&th);
        }
        table.append_child(&head);
        for r in 0..t.rows.len() {
            let tr = self.el("tr", "", "");
            for (i, cell) in t.rows[r].iter().enumerate() {
                match t.nodes.get(r).and_then(|n| n[i]) {
                    Some(id) => {
                        let td = self.el("td", "", "");
                        let b = self.button("node", cell, "data-show", &id.to_string());
                        b.set_attr("title", "Show in the graph");
                        td.append_child(&b);
                        tr.append_child(&td);
                    }
                    None => tr.append_child(&self.el("td", "", cell)),
                }
            }
            table.append_child(&tr);
            rows.push(tr);
        }
        out.append_child(&table);
        if t.rows.len() < t.total {
            let text = format!("The first {} of {}.", thousands(t.rows.len()), count(t.total, "row"));
            out.append_child(&self.el("p", "muted", &text));
        }
        self.table.view = Some(TableView { root: table, headers, rows });
    }

    /// Shows a node of the table in the graph.
    pub fn show_node(&mut self, id: i64) {
        if let Some(i) = self.data.lookup(id) {
            self.show(Tab::Graph);
            self.center(i as usize);
            self.inspect(Some(Pick::Node(i as usize)));
        }
    }

    // ---------- downloads ----------

    /// The `data:` URL of a download, or None after telling the user why not.
    pub fn download(&self, what: &str) -> Option<String> {
        if what != "png" && what != "csv" && self.data.lazy_props {
            self.message("This result is too large to download from the page. The HTTP API can deliver it: see “HTTP API” in the README.", true);
            return None;
        }
        let (mime, text) = match what {
            "png" => return Some(self.screen.png()),
            "csv" => ("text/csv", self.table.csv()),
            _ => ("application/json", self.data.to_json()),
        };
        if text.len() > MAX_DOWNLOAD {
            self.message("This result is too large to download from the page. The HTTP API can deliver it: see “HTTP API” in the README.", true);
            return None;
        }
        Some(wire::data_url(mime, &text))
    }

    // ---------- legend and details ----------

    /// Selects an element and shows its details; None shows the legend.
    pub fn inspect(&mut self, pick: Option<Pick>) {
        let pick = pick.filter(|p| match *p {
            Pick::Node(i) => i < self.g.n,
            Pick::Edge(e) => e < self.data.rel_count(),
        });
        // Expansion and pin changes can refresh the same index with new details.
        self.ui.selection.set_force(pick);
    }

    pub fn render_inspector(&mut self, pick: Option<Pick>) {
        self.g.select(pick);
        self.report("selected", match pick {
            None => "-1".to_string(),
            Some(Pick::Node(i)) => i.to_string(),
            Some(Pick::Edge(e)) => format!("edge {e}"),
        });
        self.request_frame();
        self.legend_rows.clear();
        self.out.inspector.0.replace_children();
        match pick {
            None => self.legend(),
            Some(Pick::Node(i)) => self.node_details(i),
            Some(Pick::Edge(e)) => self.edge_details(e),
        }
    }

    fn legend(&mut self) {
        let to = self.out.inspector.clone();
        if self.g.n == 0 {
            to.append_child(&self.el("p", "muted", "No nodes in this result."));
            return;
        }
        let mut uses = vec![0usize; self.data.kinds.len()];
        self.data.kind.iter().for_each(|&k| uses[k as usize] += 1);
        let mut kinds: Vec<(usize, &String)> = uses.into_iter().zip(&self.data.kinds).collect();
        kinds.sort_by_key(|&(n, _)| std::cmp::Reverse(n));
        to.append_child(&self.el("h3", "", "Nodes"));
        for (n, label) in kinds {
            let off = self.ui.hidden.with_untracked(|h| h.labels.contains(label));
            let row = self.el("div", if off { "legend off" } else { "legend" }, "");
            let color = css(self.styles.color(label));
            if label.is_empty() {
                let dot = self.el("i", "", "");
                dot.set_attr("style", &format!("background:{color}"));
                row.append_child(&dot);
                row.append_child(&self.el("span", "name", "(no label)"));
            } else {
                let pick = self.el("input", "", "");
                pick.set_attr("type", "color");
                pick.set_attr("value", &color);
                pick.set_attr("data-color", label);
                pick.set_attr("aria-label", &format!("Colour of {label}"));
                row.append_child(&pick);
                let name = self.button("name", label, "data-style", label);
                name.set_attr("title", "Choose the caption");
                row.append_child(&name);
            }
            row.append_child(&self.el("small", "", &thousands(n)));
            let eye = self.button("eye", if off { "show" } else { "hide" }, "data-hide-label", label);
            row.append_child(&eye);
            to.append_child(&row);
            let slot = self.el("div", "", "");
            to.append_child(&slot);
            self.legend_rows.push(LegendRow { name: label.clone(), row, eye, choices: Some(slot), off });
        }
        let mut type_counts = vec![0usize; self.data.rel_types.len()];
        self.data.rel_type.iter().for_each(|&t| type_counts[t as usize] += 1);
        let types: BTreeMap<&str, usize> = self
            .data
            .rel_types
            .iter()
            .zip(type_counts)
            .filter(|(_, n)| *n > 0)
            .map(|(t, n)| (t.as_str(), n))
            .collect();
        if !types.is_empty() {
            to.append_child(&self.el("h3", "", "Relationships"));
        }
        for (t, n) in types {
            let off = self.ui.hidden.with_untracked(|h| h.types.contains(t));
            let row = self.el("div", if off { "legend off" } else { "legend" }, "");
            row.append_child(&self.el("span", "name", t));
            row.append_child(&self.el("small", "", &thousands(n)));
            let eye = self.button("eye", if off { "show" } else { "hide" }, "data-hide-type", t);
            row.append_child(&eye);
            to.append_child(&row);
            self.legend_rows.push(LegendRow { name: t.into(), row, eye, choices: None, off });
        }
        self.show_choices(self.ui.styling.get_untracked().as_deref());
        for hint in [
            "Click a node or relationship for its details. Double-click a node to load its neighbours. Drag a node to pin it, drag the background to move, scroll to zoom.",
            "Keys, with the graph focused: arrows, + and −, 0 to fit, Enter to load neighbours, Delete to take a node out, Esc.",
        ] {
            to.append_child(&self.el("p", "muted", hint));
        }
    }

    pub fn update_visibility(&mut self) {
        self.ui.hidden.with(|hidden| {
            for row in &mut self.legend_rows {
                row.sync(hidden);
            }
        });
        if self.g.n != 0 {
            self.apply_hidden();
        }
    }

    pub fn show_choices(&self, label: Option<&str>) {
        for row in &self.legend_rows {
            if let Some(slot) = &row.choices {
                slot.0.replace_children();
                if Some(row.name.as_str()) == label {
                    slot.append_child(&self.caption_choice(&row.name));
                }
            }
        }
    }

    /// The buttons to choose what is written under nodes with this label.
    fn caption_choice(&self, label: &str) -> El {
        let row = self.el("div", "choice", "Caption: ");
        let mut names: std::collections::BTreeSet<String> = Default::default();
        if let Some(keys) = self.data.label_prop_keys.get(label) {
            names.extend(keys.iter().cloned());
        }
        if !self.data.lazy_props {
            let own = (0..self.data.node_count()).filter(|&i| self.data.label(i) == label);
            own.take(LOOKED_AT).for_each(|i| {
                let id = self.data.node_ids[i];
                if let Some(raw) = self.data.node_props.get(&id) {
                    names.extend(wire::props(raw).into_iter().map(|(k, _)| k));
                }
            });
        }
        let chosen = self.styles.caption(label);
        let fixed = [("automatic", ""), ("label", wire::BY_LABEL), ("id", wire::BY_ID)];
        let choices = fixed.into_iter().chain(names.iter().map(|n| (n.as_str(), n.as_str())));
        for (text, value) in choices {
            let on = chosen.unwrap_or("") == value;
            row.append_child(&self.button(if on { "chip on" } else { "chip" }, text, "data-caption", value));
        }
        row
    }

    fn heading(&self, title: &str, below: &str) -> El {
        let h = self.el("h2", "", title);
        self.out.inspector.append_child(&h);
        self.out.inspector.append_child(&self.el("p", "muted", below));
        h
    }

    fn property_list(&self, props: &wire::Props) -> El {
        let list = self.el("dl", "", "");
        for (k, v) in props {
            list.append_child(&self.el("dt", "", k));
            list.append_child(&self.el("dd", "", &wire::show(v)));
        }
        if props.is_empty() {
            list.append_child(&self.el("dt", "", "no properties"));
        }
        list
    }

    fn node_details(&mut self, i: usize) {
        let to = self.out.inspector.clone();
        let title = self.data.title(i, &self.styles);
        let id = self.data.node_ids[i];
        let labels: String = self.data.node_labels(i).iter().map(|l| format!(":{l} ")).collect();
        let h2 = self.heading(&title, &format!("{labels}· id {id}"));
        let actions = self.el("div", "actions", "");
        actions.append_child(&self.button("", "Take out", "data-remove", &i.to_string()));
        if self.g.class[i] & PINNED != 0 {
            actions.append_child(&self.button("", "Unpin", "data-unpin", &i.to_string()));
        }
        to.append_child(&actions);
        if let Some(raw) = self.data.node_props.get(&id) {
            to.append_child(&self.property_list(&wire::props(raw)));
        } else if self.data.lazy_props {
            let slot = self.el("div", "", "");
            slot.append_child(&self.el("p", "muted", "Loading properties …"));
            to.append_child(&slot);
            self.load_node_props(i, id, h2, slot);
        } else {
            to.append_child(&self.property_list(&wire::Props::new()));
        }

        to.append_child(&self.el("h3", "", "In the database"));
        let around = self.el("div", "around", "");
        around.append_child(&self.el("p", "muted", "Counting …"));
        to.append_child(&around);
        self.count_around(i, id, around);

        let edges = self.g.incident(i).to_vec();
        to.append_child(&self.el("h3", "", &format!("{} in this picture", count(edges.len(), "relationship"))));
        for &e in edges.iter().take(LISTED) {
            let (s, t) = (self.g.src[e as usize] as usize, self.g.dst[e as usize] as usize);
            let other = if s == i { t } else { s };
            let name = self.data.title(other, &self.styles);
            let kind = self.data.rel_kind(e as usize).to_string();
            let rid = self.data.rel_ids[e as usize];
            let arrow = if s == i { "→" } else { "←" };
            let row = self.button("rel", &format!("{arrow} {kind} {name}"), "data-node", &other.to_string());
            if let Some(raw) = self.data.rel_props.get(&rid) {
                let props: Vec<String> = wire::props(raw).iter().map(|(k, v)| format!("{k}: {}", wire::show(v))).collect();
                if !props.is_empty() {
                    row.append_child(&self.el("small", "", &props.join(", ")));
                }
            }
            to.append_child(&row);
        }
        if edges.len() > LISTED {
            to.append_child(&self.el("p", "muted", &format!("and {} more", thousands(edges.len() - LISTED))));
        }
    }

    fn load_node_props(&self, node: usize, id: i64, heading: El, slot: El) {
        let body = serde_json::json!({
            "query": "MATCH (n) WHERE id(n) = $id RETURN n",
            "params": { "id": id },
            "connect": false,
            "compact": false,
        })
        .to_string();
        host::post("/api/cypher", &body, move |r| {
            with_app(|a| {
                if a.g.selected != Some(Pick::Node(node)) || a.data.node_ids.get(node).copied() != Some(id) {
                    return;
                }
                slot.0.replace_children();
                let Ok(ans) = serde_json::from_str::<wire::Answer>(&r.body) else {
                    slot.append_child(&a.el("p", "muted", "The properties could not be read."));
                    return;
                };
                if let Some(n) = ans.graph.nodes.into_iter().next() {
                    let list = a.property_list(&wire::props(&n.props));
                    a.data.node_props.insert(id, n.props);
                    a.data.captions.remove(&(node as u32));
                    heading.set_text(&a.data.title(node, &a.styles));
                    slot.append_child(&list);
                    a.request_frame();
                } else {
                    slot.append_child(&a.property_list(&wire::Props::new()));
                }
            });
        });
    }

    /// Fills `to` with how many relationships of each type a node has, with buttons to load them.
    fn count_around(&self, node: usize, id: i64, to: El) {
        const QUERY: &str = "MATCH (n) WHERE id(n) = $id MATCH (n)-[r]-() \
                             RETURN type(r) AS type, startNode(r) = n AS out, count(DISTINCT r) AS c ORDER BY type, out";
        let body = serde_json::json!({ "query": QUERY, "params": { "id": id }, "connect": false }).to_string();
        host::post("/api/cypher", &body, move |r| {
            with_app(|a| {
                // Another element may have been selected since; `to` is then no longer on the page.
                if a.g.selected != Some(Pick::Node(node)) || a.data.node_ids.get(node).copied() != Some(id) {
                    return;
                }
                to.0.replace_children();
                let Ok(found) = serde_json::from_str::<wire::Rows>(&r.body) else {
                    to.append_child(&a.el("p", "muted", "The relationships could not be counted."));
                    return;
                };
                if found.rows.is_empty() {
                    to.append_child(&a.el("p", "muted", "no relationships"));
                    return;
                }
                to.append_child(&a.button("", "Load neighbours", "data-expand", ""));
                for row in &found.rows {
                    let [kind, out, n] = &row[..] else { continue };
                    let out = out == "true";
                    let b = a.button("chip", &format!("{kind} {}", if out { "→" } else { "←" }), "data-expand", kind);
                    b.set_attr("data-out", if out { "1" } else { "0" });
                    b.set_attr("title", "Load these");
                    b.append_child(&a.el("small", "", &thousands(n.parse().unwrap_or(0))));
                    to.append_child(&b);
                }
                a.report("counted", node);
            });
        });
    }

    fn edge_details(&mut self, e: usize) {
        let to = self.out.inspector.clone();
        let kind = self.data.rel_kind(e).to_string();
        let rid = self.data.rel_ids[e];
        self.heading(&kind, &format!("relationship · id {rid}"));
        for (what, i) in [("from", self.g.src[e]), ("to", self.g.dst[e])] {
            let name = self.data.title(i as usize, &self.styles);
            to.append_child(&self.button("rel", &format!("{what} {name}"), "data-node", &i.to_string()));
        }
        if let Some(raw) = self.data.rel_props.get(&rid) {
            to.append_child(&self.property_list(&wire::props(raw)));
        } else if self.data.lazy_props {
            let slot = self.el("div", "", "");
            slot.append_child(&self.el("p", "muted", "Loading properties …"));
            to.append_child(&slot);
            self.load_rel_props(e, rid, slot);
        } else {
            to.append_child(&self.property_list(&wire::Props::new()));
        }
    }

    fn load_rel_props(&self, edge: usize, id: i64, slot: El) {
        let body = serde_json::json!({
            "query": "MATCH ()-[r]->() WHERE id(r) = $id RETURN r",
            "params": { "id": id },
            "connect": false,
            "compact": false,
        })
        .to_string();
        host::post("/api/cypher", &body, move |r| {
            with_app(|a| {
                if a.g.selected != Some(Pick::Edge(edge)) || a.data.rel_ids.get(edge).copied() != Some(id) {
                    return;
                }
                slot.0.replace_children();
                let Ok(ans) = serde_json::from_str::<wire::Answer>(&r.body) else {
                    slot.append_child(&a.el("p", "muted", "The properties could not be read."));
                    return;
                };
                if let Some(rel) = ans.graph.rels.into_iter().next() {
                    let list = a.property_list(&wire::props(&rel.props));
                    a.data.rel_props.insert(id, rel.props);
                    slot.append_child(&list);
                } else {
                    slot.append_child(&a.property_list(&wire::Props::new()));
                }
            });
        });
    }

    /// A click in the inspector; `value` finds an attribute on what was clicked.
    pub fn inspector_click(&mut self, value: impl Fn(&str) -> Option<String>) {
        let index = |name| value(name).and_then(|v| v.parse::<usize>().ok());
        if let Some(i) = index("data-node") {
            self.inspect(Some(Pick::Node(i)));
        } else if let Some(i) = index("data-remove") {
            self.take_out(i);
        } else if let Some(i) = index("data-unpin") {
            self.unpin(i);
            self.inspect(Some(Pick::Node(i)));
        } else if let (Some(kind), Some(Pick::Node(i))) = (value("data-expand"), self.g.selected) {
            let out = value("data-out").as_deref() == Some("1");
            self.expand(i, if kind.is_empty() { Expand::All } else { Expand::Type { kind, out } });
        } else if let Some(label) = value("data-style") {
            self.ui.styling.update(|current| {
                *current = (current.as_ref() != Some(&label)).then_some(label);
            });
        } else if let (Some(choice), Some(label)) = (value("data-caption"), self.ui.styling.get_untracked()) {
            self.styles.change(&label, |s| s.caption = Some(choice).filter(|c| !c.is_empty()));
            self.data.captions.clear();
            self.ui.styling.set_force(Some(label));
            self.request_frame();
        } else if let Some(label) = value("data-hide-label") {
            self.ui.hidden.update(|h| {
                if !h.labels.remove(&label) {
                    h.labels.insert(label);
                }
            });
        } else if let Some(kind) = value("data-hide-type") {
            self.ui.hidden.update(|h| {
                if !h.types.remove(&kind) {
                    h.types.insert(kind);
                }
            });
        }
    }

    pub fn set_color(&mut self, label: &str, value: &str) {
        if let Some(c) = value.strip_prefix('#').and_then(|h| u32::from_str_radix(h, 16).ok()) {
            self.styles.change(label, |s| s.color = c);
            self.g.color = self.colors();
            self.request_frame();
        }
    }

    // ---------- the sidebar ----------

    /// Remembers property names for the editor to offer.
    pub fn learn(&mut self, g: &wire::Graph) {
        if let Some(b) = &g.binary {
            self.known.properties.extend(b.prop_keys.iter().cloned());
            for keys in b.label_prop_keys.values() {
                self.known.properties.extend(keys.iter().cloned());
            }
            return;
        }
        if let Some(c) = &g.compact {
            self.known.properties.extend(c.prop_keys.iter().cloned());
            for keys in c.label_prop_keys.values() {
                self.known.properties.extend(keys.iter().cloned());
            }
            return;
        }
        let nodes = g.nodes.iter().take(LOOKED_AT).map(|n| &n.props);
        for p in nodes.chain(g.rels.iter().take(LOOKED_AT).map(|r| &r.props)) {
            for (k, _) in wire::props(p) {
                self.known.properties.insert(k);
            }
        }
    }

    pub fn fill_schema(&mut self, s: &wire::Schema) {
        self.known.labels = s.labels.iter().map(|l| l.name.clone()).collect();
        self.known.types = s.types.iter().map(|t| t.name.clone()).collect();
        let place = if s.database == ":memory:" { "in memory only, lost when the server stops".to_string() } else { format!("saved in {}", s.database) };
        let mode = if s.read_only { " · read-only" } else { "" };
        self.out.database.set_text(&format!("{} · {} · {place}{mode}", count(s.nodes, "node"), count(s.relationships, "relationship")));
        for (list, items, query) in [
            (&self.out.labels, &s.labels, (|n| format!("MATCH (n:{n}) RETURN n LIMIT 300")) as fn(String) -> String),
            (&self.out.types, &s.types, |t| format!("MATCH p = ()-[:{t}]->() RETURN p LIMIT 300")),
        ] {
            list.0.replace_children();
            for item in items {
                let b = self.button("chip", &item.name, "data-run", &query(cypher_name(&item.name)));
                b.append_child(&self.el("small", "", &thousands(item.count)));
                list.append_child(&b);
            }
            if items.is_empty() {
                list.append_child(&self.el("p", "muted", "none yet"));
            }
        }
        self.out.indexes.0.replace_children();
        let unique = s.constraints.iter().map(|c| (c, "constraint", "CONSTRAINT"));
        for (i, what, keyword) in s.indexes.iter().map(|i| (i, "index", "INDEX")).chain(unique) {
            let row = self.button("past", &i.on, "data-edit", &format!("DROP {keyword} {}", cypher_name(&i.name)));
            row.set_attr("title", &format!("{} {what} {}. Click to write a statement that drops it.", i.kind, i.name));
            row.append_child(&self.el("small", "", what));
            self.out.indexes.append_child(&row);
        }
        if s.indexes.is_empty() && s.constraints.is_empty() {
            self.out.indexes.append_child(&self.el("p", "muted", "none yet"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_keep_their_colour() {
        let mut s = Styles::default();
        assert!(s.add(&["A".into(), "".into(), "B".into()]));
        assert!(!s.add(&["B".into()]));
        assert_eq!((s.color("A"), s.color("B"), s.color(""), s.color("?")), (PALETTE[0], PALETTE[1], NO_LABEL, NO_LABEL));
        let many: std::collections::HashSet<u32> = (0..40).map(nth_color).collect();
        assert_eq!(many.len(), 40, "all different");
    }

    #[test]
    fn sorting_goes_up_down_and_back() {
        let rows = ["9", "10", "x"].map(|c| vec![c.to_string()]).to_vec();
        let mut t = Table::new(vec!["c".into()], rows, Vec::new(), 3);
        let mut seen = Vec::new();
        let mut sort = Sort::Original;
        for _ in 0..3 {
            sort = sort.next(0);
            t.sort(sort);
            seen.push(t.csv().replace("\r\n", " "));
        }
        assert_eq!(seen, ["c 9 10 x ", "c x 10 9 ", "c 9 10 x "]);
        assert_eq!(sort, Sort::Original);
    }
}
