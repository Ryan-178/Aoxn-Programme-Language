# Security policy

## English

### Scope and reporting

**Compiler 0.55.0; released as pre-release tag `v0.55.0-snapshot-6`
(2026-12-19).** Fixes target current
0.55.x. The tree carries snapshot 6 (CHANGELOG `[0.55.0-snapshot-6]`): f-string
format specifiers, tuples with multiple assignment, list/dict comprehensions,
the `aoxn test` runner, the hashed dict index, explicit non-escaping references
(`ref`), `TVec`, checked division + wrap-around overflow, `inf`/`nan` literals +
`to_bits`/`from_bits`, `extern def` function-pointer callback parameters,
`set[T]`, struct methods, operator overloading, `with` statements, multiple
array length parameters + `where` constraints, and `enum` tagged unions with
`match` plus `Any`. **Unreleased work on top of snapshot 6** adds closures /
lambdas (`closure(...) -> ...`, `lambda`, C2), lazy generators (`generator[T]`,
`yield`, `for`, `next`, C3), traits/interfaces (`trait`/`impl`, static and
dynamic dispatch, C4 residual), runtime reflection (`TypeInfo`, `ReflectValue`,
dynamic field access, A4), and an opt-in scoped arena (`stdlib/arena`, A3
partial; ordinary strings/dicts still leak and there is no automatic GC).
Windows is
first-class; Linux has an established compiler/stdlib/X11
baseline. The Linux HTTP, installer, socket and doctor changes were natively
validated on 2026-11-16 (PR #11: Ubuntu 22.04/24.04 x86_64, Ubuntu 24.04 ARM64,
macOS, Windows); Alpine/musl and native Wayland remain unverified. See
[platform support](docs/platform-support.md).

Aoxn is source-available under the [MITNC-1.1 license](LICENSE), not an
OSI-approved open-source license; the security process below is unchanged.

Report privately to **[REDACTED]** before disclosure. Include commit,
platform, doctor output, minimal input, commands, behavior and impact; for
miscompilation attach generated C and O0 reproduction. Redact secrets/private
paths and state credit preference. Encryption can be arranged by email.
Targets: acknowledgement in 3 business days, assessment in 10, coordinated
disclosure within 90 days of acknowledgement or when a fix ships, whichever
comes first. Critical issues target urgent fixes; exploitation may require
earlier guidance. Credit needs consent; no bounty.

### Trust boundaries

**Compilation/execution is not a sandbox.** Imports read files, assets write
files, clang generates native code, .rs imports compile a whole Rust file.
Scanning creates bindings, not confinement: ignored inline modules still compile.
Tools/selfhost run use argv, not shell; programs/FFI/network/threads retain user
permissions. Isolate untrusted projects using OS/container controls.
Tool paths, PATH, environment overrides and flags are user configuration.
Writable executable/Rust-artifact caches are trusted and can substitute native
code; never share them with untrusted users. Zero compiler-library dependencies
do not eliminate package-manager, IDE/JS/Tauri, toolchain or system-library risks.

