# Saqima Language Specification
## Version 0.1 — Architecture and Language Design Specification

**Status:** Draft / Proposed Normative Specification  
**Language:** Saqima  
**Specification Version:** 0.1.0  
**Primary Goals:** Stable ABI, high-performance compilation, parallel development, AI-native software engineering, deterministic builds and reusable binary artifacts.

---

# Part I. Language Overview

## 1. Language Philosophy

### 1.1 Purpose

Saqima is a statically typed, compiled, general-purpose systems programming language designed for:

1. High-performance native applications.
2. Operating systems, runtimes and infrastructure.
3. Distributed systems and networking.
4. Parallel and concurrent programming.
5. Scientific computing and engineering simulation.
6. GPU, NPU and accelerator programming.
7. Large-scale multi-agent software development.
8. Incremental compilation and global binary artifact sharing.

Saqima combines:

- C-like predictable execution and low-level control.
- Rust-like ownership and type safety.
- Go-like lightweight concurrency.
- Functional programming concepts such as immutable values, algebraic data types and higher-order functions.
- Modern effect systems.
- Native asynchronous programming.
- Generic programming with hybrid compilation.
- LLVM-based native optimization.

### 1.2 Fundamental Principles

The language MUST follow these principles:

**P1. Stable Module ABI**

Public module interfaces MUST be independent of private compiler implementation details.

**P2. Explicit Dependencies**

Modules MUST explicitly declare imports and exports. No implicit module dependencies.

**P3. Parallel Compilation**

Independent functions and modules SHOULD be compilable independently.

**P4. Immutable Interfaces**

A module's public interface MUST be represented by an immutable, content-addressed interface artifact.

**P5. Deterministic Builds**

Identical complete build inputs MUST produce equivalent build outputs, subject to explicitly declared nondeterministic operations.

**P6. Explicit Effects**

I/O, networking, filesystem access, unsafe operations and other side effects MUST be represented in the effect system.

**P7. Explicit Ownership**

Memory ownership and resource lifetimes MUST be well-defined.

**P8. Optimization Freedom**

The compiler MAY optimize, specialize, inline, eliminate or transform internal implementations without changing public ABI compatibility.

**P9. Artifact Reuse**

A compiled dependency SHOULD be reusable by multiple projects and Agents without recompilation.

**P10. Agent-Friendly Design**

Language syntax, diagnostics, module interfaces, build graphs and compiler APIs SHOULD be machine-readable and suitable for autonomous development agents.

---

## 2. Language Characteristics

| Property | Specification |
|---|---|
| Type system | Static, strong |
| Paradigm | Imperative + functional |
| Memory management | Ownership + borrowing + RAII |
| Garbage collection | Optional runtime-managed facilities |
| Generics | Hybrid |
| Async | Native async/await |
| Effects | Static effect system |
| Concurrency | Tasks, threads, processes |
| Interfaces | Traits / Interfaces |
| Classes | No class keyword |
| Data structures | Struct, Enum, Union |
| Functions | First-class |
| Closures | Native |
| ABI | Stable Module ABI |
| Compiler | LLVM-based backend |
| Intermediate representation | Canonical Saqima IR |
| Package system | Native package manager |
| Build system | Incremental dependency DAG |
| Artifact storage | Global CAS |
| Target platforms | Linux, macOS, Windows |
| Architectures | x86-64, ARM64 initially |

---

# Part II. Lexical Structure and Syntax

## 3. Source File Format

### 3.1 File Extensions

| Extension | Purpose |
|---|---|
| `.sqi` | Source code |
| `.smi` | Compiled module interface |
| `.smb` | Stable module binary |
| `.sir` | Canonical intermediate representation |
| `.smeta` | Type and generic metadata |
| `.spkg` | Package manifest |
| `.slock` | Dependency lockfile |
| `.sbuild` | Build configuration |
| `.smap` | Debug and source mapping information |

The exact binary container formats are specified separately in the Binary Format Specification.

### 3.2 Character Encoding

- UTF-8 MUST be supported.
- Identifiers SHOULD use ASCII for maximum portability.
- Unicode identifiers MAY be supported with normalization rules.
- Newlines MUST support LF.
- CRLF MUST be accepted.

### 3.3 Comments

```rust
// Single-line comment

/*
   Multi-line comment
*/

/// Documentation comment
```

Documentation comments MUST be extractable by tooling without requiring full code generation.

### 3.4 Whitespace

- Indentation is not semantically significant.
- One-space indentation is the recommended formatter default.
- Tabs and multiple spaces MUST NOT alter program semantics.
- Formatting MUST NOT change public interface hashes.

---

## 4. Basic Syntax

### 4.1 Variable Declaration

```rust
let x = 10;
let name: String = "Saqima";

var counter = 0;
counter += 1;
```

Rules:

- `let` declares an immutable binding.
- `var` declares a mutable binding.
- Type inference is permitted.
- Explicit type annotations are supported.
- Shadowing MUST be explicitly defined and SHOULD be permitted.

### 4.2 Constants

```rust
const MAX_SIZE: usize = 1024;

static GLOBAL_VERSION: String = "1.0";
```

`const` represents compile-time evaluable immutable values.

`static` represents a program-lifetime storage location.

Mutable global state MUST require an explicit unsafe or synchronization mechanism.

### 4.3 Primitive Types

| Category | Types |
|---|---|
| Boolean | `bool` |
| Signed integers | `i8`, `i16`, `i32`, `i64`, `i128` |
| Unsigned integers | `u8`, `u16`, `u32`, `u64`, `u128` |
| Pointer integers | `isize`, `usize` |
| Floating point | `f16`, `f32`, `f64`, `f128` |
| Character | `char` |
| String | `String`, `str` |
| Byte | `byte` |
| Unit | `()` |
| Never | `!` |

