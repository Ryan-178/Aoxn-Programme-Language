//! Pins for the stable error-code Tooling contract (docs/spec.md → "Error
//! codes").
//!
//! Every error diagnostic carries a non-null code that belongs to the
//! documented table, and the same input reproduces the same code on repeated
//! runs. Codes are attached explicitly at each emission point — there is no
//! message-keyword classifier to pin against, so these tests drive the
//! compiled `aoxn` binary with minimal substring/shape assertions (no JSON
//! parser), matching the rest of the contract tests. Asset errors are probed
//! through the real CLI (a stylesheet with a missing/circular @import). The
//! remaining backend codes (`E_CODEGEN_001`, `E_INTERNAL_001`) have no known
//! source fixture that reaches them, so they are constructed through the
//! public `Diag` API and explicitly marked as constructed-only coverage.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const AOXN: &str = env!("CARGO_BIN_EXE_aoxn");

/// Every code the contract documents for errors.
const VALID_CODES: &[&str] = &[
    "E_LEX_001",
    "E_PARSE_001",
    "E_TYPE_001",
    "E_TYPE_002",
    "E_TYPE_003",
    "E_TYPE_004",
    "E_TYPE_005",
    "E_TYPE_006",
    "E_TYPE_007",
    "E_TYPE_008",
    "E_TYPE_009",
    "E_TYPE_010",
    "E_TYPE_011",
    "E_TYPE_012",
    "E_TYPE_013",
    "E_TYPE_014",
    "E_RESOLVE_001",
    "E_CODEGEN_001",
    "E_LINK_001",
    "E_IO_001",
    "E_ASSET_001",
    "E_CC_001",
    "E_INTERNAL_001",
];

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("aoxn-codes-{}-{tag}-{n}", std::process::id()));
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

fn run(args: &[&str], envs: &[(&str, &str)]) -> (i32, String, String) {
    let mut cmd = Command::new(AOXN);
    cmd.args(args).stdin(Stdio::null());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run aoxn");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Every `"code":"..."` value in a report, in order.
fn codes(stderr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = stderr;
    while let Some(i) = rest.find("\"code\":\"") {
        let after = &rest[i + "\"code\":\"".len()..];
        let end = after.find('"').expect("closing quote");
        out.push(after[..end].to_string());
        rest = after;
    }
    out
}

fn assert_code_in_table(code: &str) {
    assert!(VALID_CODES.contains(&code), "code {code} is not in the documented table");
}

fn probe(file: &PathBuf, extra: &[&str], envs: &[(&str, &str)]) -> (i32, Vec<String>, String) {
    let file_s = file.to_string_lossy().into_owned();
    let mut args: Vec<&str> = Vec::new();
    args.push(extra[0]);
    args.push(file_s.as_str());
    args.push("--json");
    args.extend(&extra[1..]);
    let (code, _out, err) = run(&args, envs);
    let codes = codes(&err);
    assert!(!err.contains("\"code\":null"), "error code must not be null: {err}");
    for c in &codes {
        assert_code_in_table(c);
    }
    (code, codes, err)
}

/// Assert the report built from one constructed diagnostic carries the exact
/// documented code (constructed-only coverage for backend stages without a
/// known source-level CLI probe).
fn assert_constructed_code(stage: &'static str, code: &'static str) {
    let diag = aoxn::Diag::at(stage, u32::MAX, 1, 1, code, "pinned diagnostic");
    let json = aoxn::report_to_json(&[diag], &[]);
    let codes = codes(&json);
    assert_eq!(codes, vec![code], "json: {json}");
    assert_code_in_table(code);
}

// ---------------------------------------------------------------------------
// CLI-driven stage / category pins
// ---------------------------------------------------------------------------

#[test]
fn lex_error_carries_documented_code() {
    let s = Scratch::new("lex");
    let f = s.write("lex.ax", "@\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_LEX_001"]);

    // determinism: a second process must report the same code.
    let (_status, again, _) = probe(&f, &["check"], &[]);
    assert_eq!(again, codes);
}

