//! Compares SipHash (std), foldhash, FxHash and aHash on the userland maps and sets
//! that fix/hasher-foldhash and fix/hasher-fxhash switch, with kunai's own
//! key types and key distributions close to what the consumer sees.
//!
//! Every workload runs once per hasher in the same process, so all of them
//! are measured on the same machine and build. Summarise with
//! scripts/bench/hasher/report.py.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash};
use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use criterion::measurement::WallTime;
use criterion::{BenchmarkGroup, Criterion, Throughput, criterion_group, criterion_main};
use kunai::info::{ProcKey, TaskKey};
use kunai::util::namespace::Mnt;
use kunai_common::uuid::ProcUuid;

const NS_PER_SEC: u64 = 1_000_000_000;
// lookups per iteration, reported as elements so results read per operation
const BATCH: usize = 1024;
// a process holds a few dozen kilobytes in the table, only the slot size
// matters here
type Payload = [u64; 16];

/// xorshift64*, enough to spread keys without a rand dependency
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Processes as the kernel creates them: PIDs mostly increasing with small
/// gaps, start times clustered in seconds since boot.
fn proc_keys(n: usize, seed: u64) -> Vec<ProcKey> {
    let mut rng = Rng(seed);
    let mut pid = 300;
    (0..n)
        .map(|i| {
            pid += 1 + rng.below(4) as i32;
            ProcKey::from_proc_uuid(ProcUuid {
                leader_start_time_ns: (5 + i as u64 / 16) * NS_PER_SEC + rng.below(NS_PER_SEC),
                random: rng.next() as u32,
                tgid: pid,
            })
        })
        .collect()
}

fn task_keys(n: usize, seed: u64) -> Vec<TaskKey> {
    proc_keys(n, seed)
        .into_iter()
        .map(ProcKey::to_thread_leader_key)
        .collect()
}

/// Half of the queries hit, in a shuffled order so that lookups do not walk
/// the table in insertion order.
fn queries<K: Clone>(present: &[K], absent: &[K], seed: u64) -> Vec<K> {
    let mut rng = Rng(seed);
    (0..BATCH)
        .map(|i| {
            let pool = if i % 2 == 0 { present } else { absent };
            pool[rng.below(pool.len() as u64) as usize].clone()
        })
        .collect()
}

fn hits<K: Clone>(present: &[K], seed: u64) -> Vec<K> {
    queries(present, present, seed)
}

fn domain(rng: &mut Rng) -> String {
    const TLDS: [&str; 5] = ["com", "net", "org", "io", "ru"];
    let len = 6 + rng.below(18) as usize;
    let label: String = (0..len)
        .map(|_| char::from(b'a' + rng.below(26) as u8))
        .collect();
    format!("{label}.{}", TLDS[rng.below(TLDS.len() as u64) as usize])
}

fn sha256_hex(rng: &mut Rng) -> String {
    (0..4).map(|_| format!("{:016x}", rng.next())).collect()
}

/// IoC files mix domains and file hashes; events query both kinds.
fn iocs(n: usize, seed: u64) -> Vec<String> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|i| {
            if i % 2 == 0 {
                domain(&mut rng)
            } else {
                sha256_hex(&mut rng)
            }
        })
        .collect()
}

fn user_names(n: usize, seed: u64) -> Vec<String> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|i| {
            let len = 3 + rng.below(10) as usize;
            let s: String = (0..len)
                .map(|_| char::from(b'a' + rng.below(26) as u8))
                .collect();
            format!("{s}{i}")
        })
        .collect()
}

fn ips(n: usize, seed: u64) -> Vec<IpAddr> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|i| {
            if i % 3 == 2 {
                IpAddr::V6(Ipv6Addr::from(
                    (u128::from(rng.next()) << 64) | u128::from(rng.next()),
                ))
            } else {
                IpAddr::V4(Ipv4Addr::from(rng.next() as u32))
            }
        })
        .collect()
}

/// Runs one workload for every hasher under comparison, in the same group.
macro_rules! for_each_hasher {
    ($group:expr, $f:ident $(, $arg:expr)*) => {
        $f::<std::hash::RandomState>(&mut $group, "siphash" $(, $arg)*);
        $f::<foldhash::fast::RandomState>(&mut $group, "foldhash" $(, $arg)*);
        $f::<rustc_hash::FxBuildHasher>(&mut $group, "fxhash" $(, $arg)*);
        $f::<ahash::RandomState>(&mut $group, "ahash" $(, $arg)*);
    };
}

type Group<'a> = BenchmarkGroup<'a, WallTime>;

fn get_hits<K, V, S>(g: &mut Group, id: &str, map: &HashMap<K, V, S>, q: &[K])
where
    K: Hash + Eq,
    S: BuildHasher,
{
    g.bench_function(id, |b| {
        b.iter(|| q.iter().filter(|k| map.contains_key(black_box(*k))).count())
    });
}

/// Process table lookups, done for every event (`processes` in main).
fn proc_get<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let keys = proc_keys(n, 1);
    let map: HashMap<ProcKey, Payload, S> = keys.iter().map(|k| (*k, [0; 16])).collect();
    get_hits(g, id, &map, &hits(&keys, 2));
}

/// Task table churn: a task created and one exiting, the table size stays
/// constant (`tasks` in ProcessTable).
fn task_churn<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let keys = task_keys(n + BATCH, 3);
    g.bench_function(id, |b| {
        b.iter_batched_ref(
            || -> HashMap<TaskKey, Payload, S> {
                keys[..n].iter().map(|k| (*k, [0; 16])).collect()
            },
            |map| {
                for (new, old) in keys[n..].iter().zip(&keys) {
                    map.insert(*new, [1; 16]);
                    map.remove(old);
                }
            },
            criterion::BatchSize::LargeInput,
        )
    });
}

