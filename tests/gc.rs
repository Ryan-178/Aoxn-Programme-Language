//! language-gaps A3 — deterministic region memory (`stdlib/arena.ax`).
//!
//! A3's complaint is that string `+`, `str()`, slices and dict / set handles
//! allocate on libc's heap and are never freed: Aoxn still has no tracing GC.
//! `stdlib/arena.ax` is the deterministic alternative the gap note names (a
//! chunked bump allocator released at a known boundary). It plugs into the
//! existing C6 `with` protocol — `def Arena.close(self: Arena)` runs on every
//! exit path — and into an explicit `arena_reset` for long-lived loops.
//!
//! These tests cover:
//!   * `arena_reset_recycles_memory_bounded_loop`: many allocations + reset
//!     keep a bounded footprint while `arena_served` grows by megabytes (and
//!     the same loop WITHOUT reset makes `arena_cap` grow by the same amount);
//!     evidence via the arena's own allocator counters.
//!   * `arena_strings_blocks_and_builder`: correctness of every arena
//!     primitive — NUL-terminated strings, stable addresses, clamping slices,
//!     int formatting (incl. INT64_MIN), raw allocation/alignment, `ABuf`.
//!   * `arena_keep_outlives_reset_and_close`: the explicit escape hatch.
//!   * `with_arena_closes_on_every_exit_path`: `with` release on normal end,
//!     return, raise (own and callee-propagated), break / continue, nested
//!     scopes, and `Arena.reset`.
//!   * `arena_close_and_with_release_under_a_bounded_peak`: the OS-level
//!     evidence — 400 MiB of arena chunks are allocated and released through
//!     `with` + `return`, `with` + `raise`, and explicit `arena_close`; the
//!     child process's peak resident memory has to stay far below that.

