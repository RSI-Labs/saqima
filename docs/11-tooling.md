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

- `LanguageServer::diagnostics(uri, source)` returns compiler diagnostics plus
  `saqlint` warnings (`source: "saqlint"`, rule ID in `code`).
- `didOpen` / `didChange` / `didClose` maintain an in-memory document snapshot.
- `textDocument/formatting` runs `saqima_format::format_source` and returns one
  full-document `TextEdit`; invalid or unknown documents return `null`.
- `textDocument/codeAction` recomputes lint fixes from the snapshot and returns
  `quickfix` actions with `WorkspaceEdit`s; `missing-docs` insertions are
  marked preferred.
- `textDocument/completion` builds an AST symbol index (items, fields,
  variants, trait/effect members, impl methods, parameters, locals) plus
  keywords/builtins, filtered by the identifier prefix. Incomplete source still
  gets keyword/builtin completion.
- `initialize` reads `rootUri` (or `rootPath`) and scans every `.sqi` file
  under that root, skipping `.git`, `target`, `.saqima` and `node_modules`.
- `textDocument/definition` resolves the identifier under the cursor locally,
  then falls back to the workspace index for cross-file declarations.
- `textDocument/references` returns local-scope occurrences for locals and
  name-based workspace occurrences for module-level symbols;
  `includeDeclaration` filters declaration spans.
- `workspace/symbol` searches indexed top-level symbols by name and returns
  `WorkspaceSymbol` locations.
- `textDocument/rename` / `textDocument/prepareRename` validate identifiers and
  return a `WorkspaceEdit`. Module symbols rename by name across the file;
  locals are restricted to their enclosing function.
- `textDocument/hover` uses checked typed HIR for local/parameter types and
  function/method/struct/enum/field/variant signatures.
- `textDocument/signatureHelp` walks typed call expressions, returns the
  signature label and active argument (receiver parameters are skipped for
  methods; `(` and `,` are advertised triggers).
- `textDocument/semanticTokens/full` emits document-local semantic tokens with
  a fixed legend. Declarations use `declaration`/`definition` modifiers; known
  symbol references are classified as struct/enum/interface/function/method/
  property/enumMember/parameter/variable; literals, keywords, operators and
  comments are included. Multi-line comments are split per line.
- `$/cancelRequest` sets a per-request `CancellationToken`. A reader thread
  continues consuming framed input while a request runs, so cancellations can
  arrive mid-request. Typechecking, checker statement/expression loops and
  workspace scans check the token cooperatively; cancelled requests return
  JSON-RPC error `-32800` (`request cancelled`) instead of a stale result.
  Pre-dispatch cancellation (cancel before the request is dequeued) remains
  supported.
- `read_message` / `write_message` implement `Content-Length` framing.
- `initialize` advertises `definitionProvider`, `completionProvider`,
  `renameProvider` (`prepareProvider`) and the formatting/code-action
  capabilities.

The workspace index is filesystem/name-based, not a compiler query graph: it
reparses files on open/change, does not resolve imports or types across files,
and reports duplicate names in URI order. Hover and signature help require the
document to type-check; incomplete code falls back to completion keywords but
not typed hover. Cancellation is cooperative mid-request: expensive typecheck and workspace
+scan loops observe the token, but a blocking operation that does not poll it
+cannot be forcibly preempted. Workspace-wide rename edits remain future work.

## Formatter (`saqfmt`)

`saqima-format` parses the same grammar as the compiler and prints a canonical
AST. The default indentation is one space, matching the draft recommendation.

```text
saq fmt <file.sqi>            # print canonical source
saq fmt --check <file.sqi>    # exit 1 if the file would change
saq fmt --write <file.sqi>    # rewrite in place
saq fmt --check <directory>   # check every .sqi file recursively
```

Properties:

- idempotent: `format(format(x)) == format(x)`;
- no semantic changes: declarations, fields, match arms and imports keep their
  order; the formatted source has the same canonical IR hash;
