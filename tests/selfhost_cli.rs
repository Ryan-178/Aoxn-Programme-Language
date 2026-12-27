//! Differential tests for the Rust-built and Aoxn-built selfhost CLI.
//!
//! The selfhost CLI is not a forwarder: every command below is served by
//! selfhost/cli.ax + driver.ax. `run` uses a real argv vector (no shell) and
//! propagates the child exit code; options reach clang through argv too.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn exe_suffix() -> &'static str {
    if cfg!(windows) {
        ".exe"
    } else {
        ""
    }
}

struct Ctx {
    root: PathBuf,
    dir: PathBuf,
    path: std::ffi::OsString,
    clang: PathBuf,
}

impl Ctx {
    fn invoke(&self, exe: &Path, args: &[&str]) -> Output {
        Command::new(exe)
            .current_dir(&self.dir)
            .env("PATH", &self.path)
            .env("AOXN_STDLIB", self.root.join("stdlib"))
            .env("AOXN_CACHE_DIR", self.dir.join("cache"))
            .env("AOXN_CLANG", &self.clang)
            .args(args)
            .output()
            .unwrap()
    }

    fn invoke_no_clang(&self, exe: &Path, args: &[&str]) -> Output {
        Command::new(exe)
            .current_dir(&self.dir)
            .env("PATH", &self.path)
            .env("AOXN_STDLIB", self.root.join("stdlib"))
            .env("AOXN_CACHE_DIR", self.dir.join("cache"))
            .env_remove("AOXN_CLANG")
            .args(args)
            .output()
            .unwrap()
    }
}

