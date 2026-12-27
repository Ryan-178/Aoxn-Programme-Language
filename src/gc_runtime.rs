//! The header-only conservative GC runtime (language-gaps A3).
//!
//! `runtime/aoxn_gc.h` is embedded in the compiler binary and injected into
//! the clang invocation that compiles generated C (`-include <path>`). The C
//! TEXT emitted by `aoxn c`/`compile_to_c` is unchanged: programs that a
//! second compiler or a manual `clang` invocation builds without the header
//! still compile exactly as before (just without automatic reclamation), and
//! the `c_emitter_parity` / selfhost fixed-point comparisons stay byte-exact.
//!
//! The header is extracted to a content-addressed path in the OS temp
//! directory, so rebuilds/incremental runs reuse it and an installed compiler
//! does not need a separate runtime file next to the executable. The hash in
//! the file name changes whenever the embedded runtime changes.
//!
//! `AOXN_NO_GC=1` disables the injection (the old malloc/free behaviour) for
//! debugging, memory experiments or a conservative build. `AOXN_GC_RUNTIME`
//! can point at an alternate header (e.g. a runtime under development).

use std::path::PathBuf;

const HEADER: &str = include_str!("../runtime/aoxn_gc.h");

/// Should generated C be compiled with the GC runtime header?
pub fn enabled() -> bool {
    match std::env::var("AOXN_NO_GC") {
        Ok(v) => v.is_empty() || v == "0",
        Err(_) => true,
    }
}

/// The header text embedded in this compiler (also used by tests/docs).
pub fn header_text() -> &'static str {
    HEADER
}

fn hash64(bytes: &[u8]) -> u64 {
    // FNV-1a: tiny, deterministic, and independent of HashMap's random keys.
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Path of the runtime header to pass to clang via `-include`.
pub fn header_path() -> Result<PathBuf, String> {
    if let Ok(custom) = std::env::var("AOXN_GC_RUNTIME") {
        if !custom.is_empty() {
            let p = PathBuf::from(custom);
            if p.is_file() {
                return Ok(p);
            }
            return Err(format!("AOXN_GC_RUNTIME is not a file: {}", p.display()));
        }
    }
    let dir = std::env::temp_dir().join("aoxn-gc-runtime");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join(format!("aoxn_gc_{:016x}.h", hash64(HEADER.as_bytes())));
    if path.is_file() {
        return Ok(path);
    }
    // Write through a private temp file and rename so a concurrent compiler
    // process never observes a half-written header.
    let tmp = dir.join(format!("aoxn_gc_{:016x}.{}.tmp", hash64(HEADER.as_bytes()), std::process::id()));
    std::fs::write(&tmp, HEADER).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    match std::fs::rename(&tmp, &path) {
        Ok(()) => {}
        Err(_) if path.is_file() => {
            let _ = std::fs::remove_file(&tmp);
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot install GC runtime header at {}: {e}", path.display()));
        }
    }
    Ok(path)
}
