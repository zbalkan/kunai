//! End-to-end benchmark of kunai builds under an exec load, on a fork only.
//!
//! The same program runs in three roles:
//! - as `/init` of a test VM, it prepares the system, runs the plan found at
//!   `/plan.json`, prints one `BENCH {json}` line per run on the console and
//!   powers the VM off;
//! - as `bench-e2e run PLAN` on a host, as root, it runs the plan in a mount
//!   namespace of its own and prints the same lines;
//! - as `bench-e2e load ...`, `bench-e2e chain DEPTH` or `bench-e2e true`, it
//!   is the load the runs measure.
//!
//! Every run starts one kunai build, waits until it reports events, applies
//! the load of a scenario, and records what kunai did: events per type, lost
//! events, CPU time of its threads, where its reader waited, how late events
//! reached the output, and whether user names were right.

use std::{
    collections::BTreeMap,
    ffi::CString,
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// uid the load runs as, so that its events carry a name kunai resolves
const LOAD_UID: u32 = 1000;
/// longest time after an account file change before names must follow:
/// refresh interval plus reorder hold, with margin for slow test VMs
const NAME_CHANGE_GRACE: Duration = Duration::from_millis(500);
const OUT_FILE: &str = "/tmp/bench-kunai.json";
const DRAIN_QUIET: Duration = Duration::from_millis(500);
const DRAIN_TICK: Duration = Duration::from_millis(20);
const DRAIN_CAP: Duration = Duration::from_secs(60);
/// output written in one [DRAIN_TICK] below which kunai is not catching up:
/// events of other processes of the machine never stop
const DRAIN_NOISE_BYTES: u64 = 16 << 10;
const STOP_TIMEOUT: Duration = Duration::from_secs(60);
/// how long kunai's main thread must be idle before a load starts: it
/// attaches probes one by one, and events of the first ones come before the
/// last ones are attached
const SETTLE_QUIET: Duration = Duration::from_secs(1);
const SETTLE_CAP: Duration = Duration::from_secs(60);
/// how often kunai's memory is read during a run
const MEM_TICK: Duration = Duration::from_millis(200);
/// longest memory and CPU time series kept for a run
const SERIES_POINTS: u64 = 60;
/// connects of one operation of the `mixed` workload, besides its exec
const MIXED_CONNECTS: u32 = 9;
/// wake-up period of the load's workers at rates that need several
/// operations per wake-up, as sleeping between operations caps the rate
const BATCH_PERIOD: Duration = Duration::from_millis(2);
/// connects made on every CPU once kunai is idle: the kernel reports lost
/// samples only along with a later one of the same CPU
const SENTINELS: usize = 3;
const ERR_FILE: &str = "/tmp/bench-kunai.log";
const FIXTURES: &str = "/tmp/bench-fixtures";
/// where the `files` workload creates, renames and deletes its files
const FILES_DIR: &str = "/tmp/bench-fixtures/files";
/// where the `fresh` workload links the binary it runs
const FRESH_DIR: &str = "/tmp/bench-fixtures/fresh";
/// large copy of this program, linked anew for each run of the `fresh` workload
const FRESH_TEMPLATE: &str = "/tmp/bench-fixtures/fresh-template";
/// size of [FRESH_TEMPLATE], so that hashing it costs as much as a large binary
const FRESH_SIZE: u64 = 20 << 20;
/// distinct files mapped executable by the `burst` workload, none of which
/// kunai has hashed when a run starts, as kunai is restarted for every run
const BURST_DIR: &str = "/tmp/bench-fixtures/burst";
/// size of each [BURST_DIR] file, that of a mid-sized shared library
const BURST_FILE_SIZE: usize = 1 << 20;
/// destination of the `connect` workload; a UDP connect sends nothing
const CONNECT_DST: &str = "127.0.0.1:9";
/// argument of the spawns that check whether kunai is ready, which a canary
/// filter rule of every rule configuration prints
const READY_MARK: &str = "bench-e2e-ready";
/// argument of the latency probes, before their number; the canary rule
/// matches it as well
const PROBE_MARK: &str = "bench-e2e-ready-probe-";

#[derive(Debug, Clone, Deserialize)]
struct Build {
    label: String,
    path: PathBuf,
}

/// A kunai configuration to run every build with; none for kunai's defaults.
#[derive(Debug, Clone, Deserialize)]
struct RunConfig {
    label: String,
    path: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
struct Plan {
    builds: Vec<Build>,
    scenarios: Vec<String>,
    /// total spawns per second, 0 for as fast as possible
    rates: Vec<u64>,
    seconds: u64,
    reps: usize,
    workers: usize,
    kunai_cpus: Vec<usize>,
    load_cpus: Vec<usize>,
    /// CPUs of this program, so that output is stamped on arrival even when
    /// kunai and the load keep theirs busy; empty to leave it unpinned
    #[serde(default)]
    harness_cpus: Vec<usize>,
    ready_timeout_s: u64,
    /// processes spawned by each namespace of the churn scenario
    churn_spawns: u64,
    /// shuffles the builds of every repetition with this seed instead of
    /// alternating their order, to tell an effect of a run's position or of
    /// the build before it from one of the build itself
    #[serde(default)]
    shuffle_seed: Option<u64>,
    /// runs every combination once before repeating any, so that drift of
    /// the machine is not confounded with the rate
    #[serde(default)]
    rep_major: bool,
    /// period of the latency probes, see [spawn_prober]; 0 for none
    #[serde(default)]
    probe_ms: u64,
    /// what each spawn of the load does, see [Workload::parse]
    #[serde(default = "default_workloads")]
    workloads: Vec<String>,
    /// kunai configurations, for example with different rule sets
    #[serde(default = "default_configs")]
    configs: Vec<RunConfig>,
}

fn default_workloads() -> Vec<String> {
    vec!["spawn".into()]
}

fn default_configs() -> Vec<RunConfig> {
    vec![RunConfig {
        label: "default".into(),
        path: None,
    }]
}

/// What one spawn of the load does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Workload {
    /// `bench-e2e true`, switching to [LOAD_UID] before each exec
    Spawn,
    /// `bench-e2e true` from a load already running as [LOAD_UID]
    Exec,
    /// a chain of execs of the given depth, each process a child of the last
    Chain(u32),
    /// a file created, written, renamed and deleted, without exec
    Files,
    /// a new hard link of [FRESH_TEMPLATE] run once, so that every exec
    /// misses the hash cache
    Fresh,
    /// `spawn`, plus, halfway through the load, the given number of distinct
    /// [BURST_DIR] files mapped executable at once, as a package update or a
    /// new container image does
    Burst(u32),
    /// a UDP socket connected and closed, one `connect` event without exec,
    /// so that the load can outpace kunai
    Connect,
    /// one `exec` followed by [MIXED_CONNECTS] `connect`
    Mixed,
}

impl Workload {
    fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "spawn" => Ok(Self::Spawn),
            "exec" => Ok(Self::Exec),
            "files" => Ok(Self::Files),
            "fresh" => Ok(Self::Fresh),
            "connect" => Ok(Self::Connect),
            "mixed" => Ok(Self::Mixed),
            _ => {
                if let Some(d) = s.strip_prefix("chain:") {
                    Ok(Self::Chain(d.parse().context("chain depth")?))
                } else if let Some(n) = s.strip_prefix("burst:") {
                    Ok(Self::Burst(n.parse().context("burst files")?))
                } else {
                    bail!("unknown workload {s}")
                }
            }
        }
    }

    /// Processes one spawn starts, so that capture stays a ratio of execs.
    fn processes_per_spawn(self) -> u64 {
        match self {
            Self::Chain(depth) => u64::from(depth) + 1,
            Self::Files | Self::Connect => 0,
            Self::Spawn | Self::Exec | Self::Fresh | Self::Burst(_) | Self::Mixed => 1,
        }
    }

    /// Whether the load switches to [LOAD_UID] once, instead of before every
    /// exec, which would add three `commit_creds` events per process.
    fn runs_as_load_uid(self) -> bool {
        !matches!(self, Self::Spawn | Self::Burst(_))
    }

    /// Whether a spawn is an operation without a process, counted as `ops`.
    fn counts_ops(self) -> bool {
        matches!(self, Self::Files | Self::Connect)
    }
}

