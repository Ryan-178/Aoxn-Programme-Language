# 语言能力缺口分析（language gaps）

> 这份文档回答一个问题：**为什么某些库做不了。**
>
> `docs/stdlib-todo.md` 回答「接下来做什么、按什么顺序」；这份回答
> 「缺的是语言里的哪一条、补上它要付什么代价、解锁了什么」。
> 两条清单（31 个标准库模块 + 15 个第三方库）的可行性判断全部指向这里。

---

## 0. 怎么读

每条缺口用同一个格式写：**缺什么 → 挡住了什么 → 要动哪里 → 代价 → 解锁**。
「要动哪里」给的是**实测的文件清单**，因为 Aoxn 的语言改动成本高度可预测
（见 §4）。

| 缺口 | 一句话 | 直接挡住 |
|---|---|---|
| **A1** ~~没有引用类型~~ —— **unreleased 已落地**（显式、不可逃逸的 `ref` 参数/绑定；值语义仍是默认） | 全值语义，没有 `&T` | 一切「共享可变对象」的**非句柄**形态、push 后递归的 `Vec` 助手、swap/out 参数 |
| **A2** ~~没有 `sizeof`、不能取结构体地址~~ —— **unreleased 已落地**（`sizeof(T)` + `addr_of(x)` + `stdlib/tvec` 的 `TVec`） | 容器只能装 8 字节槽 | 所有非槽位类型的容器（结构体 / 元组 / 嵌套列表） |
| **A3** ~~没有 GC，拼接与 dict 泄漏~~ —— **unreleased 已闭合（普通单线程编译构建）**：`aoxn run/build/test` 默认注入 header-only 保守 mark-sweep GC（`runtime/aoxn_gc.h`，Rust CLI 与自举 CLI/driver 都注入）；普通 `+`/f-string/`dict`/`Vec` 等不可达即回收（含环）；`aoxn c`/手动 clang/`AOXN_NO_GC=1` 构建仍无 GC，线程程序关闭自动 GC，边界见 §A3 | 自动回收（有文档化边界） | 长驻进程与通用 web 框架不再默认泄漏；保守非移动、扫描根、FFI/pin 与线程 latch 仍需遵守（`docs/gc-notes.md`） |
| **A4** ~~没有反射~~ —— **unreleased 已落地**（`TypeInfo` / `ReflectValue` 运行时描述符 + 49 个内建，字段/变体/函数签名查询、运行期字段读写、通用序列化） | 无法在运行期问「这是什么」 | pickle、ORM、fixture 注入；通用 JSON 序列化/对象映射 |
| **B1** ~~没有 `enum` / 可标记联合 / `Any`~~ —— **unreleased 已落地**（`enum` + `match` 穷尽检查 + `Any` 标量盒） | 唯一联合是 `T \| None` | pandas、所有 ORM、numpy dtype |
| **B2** ~~`dict[V]` 单值类型 + **O(n) 查找**~~ —— **unreleased 已落地**（每类型开放寻址索引；单值类型不变） | 「一个设置表，不是一个数据库」 | 大规模映射（会话、路由表、词表） |
| **B3** ~~没有元组 / 多返回值~~ —— **unreleased 已落地**（Rust 编译器；`(A, B)` 类型、`a, b = f()` 解构） | `def f() -> int` 只能返回一个 | 大量自然的 API 形态 |
| **B4** 没有命名空间，`import` 全部合并 | 重名是**硬错误** | 46 个模块的规模化（**v0.43.0 已解决**） |
| **B5** ~~泛型只按 (类型, 长度) 单态化，无约束~~ —— **unreleased 已落地**（多长度参数 `[T; N]`/`[T; M]` + `where T: Ord` 约束） | 长度是类型的一部分 | 通用容器、numpy 分发 |
| **C1** ~~extern 拒绝 fn-ptr 参数~~ —— **unreleased 已闭合**（`fn(...) -> ...` 参数就是真正的 C 函数指针） | ~~但有逃生口（见 §3）~~ | ~~线程~~ ——实际不挡；`qsort` 等回调 C API 直接可调 |
| **C2** ~~没有闭包 / lambda~~ —— **unreleased 已落地**（`closure(...) -> ...` + `lambda` 表达式，按值捕获；`fn` 仍是裸 C 函数指针） | 函数指针只指顶层函数 | 回调生态、携带上下文的高阶函数；装饰器仍未做 |
| **C3** ~~没有 `yield` / 生成器~~ —— **unreleased 已落地**（`generator[T]` + `yield` + `for` / `next(g)`，真正的可恢复惰性帧；自举编译器亦实现） | | itertools 惰性、游标、惰性解析器 |
| **C4** ~~没有类 / 方法 / 接口~~ —— **unreleased 落地了 struct 方法 + `trait`/`impl` 接口**（静态 `where T: Trait` 与动态 vtable 分派）；类/继承/默认方法未做（自举编译器已实现方法与接口） | | unittest fixture、ORM 实体、多态；接口已可写 |
| **C5** ~~没有运算符重载~~ —— **unreleased 已落地**（`def T.op_<name>(self: T, other)` 协议方法；仅 struct 左操作数触发） | | `a + b` 的形状语法、BigInt |
| **C6** ~~没有 `with`~~ —— **unreleased 已落地**（`with <res> as <name>:` + `def T.close(self: T)`，每条出口都 release） | | 确定性资源释放 |
| **D1** ~~argv 缺失~~ **v0.42.0 已闭合** | `argc()` / `arg(i)`，`main` 签名校验 | sys、argparse、CLI（pytest 还差一个运行器，见 stdlib-todo §0.7） |
| **D2** ~~没有线程/同步原语~~ —— **unreleased 已闭合**（`stdlib/threading` + `stdlib/futures`：`thread_spawn/join`、mutex、`fut_parallel`） | 见 §3，线程本身可行 | 线程池、锁、条件变量 |
| **D3** ~~浮点与整数除零都是 UB，无检查~~ —— **unreleased 已闭合**（`ax_idiv`/`ax_imod` 除零 raise、`ax_fdiv` IEEE、`-fwrapv` 溢出回绕） | ~~原生崩溃~~ | 所有数值库 |
| **D4** ~~没有 `inf`/`nan` 字面量，位运算 int-only~~ —— **unreleased 已闭合**（`inf`/`nan` 字面量 + `to_bits`/`from_bits` IEEE 位重解释） | 戳不进 float 的 IEEE 位 | 所有数值库 |
| **D5** ~~float 只能 `%f` 6 位小数~~ **unreleased 已闭合** | f-string 格式说明符 `{x:.2f}` / `{x:g}` / `{n:08x}` / `{n:b}`，selfhost 同步 | 科学计数法、刻度标签已可用 |
| **E1–E8** 语法糖 | 见 §5（E1–E7 均已落地，E8 索引无边界检查按设计保留） | 零散但面广 |

---

## A. 内存与所有权

### A1 没有引用类型 —— **unreleased 已落地（显式、不可逃逸的 `ref`）**

**unreleased 的实现**　走的是本节自己给的两条路里**「显式 `ref`（安全但啰嗦）」**
那条，不是默认引用语义。值语义仍然是默认：`b = a` 是拷贝，传参是拷贝，
`return` 是拷贝。引用只能出现在两个位置——**参数**（`def bump(n: ref int)`）和
**局部绑定**（`r = ref x`）——所以没有借用检查也不会悬垂：一个引用要么活不过
它被传进去的那次调用，要么活不过它所在的那个函数。

```Aoxn
def bump(n: ref int):              # 引用参数：写的是调用方的变量
    n = n + 1

def swap[T](a: ref T, b: ref T):   # T 绑定到「被引用的对象」的类型
    t = a
    a = b
    b = t

def main() -> int:
    x = 1
    bump(ref x)                    # 调用点必须写 ref（两端都要）
    r = ref x                      # 引用绑定
    r = 5                          # 写穿：x 变成 5
    y = 2
    r = ref y                      # 右边的 ref 是「重新指向」
    r = 7                          # y 变成 7，x 还是 5
    return 0
```

规则一览（每一条都是 `type` 阶段的命名诊断，normative 文本在 `docs/spec.md`
§References）：

- **两端都要写 `ref`。** `ref` 参数必须以 `f(ref x)` 调用；`f(x)` 是错误，
  把 `ref x` 交给值参数也是错误。一个可能修改实参的调用，在读者看得见的地方说出来。
- **`ref T` 读作 `T`。** 运算符、下标、字段、循环、推导式都不需要引用形式。
- **可命名的对象**：变量（参数或局部，都和持有它的栈帧同寿）、结构体字段、
  数组元素，以及它们组成的路径（`ref b.pos.x`、`ref xs[i]`）。引用变量转发它
  指向的对象。不可命名：nullable（带 tag 的载体，即使在收窄分支里）、dict
  （本来就是共享句柄）、函数指针（普通值）、`void`；`ref ref T` 不是类型。
- **不逃逸。** 不能被 return、不能放进结构体字段/数组/元组/dict、不能作 cast
  目标、不能经函数指针传递；带 `ref` 参数的函数不能当值用；`ref` 参数不能有默认值；
  `addr_of(r)` 对引用变量拒绝（它已经是地址，转发即可）。
- **绑定**：`r = ref x` 声明或重新指向；其余 `r = e` 都是写穿且类型必须一致。
  `r: ref int = 5` 是错误（引用只能以「绑定到对象」开始生命）。在被调函数里
  重新指向一个引用**参数**，只移动被调函数自己的指针。
- **确定绑定**：引用绑定在每条到达使用点的路径上都必须已绑定。绑定是函数作用域
  的、语言没有确定赋值分析，所以只看作用域表会放过 `if c: r = ref x` 之后在
  分支外 `r = 5`——那是写穿一个未初始化的指针。检查器在函数内追踪「已绑定的
  引用」集合：`if` 的两个分支取交集（必然离开的那支不落地，另一支的绑定保留），
  循环体和 `try` 体里绑定的不外泄。`if c: r = ref x else: r = ref y` 之后照常可用。
  「必然离开」沿用 all-paths-return 的那个判定，而它原先把 `try: pass` /
  `except: return 0` 整体算作离开——body 其实能走完。这条已修（一个 `try` 只有在
  body 只能以 `return`/`raise` 结束**且** handler 必然离开时才算离开），顺带修掉了
  同根的三个问题：非 void 函数可能走到末尾没返回、这种 `try` 之后的 `return 2`
  被误报 unreachable、以及 codegen 那份「只认顶层 `return`」的副本让 `if p is
  None: raise ...` 之后的 `p.x` 报 internal error。详见 CHANGELOG。
- **`extern def` 拒绝 `ref`**：C 的出参宽度由它自己的声明决定（Aoxn `int` 是
  64 位，Win32/CRT 的出参多半不是），`ref int` 会变成一句 C 并不保证的承诺。
  跨 FFI 仍然走 `addr_of(x)` + `load_i64`。
- **`ref` 是上下文词**（和 `dict`/`fn`/`as` 一样 identifier-led）：只有当变量后面
  不可能跟那个 token 时才是运算符，所以结构体、变量、参数、函数仍然可以叫 `ref`。