C externs are fixed-arity (a `fn(...) -> ...` parameter is a real C function
pointer); int is C long long, bool is C int. Wrong signatures
can link yet cause UB. Rust bindings accept exact i64/f64/C character pointer/
void pairs, not arbitrary Rust types. Strings are NUL-terminated bytes; string
bounds clamp, arrays/raw memory do not. sizeof/addr_of add no lifetime/ownership/
alias checks; struct parameters remain copies. `addr_of` takes every lvalue: for
a string, a dict or a function pointer it is the 8-byte slot that HOLDS the value
(a store through it re-points the variable), for a `T | None` the tagged carrier,
for a reference variable the object it names; a nullable-rooted lvalue inside a
narrowing branch is still refused. `TVec` (`stdlib/tvec`,
language-gaps A2) stores `sizeof(T)`-byte elements in one contiguous buffer and
copies them with `memcpy`; its indexing is unchecked C-style (an out-of-range
index reaches whatever memory follows), an element address dies at the next
growth, and a `tvec_to_array` of more elements than the vector holds reads past
the buffer — the caller's contract, like array indexing. It is Rust-compiler-only.
A `set[T]` is a hash handle like `dict[V]`: copies share the table, the element
type is int/float/bool/string, a set cannot be indexed, and looking a value up
hashes it with an unkeyed FNV-1a / mix64 (the same collision trade-off as dicts).
An `enum` value is a heap handle whose first word is the variant tag; `match` is
exhaustive and reads only the matched variant's payload fields. `Any` is a
runtime-tagged scalar box (int / float / bool / string); reading the wrong tag
raises through the ordinary error slot (no misread union).
A `ref` parameter or binding
is a CHECKED alias with exactly two guarantees: it cannot
outlive the call it was passed into or the function it was bound in, because
the checker refuses every position that could store or return one (return
types, struct fields, array/tuple/dict elements, cast targets, function-pointer
passage, defaults) and requires the word `ref` at both the call and the
declaration; and a reference binding is proved bound at every use, so no read
or write goes through an uninitialised pointer (a binding made inside a
branch, a loop body or a `try` body is usable only where every path to that
point executed a bind). The second guarantee rests on the checker's exit
verdict, which counts a `try` as leaving only when its body cannot simply
complete and its handler leaves; `break`/`continue` are not tracked, which
can only reject. It adds no runtime check: `ref xs[i]` takes the element's address
after the same UNCHECKED index `xs[i]` uses, re-pointing a reference parameter
inside a callee is invisible to the caller, two references to one object (or a
reference beside the plain variable) can alias, and there is no borrow
checker. Nullables, dicts and function pointers cannot be named, and `extern
def` refuses `ref` (a C out-parameter's width is not Aoxn's `int`). A program
that does not use `ref` emits byte-identical C. Tuple elements are addressed by a
compile-time literal index that is range-checked by the checker (no OOB index
can reach the emitted C), and tuples copy by value like structs. A
comprehension lowers to a generated helper that iterates the SOURCE's own
length (a fixed array's static N, a dict's live key count, or a string through
the same clamped byte accessor `s[i]` uses), so it adds no unchecked access;
captured locals are passed by value. A dict lookup probes an unkeyed FNV-1a
index over the NUL-terminated key, so hostile keys can force collisions and
degrade lookups toward a scan (the classic hash-flooding trade-off); probing
still terminates, the table keeps load <= 1/2, and no access is unchecked.
**Closures / lambdas (unreleased, C2)** capture free outer locals BY VALUE into
a heap environment at creation; outer reassignment is not seen, heap handles
(dict/set/Vec/TVec) still share storage, and environments are never freed. A
`ref` inside a lambda body is refused (a capture is a private copy). `fn(...) ->
...` remains a bare C function pointer for `extern def` callbacks; `closure(...)
-> ...` is an Aoxn-internal two-word value (`code` + `env`), is not accepted by
`extern def`, `to_int` or a C ABI caller, and cannot be coerced to `fn`. A
non-capturing lambda in an expected `fn` context is emitted as an ordinary
static function; a named function coerces to a `closure` of the exact signature.
Raises inside a lambda body propagate through the closure call via the ordinary
error slot. C argument evaluation order is unspecified (as everywhere in Aoxn).
**Generators (unreleased, C3)** keep a heap frame (parameters, locals, loop and
`with`/`try` state) that is never freed; a generator handle is a shared heap
object and `for`/`next` resume it lazily. `with` cleanup runs when the generator
is resumed across the exit or raises; dropping a handle mid-iteration skips
pending cleanup. There is no `send`, `yield from`, explicit `close`, or
suspension across a C callback; errors surface at the consuming `for`/`next`
statement boundary, and a `next(g)` inside a larger expression can step again
before the pending check. **Traits / interfaces (unreleased, C4 residual)** are
compiler-generated heap boxes `{vtable*, copied value}` plus static vtables and
shims; boxes are never freed, copies share the handle, widening copies the
struct, methods take `self` by value, and there is no downcast/runtime type
test. A trait value is opaque; vtables are emitted only from validated `impl`
blocks, and trait-free programs emit no trait machinery. **Reflection
(unreleased, A4)** emits static metadata tables and helpers only when used.
Runtime name/index/kind lookups check the recorded counts and raise through the
ordinary error slot on a miss; `type_size` matches `sizeof(T)` for value types.
`get_field_*`/`set_field_*` cover plain-struct scalar fields; `set_field_*`
requires an lvalue and writes the caller's object (narrowed-nullable roots
refused). `ReflectValue` boxes are never freed: struct/array/tuple boxes are
copies, enum/dict/set/`Any` boxes share handles, and dict/set/`Any` are opaque.
There is no dynamic construction, global type listing, locals/parameter-name/
closure-capture reflection, field-offset query or downcast; reflection of a
function/closure exposes parameter and return types only. **`stdlib/arena` (A3
partial)** is opt-in: only blocks/strings/ABuf buffers built in that arena are
reclaimed by `arena_reset`/`Arena.close`; ordinary `+`/f-strings/`str()`/
`dict`/`set`/`Vec`/`TVec` still leak. Arena pointers die at reset/close (use
afterwards is undefined), there is no escape analysis or borrow checker, a
`raise` payload built in the arena must be copied out with `arena_keep`, and an
arena is single-threaded. `arena_keep` returns ordinary malloc'd memory that is
not freed automatically.
Concatenation leaks; no automatic GC or general memory-safety guarantee exists. Regex lacks a step budget and can take
exponential time; use OS resource limits. Compiler recursion has stack limits.
Malformed source is reported as diagnostics (worst case an `internal` stage),
never a compiler panic; `tests/robustness.rs` pins that with deterministic
fixed-seed fuzz corpora over `compile_to_c`, and `tests/robustness_deep.rs`
mutates nine valid programs (truncation, duplicated lines, spliced fragments)
so the resolver, checker and C emitter see mostly-valid prefixes.
Random is not cryptographic; threads require synchronization. shutil link/depth
guards are not permissions or race-free confinement. Logging writes chosen paths.
Socket is blocking IPv4 TCP, not TLS; MSG_NOSIGNAL/fd0 fixes do not sanitize input.
An f-string format specifier must be literal text: the compiler parses it
(sign/zero/width/precision/kind, or base) and rebuilds the C format from those
fields, so spec bytes never reach the emitted C; width is capped at 1024,
precision at 512, and the selfhost mirror runs the same parse.
`aoxn test` generates a driver in the cache directory and compiles/runs the
entry file's collected tests with the user's permissions, like `run`;
discovery itself reads sources only and needs no clang. Given a directory it
repeats that compile/run for each `test_*.ax` directly inside it, and the file
name filter means it never opens anything else in that directory.

