# Saqima 语言 Review 与整改计划

> 状态：Review 完成，整改未开始
> 日期：2026-11-30
> 范围：语言设计、编译器前端/后端、标准库、工具链、AI agent 适配性、构建缓存
> 方法：阅读 `draft/`、`docs/`、`crates/`、`examples/`、`libs/saqima-network`，并用当前工作树中的 `saq` 做定向复现。未修改任何现有代码。
> 结论：**构建/缓存基础设施是强项；语言本体仍是原型。当前状态不适合 AI agent 高效开发，需要一次明显的“减法 + 补地基 + 解耦”。**
>
> 后续审核：2026-12-02 的全量测试与安全审核见 [`AUDIT-2026-12-02.md`](AUDIT-2026-12-02.md)，包含 20+ 个已复现缺陷与修复清单。

---

## 0. 摘要

### 0.1 一句话结论

**这个仓库最强的部分是 build/cache/manager；语言本体目前还是一个“高级特性很多、但核心不完整”的研究原型。**

现在这个仓库更像“一个很完整的编译器周边生态在等一门语言”，而不是“一门语言带着它的工具链”。

### 0.2 三个问题要分开回答

| 问题 | 结论 | 原因 |
|---|---|---|
| 用 Saqima 写 AI agent | **不行** | 没有标准库、字符串构造、集合、JSON/HTTP/TLS、闭包；连正常服务都难写 |
| 让 AI agent 写 Saqima | **现在不高效** | 语法新颖、标准库缺失、safe code 可 UB、check 与 build 不一致、文档漂移 |
| 给 agent 团队做共享构建缓存 | **有潜力，且是当前最强部分** | ActionKey、CAS、lease/pin、GC、server/client、worker sandbox 都是真实现；但需解耦和硬化 |

### 0.3 最危险的八个问题

1. **safe code 可以直接 UB**：非穷尽 `match` 读取未初始化值；数组越界无检查。
2. **Copy 与 Drop 没有互斥**：带 `Drop` 的纯标量 struct 仍被视为 Copy，可能 double-drop。
3. **check 绿不等于 build 绿**：match guard、函数值等通过 check，但在 codegen 阶段报 unsupported。
4. **effects 是 ambient thread-local**：签名只说明“需要 effect”，不说明“用哪个 handler”；spawn 的 task 不继承 handler；缺 handler 运行时 exit 101。
5. **没有中间层**：没有 `Option/Result/String/Vec/Box`、slice、tuple、闭包、迭代器、derive、运算符 trait。
6. **规格、实现、文档是三套真相**：README、docs/21、docs/04、docs/14 互相矛盾；spec 示例大量不可编译。
7. **stable ABI 是核心 thesis，但 formal ABI lowering 仍是 pending**：`#[repr(frozen)]`/`#[abi(stable)]` 没有真正进入 codegen。
8. **包管理器只有本地 registry + vendor/offline 原型**：不支持 Git/GitHub 依赖，也没有公共远程 registry；正常 `saq build` 不会自动解析依赖。

### 0.4 建议

- **先做 P0：安全 + check/build 一致 + 文档真实 + 诊断闭环。**
- **再做 P1：core std + collection + 闭包/tuple/slice/迭代器 + 真实 demo。**
- **然后做 P2：effects 改成显式 capability；Future/reactor；小 stable ABI；agent API；Git/远程 registry。**
- **战略上把缓存层与语言解耦**：缓存层现在就能服务 C/C++/Rust/Go 的 agent 团队；语言层需要多年。
- **选一个 beachhead**：要么“agent 写的后端服务”，要么“系统基础设施”；不要同时做 OS、GPU、科学计算、插件 ABI、1000 agents。

---

## 1. 背景

Saqima 的原始 thesis 是：

1. stable module ABI；
2. fine-grained incremental compiler；
3. global build coordinator / reference-aware cache；
4. 1000 agents、one shared build infrastructure。

这四件事里，**第 3 件最成熟，第 1 件最危险，第 2 件部分成立，第 4 件尚未验证**。

语言设计同时借鉴了：

- C：静态编译、低层控制；
- Rust：所有权、trait、模式匹配；
- Go：async/轻量并发；
- Haskell/effects：显式 effect；
- 自研：stable ABI、canonical IR、global cache。

问题是：这些特性每一个都很难，而当前语言还没有一个“小而完整”的核心。于是出现了一个典型状态：

> **高级特性（GATs、multi-shot effects、async state machine、stable ABI descriptor）已经写了很多，但写一个普通的文件/网络/字符串程序仍然缺少基础件。**

这不是“功能少”，而是“层次错位”。

---

## 2. 验证记录

### 2.1 环境

- 平台：macOS arm64；
- 工具：当前工作树中的 `target/debug/saq`，`saq 0.1.0`；
- 当前工作树存在未提交修改；本 review 以当前文件内容为准；
- 方式：定向复现 + 代码/文档审阅；
- 全量 `cargo test --workspace --no-fail-fast` 已执行；保留的尾部日志显示 doc-tests 全部通过，但完整汇总未保留，因此本文不引用“全绿”或总测试数；
- 本文的硬问题都可以独立复现，不依赖全量测试结论。

### 2.2 复现矩阵

| ID | 复现 | 观察结果 | 性质 |
|---|---|---|---|
| R1 | `enum E { A, B }`，`match x { E::A => 42 }` 漏掉 `B` | `saq check` 通过；build 通过；运行结果不确定；LLVM IR 中结果槽 `alloca i32` 未初始化即 `load` | safe code UB |
| R2 | `let a = [10,20,30]; println_i32(a[5]);` | check 通过；运行打印 `80513408` | 越界读，safe code 内存不安全 |
| R3 | `struct R { x: i32 }` + `Drop`，按值传给 `consume(r: R)` | 同一个值打印了 3 次 drop | Copy + Drop 语义冲突，可能 double-drop |
| R4 | `fn first<'a>(a: &'a i32, b: &'a i32) -> &'a i32` | check 报 `SAQ1004: cannot infer type parameter 'a` | 生命周期语法被接受，但没有真正实现 |
| R5 | `match` 带 guard | check 通过；build 报 `unsupported code generation: match guards` | check 绿 ≠ build 绿 |
| R6 | 函数值 `let f = add; f(1,2)` | check 通过；build 报 `unsupported code generation: first-class function values` | 同上 |
| R7 | 闭包 `\|x: i32\| x + 1` | 直接 parse error | 语法表里有，实际没有 |
| R8 | 三个连续语法错误 | 只报第一个 | agent 迭代一次只能修一个错 |

### 2.3 复现源码

见附录 A。复现命令统一为：

```bash
./target/debug/saq check <file.sqi>
./target/debug/saq build <file.sqi> --output <out>
<out>
```

---

## 3. 语言本身的问题

### 3.1 身份危机：想同时做太多东西

规范里同时出现了：

- Rust 式所有权；
- Haskell 式 effects；
- Go 式 async；
- Bazel 式缓存；
- npm 式包管理；
- GPU/NPU；
- OS / 科学计算 / 分布式；
- 插件 ABI / 契约验证 / 反射；
- 1000 agents。

这不是“功能多”，而是**没有 beachhead（滩头阵地）**。一个 v1 语言不可能同时是：

1. 系统语言：需要 unsafe、allocator、FFI、ABI、无 GC；
2. agent 友好的应用语言：需要简单、GC/引用计数、丰富 std、低学习成本；
3. 函数式 effects 语言：需要 row polymorphism、handler 语义、continuation；
4. 构建平台：需要和语言解耦。