- **W001** 把写穿算作对绑定的使用；从未再用过的引用绑定照样报告。

表示：对象表示的 C 指针（`long long*`、`struct Point*`、`char**`）。参数按指针传，
每次使用是 `(*r)`，`ref` 实参是 `&obj`。没有运行时、没有新生成的标识符，所以
**不用 `ref` 的程序 C 逐字节不变**。**自举现状**：`ref` 参数、绑定与 `ref x`
表达式已由自举编译器实现（`selfhost/parser.ax` / `typecheck.ax` / `codegen.ax`），
与 Rust 参考在 `tests/selfhost_cli.rs` 的 `ref_ty` / `ref_call` / `ref_binding` /
`ref_expr` / `named` / `ref_name` 用例上逐阶段对齐；只把 `ref` 当名字用的程序在
两个编译器下 C 相同。

**它直接解决的问题**　下面「别名悬垂」那条点名的 v0.39.2 崩溃：一个函数往 `Vec`
里 push **然后递归**，以前没法把活句柄交回去，只能返回 `int`。现在写成
`def f(v: ref Vec, ...) -> int`，`v = vec_push(v, i)` 改写的是调用方的句柄槽
（`ref_vec_push_and_recurse_returns_a_scalar`）。

**有意没做的**：默认引用语义（§6 仍然不建议）；可存储、可返回的引用（那需要
借用检查或 GC，是另一种语言）；`extern def` 上的 `ref`。

**代价　中**（已付出：Rust 侧约 670 行改动，6 个文件；测试 620 行）。
**核心卖点没有削弱**：「无隐式共享」原样保留——`ref` 在两端都必须写出来，
而且存不住。

**原缺口记录（历史）**　`docs/spec.md` 曾写：「There are no references or
pointers yet」。赋值、传参、返回全部按值拷贝（memcpy）。

**当时挡住了什么**

- **一切「多处可见的同一对象」**。唯一的例外是**堆句柄**
  （`dict[V]` 直接是 C 指针；`TableModel`、`FileTable`、`Vec`
  则是携带堆指针的值结构体，不是所有句柄都同一种 C 表示）。
  想让对象可共享，唯一的办法就是把它做成句柄——于是每个容器的
  「是不是同一个东西」语义都不一致。
- **别名悬垂**。这不是理论问题：v0.39.2 的 `0xC0000374` 崩溃
  （`selfhost/typecheck.ax` 的 cycle detector 按值传递 DFS 路径 `Vec`，
  递归时 realloc 释放了所有副本共同指向的缓冲区）**就是这个缺口的直接
  产物**。它潜伏了很久，只因内联扩容预留 8 个槽位、头八次 push 不触发
  realloc 才没炸；换成委托形式就必炸。AGENTS.md 已把它定为「根因」。
- ORM 实体的 identity 缓存、事件监听器表、任何「同一处修改处处可见」。

**当时预估要动哪里**　`src/parser.rs`（`&` 已在位运算符里，要区分前缀/中缀）、
`src/ast.rs`、`src/typecheck.rs`（引用类型不参与拷贝语义）、
`src/codegen_c.rs`（大部分已是指针发射，可能只差赋值处的拷贝抑制）、
`selfhost/parser.ax` + `selfhost/typecheck.ax` + `selfhost/codegen.ax`、
`docs/spec.md`、`tests/pipeline.rs`。

**实际动到的**　`src/ast.rs`、`src/parser.rs`、`src/typecheck.rs`、
`src/codegen_c.rs`、`src/resolve.rs`、`src/ts/parser.rs`（仅让 match 保持完备）、
`selfhost/parser.ax`（最初只有拒绝，引用解析/检查/发射镜像后补）、`docs/spec.md`、
`tests/pipeline.rs`、`tests/selfhost_cli.rs`。没有用 `&` 做前缀：`&` 已经是
中缀位运算符，而 `==` 比 `&` 结合更紧，再让它当前缀会在同一层里纠缠；
`ref` 是一个新词，没有歧义。

**当时的判断（历史）**　「**代价　大**。它会**削弱『无隐式共享』这个核心卖点**。
spec 的设计目标里『strict static typing, value semantics』是与 C++ 类速度并列的；
引入引用要么做成显式 `ref`（安全但啰嗦），要么做成默认引用（那本质上是改语言
的性格）。**建议：保持现状，把『共享 = 堆句柄』写成显式约定。**」——
落地时取了其中的显式 `ref`，「共享 = 堆句柄」作为**默认**约定不变。

### A2 没有 `sizeof`，不能取结构体地址 —— **已落地（unreleased）**

**unreleased 的实现，分两步。**

*第一步，语言原语*：`sizeof(T)`（类型实参，专用 AST 节点，发射
`((long long)sizeof(<C 类型>))`，clang 编译期折叠）+ `addr_of(x)`
（lvalue 专用内建，发射 `((long long)(&<lvalue>))`，复用 `emit_lvalue`）。
没有走原计划的 `ax_sizeof_<Struct>()` 静态函数，也没有给 `as_ptr` 放开
struct——`as_ptr` 的别名语义（cast 不拷贝）保持不动，取址是独立的内建。
`sizeof(void/None)` 是错误；泛型体内 `sizeof(T)` / `sizeof([T; N])` 随实例化
代入（`subst_expr` 即使没有长度参数也遍历嵌套表达式并替换 SizeOf）。

*第二步，容器*：`stdlib/tvec.ax` 的 **`TVec`** —— 任意**一个**类型的可增长
连续数组。每个元素占 `sizeof(T)` 字节，整块放在一个堆缓冲里，用 `memcpy`
搬动。Aoxn 的每种类型都是纯数据（赋值就是拷贝），所以除此之外什么都不需要：
没有构造/析构，没有按类型各写一份的代码。结构体、元组、字符串、bool、
float、nullable、dict 句柄、函数指针、嵌套的 `TVec` 全是同一种写法。

```Aoxn
zero = Point(x=0, y=0)             # 种子：元素类型的任意一个值
tv = tvec_new()
tvec_push(ref tv, Point(x=3, y=4)) # 修改器按引用取向量（A1），没有回写
p = tvec_get(tv, 0, zero)          # 读：把元素拷出来
tvec_read(tv, 0, ref p)            # ... 或直接拷进调用方的变量
```

三条使用规则：

- **修改器取 `ref tv`**。没有 `v = vec_push(v, x)` 可忘，`Vec` 的回写纪律
  在这里不适用（调用点照例要写 `ref`）。
- **「回答一个元素」的函数要一个种子**。Aoxn 没有未初始化的局部变量，结构体
  也没有默认值，所以 `tvec_get(tv, i, seed)` 先把 `seed` 拷进结果、再用元素
  覆盖；传元素类型的任意一个值即可（通常留一个「零记录」反复用）。
  `tvec_read(tv, i, ref x)` 不做这第二次拷贝。直接 `tvec_push(ref tv, None)`
  不行——字面量 `None` 自己的类型没有大小，`T` 会绑到它；要推 `None` 就先
  声明一个 `T | None` 变量再推它。
- **记录排序走键**。结构体没有 `<`，而 `fn(T, T) -> bool` 这种带类型参数的
  函数指针类型无法实例化，所以 `tvec_sort(tv, seed)` 只排可比较的元素
  （int/float/string）；`tvec_sort_keyed(ref tv, ref keys)` 给**任何**向量
  排序：每个元素一个 int 键，放在并行的 `Vec` 里。两个都是稳定的归并排序。

为了让容器对**任何** `T` 都成立，`addr_of` 放开到任意左值（原先只收
int/float/bool/结构体/数组——连 `string` 都收不了，引用变量也被拒）。
取到的是什么由类型决定，调用方必须知道：string / dict / 函数指针取到的是
**装着值的那个槽**（不是 `as_ptr`、不是 `to_int`），`T | None` 取到的是带 tag
的载体，引用变量取到的是它**所指对象**的地址（不是指针自己的槽）。仍然
拒绝：临时量，以及**收窄分支内**以 nullable 为根的左值（那里读是 payload、
写还要置 tag，「它的地址」没有唯一含义；收窄会原地改写 scopes，声明类型在
`self.narrowed` 里，「此刻是否收窄」= 声明为 nullable 而 scopes 里显示的不是）。

**自举现状**：`sizeof` / `addr_of` / `ref` 三者已由自举编译器实现，
`stdlib/tvec` 也在自举覆盖范围内（`tests/selfhost_cli.rs` 的 `tvec_use.ax`
用例在两个阶段与 Rust 参考对齐）。不用这些的程序 C 逐字节不变，不动点
无需镜像（v0.51.0 先例）。测试：`tests/tvec.rs` 三条（全部元素类型 +
扩容 / 数组互转 / 容量；两个排序的稳定性与 1000 个元素；引用、结构体
字段、dict、嵌套、递归），`tests/pipeline.rs` 的 `sizeof_*` / `addr_of_*`，
示例 `examples/tvec_demo.ax`。

**它直接解决的问题**　「`Point` 的列表」就是 `TVec`，不再是 x 槽 + y 槽，
也不必拆成逐个分配的记录；「结构体列表的列表」是 `TVec` 套 `TVec`；按字段
给记录排序是 `tvec_sort_keyed`。`dict[Point]`、`dict[TVec]` 和结构体定长
数组本来就能用，现在和可增长数组凑齐了。

**仍然没有的**（不属于 A2，记在这里免得再问）：非 8 字节标量缓冲（i32/f32
这类没有语言拼写的 dtype，需要位级重解释或算术模拟）；通用比较器 / 键函数
排序（要 `fn(T, T) -> bool` 能实例化，见 B5 / C2）；`for x in tv`（`TVec`
是不带类型参数的结构体，编译器不知道元素类型）；原地改元素字段
（`tv[i].x = 5` 需要可存储的引用或下标运算符，见 A1「有意没做的」与 C5）。
DataFrame 的列存储现在**能搭**（每列一个 `TVec`），但异构单元格要等 B1。

**原缺口记录（历史）**　`docs/spec.md`：「There is deliberately **no `sizeof`** and
no way to take the address of a struct value (`as_ptr` works on a `string`
only).」

**当时挡住了什么**　**任何非 8 字节值的容器。** `Vec` 只能装槽位，所以
「`Point` 的列表」必须拆成 x 槽 + y 槽（`VecVec` 干的就是这件事），
或者指向逐个分配的记录。直接后果：

- numpy 的结构化数组 / 非 8 字节 dtype
- DataFrame 的列存储
- 任何 `Vec[SomeStruct]`（`Vec[T]` 基座本身就得先解决这个）

**代价　小 → 中。解锁　大** —— 原语很小；容器与它的测试、文档是中等工作量。
这是 numpy / Pillow / 通用容器的共同前置。

### A3 没有 GC，字符串拼接与 dict 值永不释放 —— **unreleased 已闭合（普通单线程 Rust 构建；保守 mark-sweep 自动 GC）**

