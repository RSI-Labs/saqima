# 25 — Language Correctness Audit (2026-12-04)

This document records the language-level fixes made after the 2026-12-02
safety audit and the 2026-12-03 syntax review. It is deliberately
evidence-oriented: every fixed behavior below has a regression test, and every
remaining limitation is stated in terms of what the current compiler actually
accepts.

## 1. Scope

The audit covered the path that turns Saqima source into a native executable:

```text
lexer -> parser/AST -> formatter -> project loader -> type/effect/ownership
      -> canonical IR -> LLVM IR -> clang -> runtime
```

The goals were:

1. never silently reinterpret or widen source-level semantics;
2. make `check`, `fmt`, `build` and `run` agree on accepted programs;
3. remove safe-code paths to LLVM poison/undefined behavior;
4. make inferred effects independent of declaration order;
5. keep the formatter and interface hash stable across a formatting round trip.

## 2. Fixed defects

### 2.1 Restricted visibility no longer becomes `pub`

`pub(crate)`, `pub(super)` and other restricted visibility forms used to parse as
plain `pub`, widening an item across modules and changing the interface.

Current behavior: the parser rejects the unsupported form with
`restricted visibility `pub(...)` is not supported; use `pub` or private`.

Tests:

- `parser::rejects_restricted_visibility_instead_of_widening_it`
- `syntax_conformance::parser_rejects_invalid_syntax`

### 2.2 Enum discriminants fail closed

`enum E { A = 5, B }` used to parse, discard the discriminant, and silently use
declaration order as the runtime tag.

Current behavior: explicit discriminants are rejected until tag assignment is
implemented end to end (parser, type checker, ABI and codegen).

Tests:

- `parser::rejects_enum_discriminants_instead_of_dropping_them`
- `syntax_conformance::parser_rejects_invalid_syntax`

### 2.3 Import forms have explicit semantics

Before this audit:

- selective imports imported the entire module;
- aliases parsed but did not resolve;
- glob imports were silently rewritten without `*`.

Current behavior:

- `import module;` is the supported form;
- `import module as alias;` and `import module::*;` are parse errors;
- selective imports (`import module::{A, B};`) are rejected by both
  `saq check` (`SAQ1014`) and the project loader, so they cannot silently import
  more names than written.

Tests:

- `syntax_conformance::parser_rejects_invalid_syntax`
- `syntax_conformance::selective_item_imports_are_rejected_by_the_project_loader`

This is a fail-closed position, not full selective-import support. The feature is
tracked in section 5.

### 2.4 Quoted attribute arguments round-trip

String arguments were token-concatenated without quotes or spaces. Formatting
`#[safety("caller must keep the pointer valid")]` produced
`#[safety(caller must keep the pointer valid)]`, and a second parse collapsed the
words into `callermustkeepthepointervalid`, changing the interface hash.

Current behavior: string tokens retain their boundaries and escapes in
`Attribute::args`; the formatter emits them as strings; the FFI contract reader
decodes them back to the original text.

Tests:

- `parser::quoted_attribute_arguments_keep_their_string_boundaries`
- `formatter::quoted_attribute_arguments_keep_interface_hash`
- `syntax_conformance::parser_accepts_valid_modules`

### 2.5 Nested references parse, format and lower correctly

`&&T` was a single lexer token but not accepted in type position.
The formatter emitted `&&T` for nested references, which could not be parsed
again. In codegen, dereferencing a `&&T` loaded the pointee as a scalar instead
of loading the intermediate reference, producing invalid LLVM IR.

Current behavior:

- `&&T`, `& &T`, `&&value` and `& &value` parse;
- the formatter keeps a separating space when needed;
- a dereference loads the expression's declared result type, including nested
  references;
- native builds of nested-reference programs pass.

Tests:

- `syntax_conformance::parser_accepts_expression_grammar` (`&&value`)
- `formatter::nested_references_round_trip_without_creating_andand_tokens`
- `syntax_conformance::end_to_end_programs` (`nested-references`)