现在的语言更像：

> **Rust 的语义 + 实验性 effects + 自研 async + 早期 C 的 std + Bazel 级缓存。**

每一块都很难，但没有一块先完成。

**整改方向**：

- 选一个 beachhead；
- 其他方向写进 `rfcs/`，不要进入 v1 normative spec；
- 如果目标是 agent 写后端服务：优先 std/net/JSON/TLS/collections + 简单所有权；
- 如果目标是系统语言：优先 unsafe/allocator/FFI/ABI，接受 agent 学习成本更高；
- 不要试图同时满足两者。

---

### 3.2 规格、实现、文档是三套真相

#### 现象

- `README.md:49` 说 work-stealing executor、structured scopes、cancel、async drop 已实现；
- `docs/21-language-subset.md:122` 却说 “No task queue, cancellation or threaded executor exists yet”；
- `docs/04-language-frontend.md:306` 把 spawn/cancel/threaded executor 列为未实现；
- `docs/14-roadmap.md` 的 v1 checklist 还说 `saq test` 未完成、LSP navigation 是 stub，但 `docs/11-tooling.md` 说已实现；
- `docs/05-abi.md` 描述 `#[abi(stable)]`、stable boundary、async/effect ABI，但 parser/typeck/codegen 里没有完整对应实现；
- `draft/language_specs.md` 的示例用 `dyn Display`、`println(user.name)`、`async fn` in trait、`for ... iter()`，这些在当前实现里大多不能直接跑。

#### 为什么重要

对 AI agent 来说，**错误文档比没有文档更糟**。模型会照着 spec 写不存在的语法，然后被 “not supported yet” 打回。文档漂移会让 agent 的失败率成倍增加，也会让人类用户失去信任。

#### 整改方向

- 一份 normative spec：EBNF + typing rules + operational semantics；
- 每个 MUST 对应 conformance test ID；
- 所有 spec 示例在 CI 编译；
- 自动生成 feature matrix（parse/check/codegen/LSP/test）；
- 删除或标记 historical 的重复文档；
- 区分 `spec/`（规范）、`rfcs/`（提议）、`docs/`（实现笔记）。

---

### 3.3 缺失的“中间层”

语言从 primitives 直接跳到了 GATs、effects、multi-shot、async state machine，但中间这层几乎没有：

| 应该有 | 现状 |
|---|---|
| `Option` / `Result` | 没有 std；每个项目自己定义 |
| `String` / `str` / 字符串拼接/格式化 | 只有字面量和 `print_str`；不可构造、不可格式化 |
| `Vec<T>` / `Box<T>` / `HashMap` | 没有；GAP 明确说没有 `Box`/`Vec` |
| slice / tuple | parser 能解析，typeck 直接报 “not supported yet” |
| 闭包 / 函数值 | 闭包 parse error；函数值 check 过、codegen 失败 |
| `for` 迭代器协议 | 只支持数组，range 不支持 |
| `derive(Clone, Eq, Debug, Default)` | 没有 |
| 运算符 trait（`Add`/`Eq`/`Index`/`Iterator`） | 没有 |
| `Clone` / `Display` / `Debug` | 没有；`libs/saqima-network` 自己定义了一个 `Clone` trait |
| 可变 array 元素赋值 | GAP 明确列为 blocker |
| `unsafe` block / raw pointer 操作 | 只有 `unsafe fn` 修饰符，没有 block 语义 |

#### 为什么重要

这不是“少几个库”，而是**语言无法表达常见程序结构**：

- 没有堆：不能写动态数组、树、链表、递归数据结构；
- 没有字符串构造：不能拼错误消息、不能解析 JSON、不能做 CLI 输出；
- 没有闭包/函数值：不能写回调、迭代器适配器、`spawn_blocking`；
- 没有 tuple/slice：不能多返回值、不能传 `&[T]`、不能写 byte buffer；
- 没有 derive/运算符 trait：每个类型手写样板，agent 的 token 成本极高；
- 没有迭代器：`for` 只能数组，泛型算法很难写。

一个 “general-purpose systems language” 至少要能写一个读文件、解析 JSON、返回结果的 CLI；现在做不到。

#### 整改方向

优先级最高，先补：

- `Option` / `Result` / `String` / `Vec` / `Box` / `HashMap`；
- slice、tuple、闭包、函数值、`Iterator`/`for` 协议、range；
- `derive(Clone, Copy, Eq, Ord, Hash, Debug, Default)`；
- `Display`/`Debug`/`From`/`Into`/运算符 trait；
- 可变 array 元素赋值；
- `unsafe` block、raw pointer、FFI 安全边界。

---

### 3.4 安全语义有洞

#### 3.4.1 非穷尽 match

`crates/saqima-typeck/src/checker.rs:5440` 的 `check_match` 只检查 arm 类型，不检查 variant 是否覆盖；`crates/saqima-codegen-llvm/src/typed.rs:4299` 的 lowering 在没有 arm 匹配时直接落到 merge。

**结果**：LLVM IR 中 `alloca i32` 未初始化就 `load`，属于 UB。对 agent 来说，漏一个 match arm 是最常见的错误之一。

#### 3.4.2 数组越界

`crates/saqima-codegen-llvm/src/typed.rs:8285` 直接发 `getelementptr inbounds`，没有 bounds check。

**结果**：safe code 可以越界读/写，LLVM UB。一个越界索引就能造成内存破坏。

#### 3.4.3 Copy + Drop 冲突

`crates/saqima-typeck/src/hir.rs:408` 的 `is_copy` 只递归看字段，不看类型是否实现 `Drop`。

**结果**：一个有 `Drop` 的纯标量 struct 仍然是 Copy；复制后可能多次 drop。对拥有资源的类型，这是 double-free 级别的语义错误。

#### 3.4.4 unsafe 没有真正生效

`unsafe` 只作为函数修饰符被解析，没有 unsafe block；FFI 调用也不需要 unsafe。所谓 safe/unsafe 边界目前不存在。

#### 3.4.5 `#[repr]` 基本是 no-op

`#[repr(C)]` / `#[repr(frozen)]` 在 interface 里有 layout mode，但 codegen 没有按 attribute 改变布局。FFI/ABI 的承诺不可靠。

#### 3.4.6 其他

- 除零、整数溢出没有明确的 debug/runtime 检查；
- 原始指针在 safe code 中的使用边界不清楚；
- `String` 是 pointer value，但没有明确的 ownership/drop 语义；
- `let _ = value` 的 drop 时机不清晰。

#### 整改方向

- match 穷尽性检查 + reachability；
- 数组边界检查；`get_unchecked` 只在 unsafe 下允许；
- Copy 和 Drop 互斥；Copy 改为 opt-in；
- 实现 unsafe block；FFI/raw pointer 默认 unsafe；
- 除零/溢出策略明确并实现；
- `#[repr]` 必须真正进入 codegen，或者直接拒绝；
- 加 ASan/UBSan/Miri-like 测试。

---

### 3.5 Effects 系统：概念对，实现是动态作用域

#### 当前实现

- `effect Network { fn get(...) }`
- `fn fetch() -> i32 !{Network}`
- `handle Network with Mock { ... } { ... }`
- 运行时通过 **thread-local handler stack** 查找 handler（`crates/saqima-codegen-llvm/src/typed.rs:771` 附近的 `@saq_effect_stack`）；
- 找不到 handler 直接 `exit(101)`；
- handler 不会被 spawn 出来的 task 继承（文档明确说了）。

#### 问题

