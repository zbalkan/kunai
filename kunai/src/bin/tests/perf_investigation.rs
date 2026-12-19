//! Diagnostic tests on the pinned combined implementation. No production changes.
use super::*;
use std::hint::black_box;

fn probe_task(pid: i32) -> TaskInfo {
    TaskInfo {
        pid,
        tgid: pid,
        tg_uuid: ProcUuid {
            tgid: pid,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn probe_insert(c: &mut EventConsumer<'_>, task: &TaskInfo, parent: &TaskInfo) {
    c.table.track_task(task, 0);
    c.table.insert_process(
        task,
        "/bin/probe".into(),
        None,
        "probe".into(),
        &[],
        ProcKey::from(parent),
        *parent,
    );
}

// Exercise the actual exit and periodic cleanup paths, not a replica.
// All events are synthetic and use a constant timestamp; no real tasks
// need to be created, signalled or checked for liveness.
fn probe_exit(c: &mut EventConsumer<'_>, task: TaskInfo, parent: TaskInfo) {
    let info = StdEventInfo::from_bpf(
        bpf_events::EventInfo {
            etype: Type::ExitGroup,
            process: task,
            parent,
            ..Default::default()
        },
        0,
    );
    c.exit_cleanup(&info);
}

fn rss_kib() -> u64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
        })
        .unwrap_or(0)
}

#[test]
#[ignore = "baseline diagnostic: run explicitly"]
fn probe_retained_child() {
    let mut c = event_consumer();
    let parent = probe_task(100);
    let child = probe_task(101);
    probe_insert(&mut c, &parent, &TaskInfo::default());
    probe_insert(&mut c, &child, &parent);

    let pk = ProcKey::from(&parent);
    let ck = ProcKey::from(&child);
    assert!(c.table.processes[&pk].children.contains(&ck));
    probe_exit(&mut c, child, parent);
    assert!(!c.table.processes.contains_key(&ck));
    assert!(!c.table.tasks.contains_key(&TaskKey::from(&child)));
    assert!(!c.proc_has_running_descendent(&pk));
    let retained = c.table.processes[&pk].children.contains(&ck);
    println!("PROBE retained_removed_child={retained}");
    // This is a baseline reproduction, not the desired post-fix invariant.
    assert!(retained, "baseline did not reproduce the retained link");
}

#[test]
#[ignore = "long-running diagnostic benchmark"]
fn probe_process_churn() {
    let mut c = event_consumer();
    let parent = probe_task(100);
    let pk = ProcKey::from(&parent);
    probe_insert(&mut c, &parent, &TaskInfo::default());
    println!("CHURN count,links,processes,tasks,rss_kib,stage_ns_per_child,descendant_scan_ns");
    let mut previous = 0usize;
    for target in [1_000usize, 10_000, 100_000, 1_000_000] {
        let start = time::Instant::now();
        for n in previous..target {
            let child = probe_task(1000 + n as i32);
            probe_insert(&mut c, &child, &parent);
            probe_exit(&mut c, child, parent);
        }
        let stage_ns = start.elapsed().as_nanos() / (target - previous) as u128;
        assert_eq!(c.table.processes.len(), 1);
        assert_eq!(c.table.tasks.len(), 1);
        let start = time::Instant::now();
        for _ in 0..16 {
            assert!(!black_box(c.proc_has_running_descendent(black_box(&pk))));
        }
        let scan_ns = start.elapsed().as_nanos() / 16;
        println!(
            "CHURN {target},{},{},{},{},{stage_ns},{scan_ns}",
            c.table.processes[&pk].children.len(),
            c.table.processes.len(),
            c.table.tasks.len(),
            rss_kib()
        );
        previous = target;
    }
    let start = time::Instant::now();
    probe_exit(&mut c, parent, TaskInfo::default());
    println!("CHURN parent_exit_ns={}", start.elapsed().as_nanos());
    assert!(c.table.processes.is_empty());
    assert!(c.table.tasks.is_empty());
}

