# 19 — Checker Design

The "checker" is not one pass. It is a set of queries over the AST and HIR:
name resolution, type checking, trait resolution, effect checking and ownership
checking. Each query is independently cacheable and cancellable.

## Query graph

```text
parse(file) -> AST
  |
  v
resolve(module) -> ModuleScope, SymbolIds
  |
  v
collect_items(module) -> ItemSignatures
  |
  v
typecheck(function) -> TypedBody
  |
  +--> trait_solve(goal) -> Solution
  +--> effectcheck(function) -> EffectSet
  +--> borrowcheck(function) -> BorrowResult
  |
  v
interface(module) -> ModuleInterface
```

Every query has a key and a value. The query database persists selected values
across processes; the build cache stores the expensive ones in CAS.

## 1. Name resolution

Inputs: AST + module graph + imports.

Steps:

1. Build the module graph from `module` declarations.
2. Build a per-module namespace: types, values, traits, effects, modules.
3. Resolve imports explicitly; reject unknown or private items.
4. Assign stable `SymbolId`s (module path + item path + disambiguator).
5. Detect duplicate definitions and cycles.
6. Produce a `ModuleScope` used by type checking and the LSP.

Rules:

- no implicit imports;
- public items are visible across modules;
- private items are visible only within the module;
- `pub(crate)` and finer visibility are a later extension and are rejected
  explicitly today (they are never widened to `pub`);
- implementation-only imports do not enter the public interface.

## 2. Type checking

### Representation

- `Ty` is an interned type ID.
- Types: primitives, structs, enums, tuples, arrays, slices, references, raw
  pointers, function types, trait objects, type parameters, inference vars.
- `TypedBody` contains a typed expression tree with resolved names and coercions.

### Inference

Start with unification-based local inference:

1. Collect constraints from expressions and patterns.
2. Unify function arguments, returns, fields, operators and generic arguments.
3. Default numeric literals only when the context is unambiguous.
4. Report the first error with the expected/actual types and a source span.
5. Never infer public signatures; they are explicit.

### Coercions

Keep the coercion set small and explicit:

- `&mut T` to `&T`;
- array to slice;
- concrete type to `dyn Trait`;
- no implicit numeric conversions except literals.

### Traits

1. Collect impls from the module and dependencies.
2. Check coherence and the orphan rule.
3. Resolve a trait goal by:
   - a direct impl;
   - a generic impl with unification;
   - a supertrait;
   - a where-clause assumption.
4. Produce a witness (dictionary) for generic calls.
5. Reject ambiguous or overlapping solutions.

### Pattern matching

- Check exhaustiveness and reachability.
- Lower patterns to decision trees in MIR.
- Report non-exhaustive matches with a missing pattern example.

## 3. Effect checking

Inputs: typed signatures + effect declarations.

Rules:

- Public functions declare effects explicitly.
- Private functions may infer effects.
- The effect set of a body is the union of called effects minus handled effects.
- Calling an effectful function without declaring or handling its effect is an
  error.
- Effect signatures are part of `InterfaceHash`.
- Handlers introduce a scope; leaving the scope re-exposes the effect.

Implementation:

- Effect sets are canonical sorted sets of `EffectId`.
- Effect inference is a fixed-point over the resolved typed call graph for
  private functions and methods. It runs after body checking, so declaration
  order cannot hide a callee's inferred effects. Handler scopes mask effects;
  spawned tasks do not inherit the caller's handler context.
- Public signatures are checked, not inferred.
- Handler checking is lexical: the handler's effect is removed inside its body.

## 4. Ownership and borrow checking

The ownership checker is a non-lexical-lifetime (NLL) analysis over a small
per-function event CFG. It replaces the earlier block-scoped checker.

### Event CFG

Each typed function is lowered to a CFG whose nodes are ownership events:

- `Use(local)` / `Move(local)`;
- `Def(local, copy_from)` for `let` and for assignments to reference locals;
- borrow creation (`&place`, `&mut place`);
- `Assign(place)` and `StorageDead(local)`;
- `Return { returned, direct }`;
- `EndStmt` for temporaries.

The CFG includes branches (`if`, `match`) and loop back-edges. Every node
carries a source span and a statement id.

### Analyses

1. **Backward liveness of reference locals.** `LiveIn = (LiveOut - Def) ∪ Use`,
   solved to a fixed point over the CFG. This is the NLL region of a loan: a
   borrow is live where its holder is live, not until the end of the block.
2. **Alias classes.** `let s = r;` between reference-like locals unions their
   liveness, so copying a reference (or a borrowing aggregate such as an
   iterator) extends the loan through the copy.
3. **Forward maybe-moved.** A may-analysis over moves, definitions, assignments
   and storage deaths. A move where the value may already be moved is a
   use-after-move.
4. **Forward definitely-alive storage.** A must-analysis with intersection at
   merges. Parameters start alive; `let` makes a local alive; `StorageDead`
   removes it. This is the storage lifetime used for dangling-reference checks.
5. **Forward definitely-initialized locals.** A must-analysis that tracks
   `let` initializers and assignments. Reading, moving or borrowing a local
   that is not initialized on every path reports `SAQ1021`.
6. **Loan liveness.** A holder loan is live after creation while its holder's
   alias class is live and before an overwrite of the holder. Temporary loans
   are live only inside their statement.

### Checks

- two loans that overlap may coexist only if both are shared; mutable overlaps
  report `SAQ1013`;
- moving or assigning a place while a loan on it is live reports `SAQ1013`;
- borrowing a moved place reports `SAQ1013`;
- `use of moved value` reports `SAQ1013`;
- using or borrowing a possibly-uninitialized local reports `SAQ1021`;
- returning or using a reference after its referent's storage is dead reports
  `SAQ1020`.