#[test]
fn parse_error_carries_documented_code() {
    let s = Scratch::new("parse");
    let f = s.write("parse.ax", "class Nope:\n    pass\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_PARSE_001"]);

    let (_status, again, _) = probe(&f, &["check"], &[]);
    assert_eq!(again, codes);
}

/// E_TYPE_001 — declaration / name conflict: duplicate parameter.
#[test]
fn type_conflict_is_e_type_001() {
    let s = Scratch::new("type001");
    let f = s.write("dup.ax", "def f(a: int, a: int) -> int:\n    return a\n\ndef main() -> int:\n    return f(1)\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_001"]);
}

/// E_TYPE_002 — type mismatch: assignment of a string to an `int` binding.
#[test]
fn type_mismatch_is_e_type_002() {
    let s = Scratch::new("type002");
    let f = s.write("mm.ax", "def main() -> int:\n    x: int = \"hello\"\n    return x\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_002"]);
}

/// E_TYPE_003 — undefined name.
#[test]
fn undefined_name_is_e_type_003() {
    let s = Scratch::new("type003");
    let f = s.write("undef.ax", "def main() -> int:\n    return missing\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_003"]);
}

/// E_TYPE_004 — call / argument shape. A method whose parameter is missing at
/// the call site must file under the call/arguments code, NOT the trait/impl
/// generic code (the old keyword classifier misfiled "method ... expects ..."
/// as E_TYPE_007).
#[test]
fn method_arity_is_e_type_004_not_trait_code() {
    let s = Scratch::new("type004");
    let f = s.write("m.ax",
        "struct P:\n    x: int\n\n\ndef P.add(self: P, k: int) -> int:\n    return self.x + k\n\n\ndef main() -> int:\n    p = P(x=1)\n    p.add()\n    return 0\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_004"]);
    assert!(err.contains("expects 1 argument(s), found 0"), "stderr: {err}");
}

/// E_TYPE_005 — control flow: a function that does not return on all paths.
#[test]
fn missing_return_is_e_type_005() {
    let s = Scratch::new("type005");
    let f = s.write("f.ax", "def f() -> int:\n    pass\n\n\ndef main() -> int:\n    return 0\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_005"]);
}

/// E_TYPE_006 — reference rule: a value parameter handed `ref x`.
#[test]
fn ref_rule_is_e_type_006() {
    let s = Scratch::new("type006");
    let f = s.write("r.ax", "def g(x: int) -> int:\n    return x\n\n\ndef main() -> int:\n    y: int = 3\n    g(ref y)\n    return 0\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_006"]);
}

/// E_TYPE_007 — trait / impl contract: a method the trait does not declare.
#[test]
fn trait_impl_contract_is_e_type_007() {
    let s = Scratch::new("type007");
    let f = s.write("t.ax",
        "trait T:\n    def m(self: T) -> int\n\nstruct P:\n    x: int\n\nimpl T for P:\n    def other(self: P) -> int:\n        return self.x\n\n\ndef main() -> int:\n    return 0\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_007"]);
}

/// E_TYPE_008 — lambda parameter inference: a lambda whose parameter type
/// cannot be inferred without a target callable type.
#[test]
fn lambda_inference_is_e_type_008() {
    let s = Scratch::new("type008");
    let f = s.write("lambda.ax", "def main() -> int:\n    f = lambda x: x\n    return 0\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_008"], "stderr: {err}");
}

/// E_TYPE_014 — lambda / fn-pointer boundary: a capturing lambda cannot be
/// assigned to a raw `fn(...) -> ...` type (it needs a `closure` target).
#[test]
fn capturing_lambda_raw_fn_is_e_type_014() {
    let s = Scratch::new("type014");
    let f = s.write(
        "lambda_capture.ax",
        "def main() -> int:\n    k = 1\n    f: fn(int) -> int = lambda x: x + k\n    return f(2) - 3\n",
    );
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_014"], "stderr: {err}");
}