fn user_tables(mapped: bool) -> TaskAdditionalInfo {
    use kunai::util::account::{Groups, Users};
    use kunai_common::user_ns::IdExtent;

    let mut host_users = Users::new();
    host_users
        .extend_from_str("root:x:0:0::/root:/bin/sh\nuser:x:1000:1000::/home/user:/bin/sh")
        .unwrap();
    let mut host_groups = Groups::new();
    host_groups.extend_from_str("root:x:0:\nuser:x:1000:").unwrap();
    let host_users = Arc::new(host_users);
    let host_groups = Arc::new(host_groups);
    let (users, groups, user_ns) = if mapped {
        let mut users = Users::new();
        users.extend_from_str("root:x:0:0::/root:/bin/sh").unwrap();
        let mut groups = Groups::new();
        groups.extend_from_str("root:x:0:").unwrap();
        let mut map = IdMap {
            nr_extents: 1,
            ..Default::default()
        };
        map.extents[0] = IdExtent {
            first: 0,
            lower_first: 1000,
            count: 1,
        };
        (
            Arc::new(users),
            Arc::new(groups),
            Some(Arc::new(UserNs {
                inum: 1,
                uid_map: map,
                gid_map: map,
            })),
        )
    } else {
        (Arc::clone(&host_users), Arc::clone(&host_groups), None)
    };
    TaskAdditionalInfo {
        users: Some(users),
        groups: Some(groups),
        host_users: Some(host_users),
        host_groups: Some(host_groups),
        user_ns,
    }
}

fn sample_creds(mixed: bool) -> creds::Creds {
    let other = if mixed { 0 } else { 1000 };
    creds::Creds {
        uid: 1000,
        gid: 1000,
        euid: 1000,
        egid: 1000,
        suid: other,
        sgid: other,
        fsuid: 1000,
        fsgid: 1000,
        cap_effective: if mixed { 0xff } else { 0 },
        cap_permitted: if mixed { 0xff } else { 0 },
        cap_inheritable: 0,
    }
}

fn measure(case: &str, component: &str, mut work: impl FnMut()) {
    const N: usize = 50_000;
    for _ in 0..1000 {
        work();
    }
    let mut ns = [0.0; 7];
    for result in &mut ns {
        let start = time::Instant::now();
        for _ in 0..N {
            work();
        }
        *result = start.elapsed().as_nanos() as f64 / N as f64;
    }
    ns.sort_by(f64::total_cmp);
    println!("MATERIALISE {case},{component},{:.1},{:.1},{:.1}", ns[3], ns[0], ns[6]);
}

#[test]
#[ignore = "diagnostic microbenchmark"]
fn probe_credential_materialisation() {
    let mut c = event_consumer();
    let parent = probe_task(100);
    let task = probe_task(101);
    probe_insert(&mut c, &parent, &TaskInfo::default());
    probe_insert(&mut c, &task, &parent);

    println!("MATERIALISE case,component,median_ns,min_ns,max_ns");
    for mapped in [false, true] {
        for mixed in [false, true] {
            let case = match (mapped, mixed) {
                (false, false) => "host_equal",
                (false, true) => "host_mixed",
                (true, false) => "rootless_equal",
                (true, true) => "rootless_mixed",
            };
            let tables = user_tables(mapped);
            let creds = sample_creds(mixed);
            let mut info = StdEventInfo::from_bpf(
                bpf_events::EventInfo {
                    etype: Type::CommitCreds,
                    process: TaskInfo { creds, ..task },
                    parent: TaskInfo { creds, ..parent },
                    ..Default::default()
                },
                0,
            );
            info.additional.task = tables.clone();
            info.additional.parent = tables.clone();
            info.additional.host.name = "benchmark-host".into();
            let make_event = || {
                c.table.processes.commit_creds_event(
                    black_box(&info),
                    bpf_events::CommitCredsData { old: creds, new: creds },
                )
            };
            measure(case, "light_creds", || {
                black_box(Creds::from_bpf_and_additions(
                    black_box(creds),
                    black_box(&tables),
                    true,
                ));
            });
            measure(case, "full_creds", || {
                black_box(Creds::from_bpf_and_additions(
                    black_box(creds),
                    black_box(&tables),
                    false,
                ));
            });
            measure(case, "event_materialisation", || {
                black_box(make_event());
            });

            let event = make_event();
            let mut buf = Vec::with_capacity(4096);
            measure(case, "json_only", || {
                buf.clear();
                serde_json::to_writer(&mut buf, black_box(&event)).unwrap();
                black_box(buf.as_slice());
            });
            println!("MATERIALISE {case},json_bytes,{}", buf.len());
            measure(case, "materialise_and_json", || {
                let event = make_event();
                buf.clear();
                serde_json::to_writer(&mut buf, black_box(&event)).unwrap();
                black_box(buf.as_slice());
            });
        }
    }
}
