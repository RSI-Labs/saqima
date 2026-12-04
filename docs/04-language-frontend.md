# 04 — Language Frontend

## What v0 implements

The current frontend is a real lexer, parser and interface extractor for the
core of the 0.1 syntax:

- `module a.b.c;` and `import a.b;`; project mode resolves local imports and
  checks modules in dependency order
- `pub` visibility; restricted visibility forms are rejected rather than
  widened to `pub`
- `struct` with named or tuple fields
- `enum` with unit, tuple and struct variants
- `fn`, `async fn`, `unsafe fn`, generics and where clauses
- `trait`, `impl Trait for Type`, association types
- `effect` declarations with method signatures
- `let` / `var`, `return`, `break`, `continue`
- expressions: literals, paths, calls, field access, indexing, binary/unary
  operators, `if`/`else`, `match`, blocks, struct initialization, `await`, `?`
- attributes such as `#[repr(frozen)]` and `#[ffi(C)]`
- function effects: `!{Network, FileSystem}`

The parser is a hand-written recursive-descent parser with one token of
lookahead and precedence climbing for expressions. It is deliberately boring:
predictable performance, good error spans, no parser generator dependency.

The first checker implementation lives in `saqima-typeck` and covers:

- module-local name resolution and duplicate detection;
- primitive, struct, generic struct/enum, reference, pointer and function types;
- local type inference and numeric literal defaults;
- struct initialization, field access and mutation;
- inherent methods, inherent static/associated functions such as
  `Runtime::new()` / `Type::with_value(...)`, and static trait-impl methods,
  including generic receivers;
- generic functions with inference, monomorphization and trait-bound solving;
- effect propagation with public-signature enforcement;
- NLL move/borrow checking with liveness, alias classes and storage lifetimes;
- `if`, `while`, `loop`, `match`, `break`, `continue` and `return`.

Code generation through LLVM covers the executable subset (scalars, structs,
generic structs/enums with per-instantiation layouts, unit/scalar-payload
enums with struct/nested generic payloads, arrays and indexing, `for`/`while`/
`loop`, methods, generic method receivers, static and dynamic trait dispatch
(`&dyn` / `&mut dyn` with compiler-generated vtables), generics, matches, the
`?` operator and the print/exit builtins). Full async suspension is still on
the roadmap.

## AST design

The AST is in `saqima-ast`. Every meaningful node has a byte `Span`.

```rust
pub struct Module {
    pub name: Path,
    pub imports: Vec<Import>,
    pub items: Vec<Item>,
    pub span: Span,
}
```

Design decisions:

- **Nominal structs, no classes.** Methods live in `impl` blocks.
- **Enums are the sum type.** `Option` and `Result` are library types, not
  compiler magic. `libs/saqima-std/src/core.sqi` defines both and implements
  their methods in generic `impl` blocks; methods on enums use the same lookup
  and monomorphization path as struct methods. `expr?` propagates `Err`/`None`
  when the function returns the same `Result`/`Option` type. Enums support unit,
  tuple and struct variants; struct variants are built with
  `Enum::Variant { field: value }` and matched with the same named-field
  syntax (shorthand and `..` are accepted). Field names cross the `.smi`
  interface, so imported enums keep them. Match arms may add `if guard`
  expressions, evaluated after the pattern bindings; a false guard falls
  through to the next arm. Guards may `await` in async functions. Alternatives
  are written with `|` (`A(x) | B(x)`); every alternative must bind the same
  names with the same types.
- **Paths carry generic arguments.** `Vec<T>` is `Path { segments, args }`.
- **Effects are part of the function signature.** They are stored separately
  from the return type so they can enter the interface hash.
- **Async is a modifier.** It is semantic, not syntax sugar; the ABI treats it
  as a distinct function type.
- **Attributes are a small key/value list.** Layout and FFI attributes are
  interpreted by the interface extractor.

### Future: lossless CST

