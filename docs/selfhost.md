# Self-Hosting Feasibility Assessment

> **Historical assessment (v0.19-era), not the current implementation guide.**
> The original analysis, estimates and LLVM-C experiment below are preserved
> as historical evidence; paths such as `examples/ffi_llvm.ax` refer to that
> tree, not files required by today's checkout. Since v0.29.0 both compiler
> implementations emit C and use clang, with no LLVM-C library dependency.
>
> **Current status (2026-12-31).** The Aoxn-written compiler in `selfhost/`
> is a full working front end and C emitter covering the Rust compiler's
> language surface: `None`/nullable, `dict`, function pointers, `raise`/
> `try`/`except`, `ref`/`TVec` (`sizeof`, `addr_of`), `enum`/`match`/`Any`,
> `set[T]`, struct methods, operator overloading (binary and unary), `with`
> cleanup, multiple array-length parameters and `where` constraints,
> `closure`/`lambda`, `trait`/`impl` (static `where` and dynamic vtable),
> runtime reflection (`TypeInfo`/`ReflectValue` and its builtins), tuples
> and multiple-value assignment, list/dict comprehensions, conditional
> expressions, generators (`generator[T]`/`yield`/`next`/generator `for`),
> namespace/selective/aliased imports, `.rs` bridge imports,
> GC runtime injection, `aoxn test`, build cache and the
> `help/version/check/c/ir/build/run/symbols/doctor/test` CLI commands.
> `tests/selfhost_cli.rs`, `tests/classes_traits.rs`,
> `tests/reflection.rs`, `tests/generators.rs`, `tests/c_emitter_parity.rs`
> and `tests/pipeline.rs` exercise both stages. The Rust CLI remains the
> production entry point; remaining selfhost gaps are listed below
> (package-manager commands, CSS assets/Tailwind, and some edge cases).
> The [wiki](../wiki/Self-Hosting.md) is frozen historical material.

## GC runtime boundary (unreleased, A3)

`aoxn run`, `aoxn build` and `aoxn test` inject the header-only conservative
GC runtime (`runtime/aoxn_gc.h`) into their clang compile with `-include`
(`src/codegen_c.rs::generate_to_object`); the emitted C text is unchanged.
The selfhost CLI/driver mirrors that injection (`selfhost/codegen.ax`):
`AOXN_NO_GC=1` opts out, `AOXN_GC_RUNTIME` overrides the header path, and
`AOXN_HOME`/`AOXN_STDLIB` locate the default header. `aoxn c` output compiled
by hand stays GC-free. The fixed point compares emitted C/objects, which are
unaffected by injection. See `docs/gc-notes.md` and
`docs/c-compatibility.md` for the full boundaries (conservative retention,
threads, FFI roots, no finalizers).

## Current implementation status (2026-12-31)

**Language features.** `selfhost/lexer.ax`, `parser.ax`, `typecheck.ax` and
`codegen.ax` implement the Rust compiler's current surface:

- Core: `None`/`T | None` with narrowing, `dict[V]`, `set[T]`, function
  pointers, `raise`/`try`/`except`, `ref`/`TVec` (`sizeof`, `addr_of`),
  `enum`/`match`/`Any`, struct methods, operator overloading, `with`
  cleanup, multiple array-length parameters, `where` constraints,
  `closure`/`lambda`, `trait`/`impl` (static and dynamic dispatch), runtime
  reflection (`TypeInfo`/`ReflectValue`), tuples/multiple assignment,
  list/dict comprehensions, conditional expressions, f-string format
  specifiers and generators (`generator[T]`, `yield`, `next`, generator
  `for` loops with frame-persisted locals).
- Imports: `import *`, selective `from p import a, b as c`,
  `import { a } from "p"`, module aliases (`import m as q`, `m.f()`,
  `m.Type`) with selective-import visibility (unlisted names are hidden),
  dotted module paths, stdlib lookup and `.rs` bridge imports (extern
  synthesis plus rustc staticlib build/link on `build`/`run`).

