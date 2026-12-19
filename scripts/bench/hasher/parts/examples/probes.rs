//! Counts key comparisons during churn. hashbrown compares keys only where
//! the 7-bit tag (top hash bits) matches, so comparisons beyond the one that
//! finds a removed key are tag false positives: wasted loads and branches.
use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};

thread_local!(static EQ: Cell<u64> = const { Cell::new(0) });
#[derive(Clone, Copy)]
struct TaskKey { start_time_sec: u64, pid: i32 }
impl Hash for TaskKey { fn hash<H: Hasher>(&self, h: &mut H) { self.start_time_sec.hash(h); self.pid.hash(h); } }
impl PartialEq for TaskKey { fn eq(&self, o: &Self) -> bool { EQ.with(|c| c.set(c.get() + 1)); self.start_time_sec == o.start_time_sec && self.pid == o.pid } }
impl Eq for TaskKey {}
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27; self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) } }
fn kunai_like(n: usize) -> Vec<TaskKey> { let mut r = Rng(3); let mut pid = 300; (0..n).map(|i| { pid += 1 + (r.next() % 4) as i32; TaskKey { start_time_sec: 5 + i as u64 / 16, pid } }).collect() }
fn random(n: usize) -> Vec<TaskKey> { let mut r = Rng(3); (0..n).map(|_| TaskKey { start_time_sec: r.next(), pid: r.next() as i32 }).collect() }

fn run<S: BuildHasher>(name: &str, kind: &str, s: S, keys: &[TaskKey], n: usize) {
    let mut m: HashMap<TaskKey, u64, S> = HashMap::with_capacity_and_hasher(n, s);
    for k in &keys[..n] { m.insert(*k, 0); }
    EQ.with(|c| c.set(0));
    let ops = keys.len() - n;
    for (new, old) in keys[n..].iter().zip(keys) { m.insert(*new, 1); m.remove(old); }
    let eq = EQ.with(|c| c.get());
    // one comparison per remove finds the key; inserts are of new keys
    let wasted = eq - ops as u64;
    println!("{kind:6} {name:8} wasted key comparisons per churn op: {:.3}", wasted as f64 / ops as f64);
}
fn main() {
    let n = 4096; let ops = 1024;
    for (kind, keys) in [("kunai", kunai_like(n + ops)), ("random", random(n + ops))] {
        run("siphash", kind, std::hash::RandomState::new(), &keys, n);
        run("foldhash", kind, foldhash::fast::RandomState::default(), &keys, n);
        run("fxhash", kind, rustc_hash::FxBuildHasher, &keys, n);
        run("ahash", kind, ahash::RandomState::new(), &keys, n);
    }
}
