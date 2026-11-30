# Preview Compiler — Architecture and Self-Hosting Plan

> 目标：用 Saqima 语言实现 Saqima 编译器；**不实现 LLVM backend**。
> 当前交付：Saqima-hosted lexer + parser + type checker + LLVM IR emitter，覆盖 integer/control-flow 子集。
> 状态：**preview / bootstrap stage**，不是完整 Saqima 编译器。

---

## 1. 目标拆解

“完整 Saqima 编译器”至少包括：

1. lexer；
2. parser；
3. AST / HIR；
4. name resolution / module graph；
5. type checker；
6. effect checker；
7. ownership / borrow checker；
8. canonical IR；
9. ABI / interface lowering；
10. LLVM IR emitter（本目标明确排除 LLVM backend/object/link）。

当前 Saqima 语言还不足以表达 1–9 的全部结构。因此 preview 采用**可验证的 bootstrap 子集**：

- 用 Saqima 写 lexer/parser/typecheck/IR emitter；
- 只支持 integer + control-flow；
- 输出 textual LLVM IR；
- 用 Rust-hosted `saq` 构建 previewc；
- 用 `clang` 仅验证 `.ll`；
- 用 Rust-hosted 编译器对同一 fixture 做行为对照。

这不是宣称“完整编译器已完成”，而是把自举路径做成一个真实、可测试的 stage。

---

## 2. Pipeline

```text
source (.sqi)
  |
  v
Lexer (getchar, one-token lookahead)
  |
  v
Recursive-descent parser
  |
  v
Expression type checker (i32 / bool)
  |
  v
LLVM IR text (.ll)
  |
  X   no LLVM backend / object / link
```

对应文件：

```text
preview/src/main.sqi
  token kinds
  keyword hashes
  SymTab
  Parser
    next_token / next_raw / unread
    parse_block_body / parse_stmt
    parse_decl / parse_assign / parse_print / parse_return
    parse_if / parse_while
    parse_expr -> parse_or -> parse_and -> parse_cmp -> parse_add -> parse_mul -> parse_unary -> parse_primary
    LLVM IR emission inline
```

---

## 3. 支持的语法

```text
program := "module" <tokens> ";" "fn" "main" "(" ")" "->" "i32" block EOF

block := "{" stmt* "}"

stmt := "let" ident "=" expr ";"
      | "var" ident "=" expr ";"
      | ident "=" expr ";"
      | "if" expr? block ("else" block)?
      | "while" expr? block
      | "return" expr ";"
      | "print_i32" "(" expr ")" ";"
      | "println_i32" "(" expr ")" ";"

expr := or
or   := and ("||" and)*
and  := cmp ("&&" cmp)*
cmp  := add (("==" | "!=" | "<" | "<=" | ">" | ">=") add)*
add  := mul (("+" | "-") mul)*
mul  := unary (("*" | "/" | "%") unary)*
unary:= "-" unary | "!" unary | primary
primary := INT | "true" | "false" | ident | "(" expr ")"
```

说明：

- `if`/`while` 同时接受 `if cond { ... }` 和 `if (cond) { ... }`；
- `module` 声明只被跳过，不解析成 module graph；
- 只允许 `fn main() -> i32`；
- 只有 `print_i32`/`println_i32` 两个内建调用；
- 不支持 `else if` 语法；可以写 `else { if ... }`；
- 不支持 `for`、`match`、`struct`、`enum`、`trait`、`impl`、effects、async。

---

## 4. 词法

- 输入：stdin，通过 FFI `getchar()` 读取；
- 单 token lookahead + 单字符 pushback；
- 支持 `//` 行注释和 `/* ... */` 块注释；
- 标识符/关键字：`hash = hash * 131 + byte`，同时记录长度；
- 关键字通过 `(hash, len)` 分类；
- 整数只支持非负字面量；负数由 unary `-` 生成；
- 字符串字面量不支持（preview 的 diagnostics 使用静态字符串）。

### 为什么用 hash 而不是真实字符串

当前 Saqima：

- 没有可构造的 `String`；
- 没有 `Vec<u8>`；
- 没有可变数组/字节缓冲；
- 没有 heap/allocator；
- 没有 `Box`。

所以 preview 不能保存源码中的标识符文本。它用 32-bit hash 作为标识符身份：

- symbol table 存 hash；
- LLVM IR 变量名用 `v<hash>`；
- 错误消息是静态字符串，不带源码 token 文本。

这是 preview 的明确限制，不是最终设计。

---

## 5. 类型检查

preview 只有两个类型：

