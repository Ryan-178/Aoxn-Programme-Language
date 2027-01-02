//! Differential error-code tests for the Rust CLI and the self-hosted stage1 CLI.
//!
//! Every diagnostic now carries an explicit documented code emitted at the
//! error site; the CLI no longer guesses a code from the message keywords.
//! This test builds the selfhost CLI once (stage1), then drives the Rust CLI
//! and stage1 over the same fixtures and compares `errors[0].stage`, `code` and
//! the semantic message text. The pinned expected codes below mirror the
//! documented table in `docs/spec.md` → "Error codes":
//!
//!   E_LEX_001, E_PARSE_001, E_TYPE_001..014, E_RESOLVE_001, E_CODEGEN_001,
//!   E_LINK_001, E_IO_001, E_ASSET_001, E_CC_001, E_INTERNAL_001
//!
//! Only `check --json` is exercised here; stage2 is not rebuilt (that is the
//! `tooling_contract` job).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use aoxn::build_paths_exe;

mod json {
    /// A parsed JSON value. Numbers keep their lexical shape: integers stay
    /// [`Int`](Json::Int) unless the source carried a fraction or an exponent.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Json {
        Null,
        Bool(bool),
        Int(i64),
        Num(f64),
        Str(String),
        Arr(Vec<Json>),
        Obj(Vec<(String, Json)>),
    }

    impl Json {
        pub fn kind(&self) -> &'static str {
            match self {
                Json::Null => "null",
                Json::Bool(_) => "bool",
                Json::Int(_) => "int",
                Json::Num(_) => "number",
                Json::Str(_) => "string",
                Json::Arr(_) => "array",
                Json::Obj(_) => "object",
            }
        }

        pub fn as_obj(&self) -> Result<&[(String, Json)], String> {
            match self {
                Json::Obj(v) => Ok(v),
                other => Err(format!("expected object, got {}", other.kind())),
            }
        }

        pub fn get(&self, key: &str) -> Result<&Json, String> {
            self.as_obj()?
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v)
                .ok_or_else(|| format!("missing field `{key}`"))
        }

        pub fn as_arr(&self) -> Result<&[Json], String> {
            match self {
                Json::Arr(v) => Ok(v),
                other => Err(format!("expected array, got {}", other.kind())),
            }
        }

        pub fn as_str(&self) -> Result<&str, String> {
            match self {
                Json::Str(v) => Ok(v),
                other => Err(format!("expected string, got {}", other.kind())),
            }
        }
    }

    /// Parse a whole JSON document. Rejects trailing non-whitespace,
    /// unterminated composites/strings, duplicate object keys, invalid escapes
    /// and malformed numbers.
    pub fn parse(input: &str) -> Result<Json, String> {
        let mut p = Parser { b: input.as_bytes(), i: 0 };
        p.ws();
        let v = p.value()?;
        p.ws();
        if p.i != p.b.len() {
            return Err(format!("trailing character at byte {}", p.i));
        }
        Ok(v)
    }

    struct Parser<'a> {
        b: &'a [u8],
        i: usize,
    }

    impl<'a> Parser<'a> {
        fn ws(&mut self) {
            while let Some(c) = self.peek() {
                if matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
                    self.i += 1;
                } else {
                    break;
                }
            }
        }

        fn peek(&self) -> Option<u8> {
            self.b.get(self.i).copied()
        }

        fn peek_at(&self, off: usize) -> Option<u8> {
            self.b.get(self.i + off).copied()
        }

        fn expect(&mut self, c: u8) -> Result<(), String> {
            match self.peek() {
                Some(x) if x == c => {
                    self.i += 1;
                    Ok(())
                }
                Some(x) => Err(format!("expected `{}` at byte {}, got `{}`", c as char, self.i, x as char)),
                None => Err(format!("expected `{}` at end of input", c as char)),
            }
        }

        fn value(&mut self) -> Result<Json, String> {
            match self.peek() {
                Some(b'{') => self.object(),
                Some(b'[') => self.array(),
                Some(b'"') => Ok(Json::Str(self.string()?)),
                Some(b't') => self.lit("true", Json::Bool(true)),
                Some(b'f') => self.lit("false", Json::Bool(false)),
                Some(b'n') => self.lit("null", Json::Null),
                Some(b'-') | Some(b'0'..=b'9') => self.number(),
                Some(c) => Err(format!("unexpected `{}` at byte {}", c as char, self.i)),
                None => Err("unexpected end of input".into()),
            }
        }

        fn object(&mut self) -> Result<Json, String> {
            self.expect(b'{')?;
            let mut out: Vec<(String, Json)> = Vec::new();
            self.ws();
            if self.peek() == Some(b'}') {
                self.i += 1;
                return Ok(Json::Obj(out));
            }
            loop {
                self.ws();
                let key = self.string()?;
                self.ws();
                self.expect(b':')?;
                self.ws();
                let val = self.value()?;
                if out.iter().any(|(k, _)| k == &key) {
                    return Err(format!("duplicate key `{key}` at byte {}", self.i));
                }
                out.push((key, val));
                self.ws();
                match self.peek() {
                    Some(b',') => {
                        self.i += 1;
                    }
                    Some(b'}') => {
                        self.i += 1;
                        break;
                    }
                    _ => return Err("expected ',' or '}' in object".into()),
                }
            }
            Ok(Json::Obj(out))
        }

        fn array(&mut self) -> Result<Json, String> {
            self.expect(b'[')?;
            let mut out: Vec<Json> = Vec::new();
            self.ws();
            if self.peek() == Some(b']') {
                self.i += 1;
                return Ok(Json::Arr(out));
            }
            loop {
                self.ws();
                out.push(self.value()?);
                self.ws();
                match self.peek() {
                    Some(b',') => {
                        self.i += 1;
                    }
                    Some(b']') => {
                        self.i += 1;
                        break;
                    }
                    _ => return Err("expected ',' or ']' in array".into()),
                }
            }
            Ok(Json::Arr(out))
        }

        fn string(&mut self) -> Result<String, String> {
            self.expect(b'"')?;
            let mut s = String::new();
            loop {
                match self.peek() {
                    None => return Err("unterminated string".into()),
                    Some(b'"') => {
                        self.i += 1;
                        break;
                    }
                    Some(b'\\') => {
                        self.i += 1;
                        match self.peek() {
                            Some(b'"') => {
                                s.push('"');
                                self.i += 1;
                            }
                            Some(b'\\') => {
                                s.push('\\');
                                self.i += 1;
                            }
                            Some(b'/') => {
                                s.push('/');
                                self.i += 1;
                            }
                            Some(b'b') => {
                                s.push('\u{8}');
                                self.i += 1;
                            }
                            Some(b'f') => {
                                s.push('\u{c}');
                                self.i += 1;
                            }
                            Some(b'n') => {
                                s.push('\n');
                                self.i += 1;
                            }
                            Some(b'r') => {
                                s.push('\r');
                                self.i += 1;
                            }
                            Some(b't') => {
                                s.push('\t');
                                self.i += 1;
                            }
                            Some(b'u') => {
                                self.i += 1;
                                let mut cp = self.hex4()?;
                                if (0xD800..=0xDBFF).contains(&cp) {
                                    if self.peek() != Some(b'\\') || self.peek_at(1) != Some(b'u') {
                                        return Err("lone high surrogate in \\u escape".into());
                                    }
                                    self.i += 2;
                                    let lo = self.hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&lo) {
                                        return Err("invalid low surrogate in \\u escape".into());
                                    }
                                    cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                } else if (0xDC00..=0xDFFF).contains(&cp) {
                                    return Err("lone low surrogate in \\u escape".into());
                                }
                                s.push(char::from_u32(cp).ok_or("invalid unicode codepoint")?);
                            }
                            _ => return Err("invalid escape sequence".into()),
                        }
                    }
                    Some(c) if c < 0x20 => return Err("control character inside string".into()),
                    Some(_) => {
                        let start = self.i;
                        while let Some(c) = self.peek() {
                            if c == b'"' || c == b'\\' || c < 0x20 {
                                break;
                            }
                            self.i += 1;
                        }
                        let chunk = std::str::from_utf8(&self.b[start..self.i])
                            .map_err(|_| "invalid utf-8 in string")?;
                        s.push_str(chunk);
                    }
                }
            }
            Ok(s)
        }

        fn hex4(&mut self) -> Result<u32, String> {
            let mut v: u32 = 0;
            for _ in 0..4 {
                let c = self.peek().ok_or("truncated \\u escape")?;
                let d = (c as char).to_digit(16).ok_or("invalid hex digit in \\u escape")?;
                v = v * 16 + d;
                self.i += 1;
            }
            Ok(v)
        }

        fn number(&mut self) -> Result<Json, String> {
            let start = self.i;
            if self.peek() == Some(b'-') {
                self.i += 1;
            }
            match self.peek() {
                Some(b'0') => {
                    self.i += 1;
                    if let Some(c) = self.peek() {
                        if c.is_ascii_digit() {
                            return Err("leading zero in number".into());
                        }
                    }
                }
                Some(b'1'..=b'9') => {
                    while let Some(c) = self.peek() {
                        if c.is_ascii_digit() {
                            self.i += 1;
                        } else {
                            break;
                        }
                    }
                }
                _ => return Err("invalid number".into()),
            }
            let mut is_float = false;
            if self.peek() == Some(b'.') {
                is_float = true;
                self.i += 1;
                let mut any = false;
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        self.i += 1;
                        any = true;
                    } else {
                        break;
                    }
                }
                if !any {
                    return Err("empty fraction in number".into());
                }
            }
            if matches!(self.peek(), Some(b'e') | Some(b'E')) {
                is_float = true;
                self.i += 1;
                if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                    self.i += 1;
                }
                let mut any = false;
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        self.i += 1;
                        any = true;
                    } else {
                        break;
                    }
                }
                if !any {
                    return Err("empty exponent in number".into());
                }
            }
            let text = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "invalid number utf8")?;
            if is_float {
                text.parse::<f64>().map(Json::Num).map_err(|e| e.to_string())
            } else {
                text.parse::<i64>()
                    .map(Json::Int)
                    .or_else(|_| text.parse::<f64>().map(Json::Num))
                    .map_err(|e| e.to_string())
            }
        }

        fn lit(&mut self, word: &str, value: Json) -> Result<Json, String> {
            for w in word.as_bytes() {
                if self.peek() == Some(*w) {
                    self.i += 1;
                } else {
                    return Err(format!("invalid literal, expected `{word}`"));
                }
            }
            Ok(value)
        }
    }
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("aoxn-errcodes-{}-{tag}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Scratch(dir)
    }

}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One parsed diagnostic report from a `check --json` payload.
struct Report {
    stage: String,
    code: String,
    message: String,
}