Struct fields are tracked as places: `&mut p.a` and `&p.b` do not conflict,
while `&mut p.a` and `&p.a` do. Array indices are conservatively treated as the
whole array.

### Lifetimes

The source language supports explicit lifetime parameters on functions and type
definitions, lifetime annotations on references, and lifetime bounds
(`'a: 'b`, `T: 'a`). Named types accept use-site lifetime arguments
(`Pair<'a>`), which are validated and then erased for layout/codegen. Function
pointer types and where predicates accept higher-ranked binders
(`for<'a> fn(&'a T) -> &'a T`, `where for<'a> T: Trait<'a>`); the checker
validates binder duplication/shadowing and undeclared lifetimes, then erases the
binder. Simple `T: Trait` where predicates are merged into the generic bounds
used for call-site satisfaction. Elided lifetimes are still inferred. Regions
are inferred:

- a reference may not outlive the storage of its referent;
- returning a reference to a parameter is allowed when its declared lifetime
  outlives the function's declared return lifetime (including `'a: 'b` bounds
  and `'static`); otherwise `SAQ1020`;
- returning a reference to a local, or storing a borrow of an inner-block local
  in an outer reference and using it later, is rejected with `SAQ1020`;
- a borrow in a block tail that points at a block local is rejected through the
  same storage rule;
- a type contains a borrow if it is `&T`/`*T`, an array of a borrowing type, or
  a struct/enum with a borrowing field (generic fields are substituted, `Box<T>`
  is opaque). Locals of such types behave like references: their loans stay
  live through the NLL region, loans transfer when the aggregate is moved into
  a new binding, and a borrowing method receiver marks its root local live.
  This is what keeps `values.iter()` borrowing `values` until the iterator's
  last use; project builds re-run the ownership pass after merging all module
  struct definitions so private iterator fields are visible.

### Diagnostics

Each borrow error includes a stable code, the conflicting place and a source
span. The current implementation reports the first conflict at a creation,
assignment or move site; richer notes and fix-its are planned.

### Approximations

- alias classes cover direct reference-like copies and borrowing aggregates,
  but only declared outlives bounds are modeled, not full variance;
- kill points for holder loans are computed in node order; exotic CFG joins may
  keep a loan live slightly longer than necessary (conservative);
- two-phase borrows and general user-defined drop glue are not modeled yet; async destructors cover owned parameters, locals and results.

## 4b. Dynamic trait objects

The checker supports `&dyn Trait`, `&mut dyn Trait` and multi-trait objects
`&dyn A + B`. Bound order is canonical: traits are stored in a `BTreeSet`
sorted by name.

### Object safety (`SAQ1022`)

A trait is object safe when every method:

- has a receiver (`&self`, `&mut self`; by-value `self` is rejected);
- has no generic parameters;
- does not mention `Self` in parameters or the return type.

Supertraits are checked recursively for object safety. Associated types are
allowed when the required bindings are present; GATs use explicit generic
arguments in the binding (for example `Output<i32> = i32`). Unknown traits
report `SAQ1019`.

### Coercion and upcasting

A reference to a concrete struct is coerced to a trait object when the type
implements every listed trait:

```text
&User        -> &dyn A + B
&mut User    -> &dyn A + B
&mut User    -> &mut dyn A + B
```

A trait object may be upcast to any subset of its **expanded** trait set
(itself plus transitive supertraits):

```text
trait Derived: Base {}
&dyn Derived  -> &dyn Base
&dyn A + B    -> &dyn A
&mut A + B    -> &mut dyn A
```

Adding a trait, or downcasting from a supertrait to a child, is rejected with
`SAQ1025`. Coercion is inserted at `let`, assignment, call argument,
struct/enum field and return sites, including implicit function-tail returns.
A missing impl reports `SAQ1018`.

Supertrait closures are stored as:

```text
trait_supertraits: Trait -> { Trait, Base, ... }   // includes itself
```

`impl Derived for T` requires implementations of every supertrait (`SAQ1030`);
unknown supertraits report `SAQ1019` and cycles report `SAQ1030`.

### Dynamic calls

Calling `value.method()` on `&dyn A + B` searches the expanded trait method
tables, including supertraits. If exactly one trait provides the method, the
call records that trait. If several do, the call is ambiguous and reports
`SAQ1025`. A `&mut self` method requires `&mut dyn ...`; a shared receiver
reports `SAQ1004`.

The typed HIR uses:

```text
DynamicCall { trait_name, method, receiver, args, mutable }
DynCoerce { expr, traits }
```

### Representation and vtable

The internal representation is a two-word fat pointer:

```text
{ data: ptr, vtable: ptr }
```

A vtable is a private constant array with a searchable header:

```text
[ trait_count,
  (trait_id, method_base), ...,
  method_ptr, ... ]
```

- `trait_id` is a deterministic 31-bit hash of the trait name.
- Method pointers are grouped by trait (sorted by trait name) and sorted by
  method name inside each group.
- A dynamic call extracts the vtable, scans the header for the selected
  `trait_id`, then loads `base + method_index`.
- A vtable for `&dyn Derived` includes the full supertrait closure (`Derived`,
  `Base`), so an upcast to `&dyn Base` can find `Base` in the header.
- Upcasting keeps the same data pointer and vtable pointer; the target type only
  restricts which traits are visible statically. No runtime allocation or
  composite rebuild is needed.
- A malformed vtable traps with exit 101.

The vtable is module-private and is an internal ABI, never a stable boundary
ABI. Project builds use the project-wide method body closure so an importing
module can build a vtable for a type implemented in another module.

### Associated types

A trait may declare associated types, optionally with generic parameters
(GATs):