1. **签名只说明“需要 Network”，不说明“用哪个 handler”**。handler 是词法作用域里的环境变量，不是参数；agent 无法从类型局部推理。
2. **不是可组合的 effects**：没有 row polymorphism，没有 effect 参数，没有 handler 值传递；高阶函数无法把 effect 透传。
3. **async + thread-local 是定时炸弹**：task 在 work-stealing 线程间迁移后，thread-local handler 可能丢失；当前靠“每个 async fn 内部自己 handle”绕过，库无法抽象。
4. **effects 和 traits 是两套并行的 nominal 机制**：`impl Network for Mock` 看起来是 trait impl，但 `effect` 不是普通 trait，不能作为 bound、不能泛型、不能 dyn。
5. **multi-shot / `resume` 是研究级特性**：它和所有权、async drop、跨模块 continuation 交互极复杂；文档自己都说 answer-type polymorphism 没实现。v1 不该带这个。
6. **`handle` body 里 `return` 被拒绝**（typeck 明确报错），这是 lowering 限制泄漏到语言语义。

#### 整改方向

不是“删掉 effects”，而是**保留“显式能力”思想，换成可局部推理的形式**：

```saqima
fn fetch(url: String, net: &dyn Network) -> Result<Data, NetError> {
    net.get(url)
}
```

handler 是显式参数/上下文，task 显式捕获，测试传 mock，跨模块 ABI 也自然。

或者保留 `!{Network}` 作为编译期能力标注，但 handler 必须是显式 context，而不是 thread-local 环境。

如果坚持 algebraic effects：

- 只保留 one-shot；
- 词法作用域；
- task 显式继承；
- 入口静态要求 handler；
- 删除 multi-shot / `resume` / stackful fibers；
- 以后再加 effect polymorphism。

---

### 3.6 Async：运行时很强，抽象很弱

#### 做得好的部分

- state machine lowering；
- work-stealing executor；
- cancel；
- structured scope；
- async drop；
- 这些是实打实的工程量。

#### 缺的部分

- **没有 `Future` trait**：无法写通用 `timeout`、`select`、`join`、`retry`、`spawn`；`libs/saqima-network` 只能用固定 arity 的函数和 parser 特判的 `join!`/`select!`/`timeout!` 来绕过。
- **`spawn` 只接受直接的 async 函数调用**：不接受 async block、闭包、任意 Future。
- **没有 timer wheel / reactor**：`sleep_ms` 是轮询 clock + `yield_now`；网络库是 line-oriented 4KiB buffer，不是真正的 async I/O。
- **函数着色**已经接受，但没有统一的 `block_on`/runtime 入口策略；文档里 async 模型和实际实现也不一致。
- **`await` 同时支持前缀 `await f()` 和后缀 `f().await`**：示例和库各用一种；对 agent 是额外的歧义。

#### 整改方向

- 加 `Future` trait；
- async block 变成 `Future`；
- `spawn` 泛型化；
- 加 timer wheel / reactor（epoll/kqueue/IOCP）；
- `await` 统一一种写法；
- 删除 parser 特判的 `join!`/`select!`/`timeout!`，用泛型组合器替代；
- 明确 stackless vs stackful 的选择；
- 如果 v1 做不完，先把 async 降级为 experimental。

---

### 3.7 语法：小问题很多，合起来就是高错误率

- **三种路径分隔符**：`module a.b;` 用点，类型/表达式用 `::`，`import` 同时接受 `.` 和 `::`（`crates/saqima-parser/src/parser.rs:468`）。应该只保留一种。
- **`!` 有三种含义**：逻辑非、never 类型、effect 标记 `!{...}`；再加上 `join!`/`select!`/`timeout!` 这种“宏”，parser 在 `:1453` 直接按名字特判。没有通用宏系统，却有三处魔法。
- **`join!`/`select!`/`timeout!` 是库需求倒逼语言**：这说明缺 `Future`/变参/集合抽象，应该补语言能力，而不是在 parser 里写死三个名字。
- **未使用的关键字**：`defer`、`static`、`ref`、`move`、`with`、`~` 等 lexer 里有，parser/typeck 没有完整语义。agent 会尝试它们。
- **生命周期语法被接受但不工作**：`'a` 被当成泛型参数，最后报 `cannot infer type parameter 'a`。这比直接拒绝更糟。
- **一空格缩进**：formatter 默认 `indent_width = 1`（`crates/saqima-format/src/lib.rs:31`），但 examples 大多是 4 空格。对 agent 的代码生成、diff、可读性都不友好；对编译速度也没有实质帮助。
- **struct literal / block 的歧义**靠 lookahead 启发式解决，语法不是“上下文无关”，工具和 agent 都容易出错。

#### 整改方向

- 统一路径分隔符；
- 统一 `await`；
- 给 `!` 只保留一种或两种明确含义；
- 删除 parser 宏特判，补通用能力；
- 删除未实现的 keyword/syntax；
- 生命周期语法要么实现，要么拒绝；
- 缩进改成 4 空格或 tab（与 agent 训练数据一致）；
- 发布 EBNF，确保 parser 可预测。

---

### 3.8 模块、ABI、包

#### 模块

- **可见性只有 `pub` / private**，没有 `pub(crate)`、`use`、re-export。大代码库里 agent 要么暴露一切，要么复制。
- **模块身份和文件路径分离**：“Any directory tree works”，`module a.b.c;` 可以放在任何文件。这对缓存好，但对导航/约定/agent 的文件级操作不友好；没有明确的 file-to-module 映射规则。
- **每个模块都拿到整个项目的函数体闭包**（`docs/22-project-compiler.md` 明确写了 complete function/method body closure）。这让“私有实现变更不触发下游重编译”和 fine-grained incrementality 很难成立，也让模块边界变虚。

#### ABI

- **stable ABI 是核心 thesis，但 formal ABI lowering 仍 pending**（`PLAN.md` 自己写了）。
- `#[repr(frozen)]`/`#[abi(stable)]` 没有真正进入 codegen；跨编译器/跨版本的 conformance 还不成立。
- 接口里包含 effects/generics/async，但 stable boundary 没有完整 lowering；这两者不一致。
- `CompilerFingerprint` 只有版本字符串（`crates/saqima-driver/src/lib.rs:247`），不同编译器构建可能共享缓存，存在 stale artifact 风险。

#### 包

- manifest/lockfile/resolver/signing/vendor 有骨架；
- 缺 features、workspace、dev-dependencies、targets 等生态基础；
- 当前更像“包管理器的骨架”，不是可用生态；
- **没有 Git/GitHub 依赖，也没有公共远程 registry；详见 3.12。**

#### 整改方向

- 统一模块语法；加 `pub(crate)`/`use`/re-export；
- 明确 file-to-module 映射；
- 移除 whole-project body closure，使用 dictionary passing/shim；
- v1 只冻结一个极小的 C-like boundary；
- 让 `#[repr]` 真正生效；
- 编译器 fingerprint 加入 build hash/git commit；
- 包管理先做 features/workspace，再做 registry 生态。

---

### 3.9 编译器/工具：好基础，但闭环不完整

#### 好的部分

- 稳定 diagnostic code；
- JSON 输出；
- LSP 的 diagnostics/hover/signature/definition/references/completion/rename/semantic tokens；
- formatter、linter、test runner、doc generator、debugger、query DB；
- 这些是真正的 agent 友好基础设施。

#### 缺的部分