/// E_TYPE_009..E_TYPE_013 — the old E_TYPE_008 OTHER bucket is split into
/// focused categories: match shape, assignment/addressability, literal/
/// collection shape, format specifier, and declaration/constraint shape.
#[test]
fn refined_type_codes_are_stable() {
    let cases: [(&str, &str, &str); 5] = [
        (
            "match-shape",
            "enum S:\n    A(x: int)\n    B(y: int)\n\ndef main() -> int:\n    s = S.A(1)\n    match s:\n        case A(a):\n            print(a)\n    return 0\n",
            "E_TYPE_009",
        ),
        (
            "narrowed-write",
            "struct P:\n    x: int\n\ndef main() -> int:\n    v: P | None = P(x=1)\n    if v is not None:\n        set_field_int(v, \"x\", 2)\n    return 0\n",
            "E_TYPE_010",
        ),
        (
            "collection-shape",
            "def main() -> int:\n    d = {}\n    return 0\n",
            "E_TYPE_011",
        ),
        (
            "format-spec",
            "def main() -> int:\n    x = 1.5\n    print(f\"{x:q}\")\n    return 0\n",
            "E_TYPE_012",
        ),
        (
            "recursive-struct",
            "struct Node:\n    next: Node\n\ndef main() -> int:\n    return 0\n",
            "E_TYPE_013",
        ),
    ];
    for (tag, src, want) in cases {
        let s = Scratch::new(tag);
        let f = s.write("case.ax", src);
        let (status, codes, err) = probe(&f, &["check"], &[]);
        assert_eq!(status, 1, "{tag}: {err}");
        assert_eq!(codes, vec![want], "{tag}: {err}");
    }
}

/// E_RESOLVE_001 — a named import of a name the module does not export.
#[test]
fn resolve_error_is_e_resolve_001() {
    let s = Scratch::new("resolve");
    s.write("util.ax", "def a() -> int:\n    return 1\n");
    let f = s.write("main.ax", "from util import missing\n\n\ndef main() -> int:\n    return 0\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_RESOLVE_001"]);
}

/// Identical-signature `extern def` declarations from two imported modules
/// are one C symbol (no E_RESOLVE_001); a differing signature is a conflict.
/// Also pins that stdlib.ax + os.ax no longer collide on `getenv`.
#[test]
fn extern_dedup_and_getenv_stdlib_resolution() {
    let s = Scratch::new("extern-dedup");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let stdlib = root.join("stdlib");
    let stdlib_s = stdlib.to_string_lossy().into_owned();
    let envs = [("AOXN_STDLIB", stdlib_s.as_str())];

    s.write("a.ax", "extern def dedup_fn(x: int) -> int\n");
    s.write("b_same.ax", "extern def dedup_fn(n: int) -> int\n");
    s.write("b_diff.ax", "extern def dedup_fn(n: string) -> string\n");
    let ok = s.write(
        "ok.ax",
        "import * from \"a.ax\"\nimport * from \"b_same.ax\"\n\ndef main() -> int:\n    return dedup_fn(1)\n",
    );
    let (status, codes, err) = probe(&ok, &["check"], &envs);
    assert_eq!(status, 0, "identical externs must merge: {err}");
    assert!(codes.is_empty(), "{err}");

    let bad = s.write(
        "bad.ax",
        "import * from \"a.ax\"\nimport * from \"b_diff.ax\"\n\ndef main() -> int:\n    return 0\n",
    );
    let (status, codes, err) = probe(&bad, &["check"], &envs);
    assert_eq!(status, 1, "differing extern signatures must conflict: {err}");
    assert_eq!(codes, vec!["E_RESOLVE_001"], "{err}");
    assert!(err.contains("comes from two modules"), "{err}");

    let os = s.write(
        "os_ok.ax",
        "import * from \"stdlib/stdlib.ax\"\nimport * from \"stdlib/os.ax\"\n\ndef main() -> int:\n    if os_getenv(\"PATH\") == \"\":\n        return 1\n    return 0\n",
    );
    let (status, codes, err) = probe(&os, &["check"], &envs);
    assert_eq!(status, 0, "stdlib + os must resolve getenv: {err}");
    assert!(codes.is_empty(), "{err}");
}