#[derive(Debug, Default, Serialize)]
struct RunResult {
    kernel: String,
    arch: String,
    build: String,
    scenario: String,
    workload: String,
    config: String,
    rate: u64,
    rep: usize,
    position: usize,
    /// build of the previous run of the same repetition
    after: Option<String>,
    error: Option<String>,
    ready_ms: u64,
    /// from readiness until kunai's main thread was done starting
    settle_ms: u64,
    spawned: u64,
    /// file operations of the `files` workload
    ops: u64,
    /// output once kunai has exited, which includes what it wrote after the
    /// drain window: total events and highest reported loss
    final_events_total: u64,
    final_events: BTreeMap<String, u64>,
    final_lost: u64,
    /// kunai's own counters in its last loss log line, which the reader logs
    /// when the kernel reports lost samples: samples read and lost
    kunai_read: u64,
    kunai_lost: u64,
    /// kernel-side event counts of that line (eBPF stats map, top five)
    kunai_top: String,
    /// other error lines of kunai's log, and a few distinct examples
    kunai_errors: u64,
    kunai_error_examples: Vec<String>,
    /// kunai exited on SIGINT within [STOP_TIMEOUT]
    stopped_cleanly: bool,
    /// files the `burst` workload mapped executable, and how long it took
    burst_files: u64,
    burst_ms: f64,
    load_ms: u64,
    events: BTreeMap<String, u64>,
    events_total: u64,
    /// execve events of the load's own processes, those running as [LOAD_UID]
    load_execve: u64,
    /// printed detections per rule
    detections: BTreeMap<String, u64>,
    /// highest cumulative counts of loss events
    lost: u64,
    read_at_loss: u64,
    /// CPU time of kunai's threads while the load ran
    cpu_ns: BTreeMap<String, u64>,
    /// the same until kunai had caught up: the work of the whole load, also
    /// when a build defers part of it
    cpu_ns_drained: BTreeMap<String, u64>,
    reader_wchan: BTreeMap<String, u64>,
    drain_ms: u64,
    /// the output never went quiet for [DRAIN_QUIET] within [DRAIN_CAP]
    drain_capped: bool,
    stop_ms: u64,
    delay_ms_p50: f64,
    delay_ms_p99: f64,
    delay_ms_max: f64,
    names_checked: u64,
    names_wrong: u64,
    wrong_examples: Vec<String>,
    /// hashes in the output once kunai has exited: mmap_exec events of the
    /// `burst` files, those whose sha256 is not that of the file, those with
    /// an error, and execve events of the load whose executable has an error
    burst_hashed: u64,
    burst_hash_wrong: u64,
    burst_hash_errors: u64,
    exec_hash_errors: u64,
    hash_error_examples: Vec<String>,
    /// kunai's peak resident memory (VmHWM) just before it is stopped, KiB
    kunai_vm_hwm_kb: u64,
    /// peak events and bytes held by the reader's pipe, from kunai's log
    /// (builds that log it)
    pipe_peak_events: u64,
    pipe_peak_bytes: u64,
    /// output of the whole run
    final_bytes: u64,
    /// execve events of the load in the whole output; under rules that
    /// detect every exec, the share of `spawned` that was detected
    final_load_execve: u64,
    final_detections: BTreeMap<String, u64>,
    /// peak memory up to readiness, which includes loading rules; above,
    /// `kunai_vm_hwm_kb` is reset once kunai is ready
    startup_hwm_kb: u64,
    /// resident memory when the load starts, highest seen, and at the end
    rss_start_kb: u64,
    rss_peak_kb: u64,
    rss_end_kb: u64,
    anon_start_kb: u64,
    anon_peak_kb: u64,
    anon_end_kb: u64,
    /// memory of the perf buffers, which RSS may not include
    vm_pin_kb: u64,
    vm_lck_kb: u64,
    /// `[ms, rss KiB, anonymous KiB, consumer CPU ms, reader CPU ms]`
    series: Vec<[u64; 5]>,
    /// probes started during the load, those found in the output, and the
    /// time from just before a probe starts to its execve being readable
    probes: u64,
    probes_seen: u64,
    probe_ms_p50: f64,
    probe_ms_p99: f64,
    probe_ms_max: f64,
    /// median time a probe took to run, the error bound of the delays above
    probe_run_ms_p50: f64,
    /// CPU time the hypervisor took from the machine during the load
    steal_pct: f64,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let res = match args.get(1).map(String::as_str) {
        Some("true") => return,
        Some("load") => load_main(&args[2..]),
        Some("chain") => chain_main(&args[2..]),
        Some("run") => args
            .get(2)
            .ok_or_else(|| anyhow!("usage: bench-e2e run PLAN"))
            .and_then(|p| host_main(Path::new(p))),
        _ if std::process::id() == 1 => {
            let res = vm_main();
            if let Err(e) = &res {
                println!("BENCH-FAILURE {e:#}");
            }
            let _ = std::io::stdout().flush();
            // SAFETY: as init, powering off is how the VM ends
            unsafe { libc::reboot(libc::LINUX_REBOOT_CMD_POWER_OFF) };
            res
        }
        _ => Err(anyhow!(
            "usage: bench-e2e run PLAN | load ... | chain DEPTH | true"
        )),
    };
    if let Err(e) = res {
        eprintln!("bench-e2e: {e:#}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------- system --

fn errno_result(ret: libc::c_int, what: &str) -> anyhow::Result<()> {
    if ret == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error()).context(what.to_string())
    }
}

fn mount(src: &str, target: &str, fstype: &str, flags: libc::c_ulong) -> anyhow::Result<()> {
    fs::create_dir_all(target).ok();
    let (s, t, f) = (
        CString::new(src)?,
        CString::new(target)?,
        CString::new(fstype)?,
    );
    // SAFETY: valid C strings, null data
    let ret = unsafe { libc::mount(s.as_ptr(), t.as_ptr(), f.as_ptr(), flags, std::ptr::null()) };
    errno_result(ret, &format!("mount {fstype} on {target}"))
}

fn bind(src: &str, target: &str) -> anyhow::Result<()> {
    mount(src, target, "none", libc::MS_BIND)
}

fn private_mount_ns() -> anyhow::Result<()> {
    // SAFETY: plain syscalls
    errno_result(
        unsafe { libc::unshare(libc::CLONE_NEWNS) },
        "unshare mount ns",
    )?;
    let root = CString::new("/")?;
    let ret = unsafe {
        libc::mount(
            std::ptr::null(),
            root.as_ptr(),
            std::ptr::null(),
            libc::MS_REC | libc::MS_PRIVATE,
            std::ptr::null(),
        )
    };
    errno_result(ret, "make mounts private")
}

fn pin(cpus: &[usize]) -> std::io::Result<()> {
    // SAFETY: zeroed cpu_set_t is a valid empty set
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    for &c in cpus {
        unsafe { libc::CPU_SET(c, &mut set) };
    }
    let ret = unsafe { libc::sched_setaffinity(0, std::mem::size_of_val(&set), &set) };
    if ret == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn kernel_release() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn mnt_ns_inum() -> anyhow::Result<u64> {
    let link = fs::read_link("/proc/self/ns/mnt")?;
    let s = link.to_string_lossy();
    s.trim_start_matches("mnt:[")
        .trim_end_matches(']')
        .parse()
        .context("mnt ns inode")
}

fn vm_main() -> anyhow::Result<()> {
    mount("none", "/proc", "proc", 0)?;
    mount("none", "/sys", "sysfs", 0)?;
    mount("none", "/sys/kernel/tracing", "tracefs", 0)?;
    mount("none", "/sys/kernel/security", "securityfs", 0)?;
    mount("none", "/sys/kernel/debug", "debugfs", 0).ok();
    mount("none", "/dev", "devtmpfs", 0)?;
    mount("none", "/tmp", "tmpfs", 0)?;
    let rl = libc::rlimit {
        rlim_cur: libc::RLIM_INFINITY,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: valid rlimit; old kernels charge bpf maps to locked memory
    errno_result(
        unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &rl) },
        "memlock",
    )?;
    fs::create_dir_all("/etc")?;
    fs::write("/etc/machine-id", "0123456789abcdef0123456789abcdef\n")?;
    fs::write("/etc/hostname", "bench\n")?;
    let plan = read_plan(Path::new("/plan.json"))?;
    println!(
        "BENCH-START kernel={} kvm={}",
        kernel_release(),
        Path::new("/dev/kvm").exists()
    );
    run_plan(&plan)
}

fn host_main(plan: &Path) -> anyhow::Result<()> {
    // SAFETY: plain syscall
    if unsafe { libc::geteuid() } != 0 {
        bail!("must run as root");
    }
    let plan = read_plan(plan)?;
    // account fixtures replace the host's, in our namespace only
    private_mount_ns()?;
    run_plan(&plan)
}

fn read_plan(path: &Path) -> anyhow::Result<Plan> {
    let plan: Plan = serde_json::from_slice(&fs::read(path)?).context("plan")?;
    if plan.builds.is_empty() || plan.reps == 0 || plan.workers == 0 {
        bail!("plan needs builds, reps and workers");
    }
    for w in &plan.workloads {
        Workload::parse(w)?;
    }
    Ok(plan)
}

// -------------------------------------------------------------- fixtures --

fn passwd(user: &str) -> String {
    format!("root:x:0:0:root:/root:/bin/sh\n{user}:x:{LOAD_UID}:{LOAD_UID}::/home/{user}:/bin/sh\n")
}

fn group(name: &str) -> String {
    format!("root:x:0:\n{name}:x:{LOAD_UID}:\n")
}

/// Account files of the namespace the plan runs in, bind-mounted so that a
/// rewrite in place shows through.
fn host_fixtures(user: &str) -> anyhow::Result<()> {
    fs::create_dir_all(FIXTURES)?;
    for (name, content) in [("passwd", passwd(user)), ("group", group(user))] {
        let fixture = format!("{FIXTURES}/host-{name}");
        fs::write(&fixture, content)?;
        let target = format!("/etc/{name}");
        if !Path::new(&target).exists() {
            fs::write(&target, "")?;
        }
        bind(&fixture, &target)?;
    }
    Ok(())
}

fn set_host_user(user: &str) -> anyhow::Result<()> {
    // in place, as the bind mount points to this inode
    fs::write(format!("{FIXTURES}/host-passwd"), passwd(user))?;
    Ok(())
}

/// Gives the calling process (already in a mount namespace of its own) the
/// account files of `user`.
fn ns_fixtures(tag: &str, user: &str) -> anyhow::Result<()> {
    for (name, content) in [("passwd", passwd(user)), ("group", group(user))] {
        let fixture = format!("{FIXTURES}/{tag}-{name}");
        fs::write(&fixture, content)?;
        bind(&fixture, &format!("/etc/{name}"))?;
    }
    Ok(())
}

// ------------------------------------------------------------------ plan --

fn run_plan(plan: &Plan) -> anyhow::Result<()> {
    if !plan.harness_cpus.is_empty() {
        pin(&plan.harness_cpus)?;
    }
    fs::create_dir_all(FIXTURES)?;
    // the load runs as LOAD_UID, which may not reach where we were started
    let exe = PathBuf::from(FIXTURES).join("bench-e2e");
    fs::copy(std::env::current_exe()?, &exe)?;
    fs::set_permissions(FIXTURES, fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
    workload_fixtures(&exe, &plan.workloads)?;
    host_fixtures("alice")?;
    let combos: Vec<(&RunConfig, &String, u64)> = plan
        .configs
        .iter()
        .flat_map(|c| {
            plan.workloads
                .iter()
                .flat_map(move |w| plan.rates.iter().map(move |&r| (c, w, r)))
        })
        .collect();
    let schedule: Vec<_> = if plan.rep_major {
        (0..plan.reps)
            .flat_map(|rep| combos.iter().map(move |&c| (c, rep)))
            .collect()
    } else {
        combos
            .iter()
            .flat_map(|&c| (0..plan.reps).map(move |rep| (c, rep)))
            .collect()
    };
    for scenario in &plan.scenarios {
        for &((config, workload, rate), rep) in &schedule {
            {
                let mut order: Vec<&Build> = plan.builds.iter().collect();
                if let Some(seed) = plan.shuffle_seed {
                    shuffle(&mut order, run_seed(seed, scenario, rate, rep));
                } else if !rep.is_multiple_of(2) {
                    // odd repetitions run in reverse, so that every build has
                    // the same mean position and linear drift favours none
                    order.reverse();
                }
                let mut after = None;
                for (position, build) in order.into_iter().enumerate() {
                    set_host_user("alice")?;
                    let mut r = RunResult {
                        kernel: kernel_release(),
                        arch: std::env::consts::ARCH.into(),
                        build: build.label.clone(),
                        scenario: scenario.clone(),
                        workload: workload.clone(),
                        config: config.label.clone(),
                        rate,
                        rep,
                        position,
                        after: after.replace(build.label.clone()),
                        ..Default::default()
                    };
                    if let Err(e) = run_one(plan, &exe, build, config, &mut r) {
                        r.error = Some(format!("{e:#}"));
                    }
                    println!("BENCH {}", serde_json::to_string(&r)?);
                    let _ = std::io::stdout().flush();
                }
            }
        }
    }
    println!("BENCH-DONE");
    Ok(())
}

/// Seed of one repetition, the same whichever scenarios a job runs.
fn run_seed(seed: u64, scenario: &str, rate: u64, rep: usize) -> u64 {
    scenario
        .bytes()
        .map(u64::from)
        .chain([rate, rep as u64])
        .fold(seed, |h, v| splitmix64(h ^ v))
}

fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Fisher-Yates shuffle driven by splitmix64, so that a plan's seed gives the
/// same orders on every machine without a dependency.
fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut state = seed;
    for i in (1..items.len()).rev() {
        state = splitmix64(state);
        let j = (state % (i as u64 + 1)) as usize;
        items.swap(i, j);
    }
}

// --------------------------------------------------------------- one run --

/// Event of the load, kept to check its user name once the run is over.
struct LoadEvent {
    utc_ns: u128,
    mnt: u64,
    user: String,
}

#[derive(Default)]
struct Tail {
    events: BTreeMap<String, u64>,
    detections: BTreeMap<String, u64>,
    total: u64,
    lost: u64,
    read_at_loss: u64,
    delays_ms: Vec<f64>,
    load_events: Vec<LoadEvent>,
    bytes: u64,
    /// when the execve of each latency probe became readable
    probes: BTreeMap<u64, u128>,
}

fn parse_utc_ns(s: &str) -> Option<u128> {
    let t = chrono::DateTime::parse_from_rfc3339(s).ok()?;
    Some(t.timestamp_nanos_opt()? as u128)
}

impl Tail {
    fn line(&mut self, line: &str, arrival_ns: u128) {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            self.value(&v, arrival_ns);
        }
    }