The current AST is sufficient for the compiler but not for a formatter that
preserves comments and formatting. The long-term plan is a lossless concrete
syntax tree (rowan-style) with the same spans, and an AST layer on top. The
lexer already preserves doc comments; the parser does not yet retain ordinary
comments.

## Name resolution

Planned for P1:

1. Build the module graph from `module` declarations and imports.
2. Resolve type names, value names, trait names and effect names.
3. Enforce explicit imports. No implicit module discovery.
4. Detect cycles in module initialization.
5. Produce stable symbol IDs for the query database and interface hashes.

Name resolution is also where visibility is enforced: private items must never
leak into `.smi`.

## Type system

### Core

- Static, strong, nominal.
- Primitive integers with explicit widths, floats, `bool`, `char`, `String`,
  `str`, `byte`, `()`, `!`.
- Explicit lifetimes are supported on functions and type definitions:
  `fn first<'a>(a: &'a T, b: &'a T) -> &'a T`, `struct Pair<'a> { ... }`.
  References may be written `&'a T`/`&'a mut T`; elided references keep NLL
  inference. Lifetime bounds (`'a: 'b`, `T: 'a`) are parsed and validated.
  Higher-ranked binders are supported on function-pointer types and where
  predicates: `for<'a> fn(&'a T) -> &'a T`, `where for<'a> T: Trait<'a>`.
  Bound lifetimes are validated for declaration/escape rules and then erased
  with the rest of the lifetime information.
- Integer literals accept decimal, `0x`/`0X` hex, `0b` binary and `0o` octal
  digits plus `_` separators. Their value is range-checked against the expected
  integer type (`SAQ1004` on overflow); unannotated literals default to `i32`
  when they fit, otherwise `i64`, `i128` or `u128`. `i128::MIN` is accepted as
  a negative literal.
- Structs, enums, tuples, arrays, slices, references, raw pointers, function
  types, trait objects.
- `Box<T>` is a built-in owning indirection (an 8-byte pointer). Builtins:
  `box_new(value) -> Box<T>`, `box_get(&Box<T>) -> T`,
  `box_take(Box<T>) -> T` (load and free) and `box_free(Box<T>)`. It is the
  supported way to build recursive enums/structs. Un-moved `Box<T>` locals and
  fields are deallocated automatically at scope exit and function return;
  `box_take`/`box_free` remain available for early consumption. Synchronous
  drops are path-sensitive: ownership is tracked in a runtime flag per local,
  so a move on one branch does not suppress a drop on another, and
  `break`/`continue` drop locals from the exited inner scopes. A value returned
  by `box_get` is a borrowed copy: if it contains owning boxes it aliases the
  box's contents and is not auto-dropped.
- Type inference for local expressions and generic arguments.
- No implicit numeric coercions except explicitly defined literals.

### Traits

Traits provide interface-based polymorphism:

```rust
trait Display {
    fn display(&self) -> String;
}
```

Rules to specify:

- coherence: at most one impl of a trait for a type;
- orphan rule: an impl must be in the crate that owns the trait or the type;
- associated types and constants;
- default methods;
- object safety for `dyn Trait`;
- trait-impl specialization: a strictly more specific impl may override a
  more general one (for example `impl<T> Show for Wrapper<T>` and
  `impl Show for Wrapper<i32>`); equivalent and incomparable overlaps remain
  coherence errors.

### Generics

The draft specifies hybrid compilation. The plan keeps that:

- **Monomorphization** for internal code and performance-sensitive instances.
- **Dictionary passing** at stable module boundaries and for shared generics.
- **Shape-based specialization** as a later optimization.

The boundary rule is simple: a generic that crosses a stable boundary must
either have a concrete exported shim or use dictionary passing. The compiler
must never require downstream code to re-instantiate an upstream generic for a
stable ABI to work.

### Inference

Start with a straightforward unification-based checker (HM-style) constrained
to the language's explicit signatures. Do not attempt full global inference:
public signatures are explicit, local inference is best-effort, and error
messages must include the expected type.

### `?` error conversion