```text
i32  = 0
bool = 1
```

规则：

- `let` / `var` 初始化必须是 `i32`；
- 赋值值必须是 `i32`；
- `return` 值必须是 `i32`；
- `print_i32` / `println_i32` 参数必须是 `i32`；
- `if` / `while` 条件必须是 `bool`；
- `+ - * / %` 要求两个 `i32`，结果 `i32`；
- 比较要求两个 `i32`，结果 `bool`；
- `&& ||` 要求两个 `bool`，结果 `bool`；
- `!` 要求 `bool`，结果 `bool`；
- unary `-` 要求 `i32`，结果 `i32`；
- 变量只能是 `i32`；preview 不支持 `bool` 变量。

符号表：

- 固定 16 个 hash 槽；
- 一个 bitmask 记录 mutable；
- `let` 不可赋值，`var` 可赋值；
- 没有 block scope：所有声明在 `main` 内全局可见；
- 重名拒绝；
- 符号表满拒绝。

---

## 6. LLVM IR lowering

### 6.1 变量

`let`/`var` 都 lower 成：

```llvm
%v<hash> = alloca i32
store i32 %t0, ptr %v<hash>
```

读取：

```llvm
%t1 = load i32, ptr %v<hash>
```

### 6.2 整数/布尔常量

整数：

```llvm
%t0 = add i32 0, 42
```

`true`：

```llvm
%t0 = icmp eq i32 0, 0
```

`false`：

```llvm
%t0 = icmp eq i32 0, 1
```

### 6.3 算术/比较/逻辑

```llvm
%t2 = add i32 %t0, %t1
%t3 = sub i32 %t0, %t1
%t4 = mul i32 %t0, %t1
%t5 = sdiv i32 %t0, %t1
%t6 = srem i32 %t0, %t1
%t7 = icmp eq i32 %t0, %t1
%t8 = icmp slt i32 %t0, %t1
%t9 = and i1 %t0, %t1
%t10 = or i1 %t0, %t1
%t11 = xor i1 %t0, true
```

### 6.4 if / else

```llvm
br i1 %cond, label %L0, label %L1
L0:
  ...
  br label %L2
L1:
  ...
  br label %L2
L2:
  ...
```

### 6.5 while

```llvm
br label %L0
L0:
  %cond = ...
  br i1 %cond, label %L1, label %L2
L1:
  ...
  br label %L0
L2:
  ...
```

### 6.6 print

```llvm
declare i32 @printf(ptr, ...)
@.fmt_i32 = private unnamed_addr constant [3 x i8] c"%d\00"
@.fmt_i32_nl = private unnamed_addr constant [4 x i8] c"%d\0A\00"

call i32 (ptr, ...) @printf(ptr @.fmt_i32_nl, i32 %t0)
```

### 6.7 main

```llvm
define i32 @main() {
entry:
  ...
  ret i32 %result
}
```

没有显式 return 时补 `ret i32 0`。

---

## 7. 当前验证

运行：

```bash
./preview/scripts/test.sh
```

它做：

1. `saq build preview/src/main.sqi` 构建 previewc；
2. previewc 生成 `.ll`；
3. `clang` 验证 `.ll` 并生成临时可执行文件；
4. 运行 preview 产物，对比 `.expected` / `.exit`；
5. 用 Rust-hosted `saq` 编译同一 fixture，对比 stdout/exit；
6. 负向 fixture 必须被 previewc 拒绝并输出 `error:`。

覆盖：

- 算术；
- while + if/else；
- bool 逻辑/比较；
- 负数；
- `print_i32` 无换行；
- 未定义变量；
- `let` 赋值；
- 非 bool 条件。

---

## 8. 为什么这不是“完整 Saqima 编译器”

因为当前 Saqima 语言本身缺少实现完整编译器所需的基本结构：

| 能力 | 当前 Saqima | 对完整编译器的必要性 |
|---|---|---|
| `Vec<T>` / `Box<T>` | 没有 | token/AST/类型/诊断列表 |
| 可构造 `String` | 没有 | 源码标识符、错误消息、IR 文本 |
| slice/tuple | typeck 拒绝 | parser/AST API |
| 递归 enum | 不支持 | AST/类型表示 |
| 闭包/函数值 | 不完整 | visitor/parser combinator |
| 可变数组元素赋值 | 不支持 | token buffer / AST arena |
| `unsafe` block/allocator | 没有 | 自管理内存 |
| 完整 module graph | 不完整 | 多模块项目 |
| borrow/effect checker | 原型 | 完整 Saqima 检查 |
| canonical IR/ABI | partial | 稳定 IR/ABI |