#[test]
fn missing_file_is_an_io_error_with_documented_code() {
    let s = Scratch::new("io");
    let f = s.0.join("does-not-exist.ax");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_IO_001"]);

    let (_status, again, _) = probe(&f, &["check"], &[]);
    assert_eq!(again, codes);
}

#[test]
fn link_failure_carries_documented_code() {
    let s = Scratch::new("link");
    // A call to an undefined C symbol compiles cleanly and fails at link time
    // with the real toolchain on every platform (a shell-script clang stand-in
    // cannot be spawned on Windows).
    let f = s.write(
        "ok.ax",
        "extern def aoxn_missing_symbol_for_link_test() -> int\n\ndef main() -> int:\n    return aoxn_missing_symbol_for_link_test()\n",
    );
    let out = s.0.join("out-bin");
    let f_s = f.to_string_lossy().into_owned();
    let out_s = out.to_string_lossy().into_owned();
    let args = ["build", f_s.as_str(), "-o", out_s.as_str(), "--json"];
    let (status, _out, err) = run(&args, &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert!(!err.contains("\"code\":null"), "{err}");
    let codes = codes(&err);
    assert_eq!(codes, vec!["E_LINK_001"], "stderr: {err}");
}

#[test]
fn cc_stage_failure_carries_documented_code() {
    let s = Scratch::new("cc");
    let f = s.write("ok.ax", "def main() -> int:\n    return 0\n");
    // Point AOXN_CLANG at a plain non-executable file (the `.ax` source
    // itself). `find_clang` accepts any existing file, then spawning it fails:
    // the C backend reports its own stage (`cc`), distinct from a link
    // failure. Unlike an empty PATH this cannot fall back to a bundled/system
    // clang on macOS or Windows.
    let fake = f.to_string_lossy().into_owned();
    let envs = [("AOXN_CLANG", fake.as_str())];
    let out = s.0.join("out-bin");
    let f_s = f.to_string_lossy().into_owned();
    let out_s = out.to_string_lossy().into_owned();
    let args = ["build", f_s.as_str(), "-o", out_s.as_str(), "--json"];
    let (status, _out, err) = run(&args, &envs);
    assert_eq!(status, 1, "stderr: {err}");
    assert!(!err.contains("\"code\":null"), "{err}");
    let codes = codes(&err);
    assert_eq!(codes, vec!["E_CC_001"], "stderr: {err}");
}

/// E_ASSET_001 — real CLI probe: a stylesheet `@import` that does not
/// resolve is an asset-stage error (not io/parse), and a circular `@import`
/// too.
#[test]
fn asset_failure_is_a_real_cli_probe() {
    let s = Scratch::new("asset");
    s.write("style.css", "@import \"./missing.css\";\nbody { color: red; }\n");
    let f = s.write("main.ax", "import * from \"./style.css\"\n\ndef main() -> int:\n    return 0\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_ASSET_001"], "stderr: {err}");
    assert!(err.contains("\"stage\":\"asset\""), "stderr: {err}");

    let s2 = Scratch::new("asset-cycle");
    s2.write("loop.css", "@import \"./loop.css\";\nbody { color: blue; }\n");
    let f2 = s2.write("main.ax", "import * from \"./loop.css\"\n\ndef main() -> int:\n    return 0\n");
    let (status, codes, err) = probe(&f2, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_ASSET_001"], "stderr: {err}");
}

// ---------------------------------------------------------------------------
// Backend stages without a known CLI source fixture (E_CODEGEN_001,
// E_INTERNAL_001): construct through the public `Diag` API and pin the
// documented code directly. This is CONSTRUCTED-ONLY coverage, not a claim
// that a CLI probe reaches the stage.
// ---------------------------------------------------------------------------

#[test]
fn backend_stage_codes_are_documented_constructed_only() {
    assert_constructed_code("codegen", "E_CODEGEN_001");
    assert_constructed_code("internal", "E_INTERNAL_001");
}

// ---------------------------------------------------------------------------
// Regression pins: the classifier used to misfile these by message wording.
// ---------------------------------------------------------------------------

/// A `return` whose value does not match the declared return type must file
/// under E_TYPE_002 (type mismatch), NOT E_TYPE_005 (control flow).
#[test]
fn return_type_mismatch_is_e_type_002_not_flow() {
    let s = Scratch::new("ret002");
    let f = s.write("r.ax", "def main() -> int:\n    return \"x\"\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_002"], "stderr: {err}");
    assert!(
        err.contains("'return' type mismatch: expected int, found string"),
        "stderr: {err}"
    );
}

