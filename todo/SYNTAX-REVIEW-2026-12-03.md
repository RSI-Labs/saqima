# Saqima 语法专项 Review（2026-12-03）

## 0. 范围与方法

- 基线：`main` @ `aa7b640`（lexer / parser / AST / formatter / import / attribute / 文档）
- 方法：
  - 逐段阅读 `saqima-lexer`、`saqima-parser`、`saqima-ast`、`saqima-format` 及 import/visibility 相关代码；
  - 用 `saq fmt`（parse + format）、`saq check`（parse + typeck）、`saq build/run`、`saq interface` 对最小片段做复现；
  - 对 formatter 输出再做一次 `saq fmt`/`saq check`，检查 round-trip；
  - 对比格式化前后的 interface hash 与 `.smi` signature。
- 基线测试（全部通过，说明下列问题均未被现有测试覆盖）：

```text
cargo test -q -p saqima-lexer -p saqima-parser -p saqima-format
saqima-lexer:   7 passed
saqima-parser: 16 passed + 1 integration test passed
saqima-format: 12 passed
```

项目内全部 `.sqi` 文件（`examples/` + `libs/`，共 32 个）均可用 `saq fmt` 解析：

```text
parsed_ok=32 failed=0
```

> 说明：P0 表示会静默改变语义、泄漏可见性，或 formatter 产出不可重新解析的代码；P1 表示常见语法被拒绝或语义信息被丢弃；P2 表示一致性、诊断质量、文档漂移或需要产品决策的问题。

## 1. 问题索引

| 状态 | ID | 级别 | 问题 |
|---|---|---|---|
| [ ] | SYN-001 | P0 | `pub(crate)` 被当成 `pub`，跨模块可见性被放大 |
| [ ] | SYN-002 | P0 | 选择性 import、alias 被接受但不生效；glob 标记被 formatter 丢弃 |
| [ ] | SYN-003 | P0 | enum 判别值被解析后静默丢弃 |
| [ ] | SYN-004 | P0 | formatter 改写 `#[safety]` 文本并改变 interface hash |
| [ ] | SYN-005 | P0 | formatter 把 `& &T` 输出为不可解析的 `&&T` |
| [ ] | SYN-006 | P0 | formatter 把 `t.0 .1` 输出为不可解析的 `t.0.1` |
| [ ] | SYN-007 | P0 | formatter 把一元组 pattern `(x)` 输出为不可解析的 `(x,)` |
| [ ] | SYN-008 | P1 | `break value` 在 block statement 中完全不可用 |
| [ ] | SYN-009 | P1 | 源码中的 tuple 字段链 `t.0.1` 无法解析 |
| [ ] | SYN-010 | P1 | 嵌套引用类型 `&&T` 无法解析 |
| [ ] | SYN-011 | P1 | 泛型关联调用 `A<i32>::make()` / `A::<i32>::make()` 均失败 |
| [ ] | SYN-012 | P1 | 泛型 bound 的实参被 formatter 丢弃，interface hash 随之变化 |
| [ ] | SYN-013 | P1 | `(x)` 被当成一元组 pattern，缺少括号 pattern |
| [ ] | SYN-014 | P1 | `dyn Trait<T>` 位置实参被拒绝，只接受 `Assoc = T` |
| [ ] | SYN-015 | P1 | `&'a self` 生命周期 self 参数被拒绝 |
| [ ] | SYN-016 | P1 | `let` 解构 pattern 不支持 |
| [ ] | SYN-017 | P1 | `static` / `defer` / `ref` / `~` / `@` / 复合赋值是“死语法” |
| [ ] | SYN-018 | P2 | 尾逗号规则高度不一致 |
| [ ] | SYN-019 | P2 | `return` / `break` / `continue` 在 tail 位置强制分号 |
| [ ] | SYN-020 | P2 | 负数 pattern、range pattern 不支持 |
| [ ] | SYN-021 | P2 | `#[name = value]`、属性字符串、空泛型 `<>` 的解析/格式化问题 |
| [ ] | SYN-022 | P2 | 上下文关键字与“关键字路径段”不一致 |
| [ ] | SYN-023 | P2 | 数字字面量 lexer 过宽，非法字面量到 check 才报错 |
| [ ] | SYN-024 | P2 | BOM、字符/生命周期歧义的诊断质量 |
| [ ] | SYN-025 | P2 | `async move`、`unsafe impl` 被接受后静默忽略 |
| [ ] | SYN-026 | P2 | `await x` 与 `x.await` 双语法并存 |
| [ ] | SYN-027 | P2 | parser 内写死 `join!` / `select!` / `timeout!` |
| [ ] | SYN-028 | P2 | formatter 默认 1 空格缩进、非 lossless CST、注释会移动 |
| [ ] | SYN-029 | P2 | 文档与实现漂移（import items、属性、async、tuple/slice） |
| [ ] | SYN-030 | P2 | `generic_call_ahead` 误判 `a < b > (c)` 为 `a<b>(c)` |
| [ ] | SYN-031 | P2 | contract 后写分号会被误解析为 body-less 声明 |
| [ ] | SYN-032 | P2 | 未支持构造的诊断与局部 item 规则不完整 |
| [ ] | SYN-033 | P2 | `module` / `import` / 类型表达式使用三种路径分隔符 |
| [ ] | SYN-034 | P2 | `!` 同时承担 not、never、effect、宏前缀四种角色 |
| [ ] | SYN-035 | P2 | struct literal 与 block 依赖 lookahead，语法非上下文无关 |
| [ ] | SYN-036 | P1 | `as` 与一元运算优先级/负浮点转无符号语义与 Rust 不一致 |

---

## 2. P0：语义静默改变 / formatter 产出坏代码

### [ ] SYN-001 `pub(crate)` 被当成 `pub`

