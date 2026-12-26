# Aoxn

**Statically typed. Python-style indentation. Compiled to native code through C.**

[English](#english) · [中文](#中文)

## English

> **Compiler 0.55.0** · latest pre-release [`v0.55.0-snapshot-6`](https://github.com/Ryan-178/Aoxn-Programme-Language/releases/tag/v0.55.0-snapshot-6) (2026-12-19) · [MITNC-1.1](LICENSE) (source-available)

Aoxn is an AI-native compiled language. It keeps Python-like indentation, `def`, `elif`, `#` comments and f-strings, adds strict static typing, and compiles through ISO C with external **clang**. The Rust compiler library has **zero external Rust crate dependencies and no LLVM dependency**; package-manager dependencies are locked separately.

Snapshot 6 gathers the recent language work: `enum` tagged unions with exhaustive `match`, `Any`, `set[T]`, struct methods, operator overloading, `with` cleanup, multiple array-length parameters and `where` constraints, explicit non-escaping references (`ref`), `TVec`, integer division/remainder checks with wrap-around overflow, `inf`/`nan` literals, f-string format specifiers, tuples and multiple assignment, comprehensions, a hashed `dict`, and the `aoxn test` runner. See the [CHANGELOG](CHANGELOG.md) for details.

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

### Language at a glance

- **Values and types:** `int`, `float`, `bool`, `string` (immutable NUL-terminated bytes), fixed arrays `[T; N]`, value-copy structs and tuples, `dict[V]` (insertion-ordered, average O(1) lookup), `set[T]` (int/float/bool/string elements), `enum` tagged unions, nullable `T | None`, function pointers, and `Any` (runtime-tagged scalar boxes).
- **Functions and generics:** annotated parameters, optional return annotation, trailing defaults, mutual recursion; monomorphized generics with type parameters, one or more array-length parameters, and `where` capability constraints (`Eq`, `Ord`, arithmetic, `Mod`, `Print`); struct methods `def Type.name(...)` and `op_*` operator overloading.
- **Syntax:** Python-style blocks and comments; `if`/`elif`/`else`, `while`, `for`, `break`/`continue`, `match`; list, dict and set comprehensions; tuples and multiple assignment; conditional expressions; f-strings with format specifiers; `with` blocks.
- **Strictness and errors:** no implicit `int`/`float` conversion or truthiness; bindings keep their type and cannot be shadowed; every non-void path must return; unreachable statements are rejected; `match` must be exhaustive. Errors use `raise`/`try`/`except`, `assert`, `exit`, and `Err` result values.
- **Systems and interop:** `sizeof(T)`, `addr_of(x)`, explicit `ref` aliases; `extern def` C FFI with function-pointer callback parameters; `.rs` imports compiled with rustc; a TypeScript `.ts`/`.tsx` subset front end; and a `.css` asset pipeline.

### Install and platforms

- **Windows x86_64 (first-class).** Download `Aoxn-0.55.0-Setup.exe` from [Releases](https://github.com/Ryan-178/Aoxn-Programme-Language/releases) and double-click it, or pass `-Console` for a scripted install. By default it installs to `%LOCALAPPDATA%\aoxn`, adds `aoxn` to `PATH`, and finishes by running `aoxn doctor`. It downloads no toolchain by default; `-InstallClang` opts in. clang and MSVC Build Tools are still required to build and link your programs.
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

Use `--O0` through `--O3` for clang optimization (default `O3`), `-l`/`-L` for link inputs, and `--json` for machine-readable diagnostics (for example, `aoxn run bad.ax --json`). `check`, `c`, and `symbols` do not invoke clang or rustc. `build` and `run` need clang, plus rustc for `.rs`; `test` discovers tests without clang, then builds and runs them like `build`.

Tool overrides are `AOXN_CLANG` and `AOXN_RUSTC`; `AOXN_HOME` and `AOXN_STDLIB` select paths; `AOXN_NO_CACHE=1` disables the build/run cache, and `AOXN_CACHE_DIR` relocates it.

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

This needs rustc, libcurl development/link files, and CA certificates. rustc propagates `-lcurl`; do not pass `-l winhttp`. Omitting the provider can produce unresolved `aoxn_http_*` symbols at link time, not a guaranteed runtime error. macOS uses `stdlib/net/http_macos`; Windows keeps WinHTTP and `-l winhttp` without an extra provider. The selfhost CLI cannot load `.rs` providers. See the [OpenAI](docs/openai-sdk.md) and [Anthropic](docs/anthropic-sdk.md) SDK docs.

### Safety and scope

- **Not a sandbox.** Compiling and running Aoxn code uses your user permissions. Imports read files, the asset pipeline writes files, `.rs` imports compile a whole Rust file, and FFI, network and threads are not isolated. Run untrusted projects inside OS or container isolation.
- **Memory model.** There is no GC, and string concatenation leaks. Strings are NUL-terminated bytes; out-of-range indexing returns an empty string and slices clamp to bounds. Arrays and raw memory are unchecked. `addr_of` performs no lifetime checks; `TVec` element addresses expire on growth. `dict`, `set` and `enum` values are shared heap handles (`set` elements are int/float/bool/string; `Any` boxes scalars only). `ref` guarantees only non-escape and definite initialization: there is no borrow checker, and indexing through a reference is unchecked.
- **Untrusted input and tooling.** Malformed source is expected to produce diagnostics, never a compiler panic; fixed-seed fuzz suites pin this for the lexer, resolver, checker and C emitter. Regex has no step budget. Writable caches and tool paths are trusted configuration.
- **Self-hosting is a subset.** The Rust CLI remains the production entry point. Selfhost parity and fixed-point checks cover subsets, not full equivalence. Namespace/selective imports, defaults, `sizeof`/`addr_of`, tuples, comprehensions, `ref`, `set`, methods, operator overloading, `with`, multiple array-length parameters, `where`, `enum`/`match`, `Any`, `TVec`, `.rs`/CSS imports, and `test`/package commands are outside the selfhost surface and are clearly refused. See [selfhost notes](docs/selfhost.md).
- **Out of scope.** Classes/inheritance/traits, closures/lambdas, generators, GC and reflection are not part of the language; array bounds remain unchecked by design. The TypeScript front end is a subset, not a JavaScript runtime.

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

Snapshot 6 release validation (2026-12-19, Windows x86_64, clang 23.1.0): **490 compiler tests passed, 0 failed** (including 264 in `tests/pipeline.rs`) and **116 package-manager tests passed, 0 failed**. This is one machine's test record, not a security audit. See the [CHANGELOG](CHANGELOG.md) for CI coverage.

### License

Aoxn's original code and documentation are source-available under the [MIT + No Capture License (MITNC-1.1)](LICENSE), not an OSI-approved open-source license. It grants MIT-style rights to use, copy, modify, distribute and sell the work, except to Excluded Parties defined by the license's conduct-based rules. The [official MITNC-1.1 text](https://github.com/the-shop/mitnc/blob/v1.1/LICENSE) is the reference. Third-party components keep their own licenses (see [IDE third-party notices](ide/THIRD-PARTY-NOTICES.md)).

### Documentation

| Topic | Documents |
|---|---|
| Language | [Language specification](docs/spec.md) · [Language gaps and roadmap](docs/language-gaps.md) |
| Libraries and tools | [Standard library](docs/stdlib.md) · [Package manager](docs/pkg-manager.md) · [IDE](docs/ide.md) |
| Platforms and interop | [Installation](docs/install.md) · [Platform support](docs/platform-support.md) · [Rust interop](docs/rust-interop.md) · [C compatibility](docs/c-compatibility.md) · [Selfhost](docs/selfhost.md) |
| Project | [Security policy](SECURITY.md) · [Changelog](CHANGELOG.md) · [License (MITNC-1.1)](LICENSE) |

`docs/` is maintained. `wiki/` is frozen historical material.

---

## 中文

> **编译器 0.55.0** · 最新预发布 [`v0.55.0-snapshot-6`](https://github.com/Ryan-178/Aoxn-Programme-Language/releases/tag/v0.55.0-snapshot-6)（2026-12-19）· [MITNC-1.1](LICENSE)（源码可用）

Aoxn 是一门 AI 原生编译语言。它保留 Python 风格的缩进、`def`、`elif`、`#` 注释与 f-string，同时采用严格的静态类型；编译器由 Rust 编写，先生成 ISO C，再调用外部 **clang** 编译并链接。编译器库**不依赖任何外部 Rust crate，也不依赖 LLVM**；包管理器的依赖单独锁定。

snapshot 6 汇总了近期语言工作：带穷尽 `match` 的 `enum` 可标记联合、`Any`、`set[T]`、结构体方法、运算符重载、`with` 自动清理、多数组长度参数与 `where` 约束、显式非逃逸引用（`ref`）、`TVec`、整数除法/取余检查与回绕溢出、`inf`/`nan` 字面量、f-string 格式说明符、元组与多重赋值、推导式、哈希 `dict`，以及 `aoxn test` 测试运行器。详见[变更日志](CHANGELOG.md)。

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

### 语言速览

- **值与类型：** `int`、`float`、`bool`、`string`（不可变的 NUL 结尾字节串）、定长数组 `[T; N]`、值复制的结构体与元组、保持插入顺序且平均 O(1) 查找的 `dict[V]`、`set[T]`（元素限 int/float/bool/string）、`enum` 可标记联合、可空 `T | None`、函数指针，以及只装箱运行时标量的 `Any`。
- **函数与泛型：** 参数必须标注类型，返回类型可省略，支持尾随默认参数与相互递归；泛型单态化，支持类型参数、一个或多个数组长度参数与 `where` 能力约束（`Eq`、`Ord`、算术、`Mod`、`Print`）；支持结构体方法 `def Type.name(...)` 与 `op_*` 运算符重载。
- **语法：** Python 风格的块与注释；`if`/`elif`/`else`、`while`、`for`、`break`/`continue`、`match`；列表、字典与集合推导式；元组与多重赋值；条件表达式；带格式说明符的 f-string；`with` 块。
- **严格性与错误：** 不做 `int`/`float` 隐式转换，条件必须是 `bool`，没有隐式真值判断；绑定类型固定且不可遮蔽；所有非 void 路径必须返回；拒绝不可达语句；`match` 必须穷尽。错误处理使用 `raise`/`try`/`except`、`assert`、`exit` 与 `Err` 结果值。
- **系统与互操作：** `sizeof(T)`、`addr_of(x)`、显式 `ref` 别名；`extern def` C FFI（支持函数指针回调参数）；`.rs` 导入（由 rustc 编译）；TypeScript `.ts`/`.tsx` 子集前端；`.css` 资源管道。

### 安装与平台

- **Windows x86_64（一等平台）：** 从 [Releases](https://github.com/Ryan-178/Aoxn-Programme-Language/releases) 下载 `Aoxn-0.55.0-Setup.exe` 并双击安装，脚本安装可传 `-Console`。默认安装到 `%LOCALAPPDATA%\aoxn`，把 `aoxn` 加入 `PATH`，最后运行 `aoxn doctor`。默认不下载工具链，`-InstallClang` 才显式启用；编译和链接程序仍需 clang 与 MSVC Build Tools。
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

`--O0` 到 `--O3` 选择 clang 优化级别（默认 `O3`），`-l`/`-L` 传递链接参数，`--json` 输出机器可读诊断（如 `aoxn run bad.ax --json`）。`check`、`c`、`symbols` 不调用 clang/rustc；`build`、`run` 需要 clang，`.rs` 另需 rustc；`test` 的发现阶段不需要 clang，随后像 `build` 一样编译并运行。

`AOXN_CLANG`/`AOXN_RUSTC` 指定工具，`AOXN_HOME`/`AOXN_STDLIB` 指定路径，`AOXN_NO_CACHE=1` 禁用构建/运行缓存，`AOXN_CACHE_DIR` 迁移缓存目录。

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

这需要 rustc、libcurl 开发与链接文件以及 CA 证书。`-lcurl` 由 rustc 自动传递，不要传 `-l winhttp`。漏导入 provider 可能在链接时留下未定义的 `aoxn_http_*` 符号，并不保证变成运行时错误。macOS 使用 `stdlib/net/http_macos`；Windows 保持 WinHTTP，无需额外 provider，仍传 `-l winhttp`。自举 CLI 无法加载 `.rs` provider。见 [OpenAI](docs/openai-sdk.md) 与 [Anthropic](docs/anthropic-sdk.md) SDK 文档。

### 安全与边界

- **不是沙箱。** 编译与运行 Aoxn 代码均使用当前用户权限。导入会读取文件，资源管道会写文件，`.rs` 导入会编译整个 Rust 文件，FFI、网络与线程同样不受隔离。运行不可信项目请使用操作系统沙箱或容器。
- **内存模型。** 没有 GC，字符串拼接会泄漏。字符串是以 NUL 结尾的字节串，越界索引返回空串，切片边界会夹取；数组与裸内存不检查下标。`addr_of` 不做生命周期检查；`TVec` 元素地址在下次扩容后失效；`dict`、`set` 与 `enum` 是共享堆句柄（`set` 元素限 int/float/bool/string，`Any` 只装箱标量）。`ref` 只保证不可逃逸与必定已初始化：没有借用检查器，经引用做下标同样不检查。
- **不可信输入与工具链。** 畸形源码应作为诊断上报，不能令编译器 panic；固定种子的模糊测试套件已覆盖词法器、解析器、类型检查器与 C 生成器。正则没有步数预算。可写缓存与工具路径属于受信配置。
- **自举只覆盖子集。** 生产入口仍是 Rust CLI；自举实现与固定点、直接 C 比较只覆盖部分功能，并非全功能等价。命名空间/选择性导入、默认参数、`sizeof`/`addr_of`、元组、推导式、`ref`、`set`、方法、运算符重载、`with`、多数组长度参数、`where`、`enum`/`match`、`Any`、`TVec`、`.rs`/CSS 导入，以及 `test` 与包管理命令都在自举范围之外，会被明确拒绝。见[自举文档](docs/selfhost.md)。
- **不在范围内。** 类/继承/trait、闭包/lambda、生成器、GC 与反射不属于该语言；数组边界按设计仍不检查。TypeScript 前端只是子集，不是 JavaScript 运行时。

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

snapshot 6 发布验证记录（2026-12-19，Windows x86_64，clang 23.1.0）：**编译器 490 项通过、0 失败**（其中 `tests/pipeline.rs` 264 项），**包管理器 116 项通过、0 失败**。这是单机测试记录，不是安全审计；CI 覆盖情况见[变更日志](CHANGELOG.md)。

### 许可证

Aoxn 原创代码与文档采用 [MIT + No Capture 许可证（MITNC-1.1）](LICENSE) 授权，属于源码可用许可，并非 OSI 认可的开源许可证。除许可证按行为规则明确排除的主体外，授予使用、复制、修改、分发与销售等 MIT 式权利；以[官方 MITNC-1.1 原文](https://github.com/the-shop/mitnc/blob/v1.1/LICENSE)为准。第三方组件保留各自许可证（见 [IDE 第三方声明](ide/THIRD-PARTY-NOTICES.md)）。

### 文档

| 主题 | 文档 |
|---|---|
| 语言 | [语言规范](docs/spec.md) · [语言缺口与路线图](docs/language-gaps.md) |
| 库与工具 | [标准库](docs/stdlib.md) · [包管理器](docs/pkg-manager.md) · [IDE](docs/ide.md) |
| 平台与互操作 | [安装](docs/install.md) · [平台支持](docs/platform-support.md) · [Rust 互操作](docs/rust-interop.md) · [C 兼容性](docs/c-compatibility.md) · [自举](docs/selfhost.md) |
| 项目 | [安全政策](SECURITY.md) · [变更日志](CHANGELOG.md) · [许可证（MITNC-1.1）](LICENSE) |

`docs/` 持续维护；`wiki/` 是已冻结的历史材料。
