//! Closures / lambdas (unreleased, language-gaps C2).
//!
//! A closure is a first-class `closure(A, ...) -> R` value: a code pointer
//! plus a heap environment holding the captured outer locals BY VALUE. `fn`
//! stays a raw C function pointer; a named function coerces into a closure
//! and a non-capturing lambda can be used as a raw `fn`.

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };
static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "aoxn-closures-{}-{}-{}",
        tag,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(src: &str) -> String {
    let dir = scratch("run");
    let exe = dir.join(format!("app{EXE}"));
    aoxn::build_exe(src, &exe, true).unwrap_or_else(|d| panic!("compilation failed: {d:?}"));
    let out = Command::new(&exe).output().expect("failed to run compiled program");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "exit {:?}, stderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn first_error(src: &str) -> String {
    match aoxn::compile_to_c(src, true) {
        Err(ds) => ds[0].message.clone(),
        Ok(_) => panic!("expected compilation to fail, but it succeeded"),
    }
}

#[test]
fn closures_capture_values_and_share_heap_handles() {
    let out = run(
        r#"
struct Box:
    cb: closure(int) -> int

def bump(d: dict[int]) -> int:
    d["n"] = d["n"] + 1
    return d["n"]

def make_adder(n: int) -> closure(int) -> int:
    return lambda x: x + n

def main() -> int:
    k = 10
    f: closure(int) -> int = lambda x: x + k
    k = 100
    print(f(5))
    state: dict[int] = {"n": 0}
    g: closure(int) -> int = lambda x: x + bump(state)
    print(g(10))
    print(g(10))
    add5 = make_adder(5)
    print(add5(37))
    b = Box(cb=lambda x: x + 4)
    cb = b.cb
    print(cb(6))
    return 0
"#,
    );
    assert_eq!(out, "15\n11\n12\n42\n10\n");
}

#[test]
fn closures_are_first_class_values_and_generic_arguments() {
    let out = run(
        r#"
struct Box:
    cb: closure(int) -> int

def apply[T](f: closure(T) -> T, x: T) -> T:
    return f(x)

def twice(x: int) -> int:
    return x * 2

def log(x: int):
    print("log", x)

def make(n: int) -> closure(int) -> int:
    return lambda x: x + n

def main() -> int:
    p = lambda (x: int, y: int) -> int: x * y
    print(p(6, 7))
    make2 = lambda (n: int) -> closure(int) -> int: lambda x: x + n
    h = make2(7)
    print(h(3))
    fs: [closure(int) -> int; 2] = [lambda x: x + 1, lambda x: x * 2]
    f0 = fs[0]
    f1 = fs[1]
    print(f0(5), f1(5))
    named: closure(int) -> int = twice
    print(named(21))
    raw: fn(int) -> int = lambda x: x + 3
    print(raw(4))
    print(apply(lambda x: x + 1, 41))
    print(apply(lambda (s: string) -> string: s + "!", "hi"))
    vf: closure(int) -> void = lambda x: log(x)
    vf(9)
    maybe: closure(int) -> int | None = lambda x: x + 1
    mv = maybe(4)
    if mv is not None:
        print(mv)
    b = Box(cb=lambda x: x + 9)
    bc = b.cb
    print(bc(1))
    return 0
"#,
    );
    assert_eq!(out, "42\n10\n6 10\n42\n7\n42\nhi!\nlog 9\n5\n10\n");
}

#[test]
fn closures_capture_narrowed_values_refs_and_copies() {
    let out = run(
        r#"
def maybe_capture(flag: bool) -> closure() -> int:
    x: int | None = 10
    if flag:
        if x is not None:
            return lambda: x + 5
    return lambda: -1

def ref_capture(n: int) -> closure() -> int:
    r = ref n
    f: closure() -> int = lambda: r + 1
    n = 99
    return f

def main() -> int:
    a = maybe_capture(True)
    b = maybe_capture(False)
    print(a(), b())
    c = ref_capture(4)
    print(c())
    arr = [1, 2, 3]
    fa: closure() -> int = lambda: arr[1]
    arr = [9, 9, 9]
    print(fa())
    return 0
"#,
    );
    assert_eq!(out, "15 -1\n5\n2\n");
}

