//! Black-box pins for the AI-native tooling contract: the machine-readable
//! report schema, exit codes, reproducible C output, the `symbols` document
//! shape, and non-interactive batch behavior.
//!
//! These drive the compiled `aoxn` binary (`CARGO_BIN_EXE_aoxn`) rather than
//! the library, because the contract that matters is the command line, the
//! exit code and the bytes a caller parses off stdout/stderr. See
//! `docs/spec.md` → "Tooling contract (AI-native)".
//!
//! The checks are deliberately cheap: fixed-source probes, substring/shape
//! assertions on the emitter's own stable JSON, no clang, no full JSON
//! parser. The schema field list and exit-code table are the pinned contract.

use std::path::{PathBuf, Path};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const AOXN: &str = env!("CARGO_BIN_EXE_aoxn");
static COUNTER: AtomicUsize = AtomicUsize::new(0);

const KNOWN_STAGES: &[&str] = &[
    "lex", "parse", "type", "resolve", "codegen", "internal", "link", "io", "asset", "cc",
];

/// Scratch directory outside the repo, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("aoxn-contract-{}-{tag}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Scratch(dir)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, text).expect("write scratch file");
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One CLI invocation. `null_stdin` closes stdin (batch/non-interactive mode),
/// matching how an editor or an agent drives the compiler.
fn run(exe: &Path, args: &[&str], null_stdin: bool) -> (i32, String, String) {
    let mut cmd = Command::new(exe);
    cmd.args(args);
    if null_stdin {
        cmd.stdin(Stdio::null());
    }
    let out = cmd.output().expect("run aoxn");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Report document extracted from the stderr of a `--json` invocation.
struct Report {
    ok: bool,
    errors: usize,
    warnings: usize,
    raw: String,
}

fn parse_report(stderr: &str) -> Report {
    let raw = stderr.trim().to_string();
    assert!(raw.starts_with('{'), "report must be a JSON document, not prose: {raw}");
    let ok = if raw.contains("\"ok\":true") {
        true
    } else if raw.contains("\"ok\":false") {
        false
    } else {
        panic!("report has no \"ok\" field: {raw}");
    };
    let errors = raw.matches("\"stage\":").count() - raw.matches("\"severity\":\"warning\"").count();
    let warnings = raw.matches("\"severity\":\"warning\"").count();
    // Every diagnostic object must carry the seven schema fields.
    for key in ["\"stage\"", "\"severity\"", "\"code\"", "\"file\"", "\"line\"", "\"col\"", "\"message\""] {
        let expected = errors + warnings;
        let actual = raw.matches(key).count();
        assert_eq!(
            actual, expected,
            "diagnostic field {key} appears {actual}x, expected {expected}x: {raw}"
        );
    }
    Report { ok, errors, warnings, raw }
}

fn assert_stage_known(report: &Report) {
    for stage in KNOWN_STAGES {
        if report.raw.contains(&format!("\"stage\":\"{stage}\"")) {
            return;
        }
    }
    panic!("no known stage token in report: {}", report.raw);
}

const VALID: &str = "def main() -> int:\n    x = 40\n    print(x + 2)\n    return 0\n";

const BROKEN: &str = "def main() -> int:\n    return missing\n";

const WITH_WARNING: &str = "def main() -> int:\n    x = 1\n    print(\"ok\")\n    return 0\n";

#[test]
fn check_success_reports_ok_on_stderr_and_leaves_stdout_empty() {
    let s = Scratch::new("check-ok");
    let f = s.write("ok.ax", VALID);
    let (code, out, err) = run(Path::new(AOXN), &["check", &f.to_string_lossy(), "--json"], true);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.is_empty(), "stdout must stay empty for check: {out}");
    let report = parse_report(&err);
    assert!(report.ok, "success report must be ok=true: {err}");
    assert_eq!(report.errors, 0);
    assert_eq!(report.warnings, 0);
}

#[test]
fn check_failure_reports_ok_false_with_schema_diagnostics() {
    let s = Scratch::new("check-err");
    let f = s.write("bad.ax", BROKEN);
    let (code, out, err) = run(Path::new(AOXN), &["check", &f.to_string_lossy(), "--json"], true);
    assert_eq!(code, 1, "stderr: {err}");
    assert!(out.is_empty(), "stdout must stay empty on failure: {out}");
    let report = parse_report(&err);
    assert!(!report.ok, "failure report must be ok=false: {err}");
    assert!(report.errors >= 1, "expected at least one error: {err}");
    assert_stage_known(&report);
    // The diagnostic must name the source position, not a positionless internal.
    assert!(report.raw.contains("\"line\":") && report.raw.contains("\"col\":"), "{err}");
}

