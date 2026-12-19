//! stdlib/tvec.ax: `TVec`, a growable array of ANY one type — the container
//! language-gaps A2 was blocking (`Vec` moves 8-byte slots, so a list of
//! structs had to be a list of slot-tuples). Elements are `sizeof(T)` bytes
//! in one contiguous buffer, moved with `memcpy`; mutators take the vector by
//! `ref`, so there is no write-back.

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// one scratch directory per driver, per process: the tests run in parallel
static DRIVER: AtomicUsize = AtomicUsize::new(0);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// compiles an Aoxn source with the in-process pipeline and runs the result
fn run_driver(src: &str) -> String {
    let dir = root()
        .join("target")
        .join(format!("tvec-test-{}-{}", std::process::id(), DRIVER.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("tvec_driver.ax");
    fs::write(&src_path, src).unwrap();
    let exe = dir.join(format!("tvec_driver{EXE}"));
    aoxn::build_paths_opts(&[src_path.display().to_string()], &exe, true, &[], &[])
        .unwrap_or_else(|d| panic!("tvec driver failed: {d:?}"));
    let out = Command::new(&exe).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        out.status.success(),
        "exit {:?}, stderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

/// Every element type in one vector kind: structs, strings (the slot that
/// holds the pointer), floats, bools (4 bytes), tuples, nullables (the
/// tagged carrier), dict handles, function pointers — plus growth, the
/// array conversions, capacity and the keyed sort of records.
#[test]
fn tvec_holds_every_element_type() {
    let out = run_driver(
        r#"
import * from "stdlib"
import * from "stdlib/tvec"

struct Point:
    x: int
    y: int

struct Person:
    name: string
    age: int
    pos: Point

def twice(n: int) -> int:
    return n * 2

def thrice(n: int) -> int:
    return n * 3

def dump_points(tv: TVec) -> int:
    zero = Point(x=0, y=0)
    p = zero
    i = 0
    while i < tvec_len(tv):
        p = tvec_get(tv, i, zero)
        print("pt", i, p.x, p.y)
        i = i + 1
    return 0

def main() -> int:
    zero = Point(x=0, y=0)
    tv = tvec_new()
    print("new", tvec_len(tv), tvec_cap(tv), tvec_stride(tv))
    tvec_push(ref tv, Point(x=1, y=2))
    tvec_push(ref tv, Point(x=3, y=4))
    print("pushed", tvec_len(tv), tvec_cap(tv), tvec_stride(tv))
    p = tvec_get(tv, 1, zero)
    print("get1", p.x, p.y)
    tvec_read(tv, 0, ref p)
    print("read0", p.x, p.y)
    p.x = 90
    tvec_set(tv, 0, p)
    dump_points(tv)
    tvec_insert(ref tv, 1, Point(x=50, y=60))
    dump_points(tv)
    p = tvec_remove(ref tv, 2, zero)
    print("removed", p.x, p.y)
    dump_points(tv)
    tvec_push(ref tv, Point(x=7, y=8))
    tvec_pop(ref tv, ref p)
    print("popped", p.x, p.y, tvec_len(tv))
    print("last", tvec_last(tv, zero).x)
    tvec_reverse(tv)
    dump_points(tv)
    tvec_push(ref tv, Point(x=7, y=8))
    tvec_swap(tv, 0, 2)
    dump_points(tv)
    tvec_delete(ref tv, 0)
    dump_points(tv)
    a = tvec_addr(tv, 1)
    print("addr", load_i64(a), load_i64(a + 8))
    store_i64(a, 51)
    p = tvec_get(tv, 1, zero)
    print("addr-write", p.x)

    names = tvec_new()
    tvec_push(ref names, "carol")
    tvec_push(ref names, "alice")
    tvec_push(ref names, "bob")
    s = ""
    s = tvec_get(names, 0, s)
    print("s0", s, tvec_len(names), tvec_stride(names))
    s = "zed"
    tvec_set(names, 1, s)
    s = tvec_get(names, 1, s)
    print("s1", s)
    fv = tvec_new()
    tvec_push(ref fv, 2.5)
    tvec_push(ref fv, -1.25)
    f = 0.0
    f = tvec_get(fv, 1, f)
    print("f1", f, tvec_stride(fv))
    bv = tvec_new()
    tvec_push(ref bv, True)
    tvec_push(ref bv, False)
    b = True
    b = tvec_get(bv, 1, b)
    print("b1", b, tvec_stride(bv))
    tup = tvec_new()
    tvec_push(ref tup, (1, "one"))
    tvec_push(ref tup, (2, "two"))
    t = (0, "")
    t = tvec_get(tup, 1, t)
    print("t1", t[0], t[1], tvec_stride(tup))
    nl = tvec_new()
    v: int | None = 7
    tvec_push(ref nl, v)
    v = None
    tvec_push(ref nl, v)
    v = tvec_get(nl, 0, v)
    if v is None:
        print("n0 none")
    else:
        print("n0", v)
    v = tvec_get(nl, 1, v)
    if v is None:
        print("n1 none", tvec_stride(nl))
    else:
        print("n1", v)
    d: dict[int] = {}
    d["k"] = 1
    dl = tvec_new()
    tvec_push(ref dl, d)
    e: dict[int] = {}
    e = tvec_get(dl, 0, e)
    e["m"] = 2
    print("dict", dict_has(d, "m"), len(d), tvec_stride(dl))
    cb: fn(int) -> int = twice
    fns = tvec_new()
    tvec_push(ref fns, cb)
    tvec_push(ref fns, thrice)
    cb = tvec_get(fns, 1, cb)
    print("fn", cb(5), tvec_stride(fns))

    people = tvec_new()
    i = 0
    while i < 40:
        tvec_push(ref people, Person(name="n" + str(i), age=i, pos=Point(x=i, y=2 * i)))
        i = i + 1
    who = Person(name="", age=0, pos=zero)
    who = tvec_last(people, who)
    print("last-person", who.name, who.age, who.pos.y, tvec_len(people), sizeof(Person))
    arr = [Point(x=5, y=6), Point(x=7, y=8), Point(x=9, y=10)]
    tv3 = tvec_from_array(arr)
    print("from", tvec_len(tv3), tvec_stride(tv3))
    out = [zero, zero, zero]
    tvec_to_array(tv3, ref out)
    print("to", out[0].x, out[2].y)
    tv4 = tvec_with_capacity(zero, 100)
    tvec_push_all(ref tv4, arr)
    print("cap", tvec_cap(tv4), tvec_len(tv4), tvec_addr(tv4, 2) - tvec_addr(tv4, 1))
    tv5 = tvec_new()
    tvec_reserve(ref tv5, 50)
    print("reserve-unknown", tvec_cap(tv5))
    tvec_push(ref tv5, 1)
    print("reserve-first", tvec_cap(tv5))
    tvec_reserve(ref tv5, 50)
    print("reserve-50", tvec_cap(tv5))
    tvec_truncate(ref tv5, 0)
    print("truncate", tvec_len(tv5), tvec_cap(tv5))
    keys = vec_new()
    i = 0
    while i < tvec_len(people):
        who = tvec_get(people, i, who)
        keys = vec_push(keys, 0 - who.age)
        i = i + 1
    tvec_sort_keyed(ref people, ref keys)
    who = tvec_get(people, 0, who)
    print("keyed-first", who.name, vec_get(keys, 0), vec_get(keys, 39))
    tvec_clear(ref tv)
    print("clear", tvec_len(tv), tvec_cap(tv))
    tvec_free(ref tv)
    tvec_free(ref tv)
    print("free", tvec_len(tv), tvec_cap(tv), tvec_stride(tv))
    print("DONE")
    return 0
"#,
    );
    let expected = "\
new 0 0 0
pushed 2 8 16
get1 3 4
read0 1 2
pt 0 90 2
pt 1 3 4
pt 0 90 2
pt 1 50 60
pt 2 3 4
removed 3 4
pt 0 90 2
pt 1 50 60
popped 7 8 2
last 50
pt 0 50 60
pt 1 90 2
pt 0 7 8
pt 1 90 2
pt 2 50 60
pt 0 90 2
pt 1 50 60
addr 50 60
addr-write 51
s0 carol 3 8
s1 zed
f1 -1.250000 8
b1 false 4
t1 2 two 16
n0 7
n1 none 16
dict true 2 8
fn 15 8
last-person n39 39 78 40 32
from 3 16
to 5 10
cap 100 3 16
reserve-unknown 0
reserve-first 8
reserve-50 50
truncate 0 50
keyed-first n39 -39 0
clear 0 8
free 0 0 0
DONE
";
    assert_eq!(out, expected);
}

/// Both sorts are stable bottom-up merge sorts. `tvec_sort` compares the
/// elements (`<`), so it covers int / float / string vectors; `tvec_sort_keyed`
/// orders ANY vector by parallel int keys and never looks at an element —
/// the way a list of records is sorted, since structs have no `<` and a
/// `fn(T, T) -> bool` parameter cannot be instantiated.
#[test]
fn tvec_sorts_stably() {
    let out = run_driver(
        r#"
import * from "stdlib"
import * from "stdlib/tvec"

struct Point:
    x: int
    y: int

def main() -> int:
    # zero and one element: nothing to do, nothing to break
    e = tvec_new()
    tvec_sort(ref e, 0)
    print("empty", tvec_len(e))
    tvec_push(ref e, 5)
    tvec_sort(ref e, 0)
    print("one", tvec_get(e, 0, 0))
    nokeys = vec_new()
    tvec_sort_keyed(ref e, ref nokeys)
    print("one-keyed", tvec_get(e, 0, 0))

    # 13 elements (not a power of two): duplicates, pushed in reverse
    tv = tvec_new()
    i = 12
    while i >= 0:
        tvec_push(ref tv, i / 2)
        i = i - 1
    tvec_sort(ref tv, 0)
    i = 0
    while i < tvec_len(tv):
        print("i", i, tvec_get(tv, i, 0))
        i = i + 1

    fv = tvec_new()
    tvec_push(ref fv, 2.5)
    tvec_push(ref fv, -1.25)
    tvec_push(ref fv, 0.5)
    tvec_sort(ref fv, 0.0)
    f = tvec_get(fv, 0, 0.0)
    g = tvec_get(fv, 2, f)
    print("f", f, g)
    sv = tvec_new()
    tvec_push(ref sv, "carol")
    tvec_push(ref sv, "alice")
    tvec_push(ref sv, "bob")
    tvec_sort(ref sv, "")
    s = tvec_get(sv, 0, "")
    s2 = tvec_get(sv, 2, s)
    print("s", s, s2)

    # equal keys keep their order: x = 0,3,6 share key 0, and so on
    zero = Point(x=0, y=0)
    rec = tvec_new()
    keys = vec_new()
    i = 0
    while i < 9:
        tvec_push(ref rec, Point(x=i, y=0))
        keys = vec_push(keys, i % 3)
        i = i + 1
    tvec_sort_keyed(ref rec, ref keys)
    i = 0
    p = zero
    while i < 9:
        p = tvec_get(rec, i, zero)
        print("k", i, vec_get(keys, i), p.x)
        i = i + 1

    # 1000 elements through ten merge passes: sorted, and nothing lost
    big = tvec_new()
    bk = vec_new()
    i = 0
    while i < 1000:
        tvec_push(ref big, i * 7919 % 1000)
        bk = vec_push(bk, i * 7919 % 1000)
        i = i + 1
    tvec_sort_keyed(ref big, ref bk)
    bad = 0
    i = 1
    while i < 1000:
        if vec_get(bk, i) < vec_get(bk, i - 1):
            bad = bad + 1
        if tvec_get(big, i, 0) != vec_get(bk, i):
            bad = bad + 1
        i = i + 1
    print("keyed-1000", bad, vec_get(bk, 0), vec_get(bk, 999))
    tvec_sort(ref big, 0)
    bad = 0
    total = 0
    i = 0
    while i < 1000:
        if i > 0:
            if tvec_get(big, i, 0) < tvec_get(big, i - 1, 0):
                bad = bad + 1
        total = total + tvec_get(big, i, 0)
        i = i + 1
    print("sorted-1000", bad, total)
    print("DONE")
    return 0
"#,
    );
    let expected = "\
empty 0
one 5
one-keyed 5
i 0 0
i 1 0
i 2 1
i 3 1
i 4 2
i 5 2
i 6 3
i 7 3
i 8 4
i 9 4
i 10 5
i 11 5
i 12 6
f -1.250000 2.500000
s alice carol
k 0 0 0
k 1 0 3
k 2 0 6
k 3 1 1
k 4 1 4
k 5 1 7
k 6 2 2
k 7 2 5
k 8 2 8
keyed-1000 0 0 999
sorted-1000 0 499500
DONE
";
    assert_eq!(out, expected);
}

/// The reference is the point: a helper pushes and recurses, a `TVec` lives
/// in a struct field, in a dict and inside another `TVec`, and a generic
/// user function works over any element type — all without write-back.
#[test]
fn tvec_works_through_references_and_nesting() {
    let out = run_driver(
        r#"
import * from "stdlib"
import * from "stdlib/tvec"

struct Point:
    x: int
    y: int

struct Shape:
    name: string
    points: TVec

# push, then recurse: the reference is the caller's live vector
def fill_to(tv: ref TVec, n: int):
    tvec_push(ref tv, n)
    if n > 0:
        fill_to(ref tv, n - 1)

# a user's generic helper over any element type
def fill[T](tv: ref TVec, x: T, n: int):
    i = 0
    while i < n:
        tvec_push(ref tv, x)
        i = i + 1

def main() -> int:
    zero = Point(x=0, y=0)
    tv = tvec_new()
    fill_to(ref tv, 4)
    print("rec", tvec_len(tv), tvec_get(tv, 0, 0), tvec_get(tv, 4, 0))
    sq = tvec_new()
    fill(ref sq, 2.5, 3)
    print("gen-f", tvec_len(sq), tvec_get(sq, 2, 0.0))
    sp = tvec_new()
    fill(ref sp, zero, 2)
    print("gen-p", tvec_len(sp), tvec_get(sp, 1, zero).x)

    tri = Shape(name="tri", points=tvec_new())
    tvec_push(ref tri.points, Point(x=0, y=0))
    tvec_push(ref tri.points, Point(x=1, y=0))
    tvec_push(ref tri.points, Point(x=0, y=1))
    print("field", tri.name, tvec_len(tri.points), tvec_get(tri.points, 2, zero).y)

    table: dict[TVec] = {}
    table["row"] = tvec_new()
    row = table["row"]
    tvec_push(ref row, 11)
    table["row"] = row
    row = table["row"]
    print("dict", tvec_len(row), tvec_get(row, 0, 0))

    # a list of lists: the inner handle is a value, so push through it and
    # write the handle back
    grid = tvec_new()
    i = 0
    while i < 3:
        line = tvec_new()
        tvec_push(ref line, i * 10)
        tvec_push(ref line, i * 10 + 1)
        tvec_push(ref grid, line)
        i = i + 1
    print("grid", tvec_len(grid), tvec_stride(grid))
    mid = tvec_new()
    mid = tvec_get(grid, 1, mid)
    tvec_push(ref mid, 99)
    tvec_set(grid, 1, mid)
    total = 0
    i = 0
    while i < 3:
        line = tvec_get(grid, i, mid)
        total = total + tvec_len(line)
        i = i + 1
    print("grid-total", total, tvec_get(tvec_get(grid, 1, mid), 2, 0))

    # a reference binding to the vector forwards like any reference
    r = ref tv
    tvec_push(ref r, 7)
    print("ref-binding", tvec_len(tv), tvec_last(tv, 0))
    print("DONE")
    return 0
"#,
    );
    let expected = "\
rec 5 4 0
gen-f 3 2.500000
gen-p 2 0
field tri 3 1
dict 1 11
grid 3 32
grid-total 7 99
ref-binding 6 7
DONE
";
    assert_eq!(out, expected);
}