- 位置：`crates/saqima-parser/src/parser.rs:478-502`、`crates/saqima-ast/src/lib.rs:57-62`、`crates/saqima-format/src/lib.rs:454-458`
- 现状：`parse_visibility` 会跳过 `pub(...)` 的括号内容并统一返回 `Visibility::Public`；AST 只有 `Private`/`Public`，formatter 也只输出 `pub`。
- 复现：

```sqi
// src/lib/secret.sqi
module lib.secret;
pub(crate) fn hidden() -> i32 { 7 }
```

```sqi
// src/main.sqi
module app.main;
import lib.secret;
fn main() -> i32 { hidden() }
```

```text
saq build <project>  -> exit 0
<output>             -> 7
saq fmt .../secret.sqi -> pub fn hidden() -> i32
```

- 影响：用户以为限制了 crate 内可见性，实际对所有导入模块公开；formatter 还会把源码中的限制永久删掉。
- 建议：实现 crate/module 级可见性并写入 interface；在实现前，`pub(...)` 应直接报“unsupported visibility”，不要静默降级。
- 测试：跨模块调用 `pub(crate)` 必须失败；formatter 必须保留限制或拒绝格式化。

### [ ] SYN-002 选择性 import、alias 被接受但不生效

- 位置：`crates/saqima-parser/src/parser.rs:586-646`、`crates/saqima-driver/src/project.rs:486-505`、`crates/saqima-format/src/lib.rs:233-252`
- 现状：
  - `Import` 保存了 `items`/`alias`，但 project 构建依赖时只使用 `import.path`；
  - `import lib.items::{first};` 之后调用未导入的 `second()` 仍然 build/run 成功；
  - `import lib.items as items; items::first()` 报 `SAQ1002: unknown value items::first`；
  - `import lib.items::*;` 可以解析，但 formatter 输出 `import lib.items;`，`*` 丢失。
- 复现：

```sqi
module app.main;
import lib.items::{first};
fn main() -> i32 { second() } // build 成功，返回 2
```

```text
saq build <project>  -> exit 0
<output>             -> 2
```

- 影响：import 语法对用户是“选择性导入”的承诺，实际是整模块导入；alias 完全不可用；glob 语义无法 round-trip。
- 建议：在 name resolution 中落实 `items`/`alias`/glob；如果暂不支持，parser 应拒绝并给出明确错误。
- 测试：只导入 `first` 时 `second` 必须报未定义；alias 必须能解析；`fmt` 后 glob 标记必须保留。

### [ ] SYN-003 enum 判别值被静默丢弃

- 位置：`crates/saqima-parser/src/parser.rs:809-813`、`crates/saqima-ast/src/lib.rs:184-188`、`crates/saqima-format/src/lib.rs:352-409`
- 现状：parser 用 `_discriminant` 解析了 `= expr`，但 `EnumVariant` 没有字段保存；formatter 不输出判别值；interface hash 在格式化前后相同。
- 复现：

```sqi
enum E { A = 5, B }
```

```text
saq fmt -> enum E { A, B }
saq check -> diagnostics: none
```

- 影响：用户以为 `A = 5` 会影响 tag/ABI/序列化，实际完全无效；formatter 会删除它。
- 建议：要么在 typeck/codegen/ABI 中实现显式 tag，要么在 parser 直接拒绝“enum discriminants are not supported”。
- 测试：`A = 5` 的 tag 值、匹配、格式化 round-trip、interface/ABI hash。

### [ ] SYN-004 formatter 改写 `#[safety]` 文本并改变 interface hash

- 位置：`crates/saqima-parser/src/parser.rs:424-476`、`crates/saqima-format/src/lib.rs:267-277`、`crates/saqima-typeck/src/ffi_contract.rs:194`
- 现状：属性参数由 token 拼接成字符串；`#[safety("caller must keep the pointer valid")]` 被格式化为 `#[safety(caller must keep the pointer valid)]`，再次解析时多个 token 被无分隔拼接为 `callermustkeepthepointervalid`。
- 复现：

```sqi
#[ffi(C)]
#[ownership(ptr = borrow_shared, ret = copy)]
#[safety("caller must keep the pointer valid")]
pub extern "C" fn f(ptr: *const u8) -> i32 { 1 }
```

```text
saq fmt ...
-> #[safety(caller must keep the pointer valid)]

saq interface <formatted>
-> "signature": "... #[safety(\"callermustkeepthepointervalid\")]"

interface hash: 172daf... -> ca4d43...
```

- 影响：格式化会改变 ABI 元数据、接口 hash 和缓存 key；safety 文本对下游不可读。
- 建议：属性解析保留字符串 token 的边界/引号，或 formatter 始终输出单个带引号字符串；格式化前后 interface hash 必须一致。
- 测试：多词 safety 描述的 format→check→interface hash；属性参数包含空格、逗号、括号、转义字符。

### [ ] SYN-005 formatter 把 `& &T` 输出为不可解析的 `&&T`

- 位置：`crates/saqima-lexer/src/lexer.rs:456-479`、`crates/saqima-parser/src/parser.rs:1294-1311`、`crates/saqima-format/src/lib.rs:1138-1153`
- 现状：`&&` 被 lexer 作为单个 `AmpAmp` token；`parse_type` 没有处理 `AmpAmp`；formatter 输出 `&` + `&T` 时没有插入空格，得到 `&&T`。
- 复现：

```sqi
fn f(x: & &i32) -> i32 { **x }
```

```text
saq fmt -> fn f(x: &&i32) -> i32
saq fmt <formatted> -> parse error: expected a type, found `&&`
```

