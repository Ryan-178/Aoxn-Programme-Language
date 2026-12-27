//! Runtime reflection (unreleased, language-gaps A4).
//!
//! End-to-end tests for the reflection layer: `type_of` and the metadata
//! queries, value-level dynamic struct field access, the boxed
//! `ReflectValue` traversal (a generic JSON serializer written entirely in
//! Aoxn), the named compile-time diagnostics, the catchable runtime-error
//! channel, the "no reflection -> byte-identical C" gate, and the stage-2
//! selfhost parser's by-name refusal boundary.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };
static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// strip the common leading indentation (and leading blank lines), the same
/// helper tests/pipeline.rs uses so embedded programs can stay indented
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

fn scratch_dir(tag: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::SeqCst) + std::process::id() as usize;
    let dir = std::env::temp_dir().join("Aoxn-reflection-tests").join(format!("{tag}-{id}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// compile a source to a native exe through the in-process pipeline and run
/// it, answering (exit code, stdout, stderr). The exe lives in a private
/// scratch dir so parallel tests never touch each other's artifacts.
fn run_status(src: &str) -> (Option<i32>, String, String) {
    let src = dedent(src);
    let dir = scratch_dir("run");
    let exe = dir.join(format!("prog{EXE}"));
    match aoxn::build_exe(&src, &exe, true) {
        Ok(()) => {}
        Err(diags) => panic!("compilation failed: {diags:?}\nsource:\n{src}"),
    }
    let out = Command::new(&exe).output().expect("failed to run compiled program");
    let _ = std::fs::remove_dir_all(&dir);
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn build_and_run(src: &str) -> String {
    let (code, stdout, stderr) = run_status(src);
    assert_eq!(code, Some(0), "program exited with {code:?}; stdout: {stdout:?}; stderr: {stderr:?}");
    stdout
}

/// every diagnostic message, newline-joined (compile must fail)
fn expect_compile_error(src: &str) -> String {
    let src = dedent(src);
    match aoxn::compile_to_c(&src, true) {
        Ok(c) => panic!("expected a compile error, but compilation succeeded; C:\n{c}"),
        Err(diags) => diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("\n"),
    }
}

// ===========================================================================
// 1. type_of + metadata queries over every value kind
// ===========================================================================

/// `type_of(x)` answers a runtime `TypeInfo` for every value kind — scalar,
/// string, struct, enum, array, tuple, dict, set, nullable, `Any`, a
/// function pointer and the reflection handles themselves — and the metadata
/// queries read back name / kind / size / arity. `type_size` is the C
/// representation's size, so each case is checked against the language's own
/// `sizeof(T)`. A TypeInfo is an ordinary runtime value: it rides variables,
/// function parameters, conditional expressions and `==`/`!=`, and generic
/// functions instantiate per type and query at run time.
#[test]
fn type_of_names_every_value_kind_and_reports_sizes() {
    let out = build_and_run(
        r#"
        struct Point:
            x: int
            y: int

        enum Shape:
            Circle(r: float)
            Rect(w: float, h: float)
            Point

        def add(a: int, b: int) -> int:
            return a + b

        def noop():
            pass

        def describe(t: TypeInfo) -> string:
            return type_name(t) + ":" + type_kind(t)

        def kind_of[T](v: T) -> string:
            return type_name(type_of(v)) + ":" + type_kind(type_of(v))

        def main() -> int:
            i = 7
            j = 8
            f = 2.5
            b = True
            s = "hi"
            p = Point(x=1, y=2)
            c = Shape.Circle(1.5)
            arr = [1, 2, 3]
            tup = (1, "a")
            d: dict[int] = {"a": 1}
            st = {1, 2}
            n: int | None = 5
            a: Any = any_wrap(3)
            ti = type_of(i)
            print(type_name(type_of(i)), type_kind(type_of(i)), type_size(type_of(i)))
            print(type_name(type_of(f)), type_kind(type_of(f)), type_size(type_of(f)))
            print(type_name(type_of(b)), type_kind(type_of(b)), type_size(type_of(b)))
            print(type_name(type_of(s)), type_kind(type_of(s)), type_size(type_of(s)))
            print(type_name(type_of(p)), type_kind(type_of(p)), type_size(type_of(p)) == sizeof(Point))
            print(type_name(type_of(c)), type_kind(type_of(c)), type_size(type_of(c)))
            print(type_name(type_of(arr)), type_kind(type_of(arr)), array_len(type_of(arr)), type_size(type_of(arr)) == sizeof([int; 3]))
            print(type_name(type_of(tup)), type_kind(type_of(tup)), tuple_len(type_of(tup)), type_size(type_of(tup)) == sizeof((int, string)))
            print(type_name(type_of(d)), type_kind(type_of(d)))
            print(type_name(type_of(st)), type_kind(type_of(st)))
            print(type_name(type_of(n)), type_kind(type_of(n)), type_size(type_of(n)) == sizeof(int | None))
            print(type_name(type_of(a)), type_kind(type_of(a)), type_size(type_of(a)))
            print(type_name(type_of(ti)), type_kind(type_of(ti)), type_size(type_of(ti)) == sizeof(TypeInfo))
            print(type_name(type_of(reflect(i))), type_kind(type_of(reflect(i))), type_size(type_of(reflect(i))) == 8)
            print(describe(type_of(p)), describe(type_of(c)), describe(type_of(f)))
            print(kind_of(i), kind_of(p), kind_of(c), kind_of(arr), kind_of(ti), kind_of(reflect(i)), kind_of(Shape.Point()))
            print(type_name(type_of(add)), type_kind(type_of(add)), fn_param_count(type_of(add)), type_name(fn_param_type(type_of(add), 0)), type_name(fn_param_type(type_of(add), 1)), type_name(fn_ret_type(type_of(add))))
            print(fn_param_count(type_of(noop)), type_name(fn_ret_type(type_of(noop))), type_size(fn_ret_type(type_of(noop))))
            flag = True
            t2 = type_of(p) if flag else type_of(c)
            print(describe(t2), field_count(t2), variant_count(t2))
            flag = False
            t3 = type_of(p) if flag else type_of(c)
            print(describe(t3), field_count(t3), variant_count(t3))
            print(type_of(i) == type_of(j), type_of(i) == type_of(f), type_of(i) != type_of(f), type_of(p) == type_of(Point(x=5, y=6)))
            print(type_name(elem_type(type_of(arr))), array_len(type_of(arr)), type_name(tuple_type(type_of(tup), 1)), type_name(elem_type(type_of(d))), type_name(elem_type(type_of(n))))
            return 0
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "int int 8\n",
            "float float 8\n",
            "bool bool 4\n",
            "string string 8\n",
            "Point struct true\n",
            "Shape enum 8\n",
            "[int; 3] array 3 true\n",
            "(int, string) tuple 2 true\n",
            "dict[int] dict\n",
            "set[int] set\n",
            "int | None nullable true\n",
            "Any any 8\n",
            "TypeInfo typeinfo true\n",
            "ReflectValue reflectvalue true\n",
            "Point:struct Shape:enum float:float\n",
            "int:int Point:struct Shape:enum [int; 3]:array TypeInfo:typeinfo ReflectValue:reflectvalue Shape:enum\n",
            "fn(int, int) -> int fn 2 int int int\n",
            "0 void 0\n",
            "Point:struct 2 0\n",
            "Shape:enum 0 3\n",
            "true false true true\n",
            "int 3 string int int\n",
        )
    );
}

// ===========================================================================
// 2. closures and function signatures (C2 merged from gaps-next)
// ===========================================================================

/// Closures/lambdas (language-gaps C2, merged from `gaps-next`) are callable
/// values with a `closure(...) -> ...` type. Reflection describes them like
/// function types for signature metadata (`fn_param_count` /
/// `fn_param_type` / `fn_ret_type`), names the type `closure(int) -> int`,
/// and `reflect` boxes the two-word closure value. A non-capturing `lambda`
/// in a `fn` context is still an ordinary function pointer (`fn` kind).
#[test]
fn reflection_describes_closure_values_and_function_signatures() {
    let out = build_and_run(
        r#"
        def main() -> int:
            k = 10
            add_k: closure(int) -> int = lambda x: x + k
            t = type_of(add_k)
            print(type_name(t), type_kind(t), type_size(t) == sizeof(closure(int) -> int))
            print(fn_param_count(t), type_name(fn_param_type(t, 0)), type_name(fn_ret_type(t)))
            rv = reflect(add_k)
            print(reflect_kind(rv), type_name(reflect_type(rv)))
            print(add_k(5))
            raw: fn(int) -> int = lambda x: x * 3
            rt = type_of(raw)
            print(type_name(rt), type_kind(rt), fn_param_count(rt), type_name(fn_ret_type(rt)), type_size(rt))
            return 0
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "closure(int) -> int closure true\n",
            "1 int int\n",
            "closure closure(int) -> int\n",
            "15\n",
            "fn(int) -> int fn 1 int 8\n",
        )
    );
}

// ===========================================================================
// 3. struct field metadata + dynamic field access
// ===========================================================================

/// `field_count` / `field_name` / `field_kind` / `field_type` / `field_index`
/// describe a struct, and `has_field` / `get_field_*` / `set_field_*` access
/// fields BY A RUNTIME NAME with the declared scalar type checked at run
/// time. The tests walk a struct's fields in a loop, mutate scalars, nested
/// structs, array elements and through a `ref` parameter, and read through a
/// narrowed nullable. `get_field_*` accepts any struct expression (a
/// temporary or a call result included); `set_field_*` requires an lvalue so
/// the write reaches the caller's value.
#[test]
fn struct_metadata_and_dynamic_field_access() {
    let out = build_and_run(
        r#"
        struct Point:
            x: int
            y: int

        struct Bag:
            count: int
            ratio: float
            flag: bool
            word: string
            pt: Point

        def sum_over_fields(p: Point) -> int:
            total = 0
            i = 0
            t = type_of(p)
            while i < field_count(t):
                name = field_name(t, i)
                kind = field_kind(t, i)
                if kind == "int":
                    total = total + get_field_int(p, name)
                i = i + 1
            return total

        def bump(p: ref Point):
            set_field_int(p, "x", get_field_int(p, "x") + 10)

        def make_point() -> Point:
            return Point(x=21, y=22)

        def main() -> int:
            p = Point(x=1, y=2)
            t = type_of(p)
            print(field_count(t), field_name(t, 0), field_kind(t, 0), type_name(field_type(t, 0)))
            print(field_count(t), field_name(t, 1), field_kind(t, 1), type_name(field_type(t, 1)))
            print(field_index(t, "y"), field_index(t, "x"), field_index(t, "zzz"))
            print(has_field(p, "x"), has_field(p, "zzz"))
            print(get_field_int(p, "x"), get_field_int(p, "y"), get_field_int(make_point(), "y"))
            bag = Bag(count=9, ratio=0.5, flag=True, word="w", pt=p)
            bt = type_of(bag)
            print(field_count(bt), field_name(bt, 4), field_kind(bt, 4), type_name(field_type(bt, 4)))
            print(get_field_int(bag, "count"), get_field_float(bag, "ratio"), get_field_bool(bag, "flag"), get_field_str(bag, "word"))
            print(get_field_int(bag.pt, "x"), get_field_int(bag.pt, "y"))
            set_field_int(bag, "count", 10)
            set_field_float(bag, "ratio", 1.25)
            set_field_bool(bag, "flag", False)
            set_field_str(bag, "word", "zz")
            print("mut:", bag.count, bag.ratio, bag.flag, bag.word)
            set_field_int(bag.pt, "y", 80)
            print("nested:", bag.pt.x, bag.pt.y)
            pts = [Point(x=1, y=2), Point(x=3, y=4)]
            set_field_int(pts[1], "x", 30)
            print("elem:", pts[0].x, pts[1].x, pts[1].y, get_field_int(pts[1], "x"))
            bump(ref p)
            print("ref:", p.x, p.y)
            print("sum:", sum_over_fields(Point(x=4, y=5)))
            names = ""
            i = 0
            while i < field_count(t):
                if i > 0:
                    names = names + ","
                names = names + field_name(t, i)
                i = i + 1
            print("walk:", names)
            n: Point | None = Point(x=4, y=5)
            if n is not None:
                print("narrowed:", get_field_int(n, "x"), get_field_int(n, "y"), has_field(n, "y"))
            return 0
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "2 x int int\n",
            "2 y int int\n",
            "1 0 -1\n",
            "true false\n",
            "1 2 22\n",
            "5 pt struct Point\n",
            "9 0.500000 true w\n",
            "1 2\n",
            "mut: 10 1.250000 false zz\n",
            "nested: 1 80\n",
            "elem: 1 30 4 30\n",
            "ref: 11 2\n",
            "sum: 9\n",
            "walk: x,y\n",
            "narrowed: 4 5 true\n",
        )
    );
}