**CLI.** `selfhost/cli.ax` implements `help`, `version`, `check`, `c`, `ir`,
`build`, `run`, `symbols`, `doctor` and `test` (single file and directory
walks), JSON reports, content-keyed `run`/`build` caching, argv-exact `run`,
linker/clang option passthrough, GC injection and `doctor --json` fields
aligned with the Rust CLI. `symbols` records per-file line positions.

**Remaining gaps (explicit, never silent):**

- Package-manager commands (`pkg` and aliases) are rejected explicitly with a
  pointer to the Rust CLI; the ~9k-line package manager is not ported.
- CSS assets (`--emit-assets`) and `--tailwind` are rejected explicitly.
- The CLI compiles one source path at a time (`check/c/build/run a.ax b.ax`
  rejects extra paths), and `build ... -o x -o y` is rejected rather than
  last-wins; `--tailwind`/`--emit-assets` differ from the Rust CLI only in
  being explicit refusals.
- `.rs` bridge: staticlib cache is keyed by source path rather than content
  hash, `-l` extraction from rustc's native-static-libs is not ported,
  duplicate-extern conflicts and some type-mapping edges are not diagnosed.
- Reflection: C uses positional aggregate initializers instead of Rust's
  designated initializers (same field order and runtime behaviour); some
  deep Any unwrapping / set-index iteration / untyped lambda inference
  edges remain.
- Diagnostics: some error wording/column positions and file prefixes differ
  from the Rust compiler; resolve errors can print a full module path where
  Rust prints a short key (same `E_RESOLVE_001` code and identical-extern merge
  semantics); comprehension loop variables may emit an extra W001
  unused-variable warning; module-alias imports keep bare member names visible
  alongside `alias.member` rewriting. `E_ASSET_001` and package-manager
  diagnostics are Rust-only: selfhost explicitly refuses CSS assets and `pkg`
  commands. `E_CODEGEN_001` / `E_INTERNAL_001` are emitted by selfhost codegen
  only on internal invariant guards with no known source-level fixture.
- Default parameter values (`def f(a: int, b: int = 3)`) are not parsed by
  the self-hosted parser; the self-hosted stage reports a parse error.
- Generators: `generator[ref T]` is type-rejected (runtime ref-generators
  untested), tuple/enum/2-D container generators inherit existing selfhost
  element-type edges, and a few generator diagnostics differ by wording or
  one column; hidden temporaries in a few complex suspended expressions may
  not be frame-persisted.
- Multi-argument `print`, closure combos with `| None`/tuples/generics, and
  generics-instantiated concrete `ref` edges have known minor differences.

**Evidence (Linux):** `tests/selfhost_cli.rs` builds stage-1 with Rust and
stage-2 with stage-1 and differentially exercises CLI options, JSON,
symbols, doctor, cache invalidation, output paths and the newer language
features against the Rust reference; `tests/classes_traits.rs`,
`tests/reflection.rs`, `tests/generators.rs`, `tests/c_emitter_parity.rs`
(old-corpus C byte parity) and `tests/pipeline.rs` (263 tests, including
`selfhost_driver_self_compiles`) pass; `tests/csv.rs` builds the CSV module
through the selfhost CLI. Per-slice probe sets under `/tmp/*_probes` compare
stdout/exit codes with the Rust compiler.

## Original assessment (historical v0.19-era)

All sections below preserve the original assumptions, estimates and LLVM-era
progress descriptions; their uses of "today", "now" and "remaining" refer to that
historical assessment, not the unreleased batch or current supported surface.

> Can Aoxn be rewritten in Aoxn? Short answer: **yes — and stages 1–3 are
> underway**: the Aoxn lexer, parser and type checker written in Aoxn live in
> `selfhost/` (verified by exact token-stream / AST-dump tests and by
> checking the entire `stdlib.ax`), and generics are monomorphized just like
> in the Rust compiler. The riskiest assumption was validated first by a
> working proof of concept (`examples/ffi_llvm.ax`): an Aoxn program drives
> the LLVM-C API through `extern def` and emits real IR.

## 1. Evidence: the FFI proof of concept

`examples/ffi_llvm.ax` calls 12 LLVM-C functions from plain Aoxn code and
produces:

```llvm
define i64 @answer() {
entry:
  ret i64 42          ; LLVMBuildAdd(20, 22) — O3 constant-folded
}
```

Key facts established by this experiment:

- **Pointers work as `int`**: LLVM handles (`LLVMContextRef`, `TypeRef`,
  ...) are 8-byte values; Aoxn `int` is i64 — ABI-identical on x86-64. No
  pointer type is needed to *hold* opaque handles.
- **Strings work as `char*`**: Aoxn string literals/heap strings are
  NUL-terminated byte buffers — exactly what the C API expects.
- **Any C library can be linked**: `-l LLVM-C -L <dir>` flags pass through
  to clang (v0.8).
- Scalable pattern: the entire LLVM-C surface the compiler needs is
  addressable with `extern def` + int/string parameters.

## 2. What the compiler needs vs what Aoxn has

| Requirement (Rust impl today) | Aoxn now | Gap |
|---|---|---|
| Unicode/ASCII scanning, char classes | int arithmetic, comparisons | none |
| Token vector (grow) | fixed arrays only | **dynamic arrays** |
| Token/AST enums (`enum Tok { ... }`) | no sum types | **tagged unions or enums** |
| Structs with payloads | structs | works (tagged-union style) |
| HashMap for symbol tables | none | dynamic arrays + linear/probing |
| String building (lexer) | `+` concat, no indexing | **string indexing / char** |
| Mutating buffers (lexer, codegen strings) | immutable strings | **mutable byte buffers** |
| LLVM-C FFI | `extern def` (int/string) | proven ✓ |
| Spawn clang for linking | none | `extern def system(...)` or CreateProcess |
| Read source files | none | `fopen/fread` via FFI (needs ptr-as-int) |
| Generics for containers | ✓ monomorphized | none |
| Modules, file loading | ✓ imports | none |
| Diagnostics w/ files, JSON output | ✓ | none |

## 3. Gaps, ranked

### B1 — dynamic arrays (blocker)
A growable `Vec[T]` in the stdlib, built on `malloc`/`realloc` via FFI.
Generics already exist, so `Vec[T]` is a stdlib artifact, not a compiler
feature. Needs: pointer-holding (int is fine), malloc/realloc/free externs,
and **addressability** — growing a vec must write back its pointer:
`v = vec_push(v, item)` (functional style, value semantics preserved).
Effort: ~150 lines of stdlib. Unblocks token vectors, AST nodes, scopes.

### B2 — sum types or tagged-union ergonomics (blocker for sane AST)
The AST is enums all the way down (`Expr::Binary{op,lhs,rhs}`). Without sum
types, use the C pattern:

```Aoxn
struct Expr:
    tag: int          # EXPR_INT, EXPR_VAR, EXPR_BINARY, ...
    ival: int
    sval: string
    lhs: int          # indices into an arena instead of pointers
    rhs: int
```

Arena allocation (`Vec[Expr]` + integer indices) sidesteps pointers entirely
and is *simpler* than Rust's ownership model for a self-hosted compiler.
Alternative: add real `enum`/`match` to the language (bigger language
change, better long-term). Recommendation: **arena + tagged structs first,
`match` syntax later**.

### B3 — string indexing / mutable byte buffers (major)
The lexer needs `s[i]`, `s[i] = c`, char ↔ int. Options:
- stdlib functions over malloc'd buffers (`buf_get`, `buf_set`, `buf_len`)
  using int-as-pointer FFI — no language change;
- or first-class `char` type + indexing (language change, on roadmap anyway).
Recommendation: buffer functions in stdlib now, `char` later.

### B4 — file I/O + process spawn (major, small)
`fopen/fread/fclose` and `system`/`CreateProcess` via `extern def` — all
pointer-as-int friendly. ~40 lines of stdlib. Unblocks reading sources and
invoking clang.

### M1 — unsigned/byte types (minor)
i64 covers char-classification and sizes; `u8` is a nicety, not a need.

### M2 — compile-time evaluation (not needed)
The Rust compiler does no comptime; self-hosting doesn't require it.

