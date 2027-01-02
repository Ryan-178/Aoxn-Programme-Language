# Aoxn Language Specification (v0.58.0)

Aoxn is an AI-native, statically typed, ahead-of-time compiled language with a
Python-style syntax. Design goals: minimal syntax, explicit semantics, native
(C++-class) speed via clang-compiled C, self-hosting core libraries, and
machine-friendly tooling (JSON diagnostics, dumpable C text).

The surface syntax tracks Python closely: the same operators, the same
control-flow shapes, the same indentation rules. Where Aoxn deliberately
differs (strict static typing, value semantics, no implicit numeric mixing)
the deviation is called out explicitly below.

## Layout rules (Python-style)

- Blocks are defined by **indentation**, not braces. Any consistent width works;
  a tab counts as 4 columns.
- Statements end at a line break; no semicolons. `;` is a syntax error.
- `#` starts a comment (to end of line). Blank and comment-only lines are ignored.
- Inside `(...)` a line break is ignored (implicit line joining) — call
  arguments may span lines, trailing commas allowed. Since v0.40.0 the same
  holds inside `{...}` (a dict literal may span lines).
- A single simple statement may follow `:` on the same line
  (`if n < 2: return n`). Compound statements (if/while/def) cannot.

## Types

| Type     | Meaning                  | Backend       |
|----------|--------------------------|---------------|
| `int`    | signed 64-bit integer    | C `long long` |
| `float`  | 64-bit IEEE float        | C `double`    |
| `bool`   | `True` / `False`         | C `int`       |
| `string` | immutable byte string    | ptr to NUL-terminated bytes (heap when built, static when literal) |
| `void`   | absence of a value       | (function return only) |
| `[T; N]` | fixed-size array, N > 0  | C struct wrapping `T data[N]` |
| `(T1, T2, ...)` | fixed tuple, two or more elements (v0.56.0) | generated C struct (`ax_tuple_<tokens>`) |
| `dict[V]`| string-keyed map of V (v0.40.0) | heap handle (`struct ax_dict_V*`) |
| `set[T]` | insertion-ordered set of int/float/bool/string (v0.56.0) | heap handle (`struct ax_set_T*`) |
| `generator[T]` | lazy, single-pass generator handle yielding `T` (v0.56.0, C3) | heap handle (`ax_gen*`; frame + step function) |
| `T \| None` | nullable T; the only union form (v0.40.0) | carrier struct (value + tag) |
| `fn(A, ...) -> R` | function pointer (v0.40.0) | raw address |
| `closure(A, ...) -> R` | callable value carrying a captured environment (v0.56.0) | two-word value: code pointer + heap environment |
| `ref T` | non-escaping reference to one live `T` (v0.56.0) | C `T*` — a parameter or a local binding only |
| `Any` | runtime-tagged scalar box: int/float/bool/string (v0.56.0) | heap handle (`struct ax_any*`) |
| `TypeInfo` | runtime type descriptor (v0.56.0, A4) | `const struct ax_typeinfo*`; `==`/`!=` only |
| `ReflectValue` | boxed value + descriptor for dynamic traversal (v0.56.0, A4) | heap handle (`struct ax_reflect*`) |
| `Name`   | struct (see below)       | generated C struct |
| `enum Name` | tagged union of variants (v0.56.0; declared with `enum`) | heap handle (`struct ax_enum_Name*`) |

