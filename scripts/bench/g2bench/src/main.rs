//! G1/G2 microbenchmark on real R1 patterns and real execve fields.
//! Compares, per execve event, the work gene 0.9 does for the
//! `.data.ancestors` and `.data.exe.path` regex operands:
//!   current: one list collect per operand, then is_match per element
//!            until one matches (gene's DirectMatch::match_value)
//!   G1:      one collect per event, shared by all operands
//!   G2:      one RegexSet per field: one pass per element yields every
//!            operand's result
//! All variants must agree on every operand's result.
//!
//! Usage: g2bench PATTERNS_JSON EXECS_JSONL [REPS]
//!
//! PATTERNS_JSON  {".data.ancestors": [regex, ...], ".data.exe.path": [...]},
//!                the R1 operands that gene evaluated on execve events
//! EXECS_JSONL    one {"a": [ancestors], "x": exe path} object per line
//!
//! Times are wall-clock per execve event over the whole input, one thread.
use regex::{Regex, RegexSet};
use std::{hint::black_box, time::Instant};

#[derive(Clone)]
enum FV<'a> {
    S(&'a str),
    V(Vec<FV<'a>>),
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pats: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let anc_p: Vec<String> = pats[".data.ancestors"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let exe_p: Vec<String> = pats[".data.exe.path"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let reps: usize = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(5);
    let events: Vec<(Vec<String>, String)> = std::fs::read_to_string(&args[2]).unwrap().lines().map(|l| {
        let v: serde_json::Value = serde_json::from_str(l).unwrap();
        (v["a"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect(), v["x"].as_str().unwrap().to_string())
    }).collect();
    let anc_re: Vec<Regex> = anc_p.iter().map(|p| Regex::new(p).unwrap()).collect();
    let exe_re: Vec<Regex> = exe_p.iter().map(|p| Regex::new(p).unwrap()).collect();
    let anc_set = RegexSet::new(&anc_p).unwrap();
    let exe_set = RegexSet::new(&exe_p).unwrap();
    println!("{} events, {} ancestor patterns, {} exe.path patterns", events.len(), anc_p.len(), exe_p.len());

    // current semantics, also the reference results
    let current = |out: &mut Vec<bool>| {
        out.clear();
        for (a, x) in &events {
            for r in &anc_re {
                // gene's FieldGetter for Vec<String> collects a fresh vector per lookup
                let fv = FV::V(a.iter().map(|s| FV::S(s.as_str())).collect());
                let m = match &fv { FV::V(v) => v.iter().any(|e| matches!(e, FV::S(s) if r.is_match(s))), FV::S(_) => false };
                out.push(black_box(m));
            }
            for r in &exe_re {
                out.push(r.is_match(black_box(x)));
            }
        }
    };
    let g1 = |out: &mut Vec<bool>| {
        out.clear();
        for (a, x) in &events {
            let fv = FV::V(a.iter().map(|s| FV::S(s.as_str())).collect());
            for r in &anc_re {
                let m = match &fv { FV::V(v) => v.iter().any(|e| matches!(e, FV::S(s) if r.is_match(s))), FV::S(_) => false };
                out.push(black_box(m));
            }
            for r in &exe_re {
                out.push(r.is_match(black_box(x)));
            }
        }
    };
    let g2 = |out: &mut Vec<bool>| {
        out.clear();
        let mut any = vec![false; anc_p.len()];
        for (a, x) in &events {
            any.iter_mut().for_each(|b| *b = false);
            for e in a {
                for i in anc_set.matches(e).iter() {
                    any[i] = true;
                }
            }
            out.extend(any.iter().copied());
            let m = exe_set.matches(black_box(x));
            out.extend((0..exe_p.len()).map(|i| m.matched(i)));
        }
    };
    let mut reference = vec![];
    current(&mut reference);
    for (name, f) in [("current", &current as &dyn Fn(&mut Vec<bool>)), ("G1", &g1), ("G2", &g2)] {
        let mut out = vec![];
        f(&mut out);
        assert_eq!(out, reference, "{name} disagrees with current semantics");
        let mut times = vec![];
        for _ in 0..reps {
            let t = Instant::now();
            f(&mut out);
            times.push(t.elapsed().as_nanos() as f64 / events.len() as f64 / 1e3);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("{name}: median {:.2} µs per execve (min {:.2}, max {:.2}), {} runs", times[reps / 2], times[0], times[reps - 1], reps);
    }
    let t: usize = reference.iter().filter(|b| **b).count();
    println!("operand results true: {t} of {}", reference.len());
}
