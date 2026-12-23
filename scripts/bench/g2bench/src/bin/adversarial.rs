//! G2 adversarial-input benchmark on the real R1 patterns.
//!
//! Question: can an attacker-controlled path make one RegexSet per field
//! slower than gene 0.9's one regex per operand? A set compiles all the
//! patterns of a field into one automaton; its lazy DFA can exhaust its
//! cache on inputs that visit many states, and then falls back to a slower
//! engine, while single regexes keep their literal prefilters.
//!
//! For every field with at least two R1 patterns, and every input class,
//! this measures the time of
//!   current: is_match of each pattern on each element, a pattern stopping
//!            at its first matching element (gene's DirectMatch::match_value)
//!   set:     RegexSet::matches on each element (G2)
//!   rev set: the patterns that can only match at the end of the input
//!            (`...$`) in one reverse DFA run anchored at the end, the way
//!            the regex crate runs one such pattern (ReverseAnchored); the
//!            other patterns one by one, as in current
//! and checks that all give the same result for every pattern.
//!
//! Usage: adversarial PATTERNS_JSON EXECS_JSONL [REPS]
//! Times are wall-clock, one thread, the minimum over REPS. The reverse DFA
//! cache is 8 MiB as in gene (REV_CACHE_MB overrides it; REV_CLEARS=1
//! prints its clears and memory). Unlike gene, which keeps fields with
//! fewer than 8 such patterns per operand, every field gets a set here.
use regex::{Regex, RegexSet};
use regex_automata::{
    hybrid::dfa::{Cache, OverlappingState, DFA},
    nfa::thompson,
    Anchored, Input, MatchKind,
};
use regex_syntax::hir::Look;

/// Patterns whose every match ends at the end of the input
fn end_anchored(p: &str) -> bool {
    regex_syntax::parse(p)
        .map(|h| h.properties().look_set_suffix().contains(Look::End))
        .unwrap_or(false)
}

struct RevSet {
    dfa: DFA,
    // pattern index in the field of each DFA pattern
    ids: Vec<usize>,
    // the other patterns
    rest: Vec<(usize, Regex)>,
}

impl RevSet {
    fn new(p: &[String]) -> RevSet {
        let (ends, rest): (Vec<usize>, Vec<usize>) = (0..p.len()).partition(|&i| end_anchored(&p[i]));
        let dfa = DFA::builder()
            .configure(
                DFA::config().match_kind(MatchKind::All).cache_capacity(
                    std::env::var("REV_CACHE_MB").map(|v| v.parse::<usize>().unwrap() << 20).unwrap_or(8 << 20),
                ),
            )
            .thompson(thompson::Config::new().reverse(true))
            .build_many(&ends.iter().map(|&i| p[i].as_str()).collect::<Vec<_>>())
            .unwrap();
        RevSet { dfa, ids: ends, rest: rest.into_iter().map(|i| (i, Regex::new(&p[i]).unwrap())).collect() }
    }

