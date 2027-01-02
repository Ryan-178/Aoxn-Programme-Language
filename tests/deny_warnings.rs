//! `--deny-warnings` / `-Werror`: warnings fail the invocation with exit 1.
//! In `--json` the report keeps warnings in `warnings` with
//! `"severity":"warning"` and their `W001`/`W002` code, while `ok` is `false`
//! and `errors` stays empty. Covers both the Rust CLI and the selfhost stage1
//! CLI (check, c, build, run, test).

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const WARN_SRC: &str = "def main() -> int:\n    x: int = 1\n    print(\"RAN\")\n    return 0\n";
const HOLE_SRC: &str = "def main() -> int:\n    todo(\"unfinished\")\n";
const CLEAN_SRC: &str = "def main() -> int:\n    return 0\n";
const TEST_WARN_SRC: &str = "import * from \"stdlib/unittest\"\n\ndef test_warn():\n    x: int = 1\n";

fn exe_suffix() -> &'static str {
    if cfg!(windows) { ".exe" } else { "" }
}

fn require_clang() -> PathBuf {
    aoxn::find_clang().expect("clang is required for deny_warnings command tests; set AOXN_CLANG or install clang")
}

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

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn rust_check_denies_w001_and_w002_plain_json_and_alias() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("deny-warnings-rust-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let rust = PathBuf::from(env!("CARGO_BIN_EXE_aoxn"));
    let warn = dir.join("warn.ax");
    fs::write(&warn, WARN_SRC).unwrap();
    let hole = dir.join("hole.ax");
    fs::write(&hole, HOLE_SRC).unwrap();
    let clean = dir.join("clean.ax");
    fs::write(&clean, CLEAN_SRC).unwrap();

    // W001: without the flag warnings do not fail and JSON stays ok:true.
    let ok = run(&rust, &["check", warn.to_str().unwrap(), "--json"], &dir, None, None);
    assert_eq!(ok.status.code(), Some(0), "{}", text(&ok.stderr));
    let ok_report = text(&ok.stderr);
    assert!(ok_report.contains("\"ok\":true"), "{ok_report}");
    assert!(ok_report.contains("\"code\":\"W001\""), "{ok_report}");

    // plain --deny-warnings: exit 1, warning still printed, plus policy error.
    let plain = run(&rust, &["check", warn.to_str().unwrap(), "--deny-warnings"], &dir, None, None);
    assert_eq!(plain.status.code(), Some(1), "{}", text(&plain.stderr));
    let plain_err = text(&plain.stderr);
    assert!(plain_err.contains("unused variable 'x'"), "{plain_err}");
    assert!(plain_err.contains("warnings treated as errors (--deny-warnings)"), "{plain_err}");

    // --json --deny-warnings: ok:false, errors:[], warning keeps severity+code.
    let js = run(&rust, &["check", warn.to_str().unwrap(), "--deny-warnings", "--json"], &dir, None, None);
    assert_eq!(js.status.code(), Some(1), "{}", text(&js.stderr));
    let js_report = text(&js.stderr);
    assert!(js_report.contains("\"ok\":false"), "{js_report}");
    assert!(js_report.contains("\"errors\":[]"), "{js_report}");
    assert!(js_report.contains("\"severity\":\"warning\""), "{js_report}");
    assert!(js_report.contains("\"code\":\"W001\""), "{js_report}");
    assert!(!js_report.contains("\"severity\":\"error\""), "{js_report}");

    // -Werror alias behaves the same.
    let alias = run(&rust, &["check", warn.to_str().unwrap(), "-Werror", "--json"], &dir, None, None);
    assert_eq!(alias.status.code(), Some(1), "{}", text(&alias.stderr));
    assert!(text(&alias.stderr).contains("\"ok\":false"), "{}", text(&alias.stderr));

    // W002 typed hole: fails under --deny-warnings, ok without it.
    let hole_ok = run(&rust, &["check", hole.to_str().unwrap(), "--json"], &dir, None, None);
    assert_eq!(hole_ok.status.code(), Some(0), "{}", text(&hole_ok.stderr));
    let hole_report = text(&hole_ok.stderr);
    assert!(hole_report.contains("\"ok\":true"), "{hole_report}");
    assert!(hole_report.contains("\"code\":\"W002\""), "{hole_report}");
    let hole_deny = run(&rust, &["check", hole.to_str().unwrap(), "--deny-warnings", "--json"], &dir, None, None);
    assert_eq!(hole_deny.status.code(), Some(1), "{}", text(&hole_deny.stderr));
    let hole_deny_report = text(&hole_deny.stderr);
    assert!(hole_deny_report.contains("\"ok\":false"), "{hole_deny_report}");
    assert!(hole_deny_report.contains("\"code\":\"W002\""), "{hole_deny_report}");
    assert!(hole_deny_report.contains("\"errors\":[]"), "{hole_deny_report}");

    // No warnings + --deny-warnings still succeeds with ok:true.
    let clean_deny = run(&rust, &["check", clean.to_str().unwrap(), "--deny-warnings", "--json"], &dir, None, None);
    assert_eq!(clean_deny.status.code(), Some(0), "{}", text(&clean_deny.stderr));
    assert!(text(&clean_deny.stderr).contains("\"ok\":true"), "{}", text(&clean_deny.stderr));
}

