# 16 — Open Decisions

Status legend:

- **decided** — recorded in an ADR and reflected in code.
- **recommended** — a default for v1, open to challenge.
- **open** — requires a decision before the phase starts.

## Summary

| # | Decision | Status | Recommendation |
|---|---|---|---|
| 1 | Async implementation model | recommended | stackless internally, handle ABI at boundaries |
| 2 | Effect system scope | recommended | capabilities + one-shot handlers |
| 3 | Generics at the stable boundary | recommended | dictionary passing + concrete shims |
| 4 | Cross-compiler-version ABI in v1 | decided | no; same-toolchain first |
| 5 | LTO policy | recommended | off at boundary, ThinLTO internal |
| 6 | Coordinator API scope | recommended | language-agnostic action model |
| 7 | Server database | recommended | SQLite v1, Postgres later |
| 8 | Transport | recommended | REST v0, gRPC/REAPI v1 |
| 9 | GC cost model | recommended | start with cost ordering, measure |
| 10 | Default execution location | decided | local-first |
| 11 | Web UI timing | recommended | after P4 |
| 12 | Windows priority | recommended | design now, ship after P2 |
| 13 | Registry hosting | open | self-hostable, public later |
| 14 | Stdlib ABI exposure | recommended | opaque handles at boundary |
| 15 | License | recommended | MIT OR Apache-2.0 |
| 16 | Team and timeline | open | see roadmap assumptions |

## 1. Async implementation model

**Options:**

A. Stackless state machines internally, opaque handle ABI at boundaries.
B. Stackful coroutines everywhere.
C. Async as spawned tasks with join handles (no language-level state machine).

**Recommendation: A.** It gives zero-cost async inside a module and a stable
boundary via `poll`/`cancel`/`destroy`. Stackful coroutines (B) remove function
coloring and simplify the ABI, but cost a stack per task and complicate FFI.
C is simple but changes the performance model.

**Spike:** prototype B behind a feature flag in P2. If the ABI and FFI benefits
outweigh the memory cost, revisit.

## 2. Effect system scope

**Options:**

A. Full algebraic effects with multi-shot continuations.
B. Capability-style effects + one-shot handlers.
C. No effect system; document effects as conventions.

**Recommendation: B.** It covers IO, network, filesystem, process, unsafe and
cancellation, and it is implementable in P1. Multi-shot continuations are a
research project and interact badly with ownership and async drop.

## 3. Generics at the stable boundary

**Options:**

A. Monomorphize everything, ship IR/metadata.
B. Dictionary passing only.
C. Concrete exported shims only.

**Recommendation: B by default, C for hot APIs.** Monomorphization stays
internal. The boundary must not require downstream code to instantiate upstream
generics with compiler-private metadata.

## 4. Cross-compiler-version ABI

**Decided: no for v1.** The cache key includes the compiler fingerprint. Cross-
version sharing is limited to the frozen boundary subset in P6. This is the
single largest scope reduction and should be protected.

## 5. LTO policy

**Recommendation:** no cross-module LTO at the stable boundary. Use ThinLTO
inside a build graph with an identical compiler fingerprint. Cache the ThinLTO
index with the same key rules as other compiler-version-specific artifacts.

**Implemented:** `--thin-lto` emits cached bitcode wrappers containing the
summaries and links with `-flto=thin`. The option is part of codegen/object/link
identities and is rejected for debug/O0 and remote actions.

## 6. Coordinator API scope

**Options:**

A. Saqima-only.
B. Language-agnostic action protocol.

**Recommendation: B.** An action has inputs, outputs, a key and a command. The
coordinator does not need to know the language. This lets the infrastructure be
tested with clang/rustc before Saqima is usable, and it makes the cache useful
to polyglot repos.

## 7. Server database

**Recommendation:** SQLite with WAL for v1. It is simple, fast enough for one
machine, and easy to back up. Move to Postgres when multi-server HA is a real
requirement, not before.

## 8. Transport

**Recommendation:** REST/JSON for v0, gRPC + REAPI for v1 remote execution. The
v0 API is intentionally small so it can be replaced without breaking clients.
Keep the artifact/CAS layer independent of the transport.

## 9. GC cost model

**Recommendation:** start with `recompute_cost_ms ASC, last_used ASC, size DESC`
(v0), instrument reuse and rebuild costs, then move to the full score:

```text
score = (reuse_probability * recompute_cost) / size
```

Do not invent coefficients before there is data.

## 10. Default execution location

**Decided: local-first.** The server coordinates and caches; it does not compile
every client's code by default. Remote execution is opt-in.

## 11. Web UI timing

**Recommendation:** after P4. The JSON API and CLI are enough for development.
A read-only UI is a nice demo but not on the critical path.

## 12. Windows priority

**Recommendation:** design the platform ABI now (calling conventions, SEH, PDB),
but ship after P2. The first users are on macOS/Linux.

## 13. Registry hosting

**Options:**

A. Public hosted registry only.
B. Self-hostable registry, public instance later.
C. Git/path dependencies only.

**Recommendation: B.** Self-hosting is required for enterprises and for
air-gapped agent fleets. The protocol should be open.

## 14. Stdlib ABI exposure

**Recommendation:** `String`, `Vec`, `HashMap` and other rich types cross the
stable boundary as opaque handles or `(ptr, len)` with explicit lifecycle
functions. Freezing their internal layout would freeze the stdlib forever.

## 15. License

**Recommendation:** MIT OR Apache-2.0, matching the Rust ecosystem. This is a
user/product decision, not a technical one.

## 16. Team and timeline

The roadmap assumes a team of 3–5 engineers and a 2–3 year path to a stable v1.
A solo developer should cut P5/P6 and expect 3–4 years. This is a planning
assumption, not a commitment.

## Decisions already made

- Rust is the implementation language for v1.
- The module interface is immutable and content-addressed.
- Source packages, build artifacts and client registrations have separate
  lifecycles.
- The reference graph is reconciled, not trusted from client reports.
- Cache keys include the complete semantic input closure.
- The server is local-first and single-node in v1.
- The stable ABI is a boundary subset, not a property of every function.

## Decision process

Every irreversible or cross-cutting decision gets an ADR in
[`adr/`](adr/). The ADR records context, options, decision, consequences and
the date. A decision can be superseded, but the old record stays.
