//! Standalone driver for the production force-directed layout. Compile with rustc to benchmark
//! natively or pass `--edges` to feed `scripts/bench-force.mjs`.
#![allow(dead_code)]
#[path = "../layout/src/lib.rs"]
mod layout;
#[path = "../server/src/sample/network.rs"]
mod network;

use network::Rand;
use std::cell::RefCell;

const N: usize = 1_000_000;

struct Run {
    src: Vec<u32>,
    dst: Vec<u32>,
    result: Option<layout::Sim>,
}

thread_local! {
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
}

#[unsafe(no_mangle)]
pub fn prepare(shuffled: bool) -> usize {
    let [cities, companies, projects, people] = network::counts(N);
    let mut r = Rand(0x9e37_79b9);
    // Match random draws for node properties in server/src/sample.rs.
    for _ in 0..4 * cities + 3 * companies + 3 * people {
        r.below(1);
    }
    let [knows, works, on, lives, located] = network::links(N, r, |s, t, _| (s, t));
    let p = cities + companies + projects;
    let mut ids: Vec<_> = (0..N as u32).collect();
    if shuffled {
        let mut r = Rand(12345);
        for i in 1..N {
            ids.swap(i, r.below(i + 1));
        }
    }
    let mut src = Vec::new();
    let mut dst = Vec::new();
    for (links, from, to) in [
        (knows, p, p),
        (works, p, cities),
        (on, p, cities + companies),
        (lives, p, 0),
        (located, cities, 0),
    ] {
        for (s, t) in links {
            src.push(ids[from + s]);
            dst.push(ids[to + t]);
        }
    }
    let m = src.len();
    assert_eq!(m, 2_635_512);
    RUN.set(Some(Run { src, dst, result: None }));
    m
}

#[unsafe(no_mangle)]
pub fn calculate() {
    RUN.with_borrow_mut(|run| {
        let run = run.as_mut().unwrap();
        let mut sim = layout::Sim::new(N, &run.src, &run.dst, None);
        while !sim.settled() {
            sim.step();
        }
        run.result = Some(sim);
    });
}

// Return average edge length relative to random pairs, independent of plot scale.
#[unsafe(no_mangle)]
pub fn check() -> f64 {
    RUN.with_borrow_mut(|run| {
        let run = run.as_mut().unwrap();
        let sim = run.result.take().unwrap();
        assert_eq!((sim.x.len(), sim.y.len()), (N, N));
        let distance = |i: usize, j: usize| (sim.x[i] - sim.x[j]).hypot(sim.y[i] - sim.y[j]);
        let mut r = Rand(12345);
        let pairs = (0..100_000).map(|_| distance(r.below(N), r.below(N))).sum::<f64>() / 100_000.;
        let linked = run
            .src
            .iter()
            .zip(&run.dst)
            .map(|(&s, &t)| distance(s as usize, t as usize))
            .sum::<f64>()
            / run.src.len() as f64;
        let ratio = linked / pairs;
        assert!(ratio < 0.15);
        ratio
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    // Optional input to the background layout endpoint, in the same order as the console.
    if std::env::args().nth(1).as_deref() == Some("--edges") {
        use std::io::{BufWriter, Write};
        prepare(false);
        RUN.with_borrow(|run| {
            let run = run.as_ref().unwrap();
            let mut out = BufWriter::new(std::io::stdout().lock());
            for (&s, &t) in run.src.iter().zip(&run.dst) {
                out.write_all(&s.to_le_bytes()).unwrap();
                out.write_all(&t.to_le_bytes()).unwrap();
            }
            out.flush().unwrap();
        });
        return;
    }
    for shuffled in [false, true] {
        let edges = prepare(shuffled);
        for _ in 0..5 {
            let start = std::time::Instant::now();
            calculate();
            let elapsed = start.elapsed();
            println!(
                "{N} nodes, {edges} edges, shuffled={shuffled}, {elapsed:?}, ratio {:.4}",
                check()
            );
            assert!(elapsed.as_secs_f64() <= 10.);
        }
    }
}