#[test]
fn warning_carries_stable_code_and_keeps_ok_true() {
    let s = Scratch::new("warn");
    let f = s.write("warn.ax", WITH_WARNING);
    let (code, _out, err) = run(Path::new(AOXN), &["check", &f.to_string_lossy(), "--json"], true);
    assert_eq!(code, 0, "stderr: {err}");
    let report = parse_report(&err);
    assert!(report.ok, "warnings must not flip ok: {err}");
    assert_eq!(report.warnings, 1, "expected one W001 warning: {err}");
    assert!(report.raw.contains("\"code\":\"W001\""), "warning code tag must be stable: {err}");
}

#[test]
fn c_output_is_byte_identical_across_separate_processes() {
    let s = Scratch::new("c-determinism");
    let f = s.write("det.ax", VALID);
    let (code1, c1, e1) = run(Path::new(AOXN), &["c", &f.to_string_lossy()], true);
    assert_eq!(code1, 0, "stderr: {e1}");
    let (code2, c2, e2) = run(Path::new(AOXN), &["c", &f.to_string_lossy()], true);
    assert_eq!(code2, 0, "stderr: {e2}");
    assert_eq!(c1, c2, "emitted C must be byte-identical across two processes");
    assert!(!c1.is_empty(), "c must print the generated C");
}

#[test]
fn c_json_success_keeps_c_on_stdout_and_report_on_stderr() {
    let s = Scratch::new("c-json");
    let f = s.write("ok.ax", VALID);
    let (code, out, err) = run(Path::new(AOXN), &["c", &f.to_string_lossy(), "--json"], true);
    assert_eq!(code, 0, "stderr: {err}");
    let report = parse_report(&err);
    assert!(report.ok, "{err}");
    assert!(out.contains("int main") || out.contains("ax_main"), "stdout must hold the C text: {out}");
}

#[test]
fn symbols_document_contains_the_required_fields() {
    let s = Scratch::new("symbols");
    let f = s.write(
        "main.ax",
        "struct Point:\n    x: int\n\ndef twice(x: int) -> int:\n    return x * 2\n\ndef main() -> int:\n    return twice(2)\n",
    );
    let (code, out, err) = run(Path::new(AOXN), &["symbols", &f.to_string_lossy(), "--json"], true);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.starts_with("{\"symbols\":"), "symbols document shape: {out}");
    for key in [
        "\"kind\"", "\"name\"", "\"signature\"", "\"file\"", "\"line\"", "\"column\"",
        "\"end_line\"", "\"ret\"", "\"extern\"", "\"params\"", "\"fields\"",
    ] {
        assert!(out.contains(key), "symbols missing {key}: {out}");
    }
    assert!(out.contains("\"kind\":\"struct\""), "struct symbol present: {out}");
    assert!(out.contains("\"kind\":\"function\""), "function symbol present: {out}");
}

#[test]
fn symbols_broken_file_exits_one_with_json_report() {
    let s = Scratch::new("symbols-bad");
    let f = s.write("bad.ax", "def ok() -> int:\n    return 0\n\nclass Nope:\n    pass\n");
    let (code, out, err) = run(Path::new(AOXN), &["symbols", &f.to_string_lossy(), "--json"], true);
    assert_eq!(code, 1, "stderr: {err}");
    assert!(out.is_empty(), "no product on failure: {out}");
    let report = parse_report(&err);
    assert!(!report.ok, "{err}");
    assert_stage_known(&report);
}

#[test]
fn check_c_symbols_return_normally_with_closed_stdin() {
    let s = Scratch::new("noninteractive");
    let f = s.write("ok.ax", VALID);
    for args in [
        vec!["check", f.to_string_lossy().as_ref()],
        vec!["c", f.to_string_lossy().as_ref()],
        vec!["symbols", f.to_string_lossy().as_ref()],
    ] {
        let (code, _out, err) = run(Path::new(AOXN), &args, true);
        assert_eq!(code, 0, "{args:?} must not wait on stdin: {err}");
    }
}

#[test]
fn missing_input_file_is_a_usage_error_exit_two() {
    let s = Scratch::new("usage");
    for args in [
        vec!["check"],
        vec!["c"],
        vec!["symbols"],
        vec!["build"],
        vec!["run"],
    ] {
        let (code, _out, err) = run(Path::new(AOXN), &args, true);
        assert_eq!(code, 2, "{args:?} usage error must exit 2: {err}");
        assert!(!err.trim_start().starts_with('{'), "usage error is prose, not JSON: {err}");
    }
    // A missing existing file is a diagnostic (exit 1), not a usage error.
    let (code, _out, err) = run(
        Path::new(AOXN),
        &["check", &s.0.join("does-not-exist.ax").to_string_lossy()],
        true,
    );
    assert_eq!(code, 1, "missing file is an io diagnostic: {err}");
}