/// `1 + "x"` is a type mismatch on the `+` operator. The error must name the
/// actual operand types both ways, not hardcode "concatenate string with ...".
#[test]
fn string_plus_int_reports_both_operand_types() {
    let s = Scratch::new("add002");
    let f = s.write("a.ax", "def main() -> int:\n    x = 1 + \"x\"\n    return 0\n");
    let (status, codes, err) = probe(&f, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_002"], "stderr: {err}");
    assert!(err.contains("cannot concatenate int with string"), "stderr: {err}");
    // The reverse direction must not spell "concatenate string with string".
    assert!(!err.contains("cannot concatenate string with string"), "stderr: {err}");
}

// ---------------------------------------------------------------------------
// Static regression: no message-keyword classifier remains in the source.
// ---------------------------------------------------------------------------

#[test]
fn no_classifier_or_message_based_code_inference_in_src() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for rel in ["src/lib.rs", "src/typecheck.rs"] {
        let src = std::fs::read_to_string(root.join(rel))
            .unwrap_or_else(|e| panic!("read {rel}: {e}"));
        assert!(!src.contains("classify_error"), "{rel} still defines/uses classify_error");
        assert!(!src.contains("classify_type"), "{rel} still defines/uses classify_type");
    }
    // The other source modules attach their stage's fixed code at the helper
    // (lex/parse/resolve/asset/cc/link/io); no keyword table may survive.
    for rel in [
        "src/lexer.rs", "src/parser.rs", "src/resolve.rs", "src/assets.rs",
        "src/rust.rs", "src/testcmd.rs", "src/ts/lexer.rs", "src/ts/parser.rs",
    ] {
        let src = std::fs::read_to_string(root.join(rel))
            .unwrap_or_else(|e| panic!("read {rel}: {e}"));
        assert!(!src.contains("classify_error"), "{rel} still references classify_error");
        assert!(!src.contains("classify_type"), "{rel} still references classify_type");
    }
}

/// Every documented error code is covered by at least one test above (CLI
/// probe or constructed diagnostic), so a removed code breaks this aggregate.
#[test]
fn every_documented_code_is_covered() {
    // Codes reached through the CLI fixtures above.
    let cli: Vec<&str> = vec![
        "E_LEX_001", "E_PARSE_001",
        "E_TYPE_001", "E_TYPE_002", "E_TYPE_003", "E_TYPE_004",
        "E_TYPE_005", "E_TYPE_006", "E_TYPE_007", "E_TYPE_008",
        "E_TYPE_009", "E_TYPE_010", "E_TYPE_011", "E_TYPE_012", "E_TYPE_013",
        "E_TYPE_014",
        "E_RESOLVE_001", "E_IO_001", "E_LINK_001", "E_CC_001",
        "E_ASSET_001",
    ];
    // No known CLI source fixture reaches these two stages: constructed-only.
    let constructed: Vec<&str> = vec!["E_CODEGEN_001", "E_INTERNAL_001"];
    for code in cli.iter().chain(constructed.iter()) {
        assert!(VALID_CODES.contains(code), "{code} is not documented");
    }
    assert_eq!(cli.len() + constructed.len(), VALID_CODES.len());
}