fn status(out: &Output, expected: i32, what: &str) {
    assert_eq!(
        out.status.code(),
        Some(expected),
        "{what}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn cache_entries(dir: &Path) -> usize {
    fs::read_dir(dir)
        .map(|it| it.filter_map(|e| e.ok()).count())
        .unwrap_or(0)
}

#[test]
fn selfhost_cli_matches_contract_and_rust_reference() {
    let Some(clang) = aoxn::find_clang() else {
        assert!(
            std::env::var_os("AOXN_TEST_REQUIRE_CLANG").is_none(),
            "clang required"
        );
        eprintln!("skipping: clang unavailable");
        return;
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root
        .join("target")
        .join(format!("selfhost-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("directory with spaces")).unwrap();
    let mut paths = vec![clang.parent().unwrap().to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let ctx = Ctx {
        root: root.clone(),
        dir: dir.clone(),
        path: std::env::join_paths(paths).unwrap(),
        clang: clang.clone(),
    };

    let stage1 = dir.join(format!("rust-cli{}", exe_suffix()));
    let cli_src = root.join("selfhost/cli.ax");
    aoxn::build_paths_exe(&[cli_src.display().to_string()], &stage1, true)
        .expect("Rust-build the selfhost CLI");

    // stage2 is produced by stage1 itself.
    let stage2_name = format!("selfhost-cli{}", exe_suffix());
    let out = ctx.invoke(
        &stage1,
        &["build", &cli_src.display().to_string(), "-o", &stage2_name],
    );
    status(&out, 0, "stage2 build");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        stage2_name,
        "build prints the output path"
    );
    let stage2 = dir.join(&stage2_name);
    assert!(stage2.exists(), "selfhost build must produce a second CLI");

    let source = "def main() -> int:\n    print(\"literal %s %n\")\n    return 0\n";
    fs::write(dir.join("directory with spaces/input.ax"), source).unwrap();
    fs::write(
        dir.join("broken.ax"),
        "def main() -> int:\n    return missing\n",
    )
    .unwrap();
    fs::write(dir.join("parse.ax"), "def main(\n").unwrap();
    fs::write(dir.join("lex.ax"), "@\n").unwrap();
    fs::write(
        dir.join("import.ax"),
        "import * from \"./absent.ax\"\ndef main() -> int:\n    return 0\n",
    )
    .unwrap();
    fs::write(
        dir.join("warn.ax"),
        "def main() -> int:\n    x = 1\n    print(\"ok\")\n    return 0\n",
    )
    .unwrap();
    fs::write(
        dir.join("args.ax"),
        "def main() -> int:\n    print(argc())\n    i = 0\n    while i < argc():\n        print(\"[\" + arg(i) + \"]\")\n        i = i + 1\n    exit(3)\n    return 0\n",
    )
    .unwrap();
    fs::write(
        dir.join("dep.ax"),
        "def helper() -> int:\n    return 1\n",
    )
    .unwrap();
    fs::write(
        dir.join("uses_dep.ax"),
        "import * from \"./dep.ax\"\ndef main():\n    print(helper())\n",
    )
    .unwrap();
    fs::write(
        dir.join("bad_builtin.ax"),
        "def main() -> int:\n    return arg(True)\n",
    )
    .unwrap();
    fs::write(
        dir.join("codegen_gap.ax"),
        "def main() -> int:\n    print(\"a\", 1)\n    return 0\n",
    )
    .unwrap();
    let expected_c = aoxn::compile_paths_to_c(
        &[dir
            .join("directory with spaces/input.ax")
            .display()
            .to_string()],
        true,
    )
    .unwrap();

    let rust_cli = PathBuf::from(env!("CARGO_BIN_EXE_aoxn"));

    for exe in [&stage1, &stage2] {
        let name = exe.file_name().unwrap().to_string_lossy().into_owned();
        // --- help/version ---
        for args in [vec!["help"], vec!["--help"], vec!["-h"]] {
            let out = ctx.invoke(exe, &args);
            status(&out, 0, &name);
            assert!(String::from_utf8_lossy(&out.stdout).contains("Usage:"));
        }
        let out = ctx.invoke(exe, &["version"]);
        status(&out, 0, &name);
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "aoxn 0.55.0");
        let rust = Command::new(&rust_cli).arg("version").output().unwrap();
        assert_eq!(out.stdout, rust.stdout);

        // --- usage errors ---
        for args in [
            vec![],
            vec!["run"],
            vec!["build"],
            vec!["c", "--json"],
            vec!["help", "x"],
            vec!["check", "broken.ax", "extra.ax"],
            vec!["build", "broken.ax", "-o"],
            vec!["c", "broken.ax", "-o", "x"],
            vec!["build", "broken.ax", "-o", "x", "-o", "y"],
            vec!["build", "broken.ax", "--O0", "--O1"],
            vec!["build", "broken.ax", "--backend", "llvm"],
            vec!["build", "broken.ax", "--tailwind"],
            vec!["build", "broken.ax", "--emit-assets", "x"],
            vec!["nope"],
        ] {
            let out = ctx.invoke(exe, &args);
            status(&out, 2, &format!("{name} {args:?}"));
            if !args.is_empty() {
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("error:"),
                    "{name} {args:?}"
                );
            }
        }

        // --- check/c ---
        let out = ctx.invoke(exe, &["check", "directory with spaces/input.ax"]);
        status(&out, 0, &name);
        assert!(out.stdout.is_empty());
        let out = ctx.invoke(
            exe,
            &["check", "directory with spaces/input.ax", "--json"],
        );
        status(&out, 0, &name);
        assert!(out.stdout.is_empty(), "JSON report belongs on stderr");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            "{\"ok\":true,\"errors\":[],\"warnings\":[]}"
        );
        let out = ctx.invoke(exe, &["check", "warn.ax", "--json"]);
        status(&out, 0, &name);
        assert!(out.stdout.is_empty(), "JSON report belongs on stderr");
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("\"code\":\"W001\""), "{text}");
        assert!(text.contains("unused variable 'x'"), "{text}");
        assert!(text.contains("\"line\":2,\"col\":5"), "{text}");
        let out = ctx.invoke(exe, &["check", "warn.ax"]);
        status(&out, 0, &name);
        assert!(String::from_utf8_lossy(&out.stderr).contains("unused variable 'x'"));
        let out = ctx.invoke(exe, &["check", "broken.ax", "--json"]);
        status(&out, 1, &name);
        assert!(out.stdout.is_empty(), "error JSON belongs on stderr");
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("\"ok\":false"), "{text}");
        assert!(text.contains("\"stage\":\"type\""), "{text}");
        assert!(text.contains("unknown variable 'missing'"), "{text}");
        let rust = Command::new(&rust_cli)
            .current_dir(&dir)
            .args(["check", "broken.ax", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), rust.status.code());
        assert!(
            String::from_utf8_lossy(&rust.stderr).contains("\"stage\":\"type\""),
            "rust: {} / {}",
            String::from_utf8_lossy(&rust.stdout),
            String::from_utf8_lossy(&rust.stderr)
        );

        let out = ctx.invoke(exe, &["c", "directory with spaces/input.ax"]);
        status(&out, 0, &name);
        assert_eq!(
            out.stdout,
            expected_c.as_bytes(),
            "c must emit exact text without banners or extra newline"
        );
        let rust = Command::new(&rust_cli)
            .current_dir(&dir)
            .args(["c", "directory with spaces/input.ax"])
            .output()
            .unwrap();
        assert_eq!(out.stdout, rust.stdout);

        // --- failures ---
        for file in [
            "missing.ax",
            "broken.ax",
            "parse.ax",
            "lex.ax",
            "import.ax",
            "bad_builtin.ax",
            "codegen_gap.ax",
        ] {
            for command in ["check", "c", "build"] {
                let out = ctx.invoke(exe, &[command, file]);
                status(&out, 1, &format!("{name} {command} {file}"));
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("error:")
                        || String::from_utf8_lossy(&out.stderr).contains("["),
                    "{name} {command} {file}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
        let out = ctx.invoke_no_clang(exe, &["check", "directory with spaces/input.ax"]);
        status(&out, 0, &name);
        assert!(out.stdout.is_empty(), "check needs no clang");

        // --- source-overwrite guard ---
        for output in [
            "./directory with spaces/input.ax",
            "directory with spaces/../directory with spaces/input.ax",
        ] {
            let out = ctx.invoke(
                exe,
                &["build", "directory with spaces/input.ax", "-o", output],
            );
            status(&out, 1, &name);
            assert_eq!(
                fs::read_to_string(dir.join("directory with spaces/input.ax")).unwrap(),
                source
            );
        }

        // --- output names: argv spawn means no shell injection ---
        if cfg!(windows) {
            for output in ["bad&echo PWNED", "bad%PATH%", "bad!name"] {
                let out = ctx.invoke(
                    exe,
                    &["build", "directory with spaces/input.ax", "-o", output],
                );
                status(&out, 0, &format!("{name} output {output}"));
                assert!(dir.join(output).is_file());
                assert!(!dir.join("PWNED").exists(), "shell injection happened");
            }
            let out = ctx.invoke(
                exe,
                &["build", "directory with spaces/input.ax", "-o", "bad\"name"],
            );
            status(&out, 1, &format!("{name} invalid windows filename"));
        } else {
            let output = "apostrophe'output";
            let out = ctx.invoke(
                exe,
                &["build", "directory with spaces/input.ax", "-o", output],
            );
            status(&out, 0, &name);
            assert!(dir.join(output).is_file());
        }
        let named = format!("directory with spaces/output app{}", exe_suffix());
        let out = ctx.invoke(
            exe,
            &[
                "build",
                "directory with spaces/input.ax",
                "-o",
                &named,
            ],
        );
        status(&out, 0, &name);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            named
        );
        let run = Command::new(dir.join(&named)).output().unwrap();
        status(&run, 0, "built program");
        assert_eq!(run.stdout, b"literal %s %n\n");

        let default = dir.join(format!("directory with spaces/input{}", exe_suffix()));
        let _ = fs::remove_file(&default);
        let out = ctx.invoke(exe, &["build", "directory with spaces/input.ax"]);
        status(&out, 0, &name);
        assert!(default.is_file());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("directory with spaces/input{}", exe_suffix())
        );
        let dash = format!("-output{}", exe_suffix());
        let out = ctx.invoke(
            exe,
            &["build", "directory with spaces/input.ax", "-o", &dash],
        );
        status(&out, 0, &name);
        assert!(dir.join(&dash).is_file());

        // --- options reach the compiler ---
        let opts_exe = format!("opts{}", exe_suffix());
        for opt in ["--O0", "--O1", "--O2", "--O3", "-O0"] {
            let out = ctx.invoke(
                exe,
                &["build", "directory with spaces/input.ax", "-o", &opts_exe, opt],
            );
            status(&out, 0, &format!("{name} {opt}"));
        }
        let out = ctx.invoke(
            exe,
            &["build", "directory with spaces/input.ax", "-o", &opts_exe, "--cpu", "native"],
        );
        status(&out, 0, &format!("{name} native cpu"));
        let out = ctx.invoke(
            exe,
            &[
                "build",
                "directory with spaces/input.ax",
                "-o",
                &opts_exe,
                "--backend",
                "c",
                "--cc-warnings",
                "--clang-arg",
                "-g",
            ],
        );
        status(&out, 0, &format!("{name} clang flags"));
        let out = ctx.invoke(
            exe,
            &[
                "build",
                "directory with spaces/input.ax",
                "-o",
                &opts_exe,
                "--clang-arg",
                "-f;echo PWNED",
            ],
        );
        status(&out, 1, &format!("{name} unsafe clang arg"));
        assert!(!String::from_utf8_lossy(&out.stderr).contains("PWNED\n"));

        // --- run: exact argv, empty strings, special characters, exit code ---
        let run_out = ctx.invoke(
            exe,
            &["run", "args.ax", "--", "hello world", "", "a&b", "%PATH%"],
        );
        status(&run_out, 3, &format!("{name} run"));
        assert_eq!(
            String::from_utf8_lossy(&run_out.stdout),
            "4\n[hello world]\n[]\n[a&b]\n[%PATH%]\n"
        );
        // cached run must behave identically and stay cached
        let cache_dir = dir.join("cache");
        let first_count = cache_entries(&cache_dir);
        let cached = ctx.invoke(
            exe,
            &["run", "args.ax", "--", "hello world", "", "a&b", "%PATH%"],
        );
        status(&cached, 3, &format!("{name} cached run"));
        assert_eq!(cached.stdout, run_out.stdout);
        assert_eq!(cache_entries(&cache_dir), first_count, "cache hit rebuilt");

        // one dependency change invalidates the entry
        fs::write(dir.join("dep.ax"), "def helper() -> int:\n    return 7\n").unwrap();
        let out = ctx.invoke(exe, &["run", "uses_dep.ax"]);
        status(&out, 0, &name);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "7\n");
        // a codegen-affecting option is a different key
        let before = cache_entries(&cache_dir);
        let out = ctx.invoke(exe, &["run", "args.ax", "--O0", "--", "x"]);
        status(&out, 3, &name);
        assert!(cache_entries(&cache_dir) > before, "option change reused cache");

        // --- symbols ---
        fs::write(
            dir.join("syms.ax"),
            "struct P:\n    x: int\n\nextern def sqrt(x: float) -> float\n\ndef twice(x: int) -> int:\n    return x * 2\n\ndef main() -> int:\n    return twice(2)\n",
        )
        .unwrap();
        let out = ctx.invoke(exe, &["symbols", "syms.ax"]);
        status(&out, 0, &name);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("struct    P"), "{text}");
        assert!(text.contains("function  twice"), "{text}");
        assert!(text.contains("syms.ax:4:1"), "{text}");
        assert!(text.contains("syms.ax:6:1"), "{text}");
        let out = ctx.invoke(exe, &["symbols", "syms.ax", "--json"]);
        status(&out, 0, &name);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.starts_with("{\"symbols\":["), "{text}");
        assert!(text.contains("\"kind\":\"struct\""), "{text}");
        assert!(text.contains("\"signature\":\"def twice(x: int) -> int\""), "{text}");
        let rust = Command::new(&rust_cli)
            .current_dir(&dir)
            .args(["symbols", "syms.ax", "--json"])
            .output()
            .unwrap();
        let rust_text = String::from_utf8_lossy(&rust.stdout);
        for needle in [
            "\"name\":\"P\"",
            "\"name\":\"sqrt\"",
            "\"name\":\"twice\"",
            "\"name\":\"main\"",
            "\"signature\":\"def twice(x: int) -> int\"",
        ] {
            assert!(rust_text.contains(needle), "rust symbols: {rust_text}");
            assert!(text.contains(needle), "{name} symbols: {text}");
        }

        // --- doctor / version ---
        let out = ctx.invoke(exe, &["doctor", "--json", "--no-smoke"]);
        status(&out, 0, &name);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("\"name\":\"clang\""), "{text}");
        assert!(text.contains("\"ok\":true"), "{text}");
        assert!(text.contains("\"smoke\":null"), "{text}");
        let out = ctx.invoke(exe, &["doctor", "--no-smoke"]);
        status(&out, 0, &name);
        assert!(String::from_utf8_lossy(&out.stdout).contains("Aoxn 0.55.0 doctor"));

        // --- `ref` (unreleased, language-gaps A1): a refusal in EVERY stage ---
        // References are Rust-compiler-only, and the boundary has to be a
        // refusal, never a silent divergence. `ref` is IDENTIFIER-LED, so the
        // generic parse errors would miss the one program that also declares
        // a variable of that name — `r = ref x` reads as `r = ref` plus a
        // stray `x` (`named.ax` below). The stage-2 parser refuses the shape
        // by name instead, for the type, the argument and the binding alike.
        for (file, src) in [
            (
                "ref_ty.ax",
                "def bump(n: ref int):\n    n = n + 1\n\ndef main() -> int:\n    return 0\n",
            ),
            (
                "ref_call.ax",
                "def bump(n: int):\n    n = n + 1\n\ndef main() -> int:\n    x = 0\n    bump(ref x)\n    return 0\n",
            ),
            (
                "ref_binding.ax",
                "def main() -> int:\n    x = 0\n    r = ref x\n    r = 5\n    print(x)\n    return 0\n",
            ),
            (
                "ref_expr.ax",
                "def main() -> int:\n    x = 0\n    y = ref x + 1\n    return 0\n",
            ),
            (
                "named.ax",
                "def main() -> int:\n    ref = 1\n    x = 0\n    r = ref x\n    r = 5\n    print(x)\n    return 0\n",
            ),
        ] {
            fs::write(dir.join(file), src).unwrap();
            for cmd in ["check", "c"] {
                let out = ctx.invoke(exe, &[cmd, file]);
                status(&out, 1, &format!("{name} {cmd} {file}"));
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                assert!(
                    text.contains("references (`ref`) are not supported by the self-hosted compiler"),
                    "{name} {cmd} {file}: {text}"
                );
                assert!(
                    !text.contains("Generated by the Aoxn C backend"),
                    "{name} {cmd} {file} must not emit C"
                );
            }
        }
        // The word as a NAME is untouched in both compilers: a struct, a
        // variable and an array called `ref` compile to the same C bytes.
        // (Single-value `print` and no `x in array`: those are older stage-2
        // boundaries, not this one's.)
        let named = concat!(
            "struct ref:\n    v: int\n\n",
            "def ref_fn(x: int) -> int:\n    return x + 1\n\n",
            "def var_named_ref() -> int:\n    ref = 3\n    ref += 1\n    n = ref as int\n    print(ref)\n",
            "    print(n)\n    print(ref * 2)\n    print(-ref)\n    print(ref == 4)\n",
            "    print(ref < 9 and ref > 1)\n    a = [ref, 5]\n    print(a[0])\n    print(a[1])\n",
            "    return ref\n\n",
            "def arr_named_ref() -> int:\n    ref = [1, 2, 3]\n    ref[1] = 9\n    print(ref[0])\n",
            "    print(ref[1])\n    print(ref[2])\n    print(len(ref))\n    return 0\n\n",
            "def struct_named_ref() -> int:\n    r: ref = ref(v=7)\n    print(r.v)\n    print(ref_fn(1))\n",
            "    return 0\n\n",
            "def main() -> int:\n    x = var_named_ref()\n    arr_named_ref()\n    struct_named_ref()\n",
            "    print(x)\n    return 0\n",
        );
        fs::write(dir.join("ref_name.ax"), named).unwrap();
        let out = ctx.invoke(exe, &["c", "ref_name.ax"]);
        status(&out, 0, &format!("{name} c ref_name.ax"));
        let rust = ctx.invoke(&rust_cli, &["c", "ref_name.ax"]);
        status(&rust, 0, "rust c ref_name.ax");
        assert_eq!(out.stdout, rust.stdout, "{name}: the word `ref` as a name must compile identically");
    }

    // --- stdlib/tvec (unreleased, language-gaps A2) is Rust-compiler-only
    // as a WHOLE: it is written with `ref`, `sizeof` and `addr_of`. A program
    // that spells none of the three and only imports the module must still be
    // a stage-2 refusal -- the parser names `ref` inside the imported file,
    // so the boundary is the module, not the entry -- and must run under the
    // Rust CLI.
    fs::write(
        dir.join("tvec_use.ax"),
        concat!(
            "import * from \"stdlib/tvec\"\n\n",
            "def main() -> int:\n    tv = tvec_new()\n    print(tvec_len(tv))\n    return 0\n",
        ),
    )
    .unwrap();
    let out = ctx.invoke(&rust_cli, &["run", "tvec_use.ax"]);
    status(&out, 0, "rust run tvec_use.ax");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "0\n", "rust run tvec_use.ax");
    // both stages are the self-hosted compiler (stage 2 is built by stage 1)
    for (exe, name) in [(&stage1, "stage1"), (&stage2, "stage2")] {
        for cmd in ["check", "c"] {
            let out = ctx.invoke(exe, &[cmd, "tvec_use.ax"]);
            status(&out, 1, &format!("{name} {cmd} tvec_use.ax"));
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                text.contains("references (`ref`) are not supported by the self-hosted compiler"),
                "{name} {cmd} tvec_use.ax: {text}"
            );
            assert!(
                !text.contains("Generated by the Aoxn C backend"),
                "{name} {cmd} tvec_use.ax must not emit C"
            );
        }
    }

    // Non-finite float literals (unreleased, gap D4): the Rust lexer makes
    // `inf`/`nan` float literals; the self-hosted lexer keeps them names, so
    // the stage-2 parser refuses the two words by name — a program that uses
    // `inf` as a variable is refused there too, never accepted with a
    // different meaning.
    for file in ["nonfinite_inf.ax", "nonfinite_nan.ax"] {
        let src = if file.contains("inf") {
            "def main() -> int:\n    x = inf\n    print(x > 0.0)\n    return 0\n"
        } else {
            "def main() -> int:\n    x = nan\n    print(x != x)\n    return 0\n"
        };
        fs::write(dir.join(file), src).unwrap();
        let out = ctx.invoke(&stage2, &["check", file]);
        status(&out, 1, &format!("stage2 check {file}"));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            text.contains("non-finite float literals (`inf` / `nan`) are not supported by the self-hosted compiler"),
            "stage2 check {file}: {text}"
        );
    }

    // `set[T]` and set literals (unreleased, gap E7): stage 2 refuses both
    // the type annotation and the brace literal BY NAME (a set literal has no
    // top-level colon, which a dict literal always does).
    for (file, src, needle) in [
        (
            "set_ty.ax",
            "def main() -> int:\n    s: set[int] = {}\n    return 0\n",
            "the `set` type is not supported by the self-hosted compiler",
        ),
        (
            "set_lit.ax",
            "def main() -> int:\n    s = {1, 2}\n    print(len(s))\n    return 0\n",
            "set literals (`{a, b}`) are not supported by the self-hosted compiler",
        ),
    ] {
        fs::write(dir.join(file), src).unwrap();
        let out = ctx.invoke(&stage2, &["check", file]);
        status(&out, 1, &format!("stage2 check {file}"));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains(needle), "stage2 check {file}: {text}");
    }
    // ... and the Rust compiler accepts both (the refusal is stage-2 only)
    let out = ctx.invoke(&rust_cli, &["check", "set_ty.ax"]);
    status(&out, 0, "rust check set_ty.ax");

    // Methods / operator overloading (C4, C5) and `with` (C6): stage 2
    // refuses all three BY NAME. The cases are chosen so the refusal is the
    // FIRST error stage 2 reaches: the method call and the `with` statement
    // each appear in a file that does not also declare a method (a dotted
    // `def` is refused earlier, at the declaration itself).
    for (file, src, needle) in [
        (
            "method_decl.ax",
            "struct P:\n    x: int\n\ndef P.get(self: P) -> int:\n    return self.x\n\ndef main() -> int:\n    return 0\n",
            "methods (`def Type.name(...)`) and operator overloading are not supported by the self-hosted compiler",
        ),
        (
            "method_call.ax",
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(p.get())\n    return 0\n",
            "method calls (`x.name(...)`) are not supported by the self-hosted compiler",
        ),
        (
            "with_stmt.ax",
            "def main() -> int:\n    with x as h:\n        print(h)\n    return 0\n",
            "`with` statements are not supported by the self-hosted compiler",
        ),
    ] {
        fs::write(dir.join(file), src).unwrap();
        let out = ctx.invoke(&stage2, &["check", file]);
        status(&out, 1, &format!("stage2 check {file}"));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains(needle), "stage2 check {file}: {text}");
    }
    // ... the method-declaration case is a complete valid program for Rust
    let out = ctx.invoke(&rust_cli, &["check", "method_decl.ax"]);
    status(&out, 0, "rust check method_decl.ax");

    // B5 (unreleased): more than one array length parameter and `where`
    // constraints are Rust-compiler-only; stage 2 refuses both BY NAME.
    for (file, src, needle) in [
        (
            "multilen.ax",
            "def f[T, N, M](a: [T; N], b: [T; M]) -> int:\n    return N + M\n\ndef main() -> int:\n    print(f([1, 2], [3]))\n    return 0\n",
            "more than one array length parameter is not supported by the self-hosted compiler",
        ),
        (
            "where_clause.ax",
            "def m[T](a: T, b: T) -> T where T: Ord:\n    if a < b:\n        return b\n    return a\n\ndef main() -> int:\n    print(m(1, 2))\n    return 0\n",
            "`where` constraints are not supported by the self-hosted compiler",
        ),
    ] {
        fs::write(dir.join(file), src).unwrap();
        let out = ctx.invoke(&stage2, &["check", file]);
        status(&out, 1, &format!("stage2 check {file}"));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains(needle), "stage2 check {file}: {text}");
    }
    // ... and the Rust compiler accepts both
    for file in ["multilen.ax", "where_clause.ax"] {
        let out = ctx.invoke(&rust_cli, &["check", file]);
        status(&out, 0, &format!("rust check {file}"));
    }

    // B1 (unreleased): `enum` declarations, `match` statements and the `Any`
    // type are Rust-compiler-only; stage 2 refuses all three BY NAME.
    for (file, src, needle) in [
        (
            "enum_decl.ax",
            "enum Shape:\n    Circle(r: float)\n    Point\n\ndef main() -> int:\n    return 0\n",
            "`enum` declarations are not supported by the self-hosted compiler",
        ),
        (
            // the `match` is reached FIRST by both parsers: `s` is a parameter
            // (no `S.A()` call to trip the method-call refusal), and the enum
            // is declared after `main`. The Rust compiler accepts it — the
            // enum exists, the match is exhaustive.
            "match_stmt.ax",
            "def f(s: S) -> int:\n    match s:\n        case A:\n            print(1)\n    return 0\n\nenum S:\n    A\n\ndef main() -> int:\n    return 0\n",
            "`match` statements are not supported by the self-hosted compiler",
        ),
        (
            "any_ty.ax",
            "def main() -> int:\n    a: Any = any_wrap(1)\n    print(any_tag(a))\n    return 0\n",
            "the `Any` type is not supported by the self-hosted compiler",
        ),
    ] {
        fs::write(dir.join(file), src).unwrap();
        let out = ctx.invoke(&stage2, &["check", file]);
        status(&out, 1, &format!("stage2 check {file}"));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains(needle), "stage2 check {file}: {text}");
    }
    // ... and the Rust compiler accepts all three
    for file in ["enum_decl.ax", "match_stmt.ax", "any_ty.ax"] {
        let out = ctx.invoke(&rust_cli, &["check", file]);
        status(&out, 0, &format!("rust check {file}"));
    }

    // C2 (unreleased): `closure(...) -> ...` and `lambda` are Rust-compiler-only.
    // The self-hosted lexer has no `lambda` keyword, so both shapes are refused
    // BY NAME; the Rust compiler accepts both sources.
    for (file, src, needle) in [
        (
            "closure_ty.ax",
            "def apply(f: closure(int) -> int) -> int:\n    return f(1)\n\ndef main() -> int:\n    return 0\n",
            "the `closure` type is not supported by the self-hosted compiler",
        ),
        (
            "lambda_expr.ax",
            "def main() -> int:\n    f = lambda (x: int) -> int: x + 1\n    print(f(1))\n    return 0\n",
            "closures (`lambda`) are not supported by the self-hosted compiler",
        ),
    ] {
        fs::write(dir.join(file), src).unwrap();
        let out = ctx.invoke(&stage2, &["check", file]);
        status(&out, 1, &format!("stage2 check {file}"));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains(needle), "stage2 check {file}: {text}");
        let out = ctx.invoke(&rust_cli, &["check", file]);
        status(&out, 0, &format!("rust check {file}"));
    }

    // The socket stdlib module must be buildable by the selfhost CLI with the
    // same link contract as the Rust compiler.
    let sock_exe = format!("sock{}", exe_suffix());
    let sock_src = root.join("examples/socket_echo.ax").display().to_string();
    let out = if cfg!(windows) {
        ctx.invoke(
            &stage2,
            &["build", &sock_src, "-o", &sock_exe, "-l", "ws2_32"],
        )
    } else {
        ctx.invoke(&stage2, &["build", &sock_src, "-o", &sock_exe])
    };
    status(&out, 0, "selfhost socket build");
    assert!(dir.join(&sock_exe).is_file());

    let _ = fs::remove_dir_all(&dir);
}
