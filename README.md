# Boxer

A small graph database with a console in the browser, written in Rust from the store to the
pixels. Write Cypher, press Ctrl+Enter, and the answer comes back as a graph you can explore, a
table, or a query plan.

- **Server** (`server/`): a [Laravel for Rust](https://laravel.com/rust) application (crate
  `laravel-rust` 0.5, beta) that embeds [relate](https://github.com/relatedb/relate), an openCypher
  graph database, pinned at `a3cda260` (1.7.1).
- **Console** (`app/` → `web/boxer.wasm`): a native Wasm component in Firefox components-v4, without
  JavaScript glue, built on [Tender](https://github.com/AnselmSchaefer/tender) (Polder + Tenon)
  with a columnar graph store, grid hit testing, and a CPU software renderer.

```bash
npm start      # build, serve on http://127.0.0.1:8096, open Firefox components-v4
npm run serve  # only the server (after a build)
npm test       # unit tests, HTTP tests, build, and the page in headless Firefox
npm run bench:force   # million-node force-directed layout through the server on loopback
npm run bench:zoom -- /path/to/sample-copy  # full query and wheel timings in Firefox
npm run bench  # Run → visible, up to 100,000 nodes; --sample 100000 --rounds 10 --json out.json
```

The first start opens an empty database and offers an example to create. To look around in a
sample network of people, companies, projects and cities instead, give it a database of its own:

```bash
BOXER_DB=storage/sample BOXER_SAMPLE=100000 npm start
```

To add such a network to a database that is open already, next to what is in it:

```bash
npm run sample             # 100,000 nodes into the Boxer on port 8096; `-- 5000` for fewer
```

Sample nodes have an `id` property. If yours do not, this takes the sample out again:
`MATCH (n) WHERE n.id IS NOT NULL DETACH DELETE n`.

Needs a Firefox `components-v4` build (`~/Projects/firefox-components-v4` or `FIREFOX=…`), the
`wasm32-unknown-unknown` target, `wasm-tools` 1.262, Node.js, and Rust 1.99. The first build takes
a few minutes. Other browsers cannot show the console yet, but they and any other client can use
the HTTP API.

![The console with a sample network](docs/console.png)

## The console

**Editor**
- Any Cypher relate supports, reads and writes, several statements separated by `;`. The last one's
  result is shown. `$name` parameters come from the JSON field below the editor.
- Ctrl+Enter (or ⌘+Enter) runs, *Stop* ends a running statement. One statement runs at a time.
- Cypher is coloured. Labels, relationship types, properties, keywords and functions are offered
  while typing: Tab takes the marked one, ↑ and ↓ mark another, Esc closes the list.
- Ctrl+↑ and Ctrl+↓ step through the last 50 statements. In the sidebar, a click on one only fills
  the editor, since it may be a write.

**Graph**
- Every node, relationship and path in the result. *Show links between result nodes* adds
  relationships between them that the query did not return.
- Each label has a colour. A node with several labels gets that of its rarest. Captions come from
  `name`, `title`, `caption`, `label` or `id`; where there is no room for all, the best connected
  nodes get theirs. In the legend, click a colour to change it, a label to choose its caption, or
  *hide*. Colours and captions are kept in the browser.
- Arrowheads show directions. Several relationships between two nodes fan out as curves, and one
  from a node to itself is a loop.
- Click a node for its properties and for how many relationships it has in the database. From there
  load all neighbours, or only one type. Double-click loads all, up to 200 at a time.
- Click a relationship for its properties and its two ends.
- Drag a node to pin it (it gets a white dot), *Unpin* frees it. *Take out* removes a node from the
  picture only, never from the database.
- *Find a node* searches labels and property values; Enter goes to the next match.
- Boxer always uses the force-directed layout (radial tree start, Barnes–Hut repulsion, springs,
  and gravity). Results up to 20,000 nodes (40,000 links) animate live in the browser; *Pause
  layout* stops the simulation. Larger results compute the same force-directed layout in parallel
  on the server inside `/api/cypher` and arrive settled on the first frame.
- On large graphs dragging moves and pins just that node. *Rearrange* frees pins and recomputes
  the force-directed layout (on the server for large graphs). *Zoom: crisp / Zoom: fast* toggles
  between a fresh draw at the current scale and a scaled CSS preview on expensive frames.
  On large graphs, crisp zoom redraws relationships attached to nodes in the current viewport,
  including incoming links from outside the picture. Dense views use a stable local sample.
  As the view narrows, all local links return once they fit the frame budget. The selected
  relationship or the selected node's links stay visible. Captions and arrows return with
  the full drawing after 140 ms of idle time plus the cost of one draw. Firefox remembers
  the mode.
- Keys, with the graph focused: arrows, `+`, `-`, `0` to fit, Enter to load neighbours, Delete to
  take a node out, Esc.

**Table and plan**
- A result without nodes opens as a table. Click a column to sort it, or a node to see it in the
  graph. `EXPLAIN` and `PROFILE` open the plan.

**Save as** PNG (what is on screen), CSV (the table) or JSON (the graph), up to 8 MB.

**Limits per statement**: 2,000,000 rows read, 1,000 rows in the table, 1,000,000 nodes drawn
(4,000,000 relationships), 30 seconds, 2 GB of additional memory. The console says when one was
reached. Above 20,000 nodes (or 40,000 relationships), the console requests a compact columnar
payload (`compact: true`) and fetches properties on demand when zooming in, searching, or clicking
a node or relationship.

## Settings

Environment variables, or lines in `server/.env` (created from `.env.example`):

| Setting | Default | |
| :--- | :--- | :--- |
| `BOXER_DB` | `storage/graph` | directory of the database, relative to `server/`; `:memory:` keeps nothing |
| `BOXER_SAMPLE` | `0` | fill an *empty* database with about this many sample nodes |
| `BOXER_READ_ONLY` | `false` | refuse statements that change anything |
| `BOXER_QUERY_TIMEOUT` | `30` | seconds before a statement is stopped |
| `BOXER_QUERY_MEMORY` | `2048` | megabytes a statement may add to the server's memory before it is stopped; `0` for no limit (Linux only) |
| `SERVER_HOST`, `SERVER_PORT` | `127.0.0.1`, `8096` | port 0 picks a free one |

The graph is held in memory and every write goes to a log in `BOXER_DB`, which is replayed at the
next start. Written nodes survived a `kill -9` of the server in a test with 100,000 of them;
opening that database again took 2.7 s and it used 46 MB on disk. Power failure was not tested.

A statement that is stopped, by the user, a limit or a closed page, leaves nothing behind. Statements
that ran before it in the same request stay applied, and the error says so. The memory limit matters:
without it, `MATCH (a:Person), (b:Person), (c:Person) WHERE a.name + b.name = c.name RETURN count(*)`
on 100,000 nodes filled 8.7 GB within its 30 seconds and drove the machine into swap. With it, that
statement ends after 3.6 s. It is checked every 25 ms, so a statement can overshoot it a little.

**There is no login.** Whoever can reach the port can read and change the database, so leave
`SERVER_HOST` on `127.0.0.1`. The server refuses requests that come from other websites open in the
same browser (`same_origin` in `server/src/http/middleware.rs`).

## HTTP API

```bash
curl -s localhost:8096/api/cypher -H 'content-type: application/json' \
  -d '{"query": "MATCH (p:Person) WHERE p.name = $name RETURN p", "params": {"name": "Ada"}}'
```

`POST /api/cypher` takes `query`, `params`, `connect` (also return links between the result's
nodes) and optional `compact` (use base64 columnar topology above 20,000 nodes / 40,000
relationships, omitting inline properties) and answers with `columns`, `rows` (as text),
`rowCount`, `stats` (what was written), `plan`, `notes` and `graph: {nodes: [{id, labels, props}],
rels: [{id, type, start, end, props}]}` (plus `compact` when requested and above the threshold). A
statement that fails gives status 400 and `{"error": "…"}`. `GET /api/schema` lists labels and
types with counts, indexes and constraints.

Answers are compressed with zstd or gzip for clients that send `Accept-Encoding`, as browsers do; with
curl, add `--compressed`.

A request may carry a name, `"run": "my-query"`. `POST /api/stop {"run": "my-query"}` then stops it,
and so does closing its connection. `cellNodes` holds the node id behind each table cell.

`POST /api/layout` accepts `nodes` and `edges`. The latter is a base64 string of consecutive
source and target pairs, each index an unsigned little-endian 32-bit integer in node order.
By default it returns two arrays `[x, y]` in the same order. With `"compact": true` it returns
a JSON string containing base64 little-endian `(f32, f32)` pairs, one per node. The console uses
this option for *Rearrange*. Only topology is uploaded. The calculation
runs independently of the database on a blocking worker, with up to two concurrent jobs.
The endpoint supports up to one million nodes and four million links. Invalid inputs return
400, excess concurrency returns 429 and disconnecting cancels work between steps. This
requires the updated server as well as the rebuilt browser component.

## Results

### One million positions

The [solver](layout/src/lib.rs) uses all 100 steps on a million nodes. It caches the predicted
positions for springs, divides work by node and link count, reuses tree storage and integrates
forces in parallel in the original addition order. The server reads supplementary links in
ordered batches with up to six readers on large compact results. The browser receives the
settled positions in the original node order.

On 2026-12-26, the seeded 1,000,000-node, 2,635,512-link sample on an i5-11400H with Rust
1.99.1 produced these results. Timings depend on node order, CPU load and viewport size.

- [Native driver](scripts/layout.rs) runs took **6.26–8.52 s** across five runs in original order
  and five with one fixed permutation. Both orders reproduced the
  previous solver's coordinates byte for byte on this machine.
- [`npm run bench:force`](scripts/bench-force.mjs) took **8.03 s** for one local layout request,
  including upload, computation, compact response and decoding in Node. This skips the database.
- [`npm run bench:zoom -- /path/to/sample-copy`](scripts/bench-zoom.mjs) took **16.86 s** from
  Run to visible in headless Firefox, previously 25.88 s. The new run included 1.73 s for the
  query, 5.41 s for links and graph preparation, and **7.66 s** for layout.

On 2026-12-27 the [viewport renderer](app/src/render.rs) drew all **6,317 local links at
64×** on the same million-node sample. Three consecutive 40-event crisp sweeps in headless
Firefox had median frame intervals of 16.58–17.62 ms and p95 of 20.06–21.40 ms. A separate
run reached 22.04 ms median. Every sweep restored the original canvas byte for byte.
The final full redraw took about 0.6 s including the idle delay. Set `VERBOSE=1` for the
link count, sampling interval and render time per frame in `npm run bench:zoom`.
The [spatial index](app/src/hit.rs) adds about 23 MB of link entries and offsets for this sample
on top of the node picking grid. Resizing the viewport or zooming reuses it.

Settled redraws also use the grid in sparse views. When crossings with both endpoints outside
the view have faded completely and nothing is selected, Boxer gathers all local links in
original draw order. It falls back to scanning when more than 60,000 endpoint entries or
one sixth of the graph's edge count would need sorting. The node pass uses its own limit.
The release component accumulates subpixel colour and coverage with SIMD128. Wheel previews
reuse scratch storage and swap pixel buffers. The component still renders on one thread.
Run `(cd app && cargo test --lib indexed_detail_matches_streaming_after_preview_and_hide)`
to compare settled pixels against a full scan after zooming and hiding elements.

Use a private copy of the closed sample database for the zoom benchmark. It starts a temporary
server and sets `RELATE_EXPRESSION_MEMORY_LIMIT=512MB` for that process unless already configured.
For the same million-row query in the interactive console, start with
`RELATE_EXPRESSION_MEMORY_LIMIT=512MB BOXER_DB=/path/to/sample-copy npm start`. The engine's
default 256 MB expression limit rejected this sample. Boxer's separate query memory limit
still applies.

### Earlier console measurements (100,000 nodes)

`npm run bench -- --json bench-100k.json` on 2026-12-25: an in-memory sample of 100,000 nodes and
263,308 relationships, headless Firefox with the frame rate uncapped, an 814 × 395 picture,
i5-11400H, 1-minute load average 2 to 3. Ten runs per statement after a warm-up; medians in ms.

| | friends of friends | aggregate over 21,292 links | 1,000 nodes | 10,000 nodes | 100,000 nodes |
| :--- | ---: | ---: | ---: | ---: | ---: |
| **Run → visible** | **12** | **11** | **57** | **116** | **1,628** |
| p90 | 14 | 13 | 63 | 124 | 1,691 |
| the statement in relate | 0.4 | 0.6 | 2.0 | 13 | 151 |
| links between the nodes | 0.3 | – | 4.0 | 33 | 875 |
| JSON on the server | 0.0 | 0.0 | 0.6 | 2.2 | 69 |
| transfer | 3.1 | 2.5 | 2.4 | 5.6 | 153 |
| decode in Wasm | 0.1 | 0.1 | 0.9 | 5.7 | 139 |
| table | 0.2 | 1.0 | 10 | 11 | 11 |
| graph + first layout steps | 1.4 | 3.0 | 32 | 37 | 125 |
| draw | 2.6 | 1.7 | 1.6 | 3.7 | 39 |
| layout at rest, afterwards | 0.0 s | – | 0.0 s | 0.7 s | 10 s |
| pictures per second until then | – | – | – | 54 | 9 |
| zoom / select / hide a label | 2 / 6 / 4 | – | 2 / 6 / 4 | 4 / 7 / 7 | 41 / 50 / 44 |
| answer | 8 nodes, 2 KB | 100 rows, 3 KB | 500 links, 196 KB | 4,000 links, 1.2 MB | 263,308 links, 28 MB |

- The query itself is a small part of the time. For everything at once, finding the links between
  100,000 nodes costs most; without *show links* that step falls away.
- The earlier force layout used at most 30 ms (`FIRST_MS`) or one step before drawing. At
  100,000 nodes it then settled at 9 pictures per second. Only smaller graphs still animate.
- The rows do not add up exactly to the first one: they are medians of their own, and the wait for
  the browser's next frame is not listed. At 60 Hz that wait can be up to 16.7 ms. A larger or
  sharper screen makes drawing slower.
- This table was measured before answers were compressed. On one computer compression changes little:
  2,507 ms with gzip and 2,435 ms without for 100,000 nodes, measured one after the other.

### Earlier remote measurements

The same sample through a proxy that adds a 100 ms round trip and limits the line to 100 Mbit/s,
about what another continent is like. It does not imitate lost packets or TCP's slow start, so real
connections are somewhat slower. Medians of five runs, Run → visible, on a busier machine than above:

| | 1,000 nodes | 10,000 nodes | 100,000 nodes |
| :--- | ---: | ---: | ---: |
| uncompressed | 193 ms, 201 KB | 376 ms, 1.2 MB | 4,570 ms, 29 MB |
| gzip | 180 ms, 33 KB | 296 ms, 150 KB | 2,625 ms, 4.0 MB |
| zstd | 188 ms, 29 KB | 296 ms, 103 KB | 2,718 ms, 3.5 MB |

Transfer is 0.4 s of the last column with compression and 2.4 s without. Firefox accepts only gzip
from a remote server over plain HTTP; zstd needs HTTPS (or `localhost`).

## Console state

Boxer mounts one Polder view for the page. [Ui](app/src/ui.rs) holds the query state, active
tab, pause and zoom controls, selection, legend filters, table sort order and history.
The query state supplies both the Run / Stop controls and the summary. A new result resets
the pause signal, so the button and simulation always agree.

Use `with_app` for commands that change the graph and UI together. It batches signal writes
until the command releases its mutable borrow of the app. The selection effect can then
update the graph highlight and inspector together. Sorting moves existing table rows by
their original index, and hiding a label updates its legend control in place.

Cytoscapers owns the graph columns, spatial index, simulation and pixels. The animation
loop reads pause and zoom settings without subscribing to them. Graph size does not
determine the number of reactive bindings. The Firefox test checks Polder's active
signal and effect counts on `#plot` across small and large results.

## Layout

| Path | What |
| :--- | :--- |
| `server/src/cypher.rs` | runs statements, collects the graph in a result, writes the JSON |
| `server/src/graph.rs` | the relate database as a Laravel service, one connection per thread; settings |
| `server/src/sample.rs` | the seeded sample network |
| `server/src/{app,routes}.rs`, `http/` | Laravel wiring, compression, handlers, `isolate` and `same_origin` |
| `server/tests/http.rs` | the API through Laravel's whole pipeline |
| `server/src/running.rs` | what is running now; stopping it by request, disconnect or memory |
| `app/src/lib.rs`, `app.rs` | the page and its events; a statement's way from Run to the picture |
| `app/src/ui.rs` | Polder signals, derived summary and effects for controls and panels |
| `app/src/scene.rs` | the picture: layout over time, captions, pointer and keys |
| `app/src/panels.rs` | legend and styles, details, table, downloads, sidebar |
| `app/src/{editor,syntax}.rs` | the editor; colours and completions |
| `layout/src/` | shared Rust force-directed layout (parallel SIMD Barnes–Hut + CSR springs) |
| `app/src/{graph,hit,render}.rs` | columnar graph, hit testing, software renderer |
| `app/src/{host,wire}.rs`, `wit/` | the browser through `wasm:js`, and the server's JSON |
| `scripts/` | build, start, smoke test and benchmark (Firefox over WebDriver BiDi) |

## Known limits

- One database per server, one user in mind. There is no `BEGIN`/`COMMIT` in relate's Cypher, so
  each statement is its own transaction.
- The database has to fit in memory.
- Completion knows properties only from results the page has seen, and the editor does not check
  a statement before it runs.
- The console is built for mouse and keyboard; touch is not supported.
- Laravel for Rust is in beta. Its `X-Content-Type-Options: nosniff` header has to be taken off
  the `.wasm` file: the Fetch standard's nosniff rule only admits JavaScript for script loads, and
  Firefox components-v4 applies it to Wasm modules too.

## License

MIT — see [LICENSE](LICENSE).
