//! Traits / interfaces (unreleased, C4 residual).
//!
//! `trait Name:` declares method signatures; `impl Trait for Struct:` supplies
//! them for one concrete struct. A concrete value can be widened to a
//! trait-typed value (boxed with a vtable pointer), and calling one of the
//! trait's methods on that value dispatches dynamically. A generic function
//! with `where T: Trait` dispatches STATICALLY: the instance is monomorphized
//! and the call resolves to the concrete `<Struct>.<method>` function.
//!
//! These tests pin the whole surface: runtime behaviour (dynamic dispatch,
//! static dispatch, trait-typed parameters and returns, raising through a
//! dispatch, nullable traits, arrays/dicts/struct fields of trait values,
//! module imports), every named diagnostic, the byte-identical-C guarantee for
//! programs that do not declare a trait, and the stage-2 selfhost parser's
//! by-name refusal of `trait` and `impl`.

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// one scratch directory per driver, per process: tests run in parallel
static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = root()
        .join("target")
        .join(format!("classes-traits-{tag}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Strip the common leading indentation (and leading blank lines) from an
/// embedded source string, so tests can stay indented inside Rust code.
fn dedent(src: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let body: Vec<&&str> = lines.iter().skip_while(|l| l.trim().is_empty()).collect();
    let min_indent = body
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let mut out: Vec<String> = body
        .iter()
        .map(|l| if l.len() >= min_indent { l[min_indent..].to_string() } else { l.to_string() })
        .collect();
    while out.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        out.pop();
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Compiles an Aoxn source through the in-process pipeline (C + clang) and
/// runs the result, returning stdout.
fn run_driver(src: &str) -> String {
    let dir = scratch_dir("run");
    let src_path = dir.join("driver.ax");
    fs::write(&src_path, dedent(src)).unwrap();
    let exe = dir.join(format!("driver{EXE}"));
    aoxn::build_paths_opts(&[src_path.display().to_string()], &exe, true, &[], &[])
        .unwrap_or_else(|d| panic!("trait driver failed: {d:?}"));
    let out = Command::new(&exe).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "exit {:?}, stderr: {stderr}", out.status.code());
    stdout
}

/// Compiles a set of files (a module graph) and runs `entry`.
fn run_files(files: &[(&str, &str)], entry: &str) -> String {
    let dir = scratch_dir("files");
    for (name, src) in files {
        fs::write(dir.join(name), dedent(src)).unwrap();
    }
    let exe = dir.join(format!("entry{EXE}"));
    aoxn::build_paths_opts(&[dir.join(entry).display().to_string()], &exe, true, &[], &[])
        .unwrap_or_else(|d| panic!("trait module driver failed: {d:?}"));
    let out = Command::new(&exe).current_dir(&dir).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "exit {:?}, stderr: {stderr}", out.status.code());
    stdout
}

/// Generated C text for a source (typecheck + codegen, no clang).
fn compile_c(src: &str) -> String {
    let src = dedent(src);
    aoxn::compile_to_c(&src, true).unwrap_or_else(|d| panic!("compile failed: {d:?}\nsource:\n{src}"))
}

/// The first diagnostic of a source that must NOT compile.
fn expect_error(src: &str) -> (String, &'static str) {
    let src = dedent(src);
    match aoxn::compile_to_c(&src, true) {
        Ok(_) => panic!("expected a compile error, but the program compiled:\n{src}"),
        Err(ds) => {
            let d = &ds[0];
            (d.message.clone(), d.stage)
        }
    }
}

/// Assert a named type-stage diagnostic.
fn assert_type_error(src: &str, needle: &str) {
    let (msg, stage) = expect_error(src);
    assert_eq!(stage, "type", "expected a type-stage diagnostic for {needle:?}, got [{stage}] {msg}");
    assert!(msg.contains(needle), "expected {needle:?} in: {msg}\nsource:\n{src}");
}

// =====================================================================
// Shared sources
// =====================================================================

/// A two-shape hierarchy used by several runtime tests.
const SHAPES: &str = r#"
trait Shape:
    def area(self: Shape) -> float
    def name(self: Shape) -> string

struct Circle:
    r: float

struct Rect:
    w: float
    h: float

impl Shape for Circle:
    def area(self: Circle) -> float:
        return 3.0 * self.r * self.r
    def name(self: Circle) -> string:
        return "circle"

impl Shape for Rect:
    def area(self: Rect) -> float:
        return self.w * self.h
    def name(self: Rect) -> string:
        return "rect"
"#;

// =====================================================================
// Runtime: dynamic dispatch on trait-typed values
// =====================================================================

/// A concrete struct calls its impl method directly (`c.area()` resolves
/// `Circle.area` — the C4 method path). A `Shape`-typed variable boxes the
/// value with its vtable and dispatches through it; a trait-typed parameter
/// and a trait-typed return box on the way in/out. The annotated array
/// literal `[Circle(...), Rect(...)]` is checked element-wise against
/// `[Shape; 3]` and boxes each element; `[s, r]` joins at the trait.
#[test]
fn trait_dynamic_dispatch_on_trait_typed_values() {
    let out = run_driver(&format!(
        r#"
{SHAPES}

def describe(s: Shape) -> string:
    return s.name() + "=" + str(s.area())

def make_shape(kind: int) -> Shape:
    if kind == 0:
        return Circle(r=2.0)
    return Rect(w=3.0, h=4.0)

def main() -> int:
    c = Circle(r=2.0)
    r = Rect(w=3.0, h=4.0)
    print(c.area(), c.name())
    print(r.area(), r.name())
    s: Shape = c
    print(s.area())
    print(describe(s))
    print(describe(r))
    print(describe(Circle(r=1.0)))
    print(make_shape(0).name(), make_shape(1).name())
    shapes: [Shape; 3] = [Circle(r=1.0), Rect(w=2.0, h=3.0), Circle(r=4.0)]
    i = 0
    total = 0.0
    while i < 3:
        print(shapes[i].name(), shapes[i].area())
        total = total + shapes[i].area()
        i = i + 1
    print("total", total)
    mixed = [s, r]
    print("mixed", mixed[0].name(), mixed[1].name())
    return 0
"#
    ));
    assert_eq!(
        out,
        "12.000000 circle\n12.000000 rect\n12.000000\ncircle=12.000000\nrect=12.000000\ncircle=3.000000\ncircle rect\ncircle 3.000000\nrect 6.000000\ncircle 48.000000\ntotal 57.000000\nmixed circle rect\n"
    );
}

/// `where T: Trait` is STATIC polymorphism: each call monomorphizes and the
/// method call inside the body resolves to the concrete impl method. The
/// same generic also accepts a TRAIT-typed value (T := Shape); its instance
/// then dispatches dynamically — both paths produce the same answer.
#[test]
fn trait_static_dispatch_through_where_constraint() {
    let out = run_driver(&format!(
        r#"
{SHAPES}

def describe[T](s: T) -> string where T: Shape:
    return s.name() + "/" + str(s.area())

def twice[T](s: T) -> float where T: Shape:
    return s.area() + s.area()

def main() -> int:
    print(describe(Circle(r=2.0)))
    print(describe(Rect(w=3.0, h=4.0)))
    print(twice(Rect(w=2.0, h=5.0)))
    a: Shape = Circle(r=1.0)
    print(describe(a))
    return 0
"#
    ));
    assert_eq!(out, "circle/12.000000\nrect/12.000000\n20.000000\ncircle/3.000000\n");
}

/// A trait method may RETURN the trait (`scale(...) -> Scaled`), so a chain of
/// trait calls can keep dispatching. Two concrete implementations and a
/// generic under `where T: Scaled` are exercised together.
#[test]
fn trait_methods_can_return_trait_values() {
    let out = run_driver(
        r#"
trait Named:
    def label(self: Named) -> string

trait Scaled:
    def scale(self: Scaled, k: int) -> Scaled
    def amount(self: Scaled) -> int

struct Num:
    v: int

struct Tag:
    name: string

impl Named for Num:
    def label(self: Num) -> string:
        return "num:" + str(self.v)

impl Named for Tag:
    def label(self: Tag) -> string:
        return "tag:" + self.name

impl Scaled for Num:
    def scale(self: Num, k: int) -> Scaled:
        return Num(v=self.v * k)
    def amount(self: Num) -> int:
        return self.v

def twice[T](x: T) -> int where T: Scaled:
    s = x.scale(2)
    return s.amount()

def pick(flag: bool) -> Named:
    if flag:
        return Num(v=7)
    return Tag(name="seven")

def main() -> int:
    n = Num(v=5)
    tg = Tag(name="abc")
    a: Named = n
    b: Named = tg
    print(a.label(), b.label())
    print(pick(True).label(), pick(False).label())
    print(twice(n), twice(Num(v=3)))
    sc: Scaled = n
    print(sc.scale(3).amount())
    print(twice(sc))
    return 0
"#,
    );
    assert_eq!(out, "num:5 tag:abc\nnum:7 tag:seven\n10 6\n15\n10\n");
}

/// A trait-typed PARAMETER is part of the signature: the impl writes the trait
/// type (`other: Calc`), the call site may pass either a trait value or a
/// concrete struct (boxed at the boundary), and the body dispatches on
/// `other` dynamically. A concrete receiver still calls its impl directly.
#[test]
fn trait_methods_can_take_trait_typed_parameters() {
    let out = run_driver(
        r#"
trait Calc:
    def val(self: Calc) -> int
    def plus(self: Calc, other: Calc) -> int

struct AddA:
    v: int

struct AddB:
    v: int

impl Calc for AddA:
    def val(self: AddA) -> int:
        return self.v
    def plus(self: AddA, other: Calc) -> int:
        return self.v + other.val()

impl Calc for AddB:
    def val(self: AddB) -> int:
        return self.v * 10
    def plus(self: AddB, other: Calc) -> int:
        return self.v * 10 + other.val()

def main() -> int:
    a: Calc = AddA(v=2)
    b: Calc = AddB(v=3)
    print(a.plus(b))
    print(b.plus(a))
    c = AddA(v=4)
    print(a.plus(c))
    print(AddA(v=5).plus(AddB(v=1)))
    return 0
"#,
    );
    assert_eq!(out, "32\n32\n6\n15\n");
}

/// A `raise` inside an impl method dispatches through the vtable and unwinds
/// like any other call: through the dynamic call in `fire`, then to `main`'s
/// `try`. A non-raising impl on the same trait is unaffected.
#[test]
fn trait_dynamic_dispatch_propagates_raises() {
    let out = run_driver(
        r#"
trait Boom:
    def go(self: Boom) -> void

struct BoomA:
    code: int

struct Quiet:
    x: int

impl Boom for BoomA:
    def go(self: BoomA) -> void:
        raise "boom from A " + str(self.code)

impl Boom for Quiet:
    def go(self: Quiet) -> void:
        print("quiet", self.x)

def fire(b: Boom) -> void:
    b.go()

def main() -> int:
    q: Boom = Quiet(x=1)
    fire(q)
    try:
        a: Boom = BoomA(code=9)
        fire(a)
    except as e:
        print("caught", e)
    try:
        BoomA(code=4).go()
    except as e:
        print("caught", e)
    print("after")
    return 0
"#,
    );
    assert_eq!(out, "quiet 1\ncaught boom from A 9\ncaught boom from A 4\nafter\n");
}

/// Trait values are ordinary handles: they can be a struct field, a nullable
/// (narrowed with `is not None`), an array element and a dict value. The
/// struct field boxes the concrete value on construction; the dict index
/// boxes on insert.
#[test]
fn trait_values_live_in_fields_nullables_arrays_and_dicts() {
    let out = run_driver(&format!(
        r#"
{SHAPES}

struct Scene:
    main: Shape
    label: string

def main() -> int:
    c = Circle(r=2.0)
    r = Rect(w=3.0, h=4.0)
    sc = Scene(main=c, label="hello")
    print(sc.label, sc.main.name(), sc.main.area())
    n: Shape | None = r
    if n is not None:
        print("some", n.name(), n.area())
    absent: Shape | None = None
    if absent is None:
        print("none")
    bag: [Shape; 2] = [c, r]
    print("bag", bag[0].name(), bag[1].area())
    d: dict[Shape] = {{}}
    d["c"] = c
    d["r"] = r
    print("dict", d["c"].name(), d["r"].area())
    return 0
"#
    ));
    assert_eq!(
        out,
        "hello circle 12.000000\nsome rect 12.000000\nnone\nbag circle 12.000000\ndict circle 12.000000\n"
    );
}

/// The new feature preserves the older ones: a struct can have ordinary
/// methods, operator protocol methods (`op_add`), a `with` release method and
/// a trait impl side by side.
#[test]
fn traits_coexist_with_methods_operators_and_with() {
    let out = run_driver(
        r#"
trait Shape:
    def area(self: Shape) -> float

struct Box:
    v: int

def Box.twice(self: Box) -> int:
    return self.v * 2

def Box.op_add(self: Box, o: Box) -> Box:
    return Box(v=self.v + o.v)

def Box.close(self: Box):
    print("close", self.v)

impl Shape for Box:
    def area(self: Box) -> float:
        return to_float(self.v)

def main() -> int:
    a = Box(v=3)
    b = Box(v=4)
    print(a.twice())
    c = a + b
    print(c.v, c.twice())
    s: Shape = c
    print(s.area())
    with Box(v=10) as h:
        print("using", h.v, h.twice())
    return 0
"#,
    );
    assert_eq!(out, "6\n7 14\n7.000000\nusing 10 20\nclose 10\n");
}

/// Traits, `impl` blocks and trait-typed annotations resolve through module
/// imports in both spellings: a star merge and a namespace (`lib.Shape`).
#[test]
fn traits_resolve_across_module_imports() {
    let lib = r#"
trait Greeter:
    def greet(self: Greeter) -> string

struct Dog:
    name: string

impl Greeter for Dog:
    def greet(self: Dog) -> string:
        return "woof " + self.name

def make_dog(n: string) -> Dog:
    return Dog(name=n)
"#;
    let main_star = r#"
import * from "./lib.ax"

def hello(g: Greeter) -> string:
    return g.greet()

def main() -> int:
    d = Dog(name="rex")
    print(d.greet())
    g: Greeter = d
    print(hello(g))
    print(make_dog("fido").greet())
    return 0
"#;
    let main_ns = r#"
import lib

def hello(g: lib.Greeter) -> string:
    return g.greet()

def main() -> int:
    d = lib.Dog(name="rex")
    print(d.greet())
    g: lib.Greeter = d
    print(hello(g))
    print(lib.make_dog("fido").greet())
    return 0
"#;
    let want = "woof rex\nwoof rex\nwoof fido\n";
    assert_eq!(
        run_files(&[("lib.ax", lib), ("main.ax", main_star)], "main.ax"),
        want
    );
    assert_eq!(
        run_files(&[("lib.ax", lib), ("main_ns.ax", main_ns)], "main_ns.ax"),
        want
    );
}

// =====================================================================
// Byte-identical C for programs that do not use the feature
// =====================================================================

/// A program that declares no `trait` must emit no trait machinery at all:
/// no `ax_trait_*` / `ax_vt_*` / `ax_box_*` / `ax_call_*` / `ax_shim_*`
/// definitions, and the older features (methods, `op_add`, `with`) still work
/// in the same C. Every trait emission is gated on the trait/impl tables being
/// non-empty, so such a program's C text is unchanged from before the feature
/// (the existing C-parity and selfhost fixed-point suites pin that).
#[test]
fn programs_without_traits_emit_no_trait_machinery() {
    let src = r#"
struct Vec2:
    x: int
    y: int

def Vec2.op_add(self: Vec2, o: Vec2) -> Vec2:
    return Vec2(x=self.x + o.x, y=self.y + o.y)

def Vec2.norm2(self: Vec2) -> int:
    return self.x * self.x + self.y * self.y

struct Res:
    id: int

def Res.close(self: Res):
    print("close", self.id)

def main() -> int:
    a = Vec2(x=1, y=2)
    b = Vec2(x=3, y=4)
    c = a + b
    print(c.norm2())
    with Res(id=7) as h:
        print("in", h.id)
    return 0
"#;
    let c = compile_c(src);
    for needle in ["ax_trait_", "ax_vt_", "ax_box_", "ax_call_", "ax_shim_"] {
        assert!(!c.contains(needle), "a trait-free program emitted {needle}:\n{c}");
    }
    assert!(c.contains("aoxn_main"), "expected the compiled program in the C text");
    let out = run_driver(src);
    assert_eq!(out, "52\nin 7\nclose 7\n");
}

// =====================================================================
// Named diagnostics: trait declarations and impl blocks
// =====================================================================

#[test]
fn trait_declaration_errors_are_named() {
    let cases: &[(&str, &str)] = &[
        (
            "trait A:\n    def f(self: A) -> int\ntrait A:\n    def g(self: A) -> int\n\ndef main() -> int:\n    return 0\n",
            "trait 'A' is defined more than once",
        ),
        (
            "trait Eq:\n    def f(self: Eq) -> bool\n\ndef main() -> int:\n    return 0\n",
            "trait name 'Eq' is reserved for a builtin `where` capability",
        ),
        (
            "trait P:\n    def f(self: P) -> int\n\nstruct P:\n    x: int\n\ndef main() -> int:\n    return 0\n",
            "'P' is already defined as a struct or enum",
        ),
        (
            "trait Shape:\n    def f(self: Shape) -> int\n\ndef Shape() -> int:\n    return 1\n\ndef main() -> int:\n    return 0\n",
            "'Shape' is already defined as a trait",
        ),
        (
            "trait A:\n    def f(self: int) -> int\n\ndef main() -> int:\n    return 0\n",
            "trait method 'A.f' must take the trait itself as its receiver (`self: A`), found `self: int`",
        ),
        (
            "trait A:\n    def f() -> int\n\ndef main() -> int:\n    return 0\n",
            "trait method 'A.f' needs a receiver parameter",
        ),
        (
            "trait A:\n    def f(self: A) -> int\n    def f(self: A, k: int) -> int\n\ndef main() -> int:\n    return 0\n",
            "trait 'A' declares method 'f' more than once",
        ),
        (
            "trait A:\n    def f(self: A, x: int = 3) -> int\n\ndef main() -> int:\n    return 0\n",
            "a trait method cannot have a default parameter value (found 'x' in 'A.f')",
        ),
        (
            "trait A:\n    def f(self: A, x: ref int) -> int\n\ndef main() -> int:\n    return 0\n",
            "a trait method cannot take a reference parameter ('x')",
        ),
        (
            "trait A:\n    def f(self: A) -> int\n    def g(self: A) -> int -> int\n\ndef main() -> int:\n    return 0\n",
            "trait body",
        ),
    ];
    for (src, needle) in cases {
        let (msg, stage) = expect_error(src);
        if *needle == "trait body" {
            // malformed signature line: a parse-stage error that names the trait body
            assert_eq!(stage, "parse", "expected parse stage for {needle:?}, got {msg}");
            assert!(msg.contains("trait body"), "expected {needle:?} in: {msg}");
        } else if *needle == "trait 'Shape' is already defined as a trait" {
            // trait name collides with a function: caught in pass 1
            assert_eq!(stage, "type", "expected type stage, got {msg}");
            assert!(msg.contains(needle), "expected {needle:?} in: {msg}");
        } else {
            assert_eq!(stage, "type", "expected type stage for {needle:?}, got {msg}");
            assert!(msg.contains(needle), "expected {needle:?} in: {msg}");
        }
    }

    // `pass` as the whole body declares no contract
    let (msg, stage) = expect_error("trait Empty:\n    pass\n\ndef main() -> int:\n    return 0\n");
    assert_eq!(stage, "parse", "{msg}");
    assert!(msg.contains("a trait needs at least one method signature"), "{msg}");

    // a trait method cannot be generic, and inside a trait it is written bare
    let (msg, _) = expect_error("trait A:\n    def f[T](self: A, x: T) -> int\n\ndef main() -> int:\n    return 0\n");
    assert!(msg.contains("a trait method cannot be generic"), "{msg}");
    let (msg, _) = expect_error("trait A:\n    def A.f(self: A) -> int\n\ndef main() -> int:\n    return 0\n");
    assert!(msg.contains("a trait method names only itself"), "{msg}");
}

#[test]
fn impl_contract_errors_are_named() {
    let cases: &[(&str, &str)] = &[
        // a trait method the impl does not provide
        (
            "trait Shape:\n    def area(self: Shape) -> float\n    def name(self: Shape) -> string\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 3.0 * self.r * self.r\n\ndef main() -> int:\n    return 0\n",
            "impl of trait 'Shape' for 'Circle' is missing method 'name': add `def name(self: Circle, ...) -> ...` to the impl block",
        ),
        // wrong return type
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> int:\n        return 1\n\ndef main() -> int:\n    return 0\n",
            "method 'area' of `impl Shape for Circle` does not match trait 'Shape': expected `def area(self: Circle) -> float`, found `def area(self: Circle) -> int`",
        ),
        // wrong parameter type
        (
            "trait Shape:\n    def scaled(self: Shape, k: float) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def scaled(self: Circle, k: int) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
            "expected `def scaled(self: Circle, k: float) -> float`, found `def scaled(self: Circle, k: int) -> float`",
        ),
        // wrong arity
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle, extra: int) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
            "expected `def area(self: Circle) -> float`, found `def area(self: Circle, arg1: int) -> float`",
        ),
        // wrong receiver type
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nstruct Other:\n    x: int\n\nimpl Shape for Circle:\n    def area(self: Other) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
            "method 'area' of `impl Shape for Circle` must take `self: Circle` as its first parameter, found Other",
        ),
        // a method the trait does not declare
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n    def extra(self: Circle) -> int:\n        return 2\n\ndef main() -> int:\n    return 0\n",
            "method 'extra' in `impl Shape for Circle` is not declared by trait 'Shape' (trait methods: area)",
        ),
        // default value in an impl method
        (
            "trait Shape:\n    def area(self: Shape, k: int) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle, k: int = 1) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
            "method 'area' of `impl Shape for Circle` cannot have default parameter values: trait 'Shape' fixes the signature `def area(self: Circle, k: int) -> float`",
        ),
        // duplicate impl
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 2.0\n\ndef main() -> int:\n    return 0\n",
            "duplicate impl of trait 'Shape' for type 'Circle': a trait is implemented at most once per struct",
        ),
        // impl of a trait that is not declared
        (
            "struct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
            "impl of unknown trait 'Shape' for 'Circle'",
        ),
        // impl target is not a struct
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nimpl Shape for Nope:\n    def area(self: Nope) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
            "impl target 'Nope' is not a known struct type",
        ),
        // a trait cannot implement another trait
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\ntrait Other:\n    def go(self: Other)\n\nimpl Shape for Other:\n    def area(self: Other) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
            "a trait cannot implement another trait (`impl Shape for Other`)",
        ),
        // an enum cannot implement a trait
        (
            "enum E:\n    A\n\ntrait Shape:\n    def area(self: Shape) -> float\n\nimpl Shape for E:\n    def area(self: E) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
            "only a struct can implement a trait: 'E' is an enum",
        ),
    ];
    for (src, needle) in cases {
        assert_type_error(src, needle);
    }

    // methods inside an impl block are written with their bare name — a parse
    // error that names the block
    let (msg, stage) = expect_error(
        "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def Circle.area(self: Circle) -> float:\n        return 1.0\n\ndef main() -> int:\n    return 0\n",
    );
    assert_eq!(stage, "parse", "{msg}");
    assert!(msg.contains("a method inside `impl Shape for Circle:` is written with its bare name"), "{msg}");
}