```rust
trait Container {
    type Item;
    type Output<T>;
    fn get(&self) -> Self::Item;
}
```

An impl must define every associated type; missing or unknown names report
`SAQ1026`. Bindings are stored as:

```text
trait_assoc_types:      Trait -> [Item, Output, ...]
trait_assoc_type_params Trait -> { Output -> [T] }
assoc_impls:            "Trait|SelfType" -> {
                          pattern,
                          types:     { Item: i32 },
                          templates: { Output: { params: [T], ty: T } }
                        }
```

`Self::Item` in a trait signature becomes the synthetic type parameter
`Self::Item`. At an impl, `Self` is substituted with the concrete/generic self
type and the projection is resolved from `assoc_impls`. In a generic function
`T::Item` remains a synthetic parameter until monomorphization; call sites add
the concrete binding (for example `T -> IntBox`, `T::Item -> i32`) and codegen
resolves generic impls such as `impl<T> Container for Wrapper<T>`.

Concrete GAT projections are written `IntFactory::Output<i32>` (or
`Self::Output<i32>` inside the impl) and are expanded through the impl template.
A wrong argument count reports `SAQ1004`; impl template parameters must match the
trait declaration (`SAQ1026`).

### Trait-object associated-type bindings

A trait object binds associated types in angle brackets. Non-generic bindings use
`Item = i32`; GAT bindings provide concrete type arguments before `=`:

```rust
fn read(value: &dyn Container<Item = i32>) -> i32 {
    value.get()
}

fn read_factory(value: &dyn Factory<Output<i32> = i32>) -> i32 {
    value.get()
}
```

Rules:

- every non-generic associated type in the trait's expanded supertrait closure
  must be bound (`SAQ1026`);
- every GAT projection used by an object-safe method signature must be bound
  with matching argument count (`SAQ1004`/`SAQ1026`);
- a binding must name an associated type of the trait or one of its supertraits,
  and each association instantiation may be bound once (`SAQ1026`);
- coercing `&Concrete` to `&dyn Trait<...>` checks the concrete impl's GAT
  template; a mismatch reports `SAQ1025`, a missing impl binding reports
  `SAQ1026`;
- a `dyn` -> `dyn` upcast checks that every target binding exists in the source
  with a compatible type (`SAQ1025`/`SAQ1026`).

`Ty::Dyn { traits, bindings }` stores canonical keys such as
`Container::Item` and `Factory::Output<i32>`; `DynBinding` carries the GAT
arguments and resolved type. A dynamic method call substitutes
`Self::Item`/`Self::Output<i32>` in the selected trait method signature with the
object's binding, so the call's arguments and result are statically typed
without a runtime dictionary.

Bindings are type-erased in the vtable: method pointers are the same
monomorphized functions and no runtime type information is added. The binding
exists only in the static type and in the method signature substitution.

Associated types and GATs are supported for static dispatch, generic bounds and
bounded trait objects. A derived trait may refer to a supertrait association as
`Self::Out`; the expanded closure resolves the declaring trait.

### Generic impls as dynamic-dispatch targets

A generic impl such as:

```rust
impl<T> Show for Wrapper<T> {
    type Item = T;
    fn get(&self) -> Self::Item { self.value }
}
```

participates in `&dyn Show<Item = i32>` dispatch. During codegen the vtable
builder derives the receiver type arguments (`Wrapper<i32>` -> `[i32]`), asks
the function resolver to specialize `Wrapper::get` for those arguments, and
stores the specialized symbol in the vtable. A different receiver instantiation
(`Wrapper<bool>`) gets a different vtable and specialized method. The
specialization is generated in the importing module when the impl lives in a
dependency, so cross-module vtables link correctly.

### Coherence, specialization and the orphan rule

Trait impls are checked when the impl is collected:

- **conflict (`SAQ1031`)**: two impls of a trait must either be disjoint or one
  must be a strict specialization of the other;
- **specialization**: `impl<T> Trait for Wrapper<T>` is a general impl and
  `impl Trait for Wrapper<i32>` or `impl<T> Trait for Wrapper<Inner<T>>` is a
  strictly more specific impl; the specific impl wins for matching receivers;
- **ambiguous overlap (`SAQ1031`)**: `Pair<T, i32>` and `Pair<bool, U>` overlap
  but neither covers the other, so they are rejected;
- **orphan (`SAQ1032`)**: a trait impl must be in a module that declares either
  the trait or the self type; an impl of an imported trait for an imported type
  is rejected;
- duplicate methods for the *same impl self type* remain a separate `SAQ1002`
  error;
- method keys include the full impl self type (`Wrapper<i32>::show`,
  `Wrapper<T>::show`, `Wrapper<Inner<T>>::show`), so disjoint and specialized
  impls of the same head type can each define a method.

The specialization relation is computed by matching the general impl pattern
against the specific one after alpha-renaming impl parameters. Exactly one
direction must hold:

```text
impl<T> Marker for Wrapper<T>       specializes Wrapper<i32>
impl<T> Marker for Wrapper<T>       specializes Wrapper<Inner<T>>
impl<T> Marker for Wrapper<T>       conflicts with impl<U> Marker for Wrapper<U>
impl<T> Marker for Pair<T, i32>     conflicts with impl<U> Marker for Pair<bool, U>
impl<T> Marker for Pair<T, T>       disjoint from Pair<i32, bool>
impl Marker for Wrapper<i32>        disjoint from Wrapper<bool>
```

Static method lookup and vtable construction both choose the most specific
matching impl, independent of declaration order. A call inside a generic body is
typed against the generic impl and re-resolved by codegen once
monomorphization substitutes the receiver type, so `fn f<T>(w: Wrapper<T>)`
calls `Wrapper<i32>::show` when `T = i32`. A generic impl method is
monomorphized for the receiver's type arguments; when the impl lives in a
dependency, the specialization is emitted in the importing module. Imported
impl blocks are reconstructed from the interface (self type, impl generics and
method signatures), so interface-only imports can select concrete
specializations for type checking; full cross-module codegen and vtable
linking use the project body closure.