### HTTP, packages and installers

Windows retains WinHTTP. Linux/macOS opt into system libcurl through the shared
http_macos_native.rs Rust bridge. Linux requires `stdlib/net/http_linux`, rustc,
libcurl development/link files and CA certificates; macOS uses
`stdlib/net/http_macos`. Missing providers may fail at link time. Windows needs
neither; selfhost cannot load .rs. The bridge is trusted native code. HTTP(S)
is enabled, certificate/hostname checking remains on, automatic redirects are
disabled, and SDK policy handles credentials above transport. CA/proxy settings
and endpoints remain trust inputs. Plain HTTP lacks TLS confidentiality.
Streaming uses a worker and buffered memory, not a bounded-memory guarantee;
uploads are copied for worker ownership. Redact keys/bodies in logs/dumps.
No new TLS/security audit or native Linux success is claimed.

Package checksum pins unpacked content; tarball_sha256 checks served bytes when
supplied. Missing legacy wire hashes never waive content checks. Warm reuse
excludes only its own index.ax shim. Extraction rejects escapes/absolute paths/
links; containment must hold across host spellings. Untrusted indexes can replace
content and hashes. Plain HTTP registries/trust tiers are not authentication/audits.

Linux installation requires an absolute dedicated prefix, rejects dangerous roots,
copies the whole stdlib without deleting unrelated entries, and treats doctor
failure as fatal. It may overwrite installed files and has no transactional
rollback. Profiles are untouched by default; --modify-path appends safely quoted
PATH to ~/.profile. --skip-build trusts target/release/aoxn without cargo.
The script downloads no toolchains; cargo may fetch locked dependencies. Path
checks do not defeat hostile filesystem races. Windows downloads are opt-in
(-InstallClang), with post-doctor quarantine detection. macOS profile behavior
is separate. Linux local binary archives include checksums, but checksums alone
are not publisher authentication; no archive or release was published here.

IDE filesystem/preview commands are workspace-bounded, but Terminal deliberately
runs a user shell with only initial cwd bounded. A compromised webview can execute
outside the folder; do not expose remotely without authorization. Assistant keys
stay in Rust; previews cap at 16 MiB. CSS output names are checked; URLs do not
control roots. Tailwind does not silently install Node.

### Verification limits