- stable under comments: line, block and doc comments are scanned from the
  original source and re-emitted before the next item/statement/arm. The parser
  treats doc comments as trivia, while formatters and documentation tools can
  still see them;
- every accepted example reparses and keeps its IR identity in the formatter
  test suite.

v0 is AST based rather than a lossless CST. It preserves comment text but not
original blank-line counts or exact comment indentation; comments are anchored
at statement/item granularity. Doc-comment extraction for `saqdoc` uses the
same lexer token stream.

## Linter (`saqlint`)

The linter runs on the parsed AST and reports stable rule IDs with source
ranges. It is deliberately conservative: every v0 rule is a statement that can
be justified without whole-program analysis.

```text
saq lint <file.sqi>
saq lint --json <file.sqi>
saq lint --deny <file.sqi>       # warnings become a failing exit status
saq lint --allow unused-variable <file.sqi>
```

Initial rules:

| Rule | Meaning |
|---|---|
| `unused-variable` | a local `let`/`var` binding (not `_`-prefixed) is never read; assignment targets count as use |
| `unused-import` | an explicitly imported item or import alias is never referenced |
| `missing-docs` | a module-level `pub` item has no `///`/`//!` documentation comment; carries a machine-applicable insertion fix |
| `unreachable-code` | a statement follows `return`, `break` or `continue` |
| `parse-error` | the input cannot be parsed (severity error) |

Each diagnostic serializes to `{rule, severity, message, span, fix?}`; the CLI
adds file/line/column. `--allow` accepts a rule ID repeatedly. A project-level
configuration file is not implemented yet, so rule selection is currently per
invocation.

## Test runner (`saqtest`)

Tests are zero-argument top-level functions annotated with `#[test]`:

```rust
#[test]
fn arithmetic() {
    assert_eq_i32(2 + 2, 4);
}

#[test]
fn returns_zero() -> i32 { 0 }
```

```text
saq test <file-or-directory> [--filter TEXT] [--jobs N]
                              [--cache-root DIR] [--no-cache]
                              [--optimization debug|release] [--list] [--json]
saqtest <file.sqi> [--filter TEXT] [--jobs N] [--list] [--json]
```

Semantics:

- the test function is compiled as the generated C `main` entry point;
- a unit test passes when it returns normally, and an `i32` test passes when it
  returns 0; failed `assert`/`panic` exits non-zero;
- test functions must take no parameters, have no generics, and return `()` or
  `i32`; async tests are supported through the executor wrapper;
- tests are discovered in source order and executed on a worker pool
  (`--jobs`; `0` uses the host parallelism);
- `--filter` is a substring match on `module::function`;
- `--list` prints `module::function: test` without building;
- failures are reported with the test's stdout/stderr and exit status.

Hermetic caching:

- a test is considered hermetic when it is synchronous and the checked function
  has no effects;
- hermetic pass/fail results are stored in an `ActionCache` keyed by source
  hash, module, test name, compiler fingerprint and optimization level;
- if the source, compiler or target changes, the key changes;
- async and effectful tests always run and are never result-cached;
- compile/check errors are not cached.

Limitations: the runner is file-oriented (project modules with imports are not
resolved as a project yet), there is no test harness process isolation beyond
one child process per test, no `#[should_panic]`, no `#[ignore]`, and no
per-test timeout.

## Documentation (`saqdoc`)

`saqima-doc` reads the same lexer/AST/interface model as the compiler and emits
a public-interface documentation model. It never runs codegen.

```text
saq doc <file-or-directory> [--html] [--output PATH] [--hash]
saqdoc [--json|--html] [--output PATH] <file.sqi>
```

What is included:

- module name, module docs (`//!`) and imports;
- public structs/enums/functions/traits/effects/impls/consts/type aliases;
- public struct fields and tuple fields, enum variants, trait associated types
  and methods, effect operations, and public impl methods;
- `///` documentation comments attached to items and members;
- the compiler interface hash, so docs can be tied to the exact public
  interface.

Outputs:

- canonical JSON (`DocModule`) with `format_version: 1`;
- a self-contained HTML page with escaped docs and stable per-item anchors;
- `--hash` prints the documentation content hash (BLAKE3 over canonical JSON),
  which changes when docs or the public interface change.

Doc comments are lexer tokens; the parser treats them as trivia. The generator
attaches a `///` comment by scanning the immediately preceding contiguous lines
(skipping blank lines and `#[...]` attributes). Private items are omitted.

Limitations: HTML/JSON only (no Markdown output), no cross-item hyperlinks or
name-resolved references yet, no doc examples/tests, no package aggregation, and
no publish step. The JSON model is stable enough to be consumed by an external
site generator.

## Debugger (`saqdbg`)

`saqima-dbg` builds a debug executable (single file or project) and launches
LLDB. Source maps are generated from checked function spans; on macOS the build
also emits `<exe>.dSYM`.

```text
saqdbg [--break FN] [--run] [--batch] [--output PATH] [--root DIR]
       [--lldb-command CMD]... <file-or-project> [-- program args]
saq dbg <file-or-project> [--break FN] [--run] [--batch] [--output PATH]
        [--lldb-command CMD]...
```

Examples:

```text
saqdbg --batch --break saq_example_hello_add --run examples/hello.sqi
saq dbg examples/hello.sqi --batch --break saq_example_hello_add \
  --run --output /tmp/hello.debug
saq dbg examples/async_state.sqi --batch \
  --break saq_example_async_state_pipeline_poll --run \
  --lldb-command next --lldb-command "saqima-state task"
```

The wrapper:

- sets `SAQ_DEBUGGER` or uses `/usr/bin/lldb` on macOS / `lldb` elsewhere;
- issues `breakpoint set -n <symbol>`, `run`, `bt` and `frame variable` in
  batch mode;
- imports the Saqima LLDB helper script, which registers `saqima-state` and an
  `async.*` type summary;
- runs repeatable `--lldb-command` actions after `run` (for example `next` and
  `saqima-state task`);
- forwards program arguments after `--`;
- reports missing sources, check errors and debugger failures as non-zero exits.

Current debug information:

- `DISubprogram` plus function entry/body `DILocation`s;
- every local/parameter has `DILocalVariable` and `#dbg_declare`;
- primitive/pointer/array/struct/enum/dyn/task/type-parameter DI types;
- source file names are the paths passed to the compiler (not remapped);
- async functions generate `create`/`poll`/`destroy`/`result` helpers with
  `DISubprogram` metadata and source locations; `poll` also exposes its
  `task` parameter and a generated `async.<symbol>` state type;
- `saqima-state task` prints the async state tag, initialization flags, result
  and child task pointers; LLDB also installs an `async.*` type summary;
- source mapping is statement-level for normal functions and await-level for
  async poll bodies; sub-expression locations within one statement share the
  statement line;
- PDB/split-DWARF containers are codegen options;
- WinDbg support is provided by `crates/saqima-dbg/windbg/saqima.natvis`
  (automatic `async.*`, `Child` and `saq_process` summaries) and
  `saqima.js` (`!saqima_state`, `!saqima_process`).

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
| hover / signature help | implemented from typed HIR |
| definition / references / completion / rename | implemented (document + workspace AST index) |
| formatting (`textDocument/formatting`) | implemented |
| lint quick fixes (`textDocument/codeAction`) | implemented |
| semantic tokens (`textDocument/semanticTokens/full`) | implemented |
| workspace symbols / cross-file references | implemented |
| cancellation (mid-request `$/cancelRequest` token + workspace scan/typecheck polling) | implemented |
| formatter (`saq fmt` / `saqfmt`) | implemented |
| linter (`saq lint` / `saqlint`) | implemented (4 AST rules) |
| test runner (`saq test` / `saqtest`) | implemented |
| docs (`saq doc` / `saqdoc`) | implemented |
| debugger (`saqdbg` + LLDB) | implemented (DWARF + dSYM on macOS) |
| agent HTTP API | partial (build/artifacts via Global Manager) |
