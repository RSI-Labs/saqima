# 21 — Executable Language Subset

This is the exact language surface that the current compiler can parse, check
and compile to a native executable. It is the contract behind
`examples/features.sqi` and the codegen test suite.

## Feature matrix

| Feature | Parse | Type/effect/ownership | LLVM codegen | Notes |
|---|---|---|---|---|
| `module`, `import` | yes | project mode cross-module | n/a | multi-module builds and std imports supported |
| `struct` + fields | yes | yes | yes | named fields; generic `Pair<T>`; tuple structs parse |
| `enum` + unit variants | yes | yes | yes | generic `Choice<T>` supported |
| `enum` + payloads | yes | yes | yes | struct, nested generic struct and multi-field payloads; byte-buffer layout with computed offsets |
| `fn` / `pub fn` | yes | yes | yes | free functions |
| `impl` inherent methods | yes | yes | yes | `self`, `&self`, `&mut self`; public/generic methods and generic receivers importable |
| `impl Trait for Type` | yes | static + dynamic dispatch, specialization | yes | receiver-type dispatch; method keys include the impl self type; a strictly more specific impl wins over a generic impl |
| `trait` declarations | yes | static + dynamic dispatch, coherence + orphan rule, impl specialization | n/a | supertraits, associated types/GATs, object safety |
| generics | yes | inference + monomorphization + trait bounds | yes | generic structs/enums/functions/methods; imported bodies; bounds checked and propagated |
| `effect` + `!{...}` | yes | declared/inferred, public enforcement, handler masking | yes | thread-local stack, one-shot + stackful multi-shot (`resume`, cross-function/module) |
| `let` / `var` | yes | yes | yes | local inference |
| `if` / `else` | yes | yes | yes | |
| `while` / `loop` | yes | yes | yes | `break` / `continue` |
| `for x in array` | yes | yes | yes | arrays, ranges, slices, `Vec<T>` and `Iterator`; iterator views carry borrow lifetimes |
| `match` | yes | yes | yes | ints, bools, enum/struct payloads, nested patterns, guards, or-patterns |
| arrays `[T; N]` | yes | yes | yes | constant length; indexing |
| `?` on `Ok`/`Err` | yes | yes | yes | user-defined Result-like enums |
| casts | yes | numeric | yes | int/float conversions |
| print/exit builtins | yes | yes | yes | `print_i32`, `println_i32`, `print_str`, `println_str`, `print_bool`, `print_f64`, `exit` |
| integer literals | yes | decimal/hex/binary/octal, i128/u128 range checks | yes | inferred i32→i64→i128→u128; `i128::MIN` |
| assertion builtins | yes | yes | yes | `assert`, `assert_eq_i32`, `panic` |
| `catch` / `panic` | yes | unwind catches, `resume()` statement recovery | yes | sync/async statement-granularity resume; task-state frame re-establishment |
| `async fn` / `await` | yes | yes | state machine + work-stealing pool | `spawn`/`await`/`cancel`, join, shutdown, async task drop |
| references/pointers | yes | NLL + explicit lifetimes | partial | `fn f<'a>(&'a T)`, `struct S<'a>`, `S<'a>` at use sites, `'a: 'b`, `T: 'a`, `for<'a> fn(...)` and `where for<'a> T: Trait<'a>` |
| closures/lambdas | `|x: T| -> U { ... }` | capture-by-value analysis, expected-type inference | record struct + indirect call; non-capturing decays to `fn` | no async/capturing-to-`fn` |
| generic function values | `fn id<T>(...)` as a value | expected `fn(...)` unification + `id::<T>` | local monomorphization address | async values use a blocking task-state wrapper |
| tuples | yes | yes | yes | `(T, U)`, `.0`/`.1`, tuple match patterns; lowered to synthetic tuple structs |
| slices | yes | yes | yes | `&array[start..end]`, `&Vec<T>[start..end]`, `slice[i]`, `for value in slice`; construction/index bounds traps; explicit `[T]` annotations and `String` slicing still pending |
| `dyn Trait` | yes | object safety, multi-trait + supertrait closure upcast, associated-type bindings | yes | `&dyn A + B`, `&dyn Derived -> &dyn Base`, `&dyn Container<Item = i32>`, header vtables |
| contracts/FFI/unsafe | `requires` / `ensures`, struct `invariant { ... }`, `unsafe fn` / `unsafe { }`, `#[ffi(C)] pub extern "C" fn` | runtime function/struct contract checks, unsafe call/FFI/raw-deref enforcement, C-export wrappers | `extern "C"`/`#[ffi(C)]`, raw symbol calls | sync/async contracts (no `await` inside clauses), named/generic/tuple struct invariants, C callback function pointers, C export `#[ownership]`/`#[safety]` contracts, C variadic declarations/calls (including public `.smi` round-trip), generated C headers (`saq header`), C header import (`saq header-import`) with includes/macros/conditionals/typedefs, the stable plugin ABI v1 descriptor/runtime loader, compiler-generated `#[plugin]` packaging and Windows x64/ARM64 stable-target conformance, SEH unwind-table emission and x86_64 PE cross-link validation; Windows executable runtime port not included; formal verification pending |