- **check 不等于 build**：match guard、函数值等 check 通过、codegen 失败。agent 会认为“绿了就完成”。
- **parser 只报第一个错**：一次修一个，迭代成本高。
- **diagnostic 没有 machine-applicable fix**：`crates/saqima-common/src/diagnostic.rs` 只有 code/severity/message/span/notes，没有 `fixes`/`related`。linter 有 quick fix，compiler 没有。
- **没有 `saq explain SAQxxxx`、`saq fix`、`saq context`、`saq impact`**。
- **agent HTTP API 在 `docs/11-tooling.md` 里列了 `/v1/modules/.../graph`、`/v1/functions/...` 等，但 server 里没有这些路由**；目前只有 build/artifact 相关。
- **没有 CI、benchmark、fuzz、sanitizer 测试**；701 个测试大多是已实现子集的单元测试，不是 spec conformance。
- **没有“每个被接受的语法都必须能 build/run”的测试**，所以 check/build 分叉会持续存在。

#### 整改方向

- `saq check` 增加 codegen preflight；
- parser 多错误恢复；
- diagnostic 增加 `related` 和 `fixes`；
- 加 `saq explain`/`saq fix`/`saq context`/`saq impact`；
- 实现 agent JSON API；
- CI + benchmark + fuzz + ASan/UBSan；
- 每个语法构造都有 parse/check/build/run 测试。

---

### 3.10 工程/维护：规模已经超过一个小团队能承受的范围

- 28 个 crate，约 88k 行 Rust/Saqima，16k 行文档，2216 行语言 spec；
- `libs/saqima-network` 一个 4.6k 行的“标准库”，需要 **22 个 compiler patch** 才能工作（`patches/README.md`）；
- 这些 patch 的存在说明：语言缺的能力不是“以后加库”，而是**库作者必须改编译器**。这是语言设计不完整的强信号。
- `crates/saqima-std/src/lib.rs` 只有 23 行，是一个 Rust facade，不是 Saqima 的 std。
- 文档自己估计 3–5 个工程师 2–3 年；但当前范围远大于这个估计。

#### 整改方向

- 砍 scope；
- 把“库需要 patch 编译器”当成 P0 设计缺陷；
- 建立“没有 spec + parser + typeck + codegen + 测试 + 文档 + formatter + LSP，就不接受新语法”的规则；
- 把 std 作为独立可测试的产品，而不是单文件 + patch。

---

### 3.11 构建缓存：最强部分，但也有风险

#### 强项

- `ActionKey` 字段完整：source、compiler、target、CPU、SDK、optimization、codegen flags、feature flags、env、ABI、依赖 interface/impl hash；
- local action cache + single-flight；
- CAS；
- SQLite 引用图、lease、pin、reachability、cost-aware GC；
- server/client、worker sandbox、租户配额、watermark；
- package 签名、vendor、offline；
- dashboard/metrics/logs。

#### 风险

- **编译器 fingerprint 只有版本字符串**：不同 build 可能共享缓存；
- **whole-project body closure** 让模块边界/增量性变虚；
- **远程安全**：worker token 可选，TLS/mTLS deferred；agent fleet 跨机器时不够；
- **缓存正确性**：没有看到独立的 stale artifact / fault injection / reproducible build 测试；
- **1000 agents 未验证**：当前最多是模拟/小规模 e2e；没有真实 agent workload 的 hit rate/duplicate rate 数据；
- **缓存层和语言耦合**：语言不成熟会拖累缓存层的采用。

#### 整改方向

- fingerprint 加 build hash/git commit；
- 加 cache correctness suite；
- 远程默认安全（token/TLS/mTLS/租户）；
- 用真实 agent workload 做 benchmark；
- **把缓存层独立成语言无关产品**，先支持 C/C++/Rust/Go。

---

### 3.12 包管理器与远程 registry 现状

#### 结论

**有一个自研的包管理器原型，但还没有“远程 GitHub 包管理器”。**

更准确地说：

- 有 `saqima.toml`、lockfile、semver 解析、vendor、离线构建；
- 有一个可自托管的 HTTP registry 原型；
- **没有公共 registry、没有 GitHub Packages 集成、没有 Git/GitHub 依赖解析、没有 `saq install/add/publish` 这类完整工作流**；
- `git = "https://github.com/..."` 和 `path = "..."` 在 manifest 里能写，但 resolver 明确不支持。

#### 当前能力矩阵

| 能力 | 现状 |
|---|---|
| `saqima.toml` 解析/校验 | ✅ |
| semver 解析 | ✅ |
| 本地 registry TOML 索引 | ✅ |
| lockfile `saqima.lock` | ✅ |
| 确定性回溯 resolver | ✅，但只基于本地 `RegistryIndex` |
| `saq package resolve` | ✅，`--registry` 只接受**本地文件路径** |
| `saq package graph` + 增量 hash | ✅ |
| `saq package bundle` | ✅，可把本地 `.sqi` 和 manifest 嵌入 `source_files` |
| `saq package vendor` | ✅，可打包签名元数据/源码快照 |
| `saq build --offline --vendor` | ✅，已实测可跑通 |
| HTTP registry server `saq registry` | ⚠️ 原型，自托管 |
| 远程 registry 直接 resolve | ❌ CLI 没有 `--registry-url` |
| Git / GitHub 依赖 | ❌ 未实现 |
| `saq install` / `add` / `update` / `publish` | ❌ 没有 |
| 公共包仓库 | ❌ 没有 |
| features / workspace / dev-dependencies | ❌ 基本没有；workspace 明确 deferred |
| Ed25519 签名 / publisher pin / revoke | ✅ |
| 包缓存 `.saqima/package-cache` | ✅ |
| Global Manager CAS | 独立于 package registry，存 artifact，不存包元数据 |

#### 当前数据模型

`Manifest` 支持：

```toml
[dependencies]
math = "1.0"
network = { version = "2.0", features = ["tls"] }
local = { path = "../local" }
gitdep = { git = "https://github.com/example/gitdep", tag = "v1.2.3" }
```

但 `DependencySpec` 里的 `path`、`git`、`tag`、`rev`、`features`、`binary` 目前基本没有被 resolver 使用。`crates/saqima-package/src/resolver.rs` 的 `requirement_from_spec` 明确写死：

```text
dependency `gitdep` has no version requirement; path/git resolution is not implemented
```

也就是说：

- `git`、`tag`、`rev` 只是预留字段；
- `path` 依赖没有真正接入解析；
- `features` 没有 feature 统一/条件编译；
- `binary` 标记没有被 resolver 消费；
- workspace 还没有实现（`docs/09-package-manager.md` 的实现状态表自己写了 deferred）。

#### 当前可跑通的链路

```bash
# 1. 把本地包打包成 registry index entry（带 source_files）
saq package bundle \
  --manifest math/saqima.toml \
  --registry index.toml \
  --output index.toml

# 2. 签名
saq package sign \
  --registry index.toml \
  --key publisher.key \
  --publisher alice \
  --output index.signed.toml

# 3. 解析依赖，生成 lockfile
saq package resolve app/saqima.toml \
  --registry index.signed.toml \
  --output app/saqima.lock

# 4. vendor 出源码和元数据
saq package vendor \
  --manifest app/saqima.toml \
  --lockfile app/saqima.lock \
  --registry index.signed.toml \
  --output vendor

# 5. 离线构建
saq build app --offline --vendor vendor
```

用一个本地 `math` 包 + 一个 `app` 包实测过这条链路，最终输出 `42`。这说明 **offline/vendor 路径是真实工作的**。

但要特别注意：

