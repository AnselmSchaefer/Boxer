//! The relate database as a Laravel service.

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use laravel::config::Section;
use relate::{AccessMode, Connection, Database, OpenOptions, Value};

use crate::running::{Running, Ticket};
use crate::sample;

#[derive(Clone, Section)]
pub struct BoxerConfig {
    /// Where the graph is kept: a directory (relative to `server/`), or `:memory:` to forget
    /// everything when the server stops.
    #[env("BOXER_DB", default = "storage/graph")]
    pub db: String,
    /// Fill an empty database with a sample network of about this many nodes (0: leave it empty).
    #[env("BOXER_SAMPLE", default = 0)]
    pub sample: usize,
    /// Refuse statements that would change the graph or the schema.
    #[env("BOXER_READ_ONLY", default = false)]
    pub read_only: bool,
    /// Seconds a statement may run before relate cancels it.
    #[env("BOXER_QUERY_TIMEOUT", default = 30)]
    pub query_timeout: u64,
    /// Megabytes a statement may add to the server's memory before it is stopped (0: no limit).
    #[env("BOXER_QUERY_MEMORY", default = 2048)]
    pub query_memory: u64,
}

/// The open database. Cheap to clone; every clone shares it.
#[derive(Clone)]
pub struct Graph(Arc<Inner>);

struct Inner {
    db: Database,
    /// Tells this database's connections apart from another's in the thread-local slot (tests
    /// open several databases in one process).
    key: usize,
    config: BoxerConfig,
    running: Running,
    /// Pages that have asked for the schema, to number them.
    pages: AtomicUsize,
}

static KEYS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// relate's `Connection` is synchronous and per caller: each blocking-pool thread opens one
    /// the first time it answers a query and keeps it.
    static CONNECTION: RefCell<Option<(usize, Connection)>> = const { RefCell::new(None) };
}

impl Graph {
    /// Opens the database `BOXER_DB` names, creating it if needed, and adds the sample if asked to.
    pub fn open(config: BoxerConfig) -> laravel::Result<Graph> {
        let t = Instant::now();
        if config.db != ":memory:"
            && let Some(parent) = Path::new(&config.db).parent()
        {
            std::fs::create_dir_all(parent)?;
        }
        let db = Database::open_with(
            &config.db,
            OpenOptions {
                // Boxer enforces process-level memory limits via `BOXER_QUERY_MEMORY`; disabling
                // relate's 256 MiB per-value cap allows large `LIMIT 1000000+` queries to complete.
                expression_memory_limit: Some(0),
                ..OpenOptions::default()
            },
        )?;
        let mut c = db.connect()?;
        let mut nodes = count(&mut c, "MATCH (n) RETURN count(n)")?;
        if nodes == 0 && config.sample > 0 {
            sample::load(&mut c, config.sample)?;
            nodes = count(&mut c, "MATCH (n) RETURN count(n)")?;
        }
        tracing::info!(db = config.db, nodes, open_ms = t.elapsed().as_millis() as u64, "opened the graph");
        let running = Running::new(config.query_memory);
        let key = KEYS.fetch_add(1, Ordering::Relaxed);
        Ok(Graph(Arc::new(Inner { db, key, config, running, pages: AtomicUsize::new(1) })))
    }

    /// Runs `f` on this thread's connection to the database. Call it from a blocking thread.
    pub fn with_connection<R>(&self, f: impl FnOnce(&mut Connection) -> relate::Result<R>) -> relate::Result<R> {
        CONNECTION.with_borrow_mut(|slot| {
            if slot.as_ref().is_none_or(|(key, _)| *key != self.0.key) {
                let mut c = self.0.db.connect()?;
                c.set_statement_timeout(Some(Duration::from_secs(self.0.config.query_timeout)));
                if self.0.config.read_only {
                    c.set_access_mode(AccessMode::Read);
                }
                *slot = Some((self.0.key, c));
            }
            f(&mut slot.as_mut().expect("connection").1)
        })
    }

    /// Like `with_connection`, for a client's request: it can be stopped by its name.
    pub fn with_ticket<R>(
        &self,
        name: Option<String>,
        f: impl FnOnce(&mut Connection, &Ticket) -> relate::Result<R>,
    ) -> relate::Result<R> {
        self.with_connection(|c| {
            let ticket = self.0.running.start(name, c.cancel_handle());
            f(c, &ticket)
        })
    }

    pub fn running(&self) -> &Running {
        &self.0.running
    }

    /// A number no other page has, for naming its requests.
    pub fn page(&self) -> usize {
        self.0.pages.fetch_add(1, Ordering::Relaxed)
    }

    pub fn config(&self) -> &BoxerConfig {
        &self.0.config
    }
}

/// The integer a one-cell statement returns.
pub fn count(c: &mut Connection, query: &str) -> relate::Result<i64> {
    Ok(match c.query(query)?.rows.first().and_then(|r| r.first()) {
        Some(Value::Int(n)) => *n,
        _ => 0,
    })
}