All fixed-width integers MUST have specified bit widths.

Integer overflow behavior MUST be defined. The recommended default is checked behavior in debug builds and explicitly selectable checked, wrapping or saturating arithmetic in release builds.

Floating-point operations follow the target's defined IEEE-754 capabilities.

### 4.4 Type Aliases

```rust
type UserId = u64;
type UserName = String;
```

Type aliases do not create new nominal types.

### 4.5 Newtypes

```rust
struct UserId(u64);
struct ProductId(u64);
```

Newtypes MUST preserve nominal type distinction.

---

# Part III. Type System

## 5. Struct

Saqima uses structs with methods instead of classes.

```rust
struct User {
 name: String,
 age: u32,
 active: bool,
}

impl User {
 fn new(name: String, age: u32) -> User {
  User {
   name,
   age,
   active: true,
  }
 }

 fn is_active(&self) -> bool {
  self.active
 }
}
```

Rules:

- Structs are nominal types.
- Methods are associated with types through `impl`.
- No implicit class inheritance.
- Composition is preferred over inheritance.
- Struct fields have explicit visibility.
- Private fields MUST NOT be exposed as stable public layout unless explicitly frozen.

### 5.1 Struct Layout

Three layout modes:

1. `opaque`: compiler-controlled layout, default for public types.
2. `frozen`: fixed public layout, ABI-sensitive.
3. `packed`: explicitly packed layout, target-specific constraints.

Example:

```rust
#[repr(frozen)]
pub struct Point {
 pub x: f64,
 pub y: f64,
}
```

Adding or removing fields from a frozen type is an ABI-breaking change.

---

## 6. Enum and Algebraic Data Types

```rust
enum Status {
 Pending,
 Running,
 Completed,
 Failed(String),
}
```

Enums MUST support:

- Unit variants.
- Tuple variants.
- Struct variants.
- Pattern matching.
- Exhaustiveness checking.

Example:

```rust
match status {
 Status::Pending => {},
 Status::Running => {},
 Status::Completed => {},
 Status::Failed(error) => {
  println(error);
 },
}
```

### 6.1 Result

```rust
enum Result<T, E> {
 Ok(T),
 Err(E),
}
```

### 6.2 Option

```rust
enum Option<T> {
 Some(T),
 None,
}
```

### 6.3 Error Propagation

```rust
fn read_config(path: String) -> Result<Config, IOError> {
 let content = read_file(path)?;
 parse_config(content)
}
```

The `?` operator MUST preserve the defined error conversion semantics and MUST NOT introduce implicit exceptions.

---

## 7. Traits and Interfaces

Saqima supports interface-based polymorphism through traits.

```rust
trait Display {
 fn display(&self) -> String;
}

struct User {
 name: String,
}

impl Display for User {
 fn display(&self) -> String {
  self.name.clone()
 }
}
```

Traits MUST support:

- Required methods.
- Default methods.
- Associated types.
- Associated constants.
- Generic constraints.
- Static dispatch.
- Dynamic dispatch through explicit trait objects.

### 7.1 Trait Objects

```rust
let value: dyn Display = User {
 name: "Alice",
};
```

The ABI representation of a trait object MUST use a stable data pointer and a versioned witness table or equivalent interface descriptor.

### 7.2 Trait Coherence

The compiler MUST reject conflicting implementations under the defined coherence rules.

The initial implementation SHOULD use orphan rules to prevent independently compiled packages from introducing conflicting implementations.

---

## 8. Generics

### 8.1 Generic Functions

```rust
fn identity<T>(value: T) -> T {
 value
}
```

### 8.2 Constraints

```rust
fn max<T: Comparable>(a: T, b: T) -> T {
 if a.compare(&b) > 0 { a } else { b }
}
```

Multiple constraints:

```rust
fn process<T: Display + Clone + Send>(value: T) {
 // ...
}
```

Where clauses:

```rust
fn transform<T, U>(value: T) -> U
where
 T: Serialize,
 U: Deserialize,
{
 // ...
}
```

### 8.3 Associated Types

```rust
trait Iterator {
 type Item;

 fn next(&mut self) -> Option<Self::Item>;
}
```

### 8.4 Generic Compilation Strategy

Saqima MUST implement hybrid generic compilation.

**Mode A: Monomorphization**

Used when:

- Concrete type arguments are known.
- Performance-sensitive specialization is beneficial.
- Generic code is locally available.
- The specialization is permitted by the build policy.

**Mode B: Dictionary Passing / Type Erasure**

Used when:

- Generic implementations must be shared.
- Generic type arguments are not statically known.
- Code size reduction is important.
- Cross-module compilation reuse is preferred.

**Mode C: Shape-Based Specialization**

MAY be used to share implementations for types with equivalent machine representations and calling conventions.

### 8.5 Generic Metadata

The generic ABI MUST define:

- Type descriptors.
- Type identity.
- Type size and alignment.
- Generic parameter metadata.
- Trait witness tables.
- Associated type metadata.
- Generic constraints.
- Specialization compatibility.
- Ownership and drop operations.

The public ABI MUST NOT expose compiler-private monomorphization symbols as required dependencies.

### 8.6 Specialization Cache

Specialized artifacts MUST be content-addressed by:

```text
Generic Definition Hash
+ Concrete Type Hashes
+ Witness Table Hashes
+ Target Triple
+ ABI Version
+ Codegen Compatibility
+ Optimization Profile
```

A global build coordinator SHOULD deduplicate identical specialization tasks.

---

# Part IV. Functions and Closures

## 9. Functions

```rust
fn add(a: i32, b: i32) -> i32 {
 a + b
}
```

Functions MUST support:

- Named parameters.
- Explicit return types.
- Type inference for local expressions.
- Generic parameters.
- Effect annotations.
- Contracts.
- Overloading only under unambiguous resolution rules.

### 9.1 Function Visibility

```rust
pub fn public_function() {}

fn private_function() {}
```

`pub` exposes a symbol through the module interface.

### 9.2 Function Types

```rust
type BinaryOperation = fn(i32, i32) -> i32;
```

Function types MUST distinguish relevant calling conventions and effect signatures.

### 9.3 Closures

```rust
let multiplier = 10;

let multiply = |x: i32| {
 x * multiplier
};
```

Closures MAY capture:

- Immutable references.
- Mutable references.
- Owned values.

Capture modes MUST be explicit in the compiler's semantic model, even when inferred by the frontend.

Closures exposed across stable module boundaries MUST use a stable closure environment representation and explicit lifecycle operations. Compiler-generated closure layouts MUST NOT be treated as public ABI.

---

# Part V. Ownership and Memory Model

## 10. Ownership

Saqima uses ownership as its default resource management model.

Each owned resource has one logical owner unless shared ownership is explicitly selected.

### 10.1 Move Semantics

```rust
let a = String::from("hello");
let b = a;

// a is no longer usable
```

### 10.2 Borrowing

```rust
fn print_value(value: &String) {}

fn modify_value(value: &mut String) {}
```

Rules:

- Multiple immutable borrows MAY coexist.
- Mutable borrowing MUST be exclusive under safe code.
- References MUST NOT outlive their owners.
- Aliasing and mutation MUST follow the defined borrow rules.

### 10.3 Lifetimes

```rust
fn first<'a>(a: &'a String, b: &'a String) -> &'a String {
 a
}
```

Lifetime parameters MAY be inferred where unambiguous.

Lifetimes are compile-time constraints and MUST NOT require runtime overhead by default.

### 10.4 Smart Pointers

Standard library types:

```rust
Box<T>
Rc<T>
Arc<T>
Weak<T>
Cell<T>
Mutex<T>
RwLock<T>
```

The exact thread-safety and atomicity contracts MUST be specified per type.

### 10.5 Memory Allocation

The language MUST provide:

- Default allocator.
- Custom allocator interfaces.
- Stack allocation.
- Heap allocation.
- Arena allocation.
- Explicit deallocation for low-level contexts.
- RAII destruction.

Allocation behavior MUST be observable or controllable in performance-sensitive code.

### 10.6 Destructors

```rust
impl Drop for Resource {
 fn drop(&mut self) {
  // release resource
 }
}
```

Destruction order MUST be deterministic within a defined ownership scope.

### 10.7 Unsafe

```rust
unsafe {
 // raw pointer operations
}
```

Unsafe code MUST be explicitly marked.

The compiler MUST distinguish safe and unsafe interfaces in module metadata.

---

# Part VI. Effect System

## 11. Effect Definitions

Effects represent computational capabilities and observable side effects.

Example:

```rust
effect FileSystem {
 fn read(path: String) -> Result<Bytes, IOError>;
 fn write(path: String, data: Bytes) -> Result<(), IOError>;
}

effect Network {
 fn request(url: String) -> Result<Response, NetworkError>;
}

effect Clock {
 fn now() -> Timestamp;
}
```

### 11.1 Effect Annotations

```rust
fn load_data() -> Result<Data>
 !{FileSystem, Network} {
 // ...
}
```

Pure function:

```rust
fn calculate(x: f64, y: f64) -> f64
 !{} {
 x * y
}
```

### 11.2 Effect Inference

The compiler SHOULD infer effect requirements for private functions.

Public functions SHOULD declare explicit effect signatures.

An effect signature MUST be part of the public module interface hash.

### 11.3 Effect Propagation

Calling a function with effects requires the caller to:

- Declare the effects.
- Handle the effects.
- Forward the effects to an enclosing handler.

Undeclared effects MUST produce compile-time errors.

### 11.4 Effect Handlers

```rust
handle load_data() {
 FileSystem.read(path) => {
  // custom implementation
 }

 Network.request(url) => {
  // custom implementation
 }
}
```

Handlers MUST have well-defined scope and lifetime.

### 11.5 Effect ABI

The stable ABI MUST represent runtime effects through explicit handler contexts or versioned service interfaces.

Conceptually:

```text
EffectContext
 ├── Effect ID
 ├── Handler Context
 ├── Handler Interface
 └── Capability Metadata
```

Effect IDs MUST be stable within their declared namespace and versioning policy.

The ABI MUST define:

- Handler lookup.
- Handler invocation.
- Error propagation.
- Cancellation.
- Handler lifetime.
- Reentrancy.
- Continuation behavior.
- Thread-safety requirements.

### 11.6 Algebraic Effects

The language SHOULD support resumable algebraic effects in addition to ordinary capability effects.

Continuation capture and resume semantics MUST be specified separately from the simple handler table mechanism.

Cross-module continuation transfer MUST use an explicitly versioned runtime protocol.

---

# Part VII. Async and Concurrency

## 12. Async/Await

### 12.1 Basic Syntax

```rust
async fn fetch_data(url: String) -> Result<Data> {
 let response = await http_get(url);
 parse(response)
}
```

### 12.2 Async Functions

An async function MUST have a distinct semantic function type from an ordinary synchronous function.

The compiler MAY lower async functions into:

- State machines.
- Coroutines.
- Continuations.
- Other equivalent execution representations.

The generated representation is module-private.

### 12.3 Await

`await` suspends the current asynchronous task until the awaited operation reaches a completion state.

Await MUST NOT implicitly block the underlying operating-system thread.

### 12.4 Async ABI

The public ABI MUST NOT expose compiler-generated Future layouts.

It MUST expose a stable operation interface.

