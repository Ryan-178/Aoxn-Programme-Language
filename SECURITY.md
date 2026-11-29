# Security policy

## English

### Scope and reporting

**Compiler `0.55.0`; latest published pre-release `v0.55.0-snapshot-5`
(2026-11-16); fixes target current `0.55.x`.** `main` also carries unreleased
f-string format specifiers, tuples, list/dict comprehensions, hashed dict index,
`aoxn test`, and `T | None` fixes (CHANGELOG `[Unreleased]`); no new version
is released without explicit request. **Windows x86_64 is first-class; Linux is
supported; macOS is an unreleased core port under validation.** The Linux
HTTP/installer/socket/doctor changes were natively validated on 2026-11-16
(PR #11: Ubuntu 22.04/24.04 x86_64, Ubuntu 24.04 ARM64, macOS, Windows);
Alpine/musl and native Wayland remain unverified. See
[platform support](docs/platform-support.md). No new native macOS success is
claimed without runtime evidence.

**Report vulnerabilities privately to `zmjsjsg3@163.com` before disclosure.**
Include commit, platform, `aoxn doctor` output, minimal input, exact commands,
observed vs expected behavior, and impact. **For miscompilation, attach
generated C (`aoxn c`) and an O0 reproduction.** Redact secrets and private
paths; state credit preference. Encryption can be arranged by email. Targets:
acknowledgement within 3 business days, assessment within 10, coordinated
disclosure within 90 days of acknowledgement or when a fix ships, whichever is
first; critical issues target urgent fixes; exploitation may require earlier
guidance. Credit requires consent; no bounty. **No security audit is claimed;
no test totals are asserted here.**

### Trust boundaries

**Compilation and execution are not a sandbox.** Imports read files; CSS
assets write files; clang generates native code; `.rs` imports compile a whole
Rust file. Scanning creates bindings, not confinement: ignored inline Rust
modules still compile. Tools and selfhost `run` use argv, not a shell;
compiled programs, FFI, network access, and threads retain the user's
permissions. **Isolate untrusted projects with OS-level or container controls.**
Tool paths, `PATH`, environment overrides, link flags, and toolchain selection
are user configuration; a stale `AOXN_CLANG`/`AOXN_RUSTC` is a real foot-gun.
Writable executable and Rust-artifact caches are trusted and can substitute
native code; never share them with untrusted users. Zero
compiler-library dependencies does not eliminate package-manager, IDE/JS/Tauri,
toolchain, or system-library risks.

### Memory and language boundaries

**No general memory-safety guarantee.** C externs are fixed-arity; Aoxn `int`
is C `long long`, `bool` is C `int`; wrong C signatures can link yet cause
undefined behavior. Rust bindings accept exact `i64`/`f64`/C-character-pointer/
`void` pairs, not arbitrary Rust types; `bool` is rejected. Strings are
NUL-terminated bytes; string bounds clamp but arrays and raw memory are
unchecked; `\0` truncates string builtins. `sizeof(T)` and `addr_of(x)` add no
lifetime, ownership, or alias checks; struct parameters remain copies;
temporaries, strings, function pointers, dicts, and nullable-rooted lvalues are
rejected for `addr_of`. Tuples copy by value; elements are read by a
compile-time literal index that is range-checked by the checker, so no
out-of-bounds tuple index reaches emitted C. Comprehensions lower to generated
helpers iterating the source's own length with clamped byte access; captures
are by value; no unchecked access is added. **String concatenation leaks; no
GC; no `addr_of` lifetime checking.** A dict lookup uses an unkeyed FNV-1a
index; hostile keys can force collisions and degrade lookups toward a scan
(classic hash-flooding trade-off); probing terminates, load <= 1/2, no
unchecked access. **`re` has no step budget and can take exponential time; use
OS resource limits.** Compiler recursion has stack limits. Malformed source is
reported as diagnostics (worst case `internal`), never a compiler panic;
deterministic fixed-seed fuzz (`tests/robustness.rs`) and deep mutation
(`tests/robustness_deep.rs`, nine valid programs) pin that. Random is not
cryptographic; threads require synchronization; `shutil` link/depth guards are
not permissions or race-free confinement; logging writes chosen paths; socket
is blocking IPv4 TCP, not TLS. **f-string format specifiers must be literal
text:** the compiler parses sign/zero/width/precision/kind/base and rebuilds C
format from those fields; spec bytes never reach emitted C; width capped at
1024, precision at 512; selfhost mirrors the parse. `aoxn test` generates a
driver in the cache directory and compiles/runs the entry file's collected
tests with the user's permissions, like `run`; discovery reads sources only
and needs no clang. A directory argument repeats compile/run for each
`test_*.ax` directly inside it; the filename filter means no other directory
entry is opened. No unsafe augmented assignment or unchecked slice is added.

### HTTP, packages, and installers

**Windows retains WinHTTP.** Linux/macOS opt into system **libcurl** through
the shared `http_macos_native.rs` Rust bridge. Linux requires
`stdlib/net/http_linux`, rustc, libcurl dev/link files, CA certs; macOS uses
`stdlib/net/http_macos`. Missing providers may fail at link time. Windows
needs neither provider; **selfhost cannot load `.rs`.** The bridge is trusted
native code. HTTP(S) only; certificate/hostname checking remains on;
**automatic redirects disabled**; SDK policy handles credentials above
transport. CA bundle, proxy, and endpoint are trust inputs. **Plain HTTP lacks
TLS confidentiality.** Streaming uses a worker and buffered memory, not a
bounded-memory guarantee; uploads are copied for worker ownership; redact
keys/bodies in logs/dumps. **No new TLS/security audit or native Linux success
is claimed.**

**Package manager.** `checksum` pins unpacked content; `tarball_sha256` checks
served bytes when supplied; missing legacy wire hashes never waive content
checks. Warm reuse excludes only its own `index.ax` shim. Extraction rejects
escapes, absolute paths, and links; containment must hold across host
spellings. Untrusted indexes can replace content and hashes; plain-HTTP
registries and trust tiers are not authentication or audits. No secret may
leak into notes, logs, commits, or messages.

**Installers.** Linux requires an absolute dedicated prefix, rejects dangerous
roots, copies the whole stdlib without deleting unrelated entries, and treats
doctor failure as fatal; it may overwrite installed files and has no
transactional rollback; profiles untouched by default; `--modify-path`
appends safely quoted PATH to `~/.profile`; `--skip-build` trusts
`target/release/aoxn` without cargo; no toolchains downloaded; cargo may fetch
locked dependencies; path checks do not defeat hostile filesystem races;
macOS profile behavior separate. Windows downloads opt-in (`-InstallClang`)
with post-doctor quarantine detection; `confirm_present` re-checks binary
after self-test. Linux local binary archives include checksums, but checksums
alone are not publisher authentication; **no archive or release was published
here.** macOS source installer is unreleased.

### IDE

`ide/` is a separate Tauri workspace; root `cargo test` never compiles it.
Filesystem/preview commands are workspace-bounded, but **Terminal deliberately
runs a user shell with only initial cwd bounded**; a compromised webview can
execute outside the folder; do not expose remotely without authorization.
Assistant keys stay in Rust; previews capped at 16 MiB; CSS output names
checked; URLs do not control roots; Tailwind does not silently install Node.
Package panel runs real `aoxn pkg`; `ALLOWED_SUBCOMMANDS` whole surface;
publish/yank/cache/trust/npm-import refused in Rust. `ide_terminal_exec`
bounded only by initial cwd. No native IDE package claimed. Existing IDE
`glib` exception stays in `ide/src-tauri/audit.toml`, not newly endorsed.

### Verification limits

`aoxn doctor` checks portable module sources, native backend/provider source
completeness, and a smoke program, not every library/TLS/GUI; optional rustc
discovery does not prove bridge linking. Deterministic C, C parity, selfhost
fixed point, and `tests/c_emitter_parity.rs` cover finite subsets, not full
equivalence or security. Selfhost covers subsets; production entry point is
Rust CLI. **CI configuration does not prove this changed tree ran.** No fresh security
audit is asserted; local test totals in README are not a security guarantee;
review lockfiles and rerun audits; no missing reference authorizes deleting
user/history artifacts. Wiki is frozen. `docs/` maintained.
`docs/repository-audit.md` records artifact provenance. Report security issues
privately per above.

## 中文

### 范围与报告

**编译器 `0.55.0`；最新发布预发布 `v0.55.0-snapshot-5`（2026-11-16）；修复当前
`0.55.x`。** `main` 另有未发布 f-string 格式化、元组/多返回值、列表/字典推导式、
字典哈希索引、`aoxn test`、`T | None` 修复（CHANGELOG `[Unreleased]`）；未经
明确要求不发布新版本。**Windows x86_64 一等；Linux 受支持；macOS 未发布核心
移植验证中。** 本批 Linux HTTP/安装器/socket/doctor 于 2026-11-16 原生验证
（PR #11：Ubuntu 22.04/24.04 x86_64、Ubuntu 24.04 ARM64、macOS、Windows）；
Alpine/musl、原生 Wayland 未验证。见[平台支持](docs/platform-support.md)。无
运行时证据不声明原生 macOS 成功。

**漏洞先私信 `zmjsjsg3@163.com`，勿公开披露。** 附提交、平台、`aoxn doctor`
输出、最小输入、确切命令、实际与预期、影响。**误编译附生成 C（`aoxn c`）与
O0 复现。** 脱敏并说明署名，可协商加密。目标：3 工作日确认、10 工作日初评，
确认后 90 天或修复时披露（先到者）；紧急问题优先；利用中可提前提示；署名须
同意；无奖金。**不声称安全审计；此处不断言测试总数。**

### 信任边界

**编译与执行不是沙箱。** 导入读文件；CSS 资源写文件；clang 生成原生代码；
`.rs` 导入编译整个 Rust 文件。扫描器只生成绑定，不提供隔离；被忽略的内联
Rust 模块仍编译。工具与自举 `run` 用 argv 非 shell；编译产物、FFI、网络、
线程有用户权限。**不可信项目用系统/容器隔离。** 工具路径、`PATH`、环境覆盖、
链接、工具链选择是用户配置；失效 `AOXN_CLANG`/`AOXN_RUSTC` 是真实陷阱。可写
可执行与 Rust artifact 缓存可信且可替换原生代码；不可与不可信用户共享。零
编译器库依赖不消除包管理、IDE/JS/Tauri、工具链、系统库风险。

### 内存与语言边界

**无通用内存安全保证。** C extern 固定参数；Aoxn `int` 是 C `long long`，
`bool` 是 C `int`；错误 C 签名可链接但 UB。Rust 只支持精确 `i64`/`f64`/C 字符
指针/`void`；`bool` 拒绝。字符串 NUL 结尾；字符串边界 clamp 但数组/裸内存不
检查；`\0` 截断字符串内建。`sizeof(T)` 与 `addr_of(x)` 无生命周期/所有权/别名
检查；结构体参数副本；`addr_of` 拒绝临时值/字符串/函数指针/字典/可空根。
元组按值复制；元素仅编译期字面量下标且检查器范围校验，越界无法进入生成 C。
推导式降为按源长度迭代的生成辅助，字节访问 clamp，捕获按值，不新增未检查
访问。**字符串拼接泄漏；无 GC；`addr_of` 无生命周期检查。** 字典查找用无密钥
FNV-1a；恶意键可制造冲突退化为扫描（经典哈希洪泛）；探测终止、装载 ≤ 1/2、
不新增未检查访问。**`re` 无预算可指数耗时；用资源限制。** 编译递归栈限。
畸形源码一律诊断（最差 `internal`），绝不 panic；固定种子模糊
（`tests/robustness.rs`）与深度变异（`tests/robustness_deep.rs`，九个合法
程序）钉住。random 非密码学；线程自己同步；`shutil` 守卫非权限/消除竞态；
logging 写指定路径；socket 阻塞 IPv4 TCP 非 TLS。**f-string 说明符必须字面
文本：** 编译器解析符号/补零/宽度/精度/类型/进制后重建 C 格式；原文不进
C；宽度 ≤1024、精度 ≤512；自举同解析。`aoxn test` 在缓存目录生成驱动，像
`run` 一样以用户权限编译/执行入口收集的测试；发现只读源码不需 clang。目录
参数对直接子级每个 `test_*.ax` 重复；文件名过滤不打开其他目录项。不新增
不安全复合赋值或未检查切片。

### HTTP、包、安装器

**Windows 保留 WinHTTP。** Linux/macOS 显式启用系统 **libcurl**，经共享
`http_macos_native.rs` Rust 桥。Linux 需 `stdlib/net/http_linux`、rustc、
libcurl 开发/链接、CA；macOS 用 `stdlib/net/http_macos`。漏 provider 可链接
失败。Windows 无需；**自举不能加载 `.rs`。** 桥为可信原生代码。仅 HTTP(S)；
保留证书/主机名校验；**禁自动重定向**；SDK 管凭据。CA/代理/端点是信任输入。
**明文 HTTP 无 TLS。** 流式线程/缓冲非有界；上传复制持有；日志须脱敏。**不
声明新 TLS/安全审计或 Linux 原生成功。**

**包管理。** `checksum` 钉未解包内容；`tarball_sha256` 检服务字节（如提供）；
旧索引不免内容验证。热复用只排除自有 `index.ax`；解包拒逸出/绝对路径/链接；
包含须跨主机拼写。不可信索引可改内容与哈希；明文 HTTP 注册表/信任层非认证
审计。秘密不得进笔记/日志/提交/消息。

**安装器。** Linux 须绝对专用目录、拒危险根、完整复制不删无关、doctor 失败
即失败；可覆盖不回滚；默认不改配置、`--modify-path` 安全引用追加 `~/.profile`；
`--skip-build` 信任 `target/release/aoxn` 无需 cargo；不下载工具链；cargo 可取
锁定；路径检查不防竞态；macOS 配置独立。Windows 下载 opt-in
（`-InstallClang`）自检后检测隔离；`confirm_present` 自检后复查。Linux 本地
归档带摘要但非认证发布者；**未发布归档或版本。** macOS 源码安装器未发布。

### IDE

`ide/` 独立 Tauri；根 `cargo test` 不编译。文件/预览受限，但 **Terminal 仅
初始 cwd 受限地运行用户 shell**；被攻陷 webview 可越界；不可无授权远程暴露。
助手密钥留 Rust；预览 ≤16 MiB；CSS 输出名检查；URL 不控根；Tailwind 不偷装
Node。包管理远程真实 `aoxn pkg`；`ALLOWED_SUBCOMMANDS` 全集；publish/yank/
cache/trust/npm-import 在 Rust 拒绝。`ide_terminal_exec` 仅初始 cwd 受限。不
声明原生 IDE 包。glib 例外仍在 `ide/src-tauri/audit.toml`，本次不重新背书。

### 验证限制

`aoxn doctor` 检源、原生后端/provider 完整性、小程序，不证全部库/TLS/GUI；
rustc 行不证可链接。确定性 C、C parity、自举固定点、`tests/c_emitter_parity.rs`
覆盖有限子集，非完整等价或安全。自举子集；生产入口 Rust CLI。**CI 配置不
证明本次树已跑。** 不声称新安全审计；README 的本地测试数不构成安全保证；
须重审锁文件；无缺失引用授权删除用户/历史 artifacts。wiki 冻结。`docs/`
持续。`docs/repository-audit.md` 记录来源。安全问题按上私报。