### 2.6 Nested tuple fields have a canonical spelling

`tuple.0.1` lexes the second selector as one float token (`0.1`). The parser used
to accept only `tuple.0 .1`, while the formatter emitted the unparseable
`tuple.0.1`.

Current behavior: a numeric field selector containing dots is split back into
individual tuple indices, so both `tuple.0.1` and `tuple.0 .1` parse and format
idempotently.

Tests:

- `parser::flattens_nested_tuple_field_selectors`
- `syntax_conformance::parser_accepts_expression_grammar`
- `formatter::nested_tuple_field_selectors_round_trip`
- `syntax_conformance::end_to_end_programs` (`nested-tuple-fields`)

### 2.7 Parenthesized and one-element tuple patterns are distinct

`(x)` was treated as a one-element tuple pattern, and the formatter emitted
`(x,)`; the parser then rejected that form after consuming the comma.

Current behavior:

- `(x)` is a parenthesized pattern and canonicalizes to `x`;
- `(x,)` is a one-element tuple pattern and round-trips;
- trailing commas are accepted in tuple and tuple-struct patterns.

Tests:

- `parser::parenthesized_single_pattern_is_grouping_not_a_tuple`
- `formatter::one_element_tuple_patterns_round_trip`
- `syntax_conformance::end_to_end_programs` (`one-element-tuple-pattern`)

### 2.8 Generic bound arguments survive formatting

`T: Container<i32>` was formatted as `T: Container`, silently removing a type
argument from the bound and changing the interface hash.

Current behavior: generic and where-clause bounds are rendered through the same
path formatter as ordinary type paths.

Test: `formatter::generic_bound_type_arguments_are_not_dropped`.

### 2.9 Unsupported modifiers fail instead of being ignored

The parser accepted `async struct`, `unsafe impl` and `async move` but discarded
the modifier. These forms now produce diagnostics instead of changing the
program's apparent meaning.

Tests: `syntax_conformance::parser_rejects_invalid_syntax`.

### 2.10 Lifetime-qualified `self`

`fn get<'a>(&'a self) -> &'a i32` now parses. The lifetime is attached to the
receiver reference and participates in normal lifetime checking.

Tests:

- `syntax_conformance::parser_accepts_valid_modules`
- `syntax_conformance::end_to_end_programs` (`lifetime-self-parameter`)

### 2.11 Inferred effects are order-independent

Body checking is source ordered. A private helper defined *after* its caller
could therefore hide its inferred effects. A public caller could then appear
pure even though it reached an effectful operation.

Current behavior: after body checking, the compiler computes a fixed point over
the resolved typed call graph, including methods. Effects are propagated
through calls, masked correctly by `handle`, and not inherited by spawned tasks.
Public functions are checked against the transitive summary.

Tests:

- `syntax_conformance::inferred_private_effects_are_visible_to_callers_defined_before_them`
- `syntax_conformance::inferred_private_method_effects_are_visible_to_public_callers`
- `syntax_conformance::handled_private_effects_do_not_leak_to_public_callers`

### 2.12 Float-to-integer casts trap instead of producing poison

LLVM `fptosi`/`fptoui` produce poison for NaN, infinities and out-of-range
values. Safe source code could reach those instructions directly.

Current behavior: every float-to-integer cast checks a half-open destination
range (`lower <= value < upper`) before lowering. Out-of-range values, NaN and
infinities exit with the deterministic trap message
`float-to-integer conversion is out of range`.

LLVM floating constants are emitted in hexadecimal form, so `f32` constants such
as `3.0e38` remain valid and exact instead of being rejected by LLVM's decimal
`float` parser.

Tests:

- `safety_conformance::float_to_int_overflow_traps`
- `safety_conformance::negative_float_to_unsigned_traps`
- `safety_conformance::nan_float_to_int_traps`
- `safety_conformance::float_to_int_boundary_values_are_defined`
- `safety_conformance::f32_to_u128_uses_a_valid_upper_bound_constant`