**unreleased 的实现**　`runtime/aoxn_gc.h` 是 header-only 的保守 mark-sweep GC
运行时：由 Rust 编译器在 `src/gc_runtime.rs` 里 `include_str!` 进二进制，写到
系统临时目录的 content-addressed 文件，再在
`src/codegen_c.rs::generate_to_object` 给 clang 加 `-include <header>`。
**生成的 C 文本不变**，所以 `aoxn c`、`c_emitter_parity` 与自举固定点的 C/对象
比较保持逐字节一致。`aoxn run/build/test` 因此默认启用 GC；自举 CLI/driver
在 `selfhost/codegen.ax` 镜像同一注入（`AOXN_NO_GC=1` / `AOXN_GC_RUNTIME`
同样生效）；`AOXN_NO_GC=1` 退回旧分配器，`AOXN_GC_RUNTIME=<path>` 可换
header（开发用）；两者都进可执行文件缓存键。

- **重定向所有分配点**：header 末尾的宏块把生成 C 里的 `malloc`/`realloc`/
  `free`/`calloc` 与 `__builtin_malloc`/`__builtin_realloc`/`__builtin_free`
  重定向到收集器。覆盖 codegen helper（`+`、f-string、`str()`、`s[i]`、切片、
  dict/set/enum/Any/trait 盒、闭包环境、生成器帧、反射盒/错误串）以及 stdlib
  全部 283 个 `malloc`/`realloc`/`free` 站点（`Vec`、`TVec`、`StrBuf`、JSON、
  UI 状态、arena chunks 等）。`ax_err_msg` 改名为被扫描的全局根；
  `CreateThread`/`pthread_create` 包一层 sticky latch（见下）。
- **运行时**：32 字节块头 + 16 字节对齐 payload；根 = 当前线程原生栈（Windows
  x64 TEB `NT_TIB.StackBase`；Linux `__libc_stack_end` / 弱
  `pthread_getattr_np`；macOS `pthread_get_stackaddr_np`）、`_setjmp` 保存的
  callee-saved 寄存器、`ax_err_msg`、显式 root 数组、pinned 块；栈/寄存器/堆
  payload 按**字节步长**扫描（`store_i64` 可写入任意偏移），内部指针解析到块
  基址（arena/JSON/FFI 的 interior string 需要）；迭代标记、非移动（无压缩），
  标记-清除可回收环。自动收集在 `ax_gc_malloc` 顶部当
  `bytes_since_gc >= threshold` 时触发，阈值为 `max(2 × live, 1 MiB)`；
  `ax_gc_collect()` 可在安全点显式回收；`free` 对精确 payload 立即释放，
  `realloc` 保持 libc 语义；`ax_gc_*` 提供 pin/root/stats/线程计数等接口
  （Aoxn 可用 `extern def` 声明 `long long` 签名，完整列表见
  `runtime/README.md`）。
- **线程边界（sticky latch）**：`CreateThread`/`pthread_create` 的包装在调用
  真实 OS API 前设置 `ax_gc_threads_ever=1`，此后整次运行自动 GC 永久关闭；
  `ax_gc_threads_enter/leave` 和 `ax_gc_set_thread_count(n > 1)` 也设置 latch
  并维护协作计数。只有 owner 线程能手动 `ax_gc_collect()`，非 owner 或计数 > 1
  时拒绝（返回 0、累计 skipped）。worker 的分配仍被追踪，join 后 owner 可在
  静止点手动 collect；worker 的栈/寄存器从不扫描。绕过包装的 foreign/Rust
  线程不计数。
- **明确边界**：保守非移动（栈/寄存器里的陈旧指针值可造成 false retention，
  无 compaction）；只扫描被扫描内存中的根（藏在 Rust/OS/非扫描内存或其他线程
  栈里的指针，以及 `as_ptr`/`store_i64` 后没有扫描持有者的裸地址，都需 pin/root；
  未对齐存放的指针能被字节扫描找到，编码/位打包的找不到）；FFI 所有权（外部
  代码不得 `libc-free` Aoxn malloc 的指针，也不能跨收集缓存未 pin 的 Aoxn
  指针）；Rust 桥的 libc 分配（macOS HTTP `leak_bytes`）不回收；无 finalizer
  （`with`/arena 显式清理照常；丢弃的生成器帧会被回收但不跑清理）；
  double-free/UAF 仍是 UB；无 ASan fake-stack，fibers/栈切换不支持；Linux
  pre-2.34 弱 pthread 可能降级为不收集；`aoxn c` + 手动 clang 与
  `AOXN_NO_GC=1` 构建仍是 GC-free（旧行为）；selfhost CLI/driver 也镜像
  注入同一 header（见下）。
- **arena 仍是 opt-in**：`stdlib/arena.ax` 不变，`with arena_new() as a:` /
  `arena_reset` 仍提供确定性区域回收（以及 GC-free 构建里的有界内存）；GC 构建
  里 arena chunks 与 `arena_keep` 拷贝也会被追踪回收，但 reset/close 仍即时
  确定释放，reset 后用旧指针仍是 UB。

```Aoxn
import * from "stdlib/arena"

def render(n: int) -> string:
    with arena_new() as a:
        id = arena_from_int(a, n)
        return arena_keep(arena_concat3(a, "item-", id, ":ok"))
```

**结论**　A3 对**普通、单线程、经编译器 `aoxn run`/`build`/`test` 构建的程序**
（Rust CLI 与自举 CLI/driver 都注入同一 header）已闭合：普通 `+`、f-string、
`str()`、切片、dict/set/enum/Any、Vec/TVec、闭包/生成器/trait/反射等不可达
分配（含环）自动回收，不再需要 arena 才能控制内存。这不是「所有内存都已
完全托管」：边界如上（保守/非移动、扫描根、线程 latch、`aoxn c`/手动 clang/
`AOXN_NO_GC=1` 构建 GC-free、FFI、无 finalizer、UB 依旧）。
测试：`tests/gc_auto.rs`（自动 GC 证据；**8 条通过、0 失败**，完整套件中
15.38 s）与 `tests/gc.rs`（arena 5 条不变，完整套件中 5 通过、0 失败、6.09 s；
历史证据与本次边界见 `docs/gc-notes.md` §5）。2026-12-27 Windows x86_64 /
clang 23.1.2 的完整 `cargo test -p aoxn --locked --no-fail-fast` 为
**544 通过、0 失败、0 忽略**（`tests/pipeline.rs` 264 项）；包管理器
`run_pkg_tests.sh --locked` 116 通过、0 失败；doc-test 0 可运行、0 失败。
运行时自测（`runtime/gc_selftest.c` 14 组 / 2,872 检查，O0/O2/O3 均通过；
`runtime/gc_codegen_smoke.c` 42 检查）记录在 `runtime/README.md`。

**缺什么**　~~无自动 GC；拼接结果与 dict 值永不释放~~ —— 已由上面的自动 GC
取代（`docs/spec.md` §Memory management / §Strings 已同步）；剩余边界见上，
不再是「缺少自动回收」这一项。

**挡住了什么**　曾**挡住长驻进程**：flask 每处理一个请求就拼若干临时字符串，
RSS 单调增长到进程结束。现在单线程 Rust 构建的通用 web 框架不再默认撞上这一条；
多线程服务仍会 latch 掉自动 GC，需要显式收集（join 后由 owner）或 arena/缓冲区
纪律。`web/http_buf.ax` 的预分配字节缓冲区仍是好实践，但不再是唯一出路。

**要动哪里**　实际落点：`runtime/aoxn_gc.h`（新运行时）、`src/gc_runtime.rs`
（嵌入/落盘/开关）、`src/codegen_c.rs::generate_to_object`（`-include` 注入）、
`src/main.rs`（缓存键）、`src/lib.rs`（模块）。不改值表示、不改 stdlib 分配点、
不改生成的 C 文本。早先设想的「保守式 mark-sweep 需改值表示 / shadow stack /
线程注册 / 字节级不变性」由 header 注入 + 栈/寄存器/字节扫描 + 单 owner 线程
latch 绕开。

**代价**　已付：新运行时（header-only C）+ 编译器注入/缓存键 + 测试；持续代价
是**保守与边界**（非移动/可能延迟回收、单 owner、FFI/pin 纪律），不是零成本
的精确 GC。

### A4 没有反射 —— **unreleased 已落地（运行时元数据 + `ReflectValue`）**

**unreleased 的实现**　两个标识符引导的运行时类型和 49 个内建（无需 import）：

- **`TypeInfo`**：不透明的运行时类型描述符（`const struct ax_typeinfo*`），
  `type_of(v)` 返回它；可以比较 `==`/`!=`。`type_name/type_kind/type_size`、
  `field_count/name/kind/type/index`、`variant_count/name/arity/field_name/
  field_kind/field_type/index`、`elem_type`、`array_len`、`tuple_len/type`、
  `fn_param_count/param_type/ret_type` 都是对它的**运行期**查询（描述符在
  元数据表里，不是把常量折进调用点）。
- **`ReflectValue`**：`reflect(v)` 把任意值**按值装箱**成堆句柄（带 `TypeInfo`
  和一份拷贝/共享句柄），可动态遍历：`reflect_type/kind/int/float/bool/str/
  len/field/elem/variant_index/variant_name/variant_field/has_field/is_none/
  unwrap/set_field`。struct/array/tuple 是拷贝；enum/dict/set/Any 是共享句柄，
  dict/set/Any 只描述、不可遍历。
- **运行期字段名读写**：`has_field(v, "name")`、`get_field_{int,float,bool,str}(v,
  "name")`（任意 struct 表达式）、`set_field_*`（必须是 struct lvalue，写回
  调用方；收窄 nullable 根拒绝）。字段名与字段种类在运行期检查，错误是
  **可捕获**的普通 `raise`（缺字段、越界、错误 kind、unwrap None…），首个错误
  获胜并穿过 helper/with；错误的静态用法（错误参数类型/元数/非 struct/临时量/
  `print`/比较）是具名 `type` 诊断。
- **通用序列化示例**：`tests/reflection.rs` 里只用 `reflect` + `ReflectValue`
  写了一个 `json[T]` + 递归 `to_json_text`，覆盖嵌套 struct、struct 数组、
  tuple、nullable、enum 变体（0–2 字段）；这就是 A4 想解锁的「按字段遍历一个
  值」的能力。`TypeInfo` 也可以描述 `closure(...) -> ...` / `fn(...) -> ...`
  的签名（和 C2 合流后的用例）。
- **C 发射**：类型元数据表、`ax_ti_*`/`ax_reflect*` helper 和错误槽**只在程序
  使用反射时**发射（`used_reflect`）；不用反射的程序（即使声明了 struct/enum）
  的 C 逐字节不变，且反射 C 文本跨进程可复现。无新语法（只有两个标识符引导的
  类型名，和 `Any` 一样），元数据按首次使用编号。