    fn value(&mut self, v: &Value, arrival_ns: u128) {
        let info = &v["info"];
        let name = info["event"]["name"].as_str().unwrap_or("?").to_string();
        self.total += 1;
        if name == "event_loss" {
            self.lost = self.lost.max(v["data"]["lost"].as_u64().unwrap_or(0));
            self.read_at_loss = self
                .read_at_loss
                .max(v["data"]["read"].as_u64().unwrap_or(0));
        }
        let utc_ns = info["utc_time"].as_str().and_then(parse_utc_ns);
        if let Some(t) = utc_ns
            && arrival_ns > t
        {
            self.delays_ms.push((arrival_ns - t) as f64 / 1e6);
        }
        if name == "execve"
            && let Some(seq) = v["data"]["command_line"].as_str().and_then(probe_seq)
        {
            self.probes.entry(seq).or_insert(arrival_ns);
        }
        let creds = &info["task"]["creds"]["effective"];
        if name == "execve" && creds["uid"].as_u64() == Some(LOAD_UID as u64) {
            self.load_events.push(LoadEvent {
                utc_ns: utc_ns.unwrap_or(0),
                mnt: info["task"]["namespaces"]["mnt"].as_u64().unwrap_or(0),
                // the name in the task's own user namespace, when it has one
                user: creds["namespace"]["user"]
                    .as_str()
                    .or_else(|| creds["user"].as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
        if let Some(rules) = v["detection"]["rules"].as_array() {
            for rule in rules.iter().filter_map(Value::as_str) {
                *self.detections.entry(rule.to_string()).or_default() += 1;
            }
        }
        *self.events.entry(name).or_default() += 1;
    }
}

/// Follows the output file of kunai and records when each chunk of it
/// became readable. Lines are parsed only once the run is over, see
/// [parse_output], so that following the file stays cheap however many
/// events kunai writes.
fn spawn_tailer(stop: Arc<AtomicBool>) -> thread::JoinHandle<anyhow::Result<Vec<(u64, u128)>>> {
    thread::spawn(move || {
        // (end offset of a chunk, when it was read)
        let mut arrivals = vec![];
        let mut file = fs::File::open(OUT_FILE)?;
        let mut buf = vec![0u8; 1 << 16];
        let mut offset = 0u64;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(2));
                continue;
            }
            offset += n as u64;
            arrivals.push((offset, now_ns()));
        }
        Ok(arrivals)
    })
}

/// Parses the output file, giving each line the time the chunk holding its
/// end was read.
fn parse_output(arrivals: &[(u64, u128)]) -> anyhow::Result<Tail> {
    let mut tail = Tail::default();
    let mut reader = BufReader::new(fs::File::open(OUT_FILE)?);
    let mut line = String::new();
    let (mut offset, mut chunk) = (0u64, 0usize);
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 || !line.ends_with('\n') {
            break;
        }
        offset += n as u64;
        while chunk < arrivals.len() && arrivals[chunk].0 < offset {
            chunk += 1;
        }
        // lines written after the tailer stopped have no arrival time
        let Some(&(_, arrival)) = arrivals.get(chunk) else {
            break;
        };
        tail.bytes = offset;
        tail.line(line.trim_end(), arrival);
    }
    Ok(tail)
}