- **普通 `saq build app` 不会自动读 manifest、解析依赖、下载包。**
- 只有加 `--offline --vendor` 或 `--lockfile` 时才会走依赖 staging；
- 否则它只是扫描项目目录；如果 `import math` 但项目里没有 `math.sqi`，会直接报 `imports missing module math`。

所以当前包管理器更像“离线依赖准备工具”，不是 Cargo/npm 那种日常 `build` 自动安装依赖的包管理器。

#### 远程 registry 的真实状态

有一个自托管的 HTTP registry：

```bash
saq registry --index examples/registry.toml --bind 127.0.0.1:7879
```

它提供：

```text
GET  /v1/index
GET  /v1/packages/{name}/{version}
POST /v1/packages
PUT  /v1/blobs/{hash}
GET  /v1/blobs/{hash}
GET  /v1/publishers
POST /v1/publishers/{name}/pin
POST /v1/publishers/{name}/revoke
POST /v1/publishers/{name}/rotate
```

并且有 Ed25519 签名、publisher key pinning、revoke、transparency log。

但它是**原型**，不是可用的公共包服务：

- index 和 blob 存在内存里；重启后 publish 的包和 blob 会丢；
- 只有 publisher account/rotation log 是持久化的；
- 没有 TLS、没有发布者账号体系、没有速率限制；
- CLI 没有 `saq package publish`；`RegistryClient::publish` 是库 API，没有命令入口；
- `saq package resolve` 只读本地 `registry.toml`，不能直接传 `http://...`；
- `examples/registry.toml` 里的 `https://packages.saqima.dev` 只是示例 source 字符串；这个域名目前 **DNS 解析不到**，没有公共 registry。

所以：**“远程 registry 服务端原型”有；“远程 GitHub 包管理器”没有。**

#### 文档 vs 实现

`docs/09-package-manager.md` 写得比实现多：

- 文档示例有 `gitdep = { git = ... }`，但 resolver 不支持；
- 文档说 resolver 支持 “local or HTTP registry index”，但 CLI `resolve` 只接受本地文件；
- 文档说 workspace/monorepo，但实现状态表明确写 `workspace resolution: deferred`；
- `README.md` 的离线 vendor 示例用 `examples/registry.toml`，但那个索引里没有 `source_files`，实际 vendor 出来是 **0 个 source file**；必须有 `saq package bundle` 带源码快照的 entry 才能离线构建；
- registry 的 index/blob 不持久化，和“远程包管理器”的预期差距很大；
- `saq package bundle` 不带 `--registry` 时输出 JSON（即使文件名为 `.toml`），带 `--registry` 才输出 TOML index；容易误用。

#### 如果要加 Git/GitHub 支持，建议的顺序

**方案 A：先做 Git 依赖（最实用）**

支持：

```toml
[dependencies]
gitdep = { git = "https://github.com/owner/repo", rev = "abc123", subdir = "pkg" }
```

实现要点：

- `git2` 或 `git` CLI 浅克隆到 CAS/本地 mirror；
- lockfile 记录 **exact commit**，不是 tag；
- 解析 `tag`/`branch`/`rev`，优先固定 commit；
- 支持 `subdir` 和 workspace 内的包；
- 认证：SSH key / GitHub token；
- vendor/offline 复用同一套 source snapshot；
- 校验 commit + 内容 hash；
- 禁止解析期间执行任意 build script（当前语言也没有 build script，保持这一点）。

**方案 B：GitHub repo 当 registry index**

最简单：

- 一个 Git 仓库里放 `index.toml`；
- 每个包一个 signed entry，source 指向 GitHub Release tarball；
- 客户端 `resolve --registry-url https://raw.githubusercontent.com/.../index.toml`；
- 后续再换成专用 registry 服务。

**方案 C：GitHub Packages / OCI**

GitHub Packages 没有原生 Saqima 包类型，只能把 tarball 当 Release asset 或 OCI artifact 存。可以作为分发层，但需要自己做索引和元数据。

#### 必须补的 CLI / 服务能力

- [ ] `saq package add <git-or-registry>`
- [ ] `saq package install`
- [ ] `saq package update`
- [ ] `saq package publish`
- [ ] `saq package resolve --registry-url <url>`
- [ ] 普通 `saq build` 自动读取 manifest/lockfile，不再只支持 offline
- [ ] registry 持久化（SQLite 或文件索引）
- [ ] registry TLS / token / 租户 / 速率限制
- [ ] Git mirror cache + commit lock + offline vendor
- [ ] dependency source validation（禁止路径穿越、symlink escape、submodule 递归炸弹）
- [ ] registry index 签名/验证与 `--require-signature` 全链路
- [ ] 依赖图与 Global Manager reference graph 的关联/审计

#### 验收标准

- 一个 `git = "https://github.com/..."` 的依赖可以 `resolve`、`build`、`vendor`、`--offline` 重建；
- lockfile 固定 exact commit，tag 移动不会改变已有 lockfile；
- 普通 `saq build` 能自动准备依赖（或明确要求先 `install`，但不能静默忽略 manifest）；
- registry 重启不丢包元数据和 blob；
- public registry 或 GitHub index 有一个可用的托管方案；
- 文档中的每个包管理示例都能在 CI 跑通。

---

## 4. 对 AI agent 的适配性

### 4.1 三个问题要分开回答

#### A. 用 Saqima 写 AI agent —— 不行

AI agent 需要：

- HTTP/TLS；
- JSON；
- 字符串构造/格式化；
- 集合（Vec/HashMap）；
- 并发/超时/取消；
- 日志/测试/sandbox；
- 闭包/函数值。

Saqima 目前没有这些基础：没有 `Vec`/`HashMap`/`String` 构造、没有 JSON、没有 TLS、没有宏、没有闭包。写一个 LLM API client 都很困难。

#### B. 让 AI agent 写 Saqima —— 现在也不高效

| 维度 | 主观评分 | 原因 |
|---|---:|---|
| 语法低歧义 | 3/10 | 双分隔符、双 await、`!` 三义、parser 特判 |
| 语义可预测 | 3/10 | safe code UB、ambient effects、check/build 分叉 |
| 标准库 | 1/10 | 几乎没有 |
| 编译反馈 | 6/10 | 快、有 code/JSON；但无 fix、只报一个错 |
| 内存安全 | 3/10 | 越界/穷尽性/Copy+Drop |
| 并发/异步抽象 | 4/10 | runtime 强，语言层无 Future |
| 工具体系 | 6/10 | LSP/fmt/lint/test 有基础 |
| 构建缓存 | 8/10 | 全仓库最强 |
| 文档可信度 | 3/10 | spec/impl/docs 三套真相 |
| 训练数据/生态 | 1/10 | 新语言，模型没有先验 |

> 评分是主观定位，不是精确指标。

#### C. 给 agent 团队做共享构建缓存 —— 这是最有价值的部分

ActionKey、CAS、引用图、lease/pin、cost-aware GC、server/client、worker sandbox、包签名、离线 vendor、LSP/test/doc/debug，这些是实打实的。它确实能解决“多个 worktree/多个 agent 重复编译、磁盘爆掉”的问题。

但要注意：

- **构建缓存不解决合并冲突、测试验证、代码理解、review**。1000 agents 的瓶颈往往不是编译，而是验证和协调。
- **缓存层是 language-agnostic 的**（`docs/16-open-decisions.md` 自己推荐 action protocol 语言无关）。它完全可以先服务 C/C++/Rust/Go，而不是等 Saqima 成熟。
- **不要把缓存层的成功绑在语言上**。语言需要 2–3 年，缓存现在就能有用户和数据。

### 4.2 现实中的 agent 失败场景