- 影响：formatter 对自己刚格式化过的源码不可再解析；嵌套引用类型无法稳定表达。
- 建议：type 上下文拆分 `AmpAmp` 为两个 `Amp`，或 formatter 强制输出 `& &T`；表达式 `& &x` 同样处理。
- 测试：`&&T`、`& &T`、`&&x`、`& &x` 的 parse/format/check/run 和 idempotence。

### [ ] SYN-006 formatter 把 `t.0 .1` 输出为不可解析的 `t.0.1`

- 位置：`crates/saqima-lexer/src/lexer.rs:230-234`、`crates/saqima-parser/src/parser.rs:1627-1635`、`crates/saqima-format/src/lib.rs:801-804`
- 现状：lexer 在 `0` 后看到 `.1` 会合并成 `Float("0.1")`；parser 的字段访问只接受 `Int`；用户只能写 `t.0 .1` 规避，而 formatter 会去掉空格。
- 复现：

```sqi
let t = ((1, 2), 3);
t.0 .1
```

```text
saq fmt -> t.0.1
saq fmt <formatted> -> parse error: expected identifier, found float literal
```

- 另一个复现：直接写 `t.0.1` 也会在第一次 parse 失败。
- 影响：嵌套 tuple/tuple-struct 字段访问是常见语法；formatter 会制造坏代码。
- 建议：lexer 不在 `.` 后缺少数字时合并；或在 parser 将 `Float("0.1")` 在字段位置拆成 `.0`/`.1`；formatter 输出 `t.0 .1` 或括号。
- 测试：`.0.0`、`.0.1`、`.1.0`、嵌套 tuple struct；format round-trip 与运行结果。

### [ ] SYN-007 formatter 把一元组 pattern `(x)` 输出为不可解析的 `(x,)`

- 位置：`crates/saqima-parser/src/parser.rs:2582-2597`、`crates/saqima-format/src/lib.rs:1060-1073`
- 现状：`(x)` 被解析为 `Pattern::Tuple([x])`（一元组）；formatter 对一元组补 `,` 输出 `(x,)`；parser 的 tuple pattern 在逗号后不接受 `)`。
- 复现：

```sqi
match (7,) { (x) => x }   // parse + run -> 7
```

```text
saq fmt -> match (7,) { (x,) => x }
saq fmt <formatted> -> parse error: expected a pattern, found `)`
```

- 影响：formatter 产出不可解析的 pattern；`(x)` 与 Rust 直觉不一致。
- 建议：新增 `Pattern::Paren` 或把 `(expr_pattern)` 视为括号；tuple pattern 支持尾逗号；formatter 只在真正一元组时输出 `(x,)`。
- 测试：`(x)`、`(x,)`、`(x, y)`、嵌套与 or-pattern 的 parse/format/run。

---

## 3. P1：常见语法被拒绝 / 语义信息丢失

### [ ] SYN-008 `break value` 在 block statement 中完全不可用

- 位置：`crates/saqima-parser/src/parser.rs:2709-2713`（statement 分支）、`crates/saqima-parser/src/parser.rs:2342-2350`（expression 分支）
- 现状：`parse_block_statement` 看到 `break` 就 `bump` 并 `expect(Semicolon)`，从不解析可选值；`parse_primary` 的 `Expr::Break(Some(_))` 只在非 statement 上下文（例如 match arm body）可达。
- 复现：

```sqi
fn main() -> i32 { loop { break 42; } }
```

```text
parse error: expected `;`, found integer literal
```

- 影响：`loop { break value; }` 这种基本的值返回写法不可用；`break` 的 AST 设计形同虚设。
- 建议：statement 分支复用 `parse_expr` 的可选值逻辑，允许 `break expr;`，并考虑 tail 位置省略分号。
- 测试：`loop { break 42; }`、`loop { match x { _ => break 42 } }`、嵌套 loop。

### [ ] SYN-009 源码中的 tuple 字段链 `t.0.1` 无法解析

- 位置：同 SYN-006（lexer + parser 字段访问）
- 复现：

```sqi
let t = ((1, 2), 3);
t.0.1
```

```text
parse error: expected identifier, found float literal
```

- 影响：不写成 `t.0 .1` 就无法访问嵌套 tuple 字段；这是 parser/lexer 交互缺陷，不只是 formatter 问题。
- 建议/测试：与 SYN-006 合并修复，但保留独立验收项：`.0.0`/`.0.1` 源码直接可解析。

### [ ] SYN-010 嵌套引用类型 `&&T` 无法解析

- 位置：`crates/saqima-lexer/src/lexer.rs:456-479`、`crates/saqima-parser/src/parser.rs:1294-1311`
- 复现：

```sqi
fn f(x: &&i32) -> i32 { **x }
```

```text
parse error: expected a type, found `&&`
```

- 现状：写 `& &i32` 能通过，但 formatter 又输出 `&&i32`（见 SYN-005）。
- 建议：parser 在 type/expression 前缀位置拆分 `AmpAmp`；或明确规定“必须写空格”并让 formatter 保持空格。
- 测试：`&&T` 与 `& &T` 两种写法、`&&x` 与 `& &x`、方法接收者。

### [ ] SYN-011 泛型关联调用失败

- 位置：`crates/saqima-parser/src/parser.rs:522-556`（`parse_path` 在 type args 后 `break`）、`crates/saqima-parser/src/parser.rs:1616-1700`（postfix 不处理 `::`）
- 复现：

```sqi
A<i32>::make()
A::<i32>::make()
```

```text
A<i32>::make()  -> parse error: expected an expression, found `::`
A::<i32>::make() -> parse error: expected `;` or `}` after expression
```

