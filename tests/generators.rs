//! Generators (`yield` / `generator[T]`), language-gaps C3.
//!
//! A function whose return type is `generator[T]` and whose body contains a
//! `yield` is lowered to a heap FRAME + a resumable step function (a `switch`
//! on the saved state, each `yield` saves the next resume point and returns
//! 1); calling it only builds the handle, so nothing runs until the first
//! step. `for x in g:` and `next(g)` pull one value at a time.
//!
//! This file pins:
//!   * real laziness (the body runs on consumption, not on creation) and
//!     resumption in `while` / `for` / nested-loop / `if` / `match` / `with` /
//!     `try` bodies, with the loop counters and locals surviving suspension;
//!   * `next(g) -> T | None` and exhaustion;
//!   * every element type (scalars, strings, structs, tuples, arrays,
//!     optional values) and the handle nature of `generator[T]` (variables,
//!     parameters, returns, optional handles, struct fields, arrays, dicts,
//!     function pointers, method generators, generic generators);
//!   * named diagnostics for the error cases (yield outside a generator,
//!     mixed yield types, `return` with a value, `ref` parameters/elements,
//!     `next` misuse, ...);
//!   * the selfhost boundary: `selfhost/parser.ax` refuses `generator[...]`
//!     and `yield` BY NAME, while a program that only uses `generator`/`next`
//!     as ordinary identifiers still emits byte-identical C from both
//!     compilers (and a non-generator program's C is unchanged).

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

static SCRATCH: AtomicUsize = AtomicUsize::new(0);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "aoxn-generators-{tag}-{}-{}",
        std::process::id(),
        SCRATCH.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Compile a program from source text with the Rust compiler at `level` and
