//! Hash-only cost: throughput over independent keys, and BuildHasher creation.
//! Splits the hasher cost from the table cost for kunai's key shapes.
use std::hash::{BuildHasher, Hash};
use std::hint::black_box;
use criterion::{Criterion, criterion_group, criterion_main};

// same layout and derived Hash as kunai::info::{ProcKey, TaskKey}
#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct ProcKey { start_time_sec: u64, pid: i32 }

fn keys() -> Vec<ProcKey> {
    (0..1024).map(|i| ProcKey { start_time_sec: 5 + i / 16, pid: 300 + 2 * i as i32 }).collect()
}

fn hash_only<S: BuildHasher + Default>(c: &mut Criterion, name: &str) {
    let s = S::default();
    let k = keys();
    let short = "evil-domain-xyz.com".to_string(); // 19 bytes
    let sha = "a".repeat(64);
    c.bench_function(&format!("hash_prockey/{name}"), |b| b.iter(|| k.iter().map(|x| s.hash_one(black_box(x))).fold(0, u64::wrapping_add)));
    c.bench_function(&format!("hash_str19/{name}"), |b| b.iter(|| s.hash_one(black_box(short.as_str()))));
    c.bench_function(&format!("hash_str64/{name}"), |b| b.iter(|| s.hash_one(black_box(sha.as_str()))));
    c.bench_function(&format!("build_hasher/{name}"), |b| b.iter(|| black_box(S::default())));
}

fn all(c: &mut Criterion) {
    hash_only::<std::hash::RandomState>(c, "siphash");
    hash_only::<foldhash::fast::RandomState>(c, "foldhash");
    hash_only::<rustc_hash::FxBuildHasher>(c, "fxhash");
    hash_only::<ahash::RandomState>(c, "ahash");
}
criterion_group! { name = b; config = Criterion::default().warm_up_time(std::time::Duration::from_secs(2)).measurement_time(std::time::Duration::from_secs(4)).sample_size(60); targets = all }
criterion_main!(b);