If the `?` expression produces `Result<T, E1>` and the enclosing function
returns `Result<T, E2>` with a different error type, define an explicit
conversion hook:

```sqi
impl ParseError {
    pub fn into_error(self) -> AppError {
        AppError { code: self.code, empty: self.empty }
    }
}

fn run() -> Result<i32, AppError> {
    let value = parse()?; // ParseError -> AppError
    Result::Ok(value)
}
```

The hook must take `self` by value and return the function's error type. There
is no blanket `From`/`Into`; the success types must match exactly.

### Error recovery: `catch`

`catch` installs a local panic boundary. By default the handler's value is the
catch result and execution continues after the expression; a handler may also
call `resume()` to continue inside the catch body:

```sqi
let value = catch {
    risky()
} with message {
    println_str(message);
    0
};
```

- The body runs first; its normal value is the catch result.
- If the body panics (including `assert`/`assert_eq_i32`) in unwind mode, the
  handler runs with the panic message as a `String`; its value becomes the
  catch result and execution continues after the expression.
- Body and handler must produce the same type.
- `resume()` in a synchronous handler abandons the top-level statement that
  panicked and continues at the next top-level statement of the body. The
  handler's own value is unused on that path. This is statement-granularity
  resumption, not a continuation of the interrupted expression.
- A resumable catch body must have type `()` and cannot declare locals
  (`SAQ1028`); assign to an outer `var` instead. Resumption works in sync and
  async functions; async bodies/handlers may `await` before or after the
  panic, and the task-state catch machine re-establishes the panic frame on
  every poll.
- `catch` is not intercepted in `--panic abort` mode; SIGABRT still terminates.
- `catch` works in `async fn`: the body and handler may `await`. The state
  machine re-establishes a panic frame at the start of every poll and pops it
  before suspending, so a panic after an await still reaches the handler.
  Nested async catches are supported through a frame stack.
- Early exits are safe: `return`, `break`, `continue` and `?` inside a catch
  body pop the active catch frames before leaving. A `break`/`continue` only
  pops frames inside the loop being exited; `return`/`?` pop all active catch
  frames.

## Effects

### Syntax

```rust
effect Network {
    fn get(url: String) -> Result<Response, NetworkError>;
}

fn fetch(url: String) -> Result<Data, Error> !{Network} { ... }
```

### Semantics

- Public functions declare effects explicitly.
- Private functions may infer them.
- Calling an effectful function requires the caller to declare or handle the
  effect.
- Effect signatures are part of `InterfaceHash`.
- Handlers are lexically scoped and have a defined lifetime.
- `scope { ... }` is a structured-concurrency expression: tasks spawned inside
  the block are joined at block exit, even if no explicit `await` is written.
- `spawn` arguments must be `Send` (`SAQ1034`); references, raw pointers,
  function values and non-`Send` `dyn` values are rejected.
- v1 supports capability-style effects and one-shot handlers. Multi-shot
  continuations are a later extension.

### Open questions

- Is `async` an effect? The frontend treats it as a separate modifier, but the
  ABI treats it as an effect-like capability.
- Are effects row-polymorphic? v1 says no: explicit sets, no inference across
  module boundaries.
- How do effects interact with `Drop`, cancellation and panics? Every public
  effect signature must define cancellation behavior.
- How are handlers represented at the ABI boundary? See
  [`05-abi.md`](05-abi.md).

## Ownership

### Rules

- Each owned value has one logical owner.
- Moving transfers ownership; the source is no longer usable.
- Immutable borrows may alias; mutable borrows are exclusive.
- References may not outlive their owners.
- Destruction is deterministic and runs at scope exit, including on early
  return and unwinding (if unwinding is enabled).
- `unsafe` is explicit and visible in metadata.

### Implementation plan

- Lower typed HIR to MIR with explicit moves, borrows, drops and StorageLive /
  StorageDead markers.
