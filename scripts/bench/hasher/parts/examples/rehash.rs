//! Counts hash calls during task churn: insert + remove hash once each, so
//! any call above two per operation is hashbrown rehashing the table.
use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct TaskKey { start_time_sec: u64, pid: i32 }
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27; self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) } }
fn kunai_like(n: usize) -> Vec<TaskKey> { let mut r = Rng(3); let mut pid = 300; (0..n).map(|i| { pid += 1 + (r.next() % 4) as i32; TaskKey { start_time_sec: 5 + i as u64 / 16, pid } }).collect() }
fn random(n: usize) -> Vec<TaskKey> { let mut r = Rng(3); (0..n).map(|_| TaskKey { start_time_sec: r.next(), pid: r.next() as i32 }).collect() }

thread_local!(static CALLS: Cell<u64> = const { Cell::new(0) });
struct Counting<S>(S);
impl<S: BuildHasher> BuildHasher for Counting<S> {
    type Hasher = S::Hasher;
    fn build_hasher(&self) -> S::Hasher { CALLS.with(|c| c.set(c.get() + 1)); self.0.build_hasher() }
}

fn run<S: BuildHasher>(name: &str, kind: &str, s: S, keys: &[TaskKey], n: usize) {
    let mut m: HashMap<TaskKey, [u64; 16], Counting<S>> = HashMap::with_capacity_and_hasher(n, Counting(s));
    for k in &keys[..n] { m.insert(*k, [0; 16]); }
    let cap0 = m.capacity();
    CALLS.with(|c| c.set(0));
    let ops = keys.len() - n;
    for (new, old) in keys[n..].iter().zip(keys) { m.insert(*new, [1; 16]); m.remove(old); }
    let calls = CALLS.with(|c| c.get());
    let extra = calls - 2 * ops as u64;
    println!("{kind:6} {name:8} ops {ops:6} hash calls {calls:8} rehash calls {extra:8} (~{:.1} full rehashes) capacity {cap0}->{}", extra as f64 / n as f64, m.capacity());
    let _ = Hasher::finish(&s_dummy());
}
fn s_dummy() -> std::hash::DefaultHasher { std::hash::DefaultHasher::new() }

fn main() {
    let n = 4096;
    for ops in [1024usize, 65536] {
        println!("-- {ops} churn operations on {n} live tasks");
        for (kind, keys) in [("kunai", kunai_like(n + ops)), ("random", random(n + ops))] {
            run("siphash", kind, std::hash::RandomState::new(), &keys, n);
            run("foldhash", kind, foldhash::fast::RandomState::default(), &keys, n);
            run("fxhash", kind, rustc_hash::FxBuildHasher, &keys, n);
            run("ahash", kind, ahash::RandomState::new(), &keys, n);
        }
    }
}