`TraitImplRecord { trait_name, self_ty, generics, module, is_effect }` is
exported by a module (local records only) and merged into importers. The record
has no span, so coherence metadata does not change canonical IR. Project query/dependency cache schema v15 persists these records; a
dependency's impl records are visible to its importers.

Effects use the same conflict check (`SAQ1031`) for handler impls, but the
orphan rule is defined only for traits.

### Current limitations

- specialization is pattern-based: only a strict one-way coverage relation is
  accepted; incomparable overlaps are rejected rather than ordered by
  priorities or negative bounds;
- associated-type bindings are not part of the specificity ordering; two
  impls that differ only in associated-type values are still checked as
  conflicts;
- method lookup uses the receiver's concrete type arguments; specialization
  through trait-object values requires a vtable generated for that concrete
  type;
- generic impl methods are monomorphized for each concrete receiver type when
  building a vtable; method generics beyond the impl/receiver parameters are
  still rejected by object safety;
- trait objects are not allowed as enum payload fields.

### Structured scopes and Send

`Expr::Scope` typechecks its block and propagates the block type. `spawn`
requires every argument value to satisfy `Send` (`SAQ1034`):

- primitives, `String`, arrays of `Send`, tasks and structs/enums whose fields
  are all `Send` are accepted;
- references, raw pointers, function values and `dyn Trait` without a `Send`
  bound are rejected;
- a generic parameter is `Send` only when its bounds include `Send`.

`Send` is a compiler-provided marker trait (like `Drop`), so user code may write
`fn f<T: Send>(...)`. Negative impls and auto-trait leakage through unsafe code
are not modeled.

### Process effect

Process builtins (`process_spawn`, `process_spawn_argv`, line I/O, wait,
cancel/kill, status, free) and every `std.process` wrapper require
`!{Process}`. Missing the declaration reports `SAQ1035` once per function; the
effect propagates through function/method calls and applies to private functions
as well as public ones.

## 4c. Runtime effect handlers

Effects are capability interfaces. An effect declaration names operations:

```rust
effect Network {
    fn get(url: String) -> i32;
}
```

Effectful functions declare or infer `!{Network}`. A handler is an ordinary
struct implementing the effect:

```rust
struct MockNetwork { value: i32 }

impl Network for MockNetwork {
    fn get(&self, url: String) -> i32 { self.value }
}
```

and is installed with a scoped `handle` expression:

```rust
handle Network with MockNetwork { value: 42 } {
    fetch()
}
```

### Checking rules

- Effect operations are called as `Network.get(...)` or `Network::get(...)`.
- An effect operation records its effect on the current function. Public
  functions must declare it (`SAQ1012`); private functions infer it.
- A `handle` scope masks its effect: operations inside no longer propagate to
  the enclosing function, so a pure function can handle an effectful body.
- Nested handlers of the same effect shadow inner-to-outer at runtime.
- Handler methods must be `&self` / `&mut self`, have the same parameter types
  as the declaration, and return the declared type (`SAQ1023`). Missing
  operations are rejected too.
- `return` inside a `handle` body is rejected (`SAQ1024`) until a cleanup
  landing pad is implemented.

### Runtime lowering

The internal ABI is a dynamic handler stack:

```text
frame = { effect_id: i32, context: ptr, vtable: ptr }
```

- `effect_id` is a deterministic 31-bit hash of the effect name.
- `handle` pushes a frame, stores the handler value on the stack, runs the body
  and pops the frame.
- An effect operation calls `saq_effect_context(effect_id)` and
  `saq_effect_slot(effect_id, slot)`, then performs an indirect call with the
  handler context as the first argument.
- Vtable slots are sorted by operation name; handler methods receive `&self`
  as that context pointer.
- A missing handler prints `missing effect handler id N` and exits with status
  101. The type checker prevents this from being the intended path, but a
  public effectful `main` can still reach it if the program installs no handler.
- Runtime definitions are emitted once per executable (the module containing
  `main` in project builds); other modules emit declarations.

### Multi-shot handlers

A handler method may call `resume(value)`:

```rust
effect Choose { fn choose() -> i32; }
struct Handler {}

impl Choose for Handler {
    fn choose(&self) -> i32 {
        let first = resume(1);
        let second = resume(2);
        first + second
    }
}

fn main() -> i32 {
    handle Choose with Handler {} {
        let x = Choose.choose();
        x * 10
    }
}
```

The effect/handler pair is marked multi-shot when any handler method contains
`resume`. The handle body is compiled as a fiber body:

```text
define internal i64 @__saq_multibody_N(ptr env, ptr hctx, ptr vtable)
```

`env` holds pointers to the caller's captured locals. Locals declared inside the
body get fresh stack slots; captured locals are read and written in place. A
snapshot restores the fiber's own stack, not the caller's captured variables, so
mutations to captured locals persist across resumptions. This matches closure
capture-by-reference semantics.

At run time:

- `saq_fiber_new` allocates a 256 KiB stack and `saq_fiber_run` enters the body
  with `getcontext`/`makecontext`/`swapcontext`.
- Every effect operation emits a runtime check
  `saq_multishot_matches(effect_id, effect_depth)`. If it matches, the operation
  encodes its arguments into i64 words and calls `saq_fiber_effect`, which
  yields to the handler. If it does not, the ordinary handler stack is used.
  The check is emitted at the call site, so an operation reaches the
  continuation through any number of function or module boundaries.