- 现状：不带泛型实参的 `A::make()` 可以；带泛型实参的关联函数/方法调用不可用。type position 中的 `A<i32>::Assoc` 则能解析（但有多段泛型覆盖问题，见下）。
- 建议：`parse_path` 在解析完 type args/turbofish 后继续消费 `::` segment；AST 需要支持 per-segment 泛型实参，否则 `Foo<T>::Bar<U>` 会丢失 `T`。
- 测试：`A<i32>::make()`、`A::<i32>::make()`、`Foo<T>::Bar<U>`、GAT projection。

### [ ] SYN-012 泛型 bound 的实参被 formatter 丢弃

- 位置：`crates/saqima-format/src/lib.rs:538-554`、`556-597`、`1292-1312`（使用 `Path::as_string`）、`crates/saqima-ast/src/lib.rs:39-46`（`as_string` 不输出 args）
- 复现（public item，确保进入 interface）：

```sqi
pub trait Boxed<T> {}
pub struct S {}
impl<T> Boxed<T> for S {}
pub fn f<T: Boxed<i32>>(x: T) -> i32 { 42 }
```

```text
saq fmt -> pub fn f<T: Boxed>(x: T) -> i32
saq check <formatted> -> diagnostics: none
interface hash: aabb147b... -> ebd4dd34...
.smi signature: "fn f<T: Boxed<i32>>(x: T) -> i32"
             -> "fn f<T: Boxed>(x: T) -> i32"
```

- 影响：bound 的泛型实参从 formatter 输出和 interface signature/hash 中消失；checker 对格式化后的 `T: Boxed` 仍然放行，说明 bound arity 也没有被校验。
- 建议：formatter 的 `format_generics`/`format_where`/supertrait/effect path 使用 `format_path_with_args`；typeck 对 bound 的实参个数和约束做校验。
- 测试：`T: Trait<A, B>`、where clause、supertrait、effect path 的 format/check/hash；`pub`/private item 都要覆盖。

### [ ] SYN-013 `(x)` 被当成一元组 pattern，缺少括号 pattern

- 位置：`crates/saqima-parser/src/parser.rs:2582-2597`、`crates/saqima-ast/src/lib.rs:642-665`
- 复现：

```sqi
match (7,) { (x) => x }  // -> 7
match 7 { (x) => x }     // -> tuple pattern cannot match a value of type i32
```

- 影响：无法用括号给 or-pattern 分组；`(x)` 的直觉语义与 Rust 不同；与 SYN-007 的 formatter 问题叠加。
- 建议：引入 `Pattern::Paren`，`(x)` 表示括号，`(x,)` 表示一元组；或明确文档化为“本语言 `(x)` 就是一元组”并让 formatter 可解析。
- 测试：括号 pattern、or-pattern 分组、一元组、函数参数中的 pattern（若支持）。

### [ ] SYN-014 `dyn Trait<T>` 位置实参被拒绝

- 位置：`crates/saqima-parser/src/parser.rs:1434-1485`
- 复现：

```sqi
trait C<T> {}
fn f(x: &dyn C<i32>) -> i32 { 42 }
```

```text
parse error: expected `=`, found `>`
```

- 现状：只支持 `dyn C<Assoc = T>` 形式的 associated binding；`dyn C<i32>` 没有语法路径。
- 建议：允许 `dyn Bound<TypeArgs...>`，或给出明确“positional args on trait objects are not supported”的诊断并写入文档。
- 测试：`dyn C<i32>`、`dyn C<Item = i32>`、`dyn A<X> + B`。

### [ ] SYN-015 `&'a self` 生命周期 self 参数被拒绝

- 位置：`crates/saqima-parser/src/parser.rs:1092-1112`
- 复现：

```sqi
impl S { fn get<'a>(&'a self) -> &'a i32 { &self.x } }
```

```text
parse error: expected `self` after `&` in parameter list
```

- 影响：文档/示例承诺显式生命周期，但 self receiver 不能带生命周期；用户只能省略，限制 NLL 表达。
- 建议：`parse_param` 在 `&` 后解析可选 `Lifetime` 再解析 `self`；formatter 保留。
- 测试：`&'a self`、`&'a mut self`、跨模块方法。

### [ ] SYN-016 `let` 解构 pattern 不支持

- 位置：`crates/saqima-parser/src/parser.rs:2828-2856`
- 复现：

```sqi
let (a, b) = (1, 2);
```

```text
parse error: expected identifier, found `(`
```

- 影响：match/for 已支持 pattern，但 `let` 只能绑定单个 identifier；tuple/struct 解构不可用。
- 建议：`parse_let` 使用 `parse_pattern`，AST `LetStmt` 改为 pattern；至少给出“let destructuring not supported”明确诊断。
- 测试：tuple/struct/`mut`/`ref` 解构、初始化与 drop。

### [ ] SYN-017 `static` / `defer` / `ref` / `~` / `@` / 复合赋值是“死语法”

- 位置：
  - `crates/saqima-lexer/src/token.rs:42,60,65,68-69,111,113,117-128`
  - `crates/saqima-parser/src/parser.rs:200-218`（`static` 被列为 item start）、`652-673`（没有 `Static` 分支）
  - parser 中没有 `Defer`/`Ref`/`Tilde`/`At`/`PlusEq` 等产生式
- 复现：

```sqi
static X: i32 = 1;                  // expected an item, found `static`
fn main() -> i32 { defer f(); 42 }  // expected an expression, found `defer`
var x = 1; x += 2;                  // expected `;` or `}` after expression
```

- 影响：lexer/at_item_start 宣称支持这些词，用户和 agent 会尝试；实际错误信息不指向“未实现”。LSP 的 `crates/saqima-lsp/src/semantic.rs:129-154` 也仍把 `static`/`defer`/`ref`/`move` 标成 keyword，编辑器会把它们显示为合法语法。
- 建议：二选一——实现（尤其 `static`/`+=`）或从 lexer/keyword 中删除并对旧拼写给出定向错误；`static` 至少不要出现在 `at_item_start`；LSP semantic tokens 与 parser 使用同一 keyword 表。
- 测试：每个死 token 的 parse 诊断；若实现则加 build/run/format。