- **边界**：`get_field_*`/`set_field_*` 只支持普通 struct 的标量字段；嵌套/
  enum/dict/set/tuple 走 `ReflectValue`。没有动态构造（`new_instance`）、全局
  类型枚举、字段字节偏移内建、locals/参数名/默认值/闭包捕获的反射；`dict`/
  `set`/`Any` 在 `ReflectValue` 里不透明；`ReflectValue` 对 struct 字段取出的是
  独立盒子（写回用 `reflect_set_field` 或 typed `set_field_*`）。完整边界见
  `docs/reflection-notes.md` §5。
- **自举现状**：`TypeInfo`/`ReflectValue` 类型与 49 个反射内建调用已由自举
  编译器实现；`tests/reflection.rs` 的 `selfhost_stage2_supports_reflection`
  用真实 stage-2 CLI 钉住自举与 Rust 参考的逐阶段对齐。测试共 10 条
  （`tests/reflection.rs`）。

**缺什么**　没有任何运行期类型查询：这个值是什么类型、有哪些字段、
这个函数签名是什么。

**挡住了什么**　`pickle`（§2 #10）、所有 ORM（§5 #14/#12）、
pytest 的 fixture 按参数名注入、任何「把对象转成 JSON」或
「从 JSON 还原成对象」的通用实现。

**对冲手段**　**显式注册**：程序自己声明字段清单，
`dump(recs: Vec[Rec])`。这能往返，但不是 Python 的语义。
现存范式见 `stdlib/json.ax`——40 字节带 tag 的 slab。

**代价　大**（需要 codegen 建类型元数据表 + 两种编译器一致）。

---

## B. 类型系统

### B1 没有 `enum`、没有可运行时标记的联合、没有 `Any` —— **unreleased 已落地（`enum` + `match` + `Any`）**

**unreleased 的实现**　三件事都已落地（Rust 编译器）：

- **`enum` 可标记联合**。`enum Shape:` 下每个缩进行是一个 VARIANT
  （`Circle(r: float)` / `Rect(w: float, h: float)` / 无字段的 `Point`）。
  值用**堆句柄** `struct ax_enum_<Name>*`（首字是声明序的 tag，后接各变体的
  union）表示，因此**可以递归**（`enum Tree: Leaf(v: int), Node(l: Tree,
  r: Tree)`）而不需要无限大小。构造是 `Shape.Circle(1.5)`（位置参数，按字段
  声明序）；零字段变体是 `Shape.Point()`。变体字段的**名字**只出现在诊断，
  构造与解构都是位置式的。
- **`match <scrutinee>:`**，`case Variant(a, b):` 臂。scrutinee 必须是 enum；
  臂可写裸名（`Circle`）或带类型前缀（`Shape.Circle`），绑定数必须正好等于
  变体字段数，绑定的名字都是新局部名。**穷尽性检查**：每个变体必须被某个臂
  覆盖（没有 default 臂、没有 fallthrough），漏掉就报 `type` 错误并点名缺失
  的变体；同一变体不能匹配两次。全退出（return/raise）的 `match` 计入所在
  函数的全路径返回。`enum` 值不支持索引、字段访问、`==`、`print`——只能用
  `match` 看。
- **`Any` 运行时标记的标量盒**。`any_wrap(x)` 打包 `int`/`float`/`bool`/
  `string` 之一为 `struct ax_any*`（tag + union）；`any_tag(a)` 返回类型名
  字符串（`"int"` 等），`any_int`/`any_float`/`any_bool`/`any_str` 拆箱，
  标签不匹配时通过普通错误槽 raise（可 `try/except` 捕获）。`Any` 是句柄，
  可以放进数组 `[Any; N]`、字典 `dict[Any]`、结构体字段。数组/字典/结构体
  值本身不能装进 `Any`（只装标量）。
- **自举现状**：`enum` 声明、`match` 语句与 `Any` 类型已由自举编译器实现，
  `tests/selfhost_cli.rs` 的 `enum_decl` / `match_stmt` / `any_ty` 用例在两个
  阶段与 Rust 参考对齐；不用这些的程序 C 逐字节不变。

**原缺口记录（历史）**　v0.40.0 的唯一联合形式是 `T | None`，且 `dict[V]` 的
**值类型只有一个**。

**挡住了什么**　**异构记录在语言层面无法表达**：

- `pandas` 的 DataFrame —— 一列可以混合类型正是它的核心卖点
- 所有 ORM 的行对象 —— 一行数据库记录必然混合类型
- `numpy` 的运行期 dtype 分发
- 任何 `Variant` / `Any` / `object` 语义

**现成的正确范式就在仓库里**：`stdlib/json.ax` 用一个
**带 tag 的 slab**（kind / i64 / f64 / ptrA / ptrB）表达「JSON 值可以是
任意类型」。落地后的 `Any` 正是这个 slab 的语言级形态（单标量 + tag），而
`enum` 是静态、可穷尽检查的带 tag 联合。

**要动哪里**　`src/ast.rs`（新的类型节点）、`src/typecheck.rs`（tag 分支
收窄，与 `is None` 收窄同机制）、`src/codegen_c.rs`（tag 发射）、
自举镜像三件套、`docs/spec.md`。—— 实际改动：`EnumDecl`/`EnumVariant`/
`Stmt::Match`/`Type::Any` 加进 AST，enum 表在 checker 和 emitter 各一份，
`match` 的穷尽性在检查器里；**没有**做「tag 分支收窄」——`enum` 的检查走
穷尽 match 而不是 `is Variant` 窄化。自举镜像已落地（解析/检查/发射三件套）。

### B2 `dict[V]` 是单值类型，且查找是**线性扫描** —— **unreleased 已落地（哈希索引）**

**现状**　每个 `dict[V]` 类型除按插入序的 key/value 数组外，还带一张
**开放寻址索引**（FNV-1a 哈希 + 线性探测，槽存数组下标 +1，装载率保持
≤ 1/2），`ax_dict_find_T` 平均 O(1)；`ax_dict_del_T` 仍是移位并整体
重建索引（删除本来就要 O(n)，语义不变），重新插入的键落在末尾。
Rust 发射器与 `selfhost/codegen.ax` 逐字节一致（`tests/c_emitter_parity.rs`
的 `dict_basics` 用例覆盖）。实测：5000 键字典上 20 万次读取，
本机 i5-1135G7 由 2.8 s 降到 0.27 s（约 10×；端到端含 f-string 构造）。
**单值类型不变**——这不是「多值 dict 」，只是性能。

**曾经的缺什么**　`ax_dict_find_T` 遍历 key 数组比字符串。插入序是保留的
（`for k in d` 按插入序走 key 数组）。

**挡住了什么**　任何超过几百条目的映射。spec 原来的措辞是
「a settings map, not a database」。

**修正一处我此前的判断**　我先前认为 `OrderedDict` 需要自己维护插入序索引
——**不对，底层已经有序了**。`collections.OrderedDict` 的真正成本是
**每次查找 O(n)**，不是保序。现在这个成本也没有了。

**代价　中**（已付出）。
**解锁　大**（会话状态、路由表、词表都受益）。

### B3 没有元组 / 多返回值 —— **unreleased 已落地（Rust 编译器）**

**现状**　`(A, B)` 是结构化的值类型（按元素类型判等，无需声明），
`q, r = f()` 解构返回的元组。刻意收窄：元素用**字面量下标**读取
（`t[0]`，`t[-1]` 为末元素），不支持动态下标、相等比较、`print`、
迭代、切片、逐元素赋值与单元素元组 `(1,)`——每一条都是具名诊断。
C 表示是名字由元素类型令牌派生的 typedef 结构体（`ax_tuple_ui_s`），
沿用既有聚合 sret ABI，跨进程逐字节确定；不用元组的程序 C 不变。
元组类型、解构与多返回值已由自举编译器实现，钉在 `tests/pipeline.rs`
的七个用例里，并在 `tests/selfhost_cli.rs` / `tests/c_emitter_parity.rs`
的对照语料上与 Rust 发射器对齐。

**曾经的缺什么**　函数返回一个值（`docs/spec.md:183`）。
`def f() -> int` 就是整数，没有 `(int, int)`。`raise`/`try` 也只能传
`string` 载荷。

**挡住了什么**

- `a, b = f()`、无临时变量的 swap
- 一次调用取多个结果——**库 API 最自然的形态**
- 「成功时给一个值，失败时给一个错误」的形状；现在只能用 out-slot
  （`docs/spec.md:448`）或 tagged slab 绕
- 科学计算的 `(值, 误差)` 这类返回对

**要动哪里**　`src/ast.rs`（Tuple 节点）、parser、typechecker、
codegen（sret 已有，AGENTS.md 说聚合 ABI 早就是指针+out 指针）。
**自举镜像同理。**

**代价　中。** 它不新造机制，只是把**已经存在的 sret ABI** 提升到源码层。

### B4 没有命名空间 —— **v0.43.0 已解决**

**曾经的缺什么**　`docs/spec.md` 曾写「load another file and **merge it into
one namespace**」，即使写 `import { helper, Vec } from ...` 也注明
「M1 merges all names」。**没有 `lib.sort(...)` 限定**（roadmap 第 4 条）。

**后果比风格问题严重**　**重名是硬错误**：
`src/typecheck.rs:94` → `function 'X' is defined more than once`。

所以**每个 stdlib 模块必须手工给每一个名字加前缀**。这不是猜测，是仓库里
既成的事实：

| 模块 | 前缀 | 顶层函数数 |
|---|---|---|
| `stdlib/ui_draw.ax` | `ui_` / `plat_` | 50 |
| `stdlib/openai/client.ax` | `oa_` | 40 |

加上 `stdlib.ax` 的 `vec_` / `err_` / `out_` / `str_`。
**46 个规划模块 × 每个几十个函数**，靠手写前缀维持，是一条会越来越紧的绳子。

**当时预估的改动面（历史，不是当前待办）**　`src/parser.rs` 的 import 形式、`src/lib.rs`（保留模块身份）、
`src/typecheck.rs`（名字解析加命名空间层）、`src/codegen_c.rs`
（C 符号改名以避免 clang 侧撞名——AGENTS.md 已有 keyword 表，
命名空间前缀是同一机制的扩展）、`selfhost/load.ax` + typecheck + codegen 镜像。

**代价　中～大**。**解锁　最大**：它是 46 个模块的地基。
**当时这项排第一** —— 不是因为它解锁了某个具体的库，而是因为**不做它，
stdlib 每加一个模块都在给未来的自己挖坑**。

**v0.43.0 的解法**　`src/resolve.rs` 在 AST 上做名字解析：每个模块算出自己
的绑定表（导入进来的名字 + `import m` 绑定的命名空间），再把每一处引用改写成
整个程序共享的**扁平名**。typecheck 和 `codegen_c.rs` 看到的仍是从前的扁平
命名空间——**`codegen_c.rs` 一行没改**。

关键设计：**只有被两个及以上模块提供的名字才加前缀**（`ui.button` →
`ui_button`）**或根本不可见**（选择性导入之外的名字）。这样的程序在 v0.43.0
之前根本编译不过，所以**每一个既有程序生成的 C 逐字节不变**，自举固定点因此
天然成立。`import m` + `m.f()` 让两个同名函数共存，手写前缀从此可选。