Conceptual representation:

```text
AsyncOperation
 ├── Context
 ├── Poll
 ├── Cancel
 ├── Destroy
 ├── Result Descriptor
 └── Runtime Compatibility
```

The exact poll protocol MUST define:

- Pending.
- Ready.
- Failed.
- Cancelled.
- Waker registration.
- Repeated polling.
- Completion ownership.
- Destruction behavior.

### 12.5 Async Cancellation

Cancellation MUST be cooperative unless an explicitly different execution model is selected.

The runtime MUST define whether cancellation is:

- Requested.
- Acknowledged.
- Completed.

Destructors MUST execute according to the language's cancellation safety rules.

### 12.6 Executors

The runtime SHOULD support:

- Single-thread executor.
- Multi-thread executor.
- Work-stealing executor.
- Embedded executor.
- Custom executor.

The executor implementation MUST be replaceable without changing the module's public ABI.

### 12.7 Threads

```rust
let thread = Thread::spawn(|| {
 compute();
});
```

Threads MUST provide explicit join and failure propagation semantics.

### 12.8 Tasks

```rust
let task = spawn(async {
 process_data().await
});

let result = task.await;
```

Task spawning MUST declare or infer the necessary concurrency and runtime effects.

### 12.9 Channels

Standard concurrency primitives:

```rust
Channel<T>
Sender<T>
Receiver<T>
Mutex<T>
RwLock<T>
Atomic<T>
Semaphore
Barrier
```

### 12.10 Processes

Saqima SHOULD support native process creation, communication and lifecycle management through explicit operating-system effects.

---

# Part VIII. Control Flow

## 13. Control Structures

The language MUST support:

```rust
if condition {
} else {
}

loop {
}

while condition {
}

for item in collection {
}

match value {
}
```

### 13.1 Pattern Matching

Pattern matching MUST support:

- Literal patterns.
- Enum patterns.
- Struct patterns.
- Tuple patterns.
- Range patterns.
- Guards.
- Destructuring.

### 13.2 Iterators

```rust
for item in collection.iter() {
 process(item);
}
```

Iterator abstractions SHOULD be zero-cost when statically dispatched.

### 13.3 Defer

```rust
defer {
 cleanup();
}
```

`defer` MUST have precisely defined execution ordering relative to destructors, error returns, exceptions if any, and task cancellation.

---

# Part IX. Modules and Packages

## 14. Module System

Explicit module declarations are mandatory.

Example:

```rust
module math.vector;

import std.math;

pub struct Vector {
 pub x: f64,
 pub y: f64,
}

pub fn magnitude(v: &Vector) -> f64 {
 sqrt(v.x * v.x + v.y * v.y)
}
```

### 14.1 Import Types

```rust
import package.module;
import package.module::{Type, function};
import type package.module::Interface;
```

The compiler MUST distinguish type dependencies from implementation dependencies.

### 14.2 Exports

```rust
pub struct PublicType {}

pub fn public_api() {}
```

Private declarations MUST NOT leak into public interface metadata.

### 14.3 Dependency Rules

- No implicit imports.
- No implicit module discovery at compilation time.
- No circular initialization dependencies.
- Public interface dependencies MUST be explicitly represented.
- Implementation-only dependencies SHOULD NOT force dependent module recompilation.

### 14.4 Compilation Units

The default compilation unit SHOULD be a function or a small group of tightly coupled functions.

Independent functions SHOULD be compiled in parallel.

### 14.5 Module Interface

Every compiled module MUST produce a `.smi` interface artifact.

The interface MUST contain:

- Module identity.
- Public types.
- Public functions.
- Function signatures.
- Generic definitions and constraints.
- Effect signatures.
- Trait implementations.
- ABI metadata.
- Visibility information.
- Required runtime capabilities.
- Dependency interface hashes.

Private implementation details MUST be excluded unless required for debugging or specialization.

### 14.6 Interface Immutability

A published interface artifact is immutable.

Any interface modification MUST produce a new content hash.

---

## 15. Package Manager

### 15.1 Package Manifest

Example `saqima.toml`:

```toml
[package]
name = "example"
version = "1.0.0"
edition = "1"

[dependencies]
math = "1.2.0"
network = "2.0.0"

[build]
optimization = "release"
target = "native"

[abi]
minimum = "1.0"
```

### 15.2 Dependency Resolution

The package manager MUST support:

- Semantic versioning.
- Exact versions.
- Version ranges.
- Git dependencies.
- Registry dependencies.
- Local path dependencies.
- Binary-only dependencies.
- Source dependencies.

### 15.3 Lockfile

The lockfile MUST contain exact dependency versions and immutable content identities.

It MUST be sufficient to reproduce dependency resolution without querying mutable package metadata.

### 15.4 Binary Dependencies

A package SHOULD distribute precompiled artifacts.

The package manager MUST distinguish:

- Source packages.
- Interface packages.
- Binary packages.
- Hybrid packages.

A binary dependency MUST provide enough interface and ABI metadata for downstream compilation and linking.

---

# Part X. Stable Module ABI

## 16. ABI Design Goals

The Saqima ABI is a language-independent binary interoperability contract.

It MUST provide:

1. Stable function calling conventions.
2. Stable primitive representations.
3. Defined aggregate representations.
4. Defined ownership transfer.
5. Defined error propagation.
6. Stable generic boundary representations.
7. Stable async operation handles.
8. Stable effect interfaces.
9. Runtime compatibility negotiation.
10. Explicit ABI versioning.

The ABI MUST NOT expose:

- Compiler-private type layouts.
- Compiler-generated async state machine layouts.
- Private generic specialization layouts.
- Private closure layouts.
- Unspecified internal trait representations.

## 17. ABI Layers

Saqima defines four independent compatibility layers.