---

## 4. P2：一致性、诊断与文档

### [ ] SYN-018 尾逗号规则高度不一致

- 位置：`crates/saqima-parser/src/parser.rs:986-1005`（fn params）、`1704-1716`（call args）、`2272-2287`（array）、`2582-2597`（tuple pattern）、`1382-1409`（fn type）、`2126-2166`（closure）、`586-646`（import braces）
- 复现/现状：
  - 允许：struct fields、struct init、tuple expression、generic args、where predicates；
  - 拒绝：`fn f(a: i32,)`、`f(1,)`、`[1, 2,]`、`(x,)` pattern、`|x: i32,|`、`fn(i32,)`、`import a::{x,}`。
- 建议：统一为“所有逗号分隔列表允许尾逗号”（推荐），或统一禁止并让 formatter 输出一致。
- 测试：对每一类列表加 accepted/rejected + formatter idempotence 表驱动测试。

### [ ] SYN-019 `return` / `break` / `continue` 在 tail 位置强制分号

- 位置：`crates/saqima-parser/src/parser.rs:2700-2718`
- 复现：

```sqi
fn main() -> i32 { return 42 }   // expected `;`, found `}`
fn main() -> i32 { loop { break 42 } } // 同 SYN-008
```

- 现状：statement 分支要求分号；`return` 作为 match arm body 时又可以不写（走 expression 分支）。
- 建议：允许 `return`/`break`/`continue` 在 `}` 前省略分号，或至少与 expression 分支保持一致。
- 测试：tail return、嵌套 block、match arm return。

### [ ] SYN-020 负数 pattern、range pattern 不支持

- 位置：`crates/saqima-parser/src/parser.rs:2537-2661`
- 复现：

```sqi
match x { -1 => 1, _ => 0 }     // expected a pattern, found `-`
match x { 1..=5 => 1, _ => 0 }  // expected `=>`, found `..=`
```

- 建议：若语言要覆盖整数匹配，加入 negative literal/range pattern；否则文档明确列出并给出定向诊断。
- 测试：`-1`、`i32::MIN`、`1..=5`、or-pattern 组合。

### [ ] SYN-021 `#[name = value]`、属性字符串、空泛型 `<>` 的解析/格式化问题

- 位置：`crates/saqima-parser/src/parser.rs:424-476`、`558-584`、`838-901`；`crates/saqima-format/src/lib.rs:267-277`
- 现状：
  - `#[doc = "hello"]` -> `parse error: expected ]`, found `=``；docs/04 称属性是 key/value list；
  - `#[safety(...)]` 的多词文本在 formatter 后丢空格（见 SYN-004）；
  - `Vec<>`/`S<>` 被 parser 接受，formatter 输出 `Vec`/`S`，check 直接报未知类型；
  - 空泛型参数列表没有语义。
- 建议：定义并实现属性语法（`name(args)` 与/或 `name = value`），保留字符串边界；空 `<>` 在 parser 报错。
- 测试：`#[doc = "..."]`、`#[repr(C, packed)]`、`#[safety("a b")]`、`Vec<>`、`S<>`。

### [ ] SYN-022 上下文关键字与“关键字路径段”不一致

- 位置：`crates/saqima-parser/src/parser.rs:294-327`（path segment 接受任意 keyword）、`280-292`（item name 只接受 Ident）、`478-502`（`pub(...)` 内容被跳过）、`149`/`217`（`extern` 按 Ident 特判）、`276-278`（`requires`/`ensures` 按 Ident 特判）
- 复现：

```sqi
module if.else;      // 可解析
fn if() -> i32 { 1 } // expected identifier, found `if`
fn extern() -> i32 { 1 } // 可解析，同时 extern "C" 又有特殊语义
fn requires() -> i32 { 1 } // 可解析，但在 contract 位置又有特殊含义
pub(foo bar) fn f() -> i32 { 1 } // 可解析并当成 pub
```

- 影响：路径、item 名、contract/ABI 关键字的规则不一致；用户无法预测哪些词可作名字。
- 建议：明确 keyword 集合；path segment 只允许特定模块关键字（如 `async`）或使用 raw identifier；`extern`/`requires`/`ensures`/`invariant` 改为真正 keyword 或统一为属性/contract 语法。
- 测试：所有 keyword 作为 item/path/字段名的接受矩阵；`pub(...)` 非法内容。

### [ ] SYN-023 数字字面量 lexer 过宽，非法字面量到 check 才报错

- 位置：`crates/saqima-lexer/src/lexer.rs:199-272`
- 现状：base prefix 后消费任意 alphanumeric/underscore，decimal 后消费任意 alphanumeric/underscore 作为 suffix。
- 复现：

```sqi
0b102   // lexer/parser/formatter 都接受，check 才报错
1foo    // 同上
```

```text
saq fmt -> 原样保留
saq check -> 类型/字面量错误
```

- 影响：formatter/LSP 会把非法字面量当成合法 token；错误定位晚、诊断差。
- 建议：lexer 校验 base 数字集合与已知 suffix（`i8..i128/u8..u128/usize/isize/f32/f64`），非法时产生 LexError。
- 测试：各 base 的非法 digit、未知 suffix、下划线组合、指数边界；`saq fmt` 应直接失败。

### [ ] SYN-024 BOM、字符/生命周期歧义的诊断质量

- 位置：`crates/saqima-lexer/src/lexer.rs:62-78`（BOM 不是 whitespace）、`306-359`（char/lifetime 判定）
- 复现：

```text
BOM + module p;        -> unexpected character `﻿`
let c = 'ab';          -> expected lifetime name or character literal
let c = 'a;             -> 被当作 lifetime `a`
```