**没做的部分**（有意留下）：模块对象不是运行时值（`x = m` 是错误）；
`from x import *` 不按 Python 那样跳过下划线私有名（跳过会破坏既有代码）。
自举编译器已实现 `import *`、选择性导入、别名导入与模块限定（`m.f()`），
绑定层在 `selfhost/load.ax`，可见性规则与 Rust 侧对齐。

### B5 泛型只按 (类型, 长度) 单态化，且无约束 —— **unreleased 已落地多长度参数 + `where` 约束**

**unreleased 的实现**　两件事都已落地（Rust 编译器）：

- **多个数组长度参数**。`def zip_sum[T, N, M](a: [T; N], b: [T; M]) -> int`
  里 `[T; N]` 与 `[T; M]` 各自推自己的长度，互不要求相等（`[1, 2]` 和
  `[3, 4, 5]` 可以在同一次调用里出现）。实现方式是 `Type::Array.len` 沿用
  哨兵值但带索引：第 i 个长度参数是 `GENERIC_LEN - i`（第 0 个仍是
  `GENERIC_LEN`，所以所有单长度泛型的哨兵、实例名与发射的 C 都逐字节不变）；
  `FnDecl.len_params: Vec<String>`、`unify`/`subst_type`/`subst_expr`/`mangle`
  都按这个索引各自保存与替换（`len_subst: HashMap<usize, usize>`），上限
  `MAX_LEN_PARAMS = 16`。`_` 下不要把它和 `len_param: Option<String>` 搞混——
  后者已删。
- **`where` 约束**。`def comb[T](a: T, b: T) -> int where T: Ord, T: Print`
  要求在**每次实例化**时具体类型满足能力：`Eq`（int/float/bool/string 或声明
  了 `op_eq` 的 struct）、`Ord`（int/float/string 或 `op_lt`）、`Add` `Sub`
  `Mul` `Div` `Neg`（int/float 或对应 `op_*` 协议方法）、`Mod`（int 或
  `op_mod`）、`Print`（int/float/bool/string）。不满足是 `type` 错误并点名
  约束、参数与类型。约束是**调用方承诺**，不改变 body 内的运算符解析；body
  仍由自己的检查逐实例验证。
- **自举现状**：多个数组长度参数与 `where` 约束已由自举编译器实现，
  `tests/selfhost_cli.rs` 的 `multilen` / `where_clause` 用例在两个阶段与
  Rust 参考对齐。

**原缺口记录（历史）**　`docs/spec.md:158` 的「At most one length parameter
per function」；长度是类型的一部分、泛型按 (类型, 长度) 各编一份；长度参数
只能出现在 header 里。挡住的东西与代价原文如下。

**挡住了什么**

- **变长容器**——`Vec[T]` 基座必须做在堆上，不能是数组
- **签名里有两个不同长度的数组**——仍不支持，这直接塑造了 UI 工具包的
  设计（table/tree 因此接受堆上的 `TableModel` 而不是并行数组）
- **「要求 `T` 可比较」这种约束**——现在只能在实例化时逐个检查，
  所以 `sort[T]` 对 int/float/string 行、对 struct 不行，**写法完全一样，
  结果取决于实例化**。numpy 的 dtype 分发要落地，只能按 dtype 各一个类型
  （`f64arr` / `i64arr`），靠单态化让同一份算法为每种类型各编一遍。

**代价　大**（约束泛型要重写实例化算法和所有调用点的推断）。—— 落地后的
实际改动在 `src/ast.rs`（`len_params`、`constraints`、`generic_len` 哨兵）、
`src/parser.rs`、`src/typecheck.rs`（`unify`/`subst_*`/`mangle`/
`check_constraint`）、`src/testcmd.rs`、`src/resolve.rs` 等；没有改 call site
的推断算法，但约束检查确实接在了实例化处。

---

## C. 抽象与回调

### C2 没有闭包 / lambda —— **unreleased 已落地**

**unreleased 的实现**　新增 `closure(A, ...) -> R` 类型和 `lambda` 表达式。
`fn(...) -> ...` 保持原来的裸 C 函数指针（ABI 不变、`extern` 回调不变）；
闭包是另一个**两字值**：`{ code, env }`，其中 env 是一个堆块，存放创建时
**按值**捕获的外层局部变量。语法两种：

- `lambda x, y: expr`（Python 风格）：参数/返回类型从期望的
  `closure(...) -> ...` 或 `fn(...) -> ...` 取（绑定注解、函数参数、返回类型、
  结构体字段、dict 值、数组元素都会传播期望类型）。
- `lambda (x: int, y: int) -> int: expr`（显式类型）：可独立使用；参数注解和
  `-> R` 都可省略（但有未注解参数时仍需要上下文）。
- 零参数：`lambda: expr` / `lambda () -> R: expr`。lambda 体只能是**一个表达式**；
  多语句请写命名 `def`。

捕获与值语义：

- 自由外层局部变量在**创建时按值复制**进环境；之后改外层变量不影响闭包。
  heap handle（dict/set/Vec/TVec…）仍按普通赋值共享底层存储。
- 收窄的 nullable 捕获当前分支看到的 payload；`ref` 变量捕获其指向对象的**值**。
- lambda 是嵌套作用域：参数可以遮蔽外层局部变量。全局函数/struct/enum 不捕获。
- **lambda 体内禁止 `ref`**：捕获是副本，引用会指向 thunk 的私有副本而不是调用方
  对象；需要可变共享请用 heap handle，或在 lambda 外取引用。
- lambda 体内的调用/除零等若可能 raise，错误槽会传播给闭包的调用者：外层
  `try` 能抓到，未捕获则是普通的报告 + exit 1。

与 `fn` 的关系：具名函数在与 `closure` 签名**完全相同**时隐式转成闭包
（`f: closure(int) -> int = twice`）；**不捕获**的 lambda 在期望 `fn(...)` 的
位置会编译成普通静态函数（可用于 `thread_spawn` 之类）；**捕获**的 lambda
不能当裸 `fn`，会得到具名错误。闭包不能反向转成 `fn`，`to_int` 只接受裸函数指针。

泛型调用先推断非 lambda 实参，再给 lambda 实参具体期望类型（所以
`apply(lambda x: x + 1, 41)` 对 `def apply[T](f: closure(T) -> T, x: T)` 可用）；
只能从自身推断类型参数的 lambda 必须显式标注。

**C 发射**　每个 lambda 站点生成按首次使用顺序编号的静态 helper：thunk
`(void* env, args...)`、可选的环境 struct（捕获按名字排序）和一个工厂（分配并
填充环境）。无捕获闭包不分配。统一的 `struct ax_closure { void (*fn)(void);
void* env; }` 只在程序确实使用闭包时发射，所以不用闭包的程序 C 逐字节不变；
helper 编号/名字与进程无关，可复现。**自举现状**：`lambda` 表达式与
`closure(...) -> ...` 类型已由自举编译器实现，`tests/selfhost_cli.rs` 的
`closure_ty` / `lambda_expr` 用例在两个阶段与 Rust 参考对齐。测试：
`tests/closures.rs` 七条（值捕获/dict 共享、一等值与泛型参数、收窄/ref/
数组副本捕获、raise 传播、具名错误、C 只在使用时发射且稳定）。

**仍然没做的**　装饰器（`@decorator` 语法）、lambda 的语句体/局部变量、按引用
捕获（late binding）。这些都不影响 C2 作为「能携带上下文的回调值」闭合。

**原缺口记录（历史）**　函数指针是一个**裸地址**：无捕获环境。
`cb = handler` 只能指顶层函数。

**挡住了什么**

- 携带上下文的回调（「把这个字典的每项传给函数」里的那个字典）
- **装饰器**
- itertools 的惰性链式运算（`itertools.chain(map(f, xs), ys))`——两种写法都做不了：
  既没有 `map`，也没有能捕获的 `f`
- UI 事件总线只能退化成一个**整数信号**（`ui_connect(c, signal, slot)` +
  `ui_emit(c, signal, kind, a, b)`），让 app 自己 switch 分发——
  **这个设计是被 C2 逼出来的，不是选择**

**当时要动哪里**　全新的闭包转换（词法作用域捕获 → 环境记录）、
codegen 的环境布局、自举镜像。闭包会引入**共享可变状态**，而 Aoxn
的引用（A1，unreleased）是**不可逃逸**的：一个闭包环境必须把捕获到的
引用**存下来**，存到比捕获它的那次调用更久——那正是 A1 的 `ref` 被禁止
做的事。所以闭包捕获的变量怎么算，仍然是个真问题；A1 没有替它回答。

**代价　大。**

### C3 没有 `yield` / 生成器 —— **unreleased 已落地（惰性、可恢复）**

**unreleased 的实现**　新增 `generator[T]` 类型、`yield <expr>` 语句与
`next(g)`；**真正的惰性**：调用生成器函数只分配句柄并保存参数，第一次
`for` / `next` 才开始执行；每次 `yield` 挂起，局部变量、循环计数器与
`with`/`try` 状态都保存在堆帧里，下一次恢复从 `yield` 之后继续。

```Aoxn
def count(n: int) -> generator[int]:
    i = 0
    while i < n:
        yield i
        i = i + 1

def main() -> int:
    for x in count(3):                 # lazy: body runs on each pull
        print(x)                       # 0 1 2
    g = count(2)
    a = next(g)                        # int | None
    if a is not None:
        print(a)                       # 0
    if next(g) is not None:
        pass
    if next(g) is None:
        print("done")                  # exhausted; stays done
    return 0
```

- 语法：`generator[T]`（标识符引导，像 `dict`/`set`；可写 `generator[T] | None`）；
  `yield expr` 是**语句**（表达式位置具名 parse 错误）；`next(g)` 是上下文内建：
  实参静态类型为 `generator[T]` 时返回 `T | None`，否则仍按普通调用解析，用户
  定义的 `def next(x:int)` 可与内建共存。`for x in g:` 迭代生成器，循环变量
  类型为 `T`。
- 生成器判定：返回类型是 `generator[T]` **且函数体含 `yield`**。声明
  `-> generator[T]` 但无 `yield` 的是普通工厂函数（返回一个已有句柄）。落到函数
  末尾或裸 `return` 正常结束（永久 done）；`return <value>` 是错误；生成器不要求
  所有路径 return，但仍检查不可达语句。
- 每个 `yield` 必须可赋给 `T`（`int` 可 widen 到 `int | None`）；`yield` 出现在
  非生成器函数、`ref` 参数、`generator[ref T]`/`generator[void]`、生成器上
  `==`/`len`/索引、生成器上的推导式等都有具名诊断。
- 句柄是共享堆对象（`g2 = g` 共同推进），可作参数/返回值/struct 字段/数组/dict
  值/函数指针/可空；泛型生成器单态化（`def repeat[T](x:T,n:int)->generator[T]`），
  struct 方法、默认参数、`where` 约束都可用。