// =====================================================================
// Named diagnostics: trait values, dispatch and constraints
// =====================================================================

#[test]
fn trait_value_and_constraint_errors_are_named() {
    let cases: &[(&str, &str)] = &[
        // concrete -> trait without an impl
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\ndef main() -> int:\n    s: Shape = Circle(r=1.0)\n    return 0\n",
            "cannot initialize 's: Shape' with an expression of type Circle; type Circle does not implement trait 'Shape' (add `impl Shape for Circle:`)",
        ),
        // a generic under `where T: Trait` instantiated with a non-implementing type
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\ndef show[T](x: T) -> float where T: Shape:\n    return x.area()\n\ndef main() -> int:\n    print(show(Circle(r=1.0)))\n    return 0\n",
            "constraint `T: Shape` of 'show' is not satisfied by Circle: type Circle does not implement trait 'Shape' (add `impl Shape for Circle:`)",
        ),
        // ... and a scalar cannot implement a trait at all
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\ndef show[T](x: T) -> float where T: Shape:\n    return 1.0\n\ndef main() -> int:\n    print(show(\"x\"))\n    return 0\n",
            "constraint `T: Shape` of 'show' is not satisfied by string: string cannot implement trait 'Shape': only a struct can implement a trait",
        ),
        // a trait value is not a different trait
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\ntrait Named:\n    def label(self: Named) -> string\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n\ndef main() -> int:\n    s: Shape = Circle(r=1.0)\n    n: Named = s\n    return 0\n",
            "'Shape' is a different trait, and a trait value only satisfies its own trait ('Named')",
        ),
        // calling a method the trait does not declare
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n\ndef main() -> int:\n    s: Shape = Circle(r=1.0)\n    print(s.nope())\n    return 0\n",
            "trait 'Shape' has no method 'nope' (declared methods: 'area'); a trait value is opaque",
        ),
        // field access on a trait value is opaque
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n\ndef main() -> int:\n    s: Shape = Circle(r=1.0)\n    print(s.r)\n    return 0\n",
            "cannot access field 'r' on trait value Shape: a trait value is opaque",
        ),
        // a trait is not constructible
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\ndef main() -> int:\n    s = Shape()\n    return 0\n",
            "cannot construct trait 'Shape': a trait value comes from a concrete struct that implements it",
        ),
        // ... and a trait name is not a value
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\ndef main() -> int:\n    x = Shape\n    return 0\n",
            "'Shape' is a trait, not a value",
        ),
        // there is no downcast from a trait value to a concrete struct
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n\ndef take(c: Circle) -> float:\n    return c.r\n\ndef main() -> int:\n    s: Shape = Circle(r=1.0)\n    print(take(s))\n    return 0\n",
            "a trait value of type Shape cannot become Circle: there is no downcast",
        ),
        // wrong argument count on a trait method
        (
            "trait A:\n    def f(self: A) -> int\n\nstruct S:\n    x: int\n\nimpl A for S:\n    def f(self: S) -> int:\n        return self.x\n\ndef main() -> int:\n    s: A = S(x=1)\n    print(s.f(1))\n    return 0\n",
            "method 'f' of trait 'A' expects 0 argument(s), found 1",
        ),
        // wrong argument type on a trait method
        (
            "trait A:\n    def f(self: A, k: int) -> int\n\nstruct S:\n    x: int\n\nimpl A for S:\n    def f(self: S, k: int) -> int:\n        return self.x + k\n\ndef main() -> int:\n    s: A = S(x=1)\n    print(s.f(\"x\"))\n    return 0\n",
            "argument 1 of 'A.f' must be int, found string",
        ),
        // a concrete struct handed to a trait parameter without an impl
        (
            "trait Shape:\n    def area(self: Shape) -> float\n\nstruct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n\ndef show(s: Shape) -> float:\n    return s.area()\n\ndef main() -> int:\n    print(show(3))\n    return 0\n",
            "argument 1 of 'show' must be Shape, found int",
        ),
        // `with` needs a concrete `close` method, not a trait value
        (
            "trait A:\n    def f(self: A) -> int\n\nstruct S:\n    x: int\n\nimpl A for S:\n    def f(self: S) -> int:\n        return self.x\n\ndef main() -> int:\n    a: A = S(x=1)\n    with a as h:\n        print(h.f())\n    return 0\n",
            "a `with` resource cannot be a trait value (A): the release calls a concrete `close` method",
        ),
    ];
    for (src, needle) in cases {
        assert_type_error(src, needle);
    }

    // an unknown `where` constraint is still named (the parser defers the name
    // check to the checker now that a trait is a valid constraint)
    assert_type_error(
        "def m[T](a: T) -> int where T: Bogus:\n    return 1\n\ndef main() -> int:\n    return 0\n",
        "unknown constraint 'Bogus' in a `where` clause (supported: Eq, Ord, Add, Sub, Mul, Div, Mod, Neg, Print, or a declared trait)",
    );
}

