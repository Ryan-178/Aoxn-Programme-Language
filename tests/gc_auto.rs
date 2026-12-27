//! language-gaps A3 — automatic reclamation from the conservative mark-sweep GC.
//!
//! `tests/gc.rs` pins the deterministic `stdlib/arena` region allocator. This
//! file pins the *automatic* half: `aoxn build`/`run` compile the unchanged
//! generated C with `-include runtime/aoxn_gc.h`, so ordinary string temporaries
//! (`+`, `str()`, f-strings, slices), dict/set/Vec/TVec growth, cyclic enum
//! graphs and closure / generator / trait / reflection boxes are reclaimed
//! without the program opting in. The drivers are ordinary Aoxn programs built
//! in-process with `aoxn::build_paths_opts`; they read the runtime's Aoxn-safe
//! externs (`ax_gc_collect`, `ax_gc_live_bytes`, `ax_gc_allocated_bytes`,
//! `ax_gc_collection_count`, `ax_gc_allocation_count`, `ax_gc_peak_live_bytes`,
//! `ax_gc_threshold_bytes`, `ax_gc_stack_base_reliable`, `ax_gc_thread_count`,
//! `ax_gc_disable`, `ax_gc_enable`).
//!
//! Coverage:
//!   1. `strings_are_reclaimed_automatically` — 200k iterations of concat +
//!      `str()` + f-string + slice with no explicit collect: tens of MiB are
//!      allocated, dozens of *automatic* sweeps run, and live bytes stay
//!      bounded. The exact length sum and last formatted line pin the content.
//!   2. `large_string_churn_keeps_peak_rss_bounded` — 117 MiB of strings are
//!      allocated in a loop with no explicit collect; the OS peak resident set
//!      (Windows `PeakWorkingSetSize`, Linux `VmHWM`) stays far below that.
//!   3. `dict_set_vec_tvec_churn_is_reclaimed_and_live_values_survive` — big
//!      payload strings pushed through dict / Vec / set / TVec in a discard
//!      loop; forced collections bring live bytes back down while a live
//!      dict, Vec, set and two TVecs survive and read back correctly.
//!   4. `cyclic_enum_dict_graphs_are_collected_while_a_live_cycle_survives` —
//!      `enum Node: Leaf; Link(children: dict[Node])` with `d["self"] = n`
//!      cycles discarded in a loop. A live cycle is still intact after
//!      collections and after the freed memory has been reused (tracing, not
//!      reference counting); dead cycles do not accumulate.
//!   5. `cross_feature_roots_survive_forced_collections` — closures (heap env),
//!      a suspended generator (heap frame + yielded strings), trait boxes with
//!      dynamic dispatch, `ReflectValue` boxes (struct/array/tuple), and
//!      struct/array/tuple containers holding strings and dicts all survive
//!      nested churn and several forced collections.
//!   6. `stack_and_register_roots_survive_gc_at_o3_and_o0` — nested calls hold
//!      strings/dicts only in locals, arguments and temporaries while helpers
//!      churn past the GC threshold; the same driver is built at O3 (default)
//!      and O0 and must print identical, checksum-verified results.
//!   7. `many_small_dicts_and_tvecs_are_reclaimed_without_quadratic_slowdown`
//!      — 1200 dicts x 20 keys plus 1200 TVecs x 20 strings, with a
//!      `ax_gc_disable()` / `ax_gc_enable()` window in the middle. Besides the
//!      normal live/allocated checks, the child has a 60 s regression guard:
//!      the pre-hash runtime rebuilt and sorted the whole live index on every
//!      realloc/free (`ax_gc_find_exact` -> `ax_gc_ord_build`), which cost
//!      minutes for this workload; the incremental exact-pointer hash table
//!      runs it in about two seconds.
//!   8. `malloc_realloc_free_vec_strbuf_and_arena_coexist_with_gc` — the
//!      redirected `malloc`/`realloc`/`free` keep payload bytes and live-byte
//!      accounting; `Vec` growth + `vec_free`; `StrBuf` growth; and an arena
//!      built with `with arena ... as a:` while explicit collections run
//!      inside the arena's lifetime and after its close.
//!
//! Bounds: no test asserts an exact collection count or threshold. Thresholds
//! on live bytes and RSS are deliberately generous; every assertion carries
//! the measured values. Run with `--nocapture` to print the diagnostics on
//! success as well.
//!
//! Run with:
//! `AOXN_CLANG=E:/llvm/bin/clang.exe cargo test -p aoxn --locked --test gc_auto`

