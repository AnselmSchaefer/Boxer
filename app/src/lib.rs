//! Boxer: a console for a graph database. Write Cypher, get a picture (and a table) back. A Rust
//! server runs the statement on relate; this component decodes the answer, lays it out and draws
//! it, without any JavaScript.
//!
//! - `app.rs`: the page's state, and the way of a statement from Run to the finished picture
//! - `scene.rs`: the picture: layout from frame to frame, captions, pointer and keys
//! - `panels.rs`: legend, details, table, downloads, sidebar
//! - `editor.rs`, `syntax.rs`: the editor; colours, completions, history
//! - `wire.rs`: the server's answers, and what is made of them
//! - `boxer-layout`: force-directed layout (animated in Wasm for small graphs, parallel on server for large)
//! - `graph.rs`, `hit.rs`, `render.rs`: columnar graph, hit testing and software renderer
//! - `host.rs`: the browser, through `wasm:js/*`
//!
//! This file builds the page and connects its events. Timings and counts are also written to
//! #plot's `data-*` attributes for scripts/{test,bench}.mjs.

wit_bindgen::generate!({ path: "../wit", world: "app", generate_all });

mod app;
mod editor;
pub mod graph;
pub mod hit;
mod host;
pub mod layout {
    pub use cytoscapers::{ForceSim as Sim, incidence};
}
mod panels;
pub mod render;
mod scene;
pub mod syntax;
pub mod wire;

use app::{App, Out, with_app};
use polder_macros::view;
use polder_runtime::Signal;

/// Relationships first: the first nodes of a database are often all of one kind and unconnected.
const FIRST_QUERY: &str = "MATCH p = ()-[r]->() RETURN p LIMIT 200";
const ONLY_NODES: &str = "MATCH (n) RETURN n LIMIT 200";
const EXAMPLE: &str = "CREATE (ada:Person {name: 'Ada', role: 'Engineer'}),
       (ben:Person {name: 'Ben', role: 'Designer'}),
       (chiara:Person {name: 'Chiara', role: 'Engineer'}),
       (atlas:Project {name: 'Atlas'}),
       (beacon:Project {name: 'Beacon'}),
       (bonn:City {name: 'Bonn'}),
       (ada)-[:KNOWS {since: 2019}]->(ben),
       (ben)-[:KNOWS {since: 2021}]->(chiara),
       (ada)-[:WORKS_ON]->(atlas),
       (chiara)-[:WORKS_ON]->(atlas),
       (chiara)-[:WORKS_ON]->(beacon),
       (ada)-[:LIVES_IN]->(bonn),
       (ben)-[:LIVES_IN]->(bonn);
MATCH (n) RETURN n";

/// The value of `name` on the clicked element or the nearest ancestor that has it.
fn clicked(e: &wasm::js::global::Event, name: &str) -> Option<String> {
    e.target()?.closest(&format!("[{name}]"))?.get_attribute(name)
}

/// Fills the sidebar. At start-up also fills the editor: with something to look at, or with an
/// example to create if the database is empty.
fn load_schema(first: bool) {
    host::get("/api/schema", move |r| {
        let schema = serde_json::from_str::<wire::Schema>(&r.body);
        with_app(|a| {
            let schema = match schema {
                Ok(s) => s,
                Err(_) => return a.message("The server does not say what is in the database. Is it still running?", true),
            };
            a.fill_schema(&schema);
            if first {
                a.page = schema.page;
                let empty = schema.nodes == 0;
                let query = if empty { EXAMPLE } else if schema.relationships > 0 { FIRST_QUERY } else { ONLY_NODES };
                a.edit(query);
                if empty {
                    a.message("This database is empty. Press Run to create a small example graph, or write your own Cypher.", false);
                } else {
                    a.send(query, wire::Props::new(), true, None);
                }
                a.report("booted", 1);
            }
        });
    });
}