/// run it, returning stdout (stderr is surfaced on failure).
fn run_src(tag: &str, src: &str, level: u8) -> String {
    let dir = scratch(tag);
    let exe = dir.join(format!("prog{EXE}"));
    aoxn::build_exe_lvl(src, &exe, level).unwrap_or_else(|d| panic!("{tag} (O{level}) build failed: {d:?}"));
    let out = Command::new(&exe).output().expect("failed to run compiled program");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{tag} (O{level}): exit {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Compile a program expected to fail; returns (stage, message) of the first
/// diagnostic.
fn first_error(src: &str) -> (&'static str, String) {
    match aoxn::compile_to_c(src, true) {
        Ok(_) => panic!("expected a compile error, but the program compiled"),
        Err(diags) => (diags[0].stage, diags[0].message.clone()),
    }
}

// ---------------------------------------------------------------------------
// 1. laziness: the body runs on consumption, not on creation
// ---------------------------------------------------------------------------

const LAZY_SRC: &str = r#"
def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        print("produce", i)
        yield i * 10
        i = i + 1
    print("exhausted")

def main() -> int:
    print("before")
    g = count(2)
    print("created")
    for x in g:
        print("consume", x)
    print("after")
    a = next(g)
    if a is None:
        print("done-forever")
    return 0
"#;

const LAZY_OUT: &str = "\
before
created
produce 0
consume 0
produce 1
consume 10
exhausted
after
done-forever
";

#[test]
fn generator_body_is_lazy_and_resumes_where_it_suspended() {
    // O3 and O0 must agree: no uninitialised frame state / UB difference
    assert_eq!(run_src("lazy-o3", LAZY_SRC, 3), LAZY_OUT);
    assert_eq!(run_src("lazy-o0", LAZY_SRC, 0), LAZY_OUT);
}

// ---------------------------------------------------------------------------
// 2. `next(g)` -> T | None, exhaustion is permanent
// ---------------------------------------------------------------------------

const NEXT_SRC: &str = r#"
def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def main() -> int:
    g = count(2)
    a = next(g)
    if a is not None:
        print("a", a)
    b = next(g)
    if b is not None:
        print("b", b)
    c = next(g)
    if c is None:
        print("exhausted")
    d = next(g)
    if d is None:
        print("still done")
    print(next(g) is None)
    h = count(1)
    e = next(h)
    if e is not None:
        print("fresh", e)
    return 0
"#;

const NEXT_OUT: &str = "\
a 0
b 1
exhausted
still done
true
fresh 0
";

#[test]
fn next_pulls_one_value_and_reports_exhaustion() {
    assert_eq!(run_src("next", NEXT_SRC, 3), NEXT_OUT);
}

const BREAK_SRC: &str = r#"
def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def main() -> int:
    g = count(5)
    for x in g:
        print("seen", x)
        if x == 1:
            break
    v = next(g)
    if v is not None:
        print("resumed", v)
    total = 0
    for y in g:
        total = total + y
    print("rest", total)
    return 0
"#;

#[test]
fn breaking_out_of_a_for_leaves_the_generator_resumable() {
    // `for` only pulls; a consumer `break` suspends the generator exactly
    // after the value it already handed out, so `next(g)` / another `for`
    // continue from the following value (the handle is the iteration state).
    assert_eq!(run_src("break", BREAK_SRC, 3), "seen 0\nseen 1\nresumed 2\nrest 7\n");
}

// ---------------------------------------------------------------------------
// 3. control flow inside a generator: loops, with-release, early return,
//    a raise in the yielded expression caught inside the generator, recursion
// ---------------------------------------------------------------------------

const CONTROL_SRC: &str = r#"
struct Res:
    n: int

def Res.close(self: Res):
    print("close", self.n)

def guarded() -> generator[int]:
    for i in range(3):
        r = Res(n=i)
        with r as h:
            yield i
            if i == 1:
                break
            continue
    print("after loop")

def early(n: int) -> generator[int]:
    if n < 0:
        return
    yield 1
    if n == 1:
        return
    yield 2

def risky(x: int) -> int:
    if x > 0:
        raise "risky boom"
    return x

def caught_yield() -> generator[int]:
    try:
        yield risky(1)
    except as e:
        print("caught yield", e)
        yield 9
    yield 10

def walk(n: int) -> generator[int]:
    if n > 0:
        yield n
        for x in walk(n - 1):
            yield x

def main() -> int:
    for a in guarded():
        print("guard", a)
    for b in early(-1):
        print("never", b)
    print("early-1")
    for c in early(1):
        print("e1", c)
    print("early-2")
    for d in early(2):
        print("e2", d)
    for e in caught_yield():
        print("cy", e)
    for f in walk(3):
        print("walk", f)
    print("END")
    return 0
"#;

const CONTROL_OUT: &str = "\
guard 0
close 0
guard 1
close 1
after loop
early-1
e1 1
early-2
e2 1
e2 2
caught yield risky boom
cy 9
cy 10
walk 3
walk 2
walk 1
END
";

#[test]
fn generator_control_flow_with_with_try_and_early_return() {
    assert_eq!(run_src("control", CONTROL_SRC, 3), CONTROL_OUT);
}

// ---------------------------------------------------------------------------
// 4. every element type + every loop form inside a generator
// ---------------------------------------------------------------------------

const TYPES_SRC: &str = r#"
struct Pair:
    a: int
    b: int

enum Shape:
    Leaf(v: int)
    Node(l: int, r: int)

def pairs(xs: [int; 3]) -> generator[string]:
    for i in range(2):
        for c in "ab":
            yield str(i) + c
    for x in xs:
        if x % 2 == 0:
            yield "even" + str(x)

def via_match(s: Shape) -> generator[int]:
    match s:
        case Shape.Leaf(v):
            yield v
            yield v + 1
        case Shape.Node(l, r):
            yield l
            yield r

def opts() -> generator[int | None]:
    yield 1
    yield None
    yield 3

def comps() -> generator[int]:
    xs = [1, 2, 3]
    k = 10
    ys = [x * k for x in xs]
    for y in ys:
        yield y

def flags() -> generator[bool]:
    yield True
    yield False

def floats() -> generator[float]:
    yield 1.5
    yield -2.25

def tuples() -> generator[(int, string, bool)]:
    yield (1, "a", True)
    yield (2, "b", False)

def arrs() -> generator[[int; 2]]:
    yield [1, 2]
    yield [3, 4]

def structs() -> generator[Pair]:
    yield Pair(a=1, b=2)
    yield Pair(a=3, b=4)

def with_default(n: int = 3) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def refs() -> generator[int]:
    x = 5
    r = ref x
    yield r
    r = 8
    yield x

def from_containers() -> generator[string]:
    d: dict[int] = {"a": 1, "b": 2}
    for k in d:
        yield "k" + k
    s: set[int] = {5, 6}
    for x in s:
        yield "s" + str(x)
    for v in [10, 20]:
        yield "a" + str(v)

def main() -> int:
    for s in pairs([2, 3, 4]):
        print(s)
    for m in via_match(Shape.Leaf(5)):
        print("leaf", m)
    for n in via_match(Shape.Node(6, 7)):
        print("node", n)
    for o in opts():
        if o is None:
            print("nothing")
        else:
            print("some", o)
    for c in comps():
        print("comp", c)
    for b in flags():
        print(b)
    for f in floats():
        print(f)
    for t in tuples():
        print(t[0], t[1], t[2])
    for a in arrs():
        print(a[0], a[1])
    for p in structs():
        print(p.a, p.b)
    for d in with_default():
        print("def", d)
    for r in refs():
        print("ref", r)
    for fc in from_containers():
        print(fc)
    print("END")
    return 0
"#;

const TYPES_OUT: &str = "\
0a
0b
1a
1b
even2
even4
leaf 5
leaf 6
node 6
node 7
some 1
nothing
some 3
comp 10
comp 20
comp 30
true
false
1.500000
-2.250000
1 a true
2 b false
1 2
3 4
1 2
3 4
def 0
def 1
def 2
ref 5
ref 8
ka
kb
s5
s6
a10
a20
END
";

#[test]
fn generator_element_types_and_iteration_sources() {
    assert_eq!(run_src("types", TYPES_SRC, 3), TYPES_OUT);
}

// ---------------------------------------------------------------------------
// 5. generator handles as values: parameters, optional handles, factories,
//    struct fields, arrays, dicts, function pointers, methods, generics, and
//    a user-defined `next` coexisting with the builtin
// ---------------------------------------------------------------------------

const VALUE_SRC: &str = r#"
struct Box:
    g: generator[int]
    tag: string

struct Counter:
    start: int

def Counter.seq(self: Counter) -> generator[int]:
    i = 0
    while i < 2:
        yield self.start + i
        i = i + 1

def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def drain(g: generator[int]) -> int:
    total = 0
    for x in g:
        total = total + x
    return total

def make(n: int) -> generator[int]:
    for i in range(n):
        yield i + 1

def maybe(flag: bool) -> generator[int] | None:
    if flag:
        return make(3)
    return None

def first_guard(g: generator[int]) -> int:
    x = next(g)
    if x is None:
        return -1
    return x

def repeat[T](x: T, n: int) -> generator[T]:
    i = 0
    while i < n:
        yield x
        i = i + 1

def pairwise[T](xs: [T; 3]) -> generator[T]:
    for x in xs:
        yield x

def next(x: int) -> int:
    return x + 1

def main() -> int:
    print(drain(make(5)))
    m = maybe(True)
    if m is not None:
        print(drain(m))
    z = maybe(False)
    if z is None:
        print("none")
    g = make(4)
    a = next(g)
    if a is not None:
        print("first", a)
    print("rest", drain(g))
    h1 = count(2)
    h2 = count(3)
    print("guard", first_guard(h1), first_guard(h2))
    print("guard", first_guard(h1), first_guard(h2))
    print("guard", first_guard(h1), first_guard(h2))
    box = Box(g=count(2), tag="box")
    print(box.tag)
    for b in box.g:
        print("box", b)
    gs = [count(1), count(2)]
    for h in gs:
        for q in h:
            print("arr", q)
    dct: dict[generator[int]] = {}
    dct["k"] = count(2)
    for r in dct["k"]:
        print("dict", r)
    cb: fn(int) -> generator[int] = count
    for s in cb(2):
        print("cb", s)
    ctr = Counter(start=10)
    for t in ctr.seq():
        print("method", t)
    for u in repeat(7, 3):
        print(u)
    for v in repeat("hi", 2):
        print(v)
    for w in pairwise([10, 20, 30]):
        print(w)
    print(next(4))
    print("END")
    return 0
"#;

const VALUE_OUT: &str = "\
15
6
none
first 1
rest 9
guard 0 0
guard 1 1
guard -1 2
box
box 0
box 1
arr 0
arr 0
arr 1
dict 0
dict 1
cb 0
cb 1
method 10
method 11
7
7
7
hi
hi
10
20
30
5
END
";

#[test]
fn generator_handles_as_values_and_generic_generators() {
    assert_eq!(run_src("value", VALUE_SRC, 3), VALUE_OUT);
}

const CLOSURE_SRC: &str = r#"
def gen(base: int) -> generator[int]:
    k = 10
    f: closure(int) -> int = lambda x: x + k + base
    i = 0
    while i < 3:
        yield f(i)
        i = i + 1

def main() -> int:
    for v in gen(100):
        print(v)
    scale: closure(int) -> int = lambda x: x * 2
    g = gen(0)
    x = next(g)
    if x is not None:
        print(scale(x))
    for y in g:
        print(scale(y))
    return 0
"#;

#[test]
fn generators_and_closures_compose() {
    // a lambda inside a generator captures generator FRAME locals (`k`,
    // `base`), and a closure held by the consumer is called inside a `for`
    // over a generator
    assert_eq!(
        run_src("gen-closure", CLOSURE_SRC, 3),
        "110\n111\n112\n20\n22\n24\n"
    );
}

// ---------------------------------------------------------------------------
// 6. a raising generator propagates through `for` and through `next`
// ---------------------------------------------------------------------------

const RAISE_SRC: &str = r#"
def bad(n: int) -> generator[int]:
    yield 1
    if n > 0:
        raise "gen boom"
    yield 2

def early_bad(n: int) -> generator[int]:
    if n > 0:
        raise "before first yield"
    yield 1

def main() -> int:
    for x in bad(1):
        print("bad-yield", x)
    print("not reached")
    return 0
"#;

#[test]
fn a_raising_generator_propagates_through_for() {
    // caught by try/except around the loop
    let caught = r#"
def bad(n: int) -> generator[int]:
    yield 1
    if n > 0:
        raise "gen boom"
    yield 2

def main() -> int:
    try:
        for x in bad(1):
            print("bad-yield", x)
        print("not reached")
    except as e:
        print("caught", e)
    try:
        h = bad(1)
        v = next(h)
        if v is not None:
            print("v", v)
        w = next(h)
        if w is not None:
            print("unreachable", w)
    except as e:
        print("caught2", e)
    try:
        g = bad(0)
        print("sum", next(g) is not None)
        v2 = next(g)
        if v2 is not None:
            print("second", v2)
        print("done", next(g) is None)
    except as e:
        print("never", e)
    print("END")
    return 0
"#;
    assert_eq!(
        run_src("raise-caught", caught, 3),
        "bad-yield 1\ncaught gen boom\nv 1\ncaught2 gen boom\nsum true\nsecond 2\ndone true\nEND\n"
    );
    // uncaught: one report, exit 1 (the main wrapper sees the pending slot)
    let dir = scratch("raise-uncaught");
    let exe = dir.join(format!("prog{EXE}"));
    aoxn::build_exe(RAISE_SRC, &exe, true).expect("raise-uncaught build");
    let out = Command::new(&exe).output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(out.status.code(), Some(1), "uncaught generator raise must exit 1");
    // the uncaught report goes to stdout, like every other uncaught raise
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout, "bad-yield 1\nUncaught exception: gen boom\n");

    // a generator that raises before its first yield: the first step raises
    let early = r#"
def early_bad(n: int) -> generator[int]:
    if n > 0:
        raise "before first yield"
    yield 1

def main() -> int:
    try:
        for x in early_bad(1):
            print("x", x)
    except as e:
        print("caught", e)
    try:
        g = early_bad(1)
        print("created-ok")
        v = next(g)
        if v is not None:
            print("never", v)
    except as e:
        print("caught2", e)
    return 0
"#;
    // the generator is created lazily; the raise happens on the first step
    assert_eq!(
        run_src("raise-early", early, 3),
        "caught before first yield\ncreated-ok\ncaught2 before first yield\n"
    );

    // a raise inside the yielded EXPRESSION propagates to the consumer's
    // `try` (the loop ends without producing a value); and `next(g) is not
    // None` in an `if` condition is the ordinary nullable narrowing
    let yield_raise = r#"
def risky(x: int) -> int:
    if x > 0:
        raise "yield-expr boom"
    return x

def yielder() -> generator[int]:
    yield risky(1)
    yield 5

def gen(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def main() -> int:
    try:
        for v in yielder():
            print("v", v)
    except as e:
        print("caught", e)
    g = gen(2)
    if next(g) is not None:
        print("some")
    if next(g) is not None:
        print("some")
    if next(g) is None:
        print("none")
    print("END")
    return 0
"#;
    assert_eq!(
        run_src("raise-yield-expr", yield_raise, 3),
        "caught yield-expr boom\nsome\nsome\nnone\nEND\n"
    );
}

// ---------------------------------------------------------------------------
// 7. named diagnostics
// ---------------------------------------------------------------------------

#[test]
fn generator_error_cases_are_named_diagnostics() {
    // yield outside a generator: named as such, with the declared return type
    let (stage, msg) = first_error("def f() -> int:\n    yield 1\n    return 0\n\ndef main() -> int:\n    return f()\n");
    assert_eq!(stage, "type");
    assert!(msg.contains("'yield' outside a generator"), "{msg}");
    assert!(msg.contains("function 'f'"), "{msg}");
    assert!(msg.contains("generator[T]"), "{msg}");

    let (stage, msg) = first_error("def g():\n    yield 1\n\ndef main() -> int:\n    return 0\n");
    assert_eq!(stage, "type");
    assert!(msg.contains("'yield' outside a generator"), "{msg}");
    assert!(msg.contains("void"), "{msg}");

    // mixed yield types: the declared element type is named alongside the bad yield
    let (stage, msg) = first_error(
        "def g() -> generator[int]:\n    yield 1\n    yield \"x\"\n\ndef main() -> int:\n    for x in g():\n        print(x)\n    return 0\n",
    );
    assert_eq!(stage, "type");
    assert!(msg.contains("generator 'g' yields int"), "{msg}");
    assert!(msg.contains("has type string"), "{msg}");

    // `return <value>` in a generator
    let (stage, msg) = first_error("def g() -> generator[int]:\n    yield 1\n    return 5\n\ndef main() -> int:\n    return 0\n");
    assert_eq!(stage, "type");
    assert!(msg.contains("generator 'g' cannot return a value"), "{msg}");
    assert!(msg.contains("yield"), "{msg}");

    // a generator cannot take a `ref` parameter (its frame outlives the call)
    let (stage, msg) = first_error(
        "def g(x: ref int) -> generator[int]:\n    yield x\n\ndef main() -> int:\n    n = 1\n    for v in g(ref n):\n        print(v)\n    return 0\n",
    );
    assert_eq!(stage, "type");
    assert!(msg.contains("generator function 'g' cannot take a reference parameter"), "{msg}");

    // `generator[ref T]` is a stored reference
    let (stage, msg) = first_error("def g() -> generator[ref int]:\n    yield 1\n\ndef main() -> int:\n    return 0\n");
    assert_eq!(stage, "type");
    assert!(msg.contains("reference"), "{msg}");

    // `void` is not an element type (parse stage, like dict/set)
    let (stage, msg) = first_error("def g() -> generator[void]:\n    yield 1\n\ndef main() -> int:\n    return 0\n");
    assert_eq!(stage, "parse");
    assert!(msg.contains("void cannot be a generator element type"), "{msg}");

    // `yield` is a statement, not an expression
    let (stage, msg) = first_error("def g() -> generator[int]:\n    x = yield 1\n\ndef main() -> int:\n    return 0\n");
    assert_eq!(stage, "parse");
    assert!(msg.contains("'yield' is a statement, not an expression"), "{msg}");

    // `next` misuse when there is no user-defined `next`
    let (stage, msg) = first_error("def main() -> int:\n    print(next(5))\n    return 0\n");
    assert_eq!(stage, "type");
    assert!(msg.contains("next(g) requires a generator, found int"), "{msg}");
    let (stage, msg) = first_error("def main() -> int:\n    print(next())\n    return 0\n");
    assert_eq!(stage, "type");
    assert!(msg.contains("next expects exactly 1 positional argument"), "{msg}");

    // a generator handle is not comparable / not len()-able / not assignable to int
    let (stage, msg) = first_error(
        "def g() -> generator[int]:\n    yield 1\n\ndef main() -> int:\n    a = g()\n    b = g()\n    print(a == b)\n    return 0\n",
    );
    assert_eq!(stage, "type");
    assert!(msg.contains("cannot compare compound type generator[int]"), "{msg}");
    let (stage, msg) = first_error("def g() -> generator[int]:\n    yield 1\n\ndef main() -> int:\n    print(len(g()))\n    return 0\n");
    assert_eq!(stage, "type");
    assert!(msg.contains("len requires an array, string, dict or set, found generator[int]"), "{msg}");
    let (stage, msg) = first_error(
        "def g() -> generator[int]:\n    yield 1\n\ndef main() -> int:\n    x = g()\n    x = 5\n    return 0\n",
    );
    assert_eq!(stage, "type");
    assert!(msg.contains("cannot assign a value of type int to 'x: generator[int]'"), "{msg}");

    // a function declared `-> generator[T]` with NO yield is an ordinary
    // function returning a handle: it still needs a return on every path
    let (stage, msg) = first_error("def g() -> generator[int]:\n    pass\n\ndef main() -> int:\n    return 0\n");
    assert_eq!(stage, "type");
    assert!(msg.contains("returns generator[int] but does not return a value on all paths"), "{msg}");

    // a generator cannot be iterated by a comprehension (fixed length only)
    let (stage, msg) = first_error(
        "def g() -> generator[int]:\n    yield 1\n\ndef main() -> int:\n    xs = [x for x in g()]\n    print(len(xs))\n    return 0\n",
    );
    assert_eq!(stage, "type");
    assert!(msg.contains("a comprehension iterates an array, found generator[int]"), "{msg}");
}

// ---------------------------------------------------------------------------
// 8. non-generator programs: no generator runtime text is emitted, and
//    `next` / `generator` keep working as ordinary names
// ---------------------------------------------------------------------------

#[test]
fn non_generator_programs_keep_their_c_and_ordinary_names() {
    let plain = r#"
struct generator:
    v: int

def generator_fn(x: int) -> int:
    return x + 1

def next(x: int) -> int:
    return x + 2

def main() -> int:
    generator = 3
    g: generator = generator(v=generator)
    print(g.v)
    print(generator_fn(1))
    print(next(4))
    return 0
"#;
    let c = aoxn::compile_to_c(plain, true).expect("plain program with generator/next as names must compile");
    for needle in ["ax_gen", "ax_gen_frame", "ax_gen_step", "generator["] {
        assert!(!c.contains(needle), "non-generator C must not contain {needle:?}:\n{c}");
    }
    // and the `next` call really is the user's function (no builtin rewrite)
    assert!(!c.contains("ax_gen_next_"), "user `def next` must not be rewritten to the builtin:\n{c}");
    let out = run_src("names", plain, 3);
    assert_eq!(out, "3\n2\n6\n");

    // a non-generator program that uses none of the new syntax: no error-slot
    // statics, no generator helpers — the C text is exactly the old shape.
    let simple = "def main() -> int:\n    a = [1, 2, 3]\n    t = 0\n    for x in a:\n        t = t + x\n    print(t)\n    return 0\n";
    let c2 = aoxn::compile_to_c(simple, true).unwrap();
    assert!(!c2.contains("ax_gen"), "{c2}");
    assert!(!c2.contains("ax_err_pending"), "a generator-free program must not get the error slot:\n{c2}");
    assert_eq!(run_src("simple", simple, 3), "6\n");
}

// ---------------------------------------------------------------------------
// 9. selfhost parity: stage 2 accepts and runs generators like Rust; C parity
//    for non-generator programs and for `generator`/`next` used as plain names
// ---------------------------------------------------------------------------

fn exe_suffix() -> &'static str {
    if cfg!(windows) {
        ".exe"
    } else {
        ""
    }
}

fn invoke_selfhost(exe: &Path, dir: &Path, clang: &Path, args: &[&str]) -> Output {
    let mut paths = vec![clang.parent().unwrap().to_path_buf()];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    Command::new(exe)
        .current_dir(dir)
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("AOXN_STDLIB", root().join("stdlib"))
        .env("AOXN_CACHE_DIR", dir.join("cache"))
        .env("AOXN_CLANG", clang)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn selfhost_compiler_accepts_and_matches_generator_reference() {
    let Some(clang) = aoxn::find_clang() else {
        assert!(
            std::env::var_os("AOXN_TEST_REQUIRE_CLANG").is_none(),
            "clang required"
        );
        eprintln!("skipping: clang unavailable");
        return;
    };
    let dir = scratch("selfhost");
    // stage1: the selfhost CLI built by the Rust compiler (selfhost/parser.ax
    // is the parser it runs). stage2: built by stage1 from the same sources —
    // the self-hosted compiler proper, exactly like tests/selfhost_cli.rs.
    let cli_src = root().join("selfhost/cli.ax");
    let stage1 = dir.join(format!("rust-cli{}", exe_suffix()));
    aoxn::build_paths_exe(&[cli_src.display().to_string()], &stage1, true).expect("build stage1 selfhost CLI");
    let stage2_name = format!("selfhost-cli{}", exe_suffix());
    let out = invoke_selfhost(&stage1, &dir, &clang, &["build", &cli_src.display().to_string(), "-o", &stage2_name]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stage2 build failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stage2 = dir.join(&stage2_name);
    assert!(stage2.exists(), "selfhost build must produce a second CLI");

    // --- stage 2 accepts generators and matches the Rust compiler ---
    // compile-only: a generator type is accepted
    fs::write(
        dir.join("gen_type.ax"),
        "def count(n: int) -> generator[int]:\n    yield n\n\ndef main() -> int:\n    return 0\n",
    )
    .unwrap();
    let out = invoke_selfhost(&stage2, &dir, &clang, &["check", "gen_type.ax"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stage2 must accept generator types: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // yield outside a generator is still a type error (same stage as Rust)
    let yield_stmt = "def main() -> int:\n    yield 1\n    return 0\n";
    fs::write(dir.join("yield_stmt.ax"), yield_stmt).unwrap();
    let out = invoke_selfhost(&stage2, &dir, &clang, &["check", "yield_stmt.ax"]);
    assert_eq!(out.status.code(), Some(1), "yield outside generator must fail");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("'yield' outside a generator"), "stage2 diag: {text}");
    let (stage, msg) = first_error(yield_stmt);
    assert_eq!(stage, "type");
    assert!(msg.contains("'yield' outside a generator"), "rust: {msg}");

    // generator programs run with identical stdout/exit code in Rust and stage 2
    let gen_cases: &[(&str, &str)] = &[
        (
            "yield_gen.ax",
            "def count(n: int) -> generator[int]:\n    i = 0\n    while i < n:\n        yield i\n        i = i + 1\n\ndef main() -> int:\n    for x in count(3):\n        print(x)\n    return 0\n",
        ),
        (
            "yield_for_dict.ax",
            "def g(d: dict[int]) -> generator[string]:\n    for k in d:\n        yield \"k\" + k\n\ndef main() -> int:\n    d: dict[int] = {\"a\": 1, \"b\": 2, \"c\": 3}\n    for x in g(d):\n        print(x)\n    return 0\n",
        ),
        (
            "yield_for_set.ax",
            "def g(s: set[int]) -> generator[string]:\n    for x in s:\n        yield \"s\" + str(x)\n\ndef main() -> int:\n    s: set[int] = {5, 6, 7}\n    for x in g(s):\n        print(x)\n    return 0\n",
        ),
        (
            "yield_for_str.ax",
            "def g(s: string) -> generator[string]:\n    for c in s:\n        yield c\n\ndef main() -> int:\n    for c in g(\"abc\"):\n        print(\"ch\", c)\n    return 0\n",
        ),
        (
            "yield_next.ax",
            "def count(n: int) -> generator[int]:\n    i = 0\n    while i < n:\n        yield i * 2\n        i = i + 1\n\ndef main() -> int:\n    g = count(3)\n    a = next(g)\n    b = next(g)\n    if a is not None:\n        print(a)\n    if b is not None:\n        print(b)\n    c = next(g)\n    d = next(g)\n    if c is not None:\n        print(c)\n    if d is None:\n        print(99)\n    return 0\n",
        ),
    ];
    for (file, src) in gen_cases {
        fs::write(dir.join(file), src).unwrap();
        let rdir = scratch("gen-rust");
        let rexe = rdir.join(format!("prog{EXE}"));
        aoxn::build_exe_lvl(src, &rexe, 3).expect("rust build generator probe");
        let rust_out = Command::new(&rexe).output().expect("run rust generator probe");
        let out = invoke_selfhost(&stage2, &dir, &clang, &["run", file]);
        assert_eq!(
            out.status.code(),
            rust_out.status.code(),
            "stage2 run {file}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&rust_out.stdout),
            "stage2 run {file} stdout mismatch"
        );
        let _ = fs::remove_dir_all(&rdir);
    }

    // --- C parity: the selfhost emitter is UNCHANGED by the generator work,
    // so a non-generator program (including a user-defined `next`, nullable
    // narrowing, arrays, structs and loops) must produce byte-identical C ---
    let plain = r#"
struct P:
    x: int
    y: int

def sum(n: int) -> int:
    total = 0
    i = 0
    while i < n:
        total = total + i
        i = i + 1
    return total

def next(x: int) -> int:
    return x + 2

def pick(flag: bool) -> P | None:
    if flag:
        return P(x=1, y=2)
    return None

def main() -> int:
    print(sum(5))
    a = [1, 2, 3]
    for x in a:
        print(x)
    p = pick(True)
    if p is not None:
        print(p.x)
        print(p.y)
    q = pick(False)
    if q is None:
        print("none")
    print(next(4))
    return 0
"#;
    fs::write(dir.join("plain.ax"), plain).unwrap();
    let rust_c = aoxn::compile_to_c(plain, true).expect("rust c plain");
    let out = invoke_selfhost(&stage2, &dir, &clang, &["c", "plain.ax"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stage2 c plain.ax failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        rust_c,
        "a non-generator program must emit byte-identical C from Rust and selfhost"
    );
    assert!(!rust_c.contains("ax_gen"), "plain C must not mention the generator runtime");

    // --- `generator` / `next` as ordinary names compile identically in both ---
    let named = r#"
struct generator:
    v: int

def generator_fn(x: int) -> int:
    return x + 1

def next(x: int) -> int:
    return x + 2

def main() -> int:
    generator = 3
    g: generator = generator(v=generator)
    print(g.v)
    print(generator_fn(1))
    print(next(4))
    return 0
"#;
    fs::write(dir.join("named.ax"), named).unwrap();
    let rust_named = aoxn::compile_to_c(named, true).expect("rust c named");
    let out = invoke_selfhost(&stage2, &dir, &clang, &["c", "named.ax"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stage2 c named.ax failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        rust_named,
        "`generator`/`next` as plain names must emit byte-identical C in both compilers"
    );

    let _ = fs::remove_dir_all(&dir);
}