## Example

[`examples/features.sqi`](../examples/features.sqi) combines:

- a struct with an inherent `&mut self` method;
- an enum with an `Ok(i32)` / `Err(i32)` payload;
- a `Result`-returning function and the `?` operator;
- an array, a `for` loop, `if`/`else` and `match`.

```bash
saq run examples/features.sqi
# exit code: 42
```

## Semantics worth knowing

### Copy and move

- Scalars, references, pointers and arrays of Copy elements are Copy.
- Structs and enums are Copy only if all fields are Copy.
- `String` is a pointer value and is not Copy; moving it is checked.
- The borrow checker is NLL-based: a loan is live while its reference holder is
  live (last use), not until the end of the block. Moves, assignments and
  overlapping mutable borrows conflict with live loans; disjoint struct fields
  may be borrowed independently. Temporary borrows expire at the end of the
  statement.
- Storage lifetimes are checked: returning a reference to a local, or using an
  outer reference after its inner-block referent dies, is rejected.
- Locals must be initialized on every path before they are read or borrowed;
  conditional initialization is rejected (`SAQ1021`).

### Enums

- The tag is a variant index; payloads use a byte buffer with natural field
  alignment (including `i128`).
- Unit, tuple and struct variants are supported, including generic variants.
- Payload patterns recurse: nested enum variants, nested struct patterns,
  integer/bool subpatterns and `..` rest patterns are lowered to tag/field
  checks and bindings.
- Match arms may use `if guard`; guards are checked after pattern binding and
  may `await` in async functions.
- Or-patterns (`A(value) | B(value)`) test alternatives in order; all
  alternatives must bind the same names with the same types.
- Recursive payloads use `Box<T>` (`box_new`, `box_get`, `box_take`,
  `box_free`); unboxed cycles are rejected with a diagnostic. Un-moved boxes
  are auto-deallocated at scope exit/return with path-sensitive ownership
  flags; break/continue clean inner scopes; `box_get` copies are aliases.

### Generics

- Generic functions, structs, enums and methods are monomorphized per concrete
  call.
- Type parameters are inferred from argument/field types and receivers; explicit
  type arguments in call position are supported by the parser.
- Generic enum payloads use a byte buffer with per-variant field offsets;
  struct and nested generic struct payloads work.
- Trait bounds (`T: Trait`, `where T: Trait`) are checked at call sites and
  propagated through generic signatures. Generic impls cover concrete
  instantiations for bound checking.
- `dyn A + B` supports multiple traits, subset and supertrait-closure
  upcasting, and runtime vtable header lookup. Ambiguous methods are rejected.
- Traits may declare associated types and GATs; impls must bind them, and
  `T::Item` / `Self::Item` / `IntFactory::Output<i32>` projections are resolved
  through impls, templates and monomorphization.
- Trait objects bind non-generic associated types (`dyn Container<Item = i32>`);
  bindings are checked during coercion and substituted into dynamic method
  signatures. GATs use explicit bounded projections such as
  `dyn Factory<Output<i32> = i32>`.
- Trait-bound method dispatch (`value.method()` inside `fn f<T: Trait>`) is
  monomorphized to the concrete impl.

### Effects

- Public functions must declare every effect their body uses.
- Private functions infer their effects, and callers see the inferred set.
- Effect metadata is emitted into `.smi` and the ABI descriptor.
- `handle Effect with Handler { ... }` installs a handler; the handled effect
  is masked inside the body, so a pure function can handle an effectful call.
- Handlers are structs implementing the effect (`impl Effect for Handler`)
  with `&self` / `&mut self` operations.
- Runtime dispatch is through a thread-local handler stack and
  module-private vtables. Handlers are not inherited by spawned tasks. Missing
  handlers trap with exit code 101.
- Multi-shot continuations use stackful fibers; answer-type polymorphism, escaping continuations, aggregate results and nested multi-shot fibers for different effects are not implemented.

### Async

- Async functions are type-checked with `await` and effects.
- Codegen lowers them to resumable state machines (`create`/`poll`/`destroy`/
  `result`). Locals and child tasks live in the heap-allocated state object.
- `await` on another async call suspends the parent when the child is pending;
  `await yield_now()` is a one-shot suspension point.
- A synchronous caller blocks through an inline poll loop. `spawn` uses a
  work-stealing executor with `cancel`, structured `scope` and `Send` checks.

## Known gaps

1. Two-phase borrows and some advanced NLL edge cases.
2. Answer-type polymorphism, aggregate continuation values and escaping continuations for multi-shot effects.
3. A fully independent canonical IR type system.
4. Explicit slice type syntax `[T]` and `String` slicing.
5. Cross-registry publisher-key/trust-root distribution and interface-signature provenance.
6. Registry multi-version conflict diagnostics and validation against a real 5k-line service.

The roadmap in [`14-roadmap.md`](14-roadmap.md) tracks these.