// ===========================================================================
// 4. enum variant metadata (including a recursive enum)
// ===========================================================================

/// An enum's `TypeInfo` describes every variant in declaration order: name,
/// arity and each payload field's name / kind / type descriptor. A recursive
/// enum (`Tree` holding `Tree`s) registers without looping because the value
/// is a heap handle and the registry remembers ids before recursing.
#[test]
fn enum_metadata_exposes_variants_and_recursive_payloads() {
    let out = build_and_run(
        r#"
        enum Shape:
            Circle(r: float)
            Rect(w: float, h: float)
            Origin

        enum Tree:
            Leaf(v: int)
            Node(l: Tree, r: Tree)

        def main() -> int:
            c = Shape.Circle(1.5)
            t = type_of(c)
            print(variant_count(t), variant_name(t, 0), variant_arity(t, 0), variant_field_name(t, 0, 0), variant_field_kind(t, 0, 0), type_name(variant_field_type(t, 0, 0)))
            print(variant_name(t, 1), variant_arity(t, 1), variant_field_name(t, 1, 0), variant_field_kind(t, 1, 0), variant_field_name(t, 1, 1), variant_field_kind(t, 1, 1))
            print(variant_name(t, 2), variant_arity(t, 2))
            print(variant_index(t, "Rect"), variant_index(t, "Origin"), variant_index(t, "Nope"))
            print(field_count(t), field_index(t, "r"))
            tt = type_of(Tree.Leaf(7))
            print(type_name(tt), variant_count(tt), variant_name(tt, 0), variant_arity(tt, 0), type_name(variant_field_type(tt, 0, 0)))
            print(variant_name(tt, 1), variant_arity(tt, 1), variant_field_name(tt, 1, 0), variant_field_name(tt, 1, 1), type_name(variant_field_type(tt, 1, 0)), type_name(variant_field_type(tt, 1, 1)))
            print(variant_index(tt, "Node"))
            return 0
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "3 Circle 1 r float float\n",
            "Rect 2 w float h float\n",
            "Origin 0\n",
            "1 2 -1\n",
            "0 -1\n",
            "Tree 2 Leaf 1 int\n",
            "Node 2 l r Tree Tree\n",
            "1\n",
        )
    );
}

