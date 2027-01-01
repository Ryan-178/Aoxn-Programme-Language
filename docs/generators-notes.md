# Generators (`yield` / `generator[T]`), language-gaps C3 — design notes

Status: **unreleased**, mirrored in the selfhost compiler (see "Selfhost
boundary"). This note is the working design record for the C3
implementation; `docs/spec.md`, `docs/language-gaps.md`, `CHANGELOG.md`,
`AGENTS.md` and the READMEs are consolidated separately.

## What this closes

`docs/language-gaps.md` §C3: "no `yield` / generators — lazy iterators
(`itertools`), database cursors, lazy parsers". A callback/state-struct can
emulate a cursor, but a generator lets the body be written as the loop it is.
This work adds a real **resumable, lazy** generator: calling a generator
function only allocates a handle; its body runs one `yield` at a time, driven
by `for x in g:` or `next(g)`, and its locals/loop counters survive between
pulls. Nothing is batched or materialized.

```Aoxn
def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def main() -> int:
    for x in count(3):
        print(x)                 # 0 / 1 / 2, lazily

    g = count(2)
    a = next(g)                  # int | None
    if a is not None:
        print(a)                 # 0
    b = next(g)
    if b is not None:
        print(b)                 # 1
    if next(g) is None:
        print("done")            # exhausted; stays done
    return 0
```

## Surface grammar

```
type  := ... | "generator" "[" type "]" [ "|" "None" ]
stmt  := ... | "yield" expr
```

* `generator[T]` is a **type**, identifier-led like `dict[V]` / `set[T]`: the
  word `generator` is only this type when a `[` follows it in a type position.
  A struct, variable or function called `generator` still parses and compiles
  exactly as before (`generator = 3`, `struct generator:`, `def generator_fn`).
  `generator[T] | None` works (the optional handle narrows with `is None`).
* `yield <expr>` is a **statement**, not an expression (a generator yields
  values; it never produces one). `x = yield 1` is a parse error naming
  `yield`. `yield` is a real keyword in the Rust lexer (no `.ax` source in the
  tree used it as a name). `yield` on the same line after `:` (`if c: yield 1`)
  works because it is a simple statement.
* A function is a **generator** iff its declared return type is
  `generator[T]` **and** its body contains a `yield` (anywhere, including
  inside `if` / `while` / `for` / `match` arms / `with` / `try` bodies).
  A function declared `-> generator[T]` with **no** `yield` is an ordinary
  function that returns a generator handle — a *factory*:
  `def wrap(...) -> generator[int]: return count(3)`. Use the decorator-free
  factory to put a generator behind another name or condition
  (`def maybe(flag: bool) -> generator[int] | None: ...`).
* `next(g)` is a **contextual builtin**: when the single positional argument's
  static type is `generator[T]`, it answers `T | None`; for every other
  argument the name resolves as an ordinary call, so a user-defined
  `def next(x: int) -> int` keeps working and **can coexist** with the builtin
  in one program (the argument's type selects which one runs).
* `for x in g:` iterates a generator like an array/dict/set/string; the loop
  variable has type `T`.

## Semantics

* **Lazy.** Calling `count(3)` (or any generator function, direct, method, or
  via a function pointer) runs none of the body: it allocates a frame, stores
  the arguments, and returns the handle. The body starts at the first `for` /
  `next` step; statements before the first `yield` run then, not at creation.
* **Resumable.** `yield e` evaluates `e`, copies its value to the consumer,
  suspends and returns. The next step resumes at the statement after the
  `yield`. Locals, parameters, loop counters (`for` over `range`/array/dict/
  set/string and nested loops), `match` bindings, `except` bindings and
  `with` hidden resource slots all survive suspension.
* **Ending.** Reaching the end of the body, or a bare `return`, ends the
  iteration. Every later step answers 0 / `None`; the handle is permanently
  done. `return <value>` in a generator is a type error ("use `yield` ...
  or a bare `return` to stop the iteration early"). A generator does **not**
  have to return on all paths (falling off the end is normal termination);
  the unreachable-statement rule still applies (a `yield` after an
  unconditional `return`/`raise` is rejected as unreachable).
* **Yielding.** Every `yield` in one generator must match the declared
  `generator[T]` (assignability, so `yield 1` into `generator[int | None]`
  widens). A mismatch names both types:
  `generator 'g' yields int, but this 'yield' has type string: ...`.
  `yield` in a function that is not a generator is the named type error
  `'yield' outside a generator: function 'f' has return type int, ...`.
* **`for x in g:`** evaluates the source expression once, then pulls one
  value per iteration (`while (ax_gen_step(h, &v)) { x = v; body }`).
  `break`/`continue` inside the body are ordinary loop control. A consumer
  `break` (or `return`) simply stops pulling: the handle is left suspended
  right after the last value it handed out, so `next(g)` or a later `for`
  resumes with the *following* value. `for` never uses `len` / indexing.
* **`next(g)`** steps the handle once and answers `T | None`. `None` means
  exhausted and stays `None` on every later call. Because the answer is an
  ordinary `T | None`, narrowing is the existing one: `if v is not None: ...`
  / `if v is None: ... else: ...`, or an early-return guard
  (`if v is None: return ...` then `v` is `T` on the fallthrough).
  **Boundary:** `while v is not None:` does not narrow (Aoxn narrows only in
  `if` arms), so the manual loop is written with `for x in g:`; `next` is for
  single steps and guard-style recursion. (Adding `while` narrowing would
  change C for generator-free programs, which this work does not do.)
* **Handles are shared.** `generator[T]` is a heap handle (`ax_gen*`) like
  `dict[V]`: `h2 = g` is another name for the same iteration; advancing one
  advances both. Two calls (`count(2)` twice) are two independent handles.
  A generator can be stored in a variable, parameter, struct field, array,
  tuple, dict value, `T | None`, passed to and returned from functions, and
  called through a function-pointer type. It cannot be compared with `==`
  ("compound type"), `len()`-ed, printed, indexed or used with arithmetic, and
  `ref generator[T]` is refused (already a shared handle).
* **Arrays are values.** `for x in xs` inside a generator captures `xs`
  once; if `xs` is a non-lvalue (`make()`), it is materialized into the frame
  at loop entry. The element is copied into the loop variable per step, like
  every other `for`.
* **Errors.** A raise in the generator body (or in a `yield` expression)
  propagates at the **consuming** site, catchable by a `try` around the `for`
  / `next(g)` call; uncaught it is the ordinary one-line report and exit 1.
  A raise inside the yielded expression happens **before** a value is
  produced: the step answers 0 with the error slot set, so the loop ends and
  the caller's pending check jumps to its handler. A generator that raised is
  done. `try` / `except` *inside* a generator body works too (including a
  `yield` in the `try` body or the handler); resuming into a handler after a
  yield re-enters at the right point through the saved state.
* **`with` inside a generator.** The resource is acquired on the step that
  reaches it and released on the generator's normal completion of the `with`,
  on `break`/`continue` leaving it, on the generator's bare `return`, and on a
  raise; the close call runs when the generator is next stepped across that
  exit (or during the raising step). **Boundary:** dropping a handle
  mid-iteration never runs cleanup — Aoxn has no GC/finalizers; a resource
  held across a `yield` is released when the generator is resumed and exits
  its `with` (or explicitly from the consumer's own code).
* **Generics / methods / defaults.** Generic generators monomorphize like
  every generic (`def repeat[T](x: T, n: int) -> generator[T]`), including
  `where` constraints (checked at instantiation); `match` / `for` / array
  lengths inside the body substitute as usual. Struct methods may be
  generators (`def Counter.seq(self: Counter) -> generator[int]`): the value
  receiver is copied into the frame when the handle is created. Default
  parameter values work (the caller fills them into the factory call).
* **Closures (C2) compose.** A `lambda` written inside a generator body is
  compiled as its own helper function; its captures are evaluated in the
  generator (as frame reads, `ax_g->name`) and copied into the closure
  environment, so a lambda over a generator local sees the frame value the
  capture happened at. A generator may also be consumed inside a `for` in the
  same function that calls closure values (`tests/generators.rs`:
  `generators_and_closures_compose`).
* **References.** A generator cannot take a `ref` parameter (its frame
  outlives the call, so the reference would outlive the object it names) and
  cannot yield a `ref` (`generator[ref T]` is a stored reference). A local
  `r = ref x` inside the generator is fine: it names a frame field, and the
  frame lives as long as the handle.
* **Not in scope:** two-way generators (`send`), `yield from` / delegation
  sugar (write `for x in inner(): yield x`), generator expressions,
  comprehensions over generators (an eager comprehension's length must be in
  its type — `[x for x in g()]` is the named error "a comprehension iterates
  an array, found generator[int]"), suspending across a C callback, and an
  explicit `close()`/`stop()` API.

## Lowering (C backend)

No new runtime library and no C headers — only `__builtin_malloc` /
`__builtin_memset` / `__builtin_memcpy` like the rest of the backend.

1. **Uniform handle runtime**, emitted only when a generator is used:

   ```c
   typedef struct ax_gen ax_gen;
   struct ax_gen { int (*ax_step)(ax_gen* ax_self, void* ax_out); int ax_state; };
   static int ax_gen_step(ax_gen* ax_g, void* ax_out) { return ax_g->ax_step(ax_g, ax_out); }
   ```

   `ax_state` is the resume point: `0` = start, `k` = continue after the
   k-th `yield`, `-1` = done. `ax_step` answers 1 and copies the value through
   `ax_out`, or 0 at the end/on an unwind.

2. **Frame struct** `struct ax_gen_frame_<c_name> { ax_gen ax_h; ...fields... }`:
   the first field is the handle header; then one field per parameter and per
   local variable (in first-declaration order), plus frame fields `ax_gtN` for
   loop counters / captured sources / `with` hidden slots. Parameters are
   seeded by the entry point. Every local read/write in the step function is
   `ax_g->name` (the emitter's `var_ref` switches on "inside a generator").
   A C block-local would be gone after the step returns; a frame field is not.

3. **Step function** `static int ax_gen_step_<c_name>(ax_gen* self, void* out)`:
   the body emitted with the ordinary statement/expression emitter, except:

   * prologue: `switch (ax_g->ax_h.ax_state) { case 0: break; case 1: goto
     ax_resume_1; ... default: return 0; }`;
   * each `yield e`: coerce `e` to `T`, copy into `out` from a step-local
     temporary, set `ax_state = k`, `return 1;`, then emit `ax_resume_k:;` —
     which is where a later step resumes. Jumping back into a `while`/`for`/
     `if`/`match` block is valid C (`goto` into a block is allowed; no VLA);
   * loop state is frame state: inside a generator `for` uses the frame
     fields (`emit_for_gen`): range start/end/step, the array/dict/set/string
     source (when non-lvalue), its length and the index. `while` needs none
     (its condition re-reads frame locals). `break`/`continue` stay C
     `break`/`continue` and work across a resume because the C loop is still
     the enclosing construct at the resume label;
   * `return` (bare only): release active `with` resources, set state `-1`,
     `return 0;`;
   * a raise with no handler inside the generator unwinds to a function-local
     `ax_exit_N` label that sets state `-1` and returns 0 with the error slot
     still pending; `for` / `next` see 0 and the statement-level pending
     check in the consumer jumps to its handler/exit.

4. **Entry point = factory.** The source function keeps its C name, parameter
   list and Aoxn signature; its return type is `ax_gen*`. Its body is:

   ```c
   struct ax_gen_frame_count* ax_g = __builtin_malloc(sizeof *ax_g);
   __builtin_memset(ax_g, 0, sizeof *ax_g);
   ax_g->ax_h.ax_step = ax_gen_step_count;
   ax_g->ax_h.ax_state = 0;
   ax_g->n = n; ...            /* seed parameters */
   return (ax_gen*)ax_g;
   ```

   Because the normal C entry signature is unchanged, ordinary calls, default
   filling, methods, generic instances and function-pointer calls need no
   special case: a call just returns the handle. A function declared
   `-> generator[T]` without `yield` stays a normal function (its C return
   type is `ax_gen*` too), so a factory that returns another handle works.

5. **`for` over a generator** (in a normal function or inside another
   generator):

   ```c
   { ax_gen* h = <source>; T v;
     while (ax_gen_step(h, &v)) { x = v; <body> } }
   ```

   The handle and value slots are function-scope temporaries (frame fields
   when nested in a generator).

6. **`next(g)`** — one static helper per element type (keyed by the type
   token, BTreeMap order):

   ```c
   static struct ax_opt_T ax_gen_next_T(ax_gen* g) {
       struct ax_opt_T r; T v;
       __builtin_memset(&r, 0, sizeof r); __builtin_memset(&v, 0, sizeof v);
       if (ax_gen_step(g, &v)) { r.has = 1; r.value = v; }
       return r;
   }
   ```

   so `next(g)` is an ordinary `T | None` value and all existing narrowing
   works.

7. **Raise analysis.** `compute_fn_raises` is told (via the checker's
   `gen_sites`: the `Stmt::For` node iterating a generator and each `next`
   call node) that stepping runs the generator body in the caller's frame. A
   function with such a site gets an unwind target and pending checks; a
   generator with such a site inside it joins the raise fixpoint too, so
   `for x in inner():` inside a generator propagates `inner`'s raises to the
   generator's consumers. `used_err` (the error-slot statics) is forced on
   whenever `gen_sites` is non-empty (the consumer's pending checks reference
   it even if the program itself writes no `raise`).

8. **Byte-identical C when unused.** Every generator emission path is gated
   on `used_gen` / `generator_fns` / `in_gen_frame`; the `ax_gen` typedef,
   frame structs, step functions, `next` helpers and error-slot forcing appear
   only when generator syntax is present. Ordinary uses of the words
   `generator` and `next` (as struct/variable/function names) take the old
   code paths. Pinned by:
   * the selfhost C parity test in `tests/generators.rs` (the selfhost emitter
     is untouched, and a non-generator program — including a user-defined
     `def next(x: int)` and nullable narrowing — emits byte-identical C from
     both compilers);
   * `tests/c_emitter_parity.rs` and the selfhost fixed point, which continue
     to run on the unchanged non-generator text.

   A small related fix: the checker's `narrowed` map (branch narrowing state
   used by `ref x` / `addr_of(x)` guards) was never cleared between functions
   while the emitter's mirror was; `check_fn_body` now clears it per function
   (the generator tests exercise `next` narrowing followed by `ref x` in
   another function).

## Diagnostics (all named, `stage` shown)

| case | stage | message (shape) |
|---|---|---|
| `yield` in a non-generator function | type | `'yield' outside a generator: function 'f' has return type int, and a function that yields must declare `-> generator[T]` ...` |
| `yield` with no annotation (`void`) | type | same, `has return type void` |
| yield type mismatch / mixed yields | type | `generator 'g' yields int, but this 'yield' has type string: every yield in one generator must match its 'generator[T]' return type` |
| `return <value>` in a generator | type | `generator 'g' cannot return a value: use 'yield' to emit a value, or a bare 'return' to stop the iteration early` |
| `ref` parameter on a generator | type | `generator function 'g' cannot take a reference parameter: its frame outlives the call, so the reference would outlive the object it names` |
| `generator[ref T]` | type | `function 'g' cannot return a reference: ...` |
| `generator[void]` | parse | `void cannot be a generator element type` |
| `yield` in expression position | parse | `'yield' is a statement, not an expression: write 'yield <expr>' as its own statement ...` |
| `next(non-generator)` | type | `next(g) requires a generator, found int` |
| `next()` / `next(a, b)` with no user `next` | type | `next expects exactly 1 positional argument (a generator)` |
| `g1 == g2` | type | `cannot compare compound type generator[int] with generator[int]` |
| `len(g)` | type | `len requires an array, string, dict or set, found generator[int]` |
| assign a non-generator into a handle | type | `cannot assign a value of type int to 'x: generator[int]'` |
| `-> generator[T]` with no yield and no return | type | `function 'g' returns generator[int] but does not return a value on all paths` |
| comprehension over a generator | type | `a comprehension iterates an array, found generator[int]` |
| `yield` after `return`/`raise` | type | `unreachable statement after 'return'` |

## Selfhost boundary

**Current state:** `generator[T]`, `yield`, `next` and generator `for` are
implemented in the selfhost compiler (`selfhost/parser.ax`, `typecheck.ax`,
`codegen.ax`) and tested end-to-end against the Rust reference in
`tests/generators.rs::selfhost_compiler_accepts_and_matches_generator_reference`.
The remaining edges are listed in `docs/selfhost.md`: `generator[ref T]` is
type-rejected; tuple/enum/2-D-container generators inherit existing element-type
edges; a few generator diagnostics differ in wording or column offset; hidden
temporaries in complex suspended expressions may not be frame-persisted.

**Historical record (pre-mirror):** the original `selfhost/parser.ax` refused
the new syntax **by name** (Rust-compiler-only, like `enum`/`match`/`Any`/
`set`/`ref`/`with`):

* `parse_ty`: `generator` followed by `[` →
  ``the `generator` type is not supported by the self-hosted compiler;
  compile this program with the Rust compiler (aoxn)``;
* `parse_stmt`: a statement starting with `yield` →
  `` `yield` statements (generators) are not supported by the self-hosted
  compiler; compile this program with the Rust compiler (aoxn)``.

The word as a NAME remained untouched: `generator = 3`, `struct generator:`,
`g: generator = generator(v=...)`, `def next(x: int)` all parse in both
compilers and emit byte-identical C.

## Tests (`tests/generators.rs`)

| test | what it pins |
|---|---|
| `generator_body_is_lazy_and_resumes_where_it_suspended` | body does not run at creation; `for` pulls; O0 and O3 agree |
| `next_pulls_one_value_and_reports_exhaustion` | `next(g) -> T | None`; exhaustion is permanent; a fresh handle is independent |
| `breaking_out_of_a_for_leaves_the_generator_resumable` | consumer `break` leaves the handle suspended after the last value; `next` / another `for` continue |
| `generator_control_flow_with_with_try_and_early_return` | `with` release across yields / `break` / `continue`; early bare `return`; raise in yielded expression caught inside the generator; recursive generator (`for x in walk(n-1): yield x`) |
| `generator_element_types_and_iteration_sources` | int/float/bool/string/struct/tuple/array/optional elements; `for` over `range`, string, array inside `for`; `match` arms yielding; comprehension capturing a generator local; default parameter; `ref` binding to a frame local |
| `generator_handles_as_values_and_generic_generators` | pass/return/optional handle/factory; independent handles; struct field, array, dict value, function pointer, method generator; generic `repeat[T]`/`pairwise[T]`; a user `def next(x: int)` coexisting with the builtin |
| `generators_and_closures_compose` | a lambda inside a generator body captures generator frame locals (C2 x C3); a closure is called while iterating a generator |
| `a_raising_generator_propagates_through_for` | catchable raise through `for` and `next`; uncaught = report + exit 1; raise before first yield happens on first step; generator done after raising |
| `generator_error_cases_are_named_diagnostics` | the diagnostics table above (stage + message substrings) |
| `non_generator_programs_keep_their_c_and_ordinary_names` | no generator runtime / error slot in non-generator C; `generator`/`next` as ordinary names |
| `selfhost_compiler_accepts_and_matches_generator_reference` | stage-2 selfhost CLI builds from `selfhost/cli.ax` (like `tests/selfhost_cli.rs`); generator reference matches the Rust reference on both stages; non-generator programs and `generator`/`next`-as-a-name keep byte-identical C between the two compilers |

All eleven pass, together with the closure (C2) tests merged from
`gaps-next` (`tests/closures.rs`), `tests/selfhost_cli.rs`, the lib unit tests
and `tests/c_emitter_parity.rs` (see the task report for exact run counts).

## Files touched

* `src/ast.rs` — `Type::Generator`, `Stmt::Yield`, `block_first_yield`,
  `fn_is_generator`.
* `src/lexer.rs` — `yield` keyword token.
* `src/parser.rs` — `generator[T]` (+ `| None`) in type position; `yield`
  statement; "yield is a statement" error in expression position.
* `src/typecheck.rs` — generator determination, yield/`return`/`for`/`next`
  rules, `resolve_ty`/`subst_type`/`contains_ref`/... for `Generator`,
  `gen_sites` in `CheckOutput`, per-function `narrowed` reset.
* `src/codegen_c.rs` — `ax_gen` runtime, frame + step + factory emission,
  frame-resident locals (`var_ref`) and persistent loop state
  (`emit_for_gen`), `for` over a generator, `next` helpers, raise analysis for
  `gen_sites`, `used_gen` gating.
* `src/lib.rs` — pass `gen_sites` to codegen.
* `src/resolve.rs`, `src/symbols.rs`, `src/ts/parser.rs` — traversal coverage
  for the new AST/type nodes (module flattening, outline, TS front end).
* `selfhost/parser.ax` — syntax mirror for `generator[` and `yield` (the original by-name refusal was removed once the mirror landed).
* `tests/generators.rs` — new test file (above).
* `docs/generators-notes.md` — this note.

Branch `gen-c3` merged `gaps-next` (closures C2, arena A3, reflection A4,
traits C4; final merge `4a356cb`): the merge keeps all features. The semantic touches:
closure capture arguments / closure calls read generator frame locals through
`var_ref`; the lambda helper body is emitted with `in_gen_frame = false`
(the helper is a separate C function); and the reflection type-key/kind
tables know `generator(T)` (kind `"generator"`, a handle).

## Known boundaries / future work

* Checker narrowing does not apply inside `while` conditions, so the manual
  `next` loop spelling is the `for` loop; `while x is not None:` remains
  unsupported (and adding it would change C for generator-free programs).
* No two-way `send`, no `yield from`, no generator expressions, no
  comprehensions over generators, no explicit close; dropping a handle
  mid-iteration skips pending `with` releases (no GC).
* A generator cannot `return` a value; to wrap/delegate use a `for ... yield`
  loop or an ordinary factory function returning the handle.
* `yield` in a generic function's body is checked at instantiation (like every
  other body error in a generic); a never-instantiated generic is never
  checked.
* Errors from a generator are propagated at the consumer's statement
  boundary: a `next(g)` or `for`-step inside a larger expression (`f(next(g),
  next(g))`) raises for the enclosing statement; the second `next(g)` still
  evaluates in C argument order before the pending check, so a program that
  must not step after an error should test one `next` per statement (or use
  `for`).
* The C frame is never freed (Aoxn has no GC; same as strings/dicts) — a
  finished handle's memory is leaked like every other allocation.