- Run a non-lexical-lifetime (NLL) borrow checker on MIR.
- Generate drop glue in MIR, not in the parser.
- Treat `Drop` as a trait; drop order is field order for frozen structs and
  declaration order for internal structs.
- Cross-module drop goes through an explicit lifecycle function in the stable
  ABI; implicit drop glue is internal only.

### Open questions

- Full lifetimes with elision, or a simpler region system?
- How much of Rust's lifetime syntax is worth the complexity for agent-written
  code?
- Async drop: not solved in v1. Resources that need async cleanup must expose
  an explicit `close()`/`shutdown()` operation returning a task.

## Async and concurrency

### Surface

```rust
async fn fetch(url: String) -> Result<Data> {
    let response = await http_get(url);
    parse(response)
}

let task = spawn(async { process().await });

// Implicit-await timer sleep parks the task instead of blocking a worker.
timer_sleep_ms(50);
// Repeatable interval: first tick immediate, later ticks on the period.
var ticks = interval(10);
let tick = ticks.tick().await;
let value = task.await;
```

- `await` suspends the current task and never blocks the OS thread.
- `spawn` returns a task handle.
- `async { ... }` blocks capture referenced outer locals by value; their result
  type is inferred from the tail expression and value `return`s. They support
  early `return` from nested control flow and after `await`, and can be passed
  to `spawn`.
- Branch-body `select!` supports Copy and non-Copy payloads, including structs
  with a custom `Drop` impl, and `future_task(future)` adapts a user-defined
  future to a selectable task handle.
- `for` loops iterate arrays, numeric i32/i64 ranges (`0..n`, `0..=n`) and any
  type implementing `collections::Iterator` (via `next()`/`Option`); `await`
  inside the body is lowered into the async state machine.
- In async functions, `for value in stream` also accepts `AsyncIterator`
  implementors. Each iteration awaits `next()` until `AsyncNext::Done`;
  `break`, `continue` and `await` work in the body. Manual `next().await` and
  waker-driven `poll_next`/`stream_next` are supported, along with basic
  map/filter/take step combinators.
- `spawn_blocking(closure)` runs a zero-argument closure on a capacity-controlled
  blocking pool and returns a `JoinHandle<T>`; the executor task parks until the
  pool job completes. Task-local storage is available through
  `task_local_i32()` / `task_local_string()`.
- `block_on(value)` and `Runtime::block_on(value)` are synchronous blocking
  entry points for a `Task<T>`, a user-defined `Future`, or a direct async call;
  `block_on_future(future)` is the explicit future form. They are rejected
  inside async functions.
- User-defined futures implement `Future` with
  `fn poll(&mut self, cx: &mut Context) -> Poll<Output>`; awaiting one creates a
  task `Context`/`Waker`, pins the future with `pin_future`, and parks until
  woken. `Pin<T>` has no safe accessor to move the value out; polling uses the
  internal `pin_as_mut` builtin. `timeout_any_future(future, ms, &mut out)`
  races such a future against a timer. `Unpin` and self-referential `unsafe`
  pin APIs are not implemented.
- `process { ... }` is a structured process scope: children spawned by
  `spawn_process`/`process_spawn` inside the block are terminated and reaped
  when the block exits.
- `process_cancel(handle, grace_ms)`, `process_kill`, `process_exit_code`,
  `process_termination_signal` and `process_is_running` expose lifecycle and
  exit status.
- `spawn_process_pty` attaches a child to a raw-mode pseudo-terminal;
  `Child::signal`/`signal_group` send per-child or process-group signals,
  `set_pty_size`/`pty_size` control the terminal dimensions, and `wait_timeout`
  returns the exit code, terminating signal and timeout status.
- `new_process_vector()`/`ProcessVector::push` build length-prefixed argv or
  environment entries; newlines and spaces are preserved and PATH is inherited
  on environment replacement.
- Every process builtin and `std.process` wrapper requires the `Process` effect:
  `fn f() -> i32 !{Process}`. Missing declarations produce `SAQ1035`; the effect
  propagates through calls and is checked for private functions too.
