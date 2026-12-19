use std::hash::BuildHasher;
use std::hint::black_box;
use criterion::{Criterion, criterion_group, criterion_main};
#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct TaskKey { start_time_sec: u64, pid: i32 }
// each key depends on the previous hash, so hashes cannot overlap
fn lat<S: BuildHasher + Default>(c: &mut Criterion, name: &str) {
    let s = S::default();
    c.bench_function(&format!("latency_taskkey/{name}"), |b| b.iter(|| {
        let mut h = black_box(1u64);
        for _ in 0..1024 { h = s.hash_one(TaskKey { start_time_sec: 5 + (h & 7), pid: (h >> 8) as i32 & 0xffff }); }
        h
    }));
}
fn all(c: &mut Criterion) {
    lat::<std::hash::RandomState>(c, "siphash");
    lat::<foldhash::fast::RandomState>(c, "foldhash");
    lat::<rustc_hash::FxBuildHasher>(c, "fxhash");
    lat::<ahash::RandomState>(c, "ahash");
}
criterion_group! { name = b; config = Criterion::default().warm_up_time(std::time::Duration::from_secs(2)).measurement_time(std::time::Duration::from_secs(4)).sample_size(60); targets = all }
criterion_main!(b);