No implicit conversions. `int` and `float` never mix silently; `%` is
int-only, and so are the bitwise/shift operators (`&`, `|`, `^`, `~`, `<<`,
`>>`).
**Division is defined for every input (v0.56.0).** Integer `/` and `%` with
a zero divisor raise `division by zero` / `modulo by zero` through the ordinary
error slot, so `try`/`except` catches it and an uncaught one is one report +
exit 1 (never a hardware fault); `MIN / -1` wraps to `MIN` and `MIN % -1` is
0. Float `/` with a zero divisor answers IEEE-754 `inf` (sign from the
operands' sign bits) or `NaN` for `0.0 / 0.0`. The checked helpers
(`ax_idiv`/`ax_imod`/`ax_fdiv`) are emitted only when a division appears, so a
program without one emits unchanged C. **Signed integer overflow wraps**
(two's-complement, via clang `-fwrapv`), so a wrapping counter or hash is a
specified program rather than undefined behaviour.
Array indexing is **unchecked** (C-style).

## Arrays

```Aoxn
a = [10, 20, 30]              # inferred [int; 3]
xs: [int; 4] = [1, 2, 3, 4]   # annotated
m: [[int; 2]; 3] = [[1, 2], [3, 4], [5, 6]]   # nested
a[1] = 99                     # element assignment
print(len(a))                 # 3 (compile-time constant)
```

- Literals are non-empty; all elements must share one type (compounds allowed:
  arrays of structs, arrays of arrays).
- Indexing is 0-based with an `int`; **no bounds checking** (out-of-bounds is
  undefined behavior, like C).
- `len(x)` requires an array and returns its (static) length as `int`.

## Structs

```Aoxn
struct Point:
    x: int
    y: int

p = Point(x=1, y=2)     # construct: every field, by name, exactly once
p.x = 10                # field assignment
d = p.x + p.y           # field access
```

- Fields are declared in an indented block; each needs a type annotation.
- Structs may reference structs defined later (forward references) and may
  contain arrays/other structs. A struct **cannot contain itself**, directly
  or indirectly.
- Construction requires all fields, by name, in any order; types must match.
- Struct and function names share one namespace.

## Strings

```Aoxn
s = "hello" + ", " + "world"   # concatenation (runtime malloc + memcpy)
print(s)                       # hello, world
print(len(s))                  # 12 (bytes)
print("abc" == "abc")          # true
print("apple" < "banana")      # true (byte-wise lexicographic)
```

- `+` concatenates two strings (only strings can be concatenated).
- All six comparison operators work on `(string, string)` via byte-wise
  `strcmp` semantics; `len(s)` is the byte length.
- **Escapes (v0.42.0): six of them** — `\n`, `\t`, `\r`, `\0`, `\\`, `\"`.
  Anything else is a lex error naming the escape. `\r` exists because HTTP/SSE
  framing is CRLF and every layer that needed a carriage return had been
  writing byte 13 through `store_u8`; `\0` exists because a byte buffer needs a
  way to spell a NUL. **`\0` does not make a string binary-safe**: `len()` is
  `strlen`, so everything after the NUL is invisible to the string builtins —
  use it for buffers you then address with `as_ptr`/`store_u8`.
- Strings are **immutable**. Literals live in static storage; concatenation
  results are heap-allocated. In a GC-enabled build (`aoxn run`/`build`/`test`;
  see [Memory management](#memory-management-v0560-language-gaps-a3))
  unreachable string blocks are reclaimed conservatively; in GC-free builds
  (`aoxn c` + manual clang, or `AOXN_NO_GC=1` on either driver) they are
  never freed. Immutability makes sharing/aliasing sound either way.
- Strings may appear in struct fields, array elements, parameters, and
  returns; copies share the underlying bytes (safe: immutability).
- String indexing, slicing and iteration are byte-based (v0.51.2), not a `char`
  or Unicode-character type: `s[i]` returns a one-byte string, negative indices
  count from the end, and out-of-range indexing returns `""`. Slices clamp bounds
  and may have open ends. Arrays are not sliceable; their length is in the type.

## Loops

```Aoxn
while cond:
    ...

for i in range(n):            # 0, 1, ..., n-1
for i in range(a, b):         # a .. b-1
for i in range(a, b, step):   # step may be negative (step != 0)
for x in arr:                 # iterate array elements (each copied into x)
```

- `range(...)` takes 1..3 `int` arguments; start/end/step are evaluated once
  at loop entry (Python semantics). A zero step loops forever (undefined, not
  checked).
- `for x in arr` gives the loop variable the array element type.
  `for c in s` walks one-byte strings; `for k in d` walks dict string keys in
  insertion order. These are not Unicode codepoint or arbitrary iterator loops.
- The loop variable follows normal binding rules (first use declares; the
  type is fixed thereafter).
- `break` exits the innermost loop; `continue` jumps to the next iteration.
  Both are errors outside a loop.

## f-strings

```Aoxn
name = "Aoxn"
print(f"hello {name}, {1 + 2}, {True}")   # hello Aoxn, 3, true
print(f"braces: {{literal}}")             # braces: {literal}
```

- `{expr}` embeds any expression whose type is `int`, `float`, `bool`, or
  `string`; the expression may contain string literals and nested calls.
- `{{` and `}}` produce literal braces.
- f-strings desugar to string concatenation via the `str()` builtin:
  ints format as decimal, floats as `%f` (6 decimals), bools as
  `true`/`false`.
- `{expr:spec}` sets a format specifier (v0.56.0). The spec is literal
  text and applies to `int` and `float` values only:
  - float: `[sign][0][width][.precision](f|e|E|g|G)` — `{x:.2f}`,
    `{x:+10.2f}`, `{x:g}` (the default precision is 6, the default kind `f`);
  - int: `[sign][0][width](d|x|X|o|b)` — `{n:08x}`, `{n:X}`, `{n:o}`,
    `{n:05b}` (the default base is `d`).
  `+` / space are sign flags and are rejected on `x`/`X`/`o`/`b` (the value
  is unsigned there); an int takes no `.precision`. `{x:}` is plain `str`.
  Anything else (`%`, `,`, alignment, nested fields, a non-literal spec) is
  a compile error. The spec is parsed and the C format is REBUILT from the
  parsed fields, so a spec can never inject text into the generated C.

## Generic functions

```Aoxn
def sort[T, N](arr: [T; N]) -> [T; N] where T: Ord:
    result = arr
    for i in range(N):
        for j in range(N - 1 - i):
            if result[j] > result[j + 1]:
                t = result[j]
                result[j] = result[j + 1]
                result[j + 1] = t
    return result

# several array lengths in one signature (v0.56.0, language-gaps B5)
def zip_sum[T, N, M](a: [T; N], b: [T; M]) -> int:
    return N + M

sort([3, 1, 2])       # T = int,   N = 3
sort([1.5, 0.5])      # T = float, N = 2
sort(["b", "a"])      # T = string, N = 2
zip_sum([1, 2], [3, 4, 5])   # N = 2, M = 3 -> 5
```

- Type parameters (`T`) and array-length parameters (`N`) are declared in
  `[...]` after the function name. **More than one length parameter is
  allowed** (`def zip_sum[T, N, M](a: [T; N], b: [T; M])`) since the
  v0.56.0 B5 batch: each `[T; N]` names its own length, and the two
  lengths are inferred independently from the arguments (so `[1, 2]` and
  `[3, 4, 5]` may differ in length in one call). A length parameter is any
  type parameter that appears in a `[T; N]` position; up to 16 per function.
- **`where` constraints** (v0.56.0, language-gaps B5):
  `def sort[T, N](arr: [T; N]) -> [T; N] where T: Ord` requires a capability
  on a type parameter. Supported capabilities: `Eq` (int/float/bool/string,
  or a struct with `op_eq`), `Ord` (int/float/string, or a struct with
  `op_lt`), `Add` `Sub` `Mul` `Div` `Neg` (int/float, or a struct with the
  matching `op_*` protocol method), `Mod` (int, or `op_mod`), `Print`
  (int/float/bool/string). A constraint is checked at every instantiation
  against the concrete type bound to the parameter; an unsatisfied one is a
  `type` error naming the constraint, the parameter and the type. The body
  is checked as before (the constraint does not by itself change operator
  resolution; it is a caller-side promise the body's own checking verifies).
- Monomorphization: every distinct (type, length) combination at a call site
  produces a dedicated instance at compile time; arguments are unified
  against the declared parameter types (inferred — no explicit type
  arguments). The instance name suffixes are the type slugs then one length
  per length parameter, in order (`zip_sum.i.2.3`).
- Each length parameter is a compile-time `int` constant inside the body
  (`range(N)`, `N - 1`, `M`).
- Operations on `T` are checked per instance: `sort` requires `<` on `T`
  (int, float, string work; structs do not — unless they declare `op_lt`).
- Generic functions cannot be `main` or `extern`.
- A `ref T` parameter (v0.56.0, see
  [References](#references-v0560)) unifies `T` with the **object** type:
  `def swap[T](a: ref T, b: ref T)` is one body for every type. `T` itself
  never binds to a reference — `id(ref x)` for `def id[T](x: T)` is an error.
- Multiple array-length parameters and `where` constraints are mirrored in the
  self-hosted compiler (`tests/selfhost_cli.rs`, `tests/c_emitter_parity.rs`);
  residual element-type edges are listed in [selfhost notes](selfhost.md).

## Value semantics (arrays and structs)

Assignment, parameter passing, and returns **copy** the whole aggregate value
through generated C structs and explicit copies. Nothing is shared
implicitly and there is no default reference semantics. The two explicit ways
to reach an object instead of a copy leave what `=` means untouched:
`addr_of(x)` (v0.56.0) yields a raw address for the load/store builtins,
and a `ref T` **parameter** or **binding** (v0.56.0, see
[References](#references-v0560)) names one live object for the scope it
is declared in — `b = a` is still a copy, and a `ref` can never be stored,
returned, or left behind. Raw-memory builtins and function pointers exist,
but do not turn an aggregate assignment into shared reference semantics:

```Aoxn
b = a          # b is an independent copy
b[0] = 99      # does not change a
data: [int; 50000] = [0] * 50000    # Python-style replication
```

## Program structure

A program is a list of `import`, `struct`, `def`, and `extern def`
declarations; execution starts at `main`.

```Aoxn
import * from "stdlib"                # the installed standard library

extern def sqrt(x: float) -> float    # C runtime function (FFI), no body

def main() -> int:
    print(sqrt(2.0))                  # 1.414214
    return 0
```

- `extern def` declares a bodyless function resolved at link time from default
  or explicitly linked libraries. Two `extern def` declarations of the same
  C symbol with an identical signature (return type, parameter types and
  generic header) in different modules are one binding and do not conflict
  when both modules are imported; differing signatures are `E_RESOLVE_001`.
  Externs cannot be named `main`, be generic,
  take void or `ref` parameters, or have default parameters. A `fn(...) -> ...`
  parameter is a real C function-pointer parameter (v0.56.0): the C
  prototype spells it with the parenthesised declarator and a call passes the
  function's address, so `qsort` and other callback-taking C APIs need no
  `to_int` cast. Supported scalar mappings are documented under C
  interoperability below; function-pointer returns are covered by native tests.
  The checker does not uniformly reject aggregate extern signatures, but
  acceptance is **not** a guarantee of matching arbitrary C struct-by-value
  ABI. No header importer or variadic ABI is provided.
- **Imports** load another file and decide what of it enters scope. The
  Python spellings and the Aoxn-native ones are interchangeable:
  ```Aoxn
  import util                     # bind the module: util.helper()
  import util as u                # ...under another name: u.helper()
  from util import *              # merge every top-level name
  from util import helper         # merge just this one
  from util import helper as h    # merge it under another name
  import "./util.ax"              # the whole module (W1-S3's removed form, back)

  import * from "./util.ax"            # == from util import *
  import { helper } from "./util.ax"   # == from util import helper
  import cfg from "./cfg.ax"           # == from cfg import cfg
  ```
  A **named** import brings in exactly what it lists; anything else stays out
  of scope, and referring to it is an error (v0.43.0 — before that the list
  was parsed and ignored). A **module** binding is a namespace, not a value:
  `m.f(...)` and `m.Type` work, `x = m` does not. Two modules may both define
  `f` as long as they are reached through their modules; star-importing both
  into one scope is a conflict, because the name would have two meanings —
  except identical-signature `extern def` declarations, which name the same
  C symbol and merge. Importing the same origin through a diamond is not a
  conflict. Missing selective-import names, duplicate module aliases and
  duplicate top-level definitions are reported by both drivers as
  `E_RESOLVE_001` (resolve stage).

  Paths starting `./` or `../` resolve relative to the importing file, with
  extension completion (`.ax`/`.ts`/`.tsx`/`.rs`, `index.<ext>`). An **unquoted**
  specifier additionally looks in the importing file's own directory first, so
  `import util` finds the `util.ax` beside it, the way Python finds a sibling
  module; failing that it is resolved as a package import under
  `aox_modules/` (through the package's `aoxn.toml` `[project]` `main` /
  `exports`, or a legacy `aoxn.json`), then
  against the **installed standard library** (v0.30.0), where `stdlib` means
  the stdlib directory and `stdlib/ui` a module inside it — `$AOXN_STDLIB`,
  else `$AOXN_HOME/lib/stdlib`, else the checkout, so a program written
  against an installed toolchain compiles from any directory (see
  `docs/install.md`). A **quoted** specifier skips the sibling probe and
  resolves exactly as it always has. A project-local package always wins.
  Dots are the subpath separator, so `stdlib.net.json` is `stdlib/net/json`.
  Each file is included exactly once (canonical path); circular imports are
  compile errors. `Aoxn run main.ax` alone is enough — imports pull in
  dependencies.
- Multiple entry files on the command line (`Aoxn build a.ax b.ax`) are also
  merged, with import resolution applied to each.

`main` returns `int` (process exit code) or `void` (exit 0).

## CSS assets (v0.34.0)

A `.css` file reached through `import` is a **build asset, not source**. It is
diverted before any front end sees it and never reaches the lexer:

```Aoxn
import * from "./style.css"       # bundled into styles()

def main() -> int:
    print(styles())               # the whole bundle, as one string
    return 0
```

- `styles() -> string` — every plain stylesheet, `@import`s inlined in order,
  comments and redundant whitespace removed.
- `styles_fingerprint() -> string` — the `<16 hex>.css` name the bundle is
  **emitted under**, stable for identical input, for `<link>` cache-busting.
- A `*.module.css` file has its class names hashed (seeded by the file's own
  path) and is **not** joined into the bundle; it generates
  `<stem>_class(name: string) -> string` instead. An unknown name is `""`.
- `url(...)` pointing at a local file is fingerprinted and rewritten to the
  emitted name; `data:`, absolute, protocol-relative and `#fragment`
  references pass through, as does a target that does not resolve (with a
  warning).
- In TypeScript, `import styles from "./page.module.css"` binds `styles` to a
  synthesized struct, so `styles.title` is a typed string read. (Aoxn has no
  function pointers, so there is no namespace object: the binding is rewritten
  at the use site into a call on the generated accessor.)

`Aoxn build --emit-assets <dir>` writes the bundle, each stylesheet and every
`url()` target beside the executable; the stdlib's `exe_dir()` /
`asset_path(styles_fingerprint())` locate it at run time, which keeps the
executable relocatable. `--tailwind` generates a documented utility subset
into the bundle.

Minification is deliberately conservative — comments and whitespace only, no
selector merging or reordering — so the emitted text is a pure function of the
source. Class rewriting is context-aware: a `.` inside a string literal, an
`@media` prelude, or a declaration value is not a selector and is left alone.

Stylesheets, `@import`ed partials and `url()` targets all participate in the
build cache. Errors report stage `asset`. See
[`css-assets.md`](css-assets.md) for the full reference.

## Rust interoperability (v0.55.0-snapshot-5)

A `.rs` file reached through `import` is compiled by **rustc** and its
`#[no_mangle] extern "C"` functions are bound as ordinary `extern def`
declarations:

```Aoxn
import * from "./native.rs"      # binds native.rs's exported C-ABI functions

def main() -> int:
    print(rs_add(2, 40))         # an extern "C" fn rs_add(a: i64, b: i64) -> i64
    return 0
```

- The loader scans the file and synthesizes one extern per export, so every
  import form, `aoxn symbols` and the IDE work unchanged. The scan needs no
  rustc: `check`, `c` and `symbols` run without a Rust toolchain; only
  `build`/`run` invoke `rustc --crate-type staticlib` and link the result.
- The ABI surface is narrow and exact: `i64` -> `int`, `f64` -> `float`,
  `*const`/`*mut c_char` -> `string`, `()`/no return -> `void`. Rust `bool`
  (one byte) is **not** Aoxn `bool` (C `int`) and is rejected, as are `i32`,
  `u64`, `String`, `&str`, generics, `where` clauses, `async`, variadics,
  `#[export_name]`, raw identifiers, C-keyword/`main` names and non-`"C"`
  ABIs. An `extern "C" fn` without `#[no_mangle]` is rejected.
- Only **top-level** exports bind (an inline `mod`'s contents are skipped);
  the crate must be a **single file** (`mod name;` and `include!` are
  rejected). rustc is an optional toolchain located via `AOXN_RUSTC` -> PATH
  -> `~/.cargo/bin`. Errors report stage `parse` (scan) or `cc` (rustc).
- `.rs` bridge imports are resolved by both compilers: the loader scans the
  file and synthesizes one extern per export. The self-hosted CLI builds the
  rustc staticlib on `build`/`run` with the documented edges — the staticlib
  cache is keyed by source path, native-static-libs `-l` extraction and some
  duplicate-extern/type-mapping edges are not diagnosed. See
  [`rust-interop.md`](rust-interop.md) and [selfhost notes](selfhost.md).

## Bindings

```Aoxn
x = 5               # inferred: int
x: int = 10         # annotated (Python-style); annotation must match
x = x + 5           # re-assignment keeps the declared type
```

- The first binding declares the variable; its type is fixed from the
  initializer (or checked against the annotation).
- Re-assignment must keep the declared type. Re-declaring with a different
  type is an error. No shadowing within a function (parameters included).
- `print(1)` prints `1`; `print(True)` prints `true` / `false` (readable).

**Multiple assignment (v0.56.0)** destructures a tuple into new bindings:

```Aoxn
q, r = divmod(7, 2)         # q is int, r is int
name, ok = split_checked(s)
```

- At least two targets, all plain names, all NEW (an existing name is an
  error: this form declares, it does not re-assign).
- The right side must be a tuple, and its arity must match the target list.
- The tuple is evaluated once; the kind of the targets follows the element
  types positionally.
- No nesting (`(a, b), c = t`) and no star targets (`a, *rest = t`).

## Augmented assignment

The Python assignment operators are accepted on every assignment target:

```Aoxn
x = 5
x += 3          # x = x + 3
x -= 1          # x = x - 1
x *= 4          # x = x * 4
x /= 7          # x = x / 7
x %= 3          # x = x % 3

s = "ab"
s += "cd"       # s = s + "cd"

arr = [1, 2, 3]
arr[0] += 10    # arr[0] = arr[0] + 10

p = Point(x=1, y=2)
p.x += 1        # p.x = p.x + 1
```

- `+= -= *= /= %=` desugar at parse time to the plain assignment shown on the
  right, so they never change what typecheck or codegen see.
- The rules are exactly those of the expanded form: the operand type must
  match the target, `+=` on a string concatenates, and using an augmented
  form on a name that was never bound is an error (the expansion reads the
  name before writing it).
- `x //= n` is not an operator: `//` is a division, not an assignment. Write
  `x = x // n`.

## Functions

```Aoxn
def fib(n: int) -> int:
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)
```

- Parameters require type annotations; the return annotation is optional
  (defaults to `void`).
- **Default parameter values (v0.51.0)** — `def f(a: int, b: int = 3)`. The
  default is **materialized by the call site**: the C prototype keeps every
  parameter, and a call that omits a trailing one emits its default in its
  place. Default parameters are still a self-host edge: the self-hosted
  compiler does not parse them (see [selfhost notes](selfhost.md)); a program
  that spells no default therefore emits byte-identical C on both stages.
  - A defaulted parameter may not be followed by a plain one (Python's rule,
    and the only way "which argument am I?" has one answer).
  - A default may not name a parameter: it is written into the call, where
    that name does not exist. `extern def` and generic functions may not have
    defaults.
  - A default whose type does not match the parameter is a `type` error.
  - Taking such a function as a **value** keeps its full arity — a
    function-pointer type has nowhere to hang a default.
- Recursion and mutual recursion are allowed; order of definition does not
  matter.

## Statements

- `if cond:` / `elif cond:` / `else:` - conditions must be `bool`.
- `while cond:` - any `bool` condition.
- `for var in range(...)` / `for var in arr:` - see Loops above;
  `break` and `continue` apply to it as well.
- `return` / `return expr`.
- `pass` - explicit empty statement.
- assignment (`x = e`, `x: t = e`, `x += e`) and expression statements.
- `assert(cond)` / `assert(cond, message)` (v0.42.0) - a runtime check: on
  failure it prints `assertion failed at line N[: message]` and exits with
  status 1. Not catchable (unlike `raise`), and it does not affect the
  all-paths-return analysis. It is an expression of type `void`, so it is used
  as a statement.
- `exit(code)` (v0.42.0) - terminate immediately with `code`. Non-void
  functions that end in `exit(...)` still need a `return` on the paths the
  checker can see: `exit` is ordinary control flow to the type system.

**`main` (v0.42.0)** is the program entry point and has a fixed shape: no
parameters, and a return type of `int` (the exit code) or `void`. Command-line
arguments are read with `argc()` / `arg(i)`, not from a `main` parameter —
`def main(argc: int)` is a compile error that says so. (The TS front end's
`function main(): number` keeps its own contract: its value is discarded.)

## Expressions

```ebbnf
expr  := or_expr ["if" or_expr "else" expr]      # conditional expression
or    := and (("or" | "||") and)*
and   := not_expr (("and" | "&&") not_expr)*
# `not` sits HERE (Python, v0.52.0): looser than every comparison and every
# bitwise operator, tighter than `and`/`or`. It is NOT a C prefix operator.
# `!` is the same token, so the two spellings always agree.
not_expr := "not" not_expr | bitand
bitor := bitxor ("|" bitxor)*
bitxor:= bitand ("^" bitand)*
bitand:= eq ("&" eq)*
eq    := rel (("==" | "!=" | "in" | "not" "in") rel)*
rel   := shift (("<" | "<=" | ">" | ">=") shift)*
shift := add (("<<" | ">>") add)*
add   := mul (("+" | "-") mul)*
mul   := unary (("*" | "/" | "//" | "%") unary)*
# `**` (v0.55.0): the LEFT operand carries NO unary prefix -- Python's
# `power: primary ["**" factor]` -- while the RIGHT one may (`2 ** -1`).
# `unary` wraps `power` (Python's `factor`), which is what puts `~`/`-`/`+`
# ABOVE `**` in precedence, so `-2 ** 2` is `-(2 ** 2)`. The first spelling
# had `unary` inside the left side and computed `(-2) ** 2` = 4.
# `ref x` (v0.56.0) takes a POSTFIX operand, not a unary one: `ref a.b[i]`
# names that element, and `ref a + b` is `(ref a) + b` — a reference has no
# arithmetic of its own, `+` reads the object. It is not a general factor, so
# `ref -x` does not parse. Identifier-led: see References.
unary := ("~" | "-" | "+") unary | "ref" postfix | power   # NO `not` here (v0.52.0)
power := postfix ("**" unary)?                    # right-associative (v0.51.0)
primary := INT | FLOAT | STRING | True | False | FSTRING
         | IDENT ("(" args ")")? | "(" expr ")"
         | "(" expr "," [expr ("," expr)* [","]] ")"   # tuple literal (v0.56.0)
         | "[" expr ("," expr)* "]" | "[" "]"      # array literal / index
         | "[" expr "for" IDENT "in" expr "]"      # list comprehension (v0.56.0)
         | "{" expr ":" expr "for" IDENT "in" expr ["if" expr] "}"  # dict comprehension
postfix := primary ("(" args ")" | "[" expr "]" | "[" expr? ":" expr? "]" | "." IDENT)*
```

**Conditional expression (v0.51.0)** — `a if c else b` is Python's form at
Python's precedence: looser than every operator, and the `else` branch is a
full expression, so it nests to the right (`a if c else b if d else e` reads
as Python reads it). The condition must be `bool`, and **both branches must
have the same type** — Aoxn has no implicit conversion, and a pair that only
"unifies" would mean inventing one in the last place a reader looks. It is
emitted as the C conditional operator, so structs and arrays keep their value
semantics for free.

**`**` (v0.51.0)** sits between postfix and unary, matching Python's grammar
(the prefix `~`/`-`/`+` bind LOOSER than a `**` on their right), so
`-2 ** 2` is `-(2 ** 2)`; it is **right-associative** (`2 ** 3 ** 2` is
`2 ** 9`). v0.55.0 fixed the left side: the first spelling put `unary`
inside it and computed `(-2) ** 2` = 4. Two `int`s give an exact `int`
(exponentiation by squaring), two
`float`s give a `float`, and mixed operands are a type error — there is no
promotion, exactly like `%` and the bitwise operators, so write
`to_float(2) ** 0.5`. **Deviation from Python:** a negative `int` exponent
yields `0` (Python returns a float); a negative `float` exponent is ordinary
and returns `0.333333`.

**String indexing, slicing and membership (v0.51.2).** All three are
**byte-wise**, because `len(s)` is `strlen` and the language has no `char`
type. A UTF-8 character is several bytes and is several of these.

- `s[i]` yields a **one-byte string** (`s[3]` of `"Aoxn"` is `"n"`). A
  negative index counts from the end (`s[-1]`). An index outside the string
  yields `""` — see the deviation note below.
- `s[a:b]` yields the bytes in `[a, b)`. Either end may be left open
  (`s[:3]`, `s[2:]`, `s[:]`); negative bounds count from the end, and both are
  **clamped** (`s[1:999]` on a 4-byte string is the last three bytes, and
  `s[3:1]` is `""`). Arrays are **not** sliceable: an Aoxn array is `[T; N]`
  with the length in its type, and it already copies on assignment, so `b = a`
  is the array's slice. Slicing one is a type error that says so.
- `x in c` / `x not in c` is membership, at the **comparison level** — inside
  the grammar above, next to `==`. The **right** operand is the container and
  selects the question: a string is searched for the *substring*, an array for
  the *element*, a dict for the *key*. The left operand must have the
  container's element type and must be comparable: a struct or an array has no
  equality, so there is no honest answer and it is a type error.
- `for c in s` walks the string's **bytes**, handing the body a one-byte
  string each. The length is read **once**, before the loop starts, so a body
  that appends to the string cannot extend the iteration.

**Deviation: out-of-range does not fault.** Indexing an array or a struct
field is unchecked, C-style, and stays that way — but there the caller owns
the bytes. Inside the compiler's own string helpers an unchecked read would be
*our* out-of-bounds read of someone else's buffer, so an index past the end
answers `""` instead of raising `IndexError` or walking off the allocation.

**`not` is Python's, not C's (v0.52.0).** It is looser than every comparison
and every bitwise operator, and tighter than `and`/`or`, so `not a == b` means
`not (a == b)`. This is a **change**: through v0.51.2 `not` was the C prefix
`!` and bound a thousand times tighter. `!` is the same token and moves with
it, so the two spellings never disagree.

Two consequences follow from the placement, both matching Python:

- `not` is not a `factor`, so `a * not b` and `-not x` are **syntax errors**.
  They used to parse as `a * (!b)`.
- `not x in s` is now `not (x in s)`, so a type error in that position
  **names the `in`** instead of complaining that `!` was handed a non-bool —
  which used to send the reader after the wrong operator.

Every value in `examples/notprec_demo.ax` was diffed line for line against
CPython 3. The emitted C for a program that does not use the changed shape is
byte-identical to v0.51.2, which is what makes the change invisible from the
backend.

**Integer literals (v0.42.0)** are decimal, hexadecimal (`0x`/`0X`) or binary(`0b`/`0B`). A malformed literal names the offending digit (`invalid digit 'Z'
in hexadecimal literal`) instead of lexing `0` plus an identifier, and an
out-of-range value is rejected with the maximum spelled in its own radix.
`int` is signed 64-bit, so `0xFFFFFFFFFFFFFFFF` does not fit.

**Non-finite float literals (v0.56.0)**: `inf` and `nan` denote positive
infinity and a quiet NaN, and `-inf` is the unary minus on `inf`. They lower to
`__builtin_inf()` / `__builtin_nan("")` (no header). Only the lowercase
spellings are literals; `Inf`/`NaN` stay ordinary identifiers (the stdlib
defines functions under those names), and no program in the repository used
`inf`/`nan` as a variable. Together with `to_bits`/`from_bits` (see Builtins)
these are the missing primitives the numeric libraries needed: the language
now builds and inspects any IEEE-754 value without an `extern def`.
`inf`/`nan` are lexed as float literals and mirrored in the self-hosted
compiler (`tests/selfhost_cli.rs`, `tests/c_emitter_parity.rs`).

- `and`/`or`/`not` and `&&`/`||`/`!` are synonyms. `and`/`or` short-circuit.
- `True`/`False` and `true`/`false` are synonyms.
- **Bitwise and shift operators (v0.37.0)**: `&`, `|`, `^`, `~`, `<<`, `>>`.
  They bind exactly as in C — looser than the comparisons, tighter than
  `&&`/`||` — and they are **int-only**, like `%`: there is no promotion to
  float, because Aoxn has no implicit int/float conversion at all. `<<` and
  `>>` shift by the right operand's value; a count of 64 or more, or a
  negative count, is undefined behaviour. (Signed overflow used to be listed
  here too; since the v0.56.0 D3 work it WRAPS — see above.) There
  are no augmented bitwise forms (`&=`, `<<=`, …): write `x = x & y`.
  A single `&` or `|` is now the bitwise operator rather than a lex error;
  `&&` and `||` are unchanged.
- **Chained comparison** (Python): `a < b <= c` means `(a < b) and (b <= c)`
  and short-circuits like a plain `and`. Each link is type-checked on its
  own, so a chain mixing types fails at the offending link. The middle
  operands are evaluated twice by the desugaring; that is only observable if
  a middle operand is a call with side effects, in which case hoist it into a
  variable first.
- **Unary `+`** is the identity on a numeric operand, as in Python.
- **`//`** is Python's integer-division spelling. Aoxn's `/` already truncates
  on two `int`s, so `//` and `/` are the same operator there. **Deviation
  from Python:** both truncate toward zero, so `-7 // 2` is `-3`, whereas
  Python floors to `-4`. `//` requires two `int` operands (like `%`), while
  `/` accepts `int` or `float`.
- `[e] * n` is array replication; it is a parse-time form, not a general
  multiplication of arrays.

## Semantics rules (strict, AI-verifiable)

- Every `if` / `while` condition must be `bool`.
- A non-void function must return a value on **all** paths (`if/elif/else`
  where every branch returns satisfies this). A `raise` counts as an exit —
  except inside a try body, where the handler decides.
- One verdict — *does every path through this block leave it?* — serves that
  rule, the next one, and the nullable merge after an `if`. A `try` statement
  leaves only when its body can only end in a `return` or a `raise` **and**
  its handler always leaves: a body that can simply complete continues after
  the `try`, so `try: pass` / `except: return 1` is not an exit. A `raise`
  always leaves the block being asked about; whether a `try` outside it
  catches it is that `try`'s own analysis.
- No unreachable statements (rejected at compile time).
- A name may be declared only once; annotations on re-assignment must match.

## Builtins

- `print(expr)` — one or more `int`, `float`, `bool`, or `string` values (no arrays/structs),
  separated by a single space, with a trailing newline. v0.51.0 accepts any
  number of values and `print()` prints an empty line; floats print with `%f`
  (6 decimals) and keyword arguments are not accepted.
- `len(x)` — array: static length; string: byte length; `dict[V]` (v0.40.0):
  entry count. Returns `int`.
- `str(x)` — convert `int`/`float`/`bool`/`string` to `string`.
- `to_int(x)` / `to_float(x)` — explicit scalar conversions (truncating
  toward zero / widening; `bool` converts through 0/1). These are the only
  int/float mixing the language allows, and what the TS front end's
  numeric tower lowers through.
- `dict_has(d: dict[V], k: string) -> bool` /
  `dict_del(d: dict[V], k: string) -> bool` (v0.40.0) — membership and
  removal; `dict_del` is `False` when the key was absent. Both mutate
  through the dict's handle.
- `set_add(s, x) -> bool` / `set_has(s, x) -> bool` / `set_del(s, x) -> bool`
  (v0.56.0) — insert / membership / removal on `set[T]`; `set_len(s)` and
  `len(s)` give the count; `set_clear(s)` empties it; `set_union`,
  `set_intersect`, `set_diff` answer new sets. `x in s` is `set_has`.
- `to_int(f)` on a function value (v0.40.0) is its raw address; `f = addr as
  fn(...) -> ...` converts back. The FFI escape hatch.
- `to_bits(x: float) -> int` / `from_bits(bits: int) -> float` (v0.56.0) —
  the IEEE-754 bit pattern of a double, and back. `to_bits(1.0)` is
  `4607182418800017408`; `from_bits` reinterprets any 64-bit word. Together
  with the `inf` / `nan` literals (see Expressions) they let a program build
  and inspect any IEEE value — subnormals and signed zero included — without
  an `extern def`.
- `sizeof(T) -> int` / `addr_of(x) -> int` (v0.56.0) -- see Raw memory.
  `sizeof` takes a TYPE argument; `addr_of` takes an lvalue.
- `assert(cond)` / `assert(cond, message)` (v0.42.0) — see Statements.
- `exit(code: int)` (v0.42.0) — terminate with `code`; `void`.
- `argc() -> int` (v0.42.0) — how many arguments the program was invoked with,
  **not counting the program path** (`argc()` is Python's `len(sys.argv) - 1`,
  so `aoxn run app.ax -- a b` gives 2).
- `arg(i: int) -> string` (v0.42.0) — the `i`-th argument, 0-based. An index
  before 0 or at/after `argc()` yields `""` rather than raising, so a loop over
  `range(argc())` needs no guard.
- **Warnings are part of the contract (v0.42.0)**: the compiler can report
  diagnostics that do not fail a build (`W001` unused variable). They go to
  stderr as text, or into the `warnings` array of the `--json` report.
- `todo(message: string)` (v0.56.0) — a typed hole: a built-in placeholder
  expression whose type is the **expected type** of its position (the
  annotated binding, parameter, return type, or `int` when no expectation
  exists; a statement in a non-void function takes the function's return type,
  in a void function `void`). Only the built-in constructor has hole
  semantics: a user-defined function/generic/type named `todo`, or a
  local/parameter shadowing the name, is an ordinary callable and receives no
  `W002` warning or trap. `check` succeeds and emits one warning per built-in
  hole with code `W002` and the message `typed hole (expected <T>):
  <message>`, so `ok` stays `true`. A built-in `todo` call with a non-string
  argument or wrong arity is a `type` error (`E_TYPE_004`). In code generation
  a built-in `todo` compiles to a trap that prints `TODO: line <N>: <message>`
  and exits with status `70`. Semantics of bottom: a built-in hole is a
  bottom **value** whose evaluation traps when execution reaches it at
  runtime. Bottom **necessarily-diverges** propagates through expressions:
  an expression diverges when evaluating it necessarily reaches a hole — a
  hole itself, any strict operand/argument/receiver/index/field/slice/cast
  or container element, an `if` condition, or all arms of a conditional
  expression. It does not propagate into a `lambda` body (not evaluated at
  creation), through a short-circuited `and`/`or` right operand unless the
  left operand is statically `true` (for `and`) / `false` (for `or`), or out
  of one arm only of an `if` expression (`false and todo("x")` and
  `true or todo("x")` therefore do **not** diverge; `true and todo("x")` and
  `false or todo("x")` do). A statement diverges when every path through it
  exits or necessarily evaluates bottom: a hole in an expression statement,
  `let`/assignment/multi-let RHS (or an assignment target/index), a bare
  `return`/uncaught `raise`, a `with` resource/body, a `match` whose
  scrutinee diverges or all arms diverge, a loop whose condition/iterable
  diverges, or an `if` whose condition diverges or whose then **and** else
  arms both diverge (a single arm without `else` does not diverge, because
  the false path continues). All-paths-return is satisfied by a necessarily
  diverging final statement: `def f() -> int: todo("x")`,
  `y = todo("x") + 1`, `print(todo("x"))`, and
  `if c: todo("x") else: todo("y")` are accepted, while
  `def f(c: bool) -> int: if c: todo("x")` is still rejected (`E_TYPE_005`,
  the false path does not return). A hole operand adopts its expected type
  from context (bool for `and`/`or`/`not`, otherwise the other operand's
  type), so the `W002` warning names that type. A statement whose expression
  necessarily diverges due to a hole is nevertheless **not** a compile-time
  unreachable barrier — following statements remain reachable and are still
  type-checked (the trap happens only at runtime when control reaches the
  hole). Only real control-flow exits such as `return`/`raise` reject a
  following statement as unreachable (`E_TYPE_005`, message `unreachable
  statement after 'return'`). Both the Rust and selfhost drivers implement
  the same built-in identity rule, warning, divergence/reachability
  semantics and C output. Evidence: `src/typecheck.rs`,
  `selfhost/typecheck.ax`, `tests/typed_holes.rs`.

## Raw memory (unsafe, for the standard library and systems code)

Addresses are plain `int` (pointer-sized). These builtins are the escape
hatch that lets the standard library implement growable containers and file
IO in Aoxn itself; they perform no checks.

- `load_i64(addr) -> int`, `store_i64(addr, v: int)`
- `load_f64(addr) -> float`, `store_f64(addr, v: float)`
- `load_u8(base, off) -> int`, `store_u8(base, off, v: int)` — `base` may be
  an `int` address or a `string` (byte access into the string)
- `as_string(p: int) -> string`, `as_ptr(s: string) -> int` — pointer
  reinterpretation
- `sizeof(T) -> int` (v0.56.0) — the byte size of a TYPE's C representation,
  folded at compile time. The argument is a type, not an expression:
  `sizeof(int)` is 8, `sizeof(bool)` is 4 (C `int`), `sizeof(string)` is 8
  (a pointer), `sizeof([int; 4])` is 32, `sizeof(int | None)` is 16 (the
  two-word wrapper). `sizeof(void)` and `sizeof(None)` are errors (no value
  representation); inside a generic body the type parameters are substituted
  per instantiation, so `sizeof(T)` and `sizeof([T; N])` work there.
- `addr_of(x) -> int` (v0.56.0) — the LIVE address of ANY lvalue: a
  variable, a struct field, or an array element, whatever its type. Writes
  through `store_i64`/`store_f64` are seen by the owner. A struct
  parameter's address is the callee's own COPY (value semantics are
  unchanged); the address is only valid while the owner lives. What the
  address IS follows from the type, and the caller has to know it: for
  `int`/`float`/`bool`, a struct, an array or a tuple it is the value
  itself; for a `string`, a `dict` or a function pointer it is the 8-byte
  slot that HOLDS the value (not `as_ptr`, not `to_int`), so a store through
  it re-points the variable; for a `T | None` it is the tagged carrier,
  `sizeof(T | None)` bytes that an assignment copies wholesale; for a
  reference variable it is the object the reference NAMES — the pointer it
  holds, never the pointer's own slot. Rejected: temporaries, and a
  nullable-rooted lvalue INSIDE a narrowing branch (there a read is the
  payload and a write also sets the tag, so "its address" has no single
  meaning). The first spelling accepted int/float/bool/struct/array only;
  it had to grow before a generic container could copy an element of any
  other type.

Like the load/store family, `addr_of` performs no lifetime checks: it is the
escape hatch for systems code, not a reference type. Nothing is passed "by
reference" implicitly — an explicit address plus `memcpy`/load/store is how a
container copies a struct in wholesale, which is exactly how `stdlib/tvec`
moves its elements (see
[Variable-length containers](#variable-length-containers-v0390)). The typed
and checked way to name a caller's object is a `ref` parameter (see
[References](#references-v0560)); `addr_of` stays the untyped one.

In a GC-enabled build, raw addresses do **not** root the block they name:
`as_ptr(s)` / `addr_of(x)` / an integer stored with `store_i64` are not pinned.
A block survives only while a pointer to its payload or interior is found in
scanned memory (owner stack, callee-saved registers, `ax_err_msg`, explicit
roots, pinned blocks, or a marked heap block). An address kept only in foreign
memory, another thread's stack, a non-scanned static, or an encoded/bit-packed
integer can be reclaimed; pin it (`ax_gc_pin_ll`) or register it
(`ax_gc_root_add_ll`), or keep a scanned reference. Unaligned pointer copies in
scanned memory are found by byte-stride scanning, but the GC cannot tell a
pointer from an integer that merely looks like one (conservative retention).
GC-free builds (`aoxn c` + manual clang, or `AOXN_NO_GC=1` on either driver)
have no collector and keep the old never-freed behaviour. See
[Memory management](#memory-management-v0560-language-gaps-a3).

## Error channel (v0.39.0)

v0.39.0 said "Aoxn has **no exceptions**" and shipped this channel as the
replacement. v0.40.0 added real `raise` / `try` / `except` (see
[Exceptions](#exceptions-v0400)) — this one stays, for the failures a caller
is expected to *inspect* rather than unwind past. Nothing here changed; only
its monopoly on error handling did.

A function that can fail returns an `Err`:

```
struct Err:
    code: int
    message: string
```

Because a function returns exactly one value and structs are copied on
return, a payload cannot ride along with the `Err`. It comes back through an
**out-slot** the caller owns:

```
def parse_port(s: string, out: int) -> Err:
    if not is_digits(s):
        return err_new(ERR_PARSE(), "port must be digits")
    out_set_i(out, to_port(s))
    return err_ok()

p = out_new()
e = parse_port("8080", p)
if err_is_ok(e):
    port = out_get_i(p)
out_free(p)
```

This is the only shape that survives value semantics. Mutating a struct field
inside a callee is discarded by the caller, so the out-slot, not a struct
parameter, is what makes a result visible to the caller at all.

A function with no payload just returns the `Err`; that is the whole "Result
carrying no value" case and needs no slot.

The convention is a **convention, not syntax**: the compiler does not know
`Err` exists, and a program may use any struct of the same shape. What the
stdlib provides is the vocabulary: `err_ok` / `err_new` / `err_is_ok` /
`err_is_err` / `err_code_name` / `err_or_int` / `err_or_str`, the standard
codes `ERR_NONE` ... `ERR_AGAIN` (zero-argument functions, because Aoxn has no
module-level bindings), and the out-slot helpers `out_new` / `out_set_i` /
`out_get_i` and their float and string siblings.

`Diag` remains a *compile-time* channel and is unrelated to this.

## Variable-length containers (v0.39.0)

`[T; N]` is fixed at compile time. A program that must hold "however many"
items uses the heap instead, and the stdlib ships what that needs:

- **`Vec`** - a growable array of 8-byte slots. Ints, bools (as 0/1) and
  string pointers live in a slot directly. Growth is doubling; `vec_reserve`
  grows to an explicit count and never shrinks.
- **Strings as elements** - `vec_push_str` / `vec_get_str` / `vec_set_str` /
  `vec_index_of_str`. A `string` *is* a pointer, so this stores a slot rather
  than a copy; the bytes behind it are immutable, which is what makes it
  safe.
- **`VecVec`** - a vector whose elements are themselves vectors, each stored
  as three consecutive slots (data, len, cap). This is the shape a document
  format needs: a JSON array of arrays, a table of variable-length rows.
  Nesting it again gives arbitrary depth with no new machinery.

- **`TVec`** (`import * from "stdlib/tvec"`, v0.56.0) — a growable array
  of ANY one type. Each element occupies `sizeof(T)` bytes of one contiguous
  heap buffer and is moved with `memcpy`; since every Aoxn type is plain
  data (assignment *is* a copy), that is the whole implementation. Structs,
  tuples, strings, bools, floats, nullables, dict handles, function pointers
  and nested `TVec`s all work the same way.

  ```Aoxn
  zero = Point(x=0, y=0)             # the SEED: any value of the element type
  tv = tvec_new()
  tvec_push(ref tv, Point(x=3, y=4)) # mutators take the vector BY REFERENCE
  p = tvec_get(tv, 0, zero)          # answers a copy of element 0
  tvec_read(tv, 0, ref p)            # ... or copies it into the caller's `p`
  ```

  Three rules. **Mutators take `ref tv`**, so there is no
  `v = vec_push(v, x)` to forget (the `Vec` write-back rule does not
  apply). **A function that answers an element takes a seed**: Aoxn has no
  uninitialized locals and no default value for a struct, so
  `tvec_get(tv, i, seed)` copies `seed` into its result and overwrites it —
  pass any value of the element type; `tvec_read(tv, i, ref x)` makes no
  second copy. **Sorting records goes through keys**: structs have no `<`,
  and a `fn(T, T) -> bool` parameter cannot be instantiated, so
  `tvec_sort(tv, seed)` orders only what compares (int, float, string)
  while `tvec_sort_keyed(ref tv, ref keys)` orders ANY vector by one int
  key per element held in a parallel `Vec`. Both sorts are stable.

  The full surface: `tvec_new`, `tvec_with_capacity(sample, n)`,
  `tvec_len` / `tvec_cap` / `tvec_stride` / `tvec_addr`, `tvec_push`,
  `tvec_push_all`, `tvec_insert`, `tvec_pop`, `tvec_remove`, `tvec_delete`,
  `tvec_get`, `tvec_read`, `tvec_set`, `tvec_last`, `tvec_swap`,
  `tvec_reverse`, `tvec_clear`, `tvec_truncate`, `tvec_free`,
  `tvec_from_array`, `tvec_to_array`, `tvec_sort`, `tvec_sort_keyed`.
  A `TVec` value is a handle — `w = tv` shares the buffer — so an inner
  vector read out of an outer one is a copy of its handle: push through it,
  then `tvec_set` the handle back. `tvec_addr` is valid only until the next
  growth.

`Vec` stays the slot container: it is what `bisect`, `heapq`, `collections`
and `itertools` are built on. `TVec` (`sizeof`, `addr_of`, `ref`) is mirrored
in the self-hosted compiler; generics-instantiated concrete `ref` paths and a
few other edges are documented in [selfhost notes](selfhost.md).

Indexing into any of these is unchecked, exactly like array indexing in the
language (`tvec_to_array` copies exactly N elements, so the vector must hold
at least N). `vec_pop` and `vec_truncate` return a new value and leave the
allocation alone.

**Aliased handles are the sharp edge.** A `Vec` is a value, but the three
fields describe a heap block that two values can point at. `vec_truncate` and
`vec_clear` both return a new `Vec` over the *same* buffer, so after

```
short = vec_clear(v)
```

`short` and `v` are two handles on one allocation: pushing to either is fine
but invisible to the other, and **freeing both is a double free** that corrupts
the heap at some unrelated later allocation. Free exactly one of them.

The second half of the edge is **reallocation**. Growth goes through `realloc`,
which frees the old block, so if one copy grows a `Vec` that another copy still
holds, the other copy is left pointing at freed memory — a use-after-free that
may read as a plausible value for a long time before it faults. Value semantics
make this easy to write by accident, because passing a `Vec` to a function hands
over a *copy of the handle*:

```
def add_to(v: Vec, x: int) -> int:      # WRONG: returns no handle
    v = vec_push(v, x)
    return v.len

n = add_to(path, 1)      # `path` now dangles if the push reallocated
```

The rule: **whenever a callee may grow a `Vec` it was given, the caller must
get the handle back.** Return it (`-> Vec`), return it inside a result struct,
or take the `Vec` as a field of a state struct and use the write-back
discipline (`c = f(c)`). A function that pushes and then recurses cannot
return a bare `int` for exactly this reason — **unless it takes the `Vec` as
`ref Vec`** (v0.56.0, see [References](#references-v0560)): the callee
then re-points the caller's own handle slot and may return whatever it likes.

```Aoxn
def leaf_count(v: ref Vec, i: int) -> int:
    v = vec_push(v, i)            # writes the CALLER's `v`, then recurses
    if i == 0:
        return 1
    return 1 + leaf_count(ref v, i - 1)
```

By value the rule above still holds, and it is the same aliasing discipline
the rest of the raw-memory section already imposes.

## Exceptions (v0.40.0)

v0.39.0 said "no exceptions, on purpose" and shipped the `Err`-value channel
below. v0.40.0 reverses that decision (user instruction, 2026-10-04): a
program can now **raise** and **catch**, and the `Err` channel stays as the
way a *library* reports a failure its caller is expected to inspect. The
division of labor: `raise` is control flow for a flow the program cannot
continue; `Err` is a value for a failure the caller decides about.

```
def risky(n: int) -> int:
    if n < 0:
        raise "negative input: " + str(n)
    return n * 2

try:
    print(risky(-3))
except as e:
    print("caught: " + e)     # e is a string
```

- The payload is a `string`. `raise` stores it and unwinds to the **nearest
  enclosing handler**; with none, the function unwinds to its caller, which
  repeats the check; an exception that leaves `main` prints one report and
  exits with status 1.
- A `raise` inside a try **body** is caught by that try (so `try: ... raise
  "x" ... except:` continues at the handler). A raise inside a **handler**
  propagates outward — re-raise is how a handler adds context.
- `except:` without `as` discards the message.
- `raise` counts as an exit for the all-paths-return rule — except in a try
  body, where the handler decides. A `try` is an exit only when its body can
  only end in a `return` or a `raise` **and** its handler always leaves — the
  body may simply complete, and control then continues after the `try`.
- The runtime is two statics (a pending flag + the message), a `goto` to the
  handler label or the frame's unwind label, and a slot check after every
  statement that called a raiser. Which calls may raise is a fixpoint over
  function names; an indirect call through a function pointer always counts.
- **Known wart**: the check runs after the statement, so
  `print(f(x))` with a raising `f` prints the unwound frame's zero return
  value before the hop. Hoisting raising arguments out of the side-effecting
  call is future work (it must be mirrored in the self-hosted emitter too).

## Nullability: `None` and `T | None` (v0.40.0)

`None` is a keyword and `T | None` is the **only** union form. It is spelled
like a type union but it is a carrier: a value of `T` plus a presence tag,
copied by value like any struct.

- Widening `T -> T | None` (and `None -> T | None`) is implicit; no other
  union, and no implicit narrowing. `print` and every operator reject a
  nullable until it is narrowed — there is no truthiness and no `??`.
- `x is None` / `x is not None` test and **narrow** a bare variable: inside
  the `is not None` branch the checker and the code generator both see `x`
  as plain `T`. A branch that always returns keeps the narrowing, and an
  assignment inside the branch re-narrows the view (`x = None` narrows to
  None, `x = x + 1` re-tags the slot).
- Array literals infer through it: `[1, None, 3]` is `[int | None; 3]`.
- `x == None` is rejected — comparison operators want non-nullables; the
  test is `is`.
- The narrowed view is the WHOLE variable, so a struct payload is reachable
  through it: inside `if p is not None:` (with `p: P | None`) both the read
  `p.x` and the assignment target `p.x = 9` address the payload
  (`p.value.x`); the checker and both C emitters take the same view.
- Returning a plain `T` from a `T | None` function widens implicitly, the
  same coercion a `let` binding gets: `def maybe(flag: bool) -> int | None:`
  may `return 7`. A `return` whose type is not assignable to the declared
  return type is a type error as before.

## Function pointers (v0.40.0)

A function with no parentheses in value position **is** its address.

```
def twice(x: int) -> int:
    return x * 2

cb = twice          # cb: fn(int) -> int
print(cb(21))       # indirect call
p = to_int(cb)      # raw address — the FFI escape hatch
f = p as fn(int) -> int   # and back (a COM vtable slot, a Win32 callback)
```

- The annotation is `fn(A, ...) -> R`. Signatures are part of the type: two
  pointers of different signatures are different types.
- Pointers are ordinary values — they copy, and they live in arrays and
  struct fields.
- `extern def` declarations reject fn-pointer parameters; the checker explicitly
  directs callers to pass an address as an `int` for compatible native APIs.
  This restriction does not mean ordinary function pointers are closures;
  closures are a separate `closure(...) -> ...` type (see below).
  Ordinary and extern functions returning a function pointer are covered by
  native O0/O3 factory-call tests in `tests/c_abi.rs`.

## Closures and lambdas (v0.56.0, language-gaps C2)

A closure is a first-class callable VALUE that carries the outer locals it
reads; it is a **different type** from a raw function pointer.

```
def apply(f: closure(int) -> int, x: int) -> int:
    return f(x)

def make_adder(n: int) -> closure(int) -> int:
    return lambda x: x + n            # `x`'s type comes from the return type

def main() -> int:
    k = 10
    f: closure(int) -> int = lambda x: x + k
    k = 100                           # does NOT change the closure: captured by value
    print(f(5))                       # 15
    add5 = make_adder(5)
    print(add5(37))                   # 42
    named: closure(int) -> int = twice  # a named function coerces to a closure
    raw: fn(int) -> int = lambda x: x + 1  # non-capturing lambda as a raw fn
    p = lambda (x: int, y: int) -> int: x * y  # typed form, stands alone
    return 0
```

### Syntax

- **`lambda x, y: expr`** — Python's spelling. Parameter and return types
  come from the expected `closure(...) -> ...` (or `fn(...) -> ...`) type:
  a binding annotation, a function parameter, a return type, a struct field,
  a dict value, or an array element. The body is one expression; use a named
  `def` for a multi-statement body.
- **`lambda (x: int, y: int) -> int: expr`** — explicit typed form. Parameter
  annotations and the `-> R` return annotation are optional individually;
  annotate all parameters (and `-> R` if the body alone would infer a wider
  type) to let the lambda stand alone, e.g. `f = lambda (x: int) -> int: x`.
- Zero parameters: `lambda: expr` or `lambda () -> R: expr`.
- The expected return type may widen through the ordinary `T -> T | None`
  rule (`closure(int) -> int | None = lambda x: x + 1`). A declared return
  annotation is checked against the body and against any expected type.
- A standalone unannotated lambda (`f = lambda x: x + 1`) is a named error:
  there is no type from which to take `x`'s type. Annotate the binding or use
  the typed form.

### Type and value semantics

- The type is `closure(A, ...) -> R`; the signature is part of the type.
  Closures are ordinary values: they copy, live in arrays/structs/dicts/tuples,
  and may be returned. Call one through a local/parameter name: `f(args)`.
- **Capture is by value at creation.** The free outer locals of the body are
  copied into a heap environment when the lambda expression is evaluated.
  Reassigning an outer variable later does not change what the closure sees.
  A heap handle (`dict`, `set`, `Vec`, `TVec`, …) still shares its storage,
  exactly as ordinary assignment does. A narrowed nullable captures the
  payload the branch sees; a `ref` variable captures the object's value.
- The lambda itself is a nested scope: its parameters may shadow outer locals
  without changing the outer binding. Names that are not local to the
  enclosing function (functions, structs, enums, builtins) are looked up
  globally, not captured.
- **`ref` is refused inside a lambda body.** Captures are copies, so a
  reference there would name the thunk's private copy rather than the
  caller's object. Pass a heap handle or take references outside the lambda.
- A lambda whose body calls a raising function or performs a checked
  operation propagates the pending error to the closure's caller exactly like
  a direct call: `try` around the call catches it, and an uncaught one is the
  ordinary report + exit 1. There is no `try` statement inside an expression
  body.

### `fn` vs `closure`

- `fn(A, ...) -> R` remains a raw C function pointer: no environment, usable
  directly as an `extern def` callback. A **named function coerces
  implicitly** to a `closure` of the same signature when a closure is
  expected (`f: closure(int) -> int = twice`). The coercion is equality of
  parameter and return types (no covariance).
- A **non-capturing lambda** in an expected `fn(...)` context is emitted as a
  plain static function and has the raw `fn` type (useful for
  `thread_spawn`/`ut_add`-style APIs). A **capturing lambda cannot be a raw
  `fn`**: that is a named error telling the user to give the target a
  `closure(...) -> ...` type.
- A closure value cannot be cast or coerced back to `fn`; `to_int`/`from_bits`
  apply to raw function pointers only.

### Generic calls and C emission

- Type arguments are inferred from the non-lambda arguments first, then an
  unannotated lambda argument sees the now-concrete expected closure type
  (`apply(lambda x: x + 1, 41)` for `def apply[T](f: closure(T) -> T, x: T)`).
  A lambda that must infer a type parameter only from itself must be
  explicitly annotated.
- Each lambda site becomes a generated static helper numbered in first-use
  order: a thunk taking `(void* env, params...)`, an optional environment
  struct holding captures in name order, and a factory that allocates/fills
  the environment. Non-capturing closures need no allocation. The uniform
  runtime type `struct ax_closure { void (*fn)(void); void* env; }` is emitted
  only when a program mentions a closure, so closure-free programs emit
  byte-identical C. The text is reproducible across processes.
- Closures and lambdas are mirrored in the self-hosted compiler; residual
  edges are deep Any unwrapping, set-index iteration, untyped-lambda
  inference, and closure combos with `| None`/tuples/generics
  (`tests/closures.rs`, `tests/selfhost_cli.rs`; [selfhost notes](selfhost.md)).

## Dictionaries (v0.40.0)

`dict[V]` is a string-keyed map with values of one type V.

```
d: dict[int] = {"a": 1, "b": 2}
d["a"] = 10                 # insert / overwrite
print(d["a"])               # read — a missing key RAISES
print(len(d))               # entry count
print(dict_has(d, "a"))     # membership, the guard for speculative reads
print(dict_del(d, "a"))     # remove; False when the key was absent
for k in d:                 # walks KEYS, in insertion order
    print(k)
```

- Keys are `string` only; all values share one type; `{}` cannot infer its
  value type and needs the annotation (`d: dict[int] = {}`).
- A missing key **raises** `dict key not found` — that is what the exception
  channel is for. Guard a speculative read with `dict_has`, or wrap it in
  `try`.
- The dict is a **heap handle** (`struct ax_dict_V*`), the same shape as the
  UI toolkit's `TableModel` and the web server's `FileTable`: copying the
  handle shares the dict, so a mutation made through a callee's copy is
  visible to the caller — including growth and `dict_del`. Lookup is
  O(1) average through a per-type open-addressing index (FNV-1a, linear
  probing) over the ordered key/value arrays; insertion order is still the
  iteration order, growth doubles, and `dict_del` keeps its shift (so a
  re-inserted key lands at the end and a delete reindexes the table).

## Enums: tagged unions and `match` (v0.56.0)

An `enum` is a tagged union: one of several named **variants**, each
carrying its own positional **fields**. The value is a heap handle, so an
enum may contain itself (directly or through another variant) without
infinite size.

```Aoxn
enum Shape:
    Circle(r: float)
    Rect(w: float, h: float)
    Point

def area(s: Shape) -> float:
    match s:
        case Shape.Circle(r):
            return 3.0 * r * r
        case Shape.Rect(w, h):
            return w * h
        case Shape.Point:
            return 0.0
```

- **Declaration**: `enum Name:` followed by an indented block of variants,
  one per line: `Variant(field: T, ...)` or a bare `Variant` for a
  zero-field variant. At least one variant. Variant names are unique within
  the enum; field names are unique within a variant. An enum name shares the
  type-name space with structs (a struct and an enum cannot share a name).
- **Values**: `Shape.Circle(1.5)` (positional, exactly as many arguments as
  the variant's fields). A zero-field variant is `Shape.Point()`.
  A value is a HANDLE: assignment/parameter/return copies the handle, and
  the tagged payload is shared.
- **`match <scrutinee>:`** with `case Variant(binding, ...):` arms. The
  scrutinee must be an enum. An arm names its variant bare (`Circle`) or
  qualified (`Shape.Circle`), binds exactly as many fresh names as the
  variant has fields (positionally, in declaration order), and has an
  indented body. Each variant is matched by at most one arm, and **every
  variant must be covered** (EXHAUSTIVE) — there is no default arm, no
  fallthrough, and an incomplete match is a `type` error naming the missing
  variants. An arm that always leaves (returns / raises) contributes to the
  enclosing function's all-paths-return.
- **Not allowed**: indexing an enum, field access on it (`s.x`), comparing
  two enums with `==` (no structural equality), printing it. Inspect a value
  only through `match`.
- Representation: `struct ax_enum_<Name>*` with a tag word and a union of
  per-variant payload structs; one generated factory `ax_enum_<Name>_<Var>`
  per variant. The tags are the declaration-order indices.
- `enum`/`match`/`case` are mirrored in the self-hosted compiler
  (`tests/selfhost_cli.rs`, `tests/c_emitter_parity.rs`). A program without
  enums emits byte-identical C.

## `Any`: a runtime-tagged box (v0.56.0)

`Any` is a heap handle holding ONE scalar — `int`, `float`, `bool` or
`string` — with a runtime tag saying which.

```Aoxn
a: Any = any_wrap(42)        # or any_wrap(3.5) / any_wrap(True) / any_wrap("hi")
print(any_tag(a))            # "int" | "float" | "bool" | "string"
print(any_int(a))            # unboxes; a wrong tag raises (catchable)
```

- `any_wrap(x) -> Any` accepts an `int` / `float` / `bool` / `string`.
- `any_tag(a) -> string` answers the tag NAME; `any_int` / `any_float` /
  `any_bool` / `any_str` unbox, and reading the wrong tag raises through
  the ordinary error machinery (catchable with `try`/`except`).
- Array/dict/struct values are NOT `Any`: the box carries a scalar only.
  Pass an `Any` around in an array (`[Any; N]`), a dict (`dict[Any]`), or a
  struct field; it is a handle like every other heap value.
- Representation: `struct ax_any*` (tag + union payload); the helpers are
  emitted only when an `Any` appears, so a program without `Any` emits
  byte-identical C. `Any` is mirrored in the self-hosted compiler; deep Any
  unwrapping is a documented residual edge.

## Reflection (v0.56.0, language-gaps A4)

Aoxn programs can query types **at run time** and traverse values without
naming their concrete structs. Two identifier-led builtin types (like `Any`;
no import needed):

| type | meaning |
|---|---|
| `TypeInfo` | opaque runtime type descriptor (`const struct ax_typeinfo*`), produced by `type_of(v)` and metadata queries; supports `==`/`!=` only |
| `ReflectValue` | heap box holding a copy of any value plus its `TypeInfo`; produced by `reflect(v)` and `reflect_*` traversal; compound handle (no `==`/`print`/`str`) |

```Aoxn
struct Point:
    x: int
    y: int

def main() -> int:
    p = Point(x=1, y=2)
    t = type_of(p)                       # runtime descriptor, NOT a constant folded away
    print(type_name(t), type_kind(t))    # Point struct
    print(field_count(t), field_name(t, 0), field_kind(t, 0))
    print(get_field_int(p, "x"))         # 1; runtime field-name lookup
    set_field_int(p, "x", 10)            # lvalue only; writes the caller's struct

    rv = reflect(p)                      # boxed copy for dynamic traversal
    print(reflect_kind(rv), reflect_field(rv, "y"))
    return 0
```

**`type_of(v)`** accepts any value except `void` / `None` and evaluates `v`
once. **`TypeInfo` queries** (all runtime table reads): `type_name`, `type_kind`
(`int`/`float`/`bool`/`string`/`struct`/`enum`/`array`/`tuple`/`dict`/`set`/
`nullable`/`fn`/`closure`/`any`/`typeinfo`/`reflectvalue`/`void`), `type_size`
(equal to `sizeof(T)`; `void` 0), `field_count`/`field_name`/`field_kind`/
`field_type`/`field_index`, `variant_count`/`variant_name`/`variant_arity`/
`variant_field_name`/`variant_field_kind`/`variant_field_type`/
`variant_index`, `elem_type`, `array_len`, `tuple_len`/`tuple_type`,
`fn_param_count`/`fn_param_type`/`fn_ret_type`. Out-of-range/kind mismatches are
catchable runtime errors, never out-of-bounds metadata reads.

**Struct field access by a runtime name**: `has_field(v, "name")`,
`get_field_{int,float,bool,str}(v, "name")` accept any plain struct expression;
`set_field_{int,float,bool,str}(v, "name", value)` require a struct lvalue and
write the caller's object. Missing names / wrong runtime kinds raise
(catchable); wrong static types / non-structs / temporaries / narrowed nullable
roots / `print` / `str` / comparison are named compile errors.

**`reflect(v)` / `ReflectValue`** boxes any value (not `void`, `None`, or an
already-boxed `ReflectValue`) by value: struct/array/tuple are copies; enum,
dict, set and `Any` are shared handles. `reflect_type`/`reflect_kind`/
`reflect_int`/`reflect_float`/`reflect_bool`/`reflect_str`/`reflect_len`/
`reflect_field` (struct or active enum variant, by name)/`reflect_elem`/
`reflect_variant_index`/`reflect_variant_name`/`reflect_variant_field`/
`reflect_has_field`/`reflect_is_none`/`reflect_unwrap`/`reflect_set_field`
let one generic walker serialize nested structs, arrays, tuples, nullables and
enum payloads. `dict`/`set`/`Any` boxes are described but opaque; a reflected
struct field is an independent box (write back via `reflect_set_field` on the
parent or typed `set_field_*`).

Limits: no dynamic construction from metadata (`new_instance`), no global type
enumeration, no locals/parameter-name/default/closure-capture reflection, no
field-offset builtin, no downcast/type test beyond `type_kind` and descriptor
equality; `get_field_*`/`set_field_*` cover plain struct scalar fields only.
Reflection is mirrored in the self-hosted compiler (`tests/reflection.rs`,
`tests/selfhost_cli.rs`); the residual edge is positional aggregate
initializers (C uses them in place of designated initializers; same field
order and runtime behavior). Metadata tables/helpers are emitted only when
reflection is used, so reflection-free programs emit byte-identical C. See
`docs/reflection-notes.md` for the complete API and boundaries.

## Sets (v0.56.0)

`set[T]` is an insertion-ordered set of values of one **comparable** type:
`int`, `float`, `bool` or `string`. It is a heap handle, like `dict[V]`.

```Aoxn
s: set[int] = {}             # the empty set needs the annotation
a = {10, 20, 30}             # a set literal: braces with NO colon
print(set_add(s, 3))         # True when inserted, False when already present
print(3 in s, 2 in s)        # membership; `not in` works too
print(len(s))                # element count
for x in s:                  # walks ELEMENTS, in insertion order
    print(x)
print(set_del(s, 3))         # remove; False when it was absent
b = {20, 30, 40}
u = set_union(a, b)          # new set {10, 20, 30, 40}
i = set_intersect(a, b)      # new set {20, 30}
d = set_diff(a, b)           # new set {10}; all three keep insertion order
```

- `{a, b}` and `{a}` are set literals; a dict entry always carries `:`, so the
  two forms cannot be confused. `{}` alone is the empty dict literal, so an
  empty set is written with its annotation (`s: set[int] = {}`).
- The element type must be one of `int`, `float`, `bool`, `string`; the
  checker rejects any other (`a set element must be int, float, bool or
  string`).
- Builtins: `set_add(s, x) -> bool`, `set_has(s, x) -> bool`,
  `set_del(s, x) -> bool`, `len(s)` / `set_len(s) -> int`, `set_clear(s)`,
  `set_union(a, b)`, `set_intersect(a, b)`, `set_diff(a, b)`. A set is not
  indexable and nothing is assignable into one.
- Like the dict it is a **heap handle** (`struct ax_set_T*`): copying the
  handle shares the set. Lookup is O(1) average through a per-type
  open-addressing index; insertion order is the iteration order.
- Every runtime helper (`ax_set_*`) is emitted only when a set appears, so a
  program without one emits byte-identical C. `set[T]` and set literals are
  mirrored in the self-hosted compiler (`tests/selfhost_cli.rs`,
  `tests/c_emitter_parity.rs`).

## Tuples (v0.56.0)

Tuples exist to return several values from one function. They are fixed-size,
read-only groupings - not Python's tuple object.

```Aoxn
def divmod(a: int, b: int) -> (int, int):
    return (a // b, a % b)        # tuple literal (parentheses required)

def main() -> int:
    q, r = divmod(7, 2)           # multiple assignment
    t = (1, "two", 3.5)           # mixed types, inferred (int, string, float)
    print(t[0], t[-1])            # 1 3.500000  (literal index; -1 = last)
    p: (float, int) = (1.5, 3)    # annotated
    return 0
```

- **Structural type**: `(int, string)` is the same type wherever it is
  spelled; there is no declaration. Two tuples with equal element types in
  equal order are interchangeable.
- **Value type**: like arrays and structs, a tuple COPIES on assignment,
  argument passing and return. It may be a struct field, an array element, a
  parameter and a return type; `sizeof((int, string))` is 16.
- **Literal index only**: the element type differs per position, so `t[i]`
  with a computed `i` has no static type and is a compile error. `t[0]` is
  checked in range at compile time; a negative literal counts from the end
  (`t[-1]`), mirroring `s[-1]` on strings.
- **Restricted surface**: no one-element tuples (`(1,)` is an error), no
  tuple equality or `print`, no iteration, no slicing, no writes through an
  element (`t[0] = v` is an error), and `void` / `None` are not element
  types. Each is a named diagnostic.
- Representation: a generated C struct whose name derives from the element
  type tokens (e.g. `ax_tuple_ui_s` for `(int, string)`), so copy semantics
  and the aggregate ABI are C's own and the emitted text is deterministic.
- Tuples and multiple assignment are mirrored in the self-hosted compiler
  (`tests/selfhost_cli.rs`, `tests/c_emitter_parity.rs`); tuple/enum/2-D-container
  generators inherit the documented element-type edges. Tuple-free programs
  emit unchanged C, so the fixed point is unaffected.

## Comprehensions (v0.56.0)

A list comprehension maps a fixed array into a new array of the same length;
a dict comprehension collects entries into a fresh dict. Neither form
introduces a new type: the result is an ordinary `[U; N]` or `dict[V]`.

```Aoxn
a = [1, 2, 3]
squares = [x * x for x in a]              # [int; 3]
d = {str(x): x * x for x in a if x > 1}   # dict[int] with keys "2", "3"
ks = {k: 1 for k in d}                    # a dict iterates its KEYS
```

- **List form**: `[expr for v in arr]`. The source must be a fixed array, and
  the result keeps its **length**, so the list form takes **no filter** —
  a filtered length is not in any type. Filtering a list is a named error
  that points at the dict form or an explicit loop.
- **Dict form**: `{key: expr for v in src [if cond]}`. The source may be an
  array (elements), a dict (keys, insertion order) or a string (bytes, each
  a one-byte string). Keys must be `string`; the filter must be `bool`; a
  repeated key overwrites the earlier value. Output order is source order.
- **The loop variable must be a fresh name** in the function: Aoxn has no
  shadowing, so rebinding an existing local is a named error.
- The body may read any local of the enclosing function. The generated
  helper takes each captured local **by value** — including a function
  pointer (the callee is a captured value) and a **narrowed** nullable
  (captured as its payload). The source expression is evaluated **once**.
- **Sources whose length is not in a type are rejected by name**:
  `range(...)` is a parse error, and so is a second `for` clause (nest a
  comprehension instead).
- Lowering: one `static` helper per SITE (`ax_comp_<n>`, first-use counter),
  whose CALL is emitted where the comprehension appears, so evaluation
  order, short-circuiting and untaken branches behave as written. Prototypes
  are all emitted before definitions, which is what makes nesting work. A
  raise in the body or filter stops the helper at the pending error; the
  enclosing statement's check hops to the handler.
- The helper names derive from a counter and captured locals are sorted by
  name, so the C text is reproducible across processes (no addresses).
- List/dict comprehensions are mirrored in the self-hosted compiler
  (`tests/selfhost_cli.rs`, `tests/c_emitter_parity.rs`); comprehension loop
  variables may emit an extra W001 unused-variable warning on stage 2.
  Programs without comprehensions emit unchanged C, so the fixed point is
  unaffected.

## Generators (v0.56.0, language-gaps C3)

A generator is a **lazy, resumable** function whose body yields values one at a
time. It is written with the ordinary loop you would use and runs until a
`yield` instead of materializing a collection.

```Aoxn
def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def main() -> int:
    for x in count(3):              # pulls 0, 1, 2 lazily
        print(x)
    g = count(2)
    a = next(g)                     # int | None; None means exhausted
    if a is not None:
        print(a)
    if next(g) is None:
        print("done")
    return 0
```

- **Type and syntax.** `generator[T]` is an identifier-led type like
  `dict[V]` / `set[T]`; `generator[T] | None` works. `yield <expr>` is a
  **statement** (not an expression; `x = yield 1` is a named parse error).
  `for x in g:` iterates a generator (`x: T`); `next(g)` is a contextual
  builtin that answers `T | None` when its argument is a generator and leaves a
  user-defined `def next(...)` callable as before. A function is a generator
  iff its declared return type is `generator[T]` **and** its body contains a
  `yield`; `-> generator[T]` without a `yield` is an ordinary factory returning
  a handle.
- **Laziness / resumption.** Calling a generator function only allocates a
  handle and stores the arguments; the body starts on the first `for`/`next`
  pull. `yield e` evaluates `e`, copies the value to the consumer, suspends,
  and the next pull resumes after that statement. Locals, parameters, loop
  counters, `match`/`except` bindings and `with` state survive suspension.
- **Ending.** Falling off the body or a bare `return` ends the iteration
  permanently (later pulls answer `None`/0); `return <value>` in a generator is
  a type error. Generators need not return on all paths; unreachable statements
  are still rejected. Every `yield` must be assignable to `T` (`int` widens to
  `int | None`); `yield` outside a generator, `generator[void]`,
  `generator[ref T]`, `ref` parameters on a generator and `==`/`len`/indexing/
  comprehensions on a generator are named errors.
- **Handles** are shared heap objects (`g2 = g` advances the same iteration);
  they may be parameters, returns, fields, array/dict values, function-pointer
  arguments and nullable values. Generic generators monomorphize, struct
  methods may be generators, defaults apply, `where` constraints are checked.
- **Errors** raised in the body (or in a `yield` expression) propagate at the
  consuming `for`/`next` site, catchable by a surrounding `try`; an uncaught
  raise gets the ordinary report + exit 1, and the generator is done. `try`/
  `except` inside a generator works. A consumer `break`/`return` leaves the
  handle suspended after the last value it handed out.
- **`with` inside a generator** closes the resource when the generator is
  resumed across the exit, or on a raise. Dropping a handle mid-iteration does
  not run cleanup: a GC-enabled build can reclaim the unreachable frame, but
  there are no finalizers, so pending `with` releases are skipped.
- **Lowering**: per-function heap frame `ax_gen_frame_<c>` (parameters + all
  locals + persistent loop state), step function `ax_gen_step_<c>` with
  `switch(state)`/`goto resume_k`, entry point kept as the factory returning
  `ax_gen*`; loop state lives in the frame. Runtime helpers are emitted only
  when generators exist, so non-generator C is byte-identical. Generators are
  mirrored in the self-hosted compiler (`tests/generators.rs`,
  `tests/selfhost_cli.rs`); residual edges: `generator[ref T]` is type-rejected,
  tuple/enum/2-D-container generators inherit element-type edges, and a few
  diagnostics differ by wording or one column. Boundaries: no `send()`,
  `yield from`, generator expressions, comprehensions over generators or
  explicit `close`; an unreachable frame is reclaimable by the automatic GC in
  GC-enabled builds (never in GC-free builds), but there is no finalizer to run
  pending cleanup; `while` conditions do not narrow nullables. See
  `docs/generators-notes.md`; tests `tests/generators.rs` (11).

## References (v0.56.0)

Language-gaps A1 ("no reference type") is closed as an **explicit,
non-escaping reference** — not as default reference semantics. Value
semantics stay the default: `b = a` is a copy, a parameter is a copy, a
`return` is a copy. A `ref` is the one deliberate way to name an object that
already exists, and it is safe without a borrow checker for two reasons:
**it cannot outlive the call it was passed into or the function it was bound
in**, and **every use is definitely preceded by its binding** — the checker
tracks the bound set through `if`/`else`, loops and `try`, so a reference
never names nothing.

```Aoxn
def bump(n: ref int):                 # a `ref` parameter ...
    n = n + 1                         # ... writes the caller's variable

def swap[T](a: ref T, b: ref T):      # generic in the OBJECT type
    t = a
    a = b
    b = t

def main() -> int:
    x = 1
    bump(ref x)                       # the call SAYS `ref` (it must)
    print(x)                          # 2
    r = ref x                         # a reference binding ...
    r = 5                             # ... is written THROUGH (x is 5)
    y = 2
    r = ref y                         # `ref` on the right RE-POINTS r
    r = 7                             # y is 7; x is still 5
    p = Point(x=1, y=2)
    swap(ref p.x, ref p.y)            # fields and array elements name fine
    return 0
```

- **Where a reference may exist**: as the whole type of a **parameter
  (`ref T`)** and as a **local binding (`r = ref x`)**. Nowhere else — a
  reference is never stored inside another type.
- **The word is required at both ends.** A `ref` parameter is called
  `f(ref x)`; a plain `f(x)` is a `type` error, and so is `ref x` handed to a
  value parameter. A call that may modify its argument says so where the
  reader looks.
- **A `ref T` reads as `T`.** Operators, indexing, field access, loops and
  comprehension bodies need no reference form: `r + 1`, `r.x`, `r[0]` and
  `for c in r` all read the object.
- **What may be named**: a variable (a parameter or a local — each lives as
  long as the frame that holds it), a struct field, an array element, or a
  path of those (`ref b.pos.x`, `ref xs[i]`). A reference variable forwards
  the object it names: `ref r` is that object, never the pointer slot. The
  path is evaluated once, at the call or at the binding.
- **T** may be `int`, `float`, `bool`, `string`, a struct, an array or a
  tuple. Not nameable: a nullable (`int | None` is a tagged carrier with no
  single address, even inside a narrowed branch), a `dict` (already a shared
  handle), a function pointer (a plain value) and `void`. `ref ref T` is not
  a type.
- **It never escapes.** A reference cannot be returned, stored in a struct
  field, an array, a tuple or a dict, used as a cast target, or passed through
  a function pointer; a function with a `ref` parameter cannot be a value; a
  `ref` parameter cannot have a default value. (`addr_of(r)` on a reference
  variable is not an escape: it is the address of the OBJECT the reference
  names — the pointer it holds — which is how `stdlib/tvec` copies an
  element straight into a caller's variable.) Each refusal is a named
  `type` error, so nothing reaches codegen.
- **Bindings.** `r = ref x` declares, or re-points, a reference. Every other
  `r = e` writes through it and must have `r`'s type. `r: ref int = 5` is an
  error: a reference starts life bound to an object, never by storing a value
  through a pointer that points nowhere. Re-pointing across types is an error
  (`r = ref s` for a string). Re-pointing a reference *parameter* inside a
  callee moves only the callee's own pointer; the caller's object is
  untouched.
- **Definitely bound.** A reference binding must be bound on EVERY path that
  reaches a use of it. Bindings are function-scoped and nothing else tracks
  initialisation, so the scope table alone would accept a reference declared
  inside an `if` and written through after it — an uninitialised pointer. The
  checker keeps the set of bound references through the function: a binding
  made in both arms of an `if` (or in the one arm that falls through) is
  bound after it, and a loop or `try` body keeps nothing it binds. An arm
  that always leaves (`return`, or a `raise` nothing inside the arm catches)
  contributes nothing to the join; an arm that may leave by `break` or
  `continue` is not tracked, which can only reject — bind before the loop.
  So
  `if c: r = ref x` followed by `r = 5` is a `type` error naming `r`, while
  `if c: r = ref x` / `else: r = ref y` followed by `r = 50` compiles.
  Reference *parameters* are bound by the call and are never subject to this
  rule.
- **Generics.** `def swap[T](a: ref T, b: ref T)` binds `T` to the object
  type, and `ref [T; N]` instantiates per element type and length. A bare
  type parameter never binds to a reference: `def id[T](x: T)` refuses
  `id(ref x)`.
- **`extern def` refuses `ref`.** A C out-parameter has the width of its own
  declaration (Aoxn `int` is 64 bits; most Win32 and CRT out-parameters are
  not), so `ref int` would promise something about bytes C does not
  guarantee. Cross with a raw address (`addr_of(x)` as an `int`) and read it
  back with `load_i64`.
- **`ref` is identifier-led**, like `dict` / `fn` / `as`: it is the operator
  only where a variable could not be followed by what comes next. A struct, a
  variable, a parameter or a function may still be called `ref`, and
  `ref = 3`, `ref(i)`, `ref[0]`, `ref.v`, `ref as int` and `ref is None` all
  keep their old reading.
- **W001** counts a write through a reference as a use of the binding; a
  reference binding that is never used again is still reported.
- Representation: the C pointer to the object's representation
  (`long long*`, `struct Point*`, `char**`). A `ref` parameter is passed as a
  pointer, every use of a reference is `(*r)`, and a `ref` argument is `&obj`.
  There is no runtime and no generated identifier, so a program that does not
  use `ref` emits byte-identical C.
- References are mirrored in the self-hosted compiler (`tests/selfhost_cli.rs`,
  `tests/c_emitter_parity.rs`); generics-instantiated concrete `ref` paths and a
  few other edges are documented in [selfhost notes](selfhost.md). `ref` is
  identifier-led: a program that merely uses the word as a name compiles to the
  same C in both compilers.

## Methods (v0.56.0)

A **method** is an ordinary top-level function whose name is `Type.name`
(dotted): the first parameter is the receiver `self`, and a call
`p.name(args)` on a value whose type is `Type` resolves to it. There is no
class or inheritance; method calls themselves resolve statically from the
receiver's type, while `trait`-typed values add dynamic dispatch (next
section). This is C4's struct-method half, the shape the toolkit already used
by hand (`TableModel` + get/set functions).

```Aoxn
struct Point:
    x: int
    y: int

def Point.norm2(self: Point) -> int:
    return self.x * self.x + self.y * self.y

def Point.scaled(self: Point, k: int) -> Point:
    return Point(x=self.x * k, y=self.y * k)

def main() -> int:
    p = Point(x=3, y=4)
    print(p.norm2())          # 25
    q = p.scaled(2)           # 6 8
    return 0
```

- **The receiver is an ordinary value parameter** (value semantics stay the
  default): a method that must change the caller's object returns the new
  value, or the struct holds a heap handle (`dict[V]`, `set[T]`, `TVec`) whose
  mutators the caller sees. A `self: ref Point` method is refused by name: the
  `ref` spelling belongs at the call, and `p.m()` has nowhere to say it —
  call such a function by name (`Point.add(ref p)`).
- **The receiver may be any expression** (`p.scaled(10).norm2()`); the
  checker resolves the method from the expression's static type. A method
  must be unique per `(Type, name)`; a struct type is the only namespace.
- **No generic methods**: a generic method's monomorphized instance name
  would have to carry the receiver type too. Declare a free generic function
  (`def scale[T](p: T, k: int) -> T`) instead; a call to a generic method
  name is a named error.
- **`for` / `if` / `with` and every other statement are unaffected**: a
  method call is an expression, and `m.f(args)` on a module is still the
  module-qualified call (the resolver tells them apart: a receiver that is a
  local or an expression is a method; a bare module name is a namespace).
- Lowering: the checker records the resolved flat name `<Type>.<name>` on the
  call node (the same address-keyed `call_map` generic instances use); codegen
  emits an ordinary call with the receiver as argument 0 (coerced, `ref`
  eligible, omitted trailing defaults filled). No new runtime, no helper, and a
  program without methods emits byte-identical C.
- Struct methods are mirrored in the self-hosted compiler
  (`tests/classes_traits.rs`, `tests/selfhost_cli.rs`).

## Traits and interfaces (v0.56.0, language-gaps C4)

A **trait** is an interface: method signatures only. A struct opts in with an
`impl Trait for Struct:` block. Trait-typed values are heap handles (`{vtable,
value}`) and dispatch dynamically; `where T: Trait` gives monomorphized static
polymorphism.

```Aoxn
trait Shape:
    def area(self: Shape) -> float
    def name(self: Shape) -> string

struct Circle:
    r: float

impl Shape for Circle:
    def area(self: Circle) -> float:
        return 3.0 * self.r * self.r
    def name(self: Circle) -> string:
        return "circle"

def describe(s: Shape) -> string:        # dynamic dispatch: boxes the value
    return s.name() + "=" + str(s.area())

def describe2[T](s: T) -> string where T: Shape:   # static: monomorphized
    return s.name() + "/" + str(s.area())

def main() -> int:
    c = Circle(r=2.0)
    print(c.area())                      # concrete method call (C4 path)
    s: Shape = c                         # widening: heap box + vtable
    print(describe(s))                   # dynamic dispatch
    print(describe2(c))                  # static dispatch (T := Circle)
    return 0
```

- **`trait Name:`** declares one or more method signatures
  `def m(self: Name, ...) -> R` (no body, no generics/defaults/`ref` params,
  receiver must be `self: Name`). Method order is vtable slot order. `trait`
  and `impl` are keywords.
- **`impl Trait for Struct:`** supplies every declared method with the exact
  signature (`self: Struct` receiver); extra/missing/duplicate methods, bad
  receivers, non-struct targets and duplicate impls are named errors. Impl
  methods lower to ordinary `Struct.method` functions, so concrete calls use
  the existing method path.
- **Static polymorphism**: `where T: Trait` is checked at instantiation
  against the concrete type's impl (or a trait value satisfying its own
  trait); the instance body is checked with `T` substituted and dispatches
  directly. `T := Shape` in the same generic dispatches dynamically.
- **Dynamic polymorphism**: a trait-typed value is a heap box `{vtable*, value}`.
  A concrete struct widens implicitly wherever a trait is expected: annotated
  let/assignment, call argument, return, struct-literal field, dict insert,
  annotated array literal (`xs: [Shape; 2] = [c, r]`), and a join in an
  array literal (`[s, c]` with `s: Shape`). Widening copies the struct into
  the box; copies share the handle. Calls go through the per-method dispatch
  helper → vtable → shim → concrete impl. Trait values nest in fields,
  arrays, dicts, tuples and `Shape | None`; trait methods may take/return
  trait values. Two distinct concrete structs in an unannotated array have no
  common type — annotate.
- A trait value is **opaque**: only its declared methods (field access,
  construction, `match`, `with`, `==`/ordering, `print`, `in`, `len`,
  operator overloading and downcasts are refused). Methods take `self` by
  value; mutating through a trait handle needs a heap handle field or
  returning a new value. There is no user-facing free: in GC-enabled builds an
  unreachable box is reclaimed by the automatic GC (and in GC-free builds it
  is never freed), like other handles. See
  [Memory management](#memory-management-v0560-language-gaps-a3).
- C vtable/box/shim/dispatch helpers are emitted only when traits/impls are
  declared, so programs without traits emit byte-identical C. Traits/impl are
  mirrored in the self-hosted compiler, with static `where` and dynamic
  vtable dispatch (`tests/classes_traits.rs`, `tests/selfhost_cli.rs`,
  `tests/c_emitter_parity.rs`). Boundaries: no classes,
  inheritance, default method bodies, downcasts, trait subtyping, generic
  trait methods, associated types, or traits for enums/scalars. See
  `docs/classes-traits-notes.md`.

## Operator overloading (v0.56.0)

A struct type opts an operator in by declaring the protocol method
`def T.op_<name>(self: T, other: <right operand type>) -> R` (unary ones take
only `self`). The LEFT operand's struct type picks the method; builtin types
never overload, and an implicit conversion is still a type error.

```Aoxn
struct Vec2:
    x: int
    y: int

def Vec2.op_add(self: Vec2, other: Vec2) -> Vec2:
    return Vec2(x=self.x + other.x, y=self.y + other.y)

def Vec2.op_eq(self: Vec2, other: Vec2) -> bool:
    return self.x == other.x and self.y == other.y

def Vec2.op_neg(self: Vec2) -> Vec2:
    return Vec2(x=0 - self.x, y=0 - self.y)

def main() -> int:
    a = Vec2(x=1, y=2)
    b = Vec2(x=3, y=4)
    c = a + b                  # 4 6
    print(a == Vec2(x=1, y=2)) # true
    print(a == b)              # false
    f = -a                     # (-1, -2)
    return 0
```

- **Protocol names**: `op_add` `op_sub` `op_mul` `op_div` `op_mod` `op_pow`
  `op_shl` `op_shr` `op_and` `op_or` `op_xor` (binary, `self` + one other) and
  `op_eq` `op_ne` `op_lt` `op_le` `op_gt` `op_ge` (comparisons, MUST return
  `bool`) plus the unary `op_neg` `op_invert` `op_not` (`op_not` returns
  `bool`). `is` / `is not` / `in` / `not in` / `and` / `or` are NEVER
  overloadable.
- **The left operand decides**; there is no reflected method (`1 + p` is a
  named error, not a call to `P.op_add`).
- **The trigger is strict**: only a `Type::Struct` receiver whose type
  declares the method. An `int + float` stays a type error (`'+' requires
  two int or two float operands`), because builtin types have no methods and
  the language refuses implicit conversion — the "weakens verifiability"
  concern is answered by the strict trigger, not by loosening the rule.
- **Arity and return are checked**: a binary protocol method takes exactly two
  parameters with `self: T` first; an ordering protocol must return `bool`
  (a struct result would be usable as a condition only by accident).
- The checker records the protocol method's flat name on the operator node;
  codegen emits a plain call (`emit_binary` / the unary arm consult the same
  `call_map`). `compute_fn_raises` records a `#op_<name>` wildcard for every
  overloaded operator so a raising implementation still propagates; a program
  that uses no overload emits byte-identical C.
- Operator overloading is mirrored in the self-hosted compiler alongside
  struct methods (`tests/classes_traits.rs`, `tests/selfhost_cli.rs`).

## `with` statements (v0.56.0)

`with <resource> as <name>: <body>` acquires a resource, binds it to a fresh
local `name`, and calls `def Type.close(self: Type)` when the block is left —
deterministically, on every exit path. This is C6's answer to "no RAII": the
release is emitted by the compiler, so it cannot be forgotten and it also
runs while an exception unwinds.

```Aoxn
struct Res:
    id: int

def Res.close(self: Res):
    print("close", self.id)

def main() -> int:
    with Res(id=1) as a:
        with Res(id=2) as b:
            print("nested", a.id, b.id)
    return 0
# nested 1 2 / close 2 / close 1
```

- **The resource must be a struct type with a `close` method** taking it by
  value (`def T.close(self: T)`). A file/socket can be a struct wrapping its
  handle; the method is the release. A `close` that takes its receiver by
  `ref` is refused by name (the call site has no `ref` word).
- **`name` must be a fresh local** (the body must be able to name the
  resource); it is an ordinary local of the function (a struct **value**, or a
  heap handle whose close frees the block). Re-assigning `name` in the body
  does not change what gets closed: the emitter captures the acquired value in
  a hidden slot at entry and releases THAT.
- **Released on every exit path, innermost first**: normal completion,
  `return` (the result expression is evaluated first), `raise` and the pending
  error propagation checks, `break` and `continue` out of an enclosing loop,
  and a raise in the resource expression itself (the body and release do not
  run — the resource was never acquired). A `try`/`except` whose `with` raises
  releases the `with` before the handler runs.
- Lowering: the checker resolves the release method (`<Type>.close`) and
  validates the resource type; codegen emits the acquire into a hidden slot
  plus the release call at each exit site. A `with` body that always leaves
  contributes that verdict to the enclosing function's all-paths-return /
  unreachable-statement checks. No runtime helper; a program without `with`
  emits byte-identical C.
- `with` cleanup is mirrored in the self-hosted compiler
  (`tests/selfhost_cli.rs`, `tests/pipeline.rs`).

## Platform query

- `target_os() -> string` - compile-time platform query, folded to a
  module-internal string constant by the compiler (it is **not** a runtime
  syscall). Both compilers (Rust and self-hosted) resolve it the same way, so
  the value is stable within a build and identical between compilers on the
  same machine: each compiler folds the OS it was BUILT on. A Windows build
  folds "windows"; a Linux build folds "linux" (v0.46.0); the v0.56.0
  macOS core port folds "macos"; other hosts fold "other". The self-hosted
  compiler needs no mirror
  of the platform check: `selfhost/codegen.ax`'s builtin emitter calls
  `target_os()` itself, whose value was burned in by whatever compiler built
  it - so every stage of the fixed-point chain folds the same host OS, and
  the fixed point (stage 1 and stage 2 built and run on the same machine)
stays byte-identical by construction.

## Memory management (v0.56.0, language-gaps A3)

### Value copy vs shared handles

Assignment, parameter passing and returns **copy** the value by default; there
is no default reference semantics. The split is:

- **Copied by value (no shared heap):** `int`, `float`, `bool`, `string`
  (immutable bytes; copies share the underlying bytes safely), fixed arrays
  `[T; N]`, structs, tuples, nullables `T | None`, raw function pointers
  `fn(...) -> ...`, and `ref T` bindings/parameters.
- **Shared heap handles (copies the handle, aliases the payload):** `dict[V]`,
  `set[T]`, `enum` tagged unions, `Any` scalar boxes, closure environments,
  generator frames, trait-typed boxes (`vtable* + copied value`), and
  `ReflectValue` boxes. `Vec`/`TVec`/`StrBuf` buffers are handles too: an inner
  vector read out of an outer one is a copy of its handle, and the caller
  writes the handle back after a mutation that can reallocate.

A copied struct or array never aliases the original; two copies of a handle
do. `b = a` on a handle still shares the block; the only deliberate ways to
reach an existing object are `addr_of(x)` (raw address for the load/store
builtins) and a `ref T` parameter or binding.

### References: no borrow checker, non-escaping and initialized

`ref` is an explicit, non-escaping alias to one live object. There is **no
borrow checker, no ownership system and no move semantics**: a `ref` is not
tracked for aliasing or lifetime beyond its scope. The checker guarantees only
two things: the reference cannot escape the call it was passed into or the
function it was bound in (it cannot be stored, returned, or held by a
closure), and every use is definitely preceded by binding (the bound set is
tracked through `if`/`else`, loops and `try`). Indexing through a reference is
unchecked; `addr_of` performs no lifetime check. See [References](#references-v0560).

### Unchecked memory and defined edge cases

- **Arrays and raw memory are unchecked.** Out-of-bounds array indexing, and
  the raw-memory load/store builtins (`as_ptr`, `store_i64`, `store_u8`, ...)
  on a bad address, are undefined behaviour, exactly as in C. There are no
  runtime bounds checks.
- **Strings are bounds-clamped.** `s[i]` out of range returns the empty string;
  slices clamp to the bounds and may have open ends. Strings are immutable
  NUL-terminated byte buffers; this clamping applies to the string builtins
  only, not to raw addresses.
- **Integers wrap.** Signed integer overflow wraps two's-complement (clang
  `-fwrapv`); it is specified behavior, not undefined. Division by zero and
  modulo by zero raise through the ordinary error slot; `MIN / -1` wraps to
  `MIN` and `MIN % -1` is 0.
- `TVec` element addresses expire on the next growth; `std/arena` pointers
  used after reset/close are undefined.

### Automatic GC (default, conservative mark-sweep)

Aoxn has **automatic memory reclamation** for ordinary programs built by the
Rust or selfhost driver with the header injected. `aoxn run`, `aoxn build` and
`aoxn test` compile the generated C with a header-only conservative mark-sweep
GC runtime (`runtime/aoxn_gc.h`) injected through clang `-include`; the emitted
C text is unchanged. The runtime
redirects generated-code and stdlib `malloc`/`realloc`/`free`/`calloc` sites to
the collector, so strings (`+`, f-strings, `str()`, `s[i]`, slices, ...),
`dict`/`set`/enum/`Any` handles, closure environments, generator frames, trait
boxes, `ReflectValue` boxes, `Vec`/`TVec`/`StrBuf` buffers and other stdlib
allocations are reclaimed once unreachable — cycles included. Collection is
automatic at `max(2 × live bytes, 1 MiB)` and may be requested explicitly with
`ax_gc_collect()` (declared as an `extern def` with a `long long` signature).

- **Switches.** `AOXN_NO_GC=1` disables injection (old never-freed behaviour);
  `AOXN_GC_RUNTIME=<path>` selects an alternate header (development). Both are
  part of the executable cache key.
- **Conservative, non-moving.** Stale pointer-sized values in scanned stack
  slots or callee-saved registers can retain dead blocks longer; there is no
  compaction. Collection happens at allocation points or an explicit safe
  point, not at last use.
- **Roots are scanned memory only.** The owner thread's native stack,
  callee-saved registers captured with `_setjmp`, the error slot `ax_err_msg`,
  an explicit root array and pinned blocks are scanned; reachable payloads are
  traced. `as_ptr` / `addr_of` / `store_i64` do not pin or root, and pointers
  hidden in foreign/Rust/OS memory, non-scanned statics, another thread's
  stack, or encoded/bit-packed integers are not roots. Use `ax_gc_pin_ll` /
  `ax_gc_root_add_ll` when a pointer must survive outside scanned memory.
  Pointers at unaligned offsets inside scanned memory are found by byte-stride
  scanning.
- **Threads.** Thread creation through `CreateThread`/`pthread_create` sets a
  sticky latch that turns automatic collection off for the rest of the run;
  `ax_gc_threads_enter`/`leave` and `ax_gc_set_thread_count(n > 1)` also latch
  it. Only the owner thread can collect, and only when no worker is counted
  live (`ax_gc_threads_enter/leave`, or all workers joined). Worker allocations
  are tracked and can be collected explicitly by the owner after join; worker
  stacks/registers are never scanned. Fibers/stack switching are unsupported.
- **FFI ownership.** Aoxn `malloc` pointers are GC blocks with hidden headers:
  foreign code must not `libc-free`/`libc-realloc` them and must pin/root any
  Aoxn pointer it keeps across collections. Foreign-allocated memory is owned
  by the foreign side; Rust-bridge libc allocations (for example macOS HTTP
  `leak_bytes`) stay uncollected.
- **No finalizers or weak references.** `with`, `Arena.close`, `vec_free`,
  `tvec_free` and other explicit cleanup still run. A dropped generator handle
  can have its frame reclaimed without pending `with` cleanup running.

### GC-free build paths

The header injection is mirrored by both compiler drivers: the Rust CLI and the
selfhost CLI/driver (`selfhost/codegen.ax`) inject the same header by default.
A build is GC-free only on one of the explicit paths:

- `aoxn c` output compiled by hand with clang (the printed C carries no
  header);
- `AOXN_NO_GC=1`, on either the Rust or the selfhost driver;
- a selfhost-built binary only when it was built with that opt-out (the
  selfhost default build injects the header, like the Rust CLI).

GC-free builds retain the old malloc/free (never-freed) behaviour. The emitted C
text is identical across all paths, so emitter parity and the selfhost fixed
point are unaffected.

- **Not a memory-safety guarantee.** Use-after-free, double-free, freeing or
  reallocating an interior pointer, wrong FFI declarations, out-of-bounds array
  indexing and unchecked raw memory remain undefined behaviour. The GC is
  conservative and non-moving; ASan fake stacks and fibers are unsupported; on
  Linux before glibc 2.34 weak pthread symbols may be unavailable and the
  collector declines to sweep (it still allocates but never collects);
  unsupported targets likewise degrade to never collecting.

### Arena

`stdlib/arena` remains an opt-in deterministic region allocator with
`with arena_new() as a:` / `arena_reset`; it is unchanged and remains useful
for known-boundary memory and GC-free builds. GC never makes a pointer used
after `arena_reset`/`Arena.close` valid.

This closes language-gaps A3 for ordinary single-threaded programs built by
either driver **with these boundaries**, not as a claim that all memory is
fully managed.
See [gc notes](gc-notes.md) for the design and test evidence.

## Tooling contract (AI-native)

This section states the CLI as a verifiable machine contract: the report
schema, the identifiers a caller may rely on, the determinism guarantees, and
the exit codes. Each commitment cites the existing entry point or test that
pins it; `tests/tooling_contract.rs` drives the compiled `aoxn` binary
(`CARGO_BIN_EXE_aoxn`) for the black-box pins.

### Commands (file-driven, non-interactive)

- `Aoxn build file.ax [-o out] [--O0|--O1|--O2|--O3]` — native executable
  (O3 default: the level selects the clang `-O` used to compile the generated C).
  The clang compile includes the injected GC runtime header by default
  (`AOXN_NO_GC=1` opts out); see [Memory management](#memory-management-v0560-language-gaps-a3).
- `Aoxn run file.ax [-- args...]` — compile and run; the arguments after `--`
  reach the program through `argc()`/`arg(i)` (v0.42.0).
- `Aoxn test <file.ax|dir> [--O0|--O1] [-l lib] [--json] [-- args...]` (v0.56.0)
  — discover the entry file's top-level `def test_*` functions (no
  parameters, no generics, `void` return; a signature the driver cannot call
  is a diagnostic), generate a driver that registers them with
  `stdlib/unittest`, build it, run it and exit 1 if any test failed. A
  directory argument runs each `test_*.ax` directly inside it (byte-sorted, no
  recursion), continues past a failing suite and ends with
  `SUMMARY files=N failed_suites=M`; a suite that will not compile stops the
  run. Discovery reads the AST only — `check`-like, no clang needed; the
  entry is imported by absolute path, so the file may also declare `main`.
  Evidence: `src/testcmd.rs`, `tests/pipeline.rs`.
- `Aoxn check <file.ax> [--json]` — run the pipeline through codegen and discard
  the C text; the product is the diagnostics and the exit code. Never invokes
  clang or rustc. Evidence: `src/main.rs::cmd_check`, `tests/tooling_contract.rs`.
- `Aoxn c <file.ax> [--json]` — print the generated C text (v0.29.0: the
  C-emitting backend is the only backend; `Aoxn ir` is kept as a deprecated
  alias). The printed text does not contain the injected GC runtime header and
  compiling it by hand stays GC-free. Evidence: `src/main.rs::cmd_c`,
  `tests/c_emitter_parity.rs`, `tests/tooling_contract.rs`.
- `Aoxn symbols <file.ax> [--json]` — list top-level declarations, signatures,
  positions and imports; runs the loader and parser only, no typecheck, no
  codegen, no clang. Evidence: `src/symbols.rs`, `tests/symbols.rs`,
  `tests/tooling_contract.rs`.
- `Aoxn doctor [--json] [--no-smoke]` (v0.30.0) — report the install root,
  the stdlib, the resolved clang and its version, then compile and run a
  one-line program that imports the stdlib; exit code 0 means the toolchain
  works. `--json` is the machine-readable form. Evidence: `src/doctor.rs`.
- `Aoxn version` — the compiler version.
- `--deny-warnings` / `-Werror` (v0.57.0) — treat warnings as errors on
  `check`/`c`/`build`/`run`/`test` (see the JSON report schema below); both
  the Rust and selfhost CLIs accept it.

The compiler never reads source from stdin and never prompts; every input is a
file argument. A closed/empty stdin is the normal batch mode. Evidence:
`tests/tooling_contract.rs` (check/c/symbols run with an empty piped stdin).

### Diagnostic JSON report schema

With `--json`, every command that can report diagnostics emits one report
document on **stderr**:

```text
{"ok": <bool>, "errors": [<Diag>], "warnings": [<Diag>]}
```

Each `<Diag>` object has exactly these fields:

| Field | Type | Value |
|---|---|---|
| `stage` | string | One of the stable tokens: `lex`, `parse`, `type`, `resolve`, `codegen`, `internal`, `link`, `io`, `asset`, `cc`. |
| `severity` | string | `"error"` or `"warning"`. |
| `code` | string | Stable machine-readable tag for the diagnostic. Errors always carry a non-null code from the [error-code table](#error-codes); warnings use `W001` (unused binding) or `W002` (typed hole). |
| `file` | string | Source file path as registered in the compilation; `""` for positionless compiler/link/cc-stage diagnostics. |
| `line` | int | 1-based source line; `0` when the diagnostic carries no source position. |
| `col` | int | 1-based source column; `0` when positionless. |
| `message` | string | Human-readable description; JSON-escaped. Not a stable machine contract (see below). |

- By default `ok` is `true` exactly when `errors` is empty; `warnings` never
  flip it to `false`. With `--deny-warnings` (alias `-Werror`), any warning
  makes the command exit `1` and sets `ok` to `false` even though `errors`
  stays `[]`; warning entries keep `"severity":"warning"` and their `W001`/
  `W002` code (they are not rewritten as errors). In plain text the warnings
  are followed by `error: warnings treated as errors (--deny-warnings)`.
  `--deny-warnings` is accepted by `check`, `c`, `build`, `run` and `test`;
  the command fails before printing C text, publishing an executable or
  running the program/tests, and `build`/`run` bypass the cache so warnings
  are always re-evaluated. The document is printed on success too (with an
  empty `errors` array), so a caller never has to parse human text to learn
  the outcome. Evidence: `src/lib.rs::report_to_json_with_policy`,
  `src/main.rs`, `selfhost/cli.ax`, `tests/deny_warnings.rs`.
- Stream placement: for `check`, `c`, `build`, `run`, `test` and `doctor`, the
  report goes to **stderr**; stdout holds the command's product (C text, symbol
  document, executable path, or the child program's stdout). For `symbols`,
  the success document (`{"symbols": [...]}`) goes to **stdout**; a failure
  report still goes to stderr. Evidence: `src/lib.rs::report_to_json`,
  `src/main.rs`, `tests/symbols.rs`, `tests/selfhost_cli.rs`,
  `tests/tooling_contract.rs`.
- `--json` is accepted by `check`, `c`, `symbols`, `build`, `run`, `test` and
  `doctor`; without the flag the same diagnostics are printed as human text on
  stderr.

### Error codes

Every error diagnostic carries a stable, non-null `code` of the form
`E_<SUBSYS>_<NNN>`. Codes are **added, never renamed**: a diagnostic that is
reclassified keeps the old code valid in the table, and new categories append
new numbers. Each diagnostic emission point carries its documented code
explicitly: the code is chosen by trigger category at the call site, never
inferred from the message wording. A diagnostic therefore always serializes
with a documented code rather than `"code":null`; message prose is unstable
(see [Stable identifiers vs prose](#stable-identifiers-vs-prose)).

| Code | Stage | Trigger category | Description |
|---|---|---|---|
| `E_LEX_001` | `lex` | Lexical error | Illegal character, unterminated string/literal, unmatched bracket, invalid numeric/float literal, bad escape. |
| `E_PARSE_001` | `parse` | Syntax structure error | Expected token missing, unexpected token, incomplete block/declaration/statement, malformed top-level declaration. |
| `E_TYPE_001` | `type` | Name / declaration conflict | Function/struct/enum/trait/impl duplicate definition, duplicate parameter/field/variant/binding, duplicate import name, redeclaration clash. |
| `E_TYPE_002` | `type` | Type mismatch | Incompatible types in assignment/initialization/return/operator/branch; misuse of `void`; element/container element type mismatch. |
| `E_TYPE_003` | `type` | Undefined name | Reference to an undeclared/undefined variable, function, type, field, variant or member. |
| `E_TYPE_004` | `type` | Call / arguments | Wrong argument count or type, closure/function calling convention, default-parameter rules, extern signature constraints, `main` signature. |
| `E_TYPE_005` | `type` | Control flow | Illegal `return`/`break`/`continue`, unreachable control flow, program with no `main`. |
| `E_TYPE_006` | `type` | Reference | `ref` binding/assignment/deref error, reference storage constraint, assignment through a read-only target. |
| `E_TYPE_007` | `type` | Generic / trait / impl | Generic constraint unsatisfied, duplicate/missing trait method, impl resolution, generic edge cases. |
| `E_TYPE_008` | `type` | Lambda parameter inference | A lambda parameter has no type and no expected callable type supplies one; add an annotation or a callable target type. (Self-hosted internal malformed-AST guards also keep this code, but they are not reachable from user source.) |
| `E_TYPE_009` | `type` | Match / pattern shape | `match` is not exhaustive over all enum variants, or a case binds the wrong number of variant fields. |
| `E_TYPE_010` | `type` | Assignment / addressability | Invalid assignment target, writing a field of a narrowed nullable, or taking the address of a narrowed nullable. |
| `E_TYPE_011` | `type` | Literal / collection shape | Empty array/dict/set literal needing an annotation or source element, non-positive array replication count, array comprehension filter without a type, or tuple index not a literal / out of range. |
| `E_TYPE_012` | `type` | Format specifier | Malformed or unsupported f-string format specifier for an int/float value. |
| `E_TYPE_013` | `type` | Declaration / constraint shape | Unknown `where` constraint, trait name reserved for a builtin capability, or recursive struct definition. |
| `E_TYPE_014` | `type` | Lambda / fn-pointer boundary | A lambda captures an outer local but is given a raw `fn(...) -> ...` target type; use `closure(...) -> ...` so the environment can be carried. |
| `E_RESOLVE_001` | `resolve` | Module / symbol resolution | Imported name absent, module name bound twice, same-named symbol coming from multiple modules, or `extern def` redeclarations with differing signatures (identical signatures merge). |
| `E_CODEGEN_001` | `codegen` | Codegen backend failure | C backend hit an invariant while emitting C text or writing its artifact. |
| `E_LINK_001` | `link` | Link failure | Linker executable missing, link process cannot be spawned, linker returns non-zero. |
| `E_IO_001` | `io` | File / import error | Cannot open/read/create a file, circular import, invalid entry/path. |
| `E_ASSET_001` | `asset` | Asset load error | Stylesheet or referenced resource (font, image, SVG) fails to read, inline or rewrite. |
| `E_CC_001` | `cc` | C compiler backend | C compiler (clang/rustc) rejects the emitted text, or the backend process cannot be spawned. |
| `E_INTERNAL_001` | `internal` | Compiler internal error | Compiler bookkeeping invariant violated, cache race, state that should not occur; reportable as a defect. |

Coverage limits: the Rust CLI has real CLI probes for every code in the table
except `E_CODEGEN_001` and `E_INTERNAL_001`; those two have no known
source-level fixture and are pinned as **constructed-only** diagnostics in
`tests/error_codes.rs`. `E_ASSET_001` and package-manager diagnostics are
produced only by the Rust toolchain (the selfhost CLI explicitly refuses CSS
assets and `pkg` commands). `E_TYPE_008` in selfhost also covers internal
malformed-AST guards that user source cannot reach.

Warning codes:

| Code | Severity | Meaning |
|---|---|---|
| `W001` | warning | Unused binding (assigned/declared but never read). |
| `W002` | warning | Typed hole (`todo("...")`); the message names the expected type (see Builtins). |

### Stable identifiers vs prose

- Stable across releases and across compiler stages: the `stage` tokens,
  the two `severity` values, the error `code` table above, and warning `code`
  tags (`W001` unused binding; `W002` typed hole; new tags are added, not
  renamed). A tool should match on `stage`, `severity` and `code`, not on
  message text.
- Not a stable contract: diagnostic wording, file prefixes, and some column
  offsets. The self-hosted stage may phrase a few diagnostics differently or
  report a column off by one for the documented edges (see
  [selfhost notes](selfhost.md)). Every error carries a documented non-null
  code; a caller should not tolerate `null` in `code`.
- Evidence: `src/lib.rs::Diag` (every emission point passes its explicit `code`), `src/typecheck.rs` (W001),
  `tests/tooling_contract.rs` (schema field presence and `ok` true/false pins),
  `tests/error_codes.rs` (code non-null, in-table and determinism pins).

### Determinism and reproducible C output

- The emitted C text is deterministic: it contains no process addresses,
  timestamps, random seeds, or hash-map iteration order. Helper, enum and
  struct names derive from source and first-use order; captured locals are
  sorted by name; the report and C text do not embed addresses.
- The same source compiled twice produces byte-identical C, and two separate
  compiler processes produce the same bytes. The C text is independent of the
  chosen clang optimization level (the level only selects compiler flags).
- Evidence: `tests/reflection.rs`
  (`reflection_c_is_emitted_only_when_used_and_is_deterministic`, in-process
  byte equality), `tests/c_emitter_parity.rs` (Rust emitter vs self-hosted
  emitter byte parity on the common subset), `tests/pipeline.rs` (ordered
  helpers and iteration pins), and `tests/tooling_contract.rs` (two CLI
  processes, `c` stdout byte-for-byte identical).

### `symbols` JSON structure

`aoxn symbols <file> --json` emits one document on stdout:

```text
{"symbols": [<Symbol>]}
```

Each `<Symbol>` object:

| Field | Type | Value |
|---|---|---|
| `kind` | string | `"function"` or `"struct"`. |
| `name` | string | Declaration name (struct or function). |
| `signature` | string | Source-text signature, e.g. `def f(a: int) -> int`. |
| `file` | string | File the declaration lives in (an import reports its own file). |
| `line` | int | 1-based definition line. |
| `column` | int | 1-based definition column. |
| `end_line` | int | Last line of the declaration; equals `line` for one-liners. |
| `ret` | string | Declared return type, including `"void"`; empty for structs. |
| `extern` | bool | `true` for `extern def`; declared here, implemented in C. |
| `params` | array | `[{"name": <string>, "type": <string>}]`; empty for structs. |
| `fields` | array | `[{"name": <string>, "type": <string>}]`; empty for functions. |

A file with no top-level declarations emits `{"symbols":[]}`. Evidence:
`src/symbols.rs`, `tests/symbols.rs`, `tests/tooling_contract.rs` (required
fields present on a function and a struct).

### Exit codes and batch behavior

| Code | Meaning |
|---|---|
| `0` | Success. Warnings are allowed; the JSON report has `ok: true`. |
| `1` | A diagnostic stopped the pipeline (`lex`/`parse`/`type`/`io`/`asset`/`cc`/`link`); the report has `ok: false`. A test suite that fails, or a test directory with no `test_*.ax`, also exits 1. |
| `2` | Usage error: missing input file, unknown command or flag, more than one source path, or a malformed option. Reported as prose on stderr, without a JSON report document. |

- `Aoxn test` walks a directory byte-sorted, continues past failing suites,
  and exits 1 if any suite failed; `SUMMARY files=N failed_suites=M` is the
  batch verdict.
- Evidence: `tests/symbols.rs` (0/1/2 pins), `tests/selfhost_cli.rs` (usage
  exit 2), `tests/tooling_contract.rs` (exit code per command).

### Build cache and compile options

- Optimization levels: `--O3` (default), `--O2`, `--O1`, `--O0` select the
  clang `-O` level used to compile the generated C. The **C text itself is
  level-independent** - the level only picks compiler flags. `--O1` roughly
  halves compile time on large inputs and is recommended for iteration and
  compile-time-sensitive CI (inlining-heavy code is slower at runtime, loop
  code is unaffected).
- The C backend is the only backend (`--backend c` is accepted for
  compatibility). There is no IR, no pass pipeline, and no `nsw`/`nuw`
  refinement: `AOXN_PASSES`, `AOXN_DUMP_IR`, `AOXN_BACKEND` and `AOXN_CG_TRACE`
  are **dead** since v0.29.0 and silently ignored.
- `Aoxn run` and `Aoxn build` share one content-hash cache of the built
  executable: the key covers the content of the entry file *and all
  transitive imports*, plus the compiler binary, every codegen-affecting
  option (`--O*`, `--cpu`, `AOXN_CPU`, `-l`/`-L`, resolved clang path,
  `AOXN_NO_GC` and `AOXN_GC_RUNTIME`) and the
  output-relevant link flags. `target/cache` holds the entries
  (`AOXN_CACHE_DIR` to relocate, `AOXN_NO_CACHE=1` to disable, 64-entry
  approximate LRU). Re-running or re-building an unchanged program skips
  compile and link (`run` executes the cached exe; `build` copies it to the
  `-o` destination). Any source or option change is a miss; output is
  identical to a fresh compile either way.
- `--clang-arg <flag>` (repeatable, v0.42.0) - forward a flag verbatim to
  **every** clang invocation, compile and link alike: `-g` for debug info,
  `-fsanitize=undefined` for the UB the language leaves unchecked,
  `-fno-strict-aliasing` — `-g` is also spelled as its own flag. The flags
  join the cache key, so switching them rebuilds.
- `--cc-warnings` (v0.42.0) - stop passing `-w`, so clang's own warnings about
  the emitted C are shown. This is how a wrong `extern def` signature becomes
  visible (clang knows many libc prototypes) instead of silently misbehaving.
- A C-compiler failure is a `cc`-stage diagnostic, not `internal`: the usual
  cause is a user-written `extern def` that contradicts a C declaration, and
  the message keeps the clang error text plus the path of the retained `.c`.
- `AOXN_DUMP_C=1` - dump the generated C to stderr; `AOXN_TIME=1` - per-phase
  wall clock; `AOXN_TC_TRACE=1` - per-function typecheck markers;
  `AOXN_CLANG=<path>` - select the clang executable;
  `AOXN_CLANG_ARGS` - newline-separated flags, the env-var form of
  `--clang-arg`; `AOXN_CC_WARNINGS=1` - same as `--cc-warnings`;
  `AOXN_NO_GC=1` - opt out of GC runtime injection; `AOXN_GC_RUNTIME=<path>` -
  use an alternate GC runtime header (development).

## C interoperability and verification

The C backend is not a C source importer or a general C header binding generator.
Aoxn `int` emits `long long`, `float` emits `double`, `bool` emits C `int`, and
`string` emits `char *`. Fixed-arity extern declarations must match the actual
external function: C `int`, `_Bool`, variadic signatures and arbitrary
struct-by-value APIs are not automatically compatible. Internal Aoxn aggregate
calls are not a public promise of arbitrary C aggregate interoperability.

Direct Rust-emitter/self-hosted-emitter C-text comparison and the cross-stage
self-host fixed point test different things. Exact parity is limited to the
explicitly tested common subset (`tests/c_emitter_parity.rs`). The self-hosted
compiler mirrors `None`/nullable, `dict`, function pointers, exceptions,
namespace/selective/aliased imports and the other features listed in
[selfhost notes](selfhost.md); the remaining selfhost gaps are package-manager
commands, CSS assets/`--emit-assets`/`--tailwind`, single-source CLI
invocation, and the `.rs`/reflection/generator/diagnostic edges listed there.
Parameter defaults are not parsed by the self-hosted stage.
See [C compatibility and emitter parity](c-compatibility.md) for the mapping,
intentional semantic differences, tests and limits. This does not change the
language's existing unsafe-memory or FFI contract.
The GC runtime header is injected at compile time (`-include`), not into the
emitted C, by both the Rust and selfhost drivers; `aoxn c`/manual-clang and
`AOXN_NO_GC=1` builds are GC-free, and the FFI ownership/rooting rules are in
[Memory management](#memory-management-v0560-language-gaps-a3).

## Platform support

| Platform | Status | Toolchain |
|----------|--------|-----------|
| Windows x86_64 | first-class target | MSVC Build Tools + clang (winget LLVM provides it) |
| Linux x86_64 | supported since v0.46.0 | clang (distro packages); the X11 UI backend additionally links libX11/libXft |

Windows carries the installer and the release packaging. Linux runs the
compiler, the whole test suite (its own CI job) and the `stdlib/ui_x11.ax`
UI backend; `target_os()` folds `"windows"` on a Windows build and
`"linux"` on a Linux build (see the Platform query section above).
macOS support, with a native UI backend, remains out of reach for a
language whose `extern def` cannot pass structs by value — see
`docs/platform-support.md` for the whole story.

Since v0.29.0 the compiler has no LLVM dependency: codegen emits ISO C and
clang compiles it (`AOXN_CLANG`, `PATH`, or the toolchain's own
`toolchain/bin` locate the driver).

## Performance

Aoxn lowers to ISO C and compiles with clang O3 to native machine code —
measured at parity with `clang -O3` on identical algorithms (see
`examples/bench_*.ax`):
loop sum, array scan, struct copies, for-loop iteration, and string
build/compare all land within ±5% of clang.

## Standard library

`stdlib/stdlib.ax` is written **in Aoxn itself** and compiled together with
the program: math (`abs/min/max/clamp/pow_i/gcd/lcm/isqrt/is_prime/hypot`
+ `sqrt`/`floor`/`ceil` via FFI), and generic search/sort/aggregation:
`sort`, `linear_search`, `binary_search`, `max_of`, `min_of`, `reverse`,
`sum_int`, `sum_float` — all parameterized by element type and length.

## Roadmap

Ordered by how much they cost the language's Python parity.
1. ~~Remaining Python operators and forms~~ — **`**` shipped in v0.51.0**
   (right-associative power; `-2 ** 2` is `-4`); **`in` / `not in` shipped in
   v0.51.2** (array element, string substring, dict key); **list/dict
   comprehensions** shipped (v0.56.0) — the list form keeps the source's
   length (so no filter), the dict form takes `if` and string keys.
2. ~~Conditional expressions~~ — **`a if c else b` shipped in v0.51.0** (both
   branches must have the same type). ~~Multiple assignment / unpacking~~
   **`a, b = f()` shipped (v0.56.0)** on tuple types `(A, B)`, which are
   also return/parameter types; element reads take a literal index.
3. ~~Default parameter values~~ — **`def f(x: int = 3)` shipped in v0.51.0**
   (materialized at the call site). ~~References (language-gaps A1)~~ —
   **`ref T` shipped (v0.56.0)** as explicit, non-escaping parameters and
   bindings: value semantics stay the default, and a reference can never be
   stored, returned, or passed to `extern def` (see §References).
4. Package layout (`aoxn.toml` / legacy `aoxn.json` `exports` conventions are already honoured;
   publishing conventions are not). Module qualification and selective
   imports **shipped in v0.43.0**.
5. ~~String indexing / iteration~~ — **shipped in v0.51.2**: `s[i]` yields a
   **one-byte** string and `for c in s` walks bytes. There is no `char` type
   and none is coming — `len(s)` is `strlen`, so the language is byte-wise
   end to end. ~~f-string format specifiers~~ — **shipped (v0.56.0)**
   for `int`/`float` (`{x:.2f}`, `{n:08x}`, `{n:b}`), mirrored in the
   selfhost compiler with byte-identical C. Raw newlines are accepted inside
   string literals, so multi-line f-strings work in both front ends.
6. ~~Memory~~ — **automatic conservative mark-sweep GC shipped (v0.56.0,
   language-gaps A3)** for ordinary single-threaded programs built by either
   compiler driver (`aoxn run`/`build`/`test`); `AOXN_NO_GC=1` opts out, and
   `stdlib/arena` remains an opt-in deterministic region allocator. GC-free
   builds (`aoxn c` + manual clang, or `AOXN_NO_GC=1` on either driver) keep the
   old never-freed behaviour, and the documented conservative/thread/FFI
   boundaries apply (see §Memory management). String interning is not part of this.
7. Standard library expansion: containers, IO, crypto — the module-by-module
   plan (all 31 Python stdlib modules, batched and feasibility-rated, plus the
   15 third-party libraries in §5) is in `docs/stdlib-todo.md`; its §5 lists the
   language-level constraints each module runs into (the self-host critical
   path, argv, and the int-only `Vec`). **`docs/language-gaps.md` is the companion**:
   it maps every gap in this roadmap to the libraries it blocks, the files a
   change would touch, its cost, and a ranked order for closing them.
   **The first 13 modules landed in v0.44.0** (math, time, datetime, calendar,
   pathlib, base64, hashlib, hmac, os, glob, json — promoted from `net/` —
   bisect, heapq; `docs/stdlib.md` is the reference). **Unreleased since:**
   `csv`, `random`, `socket` (snapshot 4-5) and `re` (a backtracking Python-`re`
   subset, differential-tested against CPython) joined them as standalone
   modules. **The v0.56.0 stdlib batch closes the roadmap**: shutil,
   collections, itertools, urllib (`net.ax`), threading, concurrent.futures
   (thread subset), sys, argparse, logging and unittest (degraded forms) all
   landed, so all 31 items are dispositioned — 27 shipped, 4 standing
   won't-do decisions with substitutes (`docs/stdlib-todo.md` §7 audit).
   The 15 third-party libraries (§5) remain out of the stdlib scope.
8. Top-level statements as an implicit `main` (module-script mode).
9. Larger Python features, each of which is a real language design (not just
   syntax): `with`, generators and `yield`, closures and decorators, classes,
   set literals. (v0.40.0 took four off this list: function pointers, `None`
   optional types, `try`/`except`, and dict literals.) **Shipped since:**
   `set[T]`/set literals, `with`, `enum`/`match`/`Any`, **closures / lambdas**
   (v0.56.0, language-gaps C2: `closure(...) -> ...` values and `lambda`
   expressions), **generators** (v0.56.0, C3: `generator[T]`, `yield`,
   `for`/`next`), **traits/interfaces** (v0.56.0, C4 residual: `trait` +
   `impl`, static `where` and dynamic dispatch) and **automatic GC**
   (v0.56.0, A3: injected conservative mark-sweep for ordinary
   single-threaded programs built by either driver; see §Memory management). Decorators,
   classes/inheritance/default trait methods, a precise/moving GC and
   multi-threaded automatic collection remain open.