- Threads, channels, mutexes, semaphores and processes are library types with
  explicit capabilities.

### Lowering

`async fn` is lowered into a resumable state machine:

```text
async fn f(params) -> R
  -> @f_create(params) -> ptr
     @f_poll(ptr) -> i32       ; 0 pending, 1 ready
     @f_destroy(ptr)
     @f_result(ptr) -> R
```

The state object stores the state tag, all function locals (including
parameters), the result slot and one child-task slot per await site. `poll`
re-enters the function at the saved tag, computes local pointers into the state
object and resumes. `await` on another async call creates and polls the child;
`Pending` propagates outward and the parent resumes the child on the next poll.
`await yield_now()` is a built-in one-shot suspension point. The state layout is
**module-private**; the stable async ABI is the opaque handle protocol in
[`05-abi.md`](05-abi.md).

A synchronous call to an async function uses an inline blocking bridge
(create → poll loop → result → destroy). This is the v0 executor; task queues
and multi-threaded schedulers are later work. Async function values use the
same bridge: a `fn(params) -> R` value points at a generated wrapper that runs
the concrete async state machine to completion and returns `R`. Generic async
functions are monomorphized before the wrapper is emitted; calling such a value
blocks rather than returning `Task<R>`.

### Cancellation

- Cooperative by default.
- Cancellation is requested, acknowledged and completed.
- Dropping a task cancels it; destructors run at suspension points according to
  the cancellation-safety rules.
- A cancelled task never observes a partially constructed result.

### Function coloring

`async` colors functions. The language accepts this for v1: async functions can
only be called from async contexts or through an explicit runtime entry point.
A future stackful-coroutine runtime could remove coloring, but it changes memory
and FFI trade-offs; this is an open decision.

## Modules and visibility

- `module a.b.c;` declares the module path.
- `import a.b;` imports a whole module.
- Selective imports (`import a.b::{X, y};`), aliases and glob imports are
  currently rejected by the checker/project loader. The parser keeps the
  selective-item AST for tooling compatibility, but executable code must import
  the module by name until name filtering is implemented.
- `pub` exposes an item; private items are excluded from `.smi`.
- `pub(crate)`, `pub(super)` and `pub(in ...)` are rejected. Silently treating
  them as `pub` would widen a module boundary and change the interface hash.
- No implicit imports and no implicit module discovery.
- Module identity is stable and content-addressed through the interface hash.
- Dependency direction is explicit; implementation-only dependencies do not
  force dependent recompilation.

## Closures

- Syntax: `|x: i32, y: i32| -> i32 { ... }`, `|x| x + 1`, `|| 42`.
- Parameter and return types may be inferred from an expected `fn(...)` type
  (for example an argument of `map`/`filter`); otherwise they must be
  annotated. A missing type with no expectation is `SAQ1004`.
- Captures are **by value**. The checker scans the checked body for locals
  declared outside the closure and copies them into the closure record. The
  closure body sees immutable copies; mutating a captured local is a normal
  borrow/assignment error in the closure.
- A closure lowers to a compiler-generated private struct
  `{ code: fn(captures..., params...), cap0, cap1, ... }` plus a private
  function taking the captures followed by the parameters. The struct and
  function are never exported.
- Non-capturing closures decay to a plain `fn(...)` value when an expected
  function type is present, so they can be passed to `map`/`filter`.
  Capturing closures are only callable directly after binding them with `let`;
  passing one where `fn(...)` is expected is `SAQ1004`.
- Closures are synchronous only. Async closures and closures crossing a stable
  module/ABI boundary are not supported; compiler-generated closure layouts are
  never public ABI.
- Generic functions can be used as values when the instantiation is known:
  `let f: fn(i32) -> i32 = id;` or `let f = id::<i32>;`. The checker unifies
  the generic signature with the expected `fn(...)` type or the explicit
  turbofish arguments; codegen emits a local monomorphization and uses its
  address. Async generic function values and generic function values that
  still contain type parameters are rejected.

