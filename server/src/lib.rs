//! Boxer's backend, a Laravel for Rust application around a relate database.
//!
//! ```text
//! GET  /             public/ → ../web: the console (static files)
//! POST /api/cypher   {"query": "...", "params": {...}, "connect": true, "run": "name"} → table + graph
//! POST /api/layout   {"nodes": count, "edges": "..."} → full force layout as [x, y] or packed pairs with compact: true
//! POST /api/stop     {"run": "..."} → stops the statement that was sent with this name
//! GET  /api/schema   labels, relationship types, indexes, constraints, and the server's settings
//! GET  /up           Laravel's health route
//! ```
//!
//! Settings are environment variables or lines in `.env`: see `graph::BoxerConfig`, plus
//! Laravel's `SERVER_HOST` and `SERVER_PORT`.

mod app;
pub mod cypher;
pub mod graph;
mod http;
mod routes;
pub mod running;
pub mod sample;
pub mod testing;

pub use app::{configure, create};