// ===========================================================================
// 5. ReflectValue: generic serialization by walking runtime metadata
// ===========================================================================

/// The payoff: ONE generic serializer (`json[T]`) plus ONE recursive walker
/// (`to_json_text(rv: ReflectValue)`) cover int / float / bool / string /
/// fixed arrays / tuples / structs / enums / nullables — with no per-type
/// dump code. Every branch is chosen from the runtime descriptor
/// (`type_kind`, `field_count`, `field_name`, `array_len`, `variant_arity`,
/// `reflect_variant_index`), and the values are read through `reflect_*`.
#[test]
fn reflect_value_generic_json_serializer() {
    let out = build_and_run(
        r#"
        struct Point:
            x: int
            y: int

        struct Person:
            name: string
            age: int
            home: Point
            tags: [string; 2]
            score: float
            active: bool
            nick: string | None

        enum Shape:
            Circle(r: float)
            Rect(w: float, h: float)
            Origin

        def to_json_text(rv: ReflectValue) -> string:
            t = reflect_type(rv)
            k = type_kind(t)
            if k == "int":
                return str(reflect_int(rv))
            if k == "float":
                return str(reflect_float(rv))
            if k == "bool":
                if reflect_bool(rv):
                    return "true"
                return "false"
            if k == "string":
                return "\"" + reflect_str(rv) + "\""
            if k == "array":
                out = "["
                i = 0
                n = array_len(t)
                while i < n:
                    if i > 0:
                        out = out + ","
                    out = out + to_json_text(reflect_elem(rv, i))
                    i = i + 1
                return out + "]"
            if k == "tuple":
                out = "["
                i = 0
                n = tuple_len(t)
                while i < n:
                    if i > 0:
                        out = out + ","
                    out = out + to_json_text(reflect_elem(rv, i))
                    i = i + 1
                return out + "]"
            if k == "struct":
                out = "{"
                i = 0
                n = field_count(t)
                while i < n:
                    if i > 0:
                        out = out + ","
                    out = out + "\"" + field_name(t, i) + "\":"
                    out = out + to_json_text(reflect_field(rv, field_name(t, i)))
                    i = i + 1
                return out + "}"
            if k == "enum":
                out = "{\"variant\":\"" + reflect_variant_name(rv) + "\",\"args\":["
                i = 0
                n = variant_arity(t, reflect_variant_index(rv))
                while i < n:
                    if i > 0:
                        out = out + ","
                    out = out + to_json_text(reflect_variant_field(rv, i))
                    i = i + 1
                return out + "]}"
            if k == "nullable":
                if reflect_is_none(rv):
                    return "null"
                return to_json_text(reflect_unwrap(rv))
            return "?"

        def json[T](v: T) -> string:
            return to_json_text(reflect(v))

        def field_list[T](v: T) -> string:
            t = type_of(v)
            out = ""
            i = 0
            while i < field_count(t):
                if i > 0:
                    out = out + ","
                out = out + field_name(t, i)
                i = i + 1
            return out

        def main() -> int:
            p = Point(x=1, y=2)
            print(json(p))
            person = Person(name="Ada", age=36, home=p, tags=["a", "b"], score=1.5, active=True, nick=None)
            print(json(person))
            person2 = Person(name="Bo", age=7, home=Point(x=3, y=4), tags=["x", "y"], score=2.25, active=False, nick="bob")
            print(json(person2))
            print(json(Shape.Circle(1.5)))
            print(json(Shape.Rect(2.0, 3.0)))
            print(json(Shape.Origin()))
            print(json([1, 2, 3]))
            print(json((7, "t")))
            print(json(42))
            print(json("hi"))
            print(json(True))
            absent: int | None = None
            print(json(absent))
            present: int | None = 7
            print(json(present))
            print(json([Point(x=1, y=2), Point(x=3, y=4)]))
            xs: [int | None; 2] = [None, 7]
            print(json(xs))
            print(field_list(p), field_list(person))
            return 0
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "{\"x\":1,\"y\":2}\n",
            "{\"name\":\"Ada\",\"age\":36,\"home\":{\"x\":1,\"y\":2},\"tags\":[\"a\",\"b\"],\"score\":1.500000,\"active\":true,\"nick\":null}\n",
            "{\"name\":\"Bo\",\"age\":7,\"home\":{\"x\":3,\"y\":4},\"tags\":[\"x\",\"y\"],\"score\":2.250000,\"active\":false,\"nick\":\"bob\"}\n",
            "{\"variant\":\"Circle\",\"args\":[1.500000]}\n",
            "{\"variant\":\"Rect\",\"args\":[2.000000,3.000000]}\n",
            "{\"variant\":\"Origin\",\"args\":[]}\n",
            "[1,2,3]\n",
            "[7,\"t\"]\n",
            "42\n",
            "\"hi\"\n",
            "true\n",
            "null\n",
            "7\n",
            "[{\"x\":1,\"y\":2},{\"x\":3,\"y\":4}]\n",
            "[null,7]\n",
            "x,y name,age,home,tags,score,active,nick\n",
        )
    );
}