fn threads(pid: u32) -> Vec<(u32, String)> {
    let Ok(dir) = fs::read_dir(format!("/proc/{pid}/task")) else {
        return vec![];
    };
    dir.filter_map(|e| {
        let tid: u32 = e.ok()?.file_name().to_str()?.parse().ok()?;
        let comm = fs::read_to_string(format!("/proc/{pid}/task/{tid}/comm")).ok()?;
        Some((tid, comm.trim().to_string()))
    })
    .collect()
}

/// CPU time of every thread of `pid`, by thread name.
fn thread_cpu_ns(pid: u32) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for (tid, comm) in threads(pid) {
        let ns = fs::read_to_string(format!("/proc/{pid}/task/{tid}/schedstat"))
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0);
        *out.entry(comm).or_default() += ns;
    }
    out
}

/// Memory of a process, in KiB.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Memory {
    rss: u64,
    anon: u64,
    hwm: u64,
    pinned: u64,
    locked: u64,
}

impl Memory {
    fn read(pid: u32) -> Self {
        Self::parse(&fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default())
    }

    fn parse(status: &str) -> Self {
        let mut m = Self::default();
        for line in status.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let field = match key {
                "VmRSS" => &mut m.rss,
                "RssAnon" => &mut m.anon,
                "VmHWM" => &mut m.hwm,
                "VmPin" => &mut m.pinned,
                "VmLck" => &mut m.locked,
                _ => continue,
            };
            *field = value
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
        m
    }
}

/// Stolen and total CPU ticks of the machine.
fn steal_ticks() -> (u64, u64) {
    let stat = fs::read_to_string("/proc/stat").unwrap_or_default();
    let ticks: Vec<u64> = stat
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .skip(1)
        // guest time is already part of user time
        .take(8)
        .filter_map(|v| v.parse().ok())
        .collect();
    (ticks.get(7).copied().unwrap_or(0), ticks.iter().sum())
}

/// Makes a few events on every CPU, so that the kernel reports the samples
/// it lost there, which it otherwise does only when a later event comes.
fn sentinels() {
    // SAFETY: plain syscall
    let cpus = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_CONF) }.max(1) as usize;
    let made = thread::spawn(move || {
        for cpu in 0..cpus {
            // pins this thread only
            if pin(&[cpu]).is_err() {
                continue;
            }
            for _ in 0..SENTINELS {
                let _ = connect_once();
            }
        }
    });
    let _ = made.join();
    thread::sleep(DRAIN_QUIET);
}

/// Sequence number in the command line of a latency probe.
fn probe_seq(command_line: &str) -> Option<u64> {
    let (_, seq) = command_line.rsplit_once(PROBE_MARK)?;
    seq.trim().parse().ok()
}

/// Starts a numbered process every `period` until stopped, and returns when
/// each was started and had ended. The timestamp of kunai's events is taken
/// when they are processed, so it cannot tell how late they are.
fn spawn_prober(
    exe: &Path,
    period: Duration,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<Vec<(u128, u128)>> {
    let exe = exe.to_path_buf();
    thread::spawn(move || {
        let mut sent = vec![];
        while !period.is_zero() && !stop.load(Ordering::Relaxed) {
            let start = now_ns();
            let mark = format!("{PROBE_MARK}{}", sent.len());
            Command::new(&exe).args(["true", &mark]).status().ok();
            sent.push((start, now_ns()));
            thread::sleep(period);
        }
        sent
    })
}

fn wait_ready(exe: &Path, timeout: Duration) -> anyhow::Result<Duration> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        // a spawn makes events once the probes are attached
        Command::new(exe).args(["true", READY_MARK]).status().ok();
        if fs::metadata(OUT_FILE).map(|m| m.len()).unwrap_or(0) > 0 {
            // let start-up events go through before measuring
            thread::sleep(Duration::from_secs(1));
            return Ok(start.elapsed());
        }
        thread::sleep(Duration::from_millis(200));
    }
    bail!("kunai produced no event within {timeout:?}, see {ERR_FILE}")
}

/// Waits until the main thread of `pid` has been idle for [SETTLE_QUIET].
fn wait_settled(pid: u32) -> anyhow::Result<Duration> {
    let cpu_ns = || -> u64 {
        fs::read_to_string(format!("/proc/{pid}/task/{pid}/schedstat"))
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse().ok())
            .unwrap_or(0)
    };
    let start = Instant::now();
    let (mut last_busy, mut cpu) = (start, cpu_ns());
    while last_busy.elapsed() < SETTLE_QUIET {
        if start.elapsed() > SETTLE_CAP {
            bail!("kunai still starting after {SETTLE_CAP:?}");
        }
        thread::sleep(DRAIN_TICK);
        let now = cpu_ns();
        // attaching waits on the kernel between bursts of work
        if now.saturating_sub(cpu) > DRAIN_TICK.as_nanos() as u64 / 100 {
            last_busy = Instant::now();
        }
        cpu = now;
    }
    Ok(last_busy - start)
}

/// Stops kunai with SIGINT, killing it after [STOP_TIMEOUT]; true if it
/// exited by itself.
fn stop_kunai(child: &mut Child) -> bool {
    // SAFETY: plain syscall to our child
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let deadline = Instant::now() + STOP_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// Counts the whole output once kunai has exited.
fn final_output(r: &mut RunResult) {
    let Ok(f) = fs::File::open(OUT_FILE) else {
        return;
    };
    let mut t = Tail::default();
    r.final_bytes = f.metadata().map_or(0, |m| m.len());
    // each line is parsed once, for the counts and for the hashes
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            t.value(&v, 0);
            check_hash(&v, r);
        }
    }
    r.final_events_total = t.total;
    r.final_events = t.events;
    r.final_lost = t.lost;
    r.final_load_execve = t.load_events.len() as u64;
    r.final_detections = t.detections;
    r.probes_seen = t.probes.len() as u64;
}

/// Checks the hash kunai reported if `v` is about a file of the `burst`
/// workload, against that of its content, or about the load's executable.
fn check_hash(v: &Value, r: &mut RunResult) {
    let note = |r: &mut RunResult, e: String| {
        if r.hash_error_examples.len() < 5 && !r.hash_error_examples.contains(&e) {
            r.hash_error_examples.push(e);
        }
    };
    let name = v["info"]["event"]["name"].as_str().unwrap_or("");
    let file = match name {
        "mmap_exec" => &v["data"]["mapped"],
        "execve"
            if v["info"]["task"]["creds"]["effective"]["uid"].as_u64() == Some(LOAD_UID as u64) =>
        {
            &v["data"]["exe"]
        }
        _ => return,
    };
    let path = file["path"].as_str().unwrap_or("");
    let error = file["error"].as_str();
    if name == "execve" {
        if let Some(e) = error {
            r.exec_hash_errors += 1;
            note(r, format!("execve {path}: {e}"));
        }
        return;
    }
    let Some(i) = path
        .strip_prefix(BURST_DIR)
        .and_then(|p| p.strip_prefix("/lib"))
        .and_then(|p| p.strip_suffix(".so"))
        .and_then(|p| p.parse::<u32>().ok())
    else {
        return;
    };
    r.burst_hashed += 1;
    if let Some(e) = error {
        r.burst_hash_errors += 1;
        note(r, format!("mmap_exec {path}: {e}"));
    } else if file["sha256"].as_str() != Some(burst_sha256(i).as_str()) {
        r.burst_hash_wrong += 1;
        note(r, format!("mmap_exec {path}: wrong sha256"));
    }
}

/// sha256 of [BURST_DIR] file `i`, from the content [burst_fixtures] gives it
fn burst_sha256(i: u32) -> String {
    use sha2::{Digest, Sha256};
    static CACHE: Mutex<BTreeMap<u32, String>> = Mutex::new(BTreeMap::new());
    let mut cache = CACHE.lock().unwrap();
    cache
        .entry(i)
        .or_insert_with(|| hex::encode(Sha256::digest(burst_content(i))))
        .clone()
}

fn burst_content(i: u32) -> Vec<u8> {
    let mut buf = vec![0u8; BURST_FILE_SIZE];
    let mut x = u64::from(i) ^ 0x6b75_6e61_6900_0000;
    for chunk in buf.chunks_mut(8) {
        x = splitmix64(x);
        chunk.copy_from_slice(&x.to_le_bytes()[..chunk.len()]);
    }
    buf
}

/// Value of `key=` in a log line, up to the next space.
fn log_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(key)? + key.len();
    line[start..].split_whitespace().next()
}