- At a yield the runtime snapshots the fiber stack and platform context. On
  macOS the `ucontext_t` plus its `mcontext` are copied; on other platforms the
  embedded context is copied with the stack.
- `resume(v)` restores that immutable snapshot, writes `v` as the operation
  result and re-enters the fiber. A handler may resume the same snapshot many
  times; each resume starts from the same point.
- `resume` returns the continuation's final answer, not the operation's
  immediate value. If the continuation yields again, the runtime dispatches the
  handler for that operation on the caller stack and uses its return value as
  the continuation answer.
- A handler that returns without resuming discards the suspended continuation;
  its return value becomes the handle result.
- `saq_fiber_free` releases the stack when the handle completes.

The runtime is `crates/saqima-codegen-llvm/runtime/multishot.c`. It is compiled
and linked by clang next to the emitted LLVM IR. It is an internal runtime, not
a stable cross-version continuation protocol.

Restrictions in v0:

- operation parameters, operation results and the handle body result are scalar
  value types (unit, bool, 8/16/32/64-bit integers, floats, char, strings,
  references, pointers, function pointers); aggregates and 128-bit integers are
  rejected (`SAQ1028`);
- at most four operation parameters per operation (`SAQ1028`);
- the handle body cannot contain `return` or `await`;
- a nested multi-shot handle of a *different* effect inside a multi-shot body is
  not captured across the inner fiber; nested operations of the same effect are
  supported;
- continuations cannot escape their handle and there is no answer-type
  polymorphism.

### Limitations

- the handler stack is thread-local; handlers are not inherited by spawned
  tasks;
- nested handlers cannot be removed early, and `return` cannot cross a handler;
- effect IDs are hashed, not registry-assigned; a stable registry is part of
  the ABI roadmap.

## 4d. Function body cache and per-function dependency hashing

The checker can skip a function body when its source is unchanged and every
world item it used still has the same fingerprint:

```text
body_hash    = BLAKE3(source slice of the FnDef)
dependencies = { world_key -> ContentHash observed at check time }
```

`body_hash` uses the source slice, not the AST with absolute spans. Inserting or
deleting text earlier in the file therefore does not invalidate later unchanged
bodies.

### World fingerprints

After signature/type/trait/effect collection the checker builds:

| key | fingerprint |
|---|---|
| `type:Name` | `StructInfo` / `EnumInfo` (fields, generics, bounds, visibility) |
| `fn:module:name` | `FnSig` (params, return, effects, generics, bounds) |
| `method:module:Type::method` | method `FnSig` or imported generic signature |
| `trait:Name` | trait method signatures |
| `effect:Name` | effect operation signatures |
| `trait-impl:Trait\|Type` | presence marker |
| `effect-impl:Effect\|Type` | presence marker |

Imported signatures, generic bodies and methods are part of the same map.

### Dependency collection

After a body is checked, `DependencyKeys` walks the typed function and records:

- every type in parameters, locals, expression types and type arguments;
- every `Call` key plus the callee's signature types and generic-bound traits;
- every `DynamicCall` / `DynCoerce` trait and `EffectCall` effect;
- struct/enum names in patterns, initializers and type annotations;
- trait/effect impl presence for used traits and concrete types.

A loaded body is reused only when its signature still matches and every stored
dependency key resolves to the same fingerprint in the current world. The
driver cache validates dependencies before returning a row and counts a
mismatch as a miss; the checker verifies again defensively.

### Invalidation behavior

```text
body-only edit
  changed body: re-check
  every other body: reuse

base signature change
  base: re-check (own signature/source changed)
  caller: re-check (recorded fn:module:base)
  unrelated: reuse (no dependency on base)

struct P layout change
  functions using P: re-check (recorded type:P and impl presence)
  unrelated: reuse
```

`CheckOutput.reused_bodies` / `rechecked_bodies` and
`FunctionReuse.bodies_skipped` / `bodies_checked` expose the split. The
whole-module `check` query is still the outer cache: an identical source hits it
before any body is loaded.

### Limitations

- the dependency set is conservative (it may include an impl that the body did
  not need), but it never includes unrelated functions;
- dependency validation is per module environment plus used externals; the
  project layer adds export-surface hashing and a cross-module function graph
  (section 4e) on top of it;
- callee body changes do not invalidate callers (correct for type checking; the
  canonical IR/codegen caches handle bodies);
- only bodies with no diagnostics are stored.

## 4e. Project-wide function dependency graph

`Project::check_incremental(Arc<Mutex<QueryDatabase>>)` adds a project layer on
top of the per-module checker and body cache.

### Module cache

For each module in topological order:

```text
project-check key
  module       module name
  input_hash   BLAKE3(canonical_json(
                 source_hash,
                 {direct dependency -> BLAKE3(Externals)},
                 {direct dependency -> recursive InterfaceHash}
               ))
  compiler     compiler fingerprint
```

The value stores the interface, diagnostics, typed program and the dependency's
public `Externals`. A hit skips the type checker entirely. Export hashes make a
public signature, struct layout, trait impl or generic body change visible to
every importer; a private body change does not invalidate importers. The
codegen closure (`external_function_bodies` / `external_method_bodies`) is
recomputed after every pass, so a cached program never carries stale bodies.

### Function cache and graph

When a module misses, `ProjectBodyCache` reuses the existing `function-body`
rows. Each body records dependency keys such as:

```text
fn:lib:base                 imported function signature
type:lib:Point              imported struct/enum layout
trait:Describe              trait methods
trait-impl:Describe|Point   impl presence
```

A changed imported signature or layout therefore invalidates only bodies that
recorded it, even though the importer module must be re-entered. Unrelated
bodies and modules are reused.

After checking, the project builds:

