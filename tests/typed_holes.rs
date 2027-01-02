//! Typed holes (`todo("message")`): bottom-typed placeholders that pass type
//! checking with a W002 warning naming the expected type, and compile to a
//! runtime trap (exit status 70) that names the source line.
//!
//! Covers both compiler drivers: the Rust CLI and the Aoxn-written selfhost
//! stage1 CLI (built with `aoxn::build_paths_exe`, the same harness as
//! tests/selfhost_cli.rs).

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn exe_suffix() -> &'static str {
    if cfg!(windows) { ".exe" } else { "" }
}

const HOLES_SRC: &str = r#"
struct P:
    x: int
    y: float

def no_impl(name: string) -> string:
    todo("replace with real implementation")

def need_int(x: int) -> int:
    return x + 1

def log_it():
    todo("write the logger")

def main() -> int:
    n: int = todo("compute answer")
    print(need_int(todo("pass the value")))
    print(no_impl("x"))
    return n
"#;

const TRAP_SRC: &str = r#"
def main() -> int:
    print("before")
    x: int = todo("wire the answer")
    print(x)
    return 0
"#;

fn run(exe: &Path, args: &[&str], cwd: &Path, clang: Option<&Path>, stdlib: Option<&Path>) -> Output {
    let mut cmd = Command::new(exe);
    cmd.args(args).current_dir(cwd).env_remove("AOXN_NO_GC");
    if let Some(c) = clang {
        cmd.env("AOXN_CLANG", c);
        let mut paths = vec![c.parent().unwrap().to_path_buf()];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        cmd.env("PATH", std::env::join_paths(paths).unwrap());
    }
    if let Some(s) = stdlib {
        cmd.env("AOXN_STDLIB", s);
    }
    cmd.output().expect("spawn compiler")
}

fn tool(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, HOLES_SRC).unwrap();
    p
}

#[test]
fn rust_cli_reports_holes_with_expected_types_and_ok() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("typed-holes-rust-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = tool(&dir, "holes.ax");
    let rust = PathBuf::from(env!("CARGO_BIN_EXE_aoxn"));
    let out = run(&rust, &["check", &src.display().to_string(), "--json"], &dir, None, None);
    assert_eq!(out.status.code(), Some(0), "check must succeed: {}", String::from_utf8_lossy(&out.stderr));
    let report = String::from_utf8_lossy(&out.stderr);
    assert!(report.starts_with("{\"ok\":true,\"errors\":[],\"warnings\":["), "report: {report}");
    for want in [
        "typed hole (expected string): replace with real implementation",
        "typed hole (expected int): compute answer",
        "typed hole (expected int): pass the value",
        "typed hole (expected void): write the logger",
    ] {
        assert!(report.contains(want), "missing {want:?} in {report}");
    }
    assert_eq!(report.matches("\"code\":\"W002\"").count(), 4, "warnings: {report}");
    assert!(!report.contains("\"severity\":\"error\""));
    // Determinism: a second run produces the same JSON report.
    let again = run(&rust, &["check", &src.display().to_string(), "--json"], &dir, None, None);
    assert_eq!(again.stderr, out.stderr);
}

#[test]
fn bad_todo_signature_is_a_type_error() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("typed-holes-bad-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("bad.ax");
    fs::write(&src, "def main() -> int:\n    x: int = todo(123)\n    return x\n").unwrap();
    let rust = PathBuf::from(env!("CARGO_BIN_EXE_aoxn"));
    let out = run(&rust, &["check", &src.display().to_string(), "--json"], &dir, None, None);
    assert_eq!(out.status.code(), Some(1));
    let report = String::from_utf8_lossy(&out.stderr);
    assert!(report.contains("todo() takes exactly one string message"), "{report}");
    assert!(report.contains("\"severity\":\"error\""));
}

fn trap_both_drivers() {
    let Some(clang) = aoxn::find_clang() else {
        assert!(std::env::var_os("AOXN_TEST_REQUIRE_CLANG").is_none(), "clang required");
        eprintln!("skipping: clang unavailable");
        return;
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("typed-holes-trap-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("trap.ax");
    fs::write(&src, TRAP_SRC).unwrap();
    let rust_cli = PathBuf::from(env!("CARGO_BIN_EXE_aoxn"));
    let stdlib = root.join("stdlib");

    // Rust CLI: emit C, compare with selfhost later, and run the trap.
    let c_rust = run(&rust_cli, &["c", &src.display().to_string()], &dir, Some(&clang), None);
    assert_eq!(c_rust.status.code(), Some(0), "{}", String::from_utf8_lossy(&c_rust.stderr));
    let c_rust_text = c_rust.stdout.clone();
    let out = run(&rust_cli, &["run", &src.display().to_string()], &dir, Some(&clang), None);
    assert_eq!(
        out.status.code(),
        Some(70),
        "typed hole must trap with exit 70; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("before"), "{stdout}");
    assert!(stdout.contains("TODO: line 4: wire the answer"), "{stdout}");

    // Build the selfhost stage1 CLI the same way tests/selfhost_cli.rs does.
    let stage1 = dir.join(format!("selfhost-stage1{}", exe_suffix()));
    aoxn::build_paths_exe(&[root.join("selfhost/cli.ax").display().to_string()], &stage1, true)
        .expect("build selfhost stage1");
    let c_self = run(&stage1, &["c", &src.display().to_string()], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(
        c_self.status.code(),
        Some(0),
        "selfhost c failed: {}",
        String::from_utf8_lossy(&c_self.stderr)
    );
    assert_eq!(
        String::from_utf8(c_self.stdout.clone()).unwrap(),
        String::from_utf8(c_rust_text).unwrap(),
        "Rust and selfhost must emit byte-identical C for a typed hole"
    );
    let out_self = run(&stage1, &["run", &src.display().to_string()], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(
        out_self.status.code(),
        Some(70),
        "selfhost typed hole must trap with exit 70; stdout={} stderr={}",
        String::from_utf8_lossy(&out_self.stdout),
        String::from_utf8_lossy(&out_self.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out_self.stdout), stdout);
}

#[test]
fn typed_hole_traps_and_selfhost_matches_rust() {
    trap_both_drivers();
}

#[test]
fn selfhost_warns_with_the_same_w002_messages() {
    let Some(_clang) = aoxn::find_clang() else {
        assert!(std::env::var_os("AOXN_TEST_REQUIRE_CLANG").is_none(), "clang required");
        eprintln!("skipping: clang unavailable");
        return;
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("typed-holes-warn-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = tool(&dir, "holes.ax");
    let stage1 = dir.join(format!("selfhost-stage1{}", exe_suffix()));
    aoxn::build_paths_exe(&[root.join("selfhost/cli.ax").display().to_string()], &stage1, true)
        .expect("build selfhost stage1");
    let stdlib = root.join("stdlib");
    let out = run(&stage1, &["check", &src.display().to_string(), "--json"], &dir, None, Some(&stdlib));
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let report = String::from_utf8_lossy(&out.stderr);
    assert!(report.starts_with("{\"ok\":true,\"errors\":[],\"warnings\":["), "{report}");
    for want in [
        "typed hole (expected string): replace with real implementation",
        "typed hole (expected int): compute answer",
        "typed hole (expected int): pass the value",
        "typed hole (expected void): write the logger",
    ] {
        assert!(report.contains(want), "missing {want:?} in {report}");
    }
    assert_eq!(report.matches("\"code\":\"W002\"").count(), 4, "warnings: {report}");
}
