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
- `pub(crate)` and finer visibility are a later extension;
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
- Effect inference is a fixed-point over the call graph for private functions.
- Public signatures are checked, not inferred.
- Handler checking is lexical: the handler's effect is removed inside its body.

## 4. Ownership and borrow checking

### MIR

Lower typed HIR to MIR with:

- basic blocks;
- explicit `Move`, `Borrow`, `BorrowMut`, `Copy`;
- `StorageLive` / `StorageDead`;
- `Drop` and `DropAndReplace`;
- calls, returns, switches;
- source spans on every statement.

### Borrow checker

1. Compute liveness and initialization.
2. Build the borrow graph: loans, activations, kills, uses.
3. Run a dataflow analysis for conflicting loans:
   - shared loans may coexist;
   - mutable loans are exclusive;
   - a loan may not outlive its owner.
4. Check moves: use-after-move, move-out-of-borrow, partial moves.
5. Check drop: no drop of a moved value; drop order is deterministic.
6. Check lifetimes: region constraints, NLL-style liveness, explicit lifetimes
   where required.

### Diagnostics

Each borrow error includes:

- the conflicting borrows with their spans;
- the owner and the use that violates the rule;
- a suggested fix (shorten the borrow, clone, restructure).

## 5. Async checking

- `async fn` returns an internal future type.
- `await` is only allowed in an async context.
- A future must be `Send` to move across threads (unless pinned to a
  single-thread executor).
- Cancellation safety: a type can opt out of cancellation at an await point.
- Async drop is rejected in v1; use an explicit `close()`.

## 6. Incrementality

- Each checker query is keyed by its inputs and memoized.
- `InterfaceHash` changes invalidate dependent type checks.
- Private body changes invalidate only the function's type/borrow/codegen
  queries.
- The LSP uses the same queries with cancellation and a lower durability.
- Diagnostics are cached per file and per query; an edit invalidates only the
  affected ranges where possible.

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
- Type checking: implemented for primitives, structs, enums, methods, static
  traits, generics and the executable expression subset.
- Effects: implemented as declared/inferred sets with public enforcement;
  runtime handlers are pending.
- Borrow checking: implemented as move checking plus block-scoped borrows;
  full NLL region inference is pending.
- Query database: pending (P3); the current checker runs per module.