```text
ProjectGraph
  "module::function" -> {
      module, name,
      fingerprint = BLAKE3(module::name + source span),
      dependencies = { "module::function" called by the body }
  }
```

This includes local and cross-module call edges. `ProjectReuse` reports
`modules_reused`, `modules_checked`, `functions_reused` and `functions_checked`.

### Invalidation examples

```text
lib private helper body changed
  lib module: checked (source changed)
  lib::base: reused (body + dependency signature unchanged)
  lib::helper: checked
  app/other modules: reused

lib public signature changed
  lib: checked
  app: checked (export surface changed)
  app::caller: checked (recorded fn:lib:base)
  app::unrelated: reused
  app::main: reused

lib public struct field changed
  app: checked
  app::main: checked (recorded type:lib:P) -> missing-field error is reported
```

### CLI

```text
saq check examples/project --query-db .saqima/query.db --functions
saq build examples/project --query-db .saqima/query.db
```

`--functions` prints the reuse lists and the graph edges. Project builds use the
same incremental check and then `Project::build_checked`, so the check is not
repeated. The project action key includes the checked program (bodies, supertrait metadata, FFI declarations) and every function fingerprint, so private body, trait or FFI changes produce a new executable.

### Limitations

- the graph is per project; cross-package/registry-level dependencies are not
  included yet;
- module invalidation is export-surface granular (the function cache narrows
  the body re-check, but a module with any export change re-runs its checker);
- project codegen still emits every module's IR; there is no per-module object
  cache;
- a project query database is required for incremental reuse; `Project::check`
  remains a full rebuild path.

## 4f. Imported `.smi` interfaces

`saqima-interface` exposes a versioned `InterfaceArtifact` envelope around the
canonical `ModuleInterface`:

```text
schema_version
format_version + format_minor
module_abi_version + module_abi_minor
language_edition
producer_version
runtime_abi_requirements
interface_hash
interface
```

`decode_json` validates envelope/interface metadata consistency and recomputes
the interface hash. `check_compatibility(InterfaceHost)` applies the same
major/minor/edition/runtime policy as the ABI gate before the checker sees any
signature.

`saqima-driver::externals_from_interface` converts the decoded public surface
into `Externals`:

- struct fields and generic parameters;
- enum variants and payload types;
- free function params/return/effects/generics;
- visible traits and effects.

The consumer source is then checked with
`Compiler::check_source_with_interface`; no private AST, typed program or
compiler-private metadata from the producer is read.

```text
saq interface <source> --artifact module.smi
saq interface-check module.smi consumer.sqi
```

Type strings are parsed back into `Ty` for primitives, structs/enums, generic
instances, `&`/`&mut`, raw pointers, arrays, `Task<T>` and `dyn` trait names.
Unresolved type names are a structured `SAQ2001` error.

Trait and effect metadata is reconstructed from the textual interface:

- trait generic parameters and bounds;
- supertraits and associated-type names;
- trait method signatures (`&self`/`&mut self`/`self` receivers, parameters,
  return type, async marker and effects);
- effect operation signatures (receiver-free).

This makes cross-version trait bounds (`fn f<T: Show>(v: T) { v.show() }`) and
effect operations (`Telemetry.record(...)`) typecheck from `.smi` alone.

Limitations:

- associated-type projections such as `Self::Item` in method signatures are
  not parsed back yet;
- trait impl records are not reconstructed, so concrete impl method lookup and
  `dyn` coercion through old `.smi` metadata remain incomplete;
- function-type and slice type syntax is not part of the imported type parser
  yet;
- the JSON decoder remains the default; `--binary` emits the versioned `SMI1`
  encoding;
- Ed25519 interface signatures cover the binary body and can be checked against
  a durable publisher account (`verify_signature_with_store`); the CLI
  `interface-check` flag for supplying that store is not wired yet.

## 5. Async checking and tasks

- `for` over a type implementing `AsyncIterator` lowers to a loop that awaits
  `next()` and matches `AsyncNext::Item`/`Done`. It is accepted only inside an
  async function; the stream value and loop state survive suspension points.
  `AsyncIterator` also exposes waker-driven `poll_next`; `stream_next` and the
  basic map/filter/take step combinators use it.
- `async fn` is typed with its declared return type; codegen wraps it in a
  state machine with `create`/`poll`/`destroy`/`result`.
- Assigning to a moved local reinitializes it; assignment to a borrowed local is
  still rejected. This supports moving a non-Copy `select!` winner out of its
  out slot and writing it back in the winning branch.
- Inherent associated functions without a `self` parameter are callable as
  `Type::name(args)`. This enables constructors such as `Runtime::new()` and
  `RuntimeBuilder::with_workers(2)`.
- `block_on` and `Runtime::block_on` are compiler-lowered: a `Task<T>` becomes
  a sync join, while a user `Future` or direct async call becomes
  `spawn(async { value.await })` followed by a blocking join. Calls inside async
  functions report `SAQ1033`.
- `future_task(future)` is lowered by the parser to
  `join_handle(spawn(async { future.await }))`, giving arbitrary user futures a
  concrete task-backed handle for branch select.
- Async task result transfer clears the result drop flag after loading the
  value. Explicit task destroy releases task state eagerly even if waker
  control-block references remain, so non-Copy and custom-`Drop` results are
  owned exactly once.
- `await` outside an async function is rejected, except when the operand is a
  `Task<T>`: awaiting a task is a blocking join.
- A synchronous call to an async function is allowed and lowered to an inline
  blocking bridge; this keeps `main` simple.
- `await yield_now()` is the built-in suspension primitive.
- The state object stores locals and child-task pointers, so locals survive
  suspension.