| Layer | Responsibility |
|---|---|
| Language Interface | Source-level types and signatures |
| Module ABI | Calling conventions and binary data exchange |
| Runtime ABI | Memory, tasks, effects, errors and scheduler |
| Platform ABI | OS and processor interoperability |

A module MAY be compatible at one layer and incompatible at another.

## 18. Primitive ABI

The ABI MUST define:

- Integer width.
- Integer signedness.
- Floating-point representation.
- Boolean representation.
- Pointer width.
- Alignment.
- Endianness.
- Calling convention.

Target-specific properties MUST be recorded in the artifact manifest.

## 19. Struct ABI

Default public structs use resilient layout.

Opaque structs MUST be manipulated through exported functions or references.

Frozen structs MUST specify:

- Field order.
- Field offsets.
- Alignment.
- Total size.
- Padding.
- Endianness requirements.

## 20. Function ABI

A public function ABI descriptor MUST include:

```text
FunctionDescriptor
 ├── Symbol ID
 ├── ABI Version
 ├── Calling Convention
 ├── Parameter Descriptors
 ├── Return Descriptor
 ├── Ownership Contract
 ├── Error Contract
 ├── Effect Contract
 └── Runtime Requirements
```

Calling conventions MUST be independent of source-level syntax.

The ABI SHOULD provide a canonical lowering for complex values into pointers, descriptors and explicitly owned result storage.

## 21. Memory ABI

The runtime MUST define:

- Allocation.
- Deallocation.
- Reallocation.
- Ownership transfer.
- Borrowed references.
- Shared references.
- Destruction.
- Cross-module allocator compatibility.

A module MUST NOT free memory allocated by another module unless the allocation contract explicitly permits it.

The default SHOULD be allocate-and-destroy through the originating module's exported lifecycle functions.

## 22. Error ABI

Errors MUST have a stable representation.

The initial ABI SHOULD use explicit status codes and result storage.

It MUST NOT require a compiler-specific exception unwinder across module boundaries.

Exception interoperability MAY be introduced later through a separate versioned ABI extension.

## 23. Generic ABI

Generic functions crossing module boundaries MUST use one of:

- Concrete specialized entry points.
- Stable generic dictionary passing.
- Stable erased type descriptors.

The selected strategy MUST be encoded in module metadata.

A compiler MAY introduce optimized internal entry points while preserving the canonical public entry point.

## 24. Async ABI

Async functions crossing module boundaries MUST return or initialize a stable async operation handle.

The handle MUST have explicit poll, cancel and destroy semantics.

The state machine itself MUST remain private.

## 25. Effect ABI

Effectful functions MUST declare required runtime capabilities in their interface.

Effect handlers MUST be supplied through explicit contexts or stable runtime service interfaces.

Effect metadata MUST be versioned independently from internal compiler representations.

## 26. ABI Compatibility

The ABI MUST distinguish:

- Backward compatibility.
- Forward compatibility.
- Source compatibility.
- Binary compatibility.
- Runtime compatibility.

The module loader MUST reject incompatible artifacts before execution.

Compatibility MUST be based on structured metadata rather than compiler version strings alone.

---

# Part XI. Compiler Architecture

## 27. Compiler Pipeline

Saqima Compiler consists of:

```text
Source
  |
  v
Lexer
  |
  v
Parser
  |
  v
AST
  |
  v
Name Resolution
  |
  v
Type Checking
  |
  v
Effect Checking
  |
  v
Ownership / Borrow Checking
  |
  v
Canonical Saqima IR
  |
  +------------------+
  |                  |
  v                  v
Generic Lowering   Async Lowering
  |                  |
  +---------+--------+
            |
            v
      ABI Lowering
            |
            v
      Target IR
            |
            v
       LLVM Backend
            |
            v
       Object Files
            |
            v
       Linker
            |
            v
       Executable / Module
```

### 27.1 Frontend

The frontend MUST support independent parsing and semantic analysis of modules when dependencies are available.

### 27.2 Type Checker

The type checker MUST provide deterministic results for identical inputs.

### 27.3 Effect Checker

The effect checker MUST produce explicit effect requirements and propagation metadata.

### 27.4 Ownership Checker

Ownership checking MUST be separable from machine code generation.

### 27.5 Canonical IR

Canonical IR MUST have a versioned specification.

It SHOULD represent:

- Types.
- Functions.
- Generic parameters.
- Effect signatures.
- Ownership operations.
- Async operations.
- Contracts.
- Calls.
- Control flow.
- Memory operations.

Compiler-private optimization IR MUST NOT be confused with canonical IR.

### 27.6 LLVM Backend

LLVM is the initial native code generation backend.

The language semantics MUST NOT depend on LLVM-specific undefined behavior or unstable implementation details.

A future alternative backend SHOULD be possible.

---

## 28. Incremental Compilation

Saqima MUST support dependency-aware incremental compilation.

Compilation units SHOULD be independently cacheable.

The compiler MUST distinguish:

- Source hash.
- Public interface hash.
- Semantic action hash.
- Generic specialization hash.
- Code generation hash.
- Final artifact hash.

A private function implementation change SHOULD NOT invalidate downstream modules if the public interface and all relevant dependency contracts remain compatible.

A public signature change MUST invalidate dependent semantic compilation actions.

---

# Part XII. Global Artifact System

## 29. Global Manager

Saqima defines a Global Manager responsible for:

- Package metadata.
- Source artifacts.
- Interface artifacts.
- Compiled binary artifacts.
- Generic specialization artifacts.
- Build actions.
- Dependency references.
- Cache management.
- Garbage collection.

The Global Manager MUST support:

1. Local deployment.
2. Remote deployment.
3. Docker deployment.
4. Multiple clients.
5. Concurrent Agents.
6. Content-addressed storage.