#[test]
fn raising_lambda_unwinds_through_a_closure_call() {
    let out = run(
        r#"
def boom(x: int) -> int:
    raise "boom"

def call_it(f: closure(int) -> int, x: int) -> int:
    return f(x)

def main() -> int:
    try:
        f: closure(int) -> int = lambda x: boom(x)
        r = call_it(f, 1)
        print(r)
    except as e:
        print("caught", e)
    try:
        g: closure(int) -> int = lambda x: x / 0
        r2 = g(1)
        print(r2)
    except as e:
        print("caught", e)
    print("after")
    return 0
"#,
    );
    assert_eq!(out, "caught boom\ncaught division by zero\nafter\n");
}

#[test]
fn closures_in_loop_capture_each_iteration_value() {
    let out = run(
        r#"
def main() -> int:
    fs: dict[closure(int) -> int] = {}
    for i in range(3):
        fs[f"f{i}"] = lambda x: x + i
    j = 0
    while j < 3:
        key = f"f{j}"
        fn = fs[key]
        print(fn(10))
        j = j + 1
    return 0
"#,
    );
    assert_eq!(out, "10\n11\n12\n");
}

#[test]
fn closure_rules_are_named_errors() {
    let e = first_error("def main() -> int:\n    f = lambda x: x + 1\n    return 0\n");
    assert!(e.contains("cannot infer the type of lambda parameter 'x'"), "{e}");

    let e = first_error(
        "def main() -> int:\n    k = 1\n    f: fn(int) -> int = lambda x: x + k\n    return 0\n",
    );
    assert!(e.contains("cannot be a raw `fn(...) -> ...` function pointer"), "{e}");

    let e = first_error(
        "def bump(n: ref int):\n    n = n + 1\n\ndef main() -> int:\n    x = 1\n    f: closure() -> void = lambda: bump(ref x)\n    return 0\n",
    );
    assert!(e.contains("`ref` cannot be used inside a lambda"), "{e}");

    let e = first_error(
        "def main() -> int:\n    f: closure(int) -> int = lambda (x: string) -> int: 1\n    return 0\n",
    );
    assert!(e.contains("lambda parameter 'x' is string, but the expected callable says int"), "{e}");

    let e = first_error(
        "def main() -> int:\n    f: closure(int) -> int = lambda x: \"no\"\n    return 0\n",
    );
    assert!(e.contains("lambda body has type string, but the expected return type is int"), "{e}");

    let e = first_error("def main() -> int:\n    f: int = lambda (x: int) -> int: x\n    return 0\n");
    assert!(e.contains("a lambda has a callable type"), "{e}");
}

#[test]
fn closure_helpers_are_emitted_only_when_used_and_stay_stable() {
    let plain = aoxn::compile_to_c("def main() -> int:\n    print(1 + 2)\n    return 0\n", true).unwrap();
    assert!(!plain.contains("ax_closure"), "a closure-free program must not mention the closure runtime");
    assert!(!plain.contains("ax_lam_"), "a closure-free program must not emit lambda helpers");

    let src = "def make(n: int) -> closure(int) -> int:\n    return lambda x: x + n\n\ndef main() -> int:\n    f = make(4)\n    print(f(1))\n    return 0\n";
    let a = aoxn::compile_to_c(src, true).unwrap();
    let b = aoxn::compile_to_c(src, true).unwrap();
    assert_eq!(a, b, "closure C text must be reproducible");
    assert!(a.contains("struct ax_closure"));
    assert!(a.contains("ax_lam_0"));
    assert!(a.contains("ax_make_lam_0"));
    assert!(a.contains("ax_lam_env_0"), "captured value must live in an env struct");
}