preview 通过固定 16 槽 symbol table、hash 标识符、单文件输入、单 `main`、只支持 i32 来绕过这些限制。这是**有意的 bootstrap 取舍**，不是完整实现。

---

## 9. 自举路线图

### P0 — 可执行 bootstrap（当前）

- [x] Saqima 写 lexer；
- [x] Saqima 写 parser；
- [x] Saqima 写 expression type checker；
- [x] Saqima 写 LLVM IR emitter；
- [x] pass/fail fixtures；
- [x] 与 Rust-hosted 编译器行为对照；
- [x] 不实现 LLVM backend。

### P1 — 语言地基（阻塞项）

- [ ] `Vec<T>`/`Box<T>`/可构造 `String`；
- [ ] slice/tuple；
- [ ] 递归 enum / heap AST；
- [ ] 闭包/函数值；
- [ ] 可变数组元素赋值；
- [ ] `unsafe` block / allocator。

### P2 — 完整前端

- [ ] 完整 Saqima lexer（字符串、字符、所有 token）；
- [ ] module/import/name resolution；
- [ ] struct/enum/trait/impl/generic AST；
- [ ] pattern matching/for/range；
- [ ] 完整 diagnostics（span、源码文本、多错误恢复）。

### P3 — 语义检查

- [ ] 完整 type checker；
- [ ] effect checker；
- [ ] ownership/borrow checker；
- [ ] interface hash / ABI metadata。

### P4 — IR

- [ ] canonical IR；
- [ ] LLVM IR emitter for full subset；
- [ ] source maps/debug info metadata；
- [ ] 不实现 object/link/LLVM backend。

### P5 — Bootstrap

- [ ] previewc 能编译 `preview/src/main.sqi` 自身；
- [ ] 比较 Rust-hosted 和 Saqima-hosted 的输出/行为；
- [ ] fixed-point：用 Saqima-hosted compiler 再编译一次，产物一致。

---

## 10. 已知问题 / preview 限制

- 只支持 `fn main`；
- 只支持 `i32` 变量；
- 16 个符号上限；
- 没有 block scope；
- hash 可能碰撞；
- 没有源码文本/span，错误是静态消息；
- 没有多错误恢复；
- 没有宏/闭包/trait/generic/effects/async；
- 没有完整 canonical IR/ABI；
- 没有 object/link/LLVM backend；
- 错误输出到 stdout（当前语言没有 stderr builtin）；
- `return` 之后不允许再写语句；
- `if`/`while` 条件必须是 bool；
- 不支持 `else if` 简写；
- 不支持 `print_str`/字符串；
- 生成的 IR 没有 target triple（clang 会 warning）；
- alloca 在声明处而不是 entry block 顶部；
- 没有优化；
- 没有 source map。

---

## 11. 设计决策

### 为什么用 hash 标识符

没有 `String`/`Vec<u8>`，只能存整数。hash 是当前语言下最小可工作的符号身份。

### 为什么用 alloca + load/store

不构建 SSA/CFG 中端；直接按语句生成 LLVM IR。这样 parser/typechecker 可以做增量扩展，后续再引入 canonical IR。

### 为什么用 `printf`

`print_i32`/`println_i32` 是现有 Saqima builtins；LLVM IR 通过 libc `printf` 实现同样的行为。运行时依赖 libc，不依赖 LLVM backend。

### 为什么测试用 clang

previewc 只输出 `.ll`。clang 是外部 verifier，不是 previewc 的组成部分。没有 clang 时，仍可检查 `.ll` 文本或交给其他 LLVM IR consumer。

---

## 12. 验收标准（preview）

- `saq check preview/src/main.sqi` 通过；
- `saq build preview/src/main.sqi` 成功；
- `./preview/scripts/test.sh` 输出 `preview compiler: OK`；
- 每个 pass fixture 的 stdout/exit 与 Rust-hosted 编译器一致；
- 每个 fail fixture 被拒绝并输出 `error:`；
- previewc 不生成 C、不调用 clang、不生成 object/executable。

---

## 13. 结论

**当前交付是一个真实可运行、可测试的 Saqima-hosted 编译器前端 + LLVM IR emitter，覆盖 integer/control-flow 子集。**

它不是完整 Saqima 编译器；完整自举被语言基础能力（Vec/String/Box/slice/tuple/closure/unsafe/heap）阻塞。preview 的价值是把自举路径、验证方法和后续拆分固定下来，而不是用 C 或 Rust 假装完成。
