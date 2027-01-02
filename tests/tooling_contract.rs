//! Black-box pins for the AI-native tooling contract: the machine-readable
//! report schema, exit codes, reproducible C output, the `symbols` document
//! shape, and non-interactive batch behavior.
//!
//! These drive the compiled `aoxn` binary (`CARGO_BIN_EXE_aoxn`) and, when a
//! C linker is available, the self-hosted stage1/stage2 CLIs rather than the
//! library, because the contract that matters is the command line, the exit
//! code and the bytes a caller parses off stdout/stderr. See
//! `docs/spec.md` → "Diagnostic JSON report schema" and "`symbols` JSON
//! structure".
//!
//! Protocol assertions are made against a parsed, typed JSON document: this
//! file carries its own zero-dependency JSON parser (see the `json` module).
//! No `contains`/`substring` matching is used to pin schema fields, types,
//! ranges or codes; human prose on stderr is only checked to be non-JSON.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use json::Json;

const AOXN: &str = env!("CARGO_BIN_EXE_aoxn");
static COUNTER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Zero-dependency JSON parser
// ---------------------------------------------------------------------------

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

        pub fn as_bool(&self) -> Result<bool, String> {
            match self {
                Json::Bool(v) => Ok(*v),
                other => Err(format!("expected bool, got {}", other.kind())),
            }
        }

        pub fn as_int(&self) -> Result<i64, String> {
            match self {
                Json::Int(v) => Ok(*v),
                other => Err(format!("expected int, got {}", other.kind())),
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

    // ---- parser unit tests -------------------------------------------------

    #[test]
    fn parses_objects_arrays_and_scalars() {
        let v = parse(r#"{"a": 1, "b": [-1, 3.14, 1e3, 2.5E-2, true, false, null, "x"]}"#).unwrap();
        let obj = v.as_obj().unwrap();
        assert_eq!(obj.len(), 2);
        let b = v.get("b").unwrap().as_arr().unwrap();
        assert_eq!(b[0].as_int().unwrap(), -1);
        assert!(matches!(b[1], Json::Num(_)));
        assert!(matches!(b[2], Json::Num(_)));
        assert_eq!(b[5].as_bool().unwrap(), false);
        assert_eq!(b[7].as_str().unwrap(), "x");
    }

    #[test]
    fn parses_string_escapes_and_surrogates() {
        let v = parse(r#"{"s": "quote\" back\\ slash/ nl\n cr\r tab\t uni\u00e9 pair\uD83D\uDE00"}"#).unwrap();
        let s = v.get("s").unwrap().as_str().unwrap();
        assert_eq!(
            s,
            "quote\" back\\ slash/ nl\n cr\r tab\t uni\u{00e9} pair\u{1F600}"
        );
    }

    #[test]
    fn rejects_trailing_characters() {
        assert!(parse(r#"{"a":1}x"#).is_err());
        assert!(parse(r#"[1,2] "#).is_ok());
        assert!(parse(r#"123abc"#).is_err());
        assert!(parse(r#"null,"a""#).is_err());
    }

    #[test]
    fn rejects_unterminated_input() {
        assert!(parse(r#"{"a":1"#).is_err());
        assert!(parse(r#"[1,2"#).is_err());
        assert!(parse(r#""abc"#).is_err());
        assert!(parse(r#"{"a":"b"#).is_err());
        assert!(parse(r#"{"a":}"#).is_err());
    }

    #[test]
    fn rejects_duplicate_keys() {
        assert!(parse(r#"{"a":1,"a":2}"#).is_err());
    }

    #[test]
    fn rejects_malformed_numbers_and_escapes() {
        assert!(parse(r#"01"#).is_err());
        assert!(parse(r#"1."#).is_err());
        assert!(parse(r#".5"#).is_err());
        assert!(parse(r#"1e"#).is_err());
        assert!(parse(r#"{"a":"\q"}"#).is_err());
        assert!(parse(r#"{"a":"\u12"}"#).is_err());
        assert!(parse(r#"{"a":"lone \uD800 end"}"#).is_err());
        assert!(parse(r#"{"a":"raw newline\n"}"#).is_ok());
    }
}

// ---------------------------------------------------------------------------
// Contract constants
// ---------------------------------------------------------------------------

/// Stable stage tokens, per `docs/spec.md` → Diagnostic JSON report schema.
const KNOWN_STAGES: &[&str] = &[
    "lex", "parse", "type", "resolve", "codegen", "internal", "link", "io", "asset", "cc",
];

/// Warning code tags accepted today (`W001` unused binding, `W002` typed hole).
const WARNING_CODES: &[&str] = &["W001", "W002"];

/// Documented error code table (`docs/spec.md` → Error codes).
const DOCUMENTED_ERROR_CODES: &[&str] = &[
    "E_LEX_001", "E_PARSE_001",
    "E_TYPE_001", "E_TYPE_002", "E_TYPE_003", "E_TYPE_004",
    "E_TYPE_005", "E_TYPE_006", "E_TYPE_007", "E_TYPE_008",
    "E_TYPE_009", "E_TYPE_010", "E_TYPE_011", "E_TYPE_012", "E_TYPE_013",
    "E_RESOLVE_001", "E_CODEGEN_001", "E_LINK_001", "E_IO_001",
    "E_ASSET_001", "E_CC_001", "E_INTERNAL_001",
];

/// `E_<PREFIX>_<NNN>` → the stage token that prefix corresponds to.
fn code_prefix_stage(code: &str) -> Option<&'static str> {
    match code {
        c if c.starts_with("E_LEX_") => Some("lex"),
        c if c.starts_with("E_PARSE_") => Some("parse"),
        c if c.starts_with("E_TYPE_") => Some("type"),
        c if c.starts_with("E_RESOLVE_") => Some("resolve"),
        c if c.starts_with("E_CODEGEN_") => Some("codegen"),
        c if c.starts_with("E_INTERNAL_") => Some("internal"),
        c if c.starts_with("E_LINK_") => Some("link"),
        c if c.starts_with("E_IO_") => Some("io"),
        c if c.starts_with("E_ASSET_") => Some("asset"),
        c if c.starts_with("E_CC_") => Some("cc"),
        _ => None,
    }
}

/// Format check: `E_[A-Z]+_[0-9]{3}`.
fn error_code_format_ok(code: &str) -> bool {
    let Some(rest) = code.strip_prefix("E_") else { return false };
    let Some((prefix, num)) = rest.rsplit_once('_') else { return false };
    !prefix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_uppercase())
        && num.len() == 3
        && num.bytes().all(|b| b.is_ascii_digit())
}

// ---------------------------------------------------------------------------
// Validated views
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct DiagView {
    stage: String,
    severity: String,
    code: Option<String>,
    file: String,
    line: i64,
    col: i64,
    message: String,
}

#[derive(Debug, Clone)]
struct ReportView {
    ok: bool,
    errors: Vec<DiagView>,
    warnings: Vec<DiagView>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct SymbolView {
    kind: String,
    name: String,
    signature: String,
    file: String,
    line: i64,
    column: i64,
    end_line: i64,
    ret: String,
    extern_: bool,
    params: Vec<(String, String)>,
    fields: Vec<(String, String)>,
}

/// Extract a string field, falling back to an empty marker on a type error.
fn field_str(j: Result<&Json, String>) -> String {
    j.and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn expect_keys(violations: &mut Vec<String>, where_: &str, actual: &[&str], expected: &[&str]) {
    let mut a = actual.to_vec();
    a.sort_unstable();
    let mut e = expected.to_vec();
    e.sort_unstable();
    if a != e {
        violations.push(format!("{where_}: keys {actual:?}, expected {expected:?}"));
    }
}

fn validate_diag(
    d: &Json,
    list: &str,
    idx: usize,
    expect_severity: &str,
    violations: &mut Vec<String>,
    out: &mut Vec<DiagView>,
) {
    let where_ = format!("{list}[{idx}]");
    let obj = match d.as_obj() {
        Ok(o) => o,
        Err(e) => {
            violations.push(format!("{where_}: {e}"));
            return;
        }
    };
    let keys: Vec<&str> = obj.iter().map(|(k, _)| k.as_str()).collect();
    expect_keys(
        violations,
        &where_,
        &keys,
        &["stage", "severity", "code", "file", "line", "col", "message"],
    );

    let stage = field_str(d.get("stage"));
    let severity = field_str(d.get("severity"));
    let code = match d.get("code") {
        Ok(Json::Null) => None,
        Ok(Json::Str(s)) => Some(s.clone()),
        Ok(other) => {
            violations.push(format!("{where_}: code must be string or null, got {}", other.kind()));
            None
        }
        Err(e) => {
            violations.push(format!("{where_}: {e}"));
            None
        }
    };
    let file = field_str(d.get("file"));
    let line = d.get("line").and_then(|j| j.as_int()).unwrap_or(-1);
    let col = d.get("col").and_then(|j| j.as_int()).unwrap_or(-1);
    let message = field_str(d.get("message"));

    if !KNOWN_STAGES.contains(&stage.as_str()) {
        violations.push(format!("{where_}: unknown stage `{stage}`"));
    }
    if severity != "error" && severity != "warning" {
        violations.push(format!("{where_}: unknown severity `{severity}`"));
    }
    if severity != expect_severity {
        violations.push(format!("{where_}: severity `{severity}` but listed in `{list}`"));
    }
    if line < 0 || col < 0 {
        violations.push(format!("{where_}: line/col must be non-negative, got {line}:{col}"));
    }
    if message.is_empty() {
        violations.push(format!("{where_}: message must be non-empty"));
    }

    match &code {
        None => violations.push(format!("{where_}: code is null")),
        Some(c) => {
            if expect_severity == "error" {
                if !error_code_format_ok(c) {
                    violations.push(format!("{where_}: error code `{c}` does not match E_[A-Z]+_[0-9]{{3}}"));
                }
                if !DOCUMENTED_ERROR_CODES.contains(&c.as_str()) {
                    violations.push(format!("{where_}: error code `{c}` is not in the documented set"));
                }
                if let Some(prefix_stage) = code_prefix_stage(c) {
                    if prefix_stage != stage {
                        violations.push(format!(
                            "{where_}: code prefix `{c}` implies stage `{prefix_stage}`, diagnostic stage is `{stage}`"
                        ));
                    }
                }
            } else if !WARNING_CODES.contains(&c.as_str()) {
                violations.push(format!("{where_}: warning code `{c}` is not in {WARNING_CODES:?}"));
            }
        }
    }

    out.push(DiagView {
        stage,
        severity,
        code,
        file,
        line,
        col,
        message,
    });
}

/// Validate a diagnostic report document. Returns the parsed view so callers
/// can assert on concrete counts and stages.
fn validate_report(doc: &Json, violations: &mut Vec<String>) -> ReportView {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let obj = match doc.as_obj() {
        Ok(o) => o,
        Err(e) => {
            violations.push(format!("report: {e}"));
            return ReportView { ok: false, errors, warnings };
        }
    };
    let keys: Vec<&str> = obj.iter().map(|(k, _)| k.as_str()).collect();
    expect_keys(violations, "report", &keys, &["ok", "errors", "warnings"]);

    let ok = match doc.get("ok").and_then(|j| j.as_bool()) {
        Ok(b) => b,
        Err(e) => {
            violations.push(format!("report: {e}"));
            false
        }
    };
    let error_list = match doc.get("errors").and_then(|j| j.as_arr()) {
        Ok(a) => a,
        Err(e) => {
            violations.push(format!("report: {e}"));
            &[][..]
        }
    };
    let warning_list = match doc.get("warnings").and_then(|j| j.as_arr()) {
        Ok(a) => a,
        Err(e) => {
            violations.push(format!("report: {e}"));
            &[][..]
        }
    };

    if ok != error_list.is_empty() {
        violations.push(format!(
            "report: ok={ok} but errors.len()={}",
            error_list.len()
        ));
    }
    for (i, d) in error_list.iter().enumerate() {
        validate_diag(d, "errors", i, "error", violations, &mut errors);
    }
    for (i, d) in warning_list.iter().enumerate() {
        validate_diag(d, "warnings", i, "warning", violations, &mut warnings);
    }

    ReportView { ok, errors, warnings }
}

fn validate_symbol(
    s: &Json,
    idx: usize,
    violations: &mut Vec<String>,
    out: &mut Vec<SymbolView>,
) {
    let where_ = format!("symbols[{idx}]");
    let obj = match s.as_obj() {
        Ok(o) => o,
        Err(e) => {
            violations.push(format!("{where_}: {e}"));
            return;
        }
    };
    let keys: Vec<&str> = obj.iter().map(|(k, _)| k.as_str()).collect();
    expect_keys(
        violations,
        &where_,
        &keys,
        &["kind", "name", "signature", "file", "line", "column", "end_line", "ret", "extern", "params", "fields"],
    );

    let kind = field_str(s.get("kind"));
    let name = field_str(s.get("name"));
    let signature = field_str(s.get("signature"));
    let file = field_str(s.get("file"));
    let line = s.get("line").and_then(|j| j.as_int()).unwrap_or(-1);
    let column = s.get("column").and_then(|j| j.as_int()).unwrap_or(-1);
    let end_line = s.get("end_line").and_then(|j| j.as_int()).unwrap_or(-1);
    let ret = field_str(s.get("ret"));
    let extern_ = s.get("extern").and_then(|j| j.as_bool()).unwrap_or(false);

    if kind != "function" && kind != "struct" {
        violations.push(format!("{where_}: unknown kind `{kind}`"));
    }
    if name.is_empty() {
        violations.push(format!("{where_}: name must be non-empty"));
    }
    if signature.is_empty() {
        violations.push(format!("{where_}: signature must be non-empty"));
    }
    if file.is_empty() {
        violations.push(format!("{where_}: file must be non-empty"));
    }
    if line < 1 || column < 1 {
        violations.push(format!("{where_}: line/column must be >= 1, got {line}:{column}"));
    }
    if end_line < line {
        violations.push(format!("{where_}: end_line {end_line} < line {line}"));
    }

    let mut params = Vec::new();
    let mut fields = Vec::new();
    for (label, arr, out_pairs) in [
        ("params", s.get("params").and_then(|j| j.as_arr()), &mut params),
        ("fields", s.get("fields").and_then(|j| j.as_arr()), &mut fields),
    ] {
        match arr {
            Ok(items) => {
                for (j, item) in items.iter().enumerate() {
                    let iw = format!("{where_}.{label}[{j}]");
                    let io = match item.as_obj() {
                        Ok(o) => o,
                        Err(e) => {
                            violations.push(format!("{iw}: {e}"));
                            continue;
                        }
                    };
                    let ik: Vec<&str> = io.iter().map(|(k, _)| k.as_str()).collect();
                    expect_keys(violations, &iw, &ik, &["name", "type"]);
                    let pn = field_str(item.get("name"));
                    let pt = field_str(item.get("type"));
                    if pn.is_empty() || pt.is_empty() {
                        violations.push(format!("{iw}: name/type must be non-empty"));
                    }
                    out_pairs.push((pn, pt));
                }
            }
            Err(e) => violations.push(format!("{where_}: {label}: {e}")),
        }
    }

    if kind == "struct" {
        if !ret.is_empty() {
            violations.push(format!("{where_}: struct ret must be empty, got `{ret}`"));
        }
        if !params.is_empty() {
            violations.push(format!("{where_}: struct params must be empty"));
        }
        if extern_ {
            violations.push(format!("{where_}: struct extern must be false"));
        }
    }
    if kind == "function" && !fields.is_empty() {
        violations.push(format!("{where_}: function fields must be empty"));
    }

    out.push(SymbolView {
        kind,
        name,
        signature,
        file,
        line,
        column,
        end_line,
        ret,
        extern_,
        params,
        fields,
    });
}

/// Validate a symbols document. Returns the parsed views for exact-match checks.
fn validate_symbols(doc: &Json, violations: &mut Vec<String>) -> Vec<SymbolView> {
    let mut out = Vec::new();
    let obj = match doc.as_obj() {
        Ok(o) => o,
        Err(e) => {
            violations.push(format!("symbols document: {e}"));
            return out;
        }
    };
    let keys: Vec<&str> = obj.iter().map(|(k, _)| k.as_str()).collect();
    expect_keys(violations, "symbols document", &keys, &["symbols"]);

    let items = match doc.get("symbols").and_then(|j| j.as_arr()) {
        Ok(a) => a,
        Err(e) => {
            violations.push(format!("symbols document: {e}"));
            return out;
        }
    };
    for (i, s) in items.iter().enumerate() {
        validate_symbol(s, i, violations, &mut out);
    }
    out
}

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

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
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("create scratch subdir");
        }
        std::fs::write(&p, text).expect("write scratch file");
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Process environment shared by every child invocation: repo stdlib, a
/// per-test cache dir, and the clang driver when one was located.
struct Ctx {
    root: PathBuf,
    dir: PathBuf,
    clang: Option<PathBuf>,
}

impl Ctx {
    fn new(scratch: &Scratch, clang: Option<PathBuf>) -> Ctx {
        Ctx {
            root: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            dir: scratch.0.clone(),
            clang,
        }
    }

    fn invoke(&self, exe: &Path, args: &[&str]) -> (i32, String, String) {
        let mut cmd = Command::new(exe);
        cmd.args(args);
        cmd.current_dir(&self.dir);
        // The compiler never reads stdin; a closed stdin is the normal batch
        // mode, matching how an editor or an agent drives the compiler.
        cmd.stdin(Stdio::null());
        cmd.env("AOXN_STDLIB", self.root.join("stdlib"));
        cmd.env("AOXN_CACHE_DIR", self.dir.join("cache"));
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

    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_string_lossy().into_owned()
    }
}

// ---- fixtures -------------------------------------------------------------

const VALID: &str = "\
struct Point:
    x: int

def twice(x: int) -> int:
    return x * 2

def main() -> int:
    p = Point(x=1)
    return twice(p.x)
";

/// Unknown variable → `type` stage error.
const BROKEN: &str = "def main() -> int:\n    return missing\n";

/// Illegal character → `lex` stage error.
const LEX_BAD: &str = "@\n";

/// Missing separator between parameters → `parse` stage error.
const PARSE_BAD: &str = "def f(x: int y: int) -> int:\n    return x\n";

/// Unresolvable import → `io` stage error.
const IMPORT_MISSING: &str =
    "import * from \"./absent.ax\"\ndef main() -> int:\n    return 0\n";

/// Unused local → `W001` warning, `ok` stays true.
const WARN: &str = "def main() -> int:\n    x = 1\n    print(\"ok\")\n    return 0\n";

/// One struct + one extern + two plain functions, for the symbols outline.
const SYMS: &str = "\
struct P:
    x: int

extern def sqrt(x: float) -> float

def twice(x: int) -> int:
    return x * 2

def main() -> int:
    return twice(2)
";

fn write_fixtures(s: &Scratch) {
    s.write("valid.ax", VALID);
    s.write("broken.ax", BROKEN);
    s.write("lex.ax", LEX_BAD);
    s.write("parse.ax", PARSE_BAD);
    s.write("import_missing.ax", IMPORT_MISSING);
    s.write("warn.ax", WARN);
    s.write("syms.ax", SYMS);
}

// ---- shared matrix ---------------------------------------------------------

/// One parsed-and-validated report from a `--json` stderr/stdout payload.
fn report_from(payload: &str, violations: &mut Vec<String>, where_: &str) -> ReportView {
    match json::parse(payload.trim()) {
        Ok(doc) => validate_report(&doc, violations),
        Err(e) => {
            violations.push(format!("{where_}: report is not parseable JSON: {e}: {payload}"));
            ReportView { ok: false, errors: Vec::new(), warnings: Vec::new() }
        }
    }
}

/// A human-text stderr must not be a JSON document.
fn assert_stderr_is_prose(stderr: &str, violations: &mut Vec<String>, where_: &str) {
    if let Ok(doc) = json::parse(stderr.trim()) {
        violations.push(format!("{where_}: stderr looks like JSON ({:?}), expected prose", doc.kind()));
    }
}

fn expect_code(actual: i32, expected: i32, violations: &mut Vec<String>, what: &str) {
    if actual != expected {
        violations.push(format!("{what}: exit code {actual}, expected {expected}"));
    }
}

/// Drive the full check/c/symbols matrix for one CLI binary. The Rust
/// reference CLI and both self-hosted stages satisfy the same strict contract
/// (no per-CLI relaxations).
fn run_contract_matrix(
    ctx: &Ctx,
    exe: &Path,
    label: &str,
    violations: &mut Vec<String>,
) {
    // --- check, success, --json: report on stderr, stdout empty -------------
    let (code, out, err) = ctx.invoke(exe, &["check", &ctx.path("valid.ax"), "--json"]);
    expect_code(code, 0, violations, &format!("{label} check valid --json"));
    if !out.is_empty() {
        violations.push(format!("{label} check valid --json: stdout must be empty, got {out:?}"));
    }
    let report = report_from(&err, violations, &format!("{label} check valid --json"));
    if !report.ok {
        violations.push(format!("{label} check valid: report ok=false, expected true"));
    }
    if !report.errors.is_empty() {
        violations.push(format!("{label} check valid: expected no errors, got {:?}", report.errors));
    }

    // --- check, success, plain: prose-or-empty stderr, stdout empty ----------
    let (code, out, err) = ctx.invoke(exe, &["check", &ctx.path("valid.ax")]);
    expect_code(code, 0, violations, &format!("{label} check valid"));
    if !out.is_empty() {
        violations.push(format!("{label} check valid: stdout must be empty, got {out:?}"));
    }
    assert_stderr_is_prose(&err, violations, &format!("{label} check valid"));

    // --- c, success, --json: C text on stdout, report on stderr -------------
    let (code, out, err) = ctx.invoke(exe, &["c", &ctx.path("valid.ax"), "--json"]);
    expect_code(code, 0, violations, &format!("{label} c valid --json"));
    if out.is_empty() {
        violations.push(format!("{label} c valid --json: stdout must hold the C text"));
    }
    let report = report_from(&err, violations, &format!("{label} c valid --json"));
    if !report.ok {
        violations.push(format!("{label} c valid: report ok=false, expected true"));
    }

    // --- c, success, plain: byte-identical across two separate processes ----
    let (code1, c1, e1) = ctx.invoke(exe, &["c", &ctx.path("valid.ax")]);
    let (code2, c2, e2) = ctx.invoke(exe, &["c", &ctx.path("valid.ax")]);
    expect_code(code1, 0, violations, &format!("{label} c valid (first)"));
    expect_code(code2, 0, violations, &format!("{label} c valid (second)"));
    if c1 != c2 {
        violations.push(format!("{label}: emitted C is not byte-identical across processes"));
    }
    if c1.is_empty() {
        violations.push(format!("{label}: c stdout must not be empty"));
    }
    assert_stderr_is_prose(&e1, violations, &format!("{label} c valid first"));
    assert_stderr_is_prose(&e2, violations, &format!("{label} c valid second"));

    // --- symbols, success, --json: document on stdout, stderr empty -----------
    let (code, out, err) = ctx.invoke(exe, &["symbols", &ctx.path("syms.ax"), "--json"]);
    expect_code(code, 0, violations, &format!("{label} symbols syms --json"));
    if !err.is_empty() {
        violations.push(format!("{label} symbols syms --json: stderr must be empty, got {err:?}"));
    }
    let symbols = match json::parse(out.trim()) {
        Ok(doc) => validate_symbols(&doc, violations),
        Err(e) => {
            violations.push(format!("{label} symbols syms --json: not parseable JSON: {e}: {out}"));
            Vec::new()
        }
    };
    assert_symbol_exact(&symbols, "twice", "function", "def twice(x: int) -> int", "int", false,
        &[("x", "int")], &[], violations, label);
    assert_symbol_exact(&symbols, "P", "struct", "struct P { x: int }", "", false,
        &[], &[("x", "int")], violations, label);
    assert_symbol_exact(&symbols, "sqrt", "function", "extern def sqrt(x: float) -> float", "float", true,
        &[("x", "float")], &[], violations, label);

    // --- symbols, success, plain: outline text on stdout --------------------
    let (code, out, err) = ctx.invoke(exe, &["symbols", &ctx.path("syms.ax")]);
    expect_code(code, 0, violations, &format!("{label} symbols syms"));
    if out.is_empty() {
        violations.push(format!("{label} symbols syms: stdout must hold the outline text"));
    }
    assert_stderr_is_prose(&err, violations, &format!("{label} symbols syms"));

    // --- error fixtures: exit 1, report on stderr, stdout empty -------------
    let error_cases = [
        ("broken.ax", "type"),
        ("lex.ax", "lex"),
        ("parse.ax", "parse"),
        ("import_missing.ax", "io"),
    ];
    for (file, expected_stage) in error_cases {
        let (code, out, err) = ctx.invoke(exe, &["check", &ctx.path(file), "--json"]);
        expect_code(code, 1, violations, &format!("{label} check {file} --json"));
        if !out.is_empty() {
            violations.push(format!("{label} check {file}: stdout must be empty, got {out:?}"));
        }
        let report = report_from(&err, violations, &format!("{label} check {file} --json"));
        if report.ok {
            violations.push(format!("{label} check {file}: report ok=true, expected false"));
        }
        if report.errors.is_empty() {
            violations.push(format!("{label} check {file}: expected at least one error"));
        }
        for (i, d) in report.errors.iter().enumerate() {
            if d.stage != expected_stage {
                violations.push(format!(
                    "{label} check {file}: errors[{i}] stage `{}`, expected `{expected_stage}`",
                    d.stage
                ));
            }
        }
    }

    // --- warning fixture: exit 0, ok=true, one W001 warning ------------------
    let (code, out, err) = ctx.invoke(exe, &["check", &ctx.path("warn.ax"), "--json"]);
    expect_code(code, 0, violations, &format!("{label} check warn --json"));
    if !out.is_empty() {
        violations.push(format!("{label} check warn --json: stdout must be empty, got {out:?}"));
    }
    let report = report_from(&err, violations, &format!("{label} check warn --json"));
    if !report.ok {
        violations.push(format!("{label} check warn: report ok=false, expected true (warnings never flip ok)"));
    }
    if report.warnings.len() != 1 {
        violations.push(format!("{label} check warn: expected exactly one warning, got {}", report.warnings.len()));
    }
    if let Some(w) = report.warnings.first() {
        if w.code.as_deref() != Some("W001") {
            violations.push(format!("{label} check warn: warning code {:?}, expected W001", w.code));
        }
    }

    // --- symbols on a non-parseable file: exit 1, failure report on stderr ---
    let (code, out, err) = ctx.invoke(exe, &["symbols", &ctx.path("parse.ax"), "--json"]);
    expect_code(code, 1, violations, &format!("{label} symbols parse.ax --json"));
    if !out.is_empty() {
        violations.push(format!("{label} symbols parse.ax: stdout must be empty on failure, got {out:?}"));
    }
    let report = report_from(&err, violations, &format!("{label} symbols parse.ax --json"));
    if report.ok {
        violations.push(format!("{label} symbols parse.ax: report ok=true, expected false"));
    }

    // --- usage errors: exit 2, prose (no JSON report document) --------------
    for cmd in ["check", "c", "symbols"] {
        let (code, out, err) = ctx.invoke(exe, &[cmd]);
        expect_code(code, 2, violations, &format!("{label} {cmd} (usage)"));
        if !out.is_empty() {
            violations.push(format!("{label} {cmd} usage: stdout must be empty, got {out:?}"));
        }
        if err.trim().is_empty() {
            violations.push(format!("{label} {cmd} usage: stderr must explain the usage error"));
        }
        assert_stderr_is_prose(&err, violations, &format!("{label} {cmd} usage"));
    }

    // --- missing file: exit 1, JSON io report on stderr ----------------------
    let missing = ctx.dir.join("does-not-exist.ax");
    let (code, out, err) = ctx.invoke(exe, &["check", &missing.to_string_lossy(), "--json"]);
    expect_code(code, 1, violations, &format!("{label} check missing file --json"));
    if !out.is_empty() {
        violations.push(format!("{label} check missing file: stdout must be empty, got {out:?}"));
    }
    let report = report_from(&err, violations, &format!("{label} check missing file --json"));
    if report.errors.iter().all(|d| d.stage != "io") {
        violations.push(format!("{label} check missing file: expected an `io` stage diagnostic"));
    }

    // --- cross-run stability: codes and stages must not move between runs ----
    let first = ctx.invoke(exe, &["check", &ctx.path("broken.ax"), "--json"]);
    let second = ctx.invoke(exe, &["check", &ctx.path("broken.ax"), "--json"]);
    let r1 = report_from(&first.2, violations, &format!("{label} stability run 1"));
    let r2 = report_from(&second.2, violations, &format!("{label} stability run 2"));
    let c1: Vec<(String, Option<String>)> = r1.errors.iter().map(|d| (d.stage.clone(), d.code.clone())).collect();
    let c2: Vec<(String, Option<String>)> = r2.errors.iter().map(|d| (d.stage.clone(), d.code.clone())).collect();
    if c1 != c2 {
        violations.push(format!("{label}: diagnostics changed between runs: {c1:?} vs {c2:?}"));
    }
}

#[allow(clippy::too_many_arguments)]
fn assert_symbol_exact(
    symbols: &[SymbolView],
    name: &str,
    kind: &str,
    signature: &str,
    ret: &str,
    extern_: bool,
    params: &[(&str, &str)],
    fields: &[(&str, &str)],
    violations: &mut Vec<String>,
    label: &str,
) {
    let Some(s) = symbols.iter().find(|s| s.name == name) else {
        violations.push(format!("{label}: symbol `{name}` missing from outline"));
        return;
    };
    let where_ = format!("{label} symbol `{name}`");
    if s.kind != kind {
        violations.push(format!("{where_}: kind `{}`, expected `{kind}`", s.kind));
    }
    if s.signature != signature {
        violations.push(format!("{where_}: signature `{}`, expected `{signature}`", s.signature));
    }
    if s.ret != ret {
        violations.push(format!("{where_}: ret `{}`, expected `{ret}`", s.ret));
    }
    if s.extern_ != extern_ {
        violations.push(format!("{where_}: extern {}, expected {extern_}", s.extern_));
    }
    let p: Vec<(String, String)> = params.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect();
    let f: Vec<(String, String)> = fields.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect();
    if s.params != p {
        violations.push(format!("{where_}: params {:?}, expected {p:?}", s.params));
    }
    if s.fields != f {
        violations.push(format!("{where_}: fields {:?}, expected {f:?}", s.fields));
    }
}

// ---- tests -----------------------------------------------------------------

#[test]
fn rust_cli_report_symbols_schema_and_streams() {
    let scratch = Scratch::new("rust");
    write_fixtures(&scratch);
    let ctx = Ctx::new(&scratch, None);
    let mut violations = Vec::new();
    run_contract_matrix(&ctx, Path::new(AOXN), "rust-cli", &mut violations);
    assert!(
        violations.is_empty(),
        "Rust CLI contract violations:\n- {}",
        violations.join("\n- ")
    );
}

#[test]
fn selfhost_stage1_stage2_match_the_same_contract() {
    let Some(clang) = aoxn::find_clang() else {
        panic!(
            "clang (C linker) is required for this test: \
             set AOXN_CLANG to a clang driver or add clang to PATH"
        );
    };

    let scratch = Scratch::new("selfhost");
    write_fixtures(&scratch);
    let ctx = Ctx::new(&scratch, Some(clang));

    let cli_src = ctx.root.join("selfhost/cli.ax");
    let stage1 = ctx.dir.join(format!("stage1{}", std::env::consts::EXE_SUFFIX));
    aoxn::build_paths_exe(&[cli_src.display().to_string()], &stage1, true)
        .expect("Rust-build the selfhost CLI (stage1)");

    // stage2 is produced by stage1 itself.
    let stage2_name = format!("stage2{}", std::env::consts::EXE_SUFFIX);
    let out = ctx.invoke(&stage1, &["build", &cli_src.display().to_string(), "-o", &stage2_name]);
    assert_eq!(out.0, 0, "stage2 build failed: stderr: {}", out.2);
    let stage2 = ctx.dir.join(&stage2_name);
    assert!(stage2.exists(), "selfhost build must produce a second CLI");

    let mut violations = Vec::new();
    run_contract_matrix(&ctx, &stage1, "stage1", &mut violations);
    run_contract_matrix(&ctx, &stage2, "stage2", &mut violations);

    // The self-hosted emitter must match the Rust reference byte-for-byte on
    // the common subset, same as the rest of the parity suite.
    let (rust_code, rust_c, rust_err) = ctx.invoke(Path::new(AOXN), &["c", &ctx.path("valid.ax")]);
    assert_eq!(rust_code, 0, "rust reference c failed: {rust_err}");
    let (s1_code, s1_c, s1_err) = ctx.invoke(&stage1, &["c", &ctx.path("valid.ax")]);
    let (s2_code, s2_c, s2_err) = ctx.invoke(&stage2, &["c", &ctx.path("valid.ax")]);
    assert_eq!(s1_code, 0, "stage1 c failed: {s1_err}");
    assert_eq!(s2_code, 0, "stage2 c failed: {s2_err}");
    assert_eq!(s1_c, rust_c, "stage1 C output differs from the Rust reference");
    assert_eq!(s2_c, rust_c, "stage2 C output differs from the Rust reference");

    assert!(
        violations.is_empty(),
        "selfhost contract violations:\n- {}",
        violations.join("\n- ")
    );
}

/// Static guard for the optional `aoxn-pkg` dependency: the manifest must keep
/// it behind the default `pkg` feature and every `aoxn_pkg::` call in the CLI
/// must sit directly under `#[cfg(feature = "pkg")]`, with a clear
/// `pkg_disabled` path when compiled with `--no-default-features`.
#[test]
fn pkg_feature_gate_is_optional_and_references_are_guarded() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    assert!(
        manifest.contains("aoxn-pkg = { path = \"crates/aoxn-pkg\", optional = true }"),
        "aoxn-pkg must remain an optional dependency"
    );
    assert!(manifest.contains("default = [\"pkg\"]"), "pkg feature must be enabled by default");
    assert!(manifest.contains("pkg = [\"dep:aoxn-pkg\"]"), "pkg feature must map to dep:aoxn-pkg");

    let main_rs = std::fs::read_to_string(root.join("src/main.rs")).expect("read src/main.rs");
    let lines: Vec<&str> = main_rs.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if !line.contains("aoxn_pkg::") {
            continue;
        }
        // A multi-line match arm can span several lines between its cfg
        // attribute and the arm body; the nearest preceding #[cfg] decides.
        let guarded = lines[..i]
            .iter()
            .rev()
            .find(|l| l.trim().starts_with("#[cfg"))
            .map(|l| l.contains("#[cfg(feature = \"pkg\")]"))
            .unwrap_or(false);
        assert!(
            guarded,
            "src/main.rs:{} references aoxn_pkg:: without an immediately enclosing #[cfg(feature = \"pkg\")]: {}",
            i + 1,
            line.trim()
        );
    }
    assert!(
        main_rs.contains("#[cfg(not(feature = \"pkg\"))]") && main_rs.contains("fn pkg_disabled()"),
        "a --no-default-features build must route package commands to pkg_disabled()"
    );
}