    /// Marks in `any` every pattern matching `hay`
    fn mark(&self, cache: &mut Cache, hay: &str, any: &mut [bool]) {
        let input = Input::new(hay).anchored(Anchored::Yes);
        let mut st = OverlappingState::start();
        loop {
            self.dfa.try_search_overlapping_rev(cache, &input, &mut st).expect("reverse search");
            match st.get_match() {
                Some(m) => any[self.ids[m.pattern().as_usize()]] = true,
                None => break,
            }
        }
        for (i, r) in &self.rest {
            if !any[*i] && r.is_match(hay) {
                any[*i] = true;
            }
        }
    }
}
use std::{hint::black_box, time::Instant};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Literal words of the patterns, to build inputs full of near-misses
fn words(patterns: &[String]) -> Vec<String> {
    let mut w: Vec<String> = patterns
        .iter()
        .flat_map(|p| {
            p.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
                .filter(|s| s.len() >= 2)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    w.sort();
    w.dedup();
    w
}

fn path_of(rng: &mut Rng, words: &[String], len: usize) -> String {
    let mut s = String::new();
    while s.len() < len {
        s.push('/');
        s.push_str(&words[rng.below(words.len())]);
        // near-miss suffixes: the patterns end with (-[a-zA-Z0-9._]+)?$
        match rng.below(4) {
            0 => s.push_str("-x.1"),
            1 => s.push('-'),
            _ => {}
        }
    }
    s.truncate(len);
    s
}

/// Input classes: name and a list of events, each a list of elements
fn classes(words: &[String], real: &[String]) -> Vec<(&'static str, Vec<Vec<String>>)> {
    let mut rng = Rng(0x2545f4914f6cdd1d);
    let n = 200;
    let mut c: Vec<(&'static str, Vec<Vec<String>>)> = vec![];
    c.push(("real exe paths", real.iter().take(2000).map(|x| vec![x.clone()]).collect()));
    c.push(("near-miss path 256 B", (0..n).map(|_| vec![path_of(&mut rng, words, 256)]).collect()));
    c.push(("near-miss path 4 KiB", (0..n).map(|_| vec![path_of(&mut rng, words, 4096)]).collect()));
    c.push(("near-miss path 64 KiB", (0..20).map(|_| vec![path_of(&mut rng, words, 1 << 16)]).collect()));
    c.push(("'/bin/bas' x 8192", vec![vec!["/bin/bas".repeat(8192)]; 20]));
    c.push((
        "random printable 4 KiB",
        (0..n)
            .map(|_| vec![(0..4096).map(|_| (0x20 + rng.below(95) as u8) as char).collect()])
            .collect(),
    ));
    c.push((
        "random non-ASCII 4 KiB",
        (0..n)
            .map(|_| {
                let mut s = String::new();
                while s.len() < 4096 {
                    s.push(if rng.below(8) == 0 { '/' } else { char::from_u32(0xa0 + rng.below(0x2000) as u32).unwrap_or('é') });
                }
                vec![s]
            })
            .collect(),
    ));
    c.push((
        "4096 near-miss elements",
        (0..20).map(|_| (0..4096).map(|_| path_of(&mut rng, words, 24)).collect()).collect(),
    ));
    c
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pats: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let reps: usize = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(3);
    let real: Vec<String> = std::fs::read_to_string(&args[2])
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["x"].as_str().unwrap().to_string())
        .collect();

    println!("| field | patterns | end-anchored | input class | events | current µs/event | set µs/event | rev set µs/event | set/current | rev set/current |");
    println!("|---|---:|---:|---|---:|---:|---:|---:|---:|---:|");
    let mut worst: f64 = 0.0;
    let mut worst_rev: f64 = 0.0;
    for (field, list) in pats.as_object().unwrap() {
        let p: Vec<String> = list.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        if p.len() < 2 {
            continue;
        }
        let res: Vec<Regex> = p.iter().map(|x| Regex::new(x).unwrap()).collect();
        let set = RegexSet::new(&p).unwrap();
        let rev = RevSet::new(&p);
        let mut cache = rev.dfa.create_cache();
        for (name, events) in classes(&words(&p), &real) {
            let mut want = vec![];
            let mut got: Vec<bool> = vec![];
            let mut got_rev: Vec<bool> = vec![];
            let mut best = [f64::MAX; 3];
            for _ in 0..reps {
                want.clear();
                let t = Instant::now();
                for ev in &events {
                    for r in &res {
                        want.push(black_box(ev.iter().any(|e| r.is_match(e))));
                    }
                }
                best[0] = best[0].min(t.elapsed().as_secs_f64());
                got.clear();
                let mut any = vec![false; p.len()];
                let t = Instant::now();
                for ev in &events {
                    any.iter_mut().for_each(|b| *b = false);
                    for e in ev {
                        for i in set.matches(e).iter() {
                            any[i] = true;
                        }
                    }
                    got.extend(black_box(&any).iter().copied());
                }
                best[1] = best[1].min(t.elapsed().as_secs_f64());
                got_rev.clear();
                let t = Instant::now();
                for ev in &events {
                    any.iter_mut().for_each(|b| *b = false);
                    for e in ev {
                        rev.mark(&mut cache, e, &mut any);
                        // every pattern decided: the rest of the list changes nothing
                        if any.iter().all(|b| *b) {
                            break;
                        }
                    }
                    got_rev.extend(black_box(&any).iter().copied());
                }
                best[2] = best[2].min(t.elapsed().as_secs_f64());
            }
            assert_eq!(want, got_rev, "{field} {name}: rev set and single regexes disagree");
            if std::env::var("REV_CLEARS").is_ok() {
                eprintln!("{field} | {name}: cache clears {}, memory {} KiB", cache.clear_count(), cache.memory_usage() >> 10);
            }
            cache.reset(&rev.dfa);
            assert_eq!(want, got, "{field} {name}: set and single regexes disagree");
            let per = |s: f64| s * 1e6 / events.len() as f64;
            let ratio = best[1] / best[0];
            let ratio_rev = best[2] / best[0];
            worst = worst.max(ratio);
            worst_rev = worst_rev.max(ratio_rev);
            println!(
                "| {field} | {} | {} | {name} | {} | {:.2} | {:.2} | {:.2} | {:.3} | {:.3} |",
                p.len(),
                rev.ids.len(),
                events.len(),
                per(best[0]),
                per(best[1]),
                per(best[2]),
                ratio,
                ratio_rev
            );
        }
    }
    println!("\nworst set/current ratio: {worst:.3}, rev set/current: {worst_rev:.3}");
}