## 30. Content Addressable Storage

All immutable artifacts MUST be content-addressed.

Conceptual structure:

```text
Artifact
 ├── Content Hash
 ├── Artifact Type
 ├── Artifact Version
 ├── Target
 ├── ABI Version
 ├── Interface Hash
 ├── Build Input Hash
 └── Dependencies
```

Artifact identity MUST include all semantically relevant build inputs.

## 31. Global Artifact Database

The system MUST maintain relationships:

```text
Repository
  └── Package
       └── Module
            ├── Interface
            ├── Build Actions
            └── Artifacts
```

It MUST support reverse dependency lookup.

## 32. Build Coordinator

The Build Coordinator MUST:

- Build dependency DAGs.
- Identify independent compilation tasks.
- Deduplicate identical tasks.
- Schedule compilation.
- Distribute work.
- Track task status.
- Handle retries.
- Validate artifact outputs.
- Publish immutable artifacts.

Multiple Agents requesting the same artifact SHOULD share one build task.

## 33. Agent Parallelism

The system MUST support at least the architectural target of 100 concurrent Agents, with a design path toward 1000.

Agent workspaces MUST be isolated.

Shared artifacts MUST be immutable.

Build outputs MUST be published atomically.

An Agent MUST NOT overwrite another Agent's artifact.

## 34. Global Cache Garbage Collection

The GC MUST use a cost-aware hybrid policy.

It MUST support:

- Reference counting or equivalent reference tracking.
- Mark-and-sweep reconciliation.
- Pinning.
- Trash state.
- Grace periods.
- Cost-aware eviction.
- Local and remote storage policies.

Source of truth is hybrid:

- Clients report references and lifecycle changes.
- Servers periodically scan and reconcile.
- Server-side reconciliation MUST be authoritative for final consistency.

GC MUST NOT delete artifacts reachable from valid pinned roots.

---

# Part XIII. Standard Library

## 35. Standard Library Organization

The standard library SHOULD be divided into independently compiled modules.
The implemented v1 boundary, module taxonomy, CLI framework and protocol
layering are specified in [`docs/26-standard-library-design.md`](../docs/26-standard-library-design.md).

Proposed structure:

```text
std
 ├── core
 │    ├── types
 │    ├── memory
 │    ├── ownership
 │    ├── result
 │    └── option
 │
 ├── collections
 │    ├── vector
 │    ├── hashmap
 │    ├── set
 │    └── queue
 │
 ├── strings
 ├── math
 ├── io
 ├── filesystem
 ├── network
 ├── async
 ├── concurrency
 ├── process
 ├── time
 ├── sync
 ├── crypto
 ├── serialization
 ├── compression
 ├── reflection
 ├── testing
 └── platform
```

The core library MUST avoid unnecessary dependencies.

High-level modules SHOULD declare their effects explicitly.

---

# Part XIV. Contracts, Verification and Safety

## 36. Contracts

Saqima SHOULD support design-by-contract.

```rust
fn divide(a: f64, b: f64) -> f64
 requires b != 0.0
 ensures result * b == a
{
 a / b
}
```

Contracts MAY be evaluated at compile time, runtime or through formal verification.

### 36.1 Invariants

Struct invariants SHOULD be supported.

### 36.2 Assertions

```rust
assert(value >= 0);
debug_assert(index < size);
```

### 36.3 Static Verification

The language SHOULD provide machine-readable proof obligations.

Compiler diagnostics and proof results SHOULD be exportable in a standard format.

## 37. Capability Security

Sensitive runtime operations MUST require explicit capabilities.

Examples:

- Filesystem access.
- Network access.
- Process execution.
- Environment access.
- Device access.
- Unsafe memory access.

A module MUST NOT silently acquire capabilities merely because another module has them.

---

# Part XV. Foreign Function Interface

## 38. C ABI

Saqima MUST provide a C interoperability layer.

```rust
#[ffi(C)]
pub extern "C" fn add(a: i32, b: i32) -> i32 {
 a + b
}
```

Only explicitly supported ABI-safe types MAY cross a C boundary.

Complex Saqima values MUST use opaque handles or explicit conversion functions.

## 39. Foreign Libraries

The compiler and package manager SHOULD support:

- C headers.
- Shared libraries.
- Static libraries.
- System frameworks.
- Platform SDKs.

Foreign functions MUST have explicit safety and ownership contracts.

## 40. Plugin ABI

Saqima SHOULD define a stable plugin ABI for runtime-loadable modules.

Plugins MUST expose a versioned descriptor and capability requirements.

---

# Part XVI. Toolchain

## 41. Required Tools

The initial distribution SHOULD include:

| Tool | Purpose |
|---|---|
| `saq` | Main CLI |
| `saqc` | Compiler |
| `saqp` | Package manager |
| `saql` | Linker interface |
| `saqm` | Global Manager client |
| `saqb` | Build coordinator client |
| `saqfmt` | Formatter |
| `saqlint` | Static analysis |
| `saqtest` | Test runner |
| `saqdoc` | Documentation |
| `saqdbg` | Debugging interface |

The tools MAY initially be distributed as one executable with subcommands.

## 42. Compiler Commands

```bash
saq build
saq check
saq run
saq test
saq clean
saq fmt
saq lint
saq doc
saq package
saq cache
saq artifact
saq manager
```

## 43. Compiler API

The compiler SHOULD expose a machine-readable API.

Required capabilities:

- Parse source.
- Resolve modules.
- Inspect types.
- Inspect effects.
- Generate interfaces.
- Generate IR.
- Compile functions.
- Query dependencies.
- Query diagnostics.
- Inspect ABI.
- Generate artifacts.

The API MUST NOT require parsing human-readable compiler output to obtain structured build information.

