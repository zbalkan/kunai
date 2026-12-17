//! Decoding cost of perf buffer samples on the reader thread.
//!
//! Only uses the public decoding API, so the same file measures any branch
//! and its baseline.

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use kunai_common::bpf_events::{EbpfEvent, ExecveEvent, ExitEvent, FileEvent, Type};
use std::hint::black_box;

macro_rules! bench_event {
    ($group:expr, $event:ty, $etype:expr, $name:literal) => {{
        // SAFETY: events are plain structs shared with eBPF code, for which
        // all-zero bytes are a valid value, as test_encode_decode relies on.
        let mut event = unsafe { std::mem::zeroed::<$event>() };
        event.info.etype = $etype;
        let bytes = event.encode().to_vec();

        $group.throughput(Throughput::Bytes(bytes.len() as u64));
        // a sample is contiguous unless it wraps around the ring buffer
        for (layout, split) in [("contiguous", bytes.len()), ("wrapped", bytes.len() / 3)] {
            let (head, tail) = bytes.split_at(split);
            $group.bench_with_input(
                BenchmarkId::new($name, layout),
                &(head, tail),
                |b, (head, tail)| b.iter(|| EbpfEvent::from_sample(black_box(head), black_box(tail))),
            );
        }
    }};
}

fn decode(c: &mut Criterion) {
    let mut group = c.benchmark_group("decode");
    bench_event!(group, ExitEvent, Type::Exit, "exit");
    bench_event!(group, FileEvent, Type::Read, "file");
    bench_event!(group, ExecveEvent, Type::Execve, "execve");
    group.finish();
}

criterion_group!(benches, decode);
criterion_main!(benches);