// ===========================================================================
// 6. ReflectValue: copies, mutations, nullables, enums, opaque handles
// ===========================================================================

/// A `ReflectValue` is a heap box holding a COPY of the value (for a struct,
/// mutating the original afterwards does not change the box); for heap-handle
/// kinds (enum) it carries the handle, so `reflect_set_field` through the box
/// is seen by every copy of that handle — the language's normal handle rule.
/// `reflect_set_field` checks the new value's descriptor against the field's
/// and catches a mismatch; a nullable box is tested with `reflect_is_none`
/// and opened with `reflect_unwrap`; dict / set / Any boxes describe their
/// kind but have no dynamic traversal (a named runtime error).
#[test]
fn reflect_value_mutations_nullables_and_opaque_handles() {
    let out = build_and_run(
        r#"
        struct Point:
            x: int
            y: int

        enum Colour:
            Red
            Rgb(r: int, g: int, b: int)

        def main() -> int:
            p = Point(x=1, y=2)
            rv = reflect(p)
            print(reflect_kind(rv), type_name(reflect_type(rv)), reflect_has_field(rv, "x"), reflect_has_field(rv, "zzz"))
            print(reflect_int(reflect_field(rv, "x")), reflect_int(reflect_field(rv, "y")))
            set_field_int(p, "x", 5)
            print("copy:", reflect_int(reflect_field(rv, "x")), p.x)
            rv2 = reflect(p)
            reflect_set_field(rv2, "x", reflect(50))
            reflect_set_field(rv2, "y", reflect(60))
            print("box:", reflect_int(reflect_field(rv2, "x")), reflect_int(reflect_field(rv2, "y")), p.x, p.y)
            set_field_int(p, "y", 7)
            print("independent:", reflect_int(reflect_field(rv2, "y")), p.y)
            absent: int | None = None
            print("none:", reflect_is_none(reflect(absent)))
            present: int | None = 42
            rv4 = reflect(present)
            print("some:", reflect_is_none(rv4), reflect_int(reflect_unwrap(rv4)))
            c = Colour.Rgb(1, 2, 3)
            rc = reflect(c)
            print("enum:", reflect_variant_index(rc), reflect_variant_name(rc), reflect_has_field(rc, "g"), reflect_has_field(rc, "a"))
            print("enum-fields:", reflect_int(reflect_field(rc, "g")), reflect_int(reflect_variant_field(rc, 2)))
            reflect_set_field(rc, "g", reflect(20))
            print("enum-set:", reflect_int(reflect_field(rc, "g")), reflect_int(reflect_field(reflect(c), "g")))
            print("red:", reflect_variant_name(reflect(Colour.Red())), reflect_variant_index(reflect(Colour.Red())))
            arr = [10, 20, 30]
            ra = reflect(arr)
            print("arr:", reflect_len(ra), reflect_int(reflect_elem(ra, 2)))
            pair = (1, "z")
            rp = reflect(pair)
            print("tuple:", reflect_len(rp), reflect_int(reflect_elem(rp, 0)), reflect_str(reflect_elem(rp, 1)))
            d: dict[int] = {"a": 1}
            st = {1}
            a: Any = any_wrap(1)
            print("opaque:", reflect_kind(reflect(d)), reflect_kind(reflect(st)), reflect_kind(reflect(a)))
            s = "hey"
            rs = reflect(s)
            print("string:", reflect_kind(rs), reflect_len(rs), reflect_str(rs))
            return 0
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "struct Point true false\n",
            "1 2\n",
            "copy: 1 5\n",
            "box: 50 60 5 2\n",
            "independent: 60 7\n",
            "none: true\n",
            "some: false 42\n",
            "enum: 1 Rgb true false\n",
            "enum-fields: 2 3\n",
            "enum-set: 20 20\n",
            "red: Red 0\n",
            "arr: 3 30\n",
            "tuple: 2 1 z\n",
            "opaque: dict set any\n",
            "string: string 3 hey\n",
        )
    );
}