// =====================================================================
// Stage-2 selfhost parser refuses the new syntax BY NAME
// =====================================================================

/// The Aoxn-written compiler (stage 2) has no trait layer. Its parser refuses
/// `trait` declarations, `impl` blocks and a `where T: <trait>` constraint BY
/// NAME — never by silently reading them as something else — while the Rust
/// compiler accepts the very same sources.
///
/// `trait` and `impl` are keywords in the Rust lexer and plain identifiers in
/// the stage-2 lexer, so the stage-2 parser has to name them; the `where`
/// refusal is the existing by-name refusal, pinned here for the trait form.
#[test]
fn stage2_selfhost_parser_refuses_traits_and_impls_by_name() {
    let Some(clang) = aoxn::find_clang() else {
        assert!(std::env::var_os("AOXN_TEST_REQUIRE_CLANG").is_none(), "clang required");
        eprintln!("skipping: clang unavailable");
        return;
    };
    let root = root();
    let dir = scratch_dir("stage2");
    fs::create_dir_all(dir.join("cache")).unwrap();
    let mut paths = vec![clang.parent().unwrap().to_path_buf()];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let env_path = std::env::join_paths(paths).unwrap();

    // stage 1: the Aoxn-written compiler, built by the Rust compiler
    let stage1 = dir.join(format!("stage1{EXE}"));
    let cli_src = root.join("selfhost").join("cli.ax");
    aoxn::build_paths_exe(&[cli_src.display().to_string()], &stage1, true)
        .expect("Rust-build the selfhost CLI");
    // stage 2: produced by stage 1 itself
    let stage2_name = format!("stage2{EXE}");
    let out = Command::new(&stage1)
        .current_dir(&dir)
        .env("PATH", &env_path)
        .env("AOXN_STDLIB", root.join("stdlib"))
        .env("AOXN_CACHE_DIR", dir.join("cache"))
        .env("AOXN_CLANG", &clang)
        .args(["build", &cli_src.display().to_string(), "-o", &stage2_name])
        .output()
        .expect("run stage1 build");
    assert!(
        out.status.success(),
        "stage2 build failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stage2 = dir.join(&stage2_name);
    assert!(stage2.exists(), "selfhost build must produce a second CLI");

    // Every source is a complete, valid program for the Rust compiler.
    let cases: &[(&str, &str, &str)] = &[
        (
            "trait_decl.ax",
            "trait Shape:\n    def area(self: Shape) -> float\n\ndef main() -> int:\n    return 0\n",
            "`trait` declarations are not supported by the self-hosted compiler",
        ),
        (
            // `impl` comes BEFORE the trait so stage 2 (which stops at the
            // first error) reaches the impl refusal, not the trait refusal.
            // Declaration order does not matter to the Rust compiler.
            "impl_block.ax",
            "struct Circle:\n    r: float\n\nimpl Shape for Circle:\n    def area(self: Circle) -> float:\n        return 1.0\n\ntrait Shape:\n    def area(self: Shape) -> float\n\ndef main() -> int:\n    return 0\n",
            "`impl` blocks are not supported by the self-hosted compiler",
        ),
        (
            // the generic is declared before the trait so the `where` refusal
            // is the FIRST error stage 2 reaches.
            "where_trait.ax",
            "def show[T](x: T) -> float where T: Shape:\n    return 1.0\n\ntrait Shape:\n    def area(self: Shape) -> float\n\ndef main() -> int:\n    return 0\n",
            "`where` constraints are not supported by the self-hosted compiler",
        ),
    ];
    for (name, src, needle) in cases {
        fs::write(dir.join(name), src).unwrap();
        let out = Command::new(&stage2)
            .current_dir(&dir)
            .env("PATH", &env_path)
            .env("AOXN_STDLIB", root.join("stdlib"))
            .env("AOXN_CACHE_DIR", dir.join("cache"))
            .env("AOXN_CLANG", &clang)
            .args(["check", name])
            .output()
            .expect("run stage2 check");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.code(), Some(1), "stage2 check {name} should fail: {text}");
        assert!(text.contains(needle), "stage2 check {name}: expected {needle:?} in: {text}");
        assert!(!text.contains("Generated by the Aoxn C backend"), "stage2 check {name} must not emit C");

        // ... and the Rust compiler accepts the same source.
        let out = Command::new(env!("CARGO_BIN_EXE_aoxn"))
            .current_dir(&dir)
            .env("PATH", &env_path)
            .env("AOXN_STDLIB", root.join("stdlib"))
            .env("AOXN_CACHE_DIR", dir.join("cache"))
            .env("AOXN_CLANG", &clang)
            .args(["check", name])
            .output()
            .expect("run Rust check");
        assert_eq!(
            out.status.code(),
            Some(0),
            "Rust check {name} should accept the source: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