/// Per-process `threads` and `children` sets: built small, then queried.
fn small_sets<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let keys = task_keys(BATCH, 4);
    g.bench_function(id, |b| {
        b.iter(|| {
            keys.chunks(n)
                .map(|c| {
                    let set: HashSet<TaskKey, S> = c.iter().copied().collect();
                    c.iter().filter(|k| set.contains(*k)).count()
                })
                .sum::<usize>()
        })
    });
}

/// `users_by_id` and `groups_by_id`, queried for every task resolved.
fn uid_get<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let ids: Vec<u32> = (0..n as u32)
        .map(|i| if i == 0 { 0 } else { 999 + i })
        .collect();
    let map: HashMap<u32, usize, S> = ids.iter().enumerate().map(|(i, u)| (*u, i)).collect();
    get_hits(g, id, &map, &hits(&ids, 5));
}

/// `users_by_name`, queried by `&str`.
fn name_get<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let names = user_names(n, 6);
    let map: HashMap<String, usize, S> = names
        .iter()
        .enumerate()
        .map(|(i, s)| (s.clone(), i))
        .collect();
    let q = hits(&names, 7);
    g.bench_function(id, |b| {
        b.iter(|| {
            q.iter()
                .filter(|k| map.contains_key(black_box(k.as_str())))
                .count()
        })
    });
}

/// Building both account indexes, on every account table refresh.
fn account_build<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let names = user_names(n, 8);
    g.bench_function(id, |b| {
        b.iter(|| {
            let mut by_name: HashMap<String, usize, S> = HashMap::default();
            let mut by_id: HashMap<u32, usize, S> = HashMap::default();
            for (i, s) in names.iter().enumerate() {
                by_name.insert(s.clone(), i);
                by_id.insert(999 + i as u32, i);
            }
            (by_name.len(), by_id.len())
        })
    });
}

/// IoC lookups by `&str`, half of them missing as most event values are
/// not IoCs.
fn ioc_get<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let present = iocs(n, 9);
    let absent = iocs(n, 10);
    let map: HashMap<String, u8, S> = present.iter().map(|s| (s.clone(), 0)).collect();
    let q = queries(&present, &absent, 11);
    g.bench_function(id, |b| {
        b.iter(|| {
            q.iter()
                .filter(|k| map.contains_key(black_box(k.as_str())))
                .count()
        })
    });
}

/// Per-process `resolved` map from IP to domain.
fn resolved_get<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let present = ips(n, 12);
    let absent = ips(n, 13);
    let map: HashMap<IpAddr, String, S> = present.iter().map(|ip| (*ip, String::new())).collect();
    get_hits(g, id, &map, &queries(&present, &absent, 14));
}

/// MntNsRefs::track: a process recorded in a namespace and its count bumped.
fn mnt_track<S: BuildHasher + Default>(g: &mut Group, id: &str, n: usize) {
    let keys = proc_keys(BATCH, 15);
    let ns: Vec<Mnt> = (0..n as u32)
        .map(|i| Mnt {
            inum: 4_026_531_840 + i,
        })
        .collect();
    g.bench_function(id, |b| {
        b.iter_batched_ref(
            || -> (HashMap<ProcKey, Mnt, S>, HashMap<Mnt, usize, S>) {
                (HashMap::default(), HashMap::default())
            },
            |(procs, refs)| {
                for (i, pk) in keys.iter().enumerate() {
                    let m = ns[i % ns.len()];
                    procs.insert(*pk, m);
                    *refs.entry(m).or_default() += 1;
                }
            },
            criterion::BatchSize::SmallInput,
        )
    });
}

fn group<'a>(c: &'a mut Criterion, name: &str, elements: usize) -> Group<'a> {
    let mut g = c.benchmark_group(name);
    g.throughput(Throughput::Elements(elements as u64));
    g
}

fn hashers(c: &mut Criterion) {
    for n in [512, 8192] {
        let mut g = group(c, &format!("proc_get/{n}"), BATCH);
        for_each_hasher!(g, proc_get, n);
        g.finish();
    }

    let mut g = group(c, "task_churn/4096", BATCH);
    for_each_hasher!(g, task_churn, 4096);
    g.finish();

    let mut g = group(c, "small_sets/8", BATCH);
    for_each_hasher!(g, small_sets, 8);
    g.finish();

    for n in [64, 4096] {
        let mut g = group(c, &format!("uid_get/{n}"), BATCH);
        for_each_hasher!(g, uid_get, n);
        g.finish();
    }

    let mut g = group(c, "name_get/64", BATCH);
    for_each_hasher!(g, name_get, 64);
    g.finish();

    let mut g = group(c, "account_build/64", 64);
    for_each_hasher!(g, account_build, 64);
    g.finish();

    let mut g = group(c, "ioc_get/100000", BATCH);
    for_each_hasher!(g, ioc_get, 100_000);
    g.finish();

    let mut g = group(c, "resolved_get/16", BATCH);
    for_each_hasher!(g, resolved_get, 16);
    g.finish();

    let mut g = group(c, "mnt_track/8", BATCH);
    for_each_hasher!(g, mnt_track, 8);
    g.finish();
}

criterion_group! {
    name = benches;
    // long warm-up and many samples: the differences sought are a few
    // nanoseconds per operation; override with --warm-up-time,
    // --measurement-time and --sample-size
    config = Criterion::default()
        .warm_up_time(Duration::from_secs(5))
        .measurement_time(Duration::from_secs(10))
        .sample_size(200);
    targets = hashers
}
criterion_main!(benches);