1. agent 写 `match` 漏一个 variant → 编译通过，运行得到错误值/UB。
2. agent 写 `a[i]` 越界 → 编译通过，内存破坏。
3. agent 从 Rust 习惯写 `let v = vec![...]`、`println!`、`#[derive(Debug)]`、`|x| ...` → 直接 parse/type error。
4. agent 写显式生命周期 `'a` → 得到 `cannot infer type parameter 'a`，不知道该删还是该改。
5. agent 跑 `saq check` 绿了，提交；CI `saq build` 因 match guard/函数值失败。
6. agent 想用 `Vec`/`HashMap`/`String` 格式化 → 没有，只能写固定数组和 `print_i32`。
7. agent 读 spec 示例写 `dyn Display` / `println` / `for x in c.iter()` → 不能编译。
8. agent 在 spawn 的 task 里调用 effect → handler 丢失，运行时 exit 101。

核心问题不是“模型不够聪明”，而是：

> **这个语言增加了模型的错误面，却没有提供足够强的编译器护栏。**

### 4.3 为什么说“语言新颖”对 agent 是负资产

AI agent 的优势来自训练数据中的模式。Saqima 的语法看起来像 Rust，但语义/标准库/工具链不同：

- `let`/`var` 像 Rust/Go，但没有 `Vec`/`String::from`；
- `!{}` 像 never/宏，但不是；
- `handle ... with` 是独有语法；
- `module a.b` + `::` 路径混合；
- `spawn(work(40))` 只接受直接 async 调用；
- `println_i32` 而不是 `println!`。

这叫 **uncanny valley（恐怖谷）**：模型会按 Rust 习惯写，然后不断撞墙。对于新语言，模型没有先验，必须完全依赖上下文；因此文档必须极准，std 必须极全，错误必须极清楚。

### 4.4 什么对 agent 真正重要

1. **低错误率**：语法/语义越少歧义越好；
2. **安全默认**：safe code 不允许 UB；
3. **丰富 std**：不用每件事都重新发明；
4. **快速、完整、可操作的反馈**：一次报多个错、带 fix；
5. **确定性**：格式化、构建、测试可重复；
6. **可局部推理**：没有 ambient state；capability 显式；
7. **可验证**：测试、contract、fuzz、sandbox；
8. **低 token 成本**：少样板、少宏魔法；
9. **训练数据/示例**：模型能模仿；
10. **多 agent 隔离**：worktree、cache、capability、审计。

Saqima 在第 5、6 项有基础，在第 1/2/3/4/8/9 项还差很多。

### 4.5 什么条件下可以说“支持 AI agent 高效开发”

至少满足：

- safe code 无 UB；
- check 绿 ⇒ build 绿；
- core std 完整；
- 诊断带 fix；
- 文档与实现一致；
- 一个真实 5k 行服务可以在没有 compiler patch 的情况下完成；
- agent eval 接近成熟语言。

### 4.6 建议做 agent eval

不要再用“1000-agent 模拟”证明语言可用。做一个真实 eval：

| 任务 | 内容 |
|---|---|
| T1 | CLI：读文件、解析 JSON、输出摘要 |
| T2 | HTTP 服务：3 个 endpoint、共享状态、测试 |
| T3 | 在 5k 行已有代码中修一个 bug，只用编译器/LSP 反馈 |
| T4 | 给一个库加 feature，要求不破坏接口 |

指标：

- 首次编译通过率；
- 平均迭代次数；
- token 消耗；
- 测试通过率；
- 人工 review 意见数；
- 与 Go/Rust/TypeScript 对比。

如果 Saqima 在这个 eval 上不能接近成熟语言，那么“agent-friendly”就还只是 thesis。

---

## 5. 改造方案

### 5.1 删除/冻结

| 项目 | 动作 | 原因 |
|---|---|---|
| multi-shot effects / `resume` / stackful fibers | 删除/冻结 | 研究级，和所有权/async drop 冲突 |
| ambient thread-local handler stack | 替换 | 不可局部推理，task 不继承 |
| parser 里写死的 `join!`/`select!`/`timeout!` | 删除/替换 | 库需求倒逼语言，不是通用机制 |
| 双 await、双路径分隔符、`!` 多义 | 统一 | 降低歧义 |
| 未实现的 keyword/syntax | 删除或实现 | `defer`/`static`/`ref`/`move`/`with`/`~`/`f16`/`f128`/`byte`/union |
| `String`/`Task<T>` 编译器魔法 | 移到 core library | 减少特殊形式 |
| whole-project body closure export | 替换 | 破坏增量/接口边界 |
| contracts / GPU / NPU / plugin ABI / reflection / optional GC / OS / scientific computing | 移出 v1 | scope 过大 |
| “1000 agents”未经验证宣传 | 改为目标值 + 实测 | 可信度 |
| 重复/过时 docs | 删除/标记 historical | 单一真相 |

### 5.2 添加/补齐

#### 语言核心（P1 最高优先级）

- [ ] `Option` / `Result` / `String` / `str` / `Vec<T>` / `Box<T>` / `HashMap`
- [ ] slice / tuple
- [ ] 闭包 / 函数值
- [ ] `Iterator` / `for` 协议 / range
- [ ] `derive(Clone, Copy, Eq, Ord, Hash, Debug, Default)`
- [ ] `Display` / `Debug` / `From` / `Into` / 运算符 trait
- [ ] 可变 array 元素赋值
- [ ] `unsafe` block / raw pointer / FFI 安全边界
- [ ] 边界检查 / match 穷尽性 / 除零 / 溢出检查
- [ ] `pub(crate)` / `use` / re-export / file-to-module 映射
- [ ] `Future` trait / async block / 泛型 `spawn` / timer/reactor / 统一 `await`
- [ ] 内建 `print`/`format`/`vec`/`derive`，或 hygienic macro

#### 工具/agent 闭环

- [ ] parser 多错误恢复
- [ ] diagnostic `related` + `fixes`
- [ ] `saq explain`
- [ ] `saq fix --apply`
- [ ] `saq context`
- [ ] `saq impact`
- [ ] `saq features --json`
- [ ] `check` codegen preflight
- [ ] `saq agent` JSON API（graph/context/impact/verify）
- [ ] test runner sandbox/coverage/property/fuzz
- [ ] CI + benchmark + ASan/UBSan
- [ ] compiler fingerprint 加 build hash/git commit

#### 文档/治理

- [ ] normative EBNF + typing rules + operational semantics
- [ ] 每个 MUST 对应 conformance test ID
- [ ] spec 示例全部 CI 编译
- [ ] 自动生成 feature matrix
- [ ] “没有 spec + parser + typeck + codegen + 测试 + 文档 + formatter + LSP，就不接受新语法”
- [ ] `spec/`、`rfcs/`、`docs/` 分层

### 5.3 大改

1. **Effects**：从 ambient handler 改成显式 capability/context；保留 `!{...}` 作为编译期能力标注，handler 作为值传递。
2. **Ownership/lifetime**：要么实现显式生命周期 + elision + HRTB，要么删除 `'a` 语法并只保留 NLL 推断。不要“接受语法但不实现”。
3. **Async**：`Future` trait + 泛型 `spawn` + reactor；否则 async 只是几个特殊形式。
4. **Stable ABI**：v1 只冻结一个极小的 C-like boundary（primitives、`repr(C)`、opaque handle、status code、async handle）。trait/effect/generic/async 的跨版本 ABI 放到 P6。
5. **模块/包**：统一分隔符、文件映射、`pub(crate)`/`use`、features/workspace。
6. **构建缓存**：从语言仓库解耦，先支持 C/C++/Rust；使用 REAPI 或语言无关 action；补 TLS/mTLS、租户、审计、cache poisoning 测试。
7. **编译器 pipeline**：check 必须覆盖所有会导致 codegen 失败的静态条件；项目级 body closure 导出要替换成真正的接口级泛型/字典方案。