- `with` 在生成器里按步骤清理（正常、`break`/`continue`、裸 `return`、raise）；
  **边界**：丢弃句柄仍不触发清理（GC 会回收不可达帧，但没有 finalizer），
  resume 退出 `with` 时才释放。
  生成器里的 raise 在**消费点**（`for`/`next`）可被 `try` 捕获，未捕获是普通
  报告 + exit 1；raise 后句柄 done。`try`/`except` 可在生成器体内工作。
- 降级：每个生成器函数一个堆帧 `ax_gen_frame_<c>`（参数 + 全部局部 + 循环/with
  状态），步骤函数 `ax_gen_step_<c>` 用 `switch(state)` → `goto resume_k` 恢复；
  入口点保持原 C 名/签名并返回 `ax_gen*` 工厂。运行时只在存在生成器时发射，
  非生成器程序 C 逐字节不变。**自举现状**：`generator[T]`、`yield`、`next`
  与生成器 `for` 已由自举编译器实现，`tests/generators.rs` 的
  `selfhost_compiler_accepts_and_matches_generator_reference` 用真实 stage-2
  CLI 钉住与 Rust 参考的逐阶段对齐。测试 `tests/generators.rs` 11 条（惰性/
  恢复、next 耗尽、break 后继续、with/try/early return、元素类型与迭代源、
  句柄/泛型/方法、与闭包组合、raise 传播、错误诊断、非生成器 C）。真实遗留
  边界：`generator[ref T]` 仍被类型拒绝，元组/枚举/二维容器生成器继承既有
  元素类型边界，少数生成器诊断在措辞或列号上有差异（见 `docs/selfhost.md`）。

**不在范围**　`send()` 双向生成器、`yield from`、生成器表达式、对生成器的推导式、
显式 `close()`；无 finalizer（不可达帧由 GC 回收，但丢弃句柄不跑清理）；`while`
条件不做 nullable 收窄（手工 `next` 循环用 `for` 或 `if`/guard-return 写法）。
详见 `docs/generators-notes.md`。

**缺什么**　roadmap 第 9 条。

**挡住了什么**　惰性迭代器（`itertools` 的核心卖点）、数据库游标的自然写法、
惰性解析器（bs4 的流式解析）、`pipelines`。

**可做的替代**　**批量返回数组**，或者「显式状态机」——把生成器写成
「一个函数 + 一个携带位置的 state 结构」。UI 工具包的全状态机（`st` 堆块）
就是这种写法的成功范例。

**代价　大**（需要改调用约定、栈帧结构、codegen 全面）。

### C4 没有类 / 方法 / 接口（trait）—— **unreleased 已落地 struct 方法 + trait/接口**

**unreleased 的实现**　`def Type.name(self: Type, ...)` 是顶层函数，名字带
到点号（`Point.norm`）；`p.norm(args)` 按 receiver 的静态类型解析到该函数，
receiver 作为第 0 个参数照常传值（值语义不变；要改调用方对象就返回新值或
用堆句柄）。没有类、没有继承、没有动态分派；generic method 点名拒绝（发射
独立泛型函数）。同名方法按类型唯一。`resolve` 把「receiver 是纯模块路径」
的 `m.f(...)` 仍还原成模块限定调用。下层冗余：checker 把 `<Type>.<name>` 写
进 call_map，codegen 发射普通调用，无运行时；不用方法的程序 C 逐字节不变。
**自举现状**：结构体方法声明与调用已由自举编译器实现，
`tests/selfhost_cli.rs` 的 `method_decl` / `method_call` 用例在两个阶段
与 Rust 参考对齐。

**unreleased 的 trait / 接口**　`trait Shape:` 声明方法签名（只有签名，无函数体、
无默认值/泛型/`ref` 参数，receiver 必须是 `self: Shape`）；`impl Shape for
Circle:` 写该 struct 的实现，方法降级为普通的 `Circle.area` 函数，所以具体
调用仍走原来的 C4 方法路径。

- **静态多态**：`def describe[T](s: T) -> string where T: Shape` 在每个实例化
  点检查 `T` 的具体类型是否 `impl Shape`（trait 值自身也满足），然后按具体
  struct 直接调用；零装箱、零间接调用。`where` 的未知能力名若指向已声明 trait
  就按 trait 约束处理（否则仍是 B5 能力名）。`T := Shape` 的同一个泛型实例
  里方法调用变成动态分派。
- **动态多态**：trait 类型的值是 heap box `{vtable*, value}`；`s: Shape = c`
  在注解 let/赋值/实参/返回值/字段/dict 插入/注解数组字面量处隐式加 box
  （值复制语义保留），`s.area()` 发射 `ax_call_Shape_area(s)` → vtable →
  shim → 具体 `Circle.area`。一个 box 每次 widening 分配一次；拷贝共享
  handle，方法照常按值接收 `self`；不可达后由自动 GC 回收（GC-free 构建里
  不释放；和 enum/dict 一样）。
- trait 值可以放进 struct 字段、数组、`dict[Shape]`、`Shape | None`、tuple；
  接口方法可以接收/返回 trait 值；trait 值是不透明的（只能调用声明的方法，
  没有字段访问/构造/downcast/`==`/`with`/运算符分派）。模块导入（`import *`
  和 `lib.Shape`）都可用。
- 所有错误是具名 `type` 诊断：重复 trait/impl、缺失/多余/签名不符的方法、
  错误 receiver、未知 trait/目标、`where` 不满足、对 trait 值做字段/构造/
  downcast/`with` 等。C 的 vtable/box/shim/`ax_call_*` 只在程序确实声明 trait/
  impl 时发射；不用 trait 的程序 C 逐字节不变。**自举现状**：`trait`/`impl`
  与静态 `where` 约束、动态 vtable 分派已由自举编译器实现，
  `tests/classes_traits.rs` 的 `stage2_selfhost_supports_traits_and_impls`
  用真实 stage-2 CLI 钉住与 Rust 参考的对齐；套件共 13 条。

**仍然没有的**（不属于已实现的方法/接口）　**类、继承、默认方法**、downcast/
运行时类型测试、trait 子类型/泛型 trait 方法/关联类型、enum/标量实现 trait、
trait 方法里的 `ref`、trait 左操作数的运算符分派。详见
`docs/classes-traits-notes.md` §11。接口（同一族类型各自实现一个行为的静态与
动态多态）已闭合 C4 的主体；「类/继承」作为另一个语言设计保留未做。

**原缺口记录（历史）**　只有 `struct` 和自由函数；`TableModel`/`TreeModel`
是指针 struct + get/set 函数的对冲形状。

### C5 没有运算符重载 —— **unreleased 已落地（协议方法 `op_*`）**

**unreleased 的实现**　结构体类型声明协议方法 `def T.op_<name>(self: T,
other: ...) -> R` 后，该类型的左操作数上的运算符就调用它：
二元 `op_add op_sub op_mul op_div op_mod op_pow op_shl op_shr op_and op_or
op_xor`（取 `self` + 另一个操作数）；比较 `op_eq op_ne op_lt op_le op_gt
op_ge`（必须返回 `bool`）；一元 `op_neg op_invert op_not`（`op_not` 必须
返回 `bool`）。**只有 STRUCT 左操作数触发**（无反射方法：`1 + p` 仍是报
错）；内建类型永不重载（`1 + 2.0` 仍是类型错误）。`is/is not/in/not in/
and/or` 永不可重载。checker 把协议方法平坦名写进运算符节点的 call_map，
codegen 发射普通调用；`compute_fn_raises` 为每个被重载的运算符记一个
`#op_<name>` 通配，实现里 raise 仍能展开；不用重载的程序 C 逐字节不变。
**自举现状**：协议方法声明与运算符分派随结构体方法由自举编译器实现。

**原缺口记录（历史）**　`+` 等按语法固定语义；曾担心削弱可验证性——用
「触发条件严格」而非「放松规则」回应：只有显式声明了协议方法的 struct 才
触发。

### C6 没有 `with` / 确定性析构 —— **unreleased 已落地（`with` 语句）**

**unreleased 的实现**　`with <resource> as <name>: <body>`：资源必须是带
`def T.close(self: T)` 的结构体类型，`name` 是新局部名（资源的值）。清理
在每一条出口发射、由内到外：正常走完、`return`（先求结果、存临时、再清理、
再返回）、`raise` 与 pending 错误传播检查、跳出循环的 `break`/`continue`；
资源表达式自己 raise 时（未获得资源）只传播、不跑 body 也不 release；`with`
在 `try` 内 raise 时先 release 再进 handler。`name` 在 body 里被重新赋值也
不影响 release——发射器在进入时把获得的资源存进隐藏槽、关闭的是那个槽。
checker 解析并验证 `close`；`with` body 的全路径退出判定参与外周函数的
all-paths-return / unreachable 检查。无运行时助手；不用 `with` 的程序 C 逐
字节不变。**自举现状**：`with` 语句与出口清理已由自举编译器实现，
`tests/selfhost_cli.rs` 的 `with_stmt` 用例在两个阶段与 Rust 参考对齐。

**原缺口记录（历史）**　roadmap 第 9 条，没有 RAII——加了 `raise` 之后异常
展开期的资源释放是真实泄漏路径；解法是编译器发射清理表。

---

## D. 运行时与平台

### D1 argv 缺失 —— **v0.42.0 已闭合**

**曾缺什么**　`src/codegen_c.rs` 发射 `int main(void)`，入口签名不带参数，
程序无法知道自己被怎么调起来的。

**现状（v0.42.0）**　两个内建取代了 `main` 参数：

```aoxn
def main():
    i = 0
    while i < argc():
        print(arg(i))
        i = i + 1
```

- `argc()` = 被调用时收到的参数个数，**不含程序自身路径**
  （`aoxn run app.ax -- a b` → 2）
- `arg(i)` 0 起算，越界返回 `""`（不 raise，所以 `range(argc())` 循环无需守卫）
- `def main(argc: int)` 现在是**编译错误**并在信息里给出这两个内建
  （v0.41 之前它会过检查、再在 clang 里炸成 `internal`）

**实现方式**　只在程序**用到** `argc()`/`arg()` 时才发射
`int main(int argc, char** argv)` 与两个 argv 全局量；其余程序的 C 文本
逐字节不变。自举编译器也已实现这两个内建，
`tests/selfhost_cli.rs` 的 argv 用例在两个阶段与 Rust 参考对齐。

**解锁**　`sys.argv`（§2 #24）、`argparse`（#25）、CLI 工具。`pytest`
的用例发现还需要一个语言内测试运行器（见下文新增的 G 节）。

### D2 没有线程与同步原语 —— **unreleased 已闭合（`stdlib/threading` + `stdlib/futures`）**

**unreleased 的实现**　语言层本身（线程、mutex、原子）不新增关键字或类型构造
以外的东西；线程能力以标准库形式落地：`stdlib/threading.ax` 提供
`thread_spawn(f: fn(int) -> int, arg)` / `thread_join`（结果经写回，`Thread.result`）、
`mutex_new/lock/unlock/free`、`thread_sleep_ms`；`stdlib/futures.ax` 提供
`fut_submit/fut_wait/fut_result` 与 `fut_parallel(f, args: Vec) -> FutResults`
（最多 `FUT_MAX_THREADS()` 个工作线程，溢出内联执行）。跨平台：Windows 走
`CreateThread` 系列，Linux 走 `pthread` 系列（extern 声明在各自分支）。测试：
`tests/threading.rs`（`threading_and_futures`，spawn/join 返回值、互斥、并行结果）。