Doctor checks portable modules and native backend/provider source completeness
and runs a smoke program, not every library/TLS/GUI. Optional rustc discovery
does not prove bridge linking. Deterministic C, parity and fixed points cover
finite subsets, not full equivalence or security. CI configuration does not
prove this changed tree ran. The one fresh number is a local test run, not
an audit: on 2026-12-27 (Windows x86_64, clang 23.1.2) `cargo test -p aoxn
--no-fail-fast` passed 536 tests and `bash run_pkg_tests.sh` 116, with 0
failures; the doc-test code block in `emit_gen_next` was fixed after that run
and `cargo test --doc` then reported 0 failures. No other platform was run.
Review lockfiles and rerun audits. The existing IDE glib exception stays in
ide/src-tauri/audit.toml, not newly endorsed by this update.

## 中文

编译器 0.55.0，已发布预发布标签 **v0.55.0-snapshot-6**（2026-12-19），修复当前
0.55.x；树中包含 snapshot 6（CHANGELOG `[0.55.0-snapshot-6]`）：f-string 格式化
说明符、元组/多返回值、列表/字典推导式、`aoxn test` 运行器、字典哈希索引、显式
不可逃逸的引用 `ref`、`TVec`、受检查的除法与回绕溢出、`inf`/`nan` 字面量与
`to_bits`/`from_bits`、`extern def` 的真实 C 函数指针回调参数、`set[T]`、结构体
方法、运算符重载、`with` 语句、多个数组长度参数 + `where` 约束，以及 `enum`
可标记联合 + `match` 与 `Any`。**在 snapshot 6 之上的未发布工作**新增：闭包/lambda
（`closure(...) -> ...`、`lambda`，C2）、惰性生成器（`generator[T]`、`yield`、
`for`、`next`，C3）、trait/接口（`trait`/`impl`，静态与动态分派，C4 剩余部分）、
运行期反射（`TypeInfo`、`ReflectValue`、动态字段访问，A4），以及可选的区域分配器
（`stdlib/arena`，A3 部分解决；普通字符串/dict 仍泄漏，尚无自动 GC）。Windows 为一等平台，Linux 已有编译器/库/X11 基线；
本批 HTTP/安装器/socket/doctor 已由 2026-11-16 PR #11 原生验证（Ubuntu
22.04/24.04 x86_64、Ubuntu 24.04 ARM64、macOS、Windows）；Alpine/musl 与原生
Wayland 仍未验证；Intel macOS 无独立原生证据。
Aoxn 采用[源码可用的 MITNC-1.1 许可证](LICENSE)，并非 OSI 认可的开源许可证；
以下安全流程不变。
漏洞先私信 **[REDACTED]**，附提交/平台/doctor/最小输入/命令/影响，误编译
附 C/O0 复现，脱敏并说明署名，可协商加密。目标 3 工作日确认、10 工作日初评，
确认后 90 天或修复时披露（先到者）；紧急问题优先，利用中可提前提示，署名须同意，无奖金。