// ===========================================================================
// 7. runtime errors: catchable, first-error-wins, uncaught exits 1
// ===========================================================================

/// What only run time can judge — a field name that does not exist, an
/// index/variant that is out of range, a value whose runtime kind does not
/// match the accessor — raises through the ordinary error slot. A `try` /
/// `except as e` catches it and sees a message naming the failure; a fallible
/// helper propagates it to its caller's handler; the FIRST error in an
/// expression is kept (later fallback reads do not overwrite it); and when
/// nothing catches it the main wrapper reports it and exits 1.
#[test]
fn reflection_runtime_errors_are_catchable_and_first_error_wins() {
    let out = build_and_run(
        r#"
        struct Point:
            x: int
            y: int

        struct Named:
            name: string

        enum Shape:
            Circle(r: float)
            Origin

        def fail_get(p: Point) -> int:
            return get_field_int(p, "zzz")

        def main() -> int:
            p = Point(x=1, y=2)
            try:
                v = get_field_int(p, "zzz")
                print("unexpected", v)
            except as e:
                print("no-field:", e)
            try:
                sv = get_field_str(p, "x")
                print("unexpected", sv)
            except as e:
                print("wrong-kind:", e)
            try:
                name = field_name(type_of(p), 5)
                print("unexpected", name)
            except as e:
                print("field-range:", e)
            try:
                vn = variant_name(type_of(p), 0)
                print("unexpected", vn)
            except as e:
                print("variant-range:", e)
            try:
                t = elem_type(type_of(p))
                print("unexpected", type_name(t))
            except as e:
                print("elem-kind:", e)
            try:
                t = tuple_type(type_of(p), 0)
                print("unexpected", type_name(t))
            except as e:
                print("tuple-kind:", e)
            try:
                t = fn_param_type(type_of(p), 0)
                print("unexpected", type_name(t))
            except as e:
                print("fn-kind:", e)
            try:
                v = reflect_int(reflect("s"))
                print("unexpected", v)
            except as e:
                print("rv-int:", e)
            try:
                v = fail_get(p)
                print("unexpected", v)
            except as e:
                print("propagated:", e)
            try:
                rv = reflect(p)
                x = reflect_field(rv, "nope")
                y = reflect_int(x)
                print("unexpected", y)
            except as e:
                print("first-error:", e)
            try:
                rv = reflect([1, 2])
                v = reflect_int(reflect_elem(rv, 2))
                print("unexpected", v)
            except as e:
                print("first-error-elem:", e)
            maybe: int | None = None
            rvn = reflect(maybe)
            print("is-none:", reflect_is_none(rvn))
            try:
                u = reflect_unwrap(reflect(maybe))
                print("unexpected", reflect_int(u))
            except as e:
                print("unwrap:", e)
            try:
                b = reflect_is_none(reflect(5))
                print("unexpected", b)
            except as e:
                print("none-kind:", e)
            try:
                set_field_int(p, "zzz", 5)
                print("unexpected")
            except as e:
                print("set-name:", e)
            nm = Named(name="a")
            try:
                set_field_int(nm, "name", 5)
                print("unexpected")
            except as e:
                print("set-kind:", e)
            try:
                r = reflect(p)
                reflect_set_field(r, "x", reflect("oops"))
                print("unexpected")
            except as e:
                print("rv-set-type:", e)
            try:
                name = reflect_variant_name(reflect(p))
                print("unexpected", name)
            except as e:
                print("rv-vname-kind:", e)
            try:
                v = reflect_len(reflect(5))
                print("unexpected", v)
            except as e:
                print("rv-len-kind:", e)
            try:
                d: dict[int] = {"a": 1}
                v = reflect_int(reflect(d))
                print("unexpected", v)
            except as e:
                print("rv-int-kind:", e)
            try:
                a: Any = any_wrap(5)
                v = reflect_int(reflect_field(reflect(a), "x"))
                print("unexpected", v)
            except as e:
                print("rv-field-kind:", e)
            print("still alive")
            return 0
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "no-field: reflection: no field 'zzz' on type Point\n",
            "wrong-kind: reflection: get_field_str requires a field of kind 'string', found 'int'\n",
            "field-range: reflection: field index 5 is out of range for type Point\n",
            "variant-range: reflection: variant index 0 is out of range for type Point\n",
            "elem-kind: reflection: elem_type requires an array, dict, set or nullable, found kind 'struct'\n",
            "tuple-kind: reflection: tuple_type requires a tuple, found kind 'struct'\n",
            "fn-kind: reflection: fn_param_type requires a function type, found kind 'struct'\n",
            "rv-int: reflection: reflect_int requires an int value, found kind 'string'\n",
            "propagated: reflection: no field 'zzz' on type Point\n",
            "first-error: reflection: no field 'nope' on type Point\n",
            "first-error-elem: reflection: array element index 2 is out of range for type [int; 2]\n",
            "is-none: true\n",
            "unwrap: reflection: unwrap of None\n",
            "none-kind: reflection: reflect_is_none requires a nullable, found kind 'int'\n",
            "set-name: reflection: no field 'zzz' on type Point\n",
            "set-kind: reflection: set_field_int requires a field of kind 'int', found 'string'\n",
            "rv-set-type: reflection: reflect_set_field value has a different type than the field\n",
            "rv-vname-kind: reflection: reflect_variant_name requires an enum, found kind 'struct'\n",
            "rv-len-kind: reflection: reflect_len requires an array, tuple or string, found kind 'int'\n",
            "rv-int-kind: reflection: reflect_int requires an int value, found kind 'dict'\n",
            "rv-field-kind: reflection: reflect_field requires a struct or enum, found kind 'any'\n",
            "still alive\n",
        )
    );

    // uncaught: one report on stdout, exit code 1, and no later statement runs
    let (code, stdout, stderr) = run_status(
        r#"
        struct Point:
            x: int

        def main() -> int:
            p = Point(x=1)
            x = get_field_int(p, "zzz")
            print("after")
            return 0
        "#,
    );
    assert_eq!(code, Some(1), "uncaught reflection error must exit 1");
    assert_eq!(stdout, "Uncaught exception: reflection: no field 'zzz' on type Point\n");
    assert_eq!(stderr, "");

    // a reflection error unwinds like `raise`: an active `with` resource is
    // closed before the handler runs
    let out = build_and_run(
        r#"
        struct Guard:
            tag: string

        def Guard.close(self: Guard):
            print("closed", self.tag)

        struct Point:
            x: int

        def main() -> int:
            try:
                with Guard(tag="g") as h:
                    print("using", h.tag)
                    p = Point(x=1)
                    v = get_field_int(p, "nope")
                    print("inside", v)
                print("after-with")
            except as e:
                print("caught:", e)
            print("end")
            return 0
        "#,
    );
    assert_eq!(out, "using g\nclosed g\ncaught: reflection: no field 'nope' on type Point\nend\n");
}

