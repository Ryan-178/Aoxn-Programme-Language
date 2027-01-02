# Aoxn

**Statically typed. Python-style indentation. Compiled to native code through C.**

[English](#english) · [中文](#中文)

## English

> **Compiler 0.58.0** · pre-release [`v0.58.0-snapshot-1`](https://github.com/Ryan-178/Aoxn-Programme-Language/releases/tag/v0.58.0-snapshot-1) (2027-01-02) · latest stable [`v0.57.1`](https://github.com/Ryan-178/Aoxn-Programme-Language/releases/tag/v0.57.1) · [MITNC-1.1](LICENSE) (source-available)

Aoxn is an AI-native compiled language. It keeps Python-like indentation, `def`, `elif`, `#` comments and f-strings, adds strict static typing, and compiles through ISO C with external **clang**. The Rust compiler library (`src/`) has **zero external Rust crate dependencies and no LLVM dependency**. The `aoxn` CLI binary links the separate `aoxn-pkg` crate (clap/serde/pubgrub and their locked transitive dependencies) through the default `pkg` feature for package-manager subcommands, so the default `cargo tree -p aoxn` is not dependency-free (96 lines). Build with `--no-default-features` for a zero-external-crate binary: `cargo build --no-default-features` succeeds and `cargo tree -p aoxn --no-default-features` lists only `aoxn`; package-manager commands (`pkg`, `init`, `add`, `install`, ...) then exit with a clear "disabled in this build" message.

Pre-release 0.58.0 (`v0.58.0-snapshot-1`) is a snapshot on top of 0.57.1: it fixes the Windows selfhost link/runtime failures (`FindFirstFileA` directory traversal, forward-slash driver imports, Windows drive paths treated as absolute, binary cache copies instead of `cmd.exe copy`), propagates typed-hole bottom divergence through expressions and statements on both drivers, makes missing Python test prerequisites hard failures, splits the lambda capture boundary into `E_TYPE_014`, cleans stale `unreleased`/0.56.0 docs and adds a version-consistency test (`Cargo.toml` == `aoxn-pkg` == `Cargo.lock` == selfhost `cli_version()` == README/SECURITY/spec/AGENTS), verifies the optional `pkg` feature `--no-default-features` build in CI, adds a Windows test gate before release packaging, and keeps the required status checks active on `main`. `v0.57.1` remains the latest stable release; the 0.57.x fixes and language baseline remain as described in the [CHANGELOG](CHANGELOG.md).

### Why Aoxn

Aoxn is a **small compiled core with a batteries-included distribution**. The core is the language, its strict type system and the ahead-of-time compiler that emits ISO C for an external `clang`; the repository also ships the tooling, standard library and applications built on that core. The two are deliberately separate in the architecture even though they live in one repo.

**The core compiler is small by design.** Rust compiler library (`src/`) with zero external Rust crate dependencies, no LLVM dependency, one C backend with reproducible emitted text, and a self-hosted Aoxn compiler (`selfhost/`) covering the same language surface; the `aoxn` binary additionally links the optional `aoxn-pkg` package-manager crate behind the default `pkg` feature (disable it with `--no-default-features` for a zero-dependency build; see the dependency note above). Language semantics stay compact: Python-style indentation and expressions, strict static typing, value copying with explicit non-escaping `ref`, a conservative automatic GC that can be switched off, and C FFI.

**The distribution is larger than the core.** Around it the repository provides a broad Aoxn-written stdlib (JSON, HTTP/network, crypto, regex, collections, UI/X11, OpenAI/Anthropic SDK helpers), the `aoxn-pkg` package manager and `aoxn test`/asset/TypeScript tooling, a desktop IDE (`ide/`), web/server examples, and Windows/Linux/macOS installers. These are layered, optional consumers of the core: the compiler does not depend on the package manager or IDE, and a program that uses none of them still compiles with just the compiler and `clang`. `aoxn c` + manual `clang` and `AOXN_NO_GC=1` remain GC-free escape hatches.

**What it is not.**
- **Not Python.** No interpreter, dynamic typing, runtime object model or Python package ecosystem; syntax is Python-shaped, but source is statically checked and AOT-compiled.
- **Not a Rust/ownership language.** No borrow checker, ownership/lifetime system or move semantics; `ref` guarantees only non-escape and definite initialization, and array/raw-memory indexing is unchecked.
- **Not a self-contained optimizing compiler.** Aoxn emits ordinary C and lets `clang` optimize it; there is no own IR, pass pipeline, register allocator or LLVM dependency, and the C text is independent of the optimization level.
- **Not garbage-collected by force.** The GC is an automatic conservative mark-sweep injected at clang time, switchable off (`AOXN_NO_GC=1` or `aoxn c` + manual clang). There are no finalizers, and use-after-free remains undefined behavior.
- **Not a sandbox.** FFI, network, threads and file access run under the caller's user permissions.

**Where it sits next to other languages.**
- **vs Python:** Python-shaped syntax with AOT static checking and a C-compiled artifact; unlike a "minimal core" language, the distribution does include a batteries-included stdlib and tooling, but there is no interpreter, dynamism or comparable third-party package ecosystem.
- **vs Nim:** both compile through C and ship a substantial stdlib; Aoxn leaves out macros and Nim's generic OO heritage, keeps the compiler core smaller, and uses an automatic GC that can be turned off.
- **vs Zig:** both emit code for `clang`, but Zig is a deliberately tiny core with build-system/comptime machinery; Aoxn has no comptime or borrow checker, and its repository bundles more stdlib/IDE/pkg tooling around a similarly small compiler core.
- **vs V:** both pair a small compiler with a broad stdlib, web/UI code and installers; Aoxn differs in strict static typing, reproducible C output as the backend contract, and an optional conservative GC.
- **vs Go:** Go pairs a batteries-included stdlib with its own toolchain and goroutine runtime; Aoxn emits C and links with `clang`, and ships its package manager and IDE as separate layered tools rather than a single Go-style toolchain.

### Quick start

You need Rust (stable) and clang on `PATH` (or set `AOXN_CLANG`); Windows also needs MSVC Build Tools for linking. `rustc` is optional and only needed for `.rs` imports.

```bash
git clone https://github.com/Ryan-178/Aoxn-Programme-Language.git
cd Aoxn-Programme-Language
cargo run --release -- run examples/hello.ax
cargo run --release -- doctor
```

A complete example, saved as `shape.ax`:

```aoxn
enum Shape:
    Circle(r: float)
    Rect(w: float, h: float)
    Point

def area(s: Shape) -> float:
    match s:
        case Circle(r):
            return 3.0 * r * r
        case Rect(w, h):
            return w * h
        case Point:
            return 0.0

def main() -> int:
    print(area(Shape.Circle(2.0)), area(Shape.Rect(3.0, 4.0)))
    return 0
```

Run it with `cargo run --release -- run shape.ax`; it prints `12.000000 12.000000`. Once Aoxn is installed, use `aoxn` in place of `cargo run --release --`.

Language features at a glance — a closure capturing a value and a lazy generator:

```aoxn
def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def main() -> int:
    base = 10
    add: closure(int) -> int = lambda x: x + base
    for x in count(3):
        print(add(x))            # 10 11 12; count is pulled lazily
    return 0
```

More examples: [`examples/closures_demo.ax`](examples/closures_demo.ax); design notes for [generators](docs/generators-notes.md), [traits](docs/classes-traits-notes.md), [reflection](docs/reflection-notes.md), and [automatic GC + arena](docs/gc-notes.md).

### Language at a glance

- **Values and types:** `int`, `float`, `bool`, `string` (immutable NUL-terminated bytes), fixed arrays `[T; N]`, value-copy structs and tuples, `dict[V]` (insertion-ordered, average O(1) lookup), `set[T]` (int/float/bool/string elements), `enum` tagged unions, nullable `T | None`, raw function pointers `fn(...) -> ...`, closure values `closure(...) -> ...` (captured environment, distinct from raw `fn`), generator handles `generator[T]`, `Any` (runtime-tagged scalar boxes), runtime `TypeInfo` descriptors and `ReflectValue` boxes.
- **Functions and generics:** annotated parameters, optional return annotation, trailing defaults, mutual recursion; monomorphized generics with type parameters, one or more array-length parameters, and `where` capability constraints (`Eq`, `Ord`, arithmetic, `Mod`, `Print`); `trait`/`impl` interfaces with `where T: Trait` static dispatch and trait-typed dynamic dispatch; struct methods `def Type.name(...)` and `op_*` operator overloading; `lambda`/`lambda (x: int) -> int: ...` closures and resumable `yield` generators.
- **Syntax:** Python-style blocks and comments; `if`/`elif`/`else`, `while`, `for`, `break`/`continue`, `match`; `yield`; `trait`/`impl` blocks; list, dict and set comprehensions; tuples and multiple assignment; conditional expressions; f-strings with format specifiers; `with` blocks.
- **Strictness and errors:** no implicit `int`/`float` conversion or truthiness; bindings keep their type and cannot be shadowed; every non-void path must return (generator bodies excepted); unreachable statements are rejected; `match` must be exhaustive; trait impls are checked complete and exact. Errors use `raise`/`try`/`except`, `assert`, `exit`, and `Err` result values. Typed holes make incremental and AI-assisted editing explicit: the built-in `todo("...")` type-checks at the expected type, reports a `W002` warning naming that type, and compiles to a trap (`TODO: line N: message`, exit 70) instead of silently inventing a value. A user-defined `def todo` is an ordinary function. A statement whose expression necessarily evaluates to a bottom `todo` (`todo("x")`, `y = todo("x") + 1`, `print(todo("x"))`, or an `if`/`match` all of whose arms diverge; short-circuited `false and todo` / `true or todo` do not diverge) satisfies all-paths-return, yet statements after it remain reachable and type-checked — the hole is a bottom value that traps only when execution reaches it at runtime; only real `return`/`raise` exits make following statements unreachable. Both compiler drivers agree.
- **Systems and interop:** `sizeof(T)`, `addr_of(x)`, explicit `ref` aliases; `extern def` C FFI with function-pointer callback parameters; `.rs` imports compiled with rustc; a TypeScript `.ts`/`.tsx` subset front end; `.css` asset pipeline; runtime reflection (`type_of`, `reflect`, runtime field access); automatic GC for ordinary single-threaded programs built by either compiler driver (header-only conservative mark-sweep, injected at compile time); and the opt-in `stdlib/arena` region allocator for deterministic memory.

### Install and platforms

- **Windows x86_64 (first-class).** Download `Aoxn-0.58.0-Setup.exe` from [Releases](https://github.com/Ryan-178/Aoxn-Programme-Language/releases) and double-click it, or pass `-Console` for a scripted install. By default it installs to `%LOCALAPPDATA%\aoxn`, adds `aoxn` to `PATH`, and finishes by running `aoxn doctor`. It downloads no toolchain by default; `-InstallClang` opts in. clang and MSVC Build Tools are still required to build and link your programs.
- **Linux x86_64.** The compiler, portable standard library, and X11 UI backend have been supported since v0.46.0. With Rust/cargo, clang, and C development tools installed:

  ```bash
  # Debian/Ubuntu prerequisites; install Rust separately.
  sudo apt-get install clang build-essential libcurl4-openssl-dev ca-certificates
  bash dist/install-linux.sh --prefix "$HOME/.local/aoxn"
  export PATH="$HOME/.local/aoxn/bin:$PATH"
  aoxn doctor
  aoxn run "$HOME/.local/aoxn/examples/hello.ax"
  ```

  `--prefix` must be an absolute, dedicated directory. `--skip-build` reuses `target/release/aoxn`. Shell profiles are untouched unless `--modify-path` is passed. A failed `doctor` fails the install. The installer downloads no toolchains, though cargo may fetch locked dependencies. The X11 backend additionally needs X11/Xft/fontconfig development packages and a display. The Linux HTTP, installer, socket, and doctor work was natively validated on 2026-11-16 on Ubuntu 22.04/24.04 x86_64 and Ubuntu 24.04 ARM64. See [installation](docs/install.md).
- **macOS (source port).** Use Rust and the Xcode Command Line Tools, then run `bash dist/install-macos.sh`. The macOS core has native Apple Silicon CI validation; Intel is cross-checked only. Cocoa UI and libcurl HTTP are provided through opt-in Rust bridges. No single-file macOS installer or packaged native IDE is claimed.
- **Not yet verified:** Alpine/musl, other Linux distributions, and native Wayland. [Platform support](docs/platform-support.md) is authoritative.

### Command line

| Command | What it does |
|---|---|
| `aoxn run <file> [-- args]` | Compile and run; shares the executable cache with `build` |
| `aoxn build <file> -o <exe>` | Emit a native executable (`clang -O3` by default) |
| `aoxn check <file>` | Type-check only; never invokes clang or rustc |
| `aoxn c <file>` | Print the generated C; never invokes clang |
| `aoxn test <path>` | Run a file's top-level `def test_*`, or every `test_*.ax` directly inside a directory; prints `SUMMARY files=N failed_suites=M` |
| `aoxn symbols <file>` | List top-level declarations, signatures, positions, and imports; never invokes clang |
| `aoxn doctor [--json]` | Check the toolchain and standard library, then run a smoke test |
| `aoxn pkg <cmd>` | Package-manager commands (beta) |

Use `--O0` through `--O3` for clang optimization (default `O3`), `-l`/`-L` for link inputs, and `--json` for machine-readable diagnostics (for example, `aoxn run bad.ax --json`). `check`, `c`, and `symbols` do not invoke clang or rustc. `build` and `run` need clang, plus rustc for `.rs`; `test` discovers tests without clang, then builds and runs them like `build`. `--deny-warnings` (alias `-Werror`) makes warnings fail `check`/`c`/`build`/`run`/`test` with exit code 1; with `--json` the report keeps warning entries with `"severity":"warning"` and their `W001`/`W002` codes, keeps `errors:[]`, and sets `"ok":false`. Both compiler drivers accept the flag.

Tool overrides are `AOXN_CLANG` and `AOXN_RUSTC`; `AOXN_HOME` and `AOXN_STDLIB` select paths; `AOXN_NO_CACHE=1` disables the build/run cache, and `AOXN_CACHE_DIR` relocates it. The automatic GC runtime is controlled by `AOXN_NO_GC=1` (opt out) and `AOXN_GC_RUNTIME=<path>` (alternate header, development); both are cache-key inputs.

### Standard library, packages and IDE

- **Standard library.** Most modules are written in Aoxn itself. Beyond the core are modules for math, time and dates; paths, files, processes and globs; JSON, CSV, regex, Base64, hashing and HMAC; containers and sequence helpers (`Vec`, `TVec`, `Deque`, `collections`, `itertools`); threads and futures; sockets, HTTP and URLs; argparse, logging and unittest; Win32/X11/Cocoa UI backends; and OpenAI and Anthropic API SDKs. See [standard library](docs/stdlib.md).
- **Packages.** `aoxn pkg` is a beta package manager with TOML `aoxn.toml` and `aoxn.lock`, `aox_modules/`, directory/git/read-only HTTP registries, PubGrub resolution, and trust, audit, list, freeze and dependency-tree commands. See [package manager](docs/pkg-manager.md).
- **IDE and front ends.** The separate Tauri + Monaco IDE lives under `ide/`; no packaged native app is claimed. The TypeScript `.ts`/`.tsx` front end is a subset, not a JavaScript runtime, and `.css` files go through the asset pipeline. See [IDE](docs/ide.md) and [TypeScript subset](docs/ts-m1-spec.md).

### Linux HTTP provider

On Linux, HTTP and SDK programs must explicitly import the libcurl provider alongside `stdlib/net`:

```aoxn
import * from "stdlib/net"
import * from "stdlib/net/http_linux"

def main() -> int:
    r = http_get("https://example.com")
    if not http_ok(r):
        print(r.errmsg)
        return 1
    print(r.status)
    return 0
```

This needs rustc, libcurl development/link files, and CA certificates. rustc propagates `-lcurl`; do not pass `-l winhttp`. Omitting the provider can produce unresolved `aoxn_http_*` symbols at link time, not a guaranteed runtime error. macOS uses `stdlib/net/http_macos`; Windows keeps WinHTTP and `-l winhttp` without an extra provider. The selfhost CLI builds `.rs` Rust bridges with the edges noted in `docs/selfhost.md` (staticlib cache keyed by source path; native-static-libs `-l` extraction and some conflict/type-mapping edges are not diagnosed). See the [OpenAI](docs/openai-sdk.md) and [Anthropic](docs/anthropic-sdk.md) SDK docs.

### Safety and scope

- **Not a sandbox.** Compiling and running Aoxn code uses your user permissions. Imports read files, the asset pipeline writes files, `.rs` imports compile a whole Rust file, and FFI, network and threads are not isolated. Run untrusted projects inside OS or container isolation.
- **Memory model (A3).** `aoxn run`, `aoxn build` and `aoxn test` inject a header-only conservative mark-sweep GC runtime (`runtime/aoxn_gc.h`, embedded in the Rust compiler) into clang with `-include`; the emitted C text is unchanged. It intercepts generated-code and stdlib `malloc`/`realloc`/`free`/`calloc`, so unreachable strings (`+`, f-strings, `str()`, `s[i]`, slices), `dict`/`set`/`enum`/`Any` handles and growth arrays, closure environments, generator frames, trait and reflection boxes, `Vec`/`TVec`/`StrBuf` buffers and the other stdlib allocations become collectable; cycles are collected. Collection is automatic at `max(2 × live, 1 MiB)` and explicit through `ax_gc_collect()`; `AOXN_NO_GC=1` opts out and `AOXN_GC_RUNTIME=<path>` overrides the header (both are cache-key inputs). The collector is **conservative and non-moving**: stale pointer-sized values can delay reclamation and there is no compaction. It scans only the owner thread's native stack, callee-saved registers, the error slot, explicit roots and pinned blocks: pointers hidden in unscanned/foreign memory or encoded/bit-packed, and raw `as_ptr`/`store_i64` addresses with no scanned holder, are not roots — pin (`ax_gc_pin_ll`) or add a root. Foreign code must not `libc-free` Aoxn allocation pointers, and a foreign owner keeping an Aoxn pointer across collections must pin/root it. Threads: wrapped `CreateThread`/`pthread_create` calls set a sticky latch that disables automatic GC for the rest of the run; only the owner thread may collect, and only with workers joined (or counted out with `ax_gc_threads_enter/leave`); worker allocations are still tracked and can be reclaimed by an explicit owner collect after join. There are no finalizers or weak references: `with`/`Arena.close` still run explicitly, a dropped generator frame is reclaimed without running pending cleanup, and use-after-free/double-free remain undefined behaviour. `aoxn c` + manual clang and `AOXN_NO_GC=1` builds are GC-free (the selfhost CLI/driver mirrors the same header injection as the Rust CLI); Rust-bridge libc allocations (for example macOS HTTP `leak_bytes`) stay uncollected; ASan fake stacks and fibers/stack switching are unsupported; Linux pre-2.34 weak pthread may decline to collect. See [GC notes](docs/gc-notes.md).
- **Heap values and lifetimes.** `stdlib/arena` remains an opt-in deterministic region allocator (`with arena_new() as a:` or `arena_reset`) for known-boundary memory and GC-free builds; using a pointer after reset/close is undefined. Closures capture free locals **by value** into a heap environment at creation (outer reassignment is not seen; heap handles still share; `ref` is refused inside a lambda); environments are GC-managed in GC-enabled builds and never freed in GC-free builds. Generator frames live on the heap and are GC-managed the same way; a consumer `break` leaves a handle resumable, and dropping a handle mid-iteration skips pending `with` cleanup (no finalizer). Trait-typed values are heap boxes (`vtable* + copied value`); copies share the box, widening copies the struct, and methods take `self` by value. Reflection metadata tables are emitted only when reflection is used; runtime metadata lookups bounds-check names/indices and raise catchably; `ReflectValue` boxes are GC-managed too (struct/array/tuple are copies; enum/dict/set/`Any` share handles; dict/set/`Any` are opaque; no dynamic construction or downcast). Strings are NUL-terminated bytes; out-of-range indexing returns an empty string and slices clamp to bounds. Arrays and raw memory are unchecked. `addr_of` performs no lifetime checks; `TVec` element addresses expire on growth. `dict`, `set` and `enum` values are shared heap handles (`set` elements are int/float/bool/string; `Any` boxes scalars only). `ref` guarantees only non-escape and definite initialization: there is no borrow checker, and indexing through a reference is unchecked.
- **Untrusted input and tooling.** Malformed source is expected to produce diagnostics, never a compiler panic; fixed-seed fuzz suites pin this for the lexer, resolver, checker and C emitter. Regex has no step budget. Writable caches and tool paths are trusted configuration.
- **Self-hosting covers the language surface with a few explicit boundaries.** The Rust CLI remains the production entry point. The Aoxn-written compiler (`selfhost/`) implements the Rust compiler's language features, imports (namespace/selective/aliased, `.rs` bridge), reflections, traits, closures, tuples/comprehensions, generators (`generator[T]`/`yield`), `aoxn test`, GC runtime injection and build cache; `tests/selfhost_cli.rs`, `tests/classes_traits.rs`, `tests/reflection.rs`, `tests/generators.rs`, `tests/c_emitter_parity.rs` and `tests/pipeline.rs` exercise both stages. Remaining gaps are explicitly refused or documented: package-manager (`pkg`) commands, CSS assets/`--emit-assets`/`--tailwind`, single-source CLI invocation, default parameter values, and `.rs`/reflection/generator/diagnostic edges; see [selfhost notes](docs/selfhost.md).
- **Boundaries.** A3 is closed for ordinary single-threaded programs built by either compiler driver through the conservative GC, within the boundaries above (threads latch automatic GC off; `aoxn c`/manual clang/`AOXN_NO_GC=1` builds are GC-free; conservative retention; FFI/root rules; no finalizers); it is not "all memory fully managed". Classes, inheritance, default trait method bodies, downcasts/runtime type tests, trait subtyping, decorators, lambda statement bodies, capture-by-reference, full reflection (dynamic construction, global type listing, locals/parameter names, closure captures, field offsets) and trait/enum/scalar trait impls are not implemented; see [language gaps](docs/language-gaps.md). Array bounds remain unchecked by design. The TypeScript front end is a subset, not a JavaScript runtime.

### Development and verification

```bash
cargo test -p aoxn --locked
bash run_pkg_tests.sh          # Windows package suite (Smart App Control workaround)

# Other platforms:
cargo test -p aoxn-pkg --locked

# IDE checks, run separately:
pnpm --dir ide test
pnpm --dir ide typecheck
cargo test --manifest-path ide/src-tauri/Cargo.toml
```

Feature-batch validation (2026-12-27, Windows x86_64, clang 23.1.2): **544 compiler tests passed, 0 failed, 0 ignored** (including 264 in `tests/pipeline.rs`; the 54 language-batch tests are `closures` 7, `generators` 11, `classes_traits` 13, `reflection` 10, arena `gc` 5 and automatic-GC `gc_auto` 8) and **116 package-manager tests passed, 0 failed**. `cargo test --doc` reported 0 runnable tests and 0 failures. The typed-hole, error-code and tooling-contract additions are covered by `tests/typed_holes.rs`, `tests/error_codes.rs`, the rewritten `tests/tooling_contract.rs`, and the selfhost GC probe in `tests/selfhost_cli.rs`. For 0.57.1 (2027-01-02, Linux VM, clang provided by a gcc-forwarding wrapper — not real clang): full `cargo test --locked --no-fail-fast` passed **586 tests, 0 failed, 0 ignored across 57 test binaries** (including `pipeline` 263, `tooling_contract` 8, `selfhost_cli` 8, `error_codes` 22, `typed_holes` 5, `deny_warnings` 3, `selfhost_error_codes` 3, `rust_interop` 13). The gcc wrapper supplies `/usr/bin:/bin` when a test clears `PATH` so `as`/`ld` remain reachable while `rustc` stays hidden. This is one machine's test record, not a security audit. For 0.58.0-snapshot-1 (2027-01-02, Linux VM, gcc-forwarding wrapper — not real clang): full `cargo test --locked --no-fail-fast` passed **590 tests, 0 failed, 0 ignored across 57 test binaries** (`pipeline` 263, `tooling_contract` 9, `selfhost_cli` 9, `error_codes` 23, `typed_holes` 5, `deny_warnings` 3, `selfhost_error_codes` 3, `version_consistency` 1, `itertools` 2, `net` 3), `cargo test -p aoxn-pkg --locked` 116 passed, `tests/install` + `tools/test_install_linux.py` 13 passed, the doc-link audit reports missing-path=0, and `cargo build -p aoxn --locked --no-default-features` has a 1-line `cargo tree` (vs 96 default). See the [CHANGELOG](CHANGELOG.md) for CI coverage.

### License

Aoxn's original code and documentation are source-available under the [MIT + No Capture License (MITNC-1.1)](LICENSE), not an OSI-approved open-source license. It grants MIT-style rights to use, copy, modify, distribute and sell the work, except to Excluded Parties defined by the license's conduct-based rules. The [official MITNC-1.1 text](https://github.com/the-shop/mitnc/blob/v1.1/LICENSE) is the reference. Third-party components keep their own licenses (see [IDE third-party notices](ide/THIRD-PARTY-NOTICES.md)).

### Documentation

| Topic | Documents |
|---|---|
| Language | [Language specification](docs/spec.md) · [Language gaps and roadmap](docs/language-gaps.md) |
| Libraries and tools | [Standard library](docs/stdlib.md) · [GC and arena](docs/gc-notes.md) · [Package manager](docs/pkg-manager.md) · [IDE](docs/ide.md) |
| Platforms and interop | [Installation](docs/install.md) · [Platform support](docs/platform-support.md) · [Rust interop](docs/rust-interop.md) · [C compatibility](docs/c-compatibility.md) · [Selfhost](docs/selfhost.md) |
| Project | [Security policy](SECURITY.md) · [Changelog](CHANGELOG.md) · [License (MITNC-1.1)](LICENSE) |

`docs/` is maintained. `wiki/` is frozen historical material.

---

## 中文

> **编译器 0.58.0** · 预发布 [`v0.58.0-snapshot-1`](https://github.com/Ryan-178/Aoxn-Programme-Language/releases/tag/v0.58.0-snapshot-1)（2027-01-02）· 最新正式版 [`v0.57.1`](https://github.com/Ryan-178/Aoxn-Programme-Language/releases/tag/v0.57.1) · [MITNC-1.1](LICENSE)（源码可用）

Aoxn 是一门 AI 原生编译语言。它保留 Python 风格的缩进、`def`、`elif`、`#` 注释与 f-string，同时采用严格的静态类型；编译器由 Rust 编写，先生成 ISO C，再调用外部 **clang** 编译并链接。编译器库（`src/`）**不依赖任何外部 Rust crate，也不依赖 LLVM**；`aoxn` 二进制为包管理子命令通过默认 `pkg` feature 额外链接独立的 `aoxn-pkg` crate（clap/serde/pubgrub 等），因此默认的 `cargo tree -p aoxn` 并非零依赖（96 行）。使用 `--no-default-features` 可构建零外部依赖的二进制：`cargo build --no-default-features` 可通过，`cargo tree -p aoxn --no-default-features` 只列出 `aoxn`；此时 `pkg`、`init`、`add`、`install` 等包管理命令会以清晰的“此构建已禁用”错误退出。

0.58.0 快照预发布（`v0.58.0-snapshot-1`）是在 0.57.1 之上的快照版本：修复 Windows 自举链接与运行期路径问题（`FindFirstFileA` 目录遍历、测试 driver 正斜杠导入、Windows 盘符绝对路径识别、缓存可执行文件改为二进制复制而不再调用 `cmd.exe copy`），在 Rust 与自举两端统一类型化空洞的 bottom 必然发散传播与 all-paths-return 规则，缺失 Python 测试前置改为硬失败，将 lambda 捕获边界拆为 `E_TYPE_014`，清理文档中陈旧的 `unreleased`/0.56.0 描述并新增版本一致性测试（`Cargo.toml` == `aoxn-pkg` == `Cargo.lock` == 自举 `cli_version()` == README/SECURITY/spec/AGENTS），在 CI 中验证可选 `pkg` feature 的 `--no-default-features` 构建，在发布打包前增加 Windows 测试门禁，并保持 `main` 的 required status checks 生效。`v0.57.1` 仍是最新正式版；0.57.x 修复与语言基线详见[变更日志](CHANGELOG.md)。

### 为什么是 Aoxn

Aoxn 是**一个精简的编译核心，加一套自带电池的发行版**。核心是语言、严格类型系统和把代码生成 ISO C 交给外部 `clang` 的 AOT 编译器；仓库同时附带建立在这个核心之上的工具链、标准库与应用。两者虽然在同一个仓库，架构上刻意分开。

**核心编译器保持精简。** Rust 编译器库（`src/`）零外部 Rust crate 依赖、不依赖 LLVM，单一 C 后端且输出文本可复现；`selfhost/` 中的 Aoxn 自举编译器覆盖同一语言表面。`aoxn` 二进制为包管理子命令通过默认 `pkg` feature 额外链接独立的 `aoxn-pkg` crate（clap/serde/pubgrub 及其锁定的传递依赖），因此默认 `cargo tree -p aoxn` 并非零依赖；关闭默认 feature（`--no-default-features`）即可得到零外部依赖构建（见上）。语言语义保持紧凑：Python 风格缩进与表达式、严格静态类型、值复制加显式非逃逸 `ref`、可关闭的自动保守 GC，以及 C FFI。

**发行版比核心大。** 仓库外围提供用 Aoxn 编写的广泛 stdlib（JSON、HTTP/网络、crypto、regex、集合、UI/X11、OpenAI/Anthropic SDK 辅助等）、`aoxn-pkg` 包管理器与 `aoxn test`/资源管线/TypeScript 工具、桌面 IDE（`ide/`）、web/server 示例，以及 Windows/Linux/macOS 安装器。它们都是核心之上可选的消费者：编译器不依赖包管理器或 IDE，不使用这些层级的程序仍只需编译器和 `clang`。`aoxn c` + 手动 `clang` 与 `AOXN_NO_GC=1` 仍是 GC-free 的显式出口。

**不是什么。**
- **不是 Python。** 没有解释器、动态类型、运行期对象模型或 Python 包生态；表面语法像 Python，但源码经静态检查并提前编译。
- **不是 Rust/所有权语言。** 没有借用检查器、所有权/生命周期系统与移动语义；`ref` 只保证不可逃逸与必定已初始化，数组/裸内存下标不检查。
- **不是自带优化器的编译器。** Aoxn 生成普通 C，优化交给 `clang`；没有自己的 IR、pass 流水线、寄存器分配器或 LLVM 依赖，C 文本与优化级别无关。
- **不是强制垃圾回收。** GC 是 clang 编译期注入的自动保守 mark-sweep，可以关闭（`AOXN_NO_GC=1` 或 `aoxn c` + 手动 clang）。没有 finalizer，use-after-free 仍是未定义行为。
- **不是沙箱。** FFI、网络、线程与文件访问运行在调用方用户权限之下。

**与其他语言的取舍。**
- **对比 Python：** Python 形状的语法加 AOT 静态检查和 C 编译产物；与「极简核心」型语言不同，本发行版确实附带较完整 stdlib 与工具，但没有解释器、动态性或同等规模的第三方包生态。
- **对比 Nim：** 两者都经 C 编译并附带可观 stdlib；Aoxn 去掉宏与 Nim 的泛型面向对象传统，编译器核心更小，GC 自动但可关闭。
- **对比 Zig：** 两者都为 `clang` 生成代码，但 Zig 是极简核心加构建系统/comptime；Aoxn 没有 comptime 与借用检查器，并在同样精简的编译器核心外打包了更多 stdlib/IDE/包管理工具。
- **对比 V：** 两者都是小编译器加较广 stdlib、web/UI 代码与安装器；Aoxn 的区别在严格静态类型、以可复现 C 输出作为后端契约，以及可关闭的保守 GC。
- **对比 Go：** Go 是自带电池 stdlib 加自家工具链与 goroutine 运行时；Aoxn 生成 C 并用 `clang` 链接，包管理器与 IDE 以分层工具提供，而不是单一 Go 式工具链。

### 快速开始

需要 Rust（stable）以及 `PATH` 中的 clang（或设置 `AOXN_CLANG`）；Windows 还需要 MSVC Build Tools 才能链接。`rustc` 是可选项，仅 `.rs` 导入需要。

```bash
git clone https://github.com/Ryan-178/Aoxn-Programme-Language.git
cd Aoxn-Programme-Language
cargo run --release -- run examples/hello.ax
cargo run --release -- doctor
```

一个完整示例，保存为 `shape.ax`：

```aoxn
enum Shape:
    Circle(r: float)
    Rect(w: float, h: float)
    Point

def area(s: Shape) -> float:
    match s:
        case Circle(r):
            return 3.0 * r * r
        case Rect(w, h):
            return w * h
        case Point:
            return 0.0

def main() -> int:
    print(area(Shape.Circle(2.0)), area(Shape.Rect(3.0, 4.0)))
    return 0
```

运行 `cargo run --release -- run shape.ax`，输出 `12.000000 12.000000`。安装 Aoxn 后，可用 `aoxn` 替代上面的 `cargo run --release --`。

语言特性速览——按值捕获的闭包与惰性生成器：

```aoxn
def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def main() -> int:
    base = 10
    add: closure(int) -> int = lambda x: x + base
    for x in count(3):
        print(add(x))            # 10 11 12；count 是按需拉取的
    return 0
```

更多示例：[`examples/closures_demo.ax`](examples/closures_demo.ax)；设计记录见[生成器](docs/generators-notes.md)、[trait](docs/classes-traits-notes.md)、[反射](docs/reflection-notes.md)与[自动 GC + arena](docs/gc-notes.md)。

### 语言速览

- **值与类型：** `int`、`float`、`bool`、`string`（不可变的 NUL 结尾字节串）、定长数组 `[T; N]`、值复制的结构体与元组、保持插入顺序且平均 O(1) 查找的 `dict[V]`、`set[T]`（元素限 int/float/bool/string）、`enum` 可标记联合、可空 `T | None`、裸函数指针 `fn(...) -> ...`、闭包值 `closure(...) -> ...`（带捕获环境，与裸 `fn` 是不同类型）、生成器句柄 `generator[T]`、只装箱运行时标量的 `Any`，以及运行期 `TypeInfo` 描述符与 `ReflectValue` 盒。
- **函数与泛型：** 参数必须标注类型，返回类型可省略，支持尾随默认参数与相互递归；泛型单态化，支持类型参数、一个或多个数组长度参数与 `where` 能力约束（`Eq`、`Ord`、算术、`Mod`、`Print`）；`trait`/`impl` 接口支持 `where T: Trait` 静态分派与 trait 类型动态分派；结构体方法 `def Type.name(...)` 与 `op_*` 运算符重载；`lambda` / `lambda (x: int) -> int: ...` 闭包与可恢复的 `yield` 生成器。
- **语法：** Python 风格的块与注释；`if`/`elif`/`else`、`while`、`for`、`break`/`continue`、`match`；`yield`；`trait`/`impl` 块；列表、字典与集合推导式；元组与多重赋值；条件表达式；带格式说明符的 f-string；`with` 块。
- **严格性与错误：** 不做 `int`/`float` 隐式转换，条件必须是 `bool`，没有隐式真值判断；绑定类型固定且不可遮蔽；所有非 void 路径必须返回（生成器函数体除外）；拒绝不可达语句；`match` 必须穷尽；trait 实现必须完整且签名精确。错误处理使用 `raise`/`try`/`except`、`assert`、`exit` 与 `Err` 结果值。类型化空洞让增量修改和 AI 协作显式化：内建 `todo("...")` 以期望类型通过类型检查，发出命名该类型的 `W002` 警告，并编译为陷阱（打印 `TODO: line N: message`，以 70 退出），而不是静默编造值。用户自定义的 `def todo` 是普通函数。任何必然求值到 bottom `todo` 的语句（`todo("x")`、`y = todo("x") + 1`、`print(todo("x"))`，或所有分支都发散的 `if`/`match`；`false and todo`、`true or todo` 这类短路表达式不算发散）满足所有路径返回检查，但它之后的语句仍然可达并继续接受类型检查——空洞是 bottom 值，只在运行时执行到它才触发陷阱；只有真正的 `return`/`raise` 控制流出口才会把后续语句判为不可达。Rust 与自举编译器语义与输出一致。
- **系统与互操作：** `sizeof(T)`、`addr_of(x)`、显式 `ref` 别名；`extern def` C FFI（支持函数指针回调参数）；`.rs` 导入（由 rustc 编译）；TypeScript `.ts`/`.tsx` 子集前端；`.css` 资源管道；运行期反射（`type_of`、`reflect`、运行期字段读写）；面向两级编译器构建的普通单线程程序的自动 GC（编译期注入的 header-only 保守 mark-sweep）；以及用于确定性内存的可选区域分配器 `stdlib/arena`。

### 安装与平台

- **Windows x86_64（一等平台）：** 从 [Releases](https://github.com/Ryan-178/Aoxn-Programme-Language/releases) 下载 `Aoxn-0.58.0-Setup.exe` 并双击安装，脚本安装可传 `-Console`。默认安装到 `%LOCALAPPDATA%\aoxn`，把 `aoxn` 加入 `PATH`，最后运行 `aoxn doctor`。默认不下载工具链，`-InstallClang` 才显式启用；编译和链接程序仍需 clang 与 MSVC Build Tools。
- **Linux x86_64：** 自 v0.46.0 起支持编译器、可移植标准库与 X11 界面后端。准备 Rust/cargo、clang 与 C 开发工具后运行：

  ```bash
  # Debian/Ubuntu 依赖；Rust 请另行安装。
  sudo apt-get install clang build-essential libcurl4-openssl-dev ca-certificates
  bash dist/install-linux.sh --prefix "$HOME/.local/aoxn"
  export PATH="$HOME/.local/aoxn/bin:$PATH"
  aoxn doctor
  aoxn run "$HOME/.local/aoxn/examples/hello.ax"
  ```

  `--prefix` 必须是绝对路径的专用目录；`--skip-build` 复用 `target/release/aoxn`。默认不改 shell 配置，传 `--modify-path` 才会向 `~/.profile` 追加经安全引用的 PATH。`doctor` 失败会导致安装失败。安装器不下载工具链，但 cargo 仍可能拉取锁定依赖。X11 后端另需 X11/Xft/fontconfig 开发包与显示服务。Linux 的 HTTP、安装器、socket 与 doctor 改动已于 2026-11-16 在 Ubuntu 22.04/24.04 x86_64 与 Ubuntu 24.04 ARM64 上原生验证。详见[安装文档](docs/install.md)。
- **macOS（源码移植）：** 准备 Rust 与 Xcode Command Line Tools，然后运行 `bash dist/install-macos.sh`。macOS 核心已有 Apple Silicon 原生 CI 验证，Intel 仅做交叉检查；Cocoa UI 与 libcurl HTTP 通过可选的 Rust 桥接提供。不提供单文件安装包，也不声明已打包原生 IDE。
- **尚未验证：** Alpine/musl、其他 Linux 发行版与原生 Wayland。以[平台支持](docs/platform-support.md)为准。

### 命令行

| 命令 | 作用 |
|---|---|
| `aoxn run <file> [-- args]` | 编译并运行；与 `build` 共用可执行文件缓存 |
| `aoxn build <file> -o <exe>` | 生成原生可执行文件（默认 `clang -O3`） |
| `aoxn check <file>` | 仅做类型检查，不调用 clang 或 rustc |
| `aoxn c <file>` | 打印生成的 C，不调用 clang |
| `aoxn test <path>` | 运行文件内顶层 `def test_*`；传目录则依次运行直接子级中每个 `test_*.ax`，结束打印 `SUMMARY files=N failed_suites=M` |
| `aoxn symbols <file>` | 列出顶层声明、签名、位置与导入，不调用 clang |
| `aoxn doctor [--json]` | 检查工具链与标准库，并运行冒烟测试 |
| `aoxn pkg <cmd>` | 包管理器子命令（beta） |

`--O0` 到 `--O3` 选择 clang 优化级别（默认 `O3`），`-l`/`-L` 传递链接参数，`--json` 输出机器可读诊断（如 `aoxn run bad.ax --json`）。`check`、`c`、`symbols` 不调用 clang/rustc；`build`、`run` 需要 clang，`.rs` 另需 rustc；`test` 的发现阶段不需要 clang，随后像 `build` 一样编译并运行。`--deny-warnings`（别名 `-Werror`）会让 `check`/`c`/`build`/`run`/`test` 在出现警告时以退出码 1 失败；配合 `--json` 时，报告仍把警告保留在 `warnings` 中（`"severity":"warning"` 与 `W001`/`W002` 码）、`errors` 仍为 `[]`，但 `"ok":false`。Rust 与自举两个 CLI 均支持该开关。

`AOXN_CLANG`/`AOXN_RUSTC` 指定工具，`AOXN_HOME`/`AOXN_STDLIB` 指定路径，`AOXN_NO_CACHE=1` 禁用构建/运行缓存，`AOXN_CACHE_DIR` 迁移缓存目录。自动 GC 运行时由 `AOXN_NO_GC=1`（关闭）和 `AOXN_GC_RUNTIME=<path>`（换 header，开发用）控制；两者都是缓存键输入。

### 标准库、包管理与 IDE

- **标准库：** 大部分模块用 Aoxn 自身编写。核心库之外还有数学、时间与日期；路径、文件、进程与 glob；JSON、CSV、正则、Base64、哈希与 HMAC；容器与序列工具（`Vec`、`TVec`、`Deque`、`collections`、`itertools`）；线程与任务（`threading`、`futures`）；socket、HTTP 与 URL；参数解析、日志与单元测试；Win32/X11/Cocoa 界面后端；以及 OpenAI 与 Anthropic API SDK。见[标准库文档](docs/stdlib.md)。
- **包管理：** `aoxn pkg`（beta）使用 TOML 格式的 `aoxn.toml` 与 `aoxn.lock`、`aox_modules/`，支持目录/git/只读 HTTP 仓库与 PubGrub 解析，并提供信任、审计、列表、冻结和依赖树等命令。见[包管理器文档](docs/pkg-manager.md)。
- **IDE 与前端：** 独立的 Tauri + Monaco IDE 位于 `ide/` 下，不声明已打包原生应用。TypeScript `.ts`/`.tsx` 前端是子集，不是 JavaScript 运行时；`.css` 文件走资源管道。见 [IDE 文档](docs/ide.md) 与 [TypeScript 子集](docs/ts-m1-spec.md)。

### Linux HTTP 说明

在 Linux 上，HTTP 与 SDK 程序必须在 `stdlib/net` 之外显式导入 libcurl provider：

```aoxn
import * from "stdlib/net"
import * from "stdlib/net/http_linux"

def main() -> int:
    r = http_get("https://example.com")
    if not http_ok(r):
        print(r.errmsg)
        return 1
    print(r.status)
    return 0
```

这需要 rustc、libcurl 开发与链接文件以及 CA 证书。`-lcurl` 由 rustc 自动传递，不要传 `-l winhttp`。漏导入 provider 可能在链接时留下未定义的 `aoxn_http_*` 符号，并不保证变成运行时错误。macOS 使用 `stdlib/net/http_macos`；Windows 保持 WinHTTP，无需额外 provider，仍传 `-l winhttp`。自举 CLI 可编译 `.rs` Rust 桥接，其已知边界见 `docs/selfhost.md`（静态库缓存按源文件路径键控；native-static-libs 的 `-l` 提取以及部分冲突/类型映射边界尚未诊断）。见 [OpenAI](docs/openai-sdk.md) 与 [Anthropic](docs/anthropic-sdk.md) SDK 文档。

### 安全与边界

- **不是沙箱。** 编译与运行 Aoxn 代码均使用当前用户权限。导入会读取文件，资源管道会写文件，`.rs` 导入会编译整个 Rust 文件，FFI、网络与线程同样不受隔离。运行不可信项目请使用操作系统沙箱或容器。
- **内存模型（A3）。** `aoxn run`、`aoxn build` 与 `aoxn test` 会在 clang 编译时通过 `-include` 注入 header-only 的保守 mark-sweep GC 运行时（`runtime/aoxn_gc.h`，内嵌于 Rust 编译器）；生成的 C 文本不变。它拦截生成代码与 stdlib 的 `malloc`/`realloc`/`free`/`calloc`：不可达的字符串（`+`、f-string、`str()`、`s[i]`、切片）、`dict`/`set`/`enum`/`Any` 句柄与增长数组、闭包环境、生成器帧、trait 与反射盒、`Vec`/`TVec`/`StrBuf` 缓冲以及其他 stdlib 分配都可被回收，**环也能回收**。自动收集阈值是 `max(2 × live, 1 MiB)`，也可用 `ax_gc_collect()` 显式触发；`AOXN_NO_GC=1` 关闭，`AOXN_GC_RUNTIME=<path>` 换 header（开发用），两者都计入缓存键。收集器是**保守、非移动**的：栈/寄存器里残留的指针大小的值可能延迟回收，且没有压缩。它只扫描 owner 线程原生栈、callee-saved 寄存器、错误槽、显式 root 与 pinned 块：藏在未扫描/外部内存或编码/位打包形式里的指针，以及没有扫描持有者的 `as_ptr`/`store_i64` 裸地址，都不是根——需要 `ax_gc_pin_ll` 或显式 root。外部代码不得 `libc-free` Aoxn 分配指针，外部代码若跨收集持有 Aoxn 指针必须 pin/root。线程：被包装的 `CreateThread`/`pthread_create` 会设置 sticky latch，此后整次运行自动 GC 关闭；只有 owner 线程能手动收集，且只在 worker 已 join（或用 `ax_gc_threads_enter/leave` 计数退出）时才能成功；worker 的分配仍被追踪，join 后可由 owner 显式收集。没有 finalizer/弱引用：`with`/`Arena.close` 仍显式执行，丢弃的生成器帧会被回收但不跑未完成的清理；use-after-free/double-free 仍是未定义行为。`aoxn c` + 手动 clang 与 `AOXN_NO_GC=1` 构建仍是 GC-free（自举 CLI/driver 与 Rust CLI 镜像同一 header 注入）；Rust 桥的 libc 分配（例如 macOS HTTP 的 `leak_bytes`）不回收；不支持 ASan fake stack 与 fibers/栈切换；Linux pre-2.34 的弱 pthread 可能退回不收集。见 [GC 说明](docs/gc-notes.md)。
- **堆值与生命周期。** `stdlib/arena` 仍是可选的确定性区域分配器（`with arena_new() as a:` 或 `arena_reset`），用于已知边界内存与 GC-free 构建；reset/close 之后再用指针是未定义行为。闭包在创建时把自由局部**按值**复制进堆环境（之后改外层变量不影响闭包；heap 句柄仍共享；lambda 体内禁止 `ref`）；环境在 GC 构建里由 GC 管理，在 GC-free 构建里永不释放。生成器帧同样在堆上并由 GC 管理；消费者 `break` 后句柄仍可恢复，丢弃句柄会跳过未完成的 `with` 清理（没有 finalizer）。trait 类型的值是堆 box（`vtable* + 拷贝的值`）；副本共享 box，widen 拷贝 struct，方法按值接收 `self`。反射元数据表只在程序用反射时发射；运行期元数据/字段查询检查名字/下标/kind 并以可捕获错误上报；`ReflectValue` 盒也由 GC 管理（struct/array/tuple 是拷贝，enum/dict/set/`Any` 共享句柄；dict/set/`Any` 不透明；没有动态构造/downcast）。字符串是以 NUL 结尾的字节串，越界索引返回空串，切片边界会夹取；数组与裸内存不检查下标。`addr_of` 不做生命周期检查；`TVec` 元素地址在下次扩容后失效；`dict`、`set` 与 `enum` 是共享堆句柄（`set` 元素限 int/float/bool/string，`Any` 只装箱标量）。`ref` 只保证不可逃逸与必定已初始化：没有借用检查器，经引用做下标同样不检查。
- **不可信输入与工具链。** 畸形源码应作为诊断上报，不能令编译器 panic；固定种子的模糊测试套件已覆盖词法器、解析器、类型检查器与 C 生成器。正则没有步数预算。可写缓存与工具路径属于受信配置。
- **自举已覆盖语言主体，仍有少数明确边界。** 生产入口仍是 Rust CLI；`selfhost/` 中的 Aoxn 编译器已实现 Rust 编译器的语言特性、导入（命名空间/选择性/别名与 `.rs` 桥接）、反射、trait、闭包、元组/推导式、生成器（`generator[T]`/`yield`）、`aoxn test`、GC 运行时注入与构建缓存；`tests/selfhost_cli.rs`、`tests/classes_traits.rs`、`tests/reflection.rs`、`tests/generators.rs`、`tests/c_emitter_parity.rs` 与 `tests/pipeline.rs` 同时覆盖两级自举。剩余缺口（包管理命令 `pkg`、CSS assets/`--emit-assets`/`--tailwind`、单源 CLI 调用、默认参数值与 `.rs`/反射/生成器/诊断边角）会被显式拒绝或记录在[自举文档](docs/selfhost.md)。
- **边界。** A3 在两级编译器构建的普通单线程程序上通过保守 GC 闭合，适用上面的边界（线程程序关闭自动 GC；`aoxn c`/手动 clang/`AOXN_NO_GC=1` 构建 GC-free；保守保留；FFI/root 规则；无 finalizer）；它不是「所有内存都已完全托管」。类/继承、trait 默认方法体、downcast/运行时类型测试、trait 子类型、装饰器、lambda 语句体、按引用捕获、完整反射（动态构造、全局类型列举、局部变量/参数名、闭包捕获、字段偏移）以及 enum/标量实现 trait 均未实现；见[语言缺口与路线图](docs/language-gaps.md)。数组边界按设计仍不检查。TypeScript 前端只是子集，不是 JavaScript 运行时。

### 开发与验证

```bash
cargo test -p aoxn --locked
bash run_pkg_tests.sh          # Windows 包管理器套件（Smart App Control 规避脚本）

# 其他平台：
cargo test -p aoxn-pkg --locked

# IDE 检查单独运行：
pnpm --dir ide test
pnpm --dir ide typecheck
cargo test --manifest-path ide/src-tauri/Cargo.toml
```

特性批次验证记录（2026-12-27，Windows x86_64，clang 23.1.2）：**编译器 544 项通过、0 失败、0 忽略**（其中 `tests/pipeline.rs` 264 项；语言批次 54 项为 `closures` 7、`generators` 11、`classes_traits` 13、`reflection` 10、arena `gc` 5、自动 GC `gc_auto` 8），**包管理器 116 项通过、0 失败**。`cargo test --doc` 报告 0 个可运行测试、0 失败。类型化空洞、错误码与工具契约新增内容由 `tests/typed_holes.rs`、`tests/error_codes.rs`、重写的 `tests/tooling_contract.rs` 以及 `tests/selfhost_cli.rs` 中的自举 GC 探针覆盖。0.57.1 的验证记录（2027-01-02，Linux 虚拟机，clang 由转发 gcc 的 wrapper 提供，并非真实 clang）：全量 `cargo test --locked --no-fail-fast` **57 个测试二进制共 586 项通过、0 失败、0 忽略**（其中 `pipeline` 263、`tooling_contract` 8、`selfhost_cli` 8、`error_codes` 22、`typed_holes` 5、`deny_warnings` 3、`selfhost_error_codes` 3、`rust_interop` 13）。wrapper 在测试清空 `PATH` 时补充 `/usr/bin:/bin`，使 `as`/`ld` 可用而 `rustc` 仍被隐藏。这是单机测试记录，不是安全审计。0.58.0-snapshot-1 的验证记录（2027-01-02，Linux 虚拟机，clang 由转发 gcc 的 wrapper 提供，并非真实 clang）：全量 `cargo test --locked --no-fail-fast` **57 个测试二进制共 590 项通过、0 失败、0 忽略**（`pipeline` 263、`tooling_contract` 9、`selfhost_cli` 9、`error_codes` 23、`typed_holes` 5、`deny_warnings` 3、`selfhost_error_codes` 3、`version_consistency` 1、`itertools` 2、`net` 3），`cargo test -p aoxn-pkg --locked` 116 项通过，`tests/install` + `tools/test_install_linux.py` 13 项通过，文档链接检查 missing-path=0，`cargo build -p aoxn --locked --no-default-features` 的 `cargo tree` 仅 1 行（默认 feature 为 96 行）。CI 覆盖情况见[变更日志](CHANGELOG.md)。

### 许可证

Aoxn 原创代码与文档采用 [MIT + No Capture 许可证（MITNC-1.1）](LICENSE) 授权，属于源码可用许可，并非 OSI 认可的开源许可证。除许可证按行为规则明确排除的主体外，授予使用、复制、修改、分发与销售等 MIT 式权利；以[官方 MITNC-1.1 原文](https://github.com/the-shop/mitnc/blob/v1.1/LICENSE)为准。第三方组件保留各自许可证（见 [IDE 第三方声明](ide/THIRD-PARTY-NOTICES.md)）。

### 文档

| 主题 | 文档 |
|---|---|
| 语言 | [语言规范](docs/spec.md) · [语言缺口与路线图](docs/language-gaps.md) |
| 库与工具 | [标准库](docs/stdlib.md) · [GC 与 arena](docs/gc-notes.md) · [包管理器](docs/pkg-manager.md) · [IDE](docs/ide.md) |
| 平台与互操作 | [安装](docs/install.md) · [平台支持](docs/platform-support.md) · [Rust 互操作](docs/rust-interop.md) · [C 兼容性](docs/c-compatibility.md) · [自举](docs/selfhost.md) |
| 项目 | [安全政策](SECURITY.md) · [变更日志](CHANGELOG.md) · [许可证（MITNC-1.1）](LICENSE) |

`docs/` 持续维护；`wiki/` 是已冻结的历史材料。
