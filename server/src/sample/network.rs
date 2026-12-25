//! Shared by the database seeder and the standalone layout benchmark.

/// xorshift32.
pub struct Rand(pub u32);

impl Rand {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as u64 * n as u64 >> 32) as usize
    }
}

pub fn counts(nodes: usize) -> [usize; 4] {
    let cities = (nodes / 200).max(1);
    let companies = (nodes / 25).max(1);
    let projects = (nodes / 10).max(1);
    let people = nodes.saturating_sub(cities + companies + projects).max(1);

    [cities, companies, projects, people]
}

pub fn links<T>(nodes: usize, mut r: Rand, link: impl Fn(usize, usize, usize) -> T) -> [Vec<T>; 5] {
    let [cities, companies, projects, people] = counts(nodes);
    // People know, work and live mostly near others with a similar number, which gives clusters.
    let near = |r: &mut Rand, i: usize, of: usize, spread: usize| {
        let at = (i as u64 * of as u64 / people as u64) as usize;
        if r.below(20) == 0 {
            r.below(of)
        } else {
            (at + r.below(spread)).min(of - 1)
        }
    };
    let (mut knows, mut works, mut lives, mut on, mut located) = (vec![], vec![], vec![], vec![], vec![]);
    for i in 0..people {
        for _ in 0..1 + r.below(2) {
            let other = near(&mut r, i, people, 30);
            if other != i {
                knows.push(link(i, other, 1990 + r.below(35)));
            }
        }
        works.push(link(i, near(&mut r, i, companies, 2), 1990 + r.below(35)));
        if r.below(3) == 0 {
            on.push(link(i, near(&mut r, i, projects, 4), 2015 + r.below(10)));
        }
        if r.below(4) == 0 {
            lives.push(link(i, near(&mut r, i, cities, 1), 1990 + r.below(35)));
        }
    }
    for i in 0..companies {
        located.push(link(
            i,
            (i as u64 * cities as u64 / companies as u64) as usize,
            1990 + r.below(35),
        ));
    }
    [knows, works, on, lives, located]
}
