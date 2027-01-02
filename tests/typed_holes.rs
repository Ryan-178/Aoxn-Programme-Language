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
    return todo("replace with real implementation")

def need_int(x: int) -> int:
    return x + 1

def answer() -> int:
    todo("compute answer")

def caller() -> int:
    return need_int(todo("pass the value"))

def log_it():
    todo("write the logger")

def main() -> int:
    return answer()
"#;

const TRAP_SRC: &str = r#"
def main() -> int:
    print("before")
    x: int = todo("wire the answer")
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

fn require_clang() -> PathBuf {
    aoxn::find_clang().expect("clang is required for typed-hole tests; set AOXN_CLANG or install clang")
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
    let clang = require_clang();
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
    let _clang = require_clang();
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


fn check_json(exe: &Path, src: &Path, dir: &Path, clang: Option<&Path>, stdlib: Option<&Path>) -> (i32, String) {
    let out = run(exe, &["check", &src.display().to_string(), "--json"], dir, clang, stdlib);
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn reachability_assignment_and_user_todo_match_across_drivers() {
    let clang = require_clang();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("typed-holes-semantics-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let rust_cli = PathBuf::from(env!("CARGO_BIN_EXE_aoxn"));
    let stage1 = dir.join(format!("selfhost-stage1{}", exe_suffix()));
    aoxn::build_paths_exe(&[root.join("selfhost/cli.ax").display().to_string()], &stage1, true)
        .expect("build selfhost stage1");
    let stdlib = root.join("stdlib");

    let files = [
        (
            "assign_ok.ax",
            "def f() -> int:\n    x: int = 0\n    x = todo(\"replace assignment\")\n    print(x)\n    return 1\n\ndef main() -> int:\n    return f()\n",
            0,
            Some("typed hole (expected int): replace assignment"),
            Some("W002"),
        ),
        (
            "reachable_after_stmt_hole.ax",
            "def main() -> int:\n    todo(\"stop\")\n    return 1\n",
            0,
            Some("typed hole (expected int): stop"),
            Some("W002"),
        ),
        (
            "reachable_after_assign_hole.ax",
            "def main() -> int:\n    x: int = 0\n    x = todo(\"stop\")\n    return x\n",
            0,
            Some("typed hole (expected int): stop"),
            Some("W002"),
        ),
        (
            "reachable_after_let_hole.ax",
            "def main() -> int:\n    x: int = todo(\"fill\")\n    print(\"still checked\")\n    return x\n",
            0,
            Some("typed hole (expected int): fill"),
            Some("W002"),
        ),
        (
            "bare_hole_satisfies_return.ax",
            "def f() -> int:\n    todo(\"bare\")\n\ndef main() -> int:\n    return f()\n",
            0,
            Some("typed hole (expected int): bare"),
            Some("W002"),
        ),
        (
            "unreachable_after_return.ax",
            "def main() -> int:\n    return 1\n    print(\"dead\")\n",
            1,
            Some("unreachable statement after 'return'"),
            Some("E_TYPE_005"),
        ),
        (
            "user_todo.ax",
            "def todo(msg: string) -> int:\n    return 7\n\ndef main() -> int:\n    x: int = todo(\"not a hole\")\n    return x + 1\n",
            0,
            None,
            None,
        ),
        (
            "bottom_rhs_binary.ax",
            "def f() -> int:\n    y = todo(\"rhs\") + 1\n\ndef main() -> int:\n    return f()\n",
            0,
            Some("typed hole (expected int): rhs"),
            Some("W002"),
        ),
        (
            "bottom_call_argument.ax",
            "def f() -> int:\n    print(todo(\"arg\"))\n\ndef main() -> int:\n    return f()\n",
            0,
            Some("typed hole (expected int): arg"),
            Some("W002"),
        ),
        (
            "bottom_all_if_arms.ax",
            "def f(c: bool) -> int:\n    if c:\n        todo(\"then\")\n    else:\n        todo(\"else\")\n\ndef main() -> int:\n    return f(true)\n",
            0,
            Some("typed hole (expected int): then"),
            Some("W002"),
        ),
        (
            "single_arm_if_not_all_paths.ax",
            "def f(c: bool) -> int:\n    if c:\n        todo(\"only\")\n\ndef main() -> int:\n    return f(true)\n",
            1,
            Some("does not return a value on all paths"),
            Some("E_TYPE_005"),
        ),
        (
            "single_arm_if_then_return.ax",
            "def f(c: bool) -> int:\n    if c:\n        todo(\"only\")\n    return 2\n\ndef main() -> int:\n    return f(true)\n",
            0,
            Some("typed hole (expected int): only"),
            Some("W002"),
        ),
        (
            "short_circuit_diverges.ax",
            "def f() -> bool:\n    x: bool = true and todo(\"and_true\")\n\ndef g() -> bool:\n    y: bool = false or todo(\"or_false\")\n\ndef main() -> int:\n    return 0\n",
            0,
            Some("typed hole (expected bool): and_true"),
            Some("W002"),
        ),
        (
            "short_circuit_skips_and.ax",
            "def f() -> bool:\n    x: bool = false and todo(\"and_false\")\n\ndef main() -> int:\n    return 0\n",
            1,
            Some("does not return a value on all paths"),
            Some("E_TYPE_005"),
        ),
        (
            "short_circuit_skips_or.ax",
            "def f() -> bool:\n    x: bool = true or todo(\"or_true\")\n\ndef main() -> int:\n    return 0\n",
            1,
            Some("does not return a value on all paths"),
            Some("E_TYPE_005"),
        ),
        (
            "bottom_conditional_expression.ax",
            "def f(c: bool) -> int:\n    x = (todo(\"left\") if c else todo(\"right\")) + 2\n\ndef main() -> int:\n    return f(true)\n",
            0,
            Some("typed hole (expected int): left"),
            Some("W002"),
        ),
        (
            "partial_conditional_expression.ax",
            "def f(c: bool) -> int:\n    x = (todo(\"one\") if c else 1)\n\ndef main() -> int:\n    return f(true)\n",
            1,
            Some("does not return a value on all paths"),
            Some("E_TYPE_005"),
        ),
        (
            "bottom_unary_not.ax",
            "def f() -> bool:\n    x: bool = not todo(\"neg\")\n\ndef main() -> int:\n    return 0\n",
            0,
            Some("typed hole (expected bool): neg"),
            Some("W002"),
        ),
    ];
    for (name, body, want_exit, want_msg, want_code) in files {
        let src = dir.join(name);
        fs::write(&src, body).unwrap();
        let (rc_rust, rust_report) = check_json(&rust_cli, &src, &dir, Some(&clang), None);
        let (rc_self, self_report) = check_json(&stage1, &src, &dir, Some(&clang), Some(&stdlib));
        assert_eq!(rc_rust, want_exit, "{name}: rust check report: {rust_report}");
        assert_eq!(rc_self, want_exit, "{name}: selfhost check report: {self_report}");
        if let Some(msg) = want_msg {
            assert!(rust_report.contains(msg), "{name}: rust report {rust_report}");
            assert!(self_report.contains(msg), "{name}: selfhost report {self_report}");
        }
        if let Some(code) = want_code {
            assert!(rust_report.contains(&format!("\"code\":\"{code}\"")), "{name}: rust report {rust_report}");
            assert!(self_report.contains(&format!("\"code\":\"{code}\"")), "{name}: selfhost report {self_report}");
        }
        if name == "user_todo.ax" {
            assert!(!rust_report.contains("\"W002\""), "{name}: built-in hole fired for user todo: {rust_report}");
            assert!(!self_report.contains("\"W002\""), "{name}: built-in hole fired for user todo: {self_report}");
            for (label, exe, extra_stdlib) in [("rust", &rust_cli, None), ("selfhost", &stage1, Some(stdlib.as_path()))] {
                let c_out = run(exe, &["c", &src.display().to_string()], &dir, Some(&clang), extra_stdlib);
                assert_eq!(c_out.status.code(), Some(0), "{label} c: {}", String::from_utf8_lossy(&c_out.stderr));
                let c_text = String::from_utf8_lossy(&c_out.stdout);
                assert!(!c_text.contains("ax_todo_trap"), "{label} user todo must not compile to a trap");
                let run_out = run(exe, &["run", &src.display().to_string()], &dir, Some(&clang), extra_stdlib);
                assert_eq!(run_out.status.code(), Some(8), "{label} run: {}", String::from_utf8_lossy(&run_out.stderr));
            }
        }
    }
}
