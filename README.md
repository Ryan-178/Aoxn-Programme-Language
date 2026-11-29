# Aoxn

**Python-syntax, statically typed, compiled-to-native programming.**

Aoxn is an **AI-native compiled language**. Write simple indentation-based code,
get a native executable. The Rust compiler emits ISO C and uses external
**clang** to compile and link; the compiler library has **zero external Rust
crate dependencies** and no LLVM. The compiler itself is also being rewritten
in Aoxn (**self-hosting**, with a byte-identical C fixed point on tested
subsets). Apache-2.0.

[![CI](https://github.com/Ryan-178/Aoxn-Programme-Language/actions/workflows/ci.yml/badge.svg)](https://github.com/Ryan-178/Aoxn-Programme-Language/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**Current version: compiler `0.55.0`.** The latest published tag is
pre-release `v0.55.0-snapshot-5` (2026-11-16); `main` also carries unreleased
work tracked in [CHANGELOG](CHANGELOG.md) `[Unreleased]`. No new version is
released without an explicit request.

## Why Aoxn

- **Familiar syntax, native speed.** Python-style indentation, `def`, `elif`,
  `#` comments, `True`/`False`, and `and`/`or`/`not`. No semicolons. Compiles
  to C, then to a native binary; measured at parity with `clang -O3`.
- **Static types, fewer surprises.** No implicit int/float conversions, no
  re-typing a bound name, `bool`-only conditions, all-paths-return, no
  unreachable code. Strictness is a feature: deterministic, AI-verifiable.
- **Batteries, honestly scoped.** A self-written stdlib (27 of 31 roadmap items
  implemented, 4 explicit no-s with substitutes), tuples, `T | None`, `dict`,
  generics, function pointers, `raise`/`try`/`except`, f-strings with format
  specifiers, comprehensions, `aoxn test`, a TOML package manager, two API
  SDKs, and a separate IDE.
- **Zero-dependency core.** The compiler library has no external Rust crates
  and no LLVM; only external toolchain needed is clang (plus optional rustc for
  Rust interop).

## 30-second taste

```python
# hello.ax
def main() -> int:
    print("hello", 42)
    return 0
```

```bash
aoxn run hello.ax            # compile + run
aoxn build hello.ax -o hello # emit a native executable
aoxn check hello.ax          # type-check only, no clang
aoxn c hello.ax              # print generated C
aoxn test hello.ax           # run every top-level def test_* (or a directory)
aoxn doctor                  # toolchain self-check
```

A richer example (values, control flow, structs, `T | None`, tuples,
comprehensions):

```python
def divmod(a: int, b: int) -> (int, int):
    return (a // b, a % b)

def main() -> int:
    q, r = divmod(7, 2)
    nums = [1, 2, 3, 4]
    squares = [x * x for x in nums]          # [1, 4, 9, 16]
    odds = {n: "odd" for n in nums if n % 2 == 1}
    print(q, r)                              # 3 1
    print(squares)
    print(odds["1"] if dict_has(odds, "1") else "none")
    return 0
```

## Getting started

Prerequisites: **Rust** (stable) to build the compiler; **clang** to compile
generated C and link (discovered on `PATH`, or set `AOXN_CLANG`; `AOXN_RUSTC`
for `.rs` interop). On Windows, **MSVC Build Tools** for clang's linker.
The compiler library itself has zero external crate dependencies; the
`aoxn-pkg` package manager has its own pinned set. No LLVM library is needed.

```bash
git clone https://github.com/Ryan-178/Aoxn-Programme-Language.git
cd Aoxn-Programme-Language
cargo build --release --locked --bin aoxn
./target/release/aoxn run examples/hello.ax
./target/release/aoxn doctor
```

### Install a released/pre-release build

- **Windows x86_64 (first-class):** single-file `Aoxn-<version>-Setup.exe`;
  unpacks to `%LOCALAPPDATA%\aoxn`, adds `aoxn` to PATH, runs `aoxn doctor`.
  Downloads nothing by default; `-InstallClang` opts in. `-Console` for
  headless. clang + MSVC-compatible tools required for `build`/`run`.
- **Linux:** `bash dist/install-linux.sh --prefix "$HOME/.local/aoxn"`, then
  `export PATH="$HOME/.local/aoxn/bin:$PATH"` and `aoxn doctor`. Needs
  Rust/cargo, clang, system C dev tools; HTTP adds rustc, libcurl dev files,
  CA certs; X11 adds X11/Xft/fontconfig + display. No toolchain downloads.
  Absolute dedicated prefix; `--skip-build`; `--modify-path`. See
  [install](docs/install.md).
- **macOS:** `bash dist/install-macos.sh` (Rust + Apple Command Line Tools).
  **Experimental/unreleased**; native macOS success is not claimed without
  runtime evidence. Cocoa UI and HTTP use opt-in Rust bridges.

[Platform support](docs/platform-support.md) is authoritative.
[docs/install.md](docs/install.md) has full instructions.

### Platforms

**Windows x86_64** first-class; **Linux** supported since v0.46.0; **macOS**
core port under validation (unreleased). Windows CI + Linux CI; Ubuntu
native validation on the snapshot. Alpine/musl, other distros, native Wayland
unverified. No native IDE package claimed. No native macOS success claimed;
[platform support](docs/platform-support.md) is authoritative.

### Linux HTTP & SDKs

On Linux, HTTP adds `import * from "stdlib/net/http_linux"` alongside
`stdlib/net` / `stdlib/net/http`, using system libcurl via a Rust bridge;
no `-l winhttp`. Windows uses WinHTTP. macOS uses `stdlib/net/http_macos`.
The selfhost CLI cannot load `.rs` providers. See
[OpenAI SDK](docs/openai-sdk.md), [Anthropic SDK](docs/anthropic-sdk.md),
[platform support](docs/platform-support.md).

## Language at a glance

- **Types:** `int`, `float`, `bool`, `string` (immutable NUL-terminated bytes;
  `len` is `strlen`; out-of-range string reads clamp to `""`), `[T; N]`
  fixed arrays (copy; unchecked indexing; not sliceable), `Name` structs
  (copy; construct every field by name), tuples `(T1, T2, ...)` (structural;
  literal-index reads; no tuple equality/iteration), `dict[V]` (string keys;
  heap handle; insertion order; O(1) average lookup; missing key raises;
  `dict_has` guards), `T | None` (only union; `is None`/`is not None`
  narrowing; widening `T -> T | None`), `fn(A, ...) -> R`, `void`.
- **Bindings/control:** `x = 5` infer + fix type; `x: int = 5`; no shadowing;
  `if`/`elif`/`else`; `while`; `for i in range(...)`, `for x in arr`,
  `for c in s`, `for k in d`; `break`/`continue`; `return`; `pass`; multiple
  assignment `a, b = f()`; `a if c else b`.
- **Functions:** `def f(x: int) -> int`, annotated params, optional trailing
  defaults, mutual recursion, generics `[T, N]`, `extern def` C FFI,
  `import`/`from ... import`, namespaces, a bare function name is its address.
- **Generics/interop:** monomorphized generics; `sizeof(T)`, `addr_of(x)`;
  C externs (fixed arity; `int` = C `long long`, `bool` = C `int`);
  `.rs` imports (exact scalar ABI); no closures/lambdas/classes/enums/`Any`.
- **Errors:** `raise "msg"` / `try` / `except [as e]`; `assert`; `exit`;
  `Err`-value channel; no `??`.
- **Not a Python or JS runtime.** No truthiness, implicit conversions, `char`,
  slicing arrays, keyword args, generators, `with`, decorators, or stdin.

Full grammar: [docs/spec.md](docs/spec.md). Writing `.ax` from scratch, start
from the **language card** in [AGENTS.md](AGENTS.md).

## CLI

```bash
aoxn run app.ax [-- args]      # compile + run (build/run share exe cache)
aoxn build app.ax -o app       # native exe (clang -O3 default)
aoxn check app.ax              # type-check only, no clang
aoxn c app.ax                  # print generated C (`ir` deprecated alias)
aoxn test app.ax|dir           # run def test_*; dir runs each test_*.ax
aoxn symbols app.ax [--json]   # outline/go-to-definition table (no clang)
aoxn pkg ...                   # package manager (beta; TOML aoxn.toml/aoxn.lock)
aoxn doctor [--json]           # toolchain self-check
aoxn --json                    # structured diagnostics
```

`--O0`..`--O3`, `-l`/`-L`, `--clang-arg`/`-g`, `--cc-warnings`, `--cpu`,
`AOXN_CLANG`, `AOXN_RUSTC`, `AOXN_HOME`, `AOXN_STDLIB`, `AOXN_NO_CACHE=1`,
`AOXN_CACHE_DIR`. `--backend c` accepted (only backend). TypeScript `.ts`/
`.tsx` subset front end; `.css` assets. `check`/`c`/`symbols` don't invoke
clang/rustc. `build`/`run` need clang; `.rs` adds rustc. Generated C is
reproducible; `AOXN_DUMP_C=1`, `AOXN_TIME=1`. C externs fixed-arity.

## Standard library & packages

`import * from "stdlib"`, `import * from "stdlib/<module>"`, `import x`,
`from x import y`, `import * from "path"`. Stdlib written in Aoxn;
self-host-critical core separate from standalone modules. Modules include
math/time/datetime/calendar/pathlib/os/glob/json/base64/hashlib/hmac/bisect/
heapq/csv/random/socket/re/shutil/collections/itertools/net/threading/futures/
sys/argparse/logging/unittest, UI (`ui_win`/`ui_x11`, Cocoa unreleased),
OpenAI/Anthropic SDKs. See [docs/stdlib.md](docs/stdlib.md).
Package manager `aoxn pkg` / `aoxn install`, `aoxn.toml`, `aoxn.lock`,
`aox_modules/`, registries (dir/git/HTTP), PubGrub, lockfile, `--json`.
See [docs/pkg-manager.md](docs/pkg-manager.md).

## Interoperability

- **C:** `extern def`; `-l`/`-L`; generated C inspectable; no LLVM. Not a
  sandbox; wrong signatures can UB. See
  [docs/c-compatibility.md](docs/c-compatibility.md).
- **Rust:** `import "./native.rs"`, rustc `--crate-type staticlib`, exact
  scalar ABI (`i64`->`int`, `f64`->`float`, C `char*`->`string`, `void`),
  no bool/String/generics; selfhost can't load `.rs`. See
  [docs/rust-interop.md](docs/rust-interop.md).
- **TypeScript:** subset `.ts`/`.tsx`, not full JS; `number` f64.
  See [docs/ts-m1-spec.md](docs/ts-m1-spec.md).
- **CSS assets**, **Tailwind subset**, `--emit-assets`. See
  [docs/css-assets.md](docs/css-assets.md).

## Self-hosting

Aoxn-written compiler in `selfhost/`: lexer, parser, typechecker, loader,
C emitter, driver. **Fixed point**: stage-2 emits byte-identical C and
objects on tested subsets; not full equivalence. CLI subset; production
entry point is Rust CLI. See [docs/selfhost.md](docs/selfhost.md).

## IDE

Separate Tauri 2 + Next.js + Monaco workbench in `ide/`; drives real compiler
(`aoxn check`/`build`/`run`/`symbols --json`, structured diagnostics);
terminal, package remote, assistant. No native IDE package claimed; tests
separate. See [docs/ide.md](docs/ide.md).

## Quality & tests

Deterministic C; zero-dependency core; compiler panic-free on malformed input
(reported as diagnostics); deterministic fuzz + deep mutation; C parity & ABI
gates; selfhost fixed point. **Local verification on this checkout (Windows
x86_64, clang 23.1.2):** `cargo test -p aoxn --locked` -> **452 passed, 0
failed**; `bash run_pkg_tests.sh` (`aoxn-pkg`, Windows) -> **116 passed, 0
failed**. Not a security audit; CI on a clean tree is authoritative; no other
totals claimed. Run it yourself:

```bash
cargo test -p aoxn --locked
cargo test -p aoxn-pkg --locked        # Windows: bash run_pkg_tests.sh
# CI parity: AOXN_TEST_REQUIRE_CLANG=1 ...
cargo test --manifest-path ide/src-tauri/Cargo.toml   # IDE separate
pnpm --dir ide test && pnpm --dir ide typecheck
python -B tools/check_doc_links.py    # docs link audit (no network)
```

Windows pkg tests use `bash run_pkg_tests.sh` (Smart App Control workaround).

## Honest status / limitations

**Not a sandbox.** Compiling/running isn't confined; imports read files;
assets write; clang/rustc compile native code; programs/FFI/network/threads
have user permissions; caches trusted; isolate untrusted projects with OS/
container controls. **No memory-safety guarantee**: strings NUL-terminated;
string bounds clamp but arrays/raw memory/FFI unchecked; `addr_of` no
lifetime/ownership/alias checks; concatenation **leaks**; no GC; `re` no
step budget; compiler recursion stack limits; random not crypto; socket not
TLS. TS subset not JS runtime. Selfhost subsets not full equivalence. Package
manager beta. Platform evidence varies; [platform support] authoritative;
no popularity claim; [platform support](docs/platform-support.md)
authoritative. See [SECURITY.md](SECURITY.md).

## Documentation

[spec](docs/spec.md) · [stdlib](docs/stdlib.md) · [install](docs/install.md)
· [platform support](docs/platform-support.md) · [security](SECURITY.md)
· [Rust interop](docs/rust-interop.md) · [C compatibility](docs/c-compatibility.md)
· [package manager](docs/pkg-manager.md) · [IDE](docs/ide.md)
· [selfhost](docs/selfhost.md) · [changelog](CHANGELOG.md)
· [contributing](CONTRIBUTING.md) · [code of conduct](CODE_OF_CONDUCT.md).

`docs/` maintained; `wiki/` frozen historical material.

## Contributing & community

Contributions welcome: bugs, spec corrections, tests, stdlib, selfhost,
performance, docs; you needn't write compiler internals. Read
[CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md);
report security privately per [SECURITY.md](SECURITY.md), not public issues.
File issues/PRs on
[Ryan-178/Aoxn-Programme-Language](https://github.com/Ryan-178/Aoxn-Programme-Language).
Canonical repo `Ryan-178/Aoxn-Programme-Language`; old
`AlonechatWorkspace/Aoxn-language` redirects. AI-assisted contributions
follow CONTRIBUTING; keep this document and instructions private; don't claim
a human identity; attribute accurately.

## License

[Apache-2.0](LICENSE).

---

# 中文

**Python 风格语法、静态类型、编译为原生程序。**

Aoxn 是一门 **AI 原生（AI-native）编译语言**：写简单的缩进代码，得到原生可执行
文件。Rust 编译器生成 ISO C，再调用外部 **clang** 编译链接；编译器库**零外部
Rust crate 依赖**、无 LLVM；编译器本身也在用 Aoxn 重写（**自举**，已测试子集
达到逐字节相同的 C 固定点）。Apache-2.0。

**当前版本：编译器 `0.55.0`。** 最新发布标签为预发布 `v0.55.0-snapshot-5`
（2026-11-16）；`main` 还含未发布改动，见 [CHANGELOG](CHANGELOG.md)
`[Unreleased]`；未经明确要求不发布新版本。

## 为什么是 Aoxn

- **熟悉语法，原生速度。** Python 风格缩进、`def`、`elif`、`#` 注释、
  `True`/`False`、`and`/`or`/`not`；无分号；生成 C 再编译成原生二进制；实测与
  `clang -O3` 相当。
- **静态类型，更少意外。** 无 int/float 隐式转换、名字不可改型、条件必须
  `bool`、所有路径返回、无不可达代码。严格是特性：确定性、可被 AI 验证。
- **电池自带但边界诚实。** 自写标准库（路线图 31 项中 27 项已实现，4 项明确
  不做并提供替代）、元组、`T | None`、`dict`、泛型、函数指针、
  `raise`/`try`/`except`、f-string 格式化、推导式、`aoxn test`、TOML 包管理、
  两个 API SDK、独立 IDE。
- **零依赖核心。** 编译器库无外部 Rust crate、无 LLVM；唯一外部工具是 clang
  （Rust 互操作可选 rustc）。

## 30 秒上手

```python
# hello.ax
def main() -> int:
    print("hello", 42)
    return 0
```

```bash
aoxn run hello.ax            # 编译并运行
aoxn build hello.ax -o hello # 输出原生可执行文件
aoxn check hello.ax          # 仅类型检查，不调 clang
aoxn c hello.ax              # 打印生成的 C
aoxn test hello.ax           # 运行每个顶层 def test_*（或目录）
aoxn doctor                  # 工具链自检
```

更丰富示例（值、控制流、结构体、`T | None`、元组、推导式）：

```python
def divmod(a: int, b: int) -> (int, int):
    return (a // b, a % b)

def main() -> int:
    q, r = divmod(7, 2)
    nums = [1, 2, 3, 4]
    squares = [x * x for x in nums]          # [1, 4, 9, 16]
    odds = {n: "odd" for n in nums if n % 2 == 1}
    print(q, r)                              # 3 1
    print(squares)
    print(odds["1"] if dict_has(odds, "1") else "none")
    return 0
```

## 开始

前置：构建编译器需 **Rust**（stable）；编译生成 C、链接需 **clang**（PATH 或
`AOXN_CLANG`；`.rs` 互操作用 `AOXN_RUSTC`）。Windows 需 **MSVC Build Tools**
供 clang 链接。编译器库本身零外部依赖；`aoxn-pkg` 包管理有独立锁定依赖；无需
LLVM 库。

```bash
git clone https://github.com/Ryan-178/Aoxn-Programme-Language.git
cd Aoxn-Programme-Language
cargo build --release --locked --bin aoxn
./target/release/aoxn run examples/hello.ax
./target/release/aoxn doctor
```

### 安装发布/预发布版

- **Windows x86_64（一等平台）：** 单文件 `Aoxn-<version>-Setup.exe`；解压到
  `%LOCALAPPDATA%\aoxn`，加入 PATH，运行 `aoxn doctor`；默认不下载，
  `-InstallClang` 启用；`-Console` 无头；`build`/`run` 需 clang + 兼容 MSVC。
- **Linux：** `bash dist/install-linux.sh --prefix "$HOME/.local/aoxn"`，再
  `export PATH="$HOME/.local/aoxn/bin:$PATH"` 与 `aoxn doctor`。需
  Rust/cargo、clang、系统 C 开发；HTTP 另需 rustc、libcurl 开发文件、CA；
  X11 另需 X11/Xft/fontconfig + 显示。不下载工具链。须绝对专用目录；
  `--skip-build`；`--modify-path`。见[安装](docs/install.md)。
- **macOS：** `bash dist/install-macos.sh`（Rust + Apple Command Line Tools）。
  **实验/未发布**；无运行时证据不声明原生成功；Cocoa/HTTP 用可选 Rust 桥。

[平台支持](docs/platform-support.md)为准；[docs/install.md](docs/install.md)
完整说明。

### 平台

**Windows x86_64** 一等；**Linux** 自 v0.46.0 受支持；**macOS** 核心移植验证中
（未发布）。Windows + Linux CI；快照已原生验证 Ubuntu。Alpine/musl、其他
发行版、原生 Wayland 未验证；不声明原生 IDE 包；不声明原生 macOS 成功；[平台支持](docs/platform-support.md)为准。

### Linux HTTP 与 SDK

Linux HTTP 在 `stdlib/net` / `stdlib/net/http` 之外加
`import * from "stdlib/net/http_linux"`，经 Rust 桥用系统 libcurl；不传
`-l winhttp`。Windows 用 WinHTTP；macOS 用 `stdlib/net/http_macos`；自举
CLI 不能加载 `.rs` provider。见 [OpenAI SDK](docs/openai-sdk.md)、
[Anthropic SDK](docs/anthropic-sdk.md)、[平台支持](docs/platform-support.md)。

## 语言速览

- **类型：** `int`、`float`、`bool`、`string`（不可变 NUL 结尾字节；`len`
  即 `strlen`；越界读取 clamp 为 `""`）、`[T; N]` 定长数组（复制；不检查
  下标；不可切片）、`Name` 结构体（复制；构造须每字段按名）、元组
  `(T1, T2, ...)`（结构型；字面量下标读取；无元组相等/迭代）、`dict[V]`
  （字符串键；堆句柄；插入序；查找平均 O(1)；缺失键抛错；`dict_has` 守卫）、
  `T | None`（唯一联合；`is None`/`is not None` 收窄；隐式加宽
  `T -> T | None`）、`fn(A, ...) -> R`、`void`。
- **绑定/控制：** `x = 5` 推断并固定；`x: int = 5`；不可遮蔽；`if`/`elif`/
  `else`；`while`；`for i in range(...)`、`for x in arr`、`for c in s`、
  `for k in d`；`break`/`continue`；`return`；`pass`；多赋值 `a, b = f()`；
  `a if c else b`。
- **函数：** `def f(x: int) -> int`，参数标注，可选尾部默认值，互递归，泛型
  `[T, N]`，`extern def` C FFI，`import`/`from ... import`，命名空间，裸函数
  名即地址。
- **泛型/互操作：** 单态化泛型；`sizeof(T)`、`addr_of(x)`；C extern（固定
  参数；`int`=C `long long`，`bool`=C `int`）；`.rs` 导入（精确标量 ABI）；
  无闭包/类/枚举/`Any`。
- **错误：** `raise "msg"` / `try` / `except [as e]`；`assert`；`exit`；
  `Err` 值通道；无 `??`。
- **不是 Python 或 JS 运行时。** 无真值、隐式转换、`char`、数组切片、关键字
  参数、生成器、`with`、装饰器、stdin。

完整语法见[规范](docs/spec.md)；从零写 `.ax` 以 [AGENTS.md](AGENTS.md)
语言卡为准。

## CLI

```bash
aoxn run app.ax [-- args]      # 编译并运行（build/run 共享可执行缓存）
aoxn build app.ax -o app       # 原生 exe（默认 clang -O3）
aoxn check app.ax              # 仅类型检查，不调 clang
aoxn c app.ax                  # 打印生成的 C（`ir` 已弃用别名）
aoxn test app.ax|dir           # 跑 def test_*；目录跑每个 test_*.ax
aoxn symbols app.ax [--json]   # 大纲/跳转表（不调 clang）
aoxn pkg ...                   # 包管理（beta；TOML aoxn.toml/aoxn.lock）
aoxn doctor [--json]           # 工具链自检
aoxn --json                    # 结构化诊断
```

`--O0`..`--O3`、`-l`/`-L`、`--clang-arg`/`-g`、`--cc-warnings`、`--cpu`、
`AOXN_CLANG`、`AOXN_RUSTC`、`AOXN_HOME`、`AOXN_STDLIB`、`AOXN_NO_CACHE=1`、
`AOXN_CACHE_DIR`。`--backend c` 接受（唯一后端）。TypeScript `.ts`/`.tsx`
子集；`.css` 资源。`check`/`c`/`symbols` 不调工具链；`build`/`run` 需 clang；
`.rs` 另需 rustc。生成 C 可复现；`AOXN_DUMP_C=1`、`AOXN_TIME=1`。C extern
固定参数。

## 标准库与包管理

`import * from "stdlib"`、`import * from "stdlib/<module>"`、`import x`、
`from x import y`、`import * from "path"`。标准库自写 Aoxn；自举关键核心与
独立模块分开。模块含 math/time/datetime/calendar/pathlib/os/glob/json/base64/
hashlib/hmac/bisect/heapq/csv/random/socket/re/shutil/collections/itertools/
net/threading/futures/sys/argparse/logging/unittest、UI（`ui_win`/`ui_x11`，
Cocoa 未发布）、OpenAI/Anthropic SDK。见 [docs/stdlib.md](docs/stdlib.md)。
包管理 `aoxn pkg` / `aoxn install`、`aoxn.toml`、`aoxn.lock`、`aox_modules/`、
注册表（目录/git/HTTP）、PubGrub、锁文件、`--json`。见
[docs/pkg-manager.md](docs/pkg-manager.md)。

## 互操作

- **C：** `extern def`；`-l`/`-L`；生成 C 可查；无 LLVM。非沙箱；错误签名可
  UB。见 [docs/c-compatibility.md](docs/c-compatibility.md)。
- **Rust：** `import "./native.rs"`，rustc `--crate-type staticlib`，精确标量
  ABI（`i64`->`int`、`f64`->`float`、C `char*`->`string`、`void`），不支持
  bool/String/泛型；自举不能加载 `.rs`。见
  [docs/rust-interop.md](docs/rust-interop.md)。
- **TypeScript：** 子集 `.ts`/`.tsx`，非完整 JS；`number` 为 f64。见
  [docs/ts-m1-spec.md](docs/ts-m1-spec.md)。
- **CSS 资源**、**Tailwind 子集**、`--emit-assets`。见
  [docs/css-assets.md](docs/css-assets.md)。

## 自举

`selfhost/` Aoxn 编写的编译器：lexer、parser、typechecker、loader、C emitter、
driver。**固定点**：stage-2 在已测试子集上输出逐字节相同 C 与 object；非完整
等价。CLI 子集；生产入口为 Rust CLI。见 [docs/selfhost.md](docs/selfhost.md)。

## IDE

独立 Tauri 2 + Next.js + Monaco 工作台 `ide/`；驱动真实编译器
（`aoxn check`/`build`/`run`/`symbols --json`，结构化诊断）；终端、包管理
远程、助手。不声明原生 IDE 包；测试独立。见 [docs/ide.md](docs/ide.md)。

## 质量与测试

确定性 C；零依赖核心；畸形输入不 panic（作诊断）；固定种子模糊 + 深度变异；
C parity 与 ABI 门；自举固定点。**本机实际验证（Windows x86_64，clang
23.1.2）：** `cargo test -p aoxn --locked` -> **452 passed, 0 failed**；
`bash run_pkg_tests.sh`（`aoxn-pkg`，Windows）-> **116 passed, 0 failed**。
非安全审计；干净树的 CI 为准；不声称其他总数。自己跑：

```bash
cargo test -p aoxn --locked
cargo test -p aoxn-pkg --locked        # Windows: bash run_pkg_tests.sh
# CI parity: AOXN_TEST_REQUIRE_CLANG=1 ...
cargo test --manifest-path ide/src-tauri/Cargo.toml   # IDE 独立
pnpm --dir ide test && pnpm --dir ide typecheck
python -B tools/check_doc_links.py    # 文档链接审计（不联网）
```

Windows 包测试用 `bash run_pkg_tests.sh`（Smart App Control 绕过）。

## 诚实现状 / 限制

**非沙箱。** 编译/运行不受限；导入读文件；资源写；clang/rustc 编译原生；
程序/FFI/网络/线程有用户权限；缓存可信；不可信项目用系统/容器隔离。
**无通用内存安全**：字符串 NUL 结尾；字符串边界 clamp 但数组/裸内存/FFI 不
检查；`addr_of` 无生命周期/所有权/别名检查；拼接**泄漏**；无 GC；`re` 无
预算；编译递归栈限；random 非密码学；socket 非 TLS。TS 子集非 JS 运行时。
自举子集非完整等价。包管理 beta。平台证据不一；[平台支持](docs/platform-support.md)为准；不声明流行。
见 [SECURITY.md](SECURITY.md)。

## 文档

[规范](docs/spec.md) · [标准库](docs/stdlib.md) · [安装](docs/install.md)
· [平台支持](docs/platform-support.md) · [安全政策](SECURITY.md)
· [Rust 互操作](docs/rust-interop.md) · [C 兼容](docs/c-compatibility.md)
· [包管理](docs/pkg-manager.md) · [IDE](docs/ide.md)
· [自举](docs/selfhost.md) · [变更记录](CHANGELOG.md)
· [贡献](CONTRIBUTING.md) · [行为准则](CODE_OF_CONDUCT.md)。

`docs/` 持续维护；`wiki/` 冻结历史。

## 贡献与社区

欢迎贡献：bug、规范修正、测试、标准库、自举、性能、文档；不必写编译器内部。
阅读 [CONTRIBUTING.md](CONTRIBUTING.md)、[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)；
安全问题按 [SECURITY.md](SECURITY.md) 私下报告，不开公开 issue。在
[Ryan-178/Aoxn-Programme-Language](https://github.com/Ryan-178/Aoxn-Programme-Language)
提 issue/PR。规范仓库 `Ryan-178/Aoxn-Programme-Language`；旧
`AlonechatWorkspace/Aoxn-language` 重定向。AI 辅助贡献遵循 CONTRIBUTING；
保持本文件与指令私有；不要声称是人类；准确署名。

## 许可

[Apache-2.0](LICENSE)。
