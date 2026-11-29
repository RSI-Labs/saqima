# 11 — Tooling

## One compiler, many frontends

The compiler is a library with a query database. The following are thin
adapters over the same queries:

- `saq` CLI;
- language server (`saqls`);
- formatter (`saqfmt`);
- linter (`saqlint`);
- test runner (`saqtest`);
- documentation generator (`saqdoc`);
- debugger interface (`saqdbg`);
- agent JSON API.

This avoids the classic failure mode of two compilers: one for builds, one for
the IDE, with subtly different semantics.

## Language server

### Architecture

```text
editor
  |  JSON-RPC (Content-Length framing)
  v
saqls
  |  LSP methods
  v
saqima_driver / query database
  |  parse, resolve, typecheck, effects, borrowck
  v
diagnostics, symbols, types, locations
```

### Required capabilities

- diagnostics on open/change/save;
- completion;
- go-to-definition, find references, rename;
- hover with type and effect information;
- document symbols and workspace symbols;
- signature help;
- code actions and quick fixes;
- formatting;
- semantic tokens;
- dependency graph inspection;
- artifact/build status for the current module.

### Latency budget

- keystroke to diagnostics: < 100 ms p50;
- completion: < 50 ms p50;
- go-to-definition: < 50 ms p50.

This requires cancellation, incremental parsing and a query cache. The LSP must
never block on a full project build.

### Current v0

- `LanguageServer::diagnostics(uri, source)` returns structured LSP
  diagnostics from the same parser as the CLI.
- `read_message` / `write_message` implement `Content-Length` framing.
- Full JSON-RPC dispatch is planned.

## Formatter

- Lossless CST is a prerequisite.
- Idempotent: format(format(x)) == format(x).
- Stable under comments and blank lines.
- No semantic changes; the formatter never reorders items.
- Configurable only in ways that do not affect semantics.
- `saq fmt --check` for CI.

## Linter

- Rule-based, with stable rule IDs.
- Runs on typed HIR, not text.
- Fast enough to run on save.
- Suggested fixes are machine-applicable.
- Rules can be enabled/disabled per project.

Initial rules:

- unused imports/variables;
- unnecessary allocation;
- effect leakage (a pure function calling an effectful one);
- blocking call inside async;
- inconsistent visibility;
- missing documentation on public items.

## Test runner

- Tests are ordinary functions annotated `#[test]`.
- `saq test` builds test actions and runs them in parallel.
- Test results are cached only when the test is hermetic (no network, fixed
  environment, deterministic). Flaky tests are never result-cached.
- Failures show source spans and a minimal reproduction command.

## Documentation

- `saqdoc` extracts doc comments from the AST/interface without codegen.
- Output: HTML and JSON.
- Docs are content-addressed and can be published with a package.
- Cross-references resolve through the same name resolver as the compiler.

## Debugger

- DWARF on Linux/macOS, PDB on Windows.
- `saqdbg` wraps LLDB/GDB with Saqima-aware pretty printers.
- Async tasks show their state, await point and cancellation status.
- Source maps are cached and reproducible.

## Agent interface

Agents need structured answers, not human text.

```text
GET /v1/modules/{module}/graph
GET /v1/functions/{id}/type
GET /v1/effects/{module}
GET /v1/abi/{module}
GET /v1/build-graph?root=...
GET /v1/artifacts?action_key=...
POST /v1/actions
```

Every response is JSON with stable IDs and versions. The agent can request a
single module or function build without triggering a repo-wide build.

### Build request

```json
{
  "action_key": "…",
  "priority": "foreground",
  "wait": true
}
```

The agent receives either a cache hit with artifact descriptors or a build
status it can poll.

## Editor integration

- VS Code extension via LSP.
- Neovim via built-in LSP client.
- Zed/JetBrains via LSP.
- A minimal web playground is a later demo, not a v1 requirement.

## Implementation status

| Tool | v0 |
|---|---|
| LSP diagnostics + framing | implemented |
| JSON-RPC initialize / didOpen / didChange / shutdown | implemented |
| hover / definition | stubbed (returns null) |
| completion / rename / code actions | planned |
| formatter | planned |
| linter | planned |
| test runner | planned |
| docs | planned |
| debugger | planned |
| agent HTTP API | partial (build/artifacts via Global Manager) |