/// Reads kunai's last loss counters and its other errors from its log.
fn kunai_log(log: &str, r: &mut RunResult) {
    const LOSS: &str = "some events have been lost";
    const HINTS: &str = "most frequent events: ";
    for line in log.lines() {
        if line.contains("reader pipe peak:") {
            r.pipe_peak_events = log_field(line, "events=")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            r.pipe_peak_bytes = log_field(line, "bytes=")
                .and_then(|v| v.trim_end_matches(',').parse().ok())
                .unwrap_or(0);
        } else if line.contains(LOSS) {
            r.kunai_read = log_field(line, " read=")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            r.kunai_lost = log_field(line, " lost=")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            if let Some(i) = line.find(HINTS) {
                r.kunai_top = line[i + HINTS.len()..].trim().to_string();
            }
        } else if line.contains("ERROR") || line.contains("WARN") {
            r.kunai_errors += 1;
            // timestamps differ; keep what follows the level
            let msg = line
                .split_once(']')
                .map_or(line, |(_, m)| m)
                .trim()
                .chars()
                .take(160)
                .collect::<String>();
            if r.kunai_error_examples.len() < 5 && !r.kunai_error_examples.contains(&msg) {
                r.kunai_error_examples.push(msg);
            }
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i]
}

fn run_one(
    plan: &Plan,
    exe: &Path,
    build: &Build,
    config: &RunConfig,
    r: &mut RunResult,
) -> anyhow::Result<()> {
    let _ = fs::remove_file(OUT_FILE);
    let out = fs::File::create(OUT_FILE)?;
    let err = fs::File::create(ERR_FILE)?;
    let kunai_cpus = plan.kunai_cpus.clone();
    let mut kunai = Command::new(&build.path);
    kunai.arg("run").stdout(out).stderr(err);
    if let Some(path) = &config.path {
        kunai.arg("-c").arg(path);
    }
    // SAFETY: only async-signal-safe work between fork and exec
    unsafe { kunai.pre_exec(move || pin(&kunai_cpus)) };
    let mut kunai = kunai.spawn().context("starting kunai")?;
    let pid = kunai.id();

    let res = measure(plan, exe, pid, r);
    r.kunai_vm_hwm_kb = Memory::read(pid).hwm;
    sentinels();
    let stopping = Instant::now();
    if r.drain_capped {
        // it would need minutes to write what is left
        let _ = kunai.kill();
        let _ = kunai.wait();
    } else {
        r.stopped_cleanly = stop_kunai(&mut kunai);
    }
    r.stop_ms = stopping.elapsed().as_millis() as u64;
    final_output(r);
    let log = fs::read_to_string(ERR_FILE).unwrap_or_default();
    kunai_log(&log, r);
    if res.is_err() {
        let tail: Vec<&str> = log.lines().rev().take(5).collect();
        println!("BENCH-LOG {} {:?}", build.label, tail);
    }
    let _ = fs::remove_file(OUT_FILE);
    res
}

fn measure(plan: &Plan, exe: &Path, pid: u32, r: &mut RunResult) -> anyhow::Result<()> {
    r.ready_ms = wait_ready(exe, Duration::from_secs(plan.ready_timeout_s))?.as_millis() as u64;

    r.settle_ms = wait_settled(pid)?.as_millis() as u64;

    let stop_tail = Arc::new(AtomicBool::new(false));
    let tailer = spawn_tailer(Arc::clone(&stop_tail));

    r.startup_hwm_kb = Memory::read(pid).hwm;
    // resets VmHWM, so that it covers the run and not the start
    fs::write(format!("/proc/{pid}/clear_refs"), "5").context("resetting VmHWM")?;

    // memory, sampled until kunai has caught up
    let stop_memory = Arc::new(AtomicBool::new(false));
    let memory = {
        let stop = Arc::clone(&stop_memory);
        // a point per second, fewer for long runs
        let step = Duration::from_secs((plan.seconds / SERIES_POINTS).max(1));
        thread::spawn(move || {
            let start = Instant::now();
            let base = thread_cpu_ns(pid);
            let mut samples = vec![];
            let mut series: Vec<[u64; 5]> = vec![];
            while !stop.load(Ordering::Relaxed) {
                let m = Memory::read(pid);
                samples.push(m);
                if start.elapsed() >= step * series.len() as u32 {
                    let cpu = thread_cpu_ns(pid);
                    let ms = |name: &str| {
                        let ns = |c: &BTreeMap<String, u64>| c.get(name).copied().unwrap_or(0);
                        ns(&cpu).saturating_sub(ns(&base)) / 1_000_000
                    };
                    series.push([
                        start.elapsed().as_millis() as u64,
                        m.rss,
                        m.anon,
                        ms("kunai-consumer"),
                        ms("kunai-reader"),
                    ]);
                }
                thread::sleep(MEM_TICK);
            }
            (samples, series)
        })
    };

    // where the reader thread waits, sampled while the load runs
    let stop_sampling = Arc::new(AtomicBool::new(false));
    let wchan = Arc::new(Mutex::new(BTreeMap::<String, u64>::new()));
    let sampler = {
        let (stop, wchan) = (Arc::clone(&stop_sampling), Arc::clone(&wchan));
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for (tid, comm) in threads(pid) {
                    if comm == "kunai-reader" {
                        let w = fs::read_to_string(format!("/proc/{pid}/task/{tid}/wchan"))
                            .unwrap_or_default();
                        let w = if w.is_empty() || w == "0" {
                            "running".into()
                        } else {
                            w
                        };
                        if let Ok(mut m) = wchan.lock() {
                            *m.entry(w).or_default() += 1;
                        }
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
        })
    };

    let stop_probes = Arc::new(AtomicBool::new(false));
    let prober = spawn_prober(
        exe,
        Duration::from_millis(plan.probe_ms),
        Arc::clone(&stop_probes),
    );
    let steal_before = steal_ticks();
    let cpu_before = thread_cpu_ns(pid);
    let load_start = Instant::now();
    let mut load = Command::new(exe);
    load.arg("load")
        .args([&r.scenario, &r.workload])
        .args([&r.rate.to_string(), &plan.seconds.to_string()])
        .args([&plan.workers.to_string(), &plan.churn_spawns.to_string()])
        .arg(cpu_list(&plan.load_cpus))
        .stdout(Stdio::piped());
    let mut load = load.spawn().context("starting load")?;

    let mut change_ns = None;
    if r.scenario == "account" {
        thread::sleep(Duration::from_secs(plan.seconds) / 2);
        set_host_user("bob")?;
        change_ns = Some(now_ns());
    }
    let mut load_out = String::new();
    if let Some(mut o) = load.stdout.take() {
        o.read_to_string(&mut load_out)?;
    }
    let status = load.wait()?;
    r.load_ms = load_start.elapsed().as_millis() as u64;
    let cpu_after = thread_cpu_ns(pid);
    let steal_after = steal_ticks();
    r.steal_pct = 100.0 * steal_after.0.saturating_sub(steal_before.0) as f64
        / steal_after.1.saturating_sub(steal_before.1).max(1) as f64;
    stop_probes.store(true, Ordering::Relaxed);
    let probes = prober.join().map_err(|_| anyhow!("prober panicked"))?;
    stop_sampling.store(true, Ordering::Relaxed);
    let _ = sampler.join();
    if !status.success() {
        bail!("load failed: {load_out}");
    }

    // drained once the output stops growing and kunai's reader, consumer and
    // hash workers stop working for a while: a consumer hashing a burst writes
    // nothing for seconds, and one whose reader is copying large perf buffers
    // may wait for it. Other processes of the machine keep the output
    // from ever stopping completely, hence the cap.
    let busy_ns = |pid| -> u64 {
        thread_cpu_ns(pid)
            .iter()
            .filter(|(k, _)| {
                matches!(
                    k.as_str(),
                    "kunai-reader" | "kunai-consumer" | "kunai-hasher"
                )
            })
            .map(|(_, v)| v)
            .sum()
    };
    let drain_start = Instant::now();
    let mut last = (fs::metadata(OUT_FILE)?.len(), Instant::now());
    let mut cpu = busy_ns(pid);
    while last.1.elapsed() < DRAIN_QUIET && drain_start.elapsed() < DRAIN_CAP {
        thread::sleep(DRAIN_TICK);
        let len = fs::metadata(OUT_FILE)?.len();
        let now_cpu = busy_ns(pid);
        // busy for more than a tenth of the tick: still catching up
        let working = now_cpu.saturating_sub(cpu) > DRAIN_TICK.as_nanos() as u64 / 10;
        cpu = now_cpu;
        if len.saturating_sub(last.0) > DRAIN_NOISE_BYTES || working {
            last.1 = Instant::now();
        }
        last.0 = len;
    }
    r.drain_ms = last.1.saturating_duration_since(drain_start).as_millis() as u64;
    r.drain_capped = drain_start.elapsed() >= DRAIN_CAP;

    let cpu_drained = thread_cpu_ns(pid);
    stop_memory.store(true, Ordering::Relaxed);
    let (samples, series) = memory
        .join()
        .map_err(|_| anyhow!("memory sampler panicked"))?;
    set_memory(r, &samples);
    r.series = series;

    stop_tail.store(true, Ordering::Relaxed);
    let arrivals = tailer.join().map_err(|_| anyhow!("tailer panicked"))??;
    let tail = parse_output(&arrivals)?;

    let timeline = parse_load_output(&load_out, r)?;
    let since_start = |cpu: &BTreeMap<String, u64>| {
        cpu.iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.saturating_sub(*cpu_before.get(k).unwrap_or(&0)),
                )
            })
            .collect()
    };
    r.cpu_ns = since_start(&cpu_after);
    r.cpu_ns_drained = since_start(&cpu_drained);
    set_probes(r, &probes, &tail.probes);
    r.reader_wchan = wchan.lock().map(|m| m.clone()).unwrap_or_default();
    r.events = tail.events;
    r.detections = tail.detections;
    r.events_total = tail.total;
    r.load_execve = tail.load_events.len() as u64;
    r.lost = tail.lost;
    r.read_at_loss = tail.read_at_loss;
    let mut d = tail.delays_ms;
    d.sort_by(f64::total_cmp);
    r.delay_ms_p50 = percentile(&d, 0.5);
    r.delay_ms_p99 = percentile(&d, 0.99);
    r.delay_ms_max = d.last().copied().unwrap_or(0.0);
    check_names(r, &tail.load_events, &timeline, change_ns);
    Ok(())
}