// ===========================================================================
// 8. compile-time diagnostics
// ===========================================================================

/// Unknown / wrong-type uses are NAMED compile errors (the type stage, not a
/// clang failure and not a silent zero): a metadata query on a non-TypeInfo,
/// a field getter on an enum or a non-struct, a setter on a temporary or on a
/// narrowed nullable root, a wrong value type, a ReflectValue accessor on a
/// plain value, and the reflection handles where a printable scalar is
/// required.
#[test]
fn reflection_misuse_is_a_named_compile_error() {
    let cases: &[(&str, &str)] = &[
        (
            "def main() -> int:\n    print(type_name(5))\n    return 0\n",
            "argument 1 of 'type_name' must be a TypeInfo (from type_of(x)), found int",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(field_count(p))\n    return 0\n",
            "argument 1 of 'field_count' must be a TypeInfo (from type_of(x)), found P",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(field_name(type_of(p), True))\n    return 0\n",
            "field_name index must be int, found bool",
        ),
        (
            "def main() -> int:\n    print(type_name(type_of(1), type_of(2)))\n    return 0\n",
            "type_name expects exactly 1 positional argument (a TypeInfo)",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(get_field_int(p, 1))\n    return 0\n",
            "get_field_int field name must be a string, found int",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(get_field_int(p))\n    return 0\n",
            "get_field_int expects (a struct value, field name: string)",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(has_field(p, True))\n    return 0\n",
            "has_field field name must be a string, found bool",
        ),
        (
            "enum E:\n    A\n\ndef main() -> int:\n    e = E.A()\n    print(get_field_int(e, \"x\"))\n    return 0\n",
            "get_field_int requires a struct value, found enum E",
        ),
        (
            "enum E:\n    A\n\ndef main() -> int:\n    e = E.A()\n    print(has_field(e, \"x\"))\n    return 0\n",
            "has_field requires a struct value, found enum E",
        ),
        (
            "def main() -> int:\n    print(get_field_int(7, \"x\"))\n    return 0\n",
            "get_field_int requires a struct value, found int",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    set_field_int(P(x=1), \"x\", 3)\n    return 0\n",
            "set_field_int first argument must be an lvalue",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    set_field_int(p, \"x\", \"s\")\n    return 0\n",
            "set_field_int value must be int, found string",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    set_field_bool(p, \"x\", 1)\n    return 0\n",
            "set_field_bool value must be bool, found int",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    v: P | None = P(x=1)\n    if v is not None:\n        set_field_int(v, \"x\", 2)\n    return 0\n",
            "cannot write a field of 'v' here",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    v: P | None = P(x=1)\n    if v is not None:\n        set_field_int(v, \"x\", 2)\n    return 0\n",
            "a narrowed nullable has no single address",
        ),
        (
            "def main() -> int:\n    r = reflect(1)\n    x = reflect(r)\n    return 0\n",
            "reflect expects an Aoxn value, found ReflectValue (it is already boxed)",
        ),
        (
            "def main() -> int:\n    print(reflect_unwrap(5))\n    return 0\n",
            "reflect_unwrap expects a ReflectValue (from reflect(x)), found int",
        ),
        (
            "def main() -> int:\n    print(reflect_field(5, \"x\"))\n    return 0\n",
            "reflect_field expects a ReflectValue (from reflect(x)), found int",
        ),
        (
            "def main() -> int:\n    r = reflect(1)\n    reflect_set_field(r, \"x\", 5)\n    return 0\n",
            "reflect_set_field expects a ReflectValue (from reflect(x)), found int",
        ),
        (
            "def main() -> int:\n    print(type_of(None))\n    return 0\n",
            "type_of requires a value, found None",
        ),
        (
            "def main() -> int:\n    print(type_of(print(1)))\n    return 0\n",
            "type_of requires a value, found void",
        ),
        (
            "def main() -> int:\n    print(type_of(1))\n    return 0\n",
            "print requires int, float, bool, or string, found TypeInfo",
        ),
        (
            "def main() -> int:\n    print(reflect(1))\n    return 0\n",
            "print requires int, float, bool, or string, found ReflectValue",
        ),
        (
            "def main() -> int:\n    print(type_of(1) == 5)\n    return 0\n",
            "cannot compare TypeInfo with int",
        ),
        (
            "def main() -> int:\n    x = reflect(1)\n    print(x == x)\n    return 0\n",
            "cannot compare compound type ReflectValue with ReflectValue",
        ),
        (
            "def main() -> int:\n    t: TypeInfo = 5\n    return 0\n",
            "cannot initialize 't: TypeInfo' with an expression of type int",
        ),
        (
            "def main() -> int:\n    r: ReflectValue = 5\n    return 0\n",
            "cannot initialize 'r: ReflectValue' with an expression of type int",
        ),
        (
            "def main() -> int:\n    print(str(type_of(1)))\n    return 0\n",
            "cannot convert TypeInfo to string",
        ),
        (
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(variant_name(type_of(p), True))\n    return 0\n",
            "variant_name index must be int, found bool",
        ),
    ];
    for (src, needle) in cases {
        let msg = expect_compile_error(src);
        assert!(
            msg.contains(needle),
            "expected {needle:?} in diagnostic, got: {msg}\nsource:\n{src}"
        );
    }
}

// ===========================================================================
// 9. no reflection -> no metadata, no helper, no error slot
// ===========================================================================

/// Declaring structs/enums is not "using reflection". A program that never
/// spells a reflection builtin or type gets none of the metadata tables, no
/// helper and no error slot (the byte-identical-C gate); the C text is stable
/// across two compilations; and a program that DOES reflect gets the tables,
/// helpers and the error slot, still deterministically.
#[test]
fn reflection_c_is_emitted_only_when_used_and_is_deterministic() {
    let plain = dedent(
        r#"
        struct Point:
            x: int
            y: int

        enum Shape:
            Circle(r: float)
            Origin

        def main() -> int:
            p = Point(x=1, y=2)
            print(p.x, p.y)
            return 0
        "#,
    );
    let c1 = aoxn::compile_to_c(&plain, true).expect("plain program should compile");
    for needle in ["ax_typeinfo", "ax_ti_", "ax_reflect", "ax_err_pending", "ax_vi_", "ax_fi_"] {
        assert!(!c1.contains(needle), "a reflection-free program's C must not contain {needle:?}:\n{c1}");
    }
    let c2 = aoxn::compile_to_c(&plain, true).expect("plain program should compile again");
    assert_eq!(c1, c2, "plain C must be byte-identical across compilations");

    let reflecting = dedent(
        r#"
        struct Point:
            x: int
            y: int

        def main() -> int:
            p = Point(x=1, y=2)
            t = type_of(p)
            print(type_name(t), get_field_int(p, "y"), reflect_int(reflect_field(reflect(p), "x")))
            return 0
        "#,
    );
    let rc1 = aoxn::compile_to_c(&reflecting, true).expect("reflection program should compile");
    for needle in [
        "struct ax_typeinfo",
        "struct ax_fieldinfo",
        "static const struct ax_typeinfo ax_ti_0",
        "static const struct ax_fieldinfo ax_fi_",
        "__builtin_offsetof(struct Point, y)",
        "ax_reflect_box(",
        "ax_reflect_make_",
        "ax_reflect_get_int_",
        "ax_err_pending",
    ] {
        assert!(rc1.contains(needle), "a reflecting program's C must contain {needle:?}:\n{rc1}");
    }
    let rc2 = aoxn::compile_to_c(&reflecting, true).expect("reflection program should compile again");
    assert_eq!(rc1, rc2, "reflection C must be byte-identical across compilations");
    // the reflection program actually runs (the C above is not just text)
    let out = build_and_run(
        r#"
        struct Point:
            x: int
            y: int

        def main() -> int:
            p = Point(x=1, y=2)
            t = type_of(p)
            print(type_name(t), get_field_int(p, "y"), reflect_int(reflect_field(reflect(p), "x")))
            return 0
        "#,
    );
    assert_eq!(out, "Point 2 1\n");
}

// ===========================================================================
// 10. stage-2 selfhost boundary: the Rust-only reflection surface is refused
//    BY NAME by selfhost/parser.ax
// ===========================================================================

struct Ctx {
    dir: PathBuf,
    path: std::ffi::OsString,
    clang: PathBuf,
    root: PathBuf,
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
}

fn status_code(out: &Output) -> Option<i32> {
    out.status.code()
}

/// `selfhost/parser.ax` has no reflection: it refuses the two type names
/// (`TypeInfo`, `ReflectValue`) in a type position and every reflection
/// builtin call BY NAME, before the generic grammar could read them as
/// unknown types or an unknown call. The pins are claimed to be VALID Aoxn
/// for the Rust compiler (so the refusal is a boundary, not a coincidence),
/// and an ordinary program still compiles through the same stage-2 CLI.
///
/// This test bootstraps the real stage-2 CLI from `selfhost/cli.ax` exactly
/// like `tests/selfhost_cli.rs` does (stage 1 = Rust-built selfhost CLI;
/// stage 2 = selfhost CLI built by stage 1).
#[test]
fn selfhost_stage2_refuses_reflection_by_name() {
    let Some(clang) = aoxn::find_clang() else {
        assert!(
            std::env::var_os("AOXN_TEST_REQUIRE_CLANG").is_none(),
            "clang required"
        );
        eprintln!("skipping: clang unavailable");
        return;
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("target").join(format!("reflection-selfhost-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = vec![clang.parent().unwrap().to_path_buf()];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let ctx = Ctx {
        dir: dir.clone(),
        path: std::env::join_paths(paths).unwrap(),
        clang: clang.clone(),
        root: root.clone(),
    };

    // stage 1: the selfhost CLI built by the Rust compiler
    let stage1 = dir.join(format!("stage1{EXE}"));
    let cli_src = root.join("selfhost/cli.ax");
    aoxn::build_paths_exe(&[cli_src.display().to_string()], &stage1, true)
        .expect("Rust-build the selfhost CLI");
    // stage 2: the selfhost CLI built by stage 1
    let stage2_name = format!("stage2{EXE}");
    let out = ctx.invoke(&stage1, &["build", &cli_src.display().to_string(), "-o", &stage2_name]);
    assert_eq!(
        status_code(&out),
        Some(0),
        "stage2 build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stage2 = dir.join(&stage2_name);
    assert!(stage2.is_file(), "stage-2 selfhost CLI was not produced");

    let needle = "runtime reflection (`type_of` / `reflect` / `TypeInfo` / `ReflectValue`) is not supported by the self-hosted compiler";
    // Every case is a COMPLETE, valid program for the Rust compiler; stage 2
    // must refuse it by name at the parser (not later as an unknown type /
    // unknown function in its checker).
    let cases: &[(&str, &str)] = &[
        (
            "typeinfo_ty.ax",
            "def describe(t: TypeInfo) -> string:\n    return type_name(t)\n\ndef main() -> int:\n    print(describe(type_of(1)))\n    return 0\n",
        ),
        (
            "reflectvalue_ty.ax",
            "def unwrap_i(r: ReflectValue) -> int:\n    return reflect_int(r)\n\ndef main() -> int:\n    print(unwrap_i(reflect(7)))\n    return 0\n",
        ),
        (
            "type_of_call.ax",
            "def main() -> int:\n    t = type_of(1)\n    print(type_name(t))\n    return 0\n",
        ),
        (
            "field_count_call.ax",
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(field_count(type_of(p)))\n    return 0\n",
        ),
        (
            "get_field_call.ax",
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(get_field_int(p, \"x\"))\n    return 0\n",
        ),
        (
            "set_field_call.ax",
            "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    set_field_int(p, \"x\", 2)\n    print(p.x)\n    return 0\n",
        ),
        (
            "reflect_call.ax",
            "def main() -> int:\n    r = reflect(1)\n    print(reflect_int(r))\n    return 0\n",
        ),
    ];
    for (file, src) in cases {
        // the Rust compiler accepts every refused program
        let rust = aoxn::compile_to_c(&dedent(src), true);
        assert!(rust.is_ok(), "{file} must be valid Aoxn for the Rust compiler: {rust:?}");
        std::fs::write(dir.join(file), src).unwrap();
        let out = ctx.invoke(&stage2, &["check", file]);
        assert_eq!(
            status_code(&out),
            Some(1),
            "stage2 check {file} should refuse:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(text.contains(needle), "stage2 check {file}: expected the by-name refusal, got: {text}");
    }
    // ... and a program without reflection still checks cleanly through stage 2
    std::fs::write(
        dir.join("plain.ax"),
        "struct P:\n    x: int\n\ndef main() -> int:\n    p = P(x=1)\n    print(p.x)\n    return 0\n",
    )
    .unwrap();
    let out = ctx.invoke(&stage2, &["check", "plain.ax"]);
    assert_eq!(
        status_code(&out),
        Some(0),
        "stage2 check plain.ax failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