---

# Part XVII. Diagnostics and Developer Experience

## 44. Diagnostics

Every diagnostic MUST include:

- Stable diagnostic code.
- Severity.
- File location.
- Source range.
- Message.
- Related locations.
- Suggested correction when available.

JSON diagnostics MUST be supported.

## 45. Language Server

The language server SHOULD provide:

- Completion.
- Navigation.
- Type information.
- Effect information.
- Diagnostics.
- Refactoring.
- Interface inspection.
- Dependency graph inspection.

## 46. AI Agent Interface

Saqima SHOULD provide structured interfaces for autonomous coding agents.

These interfaces SHOULD include:

- Module graph.
- Function graph.
- Type graph.
- Effect graph.
- ABI graph.
- Build graph.
- Artifact availability.
- Compiler diagnostics.
- Contract violations.
- Test results.

Agents SHOULD be able to request a single module or function build without triggering unnecessary repository-wide compilation.

---

# Part XVIII. Platform and Runtime

## 47. Runtime Architecture

Saqima Runtime SHOULD be modular.

```text
Saqima Runtime
 ├── Core Runtime
 ├── Memory Runtime
 ├── Task Runtime
 ├── Async Runtime
 ├── Effect Runtime
 ├── IO Runtime
 ├── Thread Runtime
 ├── Process Runtime
 └── Platform Runtime
```

A program MUST NOT be required to link unused optional runtime components unless required by its dependency graph.

## 48. Target Platforms

Initial targets:

- Linux x86-64.
- Linux ARM64.
- macOS ARM64.
- macOS x86-64.
- Windows x86-64.
- Windows ARM64.

Target-specific ABI differences MUST be recorded in artifact metadata.

## 49. Runtime Independence

The language specification MUST define semantic behavior independently of a particular runtime implementation.

Multiple compatible runtime implementations SHOULD be possible.

---

# Part XIX. Compatibility and Versioning

## 50. Versioning

Saqima uses semantic versioning for packages and independent versioning for ABI and compiler interfaces.

The following versions MUST remain distinct:

1. Language Edition.
2. Module ABI Version.
3. Runtime ABI Version.
4. Module Interface Format Version.
5. Canonical IR Version.
6. Artifact Container Version.
7. Compiler Version.
8. Standard Library Version.

## 51. Compatibility Manifest

Each artifact MUST include a compatibility manifest.

Conceptually:

```text
ArtifactManifest
 ├── Language Edition
 ├── Module ABI Version
 ├── Runtime ABI Requirements
 ├── Target Triple
 ├── CPU Features
 ├── Interface Format Version
 ├── Canonical IR Version
 ├── Compiler Compatibility
 ├── Dependency ABI Hashes
 ├── Build Input Hash
 └── Artifact Content Hash
```

Compiler upgrades MUST NOT automatically invalidate compatible binary artifacts.

## 52. Breaking Changes

Breaking changes MUST be identified explicitly.

The toolchain SHOULD provide ABI comparison tooling.

The package manager MUST reject incompatible dependencies unless the user explicitly selects an allowed compatibility or migration path.

---

# Part XX. Testing and Conformance

## 53. Conformance Tests

A conforming Saqima implementation MUST pass tests for:

- Lexical analysis.
- Parsing.
- Type checking.
- Generic checking.
- Trait resolution.
- Effect checking.
- Ownership checking.
- Async semantics.
- Memory semantics.
- ABI layout.
- ABI calling conventions.
- Runtime compatibility.
- Module linking.
- Incremental compilation.
- Deterministic artifact generation.
- Package resolution.

## 54. ABI Conformance

ABI conformance MUST be tested across:

- Different compiler versions.
- Different runtime versions.
- Independent module builds.
- Different compilation optimization levels.
- Different Agent workspaces.

Public ABI tests MUST verify binary interoperability, not merely source-level compilation.

## 55. Performance Benchmarks

The project SHOULD maintain benchmarks for:

- Compile time.
- Incremental compile time.
- Peak memory usage.
- Binary size.
- Runtime throughput.
- Startup latency.
- Allocation overhead.
- Async scheduling overhead.
- Generic specialization overhead.
- Artifact download time.
- Build coordinator throughput.
- 100-Agent and 1000-Agent build scenarios.

---

# Part XXI. Reference Project

## 56. Example Program

```rust
module example.main;

import std.network;
import std.async;
import std.result;

effect Network {
 fn get(url: String) -> Result<Response, NetworkError>;
}

struct User {
 id: u64,
 name: String,
}

trait Repository<T> {
 async fn load(id: u64) -> Result<T, RepositoryError>;
}

struct UserRepository {}

impl Repository<User> for UserRepository {
 async fn load(id: u64) -> Result<User, RepositoryError> {
  let response = await Network.get(
   "https://example.com/users"
  )?;

  decode<User>(response)
 }
}

async fn main() -> Result<(), ApplicationError>
 !{Network} {
 let repository = UserRepository {};

 let user = await repository.load(1)?;

 println(user.name);

 Ok(())
}
```

This example combines:

- Explicit modules.
- Generic interfaces.
- Async methods.
- Effects.
- Error propagation.
- Ownership.
- Structured types.

The exact grammar and type-checking rules MUST make every construct above unambiguous.

---

# Part XXII. Implementation Roadmap

## 57. Development Phases

### Phase 1 — Language Foundation

- Lexer.
- Parser.
- AST.
- Primitive types.
- Structs.
- Enums.
- Functions.
- Modules.
- Imports and exports.
- Basic type checking.

### Phase 2 — Type and Memory System

- Traits.
- Generics.
- Ownership.
- Borrow checker.
- Lifetimes.
- RAII.
- Result and Option.

### Phase 3 — Compiler and ABI