**原缺口记录（历史）**　语言层没有 thread / mutex / condition / atomic；
需要 Win32 extern（`CreateThread`、`CreateMutex`、`WaitForSingleObject`、
`SRWLock`、`Interlocked*`）。

### D3 除零与溢出都是未定义行为 —— **unreleased 已闭合（除零检查 + `-fwrapv`）**

**unreleased 的实现**　整数 `/` 与 `%` 发射为检查过的助手 `ax_idiv` / `ax_imod`：
除数为 0 时置错误槽（`ax_err_msg = "division by zero"` / `"modulo by zero"`、
`ax_err_pending = 1`，返回 0），所以能被 `try`/`except` 捕获，未捕获则走普通的
未捕获异常报告 + exit 1（不再硬件崩溃）；`MIN / -1` 回绕为 `MIN`、`MIN % -1` 为 0。
浮点 `/` 发射为 `ax_fdiv`：除数为 0 时给出 IEEE-754 结果（符号取两操作数符号位、
`0.0/0.0` 为 NaN），NaN 透传。三个助手都只在程序里出现除法时才发射，所以**不用
除法的程序 C 逐字节不变**。有符号溢出用 clang `-fwrapv` 定义为二补码回绕（Rust
侧 `generate_to_object` 与 selfhost `gen_emit_object` 都传该旗标）。自举侧
`selfhost/codegen.ax` 同步（`used_div`/`used_fdiv` 旗标、同样的助手文本、
`scan_raise_expr`/`expr_may_raise` 把 `OP_DIV`/`OP_MOD` 记为可抛），
`tests/c_emitter_parity.rs` 覆盖含除法的 `stdlib_use` 时仍然逐字节一致。
测试：`tests/pipeline.rs` 的 `division_by_zero_raises_and_float_division_is_ieee`、
`uncaught_division_by_zero_is_a_clean_exit_one`、`signed_overflow_wraps_deterministically`、
`division_helpers_are_emitted_only_when_used`。

**原缺口记录（历史）**　`docs/spec.md:43`：「Integer division by zero is undefined
(native crash, **no runtime check** — speed first, matching C/C++)」，
有符号溢出同理。浮点侧：`src/codegen_c.rs:2153` 把 `Div` 原样发射成
`"/"`，而 C 里 `0.0/0.0` 是**未定义行为**（不是保证给 NaN）。

**挡住了什么**　**所有数值库**——numpy、scipy、matplotlib 的每一个
归一化、插值、积分、坐标轴缩放都要考虑除零。数组索引也是无检查的
（`docs/spec.md:60`），所以数值代码还要自己防越界。

**当前库层状态**：[`stdlib/math.ax`](../stdlib/math.ax) 仍提供 `fdiv`、
`NaN`/`Inf`/`NInf` 和 `is_nan`/`is_inf`/`is_fin`（测试见
[`tests/math.rs`](../tests/math.rs)）；库层 helper 保留，但原生 `/` 的除零契约
现在也是定义好的。数组索引的无检查状态不在本项内（见 E8）。

### D4 没有 `inf` / `nan` 字面量 —— **unreleased 已闭合（字面量 + `to_bits`/`from_bits`）**

**unreleased 的实现**　`src/lexer.rs` 的 `scan_word` 把两个小写词 `inf` / `nan`
直接词法成浮点字面量（`Tok::Float(f64::INFINITY)` / `f64::NAN`）；`-inf` 是
一元负号作用于 `inf`。大写 `Inf` / `NaN` 仍是普通标识符（`stdlib/math.ax` 用
它们命名函数），仓库里没有程序把 `inf`/`nan` 当变量名。发射走无头文件的
clang 内建：`(__builtin_inf())` / `(__builtin_nan(""))`，`-inf` 即
`-(__builtin_inf())`。**位重解释**由两个新内建给出：
`to_bits(x: float) -> int`（IEEE-754 64 位字，`to_bits(1.0)` =
`4607182418800017408`）与 `from_bits(bits: int) -> float`，发射为 union
pun 助手 `ax_f2bits` / `ax_bits2f`（C99 6.5.2.3p3，无 UB、无头文件），
NaN/payload 与 `-0.0` 的位都原样往返。配合 `stdlib/math.ax` 已有的
`fdiv`/`NaN`/`Inf`/`is_nan`/`is_inf`，数值库现在能自己构造和检查任何 IEEE
值，不再需要 `extern def`。**自举现状**：自举词法器也把 `inf`/`nan`
词法成浮点字面量，`tests/selfhost_cli.rs` 的 `nonfinite_inf` /
`nonfinite_nan` 用例在两个阶段与 Rust 参考对齐；`parse_primary` 里保留的
标识符兜底拒绝分支不被这些用例触及。测试：`tests/pipeline.rs` 的
`inf_nan_literals_and_float_bit_puns`、`bit_pun_builtins_check_their_argument_type`，
`tests/math.rs` 的 `inf-nan-literals`。

**原缺口记录（历史）**　`src/lexer.rs:403` 的 `scan_number` 只接受 `数字 [. 数字]`。
`src/codegen_c.rs:537` 那个 `s.contains("inf")` 是 Rust 侧**打印** f64
常量时的分支，**不是词法支持**。又因为 v0.38.0 的 `& | ^ ~ << >>`
与 `%` 一样**是 int-only**，也**戳不进 float 的 IEEE 位**。

**绕法（历史，仍可用）**

| 目标 | 写法 |
|---|---|
| NaN | `extern def log(x: float) -> float` → `log(-1.0)` |
| `-inf` | `log(0.0)` |
| `+inf` | `-log(0.0)` |

**代价　小**（已付出：lexer 2 行 + 发射 2 个内建 + 自举词法镜像 + 测试）。

### D5 float 只能按 `%f` 打印 6 位小数 — **unreleased 已闭合**

f-string 现在接受格式说明符：float 用 `[sign][0][width][.precision](f|e|E|g|G)`
（`{x:.2f}`、`{x:+10.2f}`、`{x:g}`），int 用 `[sign][0][width](d|x|X|o|b)`
（`{n:08x}`、`{n:o}`、`{n:05b}`）。说明符必须是字面量，解析成结构化字段后
**由编译器重建 C 格式**（说明符文本永不进入生成的 C，见 `src/fmt_spec.rs`）。
`selfhost/`（`parser.ax` 按 depth-0 `:` 切分、`typecheck.ax` 里的
`fmt_parse_*` 与格式化表、`codegen.ax` 的 `ax_fmt_N` 助手）已同步，
`tests/c_emitter_parity.rs` 的 `fstring_format_specs` 钉住逐字节一致。

仍未做：`print` 本身没有格式说明符（只有 f-string 有），多行 f-string 也没有。

---

## E. 语法缺口（便宜，但面广）

这些单条都很便宜，但它们是把 Aoxn 从「能写」推向「好写」的主要阻力。
roadmap 第 1–5 条已经列了，这里补上它们各自**挡了什么**：

| 缺口 | 挡住 | 代价 |
|---|---|---|
| **E1** ~~没有 `**`（幂，右结合）~~ | **v0.51.0 已落地** | — |
| **E2** ~~没有 `in` / `not in` 运算符~~ | **v0.51.2 已落地**（数组元素 / 字符串子串 / dict 键） | — |
| **E3** ~~没有条件表达式 `a if c else b`~~ | **v0.51.0 已落地**（两支必须同类型） | — |
| **E4** ~~没有默认参数值~~ | **v0.51.0 已落地**（由调用点物化） | — |
| **E5** ~~没有字符串索引 / 迭代~~ | **v0.51.2 已落地**，但**没有 `char` 类型**，也没有计划有 | — |
| **E6** ~~没有推导式（list/dict comprehension）~~ | **unreleased 已落地**（自举编译器亦实现，见 `selfhost/parser.ax`） | — |
| **E7** ~~没有 set 字面量 / set 类型~~ —— **unreleased 已落地**（`set[T]`、`{a, b}`、`set_add/has/del/len/clear/union/intersect/diff`；自举编译器亦实现） | ~~去重、集合运算~~ | ~~中~~ |
| **E8** 数组索引无边界检查 | 与 D3 同源，安全靠纪律 | 语言层的检查会让每个循环变慢 |

### E7 没有 set 字面量 / set 类型 —— **unreleased 已落地**

**unreleased 的实现**　`set[T]` 是插入序的堆句柄（和 `dict[V]` 同构：元素数组 +
开放寻址索引，FNV-1a / mix64、线性探测、装载率 ≤ 1/2），`T` 只能是
int/float/bool/string（`resolve_set_elem`，检查器具名拒绝其它类型）。
`{a, b}` 与 `{a}` 是集合字面量（dict 条目必须带 `:`，所以无歧义）；
`s: set[int] = {}` 是空集合（和空 dict 一样需要注解）。`x in s` 测成员，
`for x in s` 按插入序遍历。内建：`set_add(s, x) -> bool`（新增返回 true，
已存在返回 false）、`set_has(s, x) -> bool`、`set_del(s, x) -> bool`、
`len(s)`、`set_len(s)`、`set_clear(s)`、`set_union/intersect/diff(a, b)`（都
返回新集合）。`ref` 拒绝 `set`（它本来就是共享句柄）。C 表示 `struct ax_set_<tok>*`，
辅助函数只在程序里出现 `set` 时才发射，**不用 set 的程序 C 逐字节不变**。
**自举现状**：`set[T]` 类型与集合字面量已由自举编译器实现，
`tests/selfhost_cli.rs` 的 `set_ty` / `set_lit` 用例在两个阶段与 Rust 参考
对齐。测试：`tests/pipeline.rs` 的 `set_literals_membership_and_operations`、
`set_works_in_generics_and_as_a_handle`、`set_rules_are_named_type_errors`。

### E5 的三个结论：`char` 不会有，字节就是单位

v0.51.2 给了 `s[i]`（**一个字节**的字符串）、`s[a:b]` 和 `for c in s`，
但**没有给 `char` 类型，也不打算给**。理由不是省事，是自洽：`len(s)` 从
v0.0 就是 `strlen`，`"中"` 的 `len` 是 3。一个 `char` 类型会和这条既有契约
直接冲突——`len(s[0])` 到底是 1 还是 3？两种答案都有现存程序依赖。所以
**索引和切片的单位一律是字节**，一个 UTF-8 字符就是好几个。

代价要说清楚：非 ASCII 文本的**按字符**操作仍然做不了。`s[i]` 取到的是
某个字节，不是某个字。做 UTF-8 感知的事情（`ui_draw.ax` 的光标定位就是）
仍然要自己数 `utf8_width`。这不是 bug，是和 `len()` 共用的一个决定。

### `not` 的优先级：**已改成 Python**（v0.52.0）

这一条原本记在这里作为「已知偏差」，现在不再是偏差了。

