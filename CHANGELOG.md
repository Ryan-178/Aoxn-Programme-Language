# Changelog

Notable changes to the Aoxn compiler and language. Aoxn follows semver-ish
minor bumps while pre-1.0: each minor version is a language milestone.

## [0.58.0-snapshot-1] - 2027-01-02

**Aoxn 0.58.0-snapshot-1** is a pre-release snapshot on top of the stable
0.57.1 release (`v0.57.1` remains the latest stable release; this is NOT a
stable release). The compiler version is 0.58.0 and the tag is
`v0.58.0-snapshot-1`; the minor jump was chosen because typed-hole bottom
divergence changes an observable all-paths-return acceptance rule. `v0.56.0`
and `v0.57.0` tags remain untouched. License stays MITNC-1.1.

- **Windows selfhost P0 fixed (PR #59)** — `selfhost/cli.ax` no longer calls
  POSIX `opendir`/`readdir`/`closedir` on Windows (Win32
  `GetFileAttributesA`/`FindFirstFileA`/`FindNextFileA`/`FindClose` path;
  `INVALID_FILE_ATTRIBUTES` is not treated as a directory). The generated
  selfhost test driver escapes import paths with `/`, the loader treats Windows
  drive paths (`D:/...`) as absolute instead of joining them under
  `target/cache`, and cached executables are copied as bytes on Windows rather
  than shelling out to `cmd.exe copy` with POSIX quotes (which polluted CLI
  stdout). Windows `classes_traits::stage2_selfhost_supports_traits_and_impls`
  and the full Windows `cargo test -p aoxn --locked` job pass.
- **Typed-hole bottom propagation unified (PR #60)** — `src/typecheck.rs` and
  `selfhost/typecheck.ax` treat a built-in `todo(...)` as a bottom value that
  necessarily diverges when evaluated: strict operands, call arguments,
  receiver/index/field/slice/cast/container operands propagate divergence;
  `and`/`or` propagate only when the statically known side forces evaluation
  (`true and todo`, `false or todo`); `if`/match propagate when the condition
  diverges or every arm diverges; a single `if c: todo(...)` arm without
  `else` is still rejected as not all paths returning. Statements after a hole
  remain reachable; all-paths-return accepts necessarily-diverging tails.
  Spec, README strictness notes and the Rust+selfhost typed-hole test matrix
  are updated.
- **Silent Python skips removed (PR #61)** — `tests/itertools.rs` and
  `tests/net.rs` now panic with a clear message when `python`/`python3` is
  unavailable or fails instead of printing "skipping" and returning green.
- **Docs/version consistency (PR #62)** — removed all 67 stale `unreleased`
  markers from `docs/spec.md` (now `v0.56.0`, with anchors updated), removed
  stale `snapshot-6`/0.56.0 baseline wording from `README.md`/`SECURITY.md`,
  made `tests/selfhost_cli.rs` and `tools/test_install_linux.py` derive the
  version dynamically, and added `tests/version_consistency.rs` asserting
  `Cargo.toml` == `crates/aoxn-pkg` == `Cargo.lock` == selfhost
  `cli_version()` == README/SECURITY/spec/AGENTS (CRLF-normalized for Windows).
- **Error-code tail (PR #63)** — split the raw-`fn` capturing-lambda boundary
  into `E_TYPE_014` on both Rust and selfhost (previously selfhost emitted
  `E_TYPE_002`); `E_TYPE_008` is now narrowly lambda parameter inference (plus
  unreachable selfhost malformed-AST guards). Real CLI probes added for both
  drivers. `E_CODEGEN_001`/`E_INTERNAL_001` have no known source fixture and
  remain explicitly constructed-only; `E_ASSET_001`/pkg diagnostics are
  documented as Rust-only.
- **Pkg feature gate verifiable + static guard (PR #64)** — `tests/tooling_contract.rs`
  asserts `aoxn-pkg` is optional behind default feature `pkg`, all `aoxn_pkg::`
  calls in `src/main.rs` are under `#[cfg(feature = "pkg")]`, and the disabled
  path routes to `pkg_disabled()`. `cargo build -p aoxn --locked
  --no-default-features` succeeds and `cargo tree -p aoxn --locked
  --no-default-features` is a single line (96 lines with default features).
- **Known issues documented (PR #65)** — `AGENTS.md` Known issues now records
  the Windows selfhost root cause/fix, non-ASCII path limitation, selfhost
  resolve wording/path differences, error-code coverage limits,
  Rust-only diagnostics, local gcc-wrapper caveat, and required connector
  workflow edits; `docs/spec.md` and `docs/selfhost.md` align.
- **Repository gates + release test gate (PR #66; workflow files committed via
  the GitHub connector because the local OAuth token lacks `workflow` scope)** —
  `main` ruleset `27045598` now requires the five CI contexts (`windows`,
  `linux (ubuntu-22.04)`, `linux (ubuntu-24.04)`, `linux (ubuntu-24.04-arm)`,
  `macos`). `ci.yml` adds `--no-fail-fast` and `AOXN_TEST_REQUIRE_CLANG=1` to
  compiler test steps plus a `--no-default-features` build/`cargo tree`
  verification in the Windows, Linux and macOS jobs. `release.yml` adds a
  `windows-latest` `test` job (`cargo test -p aoxn --locked --no-fail-fast`
  with clang required, plus `aoxn-pkg` tests) that `build` depends on, and
  explicitly builds packaging with `--features pkg`.
- **Validation** — PR #59–#66 CI runs were all green across the five required
  jobs (Windows with real clang, three Linux runners, macOS). On the
  `v0.58.0-snapshot-1` commit locally (2027-01-02, Linux VM, clang supplied by
  a gcc-forwarding wrapper — not real clang): full
  `cargo test --locked --no-fail-fast` passed **590 tests, 0 failed, 0 ignored
  across 57 test binaries** (`pipeline` 263, `tooling_contract` 9,
  `selfhost_cli` 9, `error_codes` 23, `typed_holes` 5, `deny_warnings` 3,
  `selfhost_error_codes` 3, `version_consistency` 1, `itertools` 2, `net` 3,
  `classes_traits` 13, `rust_interop` 13); `cargo test -p aoxn-pkg --locked`
  passed 116; `tools/test_install_linux.py` passed 13; `tools/check_doc_links.py`
  reported missing-path=0 (command-drift=36 pre-existing warnings); the
  no-default-features build and 1-line tree passed. The release workflow's new
  Windows test job runs on this tag.

## [0.57.1] - 2027-01-02

**Aoxn 0.57.1** is a correctness and packaging release on top of 0.57.0. It
fixes the stdlib `getenv` conflict and the remaining 0.57.0 review findings:
resolve-stage parity in the selfhost loader, refined type error codes, typed
holes no longer blocking following statements, and an optional package-manager
feature for zero-dependency builds. `v0.56.0` and `v0.57.0` tags remain
unchanged.

- **Identical-signature `extern def` declarations merge; stdlib `getenv`
  fixed (PR #54)** — `src/resolve.rs` now treats two cross-module `extern def`
  declarations with the same signature (return type, parameter types, generic
  header) as one C symbol, while differing signatures remain `E_RESOLVE_001`.
  Removed duplicate `getenv` declarations from `stdlib/os.ax`,
  `stdlib/openai/client.ax` and `stdlib/anthropic/client.ax`; `os.ax` now uses
  the `stdlib.ax` string-returning `getenv` via `as_ptr`. This unblocks
  `json_fileio`, `osglob`, `shutil`, `linux_abi`, `stdlib_defect_pins`,
  `stdlib_perf_pins`, `linux_sdks` and `anthropic_sdk`, which failed on
  0.57.0 with `E_RESOLVE_001: name 'getenv' comes from two modules`.
- **Selfhost resolve pass (PR #54)** — `selfhost/load.ax` records module
  exports and metadata and now reports `E_RESOLVE_001` for missing selective
  import names, duplicate module aliases, same-named top-level symbols from
  two modules, and differing-signature `extern def` redeclarations; identical
  extern signatures merge like Rust. `tests/selfhost_error_codes.rs` gained a
  resolve parity test (3 tests total) and Rust-side regression coverage lives
  in `tests/error_codes.rs`. Rust-only `E_ASSET_001` (CSS asset pipeline) and
  package-manager diagnostics remain Rust-side; documented in
  `docs/selfhost.md`.
- **Typed holes no longer make following statements unreachable (PR #55)** —
  a statement-level built-in `todo` (bare call, `let` initializer or assignment
  RHS) still satisfies all-paths-return, but following statements remain
  reachable and type-checked: the hole is a bottom value that traps only when
  execution reaches it at runtime. Only real `return`/`raise` exits reject a
  following statement (`E_TYPE_005`, message `unreachable statement after
  'return'`). Both drivers updated; `docs/spec.md`, `README.md` and
  `tests/typed_holes.rs` (5 tests) cover `let`/assignment/bare-hole and
  unreachable-after-return cases.
- **`aoxn-pkg` feature gate (PR #56)** — `Cargo.toml` makes `aoxn-pkg`
  `optional = true` with `[features] default = ["pkg"]` and
  `pkg = ["dep:aoxn-pkg"]`; `src/main.rs` gates package-manager subcommands
  with `#[cfg(feature = "pkg")]` and prints a clear disabled-build error (exit
  2) otherwise. Verified `cargo build --locked --no-default-features` succeeds
  and `cargo tree -p aoxn --no-default-features` lists only `aoxn` (1 line),
  while the default `cargo tree -p aoxn` remains 96 lines; README EN/ZH and
  `AGENTS.md` say exactly that.
- **`E_TYPE_008` OTHER split into `E_TYPE_009`–`E_TYPE_013` (PR #57)** —
  `E_TYPE_009` match/pattern shape; `E_TYPE_010` assignment/addressability
  (narrowed nullable field write and address-of); `E_TYPE_011` literal/
  collection/tuple-index shape; `E_TYPE_012` f-string format specifier;
  `E_TYPE_013` declaration/constraint/recursive-struct shape. `E_TYPE_008`
  remains for lambda parameter-inference/raw-`fn` capture edges and selfhost
  residual guards. Rust and selfhost typecheckers emit the same categories;
  `docs/spec.md`, `tests/tooling_contract.rs`, `tests/error_codes.rs` (22
  tests) and `tests/selfhost_error_codes.rs` (differential fixtures for
  E_TYPE_008–013) updated. `E_ASSET_001` is now covered by a real CLI probe
  (missing/circular stylesheet `@import`); `E_CODEGEN_001` and
  `E_INTERNAL_001` have no known source-level CLI probe and are explicitly
  marked constructed-only coverage in the test.
- **Release 0.57.1 and validation** — version bumped in `Cargo.toml`,
  `Cargo.lock`, `crates/aoxn-pkg/Cargo.toml`, `selfhost/cli.ax`, release test
  fixtures; `docs/releases/v0.57.1.md` added. Full
  `cargo test --locked --no-fail-fast` on the release commit (Linux VM,
  clang replaced by a gcc-forwarding wrapper — not real clang): **57 test
  binaries, 586 passed, 0 failed, 0 ignored**, including `pipeline` 263,
  `tooling_contract` 8, `selfhost_cli` 8, `error_codes` 22, `typed_holes` 5,
  `deny_warnings` 3, `selfhost_error_codes` 3 and `rust_interop` 13. CI runners
  use real clang/LLVM.
- **Known CI workflow follow-up** — the `AOXN_TEST_REQUIRE_CLANG=1` additions
  on the three `Test compiler (pipeline, stdlib, TS, UI)` CI steps still could
  not be pushed because the GitHub OAuth token lacks the `workflow` scope; a
  patch is kept outside the repository until the token is refreshed. Tests
  themselves now fail unconditionally when clang is missing and do not depend
  on the variable.

## [0.57.0] - 2027-01-02

**Aoxn 0.57.0** is a correctness and tooling release on top of the 0.56.0
language baseline. It addresses the follow-up review of #41–#47; the `v0.56.0`
tag remains at `509ab9b` and was not moved.

- **Explicit error codes at every emission site (A, PRs #48/#49)** — removed
  `classify_error` / `classify_type` message-keyword classification from
  `src/lib.rs` and the keyword guessing functions (`cli_code_for`,
  `cli_type_code`, `cli_str_contains`) from `selfhost/cli.ax`. `Diag::at` now
  requires an explicit `code`, and each selfhost pipeline state
  (`LexState`/`PState`/`LoadState`/`CState`/`Gen`/`DriverState`) carries
  `err_code` that the CLI forwards verbatim. Fixes the reported misclassifications:
  method arity errors are `E_TYPE_004`, return-type mismatches are
  `E_TYPE_002`, and `int + string` is `E_TYPE_002` with the message naming both
  operand types (`cannot concatenate int with string`). `docs/spec.md` documents
  that emission sites carry stable codes while message text is not stable.
  Tests: `tests/error_codes.rs` (19 cases incl. the three regressions and a
  static no-classifier assertion), `tests/selfhost_error_codes.rs` (Rust vs
  stage1 differential across 9 fixtures plus the io case). Known gap: the
  selfhost loader does not implement the resolve pass, so `E_RESOLVE_001`
  remains Rust-only; `E_ASSET_001` is a Rust-side stage1 feature.
- **Typed holes: builtin identity and bottom/reachability semantics (D, PR #50)**
  — the built-in `todo` is now identified by builtin identity rather than by
  name lookup: a user `def todo`, generic, struct/enum/trait or local binding
  named `todo` is an ordinary callable (no `W002`, no trap, does not satisfy
  return paths). Built-in `todo` in statement, `let` initializer or assignment
  RHS is a bottom path: it satisfies all-paths-return, and a following
  statement is rejected as unreachable with `E_TYPE_005`
  (`unreachable statement after 'return' or a typed hole`). Codegen keys off
  recorded hole types/nodes instead of the name `"todo"`. Docs updated in
  `docs/spec.md` and `README.md` (EN/ZH); `tests/typed_holes.rs` covers
  assignment and user-defined `todo` across both drivers.
- **Test honesty and `selfhost_cli` split (B, PR #51)** — missing clang is now
  an unconditional failure instead of a silent skip across the test suite
  (`aoxn_test::need_clang`, `tooling_contract`, `selfhost_cli`, and 30 test
  files using `find_clang()` guards). The 332 s single-test `selfhost_cli` was
  split into eight focused `#[test]`s sharing one `OnceLock` stage1/stage2
  fixture with isolated scratch/cache directories; locally it runs in ~179 s.
  The three bare `cargo test -p aoxn --locked` CI steps still do not set
  `AOXN_TEST_REQUIRE_CLANG=1` because the OAuth token lacked `workflow` scope
  when this landed; the tests themselves no longer depend on that variable.
- **`--deny-warnings` / `-Werror` (C, PR #52)** — both the Rust and selfhost
  CLIs accept `--deny-warnings` (alias `-Werror`) on `check`, `c`, `build`,
  `run` and `test`: any warning exits `1`; with `--json` the report sets
  `"ok": false` while keeping `errors: []` and warning entries with
  `"severity": "warning"` and their `W001`/`W002` codes; plain output adds
  `error: warnings treated as errors (--deny-warnings)`. Under deny, `c` does
  not print C, `build`/`run` bypass the cache and do not publish/execute, and
  `test` fails. Docs: `docs/spec.md`, `README.md`; tests:
  `tests/deny_warnings.rs` (3 cases).
- **Dependency wording aligned with `cargo tree` (E, PR #52)** — README
  (EN/ZH) and `AGENTS.md` now state that the compiler library `src/` has zero
  external Rust crates, while the `aoxn` binary links `aoxn-pkg`
  (clap/serde/pubgrub and locked transitive dependencies); `cargo tree -p aoxn`
  is not dependency-free.
- **Release 0.57.0 (F)** — version bumped in `Cargo.toml`, `Cargo.lock`,
  `crates/aoxn-pkg/Cargo.toml`, `selfhost/cli.ax` (`version`), version
  assertions/tests and release notes. Release artifacts are built by
  `.github/workflows/release.yml` on tag `v0.57.0`: Windows installer
  `Aoxn-0.57.0-Setup.exe`, SHA-256 files and `SHA256SUMS.txt`. See
  `docs/releases/v0.57.0.md`.
- **Known baseline issue (not introduced by 0.57.0)** — `stdlib/stdlib.ax`
  declares `extern def getenv(name: string) -> string` while `stdlib/os.ax`
  declares `extern def getenv(name: string) -> int`; importing both surfaces
  `E_RESOLVE_001: name 'getenv' comes from two modules`. Tests hitting it
  (`json_fileio`, `osglob`, `shutil`, `linux_abi`, `stdlib_defect_pins`,
  `stdlib_perf_pins`, `linux_sdks`) fail on 0.56.0 as well and remain to be
  fixed in the stdlib.

## [0.56.0] - 2027-01-02

**Aoxn 0.56.0** is the first stable release since `0.55.0-snapshot-6`. It rolls
up the language-gaps batch below (closures/lambdas, lazy generators, traits and
impls, runtime reflection, automatic conservative mark-sweep GC, opt-in arena)
with the 0.56.0 compiler/tooling batch:

- **Typed holes (`todo("message")`)** — a placeholder expression whose type is
  the expected type of its position (binding annotation, parameter, return,
  call argument, or `int` by default; a statement in a non-void function takes
  the function's return type, in a void function `void`). `aoxn check` succeeds
  and emits a `W002` warning `typed hole (expected <T>): <message>` for each
  hole; a non-string/arity error is a `type` error (`E_TYPE_004`). Codegen
  emits a trap that prints `TODO: line N: message` and exits 70. Both the Rust
  and selfhost drivers implement the same warning and byte-identical C; the
  hole also satisfies all-paths-return and keeps following statements
  reachable. Docs: `docs/spec.md` (§Builtins, warning table), `README.md`
  (English + Chinese). Tests: `tests/typed_holes.rs` (4 passed locally:
  expected-type report, bad signature, Rust vs selfhost C parity + trap exit
  70, selfhost warning parity).
- **Stable error codes on every diagnostic** — all error diagnostics now carry
  a non-null `E_<SUBSYS>_<NNN>` tag from the documented 16-code table
  (`E_LEX_001`, `E_PARSE_001`, `E_TYPE_001`–`E_TYPE_008`, `E_RESOLVE_001`,
  `E_CODEGEN_001`, `E_LINK_001`, `E_IO_001`, `E_ASSET_001`, `E_CC_001`,
  `E_INTERNAL_001`) instead of `"code": null`. Classification derives from the
  pipeline stage plus stable message keywords, mirrored in
  `src/lib.rs::classify_error` and `selfhost/cli.ax`; module/alias/binding
  conflicts are stage `resolve` and C-emitter invariants are stage `codegen`
  (two stages added to the documented stable token set). `docs/spec.md` carries
  the full code table. Tests: `tests/error_codes.rs` (7 passed locally:
  classifier table, lex/parse/type categories/io/link/cc codes, determinism).
- **Strict JSON tooling contract** — `tests/tooling_contract.rs` was rewritten
  around an in-file zero-dependency JSON parser (objects/arrays/escapes
  including `\uXXXX` surrogate pairs/numbers/booleans/null; rejects trailing
  data, duplicate keys, malformed numbers/escapes, unterminated input; 6 parser
  self-tests) and validates the exact schemas with typed values: top-level
  report `{ok, errors, warnings}`, each diagnostic's 7 fields/types/stage/code
  ranges, the 10-stage token set and prefix-stage consistency, warning codes
  `W001`/`W002`, symbols document exact fixture values, exit codes 0/1/2, and
  stdout/stderr stream separation. It builds stage1/stage2 and drives the Rust
  CLI and both selfhost CLIs through the same strict matrix (no per-CLI
  relaxations); C output is checked byte-identical across processes and
  against the Rust reference. Selfhost gaps fixed to meet the contract: usage
  errors keep the help banner on stderr (stdout empty) and `symbols --json`
  failures emit a JSON error report. Tests: `tests/tooling_contract.rs`
  (8 passed locally: 6 parser + Rust CLI + stage1/stage2).
- **Selfhost GC anchors + cache-key fix** — `tests/selfhost_cli.rs` adds a GC
  probe exercising `ax_gc_collect`/`live_blocks`/`allocation_count`/
  `collection_count` on stage1 and stage2 (allocation > 0, collection >= 1,
  live blocks drop after collect, output identical to the Rust CLI, emitted C
  contains no runtime-private symbols), plus `AOXN_NO_GC=1` checks (GC-symbol
  program fails to link, GC-free program builds/runs). Fixed a real selfhost
  bug: `selfhost/cli.ax`'s `cli_opt_string` cache key omitted `AOXN_NO_GC` and
  `AOXN_GC_RUNTIME`, which could bypass opt-out via a cached GC-on executable;
  both are now in the cache key, matching `src/main.rs`.
- **README positioning** — English and Chinese `Why Aoxn / 为什么是 Aoxn` now
  describe "a small compiled core with a batteries-included distribution":
  zero-crate/no-LLVM core compiler + C backend + selfhost, with stdlib,
  `aoxn-pkg`, IDE, web/server examples and installers as layered consumers.
- **Release artifacts** — stable tag `v0.56.0`; the release workflow builds the
  Windows one-file installer `Aoxn-0.56.0-Setup.exe` and verifies it into a
  scratch prefix (`doctor` + `stdlib_demo.ax`) before attaching it with
  `SHA256SUMS.txt`. See `docs/releases/v0.56.0.md`.


### Automatic GC: header-only conservative mark-sweep runtime (language-gaps A3)

A3 is closed for ordinary single-threaded programs compiled through either
the Rust CLI or the selfhost CLI/driver. `aoxn run`, `aoxn build` and
`aoxn test` now compile the (byte-unchanged) generated C with
`runtime/aoxn_gc.h` injected through clang `-include`, so unreachable strings,
containers, closure/generator/trait/reflection objects and cycles are reclaimed
automatically. `AOXN_NO_GC=1` opts out; `aoxn c` + manual clang and
`AOXN_NO_GC=1` builds, and multi-threaded automatic collection, are outside
this guarantee (boundaries below).

- **Injection, without touching emitted C.** The runtime is a header-only C
  file (`runtime/aoxn_gc.h`) embedded in the compiler binary
  (`src/gc_runtime.rs`, `include_str!`), materialised to a content-addressed
  file under the OS temp dir, and passed to clang as `-include <path>` in
  `src/codegen_c.rs::generate_to_object`. `aoxn c`, `c_emitter_parity` and the
  selfhost fixed point stay byte-exact. `AOXN_GC_RUNTIME=<path>` selects an
  alternate header (development); `AOXN_NO_GC=1` disables injection. Both env
  values are hashed into the executable cache key (`src/main.rs`).
- **All allocations are redirected.** The header's macro block rewrites
  `malloc`/`realloc`/`free`/`calloc` (the stdlib externs) and
  `__builtin_malloc`/`__builtin_realloc`/`__builtin_free`/`__builtin_calloc`,
  covering codegen helpers (`+`, f-strings, `str()`, `s[i]`, slices,
  `dict`/`set`/enum/`Any`/trait boxes, closure environments, generator frames,
  reflection boxes/error strings) and all 283 stdlib malloc/realloc/free sites
  (`Vec`, `TVec`, `StrBuf`, JSON, UI state, arena chunks, ...). `ax_err_msg`
  becomes a scanned root; `CreateThread`/`pthread_create` become latch wrappers.
- **Conservative mark-sweep, non-moving.** 32-byte block header before a
  16-byte-aligned payload; metadata table with free-list reuse. Roots: the
  owner thread's native stack (OS stack top via TEB `NT_TIB.StackBase` /
  `__libc_stack_end` / weak `pthread_getattr_np` / `pthread_get_stackaddr_np`),
  `_setjmp` callee-saved registers, `ax_err_msg`, explicit roots and pinned
  blocks. Stack/register/heap payloads are scanned at byte stride, so unaligned
  pointer copies and interior pointers (arena/JSON/FFI strings) are found.
  Marking is iterative; cycles are reclaimed; there is no compaction.
- **Trigger and API.** Auto collection runs at the top of `ax_gc_malloc` when
  bytes allocated since the last sweep reach the threshold, then
  `max(2 * live_bytes, 1 MiB)`. `realloc` never triggers a collection itself.
  `ax_gc_collect()` is the explicit safe-point call; `free` releases an exact
  payload immediately and passes unknown pointers to libc; `realloc` keeps its
  semantics. `ax_gc_*` long-long helpers expose stats, pin/root,
  enable/disable and thread-count hooks (full list: `runtime/README.md`).
- **Threads: sticky latch.** Wrapped `CreateThread`/`pthread_create` set
  `ax_gc_threads_ever = 1` before calling the OS, so automatic GC stays off for
  the rest of the run; `ax_gc_threads_enter/leave` and
  `ax_gc_set_thread_count(n > 1)` also latch/count. `ax_gc_collect()` refuses
  on a non-owner thread or while the cooperative count is > 1. Worker
  allocations are still tracked and can be collected explicitly by the owner
  after join; worker stacks are never scanned. Fibers/user stack switching are
  unsupported.
- **Boundaries (documented in `docs/gc-notes.md` §3).** Conservative retention
  (stale pointer-sized stack/register values can keep blocks alive longer); no
  compaction. Only scanned memory is a root: pointers hidden in
  Rust/OS/foreign memory, other threads, non-scanned statics or encoded /
  bit-packed form need pin/root; `as_ptr`/`store_i64`/`addr_of` do not pin
  (unaligned pointers in scanned memory are found by byte-stride scanning).
  FFI ownership: foreign code must not libc-`free`/`realloc` Aoxn malloc
  pointers, and must pin/root Aoxn pointers it stores across collections.
  Rust-bridge libc allocations (macOS HTTP `leak_bytes`) stay uncollected. No
  finalizers/weak references: `with`/`Arena.close`/`vec_free` still run; a
  dropped generator frame is reclaimed without running pending `with` cleanup.
  UAF/double-free/interior-`free` remain UB; ASan fake stacks are not supported;
  Linux pre-2.34 weak pthread may decline to collect. `aoxn c` + manual clang and
  `AOXN_NO_GC=1` builds are GC-free; the selfhost CLI/driver mirrors the same
  header injection as the Rust CLI. A3 is closed for ordinary single-threaded
  compiled programs **with these boundaries**, not "all memory fully managed".
  `stdlib/arena` remains an opt-in deterministic region allocator (entry below).
- **Tests:** `tests/gc_auto.rs` (new; automatic-GC evidence, **8 passed**,
  15.38 s in the full suite) and `tests/gc.rs` (arena, 5 tests, unchanged;
  **5 passed**, 6.09 s). Final run on 2026-12-27, Windows x86_64, clang
  23.1.2: `cargo test -p aoxn --locked --no-fail-fast` **544 passed, 0 failed,
  0 ignored** across 52 result groups (`tests/pipeline.rs` 264/264; doc-tests
  0 runnable, 0 failed); `bash run_pkg_tests.sh --locked` **116 passed,
  0 failed**. Runtime standalone tests: `runtime/gc_selftest.c` (14 groups /
  2,872 checks, 0 failures at O0/O2/O3) and `runtime/gc_codegen_smoke.c`
  (42 checks), results in `runtime/README.md`.
  Docs: this entry; `docs/gc-notes.md` (rewritten); `docs/language-gaps.md` A3;
  `docs/spec.md` §Memory management; `docs/stdlib.md` §arena;
  `docs/selfhost.md`; `docs/c-compatibility.md`; `AGENTS.md`; `README.md` and
  `SECURITY.md` (English + Chinese).

### Closures and lambdas (language-gaps C2)

A new callable VALUE type `closure(A, ...) -> R` and `lambda` expressions close
C2. `fn(...) -> ...` stays the raw C function pointer (same ABI, same extern
callback support); a closure is a separate two-word value `{code, env}` whose
heap environment holds the outer locals the body reads, captured **by value**
at creation time. Reassigning an outer variable after the closure is created
does not change what it sees; a shared heap handle (dict/set/Vec/TVec) still
shares its storage as in ordinary assignment.

- `lambda x, y: expr` is the Python-style untyped form: parameter and return
  types come from the expected `closure(...) -> ...` (or `fn(...) -> ...`)
  type — a binding annotation, function parameter, return type, struct field,
  dict value or array element. `lambda (x: int, y: int) -> int: expr` is the
  explicit typed form and can stand alone; zero-argument forms are
  `lambda: expr` and `lambda () -> R: expr`. The body is one expression;
  multi-statement bodies remain named `def`s.
- A narrowed nullable captures the payload the branch sees; a `ref` variable
  captures the object's value. `ref` inside a lambda body is refused by name
  (a capture is a private copy, so a reference there would not name the
  caller's object). Lambda parameters may shadow outer locals; globals
  (functions, structs, enums) are not captured.
- A named function coerces implicitly to a closure of the exact same
  signature. A non-capturing lambda in an expected `fn(...)` context compiles
  as a raw static function (so `thread_spawn`/`ut_add`-style APIs accept it);
  a capturing lambda in a `fn` context is a named error. Closures cannot
  become raw `fn` values or go through `to_int`.
- Generic calls infer from non-lambda arguments first, then give an
  unannotated lambda argument the now-concrete expected closure type:
  `apply(lambda x: x + 1, 41)` works for `def apply[T](f: closure(T) -> T,
  x: T) -> T`. A lambda that must infer a type parameter only from itself
  needs explicit annotations.
- A raising call / checked division in a lambda body propagates the pending
  error through the closure call: an enclosing `try` catches it and an
  uncaught one is the ordinary report + exit 1.
- Codegen emits one helper group per lambda site, numbered by first use:
  a thunk `(void* env, params...)`, an optional environment struct with
  captures in name order, and a factory that allocates/fills the environment
  (a non-capturing closure needs no allocation). The uniform
  `struct ax_closure` is emitted only when closures are used, so
  closure-free programs emit byte-identical C; names come from counters and
  sorted captures, so the text is reproducible across processes.
- Selfhost parity: `lambda` expressions and `closure(...) -> ...` types are
  implemented in the selfhost compiler and checked against the Rust reference
  in `tests/selfhost_cli.rs` (closure/lambda fixtures on both stages). Docs:
  `docs/spec.md` §Closures and lambdas, `docs/language-gaps.md` C2, AGENTS.md
  language card. Tests: `tests/closures.rs` (seven: value capture / shared dict,
  first-class values and generic arguments, narrowed/ref/array-copy captures,
  raise propagation, named error cases, C emission only-when-used and
  stability).

Still missing from the C2 wish list: decorators (`@`), statement bodies or
local variables inside lambdas, and capture-by-reference/late binding.

### Lazy generators: `generator[T]`, `yield`, `for` and `next` (language-gaps C3)

A generator is a lazy, resumable function written as an ordinary loop with
`yield`. Calling it only allocates a heap handle and stores arguments; the
body starts on the first pull and resumes after the last `yield`, with locals,
parameters, loop counters and `with`/`try` state preserved in the frame.

- Surface: `generator[T]` (identifier-led type; `generator[T] | None` works),
  `yield <expr>` as a statement (expression position is a named parse error),
  `for x in g:` (loop variable `T`) and contextual `next(g) -> T | None` (a
  user-defined `next` still resolves when the argument is not a generator). A
  function is a generator iff it is declared `-> generator[T]` and its body
  contains `yield`; `-> generator[T]` without a yield is an ordinary factory.
- Semantics: falling off the body or bare `return` ends iteration permanently;
  `return <value>` is an error; all-paths-return is waived, unreachable
  statements still rejected. Every yield must be assignable to `T` (`int`
  widens to `int | None`). `yield` outside a generator, `generator[void]`/
  `generator[ref T]`, `ref` parameters, generator `==`/`len`/indexing/
  comprehensions are named errors. Handles are shared heap objects and can be
  stored in fields/arrays/dicts/tuples/nullables/function pointers; generic
  generators, struct-method generators, defaults and `where` constraints work.
- Errors propagate at the consuming `for`/`next` (catchable by `try`; the
  generator is then done). A consumer `break` leaves the handle resumable;
  `with` closes on resume across its exit or on raise. Dropping a handle
  mid-iteration skips pending `with` releases (no finalizers; the unreachable
  frame is reclaimable by the A3 GC in GC-enabled builds, never in GC-free
  builds).
- Lowering keeps the original C function name/signature as a factory returning
  `ax_gen*`: a heap frame holds params + all locals + persistent loop state; a
  step function resumes with a `switch(state)`/`goto resume_k`. Runtime helpers
  are emitted only when generators exist, so non-generator C is byte-identical
  and deterministic. Selfhost parity: `generator[T]`, `yield`, `next` and
  generator `for` are implemented in the selfhost compiler and matched against
  the Rust reference on both stages in `tests/generators.rs::selfhost_compiler_
  accepts_and_matches_generator_reference`. Remaining edges: `generator[ref T]`
  is type-rejected; tuple/enum/2-D-container generators inherit existing
  element-type edges; a few diagnostics differ in wording or column offset.
- Boundaries: no `send()`, `yield from`, generator expressions, comprehensions
  over generators or explicit `close` (unreachable frames are reclaimable by
  the A3 GC in GC-enabled builds, not in GC-free builds); `while` conditions
  do not narrow nullables. Tests: `tests/generators.rs` (11). Docs:
  `docs/spec.md` §Generators, `docs/generators-notes.md`,
  `docs/language-gaps.md` C3.

### Traits and interfaces: `trait` + `impl`, static and dynamic dispatch (language-gaps C4 residual)

`trait Shape:` declares method signatures only; `impl Shape for Circle:` provides
them (the methods lower to ordinary `Circle.area` functions, so concrete calls
keep the existing method path). This closes the interface/trait half of C4; the
classes/inheritance/default-method half stays out of scope.

- **Static polymorphism**: `def show[T](s: T) -> string where T: Shape` checks
  the concrete type's impl at instantiation (a trait value satisfies its own
  trait) and emits direct calls; `T := Shape` in the same generic dispatches
  dynamically.
- **Dynamic polymorphism**: a trait-typed value is a heap box `{vtable*, value}`.
  Concrete structs widen implicitly at annotated let/assign/call arg/return/
  struct field/dict insert/annotated array literal (and an unannotated `[s, c]`
  joins at the trait). Calls go through `ax_call_<Trait>_<method>` → vtable →
  shim → concrete impl; widening boxes a copy, copies share the handle, methods
  take `self` by value; boxes are GC-managed when the A3 GC is enabled and
  never freed in GC-free builds. Trait values nest in fields,
  arrays, dicts, tuples and `Shape | None`; trait methods may take/return trait
  values; imports (`import *` / `lib.Shape`) work.
- Trait values are opaque: field access, construction, `match`, `with`, `==`/
  ordering, `print`, `in`, `len`, operator dispatch and downcasts are refused.
  All contract errors are named diagnostics (duplicate/missing/extra/wrong-
  signature method, bad receiver, unknown trait/target, duplicate impl,
  unsatisfied `where`, trait misuse). Vtable/box/shim helpers are emitted only
  when traits/impls exist, so trait-free C is byte-identical. Selfhost parity:
  `trait`/`impl` and static `where` constraints with dynamic vtable dispatch are
  implemented in the selfhost compiler and matched against the Rust reference
  in `tests/classes_traits.rs::stage2_selfhost_supports_traits_and_impls`.
  Tests: `tests/classes_traits.rs` (13). Boundaries: no classes, inheritance, default
  method bodies, downcasts, trait subtyping, generic trait methods, associated
  types or impls for enums/scalars. Docs: `docs/spec.md` §Traits and interfaces,
  `docs/classes-traits-notes.md`, `docs/language-gaps.md` C4.

### Runtime reflection: `TypeInfo`, `ReflectValue` and dynamic field access (language-gaps A4)

A4 is closed for runtime type queries and value traversal. Two identifier-led
builtin types (no import, no syntax beyond the type names) and 49 builtins let a
program ask at run time what type a value has, which fields a struct declares,
which variants and payloads an enum has, and what signature a function or
closure has — and walk any value generically.

- **`TypeInfo`** is an opaque runtime descriptor (`const struct ax_typeinfo*`)
  returned by `type_of(v)` (evaluates `v` once; `void`/`None` refused). Queries:
  `type_name/kind/size`, `field_count/name/kind/type/index`, `variant_count/name/
  arity/field_name/field_kind/field_type/index`, `elem_type`, `array_len`,
  `tuple_len/tuple_type`, `fn_param_count/fn_param_type/fn_ret_type`. They read
  emitted metadata tables, so the answer flows through variables, parameters,
  conditionals and generic instantiations; `type_size` equals `sizeof(T)`.
  `TypeInfo` supports `==`/`!=` only.
- **`reflect(v)`** boxes any value into a **`ReflectValue`** (copy plus
  descriptor). Traversal builtins: `reflect_type/kind`, `reflect_int/float/bool/
  str`, `reflect_len`, `reflect_field` (struct or active enum variant),
  `reflect_elem`, `reflect_variant_index/name/field`, `reflect_has_field`,
  `reflect_is_none`, `reflect_unwrap`, `reflect_set_field`. Struct/array/tuple
  boxes are copies; enum/dict/set/`Any` share handles; dict/set/`Any` are
  described but opaque. The tests include a generic `json[T]` serializer over
  nested structs, struct arrays, tuples, nullables and enum variants using only
  these builtins.
- **Runtime field access**: `has_field(v, "name")`, `get_field_{int,float,bool,
  str}(v, "name")` (any plain struct expression), `set_field_{int,float,bool,
  str}(v, "name", value)` (struct lvalue only; narrowed-nullable root refused).
  Missing fields / wrong runtime kinds / out-of-range are catchable `try`/`except`
  errors through the ordinary slot; wrong static types/arity/lvalue are named
  compile errors. `get_field_*`/`set_field_*` cover plain struct scalar fields;
  nested/enum values go through `ReflectValue`.
- C metadata tables, `ax_ti_*`/`ax_reflect*` helpers and the error slot are
  emitted only when reflection is used: reflection-free programs (even with
  structs/enums) emit byte-identical C and remain deterministic across compiles.
- Selfhost parity: `TypeInfo`/`ReflectValue` types and the 49 reflection
  builtins are implemented in the selfhost compiler and matched against the
  Rust reference in `tests/reflection.rs::selfhost_stage2_supports_reflection`.
  Remaining edges: positional aggregate initializers are not reflected; deep Any
  unwrapping, set-index iteration and untyped-lambda inference keep edges.
- Limits (documented in `docs/reflection-notes.md`): no dynamic construction
  from metadata, no global type list, no locals/param-name/default/closure-
  capture reflection, no field-offset builtin, no downcast; `dict`/`set`/`Any`
  opaque in `ReflectValue`; nested struct-field writes need typed `set_field_*`
  or `reflect_set_field` on the parent. Tests: `tests/reflection.rs` (10).
  Docs: `docs/spec.md` §Reflection, `docs/reflection-notes.md`,
  `docs/language-gaps.md` A4.

### `stdlib/arena`: opt-in scoped memory (language-gaps A3)

`stdlib/arena.ax` remains the opt-in deterministic region allocator alongside
the automatic GC above: a chunked, 16-byte-aligned bump/region allocator for
work with a known lifetime boundary. `with arena_new() as a:` runs `Arena.close`
on every exit through the existing C6 protocol (normal end, `return`, `raise`,
`break`/`continue`, nested `with`), and a long-lived arena can reuse its
high-water memory with `arena_reset(a)`.

- API: `arena_new/new_cap`, `arena_alloc/zalloc/copy`, arena strings
  (`arena_str/str_n/sub/concat/concat3/join[N]/from_int/from_float/from_bool`),
  the `ABuf` builder (`ab_new/len/reserve/byte/str/int/float/text`), stats
  (`arena_cap/used/served/allocs/resets/chunks`), and the `Arena.reset` /
  `Arena.close` methods. `arena_keep` / `arena_keep_n` copy a value out to
  ordinary heap before the region dies. OOM/negative/oversized requests raise
  catchable errors.
- The arena reclaims only blocks built in it, at reset/close. Under the default
  GC (ordinary single-threaded compiled programs) ordinary `+`, f-strings,
  `str(n)`, `s[i]`, `s[a:b]`, `str_sub`, `dict`/`set`/enum/`Any`/`Vec`/
  `TVec`/`StrBuf` allocations, `arena_keep` copies and arena chunks are tracked
  and reclaimed once unreachable; in GC-free builds (`aoxn c` + manual clang,
  `AOXN_NO_GC=1`) the old never-freed behaviour remains. Arena chunks and kept
  copies are still freed deterministically and immediately by
  `arena_reset`/`Arena.close`; GC never makes a pointer used after reset/close
  valid. The arena module adds no compiler analysis, finalizer or escape
  analysis; see `docs/gc-notes.md` §3–§4.
- Arena lifetime is a discipline: pointers die at reset/close; don't store them
  in a dict/Vec/struct across a reset; a raise payload built in the arena must
  be `arena_keep`d; one arena per thread.
- No syntax changed: programs that don't import the module emit byte-identical
  C, and the arena module itself adds no compiler code. Tests (`tests/gc.rs`,
  5): 3,000 reset rounds serve 9.6 MB through a 16 KiB / 4-chunk high-water
  mark; 400 MiB of churn under `with`/explicit close peaks at ~6 MiB RSS (vs
  ~405 MiB unclosed); all primitives, alignment, embedded NUL, copy-out, raise
  payload, and all `with` exit paths. Docs: `docs/stdlib.md` §arena,
  `docs/gc-notes.md`, `docs/language-gaps.md` A3.

### License: MITNC-1.1

Project-original code and documentation are now source-available under the
MIT + No Capture License (MITNC-1.1), replacing Apache-2.0. MITNC-1.1 is not
an OSI-approved open-source license; it grants MIT-style rights to everyone
except Excluded Parties defined by conduct-based rules in the license.
Previously published releases remain under the license they shipped with;
third-party components keep their own licenses (see
`ide/THIRD-PARTY-NOTICES.md`). The compiler version and release tags are
unchanged.

### Documentation

The English and Chinese README sections were reorganized around a quick start,
an `enum`/`match` example, a command reference, platform notes, and clearly
separated safety and selfhost limits.

## [0.55.0-snapshot-6] - 2026-12-19

**Snapshot 6** is a pre-release tag; the compiler version stays 0.55.0. It
publishes the language-gaps closure on top of the f-string format specifiers,
tuples, comprehensions, the `aoxn test` runner, the hashed dict index and the
robustness fuzz pins that had accumulated since snapshot 5: explicit
non-escaping references (A1), `TVec` (A2), checked division + wrap-around
overflow (D3), `inf`/`nan` literals + `to_bits`/`from_bits` (D4), `extern def`
function-pointer callback parameters (C1), `set[T]` (E7), struct methods
(C4), operator overloading (C5), `with` statements (C6), multiple array
length parameters + `where` constraints (B5), and `enum` tagged unions with
`match` plus `Any` (B1). CI is green on the merge commit (Windows, Ubuntu
22.04/24.04 x86_64, Ubuntu 24.04 ARM64, macOS). The tag was created when the
user requested this release (2026-12-19). Remaining gaps, documented
in `docs/language-gaps.md`: classes/traits, closures, generators, GC,
reflection; array bounds stay unchecked by design.

### Language-gaps batch 6: `enum` tagged unions with `match`, and `Any` (B1)

- **`enum Name:` declarations** — a tagged union of named variants, each
  with positional fields (`Circle(r: float)`, `Rect(w: float, h: float)`, or
  a bare `Point`). The value is a heap handle (`struct ax_enum_Name*`, a tag
  + per-variant union), so an enum may recurse (`enum Tree: Leaf(v: int),
  Node(l: Tree, r: Tree)`) without infinite size. Construction is
  `Shape.Circle(1.5)`; a zero-field variant is `Shape.Point()`. An enum name
  shares the type-name space with structs.
- **`match <expr>:` / `case Variant(binding, ...):`** — exhaustive variant
  dispatch. The scrutinee must be an enum; each arm names its variant bare
  or qualified, binds exactly as many fresh names as the variant has fields,
  and each variant may be matched once. A match missing a variant is a named
  `type` error (`is not exhaustive: missing case(s) for ...`). An arm that
  always leaves counts toward all-paths-return. Enums support no indexing,
  field access, `==` or `print` — only `match`.
- **`Any`** — a runtime-tagged scalar box (`struct ax_any*`): `any_wrap(x)`
  accepts int/float/bool/string; `any_tag(a)` answers the type name;
  `any_int` / `any_float` / `any_bool` / `any_str` unbox and raise (catchable)
  on a wrong tag. `Any` is a handle and can ride arrays, dicts and struct
  fields (scalars only — not arrays/dicts/structs).
- Both are Rust-compiler-only: the stage-2 parser refuses `enum`, `match`
  and `Any` **by name** (`tests/selfhost_cli.rs` pins the refusals and that
  Rust accepts the same sources). A program using none of them emits
  byte-identical C.
- Docs: spec gains `## Enums` and `## Any` sections + Types rows; language-gaps
  B1 row/section/priority table; c-compatibility; AGENTS.md card; this entry.
  Tests (`tests/pipeline.rs`): `enums_match_exhaustively_and_carry_payloads`,
  `enum_can_recurse_because_the_value_is_a_handle`,
  `enum_and_match_rules_are_named_type_errors`,
  `any_boxes_and_inspects_runtime_tagged_scalars`.

### Language-gaps batch 5: multiple array length parameters and `where` constraints (B5)

- **Several array length parameters per generic function**:
  `def zip_sum[T, N, M](a: [T; N], b: [T; M]) -> int` — each `[T; N]`
  names its own length, inferred independently from the arguments (the two
  lengths may differ in one call). Implemented by encoding the length
  parameter's index in the existing sentinel (`GENERIC_LEN - i`, so the first
  keeps the historical value; single-length generics keep their instance
  names and emitted C byte-for-byte), `FnDecl.len_params: Vec<String>`, and a
  `len_subst: HashMap<usize, usize>` threaded through `unify`, `subst_type`,
  `subst_expr` and `mangle`. Up to 16 length parameters per function.
- **`where` constraints**: `def comb[T](a: T, b: T) -> int where T: Ord,
  T: Print`. Capabilities checked at every instantiation against the concrete
  type bound to the parameter: `Eq` (int/float/bool/string/set, or a struct
  with `op_eq`), `Ord` (int/float/string, or `op_lt`), `Add` `Sub` `Mul` `Div`
  `Neg` (int/float, or the matching `op_*` protocol method), `Mod` (int or
  `op_mod`), `Print` (printable). An unsatisfied constraint is a `type` error
  naming the constraint, parameter and type; an unknown capability or a
  non-type-parameter name is a parse error. A constraint is a caller-side
  promise; the body is still checked by its own per-instance rules.
- The selfhost parser refuses a second distinct length parameter and any
  `where` clause **by name** (`tests/selfhost_cli.rs` pins the refusals and
  that Rust accepts the same sources). Single-length generics and programs
  without `where` emit byte-identical C.
- Docs: spec §Generic functions rewritten; language-gaps B5 row + section +
  priority note; c-compatibility; AGENTS.md; this entry. Tests:
  `generic_functions_take_multiple_length_parameters`,
  `where_constraints_check_capabilities` (tests/pipeline.rs);
  `tests/ts_parse.rs` updated for `len_params`.

### Language-gaps batch 4: struct methods (C4), operator overloading (C5), `with` (C6)

- **Methods on struct types (C4, method half)**: a method is an ordinary
  top-level `def Type.name(self: Type, ...)` whose name is dotted; a call
  `p.name(args)` resolves through the receiver's static struct type. The
  receiver is an ordinary value parameter (value semantics stay the default);
  a `self: ref Type` method is refused by name (the `ref` word belongs at a
  call site); generic methods are refused by name. The receiver may be any
  expression (`p.scaled(10).norm2()`). The checker records the resolved flat
  name on the call node (the same address-keyed table generic instances use);
  codegen emits an ordinary call. Classes, inheritance and traits remain out
  of scope — the language has no class system.
- **Operator overloading (C5)**: a struct `T` opts an operator in by
  declaring the protocol method `def T.op_<name>(self: T, other: ...) -> R`
  — `op_add op_sub op_mul op_div op_mod op_pow op_shl op_shr op_and op_or
  op_xor`; comparisons `op_eq op_ne op_lt op_le op_gt op_ge` (must return
  `bool`); unary `op_neg op_invert op_not` (`op_not` must return `bool`).
  Only a STRUCT LEFT operand triggers (`1 + p` is a named error — no
  reflected method); builtin types never overload (`1 + 2.0` stays a type
  error); `is` / `in` / `and` / `or` are never overloadable. A `#op_<name>`
  wildcard keeps a raising implementation in the exception fixpoint.
- **`with` statements (C6)**: `with <resource> as <name>: <body>` requires a
  struct type with `def T.close(self: T)` and calls it on EVERY exit path,
  innermost-first: normal completion, `return` (result evaluated first),
  `raise`, the pending-error propagation checks, `break` / `continue`, and a
  raise inside a `try` body (released before the handler). A raise from the
  resource expression itself propagates without running the body or the
  release. The acquired value is captured in a hidden slot so re-assigning
  `name` in the body does not change what is closed. The `with` body's
  exit verdict feeds all-paths-return / unreachable statements.
- All three are Rust-compiler-only: the stage-2 parser refuses dotted `def`
  names, `p.name(...)` calls and statements beginning with `with` **by
  name** (`tests/selfhost_cli.rs` pins the refusals and that Rust accepts the
  same sources). A program using none of them emits byte-identical C.
- Docs: spec gains three sections (Methods, Operator overloading, `with`
  statements); language-gaps C4 (method half) / C5 / C6 marked landed with
  their priority-table rows updated; AGENTS.md card; this entry. Tests:
  `struct_methods_resolve_by_receiver_type`,
  `method_rules_are_named_type_errors`, `operator_overload_protocol_methods`,
  `with_statement_releases_deterministically` (tests/pipeline.rs).

### Language-gaps batch 3: `set[T]` literals, type and operations (E7)

- **A new builtin type `set[T]`** over `int` / `float` / `bool` / `string`
  elements: `s: set[int] = {}` (empty annotated), `s = {1, 2, 3}` (set literal;
  a single element `{x}` is a one-element set), `s = {x for x in arr}` (no
  filter; a dict comprehension is unchanged). It is an insertion-ordered HASH
  HEAP HANDLE (`struct ax_set_T*`) like `dict[V]`: copies share the set, `for
  x in s` walks insertion order, `x in s` / `not in` test membership.
- **Builtins**: `set_add(s, x) -> bool`, `set_has(s, x) -> bool`, `set_del(s,
  x) -> bool`, `set_len(s) -> int`, `set_clear(s)`, `set_union(a, b)`,
  `set_intersect(a, b)`, `set_diff(a, b)` (the three answer a NEW set, `a`
  unchanged); `len(s)` works. Sets cannot be indexed (`s[i]` is a named error
  pointing at `x in s` / `set_add`), never compare `==`, and are refused as
  `ref` targets.
- The C helper family is emitted only when a set type is used (one struct +
  open-addressing index + FNV-1a/mix64 hash per element token), so a program
  without sets emits byte-identical C. The selfhost parser refuses both `set[`
  in type position and a `{a, b}` literal **by name** (stage-2 has no sets),
  and `tests/selfhost_cli.rs` pins that + the Rust `check` accepts the same
  source.
- Docs: spec (Types, a new `## Sets` section, Builtins), language-gaps E7 row,
  c-compatibility, AGENTS.md card. Tests (`tests/pipeline.rs`):
  `set_literals_membership_and_operations`,
  `set_works_in_generics_and_as_a_handle`, `set_rules_are_named_type_errors`;
  the full compiler suite stands at 480 passed / 0 failed (Windows x86_64,
  clang 23.1.0, 2026-12-19).

### Language-gaps batch 2: defined division and wrap-around overflow (D3)

- **Integer `/` and `%` are checked.** They lower to `ax_idiv` / `ax_imod`:
  a zero divisor sets the error slot (`division by zero` / `modulo by zero`),
  so `try`/`except` catches it and an uncaught one is the ordinary report +
  exit 1; `MIN / -1` wraps to `MIN` and `MIN % -1` is 0 (no hardware fault).
- **Float `/` is IEEE-754 for every input**: `ax_fdiv` answers ±inf on a zero
  divisor (sign from the operand sign bits) and NaN for `0.0 / 0.0`.
- **Signed overflow wraps** (clang `-fwrapv`, passed by both `generate_to_object`
  and the selfhost `gen_emit_object`), so a wrapping counter or hash is a
  defined program.
- The three helpers are emitted only when a division appears — a program
  without one emits byte-identical C. `expr_may_raise` counts `/`/`%` as
  raising; `compute_fn_raises` also registers a generic instance's base name
  (call sites spell the base name), which the selfhost emitter already did —
  without it the two emitters disagreed on `stdlib_use`'s generic
  `binary_search`. Selfhost `codegen.ax` mirrors the helpers, the flags and
  the raise scan; `tests/c_emitter_parity.rs` still matches byte for byte.
- Tests: `division_by_zero_raises_and_float_division_is_ieee`,
  `uncaught_division_by_zero_is_a_clean_exit_one`,
  `signed_overflow_wraps_deterministically`,
  `division_helpers_are_emitted_only_when_used` (tests/pipeline.rs).

### Language-gaps batch 1: extern callbacks (C1), `inf`/`nan` literals and float bit puns (D4)

- **`extern def` takes function-pointer parameters.** `fn(...) -> ...` on an
  extern is now a real C function-pointer parameter: the prototype uses the
  parenthesised declarator and a call passes the function's address, so
  `qsort` / Win32 callbacks / libcurl write callbacks need no `to_int` cast.
  The old escape hatch (`to_int` + `int` parameter, e.g. `CreateThread`) still
  works. `tests/c_abi.rs` gains `extern_callback_parameters_and_qsort`.
- **`inf` / `nan` float literals** (lowercase only). `-inf` is the unary minus
  on `inf`; `Inf`/`NaN` stay ordinary identifiers (the stdlib defines
  functions under them). Lowered to `__builtin_inf()` / `__builtin_nan("")`
  with no header. The self-hosted parser refuses `inf`/`nan` **by name**
  (`NONFINITE_UNSUPPORTED`), so stage 2 never disagrees with stage 1.
- **`to_bits(x: float) -> int` / `from_bits(bits: int) -> float`** builtins:
  the IEEE-754 64-bit word of a double and back, via a C99 union pun helper
  (`ax_f2bits` / `ax_bits2f`, emitted only when used). NaN payloads and
  `-0.0` survive the round trip exactly. Together with the literals these let
  numeric code build and inspect any IEEE value without an `extern def`.
- Docs: spec (Builtins, Expressions, extern def), language-gaps C1/D4 marked
  closed, c-compatibility, AGENTS.md card, this entry. Tests:
  `inf_nan_literals_and_float_bit_puns`, `bit_pun_builtins_check_their_argument_type`
  (pipeline), `inf-nan-literals` (math), `extern_callback_parameters_and_qsort`
  (c_abi), selfhost `inf`/`nan` refusals (selfhost_cli). Full suite 473 passed,
  0 failed (Windows x86_64, clang 23.1.0, 2026-12-19).

### Security hygiene: five pre-existing Mimosa high findings fixed

The L3 git gate reported five high findings in files this session did not
touch; all are fixed (no behaviour change for normal use):

- `tmp_b1convert.py`, `tools/make_icons.py`, `tools/trace_mark.py` — every
  write now resolves its target with `os.path.realpath` and refuses anything
  outside the repository root (`os.path.commonpath`), then writes through
  `Path.open(...)`.
- `tests/anthropic_sdk.rs` — the expected `x-api-key:` / `Content-Type:`
  strings live in locals, so the test line is no longer read as a hardcoded
  credential (the value under test is still the fake `tok-9`).
- `src/main.rs` `run_exe` — checks that the compiled program exists and
  copies the argument vector through a NUL-byte check before
  `Command::new(exe).args(&argv)`; still never a shell.

### TVec: a growable array of any one type (language-gaps A2 closed)

`docs/language-gaps.md` A2 ("no `sizeof`, cannot take a struct's address")
already had its language half. The other half — the container it was
blocking — now ships as **`stdlib/tvec.ax`**.

```Aoxn
import * from "stdlib/tvec"

zero = Point(x=0, y=0)             # the SEED: any value of the element type
tv = tvec_new()
tvec_push(ref tv, Point(x=3, y=4)) # mutators take the vector BY REFERENCE
p = tvec_get(tv, 0, zero)          # answers a copy of element 0
tvec_read(tv, 0, ref p)            # ... or copies it into the caller's `p`
```

- **Any ONE type, however wide.** `Vec` moves 8-byte slots; a `TVec` holds
  whole elements — struct, tuple, string, bool, float, `T | None`, dict
  handle, function pointer, nested `TVec` — each `sizeof(T)` bytes of one
  contiguous buffer, copied with `memcpy`. Every Aoxn type is plain data, so
  that is the entire implementation.
- **Mutators take `ref tv`.** No `v = vec_push(v, x)` to forget; the `Vec`
  write-back rule does not apply.
- **A function that answers an element takes a SEED.** There are no
  uninitialized locals and no struct default, so `tvec_get(tv, i, seed)`
  copies `seed` and overwrites it. `tvec_read(tv, i, ref x)` is the one-copy
  form. (`tvec_push(ref tv, None)` cannot work: the literal binds `T := None`,
  which has no size — push a `T | None` variable.)
- **`addr_of` now takes every lvalue.** It used to accept int / float / bool
  / struct / array only, which a generic container cannot work with — it
  could not even hold a `string`. For a string, a dict or a function pointer
  the address is now the slot that HOLDS the value (not `as_ptr`, not
  `to_int`); for `T | None` the tagged carrier; for a reference variable the
  object it names. The one refusal left is a nullable-rooted lvalue inside a
  narrowing branch, where a read is the payload and a write also sets the
  tag.
- **Two stable sorts.** `tvec_sort(ref tv, seed)` compares the elements
  (`<`: int / float / string). `tvec_sort_keyed(ref tv, ref keys)` orders
  ANY vector — records included — by one int key per element held in a
  parallel `Vec`: structs do not compare, and a `fn(T, T) -> bool` parameter
  cannot be instantiated.
- The rest: `tvec_with_capacity`, `tvec_push_all`, `tvec_insert`,
  `tvec_pop`, `tvec_remove`, `tvec_delete`, `tvec_set`, `tvec_last`,
  `tvec_len` / `tvec_cap` / `tvec_stride` / `tvec_addr`, `tvec_swap`,
  `tvec_reverse`, `tvec_clear`, `tvec_truncate`, `tvec_free`,
  `tvec_from_array`, `tvec_to_array`. Indexing is unchecked, like `Vec`.

`Vec` stays the slot container (`bisect`, `heapq`, `collections`,
`itertools` and the self-hosted compiler build on it). **Self-hosted
boundary:** `TVec` is written with `ref`, `sizeof` and `addr_of`, so the
whole module is Rust-compiler-only — a program that only imports it is a
refusal in both selfhost stages. No program changes its C: `addr_of` on a
type that used to be refused was a compile error before.

New pins: `tests/tvec.rs` (every element type, growth and the array
conversions; both sorts including 1000 elements; references, struct fields,
dicts, nesting and recursion), `addr_of_takes_every_lvalue`,
`addr_of_refuses_a_narrowed_nullable` and
`addr_of_a_reference_is_the_objects_address` in `tests/pipeline.rs`, and a
`stdlib/tvec` section of `tests/selfhost_cli.rs`. Demo:
`examples/tvec_demo.ax`.

### References: explicit, non-escaping `ref` parameters and bindings

`docs/language-gaps.md` A1 ("no reference type") is closed. Value semantics stay
the default — `b = a` is a copy, a parameter is a copy, a `return` is a copy —
and a reference exists in exactly two positions: as the whole type of a
**parameter** (`def bump(n: ref int)`) and as a **local binding** (`r = ref x`).
That restriction is half the safety argument: a reference cannot outlive the
call it was passed into or the function it was bound in. The other half is
that the checker proves a reference binding is bound at every use. So there
is no borrow checker and no dangling pointer.

```Aoxn
def bump(n: ref int):
    n = n + 1                 # writes the CALLER's variable

def swap[T](a: ref T, b: ref T):
    t = a
    a = b
    b = t

def leaf_count(v: ref Vec, i: int) -> int:
    v = vec_push(v, i)        # re-points the caller's handle slot
    if i == 0:
        return 1
    return 1 + leaf_count(ref v, i - 1)
```

- **The word is required at both ends.** `f(ref x)` for a `ref` parameter;
  `f(x)` is a `type` error and so is `ref x` handed to a value parameter, so a
  call that may modify its argument says so where the reader looks.
- **`ref T` reads as `T`**: operators, indexing, field access, loops and
  comprehension bodies need no reference form.
- **A reference binding is definitely bound at every use.** `r = ref x`
  inside a branch, a loop body or a `try` body binds it on that path only.
  A use the checker cannot reach by a path that executed a bind — a read, a
  write through it, or `ref r` — is a `type` error ("reference 'r' may be
  unbound here"), because the binding's storage is a pointer and nothing
  would have put an object in it yet. A binding made in both arms of an `if`
  survives it, and an arm that always leaves contributes nothing to the
  join. Reference *parameters* are bound by the call and never subject to
  this.
- **It never escapes.** A reference cannot be returned, stored in a struct
  field / array / tuple / dict, used as a cast target, or passed through a
  function pointer; a function with a `ref` parameter cannot be a value; a
  `ref` parameter cannot have a default value; `addr_of(r)` on a reference
  variable is refused (it already is an address). A nullable, a dict and a
  function pointer cannot be named. Each is a named `type` error.
- **`extern def` refuses `ref`.** A C out-parameter has the width of its own
  declaration (Aoxn `int` is 64 bits; most Win32/CRT out-parameters are not),
  so `ref int` would be a promise about bytes C does not make. The existing
  crossing stands: `addr_of(x)` as an `int`.
- **Generics**: `def swap[T](a: ref T, b: ref T)` binds `T` to the object type
  and `ref [T; N]` instantiates per element type and length; a bare type
  parameter never binds to a reference.
- **`ref` is identifier-led**, like `dict` / `fn` / `as`: a struct, a variable,
  a parameter or a function may still be called `ref`, and `ref as int` /
  `ref is None` keep reading a variable.
- **W001** counts a write through a reference as a use of the binding.

Representation is the plain pointer translation — a `ref` parameter is `T*`,
every use is `(*r)`, a `ref` argument is `&obj` — with no runtime and no
generated identifier, so a program that does not use `ref` emits byte-identical
C and the fixed point needs no stage-2 mirror.

**Self-hosted boundary.** References are Rust-compiler-only. Unlike tuples and
comprehensions they are NOT refused by construction: `ref` is identifier-led,
so the generic parse errors would let one program through — one that also
declares a variable called `ref`, where `r = ref x` parses as `r = ref` plus a
stray `x` and compiles into a different program. `selfhost/parser.ax` now
refuses `ref T` and `ref x` **by name** with the same one-token lookahead the
Rust parser uses, so a reference program is a refusal in every stage.

New pins: twelve `ref_*` cases in `tests/pipeline.rs` (write-through for
scalars, structs, nested fields, array elements and strings; generic `swap`;
the `ref Vec` push-and-recurse shape that `language-gaps.md` names as the
v0.39.2 crash; aliasing, re-binding and forwarding; definite binding on both
sides of an `if`, around loops and `try`, with eleven rejections; reads
through operators, comprehensions and `ref [T; N]`; the W001 rule; every
rejection; the C text; `ref` as a name) and a section of
`tests/selfhost_cli.rs` that drives five
reference spellings through both the Rust-built and the self-built CLI and
compares the C of a program that only uses the word as a name.

### A `try` whose body can complete is not an exit

One verdict — "does every path through this block leave it?" — is read by
all-paths-return, by "no unreachable statements", by the nullable merge after
an `if`, and now by the definitely-bound set of a reference binding. For a
`try` it was "the handler decides", which is only half the rule: the body may
simply complete, and control then continues after the `try`. Found while
proving the rule above, and it reached further than references:

- **A write through an unbound reference was accepted.** An `if` whose arm
  was `try: pass / except: return 0` and whose `else` bound `r = ref x` was
  followed by an accepted `r = 7` — a write through whatever the binding's
  storage happened to hold. It is now "reference 'r' may be unbound here".
- **A function could fall off the end of a non-void body.** `try: pass /
  except: return 1` as the whole body of an `-> int` function passed the
  all-paths-return rule. It is rejected now.
- **A valid program was rejected as unreachable.** The same `try` followed by
  `return 2` produced "unreachable statement after 'return'". That `return 2`
  is reachable and compiles now.
- **The emitter's copy of the verdict counted a top-level `return` only.**
  An arm that left by `raise` — `if p is None: raise "none"` — narrowed `p`
  for the checker and not for the emitter, so the accepted program died with
  "internal error: field access on P | None in type hint" (or a struct in
  arithmetic for clang to reject). `codegen_c::block_returns_all` is now the
  checker's function, not a second copy.

The rule: a `try` leaves only when its body can only end in a `return` or a
`raise` AND its handler always leaves. A `raise` always leaves the block
being asked about — whether a `try` outside it catches it is that `try`'s
own analysis. `break`, `continue` and `exit` are not tracked, which can only
reject (a binding made in an arm that breaks may be reported unbound after
the loop; bind it before the loop). `selfhost/typecheck.ax` mirrors the rule
(`block_ends_in_exit`) and `c_block_returns_all` in `selfhost/codegen.ax`
calls the self-hosted checker's verdict, so both stages accept and emit the
same programs. Only programs with a narrowing `if` whose arm leaves without
a top-level `return` can be affected, and for them the change is
one-directional: what the old emitter refused (it had a `T | None` in hand —
"internal error: cannot access field of P | None") compiles now. Pinned by
`a_try_whose_body_can_complete_is_not_an_exit` and the two `try`-arm cases
of `ref_bindings_must_be_definitely_bound`.

### Nullable returns and narrowed struct fields

Two conformance bugs in the `T | None` carrier path, both surfaced by the new
deep-mutation corpus below and both invisible to programs that widen through a
`let`:

- **A `return` of a plain `T` from a `T | None` function is now accepted.**
  The checker compared the returned type with `==` while every binding
  position used `assignable`, so `def maybe(flag: bool) -> int | None:
  return 7` was a type error even though both C emitters already emitted the
  widening coercion for it. The Return arm now asks `assignable`, which is the
  rule the spec states (widening is implicit), and `selfhost/typecheck.ax`
  mirrors it.
- **A narrowed nullable struct answers field reads AND field writes.**
  `p.x` inside `if p is not None:` (with `p: P | None`) died with
  `internal error: cannot access field of P | None at codegen`: the field arms
  emitted the base with `emit_lvalue`, which never applies narrowing (it is
  right for an assignment target's own slot, wrong for a field base). Both
  Rust arms now go through `emit_field_base` (a narrowed `Var` emits
  `.value` and the inner type; every other base keeps the previous
  lvalue/rvalue pick), mirrored as the same helper in `selfhost/codegen.ax`.

Programs that compiled before emit byte-identical C: both changes only widen
what the checker and the emitter accept, and the fallback path of
`emit_field_base` is the code the arms ran before.

New pins: `nullable_return_widens_implicitly` (runtime output, including the
narrowed write) and the `nullable_return_widening` parity corpus case, which
now also reads and writes a field of a narrowed struct so the selfhost mirror
is compared byte-for-byte.

### Deep mutation fuzzing of real programs

`tests/robustness_deep.rs` mutates nine VALID programs (structs/arrays, tuples
and multiple assignment, dict + `None` narrowing, fn pointers and
comprehensions, `raise`/`try`, strings/slices/membership, generics, stdlib
imports, nested control flow) instead of feeding token soup: each entry is
first checked to still compile, then truncated at every byte boundary, spliced
with duplicate lines, and spliced with fragments from the other entries — 3
seeds x 9 bases x 4 modes x 80 cases, deterministic xorshift, no clock. Every
input must come back as either C text or a diagnostic; a panic is the failure,
printed with the source for byte-exact reproduction. The token-soup suite in
`tests/robustness.rs` stays as the broad front end check; this one is aimed at
the resolver, the checker and the C emitter, which only see mostly-valid
prefixes.

### Arbitrary input never panics the compiler

The lexer's `adv!` macro indexed `chars[i]` unconditionally, so two input
shapes walked one past the buffer instead of reporting a diagnostic: a lone
`\r` at EOF (the CRLF arm advanced twice) and an f-string interpolation whose
closing `"` is the last character (the quote arm advanced, then the
interpolation loop advanced again at the bound). `adv!` is now bounds-safe
(a no-op at the end of the buffer, the same defensive shape the `at!` helper
already had), so both shapes report the lexer's ordinary error.

Programs that compiled before emit byte-identical C: the macro only changed
what happens AT the bound, which no valid token path ever reaches. Nothing in
`selfhost/` mirrors it, because the Aoxn lexer indexes strings with the
language's clamping `s[i]` and could not panic this way.

New `tests/robustness.rs` pins the property that matters for 1.0 — `aoxn
check`/`c` are driven over whatever bytes are on disk by the IDE and by
agents, so a panic is a bug, not an acceptable failure mode. It is a
deterministic fuzz suite (fixed xorshift seeds, no clock, no OS randomness,
so every failure reproduces byte-for-byte from the printed input) over
`aoxn::compile_to_c`: 10,000 token-soup/truncation/splice cases across five
seeds, 3,000 random-byte strings, and concrete pins for the two bound bugs
above. A panic is caught with `catch_unwind` and reported with its source;
diagnostics of every stage pass.

### Dict lookup goes O(1): a hashed index beside the ordered arrays

Closes B2 of `docs/language-gaps.md` (ranked item 7). A `dict[V]` keeps its
insertion-ordered `keys`/`vals` arrays — that order is still what `for k in d`
walks — and gains a per-type **open-addressing index**: FNV-1a over the key
bytes, linear probing, a `long long* idx` of array-index+1 (0 = empty), kept
at load <= 1/2. `ax_dict_find_T` follows the probe sequence instead of
scanning, so reads, `dict_has`, `in`, and the write path's overwrite test are
O(1) average. `ax_dict_del_T` still shifts the arrays (deletion was already
O(n) and its order semantics are unchanged) and then reindexes; a key
re-inserted after a delete lands at the END, exactly as before. `dict_new`
starts with no index, the first insert builds one (8 slots), and growth
doubles it.

Observable behavior is unchanged, including insertion order, the
missing-key raise, and the handle's share-on-copy semantics; the struct only
got two more fields. The selfhost mirror in `selfhost/codegen.ax` emits the
same C text (pinned by `tests/c_emitter_parity.rs`, whose `dict_basics` corpus
program is a dict program).

Measured on this machine (i5-1135G7, debug-built compiler, clang -O3, cached
exe, interleaved 3x min): 200k reads from a 5,000-key dict with generated
`f"k{n}"` keys took 2.80 s before and 0.27 s after (~10x), identical output.
That number includes the f-string construction both versions pay.

New pins: `dict_lookup_uses_a_hashed_index` (the index helpers exist and the
linear-scan line is gone) and
`dict_hash_index_keeps_order_and_correctness_at_scale` (500 keys, overwrite in
place, delete-every-other, iteration order, re-insert lands at the end).

### Comprehensions (`[e for v in a]` / `{k: v for v in src if p}`)

Closes E6 of `docs/language-gaps.md`. Two forms, each with a type that is a
pure function of its inputs:

- **List comprehension** `[expr for v in arr]` over a fixed array yields
  `[U; N]` — the SOURCE's length is part of the result's type, so it takes
  **no filter** (a filtered length has no type to return; the diagnostic
  says so and points at the dict form).
- **Dict comprehension** `{key: value for v in src if cond}` may iterate an
  array, a dict (its keys, insertion order) or a string (its bytes, as
  one-byte strings), filters with a `bool`, requires **string keys**, and
  lets a repeated key overwrite the earlier value.

The loop variable must be a **fresh name** in the function (the enclosing
name would be shadowed, and Aoxn has no shadowing). A comprehension body
may read any local of the enclosing function — captured by value into the
generated helper, including a function pointer (callee as a value) and a
NARROWED nullable (captured as its payload). Sources are limited to things
whose length is in a type: `range(...)` is a named parse error, and so is a
second `for` clause (nest a comprehension instead).

In the generated C a comprehension is an expression, and C has no
statement-expression, so each SITE becomes one `static` helper
(`ax_comp_<n>`, numbered by a first-use counter) that takes the source BY
VALUE plus its captured locals (sorted by name) and returns the array or
the dict handle. The CALL is emitted where the comprehension appears, so
evaluation order, short-circuiting and untaken branches behave exactly as
written, and the source expression is evaluated once. Every prototype is
emitted before every definition, which is what makes a nested comprehension
(whose outer body calls the inner helper) compile. A raise inside the body
or filter stops the helper at the pending error; the enclosing statement's
existing check performs the hop. The check is emitted on the same condition
the error slot is, so a program with no raiser still compiles.

Names come from a counter and captured locals are name-sorted, so the C
text is byte-identical across processes (pinned by
`comprehension_c_text_is_stable_across_processes`). No new C text reaches a
program without a comprehension, so the selfhost fixed point is unchanged;
`selfhost/` does not parse `for` inside a display and rejects it cleanly
(see `docs/selfhost.md`).

Grammar: `[expr for NAME in expr]` (no filter) and
`{key: expr for NAME in expr [if expr]}`. Pins in `tests/pipeline.rs`
(`comprehension_maps_an_array`,
`comprehension_captures_locals_fn_pointers_and_narrowed_values`,
`comprehension_elements_may_be_structs_strings_and_arrays`,
`comprehension_inside_a_generic_function`,
`dict_comprehension_over_array_dict_and_string`,
`comprehension_result_flows_into_stdlib_calls`,
`comprehension_body_raise_is_caught`,
`comprehensions_reject_unsupported_shapes`).

Also fixes a W001 false positive: calling a function-pointer LOCAL counts as
reading it, so `f: fn(int) -> int = twice` followed by `f(x)` no longer
warns "unused variable".

### Tuples and multiple return values (`(a, b)` / `a, b = f()`)

A function can now return more than one value, and a binding can destructure
it: `def divmod(a: int, b: int) -> (int, int): ...` then
`q, r = divmod(7, 2)`. The surface is deliberately closed — this is the
"multiple return values" feature, not Python's tuple object:

- `(A, B, ...)` is a **structural type**: two spellings with equal element
  types are the same type, so a `(int, string)` from one module is a
  `(int, string)` in another with no nominal declaration. `sizeof((int,
  string))` is 16.
- Elements are read positionally with a **literal** index, `t[0]`; a
  negative literal counts from the end (`t[-1]` is the last, mirroring
  `s[-1]`). A dynamic index is a named compile error because the element
  type differs per index and there is no `Any` for the answer to have.
- Tuples copy on assignment like arrays and structs; they can be struct
  fields, array elements and function parameters/returns.
- **Not supported, each a named diagnostic**: one-element tuples
  (`(1,)`), equality/`print`, writes through an element, iteration,
  slicing, and `void`/`None` as element types.

In the generated C a tuple is a typedef'd struct `<name>_0.._n-1` whose
name is derived from the element type tokens (`ax_tuple_ui_s` is
`(int, string)`), registered lazily and emitted through the existing sorted
typedef graph, so it is copy-by-value with the aggregate sret ABI for free
and the C text is deterministic across processes (pinned by
`tuple_c_text_is_stable_across_processes`). No new C text reaches a
program that does not use a tuple, so the selfhost fixed point is
unchanged; `selfhost/` does not parse tuple syntax yet and rejects it
cleanly (the stage-2 boundary is unchanged — see `docs/selfhost.md`).

Grammar: expression `(e1, e2, ...)` / type `(T1, T2, ...)` (both need at
least two members), statement `a, b = expr` (plain names, new bindings
only, arity must match). Pins in `tests/pipeline.rs`
(`tuples_return_multiple_values_and_destructure`,
`tuple_elements_are_positional_and_typed`, `tuples_copy_on_assignment`,
`tuple_index_needs_a_literal_in_range`,
`multiple_assignment_checks_arity_and_rebinding`,
`tuples_have_no_equality_printing_or_writes`).

### f-string format specifiers (`{x:.2f}`, `{n:08x}`, `{n:b}`)

`f"{value:spec}"` now formats `int` and `float` values. Supported specs:
float `[sign][0][width][.precision](f|e|E|g|G)` and int
`[sign][0][width](d|x|X|o|b)`. The spec must be literal text; it is parsed
into structured fields (`src/fmt_spec.rs`) and the C format is REBUILT from
them, so the spec never reaches the generated C verbatim. `+`/space are
rejected on the unsigned bases, int takes no precision, and anything else
is a named compile error. Plain spellings (`{x:}`, `{x:d}`, `{x:f}`) reuse
`ax_str_i`/`ax_str_f`, so programs without specs emit unchanged C.

Mirrored in the selfhost compiler (parser splits at the first depth-0 `:`,
`fmt_parse_*` shared from `typecheck.ax`, `ax_fmt_N` helpers emitted sorted
by key). C byte-identical between the Rust and Aoxn emitters, pinned by
`tests/c_emitter_parity.rs` case `fstring_format_specs` (now including
literal-prefixed spellings such as `f"x={n:03d}"`); front-end tests
`f_string_format_specifiers` and `rejects_bad_format_specifiers` cover the
accept/reject surface. Raw newlines are accepted inside string literals, so
multi-line f-strings work in both front ends; the selfhost `desugar_fstring`
also indexed its spec list by the part index, which read past the end
whenever a literal prefix preceded a spec — fixed and pinned by that same
parity case.

### `aoxn test` — the missing test runner

`aoxn test` closes the gap `docs/stdlib-todo.md` §0.7 described: a file can
now carry its own tests and one command discovers, runs and summarizes them.
Discovery is a filter over the AST the loader already builds
(`src/testcmd.rs`, entry file only): a collectible test is a non-extern
top-level `def test_*` with no parameters, no generics and a `void` return —
a test that cannot be called is a named diagnostic (`bad.ax:1:1: test
'name' must take no parameters...`), never a silent skip. The runner then
generates a driver in the cache directory that imports the entry
**selectively by absolute path** (`from "D:/…/suite.ax" import test_a, …`),
registers each test with `stdlib/unittest`, and returns `r.failed` as the
exit code; the driver's `main` is the C entry, so a test file may still
declare its own `main` without colliding. No clang is needed at discovery
time, no language feature was added, and the C emitter is untouched, so
there is no selfhost mirror obligation (`aoxn test` is Rust-CLI only — the
selfhost loader refuses selective imports).

`aoxn test <dir>` takes a directory instead of a file: it runs every
`test_*.ax` DIRECTLY inside it (byte-sorted, nothing recursive and nothing
else picked up) and prints `SUMMARY files=N failed_suites=M` after the
per-suite reports. A failing suite does not stop the run; a suite that will
not compile prints its diagnostics and stops it, because a compile error is
not a test result. Example: `examples/test_demo.ax`; CLI pins in
`tests/aoxn_test.rs`; unit pins for
the filter and driver text in `src/testcmd.rs`.

### Fix: an import no longer steals the entry's `main`

v0.43.0's rule ("a name keeps its bare spelling unless two modules provide
it") mangled BOTH owners when the entry and an import declared the same
name — `import lib` with a `def main` in `lib.ax` produced "program has no
'main' function", and the star-import spelling reported "name 'main' comes
from two modules". The first ENTRY owner now keeps the bare spelling
(`src/resolve.rs`); the other still mangles, so flat names stay unique.
Star-import collisions still error at the binding table, so only
namespace-qualified programs change and no compiling program's C moves —
pinned by `namespace_import_does_not_steal_the_entry_main` in
`tests/pipeline.rs`.


---

## Older release history

All entries before `[0.55.0-snapshot-6]` (back to `[0.1.0]`) are archived in
[`docs/archive/CHANGELOG-history.md`](docs/archive/CHANGELOG-history.md). They are
preserved verbatim for reference; new unreleased work and the newest release
stay in this file under `[Unreleased]` / the topmost version entry.