- Canonical IR.
- ABI lowering.
- Stable primitive ABI.
- Resilient struct ABI.
- Function ABI.
- C interoperability.
- LLVM backend.
- Object generation.
- Linker integration.

### Phase 4 — Advanced Language Features

- Async/Await.
- Coroutine lowering.
- Effect definitions.
- Effect checking.
- Runtime effect handlers.
- Generic dictionary passing.
- Monomorphization.
- Trait objects.

### Phase 5 — Package and Artifact Infrastructure

- Package manager.
- Lockfiles.
- Module interface artifacts.
- Content-addressed storage.
- Local Global Manager.
- Remote Global Manager.
- Artifact registry.
- Dependency graph.
- Build coordinator.

### Phase 6 — Parallel Build Infrastructure

- Function-level compilation.
- Task DAG.
- Build deduplication.
- Concurrent Agents.
- Remote execution.
- Incremental invalidation.
- Cache management.
- Garbage collection.

### Phase 7 — Production Language

- Standard library.
- Debugger.
- LSP.
- Formatter.
- Linter.
- Testing.
- Documentation.
- FFI.
- Platform support.
- ABI conformance suite.

---

# Part XXIII. Normative Design Decisions and Deferred Decisions

## 58. Fixed Decisions for Version 0.1

| Decision | Selected design |
|---|---|
| Language model | Strong static typing |
| Object model | Struct + Methods, no classes |
| Module ABI | Stable |
| Generic compilation | Hybrid |
| Async | Native async/await |
| Effects | Static checking + runtime handlers |
| Memory | Ownership + borrowing |
| Compiler | LLVM backend |
| Module interface | Immutable `.smi` |
| Artifact storage | Content-addressed |
| Global Manager | Local + Remote |
| Source of truth | Client reports + server reconciliation |
| GC | Cost-aware hybrid |
| Build scheduling | Dependency DAG |
| Agent architecture | Shared immutable artifacts |
| Platform ABI | Explicit target-specific contracts |

## 59. Decisions Requiring Further Formalization

The following are not considered fully specified merely by this document.

They require independent normative specifications:

1. Complete EBNF grammar.
2. Formal type inference algorithm.
3. Trait coherence and specialization rules.
4. Complete ownership and borrow-checking algorithm.
5. Generic metadata binary layout.
6. Exact calling conventions for every ABI-safe type.
7. Async poll/waker protocol.
8. Cancellation and destruction semantics.
9. Algebraic effect continuation semantics.
10. Cross-module memory ownership.
11. Canonical IR serialization.
12. Binary artifact container format.
13. Interface hashing algorithm.
14. Compiler compatibility algorithm.
15. Runtime compatibility negotiation.
16. Deterministic build guarantees.
17. Linker symbol resolution.
18. Dynamic library loading.
19. Foreign exception interoperability.
20. Formal concurrency memory model.

---

# Appendix A. Specification Hierarchy

The Saqima specification SHOULD be maintained as separate normative documents:

```text
Saqima Specification
│
├── 00-overview.md
│
├── 01-language-core.md
├── 02-lexical-grammar.md
├── 03-type-system.md
├── 04-generics-and-traits.md
├── 05-ownership-and-memory.md
├── 06-effects.md
├── 07-async-and-concurrency.md
│
├── 08-module-system.md
├── 09-module-interface-format.md
├── 10-stable-module-abi.md
├── 11-runtime-abi.md
├── 12-ffi.md
│
├── 13-canonical-ir.md
├── 14-compiler.md
├── 15-linker.md
│
├── 16-package-manager.md
├── 17-artifact-format.md
├── 18-global-manager.md
├── 19-build-coordinator.md
├── 20-garbage-collection.md
│
├── 21-standard-library.md
├── 22-platform-runtime.md
├── 23-security-and-capabilities.md
├── 24-contracts-and-verification.md
│
├── 25-toolchain.md
├── 26-agent-interface.md
├── 27-diagnostics.md
├── 28-conformance-tests.md
│
└── 29-compatibility-and-versioning.md
```

Each specification MUST have:

- A unique specification identifier.
- A version.
- A status.
- Normative terminology.
- Formal rules.
- Examples.
- Compatibility requirements.
- Conformance tests.
- Explicit dependencies on other specifications.

# Appendix B. Core Architectural Invariants

The following invariants are fundamental to Saqima and MUST NOT be violated by future implementation decisions.

**Invariant 1 — ABI Independence**

Compiler implementation changes MUST NOT silently change a stable public ABI.

**Invariant 2 — Interface Independence**

Private implementation changes MUST NOT require dependent modules to recompile when their public interfaces and relevant specialization contracts remain unchanged.

**Invariant 3 — Immutable Artifacts**

Published artifacts MUST be immutable.

**Invariant 4 — Deterministic Identity**

Every reusable artifact MUST have a deterministic identity derived from its complete relevant build inputs.

**Invariant 5 — Explicit Dependencies**

Every compilation dependency MUST be represented in the build graph.

**Invariant 6 — No Public Compiler Internals**

Compiler-generated state machines, private closure layouts and private generic specializations MUST NOT become mandatory public ABI representations.

**Invariant 7 — Ownership Clarity**

Every cross-module resource transfer MUST have an explicit ownership and destruction contract.

**Invariant 8 — Runtime Compatibility**

A module MUST declare its runtime requirements. Runtime compatibility MUST be validated before execution.

**Invariant 9 — Parallel Safety**

Independent compilation tasks MUST NOT depend on mutable shared compiler state.

**Invariant 10 — Agent Isolation**

Agents MUST be able to work independently without mutating shared published artifacts.

---

**End of Saqima Language Specification v0.1.0**

**Status: Architectural Draft — Not Yet a Complete Implementable Standard.**
