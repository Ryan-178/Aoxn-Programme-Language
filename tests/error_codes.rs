//! Pins for the stable error-code Tooling contract (docs/spec.md → "Error
//! codes").
//!
//! Every error diagnostic carries a non-null code that belongs to the
//! documented table, and the same input reproduces the same code on repeated
//! runs. These drive the compiled `aoxn` binary with minimal substring/shape
//! assertions (no JSON parser), matching the rest of the contract tests.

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

#[test]
fn type_errors_cover_multiple_documented_categories() {
    let s = Scratch::new("type");

    // E_TYPE_003 — undefined name.
    let undef = s.write("undef.ax", "def main() -> int:\n    return missing\n");
    let (status, codes, err) = probe(&undef, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_003"]);

    // E_TYPE_002 — type mismatch.
    let mm = s.write("mm.ax", "def main() -> int:\n    x: int = \"hello\"\n    return x\n");
    let (status, codes, err) = probe(&mm, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_002"]);

    // E_TYPE_001 — declaration / name conflict.
    let dup = s.write("dup.ax", "def f(a: int, a: int) -> int:\n    return a\n\ndef main() -> int:\n    return f(1)\n");
    let (status, codes, err) = probe(&dup, &["check"], &[]);
    assert_eq!(status, 1, "stderr: {err}");
    assert_eq!(codes, vec!["E_TYPE_001"]);

    // determinism across the category set.
    for f in [&undef, &mm, &dup] {
        let (_, again, _) = probe(f, &["check"], &[]);
        let (_, first, _) = probe(f, &["check"], &[]);
        assert_eq!(again, first);
    }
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
    let f = s.write("ok.ax", "def main() -> int:\n    return 0\n");
    // Test-only clang stand-in: compile the object with gcc, reject the link
    // step so the failure reaches the `link` stage.
    let bin = s.0.join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let clang = bin.join("clang");
    std::fs::write(
        &clang,
        "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = \"-c\" ]; then exec gcc \"$@\"; fi; done\nexit 1\n",
    )
    .expect("write wrapper");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&clang, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let clang_s = clang.to_string_lossy().into_owned();
    let envs = [("PATH", path.as_str()), ("AOXN_CLANG", clang_s.as_str())];
    let out = s.0.join("out-bin");
    let f_s = f.to_string_lossy().into_owned();
    let out_s = out.to_string_lossy().into_owned();
    let args = ["build", f_s.as_str(), "-o", out_s.as_str(), "--json"];
    let (status, _out, err) = run(&args, &envs);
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

#[test]
fn classifier_matches_the_documented_table() {
    assert_eq!(aoxn::classify_error("lex", "unexpected character '@'"), "E_LEX_001");
    assert_eq!(aoxn::classify_error("parse", "expected an expression"), "E_PARSE_001");
    assert_eq!(aoxn::classify_error("resolve", "comes from two modules"), "E_RESOLVE_001");
    assert_eq!(aoxn::classify_error("asset", "stylesheet failed to load"), "E_ASSET_001");
    assert_eq!(aoxn::classify_error("io", "cannot open 'x.ax'"), "E_IO_001");
    assert_eq!(aoxn::classify_error("link", "clang linking failed with exit code"), "E_LINK_001");
    assert_eq!(aoxn::classify_error("cc", "clang failed with exit code"), "E_CC_001");
    assert_eq!(aoxn::classify_error("codegen", "emitter hit an invariant"), "E_CODEGEN_001");
    assert_eq!(aoxn::classify_error("internal", "cache race"), "E_INTERNAL_001");

    // type-stage subtype split.
    assert_eq!(aoxn::classify_error("type", "duplicate parameter 'a' in function 'f'"), "E_TYPE_001");
    assert_eq!(
        aoxn::classify_error("type", "cannot initialize 'x: int' with an expression of type string"),
        "E_TYPE_002"
    );
    assert_eq!(aoxn::classify_error("type", "unknown variable 'missing'"), "E_TYPE_003");
    assert_eq!(aoxn::classify_error("type", "function 'f' expects 1 argument(s)"), "E_TYPE_004");
    assert_eq!(aoxn::classify_error("type", "program has no 'main' function"), "E_TYPE_005");
    assert_eq!(aoxn::classify_error("type", "cannot take a reference to a value"), "E_TYPE_006");
    assert_eq!(
        aoxn::classify_error("type", "constraint `T: Eq` of 'f' is not satisfied by int"),
        "E_TYPE_007"
    );
    assert_eq!(aoxn::classify_error("type", "some uncategorized type edge"), "E_TYPE_008");

    // An unknown stage must still produce a non-empty, non-null code.
    let fallback = aoxn::classify_error("weird-stage", "x");
    assert!(!fallback.is_empty());
    assert!(VALID_CODES.contains(&fallback));
}