fn set_memory(r: &mut RunResult, samples: &[Memory]) {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return;
    };
    let max = |f: fn(&Memory) -> u64| samples.iter().map(f).max().unwrap_or(0);
    (r.rss_start_kb, r.anon_start_kb) = (first.rss, first.anon);
    (r.rss_end_kb, r.anon_end_kb) = (last.rss, last.anon);
    r.rss_peak_kb = max(|m| m.rss);
    r.anon_peak_kb = max(|m| m.anon);
    r.vm_pin_kb = max(|m| m.pinned);
    r.vm_lck_kb = max(|m| m.locked);
}

fn set_probes(r: &mut RunResult, sent: &[(u128, u128)], seen: &BTreeMap<u64, u128>) {
    let ms = |from: u128, to: u128| to.saturating_sub(from) as f64 / 1e6;
    let mut delays: Vec<f64> = seen
        .iter()
        .filter_map(|(&seq, &arrival)| Some(ms(sent.get(seq as usize)?.0, arrival)))
        .collect();
    delays.sort_by(f64::total_cmp);
    let mut runs: Vec<f64> = sent.iter().map(|&(from, to)| ms(from, to)).collect();
    runs.sort_by(f64::total_cmp);
    r.probes = sent.len() as u64;
    r.probe_ms_p50 = percentile(&delays, 0.5);
    r.probe_ms_p99 = percentile(&delays, 0.99);
    r.probe_ms_max = delays.last().copied().unwrap_or(0.0);
    r.probe_run_ms_p50 = percentile(&runs, 0.5);
}

/// Expected names: one per namespace the load ran in, over a time window.
struct NsWindow {
    mnt: u64,
    user: String,
    start_ns: u128,
    end_ns: u128,
}

fn parse_load_output(out: &str, r: &mut RunResult) -> anyhow::Result<Vec<NsWindow>> {
    let mut windows = vec![];
    for line in out.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        match f.as_slice() {
            ["spawned", n] => r.spawned = n.parse()?,
            ["ops", n] => r.ops = n.parse()?,
            ["burst", n, from, to] => {
                r.burst_files = n.parse()?;
                let (from, to): (u128, u128) = (from.parse()?, to.parse()?);
                r.burst_ms = to.saturating_sub(from) as f64 / 1e6;
            }
            ["ns", mnt, user, start, end] => windows.push(NsWindow {
                mnt: mnt.parse()?,
                user: user.to_string(),
                start_ns: start.parse()?,
                end_ns: end.parse()?,
            }),
            _ => {}
        }
    }
    Ok(windows)
}

fn check_names(r: &mut RunResult, events: &[LoadEvent], ns: &[NsWindow], change_ns: Option<u128>) {
    for e in events {
        let expected = match (r.scenario.as_str(), change_ns) {
            // events before the change may be resolved after it, on any build
            ("account", Some(c)) if e.utc_ns < c => continue,
            ("account", Some(c)) if e.utc_ns < c + NAME_CHANGE_GRACE.as_nanos() => continue,
            ("account", Some(_)) => "bob",
            _ => match ns
                .iter()
                .find(|w| w.mnt == e.mnt && e.utc_ns >= w.start_ns && e.utc_ns <= w.end_ns)
            {
                Some(w) => w.user.as_str(),
                None => continue,
            },
        };
        r.names_checked += 1;
        if e.user != expected {
            r.names_wrong += 1;
            if r.wrong_examples.len() < 5 {
                r.wrong_examples
                    .push(format!("mnt={} got={} want={expected}", e.mnt, e.user));
            }
        }
    }
}