## Contracts and unsafe

- `requires` / `ensures` clauses are implemented for synchronous functions:

  ```sqi
  fn divide(a: i32, b: i32) -> i32
      requires b != 0
      ensures result * b == a
  {
      a / b
  }
  ```

  A `requires` clause runs on entry and an `ensures` clause runs before every
  return (explicit `return`, the tail expression and the implicit unit return);
  `result` names the return value. A failing clause calls the normal panic
  handler with a `requires failed in ...`/`ensures failed in ...` message, so it
  is catchable with `catch` and follows `--panic abort`. Clauses must have type
  `bool` (`SAQ1038`). In async functions `requires` runs on the first poll and
  `ensures` runs when the task reaches a return/tail completion, with `result`
  bound to the produced value. Contract expressions are evaluated
  synchronously and cannot use `await` (`SAQ1028`). Contracts are
  implementation detail: they are not part of `.smi`, and body-less
  declarations with clauses are `SAQ1028`.
- Named-field structs may declare boolean invariants:

  ```sqi
  struct Range {
      start: i32,
      end: i32,
      invariant { self.start <= self.end }
  }
  ```

  `self` is bound to the struct value. Invariants must be a single expression
  without statements and must produce `bool` (`SAQ1028`/`SAQ1038`). They are
  checked after construction, whole-struct assignment, and direct field/index
  assignment; a failure uses the normal panic path and is catchable with
  `catch`. Invariants are implementation detail and not part of `.smi`.
  Invariants on generic structs are substituted per concrete instantiation
  before checking. Tuple structs use the same mechanism:

  ```sqi
  struct Range(i32, i32)
      invariant { self.0 <= self.1 };
  ```

  Tuple structs are constructed as `Range(1, 2)` and their fields are read as
  `self.0`/`value.0`. Mutations performed through method calls are not covered
  yet.
- `assert` / `debug_assert` are library macros/functions.
- `unsafe` blocks are explicit (`unsafe { ... }`); the checker requires them
  for calls to `unsafe fn`, FFI/`extern "C"` calls and raw-pointer dereferences.
  An `unsafe fn` body is itself an unsafe context. Unsafe state is part of the
  interface signature and follows imported functions; unsafe function values
  require an unsafe context at the point the value is created.
- C ABI exports use `#[ffi(C)] pub extern "C" fn ... { ... }` (or
  `pub extern "C" fn`). The body remains a normal Saqima function; codegen adds
  an unmangled C wrapper with the function's name. Parameters/results must be
  C-safe scalars or pointers, and exported names must be unique in the final
  link.
- C callbacks use ordinary `fn(...) -> T` types in C ABI signatures. Callback
  signatures must be C safe, and any C ABI function with a callback parameter
  or return type must be declared `unsafe`. Saqima function values of the
  matching type can be passed to C; C-returned function pointers can be called
  through the ordinary indirect-call path.
- Variadic C declarations use `extern "C" fn name(fixed..., ...)`, must be
  declared `unsafe`, and must not have a body. Extra arguments must be C safe;
  integer/float default promotions are applied at the call.
- Capability security: a module cannot silently acquire a capability because
  another module has it.

## Not implemented yet

- async closures, capture by reference and closures crossing module/ABI
  boundaries; direct recursive payloads without `Box<T>`;
- two-phase borrows;
- specialization;
- async cancellation, task spawn and a threaded executor;
- pattern exhaustiveness diagnostics;
- const evaluation;
- macros / metaprogramming;
- C header import and callback/variadic FFI;
- canonical IR serialization.

These are P1/P2 items. The parser, AST and typed HIR were built to accommodate
them without a rewrite.

## Testing strategy

- Snapshot tests for every syntax construct.
- Roundtrip tests once the formatter exists.
- Negative tests for each diagnostic code.
- Property tests: random token streams never panic the parser.
- Differential tests against a reference interpreter for the executable subset.
- Interface tests: private changes never change `.smi`; public changes always do.