### 5.4 设计示意

#### Effects：显式 capability

```saqima
trait Network {
    fn get(&self, url: String) -> Result<String, NetError>;
}

fn fetch(url: String, net: &dyn Network) -> Result<Data, NetError> {
    let body = net.get(url)?;
    parse_data(body)
}
```

优点：

- handler 是值，测试可 mock；
- task 显式捕获；
- 多 handler/嵌套自然；
- ABI 可表达；
- agent 可局部推理。

#### Async：Future + 泛型 spawn

```saqima
trait Future {
    type Output;
    fn poll(&mut self, cx: &mut Context) -> Poll<Self::Output>;
}

async fn fetch(url: String, net: &dyn Network) -> Result<Data, NetError> { ... }

let task = spawn(fetch(url, net));
let data = task.await?;
```

#### 诊断：machine-applicable fix

```json
{
  "code": "SAQ1012",
  "message": "effect `Network` is not declared by this public function",
  "span": { "start": 120, "end": 127 },
  "fixes": [
    {
      "title": "add `!{Network}` to the signature",
      "edits": [
        { "span": { "start": 80, "end": 80 }, "replacement": " !{Network}" }
      ]
    }
  ]
}
```

---

## 6. 路线图

### P0（2–4 周）：先让“安全”和“反馈”可信

目标：**safe code 不再 UB；check 绿等于 build 绿；文档说真话。**

- [ ] 修 `is_copy`：实现 `Drop` 的类型不能 Copy
- [ ] 加 match 穷尽性/reachability 检查
- [ ] 加数组边界检查；`get_unchecked` 只在 unsafe 下允许
- [ ] 实现 unsafe block；FFI/raw pointer 默认 unsafe
- [ ] `check` 增加 codegen preflight，保证 check 绿 ⇒ build 绿
- [ ] parser 多错误恢复
- [ ] diagnostic 增加 `related` + `fixes`
- [ ] 编译器 fingerprint 加 build hash/git commit
- [ ] 文档标注真实状态；删除“已实现”的假话
- [ ] 加 CI + ASan/UBSan + 最小 benchmark
- [ ] 加“accepted program must build/run”测试

**退出标准**：

- R1–R8 全部有回归测试；
- `saq check` 不再接受 codegen 不支持的构造；
- 文档中的“implemented”都有测试链接。

### P1（1–3 个月）：补齐“能写真实程序”的地基

目标：**不用 compiler patch，写一个 5k 行真实程序。**

- [ ] `Option/Result/String/Vec/Box/HashMap`
- [ ] slice/tuple/closure/function value/iterator/range
- [ ] `derive`/`Display`/`Debug`/`From`/`Into`/运算符 trait
- [ ] 可变数组/索引赋值
- [ ] match guard/nested pattern/while let
- [ ] `pub(crate)`/use/re-export
- [ ] `Future` trait 的雏形（如果 async 继续在 v1）
- [ ] 真实 demo：CLI 读文件 + JSON 解析 + HTTP server + tests
- [ ] benchmark：10k 行 check、增量 build、缓存 hit rate
- [ ] Git/GitHub 依赖解析（`git` + `rev/tag/branch` + `subdir` + exact commit lock）
- [ ] `saq package resolve --registry-url <url>`
- [ ] 普通 `saq build` 读取 manifest/lockfile，不再只支持 `--offline`
- [ ] `saq package add/install/update` 最小闭环

**退出标准**：

- demo 在没有 compiler patch 的情况下完成；
- core std 有文档和测试；
- agent 可以用文档写出 demo；
- 一个 GitHub 依赖可以 resolve → build → vendor → offline 重建。

### P2（3–6 个月）：再做差异化

目标：**Saqima 的核心差异化真正成立。**

- [ ] effects 改成 capability/context
- [ ] `Future` + reactor + 泛型 spawn
- [ ] 小 stable ABI boundary + conformance suite
- [ ] `saq agent` API（graph/context/impact/verify）
- [ ] agent eval（对比 Go/Rust/TS）
- [ ] 包管理 features/workspace/dev-dependencies
- [ ] 包管理 registry 持久化（SQLite/文件索引）
- [ ] `saq package publish` + public registry 或 GitHub index
- [ ] registry TLS/token/租户/速率限制
- [ ] cache correctness/fault injection
- [ ] cache 层语言无关化

**退出标准**：

- agent eval 有可比较数据；
- stable ABI 在 2 个编译器版本上通过；
- cache 在 10–100 agents 真实 workload 下达到指标；
- registry 重启不丢包和 blob，GitHub 依赖可离线重建。

### P3（6–12 个月）：研究/生态

- [ ] multi-shot effects（如果仍有必要）
- [ ] contracts / formal verification
- [ ] GPU/NPU/plugin ABI（如果选这个 beachhead）
- [ ] 1000-agent 目标（先证明 100）
- [ ] 生态/registry/IDE 扩展

---

## 7. 验收指标

### 7.1 安全

- safe code fuzz/ASan/UBSan 无 UB；
- 非穷尽 match 编译错误；
- 越界索引编译错误或 runtime trap；
- Copy/Drop 互斥；
- FFI/raw pointer 必须 unsafe。

### 7.2 一致性

- `saq check` 通过 ⇒ `saq build` 通过；
- 每个 parser 支持的构造都有 check/build/run 测试；
- spec 示例全部可编译。

### 7.3 语言完整性

- `Option/Result/String/Vec/Box/HashMap` 可用；
- 闭包/tuple/slice/iterator/derive 可用；
- 5k 行真实程序无需 compiler patch。

### 7.4 Agent

- 首次编译通过率、迭代次数、token 消耗、测试通过率；
- 与 Go/Rust/TypeScript 对比；
- 失败案例可归因到语言/工具/文档，而不是“模型太笨”。

### 7.5 缓存

- 100 agents、duplicate build < 1%、hit rate > 80%；
- 磁盘配额内收敛；
- 无 stale artifact；
- 编译器 fingerprint 包含 build hash；
- 远程 worker 默认认证/加密。

### 7.6 文档

- 每个 MUST 有 conformance test；
- 每个 diagnostic code 有文档；
- `docs/status.md` 自动生成；
- 不再出现 README/docs/spec 互相矛盾。

### 7.7 包管理

- Git/GitHub 依赖可 resolve、build、vendor、offline 重建；
- lockfile 固定 exact commit，tag 移动不改变已有 lockfile；
- 普通 `saq build` 自动处理 manifest 依赖，不静默忽略；
- registry 重启不丢包元数据和 blob；
- 有一个可用的 public registry 或 GitHub index；
- 包管理文档中的每个示例都在 CI 跑通。

---

## 8. 战略建议

### 8.1 拆成两个产品/两个发布节奏

| 产品 | 现状 | 建议 |
|---|---|---|
| Saqima Cache/Manager | 最强，语言无关 action 已设计 | 先服务 C/C++/Rust/Go 的 agent 团队；独立发布 |
| Saqima Language | 原型，核心不完整 | 回到 0.2，缩小 scope，先做 core/std/safety |

理由：