use std::{
    fs,
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// one scratch directory per driver, per process: the tests run in parallel
static DRIVER: AtomicUsize = AtomicUsize::new(0);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// compile an Aoxn source with the in-process pipeline into a scratch exe
fn build_driver(src: &str) -> (PathBuf, PathBuf) {
    let dir = root()
        .join("target")
        .join(format!("gc-test-{}-{}", std::process::id(), DRIVER.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("gc_driver.ax");
    fs::write(&src_path, src).unwrap();
    let exe = dir.join(format!("gc_driver{EXE}"));
    aoxn::build_paths_opts(&[src_path.display().to_string()], &exe, true, &[], &[])
        .unwrap_or_else(|d| panic!("gc driver failed: {d:?}"));
    (dir, exe)
}

/// compile + run; answer stdout, assert a clean exit
fn run_driver(src: &str) -> String {
    let (dir, exe) = build_driver(src);
    let out = Command::new(&exe).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "exit {:?}, stderr: {stderr}", out.status.code());
    stdout
}

/// Peak resident memory of `pid`, in bytes, sampled from the OS.
///
/// Windows: `K32GetProcessMemoryInfo(...).PeakWorkingSetSize` (kernel32; no
/// extra library needed). Linux: `VmHWM` in `/proc/<pid>/status`. Elsewhere
/// (macOS) this reports `None` and the memory test only keeps its
/// counter / output assertions.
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
    let (dir, exe) = build_driver(src);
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
// 1. many allocations + reset stay in a bounded footprint (allocator counters)
// ---------------------------------------------------------------------------

/// 3000 rounds x 40 (`arena_from_int` + `arena_concat` + `arena_concat3`):
/// 9,600,000 payload bytes are handed out while the arena keeps the SAME
/// four 4 KiB chunks it had after a 300-iteration warm-up (16,384 bytes
/// total). The identical 300-round loop on an arena that is never reset makes
/// `arena_cap` grow past 900,000 bytes — reset is what makes the difference.
/// Every one of the 120,000 strings is checked for the right length and
/// folded into a byte checksum compared against a Rust-side reconstruction,
/// so reuse cannot silently read stale or overwritten memory (the multi-chunk
/// overwrite bug that motivated the per-chunk bump pointers is described in
/// `stdlib/arena.ax`).
#[test]
fn arena_reset_recycles_memory_bounded_loop() {
    let out = run_driver(
        r#"
import * from "stdlib"
import * from "stdlib/arena"

def main() -> int:
    a = arena_new_cap(4096)

    # warm-up generation: gives the arena the chunks every round will reuse
    w = 0
    while w < 300:
        arena_concat(a, "warm-", arena_from_int(a, w))
        w = w + 1
    cap0 = arena_cap(a)
    chunks0 = arena_chunks(a)
    r0 = arena_reset(a)
    print("warm", cap0, chunks0, r0, arena_used(a), arena_resets(a))

    served0 = arena_served(a)
    rounds = 3000
    per = 40
    bad = 0
    total = 0
    cs = 0
    r = 0
    while r < rounds:
        j = 0
        while j < per:
            id = arena_from_int(a, r * per + j)
            head = arena_concat(a, "item-", id)
            line = arena_concat3(a, head, ":", "0123456789abcdef")
            ln = len(line)
            if ln != len(id) + 22:
                bad = bad + 1
            total = total + ln
            k = 0
            while k < ln:
                cs = (cs * 131 + load_u8(line, k)) % 1000000007
                k = k + 1
            j = j + 1
        arena_reset(a)
        r = r + 1
    print("bad", bad)
    print("total", total)
    print("cs", cs)
    print("served", arena_served(a) - served0)
    print("cap", cap0, arena_cap(a), arena_chunks(a), chunks0)
    print("after", arena_used(a), arena_resets(a))

    # the contrast: the same 300 rounds on an arena that is never reset
    b = arena_new_cap(4096)
    r = 0
    while r < 300:
        j = 0
        while j < 40:
            id = arena_from_int(b, r * 40 + j)
            head = arena_concat(b, "item-", id)
            line = arena_concat3(b, head, ":", "0123456789abcdef")
            j = j + 1
        r = r + 1
    print("grown", arena_cap(b), arena_used(b), arena_chunks(b))
    arena_close(b)
    print("DONE")
    return 0
"#,
    );
    let lines: Vec<&str> = out.lines().collect();
    // 300 x 48-byte allocations (a 32-byte int block + a 16-byte concat) =
    // 14,400 bytes over four 4 KiB chunks; reset reclaims all 14,400 and
    // keeps capacity / chunk count.
    assert_eq!(lines[0], "warm 16384 4 14400 0 1", "warm-up: {out}");
    assert_eq!(lines[1], "bad 0", "every generated line has the right length");
    // 120,000 numbers 0..119999: digit count 608,890; each line = 22 + digits.
    let mut digits: i64 = 0;
    let mut expected_cs: i64 = 0;
    for x in 0..120_000i64 {
        digits += x.to_string().len() as i64;
        let line = format!("item-{x}:0123456789abcdef");
        for b in line.bytes() {
            expected_cs = (expected_cs * 131 + b as i64) % 1_000_000_007;
        }
    }
    let expected_total = digits + 22 * 120_000;
    assert_eq!(lines[2], format!("total {expected_total}"), "content sum: {out}");
    // the byte checksum covers every character of every line, so memory
    // reused by reset cannot silently hold a stale or overwritten value.
    assert_eq!(lines[3], format!("cs {expected_cs}"), "content checksum: {out}");
    // 3000 rounds x 40 iterations x (32 + 16 + 32 aligned bytes) = 9,600,000
    // payload bytes served while the arena still holds only 16,384.
    assert_eq!(lines[4], "served 9600000", "served bytes: {out}");
    assert_eq!(lines[5], "cap 16384 16384 4 4", "capacity stayed bounded: {out}");
    assert_eq!(lines[6], "after 0 3001", "used is 0 after the last reset: {out}");

    // without reset the same 300 rounds need ~966,656 bytes of chunks
    let grown: Vec<i64> = lines[7]
        .strip_prefix("grown ")
        .unwrap_or_else(|| panic!("missing grown line: {out}"))
        .split_whitespace()
        .map(|w| w.parse().unwrap())
        .collect();
    assert!(grown[0] >= 900_000, "unreset arena should grow with served bytes: {grown:?}");
    assert!(grown[0] > 20 * 16384, "reset arena must be far smaller than the unreset one: {grown:?}");
    assert_eq!(grown[1], 960_000, "unreset used should track the served bytes: {grown:?}");
    assert_eq!(lines[8], "DONE");
}

// ---------------------------------------------------------------------------
// 2. functional coverage of the string / block / builder surface
// ---------------------------------------------------------------------------

#[test]
fn arena_strings_blocks_and_builder() {
    let out = run_driver(
        r#"
import * from "stdlib"
import * from "stdlib/arena"

def main() -> int:
    a = arena_new_cap(128)

    # arena_str copies: the source is an ordinary heap string, and the copy's
    # address is stable across 500 later allocations (chunks never move).
    src = "hello" + " arena"
    s = arena_str(a, src)
    p0 = as_ptr(s)
    print("str", s, s == src, p0 % 16)
    i = 0
    while i < 500:
        q = arena_alloc(a, 100)
        store_u8(q, 99, 65 + i % 26)
        i = i + 1
    print("stable", as_ptr(s) == p0, s)

    e = arena_str(a, "")
    print("empty", len(e), e == "", as_ptr(e) % 16)

    print("cc", arena_concat(a, "ab", "cd"))
    print("cc3", arena_concat3(a, "x", "-", "y"))
    print("join", arena_join(a, ["one", ":", "two", ":", arena_from_int(a, 42)]))
    print("sub", arena_sub(a, "abcdef", 0, 3), arena_sub(a, "abcdef", 2, 99), arena_sub(a, "abcdef", 4, 2), arena_sub(a, "abcdef", -2, 3))

    print("i0", arena_from_int(a, 0))
    print("ineg", arena_from_int(a, -1), arena_from_int(a, -42), arena_from_int(a, 9223372036854775807))
    print("imin", arena_from_int(a, -9223372036854775807 - 1))
    print("icmp", arena_from_int(a, -123456789) == str(-123456789), arena_from_int(a, 9876543210) == str(9876543210))
    print("bool", arena_from_bool(a, True), arena_from_bool(a, False))
    print("float", arena_from_float(a, 3.5), arena_from_float(a, -1.25), arena_from_float(a, 0.0) == str(0.0))

    neg = 0
    try:
        arena_alloc(a, -1)
    except as e:
        if e == "arena: negative allocation size":
            neg = 1
    print("neg", neg)

    z = arena_zalloc(a, 33)
    nz = 0
    i = 0
    while i < 33:
        if load_u8(z, i) != 0:
            nz = nz + 1
        i = i + 1
    print("zalloc", nz, z % 16)

    sb = buf_new(8)
    store_u8(sb, 0, 114)
    store_u8(sb, 1, 97)
    store_u8(sb, 2, 119)
    store_u8(sb, 3, 45)
    store_u8(sb, 4, 107)
    store_u8(sb, 5, 101)
    store_u8(sb, 6, 101)
    store_u8(sb, 7, 112)
    cp = arena_copy(a, sb, 8)
    print("copy", arena_str_n(a, cp, 8))

    # arena_str_n copies raw bytes verbatim, including an embedded NUL
    nb = buf_new(3)
    store_u8(nb, 0, 97)
    store_u8(nb, 1, 0)
    store_u8(nb, 2, 98)
    sn = arena_str_n(a, nb, 3)
    print("strn", len(sn), load_u8(sn, 0), load_u8(sn, 1), load_u8(sn, 2))

    # zero-length allocations still answer distinct, aligned addresses
    p1 = arena_alloc(a, 0)
    p2 = arena_alloc(a, 0)
    print("zero", p1 % 16, p2 % 16, p1 != p2)

    # a block larger than the 128-byte chunk policy gets its own big chunk
    big = arena_alloc(a, 4096 + 7)
    store_u8(big, 4096 + 6, 90)
    print("big", big % 16, load_u8(big, 4096 + 6), arena_cap(a) > 4096)

    # ABuf: byte / string / int appends, growth, and text aliasing
    b = ab_new(a, 8)
    b = ab_str(b, "GET ")
    b = ab_str(b, "/api/items?id=")
    b = ab_int(b, 12345)
    b = ab_byte(b, 38)
    b = ab_str(b, "x=1")
    t = ab_text(b)
    print("ab", t, ab_len(b), len(t))

    b2 = ab_new(a, 4)
    i = 0
    while i < 100:
        b2 = ab_byte(b2, 97 + i % 26)
        i = i + 1
    t2 = ab_text(b2)
    print("ab2", len(t2), ab_len(b2), load_u8(t2, 0), load_u8(t2, 99))

    b3 = ab_new(a, 64)
    b3 = ab_str(b3, "snap")
    s1 = ab_text(b3)
    b3 = ab_byte(b3, 33)
    s2 = ab_text(b3)
    print("snap", s1, s2)

    bf = ab_new(a, 8)
    bf = ab_str(bf, "f=")
    bf = ab_float(bf, 2.5)
    print("abf", ab_text(bf))

    print("DONE")
    return 0
"#,
    );
    let expected = "\
str hello arena true 0
stable true hello arena
empty 0 true 0
cc abcd
cc3 x-y
join one:two:42
sub abc cdef  abc
i0 0
ineg -1 -42 9223372036854775807
imin -9223372036854775808
icmp true true
bool true false
float 3.500000 -1.250000 true
neg 1
zalloc 0 0
copy raw-keep
strn 1 97 0 98
zero 0 0 true
big 0 90 true
ab GET /api/items?id=12345&x=1 27 27
ab2 100 100 97 118
snap snap! snap!
abf f=2.500000
DONE
";
    assert_eq!(out, expected);
}

// ---------------------------------------------------------------------------
// 3. the escape hatch: arena_keep / arena_keep_n copy out to the normal heap
// ---------------------------------------------------------------------------

#[test]
fn arena_keep_outlives_reset_and_close() {
    let out = run_driver(
        r#"
import * from "stdlib"
import * from "stdlib/arena"

def main() -> int:
    a = arena_new_cap(64)
    inner = arena_concat(a, "keep-", arena_from_int(a, 7))
    kept = arena_keep(inner)
    raw = "raw-keep"
    kept_n = arena_keep_n(arena_copy(a, as_ptr(raw), 8), 8)
    print("before", kept, kept_n)
    arena_reset(a)
    print("after-reset", kept, kept_n)
    with arena_new_cap(64) as b:
        s = arena_concat(b, "kept-from-with-", arena_from_int(b, 99))
        out = arena_keep(s)
    print("after-close", kept, kept_n, out)
    print("DONE")
    return 0
"#,
    );
    assert_eq!(
        out,
        "\
before keep-7 raw-keep
after-reset keep-7 raw-keep
after-close keep-7 raw-keep kept-from-with-99
DONE
"
    );
}

// ---------------------------------------------------------------------------
// 4. `with arena ... as a:` closes on every exit path (C6 release)
// ---------------------------------------------------------------------------

#[test]
fn with_arena_closes_on_every_exit_path() {
    let out = run_driver(
        r#"
import * from "stdlib"
import * from "stdlib/arena"

def via_return(i: int) -> string:
    with arena_new_cap(256) as a:
        p = arena_alloc(a, 1024)
        store_u8(p, 1023, 65 + i % 26)
        return arena_keep(arena_concat(a, "with:", arena_from_int(a, i % 10)))

def via_raise(i: int) -> int:
    with arena_new_cap(256) as a:
        p = arena_alloc(a, 1024)
        store_u8(p, 0, 66)
        if i >= 0:
            raise "boom"
    return 0

# the payload of a raise must outlive the release: keep it BEFORE raising
def via_raise_kept(i: int) -> int:
    with arena_new_cap(256) as a:
        s = arena_concat(a, "kept-", arena_from_int(a, i % 7))
        if i >= 0:
            raise arena_keep(s)
    return 0

# a raise from a callee inside the body (pending-error propagation): the
# `with` release still has to run before the error reaches the handler
def helper_raises():
    raise "from-helper"

def via_pending() -> int:
    with arena_new_cap(64) as a:
        arena_concat(a, "pend", "-ing")
        helper_raises()
    return 0

def loop_break() -> int:
    total = 0
    i = 0
    while i < 10:
        with arena_new_cap(256) as a:
            total = total + len(arena_concat(a, "x", "y"))
            if i == 3:
                break
        i = i + 1
    return total

def loop_continue() -> int:
    total = 0
    i = 0
    while i < 10:
        with arena_new_cap(256) as a:
            total = total + len(arena_concat(a, "abc", "def"))
            if i % 2 == 0:
                i = i + 1
                continue
        i = i + 1
    return total

def nested() -> string:
    with arena_new_cap(256) as out:
        with arena_new_cap(128) as inner:
            x = arena_concat(inner, "in-", arena_from_int(inner, 9))
            out2 = arena_concat3(out, "out-", x, "!")
            return arena_keep(out2)

def method_reset() -> int:
    with arena_new_cap(128) as a:
        i = 0
        while i < 100:
            arena_concat(a, "m", arena_from_int(a, i))
            i = i + 1
        u1 = arena_used(a)
        r = arena_reset(a)
        u2 = arena_used(a)
        c = arena_cap(a)
        k = arena_concat(a, "after", "-reset")
        ok = arena_keep(k) == "after-reset"
        a.reset()
        if u1 > 0 and r == u1 and u2 == 0 and c > 0 and ok:
            return 1
        return 0

def main() -> int:
    print("ret", via_return(3))

    caught = 0
    i = 0
    while i < 5:
        try:
            via_raise(i)
        except as e:
            if e == "boom":
                caught = caught + 1
        i = i + 1
    print("caught", caught)

    caught2 = 0
    i = 0
    while i < 5:
        try:
            via_raise_kept(i)
        except as e:
            if e == "kept-" + str(i % 7):
                caught2 = caught2 + 1
        i = i + 1
    print("caught2", caught2)

    caught3 = 0
    try:
        via_pending()
    except as e:
        if e == "from-helper":
            caught3 = caught3 + 1
    print("caught3", caught3)

    print("brk", loop_break(), "cont", loop_continue())
    print("nested", nested())
    print("method-reset", method_reset())
    print("DONE")
    return 0
"#,
    );
    let expected = "\
ret with:3
caught 5
caught2 5
caught3 1
brk 8 cont 60
nested out-in-9!
method-reset 1
DONE
";
    assert_eq!(out, expected);
}

// ---------------------------------------------------------------------------
// 5. OS-level evidence: `with` + return / raise and arena_close release the
//    chunks, so a loop that churns hundreds of megabytes has a bounded peak
// ---------------------------------------------------------------------------

#[test]
fn arena_close_and_with_release_under_a_bounded_peak() {
    // Touching one byte per 4 KiB page makes the RSS/working-set accounting
    // real: 64 x 32 KiB = 2 MiB of *resident* arena memory per churn call.
    let (out, peak) = run_driver_with_peak(
        r#"
import * from "stdlib"
import * from "stdlib/arena"

def churn(a: Arena):
    j = 0
    while j < 64:
        p = arena_alloc(a, 32768)
        k = 0
        while k < 32768:
            store_u8(p, k, 65 + j % 26)
            k = k + 4096
        j = j + 1

def via_return(i: int) -> string:
    with arena_new_cap(65536) as a:
        churn(a)
        return arena_keep(arena_concat(a, "with:", arena_from_int(a, i % 10)))

def via_raise(i: int) -> int:
    with arena_new_cap(65536) as a:
        churn(a)
        if i >= 0:
            raise "boom"
    return 0

def main() -> int:
    # 80 x 2 MiB = 160 MiB released by `with` after a `return`
    ok = 0
    i = 0
    while i < 80:
        got = via_return(i)
        want = "with:" + str(i % 10)
        if got == want:
            ok = ok + 1
        i = i + 1
    print("return-ok", ok)

    # 40 x 2 MiB = 80 MiB released by `with` while a `raise` unwinds
    caught = 0
    i = 0
    while i < 40:
        try:
            via_raise(i)
        except as e:
            if e == "boom":
                caught = caught + 1
        i = i + 1
    print("caught-ok", caught)

    # 80 x 2 MiB = 160 MiB released by an explicit arena_close
    freed = 0
    i = 0
    while i < 80:
        a = arena_new_cap(65536)
        churn(a)
        cap = arena_cap(a)
        f = arena_close(a)
        if f != cap:
            print("BAD", f, cap)
            return 1
        freed = freed + f
        i = i + 1
    print("freed", freed)
    print("DONE")
    return 0
"#,
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "return-ok 80", "with+return: {out}");
    assert_eq!(lines[1], "caught-ok 40", "with+raise: {out}");
    // 80 arenas x 32 chunks x 65,536 payload bytes = 167,772,160
    assert_eq!(lines[2], "freed 167772160", "explicit close: {out}");
    assert_eq!(lines[3], "DONE");

    // 160 MiB (with+return) + 80 MiB (with+raise) + 160 MiB (explicit close)
    // = 400 MiB of arena chunks were allocated and released. Without the
    // release they would all stay resident; a bounded peak means the memory
    // really went back (and was reused by the next arena). 128 MiB leaves a
    // wide margin for allocator caching and the process baseline while still
    // being far below the 400 MiB a leaking implementation needs.
    if cfg!(any(windows, target_os = "linux")) {
        let peak = peak.expect("peak memory sample unavailable on this platform");
        // visible with `--nocapture`: the measured evidence behind the bound
        eprintln!(
            "arena peak resident memory: {:.1} MiB (bound 128 MiB; 400 MiB of arena chunks allocated and released)",
            peak as f64 / (1024.0 * 1024.0)
        );
        assert!(
            peak < 128 * 1024 * 1024,
            "peak resident memory {peak} bytes should stay under 128 MiB while 400 MiB of arena chunks are released"
        );
    }
}