fn cpu_list(cpus: &[usize]) -> String {
    cpus.iter()
        .map(|c| c.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

// ------------------------------------------------------------------ load --

/// `load SCENARIO WORKLOAD RATE SECONDS WORKERS CHURN_SPAWNS CPUS`
///
/// Runs WORKLOAD (see [Workload]) as [LOAD_UID] at RATE spawns per second in
/// total (0: as fast as possible) for SECONDS. Prints `spawned N` (processes
/// started), `ops N` for file operations and, for each mount namespace used,
/// `ns MNT USER START_NS END_NS`.
fn load_main(args: &[String]) -> anyhow::Result<()> {
    if args.first().map(String::as_str) == Some("ns-gen") {
        return ns_gen(&args[1..]);
    }
    let [
        scenario,
        workload,
        rate,
        seconds,
        workers,
        churn_spawns,
        cpus,
    ] = args
    else {
        bail!("usage: load SCENARIO WORKLOAD RATE SECONDS WORKERS CHURN_SPAWNS CPUS");
    };
    let wl = Workload::parse(workload)?;
    let rate: u64 = rate.parse()?;
    let seconds: u64 = seconds.parse()?;
    let workers: u64 = workers.parse()?;
    let churn_spawns: u64 = churn_spawns.parse()?;
    let cpus: Vec<usize> = cpus.split(',').map(str::parse).collect::<Result<_, _>>()?;
    pin(&cpus)?;
    let exe = std::env::current_exe()?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let interval = (rate > 0).then(|| Duration::from_secs_f64(workers as f64 / rate as f64));
    let interval_ns = interval.map_or(0, |i| i.as_nanos()).to_string();

    match scenario.as_str() {
        "host" | "account" => {
            if wl.runs_as_load_uid() {
                drop_to_load_uid()?;
            }
            let start = now_ns();
            let burst = match wl {
                Workload::Burst(files) => {
                    let half = Duration::from_secs(seconds) / 2;
                    Some(thread::spawn(
                        move || -> anyhow::Result<(u128, u64, u128)> {
                            thread::sleep(half);
                            let from = now_ns();
                            let n = burst_once(files)?;
                            Ok((from, n, now_ns()))
                        },
                    ))
                }
                _ => None,
            };
            let n = spawn_workers(&exe, wl, workers, interval, deadline, u64::MAX)?;
            if let Some(b) = burst {
                let (from, mapped, to) = b.join().map_err(|_| anyhow!("burst panicked"))??;
                println!("burst {mapped} {from} {to}");
            }
            println!("ns {} alice {start} {}", mnt_ns_inum()?, now_ns());
            print_counts(wl, n);
        }
        "container" => {
            let out = in_user_ns(
                &exe,
                &[
                    "container",
                    "carol",
                    workload,
                    &interval_ns,
                    &workers.to_string(),
                    &u64::MAX.to_string(),
                    &deadline_ns(deadline).to_string(),
                ],
            )?;
            print!("{out}");
        }
        "churn" => {
            // short-lived namespaces with alternating account files; a
            // namespace inode number may be reused by a later one
            let mut total = (0, 0);
            let mut generation = 0u64;
            while Instant::now() < deadline {
                let user = if generation.is_multiple_of(2) {
                    "dave"
                } else {
                    "erin"
                };
                let out = in_user_ns(
                    &exe,
                    &[
                        &format!("churn-{generation}"),
                        user,
                        workload,
                        &interval_ns,
                        &workers.to_string(),
                        &churn_spawns.to_string(),
                        &deadline_ns(deadline).to_string(),
                    ],
                )?;
                for line in out.lines() {
                    if let Some(n) = line.strip_prefix("spawned ") {
                        total.0 += n.parse::<u64>()?;
                    } else if let Some(n) = line.strip_prefix("ops ") {
                        total.1 += n.parse::<u64>()?;
                    } else {
                        println!("{line}");
                    }
                }
                generation += 1;
            }
            println!("spawned {}", total.0);
            println!("ops {}", total.1);
        }
        _ => bail!("unknown scenario {scenario}"),
    }
    Ok(())
}

fn print_counts(wl: Workload, spawns: u64) {
    println!("spawned {}", spawns * wl.processes_per_spawn());
    let ops = if wl.counts_ops() { spawns } else { 0 };
    println!("ops {ops}");
}

/// Makes the load run as [LOAD_UID] itself, so that the processes it starts
/// need no credential change and produce one `commit_creds` each, at exec.
fn drop_to_load_uid() -> anyhow::Result<()> {
    // SAFETY: plain syscalls; called before the load starts any thread, and
    // musl applies credential changes to every thread of the process anyway
    errno_result(unsafe { libc::setgroups(0, std::ptr::null()) }, "setgroups")?;
    errno_result(unsafe { libc::setgid(LOAD_UID) }, "setgid")?;
    errno_result(unsafe { libc::setuid(LOAD_UID) }, "setuid")
}

/// Directories and the large binary of the `files` and `fresh` workloads,
/// owned or writable by [LOAD_UID], which runs them.
fn workload_fixtures(exe: &Path, workloads: &[String]) -> anyhow::Result<()> {
    for dir in [FILES_DIR, FRESH_DIR] {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o1777))?;
    }
    fs::copy(exe, FRESH_TEMPLATE)?;
    // the zeros past the end of the program are never mapped, yet hashed
    fs::OpenOptions::new()
        .write(true)
        .open(FRESH_TEMPLATE)?
        .set_len(FRESH_SIZE)?;
    fs::set_permissions(FRESH_TEMPLATE, fs::Permissions::from_mode(0o755))?;
    // the load may hard link it only as its owner, see fs.protected_hardlinks
    std::os::unix::fs::chown(FRESH_TEMPLATE, Some(LOAD_UID), Some(LOAD_UID))?;
    let burst = workloads
        .iter()
        .filter_map(|w| match Workload::parse(w) {
            Ok(Workload::Burst(n)) => Some(n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    burst_fixtures(burst)
}

/// Writes `n` distinct [BURST_DIR] files, each with its own content, so that
/// no two share a hash or an inode.
fn burst_fixtures(n: u32) -> anyhow::Result<()> {
    fs::create_dir_all(BURST_DIR)?;
    fs::set_permissions(BURST_DIR, fs::Permissions::from_mode(0o755))?;
    for i in 0..n {
        let path = burst_path(i);
        if fs::metadata(&path).is_ok_and(|m| m.len() == BURST_FILE_SIZE as u64) {
            continue;
        }
        fs::write(&path, burst_content(i))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

fn burst_path(i: u32) -> PathBuf {
    Path::new(BURST_DIR).join(format!("lib{i:04}.so"))
}

/// Maps the first `n` [BURST_DIR] files executable, one after the other,
/// and returns how many were mapped.
fn burst_once(n: u32) -> anyhow::Result<u64> {
    use std::os::fd::AsRawFd;
    let mut mapped = 0;
    for i in 0..n {
        let file = fs::File::open(burst_path(i))?;
        // SAFETY: a fresh private read-only mapping of a file we keep open,
        // unmapped before the file is closed and never accessed
        unsafe {
            let addr = libc::mmap(
                std::ptr::null_mut(),
                BURST_FILE_SIZE,
                libc::PROT_READ | libc::PROT_EXEC,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            );
            if addr == libc::MAP_FAILED {
                bail!("mmap {}: {}", i, std::io::Error::last_os_error());
            }
            libc::munmap(addr, BURST_FILE_SIZE);
        }
        mapped += 1;
    }
    Ok(mapped)
}

/// `chain DEPTH`: starts `chain DEPTH-1` and waits for it, so that the last
/// process of a chain started with DEPTH has DEPTH ancestors from the chain.
fn chain_main(args: &[String]) -> anyhow::Result<()> {
    let depth: u32 = args.first().context("usage: chain DEPTH")?.parse()?;
    if depth > 0 {
        Command::new(std::env::current_exe()?)
            .args(["chain", &(depth - 1).to_string()])
            .status()?;
    }
    Ok(())
}

/// One spawn of `wl`; `id` makes the paths it uses unique within the load.
fn spawn_once(exe: &Path, wl: Workload, id: &str) -> anyhow::Result<()> {
    match wl {
        Workload::Spawn | Workload::Burst(_) => {
            Command::new(exe)
                .arg("true")
                .uid(LOAD_UID)
                .gid(LOAD_UID)
                .status()?;
        }
        Workload::Exec => {
            Command::new(exe).arg("true").status()?;
        }
        Workload::Chain(depth) => {
            Command::new(exe)
                .args(["chain", &depth.to_string()])
                .status()?;
        }
        Workload::Files => {
            let path = Path::new(FILES_DIR).join(id);
            let renamed = path.with_extension("renamed");
            fs::write(&path, [0u8; 4096])?;
            fs::rename(&path, &renamed)?;
            fs::remove_file(&renamed)?;
        }
        Workload::Fresh => {
            let path = Path::new(FRESH_DIR).join(id);
            fs::hard_link(FRESH_TEMPLATE, &path)?;
            let status = Command::new(&path).arg("true").status();
            fs::remove_file(&path)?;
            status?;
        }
        Workload::Connect => connect_once()?,
        Workload::Mixed => {
            Command::new(exe).arg("true").status()?;
            for _ in 0..MIXED_CONNECTS {
                connect_once()?;
            }
        }
    }
    Ok(())
}

fn connect_once() -> std::io::Result<()> {
    std::net::UdpSocket::bind("127.0.0.1:0")?.connect(CONNECT_DST)
}

/// Operations a worker makes per wake-up, given the time between two.
fn batch_size(interval: Duration) -> u32 {
    (BATCH_PERIOD.as_nanos() / interval.as_nanos().max(1)).max(1) as u32
}

fn deadline_ns(deadline: Instant) -> u128 {
    now_ns()
        + deadline
            .saturating_duration_since(Instant::now())
            .as_nanos()
}

/// Spawns `workers` threads that each run `wl` until `deadline` or `limit`
/// spawns per worker, and returns the number of spawns.
fn spawn_workers(
    exe: &Path,
    wl: Workload,
    workers: u64,
    interval: Option<Duration>,
    deadline: Instant,
    limit: u64,
) -> anyhow::Result<u64> {
    let pid = std::process::id();
    let handles: Vec<_> = (0..workers)
        .map(|worker| {
            let exe = exe.to_path_buf();
            thread::spawn(move || -> anyhow::Result<u64> {
                let mut n = 0;
                let mut next = Instant::now();
                let batch = interval.map_or(1, batch_size);
                while Instant::now() < deadline && n < limit {
                    if let Some(i) = interval
                        && n % u64::from(batch) == 0
                    {
                        let i = i * batch;
                        let now = Instant::now();
                        // a worker that fell behind resumes from now
                        if next + i < now {
                            next = now;
                        }
                        thread::sleep(next.saturating_duration_since(now));
                        next += i;
                    }
                    spawn_once(&exe, wl, &format!("{pid}-{worker}-{n}"))?;
                    n += 1;
                }
                Ok(n)
            })
        })
        .collect();
    let mut total = 0;
    for h in handles {
        total += h.join().map_err(|_| anyhow!("worker panicked"))??;
    }
    Ok(total)
}

/// Runs `load ns-gen ARGS` in a user namespace of its own, mapping every
/// id to itself, as a container runtime does, and returns its output.
///
/// The map is written from here, as only a process of the parent namespace
/// may map more than its own id.
fn in_user_ns(exe: &Path, args: &[&str]) -> anyhow::Result<String> {
    let mut child = Command::new(exe)
        .args(["load", "ns-gen"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdout = BufReader::new(child.stdout.take().context("child stdout")?);
    let mut line = String::new();
    stdout.read_line(&mut line)?;
    if line.trim() != "unshared" {
        let _ = child.wait();
        bail!("user namespace not created: {line}");
    }
    let pid = child.id();
    fs::write(format!("/proc/{pid}/uid_map"), "0 0 4294967295\n")?;
    fs::write(format!("/proc/{pid}/gid_map"), "0 0 4294967295\n")?;
    child
        .stdin
        .take()
        .context("child stdin")?
        .write_all(b"mapped\n")?;
    let mut out = String::new();
    stdout.read_to_string(&mut out)?;
    if !child.wait()?.success() {
        bail!("namespace load failed: {out}");
    }
    Ok(out)
}

/// `load ns-gen TAG USER WORKLOAD INTERVAL_NS WORKERS SPAWNS DEADLINE_NS`:
/// load in a user and mount namespace of its own whose account files name
/// [LOAD_UID] USER, see [in_user_ns].
fn ns_gen(args: &[String]) -> anyhow::Result<()> {
    let [tag, user, workload, interval, workers, spawns, deadline] = args else {
        bail!("usage: load ns-gen TAG USER WORKLOAD INTERVAL_NS WORKERS SPAWNS DEADLINE_NS");
    };
    let wl = Workload::parse(workload)?;
    // SAFETY: plain syscall, while this process has a single thread
    errno_result(
        unsafe { libc::unshare(libc::CLONE_NEWUSER) },
        "unshare user ns",
    )?;
    println!("unshared");
    std::io::stdout().flush()?;
    let mut mapped = String::new();
    std::io::stdin().read_line(&mut mapped)?;
    private_mount_ns()?;
    ns_fixtures(&format!("{tag}-{}", std::process::id()), user)?;
    if wl.runs_as_load_uid() {
        drop_to_load_uid()?;
    }
    let interval: u64 = interval.parse()?;
    let interval = (interval > 0).then(|| Duration::from_nanos(interval));
    let workers: u64 = workers.parse()?;
    let per_worker = spawns.parse::<u64>()?.div_ceil(workers);
    let left = deadline
        .parse::<u128>()?
        .saturating_sub(now_ns())
        .min(u64::MAX as u128) as u64;
    let deadline = Instant::now() + Duration::from_nanos(left);
    let exe = std::env::current_exe()?;
    let start = now_ns();
    let n = spawn_workers(&exe, wl, workers, interval, deadline, per_worker)?;
    println!("ns {} {user} {start} {}", mnt_ns_inum()?, now_ns());
    print_counts(wl, n);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shuffle_is_a_seeded_permutation() {
        let shuffled = |seed| {
            let mut v: Vec<u32> = (0..5).collect();
            shuffle(&mut v, seed);
            v
        };
        let a = shuffled(run_seed(7, "host", 1000, 0));
        assert_eq!(a, shuffled(run_seed(7, "host", 1000, 0)));
        let mut sorted = a.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..5).collect::<Vec<_>>());
        // over many repetitions every build takes every position
        let mut seen = [[false; 5]; 5];
        for rep in 0..200 {
            for (pos, &b) in shuffled(run_seed(7, "host", 1000, rep)).iter().enumerate() {
                seen[b as usize][pos] = true;
            }
        }
        assert!(seen.iter().flatten().all(|&s| s));
    }

    #[test]
    fn workloads_parse() {
        assert_eq!(Workload::parse("spawn").ok(), Some(Workload::Spawn));
        assert_eq!(Workload::parse("chain:10").ok(), Some(Workload::Chain(10)));
        assert!(Workload::parse("chain:").is_err());
        assert!(Workload::parse("chain:-1").is_err());
        assert!(Workload::parse("exe").is_err());
    }

    #[test]
    fn kunai_log_keeps_the_last_loss_counters() {
        let log = "[2026-12-19T19:00:00Z ERROR kunai] some events have been lost in the way from kernel read=10 lost=2 loss-ratio=16.67% eps=1.00: consider. Filtering hints, most frequent events: execve=7, clone=5 \n\
                   [2026-12-19T19:00:01Z ERROR kunai] some events have been lost in the way from kernel read=40 lost=9 loss-ratio=18.37% eps=2.00: consider. Filtering hints, most frequent events: execve=30, clone=20 \n\
                   [2026-12-19T19:00:02Z WARN kunai] something else\n\
                   [2026-12-19T19:00:03Z WARN kunai] something else\n";
        let mut r = RunResult::default();
        kunai_log(log, &mut r);
        assert_eq!((r.kunai_read, r.kunai_lost), (40, 9));
        assert_eq!(r.kunai_top, "execve=30, clone=20");
        assert_eq!(r.kunai_errors, 2);
        assert_eq!(r.kunai_error_examples, ["something else"]);
    }

    #[test]
    fn burst_and_connect_parse() {
        assert_eq!(
            Workload::parse("burst:700").ok(),
            Some(Workload::Burst(700))
        );
        assert!(Workload::parse("burst:").is_err());
        assert_eq!(Workload::parse("connect").ok(), Some(Workload::Connect));
        assert!(!Workload::Burst(1).runs_as_load_uid());
        assert_eq!(Workload::Burst(9).processes_per_spawn(), 1);
        assert_eq!(Workload::Connect.processes_per_spawn(), 0);
        assert!(Workload::Connect.counts_ops() && !Workload::Burst(1).counts_ops());
    }

    #[test]
    fn mixed_is_one_process_and_runs_as_the_load() {
        assert_eq!(Workload::parse("mixed").ok(), Some(Workload::Mixed));
        assert_eq!(Workload::Mixed.processes_per_spawn(), 1);
        assert!(Workload::Mixed.runs_as_load_uid() && !Workload::Mixed.counts_ops());
    }

    #[test]
    fn batches_only_at_rates_beyond_one_operation_per_wake_up() {
        assert_eq!(batch_size(Duration::from_millis(8)), 1);
        assert_eq!(batch_size(Duration::from_millis(2)), 1);
        assert_eq!(batch_size(Duration::from_micros(80)), 25);
        assert_eq!(batch_size(Duration::ZERO), 2_000_000);
    }

    #[test]
    fn memory_is_read_from_status() {
        let m = Memory::parse(
            "Name:\tkunai\nVmLck:\t       1 kB\nVmPin:\t       2 kB\nVmHWM:\t   300 kB\n\
             VmRSS:\t   200 kB\nRssAnon:\t   150 kB\n",
        );
        let want = Memory {
            rss: 200,
            anon: 150,
            hwm: 300,
            pinned: 2,
            locked: 1,
        };
        assert_eq!(m, want);
    }

    #[test]
    fn probes_are_timed_from_their_start_to_their_arrival() {
        assert_eq!(
            probe_seq("/x/bench-e2e true bench-e2e-ready-probe-12"),
            Some(12)
        );
        assert_eq!(probe_seq("/x/bench-e2e true bench-e2e-ready"), None);
        let mut t = Tail::default();
        t.line(
            r#"{"info":{"event":{"name":"execve"}},"data":{"command_line":"b true bench-e2e-ready-probe-1"}}"#,
            9_000_000,
        );
        let mut r = RunResult::default();
        set_probes(&mut r, &[(0, 1_000_000), (2_000_000, 5_000_000)], &t.probes);
        assert_eq!((r.probes, r.probe_ms_p50, r.probe_ms_max), (2, 7.0, 7.0));
    }

    #[test]
    fn chains_count_every_process() {
        assert_eq!(Workload::Chain(10).processes_per_spawn(), 11);
        assert_eq!(Workload::Files.processes_per_spawn(), 0);
        assert_eq!(Workload::Fresh.processes_per_spawn(), 1);
    }

    #[test]
    fn only_spawn_switches_uid_per_exec() {
        assert!(!Workload::Spawn.runs_as_load_uid());
        assert!(Workload::Exec.runs_as_load_uid());
        assert!(Workload::Files.runs_as_load_uid());
    }

    #[test]
    fn plans_without_workloads_keep_the_original_load() {
        let plan: Plan = serde_json::from_str(
            r#"{"builds":[],"scenarios":["host"],"rates":[0],"seconds":1,"reps":1,
                "workers":1,"kunai_cpus":[],"load_cpus":[],"ready_timeout_s":1,
                "churn_spawns":1}"#,
        )
        .expect("plan literal is valid");
        assert_eq!(plan.workloads, ["spawn"]);
        assert_eq!(plan.configs.len(), 1);
        assert!(plan.configs[0].path.is_none());
    }

    #[test]
    fn detections_counted_per_rule() {
        let mut t = Tail::default();
        t.line(
            r#"{"info":{"event":{"name":"execve"}},"detection":{"rules":["a","b"]}}"#,
            0,
        );
        t.line(
            r#"{"info":{"event":{"name":"execve"}},"detection":{"rules":["a"]}}"#,
            0,
        );
        t.line(r#"{"info":{"event":{"name":"clone"}}}"#, 0);
        assert_eq!(t.detections.get("a"), Some(&2));
        assert_eq!(t.detections.get("b"), Some(&1));
        assert_eq!(t.total, 3);
    }

    #[test]
    fn load_output_sets_spawned_and_ops() {
        let mut r = RunResult::default();
        let ns = parse_load_output("ns 4026531841 alice 1 2\nspawned 30\nops 7\n", &mut r)
            .expect("output literal is valid");
        assert_eq!((r.spawned, r.ops, ns.len()), (30, 7, 1));
    }
}