**编译执行不是沙箱**。导入读文件、资源写文件，clang/rustc 编译原生代码；扫描器
只生成绑定，被忽略模块仍编译。工具用 argv 非 shell，但程序/FFI/网络/线程有用户权限，
请用系统/容器隔离。路径/环境/链接配置由用户控制；缓存可信可替换原生代码，不可与
不可信用户共享。零编译器依赖不消除其他供应链风险。C extern 固定参数（`fn(...) ->
...` 参数就是真正的 C 函数指针），int=C long long、bool=C int，错误声明可产生 UB；
Rust 只支持精确标量 ABI。字符串 NUL 结尾且边界 clamp，数组/裸内存不检查。
sizeof/addr_of 无生命周期/所有权检查，结构体参数是副本；`addr_of` 接受任意左值：
string / dict / 函数指针取到的是装着值的 8 字节槽（经它 store 会重新指向变量），
`T | None` 取到的是带 tag 的载体，引用变量取到的是它所指的对象；收窄分支内以
nullable 为根的左值仍然拒绝。`TVec`（`stdlib/tvec`，language-gaps A2）把
`sizeof(T)` 字节的元素放进一个连续缓冲、用 `memcpy` 拷贝；下标不检查（越界下标会
读到缓冲之后的内存），元素地址在下次扩容时失效，`tvec_to_array` 取的元素多于向量
持有量会读越界——与数组下标一样是调用方的约定。它是 Rust 编译器专有。`set[T]` 与
`dict[V]` 一样是哈希句柄：副本共享同一张表，元素类型只能是 int/float/bool/string，
不能下标，查找用无密钥的 FNV-1a / mix64（与字典同样的哈希冲突权衡）。`enum` 值是
堆句柄、首字是变体 tag；`match` 必须穷尽，只读所匹配变体的载荷字段。`Any` 是运行时
标记的标量盒（int/float/bool/string），标签不匹配时经普通错误槽 raise（不会误读
union）。`ref` 参数/绑定是**受检查的别名**，恰好保证两件事：活不过被传入的
那次调用或被绑定的那个函数——检查器拒绝一切可能存储或返回引用的位置（返回类型、
结构体字段、数组/元组/字典元素、cast 目标、经函数指针传递、默认值），并要求调用与
声明两端都写 `ref`；以及引用绑定在每个使用点都已证明绑定，不会有读写穿过未初始化
的指针（在分支、循环体或 `try` 体内绑定的引用，只在每条到达路径都执行过绑定的位置
可用）。第二条依赖检查器的「必然退出」判定：`try` 只有在 body 不可能正常走完且
handler 必然离开时才算离开；`break`/`continue` 不追踪，只会多拒、不会放过。它不
新增运行时检查：`ref xs[i]` 与 `xs[i]` 用同一个未检查的下标取地址，在被调函数里重新
指向引用参数对调用方不可见，指向同一对象的两个引用（或引用与原变量并存）可能互为
别名，且没有借用检查。nullable、dict、函数指针不可被引用，`extern def` 拒绝 `ref`
（C 出参的宽度不是 Aoxn 的 `int`）；不用 `ref` 的程序 C 逐字节不变。元组元素只能用
编译期字面量下标读取且由检查器做范围校验（越界下标无法进入生成的 C），元组按值复制；
推导式降为生成辅助函数，按源自身长度迭代（定长数组的静态 N、字典的实时键数，字符串
走与 `s[i]` 相同的 clamp 取字节），不新增未检查访问，捕获的局部按值传入；字典查找用
无密钥的 FNV-1a 索引，恶意键可制造冲突使其退化到接近扫描（经典哈希洪泛权衡），探测
仍会终止、装载率 ≤ 1/2、且不新增未检查访问；**闭包/lambda（未发布，C2）**在创建时
把自由外层局部**按值**复制进堆环境；之后改外层变量不影响闭包，heap 句柄
（dict/set/Vec/TVec）仍共享底层存储，环境永不释放。lambda 体内禁止 `ref`
（捕获是私有副本）。`fn(...) -> ...` 仍是给 `extern def` 回调用的裸 C 函数指针；
`closure(...) -> ...` 是 Aoxn 内部两字值（`code` + `env`），不能交给 `extern def`、
`to_int` 或 C ABI 调用方，也不能转成 `fn`。期望 `fn` 的位置上的非捕获 lambda 会
编译成普通静态函数；具名函数在签名完全相同时隐式转成 `closure`。lambda 体内的
raise 经普通错误槽传播给闭包调用者；C 实参求值顺序未指定。**生成器（未发布，C3）**
的堆帧（参数、局部、循环与 `with`/`try` 状态）永不释放；生成器句柄是共享堆对象，
`for`/`next` 惰性恢复它。`with` 清理在恢复跨过出口或 raise 时运行；中途丢弃句柄
会跳过未完成的清理。没有 `send`、`yield from`、显式 `close`，也不能在 C 回调里
挂起；错误在消费点的 `for`/`next` 语句边界上报，更大表达式里的 `next(g)` 可能在
pending 检查前再次步进。**trait/接口（未发布，C4 剩余部分）**是编译器生成的堆 box
`{vtable*, 拷贝的值}` 加静态 vtable/shim；box 永不释放，副本共享句柄，widen 拷贝
struct，方法按值接收 `self`，没有 downcast/运行时类型测试。trait 值不透明；vtable
只来自已校验的 `impl` 块，不用 trait 的程序不发射 trait 机制。**反射（未发布，
A4）**只在程序使用时发射静态元数据表与 helper。运行期名字/下标/kind 查询会检查
记录的数量，失败经普通错误槽 raise；`type_size` 对值类型等于 `sizeof(T)`。
`get_field_*`/`set_field_*` 只支持普通 struct 的标量字段；`set_field_*` 要求左值
并写回调用方对象（收窄 nullable 根拒绝）。`ReflectValue` 盒永不释放：
struct/array/tuple 是拷贝，enum/dict/set/`Any` 共享句柄，dict/set/`Any` 不透明。
没有动态构造、全局类型列举、局部变量/参数名/闭包捕获反射、字段偏移查询或
downcast；函数/闭包反射只暴露参数与返回类型。**`stdlib/arena`（A3 部分）**是
opt-in：只有该 arena 内构造的块/字符串/ABuf 缓冲会被 `arena_reset`/`Arena.close`
回收；普通 `+`/f-string/`str()`/`dict`/`set`/`Vec`/`TVec` 仍泄漏。reset/close 后
旧指针失效（再用是未定义行为），没有逃逸分析/借用检查，arena 内构造的 `raise`
payload 必须先 `arena_keep`，一个 arena 只供单线程使用；`arena_keep` 返回的普通
malloc 内存不会自动释放。拼接泄漏，无自动 GC/通用内存安全保证。re
无预算可指数耗时、编译递归有栈限，需资源限制；畸形源码一律作为诊断（最差为
`internal` 阶段）上报，绝不 panic 编译器，`tests/robustness.rs` 用固定种子的模糊语料
对 `compile_to_c` 钉住该性质，`tests/robustness_deep.rs` 再对九个合法程序做截断/
重复行/片段拼接变异，让解析后的各阶段也只看到近似合法的前缀；random 非
密码学，线程自己同步，shutil 守卫不是权限/消除竞态，logging 写指定路径，socket 非 TLS。
f-string 说明符必须是字面文本：编译器解析符号/补零/宽度/精度/类型（或进制）后重建
C 格式串，原文不进入生成 C；宽度上限 1024、精度上限 512，自举编译器使用同一解析。
`aoxn test` 在缓存目录生成驱动并像 `run` 一样以用户权限编译/执行入口文件收集到的测试；
发现阶段只读源码、不需要 clang。传入目录时对直接子级里每个 `test_*.ax` 重复该编译/
执行，文件名过滤意味着不会打开该目录里的其他文件。