到 v0.51.2 为止，Aoxn 的 `not` 就是 C 的前缀 `!`，比所有比较运算符结合更紧，
所以 `not a in b` 读作 `(not a) in b`，而不加括号的写法是类型错误。现在
`not` 在 **Python 的层级**——比每个比较和位运算都松、比 `and`/`or` 紧——
于是 `not a in b` 就是 `not (a in b)`。`!` 是同一个 token，跟着一起走，两个
拼写永远不会不一致。

两个随之而来的结果，都和 Python 一致：

- `not` **不是 `factor`**，所以 `a * not b`、`-not x` 是**语法错误**。它们
  以前能解析（读作 `a * (!b)`）。
- `not x in s` 里的类型错误现在**指名 `in`**，而不是抱怨 `!` 拿到了非 bool
  ——后者会把读者引到错误的运算符上。

**为什么动它之前先量了爆炸半径**（不是假设）：

- 本仓库里 `!` 从不用作前缀操作符（158 处全部拼作 `not`）。
- 这 158 处里，**零处**的 `not` 后面紧跟比较——而那是唯一一个含义会变的形态
  （`not a == b` 要求 `a` 是 bool，因为 `!` 只接受 bool，而这样的程序这里没有）。
- 63 处位于 `and`/`or` 链中、42 处作用于调用，在两种优先级下**解析结果完全
  相同**。

真正要紧的那条检查是：**不使用该形态的程序，生成的 C 与 v0.51.2 逐字节相同**
（已在七个示例上验证，含 `stdlib_demo.ax` 和 `ui_demo.ax`）。也就是说这个改动
在后端是**不可见**的，直到有程序真写出那个形态。

`selfhost/parser.ax` 必须同步（`parse_not`，位于 `parse_and` 与 `parse_bitor`
之间）。两边文法不一致的编译器，会因为错误的原因通过不动点测试。

### 越界与切片的两条规则

- `s[i]` 越界返回 `""`，**不抛 IndexError**。数组/结构体索引仍然是无检查的
  C 风格（E8），但那里字节是调用方的；编译器自己的字符串 helper 里越界读
  就是**我们**去读别人的缓冲区，所以这里夹住。
- **数组不能切片**。Aoxn 数组是 `[T; N]`，长度在类型里，切出来的结果没有
  类型可写；而且它本来就值语义复制，`b = a` 就是数组的切片。切数组是类型
  错误，并且会说明原因，免得读者跑去 `to_vec`。

---

## 3. 澄清：`extern` 函数指针参数 —— **unreleased 起直接可写**

**更新（unreleased）**　`extern def f(cmp: fn(int, int) -> int) -> int` 现在是
合法的 C 函数指针参数：C 原型用带括号的声明符拼出
`long long (*cmp)(long long, long long)`，调用点直接传函数名（或 `to_int`
还原的地址），所以 `qsort`、Win32 回调、libcurl 的 write callback 都不再需要
`to_int` 中转。原来「用 `int` 传地址」的逃生口仍然有效（`CreateThread` 那样
写也照常编译）。测试见 `tests/c_abi.rs` 的
`extern_callback_parameters_and_qsort`。

**历史记录**　此前 `extern def` 拒绝函数指针参数，

**但错误信息本身就给了逃生口**——它原话是：

> `extern function 'X' cannot take a function-pointer parameter;
> **pass its address as an int**`

所以 `CreateThread` 是**可以**调的：

```Aoxn
extern def CreateThread(attr: int, stack: int, start: int,
                        param: int, flags: int, id: int) -> int

def worker(p: int) -> int:
    # ...
    return 0

tid = to_int(worker)          # v0.40.0：函数的裸地址
h = CreateThread(0, 0, tid, 0, 0, 0)
```

x86-64 上函数指针与数据指针同宽、同寄存器传递，所以把 extern 参数
声明成 `int` 在 ABI 上是通的。**`threading` 因此不受语言阻塞**，
真正缺的是上层同步原语（mutex / condition / 线程池），那些也都能 extern。

> 这一条修正了我在 `docs/stdlib-todo.md` 早前版本里的说法
> （当时写的是「未验证，可能阻塞」）。**线程可行。**

---

## 4. 补语言特性的一般成本模型

Aoxn 是**自举语言**——编译器用自己写的。这让每条语言特性的成本需要考虑两套实现。
下面是可能涉及的文件，不代表每次都必须同时修改：

```
src/lexer.rs  src/parser.rs  src/ast.rs  src/typecheck.rs  src/codegen_c.rs
selfhost/lexer.ax  selfhost/parser.ax  selfhost/typecheck.ax  selfhost/codegen.ax
docs/spec.md  tests/pipeline.rs
```

**代价 ≈ 上列文件里需要动的那几个。** 两个经验：

1. 纯语法或脱糖可能复用既有 AST，但默认值、幂等特性也涉及检查/发射；
   不能仅凭「语法糖」就认定只改 parser。
2. 自举路径上使用的发射行为需要同步 `selfhost/codegen.ax`；未进入该路径
   的新特性可以暂留 Rust-only，但必须记录 stage-2 的覆盖边界。
3. `selfhost_driver_self_compiles` 比较两种构建方式下同一个 selfhost emitter
   的 C/对象，不能证明它与 Rust emitter 逐字节相同。直接比较由
   [`tests/c_emitter_parity.rs`](../tests/c_emitter_parity.rs) 在明确公共子集上
   执行，已知差异另行固定；ABI 由 [`tests/c_abi.rs`](../tests/c_abi.rs) 验证。

两套 emitter 的维护通常会增加成本，但不是每项新语法自动 ×2。当前契约与
已知差异见 [`c-compatibility.md`](c-compatibility.md)。

---

## 5. 按「解锁数量 / 改动成本」排序的建议

| 优先级 | 特性 | 成本 | 解锁 |
|---|---|---|---|
| ~~**1**~~ | ~~命名空间 / 模块限定~~（B4）—— **v0.43.0 已落地** | ~~中～大~~ | 已解锁；手工前缀从此可选 |
| ~~**2**~~ | ~~**`sizeof` + 结构体取址**（A2）~~ —— **unreleased 已落地** | ~~小~~ | 语言阻塞已解除；结构体容器 `TVec` 同批落地（`stdlib/tvec`），A2 闭合 |
| ~~**3**~~ | ~~**float 格式说明符 + `%g`**（D5）~~ —— **unreleased 已落地**（含 selfhost 镜像与逐字节 parity 钉） | ~~小~~ | 数值输出；parity corpus 已覆盖 |
| ~~**4**~~ | ~~**元组 / 多返回值**（B3）~~ —— **unreleased 已落地**（自举编译器亦实现） | ~~中~~ | `(A, B)` 类型 + `a, b = f()` 解构；库 API 的多结果形态已可用 |
| ~~**5**~~ | ~~**argv**（D1）~~ **v0.42.0 已闭合** | 小 | `argc()` / `arg(i)` 落地；sys / argparse 解除阻塞（pytest 还差运行器） |
| ~~**6**~~ | ~~**E6 推导式**~~ —— **unreleased 已落地**（自举编译器亦实现） | ~~小~~ | 列表/字典推导式；结果类型由源决定（列表保持长度、字典保持键序） |
| ~~**7**~~ | ~~`dict` 换哈希/排序数组（B2）~~ —— **unreleased 已落地**（每类型开放寻址索引，插入序与删除语义不变） | ~~中~~ | 会话、路由表、词表的规模；5000 键 20 万次读取约 10× |
| — | ~~**显式引用 `ref T`（A1）**~~ —— **unreleased 已落地**（自举编译器亦实现） | ~~中~~ | 「同一对象多处可见」的非句柄形态；push 后递归的 `Vec` 助手；`swap` / out 参数。值语义仍是默认 |
| ~~**8**~~ | ~~**`enum` / 可标记联合**（B1）~~ —— **unreleased 已落地**（`enum` + `match` 穷尽检查 + `Any` 标量盒） | ~~大~~ | pandas、ORM —— 唯一出路 |
| ~~**9**~~ | ~~运算符重载（C5）~~ —— **unreleased 已落地**（`def T.op_<name>(self: T, other)` 协议方法；仅 struct 左操作数触发） | ~~中~~ | numpy 语法、BigInt |
| ~~**10**~~ | ~~闭包（C2）~~ **unreleased 已落地**（`closure(...) -> ...` + `lambda`，按值环境；`fn` 仍是裸 C 指针）；~~生成器（C3）~~ **unreleased 已落地**（`generator[T]` + `yield`，惰性可恢复帧）；~~trait 接口（C4）~~ **unreleased 已落地**（`trait` + `impl`，静态 `where` 与动态 vtable 分派）；类/继承/默认方法仍未做 | ~~大~~ | 回调、高阶函数、惰性迭代器、接口多态；装饰器与类/继承仍另算 |

**第 1–7 项都已落地**：前六项是「小到中」的功能改动且互相独立，第 7 项是
字典查找性能；A1 的显式 `ref` 随后落地（它不在这张表里，因为本节当初的建议
是「保持现状」——落地的是其中的显式形式，不是默认引用语义）。随后 C4 的
struct 方法、C5 的运算符重载、C6 的 `with`、B5 的多长度参数 + `where` 约束
也都落地（见上文各节）；第 8 项（enum / 可标记联合 + `Any`）也已落地。
第 10 项里的闭包（C2）、生成器（C3）、trait 接口（C4 主体）也已落地；
剩余大项是类/继承/默认方法、装饰器，以及 A4 反射的若干边界（见上文）。
A3 的自动 GC 已在普通单线程 Rust 构建落地（边界见 §A3），`stdlib/arena`
保留为 opt-in 的确定性区域分配器。

---

## 6. 明确不建议补的

写在这里，免得反复讨论：

| 提议 | 为什么不做 |
|---|---|
| **隐式 int/float 转换** | 会摧毁「无隐式混合」这条确定性卖点（Aoxn 的设计核心）。要混就写 `to_float` / `to_int`。 |
| **默认引用语义** | 等于改掉 Aoxn 的性格。A1 落地的是**显式**的 `ref`：参数和绑定上写出来才有引用，`b = a` 仍是拷贝——默认语义这一条没有动（见 A1）。 |
| **GPU / CUDA 绑定** | 没有任何相邻的东西。pytorch 已判定不做（stdlib-todo §5 #11）。 |
| **数组边界检查** | 每个循环都要付钱，而 Aoxn 的定位是「安全靠纪律 + 编译器可验证」。C 语义一致。 |
| **隐式转换的运算符重载** | 见 C5：可以加，但触发条件必须严格限制，否则 `+` 的语义变得不可静态判定。 |

---

## 7. 相关文档

- [`stdlib-todo.md`](stdlib-todo.md) —— 46 个库的排期与可行性；本文档是它的「为什么」
- [`spec.md`](spec.md) —— 语言规范；本文档标注的 roadmap 条目对应它的 1–9 条
- [`selfhost.md`](selfhost.md) —— 历史评估及当前源码/测试入口；§4 区分固定点与直接 parity
