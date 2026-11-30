# Saqima Preview Compiler (self-hosted)

> 状态：**preview / bootstrap stage**
> 实现语言：Saqima（`preview/src/main.sqi`）
> 目标后端：**textual LLVM IR (`.ll`)**；不实现 LLVM backend、object emission 和 linking
> 验证方式：用现有 Rust-hosted `saq` 构建 previewc；用 `clang` 仅作为 `.ll` 的外部验证器

---

## 1. 这是什么

这是用 Saqima 语言写的 Saqima 子集编译器 preview：

```text
source (.sqi)
  -> lexer
  -> recursive-descent parser
  -> small symbol table
  -> expression type checking
  -> textual LLVM IR (.ll)
```

它覆盖 Saqima 的 **integer + control-flow 可执行子集**：

- `module` 声明（跳过 module 名）；
- `fn main() -> i32`；
- `let` / `var`；
- 整数赋值；
- `if` / `else`；
- `while`；
- `return`；
- `+ - * / %`；
- `== != < <= > >=`；
- `&& || !`；
- `print_i32` / `println_i32`；
- 括号、注释（`//`、`/* */`）。

它不实现：

- struct / enum / trait / impl；
- 泛型 / associated types / dyn；
- effects / async / await / spawn；
- 模块解析 / import；
- 完整 borrow checker / NLL；
- 函数定义（除 `main`）和函数调用（除 print builtins）；
- 字符串、数组、slice、tuple、闭包；
- 完整 canonical IR / ABI；
- LLVM backend / object / link。

**对 preview 子集，pipeline 是完整且端到端可验证的；对完整 Saqima，当前语言还不能自举。** 具体阻塞见 [`COMPILER.md`](COMPILER.md)。

---

## 2. 快速开始

```bash
# 从仓库根目录构建 Rust-hosted 编译器（如果还没有）
cargo build -p saqima-cli

# 构建 previewc（用 Saqima 写的编译器）
./preview/scripts/build.sh

# 编译一个 fixture，输出 LLVM IR
./preview/bin/previewc < preview/tests/pass/arithmetic.sqi > /tmp/arithmetic.ll

# 外部验证：clang 只用于把 .ll 变成可执行文件
clang /tmp/arithmetic.ll -o /tmp/arithmetic
/tmp/arithmetic
# stdout: 43
# exit: 43
```

注意：`previewc` 本身只输出 `.ll` 文本，不调用 clang，也不生成 object/executable。

运行完整测试：

```bash
./preview/scripts/test.sh
```

预期：

```text
==> build previewc (written in Saqima)
==> pass fixtures: preview LLVM IR vs Rust-hosted compiler
ok arithmetic (stdout and exit 43 match)
ok control (stdout and exit 17 match)
ok logic (stdout and exit 0 match)
ok negative (stdout and exit 251 match)
ok print_no_newline (stdout and exit 0 match)
==> fail fixtures: rejecting invalid programs
ok mutate_let (rejected with diagnostic)
ok type_error (rejected with diagnostic)
ok undefined (rejected with diagnostic)
preview compiler: OK
```

---

## 3. 为什么不是 C 代码生成

最初为了最快跑通 pipeline，preview 里临时用过 C 作为中间目标。现在已移除：

- 当前 `previewc` 直接输出 **textual LLVM IR**；
- 不生成 C；
- 不调用 clang；
- 不实现 LLVM backend（没有 object 文件、没有 linker、没有 LLVM C++ API）。

测试脚本里的 `clang` 只是外部 verifier：它把 `.ll` 编译成可执行文件，用来证明 IR 合法且行为与 Rust-hosted 编译器一致。它不是 previewc 的后端。

这也对应现有 Rust 编译器的做法：source -> canonical IR -> **textual LLVM IR** -> clang。preview 只做到 `.ll`，不包含后半段 backend。

---

## 4. 目录结构

```text
preview/
  README.md                 # 本文件
  COMPILER.md               # 架构、语法、自举阻塞、完整编译器路线图
  src/
    main.sqi                # lexer/parser/typecheck/LLVM IR emitter
  tests/
    pass/*.sqi              # 与 Rust-hosted 编译器对照的正向 fixture
    pass/*.expected         # 期望 stdout
    pass/*.exit             # 期望 exit code
    fail/*.sqi              # 应被拒绝的 fixture
  scripts/
    build.sh                # 用 saq 构建 preview/bin/previewc
    test.sh                 # 构建 + 正/负 fixture + IR verifier + 行为对照
```

---

## 5. 当前验证

`./preview/scripts/test.sh` 会做三层验证：

1. 用 **Rust-hosted `saq`** 构建 `previewc`，证明 Saqima 源本身能被检查/编译；
2. 用 `previewc` 把 fixture 编译成 `.ll`，再用 `clang` 验证 IR 合法；
3. 同时用 Rust-hosted `saq` 编译同一 fixture，比较 stdout 和 exit code，证明 preview 与现有编译器在子集上语义一致。

负向 fixture 验证：

- `if` 条件不是 `bool`；
- 使用未定义变量；
- 对 `let` 绑定赋值。

---

## 6. 完整 Saqima 自举还缺什么

当前 Saqima 语言本身缺少实现完整编译器所需的基础设施：

| 需要 | 当前状态 | 影响 |
|---|---|---|
| `Vec<T>` / `Box<T>` / 可变数组 | 没有 | 不能构建 token/AST/类型表/诊断列表 |
| 可构造 `String` | 只有静态字面量 | 不能保存源码标识符、错误消息、IR 文本 |
| slice / tuple | parser 支持、typeck 拒绝 | 不能做常见 parser/AST API |
| 闭包 / 函数值 | 不完整 | 不能写 parser combinator / visitor |
| 递归 enum / 堆对象 | 不支持 | 不能表示完整 AST/类型 |
| `unsafe` block / allocator | 没有 | 不能实现自己的 arena/heap |
| 完整 module/import 解析 | 不完整 | 不能编译多模块项目 |
| borrow/effect/type checker | 原型 | 不能检查完整 Saqima |
| canonical IR / ABI lowering | partial | 不能生成稳定 IR/ABI |

这些不是 preview 代码能单独绕过的；它们需要语言/编译器本身先补。详细清单和阶段计划见 [`COMPILER.md`](COMPILER.md)。

---

## 7. 下一步

1. 保持 preview 作为**可执行的 bootstrap stage**，不要为了“看起来完整”而假装支持未实现语法。
2. 等语言补齐 `Vec/String/Box/slice/tuple/closure` 后，把固定 16 槽 symbol table 换成真实 hash map，把 hash 名称换成真实字符串。
3. 加入完整 AST/类型表示，扩展 parser 到 struct/enum/trait/generic。
4. 加 name resolution、module/import、borrow/effect checker。
5. 生成 canonical IR，再做 LLVM IR emitter（仍不实现 backend）。
6. 最终用 Saqima 写出的编译器编译 `preview/src/main.sqi` 自身，做 fixed-point bootstrap 测试。

---

## 8. 一句话

**previewc 是一个真实可运行、可测试的 Saqima-hosted 编译器前端 + LLVM IR emitter；它证明了自举路径，但没有假装已经完成完整 Saqima 编译器。**
