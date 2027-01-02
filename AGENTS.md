# AGENTS.md — Aoxn compiler (contributor entry point)

This file is the slim, one-hour orientation for anyone working in the repo. The
full historical working agreement (every trap, invariant and per-area note as
of 2026-12) is archived at
[`docs/archive/AGENTS-full-2026-12.md`](docs/archive/AGENTS-full-2026-12.md) — see
the [section index](#8-archived-full-agreement-section-index) at the bottom.
Nothing was deleted: deep details live there or in the living docs in `docs/`.

## 1. What this repo is

Aoxn is an AI-native, statically typed, ahead-of-time compiled language with
Python-style syntax (indentation blocks, `def`, `elif`, `#` comments). Programs
lower to ISO C (`src/codegen_c.rs`) and clang compiles/links them to native code
at parity with `clang -O3`. The LLVM dependency was removed in v0.29.0; the C
emitting backend is the only backend (history:
[`docs/llvm-independence-report.md`](docs/llvm-independence-report.md)).

- **This repo IS the compiler.** Rust workspace: root `aoxn` crate +
  `crates/aoxn-pkg` (package manager). Language sources use the `.ax` extension.
- **Current state:** compiler version 0.58.0, released as pre-release tag
  `v0.58.0-snapshot-1` (2027-01-02); `v0.57.1` remains the latest stable
  release. On top of the 0.56.0 language baseline and 0.57.x fixes,
  0.58.0-snapshot-1 fixes Windows selfhost linking/directory traversal/cache
  copy/absolute-drive imports (PR #59), unifies typed-hole bottom propagation
  in all-paths-return checks on Rust and selfhost (PR #60), hard-fails missing
  Python test prerequisites (PR #61), syncs stale docs/version headers with a
  version-consistency test (PR #62), splits the lambda capture boundary into
  `E_TYPE_014` (PR #63), guards the optional `pkg` feature statically (PR #64),
  documents real limitations (PR #65), and adds CI/release gates via the
  GitHub connector (PR #66: no-fail-fast, required clang, no-default-features
  verification, Windows release test job). See [`CHANGELOG.md`](CHANGELOG.md)
  for the current entry and [`docs/language-gaps.md`](docs/language-gaps.md)
  for the gap list.
- **Platforms:** Windows x86_64 is first-class; Linux x86_64 is supported
  (v0.46.0, including a rewritten X11 UI backend); a macOS core port is under
  validation — do not claim native macOS success without runtime evidence.
  [`docs/platform-support.md`](docs/platform-support.md) is authoritative.
- **Language rules** live in [`docs/spec.md`](docs/spec.md); keep it in sync with
  `src/parser.rs` + `src/typecheck.rs` when the grammar changes.
- **Wiki is frozen** (standing instruction): do not update `wiki/` pages. `docs/`
  is the living documentation.
- Repo: `github.com/Ryan-178/Aoxn-Programme-Language`; license MITNC-1.1
  (source-available, not OSI open source).

## 2. Repository layout

- `src/` — the Rust compiler: lexer, parser, typecheck, C emitter, CLI,
  loader/resolve, setup installer stub. **Zero external crate dependencies
  here** — that is a security property (see `SECURITY.md`); do not add crates
  to `src/`.
- `crates/aoxn-pkg/` — package manager crate (`aoxn pkg` + aliases); it may use
  its own pinned dependency set.
- `stdlib/` — standard library written in Aoxn itself; core `stdlib.ax` plus
  per-module files and the `ui`, `net`, `openai`, `anthropic`, `tvec`, `arena`
  modules. Reference: [`docs/stdlib.md`](docs/stdlib.md),
  [`docs/stdlib-todo.md`](docs/stdlib-todo.md).
- `selfhost/` — the compiler rewritten in Aoxn (fixed point reached; C emitter).
- `examples/` — demo programs importing the stdlib by name.
- `tests/` — Rust test suites (see [test sets](#test-sets) below).
- `ide/` — Tauri 2 + Next.js + Monaco workbench; `ide/src-tauri` is its own Cargo
  workspace, excluded from the root workspace. Reference: [`docs/ide.md`](docs/ide.md).
- `web/` — web benchmark suite (Aoxn HTTP server vs Node/Next.js);
  [`docs/web-benchmark.md`](docs/web-benchmark.md),
  [`docs/web-platform-plan.md`](docs/web-platform-plan.md).
- `runtime/` — header-only C runtime (the automatic GC header `aoxn_gc.h`).
- `docs/` — living documentation; `docs/archive/` — this slim-down's archived
  history.
- `dist/`, `src/setup/` — single-file installer packaging and its Win32 window.

## 3. Build, test, prerequisites

### Toolchain prerequisites

- **clang is required**: it compiles the generated C and links the executable.
  Discovery order: `AOXN_CLANG` env → `PATH` → repo-local toolchain → system
  install. MSVC Build Tools must be present on Windows for the final link.
- **rustc is optional**: only needed for Rust-bridge `.rs` imports (snapshot 5+);
  `check`/`c`/`symbols` and pure-Aoxn builds work without it.
- The compiler library `src/` has no external Rust crates; `cargo` builds the
  workspace. The `aoxn` binary links `crates/aoxn-pkg` (clap/serde/pubgrub and
  their locked dependencies) through the default `pkg` feature, so default
  `cargo tree -p aoxn` is not dependency-free (96 lines). Build with
  `--no-default-features` for a zero-external-crate binary (`cargo tree -p
  aoxn --no-default-features` lists only `aoxn`); package-manager commands are
  feature-gated and print a clear disabled message in that build.

### Common commands

```bash
cargo build                                   # build the `aoxn` compiler (C backend only)
cargo test                                    # pipeline + lib + TS + UI suites
bash run_pkg_tests.sh                         # aoxn-pkg tests (hash-stamp workaround)

cargo run -- run examples/hello.ax             # compile + run an Aoxn program
cargo run -- run examples/stdlib_demo.ax      # imports the stdlib itself
cargo run -- build examples/fib.ax -o f.exe   # emit a native executable (clang -O3 default)
cargo run -- c examples/fib.ax                 # print the generated C
cargo run -- check examples/fib.ax             # type-check only; no C text, no clang (IDE Check button)
cargo run -- test examples/test_demo.ax       # run every top-level `def test_*` in the file
cargo run -- test tests                        # each `test_*.ax` directly inside the dir; SUMMARY at the end
cargo run -- symbols examples/fib.ax           # top-level declarations + signatures (no clang; IDE outline)
cargo run -- run examples/fib.ax --json       # diagnostics as JSON for agent consumption
cargo run -- run examples/fib.ax --O1         # clang -O1 (O3 stays the default); --O0/--O2/--O3 likewise
cargo run -- run examples/ui_gallery.ax -l user32 -l gdi32   # UI widget gallery (Windows)
cargo run -- doctor                            # toolchain self-check (--json for machine-readable)
cargo run -- version
```

Package management (`crates/aoxn-pkg`, beta): `aoxn pkg <cmd>` plus aliases
`init|install|uninstall|migrate|add|remove|update|outdated|list|freeze|tree|
why|publish|yank|audit|trust|cache|npm-import`. Manifest `aoxn.toml`
(pyproject-shaped manifest v2), lockfile `aoxn.lock`, install dir `aox_modules/`.
Reference: [`docs/pkg-manager.md`](docs/pkg-manager.md),
[`docs/trusted-registry.md`](docs/trusted-registry.md).

### Test sets

- `cargo test --test pipeline <name>` — core pipeline/typecheck/codegen tests;
  pass a filter to run a single test, e.g. `cargo test --test pipeline recursion_fib`.
- `cargo test --test rust_interop` — Rust bridge tests; needs clang + rustc.
  `AOXN_TEST_REQUIRE_CLANG` / `AOXN_TEST_REQUIRE_RUSTC` turn a missing toolchain
  from a skip into a failure.
- `cargo test --test c_emitter_parity --test c_abi` — C emitter parity and ABI
  checks, run with `AOXN_TEST_REQUIRE_CLANG=1` in CI.
- `cargo test --test selfhost_cli` — stage-1→stage-2 selfhost CLI contract vs the Rust reference (options, JSON, symbols, doctor, cache and newer language features).
- `cargo test --test classes_traits --test reflection --test generators` — selfhost parity for traits, reflection and generators.
- `bash run_pkg_tests.sh` — aoxn-pkg suite (use it instead of bare
  `cargo test -p aoxn-pkg` on the Windows dev machine: Smart App Control blocks
  freshly built unsigned test binaries after their first run).
- IDE tests: `cargo test --manifest-path ide/src-tauri/Cargo.toml` (separate
  workspace; never pulled into a root `cargo test`).
- Docs audit: `python3 -B tools/test_check_doc_links.py` (unit tests for the
  auditor); `python3 tools/check_doc_links.py --strict` (relative-link +
  heuristic command-drift report; no network, no examples executed).

CI: Windows/Linux jobs run `cargo test -p aoxn --locked` and
`cargo test -p aoxn-pkg --locked`; Linux additionally runs the X11 probe under
Xvfb. A bare `cargo test` in this non-virtual workspace defaults to the root
package, not the pkg member's tests.

### Environment variables (quick reference)

- `AOXN_CLANG=<path>` — select the clang executable; `AOXN_RUSTC=<path>` — rustc
  for `.rs` imports.
- `AOXN_NO_CACHE=1` disables the shared executable content cache;
  `AOXN_CACHE_DIR=<dir>` relocates it (default `target/cache`).
- `AOXN_NO_GC=1` disables automatic GC runtime injection;
  `AOXN_GC_RUNTIME=<path>` selects an alternate GC header (development).
- `AOXN_DUMP_C=1` dumps generated C to stderr; `AOXN_TIME=1` prints pipeline
  phase wall-clock; `AOXN_TC_TRACE=1` prints per-fn typecheck markers;
  `AOXN_CPU=native` (or `--cpu native`) targets the host CPU;
  `AOXN_CLANG_ARGS` (newline-separated) is the env form of repeatable
  `--clang-arg`/`-g`; `AOXN_CC_WARNINGS=1` drops the hard-coded `-w`.
- `AOXN_HOME=<root>`, `AOXN_STDLIB=<dir>` — install layout / stdlib location.
- `AOXN_DUMP_IR`, `AOXN_PASSES`, `AOXN_BACKEND`, `AOXN_CG_TRACE` are DEAD
  (LLVM-era, removed v0.29.0).

## 4. Commit & release policy

Standing user instructions; do not relax these without an explicit ask.

- **No version releases unless explicitly asked.** Never bump the compiler
  version, create `v*` tags, or publish a release unless the user EXPLICITLY
  requests it. New work lands as **Unreleased**: CHANGELOG entries use
  `## [Unreleased]` (no version number, no date), `Cargo.toml` keeps its
  current version, and README/SECURITY describe the tree as current version +
  unreleased work. Merging to main is not a release (`release.yml` fires only on
  `v*` tags or manual dispatch).
- **Per-session worktree bench.** Every conversation works in its own git
  worktree; do not commit session work from the shared main worktree. Inside the
  bench, commits are full-tree: `git add -A`, commit, then verify with
  `git status` that nothing is left behind. Delete throwaway probe artifacts
  before committing; do not delete files authored by the user.
- **PR to main.** The default branch `main` requires a pull request; direct
  pushes and force pushes are blocked. Required approvals is 0 (single
  maintainer). Rebase before the first push; after pushing, integrate new main
  commits with a merge, not a rebase + force-push. Canonical repo:
  `Ryan-178/Aoxn-Programme-Language`.
- **README/SECURITY rewrite.** After any conversation that changes the project,
  regenerate `README.md` and `SECURITY.md` against the new reality in the same
  commit (both bilingual: English section first, 中文 second) — do not patch
  incrementally.
- **Wiki frozen.** Do not touch `wiki/` during or at the end of a session.
- **CHANGELOG discipline.** Add an entry on every version bump; unreleased work
  goes under `[Unreleased]`. Older entries live in
  [`docs/archive/CHANGELOG-history.md`](docs/archive/CHANGELOG-history.md).

The full original policy text (worktree setup, PR troubleshooting, installer
notes) is in the archived agreement under "Commit policy".

## 5. Writing `.ax` — quick card

Start here to write a correct program first-shot. Verify without probing:
`cargo run -- check examples/fib.ax` (type-check only, no clang), then
`cargo run -- run examples/fib.ax`. The normative reference is
[`docs/spec.md`](docs/spec.md); the complete language card with every trap is
archived in [`docs/archive/AGENTS-full-2026-12.md`](docs/archive/AGENTS-full-2026-12.md)
under "Aoxn language card".

### Skeleton

```Aoxn
import * from "stdlib"        # core stdlib (Vec, read_file, sort, Err, ...)

def main() -> int:            # FIXED shape: no parameters, -> int or -> void
    print("hello", 42)        # scalars, space-separated, newline
    return 0
```

- Comments `#`; blocks by indentation; no semicolons; a one-statement block may
  share the line with `:`.
- CLI args: `argc()` (count, not counting the program path) and `arg(i)`
  (0-based; out of range answers `""`); `def main(argc: int)` is a compile error.
- Imports: `import * from "stdlib"`, `import * from "stdlib/json"`,
  `import time` (namespace: `time.time_now_ns()`),
  `import * from "./util.ax"` (quoted = no sibling probe),
  `from util import helper` (selective).
- Functions: parameters annotated, return annotation optional (void); defaults
  trailing only; generics `def sort[T, N](arr: [T; N]) -> [T; N]`, monomorphized
  per call site; `extern def sqrt(x: float) -> float` is C FFI (scalars only, no
  body). Recursion/mutual recursion fine; definition order does not matter.

### Types

| spelling | meaning |
|---|---|
| `int` | signed 64-bit; literals `42`, `0x1F`, `0b1010` |
| `float` | 64-bit double; NEVER mixes with `int` implicitly (`to_int`/`to_float` only) |
| `bool` | `True`/`False` (`true`/`false` synonyms); conditions must be `bool` |
| `string` | immutable BYTES; `len()` is `strlen`; escapes `\n \t \r \0 \\ \"` |
| `void` | function return only |
| `[T; N]` | fixed array; COPIES on assignment/param/return; `[0] * n` replication |
| `Name` | struct: every field by name, exactly once: `Point(x=1, y=2)`; no self-reference |
| `(T1, T2, ...)` | fixed tuple, two+ elements; structural; copies on assignment; no void/None elements |
| `dict[V]` | string-keyed map of one value type; heap handle |
| `T \| None` | nullable T; the ONLY union form |
| `fn(A, ...) -> R` | function pointer |
| `closure(A, ...) -> R` (unreleased) | callable value with a by-value captured environment |
| `ref T` (unreleased) | non-escaping reference; only a parameter type or local binding |
| `Vec` (stdlib) | growable array of 8-byte slots; heap handle |

### Statements and expressions (load-bearing rules)

- Bindings: `x = 5` infers and FIXES the type; `x: int = 5` checks the
  annotation; reassignment keeps the type; no shadowing inside a function.
- Multiple assignment: `q, r = divmod(7, 2)` destructures a tuple into NEW
  plain names; arity must match.
- Augmented assignment: `+= -= *= /= %=` (also on `arr[i]`, `p.f`, strings);
  **no bitwise augmented forms**, no `//=`.
- Control flow: `if/elif/else`, `while`, `for i in range(n|a,b|a,b,step)`,
  `for x in arr`, `for c in s` (BYTES), `for k in d` (insertion order),
  `break`/`continue`, `return`, `pass`.
- Errors: `raise "message"` unwinds to the nearest `try`/`except as e`;
  `except:` alone discards the message; uncaught = one report + exit 1.
  `assert(cond[, msg])` prints + exit 1 (not catchable); `exit(code)` terminates.
- **Strictness enforced:** all-paths-return, no unreachable statements, one
  definition per name, conditions must be `bool` — do not relax casually.
- Precedence traps: `-2 ** 2` is `-4` (`**` right-associative, tighter than a
  prefix op on its left); `==` binds TIGHTER than `&` (write `(a & b) == c`);
  `not` is Python's (`not a == b` is `not (a == b)`); bitwise `& ^ | ~ << >>`
  and `%`/`//` are int-only; `//` and `/` on two ints truncate toward zero
  (`-7 // 2` is `-3`); `in`/`not in` cover substring/element/key; chained
  comparisons evaluate the middle operand twice; conditional expression branches
  must have the SAME type.
- f-strings: `f"n={n}"`; `{{`/`}}` are literal braces; format specifiers are
  literal text parsed and rebuilt into the C format (no injection into emitted C).
- Call sites are positional; struct construction is by name.

### Strings, stdlib, errors

- `s[i]` is a ONE-BYTE string (`s[-1]` from the end); `s[a:b]` slices. Strings
  are bytes, not Unicode code points.
- Core stdlib (`import * from "stdlib"`): math helpers, generic
  `sort/linear_search/binary_search/max_of/min_of/reverse/sum_*`,
  `read_file`/`write_file`, process helpers, string helpers + `StrBuf`, the
  `vec_*` family, `err_*`/`out_*` channels. Full module map
  (`stdlib/math`, `time`, `datetime`, `json`, `socket`, `re`, `net`,
  `threading`, `futures`, `argparse`, `logging`, `unittest`, `ui_win`/`ui_x11`,
  SDKs, …) is in the archived card and [`docs/stdlib.md`](docs/stdlib.md).
- Two error channels: `raise`/`try`/`except` for an unrecoverable flow; the
  `Err` VALUE channel (stdlib `err_*`/`out_*`) for failures the caller inspects.

### What does NOT exist yet

Do not probe for these; see [`docs/language-gaps.md`](docs/language-gaps.md) for
status. Classes/inheritance, default trait bodies and trait downcasts,
decorators, lambda statement bodies, capture-by-reference, storable/returnable
references, `ref` on `extern def`, tuple packing/star-args, nested destructuring,
tuple equality, a `char` type, implicit numeric conversions, truthiness
non-bool conditions, `??`, augmented bitwise assignment, unsigned ints, keyword
arguments at call sites, top-level statements, stdin (`input()`), array slicing.

Landed in the unreleased batch (not missing): `enum` tagged unions + exhaustive
`match`, `Any`, `set[T]`, struct methods, operator overloading, `with` cleanup,
multiple array-length parameters + `where` constraints, explicit non-escaping
`ref`, `TVec`, tuples + multiple assignment, comprehensions, closures/lambdas,
generators, traits/impl, reflection, the opt-in arena, and automatic GC.

## 6. Boundaries, gaps, self-hosting status

### Self-hosting (`selfhost/`)

- Full compiler written in Aoxn: lexer, parser/loader/import resolution, typecheck, C emitter, driver and CLI (`help/version/check/c/ir/build/run/symbols/doctor/test`), with the same language surface as the Rust compiler: `None`/narrowing, `dict`, `set`, function pointers, exceptions, `ref`/`TVec`, `enum`/`match`/`Any`, methods/operator overloading/`with`, multi-length parameters/`where`, `closure`/`lambda`, `trait`/`impl`, runtime reflection, tuples/multiple assignment, comprehensions, conditional expressions, generators (`generator[T]`/`yield`/`next`), namespace/selective/aliased imports, `.rs` bridge imports, GC runtime injection and content-keyed build cache.
- **Fixed point:** Rust `aoxn` builds stage 1; stage 1 builds stage 2 from `selfhost/cli.ax`; stage-2 parity is pinned by `tests/selfhost_cli.rs`, `classes_traits.rs`, `reflection.rs`, `generators.rs`, `c_emitter_parity.rs` and `pipeline.rs` (including `selfhost_driver_self_compiles`).
- **Remaining selfhost boundaries:** package-manager commands (`pkg` and aliases) are explicitly rejected with a pointer to the Rust CLI; CSS assets / `--emit-assets` / `--tailwind` are explicit refusals; the CLI compiles one source path at a time and rejects repeated `-o`; `.rs` bridge cache key/edge mapping and some diagnostics differ in wording/column; reflection uses positional C initializers; `generator[ref T]` is type-rejected. **The Rust CLI remains the production entry point.** Details and gaps: [`docs/selfhost.md`](docs/selfhost.md); C compatibility: [`docs/c-compatibility.md`](docs/c-compatibility.md).

### Automatic GC

For ordinary single-threaded programs, unreachable strings, containers,
closure/generator/trait/reflection objects and cycles are reclaimed
automatically: `runtime/aoxn_gc.h` is embedded in the Rust compiler and
injected into clang via `-include` for `aoxn run`/`build`/`test`; the selfhost
CLI/driver mirrors the same injection (`AOXN_NO_GC=1` opts out; emitted C is
unchanged). **Outside the guarantee:** `aoxn c` + manual clang,
`AOXN_NO_GC=1` builds, multi-threaded automatic collection, and
FFI/conservative-scan boundaries. Details: [`docs/gc-notes.md`](docs/gc-notes.md).

### Known issues and real limitations (keep honest)

- **Windows selfhost linking (fixed in 0.58.0-snapshot-1 / PR #59; do not
  regress):** `selfhost/cli.ax` used to call POSIX `opendir`/`readdir`/
  `closedir` unconditionally, so the Windows `classes_traits` stage-2 selfhost
  link failed with `lld-link: undefined symbol: opendir/readdir/closedir`.
  Directory walking now has a Win32 `FindFirstFileA`/`FindNextFileA`/`FindClose`
  branch, the generated test driver writes import paths with `/`, and Windows
  drive paths (`D:/...`) are recognized as absolute by the selfhost loader.
  Windows is a required CI check; re-verify the `windows` job after any
  `selfhost/cli.ax`, `selfhost/load.ax`, or path-handling change.
- The self-hosted loader opens files with narrow `fopen` (stdlib `read_file`), so
  non-ASCII paths fail there; the Rust compiler is unaffected. Tests keep fixture
  dirs ASCII.
- Selfhost resolve diagnostics keep the same `E_RESOLVE_001` trigger and
  identical-extern merge semantics as Rust, but the message can print a full
  module path where Rust prints a short key, and columns/wording are not a stable
  contract (`docs/selfhost.md`).
- **Error-code coverage limits:** `E_CODEGEN_001` and `E_INTERNAL_001` have no
  known source-level Rust CLI fixture, so `tests/error_codes.rs` covers them with
  constructed `Diag` reports only (explicitly marked constructed-only).
  `E_ASSET_001` and package-manager diagnostics exist only on the Rust side;
  selfhost explicitly refuses CSS assets and `pkg` commands. `E_TYPE_008` is
  lambda parameter inference in the Rust CLI; selfhost additionally uses it for
  internal malformed-AST guards that user source cannot reach.
- **Workflow edits need the GitHub connector, not the local git token:** the
  local OAuth token lacks the `workflow` scope, so `ci.yml`/`release.yml`
  changes cannot be pushed with git. The 0.58.0-snapshot-1 gate changes
  (`AOXN_TEST_REQUIRE_CLANG=1` on compiler test steps, `--no-fail-fast`, the
  `--no-default-features` build/tree verification in all three platform jobs,
  and the Windows `release.yml` test job before packaging) were committed via
  the GitHub connector (`mcp__github_oauth__create_or_update_file`) in PR #66
  and merged. Use the connector for future workflow edits or keep the patch
  in a PR body if the connector is unavailable.
- Local Linux validation in the dev VM may use a gcc-backed clang wrapper
  because LLVM/clang is not installed; that is not equivalent to real
  clang/LLVM evidence. CI runners install real clang.
- `aoxn-pkg` is optional behind the default `pkg` feature: default
  `cargo tree -p aoxn` has external crates (96 lines) while
  `--no-default-features` lists only `aoxn`. Release packaging must request
  `--features pkg` explicitly if it wants package-manager commands.

### Deliberate non-goals / invariants worth knowing

- No external crates in the compiler library `src/` (security property).
- `extern def` is a plain C ABI at the FFI boundary; extern names are never
  namespace-mangled.
- The compiler library emits plain ISO C text; no LLVM handles, no own FFI beyond
  what user programs declare.
- Cfg-gated code needs a cross-check before it lands:
  `rustup target add x86_64-unknown-linux-gnu` +
  `cargo check --workspace --tests --target x86_64-unknown-linux-gnu` catches
  `#[cfg(not(windows))]` mistakes locally.

## 7. Living documentation map

| Topic | Doc |
|---|---|
| Language spec + roadmap | [`docs/spec.md`](docs/spec.md) |
| Gap list / unreleased features | [`docs/language-gaps.md`](docs/language-gaps.md) |
| Standard library | [`docs/stdlib.md`](docs/stdlib.md) · [`docs/stdlib-todo.md`](docs/stdlib-todo.md) |
| Platform support | [`docs/platform-support.md`](docs/platform-support.md) |
| Self-hosting assessment | [`docs/selfhost.md`](docs/selfhost.md) · [`docs/c-compatibility.md`](docs/c-compatibility.md) |
| GC notes | [`docs/gc-notes.md`](docs/gc-notes.md) |
| Rust bridge (`.rs` imports) | [`docs/rust-interop.md`](docs/rust-interop.md) |
| Package manager | [`docs/pkg-manager.md`](docs/pkg-manager.md) · [`docs/trusted-registry.md`](docs/trusted-registry.md) |
| UI toolkit | [`docs/ui.md`](docs/ui.md) |
| IDE workbench | [`docs/ide.md`](docs/ide.md) |
| Install guide | [`docs/install.md`](docs/install.md) |
| Web benchmark / plan | [`docs/web-benchmark.md`](docs/web-benchmark.md) · [`docs/web-platform-plan.md`](docs/web-platform-plan.md) · [`docs/ts-m1-spec.md`](docs/ts-m1-spec.md) |
| LLVM removal history | [`docs/llvm-independence-report.md`](docs/llvm-independence-report.md) |
| SDKs | [`docs/openai-sdk.md`](docs/openai-sdk.md) · [`docs/anthropic-sdk.md`](docs/anthropic-sdk.md) |
| Repository audit / provenance | [`docs/repository-audit.md`](docs/repository-audit.md) |

Contribution flow: [`CONTRIBUTING.md`](CONTRIBUTING.md) ·
[`SECURITY.md`](SECURITY.md) · [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) ·
[`README.md`](README.md).

## 8. Archived full agreement — section index

The 2026-12 full working agreement is preserved verbatim in
[`docs/archive/AGENTS-full-2026-12.md`](docs/archive/AGENTS-full-2026-12.md).
Use this index to reach a chapter; section names match the headings in that file.

- **Commit policy (user instruction, standing)** — release freeze, per-session
  worktree bench, full commits, PR workflow and GitHub ruleset, README/SECURITY
  rewrite, wiki freeze.
- **Commands** — full CLI reference, `aoxn test` discovery rules, installer
  layout, package manager detail, integrity digests, optimization levels, cache,
  env vars.
- **Aoxn language card** — skeleton/imports/functions, types, statements,
  expression precedence traps, builtins, strings-as-bytes, dict/`Vec`/fn
  pointers, closures, generators, references, `TVec`, sets, automatic GC, arena,
  methods/operators/`with`, traits, enums/`Any`, reflection, errors, stdlib core,
  module map, recipes, "does not exist" list.
- **Environment facts (non-obvious, verified)** — clang/rustc resolution and
  machine-specific paths, COFF timestamp trap, zero-deps property, AV/SAC
  installer behavior, installer window details.
- **Windows tooling gotchas** — Git Bash PATH, pipe exit-code masking, push
  error semantics.
- **Architecture (pipeline order)** — lexer → parser → typecheck → C emitter →
  link, diagnostics, namespaces/resolve layer, multi-file loading.
- **C backend invariants** — measurement discipline, emitter rules mirrored by
  `selfhost/codegen.ax`.
- **Lexer invariants** — indent stack, NEWLINE/INDENT/DEDENT, blank/comment-only
  lines.
- **Language semantics (enforced, keep strict)** — strict typing rules that must
  not be relaxed.
- **UI toolkit** — four-file core + Win32/X11 backends, v3 widget set.
- **Self-hosting status** — stages, fixed point, ported surface, stage-2
  refusals, value-semantics discipline, porting traps, debugging recipe.
- **TypeScript front end (`src/ts/`)** — TS-M1 scope and dispatch.
- **CSS assets** — `.css` import as asset pipeline, `--emit-assets`/Tailwind.
- **Rust interoperability** — `.rs` import scan, exact narrow ABI, cache key,
  native-static-libs handling.
- **Web benchmark suite** — servers, benchmarks, observability, socket traps.
- **API SDKs** — shared transport + OpenAI/Anthropic SDKs.
- **Standard library modules** — v0.44.0 batch and per-module notes.
- **IDE** — Tauri 2 + Next.js + Monaco workbench layout and test separation.
- **Known issues** — deliberately unfixed items.
- **Repo layout** — directory-by-directory description, CI layout, docs checks,
  cfg-gated cross-check, platform port status.

## 9. Changelog history

Current unreleased work and the newest release are in
[`CHANGELOG.md`](CHANGELOG.md). Every earlier entry, from `[0.55.0-snapshot-5]`
back to `[0.1.0]`, is archived verbatim in
[`docs/archive/CHANGELOG-history.md`](docs/archive/CHANGELOG-history.md).