fn parse_report(payload: &str, where_: &str) -> Report {
    let doc = json::parse(payload.trim()).unwrap_or_else(|e| {
        panic!("{where_}: report is not parseable JSON: {e}: {payload}")
    });
    let errors = doc
        .get("errors")
        .unwrap_or_else(|e| panic!("{where_}: {e}"))
        .as_arr()
        .unwrap_or_else(|e| panic!("{where_}: errors: {e}"));
    assert!(!errors.is_empty(), "{where_}: expected an error diagnostic, payload: {payload}");
    let e = &errors[0];
    let str_field = |key: &str| -> String {
        e.get(key)
            .ok()
            .and_then(|v| v.as_str().ok())
            .unwrap_or("")
            .to_string()
    };
    let stage = str_field("stage");
    let code = str_field("code");
    let message = str_field("message");
    assert!(!code.is_empty(), "{where_}: diagnostic code must not be empty: {payload}");
    Report { stage, code, message }
}

struct Ctx {
    root: PathBuf,
    dir: PathBuf,
    rust_cli: PathBuf,
    stage1: PathBuf,
    clang: Option<PathBuf>,
}

impl Ctx {
    fn invoke(&self, exe: &Path, args: &[&str]) -> (i32, String, String) {
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .current_dir(&self.dir)
            .stdin(Stdio::null())
            .env("AOXN_STDLIB", self.root.join("stdlib"))
            .env("AOXN_CACHE_DIR", self.dir.join("cache"))
            .env_remove("AOXN_NO_GC")
            .env_remove("AOXN_GC_RUNTIME");
        if let Some(clang) = &self.clang {
            cmd.env("AOXN_CLANG", clang);
            if let Some(parent) = clang.parent() {
                let mut paths = vec![parent.to_path_buf()];
                if let Some(p) = std::env::var_os("PATH") {
                    paths.extend(std::env::split_paths(&p));
                }
                cmd.env("PATH", std::env::join_paths(paths).unwrap());
            }
        }
        let out = cmd.output().expect("run CLI");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// Run `check <file> --json` on one CLI; the report is on stderr.
    fn check(&self, exe: &Path, file: &Path, label: &str) -> Report {
        let file_s = file.to_string_lossy().into_owned();
        let (status, _out, err) = self.invoke(exe, &["check", file_s.as_str(), "--json"]);
        assert_eq!(status, 1, "{label}: expected check to fail\nstderr: {err}");
        parse_report(&err, label)
    }
}

struct Fixture {
    label: &'static str,
    source: &'static str,
    expected_stage: &'static str,
    expected_code: &'static str,
    /// substring that must appear in the stage1 message (semantic check)
    message_contains: &'static str,
}

const METHOD_CALL: &str = "\
struct P:
    x: int

def P.get(self: P, y: int) -> int:
    return self.x

def main() -> int:
    p = P(x=1)
    print(p.get())
    return 0
";

const RETURN_MISMATCH: &str = "def main() -> int:\n    return \"x\"\n";

const CONCAT: &str = "def main() -> int:\n    return 1 + \"x\"\n";

const LEX_BAD: &str = "@\n";

const PARSE_BAD: &str = "def f(x: int y: int) -> int:\n    return x\n";

const UNDEFINED: &str = "def main() -> int:\n    return missing\n";

const DUP_PARAM: &str = "\
def f(a: int, a: int) -> int:
    return a

def main() -> int:
    return f(1, 2)
";

const REF_TEMP: &str = "def main() -> int:\n    r = ref 1\n    return 0\n";

const TRAIT_IMPL: &str = "\
struct P:
    x: int

impl MissingTrait for P:
    def close(self: P):
        return 0

def main() -> int:
    return 0
";
const MATCH_NONEXHAUSTIVE: &str = "\
enum S:
    A(x: int)
    B(y: int)

def main() -> int:
    s = S.A(1)
    match s:
        case A(a):
            print(a)
    return 0
";

const NARROWED_WRITE: &str = "\
struct P:
    x: int

def main() -> int:
    v: P | None = P(x=1)
    if v is not None:
        set_field_int(v, \"x\", 2)
    return 0
";

const EMPTY_DICT: &str = "def main() -> int:\n    d = {}\n    return 0\n";

const BAD_FMT: &str = "def main() -> int:\n    x = 1.5\n    print(f\"{x:q}\")\n    return 0\n";

const RECURSIVE_STRUCT: &str = "struct Node:\n    next: Node\n\ndef main() -> int:\n    return 0\n";

const LAMBDA_INFER: &str = "def main() -> int:\n    f = lambda x: x\n    return 0\n";

const LAMBDA_RAW_CAPTURE: &str = "def main() -> int:\n    k = 1\n    f: fn(int) -> int = lambda x: x + k\n    return f(2) - 3\n";

fn fixtures() -> Vec<Fixture> {
    vec![
        // The three regression cases previously misfiled by message-keyword guessing.
        Fixture {
            label: "method-args",
            source: METHOD_CALL,
            expected_stage: "type",
            expected_code: "E_TYPE_004",
            message_contains: "expects 1 argument",
        },
        Fixture {
            label: "return-mismatch",
            source: RETURN_MISMATCH,
            expected_stage: "type",
            expected_code: "E_TYPE_002",
            message_contains: "type mismatch",
        },
        Fixture {
            label: "concat",
            source: CONCAT,
            expected_stage: "type",
            expected_code: "E_TYPE_002",
            message_contains: "cannot concatenate",
        },
        Fixture {
            label: "lex",
            source: LEX_BAD,
            expected_stage: "lex",
            expected_code: "E_LEX_001",
            message_contains: "unexpected character",
        },
        Fixture {
            label: "parse",
            source: PARSE_BAD,
            expected_stage: "parse",
            expected_code: "E_PARSE_001",
            message_contains: "",
        },
        Fixture {
            label: "undefined-name",
            source: UNDEFINED,
            expected_stage: "type",
            expected_code: "E_TYPE_003",
            message_contains: "unknown variable",
        },
        Fixture {
            label: "duplicate-param",
            source: DUP_PARAM,
            expected_stage: "type",
            expected_code: "E_TYPE_001",
            message_contains: "duplicate parameter",
        },
        Fixture {
            label: "ref-rule",
            source: REF_TEMP,
            expected_stage: "type",
            expected_code: "E_TYPE_006",
            message_contains: "ref",
        },
        Fixture {
            label: "trait-impl",
            source: TRAIT_IMPL,
            expected_stage: "type",
            expected_code: "E_TYPE_007",
            message_contains: "impl of unknown trait",
        },
        Fixture {
            label: "match-nonexhaustive",
            source: MATCH_NONEXHAUSTIVE,
            expected_stage: "type",
            expected_code: "E_TYPE_009",
            message_contains: "not exhaustive",
        },
        Fixture {
            label: "narrowed-field-write",
            source: NARROWED_WRITE,
            expected_stage: "type",
            expected_code: "E_TYPE_010",
            message_contains: "cannot write a field",
        },
        Fixture {
            label: "empty-dict-literal",
            source: EMPTY_DICT,
            expected_stage: "type",
            expected_code: "E_TYPE_011",
            message_contains: "empty dict literal needs an annotation",
        },
        Fixture {
            label: "bad-format-spec",
            source: BAD_FMT,
            expected_stage: "type",
            expected_code: "E_TYPE_012",
            message_contains: "unsupported format specifier",
        },
        Fixture {
            label: "recursive-struct",
            source: RECURSIVE_STRUCT,
            expected_stage: "type",
            expected_code: "E_TYPE_013",
            message_contains: "recursive struct",
        },
        Fixture {
            label: "lambda-infer",
            source: LAMBDA_INFER,
            expected_stage: "type",
            expected_code: "E_TYPE_008",
            message_contains: "cannot infer the type of lambda parameter",
        },
        Fixture {
            label: "lambda-raw-capture",
            source: LAMBDA_RAW_CAPTURE,
            expected_stage: "type",
            expected_code: "E_TYPE_014",
            message_contains: "cannot be a raw",
        },
    ]
}

#[test]
fn rust_and_stage1_agree_on_error_codes() {
    let scratch = Scratch::new("errcodes");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cli_src = root.join("selfhost").join("cli.ax");

    // No silent fallback: a missing C toolchain aborts the test instead of
    // producing a half-built or mis-linked stage1.
    let clang = aoxn::find_clang().expect(
        "no C compiler found: set AOXN_CLANG or add clang/LLVM to PATH before running this test",
    );

    let stage1 = scratch.0.join(format!("stage1{}", std::env::consts::EXE_SUFFIX));
    build_paths_exe(&[cli_src.display().to_string()], &stage1, true)
        .expect("Rust-build the selfhost CLI (stage1)");

    let ctx = Ctx {
        root,
        dir: scratch.0.clone(),
        rust_cli: PathBuf::from(env!("CARGO_BIN_EXE_aoxn")),
        stage1,
        clang: Some(clang),
    };

    let mut failures: Vec<String> = Vec::new();
    for fx in fixtures() {
        let file = ctx.dir.join(format!("{}.ax", fx.label));
        fs::write(&file, fx.source).expect("write fixture");

        let rust = ctx.check(&ctx.rust_cli, &file, &format!("rust/{}", fx.label));
        let selfhost = ctx.check(&ctx.stage1, &file, &format!("stage1/{}", fx.label));

        // Stage must agree between the two frontends.
        if rust.stage != selfhost.stage {
            failures.push(format!(
                "[{}] stage mismatch: rust={} selfhost={}",
                fx.label, rust.stage, selfhost.stage
            ));
        }
        if selfhost.stage != fx.expected_stage {
            failures.push(format!(
                "[{}] unexpected stage: expected {}, got {}",
                fx.label, fx.expected_stage, selfhost.stage
            ));
        }

        // The selfhost diagnostic carries the documented explicit code.
        if selfhost.code != fx.expected_code {
            failures.push(format!(
                "[{}] selfhost code mismatch: expected {}, got {} (message: {})",
                fx.label, fx.expected_code, selfhost.code, selfhost.message
            ));
        }

        // Semantic message check on the selfhost side.
        if !fx.message_contains.is_empty() && !selfhost.message.contains(fx.message_contains) {
            failures.push(format!(
                "[{}] selfhost message `{}` does not contain `{}`",
                fx.label, selfhost.message, fx.message_contains
            ));
        }

        // Rust and stage1 must agree on the documented code for the same input.
        if rust.code != selfhost.code {
            failures.push(format!(
                "[{}] code mismatch: rust={} selfhost={} (selfhost message: {})",
                fx.label, rust.code, selfhost.code, selfhost.message
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "diagnostic mismatches:\n{}",
        failures.join("\n")
    );
}

/// Missing source file is an `io` stage error on both CLIs.
#[test]
fn missing_file_is_io_error_on_both_clis() {
    let scratch = Scratch::new("errcodes-io");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cli_src = root.join("selfhost").join("cli.ax");
    let clang = aoxn::find_clang().expect("no C compiler: set AOXN_CLANG or PATH");
    let stage1 = scratch.0.join(format!("stage1{}", std::env::consts::EXE_SUFFIX));
    build_paths_exe(&[cli_src.display().to_string()], &stage1, true)
        .expect("Rust-build the selfhost CLI (stage1)");

    let ctx = Ctx {
        root,
        dir: scratch.0.clone(),
        rust_cli: PathBuf::from(env!("CARGO_BIN_EXE_aoxn")),
        stage1,
        clang: Some(clang),
    };

    let missing = ctx.dir.join("does-not-exist.ax");
    let rust = ctx.check(&ctx.rust_cli, &missing, "rust/missing-file");
    let selfhost = ctx.check(&ctx.stage1, &missing, "stage1/missing-file");

    assert_eq!(rust.stage, "io");
    assert_eq!(selfhost.stage, "io");
    assert_eq!(rust.code, "E_IO_001");
    assert_eq!(selfhost.code, "E_IO_001");
    assert_eq!(rust.code, selfhost.code);
    assert!(selfhost.message.contains("cannot open"));
}


/// Resolve-stage parity (E_RESOLVE_001) and the identical-extern rule:
/// cross-module `extern def` declarations with the same signature merge, while
/// differing signatures, duplicate top-level definitions, missing selective
/// names and duplicate module aliases fail identically on both CLIs.
#[test]
fn resolve_errors_and_identical_externs_agree_on_both_clis() {
    let scratch = Scratch::new("errcodes-resolve");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cli_src = root.join("selfhost").join("cli.ax");
    let clang = aoxn::find_clang().expect("no C compiler: set AOXN_CLANG or PATH");
    let stage1 = scratch.0.join(format!("stage1{}", std::env::consts::EXE_SUFFIX));
    build_paths_exe(&[cli_src.display().to_string()], &stage1, true)
        .expect("Rust-build the selfhost CLI (stage1)");

    let ctx = Ctx {
        root,
        dir: scratch.0.clone(),
        rust_cli: PathBuf::from(env!("CARGO_BIN_EXE_aoxn")),
        stage1,
        clang: Some(clang),
    };
    let cases = ctx.dir.join("resolve_cases");
    fs::create_dir_all(&cases).expect("mkdir resolve_cases");
    fs::write(cases.join("ext_a.ax"), "extern def r_ext(x: int) -> int\n").unwrap();
    fs::write(cases.join("ext_b_same.ax"), "extern def r_ext(x: int) -> int\n").unwrap();
    fs::write(cases.join("ext_b_diff.ax"), "extern def r_ext(x: string) -> string\n").unwrap();
    fs::write(cases.join("dup_a.ax"), "def r_dup() -> int:\n    return 1\n").unwrap();
    fs::write(cases.join("dup_b.ax"), "def r_dup() -> int:\n    return 2\n").unwrap();
    fs::write(
        cases.join("ok_same.ax"),
        "import * from \"./ext_a.ax\"\nimport * from \"./ext_b_same.ax\"\n\ndef main() -> int:\n    return r_ext(1)\n",
    )
    .unwrap();
    fs::write(
        cases.join("bad_diff.ax"),
        "import * from \"./ext_a.ax\"\nimport * from \"./ext_b_diff.ax\"\n\ndef main() -> int:\n    return 0\n",
    )
    .unwrap();
    fs::write(
        cases.join("bad_dup.ax"),
        "import * from \"./dup_a.ax\"\nimport * from \"./dup_b.ax\"\n\ndef main() -> int:\n    return 0\n",
    )
    .unwrap();
    fs::write(
        cases.join("bad_sel.ax"),
        "from dup_a import missing\n\ndef main() -> int:\n    return 0\n",
    )
    .unwrap();
    fs::write(cases.join("alias_a.ax"), "def p() -> int:\n    return 1\n").unwrap();
    fs::write(cases.join("alias_b.ax"), "def p() -> int:\n    return 2\n").unwrap();
    fs::write(
        cases.join("bad_alias.ax"),
        "import alias_a as q\nimport alias_b as q\n\ndef main() -> int:\n    return 0\n",
    )
    .unwrap();
    fs::write(
        cases.join("ok_getenv.ax"),
        "import * from \"stdlib/stdlib.ax\"\nimport * from \"stdlib/os.ax\"\n\ndef main() -> int:\n    if os_getenv(\"PATH\") == \"\":\n        return 1\n    return 0\n",
    )
    .unwrap();

    // Identical extern signatures and the stdlib stdlib.ax+os.ax pair compile.
    for rel in ["ok_same.ax", "ok_getenv.ax"] {
        let file = cases.join(rel);
        let file_s = file.to_string_lossy().into_owned();
        for (label, exe) in [("rust", &ctx.rust_cli), ("stage1", &ctx.stage1)] {
            let (status, _out, err) = ctx.invoke(exe, &["check", file_s.as_str(), "--json"]);
            assert_eq!(status, 0, "{label}/{rel} should pass:\n{err}");
        }
    }

    let mut failures = Vec::new();
    for (rel, needle) in [
        ("bad_diff.ax", "comes from two modules"),
        ("bad_dup.ax", "comes from two modules"),
        ("bad_sel.ax", "no top-level name"),
        ("bad_alias.ax", "module name"),
    ] {
        let file = cases.join(rel);
        let rust = ctx.check(&ctx.rust_cli, &file, &format!("rust/{rel}"));
        let selfhost = ctx.check(&ctx.stage1, &file, &format!("stage1/{rel}"));
        if rust.stage != "resolve" || selfhost.stage != "resolve" {
            failures.push(format!("[{rel}] stage: rust={} selfhost={}", rust.stage, selfhost.stage));
        }
        if rust.code != "E_RESOLVE_001" || selfhost.code != "E_RESOLVE_001" {
            failures.push(format!("[{rel}] code: rust={} selfhost={} ({} / {})", rust.code, selfhost.code, rust.message, selfhost.message));
        }
        if !rust.message.contains(needle) || !selfhost.message.contains(needle) {
            failures.push(format!("[{rel}] message missing `{needle}`: rust=`{}` selfhost=`{}`", rust.message, selfhost.message));
        }
    }
    assert!(failures.is_empty(), "resolve parity failures:\n{}", failures.join("\n"));
}