- 建议：跳过 UTF-8 BOM；对“疑似未闭合字符字面量”给出专门错误；`'ab'` 提示“字符字面量只能包含一个字符”。
- 测试：BOM、CRLF、各种 char escape、`'a`、`'ab'`、`'static`。

### [ ] SYN-025 `async move`、`unsafe impl` 被接受后静默忽略

- 位置：`crates/saqima-parser/src/parser.rs:2324-2332`（`async move` 只 `eat(Move)`，AST `AsyncBlock` 无 capture mode）、`1212-1251`（`parse_impl` 不接收 `is_unsafe`）
- 复现：

```text
async move { x } -> fmt -> async { x }
unsafe impl S {}  -> fmt -> impl S {}
```

- 影响：语法外观承诺了 capture/unsafe 语义，AST/interface 中没有记录；后续实现会破坏兼容性。
- 建议：要么在 AST/checker 中记录并实现，要么 parser 拒绝并给出“not supported”诊断。
- 测试：`async move`/`async` 捕获差异；`unsafe impl Send` 的类型检查。

### [ ] SYN-026 `await x` 与 `x.await` 双语法并存

- 位置：`crates/saqima-parser/src/parser.rs:1620-1625`（`.await`）、`2303-2311`（prefix `await`）
- 现状：两种写法都能 parse/check；formatter 统一输出 `.await`；examples 同时使用两种写法。
- 建议：保留一种（推荐 postfix），另一种删除或在文档标记 deprecated；加一致性测试。
- 测试：两种写法的 AST/format/run；`await` 与字段/method 的优先级。

### [ ] SYN-027 parser 内写死 `join!` / `select!` / `timeout!`

- 位置：`crates/saqima-parser/src/parser.rs:1732-1923`、`2215-2227`
- 现状：只有这三个名字加 `!` 会触发宏展开，其它名字的 `foo!(...)` 不被识别；没有通用宏系统。
- 影响：库需求倒逼 parser；名字不可作为普通宏/函数扩展；错误信息会说“expected expression”而不是“unknown macro”。
- 建议：短期至少把三个宏移入 library/desugar pass；长期实现通用宏或把 `!` 语法限定为已注册宏。
- 测试：`join!`/`select!`/`timeout!` 的参数校验、错误分支、与用户函数同名冲突。

### [ ] SYN-028 formatter 默认 1 空格缩进、非 lossless CST、注释会移动

- 位置：`crates/saqima-format/src/lib.rs:31-37`、`80-153`、`174-197`
- 现状：默认 `indent_width = 1`；注释只在 statement/item 边界 flush，表达式内注释会移动到下一语句/K 块边界；formatter 不是 lossless CST。
- 复现：

```sqi
let x = 1 /* inner */ + 2;
// before y
let y = x; // after y
```

```text
saq fmt ->
let x = 1 + 2;
/* inner */
// before y
let y = x;
// after y
```

- 建议：产品决策缩进宽度（examples 多为 4 空格）；若要保留注释位置，推进 CST 或在 formatter 中做 token-level trivia 附着；至少加“注释不跨语句移动”的测试。
- 测试：行内/块/文档注释、嵌套表达式、空 block、文件尾注释。

### [ ] SYN-029 文档与实现漂移

- 位置/证据：
  - `docs/04-language-frontend.md:8-9` 称 `import a.b::{X, y}` 导入 items；实际 items 不生效（SYN-002）。
  - `docs/04-language-frontend.md:82` 称 attributes 是 key/value list；实际不支持 `#[k = v]`（SYN-021）。
  - `docs/04-language-frontend.md:112` 把 `byte` 列为核心类型；实际 `fn f(x: byte)` 报 `SAQ1001: unknown type byte`。
  - `docs/04-language-frontend.md:45` 仍称 full async suspension on roadmap；代码已有 state machine/await。
  - `docs/21-language-subset.md:37` 称 slices/tuples parsed but typeck/codegen pending；实际已有 tuple/slice/range 实现与测试。
  - `docs/21-language-subset.md:143` 仍把 tuple/slice/range、HashMap、Git/path 依赖列为 completeness gaps。
- 建议：以 parser/typeck 的真实能力为准重写 feature matrix；每个“已宣称支持”的语法必须有 parse/check/build/run + format 测试（PLAN 的治理规则）。
- 测试：docs 中的每个语法片段加入 `docs_syntax_snippets` 测试，防止继续漂移。

### [ ] SYN-030 `generic_call_ahead` 误判 `a < b > (c)` 为 `a<b>(c)`

- 位置：`crates/saqima-parser/src/parser.rs:353-403`
- 复现：

```sqi
fn f(a: i32, b: i32, c: i32) -> i32 { a < b > (c) }
```

```text
saq fmt -> a<b>(c)
saq check -> SAQ1006: expression is not callable
```

- 现状：heuristic 只要匹配的 `>` 后跟 `(`/`{` 就当 type args；`a < b > (c)` 被当成泛型调用。
- 影响：比较链 + 括号的表达式诊断错误；formatter 会把误判固化。
- 建议：不要用跨 token 启发式决定 `<`；为 expression path 引入显式 turbofish（`::<...>`）或限制 heuristic 只能出现在已知函数/类型名后，并在误判时回退比较。
- 测试：`a < b > (c)`、`a < b > { ... }`、`foo<T>(x)`、比较与泛型调用的歧义矩阵。

### [ ] SYN-031 contract 后写分号会被误解析为 body-less 声明

- 位置：`crates/saqima-parser/src/parser.rs:1031-1057`
- 复现：

```sqi
fn f(a: i32) -> i32
    requires a > 0;
{ a }
```

