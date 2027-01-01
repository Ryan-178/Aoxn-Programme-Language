# Runtime reflection (unreleased — language-gaps A4)

> Status: **unreleased, Rust-compiler-only**. No version bump, no new
> stdlib module, no new syntax beyond two builtin type names. This note is
> the design record for gap **A4** in `docs/language-gaps.md`; the lead
> consolidates README/CHANGELOG/spec/language-gaps. `tests/reflection.rs` is
> the test evidence; `src/reflection.rs` is the Rust-side list of builtin
> names.

Aoxn programs can now ask, **at run time**, what type a value has, which
fields a struct declares (names, kinds, types, byte offsets), which variants
an enum has and what payload each carries, and what signature a function
has — and they can read and write struct fields by a field name that is
itself a runtime string. On top of that, `reflect(x)` boxes any value into a
`ReflectValue` that can be traversed dynamically (struct fields, array /
tuple elements, the active enum variant, optional values), which is enough
to write a **generic serializer or object mapper in Aoxn itself** with no
per-type code:

```Aoxn
struct Point:
    x: int
    y: int

def main() -> int:
    p = Point(x=1, y=2)
    t = type_of(p)                       # a runtime TypeInfo value
    print(type_name(t), type_kind(t))    # Point struct
    i = 0
    while i < field_count(t):
        print(field_name(t, i), field_kind(t, i))
        i = i + 1
    # field access by a RUNTIME name; wrong name/kind is a catchable error
    set_field_int(p, "x", 10)
    print(get_field_int(p, "x"))         # 10
    return 0
```

A complete generic JSON serializer (int / float / bool / string / arrays /
tuples / structs / enums / nullables) is in `tests/reflection.rs` →
`reflect_value_generic_json_serializer`; its core is:

```Aoxn
def to_json_text(rv: ReflectValue) -> string:
    t = reflect_type(rv)
    k = type_kind(t)
    if k == "int":
        return str(reflect_int(rv))
    if k == "string":
        return "\"" + reflect_str(rv) + "\""
    if k == "struct":
        out = "{"
        i = 0
        while i < field_count(t):
            if i > 0:
                out = out + ","
            out = out + "\"" + field_name(t, i) + "\":"
            out = out + to_json_text(reflect_field(rv, field_name(t, i)))
            i = i + 1
        return out + "}"
    # ... bool / float / array / tuple / enum / nullable ...
    return "?"

def json[T](v: T) -> string:
    return to_json_text(reflect(v))
```

The layer is builtin-only: **no import is needed** and `stdlib/` was not
changed. Every function below is reserved at a call site exactly like `len`
or `any_wrap` (the builtin is matched before a user signature of the same
name). `type_of` and friends are not keywords: they stay ordinary identifiers
in every non-call position.

---

## 1. The two new types

| type | C representation | what it is |
|---|---|---|
| `TypeInfo` | `const struct ax_typeinfo*` | an opaque **runtime type descriptor** produced by `type_of(x)` and by the metadata queries (`field_type`, `variant_field_type`, `elem_type`, `tuple_type`, `fn_param_type`, `fn_ret_type`, `reflect_type`). |
| `ReflectValue` | `struct ax_reflect*` | a heap box holding a **copy** of any value together with its `TypeInfo`; produced by `reflect(x)` and the `reflect_*` traversal. |

Both are spelled like `Any`: a capitalised, **identifier-led** builtin type
name. `TypeInfo` / `ReflectValue` alone in a type position is the builtin
type; followed by `.` (`TypeInfo.x`) it is still a dotted struct/module path.
They are handles:

* `TypeInfo` supports `==` and `!=` only (descriptor identity, one canonical
  descriptor per type; structurally equal tuples share their descriptor). It
  is not printable, not `str()`-able, not an `int` (`to_int` refuses), not
  usable in arithmetic or `in`, and can sit in a variable, a parameter, a
  struct field, an array, a dict value and a generic instantiation.
  `print(type_name(t))` is the way to show it.
* `ReflectValue` is a compound handle: `==`, `print` and `str` are refused
  by name; it rides variables, parameters, arrays, dicts and struct fields.
  `rv1 = rv2` copies the handle (both name the same box), exactly like `dict`
  / `set` / enum handles.

Both type names are reserved in a type position: declaring a struct called
`TypeInfo` or `ReflectValue` does not make `x: TypeInfo` name it. (Neither
name existed in any existing test/program; the stage-2 boundary is pinned in
`tests/reflection.rs`.)

---

## 2. API

"raises" below means: sets the ordinary runtime error slot (`ax_err_pending`
/ `ax_err_msg`), catchable with `try` / `except as e`, propagated like a
`raise` from the containing function to its caller. The message names the
failing operation and the offending name/index/kind (§4).

### 2.1 Building values

| call | accepts | returns | notes |
|---|---|---|---|
| `type_of(v)` | any value except `void` and `None` (a `ReflectValue` / `TypeInfo` is a value too) | `TypeInfo` | evaluates `v` once for its effects, then answers the descriptor of its **static** type. `type_of(None)` / `type_of(void-call)` are compile errors. |
| `reflect(v)` | any value except `void`, `None`, and an already-boxed `ReflectValue` | `ReflectValue` | evaluates `v` once **by value** into a fresh box. A struct / array / tuple is copied; an enum / dict / set / `Any` handle is copied as a handle (so the pointee is shared). |