- `return` with a value is supported in async functions and async blocks,
  including inside nested `if`/`match`/loop control flow and after `await`.
  Codegen stores the result in task state and finishes the poll with cleanup;
  async-block result types are inferred from value `return`s and the tail.

### Tasks

```rust
async fn work(value: i32) -> i32 {
    await yield_now();
    value + 1
}

async fn main() -> i32 {
    let task = spawn(work(41));
    await task
}
```

- `spawn` requires a direct call to an **async function** (`SAQ1027`).
- It returns `Task<T>`. `Task<T>` is not `Copy`; awaiting or cancelling moves
  the handle, so a second use reports `SAQ1013`.
- `await task` waits for executor completion and yields `T`.
- `cancel(task)` requests cancellation, waits for the task to stop, and
  destroys the state (`SAQ1027` if the operand is not a task).
- Spawned tasks may use effects only when the async function handles them
  inside the task. Each thread has a thread-local handler stack, so a handler
  installed by the parent is not inherited. `spawn` rejects a function whose
  declared effects are unhandled (`SAQ1027`).
- `spawn` accepts a direct async function/method call (including imported and
  generic calls) or an `async { ... }` block. Async blocks are lowered to a
  private synthetic async function: outer locals they reference are captured by
  value as parameters. The block result type is inferred from value `return`s
  and the tail expression; returns from nested `if`/`match`/loop control flow
  and after `await` are supported. Reference capture modes and async blocks
  inside generic functions are not supported yet.

### User-defined async destructors

`Drop` is a compiler-provided marker trait. A user impl supplies a
`drop(&mut self)` method and may declare it `async`:

```rust
struct Resource { value: i32 }

impl Drop for Resource {
    async fn drop(&mut self) {
        println_i32(self.value);
        await yield_now();
        println_i32(self.value + 1);
    }
}
```

Checking rules:

- the impl must define `drop` exactly once (`SAQ1033`);
- `drop` must take `&mut self`, return `()`, and have no method generics
  (`SAQ1033`);
- `Drop` obeys normal coherence and the orphan rule; an impl for an imported
  type in another module is rejected (`SAQ1032`);
- sync `fn drop` is accepted, but the state-machine path is the supported
  async destructor.

Codegen treats the method as an async function and generates
`Resource__drop_create/poll/destroy`. The async state layout reserves an `i32`
initialization mask after the locals/result fields. A bit is assigned to every
droppable owned parameter/local and to a droppable result:

- parameters start set in `create`;
- a `let` or direct local assignment sets the local bit;
- storing the async return value sets the result bit;
- `_result` clears the result bit when ownership moves to the caller;
- a move clears the owning local's bit at runtime when a droppable value is
  loaded by value (call argument, assignment RHS, return value, field/index
  read); this makes destruction path-sensitive instead of excluding a local for
  the whole function;
- structs without their own `Drop` still drop fields that need glue, including
  instantiated generic fields;
- enums drop the payload fields of the active variant, including instantiated
  generic enum payloads;
- `impl<T> Drop for Wrapper<T>` is monomorphized for each concrete async
  local/parameter/result type (and nested field type) that uses it.

A task's generated `destroy` checks the mask and runs each live destructor to
completion before freeing state:

- `cancel(task)` waits for the task to stop, runs live destructors, and frees;
- `await task` destroys the completed task and runs remaining live destructors;
- `saq_executor_shutdown` cancels/joins outstanding tasks and runs their
  destructors once.

The destructor may suspend (`await yield_now()`), because destroy drives its
poll function synchronously until ready. The drop state machine itself has only
a borrowed `self` parameter, so its own destroy does not recurse.

Destruction runs locals in reverse declaration order (parameters first in the
layout, so they drop last), then a live result value.

Limitations:

- a partial move (`let inner = outer.inner`) clears the whole owner's bit, so
  other droppable fields of the partially moved struct are conservatively not
  dropped (they are never dropped twice);
- assigning over a droppable *local* drops the old value first; assigning over
  a droppable struct/enum *field* still overwrites it without running the old
  field's destructor;
- the async-drop ABI is internal and not part of the stable boundary.

### Runtime and executor

Task handles are opaque pointers into `crates/saqima-codegen-llvm/runtime/tasks.c`.
The executor is a work-stealing pool:

- each worker has a local deque; idle workers steal from other workers;
- tasks spawned outside a worker enter a global queue;
- a pending poll requeues the task, so a long-running task does not monopolize a
  worker;
- `await`/join waits on the task condition variable;
- `cancel` sets a cooperative flag and waits for the poll loop to stop.

At process exit the main wrapper calls `saq_executor_shutdown`:

1. stop accepting work;
2. cancel every live task;
3. join all workers;
4. run each remaining state destructor once.

This is task-level async drop. `saq_task_destroy` is idempotent with shutdown:
whichever path runs first marks the state destroyed; the other skips the
destructor. A task cancelled or awaited by user code is destroyed immediately;
an outstanding task is destroyed by shutdown.

Tests can observe the runtime through builtins:

```text
executor_workers()   pool size
executor_pending()   unfinished tasks
executor_dropped()   state destructors run
executor_shutdown()  explicit shutdown, returns dropped states
```

### Limitations

- task-local storage is limited to `i32`/`String`; generic/macro task-locals are
  not available;
- `spawn_blocking` uses a dedicated capacity-controlled blocking pool and parks
  the wrapper task while the job runs; the pool is fixed after start and there
  is no dynamic resize/shutdown API;
- no `Send`/`Sync` checking of spawned values; tasks may capture references;
- a panic inside a task is not propagated as a typed error;
- user-defined async destructors cover owned parameters, locals and results;
  move analysis is path-insensitive and generic drop impls are not covered;
- cancellation is cooperative at poll boundaries;
- a worker blocking on another task relies on the pool having at least two
  workers; `SAQ_WORKERS` is clamped to a minimum of two.

