# WinDbg helpers

Two complementary assets:

- `saqima.natvis` — automatic summaries for generated `async.*` state machines,
  the `Child` handle wrapper and the runtime `saq_process` structure.
- `saqima.js` — WinDbg JavaScript function aliases:
  `!saqima_state <task>` and `!saqima_process <child-or-handle>`.

## Loading

NatVis (per target or globally):

```text
.natvis C:\saqima\crates\saqima-dbg\windbg\saqima.natvis
```

JavaScript:

```text
.scriptload C:\saqima\crates\saqima-dbg\windbg\saqima.js
```

## Usage

```text
0:000> bp saq_demo_pipeline_poll
0:000> g
0:000> dx task
task : Saqima async state=2 flags=1
0:000> !saqima_state task
@$saqima_state(task) : Saqima async state=2 flags=1 result=0 children=[0x...]

0:000> !saqima_process child
@$saqima_process(child) : Saqima process pid=8124 state=running status=0
                         signal=0 refs=1 user_freed=0
```

`!saqima_process` accepts either the Saqima `Child` wrapper or a raw
`saq_process*` handle. Windows binaries must be built with `--debug-format pdb`
to include the runtime process type. Async state summaries require a debug build
with DWARF/CodeView metadata; the state field values are the compiler's internal
state tags.