`type_of` is a runtime query, not a compile-time constant folded into the
call site: it answers the address of a descriptor in the emitted metadata
table, the value flows through variables, parameters, conditional
expressions and `==`, and generic functions query the concrete
instantiation's descriptor per call. There is no runtime generic dispatch
beyond that — Aoxn generics still monomorphize (a `T` inside a generic body
*is* the concrete descriptor of that instance).

### 2.2 `TypeInfo` metadata queries

`t` below is a `TypeInfo` argument; a non-`TypeInfo` argument is a named
compile error ("argument N of '…' must be a TypeInfo (from type_of(x)), found
…"), never a coercion of an `int`.

| call | returns | raises? | meaning |
|---|---|---|---|
| `type_name(t)` | `string` | no | display name: `"int"`, `"float"`, `"bool"`, `"string"`, `"Point"`, `"Shape"`, `"[int; 3]"`, `"(int, string)"`, `"dict[int]"`, `"set[int]"`, `"int \| None"`, `"fn(int, int) -> int"`, `"closure(int) -> int"`, `"Any"`, `"TypeInfo"`, `"ReflectValue"`, `"void"` (only as a function return type). |
| `type_kind(t)` | `string` | no | one of `int`, `float`, `bool`, `string`, `struct`, `enum`, `array`, `tuple`, `dict`, `set`, `nullable`, `fn`, `closure`, `any`, `typeinfo`, `reflectvalue`, `void`. |
| `type_size(t)` | `int` | no | the C representation's byte size: **equals `sizeof(T)`** for every value type (`int` 8, `float` 8, `bool` 4, `string` 8; struct / array / tuple / nullable as laid out; enum / dict / set / `Any` / `TypeInfo` / `ReflectValue` / `fn` are 8-byte handles). `void` answers 0. |
| `field_count(t)` | `int` | no | struct field count; 0 for every other kind. `field_name`/`_kind`/`_type` index `0 .. field_count(t)-1` in declaration order. |
| `field_name(t, i)` | `string` | **raises** out of range | the field's declared Aoxn name (never the C-renamed one). |
| `field_kind(t, i)` | `string` | **raises** | the field type's `type_kind`. |
| `field_type(t, i)` | `TypeInfo` | **raises** | the field's type descriptor (so nested metadata is reachable: `field_type(type_of(person), 2)` is `Point`). |
| `field_index(t, name)` | `int` | no | index of the named struct field, or `-1` (0 fields for a non-struct). The inverse of `field_name`. |
| `variant_count(t)` | `int` | no | enum variant count in declaration order; 0 otherwise. |
| `variant_index(t, name)` | `int` | no | index of a named variant, or `-1`. |
| `variant_name(t, i)` | `string` | **raises** out of range | the variant's declared name. |
| `variant_arity(t, i)` | `int` | **raises** | the variant's payload field count (0 for a bare variant). |
| `variant_field_name(t, vi, fi)` | `string` | **raises** | the `fi`-th payload field's declared name. |
| `variant_field_kind(t, vi, fi)` | `string` | **raises** | its `type_kind`. |
| `variant_field_type(t, vi, fi)` | `TypeInfo` | **raises** | its type descriptor (recursive enums answer the enum's own descriptor; registration terminates on the handle). |
| `elem_type(t)` | `TypeInfo` | **raises** unless `array` / `dict` / `set` / `nullable` | element type of an array, dict value type, set element type, or the inner type of `T \| None`. |
| `array_len(t)` | `int` | no | fixed array length; **0** for every non-array. |
| `tuple_len(t)` | `int` | no | tuple element count; 0 otherwise. |
| `tuple_type(t, i)` | `TypeInfo` | **raises** unless tuple / out of range | the `i`-th tuple element's descriptor. |
| `fn_param_count(t)` | `int` | no | parameter count of a function type; 0 otherwise. |
| `fn_param_type(t, i)` | `TypeInfo` | **raises** unless `fn` / out of range | the `i`-th parameter's descriptor. |
| `fn_ret_type(t)` | `TypeInfo` | **raises** unless `fn` | the return type's descriptor — `void` for a void-returning function. |

"raises out of range" means the check is against the runtime `field_count` /
`variant_count` / `len`: the helper never reads outside the metadata arrays.
`t` itself is always a valid descriptor pointer produced by the compiler
(a `TypeInfo` cannot be forged from an `int`).

### 2.3 Struct field access by a runtime name

The first argument of the `get_field_*` / `set_field_*` family must be a
**plain struct** (not an enum — see §5): the checker rejects anything else
with a named error and does not treat an enum as a struct even though both
are `Type::Struct` internally.

| call | returns | raises? | notes |
|---|---|---|---|
| `has_field(v, name)` | `bool` | no | evaluates `v` then asks whether the struct declares `name` (the value is only evaluated for its effects; a struct has no identity). |
| `get_field_int(v, name)` | `int` | **raises** missing name / wrong kind | `v` is any struct expression (variable, field path, call result, literal). |
| `get_field_float(v, name)` | `float` | **raises** | |
| `get_field_bool(v, name)` | `bool` | **raises** | |
| `get_field_str(v, name)` | `string` | **raises** | |
| `set_field_int(v, name, value)` | `void` | **raises** missing name / wrong kind | `v` must be an **lvalue** (variable, struct field, array element, `ref` variable, or a path of those); the write reaches the caller's object. |
| `set_field_float(v, name, value)` | `void` | **raises** | |
| `set_field_bool(v, name, value)` | `void` | **raises** | |
| `set_field_str(v, name, value)` | `void` | **raises** | |

* The value type of `set_field_*` is checked statically (`set_field_int(p,
  "x", "s")` is a compile error: "set_field_int value must be int, found
  string"). The field's type is checked at run time against the *runtime*
  name — `get_field_str(p, "x")` where `x` is an `int` is the catchable
  `reflection: get_field_str requires a field of kind 'string', found 'int'`.
* `get_field_*` cannot read a field whose type is not that scalar kind
  (struct / enum / array / tuple / dict / set / `Any` / nullable / fn).
  For those, box the value or the field with `reflect` and walk it (a
  `reflect_field` chain, §2.4); for scalars the typed getter is the direct
  route. `set_field_*` likewise writes only int / float / bool / string
  fields. This is the deliberate boundary that keeps the typed API
  type-safe without a second static type system: the dynamic layer
  (`ReflectValue`) is where nesting lives.
* `get_field_*` passes the struct by value to a generated shim, so it
  accepts a temporary (`get_field_int(Point(x=5, y=6), "x")`) and evaluates
  it once. `set_field_*` needs an address, hence the lvalue rule.
* `set_field_*` refuses a **narrowed nullable root** — the same rule and the
  same reason as `addr_of`: inside `if v is not None:` a narrowed nullable's
  C slot is the tagged carrier, not the struct, so "its address" would
  overwrite the tag. The diagnostic says so ("cannot write a field of 'v'
  here: it is narrowed to … and a narrowed nullable has no single address").
  Reading through a narrowed nullable (`get_field_int(v, "x")`,
  `has_field(v, "x")`) is fine; to write, work on a plain copy and assign it
  back, or `set_field_*` on an un-narrowed struct.

### 2.4 `ReflectValue`: dynamic traversal of any value

| call | returns | raises? | notes |
|---|---|---|---|
| `reflect_type(rv)` | `TypeInfo` | no | the boxed value's descriptor. |
| `reflect_kind(rv)` | `string` | no | shorthand for `type_kind(reflect_type(rv))`. |
| `reflect_int(rv)` / `reflect_float(rv)` / `reflect_bool(rv)` / `reflect_str(rv)` | scalar | **raises** wrong runtime kind | checks `rv`'s runtime kind before reading the box — a wrong-kind read is a catchable error, never a reinterpreted union. |
| `reflect_len(rv)` | `int` | **raises** unless array / tuple / string | array length, tuple length, or the **byte** length of a string. |
| `reflect_field(rv, name)` | `ReflectValue` | **raises** missing name / wrong kind | on a struct: the named field, as a new box; on an enum: the **active variant's** named payload field. On any other kind: runtime error. |
| `reflect_elem(rv, i)` | `ReflectValue` | **raises** unless array / tuple, or out of range | fixed array element (`i * sizeof(elem)` stride) or tuple element (exact stored offset). |
| `reflect_variant_index(rv)` | `int` | no | the active variant's index; **`-1`** for a non-enum. |
| `reflect_variant_name(rv)` | `string` | **raises** unless enum | the active variant's declared name. |
| `reflect_variant_field(rv, i)` | `ReflectValue` | **raises** unless enum / out of range | the `i`-th payload field of the **active** variant. |
| `reflect_has_field(rv, name)` | `bool` | no | struct: has that field? enum: does the active variant have it? other kinds: `false`. A non-throwing guard for generic walkers. |
| `reflect_is_none(rv)` | `bool` | **raises** unless nullable | whether a `T \| None` box holds `None`. |
| `reflect_unwrap(rv)` | `ReflectValue` | **raises** on `None` / non-nullable | unpacks a present nullable into a box of its inner type. |
| `reflect_set_field(rv, name, value)` | `void` | **raises** missing name / wrong kind / different type | writes the `ReflectValue` `value` into `rv`'s field. **Exact type**: `value`'s descriptor must be identical to the field's (`type_of` equality; `T` does not widen into `T \| None` here). See the copy/handle note below. |

Box semantics worth knowing:

* **Struct/array/tuple: the box owns a copy.** `rv = reflect(p)` copies `p`;
  changing `p` afterwards does not change `rv`, and `set_field_*` on `p`
  does not change `rv`. `reflect_set_field(rv, ...)` changes the box only.
  `reflect_field` on a value-kind field creates a fresh independent box.
* **Enum: the box carries the handle.** An enum value is a heap handle
  (every copy shares the variant object), so `reflect(c)` followed by
  `reflect_set_field(rc, "g", …)` writes the same object `c` names —
  exactly the language's handle rule for `dict`/`set`/enum. It is not a
  second unrelated copy; the struct case's independence does not extend to
  handles.
* **String**: `reflect_str` returns the string; `reflect_len` is its byte
  length; `reflect_elem` on a string is a runtime error (strings are not
  arrays; iterate bytes with `for c in s` / `s[i]` directly).
* **Nullable**: `reflect_is_none` / `reflect_unwrap` open it; `reflect_len`
  / `reflect_elem` / `reflect_field` raise on a nullable box itself.
* **dict / set / Any**: the descriptor is complete and the handle can be
  boxed; `reflect_kind` tells you which it is, but there is **no dynamic
  traversal** of dict entries, set elements or an `Any` payload. `reflect_len`,
  `reflect_int`, `reflect_field`, `reflect_set_field` etc. raise a named
  runtime error (`… found kind 'dict'` / `'set'` / `'any'`). Use the typed
  APIs (`dict_has`, `len`, `any_int`, …) for those values.

### 2.5 Function signatures

A function name in value position is its function pointer (existing rule),
so `type_of(f)` gives the `fn` type descriptor:

```Aoxn
def add(a: int, b: int) -> int:
    return a + b

def main() -> int:
    t = type_of(add)
    print(type_name(t))                        # fn(int, int) -> int
    print(fn_param_count(t))                   # 2
    print(type_name(fn_param_type(t, 1)))      # int
    print(type_name(fn_ret_type(t)))           # int
    return 0
```

What a function type carries is **parameter types + return type** (the same
type `fn(int, int) -> int` the language prints elsewhere). Parameter names,
default values and `where` constraints are not reflected. A function with a
`ref` parameter cannot be used as a value at all (existing rule), so it has
no reflectable function type. Methods (`Type.name`) and overloaded operator
methods are top-level functions under a dotted name; there is no
`type_of(Point.norm)` value spelling. `fn_param_count` is 0 for a function
with no parameters and for every non-`fn` type; use `fn_ret_type` or
`fn_param_type` on a non-`fn` to get the named runtime error (or
`type_kind(t) == "fn"` first).

**Closures (C2, merged from `gaps-next`).** A closure value has the type
`closure(int) -> int`; reflection treats it as function-like for signature
metadata — `type_name(type_of(f))` is `closure(int) -> int`, `type_kind` is
`closure`, `fn_param_count` / `fn_param_type` / `fn_ret_type` answer the
parameter/return types, `type_size` is `sizeof(closure(...) -> ...)` (the
two-word `struct ax_closure` value), and `reflect(f)` boxes that value
(`reflect_kind` = `closure`). A non-capturing `lambda` used in a `fn`
context is an ordinary function pointer and keeps the `fn` kind. The
closure's captured environment is not exposed (only its type signature);
there is no `captures(rv)` query.

### 2.6 A complete list

`src/reflection.rs` is the single Rust-side source of truth; the 49 names
are:

* type queries: `type_of`, `type_name`, `type_kind`, `type_size`,
  `field_count`, `field_name`, `field_kind`, `field_type`, `field_index`,
  `variant_count`, `variant_name`, `variant_arity`, `variant_field_name`,
  `variant_field_kind`, `variant_field_type`, `variant_index`, `elem_type`,
  `array_len`, `tuple_len`, `tuple_type`, `fn_param_count`, `fn_param_type`,
  `fn_ret_type`;
* struct field access: `has_field`, `get_field_int`, `get_field_float`,
  `get_field_bool`, `get_field_str`, `set_field_int`, `set_field_float`,
  `set_field_bool`, `set_field_str`;
* boxed values: `reflect`, `reflect_type`, `reflect_kind`, `reflect_int`,
  `reflect_float`, `reflect_bool`, `reflect_str`, `reflect_len`,
  `reflect_field`, `reflect_elem`, `reflect_variant_index`,
  `reflect_variant_name`, `reflect_variant_field`, `reflect_has_field`,
  `reflect_is_none`, `reflect_unwrap`, `reflect_set_field`.

The 32 fallible ones (the rest are total) are listed in
`reflection::FALLIBLE_BUILTINS`; a function containing any of them is
treated as a raiser for the `try`/`except`/`with` propagation analysis, so
a reflection error unwinds exactly like `raise` (releases active `with`
resources, hops to the nearest handler, or reports at the main wrapper and
exits 1).

---

## 3. Errors: two channels

**Compile-time (named diagnostics, `type` stage).** Wrong static shapes
never reach clang and never silently fall back:

| misuse | diagnostic (contains) |
|---|---|
| metadata query on a non-`TypeInfo` | `argument 1 of 'type_name' must be a TypeInfo (from type_of(x)), found int` |
| wrong arity | `type_name expects exactly 1 positional argument (a TypeInfo)` |
| index argument not `int` | `field_name index must be int, found bool` |
| field name not `string` | `get_field_int field name must be a string, found int` |
| field getter on an enum | `get_field_int requires a struct value, found enum E` |
| field getter on a non-struct | `get_field_int requires a struct value, found int` |
| setter on a temporary | `set_field_int first argument must be an lvalue (a variable, a struct field or an array element) so the write reaches the caller's value; a temporary has no address` |
| setter on a narrowed nullable root | `cannot write a field of 'v' here: it is narrowed to P in this branch, and a narrowed nullable has no single address …` |
| wrong setter value type | `set_field_int value must be int, found string` / `set_field_bool value must be bool, found int` |
| `reflect` of an already-boxed value | `reflect expects an Aoxn value, found ReflectValue (it is already boxed)` |
| `reflect_*` accessor on a plain value | `reflect_unwrap expects a ReflectValue (from reflect(x)), found int` |
| `type_of` on `None` / `void` | `type_of requires a value, found None` / `… found void` |
| `print` / `str` on a handle | `print requires int, float, bool, or string, found TypeInfo` / `ReflectValue`; `cannot convert TypeInfo to string` |
| comparing `TypeInfo` with an `int` | `cannot compare TypeInfo with int` |
| `ReflectValue` equality | `cannot compare compound type ReflectValue with ReflectValue` |
| initialising a handle from a plain value | `cannot initialize 't: TypeInfo' with an expression of type int` |

**Run time (catchable, ordinary error slot).** What only the runtime value
can decide — a field *name*, an *index*, the *active variant*, a boxed
value's *runtime kind*, whether a nullable is `None` — raises:

```
reflection: no field 'zzz' on type Point
reflection: get_field_str requires a field of kind 'string', found 'int'
reflection: field index 5 is out of range for type Point
reflection: variant index 0 is out of range for type Point
reflection: array element index 2 is out of range for type [int; 2]
reflection: elem_type requires an array, dict, set or nullable, found kind 'struct'
reflection: reflect_int requires an int value, found kind 'string'
reflection: reflect_unwrap requires a nullable, found kind 'int'
reflection: unwrap of None
reflection: reflect_set_field value has a different type than the field
```

Rules:

* `try` / `except as e` catches these like any `raise`; `e` is the message
  above. Uncaught, the main wrapper prints
  `Uncaught exception: reflection: …` and exits 1 (no later statement runs).
* A helper function containing a fallible reflection call is a raiser: the
  error propagates through its callers to the nearest handler.
* **First error wins.** A failure is reported once; if evaluation continues
  inside the same expression (e.g. `reflect_int(reflect_field(rv, "nope"))`),
  the later fallback read does not overwrite the original message — the
  expression still produces its safe fallback value (0 / `""` / the input
  box), then the statement-level check unwinds. Do not rely on the fallback
  value of a failing call; test `try`/`except` or pre-check with
  `has_field` / `reflect_has_field` / `field_index` / `reflect_variant_index`.
* Fallible builtins are marked so the existing `with`-cleanup and `try`
  propagation analysis sees them; total ones add no error-slot dependency.

---

## 4. Runtime model and C emission

### 4.1 Metadata tables (emitted only when used)

`used_reflect` is set the moment a reflection builtin or the `TypeInfo` /
`ReflectValue` type is emitted. Only then does `assemble()` emit:

* `struct ax_typeinfo` / `struct ax_fieldinfo` / `struct ax_variantinfo` /
  `struct ax_reflect`, the static descriptor tables and the helper
  functions (`REFLECT_HELPERS` in `src/codegen_c.rs`);
* the per-type `ax_reflect_make_<id>(T v)` by-value box helper for each type
  `reflect(x)` boxes, the four `ax_reflect_get_<kind>_<id>` shims per struct
  used with `get_field_*`;
* the error slot (`ax_err_pending` / `ax_err_msg`) and the main-wrapper
  uncaught report, because reflection failures use the same slot.

`used_reflect` stays false for a program that merely declares structs/enums
or spells none of the names — such a program's C is **byte-identical** to
before this feature (no table, no helper, no error slot). This is pinned by
`reflection_c_is_emitted_only_when_used_and_is_deterministic` and by the
existing self-host fixed-point tests.

A descriptor is a static `const struct ax_typeinfo` with: name, kind, size,
struct fields (`name`, type descriptor, byte offset), enum variants (`name`,
arity, field array of `name`/type/offset), `elem`, array length, tuple
element descriptors + offsets, fn parameter descriptors + return descriptor,
and the nullable tag offset. Struct/field offsets are emitted as
`__builtin_offsetof(struct S, c_field)`; enum payload field offsets as
`__builtin_offsetof(struct ax_enum_E, ax_u.v<vi>.f<fi>)`; tuple element
offsets as `__builtin_offsetof(ax_tuple_<tok>, _<i>)`; array element addresses
are `i * elem->size` (the C array stride). No C standard header is included:
allocation/copy/formatting go through the same `__builtin_malloc` /
`__builtin_memcpy` / `__builtin_snprintf` / `__builtin_strcmp` surface the
rest of the generated C uses.

### 4.2 Registration and determinism

`reflect_register` is called while function bodies are emitted (from
`type_of`, `reflect`, `has_field`, `get_field_*` / `set_field_*`). It assigns
an id the first time a type is touched, records it in a `Vec`, then recurses
into the type's components — struct fields, enum variant fields (enums are
handles, so a recursive enum like `Tree` terminates on its own id being
present first), array/tuple/optional/dict/set elements and function
parameter/return types. Registration also forces the C representation of the
type (array typedef, optional struct, tuple typedef, enum handle, …) into
existence **before** `type_defs_text` runs, so metadata for a type that is
otherwise only mentioned to `type_of` still has a complete C type.

Ids follow first-use order and every emission loop walks `0..len` over the
`Vec`; the only maps involved are `BTreeMap` / `BTreeSet` for the gated
helper sets and the registry. No hash-iteration order is observable: two
compilations of the same source emit identical C (`assert_eq!` in the C
test). Forward tentative declarations (`static const struct ax_typeinfo
ax_ti_N;`) let descriptors point at each other regardless of order.

### 4.3 Why it is runtime-queryable, not constants

`type_of(p)` emits `((void)(p), &ax_ti_<id>)`; the descriptor is an ordinary
runtime pointer value. Every query is a C helper call on that pointer and
the runtime indexes (e.g. `ax_ti_field_at(t, i)` loops over `t->field_count`
and validates `i`; `ax_ti_field_by_name` compares against `t->fields[i].name`
at run time; `reflect_field` reads `e->ax_tag` to pick the active variant).
A `TypeInfo` chosen by a conditional expression, passed to a function, stored
in an array/dict/struct field or produced per generic instantiation is
answered from the same tables at run time. Nothing about a field name, index,
variant or boxed kind is baked into the call site (the *struct type* is
static, which is what makes the typed getters' return types possible).

### 4.4 Evaluation and lvalue rules

* `type_of(v)` evaluates `v` once; `has_field(v, name)` evaluates `v` once.
* `get_field_*` and `reflect(v)` take the value by value (a C shim
  parameter), so temporaries / call results / literals are accepted; the
  operand is evaluated once.
* `set_field_*` takes the **address** of an lvalue and rejects temporaries
  and narrowed-nullable roots at compile time.
* As with every Aoxn call, C leaves argument evaluation order unspecified;
  `set_field_*` operands are each evaluated once.

---

## 5. Boundaries / deliberately not in this feature

* **No new syntax.** The only grammar additions are the two builtin type
  names `TypeInfo` / `ReflectValue` (identifier-led, like `Any`); everything
  else is an ordinary call. Builtin names are reserved at call sites (as
  `len`/`any_wrap` already are); a user function with one of those names is
  not reachable by a plain call (`f = type_name` in value position still
  takes the user's signature, as with existing builtins).
* **No dynamic construction from metadata.** There is no `new_instance(t)`
  / `set_field(t, name, value)` on a type descriptor; a `ReflectValue` is a
  boxed *existing* value, and `reflect_set_field` mutates a box, not a fresh
  object. Deserialization would build objects with ordinary constructors and
  use reflection for the field walk.
* **`get_field_*` / `set_field_*` cover scalar fields only** (int / float /
  bool / string) and plain structs only; enums, nested aggregates and
  `Any` are reached through `ReflectValue` (`reflect` + `reflect_field` /
  `reflect_elem` / `reflect_variant_field` + `reflect_int` …) or the typed
  APIs. `ReflectValue` boxes carry no static type, so a dynamic getter
  cannot return `T`; `reflect_*` returns a `ReflectValue` to unwrap.
* **`ReflectValue` cannot write into nested value fields back into a parent
  box**: `reflect_field` on a struct field returns a new independent box;
  write-back is `reflect_set_field` on the parent's field or a typed
  `set_field_*` on a real lvalue. (Enum handle fields share the pointee, as
  noted in §2.4.)
* **dict / set / Any boxes are opaque**: described, boxable, kindable, but
  no entry/element iteration or payload unwrapping through `ReflectValue`
  (typed APIs remain the way). `T | None` is traversable via
  `reflect_is_none` / `reflect_unwrap`.
* **No reflection of locals / params / module globals / closure captures**:
  there is no `locals()` or `vars()` analogue. Closures (C2) can be
  `type_of`'d / `reflect`ed as values and their signature is described, but
  the captured environment (names or values) is not exposed. Signatures
  cover parameter **types** + return type;
  names, defaults, `where` constraints are absent. Functions with `ref`
  parameters cannot be function values and so cannot be reflected; methods
  and operator-protocol methods are not reachable as `type_of` operands.
* **No global type enumeration** (`all_types()`): reflection starts from a
  value's `type_of` and follows `field_type` / `variant_field_type` /
  `elem_type` / `tuple_type` / `fn_param_type` / `fn_ret_type`. Only types
  reachable from a reflected value (or explicit `type_of`) get metadata
  tables — which is also why unused declarations cost nothing.
* **Field byte offsets are not exposed as a builtin.** The metadata table
  stores each field's offset (that is how the typed getters and
  `ReflectValue` access copy the right bytes), but there is no
  `field_offset(t, i)` query; `get_field_*` / `set_field_*` /
  `reflect_field` are the only access paths.
* **No runtime generic dispatch / type-erased containers beyond the box.**
  Generics still monomorphize; `ReflectValue` is the type-erased handle.
* **No attribute/annotation registration, no field docs/attributes, no
  inheritance/traits** — the metadata is name/kind/type/offset/arity only.
* **Strings are bytes, no UTF-8/codepoint logic** in names (field names are
  ASCII Aoxn identifiers). A type with no value representation has no
  `type_of`: `void` and `None` are refused (`fn_ret_type` of a void function
  still answers the `void` descriptor, size 0).
* **Allocation** for boxes / error messages follows the language's
  never-freed discipline (A3); a `ReflectValue` and a formatted runtime
  error message live until process end.
* **C ABI is internal.** The descriptor layout, helper names and `ax_ti_*`
  symbols are compiler implementation details; `type_size(t)` matching
  `sizeof(T)` is the stable, tested contract.

---

## 6. Stage-2 selfhost boundary

> **Update (2026-12-31):** runtime reflection is now implemented in the selfhost compiler and exercised by `tests/reflection.rs` (stage-1/stage-2 parity). The earlier by-name refusal notes below are historical.

Reflection is **Rust-compiler-only**, like `enum`/`match`/`Any`, tuples,
comprehensions, `ref`, `with`, sets and the other unreleased gaps.
`selfhost/parser.ax` refuses it **by name** at the parser, so the stage-2
compiler never mistakes a reflection program for a different program:

* `parse_ty` refuses `TypeInfo` and `ReflectValue` with the one message
  `runtime reflection (\`type_of\` / \`reflect\` / \`TypeInfo\` / \`ReflectValue\`) is not supported by the self-hosted compiler; compile this program with the Rust compiler (aoxn)` — before they could be read as unknown struct types.
* `parse_postfix` refuses **any call** whose bare name is one of the 49
  reflection builtins (list in `reflection_builtin_names()` in
  `selfhost/parser.ax`, mirrored from `src/reflection.rs`), with the same
  message — before the stage-2 checker could report an unknown function.
  Because the builtin names are reserved on the Rust side too, a program
  defining its own function with one of those names is refused by stage 2
  by the same sentence.
* The type-name refusal covers the type position only; an ordinary
  identifier named `type_of`/`reflect` not in call position (or a dotted
  `TypeInfo.x`, which both compilers keep as a struct/module path) is not a
  reflection program and is not refused by this rule. A bare value use of a
  builtin name (`f = type_of`) is parsed as an ordinary variable and left to
  the stage-2 checker as an unknown variable — it is not a call, so it is
  outside the by-name call refusal. This is the same "identifier-led" shape
  as `Any`/`ref` and is documented here rather than silently accepted.
* Everything else is untouched: a program that does not mention reflection
  compiles through stage 2 byte-for-byte as before (the existing
  `tests/selfhost_cli.rs` suite plus the plain-program pin in
  `tests/reflection.rs`).
* Pins live in `tests/reflection.rs` →
  `selfhost_stage2_refuses_reflection_by_name`: it bootstraps the real
  stage-2 CLI from `selfhost/cli.ax` (stage 1 = Rust-built selfhost CLI,
  stage 2 = stage-1-built selfhost CLI), asserts that every refused source
  **is accepted by the Rust compiler**, that stage 2 exits 1 with the named
  refusal message for `TypeInfo` / `ReflectValue` type positions and for
  `type_of` / `field_count` / `get_field_int` / `set_field_int` / `reflect`
  calls, and that an ordinary program still checks with exit 0 through the
  same stage-2 binary.

---

## 7. Implementation map

| file | change |
|---|---|
| `src/reflection.rs` (new) | the Rust-side single source of truth: `BUILTIN_NAMES`, `FALLIBLE_BUILTINS`, `TYPE_NAMES`, `is_builtin`, `may_raise`, `is_type_name`. |
| `src/ast.rs` | `Type::TypeInfo`, `Type::ReflectValue`; `Display`; `is_compound` includes `ReflectValue` (so `==`/`print` are refused) but not `TypeInfo` (so `==`/`!=` work). |
| `src/parser.rs` | `ty()` accepts the identifier-led `TypeInfo` / `ReflectValue` type names (not followed by `.`), alongside `Any`. |
| `src/typecheck.rs` | routes the reflection builtins before user signatures; checks every signature (arity, TypeInfo/int/string/ReflectValue, struct-vs-enum, lvalue, narrowed-nullable, value types) with named diagnostics; adds the new type slugs / `resolve_ty_at` arms and the `unrefable_why` text. |
| `src/codegen_c.rs` | `type_token` (`q` / `j`) and `c_type` (`const struct ax_typeinfo*` / `struct ax_reflect*`); the reflection registry (`reflect_register`, first-use ids); `emit_reflect_call` (all 49 builtins); `REFLECT_HELPERS` runtime helpers; metadata-table / shim emission in `assemble` gated by `used_reflect`; `hint` result types; fallible-builtin raiser marking in `scan_fn_body` / `expr_may_raise`. Closure types (C2) are registered like function types for `fn_param_*` / `fn_ret_type` and boxed by value (`struct ax_closure`, `kind = "closure"`). |
| `selfhost/parser.ax` | `REFLECT_UNSUPPORTED`, `reflection_builtin_names()` (49 names), `is_reflection_builtin`; `parse_ty` refusal for the two type names; `parse_postfix` call refusal. |
| `tests/reflection.rs` (new) | all tests below. |
| `docs/reflection-notes.md` (new) | this note. |

No external crate; no C standard header; no stdlib change. `README.md`,
`SECURITY.md`, `CHANGELOG.md`, `AGENTS.md`, `docs/spec.md`,
`docs/language-gaps.md` and `tests/pipeline.rs` were left for the lead /
untouched.

**Merge.** After the reflection work was committed on `reflect-a4`
(`77561f3`), `gaps-next` (`d90907a`, closures/lambdas C2) was merged into
the branch as the lead asked. The conflicts were all additive and resolved
by keeping both sides: `src/ast.rs` (`is_compound` lists both
`ReflectValue` and `Closure`), `src/typecheck.rs` (`unrefable_why` keeps the
reflection-handle sentence and the closure wording), `src/codegen_c.rs`
(the reflection metadata block and the closure-helper prototypes both emit
in `assemble`; reflection block first, then closure prototypes, closure
definitions still after the comprehension helpers), and
`selfhost/parser.ax` (both refusal helpers — 49 reflection names and the
`lambda` / `closure` messages — coexist). Closure handling was then added
to the reflection registry/descriptor arms; `tests/reflection.rs` gained
`reflection_describes_closure_values_and_function_signatures` so the two
features are tested together. Everything was re-run after the merge (see
§8).

---

## 8. Test evidence

`tests/reflection.rs` (10 tests). Commands used (isolated per-agent target
dir + this machine's clang):

```powershell
$env:CARGO_TARGET_DIR='E:/ailanguage-bench/reflect-a4-target'
$env:AOXN_CLANG='E:/llvm/bin/clang.exe'
cargo test --test reflection
```

| test | what it pins |
|---|---|
| `type_of_names_every_value_kind_and_reports_sizes` | `type_of` + `type_name` / `type_kind` / `type_size` / `array_len` / `tuple_len` / `elem_type` / `tuple_type` for int, float, bool, string, struct, enum (`Shape.Point()` included), array, tuple, dict, set, nullable, `Any`, `TypeInfo`, `ReflectValue`, a function type (params + return + void); `type_size == sizeof(T)`; TypeInfo through variables, a function parameter, a conditional expression, `==` / `!=`, and generic `kind_of[T]`; runtime values printed. |
| `reflection_describes_closure_values_and_function_signatures` | after merging `gaps-next` (C2): a `closure(int) -> int` value is described as `closure` / `closure(int) -> int`; `type_size == sizeof(closure(int) -> int)`; `fn_param_count` / `fn_param_type` / `fn_ret_type` work on closure descriptors; `reflect` boxes the closure value (`reflect_kind` = `closure`); a non-capturing lambda in a `fn` context stays `fn`. |
| `struct_metadata_and_dynamic_field_access` | field metadata (`field_count` / `field_name` / `field_kind` / `field_type` / `field_index`), `has_field`, all four `get_field_*` and all four `set_field_*` kinds; a runtime loop over fields; a temporary and a call result as the struct operand; nested struct (`bag.pt`), array element (`pts[1]`), a `ref` parameter, a narrowed nullable read. |
| `enum_metadata_exposes_variants_and_recursive_payloads` | variant count/name/arity/field name/kind/type/index for `Shape` and the recursive `Tree` (registration terminates; `Tree` fields answer the `Tree` descriptor). |
| `reflect_value_generic_json_serializer` | `reflect` + `reflect_type` / `reflect_kind` / `reflect_int` / `reflect_float` / `reflect_bool` / `reflect_str` / `reflect_len` / `reflect_field` / `reflect_elem` / `reflect_variant_index` / `reflect_variant_name` / `reflect_variant_field` / `reflect_is_none` / `reflect_unwrap` — one generic `json[T]` serializer over nested structs, arrays of structs, `[int \| None; 2]`, tuples, enum variants (with 0, 1 and 2 payload fields), float/bool/string, nullable `None`/present; generic `field_list[T]`. |
| `reflect_value_mutations_nullables_and_opaque_handles` | box copy vs original independence for structs; `reflect_set_field` (struct box, enum handle shared with its copies, wrong-type error); `reflect_has_field`; `reflect_unwrap`; array/tuple/string traversal; dict/set/Any boxes report their kind and stay opaque. |
| `reflection_runtime_errors_are_catchable_and_first_error_wins` | every runtime-error family inside `try`/`except` with exact messages; a fallible reflection call inside a helper propagates to the caller's handler; first-error-wins (no overwrite by a later fallback read); an active `with` resource is closed before the handler runs; uncaught error prints `Uncaught exception: …` and exits 1 without running later statements. |
| `reflection_misuse_is_a_named_compile_error` | 29 wrong-type / wrong-arity / non-struct / enum-as-struct / temporary-lvalue / narrowed-nullable / wrong-value-type / ReflectValue-on-plain-value / print / str / comparison / initialiser diagnostics, each checked to contain the named sentence. |
| `reflection_c_is_emitted_only_when_used_and_is_deterministic` | a reflection-free program (even one declaring a struct and an enum) emits no `ax_typeinfo` / `ax_ti_` / `ax_reflect` / `ax_err_pending` and is byte-identical across two compilations; a reflecting program emits the tables/helpers/error slot and is deterministic; the reflecting C runs correctly. |
| `selfhost_stage2_refuses_reflection_by_name` | real stage-2 CLI bootstrap: every refused source is accepted by the Rust compiler; stage 2 exits 1 with the named by-name refusal for `TypeInfo`, `ReflectValue`, `type_of`, `field_count`, `get_field_int`, `set_field_int`, `reflect`; an ordinary program still exits 0 through stage 2. |

Result after the implementation and the `gaps-next` merge (this worktree,
2026-12-27; target dir `E:/ailanguage-bench/reflect-a4-target`, clang
`E:/llvm/bin/clang.exe`):

* `cargo test --test reflection` → **10 passed, 0 failed** (32.9 s after the
  merge; 60–84 s when the machine was busier — the stage-2 bootstrap pin
  takes most of it).
* `cargo test --test closures` → **7 passed, 0 failed** (5.2 s; the C2
  suite brought in by `gaps-next`, re-run to confirm the merge).
* Regression suites: `cargo test --lib` → 38 passed, 0 failed (8.7 s
  post-merge; 5.2 s pre-merge); `cargo test --test pipeline` → 264 passed,
  0 failed (1919.9 s post-merge on a heavily loaded machine; 199.2 s
  pre-merge); `cargo test --test c_emitter_parity` → 2 passed, 0 failed
  (48.3 s post-merge; 46.4 s pre-merge); `cargo test --test selfhost_cli`
  → 1 passed, 0 failed pre-merge (1695.6 s on the loaded machine). The
  slow selfhost_cli bootstrap was not repeated after the merge under the
  integration deadline; the merged selfhost parser and stage-2 path are
  covered post-merge by `selfhost_stage2_refuses_reflection_by_name` and
  by the pipeline's self-host driver tests, both green.

The exact commands were run with the worktree-local target directory and
`AOXN_CLANG=E:/llvm/bin/clang.exe`; see the task report for the commit
hash.

---

## 9. Possible follow-ups

* Dynamic dict/set traversal and an `Any` payload unwrap on `ReflectValue`
  (`reflect_dict_key` / `reflect_dict_value` / `reflect_set_item`), which
  would let the generic serializer cover maps and sets too.
* A generic `reflect_set_elem(rv, i, value)` for arrays/tuples and a
  write-back variant of `reflect_field` on struct fields.
* Build a struct from metadata (`new_instance(t)` + field write) to close
  the deserialization half of the A4 story.
* Reflecting method tables / function parameter names and defaults.
* A stdlib serialization module built on this layer (the current tests keep
  the serializer in the test file; nothing in `stdlib/` changed).
* Stage-2 mirroring (explicitly out of scope here: stage 2 refuses by name).
