//! Steady-state task churn per map seed: 100 passes over the same map, with
//! time and wasted key comparisons per insert + remove.
use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};
use std::time::Instant;
thread_local!(static EQ: Cell<u64> = const { Cell::new(0) });
#[derive(Clone, Copy)]
struct TaskKey { start_time_sec: u64, pid: i32 }
impl Hash for TaskKey { fn hash<H: Hasher>(&self, h: &mut H) { self.start_time_sec.hash(h); self.pid.hash(h); } }
impl PartialEq for TaskKey { fn eq(&self, o: &Self) -> bool { EQ.with(|c| c.set(c.get() + 1)); self.start_time_sec == o.start_time_sec && self.pid == o.pid } }
impl Eq for TaskKey {}
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27; self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) } }
fn kunai_like(n: usize) -> Vec<TaskKey> { let mut r = Rng(3); let mut pid = 300; (0..n).map(|i| { pid += 1 + (r.next() % 4) as i32; TaskKey { start_time_sec: 5 + i as u64 / 16, pid } }).collect() }
fn one<S: BuildHasher>(s: S, keys: &[TaskKey], n: usize) -> (f64, f64, usize) {
    let mut m: HashMap<TaskKey, [u64; 16], S> = HashMap::with_capacity_and_hasher(n, s);
    for k in &keys[..n] { m.insert(*k, [0; 16]); }
    let h1: std::collections::HashSet<u64> = keys[n..].iter().map(|k| m.hasher().hash_one(k) & 8191).collect();
    EQ.with(|c| c.set(0));
    let t = Instant::now();
    for _ in 0..50 { for (new, old) in keys[n..].iter().zip(keys) { m.insert(*new, [1; 16]); m.remove(old); } for (old, new) in keys.iter().zip(&keys[n..]) { m.insert(*old, [1; 16]); m.remove(new); } }
    let ns = t.elapsed().as_nanos() as f64 / (100.0 * (keys.len() - n) as f64);
    (ns, EQ.with(|c| c.get()) as f64 / (100.0 * (keys.len() - n) as f64) - 1.0, h1.len())
}
fn main() {
    let n = 4096; let keys = kunai_like(n + 1024);
    for (name, f) in [("foldhash", 0), ("siphash", 1), ("fxhash", 2), ("ahash", 3)] {
        let mut v: Vec<(f64, f64)> = (0..15).map(|_| { let r = match f { 0 => one(foldhash::fast::RandomState::default(), &keys, n), 1 => one(std::hash::RandomState::new(), &keys, n), 2 => one(rustc_hash::FxBuildHasher, &keys, n), _ => one(ahash::RandomState::new(), &keys, n) }; (r.0, r.1) }).collect();
        v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        println!("{name:8} ns/op per seed (sorted): {}", v.iter().map(|x| format!("{:.1}", x.0)).collect::<Vec<_>>().join(" "));
        println!("{name:8} wasted cmps per op:       {}", v.iter().map(|x| format!("{:.2}", x.1)).collect::<Vec<_>>().join(" "));
    }
}