## 6. Incrementality

- The whole-module `check` query is keyed by source content, compiler
  fingerprint and schema.
- Inside a check, each function body is keyed by its body hash and stores the
  fingerprints of the world items it used. Unchanged bodies are loaded instead
  of checked.
- A signature/type/trait/effect change invalidates only bodies that recorded
  that item; unrelated bodies are reused.
- Canonical function values are additionally content-addressed for IR-level
  reuse and invalidation reports.
- IR-keyed codegen caching and LRU/byte quotas live in `saqima-query`.
- The LSP uses the same driver calls and returns `FunctionReuse` from
  `diagnostics_incremental`.
- Diagnostics are not cached inside reused bodies; only clean bodies are
  stored. Ownership is re-run over the reassembled program with relocated
  spans.

## 7. Testing

- Golden diagnostics for every error code.
- Positive/negative type tests.
- Trait coherence and overlap tests.
- Effect leakage tests.
- Borrow-checker corpus: use-after-free, double borrow, lifetime escape,
  move-out-of-borrow, drop order.
- Incremental tests: edit one function, assert the recomputed query set.
- Differential tests against a reference interpreter for the executable subset.

## 8. Milestones

| Step | Deliverable | Exit |
|---|---|---|
| C1 | name resolution | all names resolve or precise error |
| C2 | type checking | 5k-line subset type-checks |
| C3 | traits + generics | coherence, dictionary witnesses |
| C4 | effects | public signatures and leakage checks |
| C5 | MIR + borrowck | borrow corpus passes |
| C6 | incremental queries | edit → minimal recompute |

## 9. Status

- AST, parser and interface extraction: implemented.
- Name resolution: implemented for module-local names.
- Struct invariants: named-field structs may declare `invariant { expr }`
  clauses after their fields. The checker binds `self` to the struct type,
  requires a single `bool` expression with no statements/locals
  (`SAQ1028`/`SAQ1038`), and stores the typed invariants on `StructInfo`.
  Codegen evaluates them after construction and after direct assignments to the
  struct or its fields. For generic structs `self` is typed as
  `Generic(Name, Param...)` and the stored invariants are substituted with the
  construction's concrete type arguments before evaluation. Tuple structs are
  supported with generated field names `"0"`, `"1"`, ...; `Name(...)`
  constructs them and `.0` accesses fields.
- Contracts: `requires`/`ensures` expressions are checked in the function's
  parameter scope (`ensures` additionally binds `result` to the return type) and
  must be `bool` (`SAQ1038`). The clauses are carried on `TypedFunction`/IR so
  codegen can emit entry/return checks; they are not part of the borrow CFG or
  the `.smi` interface. Async contracts are checked too: `requires` is lowered
  into the first poll, `ensures` into async return/tail completion, and `await`
  inside a contract expression is rejected with `SAQ1028`. Body-less
  declarations with clauses are still rejected with `SAQ1028`.
- FFI callback signatures: `fn(...)` types are C-ABI-safe when all their
  parameter/return types are; any C ABI declaration/definition whose signature
  contains a callback must be `unsafe` (`SAQ1029`).
- C export ownership/safety contracts: `#[ownership(param = kind, ...,
  ret = kind)]` names a contract for every non-copy parameter and result;
  scalars and function pointers default to `copy`. `copy` is rejected for
  pointers, references and `String`; `borrow_shared` requires an immutable
  pointer/reference or string; `borrow_mut` requires a mutable pointer or
  reference; `transfer` requires an owning string or raw pointer. Exported
  unsafe or pointer-bearing functions also require a non-empty
  `#[safety("...")]` description. Unknown parameter names, duplicate entries,
  invalid kinds and contracts on non-C functions are `SAQ1029`. The typed
  contract is carried on `TypedFunction`, canonical IR and `FunctionAbi`, and
  generated C headers print the ownership/safety comment.
- Variadic C declarations must be `unsafe`, body-less and have at least one
  fixed parameter (`SAQ1029`); calls allow extra C-safe arguments and report
  non-C-safe varargs with `SAQ1029`. Variadic function values are rejected.
- Unsafe checking: calls to `unsafe fn`, FFI calls and raw-pointer dereferences
  require an enclosing `unsafe` block (`SAQ1036`); unsafe function bodies are
  implicitly unsafe, and `is_unsafe` is carried through interfaces and
  imported signatures.
- Type checking: implemented for primitives, structs, enums (unit/tuple/struct variants), methods on structs and enums, generic function values (expected `fn(...)` unification and turbofish), `?` error conversion via `into_error`, `catch` panic recovery, static
  traits, generics and the executable expression subset.
- Effects: declared/inferred sets with public enforcement, handler masking,
  runtime `handle` dispatch and stackful multi-shot continuations; aggregate
  answers, escaping continuations and a stable cross-version protocol are pending.
- Borrow checking: implemented as NLL liveness, move/maybe-moved and
  storage-lifetime analysis, including references and borrows hidden inside
  aggregates (iterator views), explicit lifetime parameters/annotations,
  declared lifetime bounds and higher-ranked function-pointer/where binders.
- Query database: persistent SQLite check memoization, per-function dependency hashing with skipped body checks, function-granular canonical value reuse, IR-keyed codegen caching and LRU/byte quotas; project-wide module/function dependency cache (P3); cross-package graph invalidation implemented; persistent package metadata cache, signing and vendoring implemented in `saqima-package`.
- Type system: static/dynamic traits, supertrait upcasting, associated types, GAT projection, `dyn Trait<Item = ...>` bindings, bounded GAT trait objects, generic impl dynamic-dispatch targets, and trait/effect coherence plus the orphan rule are implemented.