## 4. Bootstrap plan

```
stage 0  axonc.rust     current compiler (the crutch)
stage 1  axonc.axon     compiler written in Aoxn
         axon build axonc.ax -l LLVM-C -L <llvm>\lib   → stage1.exe
stage 2  stage1.exe compiles axonc.ax   → stage2.exe
         verify: stage1 and stage2 produce identical IR for the test suite
stage 3  CI keeps the fixed point green: stage2 builds axonc.ax, outputs match
```

Progress: **stages 1–3 are complete** — the lexer (`selfhost/lexer.ax`), the
parser (`selfhost/parser.ax`) and the type checker (`selfhost/typecheck.ax`,
with generic monomorphization) run green in CI, including a full check of
`stdlib.ax`. Multi-file imports are resolved in Aoxn too (`selfhost/load.ax`),
including the resolve-stage checks mirrored from `src/resolve.rs`
(`E_RESOLVE_001`: missing selective-import names, duplicate module aliases,
same-named symbols from two modules, and differing-signature `extern def`
redeclarations; identical-signature externs from different modules merge).
The selfhost compiler still does not emit the Rust-only `E_ASSET_001` (CSS
asset pipeline) or `E_RESOLVE`'s package-manager-specific diagnostics; those
are documented as Rust-side features in `docs/spec.md`.
Stage 4: `selfhost/codegen.ax` emits native objects for int/float/bool/string
and struct programs through LLVM-C (print/len/str, f-strings, value-semantics
structs), and `selfhost/driver.ax` closes the loop — source file -> executable
via clang. Remaining: arrays, then broader codegen coverage.

The Rust compiler remains the bootstrap crutch until stage 2 is stable, then
becomes a test oracle only. The self-hosted compiler does NOT need to link
LLVM-C via the C API forever — it can reuse the same emission path
(`LLVMTargetMachineEmitToFile`) since it talks to the same DLL.

## 5. Scale estimate

| Component | Rust today | Aoxn estimate |
|---|---|---|
| lexer.rs | ~700 | ~900 (tagged structs + buffer fns) |
| parser.rs | ~640 | ~800 |
| typecheck.rs | ~1450 | ~1800 (monomorphizer included) |
| codegen.rs | ~1100 | ~1400 (LLVM-C FFI calls) |
| main/lib (CLI, link) | ~350 | ~400 |
| **total** | **~4200 Rust** | **~5300 Aoxn** |

At the current velocity (one feature-milestone per session, each with full
test coverage), the plan is:

1. **v0.9**: Vec[T] + buffer/string utils + file IO + process spawn (stdlib
   work, no language changes except maybe `char`).
2. **v1.0**: arena-tagged-union discipline proven by writing a REAL tool in
   Aoxn that parses Aoxn syntax (the stage-1 lexer only) — the dress
   rehearsal.
3. **v1.1–v1.3**: parser → typecheck → codegen in Aoxn, ported
   component-by-component, each keeping the 75-test pipeline green from both
   compilers.
4. **v1.4**: fixed-point CI (stage2 == stage1), self-hosting achieved.

## 6. Risks

- **Speed of the Aoxn compiler compiled by itself**: the pipeline is
  dominated by LLVM O3 (a C library), not by our Rust code — the risk is
  small; the interpreter-free design helps.
- **Value semantics copying large AST nodes**: arena + indices (B2) avoids
  big copies by design — this is why the arena is the recommended pattern.
- **Debugging without a debugger story**: Aoxn diagnostics must be excellent
  (they are, `--json`) because stage-1 bugs will surface as Aoxn-side
  panics; mitigate with a `assert(cond, msg)` builtin early.
- **Language churn during porting**: freeze language changes once stage-1
  work starts; the compiler being ported must not chase a moving target.

## 7. Verdict

Feasible. The two genuinely new compiler features are dynamic arrays (stdlib)
and a disciplined arena/tagged-union style (no language change required);
everything else the pipeline needs — FFI, generics, modules, file-aware
diagnostics — already exists and the LLVM-C path is proven end-to-end by a
working example in the repository.