### 2.13 String equality does not move its operands

Content comparison was already implemented in codegen, but the borrow checker
treated both operands as values and moved owned strings. A program could compare
two strings but not use either one afterwards.

Current behavior: `==` and `!=` on `String`/`str` emit reads, not moves.

Tests:

- `safety_conformance::string_equality_compares_contents`
- `safety_conformance::string_equality_does_not_move_its_operands`

## 3. Existing safety invariants now covered by the suite

The audit also retained and exercised the earlier safety work:

| Invariant | Regression |
|---|---|
| `&&`/`||` short-circuit and do not evaluate the RHS early | `safety_conformance::short_circuit_*` |
| integer division/remainder and `INT_MIN / -1` trap | `safety_conformance::division_by_zero_traps` |
| oversized and negative shift counts trap | `safety_conformance::oversized_shift_traps` |
| array and slice indexing traps before `getelementptr inbounds` | `safety_conformance::*bounds*` |
| non-exhaustive integer/enum matches are rejected | `safety_conformance::non_exhaustive_*` |
| `Drop` types are not `Copy` | `safety_conformance::drop_types_are_not_copy` |
| raw pointer/allocation builtins require `unsafe` | `safety_conformance::raw_pointer_builtins_require_unsafe` |
| `?` runs drop/scope/process/effect cleanup | `safety_conformance::question_mark_runs_drop_glue` |
| match bindings and partial moves do not double-drop | `safety_conformance::*pattern*`, `*partial*` |
| async scopes and loop exits release owned values | `safety_conformance::async_*_drop` |

## 4. Test evidence

The targeted suites are:

```bash
cargo test -p saqima-parser --lib
cargo test -p saqima-format --lib
cargo test -p saqima-typeck --lib
cargo test -p saqima-driver --test syntax_conformance
cargo test -p saqima-driver --test safety_conformance
cargo test -p saqima-driver --test compiler_stress
```

The workspace gate is:

```bash
cargo test --workspace --no-fail-fast
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

`syntax_conformance` is table-driven and reports the number of cases it ran. Its
inventory guard fails if the suite shrinks below 100 named cases. The safety
suite includes native compile-and-run tests, not just parser/checker snapshots.

## 5. Remaining limitations

These are known and intentionally fail closed or remain explicit gaps:

1. **Selective imports** are rejected. The parser still understands the syntax
   for tooling compatibility, but checking and project loading require a
   whole-module import.
2. **`pub(crate)` / `pub(super)` / `pub(in ...)`** are rejected. Supported
   visibility is `pub` or private.
3. **Explicit enum discriminants** are rejected. Runtime tags are declaration
   order until a stable tag layout is designed.
4. **`break value`** is rejected. `break` is statement-only in the current
   loop lowering.
5. **`async move`** is rejected. There is no capture-mode distinction for async
   blocks yet.
6. **Owned `String`** is still a runtime pointer. Equality no longer moves it,
   and line-reading APIs return owned copies with explicit `free` methods, but
   the type system does not yet encode a full `String`/`&str` ownership split.
7. **Route-based multi-shot effects** still have the limitations listed in
   `21-language-subset.md`: no answer-type polymorphism, aggregate continuation
   values or escaping continuations.
8. **Dynamic-dispatch effects** are not used as call-graph edges by the
   transitive-effect pass. Statically resolved calls, methods and effect
   operations are covered.
9. **`break value`, labeled breaks, negative patterns and range patterns** are
   not in the executable subset.

## 6. Verification commands

For a quick compiler smoke test:

```bash
target/debug/saq check examples/hello.sqi
target/debug/saq run examples/features.sqi
target/debug/saq test examples/tests.sqi
```

For a targeted regression:

```bash
cargo test -p saqima-driver --test syntax_conformance -- --nocapture
cargo test -p saqima-driver --test safety_conformance -- --nocapture
```

The CLI and the in-process test suite share the same compiler and codegen
implementation; there is no separate “test-only” lowering path.
