//! The statements that are running now, and what may stop one before it is done: the user, a
//! closed page, or its use of memory. relate stops a statement at its next check point and undoes
//! what that statement had written. (The time limit is relate's own, see `graph.rs`.)

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

use relate::CancelHandle;

/// How often the watcher looks while something runs.
const WATCH: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Why {
    Asked,
    /// Took more than this many MB.
    Memory(u64),
}

impl Why {
    pub fn message(self) -> String {
        match self {
            Why::Asked => "Stopped.".to_string(),
            Why::Memory(mb) => format!(
                "Stopped: the statement needed more than {mb} MB of memory. Does it combine every node with every \
                 other? BOXER_QUERY_MEMORY sets the limit."
            ),
        }
    }
}

struct Entry {
    /// The name the client gave the request, to stop it by.
    name: Option<String>,
    handles: Vec<CancelHandle>,
    /// The process's memory when the statement started.
    base: u64,
    why: Option<Why>,
}

#[derive(Default)]
struct Shared {
    entries: Mutex<HashMap<u64, Entry>>,
    started: Condvar,
    next: AtomicU64,
}

impl Shared {
    fn entries(&self) -> MutexGuard<'_, HashMap<u64, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stop(&self, mut which: impl FnMut(u64, &Entry) -> bool, why: Why) -> usize {
        let mut n = 0;
        for (id, e) in self.entries().iter_mut() {
            if which(*id, e) {
                e.why.get_or_insert(why);
                e.handles.iter().for_each(CancelHandle::cancel);
                n += 1;
            }
        }
        n
    }
}

#[derive(Clone)]
pub struct Running(Arc<Shared>);

/// One running request. It leaves the list when dropped.
pub struct Ticket {
    shared: Arc<Shared>,
    id: u64,
}

impl Running {
    /// `memory_mb`: how much the process may grow during a statement; 0 for any amount.
    pub fn new(memory_mb: u64) -> Running {
        let shared = Arc::new(Shared::default());
        let weak = Arc::downgrade(&shared);
        std::thread::Builder::new()
            .name("boxer-watch".into())
            .spawn(move || watch(weak, memory_mb))
            .expect("the watcher must start");
        Running(shared)
    }

    pub fn start(&self, name: Option<String>, handle: CancelHandle) -> Ticket {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        let base = memory().unwrap_or(0);
        self.0.entries().insert(id, Entry { name, handles: vec![handle], base, why: None });
        self.0.started.notify_all();
        Ticket { shared: self.0.clone(), id }
    }

    /// Stops the requests with this name; how many there were.
    pub fn stop(&self, name: &str) -> usize {
        self.0.stop(|_, e| e.name.as_deref() == Some(name), Why::Asked)
    }
}

impl Ticket {
    /// The scoped link readers use private connections which die with the worker.
    /// Keep their stop handles under the original request and memory budget.
    pub(crate) fn track_reader(&self, handle: CancelHandle) {
        if let Some(entry) = self.shared.entries().get_mut(&self.id) {
            entry.handles.push(handle);
        }
    }

    /// Why this request has to end, if it has to. relate does not remember a stop that arrives
    /// between two statements, so ask before each one.
    pub fn stopped(&self) -> Option<Why> {
        self.shared.entries().get(&self.id).and_then(|e| e.why)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.shared.entries().remove(&self.id);
    }
}

fn watch(shared: Weak<Shared>, limit_mb: u64) {
    while let Some(s) = shared.upgrade() {
        let idle = s.entries().is_empty();
        if idle {
            // Wakes up now and then to notice that the database is gone.
            let _ = s.started.wait_timeout(s.entries(), Duration::from_secs(1));
            continue;
        }
        // A stop that came just before the statement began was lost on relate: say it again.
        s.entries().values().filter(|e| e.why.is_some()).for_each(|e| e.handles.iter().for_each(CancelHandle::cancel));
        if limit_mb > 0
            && let Some(now) = memory()
        {
            s.stop(|_, e| now.saturating_sub(e.base) > limit_mb << 20, Why::Memory(limit_mb));
        }
        drop(s);
        std::thread::sleep(WATCH);
    }
}

/// Bytes of memory this process uses (Linux; None elsewhere, where there is no memory limit).
fn memory() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    Some(statm.split(' ').nth(1)?.parse::<u64>().ok()? * 4096)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn slow(running: &Running, name: &str) -> (relate::Result<relate::QueryResult>, Option<Why>, i64) {
        let mut c = relate::Database::open(":memory:").unwrap().connect().unwrap();
        c.set_statement_timeout(Some(Duration::from_secs(60)));
        c.query("UNWIND range(1, 5000) AS i CREATE (:A {i: i})").unwrap();
        let ticket = running.start(Some(name.into()), c.cancel_handle());
        let r = match name {
            "write" => c.query("MATCH (a:A), (b:A) CREATE (:B {i: a.i + b.i})"),
            _ => c.query("MATCH (a:A), (b:A), (c:A) WHERE a.i + b.i + c.i = -1 RETURN collect(a.i)"),
        };
        let left = crate::graph::count(&mut c, "MATCH (b:B) RETURN count(b)").unwrap();
        (r, ticket.stopped(), left)
    }

    #[test]
    fn a_statement_can_be_stopped_and_leaves_nothing_behind() {
        let running = Running::new(0);
        for name in ["read", "write"] {
            let t = Instant::now();
            let (r, why, left) = std::thread::scope(|s| {
                let job = s.spawn(|| slow(&running, name));
                while running.stop(name) == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
                job.join().unwrap()
            });
            assert!(r.is_err() && why == Some(Why::Asked) && left == 0, "{name}: {why:?}, {left} left");
            assert!(t.elapsed() < Duration::from_secs(20), "{name} took {:?}", t.elapsed());
        }
        assert_eq!(running.stop("read"), 0);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_greedy_statement_is_stopped() {
        let (r, why, _) = slow(&Running::new(50), "write");
        assert!(r.is_err());
        assert_eq!(why, Some(Why::Memory(50)));
    }
}