```text
parse error: expected an item, found `{`
```

- 现状：contract 解析不消费 `;`，函数 body 判定看到 `;` 就当声明结束，后面的 block 变成顶层 item。
- 建议：contract 子句之间/之后允许可选分号，或在 contract 后看到 `;` 且下一 token 是 `{` 时继续解析 body；给出针对性错误。
- 测试：requires/ensures 分号、换行、注释、body-less 声明。

### [ ] SYN-032 未支持构造的诊断与局部 item 规则不完整

- 位置：`crates/saqima-parser/src/parser.rs:2719-2736`（局部 item 列表）、`parse_primary`/`parse_pattern_primary` 默认错误分支
- 现状：
  - 局部 `async fn`、`unsafe fn`、带属性的局部 fn 不被识别（顶层支持）；
  - enum variant 属性 `#[foo] A` 直接 parse error，而 struct field 属性会被解析后丢弃；
  - `if let` / `while let`、loop label、`S { ..base }`、slice pattern、`ref`/`@` pattern 未支持，错误信息多为通用 `expected ...`。
- 建议：为语言明确不支持的构造建立“targeted diagnostic”表；局部 item 与顶层 item 走同一套 modifier/attribute 解析；variant/field 属性有统一的 AST 承载或明确拒绝。
- 测试：局部 async/unsafe/attributed item、variant/field attrs、if let、label、struct update、slice/ref/@ pattern 的负向诊断。

### [ ] SYN-033 `module` / `import` / 类型表达式使用三种路径分隔符

- 位置：`crates/saqima-parser/src/parser.rs:504-520`（`module` 只接受 `.`）、`586-598`（`import` 同时接受 `.` 和 `::`）、`522-556`（类型/表达式路径只接受 `::`）、`crates/saqima-format/src/lib.rs:202`（module 输出 `.`）、`233-245`（import 输出 `::`）
- 复现/现状：

```sqi
module a.b;          // OK
module a::b;         // parse error
import std.io;       // OK
import std::io;      // OK
import std.io::{X};  // OK
```

- 影响：同一“路径”在不同上下文有不同写法；formatter 会把 `import std.io;` 改成 `import std::io;`，增加 diff 与 agent 生成难度。
- 建议：统一为 `::`（推荐，和类型/表达式一致），或在 module/import 全面支持 `.` 并明确唯一 canonical form；formatter 与文档同步。
- 测试：module/import/类型/表达式四个位置的接受矩阵；format 后是否稳定。

### [ ] SYN-034 `!` 同时承担 not、never、effect、宏前缀四种角色

- 位置：`crates/saqima-parser/src/parser.rs:1580-1614`（逻辑非）、`1430-1433`（never 类型）、`1014-1027`（effect 标记 `!{...}`）、`2215-2227`（`join!`/`select!`/`timeout!` 宏前缀）
- 现状：lexer 只有一个 `Bang`；parser 完全依赖上下文区分。`-> !{E}` 这类组合（never 返回 + effect）没有明确写法，`!` 后紧跟 `{` 时总会被当作 effect 列表。
- 建议：文档明确四种用法的优先级/空格要求；考虑为 effect 使用不同符号（如 `!{...}` 保留但要求空格），或在语法层禁止 `-> !{...}` 并要求 `-> ! !{...}` 的显式形式。
- 测试：`!x`、`-> !`、`fn f() !{E}`、`-> ! !{E}`、`join!(...)` 的 parse/format/check。

### [ ] SYN-035 struct literal 与 block 依赖 lookahead，语法非上下文无关

- 位置：`crates/saqima-parser/src/parser.rs:85-87`（`no_struct_init`）、`1719-1730`（`looks_like_struct_init`）、`2393-2398`/`2426-2431`/`2499-2504`（条件上下文）
- 现状：`if`/`while`/`match` 条件里禁用 struct literal，`if (Point { x: 1 }).x > 0` 需要额外括号；`looks_like_struct_init` 仅看后两个 token，`S {}`、`S { x }`、`S { x: ... }` 等启发式并存。
- 影响：语法不是上下文无关，formatter/LSP/agent 需要复制同一套 lookahead；某些嵌套表达式必须加括号才能表达。
- 建议：要求 struct literal 在条件中始终加括号，或在语法中引入明确分隔；把启发式收敛为一个可测试的规则并写入 spec。
- 测试：`if S { x: 1 }.x > 0`、`if (S { x: 1 }).x > 0`、`while S {}`、`match S {}`、嵌套 struct literal。

### [ ] SYN-036 `as` 与一元运算优先级/负浮点转无符号语义与 Rust 不一致

- 位置：`crates/saqima-parser/src/parser.rs:1580-1614`（unary 递归里先解析 cast）、`1689-1696`（`as` 作为 postfix）、`crates/saqima-typeck/src/checker.rs` / `crates/saqima-codegen-llvm/src/typed.rs` 的 cast 实现
- 复现：

```sqi
fn main() -> i32 {
    let x: u8 = -300.0 as u8;
    print_i32(x as i32);
    42
}
```

```text
saq run -> 212
```

- 期望（Rust 语义）：`(-300.0) as u8` 饱和转换为 `0`；`-1 as u32` 为 `u32::MAX`。当前 parser 实际按 `-(300.0 as u8)` 分组，并且负浮点转无符号走的是 truncate/wrap 而不是饱和，得到 212。
- 影响：Rust 风格代码会静默得到不同数值；数值边界/安全关键代码风险高。
- 建议：明确 `as` 与 unary 的优先级并写进 spec；按 Rust 语义实现 float→int 饱和转换；为 `-1 as u32`、`-300.0 as u8`、`!0 as u32` 加运行测试。
- 测试：所有有符号/无符号/float 组合的 cast 边界，format/check/run 三者一致。

---

## 5. 建议修复顺序

1. **P0 语义与 ABI 正确性**：SYN-001（可见性）、SYN-002（import）、SYN-003（enum discriminant）、SYN-004（safety/interface hash）。
2. **Formatter round-trip 防线**：先加“format → parse → format”与“format 前后 interface hash 相等”的 property/corpus 测试，再修 SYN-005/006/007/012。
3. **Parser/语义常用语法**：SYN-008（break value）、SYN-009/010（tuple chain/&&）、SYN-011（泛型关联调用）、SYN-013/014/015/016（pattern/dyn/self/let）、SYN-036（cast 优先级/饱和）。
4. **清理死语法与诊断**：SYN-017、SYN-018、SYN-019、SYN-021、SYN-022、SYN-023、SYN-024、SYN-032。
5. **一致性/文档/治理**：SYN-033/034/035 的路径分隔符、`!` 语义、struct literal lookahead；SYN-029 同步 feature matrix；之后任何新语法必须同时更新 spec/parser/typeck/codegen/tests/formatter/docs。

## 6. 退出标准

- 所有 P0/P1 项关闭，或明确降级为“拒绝该语法”并在 parser 给出定向诊断。
- 每个被 parser 接受的语法构造，至少具备：
  - parse 测试；
  - check 测试；
  - build/run（若进入可执行子集）；
  - formatter round-trip（format → parse → format 稳定，interface hash 不变）。
- `saq fmt` 对所有 `examples/`、`libs/`、`tests/` 中的 `.sqi` 输出必须可再次 parse。
- docs/04 与 docs/21 的 feature matrix 与 parser/typeck 实际能力一致；不再出现“接受但忽略”的语法。

## 7. 复现记录（本次 Review）

```text
# 基线测试
cargo test -q -p saqima-lexer -p saqima-parser -p saqima-format
# -> 7 passed / 16+1 passed / 12 passed

# 关键复现命令
saq fmt <probe>.sqi
saq check <probe>.sqi
saq build <project-dir>
saq interface <formatted>.sqi

# 已确认的典型输出
tuple chain:        expected identifier, found float literal
nested ref type:    expected a type, found `&&`
break value:        expected `;`, found integer literal
generic assoc call: expected an expression, found `::`
dyn C<i32>:         expected `=`, found `>`
&'a self:           expected `self` after `&` in parameter list
pub(crate) build:   exit 0（跨模块可见）
selective import:   exit 0（未导入的 second 仍可调用）
safety interface:   172daf... -> ca4d43...（格式化后变化）
cast precedence:    -300.0 as u8 -> 212（Rust 语义为 0）

# 健壮性抽查
160 组随机 token 序列 + 12 个 examples 的 5 档截断输入：
  panic=0, hang=0
全部 32 个 examples/libs .sqi 的 format -> format 二次 round-trip：
  fmt_roundtrip_ok=32, failed=0
```

> 复现片段均为最小 `.sqi` 文件；本次 Review 只新增本 todo 文档，未修改编译器源码。工作区中已有的 `crates/saqima-cli/src/main.rs` 与 `crates/saqima-package/src/lib.rs` 修改不是本 Review 产生的，未触碰。建议修复时把上述片段转为 `crates/saqima-parser/tests/`、`crates/saqima-format/src/lib.rs` 和 `crates/saqima-driver/tests/` 下的回归测试。

## 8. 2026-12-04 跟进状态

已关闭的 P0/P1 语法缺陷：

| ID | 状态 | 当前行为 |
|---|---|---|
| SYN-001 | 已修复（fail closed） | `pub(crate)` / `pub(super)` / `pub(in ...)` 直接报错，不再当成 `pub` |
| SYN-002 | 已修复（fail closed） | alias/glob 为 parse error；selective import 由 checker/project loader 报 `SAQ1014`，不再静默导入整个模块 |
| SYN-003 | 已修复（fail closed） | enum discriminant 报错，不再丢弃 |
| SYN-004 | 已修复 | 属性字符串保留引号/转义；format 前后 interface hash 相同 |
| SYN-005 | 已修复 | `&&T` / `& &T` 可 parse、format、codegen |
| SYN-006 | 已修复 | `.0.1` 与 `.0 .1` 均可 parse，round-trip 稳定 |
| SYN-007 / SYN-013 | 已修复 | `(x)` 是括号 pattern；`(x,)` 是一元 tuple pattern，两者可 round-trip |
| SYN-009 / SYN-010 | 已修复 | 嵌套 tuple 字段和嵌套引用可解析 |
| SYN-012 | 已修复 | generic bound 的 type arguments 不再被 formatter 丢弃 |
| SYN-015 | 已修复 | `&'a self` 可解析并进入生命周期检查 |
| SYN-025 | 部分修复 | `async move`、`async struct`、`unsafe impl` 等不再被静默忽略 |

仍未关闭：selective import 的完整过滤语义、`break value`、负/range pattern、
generic associated call 的完整路径、`dyn Trait<T>` 位置实参、`let` 解构。
当前实现对这些构造要么拒绝，要么不在可执行子集内；详见
[`docs/25-language-correctness-audit.md`](../docs/25-language-correctness-audit.md)。

新增回归位于：

- `crates/saqima-parser/src/parser.rs`（restricted visibility、discriminant、
  quoted attributes、nested tuple fields、parenthesized patterns）；
- `crates/saqima-format/src/lib.rs`（nested refs、tuple fields、unit tuple
  pattern、generic bounds、attribute/interface hash）；
- `crates/saqima-driver/tests/syntax_conformance.rs`（accept/reject tables 和
  native end-to-end）；
- `crates/saqima-driver/tests/safety_conformance.rs`（float cast、String
  equality）；
- `crates/saqima-driver/tests/compiler_stress.rs`（既有压力回归继续覆盖）。
