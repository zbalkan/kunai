//! How far apart, in buckets, consecutive tasks land: churn removes and
//! inserts keys in creation order, so near buckets share cache lines.
use std::hash::BuildHasher;
#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct TaskKey { start_time_sec: u64, pid: i32 }
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27; self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) } }
fn kunai_like(n: usize) -> Vec<TaskKey> { let mut r = Rng(3); let mut pid = 300; (0..n).map(|i| { pid += 1 + (r.next() % 4) as i32; TaskKey { start_time_sec: 5 + i as u64 / 16, pid } }).collect() }
fn stats<S: BuildHasher>(s: &S, name: &str, keys: &[TaskKey]) {
    let mask = 8191u64;
    let b: Vec<u64> = keys.iter().map(|k| s.hash_one(k) & mask).collect();
    let near = b.windows(2).filter(|w| w[0].abs_diff(w[1]) <= 16).count();
    // distinct 4 KiB pages of 144-byte buckets touched by a window of 64 consecutive keys
    let pages: f64 = b.chunks(64).map(|c| { let mut p: Vec<u64> = c.iter().map(|x| x * 144 / 4096).collect(); p.sort(); p.dedup(); p.len() as f64 }).sum::<f64>() / (b.len() / 64) as f64;
    println!("{name:9} consecutive keys within 16 buckets: {:5.1}%  pages per 64 keys: {pages:4.1}", 100.0 * near as f64 / (b.len() - 1) as f64);
}
fn main() {
    let k = kunai_like(4096);
    stats(&std::hash::RandomState::new(), "siphash", &k);
    stats(&foldhash::fast::RandomState::default(), "foldhash", &k);
    stats(&rustc_hash::FxBuildHasher, "fxhash", &k);
    stats(&ahash::RandomState::new(), "ahash", &k);
}