Windows 保留 WinHTTP；Linux/macOS 显式启用共享 libcurl Rust 桥。Linux 导入
`stdlib/net/http_linux`，需 rustc/libcurl 开发文件/CA；macOS 用
`stdlib/net/http_macos`。漏导入可链接失败，Windows 无需 provider，自举不支持 .rs。
桥为可信原生代码；仅 HTTP(S)，保留证书/主机名校验、禁自动重定向，SDK 管凭据。CA/
代理/端点是信任输入，HTTP 无 TLS。流式线程/缓冲非有界保证，上传复制持有；日志须脱敏。
不声明新安全审计或 Linux 原生成果。包内容与传输摘要分离，旧索引不免内容验证；热复用
只排除自有 shim，解包须内含。不可信索引可改内容与哈希；明文 HTTP/信任层级非认证审计。

Linux 须绝对专用目录，拒危险根，完整复制且不删无关条目；可覆盖且失败不回滚，doctor
失败即失败。默认不改配置，--modify-path 才安全引用追加 ~/.profile；--skip-build 信任
现有 release 程序，无需 cargo。脚本不下载工具链，cargo 可获取锁定依赖；路径检查不防
竞态。Windows 下载 opt-in、自检后检测隔离；macOS 配置行为独立。Linux 本地归档带摘要，
但摘要本身不认证发布者；本次未发布归档或版本。
IDE 文件/预览受限，但 Terminal shell 仅初始 cwd 受限，不可无授权远程暴露；助手密钥留
Rust，预览限 16 MiB。CSS 检查输出名，URL 不控制根；Tailwind 不偷偷装 Node。

doctor 检查源文件并跑小程序，不证明全部库/TLS/GUI；rustc 行不证明可链接。parity/
固定点仅有限子集，非安全审计；CI 配置不证明修改树执行。唯一的新数字是一次本地测试
运行，不是审计：2026-12-27（Windows x86_64，clang 23.1.2）
`cargo test -p aoxn --no-fail-fast` 536 项、`bash run_pkg_tests.sh` 116 项，均 0 失败；
完整跑完后修复了 `emit_gen_next` 的 doc-test 代码块，随后 `cargo test --doc` 报告 0 失败；
未在其他平台运行。须重审
锁文件。glib 例外仍在 ide/src-tauri/audit.toml，本次不重新背书。