#[test]
fn rust_c_build_run_test_fail_on_denied_warnings() {
    let clang = require_clang();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("deny-warnings-rust-cmds-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let rust = PathBuf::from(env!("CARGO_BIN_EXE_aoxn"));
    let warn = dir.join("warn.ax");
    fs::write(&warn, WARN_SRC).unwrap();
    let suite = dir.join("suite.ax");
    fs::write(&suite, TEST_WARN_SRC).unwrap();

    // c: warning denied means no C text on stdout.
    let c_deny = run(&rust, &["c", warn.to_str().unwrap(), "--deny-warnings"], &dir, Some(&clang), None);
    assert_eq!(c_deny.status.code(), Some(1), "{}", text(&c_deny.stderr));
    assert!(c_deny.stdout.is_empty(), "denied c must not print C: {}", text(&c_deny.stdout));
    let c_ok = run(&rust, &["c", warn.to_str().unwrap()], &dir, Some(&clang), None);
    assert_eq!(c_ok.status.code(), Some(0), "{}", text(&c_ok.stderr));
    assert!(text(&c_ok.stdout).contains("int main("), "{}", text(&c_ok.stdout));

    // build: deny does not publish the output exe; non-deny builds it.
    let out = dir.join(format!("deny-out{}", exe_suffix()));
    let b_deny = run(&rust, &["build", warn.to_str().unwrap(), "-o", out.to_str().unwrap(), "--deny-warnings"], &dir, Some(&clang), None);
    assert_eq!(b_deny.status.code(), Some(1), "{}", text(&b_deny.stderr));
    assert!(!out.exists(), "denied build must not leave an output executable");
    let b_ok = run(&rust, &["build", warn.to_str().unwrap(), "-o", out.to_str().unwrap()], &dir, Some(&clang), None);
    assert_eq!(b_ok.status.code(), Some(0), "{}", text(&b_ok.stderr));
    assert!(out.exists(), "build without --deny-warnings should publish {}", out.display());

    // run: deny fails before executing the program (no RAN on stdout).
    let r_deny = run(&rust, &["run", warn.to_str().unwrap(), "--deny-warnings"], &dir, Some(&clang), None);
    assert_eq!(r_deny.status.code(), Some(1), "{}", text(&r_deny.stderr));
    assert!(!text(&r_deny.stdout).contains("RAN"), "{}", text(&r_deny.stdout));
    let r_ok = run(&rust, &["run", warn.to_str().unwrap()], &dir, Some(&clang), None);
    assert_eq!(r_ok.status.code(), Some(0), "{}", text(&r_ok.stderr));
    assert!(text(&r_ok.stdout).contains("RAN"), "{}", text(&r_ok.stdout));

    // test: W001 in a test file fails the suite only under --deny-warnings.
    let t_deny = run(&rust, &["test", suite.to_str().unwrap(), "--deny-warnings"], &dir, Some(&clang), None);
    assert_eq!(t_deny.status.code(), Some(1), "stdout={} stderr={}", text(&t_deny.stdout), text(&t_deny.stderr));
    let t_ok = run(&rust, &["test", suite.to_str().unwrap()], &dir, Some(&clang), None);
    assert_eq!(t_ok.status.code(), Some(0), "stdout={} stderr={}", text(&t_ok.stdout), text(&t_ok.stderr));
    assert!(text(&t_ok.stdout).contains("PASS"), "{}", text(&t_ok.stdout));
}

#[test]
fn selfhost_check_and_commands_deny_warnings() {
    let clang = require_clang();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("deny-warnings-selfhost-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let stage1 = dir.join(format!("stage1{}", exe_suffix()));
    aoxn::build_paths_exe(&[root.join("selfhost/cli.ax").display().to_string()], &stage1, true)
        .expect("build selfhost stage1");
    let stdlib = root.join("stdlib");
    let warn = dir.join("warn.ax");
    fs::write(&warn, WARN_SRC).unwrap();
    let hole = dir.join("hole.ax");
    fs::write(&hole, HOLE_SRC).unwrap();
    let clean = dir.join("clean.ax");
    fs::write(&clean, CLEAN_SRC).unwrap();
    let suite = dir.join("suite.ax");
    fs::write(&suite, TEST_WARN_SRC).unwrap();

    // check --json --deny-warnings W001 and W002 fail with ok:false/errors:[]/warning code.
    for (src, code) in [(&warn, "W001"), (&hole, "W002")] {
        let ok = run(&stage1, &["check", src.to_str().unwrap(), "--json"], &dir, Some(&clang), Some(&stdlib));
        assert_eq!(ok.status.code(), Some(0), "{code} plain check: {}", text(&ok.stderr));
        let ok_report = text(&ok.stderr);
        assert!(ok_report.contains("\"ok\":true"), "{code} report: {ok_report}");
        assert!(ok_report.contains(&format!("\"code\":\"{code}\"")), "{code} report: {ok_report}");
        let deny = run(&stage1, &["check", src.to_str().unwrap(), "--deny-warnings", "--json"], &dir, Some(&clang), Some(&stdlib));
        assert_eq!(deny.status.code(), Some(1), "{code} denied report: {}", text(&deny.stderr));
        let report = text(&deny.stderr);
        assert!(report.contains("\"ok\":false"), "{code} report: {report}");
        assert!(report.contains("\"errors\":[]"), "{code} report: {report}");
        assert!(report.contains("\"severity\":\"warning\""), "{code} report: {report}");
        assert!(report.contains(&format!("\"code\":\"{code}\"")), "{code} report: {report}");
        let alias = run(&stage1, &["check", src.to_str().unwrap(), "-Werror"], &dir, Some(&clang), Some(&stdlib));
        assert_eq!(alias.status.code(), Some(1), "{code} alias: {}", text(&alias.stderr));
        assert!(text(&alias.stderr).contains("warnings treated as errors (--deny-warnings)"), "{}", text(&alias.stderr));
    }
    // clean program with --deny-warnings remains ok:true/exit 0.
    let clean_deny = run(&stage1, &["check", clean.to_str().unwrap(), "--deny-warnings", "--json"], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(clean_deny.status.code(), Some(0), "{}", text(&clean_deny.stderr));
    assert!(text(&clean_deny.stderr).contains("\"ok\":true"), "{}", text(&clean_deny.stderr));

    // c: denied warning prints no C; non-denied prints C.
    let c_deny = run(&stage1, &["c", warn.to_str().unwrap(), "--deny-warnings"], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(c_deny.status.code(), Some(1), "{}", text(&c_deny.stderr));
    assert!(c_deny.stdout.is_empty(), "{}", text(&c_deny.stdout));
    let c_ok = run(&stage1, &["c", warn.to_str().unwrap()], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(c_ok.status.code(), Some(0), "{}", text(&c_ok.stderr));
    assert!(text(&c_ok.stdout).contains("int main("), "{}", text(&c_ok.stdout));

    // build/run fail under deny and leave no published output / do not run.
    let out = dir.join(format!("self-deny-out{}", exe_suffix()));
    let b_deny = run(&stage1, &["build", warn.to_str().unwrap(), "-o", out.to_str().unwrap(), "--deny-warnings"], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(b_deny.status.code(), Some(1), "{}", text(&b_deny.stderr));
    assert!(!out.exists(), "selfhost denied build must not leave {}", out.display());
    let r_deny = run(&stage1, &["run", warn.to_str().unwrap(), "--deny-warnings"], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(r_deny.status.code(), Some(1), "{}", text(&r_deny.stderr));
    assert!(!text(&r_deny.stdout).contains("RAN"), "{}", text(&r_deny.stdout));
    let r_ok = run(&stage1, &["run", warn.to_str().unwrap()], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(r_ok.status.code(), Some(0), "{}", text(&r_ok.stderr));
    assert!(text(&r_ok.stdout).contains("RAN"), "{}", text(&r_ok.stdout));

    // test: deny warnings fails the suite; without deny it passes.
    let t_deny = run(&stage1, &["test", suite.to_str().unwrap(), "--deny-warnings"], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(t_deny.status.code(), Some(1), "stdout={} stderr={}", text(&t_deny.stdout), text(&t_deny.stderr));
    let t_ok = run(&stage1, &["test", suite.to_str().unwrap()], &dir, Some(&clang), Some(&stdlib));
    assert_eq!(t_ok.status.code(), Some(0), "stdout={} stderr={}", text(&t_ok.stdout), text(&t_ok.stderr));
    assert!(text(&t_ok.stdout).contains("PASS"), "{}", text(&t_ok.stdout));
}