- 缓存层现在就能拿真实用户和数据；
- 语言需要 2–3 年，绑定会拖累缓存层；
- 1000-agent 的痛点（重复编译、磁盘、隔离）不依赖 Saqima 语言。

### 8.2 选一个 beachhead

**选项 A：agent 写的后端服务**

优先：

- std/net/HTTP/TLS/JSON；
- Vec/HashMap/String/闭包；
- async/await + reactor；
- 简单所有权（甚至 GC/refcount）；
- 快速编译 + 优秀诊断。

放弃/延后：

- OS/GPU/科学计算；
- stable ABI；
- unsafe/allocator（可以放“系统 profile”）。

**选项 B：系统基础设施**

优先：

- unsafe/allocator/FFI；
- ownership/lifetime；
- stable ABI；
- 无 GC；
- 性能/可预测性。

放弃/延后：

- 花哨 effects；
- 大规模应用生态；
- 对 agent 低错误率的天真假设。

**不要同时做 A 和 B。** 这是当前语言最根本的设计矛盾。

### 8.3 不要用“1000 agents”证明语言

1000-agent 是缓存层的目标，不是语言可用性的证明。语言需要：

- agent eval；
- 真实 5k 行程序；
- 安全/一致性；
- 文档可信。

### 8.4 如果只能做三件事

1. **让 safe code 真安全，并保证 check 绿等于 build 绿。**
2. **补齐 core std：String/Vec/Box/Option/Result/闭包/迭代器/derive。**
3. **做语义减法：砍 multi-shot/ambient effects/parser 宏，统一语法；同时把缓存层独立出去。**

---

## 9. 需要作者决策的问题

1. Saqima 的首要目标是 **系统语言** 还是 **agent 应用语言**？
2. effects 保留吗？保留的话，是 **capability 参数** 还是 **one-shot handlers**？
3. ownership/lifetime：实现显式生命周期，还是简化为 NLL + 引用计数/GC profile？
4. stable ABI 是否继续作为 v1 核心？还是先做 same-compiler incremental + 小 boundary？
5. 是否接受删除 multi-shot / `resume` / stackful fibers？
6. 是否接受把缓存层独立成语言无关产品？
7. 第一个“真实 demo”是什么？（HTTP 服务 / CLI / 编译器工具？）
8. 是否接受“没有端到端证明就不加语法”的治理规则？

---

## 10. 附录

### A. 复现源码

#### R1：非穷尽 match

```saqima
module test.nonexhaustive;

enum E { A, B }

fn pick(x: E) -> i32 {
    match x {
        E::A => 42,
    }
}

fn main() -> i32 {
    let v = pick(E::B);
    println_i32(v);
    0
}
```

观察：`saq check` 通过；`saq build` 通过；运行输出不确定；LLVM IR 中 `%t8 = alloca i32` 未初始化即 `load`。

#### R2：数组越界

```saqima
module test.oob;

fn main() -> i32 {
    let a = [10, 20, 30];
    let i = 5;
    println_i32(a[i]);
    0
}
```

观察：check 通过；运行打印 `80513408`（任意栈内存）。

#### R3：Copy + Drop

```saqima
module test.copydrop;

struct R { x: i32 }

impl Drop for R {
    fn drop(&mut self) {
        println_i32(self.x);
    }
}

fn consume(r: R) -> i32 {
    r.x
}

fn main() -> i32 {
    let a = R { x: 7 };
    let v = consume(a);
    println_i32(v);
    let _ = a;
    0
}
```

观察：输出 `7 7 7`，同一个逻辑值被 drop 3 次。

#### R4：生命周期语法

```saqima
module test.lifetime;

fn first<'a>(a: &'a i32, b: &'a i32) -> &'a i32 {
    a
}

fn main() -> i32 {
    let x = 5;
    let y = 6;
    let z = first(&x, &y);
    *z
}
```

观察：`SAQ1004: cannot infer type parameter 'a`。

#### R5：match guard

```saqima
module test.guard;

fn main() -> i32 {
    let x = 5;
    match x {
        n if n > 0 => 1,
        _ => 0,
    }
}
```

观察：check 通过；build 报 `unsupported code generation: match guards`。

#### R6：函数值

```saqima
module test.fnvalue;

fn add(a: i32, b: i32) -> i32 { a + b }

fn main() -> i32 {
    let f = add;
    f(40, 2)
}
```

观察：check 通过；build 报 `unsupported code generation: first-class function values`。

#### R7：闭包

```saqima
module test.closure;

fn main() -> i32 {
    let f = |x: i32| x + 1;
    f(41)
}
```

观察：parse error `expected an expression, found '|'`。

#### R8：多错误

```saqima
module test.bad;

fn main() -> i32 {
    let a = ;
    let b = ;
    let c = ;
    0
}
```

观察：只报第一个 `expected an expression, found ';'`。

### B. 关键文件索引

| 文件 | 作用 |
|---|---|
| `draft/language_specs.md` | 2216 行语言 spec（大量 MUST，部分未实现） |
| `PLAN.md` | 生态计划与状态 |
| `README.md` | 对外状态声明 |
| `docs/04-language-frontend.md` | 前端/类型/effects/async 设计 |
| `docs/05-abi.md` | stable ABI 设计 |
| `docs/11-tooling.md` | LSP/agent API |
| `docs/14-roadmap.md` | 路线图 |
| `docs/21-language-subset.md` | 当前可执行子集 |
| `docs/22-project-compiler.md` | 项目级编译 |
| `crates/saqima-typeck/src/hir.rs` | Copy/Drop 判定 |
| `crates/saqima-typeck/src/checker.rs` | 类型/effect/match 检查 |
| `crates/saqima-codegen-llvm/src/typed.rs` | LLVM lowering（match/index/effect） |
| `crates/saqima-parser/src/parser.rs` | parser/宏特判/路径/生命周期 |
| `crates/saqima-common/src/diagnostic.rs` | 诊断结构（无 fix） |
| `crates/saqima-driver/src/lib.rs` | compiler fingerprint |
| `crates/saqima-std/src/lib.rs` | 23 行 std facade |
| `libs/saqima-network/GAP.md` | Tokio 子集的能力边界 |
| `libs/saqima-network/patches/README.md` | 22 个 compiler patch |

### C. 术语

- **check/build 分叉**：`saq check` 通过，但 `saq build` 因 codegen 不支持而失败。
- **ambient handler**：handler 不是参数，而是通过 thread-local/动态作用域隐式查找。
- **safe code UB**：语言宣称 safe 的代码可以触发未定义行为。
- **middle layer**：primitives 之上、effects/async 之下的基础类型/容器/闭包/迭代器层。
- **beachhead**：第一个真正要赢的使用场景，而不是所有场景。

### D. 不应该做的事

- 不要继续给 parser 加特殊宏；
- 不要在没有 core std 的情况下继续加 effects/async 高级特性；
- 不要用“1000 agents”作为语言完成的证据；
- 不要保留“接受语法但不实现”的兼容层；
- 不要让库通过 patch 编译器来获得基础能力；
- 不要同时承诺系统语言和 agent 应用语言。

---

## 11. 结语

这个项目最难得的不是想法，而是工程执行：缓存、服务器、worker、包管理、LSP、debugger 这些硬工程都真的写出来了。

现在最该做的是把同样的工程纪律用在语言核心上：

> **先定义、再实现、再冻结。**

语言不是 feature list；语言是 agent 每次写代码时唯一不能出错的契约。

如果这份 review 只能留下一句话：

> **先让 Saqima 成为一个能安全写完一个真实程序的小语言，再让它成为一个能支撑 1000 agents 的生态。**