fn boot() {
    let dom = host::BrowserDom::new();
    let connect = Signal::new(true);
    let (main, result, plot, canvas, message, summary, timing, table, plan, inspector);
    let (database, labels, types, indexes, history, query, paint, suggest, pause, find, zoom_mode, downloads);

    let scope = view!(&dom, {
        <main data-running="off" node_ref={main}>
            <header>
                <h1>"Boxer"</h1>
                <span id="database" class="muted" node_ref={database}></span>
            </header>
            <aside id="sidebar">
                <h3>"Labels"</h3>
                <div id="labels" node_ref={labels}></div>
                <h3>"Relationship types"</h3>
                <div id="types" node_ref={types}></div>
                <h3>"Indexes and constraints"</h3>
                <div id="indexes" node_ref={indexes}></div>
                <h3>"History"</h3>
                <div id="history" node_ref={history}></div>
            </aside>
            <section>
                <div id="editor">
                    <div id="code">
                        <div id="paper"><pre id="paint" aria-hidden="true" node_ref={paint}></pre></div>
                        <textarea id="query" rows="4" wrap="off" spellcheck="false" autocomplete="off" aria-label="Cypher" node_ref={query}></textarea>
                        <div id="suggest" node_ref={suggest}></div>
                    </div>
                    <textarea id="params" rows="1" spellcheck="false" aria-label="Parameters as JSON" placeholder="Parameters, e.g. {\"name\": \"Ada\"} for $name"></textarea>
                    <div class="bar">
                        <button id="run" class="primary" type="button" on:click={move || { with_app(|a| a.run_editor(connect.get_untracked())); }}>"Run (Ctrl+Enter)"</button>
                        <button id="stop" class="stop" type="button" on:click={move || { with_app(|a| a.stop()); }}>"Stop"</button>
                        <label title="Also draw relationships between the nodes in the result that the query did not return">
                            <input id="connect" type="checkbox" bind:checked={connect} />" show links between result nodes"
                        </label>
                    </div>
                </div>
                <div id="message" role="status" node_ref={message}></div>
                <div id="result" data-tab="graph" data-moving="off" node_ref={result}>
                    <div class="bar">
                        <button id="tab-graph" type="button" on:click={move || { with_app(|a| a.show("graph")); }}>"Graph"</button>
                        <button id="tab-table" type="button" on:click={move || { with_app(|a| a.show("table")); }}>"Table"</button>
                        <button id="tab-plan" type="button" on:click={move || { with_app(|a| a.show("plan")); }}>"Plan"</button>
                        <span id="summary" node_ref={summary}></span>
                        <span id="downloads" node_ref={downloads}>
                            "Save as "
                            <a href="#" download="boxer.png" data-download="png">"PNG"</a>
                            <a href="#" download="boxer.csv" data-download="csv">"CSV"</a>
                            <a href="#" download="boxer.json" data-download="json">"JSON"</a>
                        </span>
                    </div>
                    <div id="graph">
                        <div id="stage">
                            <div id="plot" tabindex="0" role="img" aria-label="The result as a graph. The table shows the same result as text." node_ref={plot}>
                                <canvas id="canvas" node_ref={canvas}></canvas>
                            </div>
                            <div id="tools">
                                <input id="find" type="search" placeholder="Find a node" aria-label="Find a node" node_ref={find} />
                                <button id="zoom-mode" type="button" title="Crisp redraws nodes and their local links while scrolling, sampling crowded areas. Fast scales the previous frame. Both restore full detail after scrolling." node_ref={zoom_mode} on:click={move || { with_app(App::toggle_zoom_mode); }}>"Zoom: crisp"</button>
                                <button id="fit" type="button" on:click={move || { with_app(|a| a.refit()); }}>"Fit"</button>
                                <button id="rearrange" type="button" on:click={move || { with_app(|a| a.rearrange()); }}>"Rearrange"</button>
                                <button id="pause" type="button" node_ref={pause} on:click={move || { with_app(|a| a.toggle_pause()); }}>"Pause layout"</button>
                            </div>
                        </div>
                        <div id="inspector" node_ref={inspector}></div>
                    </div>
                    <div id="table" node_ref={table}></div>
                    <pre id="plan" node_ref={plan}></pre>
                    <div id="timing" class="muted" title={host::BOOT_LABEL} node_ref={timing}></div>
                </div>
            </section>
        </main>
    });
    dom.mount_body(&scope.root);
    let out = Out {
        main: main.expect("main"),
        result: result.expect("result"),
        plot: plot.expect("plot"),
        canvas: canvas.expect("canvas"),
        message: message.expect("message"),
        summary: summary.expect("summary"),
        timing: timing.expect("timing"),
        table: table.expect("table"),
        plan: plan.expect("plan"),
        inspector: inspector.expect("inspector"),
        database: database.expect("database"),
        labels: labels.expect("labels"),
        types: types.expect("types"),
        indexes: indexes.expect("indexes"),
        history: history.expect("history"),
        query: query.expect("query"),
        paint: paint.expect("paint"),
        suggest: suggest.expect("suggest"),
        pause: pause.expect("pause"),
        find: find.expect("find"),
        zoom_mode: zoom_mode.expect("zoom_mode"),
    };
    let (canvas, plot, query, table, inspector) =
        (out.canvas.clone(), out.plot.clone(), out.query.clone(), out.table.clone(), out.inspector.clone());
    let (suggest, find, downloads) = (out.suggest.clone(), out.find.clone(), downloads.expect("downloads"));
    let sidebar = [&out.labels, &out.types, &out.indexes, &out.history].map(Clone::clone);
    let screen = host::Screen::new(&canvas, 1, 1);

    host::on_frame(|_| {
        with_app(App::on_frame);
    });
    app::start(App::new(dom, out, screen, panels::Styles::load(), editor::load_history()));
    with_app(|a| {
        a.fill_history();
        a.sync_zoom_mode();
    });
    load_schema(true);

    // ---------- the editor ----------
    host::on_key(&query, "keydown", move |e| {
        let ctrl = e.ctrl_key() || e.meta_key();
        if ctrl && e.key() == "Enter" {
            e.prevent_default();
            with_app(|a| a.run_editor(connect.get_untracked()));
        } else if with_app(|a| a.editor_key(&e.key(), ctrl, e.shift_key())) == Some(true) {
            e.prevent_default();
        }
    });
    host::on_event(&query, "input", |_| {
        with_app(App::typed);
    });
    host::on_event(&query, "scroll", |_| {
        with_app(|a| a.follow_scroll());
    });
    host::on_event(&query, "blur", |_| {
        with_app(App::close_offers);
    });
    // On the way down, before the editor loses the focus.
    host::on_event(&suggest, "mousedown", |e| {
        e.prevent_default();
        if let Some(i) = clicked(e, "data-offer").and_then(|i| i.parse().ok()) {
            with_app(|a| a.accept(i));
        }
    });

    // ---------- lists; one listener each, since the entries come and go ----------
    for list in sidebar {
        host::on_event(&list, "click", move |e| {
            if let Some(q) = clicked(e, "data-run") {
                with_app(|a| {
                    a.edit(&q);
                    a.run_editor(connect.get_untracked());
                });
            } else if let Some(q) = clicked(e, "data-edit") {
                // Only into the editor: an old statement may be a write.
                with_app(|a| a.edit(&q));
                host::text_area("query").focus();
            } else if clicked(e, "data-clear").is_some() {
                with_app(App::clear_history);
            }
        });
    }
    host::on_event(&table, "click", |e| {
        if let Some(c) = clicked(e, "data-sort").and_then(|c| c.parse().ok()) {
            with_app(|a| a.sort_table(c));
        } else if let Some(id) = clicked(e, "data-show").and_then(|c| c.parse().ok()) {
            with_app(|a| a.show_node(id));
        }
    });
    host::on_event(&inspector, "click", |e| {
        with_app(|a| a.inspector_click(|name| clicked(e, name)));
    });
    host::on_event(&inspector, "input", |e| {
        if let (Some(label), Some(value)) = (clicked(e, "data-color"), host::input_value(e)) {
            with_app(|a| a.set_color(&label, &value));
        }
    });
    // The link gets its content when it is clicked, just before the browser follows it.
    host::on_event(&downloads, "click", |e| {
        let Some(what) = clicked(e, "data-download") else { return };
        match (with_app(|a| a.download(&what)).flatten(), e.target()) {
            (Some(url), Some(link)) => link.set_attribute("href", &url),
            _ => e.prevent_default(),
        }
    });

    // ---------- the graph ----------
    let field = find.clone();
    host::on_key(&find, "keydown", move |e| {
        if e.key() == "Enter" {
            e.prevent_default();
            let text = host::input(&field).value();
            with_app(|a| a.find_next(&text));
        }
    });
    host::on_key(&plot, "keydown", |e| {
        if !e.ctrl_key() && !e.meta_key() && with_app(|a| a.graph_key(&e.key())) == Some(true) {
            e.prevent_default();
        }
    });
    host::on_mouse(&canvas, "mousedown", |e| {
        with_app(|a| a.pointer_down(e.client_x(), e.client_y()));
    });
    host::on_mouse(&canvas, "mousemove", |e| {
        with_app(|a| a.pointer_move(e.client_x(), e.client_y()));
    });
    host::on_mouse(&canvas, "mouseup", |_| {
        with_app(|a| a.pointer_up(true));
    });
    host::on_mouse(&canvas, "mouseleave", |_| {
        with_app(|a| {
            a.pointer_up(false);
            a.hovered = -1;
            a.request_frame();
        });
    });
    host::on_mouse(&canvas, "dblclick", |e| {
        with_app(|a| a.double_click(e.client_x(), e.client_y()));
    });
    host::on_wheel(&canvas, |e| {
        e.prevent_default();
        with_app(|a| a.zoom_at(e.client_x(), e.client_y(), e.delta_y()));
    });
    host::on_window("resize", |_| {
        with_app(App::request_frame);
    });

    host::log("[boxer] mounted");
    std::mem::forget(scope);
}

struct Component;

impl Guest for Component {
    fn init() {
        boot();
    }
}

export!(Component);