use std::{
    fs,
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// one scratch directory per driver, per process: the tests run in parallel
static DRIVER: AtomicUsize = AtomicUsize::new(0);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// compile an Aoxn source with the in-process pipeline into a scratch exe.
/// `opt` selects O3 (`true`, the `aoxn run`/`build` default) or O0 (`false`).
fn build_driver_opt(src: &str, opt: bool) -> (PathBuf, PathBuf) {
    let dir = root().join("target").join(format!(
        "gc-auto-{}-{}",
        std::process::id(),
        DRIVER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("gc_auto_driver.ax");
    fs::write(&src_path, src).unwrap();
    let exe = dir.join(format!("gc_auto_driver{EXE}"));
    aoxn::build_paths_opts(&[src_path.display().to_string()], &exe, opt, &[], &[])
        .unwrap_or_else(|d| panic!("gc auto driver failed: {d:?}"));
    (dir, exe)
}

/// compile (O3) + run; answer stdout, assert a clean exit
fn run_driver(src: &str) -> String {
    run_driver_opt(src, true)
}

/// compile + run at the requested optimization level; answer stdout
fn run_driver_opt(src: &str, opt: bool) -> String {
    let (dir, exe) = build_driver_opt(src, opt);
    let out = Command::new(&exe).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "exit {:?}, stderr: {stderr}",
        out.status.code()
    );
    stdout
}

/// compile + run while measuring only the child's wall time. The child is
/// killed (and the test fails with a regression hint) if it exceeds `limit`;
/// this keeps the hash-index regression test from hanging a suite for minutes.
fn run_driver_with_timeout(src: &str, limit: Duration) -> (String, Duration) {
    let (dir, exe) = build_driver_opt(src, true);
    let started = Instant::now();
    let mut child = Command::new(&exe)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None => {
                if started.elapsed() > limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = fs::remove_dir_all(&dir);
                    panic!(
                        "gc_auto churn driver took longer than {limit:?} (killed); \
                         this workload should finish in ~2 s -- a regression in exact-pointer \
                         lookup (hash-index rebuild during realloc/free) makes it quadratic"
                    );
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };
    let elapsed = started.elapsed();
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut o) = child.stdout.take() {
        o.read_to_string(&mut stdout).unwrap();
    }
    if let Some(mut e) = child.stderr.take() {
        e.read_to_string(&mut stderr).unwrap();
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(status.success(), "exit {:?}, stderr: {stderr}", status.code());
    (stdout, elapsed)
}

/// Peak resident memory of `pid`, in bytes, sampled from the OS.
///
/// Windows: `K32GetProcessMemoryInfo(...).PeakWorkingSetSize` (kernel32; no
/// extra library needed). Linux: `VmHWM` in `/proc/<pid>/status`. Elsewhere
/// (macOS) this reports `None` and the memory test only keeps its counter /
/// output assertions. (Same sampler as `tests/gc.rs`.)
#[cfg(windows)]
fn sample_peak_bytes(pid: u32) -> Option<u64> {
    use std::ffi::c_void;
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    // PROCESS_QUERY_INFORMATION | PROCESS_VM_READ: what GetProcessMemoryInfo wants.
    const ACCESS: u32 = 0x0400 | 0x0010;
    unsafe {
        let handle = OpenProcess(ACCESS, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut counters: ProcessMemoryCounters = std::mem::zeroed();
        counters.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        let ok = K32GetProcessMemoryInfo(handle, &mut counters, counters.cb);
        CloseHandle(handle);
        if ok == 0 {
            None
        } else {
            Some(counters.peak_working_set_size as u64)
        }
    }
}

#[cfg(target_os = "linux")]
fn sample_peak_bytes(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

#[cfg(not(any(windows, target_os = "linux")))]
fn sample_peak_bytes(_pid: u32) -> Option<u64> {
    None
}

/// compile + run while polling the child's peak resident memory every 2 ms.
/// Answer `(stdout, peak_bytes)`; `peak_bytes` is `None` where unsupported.
fn run_driver_with_peak(src: &str) -> (String, Option<u64>) {
    let (dir, exe) = build_driver_opt(src, true);
    let mut child = Command::new(&exe)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut peak = 0u64;
    loop {
        if let Some(bytes) = sample_peak_bytes(pid) {
            peak = peak.max(bytes);
        }
        match child.try_wait().unwrap() {
            Some(_) => break,
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    // the child has exited; drain its pipes and collect the cached status
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take() {
        out.read_to_string(&mut stdout).unwrap();
    }
    if let Some(mut err) = child.stderr.take() {
        err.read_to_string(&mut stderr).unwrap();
    }
    let status = child.wait().unwrap();
    let _ = fs::remove_dir_all(&dir);
    assert!(status.success(), "exit {:?}, stderr: {stderr}", status.code());
    (stdout, if peak > 0 { Some(peak) } else { None })
}

// ---------------------------------------------------------------------------
// tiny output parsers for the drivers' "<tag> <ints...>" lines
// ---------------------------------------------------------------------------

/// The remainder of the first output line starting with `prefix`.
fn line<'a>(out: &'a str, prefix: &str) -> &'a str {
    out.lines()
        .find_map(|l| l.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("output line starting with {prefix:?} missing; output:\n{out}"))
}

/// Parse whitespace-separated signed integers from a driver line remainder.
fn ints(rest: &str) -> Vec<i64> {
    rest.split_whitespace()
        .map(|w| {
            w.parse::<i64>()
                .unwrap_or_else(|_| panic!("expected an integer in {rest:?}, got {w:?}"))
        })
        .collect()
}

/// Assert that an exact output line is present.
fn expect_line(out: &str, want: &str) {
    assert!(
        out.lines().any(|l| l == want),
        "expected exact output line {want:?}; output:\n{out}"
    );
}

// ---------------------------------------------------------------------------
// Rust-side reconstruction of the driver's expected results
// ---------------------------------------------------------------------------

/// Length of the big pad string built by the drivers from a 64-byte base:
/// base -> 128 -> 256 -> 512 -> 4 x 512 = 2048.
const PAD_LEN: i64 = 2048;

fn digits(i: i64) -> i64 {
    i.to_string().len() as i64
}

fn byte_sum(s: &str) -> i64 {
    s.bytes().map(|b| b as i64).sum()
}

/// The pad the drivers build: `base = 16*"0123456789abcdef"`, d1 = 2*base,
/// d2 = 2*d1, d3 = 2*d2, pad = 4*d3.
fn pad_expected() -> String {
    let base = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    assert_eq!(base.len(), 64, "pad base literal length drift");
    let d1 = format!("{base}{base}");
    let d2 = format!("{d1}{d1}");
    let d3 = format!("{d2}{d2}");
    format!("{d3}{d3}{d3}{d3}")
}

/// Length sum of `churn(tag, n)` = sum over i of len(tag + "-" + str(i) + "-" + pad).
fn churn_sum(tag: &str, n: i64) -> i64 {
    (0..n)
        .map(|i| tag.len() as i64 + 1 + digits(i) + 1 + PAD_LEN)
        .sum()
}

/// Expected output of the stack-stress driver's `leaf(...)`.
fn leaf_expected(a: &str, b: &str, c: &str, d: &str, n: i64) -> String {
    let got = churn_sum("leaf", n);
    format!("({a})[{b}]<{c}>{{{d}}}|{a}{b}{c}{d}|{got}")
}

/// Expected output of the stack-stress driver's `mid(tag, i, pad)` with n = 700.
fn mid_expected(tag: &str, i: i64, pad: &str) -> String {
    let first = format!("{tag}-head-{i}");
    let nested = leaf_expected(
        &format!("L-{first}"),
        &format!("M-{pad}"),
        &format!("{}-c", i * 3),
        &format!("D-{tag}"),
        700,
    );
    format!("{first}=>{first}=>{nested}")
}

/// Expected output of the stack-stress driver's `one_round(i, pad)` with n = 700.
fn round_expected(i: i64, pad: &str) -> String {
    let a = format!("A{i}-{pad}");
    let b = format!("B-{pad}");
    let got = churn_sum("round", 700);
    format!("[{a}|{b}]{{{a}|{b}|{i}}}{got}")
}

/// Expected integer returned by the stack-stress driver's `rec(depth, tag, pad)`
/// with n = 400 per level; every level checks its dict against the live local
/// and folds byte sums of both strings into the result.
fn rec_expected(depth: i64, tag: &str) -> i64 {
    let mine = format!("r{depth}-{tag}");
    let mut total = 0i64;
    if depth > 0 {
        total += rec_expected(depth - 1, &format!("{tag}.{depth}"));
    }
    let c = churn_sum("rec", 400);
    total + byte_sum(&mine) + byte_sum(tag) + mine.len() as i64 + tag.len() as i64 + c + 2 * 1_000_000
}

/// The 200k-iteration string loop of test 1: total length of every formatted
/// line (including the slice) and the last line, reconstructed in Rust.
fn string_loop_expected(n: i64) -> (i64, String) {
    let mut total = 0i64;
    let mut last = String::new();
    for i in 0..n {
        let s = format!("item-{i}-padding-0123456789abcdef");
        // Aoxn slice `s[5:12]`; every s is far longer than 12 bytes.
        let t = format!("row={i}:{}:{}", &s[5..12], s.len());
        total += t.len() as i64;
        last = t;
    }
    (total, last)
}

/// Total length accumulated in test 3 (100 dicts x 4 values of `2 + digits + pad`,
/// plus 4 entries each from 80 Vec, 80 set and 80 TVec discards).
fn big_container_total_expected() -> i64 {
    let dict_total: i64 = (0..100).map(|i| 4 * (2 + digits(i) + PAD_LEN)).sum();
    dict_total + 3 * 80 * 4
}

// ---------------------------------------------------------------------------
// driver sources
// ---------------------------------------------------------------------------

/// Test 1 + 2 share this shape: ordinary string operations allocate many MiB in
/// a loop and nobody calls `ax_gc_collect()` inside it.
const STRINGS_SRC: &str = r#"
extern def ax_gc_collect() -> int
extern def ax_gc_live_bytes() -> int
extern def ax_gc_allocated_bytes() -> int
extern def ax_gc_collection_count() -> int
extern def ax_gc_allocation_count() -> int
extern def ax_gc_peak_live_bytes() -> int
extern def ax_gc_threshold_bytes() -> int
extern def ax_gc_stack_base_reliable() -> int

def main() -> int:
    base = ax_gc_stack_base_reliable()
    c0 = ax_gc_collection_count()
    total = 0
    last = ""
    i = 0
    while i < 200000:
        s = "item-" + str(i) + "-padding-0123456789abcdef"
        t = f"row={i}:{s[5:12]}:{len(s)}"
        total = total + len(t)
        last = t
        i = i + 1
    c_auto = ax_gc_collection_count()
    alloc = ax_gc_allocated_bytes()
    live_before = ax_gc_live_bytes()
    peak = ax_gc_peak_live_bytes()
    thr = ax_gc_threshold_bytes()
    acount = ax_gc_allocation_count()
    ok = ax_gc_collect()
    live_after = ax_gc_live_bytes()
    c_end = ax_gc_collection_count()
    print("base", base)
    print("auto", c0, c_auto)
    print("alloc", alloc)
    print("live", live_before, live_after, peak, thr)
    print("counts", ok, acount, c_end)
    print("total", total)
    print("last", last)
    print("DONE")
    return 0
"#;

/// Test 2: 120k x 960-byte strings (~117 MiB allocated) with no explicit
/// collection; peak RSS is sampled from the OS by the Rust harness.
const RSS_SRC: &str = r#"
extern def ax_gc_collect() -> int
extern def ax_gc_live_bytes() -> int
extern def ax_gc_allocated_bytes() -> int
extern def ax_gc_collection_count() -> int
extern def ax_gc_allocation_count() -> int
extern def ax_gc_peak_live_bytes() -> int
extern def ax_gc_threshold_bytes() -> int
extern def ax_gc_stack_base_reliable() -> int

def main() -> int:
    chunk = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    pad = chunk + chunk + chunk + chunk
    pad_len = len(pad)
    c0 = ax_gc_collection_count()
    total = 0
    i = 0
    while i < 120000:
        s = "item-" + str(i) + ":" + pad
        total = total + len(s)
        i = i + 1
    alloc = ax_gc_allocated_bytes()
    c_auto = ax_gc_collection_count()
    live_before = ax_gc_live_bytes()
    peak_live = ax_gc_peak_live_bytes()
    s_len = len(s)
    s_head = s[0:5]
    s_tail = s[len(s) - 4:]
    c1 = ax_gc_collect()
    live_after = ax_gc_live_bytes()
    print("pad", pad_len)
    print("alloc", alloc)
    print("collections", c0, c_auto, ax_gc_collection_count())
    print("live", live_before, live_after, peak_live)
    print("total", total)
    print("last", s_len, s_head, s_tail, c1)
    print("DONE")
    return 0
"#;

/// Test 3: dict / Vec / set / TVec churn with big payload strings, a live
/// instance of each surviving forced collections, and a byte/length total.
const CONTAINERS_SRC: &str = r#"
extern def ax_gc_collect() -> int
extern def ax_gc_live_bytes() -> int
extern def ax_gc_allocated_bytes() -> int
extern def ax_gc_collection_count() -> int
extern def ax_gc_allocation_count() -> int
extern def ax_gc_peak_live_bytes() -> int
extern def ax_gc_threshold_bytes() -> int
extern def ax_gc_stack_base_reliable() -> int

import * from "stdlib"
import * from "stdlib/tvec"

def main() -> int:
    base = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    d1 = base + base
    d2 = d1 + d1
    d3 = d2 + d2
    pad = d3 + d3 + d3 + d3

    keep_d: dict[string] = {}
    keep_d["alpha"] = "KEEP-ALPHA-" + pad
    keep_d["beta"] = "KEEP-BETA-" + pad
    keep_d["n"] = str(7921) + "-tail-" + pad
    keep_v = vec_new()
    keep_v = vec_push_str(keep_v, "KEEP-V1-" + pad)
    keep_v = vec_push_str(keep_v, "KEEP-V2-" + pad)
    keep_v = vec_push(keep_v, 41)
    keep_st: set[string] = {}
    set_add(keep_st, "KEEP-S1-" + pad)
    set_add(keep_st, "KEEP-S2-" + pad)
    keep_tv = tvec_new()
    tvec_push(ref keep_tv, "KEEP-T1-" + pad)
    tvec_push(ref keep_tv, "KEEP-T2-" + pad)
    keep_tv2 = tvec_new()
    tvec_push(ref keep_tv2, 55)
    tvec_push(ref keep_tv2, 66)

    a0 = ax_gc_allocated_bytes()
    c0 = ax_gc_collection_count()
    total = 0

    i = 0
    while i < 100:
        d: dict[string] = {}
        d["a"] = "da" + str(i) + pad
        d["b"] = "db" + str(i) + pad
        d["c"] = "dc" + str(i) + pad
        d["d"] = "dd" + str(i) + pad
        total = total + len(d["a"]) + len(d["b"]) + len(d["c"]) + len(d["d"])
        i = i + 1
    print("dict", ax_gc_live_bytes(), ax_gc_allocated_bytes() - a0, ax_gc_collection_count() - c0)

    i = 0
    while i < 80:
        v = vec_new()
        v = vec_push_str(v, "va" + str(i) + pad)
        v = vec_push_str(v, "vb" + str(i) + pad)
        v = vec_push_str(v, "vc" + str(i) + pad)
        v = vec_push_str(v, "vd" + str(i) + pad)
        total = total + vec_len(v)
        i = i + 1
    print("vec", ax_gc_live_bytes(), ax_gc_allocated_bytes() - a0, ax_gc_collection_count() - c0)

    i = 0
    while i < 80:
        st: set[string] = {}
        set_add(st, "sa" + str(i) + pad)
        set_add(st, "sb" + str(i) + pad)
        set_add(st, "sc" + str(i) + pad)
        set_add(st, "sd" + str(i) + pad)
        total = total + len(st)
        i = i + 1
    print("set", ax_gc_live_bytes(), ax_gc_allocated_bytes() - a0, ax_gc_collection_count() - c0)

    i = 0
    while i < 80:
        tv = tvec_new()
        tvec_push(ref tv, "ta" + str(i) + pad)
        tvec_push(ref tv, "tb" + str(i) + pad)
        tvec_push(ref tv, "tc" + str(i) + pad)
        tvec_push(ref tv, "td" + str(i) + pad)
        total = total + tvec_len(tv)
        i = i + 1
    print("tvec", ax_gc_live_bytes(), ax_gc_allocated_bytes() - a0, ax_gc_collection_count() - c0)

    auto = ax_gc_collection_count() - c0
    alloc = ax_gc_allocated_bytes() - a0
    peak = ax_gc_peak_live_bytes()
    ok1 = ax_gc_collect()
    ok2 = ax_gc_collect()
    ok3 = ax_gc_collect()
    live = ax_gc_live_bytes()
    print("stats", auto, alloc, ok1, ok2, ok3, live, peak, ax_gc_collection_count())

    want_a = "KEEP-ALPHA-" + pad
    want_b = "KEEP-BETA-" + pad
    want_n = "7921-tail-" + pad
    print("kd", len(keep_d), keep_d["alpha"] == want_a, keep_d["beta"] == want_b, keep_d["n"] == want_n)
    want_v1 = "KEEP-V1-" + pad
    want_v2 = "KEEP-V2-" + pad
    print("kv", vec_len(keep_v), vec_get_str(keep_v, 0) == want_v1, vec_get_str(keep_v, 1) == want_v2, vec_get(keep_v, 2))
    want_s1 = "KEEP-S1-" + pad
    want_s2 = "KEEP-S2-" + pad
    want_s3 = "KEEP-S3-" + pad
    print("ks", len(keep_st), want_s1 in keep_st, want_s2 in keep_st, want_s3 in keep_st)
    want_t1 = "KEEP-T1-" + pad
    want_t2 = "KEEP-T2-" + pad
    print("kt", tvec_len(keep_tv), tvec_get(keep_tv, 0, "seed") == want_t1, tvec_get(keep_tv, 1, "seed") == want_t2, tvec_len(keep_tv2), tvec_get(keep_tv2, 0, 0), tvec_get(keep_tv2, 1, 0))
    print("pad", len(pad))
    print("total", total)
    print("DONE")
    return 0
"#;

/// Test 4: enum <-> dict self cycles. `make_cycle` returns a Link whose dict
/// contains `"self"` -> the enum -> the same dict (and a Leaf plus a big key so
/// a moderate number of cycles allocates > 1 MiB while keeping block counts low).
const CYCLES_SRC: &str = r#"
extern def ax_gc_collect() -> int
extern def ax_gc_live_bytes() -> int
extern def ax_gc_allocated_bytes() -> int
extern def ax_gc_collection_count() -> int
extern def ax_gc_allocation_count() -> int
extern def ax_gc_peak_live_bytes() -> int

import * from "stdlib"

enum Node:
    Leaf
    Link(children: dict[Node])

def make_cycle(tag: int, pad: string) -> Node:
    d: dict[Node] = {}
    n = Node.Link(d)
    d["self"] = n
    d["leaf-" + str(tag % 7)] = Node.Leaf()
    d["big-" + str(tag) + "-" + pad] = Node.Leaf()
    return n

def check_cycle(n: Node, pad: string) -> int:
    match n:
        case Node.Leaf:
            return 0
        case Node.Link(children):
            if len(children) != 3:
                return 0
            if not dict_has(children, "self"):
                return 0
            if not dict_has(children, "leaf-3"):
                return 0
            if not dict_has(children, "big-3-" + pad):
                return 0
            inner = children["self"]
            match inner:
                case Node.Leaf:
                    return 0
                case Node.Link(again):
                    if len(again) != 3:
                        return 0
                    if not dict_has(again, "self"):
                        return 0
                    if not dict_has(again, "big-3-" + pad):
                        return 0
                    third = again["self"]
                    match third:
                        case Node.Leaf:
                            return 0
                        case Node.Link(ch3):
                            if len(ch3) == 3:
                                return 1
                            return 0

def main() -> int:
    base = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    d1 = base + base
    d2 = d1 + d1
    d3 = d2 + d2
    pad = d3 + d3 + d3 + d3
    print("padlen", len(pad))
    keep = make_cycle(3, pad)

    c0 = ax_gc_collection_count()
    a0 = ax_gc_allocated_bytes()
    i = 0
    while i < 600:
        make_cycle(i, pad)
        i = i + 1
    auto1 = ax_gc_collection_count() - c0
    alloc1 = ax_gc_allocated_bytes() - a0
    live_before = ax_gc_live_bytes()
    ok1 = ax_gc_collect()
    live1 = ax_gc_live_bytes()
    print("phase1", auto1, alloc1, live_before, ok1, live1, ax_gc_peak_live_bytes())

    i = 0
    while i < 600:
        make_cycle(i + 5000, pad)
        i = i + 1
    auto2 = ax_gc_collection_count() - c0
    alloc2 = ax_gc_allocated_bytes() - a0
    ok2 = ax_gc_collect()
    live2 = ax_gc_live_bytes()
    ok3 = ax_gc_collect()
    live3 = ax_gc_live_bytes()
    print("phase2", auto2, alloc2, ok2, ok3, live2, live3, ax_gc_collection_count())
    print("keep", check_cycle(keep, pad))
    print("DONE")
    return 0
"#;

/// Test 5: closures, a suspended generator, trait boxes, reflection boxes and
/// a struct/array/tuple bundle all held across churn + three explicit collects.
const CROSS_FEATURE_SRC: &str = r#"
extern def ax_gc_collect() -> int
extern def ax_gc_live_bytes() -> int
extern def ax_gc_allocated_bytes() -> int
extern def ax_gc_collection_count() -> int
extern def ax_gc_allocation_count() -> int
extern def ax_gc_peak_live_bytes() -> int

import * from "stdlib"

struct Point:
    x: int
    y: int
    label: string

struct Tagged:
    name: string
    n: int

trait Named:
    def label(self: Named) -> string
    def score(self: Named) -> int

impl Named for Tagged:
    def label(self: Tagged) -> string:
        return self.name + ":" + str(self.n)
    def score(self: Tagged) -> int:
        return self.n * 2

struct Holder:
    cb: closure(int) -> string
    tag: string

struct Bundle:
    name: string
    data: dict[int]
    items: [string; 3]
    pair: (string, int)

def describe(v: Named) -> string:
    return v.label() + "/" + str(v.score())

def make_prefixer(prefix: string, extra: string) -> closure(int) -> string:
    return lambda i: prefix + str(i) + "-" + extra

def apply_str(f: closure(int) -> string, i: int) -> string:
    return f(i)

def gen_labels(prefix: string, count: int) -> generator[string]:
    i = 0
    while i < count:
        yield prefix + "-" + str(i)
        i = i + 1

def make_reflect_point(x: int, y: int, label: string) -> ReflectValue:
    p = Point(x=x, y=y, label=label)
    return reflect(p)

def make_reflect_array(label: string) -> ReflectValue:
    arr: [string; 3] = [label + "-a", label + "-b", label + "-c"]
    return reflect(arr)

def make_reflect_tuple(label: string) -> ReflectValue:
    tup = (label + "-x", 17)
    return reflect(tup)

def churn(n: int, pad: string) -> int:
    total = 0
    i = 0
    while i < n:
        s = "garbage-" + str(i) + "-" + pad
        total = total + len(s)
        i = i + 1
    return total

def main() -> int:
    base = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    d1 = base + base
    d2 = d1 + d1
    d3 = d2 + d2
    pad = d3 + d3 + d3 + d3
    print("padlen", len(pad))

    f = make_prefixer("clo-", pad)
    h = Holder(cb=make_prefixer("hold-", pad), tag="holder-" + pad)
    hcb = h.cb

    g = gen_labels("gen-" + pad, 6)
    g0 = next(g)
    if g0 is None:
        print("gen-none-early")
        return 1
    g1 = next(g)
    if g1 is None:
        print("gen-none-early")
        return 1

    t: Named = Tagged(name="trait-" + pad, n=21)
    tarr: [Named; 2] = [Tagged(name="ta-" + pad, n=1), Tagged(name="tb-" + pad, n=2)]
    td: dict[Named] = {}
    td["one"] = Tagged(name="td-" + pad, n=8)

    rv = make_reflect_point(7, 9, "refl-" + pad)
    rva = make_reflect_array("rarr-" + pad)
    rvt = make_reflect_tuple("rtup-" + pad)

    bdata: dict[int] = {"k": 314, "other": 42}
    b = Bundle(name="bundle-" + pad, data=bdata, items=["item-a-" + pad, "item-b-" + pad, "item-c-" + pad], pair=("pair-" + pad, 77))
    names: [string; 3] = ["arr-a-" + pad, "arr-b-" + pad, "arr-c-" + pad]
    tup: (string, dict[int]) = ("tup-" + pad, bdata)

    c0 = ax_gc_collection_count()
    a0 = ax_gc_allocated_bytes()
    k = 0
    churn_total = 0
    while k < 3:
        churn_total = churn_total + churn(1200, pad)
        ax_gc_collect()
        k = k + 1
    auto = ax_gc_collection_count() - c0
    alloc = ax_gc_allocated_bytes() - a0
    ok1 = ax_gc_collect()
    ok2 = ax_gc_collect()
    ok3 = ax_gc_collect()
    live = ax_gc_live_bytes()
    print("stats", auto, alloc, churn_total, ok1, ok2, ok3, live, ax_gc_peak_live_bytes())

    print("closure", f(5) == "clo-5-" + pad, apply_str(f, 6) == "clo-6-" + pad, hcb(3) == "hold-3-" + pad, h.tag == "holder-" + pad)

    g2 = next(g)
    if g2 is None:
        print("gen-none-late")
        return 1
    gok = 1
    gi = 3
    while True:
        gx = next(g)
        if gx is not None:
            if gx != "gen-" + pad + "-" + str(gi):
                gok = 0
            gi = gi + 1
        else:
            break
    gdone = next(g)
    print("gen", g0 == "gen-" + pad + "-0", g1 == "gen-" + pad + "-1", g2 == "gen-" + pad + "-2", gok, gi, gdone is None)

    print("trait", describe(t) == "trait-" + pad + ":21/42", describe(tarr[0]) == "ta-" + pad + ":1/2", describe(tarr[1]) == "tb-" + pad + ":2/4", describe(td["one"]) == "td-" + pad + ":8/16")

    print("refl-point", reflect_kind(rv) == "struct", type_name(reflect_type(rv)) == "Point", reflect_int(reflect_field(rv, "x")), reflect_int(reflect_field(rv, "y")), reflect_str(reflect_field(rv, "label")) == "refl-" + pad)
    print("refl-array", reflect_kind(rva) == "array", reflect_len(rva), reflect_str(reflect_elem(rva, 0)) == "rarr-" + pad + "-a", reflect_str(reflect_elem(rva, 2)) == "rarr-" + pad + "-c")
    print("refl-tuple", reflect_kind(rvt) == "tuple", reflect_len(rvt), reflect_str(reflect_elem(rvt, 0)) == "rtup-" + pad + "-x", reflect_int(reflect_elem(rvt, 1)))

    print("bundle", b.name == "bundle-" + pad, b.data["k"], b.data["other"], b.items[0] == "item-a-" + pad, b.items[2] == "item-c-" + pad, b.pair[0] == "pair-" + pad, b.pair[1])
    print("containers", names[1] == "arr-b-" + pad, tup[0] == "tup-" + pad, tup[1]["k"] == 314, len(td), dict_has(bdata, "other"))
    print("DONE")
    return 0
"#;

/// Test 6: nested calls hold strings / dicts only in locals, arguments and
/// temporaries while helpers allocate past the GC threshold; the same source
/// is compiled at O3 and O0. Every return value is reconstructed in Rust.
const STACK_ROOTS_SRC: &str = r#"
extern def ax_gc_collect() -> int
extern def ax_gc_live_bytes() -> int
extern def ax_gc_allocated_bytes() -> int
extern def ax_gc_collection_count() -> int
extern def ax_gc_allocation_count() -> int
extern def ax_gc_peak_live_bytes() -> int

import * from "stdlib"

def byte_sum(s: string) -> int:
    total = 0
    i = 0
    while i < len(s):
        total = total + load_u8(s, i)
        i = i + 1
    return total

def churn(tag: string, n: int, pad: string) -> int:
    total = 0
    i = 0
    while i < n:
        s = tag + "-" + str(i) + "-" + pad
        total = total + len(s)
        i = i + 1
    return total

def leaf(a: string, b: string, c: string, d: string, pad: string, n: int) -> string:
    m: dict[string] = {"a": a, "b": b, "c": c, "d": d}
    head = "(" + a + ")" + "[" + b + "]"
    got = churn("leaf", n, pad)
    tail = "<" + c + ">{" + d + "}"
    return head + tail + "|" + m["a"] + m["b"] + m["c"] + m["d"] + "|" + str(got)

def mid(tag: string, i: int, pad: string) -> string:
    first = tag + "-head-" + str(i)
    m: dict[string] = {"first": first, "pad": pad}
    nested = leaf("L-" + first, "M-" + pad, str(i * 3) + "-c", "D-" + tag, pad, 700)
    return first + "=>" + m["first"] + "=>" + nested

def one_round(i: int, pad: string) -> string:
    a = "A" + str(i) + "-" + pad
    b = "B-" + pad
    d: dict[string] = {"a": a, "b": b, "i": str(i)}
    head = "[" + a + "|" + b + "]"
    got = churn("round", 700, pad)
    tail = "{" + d["a"] + "|" + d["b"] + "|" + d["i"] + "}"
    return head + tail + str(got)

def rec(depth: int, tag: string, pad: string) -> int:
    mine = "r" + str(depth) + "-" + tag
    dm: dict[string] = {"mine": mine, "tag": tag}
    child = 0
    if depth > 0:
        child = rec(depth - 1, tag + "." + str(depth), pad)
    c = churn("rec", 400, pad)
    ok = 0
    if dm["mine"] == mine:
        ok = ok + 1
    if dm["tag"] == tag:
        ok = ok + 1
    return child + byte_sum(mine) + byte_sum(tag) + len(mine) + len(tag) + c + ok * 1000000

def main() -> int:
    base = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    d1 = base + base
    d2 = d1 + d1
    d3 = d2 + d2
    pad = d3 + d3 + d3 + d3
    print("padlen", len(pad))
    c0 = ax_gc_collection_count()
    a0 = ax_gc_allocated_bytes()
    print("mid", mid("TAG", 5, pad))
    loop_len = 0
    loop_cs = 0
    i = 0
    while i < 8:
        x = one_round(i, pad)
        loop_len = loop_len + len(x)
        loop_cs = loop_cs + byte_sum(x)
        i = i + 1
    print("loop", loop_len, loop_cs)
    print("rec", rec(5, "root", pad))
    auto = ax_gc_collection_count() - c0
    alloc = ax_gc_allocated_bytes() - a0
    ok = ax_gc_collect()
    live = ax_gc_live_bytes()
    print("stats", auto, alloc, ok, live, ax_gc_peak_live_bytes())
    print("DONE")
    return 0
"#;

/// Test 7: many small dicts and TVecs (the regression workload), with a
/// disable/enable window for the auto-GC switch. On the hash-index runtime it
/// runs in ~2 s; the pre-hash runtime needed minutes.
const SMALL_CHURN_SRC: &str = r#"
extern def ax_gc_collect() -> int
extern def ax_gc_live_bytes() -> int
extern def ax_gc_allocated_bytes() -> int
extern def ax_gc_collection_count() -> int
extern def ax_gc_allocation_count() -> int
extern def ax_gc_peak_live_bytes() -> int
extern def ax_gc_disable()
extern def ax_gc_enable()

import * from "stdlib"
import * from "stdlib/tvec"

def dict_churn(n: int, base: int) -> int:
    total = 0
    i = 0
    while i < n:
        d: dict[int] = {}
        j = 0
        while j < 20:
            d["key-" + str(j)] = j * (i + base)
            j = j + 1
        total = total + len(d)
        i = i + 1
    return total

def tvec_churn(n: int) -> int:
    total = 0
    k = 0
    while k < n:
        tv = tvec_new()
        j = 0
        while j < 20:
            tvec_push(ref tv, "t-" + str(j) + "-" + str(k))
            j = j + 1
        total = total + tvec_len(tv)
        k = k + 1
    return total

def main() -> int:
    c0 = ax_gc_collection_count()
    a0 = ax_gc_allocated_bytes()
    total = dict_churn(1200, 0)
    c_dict = ax_gc_collection_count()
    ax_gc_disable()
    total = total + tvec_churn(1200)
    c_disabled = ax_gc_collection_count()
    alloc_phase = ax_gc_allocated_bytes() - a0
    live_disabled = ax_gc_live_bytes()
    ok_off = ax_gc_collect()
    c_collected = ax_gc_collection_count()
    live_off = ax_gc_live_bytes()
    ax_gc_enable()
    total = total + dict_churn(1200, 5000)
    c_enabled = ax_gc_collection_count()
    auto = c_enabled - c0
    alloc = ax_gc_allocated_bytes() - a0
    live_before = ax_gc_live_bytes()
    ok = ax_gc_collect()
    live = ax_gc_live_bytes()
    print("dict-cols", c0, c_dict)
    print("disabled", c_dict, c_disabled, c_collected, ok_off, live_disabled, live_off)
    print("enabled", c_collected, c_enabled)
    print("stats", auto, alloc, alloc_phase, live_before, ok, live, ax_gc_peak_live_bytes())
    print("total", total)
    print("DONE")
    return 0
"#;

/// Test 8: redirected malloc/realloc/free, Vec growth + vec_free, StrBuf
/// growth, and arena `with` lifetimes with explicit collections in between.
const ALLOCATOR_SRC: &str = r#"
extern def ax_gc_collect() -> int
extern def ax_gc_live_bytes() -> int
extern def ax_gc_allocated_bytes() -> int
extern def ax_gc_collection_count() -> int
extern def ax_gc_allocation_count() -> int
extern def ax_gc_peak_live_bytes() -> int

import * from "stdlib"
import * from "stdlib/arena"

def main() -> int:
    base = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    d1 = base + base
    d2 = d1 + d1
    d3 = d2 + d2
    pad = d3 + d3 + d3 + d3
    print("padlen", len(pad))

    ax_gc_collect()
    before = ax_gc_live_bytes()
    p = malloc(64)
    j = 0
    while j < 64:
        store_u8(p, j, 65 + j % 26)
        j = j + 1
    l1 = ax_gc_live_bytes()
    q = realloc(p, 4096)
    ok = 1
    j = 0
    while j < 64:
        if load_u8(q, j) != 65 + j % 26:
            ok = 0
        j = j + 1
    l2 = ax_gc_live_bytes()
    j = 64
    while j < 4096:
        store_u8(q, j, 97)
        j = j + 1
    r = realloc(q, 128)
    ok2 = 1
    j = 0
    while j < 64:
        if load_u8(r, j) != 65 + j % 26:
            ok2 = 0
        j = j + 1
    if load_u8(r, 127) != 97:
        ok2 = 0
    l3 = ax_gc_live_bytes()
    free(r)
    l4 = ax_gc_live_bytes()
    print("malloc", ok, ok2, l1 - before, l2 - before, l3 - before, l4 - before)

    ax_gc_collect()
    lv0 = ax_gc_live_bytes()
    v = vec_new()
    j = 0
    while j < 5000:
        v = vec_push(v, j * 3)
        j = j + 1
    v_sum = 0
    j = 0
    while j < vec_len(v):
        v_sum = v_sum + vec_get(v, j)
        j = j + 1
    print("vec", vec_len(v), vec_get(v, 0), vec_get(v, 4999), v_sum)
    vec_free(v)
    lv1 = ax_gc_live_bytes()
    print("vecfree", lv1 - lv0)

    sb = sb_new(16)
    j = 0
    while j < 300:
        sb = sb_str(sb, "abc")
        j = j + 1
    text = sb_text(sb)
    print("sb", len(text), text[0:9], text[len(text) - 6:])

    abad = 0
    last = ""
    i = 0
    while i < 80:
        with arena_new_cap(1024) as a:
            s = arena_concat3(a, "arena-", arena_from_int(a, i), "-payload-" + pad)
            j = 0
            while j < 8:
                ap = arena_alloc(a, 4096)
                store_u8(ap, 0, 65 + j % 26)
                j = j + 1
            kept = arena_keep(s)
            if ax_gc_collect() != 1:
                abad = abad + 1
            if kept != "arena-" + str(i) + "-payload-" + pad:
                abad = abad + 1
        if kept != "arena-" + str(i) + "-payload-" + pad:
            abad = abad + 1
        last = kept
        i = i + 1
    print("arena", abad, len(last), last[0:6], last[len(last) - 7:])

    ok3 = ax_gc_collect()
    live = ax_gc_live_bytes()
    print("end", ok3, live, ax_gc_collection_count(), ax_gc_allocated_bytes(), ax_gc_peak_live_bytes())
    print("DONE")
    return 0
"#;

// ---------------------------------------------------------------------------
// 1. ordinary string operations are reclaimed automatically
// ---------------------------------------------------------------------------

/// 200,000 iterations of `s = "item-" + str(i) + "-padding..."` and an
/// f-string with a slice: no explicit collection inside the loop. The driver
/// allocates ~46 MB, the runtime runs dozens of automatic sweeps on its own,
/// and live bytes stay well under a few MiB both during and after the loop.
/// The exact length sum and the last formatted line pin the content.
#[test]
fn strings_are_reclaimed_automatically() {
    let out = run_driver(STRINGS_SRC);

    let base = ints(line(&out, "base "));
    assert_eq!(base.len(), 1, "base line: {out}");
    // The collector only sweeps when it could establish a reliable stack top.
    if cfg!(any(windows, target_os = "linux")) {
        assert_eq!(
            base[0], 1,
            "the runtime must find a reliable stack base on this platform; output:\n{out}"
        );
    }

    let auto = ints(line(&out, "auto "));
    assert_eq!(auto.len(), 2, "auto line: {out}");
    let (c0, c_auto) = (auto[0], auto[1]);
    assert!(
        c_auto > c0 && c_auto >= 1,
        "the string loop must trigger AUTOMATIC collections (no explicit collect was called); \
         collection counts before/after the loop: {c0}/{c_auto}\n{out}"
    );

    let alloc = ints(line(&out, "alloc "));
    assert_eq!(alloc.len(), 1, "alloc line: {out}");
    let alloc = alloc[0];
    assert!(
        alloc >= 16 * 1024 * 1024,
        "expected the 200k-iteration string loop to allocate many MiB, got {alloc} bytes\n{out}"
    );

    let live = ints(line(&out, "live "));
    assert_eq!(live.len(), 4, "live line: {out}");
    let (live_loop, live_after, peak_live, threshold) = (live[0], live[1], live[2], live[3]);
    assert!(
        live_loop < 4 * 1024 * 1024,
        "live bytes right after the loop should already be bounded by the auto GC; got {live_loop}\n{out}"
    );
    assert!(
        live_after < 2 * 1024 * 1024,
        "live bytes after an explicit collect should be tiny; got {live_after} (allocated {alloc})\n{out}"
    );
    assert!(
        live_after < live_loop,
        "the explicit collect should reclaim the leftover garbage: before={live_loop}, after={live_after}\n{out}"
    );
    assert!(
        peak_live < 8 * 1024 * 1024,
        "peak live bytes should stay bounded (one GC threshold, not the allocated total); got {peak_live}\n{out}"
    );
    assert!(threshold > 0, "threshold line: {out}");

    let counts = ints(line(&out, "counts "));
    assert_eq!(counts.len(), 3, "counts line: {out}");
    assert_eq!(counts[0], 1, "ax_gc_collect() must report that a sweep ran\n{out}");
    assert!(
        counts[1] > 500_000,
        "expected > 500k allocations from 200k concat/f-string iterations; got {}\n{out}",
        counts[1]
    );
    assert!(
        counts[2] > c_auto,
        "the explicit collect must be counted after the automatic sweeps; {counts:?}\n{out}"
    );

    let (want_total, want_last) = string_loop_expected(200_000);
    assert_eq!(
        ints(line(&out, "total ")),
        vec![want_total],
        "the sum of every line length must match Rust's reconstruction (collected strings must be intact)\n{out}"
    );
    expect_line(&out, &format!("last {want_last}"));
    expect_line(&out, "DONE");

    eprintln!(
        "gc_auto strings: auto_collections={c_auto} allocated={alloc} live_after_loop={live_loop} \
         live_after_collect={live_after} peak_live={peak_live} threshold={threshold} allocations={}",
        counts[1]
    );
}

// ---------------------------------------------------------------------------
// 2. OS-level evidence: a large allocation loop keeps peak RSS bounded
// ---------------------------------------------------------------------------

/// 120,000 x ~1 KB strings (~117 MiB allocated) with no explicit collection.
/// Peak resident memory is sampled from the OS every 2 ms: Windows
/// `PeakWorkingSetSize`, Linux `VmHWM`. A leaking allocator would need >117 MiB
/// of resident memory; the GC run stays around 6 MiB.
#[test]
fn large_string_churn_keeps_peak_rss_bounded() {
    let (out, peak) = run_driver_with_peak(RSS_SRC);

    let pad = ints(line(&out, "pad "));
    assert_eq!(pad, vec![960], "pad literal length drift; output:\n{out}");

    let alloc = ints(line(&out, "alloc "));
    assert_eq!(alloc.len(), 1, "alloc line: {out}");
    let alloc = alloc[0];
    assert!(
        alloc >= 100_000_000,
        "expected the RSS driver to allocate >= 100 MB of strings, got {alloc}\n{out}"
    );

    let cols = ints(line(&out, "collections "));
    assert_eq!(cols.len(), 3, "collections line: {out}");
    assert!(
        cols[1] > cols[0] && cols[1] >= 1,
        "automatic collections must fire during the RSS loop; collection counts: {cols:?}\n{out}"
    );

    let live = ints(line(&out, "live "));
    assert_eq!(live.len(), 3, "live line: {out}");
    assert!(live[0] < 4 * 1024 * 1024, "live before collect: {}\n{out}", live[0]);
    assert!(live[1] < 2 * 1024 * 1024, "live after collect: {}\n{out}", live[1]);
    assert!(live[2] < 8 * 1024 * 1024, "peak live bytes: {}\n{out}", live[2]);

    assert_eq!(
        ints(line(&out, "total ")),
        vec![116_528_890],
        "sum of every generated string length\n{out}"
    );
    // len(s)=972, s[0:5]="item-", s[len-4:]="cdef", explicit collect returns 1
    expect_line(&out, "last 972 item- cdef 1");
    expect_line(&out, "DONE");

    if cfg!(any(windows, target_os = "linux")) {
        let peak = peak.expect("peak memory sample unavailable on this platform");
        eprintln!(
            "gc_auto rss: allocated={alloc} bytes ({:.1} MiB), OS peak RSS={:.1} MiB, \
             auto_collections={} live_after_collect={}",
            alloc as f64 / (1024.0 * 1024.0),
            peak as f64 / (1024.0 * 1024.0),
            cols[1],
            live[1]
        );
        // 117 MiB allocated; a non-reclaiming allocator would have to be
        // resident for most of that. 64 MiB leaves a wide margin for libc
        // caching / process baseline and is still less than half the total.
        assert!(
            peak < 64 * 1024 * 1024,
            "OS peak RSS {peak} bytes ({:.1} MiB) should stay under 64 MiB while {:.1} MiB of strings \
             are allocated (with automatic collection)",
            peak as f64 / (1024.0 * 1024.0),
            alloc as f64 / (1024.0 * 1024.0)
        );
        assert!(
            peak < (alloc as u64) / 2,
            "OS peak RSS {peak} bytes should stay far below the {alloc} bytes allocated"
        );
    } else {
        eprintln!(
            "gc_auto rss: OS peak sampling is unsupported on this platform; \
             counter-based bounds only (allocated={alloc}, live_after_collect={})",
            live[1]
        );
    }
}

// ---------------------------------------------------------------------------
// 3. dict / set / Vec / TVec growth and discard + live values survive GC
// ---------------------------------------------------------------------------

/// 100 dicts, 80 Vecs, 80 sets and 80 TVecs, each holding big payload strings
/// and immediately discarded: the heap handle and everything reachable only
/// through it become garbage. After three forced collections live bytes are
/// ~31 KiB while ~2.9 MB were allocated. A live dict, Vec, set and two TVecs
/// (one of strings, one of ints) are kept across the collections and read back
/// with exact content comparisons.
#[test]
fn dict_set_vec_tvec_churn_is_reclaimed_and_live_values_survive() {
    let out = run_driver(CONTAINERS_SRC);
    expect_line(&out, "pad 2048");

    let stats = ints(line(&out, "stats "));
    assert_eq!(stats.len(), 8, "stats line: {out}");
    let auto = stats[0];
    let alloc = stats[1];
    let (ok1, ok2, ok3) = (stats[2], stats[3], stats[4]);
    let live = stats[5];
    let peak = stats[6];
    let total_collections = stats[7];

    assert!(
        auto >= 1,
        "container churn allocated ~2.9 MB and must have triggered automatic collections; got {auto}\n{out}"
    );
    assert!(
        alloc >= 2_000_000,
        "expected > 2 MB allocated by the dict/Vec/set/TVec discard loops; got {alloc}\n{out}"
    );
    assert_eq!(
        (ok1, ok2, ok3),
        (1, 1, 1),
        "each of the three forced ax_gc_collect() calls must run\n{out}"
    );
    assert!(
        live < 1_000_000,
        "live bytes after forced collections must be bounded (only the kept values); got {live}, \
         allocated {alloc}\n{out}"
    );
    assert!(
        live * 8 < alloc,
        "live bytes ({live}) should be far below allocated ({alloc})\n{out}"
    );
    assert!(
        peak < 8 * 1024 * 1024,
        "peak live bytes should stay near the 1 MiB threshold, not grow with allocated bytes; got {peak}\n{out}"
    );
    assert!(
        total_collections >= auto + 3,
        "collection count {total_collections} must include the {auto} automatic + 3 explicit sweeps\n{out}"
    );

    // The cumulative allocated-byte counter grows monotonically through the
    // dict -> vec -> set -> tvec phases, and the last stage equals the total.
    let stage_allocs: Vec<i64> = ["dict ", "vec ", "set ", "tvec "]
        .iter()
        .map(|prefix| ints(line(&out, prefix))[1])
        .collect();
    assert!(
        stage_allocs.windows(2).all(|w| w[0] <= w[1]),
        "allocated bytes should grow through dict/vec/set/tvec: {stage_allocs:?}\n{out}"
    );
    assert_eq!(
        stage_allocs[3], alloc,
        "the final stage's allocated delta should equal the total at the stats line\n{out}"
    );

    // The live values, read after all three forced collections.
    expect_line(&out, "kd 3 true true true");
    expect_line(&out, "kv 3 true true 41");
    expect_line(&out, "ks 2 true true false");
    expect_line(&out, "kt 2 true true 2 55 66");
    assert_eq!(
        ints(line(&out, "total ")),
        vec![big_container_total_expected()],
        "the sum of every value length over the four discard loops\n{out}"
    );
    expect_line(&out, "DONE");

    eprintln!(
        "gc_auto containers: auto_collections={auto} allocated={alloc} live_after_collect={live} \
         peak_live={peak} stage_allocations={stage_allocs:?}"
    );
}

// ---------------------------------------------------------------------------
// 4. cyclic enum <-> dict garbage is traced and reclaimed
// ---------------------------------------------------------------------------

/// `make_cycle` builds `d = {}; n = Node.Link(d); d["self"] = n` (an
/// enum -> dict -> enum cycle), plus a Leaf and a big key so 600 cycles
/// allocate > 1 MB. The discarded cycles must be swept: live bytes after a
/// forced collect are only the one kept cycle (~7 KiB), not proportional to
/// iterations, while allocated grows to ~2.8 MB over two rounds. The kept cycle
/// survives collections *and* a second churn round that reuses freed memory;
/// `check_cycle` follows `children["self"]` through three levels.
#[test]
fn cyclic_enum_dict_graphs_are_collected_while_a_live_cycle_survives() {
    let out = run_driver(CYCLES_SRC);
    expect_line(&out, "padlen 2048");

    let p1 = ints(line(&out, "phase1 "));
    assert_eq!(p1.len(), 6, "phase1 line: {out}");
    let (auto1, alloc1, live_before, ok1, live1, peak) = (
        p1[0], p1[1], p1[2], p1[3], p1[4], p1[5],
    );
    assert!(auto1 >= 1, "cycle churn should trigger automatic collections; got {auto1}\n{out}");
    assert!(
        alloc1 >= 1_000_000,
        "600 cycles with big dict keys should allocate >= 1 MB; got {alloc1}\n{out}"
    );
    assert_eq!(ok1, 1, "forced collection after the first cycle batch must run\n{out}");
    assert!(
        live1 < 1_000_000,
        "dead cycles must be reclaimed: live bytes {live1} after forced collect, allocated {alloc1}\n{out}"
    );
    assert!(
        live1 * 8 < alloc1,
        "live bytes ({live1}) must not be proportional to allocations ({alloc1})\n{out}"
    );
    assert!(
        peak < 8 * 1024 * 1024,
        "peak live bytes should stay bounded; got {peak}\n{out}"
    );
    // A live cycle was allocated before the churn; live_before includes it.
    assert!(
        live_before < 4 * 1024 * 1024,
        "live bytes before the forced collect should remain bounded; got {live_before}\n{out}"
    );

    let p2 = ints(line(&out, "phase2 "));
    assert_eq!(p2.len(), 7, "phase2 line: {out}");
    let (auto2, alloc2, ok2, ok3, live2, live3, total_collections) = (
        p2[0], p2[1], p2[2], p2[3], p2[4], p2[5], p2[6],
    );
    assert!(
        auto2 >= auto1,
        "cumulative collection count should not go backwards: {auto1} -> {auto2}\n{out}"
    );
    assert!(
        alloc2 >= 2_000_000,
        "two rounds of 600 cycles should allocate >= 2 MB; got {alloc2}\n{out}"
    );
    assert_eq!((ok2, ok3), (1, 1), "forced collections after the second batch must run\n{out}");
    assert!(
        live2 < 1_000_000 && live3 < 1_000_000,
        "live bytes after the second batch (and after the freed memory was reused) must stay under 1 MiB; \
         got live2={live2}, live3={live3}, allocated {alloc2}\n{out}"
    );
    assert!(
        live3 * 10 < alloc2,
        "live bytes ({live3}) must not be proportional to allocated bytes ({alloc2})\n{out}"
    );
    assert!(
        total_collections >= auto2 + 2,
        "collection count {total_collections} must include the 2 explicit sweeps after auto2={auto2}\n{out}"
    );

    expect_line(&out, "keep 1");
    expect_line(&out, "DONE");

    eprintln!(
        "gc_auto cycles: phase1 auto={auto1} allocated={alloc1} live_after_collect={live1} peak_live={peak}; \
         phase2 auto={auto2} allocated={alloc2} live_after_collect={live3}"
    );
}

// ---------------------------------------------------------------------------
// 5. cross-feature roots survive forced collections
// ---------------------------------------------------------------------------

/// Closures (heap environment), a suspended generator (heap frame + prefix +
/// already-yielded strings), trait boxes in a local/array/dict with dynamic
/// dispatch, `ReflectValue` boxes for a struct/array/tuple, and a struct /
/// array / tuple bundle holding strings and dicts are all created before three
/// rounds of ~2.5 MB churn + forced collect. Every value is read back after
/// those collections with exact expected content. Live bytes after the final
/// collect are ~42 KiB against ~7.6 MB allocated.
#[test]
fn cross_feature_roots_survive_forced_collections() {
    let out = run_driver(CROSS_FEATURE_SRC);
    expect_line(&out, "padlen 2048");

    let stats = ints(line(&out, "stats "));
    assert_eq!(stats.len(), 8, "stats line: {out}");
    let auto = stats[0];
    let alloc = stats[1];
    let churn_total = stats[2];
    let (ok1, ok2, ok3) = (stats[3], stats[4], stats[5]);
    let live = stats[6];
    let peak = stats[7];

    assert!(auto >= 1, "cross-feature churn must trigger automatic collections; got {auto}\n{out}");
    assert!(
        alloc >= 4_000_000,
        "three churn rounds should allocate >= 4 MB; got {alloc}\n{out}"
    );
    assert_eq!(
        churn_total,
        3 * churn_sum("garbage", 1200),
        "the helper's length sum must match Rust's reconstruction\n{out}"
    );
    assert_eq!(
        (ok1, ok2, ok3),
        (1, 1, 1),
        "the three forced collections after the churn must each run\n{out}"
    );
    assert!(
        live < 1_000_000,
        "live bytes after the forced collections should hold only the kept roots (~42 KiB); got {live}, \
         allocated {alloc}\n{out}"
    );
    assert!(
        live * 20 < alloc,
        "kept roots ({live} live bytes) must be far below allocated ({alloc})\n{out}"
    );
    assert!(
        peak < 8 * 1024 * 1024,
        "peak live bytes should stay bounded near the GC threshold; got {peak}\n{out}"
    );

    // Closures: local, passed through a helper, and a closure stored in a struct.
    expect_line(&out, "closure true true true true");
    // Generator: two values pulled before the GC rounds, a third and the rest
    // after; the frame must still hold its big prefix and the exact next index.
    expect_line(&out, "gen true true true 1 6 true");
    // Trait boxes: local, array elements, and a dict value, all dynamic dispatch.
    expect_line(&out, "trait true true true true");
    // Reflection boxes: struct (x, y, string field), array of strings, tuple.
    expect_line(&out, "refl-point true true 7 9 true");
    expect_line(&out, "refl-array true 3 true true");
    expect_line(&out, "refl-tuple true 2 true 17");
    // Struct/array/tuple containers holding strings and dicts.
    expect_line(&out, "bundle true 314 42 true true true 77");
    expect_line(&out, "containers true true true 1 true");
    expect_line(&out, "DONE");

    eprintln!(
        "gc_auto cross-feature: auto_collections={auto} allocated={alloc} live_after_collect={live} \
         peak_live={peak} churn_sum={churn_total}"
    );
}

// ---------------------------------------------------------------------------
// 6. stack / register root stress, built at O3 (default) and O0
// ---------------------------------------------------------------------------

/// Nested calls hold strings and dicts only in locals, arguments and
/// temporaries while a helper (`churn`) allocates ~1.4 MB and triggers GC:
/// `leaf` keeps 4 args + a dict + a concatenated head across its churn; `mid`
/// holds `first` and a dict across a call to `leaf` whose arguments are fresh
/// temporaries; `one_round` builds two ~2 KB strings and a dict then churns
/// inside a larger concatenation; `rec` recurses 6 deep, each frame keeping
/// `mine`, `tag` and a dict alive across the recursive call and its own churn.
/// The exact mid string, per-round length sum and byte checksum, and the
/// recursive checksum are reconstructed in Rust. The same source is built at
/// O3 (default) and O0; both must produce identical verified outputs.
#[test]
fn stack_and_register_roots_survive_gc_at_o3_and_o0() {
    let pad = pad_expected();
    assert_eq!(pad.len() as i64, PAD_LEN, "Rust pad reconstruction is 2048 bytes");
    let want_mid = format!("mid {}", mid_expected("TAG", 5, &pad));
    let rounds: Vec<String> = (0..8).map(|i| round_expected(i, &pad)).collect();
    let want_loop = format!(
        "loop {} {}",
        rounds.iter().map(|s| s.len() as i64).sum::<i64>(),
        rounds.iter().map(|s| byte_sum(s)).sum::<i64>()
    );
    let want_rec = format!("rec {}", rec_expected(5, "root"));

    for (opt, label) in [(true, "O3"), (false, "O0")] {
        let started = Instant::now();
        let out = run_driver_opt(STACK_ROOTS_SRC, opt);
        let elapsed = started.elapsed();

        expect_line(&out, "padlen 2048");
        expect_line(&out, &want_mid);
        expect_line(&out, &want_loop);
        expect_line(&out, &want_rec);

        let stats = ints(line(&out, "stats "));
        assert_eq!(stats.len(), 5, "{label} stats line: {out}");
        let (auto, alloc, ok, live, peak) = (stats[0], stats[1], stats[2], stats[3], stats[4]);
        assert!(
            auto >= 1,
            "{label}: the helper churn must trigger automatic collections while the caller's locals / \
             arguments / temporaries are held across the call; got {auto}\n{out}"
        );
        assert!(
            alloc >= 8_000_000,
            "{label}: expected >= 8 MB allocated by the churn helpers; got {alloc}\n{out}"
        );
        assert_eq!(ok, 1, "{label}: the final explicit collect must run\n{out}");
        assert!(
            live < 1_000_000,
            "{label}: live bytes after the forced collect should be small; got {live} (allocated {alloc})\n{out}"
        );
        assert!(
            peak < 8 * 1024 * 1024,
            "{label}: peak live bytes should stay bounded; got {peak}\n{out}"
        );
        expect_line(&out, "DONE");

        eprintln!(
            "gc_auto stack roots ({label}): auto_collections={auto} allocated={alloc} \
             live_after_collect={live} peak_live={peak} elapsed={elapsed:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 7. moderate small-object dict / TVec churn (quadratic-lookup regression guard)
// ---------------------------------------------------------------------------

/// 1200 dicts x 20 string keys, 1200 TVecs x 20 small strings, and another 1200
/// dicts, with `ax_gc_disable()` before the TVec batch and `ax_gc_enable()`
/// after an explicit collect. The workload is deliberately the pattern that
/// exposed the pre-hash O(n²) exact lookup (every allocation dirtied the sorted
/// index and every realloc/free rebuilt it): it took minutes before the
/// incremental hash table and about 2 s now. The 60 s wall-clock guard kills
/// and fails the child if that regression returns; all correctness checks are
/// independent of the exact timings.
///
/// Also pins the automatic-GC switch: while disabled, the collection count
/// does not move and garbage accumulates (> 1 MiB live); an explicit
/// `ax_gc_collect()` still runs while disabled and reclaims it; after enabling,
/// automatic collection resumes; the final forced collect leaves tiny live bytes.
#[test]
fn many_small_dicts_and_tvecs_are_reclaimed_without_quadratic_slowdown() {
    let (out, elapsed) = run_driver_with_timeout(SMALL_CHURN_SRC, Duration::from_secs(60));

    let dict_cols = ints(line(&out, "dict-cols "));
    assert_eq!(dict_cols.len(), 2, "dict-cols line: {out}");
    let (c0, c_dict) = (dict_cols[0], dict_cols[1]);
    assert!(
        c_dict > c0 && c_dict >= 1,
        "the 1200-dict loop must trigger automatic collections; counts {c0} -> {c_dict}\n{out}"
    );

    let dis = ints(line(&out, "disabled "));
    assert_eq!(dis.len(), 6, "disabled line: {out}");
    let (c_dict_seen, c_disabled, c_collected, ok_off, live_disabled, live_off) =
        (dis[0], dis[1], dis[2], dis[3], dis[4], dis[5]);
    assert_eq!(c_dict_seen, c_dict, "count before disabling changed unexpectedly\n{out}");
    assert_eq!(
        c_disabled, c_dict,
        "ax_gc_disable() must suppress automatic collections during the 1200-TVec churn; \
         count moved from {c_dict} to {c_disabled}\n{out}"
    );
    assert_eq!(
        c_collected,
        c_disabled + 1,
        "an explicit ax_gc_collect() must still run while automatic GC is disabled\n{out}"
    );
    assert_eq!(ok_off, 1, "the disabled-state explicit collect must report that it ran\n{out}");
    assert!(
        live_disabled > 1_000_000,
        "with auto-GC disabled the discarded TVecs must accumulate > 1 MiB of live bytes; got {live_disabled}\n{out}"
    );
    assert!(
        live_off < 256 * 1024,
        "the explicit collect while disabled must reclaim the accumulated garbage; live={live_off}\n{out}"
    );
    assert!(
        live_disabled > 10 * live_off,
        "disabled-state garbage ({live_disabled}) should dwarf the post-collect live set ({live_off})\n{out}"
    );

    let en = ints(line(&out, "enabled "));
    assert_eq!(en.len(), 2, "enabled line: {out}");
    let (c_collected_seen, c_enabled) = (en[0], en[1]);
    assert_eq!(c_collected_seen, c_collected, "count before enabling changed unexpectedly\n{out}");
    assert!(
        c_enabled > c_collected,
        "after ax_gc_enable() the next 1200-dict churn must trigger automatic collections again; \
         count stayed at {c_enabled}\n{out}"
    );

    let stats = ints(line(&out, "stats "));
    assert_eq!(stats.len(), 7, "stats line: {out}");
    let (auto, alloc, alloc_phase, live_before, ok, live, peak) = (
        stats[0], stats[1], stats[2], stats[3], stats[4], stats[5], stats[6],
    );
    assert!(auto >= 1, "expected automatic collections across the run; got {auto}\n{out}");
    assert!(
        alloc >= 6_000_000,
        "three 1200-item churn phases should allocate >= 6 MB; got {alloc}\n{out}"
    );
    assert!(
        alloc_phase >= 4_000_000,
        "the dict + TVec phases should have allocated >= 4 MB; got {alloc_phase}\n{out}"
    );
    assert!(
        live_before < 1_000_000,
        "live bytes before the final forced collect must be bounded; got {live_before}\n{out}"
    );
    assert_eq!(ok, 1, "the final explicit collect must run\n{out}");
    assert!(
        live < 256 * 1024,
        "the final forced collect should leave almost nothing live; got {live}, allocated {alloc}\n{out}"
    );
    assert!(
        live * 10 < alloc,
        "live bytes ({live}) should be far below allocated ({alloc})\n{out}"
    );
    assert!(
        peak < 8 * 1024 * 1024,
        "peak live bytes should stay bounded even during the disabled window; got {peak}\n{out}"
    );
    assert!(
        peak >= live_disabled,
        "peak live bytes ({peak}) must be at least the measured disabled-window live set ({live_disabled})\n{out}"
    );

    assert_eq!(
        ints(line(&out, "total ")),
        vec![72_000],
        "1200*20 dict entries + 1200*20 TVec entries + 1200*20 dict entries\n{out}"
    );
    expect_line(&out, "DONE");

    eprintln!(
        "gc_auto small churn: dicts=1200+1200 tvecs=1200 elapsed={elapsed:?} allocated={alloc} \
         auto_collections={auto} live_disabled={live_disabled} live_after_collect={live} peak_live={peak}"
    );
    // 60 s is ~30x the measured ~2 s runtime; the pre-hash runtime took minutes.
    assert!(
        elapsed < Duration::from_secs(60),
        "1200 dicts + 1200 TVecs took {elapsed:?}; expected a few seconds after the exact-lookup hash \
         index -- check for a quadratic rebuild of the live index"
    );
}

// ---------------------------------------------------------------------------
// 8. malloc / realloc / free, Vec growth + vec_free, StrBuf, arena with GC
// ---------------------------------------------------------------------------

/// Exercises the GC integration with the rest of the allocator-using stdlib:
///   * `malloc(64)` -> `realloc(4096)` -> `realloc(128)` -> `free`: written
///     bytes survive the moves, and `ax_gc_live_bytes()` tracks the payload
///     sizes exactly (64, 4096, 128, then back to the starting value).
///   * `vec_push` growth over 5000 slots (sum verified), then `vec_free`
///     returns live bytes to the pre-Vec value.
///   * `StrBuf` growth (`sb_str` + `sb_text`).
///   * 80 `with arena_new_cap(1024) as a:` regions, each allocating 8 x 4 KiB
///     arena blocks, calling `arena_keep` and an explicit `ax_gc_collect()`
///     while the arena is open, and checking the kept string both inside the
///     with-block and after `Arena.close` freed the chunks. `arena_close` goes
///     through the redirected `free`, so the GC's explicit-free path has to
///     recognise GC blocks.
#[test]
fn malloc_realloc_free_vec_strbuf_and_arena_coexist_with_gc() {
    let out = run_driver(ALLOCATOR_SRC);
    expect_line(&out, "padlen 2048");

    let m = ints(line(&out, "malloc "));
    assert_eq!(m.len(), 6, "malloc line: {out}");
    assert_eq!(
        m[..2].to_vec(),
        vec![1, 1],
        "realloc must preserve the written bytes across growth and shrink\n{out}"
    );
    assert_eq!(
        m[2..].to_vec(),
        vec![64, 4096, 128, 0],
        "live bytes must track malloc(64) -> realloc(4096) -> realloc(128) -> free(r) exactly; \
         deltas were {:?}\n{out}",
        &m[2..]
    );

    // 5000 slots: sum of 3*i = 3 * 4999 * 5000 / 2 = 37,492,500; first 0, last 14997.
    expect_line(&out, "vec 5000 0 14997 37492500");
    expect_line(&out, "vecfree 0");

    // StrBuf: 300 x "abc" = 900 bytes of text.
    expect_line(&out, "sb 900 abcabcabc abcabc");

    // 80 arenas, none bad; the last kept string is "arena-79-payload-<2048-byte pad>"
    // (6 + 2 + 9 + 2048 = 2065 bytes), beginning "arena-" and ending "9abcdef".
    expect_line(&out, "arena 0 2065 arena- 9abcdef");

    let end = ints(line(&out, "end "));
    assert_eq!(end.len(), 5, "end line: {out}");
    let (ok3, live, collections, allocated, peak) = (end[0], end[1], end[2], end[3], end[4]);
    assert_eq!(ok3, 1, "the final explicit collect must run\n{out}");
    assert!(
        live < 1_000_000,
        "live bytes after the arena loop + final collect should be small; got {live}\n{out}"
    );
    assert!(
        collections >= 81,
        "expected at least the 80 in-arena explicit collects plus the final collect; got {collections}\n{out}"
    );
    assert!(
        allocated >= 2_000_000,
        "the arena/Vec/StrBuf driver should have allocated >= 2 MB; got {allocated}\n{out}"
    );
    assert!(
        peak < 8 * 1024 * 1024,
        "peak live bytes should stay bounded; got {peak}\n{out}"
    );
    expect_line(&out, "DONE");

    eprintln!(
        "gc_auto allocator/arena: malloc_live_deltas=64,4096,128,0 vec_sum=37492500 \
         vecfree_live_delta=0 arena_bad=0 final_live={live} collections={collections} allocated={allocated} peak_live={peak}"
    );
}
